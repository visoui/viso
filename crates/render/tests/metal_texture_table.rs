//! On a Metal 3 device images draw through a texture table: images of many
//! textures are one draw, and they draw what the headless raster, binding
//! each texture itself, draws.
#![cfg(target_vendor = "apple")]

use viso_gpu::{
    CpuRaster, GpuBackend, MetalBackend, RawWindowHandle, TextureDesc, TextureFormat, TextureId,
};
use viso_render::{ImageDraw, Primitive, Rect, Renderer};

const W: u32 = 128;
const H: u32 = 64;

/// A 4 × 4 texture of one opaque color, its texels sRGB-encoded.
fn solid<B: GpuBackend>(gpu: &mut B, i: u32) -> TextureId {
    let t = gpu.create_texture(&TextureDesc {
        width: 4,
        height: 4,
        format: TextureFormat::Rgba8UnormSrgb,
        render_target: false,
        label: "solid",
    });
    let texel = [
        (i * 37 % 256) as u8,
        (i * 91 % 256) as u8,
        (i * 53 % 256) as u8,
        255,
    ];
    gpu.write_texture(t, 0, 0, 4, 4, &texel.repeat(16));
    t
}

/// 128 images, each of its own texture, in a 16 × 8 grid of 8 × 8 cells.
fn grid(textures: &[TextureId]) -> Vec<Primitive> {
    textures
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let (x, y) = ((i % 16) as f32 * 8.0, (i / 16) as f32 * 8.0);
            Primitive::Image(ImageDraw::new(
                Rect {
                    x,
                    y,
                    w: 8.0,
                    h: 8.0,
                },
                t,
            ))
        })
        .collect()
}

#[test]
fn images_of_many_textures_draw_in_one_draw_and_as_the_raster_draws_them() {
    let mut gpu = MetalBackend::new();
    if gpu.caps().bindless_texture_slots == 0 {
        eprintln!("skipped: the device makes no texture tables");
        return;
    }
    let textures: Vec<_> = (0..128).map(|i| solid(&mut gpu, i)).collect();
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([W as f32, H as f32], 1.0);
    r.upload(&mut gpu, &grid(&textures));
    assert_eq!(r.frame_stats().draw_calls, 1, "one draw through the table");
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "target",
    });
    r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    let metal = gpu.read_texture(target);

    let mut cpu = CpuRaster::new();
    let surface = cpu.create_surface(RawWindowHandle::Headless, W, H);
    let cpu_textures: Vec<_> = (0..128).map(|i| solid(&mut cpu, i)).collect();
    let mut c = Renderer::for_surface(&mut cpu, surface);
    c.upload(&mut cpu, &grid(&cpu_textures));
    assert_eq!(
        c.frame_stats().draw_calls,
        128,
        "the raster binds each texture"
    );
    c.submit(
        &mut cpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    let raster = cpu.read_pixels_bgra8(surface);
    let worst = metal
        .iter()
        .zip(&raster)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 2, "Metal differs from the raster by up to {worst}");

    // A texture let go frees its entry; new ones take entries and draw.
    for &t in &textures[..64] {
        r.release_texture(&mut gpu, t);
    }
    let mut next: Vec<_> = (128..192).map(|i| solid(&mut gpu, i)).collect();
    next.extend_from_slice(&textures[64..]);
    for _ in 0..4 {
        r.upload(&mut gpu, &grid(&next));
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    assert_eq!(r.frame_stats().draw_calls, 1);
    let again = gpu.read_texture(target);
    let mut cpu_next: Vec<_> = (128..192).map(|i| solid(&mut cpu, i)).collect();
    cpu_next.extend_from_slice(&cpu_textures[64..]);
    c.upload(&mut cpu, &grid(&cpu_next));
    c.submit(
        &mut cpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    let raster = cpu.read_pixels_bgra8(surface);
    let worst = again
        .iter()
        .zip(&raster)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        worst <= 2,
        "after entries are freed and taken again: {worst}"
    );
}
