//! What a capture stream hears, reaching a game's audio systems as
//! `block.input`. The process has one input: the app writes each block its
//! capture stream's callback hands it into the [`AudioInput`] that
//! [`audio_input`] returns, and the [`AudioHost`](super::AudioHost) that
//! [attached](super::AudioHost::attach_input) it reads a block's worth
//! before each block, through a bounded lock-free queue of stereo frames.
//! The writer turns the capture's channels into two (a mono microphone fills
//! both) and its rate into the host's, linearly. The host lets at most two
//! blocks and the largest write wait, dropping older frames so the input
//! lags no further behind, and reads silence where too little has arrived.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::AudioBlock;
use super::queue::{RealtimeReceiver, RealtimeSender, realtime_queue};

/// The frames the input holds at most: about 170 ms at 48 kHz.
const CAPACITY: usize = 8192;

/// A stereo frame.
type Frame = [f32; 2];

/// The process's input: the ends of its queue while no one holds them, the
/// reading host's rate and the largest write.
struct Hub {
    writer: Mutex<Option<RealtimeSender<Frame>>>,
    reader: Mutex<Option<RealtimeReceiver<Frame>>>,
    /// The reading host's frames a second, as `f64` bits; 0 while none
    /// reads.
    rate: AtomicU64,
    /// The most frames one write queued.
    chunk: AtomicUsize,
}

fn hub() -> &'static Hub {
    static HUB: OnceLock<Hub> = OnceLock::new();
    HUB.get_or_init(|| {
        let (writer, reader) = realtime_queue(CAPACITY);
        Hub {
            writer: Mutex::new(Some(writer)),
            reader: Mutex::new(Some(reader)),
            rate: AtomicU64::new(0),
            chunk: AtomicUsize::new(0),
        }
    })
}

/// The writing end of the process's audio input, which a game's audio
/// systems read as `block.input`; dropping it lets [`audio_input`] hand it
/// out again.
///
/// ```ignore
/// let mut input = viso_game::audio_input().expect("no other writer");
/// let stream = viso_audio::capture(&viso_audio::Config::default(), move |c| {
///     input.write(c.samples, usize::from(c.channels), f64::from(c.sample_rate));
/// })?;
/// ```
pub struct AudioInput {
    sender: Option<RealtimeSender<Frame>>,
    hub: &'static Hub,
    resampler: Resampler,
}

/// The writing end of the process's audio input; `None` while another
/// [`AudioInput`] holds it.
pub fn audio_input() -> Option<AudioInput> {
    let hub = hub();
    let sender = hub
        .writer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    Some(AudioInput {
        sender: Some(sender),
        hub,
        resampler: Resampler::default(),
    })
}

impl AudioInput {
    /// Queues `samples`, interleaved with `channels` to a frame, captured
    /// at `sample_rate` frames a second: the first two channels, or the one
    /// twice, at the reading host's rate. Frames the input has no room for
    /// are dropped. It neither allocates, locks nor blocks, so it runs in
    /// a capture callback.
    pub fn write(&mut self, samples: &[f32], channels: usize, sample_rate: f64) {
        let Some(sender) = &self.sender else {
            return;
        };
        let rate = f64::from_bits(self.hub.rate.load(Ordering::Relaxed));
        let queued = self
            .resampler
            .run(samples, channels, sample_rate, rate, |frame| {
                sender.push(frame);
            });
        self.hub.chunk.fetch_max(queued, Ordering::Relaxed);
    }

    /// The frames dropped for want of room, every writer's.
    pub fn dropped(&self) -> u64 {
        self.sender.as_ref().map_or(0, RealtimeSender::dropped)
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        let mut writer = self
            .hub
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *writer = self.sender.take();
    }
}

impl core::fmt::Debug for AudioInput {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("AudioInput")
    }
}

/// Turns a capture's frames into stereo frames at another rate, linearly,
/// across the writes.
#[derive(Debug, Default)]
struct Resampler {
    /// Where the next frame falls, in the next write's frames: -1 is the
    /// last frame of the write before.
    at: f64,
    last: Frame,
}

impl Resampler {
    /// Passes `samples`, `channels` to a frame at `from` frames a second,
    /// to `push` at `to` (`from` when either is not positive); the frames
    /// pushed.
    fn run(
        &mut self,
        samples: &[f32],
        channels: usize,
        from: f64,
        to: f64,
        mut push: impl FnMut(Frame),
    ) -> usize {
        let channels = channels.max(1);
        let n = samples.len() / channels;
        if n == 0 {
            return 0;
        }
        let last = self.last;
        let frame = |i: isize| -> Frame {
            let Ok(i) = usize::try_from(i) else {
                return last;
            };
            let s = &samples[i * channels..];
            [s[0], s[usize::from(channels > 1)]]
        };
        let step = if from > 0.0 && to > 0.0 {
            from / to
        } else {
            1.0
        };
        let end = (n - 1) as f64;
        let mut at = self.at;
        let mut pushed = 0;
        while at < end {
            let below = at.floor();
            let t = (at - below) as f32;
            let i = below as isize;
            let (a, b) = (frame(i), frame(i + 1));
            push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            pushed += 1;
            at += step;
        }
        self.last = frame(n as isize - 1);
        self.at = at - n as f64;
        pushed
    }
}

/// The reading end of the process's audio input, held by one host; dropping
/// it gives it back.
pub(super) struct InputReader {
    reader: Option<RealtimeReceiver<Frame>>,
    hub: &'static Hub,
}

/// The reading end of the process's audio input for a host running at
/// `sample_rate`; `None` while another host reads it.
pub(super) fn attach(sample_rate: f64) -> Option<InputReader> {
    let hub = hub();
    let reader = hub
        .reader
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    hub.rate.store(sample_rate.to_bits(), Ordering::Relaxed);
    Some(InputReader {
        reader: Some(reader),
        hub,
    })
}

impl InputReader {
    /// Fills `block`'s input with the oldest frames waiting, after dropping
    /// those beyond two blocks and the largest write; silence where too few
    /// have arrived.
    pub(super) fn fill(&self, block: &AudioBlock) {
        let Some(reader) = &self.reader else {
            return;
        };
        let frames = block.frames();
        let waiting = frames
            .saturating_mul(2)
            .saturating_add(self.hub.chunk.load(Ordering::Relaxed));
        for _ in waiting..reader.len() {
            reader.pop();
        }
        let channels = block.channels();
        for f in 0..frames {
            let frame = reader.pop().unwrap_or_default();
            for c in 0..channels {
                block.set_input(c, f, frame[c.min(1)]);
            }
        }
    }
}

impl Drop for InputReader {
    fn drop(&mut self) {
        self.hub.rate.store(0, Ordering::Relaxed);
        let mut reader = self
            .hub
            .reader
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *reader = self.reader.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn resampled(
        r: &mut Resampler,
        samples: &[f32],
        channels: usize,
        from: f64,
        to: f64,
    ) -> Vec<Frame> {
        let mut out = Vec::new();
        let n = r.run(samples, channels, from, to, |f| out.push(f));
        assert_eq!(n, out.len());
        out
    }

    #[test]
    fn a_mono_capture_fills_both_channels_and_runs_on_across_writes() {
        let mut r = Resampler::default();
        let first = resampled(&mut r, &[1.0, 2.0, 3.0], 1, 48_000.0, 48_000.0);
        assert_eq!(first, [[1.0, 1.0], [2.0, 2.0]]);
        let second = resampled(&mut r, &[4.0, 5.0], 1, 48_000.0, 48_000.0);
        assert_eq!(
            second,
            [[3.0, 3.0], [4.0, 4.0]],
            "the last frame waits for the next write"
        );
    }

    #[test]
    fn a_wider_capture_keeps_its_first_two_channels() {
        let mut r = Resampler::default();
        let out = resampled(&mut r, &[1.0, -1.0, 9.0, 2.0, -2.0, 9.0], 3, 0.0, 0.0);
        assert_eq!(out, [[1.0, -1.0]]);
    }

    #[test]
    fn a_slower_capture_is_spread_over_more_frames() {
        let mut r = Resampler::default();
        let ramp: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let mut out = resampled(&mut r, &ramp[..50], 1, 24_000.0, 48_000.0);
        out.extend(resampled(&mut r, &ramp[50..], 1, 24_000.0, 48_000.0));
        assert_eq!(out.len(), 198, "two frames for each, the last one waiting");
        for (k, frame) in out.iter().enumerate() {
            assert!((frame[0] - k as f32 * 0.5).abs() < 1e-4, "{k}: {frame:?}");
        }
    }

    #[test]
    fn a_faster_capture_is_thinned() {
        let mut r = Resampler::default();
        let ramp: Vec<f32> = (0..96).map(|i| i as f32).collect();
        let out = resampled(&mut r, &ramp, 1, 96_000.0, 48_000.0);
        assert_eq!(out.len(), 48);
        assert!(out.iter().enumerate().all(|(k, f)| f[0] == 2.0 * k as f32));
    }
}
