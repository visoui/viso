//! The Android SDK and NDK, the Cargo build of the app as the shared library
//! the Java shell loads, and the signed APK and app bundle around it.
//!
//! The app's executable is linked as a shared library that keeps `main` and
//! `JNI_OnLoad` exported for the loader and the VM, its segments aligned to
//! 16 KiB so it loads on 16 KiB-page devices. A package holds that library
//! for each ABI, the Java shell compiled to dex, the launcher icon at each
//! density and the manifest filled in for the app. An APK is aligned and
//! signed with `apksigner`; an app bundle (`.aab`), the form a store takes,
//! is laid out as `bundletool` reads it and signed with `jarsigner`. A
//! release key's passwords are read from the environment by the tools
//! themselves and never pass through a command line.
//!
//! The shell's Java and its manifest template come from the packages the app
//! links (see [`Shell`]). A dev APK also asks for the network, for its dev
//! channel; a release APK does not.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use crate::aar::Library;
use crate::archive::{self, Entry, Kind};
use crate::fragment::{self, Fragment, LibraryManifest, Problem};
use crate::{Access, Links, Orientations, files_under, io, newest, run};

/// The ABI an app is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abi {
    Arm64,
    Armv7,
    X86_64,
    X86,
}

impl Abi {
    /// Every ABI, in the order a package lists them.
    pub const ALL: &'static [Abi] = &[Abi::Arm64, Abi::Armv7, Abi::X86_64, Abi::X86];

    /// The ABI an emulator on this host runs natively.
    pub const fn host() -> Abi {
        if cfg!(target_arch = "x86_64") {
            Abi::X86_64
        } else {
            Abi::Arm64
        }
    }

    /// The ABI `name` names, as an APK's library directory does.
    pub fn parse(name: &str) -> Option<Abi> {
        Abi::ALL.iter().copied().find(|abi| abi.as_str() == name)
    }

    /// The Rust target.
    pub const fn triple(self) -> &'static str {
        match self {
            Abi::Arm64 => "aarch64-linux-android",
            Abi::Armv7 => "armv7-linux-androideabi",
            Abi::X86_64 => "x86_64-linux-android",
            Abi::X86 => "i686-linux-android",
        }
    }

    /// The target the NDK's compiler is named for.
    const fn clang_target(self) -> &'static str {
        match self {
            Abi::Armv7 => "armv7a-linux-androideabi",
            other => other.triple(),
        }
    }

    /// The name of its library directory in an APK and of its system images.
    pub const fn as_str(self) -> &'static str {
        match self {
            Abi::Arm64 => "arm64-v8a",
            Abi::Armv7 => "armeabi-v7a",
            Abi::X86_64 => "x86_64",
            Abi::X86 => "x86",
        }
    }
}

/// The lowest API level an app supports (its `minSdkVersion`) unless the
/// project names a higher one.
pub const MIN_API: u32 = 26;

/// The activity the shell starts in.
pub const ACTIVITY: &str = "dev.viso.VisoActivity";

/// The launcher icon's densities, each with its size in pixels.
pub const ICON_DENSITIES: &[(&str, u32)] = &[
    ("mdpi", 48),
    ("hdpi", 72),
    ("xhdpi", 96),
    ("xxhdpi", 144),
    ("xxxhdpi", 192),
];

/// The arguments after `cargo rustc --` that link the app's executable as the
/// shell's library.
pub const RUSTC_ARGS: &[&str] = &[
    "-A",
    "linker_messages",
    "-Clink-arg=-shared",
    "-Clink-arg=-Wl,--export-dynamic-symbol=main",
    "-Clink-arg=-Wl,--export-dynamic-symbol=JNI_OnLoad",
    "-Clink-arg=-Wl,-u,JNI_OnLoad",
    "-Clink-arg=-Wl,-z,max-page-size=16384",
    // What a tombstone names the library by, and its symbols are found by.
    "-Clink-arg=-Wl,--build-id=sha1",
];

/// The variable a release keystore's password is read from.
pub const KEYSTORE_PASSWORD_ENV: &str = "VISO_ANDROID_KEYSTORE_PASSWORD";
/// The variable its key's password is read from; the keystore's when unset.
pub const KEY_PASSWORD_ENV: &str = "VISO_ANDROID_KEY_PASSWORD";

/// The version `bundletool` reads a bundle as.
const BUNDLETOOL_VERSION: &str = "1.17.2";

/// Where an SDK was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdkOrigin {
    /// The environment variable that names it.
    Variable(&'static str),
    /// The one `viso android use` installed.
    Viso,
    /// The place the Android tools install to by default.
    Default,
}

impl SdkOrigin {
    /// Where it came from, for a reader.
    pub fn describe(self) -> String {
        match self {
            SdkOrigin::Variable(name) => format!("from `{name}`"),
            SdkOrigin::Viso => "installed by `viso android use`".to_owned(),
            SdkOrigin::Default => "at the default location".to_owned(),
        }
    }
}

/// The SDK and NDK tools packaging uses.
#[derive(Debug, Clone)]
pub struct Sdk {
    /// The SDK root.
    pub root: PathBuf,
    /// Where it was found.
    pub origin: SdkOrigin,
    /// The NDK's LLVM `bin` directory.
    pub ndk_bin: PathBuf,
    /// The newest build-tools directory.
    pub build_tools: PathBuf,
    /// The newest platform's `android.jar`.
    pub platform_jar: PathBuf,
    /// `platform-tools/adb`.
    pub adb: PathBuf,
    /// `emulator/emulator`.
    pub emulator: PathBuf,
}

/// The Java shell: its sources' directories, the manifest template, with
/// `{package}`, `{version_code}`, `{version_name}`, `{min_sdk}`,
/// `{permissions}`, `{label}`, `{icon}`, `{orientation}`, `{links}` and
/// `{lib}` to fill in, the manifest fragments of the packages the app
/// links, merged into it (see [`crate::fragment`]), the Android
/// libraries they declare, which the shell's Java compiles against and
/// the APK takes in (see [`crate::maven`]), and the resources they carry.
#[derive(Debug, Clone)]
pub struct Shell {
    pub java: Vec<PathBuf>,
    pub manifest: PathBuf,
    pub fragments: Vec<Fragment>,
    pub libraries: Vec<Library>,
    /// The packages' `android/res/`, the app's last.
    pub resources: Vec<Resources>,
}

/// A package's Android resources, `android/res/`, linked with the app's:
/// one namespace for every package's, so a later package's resource of a
/// name replaces an earlier's (the app's last of all), as an Android
/// library's do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Resources {
    /// The package's name, for a message.
    pub package: String,
    pub dir: PathBuf,
    /// The Java package of the `R` class its Java reads them through,
    /// when it names one; that `R` holds every resource the app has.
    pub namespace: Option<String>,
}

impl Shell {
    /// What tells this shell's files apart from another time's: each Java
    /// source and the template, by path, length and modification time.
    pub fn stamp(&self) -> Result<String, String> {
        let mut inputs = Vec::new();
        for java in &self.java {
            files_under(java, "java", &mut inputs)?;
        }
        inputs.push(self.manifest.clone());
        for resources in &self.resources {
            all_files_under(&resources.dir, &mut inputs)?;
        }
        let libraries: Vec<&str> = self.libraries.iter().map(|l| l.name.as_str()).collect();
        let namespaces: Vec<&str> = self
            .resources
            .iter()
            .filter_map(|r| r.namespace.as_deref())
            .collect();
        Ok(stamp(
            &inputs,
            &format!("{} {}", libraries.join(" "), namespaces.join(" ")),
        ))
    }

    /// Whether the fragments merge with the template `template` and with
    /// each other.
    pub fn check(template: &str, fragments: &[Fragment]) -> Result<(), Problem> {
        fill_manifest(
            template,
            &Manifest::dev("app", Flavor::Release),
            "app",
            fragments,
            &[],
        )
        .map(drop)
    }
}

/// What kind of APK to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// A development build: optimized dex off, the dev channel's permission
    /// on.
    Dev,
    /// A release build.
    Release,
}

/// What the manifest says of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Its application id.
    pub package: String,
    /// The name under its icon.
    pub label: String,
    pub version_code: u32,
    pub version_name: String,
    pub min_sdk: u32,
    /// What it asks the user for.
    pub access: Vec<Access>,
    /// Whether it may use the network, as a dev build's channel does, and
    /// plain HTTP, as a server on the developer's machine answers.
    pub internet: bool,
    pub orientations: Orientations,
    /// Whether it has a launcher icon.
    pub icon: bool,
    /// The URLs that open it.
    pub links: Links,
}

impl Manifest {
    /// A development or `viso build` app's: named after `bin`, version 1,
    /// showing notifications, and on the network for a dev build's channel.
    pub fn dev(bin: &str, flavor: Flavor) -> Manifest {
        Manifest {
            package: package_name(bin),
            label: bin.to_owned(),
            version_code: 1,
            version_name: "1.0".to_owned(),
            min_sdk: MIN_API,
            access: vec![Access::Notifications],
            internet: flavor == Flavor::Dev,
            orientations: Orientations::Any,
            icon: false,
            links: Links::default(),
        }
    }
}

/// The `<uses-permission>` lines `access` needs.
fn permissions(access: Access) -> &'static [&'static str] {
    match access {
        Access::Camera => &[r#"<uses-permission android:name="android.permission.CAMERA" />"#],
        // Changing the audio mode, as a call does, needs the second; it is
        // granted as the app installs.
        Access::Microphone => &[
            r#"<uses-permission android:name="android.permission.RECORD_AUDIO" />"#,
            r#"<uses-permission android:name="android.permission.MODIFY_AUDIO_SETTINGS" />"#,
        ],
        Access::Location => &[
            r#"<uses-permission android:name="android.permission.ACCESS_COARSE_LOCATION" />"#,
            r#"<uses-permission android:name="android.permission.ACCESS_FINE_LOCATION" />"#,
        ],
        Access::Photos => &[
            r#"<uses-permission android:name="android.permission.READ_MEDIA_IMAGES" />"#,
            r#"<uses-permission android:name="android.permission.READ_EXTERNAL_STORAGE" android:maxSdkVersion="32" />"#,
        ],
        Access::Contacts => {
            &[r#"<uses-permission android:name="android.permission.READ_CONTACTS" />"#]
        }
        Access::Calendars => &[
            r#"<uses-permission android:name="android.permission.READ_CALENDAR" />"#,
            r#"<uses-permission android:name="android.permission.WRITE_CALENDAR" />"#,
        ],
        // Android keeps no reminders of its own.
        Access::Reminders => &[],
        Access::Bluetooth => &[
            r#"<uses-permission android:name="android.permission.BLUETOOTH_CONNECT" />"#,
            r#"<uses-permission android:name="android.permission.BLUETOOTH" android:maxSdkVersion="30" />"#,
        ],
        Access::Notifications => {
            &[r#"<uses-permission android:name="android.permission.POST_NOTIFICATIONS" />"#]
        }
        // Granted as the app installs.
        Access::Biometrics => {
            &[r#"<uses-permission android:name="android.permission.USE_BIOMETRIC" />"#]
        }
        // Both are granted as the app installs; the second tells whether the
        // device is online.
        Access::Network => &[
            r#"<uses-permission android:name="android.permission.INTERNET" />"#,
            r#"<uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />"#,
        ],
    }
}

/// What a package is signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// The standard debug keystore, created if missing.
    Debug,
    /// A release keystore, its passwords in [`KEYSTORE_PASSWORD_ENV`] and
    /// [`KEY_PASSWORD_ENV`].
    Release { keystore: PathBuf, alias: String },
    /// Nothing.
    Unsigned,
}

/// What to pack.
#[derive(Debug, Clone)]
pub struct Packing<'a> {
    /// The app's library for each ABI.
    pub libraries: Vec<(Abi, PathBuf)>,
    /// Where the package and what it is made of are kept; the compiled
    /// shell and resources are reused while their inputs stay the same.
    pub dir: &'a Path,
    /// The executable's name, which names the library and the package.
    pub bin: &'a str,
    pub shell: &'a Shell,
    pub manifest: Manifest,
    pub flavor: Flavor,
    /// The launcher icon at each of [`ICON_DENSITIES`], as PNGs.
    pub icons: Vec<Vec<u8>>,
    /// What [`Sdk::package`] and [`Sdk::bundle`] sign with; signed apart
    /// with [`Sdk::sign_apk`] and [`sign_bundle`] when `Unsigned`.
    pub key: Key,
}

impl<'a> Packing<'a> {
    /// A dev or `viso build` APK of `library`, for `abi`, asking for
    /// `access` as well and opened by `links`.
    #[allow(clippy::too_many_arguments)]
    pub fn dev(
        library: &Path,
        abi: Abi,
        dir: &'a Path,
        bin: &'a str,
        shell: &'a Shell,
        flavor: Flavor,
        access: &[Access],
        links: &Links,
    ) -> Packing<'a> {
        let mut manifest = Manifest::dev(bin, flavor);
        manifest.links = links.clone();
        for access in access {
            if !manifest.access.contains(access) {
                manifest.access.push(*access);
            }
        }
        Packing {
            libraries: vec![(abi, library.to_owned())],
            dir,
            bin,
            shell,
            manifest,
            flavor,
            icons: Vec::new(),
            key: Key::Debug,
        }
    }
}

/// A packaged app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apk {
    pub path: PathBuf,
    /// Its application id.
    pub package: String,
}

impl Apk {
    /// The component `am start` launches.
    pub fn component(&self) -> String {
        format!("{}/{ACTIVITY}", self.package)
    }
}

/// The application id of the app named `bin`.
pub fn package_name(bin: &str) -> String {
    format!("dev.viso.{}", library_name(bin))
}

/// The name the library is loaded by: `lib<name>.so`.
pub fn library_name(bin: &str) -> String {
    bin.replace('-', "_")
}

impl Sdk {
    /// The SDK at `$ANDROID_HOME` or `$ANDROID_SDK_ROOT`, else `viso`, the
    /// one Viso installed, else the default place; with the NDK at
    /// `$ANDROID_NDK_HOME` or its newest under the SDK.
    pub fn locate(viso: Option<&Path>) -> Result<Sdk, String> {
        let home = user_home().unwrap_or_default();
        let (root, origin) = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
            .into_iter()
            .find_map(|name| {
                let value = std::env::var_os(name).filter(|v| !v.is_empty())?;
                Some((PathBuf::from(value), SdkOrigin::Variable(name)))
            })
            .or_else(|| Some((viso.filter(|v| v.is_dir())?.to_owned(), SdkOrigin::Viso)))
            .unwrap_or_else(|| (default_sdk(&home), SdkOrigin::Default));
        if !root.is_dir() {
            return Err(match origin {
                SdkOrigin::Variable(name) => {
                    format!(
                        "`{name}` names {}, which is not a directory",
                        root.display()
                    )
                }
                _ => format!("no Android SDK at {}", root.display()),
            });
        }
        let ndk = std::env::var_os("ANDROID_NDK_HOME")
            .map(PathBuf::from)
            .or_else(|| newest(&root.join("ndk"), |_| true))
            .ok_or("no NDK under $ANDROID_HOME/ndk (set ANDROID_NDK_HOME)")?;
        let prebuilt = newest(&ndk.join("toolchains/llvm/prebuilt"), |_| true)
            .ok_or("the NDK has no LLVM toolchain")?;
        let build_tools =
            newest(&root.join("build-tools"), |_| true).ok_or("no SDK build-tools installed")?;
        let platform = newest(&root.join("platforms"), |n| {
            n.strip_prefix("android-")
                .is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
        })
        .ok_or("no SDK platform installed")?;
        Ok(Sdk {
            ndk_bin: prebuilt.join("bin"),
            build_tools,
            platform_jar: platform.join("android.jar"),
            adb: executable(&root.join("platform-tools"), "adb"),
            emulator: executable(&root.join("emulator"), "emulator"),
            root,
            origin,
        })
    }

    /// The environment Cargo builds the app for `abi` with: the NDK's
    /// linker, C compiler and archiver, and the SDK, its platform and its
    /// build tools, for a dependency's build script that compiles Java.
    pub fn cargo_env(&self, abi: Abi) -> Vec<(String, PathBuf)> {
        let clang = wrapper(
            &self.ndk_bin,
            &format!("{}{MIN_API}-clang", abi.clang_target()),
            "cmd",
        );
        let target = abi.triple().replace('-', "_");
        let mut env = vec![
            (
                format!("CARGO_TARGET_{}_LINKER", target.to_uppercase()),
                clang.clone(),
            ),
            (format!("CC_{target}"), clang),
            (format!("AR_{target}"), executable(&self.ndk_bin, "llvm-ar")),
            ("ANDROID_HOME".to_owned(), self.root.clone()),
        ];
        let named = |path: &Path| path.file_name().map(PathBuf::from);
        if let Some(platform) = self.platform_jar.parent().and_then(named) {
            env.push(("ANDROID_PLATFORM".to_owned(), platform));
        }
        if let Some(version) = named(&self.build_tools) {
            env.push(("ANDROID_BUILD_TOOLS_VERSION".to_owned(), version));
        }
        env
    }

    /// Packs `packing` into the signed APK `<dir>/<bin>.apk`.
    pub fn package(&self, packing: &Packing<'_>) -> Result<Apk, String> {
        let dir = packing.dir;
        io(dir, std::fs::create_dir_all(dir))?;
        let base = self.base(packing, false)?;
        let dex = self.dex(packing)?;

        // The resources and manifest as `aapt2` linked them, `resources.arsc`
        // still stored; the libraries stored, so they map straight from the
        // APK; the dex; what the Android libraries bring besides.
        let mut entries = archive::unzip(&io(&base, std::fs::read(&base))?)
            .map_err(|why| format!("{}: {why}", base.display()))?;
        entries.extend(dex_entries(&dex, "")?);
        entries.extend(libraries(packing, "lib/")?);
        let taken: std::collections::HashSet<String> =
            entries.iter().map(|e| e.name.clone()).collect();
        let more = library_files(packing, &dex, "", "assets/", "lib/")?;
        entries.extend(more.into_iter().filter(|e| !taken.contains(&e.name)));
        let unaligned = dir.join("unaligned.apk");
        let bytes = archive::zip_bytes(&entries).map_err(|e| e.to_string())?;
        io(&unaligned, std::fs::write(&unaligned, bytes))?;
        let apk = dir.join(format!("{}.apk", packing.bin));
        run(Command::new(executable(&self.build_tools, "zipalign"))
            .args(["-P", "16", "-f", "4"])
            .arg(&unaligned)
            .arg(&apk))?;
        self.sign_apk(&apk, &packing.key)?;
        Ok(Apk {
            path: apk,
            package: packing.manifest.package.clone(),
        })
    }

    /// Lays `packing` out as the app bundle `<dir>/<bin>.aab`: its one
    /// module, `base`, with the manifest and resources in protocol buffer
    /// form, the dex and each ABI's library; signed with `jarsigner`.
    pub fn bundle(&self, packing: &Packing<'_>) -> Result<PathBuf, String> {
        let dir = packing.dir;
        io(dir, std::fs::create_dir_all(dir))?;
        let linked = self.base(packing, true)?;
        let dex = self.dex(packing)?;
        let mut entries = vec![Entry::file("BundleConfig.pb", bundle_config())];
        let linked_entries = archive::unzip(&io(&linked, std::fs::read(&linked))?)
            .map_err(|why| format!("{}: {why}", linked.display()))?;
        for mut entry in linked_entries {
            if entry.kind == Kind::Directory {
                continue;
            }
            entry.name = match entry.name.as_str() {
                "AndroidManifest.xml" => "base/manifest/AndroidManifest.xml".to_owned(),
                name if name == "resources.pb"
                    || name.starts_with("res/")
                    || name.starts_with("assets/") =>
                {
                    format!("base/{name}")
                }
                name => format!("base/root/{name}"),
            };
            entries.push(entry);
        }
        entries.extend(dex_entries(&dex, "base/dex/")?);
        entries.extend(libraries(packing, "base/lib/")?);
        let taken: std::collections::HashSet<String> =
            entries.iter().map(|e| e.name.clone()).collect();
        let more = library_files(packing, &dex, "base/root/", "base/assets/", "base/lib/")?;
        entries.extend(more.into_iter().filter(|e| !taken.contains(&e.name)));
        let aab = dir.join(format!("{}.aab", packing.bin));
        archive::zip(&mut entries, &aab)?;
        sign_bundle(&aab, &packing.key)?;
        Ok(aab)
    }

    /// Signs the aligned APK `apk` with `key`, in place.
    pub fn sign_apk(&self, apk: &Path, key: &Key) -> Result<(), String> {
        let mut apksigner = Command::new(wrapper(&self.build_tools, "apksigner", "bat"));
        apksigner.arg("sign");
        match key {
            Key::Debug => {
                apksigner.arg("--ks").arg(debug_keystore()?).args([
                    "--ks-pass",
                    "pass:android",
                    "--ks-key-alias",
                    "androiddebugkey",
                ]);
            }
            Key::Release { keystore, alias } => {
                let (store, key) = password_vars();
                apksigner
                    .arg("--ks")
                    .arg(keystore)
                    .args(["--ks-key-alias", alias])
                    .args(["--ks-pass", &format!("env:{store}")])
                    .args(["--key-pass", &format!("env:{key}")]);
            }
            Key::Unsigned => return Ok(()),
        }
        run(apksigner.arg(apk))
    }

    /// The SHA-256 fingerprints of the certificates the signed `apk` is
    /// signed with, as `assetlinks.json` names them: uppercase hex pairs
    /// joined by `:`.
    pub fn certificates(&self, apk: &Path) -> Result<Vec<String>, String> {
        let printed = crate::output(
            Command::new(wrapper(&self.build_tools, "apksigner", "bat"))
                .args(["verify", "--print-certs"])
                .arg(apk),
        )?;
        let fingerprints = fingerprints(&printed);
        if fingerprints.is_empty() {
            return Err(format!(
                "apksigner names no certificate of {}",
                apk.display()
            ));
        }
        Ok(fingerprints)
    }

    /// The dex files the APK holds, in their order: the shell's, then the
    /// Android libraries'; and the files the libraries' JARs carry beside
    /// their classes.
    fn dex(&self, packing: &Packing<'_>) -> Result<Compiled, String> {
        let mut dex = self.shell_dex(packing)?;
        let (libraries, java_resources) = self.library_dex(packing)?;
        dex.extend(libraries);
        Ok(Compiled {
            dex,
            java_resources,
        })
    }

    /// The shell, with the `R` classes [`Sdk::base`] wrote, compiled to dex
    /// against the platform and the libraries' classes; again only when a
    /// source, the platform, a library or the flavor changed.
    fn shell_dex(&self, packing: &Packing<'_>) -> Result<Vec<PathBuf>, String> {
        let dir = packing.dir;
        let mut sources = Vec::new();
        for java in &packing.shell.java {
            files_under(java, "java", &mut sources)?;
        }
        let generated = dir.join(GENERATED);
        if generated.is_dir() {
            files_under(&generated, "java", &mut sources)?;
        }
        let jars = library_jars(packing.shell);
        let out = dir.join("dex");
        let dex = out.join("classes.dex");
        let mut inputs = sources.clone();
        inputs.push(self.platform_jar.clone());
        inputs.extend(jars.iter().cloned());
        let stamp = stamp(&inputs, &format!("{:?}", packing.flavor));
        let stamp_file = out.join("inputs");
        if dex.is_file() && std::fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
            return dex_files(&out);
        }
        let classes = dir.join("classes");
        let _ = std::fs::remove_dir_all(&classes);
        let _ = std::fs::remove_dir_all(&out);
        for d in [&classes, &out] {
            io(d, std::fs::create_dir_all(d))?;
        }
        let classpath = std::env::join_paths(std::iter::once(&self.platform_jar).chain(&jars))
            .map_err(|e| format!("the libraries' classpath: {e}"))?;
        run(Command::new(jdk_tool("javac"))
            .args([
                "-source",
                "8",
                "-target",
                "8",
                "-Xlint:-options",
                "-encoding",
                "UTF-8",
            ])
            .arg("-classpath")
            .arg(classpath)
            .arg("-d")
            .arg(&classes)
            .args(&sources))?;
        let mut class_files = Vec::new();
        files_under(&classes, "class", &mut class_files)?;
        let mut d8 = Command::new(wrapper(&self.build_tools, "d8", "bat"));
        d8.args(["--min-api", &MIN_API.to_string()])
            .args((packing.flavor == Flavor::Release).then_some("--release"))
            .arg("--lib")
            .arg(&self.platform_jar);
        for jar in &jars {
            d8.arg("--classpath").arg(jar);
        }
        run(d8.arg("--output").arg(&out).args(&class_files))?;
        io(&stamp_file, std::fs::write(&stamp_file, stamp))?;
        dex_files(&out)
    }

    /// The Android libraries' classes as dex, in as many files as `d8`
    /// splits them into, and what their JARs carry beside the classes;
    /// again only when a library or the flavor changed.
    fn library_dex(&self, packing: &Packing<'_>) -> Result<(Vec<PathBuf>, PathBuf), String> {
        let out = packing.dir.join("dex-libraries");
        let resources = out.join("resources.zip");
        let jars = library_jars(packing.shell);
        // The layout of what is made here, raised when that changes.
        const MADE: u32 = 1;
        let stamp = stamp(&jars, &format!("{MADE} {:?}", packing.flavor));
        let stamp_file = out.join("inputs");
        if !std::fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
            let _ = std::fs::remove_dir_all(&out);
            io(&out, std::fs::create_dir_all(&out))?;
            if !jars.is_empty() {
                run(Command::new(wrapper(&self.build_tools, "d8", "bat"))
                    .args(["--min-api", &MIN_API.to_string()])
                    .args((packing.flavor == Flavor::Release).then_some("--release"))
                    .arg("--lib")
                    .arg(&self.platform_jar)
                    .arg("--output")
                    .arg(&out)
                    .args(&jars))?;
            }
            let mut entries: Vec<Entry> = crate::aar::java_resources(&jars)?
                .into_iter()
                .map(|(name, data)| Entry::file(&name, data))
                .collect();
            archive::zip(&mut entries, &resources)?;
            io(&stamp_file, std::fs::write(&stamp_file, stamp))?;
        }
        Ok((dex_files(&out)?, resources))
    }

    /// The manifest, the launcher icons, the Android libraries' resources
    /// and the packages' linked by `aapt2`: as an APK, or in the protocol
    /// buffer form a bundle holds when `proto`; the `R` classes of the app,
    /// of each library and of each package's namespace under [`GENERATED`];
    /// again only when one of them changed.
    fn base(&self, packing: &Packing<'_>, proto: bool) -> Result<PathBuf, String> {
        let dir = packing.dir;
        let libraries = &packing.shell.libraries;
        let template = io(
            &packing.shell.manifest,
            std::fs::read_to_string(&packing.shell.manifest),
        )?;
        let mut manifests = Vec::new();
        for library in libraries {
            if let Some(path) = &library.manifest {
                manifests.push(LibraryManifest {
                    name: library.name.clone(),
                    text: io(path, std::fs::read_to_string(path))?,
                });
            }
        }
        let manifest = fill_manifest(
            &template,
            &packing.manifest,
            packing.bin,
            &packing.shell.fragments,
            &manifests,
        )
        .map_err(|problem| problem.to_string())?;
        let resources = &packing.shell.resources;
        let mut resource_files = Vec::new();
        for package in resources {
            all_files_under(&package.dir, &mut resource_files)?;
        }
        let mut hasher = DefaultHasher::new();
        let names: Vec<&str> = libraries.iter().map(|l| l.name.as_str()).collect();
        (&manifest, &packing.icons, proto, &names, resources).hash(&mut hasher);
        stamp(&resource_files, "").hash(&mut hasher);
        let stamp = format!("{:016x}", hasher.finish());
        let name = if proto { "base-proto" } else { "base" };
        let base = dir.join(format!("{name}.apk"));
        let stamp_file = dir.join(format!("{name}.inputs"));
        if base.is_file() && std::fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
            return Ok(base);
        }
        let manifest_path = dir.join("AndroidManifest.xml");
        io(&manifest_path, std::fs::write(&manifest_path, &manifest))?;
        let _ = std::fs::remove_file(&base);
        let aapt2 = executable(&self.build_tools, "aapt2");

        let compiled = dir.join("compiled");
        let _ = std::fs::remove_dir_all(&compiled);
        let mut flats = Vec::new();
        if !packing.icons.is_empty() {
            let res = dir.join("res");
            let _ = std::fs::remove_dir_all(&res);
            io(&compiled, std::fs::create_dir_all(&compiled))?;
            for ((density, _), png) in ICON_DENSITIES.iter().zip(&packing.icons) {
                let mipmap = res.join(format!("mipmap-{density}"));
                io(&mipmap, std::fs::create_dir_all(&mipmap))?;
                let file = mipmap.join("ic_launcher.png");
                io(&file, std::fs::write(&file, png))?;
                run(Command::new(&aapt2)
                    .arg("compile")
                    .arg("-o")
                    .arg(&compiled)
                    .arg(&file))?;
                flats.push(compiled.join(format!("mipmap-{density}_ic_launcher.png.flat")));
            }
        }
        // Each library's resources, compiled once for every app; overlaid
        // the deepest dependency first, so a library's own resources win
        // over those of what it depends on, and the app's over all of them.
        let mut overlays = Vec::new();
        for library in libraries.iter().rev() {
            if let Some(res) = &library.res {
                overlays.push(self.compiled_resources(library, res)?);
            }
        }
        // The packages' resources over the libraries', in their order.
        let own = dir.join("compiled-packages");
        let _ = std::fs::remove_dir_all(&own);
        for (index, package) in resources.iter().enumerate() {
            io(&own, std::fs::create_dir_all(&own))?;
            let zip = own.join(format!("{index}-{}.zip", package.package));
            run(Command::new(&aapt2)
                .arg("compile")
                .arg("--dir")
                .arg(&package.dir)
                .arg("-o")
                .arg(&zip))
            .map_err(|why| format!("`{}`'s `android/res`: {why}", package.package))?;
            overlays.push(zip);
        }
        let packages: Vec<&str> = libraries
            .iter()
            .filter_map(|l| l.package.as_deref())
            .chain(resources.iter().filter_map(|r| r.namespace.as_deref()))
            .filter(|p| *p != packing.manifest.package)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let java = dir.join(format!("{GENERATED}-{name}"));
        let _ = std::fs::remove_dir_all(&java);
        io(&java, std::fs::create_dir_all(&java))?;
        let mut link = Command::new(&aapt2);
        link.arg("link")
            .args(proto.then_some("--proto-format"))
            .arg("-I")
            .arg(&self.platform_jar)
            .arg("--manifest")
            .arg(&manifest_path)
            .arg("--java")
            .arg(&java);
        if !packages.is_empty() {
            link.arg("--extra-packages").arg(packages.join(":"));
        }
        if !overlays.is_empty() {
            link.arg("--auto-add-overlay");
            for overlay in &overlays {
                link.arg("-R").arg(overlay);
            }
            for flat in &flats {
                link.arg("-R").arg(flat);
            }
        } else {
            link.args(&flats);
        }
        run(link.arg("-o").arg(&base))?;
        sync_tree(&java, &dir.join(GENERATED))?;
        let _ = std::fs::remove_dir_all(&java);
        io(&stamp_file, std::fs::write(&stamp_file, stamp))?;
        Ok(base)
    }

    /// The resources of `library`, at `res`, compiled by `aapt2` into a zip
    /// of flat files kept beside them, so every app reuses them.
    fn compiled_resources(&self, library: &Library, res: &Path) -> Result<PathBuf, String> {
        // Flat files are of the build tools that compiled them.
        let tools = self.build_tools.file_name().unwrap_or_default();
        let zip = res.with_file_name(format!("res-{}.flat.zip", tools.to_string_lossy()));
        if zip.is_file() {
            return Ok(zip);
        }
        let partial = zip.with_file_name(format!(".res.flat.{}.zip", std::process::id()));
        run(Command::new(executable(&self.build_tools, "aapt2"))
            .arg("compile")
            .arg("--dir")
            .arg(res)
            .arg("-o")
            .arg(&partial))
        .map_err(|why| format!("{}'s resources: {why}", library.name))?;
        io(&zip, std::fs::rename(&partial, &zip))?;
        Ok(zip)
    }
}

/// Where [`Sdk::base`] writes the `R` classes the shell compiles with.
const GENERATED: &str = "gen";

/// What [`Sdk::dex`] made.
struct Compiled {
    dex: Vec<PathBuf>,
    /// A zip of the files the libraries' JARs carry beside their classes.
    java_resources: PathBuf,
}

/// The dex files `d8` wrote into `dir`, in their order: `classes.dex`,
/// `classes2.dex`, …
fn dex_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dex: Vec<(u32, PathBuf)> = io(dir, std::fs::read_dir(dir))?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let number = name.strip_prefix("classes")?.strip_suffix(".dex")?;
            let number = if number.is_empty() {
                1
            } else {
                number.parse().ok()?
            };
            Some((number, entry.path()))
        })
        .collect();
    dex.sort();
    Ok(dex.into_iter().map(|(_, path)| path).collect())
}

/// The JARs of the shell's Android libraries, in their order.
fn library_jars(shell: &Shell) -> Vec<PathBuf> {
    shell
        .libraries
        .iter()
        .flat_map(|library| library.jars.iter().cloned())
        .collect()
}

/// Makes the tree `to` hold what `from` holds, writing only the files whose
/// bytes differ, so what is unchanged keeps its time.
fn sync_tree(from: &Path, to: &Path) -> Result<(), String> {
    let mut wanted = Vec::new();
    files_under(from, "java", &mut wanted)?;
    let mut present = Vec::new();
    if to.is_dir() {
        files_under(to, "java", &mut present)?;
    }
    let mut kept = std::collections::HashSet::new();
    for file in &wanted {
        let relative = file.strip_prefix(from).map_err(|e| e.to_string())?;
        let target = to.join(relative);
        let bytes = io(file, std::fs::read(file))?;
        if std::fs::read(&target).ok().as_deref() != Some(bytes.as_slice()) {
            if let Some(parent) = target.parent() {
                io(parent, std::fs::create_dir_all(parent))?;
            }
            io(&target, std::fs::write(&target, &bytes))?;
        }
        kept.insert(target);
    }
    for stale in present.into_iter().filter(|p| !kept.contains(p)) {
        io(&stale, std::fs::remove_file(&stale))?;
    }
    Ok(())
}

/// The dex files `compiled` names, as an APK (`prefix` `""`) or a bundle's
/// module (`base/dex/`) holds them: `classes.dex`, `classes2.dex`, …
fn dex_entries(compiled: &Compiled, prefix: &str) -> Result<Vec<Entry>, String> {
    compiled
        .dex
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let name = match i {
                0 => format!("{prefix}classes.dex"),
                i => format!("{prefix}classes{}.dex", i + 1),
            };
            Ok(Entry::file(&name, io(path, std::fs::read(path))?))
        })
        .collect()
}

/// Kinds of file `aapt2` stores in an APK as they are, already compressed
/// or opened by a descriptor.
const STORED: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "wav", "mp2", "mp3", "ogg", "aac", "mpg", "mpeg", "mid",
    "midi", "smf", "jet", "rtttl", "imy", "xmf", "mp4", "m4a", "m4v", "3gp", "3gpp", "3g2",
    "3gpp2", "amr", "awb", "wma", "wmv", "webm", "mkv", "tflite",
];

/// What the Android libraries bring besides their classes and resources:
/// their JARs' files at `root`, their assets under `assets` and their
/// native libraries, for each ABI the package holds, under `lib`.
fn library_files(
    packing: &Packing<'_>,
    compiled: &Compiled,
    root: &str,
    assets: &str,
    lib: &str,
) -> Result<Vec<Entry>, String> {
    let path = &compiled.java_resources;
    let mut entries: Vec<Entry> = archive::unzip(&io(path, std::fs::read(path))?)
        .map_err(|why| format!("{}: {why}", path.display()))?
        .into_iter()
        .filter(|entry| entry.kind != Kind::Directory)
        .map(|mut entry| {
            entry.name = format!("{root}{}", entry.name);
            entry.stored = false;
            entry
        })
        .collect();
    let stored = |name: &str| {
        Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| STORED.contains(&e.to_ascii_lowercase().as_str()))
    };
    for library in &packing.shell.libraries {
        if let Some(dir) = &library.assets {
            entries.extend(
                archive::entries(dir, assets, &stored)?
                    .into_iter()
                    .filter(|entry| entry.kind != Kind::Directory),
            );
        }
        for (abi, file) in &library.native {
            if !packing.libraries.iter().any(|(a, _)| a.as_str() == abi) {
                continue;
            }
            let Some(name) = file.file_name() else {
                continue;
            };
            entries.push(Entry {
                name: format!("{lib}{abi}/{}", name.to_string_lossy()),
                kind: Kind::File { executable: false },
                data: io(file, std::fs::read(file))?,
                stored: true,
            });
        }
    }
    Ok(entries)
}

/// Signs the app bundle `aab` with `key`, in place, as a JAR is signed.
pub fn sign_bundle(aab: &Path, key: &Key) -> Result<(), String> {
    let mut jarsigner = Command::new(jdk_tool("jarsigner"));
    jarsigner.args([
        "-sigalg",
        "SHA256withRSA",
        "-digestalg",
        "SHA-256",
        "-keystore",
    ]);
    let alias = match key {
        Key::Debug => {
            jarsigner
                .arg(debug_keystore()?)
                .args(["-storepass", "android"]);
            "androiddebugkey"
        }
        Key::Release { keystore, alias } => {
            let (store, key) = password_vars();
            jarsigner
                .arg(keystore)
                .args(["-storepass:env", store, "-keypass:env", key]);
            alias.as_str()
        }
        Key::Unsigned => return Ok(()),
    };
    run(jarsigner.arg(aab).arg(alias))
}

/// Each ABI's library of `packing` under `prefix`, stored.
fn libraries(packing: &Packing<'_>, prefix: &str) -> Result<Vec<Entry>, String> {
    let lib = library_name(packing.bin);
    packing
        .libraries
        .iter()
        .map(|(abi, path)| {
            Ok(Entry {
                name: format!("{prefix}{}/lib{lib}.so", abi.as_str()),
                kind: Kind::File { executable: false },
                data: io(path, std::fs::read(path))?,
                stored: true,
            })
        })
        .collect()
}

/// The variables a release key's passwords are in: the key's own when it
/// is set, else the keystore's for both.
fn password_vars() -> (&'static str, &'static str) {
    let key = if std::env::var_os(KEY_PASSWORD_ENV).is_some() {
        KEY_PASSWORD_ENV
    } else {
        KEYSTORE_PASSWORD_ENV
    };
    (KEYSTORE_PASSWORD_ENV, key)
}

/// The current user's home directory: `$HOME`, falling back to `%USERPROFILE%`.
fn user_home() -> Option<PathBuf> {
    home_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

fn home_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    home.filter(|v| !v.is_empty())
        .or_else(|| userprofile.filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// A native executable in `dir`: `<name>.exe` on Windows, `<name>` elsewhere.
fn executable(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// A wrapper script in `dir`: `<name>.<win_ext>` on Windows, `<name>` elsewhere.
fn wrapper(dir: &Path, name: &str, win_ext: &str) -> PathBuf {
    if cfg!(windows) {
        dir.join(format!("{name}.{win_ext}"))
    } else {
        dir.join(name)
    }
}

/// A JDK tool: under `$JAVA_HOME`, else on `PATH`.
fn jdk_tool(name: &str) -> PathBuf {
    std::env::var_os("JAVA_HOME")
        .map(|home| executable(&PathBuf::from(home).join("bin"), name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// `BundleConfig.pb`: the `bundletool` version the bundle is laid out for,
/// as a protocol buffer — field 1, `Bundletool`, holding field 2, its
/// version.
fn bundle_config() -> Vec<u8> {
    let version = BUNDLETOOL_VERSION.as_bytes();
    let mut inner = vec![0x12, version.len() as u8];
    inner.extend_from_slice(version);
    let mut config = vec![0x0a, inner.len() as u8];
    config.extend_from_slice(&inner);
    config
}

/// The SDK's default place under `home`.
fn default_sdk(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Android/sdk")
    } else if cfg!(windows) {
        home.join("AppData/Local/Android/Sdk")
    } else {
        home.join("Android/Sdk")
    }
}

/// The manifest `template` filled in for the app `bin`, the `fragments`
/// merged in.
fn fill_manifest(
    template: &str,
    manifest: &Manifest,
    bin: &str,
    fragments: &[Fragment],
    libraries: &[LibraryManifest],
) -> Result<String, Problem> {
    let mut lines: Vec<&str> = Vec::new();
    if manifest.internet && !manifest.access.contains(&Access::Network) {
        lines.push(r#"<uses-permission android:name="android.permission.INTERNET" />"#);
    }
    for access in &manifest.access {
        lines.extend(permissions(*access));
    }
    let icon = if manifest.icon {
        r#"android:icon="@mipmap/ic_launcher""#
    } else {
        ""
    };
    let cleartext = if manifest.internet {
        r#"android:usesCleartextTraffic="true""#
    } else {
        ""
    };
    let orientation = match manifest.orientations {
        Orientations::Any => "",
        Orientations::Portrait => r#"android:screenOrientation="sensorPortrait""#,
        Orientations::Landscape => r#"android:screenOrientation="sensorLandscape""#,
    };
    let filled = template
        .replace("{links}", &intent_filters(&manifest.links))
        .replace("{package}", &manifest.package)
        .replace("{version_code}", &manifest.version_code.to_string())
        .replace("{version_name}", &xml(&manifest.version_name))
        .replace("{min_sdk}", &manifest.min_sdk.to_string())
        .replace("{label}", &xml(&manifest.label))
        .replace("{icon}", icon)
        .replace("{cleartext}", cleartext)
        .replace("{orientation}", orientation)
        .replace("{lib}", &library_name(bin));
    fragment::merge_manifest_with(
        &filled,
        "{permissions}",
        &lines,
        fragments,
        fragment::Libraries {
            manifests: libraries,
            min_sdk: manifest.min_sdk,
        },
        &manifest.package,
    )
}

/// The activity's intent filters for `links`: one taking every custom
/// scheme, one for the `https` links of the hosts, which Android checks
/// against each host's `/.well-known/assetlinks.json` as the app installs,
/// and for each document type one taking its MIME types and, when the
/// system may not know an extension, one matching the file's name.
fn intent_filters(links: &Links) -> String {
    const VIEW: &str = "<action android:name=\"android.intent.action.VIEW\" />";
    const EDIT: &str = "<action android:name=\"android.intent.action.EDIT\" />";
    const DEFAULT: &str = "<category android:name=\"android.intent.category.DEFAULT\" />";
    const BROWSABLE: &str = "<category android:name=\"android.intent.category.BROWSABLE\" />";
    const INDENT: &str = "\n                ";
    let mut out = String::new();
    let mut filter = |verify: bool, head: &[&str], data: Vec<String>| {
        if data.is_empty() {
            return;
        }
        let verify = if verify {
            " android:autoVerify=\"true\""
        } else {
            ""
        };
        out.push_str(&format!("\n            <intent-filter{verify}>"));
        for line in head {
            out.push_str(INDENT);
            out.push_str(line);
        }
        for line in data {
            out.push_str(&format!("{INDENT}<data {line} />"));
        }
        out.push_str("\n            </intent-filter>");
    };
    filter(
        false,
        &[VIEW, DEFAULT, BROWSABLE],
        links
            .schemes
            .iter()
            .map(|s| format!("android:scheme=\"{}\"", xml(s)))
            .collect(),
    );
    if !links.hosts.is_empty() {
        let mut data = vec!["android:scheme=\"https\"".to_owned()];
        data.extend(
            links
                .hosts
                .iter()
                .map(|h| format!("android:host=\"{}\"", xml(h))),
        );
        filter(true, &[VIEW, DEFAULT, BROWSABLE], data);
    }
    let files = ["android:scheme=\"content\"", "android:scheme=\"file\""].map(str::to_owned);
    for doc in &links.documents {
        let head: &[&str] = if doc.editor {
            &[VIEW, EDIT, DEFAULT]
        } else {
            &[VIEW, DEFAULT]
        };
        let mut data = files.to_vec();
        data.extend(
            doc.mime_types()
                .iter()
                .map(|m| format!("android:mimeType=\"{}\"", xml(m))),
        );
        filter(false, head, data);
        // A file manager names a type Android does not know as it pleases,
        // so such a file is matched by its name: a pattern for each count
        // of dots before the extension, the matcher being lazy.
        let unknown: Vec<&str> = doc.unknown_extensions().collect();
        if !unknown.is_empty() {
            let mut data = files.to_vec();
            data.push("android:host=\"*\"".to_owned());
            data.push("android:mimeType=\"*/*\"".to_owned());
            for ext in unknown {
                for dots in 0..4 {
                    data.push(format!(
                        "android:pathPattern=\".*{}\\\\.{}\"",
                        "\\\\..*".repeat(dots),
                        xml(ext)
                    ));
                }
            }
            filter(false, head, data);
        }
    }
    out
}

/// The SHA-256 digests `apksigner verify --print-certs` prints, each once,
/// as fingerprints.
fn fingerprints(printed: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in printed.lines() {
        let Some((_, hex)) = line.split_once("certificate SHA-256 digest:") else {
            continue;
        };
        let hex = hex.trim();
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let pairs: Vec<String> = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).to_ascii_uppercase())
            .collect();
        let fingerprint = pairs.join(":");
        if !out.contains(&fingerprint) {
            out.push(fingerprint);
        }
    }
    out
}

/// The `/.well-known/assetlinks.json` a host serves to vouch that the app
/// `package`, signed with the certificates of `fingerprints`, opens its
/// `https` links.
pub fn asset_links(package: &str, fingerprints: &[String]) -> String {
    let fingerprints: Vec<String> = fingerprints.iter().map(|f| json(f)).collect();
    format!(
        "[\n  {{\n    \"relation\": [\"delegate_permission/common.handle_all_urls\"],\n    \
         \"target\": {{\n      \"namespace\": \"android_app\",\n      \
         \"package_name\": {},\n      \"sha256_cert_fingerprints\": [{}]\n    }}\n  }}\n]\n",
        json(package),
        fingerprints.join(", ")
    )
}

/// `text` as a JSON string.
fn json(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `text` as an XML attribute value.
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        // A leading `@` or `?` would be read as a reference.
        .replacen('@', "\\@", usize::from(text.starts_with('@')))
        .replacen('?', "\\?", usize::from(text.starts_with('?')))
}

/// What tells two sets of inputs apart: each path, length and modification
/// time, and `extra`.
fn stamp(inputs: &[PathBuf], extra: &str) -> String {
    let mut stamp = String::from(extra);
    for path in inputs {
        let meta = std::fs::metadata(path).ok();
        let len = meta.as_ref().map_or(0, std::fs::Metadata::len);
        let modified = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        stamp.push_str(&format!("\n{} {len} {modified}", path.display()));
    }
    stamp
}

/// Every file under `dir`, at any depth, in name order.
fn all_files_under(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            all_files_under(&path, found)?;
        } else {
            found.push(path);
        }
    }
    Ok(())
}

/// The standard Android debug keystore, created if missing.
pub fn debug_keystore() -> Result<PathBuf, String> {
    let home = user_home().ok_or("HOME or USERPROFILE is not set")?;
    let dir = home.join(".android");
    let keystore = dir.join("debug.keystore");
    if keystore.exists() {
        return Ok(keystore);
    }
    io(&dir, std::fs::create_dir_all(&dir))?;
    run(Command::new(jdk_tool("keytool"))
        .args(["-genkeypair", "-keystore"])
        .arg(&keystore)
        .args([
            "-storepass",
            "android",
            "-keypass",
            "android",
            "-alias",
            "androiddebugkey",
            "-keyalg",
            "RSA",
            "-keysize",
            "2048",
            "-validity",
            "10000",
            "-dname",
            "CN=Android Debug,O=Android,C=US",
        ]))?;
    Ok(keystore)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_binary() {
        assert_eq!(package_name("my-app"), "dev.viso.my_app");
        assert_eq!(library_name("my-app"), "my_app");
        let apk = Apk {
            path: PathBuf::from("a.apk"),
            package: package_name("demo"),
        };
        assert_eq!(apk.component(), "dev.viso.demo/dev.viso.VisoActivity");
    }

    #[test]
    fn a_dev_apk_asks_for_what_the_app_declares_once() {
        let shell = Shell {
            java: Vec::new(),
            manifest: PathBuf::new(),
            fragments: Vec::new(),
            libraries: Vec::new(),
            resources: Vec::new(),
        };
        let dir = Path::new("/out");
        let packing = Packing::dev(
            Path::new("/lib.so"),
            Abi::Arm64,
            dir,
            "a",
            &shell,
            Flavor::Dev,
            &[Access::Camera, Access::Notifications],
            &Links {
                schemes: vec!["notes".into()],
                ..Links::default()
            },
        );
        assert_eq!(
            packing.manifest.access,
            [Access::Notifications, Access::Camera]
        );
        assert_eq!(packing.manifest.links.schemes, ["notes"]);
    }

    #[test]
    fn a_library_brings_its_files_for_the_packed_abis_and_its_dex_follows_the_shell_s() {
        let dir = std::env::temp_dir().join(format!("viso-android-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("lib");
        for (path, bytes) in [
            ("jni/arm64-v8a/libnative.so", &b"arm"[..]),
            ("jni/x86/libnative.so", b"x86"),
            ("assets/model.tflite", b"model"),
            ("assets/notes/a.txt", b"notes"),
        ] {
            let path = lib.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let resources = dir.join("resources.zip");
        archive::zip(
            &mut [Entry::file("billing.properties", b"version=1".to_vec())],
            &resources,
        )
        .unwrap();
        let library = Library {
            native: vec![
                ("arm64-v8a".into(), lib.join("jni/arm64-v8a/libnative.so")),
                ("x86".into(), lib.join("jni/x86/libnative.so")),
            ],
            assets: Some(lib.join("assets")),
            ..Library::jar("com.example:lib:1.0", lib.join("classes.jar"))
        };
        let shell = Shell {
            java: Vec::new(),
            manifest: PathBuf::new(),
            fragments: Vec::new(),
            libraries: vec![library],
            resources: Vec::new(),
        };
        let packing = Packing::dev(
            Path::new("/lib.so"),
            Abi::Arm64,
            &dir,
            "a",
            &shell,
            Flavor::Dev,
            &[],
            &Links::default(),
        );
        let compiled = Compiled {
            dex: vec![
                dir.join("dex/classes.dex"),
                dir.join("dex-libraries/classes.dex"),
            ],
            java_resources: resources,
        };
        let files = library_files(
            &packing,
            &compiled,
            "base/root/",
            "base/assets/",
            "base/lib/",
        )
        .unwrap();
        let named: Vec<(&str, bool)> = files.iter().map(|e| (e.name.as_str(), e.stored)).collect();
        assert_eq!(
            named,
            [
                ("base/root/billing.properties", false),
                ("base/assets/model.tflite", true),
                ("base/assets/notes/a.txt", false),
                ("base/lib/arm64-v8a/libnative.so", true),
            ]
        );
        for (i, file) in compiled.dex.iter().enumerate() {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, [i as u8]).unwrap();
        }
        let dex: Vec<String> = dex_entries(&compiled, "base/dex/")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(dex, ["base/dex/classes.dex", "base/dex/classes2.dex"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_sources_keep_their_time_while_their_bytes_stay() {
        let dir = std::env::temp_dir().join(format!("viso-android-gen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (from, to) = (dir.join("from"), dir.join("to"));
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(from.join("a/R.java"), "class R {}");
        write(to.join("a/R.java"), "class R {}");
        write(to.join("b/R.java"), "stale");
        let kept = std::fs::metadata(to.join("a/R.java"))
            .unwrap()
            .modified()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        sync_tree(&from, &to).unwrap();
        assert_eq!(
            std::fs::metadata(to.join("a/R.java"))
                .unwrap()
                .modified()
                .unwrap(),
            kept
        );
        assert!(!to.join("b/R.java").exists());
        write(from.join("a/R.java"), "class R { int x; }");
        sync_tree(&from, &to).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("a/R.java")).unwrap(),
            "class R { int x; }"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_document_type_is_opened_by_its_mime_types_and_unknown_names() {
        let doc = |exts: &[&str], editor, owned| crate::Document {
            name: "Doc".into(),
            extensions: exts.iter().map(|e| (*e).into()).collect(),
            mime: Vec::new(),
            editor,
            owned,
        };
        let filters = intent_filters(&Links {
            documents: vec![doc(&["md"], false, false), doc(&["note"], true, true)],
            ..Links::default()
        });
        let viewer = "\
            <intent-filter>
                <action android:name=\"android.intent.action.VIEW\" />
                <category android:name=\"android.intent.category.DEFAULT\" />
                <data android:scheme=\"content\" />
                <data android:scheme=\"file\" />
                <data android:mimeType=\"text/markdown\" />
            </intent-filter>";
        assert!(filters.contains(viewer), "{filters}");
        let owned = "\
            <intent-filter>
                <action android:name=\"android.intent.action.VIEW\" />
                <action android:name=\"android.intent.action.EDIT\" />
                <category android:name=\"android.intent.category.DEFAULT\" />
                <data android:scheme=\"content\" />
                <data android:scheme=\"file\" />
                <data android:mimeType=\"application/x-note\" />
            </intent-filter>
            <intent-filter>
                <action android:name=\"android.intent.action.VIEW\" />
                <action android:name=\"android.intent.action.EDIT\" />
                <category android:name=\"android.intent.category.DEFAULT\" />
                <data android:scheme=\"content\" />
                <data android:scheme=\"file\" />
                <data android:host=\"*\" />
                <data android:mimeType=\"*/*\" />
                <data android:pathPattern=\".*\\\\.note\" />
                <data android:pathPattern=\".*\\\\..*\\\\.note\" />
                <data android:pathPattern=\".*\\\\..*\\\\..*\\\\.note\" />
                <data android:pathPattern=\".*\\\\..*\\\\..*\\\\..*\\\\.note\" />
            </intent-filter>";
        assert!(filters.ends_with(owned), "{filters}");
        assert_eq!(filters.matches("<intent-filter>").count(), 3);
        assert!(!filters.contains("BROWSABLE"));
    }

    #[test]
    fn the_asset_links_name_the_package_and_its_certificates() {
        let printed = "Verifies\nVerified using v2 scheme (APK Signature Scheme v2): true\n\
            Number of signers: 1\n\
            Signer #1 certificate DN: CN=Android Debug, O=Android, C=US\n\
            Signer #1 certificate SHA-256 digest: 0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9\n\
            Signer #1 certificate SHA-1 digest: 0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d\n";
        let found = fingerprints(printed);
        assert_eq!(
            found,
            [
                "0A:1B:2C:3D:4E:5F:60:71:82:93:A4:B5:C6:D7:E8:F9:0A:1B:2C:3D:4E:5F:60:71:82:93:A4:B5:C6:D7:E8:F9"
            ]
        );
        assert_eq!(
            asset_links("com.example.notes", &found),
            format!(
                "[\n  {{\n    \"relation\": [\"delegate_permission/common.handle_all_urls\"],\n    \
                 \"target\": {{\n      \"namespace\": \"android_app\",\n      \
                 \"package_name\": \"com.example.notes\",\n      \
                 \"sha256_cert_fingerprints\": [\"{}\"]\n    }}\n  }}\n]\n",
                found[0]
            )
        );
    }

    #[test]
    fn the_manifest_is_filled_in_for_the_app() {
        let template = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/platform/android/AndroidManifest.xml"
        ))
        .unwrap();
        let dev = fill_manifest(
            &template,
            &Manifest::dev("a-b", Flavor::Dev),
            "a-b",
            &[],
            &[],
        )
        .unwrap();
        assert!(dev.contains("package=\"dev.viso.a_b\""));
        assert!(dev.contains("android:label=\"a-b\""));
        assert!(dev.contains("android:value=\"a_b\""));
        assert!(dev.contains("android.permission.INTERNET"));
        assert!(dev.contains("android.permission.POST_NOTIFICATIONS"));
        assert!(!dev.contains("android:icon"));
        assert!(!dev.contains('{'), "{dev}");
        let release = fill_manifest(
            &template,
            &Manifest::dev("b", Flavor::Release),
            "b",
            &[],
            &[],
        )
        .unwrap();
        assert!(!release.contains("INTERNET"));
        assert!(dev.contains("usesCleartextTraffic"));
        assert!(!release.contains("usesCleartextTraffic"));
        // Asked for, the network is there in every build, named once.
        for flavor in [Flavor::Dev, Flavor::Release] {
            let mut online = Manifest::dev("b", flavor);
            online.access.push(Access::Network);
            let filled = fill_manifest(&template, &online, "b", &[], &[]).unwrap();
            assert_eq!(filled.matches("android.permission.INTERNET").count(), 1);
            assert!(filled.contains("android.permission.ACCESS_NETWORK_STATE"));
        }

        let notes = Manifest {
            package: "com.example.notes".into(),
            label: "Notes & \"More\"".into(),
            version_code: 42,
            version_name: "2.1.0".into(),
            min_sdk: 28,
            access: vec![Access::Camera, Access::Location],
            internet: false,
            orientations: Orientations::Portrait,
            icon: true,
            links: Links {
                schemes: vec!["notes".into(), "x-notes".into()],
                hosts: vec!["notes.example.com".into(), "*.example.org".into()],
                documents: Vec::new(),
                shortcuts: Vec::new(),
            },
        };
        let filled = fill_manifest(&template, &notes, "notes", &[], &[]).unwrap();
        let filters = "\
            <intent-filter>
                <action android:name=\"android.intent.action.VIEW\" />
                <category android:name=\"android.intent.category.DEFAULT\" />
                <category android:name=\"android.intent.category.BROWSABLE\" />
                <data android:scheme=\"notes\" />
                <data android:scheme=\"x-notes\" />
            </intent-filter>
            <intent-filter android:autoVerify=\"true\">
                <action android:name=\"android.intent.action.VIEW\" />
                <category android:name=\"android.intent.category.DEFAULT\" />
                <category android:name=\"android.intent.category.BROWSABLE\" />
                <data android:scheme=\"https\" />
                <data android:host=\"notes.example.com\" />
                <data android:host=\"*.example.org\" />
            </intent-filter>";
        assert!(filled.contains(filters), "{filled}");
        assert!(!dev.contains("android.intent.action.VIEW"));
        for expected in [
            "package=\"com.example.notes\"",
            "android:versionCode=\"42\"",
            "android:versionName=\"2.1.0\"",
            "android:minSdkVersion=\"28\"",
            "android:label=\"Notes &amp; &quot;More&quot;\"",
            "android:icon=\"@mipmap/ic_launcher\"",
            "android:screenOrientation=\"sensorPortrait\"",
            "android.permission.CAMERA",
            "android.permission.ACCESS_FINE_LOCATION",
        ] {
            assert!(filled.contains(expected), "{expected} in {filled}");
        }
        assert!(!filled.contains("POST_NOTIFICATIONS"));
    }

    #[test]
    fn fragments_join_the_shell_template() {
        let template = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/platform/android/AndroidManifest.xml"
        ))
        .unwrap();
        let push = Fragment {
            package: "viso-push".into(),
            path: PathBuf::from("/p/viso-push/android/manifest.xml"),
            text: "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\
                   <uses-permission android:name=\"android.permission.POST_NOTIFICATIONS\" />\n\
                   <uses-permission android:name=\"com.google.android.c2dm.permission.RECEIVE\" />\n\
                   <application><receiver android:name=\"dev.viso.push.VisoPushReceiver\" \
                   android:exported=\"true\" /></application>\n</manifest>\n"
                .into(),
        };
        let filled = fill_manifest(
            &template,
            &Manifest::dev("a", Flavor::Dev),
            "a",
            std::slice::from_ref(&push),
            &[],
        )
        .unwrap();
        assert_eq!(filled.matches("POST_NOTIFICATIONS").count(), 1);
        assert!(filled.contains(
            "<uses-permission android:name=\"android.permission.POST_NOTIFICATIONS\" />\n    \
             <uses-permission android:name=\"com.google.android.c2dm.permission.RECEIVE\" />"
        ));
        assert!(filled.contains(
            "android:grantUriPermissions=\"true\" />\n        \
             <receiver android:name=\"dev.viso.push.VisoPushReceiver\" android:exported=\"true\" />\n    \
             </application>"
        ), "{filled}");
        assert!(Shell::check(&template, &[push]).is_ok());
        let clash = Fragment {
            package: "viso-clip".into(),
            path: PathBuf::from("/p/viso-clip/android/manifest.xml"),
            text: "<manifest><application><provider android:name=\"dev.viso.VisoClipProvider\" \
                   android:authorities=\"{package}.clip\" /></application></manifest>"
                .into(),
        };
        let problem = Shell::check(&template, &[clash]).unwrap_err();
        assert_eq!(problem.kind, crate::fragment::Kind::Conflict);
        assert!(
            problem
                .message
                .contains("`dev.viso.VisoClipProvider` other than the Android shell")
        );
    }

    #[test]
    fn the_bundle_config_names_its_bundletool() {
        let config = bundle_config();
        assert_eq!(config[0], 0x0a);
        assert_eq!(usize::from(config[1]), config.len() - 2);
        assert_eq!(&config[4..], BUNDLETOOL_VERSION.as_bytes());
        assert_eq!(Abi::parse("armeabi-v7a"), Some(Abi::Armv7));
        assert_eq!(Abi::parse("mips"), None);
    }

    #[test]
    fn the_cargo_environment_names_the_ndk_tools() {
        let sdk = Sdk {
            origin: SdkOrigin::Default,
            root: PathBuf::from("/sdk"),
            ndk_bin: PathBuf::from("/ndk/bin"),
            build_tools: PathBuf::from("/sdk/build-tools/36.0.0"),
            platform_jar: PathBuf::from("/sdk/platforms/android-36/android.jar"),
            adb: PathBuf::from("/sdk/platform-tools/adb"),
            emulator: PathBuf::from("/sdk/emulator/emulator"),
        };
        let env = sdk.cargo_env(Abi::Arm64);
        assert_eq!(
            env[0],
            (
                "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER".to_string(),
                wrapper(
                    Path::new("/ndk/bin"),
                    "aarch64-linux-android26-clang",
                    "cmd"
                )
            )
        );
        assert_eq!(
            env[2],
            (
                "AR_aarch64_linux_android".to_string(),
                executable(Path::new("/ndk/bin"), "llvm-ar")
            )
        );
        assert_eq!(
            env[3..],
            [
                ("ANDROID_HOME".to_string(), PathBuf::from("/sdk")),
                ("ANDROID_PLATFORM".to_string(), PathBuf::from("android-36")),
                (
                    "ANDROID_BUILD_TOOLS_VERSION".to_string(),
                    PathBuf::from("36.0.0")
                ),
            ]
        );
        assert_eq!(
            sdk.cargo_env(Abi::Armv7)[1].1,
            wrapper(
                Path::new("/ndk/bin"),
                "armv7a-linux-androideabi26-clang",
                "cmd"
            )
        );
        assert_eq!(
            sdk.cargo_env(Abi::X86_64)[1],
            (
                "CC_x86_64_linux_android".to_string(),
                wrapper(Path::new("/ndk/bin"), "x86_64-linux-android26-clang", "cmd")
            )
        );
    }

    #[test]
    fn user_home_falls_back_to_userprofile() {
        use std::ffi::OsString;

        assert_eq!(
            home_from(
                Some(OsString::from("/home/alice")),
                Some(OsString::from("C:\\Users\\alice"))
            ),
            Some(PathBuf::from("/home/alice"))
        );
        assert_eq!(
            home_from(None, Some(OsString::from("C:\\Users\\alice"))),
            Some(PathBuf::from("C:\\Users\\alice"))
        );
        assert_eq!(
            home_from(
                Some(OsString::new()),
                Some(OsString::from("C:\\Users\\alice"))
            ),
            Some(PathBuf::from("C:\\Users\\alice"))
        );
        assert_eq!(home_from(None, None), None);
    }

    #[test]
    fn host_tool_paths_add_windows_extensions() {
        let dir = Path::new("/sdk/build-tools/36.0.0");
        if cfg!(windows) {
            assert_eq!(executable(dir, "adb"), dir.join("adb.exe"));
            assert_eq!(wrapper(dir, "d8", "bat"), dir.join("d8.bat"));
            assert_eq!(
                wrapper(dir, "aarch64-linux-android26-clang", "cmd"),
                dir.join("aarch64-linux-android26-clang.cmd")
            );
        } else {
            assert_eq!(executable(dir, "adb"), dir.join("adb"));
            assert_eq!(wrapper(dir, "d8", "bat"), dir.join("d8"));
            assert_eq!(
                wrapper(dir, "aarch64-linux-android26-clang", "cmd"),
                dir.join("aarch64-linux-android26-clang")
            );
        }
    }
}
