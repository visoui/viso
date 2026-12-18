//! Panes: a dock.

use viso::ui::{Axis, BuildCx, ColorToken, NodeId, Role, Semantics};
use viso::widgets::{DockNode, DockTree, PanelKey, dock};

use crate::kit::{Sample, boxed, centered, strong, text};

/// A pane of `fill` holding its name over a line about it.
fn pane(cx: &mut BuildCx<'_>, name: &str, about: &str, fill: ColorToken) {
    let area = cx.flex(centered(boxed(fill, 0.0, None)), |cx| {
        strong(cx, name, 15.0);
        text(cx, about, 12.0, ColorToken::Muted);
    });
    cx.semantics(area, Semantics::role(Role::Region).with_label(name));
}

/// An editor's dock: the files beside two files open in tabs over the
/// console and problems, tabbed too, the outline at the end.
#[derive(Default)]
pub struct DockSample;

impl Sample for DockSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId) {
        let [files, main, lib, console, problems, outline] = [0, 1, 2, 3, 4, 5].map(PanelKey);
        let tree = DockTree::new(DockNode::split(
            Axis::Row,
            0.22,
            DockNode::panel(files),
            DockNode::split(
                Axis::Row,
                0.75,
                DockNode::split(
                    Axis::Column,
                    0.68,
                    DockNode::tabs(vec![main, lib]),
                    DockNode::tabs(vec![console, problems]),
                ),
                DockNode::panel(outline),
            ),
        ));
        dock(tree)
            .titled_panel(files, "Files", |cx| {
                pane(cx, "Files", "src, assets", ColorToken::Surface)
            })
            .titled_panel(main, "main.rs", |cx| {
                pane(
                    cx,
                    "main.rs",
                    "fn main() — drag a seam",
                    ColorToken::Background,
                )
            })
            .titled_panel(lib, "lib.rs", |cx| {
                pane(cx, "lib.rs", "pub mod widgets;", ColorToken::Background)
            })
            .titled_panel(console, "Console", |cx| {
                pane(cx, "Console", "cargo run", ColorToken::Surface)
            })
            .titled_panel(problems, "Problems", |cx| {
                pane(cx, "Problems", "No problems", ColorToken::Surface)
            })
            .titled_panel(outline, "Outline", |cx| {
                pane(cx, "Outline", "fn main", ColorToken::Surface)
            })
            .build(cx);
    }
}
