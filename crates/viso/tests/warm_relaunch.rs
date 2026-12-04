//! A second run in the process starts as the first did: what a run installs
//! on its thread and queues there is gone once `run` returns, as when an
//! Android app finished and relaunched in the same process (a warm start).
//!
//! The app reads what a run starts from when it is made, then leaves behind
//! everything it can: a persistence store, the development session's
//! settings, a session fault, a tick capture, the leave to open devices, and
//! a state cell. The second run must read what the first read.
//!
//! Native only: a web page is never relaunched in its process.
#![cfg(not(target_family = "wasm"))]

use std::cell::RefCell;
use std::time::Duration;

use viso::__private::{viso_ui, viso_view};
use viso::__test_support::run_to_end;
use viso::prelude::*;

const STEP: Duration = Duration::from_millis(16);

/// What a run finds on its thread when the app is made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    persistence: bool,
    reports: usize,
    faults: usize,
    history: Option<u32>,
    devices: bool,
    edits: bool,
    ticks: bool,
    allocations: usize,
    inline_jobs: bool,
}

impl Found {
    fn now() -> Found {
        Found {
            persistence: viso_view::installed_persistence().is_some(),
            reports: viso_view::take_persist_reports().len(),
            faults: viso_view::take_session_faults().len(),
            history: viso_view::session_history(),
            devices: viso_view::session_devices_allowed(),
            edits: viso_view::source_edit::is_open(),
            ticks: viso_view::tick_capture().is_some(),
            allocations: queued_cells(),
            inline_jobs: viso_ui::work::inline_pending(),
        }
    }
}

/// The state cells queued for a development session, which queues them only
/// in a hot-reload build.
fn queued_cells() -> usize {
    #[cfg(feature = "hot-reload")]
    {
        let mut queued = Vec::new();
        viso_ui::state_origin::take_allocations(&mut queued);
        queued.len()
    }
    #[cfg(not(feature = "hot-reload"))]
    {
        0
    }
}

thread_local! {
    static FOUND: RefCell<Vec<Found>> = const { RefCell::new(Vec::new()) };
}

struct Litter;

impl Application for Litter {
    fn new(_cx: &mut AppCx) -> Self {
        FOUND.with(|found| found.borrow_mut().push(Found::now()));
        viso_view::install_persistence(Some(viso_view::persist::SharedStore::new(
            viso_view::persist::MemoryStore::default(),
        )));
        viso_view::queue_session_fault("a fault the run never reported".into());
        viso_view::keep_session_history(Some(30));
        viso_view::allow_session_devices();
        viso_view::source_edit::open(true);
        viso_view::open_tick_capture(std::time::Instant::now());
        Litter
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let count = cx.state(StateValue::Int(0));
        let leaf = cx.leaf(LeafStyle::default());
        cx.bind(count, leaf, DirtyClass::PAINT);
    }
}

#[test]
fn a_second_run_in_the_process_starts_as_the_first_did() {
    run_to_end::<Litter>(vec![], STEP);
    run_to_end::<Litter>(vec![], STEP);
    let found = FOUND.with(|found| found.borrow().clone());
    assert_eq!(found.len(), 2, "each run made the app once");
    assert_eq!(
        found[0],
        Found {
            persistence: false,
            reports: 0,
            faults: 0,
            history: None,
            devices: false,
            edits: false,
            ticks: false,
            allocations: 0,
            inline_jobs: false,
        },
        "the first run starts on a clean thread"
    );
    assert_eq!(
        found[1], found[0],
        "the second run finds what the first did"
    );
    // Nothing the second run left stays behind it either.
    assert_eq!(Found::now(), found[0]);
}
