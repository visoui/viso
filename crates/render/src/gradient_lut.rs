//! The 1D gradient LUT atlas: a texture the renderer bakes gradient ramps into,
//! one row per distinct gradient, plus the CPU backing it uploads from.
//!
//! A gradient with three or more stops (or a non-linear
//! [`InterpolationSpace`]) is too expensive to evaluate per fragment, so its
//! ramp is baked once into a [`LUT_WIDTH`]-texel row of premultiplied linear
//! RGBA and sampled at `(t, lut_v)` thereafter. Two-stop
//! linear-space gradients skip this atlas entirely and lerp inline in the
//! shader.
//!
//! The bake is keyed ([`LutKey`]): a repeated gradient hits the same row with
//! **zero** rebaking, so a static gradient is built once and never recreated
//! per frame. Rows are assigned top to bottom. A full atlas frees no row on its
//! own: the caller, which knows which rows its draws still sample, hands
//! those to [`release`](GradientLutAtlas::release), and every other row is
//! free for the ramps to come, so no draw ever samples a row baked over.
//!
//! Structurally a sibling of [`ColorAtlas`](crate::color_atlas::ColorAtlas):
//! the same CPU-backing / dirty-rect lifecycle, but the packing is a row
//! cursor and a free list rather than a max-rects packer, and rows are
//! content-addressed by [`LutKey`] instead of blitted from an external bitmap.
//! Like the other atlases, the GPU [`TextureId`] is created once by the caller;
//! this type never touches the device.

use std::collections::HashMap;

use viso_gpu::{ColorDomain, TextureFormat, TextureId, f32_to_f16, srgb};
use viso_math::{
    ExtendMode, InterpolationSpace, LinearStraight, linear_srgb_to_oklab, linear_to_srgb,
    oklab_to_linear_srgb, srgb_to_linear,
};

use crate::primitive::GradientStop;

/// Texels per baked ramp row. 256 gives 8-bit-per-channel ramps a distinct
/// texel per output level with bilinear sampling smoothing between — enough
/// that banding is invisible at any on-screen gradient length while keeping the
/// row a single cache-friendly line.
pub const LUT_WIDTH: u32 = 256;

/// A baked-ramp cache key: two gradients that bake to identical rows share one.
///
/// The stops are hashed by their exact `f32` bit patterns (offset and each
/// straight-linear channel), so the key is a pure function of what the bake
/// reads — bit-exact, never approximate, matching the brush-store diff
/// discipline. `interp` and `extend` change the baked texels (`extend` folds
/// `t` into `[0, 1]` before the ramp lookup, so it is baked in, not applied at
/// sample time), so both are part of the identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LutKey {
    /// Each stop as `(offset_bits, [r_bits, g_bits, b_bits, a_bits])` — the raw
    /// `f32` bit patterns, for bit-exact identity.
    stops: Vec<(u32, [u32; 4])>,
    /// The color space the per-texel lerp runs in.
    interp: InterpolationSpace,
    /// How `t` outside `[0, 1]` is folded before the ramp lookup.
    extend: ExtendMode,
}

impl LutKey {
    /// Build a key from a gradient's stops, interpolation space, and extend
    /// mode. The stops are captured by exact bit pattern.
    pub fn new(stops: &[GradientStop], interp: InterpolationSpace, extend: ExtendMode) -> Self {
        let mut key = Self {
            stops: Vec::with_capacity(stops.len()),
            interp,
            extend,
        };
        key.refill(stops, interp, extend);
        key
    }

    /// Make this the key of `stops`, `interp` and `extend`, in its own storage.
    fn refill(&mut self, stops: &[GradientStop], interp: InterpolationSpace, extend: ExtendMode) {
        self.stops.clear();
        self.stops.extend(stops.iter().map(|s| {
            (
                s.offset.to_bits(),
                [
                    s.color.r.to_bits(),
                    s.color.g.to_bits(),
                    s.color.b.to_bits(),
                    s.color.a.to_bits(),
                ],
            )
        }));
        self.interp = interp;
        self.extend = extend;
    }
}

/// The result of [`GradientLutAtlas::alloc`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LutAlloc {
    /// The ramp occupies this row; sample the atlas at texture-`v` `v`. `epoch`
    /// is the generation the row was baked in — callers holding a cached `v`
    /// across frames must re-alloc if the atlas epoch has moved past it.
    Row {
        /// The row's normalized texture-`v` (center of the row).
        v: f32,
        /// The generation this row belongs to.
        epoch: u32,
    },
    /// The atlas has no free row. Nothing was baked over: the caller
    /// [`release`](GradientLutAtlas::release)s the rows no draw samples and
    /// retries.
    Overflow,
}

/// A 1D gradient LUT atlas: a row cursor, a keyed row cache, a CPU pixel
/// backing, and the accumulated dirty rect the renderer uploads.
///
/// The GPU [`TextureId`] is created once by the caller and handed in; this type
/// never touches the device.
#[derive(Debug)]
pub struct GradientLutAtlas {
    /// Number of rows (the texture height). Each row is one baked ramp.
    rows: u32,
    /// Row-major texels, `LUT_WIDTH × rows × format.bytes_per_texel()` bytes;
    /// the CPU source of truth, laid out exactly as the upload wants it.
    pixels: Vec<u8>,
    /// The texel format of both `pixels` and the GPU texture — 8-bit unorm, or
    /// half-float when the target's domain needs values above 1.0 to survive the
    /// bake (see [`format_for`](Self::format_for)).
    format: TextureFormat,
    /// The GPU texture (`format`, `LUT_WIDTH × rows`) these pixels back.
    texture: TextureId,
    /// Cache of baked keys → row index, so a repeated gradient never rebakes.
    cache: HashMap<LutKey, u32>,
    /// Next row never used (rows are assigned top to bottom until full).
    next_row: u32,
    /// Rows [`release`](Self::release) freed, taken before `next_row`.
    free: Vec<u32>,
    /// Dirty row span since the last [`take_dirty`](Self::take_dirty), as
    /// `(first_row, row_count)`, or `None` when nothing changed.
    dirty: Option<(u32, u32)>,
    /// Generational epoch; bumped whenever a release frees a row, so a key
    /// holding a row's `v` tells the ramp baked there apart from the next.
    epoch: u32,
    /// The key a lookup builds in place, so a hit allocates nothing.
    probe: LutKey,
}

impl GradientLutAtlas {
    /// The format a gradient-LUT texture must be created with for `domain`.
    ///
    /// An SDR or wide-gamut ramp is 8-bit sRGB: its authored stops live inside
    /// `[0, 1]`, 256 texels of that range is exactly what [`LUT_WIDTH`] is
    /// sized for, and the encoding spends the 8 bits evenly over what the eye
    /// tells apart, so a dark ramp does not band. An HDR ramp is half-float, because the bake quantizes through
    /// this texel and an unorm one would clamp a stop above 1.0 *before* the
    /// blur/composite chain ever saw it — the one place a gradient could silently
    /// lose the extended range its target can display.
    pub const fn format_for(domain: ColorDomain) -> TextureFormat {
        if domain.requires_extended_range() {
            TextureFormat::Rgba16Float
        } else {
            TextureFormat::Rgba8UnormSrgb
        }
    }

    /// A fresh atlas of `rows` ramp rows in `format`, backing the given texture.
    ///
    /// The texture must be created as `format` at `LUT_WIDTH × rows`; use
    /// [`format_for`](Self::format_for) to pick it from the target's domain. The
    /// backing starts fully zero (transparent).
    pub fn new(rows: u32, texture: TextureId, format: TextureFormat) -> Self {
        Self {
            rows,
            pixels: vec![0u8; (LUT_WIDTH as usize) * (rows as usize) * format.bytes_per_texel()],
            format,
            texture,
            cache: HashMap::new(),
            next_row: 0,
            free: Vec::new(),
            dirty: None,
            epoch: 0,
            probe: LutKey::new(&[], InterpolationSpace::LinearRgb, ExtendMode::Clamp),
        }
    }

    /// Row count (the texture height in texels).
    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// The GPU texture handle these pixels back.
    pub fn texture(&self) -> TextureId {
        self.texture
    }

    /// The texel format of the backing and its texture.
    pub fn format(&self) -> TextureFormat {
        self.format
    }

    /// Bytes per texel of the backing.
    fn bpt(&self) -> usize {
        self.format.bytes_per_texel()
    }

    /// The current generation. Bumps whenever a release frees a row; callers
    /// key their cached `lut_v` on it.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// The full CPU pixel backing (row-major [`format`](Self::format) texels,
    /// `LUT_WIDTH × rows` of them).
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Resolve `key` to a baked row, baking it on a cache miss.
    ///
    /// A cache hit returns the existing row's texture-`v` with **no** rebake —
    /// this is the "static gradient built once, never recreated per frame"
    /// guarantee. A miss bakes the ramp into the next free row (dirty rect
    /// grown) and caches it. When no free row remains it returns
    /// [`LutAlloc::Overflow`], baking over nothing; the caller
    /// [`release`](Self::release)s the rows it no longer samples and retries.
    pub fn alloc(&mut self, key: LutKey) -> LutAlloc {
        self.probe = key;
        self.alloc_probe()
    }

    /// [`alloc`](Self::alloc) of the ramp of `stops`, `interp` and `extend`,
    /// keyed in place: a hit allocates nothing.
    pub(crate) fn alloc_ramp(
        &mut self,
        stops: &[GradientStop],
        interp: InterpolationSpace,
        extend: ExtendMode,
    ) -> LutAlloc {
        self.probe.refill(stops, interp, extend);
        self.alloc_probe()
    }

    fn alloc_probe(&mut self) -> LutAlloc {
        if let Some(&row) = self.cache.get(&self.probe) {
            return LutAlloc::Row {
                v: self.row_v(row),
                epoch: self.epoch,
            };
        }
        let row = match self.free.pop() {
            Some(row) => row,
            None if self.next_row < self.rows => {
                self.next_row += 1;
                self.next_row - 1
            }
            None => return LutAlloc::Overflow,
        };
        let key = self.probe.clone();
        self.bake(row, &key);
        self.cache.insert(key, row);
        self.grow_dirty(row);
        LutAlloc::Row {
            v: self.row_v(row),
            epoch: self.epoch,
        }
    }

    /// Take the accumulated dirty row span (in texels) and its RGBA bytes,
    /// resetting the dirty state. Returns `None` when nothing changed.
    ///
    /// The result is `(x, y, w, h, bytes)` with `x = 0`, `w = LUT_WIDTH`, the
    /// bytes being the tightly-packed rows of the dirty span, suitable for
    /// [`viso_gpu::GpuBackend::write_texture`].
    pub fn take_dirty(&mut self) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
        let (first, count) = self.dirty.take()?;
        let row_bytes = LUT_WIDTH as usize * self.bpt();
        let start = first as usize * row_bytes;
        let end = start + count as usize * row_bytes;
        Some((0, first, LUT_WIDTH, count, self.pixels[start..end].to_vec()))
    }

    /// The normalized texture-`v` of a row's center.
    fn row_v(&self, row: u32) -> f32 {
        (row as f32 + 0.5) / self.rows as f32
    }

    /// Frees every baked row whose texture-`v` `live` does not name, for the
    /// ramps to come; returns how many it freed. `live` names each row a draw
    /// still samples: a row it leaves out may be baked over by the next
    /// [`alloc`](Self::alloc).
    pub fn release(&mut self, live: impl IntoIterator<Item = f32>) -> u32 {
        let mut held = vec![false; self.rows as usize];
        for v in live {
            let row = v * self.rows as f32 - 0.5;
            if row.is_finite()
                && row >= -0.25
                && let Some(held) = held.get_mut(row.round() as usize)
            {
                *held = true;
            }
        }
        let before = self.cache.len();
        let free = &mut self.free;
        self.cache.retain(|_, &mut row| {
            let keep = held[row as usize];
            if !keep {
                free.push(row);
            }
            keep
        });
        let freed = (before - self.cache.len()) as u32;
        if freed > 0 {
            // Lowest first, so the rows fill from the top again.
            self.free.sort_unstable_by(|a, b| b.cmp(a));
            self.epoch = self.epoch.wrapping_add(1);
        }
        freed
    }

    /// Bake `key`'s ramp into `row`: for each of [`LUT_WIDTH`] texels, fold the
    /// parameter through `extend`, evaluate the stops in the chosen
    /// interpolation space, and store the result **premultiplied** linear
    /// (the sample path, like the color atlas, is premultiplied and branchless)
    /// in whichever [`format`](Self::format) the atlas was built with.
    fn bake(&mut self, row: u32, key: &LutKey) {
        let bpt = self.bpt();
        let base = row as usize * LUT_WIDTH as usize * bpt;
        for texel in 0..LUT_WIDTH {
            // Texel centers span (0, 1): the row is a lookup over `t`, so the
            // first and last texels sit half a step in, matching bilinear
            // sampling at the row's edges.
            let t = (texel as f32 + 0.5) / LUT_WIDTH as f32;
            let folded = fold_extend(t, key.extend);
            let color = eval_stops(&key.stops, folded, key.interp);
            let premul = color.premultiply();
            let off = base + texel as usize * bpt;
            let channels = [premul.r, premul.g, premul.b, premul.a];
            if self.format.is_extended_range() {
                for (i, c) in channels.iter().enumerate() {
                    let bytes = f32_to_f16(*c).to_le_bytes();
                    self.pixels[off + i * 2] = bytes[0];
                    self.pixels[off + i * 2 + 1] = bytes[1];
                }
            } else if self.format.is_srgb() {
                for (i, c) in channels[..3].iter().enumerate() {
                    self.pixels[off + i] = srgb::encode(*c);
                }
                self.pixels[off + 3] = to_u8(premul.a);
            } else {
                for (i, c) in channels.iter().enumerate() {
                    self.pixels[off + i] = to_u8(*c);
                }
            }
        }
    }

    /// Union `row` into the accumulated dirty span.
    fn grow_dirty(&mut self, row: u32) {
        self.dirty = Some(match self.dirty {
            None => (row, 1),
            Some((first, count)) => {
                let lo = first.min(row);
                let hi = (first + count).max(row + 1);
                (lo, hi - lo)
            }
        });
    }
}

impl LutKey {
    /// The ramp's color at `t`, folded by its extend mode as a baked row
    /// holds it, unquantized.
    pub fn sample(&self, t: f32) -> LinearStraight {
        eval_stops(&self.stops, fold_extend(t, self.extend), self.interp)
    }
}

/// Fold a gradient parameter `t` into `[0, 1]` per the extend mode. This is
/// baked into the LUT (not applied at sample time), so a repeated/mirrored
/// gradient still samples a clamped texture.
fn fold_extend(t: f32, extend: ExtendMode) -> f32 {
    match extend {
        ExtendMode::Clamp => t.clamp(0.0, 1.0),
        ExtendMode::Repeat => t - t.floor(),
        ExtendMode::Mirror => {
            // Triangle wave: 0→1→0 over each 2-unit period.
            let u = (t * 0.5).rem_euclid(1.0) * 2.0;
            if u > 1.0 { 2.0 - u } else { u }
        }
    }
}

/// Evaluate the stop list at parameter `t ∈ [0, 1]` in `interp` space, returning
/// straight linear RGBA. Stops are assumed ordered by ascending `offset`; `t`
/// before the first / after the last clamps to that stop's color.
fn eval_stops(stops: &[(u32, [u32; 4])], t: f32, interp: InterpolationSpace) -> LinearStraight {
    if stops.is_empty() {
        return LinearStraight::TRANSPARENT;
    }
    let color_of = |i: usize| {
        let [r, g, b, a] = stops[i].1;
        LinearStraight::new(
            f32::from_bits(r),
            f32::from_bits(g),
            f32::from_bits(b),
            f32::from_bits(a),
        )
    };
    let offset_of = |i: usize| f32::from_bits(stops[i].0);

    if t <= offset_of(0) {
        return color_of(0);
    }
    let last = stops.len() - 1;
    if t >= offset_of(last) {
        return color_of(last);
    }
    // Find the span [i, i+1] containing t.
    let mut i = 0;
    while i < last && offset_of(i + 1) < t {
        i += 1;
    }
    let a = offset_of(i);
    let b = offset_of(i + 1);
    let span = b - a;
    let local = if span > 0.0 { (t - a) / span } else { 0.0 };
    lerp_color(color_of(i), color_of(i + 1), local, interp)
}

/// Interpolate two straight-linear colors by `f ∈ [0, 1]` in `interp` space,
/// returning straight linear. Alpha is always linear.
fn lerp_color(
    a: LinearStraight,
    b: LinearStraight,
    f: f32,
    interp: InterpolationSpace,
) -> LinearStraight {
    let g = 1.0 - f;
    let alpha = a.a * g + b.a * f;
    match interp {
        InterpolationSpace::LinearRgb => LinearStraight::new(
            a.r * g + b.r * f,
            a.g * g + b.g * f,
            a.b * g + b.b * f,
            alpha,
        ),
        InterpolationSpace::Srgb => {
            // Lerp in gamma-encoded sRGB, then decode each channel back to
            // linear for storage (the LUT is always linear).
            let mix = |ca: f32, cb: f32| {
                let s = linear_to_srgb(ca) * g + linear_to_srgb(cb) * f;
                srgb_to_linear(s)
            };
            LinearStraight::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), alpha)
        }
        InterpolationSpace::OkLab => {
            let (x, y) = (
                linear_srgb_to_oklab([a.r, a.g, a.b]),
                linear_srgb_to_oklab([b.r, b.g, b.b]),
            );
            let mix = |i: usize| x[i] * g + y[i] * f;
            let [r, gr, bl] = oklab_to_linear_srgb([mix(0), mix(1), mix(2)]);
            // A straight line in OkLab can leave the gamut its ends lie in
            // (blue to white overshoots red by 8%): keep each channel within
            // `[0, 1]`, or the ends' own range for an extended-range stop.
            let keep = |c: f32, ca: f32, cb: f32| c.clamp(ca.min(cb).min(0.0), ca.max(cb).max(1.0));
            LinearStraight::new(
                keep(r, a.r, b.r),
                keep(gr, a.g, b.g),
                keep(bl, a.b, b.b),
                alpha,
            )
        }
    }
}

/// One linear channel `[0, 1]` to an 8-bit texel, clamping anything outside.
///
/// The clamp is the whole reason an HDR atlas bakes half-float instead: this is
/// the only path by which a gradient stop above 1.0 would lose its headroom.
fn to_u8(c: f32) -> u8 {
    (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes per texel of the 8-bit backing these tests bake into.
    const BPT: u32 = 4;
    use crate::primitive::Rgba;

    fn stop(offset: f32, r: f32, g: f32, b: f32, a: f32) -> GradientStop {
        GradientStop {
            offset,
            color: Rgba::new(r, g, b, a),
        }
    }

    fn key(stops: Vec<GradientStop>) -> LutKey {
        LutKey::new(&stops, InterpolationSpace::LinearRgb, ExtendMode::Clamp)
    }

    #[test]
    fn same_key_hits_the_same_row_without_rebaking() {
        let mut atlas = GradientLutAtlas::new(4, TextureId::new(0), TextureFormat::Rgba8Unorm);
        let stops = vec![stop(0.0, 1.0, 0.0, 0.0, 1.0), stop(1.0, 0.0, 0.0, 1.0, 1.0)];
        let a = atlas.alloc(key(stops.clone()));
        // Baking the first row dirties it; a repeat must not dirty again.
        assert!(atlas.take_dirty().is_some());
        let b = atlas.alloc(key(stops));
        assert_eq!(a, b);
        assert!(atlas.take_dirty().is_none(), "cache hit must not rebake");
    }

    #[test]
    fn distinct_keys_get_distinct_rows() {
        let mut atlas = GradientLutAtlas::new(4, TextureId::new(0), TextureFormat::Rgba8Unorm);
        let a = atlas.alloc(key(vec![
            stop(0.0, 1.0, 0.0, 0.0, 1.0),
            stop(1.0, 0.0, 1.0, 0.0, 1.0),
        ]));
        let b = atlas.alloc(key(vec![
            stop(0.0, 0.0, 0.0, 1.0, 1.0),
            stop(1.0, 1.0, 1.0, 0.0, 1.0),
        ]));
        let (LutAlloc::Row { v: va, .. }, LutAlloc::Row { v: vb, .. }) = (a, b) else {
            panic!("both should place");
        };
        assert_ne!(va, vb);
    }

    #[test]
    fn extend_and_interp_are_part_of_the_key() {
        let mut atlas = GradientLutAtlas::new(4, TextureId::new(0), TextureFormat::Rgba8Unorm);
        let stops = vec![stop(0.0, 1.0, 0.0, 0.0, 1.0), stop(1.0, 0.0, 0.0, 1.0, 1.0)];
        let clamp = atlas.alloc(LutKey::new(
            &stops,
            InterpolationSpace::LinearRgb,
            ExtendMode::Clamp,
        ));
        let repeat = atlas.alloc(LutKey::new(
            &stops,
            InterpolationSpace::LinearRgb,
            ExtendMode::Repeat,
        ));
        let srgb = atlas.alloc(LutKey::new(
            &stops,
            InterpolationSpace::Srgb,
            ExtendMode::Clamp,
        ));
        let (LutAlloc::Row { v: vc, .. }, LutAlloc::Row { v: vr, .. }, LutAlloc::Row { v: vs, .. }) =
            (clamp, repeat, srgb)
        else {
            panic!("all should place");
        };
        assert_ne!(vc, vr);
        assert_ne!(vc, vs);
        assert_ne!(vr, vs);
    }

    #[test]
    fn a_full_atlas_bakes_over_only_the_rows_released() {
        let mut atlas = GradientLutAtlas::new(2, TextureId::new(0), TextureFormat::Rgba8Unorm);
        let ramp = |g: f32| {
            key(vec![
                stop(0.0, 1.0, g, 0.0, 1.0),
                stop(1.0, 0.0, 0.0, 1.0, 1.0),
            ])
        };
        let LutAlloc::Row { v: kept, epoch: 0 } = atlas.alloc(ramp(0.0)) else {
            panic!("a free row");
        };
        let LutAlloc::Row { v: gone, .. } = atlas.alloc(ramp(0.5)) else {
            panic!("a free row");
        };
        atlas.take_dirty();
        // Full: nothing is baked over, the rows stay as they were.
        assert_eq!(atlas.alloc(ramp(1.0)), LutAlloc::Overflow);
        assert!(atlas.take_dirty().is_none(), "a full atlas bakes nothing");
        // Only the row no draw samples is freed, and the next ramp takes it.
        assert_eq!(atlas.release([kept]), 1);
        assert_eq!(atlas.epoch(), 1);
        assert_eq!(atlas.alloc(ramp(1.0)), LutAlloc::Row { v: gone, epoch: 1 });
        assert_eq!(
            atlas.alloc(ramp(0.0)),
            LutAlloc::Row { v: kept, epoch: 1 },
            "the held ramp keeps its row"
        );
        assert_eq!(atlas.release([kept, gone]), 0);
    }

    #[test]
    fn take_dirty_returns_full_width_rows() {
        let mut atlas = GradientLutAtlas::new(4, TextureId::new(0), TextureFormat::Rgba8Unorm);
        atlas.alloc(key(vec![
            stop(0.0, 1.0, 0.0, 0.0, 1.0),
            stop(1.0, 0.0, 0.0, 1.0, 1.0),
        ]));
        let (x, y, w, h, bytes) = atlas.take_dirty().expect("dirty after bake");
        assert_eq!((x, y, w, h), (0, 0, LUT_WIDTH, 1));
        assert_eq!(bytes.len(), (LUT_WIDTH * BPT) as usize);
    }

    #[test]
    fn linear_bake_midpoint_is_halfway_premultiplied() {
        // Red→blue, opaque, linear space: the middle texel is ~(0.5, 0, 0.5)
        // premultiplied (a == 1), stored as 8-bit.
        let mut atlas = GradientLutAtlas::new(1, TextureId::new(0), TextureFormat::Rgba8Unorm);
        atlas.alloc(key(vec![
            stop(0.0, 1.0, 0.0, 0.0, 1.0),
            stop(1.0, 0.0, 0.0, 1.0, 1.0),
        ]));
        let mid = (LUT_WIDTH / 2) as usize * BPT as usize;
        let px = &atlas.pixels()[mid..mid + 4];
        // Around 0.5 * 255 ≈ 128 (± bilinear texel-center offset).
        assert!((px[0] as i32 - 128).abs() <= 3, "r={}", px[0]);
        assert_eq!(px[1], 0);
        assert!((px[2] as i32 - 128).abs() <= 3, "b={}", px[2]);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn an_srgb_bake_stores_the_midpoint_encoded() {
        let format = GradientLutAtlas::format_for(ColorDomain::Sdr);
        assert_eq!(format, TextureFormat::Rgba8UnormSrgb);
        let mut atlas = GradientLutAtlas::new(1, TextureId::new(0), format);
        atlas.alloc(key(vec![
            stop(0.0, 1.0, 0.0, 0.0, 1.0),
            stop(1.0, 0.0, 0.0, 1.0, 1.0),
        ]));
        let mid = (LUT_WIDTH / 2) as usize * BPT as usize;
        let px = &atlas.pixels()[mid..mid + 4];
        // Half the light of each is sRGB 188.
        assert!((px[0] as i32 - 188).abs() <= 2, "r={}", px[0]);
        assert!((px[2] as i32 - 188).abs() <= 2, "b={}", px[2]);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn an_oklab_ramp_is_even_in_lightness() {
        // Blue to yellow: a linear-light lerp dips into grey at the middle;
        // OkLab keeps the lightness halfway between the ends.
        let stops = vec![stop(0.0, 0.0, 0.0, 1.0, 1.0), stop(1.0, 1.0, 1.0, 0.0, 1.0)];
        let ramp = LutKey::new(&stops, InterpolationSpace::OkLab, ExtendMode::Clamp);
        let lightness = |c: LinearStraight| linear_srgb_to_oklab([c.r, c.g, c.b])[0];
        let (blue, yellow) = (lightness(ramp.sample(0.0)), lightness(ramp.sample(1.0)));
        for i in 1..8 {
            let t = i as f32 / 8.0;
            let want = blue + (yellow - blue) * t;
            let got = lightness(ramp.sample(t));
            // Near blue the line dips just below the gamut, and the clip
            // back into it lifts the lightness a little.
            assert!((got - want).abs() < 5e-3, "at {t}: {got} for {want}");
        }
        let mid = ramp.sample(0.5);
        let grey = |c: LinearStraight| c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b);
        let linear = LutKey::new(&stops, InterpolationSpace::LinearRgb, ExtendMode::Clamp);
        assert!(
            grey(mid) > grey(linear.sample(0.5)) + 0.1,
            "{mid:?} keeps its hue"
        );
        // Blue to white overshoots the gamut along the line; the ramp stays
        // inside it.
        let white = vec![stop(0.0, 0.0, 0.0, 1.0, 1.0), stop(1.0, 1.0, 1.0, 1.0, 1.0)];
        let ramp = LutKey::new(&white, InterpolationSpace::OkLab, ExtendMode::Clamp);
        for i in 0..=16 {
            let c = ramp.sample(i as f32 / 16.0);
            assert!(
                [c.r, c.g, c.b].iter().all(|v| (0.0..=1.0).contains(v)),
                "{c:?}"
            );
        }
        // It bakes like any other space.
        let mut atlas = GradientLutAtlas::new(1, TextureId::new(0), TextureFormat::Rgba8Unorm);
        assert!(matches!(atlas.alloc(ramp), LutAlloc::Row { .. }));
    }

    #[test]
    fn premultiplied_storage_scales_rgb_by_alpha() {
        // A single fully-opaque-white to translucent-white ramp: at the
        // translucent end, premultiplied rgb tracks alpha.
        let mut atlas = GradientLutAtlas::new(1, TextureId::new(0), TextureFormat::Rgba8Unorm);
        atlas.alloc(key(vec![
            stop(0.0, 1.0, 1.0, 1.0, 1.0),
            stop(1.0, 1.0, 1.0, 1.0, 0.0),
        ]));
        let last = (LUT_WIDTH as usize - 1) * BPT as usize;
        let px = &atlas.pixels()[last..last + 4];
        // Near-zero alpha → near-zero premultiplied rgb.
        assert!(px[3] <= 2, "a={}", px[3]);
        assert!(px[0] <= 2, "r={}", px[0]);
    }
}
