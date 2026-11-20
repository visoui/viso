//! The KTX2 reader on files a small writer here makes — UASTC from the
//! UASTC test encoder, texels of the block formats, floats — stored as is,
//! as Zstandard frames and zlib streams, and on every way of breaking them.

use super::*;
use crate::codec::uastc::tests::encode_test_image;
use crate::codec::{Effort, fixtures, psnr};

/// A basic data format descriptor of `model` with `transfer` (1 linear, 2
/// sRGB), `flags` and one sample per channel id of `channels`.
fn dfd(model: u8, transfer: u8, flags: u8, channels: &[u8]) -> Vec<u8> {
    let size = 24 + 16 * channels.len();
    let mut d = Vec::new();
    d.extend_from_slice(&((4 + size) as u32).to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&(2u32 | (size as u32) << 16).to_le_bytes());
    d.extend_from_slice(&[model, 1, transfer, flags, 3, 3, 0, 0]);
    d.extend_from_slice(&[16, 0, 0, 0, 0, 0, 0, 0]);
    for &c in channels {
        d.extend_from_slice(&(127u32 << 16 | u32::from(c) << 24).to_le_bytes());
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(&u32::MAX.to_le_bytes());
    }
    d
}

/// A KTX2 file of Vulkan format `vk`, `width × height`, levels largest
/// first as stored (each with its decompressed size) under `scheme`, and
/// descriptor `dfd`. The levels lie smallest first, as writers put them.
fn ktx2(
    vk: u32,
    width: u32,
    height: u32,
    scheme: u32,
    levels: &[(Vec<u8>, usize)],
    dfd: &[u8],
) -> Vec<u8> {
    ktx2_shaped(vk, [width, height, 0], [0, 1], scheme, levels, dfd)
}

/// [`ktx2`] of `[width, height, depth]` texels and `[layers, faces]`.
fn ktx2_shaped(
    vk: u32,
    [width, height, depth]: [u32; 3],
    [layers, faces]: [u32; 2],
    scheme: u32,
    levels: &[(Vec<u8>, usize)],
    dfd: &[u8],
) -> Vec<u8> {
    let index_end = HEADER + 24 * levels.len();
    let mut out = IDENTIFIER.to_vec();
    let fields = [
        vk,
        1,
        width,
        height,
        depth,
        layers,
        faces,
        levels.len() as u32,
        scheme,
        index_end as u32,
        dfd.len() as u32,
        0,
        0,
    ];
    for f in fields {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out.extend_from_slice(&[0; 16]);
    out.resize(index_end, 0);
    out.extend_from_slice(dfd);
    for (k, (stored, size)) in levels.iter().enumerate().rev() {
        while !out.len().is_multiple_of(16) {
            out.push(0);
        }
        let at = HEADER + 24 * k;
        let offset = out.len() as u64;
        out[at..at + 8].copy_from_slice(&offset.to_le_bytes());
        out[at + 8..at + 16].copy_from_slice(&(stored.len() as u64).to_le_bytes());
        out[at + 16..at + 24].copy_from_slice(&(*size as u64).to_le_bytes());
        out.extend_from_slice(stored);
    }
    out
}

/// `data` as one Zstandard frame of raw blocks.
fn zstd_raw(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x28, 0xb5, 0x2f, 0xfd];
    // A single segment with a 4-byte content size.
    out.push(0b1010_0000);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    let chunks: Vec<&[u8]> = data.chunks(1 << 16).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let last = u32::from(i + 1 == chunks.len());
        let header = last | (chunk.len() as u32) << 3;
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(chunk);
    }
    out
}

/// A 32 × 16 photo with a 16 × 8 level under it, as UASTC: the file and its
/// two levels' blocks.
fn uastc_file(scheme: u32, srgb: bool) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let base = encode_test_image(32, 16, &fixtures::photo(32, 16));
    let small = encode_test_image(16, 8, &fixtures::photo(16, 8));
    let store = |level: &Vec<u8>| -> (Vec<u8>, usize) {
        let stored = match scheme {
            2 => zstd_raw(level),
            3 => miniz_oxide::deflate::compress_to_vec_zlib(level, 6),
            _ => level.clone(),
        };
        (stored, level.len())
    };
    let d = dfd(MODEL_UASTC, if srgb { 2 } else { 1 }, 0, &[0]);
    let file = ktx2(0, 32, 16, scheme, &[store(&base), store(&small)], &d);
    (file, base, small)
}

fn shared(bytes: Vec<u8>) -> AssetBytes {
    AssetBytes::Shared(std::sync::Arc::from(bytes))
}

#[test]
fn uastc_reads_under_every_scheme() {
    for scheme in [0, 2, 3] {
        let (file, base, small) = uastc_file(scheme, true);
        let k = Ktx2::parse(&file).expect("parses");
        assert_eq!(k.size(), (32, 16));
        assert_eq!(k.content(), Ktx2Content::Uastc);
        assert!(k.srgb() && !k.alpha() && !k.premultiplied());
        assert_eq!(k.level_count(), 2);
        assert_eq!(*k.level(0).expect("level 0"), base[..], "scheme {scheme}");
        assert_eq!(*k.level(1).expect("level 1"), small[..], "scheme {scheme}");
        assert!(k.level(2).is_err());
    }
}

#[test]
fn uastc_turns_into_what_the_device_samples() {
    let (file, base, _) = uastc_file(2, true);
    let bytes = shared(file);
    let cases = [
        (SampledFormats::all(), TextureFormat::Astc4x4Unorm),
        (
            SampledFormats::BC | SampledFormats::ETC2,
            TextureFormat::Bc7RgbaUnorm,
        ),
        (SampledFormats::ETC2, TextureFormat::Etc2Rgb8Unorm),
        (SampledFormats::empty(), TextureFormat::Rgba8Unorm),
    ];
    for (sampled, format) in cases {
        let image = decode_ktx2(&bytes, sampled).expect("decodes");
        assert_eq!((image.width, image.height, image.format), (32, 16, format));
        let expect = uastc::transcode_uastc(format, 32, 16, &base).expect("transcodes");
        assert_eq!(*image.texels, expect[..], "{format:?}");
    }
    // The raster decoder, which knows no device, gives RGBA8.
    let image = crate::decode_raster(&bytes).expect("decodes");
    assert_eq!(image.format, TextureFormat::Rgba8Unorm);
}

#[test]
fn a_partial_block_level_is_rgba8() {
    let blocks = encode_test_image(16, 8, &fixtures::photo(16, 8));
    let d = dfd(MODEL_UASTC, 2, 0, &[0]);
    let file = shared(ktx2(0, 14, 7, 0, &[(blocks.clone(), blocks.len())], &d));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(
        (image.width, image.height, image.format),
        (14, 7, TextureFormat::Rgba8Unorm)
    );
    let expect =
        uastc::transcode_uastc(TextureFormat::Rgba8Unorm, 14, 7, &blocks).expect("transcodes");
    assert_eq!(*image.texels, expect[..]);
}

#[test]
fn straight_alpha_is_premultiplied_and_premultiplied_alpha_kept() {
    let icon = fixtures::icon(16, 16);
    // The icon fixture is premultiplied; as straight texels, its color
    // over alpha.
    let straight: Vec<u8> = icon
        .iter()
        .flat_map(|&t| crate::raster::unpremultiply(t))
        .collect();
    let rgba = dfd(1, 2, 0, &[0, 1, 2, 15]);
    let file = shared(ktx2(
        37,
        16,
        16,
        0,
        &[(straight.clone(), straight.len())],
        &rgba,
    ));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(image.format, TextureFormat::Rgba8Unorm);
    let expect: Vec<u8> = straight
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&t| premultiply(t))
        .collect();
    assert_eq!(*image.texels, expect[..]);
    // Marked premultiplied, the texels are borrowed as they lie.
    let marked = dfd(1, 2, 1, &[0, 1, 2, 15]);
    let file = shared(ktx2(
        37,
        16,
        16,
        0,
        &[(straight.clone(), straight.len())],
        &marked,
    ));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(*image.texels, straight[..]);
    // UASTC with alpha, straight: premultiplied RGBA8 even where ASTC is
    // sampled.
    let blocks = encode_test_image(16, 16, straight.as_chunks::<4>().0);
    let d = dfd(MODEL_UASTC, 2, 0, &[3]);
    let file = shared(ktx2(0, 16, 16, 0, &[(blocks.clone(), blocks.len())], &d));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(image.format, TextureFormat::Rgba8Unorm);
    let mut expect =
        uastc::transcode_uastc(TextureFormat::Rgba8Unorm, 16, 16, &blocks).expect("transcodes");
    premultiply_all(&mut expect);
    assert_eq!(*image.texels, expect[..]);
    // The same blocks marked premultiplied stay ASTC.
    let d = dfd(MODEL_UASTC, 2, 1, &[3]);
    let file = shared(ktx2(0, 16, 16, 0, &[(blocks.clone(), blocks.len())], &d));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(image.format, TextureFormat::Astc4x4Unorm);
}

#[test]
fn block_formats_are_borrowed_where_sampled_and_decoded_elsewhere() {
    let photo = fixtures::photo(16, 8);
    let bc7 = codec::encode(TextureFormat::Bc7RgbaUnorm, 16, 8, &photo, Effort::Fast);
    // An opaque photo: straight or not, its alpha is one.
    let d = dfd(133, 2, 0, &[0]);
    let file = shared(ktx2(146, 16, 8, 0, &[(bc7.clone(), bc7.len())], &d));
    let k = Ktx2::parse(&file).expect("parses");
    assert_eq!(
        k.content(),
        Ktx2Content::Texels(TextureFormat::Bc7RgbaUnorm)
    );
    assert!(k.srgb());
    let image = decode_ktx2(&file, SampledFormats::BC).expect("decodes");
    assert_eq!(image.format, TextureFormat::Bc7RgbaUnorm);
    assert_eq!(*image.texels, bc7[..]);
    let image = decode_ktx2(&file, SampledFormats::ETC2).expect("decodes");
    assert_eq!(image.format, TextureFormat::Rgba8Unorm);
    let expect = codec::decode(TextureFormat::Bc7RgbaUnorm, 16, 8, &bc7).expect("decodes");
    assert_eq!(*image.texels, expect.as_flattened()[..]);
    // BC5 and BC4: kept as they are where the device samples BC, else
    // their data channels over opaque black.
    let rg: Vec<[u8; 2]> = photo.iter().map(|t| [t[0], t[1]]).collect();
    let bc5 = codec::bc::encode_bc5_image(16, 8, &rg, Effort::Fast);
    let file = shared(ktx2(
        141,
        16,
        8,
        0,
        &[(bc5.clone(), bc5.len())],
        &dfd(134, 1, 0, &[0, 1]),
    ));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(image.format, TextureFormat::Bc5RgUnorm);
    assert_eq!(*image.texels, bc5[..]);
    let image = decode_ktx2(&file, SampledFormats::ETC2).expect("decodes");
    let back = codec::bc::decode_bc5_image(16, 8, &bc5).expect("decodes");
    let expect: Vec<u8> = back.iter().flat_map(|&[r, g]| [r, g, 0, 255]).collect();
    assert_eq!(*image.texels, expect[..]);
    let r: Vec<u8> = photo.iter().map(|t| t[0]).collect();
    let bc4 = codec::bc::encode_bc4_image(16, 8, &r, Effort::Fast);
    let file = shared(ktx2(
        139,
        16,
        8,
        0,
        &[(bc4.clone(), bc4.len())],
        &dfd(133, 1, 0, &[0]),
    ));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(image.format, TextureFormat::Bc4RUnorm);
    assert_eq!(*image.texels, bc4[..]);
    let image = decode_ktx2(&file, SampledFormats::ETC2).expect("decodes");
    let back = codec::bc::decode_bc4_image(16, 8, &bc4).expect("decodes");
    assert!(
        image
            .texels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(&back)
            .all(|(t, &r)| *t == [r, 0, 0, 255])
    );
}

#[test]
fn half_floats_show_clamped_and_encoded() {
    // Half 0.5 (sRGB 188), 2.0 (clamped to 255), 0, alpha 1.
    let texel = [0x3800u16, 0x4000, 0, 0x3c00];
    let level: Vec<u8> = (0..16)
        .flat_map(|_| texel.iter().flat_map(|h| h.to_le_bytes()))
        .collect();
    let file = shared(ktx2(
        97,
        4,
        4,
        0,
        &[(level.clone(), level.len())],
        &dfd(1, 1, 0, &[0, 1, 2, 15]),
    ));
    let image = decode_ktx2(&file, SampledFormats::all()).expect("decodes");
    assert_eq!(image.format, TextureFormat::Rgba8Unorm);
    assert!(
        image
            .texels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|t| *t == [188, 255, 0, 255]),
        "{:?}",
        &image.texels[..4]
    );
}

#[test]
fn malformed_files_are_errors() {
    let (file, _, _) = uastc_file(2, true);
    for end in 0..file.len() {
        let cut = &file[..end];
        if let Ok(k) = Ktx2::parse(cut) {
            panic!("{end} bytes parse: {k:?}");
        }
    }
    // Every byte of the header, index and descriptor flipped in turn: an
    // error or an image, never a panic.
    for i in 12..file.len().min(240) {
        for bit in [0x01, 0x10, 0x80] {
            let mut bad = file.clone();
            bad[i] ^= bit;
            if let Ok(k) = Ktx2::parse(&bad) {
                for level in 0..k.level_count() {
                    let _ = k.level(level);
                    let _ = k.transcode(level, TextureFormat::Rgba8Unorm);
                }
            }
            let _ = decode_ktx2(&shared(bad), SampledFormats::all());
        }
    }
    let set = |at: usize, v: u32| {
        let mut bad = file.clone();
        bad[at..at + 4].copy_from_slice(&v.to_le_bytes());
        Ktx2::parse(&bad).map(|_| ())
    };
    // A width past the limit, a depth its levels do not hold, eight faces, a
    // million layers,
    // more levels than halvings, BasisLZ, an unknown scheme and format.
    assert!(matches!(set(20, 1 << 20), Err(AssetError::TooLarge { .. })));
    assert!(set(28, 4).is_err());
    assert!(set(36, 8).is_err());
    assert!(set(32, 1 << 20).is_err());
    assert!(set(40, 7).is_err());
    assert!(set(44, 1).is_err());
    assert!(set(44, 9).is_err());
    assert!(set(12, 999).is_err());
    // A level reaching past the file, and one whose size is not its format's.
    let mut bad = file.clone();
    bad[HEADER + 8..HEADER + 16].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(Ktx2::parse(&bad).is_err());
    let mut bad = file.clone();
    bad[HEADER + 16..HEADER + 24].copy_from_slice(&(1u64 << 40).to_le_bytes());
    assert!(Ktx2::parse(&bad).is_err());
    // A Zstandard level that decodes short.
    let base = encode_test_image(32, 16, &fixtures::photo(32, 16));
    let short = zstd_raw(&base[..base.len() - 16]);
    let d = dfd(MODEL_UASTC, 2, 0, &[0]);
    let file = ktx2(0, 32, 16, 2, &[(short, base.len())], &d);
    let k = Ktx2::parse(&file).expect("parses");
    assert!(k.level(0).is_err());
    assert!(decode_ktx2(&shared(file), SampledFormats::all()).is_err());
    assert_eq!(
        Ktx2::parse(b"not a texture").err(),
        Some(AssetError::Format)
    );
}

#[test]
fn a_compressed_fixture_reads() {
    // A 64 × 64 icon by the test encoder, UASTC with premultiplied alpha,
    // its level compressed by the reference Zstandard compressor at level 19.
    let bytes = include_bytes!("../../tests/fixtures/ktx2/icon_uastc_zstd.ktx2");
    let k = Ktx2::parse(bytes).expect("parses");
    assert!(k.alpha() && k.premultiplied());
    let icon = fixtures::icon(64, 64);
    let base = encode_test_image(64, 64, &icon);
    assert_eq!(*k.level(0).expect("decompresses"), base[..]);
    let image = decode_ktx2(&shared(bytes.to_vec()), SampledFormats::BC).expect("decodes");
    assert_eq!(image.format, TextureFormat::Bc7RgbaUnorm);
    let back = codec::decode(image.format, 64, 64, &image.texels).expect("decodes");
    assert!(psnr(&icon, &back) > 30.0, "{:.2} dB", psnr(&icon, &back));
}

/// The reference files in `VISO_KTX2_SAMPLES` (a directory of `.ktx2`
/// files, each beside a `.png` of its source where there is one) read and
/// transcode to every target, each target's agreement with the UASTC
/// texels printed: `VISO_KTX2_SAMPLES=dir cargo test --release -p
/// viso-image --lib reference_files -- --ignored --nocapture`.
#[test]
#[ignore = "reads files from VISO_KTX2_SAMPLES"]
fn reference_files() {
    let Some(dir) = std::env::var_os("VISO_KTX2_SAMPLES") else {
        return;
    };
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("a directory")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "ktx2"))
        .collect();
    paths.sort();
    for path in paths {
        let bytes = std::fs::read(&path).expect("reads");
        let name = path
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        let k = match Ktx2::parse(&bytes) {
            Ok(k) => k,
            Err(e) => {
                println!("{name}: {e}");
                continue;
            }
        };
        let (w, h) = k.size();
        let start = std::time::Instant::now();
        let reference = k.transcode(0, TextureFormat::Rgba8Unorm).expect("decodes");
        let took = start.elapsed().as_secs_f64();
        println!(
            "{name}: {w}×{h} {:?} srgb {} alpha {} premultiplied {} levels {}, RGBA8 in {:.1} ms",
            k.content(),
            k.srgb(),
            k.alpha(),
            k.premultiplied(),
            k.level_count(),
            took * 1e3
        );
        let reference = reference.as_chunks::<4>().0.to_vec();
        let png = path.with_extension("png");
        if let Ok(source) = std::fs::read(&png)
            && let Ok(source) = crate::raster::decode_straight(&source)
            && (source.width, source.height) == (w, h)
        {
            let source = source.rgba.as_chunks::<4>().0.to_vec();
            println!("  against its source: {:.2} dB", psnr(&source, &reference));
        }
        if k.content() != Ktx2Content::Uastc || w % 4 != 0 || h % 4 != 0 {
            continue;
        }
        for format in [
            TextureFormat::Astc4x4Unorm,
            TextureFormat::Bc7RgbaUnorm,
            TextureFormat::Etc2Rgba8Unorm,
            TextureFormat::Etc2Rgb8Unorm,
        ] {
            let start = std::time::Instant::now();
            let out = k.transcode(0, format).expect("transcodes");
            let took = start.elapsed().as_secs_f64();
            let back = codec::decode(format, w, h, &out).expect("decodes");
            let back: Vec<[u8; 4]> = if format == TextureFormat::Etc2Rgb8Unorm {
                back.iter()
                    .zip(&reference)
                    .map(|(b, r)| [b[0], b[1], b[2], r[3]])
                    .collect()
            } else {
                back
            };
            // The same blocks on one thread.
            let level = k.level(0).expect("decompresses");
            let start = std::time::Instant::now();
            let mut sink = 0u8;
            for block in level.as_chunks::<16>().0 {
                sink ^= match format {
                    TextureFormat::Astc4x4Unorm => uastc::uastc_to_astc(block)[0],
                    TextureFormat::Bc7RgbaUnorm => uastc::uastc_to_bc7(block)[0],
                    TextureFormat::Etc2Rgba8Unorm => uastc::uastc_to_etc2_rgba(block)[0],
                    _ => uastc::uastc_to_etc2_rgb(block)[0],
                };
            }
            let one = start.elapsed().as_secs_f64();
            println!(
                "  {format:?}: {:.2} dB against the UASTC texels, {:.1} ms; {:.0} Mtexel/s on \
                 one thread ({sink})",
                psnr(&reference, &back),
                took * 1e3,
                f64::from(w * h) / 1e6 / one
            );
        }
    }
}

/// RGBA8 images of one color each, `size` texels a side, one after another.
fn solid(colors: &[[u8; 4]], size: u32) -> Vec<u8> {
    colors
        .iter()
        .flat_map(|c| std::iter::repeat_n(*c, (size * size) as usize).flatten())
        .collect()
}

#[test]
fn a_cube_map_s_faces_read_each_in_its_place() {
    let colors: Vec<[u8; 4]> = (0..6u8).map(|f| [40 * f, 255 - 40 * f, 7, 255]).collect();
    let d = dfd(1, 1, 0, &[0, 1, 2, 15]);
    for scheme in [0, 2] {
        let (base, small) = (solid(&colors, 4), solid(&colors, 2));
        let store = |l: &Vec<u8>| {
            let stored = if scheme == 2 { zstd_raw(l) } else { l.clone() };
            (stored, l.len())
        };
        let file = ktx2_shaped(
            37,
            [4, 4, 0],
            [0, 6],
            scheme,
            &[store(&base), store(&small)],
            &d,
        );
        let k = Ktx2::parse(&file).expect("parses");
        assert_eq!((k.layers(), k.faces(), k.depth()), (1, 6, 1));
        assert_eq!((k.images(0), k.images(1)), (6, 6));
        for (f, c) in colors.iter().enumerate() {
            let i = k.image_index(1, 0, f as u32, 0);
            assert_eq!(&k.image(1, i).expect("reads")[..4], c);
            assert_eq!(
                k.texels_f32(0, i).expect("reads")[5][0],
                f32::from(c[0]) / 255.0
            );
        }
        assert!(k.image(0, 6).is_err());
        let images = decode_ktx2_images(&shared(file), SampledFormats::all()).expect("decodes");
        assert_eq!(images.len(), 6);
        for (image, c) in images.iter().zip(&colors) {
            assert_eq!((image.width, image.height), (4, 4));
            assert_eq!(&image.texels[..4], c);
        }
    }
    // Faces that are not square, or a cube that is also 3D.
    let file = ktx2_shaped(37, [4, 2, 0], [0, 6], 0, &[(vec![0; 192], 192)], &d);
    assert!(Ktx2::parse(&file).is_err());
    let file = ktx2_shaped(37, [4, 4, 2], [0, 6], 0, &[(vec![0; 768], 768)], &d);
    assert!(Ktx2::parse(&file).is_err());
}

#[test]
fn an_array_s_layers_and_a_3d_texture_s_slices_read_in_order() {
    let d = dfd(1, 1, 0, &[0, 1, 2, 15]);
    let colors: Vec<[u8; 4]> = (0..3u8).map(|l| [80 * l, 0, 0, 255]).collect();
    let file = ktx2_shaped(37, [2, 2, 0], [3, 1], 0, &[(solid(&colors, 2), 48)], &d);
    let k = Ktx2::parse(&file).expect("parses");
    assert_eq!((k.layers(), k.faces(), k.images(0)), (3, 1, 3));
    for (l, c) in colors.iter().enumerate() {
        let i = k.image_index(0, l as u32, 0, 0);
        assert_eq!(&k.image(0, i).expect("reads")[..4], c);
    }
    // A 4³ volume and its 2³ level: the depth halves down the levels too.
    let slices: Vec<[u8; 4]> = (0..4u8).map(|z| [0, 60 * z, 0, 255]).collect();
    let halves: Vec<[u8; 4]> = (0..2u8).map(|z| [0, 0, 90 * z, 255]).collect();
    let (base, small) = (solid(&slices, 4), solid(&halves, 2));
    let (nb, ns) = (base.len(), small.len());
    let file = ktx2_shaped(37, [4, 4, 4], [0, 1], 0, &[(base, nb), (small, ns)], &d);
    let k = Ktx2::parse(&file).expect("parses");
    assert_eq!((k.depth(), k.images(0), k.images(1)), (4, 4, 2));
    for (z, c) in slices.iter().enumerate() {
        let i = k.image_index(0, 0, 0, z as u32);
        assert_eq!(&k.image(0, i).expect("reads")[..4], c);
    }
    assert_eq!(
        &k.image(1, k.image_index(1, 0, 0, 1)).expect("reads")[..4],
        &halves[1]
    );
    // A volume whose level holds one slice too few.
    let file = ktx2_shaped(37, [4, 4, 4], [0, 1], 0, &[(vec![0; 192], 192)], &d);
    assert!(Ktx2::parse(&file).is_err());
}
