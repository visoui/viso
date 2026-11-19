//! Animation graphs: the states a model plays, each a clip or a blend of
//! clips along a parameter, and the transitions between them, fading over
//! a time, when a parameter crosses a value or a clip that plays once ends.
//!
//! A graph is a `.vs` constant built by `@const` builders:
//!
//! ```text
//! const HERO: AnimGraph = AnimGraph::new()
//!     .blend("move", "speed").point(0.0f32, "Idle").point(2.0f32, "Walk").point(6.0f32, "Run")
//!     .once("jump", "Jump")
//!     .above("move", "jump", "rise", 1.0f32, 0.1f32)
//!     .ended("jump", "move", 0.2f32);
//! ```
//!
//! Its first state is where it starts.
//!
//! A blend may span two parameters, its clips at points of a plane mixed
//! by gradient bands (`blend2`, `point2`). A state may cue a Kit sound at
//! a point of its play, a share of its length, each time it passes it
//! (`event`). A `layer` starts another state machine over the subtree of
//! one node, weighted by a parameter: the states and transitions after it
//! are its own, its pose laid over the layers before it on that subtree
//! alone, an upper body aiming over the legs that walk. An `additive`
//! layer adds its clips' change from their first frame instead, a breath,
//! a flinch or a lean over whatever the layers before it play.
//!
//! ```text
//! const HERO: AnimGraph = AnimGraph::new()
//!     .blend2("move", "move_x", "move_z")
//!         .point2(0.0f32, 0.0f32, "Idle").point2(0.0f32, 3.0f32, "Walk")
//!         .point2(-3.0f32, 0.0f32, "StrafeLeft").point2(3.0f32, 0.0f32, "StrafeRight")
//!         .event(0.0f32, Sfx::step).event(0.5f32, Sfx::step)
//!     .layer("arms", "Spine", "aiming")
//!     .clip("hold", "Hold")
//!     .once("shoot", "Shoot")
//!     .above("hold", "shoot", "fire", 0.5f32, 0.05f32)
//!     .ended("shoot", "hold", 0.1f32);
//! ```
//!
//! A Presentation hook hands it to an
//! entity with `kit.animate(id, HERO)` and sets its parameters with
//! `kit.anim_param(id, "aim", 0.5f32)`; `speed` (horizontal metres a
//! second) and `rise` (vertical) are the entity's own motion as drawn,
//! every graph's first two parameters. The view's animation server holds
//! each entity's [`Animator`] and samples the clips of its model.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::native::{NativeError, NativeFunction, NativeObject, Obj};

use super::Sfx;

/// The parameters every graph has, first: the entity's horizontal and
/// vertical speed as drawn.
pub const MOTION_PARAMS: [&str; 2] = ["speed", "rise"];

/// What a state plays.
#[derive(Debug, Clone, PartialEq)]
pub enum Motion {
    /// One clip, by name.
    Clip(Box<str>),
    /// The clips at points along a parameter, the two around its value
    /// mixed by where it falls between them; ascending.
    Blend {
        param: u16,
        points: Vec<(f32, Box<str>)>,
    },
    /// The clips at points of the plane of two parameters, mixed by
    /// gradient bands: each clip's weight falls off toward every other
    /// point, so the mix runs smoothly between any of them.
    Blend2 {
        params: [u16; 2],
        points: Vec<([f32; 2], Box<str>)>,
    },
}

impl Motion {
    /// The clips it mixes under `params`, each with its weight, those of
    /// weight zero left out; the weights sum to one.
    pub fn mix(&self, params: &[f32]) -> Vec<(&str, f32)> {
        let mut out = Vec::new();
        self.mix_each(params, |c, w| out.push((c, w)));
        out
    }

    /// [`mix`](Self::mix), each clip and its weight handed to `each` in
    /// order, with nothing allocated.
    pub fn mix_each<'m>(&'m self, params: &[f32], mut each: impl FnMut(&'m str, f32)) {
        let param = |p: u16| params.get(p as usize).copied().unwrap_or(0.0);
        match self {
            Motion::Clip(c) => each(c, 1.0),
            Motion::Blend { param: p, points } => {
                for (i, w) in blend_weights(points, param(*p)) {
                    if w > 0.0 {
                        each(&points[i].1, w);
                    }
                }
            }
            Motion::Blend2 {
                params: [x, z],
                points,
            } => {
                let at = [param(*x), param(*z)];
                let sum: f32 = (0..points.len()).map(|i| band(points, i, at)).sum();
                for (i, (_, c)) in points.iter().enumerate() {
                    let w = if sum > 0.0 {
                        band(points, i, at) / sum
                    } else {
                        f32::from(i == 0)
                    };
                    if w > 0.0 {
                        each(c, w);
                    }
                }
            }
        }
    }
}

/// The gradient band weight of point `i` of `points` at `at`, before the
/// weights are scaled to sum to one: the least over the other points of
/// how far `at` is from it toward that other, clamped.
fn band(points: &[([f32; 2], Box<str>)], i: usize, at: [f32; 2]) -> f32 {
    let p = points[i].0;
    let to = [at[0] - p[0], at[1] - p[1]];
    points
        .iter()
        .enumerate()
        .filter(|&(j, _)| j != i)
        .map(|(_, (q, _))| {
            let d = [q[0] - p[0], q[1] - p[1]];
            let len = d[0] * d[0] + d[1] * d[1];
            (1.0 - (to[0] * d[0] + to[1] * d[1]) / len).clamp(0.0, 1.0)
        })
        .fold(1.0f32, f32::min)
}

/// A state of a graph.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimState {
    pub name: Box<str>,
    pub motion: Motion,
    /// It plays over and over; otherwise once, holding its last pose.
    pub looping: bool,
    /// How fast it plays: `1.0` as authored.
    pub rate: f32,
    /// The layer it is a state of.
    pub layer: u16,
    /// The sounds it cues, each at a share of its length, in `[0, 1)`.
    pub events: Vec<(f32, Sfx)>,
}

impl AnimState {
    /// A state of the base layer, at the authored rate, cueing nothing.
    pub fn new(name: &str, motion: Motion, looping: bool) -> AnimState {
        AnimState {
            name: name.into(),
            motion,
            looping,
            rate: 1.0,
            layer: 0,
            events: Vec::new(),
        }
    }
}

/// A layer of a graph: a state machine of its own, its pose laid over the
/// layers before it on the subtree of `mask` (the whole model for `None`),
/// by its `weight` parameter's value clamped to `[0, 1]` (fully, for
/// `None`); `additive`, its clips' change from their first frame added to
/// theirs instead.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub name: Box<str>,
    pub mask: Option<Box<str>>,
    pub weight: Option<u16>,
    pub additive: bool,
}

/// When a transition fires.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum When {
    /// The parameter is above the value.
    Above(u16, f32),
    /// The parameter is below the value.
    Below(u16, f32),
    /// The state, played once, reached its end.
    Ended,
}

/// A transition: from a state (any, for `None`) to another, when its
/// condition holds, fading over `fade` seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transition {
    pub from: Option<u16>,
    pub to: u16,
    pub when: When,
    pub fade: f32,
}

/// A graph's states, transitions in the order they are tried, parameters
/// by name, and layers, the first the base one every graph has.
#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    pub states: Vec<AnimState>,
    pub transitions: Vec<Transition>,
    pub params: Vec<Box<str>>,
    pub layers: Vec<Layer>,
}

impl Default for Graph {
    fn default() -> Graph {
        Graph {
            states: Vec::new(),
            transitions: Vec::new(),
            params: MOTION_PARAMS.iter().map(|&p| p.into()).collect(),
            layers: alloc::vec![Layer {
                name: "base".into(),
                mask: None,
                weight: None,
                additive: false,
            }],
        }
    }
}

impl Graph {
    /// The state named `name`.
    pub fn state(&self, name: &str) -> Option<u16> {
        self.states
            .iter()
            .position(|s| &*s.name == name)
            .map(|i| i as u16)
    }

    /// The parameter named `name`.
    pub fn param(&self, name: &str) -> Option<u16> {
        self.params
            .iter()
            .position(|p| &**p == name)
            .map(|i| i as u16)
    }

    /// The state layer `layer` starts in: its first.
    pub fn first_of(&self, layer: u16) -> Option<u16> {
        self.states
            .iter()
            .position(|s| s.layer == layer)
            .map(|i| i as u16)
    }

    /// The parameter named `name`, declared when it is new.
    fn param_or_new(&mut self, name: &str) -> u16 {
        self.param(name).unwrap_or_else(|| {
            self.params.push(name.into());
            (self.params.len() - 1) as u16
        })
    }
}

/// A graph behind a `viso::game::kit::AnimGraph` handle; a value, shared
/// by the entities it animates.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimGraph(Rc<Graph>);

impl NativeObject for AnimGraph {
    const PATH: &'static str = "viso::game::kit::AnimGraph";
}

impl AnimGraph {
    /// The graph of `graph`, as a tool building one in Rust makes it.
    pub fn new(graph: Graph) -> AnimGraph {
        AnimGraph(Rc::new(graph))
    }

    pub fn graph(&self) -> &Graph {
        &self.0
    }

    /// Whether `other` is this very graph, not only an equal one.
    pub fn same(&self, other: &AnimGraph) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    fn with(
        &self,
        edit: impl FnOnce(&mut Graph) -> Result<(), String>,
    ) -> Result<Obj<AnimGraph>, NativeError> {
        let mut graph = (*self.0).clone();
        edit(&mut graph).map_err(NativeError::new)?;
        Ok(Obj::new(AnimGraph(Rc::new(graph))))
    }

    fn add_state(
        &self,
        name: String,
        motion: Motion,
        looping: bool,
    ) -> Result<Obj<AnimGraph>, NativeError> {
        self.with(|g| {
            if g.state(&name).is_some() {
                return Err(format!("the graph already has a state `{name}`"));
            }
            if g.states.len() >= u16::MAX as usize {
                return Err("a graph has at most 65535 states".into());
            }
            let mut state = AnimState::new(&name, motion, looping);
            state.layer = (g.layers.len() - 1) as u16;
            g.states.push(state);
            Ok(())
        })
    }

    /// A layer named `name` over the subtree of `node` (the whole model
    /// where empty), weighted by parameter `weight` (fully where empty),
    /// added when `additive`; its states are those declared after it.
    fn add_layer(
        &self,
        name: &str,
        node: &str,
        weight: &str,
        additive: bool,
    ) -> Result<Obj<AnimGraph>, NativeError> {
        self.with(|g| {
            if g.layers.iter().any(|l| *l.name == *name) {
                return Err(format!("the graph already has a layer `{name}`"));
            }
            if g.first_of((g.layers.len() - 1) as u16).is_none() {
                return Err("a layer has a state before the next layer starts".into());
            }
            let weight = (!weight.is_empty()).then(|| g.param_or_new(weight));
            let mask = (!node.is_empty()).then(|| node.into());
            g.layers.push(Layer {
                name: name.into(),
                mask,
                weight,
                additive,
            });
            Ok(())
        })
    }

    fn add_transition(
        &self,
        from: &str,
        to: &str,
        when: impl FnOnce(&mut Graph) -> When,
        fade: f64,
    ) -> Result<Obj<AnimGraph>, NativeError> {
        let fade = fade as f32;
        self.with(|g| {
            if !(fade.is_finite() && fade >= 0.0) {
                return Err(format!("a fade is finite and not negative, not {fade}"));
            }
            let state = |g: &Graph, name: &str| {
                g.state(name)
                    .ok_or_else(|| format!("the graph has no state `{name}`: declare it first"))
            };
            let from = if from == "*" {
                None
            } else {
                Some(state(g, from)?)
            };
            let to = state(g, to)?;
            let layer = |s: u16| g.states[s as usize].layer;
            if from.is_some_and(|f| layer(f) != layer(to)) {
                return Err(format!(
                    "a transition runs within a layer: `{}` and `{}` are of two",
                    g.states[from.unwrap_or(0) as usize].name,
                    g.states[to as usize].name
                ));
            }
            let when = when(g);
            g.transitions.push(Transition {
                from,
                to,
                when,
                fade,
            });
            Ok(())
        })
    }
}

/// `v` as a finite `F32`, or an error naming `what`.
fn finite(what: &str, v: f64) -> Result<f32, NativeError> {
    let f = v as f32;
    if f.is_finite() {
        Ok(f)
    } else {
        Err(NativeError::new(format!("a {what} is finite, not {v}")))
    }
}

pub(super) static ANIM_GRAPH_METHODS: [NativeFunction; 14] = [
    viso_behavior::native!(fn "new" |_cx| -> Obj<AnimGraph> { Ok(Obj::new(AnimGraph::default())) })
        .constant(),
    viso_behavior::native!(fn "clip" |_cx, this: Obj<AnimGraph>, state: String, clip: String| -> Obj<AnimGraph> {
        this.add_state(state, Motion::Clip(clip.into()), true)
    })
    .constant(),
    viso_behavior::native!(fn "once" |_cx, this: Obj<AnimGraph>, state: String, clip: String| -> Obj<AnimGraph> {
        this.add_state(state, Motion::Clip(clip.into()), false)
    })
    .constant(),
    viso_behavior::native!(fn "blend" |_cx, this: Obj<AnimGraph>, state: String, param: String| -> Obj<AnimGraph> {
        let mut g = (*this.0).clone();
        let param = g.param_or_new(&param);
        AnimGraph(Rc::new(g)).add_state(state, Motion::Blend { param, points: Vec::new() }, true)
    })
    .constant(),
    viso_behavior::native!(fn "point" |_cx, this: Obj<AnimGraph>, at: f64, clip: String| -> Obj<AnimGraph> {
        let at = finite("blend point", at)?;
        this.with(|g| match g.states.last_mut().map(|s| &mut s.motion) {
            Some(Motion::Blend { points, .. }) => {
                if points.iter().any(|(p, _)| *p == at) {
                    return Err(format!("the blend already has a point at {at}"));
                }
                let k = points.partition_point(|(p, _)| *p < at);
                points.insert(k, (at, clip.into()));
                Ok(())
            }
            _ => Err("`point` adds to the `blend` declared last".into()),
        })
    })
    .constant(),
    viso_behavior::native!(fn "blend2" |_cx, this: Obj<AnimGraph>, state: String, x: String, z: String| -> Obj<AnimGraph> {
        let mut g = (*this.0).clone();
        let params = [g.param_or_new(&x), g.param_or_new(&z)];
        AnimGraph(Rc::new(g)).add_state(state, Motion::Blend2 { params, points: Vec::new() }, true)
    })
    .constant(),
    viso_behavior::native!(fn "point2" |_cx, this: Obj<AnimGraph>, x: f64, z: f64, clip: String| -> Obj<AnimGraph> {
        let at = [finite("blend point", x)?, finite("blend point", z)?];
        this.with(|g| match g.states.last_mut().map(|s| &mut s.motion) {
            Some(Motion::Blend2 { points, .. }) => {
                if points.iter().any(|(p, _)| *p == at) {
                    return Err(format!("the blend already has a point at {at:?}"));
                }
                points.push((at, clip.into()));
                Ok(())
            }
            _ => Err("`point2` adds to the `blend2` declared last".into()),
        })
    })
    .constant(),
    viso_behavior::native!(fn "event" |_cx, this: Obj<AnimGraph>, at: f64, sfx: Sfx| -> Obj<AnimGraph> {
        let at = finite("cue's place", at)?;
        this.with(|g| {
            if !(0.0..1.0).contains(&at) {
                return Err(format!("a cue is at a share of its state's length in [0, 1), not {at}"));
            }
            match g.states.last_mut() {
                Some(s) => {
                    s.events.push((at, sfx));
                    Ok(())
                }
                None => Err("`event` cues from the state declared last".into()),
            }
        })
    })
    .constant(),
    viso_behavior::native!(fn "layer" |_cx, this: Obj<AnimGraph>, name: String, node: String, weight: String| -> Obj<AnimGraph> {
        this.add_layer(&name, &node, &weight, false)
    })
    .constant(),
    viso_behavior::native!(fn "additive" |_cx, this: Obj<AnimGraph>, name: String, node: String, weight: String| -> Obj<AnimGraph> {
        this.add_layer(&name, &node, &weight, true)
    })
    .constant(),
    viso_behavior::native!(fn "rate" |_cx, this: Obj<AnimGraph>, rate: f64| -> Obj<AnimGraph> {
        let rate = finite("rate", rate)?;
        this.with(|g| match g.states.last_mut() {
            Some(s) => {
                s.rate = rate;
                Ok(())
            }
            None => Err("`rate` sets the state declared last".into()),
        })
    })
    .constant(),
    viso_behavior::native!(fn "above" |_cx, this: Obj<AnimGraph>, from: String, to: String, param: String, value: f64, fade: f64| -> Obj<AnimGraph> {
        let value = finite("threshold", value)?;
        this.add_transition(&from, &to, |g| When::Above(g.param_or_new(&param), value), fade)
    })
    .constant(),
    viso_behavior::native!(fn "below" |_cx, this: Obj<AnimGraph>, from: String, to: String, param: String, value: f64, fade: f64| -> Obj<AnimGraph> {
        let value = finite("threshold", value)?;
        this.add_transition(&from, &to, |g| When::Below(g.param_or_new(&param), value), fade)
    })
    .constant(),
    viso_behavior::native!(fn "ended" |_cx, this: Obj<AnimGraph>, from: String, to: String, fade: f64| -> Obj<AnimGraph> {
        this.add_transition(&from, &to, |_| When::Ended, fade)
    })
    .constant(),
];

/// A clip to sample, where in it, and how much of the pose it makes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipSample<'g> {
    pub clip: &'g str,
    pub time: f32,
    pub weight: f32,
}

/// An entity's place in its graph: the state playing and how far in, and
/// the state it fades from.
///
/// How far in is a phase, the share of the state's length played, laps
/// and all: each step adds its time over the length the state has under
/// the parameters then, so a blend whose mix changes keeps its clips'
/// step where they are rather than jumping to where the new length puts
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Animator {
    state: u16,
    time: f32,
    phase: f32,
    /// The state it fades from, and its phase.
    from: Option<(u16, f32)>,
    fade: f32,
    faded: f32,
}

/// The weights of `points` at `v`: the two around it, by where it falls;
/// the first alone at a `v` that is no number.
fn blend_weights(points: &[(f32, Box<str>)], v: f32) -> [(usize, f32); 2] {
    match points {
        [] => [(0, 0.0), (0, 0.0)],
        [_] => [(0, 1.0), (0, 0.0)],
        _ if v.is_nan() || v <= points[0].0 => [(0, 1.0), (0, 0.0)],
        _ => {
            let last = points.len() - 1;
            if v >= points[last].0 {
                return [(last, 1.0), (0, 0.0)];
            }
            let k = points.partition_point(|(p, _)| *p <= v) - 1;
            let (a, b) = (points[k].0, points[k + 1].0);
            let s = (v - a) / (b - a);
            [(k, 1.0 - s), (k + 1, s)]
        }
    }
}

impl Animator {
    /// An animator of `graph`'s layer `layer`, at its first state.
    pub fn of_layer(graph: &Graph, layer: u16) -> Animator {
        Animator {
            state: graph.first_of(layer).unwrap_or(0),
            ..Animator::default()
        }
    }

    /// The state playing.
    pub fn state(&self) -> u16 {
        self.state
    }

    /// How far into the state playing, in seconds as it plays.
    pub fn time(&self) -> f32 {
        self.time
    }

    /// Whether it fades from another state.
    pub fn fading(&self) -> bool {
        self.from.is_some()
    }

    /// How long state `s` plays once, its clips `length` long: a blend's
    /// the mix of its clips', so they keep step.
    fn length(graph: &Graph, s: u16, params: &[f32], length: &dyn Fn(&str) -> f32) -> f32 {
        let Some(state) = graph.states.get(s as usize) else {
            return 0.0;
        };
        let mut whole = 0.0;
        state.motion.mix_each(params, |c, w| whole += length(c) * w);
        whole
    }

    /// Plays `dt` seconds of `graph` under `params`, its clips `length`
    /// long: the states run at their rates, a fade goes on, and the first
    /// transition whose condition holds starts its state.
    pub fn advance(
        &mut self,
        graph: &Graph,
        params: &[f32],
        dt: f32,
        length: &dyn Fn(&str) -> f32,
    ) {
        self.advance_cueing(graph, params, dt, length, &mut |_| {});
    }

    /// [`advance`](Self::advance), each sound the playing state passes the
    /// cue of handed to `cue`, in order.
    pub fn advance_cueing(
        &mut self,
        graph: &Graph,
        params: &[f32],
        dt: f32,
        length: &dyn Fn(&str) -> f32,
        cue: &mut dyn FnMut(Sfx),
    ) {
        let rate = |s: u16| graph.states.get(s as usize).map_or(1.0, |s| s.rate);
        let before = self.phase;
        let whole = Self::length(graph, self.state, params, length);
        self.time += dt * rate(self.state);
        if whole > 0.0 {
            self.phase += dt * rate(self.state) / whole;
        }
        if let Some(state) = graph.states.get(self.state as usize)
            && !state.events.is_empty()
            && whole > 0.0
        {
            let (a, b) = (before, self.phase);
            for &(at, sfx) in &state.events {
                let times = if state.looping {
                    // Each lap past it, a few at most in one frame.
                    ((b - at).floor() - (a - at).floor()).clamp(0.0, 4.0) as u32
                } else {
                    u32::from(a < at && at <= b)
                };
                for _ in 0..times {
                    cue(sfx);
                }
            }
        }
        if let Some((s, p)) = &mut self.from {
            let whole = Self::length(graph, *s, params, length);
            if whole > 0.0 {
                *p += dt * rate(*s) / whole;
            }
            self.faded += dt;
            if self.faded >= self.fade {
                self.from = None;
            }
        }
        let param = |p: u16| params.get(p as usize).copied().unwrap_or(0.0);
        let Some(state) = graph.states.get(self.state as usize) else {
            return;
        };
        let fired = graph.transitions.iter().find(|t| {
            t.to != self.state
                && t.from.is_none_or(|f| f == self.state)
                && graph.states.get(t.to as usize).map(|s| s.layer) == Some(state.layer)
                && match t.when {
                    When::Above(p, v) => param(p) > v,
                    When::Below(p, v) => param(p) < v,
                    When::Ended => !state.looping && (whole <= 0.0 || self.phase >= 1.0),
                }
        });
        if let Some(t) = fired {
            self.from = (t.fade > 0.0).then_some((self.state, self.phase));
            self.fade = t.fade;
            self.faded = 0.0;
            self.state = t.to;
            self.time = 0.0;
            self.phase = 0.0;
        }
    }

    /// The clips that make its pose now, each handed to `each`: the
    /// playing state's fading in over the state it leaves.
    pub fn samples<'g>(
        &self,
        graph: &'g Graph,
        params: &[f32],
        length: &dyn Fn(&str) -> f32,
        mut each: impl FnMut(ClipSample<'g>),
    ) {
        let into = if self.from.is_some() && self.fade > 0.0 {
            (self.faded / self.fade).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if let Some((s, p)) = self.from {
            Self::each_clip(graph, s, p, 1.0 - into, params, length, &mut each);
        }
        Self::each_clip(
            graph, self.state, self.phase, into, params, length, &mut each,
        );
    }

    fn each_clip<'g>(
        graph: &'g Graph,
        s: u16,
        phase: f32,
        weight: f32,
        params: &[f32],
        length: &dyn Fn(&str) -> f32,
        each: &mut impl FnMut(ClipSample<'g>),
    ) {
        let Some(state) = graph.states.get(s as usize) else {
            return;
        };
        if weight <= 0.0 {
            return;
        }
        let phase = if state.looping {
            phase - phase.floor()
        } else {
            phase.clamp(0.0, 1.0)
        };
        state.motion.mix_each(params, |clip, w| {
            each(ClipSample {
                clip,
                time: phase * length(clip),
                weight: weight * w,
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hero() -> Graph {
        let mut g = Graph::default();
        let speed = g.param("speed").unwrap();
        let rise = g.param("rise").unwrap();
        g.states.push(AnimState::new(
            "move",
            Motion::Blend {
                param: speed,
                points: alloc::vec![
                    (0.0, "Idle".into()),
                    (2.0, "Walk".into()),
                    (6.0, "Run".into())
                ],
            },
            true,
        ));
        g.states
            .push(AnimState::new("jump", Motion::Clip("Jump".into()), false));
        g.transitions.push(Transition {
            from: Some(0),
            to: 1,
            when: When::Above(rise, 1.0),
            fade: 0.1,
        });
        g.transitions.push(Transition {
            from: Some(1),
            to: 0,
            when: When::Ended,
            fade: 0.2,
        });
        g
    }

    fn length(clip: &str) -> f32 {
        match clip {
            "Idle" => 2.0,
            "Walk" => 1.0,
            "Run" => 0.5,
            "Jump" => 0.6,
            _ => 0.0,
        }
    }

    #[test]
    fn a_blend_mixes_the_two_clips_around_its_parameter_in_step() {
        let g = hero();
        let mut a = Animator::default();
        let params = [4.0, 0.0];
        a.advance(&g, &params, 0.25, &length);
        let mut out = Vec::new();
        out.clear();
        a.samples(&g, &params, &length, |c| out.push(c));
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].clip, out[1].clip), ("Walk", "Run"));
        assert!((out[0].weight - 0.5).abs() < 1e-6 && (out[1].weight - 0.5).abs() < 1e-6);
        // Both at one phase of the mixed length, 0.75 s.
        assert!((out[0].time / 1.0 - out[1].time / 0.5).abs() < 1e-6);
        assert!((out[0].time - 0.25 / 0.75).abs() < 1e-5, "{}", out[0].time);
        // Past the last point, the last clip alone.
        out.clear();
        a.samples(&g, &[9.0, 0.0], &length, |c| out.push(c));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].clip, "Run");
    }

    #[test]
    fn a_blend_whose_mix_changes_keeps_its_clips_step() {
        let g = hero();
        let mut a = Animator::default();
        // A quarter of the way through the walk's lap...
        a.advance(&g, &[2.0, 0.0], 0.25, &length);
        // ...then at a run: a quarter of the way through the run's.
        let mut out = Vec::new();
        a.samples(&g, &[6.0, 0.0], &length, |c| out.push(c));
        assert_eq!(out[0].clip, "Run");
        assert!((out[0].time - 0.125).abs() < 1e-6, "{}", out[0].time);
        // And on at the run's pace.
        a.advance(&g, &[6.0, 0.0], 0.125, &length);
        out.clear();
        a.samples(&g, &[6.0, 0.0], &length, |c| out.push(c));
        assert!((out[0].time - 0.25).abs() < 1e-6, "{}", out[0].time);
    }

    #[test]
    fn a_blend_at_a_parameter_that_is_no_number_plays_its_first_clip() {
        let g = hero();
        let mut a = Animator::default();
        let params = [f32::NAN, 0.0];
        a.advance(&g, &params, 0.25, &length);
        let mut out = Vec::new();
        a.samples(&g, &params, &length, |c| out.push(c));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].clip, "Idle");
        assert_eq!(out[0].weight, 1.0);
    }

    #[test]
    fn a_transition_fades_in_its_state_and_a_clip_played_once_ends() {
        let g = hero();
        let mut a = Animator::default();
        a.advance(&g, &[0.0, 0.0], 0.1, &length);
        assert_eq!(a.state(), 0);
        a.advance(&g, &[0.0, 3.0], 0.1, &length);
        assert_eq!(a.state(), 1, "rising starts the jump");
        assert!(a.fading());
        a.advance(&g, &[0.0, 3.0], 0.05, &length);
        let mut out = Vec::new();
        out.clear();
        a.samples(&g, &[0.0, 3.0], &length, |c| out.push(c));
        assert_eq!(out.len(), 2, "the idle fading out under the jump");
        assert_eq!(out[1].clip, "Jump");
        assert!((out[1].weight - 0.5).abs() < 1e-5, "{}", out[1].weight);
        a.advance(&g, &[0.0, 3.0], 0.1, &length);
        assert!(!a.fading());
        // The jump holds its end, then hands back to moving.
        a.advance(&g, &[0.0, 0.0], 0.4, &length);
        assert_eq!(a.state(), 1);
        out.clear();
        a.samples(&g, &[0.0, 0.0], &length, |c| out.push(c));
        assert_eq!(out[0].clip, "Jump");
        assert!((out[0].time - 0.55).abs() < 1e-5, "{}", out[0].time);
        a.advance(&g, &[0.0, 0.0], 0.1, &length);
        assert_eq!(a.state(), 0, "the jump ended");
    }

    #[test]
    fn a_plane_blend_runs_smoothly_between_its_points() {
        let points: Vec<([f32; 2], Box<str>)> = alloc::vec![
            ([0.0, 0.0], "Idle".into()),
            ([0.0, 3.0], "Walk".into()),
            ([-3.0, 0.0], "Left".into()),
            ([3.0, 0.0], "Right".into()),
        ];
        let motion = Motion::Blend2 {
            params: [2, 3],
            points,
        };
        let at = |x: f32, z: f32| motion.mix(&[0.0, 0.0, x, z]);
        assert_eq!(at(0.0, 0.0), alloc::vec![("Idle", 1.0)]);
        assert_eq!(at(3.0, 0.0), alloc::vec![("Right", 1.0)]);
        let half = at(0.0, 1.5);
        assert_eq!(half.len(), 2);
        assert!(half.iter().all(|(_, w)| (w - 0.5).abs() < 1e-6), "{half:?}");
        let corner = at(1.5, 1.5);
        let sum: f32 = corner.iter().map(|(_, w)| w).sum();
        assert!((sum - 1.0).abs() < 1e-6, "{corner:?}");
        assert!(
            corner.iter().any(|(c, _)| *c == "Walk") && corner.iter().any(|(c, _)| *c == "Right")
        );
        assert!(!corner.iter().any(|(c, _)| *c == "Left"), "{corner:?}");
        // Past the points, the nearest edge's.
        assert_eq!(at(9.0, 0.0), alloc::vec![("Right", 1.0)]);
    }

    #[test]
    fn a_state_cues_its_sounds_each_lap_past_them() {
        let mut g = hero();
        g.states[0].events = alloc::vec![(0.0, Sfx::Step), (0.5, Sfx::Step)];
        g.states[1].events = alloc::vec![(0.5, Sfx::Jump)];
        let mut a = Animator::default();
        let mut cued = Vec::new();
        // At speed 2 the walk alone, a second a lap.
        let params = [2.0, 0.0];
        for _ in 0..10 {
            a.advance_cueing(&g, &params, 0.25, &length, &mut |s| cued.push(s));
        }
        assert_eq!(cued, alloc::vec![Sfx::Step; 5], "two a lap, 2.5 laps");
        cued.clear();
        a.advance_cueing(&g, &[2.0, 3.0], 0.0, &length, &mut |s| cued.push(s));
        assert_eq!(a.state(), 1);
        for _ in 0..3 {
            a.advance_cueing(&g, &[0.0, 3.0], 0.2, &length, &mut |s| cued.push(s));
        }
        assert_eq!(cued, alloc::vec![Sfx::Jump], "once, half way");
    }

    #[test]
    fn a_layer_runs_its_own_states_and_transitions() {
        let g = AnimGraph::default()
            .add_state("move".into(), Motion::Clip("Walk".into()), true)
            .unwrap();
        let g = g
            .with(|g| {
                g.layers.push(Layer {
                    name: "arms".into(),
                    mask: Some("Spine".into()),
                    weight: Some(2),
                    additive: false,
                });
                Ok(())
            })
            .unwrap();
        let g = g
            .add_state("hold".into(), Motion::Clip("Hold".into()), true)
            .unwrap();
        let g = g
            .add_state("shoot".into(), Motion::Clip("Shoot".into()), false)
            .unwrap();
        assert!(
            g.add_transition("move", "shoot", |_| When::Ended, 0.1)
                .is_err(),
            "across layers"
        );
        let g = g.add_transition("*", "move", |_| When::Ended, 0.0).unwrap();
        let g = g
            .add_transition(
                "hold",
                "shoot",
                |g| When::Above(g.param_or_new("fire"), 0.5),
                0.0,
            )
            .unwrap();
        let graph = g.graph();
        assert_eq!(graph.states[1].layer, 1);
        assert_eq!(graph.first_of(1), Some(1));
        let mut base = Animator::of_layer(graph, 0);
        let mut arms = Animator::of_layer(graph, 1);
        assert_eq!(arms.state(), 1);
        let fire = graph.param("fire").unwrap() as usize;
        let mut params = alloc::vec![0.0; graph.params.len()];
        params[fire] = 1.0;
        base.advance(graph, &params, 0.1, &length);
        arms.advance(graph, &params, 0.1, &length);
        assert_eq!((base.state(), arms.state()), (0, 2));
        // The base layer's `*` transition does not pull the arms back.
        arms.advance(graph, &params, 5.0, &length);
        assert_eq!(arms.state(), 2);
    }

    #[test]
    fn a_graph_names_its_parameters_and_rejects_unknown_states() {
        let g = AnimGraph::default();
        let g = g
            .add_state("idle".into(), Motion::Clip("Idle".into()), true)
            .unwrap();
        assert!(
            g.add_state("idle".into(), Motion::Clip("Idle".into()), true)
                .is_err()
        );
        let err = g
            .add_transition("idle", "swim", |_| When::Ended, 0.1)
            .unwrap_err();
        assert!(format!("{err:?}").contains("swim"), "{err:?}");
        let mut graph = (*g.0).clone();
        assert_eq!(graph.param("speed"), Some(0));
        assert_eq!(graph.param_or_new("aim"), 2);
        assert_eq!(graph.param_or_new("aim"), 2);
    }
}
