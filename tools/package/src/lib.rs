//! Wrapping a built app for a target that cannot run a bare executable.
//!
//! - [`apple`]: an iOS `.app` with its Info.plist, signed ad-hoc for the
//!   simulator or with an identity and provisioning profile for a device;
//!   [`appex`] compiles the app extensions its packages carry (widgets,
//!   notification services) into its `PlugIns`.
//! - [`android`]: the Android SDK and NDK, the Cargo environment that links an
//!   app as the shared library the Java shell loads, and the signed APK;
//!   [`maven`] resolves the Maven libraries the app's packages declare, and
//!   [`aar`] reads each as the APK takes it in.
//! - [`web`]: the `wasm-bindgen` glue, the page that loads it and the files a
//!   server hands out.
//! - [`windows`]: the icon and version linked into the executable, the MSIX
//!   and the signature of both.
//! - [`linux`]: the desktop entry that launches the app.
//! - [`archive`]: the zip and tar a package ships in, the same bytes for the
//!   same files.
//! - [`fragment`]: what the packages an app links carry for its platform —
//!   manifest entries, Info.plist keys, entitlements, service worker code —
//!   merged into the app's own; [`plist`] reads, merges and writes property
//!   lists.
//!
//! Each step runs the platform's own tool through the [`Runner`] the caller
//! installs, the CLI's showing and ending it as every program it starts; a
//! failure is a message naming the tool and what it said.

pub mod aar;
pub mod android;
pub mod appex;
pub mod apple;
pub mod archive;
pub mod base64;
pub mod fragment;
pub mod linux;
pub mod maven;
pub mod plist;
pub mod web;
pub mod windows;
mod xml;

pub use fragment::Fragment;

/// What an app asks the system to let it use; each platform names it its
/// own way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Camera,
    Microphone,
    Location,
    Photos,
    Contacts,
    Calendars,
    /// Apple's reminders; nothing elsewhere.
    Reminders,
    Bluetooth,
    Notifications,
    /// Verifying the user by face or fingerprint.
    Biometrics,
    /// Reaching servers: asked of the package on Android and Windows, which
    /// otherwise keep a release build offline.
    Network,
}

/// What the system opens an app for: the URLs of its schemes and hosts, and
/// the files of its document types.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Links {
    /// Custom schemes, lowercase, without `://`.
    pub schemes: Vec<String>,
    /// Hosts whose `https` links open the app once the site vouches for it;
    /// `*.` takes every subdomain.
    pub hosts: Vec<String>,
    /// The kinds of file it opens.
    pub documents: Vec<Document>,
    /// The actions offered beside its icon, which start it too: a desktop
    /// entry's actions (Linux), the quick actions it has before it sets its
    /// own (iOS).
    pub shortcuts: Vec<Shortcut>,
}

/// An action offered beside the app's icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    /// What the app hears: ASCII letters, digits and `-`.
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
}

impl Links {
    /// Whether no URL and no file opens the app (its shortcuts aside).
    pub fn is_empty(&self) -> bool {
        self.schemes.is_empty() && self.hosts.is_empty() && self.documents.is_empty()
    }
}

/// A kind of file an app opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// The name the system shows for such files.
    pub name: String,
    /// The file name extensions, lowercase, without the dot; at least one.
    pub extensions: Vec<String>,
    /// The MIME types declared for it; perhaps none.
    pub mime: Vec<String>,
    /// Whether the app edits such files, rather than only showing them.
    pub editor: bool,
    /// Whether the kind is the app's own, declared to the system by it.
    pub owned: bool,
}

impl Document {
    /// Its MIME types: the declared ones, then each well-known extension's,
    /// else `application/x-<extension>` for its first.
    pub fn mime_types(&self) -> Vec<String> {
        let mut out = self.mime.clone();
        if !self.owned {
            for ext in &self.extensions {
                if let Some(known) = well_known(ext)
                    && !out.iter().any(|m| m == known.mime)
                {
                    out.push(known.mime.to_owned());
                }
            }
        }
        if out.is_empty() {
            out.push(format!("application/x-{}", self.extensions[0]));
        }
        out
    }

    /// The extensions the system may not know: every one of a kind of the
    /// app's own, else those not [well known](well_known).
    pub fn unknown_extensions(&self) -> impl Iterator<Item = &str> {
        self.extensions
            .iter()
            .map(String::as_str)
            .filter(|ext| self.owned || well_known(ext).is_none())
    }
}

/// A kind of file every system knows, as each names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known {
    /// Apple's Uniform Type Identifier.
    pub uti: &'static str,
    pub mime: &'static str,
}

/// The kind of file the extension `ext` names on every system, when it is a
/// common one.
pub fn well_known(ext: &str) -> Option<Known> {
    let (uti, mime) = match ext {
        "txt" | "text" => ("public.plain-text", "text/plain"),
        "md" | "markdown" => ("net.daringfireball.markdown", "text/markdown"),
        "rtf" => ("public.rtf", "text/rtf"),
        "html" | "htm" => ("public.html", "text/html"),
        "xml" => ("public.xml", "application/xml"),
        "json" => ("public.json", "application/json"),
        "yaml" | "yml" => ("public.yaml", "application/yaml"),
        "csv" => ("public.comma-separated-values-text", "text/csv"),
        "tsv" => (
            "public.tab-separated-values-text",
            "text/tab-separated-values",
        ),
        "pdf" => ("com.adobe.pdf", "application/pdf"),
        "epub" => ("org.idpf.epub-container", "application/epub+zip"),
        "png" => ("public.png", "image/png"),
        "jpg" | "jpeg" => ("public.jpeg", "image/jpeg"),
        "gif" => ("com.compuserve.gif", "image/gif"),
        "webp" => ("org.webmproject.webp", "image/webp"),
        "heic" => ("public.heic", "image/heic"),
        "tif" | "tiff" => ("public.tiff", "image/tiff"),
        "bmp" => ("com.microsoft.bmp", "image/bmp"),
        "ico" => ("com.microsoft.ico", "image/vnd.microsoft.icon"),
        "svg" => ("public.svg-image", "image/svg+xml"),
        "mp3" => ("public.mp3", "audio/mpeg"),
        "m4a" => ("com.apple.m4a-audio", "audio/mp4"),
        "wav" => ("com.microsoft.waveform-audio", "audio/wav"),
        "mp4" => ("public.mpeg-4", "video/mp4"),
        "mov" => ("com.apple.quicktime-movie", "video/quicktime"),
        "zip" => ("public.zip-archive", "application/zip"),
        "gz" => ("org.gnu.gnu-zip-archive", "application/gzip"),
        "ics" => ("com.apple.ical.ics", "text/calendar"),
        "vcf" => ("public.vcard", "text/vcard"),
        "docx" => (
            "org.openxmlformats.wordprocessingml.document",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        "xlsx" => (
            "org.openxmlformats.spreadsheetml.sheet",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        "pptx" => (
            "org.openxmlformats.presentationml.presentation",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ),
        _ => return None,
    };
    Some(Known { uti, mime })
}

/// The orientations a mobile app turns to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientations {
    Any,
    Portrait,
    Landscape,
}

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// What runs a tool to its end and returns its stdout, or why it failed with
/// what it said.
pub type Runner = fn(&mut Command) -> Result<String, String>;

static RUNNER: OnceLock<Runner> = OnceLock::new();

/// Runs every tool from now on with `runner`; the first runner installed is
/// the one kept.
pub fn run_tools_with(runner: Runner) {
    let _ = RUNNER.set(runner);
}

/// Runs `cmd`, failing with its name and what it wrote if it does not succeed.
pub(crate) fn run(cmd: &mut Command) -> Result<(), String> {
    output(cmd).map(drop)
}

/// Runs `cmd` and returns its stdout.
pub(crate) fn output(cmd: &mut Command) -> Result<String, String> {
    match RUNNER.get() {
        Some(runner) => runner(cmd),
        None => plain(cmd),
    }
}

/// The runner when none is installed: `cmd` to its end, its output captured.
fn plain(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let said = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        return Err(format!(
            "{:?} failed ({}): {}",
            cmd.get_program(),
            out.status,
            said.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The entry of `dir` whose name sorts last by its numeric parts (the newest
/// version), among those `keep` accepts.
pub(crate) fn newest(dir: &Path, keep: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let key = |name: &str| -> Vec<u64> {
        name.split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect()
    };
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| keep(n))
        .max_by_key(|n| key(n))
        .map(|n| dir.join(n))
}

/// Collects the files under `dir` with `extension`, at any depth, in name
/// order.
pub(crate) fn files_under(
    dir: &Path,
    extension: &str,
    found: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files_under(&path, extension, found)?;
        } else if path.extension().is_some_and(|x| x == extension) {
            found.push(path);
        }
    }
    Ok(())
}

/// `std::fs` errors with the path they are about.
pub(crate) fn io<T>(path: &Path, result: std::io::Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(extensions: &[&str], mime: &[&str], owned: bool) -> Document {
        Document {
            name: "Doc".to_owned(),
            extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
            mime: mime.iter().map(|m| (*m).to_owned()).collect(),
            editor: true,
            owned,
        }
    }

    #[test]
    fn a_document_names_its_mime_types_and_the_extensions_a_system_may_not_know() {
        let markdown = document(&["md", "markdown"], &[], false);
        assert_eq!(markdown.mime_types(), ["text/markdown"]);
        assert_eq!(markdown.unknown_extensions().count(), 0);
        let mixed = document(&["txt", "log"], &["text/x-log"], false);
        assert_eq!(mixed.mime_types(), ["text/x-log", "text/plain"]);
        assert_eq!(mixed.unknown_extensions().collect::<Vec<_>>(), ["log"]);
        let own = document(&["note", "md"], &[], true);
        assert_eq!(own.mime_types(), ["application/x-note"]);
        assert_eq!(own.unknown_extensions().collect::<Vec<_>>(), ["note", "md"]);
    }

    #[test]
    fn newest_orders_versions_numerically() {
        let dir = std::env::temp_dir().join(format!("viso-package-newest-{}", std::process::id()));
        for v in ["9.0.0", "36.1.0", "37.0.0", "android-36", "android-36.1"] {
            std::fs::create_dir_all(dir.join(v)).unwrap();
        }
        let digits = |n: &str| n.starts_with(|c: char| c.is_ascii_digit());
        assert_eq!(newest(&dir, digits), Some(dir.join("37.0.0")));
        assert_eq!(
            newest(&dir, |n| n.starts_with("android-")),
            Some(dir.join("android-36.1"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
