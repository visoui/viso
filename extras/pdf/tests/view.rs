//! The viewer over a document the writer made: four A5 pages of lines, the
//! first two shown, drawn as their goldens hold, and their text selected by
//! dragging across lines and pages, by a double click and by the keys.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode, Modifiers as RawModifiers, PointerButtons as RawButtons, PointerPhase as RawPhase,
    RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::Component;
use viso_image::snapshot::{Image, compare};
use viso_pdf::read::Document;
use viso_pdf::{PdfHandle, PdfZoom, pdf_view};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    /// The text selected, as each change told it.
    static SELECTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct Viewer;

impl Application for Viewer {
    fn new(_cx: &mut AppCx) -> Self {
        Viewer
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (320.0, 600.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let bytes = include_bytes!("fixtures/report.pdf").to_vec();
        let doc = Arc::new(Document::parse(bytes).expect("the fixture parses"));
        let handle: PdfHandle = cx.handle();
        pdf_view(doc)
            .zoom(PdfZoom::Scale(0.5))
            .handle(handle)
            .on_selection(move |ev, _| {
                let text = handle.selected_text(ev);
                SELECTED.with(|s| s.borrow_mut().push(text));
            })
            .build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f64, y: f64, phase: RawPhase, buttons: RawButtons) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        x,
        y,
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

/// A drag from `from` to `to` in steps, a frame after each.
fn drag(from: (f64, f64), to: (f64, f64)) -> Vec<RawEvent> {
    let mut out = vec![
        mouse(from.0, from.1, RawPhase::Down, RawButtons::PRIMARY),
        redraw(),
    ];
    for k in 1..=4 {
        let t = f64::from(k) / 4.0;
        let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        out.push(mouse(x, y, RawPhase::Moved, RawButtons::PRIMARY));
        out.push(redraw());
    }
    out.push(mouse(to.0, to.1, RawPhase::Up, RawButtons::NONE));
    out.push(redraw());
    out
}

/// One run at a time: a headless build reads pages inline, in a frame's
/// share of time, from a queue every test's thread draws from.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn run(script: Vec<RawEvent>) -> (DrivenApp<Viewer>, Vec<String>) {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    SELECTED.with(|s| s.borrow_mut().clear());
    let mut all = vec![redraw(), redraw(), redraw()];
    all.extend(script);
    all.extend(std::iter::repeat_n(redraw(), 10));
    let app = drive_scripted::<Viewer>(all, STEP);
    (app, SELECTED.with(|s| s.borrow().clone()))
}

/// Holds what `app` draws to the golden `name`, or blesses it with `BLESS`.
fn hold(app: &DrivenApp<Viewer>, name: &str) {
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    let image = Image::from_bgra8(w, h, &bgra);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.png"));
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&path, image.to_png()).unwrap();
        eprintln!("blessed golden: {}", path.display());
        return;
    }
    let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
        .expect("the golden decodes");
    let comparison = compare(&golden, &image, 0.0);
    assert!(
        comparison.same_size && comparison.differing == 0,
        "{name} departs from its golden: {comparison:?}"
    );
}

// At half the actual size a point is two thirds of a pixel: an A5 page is
// 280 wide and 397 high, centered with 16 above it, its text 24 in, under
// the report's card of 80 px.
const LEFT: f64 = 20.0 + 24.0;
const TOP: f64 = 16.0 + 24.0 + 80.0 * 0.75 * 2.0 / 3.0;
/// A line of the report, 19 px of the paged capture, in pixels here.
const LINE: f64 = 19.0 * 0.75 * 2.0 / 3.0;

#[test]
fn the_pages_draw_as_their_golden() {
    let (app, selected) = run(Vec::new());
    assert!(selected.is_empty());
    hold(&app, "pdf_view_pages");
}

#[test]
fn a_drag_selects_the_lines_it_crosses() {
    let from = (LEFT - 4.0, TOP + LINE * 0.5);
    let to = (LEFT + 60.0, TOP + LINE * 2.5);
    let (app, selected) = run(drag(from, to));
    let last = selected.last().expect("the drag selected");
    assert_eq!(
        last,
        "Line 0 of the report\nLine 1 of the report\nLine 2 of the re"
    );
    hold(&app, "pdf_view_selected");
}

#[test]
fn a_drag_selects_across_pages() {
    // Into the second page's first lines.
    let page2 = 16.0 + 397.0 + 16.0 + 24.0;
    let from = (LEFT + 120.0, TOP + LINE * 30.5);
    let to = (LEFT + 30.0, page2 + LINE * 1.5);
    let (_app, selected) = run(drag(from, to));
    // The first page's last line and footer, then the second's first
    // lines: those its top margin clips away are none of its text.
    let last = selected.last().expect("the drag selected");
    assert_eq!(
        last,
        "Line 32 of the report\nPage 1 of 4\nLine 33 of the report\nLine 34"
    );
}

#[test]
fn a_double_click_selects_a_word_and_the_keys_select_all() {
    let at = (LEFT + 8.0, TOP + LINE * 0.5);
    let mut script = vec![
        mouse(at.0, at.1, RawPhase::Down, RawButtons::PRIMARY),
        mouse(at.0, at.1, RawPhase::Up, RawButtons::NONE),
        mouse(at.0, at.1, RawPhase::Down, RawButtons::PRIMARY),
        mouse(at.0, at.1, RawPhase::Up, RawButtons::NONE),
        redraw(),
    ];
    let primary = RawModifiers {
        logo: cfg!(target_vendor = "apple"),
        control: !cfg!(target_vendor = "apple"),
        ..RawModifiers::default()
    };
    for pressed in [true, false] {
        script.push(RawEvent::Key(RawKey {
            window: WIN,
            code: KeyCode::A,
            logical: KeyCode::A.us_char(),
            pressed,
            repeat: false,
            modifiers: primary,
        }));
    }
    script.push(redraw());
    let (_app, selected) = run(script);
    assert_eq!(
        selected.first().map(String::as_str),
        Some("Line"),
        "{selected:?}"
    );
    // Every line once, each page's footer after its lines.
    let all = selected.last().unwrap();
    assert!(all.starts_with("Line 0 of the report\n"), "{all:?}");
    assert!(all.ends_with("\nAfter the break\nPage 4 of 4"), "{all:?}");
    for n in 0..90 {
        let line = format!("Line {n} of the report\n");
        assert_eq!(all.matches(&line).count(), 1, "{line:?} once");
    }
    assert_eq!(all.matches("Page ").count(), 4, "every page's footer");
}
