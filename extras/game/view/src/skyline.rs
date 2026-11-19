//! A static cell's stand-in from afar: one mesh of what its instances look
//! like from above and the side. Their tops are sampled on a grid across
//! the cell's plan (each sample the highest top over it, a round shape's
//! by its curve, and that instance's tint), and the samples meshed
//! greedily: each run of samples of one height and tint a single roof,
//! each step down to a lower neighbour (or, at an empty one, to the
//! sample's own foot) a wall, merged along its row. Streets and courtyards
//! stay open, roofs keep their heights and colours, and a block of a
//! hundred boxes is a few dozen quads.

use viso_ui::scene3d::{SceneMesh, SceneVertex, Shape};

/// An instance as the stand-in sees it: its world box, the shape it
/// draws and its tint.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Footprint {
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    pub shape: Shape,
    pub tint: [f32; 4],
}

/// The most samples along a side of a cell's plan.
pub(crate) const SKYLINE_SIDE: usize = 48;

/// The finest spacing of the samples, in metres.
const FINEST: f32 = 0.5;

/// Heights are kept to a centimetre, so roofs a rounding apart merge.
const STEP: f32 = 0.01;

/// The stand-in of `footprints` within the plan `lo`..`hi`; `None` where
/// none covers a sample.
pub(crate) fn skyline(footprints: &[Footprint], lo: [f32; 3], hi: [f32; 3]) -> Option<SceneMesh> {
    let grid = Grid::sample(footprints, lo, hi);
    let mut mesh = Builder::default();
    grid.roofs(&mut mesh);
    grid.walls(&mut mesh);
    (!mesh.indices.is_empty()).then(|| SceneMesh::new(mesh.vertices, &mesh.colors, &mesh.indices))
}

/// The samples: `nx` × `nz` of them `spacing` apart from `origin` (the
/// plan's low corner), each the top over its centre, the lowest foot of
/// what covers it and the top's tint; `top` is `f32::MIN` where nothing
/// does.
struct Grid {
    origin: [f32; 2],
    spacing: f32,
    nx: usize,
    nz: usize,
    top: Vec<f32>,
    foot: Vec<f32>,
    tint: Vec<[f32; 4]>,
}

impl Grid {
    fn sample(footprints: &[Footprint], lo: [f32; 3], hi: [f32; 3]) -> Grid {
        let (ex, ez) = ((hi[0] - lo[0]).max(0.0), (hi[2] - lo[2]).max(0.0));
        let spacing = (ex.max(ez) / SKYLINE_SIDE as f32).max(FINEST);
        let nx = ((ex / spacing).ceil() as usize).clamp(1, SKYLINE_SIDE);
        let nz = ((ez / spacing).ceil() as usize).clamp(1, SKYLINE_SIDE);
        let mut grid = Grid {
            origin: [lo[0], lo[2]],
            spacing,
            nx,
            nz,
            top: vec![f32::MIN; nx * nz],
            foot: vec![f32::MAX; nx * nz],
            tint: vec![[0.0; 4]; nx * nz],
        };
        for f in footprints {
            grid.cover(f);
        }
        grid
    }

    /// The samples whose centres lie within `a..=b` along an axis whose
    /// first sample's centre is half a spacing past `origin`.
    fn span(&self, origin: f32, a: f32, b: f32, n: usize) -> core::ops::Range<usize> {
        let first = ((a - origin) / self.spacing - 0.5).ceil().max(0.0) as usize;
        let last = ((b - origin) / self.spacing - 0.5).floor();
        if last < 0.0 {
            return 0..0;
        }
        first..((last as usize) + 1).min(n)
    }

    fn cover(&mut self, f: &Footprint) {
        let centre = [(f.lo[0] + f.hi[0]) * 0.5, (f.lo[2] + f.hi[2]) * 0.5];
        let half = [
            ((f.hi[0] - f.lo[0]) * 0.5).max(1e-4),
            ((f.hi[2] - f.lo[2]) * 0.5).max(1e-4),
        ];
        let height = f.hi[1] - f.lo[1];
        let round = matches!(
            f.shape,
            Shape::Sphere | Shape::Capsule | Shape::Cylinder | Shape::Cone
        );
        for j in self.span(self.origin[1], f.lo[2], f.hi[2], self.nz) {
            let z = self.origin[1] + (j as f32 + 0.5) * self.spacing;
            for i in self.span(self.origin[0], f.lo[0], f.hi[0], self.nx) {
                let x = self.origin[0] + (i as f32 + 0.5) * self.spacing;
                let (u, v) = ((x - centre[0]) / half[0], (z - centre[1]) / half[1]);
                let r2 = u * u + v * v;
                if round && r2 > 1.0 {
                    continue;
                }
                let rise = (1.0 - r2.min(1.0)).sqrt();
                let top = match f.shape {
                    Shape::Sphere => f.lo[1] + height * 0.5 * (1.0 + rise),
                    // Its caps a quarter of its height each.
                    Shape::Capsule => f.hi[1] - height * 0.25 * (1.0 - rise),
                    Shape::Cone => f.lo[1] + height * (1.0 - r2.sqrt()),
                    _ => f.hi[1],
                };
                let top = (top / STEP).round() * STEP;
                let k = j * self.nx + i;
                if top > self.top[k] {
                    self.top[k] = top;
                    self.tint[k] = f.tint;
                }
                self.foot[k] = self.foot[k].min(f.lo[1]);
            }
        }
    }

    fn at(&self, i: usize, j: usize) -> Option<(f32, [f32; 4])> {
        let k = j * self.nx + i;
        (self.top[k] > f32::MIN).then(|| (self.top[k], self.tint[k]))
    }

    /// Each run of samples of one top and tint, grown along `x` and then
    /// down `z` while whole rows match, a roof.
    fn roofs(&self, mesh: &mut Builder) {
        let mut done = vec![false; self.nx * self.nz];
        for j in 0..self.nz {
            for i in 0..self.nx {
                let Some(roof) = self.at(i, j).filter(|_| !done[j * self.nx + i]) else {
                    continue;
                };
                let alike =
                    |i: usize, j: usize| !done[j * self.nx + i] && self.at(i, j) == Some(roof);
                let mut w = 1;
                while i + w < self.nx && alike(i + w, j) {
                    w += 1;
                }
                let mut h = 1;
                while j + h < self.nz && (i..i + w).all(|ii| alike(ii, j + h)) {
                    h += 1;
                }
                for jj in j..j + h {
                    for ii in i..i + w {
                        done[jj * self.nx + ii] = true;
                    }
                }
                let (x0, z0) = self.corner(i, j);
                let (x1, z1) = self.corner(i + w, j + h);
                let y = roof.0;
                mesh.quad(
                    [[x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0]],
                    [0.0, 1.0, 0.0],
                    roof.1,
                );
            }
        }
    }

    fn corner(&self, i: usize, j: usize) -> (f32, f32) {
        (
            self.origin[0] + i as f32 * self.spacing,
            self.origin[1] + j as f32 * self.spacing,
        )
    }

    /// Each sample's steps down to its neighbours a wall facing them, from
    /// the neighbour's top (or, beside an empty one, the sample's foot) to
    /// its own; runs of alike walls along a row merged.
    fn walls(&self, mesh: &mut Builder) {
        // Each way: the step to the neighbour, and whether a wall lies
        // along x (facing +z or -z) or along z.
        for (di, dj) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
            let along_x = dj != 0;
            let (lines, cells) = if along_x {
                (self.nz, self.nx)
            } else {
                (self.nx, self.nz)
            };
            for line in 0..lines {
                // A wall's run: where it starts, and its foot, top and tint.
                let mut run: Option<(usize, f32, f32, [f32; 4])> = None;
                for c in 0..=cells {
                    let wall = (c < cells).then(|| {
                        let (i, j) = if along_x { (c, line) } else { (line, c) };
                        let (top, tint) = self.at(i, j)?;
                        let (ni, nj) = (i as i32 + di, j as i32 + dj);
                        let inside = ni >= 0
                            && nj >= 0
                            && (ni as usize) < self.nx
                            && (nj as usize) < self.nz;
                        let below = match inside.then(|| self.at(ni as usize, nj as usize)) {
                            Some(Some((n, _))) => n,
                            _ => self.foot[j * self.nx + i],
                        };
                        (top > below + STEP * 0.5).then_some((below, top, tint))
                    });
                    let wall = wall.flatten();
                    match (run, wall) {
                        (Some((_, f, t, k)), Some((f2, t2, k2)))
                            if f == f2 && t == t2 && k == k2 => {}
                        _ => {
                            if let Some((start, foot, top, tint)) = run.take() {
                                self.wall(mesh, (di, dj), line, start, c, foot, top, tint);
                            }
                            run = wall.map(|(f, t, k)| (c, f, t, k));
                        }
                    }
                }
            }
        }
    }

    /// The wall facing `(di, dj)` beside line `line`'s samples `from..to`,
    /// from `foot` up to `top`.
    #[allow(clippy::too_many_arguments)]
    fn wall(
        &self,
        mesh: &mut Builder,
        (di, dj): (i32, i32),
        line: usize,
        from: usize,
        to: usize,
        foot: f32,
        top: f32,
        tint: [f32; 4],
    ) {
        let normal = [di as f32, 0.0, dj as f32];
        let corners = if dj != 0 {
            // Along x, at the row's near or far edge.
            let z = self.corner(0, line + usize::from(dj > 0)).1;
            let (x0, x1) = (self.corner(from, 0).0, self.corner(to, 0).0);
            [[x0, foot, z], [x1, foot, z], [x1, top, z], [x0, top, z]]
        } else {
            let x = self.corner(line + usize::from(di > 0), 0).0;
            let (z0, z1) = (self.corner(0, from).1, self.corner(0, to).1);
            [[x, foot, z0], [x, foot, z1], [x, top, z1], [x, top, z0]]
        };
        mesh.quad(corners, normal, tint);
    }
}

/// The mesh as it is built.
#[derive(Default)]
struct Builder {
    vertices: Vec<SceneVertex>,
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
}

impl Builder {
    /// The quad of `corners` in turn about its edge, facing `normal`
    /// whichever way they wind.
    fn quad(&mut self, corners: [[f32; 3]; 4], normal: [f32; 3], tint: [f32; 4]) {
        let at = self.vertices.len() as u32;
        let tangent = if normal[1].abs() > 0.5 {
            [1.0, 0.0, 0.0, 1.0]
        } else {
            [-normal[2], 0.0, normal[0], 1.0]
        };
        for p in corners {
            self.vertices.push(SceneVertex {
                position: p,
                normal,
                uv: [p[0] + p[2], p[1]],
                tangent,
            });
            self.colors.push(tint);
        }
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let (e1, e2) = (sub(corners[1], corners[0]), sub(corners[2], corners[0]));
        let cross = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let facing = cross[0] * normal[0] + cross[1] * normal[1] + cross[2] * normal[2];
        if facing >= 0.0 {
            self.indices
                .extend_from_slice(&[at, at + 1, at + 2, at, at + 2, at + 3]);
        } else {
            self.indices
                .extend_from_slice(&[at, at + 2, at + 1, at, at + 3, at + 2]);
        }
    }
}

#[cfg(test)]
mod tests;
