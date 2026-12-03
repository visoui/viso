// Star Hop, step 3: mints float over the ledges; Pip catches them for
// points, and the HUD shows the score.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{Bundle, EntityId}
import viso::game::kit::{CameraRig, Model, Prefab, Sprite}
import viso::game::scene::Scene
import viso::input::InputAction
import viso::math::{Vec3F32, abs, clamp}
import viso::i18n::tr

// Pip's running speed and the jump's upward speed, in metres a second.
const RUN: F64 = 7.5
const JUMP: F64 = 9.6
// Ticks between mints, and the most about at once.
const SPACING: I64 = 90
const MOST: I64 = 3

@derive(GameTag)
enum Tag {
    pip
    mint
}

// A ledge, or the floor: its centre, its top and half its width.
record Ledge {
    x: F64
    top: F64
    half: F64
}

fn ledges() -> List<Ledge> {
    [
        Ledge { x: 0.0, top: 0.0, half: 10.0 },
        Ledge { x: -5.5, top: 4.0, half: 2.5 },
        Ledge { x: 5.5, top: 4.0, half: 2.5 },
        Ledge { x: 0.0, top: 8.0, half: 3.0 },
        Ledge { x: 0.0, top: 12.0, half: 2.0 },
    ]
}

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

export system Hop implements Startup + FixedUpdate + CollisionListener {
    state pip: Option<EntityId> = Option::None
    state face_left = false
    state mints: List<EntityId> = []
    state next_mint = 30
    @probe state points = 0
    @probe state jumps = 0

    // What the view reads, as `game.score()`.
    @query fn score() -> I64 { points }

    action startup(cx: GameStart) {
        cx.spawn_scene(HOLLOW)
        let hero = Bundle::prefab(Prefab::hero).at(start()).tag(Tag::pip)
        let id = cx.spawn(hero.sprite(SHEET.frame(0).size(2.0, 2.0)).model(Model::hidden))
        pip = Option::Some(id)
        let eye = Vec3F32::new(0.0f32, 7.0f32, 40.0f32)
        cx.kit.camera(CameraRig::fixed(eye, at(0.0, 7.0)).ortho(17.0).flat())
    }

    action fixed_update(frame: FixedFrame) {
        steer(frame)
        next_mint -= 1
        if next_mint <= 0 {
            next_mint = SPACING
            if mints.len() < MOST {
                drop_mint(frame)
            }
        }
    }

    // Runs 60 times a second, on the frozen input of the tick.
    action steer(frame: FixedFrame) {
        let id = match pip {
            Option::Some(id) => id
            Option::None => { return }
        }
        let input = frame.input
        let phys = frame.physics
        let run = clamp(input.move_axes().x as F64, -1.0, 1.0)
        phys.walk(id, (run * RUN) as F32, 0.0f32)

        let grounded = frame.world.on_floor(id)
        if grounded && input.pressed(InputAction::jump) {
            phys.jump(id, JUMP as F32)
            jumps += 1
        }

        // Face the way Pip runs; stand, step or leap on the sheet.
        if run < -0.1 { face_left = true }
        if run > 0.1 { face_left = false }
        let cell = if !grounded {
            3
        } else if abs(run) > 0.1 {
            1 + (frame.tick() / 8) % 2
        } else {
            0
        }
        frame.kit.sprite_frame(id, cell, face_left)
    }

    // A mint over a ledge picked by the world's seeded random source, so
    // a run replays the same from the same input.
    action drop_mint(frame: FixedFrame) {
        let w = frame.world
        let all = ledges()
        let l = all[w.random_range(0, all.len())]
        let x = l.x + (w.random() * 2.0 - 1.0) * (l.half - 0.5)
        let y = l.top + 1.0
        let mint = SHEET.frame(4).size(1.2, 1.2).layer(1)
        let body = Bundle::sensor(Vec3F32::new(0.9f32, 1.1f32, 0.6f32)).at(at(x, y))
        mints.push(w.spawn(body.sprite(mint).tag(Tag::mint)))
    }

    // Two bodies began to touch. A sensor stops nothing; it only reports.
    action collision(event: CollisionEvent) {
        let id = match pip {
            Option::Some(id) => id
            Option::None => { return }
        }
        let other = match event.other_of(id) {
            Option::Some(other) => other
            Option::None => { return }
        }
        let w = event.world
        if w.has_tag(other, Tag::mint) {
            w.despawn(other)
            mints.retain(|m| m != other)
            points += 10
        }
    }
}

const INK: Color = #ffffff
const DIM: Color = #8d93b8
const PANEL: Color = #0b0f24

export component App {
    view {
        Stack {
            width: fill
            height: fill
            background: #141a3a
            GameViewport { width: fill; height: fill; semantics.label: "Star Hop" }

            // The score, on a dark pill in the top left corner.
            Row {
                stack.align: Alignment2D::top_start
                margin: 14dp
                align: Align::center
                gap: 8dp
                padding: EdgeInsets { start: 12dp, end: 12dp, top: 6dp, bottom: 6dp }
                corner_radius: 12dp
                background: PANEL
                Text(tr("hud.score")) {
                    font_size: 12sp
                    font_weight: FontWeight::semibold
                    color: DIM
                }
                Text("{game.score()}") {
                    font_size: 18sp
                    font_weight: FontWeight::bold
                    color: INK
                }
            }
        }
    }
}
