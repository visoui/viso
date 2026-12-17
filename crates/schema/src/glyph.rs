//! The small glyphs controls draw — checks, chevrons, a cross, a
//! magnifier — as plain outlines in a box [`SIDE`] across: the one geometry
//! the runtime's controls, the view's `Icon` node and the web export draw.

use alloc::string::String;
use core::fmt::Write;

/// The side of a glyph's box, in dp.
pub const SIDE: f32 = 16.0;

/// One step of a glyph's outline, in its box's space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    /// Starts a new piece at `(x, y)`.
    Move(f32, f32),
    /// A straight line to `(x, y)`.
    Line(f32, f32),
    /// A cubic curve through two control points to its end:
    /// `[x1, y1, x2, y2, x, y]`.
    Cubic([f32; 6]),
    /// Closes the piece back to its start.
    Close,
}

/// A glyph's outline and how it is inked: stroked `stroke` wide, with round
/// caps and joins, or filled when `stroke` is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphPath {
    pub segs: &'static [Seg],
    pub stroke: Option<f32>,
}

/// A built-in glyph. Its discriminant is its index in a `.vs` `IconName`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Glyph {
    /// A check mark.
    Check,
    /// A cross: what closes.
    Cross,
    /// A plus: what adds.
    Plus,
    /// A minus: what takes away.
    Minus,
    /// A chevron pointing up.
    ChevronUp,
    /// A chevron pointing down: a list that opens below.
    ChevronDown,
    /// A chevron pointing toward the start of lines: back.
    ChevronStart,
    /// A chevron pointing toward the end of lines: a submenu's.
    ChevronEnd,
    /// Two chevrons, up over down: a list that opens over its button.
    ChevronsUpDown,
    /// A magnifier: a lens with its handle toward the bottom end.
    Search,
    /// A page of a calendar.
    Calendar,
    /// A filled dot: a radio item's.
    Dot,
    /// Three lines: a menu.
    Menu,
    /// Three dots: more.
    More,
}

impl Glyph {
    /// Every glyph, by discriminant.
    pub const ALL: [Glyph; 14] = [
        Glyph::Check,
        Glyph::Cross,
        Glyph::Plus,
        Glyph::Minus,
        Glyph::ChevronUp,
        Glyph::ChevronDown,
        Glyph::ChevronStart,
        Glyph::ChevronEnd,
        Glyph::ChevronsUpDown,
        Glyph::Search,
        Glyph::Calendar,
        Glyph::Dot,
        Glyph::Menu,
        Glyph::More,
    ];

    /// The glyph at `index` of [`ALL`](Self::ALL).
    pub fn at(index: i64) -> Option<Glyph> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }

    /// Its name, as a `.vs` `IconName` spells it.
    pub fn name(self) -> &'static str {
        match self {
            Glyph::Check => "check",
            Glyph::Cross => "cross",
            Glyph::Plus => "plus",
            Glyph::Minus => "minus",
            Glyph::ChevronUp => "chevron_up",
            Glyph::ChevronDown => "chevron_down",
            Glyph::ChevronStart => "chevron_start",
            Glyph::ChevronEnd => "chevron_end",
            Glyph::ChevronsUpDown => "chevrons_up_down",
            Glyph::Search => "search",
            Glyph::Calendar => "calendar",
            Glyph::Dot => "dot",
            Glyph::Menu => "menu",
            Glyph::More => "more",
        }
    }

    /// Its outline and ink.
    pub fn path(self) -> GlyphPath {
        let (segs, stroke): (&'static [Seg], Option<f32>) = match self {
            Glyph::Check => (&CHECK, Some(1.8)),
            Glyph::Cross => (&CROSS, Some(1.5)),
            Glyph::Plus => (&PLUS, Some(1.5)),
            Glyph::Minus => (&MINUS, Some(1.5)),
            Glyph::ChevronUp => (&CHEVRON_UP, Some(1.5)),
            Glyph::ChevronDown => (&CHEVRON_DOWN, Some(1.5)),
            Glyph::ChevronStart => (&CHEVRON_START, Some(1.5)),
            Glyph::ChevronEnd => (&CHEVRON_END, Some(1.5)),
            Glyph::ChevronsUpDown => (&CHEVRONS_UP_DOWN, Some(1.5)),
            Glyph::Search => (&SEARCH, Some(1.6)),
            Glyph::Calendar => (&CALENDAR, Some(1.3)),
            Glyph::Dot => (&DOT, None),
            Glyph::Menu => (&MENU, Some(1.5)),
            Glyph::More => (&MORE, None),
        };
        GlyphPath { segs, stroke }
    }

    /// Its outline as an SVG path's `d`.
    pub fn path_data(self) -> String {
        let mut d = String::new();
        for seg in self.path().segs {
            if !d.is_empty() {
                d.push(' ');
            }
            let _ = match *seg {
                Seg::Move(x, y) => write!(d, "M{x} {y}"),
                Seg::Line(x, y) => write!(d, "L{x} {y}"),
                Seg::Cubic([x1, y1, x2, y2, x, y]) => {
                    write!(d, "C{x1} {y1} {x2} {y2} {x} {y}")
                }
                Seg::Close => write!(d, "Z"),
            };
        }
        d
    }
}

/// A circle of radius `r` about `(x, y)`, as four cubic quarters.
pub const fn circle(x: f32, y: f32, r: f32) -> [Seg; 6] {
    let k = 0.552_284_8 * r;
    [
        Seg::Move(x + r, y),
        Seg::Cubic([x + r, y + k, x + k, y + r, x, y + r]),
        Seg::Cubic([x - k, y + r, x - r, y + k, x - r, y]),
        Seg::Cubic([x - r, y - k, x - k, y - r, x, y - r]),
        Seg::Cubic([x + k, y - r, x + r, y - k, x + r, y]),
        Seg::Close,
    ]
}

const CHECK: [Seg; 3] = [
    Seg::Move(3.5, 8.5),
    Seg::Line(6.5, 11.5),
    Seg::Line(12.5, 4.5),
];

const CROSS: [Seg; 4] = [
    Seg::Move(4.5, 4.5),
    Seg::Line(11.5, 11.5),
    Seg::Move(11.5, 4.5),
    Seg::Line(4.5, 11.5),
];

const PLUS: [Seg; 4] = [
    Seg::Move(8.0, 3.5),
    Seg::Line(8.0, 12.5),
    Seg::Move(3.5, 8.0),
    Seg::Line(12.5, 8.0),
];

const MINUS: [Seg; 2] = [Seg::Move(3.5, 8.0), Seg::Line(12.5, 8.0)];

const CHEVRON_UP: [Seg; 3] = [
    Seg::Move(4.0, 10.0),
    Seg::Line(8.0, 6.0),
    Seg::Line(12.0, 10.0),
];

const CHEVRON_DOWN: [Seg; 3] = [
    Seg::Move(4.0, 6.0),
    Seg::Line(8.0, 10.0),
    Seg::Line(12.0, 6.0),
];

const CHEVRON_START: [Seg; 3] = [
    Seg::Move(10.0, 4.0),
    Seg::Line(6.0, 8.0),
    Seg::Line(10.0, 12.0),
];

const CHEVRON_END: [Seg; 3] = [
    Seg::Move(6.0, 4.0),
    Seg::Line(10.0, 8.0),
    Seg::Line(6.0, 12.0),
];

const CHEVRONS_UP_DOWN: [Seg; 6] = [
    Seg::Move(5.0, 6.0),
    Seg::Line(8.0, 3.0),
    Seg::Line(11.0, 6.0),
    Seg::Move(5.0, 10.0),
    Seg::Line(8.0, 13.0),
    Seg::Line(11.0, 10.0),
];

const SEARCH: [Seg; 8] = {
    let [a, b, c, d, e, f] = circle(7.0, 7.0, 4.5);
    [
        a,
        b,
        c,
        d,
        e,
        f,
        Seg::Move(10.4, 10.4),
        Seg::Line(13.5, 13.5),
    ]
};

const CALENDAR: [Seg; 11] = [
    Seg::Move(3.0, 4.0),
    Seg::Line(13.0, 4.0),
    Seg::Line(13.0, 13.5),
    Seg::Line(3.0, 13.5),
    Seg::Close,
    Seg::Move(3.0, 7.0),
    Seg::Line(13.0, 7.0),
    Seg::Move(5.75, 2.25),
    Seg::Line(5.75, 4.5),
    Seg::Move(10.25, 2.25),
    Seg::Line(10.25, 4.5),
];

const DOT: [Seg; 6] = circle(SIDE * 0.5, SIDE * 0.5, 3.5);

const MENU: [Seg; 6] = [
    Seg::Move(3.0, 4.5),
    Seg::Line(13.0, 4.5),
    Seg::Move(3.0, 8.0),
    Seg::Line(13.0, 8.0),
    Seg::Move(3.0, 11.5),
    Seg::Line(13.0, 11.5),
];

const MORE: [Seg; 18] = {
    let [a, b, c, d, e, f] = circle(3.5, 8.0, 1.5);
    let [g, h, i, j, k, l] = circle(8.0, 8.0, 1.5);
    let [m, n, o, p, q, r] = circle(12.5, 8.0, 1.5);
    [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, r]
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_is_at_its_discriminant() {
        for (i, glyph) in Glyph::ALL.into_iter().enumerate() {
            assert_eq!(glyph as usize, i);
            assert_eq!(Glyph::at(i as i64), Some(glyph));
        }
        assert_eq!(Glyph::at(-1), None);
        assert_eq!(Glyph::at(14), None);
    }

    #[test]
    fn a_glyph_s_outline_is_an_svg_path() {
        assert_eq!(Glyph::Check.path_data(), "M3.5 8.5 L6.5 11.5 L12.5 4.5");
        assert!(Glyph::Dot.path_data().ends_with('Z'));
        assert_eq!(Glyph::Dot.path().stroke, None);
    }
}
