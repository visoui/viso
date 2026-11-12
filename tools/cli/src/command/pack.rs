//! `viso game fetch`: the asset packs a package names in `[packs.<name>]`,
//! zip archives kept apart from its sources (CC0 models, say), fetched and
//! unpacked under `assets/packs/<name>/`, where `asset("packs/<name>/…")`
//! finds them as any other asset.
//!
//! Each archive is downloaded once into `target/viso/cache/pack/`, by its
//! SHA-256, and refused unless it has the digest its table gives; it is
//! unpacked into a staging directory first and moved into place whole, with a
//! stamp of what it was unpacked from, so a pack whose stamp matches is left
//! alone. `assets/packs/` keeps a `.gitignore` of everything: the packs never
//! enter the sources.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use viso_dsl::assets::ASSET_DIR;
use viso_project::{CacheKind, PACK_DIR, Pack};

use crate::args::FetchArgs;
use crate::context::Context;
use crate::error::{
    CLI_USAGE, ENV_DOWNLOAD, ENV_DOWNLOAD_INTEGRITY, ENV_INSTALL, ENV_OFFLINE, INTERRUPTED, SUCCESS,
};
use crate::output::Output;
use crate::toolchain::download::{Curl, Failure, Transfer};
use crate::toolchain::zip::Archive;

/// The file in a pack's directory naming what it was unpacked from.
const STAMP: &str = ".pack";

/// The largest archive a pack may be.
const LIMIT: u64 = 8 << 30;

/// What became of a pack.
struct Fetched {
    name: String,
    dir: PathBuf,
    files: usize,
    /// Whether it was in place already.
    fresh: bool,
}

pub(super) fn fetch(ctx: &Context<'_>, args: &FetchArgs, out: &mut Output) -> u8 {
    let project = match ctx.project(out) {
        Ok(project) => project,
        Err(code) => return code,
    };
    let packs = &project.manifest.packs;
    if let Some(unknown) = args
        .packs
        .iter()
        .find(|name| !packs.iter().any(|p| p.name.value == **name))
    {
        let names: Vec<_> = packs
            .iter()
            .map(|p| format!("`{}`", p.name.value))
            .collect();
        return out.failure(
            CLI_USAGE,
            &format!("the manifest names no pack `{unknown}`"),
            &[if names.is_empty() {
                "it has no `[packs.<name>]` table".to_owned()
            } else {
                format!("its packs: {}", names.join(", "))
            }],
        );
    }
    let root = project.root.join(ASSET_DIR).join(PACK_DIR);
    let cache = ctx.layout(&project.root).cache(CacheKind::Pack);
    let mut fetched = Vec::new();
    for pack in packs {
        if !args.packs.is_empty() && !args.packs.contains(&pack.name.value) {
            continue;
        }
        match fetch_pack(pack, &root, &cache, args.force, out) {
            Ok(done) => fetched.push(done),
            Err(code) => return code,
        }
    }
    if !packs.is_empty()
        && let Err(e) = ignore_all(&root)
    {
        return out.failure(
            ENV_INSTALL,
            &format!("cannot write `{ASSET_DIR}/{PACK_DIR}/.gitignore`: {e}"),
            &[],
        );
    }
    let relative = |dir: &Path| super::build::relative_name(&project.root, dir, false);
    out.result(
        |w| {
            w.begin_object();
            w.name("packs");
            w.begin_array();
            for f in &fetched {
                w.begin_object();
                w.name("name");
                w.string(&f.name);
                w.name("dir");
                w.string(&relative(&f.dir));
                w.name("files");
                w.uint(f.files as u64);
                w.name("fetched");
                w.bool(!f.fresh);
                w.end_object();
            }
            w.end_array();
            w.end_object();
        },
        || {
            if fetched.is_empty() {
                return "no pack to fetch: the manifest names no `[packs.<name>]`\n".to_owned();
            }
            let mut text = String::new();
            for f in &fetched {
                let state = if f.fresh { "in place" } else { "fetched" };
                text.push_str(&format!(
                    "{} -> {}   {} files   {state}\n",
                    f.name,
                    relative(&f.dir),
                    f.files
                ));
            }
            text
        },
    );
    SUCCESS
}

/// What a pack's stamp holds: its digest and the directory kept.
fn stamp_of(pack: &Pack) -> String {
    let strip = pack.strip.as_ref().map_or("", |s| s.value.as_str());
    format!("{}\n{strip}\n", pack.sha256.value)
}

fn fetch_pack(
    pack: &Pack,
    root: &Path,
    cache: &Path,
    force: bool,
    out: &mut Output,
) -> Result<Fetched, u8> {
    let name = &pack.name.value;
    let dir = root.join(name);
    let stamp = stamp_of(pack);
    if !force && fs::read_to_string(dir.join(STAMP)).is_ok_and(|s| s == stamp) {
        return Ok(Fetched {
            name: name.clone(),
            files: count_files(&dir),
            dir,
            fresh: true,
        });
    }
    let archive = archive(pack, cache, out)?;
    out.progress("unpack", &format!("unpacking pack `{name}`"));
    let staging = root.join(format!(".{name}.staging"));
    let unpacked = unpack(&archive, pack, &staging, &stamp).and_then(|files| {
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::rename(&staging, &dir)?;
        Ok(files)
    });
    match unpacked {
        Ok(files) => Ok(Fetched {
            name: name.clone(),
            dir,
            files,
            fresh: false,
        }),
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            if e.kind() == io::ErrorKind::Interrupted {
                return Err(INTERRUPTED);
            }
            Err(out.failure(
                ENV_INSTALL,
                &format!("cannot unpack pack `{name}`: {e}"),
                &[],
            ))
        }
    }
}

/// The archive of `pack` in the cache, downloaded when it is not there.
fn archive(pack: &Pack, cache: &Path, out: &mut Output) -> Result<PathBuf, u8> {
    let name = &pack.name.value;
    let sha = &pack.sha256.value;
    let path = cache.join(format!("{sha}.zip"));
    if digest(&path).is_ok_and(|d| d == *sha) {
        return Ok(path);
    }
    let install = |out: &mut Output, e: io::Error| {
        out.failure(
            ENV_INSTALL,
            &format!("cannot keep pack `{name}` in `{}`: {e}", cache.display()),
            &[],
        )
    };
    fs::create_dir_all(cache).map_err(|e| install(out, e))?;
    let part = cache.join(format!("{sha}.zip.part"));
    let url = &pack.url.value;
    if let Some(file) = url.strip_prefix("file://") {
        fs::copy(file, &part).map_err(|e| {
            out.failure(
                ENV_DOWNLOAD,
                &format!("cannot read pack `{name}` from `{file}`: {e}"),
                &[],
            )
        })?;
    } else {
        out.progress("download", &format!("downloading pack `{name}` from {url}"));
        Curl.fetch(url, &part, LIMIT, &mut |_| {})
            .map_err(|failure| match failure {
                Failure::Transfer(why) | Failure::Integrity(why) => out.failure(
                    ENV_DOWNLOAD,
                    &format!("cannot download pack `{name}`: {why}"),
                    &["what arrived is kept: run `viso game fetch` again to resume".to_owned()],
                ),
                Failure::Offline(why) => out.failure(ENV_OFFLINE, &why, &[]),
                Failure::Interrupted => INTERRUPTED,
            })?;
    }
    let got = digest(&part).map_err(|e| install(out, e))?;
    if got != *sha {
        let _ = fs::remove_file(&part);
        return Err(out.failure(
            ENV_DOWNLOAD_INTEGRITY,
            &format!("pack `{name}` is not the archive its `sha256` names"),
            &[format!("expected {sha}"), format!("received {got}")],
        ));
    }
    fs::rename(&part, &path).map_err(|e| install(out, e))?;
    Ok(path)
}

/// Unpacks `archive` into `dir` afresh, keeping the files under the pack's
/// `strip` directory there, and stamps it: the files written.
fn unpack(archive: &Path, pack: &Pack, dir: &Path, stamp: &str) -> io::Result<usize> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)?;
    let mut zip = Archive::open(archive)?;
    let strip = pack
        .strip
        .as_ref()
        .map(|s| format!("{}/", s.value.trim_matches('/')));
    let kept = |entry: &str| -> Option<String> {
        let rest = match &strip {
            Some(prefix) => entry.strip_prefix(prefix.as_str())?,
            None => entry,
        };
        (!rest.is_empty()).then(|| rest.to_owned())
    };
    let files = zip
        .entries()
        .iter()
        .filter(|e| !e.is_dir() && kept(&e.name).is_some())
        .count();
    if files == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            match &strip {
                Some(prefix) => format!("the archive holds no file under `{prefix}`"),
                None => "the archive holds no file".to_owned(),
            },
        ));
    }
    zip.extract(dir, kept)?;
    fs::write(dir.join(STAMP), stamp)?;
    Ok(files)
}

/// The SHA-256 of the file at `path`, lowercase hex.
fn digest(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The files under `dir`, its stamp aside.
fn count_files(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        let Ok(entries) = fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|f| f != STAMP) {
                n += 1;
            }
        }
    }
    n
}

/// Keeps every file under `root` out of version control.
fn ignore_all(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let ignore = root.join(".gitignore");
    if !ignore.exists() {
        fs::write(
            ignore,
            "# Fetched by `viso game fetch` from `[packs.<name>]`.\n*\n",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_package::archive::{Entry, zip_bytes};

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let entries: Vec<Entry> = files
            .iter()
            .map(|(name, bytes)| Entry::file(*name, bytes.to_vec()))
            .collect();
        zip_bytes(&entries).expect("a zip")
    }

    fn pack(sha256: &str, strip: Option<&str>, url: &str) -> Pack {
        let at = viso_project::Span::FILE_START;
        Pack {
            name: viso_project::Spanned::new("blocks".to_owned(), at),
            url: viso_project::Spanned::new(url.to_owned(), at),
            sha256: viso_project::Spanned::new(sha256.to_owned(), at),
            strip: strip.map(|s| viso_project::Spanned::new(s.to_owned(), at)),
        }
    }

    #[test]
    fn a_pack_unpacks_the_files_under_its_strip_and_stamps_them() {
        let tmp = std::env::temp_dir().join(format!("viso-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let zip = tmp.join("blocks.zip");
        fs::write(
            &zip,
            zip_of(&[
                ("License.txt", b"CC0"),
                ("Models/GLB format/crate.glb", b"glTF"),
                ("Models/GLB format/props/barrel.glb", b"glTF"),
                ("Models/OBJ format/crate.obj", b"o"),
            ]),
        )
        .unwrap();
        let sha = digest(&zip).unwrap();
        let p = pack(&sha, Some("Models/GLB format"), "file://");
        let dir = tmp.join("out");
        let files = unpack(&zip, &p, &dir, &stamp_of(&p)).unwrap();
        assert_eq!(files, 2);
        assert!(dir.join("crate.glb").is_file());
        assert!(dir.join("props/barrel.glb").is_file());
        assert!(!dir.join("License.txt").exists());
        assert_eq!(count_files(&dir), 2);
        assert_eq!(fs::read_to_string(dir.join(STAMP)).unwrap(), stamp_of(&p));
        // A strip no file lies under is refused, not unpacked empty.
        let empty = pack(&sha, Some("Textures"), "file://");
        assert!(unpack(&zip, &empty, &tmp.join("none"), "").is_err());
        fs::remove_dir_all(&tmp).unwrap();
    }
}
