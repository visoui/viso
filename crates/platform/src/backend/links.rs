//! The URLs, files and shortcuts a desktop app is opened with: the OS
//! starts the program with the URL or the file's path as an argument, or a
//! shortcut's id after `--viso-shortcut=`, and a second start hands it to
//! the instance already running. A file goes between starts as its `file:`
//! URI, a shortcut as `viso-shortcut:<id>`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::drop::{file_path, file_uri};
use crate::event::RawEvent;

/// The URL schemes the app declares, as its build names them
/// (`VISO_URL_SCHEMES`, comma-separated); none for a build that names none.
pub(crate) fn declared_schemes() -> impl Iterator<Item = &'static str> + Clone {
    option_env!("VISO_URL_SCHEMES")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Whether `url` is an absolute URL of one of `schemes`, with no control
/// character in it.
pub(crate) fn is_link<'a>(url: &str, mut schemes: impl Iterator<Item = &'a str>) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && !url.chars().any(char::is_control)
        && schemes.any(|s| s.eq_ignore_ascii_case(scheme))
}

/// The extensions of the document types the app declares, as its build
/// names them (`VISO_DOCUMENTS`, comma-separated); none for a build that
/// names none.
pub(crate) fn declared_extensions() -> impl Iterator<Item = &'static str> + Clone {
    option_env!("VISO_DOCUMENTS")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The argument a start for one of the app's shortcuts carries, before the
/// shortcut's id: what a jump list's task and a desktop entry's action run.
pub(crate) const SHORTCUT_ARG: &str = "--viso-shortcut=";

/// What a shortcut's pick goes between starts as, before its id.
const SHORTCUT: &str = "viso-shortcut:";

/// The ids of the shortcuts the app declares, its desktop entry's actions,
/// as its build names them (`VISO_APP_SHORTCUTS`, comma-separated); none for
/// a build that names none.
pub(crate) fn declared_shortcuts() -> impl Iterator<Item = &'static str> + Clone {
    option_env!("VISO_APP_SHORTCUTS")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Whether the app declares a scheme, a document type or a shortcut, which
/// a start may be opened with, or sets its shortcuts at run time (the
/// `app-shortcuts` feature).
pub(crate) fn declares_any() -> bool {
    declared_schemes().next().is_some()
        || declared_extensions().next().is_some()
        || declared_shortcuts().next().is_some()
        || cfg!(feature = "app-shortcuts")
}

/// The shortcut a start's argument picks, as it goes between starts.
fn shortcut_in(arg: &str) -> Option<String> {
    let id = arg.strip_prefix(SHORTCUT_ARG)?;
    crate::AppShortcut::is_id(id).then(|| format!("{SHORTCUT}{id}"))
}

/// The file `arg` names, when it is one of `extensions` and there: a `file:`
/// URI, or a path, relative to `cwd` or absolute; made absolute.
fn document_in<'a>(
    arg: &str,
    mut extensions: impl Iterator<Item = &'a str>,
    cwd: &Path,
) -> Option<PathBuf> {
    let path = match file_path(arg) {
        Some(path) => path,
        None if arg.contains("://")
            || arg.starts_with('-')
            || arg.chars().any(char::is_control) =>
        {
            return None;
        }
        None => std::path::absolute(cwd.join(arg)).ok()?,
    };
    let ext = path.extension()?.to_str()?;
    (extensions.any(|e| e.eq_ignore_ascii_case(ext)) && path.is_file()).then_some(path)
}

/// What among `args` (the program's name excluded) opens the app, in order:
/// each URL of `schemes` as it is, each file of `extensions` as its `file:`
/// URI, each shortcut as `viso-shortcut:<id>`.
pub(crate) fn opens_in<'a>(
    args: impl IntoIterator<Item = OsString>,
    schemes: impl Iterator<Item = &'a str> + Clone,
    extensions: impl Iterator<Item = &'a str> + Clone,
    cwd: &Path,
) -> Vec<String> {
    args.into_iter()
        .filter_map(|arg| arg.into_string().ok())
        .filter_map(|arg| {
            if let Some(shortcut) = shortcut_in(&arg) {
                Some(shortcut)
            } else if is_link(&arg, schemes.clone()) && file_path(&arg).is_none() {
                Some(arg)
            } else {
                file_uri(&document_in(&arg, extensions.clone(), cwd)?)
            }
        })
        .collect()
}

/// The URLs and files of what the app declares that the program was
/// started with, as [`opens_in`] gives them.
pub(crate) fn launch_opens() -> Vec<String> {
    let cwd = std::env::current_dir().unwrap_or_default();
    opens_in(
        std::env::args_os().skip(1),
        declared_schemes(),
        declared_extensions(),
        &cwd,
    )
}

/// Whether `open`, handed over by another start, opens the app: a URL of a
/// declared scheme, the `file:` URI of a file of a declared type, or a
/// shortcut.
pub(crate) fn is_open(open: &str) -> bool {
    if let Some(id) = open.strip_prefix(SHORTCUT) {
        return crate::AppShortcut::is_id(id);
    }
    match file_path(open) {
        Some(path) => document_in(
            &path.to_string_lossy(),
            declared_extensions(),
            Path::new("/"),
        )
        .is_some(),
        None => is_link(open, declared_schemes()),
    }
}

/// The events for `opens`, in order: one for each link and shortcut, one
/// for each run of files.
pub(crate) fn events(opens: Vec<String>) -> Vec<RawEvent> {
    let mut out: Vec<RawEvent> = Vec::new();
    for open in opens {
        if let Some(id) = open.strip_prefix(SHORTCUT) {
            out.push(RawEvent::AppShortcut { id: id.to_owned() });
            continue;
        }
        match file_path(&open) {
            Some(path) => match out.last_mut() {
                Some(RawEvent::OpenFiles { paths }) => paths.push(path),
                _ => out.push(RawEvent::OpenFiles { paths: vec![path] }),
            },
            None => out.push(RawEvent::OpenUrl { url: open }),
        }
    }
    out
}

/// A name for this app's running instance: the executable's name and a hash
/// of its full path, so two copies of one app are two apps, and two apps of
/// one name are too.
pub(crate) fn instance_name() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    let exe = exe.canonicalize().unwrap_or(exe);
    let stem: String = exe
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(32)
        .collect();
    let path = exe.to_string_lossy();
    // Windows paths compare without case.
    let path = if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.into_owned()
    };
    format!("viso-{stem}-{:016x}", fnv1a(path.as_bytes()))
}

/// The 64-bit FNV-1a hash of `bytes`.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_urls_of_the_declared_schemes_are_links() {
        let schemes = ["notes", "x-notes"];
        let args = [
            "--verbose",
            "notes://open/42",
            "localhost:8080",
            "NOTES:item",
            "https://example.com",
            "notes:",
            "x-notes://a\nb",
            "x-notes:/b",
        ]
        .map(OsString::from);
        let cwd = Path::new("/");
        assert_eq!(
            opens_in(args, schemes.iter().copied(), [].into_iter(), cwd),
            ["notes://open/42", "NOTES:item", "x-notes:/b"]
        );
        let none = opens_in(
            [OsString::from("notes://a")],
            [].into_iter(),
            [].into_iter(),
            cwd,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn files_of_the_declared_extensions_open_as_their_uris() {
        let dir = std::env::temp_dir().join(format!("viso-links-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub dir")).unwrap();
        for file in ["a.note", "sub dir/B.NOTE", "c.txt"] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        let uri = |name: &str| file_uri(&dir.join(name)).unwrap();
        let args = [
            "a.note".to_owned(),
            "--verbose".to_owned(),
            "notes://open/1".to_owned(),
            "c.txt".to_owned(),
            "missing.note".to_owned(),
            dir.join("sub dir/B.NOTE").display().to_string(),
            uri("a.note"),
        ]
        .map(OsString::from);
        let opens = opens_in(args, ["notes"].into_iter(), ["note"].into_iter(), &dir);
        assert_eq!(
            opens,
            [
                uri("a.note"),
                "notes://open/1".to_owned(),
                uri("sub dir/B.NOTE"),
                uri("a.note"),
            ]
        );
        assert_eq!(
            events(opens),
            [
                RawEvent::OpenFiles {
                    paths: vec![dir.join("a.note")]
                },
                RawEvent::OpenUrl {
                    url: "notes://open/1".to_owned()
                },
                RawEvent::OpenFiles {
                    paths: vec![dir.join("sub dir/B.NOTE"), dir.join("a.note")]
                },
            ]
        );
        // A `file:` URI is no link, whichever schemes are declared.
        assert!(
            opens_in(
                [OsString::from(uri("c.txt"))],
                ["file"].into_iter(),
                [].into_iter(),
                &dir
            )
            .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_shortcut_s_argument_opens_it_between_the_links() {
        let args = [
            "--viso-shortcut=compose",
            "notes://open/1",
            "--viso-shortcut=",
            "--viso-shortcut=a b",
            "--viso-shortcut=inbox-2",
        ]
        .map(OsString::from);
        let opens = opens_in(args, ["notes"].into_iter(), [].into_iter(), Path::new("/"));
        assert_eq!(
            opens,
            [
                "viso-shortcut:compose",
                "notes://open/1",
                "viso-shortcut:inbox-2"
            ]
        );
        assert!(
            opens
                .iter()
                .all(|open| !open.starts_with("viso-shortcut:") || is_open(open))
        );
        assert!(!is_open("viso-shortcut:a b"));
        assert_eq!(
            events(opens),
            [
                RawEvent::AppShortcut {
                    id: "compose".to_owned()
                },
                RawEvent::OpenUrl {
                    url: "notes://open/1".to_owned()
                },
                RawEvent::AppShortcut {
                    id: "inbox-2".to_owned()
                },
            ]
        );
    }

    #[test]
    fn an_instance_is_named_by_its_executable() {
        let name = instance_name();
        assert!(name.starts_with("viso-"), "{name}");
        assert_eq!(name, instance_name());
        assert_ne!(fnv1a(b"/a/notes"), fnv1a(b"/b/notes"));
    }
}
