//! What the editors' facade tests share: raw input, the semantics of a
//! subtree as text, and a CPU raster of a scene checked against a golden.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::time::Duration;

use viso::__test_support::golden;
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, WindowId,
};
use viso::render::{Rect, Renderer};
use viso::ui::{
    BindingTable, Component, NodeId, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists, paint_tree,
};

pub const STEP: Duration = Duration::from_millis(16);
pub const WIN: WindowId = WindowId(1);

pub fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

pub fn mouse(at: (f32, f32), buttons: RawButtons, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(viso::platform::RawPointer::mouse(
        WIN,
        f64::from(at.0),
        f64::from(at.1),
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

pub fn press(at: (f32, f32)) -> Vec<RawEvent> {
    vec![
        mouse(at, RawButtons::NONE, RawPhase::Moved),
        mouse(at, RawButtons::PRIMARY, RawPhase::Down),
        redraw(),
    ]
}

pub fn drag(to: (f32, f32)) -> Vec<RawEvent> {
    vec![mouse(to, RawButtons::PRIMARY, RawPhase::Moved), redraw()]
}

pub fn release(at: (f32, f32)) -> Vec<RawEvent> {
    vec![
        mouse(at, RawButtons::PRIMARY, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

pub fn click(at: (f32, f32)) -> Vec<RawEvent> {
    let mut events = press(at);
    events.extend(release(at));
    events
}

pub fn key_with(code: Key, modifiers: RawModifiers) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers,
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

pub fn key(code: Key) -> Vec<RawEvent> {
    key_with(code, RawModifiers::default())
}

pub fn shift() -> RawModifiers {
    RawModifiers {
        shift: true,
        ..RawModifiers::default()
    }
}

pub fn alt() -> RawModifiers {
    RawModifiers {
        alt: true,
        ..RawModifiers::default()
    }
}

/// A script of two settling frames, then `steps`, then one more frame.
pub fn script(steps: &[Vec<RawEvent>]) -> Vec<RawEvent> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    script
}

/// The point at fractions `fx` across and `fy` down node `id`.
pub fn at(store: &NodeStore, id: NodeId, fx: f32, fy: f32) -> (f32, f32) {
    let r = store.world(id);
    (r.x + r.w * fx, r.y + r.h * fy)
}

/// The point `(x, y)` from node `id`'s top-left corner.
pub fn within(store: &NodeStore, id: NodeId, x: f32, y: f32) -> (f32, f32) {
    let r = store.world(id);
    (r.x + x, r.y + y)
}

/// The semantics of `root`'s subtree as indented lines: each node's role,
/// label, value text and live state.
pub fn semantics(store: &NodeStore, root: NodeId) -> String {
    let tree = store.derive_semantics(root);
    let mut out = String::new();
    fn walk(tree: &viso::ui::SemanticsTree, i: usize, depth: usize, out: &mut String) {
        let n = &tree.nodes[i];
        let _ = write!(out, "{}{}", "  ".repeat(depth), n.role.label());
        if let Some(label) = &n.label {
            let _ = write!(out, " {label:?}");
        }
        if let Some(value) = &n.value {
            let _ = write!(out, " value={value:?}");
        }
        if let Some(state) = n.state {
            if let Some(v) = state.value {
                let _ = write!(out, " at={v:.0}");
            }
            if let Some(c) = state.checked {
                let _ = write!(out, " checked={c}");
            }
            if let Some((i, n)) = state.position {
                let _ = write!(out, " {i}/{n}");
            }
        }
        if let Some((rows, cols)) = n.table.extent {
            let _ = write!(out, " extent={rows}x{cols}");
        }
        if let Some((row, col)) = n.table.place {
            let _ = write!(out, " place={row},{col}");
        }
        if n.active.is_some() {
            out.push_str(" active");
        }
        if n.live != viso::ui::LiveRegion::Off {
            let _ = write!(out, " live={}", n.live.label());
        }
        out.push('\n');
        for &c in &n.children {
            walk(tree, c, depth + 1, out);
        }
    }
    if !tree.is_empty() {
        walk(&tree, 0, 0, &mut out);
    }
    out
}

/// Draws `scene` into a `w` by `h` target with the CPU rasterizer and checks
/// it against golden `name` (bless with `BLESS=1`).
pub fn check_golden(name: &str, w: u32, h: u32, scene: impl Component) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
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
        Rect::new(0.0, 0.0, w as f32, h as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [w as f32, h as f32],
    );
    let actual = gpu.read_pixels_bgra8(surface);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), name),
        w,
        h,
        &actual,
        2,
    );
}
