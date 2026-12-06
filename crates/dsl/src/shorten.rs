//! Writing values short: the rewrites typing found ([`Compiled::shorter`]:
//! `Align::center` as `center`, `Border { .. }` as `{ .. }`,
//! `EdgeInsets::axes(..)` as `axes(..)`, `Option::Some(v)` as `v` where the
//! slot promotes it), each kept only where the source still compiles with
//! no more errors than it had.

use crate::diag::{Severity, TextEdit};
use crate::frontend::Compiled;
use crate::syntax::{Entry, SyntaxKind, SyntaxNode, TextRange, TextSize, parse_entry, tokenize};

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
        // A rewrite left out gives way to those within it.
        let mut candidates = changing(&text, &compiled.shorter);
        loop {
            let edits = outermost(&candidates);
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
            // A rewrite an error touches is wrong; of several, each is tried
            // alone, as an error may lie around them all or follow from one.
            let found: Vec<TextRange> = errors(&after).map(|d| d.primary).collect();
            let touched: Vec<usize> = (0..edits.len())
                .filter(|&k| found.iter().any(|e| touches(placed[k], *e)))
                .collect();
            let mut wrong = vec![false; edits.len()];
            match touched.as_slice() {
                [] => {}
                [k] => wrong[*k] = true,
                several => {
                    for &k in several {
                        let (alone, _) = apply(&text, std::slice::from_ref(&edits[k]));
                        wrong[k] = errors(&compile(&alone)).count() > allowed;
                    }
                }
            }
            // A branch of an `if` or `match` is left out with the others.
            let branches = branch_of(&text, &edits);
            for (k, branch) in branches.iter().enumerate() {
                if branch.is_some() && !wrong[k] {
                    wrong[k] = (0..edits.len()).any(|j| wrong[j] && branches[j] == *branch);
                }
            }
            if wrong.contains(&true) {
                let left_out: Vec<TextRange> = (0..edits.len())
                    .filter(|&k| wrong[k])
                    .map(|k| edits[k].range)
                    .collect();
                candidates.retain(|c| !left_out.contains(&c.range));
            } else {
                // No rewrite is to blame alone: the later half, and what lies
                // within it, waits for the next pass.
                let cut = edits[edits.len() / 2].range.start();
                candidates.retain(|c| c.range.start() < cut);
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

/// The edits of `shorter` that change `text`, in source order, an edit
/// before those within it.
fn changing(text: &str, shorter: &[TextEdit]) -> Vec<TextEdit> {
    let mut edits: Vec<TextEdit> = shorter
        .iter()
        .filter(|e| {
            let (start, end) = (e.range.start().to_usize(), e.range.end().to_usize());
            text.get(start..end).is_some_and(|old| old != e.replacement)
        })
        .cloned()
        .collect();
    edits.sort_by_key(|e| (e.range.start(), std::cmp::Reverse(e.range.end())));
    edits
}

/// The edits of `edits` (as [`changing`] orders them) within no other,
/// none overlapping another.
fn outermost(edits: &[TextEdit]) -> Vec<TextEdit> {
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

/// For each of `edits`, the `if` or `match` whose branch it ends, when it
/// ends one: a branch keeps its rewrite only with the others', so no
/// `if won { Phase::won } else { lost }` mixes the two spellings.
fn branch_of(text: &str, edits: &[TextEdit]) -> Vec<Option<TextRange>> {
    let parse = parse_entry(&tokenize(text), text, Entry::CompilationUnit);
    let root = SyntaxNode::new_root(parse.root.clone());
    edits
        .iter()
        .map(|edit| {
            let mut node = covering(&root, edit.range);
            // A callee's or a record head's value is what it heads.
            if let Some(parent) = node.parent()
                && matches!(parent.kind(), SyntaxKind::CallExpr | SyntaxKind::RecordExpr)
                && parent.first_child().is_some_and(|c| c.ptr_eq(&node))
            {
                node = parent;
            }
            let mut branch = None;
            while let Some(parent) = node.parent() {
                let last = parent.children().last().is_some_and(|c| c.ptr_eq(&node));
                let first = parent.first_child().is_some_and(|c| c.ptr_eq(&node));
                match parent.kind() {
                    SyntaxKind::Block | SyntaxKind::ExprStmt if last => {}
                    SyntaxKind::BlockExpr | SyntaxKind::ParenExpr => {}
                    SyntaxKind::IfExpr | SyntaxKind::IfStmt if !first => {
                        branch = Some(parent.text_range());
                    }
                    SyntaxKind::MatchArm if last => {
                        match parent.ancestors().find(|a| {
                            matches!(a.kind(), SyntaxKind::MatchExpr | SyntaxKind::MatchStmt)
                        }) {
                            Some(found) => {
                                branch = Some(found.text_range());
                                node = found;
                                continue;
                            }
                            None => break,
                        }
                    }
                    _ => break,
                }
                node = parent;
            }
            branch
        })
        .collect()
}

/// The innermost node of `root` holding `range`.
fn covering(root: &SyntaxNode, range: TextRange) -> SyntaxNode {
    let mut node = root.clone();
    'down: loop {
        for child in node.children() {
            let at = child.text_range();
            if at.start() <= range.start() && range.end() <= at.end() {
                node = child;
                continue 'down;
            }
        }
        return node;
    }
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
fn or_zero(o: Option<I64>) -> I64 { match o { Option::Some(v) => v, Option::None => 0 } }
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
            "match o { Some(v) => v, None => 0 }",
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

    #[test]
    fn a_rewrite_left_out_gives_way_to_those_within_it() {
        // `rtl` is the input here, so the variant keeps its type; the
        // `Option`'s constructors still read bare.
        let source = r#"
export component C {
    input rtl: Bool = false
    view {
        AdaptiveScope {
            layout_direction: if rtl { Option::Some(LayoutDirection::rtl) } else { Option::None }
        }
    }
}
"#;
        let shortened = short(source);
        assert!(
            shortened.contains("if rtl { Some(LayoutDirection::rtl) } else { None }"),
            "{shortened}"
        );
    }

    #[test]
    fn the_branches_of_an_if_or_a_match_keep_one_spelling() {
        let source = r#"
enum Tone { calm; loud; soft }
fn pick(loud: Bool, n: I64) -> Tone {
    if loud { Tone::loud } else { match n { 0 => Tone::calm, _ => Tone::soft } }
}
fn plain(n: I64) -> Tone { if n > 0 { Tone::calm } else { Tone::soft } }
export component C {
    view { Column {} }
}
"#;
        let shortened = short(source);
        assert!(
            shortened.contains(
                "if loud { Tone::loud } else { match n { 0 => Tone::calm, _ => Tone::soft } }"
            ),
            "{shortened}"
        );
        assert!(
            shortened.contains("if n > 0 { calm } else { soft }"),
            "{shortened}"
        );
    }
}
