//! A view's `TagField`: the framework builds its chips and its field inside
//! it; typing the separator or Enter turns what is typed into tags, the
//! blank, the repeated and those past `max` left out, writing the bound
//! state back and running `changed`; Backspace in the empty field and a
//! chip's cross remove a tag; tags written from outside show without a
//! report.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Tagger {
        state labels: List<String> = ["rust"];
        state edits = 0;
        view {
            Column {
                width: 600dp;
                height: 500dp;
                padding: 20dp;
                gap: 20dp;
                TagField {
                    label: "Labels";
                    placeholder: "Add a label";
                    max: 3;
                    bind tags <=> labels;
                    on changed(e) { edits += 1; }
                }
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: labels.contains("ui"); }
                    Text { width: 20dp; height: 20dp; visible: labels.len() == 3; }
                    Text { width: 20dp; height: 20dp; visible: edits > 0; }
                    Text { width: 20dp; height: 20dp; on click { labels = ["a", "b"]; } }
                }
            }
        }
    }
}

struct TaggerApp;

impl Application for TaggerApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        TaggerApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Tagger::build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(at: (f32, f32), buttons: RawButtons, phase: RawPhase) -> Vec<RawEvent> {
    vec![
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            f64::from(at.0),
            f64::from(at.1),
            buttons,
            RawModifiers::default(),
            phase,
        )),
        redraw(),
    ]
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    let mut out = mouse(at, RawButtons::NONE, RawPhase::Moved);
    out.extend(mouse(at, RawButtons::PRIMARY, RawPhase::Down));
    out.extend(mouse(at, RawButtons::NONE, RawPhase::Up));
    out.push(redraw());
    out
}

fn typed(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Text(RawText {
            window: WIN,
            text: text.to_owned(),
        }),
        redraw(),
        redraw(),
    ]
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
    vec![raw(true), raw(false), redraw(), redraw()]
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<TaggerApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<TaggerApp>(script, STEP)
}

/// The shown node under `id` whose label is `label`, with `role` if given.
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

fn find(app: &DrivenApp<TaggerApp>, role: Option<Role>, label: &str) -> Option<NodeId> {
    named(app.store(), app.root().unwrap(), role, label)
}

fn middle(app: &DrivenApp<TaggerApp>, role: Option<Role>, label: &str) -> (f32, f32) {
    let node = find(app, role, label).unwrap_or_else(|| panic!("nothing shows `{label}`"));
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<TaggerApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<TaggerApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    let r = store.world(store.arena().children(row).nth(which).unwrap());
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

const CHIP: Option<Role> = Some(Role::Button);

/// The tags the chips show, in order.
fn chips(app: &DrivenApp<TaggerApp>) -> Vec<String> {
    let store = app.store();
    let group = find(app, Some(Role::Group), "Labels").expect("the tag field");
    let mut out = Vec::new();
    fn walk(store: &NodeStore, id: NodeId, out: &mut Vec<String>) {
        if let Some(s) = store.semantics(id).filter(|s| s.role == Role::Button) {
            out.extend(s.label.clone());
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        for kid in kids {
            walk(store, kid, out);
        }
    }
    walk(store, group, &mut out);
    out
}

fn field(app: &DrivenApp<TaggerApp>) -> (f32, f32) {
    middle(app, Some(Role::TextField), "Labels")
}

#[test]
fn the_separator_and_enter_turn_what_is_typed_into_tags() {
    let app = run(&[]);
    assert_eq!(chips(&app), ["rust"]);
    let at = field(&app);
    let rust = find(&app, CHIP, "rust");
    let app = run(&[click(at), typed("ui,")]);
    assert_eq!(chips(&app), ["rust", "ui"]);
    assert_eq!(find(&app, CHIP, "rust"), rust, "the chip before stays");
    assert!(marked(&app, 0), "written back");
    assert!(marked(&app, 2), "reported");
    let app = run(&[click(at), typed("web"), key(Key::Enter)]);
    assert_eq!(chips(&app), ["rust", "web"], "Enter takes the rest");
    let app = run(&[click(at), typed(" rust, , a,b,c,")]);
    assert_eq!(
        chips(&app),
        ["rust", "a", "b"],
        "the repeated, the blank and those past the most left out"
    );
    assert!(marked(&app, 1));
}

#[test]
fn backspace_and_a_chips_cross_remove_a_tag() {
    let app = run(&[]);
    let at = field(&app);
    let app = run(&[click(at), typed("ui,web,"), key(Key::Backspace)]);
    assert_eq!(chips(&app), ["rust", "ui"], "Backspace in the empty field");
    let grown = run(&[click(at), typed("ui,")]);
    let chip = find(&grown, CHIP, "rust").expect("the chip");
    let r = grown.store().world(chip);
    let cross = (r.x + r.w - 8.0, r.y + r.h * 0.5);
    let body = (r.x + 10.0, r.y + r.h * 0.5);
    let app = run(&[click(at), typed("ui,"), click(body)]);
    assert_eq!(
        chips(&app),
        ["rust", "ui"],
        "a press off the cross keeps it"
    );
    let app = run(&[click(at), typed("ui,"), click(cross)]);
    assert_eq!(chips(&app), ["ui"], "its cross removes it");
    assert!(marked(&app, 0));
}

#[test]
fn tags_written_from_outside_show_without_a_report() {
    let app = run(&[]);
    let write = mark_at(&app, 3);
    let app = run(&[click(write)]);
    assert_eq!(chips(&app), ["a", "b"]);
    assert!(
        !marked(&app, 2),
        "a write from outside is not a user's change"
    );
    let at = field(&app);
    let app = run(&[click(write), click(at), typed("c,d,")]);
    assert_eq!(chips(&app), ["a", "b", "c"], "the most is three");
}
