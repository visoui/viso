//! A formula's tree into positioned glyphs and rules: TeX's math layout,
//! its distances read from the font's MATH table.
//!
//! Boxes are laid out bottom up. Their glyphs and rules go into one list
//! as they are made, each box holding the range of the list it drew into,
//! so placing a box moves its range and no box owns a list of its own.
//! Coordinates are in pixels, x right and y up from the baseline, until the
//! finished formula turns them y down.

use ttf_parser::GlyphId;
use viso_ui::Rgba;

use crate::alphabet::styled;
use crate::font::{Corner, Glyphs, Ink, MathFont, Part};
use crate::parse::{Array, ArrayKind, ColumnAlign, Dim, Level, Limits, Node, Unit, Variant};
use crate::symbols::{self, Class};
use crate::typeset::{GlyphClip, MathGlyph, MathRule, Typeset};

/// TeX's delimiter factor and shortfall: a delimiter covers 90.1% of what
/// it encloses, and comes at most half an em short of all of it.
const DELIMITER_FACTOR: f32 = 0.901;
const DELIMITER_SHORTFALL: f32 = 0.5;
/// The room a fraction leaves at either side, in em.
const NULL_DELIMITER: f32 = 0.12;
/// The heights a `\big` to `\Bigg` delimiter reaches, in em.
const BIG: [f32; 4] = [1.2, 1.8, 2.4, 3.0];
/// The error color: unknown commands show in it.
const ERROR: Rgba = Rgba {
    r: 0.8,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

/// A size and whether it is cramped: superscripts set lower, as under a
/// bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Style {
    pub level: Level,
    pub cramped: bool,
}

impl Style {
    pub const DISPLAY: Style = Style {
        level: Level::Display,
        cramped: false,
    };
    pub const TEXT: Style = Style {
        level: Level::Text,
        cramped: false,
    };

    fn at(self, level: Level) -> Style {
        Style { level, ..self }
    }

    fn sup(self) -> Style {
        self.at(match self.level {
            Level::Display | Level::Text => Level::Script,
            Level::Script | Level::ScriptScript => Level::ScriptScript,
        })
    }

    fn sub(self) -> Style {
        self.sup().cramp()
    }

    fn num(self) -> Style {
        self.at(match self.level {
            Level::Display => Level::Text,
            Level::Text => Level::Script,
            Level::Script | Level::ScriptScript => Level::ScriptScript,
        })
    }

    fn den(self) -> Style {
        self.num().cramp()
    }

    fn cramp(self) -> Style {
        Style {
            cramped: true,
            ..self
        }
    }

    fn script(self) -> bool {
        matches!(self.level, Level::Script | Level::ScriptScript)
    }

    /// How deep in scripts: what the font's script alternates are chosen
    /// by.
    fn depth(self) -> u16 {
        match self.level {
            Level::Display | Level::Text => 0,
            Level::Script => 1,
            Level::ScriptScript => 2,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ItemKind {
    /// `clip` keeps a piece of an assembly to its stretch along the axis:
    /// vertical, and from where to where.
    Glyph {
        id: u16,
        size: f32,
        clip: Option<(bool, f32, f32)>,
    },
    /// `w` wide and `h` high, from the item's point up.
    Rule { w: f32, h: f32 },
}

#[derive(Debug, Clone, Copy)]
struct Item {
    kind: ItemKind,
    x: f32,
    y: f32,
    color: u16,
}

/// A laid-out box: its extent, and the items it drew.
#[derive(Debug, Clone, Copy, Default)]
struct Bx {
    w: f32,
    h: f32,
    d: f32,
    /// Its italic correction: how far its ink leans past its width at the
    /// top.
    italic: f32,
    start: u32,
    end: u32,
    /// The glyph, when the box is a single one: what its scripts kern
    /// against and its accent sits on.
    glyph: Option<GlyphId>,
    /// Where an accent over it centers, from its left; its middle when
    /// `None`.
    accent: Option<f32>,
}

/// A box in a list, with the classes that space it from its neighbours.
struct Atom {
    bx: Bx,
    left: Class,
    right: Class,
    style: Style,
    /// A space: it takes no part in the spacing of its neighbours.
    space: bool,
}

pub(crate) struct Engine<'f> {
    g: Glyphs<'f>,
    /// The formula's size, in pixels per em.
    size: f32,
    items: Vec<Item>,
    /// The colors drawn in; `0` the formula's own.
    colors: Vec<Rgba>,
    color: u16,
    /// Accented letters take their dotless forms.
    dotless: bool,
    /// The size `\middle` delimiters grow to in the list being laid out.
    middle: Option<f32>,
}

impl<'f> Engine<'f> {
    pub fn new(font: &'f MathFont, size: f32) -> Self {
        Engine {
            g: Glyphs::new(font),
            size,
            items: Vec::new(),
            colors: Vec::new(),
            color: 0,
            dotless: false,
            middle: None,
        }
    }

    /// Lay out `nodes` in `style` into a [`Typeset`].
    pub fn run(mut self, nodes: &[Node], style: Style) -> Typeset {
        let bx = self.list(nodes, style, None);
        let color = |c: u16| (c > 0).then(|| self.colors[usize::from(c) - 1]);
        let mut glyphs = Vec::new();
        let mut rules = Vec::new();
        for item in &self.items[bx.start as usize..bx.end as usize] {
            match item.kind {
                ItemKind::Glyph { id, size, clip } => glyphs.push(MathGlyph {
                    glyph: id,
                    x: item.x,
                    y: -item.y,
                    size,
                    color: color(item.color),
                    clip: clip.map(|(vertical, lo, hi)| {
                        if vertical {
                            GlyphClip::Rows(-hi, -lo)
                        } else {
                            GlyphClip::Columns(lo, hi)
                        }
                    }),
                }),
                ItemKind::Rule { w, h } => rules.push(MathRule {
                    x: item.x,
                    y: -(item.y + h),
                    w,
                    h,
                    color: color(item.color),
                }),
            }
        }
        Typeset {
            width: bx.w.max(0.0),
            ascent: bx.h.max(0.0),
            descent: bx.d.max(0.0),
            glyphs,
            rules,
        }
    }

    // ---- sizes ----------------------------------------------------------

    fn scale(&self, style: Style) -> f32 {
        let c = &self.g.font.c;
        match style.level {
            Level::Display | Level::Text => 1.0,
            Level::Script => c.script_scale.max(0.1),
            Level::ScriptScript => c.script_script_scale.max(0.1),
        }
    }

    /// Pixels per font unit in `style`.
    fn k(&self, style: Style) -> f32 {
        self.size * self.scale(style) / self.g.font.units_per_em()
    }

    /// Pixels per em in `style`.
    fn em(&self, style: Style) -> f32 {
        self.size * self.scale(style)
    }

    /// A MATH constant in pixels in `style`.
    fn c(&self, style: Style, units: f32) -> f32 {
        units * self.k(style)
    }

    fn axis(&self, style: Style) -> f32 {
        self.c(style, self.g.font.c.axis_height)
    }

    fn dim(&self, dim: Dim, style: Style) -> f32 {
        match dim.unit {
            Unit::Em => dim.amount * self.em(style),
            Unit::Ex => dim.amount * self.c(style, self.g.font.x_height),
            Unit::Mu => dim.amount * self.em(style) / 18.0,
        }
    }

    // ---- items ----------------------------------------------------------

    fn mark(&self) -> u32 {
        self.items.len() as u32
    }

    fn shift(&mut self, b: &mut Bx, dx: f32, dy: f32) {
        for item in &mut self.items[b.start as usize..b.end as usize] {
            item.x += dx;
            item.y += dy;
            if let ItemKind::Glyph {
                clip: Some((vertical, lo, hi)),
                ..
            } = &mut item.kind
            {
                let by = if *vertical { dy } else { dx };
                *lo += by;
                *hi += by;
            }
        }
        b.h += dy;
        b.d -= dy;
    }

    fn push_rule(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if w > 0.0 && h > 0.0 {
            self.items.push(Item {
                kind: ItemKind::Rule { w, h },
                x,
                y,
                color: self.color,
            });
        }
    }

    fn push_glyph(&mut self, id: GlyphId, x: f32, y: f32, style: Style) {
        self.items.push(Item {
            kind: ItemKind::Glyph {
                id: id.0,
                size: self.em(style),
                clip: None,
            },
            x,
            y,
            color: self.color,
        });
    }

    fn set_color(&mut self, color: Rgba) -> u16 {
        let before = self.color;
        let at = match self.colors.iter().position(|&c| c == color) {
            Some(at) => at,
            None => {
                self.colors.push(color);
                self.colors.len() - 1
            }
        };
        self.color = at as u16 + 1;
        before
    }

    /// A box of nothing, `w` wide.
    fn kern(&self, w: f32) -> Bx {
        let at = self.mark();
        Bx {
            w,
            start: at,
            end: at,
            ..Bx::default()
        }
    }

    /// One box around the items made since `start`.
    fn wrap(&self, start: u32, w: f32, h: f32, d: f32) -> Bx {
        Bx {
            w,
            h,
            d,
            start,
            end: self.mark(),
            ..Bx::default()
        }
    }

    // ---- glyphs ---------------------------------------------------------

    /// Glyph `id` as a box on the baseline.
    fn glyph_box(&mut self, id: GlyphId, style: Style) -> Bx {
        let k = self.k(style);
        let ink = self.g.ink(id);
        let start = self.mark();
        self.push_glyph(id, 0.0, 0.0, style);
        Bx {
            w: self.g.advance(id) * k,
            h: ink.y_max * k,
            d: -ink.y_min * k,
            italic: self.g.italic(id) * k,
            start,
            end: self.mark(),
            glyph: Some(id),
            accent: self.g.top_accent(id).map(|a| a * k),
        }
    }

    /// The glyph of `c` in `style`, its script alternate in a script.
    fn glyph_of(&self, c: char, style: Style) -> GlyphId {
        let g = self.g.glyph(c).unwrap_or(GlyphId(0));
        let g = self.g.script(g, style.depth());
        if self.dotless { self.g.dotless(g) } else { g }
    }

    fn char_box(&mut self, c: char, variant: Variant, style: Style) -> Bx {
        let shown = styled(c, variant);
        let id = match self.g.glyph(shown) {
            Some(_) => self.glyph_of(shown, style),
            None => self.glyph_of(c, style),
        };
        self.glyph_box(id, style)
    }

    /// Upright text in `variant`, a glyph a character.
    fn text(&mut self, text: &str, variant: Variant, style: Style) -> Bx {
        let start = self.mark();
        let (mut x, mut h, mut d) = (0.0f32, 0.0f32, 0.0f32);
        let variant = match variant {
            Variant::Normal => Variant::Upright,
            v => v,
        };
        for c in text.chars() {
            if c == ' ' || c == '\u{a0}' {
                x += match self.g.glyph(' ') {
                    Some(g) => self.g.advance(g) * self.k(style),
                    None => 0.25 * self.em(style),
                };
                continue;
            }
            let mut b = self.char_box(c, variant, style);
            self.shift(&mut b, x, 0.0);
            x += b.w;
            h = h.max(b.h);
            d = d.max(b.d);
        }
        self.wrap(start, x, h, d)
    }

    // ---- stretching -----------------------------------------------------

    /// `c` grown along an axis to at least `target` pixels: the first
    /// prepared size long enough, else an assembly of its parts, else its
    /// largest size. A vertical one sits as its glyphs are drawn, an
    /// assembly with its bottom on the baseline; a horizontal one on the
    /// baseline from its left.
    fn stretch(&mut self, c: char, target: f32, vertical: bool, style: Style) -> Bx {
        let base = self.g.glyph(c).unwrap_or(GlyphId(0));
        let k = self.k(style);
        let Some(construction) = self.g.construction(base, vertical) else {
            return self.glyph_box(base, style);
        };
        let mut largest = base;
        for v in construction.variants {
            largest = v.variant_glyph;
            if f32::from(v.advance_measurement) * k >= target {
                return self.glyph_box(v.variant_glyph, style);
            }
        }
        if let Some(assembly) = construction.assembly {
            let parts = Glyphs::parts(&assembly);
            let italic = f32::from(assembly.italics_correction.value) * k;
            if let Some(mut b) = self.assemble(&parts, target / k, vertical, style) {
                b.italic = italic;
                return b;
            }
        }
        self.glyph_box(largest, style)
    }

    /// Parts joined to `target` font units: as few repeats of the extenders
    /// as reach it with the least overlap, then each joint's overlap
    /// widened evenly, as far as the connectors allow, to land on it.
    fn assemble(
        &mut self,
        parts: &[Part],
        target: f32,
        vertical: bool,
        style: Style,
    ) -> Option<Bx> {
        if parts.is_empty() {
            return None;
        }
        let min_overlap = self.g.font.c.min_connector_overlap;
        let extenders = parts.iter().filter(|p| p.extender).count();
        let fixed: f32 = parts
            .iter()
            .filter(|p| !p.extender)
            .map(|p| p.full_advance)
            .sum();
        let extender_len: f32 = parts
            .iter()
            .filter(|p| p.extender)
            .map(|p| p.full_advance)
            .sum();
        let fixed_count = parts.len() - extenders;
        // The longest `n` repeats reach: every part once, extenders `n`
        // times, each joint at its least overlap.
        let reach = |n: usize| {
            let count = fixed_count + extenders * n;
            fixed + extender_len * n as f32 - count.saturating_sub(1) as f32 * min_overlap
        };
        let mut repeats = 0usize;
        if extenders > 0 {
            while reach(repeats) < target && repeats < 256 {
                repeats += 1;
            }
        }
        let mut seq: Vec<&Part> = Vec::with_capacity(fixed_count + extenders * repeats);
        for p in parts {
            let n = if p.extender { repeats } else { 1 };
            seq.extend(std::iter::repeat_n(p, n));
        }
        if seq.is_empty() {
            return None;
        }
        let joints = seq.len() - 1;
        let sum: f32 = seq.iter().map(|p| p.full_advance).sum();
        let overlap = if joints == 0 {
            0.0
        } else {
            let most = seq
                .windows(2)
                .map(|w| w[0].end_connector.min(w[1].start_connector))
                .fold(f32::MAX, f32::min)
                .max(min_overlap);
            ((sum - target) / joints as f32).clamp(min_overlap, most)
        };
        let k = self.k(style);
        let total = (sum - joints as f32 * overlap) * k;
        let start = self.mark();
        let mut at = 0.0f32;
        let (mut cross_hi, mut cross_lo) = (0.0f32, 0.0f32);
        let mut widest = 0.0f32;
        for p in &seq {
            widest = widest.max(self.g.advance(p.glyph) * k);
        }
        let half = overlap * 0.5 * k;
        for (i, p) in seq.iter().enumerate() {
            let ink: Ink = self.g.ink(p.glyph);
            // Each piece keeps to its stretch, from the middle of the
            // overlap before it to the middle of the one after, so the
            // pieces abut rather than overlap and their joints fill as the
            // inside of one glyph.
            let lo = if i == 0 { f32::MIN } else { at * k + half };
            let hi = if i == joints {
                f32::MAX
            } else {
                (at + p.full_advance) * k - half
            };
            if vertical {
                let w = self.g.advance(p.glyph) * k;
                self.push_glyph(p.glyph, (widest - w) * 0.5, at * k, style);
                cross_hi = cross_hi.max(w);
            } else {
                self.push_glyph(p.glyph, at * k, 0.0, style);
                cross_hi = cross_hi.max(ink.y_max * k);
                cross_lo = cross_lo.max(-ink.y_min * k);
            }
            if let Some(Item {
                kind: ItemKind::Glyph { clip, .. },
                ..
            }) = self.items.last_mut()
            {
                *clip = Some((vertical, lo, hi));
            }
            at += p.full_advance - overlap;
        }
        Some(if vertical {
            self.wrap(start, widest, total, 0.0)
        } else {
            self.wrap(start, total, cross_hi, cross_lo)
        })
    }

    /// Delimiter `c` grown to cover `size` pixels, centered on the axis;
    /// the null delimiter's room when `c` is `None`.
    fn delimiter(&mut self, c: Option<char>, size: f32, style: Style) -> Bx {
        let Some(c) = c else {
            return self.kern(NULL_DELIMITER * self.em(style));
        };
        let mut b = self.stretch(c, size, true, style);
        let half = (b.h + b.d) * 0.5;
        let dy = self.axis(style) + half - b.h;
        self.shift(&mut b, 0.0, dy);
        b.glyph = None;
        b
    }

    /// The size a delimiter round a box reaching `h` up and `d` down
    /// grows to.
    fn delimiter_size(&self, h: f32, d: f32, style: Style) -> f32 {
        let axis = self.axis(style);
        let reach = (h - axis).max(d + axis);
        (2.0 * reach * DELIMITER_FACTOR).max(2.0 * reach - DELIMITER_SHORTFALL * self.em(style))
    }

    // ---- lists ----------------------------------------------------------

    /// A list of atoms spaced by their classes; `lead` the class of an
    /// atom imagined before the first.
    fn list(&mut self, nodes: &[Node], style: Style, lead: Option<Class>) -> Bx {
        if let [node] = nodes
            && lead.is_none()
            && !matches!(node, Node::Style(_) | Node::Color(_))
        {
            return self.node(node, style);
        }
        let color = self.color;
        let start = self.mark();
        let mut atoms: Vec<Atom> = Vec::with_capacity(nodes.len());
        let mut current = style;
        for node in nodes {
            match node {
                Node::Style(level) => {
                    current = Style {
                        level: *level,
                        cramped: style.cramped,
                    };
                    continue;
                }
                Node::Color(c) => {
                    self.set_color(*c);
                    continue;
                }
                Node::Space(dim) => {
                    let w = self.dim(*dim, current);
                    atoms.push(Atom {
                        bx: self.kern(w),
                        left: Class::Ord,
                        right: Class::Ord,
                        style: current,
                        space: true,
                    });
                    continue;
                }
                _ => {}
            }
            let (left, right) = classes(node);
            let bx = self.node(node, current);
            atoms.push(Atom {
                bx,
                left,
                right,
                style: current,
                space: false,
            });
        }
        self.color = color;
        // A binary operation with nothing to operate on is ordinary.
        let mut prev: Option<Class> = lead;
        let mut last_real: Option<usize> = None;
        for i in 0..atoms.len() {
            if atoms[i].space {
                continue;
            }
            if atoms[i].left == Class::Bin
                && matches!(
                    prev,
                    None | Some(Class::Bin | Class::Op | Class::Rel | Class::Open | Class::Punct)
                )
            {
                atoms[i].left = Class::Ord;
                atoms[i].right = Class::Ord;
            }
            if matches!(atoms[i].left, Class::Rel | Class::Close | Class::Punct)
                && let Some(j) = last_real
                && atoms[j].right == Class::Bin
            {
                atoms[j].left = Class::Ord;
                atoms[j].right = Class::Ord;
            }
            prev = Some(atoms[i].right);
            last_real = Some(i);
        }
        if let Some(j) = last_real
            && atoms[j].right == Class::Bin
        {
            atoms[j].left = Class::Ord;
            atoms[j].right = Class::Ord;
        }
        let mut x = 0.0f32;
        let (mut h, mut d) = (0.0f32, 0.0f32);
        let mut prev: Option<Class> = lead;
        let mut italic = 0.0;
        for atom in &mut atoms {
            if !atom.space {
                if let Some(p) = prev {
                    x += self.spacing(p, atom.left, atom.style);
                }
                prev = Some(atom.right);
            }
            let mut bx = atom.bx;
            self.shift(&mut bx, x, 0.0);
            x += bx.w;
            h = h.max(bx.h);
            d = d.max(bx.d);
            italic = bx.italic;
        }
        let mut b = self.wrap(start, x, h, d);
        b.italic = if atoms.len() == 1 { italic } else { 0.0 };
        b
    }

    /// The space between an atom of class `left` and one of class `right`
    /// after it, in `style`: TeX's table, its thin, medium and thick
    /// spaces 3, 4 and 5 eighteenths of an em, the bracketed ones left out
    /// in scripts.
    fn spacing(&self, left: Class, right: Class, style: Style) -> f32 {
        use Class::*;
        let index = |c: Class| match c {
            Ord => 0,
            Op => 1,
            Bin => 2,
            Rel => 3,
            Open => 4,
            Close => 5,
            Punct => 6,
            Inner => 7,
        };
        // 1–3 always, 11–13 outside scripts only.
        const TABLE: [[u8; 8]; 8] = [
            [0, 1, 12, 13, 0, 0, 0, 11],
            [1, 1, 0, 13, 0, 0, 0, 11],
            [12, 12, 0, 0, 12, 0, 0, 12],
            [13, 13, 0, 0, 13, 0, 0, 13],
            [0, 0, 0, 0, 0, 0, 0, 0],
            [0, 1, 12, 13, 0, 0, 0, 11],
            [11, 11, 0, 11, 11, 11, 11, 11],
            [11, 1, 12, 13, 11, 0, 11, 11],
        ];
        let entry = TABLE[index(left)][index(right)];
        let (amount, scripts) = match entry {
            0 => return 0.0,
            n @ 1..=3 => (n, true),
            n => (n - 10, false),
        };
        if !scripts && style.script() {
            return 0.0;
        }
        let mu = match amount {
            1 => 3.0,
            2 => 4.0,
            _ => 5.0,
        };
        mu * self.em(style) / 18.0
    }

    // ---- nodes ----------------------------------------------------------

    fn node(&mut self, node: &Node, style: Style) -> Bx {
        match node {
            Node::Char {
                c,
                class: Class::Op,
                variant,
            } => self.big_op(*c, *variant, style),
            Node::Char { c, variant, .. } => self.char_box(*c, *variant, style),
            Node::Text { text, variant } => self.text(text, *variant, style),
            Node::OpName { name, .. } => self.op_name(name, style),
            Node::Group(nodes) => {
                let mut b = self.list(nodes, style, None);
                b.glyph = None;
                b.accent = None;
                b
            }
            Node::Scripts {
                base,
                sub,
                sup,
                limits,
            } => self.scripts(base, sub.as_deref(), sup.as_deref(), *limits, style),
            Node::Frac {
                num,
                den,
                rule,
                left,
                right,
                level,
            } => self.frac(num, den, *rule, *left, *right, *level, style),
            Node::Root { index, body } => self.root(index.as_deref(), body, style),
            Node::Fenced { left, right, body } => self.fenced(*left, *right, body, style),
            Node::Middle(c) => {
                let size = self.middle.unwrap_or(0.0);
                self.delimiter(*c, size, style)
            }
            Node::Delim { c, size, .. } => {
                let target = BIG[usize::from(size.clamp(&1, &4) - 1)] * self.em(style);
                self.delimiter(*c, target, style)
            }
            Node::Accent {
                mark,
                stretchy,
                under,
                body,
            } => self.accent(*mark, *stretchy, *under, body, style),
            Node::Line { over, body } => self.line(*over, body, style),
            Node::Brace { mark, under, body } => self.brace(*mark, *under, body, style),
            Node::Stack {
                base, over, under, ..
            } => {
                let base = self.list(base, style, None);
                self.limits(base, under.as_deref(), over.as_deref(), style, false)
            }
            Node::Arrow { mark, over, under } => self.arrow(*mark, over, under, style),
            Node::Array(array) => self.array(array, style),
            Node::Space(dim) => {
                let w = self.dim(*dim, style);
                self.kern(w)
            }
            Node::Style(_) | Node::Color(_) => self.kern(0.0),
            Node::Colored { color, body } => {
                let before = self.set_color(*color);
                let b = self.list(body, style, None);
                self.color = before;
                b
            }
            Node::Class { class, body } => {
                if *class == Class::Op {
                    let mut b = self.list(body, style, None);
                    b.glyph = None;
                    return b;
                }
                self.list(body, style, None)
            }
            Node::Phantom {
                body,
                width,
                height,
            } => {
                let start = self.mark();
                let b = self.list(body, style, None);
                self.items.truncate(start as usize);
                Bx {
                    w: if *width { b.w } else { 0.0 },
                    h: if *height { b.h } else { 0.0 },
                    d: if *height { b.d } else { 0.0 },
                    start,
                    end: start,
                    ..Bx::default()
                }
            }
            Node::Smash(body) => {
                let mut b = self.list(body, style, None);
                b.h = 0.0;
                b.d = 0.0;
                b
            }
            Node::Boxed(body) => self.boxed(body, style),
            Node::Rule {
                width,
                height,
                raise,
            } => {
                let start = self.mark();
                let (w, h, r) = (
                    self.dim(*width, style),
                    self.dim(*height, style),
                    self.dim(*raise, style),
                );
                self.push_rule(0.0, r, w, h);
                self.wrap(start, w, (r + h).max(0.0), (-r).max(0.0))
            }
            Node::Not(inner) => {
                let start = self.mark();
                let b = self.node(inner, style);
                let slash = self.glyph_of('\u{338}', style);
                let k = self.k(style);
                let ink = self.g.ink(slash);
                let x = b.w * 0.5 - (ink.x_min + ink.x_max) * 0.5 * k;
                self.push_glyph(slash, x, 0.0, style);
                let mut out =
                    self.wrap(start, b.w, b.h.max(ink.y_max * k), b.d.max(-ink.y_min * k));
                out.italic = b.italic;
                out
            }
            Node::Error(text) => {
                let before = self.set_color(ERROR);
                let b = self.text(text, Variant::Upright, style);
                self.color = before;
                b
            }
        }
    }

    fn op_name(&mut self, name: &str, style: Style) -> Bx {
        let start = self.mark();
        let mut x = 0.0;
        let (mut h, mut d) = (0.0f32, 0.0f32);
        for (i, word) in name.split(' ').enumerate() {
            if i > 0 {
                x += 3.0 * self.em(style) / 18.0;
            }
            let mut b = self.text(word, Variant::Upright, style);
            self.shift(&mut b, x, 0.0);
            x += b.w;
            h = h.max(b.h);
            d = d.max(b.d);
        }
        self.wrap(start, x, h, d)
    }

    /// A large operator: its display size in a displayed formula, centered
    /// on the axis.
    fn big_op(&mut self, c: char, variant: Variant, style: Style) -> Bx {
        let shown = styled(c, variant);
        let base = self.g.glyph(shown).unwrap_or(GlyphId(0));
        let mut id = base;
        if style.level == Level::Display && symbols::grows(c) {
            let least = self.g.font.c.display_operator_min_height;
            if let Some(construction) = self.g.construction(base, true) {
                for v in construction.variants {
                    id = v.variant_glyph;
                    if f32::from(v.advance_measurement) >= least {
                        break;
                    }
                }
            }
        }
        let mut b = self.glyph_box(id, style);
        let half = (b.h + b.d) * 0.5;
        let dy = self.axis(style) + half - b.h;
        self.shift(&mut b, 0.0, dy);
        b
    }

    /// Whether the scripts of `base` go over and under it.
    fn takes_limits(&self, base: &Node, limits: Limits, style: Style) -> bool {
        let display = style.level == Level::Display;
        match base {
            Node::Brace { .. } => return limits != Limits::Never,
            Node::Stack { .. } => return true,
            _ => {}
        }
        let op = match base {
            Node::Char {
                c,
                class: Class::Op,
                ..
            } => Some(!symbols::is_integral(*c)),
            Node::OpName { limits, .. } => Some(*limits),
            Node::Class {
                class: Class::Op, ..
            } => Some(true),
            _ => None,
        };
        match (limits, op) {
            (Limits::Always, _) => true,
            (Limits::Never, _) => false,
            (Limits::Auto, Some(yes)) => yes && display,
            (Limits::Auto, None) => false,
        }
    }

    fn scripts(
        &mut self,
        base_node: &Node,
        sub: Option<&[Node]>,
        sup: Option<&[Node]>,
        limits: Limits,
        style: Style,
    ) -> Bx {
        let limit = self.takes_limits(base_node, limits, style);
        let base = self.node(base_node, style);
        let op = matches!(
            base_node,
            Node::Char {
                class: Class::Op,
                ..
            } | Node::OpName { .. }
                | Node::Class {
                    class: Class::Op,
                    ..
                }
        );
        if limit {
            let stretched = matches!(base_node, Node::Brace { .. });
            return self.limits(base, sub, sup, style, stretched);
        }
        self.attach(base, sub, sup, style, op)
    }

    /// Scripts beside `base`: superscript raised, subscript lowered, kept
    /// apart and clear of the base by the font's distances and kerned into
    /// its corners.
    fn attach(
        &mut self,
        base: Bx,
        sub: Option<&[Node]>,
        sup: Option<&[Node]>,
        style: Style,
        op: bool,
    ) -> Bx {
        let start = base.start;
        let c = self.g.font.c;
        let sup_b = sup.map(|n| self.list(n, style.sup(), None));
        let sub_b = sub.map(|n| self.list(n, style.sub(), None));
        // A letter's scripts sit at the font's distances; a taller box's
        // hang off its top and bottom.
        let letter = base.glyph.is_some_and(|g| !op && !self.g.extended(g));
        let (drop_up, drop_down) = if letter {
            (0.0, 0.0)
        } else {
            (
                base.h - self.c(style, c.superscript_baseline_drop_max),
                base.d + self.c(style, c.subscript_baseline_drop_min),
            )
        };
        let sup_shift_std = if style.cramped {
            c.superscript_shift_up_cramped
        } else {
            c.superscript_shift_up
        };
        let mut up = sup_b.map_or(0.0, |s| {
            drop_up
                .max(self.c(style, sup_shift_std))
                .max(s.d + self.c(style, c.superscript_bottom_min))
        });
        let mut down = sub_b.map_or(0.0, |s| {
            let least = drop_down.max(self.c(style, c.subscript_shift_down));
            if sup_b.is_some() {
                least
            } else {
                least.max(s.h - self.c(style, c.subscript_top_max))
            }
        });
        if let (Some(s), Some(b)) = (sup_b, sub_b) {
            let gap = (up - s.d) - (b.h - down);
            let least = self.c(style, c.sub_superscript_gap_min);
            if gap < least {
                down += least - gap;
            }
            let lift = self.c(style, c.superscript_bottom_max_with_subscript) - (up - s.d);
            if lift > 0.0 {
                up += lift;
                down -= lift;
            }
        }
        let k = self.k(style);
        let (mut sup_x, mut sub_x) = if op {
            (base.w, base.w - base.italic)
        } else {
            (base.w + base.italic, base.w)
        };
        if let Some(g) = base.glyph {
            if let Some(s) = sup_b {
                sup_x += self.g.kern(g, Corner::TopRight, (up - s.d) / k) * k;
            }
            if let Some(b) = sub_b {
                sub_x += self.g.kern(g, Corner::BottomRight, (b.h - down) / k) * k;
            }
        }
        let mut w = base.w;
        let (mut h, mut d) = (base.h, base.d);
        if let Some(mut s) = sup_b {
            self.shift(&mut s, sup_x, up);
            w = w.max(sup_x + s.w);
            h = h.max(s.h);
            d = d.max(s.d);
        }
        if let Some(mut b) = sub_b {
            self.shift(&mut b, sub_x, -down);
            w = w.max(sub_x + b.w);
            h = h.max(b.h);
            d = d.max(b.d);
        }
        w += self.c(style, c.space_after_script);
        Bx {
            w,
            h,
            d,
            start,
            end: self.mark(),
            ..Bx::default()
        }
    }

    /// Scripts over and under `base`, centered on it, the upper leaning
    /// right and the lower left by half its italic correction. Over a
    /// grown brace they keep the distances of a stretched stack.
    fn limits(
        &mut self,
        base: Bx,
        sub: Option<&[Node]>,
        sup: Option<&[Node]>,
        style: Style,
        stretched: bool,
    ) -> Bx {
        let start = base.start;
        let c = self.g.font.c;
        let over = sup.map(|n| self.list(n, style.sup(), None));
        let under = sub.map(|n| self.list(n, style.sub(), None));
        let w = base
            .w
            .max(over.map_or(0.0, |b| b.w))
            .max(under.map_or(0.0, |b| b.w));
        let mut base = base;
        let dx = (w - base.w) * 0.5;
        self.shift(&mut base, dx, 0.0);
        let (mut h, mut d) = (base.h, base.d);
        if let Some(mut o) = over {
            let (gap, rise) = if stretched {
                (c.stretch_stack_gap_above_min, c.stretch_stack_top_shift_up)
            } else {
                (c.upper_limit_gap_min, c.upper_limit_baseline_rise_min)
            };
            let lift = self.c(style, rise).max(self.c(style, gap) + o.d);
            let x = (w - o.w) * 0.5 + base.italic * 0.5;
            self.shift(&mut o, x, base.h + lift);
            h = h.max(o.h);
        }
        if let Some(mut u) = under {
            let (gap, drop) = if stretched {
                (
                    c.stretch_stack_gap_below_min,
                    c.stretch_stack_bottom_shift_down,
                )
            } else {
                (c.lower_limit_gap_min, c.lower_limit_baseline_drop_min)
            };
            let fall = self.c(style, drop).max(self.c(style, gap) + u.h);
            let x = (w - u.w) * 0.5 - base.italic * 0.5;
            self.shift(&mut u, x, -(base.d + fall));
            d = d.max(u.d);
        }
        Bx {
            w,
            h,
            d,
            start,
            end: self.mark(),
            ..Bx::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn frac(
        &mut self,
        num: &[Node],
        den: &[Node],
        rule: Option<Dim>,
        left: Option<char>,
        right: Option<char>,
        level: Option<Level>,
        style: Style,
    ) -> Bx {
        let outer = style;
        let style = level.map_or(style, |level| style.at(level));
        let c = self.g.font.c;
        let start = self.mark();
        let mut n = self.list(num, style.num(), None);
        let mut m = self.list(den, style.den(), None);
        let display = style.level == Level::Display;
        let t = match rule {
            Some(dim) => self.dim(dim, style).max(0.0),
            None => self.c(style, c.fraction_rule_thickness),
        };
        let axis = self.axis(style);
        let (up, down) = if t > 0.0 {
            let (shift_up, shift_down, gap_num, gap_den) = if display {
                (
                    c.fraction_numerator_display_style_shift_up,
                    c.fraction_denominator_display_style_shift_down,
                    c.fraction_num_display_style_gap_min,
                    c.fraction_denom_display_style_gap_min,
                )
            } else {
                (
                    c.fraction_numerator_shift_up,
                    c.fraction_denominator_shift_down,
                    c.fraction_numerator_gap_min,
                    c.fraction_denominator_gap_min,
                )
            };
            let up = self
                .c(style, shift_up)
                .max(axis + t * 0.5 + self.c(style, gap_num) + n.d);
            let down = self
                .c(style, shift_down)
                .max(self.c(style, gap_den) + t * 0.5 - axis + m.h);
            (up, down)
        } else {
            let (shift_up, shift_down, gap) = if display {
                (
                    c.stack_top_display_style_shift_up,
                    c.stack_bottom_display_style_shift_down,
                    c.stack_display_style_gap_min,
                )
            } else {
                (
                    c.stack_top_shift_up,
                    c.stack_bottom_shift_down,
                    c.stack_gap_min,
                )
            };
            let (mut up, mut down) = (self.c(style, shift_up), self.c(style, shift_down));
            let clear = (up - n.d) - (m.h - down);
            let gap = self.c(style, gap);
            if clear < gap {
                up += (gap - clear) * 0.5;
                down += (gap - clear) * 0.5;
            }
            (up, down)
        };
        let delimited = left.is_some() || right.is_some();
        let pad = if delimited {
            0.0
        } else {
            NULL_DELIMITER * self.em(style)
        };
        let width = n.w.max(m.w);
        let nx = pad + (width - n.w) * 0.5;
        self.shift(&mut n, nx, up);
        let mx = pad + (width - m.w) * 0.5;
        self.shift(&mut m, mx, -down);
        self.push_rule(pad, axis - t * 0.5, width, t);
        let inner = self.wrap(
            start,
            width + 2.0 * pad,
            n.h.max(axis + t * 0.5),
            m.d.max(t * 0.5 - axis),
        );
        if !delimited {
            return inner;
        }
        self.around(inner, left, right, outer, start)
    }

    /// `inner` between delimiters grown to it.
    fn around(
        &mut self,
        inner: Bx,
        left: Option<char>,
        right: Option<char>,
        style: Style,
        start: u32,
    ) -> Bx {
        let size = self.delimiter_size(inner.h, inner.d, style);
        let mut l = self.delimiter(left, size, style);
        let mut inner = inner;
        let mut r = self.delimiter(right, size, style);
        let lw = l.w;
        self.shift(&mut l, 0.0, 0.0);
        self.shift(&mut inner, lw, 0.0);
        self.shift(&mut r, lw + inner.w, 0.0);
        self.wrap(
            start,
            lw + inner.w + r.w,
            inner.h.max(l.h).max(r.h),
            inner.d.max(l.d).max(r.d),
        )
    }

    fn root(&mut self, index: Option<&[Node]>, body: &[Node], style: Style) -> Bx {
        let c = self.g.font.c;
        let start = self.mark();
        let mut b = self.list(body, style.cramp(), None);
        let t = self.c(style, c.radical_rule_thickness);
        let mut gap = self.c(
            style,
            if style.level == Level::Display {
                c.radical_display_style_vertical_gap
            } else {
                c.radical_vertical_gap
            },
        );
        let extra = self.c(style, c.radical_extra_ascender);
        let target = b.h + b.d + gap + t;
        let mut surd = self.stretch('√', target, true, style);
        let total = surd.h + surd.d;
        if total > target {
            gap += (total - target) * 0.5;
        }
        let top = b.h + gap + t;
        let dy = top - surd.h;
        self.shift(&mut surd, 0.0, dy);
        // The index, its bottom raised up the surd, kerned in before it.
        let mut x = 0.0;
        let mut h = top + extra;
        if let Some(index) = index {
            let mut i = self.list(index, Style::DISPLAY.at(Level::ScriptScript), None);
            let before = self.c(style, c.radical_kern_before_degree);
            let after = self.c(style, c.radical_kern_after_degree);
            let raise = c.radical_degree_bottom_raise_percent / 100.0 * total;
            let bottom = surd.h - total;
            let lift = bottom + raise + i.d;
            self.shift(&mut i, before, lift);
            h = h.max(i.h);
            x = (before + i.w + after).max(0.0);
            if before + i.w + after < 0.0 {
                // The index reaches back past the start: move it in.
                let back = -(before + i.w + after);
                self.shift(&mut i, back, 0.0);
            }
        }
        self.shift(&mut surd, x, 0.0);
        let bx = x + surd.w;
        self.shift(&mut b, bx, 0.0);
        self.push_rule(bx, top - t, b.w, t);
        let d = b.d.max(surd.d);
        self.wrap(start, bx + b.w, h, d)
    }

    fn fenced(
        &mut self,
        left: Option<char>,
        right: Option<char>,
        body: &[Node],
        style: Style,
    ) -> Bx {
        let start = self.mark();
        let middles = body.iter().any(|n| matches!(n, Node::Middle(_)));
        let saved = self.middle.take();
        let mut inner = self.list(body, style, None);
        if middles {
            // Lay the body out again, its middle delimiters grown to it.
            let size = self.delimiter_size(inner.h, inner.d, style);
            self.items.truncate(inner.start as usize);
            self.middle = Some(size);
            inner = self.list(body, style, None);
        }
        self.middle = saved;
        inner.glyph = None;
        self.around(inner, left, right, style, start)
    }

    fn accent(
        &mut self,
        mark: char,
        stretchy: bool,
        under: bool,
        body: &[Node],
        style: Style,
    ) -> Bx {
        let c = self.g.font.c;
        let start = self.mark();
        let dotless_letter = matches!(body, [Node::Char { c: 'i' | 'j', .. }]);
        let saved = self.dotless;
        self.dotless = dotless_letter && !under;
        let b = self.list(body, if under { style } else { style.cramp() }, None);
        self.dotless = saved;
        let arrow = !matches!(mark, '\u{300}'..='\u{36f}' | '\u{20d0}'..='\u{20ff}');
        let mut a = if stretchy {
            self.stretch(mark, b.w, false, style)
        } else {
            let g = self.glyph_of(mark, style);
            self.glyph_box(g, style)
        };
        let k = self.k(style);
        let mark_glyph = a.glyph;
        let ink = mark_glyph.map(|g| self.g.ink(g));
        let mark_attach = match (mark_glyph, ink) {
            (Some(g), Some(ink)) => {
                self.g
                    .top_accent(g)
                    .map(|v| v * k)
                    .unwrap_or(if a.w > 0.0 && !arrow {
                        a.w * 0.5
                    } else {
                        (ink.x_min + ink.x_max) * 0.5 * k
                    })
            }
            _ => a.w * 0.5,
        };
        let base_attach = b.accent.unwrap_or(b.w * 0.5);
        let x = base_attach - mark_attach;
        let (h, d) = if under {
            let gap = self.c(style, c.underbar_vertical_gap);
            let dy = -(b.d + gap) - a.h;
            self.shift(&mut a, x, dy);
            (b.h, b.d.max(a.d))
        } else {
            let dy = if arrow || stretchy && mark_glyph.is_none() {
                // A grown arrow sits clear of its base like a bar.
                b.h + self.c(style, c.overbar_vertical_gap) + a.d
            } else {
                b.h - b.h.min(self.c(style, c.accent_base_height))
            };
            self.shift(&mut a, x, dy);
            (b.h.max(a.h), b.d)
        };
        let mut out = self.wrap(start, b.w, h, d);
        out.italic = b.italic;
        out
    }

    fn line(&mut self, over: bool, body: &[Node], style: Style) -> Bx {
        let c = self.g.font.c;
        let start = self.mark();
        if over {
            let b = self.list(body, style.cramp(), None);
            let t = self.c(style, c.overbar_rule_thickness);
            let gap = self.c(style, c.overbar_vertical_gap);
            let extra = self.c(style, c.overbar_extra_ascender);
            self.push_rule(0.0, b.h + gap, b.w, t);
            self.wrap(start, b.w, b.h + gap + t + extra, b.d)
        } else {
            let b = self.list(body, style, None);
            let t = self.c(style, c.underbar_rule_thickness);
            let gap = self.c(style, c.underbar_vertical_gap);
            let extra = self.c(style, c.underbar_extra_descender);
            self.push_rule(0.0, -(b.d + gap + t), b.w, t);
            self.wrap(start, b.w, b.h, b.d + gap + t + extra)
        }
    }

    fn brace(&mut self, mark: char, under: bool, body: &[Node], style: Style) -> Bx {
        let c = self.g.font.c;
        let start = self.mark();
        let mut b = self.list(body, style, None);
        let mut m = self.stretch(mark, b.w, false, style);
        let w = b.w.max(m.w);
        let bx = (w - b.w) * 0.5;
        self.shift(&mut b, bx, 0.0);
        let mx = (w - m.w) * 0.5;
        if under {
            let gap = self.c(style, c.stretch_stack_gap_above_min);
            let dy = -(b.d + gap) - m.h;
            self.shift(&mut m, mx, dy);
            self.wrap(start, w, b.h, m.d.max(b.d))
        } else {
            let gap = self.c(style, c.stretch_stack_gap_below_min);
            let dy = b.h + gap + m.d;
            self.shift(&mut m, mx, dy);
            self.wrap(start, w, m.h.max(b.h), b.d)
        }
    }

    fn arrow(&mut self, mark: char, over: &[Node], under: &[Node], style: Style) -> Bx {
        let c = self.g.font.c;
        let start = self.mark();
        let em = self.em(style);
        let mut o = (!over.is_empty()).then(|| self.list(over, style.sup(), None));
        let mut u = (!under.is_empty()).then(|| self.list(under, style.sub(), None));
        let text = o.map_or(0.0, |b| b.w).max(u.map_or(0.0, |b| b.w));
        let target = (text + 0.8 * em).max(1.5 * em);
        let mut a = if mark == '=' {
            self.equals(target, style)
        } else {
            self.stretch(mark, target, false, style)
        };
        let w = a.w.max(text);
        let ax = (w - a.w) * 0.5;
        self.shift(&mut a, ax, 0.0);
        let (mut h, mut d) = (a.h, a.d);
        if let Some(o) = o.as_mut() {
            let lift = self
                .c(style, c.stretch_stack_top_shift_up)
                .max(a.h + self.c(style, c.stretch_stack_gap_above_min) + o.d);
            let ox = (w - o.w) * 0.5;
            self.shift(o, ox, lift);
            h = h.max(o.h);
        }
        if let Some(u) = u.as_mut() {
            let fall = self
                .c(style, c.stretch_stack_bottom_shift_down)
                .max(a.d + self.c(style, c.stretch_stack_gap_below_min) + u.h);
            let ux = (w - u.w) * 0.5;
            self.shift(u, ux, -fall);
            d = d.max(u.d);
        }
        self.wrap(start, w, h, d)
    }

    /// An equals sign `w` wide: its two bars as rules where its glyph
    /// draws them.
    fn equals(&mut self, w: f32, style: Style) -> Bx {
        let g = self.glyph_of('=', style);
        let k = self.k(style);
        let ink = self.g.ink(g);
        let t = self.c(style, self.g.font.c.fraction_rule_thickness);
        let start = self.mark();
        let (lo, hi) = (ink.y_min * k, ink.y_max * k);
        self.push_rule(0.0, lo, w, t);
        self.push_rule(0.0, hi - t, w, t);
        self.wrap(start, w, hi, (-lo).max(0.0))
    }

    fn boxed(&mut self, body: &[Node], style: Style) -> Bx {
        let start = self.mark();
        let mut b = self.list(body, style, None);
        let t = self.c(style, self.g.font.c.fraction_rule_thickness);
        let pad = 0.3 * self.em(style);
        self.shift(&mut b, t + pad, 0.0);
        let (w, h, d) = (b.w + 2.0 * (t + pad), b.h + pad + t, b.d + pad + t);
        self.push_rule(0.0, -d, w, t);
        self.push_rule(0.0, h - t, w, t);
        self.push_rule(0.0, -d, t, h + d);
        self.push_rule(w - t, -d, t, h + d);
        self.wrap(start, w, h, d)
    }

    fn array(&mut self, array: &Array, style: Style) -> Bx {
        let start = self.mark();
        let em = self.em(style);
        let (cell_style, strut_h, strut_d, row_gap, col_gap, outer) = match array.kind {
            ArrayKind::Matrix => (style.at(Level::Text), 0.84, 0.36, 0.0, 1.0, false),
            ArrayKind::Small => (style.at(Level::Script), 0.5, 0.2, 0.0, 0.278, false),
            ArrayKind::Cases { display } => (
                style.at(if display { Level::Display } else { Level::Text }),
                1.008,
                0.432,
                0.0,
                1.0,
                false,
            ),
            ArrayKind::Aligned => (style.at(Level::Display), 0.85, 0.35, 0.3, 1.0, false),
            ArrayKind::Gathered => (style.at(Level::Display), 0.85, 0.35, 0.3, 0.0, false),
            ArrayKind::Substack => (style, 0.0, 0.0, 0.1, 0.0, false),
        };
        let outer = outer || !array.columns.is_empty() && array.left.is_none();
        let columns = array.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        let align = |col: usize| -> ColumnAlign {
            if let Some(&a) = array.columns.get(col) {
                return a;
            }
            match array.kind {
                ArrayKind::Cases { .. } => ColumnAlign::Left,
                ArrayKind::Aligned => {
                    if col.is_multiple_of(2) {
                        ColumnAlign::Right
                    } else {
                        ColumnAlign::Left
                    }
                }
                _ => ColumnAlign::Center,
            }
        };
        // Lay every cell out, then size the rows and columns to them.
        let mut cells: Vec<Vec<Bx>> = Vec::with_capacity(array.rows.len());
        let mut widths = vec![0.0f32; columns];
        for row in &array.rows {
            let mut laid = Vec::with_capacity(row.cells.len());
            for (col, cell) in row.cells.iter().enumerate() {
                let lead = (array.kind == ArrayKind::Aligned && col % 2 == 1).then_some(Class::Ord);
                let b = self.list(cell, cell_style, lead);
                widths[col] = widths[col].max(b.w);
                laid.push(b);
            }
            cells.push(laid);
        }
        let gap_after = |col: usize| -> f32 {
            match array.kind {
                ArrayKind::Aligned if col.is_multiple_of(2) => 0.0,
                _ => col_gap * em,
            }
        };
        let pad = if outer { 0.5 * col_gap * em } else { 0.0 };
        let mut xs = Vec::with_capacity(columns);
        let mut x = pad;
        for (col, w) in widths.iter().enumerate() {
            xs.push(x);
            x += w;
            if col + 1 < columns {
                x += gap_after(col);
            }
        }
        let width = x + pad;
        let t = self.c(style, self.g.font.c.fraction_rule_thickness);
        // Rows from the top down: y their baselines, measured downward.
        let mut y = 0.0f32;
        let mut rules: Vec<f32> = Vec::new();
        let mut baselines = Vec::with_capacity(cells.len());
        for (r, row) in array.rows.iter().enumerate() {
            if row.rule_above {
                rules.push(y);
                y += t;
            }
            let laid = &cells[r];
            if laid.is_empty() {
                baselines.push(y);
                continue;
            }
            let h = laid.iter().fold(strut_h * em, |h, b| h.max(b.h));
            let d = laid.iter().fold(strut_d * em, |d, b| d.max(b.d));
            if r > 0 {
                y += row_gap * em;
            }
            y += h;
            baselines.push(y);
            y += d;
            if let Some(gap) = row.gap {
                y += self.dim(gap, style);
            }
        }
        let total = y;
        let top = self.axis(style) + total * 0.5;
        for (r, laid) in cells.iter_mut().enumerate() {
            for (col, b) in laid.iter_mut().enumerate() {
                let free = widths[col] - b.w;
                let dx = xs[col]
                    + match align(col) {
                        ColumnAlign::Left => 0.0,
                        ColumnAlign::Center => free * 0.5,
                        ColumnAlign::Right => free,
                    };
                self.shift(b, dx, top - baselines[r]);
            }
        }
        for &at in &rules {
            self.push_rule(0.0, top - at - t, width, t);
        }
        for &col in &array.column_rules {
            let x = if col == 0 {
                0.0
            } else if col >= columns {
                width - t
            } else {
                xs[col] - gap_after(col - 1) * 0.5 - t * 0.5
            };
            self.push_rule(x, top - total, t, total);
        }
        let inner = self.wrap(start, width, top, total - top);
        if array.left.is_none() && array.right.is_none() {
            return inner;
        }
        let (left, right) = (array.left, array.right);
        // Cases put the null delimiter's room on their open side.
        self.around(inner, left, right, style, start)
    }
}

/// The classes that space `node` from what comes before it and after it.
fn classes(node: &Node) -> (Class, Class) {
    let one = |c| (c, c);
    match node {
        Node::Char { class, .. } => one(*class),
        Node::OpName { .. } => one(Class::Op),
        Node::Scripts { base, .. } => classes(base),
        Node::Frac { .. } | Node::Fenced { .. } => one(Class::Inner),
        Node::Middle(_) => (Class::Close, Class::Open),
        Node::Delim { class, .. } => one(*class),
        Node::Brace { .. } => one(Class::Op),
        Node::Stack { class, base, .. } => match class {
            Some(c) => one(*c),
            None => match base.as_slice() {
                [only] => classes(only),
                _ => one(Class::Ord),
            },
        },
        Node::Arrow { .. } | Node::Not(_) => one(Class::Rel),
        Node::Array(array) => {
            if array.left.is_some() || array.right.is_some() {
                one(Class::Inner)
            } else {
                one(Class::Ord)
            }
        }
        Node::Class { class, .. } => one(*class),
        Node::Colored { body, .. } => match body.as_slice() {
            [only] => classes(only),
            _ => one(Class::Ord),
        },
        _ => one(Class::Ord),
    }
}

#[cfg(test)]
mod tests;
