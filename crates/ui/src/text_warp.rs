//! Text set off its line: its glyphs along a path, each turned to the path's
//! heading, or each moved, turned and scaled on its own for kinetic type.
//!
//! A warp moves only where the glyphs are drawn: the text still measures and
//! lays out as one line, and its decorations stay on that line. The table is
//! cold, one entry for each node with a warp, kept in slot order like the
//! text shadows' so a tree with none checks an empty table.

use std::sync::Arc;

use crate::component::NodeStore;
use crate::content::Content;
use crate::layout::Vec2;
use crate::node::NodeId;
use viso_render::{GlyphInstanceData, PathCmd, Point};

/// Where a text's glyphs are drawn instead of on their line.
#[derive(Debug, Clone, PartialEq)]
pub enum TextWarp {
    /// Each glyph's baseline centre at its distance along `path` (in the
    /// node's local space), turned to the path's heading there; what falls
    /// before its start or past its end is not drawn.
    Path {
        path: Arc<[PathCmd]>,
        /// How far along the path the line begins.
        start: f32,
    },
    /// Glyph `i` (outline glyphs first, then color glyphs) moved by entry
    /// `i`; glyphs past the end stay where they are.
    Glyphs(Arc<[GlyphPlace]>),
    /// The whole text turned as one by radians, clockwise on screen, about
    /// the middle of its run, as a turn of the node would turn it, but drawn
    /// with its neighbours rather than moved on its own.
    Turn(f32),
}

/// How one glyph is moved off its line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphPlace {
    pub offset: Vec2,
    /// Radians, clockwise on screen, about the glyph's centre.
    pub turn: f32,
    /// About the glyph's centre; `1` keeps its size.
    pub scale: f32,
}

impl GlyphPlace {
    pub const NONE: GlyphPlace = GlyphPlace {
        offset: Vec2::ZERO,
        turn: 0.0,
        scale: 1.0,
    };
}

/// The nodes whose text is warped: their warps, in no order, and where
/// each slot's lies among them, so a tree with none checks an empty table
/// and one with many finds a node's, adds or drops one at once.
#[derive(Debug, Default)]
pub(crate) struct TextWarps {
    entries: Vec<(u32, TextWarp)>,
    /// By slot, the entry of its warp, [`NONE`] for none.
    at: Vec<u32>,
}

/// [`TextWarps::at`] of a slot with no warp.
const NONE: u32 = u32::MAX;

impl TextWarps {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.at.clear();
    }

    /// Forgets the slot `index`, freed or reused.
    pub(crate) fn forget(&mut self, index: u32) {
        let Some(at) = self.find(index) else {
            return;
        };
        self.at[index as usize] = NONE;
        self.entries.swap_remove(at);
        if let Some(&(moved, _)) = self.entries.get(at) {
            self.at[moved as usize] = at as u32;
        }
    }

    fn find(&self, index: u32) -> Option<usize> {
        match self.at.get(index as usize) {
            Some(&at) if at != NONE => Some(at as usize),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn get(&self, index: u32) -> Option<&TextWarp> {
        if self.entries.is_empty() {
            return None;
        }
        self.find(index).map(|at| &self.entries[at].1)
    }

    /// Warps slot `index` by `warp`, or by none.
    fn set(&mut self, index: u32, warp: Option<TextWarp>) {
        match (self.find(index), warp) {
            (Some(at), Some(w)) => self.entries[at].1 = w,
            (Some(_), None) => self.forget(index),
            (None, Some(w)) => {
                let i = index as usize;
                if self.at.len() <= i {
                    self.at.resize(i + 1, NONE);
                }
                self.at[i] = self.entries.len() as u32;
                self.entries.push((index, w));
            }
            (None, None) => {}
        }
    }
}

impl NodeStore {
    /// Where node `id`'s text is drawn off its line, if anywhere.
    pub fn text_warp(&self, id: NodeId) -> Option<&TextWarp> {
        self.text_warps.get(id.index())
    }

    /// Each node whose text is warped, with the largest scale it draws a
    /// glyph at: turned glyphs draw best from distance fields.
    pub fn warped_text(&self) -> impl Iterator<Item = (NodeId, f32)> + '_ {
        self.text_warps.entries.iter().filter_map(|(index, warp)| {
            let scale = match warp {
                TextWarp::Path { .. } | TextWarp::Turn(_) => 1.0,
                TextWarp::Glyphs(places) => places.iter().fold(1.0f32, |m, p| m.max(p.scale)),
            };
            Some((self.arena().live_id(*index)?, scale))
        })
    }

    /// Draws node `id`'s text by `warp`, or on its line for `None`. A change
    /// repaints it. A live-guarded write — a stale handle is a no-op.
    pub fn set_text_warp(&mut self, id: NodeId, warp: Option<TextWarp>) {
        if !self.arena().is_live(id) || self.text_warp(id) == warp.as_ref() {
            return;
        }
        self.text_warps.set(id.index(), warp);
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }
}

/// `content` (a text) with its glyphs where `warp` draws them; `None` for
/// any other content.
#[cold]
pub(crate) fn warped(content: &Content, warp: &TextWarp) -> Option<Content> {
    let Content::Text {
        baseline, natural, ..
    } = content
    else {
        return None;
    };
    let (baseline, natural) = (*baseline, *natural);
    let mut out = content.clone();
    let Content::Text {
        glyphs,
        color_glyphs,
        ink,
        ..
    } = &mut out
    else {
        return None;
    };
    let mut own = glyphs.to_vec();
    warp_glyphs(
        own.iter_mut().chain(color_glyphs.iter_mut()),
        warp,
        baseline,
        natural,
    );
    *glyphs = own.into();
    // Its outline's quads are centered on its glyphs' in their order: they
    // move alike.
    if let Some(outline) = ink.as_mut().and_then(|ink| ink.outline.as_mut()) {
        let mut shells = outline.glyphs.to_vec();
        warp_glyphs(shells.iter_mut(), warp, baseline, natural);
        outline.glyphs = shells.into();
    }
    Some(out)
}

/// `glyphs`, in a text's order, moved where `warp` draws them: about their
/// centers, so a glyph and its outline, centered alike, move alike.
fn warp_glyphs<'a>(
    all: impl Iterator<Item = &'a mut GlyphInstanceData>,
    warp: &TextWarp,
    baseline: f32,
    natural: Vec2,
) {
    match warp {
        TextWarp::Path { path, start } => {
            let line = Polyline::of(path);
            for g in all {
                on_path(&line, g, baseline, *start);
            }
        }
        TextWarp::Glyphs(places) => {
            for (g, place) in all.zip(places.iter()) {
                let (w, h) = (g.rect.w * place.scale, g.rect.h * place.scale);
                let cx = g.rect.x + g.rect.w * 0.5 + place.offset.x;
                let cy = g.rect.y + g.rect.h * 0.5 + place.offset.y;
                g.rect = viso_render::Rect::new(cx - w * 0.5, cy - h * 0.5, w, h);
                g.turn += place.turn;
            }
        }
        TextWarp::Turn(turn) => {
            let (sin, cos) = turn.sin_cos();
            let (px, py) = (natural.x * 0.5, natural.y * 0.5);
            for g in all {
                let dx = g.rect.x + g.rect.w * 0.5 - px;
                let dy = g.rect.y + g.rect.h * 0.5 - py;
                let (x, y) = (px + dx * cos - dy * sin, py + dx * sin + dy * cos);
                g.rect = viso_render::Rect::new(
                    x - g.rect.w * 0.5,
                    y - g.rect.h * 0.5,
                    g.rect.w,
                    g.rect.h,
                );
                g.turn += turn;
            }
        }
    }
}

/// Glyph `g` moved from its line onto `line`: its centre's distance along
/// the line read along the path, its height off the baseline off the path.
fn on_path(line: &Polyline, g: &mut GlyphInstanceData, baseline: f32, start: f32) {
    let cx = g.rect.x + g.rect.w * 0.5;
    let rise = g.rect.y + g.rect.h * 0.5 - baseline;
    match line.at(cx + start) {
        Some((at, [tx, ty])) => {
            // The normal below the path, as the line's +y is below it.
            let (x, y) = (at.x - ty * rise, at.y + tx * rise);
            g.rect =
                viso_render::Rect::new(x - g.rect.w * 0.5, y - g.rect.h * 0.5, g.rect.w, g.rect.h);
            g.turn += ty.atan2(tx);
        }
        None => g.rect = viso_render::Rect::new(cx, g.rect.y, 0.0, 0.0),
    }
}

/// A path flattened to points with their running lengths.
struct Polyline {
    points: Vec<Point>,
    /// `lengths[i]`: the distance along the path to `points[i]`.
    lengths: Vec<f32>,
}

/// How far a flattened curve may stray from the curve.
const TOLERANCE: f32 = 0.2;

impl Polyline {
    /// `cmds` flattened, its subpaths joined end to start.
    fn of(cmds: &[PathCmd]) -> Polyline {
        let mut points: Vec<Point> = Vec::new();
        let mut start = Point::new(0.0, 0.0);
        let mut last = start;
        for cmd in cmds {
            match *cmd {
                PathCmd::MoveTo(p) => {
                    points.push(p);
                    (start, last) = (p, p);
                }
                PathCmd::LineTo(p) => {
                    points.push(p);
                    last = p;
                }
                PathCmd::QuadTo(c, p) => {
                    let n = segments(dist(last, c) + dist(c, p));
                    for i in 1..=n {
                        let t = i as f32 / n as f32;
                        let s = 1.0 - t;
                        points.push(Point::new(
                            s * s * last.x + 2.0 * s * t * c.x + t * t * p.x,
                            s * s * last.y + 2.0 * s * t * c.y + t * t * p.y,
                        ));
                    }
                    last = p;
                }
                PathCmd::CubicTo(c1, c2, p) => {
                    let n = segments(dist(last, c1) + dist(c1, c2) + dist(c2, p));
                    for i in 1..=n {
                        let t = i as f32 / n as f32;
                        let s = 1.0 - t;
                        let (a, b, c, d) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
                        points.push(Point::new(
                            a * last.x + b * c1.x + c * c2.x + d * p.x,
                            a * last.y + b * c1.y + c * c2.y + d * p.y,
                        ));
                    }
                    last = p;
                }
                PathCmd::Close => {
                    points.push(start);
                    last = start;
                }
            }
        }
        points.dedup();
        let mut lengths = Vec::with_capacity(points.len());
        let mut total = 0.0;
        for (i, p) in points.iter().enumerate() {
            if i > 0 {
                total += dist(points[i - 1], *p);
            }
            lengths.push(total);
        }
        Polyline { points, lengths }
    }

    /// The point `s` along the line and its unit heading there; `None`
    /// before its start or past its end.
    fn at(&self, s: f32) -> Option<(Point, [f32; 2])> {
        let total = *self.lengths.last()?;
        if self.points.len() < 2 || !(0.0..=total).contains(&s) {
            return None;
        }
        let i = self
            .lengths
            .partition_point(|&l| l <= s)
            .clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let span = self.lengths[i] - self.lengths[i - 1];
        let t = if span > 0.0 {
            (s - self.lengths[i - 1]) / span
        } else {
            0.0
        };
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len = (dx * dx + dy * dy).sqrt().max(f32::MIN_POSITIVE);
        Some((Point::new(a.x + dx * t, a.y + dy * t), [dx / len, dy / len]))
    }
}

fn dist(a: Point, b: Point) -> f32 {
    (b.x - a.x).hypot(b.y - a.y)
}

/// How many chords a curve whose control polygon is `reach` long flattens
/// to within [`TOLERANCE`].
fn segments(reach: f32) -> usize {
    ((reach / TOLERANCE).sqrt().ceil() as usize).clamp(1, 256)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(x: f32, y: f32) -> GlyphInstanceData {
        GlyphInstanceData {
            rect: viso_render::Rect::new(x, y, 8.0, 10.0),
            uv: viso_render::Rect::new(0.0, 0.0, 1.0, 1.0),
            turn: 0.0,
            grow: 0.0,
        }
    }

    fn text(glyphs: Vec<GlyphInstanceData>) -> Content {
        Content::Text {
            glyphs: glyphs.into(),
            atlas: viso_render::TextureId::new(1),
            lane: viso_render::GlyphLane::CoverageA8,
            color_glyphs: Vec::new(),
            color_atlas: None,
            color: viso_render::Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
            natural: Vec2::new(40.0, 12.0),
            baseline: 10.0,
            shaped_at_width: None,
            width_use: crate::text_style::WidthUse::Ignored,
            min_content: 40.0,
            max_content: 40.0,
            ink: None,
        }
    }

    fn glyphs(c: &Content) -> &[GlyphInstanceData] {
        let Content::Text { glyphs, .. } = c else {
            unreachable!()
        };
        glyphs
    }

    #[test]
    fn an_outline_moves_with_its_glyphs() {
        let mut content = text(vec![glyph(10.0, 5.0), glyph(20.0, 5.0)]);
        let Content::Text { ink, .. } = &mut content else {
            unreachable!()
        };
        // Each outline quad centered on its glyph's, three wider each side.
        let shell = |x: f32| GlyphInstanceData {
            rect: viso_render::Rect::new(x - 3.0, 2.0, 14.0, 16.0),
            ..glyph(x, 5.0)
        };
        *ink = Some(Box::new(crate::content::TextInk {
            outline: Some(crate::content::OutlineRun {
                glyphs: vec![shell(10.0), shell(20.0)].into(),
                atlas: viso_render::TextureId::new(2),
                color: viso_render::Rgba::TRANSPARENT,
                width: 2.0,
            }),
            ..Default::default()
        }));
        let places = [
            GlyphPlace {
                offset: Vec2::new(0.0, -4.0),
                scale: 1.0,
                turn: 0.3,
            },
            GlyphPlace {
                offset: Vec2::new(2.0, 0.0),
                scale: 2.0,
                turn: 0.0,
            },
        ];
        for warp in [
            TextWarp::Turn(0.5),
            TextWarp::Glyphs(Arc::from(places)),
            TextWarp::Path {
                path: Arc::from([
                    PathCmd::MoveTo(Point::new(0.0, 40.0)),
                    PathCmd::LineTo(Point::new(60.0, 0.0)),
                ]),
                start: 0.0,
            },
        ] {
            let out = warped(&content, &warp).unwrap();
            let Content::Text { glyphs, ink, .. } = &out else {
                unreachable!()
            };
            let outline = ink.as_ref().and_then(|ink| ink.outline.as_ref()).unwrap();
            for (g, o) in glyphs.iter().zip(outline.glyphs.iter()) {
                let center = |r: viso_render::Rect| (r.x + r.w * 0.5, r.y + r.h * 0.5);
                let ((gx, gy), (ox, oy)) = (center(g.rect), center(o.rect));
                assert!((gx - ox).abs() < 1e-4 && (gy - oy).abs() < 1e-4, "{warp:?}");
                assert_eq!(g.turn, o.turn, "{warp:?}");
                assert!((o.rect.w / g.rect.w - 14.0 / 8.0).abs() < 1e-5, "{warp:?}");
            }
        }
    }

    #[test]
    fn a_straight_path_carries_the_line_and_turns_it() {
        // A path straight down from (100, 0): the line turns a quarter.
        let warp = TextWarp::Path {
            path: Arc::from([
                PathCmd::MoveTo(Point::new(100.0, 0.0)),
                PathCmd::LineTo(Point::new(100.0, 200.0)),
            ]),
            start: 0.0,
        };
        // Centre (14, 10): on the baseline, 14 along.
        let out = warped(&text(vec![glyph(10.0, 5.0)]), &warp).unwrap();
        let g = glyphs(&out)[0];
        assert!((g.rect.x + 4.0 - 100.0).abs() < 1e-3, "{g:?}");
        assert!((g.rect.y + 5.0 - 14.0).abs() < 1e-3, "{g:?}");
        assert!((g.turn - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!((g.rect.w, g.rect.h), (8.0, 10.0));
    }

    #[test]
    fn a_glyph_below_the_baseline_falls_on_the_paths_right() {
        let warp = TextWarp::Path {
            path: Arc::from([
                PathCmd::MoveTo(Point::new(0.0, 50.0)),
                PathCmd::LineTo(Point::new(100.0, 50.0)),
            ]),
            start: 0.0,
        };
        // Centre 3 below the baseline: 3 below the path heading +x.
        let out = warped(&text(vec![glyph(0.0, 8.0)]), &warp).unwrap();
        let g = glyphs(&out)[0];
        assert!((g.rect.y + 5.0 - 53.0).abs() < 1e-3, "{g:?}");
        assert_eq!(g.turn, 0.0);
    }

    #[test]
    fn what_falls_off_the_path_is_not_drawn() {
        let warp = TextWarp::Path {
            path: Arc::from([
                PathCmd::MoveTo(Point::new(0.0, 0.0)),
                PathCmd::LineTo(Point::new(20.0, 0.0)),
            ]),
            start: 5.0,
        };
        let out = warped(&text(vec![glyph(0.0, 5.0), glyph(30.0, 5.0)]), &warp).unwrap();
        assert!(glyphs(&out)[0].rect.w > 0.0);
        assert_eq!(glyphs(&out)[1].rect.w, 0.0);
    }

    #[test]
    fn a_curve_turns_each_glyph_to_its_heading() {
        // A half circle of radius 50 over the top, left to right.
        let warp = TextWarp::Path {
            path: Arc::from([
                PathCmd::MoveTo(Point::new(0.0, 50.0)),
                PathCmd::CubicTo(
                    Point::new(0.0, -16.67),
                    Point::new(100.0, -16.67),
                    Point::new(100.0, 50.0),
                ),
            ]),
            start: 0.0,
        };
        let line = Polyline::of(match &warp {
            TextWarp::Path { path, .. } => path,
            _ => unreachable!(),
        });
        let total = *line.lengths.last().unwrap();
        // Halfway along is the top, heading +x.
        let (top, heading) = line.at(total * 0.5).unwrap();
        assert!((top.x - 50.0).abs() < 0.5 && top.y < 1.0, "{top:?}");
        assert!(heading[0] > 0.99, "{heading:?}");
        // The start heads up, the end down.
        assert!(line.at(0.0).unwrap().1[1] < -0.9);
        assert!(line.at(total).unwrap().1[1] > 0.9);
    }

    #[test]
    fn each_glyph_moves_by_its_own_place() {
        let places: Arc<[GlyphPlace]> = Arc::from([GlyphPlace {
            offset: Vec2::new(3.0, -2.0),
            turn: 0.5,
            scale: 2.0,
        }]);
        let out = warped(
            &text(vec![glyph(10.0, 5.0), glyph(20.0, 5.0)]),
            &TextWarp::Glyphs(places),
        )
        .unwrap();
        let [a, b] = [glyphs(&out)[0], glyphs(&out)[1]];
        assert_eq!((a.rect.w, a.rect.h), (16.0, 20.0));
        assert!((a.rect.x + 8.0 - 17.0).abs() < 1e-4 && (a.rect.y + 10.0 - 8.0).abs() < 1e-4);
        assert_eq!(a.turn, 0.5);
        assert_eq!(b, glyph(20.0, 5.0), "past the places it stays");
    }

    #[test]
    fn a_turn_swings_every_glyph_about_the_runs_middle() {
        // The run is 40 x 12, its middle (20, 6); a glyph centred at (34, 6).
        let quarter = std::f32::consts::FRAC_PI_2;
        let out = warped(&text(vec![glyph(30.0, 1.0)]), &TextWarp::Turn(quarter)).unwrap();
        let g = glyphs(&out)[0];
        // A quarter clockwise on screen: 14 to the right falls 14 below.
        assert!((g.rect.x + 4.0 - 20.0).abs() < 1e-4, "{g:?}");
        assert!((g.rect.y + 5.0 - 20.0).abs() < 1e-4, "{g:?}");
        assert_eq!((g.rect.w, g.rect.h), (8.0, 10.0));
        assert!((g.turn - quarter).abs() < 1e-6);
    }
}
