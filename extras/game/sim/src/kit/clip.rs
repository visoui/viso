//! Sampled sounds: the WAV files a package names with `asset("….wav")`,
//! decoded into [`Clip`]s of float samples, gathered into a [`ClipBank`]
//! the synthesizer plays them from, and handed to the audio thread through
//! a [`BankSlot`] without a lock or an allocation there.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

/// The longest clip decoded, in frames: ten minutes at 48 kHz.
pub const MAX_CLIP_FRAMES: usize = 48_000 * 600;

/// A decoded sound: frames of one or two channels at a sample rate.
#[derive(Clone, PartialEq)]
pub struct Clip {
    rate: f32,
    channels: u8,
    /// Interleaved, `channels` a frame, in `[-1, 1]`.
    samples: Arc<[f32]>,
}

impl Clip {
    /// A clip of `samples`, interleaved frames of `channels` (1 or 2) at
    /// `rate` hertz; `None` for another channel count, a rate that is not
    /// positive, or samples that are not whole frames.
    pub fn new(rate: f32, channels: u8, samples: Vec<f32>) -> Option<Clip> {
        let whole =
            matches!(channels, 1 | 2) && samples.len().is_multiple_of(usize::from(channels));
        (whole && rate.is_finite() && rate > 0.0).then(|| Clip {
            rate,
            channels,
            samples: samples.into(),
        })
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }

    /// Seconds it lasts.
    pub fn seconds(&self) -> f32 {
        self.frames() as f32 / self.rate
    }

    /// Frame `i`, left and right: a mono frame on both.
    #[inline]
    pub(crate) fn frame(&self, i: usize) -> (f32, f32) {
        if self.channels == 1 {
            let s = self.samples.get(i).copied().unwrap_or(0.0);
            (s, s)
        } else {
            let at = 2 * i;
            match self.samples.get(at..at + 2) {
                Some(&[l, r]) => (l, r),
                _ => (0.0, 0.0),
            }
        }
    }
}

impl fmt::Debug for Clip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clip")
            .field("rate", &self.rate)
            .field("channels", &self.channels)
            .field("frames", &self.frames())
            .finish()
    }
}

/// Why WAV bytes did not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavError {
    /// Not a RIFF WAVE file, or one cut short.
    NotWav,
    /// No `fmt ` chunk before the `data` one, or none at all.
    NoFormat,
    /// An encoding other than integer PCM of 8, 16, 24 or 32 bits or float
    /// of 32 or 64.
    Encoding { tag: u16, bits: u16 },
    /// No channel, or a rate of 0.
    Shape,
    /// Longer than [`MAX_CLIP_FRAMES`].
    TooLong,
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WavError::NotWav => f.write_str("not a RIFF WAVE file"),
            WavError::NoFormat => f.write_str("a WAVE file without a format before its data"),
            WavError::Encoding { tag, bits } => write!(
                f,
                "a WAVE encoding the game does not play (format {tag}, {bits} bits): \
                 use integer PCM or 32-bit float"
            ),
            WavError::Shape => f.write_str("a WAVE file without channels or rate"),
            WavError::TooLong => f.write_str("a sound longer than ten minutes"),
        }
    }
}

/// The encoding of a WAVE file's samples.
#[derive(Debug, Clone, Copy)]
struct Format {
    float: bool,
    channels: u16,
    rate: u32,
    bits: u16,
}

/// Decodes the WAV file `bytes` into a clip: its first two channels, more
/// dropped, mono kept mono.
///
/// # Errors
///
/// [`WavError`]: not a WAVE file, or one in an encoding it does not read.
pub fn decode_wav(bytes: &[u8]) -> Result<Clip, WavError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWav);
    }
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut format: Option<Format> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32_at(bytes, at + 4) as usize;
        let body = at + 8;
        // A chunk cut short at the end of the file reads to the end.
        let end = body.saturating_add(size).min(bytes.len());
        let chunk = &bytes[body..end];
        match id {
            b"fmt " => {
                if chunk.len() < 16 {
                    return Err(WavError::NoFormat);
                }
                let mut tag = u16_at(chunk, 0);
                let bits = u16_at(chunk, 14);
                // WAVE_FORMAT_EXTENSIBLE: the encoding is the sub-format
                // GUID's first two bytes.
                if tag == 0xfffe && chunk.len() >= 26 {
                    tag = u16_at(chunk, 24);
                }
                let float = match (tag, bits) {
                    (1, 8 | 16 | 24 | 32) => false,
                    (3, 32 | 64) => true,
                    _ => return Err(WavError::Encoding { tag, bits }),
                };
                format = Some(Format {
                    float,
                    channels: u16_at(chunk, 2),
                    rate: u32_at(chunk, 4),
                    bits,
                });
            }
            b"data" => {
                let format = format.ok_or(WavError::NoFormat)?;
                return samples(chunk, format);
            }
            _ => {}
        }
        // Chunks are padded to an even size.
        at = body.saturating_add(size).saturating_add(size & 1);
    }
    Err(if format.is_some() {
        WavError::NotWav
    } else {
        WavError::NoFormat
    })
}

/// The clip the `data` chunk `data` holds in `format`.
fn samples(data: &[u8], format: Format) -> Result<Clip, WavError> {
    if format.channels == 0 || format.rate == 0 {
        return Err(WavError::Shape);
    }
    let width = usize::from(format.bits / 8);
    let stride = width * usize::from(format.channels);
    let frames = data.len() / stride;
    if frames > MAX_CLIP_FRAMES {
        return Err(WavError::TooLong);
    }
    let kept = usize::from(format.channels.min(2));
    let read = |s: &[u8]| -> f32 {
        match (format.float, width) {
            (false, 1) => (f32::from(s[0]) - 128.0) / 128.0,
            (false, 2) => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0,
            (false, 3) => {
                let v = i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8;
                v as f32 / 8_388_608.0
            }
            (false, _) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            (true, 4) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            (true, _) => {
                f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32
            }
        }
    };
    let mut out = Vec::with_capacity(frames * kept);
    for frame in data.chunks_exact(stride) {
        for c in 0..kept {
            let v = read(&frame[c * width..(c + 1) * width]);
            out.push(if v.is_finite() {
                v.clamp(-1.0, 1.0)
            } else {
                0.0
            });
        }
    }
    Clip::new(format.rate as f32, kept as u8, out).ok_or(WavError::Shape)
}

/// The clips a game plays, by the resource id of the file each came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipBank {
    /// Sorted by id.
    clips: Vec<(u64, Clip)>,
}

impl ClipBank {
    /// The bank of `clips`, a later one of an id in place of an earlier.
    pub fn new(clips: impl IntoIterator<Item = (u64, Clip)>) -> ClipBank {
        let mut bank = ClipBank::default();
        for (id, clip) in clips {
            bank.insert(id, clip);
        }
        bank
    }

    /// Puts `clip` under `id`, in place of the one there.
    pub fn insert(&mut self, id: u64, clip: Clip) {
        match self.clips.binary_search_by_key(&id, |(k, _)| *k) {
            Ok(at) => self.clips[at].1 = clip,
            Err(at) => self.clips.insert(at, (id, clip)),
        }
    }

    /// The index of the clip of resource `id`.
    pub fn find(&self, id: u64) -> Option<u32> {
        self.clips
            .binary_search_by_key(&id, |(k, _)| *k)
            .ok()
            .map(|at| at as u32)
    }

    /// The clip of resource `id`.
    pub fn get(&self, id: u64) -> Option<&Clip> {
        self.find(id).map(|at| &self.clips[at as usize].1)
    }

    pub(crate) fn at(&self, index: u32) -> Option<&Clip> {
        self.clips.get(index as usize).map(|(_, c)| c)
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }
}

/// Where a bank waits for the audio thread: the game publishes one, the
/// audio thread takes it before its next block. The game keeps its own
/// reference to every bank it published until the audio thread let go of
/// it, so the audio thread never frees one.
#[derive(Default)]
pub struct BankSlot {
    next: AtomicPtr<ClipBank>,
}

impl BankSlot {
    /// Hands `bank` on, in place of one published and not taken yet.
    pub fn publish(&self, bank: &Arc<ClipBank>) {
        let raw = Arc::into_raw(Arc::clone(bank)).cast_mut();
        let stale = self.next.swap(raw, Ordering::AcqRel);
        if !stale.is_null() {
            // SAFETY: a non-null pointer in the slot came from
            // `Arc::into_raw` above, and the swap took it out, so this
            // reference is ours to release.
            drop(unsafe { Arc::from_raw(stale) });
        }
    }

    /// The bank published since the last take.
    pub fn take(&self) -> Option<Arc<ClipBank>> {
        let raw = self.next.swap(ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: as in `publish`: the pointer came from `Arc::into_raw` and
        // the swap took it out.
        (!raw.is_null()).then(|| unsafe { Arc::from_raw(raw) })
    }
}

impl Drop for BankSlot {
    fn drop(&mut self) {
        drop(self.take());
    }
}

impl fmt::Debug for BankSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankSlot")
            .field("pending", &!self.next.load(Ordering::Relaxed).is_null())
            .finish()
    }
}

/// A WAV file of `samples`, 16-bit PCM of `channels` at `rate`: for tests
/// and tools.
pub fn encode_wav16(rate: u32, channels: u16, samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn a_pcm_file_decodes_to_its_samples() {
        let samples = [0.0, 0.5, -0.5, 1.0, -1.0, 0.25];
        let clip = decode_wav(&encode_wav16(22050, 2, &samples)).expect("a clip");
        assert_eq!(
            (clip.rate(), clip.channels(), clip.frames()),
            (22050.0, 2, 3)
        );
        let (l, r) = clip.frame(1);
        assert!((l + 0.5).abs() < 1e-4 && (r - 1.0).abs() < 1e-4, "{l} {r}");
        let mono = decode_wav(&encode_wav16(8000, 1, &[0.5; 4])).unwrap();
        assert_eq!(mono.frame(3), mono.frame(0));
        assert!((mono.frame(0).0 - 0.5).abs() < 1e-4);
    }

    #[test]
    fn other_encodings_and_chunks_are_read_or_refused() {
        // 32-bit float, a `LIST` chunk of odd size before the data, three
        // channels of which two are kept.
        let mut bytes = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&48000u32.to_le_bytes());
        bytes.extend_from_slice(&(48000u32 * 12).to_le_bytes());
        bytes.extend_from_slice(&12u16.to_le_bytes());
        bytes.extend_from_slice(&32u16.to_le_bytes());
        bytes.extend_from_slice(b"LIST\x03\0\0\0abc\0");
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&24u32.to_le_bytes());
        for v in [0.1f32, 0.2, 0.3, -0.1, -0.2, -0.3] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let clip = decode_wav(&bytes).expect("a float clip");
        assert_eq!((clip.channels(), clip.frames()), (2, 2));
        assert_eq!(clip.frame(1), (-0.1, -0.2));
        // A-law, cut short, not a WAVE.
        let mut alaw = encode_wav16(8000, 1, &[0.0; 2]);
        alaw[20] = 6;
        assert!(matches!(
            decode_wav(&alaw),
            Err(WavError::Encoding { tag: 6, .. })
        ));
        assert_eq!(decode_wav(b"RIFF\0\0\0\0WAVE"), Err(WavError::NoFormat));
        assert_eq!(decode_wav(b"RIFF\0\0\0\0WEBP"), Err(WavError::NotWav));
        // Truncated anywhere, it decodes or refuses, and never panics.
        let good = encode_wav16(8000, 2, &[0.3; 40]);
        for cut in 0..good.len() {
            let _ = decode_wav(&good[..cut]);
        }
    }

    #[test]
    fn a_bank_finds_by_id_and_a_slot_hands_the_latest_on() {
        let clip = |v| Clip::new(8000.0, 1, vec![v; 8]).unwrap();
        let bank = Arc::new(ClipBank::new([
            (9, clip(0.1)),
            (3, clip(0.2)),
            (9, clip(0.3)),
        ]));
        assert_eq!(bank.len(), 2);
        assert_eq!(bank.get(9).unwrap().frame(0).0, 0.3);
        assert!(bank.find(4).is_none());
        let slot = BankSlot::default();
        assert!(slot.take().is_none());
        slot.publish(&bank);
        let newer = Arc::new(ClipBank::default());
        slot.publish(&newer);
        assert_eq!(Arc::strong_count(&bank), 1, "the stale one let go");
        let taken = slot.take().expect("the latest");
        assert!(Arc::ptr_eq(&taken, &newer));
        assert!(slot.take().is_none());
    }
}
