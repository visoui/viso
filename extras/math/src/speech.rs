//! A formula read aloud: what assistive technology speaks for it.

use crate::parse::{ArrayKind, Node};
use crate::symbols::Class;

/// `nodes` as words: `x squared plus 1`, `fraction a over b end fraction`.
pub fn speak(nodes: &[Node]) -> String {
    let mut out = String::new();
    list(nodes, &mut out);
    out.trim().to_string()
}

fn word(out: &mut String, w: &str) {
    if w.is_empty() {
        return;
    }
    if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
    out.push_str(w);
}

fn list(nodes: &[Node], out: &mut String) {
    for node in nodes {
        one(node, out);
    }
}

/// Whether `nodes` read as a single short word, so a script of them needs
/// no closing word.
fn simple(nodes: &[Node]) -> bool {
    match nodes {
        [Node::Char { .. }] | [Node::Text { .. }] => true,
        [Node::Group(inner)] => simple(inner),
        _ => {
            nodes
                .iter()
                .all(|n| matches!(n, Node::Char { c, .. } if c.is_ascii_digit()))
                && !nodes.is_empty()
        }
    }
}

fn spoken(nodes: &[Node]) -> String {
    let mut s = String::new();
    list(nodes, &mut s);
    s.trim().to_string()
}

fn one(node: &Node, out: &mut String) {
    match node {
        Node::Char { c, class, .. } => word(out, &char_name(*c, *class)),
        Node::Text { text, .. } => word(out, text.trim()),
        Node::OpName { name, .. } => word(out, name),
        Node::Group(nodes)
        | Node::Class { body: nodes, .. }
        | Node::Colored { body: nodes, .. } => list(nodes, out),
        Node::Smash(nodes) | Node::Boxed(nodes) => list(nodes, out),
        Node::Scripts { base, sub, sup, .. } => {
            let op = matches!(
                **base,
                Node::Char {
                    class: Class::Op,
                    ..
                } | Node::OpName { .. }
            );
            one(base, out);
            if matches!(**base, Node::Brace { .. }) {
                if let Some(sup) = sup {
                    word(out, "with");
                    list(sup, out);
                    word(out, "above");
                }
                if let Some(sub) = sub {
                    word(out, "with");
                    list(sub, out);
                    word(out, "below");
                }
                return;
            }
            if op && (sub.is_some() || sup.is_some()) {
                if let Some(sub) = sub {
                    word(out, "from");
                    list(sub, out);
                }
                if let Some(sup) = sup {
                    word(out, "to");
                    list(sup, out);
                }
                return;
            }
            if let Some(sub) = sub {
                word(out, "sub");
                list(sub, out);
            }
            if let Some(sup) = sup {
                match spoken(sup).as_str() {
                    "2" => word(out, "squared"),
                    "3" => word(out, "cubed"),
                    "prime" => word(out, "prime"),
                    "double prime" => word(out, "double prime"),
                    s => {
                        word(out, "to the power of");
                        word(out, s);
                        if !simple(sup) {
                            word(out, "end power");
                        }
                    }
                }
            }
        }
        Node::Frac { num, den, rule, .. } => {
            let binom = rule.is_some_and(|r| r.amount == 0.0);
            if binom {
                word(out, &spoken(num));
                word(out, "choose");
                word(out, &spoken(den));
            } else if simple(num) && simple(den) {
                word(out, &spoken(num));
                word(out, "over");
                word(out, &spoken(den));
            } else {
                word(out, "fraction");
                list(num, out);
                word(out, "over");
                list(den, out);
                word(out, "end fraction");
            }
        }
        Node::Root { index, body } => {
            match index.as_deref().map(spoken).as_deref() {
                None => word(out, "square root of"),
                Some("3") => word(out, "cube root of"),
                Some(n) => {
                    word(out, "root");
                    word(out, n);
                    word(out, "of");
                }
            }
            list(body, out);
            if !simple(body) {
                word(out, "end root");
            }
        }
        Node::Fenced { left, right, body } => {
            if let Some(c) = left {
                word(out, &char_name(*c, Class::Open));
            }
            list(body, out);
            if let Some(c) = right {
                word(out, &char_name(*c, Class::Close));
            }
        }
        Node::Middle(c) | Node::Delim { c, .. } => {
            if let Some(c) = c {
                word(out, &char_name(*c, Class::Ord));
            }
        }
        Node::Accent { mark, body, .. } => {
            list(body, out);
            word(
                out,
                match mark {
                    '\u{302}' => "hat",
                    '\u{304}' => "bar",
                    '\u{303}' => "tilde",
                    '\u{307}' => "dot",
                    '\u{308}' => "double dot",
                    '\u{20D7}' | '→' => "vector",
                    '\u{30C}' => "check",
                    _ => "accent",
                },
            );
        }
        Node::Line { over, body } => {
            list(body, out);
            word(out, if *over { "bar" } else { "underline" });
        }
        Node::Brace { body, .. } => list(body, out),
        Node::Stack {
            base, over, under, ..
        } => {
            list(base, out);
            if let Some(over) = over {
                word(out, "with");
                list(over, out);
                word(out, "above");
            }
            if let Some(under) = under {
                word(out, "with");
                list(under, out);
                word(out, "below");
            }
        }
        Node::Arrow { mark, over, under } => {
            word(out, &char_name(*mark, Class::Rel));
            if !over.is_empty() {
                word(out, "over");
                list(over, out);
            }
            if !under.is_empty() {
                word(out, "under");
                list(under, out);
            }
        }
        Node::Array(array) => {
            let rows = array.rows.iter().filter(|r| !r.cells.is_empty()).count();
            match array.kind {
                ArrayKind::Cases { .. } => word(out, "cases"),
                ArrayKind::Aligned | ArrayKind::Gathered | ArrayKind::Substack => {}
                _ => {
                    let cols = array.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
                    word(out, &format!("matrix {rows} by {cols}"));
                }
            }
            for (i, row) in array
                .rows
                .iter()
                .filter(|r| !r.cells.is_empty())
                .enumerate()
            {
                if rows > 1 {
                    word(out, &format!("row {}:", i + 1));
                }
                for (j, cell) in row.cells.iter().enumerate() {
                    if j > 0 && !matches!(array.kind, ArrayKind::Aligned) {
                        out.push(',');
                    }
                    list(cell, out);
                }
                if rows > 1 {
                    out.push(';');
                }
            }
        }
        Node::Phantom { .. } | Node::Space(_) | Node::Style(_) | Node::Color(_) => {}
        Node::Rule { .. } => {}
        Node::Not(inner) => {
            word(out, "not");
            one(inner, out);
        }
        Node::Error(text) => word(out, text),
    }
}

fn char_name(c: char, class: Class) -> String {
    let name = match c {
        '+' => "plus",
        '−' | '-' => {
            if class == Class::Bin {
                "minus"
            } else {
                "negative"
            }
        }
        '=' => "equals",
        '≠' => "is not equal to",
        '<' => "is less than",
        '>' => "is greater than",
        '≤' => "is less than or equal to",
        '≥' => "is greater than or equal to",
        '≈' => "is approximately",
        '≡' => "is equivalent to",
        '∼' => "is similar to",
        '≅' => "is congruent to",
        '∝' => "is proportional to",
        '×' => "times",
        '⋅' => "times",
        '∗' => "star",
        '÷' => "divided by",
        '±' => "plus or minus",
        '∓' => "minus or plus",
        '∞' => "infinity",
        '∂' => "partial",
        '∇' => "nabla",
        '∑' => "the sum",
        '∏' => "the product",
        '∫' => "the integral",
        '∬' => "the double integral",
        '∭' => "the triple integral",
        '∮' => "the contour integral",
        '∈' => "is in",
        '∉' => "is not in",
        '⊂' => "is a subset of",
        '⊆' => "is a subset of or equal to",
        '∪' => "union",
        '∩' => "intersection",
        '∀' => "for all",
        '∃' => "there exists",
        '¬' => "not",
        '∧' => "and",
        '∨' => "or",
        '→' => "to",
        '←' => "from",
        '⇒' | '⟹' => "implies",
        '⇔' | '⟺' => "if and only if",
        '↦' => "maps to",
        '(' => "open paren",
        ')' => "close paren",
        '[' => "open bracket",
        ']' => "close bracket",
        '{' => "open brace",
        '}' => "close brace",
        '|' => "vertical bar",
        '‖' => "double vertical bar",
        '⟨' => "open angle",
        '⟩' => "close angle",
        '⌊' => "floor",
        '⌈' => "ceiling",
        '⌋' | '⌉' => "end",
        ',' => ",",
        '′' => "prime",
        '″' => "double prime",
        '‴' => "triple prime",
        '…' | '⋯' => "dot dot dot",
        '∅' => "the empty set",
        'ℏ' => "h bar",
        '∘' => "composed with",
        '⊗' => "tensor",
        '⊕' => "direct sum",
        '!' => "factorial",
        '°' => "degrees",
        _ => return greek_name(c).map_or_else(|| c.to_string(), str::to_string),
    };
    name.to_string()
}

fn greek_name(c: char) -> Option<&'static str> {
    const LOWER: [&str; 25] = [
        "alpha",
        "beta",
        "gamma",
        "delta",
        "epsilon",
        "zeta",
        "eta",
        "theta",
        "iota",
        "kappa",
        "lambda",
        "mu",
        "nu",
        "xi",
        "omicron",
        "pi",
        "rho",
        "final sigma",
        "sigma",
        "tau",
        "upsilon",
        "phi",
        "chi",
        "psi",
        "omega",
    ];
    const UPPER: [&str; 25] = [
        "capital alpha",
        "capital beta",
        "capital gamma",
        "capital delta",
        "capital epsilon",
        "capital zeta",
        "capital eta",
        "capital theta",
        "capital iota",
        "capital kappa",
        "capital lambda",
        "capital mu",
        "capital nu",
        "capital xi",
        "capital omicron",
        "capital pi",
        "capital rho",
        "capital theta",
        "capital sigma",
        "capital tau",
        "capital upsilon",
        "capital phi",
        "capital chi",
        "capital psi",
        "capital omega",
    ];
    match c {
        'α'..='ω' => LOWER.get(c as usize - 'α' as usize).copied(),
        'Α'..='Ω' => UPPER.get(c as usize - 'Α' as usize).copied(),
        'ϵ' => Some("epsilon"),
        'ϑ' => Some("theta"),
        'ϕ' => Some("phi"),
        'ϱ' => Some("rho"),
        'ϖ' => Some("pi"),
        'ϰ' => Some("kappa"),
        _ => None,
    }
}
