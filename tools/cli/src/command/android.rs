//! `viso android list|use|remove|doctor|adb`: the Android development
//! environment.
//!
//! `list` reads the Android repository for the API levels that can be
//! installed (the ones Viso is tested with among them), and shows what each
//! installs, what of it is here and which level this machine uses by
//! default; `use` installs one (after its licenses are accepted) and makes it
//! the default, downloading nothing that is installed already; `remove`
//! deletes a level's platform and system images, keeping what every level
//! shares; `doctor` is `viso doctor android`; `adb` runs the SDK's `adb`, on
//! a profile's running emulator when one is named, with its arguments as
//! they are.

use std::cell::OnceCell;
use std::io::Write as _;
use std::process::Command;
use std::time::Duration;

use viso_ende::JsonWriter;
use viso_package::android::{Abi, SdkOrigin};
use viso_project::{DeviceStore, Platform};

use crate::args::{
    AdbArgs, AndroidRemoveArgs, AndroidUseArgs, BuildTarget, DoctorArgs, PlatformDoctorArgs,
};
use crate::context::Context;
use crate::device::emulator;
use crate::error::{
    ANDROID_ADB_FAILED, ANDROID_API_IN_USE, ANDROID_API_NOT_INSTALLED, ANDROID_API_UNSUPPORTED,
    DEVICE_UNKNOWN, ENV_ANDROID_LICENSE, ENV_ANDROID_SDK, ENV_DEVICE, ENV_DOWNLOAD,
    ENV_DOWNLOAD_INTEGRITY, ENV_INSTALL, ENV_OFFLINE, INTERRUPTED, SUCCESS,
};
use crate::output::{Output, human::size};
use crate::process::Launch;
use crate::toolchain::android::catalog::{self, Catalog, Level, Source};
use crate::toolchain::android::components::{Component, Host, License};
use crate::toolchain::android::mirror;
use crate::toolchain::android::{self as toolchain, Home, InstallError, installed};
use crate::toolchain::download::{self, Curl, Failure};

/// Runs `adb` with no input, each line it writes a `log` event from the
/// device — its errors at `warn` — until it exits; a failure carries its
/// status. The first interrupt ends it.
fn relay_adb(mut command: Command, out: &mut Output) -> u8 {
    use std::io::{BufRead as _, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;

    let mut child = match command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .launch()
    {
        Ok(child) => child,
        Err(error) => {
            return out.failure(ENV_ANDROID_SDK, &format!("cannot run `adb`: {error}"), &[]);
        }
    };
    crate::interrupt::catch();
    let (tx, rx) = mpsc::channel::<(&'static str, String)>();
    let streams: [(Option<Box<dyn std::io::Read + Send>>, &'static str); 2] = [
        (
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            "info",
        ),
        (
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            "warn",
        ),
    ];
    let readers: Vec<_> = streams
        .into_iter()
        .filter_map(|(stream, level)| Some((stream?, level)))
        .map(|(stream, level)| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if tx.send((level, line)).is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    drop(tx);
    let mut interrupted = false;
    loop {
        if !interrupted && crate::interrupt::count() > 0 {
            interrupted = true;
            let _ = child.kill();
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok((level, line)) => out.log(level, "device", &line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    for reader in readers {
        let _ = reader.join();
    }
    let status = child.wait();
    if interrupted {
        return INTERRUPTED;
    }
    match status {
        Ok(status) if status.success() => SUCCESS,
        Ok(status) => out.failure(
            ANDROID_ADB_FAILED,
            &match status.code() {
                Some(code) => format!("`adb` exited with status {code}"),
                None => "`adb` was ended by a signal".to_owned(),
            },
            &[],
        ),
        Err(error) => out.failure(
            ENV_ANDROID_SDK,
            &format!("cannot wait for `adb`: {error}"),
            &[],
        ),
    }
}

/// How a level stands on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Installed,
    Partial,
    Available,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Installed => "installed",
            Status::Partial => "partial",
            Status::Available => "available",
        }
    }
}

fn status(home: &Home, level: &Level) -> Status {
    let components = level.components();
    let have = components
        .iter()
        .filter(|c| installed(&home.sdk(), c))
        .count();
    match have {
        n if n == components.len() => Status::Installed,
        0 => Status::Available,
        _ => Status::Partial,
    }
}

/// What installing `level` still downloads on `host`.
fn to_download(home: &Home, level: &Level, host: Host) -> u64 {
    level
        .components()
        .into_iter()
        .filter(|c| !installed(&home.sdk(), c))
        .filter_map(|c| c.archive(host))
        .map(|a| a.size)
        .sum()
}

fn no_home(out: &mut Output) -> u8 {
    out.failure(
        ENV_DEVICE,
        "no home directory for `~/.viso` (set `VISO_HOME`)",
        &[],
    )
}

/// How long manifests `viso android use` reads are trusted before it reads
/// the repository again.
const USE_FRESH: Duration = Duration::from_secs(24 * 60 * 60);

/// The catalog, read from the repository unless `--offline`, a failed read
/// reported as a warning.
fn load_catalog(ctx: &Context<'_>, out: &mut Output, home: &Home, fresh: Duration) -> Catalog {
    if !ctx.global.offline {
        out.advance("catalog", "reading the Android repository");
    }
    let catalog = catalog::load(home, Abi::host(), &Curl, ctx.global.offline, fresh);
    out.settle();
    if let Some(why) = &catalog.failure {
        let fallback = match catalog.source {
            Source::Cached(age) => format!("using the catalog read {} ago", ago(age)),
            _ => "listing the levels Viso is tested with alone".to_owned(),
        };
        out.warning(
            ENV_DOWNLOAD,
            &format!("cannot read the Android repository ({why}); {fallback}"),
            &[],
        );
    }
    catalog
}

/// `5 min`, `3 h`, `2 days`.
fn ago(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => "under a minute".to_owned(),
        1..60 => format!("{minutes} min"),
        60..2880 => format!("{} h", minutes / 60),
        _ => format!("{} days", minutes / 1440),
    }
}

pub fn list(ctx: &Context<'_>, out: &mut Output) -> u8 {
    let Some(home) = Home::current() else {
        return no_home(out);
    };
    let abi = Abi::host();
    let host = Host::current();
    let default = home.default_api();
    let sdk = toolchain::sdk().ok();
    let images = sdk
        .as_ref()
        .map(|sdk| emulator::system_images(sdk, abi))
        .unwrap_or_default();
    let catalog = load_catalog(ctx, out, &home, Duration::ZERO);
    let rows: Vec<(&Level, Status, Option<u64>)> = catalog
        .levels
        .iter()
        .map(|level| {
            (
                level,
                status(&home, level),
                host.map(|host| to_download(&home, level, host)),
            )
        })
        .collect();
    out.result(
        |w| {
            w.begin_object();
            w.name("sdk");
            match &sdk {
                Some(sdk) => {
                    w.begin_object();
                    w.name("root");
                    w.string(&sdk.root.display().to_string());
                    w.name("origin");
                    w.string(origin_name(sdk.origin));
                    w.end_object();
                }
                None => w.null(),
            }
            w.name("default");
            match &default {
                Some(level) => w.string(level),
                None => w.null(),
            }
            w.name("abi");
            w.string(abi.as_str());
            w.name("catalog");
            w.begin_object();
            w.name("source");
            w.string(match catalog.source {
                Source::Fetched => "fetched",
                Source::Cached(_) => "cached",
                Source::Tested => "tested",
            });
            w.name("age_s");
            match catalog.source {
                Source::Fetched => w.uint(0),
                Source::Cached(age) => w.uint(age.as_secs()),
                Source::Tested => w.null(),
            }
            w.name("repository");
            match &catalog.repository {
                Some(base) => w.string(base),
                None => w.null(),
            }
            w.name("failure");
            match &catalog.failure {
                Some(why) => w.string(why),
                None => w.null(),
            }
            w.end_object();
            w.name("apis");
            w.begin_array();
            for (level, status, download) in &rows {
                w.begin_object();
                w.name("api");
                w.string(&level.api);
                w.name("android");
                match &level.android {
                    Some(android) => w.string(android),
                    None => w.null(),
                }
                w.name("eol");
                match &level.eol {
                    Some(eol) => w.string(eol),
                    None => w.null(),
                }
                w.name("tested");
                w.bool(level.tested);
                w.name("status");
                w.string(status.as_str());
                w.name("system_image");
                w.string(&level.image_name(abi));
                w.name("default");
                w.bool(default.as_deref() == Some(level.api.as_str()));
                w.name("download_bytes");
                match download {
                    Some(bytes) => w.uint(*bytes),
                    None => w.null(),
                }
                w.name("components");
                w.begin_array();
                for component in level.components() {
                    write_component(w, &home, component, host);
                }
                w.end_array();
                w.end_object();
            }
            w.end_array();
            w.name("images");
            w.begin_array();
            for image in &images {
                w.begin_object();
                w.name("api");
                w.string(&image.api);
                w.name("system_image");
                w.string(&format!("{}/{}", image.tag, abi.as_str()));
                w.end_object();
            }
            w.end_array();
            w.end_object();
        },
        || {
            let mut text = format!(
                "{:<6} {:<8} {:<11} {:<10} {:<29} {:<11} NOTES\n",
                "API", "ANDROID", "STATUS", "DOWNLOAD", "SYSTEM IMAGE", "EOL"
            );
            for (level, status, download) in &rows {
                let mut notes = Vec::new();
                if default.as_deref() == Some(level.api.as_str()) {
                    notes.push("default");
                }
                if level.tested {
                    notes.push("tested");
                }
                let download = match download {
                    Some(0) | None => "-".to_owned(),
                    Some(bytes) => size(*bytes),
                };
                let line = format!(
                    "{:<6} {:<8} {:<11} {:<10} {:<29} {:<11} {}",
                    level.api,
                    level.android.as_deref().unwrap_or("-"),
                    status.as_str(),
                    download,
                    level.image_name(abi),
                    level.eol.as_deref().unwrap_or("-"),
                    notes.join(", "),
                );
                text.push_str(line.trim_end());
                text.push('\n');
            }
            let from = catalog
                .repository
                .as_deref()
                .map_or_else(String::new, |base| format!(" ({})", mirror::host(base)));
            text.push_str(&match catalog.source {
                Source::Fetched => format!(
                    "\nfrom the Android repository{from}, read now; `tested` levels are the sets Viso is tested with\n"
                ),
                Source::Cached(age) => format!(
                    "\nfrom the Android repository{from}, read {} ago; `tested` levels are the sets Viso is tested with\n",
                    ago(age)
                ),
                Source::Tested => {
                    "\nthe levels Viso is tested with alone: the Android repository was not read\n"
                        .to_owned()
                }
            });
            let Some(sdk) = &sdk else {
                return text;
            };
            text.push_str(&format!(
                "SDK {} ({})\n",
                sdk.root.display(),
                sdk.origin.describe()
            ));
            if sdk.origin == SdkOrigin::Viso {
                return text;
            }
            // Another SDK is in use: the levels above are Viso's own, so name
            // the images new emulator profiles can actually be made on.
            if images.is_empty() {
                text.push_str("no system image is installed in it\n");
            } else {
                text.push_str("API     SYSTEM IMAGE\n");
                for image in &images {
                    text.push_str(&format!(
                        "{:<7} {}/{}\n",
                        image.api,
                        image.tag,
                        abi.as_str()
                    ));
                }
            }
            let switch = match sdk.origin {
                SdkOrigin::Variable(name) => format!("unset `{name}` to use Viso's"),
                _ => "`viso android use <API>` switches to Viso's".to_owned(),
            };
            text.push_str(&format!(
                "\nnote: the levels above are those `viso android use` installs into {}; \
                 builds and new emulator profiles use the SDK above ({switch})\n",
                home.sdk().display()
            ));
            text
        },
    );
    SUCCESS
}

fn origin_name(origin: SdkOrigin) -> &'static str {
    match origin {
        SdkOrigin::Variable(name) => name,
        SdkOrigin::Viso => "viso",
        SdkOrigin::Default => "default",
    }
}

fn write_component(w: &mut JsonWriter, home: &Home, component: &Component, host: Option<Host>) {
    w.begin_object();
    w.name("path");
    w.string(&component.path);
    w.name("revision");
    w.string(&component.revision);
    w.name("title");
    w.string(component.title);
    w.name("installed");
    w.bool(installed(&home.sdk(), component));
    w.name("download_bytes");
    match host.and_then(|host| component.archive(host)) {
        Some(archive) => w.uint(archive.size),
        None => w.null(),
    }
    w.end_object();
}

pub fn use_level(ctx: &Context<'_>, args: &AndroidUseArgs, out: &mut Output) -> u8 {
    let Some(home) = Home::current() else {
        return no_home(out);
    };
    let Some(host) = Host::current() else {
        return out.failure(
            ENV_ANDROID_SDK,
            &format!(
                "the Android SDK publishes no tools for this host ({} on {})",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            &[],
        );
    };
    let abi = Abi::host();
    // A tested level needs no catalog; any other is looked up in one.
    let tested = Catalog::tested(abi);
    let catalog = match tested.find(&args.api) {
        Some(_) => tested,
        None => load_catalog(ctx, out, &home, USE_FRESH),
    };
    let Some(level) = catalog.find(&args.api) else {
        let levels: Vec<&str> = catalog.levels.iter().map(|l| l.api.as_str()).collect();
        return out.failure_next(
            ANDROID_API_UNSUPPORTED,
            &format!(
                "Android API `{}` is not one Viso can install; it can install {}",
                args.api,
                levels.join(", ")
            ),
            &[],
            &["viso android list".to_owned()],
        );
    };
    let missing: Vec<&Component> = level
        .components()
        .into_iter()
        .filter(|c| !installed(&home.sdk(), c))
        .collect();
    let mut fresh = Vec::new();
    if !missing.is_empty() {
        if ctx.global.offline {
            let paths: Vec<&str> = missing.iter().map(|c| &*c.path).collect();
            return out.failure(
                ENV_OFFLINE,
                &format!(
                    "{} needs {} downloaded: {}",
                    level.title(),
                    if missing.len() == 1 {
                        "one component"
                    } else {
                        "components"
                    },
                    paths.join(", ")
                ),
                &[],
            );
        }
        let mut licenses: Vec<License> = Vec::new();
        for component in &missing {
            if !home.accepted(&component.license) && !licenses.contains(&component.license) {
                licenses.push(component.license);
            }
        }
        // The repositories to read, in order: asked once, and only when
        // something is read.
        let bases = OnceCell::new();
        let bases = || *bases.get_or_init(|| mirror::bases(&Curl));
        if let Err(code) = consent(out, &home, &licenses, args.accept_licenses, &bases) {
            return code;
        }
        // From here on the first Ctrl-C stops the download or unpack at
        // hand: what arrived is kept to resume, a half-unpacked component
        // removed.
        crate::interrupt::catch();
        out.step(
            "download",
            &format!(
                "installing {}: {} to download",
                level.title(),
                size(to_download(&home, level, host))
            ),
        );
        for component in &missing {
            if let Err(code) = install_one(out, &home, component, host, &bases()) {
                return code;
            }
            fresh.push(&*component.path);
        }
    }
    if let Err(error) = home.set_default_api(&level.api) {
        return out.failure(
            ENV_INSTALL,
            &format!("cannot record the default level: {error}"),
            &[],
        );
    }
    let sdk = toolchain::sdk().ok();
    let active = sdk
        .as_ref()
        .is_some_and(|sdk| sdk.origin == SdkOrigin::Viso);
    let shadowed = sdk.as_ref().and_then(|sdk| match sdk.origin {
        SdkOrigin::Variable(name) => Some((name, sdk.root.display().to_string())),
        _ => None,
    });
    out.result(
        |w| {
            w.begin_object();
            w.name("api");
            w.string(&level.api);
            w.name("android");
            match &level.android {
                Some(android) => w.string(android),
                None => w.null(),
            }
            w.name("tested");
            w.bool(level.tested);
            w.name("installed");
            w.begin_array();
            for path in &fresh {
                w.string(path);
            }
            w.end_array();
            w.name("default");
            w.bool(true);
            w.name("sdk");
            w.string(&home.sdk().display().to_string());
            w.name("active");
            w.bool(active);
            w.end_object();
        },
        || {
            let mut text = if fresh.is_empty() {
                format!(
                    "{} is installed; it is the default now\n",
                    level.title()
                )
            } else {
                format!(
                    "installed {}: {}; it is the default now\n",
                    level.title(),
                    fresh.join(", ")
                )
            };
            if !level.tested {
                text.push_str(
                    "note: Viso is not tested with this level; the levels it is tested with are marked `tested` in `viso android list`\n",
                );
            }
            if let Some((name, root)) = &shadowed {
                text.push_str(&format!(
                    "note: `{name}` is set, so builds use the SDK at {root}; unset it to use this one\n"
                ));
            }
            text
        },
    );
    SUCCESS
}

pub fn remove(_: &Context<'_>, args: &AndroidRemoveArgs, out: &mut Output) -> u8 {
    let Some(home) = Home::current() else {
        return no_home(out);
    };
    let Some(level) = toolchain::installed_level(&home, &args.api) else {
        return out.failure_next(
            ANDROID_API_NOT_INSTALLED,
            &format!(
                "Android API `{}` is not installed in {}",
                args.api,
                home.sdk().display()
            ),
            &[],
            &["viso android list".to_owned()],
        );
    };
    // The profiles whose virtual device boots this level's image.
    let users: Vec<String> = DeviceStore::home()
        .map(|store| store.list(Platform::Android))
        .unwrap_or_default()
        .into_iter()
        .filter(|profile| profile.system == level.api)
        .map(|profile| profile.id)
        .collect();
    if !users.is_empty() && !args.force {
        return out.failure_next(
            ANDROID_API_IN_USE,
            &format!(
                "emulator profile{} {} run{} API {}",
                if users.len() == 1 { "" } else { "s" },
                users.join(", "),
                if users.len() == 1 { "s" } else { "" },
                level.api
            ),
            &["pass `--force` to remove it anyway; those profiles will not start".to_owned()],
            &users
                .iter()
                .map(|id| format!("viso android emulator delete {id}"))
                .collect::<Vec<_>>(),
        );
    }
    if let Err(error) = toolchain::remove_level(&home, &level) {
        return out.failure(
            ENV_INSTALL,
            &format!("cannot remove API {}: {error}", level.api),
            &[],
        );
    }
    // A removed default gives way to the newest level left.
    let was_default = home.default_api().as_deref() == Some(level.api.as_str());
    let default = if was_default {
        let next = toolchain::newest_installed(&home);
        let recorded = match &next {
            Some(next) => home.set_default_api(next),
            None => home.clear_default_api(),
        };
        if let Err(error) = recorded {
            return out.failure(
                ENV_INSTALL,
                &format!("cannot record the default level: {error}"),
                &[],
            );
        }
        next
    } else {
        home.default_api()
    };
    out.result(
        |w| {
            w.begin_object();
            w.name("api");
            w.string(&level.api);
            w.name("removed");
            w.begin_array();
            for (path, _, _) in &level.components {
                w.string(path);
            }
            w.end_array();
            w.name("freed_bytes");
            w.uint(level.bytes());
            w.name("default");
            match &default {
                Some(api) => w.string(api),
                None => w.null(),
            }
            w.name("profiles");
            w.begin_array();
            for id in &users {
                w.string(id);
            }
            w.end_array();
            w.end_object();
        },
        || {
            let paths: Vec<&str> = level.components.iter().map(|(p, _, _)| p.as_str()).collect();
            let mut text = format!(
                "removed API {}: {} ({} freed)\n",
                level.api,
                paths.join(", "),
                size(level.bytes())
            );
            if was_default {
                text.push_str(&match &default {
                    Some(api) => format!("the default is API {api} now\n"),
                    None => "no level is the default now; `viso android use <API>` chooses one\n"
                        .to_owned(),
                });
            }
            if !users.is_empty() {
                text.push_str(&format!(
                    "note: {} will not start until the level is installed again (`viso android use {}`)\n",
                    users.join(", "),
                    level.api
                ));
            }
            text
        },
    );
    SUCCESS
}

/// Has each of `licenses` accepted: by `--accept-licenses`, or by the user
/// at a terminal after reading it. Nothing is downloaded without.
fn consent(
    out: &mut Output,
    home: &Home,
    licenses: &[License],
    accept: bool,
    bases: &dyn Fn() -> [&'static str; 2],
) -> Result<(), u8> {
    for license in licenses {
        if !accept && !crate::device::can_ask(out) {
            return Err(out.failure_next(
                ENV_ANDROID_LICENSE,
                &format!(
                    "the license `{}` is not accepted on this machine",
                    license.id
                ),
                &[
                    "run at a terminal to read and accept it, or pass `--accept-licenses`"
                        .to_owned(),
                ],
                &[],
            ));
        }
        let text = bases().iter().find_map(|base| {
            download::text(&format!("{base}{}", license.manifest), &Curl)
                .ok()
                .and_then(|xml| toolchain::license_text(&xml, license))
        });
        let Some(text) = text else {
            let hosts: Vec<&str> = bases().iter().map(|base| mirror::host(base)).collect();
            return Err(out.failure(
                ENV_DOWNLOAD,
                &format!(
                    "cannot read the license `{}` from {} on {}",
                    license.id,
                    license.manifest,
                    hosts.join(" or ")
                ),
                &[],
            ));
        };
        if !accept {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "\n{}\n", text.trim());
            let _ = write!(stderr, "Accept the license `{}`? [y/N]: ", license.id);
            let _ = stderr.flush();
            drop(stderr);
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                return Err(out.failure(
                    ENV_ANDROID_LICENSE,
                    &format!(
                        "the license `{}` was declined; nothing was installed",
                        license.id
                    ),
                    &[],
                ));
            }
        }
        if let Err(error) = home.accept(license, &text) {
            return Err(out.failure(
                ENV_INSTALL,
                &format!("cannot record the license `{}`: {error}", license.id),
                &[],
            ));
        }
    }
    Ok(())
}

/// Downloads and installs `component`, its progress on a live line at a
/// terminal and as `progress` events at most once a second.
fn install_one(
    out: &mut Output,
    home: &Home,
    component: &Component,
    host: Host,
    bases: &[&str],
) -> Result<(), u8> {
    let Some(archive) = component.archive(host) else {
        return Err(out.failure(
            ENV_ANDROID_SDK,
            &format!("`{}` has no archive for this host", component.path),
            &[],
        ));
    };
    let name = format!("{} {}", component.title, component.revision);
    if !out.live() {
        out.step(
            "download",
            &format!("downloading {name} ({})", size(archive.size)),
        );
    }
    let mut progress = |got: u64| {
        let percent = got.saturating_mul(100) / archive.size.max(1);
        out.advance(
            "download",
            &format!(
                "downloading {name}: {percent}% ({} of {})",
                size(got),
                size(archive.size)
            ),
        );
    };
    let result = toolchain::install(home, component, host, bases, &Curl, &mut progress);
    out.settle();
    match result {
        Ok(()) => {
            out.step("install", &format!("installed {name} ({})", component.path));
            Ok(())
        }
        Err(InstallError::Download(Failure::Interrupted) | InstallError::Interrupted) => {
            Err(INTERRUPTED)
        }
        Err(InstallError::Download(Failure::Transfer(why))) => Err(out.failure(
            ENV_DOWNLOAD,
            &format!("cannot download {name}: {why}"),
            &["what arrived is kept; running the command again resumes it".to_owned()],
        )),
        Err(InstallError::Download(Failure::Offline(why))) => {
            Err(out.failure(ENV_OFFLINE, &why, &[]))
        }
        Err(InstallError::Download(Failure::Integrity(why))) => Err(out.failure(
            ENV_DOWNLOAD_INTEGRITY,
            &format!("the download of {name} is not the pinned archive: {why}"),
            &[],
        )),
        Err(InstallError::Unpack(why)) => {
            Err(out.failure(ENV_INSTALL, &format!("cannot install {name}: {why}"), &[]))
        }
        Err(InstallError::Host) => Err(out.failure(
            ENV_ANDROID_SDK,
            &format!("`{}` has no archive for this host", component.path),
            &[],
        )),
    }
}

pub fn doctor(ctx: &Context<'_>, args: &PlatformDoctorArgs, out: &mut Output) -> u8 {
    super::doctor::run(
        ctx,
        &DoctorArgs {
            target: Some(BuildTarget::Android),
            fix: args.fix,
        },
        out,
    )
}

pub fn adb(ctx: &Context<'_>, args: &AdbArgs, out: &mut Output) -> u8 {
    let sdk = match toolchain::sdk() {
        Ok(sdk) => sdk,
        Err(why) => return toolchain::no_sdk(out, &why),
    };
    if !sdk.adb.is_file() {
        return toolchain::no_sdk(
            out,
            &format!("the SDK at {} has no `adb`", sdk.root.display()),
        );
    }
    let mut command = Command::new(&sdk.adb);
    if let Some(id) = &args.device {
        let Some(profile) = DeviceStore::home().and_then(|store| store.get(Platform::Android, id))
        else {
            return out.failure_next(
                DEVICE_UNKNOWN,
                &format!("no Android emulator profile `{id}`"),
                &[],
                &["viso android emulator list".to_owned()],
            );
        };
        let Some(serial) = emulator::serial(&sdk, &profile.device) else {
            return out.failure_next(
                ENV_DEVICE,
                &format!("the emulator of `{id}` is not running"),
                &[],
                &[format!("viso android emulator start {id}")],
            );
        };
        command.args(["-s", &serial]);
    }
    command.args(&args.args);
    if ctx.global.json {
        return relay_adb(command, out);
    }
    let error = super::lsp::replace(command);
    out.failure(
        ENV_ANDROID_SDK,
        &format!("cannot run `{}`: {error}", sdk.adb.display()),
        &[],
    )
}
