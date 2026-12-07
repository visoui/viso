//! SVG images drawn among the paths: decoded once into the scene's rasters,
//! placed by their transform (scale, turn), cut to their clip, faded with
//! their group, and drawn through a vector asset once their textures are
//! resident.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureDesc, TextureId};
use viso_image::snapshot::Image;
use viso_render::svg::parse_svg;
use viso_render::{Primitive, Rect, Renderer};

const W: u32 = 100;
const H: u32 = 100;

/// A 2×2 PNG: red, green over blue, white.
fn quadrants() -> String {
    let rgba = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 255, 255],
    ]
    .concat();
    let png = Image {
        width: 2,
        height: 2,
        rgba,
    }
    .to_png();
    format!("data:image/png;base64,{}", viso_ende::base64::encode(&png))
}

fn document(body: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">{}</svg>",
        body.replace("IMG", &quadrants())
    )
    .into_bytes()
}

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

fn at(pixels: &[[u8; 3]], x: u32, y: u32) -> [u8; 3] {
    pixels[(y * W + x) as usize]
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];
const BLACK: [u8; 3] = [0, 0, 0];

#[test]
fn an_image_is_decoded_once_and_drawn_in_its_place_among_the_paths() {
    let svg = document(
        "<rect width=\"100\" height=\"100\" fill=\"#808080\"/>\
         <image x=\"10\" y=\"20\" width=\"40\" height=\"40\" href=\"IMG\" style=\"image-rendering:pixelated\"/>\
         <image x=\"60\" y=\"60\" width=\"20\" height=\"20\" href=\"IMG\" style=\"image-rendering:pixelated\"/>\
         <rect x=\"40\" y=\"50\" width=\"20\" height=\"20\" fill=\"#000\"/>",
    );
    let scene = parse_svg(&svg).unwrap();
    // Two drawings, one raster: the second names the first's.
    assert_eq!(scene.images.len(), 1);
    let images: Vec<_> = scene
        .prims
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            Primitive::Image(d) => Some((i, d.texture.index, d.rect)),
            _ => None,
        })
        .collect();
    assert_eq!(images.len(), 2);
    assert_eq!((images[0].0, images[1].0), (1, 2), "between the rects");
    assert_eq!((images[0].1, images[1].1), (0, 0));
    assert_eq!(images[0].2, Rect::new(10.0, 20.0, 40.0, 40.0));

    let px = Kit::new().draw(&svg);
    assert_eq!(at(&px, 20, 30), RED);
    assert_eq!(at(&px, 40, 30), GREEN);
    assert_eq!(at(&px, 20, 50), BLUE);
    // The last rect over the image's white quarter.
    assert_eq!(at(&px, 45, 55), BLACK);
    assert_eq!(at(&px, 65, 65), RED);
    assert_eq!(at(&px, 75, 75), WHITE);
    assert_eq!(at(&px, 5, 5), [128, 128, 128]);
}

#[test]
fn a_turned_image_turns_and_a_sliced_one_is_cut_to_its_viewport() {
    let svg = document(
        "<image x=\"30\" y=\"30\" width=\"40\" height=\"40\" href=\"IMG\" transform=\"rotate(90 50 50)\" style=\"image-rendering:pixelated\"/>",
    );
    let px = Kit::new().draw(&svg);
    // A quarter turn clockwise: the top-left quarter to the top-right.
    assert_eq!(at(&px, 60, 40), RED);
    assert_eq!(at(&px, 40, 40), BLUE);
    assert_eq!(at(&px, 60, 60), GREEN);
    assert_eq!(at(&px, 40, 60), WHITE);

    // 40×40 sliced into a 40×20 viewport: rows 10–50 drawn, 20–40 kept.
    let svg = document(
        "<image x=\"10\" y=\"20\" width=\"40\" height=\"20\" preserveAspectRatio=\"xMidYMid slice\" href=\"IMG\" style=\"image-rendering:pixelated\"/>",
    );
    let px = Kit::new().draw(&svg);
    assert_eq!(at(&px, 20, 15), BLACK);
    assert_eq!(at(&px, 20, 25), RED);
    assert_eq!(at(&px, 20, 35), BLUE);
    assert_eq!(at(&px, 20, 45), BLACK);
}

#[test]
fn a_translucent_group_fades_its_image_and_a_shadow_follows_it() {
    let svg = document(
        "<g opacity=\"0.5\"><image x=\"10\" y=\"10\" width=\"40\" height=\"40\" href=\"IMG\" style=\"image-rendering:pixelated\"/></g>",
    );
    let px = Kit::new().draw(&svg);
    let [r, g, b] = at(&px, 20, 20);
    assert!((60..200).contains(&r) && g == 0 && b == 0, "{r} {g} {b}");

    let svg = document(
        "<filter id=\"s\" x=\"-1\" y=\"-1\" width=\"3\" height=\"3\"><feOffset dx=\"15\" dy=\"15\"/></filter>\
         <image x=\"10\" y=\"10\" width=\"20\" height=\"20\" href=\"IMG\" filter=\"url(#s)\" style=\"image-rendering:pixelated\"/>",
    );
    let px = Kit::new().draw(&svg);
    assert_eq!(at(&px, 30, 30), RED, "the image, shifted");
    assert_eq!(at(&px, 40, 30), GREEN);
    assert_eq!(at(&px, 15, 15), BLACK, "an offset alone moves the source");
}

#[test]
fn an_image_s_drop_shadow_is_the_shadow_s_color_whatever_the_image_s() {
    let svg = document(
        "<filter id=\"s\" x=\"-1\" y=\"-1\" width=\"3\" height=\"3\">\
         <feDropShadow dx=\"20\" dy=\"20\" stdDeviation=\"0\" flood-color=\"#0f0\"/></filter>\
         <image x=\"10\" y=\"10\" width=\"20\" height=\"20\" href=\"IMG\" filter=\"url(#s)\" style=\"image-rendering:pixelated\"/>",
    );
    let px = Kit::new().draw(&svg);
    assert_eq!(at(&px, 15, 15), RED, "the image");
    // Its shadow: the red and blue quarters' as green as the others'.
    for (x, y) in [(35, 35), (45, 35), (35, 45), (45, 45)] {
        assert_eq!(at(&px, x, y), GREEN, "the shadow at ({x}, {y})");
    }
}

#[test]
fn an_image_whose_texture_is_not_resident_is_left_out() {
    let svg = document(
        "<rect width=\"100\" height=\"100\" fill=\"#808080\"/><image x=\"0\" y=\"0\" width=\"50\" height=\"50\" href=\"IMG\"/>",
    );
    let scene = parse_svg(&svg).unwrap().into_vector();
    assert_eq!(scene.rasters.len(), 1);
    let mut out = Vec::new();
    scene.place_with(Rect::new(0.0, 0.0, 100.0, 100.0), None, &[], &mut out);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0], Primitive::Path(_)));
}
