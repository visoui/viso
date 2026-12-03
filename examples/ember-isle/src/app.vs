// Ember Isle: gather the eight embers about the island before the clock
// runs out and night falls, and keep clear of the Mossbacks. WASD or the
// left stick walks, Shift sprints, Space jumps, Q and E turn the camera.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{Bundle, EntityId, GameWorld, Cooldown}
import viso::game::physics::Shape
import viso::game::scene::Scene
import viso::game::kit::{Kit, CameraRig, Terrain, Prefab, Model, Atmosphere}
import viso::game::kit::{Finish, Effect, Particle, Sfx}
import viso::input::{InputMap, Key, KeySet, PadButton, PadStick}
import viso::math::{Vec3F32, sin, cos, clamp}
import viso::i18n::tr

@derive(Eq, Hash, InputAction)
export enum Act {
    Jump
    Sprint
    TurnLeft
    TurnRight
    Start
}

export const CONTROLS: InputMap<Act> = InputMap::new()
    .key(Key::Space, Act::Jump)
    .pad(PadButton::South, Act::Jump)
    .key(Key::ShiftLeft, Act::Sprint)
    .pad(PadButton::LeftTrigger, Act::Sprint)
    .key(Key::Q, Act::TurnLeft)
    .pad(PadButton::LeftShoulder, Act::TurnLeft)
    .key(Key::E, Act::TurnRight)
    .pad(PadButton::RightShoulder, Act::TurnRight)
    .key(Key::Enter, Act::Start)
    .pad(PadButton::Start, Act::Start)
    .move_axes(KeySet::wasd(), PadStick::Left)

@derive(GameTag)
export enum Tag {
    pip
    ember
    mossback
}

@derive(Eq)
export enum Phase {
    title
    playing
    won
    lost
}

// The island: 120 m across, hills up to 12 m, lit by a low sun in the west.
const LAND: Terrain = Terrain::hills(120.0, 12.0)
    .seed(7)
    .feature(34.0)
    .sun(Vec3F32::new(-0.6f32, 0.35f32, 0.7f32))
// The sea's level.
const SEA: F64 = 0.2
// Metres a second walking and sprinting, and the jump's upward speed.
const WALK: F32 = 6.0f32
const RUN: F32 = 10.0f32
const LEAP: F32 = 7.0f32
// Degrees the camera turns a tick while Q or E is held.
const TURN: F64 = 2.0
// How many embers lie about the island.
const EMBERS: I64 = 8
// An ember's warm glow.
const GLOW: Vec3F32 = Vec3F32::new(1.0f32, 0.55f32, 0.2f32)
// Pip's lantern, and the sky's colours from dusk to night.
const LAMP: Vec3F32 = Vec3F32::new(1.0f32, 0.86f32, 0.62f32)
const DUSK_FOG: Vec3F32 = Vec3F32::new(0.78f32, 0.62f32, 0.52f32)
const NIGHT_FOG: Vec3F32 = Vec3F32::new(0.1f32, 0.13f32, 0.24f32)
// A round: two minutes at 60 ticks a second, and three lives.
const ROUND: I64 = 7200
const LIVES: I64 = 3
// Where the Mossbacks sleep, how near Pip wakes them and how fast they run.
const DENS: List<(F64, F64)> = [(28.0, -24.0), (-30.0, -14.0), (26.0, 30.0)]
const SIGHT: F64 = 16.0
const PROWL: F64 = 4.2

fn at(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
}

// `a` and `b` mixed: all `a` at 0, all `b` at 1.
fn mix(a: Vec3F32, b: Vec3F32, t: F64) -> Vec3F32 {
    a.add(b.sub(a).scale(t as F32))
}

// The height of the hills at `(x, z)`.
fn ground(x: F64, z: F64) -> F64 {
    LAND.smooth_at(x, z) as F64
}

// Where Pip starts: on the hill south of the pond.
fn home() -> Vec3F32 {
    at(-8.0, ground(-8.0, 22.0) + 1.5, 22.0)
}

// Where a Mossback sleeps: on the ground at its den.
fn den(x: F64, z: F64) -> Vec3F32 {
    at(x, ground(x, z) + 1.2, z)
}

// Where ember `i` lies: around the pond, 14 to 30 m out, pushed further
// out until it stands on dry land.
fn spot(i: I64) -> Vec3F32 {
    let a = (i as F64) * 0.785398 + 0.3
    let mut r = 14.0 + ((i * 7) % 3) as F64 * 8.0
    while r < 44.0 && ground(cos(a) * r, sin(a) * r) < SEA + 0.8 {
        r += 2.0
    }
    let x = cos(a) * r
    let z = sin(a) * r
    at(x, ground(x, z) + 1.0, z)
}

export system Isle implements Startup + FixedUpdate + CollisionListener {
    @probe state mode: Phase = Phase::title
    state pip: Option<EntityId> = Option::None
    state embers: List<EntityId> = []
    state mossbacks: List<EntityId> = []
    @probe state gathered = 0
    @probe state jumps = 0
    @probe state lives = LIVES
    @probe state ticks_left = ROUND
    // A moment after a hit when Mossbacks can't hurt Pip again.
    state shield: Cooldown = Cooldown::new(2s)
    // Which way the camera looks, in degrees: 0 along -z.
    state yaw: F64 = 0.0
    @probe state points = 0
    // The best score, kept on the device between runs.
    @persist("ember.best")
    state top = 0

    @query fn phase() -> Phase { mode }
    @query fn found() -> I64 { gathered }
    @query fn total() -> I64 { EMBERS }
    @query fn lives_left() -> I64 { lives }
    @query fn seconds_left() -> I64 { (ticks_left + 59) / 60 }
    @query fn score() -> I64 { points }
    @query fn best() -> I64 { top }

    action startup(cx: GameStart) {
        let kit = cx.kit
        // The land, two big trees by the pond, and a scatter of trees and
        // rocks over the hills.
        cx.spawn_scene(
            Scene::new()
                .terrain(LAND)
                .tree(at(8.0, ground(8.0, -6.0), -6.0), 9.0f32, 3)
                .tree(at(-14.0, ground(-14.0, 10.0), 10.0), 11.0f32, 8)
                .scatter(Prefab::tree, at(0.0, 0.0, 0.0), at(100.0, 0.0, 100.0), 60, 12, 140.0f32)
                .scatter(Prefab::rock, at(0.0, 0.0, 0.0), at(100.0, 0.0, 100.0), 40, 4, 120.0f32)
        )
        // The sea fills every hollow below its level: the pond, and the
        // ocean around the island.
        kit.water(SEA, 0.3)
        // Pip: the hero prefab, a character body with its model, carrying a
        // lantern: a spot light thrown ahead that casts shadows.
        let id = cx.world.spawn(Bundle::prefab(Prefab::hero).at(home()).tag(Tag::pip))
        pip = Option::Some(id)
        kit.light(id, LAMP, 24.0, 22.0)
        kit.cone(id, at(0.0, -0.5, -1.0), 28.0, 50.0)
        // A filmic look over the picture, and the costly effects drawn as
        // finely as the GPU keeps up with.
        kit.look("film")
        kit.quality("adaptive")
        sky(kit)
        // The Mossbacks: the monster prefab, asleep at their dens.
        for (x, z) in DENS {
            let m = cx.world.spawn(Bundle::prefab(Prefab::monster).at(den(x, z)).tag(Tag::mossback))
            mossbacks.push(m)
        }
        // A stack of crates on the slope: rigid bodies Pip can knock over.
        for row in 0..3 {
            for col in 0..(3 - row) {
                let x = -4.0 + (col as F64) + (row as F64) * 0.5
                let z = 17.0
                let y = ground(x, z) + 0.5 + (row as F64) * 0.92
                let block = Bundle::rigid(Shape::cuboid(at(0.9, 0.9, 0.9)))
                    .density(8.0f32)
                    .friction(0.7f32)
                    .at(at(x, y, z))
                    .model(Model::cube)
                cx.world.spawn(block)
            }
        }
        light_embers(cx.world, kit)
        camera(kit)
    }

    // The embers: floating sensors, each a white-hot core in flames,
    // lighting the ground around it.
    action light_embers(world: GameWorld, kit: Kit) {
        for e in embers {
            world.despawn(e)
        }
        embers = []
        for i in 0..EMBERS {
            let e = world.spawn(Bundle::sensor(at(0.5, 0.5, 0.5))
                .at(spot(i))
                .model(Model::sphere)
                .tag(Tag::ember))
            kit.finish(e, Finish::glow)
            kit.effect(e, Effect::fire)
            kit.light(e, GLOW, 4.0, 8.0)
            embers.push(e)
        }
    }

    // How far night has fallen, from 0 at the round's start to 1 at its end.
    fn night() -> F64 {
        1.0 - (ticks_left as F64) / (ROUND as F64)
    }

    // The sky, the air and the exposure as night falls: the sun sinks in
    // the west and sets a little past halfway, the stars come out, the fog
    // turns from warm dusk to deep blue and the picture darkens.
    action sky(kit: Kit) {
        let n = night()
        let sun = 0.35 - 0.6 * n
        kit.sky(at(-0.6, sun, 0.7), clamp(-sun * 4.0, 0.0, 1.0))
        let fog = mix(DUSK_FOG, NIGHT_FOG, n)
        let haze = Atmosphere::new(fog, (0.002 + 0.004 * n) as F32, 30.0f32, fog)
        kit.atmosphere(haze.thinning(18.0f32, 0.06f32))
        kit.grade((0.1 - 0.9 * n) as F32, 1.05f32, (1.05 - 0.3 * n) as F32)
    }

    // The camera follows Pip from behind and above, turned to `yaw`.
    action camera(kit: Kit) {
        match pip {
            Option::Some(id) => kit.camera(CameraRig::follow(id)
                .distance(11.0)
                .pitch(-22.0)
                .yaw(yaw)
                .lag(0.18)
                .fov(55.0))
            Option::None => {}
        }
    }

    // A new round: the embers back, Pip home, the Mossbacks back in their
    // dens and on the prowl, the clock full.
    action begin(frame: FixedFrame) {
        let world = frame.world
        light_embers(world, frame.kit)
        match pip {
            Option::Some(id) => frame.physics.teleport(id, home())
            Option::None => {}
        }
        for (i, m) in mossbacks.enumerate() {
            match DENS.get(i) {
                Option::Some((x, z)) => frame.physics.teleport(m, den(x, z))
                Option::None => {}
            }
            frame.kit.chase(m, Tag::pip, SIGHT, PROWL)
        }
        gathered = 0
        points = 0
        lives = LIVES
        ticks_left = ROUND
        mode = Phase::playing
        sky(frame.kit)
        frame.kit.sound(Sfx::powerup)
    }

    // The round is over: the Mossbacks stop where they are.
    action finish(kit: Kit, won: Bool) {
        for m in mossbacks {
            kit.idle(m)
        }
        mode = if won { Phase::won } else { Phase::lost }
        if won {
            // What is left of the clock and the lives counts too.
            points += (ticks_left / 60) * 5 + lives * 50
            kit.rumble(0.4, 0.8, 0.5)
        }
        if points > top {
            top = points
        }
        kit.sound(if won { Sfx::win } else { Sfx::lose })
    }

    action fixed_update(frame: FixedFrame) {
        let input = frame.input
        // Q and E turn the camera round Pip.
        let mut turn = 0.0
        if input.held(Act::TurnLeft) { turn -= TURN }
        if input.held(Act::TurnRight) { turn += TURN }
        if turn != 0.0 {
            yaw += turn
            camera(frame.kit)
        }
        if mode != Phase::playing {
            if input.pressed(Act::Start) {
                begin(frame)
            }
            return
        }
        ticks_left -= 1
        // Twice a second is often enough for the sky to move on.
        if ticks_left % 30 == 0 {
            sky(frame.kit)
        }
        if ticks_left <= 0 {
            ticks_left = 0
            finish(frame.kit, false)
            return
        }
        let id = match pip {
            Option::Some(id) => id
            Option::None => { return }
        }
        // The stick's push, turned to the way the camera looks:
        // forward walks away from it.
        let along = input.move_axes().relative_to(-yaw / 57.29578)
        let pace = if input.held(Act::Sprint) { RUN } else { WALK }
        frame.physics.walk(id, along.x * pace, -along.y * pace)
        let here = frame.world.position(id)
        if input.pressed(Act::Jump) && frame.world.on_floor(id) {
            frame.physics.jump(id, LEAP)
            jumps += 1
            frame.kit.sound(Sfx::jump)
            frame.kit.burst(Particle::dust, here.sub(at(0.0, 0.85, 0.0)), 10)
        }
        // A footstep every third of a second on the move.
        let moving = input.move_axes().length() > 0.1f32
        if moving && frame.world.on_floor(id) && ticks_left % 20 == 0 {
            frame.kit.sound_on(id, Sfx::step)
        }
        // The lantern turns the way Pip faces.
        let facing = frame.kit.facing(id)
        frame.kit.cone(id, Vec3F32::new(facing.x, -0.5f32, facing.z), 28.0, 50.0)
    }

    // Pip touching an ember gathers it; a Mossback takes a life.
    action collision(event: CollisionEvent) {
        if mode != Phase::playing {
            return
        }
        let world = event.world
        let kit = event.kit
        let me = match pip {
            Option::Some(me) => me
            Option::None => { return }
        }
        let other = match event.other_of(me) {
            Option::Some(other) => other
            Option::None => { return }
        }
        if world.has_tag(other, Tag::ember) {
            let p = world.position(other)
            world.despawn(other)
            embers.retain(|e| e != other)
            gathered += 1
            points += 100
            kit.burst(Particle::spark, p, 40)
            kit.sound_at(Sfx::coin, p)
            kit.rumble(0.2, 0.6, 0.12)
            if gathered == EMBERS {
                finish(kit, true)
            }
        } else if world.has_tag(other, Tag::mossback) && shield.ready(event.tick()) {
            shield = shield.fire(event.tick())
            lives -= 1
            kit.sound(Sfx::hurt)
            kit.shake(0.4, 0.3)
            kit.rumble(0.9, 0.5, 0.3)
            kit.burst(Particle::spark, world.position(me), 30)
            if lives == 0 {
                finish(kit, false)
            }
        }
    }
}

const INK: Color = #fff8ec
const DIM: Color = #fff8ecb0
const PANEL: Color = #14182ccc
const EMBER: Color = #ffb36b
const HEART: Color = #ff6b6b

// A rounded pill of the HUD.
component Pill {
    view {
        Row {
            padding: EdgeInsets { start: 16dp, end: 16dp, top: 8dp, bottom: 8dp }
            corner_radius: 18dp
            background: PANEL
            gap: 8dp
            align: Align::center
            slot
        }
    }
}

// A card in the middle of the screen.
component Card {
    view {
        Column {
            width: 420dp
            padding: 28dp
            gap: 12dp
            align: Align::center
            corner_radius: 22dp
            background: #10142ae6
            slot
        }
    }
}

export component App {
    view {
        Stack {
            width: fill
            height: fill
            GameViewport { width: fill; height: fill; semantics.label: "Ember Isle" }
            if game.phase() == Phase::playing {
                // The HUD: the embers on the left, the lives and the clock
                // on the right.
                Row {
                    stack.align: Alignment2D::top
                    width: fill
                    padding: 18dp
                    Pill {
                        Text(tr("hud.embers")) { font_size: 15sp; color: EMBER }
                        Text(tr("hud.count", found: game.found(), total: game.total())) {
                            font_size: 15sp
                            font_weight: FontWeight::semibold
                            color: INK
                        }
                    }
                    Pill {
                        Text(tr("hud.score", score: game.score())) {
                            font_size: 15sp
                            font_weight: FontWeight::semibold
                            color: INK
                        }
                    }
                    Row { width: fill }
                    Pill {
                        Text(tr("hud.lives", lives: game.lives_left())) {
                            font_size: 15sp
                            color: HEART
                        }
                        Text(tr("hud.clock", seconds: game.seconds_left())) {
                            font_size: 15sp
                            font_weight: FontWeight::semibold
                            color: INK
                        }
                    }
                }
            }
            // The cards over the game, in the middle of the screen.
            Column {
                stack.align: Alignment2D::center
                if game.phase() == Phase::title {
                    Card {
                        Text(tr("title.name")) {
                            font_size: 34sp
                            font_weight: FontWeight::bold
                            color: EMBER
                        }
                        Text(tr("title.goal")) {
                            font_size: 15sp
                            color: DIM
                            soft_wrap: true
                            align: TextAlign::center
                            width: fill
                        }
                        Text(tr("card.start")) {
                            font_size: 15sp
                            font_weight: FontWeight::semibold
                            color: INK
                        }
                        if game.best() > 0 {
                            Text(tr("card.best", best: game.best())) { font_size: 13sp; color: DIM }
                        }
                    }
                }
                if game.phase() == Phase::won {
                    Card {
                        Text(tr("won.title")) {
                            font_size: 30sp
                            font_weight: FontWeight::bold
                            color: EMBER
                        }
                        Text(tr("card.score", score: game.score())) {
                            font_size: 22sp
                            font_weight: FontWeight::semibold
                            color: INK
                        }
                        Text(tr("card.best", best: game.best())) { font_size: 13sp; color: DIM }
                        Text(tr("card.again")) { font_size: 15sp; color: INK }
                    }
                }
                if game.phase() == Phase::lost {
                    Card {
                        Text(tr("lost.title")) {
                            font_size: 30sp
                            font_weight: FontWeight::bold
                            color: HEART
                        }
                        Text(tr("lost.left", left: game.total() - game.found())) {
                            font_size: 15sp
                            color: DIM
                        }
                        Text(tr("card.score", score: game.score())) {
                            font_size: 22sp
                            font_weight: FontWeight::semibold
                            color: INK
                        }
                        Text(tr("card.best", best: game.best())) { font_size: 13sp; color: DIM }
                        Text(tr("card.again")) { font_size: 15sp; color: INK }
                    }
                }
            }
        }
    }
}
