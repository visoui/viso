// Ember Isle, step 3: embers to gather, and a HUD that counts them.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{Bundle, EntityId}
import viso::game::scene::Scene
import viso::game::kit::{Kit, CameraRig, Terrain, Prefab, Model, Atmosphere}
import viso::game::kit::{Finish, Effect, Particle, Sfx}
import viso::input::{InputMap, Key, KeySet, PadButton, PadStick}
import viso::math::{Vec3F32, sin, cos}
import viso::i18n::tr

@derive(Eq, Hash, InputAction)
export enum Act {
    Jump
    Sprint
    TurnLeft
    TurnRight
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
    .move_axes(KeySet::wasd(), PadStick::Left)

@derive(GameTag)
export enum Tag {
    pip
    ember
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

fn at(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
}

// The height of the hills at `(x, z)`.
fn ground(x: F64, z: F64) -> F64 {
    LAND.smooth_at(x, z) as F64
}

// Where Pip starts: on the hill south of the pond.
fn home() -> Vec3F32 {
    at(-8.0, ground(-8.0, 22.0) + 1.5, 22.0)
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
    state pip: Option<EntityId> = Option::None
    state embers: List<EntityId> = []
    @probe state gathered = 0
    @probe state jumps = 0
    // Which way the camera looks, in degrees: 0 along -z.
    state yaw: F64 = 0.0

    @query fn found() -> I64 { gathered }
    @query fn total() -> I64 { EMBERS }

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
        // The sky lit by the same sun, and a light haze that thickens with
        // distance and thins with height.
        kit.sky(at(-0.6, 0.35, 0.7), 0.0)
        let haze = Atmosphere::new(at(0.78, 0.74, 0.72), 0.002f32, 40.0f32, at(0.62, 0.7, 0.86))
        kit.atmosphere(haze.thinning(20.0f32, 0.05f32))
        // Pip: the hero prefab, a character body with its model.
        let id = cx.world.spawn(Bundle::prefab(Prefab::hero).at(home()).tag(Tag::pip))
        pip = Option::Some(id)
        // The embers: floating sensors, each a white-hot core in flames,
        // lighting the ground around it.
        for i in 0..EMBERS {
            let e = cx.world.spawn(Bundle::sensor(at(0.5, 0.5, 0.5))
                .at(spot(i))
                .model(Model::sphere)
                .tag(Tag::ember))
            kit.finish(e, Finish::glow)
            kit.effect(e, Effect::fire)
            kit.light(e, GLOW, 4.0, 8.0)
            embers.push(e)
        }
        camera(kit)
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
        let id = match pip {
            Option::Some(id) => id
            Option::None => { return }
        }
        // The stick's push, turned to the way the camera looks:
        // forward walks away from it.
        let along = input.move_axes().relative_to(-yaw / 57.29578)
        let pace = if input.held(Act::Sprint) { RUN } else { WALK }
        frame.physics.walk(id, along.x * pace, -along.y * pace)
        if input.pressed(Act::Jump) && frame.world.on_floor(id) {
            frame.physics.jump(id, LEAP)
            jumps += 1
        }
    }

    // Pip touching an ember gathers it.
    action collision(event: CollisionEvent) {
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
            kit.burst(Particle::spark, p, 40)
            kit.sound_at(Sfx::coin, p)
        }
    }
}

const INK: Color = #fff8ec
const PANEL: Color = #14182ccc

export component App {
    view {
        Stack {
            width: fill
            height: fill
            GameViewport { width: fill; height: fill; semantics.label: "Ember Isle" }
            // The HUD: a pill in the top left corner, over the game.
            Row {
                stack.align: Alignment2D::top_start
                margin: 18dp
                padding: EdgeInsets { start: 16dp, end: 16dp, top: 8dp, bottom: 8dp }
                corner_radius: 18dp
                background: PANEL
                gap: 8dp
                Text(tr("hud.embers")) { font_size: 15sp; color: #ffb36b }
                Text(tr("hud.count", found: game.found(), total: game.total())) {
                    font_size: 15sp
                    font_weight: FontWeight::semibold
                    color: INK
                }
            }
        }
    }
}
