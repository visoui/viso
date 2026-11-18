//! Tests: files the reference compressor wrote, decoded to the bytes they
//! were made from (regenerated here); broken and truncated files, which must
//! be errors and never panics; and, when the reference compressor is on the
//! `PATH`, a broad comparison over many inputs and levels and a speed
//! measurement.

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::Instant;

use super::*;

/// A xorshift generator: the fixtures' inputs are made from it.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn rng(seed: u64) -> Rng {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    rng.next();
    rng
}

/// Uniformly random bytes: incompressible.
fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = rng(seed);
    (0..len).map(|_| (rng.next() >> 24) as u8).collect()
}

const WORDS: [&str; 40] = [
    "the",
    "texture",
    "level",
    "of",
    "a",
    "mip",
    "chain",
    "is",
    "stored",
    "with",
    "its",
    "block",
    "format",
    "and",
    "each",
    "face",
    "layer",
    "slice",
    "in",
    "order",
    "from",
    "largest",
    "to",
    "smallest",
    "image",
    "data",
    "compressed",
    "by",
    "zstandard",
    "supercompression",
    "scheme",
    "two",
    "bytes",
    "length",
    "offset",
    "window",
    "frame",
    "literal",
    "match",
    "sequence",
];

/// Words from a small vocabulary, with punctuation and line breaks.
fn text(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = rng(seed);
    let mut out = Vec::with_capacity(len + 32);
    while out.len() < len {
        // Skewed toward the first words, as real text is.
        let i = rng.below(WORDS.len()).min(rng.below(WORDS.len()));
        out.extend_from_slice(WORDS[i].as_bytes());
        out.extend_from_slice(match rng.below(16) {
            0 => b",  ",
            1 => b".\n",
            _ => b" ",
        });
    }
    out.truncate(len);
    out
}

/// Text, runs of one byte, short periods, and copies of earlier stretches;
/// random stretches too when `noise` is set.
fn structured(len: usize, seed: u64, noise: bool) -> Vec<u8> {
    let mut rng = rng(seed);
    let mut out = Vec::with_capacity(len + 4096);
    while out.len() < len {
        match rng.below(if noise { 7 } else { 6 }) {
            0 => {
                let n = 20 + rng.below(400);
                out.extend(text(n, rng.next()));
            }
            1 => {
                let n = 4 + rng.below(2000);
                let b = rng.next() as u8;
                out.extend(std::iter::repeat_n(b, n));
            }
            2 => {
                let period = 2 + rng.below(12);
                let n = 50 + rng.below(3000);
                let unit = random(period, rng.next());
                out.extend((0..n).map(|i| unit[i % period]));
            }
            3..=5 => {
                if out.len() > 16 {
                    let n = 8 + rng.below(1500).min(out.len() / 2);
                    let from = rng.below(out.len() - n);
                    out.extend_from_within(from..from + n);
                    let at = out.len() - 1 - rng.below(n);
                    out[at] = out[at].wrapping_add(1);
                }
            }
            _ => {
                let n = 16 + rng.below(512);
                out.extend(random(n, rng.next()));
            }
        }
    }
    out.truncate(len);
    out
}

/// Random bytes below 16: a Huffman code whose weights are stored as they
/// are.
fn nibbles(len: usize, seed: u64) -> Vec<u8> {
    random(len, seed).into_iter().map(|b| b & 15).collect()
}

/// A skippable frame of `n` bytes.
fn skippable(n: usize) -> Vec<u8> {
    let mut out = 0x184d_2a53u32.to_le_bytes().to_vec();
    out.extend((n as u32).to_le_bytes());
    out.extend((0..n).map(|i| i as u8));
    out
}

/// The fixtures: a name, how each frame's input is made and the arguments
/// the reference compressor (v1.5.7) compressed it with, reading standard
/// input. `--stream-size` puts the size in the header, making the frame a
/// single segment; `--target-compressed-block-size` cuts small blocks, which
/// reuse the previous block's tables. A frame of `None` arguments is a
/// skippable frame of the input's length.
type Frame = (fn() -> Vec<u8>, Option<&'static [&'static str]>);
const FIXTURES: [(&str, &[Frame]); 15] = [
    (
        "text_l1.zst",
        &[(|| text(8_000, 1), Some(&["-1", "--no-check"]))],
    ),
    (
        "text_l3_check.zst",
        &[(|| text(8_011, 2), Some(&["-3", "-C", "--stream-size=8011"]))],
    ),
    (
        "text_l19.zst",
        &[(|| text(8_000, 3), Some(&["-19", "--no-check"]))],
    ),
    (
        "text_ultra22.zst",
        &[(|| text(8_000, 4), Some(&["--ultra", "-22", "-C"]))],
    ),
    (
        "structured_long.zst",
        &[(
            || structured(150_000, 5, false),
            Some(&["-3", "--long=24", "-C"]),
        )],
    ),
    (
        "structured_l19.zst",
        &[(
            || structured(200_000, 6, false),
            Some(&["-19", "--no-check"]),
        )],
    ),
    (
        "structured_l3.zst",
        &[(
            || structured(200_000, 7, false),
            Some(&["-3", "-C", "--stream-size=200000"]),
        )],
    ),
    (
        "noisy_l6.zst",
        &[(|| structured(12_000, 8, true), Some(&["-6", "-C"]))],
    ),
    (
        "text_blocks.zst",
        &[(
            || text(12_000, 14),
            Some(&["-3", "-C", "--target-compressed-block-size=1340"]),
        )],
    ),
    (
        "nibbles.zst",
        &[(
            || nibbles(4_000, 15),
            Some(&["-3", "-C", "--target-compressed-block-size=1340"]),
        )],
    ),
    (
        "multi.zst",
        &[
            (|| text(5_000, 9), Some(&["-3", "-C"])),
            (
                || structured(6_000, 10, false),
                Some(&["-19", "--no-check", "--stream-size=6000"]),
            ),
        ],
    ),
    ("zeros.zst", &[(|| vec![0; 300_000], Some(&["-3", "-C"]))]),
    ("random.zst", &[(|| random(1_500, 11), Some(&["-3", "-C"]))]),
    (
        "skippable.zst",
        &[
            (|| vec![0; 16], None),
            (|| text(4_000, 12), Some(&["-3", "-C"])),
        ],
    ),
    (
        "tiny.zst",
        &[(|| text(7, 13), Some(&["-3", "-C", "--stream-size=7"]))],
    ),
];

/// The bytes a fixture decodes to.
fn plain(frames: &[Frame]) -> Vec<u8> {
    frames
        .iter()
        .filter(|(_, args)| args.is_some())
        .flat_map(|(make, _)| make())
        .collect()
}

fn fixture_path(name: &str) -> String {
    format!("{}/tests/fixtures/zstd/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn fixture(name: &str) -> Vec<u8> {
    let path = fixture_path(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// `data` compressed by the reference compressor with `args`, or `None`
/// when it is not on the `PATH`.
fn cli(args: &[&str], data: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new("zstd")
        .args(["-q", "-c"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take().expect("piped");
    let data = data.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&data));
    let output = child.wait_with_output().expect("zstd runs");
    writer.join().expect("writer").expect("zstd reads");
    assert!(output.status.success(), "zstd {args:?} fails");
    Some(output.stdout)
}

/// Rewrites the fixtures with the reference compressor, under `BLESS=1`.
#[test]
#[ignore = "rewrites the fixtures with the zstd command"]
fn regenerate_fixtures() {
    if std::env::var_os("BLESS").is_none() {
        return;
    }
    std::fs::create_dir_all(fixture_path("")).expect("fixture directory");
    for (name, frames) in FIXTURES {
        let mut file = Vec::new();
        for (make, args) in frames {
            let data = make();
            match args {
                Some(args) => file.extend(cli(args, &data).expect("zstd on the PATH")),
                None => file.extend(skippable(data.len())),
            }
        }
        std::fs::write(fixture_path(name), file).expect("fixture written");
    }
}

#[test]
fn fixtures_decode_to_their_inputs() {
    for (name, frames) in FIXTURES {
        let want = plain(frames);
        let got = decompress(&fixture(name), want.len()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(got == want, "{name} decodes to other bytes");
    }
}

#[test]
fn xxh64_matches_known_values() {
    assert_eq!(xxh64(b""), 0xef46_db37_51d8_e999);
}

#[test]
fn a_wrong_length_is_an_error() {
    for (name, frames) in FIXTURES {
        let (bytes, len) = (fixture(name), plain(frames).len());
        assert!(decompress(&bytes, len + 1).is_err(), "{name}");
        if len > 0 {
            assert!(decompress(&bytes, len - 1).is_err(), "{name}");
        }
    }
}

#[test]
fn every_truncation_is_an_error() {
    for (name, frames) in FIXTURES {
        let (bytes, len) = (fixture(name), plain(frames).len());
        for n in 0..bytes.len() {
            assert!(decompress(&bytes[..n], len).is_err(), "{name} cut at {n}");
        }
    }
}

#[test]
fn flipped_bits_never_panic_and_checksums_catch_them() {
    for (name, frames) in FIXTURES {
        let (bytes, want) = (fixture(name), plain(frames));
        // Every frame but the skippable ones carries a checksum, except in
        // these.
        let checked = ![
            "text_l1.zst",
            "text_l19.zst",
            "structured_l19.zst",
            "multi.zst",
        ]
        .contains(&name);
        let step = (bytes.len() / 1500).max(1);
        for at in (0..bytes.len()).step_by(step) {
            for bit in [at % 8, (at * 5 + 3) % 8] {
                let mut broken = bytes.clone();
                broken[at] ^= 1 << bit;
                if let Ok(got) = decompress(&broken, want.len())
                    && checked
                {
                    assert!(
                        got == want,
                        "{name}: flip at {at}.{bit} decodes to other bytes"
                    );
                }
            }
        }
    }
}

/// A frame header with `descriptor`, then `fields`, then one raw block of
/// `data`.
fn raw_frame(descriptor: u8, fields: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = FRAME_MAGIC.to_le_bytes().to_vec();
    out.push(descriptor);
    out.extend_from_slice(fields);
    let header = 1 | (data.len() as u32) << 3;
    out.extend_from_slice(&header.to_le_bytes()[..3]);
    out.extend_from_slice(data);
    out
}

#[test]
fn hand_made_frames() {
    // A single segment with a one-byte size.
    assert_eq!(
        decompress(&raw_frame(0x20, &[3], b"abc"), 3),
        Ok(b"abc".to_vec())
    );
    // A window, no size.
    assert_eq!(
        decompress(&raw_frame(0x00, &[0x00], b"abc"), 3),
        Ok(b"abc".to_vec())
    );
    // The size stated wrong.
    assert_eq!(
        decompress(&raw_frame(0x20, &[4], b"abc"), 3),
        Err(ZstdError("frame larger than the expected output"))
    );
    assert_eq!(
        decompress(&raw_frame(0x80, &[0x00, 2, 0, 0, 0], b"abc"), 3),
        Err(ZstdError("frame size differs from its header"))
    );
    // A dictionary id of zero is no dictionary; any other needs one.
    assert_eq!(
        decompress(&raw_frame(0x21, &[0, 3], b"abc"), 3),
        Ok(b"abc".to_vec())
    );
    assert_eq!(
        decompress(&raw_frame(0x21, &[7, 3], b"abc"), 3),
        Err(ZstdError("frame needs a dictionary"))
    );
    assert_eq!(
        decompress(&raw_frame(0x23, &[1, 0, 0, 0, 3], b"abc"), 3),
        Err(ZstdError("frame needs a dictionary"))
    );
    // A huge stated size.
    let huge = (1u64 << 60).to_le_bytes();
    assert_eq!(
        decompress(&raw_frame(0xe0, &huge, b"abc"), 3),
        Err(ZstdError("frame larger than the expected output"))
    );
    // A huge window is fine: nothing is allocated by it.
    assert_eq!(
        decompress(&raw_frame(0x00, &[0xff], b"abc"), 3),
        Ok(b"abc".to_vec())
    );
    // A block larger than the window.
    let big = vec![7u8; 2000];
    assert_eq!(
        decompress(&raw_frame(0x00, &[0x08], &big), 2000),
        Ok(big.clone())
    );
    assert_eq!(
        decompress(&raw_frame(0x00, &[0x00], &big), 2000),
        Err(ZstdError("block larger than allowed"))
    );
    // The reserved bit.
    assert_eq!(
        decompress(&raw_frame(0x28, &[3], b"abc"), 3),
        Err(ZstdError("reserved frame header bit set"))
    );
    // A reserved block type.
    let mut reserved = raw_frame(0x20, &[3], b"abc");
    reserved[6] |= 6;
    assert_eq!(
        decompress(&reserved, 3),
        Err(ZstdError("reserved block type"))
    );
    // An RLE block.
    let mut rle = FRAME_MAGIC.to_le_bytes().to_vec();
    rle.extend([0x00, 0x00, 1 | 2 | (5 << 3), 0, 0, b'z']);
    assert_eq!(decompress(&rle, 5), Ok(b"zzzzz".to_vec()));
    // Skippable frames alone, nothing, and junk after a frame.
    assert_eq!(
        decompress(&skippable(4), 0),
        Err(ZstdError("no Zstandard frame"))
    );
    assert_eq!(decompress(&[], 0), Err(ZstdError("no Zstandard frame")));
    let mut junk = raw_frame(0x20, &[3], b"abc");
    junk.extend([1, 2]);
    assert_eq!(
        decompress(&junk, 3),
        Err(ZstdError("bytes after the last frame"))
    );
    // An absurd expected size with little input.
    assert_eq!(
        decompress(&raw_frame(0x20, &[3], b"abc"), 1 << 40),
        Err(ZstdError("output larger than the input can make"))
    );
}

/// A frame stating its size of `size` bytes, whose blocks are compressed
/// with `blocks` as their contents.
fn compressed_frame(size: u32, blocks: &[&[u8]]) -> Vec<u8> {
    let mut out = FRAME_MAGIC.to_le_bytes().to_vec();
    out.push(0xa0);
    out.extend(size.to_le_bytes());
    for (i, block) in blocks.iter().enumerate() {
        let last = u32::from(i + 1 == blocks.len());
        let header = last | 2 << 1 | (block.len() as u32) << 3;
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(block);
    }
    out
}

#[test]
fn hand_made_blocks() {
    // 32768 sequences of one literal and a three-byte match one byte back,
    // every code a single repeated one and the literals one byte repeated;
    // then a block of five repeated literals and no sequences.
    let sequences: &[u8] = &[
        0x0d, 0x00, 0x08, b'Q', 0xff, 0x00, 0x01, 0x54, 1, 0, 0, 0x01,
    ];
    let literals: &[u8] = &[1 | 5 << 3, b'R', 0];
    let mut want = vec![b'Q'; 4 * 32768];
    want.extend(b"RRRRR");
    let frame = compressed_frame(want.len() as u32, &[sequences, literals]);
    assert!(decompress(&frame, want.len()).expect("decodes") == want);

    // A match length code out of range.
    let mut bad = sequences.to_vec();
    bad[10] = 53;
    assert_eq!(
        decompress(&compressed_frame(131_072, &[&bad]), 131_072),
        Err(ZstdError("sequence code out of range"))
    );
    // A match from before the frame's start.
    let mut bad = sequences.to_vec();
    bad[9] = 5;
    assert_eq!(
        decompress(&compressed_frame(131_072, &[&bad]), 131_072),
        Err(ZstdError("match before the start of the frame"))
    );
    // A sequence count of one less: the literals are left over, the output
    // short.
    let mut bad = sequences.to_vec();
    bad[5] = 0xff;
    bad[6] = 0x00;
    assert_eq!(
        decompress(&compressed_frame(131_072, &[&bad]), 131_072),
        Err(ZstdError("frame size differs from its header"))
    );
    // Reserved mode bits.
    let mut bad = sequences.to_vec();
    bad[7] |= 1;
    assert_eq!(
        decompress(&compressed_frame(131_072, &[&bad]), 131_072),
        Err(ZstdError("reserved sequence mode bits set"))
    );
    // Bits left in the sequences stream.
    let mut bad = sequences.to_vec();
    bad[11] = 0x02;
    assert_eq!(
        decompress(&compressed_frame(131_072, &[&bad]), 131_072),
        Err(ZstdError(
            "sequences stream does not end with its sequences"
        ))
    );
    // Literals reusing a Huffman code never given, and tables reused that
    // were never given.
    let treeless: &[u8] = &[0x43, 0x80, 0x00, 0xaa, 0x01, 0];
    assert_eq!(
        decompress(&compressed_frame(16, &[treeless]), 16),
        Err(ZstdError("literals reuse a Huffman code never given"))
    );
    let mut bad = sequences[..8].to_vec();
    bad[7] = 0xfc;
    bad.push(0x01);
    assert_eq!(
        decompress(&compressed_frame(131_072, &[&bad]), 131_072),
        Err(ZstdError("sequences reuse a table never given"))
    );
}

#[test]
fn empty_frame() {
    let frame = cli(&["-3", "-C"], b"").unwrap_or_else(|| raw_frame(0x20, &[0], b""));
    assert_eq!(decompress(&frame, 0), Ok(Vec::new()));
}

/// Many inputs at many levels, compressed by the reference compressor.
const ROUNDS: u64 = 300;
#[test]
#[ignore = "runs the zstd command many times"]
fn reference_compressor_round_trips() {
    if cli(&["-1"], b"x").is_none() {
        eprintln!("zstd is not on the PATH");
        return;
    }
    let mut rng = rng(99);
    let mut runs = 0;
    for round in 0..ROUNDS {
        let len = match round % 4 {
            0 => rng.below(64),
            1 => rng.below(5_000),
            2 => rng.below(200_000),
            _ => 100_000 + rng.below(600_000),
        };
        let data = match round % 5 {
            0 => text(len, round),
            1 => random(len, round),
            2 => structured(len, round, true),
            3 => vec![round as u8; len],
            _ => structured(len, round, false),
        };
        let level = format!("-{}", 1 + rng.below(19));
        let size = format!("--stream-size={len}");
        let mut args = vec![level.as_str()];
        if rng.below(2) == 0 {
            args.push("--no-check");
        }
        if rng.below(3) == 0 {
            args.push(&size);
        }
        match rng.below(8) {
            0 => args.extend(["--long=23"]),
            1 => args.extend(["--ultra", "-22"]),
            2 => args.extend(["--zstd=wlog=10"]),
            3 => args.extend(["--target-compressed-block-size=2000"]),
            4 => args.extend(["--fast=4"]),
            _ => {}
        }
        let compressed = cli(&args, &data).expect("zstd");
        let got = decompress(&compressed, len).unwrap_or_else(|e| panic!("{args:?}, {len}: {e}"));
        assert!(got == data, "{args:?}, {len} decodes to other bytes");
        runs += 1;
    }
    eprintln!("{runs} inputs decode as the reference compressor wrote them");
}

/// Long stretches of text, of [`structured`] data with noise, and of a
/// noisy gradient, as texels are: data the speed is measured on.
fn mixed(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = rng(seed);
    let mut out = Vec::with_capacity(len + (1 << 16));
    while out.len() < len {
        let n = 4096 + rng.below(60_000);
        match rng.below(3) {
            0 => out.extend(text(n, rng.next())),
            1 => out.extend(structured(n, rng.next(), true)),
            _ => {
                let base = rng.next() as usize;
                out.extend((0..n).map(|i| (base + i / 97 + rng.below(12)) as u8));
            }
        }
    }
    out.truncate(len);
    out
}

/// Decoding speed over 16 MiB of mixed data, beside the reference
/// decoder's on the same data.
#[test]
#[ignore = "measures speed; run in release"]
fn speed() {
    let data = mixed(16 << 20, 2024);
    let path = std::env::temp_dir().join(format!("viso-zstd-speed-{}", std::process::id()));
    std::fs::write(&path, &data).expect("input written");
    for level in ["-3", "-19"] {
        let Some(compressed) = cli(&[level, "-T0", "--no-check"], &data) else {
            eprintln!("zstd is not on the PATH");
            break;
        };
        let mut best = f64::MAX;
        for _ in 0..10 {
            let t = Instant::now();
            let got = decompress(&compressed, data.len()).expect("decodes");
            best = best.min(t.elapsed().as_secs_f64());
            assert!(got == data);
        }
        eprintln!(
            "level {level}: {} -> {} bytes, {:.0} MB/s",
            data.len(),
            compressed.len(),
            data.len() as f64 / best / 1e6
        );
        let bench = Command::new("zstd")
            .arg(format!("-b{}", &level[1..]))
            .arg(&path)
            .output()
            .expect("zstd runs");
        let report = String::from_utf8_lossy(&bench.stderr).to_string()
            + &String::from_utf8_lossy(&bench.stdout);
        let line = report
            .split(['\r', '\n'])
            .rfind(|l| l.matches("MB/s").count() == 2)
            .unwrap_or("")
            .trim()
            .to_string();
        eprintln!("reference (compression, decompression): {line}");
    }
    let _ = std::fs::remove_file(&path);
}
