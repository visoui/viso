//! Native packages: native libraries a Cargo dependency of the app carries,
//! which its `.vs` code imports as it imports the standard ones.
//!
//! Such a crate declares them in its manifest:
//!
//! ```toml
//! [package.metadata.viso.natives]
//! schema = "natives.json"   # the libraries' schema, beside the manifest
//! library = "NATIVES"       # the `&'static [&'static NativeLibrary]` they are, in the crate
//! feature = "dsl"           # the feature that builds them, where one does
//! widgets = "WIDGETS"       # the `&'static [WidgetImpl]` of its Rust widgets, where it has any
//! sessions = "SESSIONS"     # the `&'static [&'static SessionHost]` starting its sessions, where it declares any
//! ```
//!
//! The schema is the libraries as [`schema::write`] writes them, lossless
//! but for each function's implementation; the crate's own tests check it
//! against the Rust libraries ([`schema::check`]), so it never drifts from
//! them. A tool that compiles the app's `.vs` without building its Rust
//! reads it with [`schema::read`]: the schemas enter the registry as stubs,
//! and the host links the module to the Rust libraries, where another
//! signature is `E6101` again.
//!
//! The app's own package may declare them too, so a `.vs` view of the app
//! reads its own native types (its route enum): the package's library
//! target names them `crate::NATIVES`, its other targets through the
//! library, and a package of binaries alone names them in each binary.
//!
//! [`discover`] finds the packages among the app and its direct dependencies
//! through `cargo metadata`, once per manifest and lock file for the
//! process; [`registry`] is the standard libraries and theirs, and
//! [`compile_linked`] compiles against them once a source needs them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

use viso_behavior::native::schema;
use viso_behavior::native::{NativeLibrary, Natives, SchemaConflict};
use viso_ende::JsonValue;

use crate::diag::{Diagnostic, Severity};
use crate::frontend::Compiled;

/// A dependency's native libraries.
#[derive(Debug, Clone)]
pub struct NativePackage {
    /// The Cargo package's name.
    pub name: String,
    /// The Rust path of its libraries, as the app's crate names them:
    /// `::viso_net::NATIVES`.
    pub library: String,
    /// For the app's own package, where its libraries are its own items.
    pub own: Option<OwnLibraries>,
    /// Their schemas.
    pub libraries: Vec<&'static NativeLibrary>,
    /// The schema file they were read from, which an expansion that checks
    /// against them makes a compile dependency.
    pub schema: std::path::PathBuf,
    /// When that file was last changed as it was read.
    pub schema_read: Option<SystemTime>,
    /// The item beside them implementing their Rust widgets, `WIDGETS`,
    /// where they declare any.
    pub widgets: Option<String>,
    /// The item beside them starting the sessions they declare, `SESSIONS`,
    /// where they declare any.
    pub sessions: Option<String>,
}

/// The native libraries of the app's own package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnLibraries {
    /// The crate of its library target, where they are declared; none for a
    /// package of binaries alone, each of which declares them.
    pub krate: Option<String>,
    /// The item they are: `NATIVES`.
    pub item: String,
}

impl NativePackage {
    /// The Rust path of its libraries as crate `krate` of the app names
    /// them: `crate::NATIVES` in the crate that declares them.
    pub fn library_in(&self, krate: &str) -> String {
        match &self.own {
            Some(own) if own.krate.as_deref().is_none_or(|k| k == krate) => {
                format!("crate::{}", own.item)
            }
            _ => self.library.clone(),
        }
    }

    /// The Rust path of its Rust widget implementations as crate `krate`
    /// names them, beside its libraries: `::gauge::WIDGETS`.
    pub fn widgets_in(&self, krate: &str) -> Option<String> {
        self.beside(krate, self.widgets.as_deref()?)
    }

    /// The Rust path of its session hosts as crate `krate` names them,
    /// beside its libraries: `::viso_game_view::SESSIONS`.
    pub fn sessions_in(&self, krate: &str) -> Option<String> {
        self.beside(krate, self.sessions.as_deref()?)
    }

    fn beside(&self, krate: &str, item: &str) -> Option<String> {
        let library = self.library_in(krate);
        let module = library.rsplit_once("::").map_or("crate", |(m, _)| m);
        Some(format!("{module}::{item}"))
    }

    /// Whether one of its libraries declares the Rust widget `name`.
    pub fn holds_widget(&self, name: &str) -> bool {
        self.libraries
            .iter()
            .flat_map(|library| library.widgets)
            .any(|widget| widget.is_rust() && widget.name == name)
    }

    /// Whether one of its libraries holds the native at `path`.
    pub fn holds(&self, path: &str) -> bool {
        self.libraries.iter().any(|library| {
            path.strip_prefix(library.path)
                .is_some_and(|rest| rest.starts_with("::"))
        })
    }
}

/// What a manifest's discovery was made from, so a change to either file
/// makes it again.
type Stamp = (Option<SystemTime>, Option<SystemTime>);

/// Each manifest's packages, by whether its dev dependencies count, with
/// what they were found from.
type Found = HashMap<(PathBuf, Deps), (Stamp, Arc<[NativePackage]>)>;

/// The dependencies of the package whose native packages count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Deps {
    /// Its normal dependencies: what the app builds with.
    Normal,
    /// Its normal and dev dependencies: what its tests, benches and
    /// examples build with, which name both. A view links a package's code
    /// only where it calls its natives.
    WithDev,
}

/// The native packages among the direct dependencies of the Cargo package
/// whose manifest is `manifest`, as `cargo metadata` resolves them, the
/// answer kept for the process until the manifest or the lock file changes.
///
/// # Errors
///
/// Cargo not running or failing, or a package's schema missing or not one.
pub fn discover(manifest: &Path) -> Result<Arc<[NativePackage]>, String> {
    discover_in(manifest, Deps::Normal)
}

/// [`discover`] among `deps`.
///
/// # Errors
///
/// As [`discover`].
pub fn discover_in(manifest: &Path, deps: Deps) -> Result<Arc<[NativePackage]>, String> {
    let stamp = stamp(manifest);
    if let Some(packages) = known(manifest, deps, stamp) {
        return Ok(packages);
    }
    let text = match kept_metadata(manifest, stamp) {
        Some(text) => text,
        None => {
            let text = cargo_metadata(manifest)?;
            keep_metadata(manifest, stamp, &text);
            text
        }
    };
    let metadata = JsonValue::parse(&text)
        .map_err(|error| format!("`cargo metadata` wrote no JSON: {error}"))?;
    let packages: Arc<[NativePackage]> = packages(&metadata, deps, |path| {
        std::fs::read_to_string(path).map_err(|e| format!("`{}`: {e}", path.display()))
    })?
    .into();
    found()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((manifest.to_owned(), deps), (stamp, packages.clone()));
    Ok(packages)
}

/// What `cargo metadata` says of the package whose manifest is `manifest`.
fn cargo_metadata(manifest: &Path) -> Result<String, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = std::process::Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(manifest)
        .output()
        .map_err(|error| format!("cannot run `cargo metadata`: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`cargo metadata` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Where the answer of `cargo metadata` for `manifest` is kept between
/// processes: each crate's compile expands its views in a process of its
/// own, and the language server and the CLI start anew.
fn metadata_file(manifest: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    manifest.hash(&mut hasher);
    std::env::temp_dir()
        .join("viso-cargo-metadata")
        .join(format!("{:016x}.json", hasher.finish()))
}

/// The first line of a kept answer: the stamp it was made at.
fn stamp_line(stamp: Stamp) -> String {
    let nanos = |t: Option<SystemTime>| {
        t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or_else(|| "-".to_owned(), |d| d.as_nanos().to_string())
    };
    format!("{} {}", nanos(stamp.0), nanos(stamp.1))
}

/// The answer kept for `manifest` as it is at `stamp`, if one is.
fn kept_metadata(manifest: &Path, stamp: Stamp) -> Option<String> {
    let text = std::fs::read_to_string(metadata_file(manifest)).ok()?;
    let (first, rest) = text.split_once('\n')?;
    (first == stamp_line(stamp)).then(|| rest.to_owned())
}

/// Keeps `text`, the answer for `manifest` at `stamp`, for the next
/// process; one that cannot write it asks Cargo again.
fn keep_metadata(manifest: &Path, stamp: Stamp, text: &str) {
    let file = metadata_file(manifest);
    let Some(dir) = file.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    // Written beside and moved in, so a reader never sees half of it.
    let part = file.with_extension(format!("{}.part", std::process::id()));
    let body = format!("{}\n{text}", stamp_line(stamp));
    if std::fs::write(&part, body).is_ok() && std::fs::rename(&part, &file).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// What [`discover`] found for each manifest, and when.
fn found() -> &'static Mutex<Found> {
    static FOUND: OnceLock<Mutex<Found>> = OnceLock::new();
    FOUND.get_or_init(Mutex::default)
}

/// When `manifest` and the lock file beside it or above it last changed.
fn stamp(manifest: &Path) -> Stamp {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let lock = manifest
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("Cargo.lock"))
        .find(|lock| lock.is_file());
    (modified(manifest), lock.as_deref().and_then(modified))
}

/// What [`discover`] found for `manifest` as it is at `stamp`, if it looked.
fn known(manifest: &Path, deps: Deps, stamp: Stamp) -> Option<Arc<[NativePackage]>> {
    let found = found().lock().unwrap_or_else(PoisonError::into_inner);
    let (was, packages) = found.get(&(manifest.to_owned(), deps))?;
    (*was == stamp && packages.iter().all(NativePackage::schema_unchanged))
        .then(|| packages.clone())
}

impl NativePackage {
    /// Whether its schema file is as it was read.
    fn schema_unchanged(&self) -> bool {
        std::fs::metadata(&self.schema)
            .and_then(|m| m.modified())
            .ok()
            == self.schema_read
    }
}

/// The manifest of the Cargo package `file` belongs to: the nearest
/// `Cargo.toml` above it.
pub fn manifest_of(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .map(|dir| dir.join("Cargo.toml"))
        .find(|manifest| manifest.is_file())
}

/// What was made of `.vs` code against the native packages of its Cargo
/// package.
pub struct Linked<T> {
    /// A compile, a loaded package.
    pub made: T,
    /// The packages it was made against: none when the standard libraries
    /// were enough.
    pub packages: Arc<[NativePackage]>,
    /// Why the packages could not be made against, when they were needed:
    /// their discovery failed or two of them conflict.
    pub unlinked: Option<String>,
}

/// What `compile` makes of `.vs` code of the Cargo package whose manifest
/// is `manifest`, as [`link_with`] makes it.
pub fn compile_linked(
    manifest: Option<&Path>,
    compile: impl Fn(Arc<Natives>) -> Compiled,
) -> Linked<Compiled> {
    compile_linked_in(manifest, Deps::Normal, compile)
}

/// [`compile_linked`] against the native packages among `deps`.
pub fn compile_linked_in(
    manifest: Option<&Path>,
    deps: Deps,
    compile: impl Fn(Arc<Natives>) -> Compiled,
) -> Linked<Compiled> {
    link_in(manifest, deps, compile, |compiled, visit| {
        compiled.diagnostics.iter_mut().for_each(visit);
    })
}

/// What `make` makes of `.vs` code of the Cargo package whose manifest is
/// `manifest`: against the standard libraries, or, when a path resolves to
/// nothing there (an `E2001` among the diagnostics `each` visits in what it
/// made),
/// against the package's native packages as well. Cargo runs only then,
/// and once per manifest and lock file for the process: later calls make it
/// against the packages found at once. Why they could not be found is a
/// note on each `E2001` it keeps.
pub fn link_with<T>(
    manifest: Option<&Path>,
    make: impl Fn(Arc<Natives>) -> T,
    each: impl Fn(&mut T, &mut dyn FnMut(&mut Diagnostic)),
) -> Linked<T> {
    link_in(manifest, Deps::Normal, make, each)
}

fn link_in<T>(
    manifest: Option<&Path>,
    deps: Deps,
    make: impl Fn(Arc<Natives>) -> T,
    each: impl Fn(&mut T, &mut dyn FnMut(&mut Diagnostic)),
) -> Linked<T> {
    let none = || Arc::from([]);
    let alone = |made| Linked {
        made,
        packages: none(),
        unlinked: None,
    };
    let Some(manifest) = manifest else {
        return alone(make(Natives::standard()));
    };
    let unresolved = |made: &mut T| {
        let mut found = false;
        each(made, &mut |d| {
            found |= d.code == "E2001" && d.severity == Severity::Error
        });
        found
    };
    let unlinked = |mut made: T, why: String| {
        let note = format!("the native packages are not known: {why}");
        each(&mut made, &mut |d| {
            if d.code == "E2001" {
                d.notes.push(note.clone());
            }
        });
        Linked {
            made,
            packages: none(),
            unlinked: Some(why),
        }
    };
    let now = stamp(manifest);
    let packages = match known(manifest, deps, now) {
        Some(packages) => packages,
        // Another process asked Cargo for this package as it is: its
        // packages are known at once, without a compile against the
        // standard libraries alone first.
        None if kept_metadata(manifest, now).is_some() => match discover_in(manifest, deps) {
            Ok(packages) => packages,
            Err(why) => return unlinked(make(Natives::standard()), why),
        },
        None => {
            let mut made = make(Natives::standard());
            if !unresolved(&mut made) {
                return alone(made);
            }
            match discover_in(manifest, deps) {
                Ok(packages) => packages,
                Err(why) => return unlinked(made, why),
            }
        }
    };
    if packages.is_empty() {
        return alone(make(Natives::standard()));
    }
    match registry(&packages) {
        Ok(natives) => Linked {
            made: make(natives),
            packages,
            unlinked: None,
        },
        Err(conflict) => unlinked(make(Natives::standard()), format!("E6101: {conflict}")),
    }
}

/// A package's declared libraries: its name, their item, their schemas, and
/// the items of its Rust widgets and of its session hosts.
type Declared = (
    String,
    String,
    (Vec<&'static NativeLibrary>, PathBuf),
    (Option<String>, Option<String>),
);

/// The native packages of `metadata`: the root package itself when it
/// declares libraries, then those it depends on directly, each schema read
/// through `read_file`.
fn packages(
    metadata: &JsonValue,
    counted: Deps,
    read_file: impl Fn(&Path) -> Result<String, String>,
) -> Result<Vec<NativePackage>, String> {
    let Some(resolve) = metadata.get("resolve").filter(|r| !r.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(root) = resolve.get("root").and_then(JsonValue::as_str) else {
        return Ok(Vec::new());
    };
    let nodes = resolve
        .get("nodes")
        .and_then(JsonValue::as_array)
        .unwrap_or(&[]);
    let node = |id: &str| {
        nodes
            .iter()
            .find(|n| n.get("id").and_then(JsonValue::as_str) == Some(id))
    };
    let all = metadata
        .get("packages")
        .and_then(JsonValue::as_array)
        .unwrap_or(&[]);
    let package = |id: &str| {
        all.iter()
            .find(|p| p.get("id").and_then(JsonValue::as_str) == Some(id))
    };
    // The libraries package `id` declares, if any, and if its feature for
    // them is on: its name, their item, and their schemas. The root's own
    // count whatever its features: `cargo metadata` knows only its defaults,
    // not those its build turns on (a plugin's tests under `--features dsl`),
    // and its sources name them only where they build.
    let declared = |id: &str| -> Result<Option<Declared>, String> {
        let Some(declared) = package(id)
            .and_then(|p| p.get("metadata"))
            .and_then(|m| m.get("viso"))
            .and_then(|v| v.get("natives"))
        else {
            return Ok(None);
        };
        let name = package(id)
            .and_then(|p| p.get("name"))
            .and_then(JsonValue::as_str)
            .unwrap_or(id)
            .to_owned();
        if let Some(feature) = declared.get("feature").and_then(JsonValue::as_str)
            && id != root
        {
            let enabled = node(id)
                .and_then(|n| n.get("features"))
                .and_then(JsonValue::as_array)
                .is_some_and(|f| f.iter().any(|f| f.as_str() == Some(feature)));
            if !enabled {
                return Ok(None);
            }
        }
        let manifest = package(id)
            .and_then(|p| p.get("manifest_path"))
            .and_then(JsonValue::as_str)
            .ok_or_else(|| format!("`{name}` has no manifest path"))?;
        let dir = Path::new(manifest).parent().unwrap_or(Path::new("."));
        let member = |member: &str| {
            declared
                .get(member)
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("`{name}`: `{member}` is not a string"))
        };
        let file = dir.join(member("schema")?);
        let library = member("library")?.to_owned();
        let libraries =
            schema::read(&read_file(&file)?).map_err(|e| format!("`{}`: {e}", file.display()))?;
        let item = |key: &str| match declared.get(key) {
            Some(_) => member(key).map(|item| Some(item.to_owned())),
            None => Ok(None),
        };
        let beside = (item("widgets")?, item("sessions")?);
        Ok(Some((name, library, (libraries, file), beside)))
    };
    let mut found = Vec::new();
    if let Some((name, item, (libraries, schema), (widgets, sessions))) = declared(root)? {
        // The crate of its library target, which its other targets name.
        let krate = package(root)
            .and_then(|p| p.get("targets"))
            .and_then(JsonValue::as_array)
            .unwrap_or(&[])
            .iter()
            .find(|t| {
                t.get("kind")
                    .and_then(JsonValue::as_array)
                    .is_some_and(|k| k.iter().any(|k| matches!(k.as_str(), Some("lib" | "rlib"))))
            })
            .and_then(|t| t.get("name"))
            .and_then(JsonValue::as_str)
            .map(|n| n.replace('-', "_"));
        found.push(NativePackage {
            name,
            library: match &krate {
                Some(krate) => format!("::{krate}::{item}"),
                None => format!("crate::{item}"),
            },
            own: Some(OwnLibraries { krate, item }),
            libraries,
            schema_read: std::fs::metadata(&schema).and_then(|m| m.modified()).ok(),
            schema,
            widgets,
            sessions,
        });
    }
    let deps = node(root)
        .and_then(|n| n.get("deps"))
        .and_then(JsonValue::as_array)
        .unwrap_or(&[]);
    for dep in deps {
        // A normal dependency, for any platform: a kind of `null`; or a
        // dev one, `dev`, where those count.
        let normal = dep
            .get("dep_kinds")
            .and_then(JsonValue::as_array)
            .is_some_and(|kinds| {
                kinds.iter().any(|k| match k.get("kind") {
                    None => true,
                    Some(kind) => {
                        kind.is_null() || (counted == Deps::WithDev && kind.as_str() == Some("dev"))
                    }
                })
            });
        let (Some(id), Some(extern_name)) = (
            dep.get("pkg").and_then(JsonValue::as_str),
            dep.get("name").and_then(JsonValue::as_str),
        ) else {
            continue;
        };
        if !normal {
            continue;
        }
        let Some((name, item, (libraries, schema), (widgets, sessions))) = declared(id)? else {
            continue;
        };
        found.push(NativePackage {
            name,
            library: format!("::{extern_name}::{item}"),
            own: None,
            libraries,
            schema_read: std::fs::metadata(&schema).and_then(|m| m.modified()).ok(),
            schema,
            widgets,
            sessions,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// The standard libraries and those of `packages`.
///
/// # Errors
///
/// Two of them declaring one path (`E6101`).
pub fn registry(packages: &[NativePackage]) -> Result<Arc<Natives>, SchemaConflict> {
    if packages.is_empty() {
        return Ok(Natives::standard());
    }
    let libraries: Vec<&'static NativeLibrary> = packages
        .iter()
        .flat_map(|p| linked(p.libraries.as_slice()))
        .collect();
    Natives::shared(&libraries)
}

/// The Rust libraries this process links, which stand in for a package's
/// schemas when they are the libraries the schemas describe.
static CARRIED: OnceLock<Vec<&'static NativeLibrary>> = OnceLock::new();

/// Has this process compile against `libraries`, the Rust ones it links,
/// in place of a package's schemas that describe exactly them: a constant
/// calling one of their `@const` natives is then evaluated as the app
/// evaluates it, so a native rejecting its arguments is `E2112` without a
/// build. The first call is kept.
pub fn carry(libraries: Vec<&'static NativeLibrary>) {
    let _ = CARRIED.set(libraries);
}

/// `schemas`, a package's libraries as read, or the carried Rust libraries
/// they describe: each path carried, and the carried ones writing the same
/// schema.
fn linked(schemas: &[&'static NativeLibrary]) -> Vec<&'static NativeLibrary> {
    type Seen = Vec<(Vec<usize>, Option<Vec<&'static NativeLibrary>>)>;
    static SEEN: Mutex<Seen> = Mutex::new(Vec::new());
    let Some(carried) = CARRIED.get() else {
        return schemas.to_vec();
    };
    // Schemas read live for the process, so their addresses name them.
    let key: Vec<usize> = schemas
        .iter()
        .map(|s| core::ptr::from_ref(*s) as usize)
        .collect();
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, found)) = seen.iter().find(|(k, _)| *k == key) {
        return found.clone().unwrap_or_else(|| schemas.to_vec());
    }
    let found: Option<Vec<_>> = schemas
        .iter()
        .map(|s| carried.iter().copied().find(|c| c.path == s.path))
        .collect();
    let found = found.filter(|found| {
        let written = schema::write(found).ok();
        written.is_some() && written == schema::write(schemas).ok()
    });
    seen.push((key, found.clone()));
    found.unwrap_or_else(|| schemas.to_vec())
}

#[cfg(test)]
mod tests {
    use viso_behavior::native::schema::write;

    use super::*;

    static LIBRARY: NativeLibrary = NativeLibrary {
        path: "net",
        version: 1,
        functions: &[
            viso_behavior::native!(task "get" |_cx, url: String| -> i64 { Ok(url.len() as i64) })
                .requires(&["network.http"]),
        ],
        types: &[],
        traits: &[],
        derives: &[],
        widgets: &[],
        session: None,
    };

    #[test]
    fn a_carried_library_stands_in_for_the_schema_of_it_alone() {
        static NEWER: NativeLibrary = NativeLibrary {
            version: 2,
            ..LIBRARY
        };
        carry(vec![&LIBRARY]);
        let same = schema::read(&write(&[&LIBRARY]).unwrap()).unwrap();
        let newer = schema::read(&write(&[&NEWER]).unwrap()).unwrap();
        let linked_same = linked(&same);
        assert!(
            core::ptr::eq(linked_same[0], &LIBRARY),
            "the Rust library itself"
        );
        assert!(
            core::ptr::eq(linked(&same)[0], &LIBRARY),
            "and again, remembered"
        );
        let linked_newer = linked(&newer);
        assert!(
            core::ptr::eq(linked_newer[0], newer[0]),
            "another schema stays read"
        );
    }

    #[test]
    fn the_packages_are_the_roots_direct_normal_dependencies_with_natives() {
        let metadata = JsonValue::parse(
            r#"{
              "packages": [
                {"id": "app", "name": "app", "manifest_path": "/w/app/Cargo.toml", "metadata": null},
                {"id": "net", "name": "viso-net", "manifest_path": "/w/net/Cargo.toml",
                 "metadata": {"viso": {"natives": {"schema": "natives.json", "library": "NATIVES", "feature": "dsl"}}}},
                {"id": "off", "name": "off", "manifest_path": "/w/off/Cargo.toml",
                 "metadata": {"viso": {"natives": {"schema": "n.json", "library": "N", "feature": "dsl"}}}},
                {"id": "dev", "name": "dev", "manifest_path": "/w/dev/Cargo.toml",
                 "metadata": {"viso": {"natives": {"schema": "n.json", "library": "N"}}}}
              ],
              "resolve": {"root": "app", "nodes": [
                {"id": "app", "deps": [
                  {"name": "net2", "pkg": "net", "dep_kinds": [{"kind": null, "target": null}]},
                  {"name": "off", "pkg": "off", "dep_kinds": [{"kind": null, "target": null}]},
                  {"name": "dev", "pkg": "dev", "dep_kinds": [{"kind": "dev", "target": null}]}
                ], "features": []},
                {"id": "net", "deps": [], "features": ["default", "dsl"]},
                {"id": "off", "deps": [], "features": []},
                {"id": "dev", "deps": [], "features": []}
              ]}
            }"#,
        )
        .unwrap();
        let schema = write(&[&LIBRARY]).unwrap();
        let found = packages(&metadata, Deps::Normal, |path| {
            assert_eq!(path, Path::new("/w/net/natives.json"));
            Ok(schema.clone())
        })
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "viso-net");
        assert_eq!(found[0].library, "::net2::NATIVES");
        assert_eq!(found[0].widgets_in("app"), None);
        assert!(found[0].holds("net::get") && !found[0].holds("network::get"));
        // A test, a bench or an example names the dev dependency too.
        let with_dev = packages(&metadata, Deps::WithDev, |_| Ok(schema.clone())).unwrap();
        let names: Vec<&str> = with_dev.iter().map(|p| &*p.name).collect();
        assert_eq!(names, ["dev", "viso-net"]);
        let natives = registry(&found).unwrap();
        assert!(
            natives.function("net::get").is_some()
                && natives.function("viso::text::upper").is_some()
        );
    }

    static OWN: NativeLibrary = NativeLibrary {
        path: "mail",
        version: 1,
        functions: &[],
        types: &[],
        traits: &[],
        derives: &[],
        widgets: &[],
        session: None,
    };

    /// `cargo metadata` for an app `app` declaring its own natives, with the
    /// targets `targets`.
    fn own(targets: &str) -> JsonValue {
        JsonValue::parse(&format!(
            r#"{{
              "packages": [
                {{"id": "app", "name": "my-app", "manifest_path": "/w/app/Cargo.toml",
                  "targets": {targets},
                  "metadata": {{"viso": {{"natives": {{"schema": "natives.json", "library": "NATIVES", "widgets": "WIDGETS", "feature": "dsl"}}}}}}}}
              ],
              "resolve": {{"root": "app", "nodes": [{{"id": "app", "deps": [], "features": []}}]}}
            }}"#
        ))
        .unwrap()
    }

    /// Its own natives count though their feature (`dsl`) is not among
    /// those `cargo metadata` resolves.
    #[test]
    fn the_apps_own_natives_are_its_crates_items() {
        let schema = write(&[&OWN]).unwrap();
        let read = |path: &Path| {
            assert_eq!(path, Path::new("/w/app/natives.json"));
            Ok(schema.clone())
        };
        let found = packages(
            &own(
                r#"[{"name": "my-app", "kind": ["lib"]}, {"name": "my-app", "kind": ["bin"]},
                    {"name": "routes", "kind": ["test"]}]"#,
            ),
            Deps::Normal,
            read,
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].holds("mail::Route"));
        assert_eq!(found[0].library_in("my_app"), "crate::NATIVES");
        assert_eq!(found[0].library_in("routes"), "::my_app::NATIVES");
        assert_eq!(
            found[0].widgets_in("my_app").as_deref(),
            Some("crate::WIDGETS")
        );
        assert_eq!(
            found[0].widgets_in("routes").as_deref(),
            Some("::my_app::WIDGETS")
        );
        let bins = packages(
            &own(r#"[{"name": "my-app", "kind": ["bin"]}]"#),
            Deps::Normal,
            read,
        )
        .unwrap();
        assert_eq!(bins[0].library_in("my_app"), "crate::NATIVES");
    }
}
