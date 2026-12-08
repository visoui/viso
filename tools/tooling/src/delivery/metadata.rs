//! What a package says of the app, from `[package]` in `Viso.toml`, checked
//! for the platform before anything is built: each problem a diagnostic at
//! the line that causes it.

use std::path::PathBuf;

use viso_ende::JsonWriter;
use viso_image::snapshot::Image;
use viso_package::android::{self, MIN_API};
use viso_package::apple::{self, MIN_IOS};
use viso_package::windows::msix;
use viso_package::{Access, Document, Links, Orientations, Shortcut};
use viso_project::{ConfigCode, ConfigDiagnostic, DocumentRole, Orientation, Permission, Project};

use super::fragments::Fragments;
use super::{Platform, icon};

/// The icon a package is drawn from.
#[derive(Debug, Clone)]
pub struct Icon {
    /// The source file.
    pub path: PathBuf,
    pub image: Image,
}

/// What a package says of the app.
#[derive(Debug, Clone)]
pub struct Metadata {
    /// `package.name`.
    pub name: String,
    /// The bundle identifier, on the platforms that have one.
    pub id: Option<String>,
    pub display_name: String,
    pub version: String,
    pub build: u32,
    pub icon: Option<Icon>,
    pub orientation: Orientation,
    /// Each permission, with the reason the system shows.
    pub permissions: Vec<(Permission, String)>,
    /// The lowest iOS the app runs on.
    pub minimum_os: String,
    /// The lowest Android API level.
    pub min_sdk: u32,
    /// The publisher a Windows package names, when the project names one.
    pub publisher: Option<String>,
    /// The Apple team the app belongs to, when the project names it.
    pub team_id: Option<String>,
    /// `[package.ios] app_group`: the app group named when a package asks
    /// for one.
    pub app_group: Option<String>,
    /// The URLs that open the app.
    pub links: Links,
    /// Where a desktop app finds its updates, when the project says.
    pub update: Option<Update>,
}

/// `[package.update]`: the feed a desktop app checks and the key what it
/// installs is signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub feed: String,
    /// The Ed25519 public key, in Base64.
    pub public_key: String,
}

impl Metadata {
    /// The name a package's files are named by: the project's, with only
    /// letters, digits, `.`, `_` and `-`.
    pub fn file_name(&self) -> String {
        self.name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    }

    /// The name of a macOS `.app`, as Finder shows it: the display name,
    /// without the characters a file name cannot hold.
    pub fn bundle_name(&self) -> String {
        self.display_name.replace(['/', ':'], "-")
    }

    /// Its version as Windows numbers it: major, minor, patch and the build
    /// number, each checked to fit.
    pub fn windows_version(&self) -> [u16; 4] {
        let [major, minor, patch] = numbers(&self.version).map(|n| n.min(MAX_WINDOWS) as u16);
        [
            major,
            minor,
            patch,
            self.build.min(MAX_WINDOWS as u32) as u16,
        ]
    }

    /// The name of its MSIX: the bundle id, else the project's name, with
    /// only letters, digits, `.` and `-`.
    pub fn package_name(&self) -> String {
        msix_name(self.id.as_deref().unwrap_or(&self.name))
    }

    /// What it asks the user for, as the packager names it.
    pub fn access(&self) -> Vec<(Access, String)> {
        self.permissions
            .iter()
            .map(|(permission, reason)| (access(*permission), reason.clone()))
            .collect()
    }

    pub fn orientations(&self) -> Orientations {
        match self.orientation {
            Orientation::Any => Orientations::Any,
            Orientation::Portrait => Orientations::Portrait,
            Orientation::Landscape => Orientations::Landscape,
        }
    }

    /// The Info.plist of the app whose executable is `executable`.
    pub fn apple(&self, executable: &str) -> apple::Info {
        apple::Info {
            executable: executable.to_owned(),
            id: self
                .id
                .clone()
                .unwrap_or_else(|| apple::bundle_id(executable)),
            display_name: self.display_name.clone(),
            version: self.version.clone(),
            build: self.build,
            minimum_os: self.minimum_os.clone(),
            orientations: self.orientations(),
            usage: self.access(),
            links: self.links.clone(),
            fragments: Vec::new(),
            app_group: None,
        }
    }

    /// The Android manifest of the app whose executable is `executable`.
    pub fn android(&self, executable: &str) -> android::Manifest {
        android::Manifest {
            package: self
                .id
                .clone()
                .unwrap_or_else(|| android::package_name(executable)),
            label: self.display_name.clone(),
            version_code: self.build,
            version_name: self.version.clone(),
            min_sdk: self.min_sdk,
            access: self.access().into_iter().map(|(a, _)| a).collect(),
            internet: false,
            orientations: self.orientations(),
            icon: self.icon.is_some(),
            links: self.links.clone(),
        }
    }

    /// It as the `metadata` object of a plan.
    pub fn write(&self, w: &mut JsonWriter) {
        w.begin_object();
        w.name("id");
        match &self.id {
            Some(id) => w.string(id),
            None => w.null(),
        }
        w.name("name");
        w.string(&self.name);
        w.name("display_name");
        w.string(&self.display_name);
        w.name("version");
        w.string(&self.version);
        w.name("build");
        w.uint(u64::from(self.build));
        w.name("icon");
        match &self.icon {
            Some(icon) => w.string(&icon.path.to_string_lossy()),
            None => w.null(),
        }
        w.name("orientation");
        w.string(self.orientation.as_str());
        w.name("permissions");
        w.begin_array();
        for (permission, _) in &self.permissions {
            w.string(permission.as_str());
        }
        w.end_array();
        w.name("links");
        w.begin_object();
        for (key, values) in [
            ("schemes", &self.links.schemes),
            ("hosts", &self.links.hosts),
        ] {
            w.name(key);
            w.begin_array();
            for value in values {
                w.string(value);
            }
            w.end_array();
        }
        w.end_object();
        w.name("documents");
        w.begin_array();
        for doc in &self.links.documents {
            w.begin_object();
            w.name("name");
            w.string(&doc.name);
            w.name("extensions");
            w.begin_array();
            for ext in &doc.extensions {
                w.string(ext);
            }
            w.end_array();
            w.name("mime");
            w.begin_array();
            for mime in doc.mime_types() {
                w.string(&mime);
            }
            w.end_array();
            w.name("role");
            w.string(if doc.editor { "editor" } else { "viewer" });
            w.name("owned");
            w.bool(doc.owned);
            w.end_object();
        }
        w.end_array();
        w.name("shortcuts");
        w.begin_array();
        for shortcut in &self.links.shortcuts {
            w.begin_object();
            w.name("id");
            w.string(&shortcut.id);
            w.name("title");
            w.string(&shortcut.title);
            if let Some(subtitle) = &shortcut.subtitle {
                w.name("subtitle");
                w.string(subtitle);
            }
            w.end_object();
        }
        w.end_array();
        w.name("update");
        match &self.update {
            Some(update) => {
                w.begin_object();
                w.name("feed");
                w.string(&update.feed);
                w.name("public_key");
                w.string(&update.public_key);
                w.end_object();
            }
            None => w.null(),
        }
        w.end_object();
    }
}

/// The highest number of a Windows version.
const MAX_WINDOWS: u64 = 65_535;

/// The numbers of `version`'s `major.minor.patch`, 0 where it stops short.
fn numbers(version: &str) -> [u64; 3] {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut out = [0; 3];
    for (n, part) in out.iter_mut().zip(core.split('.')) {
        *n = part.parse().unwrap_or(u64::MAX);
    }
    out
}

fn msix_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// What a build declares of the app beyond its executable: what a dev
/// build declares too, so it asks and is opened as the shipped app is.
#[derive(Debug, Clone, Default)]
pub struct Declared {
    /// What it asks the user for, with the reason shown.
    pub usage: Vec<(Access, String)>,
    /// The URLs that open it.
    pub links: Links,
    /// What the packages it links declare for its platform; none until
    /// they are read.
    pub fragments: Fragments,
    /// `[package.ios] app_group`: the app group named when a package asks
    /// for one.
    pub group: Option<String>,
}

impl Declared {
    /// What it asks the user for.
    pub fn access(&self) -> Vec<Access> {
        self.usage.iter().map(|(a, _)| *a).collect()
    }

    /// The app group the app `id` and its extensions share, when a package
    /// asks for one.
    pub fn app_group(&self, id: &str) -> Option<String> {
        self.fragments.app_group(self.group.as_deref(), id)
    }
}

/// What `project` declares of the app, as the packager names it.
pub fn declared(project: &Project) -> Declared {
    let package = &project.manifest.package;
    Declared {
        usage: package
            .permissions
            .iter()
            .map(|(p, reason)| (access(p.value), reason.value.clone()))
            .collect(),
        links: links(project),
        fragments: Fragments::default(),
        group: package.ios.app_group.as_ref().map(|g| g.value.clone()),
    }
}

/// The URLs and the files that open the app `project` makes.
fn links(project: &Project) -> Links {
    let package = &project.manifest.package;
    let values = |v: &[viso_project::Spanned<String>]| v.iter().map(|s| s.value.clone()).collect();
    Links {
        schemes: values(&package.links.schemes),
        hosts: values(&package.links.hosts),
        documents: package
            .documents
            .iter()
            .map(|doc| Document {
                name: doc.name.value.clone(),
                extensions: values(&doc.extensions),
                mime: values(&doc.mime),
                editor: doc.role == DocumentRole::Editor,
                owned: doc.owned,
            })
            .collect(),
        shortcuts: package
            .shortcuts
            .iter()
            .map(|shortcut| Shortcut {
                id: shortcut.id.value.clone(),
                title: shortcut.title.value.clone(),
                subtitle: shortcut.subtitle.as_ref().map(|s| s.value.clone()),
            })
            .collect(),
    }
}

/// The variable a build names the app's URL schemes in, comma-separated,
/// for the desktop platforms that hand a URL to the program as an argument.
pub const SCHEMES_ENV: &str = "VISO_URL_SCHEMES";

/// The variable a build names the extensions of the app's document types
/// in, comma-separated, for the desktop platforms that hand a file to the
/// program as an argument.
pub const DOCUMENTS_ENV: &str = "VISO_DOCUMENTS";

/// The variable a build names the ids of the app's declared shortcuts in,
/// comma-separated: a start for one carries its id as an argument.
pub const SHORTCUTS_ENV: &str = "VISO_APP_SHORTCUTS";

/// The variable a build names the app's version in, as `package.version`
/// has it.
pub const VERSION_ENV: &str = "VISO_APP_VERSION";

/// The variables a build names `[package.update]` in: the feed's URL and
/// the public key an update must verify against.
pub const UPDATE_FEED_ENV: &str = "VISO_UPDATE_FEED";
pub const UPDATE_KEY_ENV: &str = "VISO_UPDATE_PUBLIC_KEY";

/// The update feed and key `project` declares.
fn update(project: &Project) -> Option<Update> {
    let update = &project.manifest.package.update;
    Some(Update {
        feed: update.feed.as_ref()?.value.clone(),
        public_key: update.public_key.as_ref()?.value.clone(),
    })
}

/// Names the URL schemes, the document extensions and the shortcuts
/// `project` declares to its build, in [`SCHEMES_ENV`], [`DOCUMENTS_ENV`]
/// and [`SHORTCUTS_ENV`]: the app takes such a URL, file or shortcut from
/// its arguments, and an unpackaged Windows app registers itself for the
/// first two. Its version goes in [`VERSION_ENV`], its update feed and key
/// in [`UPDATE_FEED_ENV`] and [`UPDATE_KEY_ENV`].
pub fn add_schemes(plan: &mut crate::build::RustPlan, project: &Project) {
    if let Some(version) = &project.manifest.package.version {
        plan.env
            .push((VERSION_ENV.to_owned(), version.value.as_str().into()));
    }
    if let Some(update) = update(project) {
        plan.env
            .push((UPDATE_FEED_ENV.to_owned(), update.feed.into()));
        plan.env
            .push((UPDATE_KEY_ENV.to_owned(), update.public_key.into()));
    }
    let links = links(project);
    if !links.schemes.is_empty() {
        plan.env
            .push((SCHEMES_ENV.to_owned(), links.schemes.join(",").into()));
    }
    let extensions: Vec<&str> = links
        .documents
        .iter()
        .flat_map(|doc| &doc.extensions)
        .map(String::as_str)
        .collect();
    if !extensions.is_empty() {
        plan.env
            .push((DOCUMENTS_ENV.to_owned(), extensions.join(",").into()));
    }
    let shortcuts: Vec<&str> = links.shortcuts.iter().map(|s| s.id.as_str()).collect();
    if !shortcuts.is_empty() {
        plan.env
            .push((SHORTCUTS_ENV.to_owned(), shortcuts.join(",").into()));
    }
}

/// The packager's name for `permission`.
fn access(permission: Permission) -> Access {
    match permission {
        Permission::Camera => Access::Camera,
        Permission::Microphone => Access::Microphone,
        Permission::Location => Access::Location,
        Permission::Photos => Access::Photos,
        Permission::Contacts => Access::Contacts,
        Permission::Calendars => Access::Calendars,
        Permission::Reminders => Access::Reminders,
        Permission::Bluetooth => Access::Bluetooth,
        Permission::Notifications => Access::Notifications,
        Permission::Biometrics => Access::Biometrics,
        Permission::Network => Access::Network,
    }
}

/// The metadata `project` gives a package for `platform`, with every
/// problem found on the way; `None` when one of them is an error.
pub fn read(project: &Project, platform: Platform) -> (Option<Metadata>, Vec<ConfigDiagnostic>) {
    let path = project.manifest_path();
    let package = &project.manifest.package;
    let mut diagnostics = Vec::new();
    let missing = |key: &str, why: String, note: &str| {
        ConfigDiagnostic::error(
            ConfigCode::MissingRequired,
            format!("`package.{key}` is required {why}"),
        )
        .at(&path)
        .note(note.to_owned())
    };
    let name = match project.name() {
        Ok(name) => name.to_owned(),
        Err(diagnostic) => return (None, vec![diagnostic]),
    };
    let version = package.version.as_ref().map(|v| v.value.clone());
    if version.is_none() {
        diagnostics.push(missing(
            "version",
            "to package".to_owned(),
            "add `version = \"1.0.0\"` under `[package]`",
        ));
    }
    let id = package.bundle_id.as_ref().map(|id| id.value.clone());
    if id.is_none() && platform.needs_id() {
        diagnostics.push(missing(
            "bundle_id",
            format!("to package for {}", platform.name()),
            "add `bundle_id = \"com.example.app\"` under `[package]`",
        ));
    }

    let icon = match platform.icon(&package.icons) {
        Some(source) => {
            let file = project.root.join(&source.value);
            let invalid = |why: String| {
                ConfigDiagnostic::error(
                    ConfigCode::InvalidValue,
                    format!("the icon `{}` is {why}", source.value),
                )
                .at(&path)
                .span(source.span)
                .note(format!(
                    "the icon is a square PNG of at least {} pixels",
                    icon::MIN_SIZE
                ))
            };
            match std::fs::read(&file) {
                Err(error) => {
                    diagnostics.push(invalid(format!("not readable: {error}")));
                    None
                }
                Ok(bytes) => match icon::read(&bytes) {
                    Err(why) => {
                        diagnostics.push(invalid(why));
                        None
                    }
                    Ok(image) => {
                        if platform == Platform::Ios && icon::transparent(&image) {
                            diagnostics.push(
                                ConfigDiagnostic::warning(
                                    ConfigCode::InvalidValue,
                                    format!("the icon `{}` has transparent pixels", source.value),
                                )
                                .at(&path)
                                .span(source.span)
                                .note("an iOS icon is opaque: they are shown over white"),
                            );
                        }
                        Some(Icon { path: file, image })
                    }
                },
            }
        }
        None => {
            if platform.shows_icon() {
                let message = if platform == Platform::Windows {
                    "no `[package.icons] source`: the app shows the system's default icon, and \
                     no MSIX is made, whose tiles are drawn from it"
                } else {
                    "no `[package.icons] source`: the app shows the system's default icon"
                };
                diagnostics.push(
                    ConfigDiagnostic::warning(ConfigCode::MissingRequired, message)
                        .at(&path)
                        .note(format!(
                            "add `[package.icons]` with `source = \"assets/icon.png\"`, a square \
                         PNG of at least {} pixels",
                            icon::MIN_SIZE
                        )),
                );
            }
            None
        }
    };

    // The files signing reads must be there before anything is built.
    let named_file = |value: &viso_project::Spanned<String>, key: &str| {
        (!project.root.join(&value.value).is_file()).then(|| {
            ConfigDiagnostic::error(
                ConfigCode::InvalidValue,
                format!("`{key}` names `{}`, which is not a file", value.value),
            )
            .at(&path)
            .span(value.span)
        })
    };
    match platform {
        Platform::Ios => {
            if let Some(profile) = &package.ios.provisioning_profile {
                diagnostics.extend(named_file(profile, "package.ios.provisioning_profile"));
            }
            for profile in &package.ios.extension_profiles {
                diagnostics.extend(named_file(profile, "package.ios.extension_profiles"));
            }
        }
        Platform::MacOs => {
            if let Some(profile) = &package.macos.provisioning_profile {
                diagnostics.extend(named_file(profile, "package.macos.provisioning_profile"));
            }
        }
        Platform::Android => {
            let android = &package.android;
            if let Some(keystore) = &android.keystore {
                diagnostics.extend(named_file(keystore, "package.android.keystore"));
                if android.key_alias.is_none() {
                    diagnostics.push(
                        ConfigDiagnostic::error(
                            ConfigCode::MissingRequired,
                            "`package.android.key_alias` is required with a keystore",
                        )
                        .at(&path)
                        .span(keystore.span)
                        .note("name the key in the keystore the package is signed with"),
                    );
                }
            }
        }
        Platform::Windows => {
            let too_large = |message: String, span| {
                ConfigDiagnostic::error(ConfigCode::InvalidValue, message)
                    .at(&path)
                    .span(span)
                    .note(format!(
                        "Windows numbers a version with four numbers of at most {MAX_WINDOWS}: \
                         major, minor, patch and the build number"
                    ))
            };
            if let Some(version) = &package.version
                && numbers(&version.value).iter().any(|&n| n > MAX_WINDOWS)
            {
                diagnostics.push(too_large(
                    format!(
                        "the version `{}` has a number above {MAX_WINDOWS}",
                        version.value
                    ),
                    version.span,
                ));
            }
            if let Some(build) = &package.build
                && u64::from(build.value) > MAX_WINDOWS
            {
                diagnostics.push(too_large(
                    format!("the build number {} is above {MAX_WINDOWS}", build.value),
                    build.span,
                ));
            }
            let named = msix_name(id.as_deref().unwrap_or(&name));
            if icon.is_some() && !msix::valid_name(&named) {
                let mut diagnostic = ConfigDiagnostic::error(
                    ConfigCode::InvalidValue,
                    format!(
                        "the MSIX's package name `{named}` is not 3 to 50 letters, digits, `.` \
                         and `-`"
                    ),
                )
                .at(&path)
                .note("set `bundle_id = \"com.example.app\"` under `[package]`; the MSIX is named by it");
                if let Some(id) = &package.bundle_id {
                    diagnostic = diagnostic.span(id.span);
                }
                diagnostics.push(diagnostic);
            }
        }
        _ => {}
    }

    if diagnostics.iter().any(ConfigDiagnostic::is_error) {
        return (None, diagnostics);
    }
    let targets = &project.manifest.targets;
    let metadata = Metadata {
        display_name: package
            .display_name
            .as_ref()
            .map_or_else(|| name.clone(), |n| n.value.clone()),
        name,
        id,
        version: version.unwrap_or_default(),
        build: package.build.as_ref().map_or(1, |b| b.value),
        icon,
        orientation: package
            .orientation
            .as_ref()
            .map_or(Orientation::Any, |o| o.value),
        permissions: package
            .permissions
            .iter()
            .map(|(p, reason)| (p.value, reason.value.clone()))
            .collect(),
        minimum_os: targets
            .ios
            .minimum_os
            .as_ref()
            .map_or_else(|| MIN_IOS.to_owned(), |v| v.value.clone()),
        min_sdk: targets
            .android
            .min_sdk
            .as_ref()
            .map_or(MIN_API, |v| v.value.max(MIN_API)),
        publisher: package.windows.publisher.as_ref().map(|p| p.value.clone()),
        team_id: package.ios.team_id.as_ref().map(|t| t.value.clone()),
        app_group: package.ios.app_group.as_ref().map(|g| g.value.clone()),
        links: links(project),
        update: update(project),
    };
    (Some(metadata), diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(dir: &std::path::Path, manifest: &str) -> Project {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("Viso.toml"), manifest).unwrap();
        viso_project::Project::discover(dir).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("viso-meta-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_package_needs_its_version_and_the_platform_its_id() {
        let dir = scratch("needs");
        let p = project(&dir, "[package]\nname = \"My App\"\n");
        let (metadata, diagnostics) = read(&p, Platform::MacOs);
        assert!(metadata.is_none());
        let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "`package.version` is required to package",
                "`package.bundle_id` is required to package for macOS",
                "no `[package.icons] source`: the app shows the system's default icon",
            ]
        );
        // The web needs no id and shows no icon.
        let (metadata, diagnostics) = read(
            &project(&dir, "[package]\nname = \"My App\"\nversion = \"1.2.0\"\n"),
            Platform::Web,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let metadata = metadata.unwrap();
        assert_eq!(metadata.file_name(), "My-App");
        assert_eq!(metadata.display_name, "My App");
        assert_eq!(metadata.build, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_numbers_its_version_and_names_its_package() {
        let dir = scratch("windows");
        let p = project(
            &dir,
            "[package]\nname = \"a\"\nversion = \"1.70000.0\"\nbuild = 70000\n",
        );
        let (metadata, diagnostics) = read(&p, Platform::Windows);
        assert!(metadata.is_none());
        let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(messages[0].contains("no MSIX is made"));
        assert_eq!(
            messages[1],
            "the version `1.70000.0` has a number above 65535"
        );
        assert_eq!(messages[2], "the build number 70000 is above 65535");
        assert_eq!(diagnostics[1].span.unwrap().line, 3);

        let icon = Image {
            width: 1024,
            height: 1024,
            rgba: vec![255; 1024 * 1024 * 4],
        };
        std::fs::write(dir.join("icon.png"), icon.to_png()).unwrap();
        let p = project(
            &dir,
            "[package]\nname = \"a\"\nversion = \"1.0.0\"\n\n[package.icons]\nsource = \"icon.png\"\n",
        );
        let (_, diagnostics) = read(&p, Platform::Windows);
        assert!(
            diagnostics[0]
                .message
                .contains("package name `a` is not 3 to 50"),
            "{diagnostics:?}"
        );
        // Only the MSIX, made with an icon, needs the name.
        let p = project(&dir, "[package]\nname = \"a\"\nversion = \"1.0.0\"\n");
        assert!(read(&p, Platform::Windows).0.is_some());

        let p = project(
            &dir,
            "[package]\nname = \"a\"\nversion = \"1.2\"\nbuild = 9\nbundle_id = \"com.example.app2\"\n\
             \n[package.icons]\nsource = \"icon.png\"\n\n[package.windows]\npublisher = \"CN=Example\"\n",
        );
        let (metadata, diagnostics) = read(&p, Platform::Windows);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let metadata = metadata.unwrap();
        assert_eq!(metadata.windows_version(), [1, 2, 0, 9]);
        assert_eq!(metadata.package_name(), "com.example.app2");
        assert_eq!(metadata.publisher.as_deref(), Some("CN=Example"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_platform_takes_its_own_icon_else_the_shared_one() {
        let dir = scratch("icons");
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Image {
            width: 1024,
            height: 1024,
            rgba: [10, 20, 30, 255].repeat(1024 * 1024),
        };
        let ios = Image {
            width: 1024,
            height: 1024,
            rgba: [200, 100, 0, 255].repeat(1024 * 1024),
        };
        std::fs::write(dir.join("icon.png"), shared.to_png()).unwrap();
        std::fs::write(dir.join("icon_ios.png"), ios.to_png()).unwrap();
        let p = project(
            &dir,
            "[package]\nname = \"a\"\nversion = \"1.0.0\"\nbundle_id = \"com.example.a\"\n\n\
             [package.icons]\nsource = \"icon.png\"\n\n[package.icons.ios]\nsource = \"icon_ios.png\"\n\n\
             [package.icons.android]\nsource = \"none.png\"\n",
        );
        let icon = |platform| {
            let (metadata, diagnostics) = read(&p, platform);
            (metadata.and_then(|m| m.icon), diagnostics)
        };
        let (own, diagnostics) = icon(Platform::Ios);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let own = own.unwrap();
        assert_eq!(own.path, dir.join("icon_ios.png"));
        assert_eq!(own.image.rgba, ios.rgba);
        let (others, _) = icon(Platform::MacOs);
        assert_eq!(others.unwrap().path, dir.join("icon.png"));
        // A platform's own icon is checked where it is named.
        let (_, diagnostics) = icon(Platform::Android);
        assert!(
            diagnostics[0].message.contains("`none.png`"),
            "{diagnostics:?}"
        );
        assert_eq!(diagnostics[0].span.unwrap().line, 13);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_icon_and_signing_files_are_checked_where_named() {
        let dir = scratch("icon");
        std::fs::create_dir_all(&dir).unwrap();
        let small = Image {
            width: 64,
            height: 64,
            rgba: vec![0; 64 * 64 * 4],
        };
        std::fs::write(dir.join("icon.png"), small.to_png()).unwrap();
        let p = project(
            &dir,
            "[package]\nname = \"a\"\nversion = \"1.0.0\"\nbundle_id = \"com.example.a\"\n\n\
             [package.icons]\nsource = \"icon.png\"\n\n[package.android]\nkeystore = \"k.jks\"\n",
        );
        let (metadata, diagnostics) = read(&p, Platform::Android);
        assert!(metadata.is_none());
        let found: Vec<(ConfigCode, u32)> = diagnostics
            .iter()
            .map(|d| (d.code, d.span.unwrap().line))
            .collect();
        assert_eq!(
            found,
            [
                (ConfigCode::InvalidValue, 7),
                (ConfigCode::InvalidValue, 10),
                (ConfigCode::MissingRequired, 10),
            ]
        );
        assert!(diagnostics[0].message.contains("less than 1024"));

        let big = Image {
            width: 1024,
            height: 1024,
            rgba: [10, 20, 30, 0].repeat(1024 * 1024),
        };
        std::fs::write(dir.join("icon.png"), big.to_png()).unwrap();
        let p = project(
            &dir,
            "[package]\nname = \"a\"\nversion = \"1.0.0\"\nbundle_id = \"com.example.a\"\n\
             build = 7\norientation = \"landscape\"\n\n[package.icons]\nsource = \"icon.png\"\n\n\
             [package.permissions]\ncamera = \"Scans\"\n\n\
             [package.links]\nschemes = [\"notes\"]\nhosts = [\"notes.example.com\"]\n\n\
             [[package.documents]]\nname = \"Note\"\nextensions = [\"note\"]\nowned = true\n\n\
             [[package.shortcuts]]\nid = \"compose\"\ntitle = \"New Note\"\n\n\
             [[package.shortcuts]]\nid = \"today\"\ntitle = \"Today\"\nsubtitle = \"Due now\"\n\n\
             [package.update]\nfeed = \"https://notes.example.com/update.json\"\n\
             public_key = \"ZhYD3vE9VTLkf2FR1Iw6jMuY+6NLbT3iSvG6g2T8YuM=\"\n",
        );
        let declared = declared(&p);
        assert_eq!(declared.links.shortcuts.len(), 2);
        assert_eq!(
            declared.links.shortcuts[1].subtitle.as_deref(),
            Some("Due now")
        );
        assert_eq!(declared.links.documents.len(), 1);
        assert!(declared.links.documents[0].editor && declared.links.documents[0].owned);
        assert_eq!(declared.access(), [Access::Camera]);
        assert_eq!(declared.links.schemes, ["notes"]);
        assert_eq!(declared.links.hosts, ["notes.example.com"]);
        let (metadata, diagnostics) = read(&p, Platform::Ios);
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message.contains("transparent"));
        let metadata = metadata.unwrap();
        let info = metadata.apple("a");
        assert_eq!(
            (info.build, info.orientations),
            (7, Orientations::Landscape)
        );
        assert_eq!(info.usage, [(Access::Camera, "Scans".to_owned())]);
        assert_eq!(info.links, declared.links);
        let manifest = metadata.android("a");
        assert_eq!(manifest.package, "com.example.a");
        assert!(manifest.icon);
        assert_eq!(manifest.links, declared.links);
        let mut json = JsonWriter::new();
        metadata.write(&mut json);
        assert!(
            json.as_str()
                .contains(r#""links":{"schemes":["notes"],"hosts":["notes.example.com"]}"#)
        );
        assert!(json.as_str().contains(
            r#""documents":[{"name":"Note","extensions":["note"],"mime":["application/x-note"],"role":"editor","owned":true}]"#
        ));
        assert!(json.as_str().contains(
            r#""shortcuts":[{"id":"compose","title":"New Note"},{"id":"today","title":"Today","subtitle":"Due now"}]"#
        ));
        assert!(json.as_str().contains(
            r#""update":{"feed":"https://notes.example.com/update.json","public_key":"ZhYD3vE9VTLkf2FR1Iw6jMuY+6NLbT3iSvG6g2T8YuM="}"#
        ));
        let mut plan = crate::build::RustPlan::default();
        add_schemes(&mut plan, &p);
        let env: Vec<_> = plan
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(
            env,
            [
                (VERSION_ENV, "1.0.0".to_owned()),
                (
                    UPDATE_FEED_ENV,
                    "https://notes.example.com/update.json".to_owned()
                ),
                (
                    UPDATE_KEY_ENV,
                    "ZhYD3vE9VTLkf2FR1Iw6jMuY+6NLbT3iSvG6g2T8YuM=".to_owned()
                ),
                (SCHEMES_ENV, "notes".to_owned()),
                (DOCUMENTS_ENV, "note".to_owned()),
                (SHORTCUTS_ENV, "compose,today".to_owned())
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
