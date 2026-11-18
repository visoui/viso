//! POSIX shell, Bash and Zsh.
//!
//! A command's first word is its name; a word before `=` is a variable set;
//! `-x` and `--name` are options. Quotes run over lines, and a here-document
//! runs to its terminator, whose 16-bit hash the state carries so a line is
//! known to close it without the word itself.

use super::family::{Out, utf8_len};
use crate::highlight::{Token, TokenKind};

const NORMAL: u32 = 0;
const SINGLE: u32 = 1;
const DOUBLE: u32 = 2;
/// Inside a here-document; the terminator's hash above, and whether tabs
/// before it are stripped.
const HEREDOC: u32 = 3;
const STRIP: u32 = 4;

const KEYWORDS: &[&[u8]] = &[
    b"if",
    b"then",
    b"else",
    b"elif",
    b"fi",
    b"for",
    b"while",
    b"until",
    b"do",
    b"done",
    b"case",
    b"esac",
    b"in",
    b"function",
    b"select",
    b"time",
    b"coproc",
    b"return",
    b"break",
    b"continue",
    b"exit",
    b"local",
    b"export",
    b"readonly",
    b"declare",
    b"typeset",
    b"unset",
    b"shift",
    b"source",
    b"alias",
    b"let",
    b"eval",
    b"exec",
    b"trap",
    b"set",
];

/// The 16-bit hash of a here-document's terminator.
fn term_hash(word: &[u8]) -> u32 {
    word.iter().fold(0x811c_9dc5u32, |h, &c| {
        (h ^ u32::from(c)).wrapping_mul(0x0100_0193)
    }) & 0xffff
}

struct Sh<'a, 'o> {
    b: &'a [u8],
    end: usize,
    i: usize,
    o: Out<'o>,
    /// Whether the next word is a command's name.
    command: bool,
    /// A here-document opened on this line, its hash and strip flag.
    heredoc: Option<(u32, bool)>,
    /// Whether the next word is the variable a `for` sets.
    loop_var: bool,
}

/// Lexes a line of shell from `state` into `out`.
pub(crate) fn lex(state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut l = Sh {
        b,
        end: b.len(),
        i: 0,
        o: Out { v: out, at: 0 },
        command: true,
        heredoc: None,
        loop_var: false,
    };
    match state & 7 {
        HEREDOC => {
            let strip = state & (STRIP << 3) != 0;
            let mut word = b;
            if strip {
                while let [b'\t', rest @ ..] = word {
                    word = rest;
                }
            }
            if term_hash(word) == state >> 16 && !word.is_empty() {
                l.o.to(b.len(), TokenKind::Keyword);
                return NORMAL;
            }
            l.o.to(b.len(), TokenKind::String);
            return state;
        }
        SINGLE if !l.single() => return SINGLE,
        DOUBLE if !l.double() => return DOUBLE,
        _ => {}
    }
    l.code()
}

impl Sh<'_, '_> {
    fn emit(&mut self, end: usize, kind: TokenKind) {
        self.o.to(end, kind);
        self.i = end;
    }

    fn word_char(c: u8) -> bool {
        !matches!(
            c,
            b' ' | b'\t'
                | b'\r'
                | b';'
                | b'&'
                | b'|'
                | b'('
                | b')'
                | b'<'
                | b'>'
                | b'"'
                | b'\''
                | b'`'
                | b'$'
        )
    }

    /// Lexes code to the line's end.
    fn code(&mut self) -> u32 {
        while self.i < self.end {
            let c = self.b[self.i];
            match c {
                b' ' | b'\t' | b'\r' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Text);
                }
                b'#' => {
                    self.emit(self.end, TokenKind::Comment);
                }
                b'\'' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::String);
                    if !self.single() {
                        return SINGLE;
                    }
                    self.command = false;
                }
                b'"' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::String);
                    if !self.double() {
                        return DOUBLE;
                    }
                    self.command = false;
                }
                b'$' => {
                    self.dollar();
                    self.command = false;
                }
                b'`' => {
                    let close = self.b[self.i + 1..self.end]
                        .iter()
                        .position(|&x| x == b'`')
                        .map_or(self.end, |p| self.i + 2 + p);
                    self.emit(close, TokenKind::Macro);
                }
                b'\\' => {
                    let n = self.b.get(self.i + 1).map_or(0, |&c| utf8_len(c));
                    self.emit((self.i + 1 + n).min(self.end), TokenKind::Escape);
                }
                b'<' if self.b[self.i..].starts_with(b"<<")
                    && !self.b[self.i..].starts_with(b"<<<") =>
                {
                    self.heredoc_open();
                }
                b';' | b'&' | b'|' | b'(' | b')' | b'{' | b'}' | b'!' => {
                    let kind = if matches!(c, b'(' | b')' | b'{' | b'}') {
                        TokenKind::Bracket
                    } else {
                        TokenKind::Operator
                    };
                    let i = self.i + 1;
                    self.emit(i, kind);
                    self.command = c != b')';
                }
                b'<' | b'>' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Operator);
                }
                _ => self.word(),
            }
        }
        match self.heredoc {
            Some((h, strip)) => HEREDOC | if strip { STRIP << 3 } else { 0 } | (h << 16),
            None => NORMAL,
        }
    }

    /// A plain word at the cursor.
    fn word(&mut self) {
        let start = self.i;
        let mut e = start;
        while e < self.end && Self::word_char(self.b[e]) {
            if self.b[e] == b'=' && e > start {
                break;
            }
            e += utf8_len(self.b[e]);
        }
        let e = e.min(self.end).max(start + 1);
        let w = &self.b[start..e];
        let assign = e < self.end
            && self.b[e] == b'='
            && w.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
            && !w[0].is_ascii_digit();
        let kind = if assign {
            TokenKind::Variable
        } else if (self.command || w == b"in") && KEYWORDS.contains(&w) {
            TokenKind::Keyword
        } else if self.loop_var {
            TokenKind::Variable
        } else if w == b"[[" || w == b"]]" || w == b"[" || w == b"]" {
            TokenKind::Bracket
        } else if w[0] == b'-' && w.len() > 1 {
            TokenKind::Parameter
        } else if w.iter().all(u8::is_ascii_digit) {
            TokenKind::Number
        } else if self.command {
            TokenKind::Function
        } else {
            TokenKind::Text
        };
        self.emit(e, kind);
        self.loop_var = kind == TokenKind::Keyword && matches!(w, b"for" | b"select");
        if assign {
            let i = self.i + 1;
            self.emit(i, TokenKind::Operator);
            self.command = false;
        } else {
            // After a keyword that starts a block or a clause, a command.
            self.command = kind == TokenKind::Keyword
                && matches!(
                    w,
                    b"then"
                        | b"else"
                        | b"elif"
                        | b"do"
                        | b"if"
                        | b"while"
                        | b"until"
                        | b"time"
                        | b"exec"
                        | b"eval"
                );
        }
    }

    /// `$name`, `${…}`, `$(…)`, `$'…'` at the cursor.
    fn dollar(&mut self) {
        let n = if self.i + 1 < self.end {
            self.b[self.i + 1]
        } else {
            0
        };
        match n {
            b'{' => {
                let close = self.b[self.i..self.end]
                    .iter()
                    .position(|&x| x == b'}')
                    .map_or(self.end, |p| self.i + p + 1);
                self.emit(close, TokenKind::Variable);
            }
            b'(' => {
                // `$((…))` is arithmetic, `$(…)` a command.
                let arithmetic = self.b.get(self.i + 2) == Some(&b'(');
                let i = self.i + 2 + usize::from(arithmetic);
                self.emit(i, TokenKind::Escape);
                self.command = !arithmetic;
            }
            b'\'' => {
                let mut j = self.i + 2;
                while j < self.end && self.b[j] != b'\'' {
                    j += if self.b[j] == b'\\' { 2 } else { 1 };
                }
                self.emit((j + 1).min(self.end), TokenKind::String);
            }
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let mut e = self.i + 1;
                while e < self.end && (self.b[e].is_ascii_alphanumeric() || self.b[e] == b'_') {
                    e += 1;
                }
                self.emit(e, TokenKind::Variable);
            }
            b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!' => {
                let i = self.i + 2;
                self.emit(i, TokenKind::Variable);
            }
            _ => {
                let i = self.i + 1;
                self.emit(i, TokenKind::Text);
            }
        }
    }

    /// `<<word`, `<<-word`, `<<'word'` at the cursor.
    fn heredoc_open(&mut self) {
        let mut j = self.i + 2;
        let strip = j < self.end && self.b[j] == b'-';
        if strip {
            j += 1;
        }
        self.emit(j, TokenKind::Operator);
        while j < self.end && self.b[j] == b' ' {
            j += 1;
        }
        let quote = (j < self.end && matches!(self.b[j], b'\'' | b'"')).then(|| self.b[j]);
        let start = j + usize::from(quote.is_some());
        let mut e = start;
        while e < self.end
            && (Some(self.b[e]) != quote)
            && (quote.is_some() || Self::word_char(self.b[e]))
        {
            e += 1;
        }
        if e > start {
            self.heredoc = Some((term_hash(&self.b[start..e]), strip));
        }
        let e = (e + usize::from(quote.is_some() && e < self.end)).min(self.end);
        self.emit(j, TokenKind::Text);
        self.emit(e, TokenKind::Constant);
    }

    /// The rest of a single-quoted string; false when it runs past the
    /// line.
    fn single(&mut self) -> bool {
        match self.b[self.i..self.end].iter().position(|&c| c == b'\'') {
            Some(p) => {
                let i = self.i + p + 1;
                self.emit(i, TokenKind::String);
                true
            }
            None => {
                self.emit(self.end, TokenKind::String);
                false
            }
        }
    }

    /// The rest of a double-quoted string; false when it runs past the
    /// line.
    fn double(&mut self) -> bool {
        while self.i < self.end {
            let c = self.b[self.i];
            match c {
                b'"' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::String);
                    return true;
                }
                b'\\' => {
                    let e = (self.i + 1 + self.b.get(self.i + 1).map_or(0, |&c| utf8_len(c)))
                        .min(self.end);
                    self.emit(e, TokenKind::Escape);
                }
                b'$' => {
                    let n = self.b.get(self.i + 1).copied().unwrap_or(0);
                    if n == b'(' {
                        // A command inside: to its close, if on this line.
                        let close = self.b[self.i..self.end]
                            .iter()
                            .position(|&x| x == b')')
                            .map_or(self.end, |p| self.i + p + 1);
                        self.emit(close, TokenKind::Macro);
                    } else if n == b'{'
                        || n.is_ascii_alphanumeric()
                        || n == b'_'
                        || b"@*#?-$!".contains(&n)
                    {
                        self.dollar();
                    } else {
                        let i = self.i + 1;
                        self.emit(i, TokenKind::String);
                    }
                }
                b'`' => {
                    let close = self.b[self.i + 1..self.end]
                        .iter()
                        .position(|&x| x == b'`')
                        .map_or(self.end, |p| self.i + 2 + p);
                    self.emit(close, TokenKind::Macro);
                }
                _ => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::String);
                }
            }
        }
        false
    }
}
