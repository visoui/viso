//! A lightmap's sun as a distance field: beside the sun's visibility each
//! texel holds how far it lies from the edge of the sun's hard shadow and
//! how wide the shadow's penumbra is there, so a shadow keeps its shape
//! (straight edges, corners) and its sharpness however few texels span it,
//! and softens only as far as the sun's disc softens it.
//!
//! The hard shadow is found at [`SUN_FIELD_SPLIT`]² points over each
//! texel, placed on the texel's tangent plane by the texel's world steps
//! along the map; the distance at a texel's centre is to the nearest of
//! those points across the edge among the texels within
//! [`SUN_FIELD_REACH`] that lie on the same surface (so a shadow in
//! another chart beside it in the map does not count). The CPU baker and
//! the device's `LightmapMask` and `LightmapField` passes share it.

type V3 = [f32; 3];

/// How far, in texels, a sun field holds the distance to the shadow's edge:
/// past it a texel is all lit or all shadowed.
pub const SUN_FIELD_REACH: f32 = 4.0;

/// The points a side of a texel the hard shadow is found at.
pub const SUN_FIELD_SPLIT: u32 = 4;

/// The widest penumbra, in texels, a sun field shapes: wider ones the
/// texel's visibility over the sun's disc holds as well, so it takes that.
pub const SUN_FIELD_WIDEST: f32 = 3.0 * SUN_FIELD_REACH;

/// The texture slots of a device lightmap's texels' world steps along the
/// map, one texel right and one down, as half floats.
pub const SUN_FIELD_STEP_SLOTS: [usize; 2] = [3, 4];

/// The texture slot of a device lightmap's hard shadow masks: bit `k` of
/// red and green (green the high byte) set where point `k` of the texel
/// sees the sun's centre, alpha `1` where a triangle covers the texel.
pub const SUN_FIELD_MASK_SLOT: usize = 7;

/// The most a sun field's alpha holds, so a lightmap holding one tells
/// itself from one that does not (alpha `1`).
pub const SUN_FIELD_MOST_WIDTH: f32 = 254.0 / 255.0;

/// Point `k` of a texel's hard shadow, in texels from its centre.
#[inline]
pub fn sun_field_offset(k: u32) -> [f32; 2] {
    let s = SUN_FIELD_SPLIT as f32;
    let (i, j) = (k % SUN_FIELD_SPLIT, k / SUN_FIELD_SPLIT);
    [(i as f32 + 0.5) / s - 0.5, (j as f32 + 0.5) / s - 0.5]
}

/// A lightmap texel as its sun field reads it: its point and unit normal,
/// and its world steps one texel right and one down the map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldTexel {
    pub p: V3,
    pub n: V3,
    pub across: V3,
    pub down: V3,
}

impl FieldTexel {
    /// The point `o` texels from its centre on its tangent plane.
    #[inline]
    pub fn at(&self, o: [f32; 2]) -> V3 {
        core::array::from_fn(|k| self.p[k] + self.across[k] * o[0] + self.down[k] * o[1])
    }

    /// The world length a texel of it spans.
    #[inline]
    pub fn size(&self) -> f32 {
        (length(self.across) * length(self.down)).sqrt()
    }
}

/// What a texel's sun field found: its signed distance to the hard
/// shadow's edge in texels (positive lit, held to [`SUN_FIELD_REACH`]);
/// the nearest point in shadow within the reach and the normal there,
/// where the edge is within it (a ray from it toward the sun finds what
/// casts the shadow); and the world length a texel spans.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunEdge {
    pub distance: f32,
    pub shadowed: Option<(V3, V3)>,
    pub size: f32,
}

/// The ring of neighbours an uncovered texel takes its surface from, in
/// order.
const RING: [(i32, i32); 8] = [
    (-1, 0),
    (1, 0),
    (0, -1),
    (0, 1),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// The sun field of the texel `texel(0, 0)` reads (its place and hard
/// mask where a triangle covers it), from the texels `texel(dx, dy)` reads
/// around it. An uncovered texel takes the surface of its first covered
/// neighbour, carried on to it, so a bilinear read past a chart's edge
/// keeps the edge's shape. `None` for a texel with no covered texel about
/// it.
pub fn sun_field_edge(texel: impl Fn(i32, i32) -> Option<(FieldTexel, u32)>) -> Option<SunEdge> {
    let c = match texel(0, 0) {
        Some((c, _)) => c,
        None => {
            let (dx, dy, q) = RING
                .iter()
                .find_map(|&(dx, dy)| texel(dx, dy).map(|(q, _)| (dx, dy, q)))?;
            FieldTexel {
                p: q.at([-dx as f32, -dy as f32]),
                ..q
            }
        }
    };
    let size = c.size().max(1e-12);
    let reach = SUN_FIELD_REACH as i32;
    // All lit or all shadowed about it: past the reach, whatever surface
    // each lies on.
    let full = (1u32 << (SUN_FIELD_SPLIT * SUN_FIELD_SPLIT)) - 1;
    let mut seen = None;
    let mut uniform = true;
    'window: for dy in -reach..=reach {
        for dx in -reach..=reach {
            if let Some((_, mask)) = texel(dx, dy) {
                if (mask != 0 && mask != full) || seen.is_some_and(|m| m != mask) {
                    uniform = false;
                    break 'window;
                }
                seen = Some(mask);
            }
        }
    }
    if uniform && let Some(mask) = seen {
        let distance = if mask == full {
            SUN_FIELD_REACH
        } else {
            -SUN_FIELD_REACH
        };
        return Some(SunEdge {
            distance,
            shadowed: None,
            size,
        });
    }
    let (mut to_lit, mut to_shadow) = (f32::INFINITY, f32::INFINITY);
    let mut shadowed = None;
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let Some((q, mask)) = texel(dx, dy) else {
                continue;
            };
            // The same surface: where the centre's plane puts it, within
            // what a curve bends away over the distance, facing alike.
            let (fx, fy) = (dx as f32, dy as f32);
            let off = length(sub(q.p, c.at([fx, fy])));
            if off > size * (0.5 + 0.125 * (fx * fx + fy * fy)) || dot(q.n, c.n) < 0.5 {
                continue;
            }
            for k in 0..SUN_FIELD_SPLIT * SUN_FIELD_SPLIT {
                let o = sun_field_offset(k);
                let (ox, oy) = (fx + o[0], fy + o[1]);
                let d = (ox * ox + oy * oy).sqrt();
                if mask >> k & 1 == 1 {
                    to_lit = to_lit.min(d);
                } else if d < to_shadow {
                    to_shadow = d;
                    shadowed = Some((q.at(o), q.n));
                }
            }
        }
    }
    if to_lit.is_infinite() && to_shadow.is_infinite() {
        return None;
    }
    // The edge lies half a point's spacing past the last point on the
    // centre's side.
    let half = 0.5 / SUN_FIELD_SPLIT as f32;
    let distance = if to_lit <= to_shadow {
        (to_shadow - half).min(SUN_FIELD_REACH)
    } else {
        -(to_lit - half).min(SUN_FIELD_REACH)
    };
    Some(SunEdge {
        distance,
        shadowed: shadowed.filter(|_| distance.abs() < SUN_FIELD_REACH),
        size,
    })
}

/// A sun field's two channels: `distance` in texels to the shadow's edge
/// and the penumbra `width` there in texels, each `0` to `1`.
#[inline]
pub fn pack_sun_field(distance: f32, width: f32) -> [f32; 2] {
    [
        (0.5 + distance / (2.0 * SUN_FIELD_REACH)).clamp(0.0, 1.0),
        (width / SUN_FIELD_WIDEST).clamp(0.0, SUN_FIELD_MOST_WIDTH),
    ]
}

/// The penumbra's width, in texels of `size` world length, a shadow cast
/// from `blocker` away takes under a sun whose disc's half width has
/// cosine `cos_edge`.
#[inline]
pub fn sun_field_width(blocker: f32, size: f32, cos_edge: f32) -> f32 {
    2.0 * cos_edge.clamp(-1.0, 1.0).acos() * blocker / size.max(1e-12)
}

/// The sun's visibility a lightmap texel holds, filtered: `soft` its
/// visibility over the sun's disc, `field` and `width` its sun field's
/// channels, `footprint` how many texels a pixel spans there; `soft`
/// itself where it holds no field (`width` above
/// [`SUN_FIELD_MOST_WIDTH`]). The field's ramp across the edge, its
/// penumbra's width and at least a pixel wide (so a magnified edge stays
/// sharp and a far one does not alias), where the penumbra is narrow
/// enough for it to shape; `soft` where it is wider, between them in
/// between.
#[inline]
pub fn sun_from_field(soft: f32, field: f32, width: f32, footprint: f32) -> f32 {
    if width > 0.5 * (1.0 + SUN_FIELD_MOST_WIDTH) {
        return soft;
    }
    let d = (field - 0.5) * 2.0 * SUN_FIELD_REACH;
    let w = width * SUN_FIELD_WIDEST;
    let sharp = (0.5 + d / w.max(footprint).max(1.0 / 64.0)).clamp(0.0, 1.0);
    let widest = SUN_FIELD_MOST_WIDTH * SUN_FIELD_WIDEST;
    let k = ((widest - w) / SUN_FIELD_REACH).clamp(0.0, 1.0);
    soft + (sharp - soft) * k
}

#[inline]
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn length(a: V3) -> f32 {
    dot(a, a).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat map over `y = 0`, a texel a tenth of a unit, lit where `x` of
    /// a point is below `edge`.
    fn plane(edge: f32) -> impl Fn(i32, i32) -> Option<(FieldTexel, u32)> {
        let place = |x: i32, y: i32| FieldTexel {
            p: [x as f32 * 0.1, 0.0, y as f32 * 0.1],
            n: [0.0, 1.0, 0.0],
            across: [0.1, 0.0, 0.0],
            down: [0.0, 0.0, 0.1],
        };
        move |dx, dy| {
            let q = place(dx, dy);
            let mask = (0..SUN_FIELD_SPLIT * SUN_FIELD_SPLIT)
                .filter(|&k| q.at(sun_field_offset(k))[0] < edge * 0.1)
                .fold(0, |m, k| m | 1 << k);
            Some((q, mask))
        }
    }

    #[test]
    fn the_distance_is_to_the_edge_within_a_points_spacing() {
        for edge in [-3.2f32, -1.0, -0.3, 0.0, 0.2, 0.45, 1.7, 3.6] {
            let e = sun_field_edge(plane(edge)).expect("covered");
            // Within half a point's spacing either way.
            assert!(
                (e.distance - edge).abs() <= 0.5 / SUN_FIELD_SPLIT as f32 + 1e-4,
                "{edge}: {}",
                e.distance
            );
            assert!((e.size - 0.1).abs() < 1e-6);
            let (p, _) = e.shadowed.expect("an edge within reach");
            assert!(p[0] >= edge * 0.1, "{p:?}");
        }
        // Past the reach, held to it, with no edge to cast from.
        let far = sun_field_edge(plane(9.0)).unwrap();
        assert_eq!((far.distance, far.shadowed), (SUN_FIELD_REACH, None));
        let deep = sun_field_edge(plane(-9.0)).unwrap();
        assert_eq!(deep.distance, -SUN_FIELD_REACH);
    }

    #[test]
    fn another_surface_beside_it_in_the_map_does_not_count() {
        let edge = plane(10.0);
        // Texels past two to the right lie elsewhere in the world, shadowed.
        let beside = move |dx: i32, dy: i32| {
            let (mut q, mask) = edge(dx, dy)?;
            if dx > 2 {
                q.p[1] += 5.0;
                return Some((q, 0));
            }
            Some((q, mask))
        };
        let e = sun_field_edge(beside).unwrap();
        assert_eq!(e.distance, SUN_FIELD_REACH);
        // Uncovered, it carries its neighbour's surface on.
        let gutter = |dx: i32, dy: i32| (dx >= 1).then(|| plane(1.5)(dx, dy)).flatten();
        let e = sun_field_edge(gutter).unwrap();
        assert!((e.distance - 1.5).abs() <= 0.13, "{}", e.distance);
        assert!(sun_field_edge(|_, _| None).is_none());
    }

    #[test]
    fn the_field_draws_a_sharp_edge_and_a_soft_one_softly() {
        // Without a field, the visibility as it is.
        assert_eq!(sun_from_field(0.3, 0.9, 1.0, 1.0), 0.3);
        // A narrow penumbra: the ramp a pixel wide about the edge, here a
        // texel, whatever the blurred visibility says.
        let [f, w] = pack_sun_field(0.8, 0.2);
        assert_eq!(sun_from_field(0.4, f, w, 1.0), 1.0);
        let [f, w] = pack_sun_field(-0.8, 0.2);
        assert_eq!(sun_from_field(0.6, f, w, 1.0), 0.0);
        let [f, w] = pack_sun_field(0.0, 0.2);
        assert!((sun_from_field(0.1, f, w, 1.0) - 0.5).abs() < 0.01);
        // Magnified, the ramp a pixel wide still.
        let [f, w] = pack_sun_field(0.2, 0.0);
        assert_eq!(sun_from_field(0.5, f, w, 0.1), 1.0);
        assert!(sun_from_field(0.5, f, w, 1.0) < 0.8);
        // A penumbra six texels wide ramps over six.
        let [f, w] = pack_sun_field(1.5, 6.0);
        assert!((sun_from_field(0.0, f, w, 1.0) - 0.75).abs() < 0.01);
        // One wider than the field shapes: the visibility over the disc.
        let [f, w] = pack_sun_field(1.0, 40.0);
        assert!((sun_from_field(0.62, f, w, 1.0) - 0.62).abs() < 1e-6);
        // The penumbra of a blocker a unit away under a degree's sun, over
        // texels a centimetre wide: about 1.75 texels.
        let w = sun_field_width(1.0, 0.01, (0.0175f32 * 0.5).cos());
        assert!((w - 1.75).abs() < 0.01, "{w}");
    }
}
