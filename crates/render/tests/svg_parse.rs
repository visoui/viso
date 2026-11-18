//! `parse_svg` conversion tests: minimal SVG documents whose lowered
//! [`Primitive`] stream, coordinates, and fill/stroke are checked exactly.
//!
//! Colors are asserted in straight-linear space (Viso's `Rgba`), the same
//! conversion the adapter applies: an 8-bit sRGB channel run through the sRGB
//! transfer function. Pure black/white/primaries at the sRGB extremes map to
//! the linear extremes (0.0/1.0), so those are exact; a mid-tone is checked
//! against the transfer function to nail the pipeline.

use viso_math::{Rect, srgb_to_linear};
use viso_render::svg::{SvgScene, parse_svg};
use viso_render::{LineCap, LineJoin, PathCmd, Point, Primitive};

/// The single lowered path of a scene, or a panic if the scene isn't exactly
/// one `Primitive::Path`.
fn only_path(scene: &SvgScene) -> &viso_render::Path {
    assert_eq!(scene.prims.len(), 1, "expected exactly one primitive");
    match &scene.prims[0] {
        Primitive::Path(p) => p,
        other => panic!("expected Primitive::Path, got {other:?}"),
    }
}

#[test]
fn rect_becomes_a_closed_filled_path() {
    // The parser converts a `<rect>` into a path: a move + three lines + close,
    // walking the corners. Fill is solid red at full opacity.
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <rect x="10" y="20" width="30" height="40" fill="red"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    assert_eq!(scene.size, (100.0, 100.0));

    let path = only_path(&scene);

    // Solid red: sRGB (255,0,0) → linear (1,0,0), full alpha.
    let fill = path.fill.expect("rect has a fill");
    assert_eq!((fill.r, fill.g, fill.b, fill.a), (1.0, 0.0, 0.0, 1.0));
    assert!(path.stroke.is_none(), "unstroked rect has no stroke");

    // The outline visits the four corners and closes. The parser may start at any
    // corner and wind either way, so assert the corner *set* the anchors touch
    // plus the closed shape, not a fixed vertex order.
    let mut pts: Vec<(f32, f32)> = path
        .cmds
        .iter()
        .filter_map(|c| match *c {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => Some((p.x, p.y)),
            _ => None,
        })
        .collect();
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    pts.dedup();
    assert_eq!(
        pts,
        vec![(10.0, 20.0), (10.0, 60.0), (40.0, 20.0), (40.0, 60.0)]
    );
    assert!(
        matches!(path.cmds.last(), Some(PathCmd::Close)),
        "rect outline is closed"
    );
}

#[test]
fn line_path_carries_fill_and_stroke() {
    // An explicit two-point path with both a fill and a stroke. The stroke
    // attributes map straight across; coordinates are untouched (identity
    // transform).
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50">
        <path d="M 5 5 L 45 25" fill="#00ff00"
              stroke="#0000ff" stroke-width="4"
              stroke-linecap="round" stroke-linejoin="bevel"/>
    </svg>"##;
    let scene = parse_svg(svg).expect("valid svg");
    let path = only_path(&scene);

    assert_eq!(
        path.cmds,
        vec![
            PathCmd::MoveTo(Point::new(5.0, 5.0)),
            PathCmd::LineTo(Point::new(45.0, 25.0)),
        ]
    );

    let fill = path.fill.expect("green fill");
    assert_eq!((fill.r, fill.g, fill.b, fill.a), (0.0, 1.0, 0.0, 1.0));

    let stroke = path.stroke.expect("blue stroke");
    assert_eq!(
        (
            stroke.color.r,
            stroke.color.g,
            stroke.color.b,
            stroke.color.a
        ),
        (0.0, 0.0, 1.0, 1.0)
    );
    assert_eq!(stroke.width, 4.0);
    assert_eq!(stroke.cap, LineCap::Round);
    assert_eq!(stroke.join, LineJoin::Bevel);
}

#[test]
fn transform_and_viewbox_are_baked_into_coordinates() {
    // A `viewBox` scaling the 0..10 user space onto a 100px document (×10) plus
    // a `translate(1,2)` on the group. The parser resolves both into each path's
    // absolute transform; the adapter bakes it into the emitted points. A point
    // at user (3,4) under translate(1,2) then ×10 lands at ((3+1)*10,(4+2)*10)
    // = (40,60).
    let svg =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 10 10">
        <g transform="translate(1,2)">
            <path d="M 3 4 L 5 6" fill="black"/>
        </g>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    assert_eq!(scene.size, (100.0, 100.0));

    let path = only_path(&scene);
    assert_eq!(
        path.cmds,
        vec![
            PathCmd::MoveTo(Point::new(40.0, 60.0)),
            PathCmd::LineTo(Point::new(60.0, 80.0)),
        ]
    );
}

#[test]
fn fill_opacity_scales_the_alpha() {
    // `fill-opacity` multiplies the paint alpha; a solid mid-gray at 50% opacity
    // checks both the sRGB transfer on the channel and the alpha scaling.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
        <rect x="0" y="0" width="10" height="10" fill="#808080" fill-opacity="0.5"/>
    </svg>"##;
    let scene = parse_svg(svg).expect("valid svg");
    let path = only_path(&scene);

    let fill = path.fill.expect("gray fill");
    let expected = srgb_to_linear(0x80 as f32 / 255.0);
    assert!((fill.r - expected).abs() < 1e-6);
    assert!((fill.g - expected).abs() < 1e-6);
    assert!((fill.b - expected).abs() < 1e-6);
    // 0.5 opacity → alpha byte 128 → 128/255.
    assert!((fill.a - 128.0 / 255.0).abs() < 1e-6);
}

#[test]
fn dashed_stroke_carries_the_pattern() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50">
        <path d="M 0 0 L 50 0" fill="none" stroke="black"
              stroke-width="2" stroke-dasharray="6 3" stroke-dashoffset="1"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let path = only_path(&scene);

    assert!(path.fill.is_none(), "fill=none leaves no fill");
    let stroke = path.stroke.expect("dashed stroke");
    let dash = stroke.dash.expect("dash pattern present");
    assert_eq!(dash.len, 2);
    assert_eq!(&dash.segments[..2], &[6.0, 3.0]);
    assert_eq!(dash.offset, 1.0);
}

/// The ramp parameter a linear paint gives `p`.
fn ramp_t(g: &viso_render::GradientPaint, p: Point) -> f32 {
    let (ax, ay) = (g.p1.x - g.p0.x, g.p1.y - g.p0.y);
    ((p.x - g.p0.x) * ax + (p.y - g.p0.y) * ay) / (ax * ax + ay * ay)
}

#[test]
fn a_linear_gradient_paints_its_path() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
        <defs>
            <linearGradient id="g" spreadMethod="reflect"><stop offset="0" stop-color="red"/>
                <stop offset="1" stop-color="blue"/></linearGradient>
        </defs>
        <rect x="0" y="0" width="10" height="10" fill="url(#g)" fill-opacity="0.5"/>
    </svg>"##;
    let scene = parse_svg(svg).expect("valid svg");
    let path = only_path(&scene);
    assert_eq!(
        path.fill.map(|c| c.a),
        Some(0.5),
        "the opacity scales the ramp"
    );
    let g = path.paint.fill.as_ref().expect("a gradient fill");
    assert_eq!(g.kind, viso_render::GradientKind::Linear);
    assert_eq!(g.extend, viso_math::ExtendMode::Mirror);
    assert_eq!(g.interp, viso_math::InterpolationSpace::Srgb);
    assert_eq!(g.stops.len(), 2);
    assert_eq!((g.stops[1].color.b, g.stops[1].color.r), (1.0, 0.0));
    // Its box runs the ramp left to right.
    assert!(ramp_t(g, Point::new(0.0, 5.0)).abs() < 1e-4);
    assert!((ramp_t(g, Point::new(10.0, 3.0)) - 1.0).abs() < 1e-4);
    assert!(path.paint.stroke.is_none());
}

#[test]
fn a_skewed_linear_gradient_keeps_its_isolines() {
    // Under a skew the ramp's isolines are the skewed images of vertical
    // lines: the points the skew carries `x = 5` to all sit at t = 0.5.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
        <defs>
            <linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="10" y2="0">
                <stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/>
            </linearGradient>
        </defs>
        <g transform="skewX(30)"><rect x="0" y="0" width="10" height="10" fill="url(#g)"/></g>
    </svg>"##;
    let scene = parse_svg(svg).expect("valid svg");
    let g = only_path(&scene)
        .paint
        .fill
        .clone()
        .expect("a gradient fill");
    let k = 30f32.to_radians().tan();
    for y in [0.0, 4.0, 10.0] {
        let t = ramp_t(&g, Point::new(5.0 + k * y, y));
        assert!((t - 0.5).abs() < 1e-4, "at y {y}: {t}");
    }
}

#[test]
fn a_radial_gradient_paints_about_its_center_and_one_stop_is_a_color() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
        <defs>
            <radialGradient id="r" gradientUnits="userSpaceOnUse" cx="10" cy="10" r="5">
                <stop offset="0" stop-color="white"/><stop offset="1" stop-color="black"/>
            </radialGradient>
            <linearGradient id="one"><stop offset="0" stop-color="lime"/></linearGradient>
        </defs>
        <g transform="scale(2)"><circle cx="10" cy="10" r="5" fill="url(#r)" stroke="url(#one)"/></g>
    </svg>"##;
    let scene = parse_svg(svg).expect("valid svg");
    let path = only_path(&scene);
    let g = path.paint.fill.as_ref().expect("a gradient fill");
    assert_eq!(g.kind, viso_render::GradientKind::Radial);
    assert_eq!((g.p0.x, g.p0.y, g.p1.x), (20.0, 20.0, 10.0));
    let stroke = path.stroke.expect("a stroke");
    assert!(path.paint.stroke.is_none(), "one stop strokes in its color");
    assert_eq!((stroke.color.r, stroke.color.g), (0.0, 1.0));
}

#[test]
fn content_bounds_covers_the_rect() {
    // The rect's four corners span x 10..40, y 20..60; the content box is that
    // AABB, distinct from the 100×100 document size.
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <rect x="10" y="20" width="30" height="40" fill="red"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let bounds = scene.content_bounds().expect("rect has content");
    assert_eq!(bounds, Rect::new(10.0, 20.0, 30.0, 40.0));
}

#[test]
fn content_bounds_includes_control_points() {
    // A cubic whose control points bulge to y=50 while its endpoints sit on
    // y=0. A conservative bound over the control hull must report height 50,
    // not 0 — this locks the "fold control points too" choice.
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <path d="M 0 0 C 0 50 100 50 100 0" fill="black"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let bounds = scene.content_bounds().expect("path has content");
    assert_eq!(bounds, Rect::new(0.0, 0.0, 100.0, 50.0));
}

#[test]
fn content_bounds_of_empty_scene_is_none() {
    // A rect painted by a gradient without stops paints nothing and lowers
    // to zero primitives, so there is no content to bound.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
        <defs><linearGradient id="g"></linearGradient></defs>
        <rect x="0" y="0" width="10" height="10" fill="url(#g)"/>
    </svg>"##;
    let scene = parse_svg(svg).expect("valid svg");
    assert!(scene.content_bounds().is_none());
}

#[test]
fn invalid_bytes_are_a_parse_error() {
    let err = parse_svg(b"not an svg at all").unwrap_err();
    assert!(err.to_string().contains("invalid SVG"));
}

#[test]
fn a_scene_becomes_a_vector_asset_of_its_paths_and_size() {
    let scene = parse_svg(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12">
            <rect x="2" y="2" width="8" height="8" fill="red"/>
            <circle cx="18" cy="6" r="4" fill="blue"/>
        </svg>"#,
    )
    .expect("parses");
    let vector = scene.into_vector();
    assert_eq!(vector.size, [24.0, 12.0]);
    assert_eq!(vector.paths.len(), 2);
}
