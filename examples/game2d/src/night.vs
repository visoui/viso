// Moonmint: the game. Bramble Hollow seen side on, drawn from one sprite
// sheet — a floor, mossy ledges and hedges at either side, lit by
// lanterns — where mints fall from the moon. Pip runs and jumps to catch
// them, up through the ledges from below and onto their tops; a mint left too long sours into a Grumble that
// roams the ledges, and from the third night wisps drift across the sky.
// Landing on either pops it; touching one any other way costs a lantern.
// Three lanterns, then dawn.
//
// Every rule runs on the fixed tick, from the frozen input and the seeded
// random source, so a run replays bit for bit.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{EntityId, Bundle, GameWorld}
import viso::input::{InputMap, Key, KeySet, PadButton, PadStick}
import viso::game::kit::{CameraRig, Model, Particle, Prefab, Sfx, Sprite, Wave}
import viso::game::scene::Scene
import viso::math::{Vec3F32, Vec4F32, abs, clamp, min, sin}

@derive(Eq, Hash, InputAction)
export enum Act {
    Jump
    Left
    Right
    Start
}

export const CONTROLS: InputMap<Act> = InputMap::new()
    .key(Key::Space, Act::Jump)
    .key(Key::W, Act::Jump)
    .key(Key::ArrowUp, Act::Jump)
    .pad(PadButton::South, Act::Jump)
    .key(Key::A, Act::Left)
    .pad(PadButton::DpadLeft, Act::Left)
    .key(Key::D, Act::Right)
    .pad(PadButton::DpadRight, Act::Right)
    .key(Key::Enter, Act::Start)
    .pad(PadButton::Start, Act::Start)
    .move_axes(KeySet::arrows(), PadStick::Left)

@derive(GameTag)
export enum Tag {
    Pip
    Mint
    Grumble
    Wisp
    Ground
}

enum Phase {
    Title
    Playing
    Over
}

// A ledge: its centre, its top and half its width.
record Ledge {
    x: F64
    top: F64
    half: F64
}

// A mint and the tick it fell.
record Mint {
    id: EntityId
    born: I64
}

// A Grumble or a wisp, the way it heads, and for a wisp the height it bobs
// about and the tick it came.
record Foe {
    id: EntityId
    dir: F64
    wisp: Bool
    home: F64
    born: I64
}

// Seconds per tick.
const DT: F64 = 1.0 / 60.0
const GRAVITY: F64 = 9.81
// Where the hedges stand: the playfield is 32 metres wide.
const EDGE: F64 = 16.0
const RUN: F64 = 7.5
const JUMP: F64 = 9.6
const BOUNCE: F64 = 9.0
const LIVES: I64 = 3
// Ticks a jump pressed early, or one just off a ledge, still counts.
const GRACE: I64 = 6
// Ticks Pip shines, untouchable, after a hit.
const SHINE: I64 = 96
// Ticks a pickup keeps the chain going.
const CHAIN: I64 = 150
// Mints a night lasts.
const NIGHT_MINTS: I64 = 6

// Every picture of the hollow: eight cells across and four down, sixteen
// pixels each. Pip standing, running and jumping; a mint and a souring
// one; a Grumble's two steps; a wisp's two flickers; a bush, a rock, a
// flag, a barrel, a lantern post and a sparkle; then the tiles: grass over
// earth (`g`), earth (`h`), a ledge's left, middle and right (`i` `j`
// `k`), a hedge (`l`) and its top (`m`), a tuft (`n`), and a tree's trunk
// and crown.
const SHEET: Sprite = Sprite::sheet(asset("sprites/moonmint.png"), 8, 4)
const TRUNK: I64 = 24
const CROWN: I64 = 25

// The hollow as drawn: the floor, the ledges where `ledges()` puts them,
// and the hedges, behind everything that moves. The bodies standing in
// for them are spawned at start and drawn as nothing.
const HOLLOW: Scene = Scene::new()
    .tiles(SHEET.layer(-2), Vec3F32::new(-20.0f32, 0.0f32, 0.0f32), 1.0f32, [
        "gggggggggggggggggggggggggggggggggggggggg",
        "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh",
    ], "", "")
    .tiles(SHEET.layer(-2), Vec3F32::new(-16.0f32, 4.0f32, 0.0f32), 1.0f32, ["ijjjjjk"], "", "")
    .tiles(SHEET.layer(-2), Vec3F32::new(9.0f32, 4.0f32, 0.0f32), 1.0f32, ["ijjjjjk"], "", "")
    .tiles(SHEET.layer(-2), Vec3F32::new(-4.5f32, 7.5f32, 0.0f32), 1.0f32, ["ijjjjjjjk"], "", "")
    .tiles(SHEET.layer(-2), Vec3F32::new(-16.0f32, 11.0f32, 0.0f32), 1.0f32, ["ijjjjjk"], "", "")
    .tiles(SHEET.layer(-2), Vec3F32::new(9.0f32, 11.0f32, 0.0f32), 1.0f32, ["ijjjjjk"], "", "")
    .tiles(SHEET.layer(-2), Vec3F32::new(-3.0f32, 14.5f32, 0.0f32), 1.0f32, ["ijjjjk"], "", "")
    .tiles(SHEET.layer(-1), Vec3F32::new(-20.0f32, 20.0f32, 0.0f32), 2.0f32, [
        "mm", "ll", "ll", "ll", "ll", "ll", "ll", "ll", "ll", "ll", "ll",
    ], "", "")
    .tiles(SHEET.layer(-1), Vec3F32::new(16.0f32, 20.0f32, 0.0f32), 2.0f32, [
        "mm", "ll", "ll", "ll", "ll", "ll", "ll", "ll", "ll", "ll", "ll",
    ], "", "")
    .tiles(SHEET.layer(-3), Vec3F32::new(-12.0f32, 1.0f32, 0.0f32), 1.0f32, ["n...n......n..........n...n"], "", "")

// The floor and the ledges, lowest first.
fn ledges() -> List<Ledge> {
    [
        Ledge { x: 0.0, top: 0.0, half: 15.0 },
        Ledge { x: -12.5, top: 4.0, half: 3.5 },
        Ledge { x: 12.5, top: 4.0, half: 3.5 },
        Ledge { x: 0.0, top: 7.5, half: 4.5 },
        Ledge { x: -12.5, top: 11.0, half: 3.5 },
        Ledge { x: 12.5, top: 11.0, half: 3.5 },
        Ledge { x: 0.0, top: 14.5, half: 3.0 },
    ]
}

fn at(x: F64, y: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, 0.0f32)
}

fn behind(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
}

fn cap(v: I64, most: I64) -> I64 {
    if v > most { most } else { v }
}

fn sign(v: F64) -> F64 {
    if v < 0.0 { -1.0 } else { 1.0 }
}

// How fast a Grumble walks on night `night`.
fn pace(night: I64) -> F64 {
    min(2.2 + 0.45 * ((night - 1) as F64), 6.5)
}

// How many ticks a mint keeps before it sours.
fn shelf(night: I64) -> I64 {
    if night >= 8 { 210 } else { 540 - 45 * (night - 1) }
}

// Ticks between mints.
fn spacing(night: I64) -> I64 {
    if night >= 7 { 50 } else { 110 - 10 * (night - 1) }
}

// Ticks between wisps.
fn wisp_spacing(night: I64) -> I64 {
    if night >= 10 { 240 } else { 720 - 60 * (night - 3) }
}

// The most mints and foes about at once.
fn mint_cap(night: I64) -> I64 {
    cap(2 + night / 2, 5)
}

fn foe_cap(night: I64) -> I64 {
    cap(3 + night, 12)
}

// Points for a pickup worth `base` at chain `chain`.
fn worth(base: I64, chain: I64) -> I64 {
    base * cap(chain, 8)
}

export system Night implements Startup + FixedUpdate + CollisionListener {
    state phase: Phase = Phase::Title
    state pip: Option<EntityId> = Option::None
    state mints: List<Mint> = []
    state foes: List<Foe> = []

    state points = 0
    @persist("best")
    state top = 0
    state beat_top = false
    state lanterns = LIVES
    state night = 1
    state gathered = 0
    state popped = 0
    state dropped = 0

    // The chain of quick pickups and the ticks it has left.
    state chain = 0
    state chain_left = 0
    // Ticks until the next mint.
    state next_mint = 60
    // Ticks until the next wisp, from the third night on.
    state next_wisp = 0
    // Ticks of shine left after a hit, and of being knocked back.
    state shine = 0
    state knock = 0
    state knock_dir = 0.0
    // Ticks a pressed jump and the last ledge underfoot still count.
    state buffer = 0
    state coyote = 0
    state airborne = false
    state face_left = false
    // Ticks the current phase has lasted, and the banner and its ticks.
    state phase_ticks = 0
    state banner_text = ""
    state banner_left = 0

    @query fn score() -> I64 { points }
    @query fn best() -> I64 { top }
    @query fn new_best() -> Bool { beat_top }
    @query fn lives() -> I64 { lanterns }
    @query fn wave() -> I64 { night }
    @query fn summary() -> String {
        let mints = if gathered == 1 { "mint" } else { "mints" }
        let nights = if night == 1 { "night" } else { "nights" }
        "You caught {gathered} {mints} over {night} {nights}"
    }
    @query fn combo() -> I64 { cap(chain, 8) }
    @query fn banner() -> String { banner_text }
    @query fn on_title() -> Bool {
        match phase {
            Phase::Title => true
            _ => false
        }
    }
    @query fn playing() -> Bool {
        match phase {
            Phase::Playing => true
            _ => false
        }
    }
    @query fn is_over() -> Bool {
        match phase {
            Phase::Over => true
            _ => false
        }
    }
    @query fn ready_again() -> Bool {
        match phase {
            Phase::Over => phase_ticks > 60
            _ => false
        }
    }

    action startup(cx: GameStart) {
        let w = cx.world
        cx.spawn_scene(HOLLOW)
        // The floor and the hedges either side, as the tiles draw them.
        w.spawn(Bundle::block(Vec3F32::new(60.0f32, 2.0f32, 4.0f32)).at(at(0.0, -1.0)).model(Model::hidden).tag(Tag::Ground))
        w.spawn(Bundle::block(Vec3F32::new(4.0f32, 40.0f32, 4.0f32)).at(at(-EDGE - 2.0, 18.0)).model(Model::hidden))
        w.spawn(Bundle::block(Vec3F32::new(4.0f32, 40.0f32, 4.0f32)).at(at(EDGE + 2.0, 18.0)).model(Model::hidden))
        for l in ledges() {
            if l.top > 0.0 {
                let size = Vec3F32::new((l.half * 2.0) as F32, 0.6f32, 4.0f32)
                w.spawn(Bundle::block(size).at(at(l.x, l.top - 0.3)).model(Model::hidden).one_way().tag(Tag::Ground))
            }
        }
        // Trees, rocks and a flag behind the playfield, touching nothing.
        let decor = |x: F64, y: F64, cell: I64, wide: F64, high: F64| {
            w.spawn(Bundle::empty().at(at(x, y + high * 0.5)).sprite(SHEET.frame(cell).size(wide, high).layer(-3)))
        }
        let tree = |x: F64, y: F64, h: F64| {
            decor(x, y, TRUNK, h * 0.3, h * 0.6)
            decor(x, y + h * 0.4, CROWN, h * 0.6, h * 0.6)
        }
        tree(-9.5, 0.0, 5.5)
        tree(-6.8, 0.0, 3.8)
        tree(7.5, 0.0, 6.2)
        tree(10.2, 0.0, 4.2)
        tree(-13.5, 11.0, 3.6)
        tree(14.0, 4.0, 3.2)
        decor(-2.5, 0.0, 11, 1.6, 1.6)
        decor(4.0, 7.5, 11, 1.2, 1.2)
        decor(1.6, 14.5, 12, 2.4, 2.4)
        decor(13.0, 0.0, 13, 1.2, 1.2)
        decor(-14.5, 4.0, 14, 1.6, 1.6)
        decor(14.5, 11.0, 14, 1.6, 1.6)

        let hero = Bundle::prefab(Prefab::hero).at(at(-2.0, 0.9)).tag(Tag::Pip)
        let id = w.spawn(hero.sprite(SHEET.frame(0).size(2.0, 2.0)).model(Model::hidden))
        pip = Option::Some(id)
        cx.kit.camera(CameraRig::fixed(behind(0.0, 9.0, 40.0), at(0.0, 9.0)).ortho(20.0).flat())
        // The night is dark but for the lanterns: Pip's own, and the posts'.
        cx.kit.ambient(Vec3F32::new(0.62f32, 0.62f32, 0.82f32))
        cx.kit.light(id, Vec3F32::new(1.0f32, 0.8f32, 0.45f32), 0.6, 6.0)
        cx.kit.light_at(at(-14.5, 5.3), Vec3F32::new(1.0f32, 0.75f32, 0.4f32), 0.5, 4.0)
        cx.kit.light_at(at(14.5, 12.3), Vec3F32::new(1.0f32, 0.75f32, 0.4f32), 0.5, 4.0)
    }

    action fixed_update(frame: FixedFrame) {
        phase_ticks += 1
        if banner_left > 0 {
            banner_left -= 1
            if banner_left == 0 {
                banner_text = ""
            }
        }
        match phase {
            Phase::Title => {
                if frame.input.pressed(Act::Jump) || frame.input.pressed(Act::Start) {
                    begin(frame)
                }
            }
            Phase::Playing => {
                steer(frame)
                fall_mints(frame)
                roam(frame)
                if chain_left > 0 {
                    chain_left -= 1
                    if chain_left == 0 {
                        chain = 0
                    }
                }
                if shine > 0 {
                    shine -= 1
                    if shine == 0 {
                        match pip {
                            Option::Some(id) => frame.kit.stop_emit(id)
                            Option::None => {}
                        }
                    }
                }
            }
            Phase::Over => {
                roam(frame)
                if phase_ticks > 60
                    && (frame.input.pressed(Act::Jump) || frame.input.pressed(Act::Start)) {
                    begin(frame)
                }
            }
        }
    }

    action collision(event: CollisionEvent) {
        match phase {
            Phase::Playing => {}
            _ => { return }
        }
        // Two Grumbles that bump into each other turn back.
        let (a, b) = (event.first, event.second)
        if event.world.has_tag(a, Tag::Grumble) && event.world.has_tag(b, Tag::Grumble) {
            turn_back(a, b)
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
        if w.has_tag(other, Tag::Mint) {
            catch(event, other)
        } else if w.has_tag(other, Tag::Grumble) || w.has_tag(other, Tag::Wisp) {
            meet(event, id, other)
        }
    }

    // A new run: the hollow cleared, Pip back at the start.
    action begin(frame: FixedFrame) {
        let w = frame.world
        let phys = frame.physics
        for m in mints {
            frame.kit.stop_emit(m.id)
            w.despawn(m.id)
        }
        for f in foes {
            frame.kit.stop_emit(f.id)
            w.despawn(f.id)
        }
        // How long the title waited stirs the night's random source.
        for i in 0..(phase_ticks % 37) {
            w.random()
        }
        mints = []
        foes = []
        points = 0
        beat_top = false
        lanterns = LIVES
        night = 1
        gathered = 0
        popped = 0
        dropped = 0
        chain = 0
        chain_left = 0
        next_mint = 40
        next_wisp = 0
        shine = 0
        knock = 0
        buffer = 0
        coyote = 0
        phase = Phase::Playing
        phase_ticks = 0
        show("Night 1")
        match pip {
            Option::Some(id) => {
                frame.kit.stop_emit(id)
                phys.teleport(id, at(-2.0, 0.9))
            }
            Option::None => {}
        }
        frame.kit.sound(Sfx::powerup)
    }

    action show(text: String) {
        banner_text = text
        banner_left = 120
    }

    // Pip runs and jumps as the input says.
    action steer(frame: FixedFrame) {
        let id = match pip {
            Option::Some(id) => id
            Option::None => { return }
        }
        let w = frame.world
        let phys = frame.physics
        let input = frame.input
        let mut run = input.move_axes().x as F64
        if input.held(Act::Left) { run -= 1.0 }
        if input.held(Act::Right) { run += 1.0 }
        run = clamp(run, -1.0, 1.0)
        if knock > 0 {
            knock -= 1
            phys.walk(id, (knock_dir * 6.0) as F32, 0.0f32)
        } else {
            phys.walk(id, (run * RUN) as F32, 0.0f32)
        }

        let p = w.position(id)
        let vy = w.velocity(id).y as F64
        let grounded = w.on_floor(id)
        if grounded {
            if airborne {
                frame.kit.burst(Particle::dust, behind(p.x as F64, (p.y as F64) - 0.9, 0.5), 8)
                frame.kit.sound(Sfx::step)
            }
            coyote = GRACE
        } else if coyote > 0 {
            coyote -= 1
        }
        airborne = !grounded
        if input.pressed(Act::Jump) {
            buffer = GRACE
        } else if buffer > 0 {
            buffer -= 1
        }
        if buffer > 0 && coyote > 0 {
            phys.jump(id, (JUMP - vy) as F32)
            buffer = 0
            coyote = 0
            frame.kit.burst(Particle::dust, behind(p.x as F64, (p.y as F64) - 0.9, 0.5), 6)
            frame.kit.sound(Sfx::jump)
        }
        // Letting go early cuts the jump short.
        if input.released(Act::Jump) && vy > 2.5 {
            phys.jump(id, (-vy * 0.5) as F32)
        }
        // Pip faces the way it runs, and steps while it runs.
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

    // A mint falls every so often, and a mint left too long sours.
    action fall_mints(frame: FixedFrame) {
        let w = frame.world
        let tick = frame.tick()
        let mut kept: List<Mint> = []
        for m in mints {
            let age = tick - m.born
            if !w.is_alive(m.id) {
                continue
            }
            if age == shelf(night) - 120 {
                frame.kit.emit(m.id, Particle::smoke)
                frame.kit.sprite_frame(m.id, 5, false)
            }
            if age >= shelf(night) {
                let p = w.position(m.id)
                frame.kit.stop_emit(m.id)
                w.despawn(m.id)
                frame.kit.burst(Particle::smoke, p, 18)
                if foes.len() < foe_cap(night) {
                    frame.kit.sound(Sfx::angry)
                    spawn_grumble(frame, p.x as F64, (p.y as F64) + 0.2)
                }
            } else {
                kept.push(m)
            }
        }
        mints = kept
        if night >= 3 {
            next_wisp -= 1
            if next_wisp <= 0 {
                next_wisp = wisp_spacing(night)
                if foes.len() < foe_cap(night) {
                    spawn_wisp(frame)
                }
            }
        }
        next_mint -= 1
        if next_mint <= 0 {
            next_mint = spacing(night)
            if mints.len() < mint_cap(night) {
                drop_mint(frame)
            }
        }
    }

    // A mint above a ledge at random; a run's first falls just ahead of Pip.
    action drop_mint(frame: FixedFrame) {
        let w = frame.world
        let all = ledges()
        let l = all[w.random_range(0, all.len())]
        let mut x = l.x + (w.random() * 2.0 - 1.0) * (l.half - 1.0)
        let mut y = l.top + 1.0 + w.random() * 1.4
        if dropped == 0 {
            x = 2.5
            y = 1.1
        }
        dropped += 1
        let mint = SHEET.frame(4).size(1.2, 1.2).layer(1)
        let id = w.spawn(Bundle::sensor(Vec3F32::new(0.9f32, 1.1f32, 0.6f32)).at(at(x, y)).sprite(mint).tag(Tag::Mint))
        frame.kit.light(id, Vec3F32::new(0.55f32, 0.95f32, 0.8f32), 0.4, 2.5)
        mints.push(Mint { id: id, born: frame.tick() })
        frame.kit.burst(Particle::spark, at(x, y), 12)
        frame.kit.beep(Wave::sine, 1320.0, 1760.0, 0.08)
    }

    action spawn_grumble(frame: FixedFrame, x: F64, y: F64) {
        let w = frame.world
        let dir = if w.random() < 0.5 { -1.0 } else { 1.0 }
        let grumble = SHEET.animate(6, 2, 6.0).size(1.9, 1.9)
        let id = w.spawn(Bundle::character(Vec3F32::new(1.3f32, 1.3f32, 0.8f32)).at(at(x, y)).sprite(grumble).tag(Tag::Grumble))
        foes.push(Foe { id: id, dir: dir, wisp: false, home: y, born: frame.tick() })
    }

    action spawn_wisp(frame: FixedFrame) {
        let w = frame.world
        let dir = if w.random() < 0.5 { -1.0 } else { 1.0 }
        let home = 5.5 + w.random() * 9.0
        let wisp = SHEET.animate(8, 2, 8.0).size(1.4, 1.4).layer(1).tint(Vec4F32::new(1.0f32, 1.0f32, 1.0f32, 0.9f32))
        let id = w.spawn(Bundle::character(Vec3F32::new(0.9f32, 0.9f32, 0.6f32)).at(at(-dir * (EDGE - 1.0), home)).sprite(wisp).tag(Tag::Wisp))
        frame.kit.light(id, Vec3F32::new(0.6f32, 0.7f32, 1.0f32), 0.5, 3.0)
        foes.push(Foe { id: id, dir: dir, wisp: true, home: home, born: frame.tick() })
        frame.kit.emit(id, Particle::fire)
        frame.kit.sound(Sfx::zap)
    }

    // Foes `a` and `b` turn to walk the other way.
    action turn_back(a: EntityId, b: EntityId) {
        let mut kept: List<Foe> = []
        for f in foes {
            let dir = if f.id == a || f.id == b { -f.dir } else { f.dir }
            kept.push(Foe { id: f.id, dir: dir, wisp: f.wisp, home: f.home, born: f.born })
        }
        foes = kept
    }

    // The Grumbles walk their ledges, turning at the hedges and hopping now
    // and then; the wisps drift across, bobbing, and fade after a while.
    action roam(frame: FixedFrame) {
        let w = frame.world
        let phys = frame.physics
        let tick = frame.tick()
        let mut kept: List<Foe> = []
        for f in foes {
            if !w.is_alive(f.id) {
                // One spawned this tick stands from the tick's commit on.
                if f.born == tick {
                    kept.push(f)
                }
                continue
            }
            let p = w.position(f.id)
            let x = p.x as F64
            let mut dir = f.dir
            if x > EDGE - 1.0 && dir > 0.0 { dir = -1.0 }
            if x < 1.0 - EDGE && dir < 0.0 { dir = 1.0 }
            if f.wisp {
                let age = tick - f.born
                if age > 720 {
                    frame.kit.stop_emit(f.id)
                    frame.kit.burst(Particle::smoke, p, 14)
                    w.despawn(f.id)
                    continue
                }
                // Held up against gravity and bobbing about its height.
                let vy = w.velocity(f.id).y as F64
                let want = 2.2 * sin((age as F64) * 0.06) + (f.home - (p.y as F64)) * 0.8
                phys.jump(f.id, (want - vy + GRAVITY * DT) as F32)
                phys.walk(f.id, (dir * (pace(night) * 0.8 + 1.0)) as F32, 0.0f32)
            } else {
                phys.walk(f.id, (dir * pace(night)) as F32, 0.0f32)
                if night >= 2 && w.on_floor(f.id) && w.random() < 0.006 {
                    phys.jump(f.id, 6.5)
                }
            }
            kept.push(Foe { id: f.id, dir: dir, wisp: f.wisp, home: f.home, born: f.born })
        }
        foes = kept
    }

    // Pip catches a mint.
    action catch(event: CollisionEvent, id: EntityId) {
        let w = event.world
        let p = w.position(id)
        event.kit.stop_emit(id)
        w.despawn(id)
        mints.retain(|m| m.id != id)
        chain += 1
        chain_left = CHAIN
        points += worth(10, chain)
        gathered += 1
        event.kit.burst(Particle::confetti, p, 22)
        event.kit.sound(Sfx::coin)
        event.kit.beep(Wave::triangle, 660.0 + 70.0 * (cap(chain, 8) as F64), 990.0 + 90.0 * (cap(chain, 8) as F64), 0.09)
        if gathered % NIGHT_MINTS == 0 {
            night += 1
            show("Night {night}")
            event.kit.sound(Sfx::powerup)
            event.kit.burst(Particle::confetti, at(0.0, 12.0), 60)
            if night >= 3 {
                next_wisp = 45
            }
        }
    }

    // Pip meets a foe: from above it pops, otherwise it hurts.
    action meet(event: CollisionEvent, id: EntityId, foe: EntityId) {
        let w = event.world
        let phys = event.physics
        let me = w.position(id)
        let it = w.position(foe)
        let vy = w.velocity(id).y as F64
        if (me.y as F64) - (it.y as F64) > 0.7 && vy < 1.0 {
            event.kit.stop_emit(foe)
            w.despawn(foe)
            foes.retain(|f| f.id != foe)
            phys.jump(id, (BOUNCE - vy) as F32)
            chain += 1
            chain_left = CHAIN
            popped += 1
            points += worth(25, chain)
            event.kit.burst(Particle::spark, it, 30)
            event.kit.sound(Sfx::squeak)
            event.kit.shake(0.15, 0.2)
            return
        }
        if shine > 0 {
            return
        }
        lanterns -= 1
        chain = 0
        chain_left = 0
        event.kit.sound(Sfx::hurt)
        event.kit.burst(Particle::smoke, me, 20)
        event.kit.shake(0.6, 0.4)
        event.kit.rumble(0.9, 0.5, 0.3)
        if lanterns <= 0 {
            dawn(event)
            return
        }
        shine = SHINE
        knock = 14
        knock_dir = sign((me.x as F64) - (it.x as F64))
        phys.jump(id, (5.5 - vy) as F32)
        event.kit.emit(id, Particle::spark)
    }

    // The last lantern goes out: the run ends.
    action dawn(event: CollisionEvent) {
        phase = Phase::Over
        phase_ticks = 0
        banner_text = ""
        banner_left = 0
        event.kit.sound(Sfx::lose)
        if points > top {
            top = points
            beat_top = true
            event.kit.burst(Particle::confetti, at(0.0, 10.0), 80)
            event.kit.sound(Sfx::win)
        }
    }
}
