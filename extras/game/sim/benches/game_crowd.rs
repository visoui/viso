//! A crowd at simulation LOD: nav agents walking back and forth over a
//! field of 32 m regions, the regions within 48 m of the player active and
//! the rest dormant. A tick of 100k agents of which 6k are active against
//! a world of those 6k alone: what the dormant ones cost.
//!
//! Run release: `cargo bench -p viso-game --bench game_crowd`.

use std::rc::Rc;
use std::time::Instant;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_behavior::{Budget, CellSize, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{ActivityConfig, Scheduler, Tag};

const CELL: f32 = 32.0;
/// Agents 1.6 m apart.
const SPACING: f32 = 1.6;

/// `side` × `side` agents from the origin, or only those for which the
/// `.vs` condition `keep` on `x` and `z` holds.
fn source(side: i64, keep: Option<&str>) -> String {
    let half = side as f32 * SPACING * 0.5;
    let spawn = "list.push(cx.spawn(Bundle::character(size).at(Vec3F32::new(x, 0.9f32, z))));";
    let keep = match keep {
        Some(cond) => format!("if {cond} {{ {spawn} }}"),
        None => spawn.to_owned(),
    };
    let field = side as f32 * SPACING + 20.0;
    format!(
        r#"
import viso::game::{{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId, GameTag}};
import viso::math::Vec3F32;

export system Crowd implements Startup + FixedUpdate {{
    state people: List<EntityId> = [];
    state ticks = 0;

    action startup(cx: GameStart) {{
        cx.spawn(Bundle::block(Vec3F32::new({field}f32, 1.0f32, {field}f32)).at(Vec3F32::new({half}f32, -0.5f32, {half}f32)));
        cx.spawn(Bundle::player().at(Vec3F32::new({half}f32, 0.9f32, {half}f32)).tag(GameTag::player));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        let mut list: List<EntityId> = [];
        for i in 0..{side} {{
            for j in 0..{side} {{
                let x = (i as F32) * {SPACING}f32 + 0.3f32;
                let z = (j as F32) * {SPACING}f32 + 0.3f32;
                {keep}
            }}
        }}
        people = list;
    }}

    action fixed_update(frame: FixedFrame) {{
        ticks += 1;
        // Each sent 60 m along x at 0.25 m/s: four minutes of walking, longer
        // than the run, so every tick measured has the crowd on the move.
        if ticks == 1 {{
            for id in people {{
                let at = frame.world.position(id);
                frame.kit.go_to(id, Vec3F32::new(at.x + 60.0f32, 0.0f32, at.z), 0.25);
            }}
        }}
    }}
}}
"#
    )
}

fn game(source: &str) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = module
        .with_tick_rate(60)
        .expect("a tick rate")
        .with_cell_size(CellSize::new(CELL))
        .with_reduced_every(4);
    let budget = Budget {
        native_calls: u32::MAX,
        instructions: u64::MAX,
        memory: 1 << 32,
        ..Budget::default()
    };
    let mut vm = Vm::new(Rc::new(module), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

fn bench(c: &mut Criterion) {
    let side = 316;
    let config = ActivityConfig {
        active: 48.0,
        reduced: 48.0,
        focus: Tag(0),
        reduced_every: 4,
    };
    let mut g = c.benchmark_group("crowd");
    g.sample_size(20);
    // The player stands at 252.8 m on each axis, in cell 7: the cells within
    // 48 m are 6 to 9 each way but (9, 9), 15 cells of 400 agents.
    let active = "x >= 192.0f32 && x < 320.0f32 && z >= 192.0f32 && z < 320.0f32 && !(x >= 288.0f32 && z >= 288.0f32)";
    for (name, keep) in [("100k_6k_active", None), ("6k_alone", Some(active))] {
        let started = Instant::now();
        let mut game = game(&source(side, keep));
        game.world().set_activity(Some(config));
        // Past the first paths.
        game.step(3);
        let cells = game.counters().cells;
        eprintln!(
            "crowd/{name}: {} entities, cells {}/{} active, built in {:?}, {:?}",
            game.world().store().len(),
            cells.active,
            cells.resident,
            started.elapsed(),
            game.world().nav_stats(),
        );
        // A tick, averaged over 600 after the first paths.
        let ticks = 600;
        let started = Instant::now();
        game.step(ticks);
        let per = started.elapsed() / ticks;
        eprintln!(
            "crowd/{name}: {per:?} a tick, {:?}",
            game.world().nav_stats()
        );
        // Where a tick goes, by span.
        game.set_profiling(true);
        game.step(300);
        let profile = game.take_profile();
        game.set_profiling(false);
        let mut by: Vec<(String, u64)> = Vec::new();
        for tick in &profile.ticks {
            for span in &tick.spans {
                let label = profile.names[span.name as usize].clone();
                match by.iter_mut().find(|(n, _)| *n == label) {
                    Some(entry) => entry.1 += span.nanos,
                    None => by.push((label, span.nanos)),
                }
            }
        }
        by.sort_by_key(|entry| core::cmp::Reverse(entry.1));
        let count = profile.ticks.len().max(1) as u64;
        let total = profile.ticks.iter().map(|t| t.nanos).sum::<u64>() / count;
        let spans: Vec<String> = by
            .iter()
            .take(8)
            .map(|(n, ns)| format!("{n} {:.1} µs", (*ns / count) as f64 / 1000.0))
            .collect();
        eprintln!(
            "crowd/{name}: {:.1} µs a tick: {}",
            total as f64 / 1000.0,
            spans.join(", ")
        );
        g.bench_function(name, |b| b.iter(|| game.step(1)));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
