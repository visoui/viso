//! `viso upgrade`: moves the project's framework crates — `viso` and every
//! `viso-*` it takes from a registry — to this CLI's release, in every
//! `Cargo.toml` of its workspace, then has Cargo update the lockfile to them.
//! Path, Git and workspace-inherited dependencies stay as they are; a project
//! past this CLI is refused, and nothing is written unless all of it works.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::args::UpgradeArgs;
use crate::atomic;
use crate::build::cargo;
use crate::context::Context;
use crate::error::{
    ENV_CARGO_MANIFEST, RELEASE_INDEX, RELEASE_UNPUBLISHED, SUCCESS, UPGRADE_AHEAD, UPGRADE_LOCK,
    UPGRADE_WRITE,
};
use crate::output::Output;
use crate::process;
use crate::release::{Fetch, Index, Version};
use crate::toolchain::download::Curl;
use crate::update_check;

/// The dependency tables of a manifest, below its root or a `target.*` table.
const TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// One framework dependency a manifest names by version.
#[derive(Debug, Clone)]
struct Found {
    manifest: usize,
    /// The table it is in, dotted: `dependencies`, `target.'cfg(…)'.dependencies`.
    table: Vec<String>,
    /// Its key there.
    key: String,
    /// The crate, renamed or not.
    krate: String,
    requirement: String,
}

/// What `viso upgrade` does to one dependency.
#[derive(Debug, Clone)]
struct Change {
    found: Found,
    to: String,
}

/// One the run leaves alone, and why.
#[derive(Debug, Clone)]
struct Kept {
    found: Found,
    why: String,
}

/// A manifest of the workspace: where, and as read.
struct Manifest {
    path: PathBuf,
    text: String,
    doc: DocumentMut,
}

pub fn run(ctx: &Context<'_>, args: &UpgradeArgs, out: &mut Output) -> u8 {
    let project = match ctx.project(out) {
        Ok(project) => project,
        Err(code) => return code,
    };
    let own = project.root.join("Cargo.toml");
    if !own.is_file() {
        return out.failure(
            ENV_CARGO_MANIFEST,
            &format!(
                "`{}` has no `Cargo.toml` to upgrade",
                project.root.display()
            ),
            &[],
        );
    }
    let workspace = workspace_root(&project.root);
    let mut manifests = Vec::new();
    for path in manifest_paths(&own, workspace.as_deref()) {
        match read(&path) {
            Ok(manifest) => manifests.push(manifest),
            Err(why) => return out.failure(UPGRADE_WRITE, &why, &[]),
        }
    }

    let target = update_check::current();
    let to = target.to_string();
    let mut changes = Vec::new();
    let mut kept = Vec::new();
    let mut ahead = Vec::new();
    for found in manifests
        .iter()
        .enumerate()
        .flat_map(|(at, m)| framework(at, &m.doc))
    {
        match Version::of_requirement(&found.requirement) {
            None => kept.push(Kept {
                why: format!("`{}` is a range; edit it by hand", found.requirement),
                found,
            }),
            Some(v) if v == target => {}
            Some(v) if v > target => ahead.push(found),
            Some(_) => {
                let to = format!("{}{to}", operator(&found.requirement));
                changes.push(Change { found, to });
            }
        }
    }
    if !ahead.is_empty() {
        let notes = ahead
            .iter()
            .map(|f| {
                format!(
                    "{}: {} = \"{}\"",
                    shown(&manifests[f.manifest].path, &project.root),
                    f.krate,
                    f.requirement
                )
            })
            .collect::<Vec<_>>();
        return out.failure_next(
            UPGRADE_AHEAD,
            &format!("the project depends on a newer framework than this viso ({to})"),
            &notes,
            &["viso update".to_owned()],
        );
    }

    // Each crate moves only where the registry has it at the version.
    if !changes.is_empty() && !ctx.global.offline {
        let cwd = match ctx.cwd(out) {
            Ok(cwd) => cwd,
            Err(code) => return code,
        };
        let index = Index::locate(&cwd);
        let crates: BTreeSet<String> = changes.iter().map(|c| c.found.krate.clone()).collect();
        let mut missing = BTreeSet::new();
        for krate in &crates {
            let listed = match index.releases(krate, &Curl) {
                Ok(releases) => releases.iter().any(|r| !r.yanked && r.version == target),
                Err(Fetch::Unpublished) => false,
                Err(Fetch::Offline) => true,
                Err(Fetch::Failed(why)) => {
                    return out.failure(
                        RELEASE_INDEX,
                        &format!(
                            "cannot read {krate}'s releases from `{}`: {why}",
                            index.describe()
                        ),
                        &[],
                    );
                }
            };
            if !listed {
                if krate == "viso" {
                    return out.failure(
                        RELEASE_UNPUBLISHED,
                        &format!("`{}` lists no viso {to} to upgrade to", index.describe()),
                        &[],
                    );
                }
                missing.insert(krate.clone());
            }
        }
        changes.retain(|change| {
            let gone = missing.contains(&change.found.krate);
            if gone {
                kept.push(Kept {
                    found: change.found.clone(),
                    why: format!("the registry has no {} {to}", change.found.krate),
                });
            }
            !gone
        });
    }

    let write = !args.dry_run && !changes.is_empty();
    let mut locked = false;
    if write {
        for change in &changes {
            let manifest = &mut manifests[change.found.manifest];
            set(&mut manifest.doc, &change.found, &change.to);
        }
        let touched: BTreeSet<usize> = changes.iter().map(|c| c.found.manifest).collect();
        let mut written = Vec::new();
        for &at in &touched {
            let manifest = &manifests[at];
            if let Err(error) = atomic::write(&manifest.path, manifest.doc.to_string().as_bytes()) {
                restore(&manifests, &written);
                return out.failure(
                    UPGRADE_WRITE,
                    &format!("cannot write `{}`: {error}", manifest.path.display()),
                    &[],
                );
            }
            written.push(at);
        }
        let lock_root = workspace.as_deref().unwrap_or(&project.root);
        if lock_root.join("Cargo.lock").is_file() {
            out.step("upgrade", "updating Cargo.lock");
            let mut command = Process::new(cargo::program());
            command
                .current_dir(lock_root)
                .args(["update", "--workspace"]);
            if ctx.global.offline {
                command.arg("--offline");
            }
            if let Err(why) = process::run(&mut command, None) {
                restore(&manifests, &written);
                return out.failure(UPGRADE_LOCK, &why, &[]);
            }
            locked = true;
        }
    }

    let root = &project.root;
    let manifest_of = |found: &Found| shown(&manifests[found.manifest].path, root);
    out.result(
        |w| {
            w.begin_object();
            w.name("version");
            w.string(&to);
            w.name("changed");
            w.begin_array();
            for change in &changes {
                w.begin_object();
                w.name("manifest");
                w.string(&manifest_of(&change.found));
                w.name("crate");
                w.string(&change.found.krate);
                w.name("from");
                w.string(&change.found.requirement);
                w.name("to");
                w.string(&change.to);
                w.end_object();
            }
            w.end_array();
            w.name("kept");
            w.begin_array();
            for kept in &kept {
                w.begin_object();
                w.name("manifest");
                w.string(&manifest_of(&kept.found));
                w.name("crate");
                w.string(&kept.found.krate);
                w.name("requirement");
                w.string(&kept.found.requirement);
                w.name("why");
                w.string(&kept.why);
                w.end_object();
            }
            w.end_array();
            w.name("written");
            w.bool(write);
            w.name("lockfile");
            w.bool(locked);
            w.end_object();
        },
        || {
            let mut text = String::new();
            for change in &changes {
                text.push_str(&format!(
                    "{}: {} \"{}\" → \"{}\"\n",
                    manifest_of(&change.found),
                    change.found.krate,
                    change.found.requirement,
                    change.to
                ));
            }
            for kept in &kept {
                text.push_str(&format!(
                    "{}: {} kept at \"{}\": {}\n",
                    manifest_of(&kept.found),
                    kept.found.krate,
                    kept.found.requirement,
                    kept.why
                ));
            }
            if changes.is_empty() {
                text.push_str(&format!("the project is on viso {to}\n"));
            } else if args.dry_run {
                text.push_str("dry run: nothing was written\n");
            } else if locked {
                text.push_str(&format!("upgraded to viso {to}, Cargo.lock updated\n"));
            } else {
                text.push_str(&format!("upgraded to viso {to}\n"));
            }
            text
        },
    );
    SUCCESS
}

fn read(path: &Path) -> Result<Manifest, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    let doc = text
        .parse::<DocumentMut>()
        .map_err(|e| format!("`{}` does not parse: {e}", path.display()))?;
    Ok(Manifest {
        path: path.to_owned(),
        text,
        doc,
    })
}

/// Puts the manifests at `written` back as they were read.
fn restore(manifests: &[Manifest], written: &[usize]) {
    for &at in written {
        let _ = atomic::write(&manifests[at].path, manifests[at].text.as_bytes());
    }
}

/// `path` below `root`, or as it is.
fn shown(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// The nearest directory at or above `dir` whose `Cargo.toml` is a
/// workspace's root.
fn workspace_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .ok()
                .and_then(|text| text.parse::<DocumentMut>().ok())
                .is_some_and(|doc| doc.get("workspace").is_some())
        })
        .map(Path::to_owned)
}

/// The project's own manifest, then its workspace's root and members.
fn manifest_paths(own: &Path, workspace: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = vec![own.to_owned()];
    if let Some(root) = workspace {
        let manifest = root.join("Cargo.toml");
        paths.push(manifest.clone());
        if let Ok(text) = fs::read_to_string(&manifest)
            && let Ok(doc) = text.parse::<DocumentMut>()
        {
            paths.extend(members(root, &doc));
        }
    }
    let mut seen = BTreeSet::new();
    paths.retain(|path| {
        seen.insert(viso_project::canonicalize(path).unwrap_or_else(|_| path.clone()))
    });
    paths
}

/// The member manifests a workspace's `members` globs name, past `exclude`.
fn members(root: &Path, doc: &DocumentMut) -> Vec<PathBuf> {
    let strings = |key: &str| -> Vec<String> {
        doc.get("workspace")
            .and_then(|w| w.get(key))
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let exclude: Vec<PathBuf> = strings("exclude").iter().map(|e| root.join(e)).collect();
    strings("members")
        .iter()
        .flat_map(|pattern| expand(root, pattern))
        .filter(|dir| !exclude.iter().any(|e| dir.starts_with(e)))
        .map(|dir| dir.join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .collect()
}

/// The directories below `root` a member pattern names; `*` and `?` match
/// within one path segment.
fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_owned()];
    for segment in pattern.split('/').filter(|s| !s.is_empty() && *s != ".") {
        let wild = segment.contains(['*', '?']);
        dirs = dirs
            .into_iter()
            .flat_map(|dir| {
                if !wild {
                    return vec![dir.join(segment)];
                }
                let Ok(entries) = fs::read_dir(&dir) else {
                    return Vec::new();
                };
                let mut found: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .filter(|e| e.path().is_dir())
                    .filter(|e| matches(segment.as_bytes(), e.file_name().as_encoded_bytes()))
                    .map(|e| e.path())
                    .collect();
                found.sort();
                found
            })
            .collect();
    }
    dirs
}

/// Whether `name` matches `pattern`, `*` any run and `?` any one byte.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            matches(&pattern[1..], name) || (!name.is_empty() && matches(pattern, &name[1..]))
        }
        (Some(b'?'), Some(_)) => matches(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => matches(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// The dependency tables of a manifest, as paths of keys.
fn tables(doc: &DocumentMut) -> Vec<Vec<String>> {
    let mut found: Vec<Vec<String>> = TABLES.iter().map(|t| vec![(*t).to_owned()]).collect();
    found.push(vec!["workspace".to_owned(), "dependencies".to_owned()]);
    if let Some(targets) = doc.get("target").and_then(Item::as_table_like) {
        for (cfg, _) in targets.iter() {
            for table in TABLES {
                found.push(vec!["target".to_owned(), cfg.to_owned(), table.to_owned()]);
            }
        }
    }
    found
}

fn table<'a>(doc: &'a DocumentMut, keys: &[String]) -> Option<&'a dyn TableLike> {
    let mut item = doc.as_item();
    for key in keys {
        item = item.get(key)?;
    }
    item.as_table_like()
}

fn table_mut<'a>(doc: &'a mut DocumentMut, keys: &[String]) -> Option<&'a mut dyn TableLike> {
    let mut item = doc.as_item_mut();
    for key in keys {
        item = item.get_mut(key)?;
    }
    item.as_table_like_mut()
}

/// The framework crates manifest `at` names by a registry version.
fn framework(at: usize, doc: &DocumentMut) -> Vec<Found> {
    let mut found = Vec::new();
    for keys in tables(doc) {
        let Some(deps) = table(doc, &keys) else {
            continue;
        };
        for (key, item) in deps.iter() {
            let (krate, requirement) = match item {
                Item::Value(Value::String(s)) => (key.to_owned(), s.value().clone()),
                item => {
                    let Some(spec) = item.as_table_like() else {
                        continue;
                    };
                    if ["path", "git", "workspace"]
                        .iter()
                        .any(|k| spec.contains_key(k))
                    {
                        continue;
                    }
                    let Some(version) = spec.get("version").and_then(Item::as_str) else {
                        continue;
                    };
                    let krate = spec
                        .get("package")
                        .and_then(Item::as_str)
                        .unwrap_or(key)
                        .to_owned();
                    (krate, version.to_owned())
                }
            };
            if krate == "viso" || krate.starts_with("viso-") {
                found.push(Found {
                    manifest: at,
                    table: keys.clone(),
                    key: key.to_owned(),
                    krate,
                    requirement,
                });
            }
        }
    }
    found
}

/// The operator a requirement starts with: `=`, `^`, `~` or nothing.
fn operator(requirement: &str) -> &str {
    let trimmed = requirement.trim_start();
    let end = trimmed
        .find(|c: char| !matches!(c, '=' | '^' | '~' | ' '))
        .unwrap_or(trimmed.len());
    &trimmed[..end]
}

/// Writes `to` as the version of `found`, keeping the formatting around it.
fn set(doc: &mut DocumentMut, found: &Found, to: &str) {
    let Some(deps) = table_mut(doc, &found.table) else {
        return;
    };
    let Some(item) = deps.get_mut(&found.key) else {
        return;
    };
    let value = match item {
        Item::Value(Value::String(_)) => item.as_value_mut(),
        item => item
            .as_table_like_mut()
            .and_then(|spec| spec.get_mut("version"))
            .and_then(Item::as_value_mut),
    };
    if let Some(value) = value {
        let decor = value.decor().clone();
        *value = Value::from(to);
        *value.decor_mut() = decor;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_patterns_match_within_a_segment() {
        assert!(matches(b"*", b"app"));
        assert!(matches(b"viso-*", b"viso-net"));
        assert!(matches(b"a?c", b"abc"));
        assert!(!matches(b"viso-*", b"other"));
        assert!(!matches(b"a?c", b"ac"));
    }

    #[test]
    fn the_operator_is_kept() {
        assert_eq!(operator("=0.1.0"), "=");
        assert_eq!(operator("^0.1"), "^");
        assert_eq!(operator("0.1"), "");
        assert_eq!(operator("~ 0.1"), "~ ");
    }

    #[test]
    fn framework_crates_by_version_are_found_and_rewritten_in_place() {
        let text = r#"[package]
name = "app"

[dependencies]
viso = { version = "0.0.1", default-features = false } # the framework
viso-net = "=0.0.1"
viso-local = { path = "../local" }
serde = "1"
ui = { package = "viso-widgets", version = "0.0.1" }

[target.'cfg(target_os = "android")'.dependencies]
viso-android = "0.0.1"

[workspace.dependencies]
viso-game-view = { version = "0.0.1" }
"#;
        let mut doc: DocumentMut = text.parse().unwrap();
        let found = framework(0, &doc);
        let crates: Vec<&str> = found.iter().map(|f| f.krate.as_str()).collect();
        assert_eq!(
            crates,
            [
                "viso",
                "viso-net",
                "viso-widgets",
                "viso-game-view",
                "viso-android"
            ]
        );
        for f in &found {
            set(&mut doc, f, &format!("{}0.2.0", operator(&f.requirement)));
        }
        let written = doc.to_string();
        assert!(
            written.contains(
                r#"viso = { version = "0.2.0", default-features = false } # the framework"#
            )
        );
        assert!(written.contains(r#"viso-net = "=0.2.0""#));
        assert!(written.contains(r#"viso-local = { path = "../local" }"#));
        assert!(written.contains(r#"ui = { package = "viso-widgets", version = "0.2.0" }"#));
        assert!(written.contains(r#"viso-android = "0.2.0""#));
        assert!(written.contains(r#"viso-game-view = { version = "0.2.0" }"#));
        assert!(written.contains(r#"serde = "1""#));
    }
}
