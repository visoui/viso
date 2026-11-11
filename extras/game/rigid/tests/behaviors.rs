//! The kit's behaviors lower to `walk`, so they steer a character the same
//! whatever engine steps it: a patroller walks its route, a chaser closes on
//! its target, a wanderer leaves home and a driven car speeds along its
//! facing under `arcade` as under the rigid server, and a patroller walks
//! along `x` under the flat one.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, Scheduler, Transform};
use viso_game_rigid::Rigid;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId, GameTag};
import viso::game::kit::Prefab;
import viso::math::Vec3F32;

system Steered implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(80.0f32, 1.0f32, 80.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        let patroller = cx.spawn(Bundle::character(size).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)));
        let chaser = cx.spawn(Bundle::character(size).at(Vec3F32::new(-6.0f32, 0.9f32, 10.0f32)));
        let target = cx.spawn(Bundle::character(size).at(Vec3F32::new(-14.0f32, 0.9f32, 10.0f32)).tag(GameTag::player));
        let wanderer = cx.spawn(Bundle::character(size).at(Vec3F32::new(10.0f32, 0.9f32, -10.0f32)));
        let car = cx.spawn(Bundle::prefab(Prefab::car).at(Vec3F32::new(-20.0f32, 0.6f32, -10.0f32)));
        ids = [patroller, chaser, target, wanderer, car];
        cx.kit.patrol(patroller, [ROUTE], 3.0);
        cx.kit.chase(chaser, GameTag::player, 20.0, 3.0);
        cx.kit.wander(wanderer, 4.0, 2.0, 100ms);
    }

    action fixed_update(frame: FixedFrame) {
        frame.kit.drive(ids[4], 1.0, 0.0);
    }
}
"#;

/// A patrol along `x` and back.
const ROUTE: &str = "Vec3F32::new(8.0f32, 0.9f32, 0.0f32), Vec3F32::new(0.0f32, 0.9f32, 0.0f32)";

fn start(engine: Option<Rigid>) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let source = SCENE.replace("ROUTE", ROUTE);
    let compiled = compile_file_in(&source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    match engine {
        Some(engine) => Scheduler::with_physics(vm, 3, Box::new(engine)).expect("a game"),
        None => Scheduler::with_seed(vm, 3).expect("a game"),
    }
}

/// Where each of the scene's bodies stands.
fn places(game: &Scheduler) -> Vec<[f32; 3]> {
    let module = game.vm().module();
    let component = module.component("Steered").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| {
            let id = EntityId::from_value(v).expect("an id");
            game.world()
                .get::<Transform>(id)
                .expect("placed")
                .at
                .to_array()
        })
        .collect()
}

fn ground(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// Two seconds of each behavior under `engine`.
fn steered(engine: Option<Rigid>) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let mut game = start(engine);
    let before = places(&game);
    game.step(120);
    assert!(game.take_faults().is_empty());
    (before, places(&game))
}

#[test]
fn every_behavior_steers_under_each_engine() {
    let (arcade_from, arcade) = steered(None);
    let (rigid_from, rigid) = steered(Some(Rigid::new()));
    assert_eq!(arcade_from, rigid_from);
    for (name, to) in [("arcade", &arcade), ("rigid", &rigid)] {
        let from = &arcade_from;
        // Three metres a second toward the first waypoint, 8 m along x.
        assert!(to[0][0] > 5.0, "{name}: the patroller {:?}", to[0]);
        // Toward the target, 8 m off along -x.
        assert!(to[1][0] < -9.0, "{name}: the chaser {:?}", to[1]);
        assert!(
            ground(from[3], to[3]) > 0.5,
            "{name}: the wanderer {:?}",
            to[3]
        );
        assert!(from[4][2] - to[4][2] > 5.0, "{name}: the car {:?}", to[4]);
    }
    // The same walk, whichever engine moved it.
    assert!(ground(arcade[0], rigid[0]) < 0.3, "{arcade:?} {rigid:?}");
    assert!(ground(arcade[1], rigid[1]) < 0.3, "{arcade:?} {rigid:?}");
}

#[test]
fn a_patrol_walks_its_route_on_the_flat_server() {
    let (from, to) = steered(Some(Rigid::planar()));
    assert!(
        to[0][0] > 5.0,
        "the patroller {:?} from {:?}",
        to[0],
        from[0]
    );
}
