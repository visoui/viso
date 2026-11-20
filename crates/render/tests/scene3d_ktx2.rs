//! KTX2 cube maps make environments and 3D textures make color tables: a
//! cube's faces land where an equirectangular map of the same sky puts
//! them, and a volume of colors reads as the table it holds.

use viso_render::scene3d::{ColorLut, Environment};

/// A KTX2 file of Vulkan format `vk` (RGBA8 37, float RGBA 109), one level
/// of `images` (each layer's faces' depth slices) `size` texels a side,
/// `depth` deep and `faces` of them.
fn ktx2(vk: u32, size: u32, depth: u32, faces: u32, level: &[u8]) -> Vec<u8> {
    const HEADER: usize = 80;
    // A basic descriptor: RGBSDA, linear, one sample a channel.
    let channels = [0u8, 1, 2, 15];
    let block = 24 + 16 * channels.len();
    let mut dfd = Vec::new();
    dfd.extend_from_slice(&((4 + block) as u32).to_le_bytes());
    dfd.extend_from_slice(&0u32.to_le_bytes());
    dfd.extend_from_slice(&(2u32 | (block as u32) << 16).to_le_bytes());
    dfd.extend_from_slice(&[1, 1, 1, 0, 3, 3, 0, 0]);
    dfd.extend_from_slice(&[16, 0, 0, 0, 0, 0, 0, 0]);
    for c in channels {
        dfd.extend_from_slice(&(127u32 << 16 | u32::from(c) << 24).to_le_bytes());
        dfd.extend_from_slice(&[0; 4]);
        dfd.extend_from_slice(&0u32.to_le_bytes());
        dfd.extend_from_slice(&u32::MAX.to_le_bytes());
    }
    let index_end = HEADER + 24;
    let mut out = vec![
        0xab, 0x4b, 0x54, 0x58, 0x20, 0x32, 0x30, 0xbb, 0x0d, 0x0a, 0x1a, 0x0a,
    ];
    let element = if vk == 109 { 16 } else { 1 };
    let fields = [
        vk,
        element,
        size,
        size,
        depth,
        0,
        faces,
        1,
        0,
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
    out.extend_from_slice(&dfd);
    while !out.len().is_multiple_of(16) {
        out.push(0);
    }
    let offset = out.len() as u64;
    out[HEADER..HEADER + 8].copy_from_slice(&offset.to_le_bytes());
    out[HEADER + 8..HEADER + 16].copy_from_slice(&(level.len() as u64).to_le_bytes());
    out[HEADER + 16..HEADER + 24].copy_from_slice(&(level.len() as u64).to_le_bytes());
    out.extend_from_slice(level);
    out
}

/// A sky that is red towards `+x`, green up and blue towards `-z`.
fn sky(d: [f32; 3]) -> [f32; 3] {
    [d[0].max(0.0), d[1].max(0.0), (-d[2]).max(0.0)]
}

/// The direction through texel `(s, t)` of cube face `face` of `size`
/// texels a side, as cube maps lay their faces out.
fn cube_direction(face: u32, s: u32, t: u32, size: u32) -> [f32; 3] {
    let sc = (s as f32 + 0.5) / size as f32 * 2.0 - 1.0;
    let tc = (t as f32 + 0.5) / size as f32 * 2.0 - 1.0;
    let d = match face {
        0 => [1.0, -tc, -sc],
        1 => [-1.0, -tc, sc],
        2 => [sc, 1.0, tc],
        3 => [sc, -1.0, -tc],
        4 => [sc, -tc, 1.0],
        _ => [-sc, -tc, -1.0],
    };
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    d.map(|c| c / l)
}

#[test]
fn a_cube_map_lights_as_the_same_sky_in_a_panorama_does() {
    const SIZE: u32 = 32;
    let mut level = Vec::new();
    for face in 0..6 {
        for t in 0..SIZE {
            for s in 0..SIZE {
                let c = sky(cube_direction(face, s, t, SIZE));
                for v in [c[0], c[1], c[2], 1.0] {
                    level.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }
    let cube = Environment::from_ktx2(&ktx2(109, SIZE, 0, 6, &level)).expect("a cube map");
    let (w, h) = (128u32, 64u32);
    let mut radiance = Vec::new();
    for y in 0..h {
        let theta = (y as f32 + 0.5) / h as f32 * core::f32::consts::PI;
        for x in 0..w {
            let phi = ((x as f32 + 0.5) / w as f32 - 0.5) * 2.0 * core::f32::consts::PI;
            radiance.push(sky([
                theta.sin() * phi.sin(),
                theta.cos(),
                -theta.sin() * phi.cos(),
            ]));
        }
    }
    let panorama = Environment::from_equirect(w, h, &radiance);
    for n in [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, -1.0],
        [-1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
    ] {
        let (a, b) = (cube.irradiance(n), panorama.irradiance(n));
        assert!(
            (0..3).all(|i| (a[i] - b[i]).abs() < 0.03 * (1.0 + b[i])),
            "{n:?}: {a:?} from the cube, {b:?} from the panorama"
        );
    }
    // Its brightest side is where the sky is red.
    let red = cube.irradiance([1.0, 0.0, 0.0]);
    assert!(red[0] > red[1] && red[0] > red[2], "{red:?}");
    // Not a cube: refused.
    assert!(Environment::from_ktx2(&ktx2(109, SIZE, 0, 1, &level[..level.len() / 6])).is_err());
}

#[test]
fn a_volume_of_colors_reads_as_its_table() {
    const SIZE: u32 = 4;
    let step = 1.0 / (SIZE - 1) as f32;
    let byte = |v: f32| (v * 255.0).round() as u8;
    let mut level = Vec::new();
    for b in 0..SIZE {
        for g in 0..SIZE {
            for r in 0..SIZE {
                let c = [
                    r as f32 * step,
                    g as f32 * step * 0.5,
                    1.0 - b as f32 * step,
                ];
                level.extend([byte(c[0]), byte(c[1]), byte(c[2]), 255]);
            }
        }
    }
    let read = ColorLut::from_ktx2(&ktx2(37, SIZE, SIZE, 1, &level)).expect("a table");
    let quantized = ColorLut::from_fn(SIZE, |c| {
        [c[0], c[1] * 0.5, 1.0 - c[2]].map(|v| f32::from(byte(v)) / 255.0)
    });
    assert_eq!(read, quantized);
    assert_ne!(read, ColorLut::identity(SIZE));
    // A flat image is no table.
    assert!(ColorLut::from_ktx2(&ktx2(37, SIZE, 0, 1, &level[..64])).is_err());
}
