//! Packed lines through the renderer and the CPU raster: dashes cut per
//! fragment from the distance along a line, a pixel's worth of the pattern
//! at most off, and carried on across joins; solid lines as wide as asked.

use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Border, LineMesh, MeshPlace, Primitive, Quad, Rect, Renderer, Rgba};
use viso_map::build::{BuildParams, build_vector};
use viso_map::mvt::{self, GeomType, TileEncoder};
use viso_map::style::{Color, Layer, Style};
use viso_map::tess::clip::Square;
use viso_map::tess::lines::LineBuilder;
use viso_map::tess::{Cap, Join, LineStyle, MeshBuilder};

const W: u32 = 400;
const H: u32 = 200;

fn style(width: f32, dashes: &'static [f32], cap: Cap) -> LineStyle<'static> {
    LineStyle {
        width,
        color: [0.0, 0.0, 0.0, 1.0],
        join: Join::Miter,
        cap,
        miter_limit: 4.0,
        dashes,
        // Tile units are points.
        units_per_point: 1.0,
    }
}

fn lines(pts: &[[f32; 2]], style: &LineStyle<'_>) -> Vec<LineMesh> {
    let mut b = LineBuilder::new();
    b.line(
        pts,
        Square {
            lo: -100.0,
            hi: 1000.0,
        },
        style,
    );
    b.finish()
}

/// The coverage of every pixel, `0` white to `1` black, rows from the top.
fn draw(meshes: Vec<LineMesh>, scale: f32) -> Vec<f32> {
    let (w, h) = ((W as f32 * scale) as u32, (H as f32 * scale) as u32);
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
    let format = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([w as f32, h as f32], scale);
    let mut frame = vec![Primitive::Quad(Quad {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        },
        color: Rgba::new(1.0, 1.0, 1.0, 1.0),
        radius: 0.0,
        border: Border::NONE,
    })];
    frame.extend(meshes.into_iter().map(Primitive::Lines));
    r.upload(&mut gpu, &frame);
    r.submit(
        &mut gpu,
        surface,
        [1.0, 1.0, 1.0, 1.0],
        [W as f32, H as f32],
    );
    gpu.read_pixels_bgra8(surface)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| 1.0 - f32::from(p[1]) / 255.0)
        .collect()
}

/// The runs of ink along `samples`: where each starts and how long it is,
/// in samples, cut where coverage crosses a half.
fn runs(samples: impl ExactSizeIterator<Item = f32>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    let n = samples.len();
    for (i, c) in samples.enumerate() {
        match (start, c >= 0.5) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                out.push((s, i - s));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, n - s));
    }
    out
}

#[test]
fn dashes_are_cut_to_their_pattern_within_a_pixel() {
    // Four points wide, dashes of three widths and gaps of two: twelve
    // points on, eight off, from x = 20.
    let px = draw(
        lines(
            &[[20.0, 50.0], [380.0, 50.0]],
            &style(4.0, &[3.0, 2.0], Cap::Butt),
        ),
        1.0,
    );
    let row = runs((0..W as usize).map(|x| px[50 * W as usize + x]));
    assert!(row.len() >= 17, "{row:?}");
    for (k, &(start, len)) in row.iter().enumerate() {
        let want = 20 + 20 * k;
        assert!(
            start.abs_diff(want) <= 1,
            "dash {k} at {start}, not {want}: {row:?}"
        );
        if k + 1 < row.len() {
            assert!(len.abs_diff(12) <= 1, "dash {k} is {len} long: {row:?}");
        }
    }
    // Across the line, four points of ink.
    let x = row[3].0 + 6;
    let col = runs((0..H as usize).map(|y| px[y * W as usize + x]));
    assert_eq!(col.len(), 1);
    assert!(col[0].1.abs_diff(4) <= 1, "{col:?}");
    // In a gap, none.
    let gap = row[3].0 + 16;
    assert!((40..60).all(|y| px[y * W as usize + gap] < 0.1));
}

#[test]
fn the_pattern_carries_on_round_a_corner() {
    // A leg of 110 points east, then south: the pattern, ten on and ten
    // off, stands half through at the corner, so the second leg opens with
    // a gap and its dashes start 10, 30, 50 … points below the corner.
    let pts = [[20.0, 30.0], [130.0, 30.0], [130.0, 190.0]];
    let px = draw(lines(&pts, &style(2.0, &[5.0, 5.0], Cap::Butt)), 1.0);
    let down = runs((40..H as usize).map(|y| px[y * W as usize + 130]));
    assert!(down.len() >= 6, "{down:?}");
    for (k, &(start, len)) in down.iter().enumerate().take(6) {
        // Sampled from y = 40, ten below the corner.
        let want = 20 * k;
        assert!(
            start.abs_diff(want) <= 1,
            "dash {k} at {start}, not {want}: {down:?}"
        );
        assert!(len.abs_diff(10) <= 1, "{down:?}");
    }
}

#[test]
fn a_solid_line_is_as_wide_as_asked_at_any_density() {
    for scale in [1.0, 2.0] {
        let px = draw(
            lines(
                &[[20.0, 100.0], [380.0, 120.0]],
                &style(6.0, &[], Cap::Round),
            ),
            scale,
        );
        let w = (W as f32 * scale) as usize;
        let x = (200.0 * scale) as usize;
        let col = runs((0..(H as f32 * scale) as usize).map(|y| px[y * w + x]));
        assert_eq!(col.len(), 1, "{col:?}");
        let want = 6.0 * scale / (20.0f32 / 360.0).atan().cos();
        assert!(
            (col[0].1 as f32 - want).abs() <= 1.0,
            "{scale}: {col:?} vs {want}"
        );
        // Ink is solid in the middle and soft only at the sides.
        let mid = col[0].0 + col[0].1 / 2;
        assert!(px[mid * w + x] > 0.98);
    }
}

#[test]
fn round_dash_ends_are_round() {
    let px = draw(
        lines(
            &[[20.0, 50.0], [380.0, 50.0]],
            &style(8.0, &[2.0, 2.0], Cap::Round),
        ),
        1.0,
    );
    let row = runs((0..W as usize).map(|x| px[50 * W as usize + x]));
    // Cores of sixteen points every thirty-two, each lengthened by a
    // four-point cap at both ends.
    for (k, &(start, len)) in row.iter().enumerate().skip(1).take(6) {
        let want = 20 + 32 * k - 4;
        assert!(start.abs_diff(want) <= 1, "{start} vs {want}: {row:?}");
        assert!(len.abs_diff(24) <= 1, "{row:?}");
    }
    // At the end of a core, the ink is a half disc: a row three points off
    // the middle is shorter than the middle row.
    let off = runs((0..W as usize).map(|x| px[47 * W as usize + x]));
    assert!(off[2].1 + 2 <= row[2].1, "{off:?} vs {row:?}");
}

#[test]
fn a_tile_draws_its_solid_and_dashed_lines() {
    let mut t = TileEncoder::new();
    let mut roads = t.layer("transportation", 4096);
    for (class, y) in [("primary", 1024), ("path", 3072)] {
        let road: &[[i32; 2]] = &[[0, y], [4096, y]];
        roads.feature(None, GeomType::Line, &[road], &[("class", class.into())]);
    }
    roads.finish();
    let tile = mvt::decode(&t.finish()).unwrap();
    let style = Style::new("test", Color::WHITE)
        .with(
            Layer::line("roads", "transportation", Color::BLACK, 4.0)
                .filter(viso_map::style::Filter::eq("class", "primary")),
        )
        .with(
            Layer::line("paths", "transportation", Color::BLACK, 2.0)
                .filter(viso_map::style::Filter::eq("class", "path"))
                .dashed(&[4.0, 4.0]),
        );
    let params = BuildParams {
        style: &style,
        zoom: 14.0,
        tile_points: H as f32,
    };
    let mesh = build_vector(&tile, &params, &mut MeshBuilder::new());
    // Line layers one after another share one packed mesh, in order.
    assert_eq!(mesh.lines().count(), 1);
    assert!(mesh.meshes().next().is_none(), "lines alone, no fill mesh");
    let k = H as f32 / 4096.0;
    let lines = mesh
        .lines()
        .map(|l| {
            l.clone().placed(MeshPlace {
                scale: [k, k],
                offset: [0.0, 0.0],
            })
        })
        .collect();
    let px = draw(lines, 1.0);
    let row = |y: usize| runs((0..H as usize).map(|x| px[y * W as usize + x]));
    // The road is one run across the tile, four points thick.
    assert_eq!(row(50), vec![(0, H as usize)]);
    let col = runs((0..H as usize).map(|y| px[y * W as usize + 100]));
    assert_eq!(col.len(), 2, "{col:?}");
    assert!(
        col[0].0.abs_diff(48) <= 1 && col[0].1.abs_diff(4) <= 1,
        "{col:?}"
    );
    // The path below it is dashed, eight on and eight off.
    let path = row(150);
    assert!(path.len() >= 11, "{path:?}");
    for w in path.windows(2) {
        assert!(w[0].1.abs_diff(8) <= 1, "{path:?}");
        assert!((w[1].0 - w[0].0).abs_diff(16) <= 1, "{path:?}");
    }
}
