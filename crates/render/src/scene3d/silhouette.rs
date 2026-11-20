//! Silhouette shadows: a caster's outline as a light sees it, baked once
//! into a small picture soft at its edge, laid on the ground where the
//! light casts it. A flattened mesh ([`SceneFrame::push_projected_shadow`])
//! has a hard rim; its silhouette drawn through the same projection covers
//! the same ground, since flattening a mesh along a direction is an affine
//! map of its outline seen along it, and fades at its edge over
//! [`soft`](Silhouette::bake) instead.
//!
//! [`SceneFrame::push_projected_shadow`]: super::SceneFrame::push_projected_shadow

use viso_math::Vec3;

use super::model::{ImageKind, ModelImage};
use super::{SceneInstance, SceneMesh, Shape};

/// A caster's outline seen along a direction in its own space, its picture
/// white with the outline's coverage in alpha, soft over its edge: made by
/// [`bake`](Self::bake), drawn by a material
/// [`Renderer::create_scene_silhouette`](crate::Renderer::create_scene_silhouette)
/// makes and [`SceneFrame::push_silhouette_shadow`](super::SceneFrame::push_silhouette_shadow).
#[derive(Debug, Clone, PartialEq)]
pub struct Silhouette {
    pub image: ModelImage,
    pub place: SilhouettePlace,
}

/// Where a [`Silhouette`]'s picture lies in its caster's space: across the
/// plane through `centre` facing `toward`, its first texel column along
/// `-across` and its last along `across`, its rows from `-down` to `down`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilhouettePlace {
    /// The direction toward the light it was seen from, unit.
    pub toward: Vec3,
    pub centre: Vec3,
    pub across: Vec3,
    pub down: Vec3,
}

impl Silhouette {
    /// The outline of the triangles `indices` makes of `positions`, seen
    /// along `toward` (toward the light, in the mesh's space), in a
    /// `size × size` picture (8 to 512), its edge fading over `soft`
    /// (in the mesh's units: half outside the outline, half inside).
    /// `None` for no triangles, a zero direction, or no extent.
    pub fn bake(
        positions: &[[f32; 3]],
        indices: &[u32],
        toward: Vec3,
        size: u32,
        soft: f32,
    ) -> Option<Silhouette> {
        if indices.len() < 3 || toward.length() < 1e-6 || !soft.is_finite() {
            return None;
        }
        let size = size.clamp(8, 512) as usize;
        let soft = soft.max(0.0);
        let d = toward.normalize();
        let helper = if d.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        let e1 = helper.cross(d).normalize();
        let e2 = d.cross(e1);
        let flat: Vec<[f32; 2]> = positions
            .iter()
            .map(|p| {
                let p = Vec3::new(p[0], p[1], p[2]);
                [p.dot(e1), p.dot(e2)]
            })
            .collect();
        let used = || indices.iter().filter_map(|&i| flat.get(i as usize));
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for q in used() {
            for k in 0..2 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
        if !(hi[0] > lo[0] && hi[1] > lo[1]) {
            return None;
        }
        // Room for the fade outside, and two texels more.
        let pad: [f32; 2] = core::array::from_fn(|k| {
            let span = hi[k] - lo[k] + soft;
            soft * 0.5 + 2.0 * span / (size as f32 - 4.0)
        });
        let (lo, hi) = (
            [lo[0] - pad[0], lo[1] - pad[1]],
            [hi[0] + pad[0], hi[1] + pad[1]],
        );
        let texel = [(hi[0] - lo[0]) / size as f32, (hi[1] - lo[1]) / size as f32];
        let inside = cover(&flat, indices, size, lo, texel);
        // Signed distance at each texel's centre, out positive.
        let out = distance(&inside, size, texel, false);
        let within = distance(&inside, size, texel, true);
        let mut rgba = vec![255u8; size * size * 4];
        for (k, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sd = if inside[k] {
                -within[k] + texel[0].min(texel[1]) * 0.5
            } else {
                out[k] - texel[0].min(texel[1]) * 0.5
            };
            let a = if soft > 0.0 {
                let t = (0.5 - sd / soft).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            } else if inside[k] {
                1.0
            } else {
                0.0
            };
            px[3] = (a * 255.0 + 0.5) as u8;
        }
        let image = ModelImage::mipped(size as u32, size as u32, rgba, ImageKind::Color);
        let mid = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
        Some(Silhouette {
            image,
            place: SilhouettePlace {
                toward: d,
                centre: e1 * mid[0] + e2 * mid[1],
                across: e1 * ((hi[0] - lo[0]) * 0.5),
                down: e2 * ((hi[1] - lo[1]) * 0.5),
            },
        })
    }

    /// [`bake`](Self::bake) of `mesh`'s triangles.
    pub fn of_mesh(mesh: &SceneMesh, toward: Vec3, size: u32, soft: f32) -> Option<Silhouette> {
        let positions: Vec<[f32; 3]> = mesh.vertices().iter().map(|v| v.position).collect();
        Silhouette::bake(&positions, mesh.indices(), toward, size, soft)
    }

    /// [`bake`](Self::bake) of built-in `shape`.
    pub fn of_shape(shape: Shape, toward: Vec3, size: u32, soft: f32) -> Option<Silhouette> {
        let (vertices, indices) = shape.geometry();
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
        Silhouette::bake(&positions, &indices, toward, size, soft)
    }
}

/// Which texel centres of the `size × size` grid from `lo`, `texel` apart,
/// the triangles cover.
fn cover(
    flat: &[[f32; 2]],
    indices: &[u32],
    size: usize,
    lo: [f32; 2],
    texel: [f32; 2],
) -> Vec<bool> {
    let mut inside = vec![false; size * size];
    let at = |q: [f32; 2]| {
        [
            (q[0] - lo[0]) / texel[0] - 0.5,
            (q[1] - lo[1]) / texel[1] - 0.5,
        ]
    };
    for t in indices.as_chunks::<3>().0 {
        let (Some(&a), Some(&b), Some(&c)) = (
            flat.get(t[0] as usize),
            flat.get(t[1] as usize),
            flat.get(t[2] as usize),
        ) else {
            continue;
        };
        let [a, b, c] = [at(a), at(b), at(c)];
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = a[0].min(b[0]).min(c[0]).ceil().max(0.0) as usize;
        let x1 = (a[0].max(b[0]).max(c[0]).floor() as isize).min(size as isize - 1);
        let y0 = a[1].min(b[1]).min(c[1]).ceil().max(0.0) as usize;
        let y1 = (a[1].max(b[1]).max(c[1]).floor() as isize).min(size as isize - 1);
        if x1 < 0 || y1 < 0 {
            continue;
        }
        let edge = |p: [f32; 2], q: [f32; 2], x: f32, y: f32| {
            ((q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])) * area.signum()
        };
        for y in y0..=y1 as usize {
            for x in x0..=x1 as usize {
                let (fx, fy) = (x as f32, y as f32);
                if edge(a, b, fx, fy) >= 0.0
                    && edge(b, c, fx, fy) >= 0.0
                    && edge(c, a, fx, fy) >= 0.0
                {
                    inside[y * size + x] = true;
                }
            }
        }
    }
    inside
}

/// The distance from each texel centre to the nearest texel centre on the
/// other side (`within`: from inside to outside, else from outside in), in
/// the units the texels are `texel` apart in; an exact Euclidean transform,
/// a column pass then a row pass of lower parabola envelopes.
fn distance(inside: &[bool], size: usize, texel: [f32; 2], within: bool) -> Vec<f32> {
    const FAR: f32 = 1e20;
    let mut d: Vec<f32> = inside
        .iter()
        .map(|&i| if i != within { 0.0 } else { FAR })
        .collect();
    let mut line = vec![0.0f32; size];
    let mut out = vec![0.0f32; size];
    // Down each column, then along each row.
    for x in 0..size {
        for y in 0..size {
            line[y] = d[y * size + x];
        }
        envelope(&line, texel[1], &mut out);
        for y in 0..size {
            d[y * size + x] = out[y];
        }
    }
    for y in 0..size {
        line.copy_from_slice(&d[y * size..(y + 1) * size]);
        envelope(&line, texel[0], &mut out);
        d[y * size..(y + 1) * size].copy_from_slice(&out);
    }
    d.iter_mut().for_each(|v| *v = v.sqrt());
    d
}

/// The squared distance transform of one line of squared distances `f`,
/// its samples `step` apart, into `out`.
fn envelope(f: &[f32], step: f32, out: &mut [f32]) {
    let n = f.len();
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f32; n + 1];
    let mut k = 0;
    let at = |q: usize| q as f32 * step;
    // The first finite sample starts the envelope.
    let Some(first) = f.iter().position(|&x| x < 1e19) else {
        out.copy_from_slice(f);
        return;
    };
    v[0] = first;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in first + 1..n {
        if f[q] >= 1e19 {
            continue;
        }
        // Parabolas the new one lies under from where they begin go; the
        // first begins at minus infinity, so it stays.
        let s = loop {
            let p = v[k];
            let s = ((f[q] + at(q) * at(q)) - (f[p] + at(p) * at(p))) / (2.0 * (at(q) - at(p)));
            if s > z[k] {
                break s;
            }
            k -= 1;
        };
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f32::INFINITY;
    }
    let mut j = 0;
    for (q, o) in out.iter_mut().enumerate() {
        while z[j + 1] < at(q) {
            j += 1;
        }
        let p = v[j];
        let dx = at(q) - at(p);
        *o = dx * dx + f[p];
    }
}

/// The rows of the quad ([`Shape::Plane`]) `place`'s picture covers on the
/// ground `y = ground` cast along `instance`'s turn of its direction, `lift`
/// above it; `None` where that direction does not come from above.
pub(crate) fn laid(
    place: &SilhouettePlace,
    instance: &SceneInstance,
    ground: f32,
    lift: f32,
) -> Option<[[f32; 4]; 3]> {
    let r = &instance.rows;
    let turn = |v: Vec3| {
        Vec3::new(
            r[0][0] * v.x + r[0][1] * v.y + r[0][2] * v.z,
            r[1][0] * v.x + r[1][1] * v.y + r[1][2] * v.z,
            r[2][0] * v.x + r[2][1] * v.y + r[2][2] * v.z,
        )
    };
    let (sx, sz) = super::cast(turn(place.toward))?;
    // Flattened along the light: (x - sx (y - g), g + lift, z - sz (y - g)).
    let flat = |v: Vec3| Vec3::new(v.x - sx * v.y, 0.0, v.z - sz * v.y);
    let c = turn(place.centre) + Vec3::new(r[0][3], r[1][3], r[2][3]);
    let at = Vec3::new(
        c.x - sx * (c.y - ground),
        ground + lift,
        c.z - sz * (c.y - ground),
    );
    // The quad's x is the picture's rows reversed, its z the columns.
    let x = flat(turn(-place.down));
    let z = flat(turn(place.across));
    let y = Vec3::new(0.0, 1e-3, 0.0);
    Some([
        [x.x, y.x, z.x, at.x],
        [x.y, y.y, z.y, at.y],
        [x.z, y.z, z.z, at.z],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(s: &Silhouette, col: usize, row: usize) -> u8 {
        let w = s.image.width as usize;
        s.image.rgba[(row * w + col) * 4 + 3]
    }

    #[test]
    fn a_cube_seen_from_above_is_a_square_soft_at_its_rim() {
        let s = Silhouette::of_shape(Shape::Cube, Vec3::Y, 64, 0.2).expect("a silhouette");
        let p = s.place;
        assert!((p.toward - Vec3::Y).length() < 1e-6);
        // Square about the middle, the fade and two texels beyond it.
        assert!(p.centre.length() < 1e-4, "{:?}", p.centre);
        let reach = 1.0 + 0.1 + 2.0 * 2.2 / 60.0;
        assert!(
            (p.across.length() - reach).abs() < 1e-4,
            "{}",
            p.across.length()
        );
        assert!((p.down.length() - reach).abs() < 1e-4);
        assert!(p.across.dot(Vec3::Y).abs() < 1e-6 && p.down.dot(p.across).abs() < 1e-6);
        assert_eq!(alpha(&s, 32, 32), 255, "full inside");
        assert_eq!(alpha(&s, 0, 0), 0, "none past the fade");
        // Across the rim: falling, about half at the outline.
        let row: Vec<u8> = (0..32).map(|c| alpha(&s, c, 32)).collect();
        assert!(row.windows(2).all(|w| w[0] <= w[1]), "{row:?}");
        let texel = 2.0 * reach / 64.0;
        let rim = ((reach - 1.0) / texel) as usize;
        let mid = alpha(&s, rim, 32);
        assert!((90..=165).contains(&mid), "{mid} at {rim}: {row:?}");
        let between = row.iter().filter(|a| **a > 10 && **a < 245).count();
        assert!(between >= 3, "{row:?}");
    }

    #[test]
    fn a_sphere_seen_aslant_is_a_disc_and_a_slab_edge_on_is_thin() {
        let toward = Vec3::new(1.0, 1.0, 0.0);
        let s = Silhouette::of_shape(Shape::Sphere, toward, 64, 0.0).expect("a disc");
        let covered = s.image.rgba.chunks(4).filter(|p| p[3] > 127).count() as f32;
        let texel = 2.0 * s.place.across.length() / 64.0;
        let disc = core::f32::consts::PI / (texel * texel);
        assert!((covered / disc - 1.0).abs() < 0.08, "{covered} of {disc}");
        // A slab one twentieth as tall as wide, seen from its side.
        let positions: Vec<[f32; 3]> = Shape::Cube
            .geometry()
            .0
            .iter()
            .map(|v| [v.position[0], v.position[1] * 0.05, v.position[2]])
            .collect();
        let indices: Vec<u32> = Shape::Cube
            .geometry()
            .1
            .into_iter()
            .map(u32::from)
            .collect();
        let side = Silhouette::bake(&positions, &indices, Vec3::X, 64, 0.0).expect("a slab");
        assert!(side.place.down.length().min(side.place.across.length()) < 0.1);
        assert!(Silhouette::bake(&positions, &[], Vec3::Y, 64, 0.1).is_none());
        assert!(Silhouette::bake(&positions, &indices, Vec3::ZERO, 64, 0.1).is_none());
    }

    #[test]
    fn a_distance_transform_is_exact_along_a_line_and_across() {
        let mut out = [0.0; 6];
        envelope(&[1e20, 1e20, 0.0, 1e20, 1e20, 0.0], 0.5, &mut out);
        assert_eq!(out, [1.0, 0.25, 0.0, 0.25, 0.25, 0.0]);
        let mut inside = vec![false; 25];
        inside[12] = true;
        let d = distance(&inside, 5, [1.0, 2.0], false);
        assert_eq!(d[12], 0.0);
        assert_eq!(d[13], 1.0);
        assert_eq!(d[17], 2.0);
        assert!((d[18] - 5f32.sqrt()).abs() < 1e-6);
    }
}
