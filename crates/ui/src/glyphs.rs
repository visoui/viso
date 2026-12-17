//! The small drawn glyphs controls show: checks, chevrons, a radio's dot, a
//! magnifier and a cross. Their outlines are [`viso_schema::glyph`]'s, the
//! ones the view's `Icon` node and the web export draw too.

use viso_render::{Path, Primitive};
use viso_schema::glyph::{Glyph, Seg};

use crate::drawing::Drawing;
use crate::{
    Align, Axis, BoxStyle, BuildCx, FlexStyle, Handle, Justify, LeafStyle, LineCap, LineJoin,
    PathCmd, Point, Rgba, Sizing, Stroke, Vec2,
};

/// The side of a glyph's box.
pub const GLYPH: f32 = viso_schema::glyph::SIDE;

/// A box of a glyph's side, `inner` centred in it.
pub fn glyph_slot(cx: &mut BuildCx<'_>, inner: impl FnOnce(&mut BuildCx<'_>)) -> Handle {
    cx.flex(
        FlexStyle {
            axis: Axis::Row,
            align: Align::Center,
            justify: Justify::Center,
            size: Sizing::fixed(GLYPH, GLYPH),
            ..FlexStyle::default()
        },
        inner,
    )
}

/// A stroke `width` wide in `ink`, its caps and joins round.
fn round(width: f32, ink: Rgba) -> Stroke {
    Stroke {
        cap: LineCap::Round,
        join: LineJoin::Round,
        ..Stroke::new(width, ink)
    }
}

/// `segs` as path commands.
fn commands(segs: &[Seg]) -> Vec<PathCmd> {
    segs.iter()
        .map(|seg| match *seg {
            Seg::Move(x, y) => PathCmd::MoveTo(Point::new(x, y)),
            Seg::Line(x, y) => PathCmd::LineTo(Point::new(x, y)),
            Seg::Cubic([x1, y1, x2, y2, x, y]) => {
                PathCmd::CubicTo(Point::new(x1, y1), Point::new(x2, y2), Point::new(x, y))
            }
            Seg::Close => PathCmd::Close,
        })
        .collect()
}

/// A stroked glyph of `cmds` in a box of the glyph's side.
fn stroked(cx: &mut BuildCx<'_>, cmds: Vec<PathCmd>, ink: Rgba, width: f32) -> Handle {
    let leaf = cx.leaf(LeafStyle {
        size: Sizing::fixed(GLYPH, GLYPH),
        style: BoxStyle::NONE,
    });
    cx.path(
        leaf,
        cmds,
        None,
        Some(round(width, ink)),
        Vec2::new(GLYPH, GLYPH),
    )
}

/// `glyph` inked `ink` in a box of the glyph's side.
pub fn glyph(cx: &mut BuildCx<'_>, glyph: Glyph, ink: Rgba) -> Handle {
    let path = glyph.path();
    let cmds = commands(path.segs);
    match path.stroke {
        Some(width) => stroked(cx, cmds, ink, width),
        None => {
            let leaf = cx.leaf(LeafStyle {
                size: Sizing::fixed(GLYPH, GLYPH),
                style: BoxStyle::NONE,
            });
            cx.path(leaf, cmds, Some(ink), None, Vec2::new(GLYPH, GLYPH))
        }
    }
}

/// `glyph` inked `ink`, which may name a theme token, as a drawing that
/// fills whatever box it is given, its strokes growing with it.
pub fn glyph_drawing(glyph: Glyph, ink: Rgba) -> Drawing {
    let path = glyph.path();
    let draw = Path {
        cmds: commands(path.segs),
        fill: path.stroke.is_none().then_some(ink),
        stroke: path.stroke.map(|width| round(width, ink)),
        shadow: None,
        paint: Default::default(),
    };
    Drawing::new([Primitive::Path(Box::new(draw))], Vec2::new(GLYPH, GLYPH))
        .scaling_strokes()
        .inked(ink)
}

/// A check mark.
pub fn check(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::Check, ink)
}

/// A chevron pointing toward the end of lines: a submenu's.
pub fn chevron_end(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::ChevronEnd, ink)
}

/// A chevron pointing toward the start of lines: back.
pub fn chevron_start(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::ChevronStart, ink)
}

/// A page of a calendar: a date's field.
pub fn calendar_glyph(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::Calendar, ink)
}

/// A chevron pointing down: a list that opens below.
pub fn chevron_down(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::ChevronDown, ink)
}

/// A chevron pointing up: a column sorted ascending.
pub fn chevron_up(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::ChevronUp, ink)
}

/// Two chevrons, up over down: a list that opens over its button.
pub fn chevrons_up_down(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::ChevronsUpDown, ink)
}

/// A radio item's dot: a filled circle.
pub fn dot(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::Dot, ink)
}

/// A magnifier: a lens with its handle toward the bottom end.
pub fn magnifier(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::Search, ink)
}

/// A cross: what closes a tab.
pub fn cross(cx: &mut BuildCx<'_>, ink: Rgba) -> Handle {
    glyph(cx, Glyph::Cross, ink)
}

/// A cross on a filled disc: what clears a field.
pub fn clear(cx: &mut BuildCx<'_>, disc: Rgba, ink: Rgba) -> Handle {
    cx.flex(
        FlexStyle {
            axis: Axis::Row,
            align: Align::Center,
            justify: Justify::Center,
            size: Sizing::fixed(GLYPH, GLYPH),
            style: BoxStyle::solid(disc).with_radius(GLYPH * 0.5),
            ..FlexStyle::default()
        },
        |cx| {
            let (a, b) = (GLYPH * 0.5 - 2.75, GLYPH * 0.5 + 2.75);
            let cmds = vec![
                PathCmd::MoveTo(Point::new(a, a)),
                PathCmd::LineTo(Point::new(b, b)),
                PathCmd::MoveTo(Point::new(b, a)),
                PathCmd::LineTo(Point::new(a, b)),
            ];
            stroked(cx, cmds, ink, 1.5);
        },
    )
}
