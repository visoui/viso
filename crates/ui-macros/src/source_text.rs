//! An inline macro body as DSL source text, with the Rust span of each token.
//!
//! The body's tokens are laid back out as text: two tokens that touch in the
//! invoking file touch in the text, two on different lines are a line break
//! apart and any others one space, so the DSL lexer and parser see what the
//! author wrote (`#fff`, `12px`, `a::b`, an item ending at its line) and not the
//! token stream's own spacing. A doc comment, which reaches a macro as a
//! `#[doc = "…"]` attribute, is laid back out as the `///` or `//!` comment it
//! was. Every token remembers its byte range in that text, so a
//! diagnostic's offset maps back to the Rust token it points at.

use proc_macro::{Delimiter, Span, TokenStream, TokenTree};
use viso_dsl::syntax::TextSize;

pub struct SourceText {
    pub text: String,
    /// `(start, end, span)` per token, ascending and disjoint.
    tokens: Vec<(u32, u32, Span)>,
}

impl SourceText {
    pub fn new(body: TokenStream) -> Self {
        let mut source = Self {
            text: String::new(),
            tokens: Vec::new(),
        };
        let mut last = None;
        source.push_stream(body, &mut last);
        source
    }

    fn push_stream(&mut self, stream: TokenStream, last: &mut Option<Span>) {
        let trees: Vec<TokenTree> = stream.into_iter().collect();
        let mut at = 0;
        while at < trees.len() {
            if let Some((comment, span, taken)) = doc_comment(&trees[at..]) {
                self.push(&comment, span, last);
                // A doc comment runs to the end of its line.
                self.text.push('\n');
                at += taken;
                continue;
            }
            let tree = trees[at].clone();
            at += 1;
            match tree {
                TokenTree::Group(group) => {
                    let (open, close) = match group.delimiter() {
                        Delimiter::Brace => ("{", "}"),
                        Delimiter::Bracket => ("[", "]"),
                        Delimiter::Parenthesis => ("(", ")"),
                        Delimiter::None => ("", ""),
                    };
                    if !open.is_empty() {
                        self.push(open, group.span_open(), last);
                    }
                    self.push_stream(group.stream(), last);
                    if !close.is_empty() {
                        self.push(close, group.span_close(), last);
                    }
                }
                TokenTree::Ident(ident) => self.push(&ident.to_string(), ident.span(), last),
                TokenTree::Punct(punct) => {
                    let mut utf8 = [0; 4];
                    self.push(punct.as_char().encode_utf8(&mut utf8), punct.span(), last)
                }
                TokenTree::Literal(literal) => {
                    self.push(&literal.to_string(), literal.span(), last)
                }
            }
        }
    }

    fn push(&mut self, token: &str, span: Span, last: &mut Option<Span>) {
        if let Some(previous) = *last
            && !touches(previous, span)
        {
            let broken = previous.end().line() != span.start().line();
            self.text.push(if broken { '\n' } else { ' ' });
        }
        let start = self.text.len() as u32;
        self.text.push_str(token);
        self.tokens.push((start, self.text.len() as u32, span));
        *last = Some(span);
    }

    /// The span of the token at `offset`, else of the first token after it, else
    /// of the last token.
    pub fn span_at(&self, offset: TextSize) -> proc_macro2::Span {
        let offset = offset.to_u32();
        let after = self.tokens.partition_point(|&(_, end, _)| end <= offset);
        self.tokens
            .get(after)
            .or_else(|| self.tokens.last())
            .map_or_else(proc_macro2::Span::call_site, |&(_, _, span)| span.into())
    }
}

fn touches(previous: Span, next: Span) -> bool {
    let (end, start) = (previous.end(), next.start());
    end.line() == start.line() && end.column() == start.column()
}

/// The doc comment `trees` start with, in the form the compiler hands a macro
/// one (`#[doc = "…"]`, `#![doc = "…"]` for an inner one): its `///` or `//!`
/// source text, one line per line of the comment, its span, and how many
/// trees it takes.
fn doc_comment(trees: &[TokenTree]) -> Option<(String, Span, usize)> {
    let TokenTree::Punct(pound) = trees.first()? else {
        return None;
    };
    if pound.as_char() != '#' {
        return None;
    }
    let (prefix, at) = match trees.get(1)? {
        TokenTree::Punct(bang) if bang.as_char() == '!' => ("//!", 2),
        _ => ("///", 1),
    };
    let TokenTree::Group(group) = trees.get(at)? else {
        return None;
    };
    if group.delimiter() != Delimiter::Bracket {
        return None;
    }
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    let [
        TokenTree::Ident(doc),
        TokenTree::Punct(eq),
        TokenTree::Literal(text),
    ] = inner.as_slice()
    else {
        return None;
    };
    if doc.to_string() != "doc" || eq.as_char() != '=' {
        return None;
    }
    let text = string_value(&text.to_string())?;
    let comment = text
        .split('\n')
        .map(|line| format!("{prefix}{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    Some((comment, pound.span(), at + 1))
}

/// The value of the string literal `literal` as Rust writes it: raw (`r"…"`,
/// `r#"…"#`) or quoted with the escapes `char::escape_debug` writes; `None`
/// for any other form.
fn string_value(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let body = raw.get(hashes..raw.len().checked_sub(hashes)?)?;
        return Some(body.strip_prefix('"')?.strip_suffix('"')?.to_owned());
    }
    let body = literal.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'u' => {
                let rest = chars.as_str().strip_prefix('{')?;
                let close = rest.find('}')?;
                out.push(char::from_u32(
                    u32::from_str_radix(&rest[..close], 16).ok()?,
                )?);
                chars = rest[close + 1..].chars();
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::string_value;

    #[test]
    fn a_doc_literal_reads_back_as_its_text() {
        assert_eq!(string_value(r#"" A view.""#).as_deref(), Some(" A view."));
        assert_eq!(
            string_value(r#"" Its \"name\", \'k\' \\ \u{1f600}\n next""#).as_deref(),
            Some(" Its \"name\", 'k' \\ \u{1f600}\n next")
        );
        assert_eq!(string_value(r#"r" raw""#).as_deref(), Some(" raw"));
        assert_eq!(
            string_value(r###"r##" a "#quoted"# b"##"###).as_deref(),
            Some(r##" a "#quoted"# b"##)
        );
        assert_eq!(string_value(r#"" bad \q""#), None);
        assert_eq!(string_value("ident"), None);
    }
}
