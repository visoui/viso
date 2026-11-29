//! The API levels `viso android use` can install: the tested ones of
//! [`components`](super::components), and every stable level the Android
//! repository publishes an SDK platform and a Google APIs system image for,
//! as its manifests list them. Each archive is pinned by the size and SHA-1
//! the manifest publishes, so a level outside the table downloads as safely
//! as one in it. endoflife.date names each level's Android release and when
//! its support ended.
//!
//! The manifests (schema 2-4) are read from Google's repository or Tencent
//! Cloud's mirror of it, whichever [`mirror`] puts first and answers.
//!
//! The manifests are kept under `~/.viso/android/catalog/`: a fetch that
//! fails, or `--offline`, falls back to the last ones fetched, and with none
//! the tested levels alone are listed.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fs;
use std::time::{Duration, SystemTime};

use viso_ende::JsonValue;
use viso_package::android::{Abi, MIN_API};

use super::components::{
    APIS, ARM_LICENSE, Api, Archive, Component, GOOGLE_APIS, Host, Hosts, License, PLATFORM_KEEP,
    REPOSITORY, SDK_LICENSE, SHARED,
};
use super::{Home, mirror};
use crate::toolchain::download::{self, Failure, Transfer};

/// The SDK repository's manifest: platforms, tools and the emulator,
/// relative to a repository root ([`mirror`]).
pub const REPOSITORY_MANIFEST: &str = "repository2-4.xml";
/// The Google APIs system images' manifest.
pub const IMAGES_MANIFEST: &str = "sys-img/google_apis/sys-img2-4.xml";
/// The cache's note of the repository root the manifests came from.
const SERVED: &str = "repository.txt";
/// Cached manifests of an older schema, removed once newer ones are kept.
const STALE: [&str; 2] = ["repository2-3.xml", "sys-img2-3.xml"];
/// The Android releases and their support dates.
pub const RELEASES: &str = "https://endoflife.date/api/android.json";

/// The system image tags a level is offered with, the preferred first: the
/// Google APIs image, and its 16 KB page-size build for the levels that have
/// only that.
const TAGS: [&str; 2] = ["google_apis", "google_apis_ps16k"];

/// An API level that can be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Level {
    /// The platform's API level as the repository names it: `36`, `36.1`,
    /// `37.0`.
    pub api: String,
    /// The Android release it is: `16`.
    pub android: Option<String>,
    /// When the release's support ended or ends: `2026-03-02`.
    pub eol: Option<String>,
    /// One of the component sets Viso is tested with.
    pub tested: bool,
    /// The system image's tag: `google_apis`.
    pub tag: String,
    pub platform: Component,
    pub image: Component,
    /// The emulator its image needs, when that is newer than the shared one.
    pub emulator: Option<Component>,
}

impl Level {
    fn tested(api: &Api, abi: Abi) -> Level {
        Level {
            api: api.level.to_string(),
            android: Some(api.android.to_owned()),
            eol: None,
            tested: true,
            tag: TAGS[0].to_owned(),
            platform: api.platform.clone(),
            image: api.image(abi).clone(),
            emulator: None,
        }
    }

    /// Every component its development set needs.
    pub fn components(&self) -> Vec<&Component> {
        SHARED
            .iter()
            .map(|shared| match &self.emulator {
                Some(emulator) if shared.path == "emulator" => emulator,
                _ => shared,
            })
            .chain([&self.platform, &self.image])
            .collect()
    }

    /// `google_apis/arm64-v8a`.
    pub fn image_name(&self, abi: Abi) -> String {
        format!("{}/{}", self.tag, abi.as_str())
    }

    /// `API 37.0 (Android 17)`.
    pub fn title(&self) -> String {
        match &self.android {
            Some(android) => format!("API {} (Android {android})", self.api),
            None => format!("API {}", self.api),
        }
    }
}

/// Where a catalog's levels came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The repository, just now.
    Fetched,
    /// The manifests fetched this long ago.
    Cached(Duration),
    /// No manifest at hand: the tested levels alone.
    Tested,
}

/// The installable levels, newest first.
#[derive(Debug, Clone)]
pub struct Catalog {
    pub levels: Vec<Level>,
    pub source: Source,
    /// The repository root its manifests came from.
    pub repository: Option<String>,
    /// Why the repository was not read, when a fetch was asked for and failed.
    pub failure: Option<String>,
}

impl Catalog {
    /// The tested levels alone.
    pub fn tested(abi: Abi) -> Catalog {
        Catalog {
            levels: APIS.iter().map(|api| Level::tested(api, abi)).collect(),
            source: Source::Tested,
            repository: None,
            failure: None,
        }
    }

    /// The level `ask` names: exactly, else its `.0` release, so `37` is
    /// `37.0`.
    pub fn find(&self, ask: &str) -> Option<&Level> {
        let ask = ask.trim();
        let base = format!("{ask}.0");
        self.levels
            .iter()
            .find(|level| level.api == ask)
            .or_else(|| self.levels.iter().find(|level| level.api == base))
    }
}

/// The catalog for this machine's `abi`: the manifests cached under `home`
/// when younger than `fresh` or when `offline`, else fetched by `transfer`
/// from the first repository of [`mirror::bases`] that answers and cached,
/// falling back to the cached ones when no repository does.
pub fn load(
    home: &Home,
    abi: Abi,
    transfer: &dyn Transfer,
    offline: bool,
    fresh: Duration,
) -> Catalog {
    let dir = home.catalog();
    let cached = |name: &str| fs::read_to_string(dir.join(name)).ok();
    let age = fs::metadata(dir.join(file_name(REPOSITORY_MANIFEST)))
        .and_then(|meta| meta.modified())
        .ok()
        .map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
    let from_cache = |failure: Option<String>| {
        let (Some(repository), Some(images), Some(age)) = (
            cached(file_name(REPOSITORY_MANIFEST)),
            cached(file_name(IMAGES_MANIFEST)),
            age,
        ) else {
            return Catalog {
                failure,
                ..Catalog::tested(abi)
            };
        };
        let releases = cached(file_name(RELEASES));
        Catalog {
            levels: parse(&repository, &images, releases.as_deref(), abi),
            source: Source::Cached(age),
            repository: cached(SERVED).map(|base| base.trim().to_owned()),
            failure,
        }
    };
    if offline || age.is_some_and(|age| age < fresh) {
        return from_cache(None);
    }
    let mut failures = Vec::new();
    let mut fetched = None;
    for base in mirror::bases(transfer) {
        let read = |manifest: &str| download::text(&format!("{base}{manifest}"), transfer);
        match read(REPOSITORY_MANIFEST).and_then(|r| Ok((r, read(IMAGES_MANIFEST)?))) {
            Ok(both) => {
                fetched = Some((base, both));
                break;
            }
            Err(failure) => {
                failures.push(format!("{}: {}", mirror::host(base), describe(&failure)))
            }
        }
    }
    let Some((base, (repository, images))) = fetched else {
        return from_cache(Some(failures.join("; ")));
    };
    // The release names are a nicety: without them the levels still list.
    let releases = download::text(RELEASES, transfer)
        .ok()
        .or_else(|| cached(file_name(RELEASES)));
    let _ = fs::create_dir_all(&dir);
    let served = base.to_owned();
    for (name, text) in [
        (file_name(REPOSITORY_MANIFEST), Some(&repository)),
        (file_name(IMAGES_MANIFEST), Some(&images)),
        (file_name(RELEASES), releases.as_ref()),
        (SERVED, Some(&served)),
    ] {
        if let Some(text) = text {
            let _ = crate::atomic::write(&dir.join(name), text.as_bytes());
        }
    }
    for stale in STALE {
        let _ = fs::remove_file(dir.join(stale));
    }
    Catalog {
        levels: parse(&repository, &images, releases.as_deref(), abi),
        source: Source::Fetched,
        repository: Some(served),
        failure: None,
    }
}

fn file_name(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

fn describe(failure: &Failure) -> String {
    match failure {
        Failure::Transfer(why) | Failure::Integrity(why) | Failure::Offline(why) => why.clone(),
        Failure::Interrupted => "interrupted".to_owned(),
    }
}

/// The levels the manifests offer on `abi`, with the tested ones in place of
/// theirs, newest first.
pub fn parse(repository: &str, images: &str, releases: Option<&str>, abi: Abi) -> Vec<Level> {
    let platforms: Vec<Package> = packages(repository)
        .filter(|p| p.stable)
        .filter(|p| p.path.starts_with("platforms;android-"))
        .collect();
    let emulator = packages(repository)
        .filter(|p| p.stable && p.path == "emulator")
        .max_by(|a, b| version_cmp(&a.revision, &b.revision));
    let images: Vec<Package> = packages(images).filter(|p| p.stable).collect();
    let releases = releases.map(parse_releases).unwrap_or_default();
    let shared_emulator = &SHARED
        .iter()
        .find(|c| c.path == "emulator")
        .expect("the shared set has the emulator")
        .revision;

    let mut levels: Vec<Level> = Vec::new();
    for platform in &platforms {
        let api = &platform.path["platforms;android-".len()..];
        let Some(major) = release_level(api) else {
            continue;
        };
        if major < MIN_API {
            continue;
        }
        // The preferred tag's newest revision.
        let image = TAGS.iter().find_map(|tag| {
            let path = format!("system-images;android-{api};{tag};{}", abi.as_str());
            images
                .iter()
                .filter(|image| image.path == path)
                .max_by(|a, b| version_cmp(&a.revision, &b.revision))
                .map(|image| (*tag, image))
        });
        let Some((tag, image)) = image else {
            continue;
        };
        let (Some(platform_component), Some(image_component)) = (
            platform.component("platform", REPOSITORY, PLATFORM_KEEP),
            image.component("system image", GOOGLE_APIS, &[]),
        ) else {
            continue;
        };
        let emulator = match &image.min_emulator {
            Some(needed) if version_cmp(needed, shared_emulator) == Ordering::Greater => {
                match &emulator {
                    Some(newer) if version_cmp(&newer.revision, needed) != Ordering::Less => {
                        newer.component("emulator", REPOSITORY, &[])
                    }
                    // No stable emulator runs it.
                    _ => continue,
                }
            }
            _ => None,
        };
        let release = releases.iter().find(|r| r.api == major);
        levels.push(Level {
            api: api.to_owned(),
            android: release.map(|r| r.android.clone()),
            eol: release.and_then(|r| r.eol.clone()),
            tested: false,
            tag: tag.to_owned(),
            platform: platform_component,
            image: image_component,
            emulator,
        });
    }
    for api in &APIS {
        let mut tested = Level::tested(api, abi);
        if let Some(release) = releases.iter().find(|r| r.api == api.level) {
            tested.eol = release.eol.clone();
        }
        match levels.iter_mut().find(|level| level.api == tested.api) {
            Some(level) => *level = tested,
            None => levels.push(tested),
        }
    }
    levels.sort_by(|a, b| version_cmp(&b.api, &a.api));
    levels.dedup_by(|a, b| a.api == b.api);
    levels
}

/// The level of a release platform, `36` of `36` and `36.1`; `None` for a
/// preview (`CANARY`, `37.2-beta1`) or an extension (`36-ext19`).
fn release_level(api: &str) -> Option<u32> {
    let mut parts = api.split('.');
    let major = parts.next()?.parse().ok()?;
    match (parts.next(), parts.next()) {
        (None, _) => Some(major),
        (Some(minor), None) if minor.bytes().all(|b| b.is_ascii_digit()) && !minor.is_empty() => {
            Some(major)
        }
        _ => None,
    }
}

/// Compares dotted versions part by part, a missing part as 0.
pub fn version_cmp(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    (0..len)
        .map(|i| {
            a.get(i)
                .copied()
                .unwrap_or(0)
                .cmp(&b.get(i).copied().unwrap_or(0))
        })
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// An Android release, as endoflife.date lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Release {
    api: u32,
    android: String,
    eol: Option<String>,
}

fn parse_releases(json: &str) -> Vec<Release> {
    let Ok(value) = JsonValue::parse(json) else {
        return Vec::new();
    };
    value
        .as_array()
        .unwrap_or_default()
        .iter()
        .filter_map(|release| {
            Some(Release {
                api: release.get("apiVersion")?.as_str()?.parse().ok()?,
                android: release.get("cycle")?.as_str()?.to_owned(),
                eol: release
                    .get("eol")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
            })
        })
        .collect()
}

/// A `<remotePackage>` of a manifest, as far as installing it needs.
#[derive(Debug, Clone)]
struct Package {
    path: String,
    revision: String,
    stable: bool,
    license: Option<License>,
    archives: Vec<Archive>,
    /// The emulator revision a system image needs.
    min_emulator: Option<String>,
}

impl Package {
    /// The component it is, when it has a license Viso knows and archives.
    fn component(
        &self,
        title: &'static str,
        repository: &'static str,
        keep: &'static [&'static str],
    ) -> Option<Component> {
        (!self.archives.is_empty()).then_some(())?;
        Some(Component {
            path: Cow::Owned(self.path.clone()),
            revision: Cow::Owned(self.revision.clone()),
            title,
            repository,
            license: self.license?,
            keep,
            archives: Cow::Owned(self.archives.clone()),
        })
    }
}

/// The packages of the manifest `xml`.
fn packages(xml: &str) -> impl Iterator<Item = Package> + '_ {
    const OPEN: &str = "<remotePackage path=\"";
    xml.match_indices(OPEN).filter_map(move |(at, _)| {
        let rest = &xml[at + OPEN.len()..];
        let path = &rest[..rest.find('"')?];
        let body = &rest[..rest.find("</remotePackage>")?];
        let license = attribute(body, "<uses-license ref=\"").and_then(|id| match id {
            "android-sdk-license" => Some(SDK_LICENSE),
            "android-sdk-arm-dbt-license" => Some(ARM_LICENSE),
            _ => None,
        });
        let min_emulator = body.find("<dependency path=\"emulator\"").and_then(|at| {
            let dependency = &body[at..];
            let end = dependency.find("</dependency>")?;
            revision(element(&dependency[..end], "min-revision")?)
        });
        Some(Package {
            path: path.to_owned(),
            revision: revision(element(body, "revision")?)?,
            stable: attribute(body, "<channelRef ref=\"").is_none_or(|c| c == "channel-0"),
            license,
            archives: archives(body),
            min_emulator,
        })
    })
}

/// The text inside the first `<name>…</name>` of `xml`.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&format!("</{name}>"))?;
    Some(xml[start..end].trim())
}

/// The value after the first `prefix` (which ends in `="`) of `xml`.
fn attribute<'a>(xml: &'a str, prefix: &str) -> Option<&'a str> {
    let start = xml.find(prefix)? + prefix.len();
    Some(&xml[start..start + xml[start..].find('"')?])
}

/// `37.2.12` of a `<major>`/`<minor>`/`<micro>` block.
fn revision(block: &str) -> Option<String> {
    let mut version = element(block, "major")?.to_owned();
    for part in ["minor", "micro"] {
        match element(block, part) {
            Some(value) => {
                version.push('.');
                version.push_str(value);
            }
            None => break,
        }
    }
    Some(version)
}

fn archives(body: &str) -> Vec<Archive> {
    body.split("<archive>")
        .skip(1)
        .filter_map(|archive| {
            let archive = &archive[..archive.find("</archive>")?];
            let complete = element(archive, "complete")?;
            const SHA1: &str = "<checksum type=\"sha1\">";
            let start = complete.find(SHA1)? + SHA1.len();
            let sha1 = complete[start..start + complete[start..].find('<')?].trim();
            let hosts = match (element(archive, "host-os"), element(archive, "host-arch")) {
                (None, _) => Hosts::Any,
                (Some("macosx"), None) => Hosts::Mac,
                (Some("macosx"), Some("aarch64")) => Hosts::One(Host::MacArm),
                (Some("macosx"), Some("x64")) => Hosts::One(Host::MacX64),
                (Some("linux"), Some("x64") | None) => Hosts::One(Host::LinuxX64),
                (Some("windows"), Some("x64") | None) => Hosts::One(Host::WindowsX64),
                _ => return None,
            };
            let url = element(complete, "url")?;
            // Only archives under the manifest's own directory.
            if url.contains("://") || url.contains('/') {
                return None;
            }
            Some(Archive {
                hosts,
                file: Cow::Owned(url.to_owned()),
                size: element(complete, "size")?.parse().ok()?,
                sha1: Cow::Owned(sha1.to_ascii_lowercase()),
            })
        })
        .filter(|archive| archive.sha1.len() == 40)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::toolchain::download::tests::Local;

    fn package(path: &str, body: &str) -> String {
        format!("<remotePackage path=\"{path}\">{body}</remotePackage>\n")
    }

    fn platform(api: &str, major: u32, file: &str) -> String {
        package(
            &format!("platforms;android-{api}"),
            &format!(
                "<revision><major>{major}</major></revision>\
                 <uses-license ref=\"android-sdk-license\"/><channelRef ref=\"channel-0\"/>\
                 <archives><archive><complete><size>100</size>\
                 <checksum type=\"sha1\">{}</checksum><url>{file}</url></complete></archive></archives>",
                "a".repeat(40)
            ),
        )
    }

    fn image(api: &str, tag: &str, abi: &str, major: u32, channel: u32, emulator: &str) -> String {
        let dependency = if emulator.is_empty() {
            String::new()
        } else {
            let mut parts = emulator.split('.');
            format!(
                "<dependencies><dependency path=\"emulator\"><min-revision>\
                 <major>{}</major><minor>{}</minor><micro>{}</micro>\
                 </min-revision></dependency></dependencies>",
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap()
            )
        };
        package(
            &format!("system-images;android-{api};{tag};{abi}"),
            &format!(
                "<revision><major>{major}</major></revision>\
                 <uses-license ref=\"android-sdk-arm-dbt-license\"/>{dependency}\
                 <channelRef ref=\"channel-{channel}\"/>\
                 <archives><archive><complete><size>2000</size>\
                 <checksum type=\"sha1\">{}</checksum><url>{abi}-{api}_r0{major}.zip</url>\
                 </complete></archive></archives>",
                "b".repeat(40)
            ),
        )
    }

    fn emulator(version: &str) -> String {
        let mut parts = version.split('.');
        package(
            "emulator",
            &format!(
                "<revision><major>{}</major><minor>{}</minor><micro>{}</micro></revision>\
                 <uses-license ref=\"android-sdk-license\"/><channelRef ref=\"channel-0\"/>\
                 <archives>\
                 <archive><complete><size>300</size><checksum type=\"sha1\">{c}</checksum>\
                 <url>emulator-darwin_aarch64-1.zip</url></complete>\
                 <host-os>macosx</host-os><host-arch>aarch64</host-arch></archive>\
                 <archive><complete><size>301</size><checksum type=\"sha1\">{c}</checksum>\
                 <url>emulator-linux_x64-1.zip</url></complete>\
                 <host-os>linux</host-os><host-arch>x64</host-arch></archive>\
                 </archives>",
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
                c = "c".repeat(40)
            ),
        )
    }

    const RELEASES_JSON: &str = r#"[
        {"cycle":"17","apiVersion":"37","codename":"Cinnamon Bun","eol":false},
        {"cycle":"16","apiVersion":"36","eol":false},
        {"cycle":"13","apiVersion":"33","eol":"2026-03-02"},
        {"cycle":"12.1","apiVersion":"32","eol":"2025-03-03"}
    ]"#;

    fn manifests() -> (String, String) {
        let repository = [
            platform("37.2", 1, "platform-37.2_r01.zip"),
            platform("37.2-beta1", 1, "platform-37.2-beta1.zip"),
            platform("37.0", 2, "platform-37.0_r02.zip"),
            platform("CANARY", 1, "platform-canary.zip"),
            platform("36-ext19", 1, "platform-36-ext19.zip"),
            platform("36", 9, "platform-36_r09.zip"),
            platform("33", 3, "platform-33_r03.zip"),
            platform("32", 1, "platform-32_r01.zip"),
            platform("25", 1, "platform-25_r01.zip"),
            emulator("99.0.1"),
        ]
        .concat();
        let images = [
            image("37.2", "google_apis_ps16k", "arm64-v8a", 2, 0, "36.5.11"),
            image("37.2-beta1", "google_apis_ps16k", "arm64-v8a", 1, 0, ""),
            image("37.0", "google_apis_ps16k", "arm64-v8a", 8, 0, "37.2.11"),
            image("37.0", "google_apis", "arm64-v8a", 7, 0, "37.2.11"),
            image("37.0", "google_apis", "arm64-v8a", 8, 0, "37.2.11"),
            image("37.0", "google_apis", "arm64-v8a", 9, 2, "37.2.11"),
            image("36", "google_apis", "arm64-v8a", 9, 0, ""),
            image("33", "google_apis", "arm64-v8a", 3, 0, "98.0.0"),
            image("32", "google_apis", "arm64-v8a", 1, 0, "100.0.0"),
            image("25", "google_apis", "arm64-v8a", 1, 0, ""),
        ]
        .concat();
        (repository, images)
    }

    #[test]
    fn the_stable_levels_with_an_image_list_newest_first_with_the_tested_ones_in_place() {
        let (repository, images) = manifests();
        let levels = parse(&repository, &images, Some(RELEASES_JSON), Abi::Arm64);
        let apis: Vec<&str> = levels.iter().map(|l| l.api.as_str()).collect();
        // No preview, extension or level below the apps' minimum; 32 needs an
        // emulator newer than any stable one.
        assert_eq!(apis, ["37.2", "37.0", "36", "35", "34", "33"]);

        let newest = &levels[0];
        assert_eq!(newest.tag, "google_apis_ps16k", "the only tag it has");
        assert_eq!(newest.android.as_deref(), Some("17"));
        assert!(!newest.tested && newest.emulator.is_none());
        assert_eq!(
            newest.image.url(mirror::TENCENT, &newest.image.archives[0]),
            "https://mirrors.cloud.tencent.com/AndroidSDK/sys-img/google_apis/arm64-v8a-37.2_r02.zip"
        );
        assert_eq!(newest.image.license, ARM_LICENSE);
        assert_eq!(newest.platform.dir(), "platforms/android-37.2");

        let base = &levels[1];
        assert_eq!(base.tag, "google_apis", "the plain tag first");
        assert_eq!(base.image.revision, "8", "the newest stable revision");

        let tested = &levels[2];
        assert!(tested.tested, "36 is the tested set, not the manifest's");
        assert_eq!(tested.platform.revision, "2");
        assert!(levels[3].tested && levels[4].tested, "kept though unlisted");

        let old = &levels[5];
        assert_eq!(old.eol.as_deref(), Some("2026-03-02"));
        assert_eq!(old.android.as_deref(), Some("13"));
        let emulator = old.emulator.as_ref().expect("a newer emulator");
        assert_eq!(emulator.revision, "99.0.1");
        assert_eq!(
            emulator.archive(Host::MacArm).map(|a| a.size),
            Some(300),
            "the host's archive"
        );
        assert!(emulator.archive(Host::WindowsX64).is_none());
        let paths: Vec<&str> = old.components().iter().map(|c| &*c.path).collect();
        assert_eq!(paths.iter().filter(|p| **p == "emulator").count(), 1);

        let catalog = Catalog {
            levels,
            source: Source::Fetched,
            repository: None,
            failure: None,
        };
        assert_eq!(catalog.find("37").map(|l| l.api.as_str()), Some("37.0"));
        assert_eq!(catalog.find("37.2").map(|l| l.api.as_str()), Some("37.2"));
        assert!(catalog.find("31").is_none());
    }

    #[test]
    fn x86_hosts_get_their_own_images_and_none_lists_the_tested_levels() {
        let (repository, images) = manifests();
        let levels = parse(&repository, &images, None, Abi::X86_64);
        assert!(levels.iter().all(|l| l.tested), "no x86_64 image offered");
        assert_eq!(levels.len(), APIS.len());
        assert!(levels.iter().all(|l| l.image.path.ends_with("x86_64")));
    }

    #[test]
    fn versions_compare_by_part_and_releases_by_level() {
        assert_eq!(version_cmp("37.2.12", "37.2.11"), Ordering::Greater);
        assert_eq!(version_cmp("37", "37.0.0"), Ordering::Equal);
        assert_eq!(version_cmp("36.1", "37"), Ordering::Less);
        assert_eq!(release_level("36.1"), Some(36));
        assert_eq!(release_level("37.2-beta1"), None);
        assert_eq!(release_level("36-ext19"), None);
        assert_eq!(release_level("CANARY"), None);
    }

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("viso-catalog-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("remote")).unwrap();
        dir
    }

    #[test]
    fn a_fetch_is_cached_and_a_failed_or_offline_one_reads_the_cache() {
        let dir = scratch("load");
        let home = Home::at(dir.join("home"));
        let local = Local::new(dir.join("remote"));
        let fresh = Duration::from_secs(3600);

        let none = load(&home, Abi::Arm64, &local, false, Duration::ZERO);
        assert_eq!(
            none.source,
            Source::Tested,
            "nothing fetched, nothing cached"
        );
        assert!(none.failure.is_some());

        let (repository, images) = manifests();
        fs::write(dir.join("remote/repository2-4.xml"), &repository).unwrap();
        fs::write(dir.join("remote/sys-img2-4.xml"), &images).unwrap();
        fs::write(dir.join("remote/android.json"), RELEASES_JSON).unwrap();
        let fetched = load(&home, Abi::Arm64, &local, false, Duration::ZERO);
        assert_eq!(fetched.source, Source::Fetched);
        assert_eq!(fetched.levels[0].android.as_deref(), Some("17"));
        let calls = local.calls.get();

        let cached = load(&home, Abi::Arm64, &local, false, fresh);
        assert!(matches!(cached.source, Source::Cached(_)), "still fresh");
        assert_eq!(local.calls.get(), calls, "nothing fetched");
        assert_eq!(cached.levels, fetched.levels);

        fs::remove_dir_all(dir.join("remote")).unwrap();
        let failed = load(&home, Abi::Arm64, &local, false, Duration::ZERO);
        assert!(matches!(failed.source, Source::Cached(_)));
        assert!(failed.failure.is_some());
        assert_eq!(failed.levels, fetched.levels);

        let calls = local.calls.get();
        let offline = load(&home, Abi::Arm64, &local, true, Duration::ZERO);
        assert!(matches!(offline.source, Source::Cached(_)));
        assert_eq!(local.calls.get(), calls, "offline fetches nothing");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A network on which Google's repository cannot be reached.
    struct NoGoogle(Local);

    impl Transfer for NoGoogle {
        fn fetch(
            &self,
            url: &str,
            part: &std::path::Path,
            limit: u64,
            progress: &mut dyn FnMut(u64),
        ) -> Result<(), Failure> {
            if url.starts_with(mirror::GOOGLE) {
                return Err(Failure::Transfer(format!("cannot reach `{url}`")));
            }
            self.0.fetch(url, part, limit, progress)
        }

        fn pause(&self, _: u32) {}
    }

    #[test]
    fn an_unreachable_repository_gives_way_to_the_mirror() {
        let dir = scratch("mirror");
        let home = Home::at(dir.join("home"));
        let (repository, images) = manifests();
        fs::write(dir.join("remote/repository2-4.xml"), &repository).unwrap();
        fs::write(dir.join("remote/sys-img2-4.xml"), &images).unwrap();
        let catalog = load(
            &home,
            Abi::Arm64,
            &NoGoogle(Local::new(dir.join("remote"))),
            false,
            Duration::ZERO,
        );
        assert_eq!(catalog.source, Source::Fetched, "{:?}", catalog.failure);
        assert_eq!(catalog.repository.as_deref(), Some(mirror::TENCENT));
        let cached = load(
            &home,
            Abi::Arm64,
            &Local::new(dir.clone()),
            true,
            Duration::ZERO,
        );
        assert_eq!(cached.repository.as_deref(), Some(mirror::TENCENT), "kept");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The real manifests: `cargo test -p viso-tooling -- --ignored real_catalog`.
    #[test]
    #[ignore = "reads the Android repository"]
    fn the_real_catalog_lists_the_tested_levels_and_newer_ones() {
        let dir = scratch("real");
        let home = Home::at(dir.join("home"));
        let catalog = load(&home, Abi::host(), &download::Curl, false, Duration::ZERO);
        assert_eq!(catalog.source, Source::Fetched, "{:?}", catalog.failure);
        assert!(catalog.levels.len() > APIS.len(), "{:?}", catalog.levels);
        for level in &catalog.levels {
            assert!(
                level
                    .components()
                    .iter()
                    .all(|c| Host::current().is_none_or(|host| c.archive(host).is_some())),
                "{}",
                level.api
            );
        }
        // A level outside the table installs as one in it: its platform,
        // verified against the manifest's size and SHA-1.
        let untested = catalog
            .levels
            .iter()
            .find(|l| !l.tested)
            .expect("a newer level");
        let host = Host::current().expect("a supported host");
        super::super::install(
            &home,
            &untested.platform,
            host,
            &mirror::bases(&download::Curl),
            &download::Curl,
            &mut |_| {},
        )
        .unwrap();
        assert!(super::super::installed(&home.sdk(), &untested.platform));
        assert!(
            home.sdk()
                .join(untested.platform.dir())
                .join("android.jar")
                .is_file()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
