//! Formulas drawn by the CPU rasterizer, matching a blessed golden: the
//! constructs whose pieces the font grows or joins — fractions, radicals
//! with an index, scripts and limits, grown delimiters, matrices, cases,
//! accents, braces with labels and an extensible arrow.

use viso::__test_support::golden;
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Rect, Renderer};
use viso::ui::{
    Align, Axis, BindingTable, BoxStyle, FlexStyle, Inset, NodeStore, Rgba, SemanticProjector,
    Sizing, StateStore, TextEdits, VirtualLists, paint_tree,
};
use viso_latex::math;

const GW: u32 = 560;
const GH: u32 = 900;
const CLEAR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const TOL: u8 = 2;

const FORMULAS: &[&str] = &[
    r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
    r"\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6}",
    r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
    r"\left( \sum_{i} a_i b_i \right)^2 \le \left( \sum_i a_i^2 \right) \left( \sum_i b_i^2 \right)",
    r"\sqrt[3]{\frac{x^3 + 1}{\left\lbrace y \middle| y > 0 \right\rbrace}}",
    r"A = \begin{pmatrix} a_{11} & \cdots & a_{1n} \\ \vdots & \ddots & \vdots \\ a_{m1} & \cdots & a_{mn} \end{pmatrix}",
    r"|x| = \begin{cases} x & \text{if } x \ge 0 \\ -x & \text{otherwise} \end{cases}",
    r"\hat{a} + \vec{v} \cdot \widetilde{xyz} + \overline{z} \underbrace{1 + \cdots + 1}_{n\ \text{times}}",
    r"A \xrightarrow[\text{onto}]{f} B \quad \mathbb{R}^n \to \mathcal{L}(\mathfrak{g})",
    r"\lim_{x \to 0} \frac{\sin x}{x} = 1, \quad \binom{n}{k} = \frac{n!}{k!\,(n-k)!}",
];

#[test]
fn formulas_match_golden() {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, GW, GH);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let ink = Rgba::new(0.02, 0.02, 0.03, 1.0);
    let root = {
        let mut cx = viso::ui::BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                align: Align::Center,
                gap: 18.0,
                padding: Inset::all(16.0),
                size: Sizing::fill(),
                style: BoxStyle::solid(Rgba::new(1.0, 1.0, 1.0, 1.0)),
                ..FlexStyle::default()
            },
            |cx| {
                for source in FORMULAS {
                    math(*source)
                        .display()
                        .font_size(20.0)
                        .color(ink)
                        .build_node(cx);
                }
            },
        );
        cx.root().unwrap()
    };
    store.layout(
        root,
        Rect::new(0.0, 0.0, GW as f32, GH as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, CLEAR, [GW as f32, GH as f32]);
    let actual = gpu.read_pixels_bgra8(surface);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "formulas"),
        GW,
        GH,
        &actual,
        TOL,
    );
}
