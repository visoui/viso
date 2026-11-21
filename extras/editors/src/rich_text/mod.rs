//! A rich text editor: a document of blocks — paragraphs, headings, list
//! items, quotes, code blocks, rules — whose text carries marks, edited in
//! place, with a WYSIWYG Markdown mode.
//!
//! The document ([`Document`]) is a sequence of [`Block`]s, each owning its
//! text and the [`MarkSpan`]s over it; [`RichText`] edits one: its
//! selection, the edits a user makes, undo and redo, the clipboard as plain
//! text and as Markdown, and, with shortcuts on, Markdown typed into it
//! turning into what it stands for. Both are plain data and work without a
//! view.
//!
//! [`rich_text_editor`] builds the widget over one; [`markdown_editor`] one
//! read from and written back to Markdown, its shortcuts on. Each block is
//! one wrapping text node drawing its marks as styled spans — no node per
//! character — beside a marker for a list item (a bullet, a number, a check
//! box). The editor keeps the lines each block's text is drawn with and
//! draws the caret, the selection and an input method's composition over
//! them. An edit re-declares only the blocks it changed, so only those are
//! shaped and laid out again.
//!
//! The keyboard edits as a text field does — arrows, Shift to select, Alt
//! (Control off Apple systems) by word, Home and End, the platform's
//! shortcuts for bold, italic, underline, undo, redo, copy, cut, paste and
//! select all — with Enter breaking a block, Tab and Shift+Tab nesting a
//! list item, and Shift with the primary modifier and V pasting as plain
//! text. A press places the caret, a drag selects, a double press selects a
//! word and a triple one a block; a press on a task's check box checks it.
//! Text typed or composed arrives through the input method.
//!
//! Semantics: a text field named by its label whose value is the
//! document's text, a line for each block, and whose description says what
//! is selected.
//!
//! Invalidation: an edit re-declares the text of the blocks it replaced
//! (`MEASURE`, `LAYOUT`, `PAINT` of those) and adds or frees the nodes of
//! blocks it added or removed; the caret and the selection move leaves
//! inside the blocks they mark.

mod edit;
mod model;
mod shortcuts;
mod view;

pub use edit::{Motion, RichText};
pub use model::{
    Block, BlockId, BlockKind, DocPos, DocSelection, Document, Mark, MarkKind, MarkSpan, Splice,
};
pub use view::{
    ClipboardFormat, RichTextEditor, RichTextHandle, RichTextStyle, markdown_editor,
    rich_text_editor,
};
