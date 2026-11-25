//! A page's text as a reader selects it: its glyphs in content order, cut
//! into lines where the baseline jumps, with the spaces and line breaks the
//! page leaves out to its positions put back, so a selection copies as the
//! words read.

use std::ops::Range;

use viso::render::{Point, Rect};

/// A glyph of the page's text: what it shows and where.
#[derive(Debug, Clone)]
pub struct Glyph {
    /// The marked-content identifier it is drawn under, with the form whose
    /// stream that is in (`None` for the page's).
    pub mark: Option<(Option<u32>, u32)>,
    pub text: String,
    /// Its box, from descent to ascent along its advance.
    pub bounds: Rect,
    /// Where its baseline starts and where it ends.
    pub origin: Point,
    pub end: Point,
    /// The font size on the page.
    pub size: f32,
}

/// One glyph of a [`TextLayer`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextChar {
    /// Its text: a range of the layer's text.
    pub text: Range<u32>,
    pub bounds: Rect,
    /// The line it is on.
    pub line: u32,
}

/// One line of a [`TextLayer`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    /// Its glyphs: a range of the layer's.
    pub chars: Range<u32>,
    pub bounds: Rect,
}

/// A page's text: the glyphs and lines a selection runs over, and the text
/// they read as.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextLayer {
    pub text: String,
    pub chars: Vec<TextChar>,
    pub lines: Vec<TextLine>,
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

impl TextLayer {
    /// The layer of `glyphs`, in the order the page shows them.
    pub fn new(glyphs: Vec<Glyph>) -> TextLayer {
        let mut layer = TextLayer::default();
        let mut prev: Option<&Glyph> = None;
        let mut line_start = 0u32;
        for g in &glyphs {
            if let Some(p) = prev {
                let (dx, dy) = (p.end.x - p.origin.x, p.end.y - p.origin.y);
                let len = (dx * dx + dy * dy).sqrt();
                let (ux, uy) = if len > 1e-3 {
                    (dx / len, dy / len)
                } else {
                    (1.0, 0.0)
                };
                let size = p.size.max(g.size).max(1.0);
                // Across the baseline, and along it from the previous end.
                let across = (g.origin.x - p.origin.x) * -uy + (g.origin.y - p.origin.y) * ux;
                let along = (g.origin.x - p.end.x) * ux + (g.origin.y - p.end.y) * uy;
                let new_line = across.abs() > size * 0.5 || along < -size * 1.5;
                if new_line {
                    layer.close_line(line_start);
                    line_start = layer.chars.len() as u32;
                    layer.text.push('\n');
                } else if along > size * 0.15
                    && !p.text.ends_with(char::is_whitespace)
                    && !g.text.starts_with(char::is_whitespace)
                {
                    layer.text.push(' ');
                }
            }
            let start = layer.text.len() as u32;
            layer.text.push_str(&g.text);
            layer.chars.push(TextChar {
                text: start..layer.text.len() as u32,
                bounds: g.bounds,
                line: layer.lines.len() as u32,
            });
            prev = Some(g);
        }
        if !layer.chars.is_empty() {
            layer.close_line(line_start);
        }
        layer
    }

    fn close_line(&mut self, start: u32) {
        let end = self.chars.len() as u32;
        if end == start {
            return;
        }
        let bounds = self.chars[start as usize..end as usize]
            .iter()
            .map(|c| c.bounds)
            .reduce(union)
            .unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            });
        self.lines.push(TextLine {
            chars: start..end,
            bounds,
        });
    }

    /// The caret nearest `p`: a glyph boundary, `0` before the first glyph
    /// to `chars.len()` after the last. `None` for a page with no text.
    pub fn caret_at(&self, p: Point) -> Option<usize> {
        let distance = |r: &Rect| {
            let dy = if p.y < r.y {
                r.y - p.y
            } else if p.y > r.y + r.h {
                p.y - r.y - r.h
            } else {
                0.0
            };
            let dx = if p.x < r.x {
                r.x - p.x
            } else if p.x > r.x + r.w {
                p.x - r.x - r.w
            } else {
                0.0
            };
            // Lines are stacked: nearness across them counts most.
            dy * 4.0 + dx
        };
        let line = self
            .lines
            .iter()
            .min_by(|a, b| distance(&a.bounds).total_cmp(&distance(&b.bounds)))?;
        let chars = &self.chars[line.chars.start as usize..line.chars.end as usize];
        let i = chars
            .iter()
            .position(|c| p.x < c.bounds.x + c.bounds.w / 2.0)
            .unwrap_or(chars.len());
        Some(line.chars.start as usize + i)
    }

    /// The text of glyphs `from..to`, with the spaces and breaks between.
    pub fn slice(&self, from: usize, to: usize) -> &str {
        let to = to.min(self.chars.len());
        if from >= to {
            return "";
        }
        let a = self.chars[from].text.start as usize;
        let b = self.chars[to - 1].text.end as usize;
        &self.text[a..b]
    }

    /// The boxes that mark glyphs `from..to` selected: one a line.
    pub fn rects(&self, from: usize, to: usize) -> Vec<Rect> {
        let to = to.min(self.chars.len());
        let mut out: Vec<(u32, Rect)> = Vec::new();
        for c in self.chars.get(from..to).unwrap_or_default() {
            match out.last_mut() {
                Some((line, r)) if *line == c.line => *r = union(*r, c.bounds),
                _ => out.push((c.line, c.bounds)),
            }
        }
        out.into_iter().map(|(_, r)| r).collect()
    }

    /// The glyphs of the word glyph `i` is in.
    pub fn word(&self, i: usize) -> Range<usize> {
        let word = |c: &TextChar| {
            self.text[c.text.start as usize..c.text.end as usize]
                .chars()
                .any(char::is_alphanumeric)
        };
        let Some(at) = self.chars.get(i) else {
            return i..i;
        };
        if !word(at) {
            return i..i + 1;
        }
        let line = at.line;
        let mut a = i;
        while a > 0
            && self.chars[a - 1].line == line
            && word(&self.chars[a - 1])
            && self.chars[a - 1].text.end == self.chars[a].text.start
        {
            a -= 1;
        }
        let mut b = i + 1;
        while b < self.chars.len()
            && self.chars[b].line == line
            && word(&self.chars[b])
            && self.chars[b - 1].text.end == self.chars[b].text.start
        {
            b += 1;
        }
        a..b
    }

    /// The glyphs of the line glyph `i` is on.
    pub fn line(&self, i: usize) -> Range<usize> {
        match self.chars.get(i) {
            Some(c) => {
                let l = &self.lines[c.line as usize];
                l.chars.start as usize..l.chars.end as usize
            }
            None => i..i,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(text: &str, x: f32, y: f32, w: f32) -> Glyph {
        Glyph {
            mark: None,
            text: text.into(),
            bounds: Rect {
                x,
                y: y - 10.0,
                w,
                h: 12.0,
            },
            origin: Point::new(x, y),
            end: Point::new(x + w, y),
            size: 12.0,
        }
    }

    fn layer() -> TextLayer {
        TextLayer::new(vec![
            glyph("H", 10.0, 20.0, 8.0),
            glyph("i", 18.0, 20.0, 4.0),
            // A gap: a space the page left out.
            glyph("y", 30.0, 20.0, 6.0),
            glyph("o", 36.0, 20.0, 6.0),
            // The next line.
            glyph("O", 10.0, 40.0, 8.0),
            glyph("k", 18.0, 40.0, 6.0),
        ])
    }

    #[test]
    fn the_layer_puts_back_spaces_and_breaks() {
        let l = layer();
        assert_eq!(l.text, "Hi yo\nOk");
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.slice(1, 5), "i yo\nO");
    }

    #[test]
    fn a_point_finds_its_caret() {
        let l = layer();
        assert_eq!(l.caret_at(Point::new(11.0, 15.0)), Some(0));
        assert_eq!(l.caret_at(Point::new(17.0, 15.0)), Some(1));
        assert_eq!(l.caret_at(Point::new(100.0, 15.0)), Some(4));
        assert_eq!(l.caret_at(Point::new(20.0, 38.0)), Some(5));
    }

    #[test]
    fn selections_mark_a_box_a_line_and_find_words() {
        let l = layer();
        let rects = l.rects(1, 6);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].x, 18.0);
        assert_eq!(l.word(2), 2..4);
        assert_eq!(l.word(0), 0..2);
        assert_eq!(l.line(5), 4..6);
    }
}
