//! Writing values short: the rewrites typing found ([`Compiled::shorter`]:
//! `Align::center` as `center`, `Border { .. }` as `{ .. }`,
//! `EdgeInsets::axes(..)` as `axes(..)`, `Option::Some(v)` as `v` where the
//! slot promotes it), each kept only where the source still compiles with
//! no more errors than it had.

use crate::diag::{Severity, TextEdit};
use crate::frontend::Compiled;
use crate::syntax::{TextRange, TextSize};

/// How many times the rewrites run over what they wrote, for the ones a
/// rewrite around them hid.
const PASSES: usize = 8;

/// `source` with each value written as short as typing reads it alike.
/// `compile` compiles a text as the source compiles; a rewrite that adds an
/// error is left out.
pub fn shorten(source: &str, compile: impl Fn(&str) -> Compiled) -> String {
    let mut text = source.to_owned();
    let mut compiled = compile(&text);
    let allowed = errors(&compiled).count();
    for _ in 0..PASSES {
        let mut edits = disjoint(&text, &compiled.shorter);
        loop {
            if edits.is_empty() {
                return text;
            }
            let (candidate, placed) = apply(&text, &edits);
            let after = compile(&candidate);
            if errors(&after).count() <= allowed {
                text = candidate;
                compiled = after;
                break;
            }
            // Leave out each rewrite an error lands on, or the later half
            // when none does.
            let wrong: Vec<bool> = placed
                .iter()
                .map(|at| errors(&after).any(|d| touches(*at, d.primary)))
                .collect();
            if wrong.iter().any(|w| *w) {
                let mut wrong = wrong.into_iter();
                edits.retain(|_| !wrong.next().unwrap_or(false));
            } else {
                edits.truncate(edits.len() / 2);
            }
        }
    }
    text
}

fn errors(compiled: &Compiled) -> impl Iterator<Item = &crate::diag::Diagnostic> {
    compiled
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
}

/// Whether `a` and `b` overlap or meet.
fn touches(a: TextRange, b: TextRange) -> bool {
    a.start() <= b.end() && b.start() <= a.end()
}

/// The edits of `shorter` that change `text`, outermost first where they
/// nest, none overlapping another, in source order.
fn disjoint(text: &str, shorter: &[TextEdit]) -> Vec<TextEdit> {
    let mut edits: Vec<&TextEdit> = shorter
        .iter()
        .filter(|e| {
            let (start, end) = (e.range.start().to_usize(), e.range.end().to_usize());
            text.get(start..end).is_some_and(|old| old != e.replacement)
        })
        .collect();
    edits.sort_by_key(|e| (e.range.start(), std::cmp::Reverse(e.range.end())));
    let mut kept: Vec<TextEdit> = Vec::new();
    for edit in edits {
        if kept
            .last()
            .is_none_or(|k| edit.range.start() >= k.range.end())
        {
            kept.push(edit.clone());
        }
    }
    kept
}

/// `text` with `edits` (in source order, disjoint) made, and where each
/// replacement lands in the result.
fn apply(text: &str, edits: &[TextEdit]) -> (String, Vec<TextRange>) {
    let mut out = String::with_capacity(text.len());
    let mut placed = Vec::with_capacity(edits.len());
    let mut at = 0;
    for edit in edits {
        let (start, end) = (edit.range.start().to_usize(), edit.range.end().to_usize());
        out.push_str(&text[at..start]);
        let from = TextSize::from(out.len() as u32);
        out.push_str(&edit.replacement);
        placed.push(TextRange::new(from, TextSize::from(out.len() as u32)));
        at = end;
    }
    out.push_str(&text[at..]);
    (out, placed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::{Origin, compile_file};

    fn short(source: &str) -> String {
        let origin = Origin::default();
        shorten(source, |text| compile_file(text, &origin))
    }

    #[test]
    fn values_are_written_as_short_as_they_read_alike() {
        let source = r#"
enum Tone { calm; loud }
record Look { tone: Tone = Tone::calm; size: I64 = 1 }
fn level(t: Tone) -> I64 { if t == Tone::loud { 1 } else { 0 } }
export component C {
    state look: Look = Look { tone: Tone::loud, size: 2 }
    state tones: List<Tone> = [Tone::calm, Tone::loud]
    computed level_of: I64 = level(Tone::loud)
    view {
        Grid {
            columns: [Track::fixed(160dp), Track::fr(1.0)]
            padding: EdgeInsets::axes(16dp, 8dp)
            corner_radius: CornerRadius::all(8dp)
            width: Sizing::fixed(200dp)
            max_width: Option::Some(400dp)
            max_height: Option::None
            border: Border { width: 1dp, color: #000000 }
            shadow: [Shadow { y: 6dp, blur: 16dp, color: #00000038 }]
            Text("{level_of}") { font_weight: FontWeight::semibold; max_lines: Option::Some(1) }
        }
    }
}
"#;
        let shortened = short(source);
        for long in [
            "Tone::",
            "Track::",
            "EdgeInsets::",
            "Sizing::",
            "Option::",
            "Border {",
            "Shadow {",
            "FontWeight::",
            "= Look {",
            "CornerRadius::",
        ] {
            assert!(!shortened.contains(long), "{long} is left in\n{shortened}");
        }
        for short in [
            "state look: Look = { tone: loud, size: 2 }",
            "[calm, loud]",
            "level(loud)",
            "if t == loud",
            "columns: [fixed(160dp), fr(1.0)]",
            "padding: axes(16dp, 8dp)",
            "corner_radius: 8dp",
            "width: 200dp",
            "max_width: 400dp",
            "max_height: None",
            "border: { width: 1dp, color: #000000 }",
            "shadow: [{ y: 6dp, blur: 16dp, color: #00000038 }]",
            "max_lines: 1",
        ] {
            assert!(shortened.contains(short), "no `{short}` in\n{shortened}");
        }
        let origin = Origin::default();
        let errors: Vec<_> = compile_file(&shortened, &origin)
            .errors()
            .map(|d| d.message.clone())
            .collect();
        assert_eq!(errors, Vec::<String>::new(), "{shortened}");
    }

    #[test]
    fn a_rewrite_that_would_not_compile_is_left_out() {
        // A value named like the variant makes the bare name ambiguous; the
        // record default the pattern and the parenthesized value keep theirs.
        let source = r#"
enum Tone { calm; loud }
fn level(t: Tone) -> I64 { match t { Tone::calm => 0, Tone::loud => 1 } }
fn twice(loud: Tone) -> I64 { level(Tone::loud) + level(loud) }
export component C {
    computed a: I64 = level((Tone::calm))
    view { Column {} }
}
"#;
        let shortened = short(source);
        assert!(
            shortened.contains("level(Tone::loud) + level(loud)"),
            "{shortened}"
        );
        assert!(shortened.contains("Tone::calm => 0"), "{shortened}");
        assert!(shortened.contains("level((Tone::calm))"), "{shortened}");
    }
}
