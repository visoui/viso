//! What a stage's scenery draws as: its water, wind, grass, mist, sky and
//! the light's reach set on the frame, the GPU effects its entities give
//! off, and the materials their finishes draw in.

use std::sync::Arc;

use viso_game::kit::{
    Effect, Finish, MAX_TRAMPLERS, Scenery, StageEffect, StageGrass, StageMist, StageWater,
};
use viso_game::level::HeightTile;
use viso_render::scene3d::{
    AutoExposure, FogVolume, Gi, Grass, GrassField, LightShafts, Lighting, Material, MaterialId,
    ParticleEmitter, Particles, SceneFrame, ScreenReflections, Sky, Water, Wave, Wind,
};
use viso_ui::SceneLook;

use crate::scene::Models;

/// The finishes but plain, in the order [`Finishes`] holds their materials.
const FINISHES: [Finish; 5] = [
    Finish::Matte,
    Finish::Glass,
    Finish::Metal,
    Finish::CarPaint,
    Finish::Glow,
];

/// The GPU effects, in the order [`Looks`] holds their particle looks.
const EFFECTS: [Effect; 4] = [Effect::Smoke, Effect::Fire, Effect::Sparks, Effect::Dust];

/// The most grass samples across or down a field; a wider world takes
/// coarser samples.
const GRASS_SAMPLES: u32 = 1024;

/// The material `finish` draws in; `None` for plain.
pub(crate) fn material_of(finish: Finish) -> Option<Material> {
    Some(match finish {
        Finish::Plain => return None,
        Finish::Matte => Material::MATTE,
        Finish::Glass => Material::glass([1.0, 1.0, 1.0]),
        Finish::Metal => Material {
            metallic: 1.0,
            roughness: 0.18,
            ..Material::default()
        },
        Finish::CarPaint => Material::car_paint([1.0, 1.0, 1.0]),
        Finish::Glow => Material {
            emissive: [4.0, 4.0, 4.0],
            ..Material::default()
        },
    })
}

/// The particle look `effect` draws in.
fn particles_of(effect: Effect) -> Particles {
    match effect {
        Effect::Smoke => Particles::smoke(),
        Effect::Fire => Particles::fire(),
        Effect::Sparks => Particles::sparks(),
        Effect::Dust => Particles::dust(),
    }
}

/// What the renderer made of the looks a fill draws with, asked for once
/// a fill: the finishes' materials and the effects' particle looks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Looks {
    finishes: [Option<MaterialId>; FINISHES.len()],
    effects: [Option<MaterialId>; EFFECTS.len()],
}

impl Looks {
    /// Asks `models` for the looks `scenery` draws with, and none other.
    pub(crate) fn ask(scenery: &Scenery, models: Option<&mut Models<'_, '_>>) -> Looks {
        let mut looks = Looks::default();
        let Some(m) = models else {
            return looks;
        };
        if scenery.has_finishes() {
            for (k, &finish) in FINISHES.iter().enumerate() {
                if let Some(material) = material_of(finish) {
                    looks.finishes[k] = m.models.look(&SceneLook::Material(material));
                }
            }
        }
        for (k, &effect) in EFFECTS.iter().enumerate() {
            if scenery.effects().any(|e| e.effect == effect) {
                looks.effects[k] = m.models.look(&SceneLook::Particles(particles_of(effect)));
            }
        }
        looks
    }

    /// The material `finish` draws in, once made; `None` for plain.
    pub(crate) fn finish(&self, finish: Finish) -> Option<MaterialId> {
        let k = FINISHES.iter().position(|&f| f == finish)?;
        self.finishes[k]
    }

    fn effect(&self, effect: Effect) -> Option<MaterialId> {
        let k = EFFECTS.iter().position(|&e| e == effect)?;
        self.effects[k]
    }
}

/// The water `water` draws as, `time` seconds into its waves: its swell
/// between a calm pond's and an open sea's.
fn water_of(water: StageWater, time: f64) -> Water {
    let (calm, sea, t) = (Water::CALM, Water::OCEAN, water.swell);
    let mix = |a: f32, b: f32| a + (b - a) * t;
    let swell = core::array::from_fn(|k| {
        let (a, b) = (calm.swell[k], sea.swell[k]);
        let pick = if t < 0.5 { a } else { b };
        Wave {
            direction: pick.direction,
            length: mix(a.length, b.length),
            height: mix(a.height, b.height),
            sharpness: mix(a.sharpness, b.sharpness),
        }
    });
    Water {
        level: water.level,
        swell,
        ripples: mix(calm.ripples, sea.ripples),
        ripple_length: mix(calm.ripple_length, sea.ripple_length),
        foam: mix(calm.foam, sea.foam),
        caustics: mix(calm.caustics, sea.caustics),
        reach: mix(calm.reach, sea.reach),
        reflection_reach: mix(calm.reflection_reach, sea.reflection_reach),
        time,
        ..calm
    }
}

/// The wind grass, rivers and smoke sway in: the stage's wind across the
/// ground, `time` seconds in. A still stage keeps a breeze's direction.
fn wind_of(wind: [f32; 3], time: f64) -> Wind {
    let [x, _, z] = wind;
    let across = x.hypot(z);
    Wind {
        direction: if across > 1e-4 {
            [x / across, z / across]
        } else {
            Wind::BREEZE.direction
        },
        // A breeze's strength at 3 m/s, a gale's past it.
        strength: (across / 10.0).min(1.5),
        time,
        ..Wind::BREEZE
    }
}

fn mist_of(mist: &StageMist) -> FogVolume {
    FogVolume {
        density: mist.density,
        color: mist.color,
        noise: 0.35,
        ..FogVolume::mist(mist.centre, mist.half)
    }
}

/// The grass field of the terrain `tiles` hold: their ground's height and
/// how much their splat `layer` covers it, sampled over the box they span.
fn grass_field(tiles: &[&HeightTile], layer: u8) -> Option<GrassField> {
    let first = tiles.first()?;
    let (mut lo, mut hi) = (first.origin, first.origin);
    let mut cell = f32::INFINITY;
    for t in tiles {
        let end = [
            t.origin[0] + t.spacing * (t.columns.max(1) - 1) as f32,
            t.origin[1] + t.spacing * (t.rows.max(1) - 1) as f32,
        ];
        lo = [lo[0].min(t.origin[0]), lo[1].min(t.origin[1])];
        hi = [hi[0].max(end[0]), hi[1].max(end[1])];
        cell = cell.min(t.spacing);
    }
    let span = [hi[0] - lo[0], hi[1] - lo[1]];
    if !(span[0] > 0.0 && span[1] > 0.0 && cell > 0.0) {
        return None;
    }
    let cell = cell.max(span[0].max(span[1]) / (GRASS_SAMPLES - 1) as f32);
    let columns = (span[0] / cell).ceil() as u32 + 1;
    let rows = (span[1] / cell).ceil() as u32 + 1;
    let n = (columns * rows) as usize;
    let (mut ground, mut cover) = (vec![0.0; n], vec![0u8; n]);
    for r in 0..rows {
        for c in 0..columns {
            let (x, z) = (lo[0] + c as f32 * cell, lo[1] + r as f32 * cell);
            if let Some((h, k)) = tiles.iter().find_map(|t| sample(t, x, z, layer)) {
                let at = (r * columns + c) as usize;
                ground[at] = h;
                cover[at] = k;
            }
        }
    }
    Some(GrassField {
        origin: lo,
        cell,
        columns,
        rows,
        ground,
        cover,
        flowers: Vec::new(),
    })
}

/// The height of `tile`'s ground at `(x, z)` and its splat `layer`'s
/// weight there, bilinear; `None` off it.
fn sample(tile: &HeightTile, x: f32, z: f32, layer: u8) -> Option<(f32, u8)> {
    let (cols, rows) = (tile.columns as usize, tile.rows as usize);
    if cols < 2 || rows < 2 || tile.heights.len() < cols * rows {
        return None;
    }
    let u = (x - tile.origin[0]) / tile.spacing;
    let v = (z - tile.origin[1]) / tile.spacing;
    let (umax, vmax) = ((cols - 1) as f32, (rows - 1) as f32);
    if !(0.0..=umax).contains(&u) || !(0.0..=vmax).contains(&v) {
        return None;
    }
    let (c, r) = ((u as usize).min(cols - 2), (v as usize).min(rows - 2));
    let (fu, fv) = (u - c as f32, v - r as f32);
    let at = |cc: usize, rr: usize| rr * cols + cc;
    let lerp4 = |a: f32, b: f32, cc: f32, d: f32| {
        let top = a + (b - a) * fu;
        let bottom = cc + (d - cc) * fu;
        top + (bottom - top) * fv
    };
    let h = |cc, rr| tile.heights[at(cc, rr)];
    let height = lerp4(h(c, r), h(c + 1, r), h(c, r + 1), h(c + 1, r + 1));
    let w = |cc, rr| {
        tile.splat
            .get(at(cc, rr))
            .map_or(0.0, |s| f32::from(s[usize::from(layer)]))
    };
    let weight = lerp4(w(c, r), w(c + 1, r), w(c, r + 1), w(c + 1, r + 1));
    Some((height, weight.round().clamp(0.0, 255.0) as u8))
}

/// The grass a stage grows, kept while the terrain and its settings hold.
#[derive(Debug, Default)]
pub(crate) struct GrassCache {
    /// The settings and the terrain's cells it was grown for.
    key: Option<(u8, Vec<u64>)>,
    field: Option<Arc<GrassField>>,
}

impl GrassCache {
    /// The field `grass` grows on over `tiles` (named by their cells'
    /// hashes, `cells`), grown again only when either changed.
    fn field(
        &mut self,
        grass: StageGrass,
        cells: Vec<u64>,
        tiles: &[&HeightTile],
    ) -> Option<Arc<GrassField>> {
        let key = (grass.layer, cells);
        if self.key.as_ref() != Some(&key) {
            self.field = grass_field(tiles, grass.layer).map(Arc::new);
            self.key = Some(key);
        }
        self.field.clone()
    }
}

/// Sets on `frame` what `scenery` draws as, `flat` for a flat view (which
/// draws none of it), the static cells' terrain from `world`, and pushes
/// the effects its entities give off in `looks`.
pub(crate) fn apply(
    frame: &mut SceneFrame,
    scenery: &Scenery,
    wind: [f32; 3],
    flat: bool,
    world: &viso_game::GameWorld,
    grass: &mut GrassCache,
    looks: &Looks,
) {
    let time = scenery.clock();
    frame.wind = wind_of(wind, time);
    frame.water = None;
    frame.grass = None;
    frame.fog_volumes.clear();
    frame.sky = None;
    if flat {
        return;
    }
    frame.water = scenery.water().map(|w| water_of(w, time));
    if let Some(g) = scenery.grass() {
        let cells = world.static_cells();
        let tiles: Vec<&HeightTile> = cells
            .iter()
            .filter_map(|(_, _, data)| data.as_deref())
            .flat_map(|data| data.terrain.iter())
            .collect();
        let hashes = cells.iter().map(|(_, hash, _)| *hash).collect();
        if let Some(field) = grass.field(g, hashes, &tiles) {
            let mut drawn = Grass::new(field);
            drawn.density = g.density;
            drawn.height = g.height;
            for (k, at) in scenery.trampled().iter().take(MAX_TRAMPLERS).enumerate() {
                drawn.trample[k] = [at.x, at.y, at.z, 0.6];
            }
            frame.grass = Some(drawn);
        }
    }
    frame.fog_volumes.extend(scenery.mist().iter().map(mist_of));
    // Lit froxel by froxel: its cost follows the picture's cells, not its
    // pixels times its steps, however many lamps and volumes light it.
    let shafts = scenery.shafts();
    frame.post.shafts = if shafts > 0.0 || !frame.fog_volumes.is_empty() {
        LightShafts {
            strength: shafts.max(0.35),
            froxels: true,
            ..LightShafts::HAZE
        }
    } else {
        LightShafts::OFF
    };
    frame.post.exposure = if scenery.auto_exposure() {
        AutoExposure::EYE
    } else {
        AutoExposure::OFF
    };
    let lighting = &mut frame.lighting;
    lighting.screen_reflections = match scenery.reflections() {
        r if r > 0.0 => ScreenReflections {
            strength: r,
            ..ScreenReflections::ON
        },
        _ => ScreenReflections::NONE,
    };
    lighting.gi = match scenery.bounce() {
        b if b > 0.0 => Gi {
            strength: b,
            ..Gi::NEAR
        },
        _ => Gi::NONE,
    };
    if let Some(s) = scenery.sky() {
        let sky = Sky {
            sun: s.sun,
            stars: s.stars,
            ..Sky::default()
        };
        let lit = Lighting::sunlit(&sky);
        lighting.direction = lit.direction;
        lighting.color = lit.color;
        frame.sky = Some(sky);
    }
    for e in scenery.effects() {
        push_effect(frame, e, looks, time);
    }
}

fn push_effect(frame: &mut SceneFrame, e: &StageEffect, looks: &Looks, time: f64) {
    let (Some(look), Some(at)) = (looks.effect(e.effect), e.at) else {
        return;
    };
    frame.push_particles(ParticleEmitter {
        seed: e.on.index(),
        ..ParticleEmitter::new(look, at, time - e.started)
    });
}
