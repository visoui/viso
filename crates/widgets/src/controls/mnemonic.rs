//! A mnemonic's label: its text, its access key underlined while the cues
//! show.

pub(crate) use viso_ui::mnemonic::Mnemonic;

use crate::{Label, label};

/// A label of a mnemonic's text.
pub(crate) trait MnemonicLabel {
    /// A label of its text, its access key underlined while the cues show.
    fn label(&self) -> Label;
}

impl MnemonicLabel for Mnemonic {
    fn label(&self) -> Label {
        self.spans()
            .into_iter()
            .fold(label(self.text.clone()), |out, span| {
                out.span(span.range, span.style)
            })
    }
}
