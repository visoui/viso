use super::super::{Camera, SceneFrame, Spot, vec3};
use super::*;

/// `n` lights over a 2 km square, of ranges 4–40 m and brightnesses over
/// two orders, a few spots and a few far-reaching ones among them.
fn city(n: usize) -> Vec<Light> {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 40) as f32 / (1u64 << 24) as f32
    };
    (0..n)
        .map(|k| {
            let range = 4.0 + next() * 36.0;
            Light {
                position: vec3(
                    next() * 2000.0 - 1000.0,
                    next() * 30.0,
                    next() * 2000.0 - 1000.0,
                ),
                color: [next(), next(), next()],
                intensity: 0.1 + next() * next() * 20.0,
                range: if k % 97 == 0 { range * 20.0 } else { range },
                spot: (k % 5 == 0).then(|| Spot {
                    direction: vec3(0.0, -1.0, 0.2),
                    inner: 0.3,
                    outer: 0.6,
                }),
                area: None,
                shadow: false,
                clearance: [0.0; 3],
            }
        })
        .collect()
}

/// The lights a fill would pick of `lights`, from `eye` toward `target`,
/// by weight: those of a frame pushed them all, and of one holding them
/// static.
fn picked(
    lights: &[Light],
    set: &StaticLights,
    eye: Vec3,
    target: Vec3,
) -> (Vec<Light>, Vec<Light>) {
    let camera = Camera {
        eye,
        target,
        far: 3000.0,
        ..Camera::default()
    };
    let frustum = Frustum::of(&camera.view_proj(16.0 / 9.0));
    let mut lit = Vec::new();
    SceneFrame::pick_lights(lights, &frustum, eye, &mut lit);
    let all: Vec<Light> = lit.iter().map(|&(_, i)| lights[i as usize]).collect();
    let mut offered = Vec::new();
    set.pick(&frustum, eye, &mut offered, &mut Vec::new());
    SceneFrame::pick_lights(&offered, &frustum, eye, &mut lit);
    let from_set: Vec<Light> = lit.iter().map(|&(_, i)| offered[i as usize]).collect();
    (all, from_set)
}

#[test]
fn a_static_set_picks_the_lights_every_light_would() {
    let lights = city(20_000);
    let set = StaticLights::new(lights.clone());
    assert_eq!(set.len(), lights.len());
    for (eye, target) in [
        (vec3(0.0, 2.0, 0.0), vec3(100.0, 0.0, 30.0)),
        (vec3(-900.0, 50.0, -900.0), vec3(0.0, 0.0, 0.0)),
        (vec3(400.0, 500.0, 0.0), vec3(400.0, 0.0, 1.0)),
        (vec3(3000.0, 10.0, 0.0), vec3(0.0, 0.0, 0.0)),
    ] {
        let (all, from_set) = picked(&lights, &set, eye, target);
        assert!(!all.is_empty());
        let sorted = |v: &[Light]| {
            let mut v: Vec<[u32; 3]> = v
                .iter()
                .map(|l| l.position.to_array().map(f32::to_bits))
                .collect();
            v.sort_unstable();
            v
        };
        assert_eq!(sorted(&all), sorted(&from_set), "{eye:?}");
    }
}

#[test]
fn a_fill_offered_a_static_set_takes_few_more_than_it_lights_with() {
    let lights = city(20_000);
    let set = StaticLights::new(lights.clone());
    let eye = vec3(0.0, 2.0, 0.0);
    let camera = Camera {
        eye,
        target: vec3(100.0, 0.0, 30.0),
        far: 3000.0,
        ..Camera::default()
    };
    let frustum = Frustum::of(&camera.view_proj(16.0 / 9.0));
    let mut offered = Vec::new();
    set.pick(&frustum, eye, &mut offered, &mut Vec::new());
    let mut lit = Vec::new();
    SceneFrame::pick_lights(&lights, &frustum, eye, &mut lit);
    let seen = lights
        .iter()
        .filter(|l| {
            let (c, r) = l.bounds();
            frustum.sees(c.to_array(), [r; 3])
        })
        .count();
    assert!(seen > 2 * MAX_LIGHTS, "{seen}");
    assert!(offered.len() < seen, "{} of {seen}", offered.len());
    // Nothing to light with, nothing offered.
    let none = StaticLights::new(Vec::new());
    assert!(none.is_empty());
    let mut out = Vec::new();
    none.pick(&frustum, eye, &mut out, &mut Vec::new());
    assert!(out.is_empty());
}
