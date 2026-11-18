//! Escape sequences read into the screen: what each leaves in the grid's
//! cells, their renditions, the cursor, the scroll region, the alternate
//! screen and the scrollback; the same stream split anywhere reads alike.

use viso_terminal::{Cell, Color, CursorPos, CursorShape, Flags, Terminal};

fn term(cols: usize, rows: usize) -> Terminal {
    Terminal::new(cols, rows, 100)
}

fn fed(cols: usize, rows: usize, bytes: &str) -> Terminal {
    let mut t = term(cols, rows);
    t.feed(bytes.as_bytes());
    t
}

fn rows(t: &Terminal) -> Vec<String> {
    (0..t.screen().rows())
        .map(|r| t.screen().row_text(r))
        .collect()
}

fn at(t: &Terminal) -> (usize, usize) {
    let CursorPos { row, col } = t.screen().cursor();
    (row, col)
}

fn cell(t: &Terminal, row: usize, col: usize) -> Cell {
    t.screen().cell(row, col)
}

#[test]
fn text_and_controls_move_the_cursor() {
    let t = fed(10, 3, "ab\tc\r\nxy\x08z\x07");
    assert_eq!(rows(&t), ["ab      c", "xz", ""]);
    assert_eq!(at(&t), (1, 2));
    assert_eq!(t.screen().bells(), 1);
}

#[test]
fn sgr_sets_renditions_and_colors() {
    let t = fed(
        40,
        2,
        "\x1b[1;3;4;9mA\x1b[22;23;24;29mB\x1b[2;7;8mC\x1b[0m\
         \x1b[31;42mD\x1b[91;102mE\x1b[39;49mF\
         \x1b[38;5;196;48;5;17mG\x1b[38;2;10;20;30;48;2;1;2;3mH\
         \x1b[38:5:46mI\x1b[38:2::200:100:50;48:2:9:8:7mJ\x1b[4:2mK\x1b[4:0mL\x1b[21mM\x1b[m N",
    );
    let a = cell(&t, 0, 0);
    assert!(
        a.flags().contains(
            Flags::BOLD
                .with(Flags::ITALIC)
                .with(Flags::UNDERLINE)
                .with(Flags::STRIKE)
        )
    );
    assert_eq!(
        cell(&t, 0, 1).flags(),
        Flags::NONE,
        "each reset clears its own"
    );
    assert_eq!(
        cell(&t, 0, 2).flags(),
        Flags::DIM.with(Flags::INVERSE).with(Flags::HIDDEN)
    );
    let c = |col| {
        let c = cell(&t, 0, col);
        (c.fg, c.bg)
    };
    assert_eq!(c(3), (Color::Indexed(1), Color::Indexed(2)));
    assert_eq!(c(4), (Color::Indexed(9), Color::Indexed(10)));
    assert_eq!(c(5), (Color::Default, Color::Default));
    assert_eq!(c(6), (Color::Indexed(196), Color::Indexed(17)));
    assert_eq!(c(7), (Color::Rgb(10, 20, 30), Color::Rgb(1, 2, 3)));
    assert_eq!(c(8).0, Color::Indexed(46));
    assert_eq!(c(9), (Color::Rgb(200, 100, 50), Color::Rgb(9, 8, 7)));
    assert!(cell(&t, 0, 10).flags().contains(Flags::DOUBLE_UNDERLINE));
    assert!(
        !cell(&t, 0, 11)
            .flags()
            .intersects(Flags::UNDERLINE.with(Flags::DOUBLE_UNDERLINE))
    );
    assert!(cell(&t, 0, 12).flags().contains(Flags::DOUBLE_UNDERLINE));
    assert_eq!(
        cell(&t, 0, 14),
        Cell::new('N', Color::Default, Color::Default, Flags::NONE)
    );
}

#[test]
fn cursor_movement_stays_on_screen() {
    let mut t = term(10, 5);
    t.feed(b"\x1b[3;4H");
    assert_eq!(at(&t), (2, 3));
    t.feed(b"\x1b[2A");
    assert_eq!(at(&t), (0, 3));
    t.feed(b"\x1b[9A");
    assert_eq!(at(&t), (0, 3), "up stops at the top");
    t.feed(b"\x1b[20B\x1b[20C");
    assert_eq!(at(&t), (4, 9));
    t.feed(b"\x1b[3D\x1b[F");
    assert_eq!(at(&t), (3, 0));
    t.feed(b"\x1b[E\x1b[5G");
    assert_eq!(at(&t), (4, 4));
    t.feed(b"\x1b[2d");
    assert_eq!(at(&t), (1, 4));
    t.feed(b"\x1b[H");
    assert_eq!(at(&t), (0, 0));
    t.feed(b"\x1b[5;6f\x1b[2e\x1b[3a");
    assert_eq!(at(&t), (4, 8));
    t.feed(b"\x1b7\x1b[1;1H\x1b8");
    assert_eq!(at(&t), (4, 8), "restore puts it back");
}

#[test]
fn origin_mode_counts_from_the_region() {
    let mut t = term(10, 6);
    t.feed(b"\x1b[2;4r\x1b[?6h");
    assert_eq!(at(&t), (1, 0));
    t.feed(b"\x1b[9;1H");
    assert_eq!(at(&t), (3, 0), "held within the region");
    t.feed(b"\x1b[6n");
    assert_eq!(t.screen().responses(), b"\x1b[3;1R");
}

#[test]
fn erase_variants_blank_in_the_pen_background() {
    let lines = "abcdefgh\r\nabcdefgh\r\nabcdefgh\r\nabcdefgh";
    let mut t = fed(8, 4, lines);
    t.feed(b"\x1b[2;4H\x1b[44m\x1b[K");
    assert_eq!(rows(&t)[1], "abc");
    assert_eq!(cell(&t, 1, 3).bg, Color::Indexed(4));
    assert_eq!(cell(&t, 1, 2).bg, Color::Default);
    t.feed(b"\x1b[3;4H\x1b[1K");
    assert_eq!(rows(&t)[2], "    efgh");
    t.feed(b"\x1b[4;3H\x1b[2X");
    assert_eq!(rows(&t)[3], "ab  efgh");
    t.feed(b"\x1b[1;5H\x1b[2K");
    assert_eq!(rows(&t)[0], "");
    let mut t = fed(8, 4, lines);
    t.feed(b"\x1b[2;3H\x1b[J");
    assert_eq!(rows(&t), ["abcdefgh", "ab", "", ""]);
    let mut t = fed(8, 4, lines);
    t.feed(b"\x1b[3;3H\x1b[1J");
    assert_eq!(rows(&t), ["", "", "   defgh", "abcdefgh"]);
    t.feed(b"\x1b[2J");
    assert_eq!(rows(&t), ["", "", "", ""]);
    assert_eq!(at(&t), (2, 2), "erasing moves no cursor");
}

#[test]
fn insert_and_delete_characters() {
    let mut t = fed(8, 1, "abcdefgh\x1b[1;3H\x1b[2@");
    assert_eq!(rows(&t), ["ab  cdef"]);
    t.feed(b"\x1b[3P");
    assert_eq!(rows(&t), ["abdef"]);
    t.feed(b"\x1b[4hXY\x1b[4l");
    assert_eq!(rows(&t), ["abXYdef"], "insert mode pushes the rest right");
}

#[test]
fn line_feed_at_the_bottom_margin_scrolls_the_region_only() {
    let mut t = fed(4, 5, "a\r\nb\r\nc\r\nd\r\ne");
    t.feed(b"\x1b[2;4r\x1b[4;1H\n");
    assert_eq!(rows(&t), ["a", "c", "d", "", "e"]);
    assert_eq!(
        t.screen().scrollback_len(),
        0,
        "a part of the screen keeps nothing"
    );
    // Reverse index at the top margin scrolls it down.
    t.feed(b"\x1b[2;1H\x1bM");
    assert_eq!(rows(&t), ["a", "", "c", "d", "e"]);
}

#[test]
fn insert_and_delete_lines_and_scroll_within_the_region() {
    let base = "1\r\n2\r\n3\r\n4\r\n5\r\n6";
    let mut t = fed(4, 6, base);
    t.feed(b"\x1b[2;5r\x1b[3;2H\x1b[L");
    assert_eq!(rows(&t), ["1", "2", "", "3", "4", "6"]);
    assert_eq!(at(&t), (2, 0), "inserting returns the carriage");
    t.feed(b"\x1b[2M");
    assert_eq!(rows(&t), ["1", "2", "4", "", "", "6"]);
    let mut t = fed(4, 6, base);
    t.feed(b"\x1b[2;5r\x1b[2S");
    assert_eq!(rows(&t), ["1", "4", "5", "", "", "6"]);
    t.feed(b"\x1b[T");
    assert_eq!(rows(&t), ["1", "", "4", "5", "", "6"]);
    // Outside the region, lines are not inserted.
    t.feed(b"\x1b[6;1H\x1b[L");
    assert_eq!(rows(&t)[5], "6");
}

#[test]
fn the_alternate_screen_saves_and_restores_the_primary() {
    let mut t = fed(6, 3, "one\r\ntwo\r\nthr");
    let before = rows(&t);
    t.feed(b"\x1b[31m\x1b[?1049h");
    assert!(t.screen().is_alternate());
    assert_eq!(rows(&t), ["", "", ""], "it starts clear");
    t.feed(b"\x1b[Hfull\r\nscreen\r\n\n\n\n");
    assert_eq!(
        t.screen().scrollback_len(),
        0,
        "the alternate screen keeps no scrollback"
    );
    t.feed(b"\x1b[1;1H\x1b[?1049l");
    assert!(!t.screen().is_alternate());
    assert_eq!(rows(&t), before);
    assert_eq!(at(&t), (2, 3));
    assert_eq!(
        t.screen().pen().fg,
        Color::Indexed(1),
        "the pen comes back too"
    );
    // 47 swaps without saving the cursor or clearing.
    t.feed(b"\x1b[?47hX\x1b[?47l\x1b[?47h");
    assert_eq!(
        t.screen().row_text(2),
        "   X",
        "the alternate screen kept it"
    );
    t.feed(b"\x1b[?47l\x1b[?1047hY\x1b[?1047l\x1b[?1047h");
    assert_eq!(rows(&t), ["", "", ""], "1047 clears it on the way out");
}

#[test]
fn wrap_waits_at_the_last_column() {
    let mut t = term(4, 3);
    t.feed(b"abcd");
    assert_eq!(at(&t), (0, 3), "the cursor waits on the last column");
    assert!(!t.screen().row_wrapped(0));
    t.feed(b"e");
    assert_eq!(rows(&t), ["abcd", "e", ""]);
    assert!(t.screen().row_wrapped(0));
    let mut t = term(4, 3);
    t.feed(b"abcd\r\n");
    assert_eq!(rows(&t), ["abcd", "", ""], "a CR at the wait does not wrap");
    assert_eq!(at(&t), (1, 0));
    let mut t = term(4, 2);
    t.feed(b"\x1b[?7labcdefg");
    assert_eq!(
        rows(&t),
        ["abcg", ""],
        "without autowrap the last column is overwritten"
    );
    let mut t = term(4, 2);
    t.feed(b"abcdefghi");
    assert_eq!(rows(&t), ["efgh", "i"], "wrapping at the bottom scrolls");
    assert_eq!(t.screen().scrollback_line(0).unwrap().cells().len(), 4);
    assert!(t.screen().scrollback_line(0).unwrap().wrapped());
}

#[test]
fn wide_characters_take_two_cells() {
    let mut t = term(5, 2);
    t.feed("a中b".as_bytes());
    assert_eq!(rows(&t), ["a中b", ""]);
    assert!(cell(&t, 0, 1).flags().contains(Flags::WIDE));
    assert!(cell(&t, 0, 2).flags().contains(Flags::SPACER));
    assert_eq!(at(&t), (0, 4));
    // One at the last column wraps whole.
    t.feed("文".as_bytes());
    assert_eq!(rows(&t), ["a中b", "文"]);
    assert_eq!(cell(&t, 0, 4), Cell::BLANK);
    // Overwriting either half blanks the other.
    t.feed(b"\x1b[1;3HX");
    assert_eq!(rows(&t)[0], "a Xb");
    assert_eq!(cell(&t, 0, 1).flags(), Flags::NONE);
    t.feed(b"\x1b[2;1HY");
    assert_eq!(rows(&t)[1], "Y");
    // Deleting a character splits none.
    let mut t = term(6, 1);
    t.feed("ab中\x1b[1;4H\x1b[P".as_bytes());
    assert_eq!(rows(&t), ["ab"]);
    // A combining mark is dropped.
    let mut t = term(6, 1);
    t.feed("e\u{301}x".as_bytes());
    assert_eq!(rows(&t), ["ex"]);
}

#[test]
fn a_stream_split_byte_by_byte_reads_the_same() {
    let stream = "\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3m\u{4e2d}\u{6587}\x1b[0m\r\n\
        \x1b]0;my title\x07\x1b[2;3H\x1b[44m\x1b[K\x1b[?1049h\x1b[5;5Hx\x1b[?1049l\
        caf\u{e9} \u{1f600}\x1b[3Ddone\x1b(0lqk\x1b(B\r\n\x1b[2;4r\x1b[4;1H\n\n";
    let whole = fed(20, 6, stream);
    let mut split = term(20, 6);
    for b in stream.as_bytes() {
        split.feed(std::slice::from_ref(b));
    }
    for r in 0..6 {
        assert_eq!(split.screen().row(r), whole.screen().row(r), "row {r}");
    }
    assert_eq!(at(&split), at(&whole));
    assert_eq!(split.screen().title(), "my title");
    assert_eq!(split.screen().scroll_region(), (1, 3));
}

#[test]
fn lines_scrolled_off_a_full_screen_fill_the_scrollback() {
    let mut t = Terminal::new(6, 3, 5);
    for i in 0..10 {
        t.feed(format!("line{i}\r\n").as_bytes());
    }
    let screen = t.screen();
    assert_eq!(screen.scrollback_len(), 5, "held to its limit");
    assert_eq!(screen.scrollback_pushed(), 8);
    let text: Vec<String> = (0..5)
        .map(|i| {
            screen
                .scrollback_line(i)
                .unwrap()
                .cells()
                .iter()
                .map(|c| c.ch())
                .collect()
        })
        .collect();
    assert_eq!(text, ["line3", "line4", "line5", "line6", "line7"]);
    assert_eq!(rows(&t), ["line8", "line9", ""]);
    t.feed(b"\x1b[3J");
    assert_eq!(t.screen().scrollback_len(), 0);
}

#[test]
fn a_resize_moves_lines_to_and_from_the_scrollback() {
    let mut t = Terminal::new(6, 4, 50);
    t.feed(b"a\r\nb\r\nc\r\nd");
    t.resize(6, 2);
    assert_eq!(rows(&t), ["c", "d"], "the cursor's line stays");
    assert_eq!(at(&t), (1, 1));
    assert_eq!(t.screen().scrollback_len(), 2);
    t.resize(3, 4);
    assert_eq!(rows(&t), ["a", "b", "c", "d"], "rows come back");
    assert_eq!(at(&t), (3, 1));
    assert_eq!(t.screen().scrollback_len(), 0);
    let mut t = Terminal::new(6, 4, 50);
    t.feed(b"top\x1b[4;6H");
    t.resize(4, 2);
    assert_eq!(rows(&t), ["", ""]);
    assert_eq!(at(&t), (1, 3), "kept on screen");
    let mut t = Terminal::new(6, 4, 50);
    t.feed(b"top");
    t.resize(6, 2);
    assert_eq!(rows(&t), ["top", ""], "rows below the cursor go first");
}

#[test]
fn queries_are_answered() {
    let mut t = term(10, 5);
    t.feed(b"\x1b[3;7H\x1b[6n\x1b[5n\x1b[c\x1b[>c\x1b[?6n");
    assert_eq!(
        t.screen().responses(),
        b"\x1b[3;7R\x1b[0n\x1b[?62;22c\x1b[>1;10;0c\x1b[?3;7R"
    );
    t.screen_mut().clear_responses();
    assert!(t.screen().responses().is_empty());
}

#[test]
fn titles_modes_and_the_rest() {
    let mut t = term(12, 3);
    t.feed("\x1b]2;caf\u{e9}\x1b\\\x1b]1;icon\x07".as_bytes());
    assert_eq!(t.screen().title(), "caf\u{e9}");
    t.feed(b"\x1b[?25l\x1b[?1h\x1b[?2004h\x1b[6 q");
    let modes = t.screen().modes();
    assert!(!modes.cursor_visible && modes.app_cursor && modes.bracketed_paste);
    assert_eq!(t.screen().cursor_shape(), CursorShape::Bar);
    t.feed(b"x\x1b[4b");
    assert_eq!(rows(&t)[0], "xxxxx", "REP repeats the last character");
    t.feed(b"\r\n\x1b(0lqqk\x1b(B");
    assert_eq!(rows(&t)[1], "┌──┐", "DEC line drawing");
    t.feed(b"\x1b[3;1H\x1b[3g\x1b[1;5H\x1bH\x1b[3;1H\tz");
    assert_eq!(rows(&t)[2], "    z", "a tab stop set by HTS");
    t.feed(b"\x1b[!p");
    assert!(
        t.screen().modes().cursor_visible,
        "a soft reset shows the cursor"
    );
    t.feed(b"\x1bc");
    assert_eq!(rows(&t), ["", "", ""]);
    assert_eq!(at(&t), (0, 0));
    t.feed(b"\x1b[12;99;1$q\x1bP1$r\x1b\\\x1b[?1000h\x1b[>4;1m\x1b%G ok");
    assert_eq!(rows(&t)[0], " ok", "unknown sequences are read and ignored");
}
