//! Sequences: cutscenes a game builds as a constant and plays on its stage
//! with `kit.sequence(SEQUENCE)`. A sequence is a script over its own
//! clock: camera shots the view moves through, fades, letterbox bars,
//! sounds, shakes, captions and animation parameters of the entities cast
//! in its roles.
//!
//! - Shots, in time order, run as one smooth path through their eyes and
//!   the points they look at, easing out of the first and into the last; a
//!   cut jumps to its shot and starts a new path. A shot `on` a role is
//!   placed from where its entity is drawn, so the camera follows it.
//! - The view eases over from the game's camera as the sequence starts and
//!   back to it as it ends, over the blend's seconds.
//! - Fades and bars ramp from what they were to what they ask for; what the
//!   sequence leaves them at, they stay at.
//! - Sounds, shakes and captions happen as the clock passes them; a seek or
//!   a skip passes them by. Animation parameters are set as it passes them,
//!   a seek or a skip setting those it passes.
//!
//! Its clock runs with the frames; nothing in the Simulation reads it, so
//! it uses the host's floating-point functions freely. A game that waits
//! for its end counts its [`Script::seconds`].

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use super::Sfx;
use super::camera::CameraView;
use super::debris::BurstSpec;
use crate::world::EntityId;
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::native::{NativeError, NativeFunction, NativeObject, Obj, Vec3};

/// The most roles a sequence casts.
pub const MAX_ROLES: usize = 16;
/// The most shots, beats and ramps a sequence holds, each.
pub const MAX_ITEMS: usize = 4096;

/// A camera shot: at `at` seconds the eye at `eye`, looking at `look`,
/// through a field of view of `fov` degrees (`0` for the game camera's).
/// On a role, both are offsets from where its entity is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shot {
    pub at: f32,
    pub eye: [f32; 3],
    pub look: [f32; 3],
    pub fov: f32,
    pub on: Option<u8>,
    /// Whether the camera jumps to it rather than moving.
    pub cut: bool,
}

/// What happens as the clock passes a moment.
#[derive(Debug, Clone, PartialEq)]
pub enum Beat {
    Sound(Sfx),
    Shake {
        strength: f32,
        seconds: f32,
    },
    /// A caption across the bottom for `seconds`.
    Say {
        seconds: f32,
        text: Box<str>,
    },
    /// An animation parameter of a role's entity.
    Param {
        role: u8,
        name: Box<str>,
        value: f32,
    },
    /// A burst of debris: a seek past it shows it as old as it is by then.
    Debris(BurstSpec),
}

/// A ramp from what a value was to `to` over `seconds`, from `at`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp<T> {
    pub at: f32,
    pub seconds: f32,
    pub to: T,
}

/// A sequence's script.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Script {
    /// The roles its shots and parameters name, by index.
    pub roles: Vec<Box<str>>,
    /// In time order.
    pub shots: Vec<Shot>,
    /// In time order, those at one moment in the order they were added.
    pub beats: Vec<(f32, Beat)>,
    /// The fade's color and amount, and the bars', in time order.
    pub fades: Vec<Ramp<[f32; 4]>>,
    pub bars: Vec<Ramp<f32>>,
    /// The seconds the view takes to ease over from the game camera and
    /// back.
    pub blend: [f32; 2],
    /// Its length, `None` for where its last part ends.
    pub end: Option<f32>,
}

/// Smoothstep of `u` in `0..=1`.
fn ease(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn lerp3(a: [f32; 3], b: [f32; 3], w: f32) -> [f32; 3] {
    core::array::from_fn(|i| a[i] + (b[i] - a[i]) * w)
}

/// The value of `ramps` at `t`, from `base`, through `mix`.
fn ramped<T: Copy>(ramps: &[Ramp<T>], t: f32, base: T, mix: impl Fn(T, T, f32) -> T) -> T {
    let mut v = base;
    for (i, r) in ramps.iter().enumerate() {
        if t < r.at {
            break;
        }
        // Where the next takes over, this one stops.
        let until = ramps.get(i + 1).map_or(t, |n| n.at.min(t));
        let u = if r.seconds > 0.0 {
            (until - r.at) / r.seconds
        } else {
            1.0
        };
        v = mix(v, r.to, ease(u));
    }
    v
}

impl Script {
    /// How long it runs.
    pub fn seconds(&self) -> f32 {
        self.end.unwrap_or_else(|| {
            let shots = self.shots.last().map_or(0.0, |s| s.at);
            let beats = self.beats.iter().map(|(at, b)| match b {
                Beat::Say { seconds, .. } => at + seconds,
                _ => *at,
            });
            let ramps = self
                .fades
                .iter()
                .map(|r| r.at + r.seconds)
                .chain(self.bars.iter().map(|r| r.at + r.seconds));
            beats.chain(ramps).fold(shots, f32::max)
        })
    }

    /// The camera's eye, the point it looks at and its field of view at
    /// `t`, `fov` for a shot's own of none; each shot's places offset by
    /// what `from` gives for its role (or none); `None` without shots.
    pub fn shot_at(
        &self,
        t: f32,
        fov: f32,
        from: impl Fn(Option<u8>) -> [f32; 3],
    ) -> Option<([f32; 3], [f32; 3], f32)> {
        let shots = &self.shots;
        let key = |s: &Shot| {
            let by = from(s.on);
            (
                core::array::from_fn::<f32, 3, _>(|i| s.eye[i] + by[i]),
                core::array::from_fn::<f32, 3, _>(|i| s.look[i] + by[i]),
                if s.fov > 0.0 { s.fov } else { fov },
            )
        };
        if shots.is_empty() {
            return None;
        }
        let i = shots.partition_point(|s| s.at <= t).saturating_sub(1);
        let a = &shots[i];
        let Some(b) = shots.get(i + 1).filter(|b| !b.cut && b.at > a.at) else {
            return Some(key(a));
        };
        let h = b.at - a.at;
        let (pa, pb) = (key(a), key(b));
        // The velocity at a shot within a path, zero at its ends.
        let slope = |j: usize| -> Option<([f32; 3], [f32; 3], f32)> {
            let (before, after) = (j.checked_sub(1)?, j + 1);
            let (p, n) = (shots.get(before)?, shots.get(after)?);
            if shots[j].cut || n.cut || n.at <= p.at {
                return None;
            }
            let (kp, kn) = (key(p), key(n));
            let d = n.at - p.at;
            Some((
                core::array::from_fn(|c| (kn.0[c] - kp.0[c]) / d),
                core::array::from_fn(|c| (kn.1[c] - kp.1[c]) / d),
                (kn.2 - kp.2) / d,
            ))
        };
        let zero = ([0.0; 3], [0.0; 3], 0.0);
        let (ma, mb) = (slope(i).unwrap_or(zero), slope(i + 1).unwrap_or(zero));
        let u = ((t - a.at) / h).clamp(0.0, 1.0);
        let (u2, u3) = (u * u, u * u * u);
        let (h00, h10, h01, h11) = (
            2.0 * u3 - 3.0 * u2 + 1.0,
            u3 - 2.0 * u2 + u,
            -2.0 * u3 + 3.0 * u2,
            u3 - u2,
        );
        let hermite =
            |p0: f32, m0: f32, p1: f32, m1: f32| h00 * p0 + h10 * h * m0 + h01 * p1 + h11 * h * m1;
        Some((
            core::array::from_fn(|c| hermite(pa.0[c], ma.0[c], pb.0[c], mb.0[c])),
            core::array::from_fn(|c| hermite(pa.1[c], ma.1[c], pb.1[c], mb.1[c])),
            hermite(pa.2, ma.2, pb.2, mb.2),
        ))
    }

    /// The fade's color and amount at `t`, from `base`.
    pub fn fade_at(&self, t: f32, base: [f32; 4]) -> [f32; 4] {
        ramped(&self.fades, t, base, |a, b, w| {
            core::array::from_fn(|i| a[i] + (b[i] - a[i]) * w)
        })
    }

    /// The bars at `t`, from `base`.
    pub fn bars_at(&self, t: f32, base: f32) -> f32 {
        ramped(&self.bars, t, base, |a, b, w| a + (b - a) * w)
    }

    /// How much of the view is the sequence's at `t`, the rest the game
    /// camera's, it ending at `end`.
    pub fn weight_at(&self, t: f32, end: f32) -> f32 {
        let [i, o] = self.blend;
        let fin = if i > 0.0 { ease(t / i) } else { 1.0 };
        let fout = if o > 0.0 { ease((end - t) / o) } else { 1.0 };
        fin.min(fout)
    }

    fn role(&mut self, name: &str) -> Result<u8, String> {
        if let Some(k) = self.roles.iter().position(|r| **r == *name) {
            return Ok(k as u8);
        }
        if self.roles.len() >= MAX_ROLES {
            return Err(format!(
                "a sequence casts {MAX_ROLES} roles at most: `{name}` is one too many"
            ));
        }
        self.roles.push(name.into());
        Ok((self.roles.len() - 1) as u8)
    }

    fn shot(&mut self, shot: Shot) -> Result<(), String> {
        if let Some(last) = self.shots.last()
            && shot.at < last.at
        {
            return Err(format!(
                "a sequence's shots come in time order: {} is before {}",
                shot.at, last.at
            ));
        }
        let fov = self.shots.last().map_or(0.0, |s| s.fov);
        full(self.shots.len())?;
        self.shots.push(Shot { fov, ..shot });
        Ok(())
    }

    fn beat(&mut self, at: f32, beat: Beat) -> Result<(), String> {
        full(self.beats.len())?;
        let k = self.beats.partition_point(|(t, _)| *t <= at);
        self.beats.insert(k, (at, beat));
        Ok(())
    }
}

fn full(len: usize) -> Result<(), String> {
    if len >= MAX_ITEMS {
        Err(format!("a sequence holds {MAX_ITEMS} of each part at most"))
    } else {
        Ok(())
    }
}

fn insert<T>(ramps: &mut Vec<Ramp<T>>, ramp: Ramp<T>) -> Result<(), String> {
    full(ramps.len())?;
    let k = ramps.partition_point(|r| r.at <= ramp.at);
    ramps.insert(k, ramp);
    Ok(())
}

/// A script behind a `viso::game::kit::Sequence` handle; a value, shared
/// by the plays of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sequence(Rc<Script>);

impl NativeObject for Sequence {
    const PATH: &'static str = "viso::game::kit::Sequence";
}

impl Sequence {
    /// The sequence of `script`, as a tool building one in Rust makes it.
    pub fn new(script: Script) -> Sequence {
        Sequence(Rc::new(script))
    }

    pub fn script(&self) -> &Script {
        &self.0
    }

    fn with(
        &self,
        edit: impl FnOnce(&mut Script) -> Result<(), String>,
    ) -> Result<Obj<Sequence>, NativeError> {
        let mut script = (*self.0).clone();
        edit(&mut script).map_err(NativeError::new)?;
        Ok(Obj::new(Sequence(Rc::new(script))))
    }

    fn add_shot(
        &self,
        at: f64,
        role: Option<&str>,
        eye: Vec3,
        look: Vec3,
        cut: bool,
    ) -> Result<Obj<Sequence>, NativeError> {
        let at = time(at)?;
        let (eye, look) = (point("shot's eye", eye)?, point("shot's look", look)?);
        self.with(|s| {
            let on = role.map(|r| s.role(r)).transpose()?;
            s.shot(Shot {
                at,
                eye,
                look,
                fov: 0.0,
                on,
                cut,
            })
        })
    }
}

/// `at` as a moment of a sequence: finite and not negative.
fn time(at: f64) -> Result<f32, NativeError> {
    let t = at as f32;
    if t.is_finite() && t >= 0.0 {
        Ok(t)
    } else {
        Err(NativeError::new(format!(
            "a moment of a sequence is finite and not negative, not {at}"
        )))
    }
}

fn seconds(what: &str, v: f64) -> Result<f32, NativeError> {
    let s = v as f32;
    if s.is_finite() && s >= 0.0 {
        Ok(s)
    } else {
        Err(NativeError::new(format!(
            "a {what} lasts a finite time, not negative, not {v}"
        )))
    }
}

/// A shot's field of view of `degrees`, held to 20° to 120°; `0` is the
/// game camera's.
fn field_of_view(degrees: f64) -> Result<f32, NativeError> {
    let fov = degrees as f32;
    if !fov.is_finite() {
        return Err(NativeError::new(format!(
            "a field of view is finite, not {degrees}"
        )));
    }
    Ok(if fov == 0.0 {
        0.0
    } else {
        fov.clamp(20.0, 120.0)
    })
}

fn point(what: &str, v: Vec3) -> Result<[f32; 3], NativeError> {
    let p = v.to_array();
    if p.iter().all(|c| c.is_finite()) {
        Ok(p)
    } else {
        Err(NativeError::new(format!("a {what} is finite, not {p:?}")))
    }
}

// A burst's beat takes its moment and the burst's five parts.
#[allow(clippy::too_many_arguments)]
pub(super) static SEQUENCE_METHODS: [NativeFunction; 16] = [
    viso_behavior::native!(fn "new" |_cx| -> Obj<Sequence> { Ok(Obj::new(Sequence::default())) })
        .constant(),
    viso_behavior::native!(fn "shot" |_cx, this: Obj<Sequence>, at: f64, eye: Vec3, look: Vec3| -> Obj<Sequence> {
        this.add_shot(at, None, eye, look, false)
    })
    .constant(),
    viso_behavior::native!(fn "cut" |_cx, this: Obj<Sequence>, at: f64, eye: Vec3, look: Vec3| -> Obj<Sequence> {
        this.add_shot(at, None, eye, look, true)
    })
    .constant(),
    viso_behavior::native!(fn "shot_on" |_cx, this: Obj<Sequence>, at: f64, role: String, eye: Vec3, look: Vec3| -> Obj<Sequence> {
        this.add_shot(at, Some(&role), eye, look, false)
    })
    .constant(),
    viso_behavior::native!(fn "cut_on" |_cx, this: Obj<Sequence>, at: f64, role: String, eye: Vec3, look: Vec3| -> Obj<Sequence> {
        this.add_shot(at, Some(&role), eye, look, true)
    })
    .constant(),
    viso_behavior::native!(fn "fov" |_cx, this: Obj<Sequence>, degrees: f64| -> Obj<Sequence> {
        let fov = field_of_view(degrees)?;
        this.with(|s| match s.shots.last_mut() {
            Some(shot) => {
                shot.fov = fov;
                Ok(())
            }
            None => Err("`fov` sets the last shot's: add a shot first".into()),
        })
    })
    .constant(),
    viso_behavior::native!(fn "blend" |_cx, this: Obj<Sequence>, ease_in: f64, ease_out: f64| -> Obj<Sequence> {
        let blend = [seconds("blend", ease_in)?, seconds("blend", ease_out)?];
        this.with(|s| {
            s.blend = blend;
            Ok(())
        })
    })
    .constant(),
    viso_behavior::native!(fn "fade" |_cx, this: Obj<Sequence>, at: f64, length: f64, color: Vec3, amount: f64| -> Obj<Sequence> {
        let (at, length) = (time(at)?, seconds("fade", length)?);
        let [r, g, b] = point("fade's color", color)?;
        let to = [r, g, b, (amount as f32).clamp(0.0, 1.0)];
        this.with(|s| insert(&mut s.fades, Ramp { at, seconds: length, to }))
    })
    .constant(),
    viso_behavior::native!(fn "bars" |_cx, this: Obj<Sequence>, at: f64, length: f64, height: f64| -> Obj<Sequence> {
        let (at, length) = (time(at)?, seconds("letterbox", length)?);
        let to = (height as f32).clamp(0.0, 0.5);
        this.with(|s| insert(&mut s.bars, Ramp { at, seconds: length, to }))
    })
    .constant(),
    viso_behavior::native!(fn "sound" |_cx, this: Obj<Sequence>, at: f64, sfx: Sfx| -> Obj<Sequence> {
        let at = time(at)?;
        this.with(|s| s.beat(at, Beat::Sound(sfx)))
    })
    .constant(),
    viso_behavior::native!(fn "shake" |_cx, this: Obj<Sequence>, at: f64, strength: f64, length: f64| -> Obj<Sequence> {
        let (at, length) = (time(at)?, seconds("shake", length)?);
        let strength = seconds("shake's strength", strength)?;
        this.with(|s| s.beat(at, Beat::Shake { strength, seconds: length }))
    })
    .constant(),
    viso_behavior::native!(fn "say" |_cx, this: Obj<Sequence>, at: f64, length: f64, text: String| -> Obj<Sequence> {
        let (at, length) = (time(at)?, seconds("caption", length)?);
        this.with(|s| s.beat(at, Beat::Say { seconds: length, text: text.into() }))
    })
    .constant(),
    viso_behavior::native!(fn "param" |_cx, this: Obj<Sequence>, at: f64, role: String, name: String, value: f64| -> Obj<Sequence> {
        let at = time(at)?;
        let value = value as f32;
        if !value.is_finite() {
            return Err(NativeError::new("an animation parameter is finite"));
        }
        this.with(|s| {
            let role = s.role(&role)?;
            s.beat(at, Beat::Param { role, name: name.into(), value })
        })
    })
    .constant(),
    viso_behavior::native!(fn "debris" |_cx, this: Obj<Sequence>, at: f64, place: Vec3, count: i64, size: f64, speed: f64, color: Vec3| -> Obj<Sequence> {
        let at = time(at)?;
        let spec = super::debris::spec(place, count, size, speed, color)?;
        this.with(|s| s.beat(at, Beat::Debris(spec)))
    })
    .constant(),
    viso_behavior::native!(fn "end" |_cx, this: Obj<Sequence>, at: f64| -> Obj<Sequence> {
        let at = time(at)?;
        this.with(|s| {
            s.end = Some(at);
            Ok(())
        })
    })
    .constant(),
    viso_behavior::native!(fn "seconds" |_cx, this: Obj<Sequence>| -> f32 {
        Ok(this.0.seconds())
    })
    .constant(),
];

/// The seed of the debris of beat `k` at `at`: the same however the clock
/// reached it.
fn debris_seed(k: usize, at: f32, spec: &BurstSpec) -> u64 {
    ((k as u64) << 32) ^ u64::from(at.to_bits()) ^ u64::from(spec.at[0].to_bits()).rotate_left(17)
}

/// A sequence playing: its clock and what it found when it started.
#[derive(Debug, Clone)]
pub(super) struct Player {
    script: Rc<Script>,
    time: f32,
    /// Its length.
    end: f32,
    /// The first beat the clock has not passed.
    next: usize,
    /// The entity cast in each role.
    cast: Vec<Option<EntityId>>,
    /// The fade and bars it started from.
    base_fade: [f32; 4],
    base_bars: f32,
    /// How far the world's origin moved its places since it started.
    moved: [f32; 3],
    /// Where each role's entity was last drawn.
    placed: Vec<Option<[f32; 3]>>,
    /// The view it draws through this frame, and the caption it shows
    /// (a beat's index) until when.
    pub(super) view: Option<CameraView>,
    pub(super) caption: Option<(usize, f32)>,
}

/// What a step of a player has its stage do.
pub(super) enum Action<'a> {
    Sound(Sfx),
    Shake(f32, f32),
    Param(EntityId, &'a str, f32),
    /// A burst, its seed and how old it starts.
    Debris(BurstSpec, u64, f32),
}

impl Player {
    pub(super) fn new(sequence: &Sequence, fade: [f32; 4], bars: f32) -> Player {
        let roles = sequence.0.roles.len();
        Player {
            script: sequence.0.clone(),
            time: 0.0,
            end: sequence.0.seconds(),
            next: 0,
            cast: alloc::vec![None; roles],
            base_fade: fade,
            base_bars: bars,
            moved: [0.0; 3],
            placed: alloc::vec![None; roles],
            view: None,
            caption: None,
        }
    }

    pub(super) fn script(&self) -> &Script {
        &self.script
    }

    pub(super) fn time(&self) -> f32 {
        self.time
    }

    /// Casts `cast`'s entities in the roles they name.
    pub(super) fn cast(&mut self, cast: &[(Box<str>, EntityId)]) {
        for (k, role) in self.script.roles.iter().enumerate() {
            self.cast[k] = cast.iter().find(|(r, _)| r == role).map(|&(_, e)| e);
        }
    }

    pub(super) fn shift(&mut self, by: [f32; 3]) {
        for i in 0..3 {
            self.moved[i] += by[i];
        }
        for p in self.placed.iter_mut().flatten() {
            for i in 0..3 {
                p[i] += by[i];
            }
        }
    }

    /// Moves the clock to `t` without passing what lies between, setting
    /// the animation parameters before it.
    pub(super) fn seek(&mut self, t: f32, act: &mut dyn FnMut(Action<'_>)) {
        let t = t.clamp(0.0, self.end);
        let script = self.script.clone();
        // At its end, every beat is passed; before it, those at `t` are
        // yet to come.
        self.next = if t >= self.end {
            script.beats.len()
        } else {
            script.beats.partition_point(|(at, _)| *at < t)
        };
        for (k, (at, beat)) in script.beats[..self.next].iter().enumerate() {
            match beat {
                Beat::Param { role, name, value } => {
                    if let Some(e) = self.cast[*role as usize] {
                        act(Action::Param(e, name, *value));
                    }
                }
                Beat::Debris(spec) if t < self.end => {
                    act(Action::Debris(*spec, debris_seed(k, *at, spec), t - at));
                }
                _ => {}
            }
        }
        self.time = t;
        self.caption = None;
    }

    /// Runs the clock on `dt` seconds, doing what it passes, and works out
    /// the view from the game camera's `game` and the roles' entities at
    /// `place`. Whether it is still playing.
    pub(super) fn step(
        &mut self,
        dt: f32,
        game: CameraView,
        place: impl Fn(EntityId) -> Option<[f32; 3]>,
        act: &mut dyn FnMut(Action<'_>),
    ) -> bool {
        let script = self.script.clone();
        let end = self.end;
        self.time = (self.time + dt.max(0.0)).min(end);
        let t = self.time;
        while let Some((at, beat)) = script.beats.get(self.next) {
            if *at > t {
                break;
            }
            match beat {
                Beat::Sound(sfx) => act(Action::Sound(*sfx)),
                Beat::Shake { strength, seconds } => act(Action::Shake(*strength, *seconds)),
                Beat::Say { seconds, .. } => self.caption = Some((self.next, at + seconds)),
                Beat::Param { role, name, value } => {
                    if let Some(e) = self.cast[*role as usize] {
                        act(Action::Param(e, name, *value));
                    }
                }
                Beat::Debris(spec) => {
                    let seed = debris_seed(self.next, *at, spec);
                    act(Action::Debris(*spec, seed, t - at));
                }
            }
            self.next += 1;
        }
        if self.caption.is_some_and(|(_, until)| t >= until) {
            self.caption = None;
        }
        for (k, e) in self.cast.iter().enumerate() {
            if let Some(at) = e.and_then(&place) {
                self.placed[k] = Some(at);
            }
        }
        // A shot on no role stands where the world's origin moved it; one on
        // a role whose entity was never drawn, likewise.
        let (moved, placed) = (self.moved, &self.placed);
        self.view = script
            .shot_at(t, game.fov, |role| {
                role.and_then(|r| placed[r as usize]).unwrap_or(moved)
            })
            .map(|(eye, look, fov)| blended(game, eye, look, fov, script.weight_at(t, end)));
        t < end
    }

    /// The fade and bars now.
    pub(super) fn look(&self) -> ([f32; 4], f32) {
        (
            self.script.fade_at(self.time, self.base_fade),
            self.script.bars_at(self.time, self.base_bars),
        )
    }

    /// The caption showing now.
    pub(super) fn caption(&self) -> Option<&str> {
        let (k, _) = self.caption?;
        match &self.script.beats[k].1 {
            Beat::Say { text, .. } => Some(text),
            _ => None,
        }
    }
}

/// The game camera's view `game` moved `w` of the way to an eye at `eye`
/// looking at `look` through `fov` degrees, upright.
fn blended(game: CameraView, eye: [f32; 3], look: [f32; 3], fov: f32, w: f32) -> CameraView {
    let up = lerp3(game.up.to_array(), [0.0, 1.0, 0.0], w);
    let len = (up[0] * up[0] + up[1] * up[1] + up[2] * up[2]).sqrt();
    let up = if len > 1e-6 {
        up.map(|c| c / len)
    } else {
        [0.0, 1.0, 0.0]
    };
    CameraView {
        eye: Vec3::from_array(lerp3(game.eye.to_array(), eye, w)),
        target: Vec3::from_array(lerp3(game.target.to_array(), look, w)),
        up: Vec3::from_array(up),
        fov: game.fov + (fov.clamp(20.0, 120.0) - game.fov) * w,
        ..game
    }
}

#[cfg(test)]
mod tests;
