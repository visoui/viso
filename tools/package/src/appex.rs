//! iOS app extensions: a home-screen widget, a notification service, a
//! share sheet. Each is a program of its own, which the system runs apart
//! from the app, carried in the app's `PlugIns/`.
//!
//! A package carries one as `ios/extensions/<Name>/`:
//!
//! - `Info.plist`: its `NSExtension` (the extension point, and the principal
//!   class of one without `@main`), merged into what Viso writes;
//!   `$(PRODUCT_MODULE_NAME)` in it reads as `Name`. A `MinimumOSVersion`
//!   there raises the extension's above the app's;
//! - its Swift, `*.swift` at any depth, compiled as the module `Name`;
//! - `entitlements.plist`, if it needs any: what it is signed with, an
//!   app group the way the app's fragments ask for one
//!   ([`apple::app_group`]).
//!
//! The extension is named `<app id>.<Name>` and has the app's version. A
//! simulator build links its entitlements into it, as the app's are; a
//! device build is signed with a provisioning profile of its own.

use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::Digest as _;

use crate::apple::{self, Info};
use crate::fragment::{self, Fragment, Kind, Problem};
use crate::plist::{self, Dict, Value};
use crate::{files_under, io, run};

/// Where a package keeps its extensions.
pub const DIR: &str = "ios/extensions";

/// An app extension a package carries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Extension {
    /// The package's name.
    pub package: String,
    /// Its directory's name: its module, executable and bundle name.
    pub name: String,
    pub dir: PathBuf,
    /// Its `Info.plist`.
    pub info: Fragment,
    /// Its `entitlements.plist`, if it has one.
    pub entitlements: Option<Fragment>,
    /// Its Swift sources, in name order.
    pub sources: Vec<PathBuf>,
}

/// How an extension is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build {
    pub simulator: bool,
    /// Optimized, as a release is.
    pub optimized: bool,
}

/// How the extensions of an app are signed.
#[derive(Debug, Clone, Copy)]
pub enum Signing<'a> {
    /// Ad hoc, for the simulator, their entitlements linked in.
    Simulator,
    /// Not at all: a device build nothing signs.
    Unsigned,
    /// With `identity`, each under the one of `profiles` that names it.
    Device {
        identity: &'a str,
        profiles: &'a [PathBuf],
    },
}

/// Compiles `extensions` and puts each in the app `app` packaged at
/// `bundle`, signed as `signing` says, before the app is, whose signature
/// seals them; built optimized when `optimized`, under `scratch`.
pub fn embed_all(
    bundle: &Path,
    app: &Info,
    extensions: &[Extension],
    signing: Signing<'_>,
    optimized: bool,
    scratch: &Path,
) -> Result<(), String> {
    let simulator = matches!(signing, Signing::Simulator);
    for extension in extensions {
        let id = extension.id(&app.id);
        let entitlements = apple::Entitlements {
            fragments: extension.entitlements.as_slice(),
            group: app.app_group.as_deref(),
            ..Default::default()
        };
        let linked = if simulator {
            Some(
                entitlements
                    .simulated(&id)
                    .map_err(|problem| problem.to_string())?,
            )
        } else {
            None
        };
        let build = Build {
            simulator,
            optimized,
        };
        let binary = extension.compile(app, build, linked.as_ref(), scratch)?;
        let appex = extension.embed(bundle, app, simulator, &binary)?;
        let sign = scratch.join("sign").join(&extension.name);
        match signing {
            Signing::Simulator => {
                apple::sign(&appex, None, None, &apple::Entitlements::default(), &sign)?;
            }
            Signing::Unsigned => {}
            Signing::Device { identity, profiles } => {
                let profile = profile_for(&id, profiles, &sign).ok_or_else(|| {
                    format!(
                        "no provisioning profile in `[package.ios] extension_profiles` signs \
                         `{id}`, `{}`'s extension `{}`: make one for that identifier and name it \
                         there",
                        extension.package, extension.name
                    )
                })?;
                apple::sign(&appex, Some(identity), Some(profile), &entitlements, &sign)?;
            }
        }
    }
    Ok(())
}

/// The one of `profiles` that signs `id`, each decoded under `scratch`.
fn profile_for<'a>(id: &str, profiles: &'a [PathBuf], scratch: &Path) -> Option<&'a Path> {
    profiles.iter().enumerate().find_map(|(index, profile)| {
        let decoded = apple::provisioning(profile, &scratch.join(index.to_string())).ok()?;
        decoded.allows(id).then_some(profile.as_path())
    })
}

/// The extensions the package `package` carries under `dir`, in name order.
pub fn read(package: &str, dir: &Path) -> Result<Vec<Extension>, String> {
    let root = dir.join(DIR);
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", root.display())),
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .map(|dir| extension(package, &dir))
        .collect()
}

fn extension(package: &str, dir: &Path) -> Result<Extension, String> {
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    if !is_module_name(&name) {
        return Err(format!(
            "`{package}`'s extension `{}` is no Swift module name: a letter, then letters, \
             digits and `_`",
            dir.display()
        ));
    }
    let read = |file: &str| -> Result<Option<Fragment>, String> {
        let path = dir.join(file);
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(Fragment {
                package: package.to_owned(),
                path,
                text,
            })),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    };
    let info = read("Info.plist")?.ok_or_else(|| {
        format!("`{package}`'s extension `{name}` has no `Info.plist` naming its `NSExtension`")
    })?;
    let entitlements = read("entitlements.plist")?;
    let mut sources = Vec::new();
    files_under(dir, "swift", &mut sources)?;
    if sources.is_empty() {
        return Err(format!(
            "`{package}`'s extension `{name}` has no Swift (`*.swift`) under `{}`",
            dir.display()
        ));
    }
    Ok(Extension {
        package: package.to_owned(),
        name,
        dir: dir.to_owned(),
        info,
        entitlements,
        sources,
    })
}

/// A Swift module name: an ASCII letter, then letters, digits and `_`.
fn is_module_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Extension {
    /// Its bundle identifier, in the app `app`'s.
    pub fn id(&self, app: &str) -> String {
        format!("{app}.{}", self.name)
    }

    /// Its `Info.plist` as written, the module name in place.
    fn fragment(&self) -> Fragment {
        Fragment {
            text: self.info.text.replace("$(PRODUCT_MODULE_NAME)", &self.name),
            ..self.info.clone()
        }
    }

    /// Its `Info.plist`'s own dictionary.
    fn own(&self) -> Result<Dict, Problem> {
        let fragment = self.fragment();
        plist::read(&fragment.text, 1).map_err(|error| fragment.invalid(error))
    }

    /// The lowest iOS it runs on: its own, else the app's.
    fn minimum_os(&self, own: &Dict, app: &Info) -> String {
        match own.get("MinimumOSVersion") {
            Some(Value::String(version)) => version.clone(),
            _ => app.minimum_os.clone(),
        }
    }

    /// Whether the system enters it through `NSExtensionMain`, for a
    /// principal class or storyboard; else its Swift has a `@main`.
    fn principal(own: &Dict) -> bool {
        matches!(
            own.get("NSExtension"),
            Some(Value::Dict(extension))
                if extension.get("NSExtensionPrincipalClass").is_some()
                    || extension.get("NSExtensionMainStoryboard").is_some()
        )
    }

    /// Its Info.plist, as one of the app `app`'s extensions, for the
    /// simulator or a device.
    pub fn info_plist(&self, app: &Info, simulator: bool) -> Result<String, Problem> {
        let own = self.own()?;
        let point = match own.get("NSExtension") {
            Some(Value::Dict(extension)) => extension.get("NSExtensionPointIdentifier"),
            _ => None,
        };
        if !matches!(point, Some(Value::String(_))) {
            return Err(Problem {
                kind: Kind::Invalid,
                path: self.info.path.clone(),
                at: 0..0,
                message: "an extension's Info.plist names its extension point: \
                          `NSExtension` holds `NSExtensionPointIdentifier`"
                    .to_owned(),
                note: None,
            });
        }
        let platform = if simulator {
            "iPhoneSimulator"
        } else {
            "iPhoneOS"
        };
        let id = self.id(&app.id);
        let name: String = self.name.chars().take(15).collect();
        let mut dict = app.bundle_keys(&self.name, &id, &name, "XPC!");
        dict.extend([
            (
                "CFBundleSupportedPlatforms",
                Value::Array(vec![Value::string(platform)]),
            ),
            (
                "MinimumOSVersion",
                Value::String(self.minimum_os(&own, app)),
            ),
            (
                "UIDeviceFamily",
                Value::Array(vec![Value::Integer(1), Value::Integer(2)]),
            ),
        ]);
        dict.extend(app.group());
        fragment::merge_plist(&mut dict, GENERATED, &[self.fragment()])?;
        Ok(plist::write(&dict))
    }

    /// Compiles it for the app `app` into an executable under `scratch`,
    /// one a build of the same sources, flags and `entitlements` (those a
    /// simulator build links in) already compiled kept.
    pub fn compile(
        &self,
        app: &Info,
        build: Build,
        entitlements: Option<&Dict>,
        scratch: &Path,
    ) -> Result<PathBuf, String> {
        let own = self.own().map_err(|problem| problem.to_string())?;
        let arch = if build.simulator && cfg!(target_arch = "x86_64") {
            "x86_64"
        } else {
            "arm64"
        };
        let target = format!(
            "{arch}-apple-ios{}{}",
            self.minimum_os(&own, app),
            if build.simulator { "-simulator" } else { "" }
        );
        let mut args: Vec<String> = vec![
            "--sdk".into(),
            if build.simulator {
                "iphonesimulator"
            } else {
                "iphoneos"
            }
            .into(),
            "swiftc".into(),
            "-target".into(),
            target,
            "-module-name".into(),
            self.name.clone(),
            "-parse-as-library".into(),
            "-application-extension".into(),
        ];
        if build.optimized {
            args.extend(["-O".into(), "-whole-module-optimization".into()]);
        } else {
            args.push("-Onone".into());
        }
        if Self::principal(&own) {
            args.extend(linker(&["-e", "_NSExtensionMain"]));
        }
        let sections_dir = scratch.join("entitlements");
        if let Some(entitlements) = entitlements {
            for (section, path) in apple::entitlement_sections(entitlements, &sections_dir)? {
                let path = path.display().to_string();
                args.extend(linker(&["-sectcreate", "__TEXT", section, &path]));
            }
        }
        let mut digest = sha2::Sha256::new();
        for arg in &args {
            digest.update(arg.as_bytes());
            digest.update([0]);
        }
        for source in &self.sources {
            let bytes = io(source, std::fs::read(source))?;
            digest.update(
                source
                    .strip_prefix(&self.dir)
                    .unwrap_or(source)
                    .as_os_str()
                    .as_encoded_bytes(),
            );
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(&bytes);
        }
        let hash: String = digest.finalize()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = scratch.join(format!("{}-{hash}", self.name));
        let out = dir.join(&self.name);
        if out.is_file() {
            return Ok(out);
        }
        io(&dir, std::fs::create_dir_all(&dir))?;
        let partial = dir.join(format!("{}.partial", self.name));
        run(Command::new("xcrun")
            .args(&args)
            .arg("-o")
            .arg(&partial)
            .args(&self.sources))
        .map_err(|why| {
            format!(
                "`{}`'s extension `{}` does not compile: {why}",
                self.package, self.name
            )
        })?;
        io(&out, std::fs::rename(&partial, &out))?;
        Ok(out)
    }

    /// Puts it, its executable `binary`, in the app `app` packaged at
    /// `bundle`: `PlugIns/<Name>.appex`, replacing what was there. It is
    /// not yet signed.
    pub fn embed(
        &self,
        bundle: &Path,
        app: &Info,
        simulator: bool,
        binary: &Path,
    ) -> Result<PathBuf, String> {
        let appex = bundle.join("PlugIns").join(format!("{}.appex", self.name));
        let _ = std::fs::remove_dir_all(&appex);
        io(&appex, std::fs::create_dir_all(&appex))?;
        let exe = appex.join(&self.name);
        io(&exe, std::fs::copy(binary, &exe))?;
        let plist = self
            .info_plist(app, simulator)
            .map_err(|problem| problem.to_string())?;
        let path = appex.join("Info.plist");
        io(&path, std::fs::write(&path, plist))?;
        Ok(appex)
    }
}

/// What the keys Viso writes itself are, as a message names them.
const GENERATED: &str = "what Viso writes for the extension";

/// `args` passed through `swiftc` to the linker.
fn linker(args: &[&str]) -> Vec<String> {
    args.iter()
        .flat_map(|arg| ["-Xlinker".to_owned(), (*arg).to_owned()])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> Info {
        Info {
            id: "com.example.notes".into(),
            display_name: "Notes".into(),
            version: "2.1.0".into(),
            build: 7,
            app_group: Some("group.com.example.notes".into()),
            ..Info::dev("notes")
        }
    }

    fn widget(body: &str) -> Extension {
        Extension {
            package: "viso-home-widget".into(),
            name: "VisoWidget".into(),
            dir: PathBuf::from("/p/w/ios/extensions/VisoWidget"),
            info: Fragment {
                package: "viso-home-widget".into(),
                path: PathBuf::from("/p/w/ios/extensions/VisoWidget/Info.plist"),
                text: format!(
                    "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n{body}</dict>\n</plist>\n"
                ),
            },
            entitlements: None,
            sources: vec![PathBuf::from("/p/w/ios/extensions/VisoWidget/Widget.swift")],
        }
    }

    #[test]
    fn an_extension_is_named_in_the_app_and_has_its_version() {
        let ext = widget(
            "<key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key>\
             <string>com.apple.widgetkit-extension</string></dict>\n",
        );
        assert_eq!(ext.id("com.example.notes"), "com.example.notes.VisoWidget");
        let text = ext.info_plist(&app(), true).unwrap();
        let dict = plist::read(&text, 0).unwrap();
        let string = |key: &str| match dict.get(key) {
            Some(Value::String(text)) => text.clone(),
            other => panic!("{key}: {other:?}"),
        };
        assert_eq!(string("CFBundleIdentifier"), "com.example.notes.VisoWidget");
        assert_eq!(string("CFBundleExecutable"), "VisoWidget");
        assert_eq!(string("CFBundlePackageType"), "XPC!");
        assert_eq!(string("CFBundleShortVersionString"), "2.1.0");
        assert_eq!(string("CFBundleVersion"), "7");
        assert_eq!(string("MinimumOSVersion"), "15.0");
        assert_eq!(string(apple::APP_GROUP_KEY), "group.com.example.notes");
        assert!(!Extension::principal(&ext.own().unwrap()));
    }

    #[test]
    fn its_own_keys_raise_its_os_and_name_its_principal_class() {
        let ext = widget(
            "<key>MinimumOSVersion</key><string>16.1</string>\n\
             <key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key>\
             <string>com.apple.usernotifications.service</string>\
             <key>NSExtensionPrincipalClass</key>\
             <string>$(PRODUCT_MODULE_NAME).NotificationService</string></dict>\n",
        );
        let own = ext.own().unwrap();
        assert_eq!(ext.minimum_os(&own, &app()), "16.1");
        assert!(Extension::principal(&own));
        let text = ext.info_plist(&app(), false).unwrap();
        assert!(text.contains("<string>VisoWidget.NotificationService</string>"));
        assert!(text.contains("<string>iPhoneOS</string>"));
    }

    #[test]
    fn an_extension_without_its_point_or_with_a_bad_name_is_refused() {
        let problem = widget("<key>A</key><string>b</string>\n")
            .info_plist(&app(), true)
            .unwrap_err();
        assert_eq!(problem.kind, Kind::Invalid);
        assert!(problem.message.contains("NSExtensionPointIdentifier"));
        let clash = widget(
            "<key>CFBundleExecutable</key><string>Other</string>\n\
             <key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key>\
             <string>x</string></dict>\n",
        )
        .info_plist(&app(), true)
        .unwrap_err();
        assert_eq!(clash.kind, Kind::Conflict);
        assert!(is_module_name("VisoWidget_2"));
        assert!(!is_module_name("2Widget") && !is_module_name("my-widget") && !is_module_name(""));
    }

    #[test]
    fn a_package_carries_its_extensions_in_its_directory() {
        let dir = std::env::temp_dir().join(format!("viso-appex-{}", std::process::id()));
        let ext = dir.join(DIR).join("Share");
        std::fs::create_dir_all(ext.join("Sources")).unwrap();
        std::fs::write(ext.join("Info.plist"), "<plist/>").unwrap();
        std::fs::write(ext.join("Sources/Share.swift"), "").unwrap();
        std::fs::write(ext.join("Sources/notes.txt"), "").unwrap();
        let found = read("viso-share", &dir).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Share");
        assert_eq!(found[0].sources, [ext.join("Sources/Share.swift")]);
        assert!(found[0].entitlements.is_none());
        std::fs::remove_file(ext.join("Sources/Share.swift")).unwrap();
        assert!(
            read("viso-share", &dir)
                .unwrap_err()
                .contains("has no Swift")
        );
        assert!(read("viso-none", &dir.join("missing")).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
