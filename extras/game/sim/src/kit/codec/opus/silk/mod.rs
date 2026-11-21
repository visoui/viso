//! SILK, the linear-prediction layer of Opus for speech: narrowband (8
//! kHz), mediumband (12 kHz) and wideband (16 kHz), mono or mid/side
//! stereo, in 10 or 20 ms frames up to three to a packet, resampled to 48
//! kHz.
//!
//! The arithmetic is the integer arithmetic SILK is defined in, so the
//! output is exact. The redundant low-bitrate copies a packet may carry are
//! read past, not decoded; a lost frame is concealed from the last good one.

mod fixed;
mod frame;
mod lpc;
mod plc;
mod resampler;
mod stereo;
mod tables;

use super::range::RangeDecoder;
use frame::{Channel, CondCoding, MAX_FRAME_LENGTH, TYPE_NO_VOICE_ACTIVITY, decode_pulses};
use stereo::Stereo;
use tables::{LBRR_FLAGS_2_ICDF, LBRR_FLAGS_3_ICDF};

/// The output rate.
const API_RATE: i32 = 48_000;
/// The most output frames one call writes: 20 ms at 48 kHz.
pub const MAX_OUTPUT: usize = 960;

/// A SILK decoder of up to two channels, resampling to 48 kHz. Every buffer
/// is part of it, so decoding allocates nothing.
#[derive(Clone)]
pub struct SilkDecoder {
    channels: [Channel; 2],
    stereo: Stereo,
    /// The output channels.
    api_channels: usize,
    prev_api_channels: usize,
    prev_internal_channels: usize,
    prev_decode_only_middle: bool,
    /// Each channel's frame after two samples of history.
    decoded: [[i16; MAX_FRAME_LENGTH + 2]; 2],
    resampled: [i16; MAX_OUTPUT],
}

impl SilkDecoder {
    /// A decoder writing `channels` (1 or 2) interleaved channels.
    pub fn new(channels: usize) -> SilkDecoder {
        SilkDecoder {
            channels: [Channel::new(), Channel::new()],
            stereo: Stereo::default(),
            api_channels: channels.clamp(1, 2),
            prev_api_channels: 0,
            prev_internal_channels: 0,
            prev_decode_only_middle: false,
            decoded: [[0; MAX_FRAME_LENGTH + 2]; 2],
            resampled: [0; MAX_OUTPUT],
        }
    }

    /// Back to the state of a decoder that has seen nothing.
    pub fn reset(&mut self) {
        for ch in &mut self.channels {
            ch.reset();
        }
        self.stereo = Stereo::default();
        self.prev_decode_only_middle = false;
    }

    /// Decodes the next 10 or 20 ms SILK frame of the Opus frame being read
    /// by `rd`, or conceals it when `lost`, into `out` at 48 kHz: the frames
    /// written per channel. `new_packet` marks the first call for an Opus
    /// frame; `payload_ms` is the Opus frame's length and `internal_rate`
    /// its SILK rate.
    ///
    /// # Errors
    ///
    /// A frame length or rate SILK does not have, or an `out` too short.
    #[allow(clippy::too_many_arguments)]
    pub fn decode(
        &mut self,
        rd: &mut RangeDecoder,
        stream_channels: usize,
        internal_rate: u32,
        payload_ms: u32,
        lost: bool,
        new_packet: bool,
        out: &mut [i16],
    ) -> Result<usize, ()> {
        let internal = stream_channels.clamp(1, 2);
        let api = self.api_channels;
        if new_packet {
            for ch in self.channels.iter_mut().take(internal) {
                ch.n_frames_decoded = 0;
            }
        }
        if internal > self.prev_internal_channels {
            self.channels[1].reset();
        }
        let stereo_to_mono = internal == 1
            && self.prev_internal_channels == 2
            && internal_rate as usize == 1000 * self.channels[0].fs_khz;

        if self.channels[0].n_frames_decoded == 0 {
            let (frames, subfr) = match payload_ms {
                0 | 10 => (1, 2),
                20 => (1, 4),
                40 => (2, 4),
                60 => (3, 4),
                _ => return Err(()),
            };
            let fs_khz = ((internal_rate >> 10) + 1) as usize;
            if !matches!(fs_khz, 8 | 12 | 16) {
                return Err(());
            }
            for ch in self.channels.iter_mut().take(internal) {
                ch.n_frames_per_packet = frames;
                ch.nb_subfr = subfr;
                ch.set_fs(fs_khz, API_RATE);
            }
        }
        let frame_len_out = self.channels[0].frame_length * 48 / self.channels[0].fs_khz.max(1);
        if out.len() < frame_len_out * api || frame_len_out > MAX_OUTPUT {
            return Err(());
        }

        if api == 2
            && internal == 2
            && (self.prev_api_channels == 1 || self.prev_internal_channels == 1)
        {
            self.stereo.pred_prev_q13 = [0; 2];
            self.stereo.s_side = [0; 2];
            self.channels[1].resampler = self.channels[0].resampler.clone();
        }
        self.prev_api_channels = api;
        self.prev_internal_channels = internal;

        let mut ms_pred_q13 = [0i32; 2];
        let mut decode_only_middle = false;
        if !lost && self.channels[0].n_frames_decoded == 0 {
            for ch in self.channels.iter_mut().take(internal) {
                for i in 0..ch.n_frames_per_packet {
                    ch.vad_flags[i] = rd.bit_logp(1);
                }
                ch.lbrr_flag = rd.bit_logp(1);
            }
            for ch in self.channels.iter_mut().take(internal) {
                ch.lbrr_flags = [false; 3];
                if ch.lbrr_flag {
                    if ch.n_frames_per_packet == 1 {
                        ch.lbrr_flags[0] = true;
                    } else {
                        let icdf: &[u8] = if ch.n_frames_per_packet == 2 {
                            &LBRR_FLAGS_2_ICDF
                        } else {
                            &LBRR_FLAGS_3_ICDF
                        };
                        let symbol = rd.icdf(icdf, 8) + 1;
                        for i in 0..ch.n_frames_per_packet {
                            ch.lbrr_flags[i] = (symbol >> i) & 1 != 0;
                        }
                    }
                }
            }
            // The redundant copies are read past.
            let mut pulses = [0i32; MAX_FRAME_LENGTH];
            for i in 0..self.channels[0].n_frames_per_packet {
                for n in 0..internal {
                    if !self.channels[n].lbrr_flags[i] {
                        continue;
                    }
                    if internal == 2 && n == 0 {
                        ms_pred_q13 = stereo::decode_pred(rd);
                        if !self.channels[1].lbrr_flags[i] {
                            decode_only_middle = stereo::decode_mid_only(rd);
                        }
                    }
                    let ch = &mut self.channels[n];
                    let cond = if i > 0 && ch.lbrr_flags[i - 1] {
                        CondCoding::Conditionally
                    } else {
                        CondCoding::Independently
                    };
                    ch.decode_indices(rd, i, true, cond);
                    decode_pulses(
                        rd,
                        &mut pulses,
                        i32::from(ch.indices.signal_type),
                        i32::from(ch.indices.quant_offset_type),
                        ch.frame_length,
                    );
                }
            }
        }

        if internal == 2 {
            if !lost {
                ms_pred_q13 = stereo::decode_pred(rd);
                let at = self.channels[0].n_frames_decoded;
                decode_only_middle =
                    if !self.channels[1].vad_flags.get(at).copied().unwrap_or(false) {
                        stereo::decode_mid_only(rd)
                    } else {
                        false
                    };
            } else {
                ms_pred_q13 = self.stereo.pred_prev_q13;
            }
        }

        // The first frame that codes the side again starts it afresh.
        if internal == 2 && !decode_only_middle && self.prev_decode_only_middle {
            let side = &mut self.channels[1];
            side.out_buf.fill(0);
            side.s_lpc_q14_buf.fill(0);
            side.lag_prev = 100;
            side.last_gain_index = 10;
            side.prev_signal_type = TYPE_NO_VOICE_ACTIVITY;
            side.first_frame_after_reset = true;
        }
        let has_side = if !lost {
            !decode_only_middle
        } else {
            !self.prev_decode_only_middle
        };

        let mut n_dec = 0usize;
        for n in 0..internal {
            if n == 0 || has_side {
                let frame_index = self.channels[0].n_frames_decoded as isize - n as isize;
                let cond = if frame_index <= 0 {
                    CondCoding::Independently
                } else if n > 0 && self.prev_decode_only_middle {
                    CondCoding::IndependentlyNoLtpScaling
                } else {
                    CondCoding::Conditionally
                };
                n_dec = self.channels[n].decode_frame(rd, &mut self.decoded[n][2..], lost, cond);
            } else {
                self.decoded[n][2..2 + n_dec].fill(0);
            }
            self.channels[n].n_frames_decoded += 1;
        }

        let fs_khz = self.channels[0].fs_khz;
        if api == 2 && internal == 2 {
            let [mid, side] = &mut self.decoded;
            stereo::ms_to_lr(&mut self.stereo, mid, side, ms_pred_q13, fs_khz, n_dec);
        } else {
            self.decoded[0][..2].copy_from_slice(&self.stereo.s_mid);
            self.stereo
                .s_mid
                .copy_from_slice(&self.decoded[0][n_dec..n_dec + 2]);
        }

        let n_out = n_dec * 48 / fs_khz;
        for n in 0..api.min(internal) {
            let input = &self.decoded[n][1..1 + n_dec];
            if api == 2 {
                self.channels[n]
                    .resampler
                    .process(&mut self.resampled[..n_out], input);
                for i in 0..n_out {
                    out[n + 2 * i] = self.resampled[i];
                }
            } else {
                self.channels[n].resampler.process(&mut out[..n_out], input);
            }
        }
        if api == 2 && internal == 1 {
            if stereo_to_mono {
                let input = &self.decoded[0][1..1 + n_dec];
                self.channels[1]
                    .resampler
                    .process(&mut self.resampled[..n_out], input);
                for i in 0..n_out {
                    out[1 + 2 * i] = self.resampled[i];
                }
            } else {
                for i in 0..n_out {
                    out[1 + 2 * i] = out[2 * i];
                }
            }
        }

        if lost {
            for ch in self.channels.iter_mut().take(self.prev_internal_channels) {
                ch.last_gain_index = 10;
            }
        } else {
            self.prev_decode_only_middle = decode_only_middle;
        }
        Ok(n_out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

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
    fn garbage_decodes_without_panicking() {
        let mut rng = Lcg(0x511c);
        let mut out = [0i16; 2 * MAX_OUTPUT];
        for api in 1..=2 {
            let mut dec = SilkDecoder::new(api);
            for round in 0..1000 {
                let len = (rng.next() % 200) as usize;
                let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                let stream = 1 + (rng.next() % 2) as usize;
                let rate = [8000, 12000, 16000][(rng.next() % 3) as usize];
                let ms = [10, 20, 40, 60][(rng.next() % 4) as usize];
                let lost = rng.next().is_multiple_of(8);
                if round % 500 == 499 {
                    dec.reset();
                }
                let mut rd = RangeDecoder::new(&bytes);
                let mut done = 0;
                while done < ms as usize * 48 {
                    let n = dec
                        .decode(&mut rd, stream, rate, ms, lost, done == 0, &mut out)
                        .expect("a valid frame size");
                    assert!(n > 0);
                    done += n;
                }
            }
        }
    }

    #[test]
    fn a_bad_frame_size_or_rate_is_an_error() {
        let mut dec = SilkDecoder::new(1);
        let mut out = [0i16; MAX_OUTPUT];
        let mut rd = RangeDecoder::new(&[0; 10]);
        assert!(
            dec.decode(&mut rd, 1, 16000, 30, false, true, &mut out)
                .is_err()
        );
        assert!(
            dec.decode(&mut rd, 1, 44100, 20, false, true, &mut out)
                .is_err()
        );
        assert!(
            dec.decode(&mut rd, 1, 16000, 20, false, true, &mut out[..10])
                .is_err()
        );
    }

    #[test]
    fn a_loss_before_any_frame_conceals_silence() {
        let mut dec = SilkDecoder::new(2);
        let mut out = [1i16; 2 * MAX_OUTPUT];
        let mut rd = RangeDecoder::new(&[]);
        let n = dec
            .decode(&mut rd, 1, 16000, 20, true, true, &mut out)
            .unwrap();
        assert_eq!(n, 960);
        assert!(out[..2 * n].iter().all(|&s| s == 0));
    }
}
