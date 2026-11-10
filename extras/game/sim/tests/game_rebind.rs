//! Runtime key rebinding: a Presentation hook rebinds an action, the
//! device then plays through the new binding, the old key goes quiet, and
//! the binding is kept where the game persists, so the next run starts on
//! it; the ticks record actions, the same under any binding.

use std::rc::Rc;

use viso_behavior::input::Key;
use viso_behavior::persist::{MemoryStore, Persist};
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;

const GAME: &str = r#"
import viso::game::{FixedUpdate, FrameUpdate, FixedFrame, RenderFrame};
import viso::input::{InputAction, Key};

export system Rebinding implements FixedUpdate + FrameUpdate {
    state jumps = 0;
    @local state asked = false;

    action fixed_update(frame: FixedFrame) {
        if frame.input.pressed(InputAction::jump) {
            jumps += 1;
        }
    }

    action frame_update(frame: RenderFrame) {
        if !asked {
            asked = true;
            frame.kit.rebind(InputAction::jump, Key::K);
        }
    }
}
"#;

fn game(store: &MemoryStore) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(GAME, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm.services_mut().insert(Persist::new(store.clone()));
    Scheduler::new(vm).expect("a game")
}

fn jumps(game: &Scheduler) -> i64 {
    let module = game.vm().module();
    let slot = module
        .layout(module.systems()[0].component)
        .state("jumps")
        .expect("a state");
    match &game.instance(0).states()[slot] {
        Value::Int(n) => *n,
        other => panic!("{other:?}"),
    }
}

fn tap(game: &mut Scheduler, key: Key) {
    game.key(key, true);
    game.step(1);
    game.key(key, false);
    game.step(1);
}

#[test]
fn a_rebound_key_plays_and_is_kept_for_the_next_run() {
    let store = MemoryStore::default();
    let mut game = game(&store);
    tap(&mut game, Key::Space);
    assert_eq!(jumps(&game), 1, "Space jumps out of the box");
    game.present(1.0 / 60.0);
    assert!(!game.rebind().is_empty());
    tap(&mut game, Key::Space);
    tap(&mut game, Key::K);
    assert_eq!(jumps(&game), 2, "K jumps now, Space does not");
    assert_eq!(
        store.get("viso::input::rebind").map(String::from_utf8),
        Some(Ok("key jump K\n".to_owned()))
    );
    // The next run starts on it.
    let mut next = game_again(&store);
    tap(&mut next, Key::K);
    tap(&mut next, Key::Space);
    assert_eq!(jumps(&next), 1);
    next.set_rebind(Default::default());
    tap(&mut next, Key::Space);
    assert_eq!(jumps(&next), 2, "reset to the package's");
}

fn game_again(store: &MemoryStore) -> Scheduler {
    game(store)
}
