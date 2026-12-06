//! A release session runs its ticks on a simulation thread: mounted, it
//! reaches the states, world and hashes an inline session reaches on the
//! same frames and keys, the frame showing the tick before the clock's;
//! its `@persist` states load from the app's store before the start and
//! reach it again on a suspend.

use std::rc::Rc;

use viso::ui::input::Key;
use viso::ui::{
    BindingTable, BuildCx, NodeId, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists,
};
use viso_behavior::persist::{MemoryStore, PERSIST_CAPABILITY, SharedStore};
use viso_behavior::{Module, Value};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{CapabilitySet, TargetProfile};
use viso_game_view::{GameSession, SessionExecutor, game_session, set_session_executor};

const TICK: f64 = 1.0 / 60.0;

/// `fixtures/game.vs` mounted on a fresh store, its game run on `executor`.
fn mounted(executor: SessionExecutor) -> (NodeStore, NodeId) {
    set_session_executor(Some(executor));
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        viso::view!("fixtures/game.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    (store, root)
}

#[test]
fn a_mounted_game_on_its_thread_reaches_what_an_inline_one_does() {
    let (mut a, a_root) = mounted(SessionExecutor::Inline);
    let (mut b, b_root) = mounted(SessionExecutor::Thread);
    let inline = game_session(&a, a_root).expect("a game");
    let threaded = game_session(&b, b_root).expect("a game");
    assert!(!inline.borrow().on_thread() && threaded.borrow().on_thread());
    let state = |session: &Rc<std::cell::RefCell<GameSession>>, name| {
        session.borrow().state("Runner", name)
    };
    // Frames of uneven length, the jump pressed and released between some.
    let dts = [TICK, TICK / 2.0, TICK / 2.0, 3.0 * TICK, 0.0, TICK];
    for frame in 0..48 {
        let key = match frame % 12 {
            3 => Some(true),
            5 => Some(false),
            _ => None,
        };
        if let Some(down) = key {
            assert!(a.frame_clients_key(Key::Space, down));
            assert!(b.frame_clients_key(Key::Space, down));
        }
        let dt = dts[frame % dts.len()];
        a.run_frame_clients(dt);
        b.run_frame_clients(dt);
        // The frame shows the tick before the clock's, or an older one while
        // the simulation is behind; caught up, every tick sent is shown.
        let shown = state(&threaded, "steps");
        assert!(
            matches!(shown, Some(Value::Int(n)) if n <= threaded.borrow().clock().tick() as i64)
        );
        threaded.borrow_mut().catch_up();
        assert_eq!(
            threaded.borrow().clock().tick(),
            inline.borrow().clock().tick()
        );
        for name in ["steps", "jumps"] {
            assert_eq!(
                state(&threaded, name),
                state(&inline, name),
                "frame {frame} {name}"
            );
        }
        let hash = |session: &Rc<std::cell::RefCell<GameSession>>| {
            session
                .borrow_mut()
                .with(|game| game.world().store().hash())
        };
        assert_eq!(hash(&threaded), hash(&inline), "frame {frame}");
        assert_eq!(
            threaded.borrow().scheduler().world().store().hash(),
            hash(&inline),
            "the frame side shows the world the simulation reached"
        );
    }
    assert_eq!(state(&threaded, "jumps"), Some(Value::Int(4)));
    assert!(threaded.borrow_mut().take_faults().is_empty());
    let _ = viso_view::take_session_faults();
}

#[test]
fn a_threaded_views_tick_is_the_tick_it_shows() {
    set_session_executor(Some(SessionExecutor::Thread));
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        viso::view!("fixtures/ticks.vs")(&mut cx).id()
    };
    let session = game_session(&store, root).expect("a game");
    let label = |store: &NodeStore| {
        let node = store.arena().children(root).next().expect("the label");
        store.text_request(node).map(|r| r.text.to_string())
    };
    for _ in 0..8 {
        store.run_frame_clients(TICK);
        viso::ui::settle_states(
            &mut store,
            &mut states,
            &mut bindings,
            &mut viso::ui::ComputedStore::new(),
            &mut projectors,
            &mut viso::ui::EffectStore::new(),
            &mut lists,
            &mut Vec::new(),
        )
        .expect("settles");
        // A tick of points a tick: the tick read and the score read are of
        // the same shown tick, behind the clock the frame sent.
        let shown = session.borrow().shown_tick();
        assert!(shown <= session.borrow().clock().tick());
        assert_eq!(label(&store), Some(format!("{shown} {shown}")));
    }
    let _ = viso_view::take_session_faults();
}

fn persisting() -> Rc<Module> {
    let source = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame};

export system Progress implements Startup + FixedUpdate {
    @persist("best_score")
    state best: I64 = 0;
    state seen: I64 = -1;

    action startup(cx: GameStart) { seen = best; }
    action fixed_update(frame: FixedFrame) { best += 1; }
}
"#;
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let mut capabilities = CapabilitySet::new();
    capabilities.insert(PERSIST_CAPABILITY);
    let profile = TargetProfile {
        capabilities,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(source, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

#[test]
fn a_threaded_game_persists_through_the_apps_store() {
    let memory = MemoryStore::default();
    viso_view::install_persistence(Some(SharedStore::new(memory.clone())));
    set_session_executor(Some(SessionExecutor::Thread));
    let module = persisting();
    let mut game = GameSession::start(Rc::clone(&module), None).expect("starts");
    assert!(game.on_thread());
    assert_eq!(game.state("Progress", "seen"), Some(Value::Int(0)));
    game.with(|game| game.step(10));
    // A suspend stores what changed and makes the app's store durable.
    game.suspend();
    assert!(memory.get("best_score").is_some(), "{:?}", memory.keys());
    drop(game);

    // The next run loads it on the main thread before its start.
    let mut again = GameSession::start(module, None).expect("starts");
    assert_eq!(again.state("Progress", "seen"), Some(Value::Int(10)));
    again.with(|game| game.step(5));
    again.suspend();
    assert!(viso_view::take_persist_reports().is_empty());
    drop(again);
    let mut last = GameSession::start(persisting(), None).expect("starts");
    assert_eq!(last.state("Progress", "seen"), Some(Value::Int(15)));
    last.suspend();
    viso_view::install_persistence(None);
}

#[test]
fn a_threaded_game_dropped_without_a_suspend_keeps_its_last_writes() {
    let memory = MemoryStore::default();
    viso_view::install_persistence(Some(SharedStore::new(memory.clone())));
    set_session_executor(Some(SessionExecutor::Thread));
    let module = persisting();
    let mut game = GameSession::start(Rc::clone(&module), None).expect("starts");
    game.with(|game| game.step(7));
    // The simulation's drop writes them; the session's hands them on.
    drop(game);
    let mut again = GameSession::start(module, None).expect("starts");
    assert_eq!(again.state("Progress", "seen"), Some(Value::Int(7)));
    again.suspend();
    viso_view::install_persistence(None);
}

#[test]
fn the_models_a_view_ships_give_the_game_their_rigs() {
    let model = viso::ui::resource::ResourceId::of("models/crate.glb");
    let bytes = viso::ui::AssetBytes::Static(include_bytes!("../assets/models/crate.glb"));
    for executor in [SessionExecutor::Inline, SessionExecutor::Thread] {
        set_session_executor(Some(executor));
        let mut game = GameSession::start(persisting(), None).expect("starts");
        let asset = viso_behavior::native::ModelRef(model.0);
        assert!(game.with(move |game| game.world().rig(asset).is_none()));
        game.set_assets([(model, bytes.clone())]);
        // The simulation samples the rig the view draws, and the frame's
        // copy of the world answers from it too.
        assert!(game.with(move |game| game.world().rig(asset).is_some()));
        assert!(game.scheduler().world().rig(asset).is_some());
    }
}
