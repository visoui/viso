//! A viewport's fill of a World with many static boxes: 49 resident cells
//! of 2000 Kit boxes each (cubes, trees, rocks and barrels), one walker
//! moving each tick, so every frame draws anew. Prints the fill's time a
//! frame and the instances it hands the renderer; then the same with a
//! cell loaded and one unloaded every 30 frames.
//!
//! Run release (`cargo bench -p viso-game-view --bench viewport_fill`).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::kit::Model;
use viso_game::level::{StaticBatch, StaticMesh};
use viso_game::{Scheduler, StaticBox, StaticCell};
use viso_game_view::WorldScene;
use viso_ui::scene3d::SceneFrame;

const CELL: f32 = 32.0;
const SIDE: i32 = 7;
const BOXES: usize = 2000;
const FRAMES: usize = 600;

const WALKER: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

system Walk implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(2.0f32, 0.9f32, 2.0f32)).tag(GameTag::player));
    }

    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            let at = frame.world.position(id);
            frame.physics.teleport(id, Vec3F32::new(at.x + 0.1f32, 0.9f32, at.z));
        }
    }
}
"#;

fn game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(WALKER, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// Cell `(cx, cz)`'s boxes, a model of four for each in turn.
fn cell(cx: i32, cz: i32) -> Arc<StaticCell> {
    let models = [Model::Cube, Model::Tree, Model::Rock, Model::Barrel];
    let boxes: Vec<StaticBox> = (0..BOXES)
        .map(|i| {
            let (u, v) = ((i % 45) as f32 * 0.7, (i / 45) as f32 * 0.7);
            StaticBox {
                at: [cx as f32 * CELL + 0.5 + u, 0.5, cz as f32 * CELL + 0.5 + v],
                half: [0.3, 0.5, 0.3],
            }
        })
        .collect();
    let batches = models
        .iter()
        .enumerate()
        .map(|(m, &model)| StaticBatch {
            mesh: StaticMesh::Kit(model),
            boxes: (0..BOXES as u32).filter(|i| *i as usize % 4 == m).collect(),
        })
        .collect();
    Arc::new(StaticCell { boxes, batches })
}

fn run(game: &mut Scheduler, churn: bool) -> (Vec<f64>, usize) {
    let mut scene = WorldScene::default();
    let mut frame = SceneFrame::new();
    let mut ms = Vec::with_capacity(FRAMES);
    let mut instances = 0;
    for f in 0..FRAMES {
        if churn && f % 30 == 0 {
            let k = (f / 30) as i32;
            game.world()
                .load_static(Some((SIDE + k, 0)), cell(SIDE + k, 0));
            game.world()
                .unload_static(Some((k % SIDE, k / SIDE % SIDE)));
        }
        game.step(1);
        let start = Instant::now();
        let drew = scene.fill(game, None, &mut frame);
        ms.push(start.elapsed().as_secs_f64() * 1e3);
        assert!(drew, "the walker moves every frame");
        instances = frame.batches().map(|(_, _, i)| i.len()).sum();
    }
    ms.sort_by(f64::total_cmp);
    (ms, instances)
}

fn main() {
    let mut game = game();
    for cx in 0..SIDE {
        for cz in 0..SIDE {
            game.world().load_static(Some((cx, cz)), cell(cx, cz));
        }
    }
    for (name, churn) in [("steady", false), ("churn", true)] {
        let (ms, instances) = run(&mut game, churn);
        println!(
            "{name:>7}: fill p50 {:.3} ms  p99 {:.3} ms  max {:.3} ms  {instances} instances",
            ms[ms.len() / 2],
            ms[ms.len() * 99 / 100],
            ms[ms.len() - 1]
        );
    }
}
