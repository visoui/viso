//! `viso serve`: the session `viso run` holds with web targets, their pages
//! served from one server where `--host`, `--lan` and `--port` ask — each
//! under its target when there are several — and opened only with `--open`.
//!
//! With `--profile release` or `--profile shipping` it is a preview of what
//! ships instead: the target built as `viso build` builds it, its bundle in
//! `dist/web/` served as it is, by the same server and with the same
//! headers (cross-origin isolation for a threaded module, the Brotli or
//! gzip copy the browser accepts), with what the page downloads reported.
//! There is no dev session: nothing reloads, and an edit needs another run.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use viso_dev_protocol::wire::{DevSessionId, ProjectFingerprint, SchemaFingerprint};
use viso_project::{ArtifactKind, Profile, Target};

use super::run::session;
use crate::args::{BuildArgs, BuildTarget, RunArgs, RunTarget, ServeArgs, TargetArg, WebTarget};
use crate::context::Context;
use crate::deploy::web;
use crate::dev::{Expect, random_hex};
use crate::error::{CLI_USAGE, ENV_DEV_CHANNEL, INTERRUPTED};
use crate::interrupt;
use crate::output::{Output, human};

pub fn run(ctx: &Context<'_>, args: &ServeArgs, out: &mut Output) -> u8 {
    let listen = match web::Listen::new(args.host, args.lan, args.port) {
        Ok(listen) => listen,
        Err(web::ListenError::Usage(why)) => return out.failure(CLI_USAGE, &why, &[]),
        Err(web::ListenError::Environment(why)) => return out.failure(ENV_DEV_CHANNEL, &why, &[]),
    };
    let targets = match &args.targets[..] {
        [] => match default_web_target(ctx, out) {
            Ok(target) => vec![target],
            Err(code) => return code,
        },
        targets => targets.to_vec(),
    };
    if let Some(profile @ (Profile::Release | Profile::Shipping)) =
        ctx.global.profile.map(|p| p.profile())
    {
        return preview(ctx, args, listen, &targets, profile, out);
    }
    let run = RunArgs {
        targets: targets
            .into_iter()
            .map(|target| {
                TargetArg::Builtin(match target {
                    WebTarget::Gpu => RunTarget::WebGpu,
                    WebTarget::Dom => RunTarget::WebDom,
                    WebTarget::Hybrid => RunTarget::WebHybrid,
                })
            })
            .collect(),
        desktop: false,
        device: None,
        browser: None,
        no_hot_reload: args.no_hot_reload,
        keep_state: false,
        profile_frame: false,
        inspect: false,
        open: false,
        emulate: false,
        env: Vec::new(),
        cwd: None,
        open_url: None,
        app_args: Vec::new(),
    };
    session(ctx, &run, listen, Some(args.open), out)
}

/// The project's `[web] default_target`, for a `viso serve` that names none.
fn default_web_target(ctx: &Context<'_>, out: &mut Output) -> Result<WebTarget, u8> {
    let project = ctx.project(out)?;
    match project.manifest.web.default_target.map(|t| t.value) {
        Some(Target::WebGpu) => Ok(WebTarget::Gpu),
        Some(Target::WebDom) => Ok(WebTarget::Dom),
        Some(Target::WebHybrid) => Ok(WebTarget::Hybrid),
        _ => Err(out.failure_next(
            CLI_USAGE,
            "`viso serve` serves a web target: name one, or set `[web] default_target`",
            &[],
            &["viso serve web-gpu".to_owned()],
        )),
    }
}

/// Builds `targets`' one target with `profile` as `viso build` does and
/// serves its bundle until interrupted.
fn preview(
    ctx: &Context<'_>,
    args: &ServeArgs,
    listen: web::Listen,
    targets: &[WebTarget],
    profile: Profile,
    out: &mut Output,
) -> u8 {
    let [target] = targets else {
        return out.failure_next(
            CLI_USAGE,
            &format!("a {profile} preview serves one web target at a time"),
            &["every web target's bundle is written to `dist/web/`".to_owned()],
            &[format!("viso serve web-gpu --profile {profile}")],
        );
    };
    if args.no_hot_reload {
        return out.failure(
            CLI_USAGE,
            &format!("a {profile} preview has no hot reload to turn off"),
            &[],
        );
    }
    let build = BuildArgs {
        target: Some(TargetArg::Builtin(match target {
            WebTarget::Gpu => BuildTarget::WebGpu,
            WebTarget::Dom => BuildTarget::WebDom,
            WebTarget::Hybrid => BuildTarget::WebHybrid,
        })),
        release: false,
    };
    let code = super::build::run(ctx, &build, out);
    if code != crate::error::SUCCESS {
        return code;
    }
    let target = match target {
        WebTarget::Gpu => Target::WebGpu,
        WebTarget::Dom => Target::WebDom,
        WebTarget::Hybrid => Target::WebHybrid,
    };
    let loaded = match ctx.load_as(target, ArtifactKind::Build, Some(profile), out) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let bundle = loaded.layout.dist(target);
    let downloads = downloads(&bundle);
    out.step("serve", &downloads.describe());

    // No dev channel opens: a release page has no dev runtime, and the
    // token is one nobody holds.
    let expect = Expect {
        token: random_hex(),
        dev_session: DevSessionId::from_hex(&random_hex()).expect("32 hex digits"),
        builds: Vec::new(),
        project: ProjectFingerprint(0),
        schema: SchemaFingerprint(0),
    };
    let port = loaded
        .project
        .manifest
        .web
        .serve
        .port
        .as_ref()
        .map_or(web::DEFAULT_PORT, |port| port.value);
    let server = match web::WebServer::bind(listen, port, expect, Arc::new(|_| false)) {
        Ok(server) => server,
        Err(error) => {
            return out.failure(
                ENV_DEV_CHANNEL,
                &format!("cannot open the web server: {error}"),
                &[],
            );
        }
    };
    // What the page logs reaches the terminal, as a dev session's does.
    let (tx, rx) = mpsc::channel::<(&'static str, String)>();
    let lane = server.lane(
        None,
        Arc::new(move |level, line| tx.send((level, line)).is_ok()),
    );
    server.serve(lane, bundle, Vec::new(), false);
    out.server(
        target.as_str(),
        &server.path(lane),
        server.addr(),
        server.network_addr(),
    );
    let open = args.open
        || loaded
            .project
            .manifest
            .web
            .serve
            .open
            .as_ref()
            .is_some_and(|open| open.value);
    if open && let Err(why) = web::open_browser(&server.url(lane), None) {
        out.warning(crate::error::ENV_TOOL, &why, &[]);
    }
    interrupt::catch();
    while interrupt::count() == 0 {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((level, line)) => out.log(level, "app", &line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    INTERRUPTED
}

/// What a browser downloads of a bundle: each file as the smallest copy the
/// server sends of it (its Brotli or gzip one when the bundle has one).
#[derive(Debug, Default, PartialEq, Eq)]
struct Downloads {
    /// What the page loads before the app starts.
    startup: u64,
    /// The module a split build loads once the app first needs it.
    lazy: u64,
    /// What the same files hold uncompressed.
    whole: u64,
}

impl Downloads {
    /// `the page downloads 845 KiB (2.76 MiB uncompressed)`.
    fn describe(&self) -> String {
        let more = if self.lazy == 0 {
            String::new()
        } else {
            format!(
                " at startup, {} more as the app needs it",
                human::size(self.lazy)
            )
        };
        format!(
            "the page downloads {}{more} ({} uncompressed)",
            human::size(self.startup),
            human::size(self.whole)
        )
    }
}

/// What a browser downloads of the bundle in `dir`.
fn downloads(dir: &Path) -> Downloads {
    let mut downloads = Downloads::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return downloads;
    };
    let size = |path: &Path| std::fs::metadata(path).ok().map(|m| m.len());
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !path.is_file()
            || name.ends_with(".br")
            || name.ends_with(".gz")
            || name == "artifact.json"
        {
            continue;
        }
        let Some(raw) = size(&path) else {
            continue;
        };
        let copy = |ext: &str| size(&dir.join(format!("{name}.{ext}")));
        let sent = [copy("br"), copy("gz"), Some(raw)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(raw);
        downloads.whole += raw;
        if name.contains("_lazy.") {
            downloads.lazy += sent;
        } else {
            downloads.startup += sent;
        }
    }
    downloads
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_downloads_its_smallest_copies_and_its_lazy_module_later() {
        let dir = std::env::temp_dir().join(format!("viso-serve-downloads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in [
            ("index.html", 500),
            ("app.1.js", 80_000),
            ("app.1.js.br", 10_000),
            ("app.1.js.gz", 12_000),
            ("app_bg.2.wasm", 2_000_000),
            ("app_bg.2.wasm.gz", 900_000),
            ("app_lazy.3.wasm", 3_000_000),
            ("app_lazy.3.wasm.br", 1_000_000),
            ("artifact.json", 700),
        ] {
            std::fs::write(dir.join(name), vec![0u8; bytes]).unwrap();
        }
        let got = downloads(&dir);
        assert_eq!(
            got,
            Downloads {
                startup: 500 + 10_000 + 900_000,
                lazy: 1_000_000,
                whole: 500 + 80_000 + 2_000_000 + 3_000_000,
            }
        );
        assert!(got.describe().contains("more as the app needs it"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
