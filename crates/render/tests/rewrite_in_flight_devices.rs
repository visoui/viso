//! A frame draws the instances it was given even when the next frame rewrites
//! them before the GPU has run it: the first picture stays red after the same
//! quad turns blue for the second.

mod devices;

use devices::{Device, Draw, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba};

const W: u32 = 64;
const H: u32 = 64;

fn square(color: Rgba) -> Vec<Primitive> {
    vec![Primitive::Quad(Quad {
        rect: Rect::new(0.0, 0.0, W as f32, H as f32),
        color,
        radius: 0.0,
        border: Border::NONE,
    })]
}

struct RedThenBlue;

impl Draw for RedThenBlue {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        let target = |gpu: &mut B, label| {
            gpu.create_texture(&TextureDesc {
                width: W,
                height: H,
                format: TextureFormat::Bgra8Unorm,
                render_target: true,
                label,
            })
        };
        let (first, second) = (target(gpu, "first"), target(gpu, "second"));
        let clear = [0.0, 0.0, 0.0, 1.0];
        renderer.upload(gpu, &square(Rgba::new(1.0, 0.0, 0.0, 1.0)));
        renderer.render_to_texture(gpu, first, clear, [W as f32, H as f32]);
        renderer.upload(gpu, &square(Rgba::new(0.0, 0.0, 1.0, 1.0)));
        renderer.render_to_texture(gpu, second, clear, [W as f32, H as f32]);
        gpu.read(first)
    }
}

#[test]
fn a_frame_keeps_the_instances_the_next_one_rewrites() {
    let cpu = RedThenBlue.draw(&mut CpuRaster::new());
    assert_eq!(&cpu[..4], &[0, 0, 255, 255], "red, as BGRA");
    for (device, px) in on_devices(&RedThenBlue) {
        let blue = px.as_chunks::<4>().0.iter().filter(|p| p[0] > 128).count();
        assert_eq!(
            blue, 0,
            "{device} drew the first frame with the second's instances"
        );
    }
}
