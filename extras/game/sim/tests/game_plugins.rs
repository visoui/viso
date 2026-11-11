//! Plugins: the components, resources and events a plugin registers reach
//! every world the game starts, its systems run in their phases, a plugin's
//! engine takes `arcade`'s place, a plugin below the game's tier is
//! `E9104`, and a rebuilt game's shadow runs forks of the same plugins.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::schedule::{FixedUpdate, Query, Res, ResMut, With, Without};
use viso_game::storage::Commands;
use viso_game::storage::Resource;
use viso_game::{
    Arcade, Character, EntityId, GameError, Physics, PhysicsHit, PhysicsQuery, PhysicsStep,
    PhysicsSync, PhysicsWrite, Plugin, PluginBuild, Rebuild, Saves, Scheduler,
};

viso_game::component! {
    "weather::Heat",
    pub struct Heat { pub degrees: f32 }
}

#[derive(Debug, Clone, PartialEq)]
struct Wind(f32);

impl Resource for Wind {
    const NAME: &'static str = "weather::Wind";
}

/// Warms every character a little each tick, by the wind.
struct Weather {
    tier: Determinism,
    saves: Saves,
}

impl Weather {
    fn new() -> Weather {
        Weather {
            tier: Determinism::CrossPlatform,
            saves: Saves::PerTick,
        }
    }
}

fn mark(cmds: &mut Commands, q: Query<viso_game::EntityId, (With<Character>, Without<Heat>)>) {
    for id in q.iter() {
        cmds.insert(id, Heat { degrees: 0.0 });
    }
}

fn warm(mut q: Query<&mut Heat>, wind: Res<Wind>) {
    for mut h in q.iter_mut() {
        h.degrees += wind.0;
    }
}

fn gust(mut wind: ResMut<Wind>) {
    wind.0 += 0.5;
}

impl Plugin for Weather {
    fn name(&self) -> &str {
        "weather"
    }

    fn determinism(&self) -> Determinism {
        self.tier
    }

    fn saves(&self) -> Saves {
        self.saves
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.component::<Heat>()
            .resource(Wind(1.0))
            .add_systems(FixedUpdate, mark)
            .add_systems(FixedUpdate, gust)
            .add_systems(FixedUpdate, warm);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(Weather {
            tier: self.tier,
            saves: self.saves,
        })
    }
}

const LEVEL: &str = r#"
import viso::game::{Startup, GameStart, Bundle}
import viso::math::Vec3F32

export system Level implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(8.0f32, 1.0f32, 8.0f32)))
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 1.4f32, 0.0f32)))
        cx.spawn(Bundle::player().at(Vec3F32::new(2.0f32, 1.4f32, 0.0f32)))
    }
}
"#;

fn module_for(profile: TargetProfile) -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(LEVEL, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("bytecode"))
}

fn vm(module: Rc<Module>) -> Vm {
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm
}

fn heats(game: &Scheduler) -> Vec<f32> {
    let mut out = Vec::new();
    game.world()
        .store()
        .each::<Heat>(|_, h| out.push(h.degrees));
    out
}

#[test]
fn a_plugin_registers_into_every_world_and_runs_its_systems() {
    let mut game = Scheduler::new(vm(module_for(TargetProfile::default()))).expect("start");
    game.add_plugin(Weather::new())
        .expect("a cross_platform plugin");
    let names: Vec<_> = game.plugins().into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["arcade", "kit", "quick", "presentation", "weather"]);
    assert_eq!(game.saves(), Saves::PerTick);
    assert!(
        game.world().store().resource::<Wind>().is_some(),
        "the live world got it"
    );
    game.rebuild_world(Rebuild::Fresh).expect("rebuilds");
    assert!(
        game.world().store().resource::<Wind>().is_some(),
        "so does a fresh one"
    );

    // A character gets its heat on its first tick, committed at the tick's
    // end; the gust runs before the warming.
    game.step(1);
    assert_eq!(heats(&game), [0.0, 0.0]);
    game.step(1);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    assert_eq!(heats(&game), [2.0, 2.0]);

    // A rebuild into a new build: the shadow's fresh world gets the same.
    game.rebuild(vm(module_for(TargetProfile::default())), Rebuild::Fresh)
        .expect("rebuilds");
    assert_eq!(heats(&game), [] as [f32; 0]);
    assert_eq!(game.world().store().resource::<Wind>(), Some(&Wind(1.0)));
    game.step(2);
    assert_eq!(heats(&game), [2.0, 2.0]);
}

#[test]
fn a_plugin_below_the_games_tier_is_e9104_and_adds_nothing() {
    let strict = TargetProfile {
        determinism: Determinism::CrossPlatform,
        ..TargetProfile::default()
    };
    let mut game = Scheduler::new(vm(module_for(strict))).expect("start");
    let built_in = game.systems().names();
    let loose = Weather {
        tier: Determinism::SameBinary,
        saves: Saves::Confirmed,
    };
    let Err(GameError::Physics(tier)) = game.add_plugin(loose) else {
        panic!("a same_binary plugin in a cross_platform game")
    };
    assert_eq!(tier.code(), "E9104");
    assert!(tier.to_string().contains("weather"), "{tier}");
    assert_eq!(game.plugins().len(), 4);
    assert!(game.world().store().resource::<Wind>().is_none());
    assert_eq!(game.systems().names(), built_in);
}

#[test]
fn the_least_saving_plugin_decides_what_the_game_saves() {
    let mut game = Scheduler::new(vm(module_for(TargetProfile::default()))).expect("start");
    game.add_plugin(Weather {
        tier: Determinism::CrossPlatform,
        saves: Saves::Confirmed,
    })
    .expect("added");
    assert_eq!(game.saves(), Saves::Confirmed);
}

/// An engine plugin: `arcade` with another name, so it steps the same.
struct Physical;

#[derive(Debug, Default)]
struct Renamed(Arcade);

impl Physics for Renamed {
    fn name(&self) -> &str {
        "renamed"
    }

    fn determinism(&self) -> Determinism {
        self.0.determinism()
    }

    fn sync(&mut self, world: &PhysicsSync<'_>) {
        self.0.sync(world);
    }

    fn step(&mut self, step: &mut PhysicsStep<'_>) {
        self.0.step(step);
    }

    fn write_back(&mut self, world: &mut PhysicsWrite<'_>) {
        self.0.write_back(world);
    }

    fn contacts(&mut self, began: &mut Vec<(EntityId, EntityId)>) {
        self.0.contacts(began);
    }

    fn query(&mut self, query: &PhysicsQuery<'_>, hits: &mut Vec<PhysicsHit>) {
        self.0.query(query, hits);
    }

    fn reset(&mut self) {
        self.0.reset();
    }

    fn fork(&self) -> Box<dyn Physics> {
        Box::new(Renamed::default())
    }
}

impl Plugin for Physical {
    fn name(&self) -> &str {
        "renamed"
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.physics(Box::new(Renamed::default()));
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(Physical)
    }
}

#[test]
fn an_engine_plugin_takes_arcades_place() {
    let mut game = Scheduler::new(vm(module_for(TargetProfile::default()))).expect("start");
    let mut reference = Scheduler::new(vm(module_for(TargetProfile::default()))).expect("start");
    game.add_plugin(Physical).expect("added");
    let names: Vec<_> = game.plugins().into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["kit", "quick", "presentation", "renamed"]);
    assert_eq!(game.world().physics().0, "renamed");
    game.step(30);
    reference.step(30);
    assert_eq!(
        game.world().store().hash(),
        reference.world().store().hash(),
        "it steps as arcade"
    );
    game.rebuild(vm(module_for(TargetProfile::default())), Rebuild::Fresh)
        .expect("rebuilds");
    assert_eq!(game.world().physics().0, "renamed", "the shadow forked it");
}
