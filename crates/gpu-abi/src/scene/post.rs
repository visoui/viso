//! The scene's post passes as the CPU raster runs them: the bloom's
//! downsamples and upsamples, then FXAA and the bloom over the picture.
//! Each covers its target with one triangle and computes these
//! expressions per fragment, as every backend's program does, in the same
//! order.

use super::{PostUniforms, SceneTextures, tonemap};

/// The target coordinate of clip-space `ndc`, `y` down.
#[inline]
fn uv_of(ndc: [f32; 2]) -> [f32; 2] {
    [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5]
}

/// Texture `slot` at `uv`, clamped into the `[0, bound]` that holds a
/// picture.
#[inline]
fn tap(tex: &dyn SceneTextures, slot: usize, uv: [f32; 2], bound: [f32; 2]) -> [f32; 4] {
    let at = [uv[0].clamp(0.0, bound[0]), uv[1].clamp(0.0, bound[1])];
    tex.sample(slot, at, [0.0; 2], [0.0; 2])
}

#[inline]
fn mad(acc: [f32; 4], c: [f32; 4], w: f32) -> [f32; 4] {
    core::array::from_fn(|i| acc[i] + c[i] * w)
}

/// The most light, by luminance, the bloom takes from one texel: a picture
/// past white blooms the brighter the light, up to this, so one blazing
/// texel never floods the frame.
pub const BLOOM_PEAK: f32 = 4.0;

/// A bloom downsample at clip-space `ndc`: thirteen bilinear taps of the
/// level above (texture slot 7), weighted so each block of four texels
/// counts once; the first, from the picture, keeps only what is brighter
/// (by luminance) than the threshold, with a soft knee below it, and at most
/// [`BLOOM_PEAK`] of it.
pub fn shade_bloom_down(post: &PostUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let b = [post.texel[2], post.texel[3]];
    let s = |x: f32, y: f32| {
        let at = [uv[0] + x * post.texel[0], uv[1] + y * post.texel[1]];
        tap(tex, 7, at, b)
    };
    let mut c = mad([0.0; 4], s(0.0, 0.0), 0.125);
    for (x, y) in [(-2.0, -2.0), (2.0, -2.0), (-2.0, 2.0), (2.0, 2.0)] {
        c = mad(c, s(x, y), 0.03125);
    }
    for (x, y) in [(0.0, -2.0), (-2.0, 0.0), (2.0, 0.0), (0.0, 2.0)] {
        c = mad(c, s(x, y), 0.0625);
    }
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        c = mad(c, s(x, y), 0.125);
    }
    let mut keep = 1.0;
    if post.params[3] > 0.5 {
        let bright = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
        let (threshold, knee) = (post.params[0], post.params[1]);
        let soft = (bright - threshold + knee).clamp(0.0, 2.0 * knee);
        let soft = soft * soft / (4.0 * knee + 0.00001);
        keep = soft.max(bright - threshold).min(BLOOM_PEAK) / bright.max(0.00001);
    }
    [c[0] * keep, c[1] * keep, c[2] * keep, 1.0]
}

/// A bloom upsample at clip-space `ndc`: a tent of nine bilinear taps of
/// the level below (texture slot 7), averaged with this level's
/// downsample (slot 5).
pub fn shade_bloom_up(post: &PostUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let b = [post.texel[2], post.texel[3]];
    let s = |x: f32, y: f32| {
        let at = [uv[0] + x * post.texel[0], uv[1] + y * post.texel[1]];
        tap(tex, 7, at, b)
    };
    let mut c = mad([0.0; 4], s(0.0, 0.0), 0.25);
    for (x, y) in [(0.0, -1.0), (-1.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
        c = mad(c, s(x, y), 0.125);
    }
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        c = mad(c, s(x, y), 0.0625);
    }
    let d = tap(tex, 5, uv, [post.bound[0], post.bound[1]]);
    [
        (d[0] + c[0]) * 0.5,
        (d[1] + c[1]) * 0.5,
        (d[2] + c[2]) * 0.5,
        1.0,
    ]
}

/// The perceived brightness FXAA compares: of the color's square root,
/// about its sRGB encoding, tone mapped first from a picture past white.
#[inline]
fn luma(c: [f32; 4], hdr: f32) -> f32 {
    let v = if hdr > 0.5 {
        tonemap([c[0], c[1], c[2]])
    } else {
        [c[0], c[1], c[2]]
    };
    v[0].max(0.0).sqrt() * 0.299 + v[1].max(0.0).sqrt() * 0.587 + v[2].max(0.0).sqrt() * 0.114
}

/// The scene's last pass at clip-space `ndc`: its picture (texture slot 7),
/// anti-aliased by FXAA when asked, the bloom (slot 5) added at its
/// strength; premultiplied, its alpha at least the light it adds.
pub fn shade_post(post: &PostUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let t = [post.texel[0], post.texel[1]];
    let b = [post.texel[2], post.texel[3]];
    let s = |x: f32, y: f32| tap(tex, 7, [uv[0] + x * t[0], uv[1] + y * t[1]], b);
    let m = s(0.0, 0.0);
    let mut c = m;
    if post.params[3] > 0.5 {
        let hdr = post.bound[2];
        let lm = luma(m, hdr);
        let lnw = luma(s(-1.0, -1.0), hdr);
        let lne = luma(s(1.0, -1.0), hdr);
        let lsw = luma(s(-1.0, 1.0), hdr);
        let lse = luma(s(1.0, 1.0), hdr);
        let lo = lm.min(lnw.min(lne).min(lsw.min(lse)));
        let hi = lm.max(lnw.max(lne).max(lsw.max(lse)));
        if hi - lo >= (hi * 0.125).max(0.0312) {
            let dx = -((lnw + lne) - (lsw + lse));
            let dy = (lnw + lsw) - (lne + lse);
            let reduce = ((lnw + lne + lsw + lse) * 0.03125).max(0.0078125);
            let rcp = 1.0 / (dx.abs().min(dy.abs()) + reduce);
            let dir = [
                (dx * rcp).clamp(-8.0, 8.0) * t[0],
                (dy * rcp).clamp(-8.0, 8.0) * t[1],
            ];
            let along = |k: f32| tap(tex, 7, [uv[0] + dir[0] * k, uv[1] + dir[1] * k], b);
            let a = along(-0.16666667);
            let a = mad(mad([0.0; 4], a, 0.5), along(0.16666667), 0.5);
            let o = mad(mad([0.0; 4], along(-0.5), 0.25), along(0.5), 0.25);
            let wide = mad(o, a, 0.5);
            let lw = luma(wide, hdr);
            c = if lw < lo || lw > hi { a } else { wide };
        }
    }
    let mut rgb = [c[0], c[1], c[2]];
    if post.params[2] > 0.0 {
        let bloom = tap(tex, 5, uv, [post.bound[0], post.bound[1]]);
        for i in 0..3 {
            rgb[i] += bloom[i] * post.params[2];
        }
    }
    if post.bound[2] > 0.5 {
        rgb = tonemap(rgb);
    }
    let rgb = rgb.map(|v| v.clamp(0.0, 1.0));
    let a = c[3].max(rgb[0].max(rgb[1]).max(rgb[2])).min(1.0);
    [rgb[0], rgb[1], rgb[2], a]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A texture of one color.
    struct Flat([f32; 4]);

    impl SceneTextures for Flat {
        fn sample(&self, _: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            self.0
        }
    }

    /// A white half-plane, `x` past its middle.
    struct Edge;

    impl SceneTextures for Edge {
        fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let v = if uv[0] + uv[1] * 0.3 > 0.65 { 1.0 } else { 0.0 };
            [v, v, v, 1.0]
        }
    }

    fn post(params: [f32; 4]) -> PostUniforms {
        PostUniforms {
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            params,
            bound: [1.0, 1.0, 0.0, 0.0],
        }
    }

    #[test]
    fn a_downsample_of_one_color_is_that_color_and_the_threshold_cuts_the_dim() {
        let c = [0.4, 0.5, 0.6, 1.0];
        let down = shade_bloom_down(&post([0.0; 4]), [0.0; 2], &Flat(c));
        for i in 0..3 {
            assert!((down[i] - c[i]).abs() < 1e-6, "{down:?}");
        }
        let dim = shade_bloom_down(&post([0.8, 0.1, 1.0, 1.0]), [0.0; 2], &Flat(c));
        assert_eq!(&dim[..3], &[0.0; 3]);
        let bright = shade_bloom_down(&post([0.8, 0.1, 1.0, 1.0]), [0.0; 2], &Flat([1.0; 4]));
        assert!((bright[0] - 0.2).abs() < 1e-4, "{bright:?}");
    }

    #[test]
    fn an_upsample_averages_the_levels() {
        let up = shade_bloom_up(&post([0.0; 4]), [0.0; 2], &Flat([0.5, 0.5, 0.5, 1.0]));
        assert!((up[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn fxaa_softens_an_edge_and_leaves_a_flat_field() {
        let p = post([0.0, 0.0, 0.0, 1.0]);
        let flat = shade_post(&p, [0.0; 2], &Flat([0.3, 0.3, 0.3, 1.0]));
        assert_eq!(flat, [0.3, 0.3, 0.3, 1.0]);
        // On the edge, between black and white.
        let mut softened = 0;
        for k in 0..16 {
            let x = -0.2 + k as f32 * 0.025;
            let c = shade_post(&p, [x, 0.0], &Edge);
            if c[0] > 0.05 && c[0] < 0.95 {
                softened += 1;
            }
        }
        assert!(softened > 0, "some pixel on the edge is in between");
    }

    #[test]
    fn the_bloom_adds_light_its_alpha_covering_it() {
        let p = post([0.0, 0.0, 0.5, 0.0]);
        let c = shade_post(&p, [0.0; 2], &Flat([0.4, 0.4, 0.4, 0.0]));
        assert!((c[0] - 0.6).abs() < 1e-6, "{c:?}");
        assert!((c[3] - 0.6).abs() < 1e-6, "{c:?}");
    }
}
