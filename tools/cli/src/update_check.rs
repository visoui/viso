//! The look for a newer `viso`: every two hours a command run at a terminal
//! starts a detached `viso __update-check`, which reads the registry's index
//! and writes what it found to `~/.viso/update-check.json`; a command that
//! finds a release newer than itself there says so once in each period. The
//! command never waits on the network.
//!
//! Nothing is looked for, or said, under `--json`, `--quiet` or `--offline`,
//! off a terminal, in CI (`CI` set) or with `VISO_NO_UPDATE_CHECK` set.

use std::path::PathBuf;
use std::process::{Command as Process, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use viso_ende::JsonValue;

use crate::args::{Cli, Command};
use crate::release::{self, Index, Version};
use crate::toolchain::download::Curl;

/// How often it looks, and how often it says what it found, in seconds.
const PERIOD: u64 = 2 * 60 * 60;

/// The argument the detached look runs as.
pub const CHILD: &str = "__update-check";

/// The crate the CLI is published as.
pub const CLI_CRATE: &str = "viso-cli";

/// What the last look found, and when it was last said.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Record {
    /// When a look last started, in seconds since the epoch.
    checked_at: u64,
    /// The newest release it found.
    latest: Option<String>,
    /// When a newer release was last said, and which.
    notified_at: u64,
    notified: Option<String>,
}

impl Record {
    fn read() -> Record {
        let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else {
            return Record::default();
        };
        let Ok(json) = JsonValue::parse(&text) else {
            return Record::default();
        };
        let number = |key| {
            json.get(key)
                .and_then(JsonValue::as_f64)
                .map_or(0, |n| n as u64)
        };
        let string = |key| json.get(key).and_then(JsonValue::as_str).map(str::to_owned);
        Record {
            checked_at: number("checked_at"),
            latest: string("latest"),
            notified_at: number("notified_at"),
            notified: string("notified"),
        }
    }

    fn write(&self) {
        let Some(path) = path() else {
            return;
        };
        let mut w = viso_ende::JsonWriter::new();
        w.begin_object();
        w.name("checked_at");
        w.uint(self.checked_at);
        w.name("latest");
        match &self.latest {
            Some(latest) => w.string(latest),
            None => w.null(),
        }
        w.name("notified_at");
        w.uint(self.notified_at);
        w.name("notified");
        match &self.notified {
            Some(notified) => w.string(notified),
            None => w.null(),
        }
        w.end_object();
        let mut text = w.into_string();
        text.push('\n');
        let _ = crate::atomic::write(&path, text.as_bytes());
    }
}

fn path() -> Option<PathBuf> {
    viso_project::DeviceStore::home().map(|store| store.root().join("update-check.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// This CLI's version.
pub fn current() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is SemVer")
}

/// Whether this run may look and say: a person at a terminal, asking for
/// neither JSON nor quiet, outside CI.
fn at_a_person(cli: &Cli) -> bool {
    use std::io::IsTerminal;
    let off = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    !cli.global.json
        && !cli.global.quiet
        && !off("CI")
        && !off("VISO_NO_UPDATE_CHECK")
        && !matches!(
            cli.command,
            Command::Update(_) | Command::Lsp(_) | Command::Completion(_)
        )
        && std::io::stderr().is_terminal()
}

/// After a command: says a newer release the last look found, once a
/// period, and starts the next look when the period is up.
pub fn after(cli: &Cli) {
    if !at_a_person(cli) {
        return;
    }
    let mut record = Record::read();
    let now = now();
    let mut changed = false;
    let current = current();
    if let Some(latest) = record.latest.clone()
        && Version::parse(&latest).is_some_and(|latest| latest > current)
        && (record.notified.as_deref() != Some(&latest)
            || now.saturating_sub(record.notified_at) >= PERIOD)
    {
        eprintln!("[viso] viso {latest} is out, this is {current}: run `viso update`");
        record.notified = Some(latest);
        record.notified_at = now;
        changed = true;
    }
    let look = !cli.global.offline && now.saturating_sub(record.checked_at) >= PERIOD;
    if look {
        // Claimed, and written, before it starts: the commands run meanwhile
        // start no other, and it records over what is written; one that
        // fails waits the period too.
        record.checked_at = now;
        changed = true;
    }
    if changed {
        record.write();
    }
    if look {
        spawn();
    }
}

/// Starts the look, detached: it outlives the command, and the terminal's
/// interrupt does not reach it.
fn spawn() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = Process::new(exe);
    command
        .arg(CHILD)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP.
        command.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    let _ = command.spawn();
}

/// The detached look: reads the newest release from the index and records
/// it. Says nothing.
pub fn child() {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let Ok(releases) = Index::locate(&cwd).releases(CLI_CRATE, &Curl) else {
        return;
    };
    let newest = release::offer(&releases, &current(), None).newest;
    let mut record = Record::read();
    record.latest = newest.map(|r| r.version.to_string());
    record.write();
}

/// Records `latest` as the newest release, found by `viso update`.
pub fn found(latest: &Version) {
    let mut record = Record::read();
    record.checked_at = now();
    record.latest = Some(latest.to_string());
    record.write();
}
