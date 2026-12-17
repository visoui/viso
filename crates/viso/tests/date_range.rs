//! Range calendars and date range pickers driven through the facade: a
//! press starts a range and a second ends it, the days between on a band
//! and announced selected; a range too short or too long starts again
//! instead; a drag from one day to another picks the range between them;
//! Shift with the arrows moves the end the range did not start from; the
//! picker's field names its range in brief and its panel closes on a range
//! picked.
#![cfg(feature = "headless")]

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::calendar::{Date, DateRange, Weekday};
use viso::ui::{Axis, Component, FlexStyle, Inset, NodeId, NodeStore, Role, Sizing};
use viso::widgets::{date_range_picker, range_calendar};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static HEARD: RefCell<Vec<DateRange>> = const { RefCell::new(Vec::new()) };
}

fn heard() -> Vec<DateRange> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

fn date(y: i32, m: u32, d: u32) -> Date {
    Date::new(y, m, d).unwrap()
}

fn range(a: Date, b: Date) -> DateRange {
    DateRange::new(a, b)
}

/// A Monday-first range calendar in November 2026 taking two to seven
/// days, and a picker holding November 12 to 18.
struct RangeApp;

impl Application for RangeApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        RangeApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: Axis::Row,
                padding: Inset::all(20.0),
                gap: 20.0,
                ..FlexStyle::default()
            },
            |cx| {
                range_calendar("Stay")
                    .today(date(2026, 11, 3))
                    .first_weekday(Weekday::Monday)
                    .min_days(2)
                    .max_days(7)
                    .on_change(|_, r| HEARD.with(|h| h.borrow_mut().push(r)))
                    .build(cx);
                cx.flex(
                    FlexStyle {
                        size: Sizing::fixed(300.0, 40.0),
                        ..FlexStyle::default()
                    },
                    |cx| {
                        date_range_picker("Trip")
                            .today(date(2026, 11, 3))
                            .first_weekday(Weekday::Monday)
                            .value(range(date(2026, 11, 12), date(2026, 11, 18)))
                            .on_change(|_, r| HEARD.with(|h| h.borrow_mut().push(r)))
                            .build(cx);
                    },
                );
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(at: (f32, f32), buttons: RawButtons, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        f64::from(at.0),
        f64::from(at.1),
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    vec![
        mouse(at, RawButtons::NONE, RawPhase::Moved),
        mouse(at, RawButtons::PRIMARY, RawPhase::Down),
        mouse(at, RawButtons::PRIMARY, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

/// A press at `from`, a drag to `to`, a release there.
fn drag(from: (f32, f32), to: (f32, f32)) -> Vec<RawEvent> {
    let mid = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
    vec![
        mouse(from, RawButtons::NONE, RawPhase::Moved),
        mouse(from, RawButtons::PRIMARY, RawPhase::Down),
        redraw(),
        mouse(mid, RawButtons::PRIMARY, RawPhase::Moved),
        redraw(),
        mouse(to, RawButtons::PRIMARY, RawPhase::Moved),
        redraw(),
        mouse(to, RawButtons::PRIMARY, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

fn shift_key(code: Key) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers {
                shift: true,
                ..RawModifiers::default()
            },
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<RangeApp> {
    heard();
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<RangeApp>(script, STEP)
}

/// The shown node under `id` named `label`, with `role` if given.
fn named(store: &NodeStore, id: NodeId, role: Option<Role>, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store.semantics(id).is_some_and(|s| {
        s.label.as_deref() == Some(label) && role.is_none_or(|role| s.role == role)
    }) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| named(store, kid, role, label))
}

fn find(app: &DrivenApp<RangeApp>, role: Option<Role>, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), role, label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"))
}

/// The middle of November `day`, 2026, on the calendar shown first.
fn day(app: &DrivenApp<RangeApp>, day: u32) -> (f32, f32) {
    let d = date(2026, 11, day);
    let names = viso::ui::calendar::DateNames::default();
    let node = find(app, Some(Role::Cell), &(names.long)(&names, d));
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn selected(app: &DrivenApp<RangeApp>, day: u32) -> bool {
    let names = viso::ui::calendar::DateNames::default();
    let node = find(
        app,
        Some(Role::Cell),
        &(names.long)(&names, date(2026, 11, day)),
    );
    app.store().semantic_state(node).unwrap().selected == Some(true)
}

#[test]
fn a_second_press_ends_the_range_the_first_started() {
    let app = run(&[]);
    let (ten, fourteen) = (day(&app, 10), day(&app, 14));
    let app = run(&[click(ten)]);
    assert!(heard().is_empty(), "one press only starts it");
    assert!(selected(&app, 10));
    let app = run(&[click(ten), click(fourteen)]);
    assert_eq!(heard(), [range(date(2026, 11, 10), date(2026, 11, 14))]);
    for d in 10..=14 {
        assert!(selected(&app, d), "November {d} is in the range");
    }
    assert!(!selected(&app, 9) && !selected(&app, 15));
    // Tuesday 10 to Saturday 14: the band from the middle of Tuesday to the
    // middle of Saturday, both ends on discs.
    let store = app.store();
    let names = viso::ui::calendar::DateNames::default();
    let cell = named(
        store,
        app.root().unwrap(),
        Some(Role::Cell),
        &(names.long)(&names, date(2026, 11, 12)),
    )
    .unwrap();
    let row = store.arena().parent(cell).unwrap();
    let week = store.days(row).unwrap();
    assert_eq!(week.band, Some((1, 5)));
    assert_eq!(week.band_ends, (true, true));
    assert_eq!((week.selected, week.end), (Some(1), Some(5)));
}

#[test]
fn a_range_too_short_or_too_long_starts_again() {
    let app = run(&[]);
    let (ten, eleven, twenty) = (day(&app, 10), day(&app, 11), day(&app, 20));
    // One day is too short for two at least: the second press starts again
    // there.
    run(&[click(ten), click(ten)]);
    assert!(heard().is_empty());
    // Eleven days are too long for seven at most.
    let app = run(&[click(ten), click(twenty)]);
    assert!(heard().is_empty());
    assert!(selected(&app, 20) && !selected(&app, 10), "started again");
    run(&[click(ten), click(ten), click(eleven)]);
    assert_eq!(heard(), [range(date(2026, 11, 10), date(2026, 11, 11))]);
}

#[test]
fn a_drag_from_one_day_to_another_picks_the_days_between() {
    let app = run(&[]);
    let (ten, thirteen) = (day(&app, 10), day(&app, 13));
    run(&[drag(ten, thirteen)]);
    assert_eq!(heard(), [range(date(2026, 11, 10), date(2026, 11, 13))]);
}

#[test]
fn shift_with_the_arrows_moves_the_end_it_did_not_start_from() {
    let app = run(&[]);
    let ten = day(&app, 10);
    run(&[
        click(ten),
        shift_key(Key::Right),
        shift_key(Key::Right),
        // Back past the day it started from: one day is too short, then the
        // range turns to the days before it.
        shift_key(Key::Left),
        shift_key(Key::Left),
        shift_key(Key::Left),
        // A week on from the day it started from, then two: fourteen days
        // are too long, the focus moves and the range stays.
        shift_key(Key::Down),
        shift_key(Key::Down),
    ]);
    assert_eq!(
        heard(),
        [
            range(date(2026, 11, 10), date(2026, 11, 11)),
            range(date(2026, 11, 10), date(2026, 11, 12)),
            range(date(2026, 11, 10), date(2026, 11, 11)),
            range(date(2026, 11, 9), date(2026, 11, 10)),
            range(date(2026, 11, 10), date(2026, 11, 16)),
        ]
    );
}

#[test]
fn the_picker_names_its_range_and_closes_on_one_picked() {
    let app = run(&[]);
    let field = find(&app, Some(Role::ComboBox), "Trip");
    let said = |app: &DrivenApp<RangeApp>| {
        let field = find(app, Some(Role::ComboBox), "Trip");
        app.store().semantics(field).unwrap().value.clone()
    };
    assert_eq!(
        said(&app).as_deref(),
        Some("Thursday, November 12, 2026 to Wednesday, November 18, 2026")
    );
    let r = app.store().world(field);
    let open = click((r.x + r.w * 0.5, r.y + r.h * 0.5));
    let app = run(std::slice::from_ref(&open));
    let panel = find(&app, Some(Role::Dialog), "Trip");
    let in_panel = |app: &DrivenApp<RangeApp>, d: u32| {
        let names = viso::ui::calendar::DateNames::default();
        let node = named(
            app.store(),
            panel,
            Some(Role::Cell),
            &(names.long)(&names, date(2026, 11, d)),
        )
        .unwrap();
        let r = app.store().world(node);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    };
    let (twenty, twenty_two) = (in_panel(&app, 20), in_panel(&app, 22));
    let app = run(&[open.clone(), click(twenty)]);
    assert!(!app.store().hidden(panel), "open while its end is picked");
    let app = run(&[open, click(twenty), click(twenty_two)]);
    assert_eq!(heard(), [range(date(2026, 11, 20), date(2026, 11, 22))]);
    assert!(app.store().hidden(panel), "a range picked closes it");
    assert_eq!(
        said(&app).as_deref(),
        Some("Friday, November 20, 2026 to Sunday, November 22, 2026")
    );
}

const GW: u32 = 300;
const GH: u32 = 300;
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const TOL: u8 = 2;

#[test]
fn a_range_draws_on_a_band_between_its_ends_and_matches_golden() {
    use std::path::PathBuf;
    use viso::__test_support::golden;
    use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
    use viso::render::{Rect, Renderer, Rgba};
    use viso::ui::{
        BindingTable, BoxStyle, SemanticProjector, StateStore, TextEdits, VirtualLists, paint_tree,
    };
    use viso::widgets::{ViewStyle, view};

    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, GW, GH);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let scene = view(ViewStyle {
        padding: Inset::all(16.0),
        size: Sizing::fill(),
        background: BoxStyle::solid(Rgba::new(0.97, 0.97, 0.98, 1.0)),
        ..Default::default()
    })
    .children(|cx| {
        // Tuesday 20 to Wednesday 28 October: across a week's end.
        range_calendar("Stay")
            .value(range(date(2026, 10, 20), date(2026, 10, 28)))
            .today(date(2026, 10, 9))
            .first_weekday(Weekday::Monday)
            .build(cx);
    });
    let root = {
        let mut cx = viso::ui::BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        scene.build(&mut cx);
        cx.root().unwrap()
    };
    store.layout(
        root,
        Rect::new(0.0, 0.0, GW as f32, GH as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, CLEAR, [GW as f32, GH as f32]);
    let actual = gpu.read_pixels_bgra8(surface);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/date-range.png");
    golden::check_bgra8(&path, GW, GH, &actual, TOL);
}
