//! A frame that rewrites the instances the frame before it drew, on the
//! Metal device: the write is staged behind that frame, not waited for, and
//! each frame shows what was written for it.

#![cfg(target_vendor = "apple")]

use viso_gpu::{GpuBackend, MetalBackend, TextureDesc, TextureFormat};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba};

const W: u32 = 32;
const H: u32 = 16;

fn frame(color: Rgba) -> Vec<Primitive> {
    vec![Primitive::Quad(Quad {
        rect: Rect::new(0.0, 0.0, W as f32, H as f32),
        color,
        radius: 0.0,
        border: Border::NONE,
    })]
}

#[test]
fn each_frame_shows_the_instances_written_for_it() {
    let mut gpu = MetalBackend::new();
    let mut renderer = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    let target = |gpu: &mut MetalBackend| {
        gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "rewrite-target",
        })
    };
    let clear = [0.0, 0.0, 0.0, 1.0];
    let size = [W as f32, H as f32];
    let colors = [
        Rgba::new(1.0, 0.0, 0.0, 1.0),
        Rgba::new(0.0, 1.0, 0.0, 1.0),
        Rgba::new(0.0, 0.0, 1.0, 1.0),
    ];
    // Every frame's passes are encoded before any is read back: each write
    // lands while the frames before it may still run.
    let targets: Vec<_> = colors
        .iter()
        .map(|&c| {
            renderer.upload(&mut gpu, &frame(c));
            let t = target(&mut gpu);
            renderer.render_to_texture(&mut gpu, t, clear, size);
            t
        })
        .collect();
    for (t, c) in targets.into_iter().zip(colors) {
        let px = gpu.read_texture(t);
        let want = [c.b, c.g, c.r].map(|v| (v * 255.0) as u8);
        assert_eq!(&px[..3], &want, "the frame drawn in {c:?}");
    }
}
