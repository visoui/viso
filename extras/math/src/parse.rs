//! LaTeX math source into a tree of [`Node`]s.
//!
//! The parser never fails: a command it does not know, a brace left open or
//! an environment never ended is reported as a [`ParseError`] with its span,
//! and the formula is read on as well as it can be: an unknown command shows
//! as its own name in the error color, a missing argument as nothing, an
//! unclosed group as closed at the end.

use std::ops::Range;

use viso_ui::Rgba;

use crate::symbols::{self, Class};

/// A formula read from its source, and what in the source could not be
/// read as it was written.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Formula {
    pub nodes: Vec<Node>,
    pub errors: Vec<ParseError>,
}

/// Something in a formula's source that could not be read as written.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    /// The bytes of the source it is about.
    pub span: Range<usize>,
    pub kind: ErrorKind,
}

/// What is wrong at a [`ParseError`].
#[derive(Debug, Clone, PartialEq)]
pub enum ErrorKind {
    /// A command no table knows.
    UnknownCommand(String),
    /// An environment no table knows.
    UnknownEnvironment(String),
    /// A command or a script with no argument after it.
    MissingArgument,
    /// A `{` with no `}`.
    UnclosedGroup,
    /// A `}` with no `{`.
    UnopenedGroup,
    /// A `\left` with no `\right`.
    MissingRight,
    /// A `\right` or `\middle` with no `\left`.
    StrayDelimiter,
    /// A `\left`, `\right`, `\middle` or `\big` followed by no delimiter.
    BadDelimiter,
    /// An `\end` naming another environment than the open one, or none.
    MismatchedEnd(String),
    /// A `\begin` never ended.
    UnendedEnvironment(String),
    /// Two superscripts or two subscripts on one base.
    DoubleScript,
    /// A color no name, model or value describes.
    BadColor(String),
}

/// How math alphanumerics are drawn: the alphabets of `\mathbf`,
/// `\mathbb`, `\mathcal` and their kin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Variant {
    /// Latin letters and lowercase Greek italic, the rest upright.
    #[default]
    Normal,
    Upright,
    Italic,
    Bold,
    BoldItalic,
    Script,
    BoldScript,
    Fraktur,
    BoldFraktur,
    DoubleStruck,
    Sans,
    SansBold,
    SansItalic,
    SansBoldItalic,
    Mono,
}

/// The four sizes a formula's parts are set in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Display,
    Text,
    Script,
    ScriptScript,
}

/// A length a formula's source gives: an amount of em of the formula's
/// size, of its x-height, or of math units (an eighteenth of an em of the
/// size the length is used at).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dim {
    pub amount: f32,
    pub unit: Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Em,
    Ex,
    Mu,
}

impl Dim {
    pub const fn em(amount: f32) -> Dim {
        Dim {
            amount,
            unit: Unit::Em,
        }
    }
}

/// The scripts of an operator over and under it, or beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Limits {
    /// Over and under in a displayed formula when the operator grows or
    /// names a limit, beside it otherwise.
    #[default]
    Auto,
    /// Over and under (`\limits`).
    Always,
    /// Beside (`\nolimits`).
    Never,
}

/// A part of a formula.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// A character of the math font.
    Char {
        c: char,
        class: Class,
        variant: Variant,
    },
    /// Text set upright in the font: `\text`, an operator's letters.
    Text { text: String, variant: Variant },
    /// An operator name: `\sin`, `\lim`, `\operatorname{…}`. `limits` says
    /// whether its scripts go over and under it in a displayed formula.
    OpName { name: String, limits: bool },
    /// `{…}`: one ordinary atom.
    Group(Vec<Node>),
    /// A base with its scripts.
    Scripts {
        base: Box<Node>,
        sub: Option<Vec<Node>>,
        sup: Option<Vec<Node>>,
        limits: Limits,
    },
    /// A fraction, a binomial or a stack: `rule` its bar's thickness, the
    /// font's own when `None`; `left` and `right` the delimiters round it;
    /// `level` the size its parts are set in when it fixes one.
    Frac {
        num: Vec<Node>,
        den: Vec<Node>,
        rule: Option<Dim>,
        left: Option<char>,
        right: Option<char>,
        level: Option<Level>,
    },
    /// A radical, with its index.
    Root {
        index: Option<Vec<Node>>,
        body: Vec<Node>,
    },
    /// `\left … \right`: delimiters grown to their body.
    Fenced {
        left: Option<char>,
        right: Option<char>,
        body: Vec<Node>,
    },
    /// A `\middle` delimiter, within a [`Node::Fenced`].
    Middle(Option<char>),
    /// A delimiter of fixed size, `\big` (1) to `\Bigg` (4).
    Delim {
        c: Option<char>,
        size: u8,
        class: Class,
    },
    /// An accent over (or under) its base, grown to it when `stretchy`.
    Accent {
        mark: char,
        stretchy: bool,
        under: bool,
        body: Vec<Node>,
    },
    /// A rule over (`\overline`) or under (`\underline`) its body.
    Line { over: bool, body: Vec<Node> },
    /// A brace grown over or under its body; its scripts go over or under
    /// the brace.
    Brace {
        mark: char,
        under: bool,
        body: Vec<Node>,
    },
    /// `\overset`, `\underset`, `\stackrel`: scripts over and under a base
    /// that keeps the base's class.
    Stack {
        base: Vec<Node>,
        over: Option<Vec<Node>>,
        under: Option<Vec<Node>>,
        class: Option<Class>,
    },
    /// An arrow grown to the text over and under it: `\xrightarrow`.
    Arrow {
        mark: char,
        over: Vec<Node>,
        under: Vec<Node>,
    },
    /// A matrix, an array, cases or aligned equations.
    Array(Box<Array>),
    /// Horizontal space.
    Space(Dim),
    /// The size the rest of the list is set in.
    Style(Level),
    /// The color the rest of the list is drawn in.
    Color(Rgba),
    /// A body drawn in a color.
    Colored { color: Rgba, body: Vec<Node> },
    /// A body spaced as an atom of `class`.
    Class { class: Class, body: Vec<Node> },
    /// A body that takes its room, its width and height as `width` and
    /// `height` say, and draws nothing.
    Phantom {
        body: Vec<Node>,
        width: bool,
        height: bool,
    },
    /// A body drawn with no height or depth.
    Smash(Vec<Node>),
    /// A body in a frame.
    Boxed(Vec<Node>),
    /// A filled rectangle: `\rule`.
    Rule { width: Dim, height: Dim, raise: Dim },
    /// A symbol struck through, where Unicode has no negated form of it.
    Not(Box<Node>),
    /// Source that could not be read, shown as written.
    Error(String),
}

/// What kind of [`Array`] it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayKind {
    /// `matrix` and its delimited kin, `array`.
    Matrix,
    /// `smallmatrix`: set in script size.
    Small,
    /// `cases`, `dcases`, `rcases`: left-aligned columns a quad apart.
    Cases { display: bool },
    /// `aligned`, `align`, `split`: columns aligned right, then left, in
    /// pairs.
    Aligned,
    /// `gathered`, `gather` and lines broken by `\\`: one centered column.
    Gathered,
    /// `\substack`: lines set close.
    Substack,
}

/// How a column sits in its cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnAlign {
    Left,
    Center,
    Right,
}

/// A grid of cells.
#[derive(Debug, Clone, PartialEq)]
pub struct Array {
    pub kind: ArrayKind,
    /// The columns' alignments; the kind's own when empty.
    pub columns: Vec<ColumnAlign>,
    /// The columns a vertical rule follows, as `0` before the first.
    pub column_rules: Vec<usize>,
    pub rows: Vec<Row>,
    pub left: Option<char>,
    pub right: Option<char>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub cells: Vec<Vec<Node>>,
    /// Room added under the row: `\\[…]`.
    pub gap: Option<Dim>,
    /// A rule is drawn above the row.
    pub rule_above: bool,
}

/// Read `source`, LaTeX math without its `$` delimiters.
pub fn parse(source: &str) -> Formula {
    let mut parser = Parser {
        src: source,
        pos: 0,
        variant: Variant::Normal,
        errors: Vec::new(),
    };
    let nodes = parser.top();
    Formula {
        nodes,
        errors: parser.errors,
    }
}

/// What ended a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    End,
    CloseBrace,
    CloseBracket,
    Ampersand,
    Newline,
    EndEnv,
    Right,
    Middle,
}

/// What a list may stop at.
#[derive(Debug, Clone, Copy, Default)]
struct Stops {
    brace: bool,
    bracket: bool,
    cells: bool,
    left: bool,
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    /// The alphabet letters are set in.
    variant: Variant,
    errors: Vec<ParseError>,
}

fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic()
}

impl<'a> Parser<'a> {
    fn error(&mut self, span: Range<usize>, kind: ErrorKind) {
        self.errors.push(ParseError { span, kind });
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    /// Skip whitespace and `%` comments.
    fn skip_space(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.pos += c.len_utf8();
                }
                Some('%') => match self.src[self.pos..].find('\n') {
                    Some(at) => self.pos += at + 1,
                    None => self.pos = self.src.len(),
                },
                _ => return,
            }
        }
    }

    /// The command name starting at `at` (just past its backslash), and
    /// where it ends.
    fn name_at(&self, at: usize) -> (&'a str, usize) {
        let rest = &self.src[at..];
        let letters = rest.find(|c: char| !is_letter(c)).unwrap_or(rest.len());
        if letters > 0 {
            return (&rest[..letters], at + letters);
        }
        match rest.chars().next() {
            Some(c) => (&rest[..c.len_utf8()], at + c.len_utf8()),
            None => ("", at),
        }
    }

    /// The command at the cursor, without consuming it.
    fn peek_command(&self) -> Option<&'a str> {
        let rest = &self.src[self.pos..];
        rest.starts_with('\\').then(|| self.name_at(self.pos + 1).0)
    }

    /// Consume the command at the cursor if it is `name`.
    fn eat_command(&mut self, name: &str) -> bool {
        if self.peek_command() == Some(name) {
            self.pos = self.name_at(self.pos + 1).1;
            true
        } else {
            false
        }
    }

    /// Consume a `*` straight after a command name.
    fn eat_star(&mut self) -> bool {
        self.eat('*')
    }

    fn top(&mut self) -> Vec<Node> {
        let stops = Stops {
            cells: true,
            ..Stops::default()
        };
        let mut rows: Vec<Row> = Vec::new();
        let mut cell = Vec::new();
        loop {
            let (mut nodes, stop) = self.list(stops);
            cell.append(&mut nodes);
            match stop {
                // A stray `&` at the top is dropped: there are no columns.
                Stop::Ampersand => {
                    self.bump();
                }
                Stop::Newline => {
                    let gap = self.row_gap();
                    rows.push(Row {
                        cells: vec![std::mem::take(&mut cell)],
                        gap,
                        rule_above: false,
                    });
                }
                _ => break,
            }
        }
        if rows.is_empty() {
            return cell;
        }
        if !cell.is_empty() {
            rows.push(Row {
                cells: vec![cell],
                ..Row::default()
            });
        }
        vec![Node::Array(Box::new(Array {
            kind: ArrayKind::Gathered,
            columns: Vec::new(),
            column_rules: Vec::new(),
            rows,
            left: None,
            right: None,
        }))]
    }

    /// A list of atoms up to what `stops` lets end it, which is left
    /// unconsumed save for `\right` and `\middle`.
    fn list(&mut self, stops: Stops) -> (Vec<Node>, Stop) {
        let mut out: Vec<Node> = Vec::new();
        // An infix `\over` and its kin: where the numerator ends, and the
        // fraction it makes.
        let mut infix: Option<(usize, Node)> = None;
        let stop = loop {
            self.skip_space();
            let at = self.pos;
            let Some(c) = self.peek() else {
                break Stop::End;
            };
            match c {
                '}' => {
                    if stops.brace {
                        break Stop::CloseBrace;
                    }
                    self.bump();
                    self.error(at..self.pos, ErrorKind::UnopenedGroup);
                    continue;
                }
                ']' if stops.bracket => break Stop::CloseBracket,
                '&' if stops.cells => break Stop::Ampersand,
                '\\' => {
                    let (name, end) = self.name_at(at + 1);
                    match name {
                        "\\" | "cr" | "newline" if stops.cells => break Stop::Newline,
                        "end" if stops.cells => break Stop::EndEnv,
                        "right" if stops.left => {
                            self.pos = end;
                            break Stop::Right;
                        }
                        "middle" if stops.left => {
                            self.pos = end;
                            break Stop::Middle;
                        }
                        "over" | "atop" | "choose" | "brack" | "brace" | "above" => {
                            self.pos = end;
                            let rule = match name {
                                "over" => None,
                                "above" => Some(self.dim()),
                                _ => Some(Dim::em(0.0)),
                            };
                            let (left, right) = match name {
                                "choose" => (Some('('), Some(')')),
                                "brack" => (Some('['), Some(']')),
                                "brace" => (Some('{'), Some('}')),
                                _ => (None, None),
                            };
                            infix = Some((
                                out.len(),
                                Node::Frac {
                                    num: Vec::new(),
                                    den: Vec::new(),
                                    rule,
                                    left,
                                    right,
                                    level: None,
                                },
                            ));
                            continue;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            if let Some(atom) = self.atom(stops) {
                let atom = self.scripts(atom);
                out.push(atom);
            }
        };
        if let Some((split, mut frac)) = infix {
            let den = out.split_off(split);
            if let Node::Frac { num, den: d, .. } = &mut frac {
                *num = out;
                *d = den;
            }
            out = vec![frac];
        }
        (out, stop)
    }

    /// One atom, `None` for something that makes none (a comment-like
    /// command, a stray brace).
    fn atom(&mut self, stops: Stops) -> Option<Node> {
        let at = self.pos;
        let c = self.bump()?;
        Some(match c {
            '{' => Node::Group(self.group_body(at)),
            '\\' => {
                let (name, end) = self.name_at(self.pos);
                self.pos = end;
                if name.is_empty() {
                    return Some(Node::Error("\\".into()));
                }
                return self.command(name, at, stops);
            }
            '^' | '_' => {
                // A script with no base hangs off an empty one.
                self.pos = at;
                Node::Group(Vec::new())
            }
            '\'' => {
                self.pos = at;
                Node::Group(Vec::new())
            }
            '~' => Node::Space(Dim::em(0.333_33)),
            '$' => return None,
            '-' => self.char_node('−'),
            '*' => self.char_node('∗'),
            c => self.char_node(c),
        })
    }

    fn char_node(&self, c: char) -> Node {
        Node::Char {
            c,
            class: symbols::char_class(c),
            variant: self.variant,
        }
    }

    /// The body of a `{` group opened at `at`, through its `}`. The group
    /// keeps the alphabet switches made in it to itself.
    fn group_body(&mut self, at: usize) -> Vec<Node> {
        let variant = self.variant;
        let stops = Stops {
            brace: true,
            ..Stops::default()
        };
        let (nodes, stop) = self.list(stops);
        self.variant = variant;
        if stop == Stop::CloseBrace {
            self.bump();
        } else {
            self.error(at..self.pos, ErrorKind::UnclosedGroup);
        }
        nodes
    }

    /// The argument of a command or script: a group's body, or a single
    /// atom.
    fn arg(&mut self) -> Vec<Node> {
        self.skip_space();
        let at = self.pos;
        match self.peek() {
            Some('{') => {
                self.bump();
                self.group_body(at)
            }
            None | Some('}') | Some('&') | Some('^') | Some('_') => {
                self.error(at..at, ErrorKind::MissingArgument);
                Vec::new()
            }
            Some('\\') if matches!(self.peek_command(), Some("\\" | "end" | "right")) => {
                self.error(at..at, ErrorKind::MissingArgument);
                Vec::new()
            }
            Some(_) => self.atom(Stops::default()).into_iter().collect(),
        }
    }

    /// An argument in a given alphabet.
    fn arg_in(&mut self, variant: Variant) -> Vec<Node> {
        let before = std::mem::replace(&mut self.variant, variant);
        let nodes = self.arg();
        self.variant = before;
        nodes
    }

    /// An optional `[…]` argument.
    fn optional(&mut self) -> Option<Vec<Node>> {
        self.skip_space();
        if !self.eat('[') {
            return None;
        }
        let stops = Stops {
            bracket: true,
            ..Stops::default()
        };
        let (nodes, stop) = self.list(stops);
        if stop == Stop::CloseBracket {
            self.bump();
        }
        Some(nodes)
    }

    /// The raw text of a `{…}` argument, braces balanced, or of a single
    /// character.
    fn raw_arg(&mut self) -> String {
        self.skip_space();
        let at = self.pos;
        if !self.eat('{') {
            return match self.bump() {
                Some('\\') => {
                    let (name, end) = self.name_at(self.pos);
                    self.pos = end;
                    format!("\\{name}")
                }
                Some(c) => c.to_string(),
                None => {
                    self.error(at..at, ErrorKind::MissingArgument);
                    String::new()
                }
            };
        }
        let start = self.pos;
        let mut depth = 1u32;
        while let Some(c) = self.bump() {
            match c {
                '\\' => {
                    self.bump();
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return self.src[start..self.pos - 1].to_string();
                    }
                }
                _ => {}
            }
        }
        self.error(at..self.pos, ErrorKind::UnclosedGroup);
        self.src[start..].to_string()
    }

    /// The argument of `\text` and its kin: text, with `$…$` math in it.
    fn text_arg(&mut self, variant: Variant) -> Vec<Node> {
        let raw = self.raw_arg();
        let mut out = Vec::new();
        let mut text = String::new();
        let mut chars = raw.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            match c {
                '$' => {
                    let rest = &raw[i + 1..];
                    let end = rest.find('$').unwrap_or(rest.len());
                    if !text.is_empty() {
                        out.push(Node::Text {
                            text: std::mem::take(&mut text),
                            variant,
                        });
                    }
                    let inner = parse(&rest[..end]);
                    out.push(Node::Group(inner.nodes));
                    while chars.peek().is_some_and(|&(j, _)| j <= i + end + 1) {
                        chars.next();
                    }
                }
                '\\' => {
                    let rest = &raw[i + 1..];
                    let name_len = rest
                        .find(|c: char| !is_letter(c))
                        .unwrap_or(rest.len())
                        .max(rest.chars().next().map_or(0, char::len_utf8));
                    let name = &rest[..name_len];
                    match name {
                        "{" | "}" | "$" | "%" | "&" | "#" | "_" => text.push_str(name),
                        " " | "," | ";" | "quad" => text.push(' '),
                        "textbackslash" => text.push('\\'),
                        _ => {}
                    }
                    while chars.peek().is_some_and(|&(j, _)| j <= i + name_len) {
                        chars.next();
                    }
                }
                '{' | '}' => {}
                '~' => text.push('\u{a0}'),
                c if c.is_whitespace() => {
                    if !text.ends_with(' ') {
                        text.push(' ');
                    }
                }
                c => text.push(c),
            }
        }
        if !text.is_empty() {
            out.push(Node::Text { text, variant });
        }
        out
    }

    /// A length: `2em`, `-3mu`, `{4pt}`; zero when none is there.
    fn dim(&mut self) -> Dim {
        self.skip_space();
        let braced = self.eat('{');
        self.skip_space();
        let start = self.pos;
        let mut sign = 1.0;
        while let Some(c) = self.peek() {
            match c {
                '-' => sign = -sign,
                '+' => {}
                _ => break,
            }
            self.bump();
        }
        let digits = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',')
        {
            self.bump();
        }
        let amount: f32 = self.src[digits..self.pos]
            .replace(',', ".")
            .parse()
            .unwrap_or(if self.pos == digits { 1.0 } else { 0.0 });
        self.skip_space();
        let unit_at = self.pos;
        let unit = self.src[unit_at..].get(..2).unwrap_or("");
        let (scale, unit) = match unit {
            "em" => (1.0, Unit::Em),
            "ex" => (1.0, Unit::Ex),
            "mu" => (1.0, Unit::Mu),
            "pt" => (0.1, Unit::Em),
            "pc" => (1.2, Unit::Em),
            "in" => (7.227, Unit::Em),
            "cm" => (2.845_3, Unit::Em),
            "mm" => (0.284_53, Unit::Em),
            "bp" => (0.100_38, Unit::Em),
            "px" => (0.1, Unit::Em),
            "dd" => (0.107, Unit::Em),
            "sp" => (0.1 / 65536.0, Unit::Em),
            _ => {
                if braced {
                    self.skip_space();
                    self.eat('}');
                }
                if self.pos == start {
                    return Dim::em(0.0);
                }
                return Dim::em(sign * amount * 0.1);
            }
        };
        self.pos = unit_at + 2;
        if braced {
            self.skip_space();
            self.eat('}');
        }
        Dim {
            amount: sign * amount * scale,
            unit,
        }
    }

    /// Room asked under a row: `[…]` straight after `\\`.
    fn row_gap(&mut self) -> Option<Dim> {
        // Past the `\\` itself.
        self.pos = self.name_at(self.pos + 1).1;
        let save = self.pos;
        self.skip_space();
        if self.eat('[') {
            let dim = self.dim();
            self.skip_space();
            self.eat(']');
            return Some(dim);
        }
        self.pos = save;
        None
    }

    /// The scripts after `base`: `^`, `_`, primes, `\limits`.
    fn scripts(&mut self, base: Node) -> Node {
        let mut sub: Option<Vec<Node>> = None;
        let mut sup: Option<Vec<Node>> = None;
        let mut limits = Limits::Auto;
        loop {
            let save = self.pos;
            self.skip_space();
            let at = self.pos;
            match self.peek() {
                Some('^') => {
                    self.bump();
                    let arg = self.arg();
                    match &mut sup {
                        Some(sup) if !sup.is_empty() && !is_primes(sup) => {
                            self.error(at..self.pos, ErrorKind::DoubleScript);
                            sup.extend(arg);
                        }
                        Some(sup) => sup.extend(arg),
                        None => sup = Some(arg),
                    }
                }
                Some('_') => {
                    self.bump();
                    let arg = self.arg();
                    if let Some(sub) = &mut sub {
                        self.error(at..self.pos, ErrorKind::DoubleScript);
                        sub.extend(arg);
                    } else {
                        sub = Some(arg);
                    }
                }
                Some('\'') => {
                    let mut primes = 0u32;
                    while self.eat('\'') {
                        primes += 1;
                    }
                    let prime = |c| Node::Char {
                        c,
                        class: Class::Ord,
                        variant: Variant::Normal,
                    };
                    let marks = sup.get_or_insert_with(Vec::new);
                    let mut left = primes;
                    while left > 0 {
                        let take = left.min(4);
                        marks.push(prime(match take {
                            1 => '′',
                            2 => '″',
                            3 => '‴',
                            _ => '⁗',
                        }));
                        left -= take;
                    }
                }
                Some('\\') => {
                    if self.eat_command("limits") {
                        limits = Limits::Always;
                    } else if self.eat_command("nolimits") {
                        limits = Limits::Never;
                    } else if self.eat_command("displaylimits") {
                        limits = Limits::Auto;
                    } else {
                        self.pos = save;
                        break;
                    }
                }
                _ => {
                    self.pos = save;
                    break;
                }
            }
        }
        if sub.is_none() && sup.is_none() && limits == Limits::Auto {
            return base;
        }
        Node::Scripts {
            base: Box::new(base),
            sub,
            sup,
            limits,
        }
    }

    /// A delimiter after `\left`, `\right`, `\middle` or a `\big`.
    fn delimiter(&mut self) -> Option<Option<char>> {
        self.skip_space();
        let at = self.pos;
        let found = match self.bump() {
            Some('\\') => {
                let (name, end) = self.name_at(self.pos);
                self.pos = end;
                symbols::delimiter_command(name)
            }
            Some(c) => symbols::delimiter_char(c),
            None => None,
        };
        if found.is_none() {
            self.pos = at;
            self.error(at..at, ErrorKind::BadDelimiter);
        }
        found
    }

    /// `\left` through its `\right`.
    fn fenced(&mut self, at: usize) -> Node {
        let left = self.delimiter().flatten();
        let mut body = Vec::new();
        let stops = Stops {
            left: true,
            cells: false,
            ..Stops::default()
        };
        let right = loop {
            let (mut nodes, stop) = self.list(stops);
            body.append(&mut nodes);
            match stop {
                Stop::Middle => body.push(Node::Middle(self.delimiter().flatten())),
                Stop::Right => break self.delimiter().flatten(),
                _ => {
                    self.error(at..self.pos, ErrorKind::MissingRight);
                    break None;
                }
            }
        };
        Node::Fenced { left, right, body }
    }

    /// A color: a name, `#rrggbb`, a mix `red!40!blue`, or a value in
    /// the model of an optional `[…]` before it.
    fn color(&mut self) -> Option<Rgba> {
        self.skip_space();
        let model = if self.eat('[') {
            let start = self.pos;
            while self.peek().is_some_and(|c| c != ']') {
                self.bump();
            }
            let model = self.src[start..self.pos].trim().to_string();
            self.eat(']');
            Some(model)
        } else {
            None
        };
        let at = self.pos;
        let spec = self.raw_arg();
        let color = parse_color(model.as_deref(), spec.trim());
        if color.is_none() {
            self.error(at..self.pos, ErrorKind::BadColor(spec));
        }
        color
    }

    /// The body of environment `name`, through its `\end`.
    fn environment(&mut self, at: usize) -> Option<Node> {
        let name = self.raw_arg();
        let name = name.trim();
        let (kind, left, right) = match name {
            "matrix" | "array" | "matrix*" => (ArrayKind::Matrix, None, None),
            "pmatrix" | "pmatrix*" => (ArrayKind::Matrix, Some('('), Some(')')),
            "bmatrix" | "bmatrix*" => (ArrayKind::Matrix, Some('['), Some(']')),
            "Bmatrix" | "Bmatrix*" => (ArrayKind::Matrix, Some('{'), Some('}')),
            "vmatrix" | "vmatrix*" => (ArrayKind::Matrix, Some('|'), Some('|')),
            "Vmatrix" | "Vmatrix*" => (ArrayKind::Matrix, Some('‖'), Some('‖')),
            "smallmatrix" => (ArrayKind::Small, None, None),
            "cases" => (ArrayKind::Cases { display: false }, Some('{'), None),
            "dcases" => (ArrayKind::Cases { display: true }, Some('{'), None),
            "rcases" => (ArrayKind::Cases { display: false }, None, Some('}')),
            "drcases" => (ArrayKind::Cases { display: true }, None, Some('}')),
            "aligned" | "align" | "align*" | "split" | "alignat" | "alignat*" | "alignedat"
            | "flalign" | "flalign*" | "eqnarray" | "eqnarray*" => (ArrayKind::Aligned, None, None),
            "gathered" | "gather" | "gather*" | "equation" | "equation*" | "multline"
            | "multline*" => (ArrayKind::Gathered, None, None),
            other => {
                let other = other.to_string();
                self.error(at..self.pos, ErrorKind::UnknownEnvironment(other));
                (ArrayKind::Matrix, None, None)
            }
        };
        let name = name.to_string();
        let mut columns = Vec::new();
        let mut column_rules = Vec::new();
        if name == "array" || name.ends_with("matrix*") {
            let spec = if name == "array" {
                self.raw_arg()
            } else {
                self.skip_space();
                if self.eat('[') {
                    let start = self.pos;
                    while self.peek().is_some_and(|c| c != ']') {
                        self.bump();
                    }
                    let spec = self.src[start..self.pos].to_string();
                    self.eat(']');
                    spec
                } else {
                    String::new()
                }
            };
            for c in spec.chars() {
                match c {
                    'l' => columns.push(ColumnAlign::Left),
                    'c' => columns.push(ColumnAlign::Center),
                    'r' => columns.push(ColumnAlign::Right),
                    '|' => column_rules.push(columns.len()),
                    _ => {}
                }
            }
        }
        if name.starts_with("alignat") || name == "alignedat" {
            self.raw_arg();
        }
        let rows = self.rows(false);
        // The `\end` the rows stopped at.
        if self.eat_command("end") {
            let end_at = self.pos;
            let ended = self.raw_arg();
            if ended.trim() != name {
                self.error(end_at..self.pos, ErrorKind::MismatchedEnd(ended));
            }
        } else {
            self.error(at..self.pos, ErrorKind::UnendedEnvironment(name));
        }
        Some(Node::Array(Box::new(Array {
            kind,
            columns,
            column_rules,
            rows,
            left,
            right,
        })))
    }

    /// Rows of cells, up to an `\end` or the end of the source.
    fn rows(&mut self, brace: bool) -> Vec<Row> {
        let stops = Stops {
            cells: true,
            brace,
            ..Stops::default()
        };
        let mut rows = Vec::new();
        let mut row = Row::default();
        loop {
            if row.cells.is_empty() {
                row.rule_above |= self.rules();
            }
            let (cell, stop) = self.list(stops);
            row.cells.push(cell);
            match stop {
                Stop::Ampersand => {
                    self.bump();
                }
                Stop::Newline => {
                    row.gap = self.row_gap();
                    rows.push(std::mem::take(&mut row));
                }
                _ => {
                    let empty = row.cells.len() == 1 && row.cells[0].is_empty();
                    if !empty {
                        rows.push(row);
                    } else if row.rule_above {
                        // A rule under the last row.
                        rows.push(Row {
                            cells: Vec::new(),
                            gap: None,
                            rule_above: true,
                        });
                    }
                    break;
                }
            }
        }
        rows
    }

    /// Whether `\hline`s (or `\hdashline`s) come next, consuming them.
    fn rules(&mut self) -> bool {
        let mut any = false;
        loop {
            self.skip_space();
            if self.eat_command("hline") || self.eat_command("hdashline") {
                any = true;
            } else {
                return any;
            }
        }
    }

    /// The node `\name` makes; its backslash started at `at`.
    fn command(&mut self, name: &'a str, at: usize, stops: Stops) -> Option<Node> {
        if let Some((c, class)) = symbols::symbol(name) {
            // The arrows amsmath pads with thick space.
            if matches!(name, "implies" | "impliedby" | "iff") {
                return Some(Node::Group(vec![
                    Node::Space(Dim {
                        amount: 5.0,
                        unit: Unit::Mu,
                    }),
                    Node::Char {
                        c,
                        class,
                        variant: Variant::Normal,
                    },
                    Node::Space(Dim {
                        amount: 5.0,
                        unit: Unit::Mu,
                    }),
                ]))
                .map(|group| Node::Class {
                    class: Class::Rel,
                    body: vec![group],
                });
            }
            let variant = if c.is_ascii_alphanumeric() || is_greek(c) {
                self.variant
            } else {
                Variant::Normal
            };
            return Some(Node::Char { c, class, variant });
        }
        if let Some((text, limits)) = symbols::operator_name(name) {
            return Some(Node::OpName {
                name: text.into(),
                limits,
            });
        }
        if let Some(em) = symbols::space(name) {
            return Some(Node::Space(Dim::em(em)));
        }
        if let Some(spec) = symbols::accent(name) {
            return Some(Node::Accent {
                mark: spec.mark,
                stretchy: spec.stretchy,
                under: spec.under,
                body: self.arg(),
            });
        }
        if let Some((mark, under)) = symbols::brace(name) {
            return Some(Node::Brace {
                mark,
                under,
                body: self.arg(),
            });
        }
        if let Some(mark) = symbols::extensible_arrow(name) {
            let under = self.optional().unwrap_or_default();
            let over = self.arg();
            return Some(Node::Arrow { mark, over, under });
        }
        let variant = |v| Some(v);
        let alphabet = match name {
            "mathrm" | "mathup" | "rm" | "textup" => variant(Variant::Upright),
            "mathit" | "it" => variant(Variant::Italic),
            "mathbf" | "bf" | "mathbfup" => variant(Variant::Bold),
            "boldsymbol" | "bm" | "mathbfit" => variant(Variant::BoldItalic),
            "mathcal" | "mathscr" | "cal" => variant(Variant::Script),
            "mathbfcal" | "mathbfscr" => variant(Variant::BoldScript),
            "mathfrak" => variant(Variant::Fraktur),
            "mathbffrak" => variant(Variant::BoldFraktur),
            "mathbb" | "Bbb" => variant(Variant::DoubleStruck),
            "mathsf" | "sf" | "mathsfup" => variant(Variant::Sans),
            "mathbfsf" | "mathsfbf" => variant(Variant::SansBold),
            "mathsfit" => variant(Variant::SansItalic),
            "mathbfsfit" => variant(Variant::SansBoldItalic),
            "mathtt" | "tt" => variant(Variant::Mono),
            "mathnormal" => variant(Variant::Normal),
            _ => None,
        };
        if let Some(alphabet) = alphabet {
            // The old switches restyle the rest of their group.
            if matches!(name, "rm" | "it" | "bf" | "cal" | "sf" | "tt") {
                self.variant = alphabet;
                return None;
            }
            return Some(Node::Group(self.arg_in(alphabet)));
        }
        let text = match name {
            "text" | "textrm" | "textnormal" | "mbox" | "hbox" | "textup" | "textmd" => {
                Some(Variant::Upright)
            }
            "textbf" => Some(Variant::Bold),
            "textit" | "emph" | "textsl" => Some(Variant::Italic),
            "textsf" => Some(Variant::Sans),
            "texttt" => Some(Variant::Mono),
            _ => None,
        };
        if let Some(variant) = text {
            return Some(Node::Group(self.text_arg(variant)));
        }
        let class = match name {
            "mathord" => Some(Class::Ord),
            "mathop" => Some(Class::Op),
            "mathbin" => Some(Class::Bin),
            "mathrel" => Some(Class::Rel),
            "mathopen" => Some(Class::Open),
            "mathclose" => Some(Class::Close),
            "mathpunct" => Some(Class::Punct),
            "mathinner" => Some(Class::Inner),
            _ => None,
        };
        if let Some(class) = class {
            return Some(Node::Class {
                class,
                body: self.arg(),
            });
        }
        let big = match name {
            "big" | "bigl" | "bigr" | "bigm" => Some(1),
            "Big" | "Bigl" | "Bigr" | "Bigm" => Some(2),
            "bigg" | "biggl" | "biggr" | "biggm" => Some(3),
            "Bigg" | "Biggl" | "Biggr" | "Biggm" => Some(4),
            _ => None,
        };
        if let Some(size) = big {
            let class = match name.as_bytes().last() {
                Some(b'l') => Class::Open,
                Some(b'r') => Class::Close,
                Some(b'm') => Class::Rel,
                _ => Class::Ord,
            };
            let c = self.delimiter().flatten();
            return Some(Node::Delim { c, size, class });
        }
        Some(match name {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let level = match name {
                    "dfrac" | "cfrac" => Some(Level::Display),
                    "tfrac" => Some(Level::Text),
                    _ => None,
                };
                let num = self.arg();
                let den = self.arg();
                Node::Frac {
                    num,
                    den,
                    rule: None,
                    left: None,
                    right: None,
                    level,
                }
            }
            "binom" | "dbinom" | "tbinom" => {
                let level = match name {
                    "dbinom" => Some(Level::Display),
                    "tbinom" => Some(Level::Text),
                    _ => None,
                };
                let num = self.arg();
                let den = self.arg();
                Node::Frac {
                    num,
                    den,
                    rule: Some(Dim::em(0.0)),
                    left: Some('('),
                    right: Some(')'),
                    level,
                }
            }
            "genfrac" => {
                let left = symbol_delim(&self.raw_arg());
                let right = symbol_delim(&self.raw_arg());
                let thickness = self.raw_arg();
                let rule = (!thickness.trim().is_empty()).then(|| {
                    let mut inner = Parser {
                        src: &thickness,
                        pos: 0,
                        variant: Variant::Normal,
                        errors: Vec::new(),
                    };
                    inner.dim()
                });
                let level = match self.raw_arg().trim() {
                    "0" => Some(Level::Display),
                    "1" => Some(Level::Text),
                    "2" => Some(Level::Script),
                    "3" => Some(Level::ScriptScript),
                    _ => None,
                };
                let num = self.arg();
                let den = self.arg();
                Node::Frac {
                    num,
                    den,
                    rule,
                    left,
                    right,
                    level,
                }
            }
            "sqrt" => {
                let index = self.optional();
                Node::Root {
                    index,
                    body: self.arg(),
                }
            }
            "root" => {
                // `\root n \of x`.
                let stops = Stops::default();
                let mut index = Vec::new();
                loop {
                    self.skip_space();
                    if self.peek().is_none() || self.eat_command("of") {
                        break;
                    }
                    if let Some(atom) = self.atom(stops) {
                        index.push(atom);
                    }
                }
                Node::Root {
                    index: Some(index),
                    body: self.arg(),
                }
            }
            "left" => self.fenced(at),
            "right" | "middle" => {
                self.error(at..self.pos, ErrorKind::StrayDelimiter);
                self.delimiter();
                return None;
            }
            "overline" | "underline" => Node::Line {
                over: name == "overline",
                body: self.arg(),
            },
            "overset" | "underset" | "stackrel" => {
                let script = self.arg();
                let base = self.arg();
                let class = (name == "stackrel").then_some(Class::Rel);
                if name == "underset" {
                    Node::Stack {
                        base,
                        over: None,
                        under: Some(script),
                        class,
                    }
                } else {
                    Node::Stack {
                        base,
                        over: Some(script),
                        under: None,
                        class,
                    }
                }
            }
            "operatorname" | "operatornamewithlimits" => {
                let limits = self.eat_star() || name == "operatornamewithlimits";
                let raw = self.raw_arg();
                let name: String = raw
                    .replace("\\,", " ")
                    .replace("\\ ", " ")
                    .chars()
                    .filter(|&c| c != '{' && c != '}' && c != '\\')
                    .collect();
                Node::OpName { name, limits }
            }
            "displaystyle" => Node::Style(Level::Display),
            "textstyle" => Node::Style(Level::Text),
            "scriptstyle" => Node::Style(Level::Script),
            "scriptscriptstyle" => Node::Style(Level::ScriptScript),
            "color" => Node::Color(self.color()?),
            "textcolor" => {
                let color = self.color();
                let body = self.arg();
                match color {
                    Some(color) => Node::Colored { color, body },
                    None => Node::Group(body),
                }
            }
            "phantom" => Node::Phantom {
                body: self.arg(),
                width: true,
                height: true,
            },
            "hphantom" => Node::Phantom {
                body: self.arg(),
                width: true,
                height: false,
            },
            "vphantom" => Node::Phantom {
                body: self.arg(),
                width: false,
                height: true,
            },
            "mathstrut" | "strut" => Node::Phantom {
                body: vec![Node::Char {
                    c: '(',
                    class: Class::Open,
                    variant: Variant::Normal,
                }],
                width: false,
                height: true,
            },
            "smash" => {
                self.optional();
                Node::Smash(self.arg())
            }
            "boxed" | "fbox" | "framebox" => Node::Boxed(self.arg()),
            "rule" => {
                self.skip_space();
                let raise = if self.eat('[') {
                    let d = self.dim();
                    self.skip_space();
                    self.eat(']');
                    d
                } else {
                    Dim::em(0.0)
                };
                let width = self.dim();
                let height = self.dim();
                Node::Rule {
                    width,
                    height,
                    raise,
                }
            }
            "hspace" | "hskip" | "kern" | "mkern" | "mskip" | "mspace" | "hspace*" => {
                self.eat_star();
                Node::Space(self.dim())
            }
            "not" => {
                self.skip_space();
                let next = self.atom(stops)?;
                match next {
                    Node::Char { c, class, variant } => match symbols::negated(c) {
                        Some(c) => Node::Char { c, class, variant },
                        None => Node::Not(Box::new(Node::Char { c, class, variant })),
                    },
                    other => Node::Not(Box::new(other)),
                }
            }
            "pmod" | "pod" | "mod" | "bmod" => {
                let space = |mu: f32| {
                    Node::Space(Dim {
                        amount: mu,
                        unit: Unit::Mu,
                    })
                };
                if name == "bmod" {
                    return Some(Node::Class {
                        class: Class::Bin,
                        body: vec![Node::OpName {
                            name: "mod".into(),
                            limits: false,
                        }],
                    });
                }
                let arg = self.arg();
                let open = |c| Node::Char {
                    c,
                    class: if c == '(' { Class::Open } else { Class::Close },
                    variant: Variant::Normal,
                };
                let mut body = vec![space(if name == "mod" { 12.0 } else { 8.0 })];
                if name != "mod" {
                    body.push(open('('));
                }
                if name != "pod" {
                    body.push(Node::Text {
                        text: "mod".into(),
                        variant: Variant::Upright,
                    });
                    body.push(space(6.0));
                }
                body.push(Node::Group(arg));
                if name != "mod" {
                    body.push(open(')'));
                }
                Node::Group(body)
            }
            "substack" | "subarray" => {
                if name == "subarray" {
                    self.raw_arg();
                }
                self.skip_space();
                let open = self.pos;
                if !self.eat('{') {
                    self.error(open..open, ErrorKind::MissingArgument);
                    return None;
                }
                let rows = self.rows(true);
                self.skip_space();
                if !self.eat('}') {
                    self.error(open..self.pos, ErrorKind::UnclosedGroup);
                }
                Node::Array(Box::new(Array {
                    kind: ArrayKind::Substack,
                    columns: Vec::new(),
                    column_rules: Vec::new(),
                    rows,
                    left: None,
                    right: None,
                }))
            }
            "begin" => return self.environment(at),
            "end" => {
                let ended = self.raw_arg();
                self.error(at..self.pos, ErrorKind::MismatchedEnd(ended));
                return None;
            }
            "ensuremath" => Node::Group(self.arg()),
            "label" | "tag" | "tag*" | "eqref" | "ref" => {
                self.eat_star();
                self.raw_arg();
                return None;
            }
            "nonumber" | "notag" | "limits" | "nolimits" | "displaylimits" | "relax"
            | "allowbreak" | "nobreak" | "hfill" | "hline" | "hdashline" | "noindent"
            | "centering" => return None,
            "\\" | "cr" | "newline" => return None,
            _ => {
                let span = at..self.pos;
                self.error(span, ErrorKind::UnknownCommand(name.to_string()));
                Node::Error(format!("\\{name}"))
            }
        })
    }
}

/// Whether a superscript holds primes alone, which a `^` after them joins.
fn is_primes(nodes: &[Node]) -> bool {
    nodes.iter().all(|n| {
        matches!(
            n,
            Node::Char {
                c: '′' | '″' | '‴' | '⁗',
                ..
            }
        )
    })
}

fn is_greek(c: char) -> bool {
    matches!(c, 'Α'..='ω' | 'ϑ' | 'ϕ' | 'ϖ' | 'ϰ' | 'ϱ' | 'ϵ')
}

/// The delimiter a `\genfrac` argument names.
fn symbol_delim(raw: &str) -> Option<char> {
    let raw = raw.trim();
    if let Some(name) = raw.strip_prefix('\\') {
        return symbols::delimiter_command(name).flatten();
    }
    raw.chars()
        .next()
        .and_then(symbols::delimiter_char)
        .flatten()
}

/// The color `spec` names in `model` (`HTML`, `rgb`, `RGB`, `gray`), or
/// as a name, a `#rrggbb` value or an `xcolor` mix when there is none.
pub(crate) fn parse_color(model: Option<&str>, spec: &str) -> Option<Rgba> {
    let rgb = |r: f32, g: f32, b: f32| {
        viso_ui::Srgb {
            r: r.clamp(0.0, 1.0),
            g: g.clamp(0.0, 1.0),
            b: b.clamp(0.0, 1.0),
            a: 1.0,
        }
        .into_linear_straight()
    };
    let numbers = |spec: &str| -> Option<Vec<f32>> {
        spec.split(',')
            .map(|v| v.trim().parse::<f32>().ok())
            .collect()
    };
    let hex = |spec: &str| -> Option<Rgba> {
        let spec = spec.trim_start_matches('#');
        let byte = |i: usize| u8::from_str_radix(spec.get(i..i + 2)?, 16).ok();
        match spec.len() {
            6 => Some(rgb(
                f32::from(byte(0)?) / 255.0,
                f32::from(byte(2)?) / 255.0,
                f32::from(byte(4)?) / 255.0,
            )),
            3 => {
                let nib = |i: usize| u8::from_str_radix(spec.get(i..i + 1)?, 16).ok();
                Some(rgb(
                    f32::from(nib(0)? * 17) / 255.0,
                    f32::from(nib(1)? * 17) / 255.0,
                    f32::from(nib(2)? * 17) / 255.0,
                ))
            }
            _ => None,
        }
    };
    match model {
        Some("HTML") | Some("html") => return hex(spec),
        Some("rgb") => {
            let v = numbers(spec)?;
            return (v.len() == 3).then(|| rgb(v[0], v[1], v[2]));
        }
        Some("RGB") => {
            let v = numbers(spec)?;
            return (v.len() == 3).then(|| rgb(v[0] / 255.0, v[1] / 255.0, v[2] / 255.0));
        }
        Some("gray") => {
            let v = numbers(spec)?;
            return (v.len() == 1).then(|| rgb(v[0], v[0], v[0]));
        }
        Some(_) => return None,
        None => {}
    }
    if spec.starts_with('#') {
        return hex(spec);
    }
    // `a!p!b`: p percent of a and the rest of b, white when no b.
    let mut parts = spec.split('!');
    let first = parts.next()?.trim();
    let mut color = srgb_named(first)?;
    while let Some(percent) = parts.next() {
        let p = percent.trim().parse::<f32>().ok()? / 100.0;
        let other = match parts.next() {
            Some(name) => srgb_named(name.trim())?,
            None => [1.0, 1.0, 1.0],
        };
        for i in 0..3 {
            color[i] = color[i] * p + other[i] * (1.0 - p);
        }
    }
    Some(rgb(color[0], color[1], color[2]))
}

fn srgb_named(name: &str) -> Option<[f32; 3]> {
    let [r, g, b] = symbols::named_color(name)?;
    Some([
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    ])
}
