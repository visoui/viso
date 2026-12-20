//! The editor's input: keys, text, the clipboard and the pointer, run as
//! edits of its document.

use std::rc::Rc;
use std::time::Duration;

use viso_ui::text_edit::{EditIntent, Motion as FieldMotion, Reach};
use viso_ui::{
    ClipboardKinds, DispatchPhase, EventCx, FieldKey, ImeEvent, Key, KeyEvent, PointerButtons,
    PointerPhase, Rect, ScrollBehavior, ScrollRequest, Vec2, field_key, primary_is_logo,
};

use super::draw::{BlockView, Views, hard_end, line_at, line_of, offset_at, x_at};
use super::{ClipboardFormat, Drag, Parts};
use crate::rich_text::edit::{Motion, RichText};
use crate::rich_text::model::{BlockKind, DocPos, DocSelection, Mark, MarkKind, word_at};

/// How long the caret shows, and then hides, as it blinks.
const BLINK: Duration = Duration::from_millis(530);

/// Starts the caret's next blink, dropping the one in flight.
pub(super) fn arm_blink(parts: &Parts, ev: &mut EventCx<'_>) {
    let Some(nodes) = parts.nodes.get() else {
        return;
    };
    let token = parts.blink_token.get().wrapping_add(1);
    parts.blink_token.set(token);
    ev.wake_after(nodes.root, BLINK, token);
}

/// The editor's key handler: the focus, the caret's blink, text from the
/// input method, pastes and keys.
pub(super) fn on_key(parts: &Rc<Parts>, ev: &mut EventCx<'_>) {
    let own = ev.node().is_some() && ev.focused() == ev.node();
    if ev.focus_change().is_some() {
        if own == parts.focused.get() {
            return;
        }
        parts.focused.set(own);
        parts.blink_on.set(true);
        if own {
            arm_blink(parts, ev);
        } else {
            parts.drag.set(None);
        }
        parts.bump(ev);
        return;
    }
    if let Some(token) = ev.woken() {
        if token == parts.blink_token.get() && parts.focused.get() {
            parts.blink_on.set(!parts.blink_on.get());
            parts.bump(ev);
            arm_blink(parts, ev);
        }
        return;
    }
    if !own {
        return;
    }
    if let Some(ime) = ev.ime().cloned() {
        {
            let mut rt = parts.rt.borrow_mut();
            match ime {
                ImeEvent::Preedit { text, caret, .. } => rt.set_preedit(&text, caret),
                ImeEvent::Commit { text } => {
                    rt.set_preedit("", 0);
                    // Keys that are commands come as keys.
                    if !text.chars().all(char::is_control) {
                        rt.type_text(&text);
                    }
                }
                ImeEvent::Paste { text } => paste(parts, &mut rt, &text),
                // The editor shows the input method no surrounding text, so
                // it names no range of it to edit.
                ImeEvent::Edit(_) => {}
            }
        }
        ev.stop_propagation();
        parts.goal_x.set(None);
        parts.upstream.set(false);
        parts.changed(ev);
        return;
    }
    if let Some(data) = ev.pasted() {
        if let Some(text) = data.text.clone() {
            paste(parts, &mut parts.rt.borrow_mut(), &text);
            parts.goal_x.set(None);
            parts.changed(ev);
        }
        return;
    }
    let Some(key) = ev.key().copied() else {
        return;
    };
    if !key.pressed {
        return;
    }
    // A composition takes its keys.
    if parts.rt.borrow().preedit().is_some() {
        ev.stop_propagation();
        return;
    }
    if run_key(parts, ev, &key) {
        ev.stop_propagation();
    }
}

/// Pastes `text` as the clipboard's format says, or as plain text when
/// that was asked for.
fn paste(parts: &Parts, rt: &mut RichText, text: &str) {
    let plain = parts.plain_paste.replace(false);
    if parts.format == ClipboardFormat::Markdown && !plain {
        rt.paste_markdown(text);
    } else {
        rt.paste_text(text);
    }
}

/// What the selection copies as.
fn copied(parts: &Parts, rt: &RichText) -> String {
    match parts.format {
        ClipboardFormat::Plain => rt.selected_text(),
        ClipboardFormat::Markdown => rt.selected_markdown(),
    }
}

/// Runs key `k`; whether it was the editor's.
fn run_key(parts: &Rc<Parts>, ev: &mut EventCx<'_>, k: &KeyEvent) -> bool {
    let apple = primary_is_logo();
    let m = k.modifiers;
    let primary = if apple { m.logo } else { m.control };
    let other = if apple { m.control } else { m.logo };
    let cmd = primary && !m.alt && !other;
    let plain = !primary && !m.alt && !other;
    let field = field_key(k, true);
    // What needs the lines the text is drawn with.
    match &field {
        Some(FieldKey::Edit(EditIntent::Move { motion, extend })) => {
            return move_caret(parts, ev, *motion, *extend);
        }
        Some(FieldKey::Edit(EditIntent::Backspace(Reach::Line))) => {
            delete_to_edge(parts, false);
            parts.changed(ev);
            return true;
        }
        Some(FieldKey::Edit(EditIntent::Delete(Reach::Line))) => {
            delete_to_edge(parts, true);
            parts.changed(ev);
            return true;
        }
        _ => {}
    }
    let root = parts.nodes.get().map(|n| n.root);
    let mut rt = parts.rt.borrow_mut();
    match k.shortcut_key() {
        Key::B if cmd && !m.shift => rt.toggle_mark(MarkKind::Bold),
        Key::I if cmd && !m.shift => rt.toggle_mark(MarkKind::Italic),
        Key::U if cmd && !m.shift => rt.toggle_mark(MarkKind::Underline),
        Key::E if cmd && !m.shift => rt.toggle_mark(MarkKind::Code),
        Key::X if cmd && m.shift => rt.toggle_mark(MarkKind::Strike),
        Key::C if cmd && !m.shift => {
            if !rt.selection().is_caret() {
                let text = copied(parts, &rt);
                ev.copy_text(text);
            }
            return true;
        }
        Key::X if cmd => {
            if rt.selection().is_caret() {
                return true;
            }
            let text = copied(parts, &rt);
            ev.copy_text(text);
            rt.delete_selection();
        }
        // Pasting as plain text asks for the clipboard's text.
        Key::V if cmd && m.shift => {
            drop(rt);
            if let Some(root) = root {
                parts.plain_paste.set(true);
                ev.request_paste(root, ClipboardKinds::TEXT);
            }
            return true;
        }
        // A paste comes as text, not as its key.
        Key::V if cmd => return false,
        Key::Tab if plain && m.shift => {
            if !rt.outdent() {
                return false;
            }
        }
        Key::Tab if plain => {
            let (s, _) = rt.selection().ordered();
            let code = matches!(rt.document().block(s.block).kind, BlockKind::Code { .. });
            if !rt.indent() {
                if !code {
                    return false;
                }
                rt.insert_text("\t");
            }
        }
        Key::Enter if plain && m.shift => rt.line_break(),
        Key::Enter if plain => rt.enter(),
        _ => match field {
            Some(FieldKey::Edit(intent)) => match intent {
                EditIntent::Backspace(reach) => rt.backspace(reach == Reach::Word),
                EditIntent::Delete(reach) => rt.delete_forward(reach == Reach::Word),
                EditIntent::SelectAll => rt.select_all(),
                EditIntent::Undo => {
                    rt.undo();
                }
                EditIntent::Redo => {
                    rt.redo();
                }
                _ => return false,
            },
            _ => return false,
        },
    }
    drop(rt);
    parts.goal_x.set(None);
    parts.upstream.set(false);
    parts.changed(ev);
    true
}

/// Deletes from the caret to the start of its drawn line, or to its end;
/// a selection alone when there is one.
fn delete_to_edge(parts: &Parts, end: bool) {
    let edge = line_edge(parts, end);
    let mut rt = parts.rt.borrow_mut();
    let sel = rt.selection();
    match edge {
        Some((to, _)) if sel.is_caret() && to != sel.head => {
            rt.place(to, true);
            rt.delete_selection();
        }
        _ if end => rt.delete_forward(false),
        _ => rt.backspace(false),
    }
}

/// Moves the caret by a text field's `motion`; whether the editor took it.
fn move_caret(parts: &Rc<Parts>, ev: &mut EventCx<'_>, motion: FieldMotion, extend: bool) -> bool {
    let mut goal = None;
    let mut upstream = false;
    let target = match motion {
        FieldMotion::Left => Err(Motion::Left),
        FieldMotion::Right => Err(Motion::Right),
        FieldMotion::WordLeft => Err(Motion::WordLeft),
        FieldMotion::WordRight => Err(Motion::WordRight),
        FieldMotion::DocStart => Err(Motion::DocStart),
        FieldMotion::DocEnd => Err(Motion::DocEnd),
        FieldMotion::LineStart | FieldMotion::LineEnd => {
            let end = motion == FieldMotion::LineEnd;
            match line_edge(parts, end) {
                Some((at, up)) => {
                    upstream = up;
                    Ok(at)
                }
                None if end => Err(Motion::BlockEnd),
                None => Err(Motion::BlockStart),
            }
        }
        FieldMotion::ParagraphStart | FieldMotion::ParagraphEnd => {
            let rt = parts.rt.borrow();
            let head = rt.selection().head;
            let doc = rt.document();
            let at = if motion == FieldMotion::ParagraphStart {
                if head.offset > 0 || head.block == 0 {
                    DocPos::new(head.block, 0)
                } else {
                    DocPos::new(head.block - 1, 0)
                }
            } else {
                let len = doc.block(head.block).len();
                if head.offset < len || head.block + 1 >= doc.len() {
                    DocPos::new(head.block, len)
                } else {
                    DocPos::new(head.block + 1, doc.block(head.block + 1).len())
                }
            };
            Ok(at)
        }
        FieldMotion::Up | FieldMotion::Down | FieldMotion::PageUp | FieldMotion::PageDown => {
            let dir = if matches!(motion, FieldMotion::Up | FieldMotion::PageUp) {
                -1
            } else {
                1
            };
            let steps = if matches!(motion, FieldMotion::PageUp | FieldMotion::PageDown) {
                page_lines(parts, ev)
            } else {
                1
            };
            match vertical(parts, ev, dir, steps) {
                Some((at, up, x)) => {
                    upstream = up;
                    goal = Some(x);
                    Ok(at)
                }
                None => {
                    let rt = parts.rt.borrow();
                    let head = rt.selection().head;
                    let doc = rt.document();
                    Ok(if dir < 0 {
                        DocPos::new(head.block.saturating_sub(1), 0)
                    } else if head.block + 1 < doc.len() {
                        DocPos::new(head.block + 1, 0)
                    } else {
                        doc.end()
                    })
                }
            }
        }
    };
    {
        let mut rt = parts.rt.borrow_mut();
        match target {
            Ok(at) => {
                let at = rt.document().clamp(at);
                rt.place(at, extend);
            }
            Err(m) => rt.move_by(m, extend),
        }
    }
    parts.goal_x.set(goal);
    parts.upstream.set(upstream);
    parts.changed(ev);
    true
}

/// How many lines a page of the viewport holds.
fn page_lines(parts: &Parts, ev: &EventCx<'_>) -> usize {
    let st = &parts.style;
    let line = st.line_of(&BlockKind::Paragraph).max(1.0);
    let h = parts
        .nodes
        .get()
        .and_then(|n| ev.rect_of(n.list))
        .map_or(0.0, |r| r.h);
    ((h / line).floor() as usize).saturating_sub(1).max(1)
}

/// The start of the caret's drawn line, or its end, and whether the caret
/// there stands at the end of a wrapped line.
fn line_edge(parts: &Parts, end: bool) -> Option<(DocPos, bool)> {
    let rt = parts.rt.borrow();
    let views = parts.views.borrow();
    let head = rt.selection().head;
    let v = views.at(rt.document().blocks(), head.block)?;
    if v.shape_is_rule() {
        return Some((DocPos::new(head.block, 0), false));
    }
    let lines = v.lines()?;
    let c = v.to_drawn(head.offset);
    let k = line_of(&lines, &v.drawn, c, parts.upstream.get());
    let line = lines.get(k);
    let last = k + 1 == lines.len();
    let at = |o: usize| DocPos::new(head.block, v.to_block(o));
    Some(if !end {
        (at(line.start()), false)
    } else if last {
        (DocPos::new(head.block, v.shown.len()), false)
    } else if hard_end(&v.drawn, &line) {
        (at(line.end() - 1), false)
    } else {
        (at(line.end()), true)
    })
}

/// Where the caret lands `steps` drawn lines up (`dir` below zero) or down
/// from where it is, keeping to the x it keeps; that x, in the window, and
/// whether it lands at the end of a wrapped line.
fn vertical(
    parts: &Parts,
    ev: &EventCx<'_>,
    dir: i32,
    steps: usize,
) -> Option<(DocPos, bool, f32)> {
    let rt = parts.rt.borrow();
    let views = parts.views.borrow();
    let doc = rt.document();
    let blocks = doc.blocks();
    let head = rt.selection().head;
    let v = views.at(blocks, head.block)?;
    let rect = ev.rect_of(v.text)?;
    let (mut k, x) = match v.lines() {
        Some(lines) => {
            let c = v.to_drawn(head.offset);
            let k = line_of(&lines, &v.drawn, c, parts.upstream.get());
            (k, rect.x + x_at(&lines.get(k), c))
        }
        None if v.shape_is_rule() => (0, rect.x),
        None => return None,
    };
    let goal = parts.goal_x.get().unwrap_or(x);
    // A block whose row is not mounted counts as a line.
    let count = |b: usize| {
        views
            .at(blocks, b)
            .and_then(|v| v.lines())
            .map_or(1, |l| l.len())
    };
    let mut b = head.block;
    for _ in 0..steps {
        if dir < 0 {
            if k > 0 {
                k -= 1;
            } else if b > 0 {
                b -= 1;
                k = count(b) - 1;
            } else {
                return Some((doc.start(), false, goal));
            }
        } else if k + 1 < count(b) {
            k += 1;
        } else if b + 1 < blocks.len() {
            b += 1;
            k = 0;
        } else {
            return Some((doc.end(), false, goal));
        }
    }
    let Some(t) = views.at(blocks, b) else {
        return Some((DocPos::new(b, 0), false, goal));
    };
    let Some(lines) = t.lines() else {
        return Some((DocPos::new(b, 0), false, goal));
    };
    let k = k.min(lines.len() - 1);
    let left = ev.rect_of(t.text).map_or(rect.x, |r| r.x);
    let (o, wrapped) = offset_at(&lines.get(k), &t.drawn, goal - left, k + 1 == lines.len());
    Some((DocPos::new(b, t.to_block(o)), wrapped, goal))
}

/// The position under window point `(x, y)`, the block nearest it when it
/// is between them, and whether it is at the end of a wrapped line.
fn hit(parts: &Parts, ev: &EventCx<'_>, x: f32, y: f32) -> Option<(DocPos, bool)> {
    let views = parts.views.borrow();
    let shown = shown(parts, &views, ev);
    if shown.is_empty() {
        return None;
    }
    let k = shown
        .partition_point(|v| ev.rect_of(v.row).is_some_and(|r| r.y + r.h <= y))
        .min(shown.len() - 1);
    let v = shown[k];
    let i = v.at;
    let rect = ev.rect_of(v.text)?;
    let (lx, ly) = (x - rect.x, y - rect.y);
    match v.lines() {
        Some(lines) => {
            let k = line_at(&lines, ly);
            let (o, wrapped) = offset_at(&lines.get(k), &v.drawn, lx, k + 1 == lines.len());
            Some((DocPos::new(i, v.to_block(o)), wrapped))
        }
        None => {
            let end = lx > rect.w * 0.5;
            Some((DocPos::new(i, if end { v.shown.len() } else { 0 }), false))
        }
    }
}

/// The task whose check box is under window point `(x, y)`.
fn check_box_at(parts: &Parts, ev: &EventCx<'_>, x: f32, y: f32) -> Option<usize> {
    let views = parts.views.borrow();
    shown(parts, &views, ev)
        .into_iter()
        .find(|v| {
            matches!(v.shown.kind, BlockKind::Task { .. })
                && v.marker
                    .and_then(|m| ev.rect_of(m))
                    .is_some_and(|r| contains(r, x, y))
        })
        .map(|v| v.at)
}

/// The views of the rows the list shows, by block: not those it parked
/// since the last draw.
fn shown<'a>(parts: &Parts, views: &'a Views, ev: &EventCx<'_>) -> Vec<&'a BlockView> {
    let Some(list) = parts.nodes.get().map(|n| n.list) else {
        return Vec::new();
    };
    let mut out = views.ordered();
    out.retain(|v| ev.is_within(v.row, list));
    out
}

/// Whether window point `(x, y)` is in `r`.
fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// The href of the link at `at`.
fn link_at(rt: &RichText, at: DocPos) -> Option<String> {
    let block = rt.document().block(at.block);
    block.marks_over(at.offset).find_map(|m| match m {
        Mark::Link(href) => Some(href.to_string()),
        _ => None,
    })
}

/// The editor's pointer handler: placing the caret, selecting by grapheme,
/// word and block, checking a task and following a link.
pub(super) fn on_pointer(parts: &Rc<Parts>, ev: &mut EventCx<'_>) {
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(p) = ev.pointer().copied() else {
        return;
    };
    let Some(nodes) = parts.nodes.get() else {
        return;
    };
    match p.phase {
        PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
            ev.request_focus(nodes.root);
            ev.capture_pointer(nodes.root);
            if let Some(b) = check_box_at(parts, ev, p.x, p.y) {
                parts.drag.set(None);
                parts.rt.borrow_mut().toggle_task(b);
                parts.changed(ev);
                return;
            }
            let Some((at, wrapped)) = hit(parts, ev, p.x, p.y) else {
                return;
            };
            let m = p.modifiers;
            let primary = if primary_is_logo() { m.logo } else { m.control };
            if primary && !m.shift && !m.alt {
                let href = link_at(&parts.rt.borrow(), at);
                if let Some(href) = href {
                    parts.drag.set(None);
                    if let Some(f) = &parts.on_link {
                        (f.borrow_mut())(ev, &href);
                    }
                    return;
                }
            }
            let drag = {
                let mut rt = parts.rt.borrow_mut();
                let at = rt.document().clamp(at);
                match ev.clicks() {
                    2 => {
                        rt.select_word(at);
                        let (s, e) = rt.selection().ordered();
                        Drag::Words(s, e)
                    }
                    n if n >= 3 => {
                        rt.select_block(at);
                        Drag::Blocks(at.block)
                    }
                    _ => {
                        rt.place(at, m.shift);
                        Drag::Chars
                    }
                }
            };
            parts.drag.set(Some(drag));
            parts.goal_x.set(None);
            parts.upstream.set(wrapped);
            parts.changed(ev);
        }
        PointerPhase::Move if p.buttons.contains(PointerButtons::PRIMARY) => {
            let Some(drag) = parts.drag.get() else {
                return;
            };
            let Some((at, wrapped)) = hit(parts, ev, p.x, p.y) else {
                return;
            };
            {
                let mut rt = parts.rt.borrow_mut();
                let at = rt.document().clamp(at);
                match drag {
                    Drag::Chars => rt.place(at, true),
                    Drag::Words(ws, we) => {
                        let r = word_at(rt.document().block(at.block).text(), at.offset);
                        let sel = if at < ws {
                            DocSelection::new(we, DocPos::new(at.block, r.start))
                        } else {
                            DocSelection::new(ws, DocPos::new(at.block, r.end))
                        };
                        rt.set_selection(sel);
                    }
                    Drag::Blocks(b) => {
                        let doc = rt.document();
                        let sel = if at.block < b {
                            DocSelection::new(
                                DocPos::new(b, doc.block(b).len()),
                                DocPos::new(at.block, 0),
                            )
                        } else {
                            DocSelection::new(
                                DocPos::new(b, 0),
                                DocPos::new(at.block, doc.block(at.block).len()),
                            )
                        };
                        rt.set_selection(sel);
                    }
                }
            }
            parts.upstream.set(wrapped);
            // Past the viewport's edge, scroll toward the pointer.
            if let Some(rect) = ev.rect_of(nodes.list) {
                let line = parts.style.line_of(&BlockKind::Paragraph);
                let dy = if p.y < rect.y {
                    -line
                } else if p.y > rect.y + rect.h {
                    line
                } else {
                    0.0
                };
                if dy != 0.0 {
                    ev.scroll(
                        nodes.list,
                        ScrollRequest::By(Vec2::new(0.0, dy)),
                        ScrollBehavior::Instant,
                    );
                }
            }
            parts.changed(ev);
        }
        PointerPhase::Up => {
            parts.drag.set(None);
            ev.release_pointer();
        }
        _ => {}
    }
}
