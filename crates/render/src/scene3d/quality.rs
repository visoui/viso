//! Quality tiers, and a governor that moves a scene between them, and its
//! rendering scale within one, by what its frames cost.
//!
//! A tier sets how a frame's costly effects are made (its shadow maps'
//! size, ambient occlusion's search, the screen's reflections' march,
//! bounced light, the meshes' levels of detail, the scale it renders at),
//! not whether the scene has them: a frame without reflections gets none
//! at any tier. The governor reads the time each frame's work took (its
//! CPU fill and GPU time, not the presented interval, which a display's
//! refresh holds at its period), and over a rolling window of frames
//! steers their 90th percentile under a budget: first by the rendering
//! scale, whose cost goes with its pixels, then by the tier, waiting after
//! each step for frames that show it, and moving up again only well under
//! the budget so it does not swing.

use super::{AoQuality, Gi, SceneFrame};

/// How finely a scene's costly effects are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Quality {
    /// Half the shadow maps' size, the least ambient occlusion search, no
    /// screen reflections, bounced light, depth of field or motion blur,
    /// coarse levels of detail, and seven tenths of the pixels across.
    Low,
    /// The default shadow maps, the least ambient occlusion search, a short
    /// reflection march, no bounced light, and 0.85 of the pixels across.
    Medium,
    /// What a frame asks for: every effect as set, all of its pixels.
    #[default]
    High,
    /// Twice the shadow maps' size, the finest ambient occlusion search, a
    /// longer reflection march and levels of detail within half a pixel.
    Ultra,
}

impl Quality {
    /// Every tier, the lowest first.
    pub const ALL: [Quality; 4] = [Quality::Low, Quality::Medium, Quality::High, Quality::Ultra];

    /// The tier below, if any.
    pub fn lower(self) -> Option<Quality> {
        Quality::ALL.get((self as usize).checked_sub(1)?).copied()
    }

    /// The tier above, if any.
    pub fn higher(self) -> Option<Quality> {
        Quality::ALL.get(self as usize + 1).copied()
    }

    /// The share of its pixels across a frame renders at.
    pub fn render_scale(self) -> f32 {
        match self {
            Quality::Low => 0.7,
            Quality::Medium => 0.85,
            Quality::High | Quality::Ultra => 1.0,
        }
    }

    /// Sets how `frame`'s costly effects are made to this tier's, leaving
    /// which it has, its look and its lights as they are. [`High`] keeps
    /// the frame as set, but for its rendering scale and levels of detail
    /// (all of its pixels, within a pixel).
    ///
    /// [`High`]: Quality::High
    pub fn apply(self, frame: &mut SceneFrame) {
        let lighting = &mut frame.lighting;
        let shadows = &mut lighting.shadows;
        match self {
            Quality::Low => shadows.resolution = (shadows.resolution / 2).max(256),
            Quality::Ultra => shadows.resolution = (shadows.resolution * 2).min(4096),
            Quality::Medium | Quality::High => {}
        }
        lighting.occlusion.quality = match self {
            Quality::Low | Quality::Medium => AoQuality::Low,
            Quality::High => lighting.occlusion.quality,
            Quality::Ultra => AoQuality::High.max_with(lighting.occlusion.quality),
        };
        let reflections = &mut lighting.screen_reflections;
        reflections.steps = match self {
            Quality::Low => 0,
            Quality::Medium => reflections.steps.min(12),
            Quality::High => reflections.steps,
            Quality::Ultra => reflections.steps.max(32),
        };
        if self <= Quality::Medium {
            lighting.gi = Gi::NONE;
        }
        if self == Quality::Low {
            frame.post.focus = super::DepthOfField::OFF;
            frame.post.motion_blur = super::MotionBlur::OFF;
        }
        frame.lod_pixels = match self {
            Quality::Low => 4.0,
            Quality::Medium => 2.0,
            Quality::High => 1.0,
            Quality::Ultra => 0.5,
        };
        frame.render_scale = self.render_scale();
    }
}

impl AoQuality {
    /// The finer of `self` and `other`.
    fn max_with(self, other: AoQuality) -> AoQuality {
        let rank = |q: AoQuality| q.search().0 * 100 + q.search().1;
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// How many frames' times the governor weighs.
const WINDOW: usize = 60;

/// How many it waits for after a step before it weighs them.
const SETTLE: usize = 30;

/// The least rendering scale the governor goes to within a tier before it
/// lowers the tier.
const LEAST_SCALE: f32 = 0.6;

/// Moves a scene between [`Quality`] tiers, and its rendering scale within
/// one, to keep the 90th percentile of its frames' work under a budget.
#[derive(Debug, Clone)]
pub struct QualityGovernor {
    budget: f32,
    quality: Quality,
    /// Within the tier, the share of its rendering scale.
    scale: f32,
    times: [f32; WINDOW],
    len: usize,
    at: usize,
    /// Frames until it weighs them again.
    settle: usize,
}

impl QualityGovernor {
    /// A governor keeping frames' work under `budget_ms` milliseconds,
    /// starting at `quality`.
    pub fn new(budget_ms: f32, quality: Quality) -> QualityGovernor {
        QualityGovernor {
            budget: budget_ms.max(0.1),
            quality,
            scale: 1.0,
            times: [0.0; WINDOW],
            len: 0,
            at: 0,
            settle: 0,
        }
    }

    /// The tier it holds.
    pub fn quality(&self) -> Quality {
        self.quality
    }

    /// The scale frames render at: the tier's, by its share within it.
    pub fn render_scale(&self) -> f32 {
        self.quality.render_scale() * self.scale
    }

    /// The 90th percentile of the frames' work it weighs, in milliseconds;
    /// `None` until it has a window of them.
    pub fn p90(&self) -> Option<f32> {
        if self.len < WINDOW {
            return None;
        }
        let mut sorted = self.times;
        sorted.sort_unstable_by(f32::total_cmp);
        Some(sorted[WINDOW * 9 / 10])
    }

    /// Sets `frame` to the tier it holds and its rendering scale.
    pub fn apply(&self, frame: &mut SceneFrame) {
        self.quality.apply(frame);
        frame.render_scale = self.render_scale();
    }

    /// Moves to tier `to`, rendering as many pixels as before where its
    /// scale allows.
    fn step_to(&mut self, to: Quality) {
        let scale = self.render_scale();
        self.quality = to;
        self.scale = (scale / to.render_scale()).clamp(LEAST_SCALE, 1.0);
    }

    /// Weighs a frame whose work took `work_ms` milliseconds, stepping when
    /// the window's 90th percentile is over the budget, or well under it;
    /// whether it stepped.
    pub fn record(&mut self, work_ms: f32) -> bool {
        if self.settle > 0 {
            self.settle -= 1;
            return false;
        }
        self.times[self.at] = work_ms.max(0.0);
        self.at = (self.at + 1) % WINDOW;
        self.len = (self.len + 1).min(WINDOW);
        let Some(p90) = self.p90() else {
            return false;
        };
        // A frame's cost goes with its pixels, the scale's square: the
        // scale that would bring it to the budget.
        let fit = (self.budget / p90.max(1e-3)).sqrt();
        let stepped = if p90 > self.budget {
            if self.scale > LEAST_SCALE {
                self.scale = (self.scale * fit.min(0.95)).max(LEAST_SCALE);
                true
            } else if let Some(lower) = self.quality.lower() {
                self.step_to(lower);
                true
            } else {
                false
            }
        } else if p90 < self.budget * 0.7 {
            if self.scale < 1.0 {
                self.scale = (self.scale * (fit * 0.9).max(1.05)).min(1.0);
                true
            } else if p90 < self.budget * 0.5
                && let Some(higher) = self.quality.higher()
            {
                self.step_to(higher);
                true
            } else {
                false
            }
        } else {
            false
        };
        if stepped {
            self.len = 0;
            self.settle = SETTLE;
        }
        stepped
    }
}

#[cfg(test)]
mod tests;
