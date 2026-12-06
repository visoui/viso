//! A box's look in layers: a background of colors, gradients and images, any
//! number of shadows, a text's shadows and a button's or field's padding,
//! from the dev runtime and the release package alike.

mod support;

use support::Rt;
use viso_ui::background::FillLayer;
use viso_ui::{NodeId, Primitive};

const CARDS: &str = r##"
export component Cards {
    view {
        Column {
            Row {
                width: 100dp; height: 40dp; corner_radius: 8dp
                background: [#ffffff, Fill::linear { angle: 90deg, colors: [#ff0000, #0000ff], inset: EdgeInsets { top: 2dp, bottom: 20dp } }]
                shadow: [Shadow { y: 1dp, blur: 2dp, color: #00000040 },
                         Shadow { blur: 4dp, color: #00000020, inset: true }]
            }
            Row { width: 100dp; height: 20dp; background: #ff0000 }
            Row {
                width: 100dp; height: 20dp
                background: Fill::radial { x: 0.0, colors: [#ffffff] }
                shadow: Shadow { color: #000000 }
            }
            Text("Lit") { text_shadow: TextShadow { color: #00000080 } }
            Button("Go") { padding: EdgeInsets { start: 12dp, top: 6dp, end: 12dp, bottom: 6dp } }
            TextInput { padding: 4dp }
        }
    }
}
"##;

fn rows(rt: &Rt) -> Vec<NodeId> {
    rt.children(rt.root.expect("mounted"))
}

#[test]
fn a_box_paints_its_layers_and_casts_its_shadows_in_every_target() {
    for mut rt in [Rt::mount(CARDS), Rt::packaged(CARDS)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        // The first color is the fill; the gradient paints over it.
        let card = rows[0];
        assert_eq!(rt.store.style(card).fill.a, 1.0);
        let [
            FillLayer::Linear {
                angle,
                stops,
                inset,
            },
        ] = rt.store.background_layers(card)
        else {
            panic!("{:?}", rt.store.background_layers(card));
        };
        assert!((angle - core::f32::consts::FRAC_PI_2).abs() < 1e-4);
        assert_eq!(stops.len(), 2);
        assert_eq!((inset.top, inset.bottom, inset.left), (2.0, 20.0, 0.0));
        let shadows = rt.store.shadows(card);
        assert_eq!(shadows.len(), 2);
        assert!(!shadows[0].inset && shadows[1].inset);

        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, card, &mut out);
        let kinds: Vec<&str> = out
            .iter()
            .map(|p| match p {
                Primitive::AnalyticShadow(s) if s.inner => "inset",
                Primitive::AnalyticShadow(_) => "outer",
                Primitive::Gradient(_) => "gradient",
                Primitive::Quad(_) => "box",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["outer", "box", "gradient", "inset"], "{out:?}");

        // A lone color, a lone fill and a lone shadow stand for lists of one.
        assert!(rt.store.background_layers(rows[1]).is_empty());
        assert!(matches!(
            rt.store.background_layers(rows[2]),
            [FillLayer::Radial { .. }]
        ));
        assert_eq!(rt.store.shadows(rows[2]).len(), 1);
        assert_eq!(rt.store.text_shadows(rows[3]).len(), 1);
    }
}

#[test]
fn a_button_and_a_field_keep_their_text_from_their_edges() {
    for mut rt in [Rt::mount(CARDS), Rt::packaged(CARDS)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        let (button, field) = (rows[4], rows[5]);
        let inset = rt.store.content_inset(button);
        assert_eq!(
            (inset.left, inset.top, inset.right, inset.bottom),
            (12.0, 6.0, 12.0, 6.0)
        );
        let world = rt.store.world(button);
        assert!(world.w >= 24.0 && world.h >= 12.0, "{world:?}");
        let inner = rt.store.content_box(button);
        assert_eq!((inner.x - world.x, inner.y - world.y), (12.0, 6.0));
        assert_eq!(rt.store.content_inset(field).left, 4.0);
    }
}

const MESHES: &str = r##"
export component Meshes {
    view {
        Column {
            Row {
                width: 120dp; height: 80dp; corner_radius: 12dp
                background: Fill::mesh {
                    columns: 3, rows: 2
                    colors: [#ff0000, #00ff00, #0000ff, #ffff00, #00ffff, #ff00ff]
                }
            }
            Row {
                width: 120dp; height: 80dp
                background: Fill::mesh {
                    points: [UnitPoint { x: 0.0, y: 0.0 }, UnitPoint { x: 1.0, y: 0.0 },
                             UnitPoint { x: 0.0, y: 1.0 }, UnitPoint { x: 0.8, y: 1.0 }]
                    colors: [#000000, #ffffff, #ffffff, #000000]
                    smooth: false
                }
            }
            Row {
                width: 120dp; height: 80dp
                background: Fill::mesh { colors: [#000000, #ffffff] }
            }
        }
    }
}
"##;

#[test]
fn a_mesh_layer_places_its_grid_and_keeps_to_rounded_corners_in_every_target() {
    for mut rt in [Rt::mount(MESHES), Rt::packaged(MESHES)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        // No points: an even grid of the size asked for.
        let [
            FillLayer::Mesh {
                columns,
                rows: down,
                points,
                colors,
                smooth,
                ..
            },
        ] = rt.store.background_layers(rows[0])
        else {
            panic!("{:?}", rt.store.background_layers(rows[0]));
        };
        assert_eq!((*columns, *down, colors.len(), *smooth), (3, 2, 6, true));
        assert_eq!(points[1], viso_ui::Point::new(0.5, 0.0));
        assert_eq!(points[5], viso_ui::Point::new(1.0, 1.0));
        // Rounded: drawn through a clip of the box's corners.
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[0], &mut out);
        let kinds: Vec<&str> = out
            .iter()
            .map(|p| match p {
                Primitive::Layer(_) => "layer",
                Primitive::ClipCorners(_) => "corners",
                Primitive::MeshGradient(_) => "mesh",
                Primitive::LayerEnd => "end",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["layer", "corners", "mesh", "end"], "{out:?}");

        // Points given: where they say; square corners need no clip.
        let [FillLayer::Mesh { points, smooth, .. }] = rt.store.background_layers(rows[1]) else {
            panic!("{:?}", rt.store.background_layers(rows[1]));
        };
        assert_eq!(points[3], viso_ui::Point::new(0.8, 1.0));
        assert!(!smooth);
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[1], &mut out);
        let [Primitive::MeshGradient(g)] = &out[..] else {
            panic!("{out:?}");
        };
        assert!(g.is_valid());
        assert_eq!((g.rect.w, g.rect.h), (120.0, 80.0));

        // Too few colors for the grid: nothing draws.
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[2], &mut out);
        assert!(
            !out.iter().any(|p| matches!(p, Primitive::MeshGradient(_))),
            "{out:?}"
        );
    }
}

const BORDERS: &str = r##"
export component Borders {
    view {
        Column {
            Row {
                width: 100dp; height: 40dp; corner_radius: 6dp
                border: Border { width: 2dp, color: #ffffff, style: BorderStyle::dashed, align: BorderAlign::outside, dash: [6dp, 3dp], phase: 2dp }
            }
            Row {
                width: 100dp; height: 40dp
                border: Border { color: #ffffff, widths: EdgeInsets { bottom: 3dp }, colors: [#ff0000, #00ff00] }
            }
            Row {
                width: 100dp; height: 40dp
                border: Border { width: 4dp, color: #ffffff, paint: Fill::conic { angle: 90deg, colors: [#ff0000, #0000ff] } }
            }
            Row { width: 100dp; height: 40dp; border: Border { width: 1dp, color: #ffffff } }
        }
    }
}
"##;

#[test]
fn a_border_draws_its_style_sides_and_paint_in_every_target() {
    use viso_ui::{BorderAlign, BorderStyle};
    for mut rt in [Rt::mount(BORDERS), Rt::packaged(BORDERS)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        let drawn = |rt: &Rt, row: NodeId| {
            let mut out = Vec::new();
            viso_ui::paint::paint_tree(&rt.store, row, &mut out);
            out.into_iter().find_map(|p| match p {
                Primitive::Border(b) => Some(b),
                _ => None,
            })
        };
        let dashed = drawn(&rt, rows[0]).expect("a dashed border");
        assert_eq!(dashed.style, BorderStyle::Dashed);
        assert_eq!(dashed.align, BorderAlign::Outside);
        assert_eq!(dashed.dash, Some([6.0, 3.0]));
        assert_eq!(dashed.phase, 2.0);
        assert_eq!(dashed.widths.left, 2.0);
        // Two colors stand for the block sides and the inline ones; a side
        // with no width of its own takes none.
        let sides = drawn(&rt, rows[1]).expect("a border of its own sides");
        assert_eq!((sides.widths.bottom, sides.widths.top), (3.0, 0.0));
        assert_eq!(sides.colors[0], sides.colors[2]);
        assert_ne!(sides.colors[0], sides.colors[1]);
        let painted = drawn(&rt, rows[2]).expect("a painted border");
        let paint = painted.paint.as_deref().expect("its gradient");
        assert_eq!(format!("{:?}", paint.kind), "Sweep");
        assert!(paint.p1.x.abs() < 1e-5, "a quarter turn from up is +x");
        // A plain border stays the box's own.
        assert!(drawn(&rt, rows[3]).is_none());
        assert!(rt.store.border_look(rows[3]).is_none());
    }
}

const SHAPED: &str = r##"
export component Shaped {
    view {
        Column {
            Row { width: 100dp; height: 40dp; corner_radius: 8dp; corner_shape: CornerShape::squircle; background: #ffffff }
            Row { width: 100dp; height: 40dp; corner_radius: 8dp; corner_shape: CornerShape::superellipse(3.0); background: #ffffff }
            Row { width: 100dp; height: 40dp; corner_radius: 8dp; background: #ffffff }
            Row { width: 100dp; height: 40dp; corner_radius: 8dp; corner_shape: smooth; background: #ffffff }
        }
    }
}
"##;

#[test]
fn a_box_draws_its_corners_in_their_shape_in_every_target() {
    use viso_ui::CornerShape;
    for mut rt in [Rt::mount(SHAPED), Rt::packaged(SHAPED)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        assert_eq!(rt.store.corner_shape(rows[0]), CornerShape::SQUIRCLE);
        assert_eq!(rt.store.corner_shape(rows[1]).k(), 3.0);
        assert!(rt.store.corner_shape(rows[2]).is_round());
        assert_eq!(rt.store.corner_shape(rows[3]), CornerShape::SMOOTH);
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[0], &mut out);
        assert!(
            matches!(&out[..], [Primitive::AnalyticRRect(r)] if r.radius.shape == CornerShape::SQUIRCLE),
            "{out:?}"
        );
        out.clear();
        viso_ui::paint::paint_tree(&rt.store, rows[2], &mut out);
        assert!(matches!(&out[..], [Primitive::Quad(_)]), "{out:?}");
    }
}

const CORNERED: &str = r##"
export component Cornered {
    state wide: Bool = true
    view {
        Column {
            Row { width: 100dp; height: 40dp; corner_radius: CornerRadius { top_start: 12dp, bottom_end: 50% }; corner_shape: smooth; background: #ffffff }
            Row { width: 100dp; height: 40dp; corner_radius: CornerRadius::top(8dp); background: #ffffff }
            Row { width: 100dp; height: 40dp; corner_radius: if wide { CornerRadius::all(6dp) } else { CornerRadius::end(10dp) }; background: #ffffff }
            AdaptiveScope {
                layout_direction: rtl
                Row { width: 100dp; height: 40dp; corner_radius: CornerRadius::start(10sp); background: #ffffff }
            }
        }
    }
}
"##;

#[test]
fn a_box_rounds_each_corner_its_own_in_every_target() {
    use viso_ui::CornerShape;
    for mut rt in [Rt::mount(CORNERED), Rt::packaged(CORNERED)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        let corners = |rt: &Rt, row| rt.store.corner_radii(row).on(40.0);
        assert_eq!(corners(&rt, rows[0]), [12.0, 0.0, 20.0, 0.0]);
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[0], &mut out);
        assert!(
            matches!(&out[..], [Primitive::AnalyticRRect(r)]
                if r.radius.radii() == [12.0, 0.0, 20.0, 0.0] && r.radius.shape == CornerShape::SMOOTH),
            "{out:?}"
        );
        assert_eq!(corners(&rt, rows[1]), [8.0, 8.0, 0.0, 0.0]);
        // A length is every corner's.
        assert_eq!(corners(&rt, rows[2]), [6.0; 4]);
        // Right to left, a line begins at the right.
        let rtl = rt.children(rows[3])[0];
        assert_eq!(corners(&rt, rtl), [0.0, 10.0, 10.0, 0.0]);
    }
}

const RASTERIZED: &str = r##"
export component Rasterized {
    state still: Bool = true
    view {
        Column {
            Row { width: 100dp; height: 40dp; rasterize: still; background: #ffffff }
            Row { width: 100dp; height: 40dp; background: #ffffff }
        }
    }
}
"##;

#[test]
fn a_rasterized_box_draws_as_a_picture_of_itself_in_every_target() {
    for mut rt in [Rt::mount(RASTERIZED), Rt::packaged(RASTERIZED)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        assert!(rt.store.rasterized(rows[0]));
        assert!(!rt.store.rasterized(rows[1]));
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[0], &mut out);
        assert!(
            matches!(
                &out[..],
                [
                    Primitive::Layer(_),
                    Primitive::Snapshot,
                    Primitive::Quad(_),
                    Primitive::LayerEnd
                ]
            ),
            "{out:?}"
        );
    }
}

const CONCENTRIC: &str = r##"
export component Nested {
    state inner: Bool = true
    view {
        Column {
            padding: 8dp
            corner_radius: 16dp
            gap: 8dp
            Row { width: 100dp; height: 40dp; concentric: inner; corner_radius: 2dp; background: #ffffff }
            Row { width: 100dp; height: 40dp; corner_radius: 2dp; background: #ffffff }
        }
    }
}
"##;

#[test]
fn a_concentric_box_keeps_the_gap_to_the_corners_round_it_in_every_target() {
    for mut rt in [Rt::mount(CONCENTRIC), Rt::packaged(CONCENTRIC)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        assert!(rt.store.is_concentric(rows[0]));
        assert!(!rt.store.is_concentric(rows[1]));
        let radii = |row| {
            let mut out = Vec::new();
            viso_ui::paint::paint_tree(&rt.store, row, &mut out);
            match &out[..] {
                [Primitive::Quad(q)] => [q.radius; 4],
                [Primitive::AnalyticRRect(r)] => r.radius.radii(),
                other => panic!("{other:?}"),
            }
        };
        // Drawn 32 round, a box 8 in draws 24 round at that corner; its
        // corners far from the column's keep their own.
        assert_eq!(radii(rows[0]), [12.0, 2.0, 2.0, 2.0]);
        assert_eq!(radii(rows[1]), [2.0; 4], "its own");
    }
}

const INKED: &str = r##"
export component Inked {
    view {
        Column {
            Text("over glass") { width: 100dp; height: 20dp; adaptive_ink: true }
            Text("plain") { width: 100dp; height: 20dp }
        }
    }
}
"##;

#[test]
fn an_inked_text_draws_in_ink_that_reads_what_lies_behind_it_in_every_target() {
    for mut rt in [Rt::mount(INKED), Rt::packaged(INKED)] {
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let rows = rows(&rt);
        assert!(rt.store.adaptive_ink(rows[0]));
        assert!(!rt.store.adaptive_ink(rows[1]));
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, rows[0], &mut out);
        assert!(
            matches!(&out[..2], [Primitive::Layer(_), Primitive::Ink(_)]),
            "{out:?}"
        );
    }
}

const UNNAMED: &str = r##"
export component Unnamed {
    view {
        Column {
            Row {
                width: 100dp; height: 40dp
                corner_radius: { top_start: 12dp, bottom_end: 6dp }
                background: [#ffffff, linear { angle: 90deg, colors: [#ff0000, #0000ff], inset: { top: 2dp, bottom: 20dp } }]
                border: { width: 2dp, color: #0000ff }
                shadow: [{ y: 6dp, blur: 16dp, color: #00000038 },
                         { y: 1dp, blur: 0dp, color: #ffffff40, inset: true }]
            }
            Row { width: 100dp; height: 20dp; shadow: { color: #000000 }; padding: { start: 12dp, top: 6dp } }
            Text("Lit") { text_shadow: { color: #00000080 } }
        }
    }
}
"##;

#[test]
fn records_without_their_type_names_paint_as_the_named_ones_in_every_target() {
    let named = UNNAMED
        .replace("corner_radius: {", "corner_radius: CornerRadius {")
        .replace("linear {", "Fill::linear {")
        .replace("inset: { top", "inset: EdgeInsets { top")
        .replace("border: {", "border: Border {")
        .replace("[{ y", "[Shadow { y")
        .replace("         { y", "         Shadow { y")
        .replace("text_shadow: {", "text_shadow: TextShadow {")
        .replace(" shadow: { color", " shadow: Shadow { color")
        .replace("padding: {", "padding: EdgeInsets {");
    assert!(!named.contains(": {") && !named.contains("[{"), "{named}");
    let painted = |source: &str, packaged: bool| {
        let mut rt = if packaged {
            Rt::packaged(source)
        } else {
            Rt::mount(source)
        };
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let root = rt.root.expect("mounted");
        let mut out = Vec::new();
        viso_ui::paint::paint_tree(&rt.store, root, &mut out);
        let bounds: Vec<_> = rt
            .descendants()
            .iter()
            .map(|n| rt.store.bounds(*n))
            .collect();
        (format!("{out:?}"), bounds)
    };
    for packaged in [false, true] {
        let (short, long) = (painted(UNNAMED, packaged), painted(&named, packaged));
        assert_eq!(short, long);
        assert!(short.0.contains("AnalyticShadow"), "{}", short.0);
    }
}
