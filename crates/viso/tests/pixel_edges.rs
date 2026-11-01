//! Boxes drawn on the device pixel grid: neighbours at fractional positions
//! cover the pixels between them fully, at whole and fractional scales, and
//! a box one device pixel tall at a fractional position fills exactly one
//! row.

use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Rect, Renderer, Rgba};
use viso::ui::{
    Axis, BindingTable, BoxStyle, BuildCx, Component, Inset, LengthEnv, NodeStore,
    SemanticProjector, Sizing, StateStore, TextEdits, VirtualLists, paint_tree,
};
use viso::widgets::{ViewStyle, view};

const WHITE: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
/// The surface, in dp.
const W: f32 = 64.0;
const H: f32 = 8.0;
/// Seven boxes of this width side by side, in dp: none starts on a whole
/// pixel at these scales.
const CELL: f32 = 9.1;
const CELLS: usize = 7;

/// The blue channel of every device pixel, row by row, and the width of a
/// row, after drawing `scene` at `scale`.
fn frame(scale: f32, scene: impl Component) -> (usize, Vec<u8>) {
    let (pw, ph) = ((W * scale).round() as u32, (H * scale).round() as u32);
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, pw, ph);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    renderer.set_surface_size([pw as f32, ph as f32], scale);

    let mut store = NodeStore::new();
    store.set_length_env(LengthEnv {
        scale_factor: scale,
        ..LengthEnv::default()
    });
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        scene.build(&mut cx);
        cx.root().expect("scene has a root")
    };
    store.layout(root, Rect::new(0.0, 0.0, W, H), &mut Vec::new());
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, [0.0, 0.0, 0.0, 1.0], [W, H]);
    let px = gpu.read_pixels_bgra8(surface);
    (
        pw as usize,
        px.as_chunks::<4>().0.iter().map(|p| p[0]).collect(),
    )
}

fn cells() -> impl Component {
    view(ViewStyle {
        axis: Axis::Row,
        size: Sizing::fill(),
        ..Default::default()
    })
    .children(|cx| {
        for _ in 0..CELLS {
            view(ViewStyle {
                size: Sizing::fixed(CELL, H),
                background: BoxStyle::solid(WHITE),
                ..Default::default()
            })
            .build(cx);
        }
    })
}

#[test]
fn neighbours_at_fractional_positions_leave_no_seam() {
    for scale in [1.0, 2.625, 3.0] {
        let (width, frame) = frame(scale, cells());
        let row = &frame[2 * width..3 * width];
        let end = (CELL * CELLS as f32 * scale).round() as usize;
        assert!(
            row[..end].iter().all(|&b| b == 255),
            "scale {scale}: {:?}",
            &row[..end]
        );
        assert!(row[end..].iter().all(|&b| b == 0), "scale {scale}");
    }
}

#[test]
fn a_box_one_device_pixel_tall_fills_one_row() {
    for scale in [1.0, 2.625, 3.0] {
        let line = view(ViewStyle {
            size: Sizing::fill(),
            padding: Inset {
                top: 3.3,
                ..Inset::default()
            },
            ..Default::default()
        })
        .children(move |cx| {
            view(ViewStyle {
                size: Sizing::fixed(W, 1.0 / scale),
                background: BoxStyle::solid(WHITE),
                ..Default::default()
            })
            .build(cx);
        });
        let (width, frame) = frame(scale, line);
        let at = (3.3 * scale).round() as usize;
        let column = |y: usize| frame[y * width + 10];
        assert_eq!(column(at), 255, "scale {scale}");
        assert_eq!(column(at - 1), 0, "scale {scale}");
        assert_eq!(column(at + 1), 0, "scale {scale}");
    }
}
