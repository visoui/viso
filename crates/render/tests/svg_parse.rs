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

/// The area the loops of `path` fill (they never cross), by their signed
/// areas.
fn filled_area(path: &viso_render::Path) -> f32 {
    let mut total = 0.0;
    let (mut start, mut last) = (None, Point::new(0.0, 0.0));
    let mut edge = |a: Point, b: Point| total += a.x * b.y - b.x * a.y;
    for cmd in &path.cmds {
        match *cmd {
            PathCmd::MoveTo(p) => {
                start = Some(p);
                last = p;
            }
            PathCmd::LineTo(p) => {
                edge(last, p);
                last = p;
            }
            PathCmd::Close => {
                if let Some(s) = start {
                    edge(last, s);
                    last = s;
                }
            }
            _ => panic!("cut geometry is polygons"),
        }
    }
    (total * 0.5).abs()
}

fn paths(scene: &SvgScene) -> Vec<&viso_render::Path> {
    scene
        .prims
        .iter()
        .filter_map(|p| match p {
            Primitive::Path(p) => Some(&**p),
            _ => None,
        })
        .collect()
}

#[test]
fn a_clip_path_cuts_the_fill_and_the_stroke() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <clipPath id="c"><rect x="0" y="0" width="50" height="100"/></clipPath>
        <g clip-path="url(#c)">
            <rect x="20" y="20" width="60" height="60" fill="red" stroke="blue" stroke-width="4"/>
        </g>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let cut = paths(&scene);
    assert_eq!(cut.len(), 2, "the fill and the stroke's outline");
    // The fill: 30 of its 60 across.
    assert!(
        (filled_area(cut[0]) - 30.0 * 60.0).abs() < 1.0,
        "{}",
        filled_area(cut[0])
    );
    // The stroke: its band cut at x = 50, painted as a fill in its color.
    let stroke = cut[1];
    assert!(stroke.stroke.is_none());
    let blue = stroke.fill.expect("the stroke's color");
    assert!(blue.b > 0.9 && blue.r < 0.1);
    for cmd in &stroke.cmds {
        if let PathCmd::MoveTo(p) | PathCmd::LineTo(p) = cmd {
            assert!(p.x <= 50.0 + 1e-3, "{p:?}");
        }
    }
}

#[test]
fn a_clip_that_holds_the_whole_path_leaves_it_uncut() {
    // Inside the clip with room for its stroke: drawn as it is without the
    // clip, one path stroked as a stroke. A miter corner that reaches past
    // the clip is still cut.
    let draw = |clip: &str| {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
                <clipPath id="c"><rect {clip}/></clipPath>
                <g clip-path="url(#c)">
                    <path d="M20 20H80V80H20Z" fill="red" stroke="blue" stroke-width="4"/>
                </g>
            </svg>"#
        );
        parse_svg(svg.as_bytes()).expect("valid svg")
    };
    let held = draw(r#"x="0" y="0" width="100" height="100""#);
    let held = paths(&held);
    assert_eq!(held.len(), 1);
    assert!(held[0].stroke.is_some() && held[0].fill.is_some());
    let unclipped = parse_svg(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <path d="M20 20H80V80H20Z" fill="red" stroke="blue" stroke-width="4"/>
        </svg>"#,
    )
    .expect("valid svg");
    assert_eq!(held[0].cmds, only_path(&unclipped).cmds);
    // The stroke reaches 2 past the square's sides (more at the corners).
    let tight = draw(r#"x="19" y="19" width="62" height="62""#);
    assert_eq!(paths(&tight).len(), 2, "the fill and the stroke's outline");
}

#[test]
fn an_even_odd_fill_keeps_its_hole() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <path fill-rule="evenodd" fill="black" d="M0 0H40V40H0Z M10 10H30V30H10Z"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let ring = paths(&scene);
    assert_eq!(ring.len(), 1);
    assert!((filled_area(ring[0]) - (1600.0 - 400.0)).abs() < 1.0);
}

#[test]
fn a_pattern_tiles_its_content_over_the_shape() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <pattern id="p" width="10" height="10" patternUnits="userSpaceOnUse">
            <rect width="5" height="5" fill="green"/>
        </pattern>
        <rect x="0" y="0" width="40" height="20" fill="url(#p)"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let tiles = paths(&scene);
    assert_eq!(tiles.len(), 8, "four across, two down");
    for t in &tiles {
        assert!((filled_area(t) - 25.0).abs() < 0.5);
    }
}

#[test]
fn a_patterns_whole_tiles_draw_what_each_tile_clipped_alone_draws() {
    // Content that crosses the tile's edges, so each tile cuts it; four
    // across and two down, all inside the shape.
    let content = r#"<path d="M10 0H0V10" fill="none" stroke="black" stroke-width="2"/>
        <circle cx="3" cy="3" r="2" fill="green"/>"#;
    let tiled = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <pattern id="p" width="10" height="10" patternUnits="userSpaceOnUse">{content}</pattern>
            <rect x="0" y="0" width="40" height="20" fill="url(#p)"/>
        </svg>"#
    );
    let mut alone =
        String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">"#);
    for (j, i) in (0..2).flat_map(|j| (0..4).map(move |i| (j, i))) {
        let (x, y) = (i * 10, j * 10);
        alone += &format!(
            r#"<clipPath id="t{i}{j}"><rect x="{x}" y="{y}" width="10" height="10"/></clipPath>
            <g clip-path="url(#t{i}{j})"><g transform="translate({x} {y})">{content}</g></g>"#
        );
    }
    alone += "</svg>";
    let (tiled, alone) = (
        parse_svg(tiled.as_bytes()).expect("valid svg"),
        parse_svg(alone.as_bytes()).expect("valid svg"),
    );
    let (tiled, alone) = (paths(&tiled), paths(&alone));
    assert_eq!(tiled.len(), alone.len());
    assert_eq!(tiled.len(), 16, "a stroke outline and a dot a tile");
    for (t, a) in tiled.iter().zip(&alone) {
        assert_eq!(t.cmds.len(), a.cmds.len());
        for (p, q) in t.cmds.iter().zip(&a.cmds) {
            let point = |c: &PathCmd| match *c {
                PathCmd::MoveTo(p) | PathCmd::LineTo(p) => Some(p),
                PathCmd::QuadTo(_, p) | PathCmd::CubicTo(_, _, p) => Some(p),
                PathCmd::Close => None,
            };
            match (point(p), point(q)) {
                (Some(p), Some(q)) => {
                    assert!(
                        (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3,
                        "{p:?} {q:?}"
                    )
                }
                (p, q) => assert_eq!(p.is_none(), q.is_none()),
            }
        }
    }
}

#[test]
fn a_mask_composites_its_content_in_by_its_luminance() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="50">
            <rect x="0" y="0" width="50" height="50" fill="white" fill-opacity="0.5"/>
        </mask>
        <rect x="0" y="0" width="100" height="100" fill="red" mask="url(#m)"/>
    </svg>"#;
    let scene = parse_svg(svg).expect("valid svg");
    let kinds: Vec<&str> = scene
        .prims
        .iter()
        .map(|p| match p {
            Primitive::Layer(_) => "layer",
            Primitive::Isolate => "isolate",
            Primitive::Blend(_) => "blend",
            Primitive::ColorEffect(_) => "effect",
            Primitive::Path(_) => "path",
            Primitive::LayerEnd => "end",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "layer", "isolate", "path", "layer", "blend", "effect", "path", "path", "end", "end"
        ]
    );
    // The content is cut to the mask's rect, the mask drawn over black.
    let shown = paths(&scene);
    assert!((filled_area(shown[0]) - 5000.0).abs() < 1.0);
    assert_eq!(shown[1].fill.expect("black").r, 0.0);
    let a = shown[2].fill.expect("a fill").a;
    assert!((a - 0.5).abs() < 0.01, "{a}");
}

#[test]
fn smil_animations_play_without_parsing_again() {
    use viso_render::svg::SvgAnimation;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <rect x="0" y="0" width="10" height="10" fill="red">
            <animate attributeName="width" from="10" to="50" dur="2s" fill="freeze"/>
            <animate attributeName="fill" values="red;blue" dur="2s" fill="freeze"/>
            <animate attributeName="opacity" from="1" to="0" begin="2s" dur="1s"/>
        </rect>
        <circle cx="50" cy="50" r="5" fill="black">
            <animateTransform attributeName="transform" type="translate" from="0 0" to="20 0" dur="1s" repeatCount="indefinite"/>
        </circle>
    </svg>"#;
    let doc = SvgAnimation::parse(svg).expect("valid svg");
    assert!(doc.is_animated());
    assert_eq!(doc.duration(), Some(f32::INFINITY), "the circle loops");
    let rect_right = |t: f32| {
        let scene = doc.scene_at(t);
        let Primitive::Path(p) = &scene.prims[0] else {
            panic!("a path")
        };
        let x = p
            .cmds
            .iter()
            .filter_map(|c| match c {
                PathCmd::MoveTo(p) | PathCmd::LineTo(p) => Some(p.x),
                _ => None,
            })
            .fold(f32::MIN, f32::max);
        (x, p.fill.expect("a fill"))
    };
    let (x, fill) = rect_right(0.0);
    assert_eq!(x, 10.0);
    assert!(fill.r > 0.9 && fill.b < 0.1);
    let (x, fill) = rect_right(1.0);
    assert!((x - 30.0).abs() < 1e-3, "{x}");
    assert!(fill.r > 0.1 && fill.b > 0.1, "{fill:?}");
    let (x, fill) = rect_right(2.5);
    assert!((x - 50.0).abs() < 1e-3, "frozen: {x}");
    assert!((fill.a - 0.5).abs() < 0.02, "fading: {fill:?}");
    // Past its fade the opacity is the element's own again.
    let (_, fill) = rect_right(4.0);
    assert!(fill.a > 0.99);
    // The circle moves half way in half a second, and again each second.
    let circle_x = |t: f32| {
        let scene = doc.scene_at(t);
        let Primitive::Path(p) = scene.prims.last().expect("the circle") else {
            panic!("a path")
        };
        let xs: Vec<f32> = p
            .cmds
            .iter()
            .filter_map(|c| match c {
                PathCmd::MoveTo(p) => Some(p.x),
                PathCmd::CubicTo(_, _, p) => Some(p.x),
                _ => None,
            })
            .collect();
        (xs.iter().copied().fold(f32::MAX, f32::min) + xs.iter().copied().fold(f32::MIN, f32::max))
            / 2.0
    };
    assert!((circle_x(0.5) - 60.0).abs() < 1e-3, "{}", circle_x(0.5));
    assert!((circle_x(3.5) - 60.0).abs() < 1e-3);
}
