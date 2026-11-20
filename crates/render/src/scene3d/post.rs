//! What a scene's picture goes through once drawn: a temporal resolve, a
//! bloom of what is brighter than a threshold, then FXAA. The picture is drawn into a target
//! of its own, downsampled into a chain of half-size levels (the first
//! keeping only what blooms), upsampled back level by level, each averaged
//! with the downsample of its size, and the last pass reads the picture,
//! smooths its edges and adds the bloom into the scene's target.
//!
//! Where the device renders half floats, a blooming picture is drawn past
//! white, in linear light, and the last pass tone maps it: the bloom is of
//! the light, by luminance, so a threshold of `0.9` blooms what is about as
//! bright as white and more the brighter it is. Elsewhere the picture is
//! tone mapped as it is drawn and the bloom is of the curve's light.
//!
//! With TAA each fill draws the picture jittered by a sub-pixel step of a
//! Halton (2, 3) sequence, and the resolve blends it into a history of the
//! fills before: each pixel's surface is looked up where it was a fill ago.
//! An instance that moved in the latest step draws, after the view's depth,
//! how far its visible surface moved on the target since the fill before
//! into a motion target: its motion times how much of it the lag gave up
//! since (the lag's fall, wrapped into `[0, 1)` where a step passed, so
//! at most one step a fill), through the view of the fill before. Where
//! the target holds none the surface is reprojected by its depth, so the
//! camera may move. A skinned mesh moves by its instance's motion alone:
//! how its joints moved is not drawn. What came into view is held to the
//! picture's neighbourhood. The chain past it reads the resolved picture.

pub use viso_gpu::scene::ToneCurve;
use viso_gpu::scene::{
    DofUniforms, FOG_VOLUMES, MotionBlurUniforms, OutlineUniforms, PostUniforms, SHAFT_STEPS,
    ShaftUniforms,
};
use viso_math::LinearStraight;

/// The most half-size levels the bloom goes down.
pub(crate) const BLOOM_LEVELS: usize = 8;

/// How many half-size levels the bloom of a picture `height` texels tall
/// goes down: until a level is 24 to 48 texels tall, so its glow reaches
/// about as far across any picture; at least one.
pub(crate) fn bloom_levels(height: u32) -> usize {
    let mut n = 1;
    while n < BLOOM_LEVELS && height >> (n + 1) >= 24 {
        n += 1;
    }
    n
}

/// A scene's post passes. [`Post::NONE`], the default, draws the picture
/// straight into the scene's target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Post {
    /// How much of the bloom is added; `0` blooms nothing.
    pub bloom: f32,
    /// The luminance past which a pixel blooms, in `0..=1` of the tone
    /// mapped picture, and the soft knee below it across which it starts
    /// to.
    pub threshold: f32,
    pub knee: f32,
    /// The straight linear color the bloom is added in, white none: a
    /// warm red-orange like [`Post::HALATION`] for a film's halation.
    pub bloom_tint: [f32; 3],
    /// How much of the wider glow each of the bloom's levels keeps over
    /// its own, in `0..=1`: higher spreads the light farther, lower holds
    /// it near what blooms.
    pub bloom_scatter: f32,
    /// Smooths the picture's edges with FXAA.
    pub fxaa: bool,
    /// Smooths the picture's edges over fills: each drawn jittered and
    /// blended into the ones before.
    pub taa: bool,
    /// How the last pass grades the picture.
    pub grade: Grade,
    /// Metering the picture for its exposure, where it is past white.
    pub exposure: AutoExposure,
    /// Blurring what is out of a lens's focus.
    pub focus: DepthOfField,
    /// Lines along the silhouettes and creases the view's depth shows.
    pub outline: Outline,
    /// The line around what the frame
    /// [highlights](super::SceneFrame::highlight): a selection.
    pub highlight: Highlight,
    /// Streaking what moved on the picture, as a camera's open shutter.
    pub motion_blur: MotionBlur,
    /// The sun's light the frame's fog scatters toward the eye, shadowed:
    /// shafts through gaps, a glow about the sun.
    pub shafts: LightShafts,
    /// The sample of an accumulation this fill draws: the picture is the
    /// mean of this fill and those before it since a `Some(0)`, each drawn
    /// a sub-pixel step aside along a sequence that does not repeat, so a
    /// still converges on a supersampled picture and fills drawn at
    /// successive moments average into a motion-blurred one, for an
    /// export. It resolves as TAA does, without reprojecting or clamping
    /// the history; a history of half floats holds a few hundred samples
    /// before the later ones stop moving it.
    pub accumulate: Option<u32>,
}

/// The sun's light the frame's fog scatters toward the eye, the first of
/// the chain: a march along each pixel's ray to the surface it shows, the
/// fog as thick at each step as the frame's fog is there and the sun
/// reaching it where the shadow cascades hold it in the light, so light
/// falls in shafts through the gaps between what casts and the air glows
/// about the sun. It gathers the sun alone, the fog's own color being the
/// rest of the light the air holds; without the frame's fog it gathers
/// nothing. Each pixel's march starts a step's share in by its noise, and
/// with TAA that share turns every fill, so the resolve smooths the steps
/// out.
///
/// Through [`froxels`](Self::froxels) the air is lit once per froxel
/// instead: a cell of the picture a 45th of its height across, at least 4
/// pixels and at most [`FROXEL_CELL`], sliced
/// [`FROXEL_SLICES`] times along its ray over the reach, the slices growing
/// with the square of their count. Each slice is lit at one point (started
/// in by its noise as a step is), the slices summed down each cell's ray,
/// and each pixel reads the sum where its depth ends its ray, between the
/// four cells about it. Its cost follows the cells, not the pixels times
/// the steps, so many lights and volumes cost little more than a few; the
/// shafts are as fine as a cell. Without half floats to draw into, the
/// march draws instead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightShafts {
    /// How much of the light the fog takes it scatters toward the eye: `1`
    /// all of it, `0` none.
    pub strength: f32,
    /// How much of it goes on forward, in `(-1, 1)`: `0` alike every way,
    /// `0.6` a haze bright about the sun, below `0` back toward it.
    pub forward: f32,
    /// The steps along a ray, at most [`SHAFT_STEPS`].
    pub steps: u32,
    /// How far a ray is marched, in world units: the sky's no farther.
    pub reach: f32,
    /// Whether the point and spot lights scatter in the fog too, each by
    /// the lights its cluster lists at every step.
    pub local_lights: bool,
    /// Whether the air is lit froxel by froxel rather than marched pixel
    /// by pixel; [`steps`](Self::steps) is then unread.
    pub froxels: bool,
}

/// The most pixels of the picture across a froxel's cell.
pub const FROXEL_CELL: u32 = 16;

/// The slices along a froxel cell's ray.
pub const FROXEL_SLICES: u32 = 64;

/// The pixels across a froxel's cell of a picture of `size`: a 45th of
/// its height, from 4 to [`FROXEL_CELL`].
pub(crate) fn froxel_cell(size: [u32; 2]) -> u32 {
    (size[1] / 45).clamp(4, FROXEL_CELL)
}

/// The froxels' cells across and down a picture of `size`; their atlas
/// stacks the slices down.
pub(crate) fn froxel_grid(size: [u32; 2]) -> [u32; 2] {
    let cell = froxel_cell(size);
    size.map(|n| n.div_ceil(cell).max(1))
}

impl LightShafts {
    pub const OFF: LightShafts = LightShafts {
        strength: 0.0,
        forward: 0.6,
        steps: 16,
        reach: 64.0,
        local_lights: true,
        froxels: false,
    };

    /// A haze the sun shines through.
    pub const HAZE: LightShafts = LightShafts {
        strength: 1.0,
        ..LightShafts::OFF
    };

    /// Whether it gathers anything.
    pub fn on(&self) -> bool {
        self.strength > 0.0 && self.steps > 0 && self.reach > 0.0
    }
}

impl Default for LightShafts {
    fn default() -> LightShafts {
        LightShafts::OFF
    }
}

/// A camera's motion blur, after the depth of field and before the bloom:
/// each pixel is streaked along how far its surface moved on the target
/// since the fill before, by the motion target where an instance moved,
/// else by its depth reprojected through the view before, so a turning or
/// moving camera blurs the still world too. The picture is cut into tiles
/// about as wide as the longest streak, each holding the longest streak
/// of itself and its neighbours, and each pixel gathers taps along its
/// tile's: a moving surface in front streaks over a still one behind it,
/// never one behind over a still one in front. The motion vectors are
/// drawn for it as for TAA, with or without it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionBlur {
    /// How much of a fill's motion a streak spans, as a shutter open that
    /// share of the frame: `0.5` a film camera's half-open shutter, `0`
    /// blurs nothing.
    pub shutter: f32,
    /// The longest streak, half of it as a fraction of the picture's
    /// height. At most [`MotionBlur::MOST`].
    pub most: f32,
}

impl MotionBlur {
    pub const OFF: MotionBlur = MotionBlur {
        shutter: 0.0,
        most: 0.03,
    };

    /// A film camera's half-open shutter.
    pub const FILM: MotionBlur = MotionBlur {
        shutter: 0.5,
        ..MotionBlur::OFF
    };

    /// The longest half streak a pass takes, as a fraction of the
    /// picture's height.
    pub const MOST: f32 = 0.05;

    /// Whether it blurs anything.
    pub fn on(&self) -> bool {
        self.shutter > 0.0 && self.most > 0.0
    }

    /// Its longest half streak, in texels of a picture `height` texels
    /// tall: at least one, at most [`MOTION_TILE_MOST`].
    pub(crate) fn reach(&self, height: u32) -> f32 {
        (self.most.min(Self::MOST) * height as f32).clamp(1.0, MOTION_TILE_MOST as f32)
    }

    /// The picture's texels across a tile of a picture `height` texels
    /// tall: its longest half streak, so a tile and its neighbours hold
    /// every streak that reaches a pixel, and at least eight.
    pub(crate) fn tile(&self, height: u32) -> u32 {
        (self.reach(height).ceil() as u32).max(8)
    }
}

impl Default for MotionBlur {
    fn default() -> MotionBlur {
        MotionBlur::OFF
    }
}

/// The widest motion blur tile, in texels: the longest half streak.
pub(crate) const MOTION_TILE_MOST: u32 = 64;

/// Lines drawn along the edges the view's depth shows, after the temporal
/// resolve and before the depth of field: a silhouette on the nearer side
/// wherever the surface beside it lies farther by more than `silhouette`
/// of its depth, and, where `crease` is above `0`, wherever a surface
/// bends that sharply; a plane never creases however it is turned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    /// How far in from an edge the line reaches, in points: about its
    /// width. `0` draws none.
    pub width: f32,
    /// The line's straight linear color, its alpha how opaque.
    pub color: LinearStraight,
    /// How much farther a neighbour must lie, as a share of the depth, for
    /// a silhouette; the line fades in over twice that.
    pub silhouette: f32,
    /// How sharply the depth must bend, as a share of the depth, for a
    /// crease; `0` draws none.
    pub crease: f32,
}

impl Outline {
    pub const OFF: Outline = Outline {
        width: 0.0,
        color: LinearStraight::new(0.0, 0.0, 0.0, 1.0),
        silhouette: 0.05,
        crease: 0.0,
    };

    /// Black ink a point and a half wide around shapes and along their
    /// creases.
    pub const INK: Outline = Outline {
        width: 1.5,
        crease: 0.02,
        ..Outline::OFF
    };

    /// Whether it draws anything.
    pub fn on(&self) -> bool {
        self.width > 0.0 && self.color.a > 0.0
    }
}

impl Default for Outline {
    fn default() -> Outline {
        Outline::OFF
    }
}

/// The line around what a frame highlights
/// ([`SceneFrame::highlight`](super::SceneFrame::highlight)), a selection:
/// those meshes are drawn into a mask of their depth, and in the outline
/// pass a pixel outside the mask with some of it within the line's width
/// takes the line, at its full opacity where that is in front of the rest
/// of the view and at the `hidden` share where it is behind it, so a
/// selection shows through what covers it. The view's depth is drawn for
/// it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Highlight {
    /// How far out the line reaches, in points: `0` draws none.
    pub width: f32,
    /// The line's straight linear color, its alpha how opaque.
    pub color: LinearStraight,
    /// The share of its opacity where what it outlines is hidden, in
    /// `0..=1`.
    pub hidden: f32,
}

impl Highlight {
    pub const OFF: Highlight = Highlight {
        width: 0.0,
        color: LinearStraight::new(1.0, 0.45, 0.05, 1.0),
        hidden: 0.35,
    };

    /// An orange line two points wide, faint where hidden: a selection.
    pub const SELECTED: Highlight = Highlight {
        width: 2.0,
        ..Highlight::OFF
    };

    /// Whether it draws anything.
    pub fn on(&self) -> bool {
        self.width > 0.0 && self.color.a > 0.0
    }
}

impl Default for Highlight {
    fn default() -> Highlight {
        Highlight::OFF
    }
}

/// A lens's depth of field: what is nearer or farther than the focus by
/// more than its range blurs, growing over the next range to the most blur.
/// After the temporal resolve and before the bloom, the picture is
/// downsampled to half its size, each texel with its signed blur by the
/// view's depth; a disc of it is gathered about each texel, and the last
/// pass mixes the picture into that blur by how blurred each pixel is. A
/// blurred surface in front spreads over a sharp one behind, a blurred one
/// behind never over a sharp edge in front.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DepthOfField {
    /// The distance from the camera in focus, in world units.
    pub distance: f32,
    /// How far either side of the focus stays sharp, and over how much
    /// farther the blur grows to its most.
    pub range: f32,
    /// The most blur, a radius as a fraction of the picture's height;
    /// `0` blurs nothing. At most [`DepthOfField::MOST`].
    pub blur: f32,
}

impl DepthOfField {
    pub const OFF: DepthOfField = DepthOfField {
        distance: 10.0,
        range: 2.0,
        blur: 0.0,
    };

    /// The most blur a pass takes, as a fraction of the picture's height.
    pub const MOST: f32 = 0.04;

    /// Whether it blurs anything.
    pub fn on(&self) -> bool {
        self.blur > 0.0
    }

    /// Its most blur, in texels of a picture `height` texels tall: at
    /// least one, so a disc is gathered whenever it blurs.
    pub(crate) fn radius(&self, height: u32) -> f32 {
        (self.blur.min(Self::MOST) * height as f32).max(1.0)
    }
}

impl Default for DepthOfField {
    fn default() -> DepthOfField {
        DepthOfField::OFF
    }
}

/// How a picture past white meters its own exposure: each fill the
/// centre-weighted mean log luminance of the picture is eased towards, and
/// the picture scaled to bring it to middle grey, on the GPU, one texel a
/// fill, nothing read back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoExposure {
    /// How much of the way to the metered brightness each fill goes, in
    /// `0..=1`; `0` meters nothing.
    pub speed: f32,
    /// Stops added to what the meter picks.
    pub compensation: f32,
    /// The darkest and brightest mean the meter adapts to, in stops of
    /// luminance (`log2`): past them it holds.
    pub darkest: f32,
    pub brightest: f32,
}

impl AutoExposure {
    pub const OFF: AutoExposure = AutoExposure {
        speed: 0.0,
        compensation: 0.0,
        darkest: -10.0,
        brightest: 10.0,
    };

    /// An eye adapting over about a second at sixty fills a second.
    pub const EYE: AutoExposure = AutoExposure {
        speed: 0.05,
        ..AutoExposure::OFF
    };

    /// Whether it meters.
    pub fn meters(&self) -> bool {
        self.speed > 0.0
    }
}

impl Default for AutoExposure {
    fn default() -> AutoExposure {
        AutoExposure::OFF
    }
}

/// How the last pass grades a picture, all in the one pass: a zoom and a
/// shake of the frame, exposure, white balance and the tone curve where
/// the picture is past white, then contrast, saturation, a look through a
/// color lookup table, vignette, chromatic aberration, grain and a fade.
/// Each costs nothing while it is at its [`Grade::NONE`] value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grade {
    /// The curve a picture past white is tone mapped by.
    pub curve: ToneCurve,
    /// Stops added to a picture past white before its curve.
    pub exposure: f32,
    /// Contrast about middle grey, `1` none.
    pub contrast: f32,
    /// Saturation, `0` grey, `1` none.
    pub saturation: f32,
    /// White balance: warmer above `0`, cooler below, in `-1..=1`.
    pub temperature: f32,
    /// Magenta above `0`, green below, in `-1..=1`.
    pub tint: f32,
    /// How much the corners darken, in `0..=1`, and over how much of the
    /// way out from the centre, in `0..=1`.
    pub vignette: f32,
    pub vignette_softness: f32,
    /// Red and blue spread apart towards the edge, as a fraction of the way
    /// there; `0.005` is a lens's.
    pub aberration: f32,
    /// Film grain's strength, and its seed: a new seed each frame moves it.
    pub grain: f32,
    pub grain_seed: f32,
    /// The straight linear color the picture fades to, and how far, in
    /// `0..=1`: a flash or a fade to black.
    pub fade: [f32; 3],
    pub fade_amount: f32,
    /// How far the picture is zoomed in about its centre, `1` none: a
    /// punch-in. At least `0.01`.
    pub zoom: f32,
    /// How far the picture is moved, as a fraction of its width and
    /// height: a shake, a new offset each frame. Its edge holds where it
    /// moves past it.
    pub shake: [f32; 2],
    /// How much of the frame's look ([`SceneFrame::lut`](super::SceneFrame::lut))
    /// is mixed in, in `0..=1`.
    pub lut_amount: f32,
    /// The fraction of the picture's height black bars cover at its top
    /// and at its bottom each, in `0..=0.5`: a letterbox.
    pub bars: f32,
}

impl Grade {
    pub const NONE: Grade = Grade {
        curve: ToneCurve::Neutral,
        exposure: 0.0,
        contrast: 1.0,
        saturation: 1.0,
        temperature: 0.0,
        tint: 0.0,
        vignette: 0.0,
        vignette_softness: 0.5,
        aberration: 0.0,
        grain: 0.0,
        grain_seed: 0.0,
        fade: [0.0; 3],
        fade_amount: 0.0,
        zoom: 1.0,
        shake: [0.0; 2],
        lut_amount: 1.0,
        bars: 0.0,
    };

    /// Whether it changes the picture at all.
    pub fn grades(&self) -> bool {
        *self != Grade::NONE
    }

    /// The gain on each channel its white balance gives, brightness kept.
    pub fn balance(&self) -> [f32; 3] {
        let t = self.temperature.clamp(-1.0, 1.0);
        let m = self.tint.clamp(-1.0, 1.0);
        let g = [1.0 + 0.25 * t, 1.0 - 0.2 * m, 1.0 - 0.25 * t];
        let l = g[0] * 0.2126 + g[1] * 0.7152 + g[2] * 0.0722;
        g.map(|v| v / l)
    }
}

impl Default for Grade {
    fn default() -> Grade {
        Grade::NONE
    }
}

impl Post {
    pub const NONE: Post = Post {
        bloom: 0.0,
        threshold: 0.8,
        knee: 0.2,
        bloom_tint: [1.0; 3],
        bloom_scatter: 0.5,
        fxaa: false,
        taa: false,
        grade: Grade::NONE,
        exposure: AutoExposure::OFF,
        focus: DepthOfField::OFF,
        outline: Outline::OFF,
        highlight: Highlight::OFF,
        motion_blur: MotionBlur::OFF,
        shafts: LightShafts::OFF,
        accumulate: None,
    };

    /// A glow of what is near white and smoothed edges.
    pub const GLOW: Post = Post {
        bloom: 0.5,
        threshold: 0.9,
        knee: 0.1,
        bloom_tint: [1.0; 3],
        bloom_scatter: 0.5,
        fxaa: true,
        taa: false,
        grade: Grade::NONE,
        exposure: AutoExposure::OFF,
        focus: DepthOfField::OFF,
        outline: Outline::OFF,
        highlight: Highlight::OFF,
        motion_blur: MotionBlur::OFF,
        shafts: LightShafts::OFF,
        accumulate: None,
    };

    /// A film's halation: a red-orange glow bleeding from the
    /// highlights, wider and lower than [`GLOW`](Self::GLOW)'s.
    pub const HALATION: Post = Post {
        bloom: 0.35,
        threshold: 0.75,
        knee: 0.25,
        bloom_tint: [1.0, 0.32, 0.12],
        bloom_scatter: 0.7,
        ..Post::GLOW
    };

    /// [`GLOW`](Self::GLOW) smoothed over fills rather than by FXAA.
    pub const TEMPORAL: Post = Post {
        fxaa: false,
        taa: true,
        ..Post::GLOW
    };

    /// Whether the picture goes through a pass at all.
    pub fn on(&self) -> bool {
        self.blooms()
            || self.fxaa
            || self.resolves()
            || self.grade.grades()
            || self.exposure.meters()
            || self.focus.on()
            || self.outlines()
            || self.motion_blur.on()
            || self.shafts.on()
    }

    /// Whether the outline pass runs: for depth outlines or a highlight.
    pub(crate) fn outlines(&self) -> bool {
        self.outline.on() || self.highlight.on()
    }

    /// Whether the picture is drawn past white, where the device renders
    /// half floats: for the bloom, the resolve, the meter, or a curve or
    /// exposure the last pass applies.
    pub(crate) fn past_white(&self) -> bool {
        self.blooms()
            || self.resolves()
            || self.exposure.meters()
            || self.grade.curve != ToneCurve::Neutral
            || self.grade.exposure != 0.0
            || self.shafts.on()
    }

    /// Whether a resolve blends each fill into a history: for TAA or an
    /// accumulation.
    pub(crate) fn resolves(&self) -> bool {
        self.taa || self.accumulate.is_some()
    }

    pub(crate) fn blooms(&self) -> bool {
        self.bloom > 0.0
    }
}

impl Default for Post {
    fn default() -> Post {
        Post::NONE
    }
}

/// The output of a step: the scene's target.
pub(crate) const OUTPUT: usize = usize::MAX;
/// The history the resolve writes this fill, which the chain past it reads.
pub(crate) const RESOLVED: usize = usize::MAX - 1;
/// The history the resolve read, written the fill before.
pub(crate) const PREVIOUS: usize = usize::MAX - 2;
/// The texel the meter writes this fill, which the last pass reads.
pub(crate) const METERED: usize = usize::MAX - 3;
/// The texel the meter wrote the fill before.
pub(crate) const METERED_BEFORE: usize = usize::MAX - 4;
/// The picture through the depth of field, which the chain past it reads.
pub(crate) const FOCUSED: usize = usize::MAX - 5;
/// The depth of field's downsample, half the picture's size, each texel's
/// alpha its signed blur.
pub(crate) const UNFOCUSED: usize = usize::MAX - 6;
/// The depth of field's blur of it, the same size.
pub(crate) const DEFOCUSED: usize = usize::MAX - 7;
/// The picture with its outlines, which the chain past it reads.
pub(crate) const OUTLINED: usize = usize::MAX - 8;
/// The picture through the motion blur, which the chain past it reads.
pub(crate) const STREAKED: usize = usize::MAX - 9;
/// The motion blur's tiles, each its longest streak.
pub(crate) const TILED: usize = usize::MAX - 10;
/// The tiles' neighbourhoods, each the longest streak about it.
pub(crate) const NEARED: usize = usize::MAX - 11;
/// The motion blur's streaks: each pixel's streak and depth.
pub(crate) const STREAKS: usize = usize::MAX - 12;
/// The picture through a frame's light passes, in turn.
pub(crate) const PASSED: usize = usize::MAX - 13;
pub(crate) const PASSED_AGAIN: usize = usize::MAX - 14;
/// The picture as shown, through a frame's display passes, in turn.
pub(crate) const SHOWN: usize = usize::MAX - 15;
pub(crate) const SHOWN_AGAIN: usize = usize::MAX - 16;
/// The picture with the light shafts, which the chain past them reads.
pub(crate) const SHAFTED: usize = usize::MAX - 17;
/// The light shafts' march, half the picture's size; through froxels each
/// froxel's light, in their atlas.
pub(crate) const SHAFT_LIGHT: usize = usize::MAX - 18;
/// The froxels' sum down each cell's ray, in their atlas.
pub(crate) const FROXELS: usize = usize::MAX - 19;

/// How much of each fill's picture the resolve keeps.
pub(crate) const TAA_KEEP: f32 = 0.1;

/// The sub-pixel jitter of fill `n`, in pixels within `[-0.5, 0.5)`: the
/// Halton (2, 3) sequence over eight fills.
pub(crate) fn jitter(n: u32) -> [f32; 2] {
    let halton = |mut i: u32, base: u32| {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    };
    let i = n % 8 + 1;
    [halton(i, 2) - 0.5, halton(i, 3) - 0.5]
}

/// The sub-pixel jitter of an accumulation's sample `n`, in pixels within
/// `[-0.5, 0.5)`: the R2 sequence, which does not repeat and stays as
/// even however many are drawn.
pub(crate) fn sample_jitter(n: u32) -> [f32; 2] {
    // The plastic number's reciprocals.
    const A: [f64; 2] = [0.754_877_666_246_692_8, 0.569_840_290_998_053_3];
    let n = f64::from(n);
    A.map(|a| ((0.5 + a * n).fract() - 0.5) as f32)
}

/// What a step runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepKind {
    Down,
    Up,
    Last,
    Taa,
    Meter,
    /// The depth of field's downsample, its blur and its last pass.
    DofDown,
    DofGather,
    Dof,
    Outline,
    /// The motion blur's streaks, their tiles, the tiles' neighbourhoods
    /// and the blur.
    MotionStreak,
    MotionTile,
    MotionNear,
    MotionBlur,
    /// The light shafts' march at half the picture's size, and the
    /// picture with them.
    ShaftMarch,
    Shafts,
    /// Through froxels: each froxel's light, and their sum down each
    /// cell's ray.
    FroxelLight,
    FroxelSum,
    /// The frame's pass of this index.
    Pass(u8),
}

/// One pass of the chain, by index into its textures: 0 the picture, then
/// the downsampled levels, then the upsampled ones; `second` read in slot
/// 5 beside the `source` in slot 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Step {
    pub(crate) kind: StepKind,
    pub(crate) source: usize,
    pub(crate) second: Option<usize>,
    pub(crate) target: usize,
}

/// The chain's textures past the picture, and its passes: the resolve
/// with TAA, the depth of field, down [`BLOOM_LEVELS`] levels and back up
/// when it blooms, then the last pass; past the resolve the chain reads
/// its [`RESOLVED`], past the depth of field its [`FOCUSED`].
pub(crate) fn steps(
    blooms: usize,
    taa: bool,
    meter: bool,
    focus: bool,
    outline: bool,
    motion_blur: bool,
    shafts: bool,
) -> (usize, Vec<Step>) {
    let (extra, mut steps) = bloom_steps(blooms);
    if meter {
        // The meter reads the picture before the last pass reads its texel.
        let last = steps.len() - 1;
        steps.insert(
            last,
            Step {
                kind: StepKind::Meter,
                source: 0,
                second: Some(METERED_BEFORE),
                target: METERED,
            },
        );
    }
    if motion_blur {
        for s in &mut steps {
            if s.source == 0 {
                s.source = STREAKED;
            }
        }
        steps.splice(
            0..0,
            [
                Step {
                    kind: StepKind::MotionStreak,
                    source: 0,
                    second: None,
                    target: STREAKS,
                },
                Step {
                    kind: StepKind::MotionTile,
                    source: STREAKS,
                    second: None,
                    target: TILED,
                },
                Step {
                    kind: StepKind::MotionNear,
                    source: TILED,
                    second: None,
                    target: NEARED,
                },
                Step {
                    kind: StepKind::MotionBlur,
                    source: 0,
                    second: Some(NEARED),
                    target: STREAKED,
                },
            ],
        );
    }
    if focus {
        for s in &mut steps {
            if s.source == 0 {
                s.source = FOCUSED;
            }
        }
        steps.splice(
            0..0,
            [
                Step {
                    kind: StepKind::DofDown,
                    source: 0,
                    second: None,
                    target: UNFOCUSED,
                },
                Step {
                    kind: StepKind::DofGather,
                    source: UNFOCUSED,
                    second: None,
                    target: DEFOCUSED,
                },
                Step {
                    kind: StepKind::Dof,
                    source: 0,
                    second: Some(DEFOCUSED),
                    target: FOCUSED,
                },
            ],
        );
    }
    if outline {
        for s in &mut steps {
            if s.source == 0 {
                s.source = OUTLINED;
            }
        }
        steps.insert(
            0,
            Step {
                kind: StepKind::Outline,
                source: 0,
                second: None,
                target: OUTLINED,
            },
        );
    }
    if taa {
        for s in &mut steps {
            if s.source == 0 {
                s.source = RESOLVED;
            }
        }
        steps.insert(
            0,
            Step {
                kind: StepKind::Taa,
                source: 0,
                second: Some(PREVIOUS),
                target: RESOLVED,
            },
        );
    }
    if shafts {
        for s in &mut steps {
            if s.source == 0 {
                s.source = SHAFTED;
            }
        }
        steps.splice(
            0..0,
            [
                Step {
                    kind: StepKind::ShaftMarch,
                    source: 0,
                    second: None,
                    target: SHAFT_LIGHT,
                },
                Step {
                    kind: StepKind::Shafts,
                    source: 0,
                    second: Some(SHAFT_LIGHT),
                    target: SHAFTED,
                },
            ],
        );
    }
    (extra, steps)
}

/// `steps` lighting the air froxel by froxel: the march lighting each
/// froxel, then their sum, which the shafts over the picture read.
pub(crate) fn with_froxels(steps: &mut Vec<Step>) {
    let Some(at) = steps.iter().position(|s| s.kind == StepKind::ShaftMarch) else {
        return;
    };
    steps[at].kind = StepKind::FroxelLight;
    steps.insert(
        at + 1,
        Step {
            kind: StepKind::FroxelSum,
            source: 0,
            second: Some(SHAFT_LIGHT),
            target: FROXELS,
        },
    );
    for s in steps.iter_mut().filter(|s| s.kind == StepKind::Shafts) {
        s.second = Some(FROXELS);
    }
}

/// `steps` through a frame's passes: those of `light` (the frame's pass
/// indices, in order) just before the glow, the meter and the last pass,
/// reading what they read and handing them what they leave; those of
/// `display` after the last pass, which then writes the shown picture for
/// them, the last of them into the targets.
pub(crate) fn with_passes(steps: &mut Vec<Step>, light: &[u8], display: &[u8]) {
    if !light.is_empty()
        && let Some(at) = steps
            .iter()
            .position(|s| matches!(s.kind, StepKind::Down | StepKind::Meter | StepKind::Last))
    {
        let picture = steps[at].source;
        let mut from = picture;
        let passes: Vec<Step> = light
            .iter()
            .enumerate()
            .map(|(n, &i)| {
                let target = if n % 2 == 0 { PASSED } else { PASSED_AGAIN };
                let step = Step {
                    kind: StepKind::Pass(i),
                    source: from,
                    second: None,
                    target,
                };
                from = target;
                step
            })
            .collect();
        for s in &mut steps[at..] {
            if s.source == picture {
                s.source = from;
            }
        }
        steps.splice(at..at, passes);
    }
    if !display.is_empty()
        && let Some(last) = steps.iter_mut().find(|s| s.target == OUTPUT)
    {
        last.target = SHOWN;
        let mut from = SHOWN;
        for (n, &i) in display.iter().enumerate() {
            let target = if n + 1 == display.len() {
                OUTPUT
            } else if n % 2 == 0 {
                SHOWN_AGAIN
            } else {
                SHOWN
            };
            steps.push(Step {
                kind: StepKind::Pass(i),
                source: from,
                second: None,
                target,
            });
            from = target;
        }
    }
}

fn bloom_steps(blooms: usize) -> (usize, Vec<Step>) {
    let mut steps = Vec::new();
    if blooms == 0 {
        steps.push(Step {
            kind: StepKind::Last,
            source: 0,
            second: None,
            target: OUTPUT,
        });
        return (0, steps);
    }
    let l = blooms;
    for k in 0..l {
        steps.push(Step {
            kind: StepKind::Down,
            source: k,
            second: None,
            target: k + 1,
        });
    }
    // Upsampled level k is texture l + 1 + k, the size of downsample k.
    for k in (0..l - 1).rev() {
        steps.push(Step {
            kind: StepKind::Up,
            source: if k == l - 2 { l } else { l + 2 + k },
            second: Some(1 + k),
            target: l + 1 + k,
        });
    }
    steps.push(Step {
        kind: StepKind::Last,
        source: 0,
        second: Some(if l == 1 { 1 } else { l + 1 }),
        target: OUTPUT,
    });
    (2 * l - 1, steps)
}

/// The level of texture `t` of a chain blooming down `blooms` levels: 0
/// the picture, `k + 1` the downsample `k` and the upsample the size of
/// it.
pub(crate) fn level(t: usize, blooms: usize) -> u32 {
    if t == UNFOCUSED || t == DEFOCUSED || t == SHAFT_LIGHT || t == FROXELS {
        1
    } else if t == 0 || t >= SHAFTED {
        0
    } else if t <= blooms {
        t as u32
    } else {
        (t - blooms) as u32
    }
}

/// The texels of a target at `level`, of `size` at level 0.
pub(crate) fn level_size(size: [u32; 2], level: u32) -> [u32; 2] {
    size.map(|n| (n >> level).max(1))
}

/// The texels of a target at `level` holding the picture, `used` of it at
/// level 0.
pub(crate) fn level_used(used: [u32; 2], size: [u32; 2], level: u32) -> [u32; 2] {
    let s = level_size(size, level);
    [0, 1].map(|i| used[i].div_ceil(1 << level).clamp(1, s[i]))
}

/// The block of `step` over targets of `size`, `used` of them.
pub(crate) fn uniforms(
    step: &Step,
    post: &Post,
    size: [u32; 2],
    used: [u32; 2],
    hdr: bool,
    lut: Option<u32>,
) -> PostUniforms {
    let n = if post.blooms() {
        bloom_levels(size[1])
    } else {
        0
    };
    let bound = |t: usize| {
        let l = level(t, n);
        let (s, u) = (level_size(size, l), level_used(used, size, l));
        [0, 1].map(|i| (u[i] as f32 - 0.5) / s[i] as f32)
    };
    let s = level_size(size, level(step.source, n));
    let [bx, by] = bound(step.source);
    let [cx, cy] = step.second.map_or([1.0; 2], bound);
    let flag = match step.kind {
        StepKind::Down => level(step.source, n) == 0,
        StepKind::Up
        | StepKind::Taa
        | StepKind::Meter
        | StepKind::DofDown
        | StepKind::DofGather
        | StepKind::Dof
        | StepKind::Outline
        | StepKind::MotionStreak
        | StepKind::MotionTile
        | StepKind::MotionNear
        | StepKind::MotionBlur
        | StepKind::ShaftMarch
        | StepKind::Shafts
        | StepKind::FroxelLight
        | StepKind::FroxelSum
        | StepKind::Pass(_) => false,
        StepKind::Last => post.fxaa,
    };
    let strength = if step.kind == StepKind::Last && step.second.is_some() {
        post.bloom
    } else {
        0.0
    };
    let last = step.kind == StepKind::Last;
    let g = if last { post.grade } else { Grade::NONE };
    let w = g.balance();
    // The look's table, its size, in the last pass alone.
    let look = lut.filter(|_| last);
    let e = post.exposure;
    let metered = last && hdr && e.meters();
    // The metered mean is brought to middle grey.
    let compensation = if metered {
        0.18 * 2f32.powf(e.compensation)
    } else {
        1.0
    };
    let params = if step.kind == StepKind::Up {
        [post.bloom_scatter.clamp(0.0, 1.0), 0.0, 0.0, 0.0]
    } else if step.kind == StepKind::Meter {
        [
            e.speed.clamp(0.0, 1.0),
            0.0,
            e.darkest.min(e.brightest),
            e.brightest.max(e.darkest),
        ]
    } else {
        [
            post.threshold.clamp(0.0, 1.0),
            post.knee.max(0.0),
            strength.max(0.0),
            f32::from(u8::from(flag)),
        ]
    };
    PostUniforms {
        grade: [
            2f32.powf(g.exposure) * compensation,
            g.contrast.max(0.0),
            g.saturation.max(0.0),
            f32::from(g.curve as u8),
        ],
        balance: [w[0], w[1], w[2], g.grain.max(0.0)],
        screen: [
            g.vignette.clamp(0.0, 1.0),
            g.vignette_softness.clamp(0.01, 1.0),
            g.aberration.max(0.0),
            g.grain_seed,
        ],
        fade: [
            g.fade[0],
            g.fade[1],
            g.fade[2],
            g.fade_amount.clamp(0.0, 1.0),
        ],
        lens: [
            g.zoom.max(0.01),
            g.shake[0],
            g.shake[1],
            look.map_or(0.0, |n| n as f32),
        ],
        glow: [
            post.bloom_tint[0].max(0.0),
            post.bloom_tint[1].max(0.0),
            post.bloom_tint[2].max(0.0),
            look.map_or(0.0, |_| g.lut_amount.clamp(0.0, 1.0)),
        ],
        bars: [g.bars.clamp(0.0, 0.5), 0.0, 0.0, 0.0],
        texel: [1.0 / s[0] as f32, 1.0 / s[1] as f32, bx, by],
        params,
        bound: [
            cx,
            cy,
            f32::from(u8::from(hdr && step.kind == StepKind::Last)),
            f32::from(u8::from(metered)),
        ],
    }
}

/// The block of depth of field `step` through `lens` over targets of
/// `size`, `used` of them, the downsample in half floats where `hdr`,
/// unprojecting the view's depth by `inv_view_proj`.
pub(crate) fn dof_uniforms(
    step: &Step,
    lens: &DepthOfField,
    size: [u32; 2],
    used: [u32; 2],
    hdr: bool,
    inv_view_proj: [f32; 16],
) -> DofUniforms {
    let bound = |t: usize| {
        let l = level(t, 0);
        let (s, u) = (level_size(size, l), level_used(used, size, l));
        [0, 1].map(|i| (u[i] as f32 - 0.5) / s[i] as f32)
    };
    let s = level_size(size, level(step.source, 0));
    let [bx, by] = bound(step.source);
    let [cx, cy] = step.second.map_or([1.0; 2], bound);
    let most = lens.radius(used[1]);
    let half = level_size(size, 1);
    DofUniforms {
        inv_view_proj,
        texel: [1.0 / s[0] as f32, 1.0 / s[1] as f32, bx, by],
        params: [
            lens.distance,
            lens.range.max(0.0),
            if level(step.target, 0) == 0 {
                most
            } else {
                most * 0.5
            },
            f32::from(u8::from(hdr)),
        ],
        bound: [cx, cy, 1.0 / half[0] as f32, 1.0 / half[1] as f32],
    }
}

/// The light shafts' block over targets of `size`, `used` of them, past
/// white where `hdr`, unprojecting the view's depth by `inv_view_proj`;
/// its march started `turn` of a step further in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shaft_uniforms(
    shafts: &LightShafts,
    size: [u32; 2],
    used: [u32; 2],
    hdr: bool,
    inv_view_proj: [f32; 16],
    turn: f32,
    volumes: (usize, [[f32; 4]; 4 * FOG_VOLUMES]),
    froxels: bool,
) -> ShaftUniforms {
    let u = level_used(used, size, 0);
    let (mut hs, mut hu) = (level_size(size, 1), level_used(used, size, 1));
    let cells = froxel_grid(size);
    if froxels {
        hs = [cells[0], cells[1] * FROXEL_SLICES];
        hu = hs;
    }
    let (slices, cell, across) = if froxels {
        (
            FROXEL_SLICES as f32,
            froxel_cell(size) as f32,
            cells.map(|n| n as f32),
        )
    } else {
        (0.0, 0.0, [0.0; 2])
    };
    ShaftUniforms {
        inv_view_proj,
        texel: [
            1.0 / size[0] as f32,
            1.0 / size[1] as f32,
            (u[0] as f32 - 0.5) / size[0] as f32,
            (u[1] as f32 - 0.5) / size[1] as f32,
        ],
        march: [
            1.0 / hs[0] as f32,
            1.0 / hs[1] as f32,
            hu[0] as f32,
            hu[1] as f32,
        ],
        params: [
            shafts.strength.max(0.0),
            shafts.forward.clamp(-0.99, 0.99),
            shafts.steps.min(SHAFT_STEPS) as f32,
            turn,
        ],
        reach: [
            shafts.reach.max(0.0),
            f32::from(u8::from(hdr)),
            slices,
            cell,
        ],
        lights: [
            f32::from(u8::from(shafts.local_lights)),
            volumes.0 as f32,
            across[0],
            across[1],
        ],
        volumes: volumes.1,
    }
}

/// The outline pass's block over targets of `size`, `used` of them, at
/// `scale` texels a point; the highlights within `rect` of the target
/// (`[x0, y0, x1, y1]` in its coordinates, `y` down).
pub(crate) fn outline_uniforms(
    line: &Outline,
    highlight: &Highlight,
    rect: [f32; 4],
    size: [u32; 2],
    used: [u32; 2],
    scale: f32,
) -> OutlineUniforms {
    let u = level_used(used, size, 0);
    let c = line.color;
    let a = c.a.clamp(0.0, 1.0);
    let h = highlight.color;
    let ha = h.a.clamp(0.0, 1.0);
    let reach = if highlight.on() {
        (highlight.width * scale).max(1.0)
    } else {
        0.0
    };
    // Where the line can be: the box out by its reach and a texel.
    let (rx, ry) = (
        (reach + 1.0) / size[0] as f32,
        (reach + 1.0) / size[1] as f32,
    );
    OutlineUniforms {
        texel: [
            1.0 / size[0] as f32,
            1.0 / size[1] as f32,
            (u[0] as f32 - 0.5) / size[0] as f32,
            (u[1] as f32 - 0.5) / size[1] as f32,
        ],
        params: [
            if line.on() {
                (line.width * scale).max(0.5)
            } else {
                0.0
            },
            line.silhouette.max(0.0),
            line.crease.max(0.0),
            0.0,
        ],
        color: [c.r * a, c.g * a, c.b * a, a],
        highlight: [reach, highlight.hidden.clamp(0.0, 1.0), 0.0, 0.0],
        highlight_color: [h.r * ha, h.g * ha, h.b * ha, ha],
        highlight_rect: [rect[0] - rx, rect[1] - ry, rect[2] + rx, rect[3] + ry],
    }
}

/// The motion blur tiles' texels over targets of `size`: as many as the
/// narrowest tiles take, so any fits.
pub(crate) fn tile_size(size: [u32; 2]) -> [u32; 2] {
    size.map(|n| n.div_ceil(8).max(1))
}

/// The tiles' texels `tile` texels wide holding the picture, `used` of
/// targets of `size`.
pub(crate) fn tiles_used(tile: u32, used: [u32; 2], size: [u32; 2]) -> [u32; 2] {
    let s = tile_size(size);
    [0, 1].map(|i| used[i].min(size[i]).div_ceil(tile.max(1)).clamp(1, s[i]))
}

/// The motion blur's block over targets of `size`, `used` of them, the
/// motion vectors half floats or not; `inv` this fill's clip to world
/// space and `prev` the fill before's world to clip space, both without
/// their jitter.
pub(crate) fn motion_blur_uniforms(
    blur: &MotionBlur,
    size: [u32; 2],
    used: [u32; 2],
    half: bool,
    inv: [f32; 16],
    prev: [f32; 16],
) -> MotionBlurUniforms {
    let u = level_used(used, size, 0);
    let tile = blur.tile(u[1]);
    let ts = tile_size(size);
    let tu = tiles_used(tile, used, size);
    MotionBlurUniforms {
        inv_view_proj: inv,
        prev_view_proj: prev,
        texel: [
            1.0 / size[0] as f32,
            1.0 / size[1] as f32,
            (u[0] as f32 - 0.5) / size[0] as f32,
            (u[1] as f32 - 0.5) / size[1] as f32,
        ],
        params: [
            blur.shutter.clamp(0.0, 1.0),
            blur.reach(u[1]),
            f32::from(u8::from(half)),
            tile as f32,
        ],
        tile: [
            1.0 / ts[0] as f32,
            1.0 / ts[1] as f32,
            (tu[0] as f32 - 0.5) / ts[0] as f32,
            (tu[1] as f32 - 0.5) / ts[1] as f32,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bloom_goes_down_as_many_levels_as_the_picture_is_tall() {
        assert_eq!(bloom_levels(96), 2);
        assert_eq!(bloom_levels(720), 4);
        assert_eq!(bloom_levels(1080), 5);
        assert_eq!(bloom_levels(2160), 6);
        assert_eq!(bloom_levels(10), 1);
        assert_eq!(bloom_levels(1 << 20), BLOOM_LEVELS);
    }

    #[test]
    fn a_bloom_goes_down_its_levels_and_back_up_each_upsample_its_size() {
        let (extra, chain) = steps(4, false, false, false, false, false, false);
        assert_eq!(extra, 2 * 4 - 1);
        assert_eq!(chain.len(), 2 * 4);
        for s in &chain {
            let (from, to) = (level(s.source, 4), level(s.target, 4));
            match s.kind {
                StepKind::Down => assert_eq!(to, from + 1, "{s:?}"),
                StepKind::Up => {
                    assert_eq!(to + 1, from, "{s:?}");
                    assert_eq!(level(s.second.unwrap(), 4), to, "{s:?}");
                }
                StepKind::Last => assert_eq!(level(s.second.unwrap(), 4), 1),
                _ => unreachable!(),
            }
        }
        // Each texture is written before it is read.
        let mut written = vec![0];
        for s in &chain {
            assert!(written.contains(&s.source), "{s:?}");
            assert!(s.second.is_none_or(|t| written.contains(&t)), "{s:?}");
            written.push(s.target);
        }
        assert_eq!(
            steps(0, false, false, false, false, false, false).1.len(),
            1
        );
    }

    #[test]
    fn the_resolve_comes_first_and_the_chain_reads_what_it_resolved() {
        for blooms in [false, true] {
            let (_, chain) = steps(
                usize::from(blooms) * 4,
                true,
                false,
                false,
                false,
                false,
                false,
            );
            assert_eq!(chain[0].kind, StepKind::Taa);
            assert_eq!((chain[0].source, chain[0].target), (0, RESOLVED));
            assert!(chain[1..].iter().all(|s| s.source != 0), "{chain:?}");
            assert!(chain[1..].iter().any(|s| s.source == RESOLVED));
        }
    }

    #[test]
    fn the_meter_reads_the_picture_and_its_last_texel_before_the_last_pass() {
        for (blooms, taa) in [(false, false), (true, false), (true, true)] {
            let (_, chain) = steps(
                usize::from(blooms) * 4,
                taa,
                true,
                false,
                false,
                false,
                false,
            );
            let k = chain.len();
            assert_eq!(chain[k - 1].kind, StepKind::Last);
            let meter = chain[k - 2];
            assert_eq!(meter.kind, StepKind::Meter);
            assert_eq!(meter.source, if taa { RESOLVED } else { 0 });
            assert_eq!(
                (meter.second, meter.target),
                (Some(METERED_BEFORE), METERED)
            );
        }
        let post = Post {
            exposure: AutoExposure::EYE,
            ..Post::NONE
        };
        let (_, chain) = steps(0, false, true, false, false, false, false);
        let last = uniforms(&chain[1], &post, [64, 64], [64, 64], true, None);
        assert_eq!(last.bound[3], 1.0);
        assert!((last.grade[0] - 0.18).abs() < 1e-6);
        let flat = uniforms(&chain[1], &post, [64, 64], [64, 64], false, None);
        assert_eq!(
            flat.bound[3], 0.0,
            "a picture not past white meters nothing"
        );
    }

    #[test]
    fn the_depth_of_field_reads_the_resolved_picture_and_the_chain_reads_it() {
        for (blooms, taa, meter) in [
            (false, false, false),
            (true, false, true),
            (true, true, true),
        ] {
            let (_, chain) = steps(
                usize::from(blooms) * 4,
                taa,
                meter,
                true,
                false,
                false,
                false,
            );
            let k = usize::from(taa);
            let from = if taa { RESOLVED } else { 0 };
            let kinds: Vec<_> = chain[k..k + 3].iter().map(|s| s.kind).collect();
            assert_eq!(
                kinds,
                [StepKind::DofDown, StepKind::DofGather, StepKind::Dof]
            );
            assert_eq!((chain[k].source, chain[k].target), (from, UNFOCUSED));
            assert_eq!(
                (chain[k + 1].source, chain[k + 1].target),
                (UNFOCUSED, DEFOCUSED)
            );
            assert_eq!(
                (
                    chain[k + 2].source,
                    chain[k + 2].second,
                    chain[k + 2].target
                ),
                (from, Some(DEFOCUSED), FOCUSED)
            );
            assert!(chain[k + 3..].iter().all(|s| s.source != from), "{chain:?}");
            assert!(chain[k + 3..].iter().any(|s| s.source == FOCUSED));
        }
        assert_eq!(
            (level(FOCUSED, 4), level(UNFOCUSED, 4), level(DEFOCUSED, 4)),
            (0, 1, 1)
        );
        // The first downsample of what was resolved and focused still
        // thresholds.
        let (_, chain) = steps(4, true, false, true, false, false, false);
        let down = chain.iter().find(|s| s.kind == StepKind::Down).unwrap();
        let u = uniforms(down, &Post::GLOW, [64, 64], [64, 64], false, None);
        assert_eq!(u.params[3], 1.0);
        let lens = DepthOfField {
            blur: 0.01,
            ..DepthOfField::OFF
        };
        assert_eq!(lens.radius(1000), 10.0);
        assert_eq!(DepthOfField { blur: 1.0, ..lens }.radius(1000), 40.0);
        assert_eq!(lens.radius(20), 1.0);
        assert!(!DepthOfField::OFF.on() && lens.on());
        // The gather reads the downsample in its own texels, the last pass
        // the picture in its own and the blur where it holds it.
        let (_, chain) = steps(0, false, false, true, false, false, false);
        let [down, gather, last] = [0, 1, 2]
            .map(|i| dof_uniforms(&chain[i], &lens, [128, 128], [100, 100], true, [0.0; 16]));
        assert_eq!(down.texel[0], 1.0 / 128.0);
        assert_eq!(gather.texel[0], 1.0 / 64.0);
        assert_eq!(
            (down.params[2], gather.params[2], last.params[2]),
            (0.5, 0.5, 1.0)
        );
        assert_eq!(last.bound[2], 1.0 / 64.0);
        assert!((last.bound[0] - 49.5 / 64.0).abs() < 1e-6);
    }

    #[test]
    fn shafts_come_first_marched_at_half_the_size() {
        let (_, chain) = steps(0, true, false, false, true, false, true);
        let kinds: Vec<_> = chain.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                StepKind::ShaftMarch,
                StepKind::Shafts,
                StepKind::Taa,
                StepKind::Outline,
                StepKind::Last
            ]
        );
        assert_eq!((chain[0].source, chain[0].target), (0, SHAFT_LIGHT));
        assert_eq!(chain[1].second, Some(SHAFT_LIGHT));
        assert_eq!((chain[2].source, chain[2].target), (SHAFTED, RESOLVED));
        assert_eq!((level(SHAFT_LIGHT, 0), level(SHAFTED, 0)), (1, 0));
        let u = shaft_uniforms(
            &LightShafts::HAZE,
            [64, 32],
            [49, 31],
            true,
            [0.0; 16],
            0.25,
            (0, [[0.0; 4]; 4 * FOG_VOLUMES]),
            false,
        );
        assert_eq!(u.march, [1.0 / 32.0, 1.0 / 16.0, 25.0, 16.0]);
        assert_eq!(u.params, [1.0, 0.6, 16.0, 0.25]);
        assert_eq!((u.reach[2], u.lights[2]), (0.0, 0.0));
        // Through froxels: the cells over the picture, the slices stacked
        // down their atlas, the sum between the march and the shafts.
        let f = shaft_uniforms(
            &LightShafts::HAZE,
            [64, 40],
            [49, 31],
            true,
            [0.0; 16],
            0.25,
            (0, [[0.0; 4]; 4 * FOG_VOLUMES]),
            true,
        );
        assert_eq!(f.reach[2..], [FROXEL_SLICES as f32, 4.0]);
        assert_eq!(f.lights[2..], [16.0, 10.0]);
        let rows = 10.0 * FROXEL_SLICES as f32;
        assert_eq!(f.march, [1.0 / 16.0, 1.0 / rows, 16.0, rows]);
        assert_eq!(froxel_grid([1280, 720]), [80, 45]);
        assert_eq!(froxel_grid([3840, 2160]), [240, 135]);
        let mut froxels = chain.clone();
        with_froxels(&mut froxels);
        let kinds: Vec<_> = froxels.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds[..3],
            [StepKind::FroxelLight, StepKind::FroxelSum, StepKind::Shafts]
        );
        assert_eq!(
            (froxels[1].second, froxels[1].target),
            (Some(SHAFT_LIGHT), FROXELS)
        );
        assert_eq!(froxels[2].second, Some(FROXELS));
        assert!(LightShafts::HAZE.on() && !LightShafts::OFF.on());
        assert!(
            Post {
                shafts: LightShafts::HAZE,
                ..Post::NONE
            }
            .past_white()
        );
    }

    #[test]
    fn outlines_come_after_the_resolve_and_before_the_depth_of_field() {
        let (_, chain) = steps(4, true, false, true, true, false, false);
        let kinds: Vec<_> = chain[..3].iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StepKind::Taa, StepKind::Outline, StepKind::DofDown]);
        assert_eq!((chain[1].source, chain[1].target), (RESOLVED, OUTLINED));
        assert!(chain[2..].iter().all(|s| s.source != RESOLVED), "{chain:?}");
        assert_eq!(chain[2].source, OUTLINED);
        assert_eq!(level(OUTLINED, 4), 0);
        let u = outline_uniforms(
            &Outline::INK,
            &Highlight::OFF,
            [0.0; 4],
            [128, 64],
            [100, 50],
            2.0,
        );
        assert_eq!(u.params[0], 3.0, "a point and a half at two texels a point");
        assert_eq!(u.color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(u.highlight[0], 0.0, "no highlight");
        assert!(Outline::INK.on() && !Outline::OFF.on());
        // A highlight alone: no depth line, its own two points wide.
        let u = outline_uniforms(
            &Outline::OFF,
            &Highlight::SELECTED,
            [0.25, 0.25, 0.5, 0.5],
            [128, 64],
            [100, 50],
            2.0,
        );
        assert_eq!((u.params[0], u.highlight[0]), (0.0, 4.0));
        // Its box out by the line's reach and a texel.
        assert_eq!(u.highlight_rect[0], 0.25 - 5.0 / 128.0);
        assert_eq!(u.highlight_rect[3], 0.5 + 5.0 / 64.0);
        assert_eq!(u.highlight[1], Highlight::SELECTED.hidden);
        assert!(Highlight::SELECTED.on() && !Highlight::OFF.on());
    }

    #[test]
    fn the_motion_blur_comes_after_the_depth_of_field_and_before_the_bloom() {
        let (_, chain) = steps(4, true, true, true, false, true, false);
        let kinds: Vec<_> = chain[..8].iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                StepKind::Taa,
                StepKind::DofDown,
                StepKind::DofGather,
                StepKind::Dof,
                StepKind::MotionStreak,
                StepKind::MotionTile,
                StepKind::MotionNear,
                StepKind::MotionBlur,
            ]
        );
        assert_eq!((chain[4].source, chain[4].target), (FOCUSED, STREAKS));
        assert_eq!((chain[5].source, chain[5].target), (STREAKS, TILED));
        assert_eq!((chain[6].source, chain[6].target), (TILED, NEARED));
        assert_eq!(
            (chain[7].source, chain[7].second, chain[7].target),
            (FOCUSED, Some(NEARED), STREAKED)
        );
        assert!(chain[8..].iter().all(|s| s.source != FOCUSED), "{chain:?}");
        assert_eq!(chain[8].source, STREAKED, "the bloom reads the blur");
        let meter = chain.iter().find(|s| s.kind == StepKind::Meter).unwrap();
        assert_eq!(meter.source, STREAKED);
        assert!(
            [STREAKED, STREAKS, TILED, NEARED]
                .iter()
                .all(|&t| level(t, 4) == 0)
        );
        // At 720 texels tall a film's streak reaches 21.6 texels, its tiles
        // 22 wide; a tall picture's is held to the widest tile.
        let film = MotionBlur::FILM;
        assert_eq!(film.tile(720), 22);
        assert_eq!(film.tile(4000), MOTION_TILE_MOST);
        assert_eq!(
            MotionBlur {
                most: 0.001,
                ..film
            }
            .tile(720),
            8
        );
        let u = motion_blur_uniforms(&film, [1280, 720], [1000, 700], true, [0.0; 16], [0.0; 16]);
        assert_eq!(u.params, [0.5, 21.0, 1.0, 21.0]);
        assert_eq!(tile_size([1280, 720]), [160, 90]);
        assert_eq!(tiles_used(21, [1000, 700], [1280, 720]), [48, 34]);
        assert!((u.tile[2] - 47.5 / 160.0).abs() < 1e-6);
        assert!(film.on() && !MotionBlur::OFF.on());
    }

    #[test]
    fn the_jitter_covers_the_pixel_within_eight_fills() {
        let all: Vec<[f32; 2]> = (0..8).map(jitter).collect();
        assert!(all.iter().flatten().all(|v| (-0.5..0.5).contains(v)));
        for (i, a) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|b| a != b), "{all:?}");
        }
        let mean = all
            .iter()
            .fold([0.0; 2], |m, j| [m[0] + j[0] / 8.0, m[1] + j[1] / 8.0]);
        assert!(mean.iter().all(|v| v.abs() < 0.1), "{mean:?}");
        assert_eq!(jitter(8), jitter(0));
    }

    #[test]
    fn an_accumulation_s_jitter_fills_the_pixel_evenly_however_many() {
        for count in [16u32, 64, 256] {
            // Each of a 4 x 4 grid of cells holds about its share.
            let mut cells = [0u32; 16];
            for n in 0..count {
                let j = sample_jitter(n);
                assert!(j.iter().all(|v| (-0.5..0.5).contains(v)), "{j:?}");
                let cell = |v: f32| (((v + 0.5) * 4.0) as usize).min(3);
                cells[cell(j[1]) * 4 + cell(j[0])] += 1;
            }
            let share = count / 16;
            assert!(
                cells.iter().all(|&c| c.abs_diff(share) <= share / 2 + 1),
                "{count}: {cells:?}"
            );
        }
        assert_ne!(sample_jitter(8), sample_jitter(0), "it does not repeat");
    }

    #[test]
    fn a_step_reads_only_the_texels_holding_the_picture() {
        let (_, chain) = steps(bloom_levels(64), false, false, false, false, false, false);
        let post = Post::GLOW;
        let u = uniforms(&chain[0], &post, [128, 64], [100, 50], false, None);
        assert_eq!(u.texel[0], 1.0 / 128.0);
        assert!((u.texel[2] - 99.5 / 128.0).abs() < 1e-6);
        assert_eq!(u.params[3], 1.0, "the first downsample thresholds");
        assert_eq!(level_used([100, 50], [128, 64], 2), [25, 13]);
        let last = uniforms(
            chain.last().unwrap(),
            &post,
            [128, 64],
            [100, 50],
            true,
            None,
        );
        assert_eq!(last.params[2], post.bloom);
        assert_eq!(
            last.bound[2], 1.0,
            "the last pass of a picture past white tonemaps"
        );
        assert!((last.bound[0] - 49.5 / 64.0).abs() < 1e-6);
    }
}
