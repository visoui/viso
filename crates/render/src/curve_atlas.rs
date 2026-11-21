//! The curve atlas: each glyph's block of curves
//! ([`viso_gpu::glyph_curves`]) in rows of one data texture, for the
//! curve text lane ([`GlyphLane::Curves`](crate::GlyphLane::Curves)).
//!
//! A block takes whole rows from the first texel of its first row, which is
//! all its quad needs to name it. Rows are handed out in order and come back
//! all at once ([`CurveAtlas::clear`]): a glyph's block is a kilobyte or
//! two, and the lane serves only the few glyphs drawn past every field.

use viso_gpu::glyph_curves;
use viso_gpu::{GpuBackend, TextureDesc, TextureFormat, TextureId};

/// Where a glyph's block lies: its first row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurveBlock {
    pub row: u32,
}

/// The texture the curve lane samples, and its rows in use.
#[derive(Debug)]
pub struct CurveAtlas {
    texture: TextureId,
    width: u32,
    height: u32,
    next_row: u32,
}

impl CurveAtlas {
    /// The texels' format: four bytes holding two 16-bit words, read as they
    /// are stored.
    pub const FORMAT: TextureFormat = TextureFormat::Rgba8Data;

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
        CurveAtlas {
            texture,
            width,
            height,
            next_row: 0,
        }
    }

    pub fn texture(&self) -> TextureId {
        self.texture
    }

    /// The bytes its texture holds on the device.
    pub fn bytes(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * 4
    }

    /// Writes the block of `curves` (in the glyph's box, y down) into the
    /// next free rows; `None` when the atlas has no room for it or a block
    /// cannot hold it.
    pub fn insert<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        curves: &[[[f32; 2]; 3]],
    ) -> Option<CurveBlock> {
        let texels = glyph_curves::encode(curves)?;
        if texels.is_empty() {
            return None;
        }
        let rows = (texels.len() as u32).div_ceil(self.width);
        if self.next_row + rows > self.height {
            return None;
        }
        let row = self.next_row;
        self.next_row += rows;
        let mut bytes = vec![0u8; (rows * self.width * 4) as usize];
        bytes[..texels.len() * 4].copy_from_slice(texels.as_flattened());
        backend.write_texture(self.texture, 0, row, self.width, rows, &bytes);
        Some(CurveBlock { row })
    }

    /// Lets every row go: blocks placed before are no longer named.
    pub fn clear(&mut self) {
        self.next_row = 0;
    }

    /// The share of its rows in use.
    pub fn filled(&self) -> f32 {
        self.next_row as f32 / self.height.max(1) as f32
    }
}
