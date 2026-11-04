//! `GameViewport`, the package's Rust widget: its box shows the World of the
//! game its view's root runs, through the stage's camera or the rig its
//! `camera` names. A press on it takes the keyboard focus, so the keys no UI
//! node takes reach the game.

use viso_behavior::native::NativeValue;
use viso_game::kit::CameraRig;
use viso_ui::{
    BoxStyle, BuildCx, DispatchPhase, LeafStyle, Length, NodeId, PointerPhase, Role, Semantics,
    Sizing, StructureCx,
};
use viso_view::{RustWidget, Value, WidgetEvents};

/// Its `camera`, the place of its one own property.
const CAMERA: usize = 0;

/// A viewport's box, once built.
#[derive(Debug, Default)]
pub(crate) struct Viewport {
    node: Option<NodeId>,
}

impl RustWidget for Viewport {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, _events: &WidgetEvents) {
        cx.structure(|cx| {
            crate::scene::game_viewport(cx.store, node, None);
            cx.store.set_semantics(node, Semantics::role(Role::Image));
        });
        // The press lands on a bare surface over the scene, whose handler is
        // the widget's own; the box's are its view's.
        let surface = cx.leaf(LeafStyle {
            size: Sizing {
                width: Length::Fill { weight: 1.0 },
                height: Length::Fill { weight: 1.0 },
            },
            style: BoxStyle::default(),
        });
        cx.on_pointer(surface, move |ev| {
            if ev.phase() == DispatchPhase::Target
                && ev.pointer().is_some_and(|p| p.phase == PointerPhase::Down)
            {
                ev.request_focus(node);
            }
        });
        self.node = Some(node);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if let (CAMERA, Some(node)) = (property, self.node) {
            crate::scene::game_viewport(cx.store, node, CameraRig::from_value(value));
        }
    }
}
