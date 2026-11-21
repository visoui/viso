//! Opus against libopus: files encoded by ffmpeg at test time, in each
//! mode, decoded here and by ffmpeg's libopus, and compared by SNR. Those
//! tests skip when no ffmpeg with libopus is installed. The headers and the
//! container are tested on hand-built pages.

use super::super::ogg::test_pages::{lacing, page};
use super::super::{Codec, Decoded, Limits, Stream, StreamDecoder, decode, sniff};
use super::packet::{Mode, Toc};
use super::*;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::path::{Path, PathBuf};
use std::process::Command;

const FLAG_BOS: u8 = 0x02;
const FLAG_EOS: u8 = 0x04;

// -- ffmpeg ---------------------------------------------------------------------

/// An ffmpeg that encodes and decodes with libopus, if one is installed.
fn ffmpeg() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("/opt/homebrew/bin/ffmpeg"),
        PathBuf::from("/usr/local/bin/ffmpeg"),
        PathBuf::from("/usr/bin/ffmpeg"),
        PathBuf::from("ffmpeg"),
    ];
    candidates.into_iter().find(|p| {
        Command::new(p)
            .args(["-hide_banner", "-h", "encoder=libopus"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).contains("libopus")
            })
    })
}

/// A scratch directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("viso-opus-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp dir");
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Encodes the lavfi source `source` with `args` into `dir/name.opus`.
fn encode(ffmpeg: &Path, dir: &Path, name: &str, source: &str, args: &[&str]) -> Vec<u8> {
    let out = dir.join(format!("{name}.opus"));
    let status = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            source,
        ])
        .args(["-c:a", "libopus"])
        .args(args)
        .arg(&out)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success(), "ffmpeg encodes {name}");
    std::fs::read(&out).expect("the encoded file")
}

/// libopus's decode of `file`, 48 kHz interleaved float.
fn reference(ffmpeg: &Path, dir: &Path, name: &str, file: &[u8]) -> Vec<f32> {
    let input = dir.join(format!("{name}.ref.opus"));
    std::fs::write(&input, file).expect("a written file");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error"])
        .args(["-request_sample_fmt", "flt", "-c:a", "libopus", "-i"])
        .arg(&input)
        .args(["-f", "f32le", "-ar", "48000", "-"])
        .output()
        .expect("ffmpeg runs");
    assert!(out.status.success(), "ffmpeg decodes {name}");
    out.stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// The modes of every packet of `file`, by count.
fn modes(file: &[u8]) -> [usize; 3] {
    let mut r = PacketReader::new();
    let mut counts = [0usize; 3];
    let mut n = 0;
    while let Ok(Some(p)) = r.next_packet(file) {
        n += 1;
        if n <= 2 || p.data.is_empty() {
            continue;
        }
        let k = match Toc::new(p.data[0]).mode() {
            Mode::Silk => 0,
            Mode::Hybrid => 1,
            Mode::Celt => 2,
        };
        counts[k] += 1;
    }
    counts
}

fn snr_db(reference: &[f32], got: &[f32]) -> f64 {
    let (mut sig, mut err) = (0.0f64, 0.0f64);
    for (&r, &g) in reference.iter().zip(got) {
        sig += f64::from(r) * f64::from(r);
        err += f64::from(r - g) * f64::from(r - g);
    }
    10.0 * (sig / err.max(1e-30)).log10()
}

struct Case {
    name: &'static str,
    source: &'static str,
    args: &'static [&'static str],
    /// The mode most packets must be in: SILK, hybrid, CELT.
    mode: usize,
    /// Another mode some packets must be in.
    also: Option<usize>,
    channels: u16,
}

const SWEEP: &str = "aevalsrc=0.4*sin(2*PI*(200+1800*t)*t)|0.4*sin(2*PI*(300+900*t)*t):s=48000:d=4";
const CHORD: &str = "aevalsrc=0.2*sin(2*PI*261.6*t)+0.2*sin(2*PI*329.6*t)+0.2*sin(2*PI*392*t)|0.25*sin(2*PI*220*t)+0.15*sin(2*PI*660*t):s=48000:d=4";
const SPEECHY_48: &str = "aevalsrc=0.5*sin(2*PI*(140+40*sin(2*PI*3*t))*t)*(0.6+0.4*sin(2*PI*4*t))+0.05*sin(2*PI*2500*t)+0.02*sin(2*PI*11000*t):s=48000:d=4";
const NOISE: &str = "anoisesrc=d=3:c=pink:r=48000:a=0.3:seed=7";
const SPEECHY: &str = "aevalsrc=0.5*sin(2*PI*(140+40*sin(2*PI*3*t))*t)*(0.6+0.4*sin(2*PI*4*t))+0.05*sin(2*PI*2500*t):s=16000:d=4";

const CASES: [Case; 10] = [
    Case {
        name: "silk-wb",
        source: SPEECHY,
        args: &[
            "-application",
            "voip",
            "-b:a",
            "12k",
            "-ar",
            "16000",
            "-ac",
            "1",
        ],
        mode: 0,
        also: None,
        channels: 1,
    },
    Case {
        name: "silk-nb-40ms",
        source: SPEECHY,
        args: &[
            "-application",
            "voip",
            "-b:a",
            "8k",
            "-ar",
            "8000",
            "-ac",
            "1",
            "-frame_duration",
            "40",
        ],
        mode: 0,
        also: None,
        channels: 1,
    },
    Case {
        name: "celt-stereo-128k",
        source: CHORD,
        args: &["-application", "lowdelay", "-b:a", "128k", "-ac", "2"],
        mode: 2,
        also: None,
        channels: 2,
    },
    Case {
        name: "celt-sweep-64k",
        source: SWEEP,
        args: &["-application", "lowdelay", "-b:a", "64k", "-ac", "2"],
        mode: 2,
        also: None,
        channels: 2,
    },
    Case {
        name: "celt-noise-5ms",
        source: NOISE,
        args: &[
            "-application",
            "lowdelay",
            "-b:a",
            "96k",
            "-ac",
            "1",
            "-frame_duration",
            "5",
        ],
        mode: 2,
        also: None,
        channels: 1,
    },
    Case {
        name: "celt-mono-2.5ms",
        source: CHORD,
        args: &[
            "-application",
            "lowdelay",
            "-b:a",
            "64k",
            "-ac",
            "1",
            "-frame_duration",
            "2.5",
        ],
        mode: 2,
        also: None,
        channels: 1,
    },
    Case {
        name: "hybrid-fb-32k",
        source: SPEECHY_48,
        args: &[
            "-application",
            "voip",
            "-b:a",
            "32k",
            "-cutoff",
            "20000",
            "-ac",
            "2",
        ],
        mode: 1,
        also: None,
        channels: 2,
    },
    Case {
        name: "hybrid-mono-24k",
        source: SPEECHY_48,
        args: &["-application", "audio", "-b:a", "24k", "-ac", "1"],
        mode: 1,
        also: None,
        channels: 1,
    },
    Case {
        name: "hybrid-noise-28k",
        source: NOISE,
        args: &[
            "-application",
            "audio",
            "-b:a",
            "28k",
            "-ac",
            "2",
            "-cutoff",
            "20000",
        ],
        mode: 1,
        also: None,
        channels: 2,
    },
    Case {
        name: "hybrid-to-celt-24k",
        source: CHORD,
        args: &["-application", "voip", "-b:a", "24k", "-ac", "1"],
        mode: 2,
        also: Some(1),
        channels: 1,
    },
];

#[test]
fn every_mode_matches_libopus() {
    let Some(ffmpeg) = ffmpeg() else {
        std::println!("skipped: no ffmpeg with libopus");
        return;
    };
    let dir = TempDir::new("modes");
    let mut worst = [f64::INFINITY; 3];
    for case in &CASES {
        let file = encode(&ffmpeg, &dir.0, case.name, case.source, case.args);
        let counts = modes(&file);
        let total: usize = counts.iter().sum();
        assert!(
            counts[case.mode] * 2 > total,
            "{}: modes (SILK, hybrid, CELT) {counts:?}",
            case.name
        );
        if let Some(also) = case.also {
            assert!(counts[also] > 0, "{}: modes {counts:?}", case.name);
        }
        assert_eq!(sniff(&file), Some(Codec::Opus), "{}", case.name);
        let ours = decode(&file, Limits::default()).expect("a decode");
        assert_eq!(
            (ours.rate, ours.channels),
            (48_000, case.channels),
            "{}",
            case.name
        );
        let theirs = reference(&ffmpeg, &dir.0, case.name, &file);
        let snr = snr_db(&theirs, &ours.samples);
        std::println!(
            "{:>18}: modes {counts:?}, {} vs {} samples, SNR {snr:.1} dB",
            case.name,
            ours.samples.len(),
            theirs.len()
        );
        assert_eq!(ours.samples.len(), theirs.len(), "{}: length", case.name);
        worst[case.mode] = worst[case.mode].min(snr);
    }
    for (mode, &snr) in ["SILK", "hybrid", "CELT"].iter().zip(&worst) {
        std::println!("{mode}: worst SNR {snr:.1} dB");
        assert!(snr >= 40.0, "{mode}: SNR {snr:.1} dB");
    }
}

/// The 5.1 file's channels in ffmpeg's order, each the channel of the
/// Vorbis order the stream decodes to.
const VORBIS_TO_FFMPEG_51: [usize; 6] = [0, 2, 1, 5, 3, 4];

#[test]
fn a_multistream_file_matches_libopus() {
    let Some(ffmpeg) = ffmpeg() else {
        std::println!("skipped: no ffmpeg with libopus");
        return;
    };
    let dir = TempDir::new("multi");
    let source = "aevalsrc=0.3*sin(2*PI*220*t)|0.3*sin(2*PI*330*t)|0.3*sin(2*PI*440*t)|0.3*sin(2*PI*55*t)|0.3*sin(2*PI*550*t)|0.3*sin(2*PI*660*t):s=48000:d=2:c=5.1";
    let file = encode(&ffmpeg, &dir.0, "surround", source, &["-b:a", "256k"]);
    let stream = Stream::open(&file, Limits::default()).expect("a stream");
    assert_eq!(stream.channels(), 6);
    let ours = decode(&file, Limits::default()).expect("a decode");
    let theirs = reference(&ffmpeg, &dir.0, "surround", &file);
    assert_eq!(ours.samples.len(), theirs.len());
    for (k, &c) in VORBIS_TO_FFMPEG_51.iter().enumerate() {
        let a: Vec<f32> = theirs.iter().skip(k).step_by(6).copied().collect();
        let b: Vec<f32> = ours.samples.iter().skip(c).step_by(6).copied().collect();
        let snr = snr_db(&a, &b);
        std::println!("5.1 channel {k}: SNR {snr:.1} dB");
        assert!(snr >= 40.0, "channel {k}: SNR {snr:.1} dB");
    }
}

/// The samples `decoder` gives from where it is to the end.
fn rest(decoder: &mut StreamDecoder, stream: &Stream, bytes: &[u8]) -> Vec<f32> {
    let mut out = Vec::new();
    while let Some(block) = decoder.next(stream, bytes).expect("a block") {
        assert!(!block.is_empty());
        out.extend_from_slice(block);
    }
    out
}

/// A seek within the pre-roll of the start is exact. Past it the decoder
/// starts again from a reset state, as a fresh libopus decoder does: CELT
/// converges on decoding through within half a second, while SILK's
/// long-term prediction of a steady pitch can carry the difference on, so
/// its SNR is bounded only loosely.
#[test]
fn a_seek_converges_on_decoding_through() {
    let Some(ffmpeg) = ffmpeg() else {
        std::println!("skipped: no ffmpeg with libopus");
        return;
    };
    let dir = TempDir::new("seek");
    for name in ["silk-wb", "celt-stereo-128k", "hybrid-fb-32k"] {
        let case = CASES.iter().find(|c| c.name == name).unwrap();
        let file = encode(&ffmpeg, &dir.0, case.name, case.source, case.args);
        let stream = Stream::open(&file, Limits::default()).expect("a stream");
        let all = decode(&file, Limits::default()).expect("a decode").samples;
        let ch = usize::from(stream.channels());
        let frames = stream.frames();
        let mut decoder = StreamDecoder::new(&stream);
        assert!(
            rest(&mut decoder, &stream, &file) == all,
            "{name}: straight through"
        );
        decoder.seek(&stream, &file, 0).unwrap();
        assert!(rest(&mut decoder, &stream, &file) == all, "{name}: looped");
        let mut worst = f64::INFINITY;
        for at in [1, 2000, frames / 2 + 7, frames - 1000, frames, frames + 9] {
            decoder.seek(&stream, &file, at).unwrap();
            assert_eq!(decoder.position(), at.min(frames), "{name} at {at}");
            let got = rest(&mut decoder, &stream, &file);
            let from = at.min(frames) as usize * ch;
            assert_eq!(got.len(), all.len() - from, "{name} at {at}");
            assert_eq!(decoder.position(), frames, "{name} at {at}");
            if at == frames - 1000 {
                // A decoder that has decoded before seeks as a new one does.
                let mut fresh = StreamDecoder::new(&stream);
                fresh.seek(&stream, &file, at).unwrap();
                assert!(
                    rest(&mut fresh, &stream, &file) == got,
                    "{name} at {at}: reset"
                );
            }
            if at < PRE_ROLL {
                assert!(got == all[from..], "{name} at {at}: near the start");
            }
            if got.is_empty() {
                continue;
            }
            worst = worst.min(snr_db(&all[from..], &got));
            let settled = 24_000 * ch;
            if case.mode == 2 && got.len() > settled {
                assert!(
                    got[settled..] == all[from + settled..],
                    "{name} at {at}: settled"
                );
            }
        }
        std::println!("{name}: worst SNR after a seek {worst:.1} dB");
        assert!(worst >= 10.0, "{name}: SNR after a seek {worst:.1} dB");
    }
}

/// Decodes each mode's file over and over for a second and prints the
/// real-time factor. Run in release:
/// `cargo test --release -- --ignored opus_speed --nocapture`.
#[test]
#[ignore]
fn opus_speed() {
    use std::time::Instant;
    let Some(ffmpeg) = ffmpeg() else {
        std::println!("skipped: no ffmpeg with libopus");
        return;
    };
    let dir = TempDir::new("speed");
    for case in &CASES {
        let file = encode(&ffmpeg, &dir.0, case.name, case.source, case.args);
        let stream = Stream::open(&file, Limits::default()).expect("a stream");
        let ch = usize::from(stream.channels());
        let mut decoder = StreamDecoder::new(&stream);
        let start = Instant::now();
        let mut frames = 0u64;
        while start.elapsed().as_secs_f64() < 1.0 {
            decoder.seek(&stream, &file, 0).unwrap();
            while let Some(block) = decoder.next(&stream, &file).unwrap() {
                frames += (block.len() / ch) as u64;
            }
        }
        let cpu = start.elapsed().as_secs_f64();
        let audio = frames as f64 / 48_000.0;
        std::println!(
            "{:>18}: {:>5.0}x real time ({ch} ch)",
            case.name,
            audio / cpu
        );
    }
}

// -- headers and container ------------------------------------------------------

fn head(channels: u8, pre_skip: u16, gain: i16, family: u8, tail: &[u8]) -> Vec<u8> {
    let mut v = b"OpusHead".to_vec();
    v.push(1);
    v.push(channels);
    v.extend_from_slice(&pre_skip.to_le_bytes());
    v.extend_from_slice(&44_100u32.to_le_bytes());
    v.extend_from_slice(&gain.to_le_bytes());
    v.push(family);
    v.extend_from_slice(tail);
    v
}

fn tags() -> Vec<u8> {
    let mut v = b"OpusTags".to_vec();
    v.extend_from_slice(&4u32.to_le_bytes());
    v.extend_from_slice(b"viso");
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(&7u32.to_le_bytes());
    v.extend_from_slice(b"TITLE=x");
    v
}

#[test]
fn the_identification_header_is_read_or_refused() {
    let limits = Limits::default();
    let mono = read_head(&head(1, 312, -256, 0, &[]), &limits).unwrap();
    assert_eq!(
        (mono.channels, mono.pre_skip, mono.input_rate),
        (1, 312, 44_100)
    );
    assert_eq!(
        mono.mapping,
        Mapping {
            streams: 1,
            coupled: 0,
            table: vec![0]
        }
    );
    assert!((mono.gain() - 10f32.powf(-1.0 / 20.0)).abs() < 1e-6);
    let stereo = read_head(&head(2, 0, 0, 0, &[]), &limits).unwrap();
    assert_eq!(
        stereo.mapping,
        Mapping {
            streams: 1,
            coupled: 1,
            table: vec![0, 1]
        }
    );
    assert_eq!(stereo.gain(), 1.0);
    // 5.1: four streams, two of them coupled.
    let surround = read_head(&head(6, 312, 0, 1, &[4, 2, 0, 4, 1, 2, 3, 5]), &limits).unwrap();
    assert_eq!(surround.mapping.table, vec![0, 4, 1, 2, 3, 5]);
    assert_eq!((surround.mapping.streams, surround.mapping.coupled), (4, 2));
    // A silent channel maps to 255.
    let silent = read_head(&head(2, 0, 0, 1, &[1, 0, 0, 255]), &limits).unwrap();
    assert_eq!(silent.mapping.table, vec![0, 255]);

    let bad = |h: &[u8]| read_head(h, &limits).err();
    assert!(bad(b"OpusHeaX\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0").is_some());
    assert_eq!(
        bad(&head(1, 0, 0, 0, &[])[..18]),
        Some(CodecError::BadHeader("opus identification"))
    );
    let mut v16 = head(1, 0, 0, 0, &[]);
    v16[8] = 16;
    assert_eq!(
        bad(&v16),
        Some(CodecError::Unsupported("opus header version"))
    );
    assert!(bad(&head(0, 0, 0, 0, &[])).is_some());
    assert!(bad(&head(3, 0, 0, 0, &[])).is_some());
    // A channel mapped past the streams, more coupled streams than
    // streams, a cut table, an unknown family.
    assert!(bad(&head(2, 0, 0, 1, &[1, 0, 0, 1])).is_some());
    assert!(bad(&head(2, 0, 0, 1, &[1, 2, 0, 1])).is_some());
    assert_eq!(
        bad(&head(2, 0, 0, 1, &[1, 1, 0])),
        Some(CodecError::Truncated)
    );
    assert_eq!(
        bad(&head(1, 0, 0, 3, &[1, 0, 0])),
        Some(CodecError::Unsupported("opus channel mapping family"))
    );
    let one = Limits {
        max_frames: 1 << 20,
        max_channels: 1,
    };
    assert_eq!(
        read_head(&head(2, 0, 0, 0, &[]), &one).err(),
        Some(CodecError::TooLarge("opus channel count"))
    );

    assert!(check_tags(&tags()).is_ok());
    assert!(check_tags(&tags()[..20]).is_err());
    assert!(check_tags(b"OpusTagz\0\0\0\0\0\0\0\0").is_err());
}

/// A CELT frame of 20 ms whose silence flag is set.
const SILENT: [u8; 2] = [0xf8, 0xff];

/// An Ogg Opus file of `packets` silent mono packets, each on its own page,
/// the last page's granule `last`.
fn built(pre_skip: u16, packets: usize, last: u64) -> Vec<u8> {
    let h = head(1, pre_skip, 0, 0, &[]);
    let mut data = page(9, 0, 0, FLAG_BOS, &lacing(h.len()), &h);
    let t = tags();
    data.extend(page(9, 1, 0, 0, &lacing(t.len()), &t));
    for k in 0..packets {
        let end = k + 1 == packets;
        let granule = if end { last } else { 960 * (k as u64 + 1) };
        let flags = if end { FLAG_EOS } else { 0 };
        data.extend(page(9, k as u32 + 2, granule, flags, &[2], &SILENT));
    }
    data
}

#[test]
fn the_pre_skip_and_the_end_padding_are_trimmed() {
    let file = built(312, 10, 9600 - 100);
    assert_eq!(sniff(&file), Some(Codec::Opus));
    let stream = Stream::open(&file, Limits::default()).unwrap();
    assert_eq!(
        (stream.rate(), stream.channels(), stream.codec()),
        (48_000, 1, Codec::Opus)
    );
    assert_eq!(stream.frames(), 9600 - 100 - 312);
    let audio: Decoded = decode(&file, Limits::default()).unwrap();
    assert_eq!(audio.frames() as u64, stream.frames());
    assert!(audio.samples.iter().all(|&v| v == 0.0));
    let mut decoder = StreamDecoder::new(&stream);
    decoder.seek(&stream, &file, 5000).unwrap();
    assert_eq!(rest(&mut decoder, &stream, &file).len(), 9188 - 5000);
    assert_eq!(decoder.position(), 9188);
    let tight = Limits {
        max_frames: 9000,
        max_channels: 2,
    };
    assert!(matches!(
        Stream::open(&file, tight),
        Err(CodecError::TooLarge(_))
    ));
    // All of it pre-skip.
    assert_eq!(
        Stream::open(&built(5000, 2, 1920), Limits::default()).err(),
        Some(CodecError::Empty)
    );
    // Headers alone.
    let h = head(1, 0, 0, 0, &[]);
    let mut empty = page(9, 0, 0, FLAG_BOS, &lacing(h.len()), &h);
    let t = tags();
    empty.extend(page(9, 1, 0, FLAG_EOS, &lacing(t.len()), &t));
    assert_eq!(
        Stream::open(&empty, Limits::default()).err(),
        Some(CodecError::Empty)
    );
}

#[test]
fn a_stream_that_starts_late_keeps_its_length() {
    // The first audio page's granule puts the stream's start 48000 samples
    // into its timeline: the end is measured from there.
    let h = head(1, 0, 0, 0, &[]);
    let mut data = page(9, 0, 0, FLAG_BOS, &lacing(h.len()), &h);
    let t = tags();
    data.extend(page(9, 1, 0, 0, &lacing(t.len()), &t));
    data.extend(page(9, 2, 48_000 + 960, 0, &[2], &SILENT));
    data.extend(page(9, 3, 48_000 + 1900, FLAG_EOS, &[2], &SILENT));
    let stream = Stream::open(&data, Limits::default()).unwrap();
    assert_eq!(stream.frames(), 1900);
    assert_eq!(
        decode(&data, Limits::default()).unwrap().samples.len(),
        1900
    );
}

/// A deterministic generator.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
}

#[test]
fn random_packets_never_panic_and_stay_finite() {
    let mut rng = Lcg(0x0905);
    for (channels, streams, coupled) in [(1usize, 1usize, 0usize), (2, 1, 1), (3, 2, 1)] {
        let table: Vec<u8> = (0..channels as u8).collect();
        let mut dec = MultiDecoder::new(&Mapping {
            streams,
            coupled,
            table,
        });
        let mut out = vec![0.0f32; MAX_PACKET_SAMPLES * channels];
        for round in 0..640 {
            let len = (rng.next() % 300) as usize;
            let mut packet: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            if let Some(b) = packet.first_mut() {
                // Every configuration in turn, with random framing.
                *b = ((round % 32) as u8) << 3 | (*b & 0x7);
            }
            let n = dec.decode(&packet, 960, &mut out);
            assert!(n <= MAX_PACKET_SAMPLES);
            assert!(
                out[..n * channels].iter().all(|v| v.is_finite()),
                "round {round}"
            );
            if round % 97 == 0 {
                let n = dec.conceal(480, &mut out);
                assert!(
                    out[..n * channels].iter().all(|v| v.is_finite()),
                    "round {round}"
                );
            }
        }
    }
}

/// Packets of the reference encoder, each with the range coder state the
/// encoder ended it in: a 4-byte big-endian length, the 4-byte state, the
/// packet. Runs of SILK at every bandwidth and frame size with in-band FEC
/// and DTX, hybrid at both bandwidths, and CELT from 2.5 to 20 ms, mono
/// and stereo, back to back.
const RANGES: &[u8] = include_bytes!("../../../../tests/sounds/codec/opus_ranges.bit");

#[test]
fn every_packet_ends_in_the_encoders_range_state() {
    let mut dec = super::decoder::Decoder::new(2);
    let mut out = vec![0.0f32; MAX_PACKET_SAMPLES * 2];
    let (mut at, mut k) = (0, 0);
    let mut modes = [0usize; 3];
    while at < RANGES.len() {
        let len = u32::from_be_bytes(RANGES[at..at + 4].try_into().unwrap()) as usize;
        let range = u32::from_be_bytes(RANGES[at + 4..at + 8].try_into().unwrap());
        let data = &RANGES[at + 8..at + 8 + len];
        at += 8 + len;
        let frames = super::packet::parse(data, false).expect("a packet");
        modes[frames.toc.mode() as usize] += 1;
        let n = dec.decode(data, &frames, &mut out).expect("a decode");
        assert_eq!(n, frames.samples(), "packet {k}");
        assert!(out[..2 * n].iter().all(|v| v.is_finite()), "packet {k}");
        assert_eq!(dec.final_range(), range, "packet {k}: {:?}", frames.toc);
        k += 1;
    }
    assert!(modes.iter().all(|&m| m > 0), "modes {modes:?}");
}
