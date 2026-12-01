//! The curve atlas: each glyph's block of curves
//! ([`viso_gpu::glyph_curves`]) in rows of one data texture, for the
//! curve text lane ([`GlyphLane::Curves`](crate::GlyphLane::Curves)).
//!
//! A block takes whole rows from the first texel of its first row, which is
//! all its quad needs to name it. The rows are cut into pages, and a block
//! never crosses one: each page hands its rows out in order and is reclaimed
//! whole, the one drawn longest ago first, when no page has room left. A page
//! drawn this frame or the one before is never reclaimed, so a glyph on
//! screen keeps its block.

use core::ops::Range;

use viso_gpu::glyph_curves;
use viso_gpu::{GpuBackend, TextureDesc, TextureFormat, TextureId};

/// Where a glyph's block lies: its first row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurveBlock {
    pub row: u32,
}

/// A block written, and the rows of the page reclaimed to make room for it:
/// every block placed in them before is no longer named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurvePlaced {
    pub block: CurveBlock,
    pub reclaimed: Option<Range<u32>>,
}

/// One page of rows: how many it has handed out, and the frame it was last
/// drawn from.
#[derive(Debug, Clone, Copy, Default)]
struct Page {
    used: u32,
    drawn: u64,
}

/// The texture the curve lane samples, and its pages of rows.
#[derive(Debug)]
pub struct CurveAtlas {
    texture: TextureId,
    width: u32,
    height: u32,
    /// The rows of one page.
    page_rows: u32,
    pages: Vec<Page>,
    /// The frame drawing now, counted from one so a page never drawn is the
    /// oldest.
    frame: u64,
}

impl CurveAtlas {
    /// The texels' format: four bytes holding two 16-bit words, read as they
    /// are stored.
    pub const FORMAT: TextureFormat = TextureFormat::Rgba8Data;

    /// How many pages the rows are cut into.
    pub const PAGES: u32 = 16;

    /// An atlas `width` texels wide and `height` rows tall, its texture made
    /// on `backend`.
    pub fn new<B: GpuBackend>(backend: &mut B, width: u32, height: u32) -> CurveAtlas {
        let texture = backend.create_texture(&TextureDesc {
            width,
            height,
            format: Self::FORMAT,
            render_target: false,
            label: "ui-glyph-curves",
        });
        let page_rows = (height / Self::PAGES).max(1);
        CurveAtlas {
            texture,
            width,
            height,
            page_rows,
            pages: vec![Page::default(); (height / page_rows) as usize],
            frame: 1,
        }
    }

    pub fn texture(&self) -> TextureId {
        self.texture
    }

    /// The bytes its texture holds on the device.
    pub fn bytes(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * 4
    }

    /// The page the block at `row` lies on.
    pub fn page_of(&self, row: u32) -> usize {
        (row / self.page_rows) as usize
    }

    /// Tells the atlas page `page` is drawn from this frame.
    #[inline]
    pub fn touch_page(&mut self, page: usize) {
        if let Some(page) = self.pages.get_mut(page) {
            page.drawn = self.frame;
        }
    }

    /// Ends the frame: the pages drawn in it start to age.
    pub fn advance(&mut self) {
        self.frame += 1;
    }

    /// Writes the block of `curves` (in the glyph's box, y down) into a
    /// page's next free rows, reclaiming the page drawn longest ago when none
    /// has room. `None` when a block cannot hold the curves, it is taller
    /// than a page, or every page with no room was drawn this frame or the
    /// one before.
    pub fn insert<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        curves: &[[[f32; 2]; 3]],
    ) -> Option<CurvePlaced> {
        let texels = glyph_curves::encode(curves)?;
        if texels.is_empty() {
            return None;
        }
        let rows = (texels.len() as u32).div_ceil(self.width);
        if rows > self.page_rows {
            return None;
        }
        let (page, reclaimed) =
            match (self.pages.iter()).position(|page| page.used + rows <= self.page_rows) {
                Some(page) => (page, None),
                None => {
                    let recent = self.frame.saturating_sub(1);
                    let (page, _) = (self.pages.iter().enumerate())
                        .filter(|(_, page)| page.drawn < recent)
                        .min_by_key(|(_, page)| page.drawn)?;
                    self.pages[page].used = 0;
                    let first = page as u32 * self.page_rows;
                    (page, Some(first..first + self.page_rows))
                }
            };
        let row = page as u32 * self.page_rows + self.pages[page].used;
        self.pages[page].used += rows;
        // A block placed is drawn the frame it lands in.
        self.pages[page].drawn = self.frame;
        let mut bytes = vec![0u8; (rows * self.width * 4) as usize];
        bytes[..texels.len() * 4].copy_from_slice(texels.as_flattened());
        backend.write_texture(self.texture, 0, row, self.width, rows, &bytes);
        Some(CurvePlaced {
            block: CurveBlock { row },
            reclaimed,
        })
    }

    /// Lets every row go: blocks placed before are no longer named.
    pub fn clear(&mut self) {
        for page in &mut self.pages {
            page.used = 0;
        }
    }

    /// The share of its rows in use.
    pub fn filled(&self) -> f32 {
        let used: u32 = self.pages.iter().map(|page| page.used).sum();
        used as f32 / self.height.max(1) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_gpu::CpuRaster;

    /// A square's four lines, its block one row of a 64-texel-wide atlas.
    const SQUARE: [[[f32; 2]; 3]; 4] = [
        [[0.0, 0.0], [0.5, 0.0], [1.0, 0.0]],
        [[1.0, 0.0], [1.0, 0.5], [1.0, 1.0]],
        [[1.0, 1.0], [0.5, 1.0], [0.0, 1.0]],
        [[0.0, 1.0], [0.0, 0.5], [0.0, 0.0]],
    ];

    /// An atlas of pages one block tall.
    fn atlas(gpu: &mut CpuRaster) -> CurveAtlas {
        let rows = glyph_curves::encode(&SQUARE).unwrap().len().div_ceil(64) as u32;
        CurveAtlas::new(gpu, 64, rows * CurveAtlas::PAGES)
    }

    #[test]
    fn a_full_atlas_reclaims_the_page_drawn_longest_ago() {
        let mut gpu = CpuRaster::new();
        let mut atlas = atlas(&mut gpu);
        let mut rows = Vec::new();
        for _ in 0..CurveAtlas::PAGES {
            let placed = atlas.insert(&mut gpu, &SQUARE).unwrap();
            assert_eq!(placed.reclaimed, None);
            rows.push(placed.block.row);
            atlas.advance();
            atlas.advance();
        }
        assert_eq!(atlas.filled(), 1.0);
        // Page 0 was placed first and page 1 drawn since: page 1 stays.
        atlas.touch_page(atlas.page_of(rows[1]));
        atlas.advance();
        atlas.advance();
        let placed = atlas.insert(&mut gpu, &SQUARE).unwrap();
        assert_eq!(placed.block.row, rows[0]);
        let page = atlas.page_of(rows[0]) as u32 * atlas.page_rows;
        assert_eq!(placed.reclaimed, Some(page..page + atlas.page_rows));
        // Then page 2, the next oldest: page 1 was drawn after it.
        let placed = atlas.insert(&mut gpu, &SQUARE).unwrap();
        assert_eq!(placed.block.row, rows[2]);
    }

    #[test]
    fn a_page_drawn_this_frame_or_the_last_is_never_reclaimed() {
        let mut gpu = CpuRaster::new();
        let mut atlas = atlas(&mut gpu);
        for _ in 0..CurveAtlas::PAGES {
            atlas.insert(&mut gpu, &SQUARE).unwrap();
        }
        // Every page landed this frame.
        assert_eq!(atlas.insert(&mut gpu, &SQUARE), None);
        atlas.advance();
        assert_eq!(
            atlas.insert(&mut gpu, &SQUARE),
            None,
            "drawn the frame before"
        );
        atlas.advance();
        assert!(atlas.insert(&mut gpu, &SQUARE).unwrap().reclaimed.is_some());
    }
}
