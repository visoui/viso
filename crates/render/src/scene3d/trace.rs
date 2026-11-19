//! A path tracer: the light a still world returns to a camera, by paths of
//! rays from each pixel bouncing diffusely off the surfaces they meet, the
//! sun looked for at each bounce and the sky where a path gets out. It lights
//! as the frame does ([`ProbeLight`]: a surface returns its albedo times the
//! sun's color by the cosine toward it, and times the light arriving from
//! around it), so it is the frame's reference.
//!
//! [`PathTracer`] adds paths a pixel to what it holds, starting over when
//! the camera moves, so a still view converges; [`PathTracer::denoised`]
//! filters the mean so a few paths a pixel read clean. Each path's random
//! numbers are a hash of its pixel, its sample and its dimension: an image
//! is the same however many threads trace it, and a GPU kernel hashing alike
//! draws the same paths.

use std::sync::Arc;

use viso_gpu::scene::{
    TRACE_MAX_BOUNCES, TraceUniforms, VERTEX_OCCLUSION_WIDTH, sh_irradiance, trace_random as random,
};
use viso_gpu::{f16_to_f32, f32_to_f16};
use viso_math::{Mat4, Vec4};

use super::bake::{BakeScene, OcclusionBake, SunBake, frame, normal, parallel, point, texels};
use super::group::{DeviceLightmap, Lightmap, SceneMesh};
use super::probes::ProbeLight;
use super::{Camera, Projection};

type V3 = [f32; 3];

#[inline]
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

#[inline]
fn mul(a: V3, b: V3) -> V3 {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

#[inline]
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 { scale(a, 1.0 / l) } else { a }
}

/// A color's luminance (Rec. 709).
#[inline]
fn luminance(c: V3) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// How a path tracer traces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trace {
    /// The most times a path bounces off a surface.
    pub bounces: u32,
    /// How wide the sun's disc is, radians across (a wider one softens a
    /// shadow's edge with its distance from what casts it).
    pub sun_spread: f32,
    /// The brightest a path's light past its first surface reads (its
    /// luminance), cutting the rare path that finds a bright light through
    /// a small gap; infinite for none.
    pub clamp: f32,
}

impl Trace {
    /// Four bounces, a sun a degree across, nothing clamped.
    pub const DEFAULT: Trace = Trace {
        bounces: 4,
        sun_spread: 0.0175,
        clamp: f32::INFINITY,
    };
}

impl Default for Trace {
    fn default() -> Trace {
        Trace::DEFAULT
    }
}

/// How [`PathTracer::denoised`] filters: `passes` of an edge-stopping
/// wavelet filter, each twice as wide as the last, over the light arriving
/// at each pixel's surface (its albedo divided out), kept from crossing a
/// change of surface (`normal`: how alike two normals must be, as the power
/// their cosine is raised to; `plane`: how far off a pixel's plane another
/// may lie, in pixels' widths there) or of light (`light`: how many of the
/// pixel's standard errors apart two may read).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Denoise {
    pub passes: u32,
    pub normal: f32,
    pub plane: f32,
    pub light: f32,
}

impl Denoise {
    /// Five passes (a 61-pixel reach).
    pub const DEFAULT: Denoise = Denoise {
        passes: 5,
        normal: 64.0,
        plane: 2.0,
        light: 4.0,
    };
}

impl Default for Denoise {
    fn default() -> Denoise {
        Denoise::DEFAULT
    }
}

/// A still world packed for a traced view ([`TracedView`]): its hierarchy
/// and triangles as the device reads them, built once and uploaded once
/// while frames hold it. Two are alike only if they are the same one.
#[derive(Debug)]
pub struct TracedWorld {
    pub(crate) texels: Vec<[f32; 4]>,
    /// The first triangle's texel, and the rows of texels.
    pub(crate) first: u32,
    pub(crate) rows: u32,
    /// How far a ray starts off the surface it leaves.
    pub(crate) lift: f32,
}

impl TracedWorld {
    /// `world` packed; `None` for an empty world or one of more than
    /// [`TRACE_MAX_TRIANGLES`](viso_gpu::scene::TRACE_MAX_TRIANGLES)
    /// triangles.
    pub fn new(world: &BakeScene) -> Option<TracedWorld> {
        let (texels, first, rows) = world.trace_texels()?;
        Some(TracedWorld {
            texels,
            first,
            rows,
            lift: world.offset(),
        })
    }

    /// The bytes it takes on the device.
    pub fn bytes(&self) -> usize {
        self.texels.len() * 16
    }

    /// [`BakeScene::lightmap`] of `mesh` in this world, baked on the device
    /// when a group holding the mesh is uploaded: the texels' points found
    /// here, the sun's and the sky's rays traced there (each texel turning
    /// the sequence as the CPU's does, so the two bake alike), the texels
    /// no triangle covers filled from their neighbours four rings out; the
    /// sun's distance field made there too where the sun's `field` asks.
    /// Where the device cannot trace the world it bakes all lit. `None`
    /// for a size of no texels.
    pub fn lightmap(
        self: &Arc<Self>,
        mesh: &SceneMesh,
        at: Mat4,
        size: [u32; 2],
        sun: Option<SunBake>,
        sky: Option<OcclusionBake>,
    ) -> Option<Lightmap> {
        let [w, h] = size;
        if w == 0 || h == 0 {
            return None;
        }
        let texels = texels(mesh, &at, size);
        let half = |v: f32| f32_to_f16(v);
        let mut points = [0, 1, 2].map(|_| Vec::with_capacity(texels.len()));
        let mut steps = [0, 1].map(|_| Vec::with_capacity(texels.len()));
        for t in &texels {
            let [across, down] = t.map_or([[0; 4]; 2], |t| {
                [t.across, t.down].map(|v| [half(v[0]), half(v[1]), half(v[2]), 0])
            });
            steps[0].push(across);
            steps[1].push(down);
            let point = t.map_or([[0; 4]; 3], |t| packed_point(t.p, t.n));
            for (k, part) in point.into_iter().enumerate() {
                points[k].push(part);
            }
        }
        Some(Lightmap {
            width: w,
            height: h,
            sun: Vec::new(),
            sky: None,
            field: None,
            lamps: None,
            device: Some(Arc::new(DeviceLightmap {
                world: Arc::clone(self),
                points,
                steps,
                sun,
                sky,
                lamps: Vec::new(),
                lamp_bake: super::LampBake::DEFAULT,
            })),
        })
    }
}

impl TracedWorld {
    /// `mesh`, placed by `at`, its vertices' sky occlusion by the world left
    /// to the device: baked by the render after its group uploads, as
    /// [`BakeScene::vertex_occlusion`] bakes it (each vertex's rays alike),
    /// and read by its vertices, which draw in their material occluded by
    /// it as [`MaterialId::BAKED`](super::MaterialId::BAKED) is by a
    /// vertex's colour's alpha ([`SceneMesh::occluded`]); open sky where
    /// the device cannot trace the world. A lightmap of its own holds its
    /// sky's occlusion in its place, and a terrain, facade or impostor
    /// material, which reads the occlusion map's slot its own way, takes
    /// none.
    pub fn occluded(
        self: &Arc<Self>,
        mut mesh: SceneMesh,
        at: Mat4,
        bake: OcclusionBake,
    ) -> SceneMesh {
        let count = mesh.vertices.len() as u32;
        let width = VERTEX_OCCLUSION_WIDTH;
        let height = count.div_ceil(width).max(1);
        let normals = at.invert().transpose();
        let mut points = [0, 1, 2].map(|_| vec![[0u16; 4]; (width * height) as usize]);
        for (i, v) in mesh.vertices.iter().enumerate() {
            let (p, n) = (point(&at, v.position), normal(&normals, v.normal));
            for (k, part) in packed_point(p, n).into_iter().enumerate() {
                points[k][i] = part;
            }
        }
        mesh.occlusion = Some(Lightmap {
            width,
            height,
            sun: Vec::new(),
            sky: None,
            field: None,
            lamps: None,
            device: Some(Arc::new(DeviceLightmap {
                world: Arc::clone(self),
                points,
                steps: [Vec::new(), Vec::new()],
                sun: None,
                sky: Some(bake),
                lamps: Vec::new(),
                lamp_bake: super::LampBake::DEFAULT,
            })),
        });
        mesh
    }
}

/// A point `p` facing unit `n` as a device bake reads it: `p` rounded to
/// half floats (alpha `1`, covered), what that rounding left, and `n`.
fn packed_point(p: [f32; 3], n: [f32; 3]) -> [[u16; 4]; 3] {
    let half = |v: f32| f32_to_f16(v);
    let hi = p.map(half);
    let lo: [u16; 3] = core::array::from_fn(|k| half(p[k] - f16_to_f32(hi[k])));
    let n = n.map(half);
    [
        [hi[0], hi[1], hi[2], half(1.0)],
        [lo[0], lo[1], lo[2], 0],
        [n[0], n[1], n[2], 0],
    ]
}

impl PartialEq for TracedWorld {
    fn eq(&self, other: &TracedWorld) -> bool {
        core::ptr::eq(self, other)
    }
}

/// A view path traced through a still world rather than drawn
/// ([`SceneFrame::traced`](super::SceneFrame::traced)): the frame's meshes,
/// sky and post passes give way to the world's light as [`PathTracer`]
/// finds it, lit by the frame's sun and sky and exposed and tone mapped as
/// its meshes are. Each fill traces one more path a pixel into the mean
/// it holds, up to `samples`, starting over when the camera, the light,
/// the world, `trace` or the view's size changes; a frame drawn while it
/// converges fills again.
#[derive(Debug, Clone, PartialEq)]
pub struct TracedView {
    pub world: Arc<TracedWorld>,
    pub trace: Trace,
    /// The most paths a pixel it gathers.
    pub samples: u32,
    /// How the mean is filtered before it shows, as
    /// [`PathTracer::denoised`] filters (passes past
    /// [`TRACE_MAX_PASSES`](viso_gpu::scene::TRACE_MAX_PASSES) not taken),
    /// the light of each pixel's first surface the one its centre's ray
    /// meets; `None` shows the mean as it is.
    pub denoise: Option<Denoise>,
}

impl TracedView {
    /// `world` traced as [`Trace::DEFAULT`] does, to 1024 paths a pixel,
    /// denoised as [`Denoise::DEFAULT`] does.
    pub fn new(world: Arc<TracedWorld>) -> TracedView {
        TracedView {
            world,
            trace: Trace::DEFAULT,
            samples: 1024,
            denoise: Some(Denoise::DEFAULT),
        }
    }

    /// The wavelet passes its denoising takes.
    pub(crate) fn passes(&self) -> u32 {
        self.denoise
            .map_or(0, |d| d.passes.min(viso_gpu::scene::TRACE_MAX_PASSES))
    }
}

/// A pixel's width a unit from `camera`'s eye on a view `height` pixels
/// tall, negative (its width anywhere) for an orthographic one, as a
/// traced view's filter reads it.
pub(crate) fn footprint(camera: &Camera, height: u32) -> f32 {
    match camera.projection {
        Projection::Perspective { fov_y } => 2.0 * (fov_y * 0.5).tan() / height.max(1) as f32,
        Projection::Orthographic { height: h } => -(h / height.max(1) as f32).max(1e-12),
    }
}

/// `block` for a traced view's filter pass `pass` of `denoise` (0 the one
/// parting the light from the mean, then each wavelet step) over a view
/// whose pixel is `footprint` wide.
pub(crate) fn filter_uniforms(
    block: &TraceUniforms,
    denoise: &Denoise,
    pass: u32,
    footprint: f32,
) -> TraceUniforms {
    let mut b = *block;
    b.eye[3] = footprint;
    b.view[3] = denoise.plane;
    let step = if pass == 0 {
        1.0
    } else {
        (1u32 << (pass - 1)) as f32
    };
    b.spare = [
        step,
        if pass == 0 { 1.0 } else { 0.0 },
        denoise.normal,
        denoise.light,
    ];
    b
}

/// The traced view's block for `sample` (its share of the mean `1 /
/// (sample + 1)`) of `world` lit by `light`, seen through clip-to-world
/// `inverse` over a target `size` texels large.
pub(crate) fn trace_uniforms(
    world: &TracedWorld,
    light: &ProbeLight,
    trace: &Trace,
    inverse: &Mat4,
    eye: V3,
    size: [u32; 2],
    sample: u32,
) -> TraceUniforms {
    TraceUniforms {
        inv_view_proj: inverse.v,
        eye: [eye[0], eye[1], eye[2], sample as f32],
        sun: [
            light.toward[0],
            light.toward[1],
            light.toward[2],
            (trace.sun_spread * 0.5).cos(),
        ],
        light: [light.sun[0], light.sun[1], light.sun[2], light.ambient],
        sky: light.sky,
        world: [
            world.first as f32,
            trace.bounces.min(TRACE_MAX_BOUNCES) as f32,
            world.lift,
            world.rows as f32,
        ],
        view: [
            size[0] as f32,
            size[1] as f32,
            1.0 / (sample as f32 + 1.0),
            if trace.clamp.is_finite() {
                trace.clamp.max(1e-6)
            } else {
                0.0
            },
        ],
        spare: [0.0; 4],
    }
}

/// What a pixel's paths gathered, summed over them.
#[derive(Debug, Clone, Copy, Default)]
struct Pixel {
    /// The light along them, and of it the sun's on the first surface.
    light: V3,
    direct: V3,
    /// The luminance's square of the rest, the light from around.
    square: f32,
    /// The albedo of the first surface each met, and how many met one.
    albedo: V3,
    hits: f32,
    /// That surface's shading normal and where it lies.
    normal: V3,
    at: V3,
}

/// A camera's rays: the eye's ray through a point of the view.
#[derive(Debug, Clone, Copy)]
struct Rays {
    inverse: Mat4,
    size: [u32; 2],
    /// A pixel's width at a unit of distance (perspective) or anywhere
    /// (orthographic).
    footprint: f32,
    perspective: bool,
}

impl Rays {
    fn of(camera: &Camera, size: [u32; 2]) -> Rays {
        let aspect = size[0] as f32 / size[1].max(1) as f32;
        let (footprint, perspective) = match camera.projection {
            Projection::Perspective { fov_y } => {
                (2.0 * (fov_y * 0.5).tan() / size[1].max(1) as f32, true)
            }
            Projection::Orthographic { height } => (height / size[1].max(1) as f32, false),
        };
        Rays {
            inverse: camera.view_proj(aspect).invert(),
            size,
            footprint,
            perspective,
        }
    }

    /// The ray through point `(x, y)` of the view, in pixels from its top
    /// left: where it starts (on the near plane) and its unit direction.
    fn through(&self, x: f32, y: f32) -> (V3, V3) {
        let nx = 2.0 * x / self.size[0] as f32 - 1.0;
        let ny = 1.0 - 2.0 * y / self.size[1] as f32;
        let at = |z: f32| {
            let p = self.inverse.transform_vec4(Vec4::new(nx, ny, z, 1.0));
            let w = if p.w.abs() > 1e-20 { p.w } else { 1e-20 };
            [p.x / w, p.y / w, p.z / w]
        };
        // Depth is reversed: the near plane at 1.
        let (near, mid) = (at(1.0), at(0.5));
        (near, unit(sub(mid, near)))
    }
}

/// A progressive path tracer over a view `width × height` pixels large.
#[derive(Debug, Clone)]
pub struct PathTracer {
    size: [u32; 2],
    /// The camera its paths were traced from.
    camera: Option<Camera>,
    samples: u32,
    pixels: Vec<Pixel>,
}

impl PathTracer {
    /// A tracer over a view `width × height` pixels large, holding nothing.
    pub fn new(width: u32, height: u32) -> PathTracer {
        let size = [width.max(1), height.max(1)];
        PathTracer {
            size,
            camera: None,
            samples: 0,
            pixels: vec![Pixel::default(); size[0] as usize * size[1] as usize],
        }
    }

    /// Its view's width and height in pixels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// The paths a pixel it holds.
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// Forgets the paths it holds: the world or its light changed.
    pub fn reset(&mut self) {
        self.samples = 0;
        self.pixels.fill(Pixel::default());
    }

    /// Traces `samples` more paths a pixel of `world` lit by `light` seen
    /// from `camera`, starting over where the camera is not the one it
    /// traced from; on every core where the target has threads.
    pub fn trace(
        &mut self,
        world: &BakeScene,
        light: &ProbeLight,
        camera: &Camera,
        trace: &Trace,
        samples: u32,
    ) {
        if self.camera != Some(*camera) {
            self.camera = Some(*camera);
            self.reset();
        }
        let rays = Rays::of(camera, self.size);
        let first = self.samples;
        let width = self.size[0] as usize;
        parallel(&mut self.pixels, width, |start, chunk| {
            for (k, px) in chunk.iter_mut().enumerate() {
                let i = start + k;
                let (x, y) = ((i % width) as u32, (i / width) as u32);
                for s in first..first + samples {
                    path(world, light, trace, &rays, i as u32, x, y, s, px);
                }
            }
        });
        self.samples += samples;
    }

    /// The mean light each pixel's paths brought, linear, rows top first.
    pub fn image(&self) -> Vec<[f32; 3]> {
        let n = 1.0 / self.samples.max(1) as f32;
        self.pixels.iter().map(|p| scale(p.light, n)).collect()
    }

    /// [`image`](Self::image) filtered by `denoise`: the light arriving at
    /// each pixel's surface from around it blended with its neighbours' on
    /// the same surface within its noise, then times its albedo again, the
    /// sun's light on it added as it is. Pixels whose paths did not all
    /// meet a surface are as they are.
    pub fn denoised(&self, denoise: &Denoise) -> Vec<[f32; 3]> {
        let n = self.samples.max(1) as f32;
        let [w, h] = self.size.map(|v| v as usize);
        let rays = self.camera.map(|c| Rays::of(&c, self.size));
        // Each pixel's surface (where all its paths met one), the light
        // arriving there and that light's variance as a mean.
        let mut guide: Vec<Option<(V3, V3, V3, f32)>> = Vec::with_capacity(w * h);
        let mut light: Vec<(V3, f32)> = Vec::with_capacity(w * h);
        let mut direct: Vec<V3> = Vec::with_capacity(w * h);
        for p in &self.pixels {
            let mean = scale(p.light, 1.0 / n);
            if p.hits < n {
                guide.push(None);
                light.push((mean, 0.0));
                direct.push([0.0; 3]);
                continue;
            }
            // The sun on the surface stays as it is, its shadow's edge
            // crisp; the light from around is what is noisy.
            let sun = scale(p.direct, 1.0 / n);
            direct.push(sun);
            let mean = sub(mean, sun);
            let albedo = scale(p.albedo, 1.0 / n);
            let at = scale(p.at, 1.0 / n);
            let lum = luminance(mean);
            let var = ((p.square / n - lum * lum).max(0.0)) / n;
            let a = albedo.map(|v| v.max(1e-3));
            let la = luminance(a).max(1e-3);
            let arriving = [mean[0] / a[0], mean[1] / a[1], mean[2] / a[2]];
            // How wide a pixel is there.
            let foot = match (rays, self.camera) {
                (Some(r), Some(c)) if r.perspective => {
                    let d = sub(at, c.eye.to_array());
                    r.footprint * dot(d, d).sqrt()
                }
                (Some(r), _) => r.footprint,
                _ => 1.0,
            };
            guide.push(Some((unit(scale(p.normal, 1.0 / n)), at, albedo, foot)));
            light.push((arriving, var / (la * la)));
        }
        const H: [f32; 5] = [1.0 / 16.0, 1.0 / 4.0, 3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];
        let around = |i: usize, f: &mut dyn FnMut(usize, i64, i64)| neighbours(w, h, i, f);
        let same = |i: usize, q: usize| match (guide[i], guide[q]) {
            (Some((np, xp, _, foot)), Some((nq, xq, _, _))) => {
                dot(np, nq) > 0.9 && dot(np, sub(xq, xp)).abs() < denoise.plane * foot * 2.0
            }
            _ => false,
        };
        // A few paths' own spread says little of their noise: each pixel's
        // as its surface's pixels about it spread, where that is more.
        let spread: Vec<f32> = (0..w * h)
            .map(|i| {
                if guide[i].is_none() {
                    return 0.0;
                }
                let (mut m1, mut m2, mut k) = (0.0f32, 0.0f32, 0.0f32);
                around(i, &mut |q, _, _| {
                    if same(i, q) {
                        let l = luminance(light[q].0);
                        (m1, m2, k) = (m1 + l, m2 + l * l, k + 1.0);
                    }
                });
                let m = m1 / k;
                (m2 / k - m * m).max(0.0)
            })
            .collect();
        for (l, s) in light.iter_mut().zip(spread) {
            l.1 = l.1.max(s);
        }
        let mut next = light.clone();
        for pass in 0..denoise.passes {
            let step = 1i64 << pass;
            let from = &light;
            let guide = &guide;
            parallel(&mut next, w, |start, chunk| {
                for (k, out) in chunk.iter_mut().enumerate() {
                    let i = start + k;
                    let Some((np, xp, _, foot)) = guide[i] else {
                        *out = from[i];
                        continue;
                    };
                    let (lp, _) = from[i];
                    // Its variance blurred about it, so one odd estimate
                    // stops nothing.
                    let (mut vp, mut vw) = (0.0f32, 0.0f32);
                    around(i, &mut |q, dx, dy| {
                        if guide[q].is_some() {
                            let k = [0.25, 0.5, 0.25][(dx + 1) as usize]
                                * [0.25, 0.5, 0.25][(dy + 1) as usize];
                            (vp, vw) = (vp + k * from[q].1, vw + k);
                        }
                    });
                    let sigma = denoise.light * (vp / vw).sqrt() + 1e-4;
                    let lp_y = luminance(lp);
                    let reach = denoise.plane * foot * step as f32 + 1e-6;
                    let (x, y) = ((i % w) as i64, (i / w) as i64);
                    let (mut sum, mut var, mut weight) = ([0.0f32; 3], 0.0f32, 0.0f32);
                    for (dy, hy) in H.iter().enumerate() {
                        let qy = y + (dy as i64 - 2) * step;
                        if qy < 0 || qy >= h as i64 {
                            continue;
                        }
                        for (dx, hx) in H.iter().enumerate() {
                            let qx = x + (dx as i64 - 2) * step;
                            if qx < 0 || qx >= w as i64 {
                                continue;
                            }
                            let q = qy as usize * w + qx as usize;
                            let Some((nq, xq, _, _)) = guide[q] else {
                                continue;
                            };
                            let (lq, vq) = from[q];
                            // The three stops in one exponential: a normal's
                            // cosine to the power taken as exp(n (c - 1)),
                            // as near it as matters.
                            let c = dot(np, nq);
                            if c <= 0.0 {
                                continue;
                            }
                            let off = denoise.normal * (1.0 - c)
                                + dot(np, sub(xq, xp)).abs() / reach
                                + (lp_y - luminance(lq)).abs() / sigma;
                            let wq = hx * hy * (-off).exp();
                            sum = add(sum, scale(lq, wq));
                            var += wq * wq * vq;
                            weight += wq;
                        }
                    }
                    *out = if weight > 0.0 {
                        (scale(sum, 1.0 / weight), var / (weight * weight))
                    } else {
                        from[i]
                    };
                }
            });
            core::mem::swap(&mut light, &mut next);
        }
        light
            .iter()
            .zip(&guide)
            .zip(direct)
            .map(|(((l, _), g), sun)| match g {
                Some((_, _, albedo, _)) => add(mul(*l, albedo.map(|v| v.max(1e-3))), sun),
                None => *l,
            })
            .collect()
    }
}

/// Calls `f` with each pixel of a `w × h` view next to `i` and `i` itself,
/// and where it lies from `i`.
#[inline(always)]
fn neighbours(w: usize, h: usize, i: usize, f: &mut dyn FnMut(usize, i64, i64)) {
    let (x, y) = ((i % w) as i64, (i / w) as i64);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (qx, qy) = (x + dx, y + dy);
            if qx >= 0 && qy >= 0 && qx < w as i64 && qy < h as i64 {
                f(qy as usize * w + qx as usize, dx, dy);
            }
        }
    }
}

/// Traces sample `s` of pixel `(x, y)` (number `pixel`) into `px`.
#[allow(clippy::too_many_arguments)]
fn path(
    world: &BakeScene,
    light: &ProbeLight,
    trace: &Trace,
    rays: &Rays,
    pixel: u32,
    x: u32,
    y: u32,
    s: u32,
    px: &mut Pixel,
) {
    let r = |dim: u32| random(pixel, s, dim);
    let (mut from, mut dir) = rays.through(x as f32 + r(0), y as f32 + r(1));
    let sky = |d: V3| sh_irradiance(&light.sky, d).map(|v| v * light.ambient);
    let lift = world.offset();
    let (sun_t, sun_b) = frame(light.toward);
    let cos_edge = (trace.sun_spread * 0.5).cos();
    let mut through = [1.0f32; 3];
    let mut gathered = [0.0f32; 3];
    let mut direct = [0.0f32; 3];
    let mut near = 0.0;
    for bounce in 0..=trace.bounces {
        let Some((t, tri)) = world.nearest(from, dir, near, f32::MAX) else {
            let l = mul(through, sky(dir));
            gathered = add(gathered, held(l, bounce, trace.clamp));
            break;
        };
        if bounce == trace.bounces {
            break;
        }
        let hit = add(from, scale(dir, t));
        let (face, albedo) = world.face(tri);
        // Both sides of a surface face the way the ray came from.
        let side = if dot(face, dir) > 0.0 { -1.0 } else { 1.0 };
        let face = scale(face, side);
        let mut n = scale(world.shading(tri, from, dir), side);
        if dot(n, face) <= 0.0 {
            n = face;
        }
        if bounce == 0 {
            px.albedo = add(px.albedo, albedo);
            px.hits += 1.0;
            px.normal = add(px.normal, n);
            px.at = add(px.at, hit);
        }
        through = mul(through, albedo);
        let off = add(hit, scale(face, lift));
        let d = 2 + bounce * 4;
        // The sun, over its disc.
        let (u, v) = (r(d), r(d + 1));
        let z = 1.0 - u * (1.0 - cos_edge);
        let sr = (1.0 - z * z).max(0.0).sqrt();
        let (sn, cs) = (v * core::f32::consts::TAU).sin_cos();
        let toward = add(
            add(scale(sun_t, sr * cs), scale(sun_b, sr * sn)),
            scale(light.toward, z),
        );
        let nl = dot(n, toward);
        if nl > 0.0
            && dot(face, toward) > 0.0
            && world.cast(off, toward, -0.5 * lift, f32::MAX, true) == f32::MAX
        {
            let l = mul(through, scale(light.sun, nl));
            if bounce == 0 {
                direct = l;
            } else {
                gathered = add(gathered, held(l, bounce, trace.clamp));
            }
        }
        // Onward, cosine-weighted about the shading normal: the albedo the
        // whole of what it carries.
        let (u, v) = (r(d + 2), r(d + 3));
        let (tn, bn) = frame(n);
        let rr = u.sqrt();
        let (sn, cs) = (v * core::f32::consts::TAU).sin_cos();
        let up = (1.0 - u).max(0.0).sqrt();
        dir = unit(add(
            add(scale(tn, rr * cs), scale(bn, rr * sn)),
            scale(n, up),
        ));
        if dot(dir, face) <= 0.0 {
            break;
        }
        from = off;
        near = -0.5 * lift;
        // Past the second bounce, a dim path goes on only now and then,
        // carrying more when it does.
        if bounce >= 2 {
            let keep = through[0].max(through[1]).max(through[2]).min(0.95);
            if r(2 + trace.bounces * 4 + bounce) >= keep {
                break;
            }
            through = scale(through, 1.0 / keep);
        }
    }
    px.light = add(px.light, add(gathered, direct));
    px.direct = add(px.direct, direct);
    let l = luminance(gathered);
    px.square += l * l;
}

/// Light `l` a path brought after `bounce` surfaces, held to `clamp` past
/// the first.
#[inline]
fn held(l: V3, bounce: u32, clamp: f32) -> V3 {
    if bounce <= 1 || !clamp.is_finite() {
        return l;
    }
    let y = luminance(l);
    if y > clamp { scale(l, clamp / y) } else { l }
}

/// `image`, linear, `exposure` times, tone mapped as the frame maps it and
/// encoded sRGB, opaque.
pub fn trace_srgb8(image: &[[f32; 3]], exposure: f32) -> Vec<[u8; 4]> {
    image
        .iter()
        .map(|c| {
            let t = viso_gpu::scene::tonemap(scale(*c, exposure));
            let e = |v: f32| (viso_math::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
            [e(t[0]), e(t[1]), e(t[2]), 255]
        })
        .collect()
}

#[cfg(test)]
mod tests;
