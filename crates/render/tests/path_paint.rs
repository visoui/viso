//! A path's fill and stroke paint with a gradient through the path's own
//! shape: the ramp runs across it, nothing lands outside it, a ramp of one
//! color draws what that color does, a recolor keeps the shape's mask or
//! its tessellation, the tessellated lane draws what the mask lane does,
//! and each GPU device here draws it as the CPU raster does.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureDesc, TextureFormat};
use viso_render::{
    ExtendMode, GradientPaint, GradientStop, Path, PathCmd, PathPaint, Point, Primitive, Renderer,
    Rgba, Stroke,
};

const W: u32 = 96;
const H: u32 = 64;
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
}

impl Kit {
    fn new() -> Kit {
        Kit::with(CpuRaster::new())
    }

    /// A kit whose raster fills paths by triangles, as the GPUs do.
    fn tessellating() -> Kit {
        let mut gpu = CpuRaster::new();
        gpu.set_coverage_paths(false);
        Kit::with(gpu)
    }

    fn with(mut gpu: CpuRaster) -> Kit {
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kit { gpu, surface, r }
    }

    fn draw(&mut self, scene: &[Primitive]) -> Vec<u8> {
        self.r.upload(&mut self.gpu, scene);
        self.r
            .submit(&mut self.gpu, self.surface, CLEAR, [W as f32, H as f32]);
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

/// The BGRA bytes at `(x, y)`.
fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// An L: a concave outline, so its fill takes the coverage lane.
fn ell() -> Vec<PathCmd> {
    let p = Point::new;
    vec![
        PathCmd::MoveTo(p(8.0, 8.0)),
        PathCmd::LineTo(p(88.0, 8.0)),
        PathCmd::LineTo(p(88.0, 24.0)),
        PathCmd::LineTo(p(24.0, 24.0)),
        PathCmd::LineTo(p(24.0, 56.0)),
        PathCmd::LineTo(p(8.0, 56.0)),
        PathCmd::Close,
    ]
}

fn stop(offset: f32, r: f32, g: f32, b: f32) -> GradientStop {
    GradientStop {
        offset,
        color: Rgba::new(r, g, b, 1.0),
    }
}

/// Red at the left to blue at the right, across the canvas.
fn red_to_blue() -> Arc<GradientPaint> {
    Arc::new(GradientPaint::linear(
        Point::new(8.0, 0.0),
        Point::new(88.0, 0.0),
        vec![stop(0.0, 1.0, 0.0, 0.0), stop(1.0, 0.0, 0.0, 1.0)],
    ))
}

fn painted(fill: Option<Arc<GradientPaint>>, stroke: Option<Arc<GradientPaint>>) -> Primitive {
    Primitive::Path(Box::new(Path {
        cmds: ell(),
        fill: fill.as_ref().map(|_| Rgba::new(1.0, 1.0, 1.0, 1.0)),
        stroke: stroke
            .as_ref()
            .map(|_| Stroke::new(4.0, Rgba::new(1.0, 1.0, 1.0, 1.0))),
        shadow: None,
        paint: PathPaint {
            fill,
            stroke,
            text: false,
        },
    }))
}

/// A painted fill, a painted stroke mirrored past its ends, a radial fill
/// with a solid stroke, and a sweep.
struct Painted;

impl Draw for Painted {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        let radial = Arc::new(GradientPaint::radial(
            Point::new(60.0, 44.0),
            24.0,
            vec![
                stop(0.0, 1.0, 1.0, 0.2),
                stop(0.5, 0.2, 0.8, 0.3),
                stop(1.0, 0.1, 0.1, 0.6),
            ],
        ));
        let p = Point::new;
        let disc = Primitive::Path(Box::new(Path {
            cmds: vec![
                PathCmd::MoveTo(p(40.0, 44.0)),
                PathCmd::CubicTo(p(40.0, 30.0), p(80.0, 30.0), p(80.0, 44.0)),
                PathCmd::CubicTo(p(80.0, 58.0), p(40.0, 58.0), p(40.0, 44.0)),
                PathCmd::Close,
            ],
            fill: Some(Rgba::new(1.0, 1.0, 1.0, 1.0)),
            stroke: Some(Stroke::new(2.0, Rgba::new(0.9, 0.9, 0.9, 1.0))),
            shadow: None,
            paint: PathPaint {
                fill: Some(radial),
                ..PathPaint::default()
            },
        }));
        let mirrored = Arc::new(GradientPaint {
            extend: ExtendMode::Mirror,
            ..GradientPaint::linear(
                Point::new(8.0, 0.0),
                Point::new(36.0, 0.0),
                vec![stop(0.0, 1.0, 0.4, 0.0), stop(1.0, 0.0, 0.6, 1.0)],
            )
        });
        let sweep = Arc::new(GradientPaint::sweep(
            Point::new(80.0, 48.0),
            0.5,
            vec![
                stop(0.0, 1.0, 0.0, 0.0),
                stop(0.5, 0.0, 1.0, 0.0),
                stop(1.0, 0.0, 0.0, 1.0),
            ],
        ));
        let wheel = Primitive::Path(Box::new(Path {
            cmds: vec![
                PathCmd::MoveTo(p(68.0, 36.0)),
                PathCmd::LineTo(p(92.0, 36.0)),
                PathCmd::LineTo(p(92.0, 60.0)),
                PathCmd::LineTo(p(68.0, 60.0)),
                PathCmd::Close,
            ],
            fill: Some(Rgba::new(1.0, 1.0, 1.0, 0.8)),
            stroke: None,
            shadow: None,
            paint: PathPaint {
                fill: Some(sweep),
                ..PathPaint::default()
            },
        }));
        let scene = [
            painted(Some(red_to_blue()), None),
            painted(None, Some(mirrored)),
            disc,
            wheel,
        ];
        renderer.upload(gpu, &scene);
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "painted",
        });
        renderer.render_to_texture(gpu, target, CLEAR, [W as f32, H as f32]);
        gpu.read(target)
    }
}

#[test]
fn painted_paths_draw_alike_on_every_device_here() {
    let cpu = Painted.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Painted) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 200 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// The tessellated lane reads the ramp at each vertex where the mask lane
/// reads it at each pixel: they part only at the edges, where a mesh's
/// fringe is a ramp a pixel wide and a mask's each pixel's exact share.
#[test]
fn a_tessellated_painted_path_draws_as_its_mask_does() {
    let masked = Painted.draw(&mut CpuRaster::new());
    let mut meshes = CpuRaster::new();
    meshes.set_coverage_paths(false);
    let meshed = Painted.draw(&mut meshes);
    let near = differing(&masked, &meshed, 8);
    let far = differing(&masked, &meshed, 48);
    assert!(
        near * 12 < (W * H) as usize && far * 200 < (W * H) as usize,
        "{near} pixels differ by more than 8, {far} by more than 48"
    );
}

#[test]
fn a_tessellated_ramp_recolored_keeps_its_tessellation() {
    let mut kit = Kit::tessellating();
    let mut path = Path {
        cmds: ell(),
        fill: Some(Rgba::new(1.0, 1.0, 1.0, 1.0)),
        stroke: None,
        shadow: None,
        paint: PathPaint {
            fill: Some(red_to_blue()),
            ..PathPaint::default()
        },
    };
    let pixels = kit.draw(&[Primitive::Path(Box::new(path.clone()))]);
    let [b0, _, r0, _] = at(&pixels, 12, 16);
    assert!(r0 > 200 && b0 < 100, "red at the left: {b0} {r0}");
    path.paint.fill = Some(Arc::new(GradientPaint::linear(
        Point::new(8.0, 0.0),
        Point::new(88.0, 0.0),
        vec![stop(0.0, 0.0, 0.0, 1.0), stop(1.0, 1.0, 0.0, 0.0)],
    )));
    let pixels = kit.draw(&[Primitive::Path(Box::new(path))]);
    let stats = kit.r.frame_stats();
    assert_eq!(stats.path_tessellations, 0, "the shape held still");
    assert_eq!(stats.clip_mask_builds, 0, "no mask drawn");
    let [b0, _, r0, _] = at(&pixels, 12, 16);
    assert!(b0 > 200 && r0 < 100, "blue at the left now: {b0} {r0}");
    assert_eq!(at(&pixels, 60, 44), [0, 0, 0, 255], "the notch");
}

#[test]
fn a_gradient_fill_runs_across_the_shape_and_stays_inside_it() {
    for mut kit in [Kit::new(), Kit::tessellating()] {
        let pixels = kit.draw(&[painted(Some(red_to_blue()), None)]);
        // A twentieth of the way in, a twentieth of the far end's light.
        let [b0, _, r0, _] = at(&pixels, 12, 16);
        let [b1, _, r1, _] = at(&pixels, 84, 16);
        assert!(
            r0 > 200 && b0 < 100,
            "red at the left: {:?}",
            at(&pixels, 12, 16)
        );
        assert!(
            b1 > 200 && r1 < 100,
            "blue at the right: {:?}",
            at(&pixels, 84, 16)
        );
        // Down the L's stem it stays the left's red; its notch is empty.
        let [b2, _, r2, _] = at(&pixels, 16, 50);
        assert!(r2 > 200 && b2 < 100, "the stem: {:?}", at(&pixels, 16, 50));
        assert_eq!(at(&pixels, 60, 44), [0, 0, 0, 255], "the notch");
        assert_eq!(at(&pixels, 4, 4), [0, 0, 0, 255], "outside");
    }
}

#[test]
fn a_ramp_of_one_color_draws_what_the_color_does() {
    let teal = Rgba::new(0.1, 0.6, 0.5, 1.0);
    let one = Arc::new(GradientPaint::linear(
        Point::new(0.0, 0.0),
        Point::new(1.0, 0.0),
        vec![GradientStop {
            offset: 0.0,
            color: teal,
        }],
    ));
    for mut kit in [Kit::new(), Kit::tessellating()] {
        let ramp = kit.draw(&[painted(Some(one.clone()), None)]);
        let solid = kit.draw(&[Primitive::Path(Box::new(Path {
            cmds: ell(),
            fill: Some(teal),
            stroke: None,
            shadow: None,
            paint: PathPaint::default(),
        }))]);
        let worst = ramp
            .iter()
            .zip(&solid)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(worst <= 2, "edges and inside alike, {worst} apart at most");
    }
}

#[test]
fn a_gradient_stroke_paints_the_outline_only() {
    for mut kit in [Kit::new(), Kit::tessellating()] {
        let pixels = kit.draw(&[painted(None, Some(red_to_blue()))]);
        // On the top edge, near each end.
        let [b0, _, r0, _] = at(&pixels, 12, 8);
        let [b1, _, r1, _] = at(&pixels, 84, 8);
        assert!(
            r0 > 150 && b0 < 80,
            "red at the left: {:?}",
            at(&pixels, 12, 8)
        );
        assert!(
            b1 > 150 && r1 < 80,
            "blue at the right: {:?}",
            at(&pixels, 84, 8)
        );
        // Inside the L, away from its edges, nothing.
        assert_eq!(at(&pixels, 16, 30), [0, 0, 0, 255], "inside");
        assert_eq!(at(&pixels, 60, 44), [0, 0, 0, 255], "the notch");
    }
}

#[test]
fn a_painted_fill_under_a_solid_stroke_keeps_both() {
    for mut kit in [Kit::new(), Kit::tessellating()] {
        let mut path = Path {
            cmds: ell(),
            fill: Some(Rgba::new(1.0, 1.0, 1.0, 1.0)),
            stroke: Some(Stroke::new(4.0, Rgba::new(0.0, 1.0, 0.0, 1.0))),
            shadow: None,
            paint: PathPaint {
                fill: Some(red_to_blue()),
                ..PathPaint::default()
            },
        };
        let pixels = kit.draw(&[Primitive::Path(Box::new(path.clone()))]);
        let [b, g, r, _] = at(&pixels, 50, 8);
        assert!(
            g > 200 && r < 60 && b < 60,
            "the green stroke on top: {b} {g} {r}"
        );
        let [b, g, r, _] = at(&pixels, 50, 16);
        assert!(g < 30 && r > 60 && b > 60, "the ramp under it: {b} {g} {r}");
        // A recolor of the ramp keeps the fill's mask.
        path.paint.fill = Some(Arc::new(GradientPaint::linear(
            Point::new(8.0, 0.0),
            Point::new(88.0, 0.0),
            vec![stop(0.0, 0.0, 0.0, 1.0), stop(1.0, 1.0, 0.0, 0.0)],
        )));
        let pixels = kit.draw(&[Primitive::Path(Box::new(path))]);
        assert_eq!(
            kit.r.frame_stats().clip_mask_builds,
            0,
            "the shape held still"
        );
        let [b0, _, r0, _] = at(&pixels, 12, 16);
        assert!(b0 > 200 && r0 < 100, "blue at the left now: {b0} {r0}");
    }
}

#[test]
fn an_svg_gradient_fill_draws() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64">
        <defs>
            <linearGradient id="g"><stop offset="0" stop-color="red"/>
                <stop offset="1" stop-color="blue"/></linearGradient>
        </defs>
        <path d="M8 8 H88 V24 H24 V56 H8 Z" fill="url(#g)"/>
    </svg>"##;
    let scene = viso_render::svg::parse_svg(svg).expect("valid svg");
    for mut kit in [Kit::new(), Kit::tessellating()] {
        let pixels = kit.draw(&scene.prims);
        let [b0, _, r0, _] = at(&pixels, 10, 16);
        let [b1, _, r1, _] = at(&pixels, 86, 16);
        assert!(r0 > 200 && b0 < 60, "red at the left: {b0} {r0}");
        assert!(b1 > 200 && r1 < 60, "blue at the right: {b1} {r1}");
        assert_eq!(at(&pixels, 60, 44), [0, 0, 0, 255], "the notch");
    }
}
