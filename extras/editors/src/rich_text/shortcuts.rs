//! Markdown typed into a rich text editor turning into what it stands for,
//! as it is typed.
//!
//! At a paragraph's start, `# ` to `###### ` make it a heading, `- `, `* `
//! and `+ ` a bulleted item, `1. ` a numbered one counting from the number,
//! `[ ] ` and `[x] ` a task (a bulleted item too), `> ` a quote, and
//! three backticks a code block; Enter after three backticks and a language
//! makes a code block in that language, and after `---` a rule. Within the
//! text, closing `**x**` or `__x__` makes it bold, `*x*` or `_x_` italic,
//! `~~x~~` struck through and `` `x` `` code. Each turn is an undo step of
//! its own, so undo brings back what was typed.

use super::edit::{RichText, StepKind};
use super::model::{BlockKind, DocPos, DocSelection, Mark, MarkKind};

/// After `c` was typed at the caret.
pub(crate) fn typed(rt: &mut RichText, c: char) {
    let at = rt.selection().head;
    let block = &rt.document().blocks[at.block];
    if !block.kind.takes_marks() {
        return;
    }
    match c {
        ' ' => prefix(rt, at),
        '`' if block.kind == BlockKind::Paragraph && block.text == "```" => {
            turn_block(
                rt,
                at,
                BlockKind::Code {
                    language: String::new(),
                },
            );
        }
        '*' | '_' | '~' | '`' => inline(rt, at, c),
        _ => {}
    }
}

/// Enter at the caret; whether it turned the block.
pub(crate) fn entered(rt: &mut RichText) -> bool {
    let at = rt.selection().head;
    let block = &rt.document().blocks[at.block];
    if block.kind != BlockKind::Paragraph || at.offset != block.text.len() {
        return false;
    }
    let text = block.text.as_str();
    if let Some(language) = text.strip_prefix("```")
        && language
            .chars()
            .all(|c| c.is_alphanumeric() || "+-_.#".contains(c))
    {
        let language = language.to_owned();
        turn_block(rt, at, BlockKind::Code { language });
        return true;
    }
    if matches!(text, "---" | "***" | "___") {
        rt.change(StepKind::Other, at.block..at.block + 1, |blocks, base| {
            blocks[0].set_kind(BlockKind::Rule);
            blocks.push(super::model::Block::paragraph(""));
            DocSelection::caret(DocPos::new(base + 1, 0))
        });
        return true;
    }
    false
}

/// Makes the block at `at` a `kind`, its text before the caret gone.
fn turn_block(rt: &mut RichText, at: DocPos, kind: BlockKind) {
    rt.change(StepKind::Other, at.block..at.block + 1, |blocks, base| {
        blocks[0].delete(0..at.offset);
        blocks[0].set_kind(kind);
        DocSelection::caret(DocPos::new(base, 0))
    });
}

/// A space typed after a block's Markdown prefix.
fn prefix(rt: &mut RichText, at: DocPos) {
    let block = &rt.document().blocks[at.block];
    let Some(before) = block.text[..at.offset].strip_suffix(' ') else {
        return;
    };
    let task = match before {
        "[]" | "[ ]" => Some(false),
        "[x]" | "[X]" => Some(true),
        _ => None,
    };
    let kind = match (&block.kind, task) {
        (BlockKind::Bullet { depth }, Some(checked)) => BlockKind::Task {
            depth: *depth,
            checked,
        },
        (BlockKind::Paragraph, Some(checked)) => BlockKind::Task { depth: 0, checked },
        (BlockKind::Paragraph, None) => match before {
            "-" | "*" | "+" => BlockKind::Bullet { depth: 0 },
            ">" => BlockKind::Quote,
            h if (1..=6).contains(&h.len()) && h.bytes().all(|b| b == b'#') => {
                BlockKind::Heading(h.len() as u8)
            }
            n => {
                let Some(digits) = n.strip_suffix('.').or_else(|| n.strip_suffix(')')) else {
                    return;
                };
                if digits.is_empty()
                    || digits.len() > 9
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return;
                }
                BlockKind::Ordered {
                    depth: 0,
                    start: digits.parse().unwrap_or(1),
                }
            }
        },
        _ => return,
    };
    turn_block(rt, at, kind);
}

/// A delimiter typed that may close an inline mark.
fn inline(rt: &mut RichText, at: DocPos, c: char) {
    let block = &rt.document().blocks[at.block];
    let text = &block.text[..at.offset];
    let b = c as u8;
    let bytes = text.as_bytes();
    let n = bytes.len();
    let double = n >= 2 && bytes[n - 2] == b;
    let (delim, mark) = match c {
        '*' | '_' if double => (2, Mark::Bold),
        '~' if double => (2, Mark::Strike),
        '*' | '_' => (1, Mark::Italic),
        '`' => (1, Mark::Code),
        _ => return,
    };
    let close = n - delim;
    // Not a single delimiter that is half of a double one.
    if delim == 1 && c != '`' && close > 0 && bytes[close - 1] == b {
        return;
    }
    let Some(open) = find_open(bytes, close, b, delim) else {
        return;
    };
    let content = open + delim..close;
    let inner = &text[content.clone()];
    if inner.is_empty()
        || (c != '`'
            && (inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace)))
    {
        return;
    }
    // An underscore opens only at a word's start.
    if c == '_' && open > 0 && text[..open].ends_with(char::is_alphanumeric) {
        return;
    }
    // Nothing turns inside code.
    if c != '`' && (open..n).any(|i| block.marks_over(i).any(|m| m.kind() == MarkKind::Code)) {
        return;
    }
    let len = content.len();
    let kind = mark.kind();
    let mut after = rt.typing_marks();
    after.retain(|m| m.kind() != kind);
    rt.change(StepKind::Other, at.block..at.block + 1, |blocks, base| {
        let block = &mut blocks[0];
        block.delete(close..n);
        block.delete(open..open + delim);
        block.add_mark(open..open + len, mark);
        DocSelection::caret(DocPos::new(base, open + len))
    });
    rt.store_marks(after);
}

/// Where the delimiter of `delim` bytes `b` opening the one ending at
/// `close` starts: the nearest before it, not part of a longer run.
fn find_open(bytes: &[u8], close: usize, b: u8, delim: usize) -> Option<usize> {
    let mut p = close.checked_sub(delim + 1)?;
    loop {
        let run = (p..p + delim).all(|i| bytes[i] == b);
        let alone = (p == 0 || bytes[p - 1] != b) && bytes.get(p + delim) != Some(&b);
        if run && alone {
            return Some(p);
        }
        if run && delim == 1 && b == b'`' {
            return Some(p);
        }
        p = p.checked_sub(1)?;
    }
}
