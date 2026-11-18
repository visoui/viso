//! QR codes drawn by the CPU rasterizer, matching a blessed golden: a
//! version-1 code at a whole number of pixels a module, a longer text at a
//! higher version, and a themed code on a dark surface.

use viso::__test_support::golden;
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Rect, Renderer};
use viso::ui::{
    Axis, BindingTable, BoxStyle, Component, Inset, NodeStore, QrEcc, Rgba, SemanticProjector,
    Sizing, StateStore, TextEdits, VirtualLists, paint_tree,
};
use viso::widgets::{ViewStyle, qr_code, view};

const W: u32 = 360;
const H: u32 = 140;

#[test]
fn qr_codes_match_golden() {
    let scene = view(ViewStyle {
        axis: Axis::Row,
        padding: Inset::all(10.0),
        gap: 10.0,
        size: Sizing::fill(),
        background: BoxStyle::solid(Rgba::new(0.9, 0.9, 0.9, 1.0)),
        ..Default::default()
    })
    .children(|cx| {
        // 21 modules and 4 of quiet zone each side: 29 × 4 px.
        qr_code("HELLO WORLD")
            .ecc(QrEcc::Quartile)
            .size(Sizing::fixed(116.0, 116.0))
            .build(cx);
        qr_code("https://viso.dev/docs/widgets/qr-code?from=golden&v=1")
            .size(Sizing::fixed(116.0, 116.0))
            .build(cx);
        qr_code("viso")
            .colors(
                Rgba::new(0.85, 0.9, 1.0, 1.0),
                Rgba::new(0.05, 0.06, 0.1, 1.0),
            )
            .quiet(2)
            .size(Sizing::fixed(100.0, 100.0))
            .build(cx);
    });

    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = viso::ui::BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        scene.build(&mut cx);
        cx.root().unwrap()
    };
    store.layout(
        root,
        Rect::new(0.0, 0.0, W as f32, H as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    let actual = gpu.read_pixels_bgra8(surface);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "qr_code"),
        W,
        H,
        &actual,
        2,
    );
}
