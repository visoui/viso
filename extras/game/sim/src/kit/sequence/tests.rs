use super::*;

fn shot(at: f32, eye: [f32; 3], cut: bool) -> Shot {
    Shot {
        at,
        eye,
        look: [0.0; 3],
        fov: 0.0,
        on: None,
        cut,
    }
}

fn script(shots: &[Shot]) -> Script {
    Script {
        shots: shots.to_vec(),
        ..Script::default()
    }
}

fn eye(s: &Script, t: f32) -> [f32; 3] {
    s.shot_at(t, 60.0, |_| [0.0; 3]).expect("a shot").0
}

#[test]
fn two_shots_ease_out_of_the_first_and_into_the_second() {
    let s = script(&[
        shot(1.0, [0.0; 3], false),
        shot(3.0, [4.0, 0.0, 0.0], false),
    ]);
    assert_eq!(eye(&s, 0.0), [0.0; 3], "held before the first");
    assert_eq!(eye(&s, 1.0), [0.0; 3]);
    assert!((eye(&s, 2.0)[0] - 2.0).abs() < 1e-6, "halfway at half time");
    assert_eq!(eye(&s, 3.0), [4.0, 0.0, 0.0]);
    assert_eq!(eye(&s, 9.0), [4.0, 0.0, 0.0], "held after the last");
    // Still at either end, moving fastest between.
    let speed = |t: f32| (eye(&s, t + 0.01)[0] - eye(&s, t)[0]) / 0.01;
    assert!(
        speed(1.0) < 0.1 && speed(2.99) < 0.1,
        "{} {}",
        speed(1.0),
        speed(2.99)
    );
    assert!(speed(2.0) > 2.5, "{}", speed(2.0));
}

#[test]
fn a_path_through_shots_keeps_its_speed_through_each() {
    let s = script(&[
        shot(0.0, [0.0; 3], false),
        shot(1.0, [1.0, 1.0, 0.0], false),
        shot(3.0, [4.0, 0.0, 2.0], false),
        shot(4.0, [4.0, 3.0, 2.0], false),
    ]);
    for at in [1.0, 3.0] {
        let (a, b, c) = (eye(&s, at - 1e-3), eye(&s, at), eye(&s, at + 1e-3));
        for k in 0..3 {
            let (before, after) = ((b[k] - a[k]) / 1e-3, (c[k] - b[k]) / 1e-3);
            assert!((before - after).abs() < 0.02, "{at} {k}: {before} {after}");
        }
    }
}

#[test]
fn a_cut_holds_the_shot_before_it_then_jumps() {
    let s = script(&[
        shot(0.0, [0.0; 3], false),
        shot(1.0, [2.0, 0.0, 0.0], false),
        shot(2.0, [9.0, 0.0, 0.0], true),
        shot(3.0, [10.0, 0.0, 0.0], false),
    ]);
    assert_eq!(eye(&s, 1.5), [2.0, 0.0, 0.0]);
    assert_eq!(eye(&s, 2.0), [9.0, 0.0, 0.0]);
    // The path before the cut ends still, as the one after it starts.
    let v = |t: f32| (eye(&s, t + 1e-3)[0] - eye(&s, t)[0]) / 1e-3;
    assert!(v(1.0 - 1e-3).abs() < 0.05 && v(2.0).abs() < 0.05);
}

#[test]
fn a_shot_on_a_role_moves_with_it_and_its_fov_is_its_own() {
    let mut s = script(&[Shot {
        on: Some(0),
        fov: 35.0,
        look: [0.0, 1.0, 0.0],
        ..shot(0.0, [0.0, 2.0, 5.0], false)
    }]);
    s.roles.push("hero".into());
    let (eye, look, fov) = s
        .shot_at(0.5, 60.0, |r| {
            if r == Some(0) {
                [10.0, 0.0, 0.0]
            } else {
                [0.0; 3]
            }
        })
        .unwrap();
    assert_eq!((eye, look, fov), ([10.0, 2.0, 5.0], [10.0, 1.0, 0.0], 35.0));
    assert!(Script::default().shot_at(0.0, 60.0, |_| [0.0; 3]).is_none());
}

#[test]
fn ramps_go_from_what_was_and_a_later_one_takes_over() {
    let s = Script {
        bars: alloc::vec![
            Ramp {
                at: 0.0,
                seconds: 1.0,
                to: 0.2
            },
            Ramp {
                at: 3.0,
                seconds: 2.0,
                to: 0.0
            },
            Ramp {
                at: 3.5,
                seconds: 0.0,
                to: 0.4
            },
        ],
        ..Script::default()
    };
    assert_eq!(s.bars_at(0.0, 0.1), 0.1);
    assert!((s.bars_at(0.5, 0.1) - 0.15).abs() < 1e-6);
    assert_eq!(s.bars_at(2.0, 0.1), 0.2);
    // The second ramp went from 0.2 to 0.0 a quarter of its way when the
    // third, at once, took over.
    assert_eq!(s.bars_at(3.5, 0.1), 0.4);
    assert_eq!(s.bars_at(9.0, 0.1), 0.4);
    assert!((s.seconds() - 5.0).abs() < 1e-6);
}

#[test]
fn the_view_eases_over_from_the_game_camera_and_back() {
    let s = Script {
        blend: [1.0, 2.0],
        end: Some(10.0),
        ..script(&[shot(0.0, [0.0; 3], false)])
    };
    assert_eq!(s.weight_at(0.0, 10.0), 0.0);
    assert_eq!(s.weight_at(0.5, 10.0), 0.5);
    assert_eq!(s.weight_at(5.0, 10.0), 1.0);
    assert_eq!(s.weight_at(9.0, 10.0), 0.5);
    assert_eq!(s.weight_at(10.0, 10.0), 0.0);
    let game = CameraView {
        eye: Vec3::new(0.0, 10.0, 0.0),
        target: Vec3::ZERO,
        up: Vec3::new(0.0, 0.0, -1.0),
        fov: 40.0,
        ortho: 0.0,
        flat: false,
        near: 0.1,
        far: 100.0,
    };
    let v = blended(game, [4.0, 10.0, 0.0], [4.0, 0.0, 0.0], 80.0, 0.5);
    assert_eq!(v.eye, Vec3::new(2.0, 10.0, 0.0));
    assert_eq!(v.fov, 60.0);
    assert!((v.up.length() - 1.0).abs() < 1e-6);
}

#[test]
#[ignore]
fn how_long_a_frame_of_a_sequence_takes() {
    let mut s = Script::default();
    for k in 0..64 {
        let at = k as f32 * 0.5;
        s.shots.push(shot(at, [at, 1.0, -at], k % 8 == 0));
        s.beats.push((at, Beat::Sound(Sfx::Coin)));
        s.fades.push(Ramp {
            at,
            seconds: 0.25,
            to: [0.0, 0.0, 0.0, 0.5],
        });
    }
    let sequence = Sequence::new(s);
    let game = CameraView {
        eye: Vec3::new(0.0, 10.0, 0.0),
        target: Vec3::ZERO,
        up: Vec3::new(0.0, 1.0, 0.0),
        fov: 60.0,
        ortho: 0.0,
        flat: false,
        near: 0.1,
        far: 100.0,
    };
    let frames = 1920;
    let t = std::time::Instant::now();
    let mut player = Player::new(&sequence, [0.0; 4], 0.0);
    let mut fired = 0;
    for _ in 0..frames {
        player.step(1.0 / 60.0, game, |_| None, &mut |_| fired += 1);
        core::hint::black_box(player.look());
    }
    eprintln!("{:?} a frame, {fired} beats", t.elapsed() / frames);
}

#[test]
fn a_shots_field_of_view_is_held_in_range_and_zero_is_the_games() {
    assert_eq!(field_of_view(50.0).unwrap(), 50.0);
    assert_eq!(field_of_view(5.0).unwrap(), 20.0);
    assert_eq!(field_of_view(400.0).unwrap(), 120.0);
    assert_eq!(field_of_view(0.0).unwrap(), 0.0);
    assert!(field_of_view(f64::INFINITY).is_err());
    assert!(field_of_view(f64::NAN).is_err());
}
