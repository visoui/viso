//! FLAC (RFC 9639).
//!
//! Native streams starting with `fLaC`, and those an ID3v2 tag precedes.
//! STREAMINFO is required and first; the other metadata blocks are skipped.
//! Frames check both CRCs; a mismatch is an error, never a silent skip.
//!
//! [`FlacStream::open`] decodes the file once, checking every frame, into an
//! index of each frame's first sample and offset: frames stand alone, so a
//! seek decodes from the frame holding its target and drops what comes
//! before it.

mod bits;
mod frame;
mod lpc;
mod metadata;
mod rice;
mod subframe;

use alloc::vec::Vec;

use super::{CodecError, Limits};
use metadata::StreamInfo;

pub(super) use metadata::looks_like_flac;

const MAX_BLOCKSIZE: usize = 65_535;
const MAX_CHANNELS: usize = 8;

/// A FLAC file as indexed once: its format, and each frame's first sample
/// and offset.
#[derive(Debug, Clone)]
pub(super) struct FlacStream {
    info: StreamInfo,
    first_frame: usize,
    frames: Vec<(u64, usize)>,
    total: u64,
}

impl FlacStream {
    /// Reads the metadata of `bytes` and decodes every frame, checking each,
    /// into the index.
    pub(super) fn open(bytes: &[u8], limits: &Limits) -> Result<FlacStream, CodecError> {
        let max_ch = limits.max_channels.min(MAX_CHANNELS);
        let meta = metadata::parse_metadata(bytes, max_ch)?;
        if meta.info.total_samples > limits.max_frames as u64 {
            return Err(CodecError::TooLarge("flac frame count"));
        }
        let mut stream = FlacStream {
            info: meta.info,
            first_frame: meta.first_frame,
            frames: Vec::new(),
            total: 0,
        };
        let mut decoder = FlacDecoder::new(&stream);
        let mut frames = Vec::new();
        loop {
            let (sample, at) = (decoder.sample, decoder.at);
            if decoder.step(&stream, bytes)?.is_none() {
                break;
            }
            if decoder.sample > limits.max_frames as u64 {
                return Err(CodecError::TooLarge("flac stream exceeds the frame budget"));
            }
            frames.push((sample, at));
        }
        if decoder.sample == 0 {
            return Err(CodecError::Empty);
        }
        frames.shrink_to_fit();
        stream.frames = frames;
        stream.total = decoder.sample;
        Ok(stream)
    }

    pub(super) fn rate(&self) -> u32 {
        self.info.sample_rate
    }

    pub(super) fn channels(&self) -> u16 {
        u16::from(self.info.channels)
    }

    pub(super) fn frames(&self) -> u64 {
        self.total
    }

    /// The most frames a block holds.
    pub(super) fn max_block(&self) -> usize {
        usize::from(self.info.max_blocksize).clamp(1, MAX_BLOCKSIZE)
    }

    /// The samples STREAMINFO claims, when it says.
    fn declared(&self) -> Option<u64> {
        (self.info.total_samples > 0).then_some(self.info.total_samples)
    }
}

/// A FLAC decoder's state; every buffer is allocated when it is made, at the
/// size STREAMINFO bounds a frame to.
pub(super) struct FlacDecoder {
    /// The next frame's offset, its first sample, and its index.
    at: usize,
    sample: u64,
    frame: u64,
    variable_blocksize: Option<bool>,
    fixed_blocksize: Option<u32>,
    scratch: Vec<Vec<i64>>,
    pcm: Vec<i64>,
    out: Vec<f32>,
    /// The samples before this one are dropped, up to a seek's target.
    drop_before: u64,
    finished: bool,
}

impl FlacDecoder {
    pub(super) fn new(stream: &FlacStream) -> FlacDecoder {
        let channels = usize::from(stream.info.channels);
        let max_bs = usize::from(stream.info.max_blocksize).clamp(1, MAX_BLOCKSIZE);
        FlacDecoder {
            at: stream.first_frame,
            sample: 0,
            frame: 0,
            variable_blocksize: None,
            fixed_blocksize: None,
            scratch: (0..channels).map(|_| Vec::with_capacity(max_bs)).collect(),
            pcm: Vec::with_capacity(max_bs * channels),
            out: Vec::with_capacity(max_bs * channels),
            drop_before: 0,
            finished: false,
        }
    }

    /// The frame the next block starts at.
    pub(super) fn position(&self) -> u64 {
        self.sample.max(self.drop_before)
    }

    /// Makes the next block start at `target`, from the frame holding it.
    pub(super) fn seek(&mut self, stream: &FlacStream, target: u64) {
        let target = target.min(stream.total);
        let k = stream
            .frames
            .partition_point(|&(s, _)| s <= target)
            .saturating_sub(1);
        match stream.frames.get(k) {
            Some(&(sample, at)) => {
                self.at = at;
                self.sample = sample;
                self.frame = k as u64;
            }
            None => {
                self.at = stream.first_frame;
                self.sample = 0;
                self.frame = 0;
            }
        }
        self.finished = target >= stream.total;
        self.drop_before = target;
    }

    /// The next block: interleaved samples, `None` at the end.
    pub(super) fn next<'s>(
        &'s mut self,
        stream: &FlacStream,
        bytes: &[u8],
    ) -> Result<Option<&'s [f32]>, CodecError> {
        let ch = usize::from(stream.info.channels);
        loop {
            let start = self.sample;
            let Some(n) = self.step(stream, bytes)? else {
                return Ok(None);
            };
            let from = self.drop_before.max(start);
            if from >= start + n {
                continue;
            }
            let a = (from - start) as usize * ch;
            return Ok(Some(&self.out[a..]));
        }
    }

    /// Decodes the frame at `at` into `out`; the samples it holds, `None` at
    /// the end of the stream.
    fn step(&mut self, stream: &FlacStream, data: &[u8]) -> Result<Option<u64>, CodecError> {
        if self.finished {
            return Ok(None);
        }
        let declared = stream.declared();
        if self.at >= data.len() {
            self.finished = true;
            if declared.is_some_and(|total| self.sample != total) {
                return Err(CodecError::Truncated);
            }
            return Ok(None);
        }
        if declared == Some(self.sample) {
            return Err(CodecError::Corrupt("flac data after declared total"));
        }
        // A frame must begin exactly at `at`: damage is an error, not a scan
        // forward to the next sync.
        let (header, consumed) = frame::decode_frame(
            &data[self.at..],
            &stream.info,
            &mut self.pcm,
            &mut self.scratch,
        )?;
        let channels = header.assignment.channels() as usize;
        if self
            .variable_blocksize
            .is_some_and(|v| v != header.variable_blocksize)
        {
            return Err(CodecError::Corrupt("flac blocking strategy change"));
        }
        self.variable_blocksize
            .get_or_insert(header.variable_blocksize);
        let expected_number = if header.variable_blocksize {
            self.sample
        } else {
            self.frame
        };
        if header.number != expected_number {
            return Err(CodecError::Corrupt("flac frame/sample number sequence"));
        }
        let frame_end = self.at.checked_add(consumed).ok_or(CodecError::Truncated)?;
        if !header.variable_blocksize {
            let fixed = *self.fixed_blocksize.get_or_insert(header.blocksize);
            if header.blocksize != fixed {
                let final_short_frame = header.blocksize < fixed
                    && frame_end == data.len()
                    && declared.is_none_or(|total| {
                        self.sample.checked_add(u64::from(header.blocksize)) == Some(total)
                    });
                if !final_short_frame {
                    return Err(CodecError::Corrupt("flac fixed block size change"));
                }
            }
        }
        let n = u64::from(header.blocksize);
        let next = self
            .sample
            .checked_add(n)
            .ok_or(CodecError::TooLarge("flac frame count"))?;
        if declared.is_some_and(|total| next > total) {
            return Err(CodecError::Corrupt("flac frame crosses declared total"));
        }
        if n as usize * channels != self.pcm.len() {
            return Err(CodecError::Corrupt("flac frame samples"));
        }
        let scale = scale_for(stream.info.bits_per_sample);
        self.out.clear();
        self.out.extend(self.pcm.iter().map(|&s| s as f32 * scale));
        self.sample = next;
        self.frame += 1;
        self.at = frame_end;
        Ok(Some(n))
    }
}

/// What a sample of `bps` bits is multiplied by to fall in [-1, 1).
fn scale_for(bps: u8) -> f32 {
    let shift = bps.saturating_sub(1).min(31);
    1.0 / (1u64 << shift) as f32
}

#[cfg(test)]
mod tests {
    use super::super::{Decoded, Stream, StreamDecoder, decode};
    use super::bits::write_utf8_uint;
    use super::frame::{crc8, crc16};
    use super::metadata::STREAMINFO_LEN;
    use super::rice::zigzag;
    use super::*;
    use alloc::format;
    use alloc::vec;

    fn decode_all(bytes: &[u8]) -> Result<Decoded, CodecError> {
        decode_all_limited(bytes, Limits::default())
    }

    fn decode_all_limited(bytes: &[u8], limits: Limits) -> Result<Decoded, CodecError> {
        decode(bytes, limits)
    }

    fn frames(audio: &Decoded) -> usize {
        audio.samples.len() / usize::from(audio.channels)
    }

    struct BitWriter {
        bytes: Vec<u8>,
        bit: usize,
    }
    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                bit: 0,
            }
        }
        fn put(&mut self, value: u64, n: u32) {
            for i in (0..n).rev() {
                if self.bit.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                if (value >> i) & 1 == 1 {
                    let at = self.bytes.len() - 1;
                    self.bytes[at] |= 0x80 >> (self.bit % 8);
                }
                self.bit += 1;
            }
        }
        fn put_signed(&mut self, value: i64, n: u32) {
            let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
            self.put((value as u64) & mask, n);
        }
        fn align(&mut self) {
            while !self.bit.is_multiple_of(8) {
                self.put(0, 1);
            }
        }
    }

    fn streaminfo_body(rate: u32, channels: u8, bps: u8, total: u64, blocksize: u16) -> [u8; 34] {
        let mut body = [0u8; 34];
        body[0..2].copy_from_slice(&blocksize.to_be_bytes());
        body[2..4].copy_from_slice(&blocksize.to_be_bytes());
        let mut w = 0u64;
        w |= (rate as u64) << 44;
        w |= ((channels as u64 - 1) & 7) << 41;
        w |= ((bps as u64 - 1) & 31) << 36;
        w |= total & ((1u64 << 36) - 1);
        body[10..18].copy_from_slice(&w.to_be_bytes());
        body
    }

    fn push_block(out: &mut Vec<u8>, last: bool, kind: u8, body: &[u8]) {
        let mut hdr = [0u8; 4];
        hdr[0] = kind | if last { 0x80 } else { 0 };
        let len = body.len();
        hdr[1] = (len >> 16) as u8;
        hdr[2] = (len >> 8) as u8;
        hdr[3] = len as u8;
        out.extend_from_slice(&hdr);
        out.extend_from_slice(body);
    }

    /// One or more CONSTANT frames of `samples` (interleaved), plus STREAMINFO
    /// and an optional VORBIS_COMMENT.
    fn encode_constant_flac(
        rate: u32,
        channels: u8,
        bps: u8,
        samples: &[i64],
        comments: &[(&str, &str)],
    ) -> Vec<u8> {
        let n_frames_total = samples.len() / channels as usize;

        let mut file = b"fLaC".to_vec();
        let info = streaminfo_body(rate, channels, bps, n_frames_total as u64, 1);
        if comments.is_empty() {
            push_block(&mut file, true, 0, &info);
        } else {
            push_block(&mut file, false, 0, &info);
            let mut comment = Vec::new();
            comment.extend_from_slice(&4u32.to_le_bytes());
            comment.extend_from_slice(b"test");
            comment.extend_from_slice(&(comments.len() as u32).to_le_bytes());
            for &(k, v) in comments {
                let pair = format!("{k}={v}");
                comment.extend_from_slice(&(pair.len() as u32).to_le_bytes());
                comment.extend_from_slice(pair.as_bytes());
            }
            push_block(&mut file, true, 4, &comment);
        }

        // One CONSTANT subframe per channel, one sample per frame — enough to
        // exercise the frame loop.
        for i in 0..n_frames_total {
            let mut frame = Vec::new();
            frame.push(0xFF);
            frame.push(0xF8);
            // blocksize code 0001 = 192 is too big; use 0110 + 8-bit (n-1).
            // sample rate 0000 = STREAMINFO; channels independent; bps 000.
            let ch_code = channels - 1;
            frame.push(0x60); // bs 0110, sr 0000
            frame.push(ch_code << 4); // bps from STREAMINFO, reserved 0
            write_utf8_uint(&mut frame, i as u64);
            frame.push(0); // (blocksize-1) = 0 → blocksize 1
            let crc = crc8(&frame);
            frame.push(crc);

            let mut w = BitWriter::new();
            for ch in 0..channels as usize {
                w.put(0, 1);
                w.put(0, 6); // CONSTANT
                w.put(0, 1);
                w.put_signed(samples[i * channels as usize + ch], bps as u32);
            }
            w.align();
            frame.extend_from_slice(&w.bytes);
            let fcrc = crc16(&frame);
            frame.extend_from_slice(&fcrc.to_be_bytes());
            file.extend_from_slice(&frame);
        }
        file
    }

    fn encode_stereo_assignment(bps: u8, code: u8, left: i64, right: i64) -> Vec<u8> {
        let mut file = b"fLaC".to_vec();
        let info = streaminfo_body(48_000, 2, bps, 1, 1);
        push_block(&mut file, true, 0, &info);

        let mut frame = vec![0xFF, 0xF8, 0x60, code << 4, 0, 0];
        frame.push(crc8(&frame));
        let side = left - right;
        let (coded, widths) = match code {
            1 => ([left, right], [bps, bps]),
            8 => ([left, side], [bps, bps + 1]),
            9 => ([side, right], [bps + 1, bps]),
            10 => ([(left + right) >> 1, side], [bps, bps + 1]),
            _ => panic!("test channel assignment"),
        };
        let mut w = BitWriter::new();
        for ch in 0..2 {
            w.put(0, 1);
            w.put(0, 6); // CONSTANT
            w.put(0, 1);
            w.put_signed(coded[ch], widths[ch] as u32);
        }
        w.align();
        frame.extend_from_slice(&w.bytes);
        let frame_crc = crc16(&frame);
        frame.extend_from_slice(&frame_crc.to_be_bytes());
        file.extend_from_slice(&frame);
        file
    }

    fn set_total_samples(file: &mut [u8], total: u64) {
        let mut packed = u64::from_be_bytes(file[18..26].try_into().unwrap());
        packed = (packed & !((1u64 << 36) - 1)) | total;
        file[18..26].copy_from_slice(&packed.to_be_bytes());
    }

    fn rewrite_single_frame_crcs(file: &mut [u8]) {
        let start = 4 + 4 + STREAMINFO_LEN;
        let header_crc = start + 6;
        file[header_crc] = crc8(&file[start..header_crc]);
        let footer = file.len() - 2;
        let value = crc16(&file[start..footer]);
        file[footer..].copy_from_slice(&value.to_be_bytes());
    }

    #[test]
    fn constant_stereo_roundtrip() {
        let samples = [1000i64, -1000, 2000, -2000, 0, 1];
        let bytes = encode_constant_flac(44_100, 2, 16, &samples, &[("TITLE", "Ping")]);
        let audio = decode_all(&bytes).unwrap();
        assert_eq!(audio.rate, 44_100);
        assert_eq!(audio.channels, 2);
        assert_eq!(frames(&audio), 3);
        let scale = 32768.0;
        for (i, &s) in samples.iter().enumerate() {
            let got = audio.samples[i];
            assert!(
                (got - s as f32 / scale).abs() < 1e-9,
                "{got} vs {}",
                s as f32 / scale
            );
        }
        assert!(looks_like_flac(&bytes));
    }

    #[test]
    fn streaming_frames_concatenate_to_the_whole_decode() {
        let samples: Vec<i64> = (0..32).map(|i| i * 100 - 800).collect();
        let bytes = encode_constant_flac(48_000, 1, 16, &samples, &[]);
        let whole = decode_all(&bytes).unwrap();
        let stream = Stream::open(&bytes, Limits::default()).unwrap();
        assert_eq!(
            (stream.rate(), stream.channels(), stream.frames()),
            (48_000, 1, 32)
        );
        let mut decoder = StreamDecoder::new(&stream);
        let mut pieces = Vec::new();
        while let Some(block) = decoder.next(&stream, &bytes).unwrap() {
            pieces.extend_from_slice(block);
        }
        assert_eq!(pieces, whole.samples);
        // From any frame on, a seek gives what the whole decode does.
        for at in [0u64, 1, 17, 31, 32] {
            decoder.seek(&stream, &bytes, at).unwrap();
            assert_eq!(decoder.position(), at);
            let mut rest = Vec::new();
            while let Some(block) = decoder.next(&stream, &bytes).unwrap() {
                rest.extend_from_slice(block);
            }
            assert_eq!(rest, whole.samples[at as usize..], "{at}");
        }
    }

    #[test]
    fn crc8_mismatch_is_corrupt() {
        let samples = [0i64];
        let mut bytes = encode_constant_flac(8_000, 1, 16, &samples, &[]);
        // Last header byte of the first frame is the CRC-8.
        *bytes.last_mut().unwrap() = bytes.last().unwrap().wrapping_add(1);
        // The CRC-16 is the last two bytes; corrupt an earlier frame-header CRC.
        // Walk to the first frame: after STREAMINFO (4+4+34).
        let frame_start = 4 + 4 + 34;
        bytes[frame_start + 6] ^= 0xFF; // the CRC-8 we wrote after utf8 + uncommon blocksize
        assert!(matches!(decode_all(&bytes), Err(CodecError::Corrupt(_))));
    }

    #[test]
    fn crc16_mismatch_is_corrupt() {
        let mut bytes = encode_constant_flac(8_000, 1, 16, &[0], &[]);
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert!(matches!(
            decode_all(&bytes),
            Err(CodecError::Corrupt("flac crc16"))
        ));
    }

    #[test]
    fn strict_framing_rejects_truncation_and_missing_sync() {
        let mut truncated = encode_constant_flac(8_000, 1, 16, &[1, 2, 3], &[]);
        truncated.pop();
        assert!(matches!(decode_all(&truncated), Err(CodecError::Truncated)));

        let mut missing_sync = encode_constant_flac(8_000, 1, 16, &[1, 2, 3], &[]);
        let second_frame = 4 + 4 + STREAMINFO_LEN + 12;
        missing_sync.insert(second_frame, 0);
        assert!(matches!(
            decode_all(&missing_sync),
            Err(CodecError::Corrupt("flac frame sync"))
        ));
    }

    #[test]
    fn declared_total_is_exact() {
        let mut premature = encode_constant_flac(8_000, 1, 16, &[1, 2, 3], &[]);
        set_total_samples(&mut premature, 4);
        assert!(matches!(decode_all(&premature), Err(CodecError::Truncated)));

        let mut trailing = encode_constant_flac(8_000, 1, 16, &[1, 2, 3], &[]);
        set_total_samples(&mut trailing, 2);
        assert!(matches!(
            decode_all(&trailing),
            Err(CodecError::Corrupt("flac data after declared total"))
        ));

        let mut crossing = encode_fixed0_flac(16_000, 16, &[0, 1, 2, 3, 4, 5, 6, 7]);
        set_total_samples(&mut crossing, 7);
        assert!(matches!(
            decode_all(&crossing),
            Err(CodecError::Corrupt("flac frame crosses declared total"))
        ));
    }

    #[test]
    fn frame_format_is_immutable() {
        let mut bytes = encode_constant_flac(8_000, 1, 16, &[0], &[]);
        let start = 4 + 4 + STREAMINFO_LEN;
        bytes[start + 3] |= 1 << 1; // explicit 8-bit frame in a 16-bit stream
        rewrite_single_frame_crcs(&mut bytes);
        assert!(matches!(
            decode_all(&bytes),
            Err(CodecError::Corrupt("flac frame format change"))
        ));
    }

    #[test]
    fn non_zero_frame_padding_is_corrupt() {
        let mut bytes = encode_stereo_assignment(16, 8, 1234, -5678);
        let start = 4 + 4 + STREAMINFO_LEN;
        let body = start + 7;
        bytes[body + 6] |= 1; // one of the seven alignment bits
        rewrite_single_frame_crcs(&mut bytes);
        assert!(matches!(
            decode_all(&bytes),
            Err(CodecError::Corrupt("flac non-zero frame padding"))
        ));
    }

    #[test]
    fn all_channel_assignments_decode_sample_exact() {
        for code in [1, 8, 9, 10] {
            let bytes = encode_stereo_assignment(16, code, 1234, -5678);
            let audio = decode_all(&bytes).unwrap_or_else(|e| panic!("assignment {code}: {e}"));
            assert_eq!(audio.samples, vec![1234.0 / 32768.0, -5678.0 / 32768.0]);
        }
    }

    #[test]
    fn thirty_two_bit_side_channel_is_supported() {
        let bytes = encode_stereo_assignment(32, 8, i32::MAX as i64, i32::MIN as i64);
        let audio = decode_all(&bytes).unwrap();
        assert_eq!(frames(&audio), 1);
        assert_eq!(audio.channels, 2);
        assert!(audio.samples[0] > 0.999_999);
        assert_eq!(audio.samples[1], -1.0);
    }

    #[test]
    fn progressive_buffers_do_not_grow() {
        let bytes = encode_fixed0_flac(16_000, 16, &[0, 1, -1, 2, -2, 3, -3, 4]);
        let stream = FlacStream::open(&bytes, &Limits::default()).unwrap();
        let mut decoder = FlacDecoder::new(&stream);
        let capacities = |d: &FlacDecoder| {
            (
                d.pcm.capacity(),
                d.out.capacity(),
                d.scratch.iter().map(Vec::capacity).collect::<Vec<_>>(),
            )
        };
        let before = capacities(&decoder);
        assert!(decoder.next(&stream, &bytes).unwrap().is_some());
        assert_eq!(before, capacities(&decoder));
    }

    #[test]
    fn limits_are_enforced() {
        let samples = [0i64; 20];
        let bytes = encode_constant_flac(8_000, 1, 16, &samples, &[]);
        let err = decode_all_limited(
            &bytes,
            Limits {
                max_frames: 4,
                ..Limits::default()
            },
        );
        assert!(matches!(err, Err(CodecError::TooLarge(_))), "{err:?}");
        let tight = Limits {
            max_channels: 0,
            ..Limits::default()
        };
        assert!(matches!(
            decode_all_limited(&bytes, tight),
            Err(CodecError::TooLarge(_))
        ));
    }

    #[test]
    fn garbage_is_refused_without_panicking() {
        assert!(decode_all(b"").is_err());
        assert!(decode_all(b"this is not a flac file, not even a little").is_err());
        assert!(FlacStream::open(&[0xff; 64], &Limits::default()).is_err());
        assert!(looks_like_flac(b"fLaC"));
        assert!(!looks_like_flac(b"ID3"));
    }

    fn write_rice(w: &mut BitWriter, n: i32, param: u32) {
        let u = zigzag(n);
        let q = if param == 0 { u } else { u >> param };
        let rem = if param == 0 {
            0
        } else {
            u & ((1 << param) - 1)
        };
        for _ in 0..q {
            w.put(0, 1);
        }
        w.put(1, 1);
        if param > 0 {
            w.put(rem as u64, param);
        }
    }

    fn encode_fixed0_flac(rate: u32, bps: u8, samples: &[i64]) -> Vec<u8> {
        let n = samples.len();
        let mut file = b"fLaC".to_vec();
        let info = streaminfo_body(rate, 1, bps, n as u64, n as u16);
        push_block(&mut file, true, 0, &info);

        // Uncommon 8-bit blocksize, rate and bps from STREAMINFO, mono.
        let mut frame = vec![0xFF, 0xF8, 0x60, 0x00];
        write_utf8_uint(&mut frame, 0);
        frame.push((n as u8).wrapping_sub(1));
        let crc = crc8(&frame);
        frame.push(crc);

        let mut w = BitWriter::new();
        w.put(0, 1);
        w.put(0b001000, 6); // FIXED order 0
        w.put(0, 1);
        w.put(0, 2); // rice method 0
        w.put(0, 4); // partition order 0
        w.put(2, 4); // rice param 2
        for &s in samples {
            write_rice(&mut w, s as i32, 2);
        }
        w.align();
        frame.extend_from_slice(&w.bytes);
        let fcrc = crc16(&frame);
        frame.extend_from_slice(&fcrc.to_be_bytes());
        file.extend_from_slice(&frame);
        file
    }

    #[test]
    fn fixed_order0_rice_roundtrip() {
        let samples = [0i64, 1, -1, 2, -2, 7, -8, 15];
        let bytes = encode_fixed0_flac(16_000, 16, &samples);
        let audio = decode_all(&bytes).unwrap();
        assert_eq!(frames(&audio), 8);
        let scale = 32768.0;
        for (i, &s) in samples.iter().enumerate() {
            let got = audio.samples[i];
            assert!((got - s as f32 / scale).abs() < 1e-9, "{i}: {got}");
        }
    }

    #[test]
    fn supported_bit_depths_scale() {
        let bytes8 = encode_constant_flac(8_000, 1, 8, &[64, -128], &[]);
        let a = decode_all(&bytes8).unwrap();
        assert!((a.samples[0] - 0.5).abs() < 1e-6);
        assert!((a.samples[1] + 1.0).abs() < 1e-6);

        let bytes24 = encode_constant_flac(8_000, 1, 24, &[1 << 22], &[]);
        let b = decode_all(&bytes24).unwrap();
        assert!((b.samples[0] - 0.5).abs() < 1e-6);

        let bytes20 = encode_constant_flac(8_000, 1, 20, &[1 << 18], &[]);
        assert!((decode_all(&bytes20).unwrap().samples[0] - 0.5).abs() < 1e-6);

        let bytes32 = encode_constant_flac(8_000, 1, 32, &[1 << 30, i32::MIN as i64], &[]);
        let d = decode_all(&bytes32).unwrap();
        assert_eq!(d.samples, vec![0.5, -1.0]);
    }
}
