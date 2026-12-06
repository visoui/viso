//! Ink that reads what lies behind it: a layer marked `Ink` draws its
//! coverage in the light color over dark and the dark one over light, one
//! color for the whole layer, alike on the CPU raster and each GPU device.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_render::{Border, Ink, LayerClip, Primitive, Quad, Rect, Renderer, Rgba};

const W: u32 = 96;
const H: u32 = 32;

const INK: Ink = Ink {
    light: Rgba::new(1.0, 1.0, 1.0, 1.0),
    dark: Rgba::new(0.0, 0.0, 0.0, 1.0),
};

fn quad(rect: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect,
        color,
        radius: 0.0,
        border: Border::NONE,
    })
}

/// A dark third, a light third and a mid-gray third, each with a block of
/// ink over it, drawn in red so the ink, not the content's color, shows.
fn scene() -> Vec<Primitive> {
    let mut out = Vec::new();
    for (k, ground) in [0.02, 0.9, 0.5].into_iter().enumerate() {
        let x = k as f32 * 32.0;
        out.push(quad(
            Rect::new(x, 0.0, 32.0, H as f32),
            Rgba::new(ground, ground, ground, 1.0),
        ));
        let block = Rect::new(x + 8.0, 8.0, 16.0, 16.0);
        out.extend([
            Primitive::Layer(LayerClip {
                clip: block,
                opacity: 1.0,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            }),
            Primitive::Ink(INK),
            quad(block, Rgba::new(1.0, 0.0, 0.0, 1.0)),
            Primitive::LayerEnd,
        ]);
    }
    out
}

struct Inked;

impl Draw for Inked {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        renderer.upload(gpu, &scene());
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "ink",
        });
        renderer.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        gpu.read(target)
    }
}

/// The BGRA of `px` at `(x, y)`.
fn at(px: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

#[test]
fn ink_goes_light_over_dark_and_dark_over_light() {
    let px = Inked.draw(&mut CpuRaster::new());
    assert_eq!(at(&px, 16, 16), [255, 255, 255, 255], "light over dark");
    assert_eq!(at(&px, 48, 16), [0, 0, 0, 255], "dark over light");
    // Around it, what lies behind shows as it is.
    assert_eq!(at(&px, 4, 4)[..3], at(&px, 4, 28)[..3]);
    assert!(at(&px, 36, 4)[0] > 200, "the light ground");
    // The ink is one color across the block, never the content's red.
    let mid = at(&px, 80, 16);
    assert_eq!(at(&px, 73, 9), mid);
    assert_eq!(at(&px, 86, 22), mid);
    assert_eq!(mid[0], mid[2], "{mid:?}");
}

#[test]
fn ink_draws_alike_on_every_device_here() {
    let cpu = Inked.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Inked) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off <= 8,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// Glass over a dark half and a light half, a block of ink on each glass;
/// with `covered`, a light box over the dark glass under its ink.
fn over_glass(covered: bool) -> Vec<Primitive> {
    let mut out = vec![
        quad(
            Rect::new(0.0, 0.0, 48.0, H as f32),
            Rgba::new(0.03, 0.03, 0.05, 1.0),
        ),
        quad(
            Rect::new(48.0, 0.0, 48.0, H as f32),
            Rgba::new(0.85, 0.85, 0.8, 1.0),
        ),
    ];
    for x in [4.0, 52.0] {
        let mut glass = viso_render::FrostedMaterial::new(
            Rect::new(x, 2.0, 40.0, 28.0),
            viso_render::Corners::uniform(6.0),
            3.0,
        );
        // The adaptive tint goes dark over dark and light over light.
        glass.adaptive_tint = Some(Rgba::new(0.5, 0.5, 0.5, 0.5));
        out.push(Primitive::Frosted(Box::new(glass)));
        let block = Rect::new(x + 12.0, 10.0, 16.0, 12.0);
        if covered && x < 48.0 {
            out.push(quad(
                Rect::new(x + 8.0, 6.0, 24.0, 20.0),
                Rgba::new(0.9, 0.9, 0.9, 1.0),
            ));
        }
        out.extend([
            Primitive::Layer(LayerClip {
                clip: block,
                opacity: 1.0,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            }),
            Primitive::Ink(INK),
            quad(block, Rgba::new(1.0, 0.0, 0.0, 1.0)),
            Primitive::LayerEnd,
        ]);
    }
    out
}

struct OverGlass {
    covered: bool,
}

impl Draw for OverGlass {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        renderer.upload(gpu, &over_glass(self.covered));
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "ink on glass",
        });
        renderer.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        // Ink on glass reads the capture the glass takes, and only ink with
        // something between it and the glass a snapshot of its own.
        assert_eq!(
            renderer.frame_stats().blend_isolations,
            u32::from(self.covered)
        );
        gpu.read(target)
    }
}

#[test]
fn ink_on_glass_reads_what_the_glass_shows() {
    let scene = OverGlass { covered: false };
    let px = scene.draw(&mut CpuRaster::new());
    assert_eq!(at(&px, 24, 16)[..3], [255, 255, 255], "light on dark glass");
    assert!(
        at(&px, 72, 16)[..3].iter().all(|&c| c < 60),
        "dark on light glass: {:?}",
        at(&px, 72, 16)
    );
    for (device, gpu) in on_devices(&scene) {
        let off = differing(&px, &gpu, 4);
        assert!(
            off <= 8,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

#[test]
fn ink_on_what_covers_the_glass_reads_that() {
    let scene = OverGlass { covered: true };
    let px = scene.draw(&mut CpuRaster::new());
    assert!(
        at(&px, 24, 16)[..3].iter().all(|&c| c < 60),
        "dark on the light box: {:?}",
        at(&px, 24, 16)
    );
    for (device, gpu) in on_devices(&scene) {
        let off = differing(&px, &gpu, 4);
        assert!(
            off <= 8,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
