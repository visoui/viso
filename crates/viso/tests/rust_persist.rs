//! What a Rust app persists outlives it: a cell persisted under a key, a
//! router view's back stack and a viewport's scroll offset are stored a
//! second after they change, and the next launch opens on them.

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::ui::{EventCx, Handle, PageTransition, ScrollBehavior, ScrollRequest, ScrollStyle};
use viso_view::persist::{MemoryStore, SharedStore};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

#[derive(Debug, Clone, PartialEq)]
enum Route {
    Home,
    Detail(u32),
}

impl std::fmt::Display for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Route::Home => f.write_str("home"),
            Route::Detail(id) => write!(f, "detail/{id}"),
        }
    }
}

impl std::str::FromStr for Route {
    type Err = ();

    fn from_str(text: &str) -> Result<Route, ()> {
        match text.split_once('/') {
            None if text == "home" => Ok(Route::Home),
            Some(("detail", id)) => id.parse().map(Route::Detail).map_err(|_| ()),
            _ => Err(()),
        }
    }
}

thread_local! {
    /// The home page's viewport, each time the page is built.
    static VIEWPORT: RefCell<Option<Handle>> = const { RefCell::new(None) };
    /// The persisted tap count, as last built.
    static TAPS: RefCell<Option<State<i32>>> = const { RefCell::new(None) };
    /// The back stack each time an `app://routes` link asked.
    static ROUTES: RefCell<Vec<Vec<Route>>> = const { RefCell::new(Vec::new()) };
}

struct App {
    taps: Option<State<i32>>,
    nav: Option<Navigator<Route>>,
}

fn home(cx: &mut BuildCx<'_>) {
    let viewport = cx.scroll(ScrollStyle::default(), |cx| {
        cx.leaf(LeafStyle {
            size: Sizing::fixed(100.0, 4000.0),
            ..LeafStyle::default()
        });
    });
    cx.persist_scroll(viewport, "home");
    VIEWPORT.with(|v| *v.borrow_mut() = Some(viewport));
}

fn detail(cx: &mut BuildCx<'_>) {
    cx.leaf(LeafStyle::default());
}

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
        App {
            taps: None,
            nav: None,
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let taps = cx.persisted("taps", 0);
        TAPS.with(|t| *t.borrow_mut() = Some(taps));
        self.taps = Some(taps);
        let nav = router_view(
            Route::Home,
            routes! {
                Route::Home => home,
                Route::Detail(_) => detail,
            },
        )
        .transition(PageTransition::None)
        .persist("main")
        .build(cx);
        self.nav = Some(nav);
    }

    fn on_open_url(&mut self, cx: &mut EventCx<'_>, url: &str) {
        let (Some(taps), Some(nav)) = (self.taps, self.nav) else {
            return;
        };
        match url {
            "app://tap" => {
                taps.update(cx, |n| n + 1);
            }
            "app://routes" => ROUTES.with(|r| r.borrow_mut().push(nav.routes(cx))),
            "app://back" => {
                nav.pop(cx);
            }
            "app://scroll" => {
                if let Some(viewport) = VIEWPORT.with(|v| *v.borrow()) {
                    cx.scroll(
                        viewport.id(),
                        ScrollRequest::To(Vec2::new(0.0, 150.0)),
                        ScrollBehavior::Instant,
                    );
                }
            }
            _ => {
                if let Some(id) = url.strip_prefix("app://open/") {
                    nav.push(cx, Route::Detail(id.parse().unwrap_or(0)));
                }
            }
        }
    }
}

fn open(url: &str) -> RawEvent {
    RawEvent::OpenUrl {
        url: url.to_owned(),
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn taps(app: &DrivenApp<App>, taps: State<i32>) -> Option<StateValue> {
    app.states().get(taps.into())
}

#[test]
fn a_relaunch_opens_on_the_cell_the_stack_and_the_offset_left() {
    ROUTES.with(|r| r.borrow_mut().clear());
    let memory = MemoryStore::default();
    viso_view::install_persistence(Some(SharedStore::new(memory.clone())));
    {
        let mut app = drive_scripted::<App>(vec![redraw()], STEP);
        app.step(vec![open("app://scroll"), redraw()], 2);
        app.step(
            vec![
                open("app://tap"),
                open("app://tap"),
                open("app://open/7"),
                redraw(),
            ],
            1,
        );
        assert_eq!(
            memory.get("state/taps"),
            None,
            "a cell waits a second before it is stored"
        );
        assert!(
            memory.get("route/main").is_some(),
            "a back stack is stored as it changes"
        );
        app.settle(70);
        assert!(memory.get("state/taps").is_some(), "stored a second on");
        assert!(memory.get("scroll/home").is_some(), "the offset too");
        let tapped = memory.get("state/taps");
        app.step(vec![open("app://tap"), redraw()], 1);
        app.step(vec![RawEvent::Suspended], 1);
        assert_ne!(
            memory.get("state/taps"),
            tapped,
            "a suspend stores what waits"
        );
    }

    let mut app = drive_scripted::<App>(vec![redraw(), redraw(), open("app://routes")], STEP);
    let taps_cell = TAPS.with(|t| *t.borrow()).expect("built");
    assert_eq!(taps(&app, taps_cell), Some(StateValue::Int(3)));
    assert_eq!(
        ROUTES.with(|r| r.borrow().clone()),
        [vec![Route::Home, Route::Detail(7)]],
        "the stack it left"
    );
    let viewport = VIEWPORT.with(|v| *v.borrow()).expect("home built");
    assert_eq!(
        app.store().scroll(viewport.id()),
        Vec2::ZERO,
        "a covered page is not laid out: its offset waits"
    );
    app.step(vec![open("app://back"), redraw()], 2);
    assert_eq!(
        app.store().scroll(viewport.id()),
        Vec2::new(0.0, 150.0),
        "the page shows where it was left"
    );
    viso_view::install_persistence(None);
}

#[test]
fn a_stack_whose_route_no_longer_parses_opens_where_it_still_does() {
    ROUTES.with(|r| r.borrow_mut().clear());
    let memory = MemoryStore::default();
    let mut shared = SharedStore::new(memory.clone());
    use viso_view::persist::PersistStore;
    // A stack an older build stored: its last route is no longer one.
    let mut blob = vec![1u8, 3];
    for route in ["home", "detail/2", "settings"] {
        blob.push(route.len() as u8);
        blob.extend_from_slice(route.as_bytes());
    }
    shared.store("route/main", blob);
    viso_view::install_persistence(Some(shared));
    let _app = drive_scripted::<App>(vec![redraw(), open("app://routes")], STEP);
    assert_eq!(
        ROUTES.with(|r| r.borrow().clone()),
        [vec![Route::Home, Route::Detail(2)]]
    );
    viso_view::install_persistence(None);
}
