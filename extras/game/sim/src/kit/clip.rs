//! Sampled sounds: the WAV, MP3, FLAC and Ogg Vorbis files a package names
//! with `asset("….wav")`, decoded into [`Clip`]s of float samples, gathered
//! into a [`ClipBank`] the synthesizer plays them from, and handed to the
//! audio thread through a [`BankSlot`] without a lock or an allocation
//! there.
//!
//! A WAV of IMA ADPCM (4 bits a sample, a quarter of 16-bit PCM) is kept
//! as it is and decoded as it plays: each voice reads it forward through a
//! [`Cursor`], a few integer steps a frame, so a long track streams from
//! its compressed bytes instead of being decoded into memory whole. An MP3,
//! FLAC or Vorbis file longer than [`STREAMED_AFTER`] seconds is kept the
//! same way: each voice playing it takes one of the decoders made for it
//! when it loaded and decodes it a block at a time, seeking when it loops
//! or resumes; shorter ones are decoded whole.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use super::codec::{self, CodecError, Limits, Stream, StreamDecoder};
use super::music::Score;

/// The longest clip decoded, in frames: ten minutes at 48 kHz.
pub const MAX_CLIP_FRAMES: usize = 48_000 * 600;
/// The longest clip kept compressed, in frames: an hour at 48 kHz.
pub const MAX_STREAMED_FRAMES: usize = 48_000 * 3600;
/// The seconds past which an MP3, FLAC or Vorbis file is kept compressed
/// and decoded as it plays.
pub const STREAMED_AFTER: f32 = 20.0;
/// The voices that can play one compressed clip at once.
pub const STREAM_DECODERS: usize = 2;

/// A sound: frames of one or two channels at a sample rate.
#[derive(Clone, PartialEq)]
pub struct Clip {
    rate: f32,
    channels: u8,
    frames: usize,
    samples: Samples,
}

/// A clip's frames: decoded, or compressed and decoded as they play.
#[derive(Clone, PartialEq)]
enum Samples {
    /// Interleaved, `channels` a frame, in `[-1, 1]`.
    Pcm(Arc<[f32]>),
    Ima(Arc<Ima>),
    Coded(Arc<Coded>),
}

/// A compressed file decoded as it plays: its bytes, what was read of them
/// once, the decoders its voices take, one a voice, and its first and last
/// frames, for a loop coming round.
struct Coded {
    bytes: Box<[u8]>,
    stream: Stream,
    decoders: Box<[Decoder]>,
    head: [(f32, f32); 3],
    last: (f32, f32),
}

impl PartialEq for Coded {
    fn eq(&self, other: &Coded) -> bool {
        self.bytes == other.bytes
    }
}

/// A decoder a voice takes: its flag set while one holds it.
struct Decoder {
    taken: AtomicBool,
    reader: UnsafeCell<Reader>,
}

// SAFETY: `reader` is reached only through `Coded::reader`, by the one
// cursor whose compare-exchange set `taken`, until `Coded::release` clears
// it; the flag's acquire and release order each holder's accesses after the
// last one's. Everything else in a `Decoder` is immutable or atomic.
unsafe impl Sync for Decoder {}

/// A decoder and the block it gave last, its first two channels.
struct Reader {
    decoder: StreamDecoder,
    block: Box<[(f32, f32)]>,
    len: usize,
    /// Where in the block the next frame is.
    read: usize,
    ended: bool,
}

/// No decoder taken.
const NO_DECODER: u8 = u8::MAX;

/// IMA ADPCM blocks: each starts, for every channel of the file, with its
/// first sample and step index, then holds 4-bit codes in groups of eight
/// a channel, the channels taking turns.
#[derive(PartialEq)]
struct Ima {
    data: Box<[u8]>,
    /// The file's channels, of which the first two are kept.
    file_channels: usize,
    block: usize,
    per_block: usize,
    /// The last frame, before the first when a loop comes round.
    last: (f32, f32),
}

/// The IMA ADPCM step sizes.
const IMA_STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
/// How a code moves the step index.
const IMA_INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

/// One channel's IMA ADPCM state after `code`: its sample and step index.
fn ima_step(pred: &mut i32, index: &mut i32, code: u8) {
    let step = IMA_STEPS[*index as usize];
    let mut diff = step >> 3;
    if code & 1 != 0 {
        diff += step >> 2;
    }
    if code & 2 != 0 {
        diff += step >> 1;
    }
    if code & 4 != 0 {
        diff += step;
    }
    if code & 8 != 0 {
        diff = -diff;
    }
    *pred = (*pred + diff).clamp(-32768, 32767);
    *index = (*index + IMA_INDEX[usize::from(code & 7)]).clamp(0, 88);
}

/// Where a voice reads a clip: the frames about `at` (the one before it,
/// it and the two after, held at the clip's ends), and, for a compressed
/// clip, the decoder's state for the frame after those.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cursor {
    at: usize,
    window: [(f32, f32); 4],
    /// The frame the decoder gives next, where it is in its block, the
    /// block's first byte, and each kept channel's sample and step index.
    next: usize,
    k: usize,
    base: usize,
    pred: [i32; 2],
    index: [i32; 2],
    /// The decoder of a compressed clip it holds, or [`NO_DECODER`]; a copy
    /// of a cursor holding one must not be read through while it is.
    decoder: u8,
}

impl Cursor {
    /// At no frame yet.
    pub(crate) const START: Cursor = Cursor {
        at: usize::MAX,
        window: [(0.0, 0.0); 4],
        next: 0,
        k: 0,
        base: 0,
        pred: [0; 2],
        index: [0; 2],
        decoder: NO_DECODER,
    };

    /// At no frame yet, keeping the decoder it holds.
    pub(crate) fn rewind(&mut self) {
        *self = Cursor {
            decoder: self.decoder,
            ..Cursor::START
        };
    }
}

impl Coded {
    /// The clip of `bytes`, a compressed file `stream` read, with
    /// [`STREAM_DECODERS`] decoders.
    fn new(bytes: &[u8], stream: Stream) -> Result<Coded, CodecError> {
        let block = stream.max_block().max(1);
        let decoders = (0..STREAM_DECODERS)
            .map(|_| Decoder {
                taken: AtomicBool::new(false),
                reader: UnsafeCell::new(Reader {
                    decoder: StreamDecoder::new(&stream),
                    block: alloc::vec![(0.0, 0.0); block].into_boxed_slice(),
                    len: 0,
                    read: 0,
                    ended: false,
                }),
            })
            .collect();
        let mut coded = Coded {
            bytes: bytes.into(),
            stream,
            decoders,
            head: [(0.0, 0.0); 3],
            last: (0.0, 0.0),
        };
        // The ends, read once through the first decoder, which is then let
        // go of at the start.
        let frames = coded.stream.frames();
        let mut cursor = Cursor::START;
        if let Some(reader) = coded.reader(&mut cursor) {
            reader.seek(&coded.stream, &coded.bytes, 0);
            let first = reader
                .pull(&coded.stream, &coded.bytes)
                .unwrap_or((0.0, 0.0));
            let second = reader.pull(&coded.stream, &coded.bytes).unwrap_or(first);
            let third = reader.pull(&coded.stream, &coded.bytes).unwrap_or(second);
            let head = [first, second, third];
            reader.seek(&coded.stream, &coded.bytes, frames.saturating_sub(1));
            let last = reader.pull(&coded.stream, &coded.bytes).unwrap_or(first);
            reader.seek(&coded.stream, &coded.bytes, 0);
            coded.head = head;
            coded.last = last;
        }
        coded.release(&mut cursor);
        Ok(coded)
    }

    /// The reader `cursor` holds, taking a free one when it holds none;
    /// `None` when every one is taken.
    #[allow(clippy::mut_from_ref)]
    fn reader(&self, cursor: &mut Cursor) -> Option<&mut Reader> {
        if cursor.decoder == NO_DECODER {
            let free = self.decoders.iter().position(|d| {
                d.taken
                    .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            })?;
            cursor.decoder = free as u8;
        }
        let decoder = self.decoders.get(usize::from(cursor.decoder))?;
        // SAFETY: `cursor` set `taken` (above, or when it took the decoder
        // before), and only the cursor holding a decoder reaches its reader,
        // so no other reference to it exists until `release`.
        Some(unsafe { &mut *decoder.reader.get() })
    }

    /// Lets go of the decoder `cursor` holds.
    fn release(&self, cursor: &mut Cursor) {
        if let Some(decoder) = self.decoders.get(usize::from(cursor.decoder)) {
            decoder.taken.store(false, Ordering::Release);
        }
        cursor.decoder = NO_DECODER;
    }

    /// The frames `i - 1` to `i + 2`, read forward through `cursor` as an
    /// IMA ADPCM clip's are; silence when no decoder is free.
    fn window(
        &self,
        cursor: &mut Cursor,
        i: usize,
        frames: usize,
        looped: bool,
    ) -> [(f32, f32); 4] {
        // Past this many frames ahead, a seek is cheaper than decoding on.
        const JUMP: usize = 1 << 15;
        let at = cursor.at;
        let (stream, bytes) = (&self.stream, &self.bytes[..]);
        let Some(reader) = self.reader(cursor) else {
            return [(0.0, 0.0); 4];
        };
        if at != i {
            if at == usize::MAX || i < at || i - at > JUMP {
                reader.seek(stream, bytes, i.saturating_sub(1) as u64);
                let a = reader.pull(stream, bytes).unwrap_or((0.0, 0.0));
                let a0 = if i == 0 {
                    a
                } else {
                    reader.pull(stream, bytes).unwrap_or(a)
                };
                let b = reader.pull(stream, bytes).unwrap_or(a0);
                let c = reader.pull(stream, bytes).unwrap_or(b);
                cursor.window = [a, a0, b, c];
                cursor.at = i;
            }
            while cursor.at < i {
                cursor.at += 1;
                let w = cursor.window;
                let next = reader.pull(stream, bytes).unwrap_or(w[3]);
                cursor.window = [w[1], w[2], w[3], next];
            }
        }
        let mut w = cursor.window;
        if looped {
            if i == 0 {
                w[0] = self.last;
            }
            for d in 1..=2 {
                if i + d >= frames {
                    w[d + 1] = self.head[((i + d) % frames.max(1)).min(2)];
                }
            }
        }
        w
    }
}

impl Reader {
    /// Makes the next frame pulled frame `frame`.
    fn seek(&mut self, stream: &Stream, bytes: &[u8], frame: u64) {
        self.len = 0;
        self.read = 0;
        self.ended = self.decoder.seek(stream, bytes, frame).is_err();
    }

    /// The next frame, left and right; `None` past the end or where the file
    /// stops decoding.
    fn pull(&mut self, stream: &Stream, bytes: &[u8]) -> Option<(f32, f32)> {
        if self.read == self.len {
            if self.ended {
                return None;
            }
            let channels = usize::from(stream.channels().max(1));
            match self.decoder.next(stream, bytes) {
                Ok(Some(block)) => {
                    let mut len = 0;
                    for (out, frame) in self.block.iter_mut().zip(block.chunks_exact(channels)) {
                        *out = if channels == 1 {
                            (frame[0], frame[0])
                        } else {
                            (frame[0], frame[1])
                        };
                        len += 1;
                    }
                    self.len = len;
                    self.read = 0;
                    if len == 0 {
                        return None;
                    }
                }
                Ok(None) | Err(_) => {
                    self.ended = true;
                    return None;
                }
            }
        }
        let frame = self.block[self.read];
        self.read += 1;
        Some(frame)
    }
}

impl Ima {
    /// Frame `i`, its block decoded up to it.
    fn at(&self, i: usize) -> (f32, f32) {
        let block = i / self.per_block;
        let mut c = Cursor {
            next: block * self.per_block,
            base: block * self.block,
            ..Cursor::START
        };
        let mut f = self.decode(&mut c);
        while c.next <= i {
            f = self.decode(&mut c);
        }
        f
    }

    /// The frame `c.next`, left and right, the decoder stepping past it.
    fn decode(&self, c: &mut Cursor) -> (f32, f32) {
        let (k, base) = (c.k, c.base);
        let ch = self.file_channels;
        let kept = ch.min(2);
        let mut out = [0.0f32; 2];
        for (n, o) in out.iter_mut().enumerate().take(kept) {
            if k == 0 {
                let h = base + 4 * n;
                if let Some(head) = self.data.get(h..h + 3) {
                    c.pred[n] = i32::from(i16::from_le_bytes([head[0], head[1]]));
                    c.index[n] = i32::from(head[2]).min(88);
                }
            } else {
                let j = k - 1;
                let byte = base + 4 * ch + (j / 8) * 4 * ch + n * 4 + (j % 8) / 2;
                if let Some(&b) = self.data.get(byte) {
                    let code = (b >> (4 * (j % 2))) & 0xf;
                    ima_step(&mut c.pred[n], &mut c.index[n], code);
                }
            }
            *o = c.pred[n] as f32 / 32768.0;
        }
        c.next += 1;
        c.k += 1;
        if c.k == self.per_block {
            c.k = 0;
            c.base += self.block;
        }
        if kept == 1 {
            (out[0], out[0])
        } else {
            (out[0], out[1])
        }
    }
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
            frames: samples.len() / usize::from(channels.max(1)),
            samples: Samples::Pcm(samples.into()),
        })
    }

    /// Whether it is kept compressed and decoded as it plays.
    pub fn is_streamed(&self) -> bool {
        matches!(self.samples, Samples::Ima(_) | Samples::Coded(_))
    }

    /// The bytes it holds its frames in.
    pub fn bytes(&self) -> usize {
        match &self.samples {
            Samples::Pcm(s) => s.len() * 4,
            Samples::Ima(ima) => ima.data.len(),
            Samples::Coded(coded) => coded.bytes.len(),
        }
    }

    /// Lets go of the decoder `cursor` holds of a compressed clip, for
    /// another voice to take.
    pub(crate) fn release(&self, cursor: &mut Cursor) {
        if let Samples::Coded(coded) = &self.samples {
            coded.release(cursor);
        }
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Seconds it lasts.
    pub fn seconds(&self) -> f32 {
        self.frames() as f32 / self.rate
    }

    /// Frame `i`, left and right: a mono frame on both. A compressed clip
    /// decodes its block up to it; a voice reads through
    /// [`window`](Self::window).
    #[cfg(test)]
    pub(crate) fn frame(&self, i: usize) -> (f32, f32) {
        match &self.samples {
            Samples::Pcm(samples) => pcm_frame(samples, self.channels, i),
            Samples::Ima(ima) => {
                if i >= self.frames {
                    return (0.0, 0.0);
                }
                ima.at(i)
            }
            Samples::Coded(coded) => {
                if i >= self.frames {
                    return (0.0, 0.0);
                }
                let mut cursor = Cursor::START;
                let frame = coded.window(&mut cursor, i, self.frames, false)[1];
                coded.release(&mut cursor);
                frame
            }
        }
    }

    /// The frames `i - 1` to `i + 2`, past the ends coming round when
    /// `looped`, else held at the first and last, read forward through
    /// `cursor`: a compressed clip decodes on from where the cursor was,
    /// from its start when `i` is behind it.
    #[inline]
    pub(crate) fn window(&self, cursor: &mut Cursor, i: usize, looped: bool) -> [(f32, f32); 4] {
        let frames = self.frames;
        let ima = match &self.samples {
            Samples::Pcm(samples) => {
                let index = |d: isize| {
                    let j = i as isize + d;
                    if looped {
                        j.rem_euclid(frames as isize) as usize
                    } else {
                        j.clamp(0, frames as isize - 1) as usize
                    }
                };
                return [-1, 0, 1, 2].map(|d| pcm_frame(samples, self.channels, index(d)));
            }
            Samples::Ima(ima) => ima,
            Samples::Coded(coded) => return coded.window(cursor, i, frames, looped),
        };
        if cursor.at != i {
            if cursor.at == usize::MAX || i < cursor.at {
                *cursor = Cursor {
                    at: 0,
                    ..Cursor::START
                };
                let a = ima.decode(cursor);
                let b = if frames > 1 { ima.decode(cursor) } else { a };
                let c = if frames > 2 { ima.decode(cursor) } else { b };
                cursor.window = [a, a, b, c];
            }
            while cursor.at < i {
                cursor.at += 1;
                let w = cursor.window;
                let next = if cursor.next < frames {
                    ima.decode(cursor)
                } else {
                    w[3]
                };
                cursor.window = [w[1], w[2], w[3], next];
            }
        }
        // Read forward, the window holds at both ends; a loop comes round
        // to the last frame before the first and the first after the last.
        let mut w = cursor.window;
        if looped {
            if i == 0 {
                w[0] = ima.last;
            }
            for d in 1..=2 {
                if i + d >= frames {
                    w[d + 1] = ima.at((i + d) % frames);
                }
            }
        }
        w
    }
}

/// Frame `i` of interleaved `samples` of `channels`.
#[inline]
fn pcm_frame(samples: &[f32], channels: u8, i: usize) -> (f32, f32) {
    if channels == 1 {
        let s = samples.get(i).copied().unwrap_or(0.0);
        (s, s)
    } else {
        let at = 2 * i;
        match samples.get(at..at + 2) {
            Some(&[l, r]) => (l, r),
            _ => (0.0, 0.0),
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
    /// An encoding other than integer PCM of 8, 16, 24 or 32 bits, float
    /// of 32 or 64, or 4-bit IMA ADPCM.
    Encoding { tag: u16, bits: u16 },
    /// No channel, or a rate of 0.
    Shape,
    /// Longer than [`MAX_CLIP_FRAMES`], or [`MAX_STREAMED_FRAMES`] kept
    /// compressed.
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
                 use integer PCM, 32-bit float or IMA ADPCM"
            ),
            WavError::Shape => f.write_str("a WAVE file without channels or rate"),
            WavError::TooLong => {
                f.write_str("a sound longer than ten minutes, or an hour as IMA ADPCM")
            }
        }
    }
}

/// Why a sound file did not decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundError {
    /// A WAV file that did not decode.
    Wav(WavError),
    /// An Ogg Opus stream: the game plays Ogg Vorbis.
    Opus,
    /// An MP3, FLAC or Vorbis file that did not decode, and why.
    Codec(CodecError),
    /// No channel, or a rate of 0.
    Shape,
    /// Longer than [`MAX_CLIP_FRAMES`], or [`MAX_STREAMED_FRAMES`] kept
    /// compressed.
    TooLong,
}

impl fmt::Display for SoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SoundError::Wav(e) => e.fmt(f),
            SoundError::Opus => {
                f.write_str("an Ogg Opus sound: the game plays WAV, MP3, FLAC and Ogg Vorbis")
            }
            SoundError::Codec(e) => write!(f, "a sound that does not decode: {e}"),
            SoundError::Shape => f.write_str("a sound without channels or rate"),
            SoundError::TooLong => {
                f.write_str("a sound longer than an hour, or ten minutes decoded whole")
            }
        }
    }
}

impl From<WavError> for SoundError {
    fn from(e: WavError) -> SoundError {
        SoundError::Wav(e)
    }
}

/// Decodes the sound file `bytes` — WAV, MP3, FLAC or Ogg Vorbis, told by
/// its bytes — into a clip of its first two channels, more dropped, mono
/// kept mono. A compressed file longer than [`STREAMED_AFTER`] seconds is
/// kept compressed and decoded as it plays.
///
/// # Errors
///
/// [`SoundError`]: none of those formats, an Opus stream, a file that does
/// not decode, or one too long.
pub fn decode_sound(bytes: &[u8]) -> Result<Clip, SoundError> {
    decode_sound_after(bytes, STREAMED_AFTER)
}

/// [`decode_sound`], but a compressed file of any length is kept compressed
/// and decoded as it plays: a music stem, say, heard once and long.
///
/// # Errors
///
/// As [`decode_sound`].
pub fn stream_sound(bytes: &[u8]) -> Result<Clip, SoundError> {
    decode_sound_after(bytes, 0.0)
}

/// [`decode_sound`], keeping a compressed file longer than `streamed_after`
/// seconds compressed.
pub(crate) fn decode_sound_after(bytes: &[u8], streamed_after: f32) -> Result<Clip, SoundError> {
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        return Ok(decode_wav(bytes)?);
    }
    // The first Ogg page holds the stream's identification header alone.
    if bytes.starts_with(b"OggS")
        && bytes[..bytes.len().min(64)]
            .windows(8)
            .any(|w| w == b"OpusHead")
    {
        return Err(SoundError::Opus);
    }
    let limits = Limits {
        max_frames: MAX_STREAMED_FRAMES,
        max_channels: 8,
    };
    let stream = Stream::open(bytes, limits).map_err(|e| match e {
        CodecError::TooLarge(_) => SoundError::TooLong,
        e => SoundError::Codec(e),
    })?;
    let (rate, channels) = (stream.rate(), usize::from(stream.channels()));
    if rate == 0 || channels == 0 {
        return Err(SoundError::Shape);
    }
    let keep = channels.min(2);
    let frames = usize::try_from(stream.frames()).unwrap_or(usize::MAX);
    if frames as f32 > streamed_after * rate as f32 {
        let coded = Coded::new(bytes, stream).map_err(SoundError::Codec)?;
        return Ok(Clip {
            rate: rate as f32,
            channels: keep as u8,
            frames,
            samples: Samples::Coded(Arc::new(coded)),
        });
    }
    if frames > MAX_CLIP_FRAMES {
        return Err(SoundError::TooLong);
    }
    let decoded = codec::decode(bytes, limits).map_err(SoundError::Codec)?;
    let samples = if channels == keep {
        decoded.samples
    } else {
        decoded
            .samples
            .chunks_exact(channels)
            .flat_map(|frame| frame[..keep].iter().copied())
            .collect()
    };
    let samples = samples
        .into_iter()
        .map(|s| {
            if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        })
        .collect();
    Clip::new(rate as f32, keep as u8, samples).ok_or(SoundError::Shape)
}

/// The encoding of a WAVE file's samples.
#[derive(Debug, Clone, Copy)]
struct Format {
    float: bool,
    channels: u16,
    rate: u32,
    bits: u16,
    /// For IMA ADPCM, the bytes of a block and the frames it holds.
    ima: Option<(usize, usize)>,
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
    let mut counted: Option<usize> = None;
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
                let channels = u16_at(chunk, 2);
                let (float, ima) = match (tag, bits) {
                    (1, 8 | 16 | 24 | 32) => (false, None),
                    (3, 32 | 64) => (true, None),
                    (0x11, 4) => {
                        // The block's bytes, and the frames a block of
                        // them holds: its header's, then two a byte.
                        let block = usize::from(u16_at(chunk, 12));
                        let ch = usize::from(channels);
                        if ch == 0 || block <= 4 * ch || !block.is_multiple_of(4 * ch) {
                            return Err(WavError::Shape);
                        }
                        (false, Some((block, (block - 4 * ch) * 2 / ch + 1)))
                    }
                    _ => return Err(WavError::Encoding { tag, bits }),
                };
                format = Some(Format {
                    float,
                    channels,
                    rate: u32_at(chunk, 4),
                    bits,
                    ima,
                });
            }
            b"fact" if chunk.len() >= 4 => counted = Some(u32_at(chunk, 0) as usize),
            b"data" => {
                let format = format.ok_or(WavError::NoFormat)?;
                if let Some((block, per_block)) = format.ima {
                    return ima_clip(chunk, format, block, per_block, counted);
                }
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

/// The clip of IMA ADPCM blocks `data`, kept compressed: as many frames as
/// the `fact` chunk counted (`counted`), else as its blocks hold.
fn ima_clip(
    data: &[u8],
    format: Format,
    block: usize,
    per_block: usize,
    counted: Option<usize>,
) -> Result<Clip, WavError> {
    let ch = usize::from(format.channels);
    if format.rate == 0 {
        return Err(WavError::Shape);
    }
    let whole = data.len() / block * per_block;
    let rest = data.len() % block;
    let held = whole
        + if rest > 4 * ch {
            (rest - 4 * ch) * 2 / ch + 1
        } else {
            0
        };
    let frames = counted.map_or(held, |c| c.min(held));
    if frames > MAX_STREAMED_FRAMES {
        return Err(WavError::TooLong);
    }
    if frames == 0 {
        return Err(WavError::Shape);
    }
    let mut ima = Ima {
        data: data.into(),
        file_channels: ch,
        block,
        per_block,
        last: (0.0, 0.0),
    };
    ima.last = ima.at(frames - 1);
    Ok(Clip {
        rate: format.rate as f32,
        channels: ch.min(2) as u8,
        frames,
        samples: Samples::Ima(Arc::new(ima)),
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

/// The clips a game plays, by the resource id of the file each came from,
/// and the scores its music plays them in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipBank {
    /// Sorted by id.
    clips: Vec<(u64, Clip)>,
    scores: Vec<(u64, Score)>,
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

    /// Puts `score` under `id`, in place of the one there.
    pub fn insert_score(&mut self, id: u64, score: Score) {
        match self.scores.binary_search_by_key(&id, |(k, _)| *k) {
            Ok(at) => self.scores[at].1 = score,
            Err(at) => self.scores.insert(at, (id, score)),
        }
    }

    /// The score of `id`.
    pub fn score(&self, id: u64) -> Option<&Score> {
        let at = self.scores.binary_search_by_key(&id, |(k, _)| *k).ok()?;
        Some(&self.scores[at].1)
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

/// A WAV file of `samples`, IMA ADPCM of `channels` (1 or 2) at `rate` in
/// blocks of `block` bytes a channel (a multiple of 4 past the header's
/// 4): for tests and tools.
pub fn encode_wav_ima(rate: u32, channels: u16, samples: &[f32], block: usize) -> Vec<u8> {
    let ch = usize::from(channels.clamp(1, 2));
    let block = block.max(8) / 4 * 4 * ch;
    let per_block = (block - 4 * ch) * 2 / ch + 1;
    let frames = samples.len() / ch;
    let pcm = |f: usize, c: usize| (samples[f * ch + c].clamp(-1.0, 1.0) * 32767.0) as i32;
    // The first block's step fits its first change, so it does not take
    // samples to catch up.
    let mut index = [0i32; 2];
    if frames > 1 {
        for (c, i) in index.iter_mut().enumerate().take(ch) {
            let d = (pcm(1, c) - pcm(0, c)).abs();
            *i = IMA_STEPS.iter().position(|&s| s >= d).unwrap_or(88) as i32;
        }
    }
    let mut data = Vec::new();
    let mut f0 = 0;
    while f0 < frames {
        let n = per_block.min(frames - f0);
        let mut pred = [0i32; 2];
        for c in 0..ch {
            pred[c] = pcm(f0, c);
            data.extend_from_slice(&(pred[c] as i16).to_le_bytes());
            data.push(index[c] as u8);
            data.push(0);
        }
        // Each channel's codes for the block's frames after the first.
        let mut codes: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
        for f in f0 + 1..f0 + n {
            for c in 0..ch {
                let mut step = IMA_STEPS[index[c] as usize];
                let mut diff = pcm(f, c) - pred[c];
                let mut code = 0u8;
                if diff < 0 {
                    code = 8;
                    diff = -diff;
                }
                for bit in [4u8, 2, 1] {
                    if diff >= step {
                        code |= bit;
                        diff -= step;
                    }
                    step >>= 1;
                }
                ima_step(&mut pred[c], &mut index[c], code);
                codes[c].push(code);
            }
        }
        let groups = (per_block - 1).div_ceil(8);
        for g in 0..groups {
            for code in codes.iter().take(ch) {
                for pair in 0..4 {
                    let at = g * 8 + pair * 2;
                    let lo = code.get(at).copied().unwrap_or(0);
                    let hi = code.get(at + 1).copied().unwrap_or(0);
                    data.push(lo | hi << 4);
                }
            }
        }
        f0 += n;
    }
    let mut out = Vec::with_capacity(60 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(52 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&0x11u16.to_le_bytes());
    out.extend_from_slice(&(ch as u16).to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&((rate as usize * block / per_block) as u32).to_le_bytes());
    out.extend_from_slice(&(block as u16).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&(per_block as u16).to_le_bytes());
    out.extend_from_slice(b"fact");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&(frames as u32).to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sine(frames: usize, channels: usize) -> Vec<f32> {
        (0..frames * channels)
            .map(|k| {
                let (f, c) = (k / channels, k % channels);
                (f as f32 * (0.031 + 0.017 * c as f32)).sin() * 0.6
            })
            .collect()
    }

    #[test]
    fn an_ima_file_is_kept_compressed_and_decodes_near_its_samples() {
        for channels in [1usize, 2] {
            let samples = sine(5000, channels);
            let bytes = encode_wav_ima(22050, channels as u16, &samples, 256);
            let clip = decode_wav(&bytes).expect("an ADPCM clip");
            assert!(clip.is_streamed());
            assert_eq!(
                (clip.frames(), usize::from(clip.channels())),
                (5000, channels)
            );
            assert!(
                clip.bytes() * 7 < samples.len() * 4,
                "{} bytes",
                clip.bytes()
            );
            let mut worst = 0.0f32;
            for f in 0..5000 {
                let (l, r) = clip.frame(f);
                let want = (samples[f * channels], samples[f * channels + channels - 1]);
                worst = worst.max((l - want.0).abs()).max((r - want.1).abs());
            }
            assert!(worst < 0.02, "{channels} channels: off by {worst}");
            // Read forward, as a voice does, it gives what `frame` does,
            // across blocks and back from the start.
            for looped in [true, false] {
                let mut cursor = Cursor::START;
                for i in (0..5000).step_by(3).chain(0..40).chain(4990..5000) {
                    let w = clip.window(&mut cursor, i, looped);
                    for (d, f) in w.into_iter().enumerate() {
                        let j = i as isize + d as isize - 1;
                        let j = if looped {
                            j.rem_euclid(5000)
                        } else {
                            j.clamp(0, 4999)
                        };
                        assert_eq!(f, clip.frame(j as usize), "{i} {d} {looped}");
                    }
                }
            }
        }
        // Cut anywhere, it decodes or refuses, and never panics.
        let good = encode_wav_ima(8000, 2, &sine(600, 2), 64);
        for cut in 0..good.len() {
            if let Ok(clip) = decode_wav(&good[..cut]) {
                let mut cursor = Cursor::START;
                for i in 0..clip.frames() {
                    clip.window(&mut cursor, i, false);
                }
            }
        }
    }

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

    /// The compressed fixtures of every codec.
    const CODED: [&[u8]; 4] = [
        include_bytes!("../../tests/sounds/codec/mp3_vbr_stereo.mp3"),
        include_bytes!("../../tests/sounds/codec/flac24_mono.flac"),
        include_bytes!("../../tests/sounds/codec/vorbis_stereo.ogg"),
        include_bytes!("../../tests/sounds/codec/mp3_mpeg2_mono.mp3"),
    ];

    #[test]
    fn a_compressed_file_streams_as_its_decoded_clip_reads() {
        for bytes in CODED {
            let whole = decode_sound_after(bytes, f32::INFINITY).expect("decoded whole");
            let streamed = decode_sound_after(bytes, 0.0).expect("kept compressed");
            assert!(!whole.is_streamed() && streamed.is_streamed());
            assert_eq!(
                (whole.rate(), whole.channels(), whole.frames()),
                (streamed.rate(), streamed.channels(), streamed.frames())
            );
            assert!(streamed.bytes() < whole.bytes());
            let frames = whole.frames();
            // Read forward, as a voice does, then back to the start and
            // into the middle, looped and not: frame for frame the same.
            for looped in [false, true] {
                let (mut a, mut b) = (Cursor::START, Cursor::START);
                let reads = (0..frames)
                    .step_by(3)
                    .chain(0..50)
                    .chain(frames / 2..frames / 2 + 50)
                    .chain(frames - 5..frames);
                for i in reads {
                    assert_eq!(
                        whole.window(&mut a, i, looped),
                        streamed.window(&mut b, i, looped),
                        "{i} {looped}"
                    );
                }
                streamed.release(&mut b);
            }
            // Two voices at once take both decoders; a third reads silence
            // until one lets go.
            let mut cursors = [Cursor::START; 3];
            let mut fresh = Cursor::START;
            let expected = whole.window(&mut fresh, 10, false);
            for c in &mut cursors[..2] {
                assert_eq!(streamed.window(c, 10, false), expected);
            }
            let mut third = Cursor::START;
            assert_eq!(streamed.window(&mut third, 10, false), [(0.0, 0.0); 4]);
            streamed.release(&mut cursors[0]);
            assert_eq!(streamed.window(&mut third, 10, false), expected);
        }
    }

    #[test]
    fn a_sound_file_of_any_kind_decodes_or_says_why() {
        for bytes in CODED {
            assert!(decode_sound(bytes).is_ok());
        }
        assert_eq!(
            decode_sound(b"RIFF\0\0\0\0WAVE").err(),
            Some(SoundError::Wav(WavError::NoFormat))
        );
        assert!(matches!(
            decode_sound(b"not a sound at all"),
            Err(SoundError::Codec(CodecError::UnknownFormat))
        ));
        // Cut anywhere, a compressed file decodes or refuses, and never
        // panics; kept compressed, it plays through what is left.
        let bytes = CODED[0];
        for cut in (0..bytes.len()).step_by(97) {
            if let Ok(clip) = decode_sound_after(&bytes[..cut], 0.0) {
                let mut cursor = Cursor::START;
                for i in 0..clip.frames() {
                    clip.window(&mut cursor, i, true);
                }
                clip.release(&mut cursor);
            }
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
