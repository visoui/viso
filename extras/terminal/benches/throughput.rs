//! Parser and screen throughput: megabytes of program output per second,
//! fed in the pieces a pty read gives.
//!
//! - `mixed`: a shell session's output — prompts, colored listings in the
//!   16, 256 and 24-bit colors, erases, cursor moves — scrolling the
//!   screen into the scrollback.
//! - `plain`: plain ASCII lines, a log scrolling by.
//! - `unicode`: lines of CJK, accented Latin and emoji.
//! - `fullscreen`: a full-screen program on the alternate screen redrawing
//!   every cell with a cursor move and a color change every few cells.

use std::fmt::Write as _;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use viso_terminal::Terminal;

const TARGET: usize = 1 << 20;
const PIECE: usize = 4096;

fn mixed() -> Vec<u8> {
    let mut s = String::new();
    let mut i = 0u32;
    while s.len() < TARGET {
        let _ = write!(
            s,
            "\x1b[1;32muser@host\x1b[0m:\x1b[1;34m~/src/project\x1b[0m$ ls -la --color\r\n"
        );
        for j in 0..12u32 {
            let n = i.wrapping_mul(31).wrapping_add(j * 7);
            let _ = write!(
                s,
                "-rw-r--r--  1 user staff {:>8} Nov 18 12:{:02} \x1b[38;5;{}m{}_file_{}.rs\x1b[0m \x1b[38;2;{};{};{}m#\x1b[39m\x1b[K\r\n",
                n % 100_000,
                j * 4 % 60,
                n % 256,
                ["main", "lib", "view", "grid", "parser"][(n % 5) as usize],
                n % 1000,
                n % 256,
                (n / 3) % 256,
                (n / 7) % 256,
            );
        }
        let _ = write!(
            s,
            "\x1b[s\x1b[1;1H\x1b[7m status {i} \x1b[27m\x1b[u\x1b[31mwarning\x1b[0m: \x1b[4munused\x1b[24m variable\r\n"
        );
        i += 1;
    }
    s.into_bytes()
}

fn plain() -> Vec<u8> {
    let mut s = String::new();
    let mut i = 0u32;
    while s.len() < TARGET {
        let _ = writeln!(
            s,
            "2026-11-18T12:00:{:02}.{:03}Z INFO server: handled request id={} path=/api/v1/items status=200 in {}us",
            i % 60,
            i % 1000,
            i,
            i * 13 % 9000
        );
        i += 1;
    }
    s.into_bytes()
}

fn unicode() -> Vec<u8> {
    let mut s = String::new();
    let mut i = 0u32;
    while s.len() < TARGET {
        let _ = write!(
            s,
            "{i:>6} 终端模拟器的吞吐量测试 — naïve café résumé ✓ 😀 日本語のテキスト 한국어\r\n"
        );
        i += 1;
    }
    s.into_bytes()
}

fn fullscreen() -> Vec<u8> {
    let (cols, rows) = (120u32, 40u32);
    let mut s = String::from("\x1b[?1049h");
    let mut frame = 0u32;
    while s.len() < TARGET {
        s.push_str("\x1b[H");
        for r in 1..=rows {
            let _ = write!(s, "\x1b[{r};1H");
            let mut c = 0;
            while c < cols {
                let color = (r * 7 + c + frame) % 216 + 16;
                let _ = write!(s, "\x1b[48;5;{color}m\x1b[38;5;{}m", 255 - color % 24);
                let w = (cols - c).min(6);
                for k in 0..w {
                    s.push(char::from(b'a' + ((c + k + frame) % 26) as u8));
                }
                c += w;
            }
        }
        s.push_str("\x1b[0m");
        frame += 1;
    }
    s.push_str("\x1b[?1049l");
    s.into_bytes()
}

fn feed(term: &mut Terminal, data: &[u8]) {
    for piece in data.chunks(PIECE) {
        term.feed(black_box(piece));
    }
}

fn throughput(c: &mut Criterion) {
    let mut group = c.benchmark_group("terminal");
    for (name, data) in [
        ("mixed", mixed()),
        ("plain", plain()),
        ("unicode", unicode()),
        ("fullscreen", fullscreen()),
    ] {
        group.throughput(Throughput::Bytes(data.len() as u64));
        let mut term = Terminal::new(120, 40, 10_000);
        // Warm: the scrollback full, its lines reused from now on.
        feed(&mut term, &data);
        group.bench_function(name, |b| {
            b.iter(|| {
                feed(&mut term, &data);
                black_box(term.screen().cursor());
            });
        });
    }
    group.finish();
}

criterion_group!(benches, throughput);
criterion_main!(benches);
