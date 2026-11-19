use super::*;

/// A sphere of `rings` rings and twice as many columns, unit radius, about
/// `(0, 1, 0)`.
fn sphere(rings: u32) -> (Vec<SceneVertex>, Vec<u32>) {
    let cols = rings * 2;
    let mut vertices = Vec::new();
    for i in 0..=rings {
        let phi = core::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=cols {
            let theta = core::f32::consts::TAU * j as f32 / cols as f32;
            let n = [phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()];
            vertices.push(SceneVertex {
                position: [n[0], n[1] + 1.0, n[2]],
                normal: n,
                uv: [j as f32 / cols as f32, i as f32 / rings as f32],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        }
    }
    let mut indices = Vec::new();
    for i in 0..rings {
        for j in 0..cols {
            let a = i * (cols + 1) + j;
            let b = a + cols + 1;
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (vertices, indices)
}

fn texel(img: &ModelImage, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * img.width + x) * 4) as usize;
    [
        img.rgba[at],
        img.rgba[at + 1],
        img.rgba[at + 2],
        img.rgba[at + 3],
    ]
}

#[test]
fn a_spheres_pictures_are_discs_facing_their_eye() {
    let (vertices, indices) = sphere(16);
    let look = ImpostorLook {
        base_color: LinearStraight::new(0.5, 0.25, 1.0, 1.0),
        ..ImpostorLook::default()
    };
    let imp = bake_impostor(&vertices, &indices, &look, 4, 32).unwrap();
    assert_eq!((imp.views, imp.tile, imp.albedo.width), (4, 32, 128));
    assert!((imp.centre - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-4);
    assert!((imp.radius - 1.0).abs() < 0.01, "{}", imp.radius);
    assert_eq!(imp.albedo.mips.len(), 7);
    for (i, j) in [(0, 0), (1, 2), (3, 3)] {
        let (x, y) = (i * 32 + 16, j * 32 + 16);
        // The middle: covered, its color, its normal toward the eye.
        let a = texel(&imp.albedo, x, y);
        assert_eq!(a[3], 255);
        assert_eq!(a[0], srgb::encode(0.5));
        assert_eq!(a[1], srgb::encode(0.25));
        let n = texel(&imp.normal, x, y);
        assert!(
            n[0].abs_diff(128) <= 8 && n[1].abs_diff(128) <= 8 && n[2] >= 250,
            "{n:?}"
        );
        // Halfway right, the normal turned right; up, turned up.
        let n = texel(&imp.normal, x + 8, y);
        assert!(n[0] > 160 && n[1].abs_diff(128) <= 8, "{n:?}");
        let n = texel(&imp.normal, x, y - 8);
        assert!(n[1] > 160 && n[0].abs_diff(128) <= 8, "{n:?}");
        // The corner: empty, its color filled from the disc.
        let c = texel(&imp.albedo, i * 32, j * 32);
        assert_eq!(c[3], 0);
        assert!(c[2] > 200, "{c:?}");
    }
    let covered = imp
        .albedo
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|t| t[3] > 127)
        .count() as f32;
    let disc = 16.0 * core::f32::consts::PI * 16.0 * 16.0;
    assert!((covered / disc - 1.0).abs() < 0.03, "{covered} {disc}");
}

#[test]
fn a_masked_look_cuts_where_its_map_is_clear() {
    // A quad facing +z, its map's left half clear.
    let quad = |x: f32, y: f32, u: f32, v: f32| SceneVertex {
        position: [x, y, 0.0],
        normal: [0.0, 0.0, 1.0],
        uv: [u, v],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let vertices = [
        quad(-1.0, -1.0, 0.0, 1.0),
        quad(1.0, -1.0, 1.0, 1.0),
        quad(1.0, 1.0, 1.0, 0.0),
        quad(-1.0, 1.0, 0.0, 0.0),
    ];
    let mut rgba = vec![255u8; 4 * 4 * 4];
    for y in 0..4 {
        for x in 0..2 {
            rgba[(y * 4 + x) * 4 + 3] = 0;
        }
    }
    let map = ModelImage {
        width: 4,
        height: 4,
        rgba,
        kind: ImageKind::Color,
        mips: Vec::new(),
        encoded: None,
    };
    let look = ImpostorLook {
        color: Some(&map),
        cutoff: 0.5,
        double_sided: true,
        ..ImpostorLook::default()
    };
    let imp = bake_impostor(&vertices, &[0, 1, 2, 0, 2, 3], &look, 3, 64).unwrap();
    // The view from the front, grid (1, 0) of 3: view (2, 0).
    let (x0, y0) = (2 * 64, 0);
    let left = texel(&imp.albedo, x0 + 20, y0 + 32);
    let right = texel(&imp.albedo, x0 + 44, y0 + 32);
    assert_eq!((left[3], right[3]), (0, 255), "{left:?} {right:?}");
    // Seen from behind (no view looks from behind: the hemisphere's edge
    // sees it side on), drawn both sides: none of its texels is half cut.
    assert!(
        imp.albedo
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|t| t[3] == 0 || t[3] >= 127)
    );
}

#[test]
fn nothing_to_bake_bakes_nothing() {
    assert!(bake_impostor(&[], &[], &ImpostorLook::default(), 8, 64).is_none());
}
