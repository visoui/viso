//! What a rollback snapshot of a rigid world costs per tick, against the
//! step it follows, and against the same game on the arcade engine: a
//! pyramid of crates, measured while it settles awake and once it sleeps.
//!
//! `cargo run --release -p viso-game-rigid --example save_cost`

use std::rc::Rc;
use std::time::Instant;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game_rigid::Rigid;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(400.0f32, 1.0f32, 400.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        for i in 0..BASE {
            for j in i..BASE {
                let x = (i as F32 + 1.0f32) * 0.5f32 + (j - i) as F32 - 0.5f32 * BASE as F32;
                cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(x, 0.5f32 + i as F32, 0.0f32)));
            }
        }
    }
}
"#;

fn game(base: u32, rigid: bool) -> Scheduler {
    let source = SCENE.replace("BASE", &base.to_string());
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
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
    if rigid {
        Scheduler::with_physics(vm, 1, Box::new(Rigid::new())).expect("a game")
    } else {
        Scheduler::new(vm).expect("a game")
    }
}

/// The mean step and snapshot of `ticks` ticks, in µs, and the engine's
/// saved bytes.
fn measure(game: &mut Scheduler, ticks: u32) -> (f64, f64, usize) {
    let mut snap = game.snapshot();
    let (mut step, mut save) = (0.0, 0.0);
    for _ in 0..ticks {
        let t = Instant::now();
        game.step(1);
        step += t.elapsed().as_secs_f64();
        let t = Instant::now();
        game.snapshot_into(&mut snap);
        save += t.elapsed().as_secs_f64();
    }
    let n = f64::from(ticks) / 1e6;
    (step / n, save / n, snap.physics().map_or(0, |b| b.len()))
}

fn main() {
    println!("bodies  engine   phase    step µs   snapshot µs   snap/step   engine bytes");
    for base in [20, 45] {
        for rigid in [false, true] {
            let mut g = game(base, rigid);
            let bodies = g.world().entities().len() - 1;
            g.step(2);
            let name = if rigid { "rigid" } else { "arcade" };
            let (step, save, bytes) = measure(&mut g, 20);
            println!(
                "{bodies:6}  {name:6}   awake  {step:9.1}   {save:11.1}   {:8.1}%   {bytes:12}",
                100.0 * save / step
            );
            g.step(600);
            let (step, save, bytes) = measure(&mut g, 60);
            println!(
                "{bodies:6}  {name:6}   asleep {step:9.1}   {save:11.1}   {:8.1}%   {bytes:12}",
                100.0 * save / step
            );
        }
    }
}
