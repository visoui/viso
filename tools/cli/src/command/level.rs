//! `viso game bake`, and the levels `viso build` ships: each `const` of type
//! `Scene` baked into the cells of `[world] cell_size`, each cell kept under
//! `target/viso/cache/bake/` by the hash of what it is baked from.

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use viso_game::{BakeCache, level};
use viso_project::{CacheKind, Layout};

use super::check::{self, Checked};
use crate::args::BakeArgs;
use crate::context::Context;
use crate::error::{ENV_BUILD_WRITE, GAME_BAKE, SUCCESS};
use crate::output::Output;

/// The extension of a level file.
pub(super) const EXTENSION: &str = "vlevel";

/// A baked scene.
pub(super) struct BakedLevel {
    pub name: String,
    pub bytes: Vec<u8>,
    pub hash: u64,
    pub cells: usize,
    pub entities: u64,
    pub baked: u32,
    pub reused: u32,
}

/// The cells under a directory, a file each.
struct DirCache(PathBuf);

impl DirCache {
    fn path(&self, input: u64) -> PathBuf {
        self.0.join(format!("{input:016x}.cell"))
    }
}

impl BakeCache for DirCache {
    fn get(&mut self, input: u64) -> Option<Vec<u8>> {
        fs::read(self.path(input)).ok()
    }

    fn put(&mut self, input: u64, cell: Vec<u8>) {
        // A cell the cache cannot keep bakes again next time.
        if fs::create_dir_all(&self.0).is_ok() {
            let _ = fs::write(self.path(input), cell);
        }
    }
}

/// Bakes the scenes of `checked`'s package; none for a package that builds
/// no scene.
///
/// # Errors
///
/// The exit code of a scene that did not bake, reported.
pub(super) fn bake_package(
    checked: &Checked,
    layout: &Layout,
    out: &mut Output,
) -> Result<Vec<BakedLevel>, u8> {
    let program = &checked.package.hir.behavior;
    let Ok(module) = program.bytecode() else {
        // Code that does not verify was reported by the check.
        return Ok(Vec::new());
    };
    let scenes = module
        .natives()
        .iter()
        .any(|n| n.path.starts_with("viso::game::scene::"));
    if !scenes {
        return Ok(Vec::new());
    }
    let grant: Vec<&str> = program.capabilities.iter().map(String::as_str).collect();
    let mut cache = DirCache(layout.cache(CacheKind::Bake));
    let baked = match level::bake_module(Rc::new(module), &grant, &mut cache) {
        Ok(baked) => baked,
        Err(error) => return Err(out.failure(GAME_BAKE, &error.message, &[])),
    };
    let levels = baked
        .into_iter()
        .map(|(name, baked)| {
            let level = &baked.level;
            BakedLevel {
                bytes: level.encode(),
                hash: level.hash(),
                cells: level.cells.len(),
                entities: level
                    .cells
                    .iter()
                    .map(|c| u64::from(c.image.entities))
                    .sum(),
                baked: baked.baked,
                reused: baked.reused,
                name,
            }
        })
        .collect();
    Ok(levels)
}

/// Writes each of `levels` into `dir` as `<SCENE>.vlevel`: the paths.
///
/// # Errors
///
/// Why a file could not be written.
pub(super) fn write(levels: &[BakedLevel], dir: &Path) -> Result<Vec<PathBuf>, String> {
    let failed = |e: std::io::Error, p: &Path| format!("cannot write `{}`: {e}", p.display());
    fs::create_dir_all(dir).map_err(|e| failed(e, dir))?;
    levels
        .iter()
        .map(|level| {
            let path = dir.join(format!("{}.{EXTENSION}", level.name));
            fs::write(&path, &level.bytes).map_err(|e| failed(e, &path))?;
            Ok(path)
        })
        .collect()
}

pub(super) fn bake(ctx: &Context<'_>, args: &BakeArgs, out: &mut Output) -> u8 {
    let checked = match check::load(ctx, out) {
        Ok(checked) => checked,
        Err(code) => return code,
    };
    let code = checked.code(out);
    if code != SUCCESS {
        return code;
    }
    let layout = ctx.layout(&checked.project.root);
    let levels = match bake_package(&checked, &layout, out) {
        Ok(levels) => levels,
        Err(code) => return code,
    };
    let dir = args.out.clone().unwrap_or_else(|| layout.levels());
    let paths = match write(&levels, &dir) {
        Ok(paths) => paths,
        Err(why) => return out.failure(ENV_BUILD_WRITE, &why, &[]),
    };
    let root = &checked.project.root;
    out.result(
        |w| {
            w.begin_object();
            w.name("levels");
            w.begin_array();
            for (level, path) in levels.iter().zip(&paths) {
                w.begin_object();
                w.name("scene");
                w.string(&level.name);
                w.name("path");
                w.string(&super::build::relative_name(root, path, false));
                w.name("hash");
                w.string(&format!("{:016x}", level.hash));
                w.name("cells");
                w.uint(level.cells as u64);
                w.name("entities");
                w.uint(level.entities);
                w.name("baked");
                w.uint(u64::from(level.baked));
                w.name("reused");
                w.uint(u64::from(level.reused));
                w.end_object();
            }
            w.end_array();
            w.end_object();
        },
        || {
            if levels.is_empty() {
                return "no scene to bake: the package declares no `const` of type `Scene`\n"
                    .to_owned();
            }
            let mut text = String::new();
            for (level, path) in levels.iter().zip(&paths) {
                text.push_str(&format!(
                    "{} -> {}   {} cells, {} entities   {} baked, {} from cache   {:016x}\n",
                    level.name,
                    super::build::relative_name(root, path, false),
                    level.cells,
                    level.entities,
                    level.baked,
                    level.reused,
                    level.hash,
                ));
            }
            text
        },
    );
    SUCCESS
}
