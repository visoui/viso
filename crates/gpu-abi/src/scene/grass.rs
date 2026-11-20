//! Grass as the CPU raster draws it: tiles of blades grown in the vertex
//! stage from a template of [`GRASS_BLADES`] squared blades, each blade's
//! place, height, lean and whether it flowers hashed from its cell, its
//! ground and cover read from the tile's raster samples, bent by the frame's
//! wind and pushed aside where something tramples it; then lit as a thin
//! two-sided surface. Every backend's programs compute these expressions, in
//! the same order.

use core::f32::consts::TAU;

use super::post::sun_reach;
use super::shade::{cluster_entry, cluster_span, fog_amount, light_texel, pack_depth, rect_lit};
use super::{
    FrameUniforms, GRASS_BLADES, GrassUniforms, MeshFragment, SceneInstance, SceneTextures,
    cluster_of, cross, dot, length, normalize, scale, sub, tonemap,
};

/// What the finest level's blade cells' integer coordinates are offset by,
/// so they are never negative: a power of two.
const CELL_OFFSET: i32 = 1 << 22;

/// The share of a blade's rank under its keep over which it grows in,
/// against its keep: blades thin out by shrinking, not popping.
const GROW_BAND: f32 = 0.25;

/// The part of the grass's reach over which it fades out.
const REACH_BAND: f32 = 0.2;

/// How far blades widen with distance past the near radius: their width
/// times the distance over it to this power.
const WIDEN: f32 = 0.75;

/// How far a blade's shading normal is turned up, toward the sward's.
const UPWARD: f32 = 0.7;

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// One round of the blades' integer hash.
#[inline]
fn grass_mix(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(2_146_121_005);
    h ^= h >> 15;
    h = h.wrapping_mul(2_221_713_035);
    h ^= h >> 16;
    h
}

/// The hash of blade cell `x`, `z` (offset by [`CELL_OFFSET`]) of `level`.
#[inline]
fn grass_hash(x: u32, z: u32, level: u32) -> u32 {
    grass_mix(
        x.wrapping_mul(2_376_512_323)
            ^ z.wrapping_mul(3_625_334_849)
            ^ level.wrapping_mul(3_407_524_639),
    )
}

/// `h`'s low 16 bits over `65536`, in `[0, 1)`.
#[inline]
fn low16(h: u32) -> f32 {
    (h & 65535) as f32 / 65536.0
}

/// A grass tile's instance: the world `x` and `z` of its corner, its side,
/// its level (its side is the finest's times two to it), and its raster
/// sampled on a 3 × 3 grid over it, row by row from its corner along `x`:
/// the ground's height, how much grass grows (`0.0` to `1.0`) and how much
/// of it flowers, the last two to 8 bits.
pub fn grass_tile(
    corner: [f32; 2],
    side: f32,
    level: u32,
    ground: [f32; 9],
    cover: [f32; 9],
    flowers: [f32; 9],
) -> SceneInstance {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    // Three bytes to a float, each exact in its mantissa.
    let row = |v: &[f32; 9], r: usize| {
        (byte(v[r * 3]) | byte(v[r * 3 + 1]) << 8 | byte(v[r * 3 + 2]) << 16) as f32
    };
    SceneInstance {
        rows: [
            [corner[0], corner[1], side, level as f32],
            [ground[0], ground[1], ground[2], ground[3]],
            [ground[4], ground[5], ground[6], ground[7]],
        ],
        color: [ground[8], row(&cover, 0), row(&cover, 1), row(&cover, 2)],
        motion: [row(&flowers, 0), row(&flowers, 1), row(&flowers, 2), 0.0],
    }
}

/// The three bytes of packed row `q` as values in `[0, 1]`.
#[inline]
fn unpack_row(q: f32) -> [f32; 3] {
    let q = q as u32;
    [
        (q & 255) as f32 / 255.0,
        ((q >> 8) & 255) as f32 / 255.0,
        ((q >> 16) & 255) as f32 / 255.0,
    ]
}

/// A 3 × 3 grid's value at `u`, `v` over it, interpolated across its four
/// quarters, morphed by `morph` into its corners' interpolation over the
/// whole: what the tile a level coarser holds there.
#[inline]
fn grid_at(rows: [[f32; 3]; 3], u: f32, v: f32, morph: f32) -> f32 {
    let (fu, fv) = (u * 2.0, v * 2.0);
    let tent = |f: f32| {
        [
            (1.0 - f).max(0.0),
            1.0 - (f - 1.0).abs(),
            (f - 1.0).max(0.0),
        ]
    };
    let (wx, wz) = (tent(fu), tent(fv));
    let across = |w: [f32; 3], r: [f32; 3]| w[0] * r[0] + w[1] * r[1] + w[2] * r[2];
    let fine = across(
        wz,
        [
            across(wx, rows[0]),
            across(wx, rows[1]),
            across(wx, rows[2]),
        ],
    );
    let (cx, cz) = ([1.0 - u, 0.0, u], [1.0 - v, 0.0, v]);
    let coarse = across(
        cz,
        [
            across(cx, rows[0]),
            across(cx, rows[1]),
            across(cx, rows[2]),
        ],
    );
    fine + (coarse - fine) * morph
}

/// A blade vertex in the world: where it is, its face's normal (not
/// normalized, either side), and the blade's `t` along it (`0.0` at the
/// ground, `1.0` at its tip), `1.0` where it flowers, its tint and `0.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrassVertex {
    pub world: [f32; 3],
    pub normal: [f32; 3],
    pub blade: [f32; 4],
}

/// Template vertex `local` of a tile (`x` and `z` its blade's cell in the
/// tile, `y` its index along the blade: pairs up it, then its tip) of tile
/// `inst` ([`grass_tile`]) grown in the world under `frame`'s wind.
///
/// A blade's cell, where it lies on a coarser level's grid, takes that
/// level's hash, its rank scaled into the share the coarser level keeps:
/// the same blade, at the same place and rank, in a tile of any level, so
/// the levels meet without a seam. Where its tile's level holds more
/// blades than the distance asks, the blades ranked past the distance's
/// share shrink away.
pub fn grass_vertex(
    frame: &FrameUniforms,
    g: &GrassUniforms,
    inst: &SceneInstance,
    local: [f32; 3],
) -> GrassVertex {
    let [x0, z0, side, level] = inst.rows[0];
    let level = level as u32;
    let top = g.place[0] as u32;
    let cell = side / GRASS_BLADES as f32;
    // Each level's cells offset by its share of the finest's offset, so a
    // cell's coarser cell is its coordinates shifted.
    let offset = CELL_OFFSET >> level;
    let gi = ((x0 / cell + 0.5).floor() as i32 + local[0] as i32 + offset) as u32;
    let gj = ((z0 / cell + 0.5).floor() as i32 + local[2] as i32 + offset) as u32;
    // The coarsest level the cell lies on the grid of.
    let coarser = top.saturating_sub(level);
    let bits = gi | gj;
    let mut m = 0u32;
    for k in 0..8u32 {
        if m == k && k < coarser && bits & (1 << k) == 0 {
            m = k + 1;
        }
    }
    let (ci, cj) = (gi >> m, gj >> m);
    let h1 = grass_hash(ci, cj, level + m);
    let h2 = grass_mix(h1 ^ 2_654_435_769);
    let h3 = grass_mix(h2 ^ 2_654_435_769);
    let span = cell * (1u32 << m) as f32;
    let off = (CELL_OFFSET >> (level + m)) as u32;
    let x = ((ci.wrapping_sub(off)) as i32 as f32 + low16(h1)) * span;
    let z = ((cj.wrapping_sub(off)) as i32 as f32 + (h1 >> 16) as f32 / 65536.0) * span;
    let thin = 1.0 / (1u32 << (2 * m)) as f32;
    let rank = if m == coarser {
        low16(h2) * thin
    } else {
        thin * (0.25 + 0.75 * low16(h2))
    };
    let yaw = ((h2 >> 16) & 255) as f32 / 256.0 * TAU;
    let tall = (h2 >> 24) as f32 / 256.0;
    let tint = (h3 & 255) as f32 / 256.0;
    let lean = ((h3 >> 8) & 255) as f32 / 256.0;
    let bloom = low16(h3 >> 16);
    let flutter = ((h1 ^ h3) >> 24) as f32 / 256.0;
    // The raster at the blade, morphed toward the next level's as the
    // distance nears where that level takes over.
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let d = (x - eye[0]).hypot(z - eye[2]);
    let near = g.shape[2];
    let takes_over = near * (1u32 << (level + 1)) as f32;
    let morph = if level < top {
        smoothstep(0.7 * takes_over, takes_over, d)
    } else {
        0.0
    };
    let (u, v) = (
        ((x - x0) / side).clamp(0.0, 1.0),
        ((z - z0) / side).clamp(0.0, 1.0),
    );
    let ground = grid_at(
        [
            [inst.rows[1][0], inst.rows[1][1], inst.rows[1][2]],
            [inst.rows[1][3], inst.rows[2][0], inst.rows[2][1]],
            [inst.rows[2][2], inst.rows[2][3], inst.color[0]],
        ],
        u,
        v,
        morph,
    );
    let cover = grid_at(
        [
            unpack_row(inst.color[1]),
            unpack_row(inst.color[2]),
            unpack_row(inst.color[3]),
        ],
        u,
        v,
        morph,
    );
    let flowers = grid_at(
        [
            unpack_row(inst.motion[0]),
            unpack_row(inst.motion[1]),
            unpack_row(inst.motion[2]),
        ],
        u,
        v,
        morph,
    );
    // Which blades this distance keeps, the rest shrunk away; all of it
    // faded out toward the reach.
    let r = near * (1u32 << level) as f32 / d.max(1e-3);
    let keep = (r * r).min(1.0) * cover;
    let reach = g.shape[3];
    let grow = ((keep - rank) / (GROW_BAND * keep).max(1e-6)).clamp(0.0, 1.0)
        * ((reach - d) / (REACH_BAND * reach)).clamp(0.0, 1.0);
    let flower = if bloom < flowers { 1.0 } else { 0.0 };
    let height =
        g.shape[0] * (0.55 + 0.45 * tall) * (0.4 + 0.6 * cover) * grow * (1.0 + 0.25 * flower);
    let width = g.shape[1] * (d / near).max(1.0).powf(WIDEN) * grow;
    // The tip's offset across: its own lean, the wind, and what tramples
    // it, at most nearly its height.
    let (sy, cy) = yaw.sin_cos();
    let mut bx = cy * lean * 0.35 * height;
    let mut bz = sy * lean * 0.35 * height;
    let [wx, wz, strength, gust_k] = frame.wind[0];
    let [gust_phase, flutter_phase, _, _] = frame.wind[1];
    let gust = 0.6 + 0.4 * (gust_k * (wx * x + wz * z) - gust_phase).sin();
    let sway = strength * (gust + 0.15 * (flutter_phase + flutter * TAU).sin());
    bx += wx * sway * 0.8 * height;
    bz += wz * sway * 0.8 * height;
    for s in &g.trample {
        if s[3] > 0.0 {
            let (dx, dy, dz) = (x - s[0], ground - s[1], z - s[2]);
            let push = (1.0 - (dx * dx + dy * dy + dz * dz).sqrt() / s[3]).clamp(0.0, 1.0);
            let across = dx.hypot(dz).max(1e-4);
            bx += dx / across * push * 3.0 * height;
            bz += dz / across * push * 3.0 * height;
        }
    }
    let bent = bx.hypot(bz);
    if bent > 0.98 * height {
        let k = 0.98 * height / bent;
        bx *= k;
        bz *= k;
    }
    let bent = bx.hypot(bz);
    let rise = (height * height - bent * bent)
        .max(0.0025 * height * height)
        .sqrt();
    // The vertex at its row along the blade, either side of it.
    let k = local[1] as u32;
    let t = if k >= 6 { 1.0 } else { (k / 2) as f32 / 3.0 };
    let side_of = if k >= 6 {
        0.0
    } else if k.is_multiple_of(2) {
        -1.0
    } else {
        1.0
    };
    let half = if flower > 0.5 && k / 2 == 2 {
        1.6 * width
    } else {
        0.5 * width * (1.0 - t)
    };
    let across = [-sy, 0.0, cy];
    let world = [
        x + bx * t * t + across[0] * half * side_of,
        ground + rise * t,
        z + bz * t * t + across[2] * half * side_of,
    ];
    let along = [2.0 * bx * t, rise, 2.0 * bz * t];
    let face = cross(across, along);
    // Rounded across its width.
    let normal = [
        face[0] + across[0] * side_of * 0.4 * length(face),
        face[1],
        face[2] + across[2] * side_of * 0.4 * length(face),
    ];
    GrassVertex {
        world,
        normal,
        blade: [t, flower, tint, 0.0],
    }
}

/// The color of grass fragment `f` (its blade's `t`, flower and tint in
/// `tangent`), opaque: its color from root to tip, the dry color by its
/// tint, a flower's head in the flower color; darkened toward the ground
/// among the stems; the sun through one tap of the shadow atlas (slot 6)
/// on its face, wrapped, and through it from behind; the point, spot and
/// rectangle lights its cluster lists in the light map (slot 8) as the sun
/// is, unshadowed; the sky from above.
/// Exposed, tone mapped as a mesh is, and fogged.
pub fn shade_grass(
    frame: &FrameUniforms,
    g: &GrassUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let p = f.world;
    let to_eye = sub(eye, p);
    let dist = length(to_eye).max(1e-6);
    let v = scale(to_eye, 1.0 / dist);
    let mut n = normalize(f.normal);
    if dot(n, v) < 0.0 {
        n = scale(n, -1.0);
    }
    // Lit as the sward is, more from above than its blade's face.
    n = normalize([n[0], n[1] + UPWARD, n[2]]);
    let [t, flower, tint, _] = f.tangent;
    let mut albedo: [f32; 3] = core::array::from_fn(|c| {
        let grown = g.root[c] + (g.tip[c] - g.root[c]) * t;
        grown + (g.dry[c] - grown) * (tint * g.root[3])
    });
    if flower > 0.5 && t > 0.6 {
        albedo = [g.flower[0], g.flower[1], g.flower[2]];
    }
    let among = 0.35 + 0.65 * t;
    let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
    let sun = frame.light_dir[3];
    let shadow = if sun > 0.0 {
        sun_reach(frame, p, tex, 6)
    } else {
        0.0
    };
    let nl = dot(n, l);
    let lit = ((nl + 0.3) / 1.3).max(0.0) + (-nl).max(0.0) * g.tip[3];
    let mut local = [0.0f32; 3];
    let (first, listed) = if frame.light_params[0] > 0.0 {
        cluster_span(frame, cluster_of(frame, p), tex)
    } else {
        (0, 0)
    };
    for e in first..first + listed {
        let light = cluster_entry(frame, e, tex);
        let lp = light_texel(frame, light, 0, tex);
        let to = sub([lp[0], lp[1], lp[2]], p);
        let d2 = dot(to, to).max(0.0001);
        if d2 >= lp[3] * lp[3] {
            continue;
        }
        let lc = light_texel(frame, light, 1, tex);
        if lc[3] < -2.5 {
            let ea = light_texel(frame, light, 2, tex);
            let eb = light_texel(frame, light, 3, tex);
            let r = rect_lit(
                (p, n, v),
                (
                    [lp[0], lp[1], lp[2]],
                    lp[3],
                    [ea[0], ea[1], ea[2]],
                    [eb[0], eb[1], eb[2]],
                ),
                ([0.0; 3], 0.0, [1.0; 3], 1.0, dot(n, v).max(0.0)),
            );
            for k in 0..3 {
                local[k] += r[k] * lc[k];
            }
            continue;
        }
        let ll = scale(to, 1.0 / d2.sqrt());
        let q = d2 / (lp[3] * lp[3]);
        let window = (1.0 - q * q).clamp(0.0, 1.0);
        let falloff = window * window / d2.max(0.01);
        let mut cone = 1.0;
        if lc[3] > -1.5 {
            let ld = light_texel(frame, light, 2, tex);
            let t = ((0.0 - dot(ll, [ld[0], ld[1], ld[2]]) - lc[3]) / (ld[3] - lc[3]).max(0.0001))
                .clamp(0.0, 1.0);
            cone = t * t;
        }
        let ln = dot(n, ll);
        let wrap = ((ln + 0.3) / 1.3).max(0.0) + (-ln).max(0.0) * g.tip[3];
        for k in 0..3 {
            local[k] += lc[k] * (falloff * cone * wrap);
        }
    }
    let ambient = frame.ambient;
    let sh = &frame.sh;
    let sky: [f32; 3] =
        core::array::from_fn(|c| (sh[0][c] + sh[1][c] - sh[6][c] - sh[8][c]).max(0.0));
    let exposure = frame.camera[3];
    let mut c: [f32; 3] = core::array::from_fn(|k| {
        albedo[k]
            * (frame.light_color[k] * (sun * shadow * lit) + sky[k] * ambient[0] * among + local[k])
            * exposure
    });
    let hdr = ambient[3] > 0.5;
    if !hdr {
        c = tonemap(c);
    }
    let fog = fog_amount(frame, dist, eye[1], p[1]);
    let c = core::array::from_fn::<f32, 3, _>(|k| {
        let fogged = c[k] + (frame.fog[k] - c[k]) * fog;
        if hdr {
            fogged.clamp(0.0, 60000.0)
        } else {
            fogged.clamp(0.0, 1.0)
        }
    });
    [c[0], c[1], c[2], 1.0]
}

/// The depth texel of grass fragment `f` under `frame` (a shadow tile's
/// or the view's): the [`pack_depth`]ed `1 - z`, as a mesh's depth
/// fragment holds it.
pub fn shade_grass_depth(frame: &FrameUniforms, f: &MeshFragment) -> [f32; 4] {
    let clip = frame.clip(f.world);
    pack_depth(1.0 - clip[2] / clip[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block() -> GrassUniforms {
        GrassUniforms {
            shape: [0.4, 0.02, 4.0, 64.0],
            place: [3.0, 0.0, 0.0, 0.0],
            ..GrassUniforms::default()
        }
    }

    /// Every blade root of a tile, with its height and where it is.
    fn blades(frame: &FrameUniforms, g: &GrassUniforms, inst: &SceneInstance) -> Vec<[f32; 4]> {
        let mut out = Vec::new();
        for i in 0..GRASS_BLADES {
            for j in 0..GRASS_BLADES {
                let root = grass_vertex(frame, g, inst, [i as f32, 0.0, j as f32]);
                let tip = grass_vertex(frame, g, inst, [i as f32, 6.0, j as f32]);
                out.push([
                    root.world[0],
                    root.world[2],
                    tip.world[1] - root.world[1],
                    0.0,
                ]);
            }
        }
        out
    }

    #[test]
    fn a_blade_is_the_same_blade_in_a_tile_of_either_level() {
        let g = block();
        // Far enough that the coarser level holds what the distance asks.
        let frame = FrameUniforms {
            camera: [-40.0, 1.0, 3.0, 1.0],
            ..FrameUniforms::default()
        };
        let side = 16.0 / 12.0;
        let full = [1.0; 9];
        let fine = grass_tile([0.0, 0.0], side, 1, [0.0; 9], full, [0.0; 9]);
        let coarse = grass_tile([0.0, 0.0], side * 2.0, 2, [0.0; 9], full, [0.0; 9]);
        let (a, b) = (blades(&frame, &g, &fine), blades(&frame, &g, &coarse));
        // Each coarse blade inside the fine tile is one of the fine's,
        // grown alike.
        let mut matched = 0;
        for q in b.iter().filter(|q| q[0] < side && q[1] < side) {
            let same = a
                .iter()
                .find(|p| (p[0] - q[0]).abs() < 1e-4 && (p[1] - q[1]).abs() < 1e-4)
                .expect("the coarse tile's blade is the fine one's");
            assert!((same[2] - q[2]).abs() < 1e-4, "{same:?} against {q:?}");
            matched += 1;
        }
        assert_eq!(matched, 64);
    }

    #[test]
    fn blades_thin_with_distance_and_none_grow_without_cover() {
        let g = block();
        let mut frame = FrameUniforms::default();
        let tile = grass_tile([0.0, 0.0], 16.0 / 12.0, 0, [0.0; 9], [1.0; 9], [0.0; 9]);
        let grown = |frame: &FrameUniforms, tile: &SceneInstance| {
            blades(frame, &g, tile)
                .iter()
                .filter(|b| b[2] > 1e-4)
                .count()
        };
        frame.camera = [0.5, 1.0, 0.5, 1.0];
        assert_eq!(grown(&frame, &tile), 256);
        frame.camera = [-7.5, 1.0, 0.5, 1.0];
        let far = grown(&frame, &tile);
        assert!(
            (40..140).contains(&far),
            "{far} blades at twice the near radius"
        );
        let bare = grass_tile([0.0, 0.0], 16.0 / 12.0, 0, [0.0; 9], [0.0; 9], [0.0; 9]);
        assert_eq!(grown(&frame, &bare), 0);
    }

    #[test]
    fn the_wind_leans_blades_downwind_and_a_trampler_pushes_them_away() {
        let mut g = block();
        let mut frame = FrameUniforms {
            camera: [0.5, 1.0, 0.5, 1.0],
            ..FrameUniforms::default()
        };
        let tile = grass_tile([0.0, 0.0], 16.0 / 12.0, 0, [0.5; 9], [1.0; 9], [0.0; 9]);
        let lean = |frame: &FrameUniforms, g: &GrassUniforms| {
            let mut sum = 0.0;
            for i in 0..GRASS_BLADES {
                let root = grass_vertex(frame, g, &tile, [i as f32, 0.0, 3.0]);
                let tip = grass_vertex(frame, g, &tile, [i as f32, 6.0, 3.0]);
                sum += tip.world[0] - root.world[0];
            }
            sum
        };
        let still = lean(&frame, &g);
        frame.wind = [[1.0, 0.0, 0.8, 0.3], [0.0; 4]];
        let windy = lean(&frame, &g);
        assert!(windy > still + 0.5, "{still} still, {windy} in the wind");
        // Something standing at the tile's middle bends the blades about it
        // away and down.
        frame.wind = [[0.0; 4]; 2];
        let h = |g: &GrassUniforms| {
            let root = grass_vertex(&frame, g, &tile, [8.0, 0.0, 8.0]);
            let tip = grass_vertex(&frame, g, &tile, [8.0, 6.0, 8.0]);
            tip.world[1] - root.world[1]
        };
        let upright = h(&g);
        let root = grass_vertex(&frame, &g, &tile, [8.0, 0.0, 8.0]).world;
        g.trample[0] = [root[0] + 0.1, root[1], root[2], 0.5];
        assert!(h(&g) < upright * 0.6, "{} against {upright}", h(&g));
        assert_eq!(g.trample.len(), super::super::GRASS_TRAMPLERS);
    }
}
