//! The brains kit as a plugin: a guard sees the hero standing near, chases
//! and strikes it; hurt, it flees; healed, it comes back; and two runs of
//! the same game replay bit for bit.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, Scheduler};
use viso_game_brains::{Brain, Brains, CHASE, FLEE, STRIKE};

const GAME: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId, GameTag};
import viso::game::brains::{think, temper, health, reach, mind};
import viso::math::Vec3F32;

export system Watch implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    state ticks = 0;
    state minds: List<Int> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(120.0f32, 1.0f32, 120.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let hero = cx.spawn(Bundle::player().at(Vec3F32::new(8.0f32, 0.9f32, 0.0f32)).tag(GameTag::player));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        let guard = cx.spawn(Bundle::character(size).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)));
        think(cx.world, guard, GameTag::player, 12.0f32, 3.0f32);
        reach(cx.world, guard, 1.5f32, 3.0f32);
        temper(cx.world, guard, 0.9f32);
        ids = [hero, guard];
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 240 {
            health(frame.world, ids[1], 0.1f32);
        }
        if ticks == 480 {
            health(frame.world, ids[1], 1.0f32);
        }
        minds.push(mind(frame.world, ids[1]));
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
    let natives = viso_game::natives_with(&[&Brains]).expect("the brains library");
    let compiled = compile_file_in(GAME, &origin, natives.clone());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled
        .behavior
        .bytecode()
        .expect("bytecode")
        .with_tick_rate(60)
        .expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&natives, &[]).expect("link");
    let game = Scheduler::with_plugins(
        vm,
        viso_game::DEFAULT_SEED,
        [Box::new(Brains) as Box<dyn viso_game::Plugin>],
    )
    .expect("a game with the kit");
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    game
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let slot = module
        .layout(module.systems()[0].component)
        .state(name)
        .unwrap_or_else(|| panic!("no state {name}"));
    game.instance(0).states()[slot].clone()
}

fn ids(game: &Scheduler) -> (EntityId, EntityId) {
    match state(game, "ids") {
        Value::List(l) => (
            EntityId::from_value(&l[0]).expect("the hero"),
            EntityId::from_value(&l[1]).expect("the guard"),
        ),
        other => panic!("{other:?}"),
    }
}

fn apart(game: &Scheduler) -> f32 {
    let (hero, guard) = ids(game);
    let world = game.world();
    let (a, b) = (
        world.position(hero).unwrap(),
        world.position(guard).unwrap(),
    );
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

fn mode(game: &Scheduler) -> u32 {
    let (_, guard) = ids(game);
    game.world().get::<Brain>(guard).expect("a brain").mode
}

#[test]
fn a_guard_chases_strikes_flees_hurt_and_comes_back_healed() {
    let mut game = game();
    game.step(10);
    assert_eq!(mode(&game), CHASE);
    game.step(220);
    // Up to the hero and striking it, standing within reach.
    assert_eq!(mode(&game), STRIKE);
    assert!(apart(&game) < 2.0, "{}", apart(&game));
    let (hero, guard) = ids(&game);
    assert_eq!(game.world().get::<Brain>(guard).unwrap().target, hero);
    // Hurt at tick 240: it runs.
    game.step(60);
    assert_eq!(mode(&game), FLEE);
    let fled = apart(&game);
    assert!(fled > 4.0, "{fled}");
    // Healed at tick 480: back for the hero.
    game.step(200);
    game.step(200);
    assert!(matches!(mode(&game), CHASE | STRIKE), "{}", mode(&game));
    assert!(apart(&game) < fled, "{} against {fled}", apart(&game));
}

#[test]
fn brains_replay_bit_for_bit() {
    let (mut a, mut b) = (game(), game());
    a.step(600);
    b.step(600);
    assert_eq!(state(&a, "minds"), state(&b, "minds"));
    let (_, guard) = ids(&a);
    let (pa, pb) = (
        a.world().position(guard).unwrap(),
        b.world().position(guard).unwrap(),
    );
    assert_eq!(
        pa.to_array().map(f32::to_bits),
        pb.to_array().map(f32::to_bits)
    );
}
