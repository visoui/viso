//! An app chooses the scheme it draws in, from Rust or from a view: a
//! chosen dark scheme paints with the dark palette and holds against a light
//! system, `env.color_scheme` reads it, and following the system again
//! returns to whatever the system reports. A text shaped again after a swap
//! draws in the palette it is shaped in.
#![cfg(feature = "headless")]

use std::cell::Cell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    Appearance, ColorScheme as SystemScheme, Modifiers as RawModifiers,
    PointerButtons as RawButtons, PointerPhase as RawPhase, RawEvent, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::adaptive::ColorScheme;
use viso::ui::{
    ColorToken, Content, FlexStyle, NodeId, NodeStore, Palette, Sizing, StateId, StateValue,
};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    import viso::appearance;

    Switch {
        state seen = 0;
        view {
            Column {
                width: 200dp;
                height: 120dp;
                Text { width: 200dp; height: 40dp; on click { appearance::prefer_dark(); } }
                Text { width: 200dp; height: 40dp; on click { appearance::follow_system(); } }
                Text {
                    width: 200dp;
                    height: 40dp;
                    on click { seen = if env.color_scheme == ColorScheme::dark { 2 } else { 1 }; }
                }
            }
        }
    }
}

viso::component! {
    Words {
        view {
            Text("A run long enough to wrap again when the window narrows under it") { width: fill; soft_wrap: true; }
        }
    }
}

thread_local! {
    static SEEN: Cell<Option<StateId>> = const { Cell::new(None) };
}

/// A view of three strips, and links that choose the scheme from Rust:
/// `app://dark`, `app://light`, `app://system`.
struct Board;

impl Application for Board {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!("../text/tests/fixtures"));
        Board
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: viso::ui::Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                let (Switch { seen }, _) = Switch::build(cx);
                SEEN.with(|cell| cell.set(Some(seen)));
                Words::build(cx);
            },
        );
    }

    fn on_open_url(&mut self, cx: &mut viso::ui::EventCx<'_>, url: &str) {
        cx.set_color_scheme(match url {
            "app://dark" => Some(ColorScheme::Dark),
            "app://light" => Some(ColorScheme::Light),
            _ => None,
        });
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn system(color_scheme: SystemScheme) -> RawEvent {
    RawEvent::AppearanceChanged(Appearance {
        color_scheme,
        ..Appearance::default()
    })
}

fn link(url: &str) -> [RawEvent; 3] {
    [RawEvent::OpenUrl { url: url.into() }, redraw(), redraw()]
}

fn click(y: f64) -> [RawEvent; 4] {
    let mouse = |phase, buttons| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            20.0,
            y,
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    [
        mouse(RawPhase::Down, RawButtons::PRIMARY),
        mouse(RawPhase::Up, RawButtons::NONE),
        redraw(),
        redraw(),
    ]
}

fn run(script: Vec<RawEvent>) -> DrivenApp<Board> {
    let mut all = vec![redraw(), redraw()];
    all.extend(script);
    all.extend([redraw(), redraw()]);
    drive_scripted::<Board>(all, STEP)
}

fn scheme(app: &DrivenApp<Board>) -> ColorScheme {
    app.states().env().environment().color_scheme
}

#[test]
fn a_scheme_chosen_from_rust_holds_against_the_system_until_it_follows_again() {
    let app = run([
        vec![system(SystemScheme::Light)],
        link("app://dark").to_vec(),
    ]
    .concat());
    assert_eq!(*app.store().palette(), Palette::dark());
    assert_eq!(scheme(&app), ColorScheme::Dark);

    let app = run([
        vec![system(SystemScheme::Light)],
        link("app://dark").to_vec(),
        vec![system(SystemScheme::Light), redraw()],
    ]
    .concat());
    assert_eq!(
        *app.store().palette(),
        Palette::dark(),
        "a light system keeps dark"
    );

    let app = run([
        vec![system(SystemScheme::Dark)],
        link("app://light").to_vec(),
        vec![system(SystemScheme::Dark), redraw()],
    ]
    .concat());
    assert_eq!(
        *app.store().palette(),
        Palette::light(),
        "a dark system keeps light"
    );
    assert_eq!(scheme(&app), ColorScheme::Light);

    let app = run([
        vec![system(SystemScheme::Light)],
        link("app://dark").to_vec(),
        link("app://system").to_vec(),
    ]
    .concat());
    assert_eq!(
        *app.store().palette(),
        Palette::light(),
        "following a light system"
    );

    let app = run([
        vec![system(SystemScheme::Light)],
        link("app://dark").to_vec(),
        link("app://system").to_vec(),
        vec![system(SystemScheme::Dark), redraw()],
    ]
    .concat());
    assert_eq!(
        *app.store().palette(),
        Palette::dark(),
        "following a dark system"
    );
    assert_eq!(scheme(&app), ColorScheme::Dark);
}

fn seen(script: Vec<RawEvent>) -> (DrivenApp<Board>, Option<StateValue>) {
    let app = run(script);
    let id = SEEN.with(Cell::get).expect("built");
    let seen = app.states().get(id);
    (app, seen)
}

#[test]
fn a_view_prefers_dark_reads_it_and_follows_the_system_again() {
    let mut script = vec![system(SystemScheme::Light)];
    script.extend(click(100.0));
    let (app, got) = seen(script);
    assert_eq!(
        got,
        Some(StateValue::Int(1)),
        "env.color_scheme reads light"
    );
    assert_eq!(*app.store().palette(), Palette::light());

    let mut script = vec![system(SystemScheme::Light)];
    script.extend(click(20.0));
    script.extend(click(100.0));
    let (app, got) = seen(script);
    assert_eq!(
        got,
        Some(StateValue::Int(2)),
        "env.color_scheme reads the chosen dark"
    );
    assert_eq!(*app.store().palette(), Palette::dark());

    let mut script = vec![system(SystemScheme::Light)];
    script.extend(click(20.0));
    script.extend(click(60.0));
    script.extend(click(100.0));
    let (app, got) = seen(script);
    assert_eq!(
        got,
        Some(StateValue::Int(1)),
        "following the light system again"
    );
    assert_eq!(*app.store().palette(), Palette::light());
}

/// The color the shown text under `id` draws in.
fn ink(store: &NodeStore, id: NodeId) -> Option<viso::ui::Rgba> {
    if let Some(Content::Text { color, natural, .. }) = store.content_payload(id)
        && natural.x > 0.0
    {
        return Some(*color);
    }
    let kids: Vec<_> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| ink(store, kid))
}

#[test]
fn a_text_wrapped_again_after_a_swap_draws_in_the_new_palette() {
    let mut script = vec![system(SystemScheme::Light)];
    script.extend(link("app://dark"));
    script.extend([
        RawEvent::Resized {
            window: WIN,
            width: 220,
            height: 600,
        },
        redraw(),
        redraw(),
    ]);
    let app = run(script);
    let store = app.store();
    assert_eq!(*store.palette(), Palette::dark());
    assert_eq!(
        ink(store, app.root().expect("mounted")),
        Some(Palette::dark().get(ColorToken::Foreground))
    );
}
