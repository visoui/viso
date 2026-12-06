//! The golden scenes, shared by the headless golden test and every device
//! backend's test: each builds its primitives (and uploads the textures they
//! sample) against any [`GpuBackend`]. The headless test pins the reference
//! rasterizer to its baselines; a device test compares its frame with the
//! reference rendered in-process, so it needs no baseline files.

#![allow(dead_code)]

use std::path::PathBuf;

use viso_gpu::{
    AddressMode, CpuRaster, FilterMode, GpuBackend, RawWindowHandle, SamplerDesc, TextureDesc,
    TextureFormat, TextureId,
};
use viso_render::{
    Align, Align2, AnalyticCapsule, AnalyticLine, Border, DashPattern, Fit, GlyphLane,
    GlyphRunDraw, ImageRect, LineCap, LineDash, LineJoin, LineMesh, LineVertex, MeshPlace,
    NineSlice, Path, PathCmd, Point, Primitive, Rect, Renderer, Rgba, Stroke, TiledImage,
    test_glyphs, test_scene, test_texture,
};

pub const W: u32 = 128;
pub const H: u32 = 96;
/// Opaque dark gray, premultiplied.
pub const CLEAR: [f32; 4] = [0.1, 0.1, 0.1, 1.0];

/// One committed golden scene.
#[derive(Clone, Copy, Debug)]
pub enum GoldenScene {
    Quad,
    ImageFamily,
    Path,
    Stroke,
    Analytic,
    Lines,
    Gradients,
    Borders,
    Corners,
    SmoothCorners,
    Projected,
}

impl GoldenScene {
    pub const ALL: [GoldenScene; 11] = [
        Self::Quad,
        Self::ImageFamily,
        Self::Path,
        Self::Stroke,
        Self::Analytic,
        Self::Lines,
        Self::Gradients,
        Self::Borders,
        Self::Corners,
        Self::SmoothCorners,
        Self::Projected,
    ];

    /// The baseline: a PNG under `tests/golden/`.
    pub fn golden_path(self) -> PathBuf {
        let file = match self {
            Self::Quad => "quad_scene",
            Self::ImageFamily => "image_family",
            Self::Path => "path_scene",
            Self::Stroke => "stroke_scene",
            Self::Analytic => "analytic_scene",
            Self::Lines => "lines_scene",
            Self::Gradients => "gradient_scene",
            Self::Borders => "border_scene",
            Self::Corners => "corner_scene",
            Self::SmoothCorners => "smooth_corner_scene",
            Self::Projected => "projected_scene",
        };
        viso_image::snapshot::golden::path(env!("CARGO_MANIFEST_DIR"), file)
    }

    /// Build the scene's primitives, creating and uploading what they sample.
    pub fn build<B: GpuBackend>(self, gpu: &mut B) -> Vec<Primitive> {
        match self {
            Self::Quad => quad(gpu),
            Self::ImageFamily => image_family(gpu),
            Self::Path => path(),
            Self::Stroke => stroke(),
            Self::Analytic => analytic(),
            Self::Lines => lines(),
            Self::Gradients => gradients(),
            Self::Borders => borders(),
            Self::Corners => corners(),
            Self::SmoothCorners => smooth_corners(),
            Self::Projected => projected(),
        }
    }
}

/// Render `scene` through the full renderer into a fresh sRGB BGRA8 render target
/// on `gpu`, returning the target for read-back.
pub fn render_to_target<B: GpuBackend>(gpu: &mut B, scene: GoldenScene) -> TextureId {
    let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    let primitives = scene.build(gpu);
    renderer.upload(gpu, &primitives);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "golden-target",
    });
    renderer.render_to_texture(gpu, target, CLEAR, [W as f32, H as f32]);
    target
}

/// Render `scene` through the headless reference rasterizer; BGRA8, top-left.
pub fn reference(scene: GoldenScene) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let primitives = scene.build(&mut gpu);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    gpu.read_pixels_bgra8(surface)
}

/// How far a device rendering is from its golden.
#[derive(Debug)]
pub struct GoldenDiff {
    /// Largest per-channel difference anywhere.
    pub worst: u8,
    /// Pixels with any channel differing by more than `tol`.
    pub pixels_over: usize,
    /// The first such pixel, `(x, y)`.
    pub first_over: Option<(u32, u32)>,
}

/// Compare BGRA8 `actual` with `expected` at per-channel tolerance `tol`.
pub fn diff(actual: &[u8], expected: &[u8], tol: u8) -> GoldenDiff {
    assert_eq!(actual.len(), expected.len(), "golden size mismatch");
    let mut out = GoldenDiff {
        worst: 0,
        pixels_over: 0,
        first_over: None,
    };
    for (i, (a, e)) in actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0)
        .enumerate()
    {
        let d = a
            .iter()
            .zip(e)
            .map(|(a, e)| a.abs_diff(*e))
            .max()
            .unwrap_or(0);
        out.worst = out.worst.max(d);
        if d > tol {
            out.pixels_over += 1;
            out.first_over
                .get_or_insert(((i as u32) % W, (i as u32) / W));
        }
    }
    out
}

/// Device rasterizers differ from the headless reference only in arithmetic
/// precision (fixed-point sample snapping, derivative-based AA, filter
/// weights): a device frame matches when every channel is within `DEVICE_TOL`
/// but for at most `DEVICE_EDGE_PIXELS` edge pixels.
pub const DEVICE_TOL: u8 = 4;
pub const DEVICE_EDGE_PIXELS: usize = 8;

/// Assert a device frame of `scene` matches the headless reference.
pub fn assert_device_matches(scene: GoldenScene, actual: &[u8]) {
    let d = diff(actual, &reference(scene), DEVICE_TOL);
    eprintln!("{scene:?}: {d:?}");
    assert!(
        d.pixels_over <= DEVICE_EDGE_PIXELS,
        "{scene:?}: {} pixels differ by more than {DEVICE_TOL} (limit {DEVICE_EDGE_PIXELS}), \
         worst {}, first at {:?}",
        d.pixels_over,
        d.worst,
        d.first_over
    );
}

fn quad<B: GpuBackend>(gpu: &mut B) -> Vec<Primitive> {
    // Create and upload the Image test texture (BGRA8 checkerboard).
    let (tw, th, texels) = test_texture();
    let texture = gpu.create_texture(&TextureDesc {
        width: tw,
        height: th,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: false,
        label: "test-checkerboard",
    });
    gpu.write_texture(texture, 0, 0, tw, th, &texels);

    // Create and upload the A8 glyph coverage atlas, then assemble the run.
    let tg = test_glyphs([6.0, 4.0], 22.0);
    let atlas = gpu.create_texture(&TextureDesc {
        width: tg.atlas_size,
        height: tg.atlas_size,
        format: TextureFormat::R8Unorm,
        render_target: false,
        label: "test-glyph-atlas",
    });
    gpu.write_texture(atlas, 0, 0, tg.atlas_size, tg.atlas_size, &tg.atlas_pixels);
    let glyphs = GlyphRunDraw {
        glyphs: tg.glyphs.into(),
        origin: viso_render::Point::ZERO,
        atlas,
        color: tg.color,
        lane: GlyphLane::CoverageA8,
    };

    test_scene(texture, glyphs)
}

/// Render the image-family scene: the high-level [`ImageRect`]/[`NineSlice`]/
/// [`TiledImage`] convenience types all lower into the low-level Image family on
/// the CPU, so this exercises fit/align, nine-patch expansion, the tiled
/// single-instance Repeat fast path, and Nearest vs Linear sampling — end to end
/// through the headless rasterizer.
fn image_family<B: GpuBackend>(gpu: &mut B) -> Vec<Primitive> {
    let (tw, th, texels) = test_texture();
    let texture = gpu.create_texture(&TextureDesc {
        width: tw,
        height: th,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: false,
        label: "image-family-checkerboard",
    });
    gpu.write_texture(texture, 0, 0, tw, th, &texels);
    let tex_size = [tw, th];

    let mut scene: Vec<Primitive> = Vec::new();

    // Top-left: Contain into a wide box, centered — the 4×4 stays square and is
    // letterboxed with the clear color on both sides. Nearest sampling keeps the
    // cells crisp (no seam blending).
    let contain = ImageRect {
        fit: Fit::Contain,
        align: Align2::CENTER,
        sampler: SamplerDesc {
            filter: FilterMode::Nearest,
            address: AddressMode::ClampToEdge,
        },
        ..ImageRect::new(
            Rect {
                x: 4.0,
                y: 4.0,
                w: 56.0,
                h: 28.0,
            },
            texture,
            tex_size,
        )
    };
    scene.push(Primitive::Image(contain.to_image_draw()));

    // Top-right: Cover into a tall box, top-aligned — fills the box, crops the
    // bottom of the source. Linear sampling blends the cell seams.
    let cover = ImageRect {
        fit: Fit::Cover,
        align: Align2 {
            x: Align::Center,
            y: Align::Start,
        },
        ..ImageRect::new(
            Rect {
                x: 68.0,
                y: 4.0,
                w: 28.0,
                h: 44.0,
            },
            texture,
            tex_size,
        )
    };
    scene.push(Primitive::Image(cover.to_image_draw()));

    // Bottom-left: a nine-slice with a 1px inset — corners stay 1×1 source
    // texels (unscaled), edges/center stretch across a 40×36 box.
    let nine = NineSlice::new(
        texture,
        tex_size,
        Rect {
            x: 4.0,
            y: 52.0,
            w: 40.0,
            h: 36.0,
        },
        1.0,
    );
    for d in nine.to_image_draws() {
        scene.push(Primitive::Image(d));
    }

    // Bottom-right: tile the whole 4×4 texture across a 44×36 box via the
    // single-instance Repeat fast path (uv rect exceeds 0..1).
    let tiled = TiledImage::new(
        texture,
        tex_size,
        Rect {
            x: 52.0,
            y: 52.0,
            w: 44.0,
            h: 36.0,
        },
    );
    for d in tiled.to_image_draws() {
        scene.push(Primitive::Image(d));
    }
    scene
}

/// Render the vector-path scene: a filled+stroked convex outline (a pentagon) and
/// a filled+stroked concave outline (a five-pointed star), tessellated through the
/// retained vector-mesh lane and rasterized headless. Covers fill + stroke
/// over both convex and concave geometry.
fn path() -> Vec<Primitive> {
    let stroke = Stroke::new(2.0, Rgba::new(0.05, 0.1, 0.2, 1.0));

    // Convex: an upright pentagon on the left.
    let pentagon = Path {
        cmds: vec![
            PathCmd::MoveTo(Point::new(32.0, 12.0)),
            PathCmd::LineTo(Point::new(54.0, 30.0)),
            PathCmd::LineTo(Point::new(45.0, 58.0)),
            PathCmd::LineTo(Point::new(19.0, 58.0)),
            PathCmd::LineTo(Point::new(10.0, 30.0)),
            PathCmd::Close,
        ],
        fill: Some(Rgba::new(0.2, 0.6, 0.35, 1.0)),
        shadow: None,
        stroke: Some(stroke),
        paint: Default::default(),
    };

    // Concave: a five-pointed star on the right (alternating outer/inner radii).
    let mut cmds = Vec::with_capacity(11);
    let (cx, cy, outer, inner) = (94.0f32, 40.0f32, 26.0f32, 11.0f32);
    for k in 0..10 {
        let r = if k % 2 == 0 { outer } else { inner };
        let a = std::f32::consts::FRAC_PI_2 - (k as f32) * std::f32::consts::PI / 5.0;
        let p = Point::new(cx + r * a.cos(), cy - r * a.sin());
        cmds.push(if k == 0 {
            PathCmd::MoveTo(p)
        } else {
            PathCmd::LineTo(p)
        });
    }
    cmds.push(PathCmd::Close);
    let star = Path {
        cmds,
        fill: Some(Rgba::new(0.85, 0.55, 0.15, 1.0)),
        shadow: None,
        stroke: Some(stroke),
        paint: Default::default(),
    };

    vec![
        Primitive::Path(Box::new(pentagon)),
        Primitive::Path(Box::new(star)),
    ]
}

/// Render open-subpath stroke features: square and round
/// caps, a real round join, and a dashed stroke — all through the retained
/// vector-mesh lane, rasterized headless.
fn stroke() -> Vec<Primitive> {
    let ink = Rgba::new(0.1, 0.15, 0.25, 1.0);

    // An open L-polyline with square caps and a round join.
    let squared = Path {
        cmds: vec![
            PathCmd::MoveTo(Point::new(16.0, 20.0)),
            PathCmd::LineTo(Point::new(56.0, 20.0)),
            PathCmd::LineTo(Point::new(56.0, 56.0)),
        ],
        fill: None,
        shadow: None,
        stroke: Some(Stroke {
            width: 7.0,
            cap: LineCap::Square,
            join: LineJoin::Round,
            ..Stroke::new(7.0, ink)
        }),
        paint: Default::default(),
    };

    // An open polyline with round caps and a round join.
    let rounded = Path {
        cmds: vec![
            PathCmd::MoveTo(Point::new(74.0, 56.0)),
            PathCmd::LineTo(Point::new(74.0, 20.0)),
            PathCmd::LineTo(Point::new(112.0, 20.0)),
        ],
        fill: None,
        shadow: None,
        stroke: Some(Stroke {
            width: 7.0,
            cap: LineCap::Round,
            join: LineJoin::Round,
            ..Stroke::new(7.0, ink)
        }),
        paint: Default::default(),
    };

    // A dashed horizontal stroke across the bottom with round caps per dash.
    let dashed = Path {
        cmds: vec![
            PathCmd::MoveTo(Point::new(16.0, 78.0)),
            PathCmd::LineTo(Point::new(112.0, 78.0)),
        ],
        fill: None,
        shadow: None,
        stroke: Some(Stroke {
            width: 5.0,
            cap: LineCap::Round,
            dash: Some(DashPattern::new(&[10.0, 6.0], 0.0)),
            ..Stroke::new(5.0, Rgba::new(0.7, 0.25, 0.2, 1.0))
        }),
        paint: Default::default(),
    };

    vec![
        Primitive::Path(Box::new(squared)),
        Primitive::Path(Box::new(rounded)),
        Primitive::Path(Box::new(dashed)),
    ]
}

/// The analytic line family: a butt, a square and a round cap, a bordered
/// diagonal and a translucent square-capped one crossing it, and a bordered
/// capsule.
/// A dark ramp across the top half, slow enough to band undithered, and a
/// mesh gradient in a rounded box below it.
/// Borders past one width and one color: four sides in four colors round
/// a rounded card, a dashed one and a dotted one laid outside a box, a
/// sweep painting a thick one, and sides of four widths astride the edge.
fn borders() -> Vec<Primitive> {
    use std::sync::Arc;
    use viso_math::Insets;
    use viso_render::{BorderAlign, BorderStyle, BoxBorder, Corners, GradientPaint, GradientStop};
    let white = Rgba::new(0.95, 0.95, 0.95, 1.0);
    let plain = |rect: Rect, radius: f32, width: f32| {
        BoxBorder::new(
            rect,
            Corners::uniform(radius),
            Border {
                width,
                color: white,
            },
        )
    };
    let stop = |offset: f32, color: Rgba| GradientStop { offset, color };
    let swept = Rect::new(70.0, 6.0, 50.0, 36.0);
    let all = [
        BoxBorder {
            colors: [
                Rgba::new(0.9, 0.25, 0.3, 1.0),
                Rgba::new(0.3, 0.8, 0.4, 1.0),
                Rgba::new(0.25, 0.45, 0.95, 1.0),
                Rgba::new(0.95, 0.8, 0.3, 1.0),
            ],
            ..plain(Rect::new(6.0, 6.0, 54.5, 36.0), 7.0, 4.0)
        },
        BoxBorder {
            paint: Some(Arc::new(GradientPaint::sweep(
                Point::new(swept.x + swept.w * 0.5, swept.y + swept.h * 0.5),
                0.3,
                vec![
                    stop(0.0, Rgba::new(0.95, 0.3, 0.5, 1.0)),
                    stop(0.5, Rgba::new(0.3, 0.6, 0.95, 1.0)),
                    stop(1.0, Rgba::new(0.95, 0.3, 0.5, 1.0)),
                ],
            ))),
            ..plain(swept, 9.0, 5.0)
        },
        BoxBorder {
            style: BorderStyle::Dashed,
            align: BorderAlign::Outside,
            phase: 1.5,
            ..plain(Rect::new(10.0, 56.0, 30.0, 28.0), 5.0, 2.0)
        },
        BoxBorder {
            style: BorderStyle::Dotted,
            align: BorderAlign::Outside,
            ..plain(Rect::new(54.0, 57.0, 26.0, 26.0), 13.0, 3.0)
        },
        BoxBorder {
            widths: Insets {
                top: 2.0,
                right: 6.0,
                bottom: 4.0,
                left: 1.0,
            },
            align: BorderAlign::Center,
            ..plain(Rect::new(94.0, 56.0, 26.0, 30.0), 6.0, 1.0)
        },
    ];
    all.into_iter()
        .map(|b| Primitive::Border(Box::new(b)))
        .collect()
}

/// Corners of every shape: a squircle, a bevel, a scoop and a notch filled
/// with a border; a squircle clip holding a bar that runs past it; a
/// gradient masked to a squircle; a dashed border round a squircle.
fn corners() -> Vec<Primitive> {
    use viso_render::{
        AnalyticRRect, BorderStyle, BoxBorder, CornerShape, Corners, ExtendMode, Gradient,
        GradientKind, GradientStop, InterpolationSpace, LayerClip, Quad, RoundMask,
    };
    let fill = Rgba::new(0.85, 0.55, 0.25, 1.0);
    let line = Rgba::new(0.95, 0.95, 0.95, 1.0);
    let shaped = |rect: Rect, radius: f32, shape: CornerShape| {
        Primitive::AnalyticRRect(AnalyticRRect {
            rect,
            color: fill,
            radius: Corners::uniform(radius).shaped(shape),
            border: Border {
                width: 2.0,
                color: line,
            },
        })
    };
    let squircle = Corners::uniform(12.0).shaped(CornerShape::SQUIRCLE);
    let clip = Rect::new(4.0, 52.0, 38.0, 40.0);
    let masked = Rect::new(46.0, 52.0, 38.0, 40.0);
    let stop = |offset: f32, color: Rgba| GradientStop { offset, color };
    let gradient = Gradient {
        rect: masked,
        kind: GradientKind::Linear,
        extend: ExtendMode::Clamp,
        p0: Point::new(masked.x, masked.y),
        p1: Point::new(masked.x + masked.w, masked.y + masked.h),
        stops: vec![
            stop(0.0, Rgba::new(0.3, 0.5, 0.95, 1.0)),
            stop(1.0, Rgba::new(0.9, 0.3, 0.6, 1.0)),
        ],
        interp: InterpolationSpace::LinearRgb,
        mask: Some(RoundMask {
            rect: masked,
            radius: squircle,
        }),
    };
    vec![
        shaped(Rect::new(4.0, 4.0, 28.0, 40.0), 9.0, CornerShape::SQUIRCLE),
        shaped(Rect::new(36.0, 4.0, 28.0, 40.0), 7.0, CornerShape::BEVEL),
        shaped(Rect::new(68.0, 4.0, 28.0, 40.0), 7.0, CornerShape::SCOOP),
        shaped(Rect::new(100.0, 4.0, 24.0, 40.0), 6.0, CornerShape::NOTCH),
        Primitive::Layer(LayerClip {
            clip,
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::ClipCorners(squircle),
        Primitive::Quad(Quad {
            rect: Rect::new(0.0, 60.0, 50.0, 30.0),
            color: Rgba::new(0.35, 0.75, 0.45, 1.0),
            radius: 0.0,
            border: Border::NONE,
        }),
        Primitive::LayerEnd,
        Primitive::Gradient(gradient),
        Primitive::Border(Box::new(BoxBorder {
            style: BorderStyle::Dashed,
            ..BoxBorder::new(
                Rect::new(90.0, 54.0, 34.0, 36.0),
                squircle,
                Border {
                    width: 3.0,
                    color: line,
                },
            )
        })),
    ]
}

/// Smooth corners beside the round and squircle ones of the same radius,
/// each bordered; a smooth pill and circle; a thick border, whose inner edge
/// is the curve of the radius less it; a smooth clip holding a bar that runs
/// past it; a dashed border round a smooth box.
fn smooth_corners() -> Vec<Primitive> {
    use viso_render::{
        AnalyticRRect, BorderStyle, BoxBorder, CornerShape, Corners, LayerClip, Quad,
    };
    let fill = Rgba::new(0.85, 0.55, 0.25, 1.0);
    let line = Rgba::new(0.95, 0.95, 0.95, 1.0);
    let shaped = |rect: Rect, radius: f32, shape: CornerShape, width: f32| {
        Primitive::AnalyticRRect(AnalyticRRect {
            rect,
            color: fill,
            radius: Corners::uniform(radius).shaped(shape),
            border: Border { width, color: line },
        })
    };
    let smooth = CornerShape::SMOOTH;
    let clip = Rect::new(58.0, 50.0, 30.0, 42.0);
    vec![
        shaped(
            Rect::new(4.0, 4.0, 38.0, 40.0),
            6.0,
            CornerShape::ROUND,
            2.0,
        ),
        shaped(
            Rect::new(46.0, 4.0, 38.0, 40.0),
            6.0,
            CornerShape::SQUIRCLE,
            2.0,
        ),
        shaped(Rect::new(88.0, 4.0, 36.0, 40.0), 6.0, smooth, 2.0),
        shaped(Rect::new(4.0, 50.0, 50.0, 20.0), 10.0, smooth, 0.0),
        shaped(Rect::new(4.0, 72.0, 20.0, 20.0), 10.0, smooth, 0.0),
        shaped(Rect::new(28.0, 72.0, 26.0, 20.0), 3.0, smooth, 4.0),
        Primitive::Layer(LayerClip {
            clip,
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::ClipCorners(Corners::uniform(5.0).shaped(smooth)),
        Primitive::Quad(Quad {
            rect: Rect::new(50.0, 58.0, 50.0, 26.0),
            color: Rgba::new(0.35, 0.75, 0.45, 1.0),
            radius: 0.0,
            border: Border::NONE,
        }),
        Primitive::LayerEnd,
        Primitive::Border(Box::new(BoxBorder {
            style: BorderStyle::Dashed,
            ..BoxBorder::new(
                Rect::new(92.0, 50.0, 32.0, 42.0),
                Corners::uniform(5.0).shaped(smooth),
                Border {
                    width: 3.0,
                    color: line,
                },
            )
        })),
    ]
}

fn gradients() -> Vec<Primitive> {
    use viso_render::{
        Corners, ExtendMode, Gradient, GradientKind, GradientStop, InterpolationSpace, LayerClip,
        MeshGradient,
    };
    let grey = |b: u8, offset: f32| {
        let v = viso_gpu::srgb::decode(b);
        GradientStop {
            offset,
            color: Rgba::new(v, v * 1.05, v * 1.2, 1.0),
        }
    };
    let ramp = Primitive::Gradient(Gradient {
        rect: Rect::new(0.0, 0.0, W as f32, 44.0),
        kind: GradientKind::Linear,
        extend: ExtendMode::Clamp,
        p0: Point::new(0.0, 0.0),
        p1: Point::new(W as f32, 44.0),
        stops: vec![grey(14, 0.0), grey(30, 1.0)],
        interp: InterpolationSpace::LinearRgb,
        mask: None,
    });
    let card = Rect::new(8.0, 50.0, W as f32 - 16.0, 40.0);
    let mut mesh = MeshGradient::grid(
        card,
        3,
        2,
        vec![
            Rgba::new(0.9, 0.2, 0.3, 1.0),
            Rgba::new(0.95, 0.7, 0.2, 1.0),
            Rgba::new(0.2, 0.5, 0.9, 1.0),
            Rgba::new(0.3, 0.1, 0.6, 1.0),
            Rgba::new(0.1, 0.8, 0.6, 1.0),
            Rgba::new(0.9, 0.9, 0.95, 1.0),
        ],
    );
    let mut points: Vec<Point> = mesh.points.iter().copied().collect();
    points[1].x = 0.35;
    points[4].x = 0.7;
    mesh.points = points.into();
    vec![
        ramp,
        Primitive::Layer(LayerClip {
            clip: card,
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::ClipCorners(Corners::uniform(6.0)),
        Primitive::MeshGradient(mesh),
        Primitive::LayerEnd,
    ]
}

fn analytic() -> Vec<Primitive> {
    let line = |p0: Point, p1: Point, width: f32, color: Rgba, cap: LineCap| AnalyticLine {
        p0,
        p1,
        width,
        color,
        cap,
        join: LineJoin::Miter,
        miter_limit: 4.0,
        border: Border::NONE,
    };
    let ink = Rgba::new(0.9, 0.85, 0.3, 1.0);
    let mut out: Vec<Primitive> = [LineCap::Butt, LineCap::Square, LineCap::Round]
        .into_iter()
        .zip(0..)
        .map(|(cap, i)| {
            let y = 14.0 + 14.0 * i as f32;
            Primitive::AnalyticLine(line(
                Point::new(16.0, y),
                Point::new(56.0, y),
                8.0,
                ink,
                cap,
            ))
        })
        .collect();
    out.push(Primitive::AnalyticLine(AnalyticLine {
        border: Border {
            width: 2.0,
            color: Rgba::new(0.95, 0.95, 0.95, 1.0),
        },
        ..line(
            Point::new(72.0, 12.0),
            Point::new(116.0, 60.0),
            10.0,
            Rgba::new(0.3, 0.6, 0.95, 1.0),
            LineCap::Round,
        )
    }));
    out.push(Primitive::AnalyticLine(line(
        Point::new(70.0, 58.0),
        Point::new(118.0, 14.0),
        6.0,
        Rgba::new(0.95, 0.3, 0.35, 0.6),
        LineCap::Square,
    )));
    out.push(Primitive::AnalyticCapsule(AnalyticCapsule {
        rect: Rect {
            x: 14.0,
            y: 62.0,
            w: 100.0,
            h: 22.0,
        },
        color: Rgba::new(0.35, 0.8, 0.45, 1.0),
        border: Border {
            width: 1.5,
            color: Rgba::new(0.95, 0.95, 0.95, 1.0),
        },
    }));
    out
}

/// Straight packed lines, each a strip of two stations with a pixel of
/// fringe each side: butt dashes, round dashes over a translucent solid
/// line, a hairline, and a dashed mesh placed at half scale.
fn lines() -> Vec<Primitive> {
    struct Seg {
        a: [f32; 2],
        b: [f32; 2],
        half: f32,
        color: [f32; 4],
        dash: &'static [f32],
        round: bool,
    }
    let mesh = |segs: &[Seg]| {
        let frame = LineMesh::frame_over([0.0, 0.0], [2.0 * W as f32, 2.0 * H as f32]);
        let (mut vertices, mut indices) = (Vec::new(), Vec::new());
        for s in segs {
            let (dx, dy) = (s.b[0] - s.a[0], s.b[1] - s.a[1]);
            let len = dx.hypot(dy);
            let n = [-dy / len, dx / len];
            let outer = s.half.max(0.5) + 0.5;
            let width = 2.0 * s.half;
            let base = vertices.len() as u32;
            for (p, dist) in [(s.a, 0.0), (s.b, len / width)] {
                for side in [1.0, -1.0] {
                    vertices.push(LineVertex::new(
                        LineMesh::quantize(frame, p),
                        [n[0] * outer * side, n[1] * outer * side],
                        s.color,
                        dist,
                        s.half,
                        outer * side,
                        LineDash::new(s.dash),
                        s.round,
                    ));
                }
            }
            indices.extend([0, 1, 2, 1, 3, 2].map(|i| base + i));
        }
        LineMesh::new(vertices, indices, frame)
    };
    let main = mesh(&[
        Seg {
            a: [8.0, 14.0],
            b: [120.0, 14.0],
            half: 3.0,
            color: [0.95, 0.55, 0.1, 1.0],
            dash: &[2.0, 1.0],
            round: false,
        },
        Seg {
            a: [8.0, 30.0],
            b: [120.0, 62.0],
            half: 5.0,
            color: [0.2, 0.5, 0.95, 0.6],
            dash: &[],
            round: false,
        },
        Seg {
            a: [8.0, 62.0],
            b: [120.0, 30.0],
            half: 2.5,
            color: [0.95, 0.95, 0.95, 1.0],
            dash: &[1.5, 1.0, 0.5, 1.0],
            round: true,
        },
        Seg {
            a: [6.0, 90.0],
            b: [122.0, 78.0],
            half: 0.3,
            color: [0.9, 0.9, 0.3, 1.0],
            dash: &[],
            round: false,
        },
    ]);
    let placed = mesh(&[Seg {
        a: [8.0, 140.0],
        b: [240.0, 140.0],
        half: 1.5,
        color: [0.4, 0.95, 0.4, 1.0],
        dash: &[2.0, 2.0],
        round: true,
    }])
    .placed(MeshPlace {
        scale: [0.5, 0.5],
        offset: [0.0, 0.0],
    });
    vec![Primitive::Lines(main), Primitive::Lines(placed)]
}

/// Three keyframes of a card flipping: upright, turned about its upright,
/// and turned past a quarter about both axes to show its back; the last one
/// rounded by its layer's clip.
fn projected() -> Vec<Primitive> {
    use viso_math::{Homography, Vec2};
    use viso_render::{AnalyticRRect, Corners, LayerClip, Projection, Quad};
    let card = |x: f32, turn: (f32, f32), rounded: bool| {
        let rect = Rect::new(x, 20.0, 34.0, 56.0);
        let center = Vec2::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        let mut out = vec![Primitive::Layer(LayerClip {
            clip: rect,
            opacity: 0.9,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        })];
        out.push(Primitive::Project(Projection {
            homography: Homography::tilt(center, turn.0, turn.1, 120.0),
            hide_back: false,
        }));
        if rounded {
            out.push(Primitive::ClipCorners(Corners::uniform(8.0)));
        }
        out.push(Primitive::AnalyticRRect(AnalyticRRect {
            rect,
            color: Rgba::new(0.85, 0.55, 0.25, 1.0),
            radius: Corners::uniform(if rounded { 0.0 } else { 6.0 }),
            border: Border {
                width: 2.0,
                color: Rgba::new(0.95, 0.95, 0.95, 1.0),
            },
        }));
        out.push(Primitive::Quad(Quad {
            rect: Rect::new(x + 4.0, 38.0, 26.0, 8.0),
            color: Rgba::new(0.2, 0.5, 0.9, 1.0),
            radius: 0.0,
            border: Border::NONE,
        }));
        out.push(Primitive::LayerEnd);
        out
    };
    let mut out = card(6.0, (0.0, 0.0), false);
    out.extend(card(47.0, (0.0, 0.8), false));
    out.extend(card(88.0, (0.5, 2.4), true));
    out
}
