//! A grid cell: one character and how it draws.

/// A cell's foreground or background color as the program set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Color {
    /// The palette's default foreground or background.
    #[default]
    Default,
    /// One of the 256 indexed colors: 0–15 the palette's ANSI colors,
    /// 16–231 the 6×6×6 cube, 232–255 the gray ramp.
    Indexed(u8),
    /// A 24-bit sRGB color.
    Rgb(u8, u8, u8),
}

/// A cell's rendition flags, a bitset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Flags(pub u16);

impl Flags {
    /// No flags.
    pub const NONE: Flags = Flags(0);
    /// Bold, or increased intensity.
    pub const BOLD: Flags = Flags(1 << 0);
    /// Faint, or decreased intensity.
    pub const DIM: Flags = Flags(1 << 1);
    /// Italic.
    pub const ITALIC: Flags = Flags(1 << 2);
    /// A single underline (also a curly, dotted or dashed one).
    pub const UNDERLINE: Flags = Flags(1 << 3);
    /// A double underline.
    pub const DOUBLE_UNDERLINE: Flags = Flags(1 << 4);
    /// Blinking; kept but drawn steady.
    pub const BLINK: Flags = Flags(1 << 5);
    /// Foreground and background swapped.
    pub const INVERSE: Flags = Flags(1 << 6);
    /// Drawn without its glyph.
    pub const HIDDEN: Flags = Flags(1 << 7);
    /// Struck through.
    pub const STRIKE: Flags = Flags(1 << 8);
    /// The first cell of a character two cells wide.
    pub const WIDE: Flags = Flags(1 << 9);
    /// The second cell of a character two cells wide, which draws nothing
    /// of its own.
    pub const SPACER: Flags = Flags(1 << 10);

    /// The flags a rendition (SGR) sets, as opposed to the cell's layout.
    pub const STYLE: Flags = Flags(0x01ff);

    /// Whether every flag of `other` is set.
    #[inline]
    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any flag of `other` is set.
    #[inline]
    pub const fn intersects(self, other: Flags) -> bool {
        self.0 & other.0 != 0
    }

    /// Set or clear the flags of `other`.
    #[inline]
    pub fn set(&mut self, other: Flags, on: bool) {
        if on {
            self.0 |= other.0;
        } else {
            self.0 &= !other.0;
        }
    }

    /// These flags with those of `other` too.
    #[inline]
    pub const fn with(self, other: Flags) -> Flags {
        Flags(self.0 | other.0)
    }

    /// These flags without those of `other`.
    #[inline]
    pub const fn without(self, other: Flags) -> Flags {
        Flags(self.0 & !other.0)
    }
}

/// The bits of [`Cell::code`] holding the character; the flags take the
/// bits above.
const CHAR_BITS: u32 = 21;
const CHAR_MASK: u32 = (1 << CHAR_BITS) - 1;
const _: () = assert!(Flags::SPACER.0 as u32 >> (32 - CHAR_BITS) == 0);

/// One cell of the grid: a character, its colors and its flags, in twelve
/// bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cell {
    /// The character in the low 21 bits, the flags above them.
    code: u32,
    pub fg: Color,
    pub bg: Color,
}

impl std::fmt::Debug for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cell")
            .field("ch", &self.ch())
            .field("fg", &self.fg)
            .field("bg", &self.bg)
            .field("flags", &self.flags())
            .finish()
    }
}

impl Default for Cell {
    fn default() -> Self {
        Cell::BLANK
    }
}

impl Cell {
    /// A blank cell in the default colors.
    pub const BLANK: Cell = Cell::new(' ', Color::Default, Color::Default, Flags::NONE);

    /// A cell showing `ch` in `fg` on `bg` with `flags`.
    #[inline]
    pub const fn new(ch: char, fg: Color, bg: Color, flags: Flags) -> Cell {
        Cell {
            code: ch as u32 | (flags.0 as u32) << CHAR_BITS,
            fg,
            bg,
        }
    }

    /// A blank cell erased with background `bg`.
    #[inline]
    pub const fn erased(bg: Color) -> Cell {
        Cell::new(' ', Color::Default, bg, Flags::NONE)
    }

    /// The character it shows; a space when blank. The second cell of a
    /// wide character holds a space and [`Flags::SPACER`].
    #[inline]
    pub fn ch(&self) -> char {
        char::from_u32(self.code & CHAR_MASK).unwrap_or(' ')
    }

    /// Whether it shows `ch`.
    #[inline]
    pub const fn is_char(&self, ch: char) -> bool {
        self.code & CHAR_MASK == ch as u32
    }

    /// Its flags.
    #[inline]
    pub const fn flags(&self) -> Flags {
        Flags((self.code >> CHAR_BITS) as u16)
    }

    /// Shows `ch` instead.
    #[inline]
    pub fn set_ch(&mut self, ch: char) {
        self.code = (self.code & !CHAR_MASK) | ch as u32;
    }

    /// Takes `flags` instead.
    #[inline]
    pub fn set_flags(&mut self, flags: Flags) {
        self.code = (self.code & CHAR_MASK) | u32::from(flags.0) << CHAR_BITS;
    }

    /// Whether it is a blank in the default colors, which a line can drop
    /// from its end.
    #[inline]
    pub fn is_default_blank(&self) -> bool {
        *self == Cell::BLANK
    }
}

/// The rendition new characters are written with: colors and style flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
}

impl Pen {
    /// The cell showing `ch` in this rendition.
    #[inline]
    pub const fn cell(self, ch: char) -> Cell {
        Cell::new(ch, self.fg, self.bg, self.flags)
    }
}
