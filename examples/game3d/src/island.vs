// Starfall Isle: the game itself. A star broke over a terraced island at
// dusk and its shards rained down across the hills. Pip, the island's
// lamplighter, gathers them before night falls to relight the beacon on the
// plaza. Mossbacks wake and give chase when Pip strays near their dens,
// clockwork Tickers march their rounds, and the old jeep by the plaza is
// fast enough to bowl a Mossback home.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent}
import viso::game::{EntityId, Bundle, GameWorld, Cooldown}
import viso::game::physics::Physics
import viso::input::{InputMap, Key, KeySet, PadButton, PadStick}
import viso::game::kit::{Kit, CameraRig, Terrain, Prefab, Model, Particle, Sfx, Wave}
import viso::math::{Vec3F32, sqrt, atan2}

@derive(Eq, Hash, InputAction)
export enum Act {
    Jump
    Board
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
}

@derive(Eq)
export enum Phase {
    title
    playing
    paused
    won
    lost
}

// The island: 84 m across in 2 m cells, hills up to 3.5 m in half-metre
// terraces.
fn island() -> Terrain {
    Terrain::hills(84.0, 3.5).seed(11).feature(26.0)
}

// The island's cells a side and the centre of the first: things are put at
// cell centres, so a body narrower than a cell stands on one terrace.
const CELLS: I64 = 42
const FIRST_CELL: F64 = -41.0
// How far from the centre things are put.
const REACH: F64 = 37.0
const SHARDS: I64 = 10
const COINS: I64 = 12
const LIVES: I64 = 3
// Two minutes at 60 ticks a second.
const ROUND: I64 = 7200
const WALK: F32 = 6.5f32
const LEAP: F32 = 7.2f32
// Degrees the camera turns a tick while a turn is held.
const TURN: F64 = 1.8

fn at(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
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

// The camera's heading, in degrees, that looks along a facing.
fn heading(facing: Vec3F32) -> F64 {
    atan2(facing.x as F64, -(facing.z as F64)) * 57.29578
}

const PLAZA_SPAWN_X: F64 = 0.0
const PLAZA_SPAWN_Z: F64 = 5.0
const JEEP_X: F64 = 5.5
const JEEP_Z: F64 = 2.5

export system Starfall implements Startup + FixedUpdate + CollisionListener {
    state mode: Phase = Phase::title
    state land: Terrain = island()
    state pip: Option<EntityId> = Option::None
    state jeep: Option<EntityId> = Option::None
    state beacon: Option<EntityId> = Option::None
    state in_jeep = false
    state jeep_near = false
    // Where the trees and rocks stand.
    state props: List<(F64, F64)> = []
    state shards: List<EntityId> = []
    state coins: List<EntityId> = []
    state mossbacks: List<EntityId> = []
    state dens: List<Vec3F32> = []
    state awake: List<Bool> = []
    state tickers: List<EntityId> = []
    state villagers: List<EntityId> = []
    state points = 0
    state lamps = LIVES
    state left = SHARDS
    state ticks_left = ROUND
    state ticks = 0
    state yaw: F64 = 0.0
    state shield: Cooldown = Cooldown::new(2s)
    state celebrate = 0
    state message = ""
    state banner_ticks = 0
    state round = 0
    // Whether this round's bodies are on the island, and whether the round
    // begins once they are.
    state stocked = false
    state starting = false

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

    action startup(cx: GameStart) {
        let world = cx.world
        cx.kit.terrain(land)
        // The sea around the island: it holds nothing up.
        world.spawn(Bundle::sensor(at(320.0, 0.4, 320.0)).at(at(0.0, -1.6, 0.0)).model(Model::cylinder))
        beacon = Option::Some(world.spawn(Bundle::prefab(Prefab::goal).at(at(0.0, 1.5, 0.0)).tag(Tag::beacon)))
        // Trees and rocks stay put from round to round.
        let mut taken: List<(F64, F64)> = [(0.0, 0.0), (JEEP_X, JEEP_Z), (PLAZA_SPAWN_X, PLAZA_SPAWN_Z)]
        for i in 0..26 {
            let (x, z) = spot(world, taken, 11.0, 4.0)
            taken.push((x, z))
            let h = land.height_at(x, z) as F64
            if i % 3 == 2 {
                world.spawn(Bundle::prefab(Prefab::rock).at(at(x, h + 0.45, z)))
            } else {
                world.spawn(Bundle::prefab(Prefab::tree).at(at(x, h + 2.0, z)))
            }
        }
        props = taken
        // Barrels by the plaza.
        for (x, z) in [(-6.0, -4.0), (-6.8, -3.2), (-5.9, -2.6)] {
            world.spawn(Bundle::prefab(Prefab::barrel).at(at(x, 0.5, z)))
        }
        // The round's own bodies come in the first tick, on a budget of
        // their own.
        cx.kit.camera(CameraRig::fixed(at(0.0, 30.0, 60.0), at(0.0, 0.0, 0.0)).fov(50.0))
    }

    // The centre of a cell at least `inner` metres from the island's centre
    // and `gap` from every point of `taken`.
    action spot(world: GameWorld, taken: List<(F64, F64)>, inner: F64, gap: F64) -> (F64, F64) {
        let mut found = (inner + 1.0, 0.0)
        let mut tries = 0
        while tries < 40 {
            let x = FIRST_CELL + 2.0 * (world.random_range(2, CELLS - 2) as F64)
            let z = FIRST_CELL + 2.0 * (world.random_range(2, CELLS - 2) as F64)
            let r = x * x + z * z
            if r >= inner * inner && r <= REACH * REACH && clear_of(x, z, taken, gap) {
                found = (x, z)
                tries = 1000
            }
            tries += 1
        }
        found
    }

    // Everything a round starts over: Pip, the jeep, the shards falling from
    // the sky, the coins, the Mossbacks at their dens, the Tickers and the
    // villagers.
    action populate(world: GameWorld, kit: Kit) {
        let mut taken = props
        pip = Option::Some(spawn_pip(world, at(PLAZA_SPAWN_X, 0.92, PLAZA_SPAWN_Z)))
        jeep = Option::Some(world.spawn(Bundle::prefab(Prefab::car).at(at(JEEP_X, 0.62, JEEP_Z)).tag(Tag::jeep)))
        in_jeep = false
        jeep_near = false
        shards = []
        for i in 0..SHARDS {
            let (x, z) = spot(world, taken, 12.0, 7.0)
            taken.push((x, z))
            // They fall from the sky, one after another.
            let h = 12.0 + (i as F64) * 1.6
            let s = world.spawn(Bundle::character(at(0.7, 0.7, 0.7)).at(at(x, h, z)).model(Model::gem).tag(Tag::shard))
            kit.emit(s, Particle::trail)
            shards.push(s)
        }
        coins = []
        for i in 0..COINS {
            let (x, z) = spot(world, taken, 6.0, 3.0)
            taken.push((x, z))
            let h = land.height_at(x, z) as F64
            coins.push(world.spawn(Bundle::character(at(0.6, 0.6, 0.6)).at(at(x, h + 0.31, z)).model(Model::coin).tag(Tag::coin)))
        }
        mossbacks = []
        dens = []
        awake = []
        for (sx, sz) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
            // One den a quarter of the island, out among the hills.
            let mut x = sx * (FIRST_CELL + 2.0 * (world.random_range(32, 36) as F64))
            let mut z = sz * (FIRST_CELL + 2.0 * (world.random_range(32, 36) as F64))
            for (tx, tz) in taken {
                if (x - tx) * (x - tx) + (z - tz) * (z - tz) < 4.0 {
                    x = x - sx * 2.0
                }
            }
            taken.push((x, z))
            let den = at(x, (land.height_at(x, z) as F64) + 0.82, z)
            mossbacks.push(world.spawn(Bundle::prefab(Prefab::monster).at(den).tag(Tag::mossback)))
            dens.push(den)
            awake.push(false)
        }
        tickers = []
        for r in [15.0, -15.0] {
            let h = land.height_at(r, r) as F64
            tickers.push(world.spawn(Bundle::prefab(Prefab::hero).model(Model::robot).at(at(r, h + 0.92, r)).tag(Tag::ticker)))
        }
        villagers = []
        for (x, z) in [(-4.0, 7.0), (7.0, -5.0)] {
            villagers.push(world.spawn(Bundle::prefab(Prefab::villager).at(at(x, 0.87, z)).tag(Tag::villager)))
        }
        points = 0
        lamps = LIVES
        left = SHARDS
        ticks_left = ROUND
        shield = Cooldown::new(2s)
        celebrate = 0
        banner_ticks = 0
        round += 1
    }

    action spawn_pip(world: GameWorld, to: Vec3F32) -> EntityId {
        world.spawn(Bundle::prefab(Prefab::hero).at(to).tag(Tag::pip))
    }

    // Removes everything `populate` made.
    action clear(world: GameWorld, kit: Kit) {
        for list in [shards, coins, mossbacks, tickers, villagers] {
            for id in list {
                if world.is_alive(id) {
                    kit.stop_emit(id)
                    world.despawn(id)
                }
            }
        }
        for one in [pip, jeep] {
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
        pip = Option::None
        jeep = Option::None
        match beacon {
            Option::Some(id) => kit.stop_emit(id)
            Option::None => {}
        }
    }

    // Wakes the island: the Mossbacks give chase, the Tickers march, the
    // villagers stroll.
    action wake(kit: Kit) {
        for m in mossbacks {
            kit.chase(m, Tag::pip, 13.0, 3.6)
        }
        let routes = [
            [at(15.0, 0.0, 15.0), at(-15.0, 0.0, 15.0), at(-15.0, 0.0, 9.0), at(15.0, 0.0, 9.0)],
            [at(-15.0, 0.0, -15.0), at(15.0, 0.0, -15.0), at(15.0, 0.0, -9.0), at(-15.0, 0.0, -9.0)],
        ]
        for (i, t) in tickers.enumerate() {
            match routes.get(i) {
                Option::Some(route) => kit.patrol(t, route, 2.6)
                Option::None => {}
            }
        }
        for v in villagers {
            kit.wander(v, 5.0, 1.2, 2s)
        }
    }

    // Stills everyone the island moves.
    action hush(kit: Kit) {
        for list in [mossbacks, tickers, villagers] {
            for id in list {
                kit.idle(id)
            }
        }
    }

    action title_camera(kit: Kit) {
        match pip {
            Option::Some(id) => kit.camera(CameraRig::follow(id).distance(30.0).pitch(-30.0).yaw(yaw).lag(0.6))
            Option::None => {}
        }
    }

    action play_camera(kit: Kit) {
        if in_jeep {
            match jeep {
                Option::Some(id) => kit.camera(CameraRig::third_person(id).distance(9.5).height(2.4).pitch(-16.0).lag(0.3))
                Option::None => {}
            }
        } else {
            match pip {
                Option::Some(id) => kit.camera(CameraRig::follow(id).distance(12.5).pitch(-27.0).yaw(yaw).lag(0.2))
                Option::None => {}
            }
        }
    }

    action announce(text: String) {
        message = text
        banner_ticks = 150
    }

    action begin(frame: FixedFrame) {
        mode = Phase::playing
        wake(frame.kit)
        play_camera(frame.kit)
        frame.kit.sound(Sfx::powerup)
        announce("Gather the star shards before nightfall!")
    }

    // Clears the island; the next tick brings the new round's bodies and
    // begins it.
    action restart(frame: FixedFrame) {
        clear(frame.world, frame.kit)
        stocked = false
        starting = true
        yaw = 0.0
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1
        if !stocked {
            populate(frame.world, frame.kit)
            stocked = true
            if starting {
                starting = false
                mode = Phase::title
                begin(frame)
            } else {
                title_camera(frame.kit)
            }
            return
        }
        let input = frame.input
        if banner_ticks > 0 {
            banner_ticks -= 1
        }
        match mode {
            Phase::title => {
                yaw += 0.12
                title_camera(frame.kit)
                hop_shards(frame.world, frame.physics)
                if input.pressed(Act::Start) || input.pressed(Act::Jump) {
                    yaw = 0.0
                    begin(frame)
                }
            }
            Phase::playing => {
                if input.pressed(Act::Pause) {
                    mode = Phase::paused
                    hush(frame.kit)
                    frame.kit.sound(Sfx::click)
                } else {
                    play(frame)
                }
            }
            Phase::paused => {
                if input.pressed(Act::Pause) || input.pressed(Act::Start) {
                    mode = Phase::playing
                    wake(frame.kit)
                    frame.kit.sound(Sfx::click)
                } else if input.pressed(Act::Restart) {
                    restart(frame)
                }
            }
            Phase::won => {
                if celebrate > 0 {
                    celebrate -= 1
                    if celebrate % 20 == 0 {
                        match standing(frame.world) {
                            Option::Some(at) => frame.kit.burst(Particle::confetti, at.add(Vec3F32::new(0.0f32, 1.5f32, 0.0f32)), 60)
                            Option::None => {}
                        }
                    }
                }
                yaw += 0.2
                title_camera(frame.kit)
                if input.pressed(Act::Start) || input.pressed(Act::Jump) || input.pressed(Act::Restart) {
                    restart(frame)
                }
            }
            Phase::lost => {
                yaw += 0.2
                title_camera(frame.kit)
                if input.pressed(Act::Start) || input.pressed(Act::Jump) || input.pressed(Act::Restart) {
                    restart(frame)
                }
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
            finish(world, kit, false)
            return
        }
        let turn = (if input.held(Act::TurnRight) { 1.0 } else { 0.0 }) - (if input.held(Act::TurnLeft) { 1.0 } else { 0.0 })
        if turn != 0.0 && !in_jeep {
            yaw += turn * TURN
            play_camera(kit)
        }
        let axes = input.move_axes()
        if in_jeep {
            match jeep {
                Option::Some(car) => {
                    kit.drive(car, axes.y, axes.x)
                    if input.pressed(Act::Board) {
                        leave_jeep(world, kit, car)
                    } else if world.position(car).y < -0.6f32 {
                        // Into the sea: the jeep is towed home, Pip swims back.
                        frame.physics.teleport(car, at(JEEP_X, 0.62, JEEP_Z))
                        kit.stop_emit(car)
                        in_jeep = false
                        pip = Option::Some(spawn_pip(world, at(PLAZA_SPAWN_X, 0.92, PLAZA_SPAWN_Z)))
                        hurt(world, kit, frame.tick())
                        play_camera(kit)
                    }
                }
                Option::None => {}
            }
        } else {
            match pip {
                Option::Some(id) if world.is_alive(id) => {
                    let along = axes.relative_to(-yaw / 57.29578)
                    frame.physics.walk(id, along.x * WALK, -along.y * WALK)
                    if input.pressed(Act::Jump) && world.on_floor(id) {
                        frame.physics.jump(id, LEAP)
                        kit.sound(Sfx::jump)
                        kit.burst(Particle::dust, world.position(id).sub(Vec3F32::new(0.0f32, 0.85f32, 0.0f32)), 10)
                    }
                    let here = world.position(id)
                    jeep_near = match jeep {
                        Option::Some(car) => flat_distance(here, world.position(car)) < 3.4
                        Option::None => false
                    }
                    if input.pressed(Act::Board) && jeep_near {
                        board_jeep(frame, id)
                    } else if here.y < -0.8f32 {
                        // A splash, and Pip swims back to the plaza.
                        kit.beep(Wave::noise, 900.0, 200.0, 0.35)
                        frame.physics.teleport(id, at(PLAZA_SPAWN_X, 0.92, PLAZA_SPAWN_Z))
                        hurt(world, kit, frame.tick())
                    }
                }
                _ => {}
            }
        }
        rouse(frame)
        hop_shards(world, frame.physics)
        if !shield.ready(frame.tick()) && shield.remaining(frame.tick()) == 1 {
            match pip {
                Option::Some(id) => kit.stop_emit(id)
                Option::None => {}
            }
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
                play_camera(frame.kit)
            }
            Option::None => {}
        }
    }

    // Pip climbs out on the jeep's left.
    action leave_jeep(world: GameWorld, kit: Kit, car: EntityId) {
        let facing = kit.facing(car)
        let side = Vec3F32::new(facing.z * 2.2f32, 0.0f32, -facing.x * 2.2f32)
        let p = world.position(car).add(side)
        let h = land.height_at(p.x as F64, p.z as F64) as F64
        pip = Option::Some(spawn_pip(world, at(p.x as F64, h + 0.95, p.z as F64)))
        in_jeep = false
        yaw = heading(facing)
        kit.stop_emit(car)
        kit.sound(Sfx::board)
        play_camera(kit)
    }

    // Where Pip stands, once the body is on the island: one spawned this
    // tick is not there until the tick commits.
    fn standing(world: GameWorld) -> Option<Vec3F32> {
        match pip {
            Option::Some(id) => if world.is_alive(id) { Option::Some(world.position(id)) } else { Option::None }
            Option::None => Option::None
        }
    }

    // Mossbacks roar as they wake to Pip near, and wade home out of the sea.
    action rouse(frame: FixedFrame) {
        let world = frame.world
        let here = standing(world)
        let mut next: List<Bool> = []
        for (i, m) in mossbacks.enumerate() {
            let p = world.position(m)
            let near = match here {
                Option::Some(at) => flat_distance(p, at) < 13.0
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
            if p.y < -0.6f32 {
                bonk(world, frame.physics, frame.kit, i, m)
            }
        }
        awake = next
    }

    // Each shard gives a little hop now and then, glinting.
    action hop_shards(world: GameWorld, physics: Physics) {
        for (i, s) in shards.enumerate() {
            if (ticks + i * 17) % 75 == 0 && world.on_floor(s) {
                physics.jump(s, 2.6)
            }
        }
    }

    // Pip is struck or falls in the sea: a life lost, and a moment of
    // shelter in which nothing strikes again.
    action hurt(world: GameWorld, kit: Kit, tick: I64) {
        if !shield.ready(tick) {
            return
        }
        shield = shield.fire(tick)
        lamps -= 1
        kit.sound(Sfx::hurt)
        kit.shake(0.45, 0.35)
        kit.rumble(0.9, 0.5, 0.3)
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
            finish(world, kit, false)
        } else {
            announce(if lamps == 1 { "Careful, one light left!" } else { "Ouch! Keep going." })
        }
    }

    // Ends the round, won or lost.
    action finish(world: GameWorld, kit: Kit, won: Bool) {
        hush(kit)
        if in_jeep {
            match jeep {
                Option::Some(car) => leave_jeep(world, kit, car)
                Option::None => {}
            }
        }
        match jeep {
            Option::Some(car) => kit.idle(car)
            Option::None => {}
        }
        if won {
            mode = Phase::won
            points += (ticks_left / 60) * 5 + lamps * 100
            celebrate = 180
            kit.sound(Sfx::win)
            kit.rumble(0.4, 0.8, 0.5)
        } else {
            mode = Phase::lost
            kit.sound(Sfx::lose)
        }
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
            let p = world.position(other)
            kit.stop_emit(other)
            world.despawn(other)
            shards.retain(|s| s != other)
            left -= 1
            points += 100
            kit.burst(Particle::spark, p, 50)
            kit.sound_at(Sfx::powerup, p)
            kit.rumble(0.2, 0.6, 0.12)
            if left == 0 {
                match beacon {
                    Option::Some(b) => kit.emit(b, Particle::fire)
                    Option::None => {}
                }
                kit.sound(Sfx::rescue)
                announce("Every shard found: light the beacon on the plaza!")
            } else if left == 1 {
                announce("One shard left!")
            }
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
                hurt(world, kit, event.tick())
            }
        } else if world.has_tag(other, Tag::ticker) {
            if in_jeep {
                kit.sound_at(Sfx::clank, world.position(other))
                kit.shake(0.3, 0.2)
                event.physics.teleport(me, world.position(me))
            } else if shield.ready(event.tick()) {
                kit.sound_at(Sfx::zap, world.position(other))
                hurt(world, kit, event.tick())
            }
        } else if world.has_tag(other, Tag::villager) {
            if !in_jeep {
                kit.sound_at(Sfx::squeak, world.position(other))
            }
        } else if world.has_tag(other, Tag::beacon) {
            if left == 0 && !in_jeep {
                kit.burst(Particle::confetti, world.position(other).add(Vec3F32::new(0.0f32, 1.0f32, 0.0f32)), 120)
                finish(world, kit, true)
            }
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
