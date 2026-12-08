//! The Android development environment Viso installs: the tested component
//! set of an API level ([`components`]) unpacked into `~/.viso/android/sdk`,
//! the level chosen as this machine's default in
//! `~/.viso/android/config.toml`, and the licenses accepted for it.
//!
//! An SDK is found at `$ANDROID_HOME` or `$ANDROID_SDK_ROOT` first, then the
//! one Viso installed once a level is chosen, then the default location; a
//! build, a run and the doctor all ask [`sdk`].
//!
//! The levels outside that table come from the Android repository's
//! manifests ([`catalog`]).
//!
//! A component installs whole: its archive verified, unpacked (only what a
//! build needs, for the NDK and the platform) into a staging directory with a
//! marker naming its path and revision, and renamed into place. A component
//! is installed when its marker names the pinned revision, or a newer one of
//! the emulator, which every level shares, so switching to a level already
//! installed downloads nothing.

pub mod catalog;
pub mod components;
pub mod mirror;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, value};
use viso_package::android::Sdk;
use viso_project::DeviceStore;

use self::components::{Component, DEFAULT_API, Host, License};
use super::download::{self, Failure, Transfer};
use super::zip::Archive;
use crate::error::ENV_ANDROID_SDK;
use crate::report::Reporter;

/// The file in an installed component's directory naming what it is.
const MARKER: &str = ".viso-component";

/// `~/.viso/android`.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    /// This machine's.
    pub fn current() -> Option<Home> {
        DeviceStore::home().map(|store| Home::at(store.root().join("android")))
    }

    pub fn at(root: PathBuf) -> Home {
        Home { root }
    }

    /// The SDK Viso installs into.
    pub fn sdk(&self) -> PathBuf {
        self.root.join("sdk")
    }

    /// Where the Android libraries apps declare are kept, as their Maven
    /// repositories lay them out, and unpacked.
    pub fn maven(&self) -> PathBuf {
        self.root.join("maven")
    }

    /// Where the repository's manifests are kept.
    fn catalog(&self) -> PathBuf {
        self.root.join("catalog")
    }

    /// Where verified archives wait to be unpacked.
    fn downloads(&self) -> PathBuf {
        self.root.join("downloads")
    }

    fn config(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    fn document(&self) -> DocumentMut {
        fs::read_to_string(self.config())
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or_default()
    }

    /// The API level chosen as this machine's default: `36`, `37.0`.
    pub fn default_api(&self) -> Option<String> {
        let doc = self.document();
        let level = doc.get("api")?;
        level
            .as_integer()
            .map(|level| level.to_string())
            .or_else(|| level.as_str().map(str::to_owned))
    }

    /// Chooses `level` as the default, keeping the rest of the file: a whole
    /// level as a number, `37.0` as a string.
    pub fn set_default_api(&self, level: &str) -> io::Result<()> {
        let mut doc = self.document();
        doc["api"] = match level.parse::<i64>() {
            Ok(whole) => value(whole),
            Err(_) => value(level),
        };
        fs::create_dir_all(&self.root)?;
        crate::atomic::write(&self.config(), doc.to_string().as_bytes())
    }

    /// Chooses no level, keeping the rest of the file.
    pub fn clear_default_api(&self) -> io::Result<()> {
        let mut doc = self.document();
        if doc.remove("api").is_none() {
            return Ok(());
        }
        crate::atomic::write(&self.config(), doc.to_string().as_bytes())
    }

    fn license(&self, license: &License) -> PathBuf {
        self.root.join("licenses").join(license.id)
    }

    /// Whether `license` was accepted on this machine.
    pub fn accepted(&self, license: &License) -> bool {
        self.license(license).is_file()
    }

    /// Records that `license`, whose text is `text`, was accepted: the
    /// text's SHA-1, as the Android tools record it.
    pub fn accept(&self, license: &License, text: &str) -> io::Result<()> {
        let path = self.license(license);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let digest = sha1_hex(text.as_bytes());
        crate::atomic::write(&path, format!("\n{digest}").as_bytes())
    }

    /// The SDK `viso android use` installed, when a level was chosen.
    fn chosen_sdk(&self) -> Option<PathBuf> {
        self.default_api()?;
        Some(self.sdk())
    }
}

fn sha1_hex(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The SDK builds, runs and the doctor use.
pub fn sdk() -> Result<Sdk, String> {
    let viso = Home::current().and_then(|home| home.chosen_sdk());
    Sdk::locate(viso.as_deref())
}

/// Fails for an SDK that is not there, `why`, pointing at the command that
/// installs one.
pub fn no_sdk(out: &mut dyn Reporter, why: &str) -> u8 {
    let level = Home::current()
        .and_then(|home| home.default_api())
        .unwrap_or_else(|| DEFAULT_API.to_string());
    out.failure_next(
        ENV_ANDROID_SDK,
        why,
        &[],
        &[format!("viso android use {level}")],
    )
}

/// Whether `component` is installed in the SDK at `sdk`: its revision, or
/// for the emulator, which every level shares and a newer level may have
/// updated, that or a newer one.
pub fn installed(sdk: &Path, component: &Component) -> bool {
    let Ok(text) = fs::read_to_string(sdk.join(component.dir()).join(MARKER)) else {
        return false;
    };
    if text == marker(component) {
        return true;
    }
    component.path == "emulator"
        && text
            .strip_prefix("path=emulator\nrevision=")
            .and_then(|rest| rest.strip_suffix('\n'))
            .is_some_and(|have| {
                catalog::version_cmp(have, &component.revision) == std::cmp::Ordering::Greater
            })
}

fn marker(component: &Component) -> String {
    format!("path={}\nrevision={}\n", component.path, component.revision)
}

/// Why a component did not install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// Its archive did not arrive verified.
    Download(Failure),
    /// It could not be unpacked or moved into place.
    Unpack(String),
    /// The SDK has no archive of it for this host.
    Host,
    /// An interrupt stopped it unpacking; the verified archive is kept.
    Interrupted,
}

/// Installs `component` into `home`'s SDK for `host`: its archive fetched
/// by `transfer` from the first of the repositories at `bases` that has it
/// and verified, unpacked into a staging directory, and moved into place.
/// `progress` hears the bytes downloaded. The verified archive is deleted
/// once installed.
pub fn install(
    home: &Home,
    component: &Component,
    host: Host,
    bases: &[&str],
    transfer: &dyn Transfer,
    progress: &mut dyn FnMut(u64),
) -> Result<(), InstallError> {
    let archive = component.archive(host).ok_or(InstallError::Host)?;
    let cached = home.downloads().join(&*archive.file);
    let mut fetched = Err(Failure::Transfer(
        "no repository to download from".to_owned(),
    ));
    for base in bases {
        let url = component.url(base, archive);
        let pinned = download::Pinned {
            url: &url,
            size: archive.size,
            sha1: &archive.sha1,
        };
        fetched = download::fetch(&pinned, &cached, transfer, progress);
        // Only a repository that could not be reached gives way to the next.
        if !matches!(fetched, Err(Failure::Transfer(_))) {
            break;
        }
    }
    fetched.map_err(InstallError::Download)?;
    let unpack = |why: io::Error| InstallError::Unpack(format!("{}: {why}", archive.file));
    let sdk = home.sdk();
    let staging = sdk.join(".staging").join(format!(
        "{}-{}",
        component.dir().replace('/', "_"),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(unpack)?;
    let unpacked = (|| {
        let mut zip = Archive::open(&cached)?;
        let top = top_dir(&zip)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not one top directory"))?;
        zip.extract(&staging, |name| {
            let rest = name.strip_prefix(&top)?.trim_end_matches('/');
            (!rest.is_empty() && component.keeps(rest)).then(|| rest.to_owned())
        })?;
        fs::write(staging.join(MARKER), marker(component))?;
        let target = sdk.join(component.dir());
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&staging, &target)
    })();
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(&staging);
        if error.kind() == io::ErrorKind::Interrupted {
            return Err(InstallError::Interrupted);
        }
        return Err(unpack(error));
    }
    let _ = fs::remove_file(&cached);
    Ok(())
}

/// The components of one level installed in Viso's SDK: its platform and
/// every system image of it, each with its package path, its directory and
/// the bytes it takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledLevel {
    /// `36`, `37.0`.
    pub api: String,
    pub components: Vec<(String, PathBuf, u64)>,
}

impl InstalledLevel {
    pub fn bytes(&self) -> u64 {
        self.components.iter().map(|(_, _, bytes)| bytes).sum()
    }
}

/// What of level `ask` is installed in `home`'s SDK; `37` names `37.0` when
/// there is no `37`.
pub fn installed_level(home: &Home, ask: &str) -> Option<InstalledLevel> {
    let sdk = home.sdk();
    let ask = ask.trim();
    let found = |api: &str| {
        let mut components = Vec::new();
        let platform = sdk.join("platforms").join(format!("android-{api}"));
        if platform.is_dir() {
            let bytes = dir_bytes(&platform);
            components.push((format!("platforms;android-{api}"), platform, bytes));
        }
        let images = sdk.join("system-images").join(format!("android-{api}"));
        for tag in names(&images) {
            for abi in names(&images.join(&tag)) {
                let dir = images.join(&tag).join(&abi);
                let bytes = dir_bytes(&dir);
                components.push((
                    format!("system-images;android-{api};{tag};{abi}"),
                    dir,
                    bytes,
                ));
            }
        }
        (!components.is_empty()).then(|| InstalledLevel {
            api: api.to_owned(),
            components,
        })
    };
    found(ask).or_else(|| found(&format!("{ask}.0")))
}

/// Deletes `level`'s directories, and the system image directories left
/// empty.
pub fn remove_level(home: &Home, level: &InstalledLevel) -> io::Result<()> {
    for (_, dir, _) in &level.components {
        fs::remove_dir_all(dir)?;
    }
    let images = home
        .sdk()
        .join("system-images")
        .join(format!("android-{}", level.api));
    for tag in names(&images) {
        let _ = fs::remove_dir(images.join(tag));
    }
    let _ = fs::remove_dir(images);
    Ok(())
}

/// The newest level whose platform is installed in `home`'s SDK.
pub fn newest_installed(home: &Home) -> Option<String> {
    names(&home.sdk().join("platforms"))
        .into_iter()
        .filter_map(|name| name.strip_prefix("android-").map(str::to_owned))
        .max_by(|a, b| catalog::version_cmp(a, b))
}

/// The directories in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// The bytes of the files under `dir`, links not followed.
fn dir_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&entry.path()),
            Ok(t) if t.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// The one directory every entry of `zip` is under, with its `/`.
fn top_dir(zip: &Archive) -> Option<String> {
    let first = zip.entries().first()?.name.split('/').next()?.to_owned() + "/";
    zip.entries()
        .iter()
        .all(|entry| entry.name.starts_with(&first))
        .then_some(first)
}

/// The text of `license` in the manifest `xml`.
pub fn license_text(xml: &str, license: &License) -> Option<String> {
    let open = format!("<license id=\"{}\"", license.id);
    let start = xml.find(&open)?;
    let body = start + xml[start..].find('>')? + 1;
    let end = body + xml[body..].find("</license>")?;
    Some(
        xml[body..end]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

#[cfg(test)]
mod tests {
    use super::components::{Archive as Pin, Hosts, SDK_LICENSE};
    use super::*;
    use crate::toolchain::download::tests::{Local, sha1_of};
    use crate::toolchain::zip::tests::archive;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("viso-android-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("remote")).unwrap();
        dir
    }

    /// A component of one archive, `bytes`, written to `remote`.
    fn component(remote: &Path, keep: &'static [&'static str], bytes: Vec<u8>) -> Component {
        fs::write(remote.join("ndk.zip"), &bytes).unwrap();
        Component {
            path: "ndk;1.0".into(),
            revision: "1.0".into(),
            title: "NDK",
            repository: "https://example.invalid/",
            license: SDK_LICENSE,
            keep,
            archives: vec![Pin {
                hosts: Hosts::Any,
                file: "ndk.zip".into(),
                size: bytes.len() as u64,
                sha1: sha1_of(&bytes).into(),
            }]
            .into(),
        }
    }

    #[test]
    fn a_component_installs_what_it_keeps_and_a_second_use_downloads_nothing() {
        let dir = scratch("install");
        let ndk = component(
            &dir.join("remote"),
            &["source.properties", "toolchains/llvm/prebuilt"],
            archive(&[
                (
                    "android-ndk-r1/source.properties",
                    b"Pkg.Revision = 1.0\n",
                    0o100_644,
                ),
                (
                    "android-ndk-r1/toolchains/llvm/prebuilt/host/bin/clang",
                    b"clang",
                    0o100_755,
                ),
                ("android-ndk-r1/sources/big.c", b"left out", 0o100_644),
            ]),
        );
        let home = Home::at(dir.join("home"));
        let local = Local::new(dir.join("remote"));
        assert!(!installed(&home.sdk(), &ndk));
        install(
            &home,
            &ndk,
            Host::LinuxX64,
            &[mirror::GOOGLE],
            &local,
            &mut |_| {},
        )
        .unwrap();
        let root = home.sdk().join("ndk/1.0");
        assert!(
            root.join("toolchains/llvm/prebuilt/host/bin/clang")
                .is_file()
        );
        assert!(!root.join("sources").exists());
        assert!(installed(&home.sdk(), &ndk));
        assert!(
            !home.downloads().join("ndk.zip").exists(),
            "the archive goes once unpacked"
        );
        assert!(
            fs::read_dir(home.sdk().join(".staging"))
                .unwrap()
                .next()
                .is_none(),
            "nothing is left staged"
        );
        let newer = Component {
            revision: "1.1".into(),
            ..ndk.clone()
        };
        assert!(
            !installed(&home.sdk(), &newer),
            "another revision is not installed"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_emulator_serves_a_level_pinned_to_an_older_one() {
        let dir = scratch("emulator");
        let sdk = dir.join("sdk");
        let emulator = super::components::SHARED
            .iter()
            .find(|c| c.path == "emulator")
            .unwrap();
        let mark = |revision: &str| {
            fs::create_dir_all(sdk.join("emulator")).unwrap();
            fs::write(
                sdk.join("emulator").join(MARKER),
                format!("path=emulator\nrevision={revision}\n"),
            )
            .unwrap();
        };
        mark("999.0.0");
        assert!(installed(&sdk, emulator));
        mark("1.0.0");
        assert!(!installed(&sdk, emulator));
        let platform = &super::components::APIS[0].platform;
        fs::create_dir_all(sdk.join(platform.dir())).unwrap();
        fs::write(
            sdk.join(platform.dir()).join(MARKER),
            "path=platforms;android-36\nrevision=99\n",
        )
        .unwrap();
        assert!(!installed(&sdk, platform), "only the emulator");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_level_is_removed_whole_and_its_whole_number_names_its_first_release() {
        let dir = scratch("remove");
        let home = Home::at(dir.join("home"));
        let sdk = home.sdk();
        for (path, bytes) in [
            ("platforms/android-37.0/android.jar", 10),
            (
                "system-images/android-37.0/google_apis/arm64-v8a/system.img",
                100,
            ),
            (
                "system-images/android-37.0/google_apis_ps16k/arm64-v8a/system.img",
                50,
            ),
            ("platforms/android-36/android.jar", 7),
            ("emulator/emulator", 1),
        ] {
            fs::create_dir_all(sdk.join(path).parent().unwrap()).unwrap();
            fs::write(sdk.join(path), vec![0; bytes]).unwrap();
        }
        assert!(installed_level(&home, "35").is_none());
        let level = installed_level(&home, "37").unwrap();
        assert_eq!(level.api, "37.0");
        let paths: Vec<&str> = level
            .components
            .iter()
            .map(|(p, _, _)| p.as_str())
            .collect();
        assert_eq!(
            paths,
            [
                "platforms;android-37.0",
                "system-images;android-37.0;google_apis;arm64-v8a",
                "system-images;android-37.0;google_apis_ps16k;arm64-v8a",
            ]
        );
        assert_eq!(level.bytes(), 160);
        assert_eq!(newest_installed(&home).as_deref(), Some("37.0"));
        remove_level(&home, &level).unwrap();
        assert!(!sdk.join("platforms/android-37.0").exists());
        assert!(!sdk.join("system-images/android-37.0").exists());
        assert!(sdk.join("platforms/android-36/android.jar").is_file());
        assert!(sdk.join("emulator/emulator").is_file(), "shared ones stay");
        assert_eq!(newest_installed(&home).as_deref(), Some("36"));

        home.set_default_api("36").unwrap();
        home.clear_default_api().unwrap();
        assert_eq!(home.default_api(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_archive_that_does_not_verify_installs_nothing() {
        let dir = scratch("tampered");
        let ndk = component(
            &dir.join("remote"),
            &[],
            archive(&[("top/a", b"a", 0o100_644)]),
        );
        fs::write(
            dir.join("remote/ndk.zip"),
            archive(&[("top/a", b"b", 0o100_644)]),
        )
        .unwrap();
        let home = Home::at(dir.join("home"));
        let local = Local::new(dir.join("remote"));
        let error = install(
            &home,
            &ndk,
            Host::MacArm,
            &[mirror::GOOGLE],
            &local,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(
            matches!(error, InstallError::Download(Failure::Integrity(_))),
            "{error:?}"
        );
        assert!(!home.sdk().join("ndk/1.0").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// The real platform-tools, downloaded and verified against the pinned
    /// table: `cargo test -p viso-cli -- --ignored real_platform_tools`.
    #[test]
    #[ignore = "downloads from the Android repository"]
    fn the_real_platform_tools_install_and_run() {
        let dir = scratch("real");
        let home = Home::at(dir.join("home"));
        let host = Host::current().expect("a supported host");
        let tools = &super::components::SHARED[0];
        // From the mirror, verified against the pins Google's manifest gives.
        install(
            &home,
            tools,
            host,
            &[mirror::TENCENT],
            &crate::toolchain::download::Curl,
            &mut |_| {},
        )
        .unwrap();
        assert!(installed(&home.sdk(), tools));
        let adb = home.sdk().join("platform-tools/adb");
        let out = std::process::Command::new(&adb)
            .arg("version")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("Android Debug Bridge"));
        let xml = crate::toolchain::download::text(
            &format!("{}{}", mirror::GOOGLE, SDK_LICENSE.manifest),
            &crate::toolchain::download::Curl,
        )
        .unwrap();
        assert!(
            license_text(&xml, &SDK_LICENSE)
                .is_some_and(|t| t.contains("Android Software Development Kit"))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_default_level_and_accepted_licenses_are_machine_state() {
        let dir = scratch("state");
        let home = Home::at(dir.join("home"));
        fs::create_dir_all(dir.join("home")).unwrap();
        fs::write(home.config(), "device = \"pixel\"\n").unwrap();
        assert_eq!(home.default_api(), None);
        assert_eq!(home.chosen_sdk(), None);
        home.set_default_api("35").unwrap();
        assert_eq!(home.default_api().as_deref(), Some("35"));
        let text = fs::read_to_string(home.config()).unwrap();
        assert!(
            text.contains("device = \"pixel\"") && text.contains("api = 35"),
            "{text}"
        );
        home.set_default_api("37.0").unwrap();
        assert_eq!(home.default_api().as_deref(), Some("37.0"));
        assert!(!home.accepted(&SDK_LICENSE));
        home.accept(&SDK_LICENSE, "terms").unwrap();
        assert!(home.accepted(&SDK_LICENSE));
        let xml = r#"<x><license id="android-sdk-license" type="text">Terms &amp; &quot;conditions&quot;</license></x>"#;
        assert_eq!(
            license_text(xml, &SDK_LICENSE).as_deref(),
            Some("Terms & \"conditions\"")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
