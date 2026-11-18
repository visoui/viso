//! A terminal's quads drawn by the CPU rasterizer, held to a blessed
//! golden: runs of the 16 colors, a 256-color strip, a 24-bit gradient,
//! inverse cells, underlines, a double underline and a strike, and the
//! unfocused cursor's outline. Text is left unshaped here, so only the
//! batch of quads under it draws.

use viso::__test_support::golden;
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Rect, Renderer};
use viso::ui::{
    BindingTable, BuildCx, EffectStore, NodeStore, SemanticProjector, Sizing, StateStore,
    TextEdits, VirtualLists, paint_tree, run_structure_hooks,
};
use viso_terminal::terminal;

const W: u32 = 260;
const H: u32 = 150;
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const TOL: u8 = 2;

fn scene() -> String {
    let mut s = String::new();
    for i in 0..16 {
        let bg = if i < 8 { 40 + i } else { 100 + i - 8 };
        s.push_str(&format!("\x1b[{bg}m  "));
    }
    s.push_str("\x1b[0m\r\n");
    for i in 0..30 {
        s.push_str(&format!("\x1b[48;5;{}m ", 16 + i * 7));
    }
    s.push_str("\x1b[0m\r\n");
    for i in 0..30u32 {
        let (r, g, b) = (i * 8, 255 - i * 8, 128);
        s.push_str(&format!("\x1b[48;2;{r};{g};{b}m "));
    }
    s.push_str("\x1b[0m\r\n");
    s.push_str("\x1b[7minverse\x1b[0m \x1b[31;7mred\x1b[0m\r\n");
    s.push_str("\x1b[4munder\x1b[0m \x1b[21mdouble\x1b[0m \x1b[9;33mstrike\x1b[0m\r\n");
    s.push_str("\x1b[44m\x1b[K\x1b[0m\r\n$ \x1b[?25h");
    s
}

#[test]
fn the_quads_match_golden() {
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
    let (root, handle) = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        let handle = terminal()
            .grid(30, 8)
            .size(Sizing::fixed(W as f32, H as f32))
            .build(&mut cx);
        (cx.root().unwrap(), handle)
    };
    handle.feed(&mut states, scene().as_bytes());
    let mut changed = Vec::new();
    states.take_pending(&mut changed);
    run_structure_hooks(
        &mut store,
        &mut states,
        &mut bindings,
        &mut EffectStore::default(),
        &mut lists,
        &changed,
    );
    store.layout(
        root,
        Rect::new(0.0, 0.0, W as f32, H as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    let actual = gpu.read_pixels_bgra8(surface);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "terminal_quads"),
        W,
        H,
        &actual,
        TOL,
    );
}
