//! Streaming a baked [`Level`]: its cells become resident around the
//! focus entities and go dormant behind them, decided by the simulation.
//!
//! At tick `T` the streaming step finds each cell within `radius` of a focus
//! (an entity of the focus tag, else the anchor point) that is neither
//! resident nor pending, and makes it pending until `T + lead`. At the start
//! of that tick its image is spliced into the store (new ids in the image's
//! table and row order, its pages shared into empty tables) and its static
//! cell made resident. The decode runs ahead on worker threads, for every
//! cell within `prefetch`; a splice whose decode is not done waits for it
//! (a stall, counted) and so never changes what the tick does. Which cells
//! are resident, pending and dormant is the [`Streamed`] resource, part of
//! the revision: a rollback past a splice splices again from the image the
//! streamer kept, or decodes it again.
//!
//! A resident cell farther than `radius + margin` from every focus unloads:
//! its region's rows are taken out ([`Store::take_rows`]) and its static
//! cell dropped. A cell unloaded as it was baked leaves nothing; one that
//! changed stays dormant, its rows as an image (shared pages, or encoded
//! once the dormant images pass `dormant_bytes`) and its removed static
//! boxes, and comes back as it went. Dormant cells are hashed by their
//! images' content hashes.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;
use std::sync::{Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use viso_ende::{Decoder, Encoder};

use super::{GameWorld, Removed, Tag, Vec3};
use crate::level::{Level, StaticCell};
use crate::storage::{Hasher, RegionGrid, Resource, Stamp, Store};

/// A cell of the level's grid.
pub type StreamCell = (i32, i32);

/// How a level streams.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamConfig {
    /// A cell whose square comes within this many metres of a focus is
    /// resident.
    pub radius: f32,
    /// How much farther than `radius` every focus is before a resident cell
    /// unloads, in metres.
    pub margin: f32,
    /// Cells within this many metres of a focus are decoded ahead.
    pub prefetch: f32,
    /// The ticks from the decision to load a cell to its splice; at least 1.
    pub lead: u32,
    /// The threads decoding images; with none, a splice decodes its image
    /// itself.
    pub decode_threads: usize,
    /// The tag of the entities the cells stream around.
    pub focus: Tag,
    /// The dormant images kept as pages, in bytes; past it they are
    /// encoded.
    pub dormant_bytes: usize,
    /// The cells resident or pending at most, the nearest kept; `None`
    /// for no bound.
    pub resident_cells: Option<u32>,
    /// A wait before each decode: a slow decode, for tests.
    pub decode_delay: Option<Duration>,
}

impl StreamConfig {
    /// For cells of `size` metres: resident within two cells, unloaded half
    /// a cell past that, decoded within four; spliced 6 ticks after the
    /// decision, by two decode threads, around the entities of tag 0 (the
    /// default `player`); 64 MB of dormant pages.
    pub fn for_cells(size: f32) -> StreamConfig {
        StreamConfig {
            radius: 2.0 * size,
            margin: 0.5 * size,
            prefetch: 4.0 * size,
            lead: 6,
            decode_threads: 2,
            focus: Tag(0),
            dormant_bytes: 64 << 20,
            resident_cells: None,
            decode_delay: None,
        }
    }

    /// For `module`'s cells and `[world]` budgets: [`for_cells`](Self::for_cells)
    /// with what the budgets set; `None` without a cell size.
    pub fn for_module(module: &viso_behavior::Module) -> Option<StreamConfig> {
        let size = module.cell_size()?.get();
        let b = module.budget();
        let d = StreamConfig::for_cells(size);
        Some(StreamConfig {
            prefetch: b.prefetch_radius.map_or(d.prefetch, |r| r as f32),
            lead: b.stream_lead.unwrap_or(d.lead).max(1),
            decode_threads: b.decode_threads.map_or(d.decode_threads, |n| n as usize),
            dormant_bytes: b.dormant_bytes.map_or(d.dormant_bytes, |n| {
                usize::try_from(n).unwrap_or(usize::MAX)
            }),
            resident_cells: b.resident_cells.or(d.resident_cells),
            ..d
        })
    }
}

/// Why a level does not stream into a world.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamError {
    /// The level was baked for another cell size, or the world has none.
    CellSize {
        level: Option<f32>,
        world: Option<f32>,
    },
    /// The level was baked against other component layouts.
    Layouts,
    /// No level streams to reload.
    NotStreaming,
    /// The reloaded level's entities of no cell changed: they are spliced
    /// once, as the game starts, so only a world rebuild replaces them.
    Unplaced,
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StreamError::CellSize { level, world } => write!(
                f,
                "the level's cell size ({level:?}) is not the world's ({world:?})"
            ),
            StreamError::Layouts => f.write_str("the level was baked against other layouts"),
            StreamError::NotStreaming => f.write_str("no level streams"),
            StreamError::Unplaced => f.write_str(
                "the level's entities of no cell changed: a world rebuild replaces them",
            ),
        }
    }
}

impl core::error::Error for StreamError {}

/// A dormant cell's rows: an image of shared pages and the bytes they
/// take, or its encoding.
#[derive(Clone)]
enum Rows {
    Image(Arc<Store>, usize),
    Bytes(Arc<Vec<u8>>),
}

impl Rows {
    fn image(image: Store) -> Rows {
        let bytes = image.bytes();
        Rows::Image(Arc::new(image), bytes)
    }

    /// The bytes it holds.
    fn bytes(&self) -> usize {
        match self {
            Rows::Image(_, bytes) => *bytes,
            Rows::Bytes(b) => b.len(),
        }
    }
}

impl core::fmt::Debug for Rows {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Rows::Image(image, _) => write!(f, "Image({} rows)", image.len()),
            Rows::Bytes(b) => write!(f, "Bytes({})", b.len()),
        }
    }
}

/// What a dormant cell keeps: its rows when they are not as baked, by the
/// image's content hash, and its removed static boxes.
#[derive(Debug, Clone)]
struct Dormant {
    rows: Option<(u64, Rows)>,
    removed: Removed,
}

impl PartialEq for Dormant {
    fn eq(&self, other: &Dormant) -> bool {
        self.rows.as_ref().map(|r| r.0) == other.rows.as_ref().map(|r| r.0)
            && self.removed == other.removed
    }
}

/// A level's streaming state in a revision: the level, the anchor, and its
/// resident, pending and dormant cells, each by cell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Streamed {
    /// The level's hash; 0 when none streams.
    level: u64,
    anchor: [f32; 3],
    resident: Vec<StreamCell>,
    pending: Vec<(StreamCell, u64)>,
    /// Shared until a change: a tick that changes none copies none.
    dormant: Arc<Vec<(StreamCell, Dormant)>>,
}

impl Streamed {
    /// Becomes a copy of `from`, keeping its lists' storage.
    fn copy_from(&mut self, from: &Streamed) {
        self.level = from.level;
        self.anchor = from.anchor;
        self.resident.clone_from(&from.resident);
        self.pending.clone_from(&from.pending);
        self.dormant = from.dormant.clone();
    }

    /// The resident cells, by cell.
    pub fn resident(&self) -> &[StreamCell] {
        &self.resident
    }

    /// The pending cells, by cell, each with the tick it splices at.
    pub fn pending(&self) -> &[(StreamCell, u64)] {
        &self.pending
    }

    /// The dormant cells, by cell.
    pub fn dormant(&self) -> impl Iterator<Item = StreamCell> + '_ {
        self.dormant.iter().map(|&(c, _)| c)
    }

    /// Drops dormant cell `cell`'s changes, if it has any.
    fn forget_dormant(&mut self, cell: StreamCell) {
        if let Ok(at) = self.dormant.binary_search_by_key(&cell, |&(c, _)| c) {
            Arc::make_mut(&mut self.dormant).remove(at);
        }
    }

    fn dormant_of(&self, cell: StreamCell) -> Option<&Dormant> {
        let at = self.dormant.binary_search_by_key(&cell, |&(c, _)| c).ok()?;
        Some(&self.dormant[at].1)
    }

    fn write(&self, enc: &mut Encoder, bytes: bool) {
        let cell = |enc: &mut Encoder, (x, z): StreamCell| {
            enc.write_varint_signed(i64::from(x));
            enc.write_varint_signed(i64::from(z));
        };
        enc.write_u64(self.level);
        self.anchor.iter().for_each(|&v| enc.write_f32(v));
        enc.write_varint(self.resident.len() as u64);
        self.resident.iter().for_each(|&c| cell(enc, c));
        enc.write_varint(self.pending.len() as u64);
        for &(c, due) in &self.pending {
            cell(enc, c);
            enc.write_varint(due);
        }
        enc.write_varint(self.dormant.len() as u64);
        for (c, d) in self.dormant.iter() {
            cell(enc, *c);
            match &d.rows {
                Some((hash, rows)) => {
                    enc.write_bool(true);
                    enc.write_u64(*hash);
                    if bytes {
                        match rows {
                            Rows::Image(image, _) => enc.write_bytes(&image.encode_rows()),
                            Rows::Bytes(b) => enc.write_bytes(b),
                        }
                    }
                }
                None => enc.write_bool(false),
            }
            d.removed.write(enc);
        }
    }
}

impl Resource for Streamed {
    const NAME: &'static str = "viso::game::Streamed";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        if self.level == 0 {
            return false;
        }
        let mut enc = Encoder::appending(core::mem::take(out));
        self.write(&mut enc, true);
        *out = enc.into_bytes();
        true
    }

    fn digest(&self) -> Option<u64> {
        if self.level == 0 {
            return None;
        }
        // The images by their content hashes: O(cells).
        let mut enc = Encoder::new();
        self.write(&mut enc, false);
        let mut h = Hasher::new(0x7374_7265_616d_6564);
        h.bytes(enc.as_bytes());
        Some(h.finish())
    }

    fn load(bytes: &[u8]) -> Option<Streamed> {
        let mut dec = Decoder::new(bytes);
        let cell = |dec: &mut Decoder<'_>| -> Option<StreamCell> {
            let x = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
            let z = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
            Some((x, z))
        };
        let level = dec.read_u64().ok()?;
        let mut anchor = [0.0; 3];
        for v in &mut anchor {
            *v = dec.read_f32().ok()?;
        }
        let n = dec.read_count(1 << 24).ok()?;
        let resident = (0..n).map(|_| cell(&mut dec)).collect::<Option<Vec<_>>>()?;
        let n = dec.read_count(1 << 24).ok()?;
        let mut pending = Vec::with_capacity(n);
        for _ in 0..n {
            pending.push((cell(&mut dec)?, dec.read_varint().ok()?));
        }
        let n = dec.read_count(1 << 24).ok()?;
        let mut dormant = Vec::with_capacity(n);
        for _ in 0..n {
            let c = cell(&mut dec)?;
            let rows = match dec.read_bool().ok()? {
                true => {
                    let hash = dec.read_u64().ok()?;
                    let b = dec.read_bytes().ok()?.to_vec();
                    Some((hash, Rows::Bytes(Arc::new(b))))
                }
                false => None,
            };
            let removed = Removed::read(&mut dec)?;
            dormant.push((c, Dormant { rows, removed }));
        }
        dec.finish().ok()?;
        let sorted = resident.windows(2).all(|w| w[0] < w[1])
            && pending.windows(2).all(|w| w[0].0 < w[1].0)
            && dormant.windows(2).all(|w| w[0].0 < w[1].0);
        (level != 0 && sorted).then_some(Streamed {
            level,
            anchor,
            resident,
            pending,
            dormant: Arc::new(dormant),
        })
    }
}

/// A streaming level's cells by state, each list by cell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamCells {
    pub resident: Vec<StreamCell>,
    pub pending: Vec<StreamCell>,
    pub dormant: Vec<StreamCell>,
}

/// What streaming has done, for counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamStats {
    pub resident: usize,
    pub pending: usize,
    pub dormant: usize,
    /// The bytes the dormant cells hold, as pages and encoded.
    pub dormant_bytes: usize,
    /// The splices that waited for their decode.
    pub stalls: u64,
    /// The image bytes spliced.
    pub stream_bytes: u64,
    /// The decoded images the streamer holds.
    pub images: usize,
    /// The world is of a bake the streamer does not know (a restore of a
    /// world streamed from another level): nothing streams until a
    /// `stream_level` of it.
    pub stopped: bool,
}

/// What [`GameWorld::reload_level`] did, each list by cell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelReload {
    /// The resident cells spliced again from the new bake.
    pub respliced: Vec<StreamCell>,
    /// The dormant cells whose changes were dropped.
    pub dropped: Vec<StreamCell>,
    /// The resident cells the new bake no longer has, taken out.
    pub removed: Vec<StreamCell>,
}

/// A cell's image: kept as pages, or to decode, by its content hash.
enum Found {
    Kept(Image),
    Decode(u64, Source),
}

/// A decoded image.
type Image = Arc<Store>;

/// Where an image's bytes are.
#[derive(Clone)]
enum Source {
    Baked(Arc<Level>, usize),
    Bytes(Arc<Vec<u8>>),
}

impl Source {
    fn bytes(&self) -> &[u8] {
        match self {
            Source::Baked(level, i) => &level.cells[*i].image.bytes,
            Source::Bytes(b) => b,
        }
    }
}

fn decode(shell: &Store, source: &Source, delay: Option<Duration>) -> Image {
    if let Some(delay) = delay {
        std::thread::sleep(delay);
    }
    // A level checked against the build's layouts decodes; were it not to,
    // the cell would hold no rows.
    let store = shell
        .restore(source.bytes())
        .map_or_else(|_| shell.shell(), |(s, _)| s);
    // Hashed here, off the simulation thread: the pages a splice shares
    // keep their cached hashes, and the world's next hash reads them.
    store.hash();
    Arc::new(store)
}

/// What a worker does: decodes a cell's image, or encodes a dormant one.
enum Job {
    Decode {
        key: u64,
        source: Source,
        shell: Box<Store>,
        delay: Option<Duration>,
    },
    Encode {
        key: u64,
        image: Image,
    },
}

/// What a worker did.
enum Finished {
    Decoded(u64, Image),
    Encoded(u64, Arc<Vec<u8>>),
}

type Done = Arc<(Mutex<Vec<Finished>>, Condvar)>;

impl Job {
    fn key(&self) -> u64 {
        match self {
            Job::Decode { key, .. } | Job::Encode { key, .. } => *key,
        }
    }

    /// Which job it is: its kind and key. A decode and an encode of the
    /// same content are two jobs.
    fn id(&self) -> (bool, u64) {
        (matches!(self, Job::Encode { .. }), self.key())
    }
}

/// The jobs waiting for a worker, each with its rank: the least goes
/// first, and the streamer ranks them again, or takes them back, each step.
#[derive(Default)]
struct Queue {
    jobs: Vec<(u32, Job)>,
    closed: bool,
}

type Jobs = Arc<(Mutex<Queue>, Condvar)>;

/// The rank of an encoding: after every decode.
const ENCODE_RANK: u32 = u32::MAX;

/// The decode threads.
struct Workers {
    jobs: Jobs,
    done: Done,
    threads: Vec<JoinHandle<()>>,
}

impl Workers {
    fn new(n: usize) -> Workers {
        let jobs: Jobs = Arc::default();
        let done: Done = Arc::default();
        let threads = (0..n)
            .map(|_| {
                let (jobs, done) = (jobs.clone(), done.clone());
                std::thread::spawn(move || {
                    while let Some(job) = next_job(&jobs) {
                        let finished = match job {
                            Job::Decode {
                                key,
                                source,
                                shell,
                                delay,
                            } => Finished::Decoded(key, decode(&shell, &source, delay)),
                            Job::Encode { key, image } => {
                                Finished::Encoded(key, Arc::new(image.encode_rows()))
                            }
                        };
                        let (lock, ready) = &*done;
                        if let Ok(mut done) = lock.lock() {
                            done.push(finished);
                        }
                        ready.notify_all();
                    }
                })
            })
            .collect();
        Workers {
            jobs,
            done,
            threads,
        }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.jobs.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `job` at `rank`, or ranks it anew if it waits already.
    fn submit(&self, rank: u32, job: Job) {
        let mut q = self.queue();
        let id = job.id();
        match q.jobs.iter_mut().find(|(_, j)| j.id() == id) {
            Some(waiting) => waiting.0 = rank,
            None => q.jobs.push((rank, job)),
        }
        drop(q);
        self.jobs.1.notify_one();
    }

    /// Ranks the waiting decodes by `rank`, taking back those it gives none;
    /// returns their keys.
    fn rerank(&self, rank: impl Fn(u64) -> Option<u32>) -> Vec<u64> {
        let mut q = self.queue();
        let mut dropped = Vec::new();
        q.jobs.retain_mut(|(r, job)| {
            if matches!(job, Job::Encode { .. }) {
                return true;
            }
            match rank(job.key()) {
                Some(n) => {
                    *r = n;
                    true
                }
                None => {
                    dropped.push(job.key());
                    false
                }
            }
        });
        dropped
    }

    /// Takes decode `key` back if no worker started it.
    fn unqueue(&self, key: u64) -> Option<Job> {
        let mut q = self.queue();
        let at = q.jobs.iter().position(|(_, j)| j.id() == (false, key))?;
        Some(q.jobs.swap_remove(at).1)
    }
}

/// The least-ranked waiting job, waiting for one; `None` once closed.
fn next_job(jobs: &Jobs) -> Option<Job> {
    let (lock, ready) = &**jobs;
    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(at) = (0..q.jobs.len()).min_by_key(|&i| q.jobs[i].0) {
            return Some(q.jobs.swap_remove(at).1);
        }
        if q.closed {
            return None;
        }
        q = ready.wait(q).unwrap_or_else(|e| e.into_inner());
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        {
            let mut q = self.queue();
            q.closed = true;
            q.jobs.clear();
        }
        self.jobs.1.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// The world's side of a streaming level: the level, its decoded images
/// and the decode threads. Nothing here is part of a revision.
pub(crate) struct Streamer {
    /// What a step works on: the world's `Streamed` copied in, its lists'
    /// storage kept from step to step.
    scratch: Streamed,
    level: Arc<Level>,
    config: StreamConfig,
    size: f32,
    cells: BTreeMap<StreamCell, usize>,
    statics: Vec<Arc<StaticCell>>,
    images: BTreeMap<u64, Image>,
    inflight: BTreeSet<u64>,
    workers: Option<Workers>,
    stalls: u64,
    stream_bytes: u64,
    /// The dormant images the workers are encoding, by content hash.
    encoding: BTreeSet<u64>,
    /// Their encodings, until a step puts them in place.
    encoded: BTreeMap<u64, Arc<Vec<u8>>>,
    /// The images spliced at a tick a rollback may still run again, each
    /// with that tick: kept until the session confirms past it.
    spliced: Vec<(u64, u64)>,
    /// The world's registry its images were last checked against.
    registry: usize,
    /// The bakes it streamed before, the latest last: what a rollback to
    /// before a reload finds its world of.
    earlier: Vec<Arc<Level>>,
    /// The world is of a bake it does not stream: nothing streams.
    stopped: bool,
}

/// The earlier bakes a streamer keeps.
const EARLIER_LEVELS: usize = 4;

impl Streamer {
    /// The image cell `cell` comes back from: its dormant rows, else its
    /// bake.
    fn source(&self, state: &Streamed, cell: StreamCell) -> Option<Found> {
        let i = *self.cells.get(&cell)?;
        if let Some((hash, rows)) = state.dormant_of(cell).and_then(|d| d.rows.as_ref()) {
            return Some(match rows {
                Rows::Image(store, _) => Found::Kept(store.clone()),
                Rows::Bytes(b) => Found::Decode(*hash, Source::Bytes(b.clone())),
            });
        }
        let image = &self.level.cells[i].image;
        Some(Found::Decode(
            image.hash,
            Source::Baked(self.level.clone(), i),
        ))
    }

    /// Takes in what the workers finished.
    fn collect(&mut self) {
        let Some(w) = &self.workers else { return };
        let done = match w.done.0.lock() {
            Ok(mut done) => core::mem::take(&mut *done),
            Err(_) => return,
        };
        for finished in done {
            self.absorb(finished);
        }
    }

    fn absorb(&mut self, finished: Finished) {
        match finished {
            Finished::Decoded(key, image) => {
                self.inflight.remove(&key);
                self.images.insert(key, image);
            }
            Finished::Encoded(key, bytes) => {
                self.encoding.remove(&key);
                self.encoded.insert(key, bytes);
            }
        }
    }

    /// Hands dormant image `image`, of content hash `key`, to the workers
    /// to encode; true when they have it, or did it already.
    fn encode(&mut self, key: u64, image: &Image) -> bool {
        if self.encoding.contains(&key) || self.encoded.contains_key(&key) {
            return true;
        }
        let Some(workers) = &self.workers else {
            return false;
        };
        let job = Job::Encode {
            key,
            image: image.clone(),
        };
        workers.submit(ENCODE_RANK, job);
        self.encoding.insert(key);
        true
    }

    /// Puts the encodings the workers finished in place of their dormant
    /// images: the same content, so no part of the hash changes. Whether
    /// it put any.
    fn place_encoded(&mut self, state: &mut Streamed) -> bool {
        if self.encoded.is_empty() {
            return false;
        }
        let mut placed = false;
        for (_, d) in Arc::make_mut(&mut state.dormant) {
            if let Some((hash, rows @ Rows::Image(..))) = &mut d.rows
                && let Some(bytes) = self.encoded.get(hash)
            {
                *rows = Rows::Bytes(bytes.clone());
                placed = true;
            }
        }
        // What the state no longer holds as an image is not needed.
        self.encoded.clear();
        placed
    }

    /// Starts decoding `source` as `key` at `rank`, unless it is decoded or
    /// under way.
    fn prefetch(&mut self, key: u64, rank: u32, source: Source, shell: impl FnOnce() -> Store) {
        if self.images.contains_key(&key) || self.inflight.contains(&key) {
            return;
        }
        let Some(workers) = &self.workers else {
            return;
        };
        let job = Job::Decode {
            key,
            source,
            shell: Box::new(shell()),
            delay: self.config.decode_delay,
        };
        workers.submit(rank, job);
        self.inflight.insert(key);
    }

    /// Ranks the waiting decodes anew, those `ranks` holds no more taken
    /// back: a far cell's decode never delays a near one's.
    fn rerank(&mut self, ranks: &BTreeMap<u64, u32>) {
        let Some(workers) = self.workers.as_ref().filter(|_| !self.inflight.is_empty()) else {
            return;
        };
        for key in workers.rerank(|k| ranks.get(&k).copied()) {
            self.inflight.remove(&key);
        }
    }

    /// The decoded image `key`: kept, waited for, or decoded now.
    fn take(&mut self, key: u64, source: &Source, shell: impl FnOnce() -> Store) -> Image {
        self.collect();
        if let Some(image) = self.images.get(&key) {
            return image.clone();
        }
        self.stalls += 1;
        // Not started: decoded here rather than waited for.
        if let Some(w) = &self.workers
            && w.unqueue(key).is_some()
        {
            self.inflight.remove(&key);
        }
        if self.inflight.contains(&key)
            && let Some(w) = &self.workers
        {
            let shared = w.done.clone();
            let (lock, ready) = &*shared;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                for finished in core::mem::take(&mut *done) {
                    self.absorb(finished);
                }
                if let Some(image) = self.images.get(&key) {
                    return image.clone();
                }
                done = ready.wait(done).unwrap_or_else(|e| e.into_inner());
            }
        }
        let image = decode(&shell(), source, self.config.decode_delay);
        self.images.insert(key, image.clone());
        image
    }

    /// How far the point `(x, z)` is from cell `cell`'s square.
    fn distance(&self, cell: StreamCell, x: f32, z: f32) -> f32 {
        let axis = |v: f32, c: i32| {
            let low = c as f32 * self.size;
            (low - v).max(v - (low + self.size)).max(0.0)
        };
        let (dx, dz) = (axis(x, cell.0), axis(z, cell.1));
        (dx * dx + dz * dz).sqrt()
    }

    /// How far the nearest focus is from `cell`.
    fn nearest(&self, cell: StreamCell, foci: &[[f32; 2]]) -> f32 {
        foci.iter()
            .map(|&[x, z]| self.distance(cell, x, z))
            .fold(f32::INFINITY, f32::min)
    }

    /// The level's cells within `reach` of a focus, by cell.
    fn near(&self, foci: &[[f32; 2]], reach: f32) -> BTreeSet<StreamCell> {
        let mut out = BTreeSet::new();
        for &[x, z] in foci {
            let (x0, z0) = RegionGrid::cell_at(self.size, x - reach, z - reach);
            let (x1, z1) = RegionGrid::cell_at(self.size, x + reach, z + reach);
            for cx in x0..=x1 {
                for cz in z0..=z1 {
                    let c = (cx, cz);
                    if self.cells.contains_key(&c) && self.distance(c, x, z) <= reach {
                        out.insert(c);
                    }
                }
            }
        }
        out
    }
}

impl GameWorld {
    /// Streams `level` into the world from now on, around the entities of
    /// the config's focus tag, or the point `anchor` while none is: the
    /// level's entities without a cell and the cells within `radius` of the
    /// foci are spliced now, the rest as the foci move. Between ticks, once
    /// as a game starts: every peer of a session does it alike.
    ///
    /// # Errors
    ///
    /// When the level was baked for another cell size or other layouts.
    pub fn stream_level(
        &self,
        level: Arc<Level>,
        config: StreamConfig,
        anchor: Vec3,
    ) -> Result<(), StreamError> {
        let world = self.cell_size.get();
        let size = match (level.cell_size, world) {
            (Some(l), Some(w)) if l == w => l,
            (level, world) => return Err(StreamError::CellSize { level, world }),
        };
        if level.layouts != self.layouts_hash() {
            return Err(StreamError::Layouts);
        }
        let config = StreamConfig {
            lead: config.lead.max(1),
            ..config
        };
        let workers = (config.decode_threads > 0).then(|| Workers::new(config.decode_threads));
        let streamer = Streamer {
            cells: level
                .cells
                .iter()
                .enumerate()
                .filter_map(|(i, c)| Some((c.cell?, i)))
                .collect(),
            statics: level
                .cells
                .iter()
                .map(|c| Arc::new(c.statics.clone()))
                .collect(),
            level: level.clone(),
            config,
            size,
            images: BTreeMap::new(),
            inflight: BTreeSet::new(),
            workers,
            stalls: 0,
            stream_bytes: 0,
            encoding: BTreeSet::new(),
            encoded: BTreeMap::new(),
            spliced: Vec::new(),
            registry: 0,
            earlier: Vec::new(),
            stopped: false,
            scratch: Streamed::default(),
        };
        // A revision restored from another peer or a snapshot names the
        // static cells it had resident: the world holds them all.
        for data in &streamer.statics {
            if !data.is_empty() {
                self.hold_static(data.clone());
            }
        }
        *self.stream.borrow_mut() = Some(streamer);
        let tick = self.tick.get();
        // In the level's coordinates, which an origin moved off.
        let anchor = (anchor + self.origin()).to_array();
        self.store.borrow_mut().insert_resource(Streamed {
            level: level.hash(),
            anchor,
            ..Streamed::default()
        });
        // The entities of no cell are always resident.
        if let Some(i) = level.cells.iter().position(|c| c.cell.is_none()) {
            let source = Source::Baked(level.clone(), i);
            let image = decode(&self.store.borrow().shell(), &source, None);
            self.splice_level_image(&image);
        }
        self.stream_step(tick, true);
        // Loading the start is no stall of a tick.
        if let Some(st) = self.stream.borrow_mut().as_mut() {
            st.stalls = 0;
        }
        Ok(())
    }

    /// Streams `level`, a new bake of the streaming one, from now on, between
    /// ticks: each resident cell whose bake changed is taken out and spliced
    /// again from the new bake (its changes since dropped), each dormant
    /// one's changes are dropped, and a cell the new bake no longer has is
    /// taken out. Unchanged cells, and pending ones, carry on.
    ///
    /// # Errors
    ///
    /// When nothing streams, the bake is for another cell size, or it
    /// changes what only a world rebuild can (the layouts, the entities of
    /// no cell): the world is left as it was.
    pub fn reload_level(&self, level: Arc<Level>) -> Result<LevelReload, StreamError> {
        let mut stream = self.stream.borrow_mut();
        let st = stream.as_mut().ok_or(StreamError::NotStreaming)?;
        if level.cell_size != st.level.cell_size {
            return Err(StreamError::CellSize {
                level: level.cell_size,
                world: self.cell_size.get(),
            });
        }
        if level.layouts != self.layouts_hash() {
            return Err(StreamError::Layouts);
        }
        let unplaced = |l: &Level| l.cells.iter().find(|c| c.cell.is_none()).map(|c| c.hash);
        if unplaced(&level) != unplaced(&st.level) {
            return Err(StreamError::Unplaced);
        }
        let Some(mut state) = self.store.borrow().resource::<Streamed>().cloned() else {
            return Err(StreamError::NotStreaming);
        };
        let old = core::mem::replace(&mut st.level, level.clone());
        st.cells = level
            .cells
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((c.cell?, i)))
            .collect();
        st.statics = level
            .cells
            .iter()
            .map(|c| Arc::new(c.statics.clone()))
            .collect();
        // A rollback to before now finds the world of this bake.
        st.earlier.retain(|l| l.hash() != old.hash());
        st.earlier.push(old.clone());
        if st.earlier.len() > EARLIER_LEVELS {
            st.earlier.remove(0);
        }
        let report = self.relevel(st, &mut state, &old);
        self.store.borrow_mut().insert_resource(state);
        Ok(report)
    }

    /// Brings `state`, a world of the bake `old`, to the streaming one:
    /// each resident cell whose bake changed taken out and spliced again,
    /// the changes of each dormant one dropped, a cell the bake no longer
    /// has taken out.
    fn relevel(&self, st: &mut Streamer, state: &mut Streamed, old: &Level) -> LevelReload {
        let level = st.level.clone();
        let old_cells: BTreeMap<StreamCell, usize> = old
            .cells
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((c.cell?, i)))
            .collect();
        let new_cells = st.cells.clone();
        let changed = |cell: StreamCell| match (old_cells.get(&cell), new_cells.get(&cell)) {
            (Some(&a), Some(&b)) => old.cells[a].hash != level.cells[b].hash,
            _ => true,
        };
        let mut report = LevelReload::default();
        for cell in state.resident.clone() {
            if !changed(cell) {
                continue;
            }
            self.unload_cell_with(state, cell, old, &old_cells);
            state.forget_dormant(cell);
            if new_cells.contains_key(&cell) {
                self.splice_cell(st, state, cell);
                report.respliced.push(cell);
            } else {
                report.removed.push(cell);
            }
        }
        let before = state.dormant.len();
        Arc::make_mut(&mut state.dormant).retain(|&(c, _)| {
            let drop = changed(c);
            if drop {
                report.dropped.push(c);
            }
            !drop
        });
        debug_assert_eq!(before, state.dormant.len() + report.dropped.len());
        state.pending.retain(|&(c, _)| new_cells.contains_key(&c));
        for data in &st.statics {
            if !data.is_empty() {
                self.hold_static(data.clone());
            }
        }
        state.level = level.hash();
        report
    }

    /// The world's cells for the counters: streamed, else its regions.
    pub(crate) fn cell_counts(&self) -> crate::CellCounts {
        let store = self.store.borrow();
        let activities = store.resource::<crate::storage::Activities>();
        let (mut regions, mut active) = (0, 0);
        for r in store.regions_with_rows().filter(|&r| r != 0) {
            regions += 1;
            if activities.is_none_or(|a| a.of(r) == crate::storage::Activity::Active) {
                active += 1;
            }
        }
        drop(store);
        let stats = self.stream_stats();
        crate::CellCounts {
            resident: stats.map_or(regions, |s| s.resident),
            active,
            dormant: stats.map_or(0, |s| s.dormant),
            stream_stalls: stats.map_or(0, |s| s.stalls),
            stream_bytes: stats.map_or(0, |s| s.stream_bytes),
            dormant_bytes: stats.map_or(0, |s| s.dormant_bytes),
        }
    }

    /// The streaming level's cell size and its cells by state, resident,
    /// pending and dormant, each list by cell; `None` when none streams.
    pub fn stream_cells(&self) -> Option<(f32, StreamCells)> {
        let stream = self.stream.borrow();
        let size = stream.as_ref()?.level.cell_size?;
        let store = self.store.borrow();
        let state = store.resource::<Streamed>()?;
        Some((
            size,
            StreamCells {
                resident: state.resident.clone(),
                pending: state.pending.iter().map(|&(c, _)| c).collect(),
                dormant: state.dormant().collect(),
            },
        ))
    }

    /// The streaming level's counters; `None` when none streams.
    pub fn stream_stats(&self) -> Option<StreamStats> {
        let stream = self.stream.borrow();
        let st = stream.as_ref()?;
        let store = self.store.borrow();
        let state = store.resource::<Streamed>()?;
        let dormant_bytes = state
            .dormant
            .iter()
            .filter_map(|(_, d)| d.rows.as_ref())
            .map(|(_, rows)| rows.bytes())
            .sum();
        Some(StreamStats {
            resident: state.resident.len(),
            pending: state.pending.len(),
            dormant: state.dormant.len(),
            dormant_bytes,
            stalls: st.stalls,
            stream_bytes: st.stream_bytes,
            images: st.images.len(),
            stopped: st.stopped,
        })
    }

    /// The streaming step of tick `tick`, before its first phase.
    pub(crate) fn stream_tick(&self, tick: u64) {
        self.stream_step(tick, false);
    }

    /// Splices the cells due at `tick`, unloads the ones every focus left,
    /// and makes pending the ones a focus came near, or splices them at
    /// once when `now`.
    fn stream_step(&self, tick: u64, now: bool) {
        let mut stream = self.stream.borrow_mut();
        let Some(st) = stream.as_mut() else { return };
        let mut state = core::mem::take(&mut st.scratch);
        match self.store.borrow().resource::<Streamed>() {
            Some(from) => state.copy_from(from),
            None => {
                st.scratch = state;
                return;
            }
        }
        let relevelled = state.level != st.level.hash();
        if relevelled {
            // A world of an earlier bake (a rollback to before a reload of
            // the level) is brought to this one, as the reload brought it;
            // one of a bake it never streamed stops streaming, told.
            let Some(old) = st.earlier.iter().find(|l| l.hash() == state.level).cloned() else {
                st.stopped = true;
                return;
            };
            self.relevel(st, &mut state, &old);
        }
        st.stopped = false;
        {
            let mut store = self.store.borrow_mut();
            let at = Stamp::commit(tick, 0).max(store.stamp());
            store.set_stamp(at);
        }
        st.collect();
        let mut changed = st.place_encoded(&mut state) | relevelled;
        {
            // The world's layouts changed (a reset, a restore across
            // builds): the images that no longer fit go.
            let store = self.store.borrow();
            let registry = Arc::as_ptr(&store.registry) as usize;
            if registry != st.registry {
                st.images.retain(|_, image| store.fits(image));
                st.registry = registry;
            }
        }

        let due: Vec<StreamCell> = state
            .pending
            .iter()
            .filter(|&&(_, d)| d <= tick)
            .map(|&(c, _)| c)
            .collect();
        changed |= !due.is_empty();
        for cell in due {
            self.splice_cell(st, &mut state, cell);
        }

        // The foci in the level's coordinates.
        let origin = self.origin();
        let mut foci: Vec<[f32; 2]> = self
            .tagged(st.config.focus)
            .into_iter()
            .filter_map(|id| self.position(id))
            .map(|p| [p.x + origin.x, p.z + origin.z])
            .collect();
        if foci.is_empty() {
            foci.push([state.anchor[0], state.anchor[2]]);
        }
        let (radius, keep) = (st.config.radius, st.config.radius + st.config.margin);
        let leaving: Vec<StreamCell> = state
            .resident
            .iter()
            .copied()
            .filter(|&c| st.nearest(c, &foci) > keep)
            .collect();
        changed |= !leaving.is_empty();
        for cell in leaving {
            self.unload_cell(st, &mut state, cell);
        }
        let pending = state.pending.len();
        state.pending.retain(|&(c, _)| st.nearest(c, &foci) <= keep);
        changed |= state.pending.len() != pending;
        let near = st.near(&foci, radius);
        // Within `resident_cells`, the nearest cells held, resident or
        // pending, ties by cell: the farther ones go, and no farther one
        // comes. A resident cell counts `margin` nearer, so two cells about
        // as far do not trade places tick by tick.
        let held: Option<BTreeSet<StreamCell>> = st.config.resident_cells.map(|n| {
            let mut all: Vec<(f32, StreamCell)> = state
                .resident
                .iter()
                .copied()
                .chain(state.pending.iter().map(|&(c, _)| c))
                .chain(near.iter().copied())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|c| {
                    let held = state.resident.binary_search(&c).is_ok();
                    let margin = if held { st.config.margin } else { 0.0 };
                    (st.nearest(c, &foci) - margin, c)
                })
                .collect();
            all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            all.into_iter().take(n as usize).map(|(_, c)| c).collect()
        });
        if let Some(held) = &held {
            let over: Vec<StreamCell> = state
                .resident
                .iter()
                .copied()
                .filter(|c| !held.contains(c))
                .collect();
            changed |= !over.is_empty();
            for cell in over {
                self.unload_cell(st, &mut state, cell);
            }
            let pending = state.pending.len();
            state.pending.retain(|(c, _)| held.contains(c));
            changed |= state.pending.len() != pending;
        }
        for cell in near {
            let known = state.resident.binary_search(&cell).is_ok()
                || state.pending.iter().any(|&(c, _)| c == cell);
            if known || held.as_ref().is_some_and(|h| !h.contains(&cell)) {
                continue;
            }
            changed = true;
            if now {
                self.splice_cell(st, &mut state, cell);
            } else {
                let at = state.pending.partition_point(|&(c, _)| c < cell);
                state
                    .pending
                    .insert(at, (cell, tick + u64::from(st.config.lead)));
            }
        }

        // What the decoders do next, and what the streamer keeps: no part
        // of the revision.
        // The pending cells first, by when they splice; then the cells
        // ahead, nearest first.
        let ahead = st.near(&foci, st.config.prefetch);
        let mut ranks: BTreeMap<u64, u32> = BTreeMap::new();
        let mut wanted_now = Vec::new();
        for &(cell, due) in &state.pending {
            if let Some(Found::Decode(key, source)) = st.source(&state, cell)
                && !st.images.contains_key(&key)
            {
                let rank = due.saturating_sub(tick).min(1 << 16) as u32;
                ranks.insert(key, rank);
                wanted_now.push((key, rank, source));
            }
        }
        for &cell in &ahead {
            if let Some(Found::Decode(key, source)) = st.source(&state, cell)
                && !st.images.contains_key(&key)
                && !ranks.contains_key(&key)
            {
                let metres = st.nearest(cell, &foci).max(0.0);
                let rank = (1 << 17) + (metres * 10.0).min(1e9) as u32;
                ranks.insert(key, rank);
                wanted_now.push((key, rank, source));
            }
        }
        st.rerank(&ranks);
        for (key, rank, source) in wanted_now {
            st.prefetch(key, rank, source, || self.store.borrow().shell());
        }
        let wanted: BTreeSet<u64> = st
            .near(&foci, st.config.prefetch + st.config.margin)
            .into_iter()
            .chain(state.pending.iter().map(|&(c, _)| c))
            .filter_map(|c| match st.source(&state, c)? {
                Found::Decode(key, _) => Some(key),
                Found::Kept(_) => None,
            })
            .collect();
        // A spliced image stays until no rollback can splice it again.
        let confirmed = self.settled(tick);
        st.spliced.retain(|&(t, _)| t > confirmed);
        let spliced: BTreeSet<u64> = st.spliced.iter().map(|&(_, k)| k).collect();
        st.images
            .retain(|key, _| wanted.contains(key) || spliced.contains(key));
        changed |= encode_dormant(st, &mut state, &foci);

        if changed {
            self.store.borrow_mut().insert_resource(state);
        } else {
            st.scratch = state;
        }
    }

    /// Splices `image`, of the level's coordinates, into the world's: moved
    /// by the origin.
    fn splice_level_image(&self, image: &Store) {
        let o = self.origin_cells();
        if o == (0, 0) {
            self.store.borrow_mut().splice(image);
            return;
        }
        let mut moved = image.clone();
        super::origin::shift_rows(&mut moved, -self.origin());
        self.store
            .borrow_mut()
            .splice_mapped(&moved, &|r| super::origin::region_after(r, o));
    }

    /// Splices cell `cell`'s image, and makes its static cell resident.
    fn splice_cell(&self, st: &mut Streamer, state: &mut Streamed, cell: StreamCell) {
        state.pending.retain(|&(c, _)| c != cell);
        let Some(found) = st.source(state, cell) else {
            return;
        };
        let image = match found {
            Found::Kept(image) => image,
            Found::Decode(key, source) => {
                let image = st.take(key, &source, || self.store.borrow().shell());
                st.spliced.push((self.tick.get(), key));
                image
            }
        };
        // An image decoded, or a dormant cell kept, under the layouts of
        // another build (a reset or a restore across builds) is decoded
        // again under these: the bytes migrate by field name.
        let image = if self.store.borrow().fits(&image) {
            image
        } else {
            let bytes = Source::Bytes(Arc::new(image.encode_rows()));
            decode(&self.store.borrow().shell(), &bytes, None)
        };
        self.splice_level_image(&image);
        st.stream_bytes += image.bytes() as u64;
        let i = st.cells[&cell];
        let removed = state
            .dormant_of(cell)
            .map(|d| d.removed.clone())
            .unwrap_or_default();
        if !st.statics[i].is_empty() {
            let o = self.origin_cells();
            let key = Some((cell.0 - o.0, cell.1 - o.1));
            if o == (0, 0) {
                self.load_static(key, st.statics[i].clone());
                self.offer_nav(key, &st.level.cells[i].nav);
            } else {
                // Its tiles were baked where it stood: the server builds
                // them where it stands now.
                let by = (-self.origin()).to_array();
                self.load_static(key, Arc::new(st.statics[i].shifted(by)));
            }
            if !removed.is_empty() {
                self.write_static_cells(|cells| {
                    if let Ok(c) = cells.at(key) {
                        cells.0[c].removed = removed;
                    }
                });
            }
        }
        state.forget_dormant(cell);
        if let Err(at) = state.resident.binary_search(&cell) {
            state.resident.insert(at, cell);
        }
    }

    /// Takes cell `cell`'s rows and static cell out, keeping what changed
    /// of them as a dormant cell.
    fn unload_cell(&self, st: &mut Streamer, state: &mut Streamed, cell: StreamCell) {
        self.unload_cell_with(state, cell, &st.level, &st.cells);
    }

    /// [`unload_cell`](Self::unload_cell), its rows compared with the bake
    /// of `level` whose cells are `cells`.
    fn unload_cell_with(
        &self,
        state: &mut Streamed,
        cell: StreamCell,
        level: &Level,
        cells: &BTreeMap<StreamCell, usize>,
    ) {
        let o = self.origin_cells();
        let region = RegionGrid::region(cell.0 - o.0, cell.1 - o.1);
        let mut image = self.store.borrow_mut().take_rows(Some(region));
        if o != (0, 0) {
            // Back in the level's coordinates, as its bake is.
            super::origin::shift_rows(&mut image, self.origin());
            image = image.relabelled(&|r| super::origin::region_after(r, (-o.0, -o.1)));
        }
        let key = Some((cell.0 - o.0, cell.1 - o.1));
        let removed = self.removed_of(key);
        self.unload_static(key);
        self.withdraw_nav(key);
        let hash = image.hash();
        let baked = cells.get(&cell).map(|&i| level.cells[i].image.hash);
        let rows = (Some(hash) != baked).then(|| (hash, Rows::image(image)));
        state.resident.retain(|&c| c != cell);
        state.forget_dormant(cell);
        if rows.is_some() || !removed.is_empty() {
            let at = state.dormant.partition_point(|&(c, _)| c < cell);
            Arc::make_mut(&mut state.dormant).insert(at, (cell, Dormant { rows, removed }));
        }
    }
}

/// Encodes the dormant images past the budget, the farthest first: the
/// same content, held smaller. The budget counts what they hold, as pages
/// and encoded. With decode threads the encoding is theirs, and comes back
/// at a later tick ([`Streamer::collect`]); without, it is done here.
/// Whether it changed any.
fn encode_dormant(st: &mut Streamer, state: &mut Streamed, foci: &[[f32; 2]]) -> bool {
    let held = |d: &Dormant| d.rows.as_ref().map_or(0, |(_, r)| r.bytes());
    let mut total: usize = state.dormant.iter().map(|(_, d)| held(d)).sum();
    if total <= st.config.dormant_bytes {
        return false;
    }
    let mut order: Vec<usize> = (0..state.dormant.len())
        .filter(|&i| matches!(state.dormant[i].1.rows, Some((_, Rows::Image(..)))))
        .collect();
    let far = |i: usize| st.nearest(state.dormant[i].0, foci);
    order.sort_by(|&a, &b| far(b).total_cmp(&far(a)));
    let mut changed = false;
    for i in order {
        if total <= st.config.dormant_bytes {
            break;
        }
        let Some((hash, Rows::Image(image, bytes))) = &state.dormant[i].1.rows else {
            continue;
        };
        let (hash, bytes) = (*hash, *bytes);
        if st.encode(hash, image) {
            // Under way: counted as encoded, a fraction of its pages.
            total -= bytes;
            continue;
        }
        let encoded = image.encode_rows();
        total -= bytes;
        total += encoded.len();
        Arc::make_mut(&mut state.dormant)[i].1.rows = Some((hash, Rows::Bytes(Arc::new(encoded))));
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_job(key: u64) -> Job {
        Job::Decode {
            key,
            source: Source::Bytes(Arc::new(Vec::new())),
            shell: Box::new(Store::new()),
            delay: None,
        }
    }

    #[test]
    fn workers_take_the_least_ranked_job_first_and_drop_the_unwanted() {
        // No threads: the queue alone.
        let workers = Workers::new(0);
        workers.submit(5, decode_job(1));
        workers.submit(1, decode_job(2));
        workers.submit(3, decode_job(3));
        workers.submit(
            ENCODE_RANK,
            Job::Encode {
                key: 9,
                image: Arc::new(Store::new()),
            },
        );
        // Ranked anew: 1 nearest, 2 no longer wanted.
        let dropped = workers.rerank(|k| match k {
            1 => Some(0),
            3 => Some(4),
            _ => None,
        });
        assert_eq!(dropped, [2]);
        assert!(workers.unqueue(3).is_some());
        let order: Vec<u64> = core::iter::from_fn(|| {
            let mut q = workers.queue();
            let at = (0..q.jobs.len()).min_by_key(|&i| q.jobs[i].0)?;
            Some(q.jobs.swap_remove(at).1.key())
        })
        .collect();
        assert_eq!(order, [1, 9]);
    }

    #[test]
    fn a_decode_and_an_encode_of_one_content_are_two_jobs() {
        let workers = Workers::new(0);
        workers.submit(
            ENCODE_RANK,
            Job::Encode {
                key: 7,
                image: Arc::new(Store::new()),
            },
        );
        workers.submit(2, decode_job(7));
        assert_eq!(workers.queue().jobs.len(), 2);
        assert!(matches!(workers.unqueue(7), Some(Job::Decode { .. })));
        assert!(workers.unqueue(7).is_none(), "the encode stays queued");
        assert_eq!(workers.queue().jobs.len(), 1);
    }
}
