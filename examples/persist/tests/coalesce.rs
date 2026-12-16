//! A view's writes to a `@persist` state coalesce: a burst of them is
//! encoded and stored once, a second after the first, and a suspend stores
//! what is still waiting at once.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::platform::{Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId};
use viso::prelude::*;
use viso::ui::WindowConfig;
use viso_view::persist::{MemoryStore, PersistStore, SharedStore};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Tally {
        @persist("tally.clicks")
        state clicks = 0;
        view {
            Text("{clicks}") { width: 200dp; height: 40dp; on click { clicks += 1; } }
        }
    }
}

struct App;

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
        App
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Tally::build(cx);
    }
}

/// A store counting the blobs stored under each key.
#[derive(Clone, Default)]
struct Counting {
    memory: MemoryStore,
    stores: Rc<RefCell<BTreeMap<String, u32>>>,
}

impl Counting {
    fn stores(&self, key: &str) -> u32 {
        self.stores.borrow().get(key).copied().unwrap_or(0)
    }
}

impl PersistStore for Counting {
    fn load(&mut self, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.memory.load(key)
    }

    fn store(&mut self, key: &str, blob: Vec<u8>) {
        *self.stores.borrow_mut().entry(key.to_owned()).or_default() += 1;
        self.memory.store(key, blob);
    }

    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click() -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            20.0,
            20.0,
            buttons,
            Modifiers::default(),
            phase,
        ))
    };
    vec![
        at(PointerButtons::NONE, PointerPhase::Moved),
        at(PointerButtons::PRIMARY, PointerPhase::Down),
        at(PointerButtons::PRIMARY, PointerPhase::Up),
        redraw(),
    ]
}

fn says(app: &DrivenApp<App>, text: &str) -> bool {
    app.says(text)
}

#[test]
fn a_burst_of_writes_is_stored_once_a_second_after_the_first() {
    let store = Counting::default();
    viso_view::install_persistence(Some(SharedStore::new(store.clone())));
    let mut app = drive_accessible::<App>(STEP);
    for _ in 0..5 {
        app.step(click(), 1);
    }
    assert!(says(&app, "5"), "five clicks");
    assert_eq!(store.stores("tally.clicks"), 0, "the writes wait");
    // Past the second.
    app.settle(70);
    assert_eq!(store.stores("tally.clicks"), 1, "stored together, once");

    app.step(click(), 1);
    app.step(vec![RawEvent::Suspended], 1);
    assert_eq!(
        store.stores("tally.clicks"),
        2,
        "a suspend stores what still waits"
    );
    app.step(vec![RawEvent::Resumed, redraw()], 1);
    app.settle(70);
    assert_eq!(
        store.stores("tally.clicks"),
        2,
        "nothing changed since, so nothing more is stored"
    );
    viso_view::install_persistence(None);

    let reloaded = {
        viso_view::install_persistence(Some(SharedStore::new(store.clone())));
        let app = drive_accessible::<App>(STEP);
        viso_view::install_persistence(None);
        app
    };
    assert!(says(&reloaded, "6"), "the next launch loads the last value");
}
