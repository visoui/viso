//! SVG text: shaped in the faces the host finds and laid out into paths,
//! so it anchors, spans, runs along a path and clips as shapes do.

use std::sync::Arc;

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso_render::Renderer;
use viso_render::svg::{FontQuery, SvgFace, TextResources, parse_svg, parse_svg_with};

const FONT: &[u8] = include_bytes!("../src/fixtures/DejaVuSans-subset.ttf");
const W: u32 = 200;
const H: u32 = 100;

/// The document's pixels as `[r, g, b]` over black, its text in the test
/// face whatever it asks for.
fn draw(svg: &str) -> Vec<[u8; 3]> {
    let bytes: Arc<[u8]> = Arc::from(FONT);
    let faces = move |_: &FontQuery<'_>, _: &str| {
        Some(SvgFace {
            bytes: bytes.clone(),
            index: 0,
            variations: viso_text::Variations::DEFAULT,
        })
    };
    let fetch = |_: &str| None;
    let resources = TextResources::new(&fetch, &faces);
    let scene = parse_svg_with(svg.as_bytes(), &resources).expect("valid svg");
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    r.upload(&mut gpu, &scene.prims);
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    gpu.read_pixels_bgra8(surface)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[2], p[1], p[0]])
        .collect()
}

/// The box of the pixels `inked` picks: `[left, top, right, bottom]`.
fn ink(px: &[[u8; 3]], inked: impl Fn([u8; 3]) -> bool) -> Option<[u32; 4]> {
    let mut b: Option<[u32; 4]> = None;
    for y in 0..H {
        for x in 0..W {
            if inked(px[(y * W + x) as usize]) {
                let o = b.get_or_insert([x, y, x, y]);
                *o = [o[0].min(x), o[1].min(y), o[2].max(x), o[3].max(y)];
            }
        }
    }
    b
}

fn white(p: [u8; 3]) -> bool {
    p[0] > 128 && p[1] > 128 && p[2] > 128
}

fn doc(body: &str) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}">{body}</svg>"#)
}

#[test]
fn text_draws_its_glyphs_on_the_baseline_at_the_font_size() {
    let px = draw(&doc(
        r#"<text x="20" y="60" font-size="40" fill="white">HH</text>"#,
    ));
    let [l, t, r, b] = ink(&px, white).expect("the text draws");
    // An H's cap height is about 0.73 em, from the baseline up.
    assert!((18..=24).contains(&l), "{l}");
    assert!((57..=61).contains(&b), "{b}");
    assert!((26..=34).contains(&t), "{t}");
    // Two advances of about 0.75 em, the second H's ink to 0.65 em.
    assert!((70..=82).contains(&r), "{r}");
    // Without a host to shape it, no text is drawn.
    let none = parse_svg(doc(r#"<text x="20" y="60">HH</text>"#).as_bytes()).unwrap();
    assert!(none.prims.is_empty());
}

#[test]
fn an_anchor_places_a_chunk_about_its_position_and_spans_paint_their_own() {
    let mid = draw(&doc(
        r#"<text x="100" y="60" font-size="30" text-anchor="middle" fill="white">HHH</text>"#,
    ));
    let [l, _, r, _] = ink(&mid, white).unwrap();
    assert!(((l + r) as i32 / 2 - 100).abs() <= 2, "{l} {r}");
    let end = draw(&doc(
        r#"<text x="150" y="60" font-size="30" text-anchor="end" fill="white">HHH</text>"#,
    ));
    let [_, _, r, _] = ink(&end, white).unwrap();
    assert!((146..=150).contains(&r), "{r}");

    let spans = draw(&doc(
        r##"<text x="10" y="60" font-size="30" fill="#f00">HH<tspan fill="#0f0" dy="-20">HH</tspan></text>"##,
    ));
    let red = ink(&spans, |p| p[0] > 128 && p[1] < 64).unwrap();
    let green = ink(&spans, |p| p[1] > 128 && p[0] < 64).unwrap();
    assert!(green[0] > red[2] - 2, "the span follows: {red:?} {green:?}");
    assert!(
        green[3] + 15 < red[3] + 2,
        "and is moved up: {red:?} {green:?}"
    );
}

#[test]
fn white_space_collapses_unless_preserved() {
    let tight = draw(&doc(
        r#"<text x="10" y="60" font-size="30" fill="white">H H</text>"#,
    ));
    let loose = draw(&doc(
        "<text x=\"10\" y=\"60\" font-size=\"30\" fill=\"white\">\n   H  \n\t  H   </text>",
    ));
    assert_eq!(ink(&tight, white), ink(&loose, white));
    let kept = draw(&doc(
        r#"<text x="10" y="60" font-size="30" fill="white" xml:space="preserve">H   H</text>"#,
    ));
    assert!(ink(&kept, white).unwrap()[2] > ink(&tight, white).unwrap()[2] + 10);
}

#[test]
fn text_on_a_path_turns_with_it() {
    // Down a vertical line: the glyphs stack top to bottom.
    let px = draw(&doc(r##"<path id="p" d="M 100 5 L 100 95"/>
        <text font-size="20" fill="white"><textPath href="#p">HHHH</textPath></text>"##));
    let [l, t, r, b] = ink(&px, white).expect("the text draws");
    assert!(b - t > 2 * (r - l), "{l} {t} {r} {b}");
    // Turned a quarter clockwise, the glyphs' tops face +x: they stand
    // right of the line.
    assert!(l >= 98 && r <= 118, "{l} {r}");
}

#[test]
fn text_clips_and_takes_a_gradient_over_its_own_box() {
    let px = draw(&doc(
        r##"<clipPath id="c"><text x="10" y="70" font-size="60">HH</text></clipPath>
        <rect width="200" height="100" fill="white" clip-path="url(#c)"/>"##,
    ));
    let [l, _, r, b] = ink(&px, white).expect("the clip passes the glyphs");
    assert!(l >= 8 && r < 100 && b <= 71, "{l} {r} {b}");
    let px = draw(&doc(
        r##"<linearGradient id="g"><stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient>
        <text x="10" y="70" font-size="60" fill="url(#g)">HHH</text>"##,
    ));
    let red = ink(&px, |p| p[0] > 160 && p[2] < 90).unwrap();
    let blue = ink(&px, |p| p[2] > 160 && p[0] < 90).unwrap();
    assert!(
        red[2] < blue[0],
        "red runs into blue across the text: {red:?} {blue:?}"
    );
}
