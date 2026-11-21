//! Compressed sound files decoded in-repo: MP3 (MPEG-1, 2 and 2.5 Layer
//! III), FLAC, Ogg Vorbis and Ogg Opus.
//!
//! The decoders read untrusted bytes, so they are total: malformed input is
//! an error, never a panic, and nothing is allocated at a size taken from a
//! header field without a bound ([`Limits`]).
//!
//! [`decode`] turns a whole file into samples. To stream one instead,
//! [`Stream::open`] reads it once off the realtime thread — its format, its
//! exact length after the gapless trims, and a seek index — and any number of
//! [`StreamDecoder`]s then decode it a block at a time, each allocating only
//! when it is made: `next` and `seek` allocate nothing and take no lock, so
//! an audio callback runs them. A decoder is handed the file's bytes on every
//! call and holds no reference to them. A seek gives exactly the samples a
//! decode from the start gives from there on, but for Opus: its decoder
//! carries state across packets, so it decodes a pre-roll before the target
//! and converges on those samples instead.

mod flac;
mod mp3;
mod ogg;
mod opus;
#[cfg(test)]
mod tests;
mod vorbis;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt;

use flac::{FlacDecoder, FlacStream};
use mp3::{Mp3Decoder, Mp3Stream};
use opus::{OpusDecoder, OpusStream};
use vorbis::{VorbisDecoder, VorbisStream};

/// A compressed format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    Mp3,
    Flac,
    Vorbis,
    Opus,
}

impl Codec {
    /// Its common name, for messages.
    pub const fn name(self) -> &'static str {
        match self {
            Codec::Mp3 => "MP3",
            Codec::Flac => "FLAC",
            Codec::Vorbis => "Ogg Vorbis",
            Codec::Opus => "Ogg Opus",
        }
    }
}

/// The format `bytes` are in, from their signature: an Ogg page, Opus when
/// its first packet is an Opus header, the FLAC marker, or confirmed MP3
/// frames, each after any leading ID3v2 tag.
pub fn sniff(bytes: &[u8]) -> Option<Codec> {
    if bytes.starts_with(b"OggS") {
        let opus = ogg::parse_page(bytes, 0)
            .and_then(|p| bytes.get(p.body..p.end))
            .is_some_and(|body| body.starts_with(b"OpusHead"));
        return Some(if opus { Codec::Opus } else { Codec::Vorbis });
    }
    if flac::looks_like_flac(bytes) {
        return Some(Codec::Flac);
    }
    mp3::looks_like_mp3(bytes).then_some(Codec::Mp3)
}

/// Why a file did not decode. Every variant is reachable from a malformed
/// file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// The bytes are in no format read here.
    UnknownFormat,
    /// The file ends inside something that must be whole.
    Truncated,
    /// A header field holds a reserved or impossible value.
    BadHeader(&'static str),
    /// A feature the decoder does not read, named.
    Unsupported(&'static str),
    /// The bitstream disagrees with itself.
    Corrupt(&'static str),
    /// Past [`Limits`].
    TooLarge(&'static str),
    /// Nothing to decode: no frames, no audio packets.
    Empty,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::UnknownFormat => {
                f.write_str("not an MP3, FLAC, Ogg Vorbis or Ogg Opus file")
            }
            CodecError::Truncated => f.write_str("the file is cut short"),
            CodecError::BadHeader(what) => write!(f, "a bad header: {what}"),
            CodecError::Unsupported(what) => write!(f, "not supported: {what}"),
            CodecError::Corrupt(what) => write!(f, "a corrupt bitstream: {what}"),
            CodecError::TooLarge(what) => write!(f, "past the decode limits: {what}"),
            CodecError::Empty => f.write_str("no audio in the file"),
        }
    }
}

impl std::error::Error for CodecError {}

/// The bounds every decode keeps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most frames a file decodes to.
    pub max_frames: usize,
    /// The most channels a file may have.
    pub max_channels: usize,
}

impl Default for Limits {
    /// Two hours at 48 kHz, eight channels.
    fn default() -> Limits {
        Limits {
            max_frames: 48_000 * 60 * 120,
            max_channels: 8,
        }
    }
}

/// A file's samples: interleaved, `channels` a frame, in about `[-1, 1]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Decoded {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl Decoded {
    /// The frames it holds.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }
}

/// Decodes the whole file `bytes`, its format sniffed.
///
/// # Errors
///
/// [`CodecError`]: an unknown format, or a file that does not decode or
/// runs past `limits`.
pub fn decode(bytes: &[u8], limits: Limits) -> Result<Decoded, CodecError> {
    let stream = Stream::open(bytes, limits)?;
    let channels = stream.channels();
    let mut samples = Vec::new();
    samples.reserve_exact(
        usize::try_from(stream.frames())
            .unwrap_or(usize::MAX)
            .saturating_mul(usize::from(channels)),
    );
    let mut decoder = StreamDecoder::new(&stream);
    while let Some(block) = decoder.next(&stream, bytes)? {
        samples.extend_from_slice(block);
    }
    if samples.is_empty() {
        return Err(CodecError::Empty);
    }
    Ok(Decoded {
        rate: stream.rate(),
        channels,
        samples,
    })
}

/// A file as read once: its format, its exact length after the gapless trims,
/// its seek index, and for Vorbis the setup every decoder of it shares.
#[derive(Debug, Clone)]
pub struct Stream {
    inner: Inner,
}

#[derive(Debug, Clone)]
enum Inner {
    Mp3(Mp3Stream),
    Flac(FlacStream),
    Vorbis(VorbisStream),
    Opus(OpusStream),
}

impl Stream {
    /// A Vorbis stream whose index holds every `every`th audio packet.
    #[cfg(test)]
    fn vorbis_indexing(bytes: &[u8], every: usize) -> Result<Stream, CodecError> {
        let inner = Inner::Vorbis(VorbisStream::open_indexing(
            bytes,
            &Limits::default(),
            every,
        )?);
        Ok(Stream { inner })
    }

    /// Reads `bytes`: its headers, and a walk over its frames or packets into
    /// the index. An MP3 or Vorbis file's audio is not decoded; a FLAC file's
    /// is, once, to check every frame.
    ///
    /// # Errors
    ///
    /// [`CodecError`]: an unknown format, bad headers, or past `limits`.
    pub fn open(bytes: &[u8], limits: Limits) -> Result<Stream, CodecError> {
        let inner = match sniff(bytes).ok_or(CodecError::UnknownFormat)? {
            Codec::Mp3 => Inner::Mp3(Mp3Stream::open(bytes, &limits)?),
            Codec::Flac => Inner::Flac(FlacStream::open(bytes, &limits)?),
            Codec::Vorbis => Inner::Vorbis(VorbisStream::open(bytes, &limits)?),
            Codec::Opus => Inner::Opus(OpusStream::open(bytes, &limits)?),
        };
        Ok(Stream { inner })
    }

    pub fn codec(&self) -> Codec {
        match &self.inner {
            Inner::Mp3(_) => Codec::Mp3,
            Inner::Flac(_) => Codec::Flac,
            Inner::Vorbis(_) => Codec::Vorbis,
            Inner::Opus(_) => Codec::Opus,
        }
    }

    /// The frames a second.
    pub fn rate(&self) -> u32 {
        match &self.inner {
            Inner::Mp3(s) => s.rate(),
            Inner::Flac(s) => s.rate(),
            Inner::Vorbis(s) => s.rate(),
            Inner::Opus(s) => s.rate(),
        }
    }

    pub fn channels(&self) -> u16 {
        match &self.inner {
            Inner::Mp3(s) => s.channels(),
            Inner::Flac(s) => s.channels(),
            Inner::Vorbis(s) => s.channels(),
            Inner::Opus(s) => s.channels(),
        }
    }

    /// The frames it decodes to; a damaged file may end sooner.
    pub fn frames(&self) -> u64 {
        match &self.inner {
            Inner::Mp3(s) => s.frames(),
            Inner::Flac(s) => s.frames(),
            Inner::Vorbis(s) => s.frames(),
            Inner::Opus(s) => s.frames(),
        }
    }

    /// The most frames a block from [`StreamDecoder::next`] holds.
    pub fn max_block(&self) -> usize {
        match &self.inner {
            Inner::Mp3(s) => s.max_block(),
            Inner::Flac(s) => s.max_block(),
            Inner::Vorbis(s) => s.max_block(),
            Inner::Opus(s) => s.max_block(),
        }
    }
}

/// A decoder of a [`Stream`]: its buffers are allocated when it is made, and
/// [`next`](Self::next) and [`seek`](Self::seek) allocate nothing and take no
/// lock. It must be used with the stream it was made for and that stream's
/// bytes.
pub struct StreamDecoder {
    inner: DecoderInner,
}

enum DecoderInner {
    Mp3(Box<Mp3Decoder>),
    Flac(Box<FlacDecoder>),
    Vorbis(Box<VorbisDecoder>),
    Opus(Box<OpusDecoder>),
}

impl fmt::Debug for StreamDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let codec = match &self.inner {
            DecoderInner::Mp3(_) => Codec::Mp3,
            DecoderInner::Flac(_) => Codec::Flac,
            DecoderInner::Vorbis(_) => Codec::Vorbis,
            DecoderInner::Opus(_) => Codec::Opus,
        };
        f.debug_struct("StreamDecoder")
            .field("codec", &codec)
            .finish()
    }
}

impl StreamDecoder {
    /// A decoder at the start of `stream`.
    pub fn new(stream: &Stream) -> StreamDecoder {
        let inner = match &stream.inner {
            Inner::Mp3(s) => DecoderInner::Mp3(Box::new(Mp3Decoder::new(s))),
            Inner::Flac(s) => DecoderInner::Flac(Box::new(FlacDecoder::new(s))),
            Inner::Vorbis(s) => DecoderInner::Vorbis(Box::new(VorbisDecoder::new(s))),
            Inner::Opus(s) => DecoderInner::Opus(Box::new(OpusDecoder::new(s))),
        };
        StreamDecoder { inner }
    }

    /// Makes the next block start exactly at `frame`, the end at most.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when `stream` is not the one it was made for.
    pub fn seek(&mut self, stream: &Stream, bytes: &[u8], frame: u64) -> Result<(), CodecError> {
        match (&mut self.inner, &stream.inner) {
            (DecoderInner::Mp3(d), Inner::Mp3(s)) => d.seek(s, bytes, frame),
            (DecoderInner::Flac(d), Inner::Flac(s)) => d.seek(s, frame),
            (DecoderInner::Vorbis(d), Inner::Vorbis(s)) => d.seek(s, bytes, frame),
            (DecoderInner::Opus(d), Inner::Opus(s)) => d.seek(s, bytes, frame),
            _ => return Err(CodecError::Corrupt("a decoder of another stream")),
        }
        Ok(())
    }

    /// The next block of interleaved samples, `stream.channels()` a frame;
    /// `None` at the end. It never runs past [`Stream::frames`].
    ///
    /// # Errors
    ///
    /// [`CodecError`] when the bytes do not decode; the stream ends there.
    pub fn next<'s>(
        &'s mut self,
        stream: &Stream,
        bytes: &[u8],
    ) -> Result<Option<&'s [f32]>, CodecError> {
        match (&mut self.inner, &stream.inner) {
            (DecoderInner::Mp3(d), Inner::Mp3(s)) => d.next(s, bytes),
            (DecoderInner::Flac(d), Inner::Flac(s)) => d.next(s, bytes),
            (DecoderInner::Vorbis(d), Inner::Vorbis(s)) => d.next(s, bytes),
            (DecoderInner::Opus(d), Inner::Opus(s)) => d.next(s, bytes),
            _ => Err(CodecError::Corrupt("a decoder of another stream")),
        }
    }

    /// The frame the next block starts at.
    pub fn position(&self) -> u64 {
        match &self.inner {
            DecoderInner::Mp3(d) => d.position(),
            DecoderInner::Flac(d) => d.position(),
            DecoderInner::Vorbis(d) => d.position(),
            DecoderInner::Opus(d) => d.position(),
        }
    }
}
