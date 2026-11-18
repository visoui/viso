//! A view's `LevelMeter`, `NeedleMeter` and `QrCode` under `component!`: each
//! shows and reports its value, and a value the view writes reaches the same
//! node without a rebuild.

use viso::render::Rect;
use viso::ui::meter::MeterKind;
use viso::ui::{
    BindingTable, BuildCx, EffectStore, NodeId, NodeStore, PointerButtons, PointerEvent,
    PointerPhase, PointerRouter, Role, SemanticProjector, StateStore, TextEdits, VirtualLists,
    run_structure_hooks,
};

viso::component! {
    Meters {
        state level: F32 = 0.5;
        state link = "one";
        view {
            Column {
                width: 300dp;
                height: 300dp;
                Text {
                    width: 100dp;
                    height: 20dp;
                    on click { level = 0.25; link = "two"; }
                }
                LevelMeter { value: level; segments: 12; label: "Input"; }
                NeedleMeter { value: 30.0; min: -10.0; max: 50.0; label: "Heat"; }
                QrCode(link) { width: 80dp; height: 80dp; }
            }
        }
    }
}

const SURFACE: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 400.0,
    h: 300.0,
};

#[test]
fn meters_and_a_qr_code_show_what_the_view_holds() {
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
        Meters::build(&mut cx).1.id()
    };
    store.layout(root, SURFACE, &mut Vec::new());
    let children = |store: &NodeStore| store.arena().children(root).collect::<Vec<NodeId>>();
    let [text, level, needle, qr] = children(&store)[..] else {
        panic!("a text, two meters and a code");
    };

    let meter = store.meter(level).unwrap();
    assert!(matches!(meter.kind, MeterKind::Level { segments: 12, .. }));
    assert_eq!(meter.value, 0.5);
    assert_eq!(store.bounds(level).w, 160.0, "its natural width");
    let said = store.semantics(level).unwrap();
    assert_eq!(said.role, Role::ProgressIndicator);
    assert_eq!(said.label.as_deref(), Some("Input"));

    let dial = store.meter(needle).unwrap();
    assert!(matches!(dial.kind, MeterKind::Needle { .. }));
    assert_eq!(dial.value, 2.0 / 3.0);
    let state = store.semantic_state(needle).unwrap();
    assert_eq!(
        (state.value, state.range),
        (Some(30.0), Some((-10.0, 50.0)))
    );

    let said = store.semantics(qr).unwrap();
    assert_eq!(said.role, Role::Image);
    assert_eq!(said.label.as_deref(), Some("QR code"));
    assert_eq!(said.value.as_deref(), Some("one"));
    let first = store.drawing(qr).unwrap().clone();

    let mut chain = Vec::new();
    for phase in [PointerPhase::Down, PointerPhase::Up] {
        let event = PointerEvent {
            x: 10.0,
            y: 10.0,
            phase,
            buttons: PointerButtons::PRIMARY,
            modifiers: Default::default(),
        };
        PointerRouter::route(&mut store, &mut states, &bindings, root, event, &mut chain);
    }
    let mut changed = Vec::new();
    states.take_pending(&mut changed);
    store.flush_state_transactions(&changed, &bindings);
    run_structure_hooks(
        &mut store,
        &mut states,
        &mut bindings,
        &mut EffectStore::new(),
        &mut lists,
        &changed,
    );

    assert_eq!(
        children(&store),
        [text, level, needle, qr],
        "the same nodes"
    );
    assert_eq!(store.meter(level).unwrap().value, 0.25);
    assert_eq!(store.semantic_state(level).unwrap().value, Some(0.25));
    assert_eq!(store.semantics(qr).unwrap().value.as_deref(), Some("two"));
    assert_ne!(store.drawing(qr), Some(&first), "encoded again");
}
