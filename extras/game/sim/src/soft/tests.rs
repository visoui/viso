use super::*;

/// A cloth of `n` × `n` particles `side` metres across, flat in `x`–`y`
/// hanging from `y = top`.
fn cloth(n: usize, side: f32, top: f32) -> (Vec<V>, Vec<[u32; 3]>) {
    sheet(n, n, side, side, [0.0, top, 0.0])
}

const GROUND: SoftCollider<'static> = SoftCollider::Plane {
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
fn a_body_following_its_goals_lags_them_then_settles_on_them() {
    let (p, f) = ball(2, 0.5, [0.0, 1.0, 0.0]);
    let mut body = SoftBody::of_mesh(&p, &f, 1.0, SoftMaterial::JELLY);
    let goals: Vec<V> = p.iter().map(|&q| add(q, [2.0, 0.0, 0.0])).collect();
    body.follow(&goals, 3.0);
    let mut lagged = false;
    // A jelly's: it wobbles a while.
    for k in 0..720 {
        body.step(1.0 / 60.0, 8, [0.0; 3], &[]);
        if k == 2 {
            let x = body.centre()[0];
            lagged = x > 0.0 && x < 2.0;
        }
    }
    assert!(lagged, "on its way at first");
    let c = body.centre();
    assert!(
        (c[0] - 2.0).abs() < 0.01 && (c[1] - 1.0).abs() < 0.01,
        "{c:?}"
    );
    assert!(body.motion() < 1e-4, "{}", body.motion());
}

#[test]
fn a_cloth_hung_in_the_wind_blows_along_it() {
    let n = 10;
    let (p, f) = cloth(n, 1.0, 2.0);
    let mut body = SoftBody::of_mesh(&p, &f, 0.5, SoftMaterial::CLOTH);
    for i in 0..n {
        body.pin(i, true, 0.0);
    }
    let still = body.clone();
    body.blow([0.0, 0.0, 6.0], 1.2);
    let mut calm = still.clone();
    for _ in 0..240 {
        body.step(1.0 / 60.0, 8, G, &[]);
        calm.step(1.0 / 60.0, 8, G, &[]);
    }
    let bottom = |b: &SoftBody| b.positions[n * n - n / 2][2];
    assert!(bottom(&calm).abs() < 0.01, "{}", bottom(&calm));
    assert!(bottom(&body) > 0.2, "blown out: {}", bottom(&body));
    // Not along the wind: no push.
    let mut along = still.clone();
    along.blow([3.0, 0.0, 0.0], 1.2);
    for _ in 0..60 {
        along.step(1.0 / 60.0, 8, G, &[]);
    }
    assert!(bottom(&along).abs() < 0.01);
    let mut pushed = still;
    pushed.push([0.0, 0.0, 1.0]);
    pushed.step(1.0 / 60.0, 8, [0.0; 3], &[]);
    assert!(pushed.positions[0][2] == 0.0 && pushed.positions[n * n - 1][2] > 0.0);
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
