//! The light a scene's surroundings shed on it: its radiance prefiltered
//! for every roughness, and its diffuse irradiance as spherical harmonics.

use core::f32::consts::PI;
use std::sync::Arc;

use viso_gpu::f32_to_f16;
use viso_gpu::scene::{ENV_HEIGHT, ENV_LEVELS, ENV_WIDTH, env_direction_uv};

/// How many directions a texel of a rough level averages.
const SAMPLES: u32 = 48;

/// An environment a scene is lit by: the radiance arriving from every
/// direction, prefiltered for every roughness a surface reflects it at, and
/// the diffuse light it sheds.
///
/// Build one from an equirectangular radiance map with
/// [`from_equirect`](Self::from_equirect) — or straight from an OpenEXR or
/// Radiance `.hdr` file of one with [`from_hdr`](Self::from_hdr) — or from
/// the colors of the sky and
/// the ground with [`gradient`](Self::gradient), and set it as a frame's
/// [`environment`](super::SceneFrame::environment). Building one runs on
/// the calling thread and costs a few milliseconds; the renderer uploads it
/// once for every frame that keeps it.
#[derive(Clone, PartialEq)]
pub struct Environment {
    /// The atlas, `ENV_WIDTH × ENV_HEIGHT` RGBA half floats.
    pub(crate) texels: Vec<u16>,
    /// The diffuse irradiance over π, as the frame's uniforms hold it.
    pub(crate) sh: [[f32; 4]; 9],
    /// The sun taken out of its light, where one was.
    pub(crate) sun: Option<EnvironmentSun>,
    /// The mean radiance about the horizon.
    pub(crate) horizon: [f32; 3],
    /// The map it was made from, as a [`Dome`](super::Dome) draws it.
    pub(crate) dome: Option<Arc<DomeMap>>,
}

/// The map an environment was made from, at most [`DOME_WIDTH`] texels
/// wide: RGBA half floats, row by row from the top.
#[derive(Clone, PartialEq)]
pub(crate) struct DomeMap {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) texels: Vec<u16>,
}

/// The widest a dome's map is kept.
const DOME_WIDTH: usize = 4096;

impl core::fmt::Debug for DomeMap {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DomeMap")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl DomeMap {
    /// `map` halved until it is at most [`DOME_WIDTH`] wide.
    fn of(map: &Equirect) -> Arc<DomeMap> {
        let mut halved: Option<Equirect> = None;
        loop {
            let m = halved.as_ref().unwrap_or(map);
            if m.width <= DOME_WIDTH {
                break;
            }
            let next = m.half();
            halved = Some(next);
        }
        let m = halved.as_ref().unwrap_or(map);
        let texels = m
            .texels
            .iter()
            .flat_map(|t| {
                [
                    f32_to_f16(t[0]),
                    f32_to_f16(t[1]),
                    f32_to_f16(t[2]),
                    f32_to_f16(1.0),
                ]
            })
            .collect();
        Arc::new(DomeMap {
            width: m.width as u32,
            height: m.height as u32,
            texels,
        })
    }
}

/// The sun a photographed sky holds, found and taken out of its light by
/// [`Environment::from_equirect_sunlit`]: to light the scene as a
/// frame's [`Lighting`](super::Lighting) does, casting shadows, rather
/// than from the environment, which cannot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvironmentSun {
    /// The unit direction toward it.
    pub direction: [f32; 3],
    /// The light it sheds on a face turned to it, over π: what a lighting's
    /// color times its intensity holds.
    pub light: [f32; 3],
}

/// How far from its brightest texel a sun's disc and glow reach, in
/// radians.
const SUN_REACH: f32 = 0.105;

/// How far out the ring the sky about the sun is measured on reaches.
const SUN_RING: f32 = 0.175;

/// How much brighter than the sky's mean the brightest texel must be to be
/// a sun.
const SUN_OVER_MEAN: f32 = 40.0;

/// How much brighter than the ring about it a texel must be to be the
/// sun's.
const SUN_OVER_RING: f32 = 3.0;

/// The luminance of linear RGB `c`.
fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

impl core::fmt::Debug for Environment {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Environment").field("sh", &self.sh).finish()
    }
}

/// An equirectangular radiance map: `u` around `y` from `-z`, `v` from
/// `+y` down to `-y`, linear RGB.
struct Equirect {
    width: usize,
    height: usize,
    texels: Vec<[f32; 3]>,
}

impl Equirect {
    /// The radiance toward `uv`, bilinear, wrapping around and clamping at
    /// the poles.
    fn sample(&self, uv: [f32; 2]) -> [f32; 3] {
        let (w, h) = (self.width as f32, self.height as f32);
        let x = uv[0] * w - 0.5;
        let y = (uv[1] * h - 0.5).clamp(0.0, h - 1.0);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |xi: i32, yi: i32| {
            let xi = xi.rem_euclid(self.width as i32) as usize;
            let yi = (yi.max(0) as usize).min(self.height - 1);
            self.texels[yi * self.width + xi]
        };
        let (x0, y0) = (x0 as i32, y0 as i32);
        let (a, b, c, d) = (
            at(x0, y0),
            at(x0 + 1, y0),
            at(x0, y0 + 1),
            at(x0 + 1, y0 + 1),
        );
        core::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            top + (bottom - top) * fy
        })
    }

    /// Half its size each way, each texel the average of four.
    fn half(&self) -> Equirect {
        let (w, h) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let mut texels = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0.0f32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (2 * x + dx).min(self.width - 1);
                    let sy = (2 * y + dy).min(self.height - 1);
                    let t = self.texels[sy * self.width + sx];
                    for i in 0..3 {
                        sum[i] += t[i] * 0.25;
                    }
                }
                texels.push(sum);
            }
        }
        Equirect {
            width: w,
            height: h,
            texels,
        }
    }
}

/// The unit direction toward `uv` of an equirectangular map.
fn direction(uv: [f32; 2]) -> [f32; 3] {
    let phi = (uv[0] - 0.5) * 2.0 * PI;
    let theta = uv[1] * PI;
    let s = theta.sin();
    [phi.sin() * s, theta.cos(), -phi.cos() * s]
}

/// What cube map `faces`, each `size` texels a side, holds along direction
/// `d`, filtered between its four nearest texels on the face `d` meets.
fn cube_at(faces: &[Vec<[f32; 3]>], size: usize, d: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = d;
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    let (face, sc, tc, ma) = if ax >= ay && ax >= az {
        if x > 0.0 {
            (0, -z, -y, ax)
        } else {
            (1, z, -y, ax)
        }
    } else if ay >= az {
        if y > 0.0 {
            (2, x, z, ay)
        } else {
            (3, x, -z, ay)
        }
    } else if z > 0.0 {
        (4, x, -y, az)
    } else {
        (5, -x, -y, az)
    };
    let n = size as f32;
    let s = ((sc / ma + 1.0) * 0.5 * n - 0.5).clamp(0.0, n - 1.0);
    let t = ((tc / ma + 1.0) * 0.5 * n - 0.5).clamp(0.0, n - 1.0);
    let (s0, t0) = (s.floor() as usize, t.floor() as usize);
    let (s1, t1) = ((s0 + 1).min(size - 1), (t0 + 1).min(size - 1));
    let (fs, ft) = (s - s0 as f32, t - t0 as f32);
    let texels = &faces[face];
    let at = |s: usize, t: usize| texels.get(t * size + s).copied().unwrap_or([0.0; 3]);
    let (a, b, c, e) = (at(s0, t0), at(s1, t0), at(s0, t1), at(s1, t1));
    core::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fs;
        let bottom = c[i] + (e[i] - c[i]) * fs;
        top + (bottom - top) * ft
    })
}

fn radical_inverse(mut bits: u32) -> f32 {
    bits = bits.reverse_bits();
    bits as f32 * 2.328_306_4e-10
}

impl Environment {
    /// The environment of an equirectangular radiance map `width × height`
    /// texels large: `radiance` row by row from the top, linear RGB. Its
    /// centre column looks along `-z`, its top row up `+y`.
    ///
    /// # Panics
    ///
    /// If `radiance` holds fewer than `width × height` texels.
    pub fn from_equirect(width: u32, height: u32, radiance: &[[f32; 3]]) -> Environment {
        let (w, h) = (width.max(1) as usize, height.max(1) as usize);
        assert!(
            radiance.len() >= w * h,
            "an equirect map {w}×{h} texels large"
        );
        let map = Equirect {
            width: w,
            height: h,
            texels: radiance[..w * h].to_vec(),
        };
        let dome = DomeMap::of(&map);
        let mut env = prefilter(map, false);
        env.dome = Some(dome);
        env
    }

    /// The environment of the equirectangular radiance map an OpenEXR or
    /// Radiance `.hdr` file holds, as [`from_equirect`](Self::from_equirect)
    /// takes it: its color channels, linear, its alpha dropped.
    ///
    /// # Errors
    ///
    /// Bytes in neither format, a malformed file, or one past the raster
    /// limits.
    pub fn from_hdr(bytes: &[u8]) -> Result<Environment, viso_image::AssetError> {
        let image = viso_image::decode_hdr(bytes)?;
        Ok(Environment::from_equirect(
            image.width,
            image.height,
            &image.rgb(),
        ))
    }

    /// [`from_equirect`](Self::from_equirect) of a map with its sun taken
    /// out: the texels near its brightest, where it is far brighter than
    /// the sky's mean, that stand well over the ring of sky about them are
    /// brought down to the ring's, and what they held over it becomes the
    /// [`sun`](Self::sun), its direction their weighted mean. A map with no
    /// such texel keeps its light and has no sun.
    ///
    /// # Panics
    ///
    /// If `radiance` holds fewer than `width × height` texels.
    pub fn from_equirect_sunlit(width: u32, height: u32, radiance: &[[f32; 3]]) -> Environment {
        let (w, h) = (width.max(1) as usize, height.max(1) as usize);
        assert!(
            radiance.len() >= w * h,
            "an equirect map {w}×{h} texels large"
        );
        let mut map = Equirect {
            width: w,
            height: h,
            texels: radiance[..w * h].to_vec(),
        };
        let dome = DomeMap::of(&map);
        let sun = take_sun(&mut map);
        let mut env = prefilter(map, false);
        env.sun = sun;
        env.dome = Some(dome);
        env
    }

    /// [`from_hdr`](Self::from_hdr) with its sun taken out, as
    /// [`from_equirect_sunlit`](Self::from_equirect_sunlit) takes it.
    ///
    /// # Errors
    ///
    /// As [`from_hdr`](Self::from_hdr).
    pub fn from_hdr_sunlit(bytes: &[u8]) -> Result<Environment, viso_image::AssetError> {
        let image = viso_image::decode_hdr(bytes)?;
        Ok(Environment::from_equirect_sunlit(
            image.width,
            image.height,
            &image.rgb(),
        ))
    }

    /// The environment of a KTX2 cube map's base level: its six faces
    /// (`+x`, `-x`, `+y`, `-y`, `+z`, `-z`, each seen from the centre as a
    /// cube map's faces are), half or full floats taken as linear
    /// radiance and any other format's colors decoded from sRGB where the
    /// file says so, resampled onto an equirectangular map four faces
    /// across (at most 2048) and taken as
    /// [`from_equirect`](Self::from_equirect) takes it.
    ///
    /// # Errors
    ///
    /// Bytes that are not a KTX2 file, a malformed one, or one that is not
    /// a cube map.
    pub fn from_ktx2(bytes: &[u8]) -> Result<Environment, viso_image::AssetError> {
        let file = viso_image::Ktx2::parse(bytes)?;
        if file.faces() != 6 {
            return Err(viso_image::AssetError::Decode(
                "the KTX2 file is not a cube map".into(),
            ));
        }
        let srgb = file.srgb();
        let faces = (0..6)
            .map(|f| {
                let texels = file.texels_f32(0, file.image_index(0, 0, f, 0))?;
                Ok(texels
                    .into_iter()
                    .map(|t| {
                        let rgb = [t[0], t[1], t[2]];
                        if srgb {
                            rgb.map(viso_math::srgb_to_linear)
                        } else {
                            rgb
                        }
                    })
                    .collect::<Vec<_>>())
            })
            .collect::<Result<Vec<_>, viso_image::AssetError>>()?;
        let size = file.size().0 as usize;
        let width = (size * 4).min(2048);
        let height = width / 2;
        let mut radiance = Vec::with_capacity(width * height);
        for y in 0..height {
            let theta = (y as f32 + 0.5) / height as f32 * PI;
            for x in 0..width {
                let phi = ((x as f32 + 0.5) / width as f32 - 0.5) * 2.0 * PI;
                let d = [
                    theta.sin() * phi.sin(),
                    theta.cos(),
                    -theta.sin() * phi.cos(),
                ];
                radiance.push(cube_at(&faces, size, d));
            }
        }
        Ok(Environment::from_equirect(
            width as u32,
            height as u32,
            &radiance,
        ))
    }

    /// The environment of a painted or photographed panorama in an
    /// ordinary image file (PNG, JPEG, WebP, …), its sRGB colors taken as
    /// linear radiance times `strength`; or of an OpenEXR or Radiance
    /// `.hdr` file, as [`from_hdr`](Self::from_hdr) takes it, times
    /// `strength`.
    ///
    /// # Errors
    ///
    /// Bytes in no format the image decoder reads, or a malformed file.
    pub fn from_image(bytes: &[u8], strength: f32) -> Result<Environment, viso_image::AssetError> {
        let (width, height, mut radiance) = match viso_image::decode_hdr(bytes) {
            Ok(image) => (image.width, image.height, image.rgb()),
            Err(_) => {
                let image = viso_image::raster::decode_straight(bytes)?;
                let linear = |c: u8| {
                    let c = f32::from(c) / 255.0;
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                let texels = image
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| [linear(p[0]), linear(p[1]), linear(p[2])])
                    .collect();
                (image.width, image.height, texels)
            }
        };
        for t in &mut radiance {
            *t = t.map(|c| c * strength);
        }
        Ok(Environment::from_equirect(width, height, &radiance))
    }

    /// The sun [`from_equirect_sunlit`](Self::from_equirect_sunlit) took
    /// out of its light, if it found one.
    pub fn sun(&self) -> Option<EnvironmentSun> {
        self.sun
    }

    /// Its mean radiance about the horizon, a little below to a little
    /// above: the color of distant air seen against it.
    pub fn horizon(&self) -> [f32; 3] {
        self.horizon
    }

    /// A sky that brightens from `horizon` to `sky` overhead, over ground
    /// that darkens from `horizon` to `ground` beneath: the environment of a
    /// frame that names none, from its lighting's sky and ground colors.
    pub fn gradient(sky: [f32; 3], horizon: [f32; 3], ground: [f32; 3]) -> Environment {
        prefilter(gradient_map(sky, horizon, ground), true)
    }

    /// The prefiltered atlas the programs sample:
    /// [`ENV_WIDTH`](viso_gpu::scene::ENV_WIDTH) ×
    /// [`ENV_HEIGHT`](viso_gpu::scene::ENV_HEIGHT) RGBA half floats, row by
    /// row from the top.
    pub fn atlas(&self) -> &[u16] {
        &self.texels
    }

    /// Its diffuse irradiance over π as the nine spherical harmonic terms a
    /// frame's uniforms hold.
    pub fn harmonics(&self) -> &[[f32; 4]; 9] {
        &self.sh
    }

    /// Its diffuse irradiance over π at unit normal `n`.
    pub fn irradiance(&self, n: [f32; 3]) -> [f32; 3] {
        viso_gpu::scene::sh_irradiance(&self.sh, n)
    }
}

/// The equirect map of [`Environment::gradient`]: each row one color.
fn gradient_map(sky: [f32; 3], horizon: [f32; 3], ground: [f32; 3]) -> Equirect {
    let (w, h) = (64usize, 32usize);
    let mut texels = Vec::with_capacity(w * h);
    for y in 0..h {
        let v = (y as f32 + 0.5) / h as f32;
        let up = (v * PI).cos();
        let (to, t) = if up >= 0.0 {
            (sky, up.sqrt())
        } else {
            (ground, (-up).sqrt())
        };
        let c: [f32; 3] = core::array::from_fn(|i| horizon[i] + (to[i] - horizon[i]) * t);
        texels.extend(core::iter::repeat_n(c, w));
    }
    Equirect {
        width: w,
        height: h,
        texels,
    }
}

/// `source` prefiltered into the atlas, with its irradiance. A source the
/// same all along each of its rows (`rows_even`), turning only with
/// elevation, prefilters to rows the same all along: the first texel of
/// each is filtered and copied along it.
fn prefilter(source: Equirect, rows_even: bool) -> Environment {
    // The source and its chain of halves, for sampling a direction at the
    // detail a sample's solid angle covers.
    let mut chain = vec![source];
    while chain.last().is_some_and(|m| m.width > 4) {
        let next = chain.last().expect("non-empty").half();
        chain.push(next);
    }
    let base_texel = 4.0 * PI / (chain[0].width * chain[0].height) as f32;
    let fetch = |dir: [f32; 3], lod: f32| -> [f32; 3] {
        let uv = env_direction_uv(dir);
        let lod = lod.clamp(0.0, (chain.len() - 1) as f32);
        let k = lod.floor() as usize;
        let a = chain[k].sample(uv);
        if k + 1 >= chain.len() {
            return a;
        }
        let b = chain[k + 1].sample(uv);
        let t = lod - k as f32;
        core::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    };
    let mut texels = vec![0u16; (ENV_WIDTH * ENV_HEIGHT * 4) as usize];
    for level in 0..ENV_LEVELS {
        let (lw, lh) = (
            (ENV_WIDTH >> level) as usize,
            (ENV_WIDTH >> (level + 1)) as usize,
        );
        let row0 = (ENV_WIDTH - (ENV_WIDTH >> level)) as usize;
        let roughness = level as f32 / (ENV_LEVELS - 1) as f32;
        let alpha = roughness * roughness;
        let a2 = alpha * alpha;
        // The level's sample directions about +z, each with its weight's
        // source detail: GGX-distributed half vectors reflected about it.
        let samples: Vec<([f32; 3], f32)> = if level == 0 {
            Vec::new()
        } else {
            (0..SAMPLES)
                .filter_map(|i| {
                    let (u, v) = (i as f32 / SAMPLES as f32, radical_inverse(i));
                    let phi = 2.0 * PI * u;
                    let cos_t = ((1.0 - v) / (1.0 + (a2 - 1.0) * v)).sqrt();
                    let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
                    let hv = [sin_t * phi.cos(), sin_t * phi.sin(), cos_t];
                    // With the view along the normal, L = 2 (N·H) H - N.
                    let l = [
                        2.0 * cos_t * hv[0],
                        2.0 * cos_t * hv[1],
                        2.0 * cos_t * cos_t - 1.0,
                    ];
                    if l[2] <= 0.0 {
                        return None;
                    }
                    let d = cos_t * cos_t * (a2 - 1.0) + 1.0;
                    let pdf = a2 / (PI * d * d) / 4.0;
                    let solid = 1.0 / (SAMPLES as f32 * pdf);
                    let lod = 0.5 * (solid / base_texel).log2() + 1.0;
                    Some((l, lod))
                })
                .collect()
        };
        let filtered = if rows_even { 1 } else { lw };
        for y in 0..lh {
            for x in 0..filtered {
                let uv = [(x as f32 + 0.5) / lw as f32, (y as f32 + 0.5) / lh as f32];
                let n = direction(uv);
                let c = if level == 0 {
                    fetch(n, 0.0)
                } else {
                    // A frame about the normal.
                    let up = if n[1].abs() < 0.999 {
                        [0.0, 1.0, 0.0]
                    } else {
                        [1.0, 0.0, 0.0]
                    };
                    let t = normalize(cross(up, n));
                    let b = cross(n, t);
                    let mut sum = [0.0f32; 3];
                    let mut weight = 0.0f32;
                    for &(l, lod) in &samples {
                        let d: [f32; 3] =
                            core::array::from_fn(|i| t[i] * l[0] + b[i] * l[1] + n[i] * l[2]);
                        let c = fetch(d, lod);
                        for i in 0..3 {
                            sum[i] += c[i] * l[2];
                        }
                        weight += l[2];
                    }
                    sum.map(|s| s / weight.max(1e-6))
                };
                let at = ((row0 + y) * ENV_WIDTH as usize + x) * 4;
                for i in 0..3 {
                    texels[at + i] = f32_to_f16(c[i].max(0.0));
                }
                texels[at + 3] = f32_to_f16(1.0);
            }
            if rows_even {
                let row = (row0 + y) * ENV_WIDTH as usize * 4;
                let (first, rest) = texels[row..row + lw * 4].split_at_mut(4);
                for texel in rest.as_chunks_mut::<4>().0 {
                    texel.copy_from_slice(first);
                }
            }
        }
    }
    let horizon = horizon_of(&chain);
    Environment {
        texels,
        sun: None,
        horizon,
        dome: None,
        sh: irradiance_sh(
            chain
                .iter()
                .find(|m| m.width <= 128)
                .unwrap_or(&chain[chain.len() - 1]),
        ),
    }
}

/// The mean radiance between a little below the horizon and a little
/// above, of the first of `chain` at most 256 texels wide.
fn horizon_of(chain: &[Equirect]) -> [f32; 3] {
    let map = chain
        .iter()
        .find(|m| m.width <= 256)
        .unwrap_or(&chain[chain.len() - 1]);
    let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
    for y in 0..map.height {
        let up = ((y as f32 + 0.5) / map.height as f32 * PI).cos();
        if !(-0.05..=0.06).contains(&up) {
            continue;
        }
        for t in &map.texels[y * map.width..(y + 1) * map.width] {
            for i in 0..3 {
                sum[i] += t[i];
            }
            n += 1.0;
        }
    }
    if n == 0.0 {
        // Too coarse to have a row there: the middle row.
        let y = map.height / 2;
        for t in &map.texels[y * map.width..(y + 1) * map.width] {
            for i in 0..3 {
                sum[i] += t[i];
            }
            n += 1.0;
        }
    }
    sum.map(|s| s / n.max(1.0))
}

/// The sun of `map`, taken out of it: see
/// [`Environment::from_equirect_sunlit`].
fn take_sun(map: &mut Equirect) -> Option<EnvironmentSun> {
    let (w, h) = (map.width, map.height);
    let row_solid = |y: usize| {
        let theta = (y as f32 + 0.5) / h as f32 * PI;
        (2.0 * PI / w as f32) * (PI / h as f32) * theta.sin()
    };
    let uv = |x: usize, y: usize| [(x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32];
    let (mut total, mut peak, mut at) = (0.0f32, 0.0f32, 0usize);
    for y in 0..h {
        let solid = row_solid(y);
        for x in 0..w {
            let l = luminance(map.texels[y * w + x]);
            total += l * solid;
            if l > peak {
                (peak, at) = (l, y * w + x);
            }
        }
    }
    let mean = total / (4.0 * PI);
    if peak <= mean * SUN_OVER_MEAN || peak <= 0.0 {
        return None;
    }
    let centre = direction(uv(at % w, at / w));
    // The rows the ring reaches.
    let row_of = |theta: f32| ((theta / PI * h as f32) as isize).clamp(0, h as isize - 1) as usize;
    let theta_c = centre[1].clamp(-1.0, 1.0).acos();
    let rows = row_of(theta_c - SUN_RING)..=row_of(theta_c + SUN_RING);
    let (reach, ring_out) = (SUN_REACH.cos(), SUN_RING.cos());
    let (mut ring, mut ring_n) = ([0.0f32; 3], 0.0f32);
    for y in rows.clone() {
        for x in 0..w {
            let c = dot(direction(uv(x, y)), centre);
            if c < reach && c >= ring_out {
                let t = map.texels[y * w + x];
                for i in 0..3 {
                    ring[i] += t[i];
                }
                ring_n += 1.0;
            }
        }
    }
    let ring = ring.map(|r| r / ring_n.max(1.0));
    let over = luminance(ring).max(mean) * SUN_OVER_RING;
    let (mut light, mut toward) = ([0.0f32; 3], [0.0f32; 3]);
    for y in rows {
        let solid = row_solid(y);
        for x in 0..w {
            let d = direction(uv(x, y));
            let t = &mut map.texels[y * w + x];
            if dot(d, centre) < reach || luminance(*t) <= over {
                continue;
            }
            let excess: [f32; 3] = core::array::from_fn(|i| (t[i] - ring[i]).max(0.0));
            let weight = luminance(excess) * solid;
            for i in 0..3 {
                light[i] += excess[i] * solid / PI;
                toward[i] += d[i] * weight;
            }
            *t = ring;
        }
    }
    let length = dot(toward, toward).sqrt();
    if length <= 0.0 {
        return None;
    }
    Some(EnvironmentSun {
        direction: toward.map(|t| t / length),
        light,
    })
}

/// The irradiance over π of `map` as nine spherical harmonic terms, each
/// scaled by its basis constant and the cosine lobe's band factor so the
/// irradiance is their polynomial at the normal.
fn irradiance_sh(map: &Equirect) -> [[f32; 4]; 9] {
    let mut l = [[0.0f32; 3]; 9];
    let mut total = 0.0f32;
    for y in 0..map.height {
        let v = (y as f32 + 0.5) / map.height as f32;
        let theta = v * PI;
        let solid = (2.0 * PI / map.width as f32) * (PI / map.height as f32) * theta.sin();
        for x in 0..map.width {
            let uv = [(x as f32 + 0.5) / map.width as f32, v];
            let [dx, dy, dz] = direction(uv);
            let c = map.texels[y * map.width + x];
            total += solid;
            let basis = [
                0.282_095,
                0.488_603 * dy,
                0.488_603 * dz,
                0.488_603 * dx,
                1.092_548 * dx * dy,
                1.092_548 * dy * dz,
                0.315_392 * (3.0 * dz * dz - 1.0),
                1.092_548 * dx * dz,
                0.546_274 * (dx * dx - dy * dy),
            ];
            for (term, b) in l.iter_mut().zip(basis) {
                for i in 0..3 {
                    term[i] += c[i] * b * solid;
                }
            }
        }
    }
    // The texels' solid angles sum to the sphere's; the cosine lobe's bands
    // over π, times each basis constant again, make the polynomial the
    // programs evaluate.
    let sphere = 4.0 * PI / total.max(1e-6);
    let band = [
        1.0,
        2.0 / 3.0,
        2.0 / 3.0,
        2.0 / 3.0,
        0.25,
        0.25,
        0.25,
        0.25,
        0.25,
    ];
    let constant = [
        0.282_095, 0.488_603, 0.488_603, 0.488_603, 1.092_548, 1.092_548, 0.315_392, 1.092_548,
        0.546_274,
    ];
    core::array::from_fn(|k| {
        let s = band[k] * constant[k] * sphere;
        [l[k][0] * s, l[k][1] * s, l[k][2] * s, 0.0]
    })
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if len > 0.0 { a.map(|v| v / len) } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_gpu::f16_to_f32;

    /// A 512 × 256 sky of `sky` with a sun toward `sun` a little over
    /// half a degree wide, of radiance `bright`.
    fn sunny(sky: [f32; 3], sun: [f32; 3], bright: f32) -> Vec<[f32; 3]> {
        let (w, h) = (512usize, 256usize);
        let sun = normalize(sun);
        let mut map = vec![sky; w * h];
        for y in 0..h {
            for x in 0..w {
                let d = direction([(x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32]);
                if dot(d, sun) > 0.006f32.cos() {
                    map[y * w + x] = [bright, bright * 0.95, bright * 0.85];
                }
            }
        }
        map
    }

    #[test]
    fn a_photographed_sun_is_taken_out_of_the_sky_into_a_light() {
        let toward = [0.3, 0.6, -0.74];
        let map = sunny([0.4, 0.5, 0.7], toward, 20_000.0);
        // What the sun's texels hold over the sky, on a face turned to it.
        let (w, h) = (512usize, 256usize);
        let mut want = 0.0f32;
        for y in 0..h {
            let theta = (y as f32 + 0.5) / h as f32 * PI;
            let solid = (2.0 * PI / w as f32) * (PI / h as f32) * theta.sin();
            for x in 0..w {
                let r = map[y * w + x][0];
                if r > 1.0 {
                    want += (r - 0.4) * solid / PI;
                }
            }
        }
        let env = Environment::from_equirect_sunlit(512, 256, &map);
        let sun = env.sun().expect("a sun");
        let d = normalize(toward);
        assert!(dot(sun.direction, d) > 0.9998, "{:?}", sun.direction);
        assert!((sun.light[0] - want).abs() < want * 0.02, "{sun:?}, {want}");
        assert!(sun.light[2] < sun.light[0]);
        // What is left lights as the sky alone does.
        let left = env.irradiance([0.0, 1.0, 0.0]);
        assert!((left[0] - 0.4).abs() < 0.03, "{left:?}");
        // Without taking it, the sky's light holds it.
        let whole = Environment::from_equirect(512, 256, &map);
        assert!(whole.sun().is_none());
        assert!(whole.irradiance(d)[0] > 0.4 + want * 0.5);
    }

    #[test]
    fn a_painted_panorama_lights_by_its_colors_in_linear_light() {
        // A flat 16 × 8 picture of sRGB (188, 137, 255): linear about
        // (0.5, 0.25, 1).
        let bgra: Vec<u8> = [255u8, 137, 188, 255].repeat(128);
        let png = viso_image::snapshot::Image::from_bgra8(16, 8, &bgra).to_png();
        let env = Environment::from_image(&png, 2.0).expect("decodes");
        let e = env.irradiance([0.0, 1.0, 0.0]);
        for (a, b) in e.iter().zip([1.0, 0.5, 2.0]) {
            assert!((a - b).abs() < 0.05, "{e:?}");
        }
        assert!(Environment::from_image(b"not an image", 1.0).is_err());
    }

    #[test]
    fn an_overcast_sky_has_no_sun() {
        let map = sunny([0.4, 0.5, 0.7], [0.0, 1.0, 0.2], 2.0);
        assert!(
            Environment::from_equirect_sunlit(512, 256, &map)
                .sun()
                .is_none()
        );
    }

    #[test]
    fn a_gradient_filtered_a_texel_a_row_is_the_gradient_filtered_whole() {
        let map = || gradient_map([0.6, 0.7, 1.0], [0.4, 0.3, 0.2], [0.1, 0.1, 0.1]);
        let (rows, whole) = (prefilter(map(), true), prefilter(map(), false));
        for (at, (a, b)) in rows.atlas().iter().zip(whole.atlas()).enumerate() {
            let (a, b) = (f16_to_f32(*a), f16_to_f32(*b));
            assert!(
                (a - b).abs() <= 2e-3 * b.abs().max(0.1),
                "texel {at}: {a} against {b}"
            );
        }
        assert_eq!(rows.harmonics(), whole.harmonics());
    }

    #[test]
    fn the_horizon_is_the_color_about_it() {
        let env = Environment::gradient([0.6, 0.7, 1.0], [0.4, 0.3, 0.2], [0.1, 0.1, 0.1]);
        // Its rows nearest, a little above and below, half way to the sky
        // and the ground.
        let c = env.horizon();
        for (a, b) in c.iter().zip([0.4, 0.3, 0.2]) {
            assert!((a - b).abs() < 0.1, "{c:?}");
        }
        assert!(c[0] > c[1] && c[1] > c[2], "{c:?}");
    }

    #[test]
    fn a_constant_environment_is_its_constant_everywhere() {
        let env = Environment::from_equirect(16, 8, &[[0.5, 0.25, 1.0]; 128]);
        for n in [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, -0.6, 0.8]] {
            let e = env.irradiance(n);
            for (a, b) in e.iter().zip([0.5, 0.25, 1.0]) {
                assert!((a - b).abs() < 0.02, "{n:?}: {e:?}");
            }
        }
        // Every level of the atlas holds it.
        for level in 0..ENV_LEVELS {
            let row = (ENV_WIDTH - (ENV_WIDTH >> level)) as usize;
            let at = (row * ENV_WIDTH as usize + 3) * 4;
            let r = f16_to_f32(env.texels[at]);
            assert!((r - 0.5).abs() < 0.01, "level {level}: {r}");
        }
    }

    #[test]
    fn a_radiance_file_lights_like_its_radiance() {
        // A 16 × 8 flat Radiance map of one color, near (0.5, 0.25, 1).
        let mut file = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 8 +X 16\n".to_vec();
        for _ in 0..128 {
            file.extend_from_slice(&[63, 31, 127, 129]);
        }
        let env = Environment::from_hdr(&file).expect("decodes");
        let e = env.irradiance([0.0, 1.0, 0.0]);
        for (a, b) in e.iter().zip([0.5, 0.25, 1.0]) {
            assert!((a - b).abs() < 0.03, "{e:?}");
        }
        assert!(Environment::from_hdr(b"not an image").is_err());
    }

    #[test]
    fn a_gradient_lights_an_upward_face_by_its_sky() {
        let env = Environment::gradient([0.6, 0.7, 1.0], [0.4, 0.4, 0.4], [0.1, 0.1, 0.1]);
        let up = env.irradiance([0.0, 1.0, 0.0]);
        let down = env.irradiance([0.0, -1.0, 0.0]);
        assert!(up[2] > 0.7 && up[2] < 1.0, "{up:?}");
        assert!(down[0] < 0.25, "{down:?}");
    }

    #[test]
    fn a_rough_level_blurs_a_bright_spot() {
        // A bright patch straight ahead along -z.
        let (w, h) = (64usize, 32usize);
        let mut radiance = vec![[0.0f32; 3]; w * h];
        for y in 14..18 {
            for x in 30..34 {
                radiance[y * w + x] = [10.0; 3];
            }
        }
        let env = Environment::from_equirect(w as u32, h as u32, &radiance);
        let at = |level: u32, uv: [f32; 2]| {
            let (lw, lh) = (ENV_WIDTH >> level, ENV_WIDTH >> (level + 1));
            let row = ENV_WIDTH - (ENV_WIDTH >> level);
            let x = ((uv[0] * lw as f32) as u32).min(lw - 1);
            let y = row + ((uv[1] * lh as f32) as u32).min(lh - 1);
            f16_to_f32(env.texels[((y * ENV_WIDTH + x) * 4) as usize])
        };
        // Sharp at level 0, spread wider and dimmer at the roughest.
        assert!(at(0, [0.5, 0.5]) > 5.0);
        assert!(at(0, [0.6, 0.5]) < 0.1);
        assert!(at(ENV_LEVELS - 1, [0.5, 0.5]) < at(0, [0.5, 0.5]));
        assert!(at(ENV_LEVELS - 1, [0.6, 0.5]) > 0.01);
    }
}
