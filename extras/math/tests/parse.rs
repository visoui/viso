//! The parser over a corpus of LaTeX math: what it reads cleanly, the
//! trees it reads some of it into, what it reports and how it recovers,
//! and that every formula lays out and reads aloud.

use viso_latex::{
    ArrayKind, Class, ColumnAlign, ErrorKind, Level, Limits, MathFont, Node, Unit, Variant, parse,
    speak, typeset,
};

/// Formulas that read with no errors.
const CLEAN: &[&str] = &[
    // Fractions and binomials.
    r"\frac{a}{b}",
    r"\dfrac12 + \tfrac{1}{2}",
    r"\cfrac{1}{1 + \cfrac{1}{x}}",
    r"\binom{n}{k} \dbinom nk \tbinom{n}{k}",
    r"\genfrac{[}{]}{0pt}{}{a}{b}",
    r"{a \over b} + {n \choose k} + {a \atop b} + {a \brack b} + {a \brace b}",
    r"{a \above 2pt b}",
    // Radicals.
    r"\sqrt{2}",
    r"\sqrt[3]{x+1}",
    r"\sqrt[n]{\frac{a}{b}}",
    r"\root 3 \of x",
    // Scripts, primes and limits.
    r"x^2 y_1 z_i^j w^{a+b}_{c-d}",
    r"f'(x) + f''(x) + f'''(x) + g^\prime",
    r"\sum_{i=1}^n \prod\limits_k \int\nolimits_0^1 \lim_{x\to\infty}",
    r"\iint \iiint \oint \bigcup_i \bigcap_j \bigoplus \bigotimes \coprod",
    r"\max_x \min_y \sup \inf \det \gcd \Pr \arg\max",
    r"\sin x \cos y \tan z \log n \ln e \exp t \sinh \cosh \tanh",
    r"\operatorname{tr} A + \operatorname*{argmin}_x f",
    r"{}^{14}_{6}\mathrm{C}",
    // Delimiters.
    r"\left( \frac{a}{b} \right)",
    r"\left[ x \right] \left\{ y \right\} \left\langle z \right\rangle",
    r"\left. \frac{df}{dx} \right|_{x=0}",
    r"\left\lbrace y \middle| y > 0 \right\rbrace",
    r"\left\lfloor x \right\rfloor \left\lceil y \right\rceil \left\| v \right\|",
    r"\big( \Big[ \bigg\{ \Bigg\langle x \Bigg\rangle \bigg\} \Big] \big)",
    r"\bigl( x \bigr) \Bigl| y \Bigr|",
    r"\lvert x \rvert \lVert y \rVert",
    // Environments.
    r"\begin{matrix} a & b \\ c & d \end{matrix}",
    r"\begin{pmatrix} 1 & 0 \\ 0 & 1 \end{pmatrix}",
    r"\begin{bmatrix} a \end{bmatrix} \begin{Bmatrix} b \end{Bmatrix}",
    r"\begin{vmatrix} a & b \\ c & d \end{vmatrix} \begin{Vmatrix} x \end{Vmatrix}",
    r"\begin{smallmatrix} a & b \\ c & d \end{smallmatrix}",
    r"\begin{array}{l|cr} 1 & 2 & 3 \\ \hline 4 & 5 & 6 \end{array}",
    r"f(x) = \begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}",
    r"\begin{dcases} a \\ b \end{dcases} \begin{rcases} c \\ d \end{rcases}",
    r"\begin{aligned} a &= b + c \\ &= d \end{aligned}",
    r"\begin{align} x &= 1 & y &= 2 \end{align}",
    r"\begin{gathered} a \\ b \end{gathered} \begin{gather} c \end{gather}",
    r"\begin{split} a &= b \\[2pt] &= c \end{split}",
    r"\sum_{\substack{i < n \\ j < m}} a_{ij}",
    r"a \\ b",
    // Accents, bars, braces and stacks.
    r"\hat a \check b \tilde c \acute d \grave e \dot f \ddot g \breve h \bar i \vec j",
    r"\widehat{xyz} \widetilde{abc} \overrightarrow{AB} \overleftarrow{CD}",
    r"\overleftrightarrow{PQ} \underrightarrow{x} \underleftarrow{y} \mathring{A}",
    r"\overline{z} \underline{w}",
    r"\overbrace{1 + \cdots + 1}^{n} \underbrace{a + b}_{2}",
    r"\overbracket{x} \underbracket{y} \overparen{z} \underparen{w}",
    r"\overset{!}{=} \underset{x}{\arg\min} \stackrel{def}{=}",
    r"\xrightarrow{f} \xleftarrow[g]{h} \xRightarrow{} \xLeftarrow{a} \xleftrightarrow{b}",
    r"\xmapsto{t} \xhookrightarrow{} \xLeftrightarrow{i}",
    // Alphabets and text.
    r"\mathbb{R} \mathcal{L} \mathfrak{g} \mathscr{F} \mathbf{v} \mathrm{d}x",
    r"\mathit{if} \mathsf{T} \mathtt{code} \boldsymbol{\alpha} \bm{x} \mathbfit{y}",
    r"\text{if } x \textbf{ and } y \textit{ or } \textrm{z} \mbox{w}",
    r"\text{the value $x^2$ is}",
    // Spacing.
    r"a\,b\:c\;d\!e\ f\quad g\qquad h",
    r"a \hspace{1em} b \kern 3mu c \mkern 2mu d \hskip 1ex e \mspace{4mu} f",
    r"a \enspace b \thinspace c \medspace d \thickspace e \negthinspace f",
    // Styles, colors, classes.
    r"\displaystyle \sum \textstyle \sum \scriptstyle x \scriptscriptstyle y",
    r"\color{red} x + \textcolor{blue}{y} + {\color{#3a7} z}",
    r"\color[HTML]{FF8800} a \textcolor[rgb]{0.1,0.2,0.3}{b} \color[RGB]{10,20,30} c",
    r"\color[gray]{0.5} d \textcolor{red!50!blue}{e}",
    r"\mathrel{\#} \mathbin{\%} \mathop{T}\limits^a \mathord{+} \mathpunct{;}",
    r"\mathopen{[} x \mathclose{]} \mathinner{\ldots}",
    r"\phantom{x} \hphantom{y} \vphantom{\frac{a}{b}} \smash{\frac{a}{b}}",
    r"\boxed{E = mc^2} \rule{1em}{2pt} \rule[1pt]{3pt}{4pt}",
    // Negations and mods.
    r"a \not= b \not\in C \neq d \notin E",
    r"a \equiv b \pmod{n} \quad a \bmod b \quad a \pod{m} \quad a \mod c",
    // Greek and symbols.
    r"\alpha \beta \gamma \delta \epsilon \varepsilon \zeta \eta \theta \vartheta",
    r"\iota \kappa \lambda \mu \nu \xi \pi \varpi \rho \varrho \sigma \varsigma",
    r"\tau \upsilon \phi \varphi \chi \psi \omega",
    r"\Gamma \Delta \Theta \Lambda \Xi \Pi \Sigma \Upsilon \Phi \Psi \Omega",
    r"\infty \partial \nabla \forall \exists \nexists \emptyset \varnothing \aleph \hbar \ell",
    r"\pm \mp \times \div \cdot \ast \star \circ \bullet \oplus \otimes \cup \cap \wedge \vee",
    r"\le \ge \leq \geq \ll \gg \neq \approx \sim \simeq \cong \equiv \propto \subset \supseteq",
    r"\in \ni \perp \parallel \mid \vdash \models \prec \succ \preceq \succeq",
    r"\to \gets \mapsto \Rightarrow \Leftarrow \Leftrightarrow \implies \iff \longrightarrow",
    r"\uparrow \downarrow \Updownarrow \nearrow \searrow \hookleftarrow \rightleftharpoons",
    r"\ldots \cdots \vdots \ddots \dots \prime \angle \triangle \square \blacksquare",
    r"\{ a \} \# \$ \% \& \_ \backslash \langle \rangle \lfloor \rfloor",
    // Comments and ignored commands.
    "a + b % a comment\n + c",
    r"x \label{eq:1} \tag{1} \nonumber \notag",
];

#[test]
fn corpus_reads_cleanly_and_lays_out() {
    let font = MathFont::bundled();
    for source in CLEAN {
        let formula = parse(source);
        assert!(
            formula.errors.is_empty(),
            "{source:?}: {:?}",
            formula.errors
        );
        assert!(!formula.nodes.is_empty(), "{source:?}");
        for display in [false, true] {
            let set = typeset(source, font, 20.0, display);
            assert!(set.width > 0.0, "{source:?} display {display}");
            assert!(set.ascent + set.descent > 0.0, "{source:?}");
            assert!(set.width.is_finite() && set.ascent.is_finite() && set.descent.is_finite());
            for g in &set.glyphs {
                assert!(
                    g.x.is_finite() && g.y.is_finite() && g.size > 0.0,
                    "{source:?}"
                );
            }
        }
        assert!(!speak(&formula.nodes).is_empty(), "{source:?}");
    }
}

fn one(source: &str) -> Node {
    let mut formula = parse(source);
    assert!(
        formula.errors.is_empty(),
        "{source:?}: {:?}",
        formula.errors
    );
    assert_eq!(formula.nodes.len(), 1, "{source:?}: {:?}", formula.nodes);
    formula.nodes.remove(0)
}

fn chars(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|n| match n {
            Node::Char { c, .. } => c.to_string(),
            Node::Group(inner) => chars(inner),
            _ => "?".into(),
        })
        .collect()
}

#[test]
fn letters_are_italic_digits_upright_and_classes_read() {
    let formula = parse("x+1=y");
    let got: Vec<_> = formula
        .nodes
        .iter()
        .map(|n| match n {
            Node::Char { c, class, variant } => (*c, *class, *variant),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(got[0], ('x', Class::Ord, Variant::Normal));
    assert_eq!(got[1].1, Class::Bin);
    assert_eq!(got[2].0, '1');
    assert_eq!(got[3].1, Class::Rel);
    assert!(
        matches!(one(r"\mathbb{R}"), Node::Group(ref g) if matches!(g[..],
        [Node::Char { c: 'R', variant: Variant::DoubleStruck, .. }]))
    );
}

#[test]
fn fractions_read_their_parts() {
    let Node::Frac {
        num,
        den,
        rule,
        left,
        right,
        level,
    } = one(r"\frac{a+b}{c}")
    else {
        panic!()
    };
    assert_eq!(chars(&num), "a+b");
    assert_eq!(chars(&den), "c");
    assert_eq!((rule, left, right, level), (None, None, None, None));

    let Node::Frac {
        rule, left, right, ..
    } = one(r"\binom{n}{k}")
    else {
        panic!()
    };
    assert_eq!((left, right), (Some('('), Some(')')));
    assert_eq!(rule.map(|r| r.amount), Some(0.0));

    let Node::Frac { level, .. } = one(r"\dfrac{1}{2}") else {
        panic!()
    };
    assert_eq!(level, Some(Level::Display));

    // Infix fractions take the whole group on each side.
    let Node::Group(g) = one(r"{a + b \over c}") else {
        panic!()
    };
    let [Node::Frac { num, den, .. }] = &g[..] else {
        panic!("{g:?}")
    };
    assert_eq!((chars(num).as_str(), chars(den).as_str()), ("a+b", "c"));
}

#[test]
fn scripts_attach_to_their_base() {
    let Node::Scripts {
        base,
        sub,
        sup,
        limits,
    } = one("x_i^2")
    else {
        panic!()
    };
    assert!(matches!(*base, Node::Char { c: 'x', .. }));
    assert_eq!(chars(&sub.unwrap()), "i");
    assert_eq!(chars(&sup.unwrap()), "2");
    assert_eq!(limits, Limits::Auto);

    let Node::Scripts { sup, .. } = one("f''") else {
        panic!()
    };
    assert_eq!(chars(&sup.unwrap()), "″");

    let Node::Scripts { limits, .. } = one(r"\int\limits_0^1") else {
        panic!()
    };
    assert_eq!(limits, Limits::Always);
}

#[test]
fn roots_read_their_index() {
    let Node::Root { index, body } = one(r"\sqrt[3]{x}") else {
        panic!()
    };
    assert_eq!(chars(&index.unwrap()), "3");
    assert_eq!(chars(&body), "x");
}

#[test]
fn fences_read_their_delimiters_and_middles() {
    let Node::Fenced { left, right, body } = one(r"\left( a \middle/ b \right.") else {
        panic!()
    };
    assert_eq!((left, right), (Some('('), None));
    assert!(body.iter().any(|n| matches!(n, Node::Middle(Some('/')))));
}

#[test]
fn environments_read_rows_cells_and_columns() {
    let Node::Array(a) = one(r"\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}") else {
        panic!()
    };
    assert_eq!(a.kind, ArrayKind::Matrix);
    assert_eq!((a.left, a.right), (Some('('), Some(')')));
    assert_eq!(a.rows.len(), 2);
    assert!(a.rows.iter().all(|r| r.cells.len() == 2));

    let Node::Array(a) = one(r"\begin{array}{l|r} a & b \\ \hline c & d \end{array}") else {
        panic!()
    };
    assert_eq!(a.columns, vec![ColumnAlign::Left, ColumnAlign::Right]);
    assert_eq!(a.column_rules, vec![1]);
    assert!(a.rows[1].rule_above);

    let Node::Array(a) = one(r"\begin{aligned} a &= b \\[1ex] &= c \end{aligned}") else {
        panic!()
    };
    assert_eq!(a.kind, ArrayKind::Aligned);
    let gap = a.rows[0].gap.unwrap();
    assert_eq!((gap.amount, gap.unit), (1.0, Unit::Ex));

    let Node::Array(a) = one(r"\begin{cases} 1 & x \\ 0 & y \end{cases}") else {
        panic!()
    };
    assert_eq!(a.kind, ArrayKind::Cases { display: false });
    assert_eq!(a.left, Some('{'));
}

#[test]
fn accents_braces_stacks_and_arrows() {
    let Node::Accent {
        stretchy,
        under,
        body,
        ..
    } = one(r"\widehat{xy}")
    else {
        panic!()
    };
    assert!(stretchy && !under);
    assert_eq!(chars(&body), "xy");

    let Node::Scripts { base, sup, .. } = one(r"\overbrace{a+b}^{n}") else {
        panic!()
    };
    assert!(matches!(*base, Node::Brace { under: false, .. }));
    assert_eq!(chars(&sup.unwrap()), "n");

    let Node::Stack {
        base, over, under, ..
    } = one(r"\overset{!}{=}")
    else {
        panic!()
    };
    assert_eq!((chars(&base).as_str(), under), ("=", None));
    assert_eq!(chars(&over.unwrap()), "!");

    let Node::Arrow { mark, over, under } = one(r"\xrightarrow[b]{a}") else {
        panic!()
    };
    assert_eq!(mark, '→');
    assert_eq!((chars(&over).as_str(), chars(&under).as_str()), ("a", "b"));
}

#[test]
fn text_keeps_its_spaces_and_math_inside() {
    let Node::Group(g) = one(r"\text{if $x$ then}") else {
        panic!()
    };
    assert!(matches!(&g[0], Node::Text { text, variant: Variant::Upright } if text == "if "));
    assert!(g.iter().any(|n| matches!(n, Node::Group(inner)
        if matches!(inner[..], [Node::Char { c: 'x', .. }]))));
}

#[test]
fn spacing_reads_its_lengths() {
    let Node::Space(d) = one(r"\quad") else {
        panic!()
    };
    assert_eq!((d.amount, d.unit), (1.0, Unit::Em));
    let Node::Space(d) = one(r"\,") else { panic!() };
    assert_eq!(d.unit, Unit::Em);
    assert!((d.amount - 3.0 / 18.0).abs() < 1e-6);
    let Node::Space(d) = one(r"\hspace{2.5ex}") else {
        panic!()
    };
    assert_eq!((d.amount, d.unit), (2.5, Unit::Ex));
    let Node::Space(d) = one(r"\kern-3mu") else {
        panic!()
    };
    assert_eq!((d.amount, d.unit), (-3.0, Unit::Mu));
}

#[test]
fn colors_read_names_hex_and_models() {
    let Node::Colored { color, .. } = one(r"\textcolor{#ff0000}{x}") else {
        panic!()
    };
    assert!(color.r > 0.99 && color.g < 0.01 && color.b < 0.01);
    let Node::Colored { color, .. } = one(r"\textcolor[rgb]{0,0,1}{x}") else {
        panic!()
    };
    assert!(color.b > 0.99 && color.r < 0.01);
    let Node::Colored { color, .. } = one(r"\textcolor{red!0!blue}{x}") else {
        panic!()
    };
    assert!(color.b > 0.99 && color.r < 0.01, "{color:?}");
}

/// The kinds of `source`'s errors, by name.
fn errors(source: &str) -> Vec<String> {
    parse(source)
        .errors
        .into_iter()
        .map(|e| {
            let name = format!("{:?}", e.kind);
            name.split('(').next().unwrap().to_string()
        })
        .collect::<Vec<_>>()
}

#[test]
fn errors_are_reported_and_shown_as_written() {
    assert_eq!(errors(r"\nosuchthing x"), ["UnknownCommand"]);
    assert_eq!(
        errors(r"\begin{nosuch} x \end{nosuch}"),
        ["UnknownEnvironment"]
    );
    assert_eq!(errors(r"\frac{a}"), ["MissingArgument"]);
    assert_eq!(errors("{a"), ["UnclosedGroup"]);
    assert_eq!(errors("a}"), ["UnopenedGroup"]);
    assert_eq!(errors(r"\left( a"), ["MissingRight"]);
    assert_eq!(errors(r"a \right)"), ["StrayDelimiter"]);
    assert_eq!(errors(r"\left x \right)"), ["BadDelimiter"]);
    assert_eq!(errors(r"\begin{matrix} a \end{pmatrix}"), ["MismatchedEnd"]);
    assert_eq!(errors(r"\begin{matrix} a"), ["UnendedEnvironment"]);
    assert_eq!(errors("x^1^2"), ["DoubleScript"]);
    assert_eq!(errors(r"\color{nosuchcolor} x"), ["BadColor"]);

    // The unknown command shows as written, and what follows still reads.
    let formula = parse(r"\nosuchthing + \frac{a}{b}");
    assert!(matches!(&formula.nodes[0], Node::Error(text) if text == r"\nosuchthing"));
    assert!(formula.nodes.iter().any(|n| matches!(n, Node::Frac { .. })));
    assert!(
        matches!(&formula.errors[0].kind, ErrorKind::UnknownCommand(name) if name.contains("nosuchthing"))
    );
    // Errors point at the source they are about.
    let e = &formula.errors[0];
    assert_eq!(
        &r"\nosuchthing + \frac{a}{b}"[e.span.clone()],
        r"\nosuchthing"
    );
}

#[test]
fn broken_formulas_still_lay_out() {
    let font = MathFont::bundled();
    for source in [
        r"\frac",
        r"\sqrt[",
        r"\left(",
        r"\right)",
        "}{",
        "^_",
        r"\begin{pmatrix} a & b",
        r"\end{matrix}",
        r"\text{unclosed",
        r"\color",
        r"x^",
        r"\\\\",
        "&&",
        r"\left( \middle| \right",
        r"\xrightarrow",
        r"\overbrace",
        r"\rule{}{}",
        "\\",
    ] {
        let set = typeset(source, font, 16.0, true);
        assert!(
            set.width.is_finite() && set.ascent.is_finite(),
            "{source:?}"
        );
        let _ = speak(&parse(source).nodes);
    }
}

#[test]
fn speech_reads_formulas_as_words() {
    let said = |s: &str| speak(&parse(s).nodes);
    assert_eq!(said("x^2 + 1"), "x squared plus 1");
    assert_eq!(said(r"\frac{a}{b}"), "a over b");
    assert_eq!(
        said(r"\frac{a+1}{b}"),
        "fraction a plus 1 over b end fraction"
    );
    assert_eq!(said(r"\sqrt{x}"), "square root of x");
    assert_eq!(said(r"\sqrt[3]{x}"), "cube root of x");
    assert_eq!(said(r"\sum_{i=1}^n i"), "the sum from i equals 1 to n i");
    assert_eq!(
        said(r"\alpha \le \beta"),
        "alpha is less than or equal to beta"
    );
    assert_eq!(said(r"\overbrace{a+b}^{n}"), "a plus b with n above");
    assert_eq!(said(r"\binom{n}{k}"), "n choose k");
}
