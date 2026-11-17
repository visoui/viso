//! Frame profiling, for the tool that captures: each frame's spans timed on
//! the UI thread, the GPU's time on it and the work it counted, kept as
//! [`FrameSample`]s for the dev channel or a headless run's trace.
//!
//! Built into development and headless builds only. While nothing captures,
//! a [`time`]d span costs one thread-local read; a release build compiles
//! it away.

#[cfg(not(any(feature = "hot-reload", feature = "headless", feature = "frame-log")))]
use viso_view::profile::Span;

#[cfg(feature = "hot-reload")]
pub(crate) use live::Batch;
#[cfg(any(feature = "hot-reload", feature = "headless"))]
pub(crate) use live::{Profiler, end_run, time};

/// Nothing to forget: the build captures nothing.
#[cfg(not(any(feature = "hot-reload", feature = "headless")))]
pub(crate) fn end_run() {}

/// Times nothing: the build has no tool to capture for.
#[cfg(not(any(feature = "hot-reload", feature = "headless", feature = "frame-log")))]
pub(crate) struct Timer;

/// Ends nothing, so a guard ends its span the same way in every build.
#[cfg(not(any(feature = "hot-reload", feature = "headless", feature = "frame-log")))]
impl Drop for Timer {
    #[inline(always)]
    fn drop(&mut self) {}
}

/// Times what the returned guard lives for as `span` of the frame being
/// sampled.
#[cfg(not(any(feature = "hot-reload", feature = "headless", feature = "frame-log")))]
#[inline(always)]
pub(crate) fn time(span: Span) -> Timer {
    let _ = span;
    Timer
}

#[cfg(all(
    feature = "frame-log",
    not(any(feature = "hot-reload", feature = "headless"))
))]
pub(crate) use frame_log::{frame_mark, frame_stats, time};

/// A release build's frame log: each span's time on the UI thread, written
/// to stderr every [`frame_log::EVERY`] frames as the window's per-frame
/// averages, its slowest frame span by span, and how many frames came later
/// than one and a half of the median gap, for profiling a shipped
/// configuration without the dev channel.
#[cfg(all(
    feature = "frame-log",
    not(any(feature = "hot-reload", feature = "headless"))
))]
mod frame_log {
    use std::cell::Cell;
    use std::fmt::Write;

    use viso_platform::Instant;
    use viso_view::profile::Span;

    /// Frames per line.
    pub(super) const EVERY: usize = 120;

    /// A frame's spans in nanoseconds, and the gap before it.
    type Sample = ([u64; Span::COUNT], u64);

    thread_local! {
        /// The current frame's spans, in nanoseconds.
        static FRAME: Cell<[u64; Span::COUNT]> = const { Cell::new([0; Span::COUNT]) };
        /// The window's frames: each one's spans and the gap before it.
        static WINDOW: Cell<Option<Box<[Sample; EVERY]>>> =
            const { Cell::new(None) };
        static FRAMES: Cell<usize> = const { Cell::new(0) };
        static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
        /// The last frame's renderer counts, written with the averages.
        static STATS: Cell<[u64; 8]> = const { Cell::new([0; 8]) };
    }

    /// Keeps the frame's renderer counts for the next line.
    pub(crate) fn frame_stats(stats: &viso_render::FrameStats) {
        STATS.with(|s| {
            s.set([
                stats.draw_calls as u64,
                stats.instances as u64,
                u64::from(stats.pipeline_switches),
                stats.offscreen_passes as u64,
                u64::from(stats.path_tessellations),
                u64::from(stats.path_jobs),
                stats.gpu_upload_bytes as u64,
                u64::from(stats.dirty_primitives),
            ])
        });
    }

    /// Adds what it lived for to its span.
    pub(crate) struct Timer(Span, Instant);

    impl Drop for Timer {
        fn drop(&mut self) {
            let ns = u64::try_from(self.1.elapsed().as_nanos()).unwrap_or(u64::MAX);
            FRAME.with(|s| {
                let mut spans = s.get();
                spans[self.0 as usize] += ns;
                s.set(spans);
            });
        }
    }

    /// Times what the returned guard lives for as `span`.
    #[inline]
    pub(crate) fn time(span: Span) -> Timer {
        Timer(span, Instant::now())
    }

    fn ms(ns: u64) -> f64 {
        ns as f64 / 1e6
    }

    /// A frame begins: the one before is kept, and every `EVERY` frames the
    /// window is written and started over.
    pub(crate) fn frame_mark() {
        let now = Instant::now();
        let gap = LAST.with(|l| l.replace(Some(now))).map_or(0, |last| {
            u64::try_from(now.duration_since(last).as_nanos()).unwrap_or(0)
        });
        let spans = FRAME.with(|f| f.replace([0; Span::COUNT]));
        let mut window = WINDOW
            .with(Cell::take)
            .unwrap_or_else(|| Box::new([([0; Span::COUNT], 0); EVERY]));
        let n = FRAMES.with(Cell::get);
        window[n] = (spans, gap);
        if n + 1 < EVERY {
            FRAMES.with(|f| f.set(n + 1));
            WINDOW.with(|w| w.set(Some(window)));
            return;
        }
        FRAMES.with(|f| f.set(0));
        let mut gaps: Vec<u64> = window.iter().map(|w| w.1).collect();
        gaps.sort_unstable();
        let median = gaps[EVERY / 2];
        let late = gaps.iter().filter(|&&g| g * 2 > median * 3).count();
        let total = |s: &[u64; Span::COUNT]| s.iter().sum::<u64>();
        let worst = window
            .iter()
            .max_by_key(|w| total(&w.0))
            .map(|w| w.0)
            .unwrap_or_default();
        let mut line = format!(
            "viso-frame: frames={EVERY} gap_ms={:.3} max_gap_ms={:.3} late={late} |",
            ms(gaps.iter().sum::<u64>()) / EVERY as f64,
            ms(gaps[EVERY - 1]),
        );
        for span in Span::ALL {
            let sum: u64 = window.iter().map(|w| w.0[span as usize]).sum();
            let _ = write!(line, " {}={:.3}", span.name(), ms(sum) / EVERY as f64);
        }
        let _ = write!(line, " | worst={:.3}:", ms(total(&worst)));
        for span in Span::ALL {
            if worst[span as usize] > 100_000 {
                let _ = write!(line, " {}={:.3}", span.name(), ms(worst[span as usize]));
            }
        }
        let [
            draws,
            instances,
            switches,
            offscreen,
            tess,
            jobs,
            upload,
            dirty,
        ] = STATS.with(Cell::get);
        let _ = write!(
            line,
            " | draws={draws} instances={instances} switches={switches} offscreen={offscreen} \
             tessellations={tess} path_jobs={jobs} upload_bytes={upload} dirty={dirty}"
        );
        eprintln!("{line}");
        WINDOW.with(|w| w.set(Some(window)));
    }
}

#[cfg(any(feature = "hot-reload", feature = "headless"))]
mod live {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::time::Duration;

    use viso_platform::Instant;
    #[cfg(feature = "hot-reload")]
    use viso_view::profile::ProfileDrive;
    use viso_view::profile::{Count, FrameSample, MAX_FRAMES, Span, Ticks, Timed};

    use viso_gpu::GpuBackend;
    use viso_runtime::RuntimeCx;

    use crate::Application;
    use crate::driver::AppDriver;

    /// How many frames a sample waits for the GPU to time it.
    const GPU_WAIT: u64 = 4;

    /// How often the HUD changes, and the frames it shows the time of.
    #[cfg(feature = "hot-reload")]
    const HUD_EVERY: u64 = 500_000_000;
    const HUD_SPAN: u64 = 1_000_000_000;

    /// How many samples, or how long, a batch for the host gathers.
    const BATCH_FRAMES: usize = 32;
    const BATCH_WAIT: Duration = Duration::from_millis(100);

    thread_local! {
        /// While a capture runs, when it began.
        static ORIGIN: Cell<Option<Instant>> = const { Cell::new(None) };
        /// The spans of the frame being sampled.
        static SPANS: Cell<[Option<Timed>; Span::COUNT]> =
            const { Cell::new([None; Span::COUNT]) };
    }

    fn nanos(d: Duration) -> u64 {
        u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
    }

    /// Times what it lives for as one span of the frame being sampled.
    pub(crate) struct Timer {
        span: Span,
        started: Option<Instant>,
    }

    /// Ends the capture a run left running on this thread, and its spans.
    pub(crate) fn end_run() {
        ORIGIN.with(|o| o.set(None));
        SPANS.with(|s| s.set([None; Span::COUNT]));
    }

    /// Times what the returned guard lives for as `span` of the frame being
    /// sampled; nothing while no capture runs.
    #[inline]
    pub(crate) fn time(span: Span) -> Timer {
        Timer {
            span,
            started: ORIGIN.with(Cell::get).map(|_| Instant::now()),
        }
    }

    impl Drop for Timer {
        fn drop(&mut self) {
            let (Some(started), Some(origin)) = (self.started, ORIGIN.with(Cell::get)) else {
                return;
            };
            let took = nanos(started.elapsed());
            let start = nanos(started.saturating_duration_since(origin));
            SPANS.with(|spans| {
                let mut all = spans.get();
                let slot = &mut all[self.span as usize];
                match slot {
                    Some(timed) => timed.nanos += took,
                    None => *slot = Some(Timed { start, nanos: took }),
                }
                spans.set(all);
            });
        }
    }

    /// The capture under way, if any.
    #[derive(Default)]
    pub(crate) struct Profiler {
        capture: Option<Capture>,
        /// What the capture puts the launch window through.
        #[cfg(feature = "hot-reload")]
        driving: Option<Driving>,
    }

    /// A capture's drive of the launch window: a step a frame between how
    /// the window was and the change, back to how it was at the end.
    #[cfg(feature = "hot-reload")]
    struct Driving {
        drive: ProfileDrive,
        steps: u64,
        /// The window's scale factor and physical size as the capture began.
        home: (f32, u32, u32),
    }

    #[cfg(feature = "hot-reload")]
    impl Driving {
        /// Posts the events that take `window` to the change when `away`,
        /// back home otherwise; a surface is lost and made again either way.
        fn post(&self, window: viso_platform::WindowId, away: bool, cx: &mut RuntimeCx<'_>) {
            use viso_platform::RawEvent;
            let (scale, w, h) = self.home;
            match self.drive {
                ProfileDrive::Resize => {
                    let (width, height) = if away {
                        ((w * 3 / 4).max(1), (h * 3 / 4).max(1))
                    } else {
                        (w, h)
                    };
                    cx.post_event(RawEvent::Resized {
                        window,
                        width,
                        height,
                    });
                }
                ProfileDrive::Rescale => {
                    let to = if !away {
                        scale
                    } else if scale >= 1.5 {
                        1.0
                    } else {
                        2.0
                    };
                    let k = to / scale;
                    cx.post_event(RawEvent::ScaleFactorChanged {
                        window,
                        scale: f64::from(to),
                        width: ((w as f32 * k).round() as u32).max(1),
                        height: ((h as f32 * k).round() as u32).max(1),
                    });
                }
                ProfileDrive::Recreate => {
                    cx.post_event(RawEvent::SurfaceDestroyed { window });
                    cx.post_event(RawEvent::SurfaceCreated { window });
                }
            }
        }
    }

    struct Capture {
        id: u32,
        hud: bool,
        /// Whether its samples go out in batches as they are taken, or are
        /// kept for its end.
        stream: bool,
        origin: Instant,
        /// When the frame being sampled ran its first phase.
        began: Option<Instant>,
        /// The present the frame being sampled targets, when the backend
        /// reports one.
        target: Option<Instant>,
        frame: u64,
        /// What the frame being sampled counted so far.
        counts: [Option<u64>; Count::COUNT],
        /// The epoch the frame being sampled was presented in, 0 for none.
        presented: u64,
        last_epoch: u64,
        /// Samples waiting for the GPU's time, with the epoch they were
        /// presented in.
        held: VecDeque<(FrameSample, u64)>,
        ready: Vec<FrameSample>,
        dropped: u32,
        batched: Instant,
        /// The cumulative counters the next frame's take their difference
        /// from.
        baseline: Baseline,
        times: Vec<(u64, u64)>,
        /// The frames of the last [`HUD_SPAN`], for the HUD: when each
        /// began, its time and the GPU's when known.
        recent: VecDeque<(u64, u64, Option<u64>)>,
        /// When the HUD last changed, `None` before it first shows.
        #[cfg(feature = "hot-reload")]
        hud_at: Option<u64>,
    }

    /// Counters that only grow, as the frame before left them.
    #[derive(Debug, Clone, Copy, Default)]
    pub(crate) struct Baseline {
        pub(crate) reactive_evals: u64,
        pub(crate) dynamic_evals: u64,
        pub(crate) dynamic_fallbacks: u64,
        pub(crate) resource_loads: u64,
        /// The allocations and their bytes, `None` without a counting
        /// allocator.
        pub(crate) allocations: Option<(u64, u64)>,
    }

    /// What a capture handed over.
    #[derive(Debug, Default)]
    pub(crate) struct Batch {
        pub(crate) id: u32,
        pub(crate) frames: Vec<FrameSample>,
        /// The frames it could not keep.
        pub(crate) dropped: u32,
        /// The simulation ticks the games ran meanwhile.
        pub(crate) ticks: Ticks,
    }

    /// The ticks the games handed the capture, taken.
    fn take_ticks() -> Ticks {
        #[cfg(not(target_family = "wasm"))]
        return viso_view::take_captured_ticks();
        #[cfg(target_family = "wasm")]
        return Ticks::default();
    }

    impl Profiler {
        /// Whether a capture runs.
        #[inline]
        pub(crate) fn is_on(&self) -> bool {
            self.capture.is_some()
        }

        /// Whether the capture under way draws the frame time over the
        /// windows.
        #[cfg(feature = "hot-reload")]
        pub(crate) fn hud(&self) -> bool {
            self.capture.as_ref().is_some_and(|c| c.hud)
        }

        /// Starts the capture `id` with the cumulative counters as they
        /// stand, its samples handed over in batches with `stream`, ending
        /// the one under way, whose rest it returns.
        pub(crate) fn start(
            &mut self,
            id: u32,
            hud: bool,
            stream: bool,
            baseline: Baseline,
        ) -> Option<Batch> {
            let ended = self.end();
            let origin = Instant::now();
            ORIGIN.with(|o| o.set(Some(origin)));
            #[cfg(not(target_family = "wasm"))]
            viso_view::open_tick_capture(origin);
            SPANS.with(|spans| spans.set([None; Span::COUNT]));
            self.capture = Some(Capture {
                id,
                hud,
                stream,
                origin,
                began: None,
                target: None,
                frame: 0,
                counts: [None; Count::COUNT],
                presented: 0,
                last_epoch: 0,
                held: VecDeque::new(),
                ready: Vec::new(),
                dropped: 0,
                batched: origin,
                baseline,
                times: Vec::new(),
                recent: VecDeque::new(),
                #[cfg(feature = "hot-reload")]
                hud_at: None,
            });
            ended
        }

        /// Ends the capture under way, returning what it holds.
        pub(crate) fn end(&mut self) -> Option<Batch> {
            let mut capture = self.capture.take()?;
            ORIGIN.with(|o| o.set(None));
            let held = std::mem::take(&mut capture.held);
            for (sample, _) in held {
                capture.keep(sample);
            }
            #[cfg(not(target_family = "wasm"))]
            let ticks = viso_view::close_tick_capture().unwrap_or_default();
            #[cfg(target_family = "wasm")]
            let ticks = Ticks::default();
            Some(Batch {
                id: capture.id,
                frames: capture.ready,
                dropped: capture.dropped,
                ticks,
            })
        }

        /// The capture's id, if one runs.
        #[cfg(feature = "hot-reload")]
        pub(crate) fn id(&self) -> Option<u32> {
            self.capture.as_ref().map(|c| c.id)
        }

        /// The frame's first phase begins.
        #[inline]
        pub(crate) fn begin_frame(&mut self) {
            if let Some(capture) = &mut self.capture {
                capture.began = Some(Instant::now());
            }
        }

        /// The frame being sampled targets the present at `target`.
        #[inline]
        pub(crate) fn targets(&mut self, target: Instant) {
            if let Some(capture) = &mut self.capture {
                capture.target = Some(target);
            }
        }

        /// Adds `value` to what the frame counted of `count`.
        #[inline]
        pub(crate) fn count(&mut self, count: Count, value: u64) {
            if let Some(capture) = &mut self.capture {
                let slot = &mut capture.counts[count as usize];
                *slot = Some(slot.unwrap_or(0) + value);
            }
        }

        /// Counts what grew of the cumulative counters since the frame
        /// before, and keeps them for the next.
        pub(crate) fn grew(&mut self, now: Baseline) {
            let Some(capture) = &mut self.capture else {
                return;
            };
            let before = std::mem::replace(&mut capture.baseline, now);
            for (count, now, before) in [
                (
                    Count::ReactiveEvals,
                    now.reactive_evals,
                    before.reactive_evals,
                ),
                (Count::DynamicEvals, now.dynamic_evals, before.dynamic_evals),
                (
                    Count::DynamicFallbacks,
                    now.dynamic_fallbacks,
                    before.dynamic_fallbacks,
                ),
                (
                    Count::ResourceLoads,
                    now.resource_loads,
                    before.resource_loads,
                ),
            ] {
                capture.counts[count as usize] = Some(now.saturating_sub(before));
            }
            if let (Some((made, bytes)), Some((made_before, bytes_before))) =
                (now.allocations, before.allocations)
            {
                capture.counts[Count::Allocations as usize] =
                    Some(made.saturating_sub(made_before));
                capture.counts[Count::AllocatedBytes as usize] =
                    Some(bytes.saturating_sub(bytes_before));
            }
        }

        /// The frame was presented in `epoch` of the backend that times
        /// frames, 0 when none does.
        pub(crate) fn presented(&mut self, epoch: u64) {
            if let Some(capture) = &mut self.capture
                && epoch != 0
                && epoch != capture.last_epoch
            {
                capture.presented = epoch;
                capture.last_epoch = epoch;
            }
        }

        /// The frame ended: samples it, its GPU time to come from `times`
        /// (as the backend's `finished_frame_times`), and hands over the
        /// batch due, if any.
        pub(crate) fn end_frame(
            &mut self,
            times: impl FnOnce(&mut Vec<(u64, u64)>),
        ) -> Option<Batch> {
            let capture = self.capture.as_mut()?;
            let end = Instant::now();
            let spans = SPANS.with(|spans| spans.replace([None; Span::COUNT]));
            let began = capture.began.take().unwrap_or(end);
            let began_at = nanos(began.saturating_duration_since(capture.origin));
            let input = spans[Span::Input as usize];
            let at = input.map_or(began_at, |t| t.start.min(began_at));
            if let Some(target) = capture.target.take() {
                let target_at = nanos(target.saturating_duration_since(capture.origin));
                if let Some(input) = input {
                    capture.counts[Count::InputToPresentMicros as usize] =
                        Some(target_at.saturating_sub(input.start) / 1_000);
                }
                capture.counts[Count::MissedPresents as usize] = Some(u64::from(end > target));
            }
            let mut sample = FrameSample {
                frame: capture.frame,
                at,
                nanos: input.map_or(0, |t| t.nanos) + nanos(end.saturating_duration_since(began)),
                counts: std::mem::replace(&mut capture.counts, [None; Count::COUNT]),
                ..FrameSample::default()
            };
            for (slot, span) in sample.spans.iter_mut().zip(spans) {
                *slot = span.map(|t| Timed {
                    start: t.start.saturating_sub(at),
                    nanos: t.nanos,
                });
            }
            capture.frame += 1;
            if capture.hud {
                capture.recent.push_back((sample.at, sample.nanos, None));
                while capture
                    .recent
                    .front()
                    .is_some_and(|&(at, ..)| at + HUD_SPAN < sample.at)
                {
                    capture.recent.pop_front();
                }
            }
            let presented = std::mem::take(&mut capture.presented);
            capture.held.push_back((sample, presented));
            capture.times.clear();
            times(&mut capture.times);
            for &(epoch, gpu) in &capture.times {
                if let Some((sample, _)) = capture.held.iter_mut().find(|(_, e)| *e == epoch) {
                    sample.gpu = Some(gpu);
                    if let Some(recent) = capture.recent.iter_mut().find(|r| r.0 == sample.at) {
                        recent.2 = Some(gpu);
                    }
                }
            }
            let last = capture.frame;
            while let Some((sample, epoch)) = capture.held.front() {
                let waited = last - sample.frame;
                if *epoch != 0 && sample.gpu.is_none() && waited <= GPU_WAIT {
                    break;
                }
                let (sample, _) = capture.held.pop_front().expect("a held sample");
                capture.keep(sample);
            }
            let due = capture.stream && capture.ready.len() >= BATCH_FRAMES
                || (!capture.ready.is_empty() && capture.batched.elapsed() >= BATCH_WAIT);
            if !due {
                return None;
            }
            capture.batched = end;
            Some(Batch {
                id: capture.id,
                frames: std::mem::take(&mut capture.ready),
                dropped: std::mem::take(&mut capture.dropped),
                ticks: take_ticks(),
            })
        }
    }

    #[cfg(feature = "hot-reload")]
    impl Profiler {
        /// The HUD's line when it is due to change: the frame times of the
        /// last second, every half second of frames.
        pub(crate) fn hud_line(&mut self) -> Option<String> {
            let capture = self.capture.as_mut().filter(|c| c.hud)?;
            let &(last, ..) = capture.recent.back()?;
            if capture.hud_at.is_some_and(|at| last < at + HUD_EVERY) {
                return None;
            }
            capture.hud_at = Some(last);
            let mut frames: Vec<u64> = capture.recent.iter().map(|r| r.1).collect();
            frames.sort_unstable();
            let rank = |p: f64| {
                frames[((p * frames.len() as f64).ceil() as usize).clamp(1, frames.len()) - 1]
            };
            let ms = |nanos: u64| nanos as f64 / 1e6;
            let mut line = format!(
                "frame {:.2} ms · p95 {:.2} ms",
                ms(rank(0.5)),
                ms(rank(0.95))
            );
            let gpu: Vec<u64> = capture.recent.iter().filter_map(|r| r.2).collect();
            if !gpu.is_empty() {
                let mean = gpu.iter().sum::<u64>() / gpu.len() as u64;
                line.push_str(&format!(" · gpu {:.2} ms", ms(mean)));
            }
            line.push_str(&format!(" · {} frames/s", frames.len()));
            Some(line)
        }
    }

    impl<A: Application> AppDriver<A> {
        /// The counters that only grow, as they stand.
        pub(crate) fn profile_baseline(&self) -> Baseline {
            let mut baseline = Baseline {
                resource_loads: self.assets.counters().decodes,
                allocations: crate::alloc::counts(),
                ..Baseline::default()
            };
            for ws in &self.windows {
                let counters = ws.bindings.counters();
                baseline.reactive_evals += counters.static_binding_eval();
                baseline.dynamic_evals += counters.dynamic_binding_eval();
                baseline.dynamic_fallbacks += counters.dynamic_fallback_nodes();
            }
            baseline
        }

        /// Counts the frame's work in every window, before its dirt is
        /// cleared and its text counters closed.
        pub(crate) fn count_frame(&mut self) {
            use viso_text::GlyphImageKind as Pool;
            for ws in &self.windows {
                let profiler = &mut self.profiler;
                profiler.count(Count::Nodes, ws.store.arena().live_count() as u64);
                profiler.count(Count::DirtyNodes, ws.store.dirty_count() as u64);
                profiler.count(Count::Measured, u64::from(ws.recompute.measured));
                profiler.count(Count::LaidOut, u64::from(ws.recompute.laid_out));
                profiler.count(Count::Painted, u64::from(ws.recompute.painted));
                if let Some(text) = &ws.text {
                    let c = text.counters();
                    profiler.count(Count::ShapedRuns, c.shaped_runs());
                    profiler.count(Count::GlyphRasters, c.rasters());
                    profiler.count(Count::GlyphUploadBytes, c.atlas_upload_bytes());
                    let r = text.residency();
                    for pool in [
                        Pool::MaskA8,
                        Pool::ScalableMtsdf,
                        Pool::ColorRgba8,
                        Pool::OutlineVector,
                    ] {
                        profiler.count(Count::GlyphCacheBytes, r.pool_resident_bytes(pool) as u64);
                        profiler.count(Count::AtlasPages, r.pool_page_count(pool) as u64);
                    }
                }
            }
            let now = self.profile_baseline();
            self.profiler.grew(now);
        }

        /// Begins sampling a frame, the launch window's GPU timing it.
        pub(crate) fn begin_profiled_frame(&mut self, cx: &RuntimeCx<'_>) {
            if !self.profiler.is_on() {
                return;
            }
            self.profiler.begin_frame();
            if let Some(timing) = cx.frame_timing() {
                self.profiler.targets(timing.target_present);
            }
            if let Some(gpu) = self.windows.first_mut().and_then(|ws| ws.gpu.as_mut()) {
                gpu.backend.time_frames(true);
            }
        }

        /// Samples the frame that ended, hands over the batch due and
        /// redraws the HUD when its line changed.
        pub(crate) fn end_profiled_frame(&mut self, cx: &mut RuntimeCx<'_>) {
            if !self.profiler.is_on() {
                return;
            }
            let gpu = self.windows.first_mut().and_then(|ws| ws.gpu.as_mut());
            let batch = self.profiler.end_frame(|out| {
                if let Some(gpu) = gpu {
                    gpu.backend.finished_frame_times(out);
                }
            });
            if let Some(batch) = batch {
                self.hand_over(batch, false);
            }
            #[cfg(feature = "hot-reload")]
            if let Some(line) = self.profiler.hud_line() {
                self.show_hud(Some(&line), cx);
            }
            #[cfg(feature = "hot-reload")]
            if let (Some(driving), Some(ws)) = (&mut self.profiler.driving, self.windows.first()) {
                driving.steps += 1;
                driving.post(ws.window, driving.steps % 2 == 1, cx);
                cx.request_redraw(ws.window);
            }
            #[cfg(not(feature = "hot-reload"))]
            let _ = cx;
        }

        /// Draws `line` over every window, or removes it, redrawing them.
        #[cfg(feature = "hot-reload")]
        pub(crate) fn show_hud(&mut self, line: Option<&str>, cx: &mut RuntimeCx<'_>) {
            let mut scratch = Vec::new();
            for ws in &mut self.windows {
                if line.is_some() || ws.dev_hud.is_some() {
                    crate::hot_reload::overlay::show_hud(ws, line, &mut scratch);
                    cx.request_redraw(ws.window);
                }
            }
        }

        /// Starts the capture `id`, ending the one under way; with `drive`,
        /// it puts the launch window through that change.
        #[cfg(feature = "hot-reload")]
        pub(crate) fn start_profile(
            &mut self,
            id: u32,
            hud: bool,
            stream: bool,
            drive: Option<ProfileDrive>,
            cx: &mut RuntimeCx<'_>,
        ) {
            self.stop_driving(cx);
            let baseline = self.profile_baseline();
            if let Some(ended) = self.profiler.start(id, hud, stream, baseline) {
                self.hand_over(ended, true);
            }
            if let (Some(drive), Some(ws)) = (drive, self.windows.first()) {
                let (w, h) = ws.surface_size;
                self.profiler.driving = Some(Driving {
                    drive,
                    steps: 0,
                    home: (ws.dpi.max(f32::MIN_POSITIVE), w, h),
                });
                cx.request_redraw(ws.window);
            }
        }

        /// Takes the launch window back to how it was before a capture drove
        /// it.
        #[cfg(feature = "hot-reload")]
        fn stop_driving(&mut self, cx: &mut RuntimeCx<'_>) {
            if let (Some(driving), Some(ws)) = (self.profiler.driving.take(), self.windows.first())
            {
                if driving.drive != ProfileDrive::Recreate {
                    driving.post(ws.window, false, cx);
                }
                cx.request_redraw(ws.window);
            }
        }

        /// Ends the capture `id`, handing over what it holds; a capture not
        /// under way ends with nothing.
        #[cfg(feature = "hot-reload")]
        pub(crate) fn end_profile(&mut self, id: u32, cx: &mut RuntimeCx<'_>) {
            if self.profiler.id() != Some(id) {
                return self.hand_over(
                    Batch {
                        id,
                        ..Batch::default()
                    },
                    true,
                );
            }
            self.stop_driving(cx);
            if let Some(gpu) = self.windows.first_mut().and_then(|ws| ws.gpu.as_mut()) {
                gpu.backend.time_frames(false);
            }
            if let Some(ended) = self.profiler.end() {
                self.hand_over(ended, true);
            }
        }

        fn hand_over(&mut self, batch: Batch, done: bool) {
            #[cfg(feature = "hot-reload")]
            self.hot_reload.send_profile(batch, done);
            #[cfg(not(feature = "hot-reload"))]
            let _ = (batch.id, done);
        }
    }

    impl Capture {
        fn keep(&mut self, sample: FrameSample) {
            if self.ready.len() < MAX_FRAMES {
                self.ready.push(sample);
            } else {
                self.dropped = self.dropped.saturating_add(1);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn frame(profiler: &mut Profiler, epoch: u64, times: &[(u64, u64)]) -> Option<Batch> {
            profiler.begin_frame();
            {
                let _layout = time(Span::Layout);
            }
            profiler.count(Count::Nodes, 3);
            profiler.count(Count::Nodes, 2);
            profiler.presented(epoch);
            profiler.end_frame(|out| out.extend_from_slice(times))
        }

        #[test]
        fn a_frame_is_sampled_only_while_a_capture_runs() {
            let mut profiler = Profiler::default();
            assert!(frame(&mut profiler, 0, &[]).is_none());
            profiler.start(7, false, true, Baseline::default());
            for _ in 0..BATCH_FRAMES - 1 {
                assert!(frame(&mut profiler, 0, &[]).is_none());
            }
            let batch = frame(&mut profiler, 0, &[]).expect("a batch");
            let samples = batch.frames;
            assert_eq!(
                (batch.id, samples.len(), batch.dropped),
                (7, BATCH_FRAMES, 0)
            );
            let first = &samples[0];
            assert_eq!(first.frame, 0);
            assert_eq!(first.count(Count::Nodes), Some(5));
            assert!(first.span(Span::Layout).is_some());
            assert!(first.span(Span::Paint).is_none());
            assert_eq!(samples[1].frame, 1);
            assert!(profiler.end().is_some_and(|rest| rest.frames.is_empty()));
            assert!(time(Span::Input).started.is_none());
        }

        #[test]
        fn a_sample_waits_for_its_gpu_time_a_few_frames_at_most() {
            let mut profiler = Profiler::default();
            profiler.start(1, false, true, Baseline::default());
            frame(&mut profiler, 10, &[]);
            frame(&mut profiler, 11, &[(10, 500)]);
            let samples = profiler.end().expect("the capture").frames;
            assert_eq!(samples[0].gpu, Some(500));
            assert_eq!(samples[1].gpu, None);

            profiler.start(2, false, true, Baseline::default());
            for epoch in 20..20 + GPU_WAIT + 1 {
                frame(&mut profiler, epoch, &[]);
            }
            let capture = profiler.capture.as_ref().expect("the capture");
            assert_eq!(capture.ready.len(), 1);
            assert!(capture.ready[0].gpu.is_none());
        }

        #[cfg(not(target_family = "wasm"))]
        #[test]
        fn a_capture_takes_the_ticks_the_games_hand_it() {
            use viso_view::profile::{TickSample, Ticks};
            let ticks = |n: u64| Ticks {
                names: vec!["fixed_update".into()],
                samples: vec![TickSample {
                    tick: n,
                    ..TickSample::default()
                }],
                dropped: 0,
            };
            let mut profiler = Profiler::default();
            viso_view::hand_over_ticks(ticks(0));
            profiler.start(1, false, true, Baseline::default());
            assert!(viso_view::tick_capture().is_some());
            viso_view::hand_over_ticks(ticks(1));
            let mut batch = None;
            for _ in 0..BATCH_FRAMES {
                batch = batch.or(frame(&mut profiler, 0, &[]));
            }
            let batch = batch.expect("a batch");
            assert_eq!(
                batch
                    .ticks
                    .samples
                    .iter()
                    .map(|t| t.tick)
                    .collect::<Vec<_>>(),
                [1]
            );
            viso_view::hand_over_ticks(ticks(2));
            let rest = profiler.end().expect("the capture");
            assert_eq!(rest.ticks.samples[0].tick, 2);
            assert!(viso_view::tick_capture().is_none());
        }

        #[test]
        fn what_only_grows_is_counted_by_what_it_grew() {
            let mut profiler = Profiler::default();
            let at = |evals| Baseline {
                reactive_evals: evals,
                ..Baseline::default()
            };
            profiler.start(1, false, true, at(100));
            profiler.begin_frame();
            profiler.grew(at(130));
            profiler.end_frame(|_| {});
            let samples = profiler.end().expect("the capture").frames;
            assert_eq!(samples[0].count(Count::ReactiveEvals), Some(30));
        }

        #[test]
        fn allocations_are_counted_only_with_a_counting_allocator() {
            let mut profiler = Profiler::default();
            let at = |allocations| Baseline {
                allocations,
                ..Baseline::default()
            };
            profiler.start(1, false, true, at(None));
            profiler.begin_frame();
            profiler.grew(at(None));
            profiler.end_frame(|_| {});
            profiler.begin_frame();
            profiler.grew(at(Some((10, 640))));
            profiler.end_frame(|_| {});
            profiler.begin_frame();
            profiler.grew(at(Some((13, 700))));
            profiler.end_frame(|_| {});
            let samples = profiler.end().expect("the capture").frames;
            assert_eq!(samples[0].count(Count::Allocations), None);
            assert_eq!(samples[1].count(Count::Allocations), None);
            assert_eq!(samples[2].count(Count::Allocations), Some(3));
            assert_eq!(samples[2].count(Count::AllocatedBytes), Some(60));
        }
    }
}
