//! MPEG-1, MPEG-2 and MPEG-2.5 Layer III.
//!
//! Every Layer III variant whose frame length the header gives: mono, stereo,
//! dual channel and both joint-stereo modes (mid/side and intensity), every
//! block type including mixed blocks, and the bit reservoir that lets a
//! granule's data start in an earlier frame. Free-format streams (bitrate
//! index 0) and Layers I and II are refused.
//!
//! ID3v2 and ID3v1 tags are skipped. A LAME/Lavc tag's encoder delay and
//! padding are trimmed, with the 529 samples the filterbank itself delays, so
//! a stream plays gapless.
//!
//! [`Mp3Stream::open`] walks the frame headers once into an index of their
//! offsets; a decoder seeks by restarting enough frames earlier that the
//! reservoir and the filterbank's history are whole again, then drops the
//! samples before the target, so a seek gives exactly what decoding through
//! would have.

mod bits;
mod header;
mod layer3;
mod synth;
mod tables;
mod tables_lsf;

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{CodecError, Limits};
use header::FrameHeader;
use layer3::{ChannelState, GranuleScratch};

pub(super) use header::looks_like_mp3;

/// Bytes of main data the reservoir can be asked to look back over, from the
/// 9-bit `main_data_begin` field.
const MAX_RESERVOIR: usize = 511;
/// The largest frame: 1441 bytes at 320 kbit/s and 32 kHz, padded.
const MAX_FRAME: usize = 2048;

/// The flag on an indexed offset that the frame was found by searching past
/// damage, so the reservoir before it is dropped.
const RESYNCED: u32 = 1 << 31;

/// Samples of delay the Layer III synthesis filterbank adds on its own.
const FILTERBANK_DELAY: u64 = 529;

/// An MP3 file as indexed once: where its audio lies, each frame's offset,
/// and what the gapless trims take off either end.
#[derive(Debug, Clone)]
pub(super) struct Mp3Stream {
    /// The audio between the containers, in the file's bytes.
    start: usize,
    end: usize,
    first: FrameHeader,
    /// Each audio frame's offset in the audio, the VBR header frame left out.
    frames: Vec<u32>,
    /// Samples a frame holds.
    per_frame: u64,
    /// Samples trimmed from the front, and the frames left after both trims.
    skip_front: u64,
    total: u64,
}

impl Mp3Stream {
    /// Indexes the frames of `bytes`.
    pub(super) fn open(bytes: &[u8], limits: &Limits) -> Result<Mp3Stream, CodecError> {
        let start = header::id3v2_len(bytes);
        let audio = header::strip_containers(bytes);
        let end = start + audio.len();
        let (at, first) = header::find_frame(audio, 0).ok_or(CodecError::Empty)?;
        let vbr = header::parse_vbr_header(&audio[at..], &first);
        let (skip_front, skip_back) = match vbr.and_then(|v| v.delay) {
            Some((delay, padding)) => (
                u64::from(delay) + FILTERBANK_DELAY,
                u64::from(padding).saturating_sub(FILTERBANK_DELAY),
            ),
            None => (FILTERBANK_DELAY, 0),
        };
        let per_frame = first.samples_per_frame() as u64;
        let most = (limits.max_frames as u64)
            .saturating_add(skip_front + skip_back)
            .div_ceil(per_frame)
            .saturating_add(1);
        let mut frames = Vec::new();
        let mut format = first;
        let mut cursor = at;
        let mut seen = 0u64;
        while let Some((at, h, resynced)) = next_header(audio, cursor, &format) {
            cursor = at + h.frame_bytes;
            if h.sample_rate != first.sample_rate || h.channels() != first.channels() {
                return Err(CodecError::Unsupported("mp3 format changes mid-stream"));
            }
            format = h;
            seen += 1;
            if seen == 1 {
                let frame_end = (at + h.frame_bytes).min(audio.len());
                if header::parse_vbr_header(&audio[at..frame_end], &h).is_some() {
                    continue;
                }
            }
            if frames.len() as u64 >= most {
                return Err(CodecError::TooLarge("mp3 stream exceeds the frame budget"));
            }
            if at >= RESYNCED as usize {
                return Err(CodecError::TooLarge("mp3 file size"));
            }
            frames.push(at as u32 | if resynced { RESYNCED } else { 0 });
        }
        let raw = frames.len() as u64 * per_frame;
        let total = raw.saturating_sub(skip_front + skip_back);
        if total == 0 {
            return Err(CodecError::Empty);
        }
        if total > limits.max_frames as u64 {
            return Err(CodecError::TooLarge("mp3 stream exceeds the frame budget"));
        }
        frames.shrink_to_fit();
        Ok(Mp3Stream {
            start,
            end,
            first,
            frames,
            per_frame,
            skip_front,
            total,
        })
    }

    pub(super) fn rate(&self) -> u32 {
        self.first.sample_rate
    }

    pub(super) fn channels(&self) -> u16 {
        self.first.channels() as u16
    }

    pub(super) fn frames(&self) -> u64 {
        self.total
    }

    /// The most frames a block holds.
    pub(super) fn max_block(&self) -> usize {
        self.per_frame as usize
    }

    fn audio<'b>(&self, bytes: &'b [u8]) -> Result<&'b [u8], CodecError> {
        bytes.get(self.start..self.end).ok_or(CodecError::Truncated)
    }
}

/// The header of the frame at or after `at`: the one at `at` when it follows
/// on from `format`, else the next confirmed one, which also steps over a
/// tag inside the audio; true with it when it had to be searched for.
fn next_header(
    audio: &[u8],
    at: usize,
    format: &FrameHeader,
) -> Option<(usize, FrameHeader, bool)> {
    let word = audio.get(at..at.checked_add(4)?)?;
    let word = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
    if let Some(h) = FrameHeader::parse(word)
        && format.compatible_with(&h)
    {
        return Some((at, h, false));
    }
    header::find_frame(audio, at).map(|(at, h)| (at, h, true))
}

/// An MP3 decoder's state; every buffer is allocated when it is made.
pub(super) struct Mp3Decoder {
    /// The next frame to decode, by its index.
    frame: usize,
    reservoir: Vec<u8>,
    scratch: GranuleScratch,
    channels: [ChannelState; 2],
    granule: Box<[[f32; 576]; 2]>,
    out: Vec<f32>,
    /// The samples before this one, counted from the first frame before any
    /// trim, are dropped: the front trim, and up to a seek's target.
    drop_before: u64,
    /// The stream's samples a frame, front trim and frames.
    per_frame: u64,
    skip_front: u64,
    total: u64,
}

impl Mp3Decoder {
    pub(super) fn new(stream: &Mp3Stream) -> Mp3Decoder {
        Mp3Decoder {
            frame: 0,
            reservoir: Vec::with_capacity(MAX_RESERVOIR + MAX_FRAME),
            scratch: GranuleScratch::new(),
            channels: [ChannelState::new(), ChannelState::new()],
            granule: Box::new([[0.0; 576]; 2]),
            out: Vec::with_capacity(1152 * 2),
            drop_before: stream.skip_front,
            per_frame: stream.per_frame,
            skip_front: stream.skip_front,
            total: stream.total,
        }
    }

    /// The frame the next block starts at.
    pub(super) fn position(&self) -> u64 {
        let raw = self.frame as u64 * self.per_frame;
        raw.max(self.drop_before)
            .saturating_sub(self.skip_front)
            .min(self.total)
    }

    /// Makes the next block start at `target`: decoding restarts at the
    /// earliest frame whose successors fill the reservoir before the target's
    /// frame needs it, so every sample from the target on is as a decode from
    /// the start gives it.
    pub(super) fn seek(&mut self, stream: &Mp3Stream, bytes: &[u8], target: u64) {
        let target = target.min(stream.total);
        let raw = target + stream.skip_front;
        let k = ((raw / stream.per_frame) as usize).min(stream.frames.len());
        let mut start = k.saturating_sub(1);
        let mut filled = 0usize;
        if let Ok(audio) = stream.audio(bytes) {
            // Frames before the one ahead of the target's, until they hold the
            // most a reservoir reaches back.
            while start > 0 && filled < MAX_RESERVOIR {
                start -= 1;
                let at = (stream.frames[start] & !RESYNCED) as usize;
                filled += audio
                    .get(at..at + 4)
                    .and_then(|w| FrameHeader::parse(u32::from_be_bytes([w[0], w[1], w[2], w[3]])))
                    .map_or(0, |h| h.main_data_bytes());
            }
        }
        self.frame = start;
        self.reservoir.clear();
        self.channels[0].reset();
        self.channels[1].reset();
        self.drop_before = raw;
    }

    /// The next block: interleaved samples, `None` at the end.
    pub(super) fn next<'s>(
        &'s mut self,
        stream: &Mp3Stream,
        bytes: &[u8],
    ) -> Result<Option<&'s [f32]>, CodecError> {
        let audio = stream.audio(bytes)?;
        let end = stream.skip_front + stream.total;
        let per = stream.per_frame;
        let ch = stream.first.channels();
        loop {
            let Some(&at) = stream.frames.get(self.frame) else {
                return Ok(None);
            };
            let raw = self.frame as u64 * per;
            if raw >= end {
                return Ok(None);
            }
            self.frame += 1;
            if at & RESYNCED != 0 {
                // What the reservoir holds no longer belongs to what follows.
                self.reservoir.clear();
            }
            let at = (at & !RESYNCED) as usize;
            let header = audio
                .get(at..at + 4)
                .and_then(|w| FrameHeader::parse(u32::from_be_bytes([w[0], w[1], w[2], w[3]])))
                .ok_or(CodecError::Corrupt("mp3 frame header"))?;
            // A frame wholly before the samples kept is decoded only for the
            // reservoir and history it leaves.
            let frame_end = (at + header.frame_bytes).min(audio.len());
            let frame = &audio[at..frame_end];
            let decoded = self.decode_frame(&header, frame);
            if !decoded {
                self.out.clear();
                self.out.resize(per as usize * ch, 0.0);
            }
            let from = self.drop_before.max(raw);
            let to = end.min(raw + per);
            if to <= from {
                continue;
            }
            let a = (from - raw) as usize * ch;
            let b = (to - raw) as usize * ch;
            return Ok(Some(&self.out[a..b]));
        }
    }

    /// Runs the granules of one frame into `out`; false when the reservoir
    /// cannot supply it or its side info is damaged, and it sounds as
    /// silence.
    fn decode_frame(&mut self, header: &FrameHeader, frame: &[u8]) -> bool {
        let side_start = 4 + usize::from(header.protected) * 2;
        let main_start = side_start + header.side_info_bytes();
        let side = frame
            .get(side_start..main_start)
            .and_then(|bytes| layer3::read_side_info(bytes, header).ok());
        let Some(side) = side else {
            // Its data would leave the reservoir describing bytes that no
            // longer belong to what follows.
            self.reservoir.clear();
            return false;
        };
        let main = frame.get(main_start..).unwrap_or(&[]);
        let available = self.reservoir.len();
        if side.main_data_begin > available {
            // Later frames need its data; this one sounds as silence.
            self.push_reservoir(main);
            self.trim_reservoir();
            return false;
        }
        let start = available - side.main_data_begin;
        self.push_reservoir(main);
        let mut bit_pos = start * 8;
        self.out.clear();
        for granule in 0..header.granules() {
            match layer3::decode_granule(
                header,
                &side,
                granule,
                &self.reservoir,
                bit_pos,
                &mut self.scratch,
                &mut self.channels,
                &mut self.granule,
            ) {
                Ok(next) => {
                    bit_pos = next;
                    self.append_granule(header);
                }
                Err(_) => {
                    // A corrupt granule: silence for the rest of the frame,
                    // the granules already decoded kept.
                    self.granule[0].fill(0.0);
                    self.granule[1].fill(0.0);
                    for _ in granule..header.granules() {
                        self.append_granule(header);
                    }
                    break;
                }
            }
        }
        self.trim_reservoir();
        true
    }

    fn append_granule(&mut self, header: &FrameHeader) {
        let channels = header.channels();
        for i in 0..576 {
            for ch in 0..channels {
                self.out.push(self.granule[ch][i]);
            }
        }
    }

    fn push_reservoir(&mut self, main: &[u8]) {
        let room = MAX_RESERVOIR + MAX_FRAME - self.reservoir.len();
        let main = &main[..main.len().min(room)];
        self.reservoir.extend_from_slice(main);
    }

    fn trim_reservoir(&mut self) {
        if self.reservoir.len() > MAX_RESERVOIR {
            let drop = self.reservoir.len() - MAX_RESERVOIR;
            self.reservoir.drain(..drop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_is_refused_without_panicking() {
        let limits = Limits::default();
        assert!(matches!(
            Mp3Stream::open(b"", &limits),
            Err(CodecError::Empty)
        ));
        assert!(Mp3Stream::open(b"this is not an mp3 file, not even a little", &limits).is_err());
        assert!(Mp3Stream::open(&[0xff; 64], &limits).is_err());
    }
}
