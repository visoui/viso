//! `viso android list|use|doctor|adb` without a network: what a fresh
//! machine and a cached catalog list, the levels and options `use` refuses
//! before it downloads anything, and `adb`'s own refusals. The real
//! download is a unit test of the toolchain, ignored by default.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn home(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("android-{label}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn viso(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_viso"))
        .args(args)
        .current_dir(home)
        .env("VISO_HOME", home)
        .env("HOME", home)
        .env_remove("ANDROID_HOME")
        .env_remove("ANDROID_SDK_ROOT")
        .env_remove("ANDROID_NDK_HOME")
        .env_remove("CI")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A catalog as `viso android list` caches it: API 37.0 beside the tested
/// levels, with Android 17's release.
fn seed_catalog(home: &Path) {
    let dir = home.join("android/catalog");
    fs::create_dir_all(&dir).unwrap();
    let archive = |file: &str, size: u64| {
        format!(
            "<archives><archive><complete><size>{size}</size>\
             <checksum type=\"sha1\">{}</checksum><url>{file}</url></complete></archive></archives>",
            "a".repeat(40)
        )
    };
    let repository = format!(
        "<remotePackage path=\"platforms;android-37.0\"><revision><major>2</major></revision>\
         <uses-license ref=\"android-sdk-license\"/><channelRef ref=\"channel-0\"/>{}</remotePackage>",
        archive("platform-37.0_r02.zip", 67_281_901)
    );
    let images: String = ["arm64-v8a", "x86_64"]
        .iter()
        .map(|abi| {
            format!(
                "<remotePackage path=\"system-images;android-37.0;google_apis;{abi}\">\
                 <revision><major>8</major></revision>\
                 <uses-license ref=\"android-sdk-arm-dbt-license\"/><channelRef ref=\"channel-0\"/>\
                 {}</remotePackage>",
                archive(&format!("{abi}-37.0_r08.zip"), 2_104_098_168)
            )
        })
        .collect();
    fs::write(dir.join("repository2-4.xml"), repository).unwrap();
    fs::write(dir.join("sys-img2-4.xml"), images).unwrap();
    fs::write(
        dir.join("android.json"),
        r#"[{"cycle":"17","apiVersion":"37","eol":false},{"cycle":"16","apiVersion":"36","eol":false}]"#,
    )
    .unwrap();
}

#[test]
fn a_fresh_machine_offline_lists_the_tested_levels_available_and_none_default() {
    let home = home("list");
    let out = viso(&home, &["android", "list", "--offline"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let shown = text(&out.stdout);
    assert!(shown.starts_with("API    ANDROID  STATUS"), "{shown}");
    for level in ["36", "35", "34"] {
        assert!(
            shown
                .lines()
                .any(|l| l.starts_with(level) && l.contains("available") && l.ends_with("tested")),
            "{shown}"
        );
    }
    assert!(
        shown.contains("the Android repository was not read"),
        "{shown}"
    );
    let out = viso(&home, &["android", "list", "--offline", "--json"]);
    let json = text(&out.stdout);
    assert!(json.contains(r#""default":null"#), "{json}");
    assert!(json.contains(r#""source":"tested""#), "{json}");
    assert!(json.contains(r#""path":"ndk;28.2.13676358""#), "{json}");
    assert!(json.contains(r#""installed":false"#), "{json}");
}

#[test]
fn the_cached_catalog_lists_the_repositorys_levels_beside_the_tested_ones() {
    let home = home("list-catalog");
    seed_catalog(&home);
    let out = viso(&home, &["android", "list", "--offline"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let shown = text(&out.stdout);
    let first = shown.lines().nth(1).unwrap_or_default();
    assert!(
        first.starts_with("37.0   17       available") && !first.contains("tested"),
        "{shown}"
    );
    assert!(
        shown.contains("from the Android repository, read"),
        "{shown}"
    );
    let json = text(&viso(&home, &["android", "list", "--offline", "--json"]).stdout);
    assert!(json.contains(r#""source":"cached""#), "{json}");
    assert!(
        json.contains(r#""api":"37.0","android":"17","eol":null,"tested":false"#),
        "{json}"
    );

    // `use` takes a whole level for its `.0` release, from the catalog.
    let out = viso(&home, &["android", "use", "37", "--offline"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    assert!(
        err.contains("API 37.0 (Android 17) needs") && err.contains("platforms;android-37.0"),
        "{err}"
    );
    let out = viso(&home, &["android", "use", "31", "--offline"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("it can install 37.0, 36, 35, 34"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn another_sdk_in_use_lists_the_system_images_it_has() {
    let home = home("list-other-sdk");
    let sdk = home.join("other-sdk");
    for dir in [
        "ndk/28.0.0/toolchains/llvm/prebuilt/host/bin",
        "build-tools/36.0.0",
        "platforms/android-37.0",
        "system-images/android-37.0/google_apis_playstore_ps16k/arm64-v8a",
        "system-images/android-37.0/google_apis_playstore_ps16k/x86_64",
        "system-images/android-35/google_apis/arm64-v8a",
        "system-images/android-35/google_apis/x86_64",
    ] {
        fs::create_dir_all(sdk.join(dir)).unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_viso"))
            .args(args)
            .current_dir(&home)
            .env("VISO_HOME", &home)
            .env("HOME", &home)
            .env("ANDROID_HOME", &sdk)
            .env_remove("ANDROID_SDK_ROOT")
            .env_remove("ANDROID_NDK_HOME")
            .env_remove("CI")
            .output()
            .unwrap()
    };
    let out = run(&["android", "list", "--offline"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let shown = text(&out.stdout);
    assert!(shown.contains("(from `ANDROID_HOME`)"), "{shown}");
    let images: Vec<&str> = shown
        .lines()
        .skip_while(|l| !l.starts_with("API     SYSTEM IMAGE"))
        .skip(1)
        .take_while(|l| !l.is_empty())
        .collect();
    assert_eq!(images.len(), 2, "{shown}");
    assert!(
        images[0].starts_with("37.0    google_apis_playstore_ps16k/"),
        "{shown}"
    );
    assert!(images[1].starts_with("35      google_apis/"), "{shown}");
    assert!(
        shown.contains("unset `ANDROID_HOME` to use Viso's"),
        "{shown}"
    );

    let json = text(&run(&["android", "list", "--offline", "--json"]).stdout);
    assert!(
        json.contains(r#""images":[{"api":"37.0","system_image":"google_apis_playstore_ps16k/"#),
        "{json}"
    );
}

#[test]
fn use_refuses_an_unsupported_level_offline_and_without_consent() {
    let home = home("use");
    let out = viso(&home, &["android", "use", "21", "--offline"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    assert!(err.contains("ANDROID_API_UNSUPPORTED"), "{err}");
    assert!(err.contains("it can install 36, 35, 34"), "{err}");

    // `--offline` is the one global flag, wherever it is given.
    for args in [
        &["android", "use", "36", "--offline"][..],
        &["--offline", "android", "use", "36"],
    ] {
        let out = viso(&home, args);
        assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
        let err = text(&out.stderr);
        assert!(
            err.contains("ENV_OFFLINE") && err.contains("platform-tools"),
            "{err}"
        );
    }

    // No terminal and no `--accept-licenses`: nothing is downloaded.
    let out = viso(&home, &["android", "use", "36", "--json"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stdout));
    let json = text(&out.stdout);
    assert!(json.contains(r#""code":"ENV_ANDROID_LICENSE""#), "{json}");
    assert!(!home.join("android/downloads").exists());
    assert!(!home.join("android/config.toml").exists());
}

#[test]
fn remove_deletes_a_levels_own_components_and_keeps_its_profiles_safe() {
    let home = home("remove");
    let sdk = home.join("android/sdk");
    for (path, bytes) in [
        ("platforms/android-37.0/android.jar", 2048),
        (
            "system-images/android-37.0/google_apis/arm64-v8a/system.img",
            4096,
        ),
        ("platforms/android-36/android.jar", 16),
        ("emulator/emulator", 8),
    ] {
        fs::create_dir_all(sdk.join(path).parent().unwrap()).unwrap();
        fs::write(sdk.join(path), vec![0u8; bytes]).unwrap();
    }
    fs::write(home.join("android/config.toml"), "api = \"37.0\"\n").unwrap();
    fs::create_dir_all(home.join("android/emulators")).unwrap();
    fs::write(
        home.join("android/emulators/pixel37.toml"),
        "preset = \"phone\"\nsystem = \"37.0\"\ndevice = \"viso-pixel37\"\n",
    )
    .unwrap();

    let out = viso(&home, &["android", "rm", "35"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("ANDROID_API_NOT_INSTALLED"));

    // A profile runs it: kept, unless forced.
    let out = viso(&home, &["android", "rm", "37"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    assert!(
        err.contains("ANDROID_API_IN_USE") && err.contains("pixel37"),
        "{err}"
    );
    assert!(sdk.join("platforms/android-37.0").is_dir());

    let out = viso(&home, &["android", "rm", "37", "--force"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let shown = text(&out.stdout);
    assert!(
        shown.starts_with("removed API 37.0: platforms;android-37.0, system-images;android-37.0;google_apis;arm64-v8a (6.00 KiB freed)"),
        "{shown}"
    );
    assert!(shown.contains("the default is API 36 now"), "{shown}");
    assert!(shown.contains("pixel37 will not start"), "{shown}");
    assert!(!sdk.join("platforms/android-37.0").exists());
    assert!(!sdk.join("system-images").join("android-37.0").exists());
    assert!(sdk.join("emulator/emulator").is_file(), "shared ones stay");
    assert!(
        fs::read_to_string(home.join("android/config.toml"))
            .unwrap()
            .contains("api = 36")
    );

    let out = viso(&home, &["android", "rm", "36", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let json = text(&out.stdout);
    assert!(
        json.contains(
            r#""api":"36","removed":["platforms;android-36"],"freed_bytes":16,"default":null"#
        ),
        "{json}"
    );
}

#[test]
fn adb_needs_an_sdk_and_reports_it_as_events_under_json() {
    let home = home("adb");
    // Before the first argument for adb, `--json` is the CLI's.
    let out = viso(&home, &["android", "adb", "--json", "devices"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(text(&out.stdout).contains(r#""code":"ENV_ANDROID_SDK""#));

    let out = viso(&home, &["android", "adb", "devices"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    assert!(err.contains("ENV_ANDROID_SDK"), "{err}");
    assert!(err.contains("viso android use 36"), "{err}");
}

#[cfg(unix)]
#[test]
fn adb_runs_the_sdks_adb_with_its_arguments_on_a_profiles_emulator() {
    use std::os::unix::fs::PermissionsExt;
    let home = home("adb-run");
    let sdk = home.join("sdk");
    for dir in [
        "platform-tools",
        "ndk/1/toolchains/llvm/prebuilt/host/bin",
        "build-tools/36.0.0",
        "platforms/android-36",
    ] {
        fs::create_dir_all(sdk.join(dir)).unwrap();
    }
    let adb = sdk.join("platform-tools/adb");
    fs::write(
        &adb,
        "#!/bin/sh\nif [ \"$1\" = devices ]; then printf 'List of devices attached\\nemulator-5554\\tdevice\\n'; exit 0; fi\n\
         if [ \"$1 $2\" = \"-s emulator-5554\" ] && [ \"$3\" = emu ]; then echo viso_pixel; echo OK; exit 0; fi\n\
         echo \"adb $*\"; exit 4\n",
    )
    .unwrap();
    fs::set_permissions(&adb, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(home.join("android/emulators")).unwrap();
    fs::write(
        home.join("android/emulators/pixel.toml"),
        "preset = \"phone\"\nsystem = \"36\"\ndevice = \"viso_pixel\"\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_viso"))
            .args(args)
            .env("VISO_HOME", &home)
            .env("ANDROID_HOME", &sdk)
            // The fake SDK's NDK, not a runner's.
            .env_remove("ANDROID_NDK_HOME")
            .output()
            .unwrap()
    };
    let out = run(&["android", "adb", "--", "shell", "echo", "--flag"]);
    assert_eq!(
        out.status.code(),
        Some(4),
        "the exit is adb's: {}",
        text(&out.stderr)
    );
    assert_eq!(text(&out.stdout), "adb shell echo --flag\n");
    let out = run(&["android", "adb", "--device", "pixel", "logcat", "-d"]);
    assert_eq!(text(&out.stdout), "adb -s emulator-5554 logcat -d\n");
    let out = run(&["android", "adb", "--device", "nope", "devices"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
}
