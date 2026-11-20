use super::*;

/// A PLY file of `rows`, each the values of `props` (float properties but
/// for those named `uchar`), as splat training writes it.
fn ply(props: &[&str], rows: &[Vec<f32>]) -> Vec<u8> {
    let mut out = format!(
        "ply\nformat binary_little_endian 1.0\ncomment made in a test\nelement vertex {}\n",
        rows.len()
    );
    for p in props {
        match p.strip_prefix("uchar ") {
            Some(name) => out += &format!("property uchar {name}\n"),
            None => out += &format!("property float {p}\n"),
        }
    }
    out += "end_header\n";
    let mut bytes = out.into_bytes();
    for row in rows {
        for (p, v) in props.iter().zip(row) {
            if p.starts_with("uchar ") {
                bytes.push(*v as u8);
            } else {
                bytes.extend(v.to_le_bytes());
            }
        }
    }
    bytes
}

const TRAINED: [&str; 17] = [
    "x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1",
    "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
];

#[test]
fn a_trained_splat_reads_back_as_its_gaussian() {
    let row = vec![
        1.0,
        -2.0,
        3.0, // centre
        0.0,
        0.0,
        1.0, // normal, passed over
        0.0,
        (1.0 - 0.5) / SH_C0,
        -0.5 / SH_C0, // colour: half grey, white, black
        0.0,          // opacity: a half
        0.0,
        -1.0,
        2.0f32.ln(), // scales: one, 1/e, two
        2.0,
        0.0,
        0.0,
        0.0, // a turn of none, not of unit length
    ];
    let splats = read_ply(&ply(&TRAINED, &[row])).unwrap().splats;
    assert_eq!(splats.len(), 1);
    let s = splats[0];
    assert_eq!(s.position, Vec3::new(1.0, -2.0, 3.0));
    assert!((s.scale.x - 1.0).abs() < 1e-6 && (s.scale.y - (-1.0f32).exp()).abs() < 1e-6);
    assert!((s.scale.z - 2.0).abs() < 1e-5);
    assert_eq!(s.rotation, Quat::IDENTITY);
    assert!((s.color.a - 0.5).abs() < 1e-6);
    assert!(
        (s.color.r - srgb_to_linear(0.5)).abs() < 1e-6,
        "{:?}",
        s.color
    );
    assert!(
        (s.color.g - 1.0).abs() < 1e-5 && s.color.b == 0.0,
        "{:?}",
        s.color
    );
}

#[test]
fn a_cloud_of_byte_colors_and_more_elements_reads() {
    let props = [
        "x",
        "y",
        "z",
        "uchar red",
        "uchar green",
        "uchar blue",
        "scale_0",
        "scale_1",
        "scale_2",
        "rot_0",
        "rot_1",
        "rot_2",
        "rot_3",
    ];
    let rows = vec![
        vec![
            0.0, 0.0, 0.0, 255.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
        ],
        vec![
            1.0, 1.0, 1.0, 0.0, 255.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
    ];
    let mut bytes = ply(&props, &rows);
    // An element after the vertices, its data after theirs.
    let at = bytes.windows(10).position(|w| w == b"end_header").unwrap();
    bytes.splice(
        at..at,
        b"element face 0\nproperty list uchar int vertex_indices\n"
            .iter()
            .copied(),
    );
    let splats = read_ply(&bytes).unwrap().splats;
    assert_eq!(splats.len(), 2);
    assert_eq!(splats[0].color, LinearStraight::new(1.0, 0.0, 0.0, 1.0));
    // `w x y z`: a half turn about `z`.
    assert_eq!(splats[1].rotation, Quat::new(0.0, 0.0, 1.0, 0.0));
}

#[test]
fn broken_files_say_why() {
    assert_eq!(read_ply(b"not a ply"), Err(PlyError::Header));
    let ascii = b"ply\nformat ascii 1.0\nelement vertex 0\nproperty float x\nend_header\n";
    assert_eq!(read_ply(ascii), Err(PlyError::Header));
    let no_scale = ply(
        &["x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2"],
        &[vec![0.0; 6]],
    );
    assert_eq!(read_ply(&no_scale), Err(PlyError::Missing("scale_0")));
    let mut short = ply(&TRAINED, &[vec![0.0; 17]]);
    short.truncate(short.len() - 1);
    assert_eq!(read_ply(&short), Err(PlyError::Short));
}

#[test]
fn a_sort_puts_the_farthest_first_and_keeps_every_splat() {
    // Along a slanted view, splats scattered by a hash.
    let mut h = 12345u32;
    let mut next = || {
        h ^= h << 13;
        h ^= h >> 17;
        h ^= h << 5;
        h as f32 / u32::MAX as f32 * 20.0 - 10.0
    };
    let splats: Vec<SceneInstance> = (0..5000)
        .map(|i| {
            let mut s = splat_instance(
                [next(), next(), next()],
                [0.1; 3],
                [0.0, 0.0, 0.0, 1.0],
                [1.0; 4],
            );
            s.color[3] = i as f32;
            s
        })
        .collect();
    let along = [0.6, 0.0, 0.8];
    let depth = |s: &SceneInstance| {
        s.rows[0][0] * along[0] + s.rows[0][1] * along[1] + s.rows[0][2] * along[2]
    };
    let mut out = Vec::new();
    sort_back_to_front(&splats, along, &mut out, &mut Vec::new());
    assert_eq!(out.len(), splats.len());
    // Each no nearer than the next, to the sixteen bits of the depths' range.
    let step = 40.0 / 65535.0;
    for w in out.windows(2) {
        assert!(
            depth(&w[0]) >= depth(&w[1]) - step,
            "{} {}",
            depth(&w[0]),
            depth(&w[1])
        );
    }
    let mut seen: Vec<u32> = out.iter().map(|s| s.color[3] as u32).collect();
    seen.sort_unstable();
    assert!(seen.iter().enumerate().all(|(i, &k)| i as u32 == k));
}

#[test]
#[ignore]
fn how_long_sorting_takes() {
    let mut h = 12345u32;
    let mut next = || {
        h ^= h << 13;
        h ^= h >> 17;
        h ^= h << 5;
        h as f32 / u32::MAX as f32 * 20.0 - 10.0
    };
    for n in [100_000, 1_000_000] {
        let splats: Vec<SceneInstance> = (0..n)
            .map(|_| {
                splat_instance(
                    [next(), next(), next()],
                    [0.1; 3],
                    [0.0, 0.0, 0.0, 1.0],
                    [1.0; 4],
                )
            })
            .collect();
        let (mut out, mut order) = (Vec::new(), Vec::new());
        for k in 0..4 {
            let t = std::time::Instant::now();
            sort_back_to_front(&splats, [0.6, k as f32 * 0.1, 0.8], &mut out, &mut order);
            println!(
                "{n} splats sorted in {:.2} ms",
                t.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}

#[test]
fn a_large_clouds_order_is_sorted_off_the_frame_and_drawn_when_done() {
    let mut gpu = viso_gpu::CpuRaster::new();
    let n = SORTED_IN_FRAME + 1;
    let splats: Vec<Splat> = (0..n)
        .map(|i| Splat {
            position: Vec3::new(i as f32 * 0.01, 0.0, 0.0),
            scale: Vec3::splat(0.01),
            rotation: Quat::IDENTITY,
            color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        })
        .collect();
    let eye = [0.0, 0.0, 10.0];
    let mut cloud = SplatCloud::new(&mut gpu, &splats, None).unwrap();
    // The first order sorted at once; the same view needs none, nor does a
    // move of the eye of a cloud colored the same every way.
    assert!(cloud.order(&mut gpu, [1.0, 0.0, 0.0], eye, None).wrote);
    assert!(!cloud.order(&mut gpu, [1.0, 0.0, 0.0], eye, None).wrote);
    assert!(
        !cloud
            .order(&mut gpu, [1.0, 0.0, 0.0], [5.0, 0.0, 10.0], None)
            .wrote
    );
    // Turned, drawn in the order it had until the new one is done.
    let back = [-1.0, 0.0, 0.0];
    assert!(!cloud.order(&mut gpu, back, eye, None).wrote);
    let wait = |cloud: &mut SplatCloud, gpu: &mut viso_gpu::CpuRaster, eye| {
        let start = std::time::Instant::now();
        while !cloud.order(gpu, back, eye, None).wrote {
            assert!(start.elapsed().as_secs() < 30, "the sort never finished");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    wait(&mut cloud, &mut gpu, eye);
    assert_eq!(cloud.sorted.map(|v| v.along), Some(back));
    assert!(!cloud.order(&mut gpu, back, eye, None).wrote);
    cloud.destroy(&mut gpu);
    // With higher harmonics, a move of the eye colors it again, a move
    // of less than a hundredth of the way to it does not.
    let coefficients = vec![[0.5, 0.0, 0.0]; n * 3];
    let h = SplatHarmonics::new(1, &coefficients).unwrap();
    let mut cloud = SplatCloud::new(&mut gpu, &splats, Some(&h)).unwrap();
    assert!(cloud.shaded());
    assert!(cloud.order(&mut gpu, back, eye, None).wrote);
    assert!(!cloud.order(&mut gpu, back, [0.0, 0.0, 10.01], None).wrote);
    let moved = [0.0, 3.0, 10.0];
    assert!(!cloud.order(&mut gpu, back, moved, None).wrote);
    wait(&mut cloud, &mut gpu, moved);
    assert_eq!(cloud.sorted.map(|v| v.eye), Some(moved));
    cloud.destroy(&mut gpu);
}

#[test]
fn a_trained_splats_higher_harmonics_read_back_by_channel() {
    // Degree one: three coefficients a channel, red's, then green's, then
    // blue's.
    let mut props = TRAINED.to_vec();
    let names: Vec<String> = (0..9).map(|k| format!("f_rest_{k}")).collect();
    props.extend(names.iter().map(String::as_str));
    let mut row = vec![0.0f32; 17];
    row[13] = 1.0;
    let rest = [0.5, -0.25, 0.1, 0.0, 0.3, 0.0, -0.4, 0.0, 0.2];
    row.extend(rest);
    let read = read_ply(&ply(&props, &[row.clone(), row])).unwrap();
    let h = read.harmonics.expect("harmonics");
    assert_eq!((h.degree(), h.per_splat(), h.len()), (1, 3, 2));
    for k in 0..3 {
        let c = h.coefficient(1, k);
        for ch in 0..3 {
            let want = rest[ch * 3 + k];
            assert!((c[ch] - want).abs() < 0.01, "{k} {ch}: {c:?}");
        }
    }
    // Fewer than a whole degree's: none.
    let mut props = TRAINED.to_vec();
    props.extend(["f_rest_0", "f_rest_1"]);
    let read = read_ply(&ply(&props, &[vec![0.0; 19]])).unwrap();
    assert!(read.harmonics.is_none());
}

#[test]
fn harmonics_color_a_splat_by_the_way_it_is_seen() {
    // Red along the first coefficient: `-y` from the eye adds it, `+y`
    // takes it away, across the way adds nothing.
    let h = SplatHarmonics::new(1, &[[1.0, 0.0, 0.0], [0.0; 3], [0.0; 3]]).unwrap();
    let c1 = 0.488_602_5;
    assert!((h.shade(0, [0.0, -1.0, 0.0])[0] - c1).abs() < 1e-3);
    assert!((h.shade(0, [0.0, 1.0, 0.0])[0] + c1).abs() < 1e-3);
    assert!(h.shade(0, [1.0, 0.0, 0.0])[0].abs() < 1e-6);
    assert!(SplatHarmonics::new(4, &[[0.0; 3]; 24]).is_none());
    assert!(SplatHarmonics::new(1, &[[0.0; 3]; 4]).is_none());
    // A cloud colors each splat as its eye sees it: from above, from
    // below, its base color between.
    let splats = vec![Splat {
        position: Vec3::ZERO,
        scale: Vec3::splat(0.1),
        rotation: Quat::IDENTITY,
        color: LinearStraight::new(srgb_to_linear(0.5), 0.0, 0.0, 1.0),
    }];
    let shading = Shading::new(&splats, Some(&h)).unwrap();
    let instances: Vec<SceneInstance> = splats.iter().map(Splat::instance).collect();
    let red = |eye: [f32; 3]| {
        let mut out = Vec::new();
        let view = View {
            along: [0.0, 0.0, 1.0],
            eye,
        };
        sort_and_color(
            &instances,
            Some(&shading),
            view,
            &mut out,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        out[0].color[0]
    };
    let (above, below) = (red([0.0, 5.0, 0.0]), red([0.0, -5.0, 0.0]));
    assert!((above - srgb_to_linear(0.5 + c1)).abs() < 2e-3, "{above}");
    assert!((below - srgb_to_linear(0.5 - c1)).abs() < 2e-3, "{below}");
    assert!((decode(0.5) - srgb_to_linear(0.5)).abs() < 1e-4);
}

#[test]
fn a_large_clouds_casters_are_made_off_the_frame_and_a_small_ones_at_once() {
    let mut gpu = viso_gpu::CpuRaster::new();
    let line = |n: usize| -> Vec<Splat> {
        (0..n)
            .map(|i| Splat {
                position: Vec3::new(i as f32 * 0.01, 0.0, 0.0),
                scale: Vec3::splat(0.01),
                rotation: Quat::IDENTITY,
                color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            })
            .collect()
    };
    let mut small = SplatCloud::new(&mut gpu, &line(100), None).unwrap();
    assert!(small.made_casters().is_some());
    assert!(small.casters(&mut gpu).is_some());
    small.destroy(&mut gpu);
    let mut large = SplatCloud::new(&mut gpu, &line(SORTED_IN_FRAME + 1), None).unwrap();
    let start = std::time::Instant::now();
    while large.casters(&mut gpu).is_none() {
        assert!(
            start.elapsed().as_secs() < 30,
            "its casters were never made"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let c = large.made_casters().unwrap();
    assert_eq!(
        c.levels[0].chunks.iter().map(|k| k.count).sum::<u32>(),
        large.len()
    );
    assert!(c.levels.len() > 1);
    large.destroy(&mut gpu);
}
