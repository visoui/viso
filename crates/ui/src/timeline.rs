//! Timelines: keyframe tracks on many nodes under one playhead.
//!
//! A [`Timeline`] lays [`Keyframes`] tracks out in time — each on its own
//! node, at its own offset, or [staggered](Timeline::stagger) across a run of
//! nodes — and the store plays it as one: every frame it moves the playhead
//! by the time passed times the rate and writes each track's value at that
//! time, with the invalidation its property takes (as a transition does).
//! The playhead can be [sought](NodeStore::seek_timeline) to any time, which
//! writes every track there at once, paused or not; a negative rate plays it
//! backward, and [`reverse_timeline`](NodeStore::reverse_timeline) turns it
//! round where it stands. A track waiting for its offset shows its first
//! stop when that stop is at the very start (a fade-in waits faded out), else
//! the value its node showed when the timeline began; one past its end holds
//! its last stop.
//!
//! A timeline played to an end stops there and holds; it stays in the store,
//! so it can be played back, sought or reversed, until it is
//! [removed](NodeStore::remove_timeline) or all its nodes are gone. Its
//! `on_end` handler hears each end it reaches, after the frame's layout.
//! While motion is reduced, one that reduces lands at its far end the moment
//! it plays.
//!
//! The list is cold: empty while no timeline exists, and a paused one costs a
//! comparison a frame.

use core::time::Duration;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::animation::{Keyframes, LookValue, ReducedMotion, Repeat, TrackRun};
use crate::component::NodeStore;
use crate::node::NodeId;
use crate::state::StateStore;

/// Names a timeline a store plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimelineId(u64);

impl TimelineId {
    /// A name no other timeline in the process has, so one can be given out
    /// before the store it plays in sees the timeline.
    pub(crate) fn fresh() -> TimelineId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        TimelineId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Which end of its time a timeline reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineEnd {
    /// Its last moment, played forward.
    End,
    /// Its first moment, played backward.
    Start,
}

/// Called with each end a timeline reaches, with the state cells it writes.
pub type TimelineEndHandler = Box<dyn FnMut(TimelineEnd, &mut StateStore)>;

/// Where a stagger starts counting its offsets from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StaggerFrom {
    /// The first node first.
    #[default]
    First,
    /// The last node first.
    Last,
    /// The middle node first, spreading outward.
    Center,
}

/// Keyframe tracks on many nodes, laid out in time and played under one
/// playhead. See the [module docs](self).
pub struct Timeline {
    tracks: Vec<(NodeId, Keyframes)>,
    rate: f32,
    paused: bool,
    from_end: bool,
    reduced: ReducedMotion,
    on_end: Option<TimelineEndHandler>,
}

impl Default for Timeline {
    fn default() -> Self {
        Timeline::new()
    }
}

impl core::fmt::Debug for Timeline {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Timeline")
            .field("tracks", &self.tracks)
            .field("rate", &self.rate)
            .field("paused", &self.paused)
            .field("from_end", &self.from_end)
            .finish_non_exhaustive()
    }
}

impl Timeline {
    /// An empty timeline played forward at rate one.
    pub fn new() -> Self {
        Timeline {
            tracks: Vec::new(),
            rate: 1.0,
            paused: false,
            from_end: false,
            reduced: ReducedMotion::Instant,
            on_end: None,
        }
    }

    /// Add `track` on `node`, starting at its own delay.
    pub fn track(mut self, node: NodeId, track: Keyframes) -> Self {
        self.tracks.push((node, track));
        self
    }

    /// Add `track` on `node`, starting `offset` into the timeline (after its
    /// own delay).
    pub fn at(self, offset: Duration, node: NodeId, track: Keyframes) -> Self {
        let delay = track.delay + offset;
        self.track(node, track.after(delay))
    }

    /// Add `track` on each of `nodes`, each `step` after the one before.
    pub fn stagger(
        self,
        nodes: impl IntoIterator<Item = NodeId>,
        step: Duration,
        track: Keyframes,
    ) -> Self {
        self.stagger_from(nodes, step, StaggerFrom::First, track)
    }

    /// Add `track` on each of `nodes`, `step` apart counted from `from`.
    pub fn stagger_from(
        mut self,
        nodes: impl IntoIterator<Item = NodeId>,
        step: Duration,
        from: StaggerFrom,
        track: Keyframes,
    ) -> Self {
        let nodes: Vec<NodeId> = nodes.into_iter().collect();
        let n = nodes.len();
        for (i, node) in nodes.into_iter().enumerate() {
            let rank = match from {
                StaggerFrom::First => i as f64,
                StaggerFrom::Last => (n - 1 - i) as f64,
                StaggerFrom::Center => (i as f64 - (n as f64 - 1.0) * 0.5).abs(),
            };
            let offset = step.mul_f64(rank);
            self = self.at(offset, node, track.clone());
        }
        self
    }

    /// Play it at `rate` times real time; a negative rate plays it backward.
    pub fn rate(mut self, rate: f32) -> Self {
        if rate.is_finite() {
            self.rate = rate;
        }
        self
    }

    /// Start it from its end, played backward.
    pub fn reversed(mut self) -> Self {
        self.from_end = true;
        self.rate = -self.rate.abs();
        self
    }

    /// Start it paused: it writes its first moment and waits to be played.
    pub fn paused(mut self) -> Self {
        self.paused = true;
        self
    }

    /// Run it all the same while motion is reduced, when `reduced` says so.
    pub fn reduced(mut self, reduced: ReducedMotion) -> Self {
        self.reduced = reduced;
        self
    }

    /// Call `handler` with each end it reaches.
    pub fn on_end(mut self, handler: impl FnMut(TimelineEnd, &mut StateStore) + 'static) -> Self {
        self.on_end = Some(Box::new(handler));
        self
    }

    /// How long it runs: until its last track ends; `None` for one that
    /// repeats forever.
    pub fn duration(&self) -> Option<Duration> {
        let mut most = Duration::ZERO;
        for (_, track) in &self.tracks {
            most = most.max(track_end(track)?);
        }
        Some(most)
    }
}

/// When `track` ends, from the timeline's start; `None` when it never does.
fn track_end(track: &Keyframes) -> Option<Duration> {
    match track.repeat {
        Repeat::Forever => None,
        Repeat::Times(n) => Some(track.delay + track.duration * n),
    }
}

/// A timeline the store plays.
pub(crate) struct TimelineRun {
    id: TimelineId,
    tracks: Box<[TrackRun]>,
    /// The playhead, in seconds from the start.
    playhead: f64,
    /// Its length in seconds; infinite for one that repeats forever.
    length: f64,
    rate: f32,
    playing: bool,
    reduced: ReducedMotion,
    on_end: Option<TimelineEndHandler>,
}

impl TimelineRun {
    /// Writes every track's value at the playhead on `store`.
    fn show(&self, store: &mut NodeStore) {
        let at = Duration::from_secs_f64(self.playhead.clamp(0.0, MAX_SECS));
        for track in self.tracks.iter() {
            if store.arena().is_live(track.node) {
                store.write_timeline_look(track.node, track.at_filled(at));
            }
        }
    }

    /// The end the playhead heads to.
    fn heading(&self) -> TimelineEnd {
        if self.rate < 0.0 {
            TimelineEnd::Start
        } else {
            TimelineEnd::End
        }
    }

    /// Puts the playhead at the end it heads to.
    fn land(&mut self) {
        self.playhead = match self.heading() {
            TimelineEnd::Start => 0.0,
            TimelineEnd::End => self.length.min(MAX_SECS),
        };
    }
}

/// The furthest a playhead is written, in seconds: past any track a person
/// would wait for.
const MAX_SECS: f64 = 1.0e9;

/// The timelines a store plays and the ends reached since the last delivery.
#[derive(Default)]
pub(crate) struct Timelines {
    runs: Vec<TimelineRun>,
    ends: Vec<(TimelineId, TimelineEnd)>,
}

impl Timelines {
    pub(crate) fn clear(&mut self) {
        self.runs.clear();
        self.ends.clear();
    }

    /// Whether a timeline plays, or an end waits for delivery.
    pub(crate) fn busy(&self) -> bool {
        !self.ends.is_empty() || self.runs.iter().any(|r| r.playing)
    }

    fn find(&mut self, id: TimelineId) -> Option<usize> {
        self.runs.iter().position(|r| r.id == id)
    }
}

/// What a handler asks of a timeline, applied after it returns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimelineControl {
    /// Play it on from where it stands.
    Play,
    /// Hold it where it stands.
    Pause,
    /// Turn it round where it stands, and play.
    Reverse,
    /// Put its playhead here.
    Seek(Duration),
    /// Play it at this rate.
    Rate(f32),
    /// Forget it, its nodes left as they show.
    Remove,
}

impl NodeStore {
    /// Play `timeline` and name it; its tracks start from the values their
    /// nodes show now. A track on a stale node, or of no stops, is left out.
    pub fn play_timeline(&mut self, timeline: Timeline) -> TimelineId {
        self.play_timeline_as(TimelineId::fresh(), timeline)
    }

    /// [`play_timeline`](Self::play_timeline) under a name given out before.
    pub(crate) fn play_timeline_as(&mut self, id: TimelineId, timeline: Timeline) -> TimelineId {
        let length = match timeline.duration() {
            Some(d) => d.as_secs_f64(),
            None => f64::INFINITY,
        };
        let tracks: Vec<TrackRun> = timeline
            .tracks
            .into_iter()
            .filter(|(node, _)| self.arena().is_live(*node))
            .filter_map(|(node, track)| {
                let property = track.stops.first()?.value;
                let start = self.shown(node, &property);
                TrackRun::new(node, start, track)
            })
            .collect();
        let mut run = TimelineRun {
            id,
            tracks: tracks.into_boxed_slice(),
            playhead: 0.0,
            length,
            rate: timeline.rate,
            // At rate zero nothing moves: it waits as if paused, so it beats
            // no frame.
            playing: !timeline.paused && timeline.rate != 0.0,
            reduced: timeline.reduced,
            on_end: timeline.on_end,
        };
        if timeline.from_end {
            run.playhead = length.min(MAX_SECS);
        }
        if run.playing && self.reduced_motion() && run.reduced == ReducedMotion::Instant {
            run.land();
            run.playing = false;
            let end = run.heading();
            self.timelines.ends.push((id, end));
        }
        run.show(self);
        self.timelines.runs.retain(|r| r.id != id);
        self.timelines.runs.push(run);
        id
    }

    /// Apply `control` to timeline `id`; a timeline gone is left be.
    pub fn control_timeline(&mut self, id: TimelineId, control: TimelineControl) {
        let Some(at) = self.timelines.find(id) else {
            return;
        };
        match control {
            TimelineControl::Play => {
                let run = &mut self.timelines.runs[at];
                // Played at an end it heads to, it starts again from the other.
                let done = match run.heading() {
                    TimelineEnd::End => run.playhead >= run.length,
                    TimelineEnd::Start => run.playhead <= 0.0,
                };
                if done {
                    run.playhead = match run.heading() {
                        TimelineEnd::End => 0.0,
                        TimelineEnd::Start => run.length.min(MAX_SECS),
                    };
                }
                run.playing = run.rate != 0.0;
                self.land_if_reduced(at);
            }
            TimelineControl::Pause => self.timelines.runs[at].playing = false,
            TimelineControl::Reverse => {
                let run = &mut self.timelines.runs[at];
                run.rate = if run.rate == 0.0 { -1.0 } else { -run.rate };
                run.playing = true;
                self.land_if_reduced(at);
            }
            TimelineControl::Seek(time) => {
                let run = &mut self.timelines.runs[at];
                run.playhead = time.as_secs_f64().min(run.length);
                let run = self.timelines.runs.swap_remove(at);
                run.show(self);
                self.timelines.runs.push(run);
            }
            TimelineControl::Rate(rate) => {
                if rate.is_finite() {
                    let run = &mut self.timelines.runs[at];
                    run.rate = rate;
                    if rate == 0.0 {
                        run.playing = false;
                    }
                }
            }
            TimelineControl::Remove => {
                self.timelines.runs.swap_remove(at);
            }
        }
    }

    /// Lands timeline `at` at once when motion is reduced and it reduces.
    fn land_if_reduced(&mut self, at: usize) {
        let reduced = self.reduced_motion();
        let run = &mut self.timelines.runs[at];
        if !(run.playing && reduced && run.reduced == ReducedMotion::Instant) {
            return;
        }
        run.land();
        run.playing = false;
        let (id, end) = (run.id, run.heading());
        let run = self.timelines.runs.swap_remove(at);
        run.show(self);
        self.timelines.runs.push(run);
        self.timelines.ends.push((id, end));
    }

    /// Put timeline `id`'s playhead at `time` and write every track there.
    pub fn seek_timeline(&mut self, id: TimelineId, time: Duration) {
        self.control_timeline(id, TimelineControl::Seek(time));
    }

    /// Put timeline `id`'s playhead `progress` (`0` to `1`) of the way
    /// through it; a timeline that repeats forever is left be.
    pub fn seek_timeline_progress(&mut self, id: TimelineId, progress: f32) {
        let Some(at) = self.timelines.find(id) else {
            return;
        };
        let length = self.timelines.runs[at].length;
        if length.is_finite() {
            let t = length * f64::from(progress.clamp(0.0, 1.0));
            self.seek_timeline(id, Duration::from_secs_f64(t));
        }
    }

    /// Turn timeline `id` round where it stands, and play it.
    pub fn reverse_timeline(&mut self, id: TimelineId) {
        self.control_timeline(id, TimelineControl::Reverse);
    }

    /// Forget timeline `id`, its nodes left as they show.
    pub fn remove_timeline(&mut self, id: TimelineId) {
        self.control_timeline(id, TimelineControl::Remove);
    }

    /// Where timeline `id`'s playhead stands.
    pub fn timeline_time(&self, id: TimelineId) -> Option<Duration> {
        let run = self.timelines.runs.iter().find(|r| r.id == id)?;
        Some(Duration::from_secs_f64(run.playhead.clamp(0.0, MAX_SECS)))
    }

    /// How far through timeline `id` its playhead stands, `0` to `1`; `0`
    /// for one that repeats forever.
    pub fn timeline_progress(&self, id: TimelineId) -> Option<f32> {
        let run = self.timelines.runs.iter().find(|r| r.id == id)?;
        Some(if run.length.is_finite() && run.length > 0.0 {
            (run.playhead / run.length) as f32
        } else if run.length == 0.0 {
            1.0
        } else {
            0.0
        })
    }

    /// Whether timeline `id` plays.
    pub fn is_timeline_playing(&self, id: TimelineId) -> bool {
        self.timelines.runs.iter().any(|r| r.id == id && r.playing)
    }

    /// Moves every playing timeline's playhead by `delta` times its rate and
    /// writes its tracks there; one that reaches an end stops there and its
    /// end is queued. A timeline whose nodes are all gone is dropped.
    pub(crate) fn tick_timelines(&mut self, delta: Duration) {
        if self.timelines.runs.is_empty() {
            return;
        }
        let mut i = self.timelines.runs.len();
        while i > 0 {
            i -= 1;
            let run = &self.timelines.runs[i];
            if !run.tracks.iter().any(|t| self.arena().is_live(t.node)) {
                self.timelines.runs.swap_remove(i);
                continue;
            }
            if !run.playing {
                continue;
            }
            let mut run = self.timelines.runs.swap_remove(i);
            run.playhead += delta.as_secs_f64() * f64::from(run.rate);
            let reached = if run.playhead >= run.length {
                Some(TimelineEnd::End)
            } else if run.playhead <= 0.0 {
                Some(TimelineEnd::Start)
            } else {
                None
            };
            if let Some(end) = reached {
                run.land();
                run.playing = false;
                self.timelines.ends.push((run.id, end));
            }
            run.show(self);
            self.timelines.runs.push(run);
        }
    }

    /// Lands every playing timeline that reduces at its far end: motion was
    /// reduced.
    pub(crate) fn reduce_timelines(&mut self) {
        for at in 0..self.timelines.runs.len() {
            self.land_if_reduced(at);
        }
    }

    /// Whether a timeline plays, or an end waits for delivery.
    pub(crate) fn timelines_busy(&self) -> bool {
        self.timelines.busy()
    }

    /// Calls each timeline's end handler with the ends it reached since the
    /// last call.
    pub(crate) fn deliver_timeline_ends(&mut self, states: &mut StateStore) {
        if self.timelines.ends.is_empty() {
            return;
        }
        let ends = std::mem::take(&mut self.timelines.ends);
        for &(id, end) in &ends {
            let Some(at) = self.timelines.find(id) else {
                continue;
            };
            if let Some(mut handler) = self.timelines.runs[at].on_end.take() {
                handler(end, states);
                if let Some(at) = self.timelines.find(id) {
                    self.timelines.runs[at].on_end = Some(handler);
                }
            }
        }
        // Keep the queue's storage for the next ends.
        let mut ends = ends;
        ends.clear();
        if self.timelines.ends.is_empty() {
            self.timelines.ends = ends;
        }
    }

    /// Writes a timeline track's `value` on live node `id` as its model
    /// value, with the invalidation its property takes.
    pub(crate) fn write_timeline_look(&mut self, id: NodeId, value: LookValue) {
        let mut value = value;
        self.theme_look(id, &mut value);
        self.write_look(id, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::{Keyframe, PlayDirection};
    use crate::component::{BuildCx, LeafStyle, NodeStore, StackStyle};
    use crate::layout::Sizing;
    use crate::reactive::EffectStore;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// A store of a root holding `n` leaves, and the leaves.
    fn leaves(n: usize) -> (NodeStore, Vec<NodeId>) {
        let mut store = NodeStore::new();
        let mut nodes = Vec::new();
        {
            let mut cx = BuildCx::new(&mut store);
            cx.stack(StackStyle::default(), |cx| {
                for _ in 0..n {
                    let leaf = cx.leaf(LeafStyle {
                        size: Sizing::fixed(10.0, 10.0),
                        ..Default::default()
                    });
                    nodes.push(leaf.id());
                }
            });
        }
        (store, nodes)
    }

    fn fade_in() -> Keyframes {
        Keyframes::new(
            Duration::from_millis(100),
            [
                Keyframe::new(0.0, LookValue::Opacity(0.0)),
                Keyframe::new(1.0, LookValue::Opacity(1.0)),
            ],
        )
    }

    fn opacity(store: &NodeStore, id: NodeId) -> f32 {
        store.opacity(id)
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn a_stagger_starts_each_node_a_step_after_the_one_before() {
        let (mut store, nodes) = leaves(3);
        let t = Timeline::new().stagger(nodes.iter().copied(), MS(50), fade_in());
        assert_eq!(t.duration(), Some(MS(200)));
        let id = store.play_timeline(t);
        // Waiting for their turn, they show the first stop.
        assert!(nodes.iter().all(|&n| opacity(&store, n) == 0.0));
        store.tick_transitions(MS(75));
        assert!((opacity(&store, nodes[0]) - 0.75).abs() < 1e-4);
        assert!((opacity(&store, nodes[1]) - 0.25).abs() < 1e-4);
        assert_eq!(opacity(&store, nodes[2]), 0.0);
        assert!(store.is_timeline_playing(id));
        store.tick_transitions(MS(500));
        assert!(nodes.iter().all(|&n| opacity(&store, n) == 1.0));
        assert!(!store.is_timeline_playing(id), "it stops at its end");
        assert_eq!(store.timeline_progress(id), Some(1.0));
    }

    #[test]
    fn a_seek_writes_every_track_at_once_paused_or_not() {
        let (mut store, nodes) = leaves(2);
        let (a, b) = (nodes[0], nodes[1]);
        let id = store.play_timeline(
            Timeline::new()
                .track(a, fade_in())
                .at(MS(100), b, fade_in())
                .paused(),
        );
        assert!(!store.is_transitioning(), "a paused timeline beats nothing");
        store.seek_timeline(id, MS(150));
        assert_eq!(opacity(&store, a), 1.0);
        assert!((opacity(&store, b) - 0.5).abs() < 1e-4);
        store.seek_timeline_progress(id, 0.25);
        assert!((opacity(&store, a) - 0.5).abs() < 1e-4);
        assert_eq!(opacity(&store, b), 0.0);
        assert_eq!(store.timeline_time(id), Some(MS(50)));
    }

    #[test]
    fn a_timeline_at_rate_zero_waits_and_beats_nothing() {
        let (mut store, nodes) = leaves(1);
        let id = store.play_timeline(Timeline::new().track(nodes[0], fade_in()).rate(0.0));
        assert!(
            !store.is_transitioning(),
            "nothing moves, so no frame is asked"
        );
        assert!(!store.is_timeline_playing(id));
        assert_eq!(opacity(&store, nodes[0]), 0.0);
    }

    #[test]
    fn reversed_it_plays_back_to_its_start_and_hears_each_end() {
        let (mut store, nodes) = leaves(1);
        let mut states = StateStore::new();
        let a = nodes[0];
        let heard = Rc::new(RefCell::new(Vec::new()));
        let h = heard.clone();
        let id = store.play_timeline(
            Timeline::new()
                .track(a, fade_in())
                .on_end(move |end, _| h.borrow_mut().push(end)),
        );
        store.tick_transitions(MS(60));
        store.reverse_timeline(id);
        store.tick_transitions(MS(30));
        assert!((opacity(&store, a) - 0.3).abs() < 1e-4);
        store.tick_transitions(MS(100));
        assert_eq!(opacity(&store, a), 0.0);
        store.deliver_timeline_ends(&mut states);
        assert_eq!(*heard.borrow(), [TimelineEnd::Start]);
        // Played again from its start it heads to its end.
        store.control_timeline(id, TimelineControl::Reverse);
        store.tick_transitions(MS(200));
        store.deliver_timeline_ends(&mut states);
        assert_eq!(*heard.borrow(), [TimelineEnd::Start, TimelineEnd::End]);
        assert_eq!(opacity(&store, a), 1.0);
    }

    #[test]
    fn a_timeline_started_reversed_begins_at_its_end() {
        let (mut store, nodes) = leaves(1);
        let a = nodes[0];
        let id = store.play_timeline(Timeline::new().track(a, fade_in()).reversed());
        assert_eq!(opacity(&store, a), 1.0);
        store.tick_transitions(MS(25));
        assert!((opacity(&store, a) - 0.75).abs() < 1e-4);
        assert!(store.is_timeline_playing(id));
    }

    #[test]
    fn reduced_motion_lands_it_at_its_end() {
        let (mut store, nodes) = leaves(2);
        let (a, b) = (nodes[0], nodes[1]);
        store.set_reduced_motion(true);
        let id = store.play_timeline(Timeline::new().track(a, fade_in()));
        assert_eq!(opacity(&store, a), 1.0);
        assert!(!store.is_timeline_playing(id));
        let kept = store.play_timeline(
            Timeline::new()
                .track(b, fade_in())
                .reduced(ReducedMotion::Keep),
        );
        assert!(store.is_timeline_playing(kept));
    }

    #[test]
    fn a_timeline_of_forever_tracks_has_no_end_and_rides_its_cycles() {
        let (mut store, nodes) = leaves(1);
        let a = nodes[0];
        let pulse = fade_in()
            .repeat(Repeat::Forever)
            .direction(PlayDirection::Alternate);
        let t = Timeline::new().track(a, pulse);
        assert_eq!(t.duration(), None);
        let id = store.play_timeline(t);
        store.tick_transitions(MS(150));
        assert!((opacity(&store, a) - 0.5).abs() < 1e-4, "on its way back");
        assert_eq!(store.timeline_progress(id), Some(0.0));
        assert!(store.is_timeline_playing(id));
    }

    #[test]
    fn a_timeline_whose_nodes_are_gone_is_dropped() {
        let (mut store, nodes) = leaves(1);
        let a = nodes[0];
        let id = store.play_timeline(Timeline::new().track(a, fade_in()));
        store.free_tree(a, &mut EffectStore::new(), &mut Vec::new());
        store.tick_transitions(MS(10));
        assert_eq!(store.timeline_time(id), None);
    }

    #[test]
    fn a_handler_names_the_timeline_it_plays_and_steers_it() {
        use crate::binding::BindingTable;
        use crate::context::EventCx;
        use crate::input::{Key, KeyEvent, Modifiers};
        let (mut store, nodes) = leaves(1);
        let mut states = StateStore::new();
        let bindings = BindingTable::new();
        let key = KeyEvent {
            key: Key::Space,
            logical: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        };
        let mut cx = EventCx::__new_key(&mut states, &bindings, &key);
        let id = cx.play_timeline(Timeline::new().track(nodes[0], fade_in()));
        cx.control_timeline(id, TimelineControl::Seek(MS(40)));
        cx.control_timeline(id, TimelineControl::Pause);
        for request in cx.__take_store_requests() {
            request.__apply(&mut store);
        }
        assert!(!store.is_timeline_playing(id));
        assert!((opacity(&store, nodes[0]) - 0.4).abs() < 1e-4);
    }
}
