//! A viewport's fill of a World with many static boxes: 49 resident cells
//! of 2000 Kit boxes each (cubes, trees, rocks and barrels), one walker
//! moving each tick, so every frame draws anew. Prints the fill's time a
//! frame and the instances it hands the renderer; then the same with a
//! cell loaded and one unloaded every 30 frames. Then a crowd of 4000
//! blocks, still and then all moved each tick: the fill, and the fill with
//! the renderer's frame on a small CpuRaster target, and the instance
//! bytes it uploads a frame.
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

/// 4000 blocks on a grid; `moving`, each is moved a step each tick.
fn crowd_source(moving: bool) -> String {
    let step = if moving {
        "for id in frame.world.tagged(GameTag::ally) {\n\
             let at = frame.world.position(id);\n\
             frame.physics.teleport(id, Vec3F32::new(at.x + 0.05f32, 0.9f32, at.z));\n\
         }"
    } else {
        ""
    };
    format!(
        "{WALKER}\n\
         system Crowd implements Startup + FixedUpdate {{\n\
             action startup(cx: GameStart) {{\n\
                 for i in 0..4000 {{\n\
                     let x = (i % 64) as F32 * 1.5f32;\n\
                     let z = (i / 64) as F32 * 1.5f32 + 4.0f32;\n\
                     cx.spawn(Bundle::block(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(Vec3F32::new(x, 0.9f32, z)).tag(GameTag::ally));\n\
                 }}\n\
             }}\n\
             action fixed_update(frame: FixedFrame) {{\n{step}\n}}\n\
         }}\n"
    )
}

fn game() -> Scheduler {
    game_of(WALKER)
}

fn game_of(source: &str) -> Scheduler {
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
    let module = module.with_tick_rate(60).expect("a tick rate");
    // The crowd spawns 4000 bodies and moves them each tick: past the
    // default per-call budgets.
    let budget = Budget {
        instructions: 1 << 40,
        memory: 1 << 34,
        depth: 256,
        native_calls: u32::MAX,
    };
    let mut vm = Vm::new(Rc::new(module), budget);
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
                one_way: false,
                decor: false,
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
    Arc::new(StaticCell {
        boxes,
        batches,
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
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
        instances = frame.batches().map(|(_, _, i)| i.len()).sum::<usize>()
            + frame.groups().map(|g| g.instance_count()).sum::<usize>();
    }
    ms.sort_by(f64::total_cmp);
    (ms, instances)
}

/// The crowd's frames: the fill alone, then the fill and the renderer's
/// frame on a 64×64 CpuRaster, with the instance bytes it uploads.
fn crowd(moving: bool) {
    use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle};
    use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};
    let mut game = game_of(&crowd_source(moving));
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
    let format = gpu.surface_format(surface);
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([64.0, 64.0], 1.0);
    let mut scene = WorldScene::default();
    let mut frame = SceneFrame::new();
    let (mut fill, mut both) = (Vec::new(), Vec::new());
    let mut uploaded = 0u64;
    const CROWD_FRAMES: usize = 200;
    for f in 0..CROWD_FRAMES {
        game.step(1);
        let start = Instant::now();
        let drew = scene.fill(&game, None, &mut frame);
        fill.push(start.elapsed().as_secs_f64() * 1e3);
        assert!(drew, "the walker moves every frame");
        r.swap_scene(SceneSlot(0), &mut frame);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 64.0,
        };
        let stream = [Primitive::Scene(SceneDraw {
            rect,
            slot: SceneSlot(0),
            revision: f as u64 + 1,
            mask: None,
        })];
        r.upload(&mut gpu, &stream);
        r.submit(&mut gpu, surface, [0.0, 0.0, 0.0, 1.0], [64.0, 64.0]);
        both.push(start.elapsed().as_secs_f64() * 1e3);
        let stats = r.take_scene_stats();
        if f >= 10 {
            uploaded += stats.uploaded;
        }
    }
    fill.sort_by(f64::total_cmp);
    both.sort_by(f64::total_cmp);
    let name = if moving { "all move" } else { "still" };
    println!(
        "crowd, {name:>9}: fill p50 {:.3} ms  with render p50 {:.3} ms  uploaded {} KiB a frame",
        fill[fill.len() / 2],
        both[both.len() / 2],
        uploaded / (CROWD_FRAMES as u64 - 10) / 1024
    );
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
    crowd(false);
    crowd(true);
}
