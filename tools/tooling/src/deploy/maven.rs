//! The Android libraries the packages an app links declare, each in its
//! `android/maven.txt`: resolved ([`viso_package::maven`]), fetched from
//! Google's Maven repository or Maven Central into `~/.viso/android/maven`,
//! each file checked against the SHA-1 its repository gives, and an AAR
//! unpacked there once for every app. An app whose packages declare none
//! fetches nothing; under `--offline` what is cached is all there is.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use viso_package::aar::Library;
use viso_package::maven::{self, Coordinate, Packaging, Repository, Resolved};

use crate::dev::cargo::Linked;
use crate::error::ENV_ANDROID_LIBRARY;
use crate::report::Reporter;
use crate::toolchain::android::Home;
use crate::toolchain::download::{self, Curl, Failure, Transfer};

/// Where a package declares the Maven modules it needs on Android.
pub const DECLARATION: &str = "android/maven.txt";

/// Google's Maven repository, which holds the Android libraries.
const GOOGLE: &str = "https://dl.google.com/android/maven2/";
/// Maven Central, for every group Google's does not hold.
const CENTRAL: &str = "https://repo1.maven.org/maven2/";
/// The list of the groups Google's repository holds.
const INDEX: &str = "master-index.xml";
/// How long the list is trusted before it is fetched again.
const INDEX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// The most a library's file may hold.
const LIMIT: u64 = 512 << 20;

/// The modules the packages `linked` declare, each once, in the packages'
/// order.
pub fn declared(linked: &[Linked]) -> Result<Vec<Coordinate>, String> {
    let mut modules = Vec::new();
    for package in linked {
        let path = package.dir.join(DECLARATION);
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for module in maven::declared(&text).map_err(|why| format!("{}: {why}", path.display()))? {
            if !modules.contains(&module) {
                modules.push(module);
            }
        }
    }
    Ok(modules)
}

/// The libraries the packages `linked` declare and everything they need,
/// fetched by `transfer` into `cache` and unpacked there; `said` hears each
/// file fetched.
pub fn libraries(
    linked: &[Linked],
    cache: &Path,
    transfer: &dyn Transfer,
    said: &mut dyn FnMut(&str),
) -> Result<Vec<Library>, String> {
    let roots = declared(linked)?;
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let mut remote = Remote {
        cache,
        transfer,
        google: None,
        groups: HashMap::new(),
        said,
    };
    let resolved = maven::resolve(&roots, &mut remote)?;
    let mut libraries = Vec::new();
    for module in &resolved {
        let Some(extension) = module.packaging.extension() else {
            continue;
        };
        let name = name(module);
        let file = remote.file(&module.coordinate, module.classifier.as_deref(), extension)?;
        libraries.push(match module.packaging {
            Packaging::Aar => {
                let unpacked = cache.join("unpacked").join(name.replace(':', "/"));
                Library::aar(&name, &file, &unpacked)?
            }
            _ => Library::jar(&name, file),
        });
    }
    Ok(libraries)
}

/// The libraries the packages `linked` declare, fetched into this
/// machine's cache, each file fetched told to `out`; or the exit the
/// failure, reported, ends the command with.
pub fn for_app(linked: &[Linked], out: &mut dyn Reporter) -> Result<Vec<Library>, u8> {
    let fail = |out: &mut dyn Reporter, why: &str| out.failure(ENV_ANDROID_LIBRARY, why, &[]);
    match declared(linked) {
        Ok(modules) if modules.is_empty() => return Ok(Vec::new()),
        Ok(_) => {}
        Err(why) => return Err(fail(out, &why)),
    }
    let Some(home) = Home::current() else {
        return Err(fail(
            out,
            "no home directory for the Android libraries (set VISO_HOME)",
        ));
    };
    let mut said = Vec::new();
    let fetched = libraries(linked, &home.maven(), &Curl, &mut |line| {
        said.push(line.to_owned());
    });
    for line in &said {
        out.log("info", "tool", line);
    }
    fetched.map_err(|why| fail(out, &why))
}

/// `group:artifact:version`, and `:classifier` when it has one.
fn name(module: &Resolved) -> String {
    match &module.classifier {
        Some(classifier) => format!("{}:{classifier}", module.coordinate),
        None => module.coordinate.to_string(),
    }
}

/// The two repositories, through the cache.
struct Remote<'a> {
    cache: &'a Path,
    transfer: &'a dyn Transfer,
    /// The groups Google's repository holds, once read.
    google: Option<HashSet<String>>,
    /// The modules of each group of Google's read so far, with their
    /// versions.
    groups: HashMap<String, HashMap<String, HashSet<String>>>,
    said: &'a mut dyn FnMut(&str),
}

impl Remote<'_> {
    /// The repository holding `artifact` of `group` at `version`, or at
    /// any version when `None`: Google's when its index lists it, else
    /// Maven Central. Google's holds a few modules of some groups Central
    /// holds whole (Kotlin's, for one).
    fn base(
        &mut self,
        group: &str,
        artifact: &str,
        version: Option<&str>,
    ) -> Result<&'static str, String> {
        if self.google.is_none() {
            self.google = Some(maven::index_groups(&self.index(INDEX)?)?);
        }
        if !self.google.as_ref().is_some_and(|g| g.contains(group)) {
            return Ok(CENTRAL);
        }
        if !self.groups.contains_key(group) {
            let index = format!("{}/group-index.xml", group.replace('.', "/"));
            let modules = maven::group_index(&self.index(&index)?)?;
            self.groups.insert(group.to_owned(), modules);
        }
        let held = self.groups[group]
            .get(artifact)
            .is_some_and(|versions| version.is_none_or(|v| versions.contains(v)));
        Ok(if held { GOOGLE } else { CENTRAL })
    }

    /// The index at `relative` in Google's repository: as cached while it
    /// is fresh, or when the network is not to be reached.
    fn index(&mut self, relative: &str) -> Result<String, String> {
        let path = self.cache.join("google").join(relative);
        let cached = fs::read_to_string(&path).ok();
        let fresh = fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < INDEX_AGE);
        if let Some(text) = cached.as_ref().filter(|_| fresh) {
            return Ok(text.clone());
        }
        let url = format!("{GOOGLE}{relative}");
        match download::text(&url, self.transfer) {
            Ok(text) => {
                if let Some(dir) = path.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                let _ = crate::atomic::write(&path, text.as_bytes());
                Ok(text)
            }
            Err(failure) => cached.ok_or_else(|| format!("`{url}`: {}", describe(&failure))),
        }
    }

    /// The file of `coordinate` with `extension`, cached once checked.
    fn file(
        &mut self,
        coordinate: &Coordinate,
        classifier: Option<&str>,
        extension: &str,
    ) -> Result<PathBuf, String> {
        let relative = coordinate.path(classifier, extension);
        let path = self.cache.join("repository").join(&relative);
        if path.is_file() {
            return Ok(path);
        }
        let base = self.base(
            &coordinate.group,
            &coordinate.artifact,
            Some(&coordinate.version),
        )?;
        let url = format!("{base}{relative}");
        let sha1 = download::text(&format!("{url}.sha1"), self.transfer)
            .map_err(|failure| format!("`{url}.sha1`: {}", describe(&failure)))?;
        let sha1 = sha1
            .split_whitespace()
            .next()
            .filter(|d| d.len() == 40 && d.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| format!("{url}.sha1 holds no SHA-1"))?
            .to_ascii_lowercase();
        (self.said)(&format!(
            "fetching {}",
            relative.rsplit('/').next().unwrap_or_default()
        ));
        download::fetch_checked(&url, &sha1, LIMIT, &path, self.transfer, &mut |_| {})
            .map_err(|failure| format!("`{url}`: {}", describe(&failure)))?;
        Ok(path)
    }
}

impl Repository for Remote<'_> {
    fn pom(&mut self, coordinate: &Coordinate) -> Result<String, String> {
        let path = self.file(coordinate, None, "pom")?;
        fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn metadata(&mut self, group: &str, artifact: &str) -> Result<String, String> {
        let url = format!(
            "{}{}",
            self.base(group, artifact, None)?,
            Coordinate::metadata_path(group, artifact)
        );
        download::text(&url, self.transfer)
            .map_err(|failure| format!("`{url}`: {}", describe(&failure)))
    }
}

fn describe(failure: &Failure) -> String {
    match failure {
        Failure::Transfer(why) | Failure::Integrity(why) | Failure::Offline(why) => why.clone(),
        Failure::Interrupted => "interrupted".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use viso_package::archive::{self, Entry};

    use super::*;
    use crate::toolchain::download::tests::sha1_of;

    /// The two repositories as directories, `google/` and `central/`,
    /// recording what is asked of them.
    struct Served {
        dir: PathBuf,
        asked: RefCell<Vec<String>>,
    }

    impl Transfer for Served {
        fn fetch(
            &self,
            url: &str,
            part: &Path,
            _limit: u64,
            _progress: &mut dyn FnMut(u64),
        ) -> Result<(), Failure> {
            self.asked.borrow_mut().push(url.to_owned());
            let local = if let Some(rest) = url.strip_prefix(GOOGLE) {
                self.dir.join("google").join(rest)
            } else if let Some(rest) = url.strip_prefix(CENTRAL) {
                self.dir.join("central").join(rest)
            } else {
                return Err(Failure::Transfer(format!("{url}: not served")));
            };
            let bytes = fs::read(&local).map_err(|_| Failure::Transfer(format!("{url}: 404")))?;
            fs::write(part, bytes).map_err(|e| Failure::Transfer(e.to_string()))
        }

        fn pause(&self, _attempt: u32) {}
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("viso-maven-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Serves `bytes` at `relative` in `repository`, with its `.sha1`.
    fn serve(dir: &Path, repository: &str, relative: &str, bytes: &[u8]) {
        let path = dir.join(repository).join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        let mut sha1 = path.clone().into_os_string();
        sha1.push(".sha1");
        fs::write(sha1, format!("{}  {}\n", sha1_of(bytes), "file")).unwrap();
    }

    fn pom(group: &str, artifact: &str, packaging: &str, dependencies: &str) -> String {
        format!(
            "<project><groupId>{group}</groupId><artifactId>{artifact}</artifactId>\
             <version>1.0</version><packaging>{packaging}</packaging>\
             <dependencies>{dependencies}</dependencies></project>"
        )
    }

    #[test]
    fn a_declared_library_is_fetched_from_its_repository_checked_and_unpacked() {
        let dir = scratch("fetch");
        let served = dir.join("served");
        serve(
            &served,
            "google",
            INDEX,
            b"<?xml version='1.0' encoding='UTF-8'?>\n<metadata><com.example.android/><org.example/></metadata>",
        );
        // Google's holds another module of `org.example`, so `util` is
        // Central's.
        serve(
            &served,
            "google",
            "com/example/android/group-index.xml",
            b"<com.example.android><lib versions=\"0.9,1.0\"/></com.example.android>",
        );
        serve(
            &served,
            "google",
            "org/example/group-index.xml",
            b"<org.example><other versions=\"1.0\"/><util versions=\"0.5\"/></org.example>",
        );
        serve(
            &served,
            "google",
            "com/example/android/lib/1.0/lib-1.0.pom",
            pom(
                "com.example.android",
                "lib",
                "aar",
                "<dependency><groupId>org.example</groupId><artifactId>util</artifactId>\
                 <version>1.0</version></dependency>",
            )
            .as_bytes(),
        );
        let mut entries = vec![
            Entry::file(
                "AndroidManifest.xml",
                b"<manifest package=\"com.example.android.lib\" />".to_vec(),
            ),
            Entry::file("classes.jar", b"jar".to_vec()),
        ];
        let aar = dir.join("lib.aar");
        archive::zip(&mut entries, &aar).unwrap();
        serve(
            &served,
            "google",
            "com/example/android/lib/1.0/lib-1.0.aar",
            &fs::read(&aar).unwrap(),
        );
        serve(
            &served,
            "central",
            "org/example/util/1.0/util-1.0.pom",
            pom("org.example", "util", "jar", "").as_bytes(),
        );
        serve(
            &served,
            "central",
            "org/example/util/1.0/util-1.0.jar",
            b"jar",
        );

        let app = dir.join("app");
        fs::create_dir_all(app.join("android")).unwrap();
        fs::write(
            app.join(DECLARATION),
            "# The billing client.\ncom.example.android:lib:1.0\n",
        )
        .unwrap();
        let linked = [Linked {
            name: "app".into(),
            dir: app,
            ..Default::default()
        }];
        let cache = dir.join("cache");
        let transfer = Served {
            dir: served.clone(),
            asked: RefCell::new(Vec::new()),
        };
        let mut heard = Vec::new();
        let libraries = libraries(&linked, &cache, &transfer, &mut |line| {
            heard.push(line.to_owned())
        })
        .unwrap();
        let names: Vec<&str> = libraries.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            ["com.example.android:lib:1.0", "org.example:util:1.0"]
        );
        assert_eq!(
            libraries[0].package.as_deref(),
            Some("com.example.android.lib")
        );
        assert_eq!(
            libraries[1].jars,
            [cache.join("repository/org/example/util/1.0/util-1.0.jar")]
        );
        assert!(
            heard.contains(&"fetching lib-1.0.aar".to_owned()),
            "{heard:?}"
        );
        assert!(
            transfer
                .asked
                .borrow()
                .iter()
                .any(|u| u.starts_with(CENTRAL))
        );

        // Cached, nothing is asked again.
        transfer.asked.borrow_mut().clear();
        let again = super::libraries(&linked, &cache, &transfer, &mut |_| {}).unwrap();
        assert_eq!(again, libraries);
        assert!(
            transfer.asked.borrow().is_empty(),
            "{:?}",
            transfer.asked.borrow()
        );

        // A file whose bytes are not those its SHA-1 names is refused.
        fs::remove_dir_all(&cache).unwrap();
        fs::write(
            served.join("central/org/example/util/1.0/util-1.0.jar"),
            b"other",
        )
        .unwrap();
        let refused = super::libraries(&linked, &cache, &transfer, &mut |_| {}).unwrap_err();
        assert!(refused.contains("SHA-1"), "{refused}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_package_declaring_nothing_fetches_nothing() {
        let dir = scratch("none");
        let transfer = Served {
            dir: dir.clone(),
            asked: RefCell::new(Vec::new()),
        };
        let linked = [Linked {
            name: "app".into(),
            dir: dir.clone(),
            ..Default::default()
        }];
        let none = libraries(&linked, &dir.join("cache"), &transfer, &mut |_| {}).unwrap();
        assert!(none.is_empty());
        assert!(transfer.asked.borrow().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
