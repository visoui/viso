//! The rigid server per tick, against Box3D stepping the same bodies bare:
//! a pyramid of crates while it settles awake, and 10 000 crates resting
//! apart, asleep. Both on one thread, the difference is the server's sync
//! and write-back, and the scheduler's tick around them; the last column is
//! the server on its default workers.
//!
//! Then what holding the world a tick costs (a snapshot into one kept, as a
//! history or a rollback does, a tick stepped between): the pyramid with
//! and without 200 000 entities that have no body beside it, and the
//! crates asleep.
//!
//! `cargo bench -p viso-game-rigid --bench rigid_world` (release).

use std::rc::Rc;
use std::time::Instant;

use viso_behavior::{Budget, Vm};
use viso_box3d::body::create_body;
use viso_box3d::hull::make_box_hull;
use viso_box3d::math_functions::vec3;
use viso_box3d::physics_world::{World, create_world, world_get_awake_body_count, world_step};
use viso_box3d::shape::create_hull_shape;
use viso_box3d::types::{BodyType, default_body_def, default_shape_def, default_world_def};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{GRAVITY, Scheduler};
use viso_game_rigid::{Rigid, default_workers};

const DT: f32 = 1.0 / 60.0;

/// The crates' centres: a pyramid of `base` along x, or a `side` × `side`
/// grid 2 m apart.
fn pyramid(base: i32) -> Vec<[f32; 3]> {
    let mut out = Vec::new();
    for i in 0..base {
        for j in i..base {
            let x = (i as f32 + 1.0) * 0.5 + (j - i) as f32 - 0.5 * base as f32;
            out.push([x, 0.5 + i as f32, 0.0]);
        }
    }
    out
}

fn grid(side: i32) -> Vec<[f32; 3]> {
    let mut out = Vec::new();
    for i in 0..side {
        for j in 0..side {
            out.push([
                2.0 * (i - side / 2) as f32,
                0.5,
                2.0 * (j - side / 2) as f32,
            ]);
        }
    }
    out
}

fn game(crates: &[[f32; 3]], bare: u32, workers: u32) -> Scheduler {
    let mut source = String::from(
        r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup {
    action startup(cx: GameStart) {
        for i in 0..BARE {
            cx.world.create();
        }
        cx.spawn(Bundle::block(Vec3F32::new(400.0f32, 1.0f32, 400.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let unit = Shape::cuboid(Vec3F32::new(1.0f32, 1.0f32, 1.0f32));
        let at: List<Vec3F32> = ["#,
    );
    for (i, [x, y, z]) in crates.iter().enumerate() {
        if i > 0 {
            source.push_str(", ");
        }
        source.push_str(&format!("Vec3F32::new({x:?}f32, {y:?}f32, {z:?}f32)"));
    }
    source.push_str(
        r#"];
        for p in at {
            cx.spawn(Bundle::rigid(unit).at(p));
        }
    }
}
"#,
    );
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let source = source.replace("BARE", &bare.to_string());
    let compiled = compile_file_in(&source, &origin, viso_game::natives());
    assert!(compiled.errors().next().is_none());
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let budget = Budget {
        instructions: u64::MAX,
        memory: u64::MAX,
        native_calls: u32::MAX,
        ..Budget::default()
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_physics(vm, 1, Box::new(Rigid::new().workers(workers))).expect("a game")
}

/// The same bodies in a bare world, as the server makes them.
fn bare(crates: &[[f32; 3]]) -> World {
    let mut def = default_world_def();
    def.gravity = vec3(0.0, -GRAVITY, 0.0);
    def.worker_count = 0;
    let mut world = create_world(&def);
    let mut shape = default_shape_def();
    shape.base_material.friction = 0.5;
    let mut ground = default_body_def();
    ground.position = vec3(0.0, -0.5, 0.0);
    let ground = create_body(&mut world, &ground);
    create_hull_shape(
        &mut world,
        ground,
        &shape,
        &make_box_hull(200.0, 0.5, 200.0),
    );
    let hull = make_box_hull(0.5, 0.5, 0.5);
    let mut body = default_body_def();
    body.body_type = BodyType::Dynamic;
    for &[x, y, z] in crates {
        body.position = vec3(x, y, z);
        let id = create_body(&mut world, &body);
        create_hull_shape(&mut world, id, &shape, &hull);
    }
    world
}

/// The mean µs a tick over ticks `from..to` of the server on one thread,
/// of bare Box3D and of the server on its default workers, each the median
/// of `ROUNDS` rounds taken in turn (a round alone is a few ms, short enough
/// for the clock ramping up to move it), and Box3D's awake bodies at the end.
fn measure(crates: &[[f32; 3]], from: u32, to: u32) -> (f64, f64, f64, i32) {
    const ROUNDS: usize = 7;
    let mut server = [0.0; ROUNDS];
    let mut raw = [0.0; ROUNDS];
    let mut spread = [0.0; ROUNDS];
    let mut awake = 0;
    let server_tick = |workers: u32| {
        let mut game = game(crates, 0, workers);
        game.step(from);
        let t = Instant::now();
        game.step(to - from);
        t.elapsed().as_secs_f64() * 1e6 / f64::from(to - from)
    };
    for round in 0..ROUNDS {
        server[round] = server_tick(1);

        let mut world = bare(crates);
        for _ in 0..from {
            world_step(&mut world, DT, 4);
        }
        let t = Instant::now();
        for _ in from..to {
            world_step(&mut world, DT, 4);
        }
        raw[round] = t.elapsed().as_secs_f64() * 1e6 / f64::from(to - from);
        awake = world_get_awake_body_count(&world);

        spread[round] = server_tick(default_workers());
    }
    (
        median(&mut server),
        median(&mut raw),
        median(&mut spread),
        awake,
    )
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn main() {
    let workers = default_workers();
    println!(
        "scene                     server µs   box3d µs   server/box3d   on {workers} µs   awake"
    );
    for (name, crates, from, to) in [
        ("pyramid 210, settling", pyramid(20), 2, 62),
        ("pyramid 1035, settling", pyramid(45), 2, 62),
        ("10k apart, asleep", grid(100), 300, 420),
    ] {
        let (server, raw, spread, awake) = measure(&crates, from, to);
        println!(
            "{name:24}  {server:9.1}   {raw:8.1}   {:11.2}x   {spread:7.1}   {awake:5}",
            server / raw
        );
    }
    println!("held                      hold µs");
    for (name, crates, bare, from) in [
        ("pyramid 210", pyramid(20), 0, 30),
        ("pyramid 210 + 200k bare", pyramid(20), 200_000, 30),
        ("10k apart, asleep", grid(100), 0, 300),
    ] {
        let mut game = game(&crates, bare, default_workers());
        game.step(from);
        let mut held = game.snapshot();
        let mut spent = 0.0;
        for _ in 0..60 {
            game.step(1);
            let t = Instant::now();
            game.snapshot_into(&mut held);
            spent += t.elapsed().as_secs_f64();
        }
        let us = spent * 1e6 / 60.0;
        println!("{name:24}  {us:9.1}");
    }
}
