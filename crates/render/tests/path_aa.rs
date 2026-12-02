//! A solid path's antialiased edge, drawn both ways the headless reference
//! can: as the scanline coverage mask it fills with, and as the fringed mesh
//! every GPU device draws. The two edges agree, light on dark and dark on
//! light, and each device here draws the mesh as the reference does. A fill
//! that is text weighs its edge by its ink, through either.

mod devices;

use devices::{Device, Draw, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_render::{Path, PathCmd, PathPaint, Point, Primitive, Quad, Rect, Renderer, Rgba};

const W: u32 = 200;
const H: u32 = 120;

fn path(cmds: Vec<PathCmd>, color: Rgba, text: bool) -> Primitive {
    Primitive::Path(Box::new(Path {
        cmds,
        fill: Some(color),
        stroke: None,
        shadow: None,
        paint: PathPaint {
            text,
            ..PathPaint::default()
        },
    }))
}

fn polygon(points: &[(f32, f32)]) -> Vec<PathCmd> {
    let mut cmds: Vec<PathCmd> = points
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            let p = Point::new(x, y);
            if i == 0 {
                PathCmd::MoveTo(p)
            } else {
                PathCmd::LineTo(p)
            }
        })
        .collect();
    cmds.push(PathCmd::Close);
    cmds
}

/// A circle about `(cx, cy)` of radius `r`, four cubic quarters.
fn circle(cx: f32, cy: f32, r: f32) -> Vec<PathCmd> {
    let k = 0.552_284_8 * r;
    let p = Point::new;
    vec![
        PathCmd::MoveTo(p(cx + r, cy)),
        PathCmd::CubicTo(p(cx + r, cy + k), p(cx + k, cy + r), p(cx, cy + r)),
        PathCmd::CubicTo(p(cx - k, cy + r), p(cx - r, cy + k), p(cx - r, cy)),
        PathCmd::CubicTo(p(cx - r, cy - k), p(cx - k, cy - r), p(cx, cy - r)),
        PathCmd::CubicTo(p(cx + k, cy - r), p(cx + r, cy - k), p(cx + r, cy)),
        PathCmd::Close,
    ]
}

/// A five-pointed star about `(cx, cy)`, its points `r` out.
fn star(cx: f32, cy: f32, r: f32) -> Vec<PathCmd> {
    let points: Vec<(f32, f32)> = (0..10)
        .map(|i| {
            let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
            let d = if i % 2 == 0 { r } else { r * 0.4 };
            (cx + d * a.cos(), cy + d * a.sin())
        })
        .collect();
    polygon(&points)
}

/// Shapes whose edges cross the pixels every way: a circle off the pixel
/// grid, a turned square, a star, a sliver, a needle, a notched block and a
/// block split by a hairline slit, in dark ink on the white above and in
/// white on the dark band below; as text when `text`.
fn shapes(text: bool) -> Vec<Primitive> {
    let path = |cmds, ink| path(cmds, ink, text);
    let mut scene = vec![Primitive::Quad(Quad {
        rect: Rect::new(0.0, 60.0, W as f32, 60.0),
        color: Rgba::new(0.02, 0.02, 0.03, 1.0),
        radius: 0.0,
        border: viso_render::Border::NONE,
    })];
    for (dy, ink) in [
        (0.0, Rgba::new(0.05, 0.05, 0.08, 1.0)),
        (60.0, Rgba::new(1.0, 1.0, 1.0, 1.0)),
    ] {
        let turned: Vec<(f32, f32)> = (0..4)
            .map(|i| {
                let a = 0.52 + std::f32::consts::FRAC_PI_2 * i as f32;
                (60.3 + 15.0 * a.cos(), dy + 30.2 + 15.0 * a.sin())
            })
            .collect();
        scene.extend([
            path(circle(25.37, dy + 29.81, 17.6), ink),
            path(polygon(&turned), ink),
            path(star(102.6, dy + 31.4, 20.0), ink),
            path(
                polygon(&[
                    (128.2, dy + 8.0),
                    (129.0, dy + 8.0),
                    (132.7, dy + 52.0),
                    (131.9, dy + 52.0),
                ]),
                ink,
            ),
            path(
                polygon(&[(140.0, dy + 54.0), (146.5, dy + 6.3), (153.0, dy + 54.0)]),
                ink,
            ),
            path(
                polygon(&[
                    (164.0, dy + 43.2),
                    (178.6, dy + 43.2),
                    (180.1, dy + 56.0),
                    (181.6, dy + 43.2),
                    (196.0, dy + 43.2),
                    (196.0, dy + 57.6),
                    (164.0, dy + 57.6),
                ]),
                ink,
            ),
            path(
                polygon(&[
                    (170.0, dy + 10.0),
                    (190.0, dy + 10.0),
                    (190.0, dy + 40.0),
                    (180.0, dy + 22.0),
                    (170.0, dy + 40.0),
                ]),
                ink,
            ),
        ]);
    }
    scene
}

/// The shapes, as text when the flag is set.
struct Shapes(bool);

impl Draw for Shapes {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        renderer.upload(gpu, &shapes(self.0));
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8UnormSrgb,
            render_target: true,
            label: "path-aa",
        });
        renderer.render_to_texture(gpu, target, [1.0; 4], [W as f32, H as f32]);
        gpu.read(target)
    }
}

/// The largest channel difference, and how many pixels pass `loose`.
fn apart(a: &[u8], b: &[u8], loose: u8) -> (u8, usize) {
    let mut most = 0;
    let mut past = 0;
    for (p, q) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let d = (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap_or(0);
        most = most.max(d);
        past += usize::from(d > loose);
    }
    (most, past)
}

/// The mask's edge is each pixel's exact share of the shape; the mesh's is
/// a ramp a pixel wide across the outline, pulled in short where moving its
/// covered side in would fold the shape. They part where that cannot
/// follow the shape: the tip of a slit thinner than a pixel, whose sides'
/// ramps overlap, and a pixel barely touched by a curve, which only the
/// exact share sees (a few levels of light, many in sRGB's dark end).
#[test]
fn a_mask_edge_and_a_mesh_edge_agree() {
    for text in [false, true] {
        let masked = Shapes(text).draw(&mut CpuRaster::new());
        let mut meshes = CpuRaster::new();
        meshes.set_coverage_paths(false);
        let meshed = Shapes(text).draw(&mut meshes);
        let (most, near) = apart(&masked, &meshed, 8);
        let (_, far) = apart(&masked, &meshed, 24);
        assert!(
            near <= 160 && far <= 32,
            "text {text}: mask and mesh edges differ by up to {most}: {near} pixels by more than 8, {far} by more than 24"
        );
    }
}

/// Text's edge blends as it would in encoded space, which is darker than
/// linear light's both ways: dark ink on light grows bolder, light ink on
/// dark thinner, as glyphs do.
#[test]
fn a_text_fill_weighs_its_edge_by_its_ink() {
    for coverage_paths in [true, false] {
        let mut gpu = CpuRaster::new();
        gpu.set_coverage_paths(coverage_paths);
        let plain = Shapes(false).draw(&mut gpu);
        let text = Shapes(true).draw(&mut gpu);
        // How many edge pixels text draws darker, above the band and on it,
        // and how many lighter.
        let (mut bolder, mut thinner, mut lighter) = (0, 0, 0);
        for (i, (p, t)) in plain
            .as_chunks::<4>()
            .0
            .iter()
            .zip(text.as_chunks::<4>().0)
            .enumerate()
        {
            let (p, t) = (p[1], t[1]);
            match t.cmp(&p) {
                std::cmp::Ordering::Less if i / (W as usize) < 60 => bolder += 1,
                std::cmp::Ordering::Less => thinner += 1,
                std::cmp::Ordering::Greater => lighter += 1,
                std::cmp::Ordering::Equal => {}
            }
        }
        assert!(
            bolder > 300 && thinner > 300 && lighter == 0,
            "coverage paths {coverage_paths}: text drew {bolder} edge pixels bolder, \
             {thinner} thinner and {lighter} lighter"
        );
    }
}

#[test]
fn every_device_draws_the_mesh_edge_as_the_reference() {
    for text in [false, true] {
        let mut meshes = CpuRaster::new();
        meshes.set_coverage_paths(false);
        let reference = Shapes(text).draw(&mut meshes);
        for (device, px) in on_devices(&Shapes(text)) {
            let (most, past) = apart(&reference, &px, 4);
            assert!(
                past * 400 < (W * H) as usize,
                "{device}, text {text}: {past} pixels differ from the reference by more than 4 (up to {most})"
            );
        }
    }
}
