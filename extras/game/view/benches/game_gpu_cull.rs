//! A game's crowd drawn with its bodies culled on the CPU and on the GPU,
//! through the game's own path: a `.vs` game spawns `n` blocks on a grid,
//! the viewport's fill hands its rows to the renderer (shadows, ground and
//! post as a game draws them), a camera orbiting the crowd. `still`, the
//! game stands and only the camera moves; `moving`, every block is moved
//! each tick, the game stepped each frame.
//!
//! Frames are drawn offscreen at 1280×720 back to back and waited for in
//! batches; off and on keep their own viewport and renderer and alternate
//! batch by batch, each with its game. Each reports the median of its
//! batches' time a frame and of its CPU time, and how many pairs on won,
//! with a sign test's p. Each game turns `kit.gpu_cull` on or off as it
//! starts, as a game would.
//!
//! Run release on the device (`cargo bench -p viso-game-view --bench
//! game_gpu_cull`; Metal on Apple, Vulkan on Linux). Elsewhere it has no
//! device and times nothing.
#![cfg_attr(
    not(any(target_vendor = "apple", target_os = "linux")),
    allow(dead_code)
)]

use std::rc::Rc;
use std::time::{Duration, Instant};

use viso_behavior::native::Vec3;
use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game::kit::CameraView;
use viso_game_view::WorldScene;
use viso_gpu::{GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};
use viso_ui::scene3d::SceneFrame;

const W: u32 = 1280;
const H: u32 = 720;
const WARM: u32 = 30;
const BATCH: u32 = 60;
const BATCHES: u32 = 12;
/// Blocks a side of the grid apart, in metres.
const SPACING: f32 = 1.5;

/// A device whose textures read back, the read waiting for its work.
trait Device: GpuBackend {
    fn wait(&mut self, texture: TextureId);
}

#[cfg(target_vendor = "apple")]
impl Device for viso_gpu::MetalBackend {
    fn wait(&mut self, texture: TextureId) {
        std::hint::black_box(self.read_texture(texture));
    }
}

#[cfg(target_os = "linux")]
impl Device for viso_gpu::VulkanBackend {
    fn wait(&mut self, texture: TextureId) {
        std::hint::black_box(self.read_texture(texture));
    }
}

/// `n` blocks on a grid over a ground slab; `moving`, each moved a step a
/// tick.
fn source(n: u32, moving: bool, on: bool) -> String {
    let side = (n as f32).sqrt().ceil() as u32;
    let field = side as f32 * SPACING + 8.0;
    let step = if moving {
        "for id in frame.world.tagged(GameTag::ally) {\n\
             let at = frame.world.position(id);\n\
             frame.physics.teleport(id, Vec3F32::new(at.x + 0.01f32, 0.9f32, at.z));\n\
         }"
    } else {
        ""
    };
    format!(
        "import viso::game::{{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag}};\n\
         import viso::math::Vec3F32;\n\
         system Crowd implements Startup + FixedUpdate {{\n\
             action startup(cx: GameStart) {{\n\
                 cx.kit.gpu_cull({on});\n\
                 cx.spawn(Bundle::block(Vec3F32::new({field:.1}f32, 1.0f32, {field:.1}f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));\n\
                 for i in 0..{n} {{\n\
                     let x = ((i % {side}) as F32 - {half:.1}f32) * {SPACING:.1}f32;\n\
                     let z = ((i / {side}) as F32 - {half:.1}f32) * {SPACING:.1}f32;\n\
                     cx.spawn(Bundle::block(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(Vec3F32::new(x, 0.9f32, z)).tag(GameTag::ally));\n\
                 }}\n\
             }}\n\
             action fixed_update(frame: FixedFrame) {{\n{step}\n}}\n\
         }}\n",
        half = side as f32 * 0.5,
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
    let module = module.with_tick_rate(60).expect("a tick rate");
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

/// One path's viewport, renderer and target, and what its batches took.
struct Lane {
    scene: WorldScene,
    frame: SceneFrame,
    r: Renderer,
    target: TextureId,
    t: u32,
    /// Each batch's time a frame, in milliseconds.
    batches: Vec<f64>,
    cpu: Duration,
    culled_buckets: u32,
    shadow_draws: u32,
    draws: u32,
    instances: u32,
}

impl Lane {
    fn new<B: Device>(gpu: &mut B, game: &mut Scheduler, moving: bool) -> Lane {
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "game-gpu-cull-bench",
        });
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let mut lane = Lane {
            scene: WorldScene::default(),
            frame: SceneFrame::new(),
            r,
            target,
            t: 0,
            batches: Vec::new(),
            cpu: Duration::ZERO,
            culled_buckets: 0,
            shadow_draws: 0,
            draws: 0,
            instances: 0,
        };
        for _ in 0..WARM {
            lane.draw(gpu, game, moving);
        }
        gpu.wait(target);
        lane.r.take_scene_stats();
        lane
    }

    fn draw<B: Device>(&mut self, gpu: &mut B, game: &mut Scheduler, moving: bool) {
        if moving {
            game.step(1);
        }
        let at = Instant::now();
        let a = self.t as f32 * 0.01;
        let view = CameraView {
            eye: Vec3::new(a.sin() * 24.0, 9.0, a.cos() * 24.0),
            target: Vec3::ZERO,
            ..game.stage().view()
        };
        self.t += 1;
        self.scene.fill(game, Some(view), &mut self.frame);
        let slot = SceneSlot(0);
        self.r.swap_scene(slot, &mut self.frame);
        let size = [W as f32, H as f32];
        self.r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: size[0],
                    h: size[1],
                },
                slot,
                revision: u64::from(self.t),
                mask: None,
            })],
        );
        self.r
            .render_to_texture(gpu, self.target, [0.0, 0.0, 0.0, 1.0], size);
        self.cpu += at.elapsed();
    }

    fn batch<B: Device>(&mut self, gpu: &mut B, game: &mut Scheduler, moving: bool) {
        let start = Instant::now();
        for _ in 0..BATCH {
            self.draw(gpu, game, moving);
        }
        gpu.wait(self.target);
        self.batches
            .push(start.elapsed().as_secs_f64() * 1e3 / f64::from(BATCH));
        let stats = self.r.take_scene_stats();
        self.culled_buckets += stats.gpu_culled_buckets;
        self.shadow_draws += stats.shadow_draws;
        self.draws += stats.draws;
        self.instances += stats.instances;
    }

    fn median(&self) -> f64 {
        let mut b = self.batches.clone();
        b.sort_by(f64::total_cmp);
        b[b.len() / 2]
    }

    fn cpu_ms(&self) -> f64 {
        self.cpu.as_secs_f64() * 1e3 / f64::from(BATCH * BATCHES)
    }
}

/// The two-sided sign test's p of `wins` of `n` fair coin flips.
fn sign_test(wins: u32, n: u32) -> f64 {
    let k = wins.min(n - wins);
    let choose = |n: u32, k: u32| (0..k).fold(1.0, |c, i| c * f64::from(n - i) / f64::from(i + 1));
    let tail: f64 = (0..=k).map(|i| choose(n, i)).sum::<f64>() / 2f64.powi(n as i32);
    (2.0 * tail).min(1.0)
}

fn run<B: Device>(name: &str, gpu: &mut B) {
    if !gpu.caps().compute_dispatch || !gpu.caps().indirect_draw {
        println!("{name}: no dispatches or indirect draws; skipped");
        return;
    }
    println!(
        "{name}, {W}×{H}, {BATCHES} batches of {BATCH} frames each way; ms a frame (batch median), CPU"
    );
    for moving in [false, true] {
        // Moving, the step's teleports outweigh the drawing past 16 384.
        let sizes: &[u32] = if moving {
            &[4096]
        } else {
            &[4096, 16384, 65536]
        };
        for &n in sizes {
            let [mut game_off, mut game_on] = [false, true].map(|on| {
                let mut g = game(&source(n, moving, on));
                g.step(1);
                g
            });
            let mut off = Lane::new(gpu, &mut game_off, moving);
            let mut on = Lane::new(gpu, &mut game_on, moving);
            // Each pair's first alternates, so neither runs on a warmer
            // device.
            for k in 0..BATCHES {
                if k % 2 == 0 {
                    off.batch(gpu, &mut game_off, moving);
                    on.batch(gpu, &mut game_on, moving);
                } else {
                    on.batch(gpu, &mut game_on, moving);
                    off.batch(gpu, &mut game_off, moving);
                }
            }
            let wins = off
                .batches
                .iter()
                .zip(&on.batches)
                .filter(|(off, on)| on < off)
                .count() as u32;
            let (m0, m1) = (off.median(), on.median());
            println!(
                "  {:<6} {n:>6} blocks   off {m0:>6.3}, {:>5.3}   on {m1:>6.3}, {:>5.3}   {:>4.2}×  on won {wins:>2}/{BATCHES} (p {:.3}){}",
                if moving { "moving" } else { "still" },
                off.cpu_ms(),
                on.cpu_ms(),
                m1 / m0,
                sign_test(wins, BATCHES),
                if on.culled_buckets == 0 {
                    "; no bucket culled on the GPU"
                } else {
                    ""
                },
            );
            for (name, l) in [("off", &off), ("on", &on)] {
                let frames = BATCH * BATCHES;
                println!(
                    "      {name}: {} draws, {} shadow draws, {} instances a frame",
                    l.draws / frames,
                    l.shadow_draws / frames,
                    l.instances / frames
                );
            }
            for lane in [off, on] {
                gpu.destroy_texture(lane.target);
            }
        }
    }
}

fn main() {
    // `cargo bench` passes `--bench`; a `cargo test` of the benches passes
    // nothing and wants no device work.
    if std::env::args().any(|a| a == "--bench") {
        devices();
    }
}

/// Times each device this build draws with.
fn devices() {
    #[cfg(target_vendor = "apple")]
    match viso_gpu::MetalBackend::try_new() {
        Some(mut gpu) => run("metal", &mut gpu),
        None => println!("no Metal device; skipped"),
    }
    #[cfg(target_os = "linux")]
    match viso_gpu::VulkanBackend::try_new_with(false) {
        Some(mut gpu) => run("vulkan", &mut gpu),
        None => println!("no Vulkan device; skipped"),
    }
}
