//! A view's hotkey editor, tree select, transfer, property inspector,
//! waveform and voice wave: each reports what the user changes, writes it
//! back through `bind`, and shows what the view sets.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted_frames};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Kit {
        state chord: Option<KeyChord> = None
        state food: Option<I64> = None
        state team: List<I64> = [1]
        state props: List<InspectorProperty> = [
            InspectorProperty { key: "wrap", name: "Wrap", value: PropertyValue::flag(false), group: "Text" },
            InspectorProperty { key: "size", name: "Size", value: PropertyValue::number { value: 12.0, min: 8.0, max: 72.0 }, group: "Text" },
        ]
        state edited = "none"
        state played: F32 = 0.0
        state level: F32 = 0.2
        computed described: String = match chord {
            Some(k) => if k.shift { "shifted" } else { "plain" }
            None => "none"
        }
        computed wrapped: String = match props[0].value {
            PropertyValue::flag(on) => if on { "wrapped" } else { "unwrapped" }
            _ => "?"
        }
        computed quarter: String = if played > 0.7 && played < 0.8 {
            "three quarters"
        } else if played > 0.45 && played < 0.55 {
            "half"
        } else {
            "{played}"
        }
        view {
            Column {
                width: fill
                height: fill
                gap: 8dp
                Row {
                    gap: 8dp
                    HotkeyEditor { label: "Shortcut"; bind chord <=> chord }
                    Text("chord {described}") { width: 200dp; height: 20dp }
                    Button("Clear chord") { on click { chord = None } }
                }
                Row {
                    gap: 8dp
                    TreeSelect {
                        label: "Food"
                        entries: [
                            TreeEntry { key: 1, label: "Fruit", folder: true },
                            TreeEntry { key: 2, label: "Apple", parent: Some(1) },
                            TreeEntry { key: 3, label: "Pear", parent: Some(1) },
                            TreeEntry { key: 4, label: "Veg", folder: true },
                            TreeEntry { key: 5, label: "Leek", parent: Some(4) },
                        ]
                        bind selected <=> food
                    }
                    Text("food {food ?? -1}") { width: 200dp; height: 20dp }
                    Button("Leek") { on click { food = Some(5) } }
                }
                Row {
                    gap: 8dp
                    Transfer(["Ada", "Grace", "Linus"]) { left_title: "People"; right_title: "Team"; bind right <=> team }
                    Text("team {team.len()} {team[0]}") { width: 200dp; height: 20dp }
                }
                Row {
                    gap: 8dp
                    PropertyInspector { width: 360dp; bind properties <=> props; on edited(e) { edited = e.key } }
                    Text("edited {edited} {wrapped}") { width: 200dp; height: 20dp }
                }
                Waveform([0.1, -0.5, 0.9, -0.3, 0.6, -0.8, 0.2, -0.1]) { width: 400dp; label: "Message"; seekable: true; bind played <=> played }
                Text("played {quarter}") { width: 200dp; height: 20dp }
                Row {
                    gap: 8dp
                    VoiceWave(level) { label: "Listening" }
                    Button("Louder") { on click { level = 0.9 } }
                    Button("Half") { on click { played = 0.5 } }
                }
            }
        }
    }
}

struct KitApp;

impl Application for KitApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        KitApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            size: (900.0, 900.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Kit::build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            f64::from(at.0),
            f64::from(at.1),
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    vec![
        at(RawButtons::NONE, RawPhase::Moved),
        at(RawButtons::PRIMARY, RawPhase::Down),
        at(RawButtons::NONE, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

fn key_with(code: Key, modifiers: RawModifiers) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers,
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<KitApp> {
    let mut script = vec![redraw(), redraw()];
    script.extend(steps.iter().flatten().cloned());
    script.extend([redraw(), redraw()]);
    // The voice wave ripples while it hears a level, asking for frames as
    // long as it does: the run takes the frames the script names.
    let frames = script.len() as u32 + 8;
    drive_scripted_frames::<KitApp>(script, STEP, frames)
}

/// The shown node under `id` that `label` names, a control before a
/// caption naming it the same.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    let named = |n: NodeId| {
        store.semantics(n).and_then(|s| s.label.as_deref()) == Some(label) && store.shows(n)
    };
    focusable(store, id, &named).or_else(|| any(store, id, &named))
}

fn focusable(store: &NodeStore, id: NodeId, named: &dyn Fn(NodeId) -> bool) -> Option<NodeId> {
    if named(id) && store.focusable(id) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| focusable(store, kid, named))
}

fn any(store: &NodeStore, id: NodeId, named: &dyn Fn(NodeId) -> bool) -> Option<NodeId> {
    if named(id) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| any(store, kid, named))
}

fn node(app: &DrivenApp<KitApp>, label: &str) -> NodeId {
    find(app.store(), app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing shown is labelled `{label}`"))
}

fn shows(app: &DrivenApp<KitApp>, label: &str) -> bool {
    find(app.store(), app.root().expect("mounted"), label).is_some()
}

fn middle(app: &DrivenApp<KitApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(node(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn then_click(steps: &mut Vec<Vec<RawEvent>>, label: &str) {
    let at = middle(&run(steps), label);
    steps.push(click(at));
}

fn value(app: &DrivenApp<KitApp>, label: &str) -> String {
    app.store()
        .semantics(node(app, label))
        .and_then(|s| s.value.clone())
        .unwrap_or_default()
}

#[test]
fn the_hotkey_editor_records_a_chord_and_shows_the_one_the_view_sets() {
    let mut steps = Vec::new();
    then_click(&mut steps, "Shortcut");
    let shift = RawModifiers {
        shift: true,
        ..RawModifiers::default()
    };
    steps.push(key_with(Key::K, shift));
    let app = run(&steps);
    assert!(shows(&app, "chord shifted"), "recorded and written back");
    assert!(
        value(&app, "Shortcut").contains('K'),
        "{}",
        value(&app, "Shortcut")
    );
    then_click(&mut steps, "Clear chord");
    let app = run(&steps);
    assert!(shows(&app, "chord none"));
    assert_eq!(value(&app, "Shortcut"), "None", "shown as the view set it");
}

#[test]
fn the_tree_select_chooses_a_leaf_and_shows_the_one_the_view_sets() {
    let mut steps = Vec::new();
    then_click(&mut steps, "Food");
    then_click(&mut steps, "Fruit");
    then_click(&mut steps, "Pear");
    let app = run(&steps);
    assert!(shows(&app, "food 3"));
    assert_eq!(value(&app, "Food"), "Fruit / Pear");
    then_click(&mut steps, "Leek");
    let app = run(&steps);
    assert!(shows(&app, "food 5"));
    assert_eq!(value(&app, "Food"), "Veg / Leek");
}

#[test]
fn the_tree_select_keys_open_a_folder_and_step_into_its_rows() {
    let mut steps = Vec::new();
    then_click(&mut steps, "Food");
    // Tab to Fruit, Down to Veg, Right opens it (its rows built then), Down
    // to Leek and Enter chooses it.
    for key in [Key::Tab, Key::Down, Key::Right, Key::Down, Key::Enter] {
        steps.push(key_with(key, RawModifiers::default()));
    }
    let app = run(&steps);
    assert!(shows(&app, "food 5"));
    assert_eq!(value(&app, "Food"), "Veg / Leek");
}

#[test]
fn the_transfer_moves_a_marked_item_across() {
    let app = run(&[]);
    assert!(shows(&app, "team 1 1"), "Grace starts on the right");
    let mut steps = Vec::new();
    then_click(&mut steps, "Ada");
    then_click(&mut steps, "Move to the right");
    assert!(shows(&run(&steps), "team 2 0"));
}

#[test]
fn the_inspector_reports_an_edit_and_writes_the_properties_back() {
    let app = run(&[]);
    assert!(shows(&app, "edited none unwrapped"));
    assert!(shows(&app, "Text"), "the group's heading");
    let mut steps = Vec::new();
    then_click(&mut steps, "Wrap");
    assert!(shows(&run(&steps), "edited wrap wrapped"));
}

#[test]
fn the_waveform_seeks_and_shows_what_the_view_plays() {
    let app = run(&[]);
    let r = app.store().world(node(&app, "Message"));
    let at = (r.x + r.w * 0.75, r.y + r.h * 0.5);
    let app = run(&[click(at)]);
    assert!(shows(&app, "played three quarters"));
    let mut steps = Vec::new();
    then_click(&mut steps, "Half");
    let app = run(&steps);
    assert!(shows(&app, "played half"));
    let state = app.store().semantic_state(node(&app, "Message"));
    let now = state.and_then(|s| s.value).unwrap_or(-1.0);
    assert!((now - 0.5).abs() < 1e-6, "{now}");
}

#[test]
fn the_voice_wave_follows_its_level_without_a_rebuild() {
    let app = run(&[]);
    let before = node(&app, "Listening");
    let mut steps = Vec::new();
    then_click(&mut steps, "Louder");
    let app = run(&steps);
    assert_eq!(node(&app, "Listening"), before, "the same node");
}
