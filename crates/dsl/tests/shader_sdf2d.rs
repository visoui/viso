//! The 2D signed-distance library a shader calls without declaring: only
//! the functions it names come in, its own `fn` of the same name wins, and
//! each shape covers the pixels inside it and none outside, drawn by the
//! CPU raster.

use viso_dsl::frontend::{Origin, compile_file};
use viso_shader::program::{Bindings, BlendMode, Program, Raster, Target, Value, emit};

fn program(source: &str) -> Program {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file(source, &origin);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let [shader] = compiled.shaders.as_slice() else {
        panic!("one shader");
    };
    let program = shader.program.clone().expect("a program");
    program.validate().expect("valid");
    program
}

/// A 64×64 brush whose fragment covers with `body`, `p` the pixel in it.
fn brush(own: &str, body: &str) -> String {
    format!(
        r#"
shader Shapes {{
    instance shape: F32;
    varying local: Vec2F32;
    {own}
    vertex(vertex_id: U32) -> VertexOutput {{
        let unit = quad_vertex(vertex_id);
        local = unit * rect_size;
        return VertexOutput {{
            clip_position: to_clip(rect_pos + unit * rect_size, viewport_size),
        }};
    }}

    fragment() -> Vec4F32 {{
        let p = local;
        {body}
    }}
}}
"#
    )
}

const SHAPES: &str = r#"
        let c = Vec2F32(32.0, 32.0);
        let mut d = 1000.0;
        if shape == 0.0 { d = sdf_circle(p, c, 20.0); }
        if shape == 1.0 { d = sdf_box(p, c, Vec2F32(20.0, 10.0), 4.0); }
        if shape == 2.0 { d = sdf_box_corners(p, c, Vec2F32(20.0, 20.0), Vec4F32(0.0, 20.0, 0.0, 20.0)); }
        if shape == 3.0 { d = sdf_hexagon(p, c, 20.0); }
        if shape == 4.0 { d = sdf_star(p, c, 24.0, 5.0, 0.4); }
        if shape == 5.0 { d = sdf_triangle(p, Vec2F32(8.0, 56.0), Vec2F32(56.0, 56.0), Vec2F32(32.0, 8.0)); }
        if shape == 6.0 { d = sdf_capsule(p, Vec2F32(12.0, 32.0), Vec2F32(52.0, 32.0), 6.0); }
        if shape == 7.0 { d = sdf_bezier(p, Vec2F32(8.0, 56.0), Vec2F32(32.0, -24.0), Vec2F32(56.0, 56.0)) - 3.0; }
        if shape == 8.0 { d = sdf_arc(p, c, 20.0, 3.1415927, 6.2831855, 6.0); }
        if shape == 9.0 { d = sdf_smooth_union(sdf_circle(p, Vec2F32(22.0, 32.0), 10.0), sdf_circle(p, Vec2F32(42.0, 32.0), 10.0), 8.0); }
        if shape == 10.0 { d = sdf_subtract(sdf_circle(p, c, 24.0), sdf_circle(p, c, 12.0)); }
        if shape == 11.0 { d = sdf_ellipse(p, c, Vec2F32(28.0, 12.0)); }
        if shape == 12.0 { d = sdf_onion(sdf_circle(p, c, 20.0), 4.0); }
        if shape == 13.0 { d = sdf_box(sdf_rotate(p, c, 0.7853982), c, Vec2F32(16.0, 4.0), 0.0); }
        if shape == 14.0 { d = sdf_circle(sdf_repeat(p, Vec2F32(16.0, 16.0)), Vec2F32(0.0, 0.0), 4.0); }
        if shape == 16.0 {
            let mut path = sdf_path_start();
            path = sdf_line_to(path, p, Vec2F32(12.0, 12.0), Vec2F32(52.0, 12.0));
            path = sdf_line_to(path, p, Vec2F32(52.0, 12.0), Vec2F32(52.0, 52.0));
            path = sdf_quad_to(path, p, Vec2F32(52.0, 52.0), Vec2F32(32.0, 72.0), Vec2F32(12.0, 52.0));
            path = sdf_line_to(path, p, Vec2F32(12.0, 52.0), Vec2F32(12.0, 12.0));
            d = sdf_path_nonzero(path);
        }
        if shape == 17.0 || shape == 18.0 {
            // A pentagram, its centre wound twice.
            let mut path = sdf_path_start();
            let mut prev = Vec2F32(32.0, 4.0);
            for i in 1..6 {
                let a = (i as F32) * 2.5132742;
                let next = Vec2F32(32.0 + 28.0 * sin(a), 32.0 - 28.0 * cos(a));
                path = sdf_line_to(path, p, prev, next);
                prev = next;
            }
            if shape == 17.0 { d = sdf_path_nonzero(path); } else { d = sdf_path_evenodd(path); }
        }
        if shape == 15.0 {
            let k = sdf_box_shadow(p, c, Vec2F32(16.0, 16.0), 4.0, 8.0);
            return sdf_paint(Vec4F32(1.0, 1.0, 1.0, 1.0), k);
        }
        return sdf_paint(Vec4F32(1.0, 1.0, 1.0, 1.0), sdf_cover(d, 1.0));
"#;

/// The coverage `shape` paints at each of `points`.
fn covered(program: &Program, shape: f32, points: &[[u32; 2]]) -> Vec<f32> {
    let uniforms = [Value::floats(&[64.0, 64.0]), Value::f32(0.0)];
    let bindings = Bindings {
        uniforms: &uniforms,
        textures: &[],
        samplers: &[],
    };
    let instance = vec![
        Value::floats(&[0.0, 0.0]),
        Value::floats(&[64.0, 64.0]),
        Value::f32(shape),
    ];
    let mut raster = Raster::new(64, 64, [0.0; 4]);
    raster.draw(
        program,
        &bindings,
        &[instance],
        BlendMode::PremultipliedOver,
    );
    points
        .iter()
        .map(|&[x, y]| raster.pixels[(y * 64 + x) as usize][3])
        .collect()
}

#[test]
fn only_the_named_functions_come_in() {
    let p = program(&brush("", SHAPES));
    let names: Vec<&str> = p.functions.iter().map(|f| &*f.name).collect();
    // `sdf_capsule` brings `sdf_segment`, `sdf_box_shadow` brings `sdf_box`.
    for name in [
        "sdf_circle",
        "sdf_segment",
        "sdf_capsule",
        "sdf_star",
        "sdf_box_shadow",
    ] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
    for name in ["sdf_glow", "sdf_stroke", "sdf_fill", "sdf_intersect"] {
        assert!(!names.contains(&name), "{name} came in unasked");
    }
    let plain = program(&brush("", "return Vec4F32(p.x, p.y, 0.0, 1.0);"));
    assert!(plain.functions.is_empty());
}

#[test]
fn a_shaders_own_function_wins() {
    let own = "fn sdf_circle(p: Vec2F32, c: Vec2F32, r: F32) -> F32 { return 5.0; }";
    let p = program(&brush(
        own,
        "return sdf_paint(Vec4F32(1.0, 1.0, 1.0, 1.0), sdf_cover(sdf_circle(p, p, 1.0), 1.0));",
    ));
    assert_eq!(
        p.functions.len(),
        3,
        "its circle, the library's paint and cover"
    );
    let p = program(&brush(
        own,
        "return Vec4F32(1.0, 1.0, 1.0, 1.0) * sdf_cover(sdf_circle(p, p, 1.0), 1.0);",
    ));
    assert_eq!(covered(&p, 0.0, &[[32, 32]]), [0.0]);
}

/// A shape, the points it covers and the points it does not.
type Case<'a> = (f32, &'a [[u32; 2]], &'a [[u32; 2]]);

#[test]
fn each_shape_covers_inside_and_not_outside() {
    let p = program(&brush("", SHAPES));
    let cases: &[Case] = &[
        (0.0, &[[32, 32], [32, 14]], &[[32, 10], [4, 4]]),
        (1.0, &[[32, 32], [50, 32]], &[[32, 45], [55, 32]]),
        (2.0, &[[13, 13], [50, 50]], &[[13, 50], [51, 13]]),
        (3.0, &[[32, 32], [32, 14]], &[[32, 8], [4, 32]]),
        (4.0, &[[32, 32], [32, 11]], &[[32, 4], [60, 60]]),
        (5.0, &[[32, 40], [12, 54]], &[[8, 8], [56, 8]]),
        (6.0, &[[32, 32], [8, 32]], &[[32, 42], [2, 32]]),
        (7.0, &[[32, 16], [9, 54]], &[[32, 40], [32, 4]]),
        (8.0, &[[32, 12], [12, 32]], &[[32, 52], [32, 32]]),
        (9.0, &[[32, 32], [14, 32]], &[[32, 44], [4, 32]]),
        (10.0, &[[32, 12], [12, 32]], &[[32, 32], [2, 2]]),
        (11.0, &[[32, 32], [58, 32]], &[[32, 48], [62, 32]]),
        (12.0, &[[32, 12], [52, 32]], &[[32, 32], [32, 4]]),
        (13.0, &[[32, 32], [40, 40]], &[[40, 24], [50, 32]]),
        (14.0, &[[16, 16], [48, 32]], &[[8, 8], [24, 24]]),
    ];
    for &(shape, inside, outside) in cases {
        for (point, c) in inside.iter().zip(covered(&p, shape, inside)) {
            assert!(c > 0.9, "shape {shape} at {point:?}: {c}");
        }
        for (point, c) in outside.iter().zip(covered(&p, shape, outside)) {
            assert!(c < 0.1, "shape {shape} outside at {point:?}: {c}");
        }
    }
    // A path of lines and a curve, filled.
    let path = covered(&p, 16.0, &[[32, 32], [32, 58], [8, 32], [32, 63]]);
    assert!(path[0] > 0.9 && path[1] > 0.9, "{path:?}");
    assert!(path[2] < 0.1 && path[3] < 0.1, "{path:?}");
    // The pentagram's centre is inside by nonzero, outside by even-odd; a
    // point fills either way.
    let points = [[32, 32], [32, 8]];
    let nonzero = covered(&p, 17.0, &points);
    let evenodd = covered(&p, 18.0, &points);
    assert!(nonzero[0] > 0.9 && nonzero[1] > 0.9, "{nonzero:?}");
    assert!(evenodd[0] < 0.1 && evenodd[1] > 0.9, "{evenodd:?}");
    // The shadow is full inside, half at the edge, gone far away.
    let shadow = covered(&p, 15.0, &[[32, 32], [48, 32], [63, 32]]);
    assert!(shadow[0] > 0.95, "{shadow:?}");
    assert!((shadow[1] - 0.5).abs() < 0.08, "{shadow:?}");
    assert!(shadow[2] < 0.05, "{shadow:?}");
}

#[test]
fn every_function_emits_for_every_target() {
    // Every library function named once, `fwidth` ones included.
    let body = r#"
        let c = Vec2F32(32.0, 32.0);
        let a = sdf_union(sdf_circle(p, c, 8.0), sdf_ellipse(p, c, Vec2F32(9.0, 4.0)));
        let b = sdf_intersect(sdf_box(p, c, c, 2.0), sdf_box_corners(p, c, c, Vec4F32(1.0, 2.0, 3.0, 4.0)));
        let e = sdf_smooth_subtract(sdf_capsule(p, c, p, 1.0), sdf_triangle(p, c, c * 0.5, p), 2.0);
        let f = sdf_smooth_intersect(sdf_hexagon(p, c, 4.0), sdf_star(p, c, 8.0, 5.0, 0.5), 1.0);
        let g = sdf_onion(sdf_arc(p, c, 8.0, 0.0, 2.0, 1.0), 1.0) + sdf_bezier(p, c, p, c * 2.0);
        let q = sdf_repeat(sdf_rotate(p, c, 0.5), Vec2F32(8.0, 8.0));
        let k = sdf_fill(a) + sdf_stroke(b, 1.0) + sdf_glow(e, 4.0) + sdf_soft(f, 2.0)
            + sdf_box_shadow(q, c, c, 2.0, 3.0) + sdf_cover(g, 1.0)
            + sdf_smooth_union(a, b, 1.0) + sdf_subtract(a, b);
        let mut path = sdf_path_start();
        path = sdf_line_to(path, p, c, q);
        path = sdf_quad_to(path, p, q, c * 0.5, c);
        let h = sdf_path_nonzero(path) + sdf_path_evenodd(path);
        return sdf_over(Vec4F32(0.0, 0.0, 0.0, 1.0), sdf_paint(Vec4F32(1.0, 0.5, 0.25, 1.0), k + h));
"#;
    let p = program(&brush("", body));
    assert_eq!(p.functions.len(), 33, "every library function");
    let interface = p.interface();
    for target in [Target::Msl, Target::Wgsl, Target::Hlsl, Target::Glsl] {
        assert!(!emit(&p, &interface, target).is_empty());
    }
}

#[test]
fn a_vertex_entry_cannot_call_a_derivative_through_a_function() {
    let source = r#"
shader S {
    vertex(vertex_id: U32) -> VertexOutput {
        let k = sdf_fill(1.0);
        return VertexOutput { clip_position: Vec4F32(k, 0.0, 0.0, 1.0) };
    }
    fragment() -> Vec4F32 {
        return Vec4F32(sdf_fill(1.0));
    }
}
"#;
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file(source, &origin);
    let errors: Vec<_> = compiled
        .errors()
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, "E8106");
    assert!(errors[0].1.contains("sdf_fill"), "{errors:?}");
}
