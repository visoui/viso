//! `viso::game::kit`: the Quick Game Kit, a high-level typed surface over the
//! Game Profile. Terrain and basic models, camera rigs, prefabs, behaviors,
//! vehicles, particles and synthesized sound. It is Native Schema like the
//! rest of `viso::game`, not a parser special case.
//!
//! Every hook context reaches it as `.kit`. Each of its methods belongs to
//! one layer:
//!
//! - Simulation: `terrain`, `sprite`, `sprite_frame`, `wander`, `chase`,
//!   `patrol`, `idle`, `drive`, `vehicle` are `action`s that buffer
//!   ordinary world commands under the calling system (spawns, a sprite's
//!   cell, the steering the step lowers to `walk`, and the wheels a rigid
//!   body is driven on), committed and
//!   discarded like hand-written ones; `facing` reads the committed world.
//!   All reproduce on every target.
//! - Presentation: `camera`, `shake`, `burst`, `debris`, `emit`, `stop_emit`, the
//!   lights `light`, `cone`, `light_at`, `unlight`, `clear_lights` and a flat
//!   view's `ambient`, the
//!   bars `bar` and `unbar`, the labels `label` and `unlabel`, the animation `animate`, `anim_param`,
//!   `unanimate`, the aims `look_at`, `look_along`, `reach`, `reach_toward`,
//!   `aim_weight` and `unaim`, the sockets `attach` and `detach`,
//!   the cutscenes `sequence`, `cast`, `seek_sequence`, `skip_sequence`
//!   and the `letterbox`,
//!   `sound`, `sound_at`, `beep`, `rumble`, and the debug draws
//!   `debug_line` and `debug_box`.
//!   Called from the Simulation they are deferred commands delivered after
//!   their tick; from a `FrameUpdate` they run at once. They land on the
//!   game's [`Stage`].
//!
//! Models, prefabs, particles, sounds and waves are schema enums, never
//! strings: `Bundle::prefab(Prefab::car)`, `kit.sound(Sfx::coin)`.

mod air;
pub mod anim;
pub mod camera;
pub mod carve;
pub mod clip;
pub mod codec;
pub mod debris;
pub mod dig;
mod dynamics;
pub mod instrument;
pub mod music;
mod particles;
pub mod ragdoll;
pub mod rope;
mod scenery;
pub mod sequence;
pub mod softs;
pub mod soundfont;
pub mod spatial;
pub mod sprite;
mod stage;
pub(crate) mod steer;
mod synth;
mod terrain;
pub mod vehicle_sound;
pub mod wheels;

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use super::world::{BodyKind, Bundle, EntityId, GameWorld, Tag};
use viso_behavior::native::{
    Determinism, LookRef, NativeData, NativeError, NativeFunction, NativeLibrary, NativeObject,
    NativeType, Obj, SoundRef, Ticks, Vec3,
};
use viso_behavior::schema_enum;

pub use air::{Atmosphere, MAX_REACH, MAX_WIND, Precipitation};
pub use anim::{
    AnimGraph, AnimState, Animator, ClipSample, Graph, Layer, MOTION_PARAMS, Motion, Transition,
    When,
};
pub use camera::{Camera, CameraRig, CameraView, RigKind};
pub use carve::{CarveOp, carvable};
pub use clip::{
    BankSlot, Clip, ClipBank, SoundError, WavError, decode_sound, decode_wav, stream_sound,
};
pub use debris::{BurstSpec, DebrisChunk, MAX_BURST, MAX_DEBRIS};
pub use dig::{VoxelMarks, VoxelOp, VoxelShape, VoxelSource, VoxelSync};
pub use dynamics::Dynamics;
pub use instrument::{
    Chorus, Delay, Effects, Ensemble, Envelope, Filter, FilterMode, Instruments, Lfo, NoteCue,
    Oscillator, Patch, Program, Shape,
};
pub use music::{MusicCue, MusicEvent, MusicPlayer, Quantize, Score, Section, Stem};
pub use particles::{MAX_EMITTERS, MAX_PARTICLES, ParticleSprite};
pub use scenery::{
    MAX_EFFECTS, MAX_MIST, MAX_TRAMPLERS, Scenery, StageEffect, StageGrass, StageMist, StageSky,
    StageWater,
};
pub use sequence::{Beat, Ramp, Script, Sequence, Shot};
pub use soundfont::{FontError, SoundFont, Zone};
pub use spatial::{DistanceModel, Falloff, Placement};
pub use sprite::Sprite;
pub use stage::{
    AimKind, DebugShape, ForceCue, HapticCue, LightCone, MAX_AIMS, MAX_ANIMATORS, MAX_BARS,
    MAX_CUES, MAX_FOLLOWS, MAX_LABELS, MAX_STAGE_LIGHTS, PostLevel, RebindCue, RumbleCue,
    SoundOcclusion, Stage, StageAim, StageAnimator, StageBar, StageCurve, StageLabel, StageLight,
    StageLook, StageQuality, StageSocket,
};
pub use synth::{
    AudioCue, Cue, DEFAULT_VOICES, LoadMeter, MAX_VEHICLES, MAX_VOICES, MixCue, MixerLoad, Sound,
    Synth, YIELD, sfx_seconds,
};
pub use terrain::{Sculpt, Terrain};
pub use vehicle_sound::{EnginePreset, EngineSpec, Surface, VehicleInput, VehicleSound};
pub use wheels::Wheels;

use steer::{Chase, Control, Patrol, Wander};

/// The most waypoints a patrol route has.
pub const MAX_ROUTE: usize = 256;

schema_enum! {
    /// What a body is drawn as; `auto` draws it by its kind, `hidden` not
    /// at all (a sprite, a collider no one sees).
    Model = "viso::game::kit::Model" {
        Auto = "auto", Cube = "cube", Capsule = "capsule", Sphere = "sphere",
        Cylinder = "cylinder", Cone = "cone", Wedge = "wedge", Ground = "ground",
        Tree = "tree", Rock = "rock", Barrel = "barrel", Coin = "coin", Gem = "gem",
        Flag = "flag", Car = "car", Truck = "truck", Hero = "hero",
        Villager = "villager", Monster = "monster", Robot = "robot",
        Bark = "bark", Leaves = "leaves", Floor = "floor", Brick = "brick",
        Hidden = "hidden", Roof = "roof", Road = "road", Water = "water",
    }
}

schema_enum! {
    /// A ready-made body: its kind, size and model.
    Prefab = "viso::game::kit::Prefab" {
        Hero = "hero", Villager = "villager", Monster = "monster", Car = "car",
        Truck = "truck", Wall = "wall", Platform = "platform", Tree = "tree",
        Rock = "rock", Barrel = "barrel", Coin = "coin", Gem = "gem", Goal = "goal",
    }
}

schema_enum! {
    /// A kind of particle.
    Particle = "viso::game::kit::Particle" {
        Spark = "spark", Smoke = "smoke", Dust = "dust", Trail = "trail",
        Fire = "fire", Confetti = "confetti", Rain = "rain", Snow = "snow",
    }
}

schema_enum! {
    /// A GPU particle effect an entity gives off: rising smoke, flames,
    /// sparks, drifting dust.
    Effect = "viso::game::kit::Effect" {
        Smoke = "smoke", Fire = "fire", Sparks = "sparks", Dust = "dust",
    }
}

schema_enum! {
    /// What a body's surface is made of past its color: `plain` as drawn
    /// by default, `matte` without a highlight, `glass` clear and
    /// refracting, `metal` polished, `car_paint` coated with flakes,
    /// `glow` lit from within.
    Finish = "viso::game::kit::Finish" {
        Plain = "plain", Matte = "matte", Glass = "glass", Metal = "metal",
        CarPaint = "car_paint", Glow = "glow",
    }
}

schema_enum! {
    /// A synthesized sound of the bank.
    Sfx = "viso::game::kit::Sfx" {
        Jump = "jump", Shoot = "shoot", Zap = "zap", Grab = "grab", Angry = "angry",
        Calm = "calm", Rescue = "rescue", Shove = "shove", Board = "board",
        Coin = "coin", Hurt = "hurt", Win = "win", Lose = "lose",
        Powerup = "powerup", Explode = "explode", Click = "click", Step = "step",
        Squeak = "squeak", Roar = "roar", Bark = "bark", Moo = "moo",
        Clank = "clank", Whip = "whip",
    }
}

/// A mixer bus: a sound plays on one, at its volume and the master's. The
/// engine names three, `master`, `sfx` (what is not routed elsewhere) and
/// `music`; a game names the rest by setting their volume or routing a
/// sound to them (`kit.route(asset("voice/hello.wav"), "voice")`), up to
/// [`MAX_BUSES`] in all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bus(pub u8);

impl Bus {
    pub const MASTER: Bus = Bus(0);
    pub const SFX: Bus = Bus(1);
    pub const MUSIC: Bus = Bus(2);
}

/// The most buses a mixer has, the engine's three among them.
pub const MAX_BUSES: usize = 16;

schema_enum! {
    /// Where on a gamepad a haptic plays: through the whole of it, one
    /// handle or one trigger.
    HapticSpot = "viso::game::kit::HapticSpot" {
        Handles = "handles", LeftHandle = "left_handle", RightHandle = "right_handle",
        LeftTrigger = "left_trigger", RightTrigger = "right_trigger",
    }
}

schema_enum! {
    /// A tone's waveform. `noise` is white at 8000 Hz and darker below,
    /// its highs rolling off from its pitch.
    Wave = "viso::game::kit::Wave" {
        Sine = "sine", Square = "square", Saw = "saw", Triangle = "triangle",
        Noise = "noise",
    }
}

impl Model {
    /// The model `auto` stands for on a body of `kind`.
    pub fn resolve(self, kind: BodyKind) -> Model {
        match (self, kind) {
            (Model::Auto, BodyKind::Character) => Model::Capsule,
            (Model::Auto, _) => Model::Cube,
            (model, _) => model,
        }
    }
}

impl Prefab {
    /// What it spawns, at the origin and without tags.
    pub fn bundle(self) -> Bundle {
        let (kind, size, model) = match self {
            Prefab::Hero => (BodyKind::Character, [0.8, 1.8, 0.8], Model::Hero),
            Prefab::Villager => (BodyKind::Character, [0.8, 1.7, 0.8], Model::Villager),
            Prefab::Monster => (BodyKind::Character, [1.2, 1.6, 1.2], Model::Monster),
            Prefab::Car => (BodyKind::Character, [2.0, 1.2, 2.0], Model::Car),
            Prefab::Truck => (BodyKind::Character, [2.6, 2.0, 2.6], Model::Truck),
            Prefab::Wall => (BodyKind::Block, [4.0, 3.0, 0.5], Model::Cube),
            Prefab::Platform => (BodyKind::Block, [4.0, 0.5, 4.0], Model::Cube),
            Prefab::Tree => (BodyKind::Block, [0.6, 4.0, 0.6], Model::Tree),
            Prefab::Rock => (BodyKind::Block, [1.4, 1.0, 1.4], Model::Rock),
            Prefab::Barrel => (BodyKind::Block, [0.8, 1.0, 0.8], Model::Barrel),
            Prefab::Coin => (BodyKind::Sensor, [0.6, 0.6, 0.6], Model::Coin),
            Prefab::Gem => (BodyKind::Sensor, [0.5, 0.5, 0.5], Model::Gem),
            Prefab::Goal => (BodyKind::Sensor, [2.0, 3.0, 2.0], Model::Flag),
        };
        Bundle::new(kind, Vec3::from_array(size)).model(model)
    }
}

/// The Kit of a game, behind a `viso::game::kit::Kit` handle: its world and
/// its stage.
#[derive(Debug)]
pub struct Kit {
    world: Obj<GameWorld>,
    stage: Rc<RefCell<Stage>>,
}

impl NativeObject for Kit {
    const PATH: &'static str = "viso::game::kit::Kit";
}

impl Kit {
    /// The Kit over `world` and `stage`.
    pub(crate) fn new(world: &Obj<GameWorld>, stage: &Rc<RefCell<Stage>>) -> Obj<Kit> {
        Obj::new(Kit {
            world: world.clone(),
            stage: stage.clone(),
        })
    }

    fn stage(&self) -> core::cell::RefMut<'_, Stage> {
        self.stage.borrow_mut()
    }
}

/// The error naming a bus past the mixer's [`MAX_BUSES`].
fn too_many_buses(name: &str) -> NativeError {
    NativeError::new(format!(
        "a mixer has {MAX_BUSES} buses at most: `{name}` is one too many"
    ))
}

/// `v` as a level from `lo` to 1, one beyond held to them.
fn unit(what: &str, v: f64, lo: f64) -> Result<f32, NativeError> {
    if v.is_finite() {
        Ok(v.clamp(lo, 1.0) as f32)
    } else {
        Err(NativeError::new(format!("a {what} is finite, not {v}")))
    }
}

/// `v` as a finite, non-negative `F32`, or an error naming `what`.
fn amount(what: &str, v: f64) -> Result<f32, NativeError> {
    let f = v as f32;
    if f.is_finite() && f >= 0.0 {
        Ok(f)
    } else {
        Err(NativeError::new(format!(
            "a {what} is finite and not negative, not {v}"
        )))
    }
}

/// A light of `color` (linear RGB, each channel not negative) at
/// `intensity` reaching `range` metres.
fn stage_light(
    at: Vec3,
    color: Vec3,
    intensity: f64,
    range: f64,
) -> Result<StageLight, NativeError> {
    let color = color.to_array();
    if !color.iter().all(|c| c.is_finite() && *c >= 0.0) {
        return Err(NativeError::new(format!(
            "a light's color is finite and not negative, not {color:?}"
        )));
    }
    Ok(StageLight {
        at,
        color,
        intensity: amount("light intensity", intensity)?,
        range: amount("light range", range)?,
        cone: None,
        clearance: [0.0; 3],
    })
}

/// The cone `inner_deg` and `outer_deg` from `direction`: the outer at most
/// 89°, the inner at most the outer.
fn light_cone(direction: Vec3, inner_deg: f64, outer_deg: f64) -> Result<LightCone, NativeError> {
    let length = direction.length();
    if !(length.is_finite() && length > 0.0) {
        return Err(NativeError::new("a spot light points somewhere"));
    }
    let outer = amount("spot cone", outer_deg)?.min(89.0);
    let inner = amount("spot cone", inner_deg)?.min(outer);
    Ok(LightCone {
        direction: direction / length,
        inner: inner.to_radians(),
        outer: outer.to_radians(),
    })
}

/// A Simulation method: it reads or writes the world and reproduces on every
/// target.
const fn simulation(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_all()
}

static KIT_METHODS: [NativeFunction; 122] = [
    simulation(
        viso_behavior::native!(action "terrain" |_cx, this: Obj<Kit>, terrain: Terrain| -> i64 {
            if terrain.fixed_sun().is_some() {
                return Err(NativeError::new(
                    "a fixed sun lights a scene's smooth terrain (`Scene.terrain`); `kit.terrain` lays terraces of blocks, shaded by the shadow cascades",
                ));
            }
            let blocks = terrain.blocks()?;
            Ok(this.world.place_statics(&blocks, [], [], [])? as i64)
        }),
    ),
    simulation(
        viso_behavior::native!(action "sprite" |_cx, this: Obj<Kit>, id: EntityId, sprite: Sprite| -> () {
            this.world.set_sprite(id, |_| Some(sprite))
        }),
    ),
    simulation(
        viso_behavior::native!(action "sprite_frame" |_cx, this: Obj<Kit>, id: EntityId, cell: i64, flip: bool| -> () {
            this.world.set_sprite(id, |s| {
                let s = s?;
                let most = i64::from(s.cols) * i64::from(s.rows);
                let frame = u16::try_from(cell).ok().filter(|&f| i64::from(f) < most)?;
                Some(Sprite { frame, frames: 1, fps: 0.0, flip, ..s })
            })
        }),
    ),
    simulation(
        viso_behavior::native!(action "wander" |_cx, this: Obj<Kit>, id: EntityId, range: f64, speed: f64, pause: Ticks| -> () {
            let wander = Wander {
                home: [0.0; 3],
                range: amount("wander range", range)?,
                speed: amount("speed", speed)?,
                pause: u32::try_from(pause.0).unwrap_or(u32::MAX),
                goal: [0.0; 3],
                wait: 0,
            };
            this.world.control(id, Control::Wander(wander))
        }),
    ),
    simulation(
        viso_behavior::native!(action "chase" |_cx, this: Obj<Kit>, id: EntityId, tag: Tag, range: f64, speed: f64| -> () {
            let chase = Chase {
                tags: tag.bit(),
                range: amount("chase range", range)?,
                speed: amount("speed", speed)?,
            };
            this.world.control(id, Control::Chase(chase))
        }),
    ),
    simulation(
        viso_behavior::native!(action "patrol" |_cx, this: Obj<Kit>, id: EntityId, route: Vec<Vec3>, speed: f64| -> () {
            if route.len() > MAX_ROUTE {
                return Err(NativeError::new(format!(
                    "a patrol route has at most {MAX_ROUTE} waypoints, not {}",
                    route.len()
                )));
            }
            let route: alloc::sync::Arc<[[f32; 3]]> = route.iter().map(|p| p.to_array()).collect();
            if route.iter().flatten().any(|c| !c.is_finite()) {
                return Err(NativeError::new("a patrol waypoint is finite"));
            }
            let patrol = Patrol {
                route,
                id: 0,
                speed: amount("speed", speed)?,
                next: 0,
            };
            this.world.control(id, Control::Patrol(patrol))
        }),
    ),
    simulation(viso_behavior::native!(action "idle" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.world.control(id, Control::None)?;
        this.world.nav_stop(id)
    })),
    simulation(
        viso_behavior::native!(action "go_to" |_cx, this: Obj<Kit>, id: EntityId, goal: Vec3, speed: f64| -> () {
            this.world.go_to(id, goal, amount("speed", speed)?)
        }),
    ),
    simulation(viso_behavior::native!(fn "arrived" |_cx, this: Obj<Kit>, id: EntityId| -> bool {
        Ok(this.world.nav_arrived(id))
    })),
    simulation(viso_behavior::native!(fn "path" |_cx, this: Obj<Kit>, from: Vec3, to: Vec3| -> Vec<Vec3> {
        Ok(this.world.find_path(from, to))
    })),
    simulation(
        viso_behavior::native!(action "drive" |_cx, this: Obj<Kit>, id: EntityId, throttle: f64, steer: f64| -> () {
            this.world.drive(id, throttle as f32, steer as f32)
        }),
    ),
    simulation(
        viso_behavior::native!(action "rope" |_cx, this: Obj<Kit>, a: EntityId, b: EntityId, links: i64, radius: f64, color: Vec3| -> Vec<EntityId> {
            this.world.rope(a, b, links, radius as f32, color)
        }),
    ),
    simulation(
        viso_behavior::native!(action "carve" |_cx, this: Obj<Kit>, target: EntityId, op: CarveOp, shape: Model, at: Vec3, size: Vec3| -> EntityId {
            this.world.carve(target, op, shape, at, size)
        }),
    ),
    simulation(
        viso_behavior::native!(action "voxels" |_cx, this: Obj<Kit>, cell: f64, ground: f64| -> EntityId {
            this.world.voxels(cell as f32, ground as f32)
        }),
    ),
    simulation(
        viso_behavior::native!(action "voxel" |_cx, this: Obj<Kit>, op: VoxelOp, shape: VoxelShape, at: Vec3, size: Vec3, material: i64| -> EntityId {
            this.world.voxel(op, shape, at, size, material)
        }),
    ),
    simulation(
        viso_behavior::native!(action "ragdoll" |_cx, this: Obj<Kit>, id: EntityId, push: Vec3| -> Vec<EntityId> {
            this.world.ragdoll(id, push)
        }),
    ),
    simulation(
        viso_behavior::native!(action "unragdoll" |_cx, this: Obj<Kit>, id: EntityId, seconds: f64| -> () {
            this.world.unragdoll(id, seconds as f32)
        }),
    ),
    simulation(
        viso_behavior::native!(action "vehicle" |_cx, this: Obj<Kit>, id: EntityId, wheels: Wheels| -> () {
            this.world.vehicle(id, wheels)
        }),
    ),
    simulation(viso_behavior::native!(fn "facing" |_cx, this: Obj<Kit>, id: EntityId| -> Vec3 {
        let [x, z] = this
            .world
            .facing(id)
            .ok_or_else(|| {
                let why = if this.world.is_alive(id) {
                    "is no character, so it faces no way"
                } else {
                    "is not alive"
                };
                NativeError::new(format!("entity {id} {why}"))
            })?;
        Ok(Vec3::new(x, 0.0, z))
    })),
    viso_behavior::native!(action "camera" |_cx, this: Obj<Kit>, rig: CameraRig| -> () {
        this.stage().camera(rig);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "rebind" |_cx, this: Obj<Kit>, action: viso_behavior::input::Action, key: viso_behavior::input::Key| -> () {
        this.stage().rebind(stage::RebindCue::Key(action, key));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "rebind_pad" |_cx, this: Obj<Kit>, action: viso_behavior::input::Action, button: viso_behavior::input::PadButton| -> () {
        this.stage().rebind(stage::RebindCue::Pad(action, button));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "reset_bindings" |_cx, this: Obj<Kit>| -> () {
        this.stage().rebind(stage::RebindCue::Reset);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "shake" |_cx, this: Obj<Kit>, strength: f64, seconds: f64| -> () {
        this.stage().shake(strength as f32, seconds as f32);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "burst" |_cx, this: Obj<Kit>, kind: Particle, at: Vec3, count: i64| -> () {
        this.stage().burst(kind, at, count);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "emit" |_cx, this: Obj<Kit>, id: EntityId, kind: Particle| -> () {
        this.stage().emit(id, kind);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "stop_emit" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().stop_emit(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "water" |_cx, this: Obj<Kit>, level: f64, swell: f64| -> () {
        this.stage().scenery_mut().set_water(level, swell)
    })
    .presentation(),
    viso_behavior::native!(action "clear_water" |_cx, this: Obj<Kit>| -> () {
        this.stage().scenery_mut().clear_water();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "grass" |_cx, this: Obj<Kit>, layer: i64, density: f64, height: f64| -> () {
        this.stage().scenery_mut().set_grass(layer, density, height)
    })
    .presentation(),
    viso_behavior::native!(action "clear_grass" |_cx, this: Obj<Kit>| -> () {
        this.stage().scenery_mut().clear_grass();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "trample" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().scenery_mut().trample(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "untrample" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().scenery_mut().untrample(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "mist" |_cx, this: Obj<Kit>, at: Vec3, half: Vec3, density: f64, color: Vec3| -> () {
        this.stage().scenery_mut().add_mist(at, half, density, color)
    })
    .presentation(),
    viso_behavior::native!(action "clear_mist" |_cx, this: Obj<Kit>| -> () {
        this.stage().scenery_mut().clear_mist();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "sky" |_cx, this: Obj<Kit>, sun: Vec3, stars: f64| -> () {
        this.stage().scenery_mut().set_sky(sun, stars)
    })
    .presentation(),
    viso_behavior::native!(action "clear_sky" |_cx, this: Obj<Kit>| -> () {
        this.stage().scenery_mut().clear_sky();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "reflections" |_cx, this: Obj<Kit>, strength: f64| -> () {
        this.stage().scenery_mut().set_reflections(strength)
    })
    .presentation(),
    viso_behavior::native!(action "bounce" |_cx, this: Obj<Kit>, strength: f64| -> () {
        this.stage().scenery_mut().set_bounce(strength)
    })
    .presentation(),
    viso_behavior::native!(action "shafts" |_cx, this: Obj<Kit>, strength: f64| -> () {
        this.stage().scenery_mut().set_shafts(strength)
    })
    .presentation(),
    viso_behavior::native!(action "auto_exposure" |_cx, this: Obj<Kit>, on: bool| -> () {
        this.stage().scenery_mut().set_auto_exposure(on);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "casting" |_cx, this: Obj<Kit>, id: EntityId, on: bool| -> () {
        this.stage().scenery_mut().set_casting(id, on);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "effect" |_cx, this: Obj<Kit>, id: EntityId, effect: Effect| -> () {
        this.stage().scenery_mut().set_effect(id, effect);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "stop_effect" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().scenery_mut().stop_effect(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "finish" |_cx, this: Obj<Kit>, id: EntityId, finish: Finish| -> () {
        this.stage().scenery_mut().set_finish(id, finish);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "light" |_cx, this: Obj<Kit>, id: EntityId, color: Vec3, intensity: f64, range: f64| -> () {
        let light = stage_light(Vec3::ZERO, color, intensity, range)?;
        this.stage().light(Some(id), light);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "cone" |_cx, this: Obj<Kit>, id: EntityId, direction: Vec3, inner_deg: f64, outer_deg: f64| -> () {
        let cone = light_cone(direction, inner_deg, outer_deg)?;
        this.stage().cone(id, cone);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "ambient" |_cx, this: Obj<Kit>, color: Vec3| -> () {
        this.stage().set_ambient(color.to_array());
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "atmosphere" |_cx, this: Obj<Kit>, air: Atmosphere| -> () {
        this.stage().set_atmosphere(Some(air.checked()?));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "clear_atmosphere" |_cx, this: Obj<Kit>| -> () {
        this.stage().set_atmosphere(None);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "precipitation" |_cx, this: Obj<Kit>, p: Precipitation| -> () {
        this.stage().set_precipitation(p.checked()?);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "wind" |_cx, this: Obj<Kit>, wind: Vec3| -> () {
        let wind = air::checked_wind(wind)?;
        this.stage().set_wind(wind);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "light_at" |_cx, this: Obj<Kit>, at: Vec3, color: Vec3, intensity: f64, range: f64| -> () {
        if !at.to_array().iter().all(|c| c.is_finite()) {
            return Err(NativeError::new("a light's place is finite"));
        }
        let light = stage_light(at, color, intensity, range)?;
        this.stage().light(None, light);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "unlight" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().unlight(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "clear_lights" |_cx, this: Obj<Kit>| -> () {
        this.stage().clear_lights();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "bar" |_cx, this: Obj<Kit>, id: EntityId, height: f64, fraction: f64, color: Vec3| -> () {
        let color = color.to_array();
        if !color.iter().all(|c| c.is_finite() && *c >= 0.0) {
            return Err(NativeError::new(format!(
                "a bar's color is finite and not negative, not {color:?}"
            )));
        }
        if !height.is_finite() {
            return Err(NativeError::new("a bar's height is finite"));
        }
        let fraction = amount("bar fraction", fraction)?.min(1.0);
        this.stage().bar(id, height as f32, fraction, color);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "unbar" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().unbar(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "label" |_cx, this: Obj<Kit>, id: EntityId, text: alloc::string::String, height: f64, size: f64, color: Vec3| -> () {
        let color = color.to_array();
        if !color.iter().all(|c| c.is_finite() && *c >= 0.0) {
            return Err(NativeError::new(format!(
                "a label's color is finite and not negative, not {color:?}"
            )));
        }
        if !height.is_finite() {
            return Err(NativeError::new("a label's height is finite"));
        }
        if !(size.is_finite() && size > 0.0) {
            return Err(NativeError::new(format!("a label's size is above 0, not {size}")));
        }
        this.stage().label(id, &text, height as f32, size as f32, color);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "unlabel" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().unlabel(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "animate" |_cx, this: Obj<Kit>, id: EntityId, graph: Obj<AnimGraph>| -> () {
        this.stage().animate(id, &graph);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "anim_param" |_cx, this: Obj<Kit>, id: EntityId, name: alloc::string::String, value: f64| -> () {
        let value = value as f32;
        if !value.is_finite() {
            return Err(NativeError::new("an animation parameter is finite"));
        }
        this.stage()
            .anim_param(id, &name, value)
            .map_err(|e| NativeError::new(format!("`anim_param(\"{name}\")`: {e}")))
    })
    .presentation(),
    viso_behavior::native!(action "unanimate" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().unanimate(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "look_at" |_cx, this: Obj<Kit>, id: EntityId, node: alloc::string::String, at: Vec3| -> () {
        this.stage()
            .aim(id, &node, at, AimKind::Look, |a| a.above = 0)
            .map_err(|e| NativeError::new(format!("`look_at(\"{node}\")`: {e}")))
    })
    .presentation(),
    viso_behavior::native!(action "look_along" |_cx, this: Obj<Kit>, id: EntityId, node: alloc::string::String, above: i64, at: Vec3| -> () {
        if !(0..=8).contains(&above) {
            return Err(NativeError::new(format!(
                "`look_along(\"{node}\")`: from 0 to 8 nodes above it share a look, not {above}"
            )));
        }
        this.stage()
            .aim(id, &node, at, AimKind::Look, |a| a.above = above as u8)
            .map_err(|e| NativeError::new(format!("`look_along(\"{node}\")`: {e}")))
    })
    .presentation(),
    viso_behavior::native!(action "reach" |_cx, this: Obj<Kit>, id: EntityId, node: alloc::string::String, at: Vec3| -> () {
        this.stage()
            .aim(id, &node, at, AimKind::Reach, |a| a.pole = None)
            .map_err(|e| NativeError::new(format!("`reach(\"{node}\")`: {e}")))
    })
    .presentation(),
    viso_behavior::native!(action "reach_toward" |_cx, this: Obj<Kit>, id: EntityId, node: alloc::string::String, at: Vec3, pole: Vec3| -> () {
        this.stage()
            .aim(id, &node, at, AimKind::Reach, |a| a.pole = Some(pole))
            .map_err(|e| NativeError::new(format!("`reach_toward(\"{node}\")`: {e}")))
    })
    .presentation(),
    viso_behavior::native!(action "aim_weight" |_cx, this: Obj<Kit>, id: EntityId, node: alloc::string::String, weight: f32| -> () {
        this.stage()
            .aim_weight(id, &node, weight)
            .map_err(|e| NativeError::new(format!("`aim_weight(\"{node}\")`: {e}")))
    })
    .presentation(),
    viso_behavior::native!(action "unaim" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().unaim(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "post" |_cx, this: Obj<Kit>, level: alloc::string::String| -> () {
        let level = PostLevel::named(&level).ok_or_else(|| {
            NativeError::new(format!(
                "a post level is `auto`, `off`, `smooth`, `glow` or `temporal`, not `{level}`"
            ))
        })?;
        this.stage().set_post(level);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "look" |_cx, this: Obj<Kit>, name: alloc::string::String| -> () {
        let look = StageLook::named(&name).ok_or_else(|| {
            NativeError::new(format!(
                "a look is `none`, `film`, `noir` or `ink`, not `{name}`"
            ))
        })?;
        *this.stage().look_mut() = look;
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "tone_curve" |_cx, this: Obj<Kit>, name: alloc::string::String| -> () {
        let curve = StageCurve::named(&name).ok_or_else(|| {
            NativeError::new(format!(
                "a tone curve is `neutral`, `aces`, `agx`, `filmic`, `reinhard` or `linear`, not `{name}`"
            ))
        })?;
        this.stage().look_mut().curve = curve;
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "grade" |_cx, this: Obj<Kit>, exposure: f32, contrast: f32, saturation: f32| -> () {
        let mut stage = this.stage();
        let look = stage.look_mut();
        look.exposure = exposure;
        look.contrast = contrast.max(0.0);
        look.saturation = saturation.max(0.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "white_balance" |_cx, this: Obj<Kit>, temperature: f32, tint: f32| -> () {
        let mut stage = this.stage();
        let look = stage.look_mut();
        look.temperature = temperature.clamp(-1.0, 1.0);
        look.tint = tint.clamp(-1.0, 1.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "vignette" |_cx, this: Obj<Kit>, strength: f32| -> () {
        this.stage().look_mut().vignette = strength.clamp(0.0, 1.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "film_grain" |_cx, this: Obj<Kit>, strength: f32| -> () {
        this.stage().look_mut().grain = strength.max(0.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "aberration" |_cx, this: Obj<Kit>, amount: f32| -> () {
        this.stage().look_mut().aberration = amount.max(0.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "fade" |_cx, this: Obj<Kit>, color: Vec3, amount: f32| -> () {
        let mut stage = this.stage();
        let look = stage.look_mut();
        look.fade = [color.x, color.y, color.z];
        look.fade_amount = amount.clamp(0.0, 1.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "zoom" |_cx, this: Obj<Kit>, zoom: f32| -> () {
        this.stage().look_mut().zoom = zoom.max(0.01);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "focus" |_cx, this: Obj<Kit>, distance: f32, range: f32, blur: f32| -> () {
        this.stage().look_mut().focus = [distance.max(0.0), range.max(0.0), blur.max(0.0)];
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "outlines" |_cx, this: Obj<Kit>, width: f32, color: Vec3, creases: bool| -> () {
        let mut stage = this.stage();
        let look = stage.look_mut();
        look.outline_width = width.max(0.0);
        look.outline_color = [color.x, color.y, color.z, 1.0];
        look.creases = creases;
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "motion_blur" |_cx, this: Obj<Kit>, shutter: f32| -> () {
        this.stage().look_mut().motion_blur = shutter.clamp(0.0, 1.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "glow_tint" |_cx, this: Obj<Kit>, color: Vec3| -> () {
        this.stage().look_mut().glow_tint = [color.x, color.y, color.z].map(|c| c.max(0.0));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "lut" |_cx, this: Obj<Kit>, table: LookRef, amount: f32| -> () {
        let mut stage = this.stage();
        let look = stage.look_mut();
        look.lut = table.0;
        look.lut_amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "debris" |_cx, this: Obj<Kit>, at: Vec3, count: i64, size: f64, speed: f64, color: Vec3| -> () {
        let spec = debris::spec(at, count, size, speed, color)?;
        this.stage().burst_debris(spec, 0.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "jelly" |_cx, this: Obj<Kit>, id: EntityId, radius: f64, color: Vec3| -> () {
        let radius = softs::size("jelly's radius", radius, 4.0)?;
        let color = softs::color(color)?;
        let Some((at, rot)) = softs::place_of(&this.world, id, 1.0) else { return Ok(()) };
        this.stage().jelly(id, at, rot, radius, color);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "cloth" |_cx, this: Obj<Kit>, id: EntityId, width: f64, height: f64, color: Vec3| -> () {
        let size = [softs::size("cloth's width", width, 4.0)?, softs::size("cloth's height", height, 6.0)?];
        let color = softs::color(color)?;
        let Some((at, rot)) = softs::place_of(&this.world, id, 1.0) else { return Ok(()) };
        this.stage().cloth(id, at, rot, size, color);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "drop_soft" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().drop_soft(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "letterbox" |_cx, this: Obj<Kit>, height: f32| -> () {
        if !height.is_finite() {
            return Err(NativeError::new("a letterbox's height is finite"));
        }
        this.stage().look_mut().bars = height.clamp(0.0, 0.5);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "sequence" |_cx, this: Obj<Kit>, sequence: Obj<Sequence>| -> () {
        this.stage().play_sequence(&sequence);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "cast" |_cx, this: Obj<Kit>, role: alloc::string::String, id: EntityId| -> () {
        this.stage().cast(&role, id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "seek_sequence" |_cx, this: Obj<Kit>, seconds: f32| -> () {
        if !seconds.is_finite() {
            return Err(NativeError::new("a moment of a sequence is finite"));
        }
        this.stage().seek_sequence(seconds);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "skip_sequence" |_cx, this: Obj<Kit>| -> () {
        this.stage().skip_sequence();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "gpu_cull" |_cx, this: Obj<Kit>, on: bool| -> () {
        this.stage().set_gpu_cull(on);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "occlusion_culling" |_cx, this: Obj<Kit>, on: bool| -> () {
        this.stage().set_occlusion_culling(on);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "detail" |_cx, this: Obj<Kit>, pixels: f32| -> () {
        this.stage().set_detail_pixels(pixels);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "quality" |_cx, this: Obj<Kit>, tier: alloc::string::String| -> () {
        let quality = StageQuality::named(&tier).ok_or_else(|| {
            NativeError::new(format!(
                "a quality is `auto`, `low`, `medium`, `high`, `ultra` or `adaptive`, not `{tier}`"
            ))
        })?;
        this.stage().set_quality(quality);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "sound_occlusion" |_cx, this: Obj<Kit>, occlusion: alloc::string::String| -> () {
        let occlusion = SoundOcclusion::named(&occlusion).ok_or_else(|| {
            NativeError::new(format!(
                "a sound occlusion is `solids`, `off`, `statics` or `all`, not `{occlusion}`"
            ))
        })?;
        this.stage().set_occlusion(occlusion);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "attach" |_cx, this: Obj<Kit>, id: EntityId, to: EntityId, socket: alloc::string::String| -> () {
        if id == to {
            return Err(NativeError::new("an entity is not attached to itself"));
        }
        this.stage().attach(id, to, &socket);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "detach" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().detach(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "sound" |_cx, this: Obj<Kit>, sfx: Sfx| -> () {
        this.stage().sound(sfx, None);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "sound_at" |_cx, this: Obj<Kit>, sfx: Sfx, at: Vec3| -> () {
        this.stage().sound(sfx, Some(at));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "sound_on" |_cx, this: Obj<Kit>, id: EntityId, sfx: Sfx| -> () {
        this.stage().play_on(id, Sound::Sfx(sfx));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "play" |_cx, this: Obj<Kit>, sound: SoundRef| -> () {
        this.stage().play(sound.0, None);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "play_at" |_cx, this: Obj<Kit>, sound: SoundRef, at: Vec3| -> () {
        this.stage().play(sound.0, Some(at));
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "play_on" |_cx, this: Obj<Kit>, id: EntityId, sound: SoundRef| -> () {
        this.stage().play_on(id, Sound::Clip { id: sound.0, looped: false, fade: 0.0 });
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "loop_on" |_cx, this: Obj<Kit>, id: EntityId, sound: SoundRef| -> () {
        this.stage().play_on(id, Sound::Clip { id: sound.0, looped: true, fade: 0.05 });
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "silence" |_cx, this: Obj<Kit>, id: EntityId| -> () {
        this.stage().silence(id);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "music" |_cx, this: Obj<Kit>, sound: SoundRef| -> () {
        this.stage().music(sound.0);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "stop_music" |_cx, this: Obj<Kit>| -> () {
        this.stage().stop_music();
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "volume" |_cx, this: Obj<Kit>, bus: alloc::string::String, gain: f64| -> () {
        let gain = amount("volume", gain)?.min(1.0);
        let bus = this.stage().bus(&bus).ok_or_else(|| too_many_buses(&bus))?;
        this.stage().set_volume(bus, gain);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "route" |_cx, this: Obj<Kit>, sound: SoundRef, bus: alloc::string::String| -> () {
        let at = this.stage().bus(&bus).ok_or_else(|| too_many_buses(&bus))?;
        this.stage().route(sound.0, at);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "reverb" |_cx, this: Obj<Kit>, wet: f64, seconds: f64| -> () {
        this.stage().set_reverb(amount("reverb", wet)?.min(1.0), seconds as f32);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "voices" |_cx, this: Obj<Kit>, count: i64| -> () {
        if !(1..=MAX_VOICES as i64).contains(&count) {
            return Err(NativeError::new(format!(
                "a mixer sounds from 1 to {MAX_VOICES} voices at once, not {count}"
            )));
        }
        this.stage().set_voices(count as u16);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "beep" |_cx, this: Obj<Kit>, wave: Wave, from_hz: f64, to_hz: f64, seconds: f64| -> () {
        this.stage().tone(wave, from_hz as f32, to_hz as f32, seconds as f32);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "rumble" |_cx, this: Obj<Kit>, strong: f64, weak: f64, seconds: f64| -> () {
        let cue = RumbleCue {
            strong: amount("rumble strength", strong)?.min(1.0),
            weak: amount("rumble strength", weak)?.min(1.0),
            seconds: amount("rumble length", seconds)?,
        };
        this.stage().rumble(cue);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "force_push" |_cx, this: Obj<Kit>, level: f64, seconds: f64| -> () {
        let cue = ForceCue::Push {
            level: unit("force", level, -1.0)?,
            seconds: amount("force length", seconds)?,
        };
        this.stage().force(cue);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "force_spring" |_cx, this: Obj<Kit>, centre: f64, stiffness: f64| -> () {
        let cue = ForceCue::Spring {
            centre: unit("spring centre", centre, -1.0)?,
            stiffness: unit("spring stiffness", stiffness, 0.0)?,
        };
        this.stage().force(cue);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "force_damper" |_cx, this: Obj<Kit>, strength: f64| -> () {
        let cue = ForceCue::Damper { strength: unit("damper strength", strength, 0.0)? };
        this.stage().force(cue);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "force_stop" |_cx, this: Obj<Kit>| -> () {
        this.stage().force(ForceCue::Stop);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "haptic" |_cx, this: Obj<Kit>, spot: HapticSpot, intensity: f64, sharpness: f64, seconds: f64| -> () {
        let cue = HapticCue {
            spot,
            intensity: unit("haptic intensity", intensity, 0.0)?,
            sharpness: unit("haptic sharpness", sharpness, 0.0)?,
            seconds: amount("haptic length", seconds)?,
        };
        this.stage().haptic(cue);
        Ok(())
    })
    .presentation(),
    viso_behavior::native!(action "debug_line" |_cx, this: Obj<Kit>, from: Vec3, to: Vec3| -> () {
        this.stage().debug(DebugShape::Line { from, to });
        Ok(())
    })
    .debug_draw(),
    viso_behavior::native!(action "debug_box" |_cx, this: Obj<Kit>, at: Vec3, size: Vec3| -> () {
        let half = |v: f32| v.abs() * 0.5;
        let half_extents = Vec3::new(half(size.x), half(size.y), half(size.z));
        this.stage().debug(DebugShape::Box {
            center: at,
            half_extents,
        });
        Ok(())
    })
    .debug_draw(),
];

static CAMERA_RIG_METHODS: [NativeFunction; 12] = [
    viso_behavior::native!(fn "third_person" |_cx, target: EntityId| -> CameraRig {
        Ok(CameraRig::third_person(target))
    })
    .pure(),
    viso_behavior::native!(fn "follow" |_cx, target: EntityId| -> CameraRig {
        Ok(CameraRig::follow(target))
    })
    .pure(),
    viso_behavior::native!(fn "top_down" |_cx, target: EntityId| -> CameraRig {
        Ok(CameraRig::top_down(target))
    })
    .pure(),
    viso_behavior::native!(fn "fixed" |_cx, eye: Vec3, look: Vec3| -> CameraRig {
        Ok(CameraRig::fixed(eye, look))
    })
    .pure(),
    viso_behavior::native!(fn "distance" |_cx, this: CameraRig, metres: f64| -> CameraRig {
        Ok(CameraRig { distance: amount("camera distance", metres)?, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "height" |_cx, this: CameraRig, metres: f64| -> CameraRig {
        Ok(CameraRig { height: metres as f32, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "pitch" |_cx, this: CameraRig, degrees: f64| -> CameraRig {
        Ok(CameraRig { pitch: (degrees as f32).clamp(-90.0, 90.0), ..this })
    })
    .pure(),
    viso_behavior::native!(fn "yaw" |_cx, this: CameraRig, degrees: f64| -> CameraRig {
        Ok(CameraRig { yaw: degrees as f32, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "fov" |_cx, this: CameraRig, degrees: f64| -> CameraRig {
        Ok(CameraRig { fov: (degrees as f32).clamp(20.0, 120.0), ..this })
    })
    .pure(),
    viso_behavior::native!(fn "lag" |_cx, this: CameraRig, seconds: f64| -> CameraRig {
        Ok(CameraRig { lag: amount("camera lag", seconds)?, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "ortho" |_cx, this: CameraRig, metres: f64| -> CameraRig {
        let height = amount("orthographic view height", metres)?;
        if height == 0.0 {
            return Err(NativeError::new(format!(
                "an orthographic view is more than 0 metres tall, not {metres}"
            )));
        }
        Ok(CameraRig { ortho: height, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "flat" |_cx, this: CameraRig| -> CameraRig {
        Ok(CameraRig { flat: true, ..this })
    })
    .pure(),
];

static TERRAIN_METHODS: [NativeFunction; 9] = [
    viso_behavior::native!(fn "flat" |_cx, size: f64| -> Terrain { Ok(Terrain::flat(size as f32)) })
        .constant(),
    viso_behavior::native!(fn "hills" |_cx, size: f64, height: f64| -> Terrain {
        Ok(Terrain::hills(size as f32, height as f32))
    })
    .constant(),
    viso_behavior::native!(fn "seed" |_cx, this: Terrain, seed: i64| -> Terrain {
        Ok(this.seed(seed as u64))
    })
    .pure(),
    viso_behavior::native!(fn "cell" |_cx, this: Terrain, metres: f64| -> Terrain {
        Ok(this.cell(metres as f32))
    })
    .pure(),
    viso_behavior::native!(fn "step" |_cx, this: Terrain, metres: f64| -> Terrain {
        Ok(this.step(metres as f32))
    })
    .pure(),
    viso_behavior::native!(fn "feature" |_cx, this: Terrain, metres: f64| -> Terrain {
        Ok(this.feature(metres as f32))
    })
    .pure(),
    viso_behavior::native!(fn "sun" |_cx, this: Terrain, toward: Vec3| -> Terrain {
        let lit = this.sun(toward.to_array());
        if lit.fixed_sun().is_none() {
            return Err(NativeError::new(format!(
                "a fixed sun is above the horizon: `toward` needs a positive y, not {:?}",
                toward.to_array()
            )));
        }
        Ok(lit)
    })
    .pure(),
    viso_behavior::native!(fn "height_at" |_cx, this: Terrain, x: f64, z: f64| -> f32 {
        this.height_at(x as f32, z as f32)
    })
    .pure(),    viso_behavior::native!(fn "smooth_at" |_cx, this: Terrain, x: f64, z: f64| -> f32 {
        this.smooth_at(x as f32, z as f32)
    })
    .pure(),
];

/// The Kit handle, its value types and its enums.
pub static KIT: NativeLibrary = NativeLibrary {
    path: "viso::game::kit",
    version: 1,
    functions: &[],
    types: &[
        NativeType::new("Kit", &KIT_METHODS).borrowed(),
        NativeType::value("CameraRig", &CAMERA_RIG_METHODS),
        NativeType::value("Terrain", &TERRAIN_METHODS),
        NativeType::value("Sprite", &sprite::SPRITE_METHODS),
        NativeType::value("Wheels", &wheels::WHEELS_METHODS),
        <Atmosphere as NativeData>::TYPE,
        <Precipitation as NativeData>::TYPE,
        NativeType::new("AnimGraph", &anim::ANIM_GRAPH_METHODS),
        NativeType::new("Sequence", &sequence::SEQUENCE_METHODS),
        NativeType::enumeration("Model", Model::VARIANTS),
        NativeType::enumeration("Prefab", Prefab::VARIANTS),
        NativeType::enumeration("Particle", Particle::VARIANTS),
        NativeType::enumeration("Effect", Effect::VARIANTS),
        NativeType::enumeration("Finish", Finish::VARIANTS),
        NativeType::enumeration("Sfx", Sfx::VARIANTS),
        NativeType::enumeration("Wave", Wave::VARIANTS),
        NativeType::enumeration("HapticSpot", HapticSpot::VARIANTS),
        NativeType::enumeration("CarveOp", CarveOp::VARIANTS),
        NativeType::enumeration("VoxelOp", VoxelOp::VARIANTS),
        NativeType::enumeration("VoxelShape", VoxelShape::VARIANTS),
    ],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// The methods that cue a sound: the Kit's, an animation state's sound at
/// a point of its cycle and a cutscene's at a time.
const SOUND_METHODS: [&str; 11] = [
    "viso::game::kit::AnimGraph::event",
    "viso::game::kit::Sequence::sound",
    "viso::game::kit::Kit::sound",
    "viso::game::kit::Kit::sound_at",
    "viso::game::kit::Kit::sound_on",
    "viso::game::kit::Kit::beep",
    "viso::game::kit::Kit::play",
    "viso::game::kit::Kit::play_at",
    "viso::game::kit::Kit::play_on",
    "viso::game::kit::Kit::loop_on",
    "viso::game::kit::Kit::music",
];

/// Whether `module` calls a Kit method that cues a sound, so a host opens
/// an audio device for the game's cues.
pub fn plays_sound(module: &viso_behavior::Module) -> bool {
    module
        .natives()
        .iter()
        .any(|n| SOUND_METHODS.contains(&&*n.path))
}

/// The Kit methods of the Simulation layer; every other is Presentation.
pub const SIMULATION_METHODS: &[&str] = &[
    "terrain",
    "sprite",
    "sprite_frame",
    "wander",
    "chase",
    "patrol",
    "idle",
    "drive",
    "vehicle",
    "rope",
    "carve",
    "voxels",
    "voxel",
    "ragdoll",
    "unragdoll",
    "facing",
    "go_to",
    "arrived",
    "path",
];

#[cfg(test)]
mod tests {
    use super::*;
    use viso_behavior::Value;
    use viso_behavior::native::{NativeValue, SchemaTy};

    #[test]
    fn every_kit_method_declares_its_layer() {
        for f in &KIT_METHODS {
            let simulation = SIMULATION_METHODS.contains(&f.name);
            assert_eq!(f.presentation, !simulation, "{}", f.name);
            if simulation {
                assert_eq!(f.determinism, Determinism::CrossPlatform, "{}", f.name);
            } else {
                assert_eq!(f.ret, SchemaTy::Unit, "{}", f.name);
            }
            assert!(f.capabilities.is_empty(), "{}", f.name);
        }
        let draws: Vec<_> = KIT_METHODS
            .iter()
            .filter(|f| f.debug_draw)
            .map(|f| f.name)
            .collect();
        assert_eq!(draws, ["debug_line", "debug_box"]);
    }

    #[test]
    fn the_sound_methods_are_methods_source_calls() {
        let natives = crate::natives();
        for path in SOUND_METHODS {
            assert!(natives.function(path).is_some(), "{path}");
            if let Some(name) = path.strip_prefix("viso::game::kit::Kit::") {
                let f = KIT_METHODS.iter().find(|f| f.name == name);
                assert!(f.is_some_and(|f| f.presentation), "{path}");
            }
        }
    }

    #[test]
    fn every_prefab_resolves_a_model() {
        for i in 0..Prefab::VARIANTS.len() {
            let prefab = Prefab::from_index(i as i64).expect("a variant");
            let Value::Agg(desc) = prefab.bundle().into_value() else {
                panic!("a spawn description is an aggregate");
            };
            assert_ne!(desc.fields[9], Value::Int(0), "{prefab:?} draws as `auto`");
        }
    }
}
