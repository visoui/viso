//! Filters a layer runs over what its content drew, before its blur and its
//! color effects: an erosion or dilation, Perlin turbulence, and the
//! content displaced by turbulence; and the tables they and a
//! [`Lookup`](crate::color_effect::Lookup) read.
//!
//! The noise is the Filter Effects `feTurbulence` reference: a lattice of
//! 256 cells drawn from a seed, its gradients per channel, summed over
//! octaves, optionally stitched to a tile. The lattice rides to the GPU as a
//! small data texture ([`noise_lattice`]), so a shader evaluates the noise at
//! each pixel where it lands, however the layer is scaled.

use viso_gpu::{TextureFormat, TextureId};

use crate::asset::{RasterImage, Texels};

/// One filter stage of the layer just opened ([`Primitive::LayerFilter`]).
///
/// [`Primitive::LayerFilter`]: crate::Primitive::LayerFilter
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LayerFilter {
    /// Each premultiplied channel the least (erode) or greatest (dilate) over
    /// a box `±radius` points about each pixel; what lies past the layer's
    /// clip takes no part.
    Morphology {
        /// Half the box, in points across and down.
        radius: [f32; 2],
        /// Grow the content instead of shrinking it.
        dilate: bool,
    },
    /// Turbulence in place of the content's color, the content's alpha its
    /// coverage: the noise over the shape the content draws.
    Turbulence(Turbulence),
    /// The content read `scale × (channel − ½)` noise units from each pixel,
    /// the channels those of the noise there.
    Displace(Displace),
}

/// Perlin turbulence as `feTurbulence` defines it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turbulence {
    /// The seed's lattice, a [`noise_lattice`] texture.
    pub lattice: TextureId,
    /// Points to the noise's own space: `(x, y)` goes to
    /// `(a·x + c·y + e, b·x + d·y + f)` for `[a, b, c, d, e, f]`.
    pub to_noise: [f32; 6],
    /// Lattice cells a noise unit, across and down.
    pub frequency: [f32; 2],
    /// How many octaves it sums.
    pub octaves: u32,
    /// Fractal noise (signed octaves, centered on ½), else turbulence (their
    /// magnitudes).
    pub fractal: bool,
    /// The tile `[x, y, width, height]` in noise units it repeats seamlessly
    /// over, if any.
    pub stitch: Option<[f32; 4]>,
    /// Its values are sRGB-encoded color rather than linear light.
    pub srgb: bool,
}

/// The content displaced by turbulence, as `feDisplacementMap` reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Displace {
    /// The noise whose channels move each pixel.
    pub noise: Turbulence,
    /// Noise units a whole channel moves a pixel.
    pub scale: f32,
    /// The channels (`0` red … `3` alpha) moving it across and down.
    pub channels: [u8; 2],
    /// The channels are read sRGB-encoded rather than in linear light.
    pub srgb: bool,
}

impl LayerFilter {
    /// How far, in points, what it draws reaches past what its content drew.
    pub(crate) fn reach(&self) -> f32 {
        match self {
            LayerFilter::Morphology { radius, .. } => radius[0].max(radius[1]).max(0.0),
            LayerFilter::Turbulence(_) => 0.0,
            LayerFilter::Displace(d) => d.scale.abs() * 0.5 * d.noise.points_per_unit(),
        }
    }

    /// `key` with everything it draws by folded in.
    pub(crate) fn keyed(&self, key: crate::damage::Key) -> crate::damage::Key {
        let noise = |key: crate::damage::Key, n: &Turbulence| {
            key.word(u64::from(n.lattice.index()))
                .word(u64::from(n.lattice.generation))
                .f32s(&n.to_noise)
                .f32s(&n.frequency)
                .f32s(&n.stitch.unwrap_or([f32::NAN; 4]))
                .word(u64::from(n.octaves))
                .word(u64::from(n.fractal) | u64::from(n.srgb) << 1)
        };
        match self {
            LayerFilter::Morphology { radius, dilate } => {
                key.word(1).f32s(radius).word(u64::from(*dilate))
            }
            LayerFilter::Turbulence(n) => noise(key.word(2), n),
            LayerFilter::Displace(d) => noise(key.word(3), &d.noise)
                .f32s(&[d.scale])
                .word(u64::from(d.channels[0]) | u64::from(d.channels[1]) << 8)
                .word(u64::from(d.srgb)),
        }
    }
}

impl Turbulence {
    /// Its frequency fitted to its tile, and the tile in lattice cells at its
    /// first octave: `[width, height, wrap x, wrap y]`.
    pub(crate) fn stitched(&self) -> ([f32; 2], Option<[f32; 4]>) {
        let freq = self.frequency.map(f64::from);
        match self.stitch {
            None => (self.frequency, None),
            Some(tile) => {
                let (freq, s) = stitch(freq, tile.map(f64::from));
                (
                    freq.map(|f| f as f32),
                    Some([s.width, s.height, s.wrap_x, s.wrap_y].map(|v| v as f32)),
                )
            }
        }
    }

    /// Points a noise unit spans, on average over its directions.
    pub(crate) fn points_per_unit(&self) -> f32 {
        let [a, b, c, d, _, _] = self.to_noise;
        let det = (a * d - b * c).abs();
        if det > 0.0 { 1.0 / det.sqrt() } else { 0.0 }
    }
}

/// `freq` fitted to put a whole number of cells across `tile`
/// (`[x, y, width, height]`), and the tile in cells at the first octave.
pub(crate) fn stitch(freq: [f64; 2], tile: [f64; 4]) -> ([f64; 2], Stitch) {
    let [tx, ty, tw, th] = tile;
    let fit = |f: f64, size: f64| {
        if f == 0.0 || size <= 0.0 {
            return f;
        }
        let lo = (size * f).floor() / size;
        let hi = (size * f).ceil() / size;
        if lo > 0.0 && f / lo < hi / f { lo } else { hi }
    };
    let (fx, fy) = (fit(freq[0], tw), fit(freq[1], th));
    let width = (tw * fx + 0.5) as i64;
    let height = (th * fy + 0.5) as i64;
    (
        [fx, fy],
        Stitch {
            width,
            height,
            wrap_x: (tx * fx + PERLIN_N as f64 + width as f64) as i64,
            wrap_y: (ty * fy + PERLIN_N as f64 + height as f64) as i64,
        },
    )
}

/// The lattice of `seed` as the texture a [`Turbulence`] reads: 256 × 8
/// [`Rgba8Data`](TextureFormat::Rgba8Data), rows 0 to 3 each channel's
/// gradients (a component as two bytes, high first, over `[-1, 1]`), row 4
/// the lattice selector in red.
pub fn noise_lattice(seed: i32) -> RasterImage {
    let lattice = Lattice::new(seed);
    let mut texels = vec![0u8; 256 * 8 * 4];
    for (channel, gradients) in lattice.gradient.iter().enumerate() {
        for (i, g) in gradients.iter().take(B_SIZE).enumerate() {
            let at = (channel * 256 + i) * 4;
            for (k, v) in g.iter().enumerate() {
                let q = (((v + 1.0) * 0.5 * 65535.0).round()).clamp(0.0, 65535.0) as u16;
                texels[at + 2 * k] = (q >> 8) as u8;
                texels[at + 2 * k + 1] = q as u8;
            }
        }
    }
    for (i, s) in lattice.selector.iter().take(B_SIZE).enumerate() {
        texels[(4 * 256 + i) * 4] = *s as u8;
    }
    data(256, 8, texels)
}

/// The curves `curve(channel, input)` as the table a
/// [`Lookup`](crate::color_effect::Lookup) reads: 256 × 1
/// [`Rgba8Data`](TextureFormat::Rgba8Data), each channel (`0` red … `3`
/// alpha) at `i / 255`, clamped to `[0, 1]`.
pub fn lookup_table(curve: impl Fn(usize, f32) -> f32) -> RasterImage {
    let mut texels = vec![0u8; 256 * 4];
    for (i, texel) in texels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        for (c, v) in texel.iter_mut().enumerate() {
            *v = (curve(c, i as f32 / 255.0).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    data(256, 1, texels)
}

fn data(width: u32, height: u32, texels: Vec<u8>) -> RasterImage {
    RasterImage {
        width,
        height,
        natural: [width as f32, height as f32],
        format: TextureFormat::Rgba8Data,
        texels: Texels::owned(texels),
        peak: 1.0,
        recolor: false,
    }
}

pub(crate) const B_SIZE: usize = 0x100;
const B_MASK: i64 = 0xff;
/// What the noise adds to a coordinate before it takes its cell.
pub(crate) const PERLIN_N: i64 = 0x1000;

/// The lattice the noise of one seed is drawn from.
pub(crate) struct Lattice {
    pub(crate) selector: [usize; B_SIZE + B_SIZE + 2],
    pub(crate) gradient: [[[f64; 2]; B_SIZE + B_SIZE + 2]; 4],
}

const RAND_M: i64 = 2_147_483_647;
const RAND_A: i64 = 16807;
const RAND_Q: i64 = 127_773;
const RAND_R: i64 = 2836;

fn random(seed: i64) -> i64 {
    let r = RAND_A * (seed % RAND_Q) - RAND_R * (seed / RAND_Q);
    if r <= 0 { r + RAND_M } else { r }
}

impl Lattice {
    pub(crate) fn new(seed: i32) -> Box<Lattice> {
        let mut seed = i64::from(seed);
        if seed <= 0 {
            seed = -(seed % (RAND_M - 1)) + 1;
        }
        if seed > RAND_M - 1 {
            seed = RAND_M - 1;
        }
        let mut l = Box::new(Lattice {
            selector: [0; B_SIZE + B_SIZE + 2],
            gradient: [[[0.0; 2]; B_SIZE + B_SIZE + 2]; 4],
        });
        for channel in &mut l.gradient {
            for (i, g) in channel.iter_mut().take(B_SIZE).enumerate() {
                l.selector[i] = i;
                for v in g.iter_mut() {
                    seed = random(seed);
                    *v = ((seed % (B_SIZE as i64 * 2)) - B_SIZE as i64) as f64 / B_SIZE as f64;
                }
                let s = (g[0] * g[0] + g[1] * g[1]).sqrt();
                if s > 0.0 {
                    *g = [g[0] / s, g[1] / s];
                }
            }
        }
        for i in (1..B_SIZE).rev() {
            let k = l.selector[i];
            seed = random(seed);
            let j = (seed % B_SIZE as i64) as usize;
            l.selector[i] = l.selector[j];
            l.selector[j] = k;
        }
        for i in 0..B_SIZE + 2 {
            l.selector[B_SIZE + i] = l.selector[i];
            for channel in &mut l.gradient {
                channel[B_SIZE + i] = channel[i];
            }
        }
        l
    }

    /// The noise of all four channels at `v`.
    pub(crate) fn noise2(&self, v: [f64; 2], stitch: Option<&Stitch>) -> [f64; 4] {
        let t = v[0] + PERLIN_N as f64;
        let mut bx0 = t as i64;
        let mut bx1 = bx0 + 1;
        let rx0 = t - (t as i64) as f64;
        let rx1 = rx0 - 1.0;
        let t = v[1] + PERLIN_N as f64;
        let mut by0 = t as i64;
        let mut by1 = by0 + 1;
        let ry0 = t - (t as i64) as f64;
        let ry1 = ry0 - 1.0;
        if let Some(s) = stitch {
            if bx0 >= s.wrap_x {
                bx0 -= s.width;
            }
            if bx1 >= s.wrap_x {
                bx1 -= s.width;
            }
            if by0 >= s.wrap_y {
                by0 -= s.height;
            }
            if by1 >= s.wrap_y {
                by1 -= s.height;
            }
        }
        let (bx0, bx1, by0, by1) = (
            (bx0 & B_MASK) as usize,
            (bx1 & B_MASK) as usize,
            (by0 & B_MASK) as usize,
            (by1 & B_MASK) as usize,
        );
        let i = self.selector[bx0];
        let j = self.selector[bx1];
        let b00 = self.selector[i + by0];
        let b10 = self.selector[j + by0];
        let b01 = self.selector[i + by1];
        let b11 = self.selector[j + by1];
        let sx = rx0 * rx0 * (3.0 - 2.0 * rx0);
        let sy = ry0 * ry0 * (3.0 - 2.0 * ry0);
        let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
        core::array::from_fn(|k| {
            let g = &self.gradient[k];
            let u = rx0 * g[b00][0] + ry0 * g[b00][1];
            let v = rx1 * g[b10][0] + ry0 * g[b10][1];
            let a = lerp(sx, u, v);
            let u = rx0 * g[b01][0] + ry1 * g[b01][1];
            let v = rx1 * g[b11][0] + ry1 * g[b11][1];
            let b = lerp(sx, u, v);
            lerp(sy, a, b)
        })
    }
}

/// A stitched tile in lattice cells: its size, and the cell from which it
/// wraps back.
#[derive(Clone, Copy)]
pub(crate) struct Stitch {
    pub(crate) width: i64,
    pub(crate) height: i64,
    pub(crate) wrap_x: i64,
    pub(crate) wrap_y: i64,
}
