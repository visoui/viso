use super::*;

fn close(a: &[f32], b: &[f32], tol: f32) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
}

#[test]
fn a_direction_and_its_place_on_the_grid_go_both_ways() {
    for g in [[0.5, 0.5], [0.0, 0.0], [1.0, 0.3], [0.2, 0.9], [0.75, 0.25]] {
        let d = impostor_direction(g);
        assert!(d[1] >= -1e-6, "{d:?}");
        assert!(close(&impostor_grid(d), &g, 1e-5), "{g:?}");
    }
    // The middle straight up, the corners and edges' middles the horizon.
    assert!(close(
        &impostor_direction([0.5, 0.5]),
        &[0.0, 1.0, 0.0],
        1e-6
    ));
    assert!(impostor_direction([1.0, 0.5])[1].abs() < 1e-6);
}

#[test]
fn a_views_basis_is_square_and_sees_along_it() {
    for d in [
        [0.0f32, 0.0, 1.0],
        [0.6, 0.0, 0.8],
        [0.0, 1.0, 0.0],
        [0.3, 0.9, -0.3],
    ] {
        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let d = [d[0] / l, d[1] / l, d[2] / l];
        let (r, u) = impostor_basis(d);
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        assert!(dot(r, d).abs() < 1e-5 && dot(u, d).abs() < 1e-5 && dot(r, u).abs() < 1e-5);
        assert!((dot(r, r) - 1.0).abs() < 1e-5 && (dot(u, u) - 1.0).abs() < 1e-5);
        // Right-handed: right × up toward the eye.
        let c = [
            r[1] * u[2] - r[2] * u[1],
            r[2] * u[0] - r[0] * u[2],
            r[0] * u[1] - r[1] * u[0],
        ];
        assert!(close(&c, &d, 1e-5), "{d:?}");
    }
    // Seen from in front, right is `+x` and up `+y`.
    let (r, u) = impostor_basis([0.0, 0.0, 1.0]);
    assert!(close(&r, &[1.0, 0.0, 0.0], 1e-6) && close(&u, &[0.0, 1.0, 0.0], 1e-6));
}

#[test]
fn the_three_views_about_a_direction_weigh_by_how_near_they_are() {
    let (at, w) = impostor_views([0.5, 0.5], 5);
    assert_eq!((at[0], w[0]), ([2, 2], 1.0));
    let (at, w) = impostor_views([0.3, 0.1], 5);
    assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-6 && w.iter().all(|&x| x >= 0.0));
    // 1.2, 0.4 on the grid: the lower triangle of cell (1, 0).
    assert_eq!(at, [[1, 0], [2, 0], [1, 1]]);
    assert!(close(&w, &[0.4, 0.2, 0.4], 1e-5), "{w:?}");
    let (at, w) = impostor_views([1.0, 1.0], 5);
    assert_eq!(at[0], [4, 4]);
    assert!(close(&w, &[1.0, 0.0, 0.0], 1e-6));
}

/// A perspective view from `eye` toward the origin, reversed depth,
/// column-major.
fn perspective(eye: [f32; 3]) -> [f32; 16] {
    let l = (eye[0] * eye[0] + eye[1] * eye[1] + eye[2] * eye[2]).sqrt();
    let z = eye.map(|c| c / l);
    let (x, y) = impostor_basis(z);
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (f, near) = (1.5, 0.1);
    // View rows, then clip = (f x, f y, near, -z_view) with w = -z_view.
    let mut m = [0.0; 16];
    for c in 0..3 {
        m[c * 4] = f * x[c];
        m[c * 4 + 1] = f * y[c];
        m[c * 4 + 3] = -z[c];
    }
    m[12] = -f * dot(x, eye);
    m[13] = -f * dot(y, eye);
    m[14] = near;
    m[15] = dot(z, eye);
    m
}

#[test]
fn the_eye_is_found_from_its_projection() {
    let eye = [3.0, 2.0, -4.0];
    let (got, point) = eye_of(&perspective(eye));
    assert!(point && close(&got, &eye, 1e-4), "{got:?}");
    // A jitter of its x and y moves it nowhere.
    let mut m = perspective(eye);
    for c in 0..4 {
        m[c * 4] += 0.01 * m[c * 4 + 3];
        m[c * 4 + 1] -= 0.02 * m[c * 4 + 3];
    }
    assert!(close(&eye_of(&m).0, &eye, 1e-4));
    // Orthographic, reversed: the direction its depth grows.
    let mut o = [0.0; 16];
    o[0] = 1.0;
    o[5] = 1.0;
    o[6] = 0.5;
    o[15] = 1.0;
    let (d, point) = eye_of(&o);
    assert!(!point && close(&d, &[0.0, 0.5, 0.0], 1e-6));
}

#[test]
fn a_corner_seen_along_a_view_falls_on_its_tiles_corner() {
    let mut frame = FrameUniforms::default();
    let material = MaterialUniforms {
        interior: [[0.0, 1.0, 0.0, 2.0], [5.0, 0.0, 0.0, 0.0]],
        ..MaterialUniforms::default()
    };
    let instance = SceneInstance {
        rows: [
            [1.0, 0.0, 0.0, 10.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        ..SceneInstance::default()
    };
    // From straight in front of its centre: the direction `+z`, the grid's
    // `(1, 0)`, view `(4, 0)`.
    frame.view_proj = perspective([10.0, 1.0, 50.0]);
    let c = impostor_corner(&frame, &material, &instance, [2.0, 3.0, -2.0]);
    assert!(close(&c.normal, &[0.0, 0.0, 1.0], 1e-3), "{c:?}");
    assert!(close(&c.position, &[2.0, 3.0, 0.0], 1e-2), "{c:?}");
    let k = impostor_dominant(c.weights);
    assert!(c.weights[k] > 0.99, "{c:?}");
    // Its top right corner, the tile's: (4 + 1) / 5 across, 0 down.
    assert!(close(&c.uv[k], &[1.0, 0.0], 1e-3), "{c:?}");
    // The view's eye moves off: the views mix, their weights summing to one.
    frame.view_proj = perspective([25.0, 20.0, 40.0]);
    let c = impostor_corner(&frame, &material, &instance, [-2.0, 3.0, 2.0]);
    assert!((c.weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    assert!(
        c.weights.iter().filter(|&&w| w > 0.01).count() >= 2,
        "{c:?}"
    );
}

#[test]
fn neighbouring_pixels_pick_the_views_as_much_as_they_weigh() {
    let mut picked = [0usize; 3];
    for y in 0..4 {
        for x in 0..4 {
            picked[impostor_pick([0.5, 0.25], [x as f32 + 0.5, y as f32 + 0.5])] += 1;
        }
    }
    assert_eq!(picked, [8, 4, 4]);
    assert_eq!(impostor_dominant([0.2, 0.5, 0.3]), 1);
}
