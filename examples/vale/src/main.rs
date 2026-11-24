//! Lumen Vale, a 3D scene written in `.vs` that measures the renderer's
//! heavier features drawn together.
//!
//! A valley under a turning sky: grass over the hills, a lake that mirrors
//! the village through screen-space reflections, mist in the hollows lit
//! into shafts, dozens of lanterns along the roads (every fourth casting
//! shadows), campfires giving off GPU fire, smoke and sparks, glass, metal,
//! car-paint and glowing finishes, a forest and stacks of rigid crates. The
//! camera circles the valley by itself. The scene is a `system`
//! (`vale.vs`) stepped by the rigid server; the HUD over it lists each
//! feature and the key that turns it off (`app.vs`).
//!
//! `VISO_GAME_REPORT=600 cargo run --release -p viso-example-vale` draws
//! 600 frames after a warm-up, prints their times and exits.

use viso::prelude::*;

struct Vale;

impl Application for Vale {
    fn new(_cx: &mut AppCx) -> Self {
        rigid();
        Vale
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Lumen Vale".to_owned(),
            size: (1280.0, 800.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

/// Has the scene step on the rigid server: its crates tumble on it.
fn rigid() {
    viso_game_view::install_plugin(|| Box::new(viso_game_rigid::RigidPhysics));
}

fn main() {
    viso::run::<Vale>();
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use viso::__private::viso_behavior::{Budget, Module, Value, Vm};
    use viso_dsl::frontend::{Origin, compile_file_for};
    use viso_dsl::hir::TargetProfile;
    use viso_game_rigid::Rigid;
    use viso_game_view::viso_game::{InputTape, Scheduler};

    const SEED: u64 = 0x7a1e;

    fn module() -> Rc<Module> {
        let compiled = compile_file_for(
            include_str!("vale.vs"),
            &Origin {
                package: "vale".into(),
                module: vec!["vale".into()],
                language: None,
                ..Default::default()
            },
            viso_game_view::viso_game::natives(),
            TargetProfile::default(),
        );
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        Rc::new(compiled.behavior.bytecode().expect("bytecode"))
    }

    fn game(tape: &str) -> Scheduler {
        let mut vm = Vm::new(module(), Budget::default());
        vm.link(&viso_game_view::viso_game::natives(), &[])
            .expect("links");
        let mut game =
            Scheduler::with_physics(vm, SEED, Box::new(Rigid::new())).expect("the scene starts");
        game.play(InputTape::parse(tape, SEED, 60).expect("a tape"))
            .expect("the tape fits");
        game
    }

    /// Runs `ticks` ticks, a frame drawn after each.
    fn run(game: &mut Scheduler, ticks: u32) {
        for _ in 0..ticks {
            game.step(1);
            game.present(1.0 / 60.0);
        }
        let faults = game.take_faults();
        assert!(faults.is_empty(), "{faults:#?}");
    }

    fn query(game: &mut Scheduler, name: &str) -> Value {
        let chunk = {
            let module = game.vm().module();
            let layout = module.layout(module.systems()[0].component);
            layout
                .member(name)
                .unwrap_or_else(|| panic!("no query {name}"))
        };
        game.query(0, chunk).expect("the query runs")
    }

    /// Runs until the load's crates, lanterns and fires are all built and
    /// dressed.
    fn settle(game: &mut Scheduler) {
        for _ in 0..60 {
            run(game, 1);
            if query(game, "finished") == Value::Int(1) {
                run(game, 1);
                return;
            }
        }
        panic!("the vale never finished building");
    }

    fn int(game: &mut Scheduler, name: &str) -> i64 {
        query(game, name).as_int().expect("an integer")
    }

    #[test]
    fn the_vale_dresses_every_feature() {
        let mut game = game("");
        settle(&mut game);
        let (effects, casting) = {
            let stage = game.stage();
            let scenery = stage.scenery();
            assert!(scenery.water().is_some(), "the lake");
            assert!(scenery.grass().is_some(), "the grass");
            assert!(!scenery.mist().is_empty(), "the mist");
            assert!(scenery.sky().is_some(), "the sky");
            assert!(scenery.reflections() > 0.0 && scenery.bounce() > 0.0);
            assert!(scenery.auto_exposure());
            assert!(scenery.has_finishes());
            let casting = stage.lights_casting().filter(|(_, c)| *c).count();
            (scenery.effects().count() as i64, casting as i64)
        };
        assert_eq!(
            effects,
            3 * int(&mut game, "fires"),
            "fire, smoke and sparks"
        );
        assert_eq!(effects, int(&mut game, "effects"));
        assert_eq!(casting, int(&mut game, "shadowed"));
        assert!(int(&mut game, "lights") >= 40);
        assert!(int(&mut game, "crates") >= 150);
    }

    #[test]
    fn keys_turn_the_features_off_and_on() {
        let mut game = game(
            "40: tap Grass\n42: tap Water\n44: tap Mist\n46: tap Fires\n48: tap Shadows\n60: tap Grass\n",
        );
        settle(&mut game);
        let now = game.clock().tick();
        run(&mut game, (50 - now) as u32);
        let stage = game.stage();
        let scenery = stage.scenery();
        assert!(scenery.grass().is_none());
        assert!(scenery.water().is_none());
        assert!(scenery.mist().is_empty() && scenery.shafts() == 0.0);
        assert_eq!(scenery.effects().count(), 0);
        assert_eq!(stage.lights_casting().filter(|(_, c)| *c).count(), 0);
        drop(stage);
        run(&mut game, 12);
        assert!(game.stage().scenery().grass().is_some());
    }

    #[test]
    fn the_sky_turns_from_day_to_night() {
        let mut game = game("5: tap Hour\n8: tap Hour\n11: tap Hour\n14: tap Hour\n");
        run(&mut game, 3);
        let morning = game.stage().scenery().sky().expect("a sky");
        assert!(morning.sun.y > 0.3 && morning.stars == 0.0, "{morning:?}");
        run(&mut game, 14);
        let night = game.stage().scenery().sky().expect("a sky");
        assert!(night.sun.y < 0.0 && night.stars > 0.5, "{night:?}");
        assert_eq!(
            query(&mut game, "hour_text"),
            Value::str("21:02"),
            "nine, twelve hours on and the ticks since"
        );
    }

    #[test]
    fn a_heavier_load_adds_crates_and_fires() {
        let mut game = game("40: tap Load\n");
        settle(&mut game);
        let (crates, fires) = (int(&mut game, "crates"), int(&mut game, "fires"));
        let now = game.clock().tick();
        run(&mut game, (42 - now) as u32);
        settle(&mut game);
        assert!(int(&mut game, "crates") > crates);
        assert!(int(&mut game, "fires") > fires);
        assert_eq!(int(&mut game, "load"), 3);
    }
}
