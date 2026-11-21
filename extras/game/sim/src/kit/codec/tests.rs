//! The decoders against reference decodes of small synthesized files, seeks
//! against decoding through, and malformed input.

use super::*;
use alloc::vec;

const MP3_CBR: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_cbr_stereo.mp3");
const MP3_CBR_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_cbr_stereo.s16");
const MP3_VBR: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_vbr_stereo.mp3");
const MP3_VBR_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_vbr_stereo.s16");
const MP3_MPEG2: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_mpeg2_mono.mp3");
const MP3_MPEG2_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_mpeg2_mono.s16");
const MP3_MPEG25: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_mpeg25_mono.mp3");
const MP3_MPEG25_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/mp3_mpeg25_mono.s16");
const FLAC16: &[u8] = include_bytes!("../../../tests/sounds/codec/flac16_stereo.flac");
const FLAC24: &[u8] = include_bytes!("../../../tests/sounds/codec/flac24_mono.flac");
const VORBIS: &[u8] = include_bytes!("../../../tests/sounds/codec/vorbis_stereo.ogg");
const VORBIS_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/vorbis_stereo.s16");
const TONE: &[u8] = include_bytes!("../../../tests/sounds/tone.ogg");
const TONE_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/vorbis_tone.s16");
const OPUS: &[u8] = include_bytes!("../../../tests/sounds/tone.opus");
const OPUS_REF: &[u8] = include_bytes!("../../../tests/sounds/codec/opus_tone.s16");

/// Every fixture, by name.
const FILES: [(&str, &[u8]); 9] = [
    ("mp3 cbr", MP3_CBR),
    ("mp3 vbr", MP3_VBR),
    ("mp3 mpeg-2", MP3_MPEG2),
    ("mp3 mpeg-2.5", MP3_MPEG25),
    ("flac 16", FLAC16),
    ("flac 24", FLAC24),
    ("vorbis", VORBIS),
    ("vorbis tone", TONE),
    ("opus tone", OPUS),
];

fn s16(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0)
        .collect()
}

fn whole(bytes: &[u8]) -> Decoded {
    decode(bytes, Limits::default()).expect("a decode")
}

/// The largest difference over the samples both hold.
fn worst(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

/// FNV-1a over the samples as integers of `bits`, little-endian.
fn fnv(samples: &[f32], bits: u32) -> u64 {
    let scale = (1u64 << (bits - 1)) as f32;
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &s in samples {
        for b in ((s * scale) as i32).to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

#[test]
fn mp3_matches_its_reference_decode_sample_for_sample() {
    for (name, file, reference, rate, channels) in [
        ("cbr", MP3_CBR, MP3_CBR_REF, 44_100, 2),
        ("vbr", MP3_VBR, MP3_VBR_REF, 44_100, 2),
        ("mpeg-2", MP3_MPEG2, MP3_MPEG2_REF, 22_050, 1),
        ("mpeg-2.5", MP3_MPEG25, MP3_MPEG25_REF, 8_000, 1),
    ] {
        assert_eq!(sniff(file), Some(Codec::Mp3), "{name}");
        let audio = whole(file);
        assert_eq!((audio.rate, audio.channels), (rate, channels), "{name}");
        let reference = s16(reference);
        // The gapless trims leave exactly what the reference decoder plays.
        assert_eq!(audio.samples.len(), reference.len(), "{name}");
        let off = worst(&audio.samples, &reference);
        assert!(off < 1.5e-4, "{name}: off by {off}");
    }
}

#[test]
fn flac_decodes_losslessly() {
    let audio = whole(FLAC16);
    assert_eq!(
        (audio.rate, audio.channels, audio.frames()),
        (44_100, 2, 8820)
    );
    assert_eq!(fnv(&audio.samples, 16), 0x1592_7ff0_3367_ec05);
    let audio = whole(FLAC24);
    assert_eq!(
        (audio.rate, audio.channels, audio.frames()),
        (48_000, 1, 4800)
    );
    assert_eq!(fnv(&audio.samples, 24), 0x2c25_aab6_73a1_e928);
}

#[test]
fn vorbis_matches_its_reference_decode() {
    for (name, file, reference, rate) in [
        ("stereo", VORBIS, VORBIS_REF, 44_100),
        ("tone", TONE, TONE_REF, 22_050),
    ] {
        assert_eq!(sniff(file), Some(Codec::Vorbis), "{name}");
        let stream = Stream::open(file, Limits::default()).expect("a stream");
        let audio = whole(file);
        assert_eq!((audio.rate, audio.channels), (rate, 2), "{name}");
        // It ends at the last page's granule. The tone's reference is
        // ffmpeg's decode, run on past the granule; the stereo file's is
        // another Vorbis decoder's, since ffmpeg reads the coupling its own
        // encoder wrote differently from both.
        assert_eq!(audio.frames() as u64, stream.frames(), "{name}");
        let reference = s16(reference);
        assert!(reference.len() >= audio.samples.len(), "{name}");
        let off = worst(&audio.samples, &reference);
        assert!(off < 1.5e-4, "{name}: off by {off}");
    }
    // A quarter of a second, give or take the encoder's padding.
    let tone = whole(TONE);
    let seconds = tone.frames() as f32 / 22_050.0;
    assert!((seconds - 0.25).abs() < 0.03, "{seconds}");
}

#[test]
fn opus_matches_its_reference_decode() {
    assert_eq!(sniff(OPUS), Some(Codec::Opus));
    let stream = Stream::open(OPUS, Limits::default()).expect("a stream");
    assert_eq!(stream.codec(), Codec::Opus);
    let audio = whole(OPUS);
    // Hybrid packets, then SILK ones; the reference is libopus's decode
    // through ffmpeg, which trims the pre-skip and the end the same way.
    assert_eq!((audio.rate, audio.channels), (48_000, 1));
    assert_eq!(audio.frames() as u64, stream.frames());
    let reference = s16(OPUS_REF);
    assert_eq!(audio.samples.len(), reference.len());
    let off = worst(&audio.samples, &reference);
    assert!(off < 1.5e-4, "off by {off}");
    let seconds = audio.frames() as f32 / 48_000.0;
    assert!((seconds - 0.25).abs() < 0.01, "{seconds}");

    // The header's output gain scales every sample.
    let mut quieter = OPUS.to_vec();
    let head = quieter.windows(8).position(|w| w == b"OpusHead").unwrap();
    quieter[head + 16..head + 18].copy_from_slice(&(-6i16 * 256).to_le_bytes());
    repair_ogg_checksums(&mut quieter);
    let gain = 10f32.powf(-6.0 / 20.0);
    let scaled = whole(&quieter).samples;
    assert_eq!(scaled.len(), audio.samples.len());
    for (&s, &v) in scaled.iter().zip(&audio.samples) {
        assert!((s - v * gain).abs() <= 1e-6, "{s} against {v}");
    }
}

/// The samples from `stream` read on from wherever its decoder is.
fn rest(decoder: &mut StreamDecoder, stream: &Stream, bytes: &[u8]) -> Vec<f32> {
    let mut out = Vec::new();
    while let Some(block) = decoder.next(stream, bytes).expect("a block") {
        assert!(!block.is_empty());
        out.extend_from_slice(block);
    }
    out
}

#[test]
fn a_seek_gives_what_decoding_through_does() {
    for (name, file) in FILES {
        let stream = Stream::open(file, Limits::default()).expect("a stream");
        let all = whole(file).samples;
        let ch = usize::from(stream.channels());
        let frames = stream.frames();
        assert_eq!(all.len() as u64, frames * ch as u64, "{name}");
        let mut decoder = StreamDecoder::new(&stream);
        assert_eq!(
            rest(&mut decoder, &stream, file),
            all,
            "{name} straight through"
        );
        assert_eq!(decoder.position(), frames, "{name}");
        // Seeking back to the start after the end, as a loop does.
        decoder.seek(&stream, file, 0).unwrap();
        assert_eq!(decoder.position(), 0);
        assert_eq!(rest(&mut decoder, &stream, file), all, "{name} looped");
        for at in [
            1,
            577,
            1153,
            frames / 3,
            frames / 2 + 7,
            frames - 3,
            frames - 1,
            frames,
            frames + 100,
        ] {
            let at = at.min(frames + 100);
            decoder.seek(&stream, file, at).unwrap();
            assert_eq!(decoder.position(), at.min(frames), "{name} at {at}");
            let from = (at.min(frames) as usize) * ch;
            let got = rest(&mut decoder, &stream, file);
            assert_eq!(got.len(), all.len() - from, "{name} at {at}");
            assert!(got == all[from..], "{name} at {at}: not as decoded through");
        }
    }
}

#[test]
fn a_vorbis_seek_from_any_packet_gives_what_decoding_through_does() {
    for file in [VORBIS, TONE] {
        let all = whole(file).samples;
        for every in [1, 2, 3] {
            let stream = Stream::vorbis_indexing(file, every).expect("a stream");
            let frames = stream.frames();
            let mut decoder = StreamDecoder::new(&stream);
            for at in (0..frames).step_by(97).chain([frames - 1]) {
                decoder.seek(&stream, file, at).unwrap();
                let got = rest(&mut decoder, &stream, file);
                assert!(got == all[at as usize * 2..], "every {every}, at {at}");
            }
        }
    }
}

#[test]
fn every_format_is_sniffed() {
    assert_eq!(sniff(FLAC16), Some(Codec::Flac));
    assert_eq!(sniff(b"OggS\0\x02"), Some(Codec::Vorbis));
    assert_eq!(sniff(OPUS), Some(Codec::Opus));
    assert_eq!(sniff(TONE), Some(Codec::Vorbis));
    assert_eq!(sniff(b""), None);
    assert_eq!(sniff(b"not audio at all, really quite long garbage"), None);
    // An ID3v2 tag before a FLAC marker is still FLAC.
    let mut tagged = vec![b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 0];
    tagged.extend_from_slice(b"fLaC");
    assert_eq!(sniff(&tagged), Some(Codec::Flac));
    // A tag before MP3 frames is MP3.
    let mut tagged = vec![b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 20];
    tagged.extend_from_slice(&[0; 20]);
    tagged.extend_from_slice(MP3_CBR);
    assert_eq!(sniff(&tagged), Some(Codec::Mp3));
    assert_eq!(whole(&tagged).samples, whole(MP3_CBR).samples);
    assert_eq!(
        decode(b"nonsense", Limits::default()),
        Err(CodecError::UnknownFormat)
    );
}

/// A deterministic generator for the damage.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 16
    }
}

/// Everything a player does with `bytes`, none of which may panic or run on.
fn exercise(bytes: &[u8]) {
    let limits = Limits::default();
    if let Ok(audio) = decode(bytes, limits) {
        assert!(audio.samples.iter().all(|v| v.is_finite()));
        assert!(audio.channels > 0 && audio.rate > 0);
    }
    let Ok(stream) = Stream::open(bytes, limits) else {
        return;
    };
    let ch = usize::from(stream.channels());
    let mut decoder = StreamDecoder::new(&stream);
    for start in [stream.frames() / 2, 0] {
        if decoder.seek(&stream, bytes, start).is_err() {
            return;
        }
        let mut frames = 0u64;
        let mut guard = 0;
        while let Ok(Some(block)) = decoder.next(&stream, bytes) {
            assert!(block.len() % ch == 0);
            assert!(block.iter().all(|v| v.is_finite()));
            frames += (block.len() / ch) as u64;
            guard += 1;
            assert!(guard < 100_000, "the block loop does not end");
        }
        assert!(start + frames <= stream.frames());
    }
}

#[test]
fn a_cut_file_decodes_shorter_or_errs() {
    for (_, file) in FILES {
        let cuts = (0..file.len().min(300)).chain((300..file.len()).step_by(127));
        for cut in cuts {
            exercise(&file[..cut]);
        }
    }
}

#[test]
fn flipped_bits_never_panic() {
    let mut rng = Lcg(0x5eed);
    for (_, file) in FILES {
        for round in 0..40 {
            let mut bytes = file.to_vec();
            // Mostly the headers, where a flip changes the most.
            let span = if round % 2 == 0 {
                bytes.len().min(256)
            } else {
                bytes.len()
            };
            for _ in 0..1 + rng.next() % 6 {
                let at = (rng.next() as usize) % span;
                bytes[at] ^= 1 << (rng.next() % 8);
            }
            exercise(&bytes);
        }
    }
}

/// Recomputes every Ogg page checksum of a mangled stream, so the damage
/// reaches the codebooks, floors and residues instead of the page reader.
fn repair_ogg_checksums(bytes: &mut [u8]) {
    let mut at = 0usize;
    while at + 27 <= bytes.len() {
        if &bytes[at..at + 4] != b"OggS" {
            at += 1;
            continue;
        }
        let body = at + 27 + bytes[at + 26] as usize;
        if body > bytes.len() {
            break;
        }
        let len: usize = bytes[at + 27..body].iter().map(|&b| b as usize).sum();
        let Some(end) = body.checked_add(len).filter(|&e| e <= bytes.len()) else {
            break;
        };
        bytes[at + 22..at + 26].fill(0);
        let crc = ogg::crc(&bytes[at..end]);
        bytes[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
        at = end;
    }
}

#[test]
fn flipped_bits_behind_valid_ogg_checksums_never_panic() {
    let mut rng = Lcg(0xface_b00c);
    for (file, rounds) in [(VORBIS, 120), (TONE, 120), (OPUS, 40)] {
        for _ in 0..rounds {
            let mut bytes = file.to_vec();
            for _ in 0..1 + rng.next() % 4 {
                // Past the first page, so the stream is still found.
                let at = 58 + (rng.next() as usize) % (bytes.len() - 58);
                bytes[at] ^= (rng.next() % 255 + 1) as u8;
            }
            repair_ogg_checksums(&mut bytes);
            exercise(&bytes);
        }
    }
}

#[test]
fn lying_headers_are_refused_or_bounded() {
    let tight = Limits {
        max_frames: 1000,
        max_channels: 8,
    };
    for (name, file) in FILES {
        assert!(
            matches!(Stream::open(file, tight), Err(CodecError::TooLarge(_))),
            "{name}"
        );
    }
    let mono = Limits {
        max_frames: 1 << 20,
        max_channels: 1,
    };
    assert!(matches!(
        Stream::open(FLAC16, mono),
        Err(CodecError::TooLarge(_))
    ));
    assert!(matches!(
        Stream::open(VORBIS, mono),
        Err(CodecError::TooLarge(_))
    ));
    // An Opus header claiming 255 channels in the one-stream family.
    let mut wide_opus = OPUS.to_vec();
    let head = wide_opus.windows(8).position(|w| w == b"OpusHead").unwrap();
    wide_opus[head + 9] = 255;
    repair_ogg_checksums(&mut wide_opus);
    assert!(Stream::open(&wide_opus, Limits::default()).is_err());
    // A Vorbis identification header claiming 255 channels.
    let mut wide = VORBIS.to_vec();
    let ident = wide.windows(7).position(|w| w == b"\x01vorbis").unwrap();
    wide[ident + 11] = 255;
    assert!(Stream::open(&wide, Limits::default()).is_err());
    // A FLAC STREAMINFO claiming 2^36 - 1 samples and the largest blocks.
    let mut long = FLAC16.to_vec();
    long[8 + 2..8 + 4].copy_from_slice(&u16::MAX.to_be_bytes());
    long[8 + 13] |= 0x0f;
    long[8 + 14..8 + 18].fill(0xff);
    assert!(matches!(
        Stream::open(&long, Limits::default()),
        Err(CodecError::TooLarge(_))
    ));
}

/// Decodes each file over and over for about a second of CPU and prints the
/// real-time factor and the share of a core one stream takes. Run in release:
/// `cargo test --release -- --ignored codec_speed --nocapture`.
#[test]
#[ignore]
fn codec_speed() {
    use std::time::Instant;
    for (name, file) in FILES {
        let stream = Stream::open(file, Limits::default()).expect("a stream");
        let mut decoder = StreamDecoder::new(&stream);
        let start = Instant::now();
        let mut frames = 0u64;
        while start.elapsed().as_secs_f64() < 1.0 {
            decoder.seek(&stream, file, 0).unwrap();
            while let Some(block) = decoder.next(&stream, file).unwrap() {
                frames += (block.len() / usize::from(stream.channels())) as u64;
            }
        }
        let cpu = start.elapsed().as_secs_f64();
        let audio = frames as f64 / f64::from(stream.rate());
        std::println!(
            "{name:>12}: {:>6.0}x real time, {:.3}% of a core ({} Hz, {} ch)",
            audio / cpu,
            100.0 * cpu / audio,
            stream.rate(),
            stream.channels(),
        );
    }
}
