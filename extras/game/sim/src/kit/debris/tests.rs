use super::*;

fn spec() -> BurstSpec {
    BurstSpec {
        at: [1.0, 2.0, -3.0],
        count: 40,
        size: 0.3,
        speed: 6.0,
        color: [0.5, 0.4, 0.3],
    }
}

fn started(seed: u64, age: f32, ground: Option<f32>) -> Debris {
    let mut d = Debris::default();
    d.ask(spec(), seed, age);
    // With no ground, it waits for one before it falls.
    while d.bursts.is_empty() {
        d.start(0.1, |_| ground);
    }
    d
}

fn chunks(d: &Debris) -> Vec<DebrisChunk> {
    d.chunks().collect()
}

#[test]
fn a_burst_shown_at_an_age_is_the_one_grown_to_it() {
    let mut grown = started(7, 0.0, Some(0.0));
    let mut age = 0.0f32;
    for _ in 0..97 {
        grown.advance(1.0 / 60.0);
        age += 1.0 / 60.0;
    }
    let seeked = started(7, age, Some(0.0));
    assert_eq!(chunks(&grown), chunks(&seeked));
    assert_eq!(chunks(&grown).len(), 40);
    assert_ne!(
        chunks(&started(8, age, Some(0.0))),
        chunks(&seeked),
        "another seed"
    );
}

#[test]
fn chunks_bounce_lower_each_time_rest_on_the_ground_and_go() {
    let d = started(3, 0.0, Some(0.5));
    let burst = &d.bursts[0];
    for c in &burst.chunks {
        let arcs = &c.arcs[..c.len as usize];
        assert!(c.rest.is_some() && arcs.len() >= 2);
        // Each bounce sends it up slower than the one before.
        for w in arcs[1..].windows(2) {
            assert!(w[1].v[1] < w[0].v[1] + 1e-6, "{:?}", arcs);
        }
        let low = c.half.iter().copied().fold(f32::MAX, f32::min);
        let mut t = 0.0;
        while let Some(at) = c.at(t) {
            if at.half == c.half {
                assert!(at.at[1] >= 0.5 + low - 1e-3, "{t}: {:?}", at.at);
            }
            t += 1.0 / 120.0;
        }
        assert!((t - c.end()).abs() < 0.01, "gone at its end");
        // At rest, still.
        let rest = c.rest.unwrap();
        assert_eq!(c.at(rest + 0.1).unwrap().at, c.at(rest + 1.0).unwrap().at);
    }
    let mut d = d;
    d.advance(burst_end(&d) + 0.01);
    assert_eq!(d.len(), 0);
    assert_eq!(d.chunks().count(), 0);
}

fn burst_end(d: &Debris) -> f32 {
    d.bursts[0].end
}

#[test]
fn with_no_ground_under_it_a_burst_falls_away() {
    let mut d = started(3, 0.0, None);
    d.advance(1.0);
    assert!(chunks(&d).iter().all(|c| c.at[1] < 2.0 + 6.0));
    d.advance(FALL);
    assert_eq!(d.len(), 0);
}

#[test]
fn the_stage_holds_so_many_chunks_and_no_more() {
    let mut d = Debris::default();
    for seed in 0..40 {
        d.ask(
            BurstSpec {
                count: 200,
                ..spec()
            },
            seed,
            0.0,
        );
    }
    d.start(0.0, |_| Some(0.0));
    assert_eq!(d.len(), MAX_DEBRIS);
}

#[test]
#[ignore]
fn how_long_a_frame_of_full_debris_takes() {
    let mut d = Debris::default();
    let t = std::time::Instant::now();
    for seed in 0..4 {
        d.ask(
            BurstSpec {
                count: 256,
                ..spec()
            },
            seed,
            0.0,
        );
    }
    d.start(0.0, |_| Some(0.0));
    let made = t.elapsed();
    let frames = 600;
    let t = std::time::Instant::now();
    let mut sum = 0.0;
    for _ in 0..frames {
        d.advance(1.0 / 600.0);
        sum += d.chunks().map(|c| c.at[1]).sum::<f32>();
    }
    eprintln!(
        "{} chunks made in {made:?}, {:?} a frame ({sum})",
        d.len(),
        t.elapsed() / frames
    );
}
