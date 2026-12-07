//! Text shadows: the soft copies of a node's glyphs its text casts.
//!
//! An outer shadow is the glyphs moved by the offset in the shadow's color,
//! blurred, under the text. An inset one falls inside the glyphs: the glyphs
//! in the shadow's color with the moved, blurred glyphs cut out of them,
//! over the text — an isolated layer the cut cannot reach past. A text casts
//! any number, painted in order. The table is cold: one entry for each node
//! with any, kept in slot order so paint finds a node's in a binary search
//! and a tree with none checks an empty table.

use crate::component::NodeStore;
use crate::content::Content;
use crate::layout::Vec2;
use crate::node::NodeId;
use viso_render::{Blend, GlyphRunDraw, ImageDraw, LayerClip, Primitive, Rect, Rgba, SamplerDesc};

/// A soft copy of a text's glyphs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadow {
    pub color: Rgba,
    /// How far it falls from the glyphs.
    pub offset: Vec2,
    /// How far its edge fades, as CSS's blur radius: twice the Gaussian's
    /// standard deviation.
    pub blur: f32,
    /// Whether it falls inside the glyphs rather than under them.
    pub inset: bool,
}

/// The nodes whose text casts shadows, in slot order.
#[derive(Debug, Default)]
pub(crate) struct TextShadows {
    entries: Vec<(u32, Box<[TextShadow]>)>,
}

impl TextShadows {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Forgets the slot `index`, freed or reused.
    pub(crate) fn forget(&mut self, index: u32) {
        if let Ok(at) = self.find(index) {
            self.entries.remove(at);
        }
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }

    #[inline]
    pub(crate) fn get(&self, index: u32) -> &[TextShadow] {
        if self.entries.is_empty() {
            return &[];
        }
        self.find(index).map_or(&[], |at| &self.entries[at].1)
    }
}

impl NodeStore {
    /// The shadows node `id`'s text casts, in paint order.
    pub fn text_shadows(&self, id: NodeId) -> &[TextShadow] {
        self.text_shadows.get(id.index())
    }

    /// Makes node `id`'s text cast `shadows`, painted in order: the outer ones
    /// under it, the inset ones over it. A change repaints it. A live-guarded
    /// write — a stale handle is a no-op.
    pub fn set_text_shadows(&mut self, id: NodeId, shadows: &[TextShadow]) {
        if !self.arena().is_live(id) || self.text_shadows(id) == shadows {
            return;
        }
        let index = id.index();
        let found = self.text_shadows.find(index);
        let table = &mut self.text_shadows.entries;
        match (found, shadows.is_empty()) {
            (Ok(at), false) => table[at].1 = shadows.into(),
            (Ok(at), true) => {
                table.remove(at);
            }
            (Err(at), false) => table.insert(at, (index, shadows.into())),
            (Err(_), true) => {}
        }
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }
}

/// The color a cut is drawn in: only its coverage counts.
const OPAQUE: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

/// Below this standard deviation a blur is not seen: the shadow is a sharp
/// copy, drawn without a layer.
const SHARP_SIGMA: f32 = 0.5;

/// The `shadows` of `content` (a text) at `world` that fall on the side
/// `inset` says, in order: the outer ones before the text paints, the inset
/// ones after.
#[cold]
pub(crate) fn paint_text_shadows(
    content: &Content,
    world: Rect,
    shadows: &[TextShadow],
    inset: bool,
    out: &mut Vec<Primitive>,
) {
    let Content::Text {
        glyphs,
        atlas,
        lane,
        color_glyphs,
        color_atlas,
        ..
    } = content
    else {
        return;
    };
    let run = |offset: Vec2, color: Rgba| {
        Primitive::GlyphRun(GlyphRunDraw {
            glyphs: glyphs.clone(),
            origin: viso_render::Point::new(world.x + offset.x, world.y + offset.y),
            atlas: *atlas,
            color,
            lane: *lane,
        })
    };
    // An outlined text casts the outline's shadow: it holds the glyphs and
    // the color glyphs both.
    let outline = match content {
        Content::Text { ink: Some(ink), .. } => ink.outline.as_ref(),
        _ => None,
    };
    // How far past the glyphs what casts the shadow reaches.
    let past = outline.map_or(0.0, |outline| outline.width + 1.0);
    let cast = |offset: Vec2, color: Rgba| match outline {
        Some(outline) => Primitive::GlyphRun(GlyphRunDraw {
            glyphs: outline.glyphs.clone(),
            origin: viso_render::Point::new(world.x + offset.x, world.y + offset.y),
            atlas: outline.atlas,
            color,
            lane: viso_render::GlyphLane::CoverageA8,
        }),
        None => run(offset, color),
    };
    for shadow in shadows.iter().filter(|s| s.inset == inset) {
        let sigma = (shadow.blur * 0.5).max(0.0);
        let reach = 3.0 * sigma + shadow.offset.x.abs().max(shadow.offset.y.abs()) + 1.0 + past;
        let clip = Rect::new(
            world.x - reach,
            world.y - reach,
            world.w + 2.0 * reach,
            world.h + 2.0 * reach,
        );
        let blurred = sigma >= SHARP_SIGMA;
        if !shadow.inset {
            // An outline's glyphs overlap their neighbours: a translucent
            // shadow of them draws opaque in a layer that fades it as one.
            let fade = outline.is_some() && shadow.color.a < 1.0;
            let (color, opacity) = match fade {
                true => (
                    Rgba {
                        a: 1.0,
                        ..shadow.color
                    },
                    shadow.color.a,
                ),
                false => (shadow.color, 1.0),
            };
            let layered = blurred || fade;
            if layered {
                let blur = if blurred { sigma } else { 0.0 };
                out.push(layer(clip, blur, opacity));
            }
            out.push(cast(shadow.offset, color));
            // A color glyph's shadow is its own silhouette in the color.
            if let Some(color_atlas) = color_atlas.as_ref().filter(|_| outline.is_none()) {
                for g in color_glyphs {
                    let rect = shifted(g.rect, world, shadow.offset);
                    out.push(Primitive::Image(ImageDraw {
                        rect,
                        uv: g.uv,
                        tint: shadow.color,
                        texture: *color_atlas,
                        sampler: SamplerDesc::LINEAR_CLAMP,
                        mask: None,
                        turn: g.turn,
                        recolor: false,
                    }));
                }
            }
            if layered {
                out.push(Primitive::LayerEnd);
            }
            continue;
        }
        // The glyphs in the shadow's color, the moved glyphs' blur cut out.
        out.push(layer(clip, 0.0, 1.0));
        out.push(Primitive::Isolate);
        out.push(run(Vec2::new(0.0, 0.0), shadow.color));
        out.push(layer(clip, sigma, 1.0));
        out.push(Primitive::Blend(Blend::DstOut));
        out.push(run(shadow.offset, OPAQUE));
        out.push(Primitive::LayerEnd);
        out.push(Primitive::LayerEnd);
    }
}

fn layer(clip: Rect, blur_sigma: f32, opacity: f32) -> Primitive {
    Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma,
        backdrop_sigma: 0.0,
    })
}

fn shifted(rect: Rect, world: Rect, offset: Vec2) -> Rect {
    Rect::new(
        rect.x + world.x + offset.x,
        rect.y + world.y + offset.y,
        rect.w,
        rect.h,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};
    use crate::layout::Sizing;
    use crate::style::BoxStyle;
    use viso_render::{GlyphInstanceData, TextureId};

    const INK: Rgba = Rgba {
        r: 0.1,
        g: 0.1,
        b: 0.1,
        a: 1.0,
    };
    const SHADE: Rgba = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.5,
    };

    fn painted(shadows: &[TextShadow]) -> (Vec<Primitive>, Rect) {
        painted_with(shadows, None, 1.0)
    }

    const AMBER: Rgba = Rgba {
        r: 1.0,
        g: 0.55,
        b: 0.1,
        a: 1.0,
    };

    /// The text's glyph grown 2 dp and a pixel of rim each side, from atlas 9.
    fn outline() -> crate::content::OutlineRun {
        crate::content::OutlineRun {
            glyphs: vec![GlyphInstanceData {
                rect: Rect::new(-1.0, 0.0, 14.0, 16.0),
                uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                turn: 0.0,
                grow: 0.0,
            }]
            .into(),
            atlas: TextureId::new(9),
            color: AMBER,
            width: 2.0,
        }
    }

    /// The label casting `shadows`, outlined by `outline`, at `opacity`.
    fn painted_with(
        shadows: &[TextShadow],
        outline: Option<crate::content::OutlineRun>,
        opacity: f32,
    ) -> (Vec<Primitive>, Rect) {
        let mut store = NodeStore::new();
        let label = {
            let mut cx = BuildCx::new(&mut store);
            cx.leaf(LeafStyle {
                size: Sizing::fixed(80.0, 20.0),
                style: BoxStyle::NONE,
            })
            .id()
        };
        store.set_content_payload(
            label,
            Content::Text {
                ink: outline.map(|outline| {
                    Box::new(crate::content::TextInk {
                        outline: Some(outline),
                        ..Default::default()
                    })
                }),
                glyphs: vec![GlyphInstanceData {
                    rect: Rect::new(2.0, 3.0, 8.0, 10.0),
                    uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                    turn: 0.0,
                    grow: 0.0,
                }]
                .into(),
                atlas: TextureId::new(7),
                lane: viso_render::GlyphLane::CoverageA8,
                color_glyphs: Vec::new(),
                color_atlas: None,
                color: INK,
                natural: Vec2 { x: 80.0, y: 20.0 },
                baseline: 16.0,
                shaped_at_width: None,
                width_use: crate::WidthUse::Ignored,
                min_content: 80.0,
                max_content: 80.0,
            },
        );
        store.set_text_shadows(label, shadows);
        store.set_opacity(label, opacity);
        assert_eq!(store.text_shadows(label), shadows);
        store.layout(label, Rect::new(10.0, 20.0, 80.0, 20.0), &mut Vec::new());
        let mut out = Vec::new();
        crate::paint::paint_tree(&store, label, &mut out);
        (out, store.world(label))
    }

    fn runs(out: &[Primitive]) -> Vec<(Rgba, f32)> {
        out.iter()
            .filter_map(|p| match p {
                Primitive::GlyphRun(r) => Some((r.color, r.placed(0).unwrap().rect.x)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_outline_paints_under_the_glyphs_and_casts_their_shadow() {
        let shadow = TextShadow {
            color: SHADE,
            offset: Vec2::new(1.0, 2.0),
            blur: 0.0,
            inset: false,
        };
        let (out, world) = painted_with(&[shadow], Some(outline()), 1.0);
        // The outline's glyphs overlap: its translucent shadow draws opaque,
        // faded as one by a layer.
        let opaque = Rgba { a: 1.0, ..SHADE };
        assert_eq!(
            runs(&out),
            [
                (opaque, world.x + 0.0),
                (AMBER, world.x - 1.0),
                (INK, world.x + 2.0)
            ]
        );
        let Primitive::Layer(fade) = &out[0] else {
            panic!("a layer: {out:?}");
        };
        assert_eq!((fade.opacity, fade.blur_sigma), (0.5, 0.0));
        assert!(matches!(out[2], Primitive::LayerEnd));
        let atlases: Vec<TextureId> = (out.iter())
            .filter_map(|p| match p {
                Primitive::GlyphRun(r) => Some(r.atlas),
                _ => None,
            })
            .collect();
        let (outline, own) = (TextureId::new(9), TextureId::new(7));
        assert_eq!(
            atlases,
            [outline, outline, own],
            "the shadow is the outline's"
        );
    }

    #[test]
    fn a_translucent_outline_fades_as_one() {
        let half = crate::content::OutlineRun {
            color: Rgba { a: 0.5, ..AMBER },
            ..outline()
        };
        let (out, world) = painted_with(&[], Some(half), 1.0);
        let [
            Primitive::Layer(fade),
            Primitive::GlyphRun(run),
            Primitive::LayerEnd,
            Primitive::GlyphRun(_),
        ] = &out[..]
        else {
            panic!("the outline in a layer, then the glyphs: {out:?}");
        };
        assert_eq!(fade.opacity, 0.5);
        assert_eq!(run.color, AMBER);
        assert_eq!(fade.clip, Rect::new(world.x - 1.0, world.y, 14.0, 16.0));
    }

    #[test]
    fn a_fading_outlined_text_holds_its_outline_in_its_layer() {
        let (out, world) = painted_with(&[], Some(outline()), 0.5);
        let Some(Primitive::Layer(layer)) = out.first() else {
            panic!("a fade: {out:?}");
        };
        assert_eq!(layer.opacity, 0.5);
        // Past the box by the outline's width and its rim.
        assert_eq!(layer.clip, world.inflate(3.0));
        let (plain, _) = painted_with(&[], None, 0.5);
        let Some(Primitive::Layer(bare)) = plain.first() else {
            panic!("a fade");
        };
        assert_eq!(bare.clip, world);
    }

    #[test]
    fn a_sharp_outer_shadow_is_a_moved_copy_under_the_text() {
        let shadow = TextShadow {
            color: SHADE,
            offset: Vec2::new(1.0, 2.0),
            blur: 0.0,
            inset: false,
        };
        let (out, world) = painted(&[shadow]);
        assert!(
            !out.iter().any(|p| matches!(p, Primitive::Layer(_))),
            "{out:?}"
        );
        assert_eq!(runs(&out), [(SHADE, world.x + 3.0), (INK, world.x + 2.0)]);
    }

    #[test]
    fn a_soft_shadow_blurs_in_a_layer_and_an_inset_one_cuts_inside_the_glyphs() {
        let outer = TextShadow {
            color: SHADE,
            offset: Vec2::new(0.0, 2.0),
            blur: 4.0,
            inset: false,
        };
        let inner = TextShadow {
            inset: true,
            ..outer
        };
        let (out, world) = painted(&[outer, inner]);
        let layers: Vec<(f32, f32)> = out
            .iter()
            .filter_map(|p| match p {
                Primitive::Layer(l) => Some((l.blur_sigma, l.opacity)),
                _ => None,
            })
            .collect();
        // The outer blur, then the inset's isolated group and its blurred cut.
        assert_eq!(layers, [(2.0, 1.0), (0.0, 1.0), (2.0, 1.0)]);
        assert_eq!(
            runs(&out),
            [
                (SHADE, world.x + 2.0),
                (INK, world.x + 2.0),
                (SHADE, world.x + 2.0),
                (OPAQUE, world.x + 2.0),
            ]
        );
        let at = out.iter().position(|p| matches!(p, Primitive::Isolate));
        assert!(at.is_some_and(|at| matches!(out[at - 1], Primitive::Layer(_))));
        assert!(
            out.iter()
                .any(|p| matches!(p, Primitive::Blend(Blend::DstOut)))
        );
    }
}
