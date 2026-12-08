//! `viso updater`: the key a desktop app's updates are signed with, and the
//! feed it checks for them. `keygen` makes a key and needs no project;
//! `feed` merges the signed entry each platform's `viso package` wrote into
//! one feed, each entry verified against the project's public key.

use crate::args::{UpdaterCommand, UpdaterFeedArgs};
use crate::atomic;
use crate::context::Context;
use crate::delivery::update::{self, Feed, SIGNING_KEY_ENV, UpdateKey};
use crate::error::{INTERNAL_PANIC, PACKAGE_UPDATE_FEED, SUCCESS};
use crate::output::Output;

pub fn run(ctx: &Context<'_>, command: &UpdaterCommand, out: &mut Output) -> u8 {
    match command {
        UpdaterCommand::Keygen => keygen(out),
        UpdaterCommand::Feed(args) => feed(ctx, args, out),
    }
}

fn keygen(out: &mut Output) -> u8 {
    let key = match UpdateKey::generate() {
        Ok(key) => key,
        Err(why) => return out.failure(INTERNAL_PANIC, &why, &[]),
    };
    let (public, secret) = (key.public(), key.secret());
    out.result(
        |w| {
            w.begin_object();
            w.name("public_key");
            w.string(&public);
            w.name("secret");
            w.string(&secret);
            w.end_object();
        },
        || {
            format!(
                "Made an update signing key.\n\n\
                 Its public key goes in Viso.toml, built into the app:\n\n\
                 \x20 [package.update]\n\
                 \x20 feed = \"https://example.com/my_app/update.json\"\n\
                 \x20 public_key = \"{public}\"\n\n\
                 Its secret signs each release, from {SIGNING_KEY_ENV} where it is packaged:\n\n\
                 \x20 {secret}\n\n\
                 Keep the secret safe and out of the repository: an app installs only\n\
                 the updates it signs, and it is not printed again.\n"
            )
        },
    );
    SUCCESS
}

fn feed(ctx: &Context<'_>, args: &UpdaterFeedArgs, out: &mut Output) -> u8 {
    let project = match ctx.project(out) {
        Ok(project) => project,
        Err(code) => return code,
    };
    let Some(public) = project.manifest.package.update.public_key.as_ref() else {
        return out.failure(
            PACKAGE_UPDATE_FEED,
            "the project names no update key",
            &["add `[package.update]` with the `feed` and `public_key` the app checks".to_owned()],
        );
    };
    let mut parts = Vec::new();
    for path in &args.entries {
        let read = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| Feed::parse(&text));
        match read {
            Ok(part) => parts.push(part),
            Err(why) => {
                return out.failure(
                    PACKAGE_UPDATE_FEED,
                    &format!("{}: {why}", path.display()),
                    &[],
                );
            }
        }
    }
    let feed = match update::merge(&parts, &args.notes, &public.value, args.base_url.as_deref()) {
        Ok(feed) => feed,
        Err(why) => return out.failure(PACKAGE_UPDATE_FEED, &why, &[]),
    };
    if let Err(why) = atomic::write(&args.out, feed.json().as_bytes()) {
        return out.failure(
            PACKAGE_UPDATE_FEED,
            &format!("cannot write {}: {why}", args.out.display()),
            &[],
        );
    }
    let path = args.out.display().to_string();
    let targets: Vec<&str> = feed.entries.iter().map(|e| e.target.as_str()).collect();
    out.result(
        |w| {
            w.begin_object();
            w.name("path");
            w.string(&path);
            w.name("version");
            w.string(&feed.version);
            w.name("targets");
            w.begin_array();
            for target in &targets {
                w.string(target);
            }
            w.end_array();
            w.end_object();
        },
        || {
            format!(
                "Wrote {path}: {} for {}\n",
                feed.version,
                targets.join(", ")
            )
        },
    );
    SUCCESS
}
