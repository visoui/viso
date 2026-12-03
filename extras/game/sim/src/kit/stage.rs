//! The stage: everything the Kit's Presentation commands produce, as the
//! frame reads it. The camera's view, the particles' sprites, the sound cues
//! waiting for the audio thread, the gamepad rumble, force and haptics
//! waiting for the host,
//! the lights, the bars over entities, the animated entities with their
//! graphs, aims and sockets, and the debug shapes.
//!
//! A tick's commands reach the stage when the tick's commands are delivered;
//! a `FrameUpdate`'s as it calls them. The scheduler advances the stage once
//! a frame, after the frame's hooks: the camera eases, the particles move.
//! Debug shapes a tick drew last until the next tick delivers; those a frame
//! drew, until the next frame.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::air::{Atmosphere, Precipitation};
use super::anim::AnimGraph;
use super::camera::{Camera, CameraRig, CameraView};
use super::debris::{BurstSpec, Debris, DebrisChunk, GROUND_REACH};
use super::dynamics::Dynamics;
use super::music::MusicCue;
use super::particles::{ParticleSprite, Particles};
use super::sequence::{Action, Player, Sequence};
use super::softs::{Softs, StageSoft};
use super::spatial::{self, Falloff, Placement};
use super::synth::{Cue, MixCue, Sound, sfx_seconds};
use super::vehicle_sound::{EnginePreset, VehicleInput};
use super::{Bus, MAX_BUSES, Particle, Sfx, Wave};
use crate::world::{EntityId, GameWorld};
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::native::Vec3;
use viso_math::Quat;

/// The most cues waiting; more are dropped until the host drains them.
pub const MAX_CUES: usize = 64;
/// The most sounds following entities at once; more play where they start.
pub const MAX_FOLLOWS: usize = 64;
/// The distance past [`HEARING`] at which a positioned sound sends the
/// most to the reverb, in metres.
const SEND_FAR: f32 = 64.0;
/// Seconds a music track takes to come in and to go.
const MUSIC_FADE: f32 = 1.0;
/// Seconds a sound stopped with its entity takes to go.
const GONE_FADE: f32 = 0.05;
/// The distance within which a positioned sound plays at full gain, in
/// metres; past it the gain falls off with distance (inverse distance
/// until set otherwise).
const HEARING: f32 = 8.0;
/// The reverb send of a positioned sound near the camera, and how much
/// more it sends at the distance it is fully muffled at; an occluded one
/// sends the most.
const SEND: (f32, f32) = (0.15, 0.45);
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

/// A force the local player's wheels and sticks push back with, in place
/// of the one they pushed with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ForceCue {
    /// A steady push, `-1` full left to `1` full right, for `seconds`.
    Push { level: f32, seconds: f32 },
    /// A spring toward `centre` (`-1..=1` of the travel), `stiffness` the
    /// push a full travel away (`0..=1`).
    Spring { centre: f32, stiffness: f32 },
    /// A push against how fast it turns, `strength` at full speed.
    Damper { strength: f32 },
    /// Every force stops.
    Stop,
}

/// A shaped vibration of the local player's gamepads: how strong and how
/// sharp (`0` a dull rumble to `1` a crisp tick), each `0..=1`, for
/// `seconds` (`0` for one tick), at `spot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HapticCue {
    pub spot: super::HapticSpot,
    pub intensity: f32,
    pub sharpness: f32,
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

/// What a view's picture goes through once drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PostLevel {
    /// The target's own: a glow and smoothed edges on a desktop, only the
    /// smoothing where bandwidth is dear (a phone, a browser).
    #[default]
    Auto,
    /// Nothing: the picture as drawn.
    Off,
    /// Edges smoothed in one pass.
    Smooth,
    /// A glow of what is near white, and edges smoothed in one pass.
    Glow,
    /// A glow, and edges smoothed over frames.
    Temporal,
}

impl PostLevel {
    /// The level `name` names: `auto`, `off`, `smooth`, `glow` or
    /// `temporal`.
    pub fn named(name: &str) -> Option<PostLevel> {
        Some(match name {
            "auto" => PostLevel::Auto,
            "off" => PostLevel::Off,
            "smooth" => PostLevel::Smooth,
            "glow" => PostLevel::Glow,
            "temporal" => PostLevel::Temporal,
            _ => return None,
        })
    }
}

/// How finely a view's costly effects are drawn: its shadow maps' size,
/// ambient occlusion's search, its reflections' march, bounced light, its
/// meshes' levels of detail and the share of its pixels it draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StageQuality {
    /// As the view sets each.
    #[default]
    Auto,
    Low,
    Medium,
    High,
    Ultra,
    /// Moved between the tiers, and the share of its pixels within one, to
    /// keep the GPU's time on a frame within the display's period.
    Adaptive,
}

impl StageQuality {
    /// The tier `name` names: `auto`, `low`, `medium`, `high`, `ultra` or
    /// `adaptive`.
    pub fn named(name: &str) -> Option<StageQuality> {
        Some(match name {
            "auto" => StageQuality::Auto,
            "adaptive" => StageQuality::Adaptive,
            "low" => StageQuality::Low,
            "medium" => StageQuality::Medium,
            "high" => StageQuality::High,
            "ultra" => StageQuality::Ultra,
            _ => return None,
        })
    }
}

/// The curve a view's picture past white is tone mapped by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StageCurve {
    /// Hues kept, only the highlights rolled.
    #[default]
    Neutral,
    /// Contrasty, highlights desaturating: the ACES fit.
    Aces,
    /// Highlights desaturating towards white without hue shifts.
    Agx,
    /// The Uncharted 2 filmic curve.
    Filmic,
    /// Each channel over one plus itself.
    Reinhard,
    /// Clipped at white.
    Linear,
}

impl StageCurve {
    /// The curve `name` names: `neutral`, `aces`, `agx`, `filmic`,
    /// `reinhard` or `linear`.
    pub fn named(name: &str) -> Option<StageCurve> {
        Some(match name {
            "neutral" => StageCurve::Neutral,
            "aces" => StageCurve::Aces,
            "agx" => StageCurve::Agx,
            "filmic" => StageCurve::Filmic,
            "reinhard" => StageCurve::Reinhard,
            "linear" => StageCurve::Linear,
            _ => return None,
        })
    }
}

/// How a view's picture is graded and what a lens does to it, over its
/// [`PostLevel`]: each part at its [`StageLook::NONE`] value costs
/// nothing. Colors are linear RGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageLook {
    /// The tone curve, for a picture past white.
    pub curve: StageCurve,
    /// Stops added before the curve; contrast and saturation, `1` none.
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    /// White balance: warmer above `0`, and magenta above `0`, in
    /// `-1..=1`.
    pub temperature: f32,
    pub tint: f32,
    /// How much the corners darken, film grain's strength, and how far
    /// red and blue spread apart towards the edge.
    pub vignette: f32,
    pub grain: f32,
    pub aberration: f32,
    /// The color the picture fades to, and how far, in `0..=1`.
    pub fade: [f32; 3],
    pub fade_amount: f32,
    /// How far the picture is zoomed in about its centre, `1` none.
    pub zoom: f32,
    /// A depth of field: the distance in focus, how far either side stays
    /// sharp, and the most blur as a fraction of the height (`0` none).
    pub focus: [f32; 3],
    /// Outlines: their width in points (`0` none), their color and
    /// opacity, and whether creases are drawn as well as silhouettes.
    pub outline_width: f32,
    pub outline_color: [f32; 4],
    pub creases: bool,
    /// A motion blur: how much of a frame's motion a streak spans, `0`
    /// none.
    pub motion_blur: f32,
    /// The color the glow is added in, white none.
    pub glow_tint: [f32; 3],
    /// The fraction of the height black bars cover at the top and at the
    /// bottom each, in `0..=0.5`: a letterbox.
    pub bars: f32,
    /// A colour table the picture is graded through last (the resource of
    /// an `asset("….cube")`, `0` none), and how much, in `0..=1`.
    pub lut: u64,
    pub lut_amount: f32,
}

impl StageLook {
    pub const NONE: StageLook = StageLook {
        curve: StageCurve::Neutral,
        exposure: 0.0,
        contrast: 1.0,
        saturation: 1.0,
        temperature: 0.0,
        tint: 0.0,
        vignette: 0.0,
        grain: 0.0,
        aberration: 0.0,
        fade: [0.0; 3],
        fade_amount: 0.0,
        zoom: 1.0,
        focus: [10.0, 2.0, 0.0],
        outline_width: 0.0,
        outline_color: [0.0, 0.0, 0.0, 1.0],
        creases: false,
        motion_blur: 0.0,
        glow_tint: [1.0; 3],
        lut: 0,
        lut_amount: 0.0,
        bars: 0.0,
    };

    /// The look `name` names: `none`; `film` (a filmic curve, a little
    /// grain and vignette, a warm glow off the highlights); `noir` (no
    /// color, more contrast, dark corners, grain); `ink` (black outlines
    /// along silhouettes and creases).
    pub fn named(name: &str) -> Option<StageLook> {
        let none = StageLook::NONE;
        Some(match name {
            "none" => none,
            "film" => StageLook {
                curve: StageCurve::Filmic,
                vignette: 0.25,
                grain: 0.03,
                glow_tint: [1.0, 0.32, 0.12],
                ..none
            },
            "noir" => StageLook {
                saturation: 0.0,
                contrast: 1.25,
                vignette: 0.45,
                grain: 0.05,
                ..none
            },
            "ink" => StageLook {
                outline_width: 1.5,
                creases: true,
                ..none
            },
            _ => return None,
        })
    }
}

impl Default for StageLook {
    fn default() -> StageLook {
        StageLook::NONE
    }
}

/// What stands between the camera and a sound to muffle it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SoundOcclusion {
    /// Static boxes and bodies, not characters: a wall or a crate muffles,
    /// a crowd does not.
    #[default]
    Solids,
    /// Nothing: every sound heard through everything.
    Off,
    /// Static boxes and terrain alone.
    Statics,
    /// Everything, characters too.
    All,
}

impl SoundOcclusion {
    /// The occlusion `name` names: `solids`, `off`, `statics` or `all`.
    pub fn named(name: &str) -> Option<SoundOcclusion> {
        Some(match name {
            "solids" => SoundOcclusion::Solids,
            "off" => SoundOcclusion::Off,
            "statics" => SoundOcclusion::Statics,
            "all" => SoundOcclusion::All,
            _ => return None,
        })
    }
}

/// How an aim bends a model toward its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimKind {
    /// The node turns to face it (a head, an eye, a turret).
    Look,
    /// The node's two parents bend so that it reaches it (an arm, a leg).
    Reach,
}

/// An aim of an animated entity: its model's node `node`, bent toward
/// `target` after the graph posed it, `weight` of the way (`0` to `1`). A
/// look turns the `above` nodes above it too, sharing the turn; a reach
/// bends its middle joint toward `pole`, when given.
#[derive(Debug, Clone, PartialEq)]
pub struct StageAim {
    pub node: Arc<str>,
    pub target: Vec3,
    pub kind: AimKind,
    pub pole: Option<Vec3>,
    pub above: u8,
    pub weight: f32,
}

impl StageAim {
    /// An aim of `node` toward `target` of `kind`, all the way, alone,
    /// with no pole.
    pub fn new(node: &str, target: Vec3, kind: AimKind) -> StageAim {
        StageAim {
            node: node.into(),
            target,
            kind,
            pole: None,
            above: 0,
            weight: 1.0,
        }
    }
}

/// An entity its graph animates: the graph, its parameters (the first two
/// the entity's own motion as drawn), and the aims over it.
#[derive(Debug, PartialEq)]
pub struct StageAnimator {
    pub on: EntityId,
    pub graph: AnimGraph,
    pub params: Vec<f32>,
    pub aims: Vec<StageAim>,
    /// Where a frame last drew the entity.
    last: Option<Vec3>,
}

impl Clone for StageAnimator {
    fn clone(&self) -> StageAnimator {
        StageAnimator {
            on: self.on,
            graph: self.graph.clone(),
            params: self.params.clone(),
            aims: self.aims.clone(),
            last: self.last,
        }
    }

    /// Into `self`'s own storage: what a view copying the stage's animators
    /// each frame allocates nothing for.
    fn clone_from(&mut self, from: &StageAnimator) {
        self.on = from.on;
        if !self.graph.same(&from.graph) {
            self.graph = from.graph.clone();
        }
        self.params.clone_from(&from.params);
        self.aims.clone_from(&from.aims);
        self.last = from.last;
    }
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
    /// The half extents of the body carrying it, whose inside casts none
    /// of its shadows; `[0.0; 3]` for a light no body carries.
    pub clearance: [f32; 3],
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

/// The buses named, by index, the engine's three first, and each one's
/// volume, full until set.
#[derive(Debug, Clone, PartialEq)]
struct Buses {
    names: Vec<String>,
    volumes: [f32; MAX_BUSES],
}

impl Default for Buses {
    fn default() -> Buses {
        Buses {
            names: ["master", "sfx", "music"].map(String::from).to_vec(),
            volumes: [1.0; MAX_BUSES],
        }
    }
}

/// A sound following an entity: started where the entity is drawn at the
/// end of the frame it was cued in, then moved with it each frame.
#[derive(Debug, Clone, Copy)]
struct Follow {
    key: u32,
    on: EntityId,
    sound: Sound,
    /// Seconds it has left to sound; infinite while looped.
    left: f32,
    started: bool,
    /// Its distance from the camera the frame before, for its Doppler
    /// shift; `None` before its first.
    last: Option<f32>,
}

/// Where a positioned sound is heard: its place around the camera, its
/// pitch and its reverb send.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Heard {
    place: Placement,
    pitch: f32,
    send: f32,
}

/// What the Kit's Presentation commands produce.
#[derive(Debug, Clone, Default)]
pub struct Stage {
    rebinds: Vec<RebindCue>,
    camera: Camera,
    particles: Particles,
    cues: Vec<Cue>,
    mixes: Vec<MixCue>,
    follows: Vec<Follow>,
    /// The positioned sounds cued since the last frame, placed when it
    /// ends: where the camera then is, and what stands between.
    points: Vec<(Cue, Vec3)>,
    next_key: u32,
    /// The key of the music playing, 0 for none.
    music: u32,
    buses: Buses,
    volumes_changed: bool,
    /// The bus each bank clip routed elsewhere plays on, by resource id,
    /// sorted; any other plays on `sfx`.
    routes: Vec<(u64, Bus)>,
    /// The seconds each bank clip lasts, by resource id, sorted.
    clip_seconds: Vec<(u64, f32)>,
    rumble: Option<RumbleCue>,
    force: Option<ForceCue>,
    /// The haptics asked for since the host took them, one a spot.
    haptics: Vec<HapticCue>,
    lights: Vec<HeldLight>,
    /// The light of a flat view where no stage light reaches, linear RGB;
    /// `None` for full light.
    ambient: Option<[f32; 3]>,
    bars: Vec<HeldBar>,
    labels: Vec<HeldLabel>,
    animators: Vec<StageAnimator>,
    sockets: Vec<StageSocket>,
    tick_shapes: Vec<DebugShape>,
    frame_shapes: Vec<DebugShape>,
    in_frame: bool,
    /// How the air looks, `None` for the viewport's own.
    atmosphere: Option<Atmosphere>,
    /// What the picture goes through.
    post: PostLevel,
    /// How the picture is graded and what a lens does to it.
    look: StageLook,
    /// Whether a big crowd of one mesh is culled on the GPU.
    gpu_cull: bool,
    /// Whether what the largest opaque bodies hide is left undrawn.
    occlusion_culling: bool,
    /// How many pixels a mesh's simpler level may be off by, `0.0` for
    /// none: each mesh drawn whole.
    detail_pixels: f32,
    /// How finely the costly effects are drawn.
    quality: StageQuality,
    /// What muffles a sound.
    occlusion: SoundOcclusion,
    /// How a positioned sound falls off with distance; `None` for inverse
    /// distance past [`HEARING`].
    falloff: Option<Falloff>,
    /// What falls round the camera.
    precipitation: Precipitation,
    /// The wind that blows it, in m/s.
    wind: [f32; 3],
    /// The world's origin its places are measured from.
    origin: Vec3,
    /// The sequence playing, and the entities cast in roles by name.
    sequence: Option<Box<Player>>,
    cast: Vec<(Box<str>, EntityId)>,
    /// The bursts of debris.
    debris: Debris,
    /// The soft props on entities.
    softs: Softs,
    /// Scratch: the distance fields the soft props are pushed out of.
    fields: Vec<super::softs::PlacedField>,
    /// What the world looks like past its bodies.
    scenery: super::Scenery,
}

impl Stage {
    /// The camera's view.
    pub fn view(&self) -> CameraView {
        match self.sequence.as_ref().and_then(|p| p.view) {
            Some(view) => view,
            None => self.camera.view(),
        }
    }

    /// What the picture goes through, held until set again.
    pub fn post(&self) -> PostLevel {
        self.post
    }

    pub fn set_post(&mut self, post: PostLevel) {
        self.post = post;
    }

    /// How the picture is graded and what a lens does to it, held until
    /// set again.
    pub fn look(&self) -> &StageLook {
        &self.look
    }

    pub fn look_mut(&mut self) -> &mut StageLook {
        &mut self.look
    }

    /// Whether a big crowd of one mesh is culled on the GPU, a row at a
    /// time, rather than by pages on the CPU; held until set again. Off by
    /// default: it pays where a crowd is scattered wide and its mesh is
    /// heavy, and a device that cannot culls on the CPU anyway.
    pub fn gpu_cull(&self) -> bool {
        self.gpu_cull
    }

    pub fn set_gpu_cull(&mut self, on: bool) {
        self.gpu_cull = on;
    }

    /// Whether what the largest opaque bodies on screen hide is left
    /// undrawn, held until set again. Off by default; the picture is the
    /// same either way, a frame among walls drawn in less time.
    pub fn occlusion_culling(&self) -> bool {
        self.occlusion_culling
    }

    pub fn set_occlusion_culling(&mut self, on: bool) {
        self.occlusion_culling = on;
    }

    /// How many pixels a mesh with simpler levels may be off by where it
    /// draws one, held until set again; `0.0` (the default) draws each
    /// whole, or as its quality tier says.
    pub fn detail_pixels(&self) -> f32 {
        self.detail_pixels
    }

    pub fn set_detail_pixels(&mut self, pixels: f32) {
        self.detail_pixels = if pixels.is_finite() {
            pixels.max(0.0)
        } else {
            0.0
        };
    }

    /// How finely the costly effects are drawn, held until set again.
    pub fn quality(&self) -> StageQuality {
        self.quality
    }

    pub fn set_quality(&mut self, quality: StageQuality) {
        self.quality = quality;
    }

    /// What muffles a sound, held until set again.
    pub fn occlusion(&self) -> SoundOcclusion {
        self.occlusion
    }

    pub fn set_occlusion(&mut self, occlusion: SoundOcclusion) {
        self.occlusion = occlusion;
    }

    /// How the air looks; `None` for the viewport's own.
    pub fn atmosphere(&self) -> Option<Atmosphere> {
        self.atmosphere
    }

    /// Sets how the air looks, held until set again; `None` gives the
    /// viewport its own. A part not finite or negative leaves it as it was.
    pub fn set_atmosphere(&mut self, air: Option<Atmosphere>) {
        match air.map(Atmosphere::checked) {
            None => self.atmosphere = None,
            Some(Ok(air)) => self.atmosphere = Some(air),
            Some(Err(_)) => {}
        }
    }

    /// What falls round the camera.
    pub fn precipitation(&self) -> Precipitation {
        self.precipitation
    }

    /// Sets what falls round the camera, held until set again; an amount
    /// out of `[0, 1]` or a reach out of range leaves it as it was.
    pub fn set_precipitation(&mut self, p: Precipitation) {
        if let Ok(p) = p.checked() {
            self.precipitation = p;
        }
    }

    /// The wind, in m/s.
    pub fn wind(&self) -> [f32; 3] {
        self.wind
    }

    /// What the world looks like past its bodies: water, grass, mist, the
    /// sky, the light's reach, the GPU effects and the surfaces' finish.
    pub fn scenery(&self) -> &super::Scenery {
        &self.scenery
    }

    /// [`scenery`](Self::scenery), to change.
    pub fn scenery_mut(&mut self) -> &mut super::Scenery {
        &mut self.scenery
    }

    /// Sets the wind, held until set again; one not finite or stronger than
    /// [`MAX_WIND`](super::MAX_WIND) leaves it as it was.
    pub fn set_wind(&mut self, wind: [f32; 3]) {
        if let Ok(w) = super::air::checked_wind(Vec3::from_array(wind)) {
            self.wind = w;
        }
    }

    /// The particles as the frame draws them.
    pub fn sprites(&self) -> impl Iterator<Item = ParticleSprite> + '_ {
        self.particles.sprites()
    }

    /// The particles alive.
    pub fn particles(&self) -> usize {
        self.particles.len()
    }

    /// Hangs a jelly ball of `radius` on `owner`, now at `at` turned `rot`,
    /// in place of a soft prop it had.
    pub fn jelly(
        &mut self,
        owner: EntityId,
        at: [f32; 3],
        rot: Quat,
        radius: f32,
        color: [f32; 3],
    ) {
        self.softs.jelly(owner, at, rot, radius, color);
    }

    /// Hangs a cloth `size` metres across and down from `owner`, now at
    /// `at` turned `rot`, in place of a soft prop it had.
    pub fn cloth(
        &mut self,
        owner: EntityId,
        at: [f32; 3],
        rot: Quat,
        size: [f32; 2],
        color: [f32; 3],
    ) {
        self.softs.cloth(owner, at, rot, size, color);
    }

    /// Takes `owner`'s soft prop away.
    pub fn drop_soft(&mut self, owner: EntityId) {
        self.softs.drop(owner);
    }

    /// The soft props as the frame draws them.
    pub fn softs(&self) -> impl Iterator<Item = &StageSoft> + '_ {
        self.softs.iter()
    }

    /// The chunks of debris as the frame draws them.
    pub fn debris(&self) -> impl Iterator<Item = DebrisChunk> + '_ {
        self.debris.chunks()
    }

    /// The chunks of debris there are.
    pub fn debris_count(&self) -> usize {
        self.debris.len()
    }

    /// Flings a burst of debris as `spec` says, starting `age` seconds old.
    pub fn burst_debris(&mut self, spec: BurstSpec, age: f32) {
        let seed = u64::from(self.key()) | u64::from(spec.at[0].to_bits()) << 32;
        self.debris.ask(spec, seed, age);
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

    /// Takes the force last asked for, for the host to push with.
    pub fn take_force(&mut self) -> Option<ForceCue> {
        self.force.take()
    }

    /// Takes the haptics asked for, the last at each spot, for the host to
    /// play.
    pub fn take_haptics(&mut self) -> alloc::vec::Drain<'_, HapticCue> {
        self.haptics.drain(..)
    }

    /// The lights to draw this frame.
    pub fn lights(&self) -> impl Iterator<Item = &StageLight> {
        self.lights.iter().filter(|l| l.placed).map(|l| &l.light)
    }

    /// The lights to draw this frame, each with whether it casts shadows:
    /// a spot always, a point light on an entity the scenery has cast.
    pub fn lights_casting(&self) -> impl Iterator<Item = (StageLight, bool)> + '_ {
        self.lights.iter().filter(|l| l.placed).map(|l| {
            let cast = l.light.cone.is_some() || l.on.is_some_and(|e| self.scenery.casts(e));
            (l.light, cast)
        })
    }

    /// The bars to draw this frame.
    pub fn bars(&self) -> impl Iterator<Item = &StageBar> {
        self.bars.iter().filter(|b| b.placed).map(|b| &b.bar)
    }

    /// The caption a sequence shows now.
    pub fn caption(&self) -> Option<&str> {
        self.sequence.as_ref()?.caption()
    }

    /// Plays `sequence` from its start, in place of any playing.
    pub fn play_sequence(&mut self, sequence: &Sequence) {
        let l = &self.look;
        let fade = [l.fade[0], l.fade[1], l.fade[2], l.fade_amount];
        let mut player = Player::new(sequence, fade, l.bars);
        player.cast(&self.cast);
        self.sequence = Some(Box::new(player));
    }

    /// Casts `on` in the role `role` of the sequences played, from now on.
    pub fn cast(&mut self, role: &str, on: EntityId) {
        match self.cast.iter_mut().find(|(r, _)| **r == *role) {
            Some(c) => c.1 = on,
            None => self.cast.push((role.into(), on)),
        }
        if let Some(p) = &mut self.sequence {
            p.cast(&self.cast);
        }
    }

    /// Where the sequence playing is, in seconds; `None` for none.
    pub fn sequence_time(&self) -> Option<f32> {
        self.sequence.as_ref().map(|p| p.time())
    }

    /// Moves the sequence playing to `seconds` in, passing by what lies
    /// between.
    pub fn seek_sequence(&mut self, seconds: f32) {
        let Some(mut p) = self.sequence.take() else {
            return;
        };
        p.seek(seconds, &mut |a| self.act(a));
        self.sequence = Some(p);
    }

    /// Ends the sequence playing as it would end, passing by what is left.
    pub fn skip_sequence(&mut self) {
        let Some(mut p) = self.sequence.take() else {
            return;
        };
        p.seek(f32::INFINITY, &mut |a| self.act(a));
        self.take_look(&p);
    }

    /// What a sequence's step asks of the stage.
    fn act(&mut self, action: Action<'_>) {
        match action {
            Action::Sound(sfx) => self.sound(sfx, None),
            Action::Shake(strength, seconds) => self.shake(strength, seconds),
            // An entity not animated, or a graph without the parameter: a
            // cutscene plays on.
            Action::Param(on, name, value) => {
                let _ = self.anim_param(on, name, value);
            }
            Action::Debris(spec, seed, age) => self.debris.ask(spec, seed, age),
        }
    }

    /// The fade and bars `player` has them at.
    fn take_look(&mut self, player: &Player) {
        let (fade, bars) = player.look();
        let script = player.script();
        if !script.fades.is_empty() {
            self.look.fade = [fade[0], fade[1], fade[2]];
            self.look.fade_amount = fade[3];
        }
        if !script.bars.is_empty() {
            self.look.bars = bars;
        }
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
        set: impl FnOnce(&mut StageAim),
    ) -> Result<(), &'static str> {
        let a = self
            .animators
            .iter_mut()
            .find(|a| a.on == on)
            .ok_or("the entity is not animated: `animate` it first")?;
        if let Some(held) = a.aims.iter_mut().find(|h| &*h.node == node) {
            held.target = target;
            held.kind = kind;
            set(held);
        } else if a.aims.len() < MAX_AIMS {
            let mut aim = StageAim::new(node, target, kind);
            set(&mut aim);
            a.aims.push(aim);
        } else {
            return Err("an entity holds at most 8 aims");
        }
        Ok(())
    }

    /// How far an entity's aim of `node` bends it, `0` to `1`.
    pub(super) fn aim_weight(
        &mut self,
        on: EntityId,
        node: &str,
        weight: f32,
    ) -> Result<(), &'static str> {
        let a = self
            .animators
            .iter_mut()
            .find(|a| a.on == on)
            .ok_or("the entity is not animated: `animate` it first")?;
        let aim = a
            .aims
            .iter_mut()
            .find(|h| &*h.node == node)
            .ok_or("the entity has no aim of that node: `look_at` or `reach` it first")?;
        aim.weight = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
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

    /// The light of a flat view where none of its lights reaches, linear
    /// RGB: `None` for full light, so a flat view draws no light map.
    pub fn ambient(&self) -> Option<[f32; 3]> {
        self.ambient
    }

    /// Lights a flat view to `color` where no light reaches; white or
    /// brighter is full light.
    pub(super) fn set_ambient(&mut self, color: [f32; 3]) {
        let color = color.map(|c| if c.is_finite() { c.max(0.0) } else { 1.0 });
        self.ambient = color.iter().any(|&c| c < 1.0).then_some(color);
    }

    /// Cues `sfx`, placed at `at` when given: panned and quieted by where
    /// it is from the camera.
    /// Cues `sfx`, placed against the camera's view when `at` is given:
    /// what `kit.sound` and `kit.sound_at` do, and what the presentation
    /// does for a sound an animation cues.
    pub fn sound(&mut self, sfx: Sfx, at: Option<Vec3>) {
        self.place_cue(Sound::Sfx(sfx), Bus::SFX, at);
    }

    pub(super) fn tone(&mut self, wave: Wave, from: f32, to: f32, seconds: f32) {
        self.cue(Cue::new(
            Sound::Tone {
                wave,
                from,
                to,
                seconds,
            },
            Bus::SFX,
        ));
    }

    /// Cues the bank clip of resource `clip` on the bus it is routed to,
    /// placed at `at` when given.
    pub fn play(&mut self, clip: u64, at: Option<Vec3>) {
        let sound = Sound::Clip {
            id: clip,
            looped: false,
            fade: 0.0,
        };
        self.place_cue(sound, self.bus_of(sound), at);
    }

    /// Plays `sound` where entity `on` is drawn, following it until it ends
    /// — a looped one until [`silence`](Self::silence) or the entity goes.
    pub fn play_on(&mut self, on: EntityId, sound: Sound) {
        let seconds = match sound {
            Sound::Sfx(sfx) => sfx_seconds(sfx),
            Sound::Tone { seconds, .. } => seconds,
            Sound::Clip { looped: true, .. } => f32::INFINITY,
            Sound::Clip { id, .. } => self.clip_seconds(id),
            Sound::Vehicle { .. } => f32::INFINITY,
        };
        if self.follows.len() >= MAX_FOLLOWS {
            return;
        }
        let key = self.key();
        self.follows.push(Follow {
            key,
            on,
            sound,
            left: seconds,
            started: false,
            last: None,
        });
    }

    /// Stops the sounds following entity `on`.
    pub fn silence(&mut self, on: EntityId) {
        let mut stops = Vec::new();
        self.follows.retain(|f| {
            if f.on != on {
                return true;
            }
            if f.started {
                stops.push(f.key);
            }
            false
        });
        for key in stops {
            self.mix(MixCue::Stop {
                key,
                seconds: GONE_FADE,
            });
        }
    }

    /// Plays the bank clip of resource `clip` looped on the music bus,
    /// fading the music playing out as it fades in.
    pub fn music(&mut self, clip: u64) {
        self.stop_music();
        let key = self.key();
        self.music = key;
        self.cue(Cue {
            key,
            ..Cue::new(
                Sound::Clip {
                    id: clip,
                    looped: true,
                    fade: MUSIC_FADE,
                },
                Bus::MUSIC,
            )
        });
    }

    /// Fades the music playing out.
    pub fn stop_music(&mut self) {
        if self.music != 0 {
            let key = core::mem::take(&mut self.music);
            self.mix(MixCue::Stop {
                key,
                seconds: MUSIC_FADE,
            });
        }
    }

    /// The bus named `name`, named now if it is new; `None` past
    /// [`MAX_BUSES`].
    pub fn bus(&mut self, name: &str) -> Option<Bus> {
        let names = &mut self.buses.names;
        if let Some(at) = names.iter().position(|n| n == name) {
            return Some(Bus(at as u8));
        }
        if names.len() >= MAX_BUSES {
            return None;
        }
        names.push(name.to_owned());
        Some(Bus((names.len() - 1) as u8))
    }

    /// The names of the buses, by index: the engine's three first, then the
    /// game's in the order it named them.
    pub fn bus_names(&self) -> &[String] {
        &self.buses.names
    }

    /// Plays every bank clip of resource `clip` on `bus` from now on.
    pub fn route(&mut self, clip: u64, bus: Bus) {
        match self.routes.binary_search_by_key(&clip, |&(id, _)| id) {
            Ok(at) => self.routes[at].1 = bus,
            Err(at) => self.routes.insert(at, (clip, bus)),
        }
    }

    /// The bus `sound` plays on: a clip's route, `sfx` otherwise.
    fn bus_of(&self, sound: Sound) -> Bus {
        match sound {
            Sound::Clip { id, .. } => self
                .routes
                .binary_search_by_key(&id, |&(k, _)| k)
                .map_or(Bus::SFX, |at| self.routes[at].1),
            _ => Bus::SFX,
        }
    }

    /// Plays `bus` at `gain` of its sounds' own level, kept where the game
    /// persists.
    pub fn set_volume(&mut self, bus: Bus, gain: f32) {
        let gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let Some(volume) = self.buses.volumes.get_mut(usize::from(bus.0)) else {
            return;
        };
        if *volume == gain {
            return;
        }
        *volume = gain;
        self.volumes_changed = true;
        self.mix(MixCue::Volume { bus, gain });
    }

    /// The volume of the bus named `name`: full for one not named.
    pub fn volume(&self, name: &str) -> f32 {
        let names = &self.buses.names;
        names
            .iter()
            .position(|n| n == name)
            .map_or(1.0, |at| self.buses.volumes[at])
    }

    /// The volumes as text, a line each bus set below full: `music 0.5`.
    pub fn volumes_text(&self) -> String {
        let mut out = String::new();
        for (name, gain) in self.buses.names.iter().zip(&self.buses.volumes) {
            if *gain != 1.0 {
                out.push_str(&format!("{name} {gain}\n"));
            }
        }
        out
    }

    /// Sets the volumes `text` keeps (as [`volumes_text`](Self::volumes_text)
    /// writes them), naming the buses it names: the audio thread is told,
    /// and nothing is to be stored.
    pub fn load_volumes(&mut self, text: &str) {
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let (Some(name), Some(gain)) = (words.next(), words.next()) else {
                continue;
            };
            if let (Ok(gain), Some(bus)) = (gain.parse::<f32>(), self.bus(name))
                && gain.is_finite()
            {
                self.set_volume(bus, gain);
            }
        }
        self.volumes_changed = false;
    }

    /// The volumes as text, once after each change a hook made.
    pub fn take_volume_change(&mut self) -> Option<String> {
        core::mem::take(&mut self.volumes_changed).then(|| self.volumes_text())
    }

    /// Tells the stage how long each bank clip lasts, by resource id, so a
    /// clip following an entity follows it to its end.
    pub fn set_clip_seconds(&mut self, mut seconds: Vec<(u64, f32)>) {
        seconds.sort_unstable_by_key(|&(id, _)| id);
        self.clip_seconds = seconds;
    }

    fn clip_seconds(&self, id: u64) -> f32 {
        self.clip_seconds
            .binary_search_by_key(&id, |&(k, _)| k)
            .map_or(0.0, |at| self.clip_seconds[at].1)
    }

    /// The changes to what sounds since the last drain, applied after the
    /// cues of the same drain.
    pub fn mixes(&self) -> &[MixCue] {
        &self.mixes
    }

    /// Takes the changes, in issue order.
    pub fn drain_mixes(&mut self) -> alloc::vec::Drain<'_, MixCue> {
        self.mixes.drain(..)
    }

    /// The sounds following entities.
    pub fn following(&self) -> usize {
        self.follows.len()
    }

    /// Cues `sound` on `bus`, placed at `at` when given.
    fn place_cue(&mut self, sound: Sound, bus: Bus, at: Option<Vec3>) {
        let cue = Cue::new(sound, bus);
        match at {
            Some(at) if self.points.len() < MAX_CUES => self.points.push((cue, at)),
            Some(_) => {}
            None => self.cue(cue),
        }
    }

    /// The room the sounds ring in: its reverb's return at `wet` (0 for
    /// none), dying away over `seconds`.
    pub(super) fn set_reverb(&mut self, wet: f32, seconds: f32) {
        self.mix(MixCue::Reverb { wet, seconds });
    }

    /// At most `count` voices sound at once from now on.
    pub(super) fn set_voices(&mut self, count: u16) {
        self.mix(MixCue::Voices { count });
    }

    /// A fresh voice key, never 0.
    fn key(&mut self) -> u32 {
        self.next_key = self.next_key.wrapping_add(1).max(1);
        self.next_key
    }

    /// Queues `mix`, replacing a waiting change of the same voice or bus: a
    /// voice followed every frame queues one glide however long the host
    /// waits to drain. A glide past [`MAX_CUES`] is dropped (the next frame
    /// sends another); a stop, a volume or the reverb never is, so a looped
    /// sound always stops.
    /// Plays a note on the mixer's instruments, or changes them: a channel's
    /// program, level, bend or pedal, or the effects.
    pub fn note(&mut self, cue: super::instrument::NoteCue) {
        self.mix(MixCue::Note(cue));
    }

    fn mix(&mut self, mix: MixCue) {
        let same = |m: &MixCue| match (m, &mix) {
            (MixCue::Place { key: a, .. }, MixCue::Place { key: b, .. })
            | (MixCue::Move { key: a, .. }, MixCue::Move { key: b, .. })
            | (MixCue::Vehicle { key: a, .. }, MixCue::Vehicle { key: b, .. })
            | (MixCue::Stop { key: a, .. }, MixCue::Stop { key: b, .. }) => a == b,
            (MixCue::Volume { bus: a, .. }, MixCue::Volume { bus: b, .. })
            | (MixCue::Pool { bus: a, .. }, MixCue::Pool { bus: b, .. }) => a == b,
            (MixCue::Reverb { .. }, MixCue::Reverb { .. })
            | (MixCue::Voices { .. }, MixCue::Voices { .. })
            | (MixCue::Dynamics(_), MixCue::Dynamics(_))
            | (MixCue::Budget { .. }, MixCue::Budget { .. }) => true,
            _ => false,
        };
        let glide = matches!(
            mix,
            MixCue::Place { .. } | MixCue::Move { .. } | MixCue::Vehicle { .. }
        );
        if let Some(waiting) = self.mixes.iter_mut().find(|m| same(m)) {
            *waiting = mix;
        } else if self.mixes.len() < MAX_CUES || !glide {
            self.mixes.push(mix);
        }
    }

    /// Asks for a rumble, replacing one not yet taken.
    pub(super) fn rumble(&mut self, cue: RumbleCue) {
        self.rumble = Some(cue);
    }

    /// Asks for a force, replacing one not yet taken.
    pub(super) fn force(&mut self, cue: ForceCue) {
        self.force = Some(cue);
    }

    /// Asks for a haptic, replacing one not yet taken at its spot.
    pub(super) fn haptic(&mut self, cue: HapticCue) {
        match self.haptics.iter_mut().find(|h| h.spot == cue.spot) {
            Some(held) => *held = cue,
            None => self.haptics.push(cue),
        }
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

    /// Before a frame's hooks run, the world's origin at `origin`: what the
    /// stage holds moves with a rebase.
    pub(crate) fn begin_frame(&mut self, origin: Vec3) {
        self.frame_shapes.clear();
        self.in_frame = true;
        if origin != self.origin {
            self.shift(self.origin - origin);
            self.origin = origin;
        }
    }

    /// Moves every place it holds by `by`: the camera, the particles, the
    /// sounds yet to be placed, the fixed lights and where the animated
    /// entities were drawn and aim.
    fn shift(&mut self, by: Vec3) {
        self.camera.shift(by);
        if let Some(p) = &mut self.sequence {
            p.shift(by.to_array());
        }
        self.debris.shift(by.to_array());
        self.softs.shift(by.to_array());
        self.particles.shift(by.to_array());
        for (_, at) in &mut self.points {
            *at += by;
        }
        for l in &mut self.lights {
            l.light.at += by;
        }
        for b in &mut self.bars {
            b.bar.at += by;
        }
        for l in &mut self.labels {
            l.label.at += by;
        }
        for a in &mut self.animators {
            if let Some(last) = &mut a.last {
                *last += by;
            }
            for aim in &mut a.aims {
                aim.target += by;
            }
        }
    }

    /// After a frame's hooks ran: the camera eases and the particles move
    /// `dt` seconds, the world drawn `alpha` of the way into the next tick.
    pub(crate) fn end_frame(&mut self, dt: f32, world: &GameWorld, alpha: f32) {
        self.in_frame = false;
        self.camera.advance(dt, world, alpha);
        if let Some(mut p) = self.sequence.take() {
            let game = self.camera.view();
            let place = |e| world.interpolated(e, alpha).map(Vec3::to_array);
            let playing = p.step(dt, game, place, &mut |a| self.act(a));
            self.take_look(&p);
            if playing {
                self.sequence = Some(p);
            }
        }
        self.particles.advance(dt, world, alpha);
        self.scenery.end_frame(dt, world, alpha);
        // A burst lands on what stands under its point as it starts.
        self.debris.start(dt, |at| {
            world.ground_under(at, GROUND_REACH, |e| world.is_character(e))
        });
        self.debris.advance(dt);
        let wind = self.wind;
        let mut fields = core::mem::take(&mut self.fields);
        if self.softs.iter().next().is_some() {
            super::softs::fields_of(world, alpha, &mut fields);
        }
        self.softs.step(
            dt,
            wind,
            |e| super::softs::place_of(world, e, alpha),
            |owner, at| {
                // Not a field's surface: the soft props meet the field.
                world.ground_under(at, GROUND_REACH, |e| {
                    e == owner || world.is_character(e) || fields.iter().any(|f| f.owner == e)
                })
            },
            &fields,
        );
        fields.clear();
        self.fields = fields;
        let eye = self.view().eye;
        self.particles
            .precipitate(dt, eye, self.precipitation, self.wind);
        // An entity's light goes where the entity is drawn, and out with it;
        // the entity's own body casts none of its shadows. A body turns
        // about y, so its box is the widest it turns to.
        self.lights.retain_mut(|l| {
            let Some(e) = l.on else { return true };
            match world.interpolated(e, alpha) {
                Some(at) => {
                    l.light.at = at;
                    l.light.clearance = world.half_extents(e).map_or([0.0; 3], |h| {
                        let across = h.x.max(h.z);
                        [across, h.y, across]
                    });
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
        // A sound cued at a place starts there, heard from where the camera
        // is now.
        let points = core::mem::take(&mut self.points);
        for (cue, at) in &points {
            let h = self.heard(*at, world, None, None, dt);
            self.cue(Cue {
                place: Some(h.place),
                pitch: h.pitch,
                send: h.send,
                ..*cue
            });
        }
        self.points = points;
        self.points.clear();
        // A sound on an entity starts where the entity is drawn and moves
        // with it, shifting in pitch as it nears or leaves the camera; it
        // stops when the entity goes.
        let mut follows = core::mem::take(&mut self.follows);
        follows.retain_mut(|f| {
            let Some(at) = world.interpolated(f.on, alpha) else {
                if f.started {
                    self.mix(MixCue::Stop {
                        key: f.key,
                        seconds: GONE_FADE,
                    });
                }
                return false;
            };
            let h = self.heard(at, world, Some(f.on), f.last, dt);
            f.last = Some(self.distance(at));
            if f.started {
                self.mix(MixCue::Move {
                    key: f.key,
                    place: h.place,
                    gain: 1.0,
                    pitch: h.pitch,
                    send: h.send,
                });
                f.left -= dt;
            } else {
                // A start the full queue drops is tried again next frame.
                f.started = self.cues.len() < MAX_CUES;
                self.cue(Cue {
                    place: Some(h.place),
                    pitch: h.pitch,
                    send: h.send,
                    key: f.key,
                    ..Cue::new(f.sound, self.bus_of(f.sound))
                });
            }
            f.left > 0.0
        });
        self.follows = follows;
    }

    /// Starts over, as a rebuilt world does: no rig, particle, cue, rumble,
    /// light, bar, label, animator, socket or shape.
    pub(crate) fn reset(&mut self) {
        self.camera.reset();
        self.particles.clear();
        self.cues.clear();
        // The sounds on entities go with them; the music plays on.
        let started: Vec<u32> = self
            .follows
            .iter()
            .filter(|f| f.started)
            .map(|f| f.key)
            .collect();
        self.follows.clear();
        self.points.clear();
        self.mixes.retain(|m| {
            matches!(
                m,
                MixCue::Volume { .. }
                    | MixCue::Reverb { .. }
                    | MixCue::Voices { .. }
                    | MixCue::Pool { .. }
                    | MixCue::Dynamics(_)
                    | MixCue::Budget { .. }
                    | MixCue::Music(_)
            )
        });
        for key in started {
            self.mix(MixCue::Stop {
                key,
                seconds: GONE_FADE,
            });
        }
        self.rumble = None;
        self.lights.clear();
        self.bars.clear();
        self.labels.clear();
        self.animators.clear();
        self.sockets.clear();
        self.tick_shapes.clear();
        self.frame_shapes.clear();
        self.sequence = None;
        self.cast.clear();
        self.debris.clear();
        self.softs.clear();
    }

    fn cue(&mut self, cue: Cue) {
        if self.cues.len() < MAX_CUES {
            self.cues.push(cue);
        }
    }

    /// The distance of `at` from the camera.
    fn distance(&self, at: Vec3) -> f32 {
        let eye = self.view().eye;
        let d = [at.x - eye.x, at.y - eye.y, at.z - eye.z];
        d.iter().map(|c| c * c).sum::<f32>().sqrt()
    }

    /// How a sound at `at`, on entity `on` if it is, is heard from the
    /// camera: placed by [`placement`](Self::placement), occluded when a
    /// solid stands between ([`occluded`](Self::occluded)), and shifted in
    /// pitch by how fast its distance changed from `last` over `dt`
    /// seconds.
    fn heard(
        &self,
        at: Vec3,
        world: &GameWorld,
        on: Option<EntityId>,
        last: Option<f32>,
        dt: f32,
    ) -> Heard {
        let mut place = self.placement(at);
        let distance = place.distance;
        let far = ((distance - HEARING) / SEND_FAR).clamp(0.0, 1.0);
        let mut h = Heard {
            place,
            pitch: 1.0,
            send: SEND.0 + SEND.1 * far,
        };
        if self.occluded(at, distance, world, on) {
            place.occlusion = 1.0;
            h.place = place;
            h.send = SEND.0 + SEND.1;
        }
        if let Some(last) = last.filter(|_| dt > 0.0) {
            // Moving away (the distance growing) lowers it.
            let away = (distance - last) / dt;
            if away.is_finite() {
                h.pitch = spatial::doppler(-away, 0.0);
            }
        }
        h
    }

    /// Whether what [`occlusion`](Self::occlusion) counts stands between
    /// the camera and `at`, `distance` from it, other than `on` (the one
    /// sounding).
    fn occluded(&self, at: Vec3, distance: f32, world: &GameWorld, on: Option<EntityId>) -> bool {
        if !(distance > 0.5 && distance.is_finite()) || self.occlusion == SoundOcclusion::Off {
            return false;
        }
        let eye = self.view().eye;
        let dir = [
            (at.x - eye.x) / distance,
            (at.y - eye.y) / distance,
            (at.z - eye.z) / distance,
        ];
        let ray = crate::physics::QueryShape::Ray {
            from: eye.to_array(),
            dir,
            max: distance - 0.25,
        };
        world.physics_query(ray).is_ok_and(|hits| {
            hits.iter().any(|h| {
                h.distance < distance - 0.25
                    && h.entity.is_none_or(|e| {
                        Some(e) != on
                            && match self.occlusion {
                                SoundOcclusion::Solids => !world.is_character(e),
                                SoundOcclusion::All => true,
                                SoundOcclusion::Statics | SoundOcclusion::Off => false,
                            }
                    })
            })
        })
    }

    /// Where a sound at `at` is around the camera: its direction in the
    /// camera's frame (right, up, ahead) and its distance, clear.
    fn placement(&self, at: Vec3) -> Placement {
        let view = self.view();
        let sub = |a: Vec3, b: Vec3| [a.x - b.x, a.y - b.y, a.z - b.z];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let unit = |a: [f32; 3]| {
            let length = dot(a, a).sqrt();
            if length > 0.0 && length.is_finite() {
                a.map(|c| c / length)
            } else {
                [0.0; 3]
            }
        };
        let to = sub(at, view.eye);
        let distance = dot(to, to).sqrt();
        let falloff = self.falloff();
        if !distance.is_finite() || distance <= f32::EPSILON {
            return Placement {
                falloff,
                ..Placement::ahead(0.0)
            };
        }
        let ahead = unit(sub(view.target, view.eye));
        let right = unit(cross(ahead, view.up.to_array()));
        let up = cross(right, ahead);
        Placement {
            dir: [dot(to, right), dot(to, up), dot(to, ahead)].map(|c| c / distance),
            distance,
            occlusion: 0.0,
            falloff,
        }
    }

    /// How a positioned sound falls off with distance, held until set
    /// again: inverse distance past 8 m until then.
    pub fn falloff(&self) -> Falloff {
        self.falloff.unwrap_or(Falloff {
            reference: HEARING,
            ..Falloff::default()
        })
    }

    pub fn set_falloff(&mut self, falloff: Falloff) {
        self.falloff = Some(falloff);
    }

    /// Starts the sound of a vehicle of `engine` on entity `on`, following
    /// it; [`drive`](Self::drive) tells it what the vehicle does.
    pub fn vehicle(&mut self, on: EntityId, engine: EnginePreset) {
        let seed = self.next_key.wrapping_mul(0x9e37_79b9);
        self.play_on(on, Sound::Vehicle { engine, seed });
    }

    /// Tells the vehicle sounding on entity `on` what it does now: called
    /// each tick by a vehicle sim.
    pub fn drive(&mut self, on: EntityId, input: VehicleInput) {
        let keys = self.vehicle_keys(on);
        for key in keys.into_iter().flatten() {
            self.mix(MixCue::Vehicle { key, input });
        }
    }

    /// A suspension impact of `strength`, in `[0, 1.5]`, on the vehicle
    /// sounding on entity `on`.
    pub fn thump(&mut self, on: EntityId, strength: f32) {
        let keys = self.vehicle_keys(on);
        for key in keys.into_iter().flatten() {
            self.mix(MixCue::Thump { key, strength });
        }
    }

    /// The keys of the vehicles sounding on `on`, at most two.
    fn vehicle_keys(&self, on: EntityId) -> [Option<u32>; 2] {
        let mut keys = [None; 2];
        let vehicles = self
            .follows
            .iter()
            .filter(|f| f.on == on && f.started && matches!(f.sound, Sound::Vehicle { .. }));
        for (slot, f) in keys.iter_mut().zip(vehicles) {
            *slot = Some(f.key);
        }
        keys
    }

    /// A change to the music: a score of the bank to play, a section to go
    /// to, the intensity its stems layer by, a fade.
    pub fn score(&mut self, cue: MusicCue) {
        self.mix(MixCue::Music(cue));
    }

    /// At most `voices` voices on `bus` at once; 0 lifts the bus's limit.
    pub fn set_pool(&mut self, bus: Bus, voices: u16) {
        self.mix(MixCue::Pool { bus, voices });
    }

    /// The master bus's compressor and limiter.
    pub fn set_dynamics(&mut self, dynamics: Dynamics) {
        self.mix(MixCue::Dynamics(dynamics));
    }

    /// The share of its frames' time a mixer's render may take, and
    /// whether over it the quietest voice yields.
    pub fn set_mixer_budget(&mut self, share: f32, shed: bool) {
        self.mix(MixCue::Budget { share, shed });
    }
}
