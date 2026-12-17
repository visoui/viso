//! [`Labelled`]: a caption beside the field it names, its access key taking
//! the focus to the field.
//!
//! The caption is one text leaf before the field (above it with
//! [`Labelled::above`]). An `&` in it marks its access key: `labelled("&Name:",
//! text_input(..))` shows "Name:", its N underlined while Alt is held, and
//! Alt+N focuses the field (off Apple systems). The caption is the field's
//! accessible name.

use viso_ui::{
    Access, Align, Axis, BoxStyle, BuildCx, Component, FlexStyle, Inset, Justify, Length, Rgba,
    Sizing,
};

use crate::controls::mnemonic::{Mnemonic, MnemonicLabel};

/// A caption naming the field beside it. See the [module docs](self).
pub struct Labelled<F> {
    caption: String,
    field: F,
    above: bool,
    color: Option<Rgba>,
    gap: f32,
}

/// A [`Labelled`] of `caption` before `field`; an `&` in the caption marks
/// its access key.
pub fn labelled<F: Component>(caption: impl Into<String>, field: F) -> Labelled<F> {
    Labelled {
        caption: caption.into(),
        field,
        above: false,
        color: None,
        gap: 8.0,
    }
}

impl<F: Component> Labelled<F> {
    /// Put the caption above the field instead of before it.
    pub fn above(mut self) -> Self {
        self.above = true;
        self.gap = 4.0;
        self
    }

    /// Set the caption's color.
    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }

    /// Set the space between the caption and the field.
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    /// The field it names.
    pub(crate) fn field(&self) -> &F {
        &self.field
    }
}

impl<F: Component> Component for Labelled<F> {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let caption = Mnemonic::of(&self.caption);
        let mut text = None;
        let row = cx.flex(
            FlexStyle {
                axis: if self.above { Axis::Column } else { Axis::Row },
                gap: self.gap,
                padding: Inset::all(0.0),
                align: if self.above {
                    Align::Start
                } else {
                    Align::Center
                },
                justify: Justify::Start,
                size: Sizing {
                    width: Length::Fit,
                    height: Length::Fit,
                },
                style: BoxStyle::NONE,
            },
            |cx| {
                let mut label = caption.label();
                if let Some(color) = self.color {
                    label = label.color(color);
                }
                text = Some(label.build_node(cx));
                self.field.build(cx);
            },
        );
        let (Some(text), Some(target)) = (text, cx.focusable_within(row)) else {
            return;
        };
        cx.accessible_name(target, &caption.text);
        cx.labelled_by(target, text);
        let Some(key) = caption.char() else { return };
        cx.access_key(text, key);
        let target = target.id();
        cx.on_key(text, move |ev| {
            if ev.access() == Some(Access::Key) {
                ev.stop_propagation();
                ev.request_focus(target);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::text_input;
    use viso_ui::{
        BindingTable, NodeStore, SemanticProjector, StateStore, TextEdits, VirtualLists,
    };

    #[test]
    fn a_caption_labels_the_field_it_names() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let row = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            labelled("&Name:", text_input("Field")).build(&mut cx);
            cx.root().expect("a row")
        };
        let caption = store.arena().children(row).next().expect("a caption");
        let mut stack = vec![row];
        let mut field = None;
        while let Some(id) = stack.pop() {
            if store.focusable(id) {
                field = Some(id);
            }
            stack.extend(store.arena().children(id));
        }
        let field = field.expect("a focusable field");
        assert_eq!(store.labelled_by(field), Some(caption));
        let shown = store.semantics_row(field, false);
        assert_eq!(shown.labelled_by, Some(caption));
        assert_eq!(shown.label.as_deref(), Some("Name:"));
        assert_eq!(store.labelled_by(caption), None);
    }
}
