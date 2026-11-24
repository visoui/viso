// Lumen Vale: a valley that draws the renderer's heavier features at once,
// to measure them together. Hills grown with grass run down to a lake that
// mirrors them; mist lies in the hollows and the sun cuts shafts through
// it; a physical sky turns from morning through dusk into a starry night,
// the exposure following it and the light bouncing off the ground. On the
// stone terrace in the middle stand cars in car paint, glass orbs, metal
// figures and glowing crystals beside stacks of rigid crates; lanterns ring
// the terrace on posts, every fourth casting shadows from its six faces,
// and campfires around it give off GPU fire, smoke and sparks. A forest
// covers the far hills. The camera circles the valley by itself.
//
// The number keys turn each feature off and on, T stops the sky, H moves
// it on three hours, V changes the view, L the load (how many crates,
// lanterns and fires) and Space holds the camera.

import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}
import viso::game::{EntityId, Bundle, GameWorld}
import viso::game::physics::{Shape}
import viso::game::scene::Scene
import viso::input::{InputMap, Key}
import viso::game::kit::{Kit, CameraRig, Terrain, Prefab, Model, Atmosphere, Effect, Finish}
import viso::math::{Vec3F32, sin, cos, clamp, max}

@derive(Eq, Hash, InputAction)
export enum Act {
    Grass
    Water
    Mist
    Reflect
    Bounce
    Fires
    Shadows
    Exposure
    Cycle
    Hour
    View
    Load
    Hold
}

export const CONTROLS: InputMap<Act> = InputMap::new()
    .key(Key::Digit1, Act::Grass)
    .key(Key::Digit2, Act::Water)
    .key(Key::Digit3, Act::Mist)
    .key(Key::Digit4, Act::Reflect)
    .key(Key::Digit5, Act::Bounce)
    .key(Key::Digit6, Act::Fires)
    .key(Key::Digit7, Act::Shadows)
    .key(Key::Digit8, Act::Exposure)
    .key(Key::T, Act::Cycle)
    .key(Key::H, Act::Hour)
    .key(Key::V, Act::View)
    .key(Key::L, Act::Load)
    .key(Key::Space, Act::Hold)

// The valley: 180 m across, hills up to 14 m, the sea around it and a lake
// in its low ground at `WATER`.
const LAND: Terrain = Terrain::hills(180.0, 14.0).seed(11).feature(42.0).sun(Vec3F32::new(-0.5f32, 0.45f32, 0.74f32))
const WATER: F64 = 1.1
// The terrace's half width.
const TERRACE: F64 = 15.0
const PI: F64 = 3.14159265
// Hours the sky moves on a tick while it turns: a day in 160 s.
const HOUR_TICK: F64 = 0.0025

const LANTERN: Vec3F32 = Vec3F32::new(1.0f32, 0.72f32, 0.42f32)
const FIRE: Vec3F32 = Vec3F32::new(1.0f32, 0.5f32, 0.2f32)
const CRYSTAL: Vec3F32 = Vec3F32::new(0.45f32, 0.8f32, 1.0f32)

fn at(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
}

fn rgb(r: F64, g: F64, b: F64) -> Vec3F32 {
    at(r, g, b)
}

// The height of the hills at `(x, z)`.
fn ground(x: F64, z: F64) -> F64 {
    LAND.smooth_at(x, z) as F64
}

// The highest of the ground under a square `half` metres about `(x, z)`.
fn footing(x: F64, z: F64, half: F64) -> F64 {
    let mut top = ground(x, z)
    for (dx, dz) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)] {
        top = max(top, ground(x + dx * half, z + dz * half))
    }
    top
}

// Where something stands at `(x, z)`: on the ground, or on the water.
fn standing(x: F64, z: F64) -> F64 {
    max(ground(x, z), WATER)
}

fn least(a: I64, b: I64) -> I64 {
    if a < b { a } else { b }
}

fn on_off(on: Bool) -> String {
    if on { "on" } else { "off" }
}

export system Vale implements Startup + FixedUpdate {
    // The village's centre, on the valley's highest ground, and the
    // terrace's top there.
    state ox: F64 = 0.0
    state oz: F64 = 0.0
    state terrace: F64 = 0.0
    state weight = 2
    state hour: F64 = 9.0
    state turning = true
    state holding = false
    state view = 0
    state angle: F64 = 0.0
    state dirty = true
    // How much of what the load sets is built, and whether all of it is.
    state built = 0
    state ready = false
    state grass_on = true
    state water_on = true
    state mist_on = true
    state reflect_on = true
    state bounce_on = true
    state fires_on = true
    state shadows_on = true
    state exposure_on = true
    state boxes: List<EntityId> = []
    state lanterns: List<EntityId> = []
    state posts: List<EntityId> = []
    state pits: List<EntityId> = []
    state smokes: List<EntityId> = []
    state sparks: List<EntityId> = []
    state crystals: List<EntityId> = []

    @query fn hour_text() -> String {
        let h = (hour as I64) % 24
        let m = ((hour - (hour as I64) as F64) * 60.0) as I64
        if m < 10 { "{h}:0{m}" } else { "{h}:{m}" }
    }
    @query fn load() -> I64 { weight }
    @query fn finished() -> Bool { ready }
    @query fn crates() -> I64 { boxes.len() }
    @query fn fires() -> I64 { pits.len() }
    @query fn lights() -> I64 { lanterns.len() + pits.len() + crystals.len() }
    @query fn shadowed() -> I64 { if shadows_on { (lanterns.len() + 3) / 4 } else { 0 } }
    @query fn effects() -> I64 { if fires_on { pits.len() * 3 } else { 0 } }
    @query fn grass() -> String { on_off(grass_on) }
    @query fn water() -> String { on_off(water_on) }
    @query fn mist() -> String { on_off(mist_on) }
    @query fn reflect() -> String { on_off(reflect_on) }
    @query fn bounce() -> String { on_off(bounce_on) }
    @query fn fire() -> String { on_off(fires_on) }
    @query fn shadows() -> String { on_off(shadows_on) }
    @query fn exposure() -> String { on_off(exposure_on) }
    @query fn sky_turning() -> String { on_off(turning) }
    @query fn view_name() -> String {
        match view {
            0 => "high orbit"
            1 => "terrace"
            _ => "across the lake"
        }
    }

    action startup(cx: GameStart) {
        let world = cx.world
        let kit = cx.kit
        // The highest ground of a grid over the valley's middle.
        let mut top = -1000.0
        for i in 0..9 {
            for j in 0..9 {
                let x = ((i - 4) as F64) * 12.0
                let z = ((j - 4) as F64) * 12.0
                let g = ground(x, z)
                if g > top {
                    top = g
                    ox = x
                    oz = z
                }
            }
        }
        terrace = max(footing(ox, oz, TERRACE), WATER + 1.0) + 0.3
        let (ax, az) = (ox - 30.0, oz + 26.0)
        let (bx, bz) = (ox + 26.0, oz + 28.0)
        cx.spawn_scene(
            Scene::new()
                .terrain(LAND)
                .roads([at(ox, terrace - 0.27, oz), at(ax, ground(ax, az - 8.0) + 0.05, az - 8.0), at(bx, ground(bx, bz - 7.0) + 0.05, bz - 7.0)], 3.2f32, 4)
                .building(at(ax, footing(ax, az, 6.0) + 0.1, az), at(11.0, 3.0, 12.0), 2, 3, 5)
                .building(at(bx, footing(bx, bz, 5.5) + 0.1, bz), at(9.0, 2.6, 11.0), 1, 2, 9)
                .static_box(at(ax, footing(ax, az, 6.0) - 1.95, az), at(11.4, 4.0, 12.4))
                .static_box(at(bx, footing(bx, bz, 5.5) - 1.95, bz), at(9.4, 4.0, 11.4))
                .tree(at(ox + 20.0, ground(ox + 20.0, oz - 22.0), oz - 22.0), 11.0f32, 3)
                .tree(at(ox - 22.0, ground(ox - 22.0, oz - 20.0), oz - 20.0), 12.0f32, 8)
                .tree(at(ox - 38.0, ground(ox - 38.0, oz + 2.0), oz + 2.0), 10.0f32, 21)
                .tree(at(ox + 38.0, ground(ox + 38.0, oz + 6.0), oz + 6.0), 12.0f32, 5)
                .scatter(Prefab::tree, at(55.0, 0.0, 55.0), at(55.0, 0.0, 55.0), 90, 12, 90.0f32)
                .scatter(Prefab::tree, at(-55.0, 0.0, 55.0), at(55.0, 0.0, 55.0), 90, 13, 90.0f32)
                .scatter(Prefab::tree, at(55.0, 0.0, -55.0), at(55.0, 0.0, 55.0), 90, 14, 90.0f32)
                .scatter(Prefab::tree, at(-55.0, 0.0, -55.0), at(55.0, 0.0, 55.0), 90, 15, 90.0f32)
                .scatter(Prefab::rock, at(0.0, 0.0, 0.0), at(160.0, 0.0, 160.0), 120, 4, 90.0f32)
        )
        // The terrace: a stone platform over the hilltop, deep enough to
        // meet the ground at its lowest corner.
        let depth = terrace - ground(ox, oz) + 6.0
        world.spawn(Bundle::block(at(TERRACE * 2.0, depth, TERRACE * 2.0)).at(at(ox, terrace - depth / 2.0, oz)).model(Model::brick))
        showcase(world, kit)
        populate()
        kit.post("temporal")
        kit.quality("high")
        kit.gpu_cull(true)
        kit.occlusion_culling(true)
        kit.detail(1.0f32)
        kit.tone_curve("agx")
        kit.atmosphere(Atmosphere::new(rgb(0.7, 0.78, 0.9), 0.0015f32, 40.0f32, rgb(0.55, 0.7, 0.95)).thinning(20.0f32, 0.05f32))
        kit.wind(at(3.0, 0.0, 1.2))
        sky(kit)
        camera(kit)
    }

    // What stays whatever the load: the finishes on show at the terrace's
    // west half.
    action showcase(world: GameWorld, kit: Kit) {
        let y = terrace
        for (k, x, z) in [(0, -10.0, -8.0), (1, -10.0, -3.0), (2, -10.0, 2.0)] {
            let car = world.spawn(Bundle::block(at(2.0, 1.5, 4.2)).at(at(ox + x, y + 0.75, oz + z)).model(Model::car))
            kit.finish(car, Finish::car_paint)
        }
        for (x, z) in [(-5.0, -9.0), (-5.0, -5.0), (-5.0, -1.0)] {
            let orb = world.spawn(Bundle::block(at(1.8, 1.8, 1.8)).at(at(ox + x, y + 0.9, oz + z)).model(Model::sphere))
            kit.finish(orb, Finish::glass)
        }
        for (x, z) in [(-12.0, 8.0), (-8.0, 8.0), (-4.0, 8.0)] {
            let figure = world.spawn(Bundle::block(at(1.2, 2.4, 1.2)).at(at(ox + x, y + 1.2, oz + z)).model(Model::robot))
            kit.finish(figure, Finish::metal)
        }
        crystals = []
        for (x, z) in [(-12.0, 12.0), (-8.0, 12.0), (-4.0, 12.0), (0.0, 12.0)] {
            let gem = world.spawn(Bundle::block(at(0.8, 1.6, 0.8)).at(at(ox + x, y + 0.8, oz + z)).model(Model::gem))
            kit.finish(gem, Finish::glow)
            kit.light(gem, CRYSTAL, 3.0, 7.0)
            crystals.push(gem)
        }
        let matte = world.spawn(Bundle::block(at(3.0, 0.4, 3.0)).at(at(ox - 2.0, y + 0.2, oz - 6.0)).model(Model::floor))
        kit.finish(matte, Finish::matte)
    }

    // Starts over what the load sets: stacks of crates on the terrace's
    // east half, a ring of lanterns around it and campfires beyond them,
    // built a part a tick by `build`.
    action populate() {
        boxes = []
        lanterns = []
        posts = []
        pits = []
        smokes = []
        sparks = []
        built = 0
        ready = false
    }

    // Builds the next part of what the load sets, small enough for a tick's
    // native calls: eight stacks of crates, twelve lanterns or six fires.
    // The last part dresses the features.
    action build(world: GameWorld, kit: Kit) {
        let y = terrace
        let stacks = 15 * weight + 10
        let n = 16 * weight + 8
        let m = 4 * weight + 4
        if built < stacks {
            for s in built..least(built + 8, stacks) {
                let x = 2.0 + ((s % 8) as F64) * 1.5
                let z = -12.0 + ((s / 8) as F64) * 1.5
                for k in 0..4 {
                    boxes.push(world.spawn(Bundle::rigid(Shape::cuboid(at(0.9, 0.9, 0.9))).density(6.0f32).at(at(ox + x, y + 0.46 + (k as F64) * 0.92, oz + z)).model(Model::cube)))
                }
            }
            built = least(built + 8, stacks)
        } else if built < stacks + n {
            let first = built - stacks
            for i in first..least(first + 12, n) {
                let a = (i as F64) / (n as F64) * 2.0 * PI
                let r = if i % 2 == 0 { TERRACE + 4.0 } else { TERRACE + 9.0 }
                let x = cos(a) * r
                let z = sin(a) * r
                let g = standing(ox + x, oz + z)
                posts.push(world.spawn(Bundle::block(at(0.16, 3.2, 0.16)).at(at(ox + x, g + 1.6, oz + z)).model(Model::bark)))
                let lamp = world.spawn(Bundle::block(at(0.42, 0.42, 0.42)).decor().at(at(ox + x, g + 3.4, oz + z)).model(Model::sphere))
                kit.finish(lamp, Finish::glow)
                kit.light(lamp, LANTERN, 4.0, 10.0)
                lanterns.push(lamp)
            }
            built = stacks + least(first + 12, n)
        } else if built < stacks + n + m {
            let first = built - stacks - n
            for i in first..least(first + 6, m) {
                let a = ((i as F64) + 0.5) / (m as F64) * 2.0 * PI
                let r = TERRACE + 16.0
                let x = cos(a) * r
                let z = sin(a) * r
                let g = standing(ox + x, oz + z)
                let pit = world.spawn(Bundle::block(at(1.4, 0.4, 1.4)).at(at(ox + x, g + 0.2, oz + z)).model(Model::rock))
                kit.light(pit, FIRE, 6.0, 12.0)
                pits.push(pit)
                smokes.push(world.spawn(Bundle::sensor(at(0.2, 0.2, 0.2)).decor().model(Model::hidden).at(at(ox + x, g + 2.2, oz + z))))
                sparks.push(world.spawn(Bundle::sensor(at(0.2, 0.2, 0.2)).decor().model(Model::hidden).at(at(ox + x, g + 0.9, oz + z))))
            }
            built = stacks + n + least(first + 6, m)
        } else {
            ready = true
            dirty = true
        }
    }

    // Removes everything `populate` made.
    action clear(world: GameWorld) {
        for id in boxes { world.despawn(id) }
        for id in lanterns { world.despawn(id) }
        for id in posts { world.despawn(id) }
        for id in pits { world.despawn(id) }
        for id in smokes { world.despawn(id) }
        for id in sparks { world.despawn(id) }
    }

    // Sets every feature as its key left it.
    action dress(kit: Kit) {
        if grass_on { kit.grass(0, 90.0, 0.55) } else { kit.clear_grass() }
        if water_on { kit.water(WATER, 0.25) } else { kit.clear_water() }
        kit.clear_mist()
        if mist_on {
            for (x, z) in [(-45.0, -30.0), (40.0, -40.0), (-50.0, 45.0), (48.0, 40.0)] {
                kit.mist(at(x, WATER + 2.0, z), at(20.0, 3.5, 20.0), 0.05, rgb(0.86, 0.9, 0.96))
            }
            kit.shafts(0.6)
        } else {
            kit.shafts(0.0)
        }
        kit.reflections(if reflect_on { 0.8 } else { 0.0 })
        kit.bounce(if bounce_on { 0.6 } else { 0.0 })
        kit.auto_exposure(exposure_on)
        let mut i = 0
        for lamp in lanterns {
            kit.casting(lamp, shadows_on && i % 4 == 0)
            i += 1
        }
        for id in pits {
            if fires_on { kit.effect(id, Effect::fire) } else { kit.stop_effect(id) }
        }
        for id in smokes {
            if fires_on { kit.effect(id, Effect::smoke) } else { kit.stop_effect(id) }
        }
        for id in sparks {
            if fires_on { kit.effect(id, Effect::sparks) } else { kit.stop_effect(id) }
        }
        dirty = false
    }

    // The sky at this hour: the sun's arc from the east at six to the west
    // at eighteen, the stars out once it sets.
    action sky(kit: Kit) {
        let t = (hour - 6.0) / 12.0 * PI
        let up = sin(t)
        kit.sky(at(cos(t), up * 0.9, 0.35), clamp(-up * 3.0, 0.0, 1.0))
    }

    action camera(kit: Kit) {
        let a = angle / 180.0 * PI
        let (r, h, look) = match view {
            0 => (72.0, terrace + 30.0, terrace)
            1 => (30.0, terrace + 5.0, terrace + 1.5)
            _ => (95.0, max(WATER, ground(ox + cos(a) * 95.0, oz + sin(a) * 95.0)) + 3.0, terrace + 2.0)
        }
        kit.camera(CameraRig::fixed(at(ox + cos(a) * r, h, oz + sin(a) * r), at(ox, look, oz)).fov(52.0))
    }

    action fixed_update(frame: FixedFrame) {
        let kit = frame.kit
        let input = frame.input
        if input.pressed(Act::Grass) { grass_on = !grass_on; dirty = true }
        if input.pressed(Act::Water) { water_on = !water_on; dirty = true }
        if input.pressed(Act::Mist) { mist_on = !mist_on; dirty = true }
        if input.pressed(Act::Reflect) { reflect_on = !reflect_on; dirty = true }
        if input.pressed(Act::Bounce) { bounce_on = !bounce_on; dirty = true }
        if input.pressed(Act::Fires) { fires_on = !fires_on; dirty = true }
        if input.pressed(Act::Shadows) { shadows_on = !shadows_on; dirty = true }
        if input.pressed(Act::Exposure) { exposure_on = !exposure_on; dirty = true }
        if input.pressed(Act::Cycle) { turning = !turning }
        if input.pressed(Act::Hold) { holding = !holding }
        if input.pressed(Act::View) { view = (view + 1) % 3 }
        if input.pressed(Act::Load) {
            clear(frame.world)
            weight = weight % 3 + 1
            populate()
        }
        let moved = input.pressed(Act::Hour)
        if moved {
            hour = hour + 3.0
        }
        if turning {
            hour = hour + HOUR_TICK
        }
        if hour >= 24.0 {
            hour = hour - 24.0
        }
        if turning || moved {
            sky(kit)
        }
        if !ready {
            build(frame.world, kit)
        }
        if ready && dirty {
            dress(kit)
        }
        if !holding {
            angle = angle + 0.1
        }
        camera(kit)
    }
}
