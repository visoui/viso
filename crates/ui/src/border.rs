//! A box's border beyond its one width and one color: how its line runs,
//! where it lies against the edge, each side's own width and color, how
//! far its dashes have moved, and a gradient painting it.
//!
//! A box with none draws its [`Border`] as part of its box, the fast path
//! every box takes; a look is for the boxes that ask for more. The table is
//! cold: one entry for each node with a look, kept in slot order so paint
//! finds a node's in a binary search and a tree with none checks an empty
//! table.

use crate::background::FillLayer;
use crate::component::NodeStore;
use crate::layout::Inset;
use crate::node::NodeId;
use crate::theme::Palette;
use std::sync::Arc;
use viso_render::{
    Border, BorderAlign, BorderStyle, BoxBorder, Corners, ExtendMode, GradientPaint,
    InterpolationSpace, Primitive, Rect, Rgba,
};

/// What a box's border draws beyond its [`Border`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BorderLook {
    /// How its line runs: unbroken, in dashes or in dots.
    pub style: BorderStyle,
    /// Where it lies against the box's edge.
    pub align: BorderAlign,
    /// Each side's own width, in dp; `None` gives every side the border's.
    pub widths: Option<Inset>,
    /// Each side's own color, top, right, bottom, left; `None` gives every
    /// side the border's.
    pub colors: Option<[Rgba; 4]>,
    /// The dash and gap lengths, in dp, fitted to each side; for dots their
    /// sum spaces them. `None` takes the style's.
    pub dash: Option<[f32; 2]>,
    /// How far the dashes have moved clockwise, in dp.
    pub phase: f32,
    /// A gradient layer painting it, laid over the box as a background's
    /// would be, in place of its colors; a layer that is not a gradient
    /// paints nothing different.
    pub paint: Option<FillLayer>,
}

impl BorderLook {
    /// Whether it draws nothing a plain border does not.
    pub fn is_plain(&self) -> bool {
        *self == BorderLook::default()
    }

    /// The border it draws round `world` with corners `corners`, `border`
    /// giving the sides with none of their own their width and color, its
    /// theme colors in `palette`.
    pub(crate) fn primitive(
        &self,
        palette: &Palette,
        border: Border,
        world: Rect,
        corners: Corners,
    ) -> Primitive {
        let w = border.width;
        let widths = self.widths.unwrap_or(Inset {
            left: w,
            top: w,
            right: w,
            bottom: w,
        });
        let colors = self
            .colors
            .unwrap_or([border.color; 4])
            .map(|c| palette.resolve(c));
        let paint = self
            .paint
            .as_ref()
            .and_then(|layer| layer.gradient_line(world))
            .filter(|(.., stops)| !stops.is_empty())
            .map(|(kind, p0, p1, stops)| {
                let mut stops = stops.to_vec();
                for stop in &mut stops {
                    stop.color = palette.resolve(stop.color);
                }
                Arc::new(GradientPaint {
                    kind,
                    extend: ExtendMode::Clamp,
                    p0,
                    p1,
                    stops,
                    interp: InterpolationSpace::LinearRgb,
                    radial: None,
                })
            });
        Primitive::Border(Box::new(BoxBorder {
            rect: world,
            radius: corners,
            widths: viso_math::Insets {
                top: widths.top,
                right: widths.right,
                bottom: widths.bottom,
                left: widths.left,
            },
            colors,
            style: self.style,
            align: self.align,
            dash: self.dash,
            phase: self.phase,
            paint,
        }))
    }

    /// The box at `world` grown by as much of each side's width as lies
    /// past its edge, `border` giving the sides with none of their own
    /// their width: where the border reaches.
    pub(crate) fn outer(&self, border: Border, world: Rect) -> Rect {
        let w = border.width.max(0.0);
        let widths = self.widths.unwrap_or(Inset {
            left: w,
            top: w,
            right: w,
            bottom: w,
        });
        let share = match self.align {
            BorderAlign::Inside => return world,
            BorderAlign::Center => 0.5,
            BorderAlign::Outside => 1.0,
        };
        let out = |v: f32| v.max(0.0) * share;
        Rect::new(
            world.x - out(widths.left),
            world.y - out(widths.top),
            world.w + out(widths.left) + out(widths.right),
            world.h + out(widths.top) + out(widths.bottom),
        )
    }

    /// How far in from each edge of the box the border reaches, `border`
    /// giving the sides with none of their own their width: what an inset
    /// shadow lies within.
    pub(crate) fn inside(&self, border: Border) -> Inset {
        let w = border.width.max(0.0);
        let widths = self.widths.unwrap_or(Inset {
            left: w,
            top: w,
            right: w,
            bottom: w,
        });
        let share = match self.align {
            BorderAlign::Inside => 1.0,
            BorderAlign::Center => 0.5,
            BorderAlign::Outside => 0.0,
        };
        Inset {
            left: widths.left.max(0.0) * share,
            top: widths.top.max(0.0) * share,
            right: widths.right.max(0.0) * share,
            bottom: widths.bottom.max(0.0) * share,
        }
    }
}

/// The nodes whose borders draw a look, in slot order.
#[derive(Debug, Default)]
pub(crate) struct BorderLooks {
    entries: Vec<(u32, Box<BorderLook>)>,
}

impl BorderLooks {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }

    #[inline]
    fn get(&self, index: u32) -> Option<&BorderLook> {
        if self.entries.is_empty() {
            return None;
        }
        self.find(index).ok().map(|at| &*self.entries[at].1)
    }
}

impl NodeStore {
    /// What node `id`'s border draws beyond its [`Border`], if anything.
    #[inline]
    pub fn border_look(&self, id: NodeId) -> Option<&BorderLook> {
        self.border_looks.get(id.index())
    }

    /// Makes node `id`'s border draw `look` beyond its [`Border`]; `None`
    /// or a plain look draws the border alone. A change repaints it. A
    /// live-guarded write — a stale handle is a no-op.
    pub fn set_border_look(&mut self, id: NodeId, look: Option<BorderLook>) {
        let look = look.filter(|l| !l.is_plain());
        if !self.arena().is_live(id) || self.border_look(id) == look.as_ref() {
            return;
        }
        let index = id.index();
        let looks = &mut self.border_looks.entries;
        match (looks.binary_search_by_key(&index, |e| e.0), look) {
            (Ok(at), Some(look)) => *looks[at].1 = look,
            (Ok(at), None) => {
                looks.remove(at);
            }
            (Err(at), Some(look)) => looks.insert(at, (index, Box::new(look))),
            (Err(_), None) => {}
        }
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }

    /// Drops node `id`'s look.
    pub(crate) fn leave_border_look(&mut self, id: NodeId) {
        if let Ok(at) = self.border_looks.find(id.index()) {
            self.border_looks.entries.remove(at);
        }
    }

    /// The nodes whose borders draw a look: their theme colors resolve
    /// as they paint, so a new palette repaints them.
    pub(crate) fn border_look_nodes(&self) -> Vec<NodeId> {
        self.border_looks
            .entries
            .iter()
            .filter_map(|&(index, _)| self.arena().live_id(index))
            .collect()
    }
}
