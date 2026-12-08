//! An Android library as an APK takes it in: a JAR's classes, or an AAR's
//! classes, resources, manifest, native libraries and assets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::archive::{self, Kind};
use crate::xml;

/// A library the app's APK takes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    /// What it is, for a message: `group:artifact:version`.
    pub name: String,
    /// The Java package of its resources, as its manifest names it.
    pub package: Option<String>,
    /// Its classes: an AAR's `classes.jar` and the JARs under `libs/`.
    pub jars: Vec<PathBuf>,
    /// Its `res/`, when it has resources.
    pub res: Option<PathBuf>,
    /// Its `AndroidManifest.xml`.
    pub manifest: Option<PathBuf>,
    /// Each native library under `jni/`: its ABI's directory name and file.
    pub native: Vec<(String, PathBuf)>,
    /// Its `assets/`.
    pub assets: Option<PathBuf>,
}

/// What marks an AAR's directory as wholly unpacked.
const UNPACKED: &str = ".unpacked";

impl Library {
    /// The JAR `jar`.
    pub fn jar(name: &str, jar: PathBuf) -> Library {
        Library {
            name: name.to_owned(),
            package: None,
            jars: vec![jar],
            res: None,
            manifest: None,
            native: Vec::new(),
            assets: None,
        }
    }

    /// The AAR `aar`, unpacked into `dir`; once, a `dir` that holds it
    /// whole being read as it is.
    pub fn aar(name: &str, aar: &Path, dir: &Path) -> Result<Library, String> {
        if !dir.join(UNPACKED).is_file() {
            unpack(aar, dir)?;
        }
        let present = |path: PathBuf| path.exists().then_some(path);
        let manifest = present(dir.join("AndroidManifest.xml"));
        let package = match &manifest {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                xml::parse(&text)
                    .map_err(|e| format!("{name}'s manifest: {}", e.message))?
                    .attr("package")
                    .map(str::to_owned)
            }
            None => None,
        };
        let mut jars: Vec<PathBuf> = present(dir.join("classes.jar")).into_iter().collect();
        if let Ok(entries) = std::fs::read_dir(dir.join("libs")) {
            let mut more: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "jar"))
                .collect();
            more.sort();
            jars.extend(more);
        }
        let res = present(dir.join("res"))
            .filter(|res| std::fs::read_dir(res).is_ok_and(|mut entries| entries.next().is_some()));
        let mut native = Vec::new();
        if let Ok(abis) = std::fs::read_dir(dir.join("jni")) {
            let mut abis: Vec<PathBuf> = abis.flatten().map(|e| e.path()).collect();
            abis.sort();
            for abi in abis {
                let Some(name) = abi.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                let mut files: Vec<PathBuf> = std::fs::read_dir(&abi)
                    .map(|f| f.flatten().map(|e| e.path()).collect())
                    .unwrap_or_default();
                files.sort();
                native.extend(
                    files
                        .into_iter()
                        .filter(|f| f.extension().is_some_and(|e| e == "so"))
                        .map(|f| (name.clone(), f)),
                );
            }
        }
        Ok(Library {
            name: name.to_owned(),
            package,
            jars,
            res,
            manifest,
            native,
            assets: present(dir.join("assets")),
        })
    }
}

/// Unpacks the AAR `aar` into `dir`, whole or not at all.
fn unpack(aar: &Path, dir: &Path) -> Result<(), String> {
    let bytes = std::fs::read(aar).map_err(|e| format!("{}: {e}", aar.display()))?;
    let entries = archive::unzip(&bytes).map_err(|why| format!("{}: {why}", aar.display()))?;
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let staging = dir.with_file_name(format!(".{name}.unpacking-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let written = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    for entry in entries {
        if entry.kind == Kind::Directory {
            continue;
        }
        // An entry escaping the directory is no part of a library.
        if entry
            .name
            .split('/')
            .any(|part| part == ".." || part.is_empty())
            || entry.name.starts_with('/')
        {
            continue;
        }
        let path = staging.join(&entry.name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| written(parent, e))?;
        }
        std::fs::write(&path, &entry.data).map_err(|e| written(&path, e))?;
    }
    std::fs::create_dir_all(&staging).map_err(|e| written(&staging, e))?;
    let marker = staging.join(UNPACKED);
    std::fs::write(&marker, b"").map_err(|e| written(&marker, e))?;
    let _ = std::fs::remove_dir_all(dir);
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| written(parent, e))?;
    }
    std::fs::rename(&staging, dir).map_err(|e| written(dir, e))
}

/// The files the `jars` carry beside their classes, as an APK holds them at
/// its root: each once, the first JAR's kept; the service lists under
/// `META-INF/services/` joined; the rest of `META-INF/` (signatures,
/// licenses, the JAR's manifest), hidden files and the Kotlin compiler's
/// `.kotlin_metadata` left out, as Gradle leaves them.
pub fn java_resources(jars: &[PathBuf]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for jar in jars {
        let bytes = std::fs::read(jar).map_err(|e| format!("{}: {e}", jar.display()))?;
        let entries = archive::unzip(&bytes).map_err(|why| format!("{}: {why}", jar.display()))?;
        for entry in entries {
            if entry.kind == Kind::Directory
                || entry.name.ends_with(".class")
                || entry.name.ends_with('/')
            {
                continue;
            }
            if let Some(service) = entry.name.strip_prefix("META-INF/services/") {
                if service.is_empty() {
                    continue;
                }
                let list = files.entry(entry.name.clone()).or_default();
                if !list.is_empty() && !list.ends_with(b"\n") {
                    list.push(b'\n');
                }
                list.extend_from_slice(&entry.data);
                continue;
            }
            let hidden = entry
                .name
                .split('/')
                .any(|part| part.starts_with('.') || part.starts_with('_'));
            if entry.name.starts_with("META-INF/")
                || hidden
                || entry.name.ends_with(".kotlin_metadata")
            {
                continue;
            }
            files.entry(entry.name).or_insert(entry.data);
        }
    }
    Ok(files.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Entry;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("viso-aar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_aar_is_unpacked_once_into_what_an_apk_takes() {
        let dir = scratch("unpack");
        let aar = dir.join("lib.aar");
        let mut entries = vec![
            Entry::file(
                "AndroidManifest.xml",
                b"<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\" package=\"com.example.lib\" />".to_vec(),
            ),
            Entry::file("classes.jar", b"jar".to_vec()),
            Entry::file("libs/extra.jar", b"jar".to_vec()),
            Entry::file("res/values/values.xml", b"<resources />".to_vec()),
            Entry::file("jni/arm64-v8a/libnative.so", b"so".to_vec()),
            Entry::file("assets/data.bin", b"data".to_vec()),
            Entry::file("../escape.txt", b"no".to_vec()),
        ];
        archive::zip(&mut entries, &aar).unwrap();
        let unpacked = dir.join("lib");
        let library = Library::aar("com.example:lib:1.0", &aar, &unpacked).unwrap();
        assert_eq!(library.package.as_deref(), Some("com.example.lib"));
        assert_eq!(
            library.jars,
            [
                unpacked.join("classes.jar"),
                unpacked.join("libs/extra.jar")
            ]
        );
        assert_eq!(library.res, Some(unpacked.join("res")));
        assert_eq!(
            library.native,
            [(
                "arm64-v8a".to_owned(),
                unpacked.join("jni/arm64-v8a/libnative.so")
            )]
        );
        assert_eq!(library.assets, Some(unpacked.join("assets")));
        assert!(!dir.join("escape.txt").exists());
        // Unpacked, it is read as it is.
        std::fs::remove_file(&aar).unwrap();
        assert_eq!(
            Library::aar("com.example:lib:1.0", &aar, &unpacked).unwrap(),
            library
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_jar_s_resources_join_without_its_signature() {
        let dir = scratch("resources");
        let jar = |name: &str, files: &[(&str, &[u8])]| {
            let path = dir.join(name);
            let mut entries: Vec<Entry> = files
                .iter()
                .map(|(name, data)| Entry::file(*name, data.to_vec()))
                .collect();
            archive::zip(&mut entries, &path).unwrap();
            path
        };
        let a = jar(
            "a.jar",
            &[
                ("a/A.class", b"class"),
                ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0"),
                ("META-INF/services/x.Factory", b"a.Impl"),
                ("data/table.txt", b"first"),
                ("kotlin/Unit.kotlin_metadata", b"metadata"),
                ("data/.hidden", b"hidden"),
            ],
        );
        let b = jar(
            "b.jar",
            &[
                ("META-INF/services/x.Factory", b"b.Impl\n"),
                ("META-INF/LICENSE", b"license"),
                ("data/table.txt", b"second"),
            ],
        );
        let files = java_resources(&[a, b]).unwrap();
        assert_eq!(
            files,
            [
                (
                    "META-INF/services/x.Factory".to_owned(),
                    b"a.Impl\nb.Impl\n".to_vec()
                ),
                ("data/table.txt".to_owned(), b"first".to_vec()),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
