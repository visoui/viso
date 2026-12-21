// PORT EXTENSION — not in upstream C.
//
// An in-memory fork of a world's simulation state: every array and scalar a
// snapshot image holds, cloned rather than encoded. Loading a state into any
// world (a fresh one or the one it came from) makes it step on bit for bit
// as the world it was saved from. The callbacks, the task system and the
// per-step scratch stay the world's own.

use std::collections::HashMap;
use std::sync::Arc;

use crate::bitset::BitSet;
use crate::constraint_graph::GraphColor;
use crate::contact::Contact;
use crate::id_pool::IdPool;
use crate::island::Island;
use crate::joint::Joint;
use crate::math_functions::Vec3;
use crate::physics_world::World;
use crate::sensor::Sensor;
use crate::shape::Shape;
use crate::solver_set::SavedSets;
use crate::table::HashSet;
use crate::types::{
    BODY_TYPE_COUNT, BodyType, Capacity, ContactEndTouchEvent, DynamicTree, HullData,
    SensorEndTouchEvent,
};

/// A world's simulation state, held in memory.
#[derive(Clone, Debug, Default)]
pub struct WorldState {
    trees: [DynamicTree; BODY_TYPE_COUNT],
    /// The static tree's stamp as `trees` holds it.
    static_stamp: u64,
    moved_proxies: [BitSet; BODY_TYPE_COUNT],
    move_array: Vec<i32>,
    pair_set: HashSet,
    colors: Vec<GraphColor>,
    pools: [IdPool; 6],
    bodies: Vec<crate::body::Body>,
    solver_sets: SavedSets,
    joints: Vec<Joint>,
    contacts: Vec<Contact>,
    islands: Vec<Island>,
    shapes: Vec<Shape>,
    hull_database: HashMap<u32, Vec<(Arc<HullData>, i32)>>,
    sensors: Vec<Sensor>,
    sensor_end_events: [Vec<SensorEndTouchEvent>; 2],
    contact_end_events: [Vec<ContactEndTouchEvent>; 2],
    end_event_array_index: i32,
    step_index: u64,
    split_island_id: i32,
    gravity: Vec3,
    thresholds: [f32; 7],
    inv_h: f32,
    inv_dt: f32,
    max_capacity: Capacity,
    flags: [bool; 6],
    /// The world's edits stamp it was saved at; `None` before the first.
    edits: Option<u64>,
}

/// Saves the simulation state of `world` into `into`, reusing what it holds.
pub fn world_save_state(world: &World, into: &mut WorldState) {
    let edits = world.edits.load(core::sync::atomic::Ordering::Relaxed);
    if into.edits != Some(edits) {
        save_edited(world, into);
        into.edits = Some(edits);
    }
    save_counters(world, into);
}

/// What only an edit changes.
fn save_edited(world: &World, into: &mut WorldState) {
    let bp = &world.broad_phase;
    // The static tree, by far the largest in a big world and changed only
    // when a static body is, is copied only when it changed since.
    copy_trees(&mut into.trees, &mut into.static_stamp, &bp.trees, bp.static_stamp);
    into.moved_proxies.clone_from(&bp.moved_proxies);
    into.move_array.clone_from(&bp.move_array);
    into.pair_set.clone_from(&bp.pair_set);
    into.colors.clone_from(&world.constraint_graph.colors);
    let pools = [
        &world.body_id_pool,
        &world.solver_set_id_pool,
        &world.joint_id_pool,
        &world.contact_id_pool,
        &world.island_id_pool,
        &world.shape_id_pool,
    ];
    for (into, pool) in into.pools.iter_mut().zip(pools) {
        into.clone_from(pool);
    }
    into.bodies.clone_from(&world.bodies);
    world.solver_sets.save(&mut into.solver_sets);
    into.joints.clone_from(&world.joints);
    into.contacts.clone_from(&world.contacts);
    into.islands.clone_from(&world.islands);
    into.shapes.clone_from(&world.shapes);
    into.hull_database.clone_from(&world.hull_database);
    into.sensors.clone_from(&world.sensors);
    into.sensor_end_events.clone_from(&world.sensor_end_events);
    into.contact_end_events.clone_from(&world.contact_end_events);
}

/// What a step changes in any world: its counters and settings.
fn save_counters(world: &World, into: &mut WorldState) {
    into.end_event_array_index = world.end_event_array_index;
    into.step_index = world.step_index;
    into.split_island_id = world.split_island_id;
    into.gravity = world.gravity;
    into.thresholds = [
        world.hit_event_threshold,
        world.restitution_threshold,
        world.max_linear_speed,
        world.contact_speed,
        world.contact_hertz,
        world.contact_damping_ratio,
        world.contact_recycle_distance,
    ];
    into.inv_h = world.inv_h;
    into.inv_dt = world.inv_dt;
    into.max_capacity = world.max_capacity;
    into.flags = [
        world.enable_sleep,
        world.enable_warm_starting,
        world.enable_continuous,
        world.enable_speculative,
        world.enable_feature_recycling,
        world.enable_broad_phase_hybrid,
    ];
}

/// Copies `from` into `into`, the static tree only when `into_stamp` is
/// not `from_stamp`.
fn copy_trees(
    into: &mut [DynamicTree; BODY_TYPE_COUNT],
    into_stamp: &mut u64,
    from: &[DynamicTree; BODY_TYPE_COUNT],
    from_stamp: u64,
) {
    let statics = BodyType::Static as usize;
    for (t, (into, from)) in into.iter_mut().zip(from).enumerate() {
        if t != statics || *into_stamp != from_stamp {
            into.clone_from(from);
        }
    }
    *into_stamp = from_stamp;
}

/// Makes `world`'s simulation state `state`'s.
pub fn world_load_state(world: &mut World, state: &WorldState) {
    assert!(!world.locked, "a world loads between steps");
    let edits = world.edits.load(core::sync::atomic::Ordering::Relaxed);
    if state.edits != Some(edits) {
        load_edited(world, state);
    }
    match state.edits {
        Some(e) => world.edits.store(e, core::sync::atomic::Ordering::Relaxed),
        None => crate::physics_world::edited(world),
    }
    load_counters(world, state);
}

/// What only an edit changes.
fn load_edited(world: &mut World, state: &WorldState) {
    let bp = &mut world.broad_phase;
    copy_trees(&mut bp.trees, &mut bp.static_stamp, &state.trees, state.static_stamp);
    bp.moved_proxies.clone_from(&state.moved_proxies);
    bp.move_array.clone_from(&state.move_array);
    bp.pair_set.clone_from(&state.pair_set);
    world.constraint_graph.colors.clone_from(&state.colors);
    let pools = [
        &mut world.body_id_pool,
        &mut world.solver_set_id_pool,
        &mut world.joint_id_pool,
        &mut world.contact_id_pool,
        &mut world.island_id_pool,
        &mut world.shape_id_pool,
    ];
    for (pool, from) in pools.into_iter().zip(&state.pools) {
        pool.clone_from(from);
    }
    world.bodies.clone_from(&state.bodies);
    world.solver_sets.load(&state.solver_sets);
    world.joints.clone_from(&state.joints);
    world.contacts.clone_from(&state.contacts);
    world.islands.clone_from(&state.islands);
    world.shapes.clone_from(&state.shapes);
    world.hull_database.clone_from(&state.hull_database);
    world.sensors.clone_from(&state.sensors);
    world.sensor_end_events.clone_from(&state.sensor_end_events);
    world.contact_end_events.clone_from(&state.contact_end_events);
}

/// Makes `world`'s simulation state that of `from`, another world: as
/// saving `from` and loading the state into `world`, copied once. The
/// static tree and the solver sets `world` holds as `from` has them are
/// not copied again.
pub fn world_copy(world: &mut World, from: &World) {
    assert!(!world.locked && !from.locked, "a world copies between steps");
    let bp = &mut world.broad_phase;
    let src = &from.broad_phase;
    copy_trees(&mut bp.trees, &mut bp.static_stamp, &src.trees, src.static_stamp);
    bp.moved_proxies.clone_from(&src.moved_proxies);
    bp.move_array.clone_from(&src.move_array);
    bp.pair_set.clone_from(&src.pair_set);
    world.constraint_graph.colors.clone_from(&from.constraint_graph.colors);
    let pools = [
        (&mut world.body_id_pool, &from.body_id_pool),
        (&mut world.solver_set_id_pool, &from.solver_set_id_pool),
        (&mut world.joint_id_pool, &from.joint_id_pool),
        (&mut world.contact_id_pool, &from.contact_id_pool),
        (&mut world.island_id_pool, &from.island_id_pool),
        (&mut world.shape_id_pool, &from.shape_id_pool),
    ];
    for (pool, src) in pools {
        pool.clone_from(src);
    }
    world.bodies.clone_from(&from.bodies);
    world.solver_sets.copy_from(&from.solver_sets);
    world.joints.clone_from(&from.joints);
    world.contacts.clone_from(&from.contacts);
    world.islands.clone_from(&from.islands);
    world.shapes.clone_from(&from.shapes);
    world.hull_database.clone_from(&from.hull_database);
    world.sensors.clone_from(&from.sensors);
    world.sensor_end_events.clone_from(&from.sensor_end_events);
    world.contact_end_events.clone_from(&from.contact_end_events);
    let mut counters = WorldState::default();
    save_counters(from, &mut counters);
    load_counters(world, &counters);
    crate::physics_world::edited(world);
}

/// What a step changes in any world: its counters and settings.
fn load_counters(world: &mut World, state: &WorldState) {
    world.end_event_array_index = state.end_event_array_index;
    world.step_index = state.step_index;
    world.split_island_id = state.split_island_id;
    world.gravity = state.gravity;
    [
        world.hit_event_threshold,
        world.restitution_threshold,
        world.max_linear_speed,
        world.contact_speed,
        world.contact_hertz,
        world.contact_damping_ratio,
        world.contact_recycle_distance,
    ] = state.thresholds;
    world.inv_h = state.inv_h;
    world.inv_dt = state.inv_dt;
    world.max_capacity = state.max_capacity;
    [
        world.enable_sleep,
        world.enable_warm_starting,
        world.enable_continuous,
        world.enable_speculative,
        world.enable_feature_recycling,
        world.enable_broad_phase_hybrid,
    ] = state.flags;
}
