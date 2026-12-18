//! Tests: files written by the format's reference library, decoded to the
//! values its reader gives; files written here with every codec's test
//! encoder; the layers, windows and orders a file may have; and broken
//! files, which must be errors and never panics.

use super::header::{Part, Sample};
use super::*;
use crate::hdr::{f32_to_f16, f32_to_f16_clamped};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/hdr/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// FNV-1a over the texels' bits, little-endian.
fn hash(texels: &[[f32; 4]]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in texels.iter().flatten().flat_map(|v| v.to_le_bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Files the reference library wrote (13 × 34 unless said, half R and A,
/// float G, uint B in the `mixed` ones; half RGBA in the others), with the
/// size and the hash of the texels its reader gives for them.
const REFERENCE: [(&str, u32, u32, u64); 17] = [
    ("mixed_none.exr", 13, 34, 0x24de_820f_9593_7b3b),
    ("mixed_rle.exr", 13, 34, 0x24de_820f_9593_7b3b),
    ("mixed_zips.exr", 13, 34, 0x24de_820f_9593_7b3b),
    ("mixed_zip.exr", 13, 34, 0x24de_820f_9593_7b3b),
    ("mixed_piz.exr", 13, 34, 0x24de_820f_9593_7b3b),
    ("mixed_pxr24.exr", 13, 34, 0x0f68_4d15_11b8_99e6),
    ("mixed_b44.exr", 13, 34, 0x68be_2aca_72e2_68a3),
    ("mixed_b44a.exr", 13, 34, 0x10e6_9c3b_f91c_92c6),
    ("mixed_dwaa.exr", 13, 34, 0x975b_75d9_c7ef_aa19),
    ("mixed_dwab.exr", 13, 34, 0x0703_4dbd_b664_ade9),
    ("rgb_dwaa.exr", 13, 34, 0x9f30_dc76_ecf5_bb3b),
    ("rgb_dwab.exr", 13, 34, 0x8b7c_0c4c_c287_0700),
    // The `mixed` pixels, lines stored last first.
    ("decreasing_zip.exr", 13, 34, 0x24de_820f_9593_7b3b),
    // The `mixed` pixels in 16 × 8 tiles stored in random order.
    ("tiled_random_piz.exr", 13, 34, 0x24de_820f_9593_7b3b),
    // 8 × 16 tiles, mipmapped, the levels rounded up.
    ("tiled_mip_zip.exr", 13, 34, 0xc943_94f3_897f_fb14),
    // Luminance and 2 × 2 chroma, the data window at (-4, 6) inside a
    // larger display window.
    ("yc_window.exr", 30, 22, 0x632c_b367_89a9_efc6),
    // A part of depth alone, then RGB with named layers.
    ("multipart.exr", 9, 7, 0),
];

#[test]
fn reference_files_decode_to_the_reference_readers_values() {
    for (name, w, h, want) in REFERENCE {
        let bytes = fixture(name);
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((image.width, image.height), (w, h), "{name}");
        assert_eq!(image.texels.len(), (w * h) as usize, "{name}");
        // The lossy codecs' arithmetic and luminance-chroma's are the
        // reference reader's where a multiply-add rounds once, as it does
        // there; a target without one rounds twice, and lands a bit off.
        let computed = name.contains("dwa") || name.starts_with("yc_");
        let fused = cfg!(any(target_arch = "aarch64", target_feature = "fma"));
        if want != 0 && (fused || !computed) {
            assert_eq!(hash(&image.texels), want, "{name}");
        }
        // The half texels are the float ones rounded, HALF channels kept.
        let (hw, hh, halves) = decode_half(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((hw, hh), (w, h));
        for (t, half) in image.texels.iter().zip(&halves) {
            assert_eq!(t.map(f32_to_f16_clamped), *half, "{name}");
        }
        assert_eq!(
            crate::hdr::decode_hdr(&bytes).as_ref(),
            Ok(&image),
            "{name}"
        );
    }
}

#[test]
fn the_data_window_and_its_offset_are_the_image() {
    // The luminance-chroma reference file's window starts at (-4, 6); its
    // first texel is the writer's pixel (0, 0), not the display window's.
    let image = decode(&fixture("yc_window.exr")).unwrap();
    assert_eq!((image.width, image.height), (30, 22));
    let file = Exr::new(&[("G", Sample::Half), ("R", Sample::Half)]).window(-3, 5, 6, 9);
    let image =
        decode(&file.write(|c, x, y| half(if c == 1 { x as f32 } else { y as f32 }))).unwrap();
    assert_eq!((image.width, image.height), (10, 5));
    assert_eq!(image.texels[0], [-3.0, 5.0, 0.0, 1.0]);
    assert_eq!(image.texels[10 * 4 + 9], [6.0, 9.0, 0.0, 1.0]);
}

#[test]
fn named_layers_are_listed_and_chosen_by_name() {
    let bytes = fixture("multipart.exr");
    // The depth part makes no image; the beauty part's unnamed layer is
    // named after the part.
    assert_eq!(layers(&bytes).unwrap(), ["beauty", "diffuse", "gray"]);
    let image = decode(&bytes).unwrap();
    assert_eq!(
        image.texels[2 * 9 + 4],
        [0.5, 2.0 / 6.0_f32, 0.25, 1.0].map(crate::hdr::round_to_half)
    );
    assert_eq!(decode_layer(&bytes, "beauty").unwrap(), image);
    assert_eq!(decode_layer(&bytes, "").unwrap(), image);
    // Red and green but no blue: blue is 0, alpha 1.
    let diffuse = decode_layer(&bytes, "diffuse").unwrap();
    assert!(diffuse.texels.iter().all(|t| *t == [2.0, 3.0, 0.0, 1.0]));
    let gray = decode_layer(&bytes, "gray").unwrap();
    assert!(gray.texels.iter().all(|t| *t == [0.5, 0.5, 0.5, 1.0]));
    let Err(AssetError::Decode(why)) = decode_layer(&bytes, "specular") else {
        panic!("a missing layer decodes");
    };
    assert!(why.contains("\"diffuse\""), "{why}");

    // A single part: the unnamed layer is "".
    let file = Exr::new(&[
        ("A", Sample::Half),
        ("B", Sample::Half),
        ("layer.B", Sample::Float),
        ("layer.G", Sample::Half),
        ("layer.R", Sample::Half),
        ("other.Z", Sample::Half),
    ])
    .window(0, 0, 4, 3);
    let bytes = file.write(|c, _, _| bits(file.channels[c].1, c as f32 + 1.0));
    assert_eq!(layers(&bytes).unwrap(), ["", "layer"]);
    assert_eq!(decode(&bytes).unwrap().texels[0], [0.0, 0.0, 2.0, 1.0]);
    assert_eq!(
        decode_layer(&bytes, "layer").unwrap().texels[7],
        [5.0, 4.0, 3.0, 1.0]
    );
}

#[test]
fn missing_channels_are_zero_and_missing_alpha_one() {
    let file = Exr::new(&[("R", Sample::Float)]).window(0, 0, 2, 2);
    let bytes = file.write(|_, x, _| (x as f32).to_bits());
    let image = decode(&bytes).unwrap();
    assert_eq!(image.texels[2], [2.0, 0.0, 0.0, 1.0]);
    assert_eq!(decode_half(&bytes).unwrap().2[2], [0x4000, 0, 0, 0x3c00]);
    // Alpha is kept as stored: premultiplied color is not divided.
    let file = Exr::new(&[("A", Sample::Half), ("G", Sample::Half)]).window(0, 0, 1, 0);
    let image = decode(&file.write(|c, _, _| half(if c == 0 { 0.5 } else { 0.25 }))).unwrap();
    assert_eq!(image.texels[1], [0.0, 0.25, 0.0, 0.5]);
}

#[test]
fn gray_and_luminance_chroma_layers_become_rgb() {
    let file = Exr::new(&[("A", Sample::Half), ("Y", Sample::Half)]).window(0, 0, 3, 1);
    let image =
        decode(&file.write(|c, x, _| half(if c == 0 { 1.0 } else { x as f32 / 4.0 }))).unwrap();
    assert_eq!(image.texels[3], [0.75, 0.75, 0.75, 1.0]);

    // Full-resolution chroma under stated primaries: R = (RY + 1) Y,
    // B = (BY + 1) Y, G what keeps the luminance.
    let primaries = [0.7347, 0.2653, 0.0, 1.0, 0.0001, -0.077, 0.32168, 0.33767];
    let file = Exr::new(&[
        ("BY", Sample::Half),
        ("RY", Sample::Half),
        ("Y", Sample::Half),
    ])
    .window(0, 0, 5, 3)
    .chromaticities(primaries);
    let image = decode(&file.write(|c, _, _| half([0.25, 0.5, 1.0][c]))).unwrap();
    let [wr, wg, wb] = weights(primaries);
    let (r, b) = (1.5, 1.25);
    let g = (1.0 - r * wr - b * wb) / wg;
    for t in &image.texels {
        assert_eq!([t[0], t[2], t[3]], [1.5, 1.25, 1.0]);
        assert!((t[1] - g as f32).abs() < 2e-3 * g.abs() as f32, "{t:?} {g}");
    }
    // Chroma at every second pixel, constant, gives the same color.
    let mut file = Exr::new(&[
        ("BY", Sample::Half),
        ("RY", Sample::Half),
        ("Y", Sample::Half),
    ])
    .window(-2, 0, 7, 5);
    file.channels[0].2 = (2, 2);
    file.channels[1].2 = (2, 2);
    let none = decode(&file.write(|c, _, _| half([0.0, 0.0, 0.5][c]))).unwrap();
    assert!(none.texels.iter().all(|t| *t == [0.5, 0.5, 0.5, 1.0]));
}

/// The luminance weights of `c`, in double precision.
fn weights(c: [f64; 8]) -> [f64; 3] {
    let [rx, ry, gx, gy, bx, by, wx, wy] = c;
    let xyz = |x: f64, y: f64| [x / y, 1.0, (1.0 - x - y) / y];
    let (r, g, b, w) = (xyz(rx, ry), xyz(gx, gy), xyz(bx, by), xyz(wx, wy));
    // Scales s with M · s = white, M's columns the primaries.
    let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(m);
    let s: Vec<f64> = (0..3)
        .map(|k| {
            let mut mk = m;
            for (row, v) in mk.iter_mut().zip(w) {
                row[k] = v;
            }
            det(mk) / d
        })
        .collect();
    [s[0], s[1], s[2]]
}

#[test]
fn subsampled_channels_are_interpolated_to_full_resolution() {
    let mut file = Exr::new(&[("G", Sample::Half), ("R", Sample::Half)]).window(0, -2, 7, 3);
    file.channels[1].2 = (2, 2);
    for compression in [0, 3, 4] {
        file.compression = compression;
        let image =
            decode(&file.write(|c, x, y| half(if c == 0 { y as f32 } else { x as f32 }))).unwrap();
        assert_eq!((image.width, image.height), (8, 6));
        let red: Vec<f32> = image.texels[..8].iter().map(|t| t[0]).collect();
        assert_eq!(red, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 6.0]);
        assert!(
            image
                .texels
                .chunks(8)
                .all(|row| row.iter().map(|t| t[0]).eq(red.iter().copied()))
        );
        assert_eq!(image.texels[8], [0.0, -1.0, 0.0, 1.0]);
    }
}

/// The `mixed` channels: half alpha, uint blue, float green, half red, with
/// values that exercise every codec — smooth ramps, flat blocks, noise.
fn mixed() -> Exr {
    Exr::new(&[
        ("A", Sample::Half),
        ("B", Sample::Uint),
        ("G", Sample::Float),
        ("R", Sample::Half),
    ])
}

fn mixed_value(c: usize, x: i64, y: i64) -> f32 {
    let noise = ((x * 7919 + y * 104_729) % 17) as f32 / 1700.0;
    match c {
        0 => (x as f32 / 40.0 + 0.2).min(1.0),
        1 => ((x + y) % 9 * 500) as f32,
        2 => (y as f32 / 4.0).cos() * 0.4 + 0.5 + x as f32 / 40.0 + noise,
        _ if (8..16).contains(&x) && (16..24).contains(&y) => 1.5,
        _ => ((x as f32 / 5.0).sin() * 0.5 + 0.6) * (y as f32 / 12.0) + noise,
    }
}

fn mixed_bits(c: usize, x: i64, y: i64) -> u32 {
    let sample = [Sample::Half, Sample::Uint, Sample::Float, Sample::Half][c];
    bits(sample, mixed_value(c, x, y))
}

/// What a texel of the `mixed` image is, decoded losslessly.
fn mixed_texel(x: i64, y: i64) -> [f32; 4] {
    let v = |c| mixed_value(c, x, y);
    [
        crate::hdr::round_to_half(v(3)),
        v(2),
        v(1),
        crate::hdr::round_to_half(v(0)),
    ]
}

#[test]
fn every_codec_with_an_encoder_here_decodes_what_it_encoded() {
    let (w, h) = (37i64, 70i64);
    let want: Vec<[f32; 4]> = (0..h)
        .flat_map(|y| (0..w).map(move |x| mixed_texel(x, y)))
        .collect();
    for compression in 0..=7 {
        let mut file = mixed().window(0, 0, w as i32 - 1, h as i32 - 1);
        file.compression = compression;
        let bytes = file.write(mixed_bits);
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{compression}: {e}"));
        for (i, (got, want)) in image.texels.iter().zip(&want).enumerate() {
            let (x, y) = (i as i64 % w, i as i64 / w);
            match compression {
                // PXR24 keeps 24 bits of a float.
                5 => {
                    let g = f32::from_bits(pxr24::encode::f24(want[1].to_bits()) << 8);
                    assert_eq!(*got, [want[0], g, want[2], want[3]], "({x}, {y})");
                }
                // B44 is lossy for HALF channels alone, and coarse where a
                // block spans from near zero: its steps are in the halves'
                // bits. Its values are checked exactly against the
                // reference files.
                6 | 7 => {
                    assert_eq!([got[1], got[2]], [want[1], want[2]], "({x}, {y})");
                    for k in [0, 3] {
                        assert!(
                            (got[k] - want[k]).abs() <= 0.25 * want[k].abs().max(0.1),
                            "{compression} ({x}, {y}) {got:?} {want:?}"
                        );
                    }
                }
                _ => assert_eq!(got, want, "{compression} ({x}, {y})"),
            }
        }
        // B44A keeps a flat block exactly.
        if compression == 7 {
            assert_eq!(image.texels[(18 * w + 10) as usize][0], 1.5);
        }
    }
}

#[test]
fn tiled_and_scanline_parts_in_any_order_decode_alike() {
    let (w, h) = (29, 23);
    // Lossless codecs alone: a lossy chunk's result depends on its
    // bounds, and one too small to shrink is stored exactly.
    for compression in [0, 1, 2, 3, 4] {
        let mut file = mixed().window(2, -7, w + 1, h - 8);
        file.compression = compression;
        let scan = decode(&file.write(mixed_bits)).unwrap();
        for (tiles, order) in [
            (None, 1),
            (Some((8, 5)), 0),
            (Some((5, 8)), 2),
            (Some((64, 64)), 1),
            (Some((1, 1)), 0),
        ] {
            file.tiles = tiles;
            file.line_order = order;
            let other = decode(&file.write(mixed_bits)).unwrap();
            assert_eq!(other, scan, "{compression} {tiles:?} {order}");
        }
        file.tiles = None;
        file.line_order = 0;
    }
}

#[test]
fn decode_half_keeps_half_bits_exactly() {
    let specials = [
        0x7c00u16, 0xfc00, 0x7c01, 0xfe00, 0x0001, 0x8000, 0x7bff, 0x3555,
    ];
    let file = Exr::new(&[("G", Sample::Float), ("R", Sample::Half)]).window(0, 0, 7, 0);
    let bytes = file.write(|c, x, _| {
        if c == 1 {
            u32::from(specials[x as usize])
        } else {
            [1e6f32, -1e9, f32::NAN, 65520.0, 1.0, 0.0, -0.0, 3.0][x as usize].to_bits()
        }
    });
    let (_, _, halves) = decode_half(&bytes).unwrap();
    let red: Vec<u16> = halves.iter().map(|t| t[0]).collect();
    assert_eq!(red, specials);
    assert_eq!(halves[0][1], 0x7bff);
    assert_eq!(halves[1][1], 0xfbff);
    assert_eq!(halves[2][1] & 0x7c00, 0x7c00);
    assert_ne!(halves[2][1] & 0x3ff, 0);
    assert_eq!(halves[3][1], 0x7bff);
    assert_eq!(halves[7][1], f32_to_f16(3.0));
}

#[test]
fn deep_unknown_and_unsupported_parts_are_refused() {
    let file = Exr::new(&[("R", Sample::Half)]).window(0, 0, 3, 3);
    let mut deep = file.clone();
    deep.kind = Some("deepscanline");
    let Err(AssetError::Decode(why)) = decode(&deep.write(|_, _, _| 0)) else {
        panic!("deep data decodes");
    };
    assert!(why.contains("deep"), "{why}");
    for (code, name) in [(10, "HTJ2K"), (12, "ZSTD"), (13, ""), (255, "")] {
        let mut f = file.clone();
        f.compression = code;
        let Err(AssetError::Decode(why)) = decode(&f.header_only()) else {
            panic!("compression {code} decodes");
        };
        assert!(why.contains(name), "{why}");
    }
    let mut bytes = file.write(|_, _, _| 0);
    bytes[4] = 1;
    assert!(decode(&bytes).is_err());
    bytes[4] = 2;
    bytes[7] = 0x80;
    assert!(decode(&bytes).is_err());
}

#[test]
fn bad_headers_are_errors() {
    let ok = Exr::new(&[("G", Sample::Half), ("R", Sample::Half)]).window(0, 0, 3, 3);
    let refused = |f: &Exr, why: &str| {
        let got = decode(&f.write(|_, _, _| 0));
        assert!(matches!(got, Err(AssetError::Decode(_))), "{why}: {got:?}");
    };
    let mut f = ok.clone();
    f.channels.swap(0, 1);
    refused(&f, "unsorted channels");
    let mut f = ok.clone();
    f.channels[1].0 = "G".into();
    refused(&f, "a repeated channel");
    let mut f = ok.clone();
    f.channels[0].2 = (0, 1);
    refused(&f, "a zero sampling");
    let mut f = ok.clone().window(1, 0, 4, 3);
    f.channels[0].2 = (2, 1);
    refused(&f, "a sampling off the window's grid");
    let mut f = ok.clone();
    f.channels[0].2 = (2, 2);
    f.tiles = Some((2, 2));
    refused(&f, "a subsampled tiled channel");
    let mut f = ok.clone();
    f.tiles = Some((0, 4));
    refused(&f, "an empty tile");
    // Too large, refused before anything is allocated.
    for (x1, y1) in [(16_384, 0), (0, 16_384), (9000, 9000), (i32::MAX, i32::MAX)] {
        let f = ok.clone().window(0, 0, x1, y1);
        let got = decode(&f.header_only());
        assert!(
            matches!(got, Err(AssetError::TooLarge { .. })),
            "{x1} {y1}: {got:?}"
        );
    }
    let f = ok.clone().window(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
    assert!(matches!(
        decode(&f.header_only()),
        Err(AssetError::TooLarge { .. })
    ));
    let f = ok.clone().window(5, 0, 4, 3);
    assert!(matches!(
        decode(&f.header_only()),
        Err(AssetError::Decode(_))
    ));
    // Millions of one-pixel tiles whose offsets the file does not hold.
    let mut f = ok.clone().window(0, 0, 4095, 4095);
    f.tiles = Some((1, 1));
    assert!(matches!(
        decode(&f.header_only()),
        Err(AssetError::Decode(_))
    ));
}

#[test]
fn bogus_offsets_and_chunk_headers_are_errors() {
    for tiles in [None, Some((4, 4))] {
        let mut file = mixed().window(0, 0, 9, 40);
        file.compression = 3;
        file.tiles = tiles;
        let bytes = file.write(mixed_bits);
        assert!(decode(&bytes).is_ok());
        let table = header::read(&bytes).unwrap().parts[0].table;
        let count = header::read(&bytes).unwrap().parts[0]
            .level_zero_chunks()
            .unwrap() as usize;
        let offset =
            |b: &[u8], i: usize| u64::from_le_bytes(b[table + 8 * i..][..8].try_into().unwrap());
        let mut cases: Vec<Vec<u8>> = Vec::new();
        for bogus in [
            0,
            4,
            table as u64,
            bytes.len() as u64,
            bytes.len() as u64 - 3,
            u64::MAX,
            1 << 63,
        ] {
            let mut b = bytes.clone();
            b[table + 8..][..8].copy_from_slice(&bogus.to_le_bytes());
            cases.push(b);
        }
        // Two chunks swapped, each naming the other's block.
        let mut b = bytes.clone();
        let (o0, o1) = (offset(&b, 0), offset(&b, count - 1));
        b[table..][..8].copy_from_slice(&o1.to_le_bytes());
        b[table + 8 * (count - 1)..][..8].copy_from_slice(&o0.to_le_bytes());
        cases.push(b);
        // A chunk's size past the file, negative, or one off.
        let at = offset(&bytes, 0) as usize + if tiles.is_some() { 16 } else { 4 };
        for size in [i32::MAX, -1, -8] {
            let mut b = bytes.clone();
            b[at..at + 4].copy_from_slice(&size.to_le_bytes());
            cases.push(b);
        }
        let mut b = bytes.clone();
        let size = i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        b[at..at + 4].copy_from_slice(&(size - 1).to_le_bytes());
        cases.push(b);
        for (i, b) in cases.iter().enumerate() {
            assert!(decode(b).is_err(), "{tiles:?} case {i}");
        }
    }
}

#[test]
fn bad_huffman_tables_are_errors() {
    let mut file = Exr::new(&[("G", Sample::Half), ("R", Sample::Half)]).window(0, 0, 63, 31);
    file.compression = 4;
    let bytes = file.write(|c, x, y| half(((x * (c as i64 + 1) + y) % 23) as f32 / 8.0));
    let table = header::read(&bytes).unwrap().parts[0].table;
    let chunk = u64::from_le_bytes(bytes[table..table + 8].try_into().unwrap()) as usize;
    // The chunk: y, size, then the bitmap's range and bytes, the Huffman
    // block's length and the block.
    let data = chunk + 8;
    let size = i32::from_le_bytes(bytes[chunk + 4..data].try_into().unwrap());
    assert!(
        (size as usize) < 64 * 32 * 4,
        "the first chunk is compressed"
    );
    let (min, max) = (
        u16::from_le_bytes([bytes[data], bytes[data + 1]]) as usize,
        u16::from_le_bytes([bytes[data + 2], bytes[data + 3]]) as usize,
    );
    let block = data + 4 + (max - min + 1) + 4;
    let set = |at: usize, v: u32| {
        let mut b = bytes.clone();
        b[block + at..block + at + 4].copy_from_slice(&v.to_le_bytes());
        b
    };
    for broken in [
        set(4, 70_000),
        set(0, 60_000),
        set(12, u32::MAX),
        set(12, 0),
    ] {
        assert!(decode(&broken).is_err());
    }
    // Code lengths overwritten with long-code lengths and runs.
    for fill in [0xff, 0x00, 0xaa, 0xf0] {
        let mut b = bytes.clone();
        b[block + 20..block + 60].fill(fill);
        assert!(decode(&b).is_err(), "{fill:#x}");
    }
    // Every bit of the table and the first codes flipped: no panic.
    for i in block..block + 400 {
        for bit in [1, 0x40] {
            let mut b = bytes.clone();
            b[i] ^= bit;
            let _ = decode(&b);
        }
    }
}

/// Files of every codec, layout and channel type, each cut short at every
/// length and each with bits flipped through it.
fn broken_inputs() -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = [
        "mixed_zips.exr",
        "mixed_piz.exr",
        "mixed_pxr24.exr",
        "mixed_b44a.exr",
        "mixed_dwaa.exr",
        "rgb_dwab.exr",
        "tiled_mip_zip.exr",
        "yc_window.exr",
        "multipart.exr",
    ]
    .into_iter()
    .map(|n| (n.to_owned(), fixture(n)))
    .collect();
    for compression in [1, 6] {
        let mut file = mixed().window(0, 0, 11, 20);
        file.compression = compression;
        file.tiles = Some((8, 8));
        files.push((format!("tiled {compression}"), file.write(mixed_bits)));
    }
    let mut sub = Exr::new(&[
        ("BY", Sample::Half),
        ("RY", Sample::Half),
        ("Y", Sample::Half),
    ])
    .window(0, 0, 9, 9);
    sub.channels[0].2 = (2, 2);
    sub.channels[1].2 = (2, 2);
    sub.compression = 3;
    files.push((
        "subsampled".to_owned(),
        sub.write(|c, x, y| half(if c == 2 { (x + y) as f32 } else { 0.1 })),
    ));
    files
}

#[test]
fn every_truncation_of_the_image_is_an_error() {
    for (name, bytes) in broken_inputs() {
        let whole = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        // Cut anywhere up to its last full-resolution byte, a file is an
        // error; past it — in a mipmap's reduced levels — it decodes the
        // same image.
        let mut complete = false;
        for end in 0..bytes.len() {
            match decode(&bytes[..end]) {
                Ok(image) => {
                    assert_eq!(image, whole, "{name} cut at {end}");
                    complete = true;
                }
                Err(_) => assert!(!complete, "{name} cut at {end} after decoding shorter"),
            }
            let _ = layers(&bytes[..end]);
        }
        assert_eq!(complete, name == "tiled_mip_zip.exr", "{name}");
    }
}

#[test]
fn flipped_bits_never_panic() {
    for (_, mut b) in broken_inputs() {
        for i in 0..b.len() {
            let bit = 1 << (i * 5 % 8);
            b[i] ^= bit;
            let _ = if i % 4 == 0 {
                decode_half(&b).map(|_| ())
            } else {
                decode(&b).map(|_| ())
            };
            b[i] ^= bit;
        }
    }
}

/// Decodes large ZIP and PIZ files written here and prints the rate.
/// `cargo test --release -p viso-image exr_speed -- --ignored --nocapture`
#[test]
#[ignore]
fn exr_speed() {
    let (w, h) = (3840i64, 2160i64);
    let rgba = Exr::new(&[
        ("A", Sample::Half),
        ("B", Sample::Half),
        ("G", Sample::Half),
        ("R", Sample::Half),
    ])
    .window(0, 0, w as i32 - 1, h as i32 - 1);
    // A smooth image with a little noise, as a render's is.
    let value = |c: usize, x: i64, y: i64| {
        let noise = ((x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b)) >> 7 & 0xff)
            as f32
            / 4096.0;
        let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
        let v = match c {
            0 => 1.0,
            1 => (u * 9.0).sin() * 0.5 + 0.7 + noise,
            2 => (v * 5.0 + u).cos() * 2.0 + 2.5 + noise,
            _ => (u * v * 30.0).sin().abs() * 8.0 + noise,
        };
        bits(Sample::Half, v)
    };
    for (name, compression) in [("ZIP", 3), ("PIZ", 4), ("RLE", 1)] {
        let mut file = rgba.clone();
        file.compression = compression;
        let bytes = file.write(value);
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let image = decode(&bytes).unwrap();
            best = best.min(t.elapsed().as_secs_f64());
            assert_eq!(image.texels.len(), (w * h) as usize);
        }
        let mut best_half = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let _ = decode_half(&bytes).unwrap();
            best_half = best_half.min(t.elapsed().as_secs_f64());
        }
        let out = (w * h * 16) as f64 / 1e6;
        println!(
            "{name} {w}x{h} RGBA half, {:.1} MB in: {:.1} ms, {:.0} MB/s of f32 texels ({:.0} Mpx/s); as half {:.1} ms",
            bytes.len() as f64 / 1e6,
            best * 1e3,
            out / best,
            (w * h) as f64 / best / 1e6,
            best_half * 1e3,
        );
    }
}

/// `v` as a sample's bits.
fn bits(sample: Sample, v: f32) -> u32 {
    match sample {
        Sample::Half => u32::from(f32_to_f16(v)),
        Sample::Float => v.to_bits(),
        Sample::Uint => v as u32,
    }
}

fn half(v: f32) -> u32 {
    bits(Sample::Half, v)
}

/// A test-only OpenEXR writer: one part, scanline or tiled at one level,
/// compressed with the test encoders.
#[derive(Clone)]
struct Exr {
    /// Name, type, sampling.
    channels: Vec<(String, Sample, (i32, i32))>,
    window: [i32; 4],
    compression: u8,
    tiles: Option<(u32, u32)>,
    /// 0 increasing, 1 decreasing, 2 random.
    line_order: u8,
    chromaticities: Option<[f32; 8]>,
    kind: Option<&'static str>,
}

impl Exr {
    fn new(channels: &[(&str, Sample)]) -> Exr {
        Exr {
            channels: channels
                .iter()
                .map(|&(n, s)| (n.to_owned(), s, (1, 1)))
                .collect(),
            window: [0, 0, 0, 0],
            compression: 0,
            tiles: None,
            line_order: 0,
            chromaticities: None,
            kind: None,
        }
    }

    fn window(mut self, x0: i32, y0: i32, x1: i32, y1: i32) -> Exr {
        self.window = [x0, y0, x1, y1];
        self
    }

    fn chromaticities(mut self, c: [f64; 8]) -> Exr {
        self.chromaticities = Some(c.map(|v| v as f32));
        self
    }

    fn header(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let flags: u32 = if self.tiles.is_some() { 0x200 } else { 0 };
        out.extend_from_slice(&(2 | flags).to_le_bytes());
        let mut attr = |name: &str, kind: &str, value: &[u8]| {
            for s in [name, kind] {
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            out.extend_from_slice(&(value.len() as i32).to_le_bytes());
            out.extend_from_slice(value);
        };
        let mut list = Vec::new();
        for (name, sample, (xs, ys)) in &self.channels {
            list.extend_from_slice(name.as_bytes());
            list.push(0);
            let t: i32 = match sample {
                Sample::Uint => 0,
                Sample::Half => 1,
                Sample::Float => 2,
            };
            list.extend_from_slice(&t.to_le_bytes());
            list.extend_from_slice(&[0, 0, 0, 0]);
            list.extend_from_slice(&xs.to_le_bytes());
            list.extend_from_slice(&ys.to_le_bytes());
        }
        list.push(0);
        attr("channels", "chlist", &list);
        attr("compression", "compression", &[self.compression]);
        let window: Vec<u8> = self.window.iter().flat_map(|v| v.to_le_bytes()).collect();
        attr("dataWindow", "box2i", &window);
        let display: Vec<u8> = [0i32, 0, 99, 99]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        attr("displayWindow", "box2i", &display);
        attr("lineOrder", "lineOrder", &[self.line_order]);
        attr("pixelAspectRatio", "float", &1.0f32.to_le_bytes());
        attr("screenWindowCenter", "v2f", &[0; 8]);
        attr("screenWindowWidth", "float", &1.0f32.to_le_bytes());
        if let Some((tw, th)) = self.tiles {
            let mut t = tw.to_le_bytes().to_vec();
            t.extend_from_slice(&th.to_le_bytes());
            t.push(0);
            attr("tiles", "tiledesc", &t);
        }
        if let Some(c) = self.chromaticities {
            let c: Vec<u8> = c.iter().flat_map(|v| v.to_le_bytes()).collect();
            attr("chromaticities", "chromaticities", &c);
        }
        if let Some(kind) = self.kind {
            attr("type", "string", kind.as_bytes());
        }
        out.push(0);
        out
    }

    /// The header and an offset table's worth of zeros, for a file refused
    /// before its chunks are read.
    fn header_only(&self) -> Vec<u8> {
        let mut out = self.header();
        out.extend_from_slice(&[0; 64]);
        out
    }

    /// The file, each sample's bits given by `value(channel, x, y)`.
    fn write(&self, value: impl Fn(usize, i64, i64) -> u32) -> Vec<u8> {
        let mut out = self.header();
        let Ok(file) = header::read(&out) else {
            // A header the reader refuses: anything after it.
            out.extend_from_slice(&[0; 64]);
            return out;
        };
        let part: &Part = &file.parts[0];
        let blocks = blocks(part);
        let table = out.len();
        out.resize(table + 8 * blocks.len(), 0);
        let mut order: Vec<usize> = (0..blocks.len()).collect();
        match self.line_order {
            1 => order.reverse(),
            2 => order.sort_by_key(|&i| (i * 7 + 3) % blocks.len().max(1) * blocks.len() + i),
            _ => {}
        }
        for i in order {
            let block = blocks[i];
            let layout = layout(part, block).expect("a chunk's layout");
            let mut raw = Vec::with_capacity(layout.bytes);
            for y in block.y0..block.y0 + block.height {
                for (c, ch) in part.channels.iter().enumerate() {
                    if y.rem_euclid(ch.y_sampling) != 0 {
                        continue;
                    }
                    for x in (block.x0..block.x0 + block.width)
                        .filter(|x| x.rem_euclid(ch.x_sampling) == 0)
                    {
                        let v = value(c, x, y);
                        match ch.sample {
                            Sample::Half => raw.extend_from_slice(&(v as u16).to_le_bytes()),
                            _ => raw.extend_from_slice(&v.to_le_bytes()),
                        }
                    }
                }
            }
            assert_eq!(raw.len(), layout.bytes);
            let packed = match self.compression {
                0 => raw.clone(),
                1 => rle::encode::rle(&raw),
                2 | 3 => zip::encode::zip(&raw),
                4 => piz::encode::piz(&raw, &layout),
                5 => pxr24::encode::pxr24(&raw, &layout),
                6 => b44::encode::b44(&raw, &layout, false),
                7 => b44::encode::b44(&raw, &layout, true),
                c => panic!("no test encoder for compression {c}"),
            };
            let packed = if packed.len() < raw.len() {
                packed
            } else {
                raw
            };
            let at = out.len() as u64;
            out[table + 8 * i..][..8].copy_from_slice(&at.to_le_bytes());
            let dw = part.data_window;
            match part.tiles {
                Some(t) => {
                    for v in [
                        (block.x0 - dw.min_x) / t.width,
                        (block.y0 - dw.min_y) / t.height,
                        0,
                        0,
                    ] {
                        out.extend_from_slice(&(v as i32).to_le_bytes());
                    }
                }
                None => out.extend_from_slice(&(block.y0 as i32).to_le_bytes()),
            }
            out.extend_from_slice(&(packed.len() as i32).to_le_bytes());
            out.extend_from_slice(&packed);
        }
        out
    }
}

/// The part's full-resolution blocks in the offset table's order.
fn blocks(part: &Part) -> Vec<Block> {
    let dw = part.data_window;
    let (w, h) = (dw.width(), dw.height());
    let mut list = Vec::new();
    match part.tiles {
        Some(t) => {
            for ty in 0..header::ceil_div(h, t.height) {
                for tx in 0..header::ceil_div(w, t.width) {
                    list.push(Block {
                        x0: dw.min_x + tx * t.width,
                        y0: dw.min_y + ty * t.height,
                        width: t.width.min(w - tx * t.width),
                        height: t.height.min(h - ty * t.height),
                    });
                }
            }
        }
        None => {
            let lines = part.compression().expect("a known compression").lines();
            for i in 0..header::ceil_div(h, lines) {
                list.push(Block {
                    x0: dw.min_x,
                    y0: dw.min_y + i * lines,
                    width: w,
                    height: lines.min(h - i * lines),
                });
            }
        }
    }
    list
}
