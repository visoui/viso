// Star Hop, step 1: a hollow of tiles, and Pip standing in it.

import viso::game::{Startup, GameStart, Bundle}
import viso::game::kit::{CameraRig, Model, Prefab, Sprite}
import viso::game::scene::Scene
import viso::math::Vec3F32

// The sprite sheet: 8 cells across, 4 down. Cell 0 is Pip standing, 1 and
// 2 Pip running, 3 Pip jumping, 4 a mint; the third row holds the tiles.
const SHEET: Sprite = Sprite::sheet(asset("sprites/moonmint.png"), 8, 4)

// The hollow, one character a 1 m tile, its top left corner at (-16, 15):
// `g` grass, `h` earth, `i` `j` `k` a ledge, `l` a hedge and `m` its top,
// `n` a tuft, `.` nothing. Grass, earth and hedges are solid; a ledge stops
// only what lands on it from above.
const HOLLOW: Scene = Scene::new()
    .tiles(SHEET.layer(-1), Vec3F32::new(-16.0f32, 15.0f32, 0.0f32), 1.0f32, [
        ".....m....................m.....",
        ".....l....................l.....",
        ".....l....................l.....",
        ".....l........ijjk........l.....",
        ".....l....................l.....",
        ".....l....................l.....",
        ".....l....................l.....",
        ".....l.......ijjjjk.......l.....",
        ".....l....................l.....",
        ".....l....................l.....",
        ".....l....................l.....",
        ".....l..ijjjk......ijjjk..l.....",
        ".....l....................l.....",
        ".....l....................l.....",
        ".n.n.l..n..n........n..n..l.n.n.",
        "gggggggggggggggggggggggggggggggg",
        "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh",
    ], "ghlm", "ijk")

fn at(x: F64, y: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, 0.0f32)
}

// Where Pip starts: standing on the grass, left of the middle.
fn start() -> Vec3F32 {
    at(-2.0, 0.9)
}

export system Hop implements Startup {
    action startup(cx: GameStart) {
        cx.spawn_scene(HOLLOW)
        // Pip: the hero prefab's body, drawn as cell 0 of the sheet, 2 m
        // square, and no 3D model.
        let hero = Bundle::prefab(Prefab::hero).at(start())
        cx.spawn(hero.sprite(SHEET.frame(0).size(2.0, 2.0)).model(Model::hidden))
        // Side on and flat: the camera looks along -z at the middle of the
        // hollow and shows 17 m of it from bottom to top.
        let eye = Vec3F32::new(0.0f32, 7.0f32, 40.0f32)
        cx.kit.camera(CameraRig::fixed(eye, at(0.0, 7.0)).ortho(17.0).flat())
    }
}

export component App {
    view {
        Stack {
            width: fill
            height: fill
            background: #141a3a
            GameViewport { width: fill; height: fill; semantics.label: "Star Hop" }
        }
    }
}
