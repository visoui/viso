//! A radial menu driven through the facade: a secondary press opens the
//! ring centred on it and a flick and release picks the wedge it points
//! into; a click leaves it open, hovering lights a wedge (held to a golden)
//! and a click on one picks it; the keyboard walks the enabled items and
//! picks; Escape, a click in the hole and a press outside close it.
#![cfg(feature = "headless")]

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted, golden};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{BoxStyle, FlexStyle, NodeId, Role, Sizing};
use viso::widgets::{radial_item, radial_menu};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const SIZE: f64 = 320.0;
const MID: f64 = SIZE / 2.0;

thread_local! {
    static PICKED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

struct RingApp;

impl Application for RingApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        PICKED.with(|p| p.borrow_mut().clear());
        RingApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (SIZE, SIZE),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                style: BoxStyle::solid(viso::ui::ColorToken::Background.rgba()),
                ..FlexStyle::default()
            },
            |cx| {
                let item = |name: &'static str| {
                    radial_item(name).on_pick(move |_| PICKED.with(|p| p.borrow_mut().push(name)))
                };
                radial_menu()
                    .item(item("Copy"))
                    .item(item("Paste"))
                    .item(item("Share"))
                    .item(item("Delete").disabled())
                    .label("Edit")
                    .build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f64, y: f64, buttons: RawButtons, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        x,
        y,
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

fn settle() -> Vec<RawEvent> {
    vec![redraw(), redraw(), redraw()]
}

/// A press and release of `buttons` at `(x, y)`.
fn click(x: f64, y: f64, buttons: RawButtons) -> Vec<RawEvent> {
    let mut out = vec![
        mouse(x, y, buttons, RawPhase::Down),
        mouse(x, y, RawButtons::NONE, RawPhase::Up),
    ];
    out.extend(settle());
    out
}

fn key(code: Key) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers::default(),
        })
    };
    let mut out = vec![raw(true), raw(false)];
    out.extend(settle());
    out
}

fn drive(script: &[Vec<RawEvent>]) -> (DrivenApp<RingApp>, Vec<&'static str>) {
    let mut all = vec![redraw(), redraw()];
    all.extend(script.iter().flatten().cloned());
    all.extend(settle());
    let app = drive_scripted::<RingApp>(all, STEP);
    let picked = PICKED.with(|p| p.borrow().clone());
    (app, picked)
}

/// Every node under `root`, depth first.
fn nodes(app: &DrivenApp<RingApp>) -> Vec<NodeId> {
    let store = app.store();
    let mut out = Vec::new();
    let mut stack = vec![app.root().unwrap()];
    while let Some(id) = stack.pop() {
        out.push(id);
        stack.extend(store.arena().children(id));
    }
    out
}

fn with_role(app: &DrivenApp<RingApp>, role: Role) -> Vec<NodeId> {
    let store = app.store();
    let mut found: Vec<NodeId> = nodes(app)
        .into_iter()
        .filter(|&id| store.semantics(id).is_some_and(|s| s.role == role))
        .collect();
    found.sort_by_key(|id| id.index());
    found
}

/// Whether the ring shows.
fn open(app: &DrivenApp<RingApp>) -> bool {
    let ring = with_role(app, Role::Menu)[0];
    !app.store().hidden(ring)
}

/// The label of the item that holds the focus.
fn focused_item(app: &DrivenApp<RingApp>) -> Option<String> {
    let store = app.store();
    let id = store.focused()?;
    let s = store.semantics(id)?;
    (s.role == Role::MenuItem).then(|| s.label.clone().unwrap_or_default())
}

fn secondary_down() -> Vec<RawEvent> {
    let mut out = vec![mouse(MID, MID, RawButtons::SECONDARY, RawPhase::Down)];
    out.extend(settle());
    out
}

#[test]
fn a_press_flick_and_release_picks_the_wedge_it_points_into() {
    let flick = vec![
        mouse(
            MID + 30.0,
            MID + 2.0,
            RawButtons::SECONDARY,
            RawPhase::Moved,
        ),
        redraw(),
        // Past the ring the direction still counts.
        mouse(
            MID + 140.0,
            MID + 5.0,
            RawButtons::SECONDARY,
            RawPhase::Moved,
        ),
        redraw(),
        mouse(MID + 140.0, MID + 5.0, RawButtons::NONE, RawPhase::Up),
    ];
    let (app, picked) = drive(&[secondary_down(), flick]);
    assert_eq!(picked, ["Paste"], "the right wedge");
    assert!(!open(&app), "a pick closes it");

    // Back over the hole before the release, nothing is picked.
    let back = vec![
        mouse(MID + 60.0, MID, RawButtons::SECONDARY, RawPhase::Moved),
        mouse(MID + 4.0, MID + 4.0, RawButtons::SECONDARY, RawPhase::Moved),
        mouse(MID + 4.0, MID + 4.0, RawButtons::NONE, RawPhase::Up),
    ];
    let (app, picked) = drive(&[secondary_down(), back]);
    assert!(picked.is_empty());
    assert!(
        !open(&app),
        "a release over the hole after a sweep closes it"
    );
}

#[test]
fn a_click_leaves_it_open_centred_and_a_click_on_a_wedge_picks() {
    let (app, picked) = drive(&[click(MID, MID, RawButtons::SECONDARY)]);
    assert!(picked.is_empty());
    assert!(open(&app));
    let ring = with_role(&app, Role::Menu)[0];
    let r = app.store().bounds(ring);
    assert_eq!((r.x + r.w * 0.5, r.y + r.h * 0.5), (MID as f32, MID as f32));
    let items = with_role(&app, Role::MenuItem);
    let labels: Vec<_> = items
        .iter()
        .map(|&id| app.store().semantics(id).unwrap().label.clone().unwrap())
        .collect();
    assert_eq!(labels, ["Copy", "Paste", "Share", "Delete"]);
    assert_eq!(
        app.store().semantics(ring).unwrap().label.as_deref(),
        Some("Edit")
    );
    assert!(!app.store().enabled(items[3]), "Delete is disabled");

    // Hovering the top wedge lights it.
    let hover = vec![
        mouse(MID - 4.0, MID - 60.0, RawButtons::NONE, RawPhase::Moved),
        redraw(),
        redraw(),
    ];
    let (app, _) = drive(&[click(MID, MID, RawButtons::SECONDARY), hover.clone()]);
    assert_eq!(focused_item(&app).as_deref(), Some("Copy"));
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "radial_menu"),
        w,
        h,
        &bgra,
        2,
    );

    // A click on the bottom wedge picks it; one on the disabled left wedge
    // does nothing.
    let (app, picked) = drive(&[
        click(MID, MID, RawButtons::SECONDARY),
        click(MID - 60.0, MID + 3.0, RawButtons::PRIMARY),
        click(MID + 3.0, MID + 60.0, RawButtons::PRIMARY),
    ]);
    assert_eq!(picked, ["Share"]);
    assert!(!open(&app));
}

#[test]
fn the_keyboard_walks_the_enabled_items_and_picks() {
    let open_it = click(MID, MID, RawButtons::SECONDARY);
    let (app, _) = drive(&[open_it.clone(), key(Key::Right)]);
    assert_eq!(focused_item(&app).as_deref(), Some("Copy"));
    let (app, _) = drive(&[open_it.clone(), key(Key::Left)]);
    assert_eq!(focused_item(&app).as_deref(), Some("Share"), "past Delete");
    let (app, picked) = drive(&[
        open_it.clone(),
        key(Key::Left),
        key(Key::Right),
        key(Key::Enter),
    ]);
    assert_eq!(picked, ["Copy"]);
    assert!(!open(&app));
}

#[test]
fn escape_the_hole_and_a_press_outside_close_it() {
    let open_it = click(MID, MID, RawButtons::SECONDARY);
    let (app, _) = drive(&[open_it.clone(), key(Key::Escape)]);
    assert!(!open(&app), "Escape");
    let (app, _) = drive(&[open_it.clone(), click(MID + 3.0, MID, RawButtons::PRIMARY)]);
    assert!(!open(&app), "a click in the hole");
    let (app, picked) = drive(&[open_it, click(8.0, 8.0, RawButtons::PRIMARY)]);
    assert!(!open(&app), "a press outside");
    assert!(picked.is_empty());
}
