//! Vorbis I: floor 1, residues 0, 1 and 2, square-polar coupling, mixed
//! block sizes; floor 0 is refused. Total on malformed input: a corrupt
//! stream decodes shorter or errs, never panics.
//!
//! [`VorbisStream::open`] reads the headers once, sharing the parsed setup
//! between every decoder of the file, and walks the packets' modes (no audio
//! decoded) into an index of every [`INDEX_EVERY`]th audio packet with the
//! window centre a decode reaches there. A decoder seeks by starting again
//! at the indexed packet before its target with that packet's predecessor's
//! timeline, so the blocks after it overlap exactly as decoding through
//! does, and drops the samples before the target.

mod bits;
mod codebook;
mod floor;
mod mdct;
mod residue;

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::ogg::{self, Mark, PacketReader};
use super::{CodecError, Limits};
use bits::{BitReader, ilog};
use codebook::Codebook;
use floor::Floor;
use mdct::Mdct;
use residue::{Residue, ResidueScratch};

/// Largest block size the spec allows.
const MAX_BLOCKSIZE: usize = 8192;
/// Highest sample rate accepted; well past anything an encoder produces.
const MAX_RATE: u32 = 384_000;
/// Slots (codebook entries plus VQ table floats) one setup header may claim.
/// Generous next to real files — the largest ship a few hundred thousand — and
/// finite, so a header cannot name a gigabyte of codebook it does not contain.
const SETUP_BUDGET: usize = 1 << 22;

/// Audio packets between two entries of a stream's seek index.
pub(super) const INDEX_EVERY: usize = 16;
/// Packets read past the headers for the first granule before giving up.
const TRIM_SCAN: usize = 4096;

#[derive(Debug, Clone, Copy)]
struct Ident {
    channels: usize,
    sample_rate: u32,
    blocksize_0: usize,
    blocksize_1: usize,
}

struct Mapping {
    coupling: Vec<(usize, usize)>,
    mux: Vec<usize>,
    submap_floor: Vec<usize>,
    submap_residue: Vec<usize>,
}

struct Mode {
    blockflag: bool,
    mapping: usize,
}

struct Setup {
    codebooks: Vec<Codebook>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    modes: Vec<Mode>,
}

impl core::fmt::Debug for Setup {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Setup")
            .field("codebooks", &self.codebooks.len())
            .field("modes", &self.modes.len())
            .finish()
    }
}

fn read_ident(packet: &[u8], limits: &Limits) -> Result<Ident, CodecError> {
    if packet.len() < 30 || packet[0] != 1 || &packet[1..7] != b"vorbis" {
        return Err(CodecError::BadHeader("vorbis identification"));
    }
    let mut r = BitReader::new(&packet[7..]);
    let version = r.read(32).ok_or(CodecError::Truncated)?;
    if version != 0 {
        return Err(CodecError::Unsupported("vorbis version"));
    }
    let channels = r.read(8).ok_or(CodecError::Truncated)? as usize;
    let sample_rate = r.read(32).ok_or(CodecError::Truncated)?;
    let _bitrate_max = r.read(32).ok_or(CodecError::Truncated)?;
    let _bitrate_nom = r.read(32).ok_or(CodecError::Truncated)?;
    let _bitrate_min = r.read(32).ok_or(CodecError::Truncated)?;
    let bs0 = r.read(4).ok_or(CodecError::Truncated)?;
    let bs1 = r.read(4).ok_or(CodecError::Truncated)?;
    let framing = r.read_bit().ok_or(CodecError::Truncated)?;
    if !framing {
        return Err(CodecError::BadHeader("vorbis framing bit"));
    }
    let blocksize_0 = 1usize << bs0.min(20);
    let blocksize_1 = 1usize << bs1.min(20);
    if channels == 0 {
        return Err(CodecError::BadHeader("vorbis channel count"));
    }
    if channels > limits.max_channels {
        return Err(CodecError::TooLarge("vorbis channel count"));
    }
    if sample_rate == 0 || sample_rate > MAX_RATE {
        return Err(CodecError::BadHeader("vorbis sample rate"));
    }
    if !(64..=MAX_BLOCKSIZE).contains(&blocksize_0)
        || !(64..=MAX_BLOCKSIZE).contains(&blocksize_1)
        || blocksize_0 > blocksize_1
    {
        return Err(CodecError::BadHeader("vorbis block size"));
    }
    Ok(Ident {
        channels,
        sample_rate,
        blocksize_0,
        blocksize_1,
    })
}

/// Whether `packet` is a comment header; its comments are not read.
fn is_comments(packet: &[u8]) -> bool {
    packet.len() >= 7 && packet[0] == 3 && &packet[1..7] == b"vorbis"
}

fn read_setup(packet: &[u8], channels: usize) -> Result<Setup, CodecError> {
    if packet.len() < 7 || packet[0] != 5 || &packet[1..7] != b"vorbis" {
        return Err(CodecError::BadHeader("vorbis setup"));
    }
    let mut r = BitReader::new(&packet[7..]);
    let mut budget = SETUP_BUDGET;

    let codebook_count = r.read(8).ok_or(CodecError::Truncated)? as usize + 1;
    let mut codebooks = Vec::with_capacity(codebook_count);
    for _ in 0..codebook_count {
        codebooks.push(Codebook::read(&mut r, &mut budget)?);
    }

    // Time-domain transforms: placeholders that must be zero.
    let time_count = r.read(6).ok_or(CodecError::Truncated)? as usize + 1;
    for _ in 0..time_count {
        if r.read(16).ok_or(CodecError::Truncated)? != 0 {
            return Err(CodecError::Corrupt("vorbis time transform"));
        }
    }

    let floor_count = r.read(6).ok_or(CodecError::Truncated)? as usize + 1;
    let mut floors = Vec::with_capacity(floor_count);
    for _ in 0..floor_count {
        floors.push(Floor::read(&mut r, codebooks.len())?);
    }

    let residue_count = r.read(6).ok_or(CodecError::Truncated)? as usize + 1;
    let mut residues = Vec::with_capacity(residue_count);
    for _ in 0..residue_count {
        residues.push(Residue::read(&mut r, codebooks.len())?);
    }

    let mapping_count = r.read(6).ok_or(CodecError::Truncated)? as usize + 1;
    let mut mappings = Vec::with_capacity(mapping_count);
    for _ in 0..mapping_count {
        mappings.push(read_mapping(
            &mut r,
            channels,
            floors.len(),
            residues.len(),
        )?);
    }

    let mode_count = r.read(6).ok_or(CodecError::Truncated)? as usize + 1;
    let mut modes = Vec::with_capacity(mode_count);
    for _ in 0..mode_count {
        let blockflag = r.read_bit().ok_or(CodecError::Truncated)?;
        let _windowtype = r.read(16).ok_or(CodecError::Truncated)?;
        let _transformtype = r.read(16).ok_or(CodecError::Truncated)?;
        let mapping = r.read(8).ok_or(CodecError::Truncated)? as usize;
        if mapping >= mappings.len() {
            return Err(CodecError::Corrupt("vorbis mode mapping"));
        }
        modes.push(Mode { blockflag, mapping });
    }
    if !r.read_bit().ok_or(CodecError::Truncated)? {
        return Err(CodecError::Corrupt("vorbis setup framing"));
    }

    Ok(Setup {
        codebooks,
        floors,
        residues,
        mappings,
        modes,
    })
}

fn read_mapping(
    r: &mut BitReader,
    channels: usize,
    floor_count: usize,
    residue_count: usize,
) -> Result<Mapping, CodecError> {
    let kind = r.read(16).ok_or(CodecError::Truncated)?;
    if kind != 0 {
        return Err(CodecError::Corrupt("vorbis mapping type"));
    }
    let submaps = if r.read_bit().ok_or(CodecError::Truncated)? {
        r.read(4).ok_or(CodecError::Truncated)? as usize + 1
    } else {
        1
    };
    let mut coupling = Vec::new();
    if r.read_bit().ok_or(CodecError::Truncated)? {
        let steps = r.read(8).ok_or(CodecError::Truncated)? as usize + 1;
        let bits = ilog(channels as i32 - 1);
        for _ in 0..steps {
            let magnitude = r.read(bits).ok_or(CodecError::Truncated)? as usize;
            let angle = r.read(bits).ok_or(CodecError::Truncated)? as usize;
            if magnitude == angle || magnitude >= channels || angle >= channels {
                return Err(CodecError::Corrupt("vorbis coupling"));
            }
            coupling.push((magnitude, angle));
        }
    }
    if r.read(2).ok_or(CodecError::Truncated)? != 0 {
        return Err(CodecError::Corrupt("vorbis mapping reserved"));
    }
    let mut mux = vec![0usize; channels];
    if submaps > 1 {
        for m in mux.iter_mut() {
            let v = r.read(4).ok_or(CodecError::Truncated)? as usize;
            if v >= submaps {
                return Err(CodecError::Corrupt("vorbis submap"));
            }
            *m = v;
        }
    }
    let mut submap_floor = Vec::with_capacity(submaps);
    let mut submap_residue = Vec::with_capacity(submaps);
    for _ in 0..submaps {
        let _unused = r.read(8).ok_or(CodecError::Truncated)?;
        let f = r.read(8).ok_or(CodecError::Truncated)? as usize;
        let rs = r.read(8).ok_or(CodecError::Truncated)? as usize;
        if f >= floor_count || rs >= residue_count {
            return Err(CodecError::Corrupt("vorbis submap index"));
        }
        submap_floor.push(f);
        submap_residue.push(rs);
    }
    Ok(Mapping {
        coupling,
        mux,
        submap_floor,
        submap_residue,
    })
}

// -- windows ---------------------------------------------------------------

/// The window for one block, accounting for long/short neighbours. The overlap
/// with either neighbour is only as wide as the shorter of the two blocks, so a
/// long block next to a short one has a narrow slope and a flat shoulder.
fn lapped_window(n: usize, short_n: usize, prev_long: bool, next_long: bool) -> Vec<f32> {
    let left_n = if prev_long { n } else { short_n };
    let right_n = if next_long { n } else { short_n };
    let mut w = vec![0.0f32; n];

    let left_begin = n / 4 - left_n / 4;
    let left_end = left_begin + left_n / 2;
    let right_begin = (n * 3) / 4 - right_n / 4;
    let right_end = right_begin + right_n / 2;

    let ls = mdct::window(left_n);
    for i in 0..left_n / 2 {
        if left_begin + i < n {
            w[left_begin + i] = ls[i];
        }
    }
    for slot in w.iter_mut().take(right_begin.min(n)).skip(left_end) {
        *slot = 1.0;
    }
    let rs = mdct::window(right_n);
    for i in 0..right_n / 2 {
        let idx = right_begin + i;
        if idx < n {
            w[idx] = rs[right_n / 2 + i];
        }
    }
    for slot in w.iter_mut().take(n).skip(right_end) {
        *slot = 0.0;
    }
    w
}

/// Where a decoder can start again: an audio packet, and the timeline the
/// packet before it left.
#[derive(Debug, Clone, Copy)]
struct Entry {
    mark: Mark,
    have_prev: bool,
    prev_n: usize,
    /// The window centre before the packet and after it.
    center_before: u64,
    center_after: u64,
}

/// A Vorbis file as read once: its headers, the setup every decoder of it
/// shares, and its seek index.
#[derive(Debug, Clone)]
pub(super) struct VorbisStream {
    ident: Ident,
    setup: Arc<Setup>,
    serial: u32,
    /// The first entry starts the stream afresh.
    index: Vec<Entry>,
    /// Where valid samples start on the window-centre timeline.
    front_trim: u64,
    /// The frames the last page's granule claims.
    total: Option<u64>,
    frames: u64,
    max_packet: usize,
}

impl VorbisStream {
    /// Reads the headers of `bytes` and walks its audio packets into the
    /// index.
    pub(super) fn open(bytes: &[u8], limits: &Limits) -> Result<VorbisStream, CodecError> {
        Self::open_indexing(bytes, limits, INDEX_EVERY)
    }

    /// [`open`](Self::open), indexing every `every`th audio packet.
    pub(super) fn open_indexing(
        bytes: &[u8],
        limits: &Limits,
        every: usize,
    ) -> Result<VorbisStream, CodecError> {
        let mut reader = PacketReader::new();
        let ident = {
            let packet = reader.next_packet(bytes)?.ok_or(CodecError::Empty)?;
            read_ident(packet.data, limits)?
        };
        let mut setup: Option<Setup> = None;
        {
            let packet = reader.next_packet(bytes)?.ok_or(CodecError::Truncated)?;
            match packet.data.first() {
                Some(3) if is_comments(packet.data) => {}
                Some(5) => setup = Some(read_setup(packet.data, ident.channels)?),
                Some(3) => return Err(CodecError::BadHeader("vorbis comment")),
                _ => return Err(CodecError::BadHeader("vorbis header order")),
            }
        }
        if setup.is_none() {
            let packet = reader.next_packet(bytes)?.ok_or(CodecError::Truncated)?;
            setup = Some(read_setup(packet.data, ident.channels)?);
        }
        let setup = setup.ok_or(CodecError::Truncated)?;
        // The floor's table is built here, off the audio thread.
        floor::inverse_db(0);
        let serial = reader.serial().ok_or(CodecError::Empty)?;
        // The last page's granule is the stream's length in frames.
        let total = ogg::last_page(bytes, Some(serial))
            .map(|p| p.granule)
            .filter(|&g| g != ogg::GRANULE_NONE);

        let mut index = Vec::new();
        let (mut center, mut prev_n, mut have) = (0u64, 0usize, false);
        let mut first_center = None;
        let mut front_trim = None;
        let mut max_packet = 0usize;
        let mut audio = 0usize;
        let mut read = 0usize;
        while let Ok(Some(packet)) = reader.next_packet(bytes) {
            read += 1;
            max_packet = max_packet.max(packet.data.len());
            if let Some(n) = block_size(packet.data, &ident, &setup) {
                let before = (have, prev_n, center);
                center = if have {
                    center + ((prev_n + n) / 4) as u64
                } else {
                    (n / 2) as u64
                };
                if audio.is_multiple_of(every.max(1)) {
                    index.push(Entry {
                        mark: packet.start,
                        have_prev: before.0,
                        prev_n: before.1,
                        center_before: before.2,
                        center_after: center,
                    });
                }
                audio += 1;
                let first = *first_center.get_or_insert(center);
                // The first page with a granule tells the encoder's delay:
                // what was decoded by then past what the page claims. On the
                // last page the excess is the end's padding instead.
                if front_trim.is_none()
                    && read <= TRIM_SCAN
                    && let Some(g) = packet.granule
                {
                    front_trim = Some(if packet.end_of_stream {
                        first
                    } else {
                        center.saturating_sub(g).max(first)
                    });
                }
                prev_n = n;
                have = true;
            }
            if packet.end_of_stream {
                break;
            }
        }
        let Some(first) = first_center else {
            return Err(CodecError::Empty);
        };
        let front_trim = front_trim.unwrap_or(first);
        let frames = match total {
            Some(total) => total.min((center + (prev_n / 2) as u64).saturating_sub(front_trim)),
            None => center.saturating_sub(front_trim),
        };
        if frames == 0 {
            return Err(CodecError::Empty);
        }
        if frames > limits.max_frames as u64 {
            return Err(CodecError::TooLarge("vorbis frame count"));
        }
        index.shrink_to_fit();
        Ok(VorbisStream {
            ident,
            setup: Arc::new(setup),
            serial,
            index,
            front_trim,
            total,
            frames,
            max_packet,
        })
    }

    pub(super) fn rate(&self) -> u32 {
        self.ident.sample_rate
    }

    pub(super) fn channels(&self) -> u16 {
        self.ident.channels as u16
    }

    pub(super) fn frames(&self) -> u64 {
        self.frames
    }

    /// The most frames a block holds.
    pub(super) fn max_block(&self) -> usize {
        self.ident.blocksize_1
    }
}

/// A Vorbis decoder's state; every buffer is allocated when it is made.
pub(super) struct VorbisDecoder {
    reader: PacketReader,
    core: Core,
    started: bool,
    /// The frames before this one are dropped, up to a seek's target.
    drop_before: u64,
    frames: u64,
}

impl VorbisDecoder {
    pub(super) fn new(stream: &VorbisStream) -> VorbisDecoder {
        VorbisDecoder {
            reader: PacketReader::with_capacity(stream.max_packet),
            core: Core::new(
                stream.ident,
                Arc::clone(&stream.setup),
                stream.total,
                stream.front_trim,
            ),
            started: false,
            drop_before: 0,
            frames: stream.frames,
        }
    }

    /// The frame the next block starts at.
    pub(super) fn position(&self) -> u64 {
        self.core.emitted.max(self.drop_before).min(self.frames)
    }

    /// Makes the next block start at `target`: decoding starts again at the
    /// last indexed packet whose window centre is at or before it.
    pub(super) fn seek(&mut self, stream: &VorbisStream, bytes: &[u8], target: u64) {
        let target = target.min(stream.frames);
        let at = stream.front_trim + target;
        let k = stream
            .index
            .partition_point(|e| e.center_after <= at)
            .max(1)
            - 1;
        let Some(entry) = stream.index.get(k) else {
            self.core.finished = true;
            return;
        };
        let ok = self.reader.start_at(bytes, entry.mark, stream.serial);
        self.started = true;
        self.core.restart(entry);
        self.core.finished = !ok || target >= stream.frames;
        self.drop_before = target;
    }

    /// The next block: interleaved samples, `None` at the end.
    pub(super) fn next<'s>(
        &'s mut self,
        stream: &VorbisStream,
        bytes: &[u8],
    ) -> Result<Option<&'s [f32]>, CodecError> {
        if !self.started {
            self.seek(stream, bytes, 0);
        }
        let ch = self.core.ident.channels;
        loop {
            let before = self.core.emitted;
            let Some(count) = self.core.next_block(&mut self.reader, bytes)? else {
                return Ok(None);
            };
            let frames = (count / ch) as u64;
            let end = (before + frames).min(stream.frames);
            let from = self.drop_before.max(before);
            if from >= end {
                if end >= stream.frames {
                    return Ok(None);
                }
                continue;
            }
            let a = (from - before) as usize * ch;
            let b = (end - before) as usize * ch;
            return Ok(Some(&self.core.out[a..b]));
        }
    }
}

/// Everything that is not the container reader, kept apart from it so a packet
/// can borrow the reader while the decoder writes its own buffers.
struct Core {
    ident: Ident,
    setup: Arc<Setup>,

    /// Windows, indexed `(prev_long as usize) | (next_long as usize) << 1`;
    /// short blocks always lap over `blocksize_0` and use `win_short`.
    win_long: [Vec<f32>; 4],
    win_short: Vec<f32>,
    mdct_long: Mdct,
    mdct_short: Mdct,

    // per-packet scratch, all sized from the headers
    floor_y: Vec<i32>,
    floor_stride: usize,
    curves: Vec<f32>,
    spectra: Vec<f32>,
    time: Vec<f32>,
    /// Half of `blocksize_1`: the stride of `curves` and `spectra`.
    half_stride: usize,
    /// `blocksize_1`: the stride of `time`.
    time_stride: usize,
    /// Per channel: the floor said "nothing here" for this packet.
    silent: Vec<bool>,
    /// Per channel: no residue is coded for it either, after coupling has had
    /// its say.
    no_residue: Vec<bool>,
    members: Vec<usize>,
    skip: Vec<bool>,
    res_scratch: ResidueScratch,

    // overlap-add state, all positions on one timeline of PCM samples
    acc: Vec<f32>,
    acc_stride: usize,
    /// Timeline position of `acc[.., 0]`.
    base: u64,
    /// Window centre of the block just added.
    center: u64,
    prev_n: usize,
    have_prev: bool,
    /// Timeline position where valid PCM starts.
    front_trim: u64,
    /// Frames the stream claims, from the last page's granule.
    total: Option<u64>,
    emitted: u64,
    finished: bool,

    /// Interleaved output handed to the caller.
    out: Vec<f32>,
}

impl Core {
    fn new(ident: Ident, setup: Arc<Setup>, total: Option<u64>, front_trim: u64) -> Core {
        let ch = ident.channels;
        let half_stride = ident.blocksize_1 / 2;
        let time_stride = ident.blocksize_1;
        let acc_stride = ident.blocksize_1 * 2;
        let floor_stride = floor::MAX_POINTS;
        let win_long = [
            lapped_window(ident.blocksize_1, ident.blocksize_0, false, false),
            lapped_window(ident.blocksize_1, ident.blocksize_0, true, false),
            lapped_window(ident.blocksize_1, ident.blocksize_0, false, true),
            lapped_window(ident.blocksize_1, ident.blocksize_0, true, true),
        ];
        let win_short = lapped_window(ident.blocksize_0, ident.blocksize_0, true, true);
        let mut res_scratch = ResidueScratch::default();
        let (mut classes, mut flat) = (0usize, 0usize);
        for r in &setup.residues {
            let (c, f) = r.scratch_needed(half_stride, ch, &setup.codebooks);
            classes = classes.max(c);
            flat = flat.max(f);
        }
        res_scratch.reserve(classes, flat);
        Core {
            win_long,
            win_short,
            mdct_long: Mdct::new(ident.blocksize_1),
            mdct_short: Mdct::new(ident.blocksize_0),
            floor_y: vec![0; floor_stride * ch],
            floor_stride,
            curves: vec![0.0; half_stride * ch],
            spectra: vec![0.0; half_stride * ch],
            time: vec![0.0; time_stride * ch],
            half_stride,
            time_stride,
            silent: vec![false; ch],
            no_residue: vec![false; ch],
            members: Vec::with_capacity(ch),
            skip: Vec::with_capacity(ch),
            res_scratch,
            acc: vec![0.0; acc_stride * ch],
            acc_stride,
            base: 0,
            center: 0,
            prev_n: 0,
            have_prev: false,
            front_trim,
            total,
            emitted: 0,
            finished: false,
            out: vec![0.0; acc_stride * ch],
            ident,
            setup,
        }
    }

    /// The timeline a decode from the start has just before `entry`'s
    /// packet, the overlap-add emptied: what that packet's predecessor would
    /// have added is missing, but it lies before the packet's centre, which
    /// every seek drops.
    fn restart(&mut self, entry: &Entry) {
        self.have_prev = entry.have_prev;
        self.prev_n = entry.prev_n;
        self.center = entry.center_before;
        self.base = if entry.have_prev {
            entry.center_before
        } else {
            0
        };
        self.emitted = if entry.have_prev {
            let e = entry.center_before.saturating_sub(self.front_trim);
            self.total.map_or(e, |t| e.min(t))
        } else {
            0
        };
        self.acc.fill(0.0);
        self.finished = false;
    }

    /// The next overlap-added block into `out`: how many values it holds,
    /// `None` at the end of the stream.
    fn next_block(
        &mut self,
        reader: &mut PacketReader,
        bytes: &[u8],
    ) -> Result<Option<usize>, CodecError> {
        let mut count;
        loop {
            if self.finished {
                return Ok(None);
            }
            let packet = match reader.next_packet(bytes) {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.finished = true;
                    count = self.flush();
                    break;
                }
                Err(e) => {
                    // A container failure ends playback where it is.
                    self.finished = true;
                    if self.emitted == 0 {
                        return Err(e);
                    }
                    count = self.flush();
                    break;
                }
            };
            let end_of_stream = packet.end_of_stream;
            match self.decode_block(packet.data) {
                Ok(true) => {}
                // Not an audio packet: skip it.
                Ok(false) => continue,
                Err(e) => {
                    // A bad packet mid-stream ends playback there.
                    self.finished = true;
                    if self.emitted == 0 && self.center == 0 {
                        return Err(e);
                    }
                    count = self.flush();
                    break;
                }
            }
            count = self.emit();
            if end_of_stream {
                self.finished = true;
                count += self.flush_into(count);
            }
            if count > 0 || self.finished {
                break;
            }
        }
        Ok((count > 0).then_some(count))
    }

    /// Decode one packet into `self.time` and lap it into the accumulator.
    /// `false` means "not an audio packet".
    fn decode_block(&mut self, packet: &[u8]) -> Result<bool, CodecError> {
        let Some(n) = self.decode_spectra(packet)? else {
            return Ok(false);
        };
        // Block centres are spaced by the average of the two half-sizes, which
        // is what makes mixed long/short blocks line up.
        self.center = if self.have_prev {
            self.center + ((self.prev_n + n) / 4) as u64
        } else {
            (n / 2) as u64
        };
        self.have_prev = true;
        self.prev_n = n;
        self.lap(n);
        Ok(true)
    }

    /// Floor, residue, coupling, IMDCT and window for one packet, leaving
    /// `channels * n` windowed samples in `self.time`. `None` for a packet that
    /// is not audio.
    fn decode_spectra(&mut self, packet: &[u8]) -> Result<Option<usize>, CodecError> {
        let mut r = BitReader::new(packet);
        if r.read(1).ok_or(CodecError::Truncated)? != 0 {
            return Ok(None);
        }
        let mode_bits = ilog(self.setup.modes.len() as i32 - 1);
        let mode_number = r.read(mode_bits).ok_or(CodecError::Truncated)? as usize;
        let mode = self
            .setup
            .modes
            .get(mode_number)
            .ok_or(CodecError::Corrupt("vorbis mode"))?;
        let blockflag = mode.blockflag;
        let n = if blockflag {
            self.ident.blocksize_1
        } else {
            self.ident.blocksize_0
        };
        let (prev_flag, next_flag) = if blockflag {
            (
                r.read_bit().ok_or(CodecError::Truncated)?,
                r.read_bit().ok_or(CodecError::Truncated)?,
            )
        } else {
            (true, true)
        };
        let mapping = self
            .setup
            .mappings
            .get(mode.mapping)
            .ok_or(CodecError::Corrupt("vorbis mode mapping"))?;
        let half = n / 2;
        let ch = self.ident.channels;

        // --- floor ---
        self.curves[..half * ch].fill(0.0);
        for c in 0..ch {
            let submap = mapping.mux[c];
            let fi = mapping.submap_floor[submap];
            let Floor::Type1(f1) = self
                .setup
                .floors
                .get(fi)
                .ok_or(CodecError::Corrupt("floor"))?;
            let y = &mut self.floor_y[c * self.floor_stride..(c + 1) * self.floor_stride];
            self.silent[c] = !f1.decode(&mut r, &self.setup.codebooks, y)?;
            self.no_residue[c] = self.silent[c];
        }
        // Coupling dirties which channels take part in the residue — a silent
        // channel still carries its partner's angle — but NOT which channels
        // are silent: a channel whose floor said nothing is zeroed at the end
        // whatever its partner did. Conflating the two lets a stale floor curve
        // multiply a coupled residue and put a quiet burst where the reference
        // decoder has exact silence.
        for &(m, a) in &mapping.coupling {
            if !self.no_residue[m] || !self.no_residue[a] {
                self.no_residue[m] = false;
                self.no_residue[a] = false;
            }
        }

        // --- residue, per submap ---
        self.spectra[..self.half_stride * ch].fill(0.0);
        for s in 0..mapping.submap_residue.len() {
            self.members.clear();
            self.skip.clear();
            for c in 0..ch {
                if mapping.mux[c] == s {
                    self.members.push(c);
                    self.skip.push(self.no_residue[c]);
                }
            }
            if self.members.is_empty() {
                continue;
            }
            let ri = mapping.submap_residue[s];
            let res = self
                .setup
                .residues
                .get(ri)
                .ok_or(CodecError::Corrupt("residue"))?;
            res.decode(
                &mut r,
                &self.setup.codebooks,
                &mut self.spectra,
                self.half_stride,
                &self.members,
                &self.skip,
                half,
                &mut self.res_scratch,
            )?;
        }

        // --- inverse coupling, in reverse order ---
        for &(m, a) in mapping.coupling.iter().rev() {
            let (mb, ab) = (m * self.half_stride, a * self.half_stride);
            for i in 0..half {
                let mag = self.spectra[mb + i];
                let ang = self.spectra[ab + i];
                let (new_m, new_a) = if mag > 0.0 {
                    if ang > 0.0 {
                        (mag, mag - ang)
                    } else {
                        (mag + ang, mag)
                    }
                } else if ang > 0.0 {
                    (mag, mag + ang)
                } else {
                    (mag - ang, mag)
                };
                self.spectra[mb + i] = new_m;
                self.spectra[ab + i] = new_a;
            }
        }

        // --- floor curves, floor multiply, IMDCT, window ---
        for c in 0..ch {
            let base = c * self.half_stride;
            if self.silent[c] {
                self.spectra[base..base + half].fill(0.0);
                continue;
            }
            let submap = mapping.mux[c];
            let fi = mapping.submap_floor[submap];
            let Floor::Type1(f1) = self
                .setup
                .floors
                .get(fi)
                .ok_or(CodecError::Corrupt("floor"))?;
            let y = &self.floor_y[c * self.floor_stride..(c + 1) * self.floor_stride];
            f1.synthesize(y, &mut self.curves[base..base + half]);
            for i in 0..half {
                self.spectra[base + i] *= self.curves[base + i];
            }
        }

        let win = if blockflag {
            &self.win_long[(prev_flag as usize) | ((next_flag as usize) << 1)]
        } else {
            &self.win_short
        };
        let transform = if blockflag {
            &mut self.mdct_long
        } else {
            &mut self.mdct_short
        };
        for c in 0..ch {
            let sbase = c * self.half_stride;
            let tbase = c * self.time_stride;
            transform.imdct(
                &self.spectra[sbase..sbase + half],
                &mut self.time[tbase..tbase + n],
            );
            for (t, w) in self.time[tbase..tbase + n].iter_mut().zip(win.iter()) {
                *t *= *w;
            }
        }
        Ok(Some(n))
    }

    /// Add the block in `self.time` to the accumulator at its window centre.
    ///
    /// A block's window is centred on `center` and reaches `n/2` either side, so
    /// an early long block can begin before the start of the stream — a
    /// 2048-sample block centred at 832 starts at -192. Those leading samples
    /// lie outside the timeline and are dropped; sliding the block later
    /// instead would corrupt every sample until the centres grow past `n/2`,
    /// which is exactly why files opening `[256, 256, 2048, ...]` used to
    /// decode with a wrong head and a correct body. (The window is zero there
    /// in any case: the lap with the previous block never reaches that far.)
    fn lap(&mut self, n: usize) {
        let ch = self.ident.channels;
        let start = self.center as i64 - (n as i64) / 2;
        let off = start - self.base as i64;
        let skip = if off < 0 { (-off) as usize } else { 0 };
        if skip >= n {
            return;
        }
        let at = (off + skip as i64) as usize;
        let take = (n - skip).min(self.acc_stride.saturating_sub(at));
        for c in 0..ch {
            let src = &self.time[c * self.time_stride + skip..c * self.time_stride + skip + take];
            let dst = &mut self.acc[c * self.acc_stride + at..c * self.acc_stride + at + take];
            for (d, s) in dst.iter_mut().zip(src.iter()) {
                *d += *s;
            }
        }
    }

    /// Hand out everything before the current block's centre, which no later
    /// block can touch, and slide the accumulator up. Returns the number of
    /// values written to `self.out`.
    fn emit(&mut self) -> usize {
        let upto = self.center;
        let count = self.take(upto);
        if let Some(total) = self.total {
            // The stream said how long it is; past that there is nothing to
            // decode, however many packets follow.
            if self.emitted >= total {
                self.finished = true;
            }
        }
        // Slide: the samples before `upto` are spent.
        let shift = (upto - self.base) as usize;
        if shift > 0 {
            let ch = self.ident.channels;
            for c in 0..ch {
                let base = c * self.acc_stride;
                if shift < self.acc_stride {
                    self.acc
                        .copy_within(base + shift..base + self.acc_stride, base);
                }
                let keep = self.acc_stride.saturating_sub(shift);
                self.acc[base + keep..base + self.acc_stride].fill(0.0);
            }
            self.base = upto;
        }
        count
    }

    /// At the end of the stream the tail past the last centre is real audio up
    /// to the granule the final page claims.
    fn flush(&mut self) -> usize {
        self.flush_into(0)
    }

    fn flush_into(&mut self, at: usize) -> usize {
        let Some(total) = self.total else {
            return 0;
        };
        if total <= self.emitted {
            return 0;
        }
        let upto = self.base + self.acc_stride as u64;
        let upto = upto.min(self.center + (self.prev_n / 2) as u64);
        self.take_into(upto, at)
    }

    fn take(&mut self, upto: u64) -> usize {
        self.take_into(upto, 0)
    }

    /// Interleave `[max(base, front_trim), upto)` into `self.out` at `at`,
    /// stopping at the frame count the stream claims.
    fn take_into(&mut self, upto: u64, at: usize) -> usize {
        let trim = self.front_trim;
        let from = self.base.max(trim);
        if upto <= from {
            return 0;
        }
        let mut frames = (upto - from) as usize;
        if let Some(total) = self.total {
            frames = frames.min(total.saturating_sub(self.emitted) as usize);
        }
        let ch = self.ident.channels;
        let offset = (from - self.base) as usize;
        if offset >= self.acc_stride {
            return 0;
        }
        frames = frames.min(self.acc_stride - offset);
        if at + frames * ch > self.out.len() {
            return 0;
        }
        for i in 0..frames {
            for c in 0..ch {
                let v = self.acc[c * self.acc_stride + offset + i];
                // A corrupt stream must not put NaN or a huge spike into an
                // audio device.
                let v = if v.is_finite() {
                    v.clamp(-4.0, 4.0)
                } else {
                    0.0
                };
                self.out[at + i * ch + c] = v;
            }
        }
        self.emitted += frames as u64;
        frames * ch
    }
}

/// Block size of an audio packet, from its mode number alone.
fn block_size(packet: &[u8], ident: &Ident, setup: &Setup) -> Option<usize> {
    let mut r = BitReader::new(packet);
    if r.read(1)? != 0 {
        return None;
    }
    let mode_bits = ilog(setup.modes.len() as i32 - 1);
    let mode = setup.modes.get(r.read(mode_bits)? as usize)?;
    Some(if mode.blockflag {
        ident.blocksize_1
    } else {
        ident.blocksize_0
    })
}

#[cfg(test)]
mod tests;
