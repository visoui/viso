//! A terminal view: an escape-sequence parser for a VT100/xterm subset,
//! the screen it drives, and a widget that draws that screen and sends
//! back what the user types.
//!
//! The model needs no UI and runs anywhere:
//!
//! - [`Parser`] reads the byte stream a program writes, in pieces of any
//!   size, and hands text, controls and sequences to a [`Handler`].
//! - [`Screen`] is that handler: a grid of [`Cell`]s with a cursor, a
//!   scroll region, the primary and the alternate screen, a scrollback of
//!   lines scrolled off the top, and the modes programs set.
//! - [`Terminal`] pairs the two: [`Terminal::feed`] writes the stream to
//!   the screen.
//!
//! The widget, [`terminal`], draws a [`Terminal`]: each visible row as a
//! text node of colored spans, and every background, the cursor and the
//! underlines and strikes as one batch of quads under them. Only rows whose
//! content changed are shaped again; a row that only scrolled moves. Its
//! [`TerminalHandle`] feeds it output, resizes it and reads it; its
//! `on_input` hears the bytes the user's keys, text and pastes send.
//!
//! Supported: C0 controls (BEL, BS, HT, LF/VT/FF, CR, SO/SI); `ESC 7 8 D E M
//! c H = >`, charset designation (DEC line drawing), `ESC # 8`; CSI cursor
//! movement (CUU CUD CUF CUB CNL CPL CHA CUP HVP VPA VPR HPR HPA), erasing
//! (ED 0–3, EL 0–2, ECH), editing (ICH DCH IL DL), scrolling (SU SD and
//! DECSTBM), tab stops (HTS TBC CHT CBT), REP, SGR (bold, dim, italic,
//! underline and its styles, blink, inverse, hidden, strike, their resets,
//! the 16 colors and their bright forms, 256 colors and 24-bit color in
//! semicolon and colon forms), SM/RM 4 and 20, DECSET/DECRST 1 6 7 25 47
//! 1047 1048 1049 1004 2004, DECSCUSR, DECSTR, DSR/CPR and DA replies, OSC 0
//! and 2 titles. Anything else is read and ignored. Combining marks and
//! other zero-width characters are dropped.
//!
//! ```
//! use viso_terminal::Terminal;
//!
//! let mut term = Terminal::new(20, 3, 100);
//! term.feed(b"\x1b[1;32mok\x1b[0m done\r\n");
//! assert_eq!(term.screen().row_text(0), "ok done");
//! assert_eq!(term.screen().cursor().row, 1);
//! ```

mod cell;
mod grid;
mod keys;
mod palette;
mod parser;
mod screen;
mod view;
mod width;

pub use cell::{Cell, Color, Flags, Pen};
pub use grid::{Line, RowStamp};
pub use keys::encode_key;
pub use palette::{Palette, srgb};
pub use parser::{Handler, MAX_OSC, MAX_PARAMS, Params, Parser};
pub use screen::{
    CursorPos, CursorShape, DEFAULT_COLS, DEFAULT_ROWS, DEFAULT_SCROLLBACK, Modes, Screen, Terminal,
};
pub use view::{TerminalHandle, TerminalView, terminal};
pub use width::char_width;
