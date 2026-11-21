//! Ogg Opus: SILK, CELT and hybrid frames, mono, stereo and multistream
//! files of channel mapping families 0 and 1, decoded to 48 kHz.
//!
//! [`OpusStream::open`] reads the identification and comment headers and
//! walks the packets' table-of-contents bytes (no audio decoded) into an
//! index of every [`INDEX_EVERY`]th packet with the sample it starts at.
//! The stream's length is its last granule position less the pre-skip;
//! the samples the encoder padded the end with are trimmed. The header's
//! output gain is applied.
//!
//! A seek starts the decoder again at the last indexed packet at least
//! [`PRE_ROLL`] samples before its target and drops what comes before the
//! target: SILK and CELT carry state from frame to frame, so a decode from
//! there converges on what decoding through gives within that time rather
//! than matching it bit for bit. A seek to the start is exact.

mod celt;
mod decoder;
mod packet;
mod range;
mod silk;
#[cfg(test)]
mod tests;

use alloc::vec;
use alloc::vec::Vec;

use super::ogg::{self, Mark, PacketReader};
use super::{CodecError, Limits};
use decoder::{Mapping, MultiDecoder};
use packet::MAX_PACKET_SAMPLES;

/// Packets between two entries of a stream's seek index.
const INDEX_EVERY: usize = 16;
/// Samples decoded and dropped before a seek's target, so the decoder's
/// state has settled there: 80 ms.
pub(super) const PRE_ROLL: u64 = 3840;
/// The rate every Opus stream decodes at.
const RATE: u32 = 48_000;

/// The identification header.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Head {
    pub channels: usize,
    /// Samples at 48 kHz to drop from the start of the decode.
    pub pre_skip: u64,
    /// The rate the encoder's input was at, for information.
    pub input_rate: u32,
    /// The output gain, in 1/256 dB.
    pub gain_q8: i16,
    pub family: u8,
    pub mapping: Mapping,
}

impl Head {
    /// The linear factor of the output gain.
    fn gain(&self) -> f32 {
        10f32.powf(f32::from(self.gain_q8) / (20.0 * 256.0))
    }
}

/// Parses an identification header.
pub(super) fn read_head(packet: &[u8], limits: &Limits) -> Result<Head, CodecError> {
    if packet.len() < 19 || &packet[..8] != b"OpusHead" {
        return Err(CodecError::BadHeader("opus identification"));
    }
    // Versions with the same major number (the high four bits) read alike.
    if packet[8] >> 4 != 0 {
        return Err(CodecError::Unsupported("opus header version"));
    }
    let channels = usize::from(packet[9]);
    let pre_skip = u64::from(u16::from_le_bytes([packet[10], packet[11]]));
    let input_rate = u32::from_le_bytes([packet[12], packet[13], packet[14], packet[15]]);
    let gain_q8 = i16::from_le_bytes([packet[16], packet[17]]);
    let family = packet[18];
    if channels == 0 {
        return Err(CodecError::BadHeader("opus channel count"));
    }
    if channels > limits.max_channels {
        return Err(CodecError::TooLarge("opus channel count"));
    }
    let mapping = match family {
        0 => {
            if channels > 2 {
                return Err(CodecError::BadHeader("opus channel count"));
            }
            Mapping {
                streams: 1,
                coupled: channels - 1,
                table: (0..channels as u8).collect(),
            }
        }
        // Vorbis channel order, ambisonics and undefined orders all map
        // their streams with the same table.
        1 | 2 | 255 => {
            if packet.len() < 21 + channels {
                return Err(CodecError::Truncated);
            }
            let streams = usize::from(packet[19]);
            let coupled = usize::from(packet[20]);
            if streams == 0 || coupled > streams || streams + coupled > 255 {
                return Err(CodecError::BadHeader("opus stream count"));
            }
            if family == 1 && channels > 8 {
                return Err(CodecError::BadHeader("opus channel count"));
            }
            let table = packet[21..21 + channels].to_vec();
            if table
                .iter()
                .any(|&m| m != 255 && usize::from(m) >= streams + coupled)
            {
                return Err(CodecError::BadHeader("opus channel mapping"));
            }
            Mapping {
                streams,
                coupled,
                table,
            }
        }
        _ => return Err(CodecError::Unsupported("opus channel mapping family")),
    };
    Ok(Head {
        channels,
        pre_skip,
        input_rate,
        gain_q8,
        family,
        mapping,
    })
}

/// Checks a comment header's framing; its comments are not kept.
pub(super) fn check_tags(packet: &[u8]) -> Result<(), CodecError> {
    if packet.len() < 16 || &packet[..8] != b"OpusTags" {
        return Err(CodecError::BadHeader("opus comment header"));
    }
    let u32_at = |at: usize| -> Option<usize> {
        let b = packet.get(at..at + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let vendor = u32_at(8).ok_or(CodecError::Truncated)?;
    let mut at = 12usize.checked_add(vendor).ok_or(CodecError::Truncated)?;
    let count = u32_at(at).ok_or(CodecError::Truncated)?;
    at += 4;
    for _ in 0..count {
        let len = u32_at(at).ok_or(CodecError::Truncated)?;
        at = at
            .checked_add(4 + len)
            .filter(|&a| a <= packet.len())
            .ok_or(CodecError::Truncated)?;
    }
    Ok(())
}

/// Where a decoder can start again: a packet, and the sample of the whole
/// decode it starts at.
#[derive(Debug, Clone, Copy)]
struct Entry {
    mark: Mark,
    at: u64,
}

/// An Ogg Opus file as read once: its headers, its length and its seek
/// index.
#[derive(Debug, Clone)]
pub(super) struct OpusStream {
    head: Head,
    serial: u32,
    index: Vec<Entry>,
    /// The first sample of the decode that is played.
    front: u64,
    /// One past the last.
    end: u64,
    max_packet: usize,
}

impl OpusStream {
    /// Reads the headers of `bytes` and walks its packets into the index.
    pub(super) fn open(bytes: &[u8], limits: &Limits) -> Result<OpusStream, CodecError> {
        let mut reader = PacketReader::new();
        let head = {
            let packet = reader.next_packet(bytes)?.ok_or(CodecError::Empty)?;
            read_head(packet.data, limits)?
        };
        {
            let packet = reader.next_packet(bytes)?.ok_or(CodecError::Truncated)?;
            check_tags(packet.data)?;
        }
        let serial = reader.serial().ok_or(CodecError::Empty)?;
        let last_granule = ogg::last_page(bytes, Some(serial))
            .map(|p| p.granule)
            .filter(|&g| g != ogg::GRANULE_NONE);

        let mut index = Vec::new();
        let mut at = 0u64;
        let mut count = 0usize;
        let mut max_packet = 0usize;
        // The granule position of the sample the decode starts at, and any
        // samples a short first page trims from the front.
        let mut origin: Option<(u64, u64)> = None;
        while let Ok(Some(packet)) = reader.next_packet(bytes) {
            max_packet = max_packet.max(packet.data.len());
            let n = packet::duration(packet.data).unwrap_or(0) as u64;
            if count.is_multiple_of(INDEX_EVERY) {
                index.push(Entry {
                    mark: packet.start,
                    at,
                });
            }
            count += 1;
            at += n;
            if origin.is_none()
                && let Some(g) = packet.granule
            {
                origin = Some(if g >= at || packet.end_of_stream {
                    (g.saturating_sub(at), 0)
                } else {
                    (0, at - g)
                });
            }
            if packet.end_of_stream {
                break;
            }
        }
        if count == 0 {
            return Err(CodecError::Empty);
        }
        let (origin, trim) = origin.unwrap_or((0, 0));
        let front = head.pre_skip + trim;
        let end = match last_granule {
            Some(g) => at.min(g.saturating_sub(origin)),
            None => at,
        };
        let frames = end.saturating_sub(front);
        if frames == 0 {
            return Err(CodecError::Empty);
        }
        if frames > limits.max_frames as u64 {
            return Err(CodecError::TooLarge("opus frame count"));
        }
        index.shrink_to_fit();
        Ok(OpusStream {
            head,
            serial,
            index,
            front,
            end,
            max_packet,
        })
    }

    pub(super) fn rate(&self) -> u32 {
        RATE
    }

    pub(super) fn channels(&self) -> u16 {
        self.head.channels as u16
    }

    pub(super) fn frames(&self) -> u64 {
        self.end.saturating_sub(self.front)
    }

    /// The most frames a block holds: one packet, 120 ms.
    pub(super) fn max_block(&self) -> usize {
        MAX_PACKET_SAMPLES
    }
}

/// An Opus decoder's state; every buffer is allocated when it is made.
pub(super) struct OpusDecoder {
    reader: PacketReader,
    multi: MultiDecoder,
    gain: f32,
    out: Vec<f32>,
    /// The sample of the whole decode the next packet starts at.
    at: u64,
    /// The samples before this one are dropped, up to a seek's target.
    drop_before: u64,
    started: bool,
    finished: bool,
    /// The stream's played span of the decode.
    front: u64,
    end: u64,
}

impl OpusDecoder {
    pub(super) fn new(stream: &OpusStream) -> OpusDecoder {
        OpusDecoder {
            reader: PacketReader::with_capacity(stream.max_packet),
            multi: MultiDecoder::new(&stream.head.mapping),
            gain: stream.head.gain(),
            out: vec![0.0; MAX_PACKET_SAMPLES * stream.head.channels],
            at: 0,
            drop_before: stream.front,
            started: false,
            finished: false,
            front: stream.front,
            end: stream.end,
        }
    }

    /// The frame the next block starts at.
    pub(super) fn position(&self) -> u64 {
        self.at
            .max(self.drop_before)
            .min(self.end)
            .saturating_sub(self.front)
    }

    /// Makes the next block start at `target`: decoding starts again at the
    /// last indexed packet a pre-roll before it.
    pub(super) fn seek(&mut self, stream: &OpusStream, bytes: &[u8], target: u64) {
        let target = target.min(stream.frames());
        let goal = stream.front + target;
        let from = goal.saturating_sub(PRE_ROLL);
        let k = stream.index.partition_point(|e| e.at <= from).max(1) - 1;
        self.started = true;
        self.drop_before = goal;
        let Some(entry) = stream.index.get(k) else {
            self.finished = true;
            return;
        };
        let ok = self.reader.start_at(bytes, entry.mark, stream.serial);
        self.multi.reset();
        self.at = entry.at;
        self.finished = !ok || goal >= stream.end;
    }

    /// The next block: interleaved samples, `None` at the end.
    pub(super) fn next<'s>(
        &'s mut self,
        stream: &OpusStream,
        bytes: &[u8],
    ) -> Result<Option<&'s [f32]>, CodecError> {
        if !self.started {
            self.seek(stream, bytes, 0);
        }
        let ch = stream.head.channels;
        loop {
            if self.finished {
                return Ok(None);
            }
            let packet = match self.reader.next_packet(bytes) {
                Ok(Some(p)) => p,
                Ok(None) | Err(_) => {
                    self.finished = true;
                    return Ok(None);
                }
            };
            let expect = packet::duration(packet.data).unwrap_or(0);
            let n = if expect == 0 {
                0
            } else {
                self.multi.decode(packet.data, expect, &mut self.out)
            };
            let before = self.at;
            self.at += n as u64;
            if self.at >= stream.end {
                self.finished = true;
            }
            let end = self.at.min(stream.end);
            let from = self.drop_before.max(before);
            if from >= end {
                continue;
            }
            let a = (from - before) as usize * ch;
            let b = (end - before) as usize * ch;
            let block = &mut self.out[a..b];
            for v in block.iter_mut() {
                let s = *v * self.gain;
                *v = if s.is_finite() {
                    s.clamp(-4.0, 4.0)
                } else {
                    0.0
                };
            }
            return Ok(Some(&self.out[a..b]));
        }
    }
}
