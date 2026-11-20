//! The clustered lights of a fill: the view cut into columns, rows and
//! slices of the log of its depth, each listing the lights whose reach
//! touches it, brightest first, all written into the light map the mesh
//! programs read ([`LIGHT_MAP_WIDTH`]). Built on the CPU in the fill, into
//! storage kept from fill to fill.

use viso_gpu::scene::{
    CLUSTER_ENTRIES, CLUSTER_LIGHTS, CLUSTER_SLICES, CLUSTERS, CLUSTERS_X, CLUSTERS_Y,
    FrameUniforms, LIGHT_MAP_CLUSTER_ROW, LIGHT_MAP_ENTRY_ROW, LIGHT_MAP_HEIGHT,
    LIGHT_MAP_SHADOW_ROW, LIGHT_MAP_WIDTH, LIGHT_TEXELS, MAX_LIGHTS, SHADOW_VIEW_TEXELS,
    cluster_slice,
};
use viso_math::Vec3;

use super::Light;

/// The bytes of one light map texel.
const TEXEL: usize = 16;

/// A fill's light map, and the counts it is built from.
#[derive(Debug, Default)]
pub(crate) struct LightMap {
    /// Every texel of the map, row by row, little-endian floats.
    bytes: Vec<u8>,
    /// The clusters each light reaches, slice by slice, the brightest
    /// light's first: the light, its first and last column and row, and
    /// the slice.
    boxes: Vec<(u16, [u8; 5])>,
    /// How many lights each cluster lists, then how many it has been given.
    counts: Vec<u16>,
    given: Vec<u16>,
    /// Where each cluster's list starts among the entries.
    starts: Vec<u32>,
    /// The entries, each the index of a light in the map.
    list: Vec<u16>,
    /// How many lights the map holds, how many entries, and how many
    /// shadow views.
    pub lights: usize,
    pub entries: usize,
    pub views: usize,
}

impl LightMap {
    /// The map of `lights` (the frame's, by the indices `lit` picked, the
    /// brightest first) seen through `uniforms` (its view-projection set)
    /// from `eye` along unit `forward` (`right` and `up` across it), the
    /// view's depth sliced from `near`; `uniforms`'s light parameters and
    /// cluster axis set to read it.
    pub(crate) fn build(
        &mut self,
        uniforms: &mut FrameUniforms,
        lights: &[Light],
        lit: &[(f32, u32)],
        (eye, [right, up, forward], near): (Vec3, [Vec3; 3], f32),
    ) {
        let w = LIGHT_MAP_WIDTH as usize;
        self.bytes.resize(w * LIGHT_MAP_HEIGHT as usize * TEXEL, 0);
        self.boxes.clear();
        self.counts.clear();
        self.counts.resize(CLUSTERS, 0);
        self.given.clear();
        self.given.resize(CLUSTERS, 0);
        self.starts.clear();
        self.starts.resize(CLUSTERS, 0);
        self.list.resize(CLUSTER_ENTRIES, 0);
        let lit = &lit[..lit.len().min(MAX_LIGHTS)];
        self.lights = lit.len();
        self.entries = 0;
        self.views = 0;
        uniforms.cluster = [forward.x, forward.y, forward.z, -forward.dot(eye)];
        uniforms.light_params = [0.0; 4];
        if lit.is_empty() {
            return;
        }
        // The slices from the near plane to the farthest light's reach,
        // evenly in the log of the depth.
        let near = near.max(0.05);
        let far = lit
            .iter()
            .map(|&(_, i)| {
                let (c, r) = lights[i as usize].bounds();
                forward.dot(c - eye) + r
            })
            .fold(near * 4.0, f32::max);
        let scale = CLUSTER_SLICES as f32 / (far / near).log2();
        uniforms.light_params = [
            lit.len() as f32,
            scale,
            -near.log2() * scale,
            1.0 / LIGHT_MAP_HEIGHT as f32,
        ];
        // Each light's record, and the clusters its reach covers: in each
        // slice it crosses, the columns and rows of the box about the part
        // of its sphere between the slice's faces.
        let slice_depth = |s: f32| ((s - uniforms.light_params[2]) / scale).exp2();
        for (k, &(_, i)) in lit.iter().enumerate() {
            let light = &lights[i as usize];
            for (t, texel) in light.texels().iter().enumerate() {
                self.put(k * LIGHT_TEXELS + t, *texel);
            }
            let (c, r) = light.bounds();
            let d = forward.dot(c - eye);
            if d + r < near {
                continue;
            }
            let s0 = cluster_slice(uniforms, d - r);
            let s1 = cluster_slice(uniforms, d + r);
            for s in s0..=s1 {
                // The slice's faces, a hair wide, within the sphere's reach.
                let z0 = if s == 0 {
                    d - r
                } else {
                    slice_depth(s as f32) * 0.99
                };
                let z1 = if s == CLUSTER_SLICES - 1 {
                    d + r
                } else {
                    slice_depth(s as f32 + 1.0) * 1.01
                };
                let (z0, z1) = ((d - r).max(z0).max(near), (d + r).min(z1));
                if z0 > z1 {
                    continue;
                }
                let off = (d - z1).max(z0 - d).max(0.0);
                let across = (r * r - off * off).max(0.0).sqrt();
                let Some([x0, y0, x1, y1]) = box_tiles(
                    uniforms,
                    c,
                    [right * across, up * across],
                    [forward * (z0 - d), forward * (z1 - d)],
                ) else {
                    continue;
                };
                let b = [x0, y0, x1, y1, s].map(|v| v as u8);
                self.boxes.push((k as u16, b));
                for_each(b, |cl| {
                    self.counts[cl] = (self.counts[cl] + 1).min(CLUSTER_LIGHTS as u16);
                });
            }
        }
        // Each cluster's list after the one before. Where every list
        // together holds more than fit, each keeps as many of its brightest
        // as lets them all fit.
        let total =
            |cap: u16| -> usize { self.counts.iter().map(|&n| usize::from(n.min(cap))).sum() };
        let mut cap = CLUSTER_LIGHTS as u16;
        if total(cap) > CLUSTER_ENTRIES {
            let (mut lo, mut hi) = (0u16, cap);
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if total(mid) <= CLUSTER_ENTRIES {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            cap = lo;
        }
        let mut at = 0usize;
        for (start, count) in self.starts.iter_mut().zip(&mut self.counts) {
            *start = at as u32;
            *count = (*count).min(cap);
            at += usize::from(*count);
        }
        self.entries = at;
        // The lists, the brightest light first in each.
        for &(k, b) in &self.boxes {
            for_each(b, |cl| {
                let n = self.given[cl];
                if n < self.counts[cl] {
                    self.given[cl] = n + 1;
                    self.list[self.starts[cl] as usize + usize::from(n)] = k;
                }
            });
        }
        // Two entries to a float: the even one times 1024 plus the odd one.
        let pairs_at = (LIGHT_MAP_ENTRY_ROW as usize) * w * 4;
        for (j, pair) in self.list[..at.next_multiple_of(2)]
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
        {
            let odd = if 2 * j + 1 < at { pair[1] } else { 0 };
            let v = f32::from(pair[0]) * 1024.0 + f32::from(odd);
            let at = (pairs_at + j) * 4;
            self.bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        // Each cluster's span: its first entry times 256 plus its count.
        let spans_at = (LIGHT_MAP_CLUSTER_ROW as usize) * w * 4;
        for (cl, (&start, &count)) in self.starts.iter().zip(&self.counts).enumerate() {
            let v = start as f32 * 256.0 + f32::from(count);
            let at = (spans_at + cl) * 4;
            self.bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
    }

    /// Light `k` casting through views `first..first + count` of the
    /// shadow row: its range turned negative, and its last texel pointing
    /// at them.
    pub(crate) fn cast(&mut self, k: usize, first: usize, count: usize) {
        let at = (k * LIGHT_TEXELS) * TEXEL + 12;
        let range = f32::from_le_bytes(self.bytes[at..at + 4].try_into().expect("four bytes"));
        self.bytes[at..at + 4].copy_from_slice(&(-range.abs()).to_le_bytes());
        self.put(
            k * LIGHT_TEXELS + 3,
            [(first + 1) as f32, count as f32, 0.0, 0.0],
        );
    }

    /// Shadow view `v` of the shadow row set to `texels`.
    pub(crate) fn view(&mut self, v: usize, texels: [[f32; 4]; SHADOW_VIEW_TEXELS]) {
        let row = (LIGHT_MAP_SHADOW_ROW * LIGHT_MAP_WIDTH) as usize;
        for (t, texel) in texels.into_iter().enumerate() {
            self.put(row + v * SHADOW_VIEW_TEXELS + t, texel);
        }
        self.views = self.views.max(v + 1);
    }

    /// Texel `i` of the map set to `v`.
    fn put(&mut self, i: usize, v: [f32; 4]) {
        let at = i * TEXEL;
        for (k, c) in v.iter().enumerate() {
            self.bytes[at + k * 4..at + k * 4 + 4].copy_from_slice(&c.to_le_bytes());
        }
    }

    /// The regions of the map the last build wrote, each `(x, y, width,
    /// height, bytes)`: the lights' rows, the clusters' spans, the shadow
    /// views and the rows of entries in use.
    pub(crate) fn regions(&self) -> impl Iterator<Item = (u32, u32, u32, u32, &[u8])> {
        let w = LIGHT_MAP_WIDTH as usize;
        let rows = |first: u32, texels: usize| {
            let (full, rest) = (texels / w, texels % w);
            let row_bytes = w * TEXEL;
            let at = first as usize * row_bytes;
            let whole = (full > 0).then(|| {
                (
                    0,
                    first,
                    w as u32,
                    full as u32,
                    &self.bytes[at..at + full * row_bytes],
                )
            });
            let part = (rest > 0).then(|| {
                let at = at + full * row_bytes;
                (
                    0,
                    first + full as u32,
                    rest as u32,
                    1,
                    &self.bytes[at..at + rest * TEXEL],
                )
            });
            whole.into_iter().chain(part)
        };
        let lit = self.lights > 0;
        let lights = rows(0, if lit { self.lights * LIGHT_TEXELS } else { 0 });
        let spans = rows(
            LIGHT_MAP_CLUSTER_ROW,
            if lit { CLUSTERS.div_ceil(4) } else { 0 },
        );
        let views = rows(LIGHT_MAP_SHADOW_ROW, self.views * SHADOW_VIEW_TEXELS);
        let entries = rows(LIGHT_MAP_ENTRY_ROW, self.entries.div_ceil(8));
        lights.chain(spans).chain(views).chain(entries)
    }
}

/// Every cluster of box `b` (first and last column and row, and the
/// slice).
#[inline]
fn for_each(b: [u8; 5], mut f: impl FnMut(usize)) {
    let slice = usize::from(b[4]) * CLUSTERS_Y;
    for y in b[1]..=b[3] {
        let row = (slice + usize::from(y)) * CLUSTERS_X;
        for x in b[0]..=b[2] {
            f(row + usize::from(x));
        }
    }
}

/// The first and last cluster column and row the box about `c` spanning
/// `across` (two half axes across the view) and `along` (its near and far
/// face's offsets along it) covers through `uniforms`'s view-projection;
/// every one when it reaches the eye's plane, none when it lies off
/// screen.
fn box_tiles(
    uniforms: &FrameUniforms,
    c: Vec3,
    [a, b]: [Vec3; 2],
    along: [Vec3; 2],
) -> Option<[usize; 4]> {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for corner in 0..8 {
        let sign = |bit: u32| if corner & (1 << bit) != 0 { 1.0 } else { -1.0 };
        let p = c + a * sign(0) + b * sign(1) + along[(corner >> 2) as usize];
        let m = &uniforms.cluster_proj;
        let clip: [f32; 4] =
            core::array::from_fn(|i| m[i] * p.x + m[4 + i] * p.y + m[8 + i] * p.z + m[12 + i]);
        if clip[3] <= 1e-4 {
            return Some([0, 0, CLUSTERS_X - 1, CLUSTERS_Y - 1]);
        }
        for k in 0..2 {
            lo[k] = lo[k].min(clip[k] / clip[3]);
            hi[k] = hi[k].max(clip[k] / clip[3]);
        }
    }
    if lo[0] > 1.0 || lo[1] > 1.0 || hi[0] < -1.0 || hi[1] < -1.0 {
        return None;
    }
    let at = |v: f32, n: usize| ((v * 0.5 + 0.5).clamp(0.0, 0.9999) * n as f32) as usize;
    Some([
        at(lo[0], CLUSTERS_X),
        at(lo[1], CLUSTERS_Y),
        at(hi[0], CLUSTERS_X),
        at(hi[1], CLUSTERS_Y),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{Camera, vec3};
    use viso_gpu::scene::{SceneTextures, cluster_entry, cluster_of, cluster_span, light_texel};

    /// The map's bytes read as a texture, through its nearest texel.
    struct Map<'a>(&'a LightMap);

    impl SceneTextures for Map<'_> {
        fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let x = (uv[0] * LIGHT_MAP_WIDTH as f32) as usize;
            let y = (uv[1] * LIGHT_MAP_HEIGHT as f32) as usize;
            let at = (y * LIGHT_MAP_WIDTH as usize + x) * TEXEL;
            core::array::from_fn(|k| {
                f32::from_le_bytes(self.0.bytes[at + k * 4..at + k * 4 + 4].try_into().unwrap())
            })
        }
    }

    fn frame(camera: &Camera) -> FrameUniforms {
        FrameUniforms {
            view_proj: camera.view_proj(1.0).v,
            cluster_proj: camera.view_proj(1.0).v,
            ..FrameUniforms::default()
        }
    }

    #[test]
    fn a_point_finds_the_lights_whose_reach_holds_it_brightest_first() {
        let camera = Camera {
            eye: vec3(0.0, 2.0, 10.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        let mut u = frame(&camera);
        let (right, up, forward) = camera.basis();
        let lights: Vec<Light> = (0..200)
            .map(|k| {
                let x = (k % 20) as f32 - 9.5;
                let z = (k / 20) as f32 * -3.0;
                Light::point(vec3(x, 0.5, z), [1.0; 3], 1.0, 1.5)
            })
            .collect();
        let lit: Vec<(f32, u32)> = (0..200).map(|k| (1.0, k)).collect();
        let mut map = LightMap::default();
        map.build(
            &mut u,
            &lights,
            &lit,
            (camera.eye, [right, up, forward], camera.near),
        );
        assert_eq!(map.lights, 200);
        // Each light shows up in the cluster of a point it reaches, and no
        // cluster lists one that cannot reach the point.
        let tex = Map(&map);
        let mut seen = 0;
        for (k, l) in lights.iter().enumerate().step_by(7) {
            let p = l.position + vec3(0.3, -0.2, 0.4);
            let clip = u.clip(p.to_array());
            if clip[0].abs() > clip[3] || clip[1].abs() > clip[3] {
                continue;
            }
            seen += 1;
            let (first, n) = cluster_span(&u, cluster_of(&u, p.to_array()), &tex);
            let listed: Vec<usize> = (first..first + n)
                .map(|e| cluster_entry(&u, e, &tex))
                .collect();
            assert!(
                listed.contains(&k),
                "light {k} at its own point: {listed:?}"
            );
            assert!(listed.windows(2).all(|w| w[0] < w[1]), "{listed:?}");
            let texel = light_texel(&u, k, 0, &tex);
            assert_eq!(texel[..3], l.position.to_array());
            // Its neighbours a few metres off lie in other columns.
            assert!(n < 40, "{n} lights for one point");
        }
        assert!(seen > 15, "{seen} points in view");
        // Far fewer entries than every light in every cluster.
        assert!(map.entries < 200 * 40, "{}", map.entries);
    }

    #[test]
    fn lights_along_one_line_of_sight_part_by_depth() {
        let camera = Camera {
            eye: vec3(0.0, 0.0, 10.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        let mut u = frame(&camera);
        let (right, up, forward) = camera.basis();
        let lights = [
            Light::point(vec3(0.0, 0.0, 6.0), [1.0; 3], 1.0, 1.0),
            Light::point(vec3(0.0, 0.0, -30.0), [1.0; 3], 1.0, 4.0),
        ];
        let mut map = LightMap::default();
        map.build(
            &mut u,
            &lights,
            &[(1.0, 0), (1.0, 1)],
            (camera.eye, [right, up, forward], camera.near),
        );
        let tex = Map(&map);
        let listed = |p: Vec3| {
            let (first, n) = cluster_span(&u, cluster_of(&u, p.to_array()), &tex);
            (first..first + n)
                .map(|e| cluster_entry(&u, e, &tex))
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(vec3(0.1, 0.0, 6.2)), [0]);
        assert_eq!(listed(vec3(0.1, 0.0, -29.0)), [1]);
        assert_eq!(listed(vec3(0.1, 0.0, -5.0)), [] as [usize; 0]);
    }

    #[test]
    fn crowded_clusters_keep_their_brightest_lights_alike() {
        // Every light over the whole view: each cluster would list them all.
        let camera = Camera::default();
        let mut u = frame(&camera);
        let (right, up, forward) = camera.basis();
        let lights: Vec<Light> = (0..MAX_LIGHTS)
            .map(|k| {
                Light::point(
                    camera.target + vec3(k as f32 * 1e-3, 0.0, 0.0),
                    [1.0; 3],
                    1.0,
                    500.0,
                )
            })
            .collect();
        let lit: Vec<(f32, u32)> = (0..MAX_LIGHTS as u32).map(|k| (1.0, k)).collect();
        let mut map = LightMap::default();
        map.build(
            &mut u,
            &lights,
            &lit,
            (camera.eye, [right, up, forward], camera.near),
        );
        assert!(map.entries <= CLUSTER_ENTRIES);
        let tex = Map(&map);
        let first = cluster_span(&u, 0, &tex);
        let last = cluster_span(&u, CLUSTERS - 1, &tex);
        assert!(first.1 > 0 && first.1 == last.1, "{first:?} {last:?}");
        assert_eq!(cluster_entry(&u, last.0, &tex), 0, "the brightest first");
    }

    #[test]
    fn no_lights_write_no_spans() {
        let camera = Camera::default();
        let mut u = frame(&camera);
        let mut map = LightMap::default();
        map.build(
            &mut u,
            &[],
            &[],
            (camera.eye, [Vec3::X, Vec3::Y, vec3(0.0, 0.0, -1.0)], 0.1),
        );
        assert_eq!(u.light_params[0], 0.0);
        assert_eq!(map.regions().count(), 0);
    }
}
