use super::*;

/// A sphere of `radius` at `at`: an icosahedron's faces halved along each
/// edge `levels` times.
fn ball(levels: u32, radius: f32, at: V) -> (Vec<V>, Vec<[u32; 3]>) {
    let t = (1.0 + sqrt(5.0)) / 2.0;
    let mut p: Vec<V> = alloc::vec![
        [-1.0, t, 0.0],
        [1.0, t, 0.0],
        [-1.0, -t, 0.0],
        [1.0, -t, 0.0],
        [0.0, -1.0, t],
        [0.0, 1.0, t],
        [0.0, -1.0, -t],
        [0.0, 1.0, -t],
        [t, 0.0, -1.0],
        [t, 0.0, 1.0],
        [-t, 0.0, -1.0],
        [-t, 0.0, 1.0],
    ];
    let mut f: Vec<[u32; 3]> = alloc::vec![
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    let norm = |v: V| scale(v, 1.0 / sqrt(dot(v, v)));
    for v in &mut p {
        *v = norm(*v);
    }
    for _ in 0..levels {
        let mut mid = alloc::collections::BTreeMap::new();
        let mut next = Vec::new();
        for t in &f {
            let mut m = |a: u32, b: u32| {
                *mid.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let (x, y) = (p[a as usize], p[b as usize]);
                    p.push(norm(scale(add(x, y), 0.5)));
                    p.len() as u32 - 1
                })
            };
            let (ab, bc, ca) = (m(t[0], t[1]), m(t[1], t[2]), m(t[2], t[0]));
            next.extend([[t[0], ab, ca], [t[1], bc, ab], [t[2], ca, bc], [ab, bc, ca]]);
        }
        f = next;
    }
    (p.iter().map(|&v| add(scale(v, radius), at)).collect(), f)
}

/// A cloth of `n` × `n` particles `side` metres across, flat in `x`–`y`
/// hanging from `y = top`.
fn cloth(n: usize, side: f32, top: f32) -> (Vec<V>, Vec<[u32; 3]>) {
    let step = side / (n - 1) as f32;
    let p = (0..n * n)
        .map(|k| [(k % n) as f32 * step, top - (k / n) as f32 * step, 0.0])
        .collect();
    let mut f = Vec::new();
    for j in 0..n - 1 {
        for i in 0..n - 1 {
            let a = (j * n + i) as u32;
            let (b, c, d) = (a + 1, a + n as u32, a + n as u32 + 1);
            f.extend([[a, c, b], [b, c, d]]);
        }
    }
    (p, f)
}

const GROUND: SoftCollider = SoftCollider::Plane {
    normal: [0.0, 1.0, 0.0],
    at: 0.0,
};
const G: V = [0.0, -9.81, 0.0];

#[test]
fn a_jelly_dropped_on_the_ground_keeps_its_volume_and_comes_to_rest_on_it() {
    let (p, f) = ball(2, 0.5, [0.0, 2.0, 0.0]);
    let mut body = SoftBody::of_mesh(&p, &f, 1.0, SoftMaterial::JELLY);
    let rest = body.rest_volume();
    assert!(rest > 0.45 && rest < 0.53, "{rest}");
    let mut lowest = f32::MAX;
    for _ in 0..480 {
        body.step(1.0 / 60.0, 10, G, &[GROUND]);
        let low = body.positions.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
        lowest = lowest.min(low);
        let v = body.volume();
        assert!((v - rest).abs() < rest * 0.08, "{v} against {rest}");
    }
    assert!(lowest > -0.01, "through the ground: {lowest}");
    // At rest: no particle moves a centimetre in half a second.
    let before = body.positions.clone();
    for _ in 0..30 {
        body.step(1.0 / 60.0, 10, G, &[GROUND]);
    }
    let moved = before
        .iter()
        .zip(&body.positions)
        .map(|(a, b)| sqrt(dot(sub(*a, *b), sub(*a, *b))))
        .fold(0.0f32, f32::max);
    assert!(moved < 0.01, "at rest: {moved}");
    let c = body.centre();
    assert!(c[1] > 0.35 && c[1] < 0.55, "resting on it: {c:?}");
    assert!(body.stretch().0 < 0.15, "{:?}", body.stretch());
}

#[test]
fn a_cloth_pinned_by_two_corners_hangs_without_stretching() {
    let n = 12;
    let (p, f) = cloth(n, 2.0, 3.0);
    let mut body = SoftBody::of_mesh(&p, &f, 0.5, SoftMaterial::CLOTH);
    body.pin(0, true, 0.0);
    body.pin(n - 1, true, 0.0);
    for _ in 0..180 {
        body.step(1.0 / 60.0, 12, G, &[]);
    }
    assert_eq!(body.positions[0], [0.0, 3.0, 0.0], "pinned");
    assert_eq!(body.positions[n - 1], [2.0, 3.0, 0.0]);
    // The free bottom corners hang below the top, no further than the cloth
    // reaches.
    let bottom = body.positions[n * (n - 1)];
    assert!(bottom[1] < 1.3 && bottom[1] > 0.9, "{bottom:?}");
    assert!(body.stretch().0 < 0.03, "{:?}", body.stretch());
}

#[test]
fn colliders_push_particles_out_and_hold_them() {
    let (p, f) = cloth(10, 2.0, 2.0);
    // Laid flat over a ball and a box, it drapes over both.
    let p: Vec<V> = p.iter().map(|q| [q[0] - 1.0, 1.5, q[1] - 1.0]).collect();
    let ball = SoftCollider::Sphere {
        centre: [0.0, 0.5, 0.0],
        radius: 0.5,
    };
    let block = SoftCollider::Box {
        centre: [0.8, 0.25, 0.8],
        half: [0.3, 0.25, 0.3],
    };
    let mut body = SoftBody::of_mesh(&p, &f, 0.5, SoftMaterial::CLOTH);
    for _ in 0..120 {
        body.step(1.0 / 60.0, 10, G, &[GROUND, ball, block]);
    }
    for q in &body.positions {
        for c in [GROUND, ball, block] {
            assert!(
                c.contact(*q).is_none_or(|(d, _)| d < 1e-3),
                "{q:?} in {c:?}"
            );
        }
    }
    let top = body.positions.iter().map(|q| q[1]).fold(f32::MIN, f32::max);
    assert!(top > 0.95, "draped over the ball: {top}");
}

#[test]
fn bodies_stepped_alike_land_alike() {
    let (p, f) = ball(1, 0.4, [0.1, 1.0, -0.2]);
    let mut a = SoftBody::of_mesh(&p, &f, 2.0, SoftMaterial::JELLY);
    let mut b = a.clone();
    for _ in 0..90 {
        a.step(1.0 / 60.0, 8, G, &[GROUND]);
        b.step(1.0 / 60.0, 8, G, &[GROUND]);
    }
    let bits =
        |s: &SoftBody| -> Vec<u32> { s.positions.iter().flatten().map(|v| v.to_bits()).collect() };
    assert_eq!(bits(&a), bits(&b));
}

#[test]
#[ignore]
fn how_long_a_step_of_a_jelly_takes() {
    let (p, f) = ball(3, 0.5, [0.0, 2.0, 0.0]);
    let skin = SoftMaterial {
        pressure: 0.0,
        ..SoftMaterial::JELLY
    };
    let mut bare = SoftBody::of_mesh(&p, &f, 1.0, skin);
    let t = std::time::Instant::now();
    for _ in 0..240 {
        bare.step(1.0 / 60.0, 10, G, &[GROUND]);
    }
    std::eprintln!("edges alone: {:?} a step", t.elapsed() / 240);
    let mut body = SoftBody::of_mesh(&p, &f, 1.0, SoftMaterial::JELLY);
    let steps = 240;
    let t = std::time::Instant::now();
    for _ in 0..steps {
        body.step(1.0 / 60.0, 10, G, &[GROUND]);
    }
    std::eprintln!(
        "{} particles, {} edges: {:?} a step of 10 substeps",
        body.positions.len(),
        body.edges.len(),
        t.elapsed() / steps
    );
}
