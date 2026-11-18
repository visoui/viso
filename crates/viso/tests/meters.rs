//! Meters drawn by the CPU rasterizer, matching a blessed golden: level
//! meters segmented, continuous and upright with a held peak, needle meters
//! over a three-quarter and a half dial, a waveform as bars and as an
//! envelope with its played part lit, and a voice wave heard.

use std::sync::Arc;

use viso::__test_support::golden;
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Rect, Renderer};
use viso::ui::{
    Axis, BindingTable, BoxStyle, Component, Inset, Length, NodeStore, SemanticProjector, Sizing,
    StateStore, TextEdits, VirtualLists, WavePeaks, paint_tree,
};
use viso::widgets::{ViewStyle, level_meter, needle_meter, view, voice_wave, waveform};

const W: u32 = 320;
const H: u32 = 300;

fn samples() -> Vec<f32> {
    (0..48_000)
        .map(|i| {
            let t = i as f32 / 48_000.0;
            let envelope = (t * std::f32::consts::PI * 3.0).sin().abs() * (1.0 - t * 0.6);
            envelope * (t * 2_400.0).sin()
        })
        .collect()
}

#[test]
fn meters_match_golden() {
    let peaks = Arc::new(WavePeaks::from_samples(&samples()));
    let scene = view(ViewStyle {
        padding: Inset::all(12.0),
        gap: 10.0,
        size: Sizing::fill(),
        background: BoxStyle::solid(viso::ui::Rgba::new(1.0, 1.0, 1.0, 1.0)),
        ..Default::default()
    })
    .children(move |cx| {
        level_meter(0.82)
            .size(Sizing::fixed(296.0, 10.0))
            .label("Left")
            .build(cx);
        level_meter(0.95)
            .segments(0)
            .size(Sizing::fixed(296.0, 6.0))
            .build(cx);
        view(ViewStyle {
            axis: Axis::Row,
            gap: 12.0,
            size: Sizing {
                width: Length::Fill { weight: 1.0 },
                height: Length::Fixed(96.0),
            },
            ..Default::default()
        })
        .children(|cx| {
            level_meter(0.6)
                .vertical()
                .segments(12)
                .size(Sizing::fixed(10.0, 96.0))
                .build(cx);
            needle_meter(72.0)
                .size(Sizing::fixed(120.0, 96.0))
                .label("Speed")
                .build(cx);
            needle_meter(30.0)
                .sweep(-0.25, 0.25)
                .ticks(5, 1)
                .size(Sizing::fixed(120.0, 70.0))
                .build(cx);
        })
        .build(cx);
        waveform(Arc::clone(&peaks))
            .played(0.4)
            .size(Sizing::fixed(296.0, 36.0))
            .build(cx);
        waveform(Arc::clone(&peaks))
            .bars(0.0, 0.0)
            .played(0.7)
            .size(Sizing::fixed(296.0, 36.0))
            .build(cx);
        voice_wave(0.8)
            .bars(9)
            .size(Sizing::fixed(108.0, 28.0))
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
    // The voice has swelled for a fifth of a second.
    for _ in 0..12 {
        store.tick_meters(std::time::Duration::from_millis(16));
    }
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
        &golden::path(env!("CARGO_MANIFEST_DIR"), "meters"),
        W,
        H,
        &actual,
        2,
    );
}
