//! SVG filter graphs: those the renderer's layers draw (morphology,
//! turbulence, displacement by it, transfer tables), and those evaluated on
//! the CPU over a raster of their content and drawn as one image. Each
//! primitive's pixels against the values the Filter Effects formulas give,
//! the color space they are computed in, subregions, chaining, and the scale
//! the CPU canvas is drawn at.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureDesc, TextureId};
use viso_render::svg::{FILTER_MAX_PIXELS, FILTER_SCALE, parse_svg};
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

    /// The document drawn as a vector asset over the surface, its rasters
    /// uploaded: its pixels as `[r, g, b]`, over black.
    fn draw(&mut self, svg: &[u8]) -> Vec<[u8; 3]> {
        let scene = parse_svg(svg).expect("valid svg").into_vector();
        let textures: Vec<TextureId> = scene
            .rasters
            .iter()
            .map(|image| {
                let t = self.gpu.create_texture(&TextureDesc {
                    width: image.width,
                    height: image.height,
                    format: image.format.srgb().unwrap_or(image.format),
                    render_target: false,
                    label: "svg image",
                });
                self.gpu
                    .write_texture(t, 0, 0, image.width, image.height, &image.texels);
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
        self.r.upload(&mut self.gpu, &prims);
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

/// A 100×100 document with a filter `f` over its whole box, applied to
/// `target` (an element with `filter="url(#f)"`), beside `defs`.
fn doc(cif: &str, filter: &str, target: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"100\" height=\"100\">\
         <filter id=\"f\" filterUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"100\" height=\"100\" color-interpolation-filters=\"{cif}\">{filter}</filter>\
         {target}</svg>"
    )
    .into_bytes()
}

/// A rect over the whole document, filtered.
const WHOLE: &str = "<rect width=\"100\" height=\"100\" fill=\"#fff\" filter=\"url(#f)\"/>";

/// The red rect `20..80`, filtered.
const RED: &str =
    "<rect x=\"20\" y=\"20\" width=\"60\" height=\"60\" fill=\"#f00\" filter=\"url(#f)\"/>";

fn at(pixels: &[[u8; 3]], x: u32, y: u32) -> [u8; 3] {
    pixels[(y * W + x) as usize]
}

#[track_caller]
fn near(got: [u8; 3], want: [u8; 3], tolerance: u8) {
    assert!(
        got.iter()
            .zip(want)
            .all(|(g, w)| g.abs_diff(w) <= tolerance),
        "{got:?} is not {want:?}"
    );
}

fn decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A straight sRGB color at `alpha`, as it shows over black.
fn over_black(c: f32, alpha: f32) -> u8 {
    byte(encode(decode(c) * alpha))
}

fn images(svg: &[u8]) -> usize {
    parse_svg(svg)
        .unwrap()
        .prims
        .iter()
        .filter(|p| matches!(p, Primitive::Image(_)))
        .count()
}

#[test]
fn a_dilation_grows_the_shape_and_an_erosion_shrinks_it() {
    let svg = doc(
        "sRGB",
        "<feMorphology operator=\"dilate\" radius=\"5\"/>",
        RED,
    );
    assert_eq!(images(&svg), 0, "drawn by the layers");
    let px = Kit::new().draw(&svg);
    near(at(&px, 16, 50), [255, 0, 0], 2);
    near(at(&px, 83, 83), [255, 0, 0], 2);
    near(at(&px, 13, 50), [0, 0, 0], 2);
    near(at(&px, 86, 50), [0, 0, 0], 2);

    let svg = doc(
        "sRGB",
        "<feMorphology operator=\"erode\" radius=\"5\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 23, 50), [0, 0, 0], 2);
    near(at(&px, 26, 50), [255, 0, 0], 2);
    near(at(&px, 50, 50), [255, 0, 0], 2);
    near(at(&px, 76, 76), [0, 0, 0], 2);
}

#[test]
fn a_zero_radius_morphology_passes_its_input_through() {
    let svg = doc(
        "sRGB",
        "<feMorphology operator=\"erode\" radius=\"0\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 21, 50), [255, 0, 0], 2);
    near(at(&px, 18, 50), [0, 0, 0], 2);
}

/// The Filter Effects reference turbulence, for one channel at one point,
/// indexed as the reference indexes.
#[allow(clippy::needless_range_loop)]
mod reference {
    const BSIZE: usize = 0x100;
    const BM: i64 = 0xff;
    const PERLIN_N: i64 = 0x1000;

    pub struct Noise {
        lattice: [usize; BSIZE + BSIZE + 2],
        gradient: [[[f64; 2]; BSIZE + BSIZE + 2]; 4],
    }

    fn random(seed: i64) -> i64 {
        let r = 16807 * (seed % 127_773) - 2836 * (seed / 127_773);
        if r <= 0 { r + 2_147_483_647 } else { r }
    }

    impl Noise {
        pub fn new(seed: i64) -> Box<Noise> {
            let mut seed = seed;
            if seed <= 0 {
                seed = -(seed % (2_147_483_647 - 1)) + 1;
            }
            let mut n = Box::new(Noise {
                lattice: [0; BSIZE + BSIZE + 2],
                gradient: [[[0.0; 2]; BSIZE + BSIZE + 2]; 4],
            });
            let mut i = 0;
            for k in 0..4 {
                i = 0;
                while i < BSIZE {
                    n.lattice[i] = i;
                    for j in 0..2 {
                        seed = random(seed);
                        n.gradient[k][i][j] =
                            ((seed % (BSIZE as i64 * 2)) - BSIZE as i64) as f64 / BSIZE as f64;
                    }
                    let [a, b] = n.gradient[k][i];
                    let s = (a * a + b * b).sqrt();
                    n.gradient[k][i] = [a / s, b / s];
                    i += 1;
                }
            }
            loop {
                i -= 1;
                if i == 0 {
                    break;
                }
                let k = n.lattice[i];
                seed = random(seed);
                let j = (seed % BSIZE as i64) as usize;
                n.lattice[i] = n.lattice[j];
                n.lattice[j] = k;
            }
            for i in 0..BSIZE + 2 {
                n.lattice[BSIZE + i] = n.lattice[i];
                for k in 0..4 {
                    n.gradient[k][BSIZE + i] = n.gradient[k][i];
                }
            }
            n
        }

        fn noise2(&self, channel: usize, vec: [f64; 2]) -> f64 {
            let t = vec[0] + PERLIN_N as f64;
            let bx0 = ((t as i64) & BM) as usize;
            let bx1 = (bx0 + 1) & BM as usize;
            let rx0 = t - (t as i64) as f64;
            let rx1 = rx0 - 1.0;
            let t = vec[1] + PERLIN_N as f64;
            let by0 = ((t as i64) & BM) as usize;
            let by1 = (by0 + 1) & BM as usize;
            let ry0 = t - (t as i64) as f64;
            let ry1 = ry0 - 1.0;
            let i = self.lattice[bx0];
            let j = self.lattice[bx1];
            let b00 = self.lattice[i + by0];
            let b10 = self.lattice[j + by0];
            let b01 = self.lattice[i + by1];
            let b11 = self.lattice[j + by1];
            let s_curve = |t: f64| t * t * (3.0 - 2.0 * t);
            let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
            let (sx, sy) = (s_curve(rx0), s_curve(ry0));
            let g = &self.gradient[channel];
            let u = rx0 * g[b00][0] + ry0 * g[b00][1];
            let v = rx1 * g[b10][0] + ry0 * g[b10][1];
            let a = lerp(sx, u, v);
            let u = rx0 * g[b01][0] + ry1 * g[b01][1];
            let v = rx1 * g[b11][0] + ry1 * g[b11][1];
            let b = lerp(sx, u, v);
            lerp(sy, a, b)
        }

        /// Fractal noise, unstitched, as the channel's value in `[0, 1]`.
        pub fn fractal(&self, channel: usize, point: [f64; 2], freq: f64, octaves: u32) -> f64 {
            let mut vec = [point[0] * freq, point[1] * freq];
            let (mut sum, mut ratio) = (0.0, 1.0);
            for _ in 0..octaves {
                sum += self.noise2(channel, vec) / ratio;
                vec = [vec[0] * 2.0, vec[1] * 2.0];
                ratio *= 2.0;
            }
            ((sum + 1.0) / 2.0).clamp(0.0, 1.0)
        }
    }
}

#[test]
fn fractal_noise_follows_the_reference_turbulence() {
    let svg = doc(
        "sRGB",
        "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0.03\" numOctaves=\"2\" seed=\"7\"/>",
        WHOLE,
    );
    let px = Kit::new().draw(&svg);
    let noise = reference::Noise::new(7);
    for (x, y) in [(10, 10), (37, 61), (80, 25), (55, 90)] {
        // The four canvas pixels the document pixel covers, composited over
        // black in linear light.
        let mut want = [0.0f32; 3];
        for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
            let p = [x as f64 + ox, y as f64 + oy];
            let a = noise.fractal(3, p, 0.03, 2) as f32;
            for (c, w) in want.iter_mut().enumerate() {
                let v = noise.fractal(c, p, 0.03, 2) as f32;
                *w += decode(v) * a / 4.0;
            }
        }
        let want = want.map(|v| byte(encode(v)));
        near(at(&px, x, y), want, 3);
    }
}

#[test]
fn turbulence_at_zero_frequency_is_flat() {
    // Every lattice point's noise is zero: fractal noise is a half, the
    // turbulence nothing.
    let svg = doc(
        "linearRGB",
        "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0\"/>",
        WHOLE,
    );
    let px = Kit::new().draw(&svg);
    // A half in linear light at half alpha.
    let v = byte(encode(0.5 * 0.5));
    near(at(&px, 50, 50), [v, v, v], 2);
    let svg = doc("linearRGB", "<feTurbulence baseFrequency=\"0\"/>", WHOLE);
    assert_eq!(images(&svg), 0, "a transparent result draws nothing");
}

#[test]
fn a_distant_light_lights_a_flat_surface_by_its_elevation() {
    let light = "<feDiffuseLighting in=\"SourceAlpha\" surfaceScale=\"5\" diffuseConstant=\"1\" lighting-color=\"#fff\">\
                 <feDistantLight azimuth=\"45\" elevation=\"30\"/></feDiffuseLighting>";
    // N·L = sin 30° = ½, in sRGB.
    let px = Kit::new().draw(&doc("sRGB", light, WHOLE));
    near(at(&px, 50, 50), [128, 128, 128], 2);
    // In linear light: ½ encoded.
    let px = Kit::new().draw(&doc("linearRGB", light, WHOLE));
    let v = byte(encode(0.5));
    near(at(&px, 50, 50), [v, v, v], 2);
}

#[test]
fn a_point_light_falls_off_with_its_angle() {
    let svg = doc(
        "sRGB",
        "<feDiffuseLighting in=\"SourceAlpha\" surfaceScale=\"1\" lighting-color=\"#fff\">\
         <fePointLight x=\"50\" y=\"50\" z=\"20\"/></feDiffuseLighting>",
        WHOLE,
    );
    let px = Kit::new().draw(&svg);
    // The surface stands one unit up; N·L = (z − 1) / |L|.
    for (x, y) in [(50, 50), (69, 50), (50, 80), (10, 10)] {
        let (dx, dy) = (x as f32 + 0.5 - 50.0, y as f32 + 0.5 - 50.0);
        let v = 19.0 / (dx * dx + dy * dy + 19.0 * 19.0).sqrt();
        near(at(&px, x, y), [byte(v); 3], 3);
    }
}

#[test]
fn a_spot_light_lights_only_within_its_cone() {
    let svg = doc(
        "sRGB",
        "<feDiffuseLighting in=\"SourceAlpha\" surfaceScale=\"1\" lighting-color=\"#fff\">\
         <feSpotLight x=\"50\" y=\"50\" z=\"50\" pointsAtX=\"50\" pointsAtY=\"50\" pointsAtZ=\"0\" specularExponent=\"2\" limitingConeAngle=\"20\"/>\
         </feDiffuseLighting>",
        WHOLE,
    );
    let px = Kit::new().draw(&svg);
    // Within the cone: N·L times (−L·S)^2, both the cosine off the axis.
    let (dx, dy) = (55.5f32 - 50.0, 50.5f32 - 50.0);
    let cos = 49.0 / (dx * dx + dy * dy + 49.0 * 49.0).sqrt();
    near(at(&px, 55, 50), [byte(cos * cos * cos); 3], 3);
    near(at(&px, 50, 50), [255, 255, 255], 2);
    // 40 units off is 39° off the axis: dark.
    near(at(&px, 90, 50), [0, 0, 0], 2);
}

#[test]
fn a_specular_light_head_on_takes_its_constant_as_alpha() {
    let svg = doc(
        "sRGB",
        "<feSpecularLighting in=\"SourceAlpha\" specularConstant=\"0.5\" specularExponent=\"1\" lighting-color=\"#fff\">\
         <feDistantLight azimuth=\"0\" elevation=\"90\"/></feSpecularLighting>",
        WHOLE,
    );
    let px = Kit::new().draw(&svg);
    // N·H = 1: half white at half alpha, premultiplied, so white at half.
    let v = over_black(1.0, 0.5);
    near(at(&px, 50, 50), [v, v, v], 2);
}

#[test]
fn a_convolution_shifts_by_its_kernel_and_adds_its_bias() {
    // One weight at the last cell reads the pixel up and to the left.
    let svg = doc(
        "sRGB",
        "<feConvolveMatrix order=\"3\" kernelMatrix=\"0 0 0 0 0 0 0 0 1\" edgeMode=\"none\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 20, 50), [0, 0, 0], 2);
    near(at(&px, 21, 50), [255, 0, 0], 2);
    near(at(&px, 80, 80), [255, 0, 0], 2);
    near(at(&px, 81, 50), [0, 0, 0], 2);

    // The identity kernel with a bias of ½: alpha 1 + ½ clamps to 1, the
    // color gains ½ × alpha; outside, alpha ½ with color ¼.
    let svg = doc(
        "sRGB",
        "<feConvolveMatrix order=\"3\" kernelMatrix=\"0 0 0 0 1 0 0 0 0\" bias=\"0.5\" edgeMode=\"none\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 50, 50), [255, 128, 128], 2);
    let v = over_black(0.5, 0.5);
    near(at(&px, 5, 5), [v, v, v], 2);
}

#[test]
fn a_convolution_with_preserved_alpha_divides_its_color() {
    // Box-averaging three columns of half red with an even-mean divisor.
    let svg = doc(
        "sRGB",
        "<feConvolveMatrix order=\"3 1\" kernelMatrix=\"1 1 1\" divisor=\"6\" preserveAlpha=\"true\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    // Straight red ÷ 2 at full alpha.
    near(at(&px, 50, 50), [128, 0, 0], 2);
}

#[test]
fn a_displacement_map_moves_by_its_channels() {
    // Red at 1 moves every pixel to read ten units right: the shape shifts
    // ten left. Alpha ½ (128/255) moves it a hair down.
    let svg = doc(
        "sRGB",
        "<feFlood flood-color=\"#f00\" flood-opacity=\"0.5\" result=\"map\"/>\
         <feDisplacementMap in=\"SourceGraphic\" in2=\"map\" scale=\"20\" xChannelSelector=\"R\" yChannelSelector=\"A\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 12, 50), [255, 0, 0], 2);
    near(at(&px, 8, 50), [0, 0, 0], 2);
    near(at(&px, 68, 50), [255, 0, 0], 2);
    near(at(&px, 72, 50), [0, 0, 0], 2);
}

#[test]
fn a_tile_repeats_its_inputs_subregion() {
    let svg = doc(
        "sRGB",
        "<feFlood flood-color=\"#f00\" x=\"0\" y=\"0\" width=\"20\" height=\"20\" result=\"bg\"/>\
         <feFlood flood-color=\"#00f\" x=\"0\" y=\"0\" width=\"10\" height=\"10\" result=\"q\"/>\
         <feComposite in=\"q\" in2=\"bg\" operator=\"over\" x=\"0\" y=\"0\" width=\"20\" height=\"20\" result=\"t\"/>\
         <feTile in=\"t\"/>",
        WHOLE,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 45, 45), [0, 0, 255], 2);
    near(at(&px, 55, 45), [255, 0, 0], 2);
    near(at(&px, 45, 55), [255, 0, 0], 2);
    near(at(&px, 85, 65), [0, 0, 255], 2);
    near(at(&px, 95, 95), [255, 0, 0], 2);
}

#[test]
fn an_image_primitive_draws_the_element_it_names() {
    let svg = doc(
        "sRGB",
        "<feImage href=\"#g\"/>",
        "<defs><rect id=\"g\" x=\"10\" y=\"10\" width=\"30\" height=\"30\" fill=\"#0f0\"/></defs>\
         <rect x=\"60\" y=\"60\" width=\"30\" height=\"30\" fill=\"#f00\" filter=\"url(#f)\"/>",
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 25, 25), [0, 255, 0], 2);
    near(at(&px, 75, 75), [0, 0, 0], 2);
}

#[test]
fn table_discrete_and_gamma_transfers_follow_their_formulas() {
    // A table inverts: red becomes cyan.
    let svg = doc(
        "sRGB",
        "<feComponentTransfer><feFuncR type=\"table\" tableValues=\"1 0\"/>\
         <feFuncG type=\"table\" tableValues=\"1 0\"/><feFuncB type=\"table\" tableValues=\"1 0\"/></feComponentTransfer>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 50, 50), [0, 255, 255], 2);
    near(at(&px, 10, 10), [0, 0, 0], 2);

    // Gray 0.4: discrete over three steps picks the middle one, a gamma of
    // 2 squares it, a three-step table interpolates its first segment.
    let gray = "<rect width=\"100\" height=\"100\" fill=\"#666\" filter=\"url(#f)\"/>";
    let svg = doc(
        "sRGB",
        "<feComponentTransfer><feFuncR type=\"discrete\" tableValues=\"0 0.5 1\"/>\
         <feFuncG type=\"gamma\" amplitude=\"1\" exponent=\"2\" offset=\"0\"/>\
         <feFuncB type=\"table\" tableValues=\"0.1 0.2 1\"/></feComponentTransfer>",
        gray,
    );
    let px = Kit::new().draw(&svg);
    let c = 0x66 as f32 / 255.0;
    // The first segment, 0.1..0.2 over 0..½.
    let table = 0.1 + c * 2.0 * 0.1;
    near(at(&px, 50, 50), [128, byte(c * c), byte(table)], 2);
}

#[test]
fn the_color_space_a_transfer_runs_in_changes_its_result() {
    // A table halving the channel: in sRGB the encoded value halves, in
    // linear light the light does.
    let filter = "<feComponentTransfer><feFuncR type=\"table\" tableValues=\"0 0.5\"/>\
                  <feFuncG type=\"table\" tableValues=\"0 0.5\"/><feFuncB type=\"table\" tableValues=\"0 0.5\"/></feComponentTransfer>";
    let target = "<rect width=\"100\" height=\"100\" fill=\"#808080\" filter=\"url(#f)\"/>";
    let c = 128.0 / 255.0;
    let px = Kit::new().draw(&doc("sRGB", filter, target));
    near(at(&px, 50, 50), [byte(c * 0.5); 3], 2);
    let px = Kit::new().draw(&doc("linearRGB", filter, target));
    near(at(&px, 50, 50), [byte(encode(decode(c) * 0.5)); 3], 2);
}

/// Red `20..60` composited by `op` with blue `40..80`, both floods.
fn composited(op: &str) -> Vec<[u8; 3]> {
    let svg = doc(
        "linearRGB",
        &format!(
            "<feFlood flood-color=\"#f00\" x=\"20\" y=\"20\" width=\"40\" height=\"40\" result=\"a\"/>\
             <feFlood flood-color=\"#00f\" x=\"40\" y=\"40\" width=\"40\" height=\"40\" result=\"b\"/>\
             <feComposite in=\"a\" in2=\"b\" {op}/>"
        ),
        WHOLE,
    );
    Kit::new().draw(&svg)
}

#[test]
fn out_atop_and_xor_composite_by_coverage() {
    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const BLACK: [u8; 3] = [0, 0, 0];
    // Red only, the overlap, blue only.
    let probe = |px: &[[u8; 3]]| [at(px, 30, 30), at(px, 50, 50), at(px, 70, 70)];
    let check = |got: [[u8; 3]; 3], want: [[u8; 3]; 3]| {
        for (g, w) in got.into_iter().zip(want) {
            near(g, w, 2);
        }
    };
    check(probe(&composited("operator=\"out\"")), [RED, BLACK, BLACK]);
    check(probe(&composited("operator=\"atop\"")), [BLACK, RED, BLUE]);
    check(probe(&composited("operator=\"xor\"")), [RED, BLACK, BLUE]);
}

#[test]
fn an_arithmetic_composite_weighs_its_inputs() {
    let px = composited("operator=\"arithmetic\" k1=\"0\" k2=\"0.5\" k3=\"0.5\" k4=\"0\"");
    // The overlap: half red plus half blue at full alpha, in linear light.
    let half = byte(encode(0.5));
    near(at(&px, 50, 50), [half, 0, half], 2);
    // Red alone: half of it, at half alpha.
    near(at(&px, 30, 30), [over_black(1.0, 0.5), 0, 0], 2);
    // k4 lifts even where neither draws, within the region.
    let px = composited("operator=\"arithmetic\" k4=\"0.25\"");
    let v = over_black(1.0, 0.25);
    near(at(&px, 5, 5), [v, v, v], 2);
}

#[test]
fn the_background_image_is_transparent() {
    let svg = doc(
        "sRGB",
        "<feComposite in=\"SourceGraphic\" in2=\"BackgroundImage\" operator=\"in\"/>",
        RED,
    );
    assert_eq!(images(&svg), 0);
    let px = Kit::new().draw(&svg);
    near(at(&px, 50, 50), [0, 0, 0], 0);

    // Over it, the source stays.
    let svg = doc(
        "sRGB",
        "<feComposite in=\"SourceGraphic\" in2=\"BackgroundAlpha\" operator=\"xor\"/>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 50, 50), [255, 0, 0], 2);
}

#[test]
fn a_bounding_box_subregion_cuts_its_primitive() {
    // x 25%, width 50% of the 60-wide box: 35..65.
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">\
         <filter id=\"f\" primitiveUnits=\"objectBoundingBox\" color-interpolation-filters=\"sRGB\">\
         <feFlood flood-color=\"#0f0\" x=\"0.25\" y=\"0.25\" width=\"0.5\" height=\"0.5\"/>\
         <feComponentTransfer><feFuncR type=\"table\" tableValues=\"0 1\"/></feComponentTransfer>\
         </filter>{RED}</svg>"
    );
    let px = Kit::new().draw(svg.as_bytes());
    near(at(&px, 37, 50), [0, 255, 0], 2);
    near(at(&px, 63, 63), [0, 255, 0], 2);
    near(at(&px, 33, 50), [0, 0, 0], 2);
    near(at(&px, 67, 50), [0, 0, 0], 2);
}

#[test]
fn results_chain_by_name_through_a_cpu_graph() {
    // A dilated source alpha flooded green, under the source: an outline.
    let svg = doc(
        "sRGB",
        "<feMorphology in=\"SourceAlpha\" operator=\"dilate\" radius=\"4\" result=\"grown\"/>\
         <feFlood flood-color=\"#0f0\"/>\
         <feComposite in2=\"grown\" operator=\"in\" result=\"ring\"/>\
         <feMerge><feMergeNode in=\"ring\"/><feMergeNode in=\"SourceGraphic\"/></feMerge>",
        RED,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 18, 50), [0, 255, 0], 2);
    near(at(&px, 50, 50), [255, 0, 0], 2);
    near(at(&px, 14, 50), [0, 0, 0], 2);
}

#[test]
fn a_graph_the_layers_draw_stays_layers() {
    let svg = doc(
        "sRGB",
        "<feGaussianBlur in=\"SourceAlpha\" stdDeviation=\"3\"/>\
         <feOffset dx=\"4\" dy=\"4\" result=\"shadow\"/>\
         <feMerge><feMergeNode in=\"shadow\"/><feMergeNode in=\"SourceGraphic\"/></feMerge>",
        RED,
    );
    let scene = parse_svg(&svg).unwrap();
    assert!(scene.images.is_empty());
    assert!(
        scene
            .prims
            .iter()
            .any(|p| matches!(p, Primitive::Layer(l) if l.blur_sigma > 0.0))
    );
    assert!(!scene.prims.iter().any(|p| matches!(p, Primitive::Image(_))));
}

#[test]
fn a_filter_is_drawn_at_twice_the_document_scale_within_the_pixel_cap() {
    let small = doc("sRGB", ON_CPU, RED);
    let scene = parse_svg(&small).unwrap();
    assert_eq!(scene.images.len(), 1);
    let raster = &scene.images[0];
    assert_eq!(
        (raster.width, raster.height),
        ((100.0 * FILTER_SCALE) as u32, (100.0 * FILTER_SCALE) as u32)
    );

    // 3000 × 3000 at twice would be 36 MP: coarser, within the cap, still
    // over the whole region.
    let big = br##"<svg xmlns="http://www.w3.org/2000/svg" width="3000" height="3000">
        <filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="3000" height="3000">
            <feComposite in="SourceGraphic" in2="SourceGraphic" operator="xor"/>
            <feFlood flood-color="#00f"/>
        </filter>
        <rect width="3000" height="3000" fill="red" filter="url(#f)"/>
    </svg>"##;
    let scene = parse_svg(big).unwrap();
    assert_eq!(scene.images.len(), 1);
    let raster = &scene.images[0];
    assert!(
        raster.width * raster.height <= FILTER_MAX_PIXELS,
        "{}×{}",
        raster.width,
        raster.height
    );
    assert!(raster.width * raster.height > FILTER_MAX_PIXELS / 2);
    let Some(Primitive::Image(draw)) = scene
        .prims
        .iter()
        .find(|p| matches!(p, Primitive::Image(_)))
    else {
        panic!("no image");
    };
    assert!((draw.rect.w - 3000.0).abs() < 2.0 && (draw.rect.h - 3000.0).abs() < 2.0);
}

/// An identity convolution after a graph: it sends the graph to the CPU.
const ON_CPU: &str = "<feConvolveMatrix order=\"1\" kernelMatrix=\"1\"/>";

#[test]
fn a_blur_on_the_cpu_spreads_an_edge_over_its_deviation() {
    let svg = doc(
        "sRGB",
        &format!("<feGaussianBlur stdDeviation=\"5\"/>{ON_CPU}"),
        "<rect width=\"50\" height=\"100\" fill=\"#f00\" filter=\"url(#f)\"/>",
    );
    assert_eq!(images(&svg), 1);
    let px = Kit::new().draw(&svg);
    // The edge at half coverage, three deviations either side all or none.
    let [r, g, b] = at(&px, 50, 50);
    let half = over_black(1.0, 0.5);
    assert!(r.abs_diff(half) <= 10 && g == 0 && b == 0, "{r} {g} {b}");
    near(at(&px, 30, 50), [255, 0, 0], 3);
    near(at(&px, 68, 50), [0, 0, 0], 3);
}

#[test]
fn blend_modes_on_the_cpu_mix_by_their_formulas() {
    let blended = |mode: &str| {
        let svg = doc(
            "linearRGB",
            &format!(
                "<feFlood flood-color=\"#f00\" result=\"a\"/><feFlood flood-color=\"#00f\" result=\"b\"/>\
                 <feBlend in=\"a\" in2=\"b\" mode=\"{mode}\"/>{ON_CPU}"
            ),
            WHOLE,
        );
        at(&Kit::new().draw(&svg), 50, 50)
    };
    near(blended("multiply"), [0, 0, 0], 2);
    near(blended("screen"), [255, 0, 255], 2);
    near(blended("difference"), [255, 0, 255], 2);
    near(blended("normal"), [255, 0, 0], 2);
    near(blended("darken"), [0, 0, 0], 2);
    // Blue's hue and saturation at red's luminosity (0.3 against blue's
    // 0.11), brought back into gamut: still blue-led, lifted.
    let [r, g, b] = blended("luminosity");
    assert!(b == 255 && r > 100 && g > 100, "{r} {g} {b}");
}

#[test]
fn a_wrapping_convolution_reads_across_the_canvas() {
    // Reads one pixel to the left; the red strip at the right wraps round.
    let strip = "<rect x=\"90\" width=\"10\" height=\"100\" fill=\"#f00\" filter=\"url(#f)\"/>";
    let kernel = "order=\"3\" kernelMatrix=\"0 0 0 0 0 1 0 0 0\"";
    let svg = doc(
        "sRGB",
        &format!("<feConvolveMatrix {kernel} edgeMode=\"wrap\"/>"),
        strip,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 0, 50), [255, 0, 0], 2);
    near(at(&px, 2, 50), [0, 0, 0], 2);
    let svg = doc(
        "sRGB",
        &format!("<feConvolveMatrix {kernel} edgeMode=\"duplicate\"/>"),
        strip,
    );
    let px = Kit::new().draw(&svg);
    near(at(&px, 0, 50), [0, 0, 0], 2);
}

#[test]
fn a_turned_filter_keeps_to_its_turned_region() {
    // A square turned 45° about the centre, its filter region the square:
    // the corners of the canvas box lie outside it.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <filter id="f" filterUnits="userSpaceOnUse" x="30" y="30" width="40" height="40">
            <feFlood flood-color="#0f0"/>
            <feComponentTransfer><feFuncA type="table" tableValues="0 1"/></feComponentTransfer>
        </filter>
        <g transform="rotate(45 50 50)">
            <rect x="30" y="30" width="40" height="40" fill="red" filter="url(#f)"/>
        </g>
    </svg>"##;
    let px = Kit::new().draw(svg);
    near(at(&px, 50, 50), [0, 255, 0], 2);
    near(at(&px, 50, 25), [0, 255, 0], 2);
    near(at(&px, 26, 26), [0, 0, 0], 2);
    near(at(&px, 73, 73), [0, 0, 0], 2);
}

/// How far `a` is from `b`: the mean channel difference, and the share of
/// pixels any channel of which is off by more than `loose`.
fn apart(a: &[[u8; 3]], b: &[[u8; 3]], loose: u8) -> (f32, f32) {
    let mut sum = 0u64;
    let mut off = 0usize;
    for (p, q) in a.iter().zip(b) {
        let d = p.iter().zip(q).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        sum += p
            .iter()
            .zip(q)
            .map(|(x, y)| u64::from(x.abs_diff(*y)))
            .sum::<u64>();
        if d > loose {
            off += 1;
        }
    }
    (
        sum as f32 / (a.len() * 3) as f32,
        off as f32 / a.len() as f32,
    )
}

/// A painted, many-colored target for the filters to work on.
const PAINTED: &str = "<g filter=\"url(#f)\">\
    <rect x=\"10\" y=\"10\" width=\"50\" height=\"40\" fill=\"#e33\"/>\
    <circle cx=\"60\" cy=\"60\" r=\"25\" fill=\"#3a6\" fill-opacity=\"0.7\"/>\
    <rect x=\"30\" y=\"55\" width=\"20\" height=\"30\" fill=\"#36d\"/></g>";

#[test]
fn the_filters_the_layers_draw_match_the_cpu_graph() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "dilate",
            "sRGB",
            "<feMorphology operator=\"dilate\" radius=\"3 5\"/>",
        ),
        (
            "erode",
            "linearRGB",
            "<feMorphology operator=\"erode\" radius=\"4\"/>",
        ),
        // Merged in linear light: the layers composite in it whatever the
        // filter's space.
        (
            "outline",
            "linearRGB",
            "<feMorphology in=\"SourceAlpha\" operator=\"dilate\" radius=\"3\" result=\"g\"/>\
             <feFlood flood-color=\"#ff0\"/><feComposite in2=\"g\" operator=\"in\" result=\"ring\"/>\
             <feMerge><feMergeNode in=\"ring\"/><feMergeNode in=\"SourceGraphic\"/></feMerge>",
        ),
        (
            "fractal",
            "linearRGB",
            "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0.04 0.06\" numOctaves=\"3\" seed=\"3\"/>",
        ),
        (
            "turbulence",
            "sRGB",
            "<feTurbulence baseFrequency=\"0.05\" numOctaves=\"2\" seed=\"11\"/>",
        ),
        (
            "stitched",
            "linearRGB",
            "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0.037\" numOctaves=\"2\" stitchTiles=\"stitch\"/>",
        ),
        (
            "noise moved",
            "linearRGB",
            "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0.05\" x=\"10\" y=\"10\" width=\"70\" height=\"60\"/>\
             <feOffset dx=\"7\" dy=\"-4\"/>",
        ),
        (
            "displaced",
            "linearRGB",
            "<feTurbulence type=\"turbulence\" baseFrequency=\"0.05\" numOctaves=\"2\" result=\"n\"/>\
             <feDisplacementMap in=\"SourceGraphic\" in2=\"n\" scale=\"12\" xChannelSelector=\"R\" yChannelSelector=\"G\"/>",
        ),
        (
            "displaced in sRGB",
            "sRGB",
            "<feTurbulence type=\"fractalNoise\" baseFrequency=\"0.03\" result=\"n\"/>\
             <feDisplacementMap in=\"SourceGraphic\" in2=\"n\" scale=\"16\" xChannelSelector=\"A\" yChannelSelector=\"B\"/>",
        ),
        (
            "tables",
            "sRGB",
            "<feComponentTransfer><feFuncR type=\"discrete\" tableValues=\"0 0.4 1\"/>\
             <feFuncG type=\"gamma\" amplitude=\"1.2\" exponent=\"0.6\" offset=\"0.05\"/>\
             <feFuncB type=\"table\" tableValues=\"1 0.2 0.7\"/>\
             <feFuncA type=\"table\" tableValues=\"0 0.5 1\"/></feComponentTransfer>",
        ),
        (
            "tables in linear light",
            "linearRGB",
            "<feComponentTransfer><feFuncR type=\"table\" tableValues=\"0.2 1\"/>\
             <feFuncG type=\"discrete\" tableValues=\"0 1\"/></feComponentTransfer>",
        ),
        (
            "table after a blur",
            "linearRGB",
            "<feGaussianBlur stdDeviation=\"2\"/>\
             <feComponentTransfer><feFuncA type=\"discrete\" tableValues=\"0 1\"/></feComponentTransfer>",
        ),
    ];
    for (name, cif, filter) in cases {
        let gpu = doc(cif, filter, PAINTED);
        assert_eq!(images(&gpu), 0, "{name}: drawn by the layers");
        let cpu = doc(cif, &format!("{filter}{ON_CPU}"), PAINTED);
        assert_eq!(images(&cpu), 1, "{name}: drawn on the CPU");
        let (mean, off) = apart(&Kit::new().draw(&gpu), &Kit::new().draw(&cpu), 12);
        // A map one step apart moves a pixel across an edge now and then:
        // the noise is kept in a different precision on each side.
        let most = if name.starts_with("displaced") {
            0.06
        } else {
            0.03
        };
        assert!(mean < 1.5 && off < most, "{name}: mean {mean}, {off} off");
    }
}
