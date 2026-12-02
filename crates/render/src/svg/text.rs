//! An SVG's text shaped by Viso's shaper: the faces come from the host, the
//! glyphs' outlines from the faces themselves.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use viso_svg::tree::PathData;
use viso_svg::{FontQuery, Resources, ShapedGlyph, ShapedText};
use viso_text::{Direction, FontFaceId, GlyphPathCmd, OutlineFace, Shaper, Variations};

/// A face text is shaped in: its file's bytes, its index in a collection,
/// and the instance of a variable face it is read at.
#[derive(Debug, Clone)]
pub struct SvgFace {
    pub bytes: Arc<[u8]>,
    pub index: u32,
    pub variations: Variations,
}

/// An SVG's [`Resources`] whose `<text>` is shaped here, in the faces
/// `faces` finds for a query and a sample of the characters to cover; its
/// other resources are read by `fetch`.
pub struct TextResources<'a> {
    fetch: &'a dyn Fn(&str) -> Option<Vec<u8>>,
    faces: &'a dyn Fn(&FontQuery<'_>, &str) -> Option<SvgFace>,
    shaping: RefCell<Shaping>,
}

/// What shaping keeps between runs: the faces met and the glyph outlines
/// read, each once.
#[derive(Default)]
struct Shaping {
    shaper: Shaper,
    /// The faces met, numbered by their place here.
    faces: Vec<SvgFace>,
    /// Per face, its ascender and descender in em; `None` for one whose
    /// outlines do not read.
    metrics: Vec<Option<(f32, f32)>>,
    /// Per face and glyph, its outline (y down, in em).
    outlines: HashMap<(u32, u16), Arc<PathData>>,
    scratch: Vec<GlyphPathCmd>,
}

impl<'a> TextResources<'a> {
    /// Resources reading files by `fetch` and shaping text in the faces
    /// `faces` finds.
    pub fn new(
        fetch: &'a dyn Fn(&str) -> Option<Vec<u8>>,
        faces: &'a dyn Fn(&FontQuery<'_>, &str) -> Option<SvgFace>,
    ) -> TextResources<'a> {
        TextResources {
            fetch,
            faces,
            shaping: RefCell::new(Shaping::default()),
        }
    }
}

impl Resources for TextResources<'_> {
    fn fetch(&self, href: &str) -> Option<Vec<u8>> {
        (self.fetch)(href)
    }

    fn shape(&self, font: &FontQuery<'_>, text: &str) -> Option<ShapedText> {
        let face = (self.faces)(font, text)?;
        let mut s = self.shaping.borrow_mut();
        let id = match s
            .faces
            .iter()
            .position(|f| Arc::ptr_eq(&f.bytes, &face.bytes) && f.index == face.index)
        {
            Some(id) => id as u32,
            None => {
                let metrics = OutlineFace::parse(&face.bytes, face.index, face.variations)
                    .map(|f| (f.ascent(), f.descent()));
                s.faces.push(face);
                s.metrics.push(metrics);
                s.faces.len() as u32 - 1
            }
        };
        let (ascent, descent) = s.metrics[id as usize]?;
        let face = s.faces[id as usize].clone();
        let run = s.shaper.shape_run(
            FontFaceId(id),
            &face.bytes,
            face.index,
            &face.variations,
            text,
            Direction::LeftToRight,
        )?;
        let outline_face = OutlineFace::parse(&face.bytes, face.index, face.variations)?;
        let mut glyphs = Vec::with_capacity(run.glyphs.len());
        for g in &run.glyphs {
            let key = (id, g.glyph_id.0);
            let outline = match s.outlines.get(&key) {
                Some(o) => o.clone(),
                None => {
                    let mut cmds = std::mem::take(&mut s.scratch);
                    cmds.clear();
                    outline_face.path(g.glyph_id, &mut cmds);
                    let outline = Arc::new(path_of(&cmds));
                    s.scratch = cmds;
                    s.outlines.insert(key, outline.clone());
                    outline
                }
            };
            glyphs.push(ShapedGlyph {
                cluster: g.cluster.0,
                advance: g.x_advance,
                offset: (g.x_offset, -g.y_offset),
                outline,
            });
        }
        Some(ShapedText {
            glyphs,
            ascent,
            descent,
        })
    }
}

/// A glyph's commands (em, y up) as a path, y down.
fn path_of(cmds: &[GlyphPathCmd]) -> PathData {
    let mut p = PathData::new();
    for &c in cmds {
        match c {
            GlyphPathCmd::MoveTo([x, y]) => p.move_to(x, -y),
            GlyphPathCmd::LineTo([x, y]) => p.line_to(x, -y),
            GlyphPathCmd::QuadTo([cx, cy], [x, y]) => p.quad_to(cx, -cy, x, -y),
            GlyphPathCmd::CubicTo([ax, ay], [bx, by], [x, y]) => {
                p.cubic_to(ax, -ay, bx, -by, x, -y)
            }
            GlyphPathCmd::Close => p.close(),
        }
    }
    p
}
