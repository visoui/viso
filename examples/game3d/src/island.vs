// Starfall Isle: Stormlight. A star broke over the isle at dusk and its
// shards rained across the hills, the village and the old ruins. Pip, the
// island's lamplighter, gathers them before the storm-night swallows the
// island and carries their light to the beacon on the plaza. Mossbacks wake
// and give chase, clockwork Tickers sweep the dark with searchlights, Glooms
// bounce whoever lands on them sky-high, and the old jeep by the plaza runs
// on four sprung wheels. A pulse of starlight knocks crates flying, digs
// through rubble and sends a Mossback home.
//
// The island is a scene: smooth hills baked under a low sun, a river, roads,
// two houses with stairs and rooms, L-system trees and scattered rocks. The
// round runs from dusk into a stormy night: the sky, the fog, the grade and
// the white balance ease toward the dark, the rain and the wind rise, and
// lightning flashes. Pip's lantern is a spot light that casts shadows; the
// shards, braziers, a lantern swinging on a rope and the beacon are lights
// of their own.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{EntityId, Bundle, GameWorld, Cooldown}
import viso::game::physics::{Physics, Shape, JointKind}
import viso::game::scene::Scene
import viso::input::{InputMap, Key, KeySet, PadButton, PadStick}
import viso::game::kit::{Kit, CameraRig, Terrain, Prefab, Model, Particle, Sfx, Wave}
import viso::game::kit::{Atmosphere, Precipitation, Wheels, Sequence, CarveOp, VoxelOp, VoxelShape, HapticSpot}
import viso::math::{Vec3F32, sqrt, atan2, sin, cos, clamp, min, max, abs}

@derive(Eq, Hash, InputAction)
export enum Act {
    Jump
    Board
    Pulse
    Sprint
    Look
    Map
    Pause
    Start
    Restart
    TurnLeft
    TurnRight
}

export const CONTROLS: InputMap<Act> = InputMap::new()
    .key(Key::Space, Act::Jump)
    .pad(PadButton::South, Act::Jump)
    .key(Key::F, Act::Board)
    .pad(PadButton::West, Act::Board)
    .key(Key::X, Act::Pulse)
    .key(Key::K, Act::Pulse)
    .pad(PadButton::East, Act::Pulse)
    .key(Key::ShiftLeft, Act::Sprint)
    .key(Key::ShiftRight, Act::Sprint)
    .pad(PadButton::LeftTrigger, Act::Sprint)
    .key(Key::C, Act::Look)
    .pad(PadButton::DpadUp, Act::Look)
    .key(Key::M, Act::Map)
    .pad(PadButton::DpadDown, Act::Map)
    .key(Key::Escape, Act::Pause)
    .key(Key::P, Act::Pause)
    .pad(PadButton::Start, Act::Pause)
    .key(Key::Enter, Act::Start)
    .pad(PadButton::Select, Act::Start)
    .key(Key::R, Act::Restart)
    .pad(PadButton::North, Act::Restart)
    .key(Key::Q, Act::TurnLeft)
    .key(Key::ArrowLeft, Act::TurnLeft)
    .pad(PadButton::LeftShoulder, Act::TurnLeft)
    .key(Key::E, Act::TurnRight)
    .key(Key::ArrowRight, Act::TurnRight)
    .pad(PadButton::RightShoulder, Act::TurnRight)
    .move_axes(KeySet::wasd(), PadStick::Left)

@derive(GameTag)
export enum Tag {
    pip
    jeep
    shard
    coin
    mossback
    ticker
    villager
    beacon
    gloom
    crate
}

@derive(Eq)
export enum Phase {
    title
    intro
    playing
    paused
    won
    lost
}

// The island: 140 m across, hills up to 12 m, lit by a low sun in the
// south-west whose light the terrain bakes.
const LAND: Terrain = Terrain::hills(140.0, 12.0).seed(7).feature(38.0).sun(Vec3F32::new(-0.55f32, 0.38f32, 0.74f32))

const SHARDS: I64 = 12
const COINS: I64 = 16
const LIVES: I64 = 3
const MOSSBACK_HP: I64 = 3
// Three minutes at 60 ticks a second, dusk to deep night.
const ROUND: I64 = 10800
const WALK: F64 = 6.5
const RUN: F64 = 10.0
const LEAP: F32 = 7.4f32
const BOUNCE: F32 = 13.5f32
// Degrees the camera turns a tick while a turn is held.
const TURN: F64 = 2.0
// How far things are put from the centre, and the river's band to keep out of.
const REACH: F64 = 58.0
const RIVER_NORTH: F64 = -56.0
const RIVER_SOUTH: F64 = -24.0
const PULSE_REACH: F64 = 7.5
// The intro's length in ticks, and the moment the star breaks.
const INTRO: I64 = 560
const STAR_BREAKS: I64 = 96

// Where the round's places are, on the ground plane.
const VILLAGE_A_X: F64 = -28.0
const VILLAGE_A_Z: F64 = 20.0
const VILLAGE_B_X: F64 = -12.0
const VILLAGE_B_Z: F64 = 32.0
const RUINS_X: F64 = 24.0
const RUINS_Z: F64 = 16.0
const MOUND_X: F64 = 28.0
const MOUND_Z: F64 = -12.0
const JEEP_X: F64 = 12.5
const JEEP_Z: F64 = 2.0
const GATE_X: F64 = -12.0
const GATE_Z: F64 = 12.0

const LOOKS: List<String> = ["film", "noir", "ink", "none"]

fn at(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
}

fn rgb(r: F64, g: F64, b: F64) -> Vec3F32 {
    at(r, g, b)
}

fn mix(a: F64, b: F64, t: F64) -> F64 {
    a + (b - a) * t
}

fn mix3(a: Vec3F32, b: Vec3F32, t: F64) -> Vec3F32 {
    at(mix(a.x as F64, b.x as F64, t), mix(a.y as F64, b.y as F64, t), mix(a.z as F64, b.z as F64, t))
}

fn ease(t: F64) -> F64 {
    let c = clamp(t, 0.0, 1.0)
    c * c * (3.0 - 2.0 * c)
}

// The height of the hills at `(x, z)`.
fn ground(x: F64, z: F64) -> F64 {
    LAND.smooth_at(x, z) as F64
}

// The highest of the ground under a square `half` metres about `(x, z)`.
fn footing(x: F64, z: F64, half: F64) -> F64 {
    let mut top = ground(x, z)
    for (dx, dz) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        top = max(top, ground(x + dx * half, z + dz * half))
    }
    top
}

// Whether `(x, z)` is at least `gap` metres from every point of `taken`.
fn clear_of(x: F64, z: F64, taken: List<(F64, F64)>, gap: F64) -> Bool {
    let mut clear = true
    for (tx, tz) in taken {
        if (x - tx) * (x - tx) + (z - tz) * (z - tz) < gap * gap {
            clear = false
        }
    }
    clear
}

fn flat_distance(a: Vec3F32, b: Vec3F32) -> F64 {
    let dx = (a.x - b.x) as F64
    let dz = (a.z - b.z) as F64
    sqrt(dx * dx + dz * dz)
}

fn distance(a: Vec3F32, b: Vec3F32) -> F64 {
    a.sub(b).length() as F64
}

// The camera's heading, in degrees, that looks along a facing.
fn heading(facing: Vec3F32) -> F64 {
    atan2(facing.x as F64, -(facing.z as F64)) * 57.29578
}

// The way from `from` to `to` as a point of the compass, north up the -z axis.
fn compass(from: Vec3F32, to: Vec3F32) -> String {
    let angle = atan2((to.x - from.x) as F64, -((to.z - from.z) as F64)) * 57.29578
    let sector = ((angle + 382.5) as I64 / 45) % 8
    match sector {
        0 => "north"
        1 => "north-east"
        2 => "east"
        3 => "south-east"
        4 => "south"
        5 => "south-west"
        6 => "west"
        _ => "north-west"
    }
}

fn look_title(name: String) -> String {
    match name {
        "film" => "Film"
        "noir" => "Noir"
        "ink" => "Ink"
        _ => "Clean"
    }
}

// The jeep's running gear: all four wheels driven, soft springs for the
// hills, a quick steer.
fn jeep_wheels() -> Wheels {
    Wheels::new().drive("all").engine(11.0, 16.0).steer(34.0).suspension(0.32, 1.9, 0.55).grip(1.6)
}

// The colours of the dusk and of the storm-night.
const DUSK_SKY: Vec3F32 = Vec3F32::new(0.98f32, 0.6f32, 0.42f32)
const NIGHT_SKY: Vec3F32 = Vec3F32::new(0.035f32, 0.05f32, 0.13f32)
const DUSK_FOG: Vec3F32 = Vec3F32::new(0.88f32, 0.55f32, 0.43f32)
const NIGHT_FOG: Vec3F32 = Vec3F32::new(0.05f32, 0.07f32, 0.14f32)
const SHARD_GLOW: Vec3F32 = Vec3F32::new(0.45f32, 0.9f32, 1.0f32)
const FIRE_GLOW: Vec3F32 = Vec3F32::new(1.0f32, 0.55f32, 0.22f32)

export system Starfall implements Startup + FixedUpdate + CollisionListener {
    state mode: Phase = Phase::title
    state pip: Option<EntityId> = Option::None
    state jeep: Option<EntityId> = Option::None
    state beacon: Option<EntityId> = Option::None
    state halo: Option<EntityId> = Option::None
    state lamp: Option<EntityId> = Option::None
    state in_jeep = false
    state jeep_near = false
    state jeep_tipped = 0
    // The plaza's top and the floors of the two houses.
    state plaza: F64 = 0.0
    state floor_a: F64 = 0.0
    state floor_b: F64 = 0.0
    // Where the trees, houses and the rest stand.
    state props: List<(F64, F64)> = []
    state shards: List<EntityId> = []
    state rained = false
    state coins: List<EntityId> = []
    state mossbacks: List<EntityId> = []
    state hp: List<I64> = []
    state dens: List<Vec3F32> = []
    state awake: List<Bool> = []
    state tickers: List<EntityId> = []
    state villagers: List<EntityId> = []
    state glooms: List<EntityId> = []
    state crates: List<EntityId> = []
    state braziers: List<EntityId> = []
    state walls: List<EntityId> = []
    state rubble: List<EntityId> = []
    state flares: List<EntityId> = []
    state points = 0
    state lamps = LIVES
    state left = SHARDS
    state ticks_left = ROUND
    state ticks = 0
    state intro_ticks = 0
    state yaw: F64 = 0.0
    state shield: Cooldown = Cooldown::new(2s)
    state pulse: Cooldown = Cooldown::new(1200ms)
    state bump: Cooldown = Cooldown::new(300ms)
    state celebrate = 0
    state message = ""
    state banner_ticks = 0
    state round = 0
    state look = 0
    state mapping = false
    state indoors = false
    state snowing = false
    // Presentation that decays: the shockwave, the hurt flash, the lightning.
    state shock_ticks = 0
    state hurt_ticks = 0
    state flash = 0
    state thunder_at = 0
    state speed: F64 = 0.0
    // Whether this round's bodies are on the island, whether the round
    // begins once they are, and the ticks until they are dressed.
    state stocked = false
    state starting = false
    state dress_in = 0

    @persist("starfall.best")
    state top_score = 0

    @query fn phase() -> Phase { mode }
    @query fn score() -> I64 { points }
    @query fn best() -> I64 { top_score }
    @query fn lives() -> I64 { lamps }
    @query fn shards_left() -> I64 { left }
    @query fn shards_total() -> I64 { SHARDS }
    @query fn seconds_left() -> I64 { (ticks_left + 59) / 60 }
    @query fn driving() -> Bool { in_jeep }
    @query fn banner() -> String { if banner_ticks > 0 { message } else { "" } }
    @query fn near_jeep() -> Bool { jeep_near }
    @query fn pulse_ready() -> Bool { pulse.ready(ticks) }
    @query fn pulse_charge() -> F64 { 1.0 - (pulse.remaining(ticks) as F64) / 72.0 }
    @query fn night() -> F64 { nightfall() }
    @query fn km_h() -> I64 { (speed * 3.6) as I64 }
    @query fn look_name() -> String { look_title(LOOKS[look]) }
    @query fn map_view() -> Bool { mapping }
    @query fn skippable() -> Bool { mode == Phase::intro }
    // The shockwave a pulse sends across the screen: its strength and how
    // far out its ring has run, a fraction of the screen.
    @query fn shock() -> F32 { if shock_ticks > 0 { (shock_ticks as F32) / 36.0f32 } else { 0.0f32 } }
    @query fn shock_ring() -> F32 { (36.0f32 - (shock_ticks as F32)) / 36.0f32 * 0.9f32 }

    // How far the night has come: 0 at dusk, 1 in the deep of it.
    fn nightfall() -> F64 {
        match mode {
            Phase::title => 0.0
            Phase::intro => 0.0
            _ => clamp(1.0 - (ticks_left as F64) / (ROUND as F64), 0.0, 1.0)
        }
    }

    // How hard the storm blows: it rises a third of the way into the night
    // and clears once the beacon burns.
    fn storminess() -> F64 {
        if mode == Phase::won {
            0.0
        } else {
            ease((nightfall() - 0.3) / 0.25)
        }
    }

    action startup(cx: GameStart) {
        let world = cx.world
        let kit = cx.kit
        plaza = footing(0.0, 0.0, 8.0) + 0.3
        floor_a = footing(VILLAGE_A_X, VILLAGE_A_Z, 6.0) + 0.1
        floor_b = footing(VILLAGE_B_X, VILLAGE_B_Z, 5.5) + 0.1
        let road = plaza - 0.27
        cx.spawn_scene(
            Scene::new()
                .terrain(LAND)
                .river(LAND, at(-72.0, 0.0, -36.0), at(72.0, 0.0, -44.0), 5.0f32, 1.6f32, 3)
                .building(at(VILLAGE_A_X, floor_a, VILLAGE_A_Z), at(11.0, 3.0, 12.0), 2, 3, 5)
                .building(at(VILLAGE_B_X, floor_b, VILLAGE_B_Z), at(9.0, 2.6, 11.0), 1, 2, 9)
                .static_box(at(VILLAGE_A_X, floor_a - 2.05, VILLAGE_A_Z), at(11.4, 4.0, 12.4))
                .static_box(at(VILLAGE_B_X, floor_b - 2.05, VILLAGE_B_Z), at(9.4, 4.0, 11.4))
                .roads([at(0.0, road, 0.0), at(VILLAGE_A_X, road, VILLAGE_A_Z - 8.0), at(VILLAGE_B_X, road, VILLAGE_B_Z - 7.0), at(RUINS_X, road, RUINS_Z), at(MOUND_X, road, MOUND_Z + 6.0), at(JEEP_X, road, JEEP_Z)], 3.2f32, 2)
                .tree(at(10.0, ground(10.0, 13.0), 13.0), 9.0f32, 3)
                .tree(at(-9.0, ground(-9.0, -14.0), -14.0), 11.0f32, 8)
                .tree(at(-36.0, ground(-36.0, 6.0), 6.0), 10.0f32, 21)
                .tree(at(36.0, ground(36.0, 30.0), 30.0), 12.0f32, 5)
                .tree(at(6.0, ground(6.0, -22.0), -22.0), 8.0f32, 13)
                .scatter(Prefab::tree, at(0.0, 0.0, 0.0), at(120.0, 0.0, 120.0), 70, 12, 90.0f32)
                .scatter(Prefab::rock, at(0.0, 0.0, 0.0), at(120.0, 0.0, 120.0), 60, 4, 70.0f32)
        )
        // The sea around the island holds nothing up.
        world.spawn(Bundle::sensor(at(600.0, 0.4, 600.0)).at(at(0.0, -0.25, 0.0)).model(Model::water))
        // The plaza: a stone platform over the hilltop, the beacon at its heart.
        world.spawn(Bundle::block(at(17.0, 8.0, 17.0)).at(at(0.0, plaza - 4.0, 0.0)).model(Model::brick))
        let b = world.spawn(Bundle::prefab(Prefab::goal).at(at(0.0, plaza + 1.5, 0.0)).tag(Tag::beacon))
        beacon = Option::Some(b)
        kit.light(b, FIRE_GLOW, 3.0, 8.0)
        let mut taken: List<(F64, F64)> = [(0.0, 0.0), (JEEP_X, JEEP_Z), (VILLAGE_A_X, VILLAGE_A_Z), (VILLAGE_B_X, VILLAGE_B_Z), (RUINS_X, RUINS_Z), (MOUND_X, MOUND_Z), (GATE_X, GATE_Z)]
        // Braziers at the plaza's corners, lit as the shards come home.
        braziers = []
        for (x, z) in [(-7.0, -7.0), (7.0, -7.0), (7.0, 7.0), (-7.0, 7.0)] {
            braziers.push(world.spawn(Bundle::block(at(0.9, 1.1, 0.9)).at(at(x, plaza + 0.55, z)).model(Model::barrel)))
        }
        // Banners on poles about the plaza, blowing in the wind.
        for (x, z, r, g, bl) in [(0.0, -8.0, 0.95, 0.72, 0.18), (8.0, 0.0, 0.16, 0.72, 0.7), (0.0, 8.0, 0.78, 0.12, 0.16), (-8.0, 0.0, 0.46, 0.24, 0.8)] {
            world.spawn(Bundle::block(at(0.18, 5.2, 0.18)).at(at(x, plaza + 2.6, z)).model(Model::bark))
            let top = world.spawn(Bundle::block(at(0.1, 0.1, 0.1)).decor().model(Model::hidden).at(at(x, plaza + 5.0, z + 0.12)))
            kit.cloth(top, 1.3, 2.6, rgb(r, g, bl))
        }
        // A lantern swinging on a rope from a gantry.
        let gx = -4.5
        let gz = 4.0
        for dx in [-1.8, 1.8] {
            world.spawn(Bundle::block(at(0.3, 4.8, 0.3)).at(at(gx + dx, plaza + 2.4, gz)).model(Model::bark))
        }
        world.spawn(Bundle::block(at(4.0, 0.3, 0.3)).at(at(gx, plaza + 4.75, gz)).model(Model::bark))
        let hook = world.spawn(Bundle::fixed(Shape::cuboid(at(0.2, 0.2, 0.2))).at(at(gx, plaza + 4.5, gz)).model(Model::hidden))
        let lantern = world.spawn(Bundle::rigid(Shape::ball(0.28f32)).density(6.0f32).at(at(gx + 1.2, plaza + 2.6, gz)).model(Model::sphere))
        kit.rope(hook, lantern, 8, 0.05, rgb(0.55, 0.42, 0.25))
        kit.light(lantern, FIRE_GLOW, 5.0, 9.0)
        lamp = Option::Some(lantern)
        // A carousel turning on a motor, its posts welded to the deck.
        let deck = world.spawn(Bundle::rigid(Shape::cuboid(at(4.6, 0.3, 4.6))).density(30.0f32).at(at(4.2, plaza + 0.2, -4.2)).model(Model::floor))
        world.spawn(Bundle::pin(JointKind::hinge, deck).at(at(4.2, plaza + 0.2, -4.2)).axis(at(0.0, 1.0, 0.0)).motor(40.0f32, 9000.0f32))
        for (dx, dz) in [(-1.6, -1.6), (1.6, -1.6), (1.6, 1.6), (-1.6, 1.6)] {
            let post = world.spawn(Bundle::rigid(Shape::cuboid(at(0.3, 1.6, 0.3))).density(20.0f32).at(at(4.2 + dx, plaza + 1.15, -4.2 + dz)).model(Model::capsule))
            world.spawn(Bundle::joint(JointKind::weld, deck, post))
        }
        // The village gate swings on a sprung hinge.
        let gy = ground(GATE_X, GATE_Z)
        world.spawn(Bundle::block(at(0.4, 2.8, 0.4)).at(at(GATE_X - 1.75, gy + 1.4, GATE_Z)).model(Model::bark))
        world.spawn(Bundle::block(at(0.4, 2.8, 0.4)).at(at(GATE_X + 1.75, gy + 1.4, GATE_Z)).model(Model::bark))
        let gate = world.spawn(Bundle::rigid(Shape::cuboid(at(3.0, 2.0, 0.2))).density(40.0f32).at(at(GATE_X, gy + 1.15, GATE_Z)).model(Model::floor))
        world.spawn(Bundle::pin(JointKind::hinge, gate).at(at(GATE_X - 1.5, gy + 1.15, GATE_Z)).axis(at(0.0, 1.0, 0.0)).limits(-110.0f32, 110.0f32).spring(1.2f32, 0.7f32))
        // The ruins: three walls with arches cut through them.
        let ry = ground(RUINS_X, RUINS_Z)
        walls = []
        for (dx, dz, turn) in [(0.0, -4.0, 0.0), (-4.0, 0.0, 90.0), (4.0, 1.0, 90.0)] {
            let w = world.spawn(Bundle::prefab(Prefab::wall).at(at(RUINS_X + dx, ry + 1.2, RUINS_Z + dz)).turn(at(0.0, 1.0, 0.0), turn as F32))
            walls.push(w)
            kit.carve(w, CarveOp::subtract, Model::cube, at(RUINS_X + dx, ry + 0.6, RUINS_Z + dz), at(1.4, 2.2, 1.4))
            kit.carve(w, CarveOp::subtract, Model::sphere, at(RUINS_X + dx, ry + 1.7, RUINS_Z + dz), at(1.4, 1.4, 1.4))
        }
        // Chimney smoke from the houses.
        for (x, y, z) in [(VILLAGE_A_X + 3.0, floor_a + 9.4, VILLAGE_A_Z + 2.0), (VILLAGE_B_X + 2.0, floor_b + 5.6, VILLAGE_B_Z)] {
            let chimney = world.spawn(Bundle::block(at(0.6, 1.4, 0.6)).at(at(x, y, z)).model(Model::brick))
            kit.emit(chimney, Particle::smoke)
        }
        // Flares for the fireworks, out of sight until the beacon burns.
        flares = []
        for i in 0..3 {
            flares.push(world.spawn(Bundle::sensor(at(0.2, 0.2, 0.2)).decor().model(Model::hidden).at(at((i as F64) * 2.0, -40.0, 0.0))))
        }
        // The rubble mound is a voxel field of its own.
        kit.voxels(0.4, -60.0)
        props = taken
        kit.post("temporal")
        kit.quality("high")
        kit.gpu_cull(true)
        kit.occlusion_culling(true)
        kit.detail(1.0f32)
        kit.sound_occlusion("statics")
        kit.voices(48)
        kit.volume("sfx", 0.9)
        apply_look(kit)
        weather(kit)
        kit.camera(CameraRig::fixed(at(40.0, 34.0, 70.0), at(0.0, plaza, 0.0)).fov(50.0))
    }

    // The centre of a spot at least `inner` metres from the island's centre
    // and `gap` from every point of `taken`, out of the river and above the sea.
    action spot(world: GameWorld, taken: List<(F64, F64)>, inner: F64, gap: F64) -> (F64, F64) {
        let mut found = (inner + 1.0, 4.0)
        let mut tries = 0
        while tries < 60 {
            let x = (world.random() * 2.0 - 1.0) * REACH
            let z = (world.random() * 2.0 - 1.0) * REACH
            let r = x * x + z * z
            if r >= inner * inner && r <= REACH * REACH && (z < RIVER_NORTH || z > RIVER_SOUTH) && clear_of(x, z, taken, gap) {
                if ground(x, z) > 0.9 {
                    found = (x, z)
                    tries = 1000
                }
            }
            tries += 1
        }
        found
    }

    // Everything a round starts over: Pip and the jeep, the coins, the
    // shards hidden in the houses, the ruins and the rubble, the Mossbacks at
    // their dens, the Tickers, the Glooms, the villagers and the crates.
    action populate(world: GameWorld, kit: Kit) {
        let mut taken = props
        pip = Option::Some(spawn_pip(world, at(0.0, plaza + 1.0, 6.0)))
        halo = Option::Some(world.spawn(Bundle::kinematic(Shape::ball(0.05f32)).decor().model(Model::hidden).at(at(0.0, plaza + 2.4, 6.0))))
        spawn_jeep(world, kit, at(JEEP_X, ground(JEEP_X, JEEP_Z) + 1.4, JEEP_Z))
        in_jeep = false
        jeep_near = false
        shards = []
        rained = false
        // Shards that fell indoors, in the ruins and into the rubble.
        for (x, y, z) in [(VILLAGE_A_X + 2.5, floor_a + 3.7, VILLAGE_A_Z + 2.5), (VILLAGE_B_X + 2.2, floor_b + 0.7, VILLAGE_B_Z + 2.0), (RUINS_X, ground(RUINS_X, RUINS_Z) + 0.8, RUINS_Z), (MOUND_X, ground(MOUND_X, MOUND_Z) + 1.1, MOUND_Z)] {
            let s = world.spawn(Bundle::sensor(at(0.8, 0.8, 0.8)).at(at(x, y, z)).model(Model::gem).tag(Tag::shard))
            kit.light(s, SHARD_GLOW, 3.5, 6.0)
            shards.push(s)
        }
        // The rubble over the last of them.
        let my = ground(MOUND_X, MOUND_Z)
        rubble = []
        rubble.push(kit.voxel(VoxelOp::add, VoxelShape::sphere, at(MOUND_X, my + 0.4, MOUND_Z), at(7.5, 5.0, 7.5), 2))
        rubble.push(kit.voxel(VoxelOp::add, VoxelShape::sphere, at(MOUND_X + 2.4, my + 0.2, MOUND_Z - 1.6), at(4.0, 3.0, 4.0), 7))
        rubble.push(kit.voxel(VoxelOp::paint, VoxelShape::box, at(MOUND_X, my + 2.6, MOUND_Z), at(9.0, 1.2, 9.0), 4))
        coins = []
        for i in 0..COINS {
            let (x, z) = spot(world, taken, 7.0, 3.0)
            taken.push((x, z))
            coins.push(world.spawn(Bundle::character(at(0.6, 0.6, 0.6)).at(at(x, ground(x, z) + 1.2, z)).model(Model::coin).tag(Tag::coin)))
        }
        mossbacks = []
        hp = []
        dens = []
        awake = []
        for (x, z) in [(44.0, 34.0), (-46.0, 42.0), (-44.0, -12.0), (46.0, -16.0)] {
            let den = at(x, ground(x, z) + 1.2, z)
            let m = world.spawn(Bundle::prefab(Prefab::monster).at(den).tag(Tag::mossback))
            mossbacks.push(m)
            hp.push(MOSSBACK_HP)
            dens.push(den)
            awake.push(false)
        }
        tickers = []
        for (x, z) in [(RUINS_X + 8.0, RUINS_Z + 8.0), (VILLAGE_A_X + 10.0, VILLAGE_A_Z - 10.0)] {
            let t = world.spawn(Bundle::prefab(Prefab::hero).model(Model::robot).at(at(x, ground(x, z) + 1.2, z)).tag(Tag::ticker))
            kit.light(t, rgb(1.0, 0.18, 0.12), 14.0, 16.0)
            tickers.push(t)
        }
        glooms = []
        for (x, z) in [(14.0, -16.0), (-16.0, -14.0), (32.0, 4.0)] {
            glooms.push(world.spawn(Bundle::character(at(1.3, 1.1, 1.3)).at(at(x, ground(x, z) + 1.0, z)).model(Model::hidden).tag(Tag::gloom)))
        }
        villagers = []
        for (x, z) in [(-20.0, 14.0), (-7.0, 9.0), (14.0, -6.0)] {
            villagers.push(world.spawn(Bundle::prefab(Prefab::villager).at(at(x, ground(x, z) + 1.0, z)).tag(Tag::villager)))
        }
        // A stack of crates beside the beacon, four rows high.
        crates = []
        let mut row = 0
        for n in [4, 3, 2, 1] {
            for i in 0..n {
                let x = 2.6 + (i as F64) * 0.95 + (row as F64) * 0.475
                crates.push(world.spawn(Bundle::rigid(Shape::cuboid(at(0.9, 0.9, 0.9))).density(12.0f32).friction(0.7f32).at(at(x, plaza + 0.46 + (row as F64) * 0.92, 4.6)).model(Model::floor).tag(Tag::crate)))
            }
            row += 1
        }
        for (x, z) in [(-6.2, -4.6), (-6.9, -3.6), (-5.8, -3.2)] {
            crates.push(world.spawn(Bundle::rigid(Shape::cuboid(at(0.8, 1.0, 0.8))).density(14.0f32).at(at(x, plaza + 0.52, z)).model(Model::barrel).tag(Tag::crate)))
        }
        points = 0
        lamps = LIVES
        left = SHARDS
        ticks_left = ROUND
        shield = Cooldown::new(2s)
        pulse = Cooldown::new(1200ms)
        celebrate = 0
        banner_ticks = 0
        mapping = false
        indoors = false
        dress_in = 2
        round += 1
    }

    // What needs its bodies placed first: the Glooms' jelly, the names over
    // the villagers, the Mossbacks' health bars, the lantern's light.
    action dress(kit: Kit) {
        for g in glooms {
            kit.jelly(g, 0.75, rgb(0.25, 0.95, 0.55))
        }
        for (i, v) in villagers.enumerate() {
            let name = match i {
                0 => "Wren"
                1 => "Old Bram"
                _ => "Tilly"
            }
            kit.label(v, name, 2.2, 13.0, rgb(1.0, 0.92, 0.75))
        }
        for m in mossbacks {
            kit.bar(m, 2.0, 1.0, rgb(0.95, 0.3, 0.3))
        }
        match pip {
            Option::Some(id) => lantern(kit, id)
            Option::None => {}
        }
        match halo {
            Option::Some(h) => kit.light(h, FIRE_GLOW, 2.2, 7.0)
            Option::None => {}
        }
    }

    // Pip's lantern: a spot light thrown ahead that casts shadows.
    action lantern(kit: Kit, id: EntityId) {
        kit.light(id, rgb(1.0, 0.86, 0.62), 18.0, 22.0)
        kit.cone(id, at(0.0, -0.45, -1.0), 22.0, 42.0)
    }

    // The jeep on its four sprung wheels.
    action spawn_jeep(world: GameWorld, kit: Kit, to: Vec3F32) {
        let car = world.spawn(Bundle::rigid(Shape::cuboid(at(1.9, 1.0, 3.6))).density(180.0f32).friction(0.6f32).at(to).model(Model::car).tag(Tag::jeep))
        kit.vehicle(car, jeep_wheels())
        jeep = Option::Some(car)
        jeep_tipped = 0
    }

    action spawn_pip(world: GameWorld, to: Vec3F32) -> EntityId {
        world.spawn(Bundle::prefab(Prefab::hero).at(to).tag(Tag::pip))
    }

    // The shards the star rains down, falling out of the sky over the hills.
    action rain_shards(world: GameWorld, kit: Kit) {
        if rained {
            return
        }
        rained = true
        let mut taken = props
        for i in 0..(SHARDS - 4) {
            let (x, z) = spot(world, taken, 14.0, 9.0)
            taken.push((x, z))
            let h = ground(x, z) + 22.0 + (i as F64) * 2.2
            let s = world.spawn(Bundle::character(at(0.8, 0.8, 0.8)).at(at(x, h, z)).model(Model::gem).tag(Tag::shard))
            kit.emit(s, Particle::trail)
            kit.light(s, SHARD_GLOW, 3.5, 6.0)
            shards.push(s)
        }
    }

    // Removes everything `populate` made.
    action clear(world: GameWorld, kit: Kit) {
        for list in [shards, coins, mossbacks, tickers, villagers, glooms, crates] {
            for id in list {
                if world.is_alive(id) {
                    kit.stop_emit(id)
                    kit.drop_soft(id)
                    world.despawn(id)
                }
            }
        }
        for one in [pip, jeep, halo] {
            match one {
                Option::Some(id) => {
                    if world.is_alive(id) {
                        kit.stop_emit(id)
                        world.despawn(id)
                    }
                }
                Option::None => {}
            }
        }
        for edit in rubble {
            if world.is_alive(edit) {
                world.despawn(edit)
            }
        }
        rubble = []
        pip = Option::None
        jeep = Option::None
        halo = Option::None
        match beacon {
            Option::Some(id) => {
                kit.stop_emit(id)
                kit.light(id, FIRE_GLOW, 3.0, 8.0)
            }
            Option::None => {}
        }
        for b in braziers {
            kit.stop_emit(b)
            kit.unlight(b)
        }
        for f in flares {
            kit.unlight(f)
        }
    }

    // Wakes the island: the Mossbacks give chase, the Tickers march, the
    // Glooms and the villagers stroll.
    action wake(kit: Kit) {
        for m in mossbacks {
            kit.chase(m, Tag::pip, 14.0, 3.8)
        }
        let routes = [
            [at(RUINS_X + 8.0, 0.0, RUINS_Z + 8.0), at(RUINS_X - 8.0, 0.0, RUINS_Z + 8.0), at(RUINS_X - 8.0, 0.0, RUINS_Z - 8.0), at(RUINS_X + 8.0, 0.0, RUINS_Z - 8.0)],
            [at(VILLAGE_A_X + 10.0, 0.0, VILLAGE_A_Z - 10.0), at(VILLAGE_A_X - 6.0, 0.0, VILLAGE_A_Z - 10.0), at(VILLAGE_B_X + 8.0, 0.0, VILLAGE_B_Z - 8.0)],
        ]
        for (i, t) in tickers.enumerate() {
            match routes.get(i) {
                Option::Some(route) => kit.patrol(t, route, 2.4)
                Option::None => {}
            }
        }
        for g in glooms {
            kit.wander(g, 7.0, 1.6, 1s)
        }
        for v in villagers {
            kit.wander(v, 5.0, 1.2, 2s)
        }
    }

    // Stills everyone the island moves.
    action hush(kit: Kit) {
        for list in [mossbacks, tickers, villagers, glooms] {
            for id in list {
                kit.idle(id)
            }
        }
    }

    // The current look, and the touches that go over it.
    action apply_look(kit: Kit) {
        let name = LOOKS[look]
        kit.look(name)
        kit.post("temporal")
        if name == "none" {
            kit.tone_curve("agx")
            kit.vignette(0.18f32)
        } else if name == "film" {
            kit.tone_curve("agx")
            kit.vignette(0.32f32)
            kit.film_grain(0.025f32)
        }
        focus(kit)
    }

    // Depth of field on the title and end screens, sharp in play.
    action focus(kit: Kit) {
        match mode {
            Phase::title => kit.focus(36.0f32, 16.0f32, 0.004f32)
            Phase::won => kit.focus(24.0f32, 12.0f32, 0.004f32)
            Phase::lost => kit.focus(26.0f32, 10.0f32, 0.006f32)
            Phase::paused => kit.focus(12.0f32, 3.0f32, 0.008f32)
            _ => kit.focus(10.0f32, 2.0f32, 0.0f32)
        }
    }

    // The sky, the fog and the grade at this hour of the night, the storm's
    // rain and wind, and the decaying flashes over them.
    action weather(kit: Kit) {
        let n = ease(nightfall())
        let storm = storminess()
        let lit = (flash as F64) / 8.0
        let sky = mix3(DUSK_SKY, NIGHT_SKY, n)
        let fog = mix3(DUSK_FOG, NIGHT_FOG, n)
        let density = 0.0035 + 0.006 * n + 0.012 * storm
        kit.atmosphere(Atmosphere::new(mix3(fog, rgb(0.8, 0.85, 1.0), lit), density as F32, 26.0f32, mix3(sky, rgb(0.75, 0.82, 1.0), lit)).thinning(14.0f32, 0.08f32))
        let saturation = if LOOKS[look] == "noir" { 0.0 } else { 1.08 - 0.28 * n }
        let hurt = (hurt_ticks as F64) / 30.0
        kit.grade((0.1 - 2.6 * n - 0.35 * storm + 2.2 * lit) as F32, (1.04 + 0.14 * n) as F32, saturation as F32)
        kit.white_balance((0.38 - 0.85 * n) as F32, (0.05 - 0.08 * n) as F32)
        kit.glow_tint(mix3(rgb(1.0, 0.82, 0.62), rgb(0.7, 0.85, 1.0), n))
        kit.aberration((0.05 * hurt + 0.025 * ((shock_ticks as F64) / 36.0)) as F32)
        kit.fade(rgb(0.85, 0.9, 1.0), (0.45 * lit) as F32)
        kit.zoom((1.0 + 0.05 * ((shock_ticks as F64) / 36.0)) as F32)
        kit.motion_blur((if in_jeep { clamp(speed / 18.0, 0.0, 1.0) * 0.55 } else { 0.0 }) as F32)
        if snowing {
            kit.precipitation(Precipitation::new(0.0f32, (0.2 + 0.7 * storm) as F32, 18.0f32))
        } else {
            kit.precipitation(Precipitation::rain((0.9 * storm) as F32))
        }
        kit.wind(at(1.5 + 9.0 * storm, 0.0, 0.8 + 3.5 * storm))
    }

    action title_camera(kit: Kit) {
        match pip {
            Option::Some(id) => kit.camera(CameraRig::follow(id).distance(36.0).pitch(-20.0).yaw(yaw).lag(0.6).fov(48.0))
            Option::None => {}
        }
    }

    action end_camera(kit: Kit) {
        let target = if mode == Phase::won { beacon } else { pip }
        match target {
            Option::Some(id) => kit.camera(CameraRig::follow(id).distance(if mode == Phase::won { 24.0 } else { 26.0 }).pitch(-14.0).yaw(yaw).lag(0.8).fov(52.0))
            Option::None => {}
        }
    }

    action play_camera(kit: Kit) {
        let body = if in_jeep { jeep } else { pip }
        match body {
            Option::Some(id) => {
                if mapping {
                    kit.camera(CameraRig::top_down(id).distance(80.0).yaw(yaw).lag(0.3).fov(50.0))
                } else if in_jeep {
                    kit.camera(CameraRig::third_person(id).distance(10.0).height(2.8).pitch(-14.0).lag(0.25).fov(62.0))
                } else {
                    kit.camera(CameraRig::follow(id).distance(11.5).pitch(-24.0).yaw(yaw).lag(0.18).fov(55.0))
                }
            }
            Option::None => {}
        }
    }

    action announce(text: String) {
        message = text
        banner_ticks = 170
    }

    // The intro: the star breaks over the island and its shards rain down,
    // then the camera comes down to Pip.
    action intro(frame: FixedFrame) {
        mode = Phase::intro
        intro_ticks = 0
        let kit = frame.kit
        match pip {
            Option::Some(id) => kit.cast("pip", id)
            Option::None => {}
        }
        match beacon {
            Option::Some(id) => kit.cast("beacon", id)
            Option::None => {}
        }
        let p = plaza
        kit.sequence(
            Sequence::new()
                .fade(0.0, 0.05, rgb(0.0, 0.0, 0.0), 1.0)
                .fade(0.2, 1.6, rgb(0.0, 0.0, 0.0), 0.0)
                .bars(0.0, 0.8, 0.11)
                .cut(0.0, at(70.0, 48.0, 78.0), at(0.0, p + 8.0, 0.0))
                .fov(52.0)
                .say(0.5, 2.6, "Dusk on Starfall Isle. Then the star broke…")
                .sound(1.55, Sfx::explode)
                .shake(1.6, 0.6, 1.1)
                .debris(1.6, at(0.0, p + 34.0, 0.0), 120, 0.35, 12.0, SHARD_GLOW)
                .shot(4.2, at(-58.0, 26.0, 52.0), at(-20.0, p, 20.0))
                .say(3.4, 2.8, "Its shards rained over the hills, the village and the ruins.")
                .shot(6.4, at(30.0, p + 10.0, -34.0), at(MOUND_X, p, MOUND_Z))
                .shot_on(8.6, "pip", at(4.5, 2.6, 7.5), at(0.0, 1.2, 0.0))
                .say(6.5, 2.6, "Gather every shard before the storm-night, Pip!")
                .bars(8.4, 0.8, 0.0)
                .blend(0.0, 0.9)
                .end(9.3)
        )
        apply_look(kit)
    }

    action begin(frame: FixedFrame) {
        mode = Phase::playing
        rain_shards(frame.world, frame.kit)
        wake(frame.kit)
        play_camera(frame.kit)
        apply_look(frame.kit)
        frame.kit.letterbox(0.0f32)
        frame.kit.fade(rgb(0.0, 0.0, 0.0), 0.0f32)
        frame.kit.sound(Sfx::powerup)
        announce("Gather the star shards before the night swallows the isle!")
    }

    // Clears the island; the next tick brings the new round's bodies and
    // begins it.
    action restart(frame: FixedFrame) {
        clear(frame.world, frame.kit)
        stocked = false
        starting = true
        yaw = 0.0
        if LOOKS[look] == "noir" {
            look = 0
        }
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1
        let kit = frame.kit
        if !stocked {
            populate(frame.world, kit)
            stocked = true
            if !starting {
                title_camera(kit)
            }
            return
        }
        // A restarted round begins the tick after its bodies come, the
        // shards raining at once.
        if starting {
            starting = false
            mode = Phase::title
            begin(frame)
            return
        }
        if dress_in > 0 {
            dress_in -= 1
            if dress_in == 0 {
                dress(kit)
            }
        }
        let input = frame.input
        if banner_ticks > 0 {
            banner_ticks -= 1
        }
        if shock_ticks > 0 {
            shock_ticks -= 1
        }
        if hurt_ticks > 0 {
            hurt_ticks -= 1
        }
        if flash > 0 {
            flash -= 1
        }
        if input.pressed(Act::Look) {
            look = (look + 1) % 4
            apply_look(kit)
            kit.sound(Sfx::click)
            announce("Look: {look_title(LOOKS[look])}")
        }
        match mode {
            Phase::title => {
                yaw += 0.12
                title_camera(kit)
                hop(frame.world, frame.physics)
                if input.pressed(Act::Start) || input.pressed(Act::Jump) {
                    yaw = 0.0
                    intro(frame)
                }
            }
            Phase::intro => {
                intro_ticks += 1
                hop(frame.world, frame.physics)
                if intro_ticks == STAR_BREAKS {
                    rain_shards(frame.world, kit)
                }
                if intro_ticks >= INTRO {
                    begin(frame)
                } else if intro_ticks > 10 && (input.pressed(Act::Start) || input.pressed(Act::Jump)) {
                    kit.skip_sequence()
                    begin(frame)
                }
            }
            Phase::playing => {
                if input.pressed(Act::Pause) {
                    mode = Phase::paused
                    hush(kit)
                    focus(kit)
                    kit.sound(Sfx::click)
                } else {
                    play(frame)
                }
            }
            Phase::paused => {
                if input.pressed(Act::Pause) || input.pressed(Act::Start) {
                    mode = Phase::playing
                    wake(kit)
                    focus(kit)
                    kit.sound(Sfx::click)
                } else if input.pressed(Act::Restart) {
                    restart(frame)
                }
            }
            Phase::won => {
                if celebrate > 0 {
                    celebrate -= 1
                    fireworks(frame)
                }
                yaw += 0.25
                end_camera(kit)
                if celebrate < 300 && (input.pressed(Act::Start) || input.pressed(Act::Jump) || input.pressed(Act::Restart)) {
                    restart(frame)
                }
            }
            Phase::lost => {
                yaw += 0.2
                end_camera(kit)
                if input.pressed(Act::Start) || input.pressed(Act::Jump) || input.pressed(Act::Restart) {
                    restart(frame)
                }
            }
        }
        if ticks % 3 == 0 {
            weather(kit)
        }
        if ticks % 30 == 0 {
            relight(frame.world, kit)
        }
    }

    // The lamps burn brighter against the dark as the night comes on, so
    // they hold their own as the sky and the sun's light fade.
    action relight(world: GameWorld, kit: Kit) {
        let boost = 1.0 + 6.0 * ease(nightfall())
        match pip {
            Option::Some(id) => {
                if world.is_alive(id) && dress_in == 0 {
                    kit.light(id, rgb(1.0, 0.86, 0.62), 18.0 * boost, 22.0)
                    let facing = kit.facing(id)
                    kit.cone(id, Vec3F32::new(facing.x, -0.45f32, facing.z), 22.0, 42.0)
                }
            }
            Option::None => {}
        }
        match halo {
            Option::Some(h) => {
                if !in_jeep {
                    kit.light(h, FIRE_GLOW, 2.2 * boost, 7.0)
                }
            }
            Option::None => {}
        }
        match lamp {
            Option::Some(l) => kit.light(l, FIRE_GLOW, 5.0 * boost, 9.0)
            Option::None => {}
        }
        if in_jeep {
            match jeep {
                Option::Some(car) => kit.light(car, rgb(1.0, 0.95, 0.8), 20.0 * boost, 26.0)
                Option::None => {}
            }
        }
        for s in shards {
            kit.light(s, SHARD_GLOW, 3.5 * boost, 6.0)
        }
        let found = SHARDS - left
        for (i, b) in braziers.enumerate() {
            if (i + 1) * 3 <= found {
                kit.light(b, FIRE_GLOW, 10.0 * boost, 14.0)
            }
        }
        for t in tickers {
            kit.light(t, rgb(1.0, 0.18, 0.12), 14.0 * boost, 16.0)
        }
        if left == 0 {
            match beacon {
                Option::Some(b) => kit.light(b, FIRE_GLOW, (if mode == Phase::won { 40.0 } else { 16.0 }) * boost, if mode == Phase::won { 50.0 } else { 24.0 })
                Option::None => {}
            }
        }
    }

    // One tick of a round in play.
    action play(frame: FixedFrame) {
        let world = frame.world
        let kit = frame.kit
        let input = frame.input
        ticks_left -= 1
        if ticks_left <= 600 && ticks_left > 0 && ticks_left % 60 == 0 {
            kit.beep(Wave::square, 880.0, 660.0, 0.08)
        }
        if ticks_left <= 0 {
            ticks_left = 0
            finish(world, frame.physics, kit, false)
            return
        }
        if input.pressed(Act::Map) {
            mapping = !mapping
            play_camera(kit)
        }
        let turn = (if input.held(Act::TurnRight) { 1.0 } else { 0.0 }) - (if input.held(Act::TurnLeft) { 1.0 } else { 0.0 })
        if turn != 0.0 && (!in_jeep || mapping) {
            yaw += turn * TURN
            play_camera(kit)
        }
        let axes = input.move_axes()
        if in_jeep {
            drive(frame, axes.y as F64, axes.x as F64)
        } else {
            walk(frame)
        }
        if input.pressed(Act::Pulse) && pulse.ready(frame.tick()) {
            burst(frame)
        }
        rouse(frame)
        hop(world, frame.physics)
        sweep(kit)
        storm(frame)
        if !shield.ready(frame.tick()) && shield.remaining(frame.tick()) == 1 {
            match pip {
                Option::Some(id) => kit.stop_emit(id)
                Option::None => {}
            }
        }
    }

    // Pip on foot: walking the way the camera looks, sprinting, jumping, the
    // lantern turned the way Pip faces, footsteps, the halo following.
    action walk(frame: FixedFrame) {
        let world = frame.world
        let kit = frame.kit
        let input = frame.input
        match pip {
            Option::Some(id) if world.is_alive(id) => {
                let along = input.move_axes().relative_to(-yaw / 57.29578)
                let pace = if input.held(Act::Sprint) { RUN } else { WALK }
                frame.physics.walk(id, (along.x as F64 * pace) as F32, (-along.y as F64 * pace) as F32)
                let here = world.position(id)
                let moving = input.move_axes().length() > 0.1f32
                if input.pressed(Act::Jump) && world.on_floor(id) {
                    frame.physics.jump(id, LEAP)
                    kit.sound(Sfx::jump)
                    kit.burst(Particle::dust, here.sub(Vec3F32::new(0.0f32, 0.85f32, 0.0f32)), 10)
                }
                if moving && world.on_floor(id) && ticks % (if input.held(Act::Sprint) { 14 } else { 20 }) == 0 {
                    kit.sound_on(id, Sfx::step)
                }
                if ticks % 2 == 0 {
                    let facing = kit.facing(id)
                    kit.cone(id, Vec3F32::new(facing.x, -0.45f32, facing.z), 22.0, 42.0)
                }
                match halo {
                    Option::Some(h) => frame.physics.teleport(h, here.add(Vec3F32::new(0.0f32, 1.4f32, 0.0f32)))
                    Option::None => {}
                }
                jeep_near = match jeep {
                    Option::Some(car) => flat_distance(here, world.position(car)) < 3.6
                    Option::None => false
                }
                // Up on the peaks it snows; under a roof it echoes.
                let high = (here.y as F64) > 9.0
                if high != snowing {
                    snowing = high
                    weather(kit)
                }
                if ticks % 15 == 0 {
                    let roofed = match frame.physics.raycast(here.add(Vec3F32::new(0.0f32, 1.2f32, 0.0f32)), here.add(Vec3F32::new(0.0f32, 14.0f32, 0.0f32))) {
                        Option::Some(_) => true
                        Option::None => false
                    }
                    if roofed != indoors {
                        indoors = roofed
                        if indoors {
                            kit.reverb(0.5, 1.8)
                        } else {
                            kit.reverb(0.12, 0.7)
                        }
                    }
                }
                if input.pressed(Act::Board) && jeep_near {
                    board_jeep(frame, id)
                } else if here.y < -1.2f32 {
                    // A splash, and Pip swims back to the plaza.
                    kit.beep(Wave::noise, 900.0, 200.0, 0.35)
                    kit.burst(Particle::spark, here, 20)
                    frame.physics.teleport(id, at(0.0, plaza + 1.0, 6.0))
                    hurt(world, frame.physics, kit, frame.tick())
                }
            }
            _ => {}
        }
    }

    // At the wheel: throttle and steer through the wheels, the speed felt
    // through the blur, a jeep rolled onto its side set back on its wheels.
    action drive(frame: FixedFrame, throttle: F64, steer: F64) {
        let world = frame.world
        let kit = frame.kit
        match jeep {
            Option::Some(car) => {
                kit.drive(car, throttle, steer)
                let v = world.velocity(car)
                speed = sqrt((v.x * v.x + v.z * v.z) as F64)
                let here = world.position(car)
                let up = frame.physics.rotation(car).rotate(Vec3F32::new(0.0f32, 1.0f32, 0.0f32))
                jeep_tipped = if up.y < 0.4f32 { jeep_tipped + 1 } else { 0 }
                if speed > 12.0 && ticks % 4 == 0 {
                    kit.burst(Particle::dust, here.sub(Vec3F32::new(0.0f32, 0.5f32, 0.0f32)), 3)
                }
                if frame.input.pressed(Act::Board) {
                    leave_jeep(world, frame.physics, kit, car)
                } else if here.y < -1.0f32 || jeep_tipped > 50 {
                    // Into the sea or on its roof: the jeep is set back on
                    // its wheels where it was, or at the plaza.
                    let back = if here.y < -1.0f32 { at(JEEP_X, ground(JEEP_X, JEEP_Z) + 1.4, JEEP_Z) } else { here.add(Vec3F32::new(0.0f32, 1.6f32, 0.0f32)) }
                    kit.burst(Particle::smoke, here, 30)
                    kit.sound(Sfx::clank)
                    world.despawn(car)
                    spawn_jeep(world, kit, back)
                    kit.emit(match jeep { Option::Some(j) => j, Option::None => car }, Particle::dust)
                    play_camera(kit)
                }
            }
            Option::None => {}
        }
    }

    action board_jeep(frame: FixedFrame, id: EntityId) {
        match jeep {
            Option::Some(car) => {
                frame.kit.stop_emit(id)
                frame.world.despawn(id)
                pip = Option::None
                in_jeep = true
                jeep_near = false
                frame.kit.sound(Sfx::board)
                frame.kit.emit(car, Particle::dust)
                frame.kit.light(car, rgb(1.0, 0.95, 0.8), 20.0, 26.0)
                frame.kit.force_spring(0.0, 0.5)
                match halo {
                    Option::Some(h) => frame.kit.unlight(h)
                    Option::None => {}
                }
                play_camera(frame.kit)
            }
            Option::None => {}
        }
    }

    // Pip climbs out on the jeep's left.
    action leave_jeep(world: GameWorld, physics: Physics, kit: Kit, car: EntityId) {
        let ahead = physics.rotation(car).rotate(Vec3F32::new(0.0f32, 0.0f32, -1.0f32))
        let flat = sqrt((ahead.x * ahead.x + ahead.z * ahead.z) as F64)
        let facing = if flat > 0.01 { Vec3F32::new((ahead.x as F64 / flat) as F32, 0.0f32, (ahead.z as F64 / flat) as F32) } else { Vec3F32::new(0.0f32, 0.0f32, -1.0f32) }
        let side = Vec3F32::new(facing.z * 2.4f32, 0.0f32, -facing.x * 2.4f32)
        let p = world.position(car).add(side)
        let id = spawn_pip(world, at(p.x as F64, ground(p.x as F64, p.z as F64) + 1.2, p.z as F64))
        pip = Option::Some(id)
        in_jeep = false
        speed = 0.0
        yaw = heading(facing)
        kit.stop_emit(car)
        kit.unlight(car)
        kit.force_stop()
        kit.sound(Sfx::board)
        dress_in = 2
        play_camera(kit)
    }

    // Where Pip, or the jeep with Pip in it, is, once the body is on the
    // island: one spawned this tick is not there until the tick commits.
    fn standing(world: GameWorld) -> Option<Vec3F32> {
        let body = if in_jeep { jeep } else { pip }
        match body {
            Option::Some(id) => if world.is_alive(id) { Option::Some(world.position(id)) } else { Option::None }
            Option::None => Option::None
        }
    }

    // A pulse of starlight: crates and barrels thrown, Mossbacks knocked,
    // rubble dug, walls cratered, the screen rippling.
    action burst(frame: FixedFrame) {
        let world = frame.world
        let kit = frame.kit
        let physics = frame.physics
        match standing(world) {
            Option::Some(p) => {
                pulse = pulse.fire(frame.tick())
                shock_ticks = 36
                kit.burst(Particle::spark, p, 70)
                kit.debris(p, 24, 0.12, 8.0, SHARD_GLOW)
                kit.beep(Wave::sine, 240.0, 50.0, 0.45)
                kit.sound(Sfx::whip)
                kit.shake(0.3, 0.3)
                kit.rumble(0.7, 0.9, 0.25)
                kit.haptic(HapticSpot::handles, 0.9, 0.7, 0.18)
                let reach = Vec3F32::new(PULSE_REACH as F32, 4.0f32, PULSE_REACH as F32)
                for id in world.within(p.sub(reach), p.add(reach)) {
                    let there = world.position(id)
                    let d = distance(there, p)
                    if d < PULSE_REACH && d > 0.2 {
                        let away = there.sub(p).scale((1.0 / d) as F32)
                        let push = (1.0 - d / PULSE_REACH) * 11.0 + 3.0
                        if world.has_tag(id, Tag::crate) {
                            // About nine kilograms a crate: the impulse throws it at `push` m/s.
                            let kick = push * 13.0
                            physics.impulse(id, Vec3F32::new(away.x * (kick as F32), (kick * 0.6) as F32, away.z * (kick as F32)))
                        } else if world.has_tag(id, Tag::gloom) {
                            physics.jump(id, 9.0f32)
                        } else if world.has_tag(id, Tag::mossback) {
                            strike(world, physics, kit, id, 1)
                        } else if world.has_tag(id, Tag::coin) {
                            physics.jump(id, 5.0f32)
                        }
                    }
                }
                // The rubble gives way a scoop at a time.
                let mound = at(MOUND_X, ground(MOUND_X, MOUND_Z) + 1.1, MOUND_Z)
                let to_mound = distance(p, mound)
                if to_mound < 7.0 {
                    let toward = mound.sub(p).scale((min(to_mound, 3.0) / to_mound) as F32)
                    rubble.push(kit.voxel(VoxelOp::carve, VoxelShape::sphere, p.add(toward), at(3.0, 2.6, 3.0), 2))
                    kit.debris(p.add(toward), 40, 0.25, 6.0, rgb(0.5, 0.47, 0.44))
                    kit.sound_at(Sfx::explode, mound)
                }
                for w in walls {
                    let wp = world.position(w)
                    if distance(wp, p) < 5.0 {
                        let hit = p.add(wp.sub(p).scale(0.8f32))
                        kit.carve(w, CarveOp::subtract, Model::sphere, Vec3F32::new(hit.x, wp.y + 0.4f32, hit.z), at(1.1, 1.1, 1.1))
                        kit.debris(hit, 18, 0.2, 5.0, rgb(0.7, 0.68, 0.64))
                    }
                }
            }
            Option::None => {}
        }
    }

    // A Mossback struck `by` times: its bar drops, and at none left it is
    // knocked home to its den.
    action strike(world: GameWorld, physics: Physics, kit: Kit, m: EntityId, by: I64) {
        let mut next: List<I64> = []
        for (i, id) in mossbacks.enumerate() {
            let now = match hp.get(i) {
                Option::Some(h) => h
                Option::None => MOSSBACK_HP
            }
            if id == m {
                let left_hp = now - by
                if left_hp <= 0 {
                    points += 50
                    kit.sound_at(Sfx::roar, world.position(m))
                    bonk(world, physics, kit, i, m)
                    next.push(MOSSBACK_HP)
                    kit.bar(m, 2.0, 1.0, rgb(0.95, 0.3, 0.3))
                } else {
                    kit.sound_at(Sfx::angry, world.position(m))
                    kit.burst(Particle::spark, world.position(m), 16)
                    next.push(left_hp)
                    kit.bar(m, 2.0, (left_hp as F64) / (MOSSBACK_HP as F64), rgb(0.95, 0.3, 0.3))
                }
            } else {
                next.push(now)
            }
        }
        hp = next
    }

    // Mossbacks roar as they wake to Pip near, and wade home out of the sea.
    action rouse(frame: FixedFrame) {
        let world = frame.world
        let here = standing(world)
        let mut next: List<Bool> = []
        for (i, m) in mossbacks.enumerate() {
            let p = world.position(m)
            let near = match here {
                Option::Some(at) => flat_distance(p, at) < 14.0
                Option::None => false
            }
            let was = match awake.get(i) {
                Option::Some(w) => w
                Option::None => false
            }
            if near && !was {
                frame.kit.sound_at(Sfx::roar, p)
            }
            next.push(near)
            if p.y < -1.0f32 {
                bonk(world, frame.physics, frame.kit, i, m)
            }
        }
        awake = next
    }

    // The shards give a little glinting hop now and then, and the Glooms
    // bounce as they go.
    action hop(world: GameWorld, physics: Physics) {
        for (i, s) in shards.enumerate() {
            if (ticks + i * 17) % 75 == 0 && world.is_alive(s) && world.on_floor(s) {
                physics.jump(s, 2.6f32)
            }
        }
        for (i, g) in glooms.enumerate() {
            if (ticks + i * 23) % 55 == 0 && world.is_alive(g) && world.on_floor(g) {
                physics.jump(g, 4.2f32)
            }
        }
    }

    // The Tickers' searchlights sweep round as they march.
    action sweep(kit: Kit) {
        if ticks % 2 != 0 {
            return
        }
        for (i, t) in tickers.enumerate() {
            let a = (ticks as F64) * 0.035 + (i as F64) * 3.1
            kit.cone(t, at(cos(a), -0.55, sin(a)), 12.0, 22.0)
        }
    }

    // Lightning in the storm, its thunder a moment after.
    action storm(frame: FixedFrame) {
        let kit = frame.kit
        if storminess() > 0.6 && flash == 0 && thunder_at == 0 && frame.world.random() < 0.005 {
            flash = 8
            thunder_at = ticks + 20 + frame.world.random_range(0, 50)
            weather(kit)
        }
        if thunder_at > 0 && ticks >= thunder_at {
            thunder_at = 0
            kit.beep(Wave::noise, 150.0, 30.0, 1.8)
            kit.shake(0.12, 0.8)
            kit.rumble(0.5, 0.2, 0.6)
        }
    }

    // Fireworks over the beacon: flares that light the plaza, bursts of
    // sparks and confetti, a whistle and a boom.
    action fireworks(frame: FixedFrame) {
        let world = frame.world
        let kit = frame.kit
        if celebrate % 22 == 0 {
            let k = (celebrate / 22) % 3
            let x = (world.random() * 2.0 - 1.0) * 14.0
            let z = (world.random() * 2.0 - 1.0) * 14.0
            let sky = at(x, plaza + 18.0 + world.random() * 8.0, z)
            let color = match k {
                0 => rgb(1.0, 0.45, 0.25)
                1 => rgb(0.4, 0.85, 1.0)
                _ => rgb(1.0, 0.85, 0.35)
            }
            match flares.get(k) {
                Option::Some(f) => {
                    frame.physics.teleport(f, sky)
                    kit.light(f, color, 60.0, 45.0)
                }
                Option::None => {}
            }
            kit.burst(Particle::spark, sky, 90)
            kit.burst(Particle::confetti, sky, 60)
            kit.debris(sky, 30, 0.08, 9.0, color)
            kit.beep(Wave::sine, 1400.0, 300.0, 0.4)
            kit.beep(Wave::noise, 200.0, 40.0, 0.7)
        }
        // A rising jingle as the first rockets go up.
        let notes = [523.25, 659.25, 783.99, 1046.5]
        let t = 480 - celebrate
        if t % 12 == 0 && t / 12 < 4 {
            match notes.get(t / 12) {
                Option::Some(hz) => kit.beep(Wave::triangle, hz, hz, 0.22)
                Option::None => {}
            }
        }
    }

    // Pip is struck or falls in the sea: a life lost, and a moment of
    // shelter in which nothing strikes again.
    action hurt(world: GameWorld, physics: Physics, kit: Kit, tick: I64) {
        if !shield.ready(tick) {
            return
        }
        shield = shield.fire(tick)
        lamps -= 1
        hurt_ticks = 30
        kit.sound(Sfx::hurt)
        kit.shake(0.45, 0.35)
        kit.rumble(0.9, 0.5, 0.3)
        kit.haptic(HapticSpot::handles, 1.0, 0.3, 0.3)
        match standing(world) {
            Option::Some(at) => kit.burst(Particle::spark, at, 40)
            Option::None => {}
        }
        match pip {
            Option::Some(id) => kit.emit(id, Particle::trail)
            Option::None => {}
        }
        if lamps <= 0 {
            lamps = 0
            finish(world, physics, kit, false)
        } else {
            announce(if lamps == 1 { "Careful, one light left!" } else { "Ouch! Keep going." })
        }
    }

    // Ends the round, won or lost.
    action finish(world: GameWorld, physics: Physics, kit: Kit, won: Bool) {
        hush(kit)
        if in_jeep {
            match jeep {
                Option::Some(car) => leave_jeep(world, physics, kit, car)
                Option::None => {}
            }
        }
        match jeep {
            Option::Some(car) => kit.drive(car, 0.0, 0.0)
            Option::None => {}
        }
        mapping = false
        if won {
            mode = Phase::won
            points += (ticks_left / 60) * 5 + lamps * 100
            celebrate = 480
            kit.sound(Sfx::win)
            kit.rumble(0.4, 0.8, 0.5)
            match beacon {
                Option::Some(b) => {
                    kit.light(b, FIRE_GLOW, 40.0, 50.0)
                    kit.cast("beacon", b)
                    kit.sequence(
                        Sequence::new()
                            .bars(0.0, 0.8, 0.1)
                            .shot_on(0.0, "beacon", at(16.0, 8.0, 16.0), at(0.0, 3.0, 0.0))
                            .fov(50.0)
                            .say(0.6, 3.0, "The beacon blazes, and the storm breaks!")
                            .shot_on(4.0, "beacon", at(-18.0, 14.0, 10.0), at(0.0, 10.0, 0.0))
                            .shot_on(7.0, "beacon", at(-6.0, 4.0, -20.0), at(0.0, 4.0, 0.0))
                            .bars(7.4, 0.8, 0.0)
                            .blend(0.6, 1.0)
                            .end(8.0)
                    )
                }
                Option::None => {}
            }
        } else {
            mode = Phase::lost
            kit.sound(Sfx::lose)
            kit.look("noir")
            kit.post("temporal")
            kit.fade(rgb(0.02, 0.03, 0.08), 0.35f32)
            look = 1
        }
        focus(kit)
        if points > top_score {
            top_score = points
        }
    }

    action collision(event: CollisionEvent) {
        if mode != Phase::playing {
            return
        }
        let body = if in_jeep { jeep } else { pip }
        match body {
            Option::Some(me) => {
                match event.other_of(me) {
                    Option::Some(other) => touch(event, me, other)
                    Option::None => {}
                }
            }
            Option::None => {}
        }
    }

    action touch(event: CollisionEvent, me: EntityId, other: EntityId) {
        let world = event.world
        let kit = event.kit
        if world.has_tag(other, Tag::shard) {
            gather(event, other)
        } else if world.has_tag(other, Tag::coin) {
            let p = world.position(other)
            world.despawn(other)
            coins.retain(|c| c != other)
            points += 10
            kit.burst(Particle::confetti, p, 14)
            kit.sound_at(Sfx::coin, p)
        } else if world.has_tag(other, Tag::mossback) {
            if in_jeep {
                for (i, m) in mossbacks.enumerate() {
                    if m == other {
                        kit.sound_at(Sfx::shove, world.position(other))
                        kit.shake(0.25, 0.2)
                        kit.rumble(0.6, 0.3, 0.15)
                        points += 25
                        bonk(world, event.physics, kit, i, m)
                    }
                }
            } else if shield.ready(event.tick()) {
                kit.sound_at(Sfx::roar, world.position(other))
                for (i, m) in mossbacks.enumerate() {
                    if m == other {
                        bonk(world, event.physics, kit, i, m)
                    }
                }
                hurt(world, event.physics, kit, event.tick())
            }
        } else if world.has_tag(other, Tag::ticker) {
            if in_jeep {
                if bump.ready(event.tick()) {
                    bump = bump.fire(event.tick())
                    kit.sound_at(Sfx::clank, world.position(other))
                    kit.shake(0.3, 0.2)
                }
            } else if shield.ready(event.tick()) {
                kit.sound_at(Sfx::zap, world.position(other))
                hurt(world, event.physics, kit, event.tick())
            }
        } else if world.has_tag(other, Tag::gloom) {
            if !in_jeep && bump.ready(event.tick()) {
                // Landing on a Gloom throws Pip high into the air.
                bump = bump.fire(event.tick())
                event.physics.jump(me, BOUNCE)
                event.physics.jump(other, 3.0f32)
                kit.sound_at(Sfx::squeak, world.position(other))
                kit.beep(Wave::sine, 300.0, 900.0, 0.25)
                kit.burst(Particle::confetti, world.position(other), 20)
            }
        } else if world.has_tag(other, Tag::villager) {
            if !in_jeep && bump.ready(event.tick()) {
                bump = bump.fire(event.tick())
                kit.sound_at(Sfx::calm, world.position(other))
                hint(world, world.position(other))
            }
        } else if world.has_tag(other, Tag::crate) {
            if in_jeep && bump.ready(event.tick()) && speed > 4.0 {
                bump = bump.fire(event.tick())
                let p = world.position(other)
                kit.sound_at(Sfx::clank, p)
                kit.debris(p, 14, 0.15, 4.0, rgb(0.6, 0.42, 0.25))
            }
        } else if world.has_tag(other, Tag::beacon) {
            if left == 0 && !in_jeep {
                kit.burst(Particle::confetti, world.position(other).add(Vec3F32::new(0.0f32, 1.0f32, 0.0f32)), 120)
                finish(world, event.physics, kit, true)
            }
        }
    }

    // A shard gathered: a brazier on the plaza lights for every three.
    action gather(event: CollisionEvent, shard: EntityId) {
        let world = event.world
        let kit = event.kit
        let p = world.position(shard)
        kit.stop_emit(shard)
        kit.unlight(shard)
        world.despawn(shard)
        shards.retain(|s| s != shard)
        left -= 1
        points += 100
        kit.burst(Particle::spark, p, 50)
        kit.sound_at(Sfx::powerup, p)
        kit.rumble(0.2, 0.6, 0.12)
        let found = SHARDS - left
        if found % 3 == 0 {
            match braziers.get(found / 3 - 1) {
                Option::Some(b) => {
                    kit.emit(b, Particle::fire)
                    kit.light(b, FIRE_GLOW, 10.0, 14.0)
                }
                Option::None => {}
            }
        }
        if left == 0 {
            match beacon {
                Option::Some(b) => {
                    kit.emit(b, Particle::fire)
                    kit.light(b, FIRE_GLOW, 16.0, 24.0)
                }
                Option::None => {}
            }
            kit.sound(Sfx::rescue)
            announce("Every shard found: light the beacon on the plaza!")
        } else if left == 1 {
            announce("One shard left!")
        } else if found % 3 == 0 {
            announce("A brazier flares on the plaza: {left} shards to go.")
        }
    }

    // A villager points Pip toward the nearest shard.
    action hint(world: GameWorld, from: Vec3F32) {
        let mut best = 100000.0
        let mut way = ""
        for s in shards {
            if world.is_alive(s) {
                let d = flat_distance(from, world.position(s))
                if d < best {
                    best = d
                    way = compass(from, world.position(s))
                }
            }
        }
        if way != "" {
            announce("“A shard glimmers to the {way}, about {best as I64} m off!”")
        }
    }

    // A Mossback knocked back to its den.
    action bonk(world: GameWorld, physics: Physics, kit: Kit, i: I64, m: EntityId) {
        match dens.get(i) {
            Option::Some(den) => {
                kit.burst(Particle::smoke, world.position(m), 30)
                physics.teleport(m, den)
            }
            Option::None => {}
        }
    }
}
