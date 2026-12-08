//! Texture writes on the Metal device land in the order made, whether or
//! not a frame is open: in place where nothing can read the texture and the
//! device's memory is the CPU's, else blitted in on the GPU. A fresh texture
//! reads zero, a write past the texture's edge is cut at it, and the uploads'
//! staging is reused with no frame presented.

#![cfg(target_vendor = "apple")]

use viso_gpu::{GpuBackend, MetalBackend, TextureDesc, TextureFormat, TextureId};

fn texture(
    gpu: &mut MetalBackend,
    (width, height): (u32, u32),
    format: TextureFormat,
    render_target: bool,
) -> TextureId {
    gpu.create_texture(&TextureDesc {
        width,
        height,
        format,
        render_target,
        label: "written",
    })
}

#[test]
fn a_fresh_texture_reads_zero() {
    let mut gpu = MetalBackend::new();
    for render_target in [false, true] {
        let t = texture(&mut gpu, (5, 3), TextureFormat::Rgba8Unorm, render_target);
        assert_eq!(
            gpu.read_texture(t),
            vec![0; 5 * 3 * 4],
            "render target: {render_target}"
        );
    }
}

#[test]
fn writes_land_in_the_order_made() {
    let (red, blue, green) = ([255, 0, 0, 255], [0, 0, 255, 255], [0, 255, 0, 255]);
    let mut gpu = MetalBackend::new();
    let t = texture(&mut gpu, (4, 4), TextureFormat::Rgba8Unorm, false);
    gpu.write_texture(t, 0, 0, 4, 4, &red.repeat(16));
    gpu.write_texture(t, 1, 1, 2, 2, &blue.repeat(4));
    let px = gpu.read_texture(t);
    for y in 0..4 {
        for x in 0..4 {
            let inner = (1..3).contains(&x) && (1..3).contains(&y);
            let i = (y * 4 + x) * 4;
            let want = if inner { blue } else { red };
            assert_eq!(&px[i..i + 4], &want, "texel ({x}, {y})");
        }
    }
    // A write after a read-back lands as well.
    gpu.write_texture(t, 0, 0, 1, 1, &green);
    assert_eq!(&gpu.read_texture(t)[..4], &green);
}

#[test]
fn rows_narrower_than_a_word_read_back_as_written() {
    let mut gpu = MetalBackend::new();
    let t = texture(&mut gpu, (3, 2), TextureFormat::R8Unorm, false);
    gpu.write_texture(t, 0, 0, 3, 2, &[1, 2, 3, 4, 5, 6]);
    assert_eq!(gpu.read_texture(t), [1, 2, 3, 4, 5, 6]);
    gpu.write_texture(t, 1, 0, 2, 2, &[7, 8, 9, 10]);
    assert_eq!(gpu.read_texture(t), [1, 7, 8, 4, 9, 10]);
}

#[test]
fn a_mipped_texture_holds_its_base_level() {
    let mut gpu = MetalBackend::new();
    let base: Vec<u8> = (0..4 * 4 * 4).map(|i| i as u8).collect();
    let (half, quarter) = ([9u8; 2 * 2 * 4], [3u8; 4]);
    let t = gpu.create_texture_mipped(
        &TextureDesc {
            width: 4,
            height: 4,
            format: TextureFormat::Rgba8Unorm,
            render_target: false,
            label: "mipped",
        },
        &[base.as_slice(), &half[..], &quarter[..]],
    );
    assert_eq!(gpu.read_texture(t), base);
}

#[test]
#[cfg_attr(
    debug_assertions,
    should_panic(expected = "write_texture out of range")
)]
fn a_write_past_the_edge_is_cut_at_it() {
    let mut gpu = MetalBackend::new();
    let t = texture(&mut gpu, (4, 4), TextureFormat::R8Unorm, false);
    // 3×3 at (2, 2): its top-left 2×2 lies inside.
    gpu.write_texture(t, 2, 2, 3, 3, &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    let px = gpu.read_texture(t);
    assert_eq!(&px[2 * 4 + 2..2 * 4 + 4], &[1, 2]);
    assert_eq!(&px[3 * 4 + 2..3 * 4 + 4], &[4, 5]);
    assert_eq!(px.iter().filter(|&&v| v != 0).count(), 4);
}

#[test]
fn uploads_reuse_their_staging_with_no_frame_presented() {
    let mut gpu = MetalBackend::new();
    let t = texture(&mut gpu, (64, 64), TextureFormat::Rgba8Unorm, false);
    let bytes = vec![7u8; 64 * 64 * 4];
    for _ in 0..64 {
        gpu.write_texture(t, 0, 0, 64, 64, &bytes);
        assert_eq!(gpu.read_texture(t), bytes);
    }
    assert!(
        gpu.staging_buffers() <= 2,
        "{} staging buffers",
        gpu.staging_buffers()
    );
}

#[test]
fn a_write_while_a_pass_is_open_is_staged_and_lands() {
    let mut gpu = MetalBackend::new();
    let t = texture(&mut gpu, (4, 4), TextureFormat::Rgba8Unorm, false);
    gpu.write_texture(t, 0, 0, 4, 4, &[1u8; 64]);
    // A fresh render target is cleared by a pass the frame keeps open, which
    // could sample the texture: the next write waits behind it.
    texture(&mut gpu, (4, 4), TextureFormat::Rgba8Unorm, true);
    gpu.write_texture(t, 1, 1, 2, 2, &[5u8; 16]);
    assert!(gpu.staging_buffers() >= 1, "the write was not staged");
    let px = gpu.read_texture(t);
    for y in 0..4 {
        for x in 0..4 {
            let inner = (1..3).contains(&x) && (1..3).contains(&y);
            let i = (y * 4 + x) * 4;
            let want = if inner { [5; 4] } else { [1; 4] };
            assert_eq!(px[i..i + 4], want, "texel ({x}, {y})");
        }
    }
}
