//! Lines as every backend's line program draws them: segments of a width
//! in pixels with round ends (a point is a segment of no length), between
//! two points of the world or of the target, and filled quads of the
//! target; each an instance of a quad template stretched over it in the
//! target's pixels, its edges smoothed over a pixel. Every backend
//! computes these expressions, in the same order.

use super::shade::untonemap;
use super::{FrameUniforms, MeshFragment, SceneInstance, length, sub};

/// A segment between two points of the world.
pub const LINE_WORLD: f32 = 0.0;
/// A segment between two points of the target.
pub const LINE_SCREEN: f32 = 1.0;
/// A filled quad of the target.
pub const LINE_QUAD: f32 = 2.0;

/// How far toward the eye a segment of the world is drawn, a share of its
/// distance: over a surface it lies on, it shows.
const LINE_LIFT: f32 = 0.001;

/// The nearest a segment's end is drawn to the eye, in clip space's `w`:
/// one behind it is cut there.
const LINE_NEAR: f32 = 1e-4;

/// A segment from `from` to `to` in the world, `width` pixels wide, in
/// `color` (premultiplied).
pub fn line_segment(from: [f32; 3], to: [f32; 3], width: f32, color: [f32; 4]) -> SceneInstance {
    SceneInstance {
        rows: [
            [from[0], from[1], from[2], width],
            [to[0], to[1], to[2], 0.0],
            [0.0, 0.0, 0.0, LINE_WORLD],
        ],
        color,
        motion: [0.0; 4],
    }
}

/// A segment of the target from `from` to `to`, pixels from the pixel
/// `origin` of it, `width` pixels wide, in `color` (premultiplied).
pub fn screen_segment(
    origin: [f32; 2],
    from: [f32; 2],
    to: [f32; 2],
    width: f32,
    color: [f32; 4],
) -> SceneInstance {
    SceneInstance {
        rows: [
            [from[0], from[1], 0.0, width],
            [to[0], to[1], 0.0, 0.0],
            [origin[0], origin[1], 0.0, LINE_SCREEN],
        ],
        color,
        motion: [0.0; 4],
    }
}

/// A quad of the target filled in `color` (premultiplied), its corners
/// pixels from the pixel `origin` of it, in order about it; convex.
pub fn screen_quad(origin: [f32; 2], corners: [[f32; 2]; 4], color: [f32; 4]) -> SceneInstance {
    let [a, b, c, d] = corners;
    SceneInstance {
        rows: [
            [a[0], a[1], b[0], b[1]],
            [c[0], c[1], d[0], d[1]],
            [origin[0], origin[1], 0.0, LINE_QUAD],
        ],
        color,
        motion: [0.0; 4],
    }
}

/// A template vertex of a line placed: where it lands in clip space, its
/// point across the segment in pixels from its middle (along it, then
/// across), and the segment's half length and half width in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineVertex {
    pub clip: [f32; 4],
    pub local: [f32; 2],
    pub shape: [f32; 2],
}

/// Template vertex `corner` (its `x` and `y`, each `-1` or `1`) of line
/// `inst` ([`line_segment`], [`screen_segment`] or [`screen_quad`]) under
/// `frame`; `None` where it shows nowhere (a segment wholly behind the
/// eye).
///
/// A segment's ends land in the target's pixels; the quad spans them and
/// half its width and a pixel more about them, square to the segment, so
/// its round ends and its smoothed edges lie inside. A segment of the
/// world is lifted a little toward the eye and cut where it passes behind
/// it; its depth runs between its ends' in the target, as a flat line's
/// does. One of the target lies at the far plane's depth, drawn over all.
pub fn line_vertex(
    frame: &FrameUniforms,
    inst: &SceneInstance,
    corner: [f32; 2],
) -> Option<LineVertex> {
    let [r0, r1, r2] = inst.rows;
    let texel = [frame.occlusion[1], frame.occlusion[2]];
    let size = [1.0 / texel[0], 1.0 / texel[1]];
    let to_clip = |p: [f32; 2], z: f32| {
        [
            p[0] * texel[0] * 2.0 - 1.0,
            1.0 - p[1] * texel[1] * 2.0,
            z,
            1.0,
        ]
    };
    let kind = r2[3];
    if kind > 1.5 {
        // A quad: its corner, wholly covered.
        let anchor = [r2[0], r2[1]];
        let k = if corner[1] < 0.0 {
            if corner[0] < 0.0 { 0 } else { 1 }
        } else if corner[0] > 0.0 {
            2
        } else {
            3
        };
        let p = [
            [r0[0], r0[1]],
            [r0[2], r0[3]],
            [r1[0], r1[1]],
            [r1[2], r1[3]],
        ][k];
        return Some(LineVertex {
            clip: to_clip([anchor[0] + p[0], anchor[1] + p[1]], 0.0),
            local: [0.0, 0.0],
            shape: [0.0, 1e6],
        });
    }
    let (pa, pb, za, zb) = if kind > 0.5 {
        let anchor = [r2[0], r2[1]];
        (
            [anchor[0] + r0[0], anchor[1] + r0[1]],
            [anchor[0] + r1[0], anchor[1] + r1[1]],
            0.0,
            0.0,
        )
    } else {
        let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
        let lift = |p: [f32; 3]| {
            let d = sub(eye, p);
            [
                p[0] + d[0] * LINE_LIFT,
                p[1] + d[1] * LINE_LIFT,
                p[2] + d[2] * LINE_LIFT,
            ]
        };
        let mut ca = frame.clip(lift([r0[0], r0[1], r0[2]]));
        let mut cb = frame.clip(lift([r1[0], r1[1], r1[2]]));
        if ca[3] < LINE_NEAR && cb[3] < LINE_NEAR {
            return None;
        }
        // An end behind the eye cut to where the segment passes it.
        if ca[3] < LINE_NEAR {
            let t = (LINE_NEAR - ca[3]) / (cb[3] - ca[3]);
            ca = core::array::from_fn(|i| ca[i] + (cb[i] - ca[i]) * t);
        } else if cb[3] < LINE_NEAR {
            let t = (LINE_NEAR - cb[3]) / (ca[3] - cb[3]);
            cb = core::array::from_fn(|i| cb[i] + (ca[i] - cb[i]) * t);
        }
        let px = |c: [f32; 4]| {
            [
                (c[0] / c[3] * 0.5 + 0.5) * size[0],
                (0.5 - c[1] / c[3] * 0.5) * size[1],
            ]
        };
        (px(ca), px(cb), ca[2] / ca[3], cb[2] / cb[3])
    };
    let d = [pb[0] - pa[0], pb[1] - pa[1]];
    let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
    let dir = if len > 1e-4 {
        [d[0] / len, d[1] / len]
    } else {
        [1.0, 0.0]
    };
    let across = [-dir[1], dir[0]];
    let r = r0[3] * 0.5;
    let reach = r + 1.0;
    let half = len * 0.5;
    let s = corner[0] * (half + reach);
    let t = corner[1] * reach;
    let mid = [(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5];
    let p = [
        mid[0] + dir[0] * s + across[0] * t,
        mid[1] + dir[1] * s + across[1] * t,
    ];
    let z = if corner[0] < 0.0 { za } else { zb };
    Some(LineVertex {
        clip: to_clip(p, z),
        local: [s, t],
        shape: [half, r],
    })
}

/// The color of line fragment `f`, premultiplied: `f.uv` its point across
/// its segment and `f.tangent`'s first two its half length and half width
/// ([`LineVertex`]), `f.color` its color. Covered within its half width of
/// the segment, smoothed over a pixel; one narrower than a pixel is drawn
/// a pixel wide, fainter by as much. Unlit and unfogged: in a picture past
/// white, the light that tone maps to its color.
pub fn shade_line(frame: &FrameUniforms, f: &MeshFragment) -> Option<[f32; 4]> {
    let [half, r, _, _] = f.tangent;
    let along = (f.uv[0].abs() - half).max(0.0);
    let d = length([along, f.uv[1], 0.0]);
    let thin = (r * 2.0).min(1.0);
    let r = r.max(0.5);
    let cover = (r + 0.5 - d).clamp(0.0, 1.0) * thin;
    let a = f.color[3] * cover;
    if a <= 0.0 {
        return None;
    }
    let k = 1.0 / f.color[3];
    let mut c = [f.color[0] * k, f.color[1] * k, f.color[2] * k];
    if frame.past_white() {
        c = untonemap(c);
    }
    Some([c[0] * a, c[1] * a, c[2] * a, a])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> FrameUniforms {
        FrameUniforms {
            occlusion: [0.0, 1.0 / 100.0, 1.0 / 50.0, 0.0],
            ..FrameUniforms::default()
        }
    }

    fn fragment(uv: [f32; 2], shape: [f32; 2]) -> MeshFragment {
        MeshFragment {
            uv,
            tangent: [shape[0], shape[1], 0.0, 0.0],
            color: [1.0; 4],
            ..MeshFragment::default()
        }
    }

    #[test]
    fn a_screen_segment_spans_its_ends_and_its_width_and_a_pixel() {
        let inst = screen_segment([50.0, 25.0], [-10.0, 0.0], [10.0, 0.0], 4.0, [1.0; 4]);
        let v = line_vertex(&frame(), &inst, [1.0, 1.0]).unwrap();
        // Ten pixels right of the middle, and three more, then three down.
        let px = |c: [f32; 4]| [(c[0] + 1.0) * 50.0, (1.0 - c[1]) * 25.0];
        let p = px(v.clip);
        assert!(
            (p[0] - 63.0).abs() < 1e-4 && (p[1] - 28.0).abs() < 1e-4,
            "{p:?}"
        );
        assert_eq!(v.shape, [10.0, 2.0]);
    }

    #[test]
    fn a_line_covers_its_width_smoothly_and_rounds_its_ends() {
        let f = frame();
        let at = |uv| shade_line(&f, &fragment(uv, [10.0, 2.0])).map_or(0.0, |c| c[3]);
        assert_eq!(at([0.0, 0.0]), 1.0);
        assert_eq!(at([0.0, 1.5]), 1.0);
        assert!((at([0.0, 2.25]) - 0.25).abs() < 1e-6);
        assert_eq!(at([0.0, 3.0]), 0.0);
        // Its end is round: as far past it as across it is covered alike.
        assert_eq!(at([12.25, 0.0]), at([0.0, 2.25]));
        assert!(at([11.6, 1.6]) < at([10.0, 1.6]));
        // Half a pixel wide, half as strong.
        let thin = shade_line(&f, &fragment([0.0, 0.0], [10.0, 0.25])).unwrap();
        assert!((thin[3] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_segment_behind_the_eye_is_cut_or_gone() {
        let mut f = frame();
        // Looking down `-z` from the origin: a perspective whose `w` is `-z`.
        f.view_proj = [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, -1.0, //
            0.0, 0.0, 0.1, 0.0,
        ];
        let behind = line_segment([0.0, 0.0, 1.0], [1.0, 0.0, 2.0], 2.0, [1.0; 4]);
        assert!(line_vertex(&f, &behind, [1.0, 1.0]).is_none());
        let through = line_segment([0.0, 0.0, 1.0], [0.0, 0.0, -2.0], 2.0, [1.0; 4]);
        let v = line_vertex(&f, &through, [-1.0, 1.0]).unwrap();
        assert!(v.clip.iter().all(|c| c.is_finite()));
    }
}
