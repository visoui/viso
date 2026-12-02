//! SVG compositing drawn through the renderer's layers: a translucent
//! group's overlaps drawn once, a soft mask by luminance, and filter graphs
//! (drop shadows, floods composited in a shape, color matrices) as the
//! copies of their source they draw, any other graph as an image; a vector
//! asset keeps its layers when it is placed.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_render::asset::VectorScene;
use viso_render::svg::parse_svg;
use viso_render::{Primitive, Rect, Renderer};

const W: u32 = 100;
const H: u32 = 100;

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
}

impl Kit {
    fn new() -> Kit {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kit { gpu, surface, r }
    }

    /// The document's pixels as `[r, g, b]`, over black.
    fn draw(&mut self, svg: &[u8]) -> Vec<[u8; 3]> {
        let scene = parse_svg(svg).expect("valid svg");
        self.draw_prims(&scene.prims)
    }

    fn draw_prims(&mut self, prims: &[Primitive]) -> Vec<[u8; 3]> {
        self.r.upload(&mut self.gpu, prims);
        self.r.submit(
            &mut self.gpu,
            self.surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        self.gpu
            .read_pixels_bgra8(self.surface)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| [p[2], p[1], p[0]])
            .collect()
    }
}

fn at(pixels: &[[u8; 3]], x: u32, y: u32) -> [u8; 3] {
    pixels[(y * W + x) as usize]
}

fn layers(prims: &[Primitive]) -> usize {
    prims
        .iter()
        .filter(|p| matches!(p, Primitive::Layer(_)))
        .count()
}

#[test]
fn a_translucent_groups_overlap_draws_once() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <g opacity="0.5">
            <rect x="10" y="10" width="50" height="50" fill="red"/>
            <rect x="40" y="40" width="50" height="50" fill="red"/>
        </g>
    </svg>"#;
    assert_eq!(layers(&parse_svg(svg).unwrap().prims), 1);
    let px = Kit::new().draw(svg);
    let (alone, both) = (at(&px, 20, 20), at(&px, 50, 50));
    assert!(alone[0] > 60 && alone[0] < 230, "{alone:?}");
    assert!(
        alone[0].abs_diff(both[0]) <= 2,
        "the overlap is no redder: {alone:?} {both:?}"
    );
    // Parts apart take the opacity into their paints: no layer.
    let apart = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <g opacity="0.5">
            <rect x="0" y="0" width="20" height="20" fill="red"/>
            <rect x="50" y="50" width="20" height="20" fill="red"/>
        </g>
    </svg>"#;
    let prims = parse_svg(apart).unwrap().prims;
    assert_eq!(layers(&prims), 0);
    let folded = Kit::new().draw(apart);
    assert!(at(&folded, 10, 10)[0].abs_diff(alone[0]) <= 2);
}

#[test]
fn a_luminance_mask_lets_through_by_its_brightness() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">
            <rect x="0" y="0" width="50" height="100" fill="white"/>
            <rect x="50" y="0" width="50" height="100" fill="#808080"/>
        </mask>
        <rect x="0" y="0" width="100" height="80" fill="red" mask="url(#m)"/>
    </svg>"##;
    let px = Kit::new().draw(svg);
    let (white, grey, none) = (at(&px, 25, 40), at(&px, 75, 40), at(&px, 25, 90));
    assert!(white[0] > 250, "{white:?}");
    assert!(grey[0] > 40 && grey[0] < 200, "{grey:?}");
    assert_eq!(none, [0, 0, 0], "below the shape");
}

#[test]
fn a_drop_shadow_draws_its_blurred_offset_copy_beneath() {
    for filter in [
        r#"<filter id="f" x="-50%" y="-50%" width="200%" height="200%">
            <feDropShadow dx="12" dy="12" stdDeviation="2" flood-color="black"/>
        </filter>"#,
        r#"<filter id="f" x="-50%" y="-50%" width="200%" height="200%">
            <feGaussianBlur in="SourceAlpha" stdDeviation="2"/>
            <feOffset dx="12" dy="12" result="shadow"/>
            <feMerge><feMergeNode in="shadow"/><feMergeNode in="SourceGraphic"/></feMerge>
        </filter>"#,
    ] {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
                <defs>{filter}</defs>
                <rect width="100" height="100" fill="white"/>
                <rect x="20" y="20" width="40" height="40" fill="red" filter="url(#f)"/>
            </svg>"#
        );
        let px = Kit::new().draw(svg.as_bytes());
        let shape = at(&px, 30, 30);
        assert!(shape[0] > 250 && shape[1] < 10, "the shape: {shape:?}");
        let shadow = at(&px, 66, 66);
        assert!(shadow[0] < 60 && shadow[1] < 60, "the shadow: {shadow:?}");
        assert_eq!(at(&px, 90, 10), [255, 255, 255], "far off");
    }
}

#[test]
fn a_flood_in_the_source_alpha_colors_its_shape() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <defs><filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">
            <feFlood flood-color="lime"/>
            <feComposite in2="SourceAlpha" operator="in"/>
            <feOffset dx="30" dy="0" result="glow"/>
            <feMerge><feMergeNode in="glow"/><feMergeNode in="SourceGraphic"/></feMerge>
        </filter></defs>
        <rect x="10" y="10" width="20" height="20" fill="red" filter="url(#f)"/>
    </svg>"#;
    let px = Kit::new().draw(svg);
    assert!(at(&px, 20, 20)[0] > 250, "the shape");
    let glow = at(&px, 50, 20);
    assert!(glow[1] > 250 && glow[0] < 10, "the flooded copy: {glow:?}");
    assert_eq!(at(&px, 50, 50), [0, 0, 0]);
}

#[test]
fn a_color_matrix_recolors_and_a_graph_beyond_the_layers_draws_as_an_image() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <defs><filter id="f">
            <feColorMatrix type="matrix" values="0 0 0 0 0  0 0 0 0 0  1 0 0 0 0  0 0 0 1 0"/>
        </filter></defs>
        <rect x="10" y="10" width="40" height="40" fill="red" filter="url(#f)"/>
    </svg>"#;
    let px = Kit::new().draw(svg);
    let c = at(&px, 30, 30);
    assert!(
        c[2] > 250 && c[0] < 10,
        "red's channel moved to blue: {c:?}"
    );
    // A convolution is evaluated on the CPU: one image in place of the rect.
    let noise = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <defs><filter id="f"><feConvolveMatrix order="3" kernelMatrix="1 1 1 1 1 1 1 1 1"/></filter></defs>
        <rect x="10" y="10" width="40" height="40" fill="red" filter="url(#f)"/>
    </svg>"#;
    let scene = parse_svg(noise).unwrap();
    assert_eq!(scene.images.len(), 1);
    assert!(matches!(scene.prims.as_slice(), [Primitive::Image(_)]));
}

#[test]
fn a_vector_asset_places_its_layers_with_its_paths() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <g opacity="0.5">
            <rect x="10" y="10" width="50" height="50" fill="red"/>
            <rect x="40" y="40" width="50" height="50" fill="red"/>
        </g>
        <rect x="0" y="90" width="10" height="10" fill="blue"/>
    </svg>"#;
    let scene: VectorScene = parse_svg(svg).unwrap().into_vector();
    assert_eq!(scene.paths.len(), 3);
    assert_eq!(scene.layers.len(), 1);
    let l = scene.layers[0];
    assert_eq!((l.first, l.end, l.opacity), (0, 2, 0.5));
    let mut out = Vec::new();
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 50.0,
        h: 50.0,
    };
    scene.place_into(rect, None, &mut out);
    assert!(matches!(out[0], Primitive::Layer(_)));
    assert!(matches!(out[3], Primitive::LayerEnd));
    assert!(matches!(out[4], Primitive::Path(_)));
    let Primitive::Layer(placed) = &out[0] else {
        unreachable!()
    };
    assert!((placed.clip.w - l.clip.w * 0.5).abs() < 1e-4);
    // Drawn at half size it matches the document drawn half size.
    let px = Kit::new().draw_prims(&out);
    let (alone, both) = (at(&px, 10, 10), at(&px, 25, 25));
    assert!(
        alone[0] > 60 && alone[0].abs_diff(both[0]) <= 2,
        "{alone:?} {both:?}"
    );
}
/// A layer composited `DstIn` keeps only what its content covers, nested in
/// another or not, its color chain applied first.
#[test]
fn a_destination_in_layer_keeps_what_it_covers_at_any_depth() {
    use viso_render::{Blend, ColorEffect, ColorMatrix, LayerClip, Path, PathCmd, Point, Rgba};
    let half = |x: f32, c: Rgba| {
        Primitive::Path(Box::new(Path {
            cmds: vec![
                PathCmd::MoveTo(Point::new(x, 0.0)),
                PathCmd::LineTo(Point::new(x + 50.0, 0.0)),
                PathCmd::LineTo(Point::new(x + 50.0, 100.0)),
                PathCmd::LineTo(Point::new(x, 100.0)),
                PathCmd::Close,
            ],
            fill: Some(c),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        }))
    };
    let layer = || {
        Primitive::Layer(LayerClip {
            clip: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        })
    };
    let red = Rgba::new(1.0, 0.0, 0.0, 1.0);
    let alpha_of_luminance = ColorMatrix {
        rows: [
            [0.0; 5],
            [0.0; 5],
            [0.0; 5],
            [0.2125, 0.7154, 0.0721, 0.0, 0.0],
        ],
    };
    for (matrix, nested) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut prims = Vec::new();
        if nested {
            prims.extend([layer(), Primitive::Isolate]);
        }
        prims.extend([
            half(0.0, red),
            half(50.0, red),
            layer(),
            Primitive::Blend(Blend::DstIn),
        ]);
        let keep = if matrix {
            prims.push(Primitive::ColorEffect(Box::new(ColorEffect::ColorMatrix(
                alpha_of_luminance,
            ))));
            // Black over all of it, white over the left: kept by luminance.
            prims.push(half(0.0, Rgba::new(0.0, 0.0, 0.0, 1.0)));
            prims.push(half(50.0, Rgba::new(0.0, 0.0, 0.0, 1.0)));
            Rgba::new(1.0, 1.0, 1.0, 1.0)
        } else {
            red
        };
        prims.extend([half(0.0, keep), Primitive::LayerEnd]);
        if nested {
            prims.push(Primitive::LayerEnd);
        }
        let px = Kit::new().draw_prims(&prims);
        let case = format!("matrix {matrix}, nested {nested}");
        assert_eq!(at(&px, 25, 40), [255, 0, 0], "{case}: kept");
        if matrix {
            assert_eq!(at(&px, 75, 40), [0, 0, 0], "{case}: let go");
        }
    }
}
