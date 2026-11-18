use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;

use super::*;
use crate::codec::fixtures;

/// The fixture photo as packed RGB.
fn photo(w: u32, h: u32) -> Vec<u8> {
    fixtures::photo(w, h)
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// A JPEG decoded by an independent decoder to packed RGB, with its size.
fn decode(jpeg: &[u8]) -> (usize, usize, Vec<u8>) {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().expect("the JPEG decodes");
    let (w, h) = decoder.dimensions().expect("a size");
    assert_eq!(pixels.len(), w * h * 3);
    (w, h, pixels)
}

/// Peak signal-to-noise ratio of `b` against `a`, in dB.
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(&p, &q)| (f64::from(p) - f64::from(q)).powi(2))
        .sum();
    let mse = sum / a.len() as f64;
    if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

fn options(quality: u8, subsampling: Subsampling) -> JpegOptions {
    JpegOptions {
        quality,
        subsampling,
        optimize_huffman: false,
    }
}

/// `jpeg` decoded at `w × h`, its PSNR against `rgb`.
fn round_trip(jpeg: &[u8], w: u32, h: u32, rgb: &[u8]) -> f64 {
    let (dw, dh, decoded) = decode(jpeg);
    assert_eq!((dw, dh), (w as usize, h as usize));
    psnr(rgb, &decoded)
}

#[test]
fn photos_round_trip_within_their_quality() {
    let (w, h) = (300, 200);
    let rgb = photo(w, h);
    // (quality, 4:4:4 floor, 4:2:0 floor) in dB, each a little under what
    // the encoder measures (and the IJG library's own encoder measures the
    // same). The photo's hard edges are saturated color on color, so 4:2:0
    // tops out near 27 dB however fine the quantization.
    let floors = [
        (50, 28.5, 24.0),
        (75, 32.0, 25.3),
        (90, 36.3, 26.2),
        (100, 49.5, 26.6),
    ];
    for (quality, full, half) in floors {
        for (subsampling, floor) in [(Subsampling::Full, full), (Subsampling::Half, half)] {
            let jpeg =
                encode_jpeg(w, h, &rgb, PixelLayout::Rgb, &options(quality, subsampling)).unwrap();
            let p = round_trip(&jpeg, w, h, &rgb);
            println!(
                "q{quality} {subsampling:?}: {p:.2} dB, {} bytes",
                jpeg.len()
            );
            assert!(p > floor, "q{quality} {subsampling:?}: {p:.2} dB");
        }
    }
}

#[test]
fn rgba_drops_its_alpha() {
    let (w, h) = (40, 24);
    let rgb = photo(w, h);
    let rgba: Vec<u8> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .enumerate()
        .flat_map(|(i, p)| [p[0], p[1], p[2], i as u8])
        .collect();
    let o = JpegOptions::default();
    let a = encode_jpeg(w, h, &rgb, PixelLayout::Rgb, &o).unwrap();
    let b = encode_jpeg(w, h, &rgba, PixelLayout::Rgba, &o).unwrap();
    assert_eq!(a, b);
    let image = crate::snapshot::Image {
        width: w,
        height: h,
        rgba,
    };
    assert_eq!(image.to_jpeg(&o).unwrap(), a);
}

#[test]
fn gray_codes_luminance_alone() {
    let (w, h) = (123, 45);
    let gray: Vec<u8> = photo(w, h)
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| p[1])
        .collect();
    let jpeg = encode_jpeg(
        w,
        h,
        &gray,
        PixelLayout::Gray,
        &options(90, Subsampling::Half),
    )
    .unwrap();
    // One component in the frame header.
    let sof = jpeg.windows(2).position(|m| m == [0xff, 0xc0]).unwrap();
    assert_eq!(jpeg[sof + 9], 1);
    let (dw, dh, decoded) = decode(&jpeg);
    assert_eq!((dw, dh), (w as usize, h as usize));
    let luma: Vec<u8> = decoded.as_chunks::<3>().0.iter().map(|p| p[0]).collect();
    let p = psnr(&gray, &luma);
    assert!(p > 38.0, "{p:.2} dB");
}

#[test]
fn odd_sizes_replicate_their_edges() {
    for (w, h) in [(1, 1), (17, 9), (3, 1000), (1000, 3), (15, 16), (33, 31)] {
        let rgb = photo(w, h);
        let gray: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| p[0]).collect();
        for subsampling in [
            Subsampling::Full,
            Subsampling::Horizontal,
            Subsampling::Half,
        ] {
            for optimize_huffman in [false, true] {
                let o = JpegOptions {
                    quality: 95,
                    subsampling,
                    optimize_huffman,
                };
                let jpeg = encode_jpeg(w, h, &rgb, PixelLayout::Rgb, &o).unwrap();
                let p = round_trip(&jpeg, w, h, &rgb);
                // The fixture's gradients are steep across a side only a few
                // pixels long: subsampled chroma loses much of them (as
                // much as with the IJG library's encoder).
                let floor = if subsampling == Subsampling::Full {
                    37.0
                } else {
                    18.5
                };
                assert!(p > floor, "{w}×{h} {subsampling:?}: {p:.2} dB");
                let jpeg = encode_jpeg(w, h, &gray, PixelLayout::Gray, &o).unwrap();
                let (dw, dh, _) = decode(&jpeg);
                assert_eq!((dw, dh), (w as usize, h as usize));
            }
        }
    }
}

#[test]
fn flat_colors_come_back_flat() {
    for color in [[0, 0, 0], [255, 255, 255], [255, 0, 0], [12, 200, 99]] {
        let rgb: Vec<u8> = (0..20 * 13).flat_map(|_| color).collect();
        for subsampling in [Subsampling::Full, Subsampling::Half] {
            let jpeg =
                encode_jpeg(20, 13, &rgb, PixelLayout::Rgb, &options(100, subsampling)).unwrap();
            let (_, _, decoded) = decode(&jpeg);
            for (&a, &b) in rgb.iter().zip(&decoded) {
                assert!(a.abs_diff(b) <= 2, "{color:?}: {a} vs {b}");
            }
        }
    }
}

#[test]
fn optimized_tables_shrink_the_file_and_keep_its_pixels() {
    let (w, h) = (300, 200);
    let rgb = photo(w, h);
    for subsampling in [Subsampling::Full, Subsampling::Half] {
        for quality in [50, 90] {
            let standard = options(quality, subsampling);
            let optimized = JpegOptions {
                optimize_huffman: true,
                ..standard
            };
            let a = encode_jpeg(w, h, &rgb, PixelLayout::Rgb, &standard).unwrap();
            let b = encode_jpeg(w, h, &rgb, PixelLayout::Rgb, &optimized).unwrap();
            assert!(b.len() < a.len(), "{} vs {}", b.len(), a.len());
            // The same coefficients, coded differently.
            assert_eq!(decode(&a).2, decode(&b).2);
        }
    }
}

#[test]
fn bands_decode_as_one() {
    let (w, h) = (200, 150);
    let rgb = photo(w, h);
    for subsampling in [Subsampling::Full, Subsampling::Half] {
        for optimize_huffman in [false, true] {
            let o = JpegOptions {
                quality: 85,
                subsampling,
                optimize_huffman,
            };
            let whole = encode(w, h, &rgb, PixelLayout::Rgb, &o, 1, Some(usize::MAX)).unwrap();
            assert!(!whole.windows(2).any(|m| m == [0xff, 0xdd]));
            let banded = encode(w, h, &rgb, PixelLayout::Rgb, &o, 1, Some(1)).unwrap();
            // A restart interval, and every restart marker in turn.
            assert!(banded.windows(2).any(|m| m == [0xff, 0xdd]));
            let rows = h.div_ceil(if subsampling == Subsampling::Half {
                16
            } else {
                8
            });
            let markers: Vec<u8> = banded
                .windows(2)
                .filter(|m| m[0] == 0xff && (0xd0..=0xd7).contains(&m[1]))
                .map(|m| m[1])
                .collect();
            assert_eq!(markers.len(), rows as usize - 1);
            assert!(
                markers
                    .iter()
                    .enumerate()
                    .all(|(i, &m)| m == 0xd0 + (i % 8) as u8)
            );
            assert_eq!(decode(&whole).2, decode(&banded).2);
            // Threads change where the work runs, not the bytes.
            let threaded = encode(w, h, &rgb, PixelLayout::Rgb, &o, 4, Some(1)).unwrap();
            assert_eq!(threaded, banded);
        }
    }
}

#[test]
fn large_images_band_by_size_alone() {
    let (w, h) = (1024, 1024);
    let rgb = photo(w, h);
    let o = JpegOptions::default();
    let one = encode(w, h, &rgb, PixelLayout::Rgb, &o, 1, None).unwrap();
    let many = encode(w, h, &rgb, PixelLayout::Rgb, &o, 8, None).unwrap();
    assert_eq!(one, many);
    assert!(one.windows(2).any(|m| m == [0xff, 0xdd]));
    let p = round_trip(&one, w, h, &rgb);
    assert!(p > 26.0, "{p:.2} dB");
}

#[test]
fn size_grows_with_quality() {
    let (w, h) = (160, 120);
    let rgb = photo(w, h);
    let mut last = 0;
    for quality in [1, 10, 25, 50, 75, 90, 95, 100] {
        let len = encode_jpeg(
            w,
            h,
            &rgb,
            PixelLayout::Rgb,
            &options(quality, Subsampling::Half),
        )
        .unwrap()
        .len();
        assert!(len > last, "q{quality}: {len} after {last}");
        last = len;
    }
    // Out of range holds to the ends.
    let o = |q| options(q, Subsampling::Full);
    let enc = |q| encode_jpeg(w, h, &rgb, PixelLayout::Rgb, &o(q)).unwrap();
    assert_eq!(enc(0), enc(1));
    assert_eq!(enc(255), enc(100));
}

#[test]
fn malformed_input_is_an_error() {
    let o = JpegOptions::default();
    let size = |w, h| {
        Err(JpegError::Size {
            width: w,
            height: h,
        })
    };
    assert_eq!(encode_jpeg(0, 4, &[], PixelLayout::Rgb, &o), size(0, 4));
    assert_eq!(encode_jpeg(4, 0, &[], PixelLayout::Rgb, &o), size(4, 0));
    assert_eq!(
        encode_jpeg(65_536, 1, &[], PixelLayout::Gray, &o),
        size(65_536, 1)
    );
    assert_eq!(
        encode_jpeg(u32::MAX, u32::MAX, &[], PixelLayout::Rgba, &o),
        size(u32::MAX, u32::MAX)
    );
    assert_eq!(
        encode_jpeg(4, 4, &[0; 47], PixelLayout::Rgb, &o),
        Err(JpegError::Length {
            expected: Some(48),
            actual: 47,
        })
    );
    assert!(encode_jpeg(4, 4, &[0; 48], PixelLayout::Rgba, &o).is_err());
    assert!(encode_jpeg(65_535, 65_535, &[0; 16], PixelLayout::Rgba, &o).is_err());
    let e = encode_jpeg(0, 1, &[], PixelLayout::Rgb, &o).unwrap_err();
    assert!(e.to_string().contains("0×1"));
}

/// Encode throughput on a 4096×4096 photo: `cargo test --release -p
/// viso-image -- --ignored --nocapture encode_speed`.
#[test]
#[ignore = "a measurement, run in release"]
fn encode_speed() {
    let (w, h) = (4096, 4096);
    let rgb = photo(w, h);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    for subsampling in [Subsampling::Half, Subsampling::Full] {
        for optimize_huffman in [false, true] {
            for t in [1, threads] {
                let o = JpegOptions {
                    quality: 90,
                    subsampling,
                    optimize_huffman,
                };
                let mut best = f64::INFINITY;
                let mut len = 0;
                for _ in 0..5 {
                    let start = std::time::Instant::now();
                    let jpeg = encode(w, h, &rgb, PixelLayout::Rgb, &o, t, None).unwrap();
                    best = best.min(start.elapsed().as_secs_f64());
                    len = jpeg.len();
                }
                let mbs = rgb.len() as f64 / best / 1e6;
                println!(
                    "q90 {subsampling:?} optimize={optimize_huffman} threads={t}: \
                     {mbs:.0} MB/s ({:.1} ms, {len} bytes)",
                    best * 1e3
                );
            }
        }
    }
}
