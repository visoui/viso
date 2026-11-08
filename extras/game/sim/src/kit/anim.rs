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
//! Its first state is where it starts. A Presentation hook hands it to an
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

use viso_behavior::native::{NativeError, NativeFunction, NativeObject, Obj};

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

/// A graph's states, transitions in the order they are tried, and
/// parameters by name.
#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    pub states: Vec<AnimState>,
    pub transitions: Vec<Transition>,
    pub params: Vec<Box<str>>,
}

impl Default for Graph {
    fn default() -> Graph {
        Graph {
            states: Vec::new(),
            transitions: Vec::new(),
            params: MOTION_PARAMS.iter().map(|&p| p.into()).collect(),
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
            g.states.push(AnimState {
                name: name.into(),
                motion,
                looping,
                rate: 1.0,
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

pub(super) static ANIM_GRAPH_METHODS: [NativeFunction; 9] = [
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
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Animator {
    state: u16,
    time: f32,
    from: Option<(u16, f32)>,
    fade: f32,
    faded: f32,
}

/// The weights of `points` at `v`: the two around it, by where it falls.
fn blend_weights(points: &[(f32, Box<str>)], v: f32) -> [(usize, f32); 2] {
    match points {
        [] => [(0, 0.0), (0, 0.0)],
        [_] => [(0, 1.0), (0, 0.0)],
        _ if v <= points[0].0 => [(0, 1.0), (0, 0.0)],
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
        match &state.motion {
            Motion::Clip(c) => length(c),
            Motion::Blend { param, points } => {
                let v = params.get(*param as usize).copied().unwrap_or(0.0);
                blend_weights(points, v)
                    .iter()
                    .filter(|(_, w)| *w > 0.0)
                    .map(|&(i, w)| length(&points[i].1) * w)
                    .sum()
            }
        }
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
        let rate = |s: u16| graph.states.get(s as usize).map_or(1.0, |s| s.rate);
        self.time += dt * rate(self.state);
        if let Some((s, t)) = &mut self.from {
            *t += dt * rate(*s);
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
                && match t.when {
                    When::Above(p, v) => param(p) > v,
                    When::Below(p, v) => param(p) < v,
                    When::Ended => {
                        !state.looping
                            && self.time >= Self::length(graph, self.state, params, length)
                    }
                }
        });
        if let Some(t) = fired {
            self.from = (t.fade > 0.0).then_some((self.state, self.time));
            self.fade = t.fade;
            self.faded = 0.0;
            self.state = t.to;
            self.time = 0.0;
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
        if let Some((s, t)) = self.from {
            Self::each_clip(graph, s, t, 1.0 - into, params, length, &mut each);
        }
        Self::each_clip(
            graph, self.state, self.time, into, params, length, &mut each,
        );
    }

    fn each_clip<'g>(
        graph: &'g Graph,
        s: u16,
        time: f32,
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
        let whole = Self::length(graph, s, params, length);
        let phase = if whole <= 0.0 {
            0.0
        } else if state.looping {
            (time % whole + whole) % whole / whole
        } else {
            (time / whole).clamp(0.0, 1.0)
        };
        match &state.motion {
            Motion::Clip(c) => each(ClipSample {
                clip: c,
                time: phase * length(c),
                weight,
            }),
            Motion::Blend { param, points } => {
                let v = params.get(*param as usize).copied().unwrap_or(0.0);
                for (i, w) in blend_weights(points, v) {
                    if w > 0.0 {
                        let clip = &*points[i].1;
                        each(ClipSample {
                            clip,
                            time: phase * length(clip),
                            weight: weight * w,
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hero() -> Graph {
        let mut g = Graph::default();
        let speed = g.param("speed").unwrap();
        let rise = g.param("rise").unwrap();
        g.states.push(AnimState {
            name: "move".into(),
            motion: Motion::Blend {
                param: speed,
                points: alloc::vec![
                    (0.0, "Idle".into()),
                    (2.0, "Walk".into()),
                    (6.0, "Run".into())
                ],
            },
            looping: true,
            rate: 1.0,
        });
        g.states.push(AnimState {
            name: "jump".into(),
            motion: Motion::Clip("Jump".into()),
            looping: false,
            rate: 1.0,
        });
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
