//! The stage: everything the Kit's Presentation commands produce, as the
//! frame reads it. The camera's view, the particles' sprites, the sound cues
//! waiting for the audio thread, the gamepad rumble waiting for the host,
//! the lights, the bars over entities, the animated entities with their
//! graphs, aims and sockets, and the debug shapes.
//!
//! A tick's commands reach the stage when the tick's commands are delivered;
//! a `FrameUpdate`'s as it calls them. The scheduler advances the stage once
//! a frame, after the frame's hooks: the camera eases, the particles move.
//! Debug shapes a tick drew last until the next tick delivers; those a frame
//! drew, until the next frame.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::anim::AnimGraph;
use super::camera::{Camera, CameraRig, CameraView};
use super::particles::{Particles, Sprite};
use super::synth::{Cue, Sound};
use super::{Particle, Sfx, Wave};
use crate::world::{EntityId, GameWorld};
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::native::Vec3;

/// The most cues waiting; more are dropped until the host drains them.
pub const MAX_CUES: usize = 64;
/// The distance within which a positioned sound plays at full gain, in
/// metres; past it the gain falls off with distance.
const HEARING: f32 = 8.0;
/// How far a positioned sound pans at most.
const PAN: f32 = 0.8;
/// The most lights the stage holds; more are dropped. The renderer draws
/// the brightest of those the camera sees.
pub const MAX_STAGE_LIGHTS: usize = 256;

/// A rumble of the local player's gamepads: its strong (low-frequency) and
/// weak (high-frequency) motors in `0..=1`, for `seconds`; both at zero, or
/// no time, stops the one playing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RumbleCue {
    pub strong: f32,
    pub weak: f32,
    pub seconds: f32,
}

/// A debug shape: removed from release builds with the calls that draw it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DebugShape {
    Line { from: Vec3, to: Vec3 },
    Box { center: Vec3, half_extents: Vec3 },
}

/// The most bars the stage holds; more are dropped.
pub const MAX_BARS: usize = 256;

/// A bar over an entity, where the frame draws it: a meter facing the
/// camera, `fraction` of it filled with `color` (linear RGB).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageBar {
    pub at: Vec3,
    pub fraction: f32,
    pub color: [f32; 3],
}

/// A bar and the entity it floats `height` metres above.
#[derive(Debug, Clone, Copy)]
struct HeldBar {
    on: EntityId,
    height: f32,
    bar: StageBar,
    /// A frame found the entity.
    placed: bool,
}

/// The most labels the stage holds; more are dropped.
pub const MAX_LABELS: usize = 256;

/// A label over an entity, where the frame draws it: `text` facing the
/// viewer, `size` dp tall, in `color` (linear RGB). Its `on` keeps a
/// frame's labels in one order, so each keeps the text node that draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct StageLabel {
    pub on: EntityId,
    pub at: Vec3,
    pub text: Box<str>,
    pub size: f32,
    pub color: [f32; 3],
}

/// A label and how far above its entity it floats.
#[derive(Debug, Clone)]
struct HeldLabel {
    height: f32,
    label: StageLabel,
    placed: bool,
}

/// The most animated entities the stage holds; more are dropped.
pub const MAX_ANIMATORS: usize = 4096;
/// The most aims an animated entity holds.
pub const MAX_AIMS: usize = 8;

/// How an aim bends a model toward its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimKind {
    /// The node turns to face it (a head, an eye, a turret).
    Look,
    /// The node's two parents bend so that it reaches it (an arm, a leg).
    Reach,
}

/// An aim of an animated entity: its model's node `node`, bent toward
/// `target` after the graph posed it.
#[derive(Debug, Clone, PartialEq)]
pub struct StageAim {
    pub node: Box<str>,
    pub target: Vec3,
    pub kind: AimKind,
}

/// An entity its graph animates: the graph, its parameters (the first two
/// the entity's own motion as drawn), and the aims over it.
#[derive(Debug, Clone, PartialEq)]
pub struct StageAnimator {
    pub on: EntityId,
    pub graph: AnimGraph,
    pub params: Vec<f32>,
    pub aims: Vec<StageAim>,
    /// Where a frame last drew the entity.
    last: Option<Vec3>,
}

impl StageAnimator {
    /// `on` animated by `graph`, its parameters at zero: what a tool
    /// driving the server without a game makes.
    pub fn new(on: EntityId, graph: AnimGraph) -> StageAnimator {
        StageAnimator {
            on,
            params: alloc::vec![0.0; graph.graph().params.len()],
            graph,
            aims: Vec::new(),
            last: None,
        }
    }
}

/// An entity drawn at a node of another's model: a weapon in a hand, a
/// rider on a saddle.
#[derive(Debug, Clone, PartialEq)]
pub struct StageSocket {
    pub on: EntityId,
    pub to: EntityId,
    pub socket: Box<str>,
}

/// A light the stage holds, where the frame draws it: a point light, or a
/// spot light when it has a cone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageLight {
    pub at: Vec3,
    /// Linear RGB.
    pub color: [f32; 3],
    pub intensity: f32,
    /// The distance it reaches, in metres.
    pub range: f32,
    pub cone: Option<LightCone>,
}

/// A spot light's cone: full inside `inner`, dark past `outer`, both
/// half-angles in radians about `direction`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightCone {
    pub direction: Vec3,
    pub inner: f32,
    pub outer: f32,
}

/// A light and what it follows: an entity, drawn where the entity is, or
/// nothing, fixed where it was placed.
#[derive(Debug, Clone, Copy)]
struct HeldLight {
    on: Option<EntityId>,
    light: StageLight,
    /// Placed where it is drawn: an entity's light once a frame found it.
    placed: bool,
}

/// A change to the player's own bindings a Presentation hook asked for,
/// which the scheduler applies after the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebindCue {
    Key(viso_behavior::input::Action, viso_behavior::input::Key),
    Pad(
        viso_behavior::input::Action,
        viso_behavior::input::PadButton,
    ),
    /// Back to the package's bindings.
    Reset,
}

/// What the Kit's Presentation commands produce.
#[derive(Debug, Clone, Default)]
pub struct Stage {
    rebinds: Vec<RebindCue>,
    camera: Camera,
    particles: Particles,
    cues: Vec<Cue>,
    rumble: Option<RumbleCue>,
    lights: Vec<HeldLight>,
    bars: Vec<HeldBar>,
    labels: Vec<HeldLabel>,
    animators: Vec<StageAnimator>,
    sockets: Vec<StageSocket>,
    tick_shapes: Vec<DebugShape>,
    frame_shapes: Vec<DebugShape>,
    in_frame: bool,
}

impl Stage {
    /// The camera's view.
    pub fn view(&self) -> CameraView {
        self.camera.view()
    }

    /// The particles as the frame draws them.
    pub fn sprites(&self) -> impl Iterator<Item = Sprite> + '_ {
        self.particles.sprites()
    }

    /// The particles alive.
    pub fn particles(&self) -> usize {
        self.particles.len()
    }

    /// The particle emitters running.
    pub fn emitters(&self) -> usize {
        self.particles.emitters()
    }

    /// Asks for a change to the player's bindings.
    pub(crate) fn rebind(&mut self, cue: RebindCue) {
        if self.rebinds.len() < 64 {
            self.rebinds.push(cue);
        }
    }

    /// The binding changes asked for since the last call.
    pub(crate) fn take_rebinds(&mut self) -> Vec<RebindCue> {
        core::mem::take(&mut self.rebinds)
    }

    /// The sound cues issued since the last drain.
    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// Takes the sound cues, in issue order, for the audio thread's
    /// [`Synth`](super::Synth).
    pub fn drain_cues(&mut self) -> alloc::vec::Drain<'_, Cue> {
        self.cues.drain(..)
    }

    /// The rumble last asked for since the host took one.
    pub fn rumble_cue(&self) -> Option<RumbleCue> {
        self.rumble
    }

    /// Takes the rumble last asked for, for the host to play.
    pub fn take_rumble(&mut self) -> Option<RumbleCue> {
        self.rumble.take()
    }

    /// The lights to draw this frame.
    pub fn lights(&self) -> impl Iterator<Item = &StageLight> {
        self.lights.iter().filter(|l| l.placed).map(|l| &l.light)
    }

    /// The bars to draw this frame.
    pub fn bars(&self) -> impl Iterator<Item = &StageBar> {
        self.bars.iter().filter(|b| b.placed).map(|b| &b.bar)
    }

    /// The labels to draw this frame, by entity.
    pub fn labels(&self) -> impl Iterator<Item = &StageLabel> {
        self.labels.iter().filter(|l| l.placed).map(|l| &l.label)
    }

    /// The animated entities.
    pub fn animators(&self) -> &[StageAnimator] {
        &self.animators
    }

    /// The entities drawn at a node of another's model.
    pub fn sockets(&self) -> &[StageSocket] {
        &self.sockets
    }

    /// The debug shapes to draw this frame.
    pub fn debug_shapes(&self) -> impl Iterator<Item = &DebugShape> {
        self.tick_shapes.iter().chain(&self.frame_shapes)
    }

    pub(super) fn camera(&mut self, rig: CameraRig) {
        self.camera.set(rig);
    }

    pub(super) fn shake(&mut self, strength: f32, seconds: f32) {
        self.camera.shake(strength, seconds);
    }

    pub(super) fn burst(&mut self, kind: Particle, at: Vec3, count: i64) {
        self.particles.burst(kind, at.to_array(), count);
    }

    pub(super) fn emit(&mut self, entity: EntityId, kind: Particle) {
        self.particles.emit(entity, kind);
    }

    pub(super) fn stop_emit(&mut self, entity: EntityId) {
        self.particles.stop(entity);
    }

    /// Lights `on` an entity, replacing its light, or places a fixed one.
    pub(super) fn light(&mut self, on: Option<EntityId>, light: StageLight) {
        let held = HeldLight {
            on,
            light,
            placed: on.is_none(),
        };
        let same = on.and_then(|e| self.lights.iter().position(|l| l.on == Some(e)));
        if let Some(i) = same {
            // Where the entity was last drawn, until the frame places it.
            let old = self.lights[i];
            self.lights[i] = HeldLight {
                light: StageLight {
                    at: old.light.at,
                    ..light
                },
                ..old
            };
        } else if self.lights.len() < MAX_STAGE_LIGHTS {
            self.lights.push(held);
        }
    }

    /// Makes an entity's light a spot light of `cone`.
    pub(super) fn cone(&mut self, on: EntityId, cone: LightCone) {
        if let Some(l) = self.lights.iter_mut().find(|l| l.on == Some(on)) {
            l.light.cone = Some(cone);
        }
    }

    /// Puts out an entity's light.
    pub(super) fn unlight(&mut self, on: EntityId) {
        self.lights.retain(|l| l.on != Some(on));
    }

    /// Shows a bar `height` metres above an entity, `fraction` filled,
    /// replacing its bar.
    pub(super) fn bar(&mut self, on: EntityId, height: f32, fraction: f32, color: [f32; 3]) {
        if let Some(b) = self.bars.iter_mut().find(|b| b.on == on) {
            b.height = height;
            b.bar.fraction = fraction;
            b.bar.color = color;
        } else if self.bars.len() < MAX_BARS {
            self.bars.push(HeldBar {
                on,
                height,
                bar: StageBar {
                    at: Vec3::ZERO,
                    fraction,
                    color,
                },
                placed: false,
            });
        }
    }

    /// Takes an entity's bar away.
    pub(super) fn unbar(&mut self, on: EntityId) {
        self.bars.retain(|b| b.on != on);
    }

    /// Shows `text` `height` metres above an entity, `size` dp tall,
    /// replacing its label.
    pub(super) fn label(
        &mut self,
        on: EntityId,
        text: &str,
        height: f32,
        size: f32,
        color: [f32; 3],
    ) {
        let at = match self.labels.binary_search_by_key(&on, |l| l.label.on) {
            Ok(at) => at,
            Err(_) if self.labels.len() >= MAX_LABELS => return,
            Err(at) => {
                self.labels.insert(
                    at,
                    HeldLabel {
                        height,
                        label: StageLabel {
                            on,
                            at: Vec3::ZERO,
                            text: text.into(),
                            size,
                            color,
                        },
                        placed: false,
                    },
                );
                return;
            }
        };
        let held = &mut self.labels[at];
        held.height = height;
        if *held.label.text != *text {
            held.label.text = text.into();
        }
        held.label.size = size;
        held.label.color = color;
    }

    /// Takes an entity's label away.
    pub(super) fn unlabel(&mut self, on: EntityId) {
        self.labels.retain(|l| l.label.on != on);
    }

    /// Animates an entity by `graph`, keeping its parameters when the
    /// graph is the one it has.
    pub(super) fn animate(&mut self, on: EntityId, graph: &AnimGraph) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.on == on) {
            if !a.graph.same(graph) {
                a.params.resize(graph.graph().params.len(), 0.0);
                a.graph = graph.clone();
            }
        } else if self.animators.len() < MAX_ANIMATORS {
            self.animators.push(StageAnimator {
                on,
                graph: graph.clone(),
                params: alloc::vec![0.0; graph.graph().params.len()],
                aims: Vec::new(),
                last: None,
            });
        }
    }

    /// Sets an animated entity's parameter `name`; an error naming what is
    /// missing.
    pub(super) fn anim_param(
        &mut self,
        on: EntityId,
        name: &str,
        value: f32,
    ) -> Result<(), &'static str> {
        let a = self
            .animators
            .iter_mut()
            .find(|a| a.on == on)
            .ok_or("the entity is not animated: `animate` it first")?;
        let p = a
            .graph
            .graph()
            .param(name)
            .ok_or("its graph has no such parameter")?;
        a.params[p as usize] = value;
        Ok(())
    }

    /// Stops animating an entity: it is drawn at rest.
    pub(super) fn unanimate(&mut self, on: EntityId) {
        self.animators.retain(|a| a.on != on);
    }

    /// Bends an animated entity's node toward `target`, replacing its aim
    /// of that node.
    pub(super) fn aim(
        &mut self,
        on: EntityId,
        node: &str,
        target: Vec3,
        kind: AimKind,
    ) -> Result<(), &'static str> {
        let a = self
            .animators
            .iter_mut()
            .find(|a| a.on == on)
            .ok_or("the entity is not animated: `animate` it first")?;
        if let Some(held) = a.aims.iter_mut().find(|h| &*h.node == node) {
            held.target = target;
            held.kind = kind;
        } else if a.aims.len() < MAX_AIMS {
            a.aims.push(StageAim {
                node: node.into(),
                target,
                kind,
            });
        } else {
            return Err("an entity holds at most 8 aims");
        }
        Ok(())
    }

    /// Lets every aim of an entity go.
    pub(super) fn unaim(&mut self, on: EntityId) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.on == on) {
            a.aims.clear();
        }
    }

    /// Draws an entity at the node `socket` of another's model.
    pub(super) fn attach(&mut self, on: EntityId, to: EntityId, socket: &str) {
        self.sockets.retain(|s| s.on != on);
        if self.sockets.len() < MAX_ANIMATORS {
            self.sockets.push(StageSocket {
                on,
                to,
                socket: socket.into(),
            });
        }
    }

    /// Draws an entity where it is again.
    pub(super) fn detach(&mut self, on: EntityId) {
        self.sockets.retain(|s| s.on != on);
    }

    /// Puts out every light.
    pub(super) fn clear_lights(&mut self) {
        self.lights.clear();
    }

    /// Cues `sfx`, placed at `at` when given: panned and quieted by where
    /// it is from the camera.
    /// Cues `sfx`, placed against the camera's view when `at` is given:
    /// what `kit.sound` and `kit.sound_at` do, and what the presentation
    /// does for a sound an animation cues.
    pub fn sound(&mut self, sfx: Sfx, at: Option<Vec3>) {
        let (gain, pan) = at.map_or((1.0, 0.0), |at| self.placed(at));
        self.cue(Cue {
            sound: Sound::Sfx(sfx),
            gain,
            pan,
        });
    }

    pub(super) fn tone(&mut self, wave: Wave, from: f32, to: f32, seconds: f32) {
        self.cue(Cue {
            sound: Sound::Tone {
                wave,
                from,
                to,
                seconds,
            },
            gain: 1.0,
            pan: 0.0,
        });
    }

    /// Asks for a rumble, replacing one not yet taken.
    pub(super) fn rumble(&mut self, cue: RumbleCue) {
        self.rumble = Some(cue);
    }

    pub(super) fn debug(&mut self, shape: DebugShape) {
        if self.in_frame {
            self.frame_shapes.push(shape);
        } else {
            self.tick_shapes.push(shape);
        }
    }

    /// Before a tick's commands are delivered.
    pub(crate) fn begin_tick(&mut self) {
        self.tick_shapes.clear();
    }

    /// Before a frame's hooks run.
    pub(crate) fn begin_frame(&mut self) {
        self.frame_shapes.clear();
        self.in_frame = true;
    }

    /// After a frame's hooks ran: the camera eases and the particles move
    /// `dt` seconds, the world drawn `alpha` of the way into the next tick.
    pub(crate) fn end_frame(&mut self, dt: f32, world: &GameWorld, alpha: f32) {
        self.in_frame = false;
        self.camera.advance(dt, world, alpha);
        self.particles.advance(dt, world, alpha);
        // An entity's light goes where the entity is drawn, and out with it.
        self.lights.retain_mut(|l| {
            let Some(e) = l.on else { return true };
            match world.interpolated(e, alpha) {
                Some(at) => {
                    l.light.at = at;
                    l.placed = true;
                    true
                }
                None => false,
            }
        });
        // A bar floats over where its entity is drawn, and goes with it.
        self.bars
            .retain_mut(|b| match world.interpolated(b.on, alpha) {
                Some(at) => {
                    b.bar.at = at + Vec3::new(0.0, b.height, 0.0);
                    b.placed = true;
                    true
                }
                None => false,
            });
        // A label floats over where its entity is drawn, and goes with it.
        self.labels
            .retain_mut(|l| match world.interpolated(l.label.on, alpha) {
                Some(at) => {
                    l.label.at = at + Vec3::new(0.0, l.height, 0.0);
                    l.placed = true;
                    true
                }
                None => false,
            });
        // An animated entity's motion as drawn is its graph's first two
        // parameters; it goes with its entity.
        self.animators.retain_mut(|a| {
            let Some(at) = world.interpolated(a.on, alpha) else {
                return false;
            };
            if dt > 0.0 {
                if let Some(last) = a.last {
                    let d = at - last;
                    a.params[0] = (d.x * d.x + d.z * d.z).sqrt() / dt;
                    a.params[1] = d.y / dt;
                }
                a.last = Some(at);
            }
            true
        });
        self.sockets.retain(|s| {
            world.interpolated(s.on, alpha).is_some() && world.interpolated(s.to, alpha).is_some()
        });
    }

    /// Starts over, as a rebuilt world does: no rig, particle, cue, rumble,
    /// light, bar, label, animator, socket or shape.
    pub(crate) fn reset(&mut self) {
        self.camera.reset();
        self.particles.clear();
        self.cues.clear();
        self.rumble = None;
        self.lights.clear();
        self.bars.clear();
        self.labels.clear();
        self.animators.clear();
        self.sockets.clear();
        self.tick_shapes.clear();
        self.frame_shapes.clear();
    }

    fn cue(&mut self, cue: Cue) {
        if self.cues.len() < MAX_CUES {
            self.cues.push(cue);
        }
    }

    /// The gain and pan of a sound at `at` heard from the camera.
    fn placed(&self, at: Vec3) -> (f32, f32) {
        let view = self.camera.view();
        let sub = |a: Vec3, b: Vec3| [a.x - b.x, a.y - b.y, a.z - b.z];
        let to = sub(at, view.eye);
        let distance = to.iter().map(|c| c * c).sum::<f32>().sqrt();
        if !distance.is_finite() || distance <= f32::EPSILON {
            return (1.0, 0.0);
        }
        let forward = sub(view.target, view.eye);
        let up = view.up.to_array();
        let right = [
            forward[1] * up[2] - forward[2] * up[1],
            forward[2] * up[0] - forward[0] * up[2],
            forward[0] * up[1] - forward[1] * up[0],
        ];
        let length = right.iter().map(|c| c * c).sum::<f32>().sqrt();
        let pan = if length > 0.0 {
            (0..3).map(|i| to[i] * right[i]).sum::<f32>() / (distance * length)
        } else {
            0.0
        };
        ((HEARING / distance).min(1.0), (pan * PAN).clamp(-1.0, 1.0))
    }
}
