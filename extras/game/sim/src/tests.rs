use alloc::sync::Arc;
use alloc::vec::Vec;

use super::world;
use super::*;
use viso_behavior::Value;
use viso_behavior::input::*;

#[test]
fn whole_fixed_steps_come_due_and_the_fraction_carries() {
    let mut clock = Clock::new(0.25);
    assert_eq!(clock.advance(0.625), 2);
    assert_eq!(clock.advance(0.125), 1);
    assert_eq!(clock.advance(0.0), 0);
    for _ in 0..3 {
        clock.finish_tick();
    }
    assert_eq!(clock.tick(), 3);
    assert_eq!(clock.time(), 0.75);
    assert_eq!(clock.overrun_ticks(), 0);
}

#[test]
fn time_scale_and_pause_change_the_rate_not_the_step() {
    let mut clock = Clock::new(0.25);
    clock.set_time_scale(0.5);
    assert_eq!(clock.advance(1.0), 2);
    clock.set_paused(true);
    assert_eq!(clock.advance(10.0), 0);
    clock.set_paused(false);
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        clock.set_time_scale(bad);
        assert_eq!(clock.time_scale(), 0.0);
        assert_eq!(clock.advance(1.0), 0);
    }
    clock.set_time_scale(1.0);
    assert_eq!(clock.advance(f64::NAN), 0);
    assert_eq!(clock.advance(-1.0), 0);
    assert_eq!(clock.fixed_dt(), 0.25);
}

#[test]
fn drop_time_discards_the_overrun_and_keeps_the_fraction() {
    let mut clock = Clock::new(0.25);
    clock.set_max_catch_up_steps(2);
    assert_eq!(clock.advance(1.375), 2);
    assert_eq!(clock.overrun_ticks(), 3);
    assert_eq!(clock.dropped_time(), 0.75);
    assert_eq!(clock.advance(0.125), 1);
}

#[test]
fn slow_motion_defers_the_overrun_up_to_one_frame_of_catch_up() {
    let mut clock = Clock::new(0.25);
    clock.set_overrun(TickOverrun::SlowMotion);
    clock.set_max_catch_up_steps(2);
    assert_eq!(clock.advance(1.0), 2);
    assert_eq!(clock.overrun_ticks(), 2);
    assert_eq!(clock.dropped_time(), 0.0);
    assert_eq!(clock.advance(0.0), 2);
    assert_eq!(clock.advance(0.0), 0);

    assert_eq!(clock.advance(2.0), 2);
    assert_eq!(clock.overrun_ticks(), 8);
    assert_eq!(clock.dropped_time(), 1.0);
    assert_eq!(clock.advance(0.0), 2);
    assert_eq!(clock.advance(0.0), 0);
}

#[test]
#[should_panic(expected = "fixed_dt")]
fn a_clock_needs_a_positive_step() {
    Clock::new(0.0);
}

#[test]
fn a_tick_runs_on_a_finite_move_vector_no_longer_than_one() {
    let snapshot = InputSnapshot::new(1);
    let moved = |x: f64, y: f64| TickInput {
        axes: [x.to_bits(), y.to_bits()],
        ..TickInput::default()
    };
    snapshot.set(&moved(f64::NAN, f64::INFINITY));
    assert_eq!(snapshot.move_axes(), (0.0, 0.0));
    snapshot.set(&moved(f64::NEG_INFINITY, 0.5));
    assert_eq!(snapshot.move_axes(), (0.0, 0.5));
    snapshot.set(&moved(30.0, -40.0));
    let (x, y) = snapshot.move_axes();
    assert!(
        (x - 0.6).abs() < 1e-12 && (y + 0.8).abs() < 1e-12,
        "{x} {y}"
    );
    // A vector sampled at full tilt passes bit for bit.
    let d = core::f64::consts::FRAC_1_SQRT_2;
    snapshot.set(&moved(d, -d));
    assert_eq!(snapshot.move_axes(), (d, -d));
    assert_eq!(snapshot.read(), moved(d, -d));
}

#[test]
fn the_game_registry_holds_the_scheduler_traits() {
    let natives = super::natives();
    let fixed = natives
        .native_trait("viso::game::FixedUpdate")
        .expect("FixedUpdate is registered");
    assert_eq!(fixed.hook_id("fixed_update"), FIXED_UPDATE);
    assert_eq!(
        fixed.native_trait.hooks[0].params[0].ty,
        SchemaTy::Handle("viso::game::FixedFrame")
    );
    let frame = natives.native_trait("viso::game::FrameUpdate").unwrap();
    assert_eq!(frame.hook_id("frame_update"), FRAME_UPDATE);
    let collision = natives
        .native_trait("viso::game::CollisionListener")
        .unwrap();
    assert_eq!(collision.hook_id("collision"), COLLISION);
    assert_eq!(
        natives.native_trait_by_id(fixed.id).map(|t| &*t.path),
        Some("viso::game::FixedUpdate")
    );
    assert!(natives.native_trait("viso::game::FixedFrame").is_none());
    assert!(natives.ty("viso::game::FixedFrame").is_some());
    assert!(natives.function("viso::game::FixedFrame::time").is_some());
}

/// A latch over the default action set and the snapshot its ticks read.
fn latch() -> (input::InputLatch, InputSnapshot) {
    let schema = InputSchema::standard();
    (
        input::InputLatch::new(&schema),
        InputSnapshot::new(schema.actions.len()),
    )
}

const JUMP: Action = Action(InputAction::Jump as u32);
const FIRE: Action = Action(InputAction::Fire as u32);

#[test]
fn an_edge_is_delivered_to_exactly_one_tick() {
    let (mut latch, snapshot) = latch();
    latch.key(Key::Space, true);
    // A frame that runs no tick keeps the edge; the first tick after sees it.
    latch.deliver(&snapshot);
    assert!(snapshot.pressed(JUMP) && snapshot.held(JUMP));
    // A second tick of the same frame sees the same `held`, no edge.
    latch.deliver(&snapshot);
    assert!(!snapshot.pressed(JUMP) && snapshot.held(JUMP));

    latch.key(Key::Space, false);
    latch.deliver(&snapshot);
    assert!(snapshot.released(JUMP) && !snapshot.held(JUMP));
    latch.deliver(&snapshot);
    assert!(!snapshot.released(JUMP));
}

#[test]
fn a_press_and_release_between_ticks_is_both_edges() {
    let (mut latch, snapshot) = latch();
    latch.pad(PadButton::West, true);
    latch.pad(PadButton::West, false);
    latch.deliver(&snapshot);
    assert!(snapshot.pressed(FIRE) && snapshot.released(FIRE) && !snapshot.held(FIRE));
}

#[test]
fn an_action_is_held_while_any_of_its_inputs_is() {
    let (mut latch, snapshot) = latch();
    latch.key(Key::Space, true);
    latch.pad(PadButton::South, true);
    latch.key(Key::Space, false);
    latch.deliver(&snapshot);
    assert!(snapshot.pressed(JUMP) && !snapshot.released(JUMP) && snapshot.held(JUMP));
    latch.touch(TouchButton::Primary, true);
    latch.pad(PadButton::South, false);
    latch.deliver(&snapshot);
    assert!(!snapshot.pressed(JUMP) && !snapshot.released(JUMP) && snapshot.held(JUMP));
    latch.release_all();
    latch.deliver(&snapshot);
    assert!(snapshot.released(JUMP) && !snapshot.held(JUMP));
}

#[test]
fn a_set_of_held_pad_buttons_presses_and_releases_what_changed() {
    let (mut latch, snapshot) = latch();
    latch.pads(PadButton::South.bit() | PadButton::West.bit() | 1 << 31);
    latch.deliver(&snapshot);
    assert!(snapshot.pressed(JUMP) && snapshot.pressed(FIRE));
    latch.pads(PadButton::South.bit());
    latch.deliver(&snapshot);
    assert!(snapshot.held(JUMP) && !snapshot.pressed(JUMP) && snapshot.released(FIRE));
    latch.pads(PadButton::South.bit());
    latch.deliver(&snapshot);
    assert!(snapshot.held(JUMP) && !snapshot.released(FIRE));
}

#[test]
fn the_move_vector_has_a_dead_zone_and_is_at_most_one_long() {
    let (mut latch, snapshot) = latch();
    latch.stick(PadStick::Left, 0.1, 0.1);
    latch.deliver(&snapshot);
    assert_eq!(snapshot.move_axes(), (0.0, 0.0));

    latch.stick(PadStick::Left, 0.6, 0.0);
    latch.deliver(&snapshot);
    let (x, y) = snapshot.move_axes();
    assert!((x - 0.5).abs() < 1e-12 && y == 0.0, "{x} {y}");

    latch.stick(PadStick::Left, 0.0, 0.0);
    latch.key(Key::W, true);
    latch.key(Key::D, true);
    latch.deliver(&snapshot);
    let (x, y) = snapshot.move_axes();
    assert!((x - y).abs() < 1e-12 && (x.hypot(y) - 1.0).abs() < 1e-12);

    latch.stick(PadStick::Left, f64::NAN, 4.0);
    latch.key(Key::W, false);
    latch.key(Key::D, false);
    latch.deliver(&snapshot);
    assert_eq!(snapshot.move_axes(), (0.0, 1.0));
}

#[test]
fn analog_axes_reach_the_tick_and_pack_four_to_a_word() {
    let (mut latch, snapshot) = latch();
    latch.stick(PadStick::Right, 0.0, -0.6);
    latch.axis(InputAxis::Brake, 0.5);
    latch.axis(InputAxis::Roll, -3.0);
    latch.axis(InputAxis::Yaw, f64::NAN);
    // The move and look axes come from the keys and sticks.
    latch.axis(InputAxis::MoveX, 1.0);
    latch.axis(InputAxis::LookX, 1.0);
    latch.deliver(&snapshot);
    assert_eq!(snapshot.axis(InputAxis::MoveX), 0.0);
    assert_eq!(snapshot.axis(InputAxis::LookX), 0.0);
    assert!((snapshot.axis(InputAxis::LookY) + 0.5).abs() < 1e-4);
    assert!((snapshot.axis(InputAxis::Brake) - 0.5).abs() < 1e-4);
    assert_eq!(snapshot.axis(InputAxis::Roll), -1.0);
    assert_eq!(snapshot.axis(InputAxis::Yaw), 0.0);

    let input = snapshot.read();
    let mut back = TickInput::default();
    back.set_analog_words(input.analog_words());
    assert_eq!(back.analog, input.analog);
    let other = InputSnapshot::new(1);
    other.set(&input);
    assert_eq!(other.read(), input);

    latch.release_all();
    latch.deliver(&snapshot);
    assert_eq!(snapshot.analog(), [0; InputAxis::ANALOG]);
}

#[test]
fn an_input_schema_survives_the_wire_and_is_verified() {
    use viso_behavior::Module;
    let module = |schema: InputSchema| {
        Module::new(Vec::new(), Vec::new(), Vec::new(), Vec::new())
            .unwrap()
            .with_input(schema)
    };
    let mut schema = InputSchema::standard();
    schema.bindings.dead_zone = 0.35;
    let encoded = module(schema.clone()).unwrap().encode();
    let decoded = Module::decode(&encoded).unwrap();
    assert_eq!(decoded.input(), Some(&schema));

    let mut bad = InputSchema::standard();
    bad.bindings.keys.push((Key::Q, Action(9)));
    assert!(module(bad).is_err());
    let mut bad = InputSchema::standard();
    bad.bindings.dead_zone = 1.0;
    assert!(module(bad).is_err());
    let mut bad = InputSchema::standard();
    bad.actions = Box::new([]);
    bad.bindings = InputBindings::new();
    assert!(module(bad).is_err());
}

#[test]
fn the_game_registry_holds_the_input_schema() {
    let natives = super::natives();
    let key = natives.ty("viso::input::Key").expect("Key is registered");
    assert!(key.ty.is_enum());
    let space = natives
        .variant("viso::input::Key::Space")
        .expect("a variant");
    assert_eq!((space.ty, space.index), (key.id, Key::Space as u32));
    assert!(natives.variant("viso::input::Key::Nope").is_none());
    assert!(natives.variant("viso::input::PadButton::Space").is_none());
    let jump = natives.variant("viso::input::InputAction::jump").unwrap();
    assert_eq!(jump.index, InputAction::Jump as u32);
    assert!(natives.derive("InputAction").is_some());
    assert!(natives.derive("Nope").is_none());
    let input = natives.function("viso::game::FixedFrame::input").unwrap();
    assert!(input.function.property);
    let new = natives.function("viso::input::InputMap::new").unwrap();
    assert!(new.function.constant && new.function.deterministic);
}

#[test]
fn alpha_is_the_carried_fraction_of_a_tick_below_one() {
    let mut clock = Clock::at_rate(4);
    assert_eq!(clock.fixed_dt(), 0.25);
    assert_eq!(clock.alpha(), 0.0);
    clock.advance(0.3125);
    assert_eq!(clock.alpha(), 0.25);
    // A slow-motion backlog keeps more than a tick, which still weighs below 1.
    clock.set_overrun(TickOverrun::SlowMotion);
    clock.set_max_catch_up_steps(1);
    clock.advance(1.0);
    assert!(clock.alpha() < 1.0 && clock.alpha() > 0.99);
}

#[test]
fn a_cooldown_blocks_for_its_period_after_firing() {
    let ready = Cooldown::new(3);
    assert!(ready.ready(0));
    let fired = ready.fire(10);
    assert!(!fired.ready(12));
    assert_eq!(fired.remaining(11), 2);
    assert!(fired.ready(13));
    assert_eq!(fired.remaining(20), 0);
    let free = Cooldown::new(0).fire(5);
    assert!(free.ready(5));
}

#[test]
fn a_tick_timer_rearms_on_its_phase_without_drift() {
    let timer = TickTimer::every(4);
    assert!(!timer.due(3));
    assert!(timer.due(4));
    assert_eq!(timer.rearm(3), timer, "not due yet");
    let next = timer.rearm(4);
    assert!(!next.due(7) && next.due(8));
    // Checked late, it skips the missed periods and stays on phase.
    let late = timer.rearm(13);
    assert_eq!(late.remaining(13), 3);
    assert!(TickTimer::every(0).rearm(1).due(2), "at least one tick");
}

#[test]
fn timer_values_round_trip_and_are_schema_value_types() {
    use viso_behavior::native::NativeValue;
    let cooldown = Cooldown::new(5).fire(2);
    assert_eq!(Cooldown::from_value(&cooldown.into_value()), Some(cooldown));
    let timer = TickTimer::every(3).rearm(7);
    assert_eq!(TickTimer::from_value(&timer.into_value()), Some(timer));
    assert_eq!(TickTimer::from_value(&Value::Int(1)), None);
    let natives = super::natives();
    let ty = natives.ty(Cooldown::PATH).expect("Cooldown is registered");
    assert!(ty.ty.value && ty.ty.snapshots());
    let fire = natives.function("viso::game::Cooldown::fire").unwrap();
    assert!(fire.is_method(&natives));
    let new = natives.function("viso::game::TickTimer::every").unwrap();
    assert_eq!(
        new.function.params[0].ty,
        viso_behavior::native::SchemaTy::Ticks
    );
}

/// Runs `f` as system `system`'s hook, keeping what it wrote.
fn hook<R>(world: &GameWorld, system: usize, f: impl FnOnce(&GameWorld) -> R) -> R {
    let mark = world.open(system, system as u16);
    let out = f(world);
    world.close(mark, true);
    out
}

fn spawn_block(world: &GameWorld, system: usize, at: [f32; 3]) -> EntityId {
    hook(world, system, |w| {
        w.spawn(Bundle::new(BodyKind::Block, Vec3::new(1.0, 1.0, 1.0)).at(Vec3::from_array(at)))
            .expect("open")
    })
}

#[test]
fn spawns_reserve_ids_in_call_order_and_commit_in_system_order() {
    let world = GameWorld::new(1);
    let late = spawn_block(&world, 1, [1.0, 0.0, 0.0]);
    let early = spawn_block(&world, 0, [2.0, 0.0, 0.0]);
    assert_eq!((late.index(), early.index()), (0, 1));
    assert!(!world.is_alive(late));
    world.commit();
    assert_eq!(world.entities(), [early, late], "system 0 commits first");

    hook(&world, 0, |w| w.remove(early).expect("open"));
    world.commit();
    let reused = spawn_block(&world, 0, [0.0; 3]);
    world.commit();
    assert_eq!((reused.index(), reused.generation()), (1, 1));
    assert_eq!(world.entities(), [late, reused]);
}

#[test]
fn a_faulting_hook_returns_its_reservations_draws_and_writes() {
    let world = GameWorld::new(9);
    let block = spawn_block(&world, 0, [0.0; 3]);
    let player = hook(&world, 0, |w| w.spawn(Bundle::player()).expect("open"));
    world.commit();
    let mark = world.open(1, 1);
    let first = world.spawn(Bundle::player()).expect("open");
    let draw = world.random().expect("open");
    world.walk(player, 3.0, 0.0).expect("open");
    world.teleport(block, [5.0, 0.0, 0.0]).expect("open");
    world.close(mark, false);
    assert_eq!(
        world.position(block),
        Some(Vec3::ZERO),
        "the write is undone"
    );
    let walk = world.store().get::<Character>(player).map(|c| c.walk);
    assert_eq!(walk, Some(Vec3::ZERO));
    let (again, redraw) = hook(&world, 1, |w| {
        (
            w.spawn(Bundle::player()).expect("open"),
            w.random().expect("open"),
        )
    });
    assert_eq!((first, draw), (again, redraw));
    world.commit();
    assert_eq!(world.entities().len(), 3);
}

#[test]
fn writes_outside_a_hook_fail() {
    let world = GameWorld::new(0);
    assert!(world.spawn(Bundle::player()).is_err());
    assert!(world.random().is_err());
    world.commit();
    assert!(world.entities().is_empty());
}

#[test]
fn random_ranges_cover_their_bounds_without_overflow() {
    let world = GameWorld::new(3);
    hook(&world, 0, |world| {
        for _ in 0..64 {
            let x = world.random_range(i64::MIN, i64::MAX).expect("range");
            assert!(x < i64::MAX);
            assert_eq!(world.random_range(5, 6).expect("one value"), 5);
            let unit = world.random().expect("draw");
            assert!((0.0..1.0).contains(&unit));
        }
        assert!(world.random_range(2, 2).is_err());
    });
}

#[test]
fn a_revision_round_trips_canonically() {
    let world = GameWorld::new(0);
    spawn_block(&world, 0, [1.5, -2.0, 0.25]);
    hook(&world, 0, |w| {
        w.spawn(Bundle::player().tag(Tag(3))).expect("open")
    });
    world.commit();
    world.step(1.0 / 60.0, &mut Vec::new());
    let store = world.revision();
    let bytes = store.encode();
    let (like, _) = world::fresh_store();
    let back = storage::Store::adopt(&like, &bytes).expect("decodes");
    assert_eq!(back.hash(), store.hash());
    assert_eq!(back.encode(), bytes);
}

#[test]
fn a_character_lands_on_a_block_and_stands() {
    let world = GameWorld::new(0);
    let (floor, player) = hook(&world, 0, |w| {
        let floor = w
            .spawn(Bundle::new(BodyKind::Block, Vec3::new(10.0, 1.0, 10.0)))
            .expect("open");
        let player = w
            .spawn(Bundle::player().at(Vec3::new(0.0, 2.0, 0.0)))
            .expect("open");
        (floor, player)
    });
    world.commit();
    let mut began = Vec::new();
    for tick in 0..240 {
        world.begin_tick(tick);
        world.step(1.0 / 240.0, &mut began);
    }
    assert_eq!(world.position(player), Some(Vec3::new(0.0, 0.5 + 0.9, 0.0)));
    assert!(world.store().get::<Character>(player).unwrap().on_floor);
    assert!(began.is_empty(), "blocks report no contacts: {floor}");
}

/// A character walking into a terrace steps up onto it; one walking into a
/// wall, or a terrace with a ceiling over it, stops at its face.
#[test]
fn a_character_walks_up_a_terrace_but_not_a_wall() {
    let walk = |ledge: f32, ceiling: bool| {
        let world = GameWorld::new(0);
        let player = hook(&world, 0, |w| {
            let block = |size: Vec3, at: Vec3| {
                w.spawn(Bundle::new(BodyKind::Block, size).at(at))
                    .expect("open")
            };
            block(Vec3::new(20.0, 1.0, 20.0), Vec3::new(0.0, -0.5, 0.0));
            block(Vec3::new(4.0, ledge, 4.0), Vec3::new(4.0, ledge * 0.5, 0.0));
            if ceiling {
                block(Vec3::new(4.0, 1.0, 4.0), Vec3::new(4.0, ledge + 1.5, 0.0));
            }
            w.spawn(Bundle::player().at(Vec3::new(0.0, 0.9, 0.0)))
                .expect("open")
        });
        world.commit();
        let mut began = Vec::new();
        for tick in 0..60 {
            world.begin_tick(tick);
            hook(&world, 0, |w| w.walk(player, 4.0, 0.0).expect("open"));
            world.commit();
            world.step(1.0 / 60.0, &mut began);
        }
        world.position(player).expect("alive")
    };
    let up = walk(0.5, false);
    assert!(up.x > 3.0, "it walked on: {up:?}");
    assert!((up.y - (0.5 + 0.9)).abs() < 1e-4, "on the terrace: {up:?}");
    let wall = walk(1.0, false);
    assert!(
        (wall.x - 1.6).abs() < 1e-4 && (wall.y - 0.9).abs() < 1e-4,
        "{wall:?}"
    );
    let low = walk(0.5, true);
    assert!((low.x - 1.6).abs() < 1e-4, "no headroom: {low:?}");
}

/// The physics step without a broadphase: every character against every
/// block (the static boxes, then the block bodies in query order), every
/// pair tested for contact.
fn reference_step(
    b: &mut world::Bodies,
    statics: &[world::ResidentStatic],
    dt: f32,
    began: &mut Vec<(EntityId, EntityId)>,
) {
    let order = b.order.clone();
    let boxes: Vec<_> = statics
        .iter()
        .flat_map(|c| {
            let kept = c.data.boxes.iter().enumerate();
            kept.filter(|(i, _)| !c.removed.contains(*i))
                .map(|(_, x)| (x.at, x.half))
        })
        .collect();
    for &slot in &order {
        let slot = slot as usize;
        if b.kind[slot] != BodyKind::Character {
            continue;
        }
        let push = core::mem::take(&mut b.push[slot]);
        b.vel[slot][0] = push[0];
        b.vel[slot][2] = push[2];
        b.vel[slot][1] += push[1] - GRAVITY * dt;
        b.floor[slot] = false;
        for axis in [1, 0, 2] {
            let speed = b.vel[slot][axis];
            if speed == 0.0 {
                continue;
            }
            b.pos[slot][axis] += speed * dt;
            let blocks: Vec<world::BlockBox> = boxes
                .iter()
                .copied()
                .chain(
                    order
                        .iter()
                        .map(|&o| o as usize)
                        .filter(|&o| b.kind[o] == BodyKind::Block)
                        .map(|o| (b.pos[o], b.half[o])),
                )
                .collect();
            for &other in &blocks {
                if b.overlap_box(slot, other, axis) {
                    let blocked =
                        |b: &world::Bodies| blocks.iter().any(|&o| b.overlap_box(slot, o, axis));
                    if axis != 1 && b.step_up_box(slot, other, axis, blocked) {
                        continue;
                    }
                    b.resolve_box(slot, other, axis, speed);
                }
            }
        }
    }
    let mut now = Vec::new();
    for (i, &a) in order.iter().enumerate() {
        if b.kind[a as usize] != BodyKind::Character {
            continue;
        }
        for (j, &o) in order.iter().enumerate() {
            let pairs = match b.kind[o as usize] {
                BodyKind::Sensor | BodyKind::Dynamic => true,
                BodyKind::Character => j > i,
                BodyKind::Block | BodyKind::Kinematic => false,
            };
            if pairs && b.touch(a as usize, o as usize) {
                now.push((i.min(j), i.max(j)));
            }
        }
    }
    now.sort_unstable();
    let mut contacts: Vec<_> = now
        .iter()
        .map(|&(i, j)| (b.id(order[i] as usize), b.id(order[j] as usize)))
        .collect();
    for &pair in &contacts {
        if b.contacts.binary_search(&pair).is_err() {
            began.push(pair);
        }
    }
    contacts.sort_unstable();
    b.contacts = contacts;
}

/// A write the grid test makes to both worlds.
#[derive(Debug, Clone, Copy)]
enum Command {
    Walk(EntityId, f32, f32),
    Jump(EntityId, f32),
    Teleport(EntityId, [f32; 3]),
}

/// A deterministic test source of numbers.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        self.0 >> 33
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * (self.next() % 10_000) as f32 / 10_000.0
    }

    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn random_desc(rng: &mut Lcg) -> Bundle {
    let kind = [
        BodyKind::Character,
        BodyKind::Block,
        BodyKind::Block,
        BodyKind::Sensor,
    ][rng.pick(4) as usize];
    let size = if rng.pick(10) == 0 {
        Vec3::new(
            rng.range(10.0, 60.0),
            rng.range(0.5, 2.0),
            rng.range(10.0, 60.0),
        )
    } else {
        Vec3::new(
            rng.range(0.2, 3.0),
            rng.range(0.2, 3.0),
            rng.range(0.2, 3.0),
        )
    };
    let at = Vec3::new(
        rng.range(-20.0, 20.0),
        rng.range(-3.0, 6.0),
        rng.range(-20.0, 20.0),
    );
    Bundle::new(kind, size).at(at)
}

/// A static cell of `n` random boxes, a floor among them now and then.
fn random_statics(rng: &mut Lcg, n: usize) -> Arc<crate::level::StaticCell> {
    let boxes = (0..n)
        .map(|_| {
            let desc = random_desc(rng);
            crate::level::StaticBox {
                one_way: false,
                decor: false,
                at: desc.placed().unwrap_or_default(),
                half: desc.half_extents().unwrap_or([0.5; 3]),
            }
        })
        .collect();
    Arc::new(crate::level::StaticCell {
        boxes,
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
}

#[test]
fn the_grid_step_equals_testing_every_pair() {
    grid_step_equals_testing_every_pair(false);
}

/// Characters at rest on pedestals while the blocks around them move, go,
/// come, and static cells under them load, unload and lose boxes: each
/// step as if every block were tested again.
#[test]
fn resting_characters_see_every_block_change_around_them() {
    let pedestal = |x: f32, z: f32| crate::level::StaticBox {
        one_way: false,
        decor: false,
        at: [x, 0.5, z],
        half: [0.5; 3],
    };
    for seed in 0..10 {
        let mut rng = Lcg(seed);
        let fast = GameWorld::new(0);
        let slow = GameWorld::new(0);
        let (mut began_fast, mut began_slow) = (Vec::new(), Vec::new());
        let floor = Arc::new(crate::level::StaticCell {
            boxes: alloc::vec![crate::level::StaticBox {
                one_way: false,
                decor: false,
                at: [0.0, -2.5, 0.0],
                half: [40.0, 0.5, 40.0],
            }],
            batches: Vec::new(),
            scatter: Vec::new(),
            terrain: Vec::new(),
            tiles: Vec::new(),
        });
        for world in [&fast, &slow] {
            world.load_static(Some((0, 0)), floor.clone());
        }
        let spots: Vec<(f32, f32)> = (0..48)
            .map(|i| ((i % 8) as f32 * 3.0 - 12.0, (i / 8) as f32 * 3.0 - 9.0))
            .collect();
        let mut blocks: Vec<EntityId> = Vec::new();
        for tick in 0..300u64 {
            let mut spawns = Vec::new();
            let mut moves = Vec::new();
            let mut removes = Vec::new();
            if tick == 0 {
                // Half the pedestals bodies, half in a static cell; a
                // character on each.
                for (i, &(x, z)) in spots.iter().enumerate() {
                    if i % 2 == 0 {
                        let block = Bundle::new(BodyKind::Block, Vec3::new(1.0, 1.0, 1.0));
                        spawns.push(block.at(Vec3::new(x, 0.5, z)));
                    }
                    let hero = Bundle::new(BodyKind::Character, Vec3::new(0.8, 1.6, 0.8));
                    spawns.push(hero.at(Vec3::new(x, 1.8, z)));
                }
            } else if tick > 20 {
                for _ in 0..rng.pick(3) {
                    let &(x, z) = &spots[rng.pick(spots.len() as u64) as usize];
                    match rng.pick(5) {
                        0 if !blocks.is_empty() => {
                            removes.push(blocks.swap_remove(rng.pick(blocks.len() as u64) as usize))
                        }
                        1 | 2 if !blocks.is_empty() => {
                            let id = blocks[rng.pick(blocks.len() as u64) as usize];
                            let to = [
                                x + rng.range(-0.6, 0.6),
                                rng.range(0.3, 0.7),
                                z + rng.range(-0.6, 0.6),
                            ];
                            moves.push((id, to));
                        }
                        _ => {
                            let size = Vec3::new(rng.range(0.4, 1.2), 1.0, rng.range(0.4, 1.2));
                            let at = Vec3::new(x + rng.range(-1.0, 1.0), 0.5, z);
                            spawns.push(Bundle::new(BodyKind::Block, size).at(at));
                        }
                    }
                }
                // The static pedestals come and go a cell at a time, and
                // lose a box now and then.
                let cell = Some((1, 0));
                match tick % 50 {
                    10 => {
                        let mut boxes: Vec<_> = spots
                            .iter()
                            .enumerate()
                            .filter(|&(i, _)| i % 2 == 1 && rng.pick(4) != 0)
                            .map(|(_, &(x, z))| pedestal(x, z))
                            .collect();
                        boxes.push(pedestal(rng.range(-12.0, 9.0), rng.range(-9.0, 6.0)));
                        let data = Arc::new(crate::level::StaticCell {
                            boxes,
                            batches: Vec::new(),
                            scatter: Vec::new(),
                            terrain: Vec::new(),
                            tiles: Vec::new(),
                        });
                        for world in [&fast, &slow] {
                            world.load_static(cell, data.clone());
                        }
                    }
                    40 if fast.static_cells().iter().any(|c| c.0 == cell) => {
                        for world in [&fast, &slow] {
                            assert!(world.unload_static(cell));
                        }
                    }
                    25 | 30 if fast.static_cells().iter().any(|c| c.0 == cell) => {
                        let &(x, z) = &spots[2 * rng.pick(24) as usize + 1];
                        let promoted = [&fast, &slow].map(|world| {
                            world.begin_tick(tick);
                            hook(world, 0, |w| {
                                w.promote_static_at([x, 0.5, z]).expect("open")
                            })
                        });
                        assert_eq!(promoted[0], promoted[1]);
                        blocks.extend(promoted[0]);
                    }
                    _ => {}
                }
            }
            for world in [&fast, &slow] {
                world.begin_tick(tick);
                let made = hook(world, 0, |world| {
                    let made: Vec<_> = spawns
                        .iter()
                        .map(|desc| world.spawn(desc.clone()).expect("open"))
                        .collect();
                    for &(id, to) in &moves {
                        world.teleport(id, to).expect("open");
                    }
                    for &id in &removes {
                        world.remove(id).expect("open");
                    }
                    made
                });
                world.commit();
                if core::ptr::eq(world, &fast) {
                    let kinds = spawns.iter().map(|d| d.kind());
                    let new = made.into_iter().zip(kinds);
                    blocks.extend(
                        new.filter(|(_, k)| *k == Some(BodyKind::Block))
                            .map(|(id, _)| id),
                    );
                }
            }
            fast.step(1.0 / 60.0, &mut began_fast);
            slow.with_bodies(|b, statics| reference_step(b, statics, 1.0 / 60.0, &mut began_slow));
            assert_eq!(
                fast.revision().hash(),
                slow.revision().hash(),
                "seed {seed}, tick {tick}"
            );
            assert_eq!(began_fast, began_slow, "seed {seed}, tick {tick}");
        }
    }
}

/// Static cells loaded, unloaded and replaced while characters walk among
/// them and among block bodies step as if every static box were a block
/// before every block body.
#[test]
fn the_grid_step_with_static_cells_equals_testing_every_pair() {
    grid_step_equals_testing_every_pair(true);
}

fn grid_step_equals_testing_every_pair(statics: bool) {
    for seed in 0..12 {
        let mut rng = Lcg(seed);
        let fast = GameWorld::new(0);
        let slow = GameWorld::new(0);
        let mut began_fast = Vec::new();
        let mut began_slow = Vec::new();
        for tick in 0..240 {
            if statics {
                let change = match tick {
                    0 => Some((Some((0, 0)), Some(random_statics(&mut rng, 30)))),
                    1 => Some((Some((-1, 0)), Some(random_statics(&mut rng, 20)))),
                    2 => Some((None, Some(random_statics(&mut rng, 10)))),
                    120 => Some((Some((-1, 0)), None)),
                    160 => Some((Some((0, 0)), Some(random_statics(&mut rng, 25)))),
                    200 => Some((Some((3, 1)), Some(random_statics(&mut rng, 5)))),
                    _ => None,
                };
                if let Some((cell, data)) = change {
                    for world in [&fast, &slow] {
                        match &data {
                            Some(data) => world.load_static(cell, data.clone()),
                            None => assert!(world.unload_static(cell)),
                        }
                    }
                }
                // Now and then a static box is promoted out of its cell
                // into a block entity.
                if tick % 30 == 15 {
                    let cells = fast.static_cells();
                    let (_, _, data) = &cells[rng.pick(cells.len() as u64) as usize];
                    let data = data.as_ref().expect("the data");
                    let point = data.boxes[rng.pick(data.boxes.len() as u64) as usize].at;
                    let promoted = [&fast, &slow].map(|world| {
                        world.begin_tick(tick);
                        hook(world, 0, |w| w.promote_static_at(point).expect("open"))
                    });
                    assert_eq!(promoted[0], promoted[1]);
                }
            }
            // The same commands to both worlds: spawns early, then walks,
            // jumps, teleports into the level and removals.
            let ids = fast.entities();
            let mut commands = Vec::new();
            let mut removes = Vec::new();
            let spawns = if tick < 3 {
                40
            } else {
                u64::from(rng.pick(8) == 0)
            };
            for _ in 0..spawns {
                commands.push(None);
            }
            for &id in &ids {
                match rng.pick(40) {
                    0..=19 => commands.push(Some(Command::Walk(
                        id,
                        rng.range(-8.0, 8.0),
                        rng.range(-8.0, 8.0),
                    ))),
                    20 => commands.push(Some(Command::Jump(id, rng.range(2.0, 12.0)))),
                    21 => commands.push(Some(Command::Teleport(
                        id,
                        [
                            rng.range(-20.0, 20.0),
                            rng.range(-2.0, 5.0),
                            rng.range(-20.0, 20.0),
                        ],
                    ))),
                    22 => removes.push(id),
                    _ => {}
                }
            }
            let descs: Vec<_> = commands
                .iter()
                .map(|c| {
                    c.as_ref()
                        .map_or_else(|| Some(random_desc(&mut rng)), |_| None)
                })
                .collect();
            for world in [&fast, &slow] {
                world.begin_tick(tick);
                hook(world, 0, |world| {
                    for (command, desc) in commands.iter().zip(&descs) {
                        match (command, desc) {
                            (Some(Command::Walk(id, x, z)), _) => {
                                world.walk(*id, *x, *z).expect("open")
                            }
                            (Some(Command::Jump(id, v)), _) => world.jump(*id, *v).expect("open"),
                            (Some(Command::Teleport(id, to)), _) => {
                                world.teleport(*id, *to).expect("open")
                            }
                            (None, Some(desc)) => drop(world.spawn(desc.clone()).expect("open")),
                            (None, None) => unreachable!(),
                        }
                    }
                    for &id in &removes {
                        world.remove(id).expect("open");
                    }
                });
                world.commit();
            }
            fast.step(1.0 / 60.0, &mut began_fast);
            slow.with_bodies(|b, statics| reference_step(b, statics, 1.0 / 60.0, &mut began_slow));
            assert_eq!(
                fast.revision().hash(),
                slow.revision().hash(),
                "seed {seed}, tick {tick}"
            );
            assert_eq!(began_fast, began_slow, "seed {seed}, tick {tick}");
        }
        assert!(!began_fast.is_empty(), "seed {seed} met no contact");
    }
}

#[test]
fn the_scenery_takes_only_what_it_can_draw() {
    use kit::Scenery;
    let mut s = Scenery::default();
    assert!(s.set_water(1.0, 2.0).is_err(), "a swell past an open sea");
    assert!(s.set_water(f64::NAN, 0.5).is_err());
    assert!(s.set_grass(4, 60.0, 0.5).is_err(), "no fifth terrain layer");
    assert!(s.set_grass(0, 0.0, 0.5).is_err());
    assert!(s.set_grass(0, 60.0, 5.0).is_err());
    let at = Vec3::new(0.0, 1.0, 0.0);
    assert!(
        s.add_mist(at, Vec3::new(1.0, 0.0, 1.0), 0.1, Vec3::ONE)
            .is_err()
    );
    assert!(s.add_mist(at, Vec3::ONE, -0.1, Vec3::ONE).is_err());
    assert!(s.set_sky(Vec3::ZERO, 0.0).is_err(), "a sun somewhere");
    assert!(s.set_reflections(1.5).is_err());
    assert!(s.water().is_none() && s.grass().is_none() && s.mist().is_empty());
    assert!(!s.animates());

    let before = s.revision();
    s.set_water(1.0, 0.25).expect("water");
    s.set_sky(Vec3::new(0.0, 2.0, 0.0), 0.5).expect("a sky");
    assert_eq!(
        s.sky().map(|k| k.sun),
        Some(Vec3::new(0.0, 1.0, 0.0)),
        "made a unit"
    );
    assert!(s.revision() > before && s.animates());
    for k in 0..kit::MAX_MIST + 1 {
        s.add_mist(Vec3::new(k as f32, 0.0, 0.0), Vec3::ONE, 0.1, Vec3::ONE)
            .expect("mist");
    }
    assert_eq!(s.mist().len(), kit::MAX_MIST);
    assert_eq!(s.mist()[0].centre.x, 1.0, "the oldest went");
}

#[test]
fn an_effect_follows_its_entity_and_goes_with_it() {
    use kit::{Effect, Finish, Scenery};
    let world = GameWorld::new(3);
    let block = spawn_block(&world, 0, [1.0, 2.0, 3.0]);
    world.commit();
    let mut s = Scenery::default();
    s.set_effect(block, Effect::Fire);
    s.set_casting(block, true);
    s.set_finish(block, Finish::Glass);
    s.trample(block);
    assert_eq!(s.effects().count(), 0, "not placed before a frame");
    s.end_frame(0.5, &world, 1.0);
    let placed: Vec<_> = s.effects().map(|e| (e.effect, e.at, e.started)).collect();
    assert_eq!(
        placed,
        [(Effect::Fire, Some(Vec3::new(1.0, 2.0, 3.0)), 0.0)]
    );
    assert_eq!(s.trampled(), [Vec3::new(1.0, 2.0, 3.0)]);
    // The same effect again keeps its age; another starts over.
    s.set_effect(block, Effect::Fire);
    assert_eq!(s.effects().next().map(|e| e.started), Some(0.0));
    s.set_effect(block, Effect::Smoke);
    assert_eq!(s.effects().next().map(|e| e.started), Some(0.5));
    assert!(s.casts(block) && s.finish(block) == Finish::Glass && s.has_finishes());

    hook(&world, 0, |w| w.remove(block).expect("open"));
    world.commit();
    s.end_frame(0.5, &world, 1.0);
    assert_eq!(s.effects().count(), 0);
    assert!(s.trampled().is_empty());
    assert!(!s.casts(block) && s.finish(block) == Finish::Plain && !s.has_finishes());
    assert_eq!(s.clock(), 1.0);
}
