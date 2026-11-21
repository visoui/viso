//! One Opus stream's decoder: SILK, CELT or both per frame, the redundant
//! CELT frames that smooth a switch between them, and the cross-fades a
//! switch without one needs. Then several streams mapped onto a file's
//! channels.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use super::celt::{CeltDecoder, FrameParams, MAX_FRAME};
use super::packet::{self, Bandwidth, Frames, MAX_PACKET_SAMPLES, Mode};
use super::range::RangeDecoder;
use super::silk::SilkDecoder;

const F20: usize = 960;
const F10: usize = 480;
const F5: usize = 240;
const F2_5: usize = 120;
/// The longest SILK frame, 60 ms.
const MAX_SILK_FRAME: usize = 2880;

/// A packet that does not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPacket;

impl From<packet::BadPacket> for BadPacket {
    fn from(_: packet::BadPacket) -> BadPacket {
        BadPacket
    }
}

/// The overlap window's squares, which every cross-fade weighs by.
fn fade_weights() -> &'static [f32; F2_5] {
    static W: std::sync::OnceLock<[f32; F2_5]> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        let mut w = [0.0; F2_5];
        for (i, slot) in w.iter_mut().enumerate() {
            let x = super::celt::window(i);
            *slot = x * x;
        }
        w
    })
}

/// `out = w * b + (1 - w) * a` over `F2_5` frames of `channels`.
fn smooth_fade(a: &[f32], b: &[f32], out: &mut [f32], channels: usize) {
    let w = fade_weights();
    for (i, &wi) in w.iter().enumerate().take(F2_5) {
        for k in i * channels..(i + 1) * channels {
            out[k] = wi * b[k] + (1.0 - wi) * a[k];
        }
    }
}

/// A single-stream Opus decoder of one or two output channels at 48 kHz.
pub struct Decoder {
    channels: usize,
    silk: Box<SilkDecoder>,
    celt: CeltDecoder,
    stream_channels: usize,
    bandwidth: Bandwidth,
    mode: Mode,
    prev_mode: Option<Mode>,
    frame_size: usize,
    prev_redundancy: bool,
    silk_rate: u32,
    #[cfg(test)]
    range_final: u32,
    pcm_silk: Box<[i16; 2 * MAX_SILK_FRAME]>,
}

impl Decoder {
    pub fn new(channels: usize) -> Decoder {
        let channels = channels.clamp(1, 2);
        Decoder {
            channels,
            silk: Box::new(SilkDecoder::new(channels)),
            celt: CeltDecoder::new(channels),
            stream_channels: channels,
            bandwidth: Bandwidth::Full,
            mode: Mode::Celt,
            prev_mode: None,
            frame_size: F2_5,
            prev_redundancy: false,
            silk_rate: 16_000,
            #[cfg(test)]
            range_final: 0,
            pcm_silk: Box::new([0; 2 * MAX_SILK_FRAME]),
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Forgets every packet decoded so far.
    pub fn reset(&mut self) {
        self.silk.reset();
        self.celt.reset();
        self.stream_channels = self.channels;
        self.bandwidth = Bandwidth::Full;
        self.mode = Mode::Celt;
        self.prev_mode = None;
        self.frame_size = F2_5;
        self.prev_redundancy = false;
        self.silk_rate = 16_000;
        self.note_range(0);
    }

    /// The range coder's final state for the last packet, as an encoder
    /// reports it.
    #[cfg(test)]
    pub fn final_range(&self) -> u32 {
        self.range_final
    }

    /// Keeps the range coder's final state where a test checks it.
    #[cfg(test)]
    fn note_range(&mut self, range: u32) {
        self.range_final = range;
    }

    #[cfg(not(test))]
    fn note_range(&mut self, _range: u32) {}

    /// Decodes the packet `frames` was parsed from, `data`, into `pcm`:
    /// the frames written per channel.
    pub fn decode(
        &mut self,
        data: &[u8],
        frames: &Frames,
        pcm: &mut [f32],
    ) -> Result<usize, BadPacket> {
        let toc = frames.toc;
        let total = frames.samples();
        if pcm.len() < total * self.channels {
            return Err(BadPacket);
        }
        self.mode = toc.mode();
        self.bandwidth = toc.bandwidth();
        self.frame_size = toc.frame_samples();
        self.stream_channels = toc.channels();
        let mut done = 0usize;
        for &(at, len) in &frames.frames[..frames.count] {
            let frame = data.get(at..at + len).ok_or(BadPacket)?;
            let n =
                self.decode_frame(Some(frame), &mut pcm[done * self.channels..], total - done)?;
            done += n;
        }
        Ok(done)
    }

    /// Conceals `samples` lost frames.
    pub fn conceal(&mut self, samples: usize, pcm: &mut [f32]) -> usize {
        let mut done = 0;
        while done < samples {
            let n = self
                .decode_frame(None, &mut pcm[done * self.channels..], samples - done)
                .unwrap_or(0);
            if n == 0 {
                pcm[done * self.channels..samples * self.channels].fill(0.0);
                return samples;
            }
            done += n;
        }
        done
    }

    fn celt_params(&self, start: usize) -> FrameParams {
        let end = match self.bandwidth {
            Bandwidth::Narrow => 13,
            Bandwidth::Medium | Bandwidth::Wide => 17,
            Bandwidth::SuperWide => 19,
            Bandwidth::Full => 21,
        };
        FrameParams {
            stream_channels: self.stream_channels,
            start,
            end,
        }
    }

    /// Decodes one frame, or conceals one when `data` is `None` or holds a
    /// byte or less, into `pcm`: the frames written, at most `frame_size`.
    fn decode_frame(
        &mut self,
        data: Option<&[u8]>,
        pcm: &mut [f32],
        frame_size: usize,
    ) -> Result<usize, BadPacket> {
        let ch = self.channels;
        let mut frame_size = frame_size;
        let data = match data {
            Some(d) if d.len() > 1 => Some(d),
            _ => {
                frame_size = frame_size.min(self.frame_size);
                None
            }
        };
        let mut len = data.map_or(0, <[u8]>::len);
        let (audiosize, mode) = match data {
            Some(_) => (self.frame_size, self.mode),
            None => {
                let Some(prev) = self.prev_mode else {
                    pcm[..frame_size * ch].fill(0.0);
                    return Ok(frame_size);
                };
                (frame_size, prev)
            }
        };
        if data.is_none() && frame_size > F20 && mode != Mode::Silk {
            let mut done = 0;
            while done < frame_size {
                let n = self.decode_frame(None, &mut pcm[done * ch..], F20)?;
                if n != F20 {
                    return Err(BadPacket);
                }
                done += n;
            }
            return Ok(frame_size);
        }
        let mut dec = RangeDecoder::new(data.unwrap_or(&[]));

        let mut pcm_transition = [0.0f32; F5 * 2];
        let mut transition = false;
        if data.is_some()
            && let Some(prev) = self.prev_mode
            && ((mode == Mode::Celt && prev != Mode::Celt && !self.prev_redundancy)
                || (mode != Mode::Celt && prev == Mode::Celt))
        {
            transition = true;
            if mode == Mode::Celt {
                self.decode_frame(None, &mut pcm_transition, F5.min(audiosize))?;
            }
        }
        if audiosize > frame_size || pcm.len() < audiosize * ch {
            return Err(BadPacket);
        }
        let frame_size = audiosize;

        if mode != Mode::Celt {
            if self.prev_mode == Some(Mode::Celt) {
                self.silk.reset();
            }
            let payload_ms = (1000 * audiosize / 48_000).max(10) as u32;
            if data.is_some() {
                self.silk_rate = if mode == Mode::Silk {
                    match self.bandwidth {
                        Bandwidth::Narrow => 8_000,
                        Bandwidth::Medium => 12_000,
                        _ => 16_000,
                    }
                } else {
                    16_000
                };
            }
            let lost = data.is_none();
            let mut decoded = 0usize;
            loop {
                let out = &mut self.pcm_silk[decoded * ch..];
                let n = match self.silk.decode(
                    &mut dec,
                    self.stream_channels,
                    self.silk_rate,
                    payload_ms,
                    lost,
                    decoded == 0,
                    out,
                ) {
                    Ok(n) if n > 0 => n,
                    _ if lost => {
                        let n = frame_size - decoded;
                        out[..n * ch].fill(0);
                        n
                    }
                    _ => return Err(BadPacket),
                };
                decoded += n;
                if decoded >= frame_size {
                    break;
                }
            }
        }

        let mut redundancy = false;
        let mut celt_to_silk = false;
        let mut redundancy_bytes = 0usize;
        if mode != Mode::Celt
            && data.is_some()
            && dec.tell() + 17 + 20 * i32::from(self.mode == Mode::Hybrid) <= 8 * len as i32
        {
            redundancy = mode != Mode::Hybrid || dec.bit_logp(12);
            if redundancy {
                celt_to_silk = dec.bit_logp(1);
                redundancy_bytes = if mode == Mode::Hybrid {
                    dec.uint(256) as usize + 2
                } else {
                    len.saturating_sub(((dec.tell() + 7) >> 3) as usize)
                };
                if redundancy_bytes > len || (len - redundancy_bytes) * 8 < dec.tell() as usize {
                    len = 0;
                    redundancy_bytes = 0;
                    redundancy = false;
                } else {
                    len -= redundancy_bytes;
                }
                dec.shrink(redundancy_bytes);
            }
        }
        let start_band = if mode != Mode::Celt { 17 } else { 0 };
        if redundancy {
            transition = false;
        }
        if transition && mode != Mode::Celt {
            self.decode_frame(None, &mut pcm_transition, F5.min(audiosize))?;
        }

        let mut redundant_audio = [0.0f32; F5 * 2];
        let mut redundant_rng = 0u32;
        let redundant = data
            .and_then(|d| d.get(len..len + redundancy_bytes))
            .unwrap_or(&[]);
        if redundancy && celt_to_silk {
            let mut rd = RangeDecoder::new(redundant);
            self.celt.decode(
                Some(&mut rd),
                redundant.len(),
                self.celt_params(0),
                F5,
                &mut redundant_audio,
            );
            redundant_rng = self.celt.final_range();
        }

        if mode != Mode::Silk {
            let celt_frame = frame_size.min(F20);
            if Some(mode) != self.prev_mode && self.prev_mode.is_some() && !self.prev_redundancy {
                self.celt.reset();
            }
            let params = self.celt_params(start_band);
            let rd = if data.is_some() { Some(&mut dec) } else { None };
            self.celt.decode(rd, len, params, celt_frame, pcm);
        } else {
            pcm[..frame_size * ch].fill(0.0);
            if self.prev_mode == Some(Mode::Hybrid)
                && !(redundancy && celt_to_silk && self.prev_redundancy)
            {
                let silence = [0xffu8, 0xff];
                let mut rd = RangeDecoder::new(&silence);
                self.celt
                    .decode(Some(&mut rd), 2, self.celt_params(0), F2_5, pcm);
            }
        }

        if mode != Mode::Celt {
            for (p, &s) in pcm[..frame_size * ch].iter_mut().zip(self.pcm_silk.iter()) {
                *p += f32::from(s) * (1.0 / 32768.0);
            }
        }

        if redundancy && !celt_to_silk {
            self.celt.reset();
            let mut rd = RangeDecoder::new(redundant);
            self.celt.decode(
                Some(&mut rd),
                redundant.len(),
                self.celt_params(0),
                F5,
                &mut redundant_audio,
            );
            redundant_rng = self.celt.final_range();
            let at = ch * (frame_size - F2_5);
            let mut faded = [0.0f32; F2_5 * 2];
            smooth_fade(&pcm[at..], &redundant_audio[ch * F2_5..], &mut faded, ch);
            pcm[at..at + F2_5 * ch].copy_from_slice(&faded[..F2_5 * ch]);
        }
        if redundancy && celt_to_silk {
            pcm[..F2_5 * ch].copy_from_slice(&redundant_audio[..F2_5 * ch]);
            let at = ch * F2_5;
            let mut faded = [0.0f32; F2_5 * 2];
            smooth_fade(&redundant_audio[at..], &pcm[at..], &mut faded, ch);
            pcm[at..at + F2_5 * ch].copy_from_slice(&faded[..F2_5 * ch]);
        }
        if transition {
            let mut faded = [0.0f32; F2_5 * 2];
            if audiosize >= F5 {
                pcm[..F2_5 * ch].copy_from_slice(&pcm_transition[..F2_5 * ch]);
                let at = ch * F2_5;
                smooth_fade(&pcm_transition[at..], &pcm[at..], &mut faded, ch);
                pcm[at..at + F2_5 * ch].copy_from_slice(&faded[..F2_5 * ch]);
            } else {
                smooth_fade(&pcm_transition, pcm, &mut faded, ch);
                pcm[..F2_5 * ch].copy_from_slice(&faded[..F2_5 * ch]);
            }
        }

        self.note_range(if len <= 1 {
            0
        } else {
            dec.range() ^ redundant_rng
        });
        self.prev_mode = Some(mode);
        self.prev_redundancy = redundancy && !celt_to_silk;
        Ok(audiosize)
    }
}

/// How a file's channels come from its streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    pub streams: usize,
    /// The first `coupled` streams are stereo.
    pub coupled: usize,
    /// Per output channel: its stream channel, `2 * coupled` stereo ones
    /// first, or 255 for silence.
    pub table: Vec<u8>,
}

/// Decodes the multistream packets of a file into its channels.
pub struct MultiDecoder {
    streams: Vec<Decoder>,
    mapping: Mapping,
    /// One packet of each stream's output.
    bufs: Vec<Vec<f32>>,
}

impl MultiDecoder {
    pub fn new(mapping: &Mapping) -> MultiDecoder {
        let streams: Vec<Decoder> = (0..mapping.streams)
            .map(|s| Decoder::new(if s < mapping.coupled { 2 } else { 1 }))
            .collect();
        let bufs = streams
            .iter()
            .map(|d| vec![0.0f32; MAX_PACKET_SAMPLES * d.channels()])
            .collect();
        MultiDecoder {
            streams,
            mapping: mapping.clone(),
            bufs,
        }
    }

    pub fn reset(&mut self) {
        for s in &mut self.streams {
            s.reset();
        }
    }

    /// Decodes `packet` into `out`, interleaved by the mapping's channels:
    /// the frames written. A packet that does not decode is concealed, for
    /// `fallback` frames.
    pub fn decode(&mut self, packet: &[u8], fallback: usize, out: &mut [f32]) -> usize {
        match self.decode_streams(packet) {
            Ok(n) => {
                self.interleave(n, out);
                n
            }
            Err(BadPacket) => self.conceal(fallback, out),
        }
    }

    /// Conceals `samples` lost frames.
    pub fn conceal(&mut self, samples: usize, out: &mut [f32]) -> usize {
        let n = samples.min(MAX_PACKET_SAMPLES);
        for (s, buf) in self.streams.iter_mut().zip(&mut self.bufs) {
            s.conceal(n, buf);
        }
        self.interleave(n, out);
        n
    }

    fn decode_streams(&mut self, packet: &[u8]) -> Result<usize, BadPacket> {
        let mut at = 0usize;
        let count = self.streams.len();
        let mut samples = None;
        for (k, (s, buf)) in self.streams.iter_mut().zip(&mut self.bufs).enumerate() {
            let data = packet.get(at..).ok_or(BadPacket)?;
            let frames = packet::parse(data, k + 1 < count)?;
            let n = s.decode(data, &frames, buf)?;
            if *samples.get_or_insert(n) != n {
                return Err(BadPacket);
            }
            at += frames.len;
        }
        samples.ok_or(BadPacket)
    }

    fn interleave(&self, n: usize, out: &mut [f32]) {
        let channels = self.mapping.table.len();
        let coupled = self.mapping.coupled;
        for (c, &m) in self.mapping.table.iter().enumerate() {
            let m = usize::from(m);
            let src = if m == 255 {
                None
            } else if m < 2 * coupled {
                Some((m / 2, m % 2, 2))
            } else {
                Some((coupled + m - 2 * coupled, 0, 1))
            };
            match src.filter(|&(s, _, _)| s < self.bufs.len()) {
                Some((s, k, stride)) => {
                    let buf = &self.bufs[s];
                    for i in 0..n {
                        out[i * channels + c] = buf[i * stride + k];
                    }
                }
                None => {
                    for i in 0..n {
                        out[i * channels + c] = 0.0;
                    }
                }
            }
        }
    }
}

const _: () = assert!(MAX_FRAME == F20);
const _: () = assert!(F10 * 2 == F20);
