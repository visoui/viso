//! The colors a terminal draws in: sixteen ANSI colors, the default
//! foreground and background, and the cursor's.
//!
//! Indexed colors 16–231 are the 6×6×6 cube and 232–255 the gray ramp,
//! worked out once when the palette is made; a 24-bit color is converted
//! from sRGB through a table, so resolving a cell's color is a lookup.

use std::sync::OnceLock;

use viso_math::srgb_to_linear;
use viso_ui::Rgba;

use crate::cell::{Cell, Color, Flags};

/// The linear value of each 8-bit sRGB channel value.
fn linear_table() -> &'static [f32; 256] {
    static TABLE: OnceLock<[f32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0)))
}

/// An opaque color from 8-bit sRGB channels.
pub fn srgb(r: u8, g: u8, b: u8) -> Rgba {
    let t = linear_table();
    Rgba::new(t[r as usize], t[g as usize], t[b as usize], 1.0)
}

/// What a terminal draws in.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    /// All 256 indexed colors: the 16 ANSI colors, then the cube and the
    /// gray ramp.
    indexed: [Rgba; 256],
    /// Text in the default color.
    pub foreground: Rgba,
    /// The background of cells in the default color, and of the view.
    pub background: Rgba,
    /// The cursor.
    pub cursor: Rgba,
    /// The character under a block cursor.
    pub cursor_text: Rgba,
    /// Draw bold text in the default or a dark ANSI color in its bright
    /// counterpart.
    pub bold_is_bright: bool,
}

/// The 16 ANSI colors of the default palette, as 8-bit sRGB.
const ANSI: [(u8, u8, u8); 16] = [
    (0x1d, 0x1f, 0x21),
    (0xcc, 0x34, 0x2b),
    (0x19, 0x8f, 0x44),
    (0xc4, 0xa0, 0x00),
    (0x3b, 0x6f, 0xd8),
    (0xa3, 0x45, 0xbf),
    (0x39, 0x9f, 0xb3),
    (0xc5, 0xc8, 0xc6),
    (0x6c, 0x72, 0x78),
    (0xf0, 0x5d, 0x55),
    (0x3c, 0xc7, 0x6b),
    (0xf2, 0xce, 0x3b),
    (0x6c, 0x9e, 0xf8),
    (0xc7, 0x7d, 0xe6),
    (0x5f, 0xd2, 0xe6),
    (0xff, 0xff, 0xff),
];

impl Default for Palette {
    fn default() -> Self {
        Palette::dark()
    }
}

impl Palette {
    /// A palette of `ansi`, the 16 ANSI colors, over `background` in
    /// `foreground`.
    pub fn new(ansi: [Rgba; 16], foreground: Rgba, background: Rgba) -> Palette {
        let mut indexed = [Rgba::TRANSPARENT; 256];
        indexed[..16].copy_from_slice(&ansi);
        let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        for i in 0..216u8 {
            let (r, g, b) = (i / 36, (i / 6) % 6, i % 6);
            indexed[16 + i as usize] = srgb(level(r), level(g), level(b));
        }
        for i in 0..24u8 {
            let v = 8 + i * 10;
            indexed[232 + i as usize] = srgb(v, v, v);
        }
        Palette {
            indexed,
            foreground,
            background,
            cursor: foreground,
            cursor_text: background,
            bold_is_bright: false,
        }
    }

    /// Light text on a dark background.
    pub fn dark() -> Palette {
        let ansi = ANSI.map(|(r, g, b)| srgb(r, g, b));
        Palette::new(ansi, srgb(0xd8, 0xdb, 0xdf), srgb(0x16, 0x18, 0x1c))
    }

    /// Dark text on a light background.
    pub fn light() -> Palette {
        let mut ansi = ANSI.map(|(r, g, b)| srgb(r, g, b));
        ansi[7] = srgb(0x5c, 0x5f, 0x66);
        ansi[15] = srgb(0x1d, 0x1f, 0x21);
        Palette::new(ansi, srgb(0x1f, 0x22, 0x27), srgb(0xfa, 0xfa, 0xfa))
    }

    /// Indexed color `i`.
    #[inline]
    pub fn indexed(&self, i: u8) -> Rgba {
        self.indexed[i as usize]
    }

    /// Sets indexed color `i`.
    pub fn set_indexed(&mut self, i: u8, color: Rgba) {
        self.indexed[i as usize] = color;
    }

    /// `color` as a foreground, `bold` or not.
    #[inline]
    pub fn fg(&self, color: Color, bold: bool) -> Rgba {
        match color {
            Color::Default if bold && self.bold_is_bright => self.indexed[15],
            Color::Default => self.foreground,
            Color::Indexed(i) if bold && self.bold_is_bright && i < 8 => {
                self.indexed[i as usize + 8]
            }
            Color::Indexed(i) => self.indexed[i as usize],
            Color::Rgb(r, g, b) => srgb(r, g, b),
        }
    }

    /// `color` as a background.
    #[inline]
    pub fn bg(&self, color: Color) -> Rgba {
        match color {
            Color::Default => self.background,
            Color::Indexed(i) => self.indexed[i as usize],
            Color::Rgb(r, g, b) => srgb(r, g, b),
        }
    }

    /// The ink and the fill `cell` draws in, inverse and dim and hidden
    /// applied; the fill is `None` for the default background.
    pub fn resolve(&self, cell: &Cell) -> (Rgba, Option<Rgba>) {
        let f = cell.flags();
        let bold = f.contains(Flags::BOLD);
        let (mut ink, fill) = if f.contains(Flags::INVERSE) {
            let ink = match cell.bg {
                Color::Default => self.background,
                c => self.bg(c),
            };
            let fill = match cell.fg {
                Color::Default => self.foreground,
                c => self.fg(c, bold),
            };
            (ink, Some(fill))
        } else {
            let fill = match cell.bg {
                Color::Default => None,
                c => Some(self.bg(c)),
            };
            (self.fg(cell.fg, bold), fill)
        };
        let under = fill.unwrap_or(self.background);
        if f.contains(Flags::DIM) {
            ink = mix(ink, under, 0.5);
        }
        if f.contains(Flags::HIDDEN) {
            ink = under;
        }
        (ink, fill)
    }
}

/// `a` moved `t` of the way to `b`.
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba::new(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cube_and_ramp_are_worked_out() {
        let p = Palette::dark();
        assert_eq!(p.indexed(16), srgb(0, 0, 0));
        assert_eq!(p.indexed(196), srgb(255, 0, 0));
        assert_eq!(p.indexed(231), srgb(255, 255, 255));
        assert_eq!(p.indexed(232), srgb(8, 8, 8));
        assert_eq!(p.indexed(255), srgb(238, 238, 238));
        assert_eq!(p.fg(Color::Rgb(1, 2, 3), false), srgb(1, 2, 3));
    }

    #[test]
    fn inverse_swaps_and_default_background_is_no_fill() {
        let p = Palette::dark();
        let mut cell = Cell::BLANK;
        assert_eq!(p.resolve(&cell), (p.foreground, None));
        cell.set_flags(Flags::INVERSE);
        assert_eq!(p.resolve(&cell), (p.background, Some(p.foreground)));
        cell.set_flags(Flags::HIDDEN);
        cell.bg = Color::Indexed(1);
        assert_eq!(p.resolve(&cell), (p.indexed(1), Some(p.indexed(1))));
    }
}
