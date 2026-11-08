// What a world snapshot costs per tick, against the step it would follow:
// pyramids of boxes, sleeping off so every body stays awake and in contact.
//
// `cargo run --release -p viso-box3d --example snapshot_cost`

use std::time::Instant;

use viso_box3d::body::create_body;
use viso_box3d::hull::make_box_hull;
use viso_box3d::math_functions::pos;
use viso_box3d::physics_world::*;
use viso_box3d::recording::{RecBuffer, Recording};
use viso_box3d::recording_replay::load_registry;
use viso_box3d::shape::create_hull_shape;
use viso_box3d::types::*;
use viso_box3d::world_fork::{WorldState, world_load_state, world_save_state};
use viso_box3d::world_snapshot::{deserialize_into_shell, serialize_world};

fn pyramid(base: i32) -> (World, usize) {
    let world_def = default_world_def();
    let mut world = create_world(&world_def);
    world_enable_sleeping(&mut world, false);
    let mut ground = default_body_def();
    ground.position = pos(0.0, -1.0, 0.0);
    let ground = create_body(&mut world, &ground);
    create_hull_shape(&mut world, ground, &default_shape_def(), &make_box_hull(400.0, 1.0, 400.0));
    let mut body = default_body_def();
    body.body_type = BodyType::Dynamic;
    let mut shape = default_shape_def();
    shape.density = 100.0;
    let h = 0.5f32;
    let hull = make_box_hull(h, h, h);
    let mut count = 0;
    for i in 0..base {
        let y = (2.0 * i as f32 + 1.0) * h;
        for j in i..base {
            let x = (i as f32 + 1.0) * h + 2.0 * (j - i) as f32 * h - h * base as f32;
            body.position = pos(x, y, 0.0);
            let id = create_body(&mut world, &body);
            create_hull_shape(&mut world, id, &shape, &hull);
            count += 1;
        }
    }
    (world, count)
}

fn main() {
    const DT: f32 = 1.0 / 60.0;
    const SUBSTEPS: i32 = 4;
    const RUNS: u32 = 100;
    println!("bodies   step µs   save µs   save/step   bytes      load µs   fork µs   fork/step   fork load µs");
    for base in [20, 45, 90] {
        let (mut world, bodies) = pyramid(base);
        for _ in 0..60 {
            world_step(&mut world, DT, SUBSTEPS);
        }
        let started = Instant::now();
        for _ in 0..RUNS {
            world_step(&mut world, DT, SUBSTEPS);
        }
        let step = started.elapsed().as_secs_f64() * 1e6 / f64::from(RUNS);

        let mut bytes = 0;
        let mut image = Vec::new();
        let mut registry = Vec::new();
        let started = Instant::now();
        for _ in 0..RUNS {
            let mut buf = RecBuffer::new();
            let mut rec = Recording::new();
            bytes = serialize_world(&world, &mut buf, &mut rec) as usize;
            viso_box3d::recording::write_registry(&mut rec);
            image = std::hint::black_box(buf.data);
            registry = rec.buffer.data;
        }
        let save = started.elapsed().as_secs_f64() * 1e6 / f64::from(RUNS);

        let rdr = load_registry(&registry).expect("the registry loads");
        let started = Instant::now();
        for _ in 0..RUNS {
            let mut shell = create_world(&default_world_def());
            assert!(deserialize_into_shell(&image, &mut shell, &rdr));
            std::hint::black_box(&shell);
        }
        let load = started.elapsed().as_secs_f64() * 1e6 / f64::from(RUNS);
        let mut state = WorldState::default();
        world_save_state(&world, &mut state);
        let started = Instant::now();
        for _ in 0..RUNS {
            world_save_state(&world, &mut state);
            std::hint::black_box(&state);
        }
        let fork = started.elapsed().as_secs_f64() * 1e6 / f64::from(RUNS);
        let mut shell = create_world(&default_world_def());
        world_enable_sleeping(&mut shell, false);
        let started = Instant::now();
        for _ in 0..RUNS {
            world_load_state(&mut shell, &state);
            std::hint::black_box(&shell);
        }
        let fork_load = started.elapsed().as_secs_f64() * 1e6 / f64::from(RUNS);
        // The fork steps on as the world does.
        for _ in 0..30 {
            world_step(&mut world, DT, SUBSTEPS);
            world_step(&mut shell, DT, SUBSTEPS);
        }
        let (mut a, mut b) = (WorldState::default(), WorldState::default());
        world_save_state(&world, &mut a);
        world_save_state(&shell, &mut b);
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "the fork diverged");
        println!(
            "{bodies:6}   {step:7.1}   {save:7.1}   {:8.1}%   {bytes:9}   {load:7.1}   {fork:7.1}   {:8.1}%   {fork_load:7.1}",
            100.0 * save / step,
            100.0 * fork / step
        );
    }
}
