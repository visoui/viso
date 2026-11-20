//! Screen-space ambient occlusion: how the creases and contacts of a
//! scene's surfaces keep the environment's light out.
//!
//! The view's depth is drawn at half the target's size by the depth
//! program; the occlusion program searches it for the horizons about every
//! texel's surface along a few slices of the view, and integrates the
//! cosine-weighted light between them about the surface's normal; a
//! depth-aware blur along each axis smooths the slices' noise without
//! crossing a silhouette. The mesh program scales the environment's light
//! — never the direct light — by the result at its pixel.

/// How strongly, and over what reach, a scene's surfaces occlude the
/// environment's light from each other.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmbientOcclusion {
    /// How much of the environment's light full occlusion takes away: `1.0`
    /// all of it, `0.0` none — and then no occlusion is drawn at all.
    pub strength: f32,
    /// How far, in world units, a surface reaches to occlude another: the
    /// size of a contact's shading. It is a size in the world, so it keeps
    /// as the camera moves.
    pub radius: f32,
    /// How far, in world units, a surface must stand in front of another
    /// to occlude it at least: surfaces closer together than this (a decal,
    /// layers of one wall) never shade each other.
    pub bias: f32,
    /// How many slices and steps along each its horizons are searched by.
    pub quality: AoQuality,
}

/// How finely ambient occlusion is searched for: slices of the view about
/// each texel, and steps each way along each. More cost more and show less
/// noise before the blur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AoQuality {
    /// One slice of four steps a side: eight taps.
    Low,
    /// Two slices of four: sixteen taps.
    #[default]
    Medium,
    /// Three slices of six: thirty-six taps.
    High,
    /// Four slices of eight: sixty-four taps, for stills.
    Ultra,
}

impl AoQuality {
    /// Its slices, and its steps each way along each.
    pub fn search(self) -> (u32, u32) {
        match self {
            AoQuality::Low => (1, 4),
            AoQuality::Medium => (2, 4),
            AoQuality::High => (3, 6),
            AoQuality::Ultra => (4, 8),
        }
    }
}

impl Default for AmbientOcclusion {
    fn default() -> AmbientOcclusion {
        AmbientOcclusion {
            strength: 0.7,
            radius: 0.5,
            bias: 0.02,
            quality: AoQuality::Medium,
        }
    }
}

impl AmbientOcclusion {
    /// No ambient occlusion.
    pub const NONE: AmbientOcclusion = AmbientOcclusion {
        strength: 0.0,
        radius: 0.0,
        bias: 0.0,
        quality: AoQuality::Medium,
    };
}

/// How much farther in front a surface must stand to occlude, per unit of
/// its distance from the camera, so grazing surfaces far away stay clean.
pub(crate) const BIAS_PER_DISTANCE: f32 = 0.002;

/// Light bounced once between a scene's surfaces: each surface lit, past
/// the environment, by the light of the surfaces about it as the fill
/// before drew them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gi {
    /// How much of the bounced light is added; `0.0` adds none, and then
    /// none is gathered at all.
    pub strength: f32,
    /// How far, in world units, light bounces from.
    pub radius: f32,
}

impl Default for Gi {
    fn default() -> Gi {
        Gi::NONE
    }
}

impl Gi {
    /// No bounced light.
    pub const NONE: Gi = Gi {
        strength: 0.0,
        radius: 0.0,
    };

    /// A bounce of a few metres, at full strength.
    pub const NEAR: Gi = Gi {
        strength: 1.0,
        radius: 3.0,
    };
}

/// Reflections found on the screen: each surface's mirror ray marched
/// through the view's depth, at the ambient occlusion's size, and what it
/// meets looked up where the fill before drew it, so a glossy floor shows
/// what stands on it rather than the sky. Where a ray leaves the view or
/// meets nothing, and as a surface roughens toward `roughness`, the
/// environment's reflection stands in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenReflections {
    /// How much of what the rays find stands in for the environment's
    /// reflection: `1.0` all of it, `0.0` none, and then none is marched.
    pub strength: f32,
    /// How far a ray reaches, in world units.
    pub reach: f32,
    /// How far behind a surface a ray may pass and still meet it, in world
    /// units: thicker finds thin things' backs, thinner keeps rays from
    /// meeting what they pass behind.
    pub thickness: f32,
    /// The most steps of a ray's march, at most
    /// [`SSR_STEPS`](viso_gpu::scene::SSR_STEPS): each across a cell of the
    /// view's depth or of one of its coarser levels of the nearest surface,
    /// so a ray over empty space covers it in a few.
    pub steps: u32,
    /// The roughness past which a surface keeps the environment's
    /// reflection alone; from half of it the screen's fades into it.
    pub roughness: f32,
}

impl Default for ScreenReflections {
    fn default() -> ScreenReflections {
        ScreenReflections::NONE
    }
}

impl ScreenReflections {
    /// No reflections found on the screen.
    pub const NONE: ScreenReflections = ScreenReflections {
        strength: 0.0,
        reach: 12.0,
        thickness: 0.3,
        steps: 16,
        roughness: 0.4,
    };

    /// Reflections a dozen metres long, at full strength.
    pub const ON: ScreenReflections = ScreenReflections {
        strength: 1.0,
        ..ScreenReflections::NONE
    };

    /// Whether any are marched.
    pub fn on(&self) -> bool {
        self.strength > 0.0 && self.steps > 0 && self.reach > 0.0 && self.roughness > 0.0
    }
}
