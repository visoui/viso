//! A terminal view driven through the facade's headless loop: it fits its
//! grid to its box and reports the size, a click focuses it, typed text and
//! keys go to `on_input` (here looped back as a shell's echo would), what
//! is fed back shows and reads to assistive technology, and the wheel
//! scrolls back through the lines that scrolled off.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawScroll, RawText, ScrollPhase,
    WindowId,
};
use viso::prelude::*;
use viso::ui::Sizing;
use viso_terminal::{TerminalHandle, terminal};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static SLOT: Cell<Option<TerminalHandle>> = const { Cell::new(None) };
    static SIZES: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
    static SENT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// A terminal 400 by 200 at the window's corner, echoing what is typed as
/// a shell's line discipline does.
struct TermApp;

impl Application for TermApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(
            &include_bytes!("../../../crates/text/tests/fixtures/DejaVuSans-subset.ttf")[..],
        );
        TermApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (480.0, 320.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let handle: TerminalHandle = cx.handle();
        SLOT.with(|s| s.set(Some(handle)));
        cx.flex(
            viso::ui::FlexStyle {
                size: Sizing::fill(),
                ..viso::ui::FlexStyle::default()
            },
            |cx| {
                terminal()
                    .size(Sizing::fixed(400.0, 200.0))
                    .scrollback(50)
                    .on_resize(|_, cols, rows| SIZES.with(|s| s.borrow_mut().push((cols, rows))))
                    .on_input(move |cx, bytes| {
                        SENT.with(|s| s.borrow_mut().extend_from_slice(bytes));
                        let mut echo = Vec::new();
                        for &b in bytes {
                            match b {
                                b'\r' => echo.extend_from_slice(b"\r\n"),
                                0x7f => echo.extend_from_slice(b"\x08 \x08"),
                                b => echo.push(b),
                            }
                        }
                        handle.feed(cx, &echo);
                    })
                    .handle(handle)
                    .build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f32, y: f32, buttons: RawButtons, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        f64::from(x),
        f64::from(y),
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

fn click(x: f32, y: f32) -> Vec<RawEvent> {
    vec![
        mouse(x, y, RawButtons::NONE, RawPhase::Moved),
        mouse(x, y, RawButtons::PRIMARY, RawPhase::Down),
        mouse(x, y, RawButtons::PRIMARY, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

fn key(code: Key) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers::default(),
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

fn typed(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Text(RawText {
            window: WIN,
            text: text.to_owned(),
        }),
        redraw(),
        redraw(),
    ]
}

fn wheel(x: f32, y: f32, dy: f32) -> Vec<RawEvent> {
    vec![
        mouse(x, y, RawButtons::NONE, RawPhase::Moved),
        RawEvent::Scroll(RawScroll {
            window: WIN,
            x: f64::from(x),
            y: f64::from(y),
            delta_x: 0.0,
            delta_y: f64::from(dy),
            modifiers: RawModifiers::default(),
            phase: ScrollPhase::None,
        }),
        redraw(),
        redraw(),
    ]
}

fn drag(x: f32, from: f32, to: f32) -> Vec<RawEvent> {
    let mut out = vec![
        mouse(x, from, RawButtons::NONE, RawPhase::Moved),
        mouse(x, from, RawButtons::PRIMARY, RawPhase::Down),
    ];
    for k in 1..=6 {
        let y = from + (to - from) * k as f32 / 6.0;
        out.push(mouse(x, y, RawButtons::PRIMARY, RawPhase::Moved));
        out.push(redraw());
    }
    out.push(mouse(x, to, RawButtons::PRIMARY, RawPhase::Up));
    out.extend([redraw(), redraw()]);
    out
}

fn run(steps: Vec<Vec<RawEvent>>) -> DrivenApp<TermApp> {
    SIZES.with(|s| s.borrow_mut().clear());
    SENT.with(|s| s.borrow_mut().clear());
    let mut script = vec![redraw(), redraw(), redraw()];
    for step in steps {
        script.extend(step);
    }
    script.push(redraw());
    drive_scripted::<TermApp>(script, STEP)
}

fn handle() -> TerminalHandle {
    SLOT.with(Cell::get).expect("built")
}

/// What the terminal's root reads as.
fn value(app: &DrivenApp<TermApp>) -> String {
    let root = app.root().unwrap();
    let root = app.store().arena().first_child(root).unwrap();
    app.store()
        .semantics(root)
        .and_then(|s| s.value.clone())
        .unwrap_or_default()
}

#[test]
fn it_fits_its_grid_to_its_box_and_says_so() {
    let app = run(vec![]);
    let (cols, rows) = handle().grid_size(app.states()).unwrap();
    // 400 by 200 less 4 of padding a side, in cells about 0.6 of 13 wide
    // and 16 tall.
    assert_eq!(rows, (192.0f32 / 16.0) as usize);
    assert!((40..=80).contains(&cols), "{cols} columns");
    assert_eq!(
        SIZES.with(|s| s.borrow().last().copied()),
        Some((cols, rows))
    );
}

#[test]
fn typed_text_and_keys_go_out_and_their_echo_shows() {
    let mut steps = vec![click(100.0, 100.0)];
    steps.push(typed("echo hi"));
    steps.push(key(Key::Enter));
    steps.push(typed("lx"));
    steps.push(key(Key::Backspace));
    steps.push(typed("s"));
    steps.push(key(Key::Up));
    let app = run(steps);
    assert_eq!(
        SENT.with(|s| s.borrow().clone()),
        b"echo hi\rlx\x7fs\x1b[A",
        "the letters as text, the keys as xterm sends them"
    );
    let screen = handle()
        .with_screen(app.states(), |s| (s.row_text(0), s.row_text(1)))
        .unwrap();
    assert_eq!(screen, ("echo hi".to_owned(), "ls".to_owned()));
    assert_eq!(value(&app), "echo hi\nls");
}

#[test]
fn the_wheel_scrolls_back_through_the_scrollback() {
    let mut steps = vec![click(100.0, 100.0)];
    for i in 0..20 {
        steps.push(typed(&format!("line {i}")));
        steps.push(key(Key::Enter));
    }
    // Up the wheel: back three lines' worth.
    steps.push(wheel(100.0, 100.0, -48.0));
    let app = run(steps);
    let back = handle().scrolled_lines(app.states());
    assert!(back > 2.5 && back <= 3.0, "scrolled back {back} lines");
    let rows = handle().grid_size(app.states()).unwrap().1;
    let shown = value(&app);
    let first = shown.lines().next().unwrap().to_owned();
    // 21 lines written (the last one empty), `rows` on screen.
    let top = 21 - rows as i32 - back.ceil() as i32;
    assert_eq!(first, format!("line {top}"), "{shown}");
}

#[test]
fn a_drag_moves_the_lines_with_the_pointer() {
    let mut steps = vec![click(100.0, 100.0)];
    for i in 0..30 {
        steps.push(typed(&format!("{i}")));
        steps.push(key(Key::Enter));
    }
    steps.push(drag(100.0, 60.0, 84.0));
    let app = run(steps);
    let back = handle().scrolled_lines(app.states());
    let lh = (13.0f32 * 1.25).round();
    assert!(
        (back - 24.0 / lh).abs() < 1e-3,
        "scrolled back {back} lines"
    );
}
