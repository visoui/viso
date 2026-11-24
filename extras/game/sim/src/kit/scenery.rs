//! What the world looks like past its bodies: water, grass, mist, the sky,
//! the light's reach (reflections, bounce, shafts, exposure), the GPU
//! effects entities give off and the finish of their surfaces. The Kit's
//! Presentation commands set it; the viewport draws it.

use alloc::vec::Vec;

use viso_behavior::native::NativeError;
use viso_math::Vec3;

use super::{Effect, Finish};
use crate::world::{EntityId, GameWorld};

/// The most mist volumes a stage holds; past them the oldest goes.
pub const MAX_MIST: usize = 8;

/// The most entities that part the grass where they stand.
pub const MAX_TRAMPLERS: usize = 8;

/// The most GPU effects a stage holds.
pub const MAX_EFFECTS: usize = 256;

/// Open water at `level` metres, from glassy (`swell` 0) to an open sea
/// (`swell` 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageWater {
    pub level: f32,
    pub swell: f32,
}

/// Grass grown on the terrain where its splat `layer` covers it, `density`
/// blades a square metre at most, each `height` metres tall.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageGrass {
    pub layer: u8,
    pub density: f32,
    pub height: f32,
}

/// A box of mist about `centre`, `half` its half extents, at `density`
/// per metre, in linear RGB `color`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageMist {
    pub centre: Vec3,
    pub half: Vec3,
    pub density: f32,
    pub color: [f32; 3],
}

/// A physical sky with the sun toward `sun` (a unit vector up from the
/// ground) and `stars` from 0 to 1 once it sets; it lights the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageSky {
    pub sun: Vec3,
    pub stars: f32,
}

/// A GPU effect an entity gives off where it is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageEffect {
    pub on: EntityId,
    pub effect: Effect,
    /// Where its entity is drawn, once a frame found it.
    pub at: Option<Vec3>,
    /// The stage clock it started at, for its particles to age from.
    pub started: f64,
}

/// What the world looks like past its bodies.
#[derive(Debug, Clone, Default)]
pub struct Scenery {
    water: Option<StageWater>,
    grass: Option<StageGrass>,
    tramplers: Vec<EntityId>,
    /// Where the tramplers stand, as last drawn.
    trampled: Vec<Vec3>,
    mist: Vec<StageMist>,
    sky: Option<StageSky>,
    reflections: f32,
    bounce: f32,
    shafts: f32,
    auto_exposure: bool,
    /// The point lights of these entities cast shadows.
    casting: Vec<EntityId>,
    effects: Vec<StageEffect>,
    /// Each entity's finish, by entity; any other is plain.
    finishes: Vec<(EntityId, Finish)>,
    /// Seconds of frames drawn, which water, wind and effects run by.
    clock: f64,
    /// Counts the changes to what it draws, past what follows an entity.
    revision: u64,
}

fn finite(v: f64, what: &str) -> Result<f32, NativeError> {
    if v.is_finite() {
        Ok(v as f32)
    } else {
        Err(NativeError::new(alloc::format!("{what} is finite")))
    }
}

fn amount(v: f64, what: &str) -> Result<f32, NativeError> {
    if v.is_finite() && (0.0..=1.0).contains(&v) {
        Ok(v as f32)
    } else {
        Err(NativeError::new(alloc::format!(
            "{what} is from 0 to 1, not {v}"
        )))
    }
}

fn finite_vec(v: Vec3, what: &str) -> Result<Vec3, NativeError> {
    if v.to_array().iter().all(|c| c.is_finite()) {
        Ok(v)
    } else {
        Err(NativeError::new(alloc::format!("{what} is finite")))
    }
}

impl Scenery {
    pub fn water(&self) -> Option<StageWater> {
        self.water
    }

    pub fn set_water(&mut self, level: f64, swell: f64) -> Result<(), NativeError> {
        self.revision += 1;
        self.water = Some(StageWater {
            level: finite(level, "the water's level")?,
            swell: amount(swell, "the water's swell")?,
        });
        Ok(())
    }

    pub fn clear_water(&mut self) {
        self.revision += 1;
        self.water = None;
    }

    pub fn grass(&self) -> Option<StageGrass> {
        self.grass
    }

    pub fn set_grass(&mut self, layer: i64, density: f64, height: f64) -> Result<(), NativeError> {
        self.revision += 1;
        if !(0..4).contains(&layer) {
            return Err(NativeError::new(alloc::format!(
                "grass grows on a terrain layer from 0 to 3, not {layer}"
            )));
        }
        if !(density.is_finite() && density > 0.0 && density <= 400.0) {
            return Err(NativeError::new(
                "grass grows from more than 0 to 400 blades a square metre",
            ));
        }
        if !(height.is_finite() && height > 0.0 && height <= 4.0) {
            return Err(NativeError::new(
                "a blade is more than 0 and at most 4 m tall",
            ));
        }
        self.grass = Some(StageGrass {
            layer: layer as u8,
            density: density as f32,
            height: height as f32,
        });
        Ok(())
    }

    pub fn clear_grass(&mut self) {
        self.revision += 1;
        self.grass = None;
    }

    /// Has `id` part the grass where it stands; the oldest past
    /// [`MAX_TRAMPLERS`] no longer does.
    pub fn trample(&mut self, id: EntityId) {
        self.revision += 1;
        if self.tramplers.contains(&id) {
            return;
        }
        if self.tramplers.len() == MAX_TRAMPLERS {
            self.tramplers.remove(0);
        }
        self.tramplers.push(id);
    }

    pub fn untrample(&mut self, id: EntityId) {
        self.revision += 1;
        self.tramplers.retain(|&e| e != id);
    }

    /// Where the entities parting the grass stand, as last drawn.
    pub fn trampled(&self) -> &[Vec3] {
        &self.trampled
    }

    pub fn mist(&self) -> &[StageMist] {
        &self.mist
    }

    pub fn add_mist(
        &mut self,
        centre: Vec3,
        half: Vec3,
        density: f64,
        color: Vec3,
    ) -> Result<(), NativeError> {
        self.revision += 1;
        let centre = finite_vec(centre, "a mist's centre")?;
        let half = finite_vec(half, "a mist's half extents")?;
        if half.to_array().iter().any(|&h| h <= 0.0) {
            return Err(NativeError::new("a mist's half extents are positive"));
        }
        if !(density.is_finite() && density >= 0.0) {
            return Err(NativeError::new(
                "a mist's density is finite and not negative",
            ));
        }
        let color = color.to_array();
        if !color.iter().all(|c| c.is_finite() && *c >= 0.0) {
            return Err(NativeError::new(
                "a mist's color is finite and not negative",
            ));
        }
        if self.mist.len() == MAX_MIST {
            self.mist.remove(0);
        }
        self.mist.push(StageMist {
            centre,
            half,
            density: density as f32,
            color,
        });
        Ok(())
    }

    pub fn clear_mist(&mut self) {
        self.revision += 1;
        self.mist.clear();
    }

    pub fn sky(&self) -> Option<StageSky> {
        self.sky
    }

    pub fn set_sky(&mut self, sun: Vec3, stars: f64) -> Result<(), NativeError> {
        self.revision += 1;
        let sun = finite_vec(sun, "the sun's direction")?;
        let length = sun.length();
        if length < 1e-6 {
            return Err(NativeError::new("the sun's direction is not zero"));
        }
        self.sky = Some(StageSky {
            sun: sun / length,
            stars: amount(stars, "the stars")?,
        });
        Ok(())
    }

    pub fn clear_sky(&mut self) {
        self.revision += 1;
        self.sky = None;
    }

    /// How strongly the screen's reflections show on smooth surfaces, from
    /// 0 (none) to 1.
    pub fn reflections(&self) -> f32 {
        self.reflections
    }

    pub fn set_reflections(&mut self, strength: f64) -> Result<(), NativeError> {
        self.revision += 1;
        self.reflections = amount(strength, "the reflections' strength")?;
        Ok(())
    }

    /// How strongly light bounces off what it lands on, from 0 to 1.
    pub fn bounce(&self) -> f32 {
        self.bounce
    }

    pub fn set_bounce(&mut self, strength: f64) -> Result<(), NativeError> {
        self.revision += 1;
        self.bounce = amount(strength, "the bounce light's strength")?;
        Ok(())
    }

    /// How strongly the light shows through the air (sun shafts, the mist
    /// lit), from 0 to 1.
    pub fn shafts(&self) -> f32 {
        self.shafts
    }

    pub fn set_shafts(&mut self, strength: f64) -> Result<(), NativeError> {
        self.revision += 1;
        self.shafts = amount(strength, "the shafts' strength")?;
        Ok(())
    }

    /// Whether the picture's exposure follows its brightness, as an eye's
    /// does.
    pub fn auto_exposure(&self) -> bool {
        self.auto_exposure
    }

    pub fn set_auto_exposure(&mut self, on: bool) {
        self.revision += 1;
        self.auto_exposure = on;
    }

    /// Whether the point light on `id` casts shadows.
    pub fn casts(&self, id: EntityId) -> bool {
        self.casting.contains(&id)
    }

    pub fn set_casting(&mut self, id: EntityId, on: bool) {
        self.revision += 1;
        self.casting.retain(|&e| e != id);
        if on {
            self.casting.push(id);
        }
    }

    pub fn effects(&self) -> impl Iterator<Item = &StageEffect> {
        self.effects.iter().filter(|e| e.at.is_some())
    }

    /// Has `id` give off `effect` where it is drawn, in place of one it
    /// gave off; past [`MAX_EFFECTS`] the oldest stops.
    pub fn set_effect(&mut self, id: EntityId, effect: Effect) {
        self.revision += 1;
        if let Some(e) = self.effects.iter_mut().find(|e| e.on == id) {
            if e.effect != effect {
                e.effect = effect;
                e.started = self.clock;
            }
            return;
        }
        if self.effects.len() == MAX_EFFECTS {
            self.effects.remove(0);
        }
        self.effects.push(StageEffect {
            on: id,
            effect,
            at: None,
            started: self.clock,
        });
    }

    pub fn stop_effect(&mut self, id: EntityId) {
        self.revision += 1;
        self.effects.retain(|e| e.on != id);
    }

    /// The finish of `id`'s surface.
    pub fn finish(&self, id: EntityId) -> Finish {
        self.finishes
            .iter()
            .find(|(e, _)| *e == id)
            .map_or(Finish::Plain, |&(_, f)| f)
    }

    /// Whether any entity has a finish but plain.
    pub fn has_finishes(&self) -> bool {
        !self.finishes.is_empty()
    }

    pub fn set_finish(&mut self, id: EntityId, finish: Finish) {
        self.revision += 1;
        self.finishes.retain(|(e, _)| *e != id);
        if finish != Finish::Plain {
            self.finishes.push((id, finish));
        }
    }

    /// Counts the changes to what it draws but where what follows an
    /// entity is.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Seconds of frames drawn.
    pub fn clock(&self) -> f64 {
        self.clock
    }

    /// Whether anything it draws moves of itself frame to frame.
    pub fn animates(&self) -> bool {
        self.water.is_some() || self.grass.is_some() || !self.effects.is_empty()
    }

    /// Advances its clock by `dt` and places what follows an entity where
    /// the entity is drawn; what follows an entity gone goes with it.
    pub(crate) fn end_frame(&mut self, dt: f32, world: &GameWorld, alpha: f32) {
        self.clock += f64::from(dt);
        self.effects
            .retain_mut(|e| match world.interpolated(e.on, alpha) {
                Some(at) => {
                    e.at = Some(at);
                    true
                }
                None => false,
            });
        self.tramplers
            .retain(|&e| world.interpolated(e, alpha).is_some());
        self.trampled.clear();
        self.trampled.extend(
            self.tramplers
                .iter()
                .filter_map(|&e| world.interpolated(e, alpha)),
        );
        self.casting
            .retain(|&e| world.interpolated(e, alpha).is_some());
        self.finishes
            .retain(|&(e, _)| world.interpolated(e, alpha).is_some());
    }
}
