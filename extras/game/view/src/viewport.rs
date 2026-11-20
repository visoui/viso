//! `GameViewport`, the package's Rust widget: its box shows the World of the
//! game its view's root runs, through the stage's camera or the rig its
//! `camera` names, and through the passes its `light_pass` and
//! `display_pass` give the parameters of: a shader taking the picture in
//! `texture picture` (and what it drew last in `texture history`), as light
//! before the bloom or as shown last. A press on it takes the keyboard focus, so the keys no UI
//! node takes reach the game; while the game is paused in a dev run, presses and drags
//! on it go to its editor, and so do Tab (the next tool) and `[` and `]`
//! (the palette's prefab).

use std::sync::Arc;
use viso_behavior::native::NativeValue;
use viso_game::kit::CameraRig;
use viso_ui::{
    BoxStyle, BuildCx, DispatchPhase, Key, LeafStyle, Length, NodeId, PointerPhase, Role,
    Semantics, Sizing, StructureCx,
};

use viso_ui::scene3d::{PassStage, ScenePass};
use viso_ui::shader::BrushProgram;
use viso_view::{RustWidget, Value, WidgetEvents};

use crate::editor::{Command, EditorPointer, Inbox, Press};
use viso_game::editor::GizmoMode;

/// The places of its own properties.
const CAMERA: usize = 0;
const LIGHT_PASS: usize = 1;
const DISPLAY_PASS: usize = 2;

/// The most labels a viewport shows at once: the text nodes it lends its
/// scene for them.
pub(crate) const LABELS: usize = 32;

/// A viewport's box, once built.
#[derive(Debug, Default)]
pub(crate) struct Viewport {
    node: Option<NodeId>,
}

impl RustWidget for Viewport {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, _events: &WidgetEvents) {
        let inbox = Inbox::default();
        let attached = inbox.clone();
        let keys = inbox.clone();
        cx.structure(|cx| {
            crate::scene::game_viewport(cx.store, node, None);
            crate::scene::attach_inbox(cx.store, node, attached);
            cx.store.set_semantics(node, Semantics::role(Role::Image));
            cx.store.set_key_handler(
                node,
                Box::new(move |ev| {
                    let Some(key) = ev.key() else { return };
                    if !key.pressed || ev.phase() == DispatchPhase::Capture {
                        return;
                    }
                    let shortcut = key.modifiers.control || key.modifiers.logo;
                    let command = match key.shortcut_key() {
                        Key::Z if shortcut => Command::Undo,
                        Key::Tab => Command::NextTool,
                        Key::BracketLeft => Command::Palette(-1),
                        Key::BracketRight => Command::Palette(1),
                        _ => return,
                    };
                    let mut inbox = keys.borrow_mut();
                    if inbox.editing {
                        inbox.command(command);
                        ev.stop_propagation();
                    }
                }),
            );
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
        // The text nodes its labels are drawn with, over the scene, hidden
        // until a label takes one; a press goes through them.
        let labels: Vec<_> = (0..LABELS)
            .map(|_| cx.leaf(LeafStyle::default()).id())
            .collect();
        cx.structure(|cx| {
            for &label in &labels {
                cx.store.set_hidden(label, true);
                cx.store.set_hittable(label, false);
            }
            if let Some(slot) = cx.store.set_scene(node) {
                cx.store.scenes_mut().set_label_nodes(slot, &labels);
            }
        });
        cx.on_pointer(surface, move |ev| {
            if ev.phase() != DispatchPhase::Target {
                return;
            }
            let (Some(p), Some(rect)) = (ev.pointer().copied(), ev.rect()) else {
                return;
            };
            let press = match p.phase {
                PointerPhase::Down => {
                    ev.request_focus(node);
                    ev.capture_pointer(surface.id());
                    Press::Down
                }
                PointerPhase::Move if !p.buttons.is_empty() => Press::Move,
                PointerPhase::Up => {
                    ev.release_pointer();
                    Press::Up
                }
                _ => return,
            };
            if rect.w <= 0.0 || rect.h <= 0.0 {
                return;
            }
            let at = ev.local(p.x, p.y);
            let m = p.modifiers;
            inbox.borrow_mut().push(EditorPointer {
                press,
                ndc: [at.x / rect.w * 2.0 - 1.0, 1.0 - at.y / rect.h * 2.0],
                aspect: rect.w / rect.h,
                mode: if m.alt {
                    GizmoMode::Turn
                } else if m.control {
                    GizmoMode::Scale
                } else {
                    GizmoMode::Move
                },
                snap: !m.shift,
            });
        });
        self.node = Some(node);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if let (CAMERA, Some(node)) = (property, self.node) {
            crate::scene::game_viewport(cx.store, node, CameraRig::from_value(value));
        }
    }

    /// A shader that takes no picture, or parameters it cannot read, draws
    /// no pass; one with images of its own draws once they are resident.
    fn set_shader(
        &mut self,
        cx: &mut StructureCx<'_>,
        property: usize,
        program: &Arc<BrushProgram>,
        value: &Value,
    ) {
        let stage = match property {
            LIGHT_PASS => PassStage::Light,
            DISPLAY_PASS => PassStage::Display,
            _ => return,
        };
        let Some(node) = self.node else { return };
        let (pass, images) = viso_view::shader_params(&program.layout, value)
            .and_then(|(params, images)| {
                let pass = ScenePass::new(Arc::clone(program), &params, stage).ok()?;
                Some((Some(pass), images))
            })
            .unwrap_or_default();
        crate::scene::set_viewport_pass(cx.store, node, stage, pass, &images);
    }
}
