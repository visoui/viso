//! The tick profiler: while on, each tick records how long its phases, its
//! `.vs` hooks, its Rust systems and their batches took, and on which
//! thread; off, a tick reads one flag per span and records nothing.
//!
//! A tick's spans are kept as a [`TickSample`]; the samples since the last
//! [`take`](Profiler::take) come back as a [`TickProfile`], their names
//! interned once. What a tool does with them — a summary per system, a
//! Chrome trace beside the UI frames — is its own.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

/// The most ticks a profile keeps before the oldest go.
pub const MAX_TICKS: usize = 1 << 14;

/// The thread a tick runs on; a Rust system on a worker names the worker,
/// from 1.
pub const TICK_THREAD: u32 = 0;

/// A stretch of a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickSpan {
    /// Its name, in the profile's names.
    pub name: u32,
    /// What it is.
    pub kind: SpanKind,
    /// When it began, in nanoseconds after its tick did.
    pub start: u64,
    pub nanos: u64,
    /// The thread it ran on: [`TICK_THREAD`], or a worker from 1.
    pub thread: u32,
}

/// What a span times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SpanKind {
    /// A phase of the tick, or the step, propagation or regrouping in it.
    Phase = 0,
    /// A `.vs` system's hook.
    System = 1,
    /// A Rust system.
    Rust = 2,
    /// A batch of Rust systems run side by side.
    Batch = 3,
}

impl SpanKind {
    pub const ALL: [SpanKind; 4] = [Self::Phase, Self::System, Self::Rust, Self::Batch];

    /// The kind a wire byte names.
    pub fn from_u8(byte: u8) -> Option<SpanKind> {
        Self::ALL.into_iter().find(|k| *k as u8 == byte)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Phase => "phase",
            Self::System => "system",
            Self::Rust => "rust",
            Self::Batch => "batch",
        }
    }
}

/// One tick.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickSample {
    pub tick: u64,
    /// When it began, in nanoseconds after profiling did.
    pub at: u64,
    pub nanos: u64,
    pub spans: Vec<TickSpan>,
}

/// The ticks profiled, and the names their spans use.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickProfile {
    pub names: Vec<String>,
    pub ticks: Vec<TickSample>,
    /// Ticks recorded past [`MAX_TICKS`] and dropped, the oldest first.
    pub dropped: u64,
}

impl TickProfile {
    /// Adds `other`'s ticks after these, their names mapped into these.
    pub fn append(&mut self, other: TickProfile) {
        let map: Vec<u32> = other
            .names
            .iter()
            .map(|name| intern_into(&mut self.names, name))
            .collect();
        for mut tick in other.ticks {
            for span in &mut tick.spans {
                span.name = map[span.name as usize];
            }
            self.ticks.push(tick);
        }
        self.dropped += other.dropped;
    }

    /// Each name's time over the ticks: its spans' nanoseconds summed per
    /// tick, in order of first appearance; a tick that did not run it spent
    /// nothing. `game.system_us` is the systems' last tick of it.
    pub fn per_name(&self, kind: SpanKind) -> Vec<(&str, Vec<u64>)> {
        let mut at: BTreeMap<u32, usize> = BTreeMap::new();
        let mut out: Vec<(&str, Vec<u64>)> = Vec::new();
        for (t, tick) in self.ticks.iter().enumerate() {
            for span in tick.spans.iter().filter(|s| s.kind == kind) {
                let i = *at.entry(span.name).or_insert_with(|| {
                    out.push((&self.names[span.name as usize], Vec::new()));
                    out.len() - 1
                });
                let nanos = &mut out[i].1;
                nanos.resize(self.ticks.len(), 0);
                nanos[t] += span.nanos;
            }
        }
        for (_, nanos) in &mut out {
            nanos.resize(self.ticks.len(), 0);
        }
        out
    }
}

fn intern_into(names: &mut Vec<String>, name: &str) -> u32 {
    match names.iter().position(|n| n == name) {
        Some(at) => at as u32,
        None => {
            names.push(name.into());
            (names.len() - 1) as u32
        }
    }
}

/// A clock in nanoseconds since profiling began.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Epoch(std::time::Instant);

#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
impl Epoch {
    fn new() -> Epoch {
        Epoch(std::time::Instant::now())
    }

    pub(crate) fn now(self) -> u64 {
        u64::try_from(self.0.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    pub(crate) fn origin(self) -> std::time::Instant {
        self.0
    }
}

/// Without a clock nothing is timed: every span takes 0.
#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Epoch;

#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
impl Epoch {
    fn new() -> Epoch {
        Epoch
    }

    pub(crate) fn now(self) -> u64 {
        0
    }
}

/// What a scheduler profiles with, while on.
#[derive(Debug)]
pub(crate) struct Profiler {
    pub(crate) epoch: Epoch,
    names: Vec<String>,
    index: BTreeMap<String, u32>,
    ticks: VecDeque<TickSample>,
    dropped: u64,
    /// The tick being recorded.
    current: TickSample,
}

impl Profiler {
    pub(crate) fn new() -> Profiler {
        Profiler {
            epoch: Epoch::new(),
            names: Vec::new(),
            index: BTreeMap::new(),
            ticks: VecDeque::new(),
            dropped: 0,
            current: TickSample::default(),
        }
    }

    /// The id of `name`.
    pub(crate) fn intern(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.index.get(name) {
            return id;
        }
        let id = self.names.len() as u32;
        self.names.push(name.into());
        self.index.insert(name.into(), id);
        id
    }

    /// Begins tick `tick` now.
    pub(crate) fn begin(&mut self, tick: u64) {
        self.current.tick = tick;
        self.current.at = self.epoch.now();
        self.current.nanos = 0;
        self.current.spans.clear();
    }

    /// Records a span that began at `start` (since profiling began) and ends
    /// now.
    pub(crate) fn span(&mut self, name: u32, kind: SpanKind, start: u64, thread: u32) {
        let now = self.epoch.now();
        self.span_at(name, kind, start, now.saturating_sub(start), thread);
    }

    /// Records a span of `nanos` that began at `start`.
    pub(crate) fn span_at(
        &mut self,
        name: u32,
        kind: SpanKind,
        start: u64,
        nanos: u64,
        thread: u32,
    ) {
        let start = start.saturating_sub(self.current.at);
        self.current.spans.push(TickSpan {
            name,
            kind,
            start,
            nanos,
            thread,
        });
    }

    /// Ends the tick begun last, keeping it.
    pub(crate) fn end(&mut self) {
        self.current.nanos = self.epoch.now().saturating_sub(self.current.at);
        if self.ticks.len() >= MAX_TICKS {
            self.ticks.pop_front();
            self.dropped += 1;
        }
        let spans = Vec::with_capacity(self.current.spans.len());
        let done = core::mem::replace(
            &mut self.current,
            TickSample {
                spans,
                ..TickSample::default()
            },
        );
        self.ticks.push_back(done);
    }

    /// The ticks recorded since the last call, and every name.
    pub(crate) fn take(&mut self) -> TickProfile {
        TickProfile {
            names: self.names.clone(),
            ticks: core::mem::take(&mut self.ticks).into(),
            dropped: core::mem::take(&mut self.dropped),
        }
    }

    /// The last tick recorded, if one was and was not taken.
    pub(crate) fn last(&self) -> Option<&TickSample> {
        self.ticks.back()
    }

    pub(crate) fn name(&self, id: u32) -> &str {
        &self.names[id as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_its_room_the_oldest_ticks_go_and_are_counted() {
        let mut profiler = Profiler::new();
        let name = profiler.intern("fixed_update");
        for tick in 0..MAX_TICKS as u64 + 3 {
            profiler.begin(tick);
            profiler.span_at(name, SpanKind::Phase, profiler.current.at, 0, TICK_THREAD);
            profiler.end();
        }
        assert_eq!(profiler.last().map(|t| t.tick), Some(MAX_TICKS as u64 + 2));
        let profile = profiler.take();
        assert_eq!(profile.ticks.len(), MAX_TICKS);
        assert_eq!((profile.ticks[0].tick, profile.dropped), (3, 3));
        assert!(profiler.take().ticks.is_empty());
    }

    #[test]
    fn an_appended_profile_maps_its_names_into_these() {
        let mut a = Profiler::new();
        let x = a.intern("x");
        a.begin(0);
        a.span_at(x, SpanKind::System, 0, 5, TICK_THREAD);
        a.end();
        let mut b = Profiler::new();
        let (y, x2) = (b.intern("y"), b.intern("x"));
        b.begin(1);
        b.span_at(y, SpanKind::System, 0, 1, TICK_THREAD);
        b.span_at(x2, SpanKind::System, 0, 2, TICK_THREAD);
        b.end();
        let mut profile = a.take();
        profile.append(b.take());
        assert_eq!(profile.names, ["x", "y"]);
        assert_eq!(
            profile.per_name(SpanKind::System),
            [("x", vec![5, 2]), ("y", vec![0, 1])]
        );
    }
}
