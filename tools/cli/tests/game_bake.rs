//! `viso game bake` end to end: a scratch game project's scenes baked into
//! level files, cells reused from the cache on the next bake, and a package
//! without scenes baking none. `viso check` on the same project evaluates its
//! constants against the game's libraries.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const GAME: &str = r#"
import viso::game::{Startup, GameStart};
import viso::game::kit::Prefab;
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const TOWN: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(30.0f32, 1.0f32, 30.0f32))
    .prefab(Prefab::villager, Vec3F32::new(4.0f32, 0.85f32, 2.0f32))
    .prefab(Prefab::villager, Vec3F32::new(40.0f32, 0.85f32, 2.0f32));

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn_scene(TOWN);
    }
}
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str, game: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("viso-cli-bake-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let game_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extras/game/view");
        let s = Self(dir);
        s.write(
            "Viso.toml",
            "[package]\nname = \"demo\"\nlanguage = \"1.0\"\n[world]\ncell_size = 16\n",
        );
        s.write("src/main.vs", game);
        s.write("src/lib.rs", "");
        s.write(
            "Cargo.toml",
            &format!(
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
                 [lib]\npath = \"src/lib.rs\"\n[dependencies]\n\
                 viso-game-view = {{ path = {game_dir:?} }}\n[workspace]\n"
            ),
        );
        s
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn viso(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_viso"))
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn field(json: &str, name: &str) -> String {
    let key = format!("\"{name}\":");
    let at = json
        .find(&key)
        .unwrap_or_else(|| panic!("no `{name}` in {json}"))
        + key.len();
    json[at..]
        .split([',', '}'])
        .next()
        .unwrap()
        .trim_matches('"')
        .to_owned()
}

#[test]
fn a_bake_writes_each_scene_as_a_level_and_reuses_its_cells() {
    let s = Scratch::new("town", GAME);
    let out = viso(&s.0, &["game", "bake", "--json"]);
    let json = stdout(&out);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{json}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(field(&json, "scene"), "TOWN");
    assert_eq!(
        field(&json, "cells"),
        "2",
        "the ground and a villager, the far villager"
    );
    assert_eq!(field(&json, "entities"), "2");
    assert_eq!(
        (field(&json, "baked"), field(&json, "reused")),
        ("2".into(), "0".into())
    );
    let path = s.0.join("target/viso/levels/TOWN.vlevel");
    let bytes = fs::read(&path).expect("the level file");
    assert_eq!(&bytes[..4], b"VLV1");
    let hash = field(&json, "hash");

    let again = stdout(&viso(&s.0, &["game", "bake", "--json"]));
    assert_eq!(
        (field(&again, "baked"), field(&again, "reused")),
        ("0".into(), "2".into())
    );
    assert_eq!(field(&again, "hash"), hash);

    let human = stdout(&viso(&s.0, &["game", "bake", "--out", "levels"]));
    assert!(human.contains("TOWN -> levels/TOWN.vlevel"), "{human}");
    assert_eq!(fs::read(s.0.join("levels/TOWN.vlevel")).unwrap(), bytes);
}

#[test]
fn a_package_without_scenes_bakes_none() {
    let plain = "
import viso::game::{Startup, GameStart};

system Setup implements Startup {
    action startup(cx: GameStart) {}
}
";
    let s = Scratch::new("plain", plain);
    let out = viso(&s.0, &["game", "bake"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        stdout(&out).contains("no scene to bake"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_check_rejects_a_scene_constant_the_game_library_rejects() {
    let twice = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::scene::{Scene, SceneKey};

const LEVEL: Scene = Scene::new()
    .entity(Bundle::player(), SceneKey::new("hero"))
    .entity(Bundle::player(), SceneKey::new("hero"));

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn_scene(LEVEL);
    }
}
"#;
    let s = Scratch::new("twice", twice);
    let out = viso(&s.0, &["check"]);
    let text = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
    assert_ne!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("E2112") && text.contains("already holds an object of this key"),
        "{text}"
    );
}
