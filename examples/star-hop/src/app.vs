// Star Hop: catch as many mints as you can in 45 seconds. The arrow keys,
// A and D or the left stick run; Space, W or Up jumps; P pauses.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{Bundle, EntityId}
import viso::game::kit::{CameraRig, Model, Particle, Prefab, Sfx, Sprite}
import viso::game::scene::Scene
// The game's keys are named `GameKey` here: `Key` stays the window's, which
// the pause shortcut names.
import viso::input::{InputMap, Key as GameKey, KeySet, PadButton, PadStick}
import viso::math::{Vec3F32, abs, clamp}
import viso::i18n::tr

@derive(Eq, Hash, InputAction)
export enum Act {
    Jump
    Left
    Right
}

export const CONTROLS: InputMap<Act> = InputMap::new()
    .key(GameKey::Space, Act::Jump)
    .key(GameKey::W, Act::Jump)
    .key(GameKey::ArrowUp, Act::Jump)
    .pad(PadButton::South, Act::Jump)
    .key(GameKey::A, Act::Left)
    .pad(PadButton::DpadLeft, Act::Left)
    .key(GameKey::D, Act::Right)
    .pad(PadButton::DpadRight, Act::Right)
    .move_axes(KeySet::arrows(), PadStick::Left)

// Pip's running speed and the jump's upward speed, in metres a second.
const RUN: F64 = 7.5
const JUMP: F64 = 9.6
// Ticks Pip may still jump after running off an edge.
const COYOTE: I64 = 6
// Ticks between mints, and the most about at once.
const SPACING: I64 = 90
const MOST: I64 = 3
// A round: 45 seconds of 60 ticks.
const ROUND: I64 = 45 * 60

@derive(GameTag)
enum Tag {
    pip
    mint
}

@derive(Eq)
enum Phase {
    playing
    over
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
    @probe state phase: Phase = Phase::playing
    state pip: Option<EntityId> = Option::None
    state face_left = false
    // Ticks since Pip last stood on something.
    state air = 0
    state mints: List<EntityId> = []
    state next_mint = 30
    @probe state left = ROUND
    // Ticks after a round ends before Space starts the next.
    state rest = 0
    // `@probe` states can be read by game tests and `viso game peek`.
    @probe state points = 0
    @probe state jumps = 0
    // The best score is stored on the device and survives restarts.
    @persist("hop.best")
    state top = 0

    // What the view reads, as `game.score()` and the like.
    @query fn score() -> I64 { points }
    @query fn best() -> I64 { top }
    @query fn seconds() -> I64 { (left + 59) / 60 }
    @query fn over() -> Bool { phase == Phase::over }

    action startup(cx: GameStart) {
        cx.spawn_scene(HOLLOW)
        // Pip: the hero prefab's body, drawn as cell 0 of the sheet, 2 m
        // square, and no 3D model.
        let hero = Bundle::prefab(Prefab::hero).at(start()).tag(Tag::pip)
        let id = cx.spawn(hero.sprite(SHEET.frame(0).size(2.0, 2.0)).model(Model::hidden))
        pip = Option::Some(id)
        // Side on and flat: the camera looks along -z at the middle of the
        // hollow and shows 17 m of it from bottom to top.
        let eye = Vec3F32::new(0.0f32, 7.0f32, 40.0f32)
        cx.kit.camera(CameraRig::fixed(eye, at(0.0, 7.0)).ortho(17.0).flat())
    }

    action fixed_update(frame: FixedFrame) {
        match phase {
            Phase::playing => {
                steer(frame)
                next_mint -= 1
                if next_mint <= 0 {
                    next_mint = SPACING
                    if mints.len() < MOST {
                        drop_mint(frame)
                    }
                }
                left -= 1
                if left <= 0 {
                    finish(frame)
                }
            }
            Phase::over => {
                rest -= 1
                if rest <= 0 && frame.input.pressed(Act::Jump) {
                    restart(frame)
                }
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
        let mut run = clamp(input.move_axes().x as F64, -1.0, 1.0)
        if input.held(Act::Left) { run = -1.0 }
        if input.held(Act::Right) { run = 1.0 }
        phys.walk(id, (run * RUN) as F32, 0.0f32)

        // A jump a moment after running off an edge still counts.
        let grounded = frame.world.on_floor(id)
        air = if grounded { 0 } else { air + 1 }
        if air < COYOTE && input.pressed(Act::Jump) {
            phys.jump(id, JUMP as F32)
            air = COYOTE
            jumps += 1
            frame.kit.sound(Sfx::jump)
            frame.kit.burst(Particle::dust, frame.world.position(id).sub(at(0.0, 0.9)), 8)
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
        frame.kit.burst(Particle::spark, at(x, y), 12)
    }

    // Two bodies began to touch. A sensor stops nothing; it only reports.
    action collision(event: CollisionEvent) {
        if phase != Phase::playing {
            return
        }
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
            let p = w.position(other)
            w.despawn(other)
            mints.retain(|m| m != other)
            points += 10
            event.kit.burst(Particle::confetti, p, 22)
            event.kit.sound(Sfx::coin)
        }
    }

    // Time is up: keep the best score.
    action finish(frame: FixedFrame) {
        phase = Phase::over
        rest = 45
        if points > top {
            top = points
            frame.kit.sound(Sfx::win)
        } else {
            frame.kit.sound(Sfx::lose)
        }
    }

    // A new round: the mints cleared, Pip back at the start.
    action restart(frame: FixedFrame) {
        for m in mints {
            frame.world.despawn(m)
        }
        mints = []
        points = 0
        left = ROUND
        next_mint = 30
        phase = Phase::playing
        match pip {
            Option::Some(id) => frame.physics.teleport(id, start())
            Option::None => {}
        }
        frame.kit.sound(Sfx::powerup)
    }
}

const INK: Color = #ffffff
const DIM: Color = #8d93b8
const PANEL: Color = #0b0f24
const GOLD: Color = #ffc861

// A labelled number on a dark pill.
component Counter {
    input label: String
    input value: String

    view {
        Row {
            align: Align::center
            gap: 8dp
            padding: EdgeInsets { start: 12dp, end: 12dp, top: 6dp, bottom: 6dp }
            corner_radius: 12dp
            background: PANEL
            Text(label) { font_size: 12sp; font_weight: FontWeight::semibold; color: DIM }
            Text(value) { font_size: 18sp; font_weight: FontWeight::bold; color: INK }
        }
    }
}

export component App {
    view {
        Stack {
            width: fill
            height: fill
            background: #141a3a
            GameViewport { width: fill; height: fill; semantics.label: "Star Hop" }

            // P pauses and resumes: P is no key of the game's, so it
            // reaches the window's shortcuts.
            KeyShortcut {
                chord: KeyChord { key: Key::char('p') }
                scope: ShortcutScope::window
                on triggered {
                    if game.is_paused() { game.resume() } else { game.pause() }
                }
            }

            Row {
                width: fill
                stack.align: Alignment2D::top
                padding: 14dp
                gap: 10dp
                Counter { label: tr("hud.score"); value: "{game.score()}" }
                Row { width: fill }
                Counter { label: tr("hud.time"); value: "{game.seconds()}" }
                Counter { label: tr("hud.best"); value: "{game.best()}" }
            }

            if game.over() {
                Column {
                    stack.align: Alignment2D::center
                    align: Align::center
                    gap: 12dp
                    padding: EdgeInsets { start: 40dp, end: 40dp, top: 28dp, bottom: 28dp }
                    corner_radius: 22dp
                    background: PANEL
                    Text(tr("over.title")) {
                        font_size: 40sp
                        font_weight: FontWeight::heavy
                        color: GOLD
                    }
                    Text("{game.score()}") {
                        font_size: 56sp
                        font_weight: FontWeight::heavy
                        color: INK
                    }
                    Text(tr("over.again")) { font_size: 16sp; color: #d9def5 }
                }
            }

            if game.is_paused() {
                Text(tr("pause.title")) {
                    stack.align: Alignment2D::center
                    font_size: 40sp
                    font_weight: FontWeight::heavy
                    color: #d9def5
                }
            }
        }
    }
}
