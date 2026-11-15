use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted_frames};
use viso::platform::{Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId};
use viso::ui::{NodeId, NodeStore};
use viso_image::snapshot::{Image, compare};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(at: (f32, f32), buttons: PointerButtons, phase: PointerPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        f64::from(at.0),
        f64::from(at.1),
        buttons,
        Modifiers::default(),
        phase,
    ))
}

/// Frames for a quarter second.
fn settle() -> Vec<RawEvent> {
    frames(16)
}

/// `n` frames.
fn frames(n: usize) -> Vec<RawEvent> {
    (0..n).flat_map(|_| [RawEvent::Wakeup, redraw()]).collect()
}

/// A click at `at`.
fn press(at: (f32, f32)) -> Vec<RawEvent> {
    vec![
        mouse(at, PointerButtons::NONE, PointerPhase::Moved),
        mouse(at, PointerButtons::PRIMARY, PointerPhase::Down),
        redraw(),
        mouse(at, PointerButtons::PRIMARY, PointerPhase::Up),
    ]
}

fn drive(script: &[RawEvent]) -> DrivenApp<super::Spectra> {
    drive_scripted_frames::<super::Spectra>(script.to_vec(), STEP, script.len() as u32 + 8)
}

/// Runs `app` on with `events`, and as many requested frames beside them.
fn run_on(app: &mut DrivenApp<super::Spectra>, events: Vec<RawEvent>) {
    let frames = events.len() as u32;
    app.step(events, frames);
}

/// The shown node under `id` labelled `label`.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store
        .semantics(id)
        .is_some_and(|s| s.label.as_deref() == Some(label))
    {
        return Some(id);
    }
    let kids: Vec<_> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| find(store, kid, label))
}

/// The shown slider under `id` labelled `label`.
fn find_slider(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store
        .semantics(id)
        .is_some_and(|s| s.role == viso::ui::Role::Slider && s.label.as_deref() == Some(label))
    {
        return Some(id);
    }
    let kids: Vec<_> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| find_slider(store, kid, label))
}

fn shot(app: &DrivenApp<super::Spectra>, name: &str) {
    if let Some(dir) = std::env::var_os("SPECTRA_SHOTS") {
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        std::fs::write(path, Image::from_bgra8(w, h, &bgra).to_png()).unwrap();
    }
}

fn center_of(app: &DrivenApp<super::Spectra>, label: &str) -> (f32, f32) {
    let store = app.store();
    let node = find(store, app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing shown is labelled `{label}`"));
    let r = store.world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// A click on what `app` shows labelled `label`, then `n` frames.
fn then_click(app: &mut DrivenApp<super::Spectra>, label: &str, n: usize) {
    let at = center_of(app, label);
    let mut events = press(at);
    events.extend(frames(n));
    run_on(app, events);
}

/// The first text at or under `id`.
fn text_under(store: &NodeStore, id: NodeId) -> Option<String> {
    if let Some(request) = store.text_request(id) {
        return Some(request.text.to_string());
    }
    let kids: Vec<_> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| text_under(store, kid))
}

/// The text of the node labelled `label`.
fn label_text(app: &DrivenApp<super::Spectra>, label: &str) -> String {
    let store = app.store();
    let node = find(store, app.root().expect("mounted"), label).expect("shown");
    store
        .semantics(node)
        .and_then(|s| s.value.clone())
        .or_else(|| text_under(store, node))
        .unwrap_or_default()
}

#[test]
fn the_world_zooms_ten_thousand_times_and_still_draws() {
    let mut app = drive(&settle());
    shot(&app, "zoom-1");
    for (rung, name) in [
        ("10×", "zoom-10"),
        ("100×", "zoom-100"),
        ("1 000×", "zoom-1000"),
        ("10 000×", "zoom-10000"),
    ] {
        then_click(&mut app, rung, 40);
        shot(&app, name);
    }
    let viewer = find(app.store(), app.root().unwrap(), "Zoomable world").unwrap();
    let scale = app.store().viewer_scale(viewer).unwrap();
    assert!((scale - 10_000.0).abs() < 1.0, "zoomed to {scale}");
    // The poster fills the middle: neither the sky nor the plaza.
    let (w, _, bgra) = app.pixels().expect("a surface");
    let r = app.store().world(viewer);
    let (x, y) = ((r.x + r.w * 0.5) as u32, (r.y + r.h * 0.3) as u32);
    let at = ((y * w + x) * 4) as usize;
    let px = &bgra[at..at + 4];
    assert!(
        px[0] > 30 || px[2] > 30,
        "the poster draws at 10 000×: {px:?}"
    );
}

/// The world at 1×, as `golden/zoom.png` holds it.
#[test]
fn the_world_at_rest_matches_its_golden() {
    let app = drive(&settle());
    let (w, h, bgra) = app.pixels().expect("a surface");
    let image = Image::from_bgra8(w, h, &bgra);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/zoom.png");
    if std::env::var_os("BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, image.to_png()).unwrap();
        return;
    }
    let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
        .expect("the golden decodes");
    let comparison = compare(&golden, &image, 0.0);
    assert!(
        comparison.same_size && comparison.differing == 0,
        "the frame departs from its golden: {comparison:?}"
    );
}

/// Opens `page` from the sidebar, and checks it shows `shows` in place of
/// the zoom.
fn opens(page: &str, shows: &str) -> DrivenApp<super::Spectra> {
    let mut app = drive(&settle());
    then_click(&mut app, page, 4);
    shot(&app, page);
    let root = app.root().expect("mounted");
    assert!(
        find(app.store(), root, shows).is_some(),
        "{page} shows {shows}"
    );
    assert!(
        find(app.store(), root, "Zoomable world").is_none(),
        "{page} replaced the zoom"
    );
    app
}

#[test]
fn the_shader_page_opens() {
    opens("Shader art", "Toxic grove");
}

#[test]
fn the_glass_page_opens() {
    let app = opens("Glass & light", "Frosted glass");
    for pane in [
        "Liquid glass",
        "Acrylic",
        "Layered shadows",
        "Neon",
        "Rounded clip",
    ] {
        assert!(
            find(app.store(), app.root().unwrap(), pane).is_some(),
            "{pane}"
        );
    }
}

#[test]
fn the_type_page_opens_and_its_words_move() {
    let mut app = opens("Typography", "Typography");
    let root = app.root().unwrap();
    for part in ["Letter ring", "Glyph", "Scripts", "In motion"] {
        assert!(find(app.store(), root, part).is_some(), "{part}");
    }
    // The ring turns and the glyph breathes on their own, and each beat
    // swings the words into their other pose.
    let turned = |store: &NodeStore, id: NodeId| {
        let t = store.world_transform(id);
        (t.b.atan2(t.a), (t.a * t.a + t.b * t.b).sqrt())
    };
    let ring = find(app.store(), root, "Letter ring").unwrap();
    let glyph = find(app.store(), root, "Glyph").unwrap();
    let (ring_then, _) = turned(app.store(), ring);
    let (_, glyph_then) = turned(app.store(), glyph);
    run_on(&mut app, frames(170));
    let later = &app;
    shot(later, "Typography later");
    let (store, root2) = (later.store(), later.root().unwrap());
    let ring2 = find(store, root2, "Letter ring").unwrap();
    let glyph2 = find(store, root2, "Glyph").unwrap();
    let (ring_now, _) = turned(store, ring2);
    assert!(
        (ring_now - ring_then).abs() > 0.2,
        "the ring turns: {ring_then} to {ring_now}"
    );
    let (_, glyph_now) = turned(store, glyph2);
    assert!(
        (glyph_now - glyph_then).abs() > 0.02,
        "the glyph breathes: {glyph_then} to {glyph_now}"
    );
    let words = find(store, root2, "In motion").unwrap();
    // The beats swing them one way and back on a spring: somewhere off rest.
    let (swing, size) = turned(store, words);
    assert!(
        swing.abs() + (size - 1.0).abs() > 0.01,
        "the words swing: {swing} turned, {size} scaled"
    );
}

/// How many pixels of the frame are bright and colored.
fn lit(app: &DrivenApp<super::Spectra>) -> usize {
    let (_, _, bgra) = app.pixels().expect("a surface");
    bgra.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| {
            let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
            hi > 120 && hi - lo > 40
        })
        .count()
}

#[test]
fn the_swarm_moves_and_reports_its_frame_rate_both_ways() {
    let mut app = drive(&settle());
    then_click(&mut app, "Stress", 40);
    shot(&app, "stress-rebuilt");
    let rate = label_text(&app, "Frame rate");
    let fps: f32 = rate.parse().unwrap_or_else(|_| panic!("a rate: {rate:?}"));
    assert!(fps > 30.0, "{fps} frames a second");
    assert!(lit(&app) > 5_000, "the shapes draw");

    // A frame later, the shapes have moved.
    let before = app.pixels();
    run_on(&mut app, frames(1));
    assert_ne!(before, app.pixels(), "rebuilt shapes move");
    let rebuilt = app.recompute();

    then_click(&mut app, "Spun by place", 8);
    shot(&app, "stress-spun");
    assert!(lit(&app) > 5_000, "the rings draw");
    assert!(
        rebuilt.painted >= 10_000,
        "a rebuilt frame paints every shape: {rebuilt:?}"
    );
    // A text the worker answers late lays its line out again in the frame it
    // lands; the turning is read off a frame none lands in.
    let mut frame = || {
        let before = app.pixels();
        run_on(&mut app, frames(1));
        (before != app.pixels(), app.recompute())
    };
    let (moved, turned) = (0..30)
        .map(|_| frame())
        .find(|(_, turned)| turned.laid_out == 0)
        .expect("a turning frame lays nothing out");
    assert!(moved, "the rings turn");
    assert!(
        turned.painted < 100,
        "a turning frame moves places, not shapes: {turned:?}"
    );
}

/// The value of parameter `name` of the brush the node labelled `label`
/// paints with.
fn brush_param(app: &DrivenApp<super::Spectra>, label: &str, name: &str) -> f32 {
    let store = app.store();
    let node = find(store, app.root().expect("mounted"), label).expect("shown");
    let Some(viso::ui::Content::Shader {
        program, params, ..
    }) = store.content_payload(node)
    else {
        panic!("`{label}` paints with a brush");
    };
    let layout = &store.shaders().get(*program).expect("loaded").layout;
    let at = layout.params[layout.param(name).expect("a parameter")].offset as usize;
    f32::from_le_bytes(params[at..at + 4].try_into().unwrap())
}

#[test]
fn a_slider_turns_its_brush_parameter() {
    let mut app = drive(&settle());
    then_click(&mut app, "Shader art", 2);
    assert_eq!(brush_param(&app, "Toxic grove", "spores"), 28.0);
    // Pressed at the far end of its track, the spores slider reaches 48.
    let store = app.store();
    let root = app.root().unwrap();
    let slider = find_slider(store, root, "Spores").expect("a spores slider");
    let r = store.world(slider);
    let plasma = center_of(&app, "Plasma");
    let mut events = press((r.x + r.w - 1.0, r.y + r.h * 0.5));
    events.extend(frames(1));
    run_on(&mut app, events);
    let spores = brush_param(&app, "Toxic grove", "spores");
    assert!(spores > 46.0, "the slider moved the brush to {spores}");

    // Another brush, its own knobs.
    let mut events = press(plasma);
    events.extend(frames(3));
    run_on(&mut app, events);
    assert_eq!(brush_param(&app, "Plasma", "scale"), 6.0);
    let store = app.store();
    let slider = find_slider(store, app.root().unwrap(), "Scale").expect("a scale slider");
    let r = store.world(slider);
    let mut events = press((r.x + r.w * 0.8, r.y + r.h * 0.5));
    events.extend(frames(1));
    run_on(&mut app, events);
    let scale = brush_param(&app, "Plasma", "scale");
    assert!(
        (12.0..18.0).contains(&scale),
        "the slider moved the brush to {scale}"
    );
}
