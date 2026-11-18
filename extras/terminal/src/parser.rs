//! The byte-stream parser: a state machine turning what a program writes
//! into printed characters, control codes and escape sequences.
//!
//! The parser is fed bytes in pieces of any size ([`Parser::advance`]): a
//! sequence or a UTF-8 character split across two pieces is taken up where
//! the first left it. It knows no meaning of the sequences it reads; it
//! hands each to a [`Handler`], which the [`Screen`](crate::Screen) is.
//! Runs of printable ASCII go to the handler whole, the common case of a
//! program's output, so the per-byte state machine runs only around the
//! escapes.
//!
//! States: ground (text and C0 controls), escape, escape intermediate,
//! CSI entry / parameter / intermediate / ignore, OSC string, and a string
//! state that ignores DCS, SOS, PM and APC strings up to their terminator.
//! CAN and SUB cancel a sequence; ESC starts a new one from any state. A
//! malformed UTF-8 byte prints U+FFFD.

/// The most parameters a CSI sequence keeps; more are dropped.
pub const MAX_PARAMS: usize = 32;

/// The longest OSC string kept; the rest of a longer one is dropped.
pub const MAX_OSC: usize = 4096;

/// The numeric parameters of a CSI sequence, each perhaps a sub-parameter
/// of the one before it (written after a colon rather than a semicolon).
#[derive(Debug, Clone, Default)]
pub struct Params {
    values: [u16; MAX_PARAMS],
    /// Bit `i` set: parameter `i` follows a colon.
    sub: u32,
    len: usize,
}

impl Params {
    /// How many parameters there are; `CSI m` has none, `CSI ;m` two.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are none.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Parameter `i` as written, `0` when missing or empty.
    #[inline]
    pub fn raw(&self, i: usize) -> u16 {
        if i < self.len { self.values[i] } else { 0 }
    }

    /// Parameter `i`, `default` when missing or zero: what a count or a
    /// position reads.
    #[inline]
    pub fn get(&self, i: usize, default: u16) -> u16 {
        match self.raw(i) {
            0 => default,
            v => v,
        }
    }

    /// Whether parameter `i` follows a colon.
    #[inline]
    pub fn is_sub(&self, i: usize) -> bool {
        i < self.len && self.sub & (1 << i) != 0
    }

    /// The parameters as written.
    pub fn as_slice(&self) -> &[u16] {
        &self.values[..self.len]
    }

    fn clear(&mut self) {
        self.len = 0;
        self.sub = 0;
    }

    fn push(&mut self, value: u16, after_colon: bool) {
        if self.len < MAX_PARAMS {
            if after_colon {
                self.sub |= 1 << self.len;
            }
            self.values[self.len] = value;
            self.len += 1;
        }
    }
}

/// What the parser hands what it reads to.
pub trait Handler {
    /// Print character `c`.
    fn print(&mut self, c: char);

    /// Print a run of printable ASCII (`0x20..=0x7e`).
    fn print_ascii(&mut self, run: &[u8]) {
        for &b in run {
            self.print(b as char);
        }
    }

    /// Carry out C0 control `byte` (BEL, BS, HT, LF, CR, …).
    fn execute(&mut self, byte: u8);

    /// Carry out CSI sequence `final_byte` with `params`, its private
    /// marker (`?`, `>`, `<`, `=`; `0` for none) and its intermediate
    /// bytes.
    fn csi(&mut self, params: &Params, private: u8, intermediates: &[u8], final_byte: u8);

    /// Carry out escape sequence `final_byte` with its intermediate bytes.
    fn esc(&mut self, intermediates: &[u8], final_byte: u8);

    /// Carry out the OSC string `data`, its terminator dropped.
    fn osc(&mut self, data: &[u8]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    Osc,
    /// A DCS, SOS, PM or APC string, read to its terminator and dropped.
    IgnoreString,
}

/// The parser's state between pieces of the stream.
#[derive(Debug, Clone)]
pub struct Parser {
    state: State,
    params: Params,
    /// The parameter being read, and whether it has a digit yet.
    param: u32,
    param_started: bool,
    /// Whether the parameter being read follows a colon.
    param_sub: bool,
    private: u8,
    intermediates: [u8; 2],
    intermediate_len: usize,
    osc: Vec<u8>,
    /// The UTF-8 character being read: its code point so far and how many
    /// continuation bytes it still needs.
    utf8: u32,
    utf8_need: u8,
    /// The least code point the character being read may encode.
    utf8_min: u32,
}

impl Default for Parser {
    fn default() -> Self {
        Parser::new()
    }
}

impl Parser {
    /// A parser in the ground state.
    pub fn new() -> Parser {
        Parser {
            state: State::Ground,
            params: Params::default(),
            param: 0,
            param_started: false,
            param_sub: false,
            private: 0,
            intermediates: [0; 2],
            intermediate_len: 0,
            osc: Vec::new(),
            utf8: 0,
            utf8_need: 0,
            utf8_min: 0,
        }
    }

    /// Whether it is between sequences and characters, with nothing read
    /// and not yet acted on.
    pub fn is_ground(&self) -> bool {
        self.state == State::Ground && self.utf8_need == 0
    }

    /// Read `bytes`, handing what they say to `handler`.
    pub fn advance<H: Handler>(&mut self, handler: &mut H, bytes: &[u8]) {
        let mut i = 0;
        let n = bytes.len();
        while i < n {
            if self.state == State::Ground && self.utf8_need == 0 {
                let start = i;
                while i < n && matches!(bytes[i], 0x20..=0x7e) {
                    i += 1;
                }
                if i > start {
                    handler.print_ascii(&bytes[start..i]);
                    continue;
                }
                // Non-ASCII text: decode as much as is whole here.
                if bytes[i] >= 0x80 {
                    i = self.utf8_run(handler, bytes, i);
                    continue;
                }
            } else if matches!(self.state, State::CsiEntry | State::CsiParam) {
                // A sequence's parameters, read in one go.
                let start = i;
                while i < n {
                    match bytes[i] {
                        b @ b'0'..=b'9' => {
                            self.param = self.param.saturating_mul(10) + u32::from(b - b'0');
                            self.param_started = true;
                        }
                        b';' => self.end_param(false),
                        b':' => self.end_param(true),
                        _ => break,
                    }
                    i += 1;
                }
                if i > start {
                    self.state = State::CsiParam;
                    continue;
                }
            }
            self.byte(handler, bytes[i]);
            i += 1;
        }
    }

    /// Prints the UTF-8 text from `at` up to the next ASCII byte or the
    /// end; returns where it stopped.
    fn utf8_run<H: Handler>(&mut self, handler: &mut H, bytes: &[u8], at: usize) -> usize {
        let mut end = at;
        while end < bytes.len() && bytes[end] >= 0x80 {
            end += 1;
        }
        let chunk = &bytes[at..end];
        match std::str::from_utf8(chunk) {
            Ok(text) => {
                for c in text.chars() {
                    handler.print(c);
                }
                end
            }
            Err(e) => {
                let good = e.valid_up_to();
                // The whole characters before the bad or cut-off byte.
                let text = std::str::from_utf8(&chunk[..good]).unwrap_or_default();
                for c in text.chars() {
                    handler.print(c);
                }
                // The rest goes byte by byte: a character cut off at the
                // end of the piece waits for the next, a bad byte prints
                // its replacement.
                for &b in &chunk[good..] {
                    self.utf8_byte(handler, b);
                }
                end
            }
        }
    }

    fn utf8_byte<H: Handler>(&mut self, handler: &mut H, b: u8) {
        if self.utf8_need > 0 {
            if b & 0xc0 == 0x80 {
                self.utf8 = (self.utf8 << 6) | u32::from(b & 0x3f);
                self.utf8_need -= 1;
                if self.utf8_need == 0 {
                    let c = (self.utf8 >= self.utf8_min)
                        .then(|| char::from_u32(self.utf8))
                        .flatten()
                        .unwrap_or('\u{fffd}');
                    handler.print(c);
                }
                return;
            }
            // Cut short: the character is lost, the byte starts afresh.
            self.utf8_need = 0;
            handler.print('\u{fffd}');
            if b < 0x80 {
                self.byte(handler, b);
                return;
            }
        }
        match b {
            0xc2..=0xdf => self.utf8_start(u32::from(b & 0x1f), 1, 0x80),
            0xe0..=0xef => self.utf8_start(u32::from(b & 0x0f), 2, 0x800),
            0xf0..=0xf4 => self.utf8_start(u32::from(b & 0x07), 3, 0x10000),
            _ => handler.print('\u{fffd}'),
        }
    }

    fn utf8_start(&mut self, bits: u32, need: u8, min: u32) {
        self.utf8 = bits;
        self.utf8_need = need;
        self.utf8_min = min;
    }

    fn clear_sequence(&mut self) {
        self.params.clear();
        self.param = 0;
        self.param_started = false;
        self.param_sub = false;
        self.private = 0;
        self.intermediate_len = 0;
    }

    fn collect(&mut self, b: u8) {
        if self.intermediate_len < self.intermediates.len() {
            self.intermediates[self.intermediate_len] = b;
            self.intermediate_len += 1;
        }
    }

    fn end_param(&mut self, next_sub: bool) {
        let value = self.param.min(u32::from(u16::MAX)) as u16;
        self.params.push(value, self.param_sub);
        self.param = 0;
        self.param_started = false;
        self.param_sub = next_sub;
    }

    fn csi_dispatch<H: Handler>(&mut self, handler: &mut H, final_byte: u8) {
        if self.param_started || !self.params.is_empty() {
            self.end_param(false);
        }
        handler.csi(
            &self.params,
            self.private,
            &self.intermediates[..self.intermediate_len],
            final_byte,
        );
        self.state = State::Ground;
    }

    fn osc_end<H: Handler>(&mut self, handler: &mut H) {
        handler.osc(&self.osc);
        self.osc.clear();
    }

    /// One byte outside the ground fast paths.
    fn byte<H: Handler>(&mut self, handler: &mut H, b: u8) {
        if self.state == State::Ground && self.utf8_need > 0 {
            self.utf8_byte(handler, b);
            return;
        }
        // What any state but a string's does with these.
        match (self.state, b) {
            (State::Osc, 0x07) => {
                self.osc_end(handler);
                self.state = State::Ground;
                return;
            }
            (State::Osc | State::IgnoreString, 0x1b) => {
                if self.state == State::Osc {
                    self.osc_end(handler);
                }
                self.clear_sequence();
                self.state = State::Escape;
                return;
            }
            (State::Osc | State::IgnoreString, 0x18 | 0x1a) => {
                self.osc.clear();
                self.state = State::Ground;
                return;
            }
            (State::Osc, _) => {
                if b >= 0x20 && self.osc.len() < MAX_OSC {
                    self.osc.push(b);
                }
                return;
            }
            (State::IgnoreString, _) => return,
            (_, 0x18 | 0x1a) => {
                self.state = State::Ground;
                return;
            }
            (_, 0x1b) => {
                self.clear_sequence();
                self.state = State::Escape;
                return;
            }
            (_, 0x00..=0x1f) => {
                handler.execute(b);
                return;
            }
            (_, 0x7f) => return,
            _ => {}
        }
        match self.state {
            State::Ground if b < 0x80 => handler.print(b as char),
            State::Ground => self.utf8_byte(handler, b),
            State::Escape => match b {
                0x20..=0x2f => {
                    self.collect(b);
                    self.state = State::EscapeIntermediate;
                }
                b'[' => {
                    self.clear_sequence();
                    self.state = State::CsiEntry;
                }
                b']' => {
                    self.osc.clear();
                    self.state = State::Osc;
                }
                b'P' | b'X' | b'^' | b'_' => self.state = State::IgnoreString,
                0x30..=0x7e => {
                    handler.esc(&[], b);
                    self.state = State::Ground;
                }
                _ => self.state = State::Ground,
            },
            State::EscapeIntermediate => match b {
                0x20..=0x2f => self.collect(b),
                0x30..=0x7e => {
                    handler.esc(&self.intermediates[..self.intermediate_len], b);
                    self.state = State::Ground;
                }
                _ => self.state = State::Ground,
            },
            State::CsiEntry | State::CsiParam => match b {
                b'0'..=b'9' => {
                    self.param = self.param.saturating_mul(10) + u32::from(b - b'0');
                    self.param_started = true;
                    self.state = State::CsiParam;
                }
                b';' => {
                    self.end_param(false);
                    self.state = State::CsiParam;
                }
                b':' => {
                    self.end_param(true);
                    self.state = State::CsiParam;
                }
                0x3c..=0x3f => {
                    if self.state == State::CsiEntry {
                        self.private = b;
                        self.state = State::CsiParam;
                    } else {
                        self.state = State::CsiIgnore;
                    }
                }
                0x20..=0x2f => {
                    if self.param_started || !self.params.is_empty() {
                        self.end_param(false);
                    }
                    self.collect(b);
                    self.state = State::CsiIntermediate;
                }
                0x40..=0x7e => self.csi_dispatch(handler, b),
                _ => self.state = State::CsiIgnore,
            },
            State::CsiIntermediate => match b {
                0x20..=0x2f => self.collect(b),
                0x40..=0x7e => {
                    handler.csi(
                        &self.params,
                        self.private,
                        &self.intermediates[..self.intermediate_len],
                        b,
                    );
                    self.state = State::Ground;
                }
                _ => self.state = State::CsiIgnore,
            },
            State::CsiIgnore => {
                if (0x40..=0x7e).contains(&b) {
                    self.state = State::Ground;
                }
            }
            State::Osc | State::IgnoreString => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl Handler for Log {
        fn print(&mut self, c: char) {
            match self.0.last_mut() {
                Some(last) if last.starts_with('"') => last.push(c),
                _ => self.0.push(format!("\"{c}")),
            }
        }
        fn execute(&mut self, byte: u8) {
            self.0.push(format!("x{byte:02x}"));
        }
        fn csi(&mut self, params: &Params, private: u8, inter: &[u8], f: u8) {
            let mut s = String::from("csi");
            if private != 0 {
                s.push(private as char);
            }
            for i in 0..params.len() {
                s.push(if params.is_sub(i) { ':' } else { ' ' });
                s.push_str(&params.raw(i).to_string());
            }
            for &b in inter {
                s.push(b as char);
            }
            s.push(f as char);
            self.0.push(s);
        }
        fn esc(&mut self, inter: &[u8], f: u8) {
            let mut s = String::from("esc ");
            for &b in inter {
                s.push(b as char);
            }
            s.push(f as char);
            self.0.push(s);
        }
        fn osc(&mut self, data: &[u8]) {
            self.0
                .push(format!("osc {}", String::from_utf8_lossy(data)));
        }
    }

    fn parse(pieces: &[&[u8]]) -> Vec<String> {
        let mut parser = Parser::new();
        let mut log = Log::default();
        for piece in pieces {
            parser.advance(&mut log, piece);
        }
        log.0
    }

    #[test]
    fn reads_text_controls_and_sequences() {
        let got = parse(&[b"ab\r\n\x1b[1;31mred\x1b[0m\x1b[?25l\x1b7\x1b(0"]);
        assert_eq!(
            got,
            [
                "\"ab",
                "x0d",
                "x0a",
                "csi 1 31m",
                "\"red",
                "csi 0m",
                "csi? 25l",
                "esc 7",
                "esc (0"
            ]
        );
    }

    #[test]
    fn colons_mark_sub_parameters() {
        let got = parse(&[b"\x1b[38:2::10:20:30m\x1b[4:3m\x1b[;5H"]);
        assert_eq!(got, ["csi 38:2:0:10:20:30m", "csi 4:3m", "csi 0 5H"]);
    }

    #[test]
    fn osc_ends_at_bel_or_st() {
        let got = parse(&[b"\x1b]0;hi\x07\x1b]2;t\xc3\xa9\x1b\\x"]);
        assert_eq!(got, ["osc 0;hi", "osc 2;t\u{e9}", "esc \\", "\"x"]);
    }

    #[test]
    fn strings_are_dropped_and_can_cancels() {
        let got = parse(&[b"\x1bPq#0;1\x1b\\a\x1b[12\x18b\x1b_apc\x07still\x1b\\c"]);
        assert_eq!(got, ["esc \\", "\"ab", "esc \\", "\"c"]);
    }

    #[test]
    fn split_anywhere_reads_the_same() {
        let whole: &[u8] =
            "x\x1b[38;5;196m\u{4e2d}\x1b]0;\u{e9}\x07\x1b[?1049h\u{1f600}é".as_bytes();
        let once = parse(&[whole]);
        let bytes: Vec<&[u8]> = whole.chunks(1).collect();
        assert_eq!(parse(&bytes), once);
        for cut in 0..whole.len() {
            assert_eq!(parse(&[&whole[..cut], &whole[cut..]]), once, "cut at {cut}");
        }
    }

    #[test]
    fn bad_utf8_prints_replacements() {
        let got = parse(&[b"a\xffb\xe4\xb8c"]);
        assert_eq!(got, ["\"a\u{fffd}b\u{fffd}c"]);
    }

    #[test]
    fn controls_inside_a_sequence_run_in_place() {
        let got = parse(&[b"\x1b[2\x08C"]);
        assert_eq!(got, ["x08", "csi 2C"]);
    }
}
