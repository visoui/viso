//! Ropes on the rigid server: a chain of capsules hung between two posts
//! sags under its weight and holds to both, its links naming the next as a
//! tube; a weight hung from one end swings it; and it replays bit for bit.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, NOBODY, Scheduler, Tube};
use viso_game_rigid::Rigid;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let a = cx.spawn(Bundle::block(Vec3F32::new(0.2f32, 0.2f32, 0.2f32)).at(Vec3F32::new(-2.0f32, 4.0f32, 0.0f32)));
        let b = END;
        ids = cx.kit.rope(a, b, 16, 0.05, Vec3F32::new(0.6f32, 0.5f32, 0.3f32));
    }

    action fixed_update(frame: FixedFrame) {}
}
"#;

const POST: &str = "cx.spawn(Bundle::block(Vec3F32::new(0.2f32, 0.2f32, 0.2f32)).at(Vec3F32::new(2.0f32, 4.0f32, 0.0f32)))";
const WEIGHT: &str = "cx.spawn(Bundle::rigid(Shape::ball(0.3f32)).density(50.0f32).at(Vec3F32::new(2.0f32, 4.0f32, 0.0f32)))";

fn game(end: &str) -> Scheduler {
    let source = SCENE.replace("END", end);
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(&source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game");
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    game
}

fn links(game: &Scheduler) -> Vec<EntityId> {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| <EntityId as viso_behavior::native::NativeValue>::from_value(v).expect("an id"))
        .collect()
}

fn places(game: &Scheduler) -> Vec<[f32; 3]> {
    links(game)
        .iter()
        .map(|&id| game.world().position(id).expect("alive").to_array())
        .collect()
}

#[test]
fn a_rope_between_two_posts_sags_and_holds_to_both() {
    let mut game = game(POST);
    game.step(1);
    let ids = links(&game);
    assert_eq!(ids.len(), 16);
    // Each link names the next; the last, none.
    for (k, &id) in ids.iter().enumerate() {
        let tube = game.world().get::<Tube>(id).expect("a tube");
        assert_eq!(tube.next, ids.get(k + 1).copied().unwrap_or(NOBODY));
        assert_eq!(tube.radius, 0.05);
    }
    game.step(240);
    let at = places(&game);
    let low = at.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
    assert!(low < 3.9 && low > 2.0, "sagging: {low}");
    // Its ends held at the posts, a link's half length off.
    let (first, last) = (at[0], at[15]);
    let near = |p: [f32; 3], q: [f32; 3]| {
        ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
    };
    assert!(near(first, [-2.0, 4.0, 0.0]) < 0.25, "{first:?}");
    assert!(near(last, [2.0, 4.0, 0.0]) < 0.25, "{last:?}");
    // Each link near the next: the joints hold.
    for w in at.windows(2) {
        assert!(near(w[0], w[1]) < 0.3, "{w:?}");
    }
    // Symmetric about the middle, as it hangs.
    assert!(
        (at[7][1] - at[8][1]).abs() < 0.02,
        "{:?} {:?}",
        at[7],
        at[8]
    );
}

#[test]
fn a_weight_on_a_rope_swings_down_and_replays_bit_for_bit() {
    let run = || {
        let mut game = game(WEIGHT);
        game.step(300);
        places(&game)
    };
    let at = run();
    // The weight fell from the side and hangs about under the post.
    let last = at[15];
    assert!(last[1] < 2.5, "swung down: {last:?}");
    assert!((last[0] + 2.0).abs() < 4.0, "on its rope: {last:?}");
    assert_eq!(run(), at, "the same bits");
}

#[test]
#[ignore]
fn how_long_a_tick_of_ropes_takes() {
    let mut game = game(POST);
    game.step(60);
    let t = std::time::Instant::now();
    game.step(600);
    eprintln!("{:?} a tick, a rope of 16 links", t.elapsed() / 600);
}
