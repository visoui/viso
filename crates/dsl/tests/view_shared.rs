//! `@shared` states: two views mounted over one window's stores hold one
//! value per key. The second view to mount takes the value the first gave
//! the key, a write in either reaches the other (a value its cell holds at
//! once, a list or text when the other view next runs), a view mounted
//! again takes up the key's value, and a key held at another type is not
//! shared. `E3714` for a misplaced attribute, a missing key, a key shared
//! twice by a component or at two types, and a sharing component mounted
//! inside another's view.

use std::cell::RefCell;
use std::rc::Rc;

use viso_dsl::aot::build_view_package_for;
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_dsl::schema::Natives;
use viso_ui::virtual_list::VirtualLists;
use viso_ui::{
    BindingTable, ComputedStore, EffectStore, NodeId, NodeStore, PointerButtons, PointerEvent,
    PointerPhase, PointerRouter, Rect, SemanticProjector, StateStore, settle_states,
};
use viso_view::{Value, ViewHost, ViewLoad, load_view_with};

/// Writes the note and the count; `seen` keeps what the note was when read.
const WRITER: &str = r#"
export component Writer {
    @shared("note")
    state note = "a";
    @shared("count")
    state count = 0;
    state seen = "";
    view {
        Column {
            width: 100dp;
            height: 100dp;
            Text { width: 20dp; height: 20dp; on click { note = note + "b"; count += 1; } }
            Text { width: 20dp; height: 20dp; on click { seen = note; } }
        }
    }
}
"#;

/// Reads the note into `seen` on a click, and shares the count.
const READER: &str = r#"
export component Reader {
    @shared("note")
    state note = "z";
    @shared("count")
    state count = 0;
    state seen = "";
    view {
        Column {
            width: 100dp;
            height: 100dp;
            Text { width: 20dp; height: 20dp; on click { note = "r"; } }
            Text { width: 20dp; height: 20dp; on click { seen = note; } }
        }
    }
}
"#;

fn origin() -> Origin {
    Origin {
        package: "app".into(),
        module: vec!["page".into()],
        language: None,
        ..Default::default()
    }
}

/// The stores of a window and the views mounted over them.
#[derive(Default)]
struct Window {
    store: NodeStore,
    states: StateStore,
    bindings: BindingTable,
    computeds: ComputedStore,
    effects: EffectStore,
    lists: VirtualLists,
    projectors: SemanticProjector,
    views: Vec<(NodeId, Rc<RefCell<ViewHost>>)>,
}

impl Window {
    /// Mounts `source` from its release package; its index among the views.
    fn mount(&mut self, source: &str) -> usize {
        let blob =
            build_view_package_for(source, &origin(), TargetProfile::default()).expect("packages");
        let view = load_view_with(
            &blob,
            &mut self.store,
            &mut self.states,
            &mut self.bindings,
            &mut self.lists,
            ViewLoad::default(),
        )
        .expect("loads");
        self.views
            .push((view.root.expect("a root"), view.host.expect("a host")));
        self.settle();
        self.views.len() - 1
    }

    fn settle(&mut self) {
        let surface = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        for (root, _) in &self.views {
            self.store.layout(*root, surface, &mut Vec::new());
        }
        settle_states(
            &mut self.store,
            &mut self.states,
            &mut self.bindings,
            &mut self.computeds,
            &mut self.projectors,
            &mut self.effects,
            &mut self.lists,
            &mut Vec::new(),
        )
        .expect("settles");
    }

    /// Clicks the `nth` text of view `view`.
    fn click(&mut self, view: usize, nth: usize) {
        let root = self.views[view].0;
        let mut chain = Vec::new();
        for phase in [PointerPhase::Down, PointerPhase::Up] {
            let event = PointerEvent {
                x: 5.0,
                y: 5.0 + 20.0 * nth as f32,
                phase,
                buttons: PointerButtons::PRIMARY,
                modifiers: Default::default(),
            };
            PointerRouter::route(
                &mut self.store,
                &mut self.states,
                &self.bindings,
                root,
                event,
                &mut chain,
            );
        }
        self.settle();
    }

    /// The value of state `name` of view `view`, read through its cell.
    fn state(&self, view: usize, name: &str) -> Value {
        let host = self.views[view].1.borrow();
        let slot = host.state_slot(name).expect("a state");
        host.current(slot, &self.states).expect("a value")
    }

    /// What view `view` reads the note as, once it runs.
    fn seen(&mut self, view: usize) -> Value {
        self.click(view, 1);
        self.state(view, "seen")
    }
}

#[test]
fn the_second_view_takes_the_value_the_first_gave_the_key() {
    let mut window = Window::default();
    let writer = window.mount(WRITER);
    let reader = window.mount(READER);
    assert_eq!(window.seen(reader), Value::str("a"), "not its own `z`");
    assert_eq!(window.state(writer, "note"), Value::str("a"));
}

#[test]
fn a_write_in_one_view_reaches_the_other() {
    let mut window = Window::default();
    let writer = window.mount(WRITER);
    let reader = window.mount(READER);
    window.click(writer, 0);
    assert_eq!(
        window.state(reader, "count"),
        Value::Int(1),
        "the cell holds the count"
    );
    assert_eq!(window.seen(reader), Value::str("ab"));
    window.click(reader, 0);
    assert_eq!(window.seen(writer), Value::str("r"), "and back");
    window.click(writer, 0);
    assert_eq!(window.state(reader, "count"), Value::Int(2));
    assert_eq!(window.seen(reader), Value::str("rb"));
}

#[test]
fn a_view_mounted_later_takes_up_the_key_s_value() {
    let mut window = Window::default();
    let writer = window.mount(WRITER);
    window.click(writer, 0);
    window.click(writer, 0);
    let reader = window.mount(READER);
    assert_eq!(window.state(reader, "count"), Value::Int(2));
    assert_eq!(window.seen(reader), Value::str("abb"));
}

#[test]
fn a_key_held_at_another_type_is_not_shared() {
    let other = r#"
export component Other {
    @shared("note")
    state note = 0;
    view {
        Column {
            width: 100dp;
            height: 100dp;
            Text { width: 20dp; height: 20dp; on click { note += 1; } }
        }
    }
}
"#;
    let mut window = Window::default();
    let writer = window.mount(WRITER);
    let other = window.mount(other);
    assert_eq!(window.state(other, "note"), Value::Int(0), "its own value");
    window.click(other, 0);
    window.click(writer, 0);
    assert_eq!(window.state(other, "note"), Value::Int(1));
    assert_eq!(window.seen(writer), Value::str("ab"));
}

#[test]
fn each_window_holds_its_own_value_of_a_key() {
    let (mut first, mut second) = (Window::default(), Window::default());
    let writer = first.mount(WRITER);
    let reader = second.mount(READER);
    first.click(writer, 0);
    assert_eq!(first.state(writer, "count"), Value::Int(1));
    assert_eq!(
        second.state(reader, "count"),
        Value::Int(0),
        "another window's key"
    );
    assert_eq!(
        second.seen(reader),
        Value::str("z"),
        "it gave its own window's key its value"
    );
    let later = second.mount(WRITER);
    assert_eq!(
        second.seen(later),
        Value::str("z"),
        "a view mounted later takes up its own window's value"
    );
    assert_eq!(first.seen(writer), Value::str("ab"));
}

fn errors(source: &str) -> Vec<(&'static str, String)> {
    let compiled = compile_file_for(
        source,
        &origin(),
        Natives::standard(),
        TargetProfile::default(),
    );
    compiled
        .errors()
        .map(|d| (d.code, d.message.clone()))
        .collect()
}

#[test]
fn misused_shared_states_are_e3714() {
    assert!(errors(WRITER).is_empty(), "{:?}", errors(WRITER));
    let cases = [
        (
            r#"export component A {
    @shared("n")
    action go() { }
    view { Text("x") }
}"#,
            "marks a `state`",
        ),
        (
            r#"export component A {
    @shared
    state n = 0;
    view { Text("x") }
}"#,
            "names the key",
        ),
        (
            r#"export component A {
    @shared("n")
    state a = 0;
    @shared("n")
    state b = 0;
    view { Text("x") }
}"#,
            "this is its second",
        ),
        (
            r#"component A {
    @shared("n")
    state a = 0;
    view { Text("x") }
}

export component B {
    @shared("n")
    state b = "";
    view { Text(b) }
}"#,
            "at one type",
        ),
        (
            r#"component Inner {
    @shared("n")
    state n = 0;
    view { Text("x") }
}

export component Outer {
    view { Column { Inner {} } }
}"#,
            "mounts only as a view's own component",
        ),
    ];
    for (source, says) in cases {
        let found = errors(source);
        assert!(
            found
                .iter()
                .any(|(code, m)| *code == "E3714" && m.contains(says)),
            "`{says}` in {found:#?}"
        );
        assert!(found.iter().all(|(code, _)| *code == "E3714"), "{found:#?}");
    }
}
