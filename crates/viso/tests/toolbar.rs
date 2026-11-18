//! A toolbar driven through the facade: at full width every tool shows and
//! the more button does not; narrowed, the least important tools fold into
//! the more list (held to a golden with the list open), a pick there runs
//! the tool, and widened again they come back.
#![cfg(feature = "headless")]

use std::cell::{Cell, RefCell};
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted, golden};
use viso::platform::{
    Modifiers as RawModifiers, PointerButtons as RawButtons, PointerPhase as RawPhase, RawEvent,
    RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{Axis, BoxStyle, ColorToken, FlexStyle, NodeId, Rect, Role, Sizing};
use viso::widgets::{ToolbarHandle, toolbar, toolbar_item};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

/// Each tool and its priority.
const TOOLS: [(&str, i32); 6] = [
    ("Undo", 5),
    ("Redo", 4),
    ("Cut", 1),
    ("Copy", 2),
    ("Paste", 3),
    ("Share", 0),
];

thread_local! {
    static RAN: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    static BAR: Cell<Option<ToolbarHandle>> = const { Cell::new(None) };
}

struct BarApp;

impl Application for BarApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        RAN.with(|r| r.borrow_mut().clear());
        BarApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (480.0, 200.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let bar: ToolbarHandle = cx.handle();
        BAR.with(|b| b.set(Some(bar)));
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                size: Sizing::fill(),
                style: BoxStyle::solid(ColorToken::Background.rgba()),
                ..FlexStyle::default()
            },
            |cx| {
                toolbar()
                    .items(TOOLS.map(|(name, priority)| {
                        toolbar_item(name)
                            .priority(priority)
                            .on_press(move |_| RAN.with(|r| r.borrow_mut().push(name)))
                    }))
                    .label("Edit")
                    .handle(bar)
                    .build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn resize(width: u32) -> Vec<RawEvent> {
    vec![
        RawEvent::Resized {
            window: WIN,
            width,
            height: 200,
        },
        redraw(),
        redraw(),
        redraw(),
    ]
}

fn click(x: f64, y: f64) -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            x,
            y,
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    vec![
        at(RawButtons::PRIMARY, RawPhase::Down),
        at(RawButtons::NONE, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

fn drive(steps: &[Vec<RawEvent>]) -> (DrivenApp<BarApp>, Vec<&'static str>) {
    let mut script = vec![redraw(), redraw(), redraw()];
    script.extend(steps.iter().flatten().cloned());
    script.extend([redraw(), redraw()]);
    let app = drive_scripted::<BarApp>(script, STEP);
    (app, RAN.with(|r| r.borrow().clone()))
}

fn folded(app: &DrivenApp<BarApp>) -> Vec<&'static str> {
    let bar = BAR.with(|b| b.get()).expect("built");
    bar.folded(app.states())
        .into_iter()
        .map(|i| TOOLS[i].0)
        .collect()
}

/// The shown nodes of `role` labelled `name`, and their boxes.
fn shown(app: &DrivenApp<BarApp>, role: Role, name: &str) -> Vec<(NodeId, Rect)> {
    let store = app.store();
    let mut stack = vec![app.root().unwrap()];
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        if store.hidden(id) {
            continue;
        }
        if store
            .semantics(id)
            .is_some_and(|s| s.role == role && s.label.as_deref() == Some(name))
        {
            out.push((id, store.bounds(id)));
        }
        stack.extend(store.arena().children(id));
    }
    out
}

fn center(r: Rect) -> (f64, f64) {
    (f64::from(r.x + r.w * 0.5), f64::from(r.y + r.h * 0.5))
}

#[test]
fn every_tool_shows_while_the_row_holds_them() {
    let (app, _) = drive(&[]);
    assert!(folded(&app).is_empty());
    assert!(shown(&app, Role::Button, "More").is_empty());
    for (name, _) in TOOLS {
        assert_eq!(shown(&app, Role::Button, name).len(), 1, "{name}");
    }
}

#[test]
fn narrowed_the_least_important_fold_into_the_more_list_and_come_back() {
    let (app, _) = drive(&[resize(240)]);
    let gone = folded(&app);
    assert!(!gone.is_empty() && gone.len() < TOOLS.len(), "{gone:?}");
    // Whatever folded is less important than whatever stayed.
    let priority = |n: &str| TOOLS.iter().find(|t| t.0 == n).unwrap().1;
    let lowest_kept = TOOLS
        .iter()
        .filter(|t| !gone.contains(&t.0))
        .map(|t| t.1)
        .min()
        .unwrap();
    assert!(gone.iter().all(|&n| priority(n) < lowest_kept), "{gone:?}");
    assert!(gone.contains(&"Share") && !gone.contains(&"Undo"));
    let more = shown(&app, Role::Button, "More");
    assert_eq!(more.len(), 1);
    let (_, more) = more[0];
    assert!(
        more.x + more.w <= 240.0,
        "the more button shows inside the bar"
    );

    // The list holds what folded; a pick there runs it.
    let (x, y) = center(more);
    let (app, _) = drive(&[resize(240), click(x, y)]);
    for &name in &gone {
        assert_eq!(shown(&app, Role::MenuItem, name).len(), 1, "{name} listed");
    }
    assert!(shown(&app, Role::MenuItem, "Undo").is_empty());
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "toolbar_overflow"),
        w,
        h,
        &bgra,
        2,
    );
    let (_, row) = shown(&app, Role::MenuItem, "Share")[0];
    let (rx, ry) = center(row);
    let (app, ran) = drive(&[resize(240), click(x, y), click(rx, ry)]);
    assert_eq!(ran, ["Share"]);
    assert!(
        shown(&app, Role::MenuItem, "Share").is_empty(),
        "a pick closes the list"
    );

    let (app, _) = drive(&[resize(240), resize(480)]);
    assert!(folded(&app).is_empty(), "widened, every tool comes back");
    assert!(shown(&app, Role::Button, "More").is_empty());
}
