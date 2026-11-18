//! Where point and spot lights' shadow views lie in the shadow atlas: the
//! room below the cascades, two cascade tiles wide and one down, cut into
//! cells a sixteenth of a cascade's edge, each view a square tile a half
//! to a sixteenth of a cascade's edge. A light keeps its tiles from fill to
//! fill while its size holds, so a view whose light and casters stand
//! still is drawn once and kept.

use viso_gpu::scene::SHADOW_CASCADES;

/// The room's cells across and down.
const CELLS_X: usize = 32;
const CELLS_Y: usize = 16;

/// The tile sizes, as how many times a cascade's edge halves: a half down
/// to a sixteenth.
const LEAST_LEVEL: u8 = 1;
const MOST_LEVEL: u8 = 4;

/// How far past the halving a light's tile stands at a light's wanted size
/// must move before it takes another size.
const HOLD: f32 = 0.75;

/// A casting light a fill wants shadow views of.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Want {
    /// The light, by its index in the frame.
    pub light: u32,
    /// Its views: one for a spot, six for a point light.
    pub faces: u8,
    /// How many times a cascade's edge its tiles would halve to, unrounded.
    pub level: f32,
}

/// A light's tiles: their size, and each view's cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placed {
    pub light: u32,
    pub faces: u8,
    pub level: u8,
    pub cells: [[u8; 2]; 6],
}

impl Placed {
    /// View `face`'s tile in an atlas of cascade tiles `tile` texels across:
    /// its least corner and its edge, in texels.
    pub(crate) fn rect(&self, face: usize, tile: u32) -> [u32; 4] {
        let cell = tile / CELLS_Y as u32;
        let [x, y] = self.cells[face].map(u32::from);
        let size = tile >> self.level;
        let below = tile * (SHADOW_CASCADES as u32 / 2);
        [x * cell, below + y * cell, size, size]
    }
}

/// The room's tiles: where each light's were placed by the last fill.
#[derive(Debug, Default)]
pub(crate) struct LocalAtlas {
    placed: Vec<Placed>,
    next: Vec<Placed>,
    held: Vec<(Want, u8, bool)>,
    /// Each row of cells, a bit to a cell, set where a tile is.
    occupied: [u32; CELLS_Y],
    /// The views the atlas holds as last drawn, and the views the last fill
    /// would leave it holding once drawn, each by what it saw.
    pub drawn: Vec<u64>,
    pub pending: Vec<u64>,
}

impl LocalAtlas {
    /// Every light of `wants`, the most important first, given tiles while
    /// they fit, at most `budget` views in all: each keeps its last size
    /// until its wanted size has moved past it, and its last cells where
    /// that size holds. A light that does not fit at its size takes the
    /// next smaller; at none, no tiles.
    pub(crate) fn place(&mut self, wants: &[Want], budget: usize) -> &[Placed] {
        self.next.clear();
        self.held.clear();
        self.occupied = [0; CELLS_Y];
        for w in wants {
            let had = self
                .placed
                .iter()
                .find(|p| p.light == w.light && p.faces == w.faces);
            let level = match had {
                Some(p) if (w.level - f32::from(p.level)).abs() < HOLD => p.level,
                _ => w
                    .level
                    .round()
                    .clamp(f32::from(LEAST_LEVEL), f32::from(MOST_LEVEL))
                    as u8,
            };
            self.held.push((*w, level, false));
        }
        let mut views = 0usize;
        // Where they were, at the size they had.
        for k in 0..self.held.len() {
            let (w, level, _) = self.held[k];
            let Some(&had) = self
                .placed
                .iter()
                .find(|p| p.light == w.light && p.faces == w.faces && p.level == level)
            else {
                continue;
            };
            let faces = usize::from(w.faces);
            if views + faces > budget || had.cells[..faces].iter().any(|&c| !self.free(c, level)) {
                continue;
            }
            for &c in &had.cells[..faces] {
                self.mark(c, level, true);
            }
            views += faces;
            self.next.push(had);
            self.held[k].2 = true;
        }
        // The rest where they fit, at their size or smaller.
        for k in 0..self.held.len() {
            let (w, level, kept) = self.held[k];
            let faces = usize::from(w.faces);
            if kept || views + faces > budget {
                continue;
            }
            for level in level..=MOST_LEVEL {
                let mut cells = [[0u8; 2]; 6];
                let mut found = 0;
                while found < faces {
                    let Some(c) = self.find(level) else { break };
                    self.mark(c, level, true);
                    cells[found] = c;
                    found += 1;
                }
                if found == faces {
                    views += faces;
                    self.next.push(Placed {
                        light: w.light,
                        faces: w.faces,
                        level,
                        cells,
                    });
                    break;
                }
                for &c in &cells[..found] {
                    self.mark(c, level, false);
                }
            }
        }
        core::mem::swap(&mut self.placed, &mut self.next);
        &self.placed
    }

    /// The cells a tile of `level` with its least cell `c` covers.
    fn span(c: [u8; 2], level: u8) -> (usize, usize, usize) {
        let n = CELLS_Y >> level;
        (usize::from(c[0]), usize::from(c[1]), n)
    }

    fn free(&self, c: [u8; 2], level: u8) -> bool {
        let (x, y, n) = Self::span(c, level);
        let mask = ((1u32 << n) - 1) << x;
        x + n <= CELLS_X
            && y + n <= CELLS_Y
            && self.occupied[y..y + n].iter().all(|r| r & mask == 0)
    }

    fn mark(&mut self, c: [u8; 2], level: u8, on: bool) {
        let (x, y, n) = Self::span(c, level);
        let mask = ((1u32 << n) - 1) << x;
        for r in &mut self.occupied[y..y + n] {
            if on {
                *r |= mask;
            } else {
                *r &= !mask;
            }
        }
    }

    /// The first free place for a tile of `level`, row by row, on its own
    /// size's grid.
    fn find(&self, level: u8) -> Option<[u8; 2]> {
        let n = CELLS_Y >> level;
        (0..CELLS_Y).step_by(n).find_map(|y| {
            (0..CELLS_X)
                .step_by(n)
                .map(|x| [x as u8, y as u8])
                .find(|&c| self.free(c, level))
        })
    }
}

/// `h` with `word` mixed in.
#[inline]
pub(crate) fn mix(h: u64, word: u32) -> u64 {
    (h ^ u64::from(word)).wrapping_mul(0x0000_0100_0000_01b3)
}

/// What a hash of what a view sees starts from.
pub(crate) const SEEN: u64 = 0xcbf2_9ce4_8422_2325;

#[cfg(test)]
mod tests {
    use super::*;

    fn want(light: u32, faces: u8, level: f32) -> Want {
        Want {
            light,
            faces,
            level,
        }
    }

    #[test]
    fn tiles_never_overlap_and_a_light_too_many_goes_without() {
        let mut atlas = LocalAtlas::default();
        // A point light at half a cascade's edge takes six of the room's
        // eight such tiles; the next fits only a size down, the third two.
        let wants: Vec<Want> = (0..3).map(|k| want(k, 6, 1.0)).collect();
        let placed = atlas.place(&wants, 32).to_vec();
        let levels: Vec<u8> = placed.iter().map(|p| p.level).collect();
        assert_eq!(levels, [1, 2, 3]);
        let mut seen = vec![[false; 128]; 64];
        for p in &placed {
            for f in 0..usize::from(p.faces) {
                let [x, y, s, _] = p.rect(f, 64);
                assert!(
                    x + s <= 128 && y >= 128 && y + s <= 192,
                    "{:?}",
                    p.rect(f, 64)
                );
                for j in y - 128..y - 128 + s {
                    for i in x..x + s {
                        assert!(!seen[j as usize][i as usize], "overlap at {i}, {j}");
                        seen[j as usize][i as usize] = true;
                    }
                }
            }
        }
        // Past the budget, a light goes without.
        let placed = atlas.place(&wants, 12);
        assert_eq!(placed.len(), 2);
    }

    #[test]
    fn a_light_keeps_its_tiles_and_its_size_within_the_hold() {
        let mut atlas = LocalAtlas::default();
        let first = atlas
            .place(&[want(7, 1, 2.0), want(3, 6, 2.0)], 32)
            .to_vec();
        // A little nearer and a little farther: the same tiles.
        let again = atlas
            .place(&[want(3, 6, 1.6), want(7, 1, 2.6)], 32)
            .to_vec();
        for p in &first {
            assert!(again.contains(p), "{p:?} moved: {again:?}");
        }
        // Far past the hold, a smaller tile.
        let far = atlas.place(&[want(3, 6, 1.6), want(7, 1, 3.0)], 32);
        assert_eq!(far.iter().find(|p| p.light == 7).unwrap().level, 3);
    }
}
