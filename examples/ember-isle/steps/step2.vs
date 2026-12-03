// Ember Isle, step 2: Pip walks the island with the camera behind,
// sprints, jumps, and turns the camera with Q and E.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId}
import viso::game::scene::Scene
import viso::game::kit::{Kit, CameraRig, Terrain, Prefab, Atmosphere}
import viso::input::{InputMap, Key, KeySet, PadButton, PadStick}
import viso::math::Vec3F32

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

export system Isle implements Startup + FixedUpdate {
    state pip: Option<EntityId> = Option::None
    @probe state jumps = 0
    // Which way the camera looks, in degrees: 0 along -z.
    state yaw: F64 = 0.0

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
        let id = cx.world.spawn(Bundle::prefab(Prefab::hero).at(home()))
        pip = Option::Some(id)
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
}

export component App {
    view {
        GameViewport { width: fill; height: fill; semantics.label: "Ember Isle" }
    }
}
