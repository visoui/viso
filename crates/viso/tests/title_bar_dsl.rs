//! A self-drawn title bar's pieces in a view: `SystemButtonsRoom` takes the
//! room the window's buttons take, and `WindowDragArea` is a band the
//! platform drags the window by.

use viso::render::Rect;
use viso::ui::{
    BindingTable, BuildCx, ChromeContext, NodeId, NodeStore, SemanticProjector, StateStore,
    TextEdits, VirtualLists, WindowChrome,
};

viso::component! {
    Bar {
        view {
            Column {
                width: fill;
                height: fill;
                Row {
                    width: fill;
                    height: 40dp;
                    SystemButtonsRoom { height: fill; }
                    WindowDragArea {}
                    Text("Title") { width: 60dp; }
                }
                Row {
                    width: fill;
                    SystemButtonsRoom {}
                }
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

fn built(chrome: ChromeContext) -> (NodeStore, NodeId, Vec<NodeId>) {
    let mut store = NodeStore::new();
    store.set_window_chrome(chrome);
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
        Bar::build(&mut cx).1.id()
    };
    store.layout(root, SURFACE, &mut Vec::new());
    let rows: Vec<NodeId> = store.arena().children(root).collect();
    let mut nodes: Vec<NodeId> = store.arena().children(rows[0]).collect();
    nodes.extend(store.arena().children(rows[1]));
    (store, root, nodes)
}

#[test]
fn the_room_is_the_buttons_and_the_band_drags_the_rest() {
    let (store, _, nodes) = built(ChromeContext {
        chrome: WindowChrome::SelfDrawn,
        buttons_width: Some(68.0),
        buttons_height: Some(32.0),
    });
    let [room, band, title, fitted] = nodes[..] else {
        panic!("a room, a band, a title and a second room");
    };
    let (room, band, title, fitted) = (
        store.bounds(room),
        store.bounds(band),
        store.bounds(title),
        store.bounds(fitted),
    );
    assert_eq!((room.w, room.h), (68.0, 40.0), "sized to fill the row");
    assert_eq!(band.x, 68.0);
    assert_eq!(band.w, 400.0 - 68.0 - title.w);
    assert_eq!(band.h, 40.0);
    assert_eq!(
        (fitted.w, fitted.h),
        (68.0, 32.0),
        "unsized, as tall as the bar that centres the buttons"
    );
    assert_eq!(store.draggable_regions(), &[nodes[1]]);
}

#[test]
fn where_the_window_draws_no_buttons_the_room_takes_none() {
    let (store, _, nodes) = built(ChromeContext {
        chrome: WindowChrome::Native,
        buttons_width: None,
        buttons_height: None,
    });
    let room = store.bounds(nodes[0]);
    assert_eq!(room.w, 0.0);
    assert_eq!(store.bounds(nodes[1]).x, 0.0);
}

#[test]
fn the_room_follows_the_buttons_after_the_build_and_takes_none_full_screen() {
    let (mut store, root, nodes) = built(ChromeContext::default());
    store.set_window_chrome(ChromeContext {
        chrome: WindowChrome::SelfDrawn,
        buttons_width: Some(68.0),
        buttons_height: Some(32.0),
    });
    store.layout(root, SURFACE, &mut Vec::new());
    let fitted = store.bounds(nodes[3]);
    assert_eq!((fitted.w, fitted.h), (68.0, 32.0));
    assert_eq!(store.bounds(nodes[1]).x, 68.0);

    store.window_fullscreen_changed(true);
    store.layout(root, SURFACE, &mut Vec::new());
    let fitted = store.bounds(nodes[3]);
    assert_eq!((fitted.w, fitted.h), (0.0, 0.0));
    assert_eq!(store.bounds(nodes[1]).x, 0.0);
}
