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
use std::sync::{Condvar, Mutex, mpsc};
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
            decode_delay: None,
        }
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
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StreamError::CellSize { level, world } => write!(
                f,
                "the level's cell size ({level:?}) is not the world's ({world:?})"
            ),
            StreamError::Layouts => f.write_str("the level was baked against other layouts"),
        }
    }
}

impl core::error::Error for StreamError {}

/// A dormant cell's rows: an image of shared pages, or its encoding.
#[derive(Clone)]
enum Rows {
    Image(Arc<Store>),
    Bytes(Arc<Vec<u8>>),
}

impl core::fmt::Debug for Rows {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Rows::Image(image) => write!(f, "Image({} rows)", image.len()),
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
    dormant: Vec<(StreamCell, Dormant)>,
}

impl Streamed {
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
        for (c, d) in &self.dormant {
            cell(enc, *c);
            match &d.rows {
                Some((hash, rows)) => {
                    enc.write_bool(true);
                    enc.write_u64(*hash);
                    if bytes {
                        match rows {
                            Rows::Image(image) => enc.write_bytes(&image.encode_rows()),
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
            dormant,
        })
    }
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

struct Job {
    key: u64,
    source: Source,
    shell: Store,
    delay: Option<Duration>,
}

type Done = Arc<(Mutex<Vec<(u64, Image)>>, Condvar)>;

/// The decode threads.
struct Workers {
    jobs: Option<mpsc::Sender<Job>>,
    done: Done,
    threads: Vec<JoinHandle<()>>,
}

impl Workers {
    fn new(n: usize) -> Workers {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let done: Done = Arc::default();
        let threads = (0..n)
            .map(|_| {
                let (rx, done) = (rx.clone(), done.clone());
                std::thread::spawn(move || {
                    loop {
                        let job = match rx.lock() {
                            Ok(rx) => rx.recv(),
                            Err(_) => return,
                        };
                        let Ok(job) = job else { return };
                        let image = decode(&job.shell, &job.source, job.delay);
                        let (lock, ready) = &*done;
                        if let Ok(mut done) = lock.lock() {
                            done.push((job.key, image));
                        }
                        ready.notify_all();
                    }
                })
            })
            .collect();
        Workers {
            jobs: Some(tx),
            done,
            threads,
        }
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.jobs = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// The world's side of a streaming level: the level, its decoded images
/// and the decode threads. Nothing here is part of a revision.
pub(crate) struct Streamer {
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
    /// The world's registry its images were last checked against.
    registry: usize,
}

impl Streamer {
    /// The image cell `cell` comes back from: its dormant rows, else its
    /// bake.
    fn source(&self, state: &Streamed, cell: StreamCell) -> Option<Found> {
        let i = *self.cells.get(&cell)?;
        if let Some((hash, rows)) = state.dormant_of(cell).and_then(|d| d.rows.as_ref()) {
            return Some(match rows {
                Rows::Image(store) => Found::Kept(store.clone()),
                Rows::Bytes(b) => Found::Decode(*hash, Source::Bytes(b.clone())),
            });
        }
        let image = &self.level.cells[i].image;
        Some(Found::Decode(
            image.hash,
            Source::Baked(self.level.clone(), i),
        ))
    }

    /// Takes in the images the workers finished.
    fn collect(&mut self) {
        let Some(w) = &self.workers else { return };
        let Ok(mut done) = w.done.0.lock() else {
            return;
        };
        for (key, image) in done.drain(..) {
            self.inflight.remove(&key);
            self.images.insert(key, image);
        }
    }

    /// Starts decoding `source` as `key`, unless it is decoded or under way.
    fn prefetch(&mut self, key: u64, source: Source, shell: impl FnOnce() -> Store) {
        if self.images.contains_key(&key) || self.inflight.contains(&key) {
            return;
        }
        let Some(jobs) = self.workers.as_ref().and_then(|w| w.jobs.as_ref()) else {
            return;
        };
        let job = Job {
            key,
            source,
            shell: shell(),
            delay: self.config.decode_delay,
        };
        if jobs.send(job).is_ok() {
            self.inflight.insert(key);
        }
    }

    /// The decoded image `key`: kept, waited for, or decoded now.
    fn take(&mut self, key: u64, source: &Source, shell: impl FnOnce() -> Store) -> Image {
        self.collect();
        if let Some(image) = self.images.get(&key) {
            return image.clone();
        }
        self.stalls += 1;
        if self.inflight.contains(&key)
            && let Some(w) = &self.workers
        {
            let (lock, ready) = &*w.done;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                for (k, image) in done.drain(..) {
                    self.inflight.remove(&k);
                    self.images.insert(k, image);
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
        if level.layouts != self.store.borrow().layouts_hash() {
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
            registry: 0,
        };
        // A revision restored from another peer or a snapshot names the
        // static cells it had resident: the world holds them all.
        for data in &streamer.statics {
            if !data.boxes.is_empty() {
                self.hold_static(data.clone());
            }
        }
        *self.stream.borrow_mut() = Some(streamer);
        let tick = self.tick.get();
        self.store.borrow_mut().insert_resource(Streamed {
            level: level.hash(),
            anchor: anchor.to_array(),
            ..Streamed::default()
        });
        // The entities of no cell are always resident.
        if let Some(i) = level.cells.iter().position(|c| c.cell.is_none()) {
            let source = Source::Baked(level.clone(), i);
            let image = decode(&self.store.borrow().shell(), &source, None);
            self.store.borrow_mut().splice(&image);
        }
        self.stream_step(tick, true);
        // Loading the start is no stall of a tick.
        if let Some(st) = self.stream.borrow_mut().as_mut() {
            st.stalls = 0;
        }
        Ok(())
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
            .map(|(_, rows)| match rows {
                Rows::Image(image) => image.bytes(),
                Rows::Bytes(b) => b.len(),
            })
            .sum();
        Some(StreamStats {
            resident: state.resident.len(),
            pending: state.pending.len(),
            dormant: state.dormant.len(),
            dormant_bytes,
            stalls: st.stalls,
            stream_bytes: st.stream_bytes,
            images: st.images.len(),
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
        let Some(mut state) = self.store.borrow().resource::<Streamed>().cloned() else {
            return;
        };
        if state.level != st.level.hash() {
            return;
        }
        {
            let mut store = self.store.borrow_mut();
            let at = Stamp::commit(tick, 0).max(store.stamp());
            store.set_stamp(at);
        }
        let before = state.clone();
        st.collect();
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
        for cell in due {
            self.splice_cell(st, &mut state, cell);
        }

        let mut foci: Vec<[f32; 2]> = self
            .tagged(st.config.focus)
            .into_iter()
            .filter_map(|id| self.position(id))
            .map(|p| [p.x, p.z])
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
        for cell in leaving {
            self.unload_cell(st, &mut state, cell);
        }
        state.pending.retain(|&(c, _)| st.nearest(c, &foci) <= keep);
        for cell in st.near(&foci, radius) {
            let known = state.resident.binary_search(&cell).is_ok()
                || state.pending.iter().any(|&(c, _)| c == cell);
            if known {
                continue;
            }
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
        let ahead = st.near(&foci, st.config.prefetch);
        for &cell in ahead.iter().chain(state.pending.iter().map(|(c, _)| c)) {
            if let Some(Found::Decode(key, source)) = st.source(&state, cell) {
                st.prefetch(key, source, || self.store.borrow().shell());
            }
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
        st.images.retain(|key, _| wanted.contains(key));
        let encoded = encode_dormant(st, &mut state, &foci);

        if encoded || state != before {
            self.store.borrow_mut().insert_resource(state);
        }
    }

    /// Splices cell `cell`'s image, and makes its static cell resident.
    fn splice_cell(&self, st: &mut Streamer, state: &mut Streamed, cell: StreamCell) {
        state.pending.retain(|&(c, _)| c != cell);
        let Some(found) = st.source(state, cell) else {
            return;
        };
        let image = match found {
            Found::Kept(image) => image,
            Found::Decode(key, source) => st.take(key, &source, || self.store.borrow().shell()),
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
        self.store.borrow_mut().splice(&image);
        st.stream_bytes += image.bytes() as u64;
        let i = st.cells[&cell];
        let removed = state
            .dormant_of(cell)
            .map(|d| d.removed.clone())
            .unwrap_or_default();
        if !st.statics[i].boxes.is_empty() {
            let key = Some(cell);
            self.load_static(key, st.statics[i].clone());
            if !removed.is_empty() {
                self.write_static_cells(|cells| {
                    if let Ok(c) = cells.at(key) {
                        cells.0[c].removed = removed;
                    }
                });
            }
        }
        state.dormant.retain(|&(c, _)| c != cell);
        if let Err(at) = state.resident.binary_search(&cell) {
            state.resident.insert(at, cell);
        }
    }

    /// Takes cell `cell`'s rows and static cell out, keeping what changed
    /// of them as a dormant cell.
    fn unload_cell(&self, st: &mut Streamer, state: &mut Streamed, cell: StreamCell) {
        let region = RegionGrid::region(cell.0, cell.1);
        let image = self.store.borrow_mut().take_rows(Some(region));
        let key = Some(cell);
        let removed = self.removed_of(key);
        self.unload_static(key);
        let i = st.cells[&cell];
        let hash = image.hash();
        let rows =
            (hash != st.level.cells[i].image.hash).then(|| (hash, Rows::Image(Arc::new(image))));
        state.resident.retain(|&c| c != cell);
        state.dormant.retain(|&(c, _)| c != cell);
        if rows.is_some() || !removed.is_empty() {
            let at = state.dormant.partition_point(|&(c, _)| c < cell);
            state.dormant.insert(at, (cell, Dormant { rows, removed }));
        }
    }
}

/// Encodes the dormant images past the budget, the farthest first: the
/// same content, held smaller. Whether it encoded any.
fn encode_dormant(st: &Streamer, state: &mut Streamed, foci: &[[f32; 2]]) -> bool {
    let held = |d: &Dormant| match &d.rows {
        Some((_, Rows::Image(image))) => image.bytes(),
        _ => 0,
    };
    let mut total: usize = state.dormant.iter().map(|(_, d)| held(d)).sum();
    if total <= st.config.dormant_bytes {
        return false;
    }
    let mut order: Vec<usize> = (0..state.dormant.len()).collect();
    let far = |i: usize| st.nearest(state.dormant[i].0, foci);
    order.sort_by(|&a, &b| far(b).total_cmp(&far(a)));
    for i in order {
        if total <= st.config.dormant_bytes {
            break;
        }
        let d = &mut state.dormant[i].1;
        let bytes = held(d);
        if let Some((_, rows)) = &mut d.rows
            && let Rows::Image(image) = rows
        {
            let encoded = image.encode_rows();
            *rows = Rows::Bytes(Arc::new(encoded));
            total -= bytes;
        }
    }
    true
}
