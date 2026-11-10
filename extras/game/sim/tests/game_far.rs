//! Large-world coordinates: positions are `F32`, so their step grows with
//! the distance from the origin, 1/1024 m at 8 km and 1/512 m at 16 km. A
//! character walking, standing and sent along a path there behaves as at
//! the origin within what that step costs: measured here, the numbers in
//! `Viso_DSL_Game.md`.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;

fn game(x: f32) -> Scheduler {
    let source = format!(
        r#"
import viso::game::{{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId}};
import viso::math::Vec3F32;

export system Far implements Startup + FixedUpdate {{
    state who: List<EntityId> = [];
    state ticks = 0;

    action startup(cx: GameStart) {{
        cx.spawn(Bundle::block(Vec3F32::new(200.0f32, 1.0f32, 200.0f32)).at(Vec3F32::new({x:.1}f32, -0.5f32, {x:.1}f32)));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        let walker = cx.spawn(Bundle::character(size).at(Vec3F32::new({x:.1}f32, 0.9f32, {x:.1}f32)));
        let slow = cx.spawn(Bundle::character(size).at(Vec3F32::new({x:.1}f32, 0.9f32, {x:.1}f32 + 10.0f32)));
        let stand = cx.spawn(Bundle::character(size).at(Vec3F32::new({x:.1}f32, 0.9f32, {x:.1}f32 - 10.0f32)));
        let agent = cx.spawn(Bundle::character(size).at(Vec3F32::new({x:.1}f32 - 20.0f32, 0.9f32, {x:.1}f32 + 20.0f32)));
        // A wall the agent goes round.
        cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 2.0f32, 10.0f32)).at(Vec3F32::new({x:.1}f32 - 10.0f32, 1.0f32, {x:.1}f32 + 20.0f32)));
        who = [walker, slow, stand, agent];
    }}

    action fixed_update(frame: FixedFrame) {{
        ticks += 1;
        if ticks <= 60 {{
            frame.physics.walk(who[0], 4.0f32, 0.0f32);
            frame.physics.walk(who[1], 0.25f32, 0.0f32);
        }}
        if ticks == 1 {{
            frame.kit.go_to(who[3], Vec3F32::new({x:.1}f32, 0.0f32, {x:.1}f32 + 20.0f32), 3.0);
        }}
    }}
}}
"#
    );
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(&source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module: Module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// After 10 s at `x`: how far the walker and the slow walker went from
/// where they started, how far the stander moved, and where the agent
/// ended against its goal.
fn run(x: f32) -> ([f32; 2], f32, f32, [f32; 3]) {
    let mut game = game(x);
    let ids = {
        let module = game.vm().module();
        let component = module.component("Far").expect("system");
        let slot = module.layout(component).state("who").expect("state");
        let list = game.instance(0).states()[slot].clone();
        let viso_behavior::Value::List(items) = list else {
            panic!("a list")
        };
        items
            .iter()
            .map(|v| {
                <viso_game::EntityId as viso_behavior::native::NativeValue>::from_value(v)
                    .expect("an entity")
            })
            .collect::<Vec<_>>()
    };
    let at = |game: &Scheduler, k: usize| game.world().position(ids[k]).expect("alive");
    let start: Vec<_> = (0..4).map(|k| at(&game, k)).collect();
    let mut drift = 0.0f32;
    for _ in 0..600 {
        game.step(1);
        drift = drift.max((at(&game, 2) - start[2]).length());
    }
    assert!(game.take_faults().is_empty());
    let walked = [at(&game, 0).x - start[0].x, at(&game, 1).x - start[1].x];
    let agent = at(&game, 3);
    let goal = [x, 0.9, x + 20.0];
    (
        walked,
        drift,
        (agent.y - start[3].y).abs(),
        [agent.x - goal[0], agent.y - goal[1], agent.z - goal[2]],
    )
}

#[test]
fn walking_standing_and_paths_hold_at_8_and_16_km() {
    let home = run(0.0);
    for x in [8000.0f32, 16000.0] {
        let far = run(x);
        let ulp = x * f32::EPSILON;
        eprintln!(
            "{x} m: step {ulp:.5} m, walked {:?} (home {:?}), stood {:.5} m, agent off {:?} (home {:?})",
            far.0, home.0, far.1, far.3, home.3
        );
        // 4 m/s for a second, and 0.25 m/s: the walk lands within a few
        // steps a tick of its 60 ticks' worth.
        assert!(
            (far.0[0] - home.0[0]).abs() < 60.0 * ulp,
            "{:?} {:?}",
            far.0,
            home.0
        );
        assert!(
            (far.0[1] - home.0[1]).abs() < 60.0 * ulp,
            "{:?} {:?}",
            far.0,
            home.0
        );
        // Standing stays put, and the agent finds its goal round the wall.
        assert!(far.1 <= 2.0 * ulp, "drifted {}", far.1);
        assert!(
            far.3[0].abs() < 0.15 && far.3[2].abs() < 0.15,
            "{:?}",
            far.3
        );
        assert!(far.2 < 0.01);
    }
}
