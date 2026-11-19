use super::*;

/// A lossless WebP of `rgba`, `w` texels across.
fn webp(rgba: &[u8], w: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image_webp::WebPEncoder::new(&mut out)
        .encode(
            rgba,
            w,
            rgba.len() as u32 / 4 / w,
            image_webp::ColorType::Rgba8,
        )
        .unwrap();
    out
}

/// A ZIP archive of `files`, each stored or, where `deflate`, deflated.
fn zip(files: &[(&str, Vec<u8>)], deflate: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let (method, packed) = if deflate {
            (8u16, miniz_oxide::deflate::compress_to_vec(data, 6))
        } else {
            (0, data.clone())
        };
        let local = out.len() as u32;
        let header = |sig: u32, central: bool| {
            let mut h = sig.to_le_bytes().to_vec();
            if central {
                h.extend(20u16.to_le_bytes());
            }
            h.extend(20u16.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(method.to_le_bytes());
            h.extend([0u8; 8]); // time, date, crc
            h.extend((packed.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes());
            if central {
                h.extend([0u8; 6]); // comment, disk, attributes
                h.extend(0u32.to_le_bytes());
                h.extend(local.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(header(0x0403_4b50, false));
        out.extend(&packed);
        central.extend(header(0x0201_4b50, true));
    }
    let at = out.len() as u32;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn nearest(book: &[f32], v: f32) -> u8 {
    (0..256)
        .min_by(|&a, &b| (book[a] - v).abs().total_cmp(&(book[b] - v).abs()))
        .unwrap() as u8
}

/// The files of a SOG of `splats` in `version`, 4 texels across.
fn sog(splats: &[Splat], version: u32) -> Vec<(&'static str, Vec<u8>)> {
    let n = splats.len().next_multiple_of(4);
    let scales: Vec<f32> = (0..256).map(|i| -6.0 + i as f32 * 7.0 / 255.0).collect();
    let colors: Vec<f32> = (0..256).map(|i| -2.0 + i as f32 * 4.0 / 255.0).collect();
    let log = |x: f32| x.signum() * x.abs().ln_1p();
    let (mins, maxs) = ([-3.0f32; 3], [3.0f32; 3]);
    let mut img = vec![vec![0u8; n * 4]; 5];
    for (i, s) in splats.iter().enumerate() {
        let t = i * 4;
        let p = s.position.to_array();
        let sc = s.scale.to_array();
        for c in 0..3 {
            let q = ((log(p[c]) - mins[c]) / (maxs[c] - mins[c]) * 65535.0).round() as u16;
            img[0][t + c] = q as u8;
            img[1][t + c] = (q >> 8) as u8;
            img[2][t + c] = nearest(&scales, sc[c].ln());
        }
        let r = s.rotation;
        let q = if r.w < 0.0 {
            [-r.w, -r.x, -r.y, -r.z]
        } else {
            [r.w, r.x, r.y, r.z]
        };
        if version >= 3 {
            let theta = q[0].min(1.0).acos();
            let k = if theta > 0.0 {
                theta / core::f32::consts::FRAC_PI_2 / theta.sin()
            } else {
                0.0
            };
            for c in 0..3 {
                img[3][t + c] = (q[c + 1] * k * 127.0 + 128.0).round() as u8;
            }
        } else {
            let largest = (0..4)
                .max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs()))
                .unwrap();
            let sign = q[largest].signum();
            let others: Vec<usize> = (0..4).filter(|&k| k != largest).collect();
            for (c, &k) in others.iter().enumerate() {
                let v = q[k] * sign / core::f32::consts::FRAC_1_SQRT_2;
                img[3][t + c] = ((v + 1.0) / 2.0 * 255.0).round() as u8;
            }
            img[3][t + 3] = 252 + largest as u8;
        }
        let linear = [s.color.r, s.color.g, s.color.b];
        for c in 0..3 {
            let srgb = if linear[c] <= 0.003_130_8 {
                linear[c] * 12.92
            } else {
                1.055 * linear[c].powf(1.0 / 2.4) - 0.055
            };
            img[4][t + c] = nearest(&colors, (srgb - 0.5) / SH_C0);
        }
        img[4][t + 3] = if version >= 3 {
            (s.color.a.sqrt() * 204.0).round() as u8
        } else {
            (s.color.a * 255.0).round() as u8
        };
    }
    let list = |v: &[f32]| {
        v.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let meta = format!(
        r#"{{"version":{version},"count":{},"means":{{"mins":[{}],"maxs":[{}],"files":["means_l.webp","means_u.webp"]}},"scales":{{"codebook":[{}],"files":["scales.webp"]}},"quats":{{"files":["quats.webp"]}},"sh0":{{"codebook":[{}],"files":["sh0.webp"]}}}}"#,
        splats.len(),
        list(&mins),
        list(&maxs),
        list(&scales),
        list(&colors)
    );
    let names = [
        "means_l.webp",
        "means_u.webp",
        "scales.webp",
        "quats.webp",
        "sh0.webp",
    ];
    let mut files = vec![("meta.json", meta.into_bytes())];
    files.extend(
        names
            .iter()
            .zip(&img)
            .map(|(&name, rgba)| (name, webp(rgba, 4))),
    );
    files
}

fn splats() -> Vec<Splat> {
    (0..6)
        .map(|i| {
            let k = i as f32;
            Splat {
                position: Vec3::new(k * 0.3 - 1.0, 0.5 - k * 0.1, k * k * 0.05),
                scale: Vec3::new(0.01 + k * 0.02, 0.05, 0.2),
                rotation: Quat::from_axis_angle(Vec3::new(1.0, k, 0.5).normalize(), k * 0.9),
                color: LinearStraight::new(0.2 + k * 0.1, 0.5, 0.9 - k * 0.1, 0.3 + k * 0.1),
            }
        })
        .collect()
}

/// Whether `got` is `want` to the archive's quantization.
fn close(got: &[Splat], want: &[Splat]) {
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want) {
        assert!((g.position - w.position).length() < 1e-3, "{g:?} {w:?}");
        let ratio = g
            .scale
            .to_array()
            .map(|s| s.ln())
            .iter()
            .zip(w.scale.to_array())
            .map(|(a, b)| (a - b.ln()).abs())
            .fold(0.0, f32::max);
        assert!(ratio < 0.02, "{g:?} {w:?}");
        assert!(g.rotation.dot(w.rotation).abs() > 0.999, "{g:?} {w:?}");
        for (a, b) in [
            (g.color.r, w.color.r),
            (g.color.g, w.color.g),
            (g.color.b, w.color.b),
        ] {
            assert!((a - b).abs() < 0.01, "{g:?} {w:?}");
        }
        assert!((g.color.a - w.color.a).abs() < 0.01, "{g:?} {w:?}");
    }
}

#[test]
fn an_archive_of_either_version_reads_back_its_splats() {
    let want = splats();
    for version in [2, 3] {
        for deflate in [false, true] {
            let got = read_sog(&zip(&sog(&want, version), deflate)).unwrap();
            close(&got.splats, &want);
            assert!(got.harmonics.is_none());
        }
    }
}

#[test]
fn its_files_read_as_files_of_their_own() {
    let files = sog(&splats(), 3);
    let got =
        read_sog_with(|name| files.iter().find(|f| f.0 == name).map(|f| f.1.clone())).unwrap();
    close(&got.splats, &splats());
}

#[test]
fn broken_archives_say_why() {
    assert_eq!(read_sog(b"not a zip"), Err(SogError::Archive));
    let mut files = sog(&splats(), 3);
    files.retain(|f| f.0 != "quats.webp");
    assert_eq!(
        read_sog(&zip(&files, false)),
        Err(SogError::Missing("quats.webp".into()))
    );
    let mut files = sog(&splats(), 3);
    files[0].1 = br#"{"version":9,"count":1}"#.to_vec();
    assert_eq!(read_sog(&zip(&files, false)), Err(SogError::Version(9)));
    let mut files = sog(&splats(), 3);
    files[5].1 = webp(&[0; 4], 1);
    assert_eq!(
        read_sog(&zip(&files, false)),
        Err(SogError::Image("sh0.webp".into()))
    );
}

/// `files` (a SOG of six splats) with higher harmonics of `bands`: a
/// palette of two entries, the first all `lo`, the second `hi`, the splats
/// labelled in turn (in two bytes, as either version reads them).
fn with_harmonics(
    mut files: Vec<(&'static str, Vec<u8>)>,
    bands: usize,
) -> Vec<(&'static str, Vec<u8>)> {
    let per = [3, 8, 15, 24][bands - 1];
    let book: Vec<f32> = (0..256).map(|i| -1.0 + i as f32 * 2.0 / 255.0).collect();
    let (lo, hi) = (64u8, 200u8);
    // 64 entries a row, two used.
    let width = 64 * per;
    let mut palette = vec![0u8; width * 4];
    for k in 0..per {
        palette[k * 4..k * 4 + 3].copy_from_slice(&[lo, lo, lo]);
        let t = (per + k) * 4;
        palette[t..t + 3].copy_from_slice(&[hi, lo, hi]);
    }
    for t in palette.chunks_mut(4) {
        t[3] = 255;
    }
    let mut labels = vec![0u8; 8 * 4];
    for i in 0..6 {
        labels[i * 4] = (i % 2) as u8;
        labels[i * 4 + 3] = 255;
    }
    let list = book
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let meta = String::from_utf8(files[0].1.clone()).unwrap();
    let meta = format!(
        r#"{},"shN":{{"count":2,"bands":{bands},"codebook":[{list}],"files":["shN_centroids.webp","shN_labels.webp"]}}}}"#,
        meta.strip_suffix('}').unwrap()
    );
    files[0].1 = meta.into_bytes();
    files.push(("shN_centroids.webp", webp(&palette, width as u32)));
    files.push(("shN_labels.webp", webp(&labels, 4)));
    files
}

#[test]
fn an_archives_higher_harmonics_read_back_through_its_palette() {
    let book = |i: u8| -1.0 + f32::from(i) * 2.0 / 255.0;
    for version in [2, 3] {
        for bands in [1, 3, 4] {
            let files = with_harmonics(sog(&splats(), version), bands);
            let got = read_sog(&zip(&files, true)).unwrap();
            close(&got.splats, &splats());
            let h = got.harmonics.expect("harmonics");
            // A fourth band is passed over.
            assert_eq!(h.degree(), bands.min(3) as u32);
            assert_eq!(h.len(), 6);
            for i in 0..6 {
                for k in 0..h.per_splat() {
                    let c = h.coefficient(i, k);
                    let want = if i % 2 == 0 {
                        [book(64); 3]
                    } else {
                        [book(200), book(64), book(200)]
                    };
                    for ch in 0..3 {
                        assert!((c[ch] - want[ch]).abs() < 0.01, "{version} {bands} {i} {k}");
                    }
                }
            }
        }
    }
}
