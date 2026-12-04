//! A game's ticks in a profile capture: while one is open a session hands it
//! each frame's ticks, on the thread they ran on and the capture's clock;
//! once it closes the session stops profiling.
//!
//! Native only: a web page keeps no tick capture.
#![cfg(not(target_family = "wasm"))]

use std::time::Instant;

use viso::ui::input::Key;
use viso::ui::{
    BindingTable, BuildCx, NodeId, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists,
};
use viso_dev_protocol::profile::{SIM_THREAD, TickKind, Ticks, UI_THREAD, summarize_ticks};
use viso_game_view::{SessionExecutor, game_session, set_session_executor};

const TICK: f64 = 1.0 / 60.0;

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

/// Runs `frames` frames of a tick each, the jump pressed on one.
fn run(store: &mut NodeStore, frames: usize) {
    for frame in 0..frames {
        if frame == 2 {
            store.frame_clients_key(Key::Space, true);
        }
        store.run_frame_clients(TICK);
    }
}

fn check(ticks: &Ticks, thread: u32, after: u64) {
    assert!(!ticks.samples.is_empty());
    for sample in &ticks.samples {
        assert_eq!(sample.thread, thread);
        assert!(sample.at >= after, "{} before {after}", sample.at);
        for span in &sample.spans {
            assert!(span.start + span.nanos <= sample.nanos);
        }
    }
    let systems: Vec<&str> = ticks
        .per_name(&[TickKind::System])
        .into_iter()
        .map(|(name, ..)| name)
        .collect();
    assert!(systems.contains(&"Runner"), "{systems:?}");
    let metrics = summarize_ticks(ticks);
    assert_eq!(metrics[0].name, "tick");
}

#[test]
fn a_session_hands_an_open_capture_its_ticks_and_stops_when_it_closes() {
    for (executor, thread) in [
        (SessionExecutor::Inline, UI_THREAD),
        (SessionExecutor::Thread, SIM_THREAD),
    ] {
        let (mut store, root) = mounted(executor);
        let session = game_session(&store, root).expect("a game");
        run(&mut store, 3);
        assert!(viso_view::take_captured_ticks().samples.is_empty());

        let origin = Instant::now();
        viso_view::open_tick_capture(origin);
        // Each frame waits for its tick: frames faster than the simulation
        // send no more than the ticks in flight.
        for _ in 0..10 {
            run(&mut store, 1);
            session.borrow_mut().catch_up();
        }
        run(&mut store, 1);
        let ticks = viso_view::take_captured_ticks();
        check(&ticks, thread, 0);
        assert!(
            ticks.samples.len() >= 9,
            "{executor:?}: {}",
            ticks.samples.len()
        );
        let first = ticks.samples[0].tick;
        assert!(
            ticks.samples.windows(2).all(|w| w[1].tick == w[0].tick + 1),
            "every tick once, in order from {first}"
        );

        run(&mut store, 2);
        let rest = viso_view::close_tick_capture().expect("the capture");
        assert!(
            rest.samples
                .iter()
                .all(|t| t.tick > ticks.samples.last().unwrap().tick)
        );
        run(&mut store, 1);
        let profiling = session.borrow_mut().with(|game| game.profiling());
        assert!(
            !profiling,
            "{executor:?}: the session stops once the capture closed"
        );
        assert!(session.borrow_mut().take_faults().is_empty());
        let _ = viso_view::take_session_faults();
    }
}
