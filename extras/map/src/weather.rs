//! Weather layers: a radar loop — a time series of raster frames played in
//! order and crossfaded — and wind particles advected through a field of
//! wind vectors, drawn as fading trails.
//!
//! Both are plain data here: [`Radar::weights`] says how much of each
//! frame shows at a time, [`Particles::step`] moves the particles and
//! [`Particles::trails`] lays their trails into a mesh in view points. The
//! map view plays them ([`MapView::radar`](crate::MapView::radar),
//! [`MapView::wind`](crate::MapView::wind)).

use std::sync::Arc;

use viso_render::MeshVertex;
use viso_ui::{BuildCx, StateId, StateValue};

use crate::camera::View;
use crate::geo::{LngLat, LngLatBounds, WorldPoint};
use crate::raster::RasterSource;
use crate::style::Color;

/// A radar loop: frames of one raster each, at their times, played in
/// time order with a crossfade between neighbours.
#[derive(Debug, Clone)]
pub struct Radar {
    /// The frames by time (seconds, any epoch), sorted.
    pub frames: Vec<(f64, RasterSource)>,
    /// The opacity a whole frame shows at.
    pub opacity: f32,
    /// How much of each step between frames crossfades, `0` (a cut) to `1`
    /// (always blending).
    pub fade: f32,
    /// Seconds of the series played per second.
    pub rate: f64,
    /// Seconds held on the last frame before playing from the first again;
    /// `None` stops there.
    pub repeat: Option<f64>,
}

impl Radar {
    /// The loop of `frames`, by time, at full opacity, a third of each step
    /// crossfading, ten minutes of the series a second, looping after a
    /// second's pause.
    pub fn new(frames: impl IntoIterator<Item = (f64, RasterSource)>) -> Self {
        let mut frames: Vec<(f64, RasterSource)> = frames.into_iter().collect();
        frames.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self {
            frames,
            opacity: 1.0,
            fade: 1.0 / 3.0,
            rate: 600.0,
            repeat: Some(1.0),
        }
    }

    /// At `opacity`.
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    /// Crossfading over `fade` of each step.
    pub fn fade(mut self, fade: f32) -> Self {
        self.fade = fade.clamp(0.0, 1.0);
        self
    }

    /// Playing `rate` seconds of the series a second.
    pub fn rate(mut self, rate: f64) -> Self {
        self.rate = rate.max(0.0);
        self
    }

    /// Looping after `pause` seconds on the last frame, or stopping there.
    pub fn repeat(mut self, pause: Option<f64>) -> Self {
        self.repeat = pause.map(|p| p.max(0.0));
        self
    }

    /// The times of its first and last frames.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((self.frames.first()?.0, self.frames.last()?.0))
    }

    /// How much of each frame shows at `time`, `0` to `1`: the frame at or
    /// before it, fading into the next over the last `fade` of the step.
    pub fn weights(&self, time: f64, out: &mut Vec<f32>) {
        out.clear();
        out.resize(self.frames.len(), 0.0);
        let Some((first, last)) = self.span() else {
            return;
        };
        let t = time.clamp(first, last);
        let i = self
            .frames
            .partition_point(|(ft, _)| *ft <= t)
            .saturating_sub(1)
            .min(self.frames.len() - 1);
        if i + 1 >= self.frames.len() {
            out[i] = 1.0;
            return;
        }
        let (a, b) = (self.frames[i].0, self.frames[i + 1].0);
        let frac = if b > a {
            ((t - a) / (b - a)) as f32
        } else {
            1.0
        };
        let fade = self.fade.max(1e-6);
        let mix = ((frac - (1.0 - fade)) / fade).clamp(0.0, 1.0);
        // An eased blend: the change starts and ends gently.
        let mix = mix * mix * (3.0 - 2.0 * mix);
        out[i] = 1.0 - mix;
        out[i + 1] = mix;
    }

    /// The time after `time` once `dt` seconds have played; past the last
    /// frame, held there for the pause and then back at the first.
    pub fn advance(&self, time: f64, dt: f64) -> f64 {
        let Some((first, last)) = self.span() else {
            return time;
        };
        let t = time + dt * self.rate;
        match self.repeat {
            Some(pause) if t > last => {
                let held = (t - last) / self.rate.max(1e-9);
                if held >= pause { first } else { t }
            }
            _ => t.min(last),
        }
    }

    /// Whether, playing, it has stopped at its last frame.
    pub fn ended(&self, time: f64) -> bool {
        self.repeat.is_none() && self.span().is_some_and(|(_, last)| time >= last)
    }
}

/// The cells a view writes its radar's playback into, for a timeline to
/// bind: the time since the first frame, in seconds, and whether it plays.
/// Writing either seeks or starts and stops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadarCells {
    pub time: StateId,
    pub playing: StateId,
}

impl RadarCells {
    /// Fresh cells, at the first frame, playing or not.
    pub fn new(cx: &mut BuildCx<'_>, playing: bool) -> Self {
        Self {
            time: cx.state(StateValue::Float(0.0)),
            playing: cx.state(StateValue::Bool(playing)),
        }
    }
}

/// Wind on a grid over a box of places: east (`u`) and north (`v`)
/// components in meters a second, rows from the north.
#[derive(Debug, Clone, PartialEq)]
pub struct WindField {
    pub bounds: LngLatBounds,
    pub width: u32,
    pub height: u32,
    pub u: Vec<f32>,
    pub v: Vec<f32>,
}

impl WindField {
    /// A field of `width × height` samples over `bounds`, the corners'
    /// samples at the box's corners; `None` when the sizes disagree.
    pub fn new(
        bounds: LngLatBounds,
        width: u32,
        height: u32,
        u: Vec<f32>,
        v: Vec<f32>,
    ) -> Option<Self> {
        let n = width as usize * height as usize;
        (width >= 2 && height >= 2 && u.len() == n && v.len() == n).then_some(Self {
            bounds,
            width,
            height,
            u,
            v,
        })
    }

    /// A field read from an image whose red channel holds `u` and green
    /// holds `v`, each mapped from `0..=255` onto `range` — the encoding
    /// wind maps ship as PNG.
    pub fn from_rgba(
        bounds: LngLatBounds,
        width: u32,
        height: u32,
        rgba: &[u8],
        range: (f32, f32),
    ) -> Option<Self> {
        let n = width as usize * height as usize;
        if rgba.len() < n * 4 {
            return None;
        }
        let at = |c: u8| range.0 + (range.1 - range.0) * f32::from(c) / 255.0;
        let px = rgba.as_chunks::<4>().0;
        let u = px[..n].iter().map(|p| at(p[0])).collect();
        let v = px[..n].iter().map(|p| at(p[1])).collect();
        Self::new(bounds, width, height, u, v)
    }

    /// The wind at `at`, between samples; `None` outside the box.
    #[inline]
    pub fn sample(&self, at: LngLat) -> Option<[f32; 2]> {
        let b = self.bounds;
        let fx = (at.lon - b.west) / (b.east - b.west);
        let fy = (b.north - at.lat) / (b.north - b.south);
        if !(0.0..=1.0).contains(&fx) || !(0.0..=1.0).contains(&fy) {
            return None;
        }
        let x = fx * f64::from(self.width - 1);
        let y = fy * f64::from(self.height - 1);
        let (x0, y0) = (
            (x as u32).min(self.width - 2),
            (y as u32).min(self.height - 2),
        );
        let (tx, ty) = ((x - f64::from(x0)) as f32, (y - f64::from(y0)) as f32);
        let w = self.width as usize;
        let i = y0 as usize * w + x0 as usize;
        let lerp = |g: &[f32]| {
            let top = g[i] + (g[i + 1] - g[i]) * tx;
            let bottom = g[i + w] + (g[i + w + 1] - g[i + w]) * tx;
            top + (bottom - top) * ty
        };
        Some([lerp(&self.u), lerp(&self.v)])
    }
}

/// How wind particles move and look.
#[derive(Debug, Clone)]
pub struct Wind {
    pub field: Arc<WindField>,
    /// Particles alive at once.
    pub particles: u32,
    /// Points of the view a particle moves per second per meter a second
    /// of wind, whatever the zoom.
    pub speed: f32,
    /// Positions a trail remembers, its head included.
    pub trail: u32,
    /// Seconds a particle lives, at most, before it starts afresh.
    pub life: f32,
    /// The width of a trail's head, in points.
    pub width: f32,
    /// Colors by wind speed: `(meters a second, color)`, rising.
    pub ramp: Vec<(f32, Color)>,
    pub seed: u64,
}

impl Wind {
    /// Particles through `field`: four thousand, eight-point trails, a
    /// calm-to-gale ramp of blue through green and yellow to red.
    pub fn new(field: Arc<WindField>) -> Self {
        Self {
            field,
            particles: 4000,
            speed: 3.0,
            trail: 8,
            life: 4.0,
            width: 1.5,
            ramp: vec![
                (0.0, Color::rgba(98, 113, 183, 0.9)),
                (5.0, Color::rgba(57, 146, 131, 0.9)),
                (10.0, Color::rgba(74, 180, 71, 0.9)),
                (15.0, Color::rgba(227, 211, 60, 0.95)),
                (20.0, Color::rgba(232, 113, 41, 1.0)),
                (30.0, Color::rgba(209, 48, 48, 1.0)),
            ],
            seed: 0x5eed,
        }
    }

    /// With `n` particles.
    pub fn particles(mut self, n: u32) -> Self {
        self.particles = n;
        self
    }

    /// Trails of `n` positions.
    pub fn trail(mut self, n: u32) -> Self {
        self.trail = n.clamp(2, 32);
        self
    }

    /// Moving `speed` points a second per meter a second.
    pub fn speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    /// Starting from random seed `seed`.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// The color of wind `speed` meters a second, linear RGBA.
    pub fn color(&self, speed: f32) -> [f32; 4] {
        let r = &self.ramp;
        let Some(first) = r.first() else {
            return [1.0; 4];
        };
        if speed <= first.0 {
            return first.1.linear(1.0);
        }
        for w in r.windows(2) {
            let ((a, ca), (b, cb)) = (w[0], w[1]);
            if speed <= b {
                let t = ((speed - a) / (b - a).max(1e-6)).clamp(0.0, 1.0);
                let (x, y) = (ca.linear(1.0), cb.linear(1.0));
                return std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t);
            }
        }
        r[r.len() - 1].1.linear(1.0)
    }
}

/// A seeded generator: the same seed gives the same particles.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in `0..1`.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Wind particles: where each is and was, how old, and how fast its wind.
/// Positions are world points, so a particle stays on its place as the
/// camera moves.
#[derive(Debug, Clone)]
pub struct Particles {
    rng: Rng,
    /// The positions each particle remembers, `trail` per particle, the
    /// newest at `head`.
    pub positions: Vec<WorldPoint>,
    pub trail: usize,
    pub head: usize,
    pub age: Vec<f32>,
    pub life: Vec<f32>,
    /// The wind speed under each particle, meters a second.
    pub speeds: Vec<f32>,
    /// Positions each particle has been at since it started, at most its
    /// trail's.
    pub filled: Vec<u8>,
}

impl Particles {
    /// `wind`'s particles, not yet placed: each starts at the next step.
    pub fn new(wind: &Wind) -> Self {
        let n = wind.particles as usize;
        let trail = wind.trail.clamp(2, 32) as usize;
        Self {
            rng: Rng(wind.seed),
            positions: vec![WorldPoint::new(0.0, 0.0); n * trail],
            trail,
            head: 0,
            age: vec![f32::INFINITY; n],
            life: vec![0.0; n],
            speeds: vec![0.0; n],
            filled: vec![0; n],
        }
    }

    /// The particles.
    pub fn len(&self) -> usize {
        self.age.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.age.is_empty()
    }

    /// Particle `i`'s newest position.
    pub fn at(&self, i: usize) -> WorldPoint {
        self.positions[i * self.trail + self.head]
    }

    fn spawn(&mut self, i: usize, wind: &Wind, lo: WorldPoint, hi: WorldPoint) {
        let p = WorldPoint::new(
            lo.x + (hi.x - lo.x) * self.rng.unit(),
            lo.y + (hi.y - lo.y) * self.rng.unit(),
        );
        let t = self.trail;
        self.positions[i * t..(i + 1) * t].fill(p);
        self.age[i] = 0.0;
        // Lives of varied length, so the particles do not start afresh
        // together.
        self.life[i] = wind.life * (0.5 + 0.5 * self.rng.unit() as f32);
        self.filled[i] = 1;
        self.speeds[i] = 0.0;
    }

    /// Moves every particle `dt` seconds through `wind`, at the speed it
    /// shows at in `view`; a particle that left the view, the field or its
    /// life starts afresh at a random point of the view.
    pub fn step(&mut self, wind: &Wind, view: &View, dt: f32) {
        let (lo, hi) = view.world_box();
        let t = self.trail;
        let next = (self.head + 1) % t;
        // World units per point of the view.
        let per_point = 1.0 / view.camera.scale();
        let reach = f64::from(wind.speed * dt) * per_point;
        for i in 0..self.len() {
            let p = self.positions[i * t + self.head];
            let alive = self.age[i] < self.life[i]
                && (lo.x..=hi.x).contains(&p.x)
                && (lo.y..=hi.y).contains(&p.y);
            let w = if alive {
                wind.field.sample(p.to_lng_lat())
            } else {
                None
            };
            let Some([u, v]) = w else {
                self.spawn(i, wind, lo, hi);
                continue;
            };
            // East and north, as world x and y (y grows south).
            let q = WorldPoint::new(p.x + f64::from(u) * reach, p.y - f64::from(v) * reach);
            self.positions[i * t + next] = q;
            self.age[i] += dt;
            self.speeds[i] = u.hypot(v);
            self.filled[i] = (self.filled[i] + 1).min(t as u8);
        }
        self.head = next;
    }

    /// Lays every particle's trail into `vertices` and `indices`, in the
    /// points of `view`: a strip from its oldest position to its newest,
    /// widening and brightening toward the head, colored by its wind's
    /// speed and fading in and out over its life. The indices only change
    /// with the particle count; `indices` is filled when it is empty.
    pub fn trails(
        &self,
        wind: &Wind,
        view: &View,
        vertices: &mut Vec<MeshVertex>,
        indices: &mut Vec<u32>,
    ) {
        let t = self.trail;
        let per = 3 * t;
        vertices.clear();
        vertices.reserve(self.len() * per);
        if indices.len() != self.len() * (t - 1) * 12 {
            indices.clear();
            for i in 0..self.len() as u32 {
                let base = i * per as u32;
                for k in 0..t as u32 - 1 {
                    let a = base + k * 3;
                    let b = a + 3;
                    // Left fringe to center, center to right fringe.
                    indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
                    indices.extend_from_slice(&[a + 1, b + 1, a + 2, a + 2, b + 1, b + 2]);
                }
            }
        }
        let half = wind.width * 0.5;
        let mut pts = [[0.0f32; 2]; 32];
        for i in 0..self.len() {
            let filled = usize::from(self.filled[i]).max(1);
            // Oldest first; positions not yet filled repeat the oldest.
            for (k, pt) in pts.iter_mut().enumerate().take(t) {
                let back = (t - 1 - k).min(filled - 1);
                let at = (self.head + t - back) % t;
                let p = view.to_view(self.positions[i * t + at]);
                *pt = [p[0] as f32, p[1] as f32];
            }
            let life = self.life[i].max(1e-3);
            let age = self.age[i];
            // In over the first fifth of its life, out over the last.
            let fade = (age / (0.2 * life))
                .min((life - age) / (0.2 * life))
                .clamp(0.0, 1.0);
            let color = wind.color(self.speeds[i]);
            for k in 0..t {
                let p = pts[k];
                let (a, b) = if k + 1 < t {
                    (p, pts[k + 1])
                } else {
                    (pts[k - 1], p)
                };
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let len = dx.hypot(dy);
                let n = if len > 1e-4 {
                    [-dy / len, dx / len]
                } else {
                    [0.0, 0.0]
                };
                let along = k as f32 / (t - 1) as f32;
                let w = half * (0.35 + 0.65 * along) + crate::tess::AA;
                let a = color[3] * along * fade;
                let c = [color[0], color[1], color[2], a];
                vertices.push(MeshVertex {
                    extrude: [-n[0] * w, -n[1] * w],
                    ..MeshVertex::new(p, c, 0.0)
                });
                vertices.push(MeshVertex::new(p, c, 1.0));
                vertices.push(MeshVertex {
                    extrude: [n[0] * w, n[1] * w],
                    ..MeshVertex::new(p, c, 0.0)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;
    use crate::source::MemorySource;

    fn radar(times: &[f64]) -> Radar {
        Radar::new(
            times
                .iter()
                .map(|&t| (t, RasterSource::new(MemorySource::new(), 0, 8))),
        )
    }

    #[test]
    fn radar_frames_hold_then_crossfade_to_the_next() {
        let r = radar(&[600.0, 0.0, 300.0]).fade(0.5);
        assert_eq!(r.span(), Some((0.0, 600.0)));
        let mut w = Vec::new();
        r.weights(0.0, &mut w);
        assert_eq!(w, [1.0, 0.0, 0.0]);
        r.weights(100.0, &mut w);
        assert_eq!(w, [1.0, 0.0, 0.0]);
        // Halfway through the fade, half each.
        r.weights(225.0, &mut w);
        assert!(
            (w[0] - 0.5).abs() < 1e-6 && (w[1] - 0.5).abs() < 1e-6,
            "{w:?}"
        );
        r.weights(300.0, &mut w);
        assert_eq!(w, [0.0, 1.0, 0.0]);
        r.weights(9999.0, &mut w);
        assert_eq!(w, [0.0, 0.0, 1.0]);
        // Every weight set sums to one.
        for t in (0..=60).map(|k| f64::from(k) * 10.0) {
            r.weights(t, &mut w);
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn a_radar_loop_plays_holds_and_starts_again() {
        let r = radar(&[0.0, 300.0, 600.0]).rate(600.0).repeat(Some(0.5));
        assert_eq!(r.advance(0.0, 0.5), 300.0);
        // Past the end it holds for the pause, then starts again.
        let t = r.advance(600.0, 0.25);
        assert!(t > 600.0);
        assert_eq!(r.advance(t, 0.3), 0.0);
        let once = r.clone().repeat(None);
        assert_eq!(once.advance(500.0, 1.0), 600.0);
        assert!(once.ended(600.0) && !r.ended(600.0));
    }

    fn field() -> Arc<WindField> {
        // A westerly of 10 m/s over Europe, stronger to the north.
        let (w, h) = (9, 7);
        let u = (0..w * h).map(|i| 10.0 + (h - 1 - i / w) as f32).collect();
        let v = vec![2.0; (w * h) as usize];
        Arc::new(
            WindField::new(
                LngLatBounds {
                    west: -10.0,
                    south: 35.0,
                    east: 30.0,
                    north: 60.0,
                },
                w,
                h,
                u,
                v,
            )
            .unwrap(),
        )
    }

    #[test]
    fn a_field_samples_between_its_points() {
        let f = field();
        let [u, v] = f.sample(LngLat::new(-10.0, 60.0)).unwrap();
        assert_eq!((u, v), (16.0, 2.0));
        let [u, _] = f.sample(LngLat::new(10.0, 35.0)).unwrap();
        assert_eq!(u, 10.0);
        let [u, _] = f.sample(LngLat::new(0.0, 47.5)).unwrap();
        assert!((u - 13.0).abs() < 1e-4, "{u}");
        assert!(f.sample(LngLat::new(40.0, 50.0)).is_none());
        let rgba = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 128, 128, 0, 255, 0, 0, 0, 255,
        ];
        let g = WindField::from_rgba(f.bounds, 2, 2, &rgba, (-20.0, 20.0)).unwrap();
        assert_eq!(g.u[0], 20.0);
        assert_eq!(g.v[1], 20.0);
    }

    fn view() -> View {
        View::new(Camera::new(LngLat::new(10.0, 48.0), 5.0), [400.0, 300.0])
    }

    #[test]
    fn particles_advect_downwind_and_the_same_seed_steps_the_same() {
        let wind = Wind::new(field()).particles(500).seed(42);
        let view = view();
        let mut a = Particles::new(&wind);
        let mut b = Particles::new(&wind);
        a.step(&wind, &view, 1.0 / 60.0);
        b.step(&wind, &view, 1.0 / 60.0);
        let start: Vec<WorldPoint> = (0..a.len()).map(|i| a.at(i)).collect();
        for _ in 0..30 {
            a.step(&wind, &view, 1.0 / 60.0);
            b.step(&wind, &view, 1.0 / 60.0);
        }
        assert_eq!(a.positions, b.positions);
        assert_eq!(a.age, b.age);
        // A westerly with a southerly part: east and north, by the speed
        // the view shows at.
        let moved = (0..a.len())
            .filter(|&i| a.age[i] >= 0.499)
            .map(|i| (a.at(i).x - start[i].x, a.at(i).y - start[i].y))
            .collect::<Vec<_>>();
        assert!(moved.len() > 100, "{}", moved.len());
        let per_point = 1.0 / view.camera.scale();
        for (dx, dy) in moved {
            assert!(dx > 0.0 && dy < 0.0);
            let points = dx / per_point;
            // 0.5 s at 3 pt/s per m/s of 10–16 m/s.
            assert!((14.0..=25.0).contains(&points), "{points}");
        }
        // Another seed starts elsewhere.
        let mut c = Particles::new(&wind.clone().seed(7));
        c.step(&wind, &view, 1.0 / 60.0);
        assert_ne!(c.at(0), b.at(0));
    }

    #[test]
    fn trails_lay_three_vertices_a_position_fading_to_the_tail() {
        let wind = Wind::new(field()).particles(50).trail(6);
        let view = view();
        let mut p = Particles::new(&wind);
        for _ in 0..40 {
            p.step(&wind, &view, 1.0 / 30.0);
        }
        let (mut v, mut ix) = (Vec::new(), Vec::new());
        p.trails(&wind, &view, &mut v, &mut ix);
        assert_eq!(v.len(), 50 * 6 * 3);
        assert_eq!(ix.len(), 50 * 5 * 12);
        assert!(ix.iter().all(|&i| (i as usize) < v.len()));
        // The tail is clear, the head shows.
        let first = &v[..18];
        assert_eq!(first[1].color[3], 0.0);
        assert!(v.chunks(18).any(|c| c[16].color[3] > 0.3));
        let again = ix.clone();
        p.trails(&wind, &view, &mut v, &mut ix);
        assert_eq!(ix, again);
    }
}
