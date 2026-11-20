//! The scene programs' fragment math as the CPU raster runs it: every
//! backend's program computes the same expressions, in the same order.

use core::f32::consts::PI;

use super::{
    Alpha, ENV_HEIGHT, ENV_LEVELS, ENV_WIDTH, FrameUniforms, Hooked, LIGHT_MAP_CLUSTER_ROW,
    LIGHT_MAP_ENTRY_ROW, LIGHT_MAP_PROBE_ROW, LIGHT_MAP_SHADOW_ROW, LIGHT_MAP_SLOT,
    LIGHT_MAP_WIDTH, LIGHT_TEXELS, MATERIAL_BAKED_LAMPS, MATERIAL_BAKED_SUN, MATERIAL_COAT,
    MATERIAL_DOUBLE_SIDED, MATERIAL_IMPOSTOR, MATERIAL_INTERIOR, MATERIAL_NORMAL_MAP,
    MATERIAL_PARALLAX, MATERIAL_REVEAL, MATERIAL_SHEEN, MATERIAL_TERRAIN, MATERIAL_UNMAPPED,
    MATERIAL_UV1, MATERIAL_VERTEX_OCCLUSION, MaterialUniforms, MotionUniforms, PROBE_CASCADES,
    REFLECT_SLOT, SHADOW_CASCADES, SHADOW_VIEW_TEXELS, Shading, add, cluster_of, cross,
    dither_keeps, dot, impostor_pick, length, light_map_uv, normalize, probe_irradiance, scale,
    sub, unpack_lamp,
};

/// The textures a fragment samples, by texture slot: each at a texture
/// coordinate, with the coordinate's screen derivatives choosing its detail.
pub trait SceneTextures {
    fn sample(&self, slot: usize, uv: [f32; 2], dx: [f32; 2], dy: [f32; 2]) -> [f32; 4];
}

/// What a mesh fragment reads: its interpolated varyings and their screen
/// derivatives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshFragment {
    pub world: [f32; 3],
    /// The interpolated normal, not normalized.
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    /// The second texture coordinate set; `uv` for a mesh without one.
    pub uv1: [f32; 2],
    /// The vertex color, linear and straight; white for a mesh without
    /// one.
    pub vertex_color: [f32; 4],
    /// The instance's tint, premultiplied.
    pub color: [f32; 4],
    /// `uv`'s change one pixel right and one pixel down.
    pub uv_dx: [f32; 2],
    pub uv_dy: [f32; 2],
    /// `uv1`'s change one pixel right and one pixel down.
    pub uv1_dx: [f32; 2],
    pub uv1_dy: [f32; 2],
    /// The unit normal's change one pixel right and one pixel down.
    pub normal_dx: [f32; 3],
    pub normal_dy: [f32; 3],
    /// `world`'s change one pixel right and one pixel down: they span the
    /// triangle's plane.
    pub world_dx: [f32; 3],
    pub world_dy: [f32; 3],
    /// Where on the target it is, in pixels from the top left: a pixel's
    /// centre is at `+ 0.5`.
    pub pixel: [f32; 2],
    /// The program culls a one-sided material's back faces itself, by
    /// [`faces_away`], rather than leaving it to the pipeline: a skinned
    /// one, whose joints may mirror some triangles and not others.
    pub face_test: bool,
    /// How much of its instance is drawn ([`SceneInstance::fade`]): below
    /// `1.0`, the fragment is dropped by [`dither_keeps`].
    ///
    /// [`SceneInstance::fade`]: super::SceneInstance::fade
    pub fade: f32,
}

impl Default for MeshFragment {
    /// Everything zero but a white vertex color, drawn whole.
    fn default() -> MeshFragment {
        MeshFragment {
            world: [0.0; 3],
            normal: [0.0; 3],
            tangent: [0.0; 4],
            uv: [0.0; 2],
            uv1: [0.0; 2],
            vertex_color: [1.0; 4],
            color: [0.0; 4],
            uv_dx: [0.0; 2],
            uv_dy: [0.0; 2],
            uv1_dx: [0.0; 2],
            uv1_dy: [0.0; 2],
            normal_dx: [0.0; 3],
            normal_dy: [0.0; 3],
            world_dx: [0.0; 3],
            world_dy: [0.0; 3],
            pixel: [0.0; 2],
            face_test: false,
            fade: 1.0,
        }
    }
}

impl MeshFragment {
    /// Its vertex color's alpha in `material`: one where the alpha is the
    /// baked occlusion.
    #[inline]
    fn vertex_alpha(&self, material: &MaterialUniforms) -> f32 {
        if material.flags() & MATERIAL_VERTEX_OCCLUSION != 0 {
            1.0
        } else {
            self.vertex_color[3]
        }
    }

    /// Its baked ambient occlusion in `material`: its vertex color's alpha
    /// times its instance's where the material says so, else one.
    #[inline]
    fn vertex_occlusion(&self, material: &MaterialUniforms) -> f32 {
        if material.flags() & MATERIAL_VERTEX_OCCLUSION != 0 {
            self.vertex_color[3] * self.color[3]
        } else {
            1.0
        }
    }

    /// The texture coordinate map `k` of `material` reads (in texture slot
    /// order), with its two derivatives.
    #[inline]
    pub(super) fn uv_of(
        &self,
        material: &MaterialUniforms,
        k: usize,
    ) -> ([f32; 2], [f32; 2], [f32; 2]) {
        if material.flags() & (MATERIAL_UV1 << k) != 0 {
            (self.uv1, self.uv1_dx, self.uv1_dy)
        } else {
            (self.uv, self.uv_dx, self.uv_dy)
        }
    }
}

/// Whether fragment `f`, seen from `camera`, lies on the back of its
/// triangle: its outward normal points away from the side of the
/// triangle's plane the camera is on. The plane comes from the world
/// position's derivatives, so neither the winding nor the screen's
/// handedness enters; a plane seen edge on faces neither way.
#[inline]
pub fn faces_away(f: &MeshFragment, camera: [f32; 3]) -> bool {
    let mut face = cross(f.world_dx, f.world_dy);
    if dot(face, sub(camera, f.world)) < 0.0 {
        face = scale(face, -1.0);
    }
    dot(f.normal, face) < 0.0
}

/// How much of fragment `f` of facade `material` is wall (its base color's
/// alpha `wall`, clamped), and the light of the room behind its window,
/// seen along `v` towards the eye over geometric normal `n`.
///
/// The ray from the eye goes into the cell of the first texture coordinates
/// that holds `f`, in units of the cell, `u` and `v` along the gradients of
/// the coordinates across the surface; it meets the room's box (its depth
/// as far as the back wall's size in the picture says) and the point it
/// meets is read from the room's picture, one of a strip in slot 4 the
/// cell's hash picks, as that picture's perspective places it. The cell's
/// hash also says whether the room is lit, which of the furniture cutouts
/// in slot 1 stands across the room at its depth (`interior[1].z` of the
/// room's, none at zero) and whether the curtain in slot 2 hangs behind the
/// glass (in `interior[1].w` of the rooms); each covers what lies behind it
/// by its alpha. The glass passes what Fresnel does not reflect.
fn interior(
    material: &MaterialUniforms,
    f: &MeshFragment,
    n: [f32; 3],
    v: [f32; 3],
    wall: f32,
    tex: &dyn SceneTextures,
) -> (f32, [f32; 3]) {
    let [ia, ib] = material.interior;
    let wall = wall.clamp(0.0, 1.0);
    let p2 = cross(f.world_dy, n);
    let p1 = cross(n, f.world_dx);
    let det = dot(f.world_dx, p2);
    if det.abs() <= 0.0 || wall >= 1.0 {
        return (wall, [0.0; 3]);
    }
    let gu = scale(add(scale(p2, f.uv_dx[0]), scale(p1, f.uv_dy[0])), 1.0 / det);
    let gv = scale(add(scale(p2, f.uv_dx[1]), scale(p1, f.uv_dy[1])), 1.0 / det);
    let far = ia[2].clamp(0.01, 0.99);
    let depth = 1.0 / (1.0 - far) - 1.0;
    let mut dir = [
        -dot(gu, v) * ia[0],
        -dot(gv, v) * ia[1],
        dot(n, v) * ia[0] * length(gu) * depth,
    ];
    for d in &mut dir[..2] {
        if d.abs() < 0.000001 {
            *d = 0.000001;
        }
    }
    dir[2] = dir[2].max(0.000001);
    let cells = [f.uv[0] * ia[0], f.uv[1] * ia[1]];
    let cell = [cells[0].floor(), cells[1].floor()];
    let start = [
        (cells[0] - cell[0]) * 2.0 - 1.0,
        (cells[1] - cell[1]) * 2.0 - 1.0,
        -1.0,
    ];
    let k: [f32; 3] = core::array::from_fn(|i| (1.0 / dir[i]).abs() - start[i] / dir[i]);
    let k_min = k[0].min(k[1]).min(k[2]);
    let pos: [f32; 3] = core::array::from_fn(|i| start[i] + dir[i] * k_min);
    let t = (pos[2] * 0.5 + 0.5).clamp(0.0, 1.0);
    let t = (1.0 - 1.0 / (t / depth + 1.0)) * (depth + 1.0);
    let shrink = (1.0 + (far - 1.0) * t) * 0.5;
    let iuv = [pos[0] * shrink + 0.5, pos[1] * shrink + 0.5];
    let h = flake_hash(cell[0] as i32, cell[1] as i32);
    let pictures = ia[3].max(1.0);
    let pick = ((h & 255) as f32 / 256.0 * pictures)
        .floor()
        .min(pictures - 1.0);
    let lit = if ((h >> 8) & 1023) as f32 / 1024.0 < ib[0] {
        1.0
    } else {
        ib[1]
    };
    let at = [
        (pick + iuv[0].clamp(0.002, 0.998)) / pictures,
        iuv[1].clamp(0.002, 0.998),
    ];
    let per = [ia[0] / pictures, ia[1]];
    let dx = [f.uv_dx[0] * per[0], f.uv_dx[1] * per[1]];
    let dy = [f.uv_dy[0] * per[0], f.uv_dy[1] * per[1]];
    let nv = dot(n, v).max(0.0);
    let through = 1.0 - (0.04 + 0.96 * (1.0 - nv).powf(5.0));
    let mut seen = tex.sample(4, at, dx, dy);
    let over = |seen: &mut [f32; 4], c: [f32; 4]| {
        for i in 0..3 {
            seen[i] += (c[i] - seen[i]) * c[3];
        }
    };
    // The furniture, where the ray crosses its depth before the room's
    // walls.
    let fd = ib[2];
    if fd > 0.0 {
        let tf = (fd.min(1.0) * 2.0) / dir[2];
        if tf < k_min {
            let q = [start[0] + dir[0] * tf, start[1] + dir[1] * tf];
            let pick = (((h >> 18) & 255) as f32 / 256.0 * pictures)
                .floor()
                .min(pictures - 1.0);
            let fat = [
                (pick + (q[0] * 0.5 + 0.5).clamp(0.002, 0.998)) / pictures,
                (q[1] * 0.5 + 0.5).clamp(0.002, 0.998),
            ];
            over(&mut seen, tex.sample(1, fat, dx, dy));
        }
    }
    // The curtain, just behind the glass.
    if ((h >> 26) & 63) as f32 / 64.0 < ib[3] {
        let cat = [start[0] * 0.5 + 0.5, start[1] * 0.5 + 0.5];
        let cdx = [f.uv_dx[0] * ia[0], f.uv_dx[1] * ia[1]];
        let cdy = [f.uv_dy[0] * ia[0], f.uv_dy[1] * ia[1]];
        over(&mut seen, tex.sample(2, cat, cdx, cdy));
    }
    let k = lit * through * (1.0 - wall);
    (wall, [seen[0] * k, seen[1] * k, seen[2] * k])
}

/// A terrain's four layers (slots 0 to 3) at fragment `f`: the color they
/// mix to, their roughness, and normal `n` turned by their relief. The
/// splat map's weights (slot 4) times one plus each layer's height (its
/// alpha) pick the layers standing within the band below the highest, each
/// by how far into it. The ground's
/// projection tiles them across the world's `x` and `z`; with cliffs the
/// sides' too, across `z` and `x` against `y`, each weighed by the fourth
/// power of the geometric normal `n_geom`'s share along its axis. The
/// relief turns the normal by the slope of the blended height along the
/// projection weighed most, a difference over the pixel's footprint.
fn terrain(
    material: &MaterialUniforms,
    f: &MeshFragment,
    n_geom: [f32; 3],
    n: [f32; 3],
    tex: &dyn SceneTextures,
) -> ([f32; 3], f32, [f32; 3]) {
    let tr = material.terrain;
    let mut w = tex.sample(4, f.uv, f.uv_dx, f.uv_dy);
    let ws = w[0] + w[1] + w[2] + w[3];
    if ws > 0.0001 {
        w = w.map(|w| w / ws);
    } else {
        w = [1.0, 0.0, 0.0, 0.0];
    }
    let pw = projections(n_geom, tr[3] > 0.0);
    let dom = if pw[0] > pw[1] && pw[0] >= pw[2] {
        0
    } else if pw[2] > pw[1] {
        2
    } else {
        1
    };
    let at = |k: usize, p: [f32; 3]| -> [f32; 2] {
        let g = project(k, p);
        [g[0] * tr[0], g[1] * tr[0]]
    };
    let mut l = [[0.0f32; 4]; 4];
    let mut hd = [0.0f32; 4];
    for (k, &pk) in pw.iter().enumerate() {
        if pk <= 0.0 {
            continue;
        }
        let (g, g_dx, g_dy) = (at(k, f.world), at(k, f.world_dx), at(k, f.world_dy));
        for (i, li) in l.iter_mut().enumerate() {
            let s = tex.sample(i, g, g_dx, g_dy);
            *li = core::array::from_fn(|c| li[c] + s[c] * pk);
            if k == dom {
                hd[i] = s[3];
            }
        }
    }
    let h: [f32; 4] = core::array::from_fn(|k| w[k] * (1.0 + l[k][3]));
    let top = h[0].max(h[1]).max(h[2].max(h[3])) - tr[1].max(0.001);
    let b = h.map(|h| (h - top).max(0.0));
    let sum = b[0] + b[1] + b[2] + b[3];
    let b = b.map(|b| b / sum);
    let color =
        core::array::from_fn(|i| l[0][i] * b[0] + l[1][i] * b[1] + l[2][i] * b[2] + l[3][i] * b[3]);
    let layers = material.layers;
    let rough = layers[0] * b[0] + layers[1] * b[1] + layers[2] * b[2] + layers[3] * b[3];
    let mut n = n;
    if tr[2] > 0.0 {
        let (g, g_dx, g_dy) = (at(dom, f.world), at(dom, f.world_dx), at(dom, f.world_dy));
        let e = length([g_dx[0], g_dx[1], 0.0])
            .max(length([g_dy[0], g_dy[1], 0.0]))
            .max(1.0 / 1024.0);
        let (mut du, mut dv) = (0.0, 0.0);
        for i in 0..4 {
            if b[i] > 0.001 {
                let su = tex.sample(i, [g[0] + e, g[1]], g_dx, g_dy)[3];
                let sv = tex.sample(i, [g[0], g[1] + e], g_dx, g_dy)[3];
                du += b[i] * (su - hd[i]);
                dv += b[i] * (sv - hd[i]);
            }
        }
        let k = tr[2] * tr[0] / e;
        let grad = unproject(dom, [du * k, dv * k]);
        let grad = sub(grad, scale(n, dot(n, grad)));
        n = normalize(sub(n, grad));
    }
    (color, rough, n)
}

/// The weights of a terrain's projections, the `x` side's, the ground's and
/// the `z` side's: the ground's alone without cliffs; with them each the
/// fourth power of `n`'s share along its axis, under a hundredth dropped.
#[inline]
fn projections(n: [f32; 3], cliffs: bool) -> [f32; 3] {
    if !cliffs {
        return [0.0, 1.0, 0.0];
    }
    let q = n.map(|v| {
        let q = v * v;
        q * q
    });
    let s = (q[0] + q[1] + q[2]).max(0.0001);
    let q = q.map(|q| q / s);
    let q = q.map(|q| if q < 0.01 { 0.0 } else { q });
    let s = (q[0] + q[1] + q[2]).max(0.0001);
    q.map(|q| q / s)
}

/// Point or offset `p` in projection `k`'s plane.
#[inline]
fn project(k: usize, p: [f32; 3]) -> [f32; 2] {
    match k {
        0 => [p[2], -p[1]],
        1 => [p[0], p[2]],
        _ => [p[0], -p[1]],
    }
}

/// A slope along projection `k`'s plane as a world vector.
#[inline]
fn unproject(k: usize, s: [f32; 2]) -> [f32; 3] {
    match k {
        0 => [0.0, -s[1], s[0]],
        1 => [s[0], 0.0, s[1]],
        _ => [s[0], -s[1], 0.0],
    }
}

/// The irradiance over π at unit normal `n` of an environment whose nine
/// spherical harmonic terms are `sh`.
#[inline]
pub fn sh_irradiance(sh: &[[f32; 4]; 9], n: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = n;
    let basis = [
        1.0,
        y,
        z,
        x,
        x * y,
        y * z,
        3.0 * z * z - 1.0,
        x * z,
        x * x - y * y,
    ];
    core::array::from_fn(|c| {
        let mut e = 0.0;
        for (term, b) in sh.iter().zip(basis) {
            e += term[c] * b;
        }
        e.max(0.0)
    })
}

/// Where unit direction `d` falls on an equirectangular map: `u` around
/// `y` from `-z` (its centre), `v` from `+y` (its top) to `-y`.
#[inline]
pub fn env_direction_uv(d: [f32; 3]) -> [f32; 2] {
    [
        d[0].atan2(-d[2]) * (0.5 / PI) + 0.5,
        d[1].clamp(-1.0, 1.0).acos() / PI,
    ]
}

/// The environment atlas coordinate of `uv` on the map of roughness level
/// `level`, kept half a texel inside it so filtering never reads another
/// level.
#[inline]
pub fn env_atlas_uv(uv: [f32; 2], level: f32) -> [f32; 2] {
    let s = (-level).exp2();
    let w = ENV_WIDTH as f32 * s;
    let h = ENV_WIDTH as f32 * 0.5 * s;
    let x = (uv[0] * w).clamp(0.5, w - 0.5);
    let y = ENV_WIDTH as f32 - ENV_WIDTH as f32 * s + (uv[1] * h).clamp(0.5, h - 0.5);
    [x / ENV_WIDTH as f32, y / ENV_HEIGHT as f32]
}

/// The scale and bias of `f0` an environment's reflection is lit by at
/// roughness `roughness` seen at `nv`, by an analytic fit of the split-sum
/// integral.
#[inline]
pub fn env_brdf(roughness: f32, nv: f32) -> [f32; 2] {
    let r = [
        1.0 - roughness,
        -0.0275 * roughness + 0.0425,
        -0.572 * roughness + 1.04,
        0.022 * roughness - 0.04,
    ];
    let a = (r[0] * r[0]).min((-9.28 * nv).exp2()) * r[0] + r[1];
    [-1.04 * a + r[2], 1.04 * a + r[3]]
}

/// Linear light mapped into `[0, 1]`, hues kept: the Khronos PBR Neutral
/// curve, the identity on a base color lit by white light of intensity 1.
#[inline]
pub fn tonemap(c: [f32; 3]) -> [f32; 3] {
    let x = c[0].min(c[1].min(c[2]));
    let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    let d = [c[0] - offset, c[1] - offset, c[2] - offset];
    let peak = d[0].max(d[1].max(d[2]));
    if peak < 0.76 {
        return d;
    }
    let e = 0.24;
    let new_peak = 1.0 - e * e / (peak + e - 0.76);
    let d = scale(d, new_peak / peak);
    let g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
    core::array::from_fn(|i| d[i] + (new_peak - d[i]) * g)
}

/// Linear light `c` into `[0, 1]` by `curve`.
pub fn tone_curve(c: [f32; 3], curve: super::ToneCurve) -> [f32; 3] {
    use super::ToneCurve;
    match curve {
        ToneCurve::Neutral => tonemap(c),
        ToneCurve::Reinhard => c.map(|v| {
            let v = v.max(0.0);
            v / (1.0 + v)
        }),
        ToneCurve::Aces => c.map(|v| {
            let x = v.max(0.0) * 0.6;
            (x * (2.51 * x + 0.03) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0)
        }),
        ToneCurve::Agx => agx(c),
        ToneCurve::Filmic => {
            let white = hable(11.2);
            c.map(|v| (hable(v.max(0.0) * 2.0) / white).clamp(0.0, 1.0))
        }
        ToneCurve::Linear => c.map(|v| v.clamp(0.0, 1.0)),
    }
}

/// The Uncharted 2 filmic shoulder and toe.
#[inline]
fn hable(x: f32) -> f32 {
    let (a, b, c, d, e, f) = (0.15, 0.50, 0.10, 0.20, 0.02, 0.30);
    (x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f) - e / f
}

/// AgX: into its working space, a log encoding fitted by a polynomial to
/// its base contrast, and back out to linear light.
fn agx(c: [f32; 3]) -> [f32; 3] {
    const INSET: [[f32; 3]; 3] = [
        [0.842_479_06, 0.078_433_6, 0.079_223_745],
        [0.042_328_242, 0.878_468_64, 0.079_166_13],
        [0.042_375_655, 0.078_433_6, 0.879_143],
    ];
    const OUTSET: [[f32; 3]; 3] = [
        [1.196_879, -0.098_020_88, -0.099_029_74],
        [-0.052_896_85, 1.151_903_1, -0.098_961_18],
        [-0.052_971_635, -0.098_043_45, 1.151_073_7],
    ];
    const MIN_EV: f32 = -12.473_93;
    const MAX_EV: f32 = 4.026_069;
    let mul = |m: &[[f32; 3]; 3], v: [f32; 3]| {
        core::array::from_fn::<f32, 3, _>(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
    };
    let v = mul(&INSET, c.map(|v| v.max(1e-10)));
    let v = v.map(|v| {
        let x = (v.max(1e-10).log2().clamp(MIN_EV, MAX_EV) - MIN_EV) / (MAX_EV - MIN_EV);
        let x2 = x * x;
        let x4 = x2 * x2;
        15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x
            - 0.00232
    });
    mul(&OUTSET, v).map(|v| v.max(0.0).powf(2.2).clamp(0.0, 1.0))
}

/// The linear light [`tonemap`] takes to `m`, a color in `[0, 1]`: what
/// an unlit color is drawn as in a picture tone mapped once presented.
///
/// The curve whitens what it takes near white, so a bright saturated color
/// is out of its reach: such a color comes back as itself dimmed, its hue
/// and saturation kept, to the brightest the curve gives them.
#[inline]
pub fn untonemap(m: [f32; 3]) -> [f32; 3] {
    let mut d = m.map(|v| v.max(0.0));
    let top = d[0].max(d[1].max(d[2]));
    if top >= 0.76 {
        let e = 0.24;
        // The curve whitens by `g` at a peak `np`; the color reaches it while
        // `g` is at most its lowest channel over its top, which bounds `np`.
        let r = d[0].min(d[1].min(d[2])) / top;
        let k = r / (0.15 * (1.0 - r).max(0.0001)) + 0.48;
        let reach = 1.0 - 0.1152 / (k + (k * k - 0.2304).max(0.0).sqrt());
        let np = top.min(reach).min(0.9999);
        let peak = 0.76 - e + e * e / (1.0 - np);
        let g = 1.0 - 1.0 / (0.15 * (peak - np) + 1.0);
        let to = np / top;
        d = d.map(|v| ((v * to - np * g) / (1.0 - g)).max(0.0) * (peak / np));
    }
    let y = d[0].min(d[1].min(d[2]));
    let mut offset = 0.04;
    if y < 0.04 {
        offset = (y.max(0.0) / 6.25).sqrt() - y;
    }
    d.map(|v| v + offset)
}

/// The brightest a channel of a picture past white holds.
pub const PAST_WHITE: f32 = 60000.0;

/// How much of a sprite covers `uv`: 1 at the centre of the unit square,
/// falling smoothly to 0 at the inscribed circle.
#[inline]
pub fn disc(uv: [f32; 2]) -> f32 {
    let (x, y) = (uv[0] * 2.0 - 1.0, uv[1] * 2.0 - 1.0);
    let t = (1.0 - (x * x + y * y).sqrt()).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub(super) fn ggx(nh: f32, a2: f32) -> f32 {
    let d = nh * nh * (a2 - 1.0) + 1.0;
    a2 / (PI * d * d)
}

#[inline]
pub(super) fn smith(nv: f32, nl: f32, a2: f32) -> f32 {
    let gv = nl * (nv * nv * (1.0 - a2) + a2).sqrt();
    let gl = nv * (nl * nl * (1.0 - a2) + a2).sqrt();
    0.5 / (gv + gl)
}

/// What a clear coat over normal `nc`, `coat` of it and its lobe `a2`,
/// seen along `v`, does with the light from `l`: the share it lets through
/// to the base under it, and what it reflects itself per unit of the
/// light, its cosine in.
#[inline]
fn coat_by(nc: [f32; 3], v: [f32; 3], l: [f32; 3], coat: f32, a2: f32) -> (f32, f32) {
    let h = normalize(add(l, v));
    let nl = dot(nc, l).max(0.0);
    let fc = (0.04 + 0.96 * (1.0 - dot(v, h).max(0.0)).powf(5.0)) * coat;
    let nv = dot(nc, v).max(0.0001);
    (
        1.0 - fc,
        fc * ggx(dot(nc, h).max(0.0), a2) * smith(nv, nl, a2) * PI * nl,
    )
}

/// The sheen's lobe toward a light along `l`, its color aside: Charlie's
/// distribution of roughness `sa` (the sheen's roughness squared) times
/// Neubelt's visibility, times `π` as the other lobes are.
fn sheen_lobe(nh: f32, nl: f32, nv: f32, sa: f32) -> f32 {
    let inv = 1.0 / sa;
    let sin2 = (1.0 - nh * nh).max(0.0);
    let d = (2.0 + inv) * sin2.powf(inv * 0.5) / (2.0 * PI);
    let vis = 1.0 / (4.0 * (nl + nv - nl * nv)).max(1e-4);
    d * vis * PI * nl
}

/// How much of an even sky a sheen of roughness `r` reflects seen at
/// `nv`: a fit of its lobe's integral over the hemisphere.
fn sheen_albedo(nv: f32, r: f32) -> f32 {
    (0.59 * r.powf(-0.57) * (-1.42 * r.powf(-1.1) * nv).exp()).min(1.0)
}

/// `f`'s first texture coordinates where the ray from `camera` through it
/// meets the material's height ([`MATERIAL_PARALLAX`]): marched down in
/// layers, more of them the more it grazes, and met between the last above
/// it and the first below by their heights' line.
fn parallax_uv(
    material: &MaterialUniforms,
    f: &MeshFragment,
    n_geom: [f32; 3],
    camera: [f32; 3],
    tex: &dyn SceneTextures,
) -> [f32; 2] {
    let v = normalize(sub(camera, f.world));
    let side = if material.flags() & MATERIAL_DOUBLE_SIDED != 0 && dot(n_geom, v) < 0.0 {
        -1.0
    } else {
        1.0
    };
    let n = scale(n_geom, side);
    let t = scale([f.tangent[0], f.tangent[1], f.tangent[2]], side);
    let t = sub(t, scale(n, dot(n, t)));
    let vz = dot(v, n);
    if length(t) <= 1e-6 || vz <= 0.0 {
        return f.uv;
    }
    let t = normalize(t);
    let b = scale(cross(n, t), f.tangent[3] * side);
    // Along the tangent `u` grows; along the bitangent `v` falls.
    let k = material.parallax[0] / vz.max(0.05);
    let shift = [-dot(v, t) * k, dot(v, b) * k];
    let steps = (32.0 + (8.0 - 32.0) * vz.clamp(0.0, 1.0)).floor();
    let layer = 1.0 / steps;
    let at = |d: f32| [f.uv[0] + shift[0] * d, f.uv[1] + shift[1] * d];
    let depth = |uv: [f32; 2]| 1.0 - tex.sample(2, uv, f.uv_dx, f.uv_dy)[3];
    let mut d = 0.0;
    let mut below = depth(f.uv);
    let (mut prev_d, mut prev_below) = (d, below);
    for i in 0..32 {
        if (i as f32) < steps && d < below {
            prev_d = d;
            prev_below = below;
            d += layer;
            below = depth(at(d));
        }
    }
    let before = prev_below - prev_d;
    let after = below - d;
    let w = if before - after > 1e-6 {
        before / (before - after)
    } else {
        0.0
    };
    at(prev_d + (d - prev_d) * w)
}

/// The hash of flake cell `x`, `y`.
#[inline]
fn flake_hash(x: i32, y: i32) -> u32 {
    let mut h = (x.wrapping_add(1_048_576) as u32).wrapping_mul(2_376_512_323)
        ^ (y.wrapping_add(1_048_576) as u32).wrapping_mul(3_625_334_849);
    h ^= h >> 16;
    h = h.wrapping_mul(2_146_121_005);
    h ^= h >> 15;
    h = h.wrapping_mul(2_221_713_035);
    h ^= h >> 16;
    h
}

/// Normal `n` turned by the flake of `f`'s cell, `coat` its material's
/// [`MaterialUniforms::coat`]: each cell of its first texture coordinates
/// a flake tilted its own way, as far as the pixel holds a cell, and how
/// much wider the lobe is for the flakes it cannot hold.
fn flaked(n: [f32; 3], f: &MeshFragment, coat: [f32; 4]) -> ([f32; 3], f32) {
    let wide = f.uv_dx[0]
        .hypot(f.uv_dx[1])
        .max(f.uv_dy[0].hypot(f.uv_dy[1]))
        * coat[3];
    let held = (1.5 - wide).clamp(0.0, 1.0);
    let h = flake_hash(
        (f.uv[0] * coat[3]).floor() as i32,
        (f.uv[1] * coat[3]).floor() as i32,
    );
    let ft = if n[1].abs() < 0.99 {
        normalize(cross([0.0, 1.0, 0.0], n))
    } else {
        normalize(cross([1.0, 0.0, 0.0], n))
    };
    let fb = cross(n, ft);
    let r0 = (h & 1023) as f32 / 1024.0 - 0.5;
    let r1 = ((h >> 10) & 1023) as f32 / 1024.0 - 0.5;
    let spread = 1.2 * coat[2];
    let nf = normalize(add(n, scale(add(scale(ft, r0), scale(fb, r1)), spread)));
    (
        normalize(add(n, scale(sub(nf, n), held))),
        coat[2] * 0.12 * (1.0 - held),
    )
}

/// What a surface point `p` of normal `n` seen along `v` reflects of a
/// rectangle light about `c`, its half sides `ea` and `eb`, lighting the
/// side `ea × eb` faces and reaching `range` from its centre, per unit of
/// its color: the surface's `f0`, `f90`, `albedo`, `a2` and `nv` as the
/// point lights are lit.
///
/// Each half is lit from one point of the rectangle: the diffuse from the
/// point nearest the surface point, the specular from where the mirrored
/// view meets it (held to it), its lobe widened by the rectangle's size at
/// its distance. Both fall off as a disc of the rectangle's area does on
/// its axis, `cos / (d² + area / π)`.
pub fn rect_lit(
    (p, n, v): ([f32; 3], [f32; 3], [f32; 3]),
    (c, range, ea, eb): ([f32; 3], f32, [f32; 3], [f32; 3]),
    (f0, f90, albedo, a2, nv): ([f32; 3], f32, [f32; 3], f32, f32),
) -> [f32; 3] {
    let la = length(ea).max(0.0001);
    let lb = length(eb).max(0.0001);
    let ua = scale(ea, 1.0 / la);
    let ub = scale(eb, 1.0 / lb);
    let face = normalize(cross(ea, eb));
    let off = sub(p, c);
    let ahead = dot(off, face);
    if ahead <= 0.0 {
        return [0.0; 3];
    }
    let q = dot(off, off) / (range * range);
    let window = (1.0 - q * q).clamp(0.0, 1.0);
    let window = window * window;
    let spread = 4.0 * la * lb / PI;
    let on_rect = |o: [f32; 3]| {
        add(
            c,
            add(
                scale(ua, dot(o, ua).clamp(-la, la)),
                scale(ub, dot(o, ub).clamp(-lb, lb)),
            ),
        )
    };
    let qd = on_rect(off);
    let r = sub(scale(n, 2.0 * dot(n, v)), v);
    let rf = dot(r, face);
    let qs = if rf < -0.0001 {
        on_rect(sub(add(p, scale(r, ahead / -rf)), c))
    } else {
        qd
    };
    let toward = |q: [f32; 3]| {
        let t = sub(q, p);
        let d2 = dot(t, t).max(0.0001);
        (scale(t, 1.0 / d2.sqrt()), d2)
    };
    let fresnel_of = |l: [f32; 3]| {
        let h = normalize(add(l, v));
        let k = (1.0 - dot(v, h).max(0.0)).powf(5.0);
        (
            h,
            core::array::from_fn::<f32, 3, _>(|i| f0[i] + (f90 - f0[i]) * k),
        )
    };
    let (ld, dd) = toward(qd);
    let nld = dot(n, ld).max(0.0);
    let cosd = (0.0 - dot(ld, face)).max(0.0);
    let (_, fd) = fresnel_of(ld);
    let diffuse = nld * cosd / (dd + spread);
    let (ls, ds) = toward(qs);
    let nls = dot(n, ls).max(0.0);
    let coss = (0.0 - dot(ls, face)).max(0.0);
    let (hs, fs) = fresnel_of(ls);
    let nh = dot(n, hs).max(0.0);
    let a = a2.sqrt();
    let wide = (a + spread.sqrt() / (2.0 * ds.sqrt())).min(1.0);
    let keep = (a / wide.max(0.0001)) * (a / wide.max(0.0001));
    let spec = ggx(nh, a2) * smith(nv, nls, a2) * PI * nls * coss * keep / (ds + spread);
    core::array::from_fn(|i| ((1.0 - fd[i]) * albedo[i] * diffuse + fs[i] * spec) * window)
}

#[inline]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    core::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// The largest depth [`pack_depth`] stores, `2^24 - 1`.
const DEPTH_STEPS: f32 = 16_777_215.0;

/// Depth `z` in `[0, 1]` as the RGBA8 texel the shadow atlas stores: 24
/// bits, most significant byte in red, alpha one. Every channel is a whole
/// multiple of `1 / 255`, so an 8-bit target stores it exactly.
#[inline]
pub fn pack_depth(z: f32) -> [f32; 4] {
    let v = (z.clamp(0.0, 1.0) * DEPTH_STEPS).floor();
    let hi = (v * (1.0 / 65536.0)).floor();
    let rest = v - hi * 65536.0;
    let mid = (rest * (1.0 / 256.0)).floor();
    let lo = rest - mid * 256.0;
    [hi / 255.0, mid / 255.0, lo / 255.0, 1.0]
}

/// The depth texel of a grass or water fragment `f` under `frame` (a
/// shadow tile's or the view's): the [`pack_depth`]ed `1 - z` of its point
/// in the world, as a mesh's depth fragment holds it.
pub fn shade_world_depth(frame: &FrameUniforms, f: &MeshFragment) -> [f32; 4] {
    let clip = frame.clip(f.world);
    pack_depth(1.0 - clip[2] / clip[3])
}

/// The depth a texel [`pack_depth`] made holds.
#[inline]
pub fn unpack_depth(t: [f32; 4]) -> f32 {
    let b = |c: f32| (c * 255.0 + 0.5).floor();
    (b(t[0]) * 65536.0 + b(t[1]) * 256.0 + b(t[2])) / DEPTH_STEPS
}

/// `p` in cascade `c`'s space: its x and y in `[-1, 1]` over the tile and
/// its depth from the light.
#[inline]
pub(super) fn cascade_point(frame: &FrameUniforms, c: usize, p: [f32; 3]) -> [f32; 3] {
    let row = |k: usize| {
        let r = frame.shadow[c * 4 + k];
        r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3]
    };
    [row(0), row(1), row(2)]
}

/// Whether cascade point `q` lies inside its cascade.
#[inline]
pub(super) fn in_cascade(q: [f32; 3]) -> bool {
    q[0].abs().max(q[1].abs()) < 1.0 && q[2] >= 0.0 && q[2] <= 1.0
}

/// Where a tile of the shadow atlas lies: its least corner and its size, in
/// the atlas's coordinates (`y` down), and one of its texels in its own
/// coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowTile {
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub texel: f32,
}

impl ShadowTile {
    /// Cascade `c`'s tile: the cascades are a 2 × 2 block at the atlas's top
    /// left, the nearest first, across then down.
    #[inline]
    pub fn cascade(frame: &FrameUniforms, c: usize) -> ShadowTile {
        let (su, sv) = (frame.shadow_atlas[0], frame.shadow_atlas[1]);
        ShadowTile {
            origin: [(c % 2) as f32 * su, (c / 2) as f32 * sv],
            size: [su, sv],
            texel: frame.shadow_params[1],
        }
    }

    /// Shadow view `v`'s tile, as the light map's shadow row places it.
    #[inline]
    pub fn view(frame: &FrameUniforms, v: usize, tex: &dyn SceneTextures) -> ShadowTile {
        let rect = shadow_view_texel(frame, v, 4, tex);
        ShadowTile {
            origin: [rect[0], rect[1]],
            size: [rect[2], rect[3]],
            texel: shadow_view_texel(frame, v, 5, tex)[2],
        }
    }

    /// The depth the texel `(i, j)` from the tile's corner holds, its index
    /// held to the tile.
    #[inline]
    fn depth(&self, i: f32, j: f32, tex: &dyn SceneTextures) -> f32 {
        let e = self.texel;
        let u = ((i + 0.5) * e).clamp(0.5 * e, 1.0 - 0.5 * e);
        let v = ((j + 0.5) * e).clamp(0.5 * e, 1.0 - 0.5 * e);
        let at = [
            self.origin[0] + u * self.size[0],
            self.origin[1] + v * self.size[1],
        ];
        unpack_depth(tex.sample(6, at, [0.0; 2], [0.0; 2]))
    }

    /// The share of light reaching depth `reference` at tile coordinate
    /// `uv`: the four nearest texels' comparisons, weighed as bilinear
    /// filtering weighs them.
    #[inline]
    fn tap(&self, uv: [f32; 2], reference: f32, tex: &dyn SceneTextures) -> f32 {
        let e = self.texel;
        let (tu, tv) = (uv[0] / e - 0.5, uv[1] / e - 0.5);
        let (iu, iv) = (tu.floor(), tv.floor());
        let (fu, fv) = (tu - iu, tv - iv);
        let lit = |i: f32, j: f32| {
            if reference <= self.depth(i, j, tex) {
                1.0
            } else {
                0.0
            }
        };
        let top = lit(iu, iv) + (lit(iu + 1.0, iv) - lit(iu, iv)) * fu;
        let bottom = lit(iu, iv + 1.0) + (lit(iu + 1.0, iv + 1.0) - lit(iu, iv + 1.0)) * fu;
        top + (bottom - top) * fv
    }

    /// The share of light reaching depth `reference` around tile coordinate
    /// `uv`: a 4×4 tent of depth comparisons, the 3×3 box filter of the
    /// nearest texels interpolated across them so the penumbra is
    /// continuous.
    fn tent(&self, uv: [f32; 2], reference: f32, tex: &dyn SceneTextures) -> f32 {
        let e = self.texel;
        let (tu, tv) = (uv[0] / e - 0.5, uv[1] / e - 0.5);
        let (fu, fv) = (tu - tu.floor(), tv - tv.floor());
        let weight = |i: usize, f: f32| match i {
            0 => 1.0 - f,
            3 => f,
            _ => 1.0,
        };
        let mut sum = 0.0;
        for j in 0..4 {
            for i in 0..4 {
                let depth = self.depth(
                    tu.floor() + i as f32 - 1.0,
                    tv.floor() + j as f32 - 1.0,
                    tex,
                );
                if reference <= depth {
                    sum += weight(i, fu) * weight(j, fv);
                }
            }
        }
        (sum / 9.0).min(1.0)
    }
}

/// Texel `k` of light `light` in the light map ([`LIGHT_TEXELS`]).
#[inline]
pub fn light_texel(
    frame: &FrameUniforms,
    light: usize,
    k: usize,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let at = light_map_uv(light * LIGHT_TEXELS + k, frame.light_params[3]);
    tex.sample(8, at, [0.0; 2], [0.0; 2])
}

/// Cluster `c`'s list in the light map: its first entry and how many.
#[inline]
pub fn cluster_span(frame: &FrameUniforms, c: usize, tex: &dyn SceneTextures) -> (usize, usize) {
    let row = (LIGHT_MAP_CLUSTER_ROW * LIGHT_MAP_WIDTH) as usize;
    let t = tex.sample(
        8,
        light_map_uv(row + c / 4, frame.light_params[3]),
        [0.0; 2],
        [0.0; 2],
    );
    let h = t[c % 4];
    let first = (h * (1.0 / 256.0)).floor();
    (first as usize, (h - first * 256.0) as usize)
}

/// Entry `e` of the clusters' lists: the index of a light in the light map.
#[inline]
pub fn cluster_entry(frame: &FrameUniforms, e: usize, tex: &dyn SceneTextures) -> usize {
    let row = (LIGHT_MAP_ENTRY_ROW * LIGHT_MAP_WIDTH) as usize;
    let t = tex.sample(
        8,
        light_map_uv(row + e / 8, frame.light_params[3]),
        [0.0; 2],
        [0.0; 2],
    );
    let pair = t[(e / 2) % 4];
    let even = (pair * (1.0 / 1024.0)).floor();
    if e.is_multiple_of(2) {
        even as usize
    } else {
        (pair - even * 1024.0) as usize
    }
}

/// How many taps the sun's shadow filter takes at most; the nearest texels
/// of the first [`KERNEL_RING`] decide whether it takes them.
pub const KERNEL_TAPS: usize = 13;

/// The taps a pixel whose shadow they agree on stops at: the centre and
/// four on the rim.
pub const KERNEL_RING: usize = 5;

/// Tap `k` of the sun's shadow filter on the unit disc: the centre, four on
/// the rim, four between them at 0.72 and four under them at 0.36.
#[inline]
pub fn kernel_tap(k: usize) -> [f32; 2] {
    const TAPS: [[f32; 2]; KERNEL_TAPS] = [
        [0.000, 0.000],
        [0.951, 0.309],
        [-0.309, 0.951],
        [-0.951, -0.309],
        [0.309, -0.951],
        [0.327, 0.642],
        [-0.642, 0.327],
        [-0.327, -0.642],
        [0.642, -0.327],
        [0.342, 0.111],
        [-0.111, 0.342],
        [-0.342, -0.111],
        [0.111, -0.342],
    ];
    TAPS[k]
}

/// The turn of the sun's filter at cascade grid cell `g` (texels of the
/// world grid the cascade snaps to, as [`shadow_visibility`] finds it): an
/// interleaved gradient noise of its quarter texel, in radians, so the taps
/// never line up into bands and stay put on the surface as the camera
/// moves.
#[inline]
pub fn kernel_turn(g: [f32; 2]) -> f32 {
    const PERIOD: f32 = 64.0;
    let fract = |v: f32| v - v.floor();
    let wrap = |v: f32| v - (v / PERIOD).floor() * PERIOD;
    let cell = [(wrap(g[0]) * 4.0).floor(), (wrap(g[1]) * 4.0).floor()];
    6.283_185_5 * fract(52.982_918 * fract(cell[0] * 0.067_110_56 + cell[1] * 0.005_837_15))
}

/// The cascade whose tile a sun shadow at world point `p` is looked up in
/// first: the nearest that holds it.
#[inline]
pub fn shadow_cascade(frame: &FrameUniforms, p: [f32; 3]) -> Option<usize> {
    (0..SHADOW_CASCADES).find(|&c| in_cascade(cascade_point(frame, c, p)))
}

/// The share of the sun reaching cascade point `q` of cascade `c` with its
/// depth biased to `reference`: a disc of [`KERNEL_TAPS`] bilinear
/// comparisons `radius` texels across, turned by [`kernel_turn`]; where the
/// nearest texels of the first [`KERNEL_RING`] agree, their answer.
fn sun_filter(
    frame: &FrameUniforms,
    c: usize,
    q: [f32; 3],
    reference: f32,
    radius: f32,
    tex: &dyn SceneTextures,
) -> f32 {
    let tile = ShadowTile::cascade(frame, c);
    let e = tile.texel;
    let extra = frame.shadow[c * 4 + 3];
    let (u, v) = (q[0] * 0.5 + 0.5, 0.5 - q[1] * 0.5);
    let a = kernel_turn([u / e + extra[2], extra[3] - v / e]);
    let cs = [a.cos() * (radius * e), a.sin() * (radius * e)];
    let sn = [-cs[1], cs[0]];
    let at = |k: usize| {
        let d = kernel_tap(k);
        [
            u + d[0] * cs[0] + d[1] * sn[0],
            v + d[0] * cs[1] + d[1] * sn[1],
        ]
    };
    // The ring's nearest texels first: where they agree, so would the
    // filter.
    let mut agree = 0;
    for k in 0..KERNEL_RING {
        let [tu, tv] = at(k);
        if reference <= tile.depth((tu / e).floor(), (tv / e).floor(), tex) {
            agree += 1;
        }
    }
    if agree == KERNEL_RING {
        return 1.0;
    }
    if agree == 0 {
        return 0.0;
    }
    let mut sum = 0.0;
    for k in 0..KERNEL_TAPS {
        sum += tile.tap(at(k), reference, tex);
    }
    sum / KERNEL_TAPS as f32
}

/// How much of the directional light reaches world point `p` of a surface
/// whose unit geometric normal, turned toward the viewer, is `n`: `1.0`
/// lit, down to `1 - strength` in full shadow.
///
/// The point is looked up in the nearest cascade that holds it, nudged
/// along its normal by a texel more as the light grazes it, and compared
/// with a bias sized to the filter's footprint on the slope. The filter's
/// radius is the frame's penumbra in world units, held to between one and
/// four texels of the cascade. Within the outer tenth of a cascade it
/// cross-fades into the next, and past the last into full light.
pub fn shadow_visibility(
    frame: &FrameUniforms,
    p: [f32; 3],
    n: [f32; 3],
    tex: &dyn SceneTextures,
) -> f32 {
    let strength = frame.shadow_params[0];
    if strength <= 0.0 {
        return 1.0;
    }
    let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
    let nl = dot(n, l).clamp(0.0, 1.0);
    let sin_t = (1.0 - nl * nl).max(0.0).sqrt();
    let tan_t = (sin_t / nl.max(0.05)).min(8.0);
    let Some(first) = shadow_cascade(frame, p) else {
        return 1.0;
    };
    let mut visible = 0.0;
    let mut left = 1.0;
    for c in first..SHADOW_CASCADES {
        let extra = frame.shadow[c * 4 + 3];
        let q = cascade_point(frame, c, add(p, scale(n, extra[1] * (0.5 + 1.5 * sin_t))));
        if !in_cascade(q) {
            visible += left;
            break;
        }
        let radius = (frame.shadow_params[2] / extra[1]).clamp(1.0, 4.0);
        let reference = q[2] - extra[0] * (1.0 + 0.5 * radius * tan_t);
        let lit = sun_filter(frame, c, q, reference, radius, tex);
        let handed = ((q[0].abs().max(q[1].abs()) - 0.9) * 10.0).clamp(0.0, 1.0);
        visible += left * (1.0 - handed) * lit;
        left *= handed;
        if left <= 0.0 {
            break;
        }
        if c == SHADOW_CASCADES - 1 {
            visible += left;
        }
    }
    1.0 - strength * (1.0 - visible)
}

/// The tint the cascade debug view multiplies a lit fragment by in
/// cascade `c`: red, green, blue and yellow, nearest first.
#[inline]
pub fn cascade_tint(c: usize) -> [f32; 3] {
    match c {
        0 => [1.0, 0.35, 0.35],
        1 => [0.35, 1.0, 0.35],
        2 => [0.35, 0.35, 1.0],
        _ => [1.0, 1.0, 0.35],
    }
}

/// How much of a revealing material's fragment at `p` is drawn under
/// `frame`: none within the corridor from the eye to its
/// [`FrameUniforms::reveal`] target (a cone from the eye widening to the
/// radius at the target, a cylinder of it where the radius is negative),
/// stopping half the radius short of the target, all of it a quarter
/// radius outside.
pub fn reveal_keep(frame: &FrameUniforms, p: [f32; 3]) -> f32 {
    let r = frame.reveal;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let axis = sub([r[0], r[1], r[2]], eye);
    let len2 = dot(axis, axis).max(0.000001);
    let off = sub(p, eye);
    let t = dot(off, axis) / len2;
    let radius = r[3].abs() * if r[3] < 0.0 { 1.0 } else { t.clamp(0.0, 1.0) };
    let across = length(sub(off, scale(axis, t)));
    let inside = 1.0 - ((across / radius.max(0.000001) - 0.75) * 4.0).clamp(0.0, 1.0);
    let short_of = (1.0 - t) * len2.sqrt() / r[3].abs().max(0.000001);
    let before = ((short_of - 0.5) * 4.0).clamp(0.0, 1.0);
    if t > 0.0 { 1.0 - inside * before } else { 1.0 }
}

/// Whether fragment `f` of `material` is drawn: by its instance's fade,
/// the material's band, and a revealing material's [`reveal_keep`],
/// through [`dither_keeps`].
#[inline]
fn fade_keeps(frame: &FrameUniforms, material: &MaterialUniforms, f: &MeshFragment) -> bool {
    dither_keeps(f.fade, f.pixel)
        && (material.fade[0] >= 0.0 || dither_keeps(material.fade[0], f.pixel))
        && (material.flags() & MATERIAL_REVEAL == 0
            || frame.reveal[3] == 0.0
            || dither_keeps(reveal_keep(frame, f.world), f.pixel))
}

/// Texel `k` of shadow view `v` in the light map's shadow row
/// ([`SHADOW_VIEW_TEXELS`]).
#[inline]
pub fn shadow_view_texel(
    frame: &FrameUniforms,
    v: usize,
    k: usize,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let row = (LIGHT_MAP_SHADOW_ROW * LIGHT_MAP_WIDTH) as usize;
    let at = light_map_uv(row + v * SHADOW_VIEW_TEXELS + k, frame.light_params[3]);
    tex.sample(8, at, [0.0; 2], [0.0; 2])
}

/// The cube face of a point light's shadow direction `d` from the light
/// falls on: `+x`, `-x`, `+y`, `-y`, `+z`, `-z` by its longest axis.
#[inline]
pub fn cube_face(d: [f32; 3]) -> usize {
    let a = d.map(f32::abs);
    if a[0] >= a[1] && a[0] >= a[2] {
        usize::from(d[0] < 0.0)
    } else if a[1] >= a[2] {
        2 + usize::from(d[1] < 0.0)
    } else {
        4 + usize::from(d[2] < 0.0)
    }
}

/// How much of casting light `light`'s light, from `at`, reaches world
/// point `p` of a surface whose unit geometric normal, turned toward the
/// viewer, is `n`, lit from unit direction `l`: `1.0` lit, down to
/// `1 - strength` in full shadow. Lit where the light has no view, or
/// outside its view's tile.
///
/// A spot's view is its one; a point light's the cube face the point lies
/// toward. The point is nudged along its normal by half a texel at its
/// distance, up to two as the light grazes it, and compared with a bias
/// that grows with the slope across the filter and falls off with the
/// distance as the depth does.
pub fn light_visibility(
    frame: &FrameUniforms,
    light: usize,
    at: [f32; 3],
    p: [f32; 3],
    n: [f32; 3],
    l: [f32; 3],
    tex: &dyn SceneTextures,
) -> f32 {
    let record = light_texel(frame, light, 3, tex);
    if record[0] < 0.5 {
        return 1.0;
    }
    let to = sub(p, at);
    let face = if record[1] > 1.5 { cube_face(to) } else { 0 };
    let v = (record[0] - 1.0) as usize + face;
    let params = shadow_view_texel(frame, v, 5, tex);
    let d = length(to).max(1e-4);
    let nl = dot(n, l).clamp(0.0, 1.0);
    let sin_t = (1.0 - nl * nl).max(0.0).sqrt();
    let tan_t = (sin_t / nl.max(0.05)).min(8.0);
    let moved = add(p, scale(n, params[0] * d * (0.5 + 1.5 * sin_t)));
    let row = |k: usize| {
        let r = shadow_view_texel(frame, v, k, tex);
        r[0] * moved[0] + r[1] * moved[1] + r[2] * moved[2] + r[3]
    };
    let w = row(3);
    if w <= 1e-4 {
        return 1.0;
    }
    let q = [row(0) / w, row(1) / w, row(2) / w];
    if q[0].abs().max(q[1].abs()) >= 1.0 || q[2] < 0.0 || q[2] > 1.0 {
        return 1.0;
    }
    let reference = 1.0 - q[2] - params[1] * (1.0 + 2.0 * tan_t) / d;
    let lit =
        ShadowTile::view(frame, v, tex).tent([q[0] * 0.5 + 0.5, 0.5 - q[1] * 0.5], reference, tex);
    1.0 - params[3] * (1.0 - lit)
}

/// The shadow atlas texel of depth fragment `f` in `material` under
/// `frame` (its cascade's): the [`pack_depth`]ed depth from the light, or
/// `None` where a masked material, or an invisible instance, discards it.
pub fn shade_depth(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> Option<[f32; 4]> {
    shade_depth_hooked(frame, material, f, tex, None)
}

/// [`shade_depth`] in a material with `hooks`: also discarded where its
/// `clip` hook cuts it away.
pub fn shade_depth_hooked(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
    hooks: Option<&Hooked<'_>>,
) -> Option<[f32; 4]> {
    if !fade_keeps(frame, material, f) {
        return None;
    }
    let tint_a = f.color[3];
    if tint_a <= 0.0 {
        return None;
    }
    if material.alpha() == Alpha::Mask {
        let (uv, dx, dy) = f.uv_of(material, 0);
        let a = tex.sample(0, uv, dx, dy)[3]
            * material.base_color[3]
            * f.vertex_alpha(material)
            * tint_a;
        if a < material.mode[2] {
            return None;
        }
    }
    if let Some(h) = hooks
        && h.hooks
            .clip(&h.at(f.world, [0.0; 3], f.uv, frame.wind[1][3]))
    {
        return None;
    }
    let clip = frame.clip(f.world);
    Some(pack_depth(1.0 - clip[2] / clip[3]))
}

/// The largest displacement along either axis, in target coordinates, a
/// [`pack_motion`]ed texel holds; a larger one is held to it.
pub const MOTION_RANGE: f32 = 1.0;

/// How many of [`pack_depth`]'s steps a motion fragment's depth may be off
/// the view's and still be the surface it holds: the two passes place it
/// alike, so only their rounding differs.
const MOTION_DEPTH_SLACK: f32 = 2.0;

/// Displacement `d`, in target coordinates (`y` down), as an RGBA8 texel:
/// `x` in sixteen bits of red and green, `y` in blue and alpha, each the
/// code `1 + round((d / MOTION_RANGE * 0.5 + 0.5) * 65534)` (`d` held to
/// `±MOTION_RANGE`), its most significant byte first. Code zero, the
/// target's clear `[0.0; 4]`, is no motion.
#[inline]
pub fn pack_motion(d: [f32; 2]) -> [f32; 4] {
    let code = |v: f32| {
        let e = (v / MOTION_RANGE * 0.5 + 0.5).clamp(0.0, 1.0);
        let q = (e * 65534.0 + 0.5).floor() + 1.0;
        let hi = (q * (1.0 / 256.0)).floor();
        [hi / 255.0, (q - hi * 256.0) / 255.0]
    };
    let [x0, x1] = code(d[0]);
    let [y0, y1] = code(d[1]);
    [x0, x1, y0, y1]
}

/// The displacement a [`pack_motion`]ed texel holds, `None` for none.
#[inline]
pub fn unpack_motion(t: [f32; 4]) -> Option<[f32; 2]> {
    let b = |c: f32| (c * 255.0 + 0.5).floor();
    let qx = b(t[0]) * 256.0 + b(t[1]);
    if qx < 0.5 {
        return None;
    }
    let qy = b(t[2]) * 256.0 + b(t[3]);
    let v = |q: f32| ((q - 1.0) / 65534.0 - 0.5) * 2.0 * MOTION_RANGE;
    Some([v(qx), v(qy)])
}

/// Displacement `d` as a motion target's texel: as is, alpha one, in half
/// floats (`half`, whose clear `[0.0; 4]` is no motion), else
/// [`pack_motion`]ed.
#[inline]
pub fn motion_texel(d: [f32; 2], half: bool) -> [f32; 4] {
    if half {
        [d[0], d[1], 0.0, 1.0]
    } else {
        pack_motion(d)
    }
}

/// The displacement a [`motion_texel`] holds, `None` for none.
#[inline]
pub fn read_motion(t: [f32; 4], half: bool) -> Option<[f32; 2]> {
    if half {
        (t[3] > 0.5).then_some([t[0], t[1]])
    } else {
        unpack_motion(t)
    }
}

/// The motion target's texel of fragment `f`, which was at `was` in the
/// world the fill before, under `frame` and `motion`: `None` but where it
/// is the surface the view's depth (texture slot 6) holds at its pixel,
/// else ([`motion_texel`]) how far it moved on the target since, from
/// where it was (through `prev_view_proj`) to where it is, both without
/// their jitter. Where it was behind the camera the displacement is a whole
/// target, so the resolve keeps no history.
///
/// The vertex stage finds `was`: its instance's motion in the latest step
/// ([`SceneInstance::motion`]) times `motion.params[0]` back, and a swaying
/// material's vertex swayed by the wind of the fill before
/// ([`MotionUniforms::prev_wind`]) where it is swayed by this one's.
///
/// [`SceneInstance::motion`]: super::SceneInstance::motion
pub fn shade_motion(
    frame: &FrameUniforms,
    motion: &MotionUniforms,
    f: &MeshFragment,
    was: [f32; 3],
    tex: &dyn SceneTextures,
) -> Option<[f32; 4]> {
    let clip = frame.clip(f.world);
    let own = ((1.0 - clip[2] / clip[3]).clamp(0.0, 1.0) * DEPTH_STEPS).floor();
    let at = [f.pixel[0] * motion.texel[0], f.pixel[1] * motion.texel[1]];
    let held = unpack_depth(tex.sample(6, at, [0.0; 2], [0.0; 2])) * DEPTH_STEPS;
    if (own - held).abs() > MOTION_DEPTH_SLACK {
        return None;
    }
    let m = &motion.prev_view_proj;
    let q: [f32; 4] =
        core::array::from_fn(|i| m[i] * was[0] + m[4 + i] * was[1] + m[8 + i] * was[2] + m[12 + i]);
    let half = motion.params[3] > 0.5;
    if q[3] <= 0.000001 {
        return Some(motion_texel([MOTION_RANGE; 2], half));
    }
    let now = [
        clip[0] / clip[3] - motion.params[1],
        clip[1] / clip[3] - motion.params[2],
    ];
    let then = [q[0] / q[3], q[1] / q[3]];
    let d = [(now[0] - then[0]) * 0.5, (then[1] - now[1]) * 0.5];
    Some(motion_texel(d, half))
}

/// The share of the view's height a reflection spreads over on a surface
/// of roughness 1.
pub const SSR_SPREAD: f32 = 0.1;

/// The taps about the middle one a rough surface's reflection is spread
/// over.
pub const SSR_SPREAD_TAPS: usize = 8;

/// The screen's reflection at `pixel` ([`REFLECT_SLOT`]) of a surface
/// `roughness` rough, as light before the exposure, and how much of it
/// stands in for the environment's: none where the frame has none or
/// past the roughness it fades out at. `spread`, it is the mean of the
/// middle tap and [`SSR_SPREAD_TAPS`] over a disc [`SSR_SPREAD`] of the
/// view's height times the roughness across (spiralling a golden angle
/// apart from the pixel's interleaved gradient noise), each tap's light
/// weighed by its trust, the trust their mean.
fn screen_reflection(
    frame: &FrameUniforms,
    pixel: [f32; 2],
    roughness: f32,
    spread: bool,
    tex: &dyn SceneTextures,
) -> ([f32; 3], f32) {
    let r = frame.reflect;
    if r[0] <= 0.0 || roughness >= r[2] {
        return ([0.0; 3], 0.0);
    }
    let tap = |p: [f32; 2]| {
        tex.sample(
            REFLECT_SLOT,
            [p[0] * frame.occlusion[1], p[1] * frame.occlusion[2]],
            [0.0; 2],
            [0.0; 2],
        )
    };
    let mut s = tap(pixel);
    let reach = SSR_SPREAD * roughness / frame.occlusion[2].max(1e-6);
    if spread && reach > 0.5 {
        let turn =
            (52.982_918 * (0.067_110_56 * pixel[0] + 0.005_837_15 * pixel[1]).fract()).fract();
        let mut sum = [s[0] * s[3], s[1] * s[3], s[2] * s[3], s[3]];
        for k in 0..SSR_SPREAD_TAPS {
            let a = (k as f32 + turn) * 2.399_963_2;
            let rr = reach * ((k as f32 + 0.5) / SSR_SPREAD_TAPS as f32).sqrt();
            let t = tap([pixel[0] + a.cos() * rr, pixel[1] + a.sin() * rr]);
            for i in 0..3 {
                sum[i] += t[i] * t[3];
            }
            sum[3] += t[3];
        }
        let w = sum[3].max(1e-6);
        s = [
            sum[0] / w,
            sum[1] / w,
            sum[2] / w,
            sum[3] / (SSR_SPREAD_TAPS + 1) as f32,
        ];
    }
    let fade = 1.0 - ((roughness - r[1]) / (r[2] - r[1]).max(1e-4)).clamp(0.0, 1.0);
    let light = if frame.past_white() {
        [s[0], s[1], s[2]]
    } else {
        untonemap([s[0], s[1], s[2]])
    };
    let exposure = frame.camera[3].max(1e-6);
    (
        light.map(|v| v / exposure),
        (s[3] * r[0] * fade).clamp(0.0, 1.0),
    )
}

/// What reaches surface point `p` under the frame's water of the sun,
/// shining along `l`, and of the sky: the share of each color the water
/// over it leaves, the sun's along its slant down to it, the sky's
/// straight down; the sun's focused into caustics by the curvature of the
/// surface where its ray came through, `1 / |1 + d c g ∇²h|` for depth `d`
/// (to four units), refraction `c` of a quarter and the water's gain `g`
/// on it, each wave faded where a
/// pixel `foot` world units across cannot hold it. All of either above the
/// water or without one.
pub(super) fn under_water(
    frame: &FrameUniforms,
    p: [f32; 3],
    l: [f32; 3],
    foot: f32,
) -> ([f32; 3], [f32; 3]) {
    let [absorb_r, absorb_g, absorb_b, level] = frame.water[0];
    let [caustics, on, _, _] = frame.water[1];
    if on < 0.5 || p[1] >= level {
        return ([1.0; 3], [1.0; 3]);
    }
    let absorb = [absorb_r, absorb_g, absorb_b];
    let deep = level - p[1];
    let slant = deep / l[1].max(0.05);
    let sky = absorb.map(|a| (-a * deep).exp());
    let mut sun = absorb.map(|a| (-a * slant).exp());
    if caustics > 0.0 {
        let crossed = [p[0] + l[0] * slant, p[2] + l[2] * slant];
        let mut curve = 0.0f32;
        for wave in &frame.water_waves {
            let k = (wave[0] * wave[0] + wave[1] * wave[1]).sqrt();
            if k > 0.0 {
                let fade =
                    (core::f32::consts::TAU / (k * (foot * 2.0).max(1e-6)) - 1.0).clamp(0.0, 1.0);
                let phase = wave[0] * crossed[0] + wave[1] * crossed[1] - wave[2];
                curve -= k * k * wave[3] * fade * phase.sin();
            }
        }
        let focus = 1.0 + deep.min(4.0) * 0.25 * caustics * curve;
        let caustic = 1.0 / focus.abs().max(0.2);
        sun = sun.map(|s| s * caustic);
    }
    (sun, sky)
}

/// How much of a fragment `distance` from the eye, at height `at_y`, the
/// fog takes, the eye at height `eye_y`: one less the light the air left
/// between, past the fog's start. A fog that thins with height
/// (`light_color[3]` above `0.0`) is `fog[3]` thick at height `motion[1]`,
/// its depth along the ray the integral of that.
pub fn fog_amount(frame: &FrameUniforms, distance: f32, eye_y: f32, at_y: f32) -> f32 {
    let (density, start, k) = (frame.fog[3], frame.ambient[2], frame.light_color[3]);
    let through = (distance - start).max(0.0);
    if density <= 0.0 || through <= 0.0 {
        return 0.0;
    }
    let mut depth = density * through;
    if k > 0.0 {
        // Where the fogged part of the ray starts, and how far it rises.
        let y0 = eye_y + (at_y - eye_y) * (start.min(distance) / distance.max(1e-6));
        let a = k * (at_y - y0);
        let shape = if a.abs() < 1e-4 {
            1.0 - 0.5 * a
        } else {
            (1.0 - (-a).exp()) / a
        };
        depth *= (-k * (y0 - frame.motion[1])).min(80.0).exp() * shape;
    }
    1.0 - (-depth).exp()
}

/// The color of mesh fragment `f` in `material` under `frame`, premultiplied
/// linear light in `[0, 1]`, or `None` where the fragment is discarded:
///
/// - lit: Lambert diffuse and a GGX specular lobe (Smith height-correlated
///   visibility, Schlick Fresnel) from the light; the environment's
///   spherical-harmonic irradiance and prefiltered reflection, occluded by
///   the occlusion map and the view's ambient occlusion; emission; then
///   exposure and tone mapping;
/// - unlit: the color as is;
/// - sprite: the color as is, covering a disc across `uv`;
///
/// then fog. The base color is the material's times its map's times the
/// vertex color; a [`face_test`](MeshFragment::face_test)ed fragment of a
/// one-sided material that [`faces_away`] is discarded.
pub fn shade_mesh(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> Option<[f32; 4]> {
    shade_mesh_hooked(frame, material, f, tex, None)
}

/// [`shade_mesh`] in a material with `hooks`, each run where the mesh
/// programs run it.
pub fn shade_mesh_hooked(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
    hooks: Option<&Hooked<'_>>,
) -> Option<[f32; 4]> {
    if !fade_keeps(frame, material, f) {
        return None;
    }
    let camera = [frame.camera[0], frame.camera[1], frame.camera[2]];
    if f.face_test && material.flags() & MATERIAL_DOUBLE_SIDED == 0 && faces_away(f, camera) {
        return None;
    }
    let n_geom = normalize(f.normal);
    // An impostor's one view of the three, its texture coordinates.
    let picked;
    let f = if material.flags() & MATERIAL_IMPOSTOR != 0 {
        let c = f.vertex_color;
        let uv = [f.uv, f.uv1, [c[0], c[1]]][impostor_pick([c[2], c[3]], f.pixel)];
        picked = MeshFragment {
            uv,
            uv1: uv,
            vertex_color: [1.0; 4],
            ..*f
        };
        &picked
    } else {
        f
    };
    // Its texture coordinates moved over its height.
    let moved;
    let f = if material.flags() & MATERIAL_PARALLAX != 0
        && material.flags() & ((MATERIAL_UNMAPPED | MATERIAL_UV1) << 2) == 0
    {
        moved = MeshFragment {
            uv: parallax_uv(material, f, n_geom, camera, tex),
            ..*f
        };
        &moved
    } else {
        f
    };
    // A map the material does not bind is white, read or not.
    let sample = |slot: usize| {
        if material.flags() & (MATERIAL_UNMAPPED << slot) != 0 {
            return [1.0; 4];
        }
        let (uv, dx, dy) = f.uv_of(material, slot);
        tex.sample(slot, uv, dx, dy)
    };
    let factor = material.base_color;
    let texel = sample(0);
    let mut vertex = f.vertex_color;
    vertex[3] = f.vertex_alpha(material);
    let mut base: [f32; 4] = core::array::from_fn(|i| texel[i] * factor[i] * vertex[i]);
    let tint_a = f.color[3];
    if tint_a <= 0.0 {
        return None;
    }
    for (b, c) in base.iter_mut().zip(f.color).take(3) {
        *b *= c / tint_a;
    }
    // Where the occlusion is baked, an instance's alpha is its own share of
    // it, the instance covering whole.
    let baked = material.flags() & MATERIAL_VERTEX_OCCLUSION != 0;
    if !baked {
        base[3] *= tint_a;
    }
    let time = frame.wind[1][3];
    if let Some(h) = hooks {
        base = h.hooks.albedo(&h.at(f.world, n_geom, f.uv, time), base);
    }
    let mut a = if baked { 1.0 } else { tint_a };
    match material.alpha() {
        Alpha::Blend => a = base[3],
        Alpha::Mask if base[3] < material.mode[2] => return None,
        _ => {}
    }
    if let Some(h) = hooks
        && h.hooks.clip(&h.at(f.world, [0.0; 3], f.uv, time))
    {
        return None;
    }
    let to_eye = sub(camera, f.world);
    let distance = length(to_eye);
    let mut c = [base[0], base[1], base[2]];
    match material.shading() {
        Shading::Sprite => {
            a *= disc(f.uv);
            if a <= 0.0 {
                return None;
            }
        }
        // Glass is drawn by its own program; here as it is.
        Shading::Unlit | Shading::Glass => {}
        Shading::Lit => {
            let v = scale(to_eye, 1.0 / distance.max(1e-6));
            let bits = material.flags();
            let side = if bits & MATERIAL_DOUBLE_SIDED != 0 && dot(n_geom, v) < 0.0 {
                -1.0
            } else {
                1.0
            };
            let mut n = scale(n_geom, side);
            let params = material.params;
            // Where shadows are looked up: an impostor's surface at its
            // picture's depth off its quad, which does not shadow itself.
            let mut surface = f.world;
            if bits & MATERIAL_NORMAL_MAP != 0 {
                let m = sample(2);
                if bits & MATERIAL_IMPOSTOR != 0 {
                    let reach = (m[3] * 2.0 - 1.0)
                        * material.interior[0][3]
                        * length([f.tangent[0], f.tangent[1], f.tangent[2]]);
                    surface = add(f.world, scale(n_geom, reach));
                }
                let tn = [
                    (m[0] * 2.0 - 1.0) * params[2],
                    (m[1] * 2.0 - 1.0) * params[2],
                    m[2] * 2.0 - 1.0,
                ];
                let t = scale([f.tangent[0], f.tangent[1], f.tangent[2]], side);
                let t = sub(t, scale(n, dot(n, t)));
                let tl = length(t);
                if tl > 1e-6 {
                    let t = scale(t, 1.0 / tl);
                    let b = scale(cross(n, t), f.tangent[3] * side);
                    n = normalize(add(add(scale(t, tn[0]), scale(b, tn[1])), scale(n, tn[2])));
                }
            }
            if let Some(h) = hooks {
                n = normalize(h.hooks.normal(&h.at(f.world, n, f.uv, time)));
            }
            // The clear coat lies over the base, smooth over its flakes.
            let coated = bits & MATERIAL_COAT != 0;
            let coat = material.coat;
            let n_coat = n;
            let mut flake_wide = 0.0;
            if coated && coat[2] > 0.0 {
                (n, flake_wide) = flaked(n, f, coat);
            }
            // Behind a facade's windows, rooms.
            let rooms_on = bits & MATERIAL_INTERIOR != 0;
            let (wall, room) = if rooms_on {
                interior(material, f, n_geom, v, base[3] / tint_a, tex)
            } else {
                (1.0, [0.0; 3])
            };
            let mut layer_rough = 1.0;
            if bits & MATERIAL_TERRAIN != 0 {
                let (blend, rough, turned) = terrain(material, f, n_geom, n, tex);
                c = core::array::from_fn(|i| c[i] * blend[i]);
                layer_rough = rough;
                n = turned;
            }
            let mr = sample(1);
            let mut metallic = (params[0] * mr[2]).clamp(0.0, 1.0);
            let mut roughness = (params[1] * mr[1] * layer_rough).clamp(0.045, 1.0);
            // A window is dark glass: no diffuse, smooth, reflecting.
            if rooms_on {
                c = c.map(|c| c * wall);
                metallic *= wall;
                roughness += (0.05 - roughness) * (1.0 - wall);
            }
            if let Some(h) = hooks {
                let rm = h
                    .hooks
                    .surface(&h.at(f.world, n, f.uv, time), [roughness, metallic]);
                roughness = rm[0].clamp(0.045, 1.0);
                metallic = rm[1].clamp(0.0, 1.0);
            }
            // The occlusion map's, and the view's ambient occlusion where
            // this pixel is.
            // Read only while the view's occlusion or bounce light is on:
            // both weigh it by zero otherwise.
            let screen = if frame.occlusion[0] > 0.0 || frame.occlusion[3] > 0.0 {
                tex.sample(
                    7,
                    [
                        f.pixel[0] * frame.occlusion[1],
                        f.pixel[1] * frame.occlusion[2],
                    ],
                    [0.0; 2],
                    [0.0; 2],
                )
            } else {
                [1.0, 0.0, 0.0, 0.0]
            };
            let ambient_occlusion = 1.0 - frame.occlusion[0] * (1.0 - screen[0]);
            let occ_map = sample(3);
            let occlusion = (1.0 + params[3] * (occ_map[0] - 1.0))
                * ambient_occlusion
                * f.vertex_occlusion(material);
            let glow = sample(4);
            // A lightmap's baked lamps stand in the emission's map.
            let lamps = bits & MATERIAL_BAKED_LAMPS != 0;
            let mut emissive: [f32; 3] = if lamps {
                core::array::from_fn(|i| material.emissive[i])
            } else {
                core::array::from_fn(|i| glow[i] * material.emissive[i])
            };
            if rooms_on {
                emissive = core::array::from_fn(|i| room[i] * emissive[i]);
            }
            if let Some(h) = hooks {
                emissive = h.hooks.emission(&h.at(f.world, n, f.uv, time), emissive);
            }

            // A turned-down specular dims a dielectric's reflection, at
            // every angle; a metal's stays.
            let specular = 1.0 - material.emissive[3];
            let f0 = mix3([0.04 * specular; 3], c, metallic);
            let f90 = specular + (1.0 - specular) * metallic;
            let albedo = scale(c, 1.0 - metallic);
            if lamps {
                let lamp = unpack_lamp(glow);
                for i in 0..3 {
                    emissive[i] += albedo[i] * lamp[i];
                }
            }
            let alpha = roughness * roughness;
            let variance = 0.15 * (dot(f.normal_dx, f.normal_dx) + dot(f.normal_dy, f.normal_dy));
            let a2 = (alpha * alpha + (2.0 * variance).min(0.2) + flake_wide).clamp(0.0, 1.0);
            let coat_rough = coat[1].clamp(0.045, 1.0);
            let coat_a2 = (coat_rough.powi(4) + (2.0 * variance).min(0.2)).clamp(0.0, 1.0);
            let nv = dot(n, v).max(0.0001);
            // A sheen over the rest dims it by as much as it reflects.
            let sheen = material.sheen;
            let sheened = bits & MATERIAL_SHEEN != 0;
            let sheen_rough = sheen[3].clamp(0.07, 1.0);
            let sheen_a = sheen_rough * sheen_rough;
            let sheen_e = if sheened {
                sheen_albedo(nv, sheen_rough)
            } else {
                0.0
            };
            let under = 1.0 - sheen[0].max(sheen[1]).max(sheen[2]) * sheen_e;

            let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
            let nl = dot(n, l).max(0.0);
            let len3 = |d: [f32; 3]| dot(d, d).sqrt();
            let foot = len3(f.world_dx).max(len3(f.world_dy));
            let (sun_through, sky_through) = under_water(frame, f.world, l, foot);
            let mut color = [0.0f32; 3];
            if nl > 0.0 {
                let mut shadow = shadow_visibility(frame, surface, scale(n_geom, side), tex);
                // A lightmap's baked sun, past the cascades' reach as well,
                // shaped by its distance field where it holds one.
                if material.flags() & MATERIAL_BAKED_SUN != 0 {
                    let size = [material.parallax[2], material.parallax[3]];
                    let (dx, dy) = if bits & (MATERIAL_UV1 << 3) != 0 {
                        (f.uv1_dx, f.uv1_dy)
                    } else {
                        (f.uv_dx, f.uv_dy)
                    };
                    let span =
                        |d: [f32; 2]| ((d[0] * size[0]).powi(2) + (d[1] * size[1]).powi(2)).sqrt();
                    let footprint = span(dx).max(span(dy));
                    shadow = shadow.min(super::sun_from_field(
                        occ_map[1], occ_map[2], occ_map[3], footprint,
                    ));
                }
                let h = normalize(add(l, v));
                let nh = dot(n, h).max(0.0);
                let vh = dot(v, h).max(0.0);
                let k = (1.0 - vh).powf(5.0);
                let spec = ggx(nh, a2) * smith(nv, nl, a2);
                let e = frame.light_dir[3] * nl * shadow;
                for i in 0..3 {
                    let fresnel = f0[i] + (f90 - f0[i]) * k;
                    let brdf = (1.0 - fresnel) * albedo[i] + fresnel * (spec * PI);
                    color[i] = brdf * under * (frame.light_color[i] * e) * sun_through[i];
                }
                if sheened {
                    let lobe = sheen_lobe(nh, nl, nv, sheen_a) * frame.light_dir[3] * shadow;
                    for i in 0..3 {
                        color[i] += sheen[i] * lobe * frame.light_color[i] * sun_through[i];
                    }
                }
                if coated {
                    let (through, lit) = coat_by(n_coat, v, l, coat[0], coat_a2);
                    for i in 0..3 {
                        color[i] = color[i] * through
                            + frame.light_color[i]
                                * (frame.light_dir[3] * shadow * lit)
                                * sun_through[i];
                    }
                }
            }

            // The point and spot lights the cluster it is in lists.
            let (first, listed) = if frame.light_params[0] > 0.0 {
                cluster_span(frame, cluster_of(frame, f.world), tex)
            } else {
                (0, 0)
            };
            for e in first..first + listed {
                let light = cluster_entry(frame, e, tex);
                // Past its reach or behind the surface, the rest of its
                // record is never read.
                let lp = light_texel(frame, light, 0, tex);
                let to = sub([lp[0], lp[1], lp[2]], f.world);
                let d2 = dot(to, to).max(0.0001);
                if d2 >= lp[3] * lp[3] || dot(n, to) <= 0.0 {
                    continue;
                }
                let lc = light_texel(frame, light, 1, tex);
                if lc[3] < -2.5 {
                    let ea = light_texel(frame, light, 2, tex);
                    let eb = light_texel(frame, light, 3, tex);
                    let lit = rect_lit(
                        (f.world, n, v),
                        (
                            [lp[0], lp[1], lp[2]],
                            lp[3],
                            [ea[0], ea[1], ea[2]],
                            [eb[0], eb[1], eb[2]],
                        ),
                        (f0, f90, albedo, a2, nv),
                    );
                    for i in 0..3 {
                        color[i] += lit[i] * under * lc[i];
                    }
                    continue;
                }
                let ld = if lc[3] > -1.5 {
                    light_texel(frame, light, 2, tex)
                } else {
                    [0.0; 4]
                };
                let ll = scale(to, 1.0 / d2.sqrt());
                let q = d2 / (lp[3] * lp[3]);
                let window = (1.0 - q * q).clamp(0.0, 1.0);
                let falloff = window * window / d2.max(0.01);
                let mut cone = 1.0;
                if lc[3] > -1.5 {
                    let t = ((0.0 - dot(ll, [ld[0], ld[1], ld[2]]) - lc[3])
                        / (ld[3] - lc[3]).max(0.0001))
                    .clamp(0.0, 1.0);
                    cone = t * t;
                }
                let nl = dot(n, ll).max(0.0);
                if falloff * cone > 0.0 && nl > 0.0 {
                    let at = [lp[0], lp[1], lp[2]];
                    let shadow = if lp[3] < 0.0 {
                        light_visibility(frame, light, at, surface, scale(n_geom, side), ll, tex)
                    } else {
                        1.0
                    };
                    let h = normalize(add(ll, v));
                    let nh = dot(n, h).max(0.0);
                    let vh = dot(v, h).max(0.0);
                    let k = (1.0 - vh).powf(5.0);
                    let spec = ggx(nh, a2) * smith(nv, nl, a2);
                    let (through, coat_lit) = if coated {
                        coat_by(n_coat, v, ll, coat[0], coat_a2)
                    } else {
                        (1.0, 0.0)
                    };
                    let lobe = if sheened {
                        sheen_lobe(nh, nl, nv, sheen_a)
                    } else {
                        0.0
                    };
                    for i in 0..3 {
                        let fresnel = f0[i] + (f90 - f0[i]) * k;
                        let brdf = (1.0 - fresnel) * albedo[i] + fresnel * (spec * PI);
                        color[i] += ((brdf * nl * under + sheen[i] * lobe) * through + coat_lit)
                            * (lc[i] * (falloff * cone * shadow));
                    }
                }
            }

            let irradiance = sh_irradiance(&frame.sh, n);
            let r = sub(scale(n, 2.0 * dot(n, v)), v);
            let lod = roughness * (ENV_LEVELS - 1) as f32;
            let dir = env_direction_uv(r);
            let k0 = lod.floor();
            let k1 = (k0 + 1.0).min((ENV_LEVELS - 1) as f32);
            // Read only while reflections are on: they weigh it by zero
            // otherwise.
            let prefiltered = if frame.ambient[1] > 0.0 {
                let e0 = tex.sample(5, env_atlas_uv(dir, k0), [0.0; 2], [0.0; 2]);
                let e1 = tex.sample(5, env_atlas_uv(dir, k1), [0.0; 2], [0.0; 2]);
                mix3([e0[0], e0[1], e0[2]], [e1[0], e1[1], e1[2]], lod - k0)
            } else {
                [0.0; 3]
            };
            let ab = env_brdf(roughness, nv);
            let spec_occ = ((nv + occlusion).powf((-16.0 * roughness - 1.0).exp2()) - 1.0
                + occlusion)
                .clamp(0.0, 1.0);
            let ambient = frame.ambient;
            // The probes' light where they hold the point, else the
            // environment's.
            let probed = probe_irradiance(
                &frame.probes,
                |i| {
                    let first = LIGHT_MAP_PROBE_ROW as usize * LIGHT_MAP_WIDTH as usize;
                    let uv = light_map_uv(first + i, frame.probes[PROBE_CASCADES][3]);
                    tex.sample(LIGHT_MAP_SLOT, uv, [0.0; 2], [0.0; 2])
                },
                f.world,
                n,
            );
            let (probed, share) = probed.unwrap_or(([0.0; 3], 0.0));
            let diffuse: [f32; 3] =
                core::array::from_fn(|i| probed[i] + irradiance[i] * ambient[0] * (1.0 - share));
            // The screen's reflection where it found one, faded into the
            // environment's as the surface roughens: the light the fill
            // before drew, its exposure and curve undone.
            let (mirrored, trust) = screen_reflection(frame, f.pixel, roughness, true, tex);
            // The coat's own reflection, of the environment along its
            // normal's mirror and of the screen, over what it lets through.
            let (coat_through, coat_reflected) = if coated {
                let cnv = dot(n_coat, v).max(0.0001);
                let through = 1.0 - (0.04 + 0.96 * (1.0 - cnv).powf(5.0)) * coat[0];
                let cr = sub(scale(n_coat, 2.0 * dot(n_coat, v)), v);
                let clod = coat_rough * (ENV_LEVELS - 1) as f32;
                let cdir = env_direction_uv(cr);
                let c0 = clod.floor();
                let c1 = (c0 + 1.0).min((ENV_LEVELS - 1) as f32);
                let seen = if frame.ambient[1] > 0.0 {
                    let e0 = tex.sample(5, env_atlas_uv(cdir, c0), [0.0; 2], [0.0; 2]);
                    let e1 = tex.sample(5, env_atlas_uv(cdir, c1), [0.0; 2], [0.0; 2]);
                    mix3([e0[0], e0[1], e0[2]], [e1[0], e1[1], e1[2]], clod - c0)
                } else {
                    [0.0; 3]
                };
                let cab = env_brdf(coat_rough, cnv);
                let weight = (0.04 * cab[0] + cab[1]) * coat[0];
                let (m, t) = screen_reflection(frame, f.pixel, coat_rough, false, tex);
                let reflected: [f32; 3] = core::array::from_fn(|i| {
                    let r = seen[i] * weight * (spec_occ * ambient[1]);
                    if t > 0.0 {
                        r + (m[i] * weight - r) * t
                    } else {
                        r
                    }
                });
                (through, reflected)
            } else {
                (1.0, [0.0; 3])
            };
            for i in 0..3 {
                let weight = f0[i] * ab[0] + ab[1] * f90;
                let mut reflected = prefiltered[i] * weight * (spec_occ * ambient[1]);
                if trust > 0.0 {
                    reflected += (mirrored[i] * weight - reflected) * trust;
                }
                color[i] += ((albedo[i] * diffuse[i] * occlusion
                    + albedo[i] * screen[i + 1] * frame.occlusion[3]
                    + reflected)
                    * under
                    + sheen[i] * sheen_e * diffuse[i] * occlusion)
                    * sky_through[i]
                    * coat_through
                    + coat_reflected[i] * sky_through[i]
                    + emissive[i];
            }
            // The cascade debug view: each cascade's fragments tinted.
            if frame.shadow_params[0] > 0.0
                && frame.shadow_params[3] > 0.5
                && let Some(k) = shadow_cascade(frame, f.world)
            {
                let tint = cascade_tint(k);
                color = core::array::from_fn(|i| color[i] * tint[i]);
            }
            c = scale(color, frame.camera[3]);
            if !frame.past_white() {
                c = tonemap(c);
            }
        }
    }
    if frame.past_white() && material.shading() != Shading::Lit {
        c = untonemap(c);
    }
    let fog = fog_amount(frame, distance, camera[1], f.world[1]);
    let lit: [f32; 3] = core::array::from_fn(|i| {
        let v = c[i] + (frame.fog[i] - c[i]) * fog;
        if frame.past_white() {
            v.clamp(0.0, PAST_WHITE)
        } else {
            v.clamp(0.0, 1.0)
        }
    });
    Some([lit[0] * a, lit[1] * a, lit[2] * a, a])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revealing_fragment_goes_on_the_way_to_the_target_and_nowhere_else() {
        let frame = FrameUniforms {
            camera: [0.0, 0.0, 10.0, 1.0],
            reveal: [0.0, 0.0, 0.0, 2.0],
            ..FrameUniforms::default()
        };
        let keep = |p: [f32; 3]| reveal_keep(&frame, p);
        // On the way, gone; off to the side of the cone there, kept.
        assert_eq!(keep([0.0, 0.0, 5.0]), 0.0);
        assert_eq!(keep([0.3, 0.2, 5.0]), 0.0);
        assert_eq!(keep([1.5, 0.0, 5.0]), 1.0);
        // Within half the radius of the target, behind it, or behind the
        // eye, kept.
        assert_eq!(keep([0.0, 0.0, 0.5]), 1.0);
        assert_eq!(keep([0.0, 0.0, -3.0]), 1.0);
        assert_eq!(keep([0.0, 0.0, 12.0]), 1.0);
        // Its edge goes from one to the other.
        let edge = keep([0.85, 0.0, 5.0]);
        assert!(edge > 0.0 && edge < 1.0, "{edge}");
        // As a cylinder, as wide near the eye as at the target.
        let flat = FrameUniforms {
            reveal: [0.0, 0.0, 0.0, -2.0],
            ..frame
        };
        assert_eq!(reveal_keep(&flat, [1.2, 0.0, 9.0]), 0.0);
        assert_eq!(reveal_keep(&frame, [1.2, 0.0, 9.0]), 1.0);
    }

    #[test]
    fn every_curve_rises_from_black_into_white_and_stays_in_range() {
        use crate::scene::ToneCurve;
        for curve in [
            ToneCurve::Neutral,
            ToneCurve::Reinhard,
            ToneCurve::Aces,
            ToneCurve::Agx,
            ToneCurve::Filmic,
            ToneCurve::Linear,
        ] {
            assert!(tone_curve([0.0; 3], curve)[1] < 0.01, "{curve:?}");
            let mut last = -1.0;
            for k in 0..64 {
                let v = 0.01 * 1.25f32.powi(k);
                let c = tone_curve([v; 3], curve);
                assert!(c.iter().all(|x| (0.0..=1.0).contains(x)), "{curve:?} {c:?}");
                assert!(c[1] >= last - 1e-4, "{curve:?} falls at {v}");
                last = c[1];
            }
            assert!(last > 0.8, "{curve:?} reaches {last}");
            assert_eq!(ToneCurve::of_code(f32::from(curve as u8)), curve);
        }
    }

    /// Every texture white and the environment black.
    struct Plain;

    impl SceneTextures for Plain {
        fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            if slot == 5 {
                [0.0, 0.0, 0.0, 1.0]
            } else {
                [1.0; 4]
            }
        }
    }

    fn frame() -> FrameUniforms {
        FrameUniforms {
            camera: [0.0, 0.0, 5.0, 1.0],
            light_dir: [0.0, 1.0, 0.0, 1.0],
            light_color: [1.0; 4],
            ambient: [1.0, 1.0, 0.0, 0.0],
            ..FrameUniforms::default()
        }
    }

    fn material(shading: Shading) -> MaterialUniforms {
        MaterialUniforms {
            base_color: [0.5, 0.25, 0.75, 1.0],
            params: [0.0, 1.0, 1.0, 1.0],
            mode: [shading as u8 as f32, 0.0, 0.5, 0.0],
            ..MaterialUniforms::default()
        }
    }

    fn fragment(normal: [f32; 3], uv: [f32; 2]) -> MeshFragment {
        MeshFragment {
            normal,
            uv,
            color: [1.0; 4],
            tangent: [1.0, 0.0, 0.0, 1.0],
            ..MeshFragment::default()
        }
    }

    #[test]
    fn a_face_toward_the_light_is_brighter_than_one_away() {
        let m = material(Shading::Lit);
        let lit = shade_mesh(&frame(), &m, &fragment([0.0, 1.0, 0.0], [0.5; 2]), &Plain).unwrap();
        let dark = shade_mesh(&frame(), &m, &fragment([0.0, -1.0, 0.0], [0.5; 2]), &Plain).unwrap();
        assert!(lit[0] > 0.3 && dark[0] < 0.01, "{lit:?} {dark:?}");
        assert_eq!(lit[3], 1.0);
    }

    /// Slot 4 a baked lamp texel, the rest white, the environment black.
    struct Lamps([u8; 4]);

    impl SceneTextures for Lamps {
        fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            match slot {
                4 => self.0.map(|c| f32::from(c) / 255.0),
                5 => [0.0, 0.0, 0.0, 1.0],
                _ => [1.0; 4],
            }
        }
    }

    #[test]
    fn baked_lamps_light_the_diffuse_color_in_place_of_the_emission_map() {
        assert_eq!(super::super::pack_lamp([0.0; 3]), [0; 4]);
        for l in [[1.0, 0.5, 0.25], [12.0, 3.0, 0.01], [0.02, 0.01, 0.0]] {
            let back = unpack_lamp(super::super::pack_lamp(l).map(|c| f32::from(c) / 255.0));
            for i in 0..3 {
                assert!(
                    (back[i] - l[i]).abs() <= l[0].max(l[1]) * 0.01 + 1e-3,
                    "{l:?} {back:?}"
                );
            }
        }
        let mut fr = frame();
        fr.light_dir[3] = 0.0;
        fr.ambient = [0.0; 4];
        let mut m = material(Shading::Lit);
        m.emissive = [0.1, 0.0, 0.0, 0.0];
        let f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        let glow = Lamps(super::super::pack_lamp([2.0, 1.0, 0.0]));
        let plain = shade_mesh(&fr, &m, &f, &glow).unwrap();
        m.mode[3] = MATERIAL_BAKED_LAMPS as f32;
        let baked = shade_mesh(&fr, &m, &f, &glow).unwrap();
        // The emission's map read as a color, then as the lamps' light on
        // the base color, tone mapped.
        assert!(plain[0] < 0.2 && plain[1] < 0.01, "{plain:?}");
        let want = tonemap([0.1 + 0.5 * 2.0, 0.25 * 1.0, 0.0]);
        for i in 0..3 {
            assert!((baked[i] - want[i]).abs() < 0.03, "{baked:?} {want:?}");
        }
    }

    #[test]
    fn a_rough_white_surface_under_white_light_reflects_about_its_color() {
        let mut m = material(Shading::Lit);
        m.base_color = [0.5, 0.5, 0.5, 1.0];
        let f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        let mut fr = frame();
        fr.camera = [0.0, 5.0, 0.0, 1.0];
        let c = shade_mesh(&fr, &m, &f, &Plain).unwrap();
        // Diffuse 0.48, a little specular, through the neutral curve.
        assert!((c[0] - 0.5).abs() < 0.06, "{c:?}");
    }

    #[test]
    fn the_water_takes_the_sun_along_its_slant_and_focuses_it_where_it_curves() {
        let mut f = FrameUniforms::default();
        let up = [0.0, 1.0, 0.0];
        f.water = [[0.5, 0.1, 0.05, 1.0], [0.0, 1.0, 0.0, 0.0]];
        // Above the water, and without one, all of both.
        assert_eq!(
            under_water(&f, [0.0, 1.5, 0.0], up, 0.01),
            ([1.0; 3], [1.0; 3])
        );
        let (sun, sky) = under_water(&f, [0.0, -1.0, 0.0], up, 0.01);
        assert!((sky[0] - (-1.0f32).exp()).abs() < 1e-6 && sun == sky);
        // A low sun crosses more water than the sky's straight path.
        let low = normalize([1.0, 0.5, 0.0]);
        let (sun, sky) = under_water(&f, [0.0, -1.0, 0.0], low, 0.01);
        assert!(sun[0] < sky[0] && sun[2] < sky[2]);
        // Under a crest (the height's curvature negative) the sun gathers;
        // under a trough it spreads.
        f.water[1][0] = 1.0;
        let k = 2.0;
        f.water_waves[0] = [k, 0.0, 0.0, 0.3];
        let at = |x: f32| under_water(&f, [x, 0.0, 0.0], up, 0.01).0[1] / (-0.1f32).exp();
        let (crest, trough) = (
            at(core::f32::consts::FRAC_PI_2 / k),
            at(-core::f32::consts::FRAC_PI_2 / k),
        );
        assert!(
            crest > 1.3 && trough < 0.85,
            "{crest} under a crest, {trough} under a trough"
        );
        // A pixel too wide for the wave sees none of it.
        assert!(
            (under_water(&f, [0.7, 0.0, 0.0], up, 4.0).0[1] / (-0.1f32).exp() - 1.0).abs() < 1e-5
        );
    }

    #[test]
    fn a_surface_without_specular_reflects_its_diffuse_alone() {
        let mut m = material(Shading::Lit);
        m.base_color = [0.5, 0.5, 0.5, 1.0];
        m.params[1] = 0.3;
        let f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        let mut fr = frame();
        fr.camera = [0.0, 5.0, 0.0, 1.0];
        let shiny = shade_mesh(&fr, &m, &f, &Plain).unwrap();
        m.emissive[3] = 1.0;
        let matte = shade_mesh(&fr, &m, &f, &Plain).unwrap();
        // The light straight down onto it, seen from above: half of it,
        // through the neutral curve, and no highlight or reflection.
        let want = tonemap([0.5; 3]);
        assert!((matte[0] - want[0]).abs() < 1e-6, "{matte:?} {want:?}");
        assert!(shiny[0] > matte[0] + 0.05, "{shiny:?} {matte:?}");
        // A metal's reflection stays.
        m.params[0] = 1.0;
        let metal = shade_mesh(&fr, &m, &f, &Plain).unwrap();
        assert!(metal[0] > 0.1, "{metal:?}");
    }

    #[test]
    fn fog_begins_at_its_start_and_thickens_past_it() {
        let m = material(Shading::Unlit);
        let mut fr = frame();
        fr.fog = [1.0, 0.0, 0.0, 0.5];
        fr.ambient[2] = 6.0;
        let at = |z: f32| {
            let mut f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
            f.world = [0.0, 0.0, 5.0 - z];
            shade_mesh(&fr, &m, &f, &Plain).unwrap()
        };
        // Five from the eye: clear. Eight: two past the start, fogged by
        // 1 - e^-1.
        let clear = at(5.0);
        assert!((clear[1] - 0.25).abs() < 1e-5, "{clear:?}");
        let fogged = at(8.0);
        let k = 1.0 - (-1.0f32).exp();
        assert!((fogged[1] - 0.25 * (1.0 - k)).abs() < 1e-5, "{fogged:?}");
    }

    #[test]
    fn a_fog_thinning_with_height_is_thick_below_its_height_and_thin_above() {
        let mut fr = frame();
        // Thin enough that none of it saturates.
        fr.fog = [1.0, 0.0, 0.0, 0.01];
        // Level with the eye at its height: as a fog that does not thin.
        let even = fog_amount(&fr, 10.0, 0.0, 0.0);
        fr.light_color[3] = 0.5;
        let level = fog_amount(&fr, 10.0, 0.0, 0.0);
        assert!((level - even).abs() < 1e-6, "{level} against {even}");
        // Four metres up, thinner; four down, thicker.
        let above = fog_amount(&fr, 10.0, 4.0, 4.0);
        let below = fog_amount(&fr, 10.0, -4.0, -4.0);
        assert!(
            above < level * 0.2 && below > level * 3.0,
            "{above} {level} {below}"
        );
        // Looking up out of it: between the two.
        let up = fog_amount(&fr, 10.0, 0.0, 8.0);
        assert!(up < level && up > above, "{up}");
        // Its height moves it.
        fr.motion[1] = 4.0;
        assert!((fog_amount(&fr, 10.0, 4.0, 4.0) - level).abs() < 1e-6);
        // Nothing before its start.
        fr.ambient[2] = 20.0;
        assert_eq!(fog_amount(&fr, 10.0, 4.0, 4.0), 0.0);
    }

    #[test]
    fn a_packed_depth_survives_an_8_bit_target() {
        for z in [0.0, 1.0, 0.5, 0.123_456_7, 0.999_999, 1.0e-7] {
            let texel = pack_depth(z).map(|c| (c * 255.0).round() / 255.0);
            assert!((unpack_depth(texel) - z).abs() < 1.0e-7, "{z}");
        }
        // The cleared atlas reads as farthest.
        assert_eq!(unpack_depth([1.0; 4]), 1.0);
    }

    /// One cascade over x and z in [-1, 1], looking down from depth 0 at
    /// y = 1 to depth 1 at y = -1, its atlas every texel at `occluder`
    /// depth.
    struct Atlas(f32);

    impl SceneTextures for Atlas {
        fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            if slot == 6 {
                pack_depth(self.0)
            } else {
                [1.0; 4]
            }
        }
    }

    fn shadowed_frame() -> FrameUniforms {
        let mut f = frame();
        f.shadow_params = [1.0, 1.0 / 64.0, 0.0, 0.0];
        f.shadow_atlas = [0.5, 0.5, 0.0, 0.0];
        for c in 0..SHADOW_CASCADES {
            let k = (1 << c) as f32;
            f.shadow[c * 4] = [1.0 / k, 0.0, 0.0, 0.0];
            f.shadow[c * 4 + 1] = [0.0, 0.0, -1.0 / k, 0.0];
            f.shadow[c * 4 + 2] = [0.0, -0.5, 0.0, 0.5];
            f.shadow[c * 4 + 3] = [0.001, 2.0 * k / 64.0, 0.0, 0.0];
        }
        f
    }

    #[test]
    fn a_point_behind_an_occluder_is_in_shadow_and_one_before_it_is_lit() {
        let f = shadowed_frame();
        let up = [0.0, 1.0, 0.0];
        // An occluder at y = 0 (depth 0.5): the ground below is shadowed.
        assert_eq!(
            shadow_visibility(&f, [0.1, -0.5, 0.2], up, &Atlas(0.5)),
            0.0
        );
        assert_eq!(shadow_visibility(&f, [0.1, 0.5, 0.2], up, &Atlas(0.5)), 1.0);
        // The occluder itself does not shadow its own surface.
        assert_eq!(shadow_visibility(&f, [0.1, 0.0, 0.2], up, &Atlas(0.5)), 1.0);
        // Half the strength, half the darkness; past every cascade, lit.
        let mut half = f;
        half.shadow_params[0] = 0.5;
        assert_eq!(
            shadow_visibility(&half, [0.1, -0.5, 0.2], up, &Atlas(0.5)),
            0.5
        );
        assert_eq!(
            shadow_visibility(&f, [9.0, -0.5, 0.2], up, &Atlas(0.5)),
            1.0
        );
        // Near a cascade's rim the next one takes over, still shadowed.
        assert_eq!(
            shadow_visibility(&f, [0.97, -0.5, 0.2], up, &Atlas(0.5)),
            0.0
        );
    }

    /// An occluder over world `x < 0` at depth 0.5 in every cascade's tile
    /// of a 2 × 2 atlas, the tiles centred alike.
    struct HalfOccluded;

    impl SceneTextures for HalfOccluded {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            if slot != 6 {
                return [1.0; 4];
            }
            let local = (uv[0] * 2.0).fract();
            pack_depth(if local < 0.5 { 0.5 } else { 1.0 })
        }
    }

    /// How wide, in world units, the sun's penumbra is across the edge of
    /// [`HalfOccluded`] for cascade 0 reaching `extent` across the light,
    /// the light straight down.
    fn penumbra(extent: f32, softness: f32) -> f32 {
        let mut f = frame();
        f.shadow_params = [1.0, 1.0 / 64.0, softness, 0.0];
        f.shadow_atlas = [0.5, 0.5, 0.0, 0.0];
        f.shadow[0] = [1.0 / extent, 0.0, 0.0, 0.0];
        f.shadow[1] = [0.0, 0.0, -1.0 / extent, 0.0];
        f.shadow[2] = [0.0, -0.5, 0.0, 0.5];
        f.shadow[3] = [0.0001, 2.0 * extent / 64.0, 0.0, 0.0];
        let up = [0.0, 1.0, 0.0];
        let at = |x: f32| shadow_visibility(&f, [x, -0.5, 0.013], up, &HalfOccluded);
        let (mut dark, mut lit) = (f32::MAX, f32::MIN);
        for k in 0..=400 {
            let x = -0.5 + k as f32 * 0.0025;
            let v = at(x);
            if v > 0.05 {
                dark = dark.min(x);
            }
            if v < 0.95 {
                lit = lit.max(x);
            }
        }
        lit - dark
    }

    #[test]
    fn a_penumbra_keeps_its_world_width_across_cascades() {
        // Texels of 3 and 6 cm: a penumbra 10 cm across keeps its width
        // within the filter's own texel either side.
        let (near, far) = (penumbra(1.0, 0.1), penumbra(2.0, 0.1));
        assert!(near > 0.15 && far > 0.15, "{near} {far}");
        assert!(far < near * 1.4, "{near} {far}");
        // Without a penumbra, a texel either side.
        let (near, far) = (penumbra(1.0, 0.0), penumbra(2.0, 0.0));
        assert!(near < 0.1 && far < 0.2, "{near} {far}");
    }

    #[test]
    fn the_filter_turns_by_the_world_grid_and_its_taps_fill_the_disc() {
        for k in 0..KERNEL_TAPS {
            let d = kernel_tap(k);
            assert!(d[0] * d[0] + d[1] * d[1] <= 1.0001, "{k}: {d:?}");
        }
        // A quarter texel steps the turn; the grid's period repeats it.
        let a = kernel_turn([3.1, 7.6]);
        assert_eq!(a, kernel_turn([3.1 + 64.0, 7.6 - 128.0]));
        assert_ne!(a, kernel_turn([3.4, 7.6]));
        assert!((0.0..6.3).contains(&a));
    }

    #[test]
    fn the_cascade_debug_view_tints_each_cascade() {
        let mut fr = shadowed_frame();
        fr.camera = [0.0, 5.0, 0.0, 1.0];
        let m = material(Shading::Lit);
        let mut f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        f.world = [0.1, 0.5, 0.2];
        let plain = shade_mesh(&fr, &m, &f, &Atlas(1.0)).unwrap();
        fr.shadow_params[3] = 1.0;
        let near = shade_mesh(&fr, &m, &f, &Atlas(1.0)).unwrap();
        f.world = [1.5, 0.5, 0.2];
        let next = shade_mesh(&fr, &m, &f, &Atlas(1.0)).unwrap();
        assert!(
            near[0] > near[1] * 1.5 && (near[0] - plain[0]).abs() < 0.05,
            "{near:?} {plain:?}"
        );
        assert!(next[1] > next[0] * 1.5, "{next:?}");
    }

    #[test]
    fn a_shadow_darkens_only_the_direct_light() {
        let mut fr = shadowed_frame();
        fr.camera = [0.0, 5.0, 0.0, 1.0];
        let m = material(Shading::Lit);
        let mut f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        f.world = [0.1, -0.5, 0.2];
        let shadowed = shade_mesh(&fr, &m, &f, &Atlas(0.5)).unwrap();
        let lit = shade_mesh(&fr, &m, &f, &Atlas(1.0)).unwrap();
        assert!(shadowed[0] < lit[0] * 0.2, "{shadowed:?} {lit:?}");
    }

    #[test]
    fn a_depth_fragment_stores_its_distance_from_the_light_and_a_mask_cuts_it() {
        let mut fr = frame();
        // Clip z 0.75 at the origin: depth from the light 0.25.
        fr.view_proj = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.75, 1.0,
        ];
        let mut m = material(Shading::Lit);
        let f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        let t = shade_depth(&fr, &m, &f, &Plain).unwrap();
        assert!((unpack_depth(t) - 0.25).abs() < 1.0e-6);
        m.mode[1] = Alpha::Mask as u8 as f32;
        m.base_color[3] = 0.25;
        assert!(shade_depth(&fr, &m, &f, &Plain).is_none());
    }

    #[test]
    fn a_packed_motion_holds_its_displacement_and_the_clear_holds_none() {
        assert_eq!(unpack_motion([0.0; 4]), None);
        assert_eq!(read_motion([0.0; 4], true), None);
        for d in [[0.0, 0.0], [0.01, -0.25], [-0.75, 0.5], [0.9999, -1.0]] {
            let t = pack_motion(d);
            // Whole bytes, so an 8-bit target stores it exactly.
            for c in t {
                assert_eq!((c * 255.0).round() / 255.0, c, "{t:?}");
            }
            let back = unpack_motion(t).unwrap();
            for i in 0..2 {
                assert!(
                    (back[i] - d[i]).abs() <= MOTION_RANGE / 65534.0,
                    "{d:?} {back:?}"
                );
            }
            assert_eq!(read_motion(motion_texel(d, true), true), Some(d));
        }
        // Past the range it is held to it.
        assert_eq!(unpack_motion(pack_motion([3.0, -3.0])), Some([1.0, -1.0]));
    }

    /// A view's depth of one texel everywhere in slot 6.
    struct Held(f32);

    impl SceneTextures for Held {
        fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            if slot == 6 {
                pack_depth(self.0)
            } else {
                [1.0; 4]
            }
        }
    }

    #[test]
    fn a_motion_fragment_writes_how_far_its_surface_moved_where_it_is_in_front() {
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut fr = frame();
        // Clip z 0.75 at z 0 (view depth 0.25), jittered a step right.
        fr.view_proj = identity;
        fr.view_proj[12] = 0.01;
        fr.view_proj[14] = 0.75;
        let motion = MotionUniforms {
            prev_view_proj: identity,
            params: [0.5, 0.01, 0.0, 0.0],
            texel: [1.0 / 64.0; 4],
            ..MotionUniforms::default()
        };
        let mut f = fragment([0.0, 0.0, 1.0], [0.5; 2]);
        f.world = [0.2, 0.1, 0.0];
        // Half its step of 0.4 right and 0.2 up: 0.1 and 0.05 of the target
        // across and down.
        let was = [0.0, 0.0, 0.0];
        let t = shade_motion(&fr, &motion, &f, was, &Held(0.25)).unwrap();
        let d = unpack_motion(t).unwrap();
        assert!(
            (d[0] - 0.1).abs() < 1e-4 && (d[1] + 0.05).abs() < 1e-4,
            "{d:?}"
        );
        // Behind the surface the view holds, nothing.
        assert!(shade_motion(&fr, &motion, &f, was, &Held(0.2)).is_none());
        assert!(shade_motion(&fr, &motion, &f, was, &Held(0.3)).is_none());
        // In half floats, as is.
        let half = MotionUniforms {
            params: [0.5, 0.01, 0.0, 1.0],
            ..motion
        };
        let t = shade_motion(&fr, &half, &f, was, &Held(0.25)).unwrap();
        assert!((t[0] - 0.1).abs() < 1e-6 && (t[1] + 0.05).abs() < 1e-6 && t[3] == 1.0);
    }

    /// Under the vertex occlusion flag the vertex color's alpha occludes
    /// the ambient light alone and covers nothing.
    #[test]
    fn a_vertex_occlusion_takes_the_ambient_light_and_no_coverage() {
        let mut fr = frame();
        fr.sh[0] = [1.0, 1.0, 1.0, 0.0];
        let mut m = material(Shading::Lit);
        m.mode[3] = MATERIAL_VERTEX_OCCLUSION as f32;
        // Side on to the light: lit by the environment alone.
        let mut f = fragment([0.0, 0.0, 1.0], [0.5; 2]);
        let open = shade_mesh(&fr, &m, &f, &Plain).unwrap();
        f.vertex_color[3] = 0.25;
        let shut = shade_mesh(&fr, &m, &f, &Plain).unwrap();
        assert!(
            shut[0] < open[0] * 0.5 && shut[0] > 0.0,
            "{shut:?} {open:?}"
        );
        assert_eq!(shut[3], open[3]);
        // A mask does not cut by it.
        m.mode[1] = Alpha::Mask as u8 as f32;
        assert!(shade_mesh(&fr, &m, &f, &Plain).is_some());
        assert!(shade_depth(&fr, &m, &f, &Plain).is_some());
    }

    #[test]
    fn the_irradiance_of_a_constant_environment_is_that_constant() {
        let mut sh = [[0.0; 4]; 9];
        sh[0] = [0.25, 0.5, 1.0, 0.0];
        for n in [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]] {
            assert_eq!(sh_irradiance(&sh, n), [0.25, 0.5, 1.0]);
        }
    }

    #[test]
    fn the_curve_takes_the_light_untonemap_finds_back_to_its_color() {
        for r in 0..=12 {
            for g in 0..=12 {
                for b in [0.0, 0.01, 0.05, 0.5, 2.0, 9.0] {
                    let m = tonemap([r as f32 * 0.5, g as f32 * 0.25, b]);
                    let back = tonemap(untonemap(m));
                    for i in 0..3 {
                        assert!((back[i] - m[i]).abs() < 2e-3, "{m:?} -> {back:?}");
                    }
                }
            }
        }
        // Out of the curve's reach: dimmed, the hue and saturation kept.
        for m in [[1.0, 0.0, 0.0], [1.0, 0.8, 0.4], [0.2, 1.0, 0.3]] {
            let back = tonemap(untonemap(m));
            let top = back[0].max(back[1].max(back[2]));
            assert!(top > 0.75 && top <= 1.0, "{m:?} -> {back:?}");
            for i in 0..3 {
                assert!((back[i] / top - m[i]).abs() < 4e-3, "{m:?} -> {back:?}");
            }
        }
        let white = tonemap(untonemap([1.0; 3]));
        assert!(white.iter().all(|&v| v > 0.999), "{white:?}");
    }

    #[test]
    fn the_neutral_curve_keeps_mid_tones_and_compresses_highlights() {
        let mid = tonemap([0.5, 0.3, 0.2]);
        assert!((mid[0] - 0.46).abs() < 0.01, "{mid:?}");
        let hot = tonemap([8.0, 4.0, 2.0]);
        assert!(hot.iter().all(|&c| c <= 1.0) && hot[0] > hot[1] && hot[1] > hot[2]);
    }

    #[test]
    fn each_atlas_level_stays_inside_its_own_rows() {
        for k in 0..ENV_LEVELS {
            let top = env_atlas_uv([0.0, 0.0], k as f32)[1] * ENV_HEIGHT as f32;
            let bottom = env_atlas_uv([1.0, 1.0], k as f32)[1] * ENV_HEIGHT as f32;
            let row = (ENV_WIDTH - (ENV_WIDTH >> k)) as f32;
            let height = (ENV_WIDTH >> (k + 1)) as f32;
            assert!(
                top >= row && bottom <= row + height,
                "level {k}: {top} {bottom}"
            );
        }
        assert_eq!(env_direction_uv([0.0, 0.0, -1.0]), [0.5, 0.5]);
        assert_eq!(env_direction_uv([0.0, 1.0, 0.0])[1], 0.0);
    }

    #[test]
    fn unlit_keeps_its_color_and_a_sprite_fades_to_its_rim() {
        let m = material(Shading::Unlit);
        let up = shade_mesh(&frame(), &m, &fragment([0.0, 1.0, 0.0], [0.5; 2]), &Plain).unwrap();
        for (a, b) in up.iter().zip(m.base_color) {
            assert!((a - b).abs() < 1e-5, "{up:?}");
        }
        let s = material(Shading::Sprite);
        let at = |uv| shade_mesh(&frame(), &s, &fragment([0.0; 3], uv), &Plain);
        assert!((at([0.5, 0.5]).unwrap()[3] - 1.0).abs() < 1e-6);
        assert!((at([0.75, 0.5]).unwrap()[3] - 0.5).abs() < 1e-6);
        assert_eq!(at([1.0, 0.5]), None);
    }

    /// A map whose texel is the coordinate it is sampled at.
    struct Coordinates;

    impl SceneTextures for Coordinates {
        fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            [uv[0], uv[1], 1.0, 1.0]
        }
    }

    #[test]
    fn the_vertex_color_multiplies_the_base_color_and_a_map_reads_its_set() {
        let mut m = material(Shading::Unlit);
        m.base_color = [1.0; 4];
        let mut f = fragment([0.0, 1.0, 0.0], [0.25, 0.5]);
        f.uv1 = [0.75, 1.0];
        f.vertex_color = [0.5, 1.0, 1.0, 1.0];
        let first = shade_mesh(&frame(), &m, &f, &Coordinates).unwrap();
        assert!((first[0] - 0.125).abs() < 1e-6 && (first[1] - 0.5).abs() < 1e-6);
        m.mode[3] = MATERIAL_UV1 as f32;
        let second = shade_mesh(&frame(), &m, &f, &Coordinates).unwrap();
        assert!((second[0] - 0.375).abs() < 1e-6 && (second[1] - 1.0).abs() < 1e-6);
        // A mask cuts by the vertex color's alpha too.
        m.mode[1] = Alpha::Mask as u8 as f32;
        f.vertex_color[3] = 0.25;
        assert_eq!(shade_mesh(&frame(), &m, &f, &Coordinates), None);
        assert_eq!(shade_depth(&frame(), &m, &f, &Coordinates), None);
    }

    #[test]
    fn a_face_tested_fragment_on_the_back_of_its_triangle_is_discarded() {
        let m = material(Shading::Unlit);
        // A triangle in the plane z = 0 seen from the camera at z = 5,
        // whichever way its derivatives run.
        let mut f = fragment([0.0, 0.0, 1.0], [0.5; 2]);
        f.face_test = true;
        for (dx, dy) in [
            ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
            ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        ] {
            f.world_dx = dx;
            f.world_dy = dy;
            f.normal = [0.0, 0.0, 1.0];
            assert!(shade_mesh(&frame(), &m, &f, &Plain).is_some());
            f.normal = [0.2, 0.0, -1.0];
            assert!(shade_mesh(&frame(), &m, &f, &Plain).is_none());
        }
        // Double-sided, or left to the pipeline, it stays.
        let mut two = m;
        two.mode[3] = MATERIAL_DOUBLE_SIDED as f32;
        assert!(shade_mesh(&frame(), &two, &f, &Plain).is_some());
        f.face_test = false;
        assert!(shade_mesh(&frame(), &m, &f, &Plain).is_some());
    }

    #[test]
    fn a_masked_material_drops_what_falls_under_its_cutoff() {
        let mut m = material(Shading::Unlit);
        m.mode[1] = Alpha::Mask as u8 as f32;
        m.base_color[3] = 0.4;
        let f = fragment([0.0, 1.0, 0.0], [0.5; 2]);
        assert_eq!(shade_mesh(&frame(), &m, &f, &Plain), None);
        m.base_color[3] = 0.6;
        assert_eq!(shade_mesh(&frame(), &m, &f, &Plain).unwrap()[3], 1.0);
    }
}
