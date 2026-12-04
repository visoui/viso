//! `viso update`: replaces this `viso`, and the `viso-lsp` beside it, with the
//! newest release the registry's index lists, by `cargo install` as Cargo
//! installed them. `--check` only says whether there is one.

use std::path::{Path, PathBuf};
use std::process::Command as Process;

use crate::args::SelfUpdateArgs;
use crate::build::cargo;
use crate::context::Context;
use crate::error::{
    ENV_CARGO, ENV_CURRENT_DIR, ENV_OFFLINE, RELEASE_INDEX, RELEASE_UNPUBLISHED, SUCCESS,
    UPDATE_INSTALL, UPDATE_RUST, UPDATE_SOURCE,
};
use crate::output::Output;
use crate::process::{self, QUICK};
use crate::release::{self, Fetch, Index, Installed, Release, Version};
use crate::toolchain::download::Curl;
use crate::update_check::{self, CLI_CRATE};

/// The language server's crate and binary.
const LSP: &str = "viso-lsp";

pub fn run(ctx: &Context<'_>, args: &SelfUpdateArgs, out: &mut Output) -> u8 {
    let cwd = match ctx.cwd(out) {
        Ok(cwd) => cwd,
        Err(code) => return code,
    };
    let index = Index::locate(&cwd);
    let releases = match releases(&index, CLI_CRATE, out) {
        Ok(releases) => releases,
        Err(code) => return code,
    };
    let current = update_check::current();
    let rustc = rustc();
    let offer = release::offer(&releases, &current, rustc.as_ref());
    let Some(newest) = offer.newest else {
        return out.failure(
            RELEASE_UNPUBLISHED,
            &format!("`{}` lists no release of {CLI_CRATE}", index.describe()),
            &[],
        );
    };
    update_check::found(&newest.version);
    let Some(target) = offer.buildable.filter(|r| r.version > current) else {
        if newest.version <= current {
            report(out, &current, &newest.version, &index, false);
            return SUCCESS;
        }
        let needs = needs(&newest);
        return out.failure(
            UPDATE_RUST,
            &format!(
                "viso {} needs Rust {needs}, and this machine has {}",
                newest.version,
                said(rustc.as_ref())
            ),
            &[],
        );
    };
    if target.version != newest.version {
        out.warning(
            UPDATE_RUST,
            &format!(
                "viso {} needs Rust {}; this machine's {} builds {} at newest",
                newest.version,
                needs(&newest),
                said(rustc.as_ref()),
                target.version
            ),
            &["run `rustup update`, then `viso update` again, for the newest".to_owned()],
        );
    }
    if args.check {
        report(out, &current, &target.version, &index, true);
        return SUCCESS;
    }

    let Some(home) = release::cargo_home() else {
        return out.failure(
            UPDATE_SOURCE,
            "Cargo's home is not known: neither `CARGO_HOME` nor a home directory is set",
            &[],
        );
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return out.failure(
                ENV_CURRENT_DIR,
                &format!("cannot tell where this viso is: {error}"),
                &[],
            );
        }
    };
    let version = target.version.to_string();
    match release::installed(&home, CLI_CRATE, "viso", &exe) {
        Installed::Registry(_) => {}
        Installed::Path(checkout) => {
            return out.failure_next(
                UPDATE_SOURCE,
                &format!(
                    "this viso was installed from the checkout `{}`; update the checkout and install it again",
                    checkout.display()
                ),
                &[],
                &[
                    "git pull".to_owned(),
                    format!(
                        "cargo install --path {} --locked",
                        checkout.display()
                    ),
                ],
            );
        }
        Installed::Git(url) => {
            return out.failure_next(
                UPDATE_SOURCE,
                &format!("this viso was installed from the Git repository `{url}`"),
                &[],
                &[format!("cargo install --git {url} {CLI_CRATE} --locked")],
            );
        }
        Installed::Unknown => {
            return out.failure_next(
                UPDATE_SOURCE,
                &format!(
                    "this viso (`{}`) is not the one Cargo installed in `{}`",
                    exe.display(),
                    home.join("bin").display()
                ),
                &[],
                &[format!(
                    "cargo install {CLI_CRATE} --version {version} --locked"
                )],
            );
        }
    }

    out.step("update", &format!("installing viso {version}"));
    let exe_name = executable("viso");
    let installed_at = home.join("bin").join(&exe_name);
    if let Err(why) = install(ctx, out, CLI_CRATE, &version, &installed_at) {
        return out.failure(
            UPDATE_INSTALL,
            &format!("cannot install viso {version}: {why}"),
            &[],
        );
    }

    let lsp = update_lsp(ctx, out, &index, &home, &target.version);
    out.result(
        |w| {
            w.begin_object();
            w.name("current");
            w.string(&current.to_string());
            w.name("newest");
            w.string(&version);
            w.name("updated");
            w.bool(true);
            w.name("lsp");
            match &lsp {
                Lsp::Updated(v) => w.string(&v.to_string()),
                Lsp::Kept | Lsp::Failed => w.null(),
            }
            w.name("index");
            w.string(&index.describe());
            w.end_object();
        },
        || {
            let lsp = match &lsp {
                Lsp::Updated(v) => format!(", viso-lsp {v}"),
                Lsp::Kept | Lsp::Failed => String::new(),
            };
            format!(
                "updated viso {current} → {version}{lsp}\nrun `viso upgrade` in a project to move it to {version}\n"
            )
        },
    );
    SUCCESS
}

/// The releases of `krate`, or the failure that ends the command.
fn releases(index: &Index, krate: &str, out: &mut Output) -> Result<Vec<Release>, u8> {
    index.releases(krate, &Curl).map_err(|fetch| match fetch {
        Fetch::Unpublished => out.failure(
            RELEASE_UNPUBLISHED,
            &format!("`{}` lists no release of {krate}", index.describe()),
            &[],
        ),
        Fetch::Offline => out.failure(
            ENV_OFFLINE,
            "`--offline` forbids looking up the newest release",
            &[],
        ),
        Fetch::Failed(why) => out.failure(
            RELEASE_INDEX,
            &format!(
                "cannot read {krate}'s releases from `{}`: {why}",
                index.describe()
            ),
            &[],
        ),
    })
}

/// This machine's `rustc`, where it answers.
fn rustc() -> Option<Version> {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let said = process::run(Process::new(rustc).arg("--version"), Some(QUICK)).ok()?;
    release::rustc_version(&said)
}

fn said(rustc: Option<&Version>) -> String {
    rustc.map_or_else(|| "an unknown Rust".to_owned(), |v| format!("Rust {v}"))
}

fn needs(release: &Release) -> String {
    release
        .rust_version
        .as_ref()
        .map_or_else(|| "newer".to_owned(), ToString::to_string)
}

/// The result of a run that installed nothing.
fn report(out: &mut Output, current: &Version, newest: &Version, index: &Index, newer: bool) {
    out.result(
        |w| {
            w.begin_object();
            w.name("current");
            w.string(&current.to_string());
            w.name("newest");
            w.string(&newest.to_string());
            w.name("available");
            w.bool(newer);
            w.name("updated");
            w.bool(false);
            w.name("lsp");
            w.null();
            w.name("index");
            w.string(&index.describe());
            w.end_object();
        },
        || {
            if newer {
                format!("viso {newest} is out, this is {current}: run `viso update`\n")
            } else {
                format!("viso {current} is up to date (newest release: {newest})\n")
            }
        },
    );
}

/// What became of the language server.
enum Lsp {
    Updated(Version),
    /// Not installed from the registry, or already at the version.
    Kept,
    Failed,
}

/// Moves the registry-installed `viso-lsp` to `version`, or its newest
/// release when it has none at `version`. A failure is a warning: the CLI
/// is updated already.
fn update_lsp(
    ctx: &Context<'_>,
    out: &mut Output,
    index: &Index,
    home: &Path,
    version: &Version,
) -> Lsp {
    let installed_at = home.join("bin").join(executable(LSP));
    let Installed::Registry(at) = release::installed(home, LSP, LSP, &installed_at) else {
        return Lsp::Kept;
    };
    let Ok(releases) = index.releases(LSP, &Curl) else {
        out.warning(
            UPDATE_INSTALL,
            &format!("cannot read {LSP}'s releases; it stays at {at}"),
            &[],
        );
        return Lsp::Failed;
    };
    let wanted = releases
        .iter()
        .find(|r| !r.yanked && r.version == *version)
        .map(|r| r.version.clone())
        .or_else(|| {
            release::offer(&releases, &at, rustc().as_ref())
                .buildable
                .map(|r| r.version)
        });
    let Some(wanted) = wanted.filter(|wanted| *wanted > at) else {
        return Lsp::Kept;
    };
    out.step("update", &format!("installing {LSP} {wanted}"));
    match install(ctx, out, LSP, &wanted.to_string(), &installed_at) {
        Ok(()) => Lsp::Updated(wanted),
        Err(why) => {
            out.warning(
                UPDATE_INSTALL,
                &format!("cannot install {LSP} {wanted}: {why}; it stays at {at}"),
                &[format!("cargo install {LSP} --version {wanted} --locked")],
            );
            Lsp::Failed
        }
    }
}

/// `cargo install krate --version =version --locked`: Cargo's output shown
/// as it runs, or kept for the error under `--json`. On Windows the running
/// binary at `installed_at` is moved aside first, since Windows lets a
/// running binary be renamed but not replaced, and moved back if it fails.
fn install(
    ctx: &Context<'_>,
    out: &mut Output,
    krate: &str,
    version: &str,
    installed_at: &Path,
) -> Result<(), String> {
    let aside = set_aside(installed_at)?;
    let mut command = Process::new(cargo::program());
    command
        .args(["install", krate, "--version"])
        .arg(format!("={version}"))
        .arg("--locked");
    if ctx.global.offline {
        command.arg("--offline");
    }
    let done = if out.human() {
        match process::spawn(&mut command) {
            Ok(mut child) => match child.wait() {
                Ok(status) if status.success() => Ok(()),
                Ok(status) => Err(format!("`cargo install` failed ({status})")),
                Err(error) => Err(format!("cannot wait for `cargo install`: {error}")),
            },
            Err(error) => Err(cargo_missing(out, &error)),
        }
    } else {
        process::run(&mut command, None).map(drop)
    };
    if done.is_err()
        && let Some(aside) = &aside
        && !installed_at.exists()
    {
        let _ = std::fs::rename(aside, installed_at);
    }
    done
}

fn cargo_missing(out: &mut Output, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        out.warning(ENV_CARGO, "`cargo` is not on `PATH`", &[]);
    }
    format!("cannot run `cargo`: {error}")
}

/// The file name of the binary `bin` on this host.
fn executable(bin: &str) -> String {
    if cfg!(windows) {
        format!("{bin}.exe")
    } else {
        bin.to_owned()
    }
}

/// Where the binary at `path` was moved aside to, on Windows.
#[cfg(windows)]
fn set_aside(path: &Path) -> Result<Option<PathBuf>, String> {
    let aside = aside_of(path);
    let _ = std::fs::remove_file(&aside);
    match std::fs::rename(path, &aside) {
        Ok(()) => Ok(Some(aside)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot move `{}` aside: {error}", path.display())),
    }
}

/// Elsewhere a running binary is replaced in place.
#[cfg(not(windows))]
fn set_aside(_path: &Path) -> Result<Option<PathBuf>, String> {
    Ok(None)
}

/// `viso.exe` → `viso.old.exe`.
pub fn aside_of(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    path.with_file_name(format!("{stem}.old.exe"))
}

/// Removes what an earlier update moved aside, once nothing runs it.
pub fn sweep() {
    if !cfg!(windows) {
        return;
    }
    let Some(home) = release::cargo_home() else {
        return;
    };
    for bin in ["viso", LSP] {
        let _ = std::fs::remove_file(aside_of(&home.join("bin").join(executable(bin))));
    }
}
