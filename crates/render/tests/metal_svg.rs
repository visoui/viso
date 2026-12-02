//! SVG paints and the filters the layers draw, rendered on the Metal device
//! (macOS, or the iOS simulator) and compared with the headless reference.
//! The shapes have no antialiased edge, so what differs is the paint's or
//! the filter's.

#![cfg(target_vendor = "apple")]

use viso_gpu::{CpuRaster, GpuBackend, MetalBackend, TextureDesc, TextureFormat, TextureId};
use viso_render::svg::parse_svg;
use viso_render::{Rect, Renderer};

const W: u32 = 100;
const H: u32 = 100;

/// `svg` drawn into a new target on `gpu`, the target returned.
fn draw<B: GpuBackend>(gpu: &mut B, svg: &[u8]) -> TextureId {
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let scene = parse_svg(svg).expect("valid svg").into_vector();
    let textures: Vec<TextureId> = scene
        .rasters
        .iter()
        .map(|image| {
            let t = gpu.create_texture(&TextureDesc {
                width: image.width,
                height: image.height,
                format: image.format.srgb().unwrap_or(image.format),
                render_target: false,
                label: "svg image",
            });
            gpu.write_texture(t, 0, 0, image.width, image.height, &image.texels);
            t
        })
        .collect();
    let mut prims = Vec::new();
    scene.place_with(
        Rect::new(0.0, 0.0, 100.0, 100.0),
        None,
        &textures,
        &mut prims,
    );
    r.upload(gpu, &prims);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "filter-target",
    });
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    target
}

fn doc(cif: &str, filter: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">\
         <filter id=\"f\" filterUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"100\" height=\"100\" \
         color-interpolation-filters=\"{cif}\">{filter}</filter>\
         <g filter=\"url(#f)\">\
         <rect x=\"10\" y=\"10\" width=\"50\" height=\"40\" fill=\"#e33\"/>\
         <rect x=\"40\" y=\"35\" width=\"45\" height=\"45\" fill=\"#3a6\" fill-opacity=\"0.7\"/>\
         <rect x=\"30\" y=\"55\" width=\"20\" height=\"30\" fill=\"#36d\"/></g></svg>"
    )
    .into_bytes()
}

/// The mean channel difference, and the share of pixels whose largest
/// channel difference passes `loose`.
fn apart(a: &[u8], b: &[u8], loose: u8) -> (f32, f32) {
    let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
    let mut sum = 0u64;
    let mut off = 0usize;
    for (p, q) in a.iter().zip(b) {
        let d = (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap();
        sum += (0..3).map(|c| u64::from(p[c].abs_diff(q[c]))).sum::<u64>();
        if d > loose {
            off += 1;
        }
    }
    (
        sum as f32 / (a.len() * 3) as f32,
        off as f32 / a.len() as f32,
    )
}

#[test]
fn the_layer_filters_match_on_metal() {
    let cases = [
        (
            "dilate",
            "linearRGB",
            "<feMorphology operator=\"dilate\" radius=\"3 1.5\"/>",
        ),
        (
            "erode",
            "linearRGB",
            "<feMorphology operator=\"erode\" radius=\"2\"/>",
        ),
        (
            "fractal",
            "linearRGB",
            "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0.04 0.07\" numOctaves=\"3\" seed=\"7\"/>",
        ),
        (
            "stitched",
            "sRGB",
            "<feTurbulence type=\"turbulence\" baseFrequency=\"0.037\" numOctaves=\"2\" stitchTiles=\"stitch\"/>",
        ),
        (
            "displaced",
            "linearRGB",
            "<feTurbulence type=\"turbulence\" baseFrequency=\"0.05\" numOctaves=\"2\" result=\"n\"/>\
             <feDisplacementMap in=\"SourceGraphic\" in2=\"n\" scale=\"12\" xChannelSelector=\"R\" yChannelSelector=\"G\"/>",
        ),
        (
            "tables",
            "sRGB",
            "<feComponentTransfer><feFuncR type=\"discrete\" tableValues=\"0 0.4 1\"/>\
             <feFuncG type=\"gamma\" amplitude=\"1.2\" exponent=\"0.6\" offset=\"0.05\"/>\
             <feFuncA type=\"table\" tableValues=\"0 0.5 1\"/></feComponentTransfer>",
        ),
    ];
    let mut metal = MetalBackend::new();
    for (name, cif, filter) in cases {
        let svg = doc(cif, filter);
        let target = draw(&mut metal, &svg);
        let on_metal = metal.read_texture(target);
        let mut cpu = CpuRaster::new();
        let target = draw(&mut cpu, &svg);
        let on_cpu = cpu.read_texture(target);
        let (mean, off) = apart(&on_metal, &on_cpu, 8);
        // A map one step apart moves a pixel across an edge now and then.
        let most = if name == "displaced" { 0.02 } else { 0.002 };
        assert!(mean < 0.3 && off < most, "{name}: mean {mean}, {off} off");
    }
}

#[test]
fn the_radial_gradients_match_on_metal() {
    let cases = [
        (
            "focused",
            "cx=\"50\" cy=\"50\" r=\"40\" fx=\"70\" fy=\"40\"",
        ),
        (
            "start circle",
            "cx=\"50\" cy=\"50\" r=\"40\" fx=\"45\" fy=\"55\" fr=\"15\"",
        ),
        ("wider start", "cx=\"50\" cy=\"50\" r=\"20\" fr=\"45\""),
        ("cone", "cx=\"30\" cy=\"30\" r=\"20\" fx=\"80\" fy=\"70\""),
        (
            "skewed ellipse",
            "cx=\"50\" cy=\"50\" r=\"30\" fx=\"60\" gradientTransform=\"translate(50 50) skewX(25) scale(1.4 0.6) translate(-50 -50)\"",
        ),
        (
            "repeated",
            "cx=\"50\" cy=\"50\" r=\"15\" fx=\"55\" fy=\"45\" fr=\"4\" spreadMethod=\"reflect\"",
        ),
    ];
    let mut metal = MetalBackend::new();
    for (name, attrs) in cases {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">\
             <radialGradient id=\"g\" gradientUnits=\"userSpaceOnUse\" {attrs}>\
             <stop offset=\"0\" stop-color=\"#fe4\"/><stop offset=\"0.5\" stop-color=\"#d24\"/>\
             <stop offset=\"1\" stop-color=\"#26c\"/></radialGradient>\
             <rect x=\"0\" y=\"0\" width=\"100\" height=\"100\" fill=\"url(#g)\"/></svg>"
        )
        .into_bytes();
        let target = draw(&mut metal, &svg);
        let on_metal = metal.read_texture(target);
        let mut cpu = CpuRaster::new();
        let target = draw(&mut cpu, &svg);
        let on_cpu = cpu.read_texture(target);
        let (mean, off) = apart(&on_metal, &on_cpu, 8);
        // A cone's edge is hard: a sample on it may fall either way.
        let most = if name == "cone" { 0.01 } else { 0.002 };
        assert!(mean < 0.3 && off < most, "{name}: mean {mean}, {off} off");
    }
}
