//! Releases on the registry: the versions a crate is published at, as the
//! sparse index Cargo reads lists them, where that index is, how a binary
//! was installed, and the newest release a machine can take.
//!
//! The index is Cargo's own: the registry `crates-io` is replaced with in a
//! Cargo configuration (a mirror), read as a sparse index, or crates.io's.
//! `VISO_REGISTRY_INDEX` names another, an `https://` URL or a directory laid
//! out as a sparse index is. Nothing here asks crates.io's web API.

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use viso_ende::JsonValue;

use crate::toolchain::download::{self, Failure, Transfer};

/// crates.io's sparse index.
pub const CRATES_IO: &str = "https://index.crates.io/";

/// A version as SemVer orders it: `1.2.3`, `0.4.0-beta.2`. Build metadata is
/// dropped; it orders nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// The pre-release identifiers, empty for a release.
    pub pre: Vec<Identifier>,
}

/// A pre-release identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identifier {
    Numeric(u64),
    Alphanumeric(String),
}

impl Version {
    /// The version `text` spells, `None` for one SemVer does not allow.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        let text = text.split_once('+').map_or(text, |(version, _)| version);
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let number = |part: Option<&str>| -> Option<u64> {
            let part = part?;
            let leading_zero = part.len() > 1 && part.starts_with('0');
            (!part.is_empty() && !leading_zero && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok())?
        };
        let (major, minor, patch) = (
            number(parts.next())?,
            number(parts.next())?,
            number(parts.next())?,
        );
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => pre
                .split('.')
                .map(|id| {
                    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        None
                    } else if id.bytes().all(|b| b.is_ascii_digit()) {
                        id.parse().ok().map(Identifier::Numeric)
                    } else {
                        Some(Identifier::Alphanumeric(id.to_owned()))
                    }
                })
                .collect::<Option<_>>()?,
        };
        Some(Version {
            major,
            minor,
            patch,
            pre,
        })
    }

    /// The version a requirement such as `0.2`, `^0.2.1` or `=1.0.0` names:
    /// its lowest, missing parts zero. `None` for a range of more than one
    /// comparator or a wildcard.
    pub fn of_requirement(requirement: &str) -> Option<Version> {
        let bare = requirement
            .trim()
            .trim_start_matches(['^', '~', '='])
            .trim();
        if bare.contains([',', '*', '<', '>', ' ']) {
            return None;
        }
        let dots = bare.split('-').next().unwrap_or(bare).matches('.').count();
        let padded = match dots {
            0 => format!("{bare}.0.0"),
            1 => format!("{bare}.0"),
            _ => bare.to_owned(),
        };
        Version::parse(&padded)
    }

    /// Whether it is a pre-release.
    pub fn is_pre(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let order = match (a, b) {
                            (Identifier::Numeric(a), Identifier::Numeric(b)) => a.cmp(b),
                            (Identifier::Numeric(_), Identifier::Alphanumeric(_)) => Ordering::Less,
                            (Identifier::Alphanumeric(_), Identifier::Numeric(_)) => {
                                Ordering::Greater
                            }
                            (Identifier::Alphanumeric(a), Identifier::Alphanumeric(b)) => a.cmp(b),
                        };
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (i, id) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match id {
                Identifier::Numeric(n) => write!(f, "{n}")?,
                Identifier::Alphanumeric(s) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

/// One published version of a crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Taken back: Cargo picks it for no new requirement.
    pub yanked: bool,
    /// The oldest Rust it builds with, where it says.
    pub rust_version: Option<Version>,
}

/// The releases a crate's index file lists, one JSON object a line.
///
/// # Errors
///
/// A line that is not an index entry.
pub fn parse_index(text: &str) -> Result<Vec<Release>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, line)| {
            let entry = JsonValue::parse(line).map_err(|e| format!("line {}: {e}", at + 1))?;
            let version = entry
                .get("vers")
                .and_then(JsonValue::as_str)
                .and_then(Version::parse)
                .ok_or_else(|| format!("line {}: no version", at + 1))?;
            Ok(Release {
                version,
                yanked: entry
                    .get("yanked")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                rust_version: entry
                    .get("rust_version")
                    .and_then(JsonValue::as_str)
                    .and_then(Version::of_requirement),
            })
        })
        .collect()
}

/// What the releases offer a machine at `current`, building with `rustc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The newest release: no pre-release unless `current` is one.
    pub newest: Option<Release>,
    /// The newest of those `rustc` builds, where `rustc` is known.
    pub buildable: Option<Release>,
}

/// The newest of `releases` past none yanked, a pre-release only for a
/// machine already on one, and the newest `rustc` builds.
pub fn offer(releases: &[Release], current: &Version, rustc: Option<&Version>) -> Offer {
    let candidates = || {
        releases
            .iter()
            .filter(|r| !r.yanked && (current.is_pre() || !r.version.is_pre()))
    };
    let newest = candidates()
        .max_by(|a, b| a.version.cmp(&b.version))
        .cloned();
    let buildable = candidates()
        .filter(|r| match (&r.rust_version, rustc) {
            (Some(needs), Some(rustc)) => needs <= rustc,
            _ => true,
        })
        .max_by(|a, b| a.version.cmp(&b.version))
        .cloned();
    Offer { newest, buildable }
}

/// The version `rustc --version` reports: `rustc 1.98.0 (…)`.
pub fn rustc_version(said: &str) -> Option<Version> {
    let word = said.split_whitespace().nth(1)?;
    Version::parse(word)
}

/// Where a crate's entry lies below an index's root.
pub fn index_path(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    match name.len() {
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    }
}

/// A sparse index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Index {
    /// Over HTTPS, its root ending in `/`.
    Remote(String),
    /// A directory laid out as one.
    Local(PathBuf),
}

/// Why a crate's releases could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetch {
    /// The index has no such crate.
    Unpublished,
    /// `--offline` forbids the network.
    Offline,
    /// It could not be reached, or what it said is not an index.
    Failed(String),
}

impl Index {
    /// The index this machine reads crates.io's crates from, as
    /// `VISO_REGISTRY_INDEX`, then the Cargo configuration of `cwd` and of
    /// Cargo's home, say.
    pub fn locate(cwd: &Path) -> Index {
        if let Some(named) = std::env::var_os("VISO_REGISTRY_INDEX").filter(|v| !v.is_empty()) {
            let named = named.to_string_lossy().into_owned();
            return match remote(&named) {
                Some(url) => Index::Remote(url),
                None => Index::Local(PathBuf::from(named)),
            };
        }
        configs(cwd)
            .iter()
            .find_map(replaced)
            .map_or_else(|| Index::Remote(CRATES_IO.to_owned()), Index::Remote)
    }

    /// Where it is, for a reader.
    pub fn describe(&self) -> String {
        match self {
            Index::Remote(url) => url.clone(),
            Index::Local(dir) => dir.display().to_string(),
        }
    }

    /// The releases of `name` it lists.
    ///
    /// # Errors
    ///
    /// The crate is not on it, the network is forbidden or fails, or what it
    /// lists is not an index.
    pub fn releases(&self, name: &str, transfer: &dyn Transfer) -> Result<Vec<Release>, Fetch> {
        let text = match self {
            Index::Local(dir) => match fs::read_to_string(dir.join(index_path(name))) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(Fetch::Unpublished);
                }
                Err(e) => return Err(Fetch::Failed(format!("{}: {e}", dir.display()))),
            },
            Index::Remote(root) => {
                let url = format!("{root}{}", index_path(name));
                match download::text(&url, transfer) {
                    Ok(text) => text,
                    Err(Failure::Offline(_)) => return Err(Fetch::Offline),
                    Err(Failure::Transfer(why)) if why.contains("404") => {
                        return Err(Fetch::Unpublished);
                    }
                    Err(Failure::Transfer(why) | Failure::Integrity(why)) => {
                        return Err(Fetch::Failed(why));
                    }
                    Err(Failure::Interrupted) => {
                        return Err(Fetch::Failed("interrupted".to_owned()));
                    }
                }
            }
        };
        parse_index(&text).map_err(Fetch::Failed)
    }
}

/// The `https://` root a sparse registry's `registry` value names, ending in
/// `/`: `sparse+https://…` or a plain `https://…`.
fn remote(value: &str) -> Option<String> {
    let url = value.strip_prefix("sparse+").unwrap_or(value);
    url.starts_with("https://").then(|| {
        if url.ends_with('/') {
            url.to_owned()
        } else {
            format!("{url}/")
        }
    })
}

/// The Cargo configuration files that apply in `cwd`, nearest first, then
/// Cargo's home's.
fn configs(cwd: &Path) -> Vec<toml_edit::DocumentMut> {
    let mut dirs: Vec<PathBuf> = cwd.ancestors().map(|dir| dir.join(".cargo")).collect();
    if let Some(home) = cargo_home() {
        dirs.push(home);
    }
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for dir in dirs {
        if seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        for name in ["config.toml", "config"] {
            if let Ok(text) = fs::read_to_string(dir.join(name))
                && let Ok(doc) = text.parse::<toml_edit::DocumentMut>()
            {
                found.push(doc);
                break;
            }
        }
    }
    found
}

/// The sparse index `config` replaces crates.io's with, where it names one.
fn replaced(config: &toml_edit::DocumentMut) -> Option<String> {
    let sources = config.get("source")?;
    let with = sources.get("crates-io")?.get("replace-with")?.as_str()?;
    let registry = sources.get(with)?.get("registry")?.as_str()?;
    remote(registry).filter(|_| registry.starts_with("sparse+"))
}

/// Cargo's home: `$CARGO_HOME`, or `~/.cargo`.
pub fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home().map(|home| home.join(".cargo")))
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// How a binary was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// `cargo install` from a registry, at a version.
    Registry(Version),
    /// `cargo install --path`, from a checkout.
    Path(PathBuf),
    /// `cargo install --git`.
    Git(String),
    /// Not by Cargo, or not the binary that runs.
    Unknown,
}

/// How the crate `krate`'s binary `bin` at `exe` was installed, as Cargo's
/// record of what it installed under `cargo_home` says.
pub fn installed(cargo_home: &Path, krate: &str, bin: &str, exe: &Path) -> Installed {
    let file = if cfg!(windows) {
        format!("{bin}.exe")
    } else {
        bin.to_owned()
    };
    let installed_at = cargo_home.join("bin").join(file);
    let same =
        |a: &Path, b: &Path| match (viso_project::canonicalize(a), viso_project::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
    if !same(exe, &installed_at) {
        return Installed::Unknown;
    }
    let Ok(text) = fs::read_to_string(cargo_home.join(".crates2.json")) else {
        return Installed::Unknown;
    };
    let Ok(record) = JsonValue::parse(&text) else {
        return Installed::Unknown;
    };
    let Some(JsonValue::Object(installs)) = record.get("installs") else {
        return Installed::Unknown;
    };
    installs
        .iter()
        .find(|(key, entry)| {
            key.split_whitespace().next() == Some(krate)
                && entry
                    .get("bins")
                    .and_then(JsonValue::as_array)
                    .is_some_and(|bins| bins.iter().any(|b| b.as_str() == Some(bin)))
        })
        .map_or(Installed::Unknown, |(key, _)| install_source(key))
}

/// What a `.crates2.json` key says of where it came from:
/// `name version (source)`.
fn install_source(key: &str) -> Installed {
    let mut words = key.splitn(3, ' ');
    let (_, version, source) = (words.next(), words.next(), words.next());
    let source = source
        .unwrap_or_default()
        .trim_start_matches('(')
        .trim_end_matches(')');
    if let Some(path) = source.strip_prefix("path+file://") {
        return Installed::Path(PathBuf::from(file_url_path(path)));
    }
    if let Some(git) = source.strip_prefix("git+") {
        return Installed::Git(git.split('#').next().unwrap_or(git).to_owned());
    }
    if source.starts_with("registry+") || source.starts_with("sparse+") {
        return version
            .and_then(Version::parse)
            .map_or(Installed::Unknown, Installed::Registry);
    }
    Installed::Unknown
}

/// The path of a `file://` URL's rest, its `%XX` escapes decoded; a Windows
/// path loses the slash before its drive.
fn file_url_path(rest: &str) -> String {
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let Ok(byte) = u8::from_str_radix(&rest[i + 1..i + 3], 16)
        {
            bytes.push(byte);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let path = String::from_utf8_lossy(&bytes).into_owned();
    let drive = path.as_bytes();
    if drive.len() > 2 && drive[0] == b'/' && drive[2] == b':' {
        path[1..].to_owned()
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn versions_order_as_semver_does() {
        let ordered = [
            "0.0.1",
            "0.1.0-alpha",
            "0.1.0-alpha.1",
            "0.1.0-alpha.beta",
            "0.1.0-beta",
            "0.1.0-beta.2",
            "0.1.0-beta.11",
            "0.1.0-rc.1",
            "0.1.0",
            "0.1.1",
            "0.10.0",
            "1.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
        assert_eq!(v("1.2.3+build.7"), v("1.2.3"));
        assert_eq!(v("0.1.0-beta.2").to_string(), "0.1.0-beta.2");
        for bad in [
            "1.2",
            "01.2.3",
            "1.2.3.4",
            "1.2.x",
            "1.2.3-",
            "1.2.3-a..b",
            "",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_requirement_names_its_lowest_version() {
        assert_eq!(Version::of_requirement("0.2"), Some(v("0.2.0")));
        assert_eq!(Version::of_requirement("^0.2.1"), Some(v("0.2.1")));
        assert_eq!(Version::of_requirement("= 1.0.0"), Some(v("1.0.0")));
        assert_eq!(Version::of_requirement("~1"), Some(v("1.0.0")));
        assert_eq!(Version::of_requirement(">=1, <2"), None);
        assert_eq!(Version::of_requirement("1.*"), None);
    }

    #[test]
    fn an_index_file_lists_each_release() {
        let text = "{\"name\":\"viso\",\"vers\":\"0.0.1\",\"deps\":[],\"cksum\":\"0cb7\",\"features\":{},\"yanked\":false,\"pubtime\":\"2026-08-04T21:58:30Z\"}\n\
                    {\"name\":\"viso\",\"vers\":\"0.1.0\",\"deps\":[],\"cksum\":\"aa\",\"features\":{},\"yanked\":true,\"rust_version\":\"1.98\"}\n";
        let releases = parse_index(text).unwrap();
        assert_eq!(
            releases,
            [
                Release {
                    version: v("0.0.1"),
                    yanked: false,
                    rust_version: None,
                },
                Release {
                    version: v("0.1.0"),
                    yanked: true,
                    rust_version: Some(v("1.98.0")),
                },
            ]
        );
        assert!(parse_index("{\"name\":\"viso\"}").is_err());
        assert!(parse_index("not json").is_err());
    }

    #[test]
    fn the_offer_skips_what_is_yanked_or_pre_released_and_what_rust_cannot_build() {
        let release = |version: &str, yanked: bool, rust: Option<&str>| Release {
            version: v(version),
            yanked,
            rust_version: rust.map(v),
        };
        let releases = [
            release("0.1.0", false, Some("1.90.0")),
            release("0.2.0", false, Some("1.98.0")),
            release("0.3.0", true, None),
            release("0.4.0-beta.1", false, None),
        ];
        let offer = offer(&releases, &v("0.1.0"), Some(&v("1.95.0")));
        assert_eq!(offer.newest.map(|r| r.version), Some(v("0.2.0")));
        assert_eq!(offer.buildable.map(|r| r.version), Some(v("0.1.0")));
        let pre = super::offer(&releases, &v("0.4.0-alpha"), None);
        assert_eq!(pre.newest.map(|r| r.version), Some(v("0.4.0-beta.1")));
        assert_eq!(
            rustc_version("rustc 1.100.1 (20ddd0171 2026-11-25)"),
            Some(v("1.100.1"))
        );
    }

    #[test]
    fn a_crate_s_entry_lies_where_its_name_s_length_puts_it() {
        assert_eq!(index_path("a"), "1/a");
        assert_eq!(index_path("ab"), "2/ab");
        assert_eq!(index_path("abc"), "3/a/abc");
        assert_eq!(index_path("viso"), "vi/so/viso");
        assert_eq!(index_path("Viso-CLI"), "vi/so/viso-cli");
    }

    #[test]
    fn a_cargo_configuration_replaces_crates_io_with_a_sparse_mirror_only() {
        let doc = |text: &str| text.parse::<toml_edit::DocumentMut>().unwrap();
        let sparse = doc("[source.crates-io]\nreplace-with = \"rsproxy\"\n\
             [source.rsproxy]\nregistry = \"sparse+https://rsproxy.cn/index\"\n");
        assert_eq!(
            replaced(&sparse).as_deref(),
            Some("https://rsproxy.cn/index/")
        );
        let git = doc("[source.crates-io]\nreplace-with = \"ustc\"\n\
             [source.ustc]\nregistry = \"git://mirrors.ustc.edu.cn/crates.io-index\"\n");
        assert_eq!(replaced(&git), None);
        assert_eq!(replaced(&doc("[build]\njobs = 4\n")), None);
    }

    #[test]
    fn cargo_s_record_says_where_an_install_came_from() {
        assert_eq!(
            install_source(
                "viso-cli 0.2.0 (registry+https://github.com/rust-lang/crates.io-index)"
            ),
            Installed::Registry(v("0.2.0"))
        );
        assert_eq!(
            install_source("viso-cli 0.2.0 (sparse+https://index.crates.io/)"),
            Installed::Registry(v("0.2.0"))
        );
        assert_eq!(
            install_source("viso-cli 0.1.0 (path+file:///Users/me/code/my%20viso/tools/cli)"),
            Installed::Path(PathBuf::from("/Users/me/code/my viso/tools/cli"))
        );
        assert_eq!(
            install_source("viso-cli 0.1.0 (path+file:///C:/src/viso/tools/cli)"),
            Installed::Path(PathBuf::from("C:/src/viso/tools/cli"))
        );
        assert_eq!(
            install_source("viso-cli 0.1.0 (git+https://github.com/visoui/viso#0123abcd)"),
            Installed::Git("https://github.com/visoui/viso".to_owned())
        );
    }

    #[test]
    fn a_binary_is_cargo_s_only_where_cargo_put_it() {
        let home = std::env::temp_dir().join(format!("viso-release-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("bin")).unwrap();
        let exe = home
            .join("bin")
            .join(if cfg!(windows) { "viso.exe" } else { "viso" });
        fs::write(&exe, b"").unwrap();
        fs::write(
            home.join(".crates2.json"),
            "{\"installs\":{\"viso-cli 0.1.0 (registry+https://github.com/rust-lang/crates.io-index)\":{\"bins\":[\"viso\"]}}}",
        )
        .unwrap();
        assert_eq!(
            installed(&home, "viso-cli", "viso", &exe),
            Installed::Registry(v("0.1.0"))
        );
        let elsewhere = home.join("viso-copy");
        fs::write(&elsewhere, b"").unwrap();
        assert_eq!(
            installed(&home, "viso-cli", "viso", &elsewhere),
            Installed::Unknown
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_local_index_reads_its_files_and_misses_an_unpublished_crate() {
        let dir = std::env::temp_dir().join(format!("viso-release-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("vi/so")).unwrap();
        fs::write(
            dir.join("vi/so/viso"),
            "{\"name\":\"viso\",\"vers\":\"0.2.0\"}\n",
        )
        .unwrap();
        let index = Index::Local(dir.clone());
        let releases = index.releases("viso", &download::Curl).unwrap();
        assert_eq!(releases[0].version, v("0.2.0"));
        assert_eq!(
            index.releases("viso-cli", &download::Curl),
            Err(Fetch::Unpublished)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
