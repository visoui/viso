//! A `component!` calling `viso::color` links it like any standard library:
//! the view compiled ahead of time names it under the facade.

use viso::ui::{BindingTable, BuildCx, SemanticProjector, StateStore, TextEdits, VirtualLists};

viso::component! {
    import viso::color;

    Bright {
        state lit = false;
        view {
            Column {
                width: 40dp;
                height: 40dp;
                background: if lit { color::linear(2.0, 2.0, 2.0) } else { color::p3(1.0, 0.0, 0.0) };
                on click { lit = !lit; }
            }
        }
    }
}

#[test]
fn a_view_calling_the_color_library_links_it_ahead_of_time() {
    let mut store = viso::ui::NodeStore::new();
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
        Bright::build(&mut cx).1.id()
    };
    assert!(store.arena().is_live(root));
}
