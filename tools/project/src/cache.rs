//! Cache layout and advisory locks.
//!
//! Everything Viso writes lives under two directories of the project root:
//!
//! ```text
//! target/viso/
//!     build/<build-id>/        one directory per resolved build identity
//!     cache/{dsl,shader,schema,web}/
//!     dev/                     dev session state
//!     generated/               generated sources
//!     traces/                  captured traces
//!     locks/                   the lock files below
//! dist/{macos,windows,linux,headless,ios,android,web}/
//! ```
//!
//! Two directories rather than one because they have different lifetimes: `target/`
//! is disposable build state that `viso clean` may remove wholesale, and `dist/` is
//! the output a user ships and may have already copied a path from. Mixing them
//! would make `clean` either useless or dangerous.
//!
//! The locks are advisory files, not `flock`. A lock file that names its holder can
//! be *reported* — "held by pid 4123, 40 seconds old" — where a kernel lock can only
//! block or fail. For a developer tool where the common failure is a second terminal
//! or an abandoned dev server, the diagnosis is the feature.
//!
//! A holder refreshes its file's modification time every [`LOCK_REFRESH`] while it
//! holds the lock, so a lock is stale when nobody has refreshed it for
//! [`LOCK_STALE`]: a process that died without releasing frees it within that, and a
//! build or session of any length keeps it. A lock is stale at once when its pid,
//! probed on the host and pid namespace that recorded it, names no process. A pid
//! that does name one never keeps a lock past [`LOCK_STALE`], because pids are
//! reused, and a pid recorded elsewhere is not probed at all.
//!
//! Taking over a stale lock goes through its takeover claim, a `create_new` file
//! beside it: under the claim the contender re-reads the lock and removes it only
//! if it is still the stale file it judged, so of contenders that judged one file
//! stale only one removes it, and none removes the lock another took since.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::diag::{ConfigCode, ConfigDiagnostic};
use crate::fingerprint::BuildId;
use crate::target::{HostOs, Target};

/// The per-language caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CacheKind {
    /// Resolved DSL output.
    Dsl,
    /// Compiled shaders.
    Shader,
    /// Generated schemas.
    Schema,
    /// Web bundling intermediates.
    Web,
    /// Baked level cells, by the hash of what each is baked from.
    Bake,
    /// Asset pack archives, by their SHA-256.
    Pack,
}

impl CacheKind {
    /// The directory name.
    pub const fn as_str(self) -> &'static str {
        match self {
            CacheKind::Dsl => "dsl",
            CacheKind::Shader => "shader",
            CacheKind::Schema => "schema",
            CacheKind::Web => "web",
            CacheKind::Bake => "bake",
            CacheKind::Pack => "pack",
        }
    }

    /// Every cache, for `ensure` and `clean`.
    pub const ALL: &'static [CacheKind] = &[
        CacheKind::Dsl,
        CacheKind::Shader,
        CacheKind::Schema,
        CacheKind::Web,
        CacheKind::Bake,
        CacheKind::Pack,
    ];
}

impl fmt::Display for CacheKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where everything goes, for one project.
///
/// Pure path arithmetic: constructing a `Layout` touches no disk, so a command can
/// print a path (`viso config path`) without creating anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    root: PathBuf,
    /// `target/`, the project root's unless `--target-dir` named another.
    target: PathBuf,
    /// `None` on a host Viso does not name, which only affects the `dist/host`
    /// directory name. An unnamed host is not a reason to refuse to compute paths.
    host: Option<HostOs>,
}

impl Layout {
    /// The layout for a project root, on this host.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            target: root.join("target"),
            root,
            host: HostOs::current(),
        }
    }

    /// This layout with `target/` at `dir` instead; `dist/` stays at the root.
    pub fn with_target_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.target = dir.into();
        self
    }

    /// The layout as it would be on another host — how the cross-platform `dist/`
    /// naming is tested without a second machine.
    pub fn with_host(root: impl Into<PathBuf>, host: HostOs) -> Self {
        Self {
            host: Some(host),
            ..Self::new(root)
        }
    }

    /// The project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `target/`.
    pub fn target_dir(&self) -> &Path {
        &self.target
    }

    /// `target/viso/`.
    pub fn viso_dir(&self) -> PathBuf {
        self.target_dir().join("viso")
    }

    /// `target/viso/build/<build-id>/` — one directory per build identity.
    ///
    /// Keyed by the whole [`BuildId`], so two configurations never overwrite each
    /// other's output and switching back to a previous one finds it intact.
    pub fn build(&self, id: BuildId) -> PathBuf {
        self.viso_dir().join("build").join(id.to_hex())
    }

    /// `target/viso/build/`.
    pub fn builds(&self) -> PathBuf {
        self.viso_dir().join("build")
    }

    /// `target/viso/cache/<kind>/`.
    pub fn cache(&self, kind: CacheKind) -> PathBuf {
        self.viso_dir().join("cache").join(kind.as_str())
    }

    /// `target/viso/dev/`.
    pub fn dev(&self) -> PathBuf {
        self.viso_dir().join("dev")
    }

    /// `target/viso/generated/`.
    pub fn generated(&self) -> PathBuf {
        self.viso_dir().join("generated")
    }

    /// `target/viso/traces/`.
    pub fn traces(&self) -> PathBuf {
        self.viso_dir().join("traces")
    }

    /// `target/viso/levels/`: the levels `viso game bake` writes.
    pub fn levels(&self) -> PathBuf {
        self.viso_dir().join("levels")
    }

    /// `target/viso/test/`: what `viso test` runs its cases in.
    pub fn tests(&self) -> PathBuf {
        self.viso_dir().join("test")
    }

    /// `target/viso/locks/`.
    pub fn locks(&self) -> PathBuf {
        self.viso_dir().join("locks")
    }

    /// `dist/<platform>/` for a target.
    pub fn dist(&self, target: Target) -> PathBuf {
        self.root.join("dist").join(self.platform_dir(target))
    }

    /// `dist/`.
    pub fn dist_root(&self) -> PathBuf {
        self.root.join("dist")
    }

    /// The `dist/` subdirectory name.
    ///
    /// Named by *platform*, not by target: `host` and `headless` both produce a macOS
    /// binary on a Mac, and a user looking for their app should find one directory per
    /// thing they can ship rather than one per way of asking for it. Headless keeps its
    /// own directory because it is a distinct artifact, not a distinct platform, and a
    /// device target its own name, since each is a board of its own.
    fn platform_dir(&self, target: Target) -> &'static str {
        match target {
            Target::Device(name) => name,
            Target::Host => self.host.map_or("host", HostOs::as_str),
            Target::Headless => "headless",
            Target::Ios => "ios",
            Target::Android => "android",
            Target::WebGpu | Target::WebDom | Target::WebHybrid => "web",
        }
    }

    /// Creates every directory that exists independently of a build.
    ///
    /// Idempotent, and deliberately does not create `build/<id>/`: that one belongs to
    /// a build that has actually started, and pre-creating it would leave empty
    /// directories that look like completed builds.
    pub fn ensure(&self) -> Result<(), ConfigDiagnostic> {
        let mut dirs = vec![
            self.builds(),
            self.dev(),
            self.generated(),
            self.traces(),
            self.locks(),
        ];
        dirs.extend(CacheKind::ALL.iter().map(|k| self.cache(*k)));
        for dir in dirs {
            create_dir_all(&dir)?;
        }
        Ok(())
    }

    /// What `viso clean` removes: `target/viso/` whole — builds, caches, dev
    /// state, generated sources, traces and locks, all of it rebuildable.
    ///
    /// `dist/` is not in the list, nor anything outside `target/viso/`. Removing a
    /// user's shipped output because they asked to clean the build cache is the kind
    /// of surprise that is only discovered after it has cost someone something. Live
    /// sessions are protected by their locks, which `clean` checks first.
    pub fn cleanable(&self) -> Vec<PathBuf> {
        vec![self.viso_dir()]
    }
}

/// What a lock protects.
///
/// Three granularities, each keyed by the thing that would actually collide. The
/// keying matters more than the count: a single project-wide lock would serialize
/// `viso build --target host` against `viso build --target headless`, which are
/// independent builds a developer runs side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind<'a> {
    /// Writes to the build cache for one target.
    BuildCache {
        /// The target being built.
        target: Target,
    },
    /// Writes to the packaged output for one target.
    PackageOutput {
        /// The target being packaged.
        target: Target,
    },
    /// A dev session for one target and device.
    DevSession {
        /// The target being run.
        target: Target,
        /// The device, for targets that have several. `None` is the default device.
        device: Option<&'a str>,
    },
}

impl LockKind<'_> {
    /// The lock file name.
    fn file_name(self) -> String {
        match self {
            LockKind::BuildCache { target } => format!("build-{}.lock", target.as_str()),
            LockKind::PackageOutput { target } => format!("package-{}.lock", target.as_str()),
            LockKind::DevSession { target, device } => match device {
                Some(device) => format!("dev-{}-{device}.lock", target.as_str()),
                None => format!("dev-{}.lock", target.as_str()),
            },
        }
    }

    /// The human name used in diagnostics.
    pub fn description(self) -> String {
        match self {
            LockKind::BuildCache { target } => format!("build cache for `{}`", target.as_str()),
            LockKind::PackageOutput { target } => {
                format!("package output for `{}`", target.as_str())
            }
            LockKind::DevSession { target, device } => match device {
                Some(device) => format!("dev session for `{}` on `{device}`", target.as_str()),
                None => format!("dev session for `{}`", target.as_str()),
            },
        }
    }
}

/// Who holds a lock, as recorded in the lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockHolder {
    /// The process that took it.
    pub pid: u32,
    /// When, in seconds since the Unix epoch.
    pub acquired_unix: u64,
    /// What it is protecting.
    pub description: String,
    /// Where the holder takes requests, once it published one: a dev
    /// session's control endpoint, `<address> <token>`.
    pub endpoint: Option<String>,
    /// The ID of the session the holder runs, published with its endpoint:
    /// a dev session's, as it reports it.
    pub session: Option<String>,
    /// Where `pid` names a process: the host's name and, on Linux, its pid
    /// namespace. `None` when the holder could not tell, and the lock then
    /// goes stale by its age alone.
    pub host: Option<String>,
}

impl LockHolder {
    /// This process, taking a lock that protects `description` now.
    fn this_process(description: String) -> Self {
        Self {
            pid: std::process::id(),
            acquired_unix: unix_seconds(),
            description,
            endpoint: None,
            session: None,
            host: this_host().map(str::to_string),
        }
    }

    /// How long ago it was taken, or `None` if the clock has moved backwards.
    pub fn age(&self) -> Option<Duration> {
        let now = unix_seconds();
        now.checked_sub(self.acquired_unix).map(Duration::from_secs)
    }

    /// Whether the holder's process has ended. Only a pid recorded on this host
    /// and pid namespace is probed; any other answers `false`.
    fn has_ended(&self) -> bool {
        self.host.is_some() && self.host.as_deref() == this_host() && process_has_ended(self.pid)
    }

    /// One field a line, absent ones empty, so every field keeps its line.
    fn encode(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n",
            self.pid,
            self.acquired_unix,
            self.description,
            self.endpoint.as_deref().unwrap_or(""),
            self.session.as_deref().unwrap_or(""),
            self.host.as_deref().unwrap_or(""),
        )
    }

    /// Parses a lock file. A malformed file still yields a holder, because the
    /// important part of the answer is "something holds this" — refusing to parse
    /// would turn a stale lock into an unexplained failure.
    fn decode(text: &str) -> Self {
        let mut lines = text.lines();
        Self {
            pid: lines
                .next()
                .and_then(|l| l.trim().parse().ok())
                .unwrap_or(0),
            acquired_unix: lines
                .next()
                .and_then(|l| l.trim().parse().ok())
                .unwrap_or(0),
            description: lines.next().unwrap_or("unknown").trim().to_string(),
            endpoint: lines
                .next()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string),
            session: lines
                .next()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string),
            host: lines
                .next()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string),
        }
    }
}

impl fmt::Display for LockHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pid {}", self.pid)?;
        if let Some(age) = self.age() {
            write!(f, ", {}s ago", age.as_secs())?;
        }
        Ok(())
    }
}

/// Why a lock could not be taken.
#[derive(Debug)]
pub enum LockError {
    /// Someone else has it.
    Held {
        /// The lock file.
        path: PathBuf,
        /// Who, as far as the file says.
        holder: Box<LockHolder>,
    },
    /// The filesystem refused.
    Io(ConfigDiagnostic),
}

impl LockError {
    /// The diagnostic to report.
    ///
    /// Contention is an environment failure (exit 3), not a source error: nothing in
    /// the project is wrong, and a build script that retries should be able to tell
    /// the two apart by exit code alone.
    pub fn diagnostic(&self) -> ConfigDiagnostic {
        match self {
            LockError::Held { path, holder } => ConfigDiagnostic::error(
                ConfigCode::TargetUnavailable,
                format!("{} is already in use ({holder})", holder.description),
            )
            .at(path)
            .note("another viso process is running")
            .note(format!(
                "a lock its holder stopped refreshing is taken over after {} s",
                LOCK_STALE.as_secs()
            )),
            LockError::Io(diag) => diag.clone(),
        }
    }
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.diagnostic())
    }
}

/// An acquired lock, released when dropped.
///
/// Acquisition is `create_new`: one atomic filesystem operation that both tests and
/// takes the lock, so two processes racing cannot both win. There is no blocking
/// variant — a developer tool that hangs with no output is worse than one that says
/// who holds the lock and exits.
#[derive(Debug)]
pub struct LockGuard {
    path: PathBuf,
    holder: LockHolder,
    /// The stale lock this one took over, to be reported.
    replaced: Option<LockHolder>,
    /// Ends the refresh thread when dropped.
    refresh: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
}

/// How often a holder refreshes its lock file.
pub const LOCK_REFRESH: Duration = Duration::from_secs(20);

/// How long a lock goes unrefreshed before it is stale.
pub const LOCK_STALE: Duration = Duration::from_secs(90);

/// How many times one acquisition tries to take over a stale lock: one, and
/// more after a claim left by a contender that ended mid-takeover is cleared
/// or another contender held the claim for a moment.
const TAKEOVER_ATTEMPTS: u32 = 3;

/// A lock some process holds, as [`LockGuard::held`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldLock {
    /// The lock file.
    pub path: PathBuf,
    /// Who holds it.
    pub holder: LockHolder,
}

impl LockGuard {
    /// Takes the lock, or reports who has it. A stale lock is taken over, and
    /// [`replaced`](Self::replaced) names its holder for the caller to warn about.
    pub fn acquire(layout: &Layout, kind: LockKind) -> Result<Self, LockError> {
        let dir = layout.locks();
        create_dir_all(&dir).map_err(LockError::Io)?;
        let path = dir.join(kind.file_name());
        let mut replaced = None;
        let mut takeovers = 0;
        loop {
            match Self::create(&path, kind) {
                Ok(mut guard) => {
                    guard.replaced = replaced;
                    return Ok(guard);
                }
                // A contender that won the race in between is a holder like any
                // other: a fresh lock is never stale, and the attempts are few.
                Err(LockError::Held { path, holder })
                    if takeovers < TAKEOVER_ATTEMPTS && is_stale(&path, &holder) =>
                {
                    takeovers += 1;
                    match take_over(&path, &holder, kind) {
                        Ok(true) => replaced = Some(*holder),
                        Ok(false) => {}
                        Err(err) => {
                            return Err(LockError::Io(io_diagnostic(
                                &path,
                                "remove stale lock",
                                &err,
                            )));
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn create(path: &Path, kind: LockKind) -> Result<Self, LockError> {
        let holder = LockHolder::this_process(kind.description());
        match settled(|| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
        }) {
            Ok(mut file) => {
                use io::Write;
                // A failed write leaves a lock file that names nobody, so remove it and
                // report rather than holding a lock we cannot explain.
                if let Err(err) = file.write_all(holder.encode().as_bytes()) {
                    let _ = fs::remove_file(path);
                    return Err(LockError::Io(io_diagnostic(path, "write lock file", &err)));
                }
                Ok(Self {
                    path: path.to_owned(),
                    holder,
                    replaced: None,
                    refresh: Some(refresh(path.to_owned())),
                })
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let holder = fs::read_to_string(path)
                    .map(|text| LockHolder::decode(&text))
                    .unwrap_or(LockHolder {
                        pid: 0,
                        acquired_unix: 0,
                        description: kind.description(),
                        endpoint: None,
                        session: None,
                        host: None,
                    });
                Err(LockError::Held {
                    path: path.to_owned(),
                    holder: Box::new(holder),
                })
            }
            Err(err) => Err(LockError::Io(io_diagnostic(path, "create lock file", &err))),
        }
    }

    /// The stale lock this one took over, if it did.
    pub fn replaced(&self) -> Option<&LockHolder> {
        self.replaced.as_ref()
    }

    /// Every lock of `layout` that is held and not stale.
    pub fn held(layout: &Layout) -> Vec<HeldLock> {
        let Ok(entries) = fs::read_dir(layout.locks()) else {
            return Vec::new();
        };
        let mut held: Vec<HeldLock> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "lock"))
            .filter_map(|path| {
                let holder = LockHolder::decode(&fs::read_to_string(&path).ok()?);
                (!is_stale(&path, &holder)).then_some(HeldLock { path, holder })
            })
            .collect();
        held.sort_by(|a, b| a.path.cmp(&b.path));
        held
    }

    /// Who holds this lock, without trying to take it.
    pub fn holder(layout: &Layout, kind: LockKind) -> Option<LockHolder> {
        fs::read_to_string(layout.locks().join(kind.file_name()))
            .ok()
            .map(|text| LockHolder::decode(&text))
    }

    /// Names `endpoint` in the lock file as where this holder takes
    /// requests, for the session `session` names when it runs one. The file
    /// is replaced whole, so a reader sees the old holder or the new one,
    /// never a part.
    ///
    /// # Errors
    ///
    /// When the file cannot be written; the lock is still held.
    pub fn publish(
        &mut self,
        endpoint: &str,
        session: Option<&str>,
    ) -> Result<(), ConfigDiagnostic> {
        if !self.still_held() {
            return Err(io_diagnostic(
                &self.path,
                "write lock file",
                &io::Error::other(
                    "the lock was taken over while this holder was not refreshing it",
                ),
            ));
        }
        self.holder.endpoint = Some(endpoint.to_string());
        self.holder.session = session.map(str::to_string);
        let staged = self.path.with_extension("lock.new");
        let _ = fs::remove_file(&staged);
        write_private(&staged, self.holder.encode().as_bytes())
            .and_then(|()| fs::rename(&staged, &self.path))
            .map_err(|err| {
                let _ = fs::remove_file(&staged);
                io_diagnostic(&self.path, "write lock file", &err)
            })
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the lock file still names this holder: a holder stalled past
    /// the stale age may have been taken over, and the file is then the new
    /// holder's to keep.
    fn still_held(&self) -> bool {
        fs::read_to_string(&self.path).is_ok_and(|text| {
            let found = LockHolder::decode(&text);
            found.pid == self.holder.pid && found.acquired_unix == self.holder.acquired_unix
        })
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.refresh.take() {
            drop(stop);
            let _ = thread.join();
        }
        // Nothing useful can be done about a failed release, and panicking in a drop
        // during unwinding aborts the process. A lock file left behind is recoverable;
        // an abort is not. A lock taken over since is the new holder's.
        if self.still_held() {
            let _ = settled(|| fs::remove_file(&self.path));
        }
    }
}

/// Writes `bytes` to a new file at `path` only its owner can read: a published
/// lock names its holder's endpoint and the token it takes requests with.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    io::Write::write_all(&mut options.open(path)?, bytes)
}

/// Refreshes the lock file at `path` every [`LOCK_REFRESH`] until the sender is
/// dropped.
fn refresh(path: PathBuf) -> (mpsc::Sender<()>, JoinHandle<()>) {
    let (stop, stopped) = mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("viso-lock".into())
        .spawn(move || {
            while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(LOCK_REFRESH) {
                // A refresh that fails leaves the lock to go stale, which is what a
                // holder that cannot write its own file should come to.
                let _ = fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .and_then(|file| file.set_modified(SystemTime::now()));
            }
        })
        .expect("a thread for the lock");
    (stop, thread)
}

/// Removes the stale lock at `path`, which named `stale`, holding the lock's
/// takeover claim while it re-reads the file and removes it only if it still
/// names `stale` and is still stale. `Ok(false)` when another contender holds
/// the claim or the file is no longer that stale lock: the caller contends
/// again, and a lock taken since is held like any other.
fn take_over(path: &Path, stale: &LockHolder, kind: LockKind) -> io::Result<bool> {
    let claim = path.with_extension("lock.takeover");
    let claimant = LockHolder::this_process(kind.description());
    match settled(|| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&claim)
    }) {
        Ok(mut file) => {
            if let Err(err) = io::Write::write_all(&mut file, claimant.encode().as_bytes()) {
                let _ = fs::remove_file(&claim);
                return Err(err);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            // A stale claim was left by a claimant that ended mid-takeover, and
            // is cleared for the next attempt.
            if let Ok(text) = fs::read_to_string(&claim)
                && is_stale(&claim, &LockHolder::decode(&text))
            {
                let _ = fs::remove_file(&claim);
            }
            return Ok(false);
        }
        Err(err) => return Err(err),
    }
    let taken = match fs::read_to_string(path) {
        Ok(text) if LockHolder::decode(&text) == *stale && is_stale(path, stale) => {
            match settled(|| fs::remove_file(path)) {
                Ok(()) => Ok(true),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(err),
            }
        }
        Ok(_) => Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    };
    let _ = settled(|| fs::remove_file(&claim));
    taken
}

/// What `op` on a lock's file answers once no other contender is in the
/// middle of removing it. Windows refuses to open a file that is being
/// deleted while anyone still has it open, for the moment that lasts; a
/// refusal that stays is the answer.
fn settled<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    /// `ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION` and
    /// `ERROR_DELETE_PENDING`.
    const BUSY: [i32; 3] = [5, 32, 303];
    const TRIES: u32 = 50;
    let mut tries = 0;
    loop {
        match op() {
            Err(err)
                if cfg!(windows)
                    && tries < TRIES
                    && err.raw_os_error().is_some_and(|code| BUSY.contains(&code)) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            answer => return answer,
        }
    }
}

/// Whether the lock file at `path`, naming `holder`, is stale: its holder has
/// ended, or it has gone [`LOCK_STALE`] without a refresh. A file whose time
/// cannot be read is not stale by age: it is not taken over blind.
fn is_stale(path: &Path, holder: &LockHolder) -> bool {
    holder.has_ended()
        || fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= LOCK_STALE)
}

/// Where a pid of this process names a process, as [`LockHolder::host`]
/// records it; `None` when the host's name cannot be read.
fn this_host() -> Option<&'static str> {
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(|| {
        let name = host_name()?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let name = match fs::read_link("/proc/self/ns/pid") {
            Ok(namespace) => format!("{name} {}", namespace.display()),
            Err(_) => name,
        };
        Some(name)
    })
    .as_deref()
}

/// The host's name, when it fits on a line of a lock file.
fn host_name() -> Option<String> {
    #[cfg(unix)]
    let name = {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is valid for writes of its whole length, which is the
        // length passed, and outlives the call.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
            return None;
        }
        // A name the buffer truncated has no terminator, and is not used.
        let len = buf.iter().position(|&b| b == 0)?;
        String::from_utf8(buf[..len].to_vec()).ok()?
    };
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok()?;
    #[cfg(not(any(unix, windows)))]
    let name = String::new();
    let name = name.trim();
    (!name.is_empty() && !name.contains(['\n', '\r'])).then(|| name.to_string())
}

/// Whether no process `pid` runs on this host. `false` whenever that cannot be
/// told, so a lock is never taken over on a probe that failed.
#[cfg(unix)]
fn process_has_ended(pid: u32) -> bool {
    // 0 and negative pids name process groups, not a process.
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 delivers nothing; `kill` only checks that `pid` exists
    // and that this process may signal it.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return false;
    }
    // EPERM: it exists, under another user.
    io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Whether no process `pid` runs on this host. `false` whenever that cannot be
/// told, so a lock is never taken over on a probe that failed.
#[cfg(windows)]
fn process_has_ended(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // 0 is the idle process.
    if pid == 0 {
        return false;
    }
    // SAFETY: takes plain values and returns a handle or null.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        // ERROR_ACCESS_DENIED: it exists, under another user.
        // SAFETY: reads this thread's last error, which the failed call set.
        return unsafe { GetLastError() } == ERROR_INVALID_PARAMETER;
    }
    let mut code = 0u32;
    // SAFETY: `process` is a live handle with query rights and `code` a
    // writable `u32`.
    let queried = unsafe { GetExitCodeProcess(process, &mut code) } != 0;
    // SAFETY: `process` was opened above and is closed once, here.
    unsafe { CloseHandle(process) };
    // A process that exited with STILL_ACTIVE's value reads as running, and
    // its lock goes stale by age.
    queried && code != STILL_ACTIVE as u32
}

/// Whether no process `pid` runs on this host: never told here.
#[cfg(not(any(unix, windows)))]
fn process_has_ended(_pid: u32) -> bool {
    false
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn create_dir_all(path: &Path) -> Result<(), ConfigDiagnostic> {
    fs::create_dir_all(path).map_err(|err| io_diagnostic(path, "create directory", &err))
}

fn io_diagnostic(path: &Path, action: &str, err: &io::Error) -> ConfigDiagnostic {
    ConfigDiagnostic::error(
        ConfigCode::ManifestUnreadable,
        format!("could not {action}: {err}"),
    )
    .at(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::{Hash128, ProjectFingerprint, Toolchain};
    use crate::scratch::Scratch;
    use crate::target::Profile;

    fn build_id() -> BuildId {
        BuildId::compute(
            ProjectFingerprint::from_sources([("a.rs", b"x".as_slice())]),
            Target::Host,
            Profile::Dev,
            &Toolchain::new("rustc 1.98.1", "aarch64-macos"),
            Hash128::from_parts(1, 2),
        )
    }

    /// The layout is pinned relative to the project root, because these paths appear
    /// in scripts, `.gitignore` files and CI caches: moving one later is a breaking
    /// change for users who never called an API.
    #[test]
    fn a_target_dir_moves_target_and_keeps_dist_at_the_root() {
        let layout = Layout::new("/p").with_target_dir("/tmp/t");
        assert_eq!(layout.target_dir(), Path::new("/tmp/t"));
        assert_eq!(layout.locks(), Path::new("/tmp/t/viso/locks"));
        assert_eq!(layout.dist_root(), Path::new("/p/dist"));
    }

    #[test]
    fn every_documented_directory_sits_where_the_specification_says() {
        let layout = Layout::new("/p");
        assert_eq!(layout.viso_dir(), Path::new("/p/target/viso"));
        assert_eq!(layout.builds(), Path::new("/p/target/viso/build"));
        assert_eq!(layout.dev(), Path::new("/p/target/viso/dev"));
        assert_eq!(layout.generated(), Path::new("/p/target/viso/generated"));
        assert_eq!(layout.traces(), Path::new("/p/target/viso/traces"));
        assert_eq!(layout.locks(), Path::new("/p/target/viso/locks"));
        for (kind, name) in [
            (CacheKind::Dsl, "dsl"),
            (CacheKind::Shader, "shader"),
            (CacheKind::Schema, "schema"),
            (CacheKind::Web, "web"),
        ] {
            assert_eq!(
                layout.cache(kind),
                Path::new("/p/target/viso/cache").join(name)
            );
        }
    }

    #[test]
    fn a_build_directory_is_named_by_the_whole_build_id() {
        let layout = Layout::new("/p");
        let id = build_id();
        assert_eq!(layout.build(id), layout.builds().join(id.to_hex()));
        assert_eq!(id.to_hex().len(), 32);
    }

    /// Two configurations must not share a build directory, or a `--profile release`
    /// build would overwrite the dev one and the next dev run would silently use it.
    #[test]
    fn different_build_ids_get_different_directories() {
        let layout = Layout::new("/p");
        let fingerprint = ProjectFingerprint::from_sources([("a.rs", b"x".as_slice())]);
        let toolchain = Toolchain::new("rustc 1.98.1", "aarch64-macos");
        let dev = BuildId::compute(
            fingerprint,
            Target::Host,
            Profile::Dev,
            &toolchain,
            Hash128::from_parts(1, 2),
        );
        let release = BuildId::compute(
            fingerprint,
            Target::Host,
            Profile::Release,
            &toolchain,
            Hash128::from_parts(1, 2),
        );
        assert_ne!(layout.build(dev), layout.build(release));
    }

    /// `dist/` is named by platform, and the name does not depend on which machine
    /// asked — otherwise a checked-in path would break for half a team.
    #[test]
    fn dist_directories_are_named_by_platform() {
        let mac = Layout::with_host("/p", HostOs::MacOs);
        assert_eq!(mac.dist(Target::Host), Path::new("/p/dist/macos"));
        assert_eq!(mac.dist(Target::Headless), Path::new("/p/dist/headless"));
        assert_eq!(mac.dist(Target::Ios), Path::new("/p/dist/ios"));
        assert_eq!(mac.dist(Target::Android), Path::new("/p/dist/android"));
        for web in [Target::WebGpu, Target::WebDom, Target::WebHybrid] {
            assert_eq!(mac.dist(web), Path::new("/p/dist/web"));
        }
        assert_eq!(
            mac.dist(Target::device("panel")),
            Path::new("/p/dist/panel")
        );

        // Only the host target follows the host.
        let windows = Layout::with_host("/p", HostOs::Windows);
        assert_eq!(windows.dist(Target::Host), Path::new("/p/dist/windows"));
        assert_eq!(windows.dist(Target::Ios), mac.dist(Target::Ios));
    }

    /// Constructing a layout and asking for paths must not create anything: `viso
    /// config path` prints paths in a directory the user may not want written to.
    #[test]
    fn asking_for_a_path_does_not_create_it() {
        let s = Scratch::new("paths");
        let layout = Layout::new(s.path());
        let _ = layout.viso_dir();
        let _ = layout.build(build_id());
        let _ = layout.dist(Target::Host);
        assert!(!layout.target_dir().exists());
    }

    #[test]
    fn ensure_creates_the_session_directories_and_is_idempotent() {
        let s = Scratch::new("ensure");
        let layout = Layout::new(s.path());
        layout.ensure().unwrap();
        layout.ensure().unwrap();

        for dir in [
            layout.builds(),
            layout.dev(),
            layout.generated(),
            layout.traces(),
            layout.locks(),
        ] {
            assert!(dir.is_dir(), "{}", dir.display());
        }
        for kind in CacheKind::ALL {
            assert!(layout.cache(*kind).is_dir(), "{kind}");
        }
        // Not a build directory: an empty one would look like a finished build.
        assert!(!layout.build(build_id()).exists());
        // Not dist: nothing has been produced yet.
        assert!(!layout.dist_root().exists());
    }

    /// `clean` removes `target/viso/` and nothing beside it.
    #[test]
    fn clean_covers_target_viso_and_spares_dist() {
        let layout = Layout::new("/p");
        assert_eq!(layout.cleanable(), [layout.viso_dir()]);
        for kept in [layout.dist_root(), layout.target_dir().to_owned()] {
            assert!(
                layout
                    .cleanable()
                    .iter()
                    .all(|path| !kept.starts_with(path))
            );
        }
    }

    #[test]
    fn a_lock_is_taken_once_and_released_on_drop() {
        let s = Scratch::new("lock");
        let layout = Layout::new(s.path());
        let kind = LockKind::BuildCache {
            target: Target::Host,
        };

        let guard = LockGuard::acquire(&layout, kind).unwrap();
        assert!(guard.path().is_file());
        let path = guard.path().to_path_buf();

        // A second acquisition fails rather than blocking, and says who holds it.
        match LockGuard::acquire(&layout, kind) {
            Err(LockError::Held { holder, .. }) => {
                assert_eq!(holder.pid, std::process::id());
                assert!(holder.description.contains("build cache"));
                let diag = LockError::Held {
                    path: path.clone(),
                    holder,
                }
                .diagnostic();
                assert_eq!(
                    diag.code.exit_code(),
                    3,
                    "contention is an environment error"
                );
                assert!(diag.message.contains("already in use"));
            }
            other => panic!("expected contention, got {other:?}"),
        }

        drop(guard);
        assert!(!path.exists(), "the lock is released");
        // And can be taken again.
        let _again = LockGuard::acquire(&layout, kind).unwrap();
    }

    /// The point of the three granularities: independent work stays concurrent. A
    /// single project-wide lock would make `viso build --target host` wait for
    /// `--target headless`, which is the exact pair a developer runs side by side.
    #[test]
    fn independent_locks_do_not_contend() {
        let s = Scratch::new("lock-granularity");
        let layout = Layout::new(s.path());

        let host_build = LockGuard::acquire(
            &layout,
            LockKind::BuildCache {
                target: Target::Host,
            },
        )
        .unwrap();
        let headless_build = LockGuard::acquire(
            &layout,
            LockKind::BuildCache {
                target: Target::Headless,
            },
        )
        .unwrap();
        let host_package = LockGuard::acquire(
            &layout,
            LockKind::PackageOutput {
                target: Target::Host,
            },
        )
        .unwrap();
        let session = LockGuard::acquire(
            &layout,
            LockKind::DevSession {
                target: Target::Host,
                device: None,
            },
        )
        .unwrap();
        let other_device = LockGuard::acquire(
            &layout,
            LockKind::DevSession {
                target: Target::Host,
                device: Some("iphone-15"),
            },
        )
        .unwrap();

        let paths = [
            host_build.path(),
            headless_build.path(),
            host_package.path(),
            session.path(),
            other_device.path(),
        ];
        for (i, a) in paths.iter().enumerate() {
            for b in &paths[i + 1..] {
                assert_ne!(a, b, "two granularities share a file");
            }
            assert!(a.is_file());
        }

        // But the same session does contend.
        assert!(matches!(
            LockGuard::acquire(
                &layout,
                LockKind::DevSession {
                    target: Target::Host,
                    device: Some("iphone-15"),
                },
            ),
            Err(LockError::Held { .. })
        ));
    }

    #[test]
    fn a_lock_records_who_holds_it() {
        let s = Scratch::new("lock-holder");
        let layout = Layout::new(s.path());
        let kind = LockKind::PackageOutput {
            target: Target::Headless,
        };
        assert!(LockGuard::holder(&layout, kind).is_none());

        let mut guard = LockGuard::acquire(&layout, kind).unwrap();
        let holder = LockGuard::holder(&layout, kind).unwrap();
        assert_eq!(holder.pid, std::process::id());
        assert!(holder.age().unwrap() < Duration::from_secs(60));
        assert!(holder.to_string().starts_with("pid "));
        assert_eq!(holder.endpoint, None);

        guard.publish("127.0.0.1:4000 abc", Some("5e55")).unwrap();
        let published = LockGuard::holder(&layout, kind).unwrap();
        assert_eq!(published.endpoint.as_deref(), Some("127.0.0.1:4000 abc"));
        assert_eq!(published.session.as_deref(), Some("5e55"));
        assert_eq!(
            (published.pid, published.acquired_unix),
            (holder.pid, holder.acquired_unix)
        );
        assert!(LockGuard::acquire(&layout, kind).is_err(), "still held");
        drop(guard);
        assert!(LockGuard::holder(&layout, kind).is_none(), "released");
    }

    /// A published lock names a token, so only its owner reads it.
    #[cfg(unix)]
    #[test]
    fn a_published_lock_is_readable_by_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt;
        let s = Scratch::new("lock-private");
        let layout = Layout::new(s.path());
        let kind = LockKind::DevSession {
            target: Target::Host,
            device: None,
        };
        let mut guard = LockGuard::acquire(&layout, kind).unwrap();
        guard.publish("127.0.0.1:4000 abc", None).unwrap();
        let mode = fs::metadata(guard.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        guard.publish("127.0.0.1:4001 def", None).unwrap();
        let mode = fs::metadata(guard.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "published again");
    }

    /// A lock nobody refreshed for the stale period is taken over, and the
    /// guard names whom it replaced; a refreshed one never is.
    #[test]
    fn a_stale_lock_is_taken_over_and_a_live_one_is_not() {
        let s = Scratch::new("lock-stale");
        let layout = Layout::new(s.path());
        let kind = LockKind::DevSession {
            target: Target::Host,
            device: None,
        };
        let guard = LockGuard::acquire(&layout, kind).unwrap();
        let path = guard.path().to_path_buf();
        assert_eq!(LockGuard::held(&layout).len(), 1);
        drop(guard);

        // A process that died holding it: the file stays, unrefreshed.
        fs::write(&path, "4123\n1700000000\ndev session for `host`\n").unwrap();
        assert!(LockGuard::acquire(&layout, kind).is_err(), "fresh is held");
        let old = SystemTime::now() - LOCK_STALE - Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(LockGuard::held(&layout).is_empty(), "stale is not held");
        let retaken = LockGuard::acquire(&layout, kind).unwrap();
        assert_eq!(retaken.replaced().map(|h| h.pid), Some(4123));
        assert_eq!(
            LockGuard::holder(&layout, kind).unwrap().pid,
            std::process::id()
        );
    }

    /// A holder that stalled while its lock was taken over neither publishes
    /// into nor removes the new holder's file.
    #[test]
    fn a_lock_taken_over_is_left_to_its_new_holder() {
        let s = Scratch::new("lock-taken-over");
        let layout = Layout::new(s.path());
        let kind = LockKind::DevSession {
            target: Target::Host,
            device: None,
        };
        let mut guard = LockGuard::acquire(&layout, kind).unwrap();
        let path = guard.path().to_path_buf();
        let taken = "4123\n1700000000\ndev session for `host`\n";
        fs::write(&path, taken).unwrap();
        assert!(guard.publish("127.0.0.1:1 token", None).is_err());
        drop(guard);
        assert_eq!(fs::read_to_string(&path).unwrap(), taken);
    }

    /// A truncated or hand-edited lock file must still produce a report. Failing to
    /// parse would turn a recoverable stale lock into an unexplained error.
    #[test]
    fn a_malformed_lock_file_still_names_something() {
        let holder = LockHolder::decode("");
        assert_eq!(holder.pid, 0);
        assert_eq!(holder.description, "unknown");
        assert_eq!(LockHolder::decode("nonsense\n").pid, 0);

        let round_trip = LockHolder {
            pid: 4123,
            acquired_unix: 1_700_000_000,
            description: "build cache for `host`".to_string(),
            endpoint: None,
            session: None,
            host: None,
        };
        assert_eq!(LockHolder::decode(&round_trip.encode()), round_trip);
        let published = LockHolder {
            endpoint: Some("127.0.0.1:4000 abc".to_string()),
            ..round_trip.clone()
        };
        assert_eq!(LockHolder::decode(&published.encode()), published);
        let session = LockHolder {
            session: Some("5e55".to_string()),
            ..published
        };
        assert_eq!(LockHolder::decode(&session.encode()), session);
        let hosted = LockHolder {
            host: Some("box pid:[4026531836]".to_string()),
            ..round_trip.clone()
        };
        assert_eq!(LockHolder::decode(&hosted.encode()), hosted);
    }

    /// Every field keeps its line, so a reader that knows only the first
    /// five still finds the endpoint and session where they always were.
    #[test]
    fn a_lock_file_keeps_each_field_on_its_line() {
        let holder = LockHolder {
            pid: 4123,
            acquired_unix: 1_700_000_000,
            description: "dev session for `host`".to_string(),
            endpoint: Some("127.0.0.1:4000 abc".to_string()),
            session: None,
            host: Some("box".to_string()),
        };
        let text = holder.encode();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "4123",
                "1700000000",
                "dev session for `host`",
                "127.0.0.1:4000 abc",
                "",
                "box"
            ]
        );
        // A lock written before the host line goes stale by age alone.
        let legacy = LockHolder::decode("4123\n1700000000\ndev session for `host`\n");
        assert_eq!(legacy.host, None);
        assert!(!legacy.has_ended());
    }

    /// The pid of a process that has ended: a child of this one, waited for.
    fn ended_pid() -> u32 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    /// A lock file naming `pid` on `host`, taken now.
    fn lock_text(pid: u32, host: Option<&str>) -> String {
        LockHolder {
            pid,
            acquired_unix: unix_seconds(),
            description: "dev session for `host`".to_string(),
            endpoint: None,
            session: None,
            host: host.map(str::to_string),
        }
        .encode()
    }

    /// A lock whose holder was killed is taken over at once, not after the
    /// stale period, and so is a takeover claim its claimant left; a pid
    /// recorded on another host is not probed, and a live one keeps its lock.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_lock_whose_holder_ended_is_taken_over_at_once() {
        let s = Scratch::new("lock-ended");
        let layout = Layout::new(s.path());
        let kind = LockKind::DevSession {
            target: Target::Host,
            device: None,
        };
        let host = this_host().expect("this host names itself");
        let path = layout.locks().join(kind.file_name());
        fs::create_dir_all(layout.locks()).unwrap();
        let dead = ended_pid();

        fs::write(&path, lock_text(std::process::id(), Some(host))).unwrap();
        assert!(LockGuard::acquire(&layout, kind).is_err(), "a live holder");
        fs::write(&path, lock_text(dead, Some("elsewhere"))).unwrap();
        assert!(
            LockGuard::acquire(&layout, kind).is_err(),
            "a pid of another host"
        );

        fs::write(&path, lock_text(dead, Some(host))).unwrap();
        let claim = path.with_extension("lock.takeover");
        fs::write(&claim, lock_text(dead, Some(host))).unwrap();
        assert!(LockGuard::held(&layout).is_empty(), "an ended holder");
        let retaken = LockGuard::acquire(&layout, kind).unwrap();
        assert_eq!(retaken.replaced().map(|h| h.pid), Some(dead));
        let holder = LockGuard::holder(&layout, kind).unwrap();
        assert_eq!(holder.pid, std::process::id());
        assert_eq!(holder.host.as_deref(), Some(host));
        assert!(!claim.exists(), "the claim is cleared and released");
    }

    /// A contender that judged a lock stale before another took it over must
    /// leave the lock taken since alone.
    #[test]
    fn a_takeover_leaves_a_lock_taken_since_alone() {
        let s = Scratch::new("lock-taken-since");
        let layout = Layout::new(s.path());
        let kind = LockKind::DevSession {
            target: Target::Host,
            device: None,
        };
        let stale = LockHolder::decode("4123\n1700000000\ndev session for `host`\n");
        let guard = LockGuard::acquire(&layout, kind).unwrap();
        assert!(!take_over(guard.path(), &stale, kind).unwrap());
        let holder = LockGuard::holder(&layout, kind).unwrap();
        assert_eq!(holder.pid, std::process::id());
        assert!(!guard.path().with_extension("lock.takeover").exists());
    }

    /// Contenders racing to take over one stale lock leave exactly one holder.
    #[test]
    fn concurrent_takeovers_of_one_stale_lock_leave_one_holder() {
        const CONTENDERS: usize = 8;
        let s = Scratch::new("lock-race");
        let layout = Layout::new(s.path());
        let kind = LockKind::DevSession {
            target: Target::Host,
            device: None,
        };
        let path = layout.locks().join(kind.file_name());
        fs::create_dir_all(layout.locks()).unwrap();
        let old = SystemTime::now() - LOCK_STALE - Duration::from_secs(1);
        for round in 0..20 {
            fs::write(&path, "4123\n1700000000\ndev session for `host`\n").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(old)
                .unwrap();
            let start = std::sync::Barrier::new(CONTENDERS);
            let outcomes: Vec<Result<LockGuard, bool>> = std::thread::scope(|scope| {
                let contenders: Vec<_> = (0..CONTENDERS)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            LockGuard::acquire(&layout, kind)
                                .map_err(|err| matches!(err, LockError::Held { .. }))
                        })
                    })
                    .collect();
                contenders.into_iter().map(|c| c.join().unwrap()).collect()
            });
            let holders = outcomes.iter().filter(|o| o.is_ok()).count();
            assert_eq!(holders, 1, "round {round}");
            assert!(
                outcomes.iter().all(|o| matches!(o, Ok(_) | Err(true))),
                "round {round}: a loser sees the lock held"
            );
            assert_eq!(
                LockGuard::holder(&layout, kind).unwrap().pid,
                std::process::id()
            );
            assert!(!path.with_extension("lock.takeover").exists());
            drop(outcomes);
            assert!(!path.exists(), "round {round}: released");
        }
    }
}
