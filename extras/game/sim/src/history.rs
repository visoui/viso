//! The dev runtime's recent past: a ring of snapshots a few ticks apart over
//! a window of ticks, and the input every tick in it read, so that after a
//! logic reload the game can go back and run that stretch again on the new
//! code ([`Scheduler::replay_from`](super::Scheduler::replay_from)).

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::fmt;

use crate::{EntityId, Transform};

use super::snapshot::{GameSnapshot, Restored};
use super::tape::{InputTape, Recorder};

/// The window a dev scheduler keeps by default: the last 10 seconds.
pub const DEFAULT_HISTORY_SECONDS: u32 = 10;

/// The memory a history holds at most by default, beyond the live world.
pub const DEFAULT_HISTORY_BYTES: usize = 256 << 20;

/// The widest gap thinning leaves between two snapshots, in snapshot
/// intervals; past it the oldest snapshot goes instead.
const THIN_GAP: u64 = 8;

/// The snapshots a scheduler keeps of its recent ticks and their input.
#[derive(Debug)]
pub(super) struct History {
    /// The ticks of the past it can go back over.
    window: u64,
    /// The ticks between snapshots.
    every: u64,
    /// By ascending tick, each at a tick boundary.
    snapshots: VecDeque<GameSnapshot>,
    /// Per snapshot, the bytes it holds that the next newer one does not
    /// share; the newest's against the world when the next was taken, 0 until
    /// then.
    own: VecDeque<usize>,
    /// The most the snapshots may hold beyond the live world.
    cap: usize,
    /// The input of every tick from the oldest snapshot on.
    input: Recorder,
    /// The last snapshot let go of, which the next one is taken into.
    spare: Option<GameSnapshot>,
    /// What an editor placed while the game stood still, by the tick it
    /// stood at, oldest first: a replay places each again when it reaches
    /// its tick, so a reload does not undo it.
    edits: Vec<(u64, EntityId, Transform)>,
}

impl History {
    /// A history of `window` ticks, a snapshot every `every`, recording
    /// input into `input`.
    pub(super) fn new(window: u64, every: u64, input: Recorder) -> History {
        History {
            window,
            every: every.max(1),
            snapshots: VecDeque::new(),
            own: VecDeque::new(),
            cap: DEFAULT_HISTORY_BYTES,
            input,
            edits: Vec::new(),
            spare: None,
        }
    }

    /// Caps the bytes the snapshots hold, thinning them at once if over.
    pub(super) fn set_cap(&mut self, bytes: usize) {
        self.cap = bytes;
        self.fit();
    }

    /// The cap on the bytes the snapshots hold.
    pub(super) fn cap(&self) -> usize {
        self.cap
    }

    /// The bytes the snapshots hold beyond the newest one, as of the last
    /// push: the pages each holds that the next does not share, and its
    /// engine state when the next's is another.
    pub(super) fn bytes(&self) -> usize {
        self.own.iter().sum()
    }

    /// Whether the boundary before tick `tick` takes a snapshot.
    pub(super) fn due(&self, tick: u64) -> bool {
        tick.is_multiple_of(self.every) && self.snapshots.back().is_none_or(|s| s.tick < tick)
    }

    /// Keeps `snapshot`, taken before tick `tick`, and forgets what lies
    /// before the window.
    pub(super) fn push(&mut self, snapshot: GameSnapshot) {
        let tick = snapshot.tick;
        if let (Some(last), Some(own)) = (self.snapshots.back(), self.own.back_mut()) {
            *own = held(last, &snapshot);
        }
        self.snapshots.push_back(snapshot);
        self.own.push_back(0);
        let edge = tick.saturating_sub(self.window);
        // The oldest kept snapshot is the last at or before the window's edge.
        while self.snapshots.get(1).is_some_and(|s| s.tick <= edge) {
            self.spare = self.snapshots.pop_front();
            self.own.pop_front();
        }
        self.fit();
        if let Some(oldest) = self.snapshots.front() {
            self.input.forget_before(oldest.tick);
            let oldest = oldest.tick;
            self.edits.retain(|&(tick, ..)| tick >= oldest);
        }
    }

    /// Keeps that an editor placed `id` at `transform` at tick `tick`.
    pub(super) fn record_edit(&mut self, tick: u64, id: EntityId, transform: Transform) {
        self.edits.push((tick, id, transform));
    }

    /// What an editor placed at tick `tick`, in order.
    pub(super) fn edits_at(&self, tick: u64) -> impl Iterator<Item = (EntityId, Transform)> + '_ {
        self.edits
            .iter()
            .filter(move |&&(at, ..)| at == tick)
            .map(|&(_, id, t)| (id, t))
    }

    /// Brings the snapshots under the cap: first thins them, dropping the
    /// snapshot whose neighbours lie closest together (the older of equals)
    /// while that leaves no gap wider than [`THIN_GAP`] intervals, then drops
    /// the oldest. The newest is always kept.
    fn fit(&mut self) {
        while self.bytes() > self.cap && self.snapshots.len() > 1 {
            let widest = THIN_GAP * self.every;
            let thin = (1..self.snapshots.len().saturating_sub(1))
                .map(|i| (self.snapshots[i + 1].tick - self.snapshots[i - 1].tick, i))
                .filter(|&(gap, _)| gap <= widest)
                .min();
            match thin {
                Some((_, i)) => {
                    self.spare = self.snapshots.remove(i);
                    self.own.remove(i);
                    self.own[i - 1] = held(&self.snapshots[i - 1], &self.snapshots[i]);
                }
                None => {
                    self.spare = self.snapshots.pop_front();
                    self.own.pop_front();
                }
            }
        }
    }

    /// The snapshot to take the next one into, if one was let go of.
    pub(super) fn take_spare(&mut self) -> Option<GameSnapshot> {
        self.spare.take()
    }

    /// The input recorder.
    pub(super) fn input_mut(&mut self) -> &mut Recorder {
        &mut self.input
    }

    /// Forgets the snapshots and input from tick `tick` on, as a rewound or
    /// restored game runs them again.
    pub(super) fn rewind(&mut self, tick: u64) {
        while self.snapshots.back().is_some_and(|s| s.tick >= tick) {
            self.snapshots.pop_back();
            self.own.pop_back();
        }
        if let Some(own) = self.own.back_mut() {
            *own = 0;
        }
        self.input.rewind(tick);
    }

    /// Forgets everything, recording into `input` from now on, as a new run
    /// starts.
    pub(super) fn restart(&mut self, input: Recorder) {
        self.snapshots.clear();
        self.own.clear();
        self.edits.clear();
        self.input = input;
    }

    /// The latest snapshot at or before tick `tick`.
    pub(super) fn before(&self, tick: u64) -> Option<&GameSnapshot> {
        self.snapshots.iter().rev().find(|s| s.tick <= tick)
    }

    /// The tick of the oldest snapshot, the earliest a replay can start at.
    pub(super) fn oldest(&self) -> Option<u64> {
        self.snapshots.front().map(|s| s.tick)
    }

    /// The snapshots kept.
    pub(super) fn len(&self) -> usize {
        self.snapshots.len()
    }

    /// The input recorded so far, of a run on build `build`.
    pub(super) fn tape(&self, build: u64) -> InputTape {
        self.input.tape(build)
    }
}

/// The bytes `older` holds that `newer` does not share.
fn held(older: &GameSnapshot, newer: &GameSnapshot) -> usize {
    let physics = match (&older.physics, &newer.physics) {
        (Some(a), Some(b)) if a.shares(b) => 0,
        (Some(a), _) => a.size(),
        (None, _) => 0,
    };
    older.world.unshared_bytes(&newer.world) + physics
}

/// What [`Scheduler::replay_from`](super::Scheduler::replay_from) did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replayed {
    /// The tick of the snapshot it went back to, at or before the asked one.
    pub from: u64,
    /// The ticks it ran again, back up to the tick it left.
    pub ticks: u64,
    /// What restoring the snapshot did with its states.
    pub restored: Restored,
}

/// Why a replay did not run; the game is left as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayError {
    /// The scheduler keeps no history ([`keep_history`](super::Scheduler::keep_history)).
    NoHistory,
    /// The tick lies before the oldest snapshot kept, which is `oldest`
    /// (`None` before the first tick boundary).
    Forgotten { oldest: Option<u64> },
    /// The tick has not run yet.
    Ahead,
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::NoHistory => f.write_str("the game keeps no history"),
            ReplayError::Forgotten { oldest: Some(t) } => {
                write!(f, "the history goes back to tick {t}")
            }
            ReplayError::Forgotten { oldest: None } => f.write_str("the history is empty"),
            ReplayError::Ahead => f.write_str("the tick has not run yet"),
        }
    }
}

impl core::error::Error for ReplayError {}
