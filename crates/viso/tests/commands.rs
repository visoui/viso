//! Commands driven through the facade: a bound shortcut runs its command
//! from anywhere in the window, a rebound one runs the user's, and the
//! palette opens on its own shortcut, lists every command, narrows them as
//! the query is typed (held to a golden), and runs the highlighted one on
//! Enter or the clicked one, Escape closing it with nothing run.
#![cfg(feature = "headless")]

use std::cell::{Cell, RefCell};
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted, golden};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{BoxStyle, ColorToken, FlexStyle, Role, Sizing};
use viso::widgets::{
    CommandPaletteHandle, Commands, Shortcut, command, command_keys, command_palette,
};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static RAN: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    static PALETTE: Cell<Option<CommandPaletteHandle>> = const { Cell::new(None) };
    /// Shortcuts the user bound before the app builds: `(command, key)`.
    static REBOUND: RefCell<Vec<(&'static str, Shortcut)>> = const { RefCell::new(Vec::new()) };
}

struct CommandApp;

impl Application for CommandApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        RAN.with(|r| r.borrow_mut().clear());
        CommandApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (560.0, 400.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let palette: CommandPaletteHandle = cx.handle();
        PALETTE.with(|p| p.set(Some(palette)));
        let commands = Commands::new();
        let ran =
            |name: &'static str| move |_: &mut EventCx<'_>| RAN.with(|r| r.borrow_mut().push(name));
        commands.add(
            command("file.save", "Save")
                .category("File")
                .shortcut(Shortcut::primary(viso::ui::Key::S))
                .on_run(ran("save")),
        );
        commands.add(
            command("file.save_all", "Save All")
                .category("File")
                .on_run(ran("save all")),
        );
        commands.add(
            command("view.zoom", "Zoom In")
                .category("View")
                .shortcut(Shortcut::primary(viso::ui::Key::Equal))
                .on_run(ran("zoom")),
        );
        commands.add(
            command("view.palette", "Show All Commands")
                .category("View")
                .shortcut(Shortcut::new(
                    viso::ui::Key::F1,
                    viso::ui::Modifiers::default(),
                ))
                .on_run(move |ev| palette.open(ev)),
        );
        REBOUND.with(|r| {
            for &(id, key) in r.borrow().iter() {
                commands.rebind(id, [key]);
            }
        });
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                style: BoxStyle::solid(ColorToken::Background.rgba()),
                ..FlexStyle::default()
            },
            |cx| {
                command_keys(&commands).build(cx);
                command_palette(&commands).handle(palette).build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn primary() -> RawModifiers {
    let apple = viso::platform::primary_is_logo();
    RawModifiers {
        logo: apple,
        control: !apple,
        ..RawModifiers::default()
    }
}

fn key_with(code: Key, modifiers: RawModifiers) -> Vec<RawEvent> {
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

fn key(code: Key) -> Vec<RawEvent> {
    key_with(code, RawModifiers::default())
}

fn open_palette() -> Vec<RawEvent> {
    key(Key::F1)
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

fn click(x: f64, y: f64) -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            x,
            y,
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    vec![
        at(RawButtons::PRIMARY, RawPhase::Down),
        at(RawButtons::NONE, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

fn drive(steps: &[Vec<RawEvent>]) -> (DrivenApp<CommandApp>, Vec<&'static str>) {
    let mut script = vec![redraw(), redraw()];
    script.extend(steps.iter().flatten().cloned());
    script.extend([redraw(), redraw()]);
    let app = drive_scripted::<CommandApp>(script, STEP);
    (app, RAN.with(|r| r.borrow().clone()))
}

fn palette() -> CommandPaletteHandle {
    PALETTE.with(|p| p.get()).expect("built")
}

fn listed(app: &DrivenApp<CommandApp>) -> Vec<String> {
    palette()
        .listed(app.states())
        .iter()
        .map(|id| id.to_string())
        .collect()
}

#[test]
fn a_bound_shortcut_runs_its_command_and_a_rebound_one_the_users() {
    REBOUND.with(|r| r.borrow_mut().clear());
    let (_, ran) = drive(&[key_with(Key::S, primary()), key_with(Key::Equal, primary())]);
    assert_eq!(ran, ["save", "zoom"]);
    let (_, ran) = drive(&[key(Key::S)]);
    assert!(ran.is_empty(), "a bare key is not the shortcut");

    REBOUND.with(|r| {
        r.borrow_mut()
            .push(("file.save_all", Shortcut::primary(viso::ui::Key::S)))
    });
    let (_, ran) = drive(&[key_with(Key::S, primary())]);
    REBOUND.with(|r| r.borrow_mut().clear());
    assert_eq!(ran, ["save all"], "the user's binding wins the conflict");
}

#[test]
fn the_palette_narrows_as_the_query_is_typed_and_enter_runs_the_highlight() {
    let (app, ran) = drive(&[open_palette()]);
    assert!(ran.is_empty());
    assert!(palette().is_open(app.states()));
    assert_eq!(
        listed(&app),
        ["file.save", "file.save_all", "view.zoom", "view.palette"]
    );
    let focused = app.store().focused().expect("the field has the focus");
    assert_eq!(
        app.store().semantics(focused).map(|s| s.role),
        Some(Role::SearchField)
    );

    let (app, _) = drive(&[open_palette(), typed("sa")]);
    assert_eq!(listed(&app), ["file.save", "file.save_all", "view.palette"]);
    assert_eq!(palette().highlighted(app.states()), Some(0));
    // Rows whose shortcuts spell the same on every system, for the golden.
    let (app, _) = drive(&[open_palette(), typed("al")]);
    assert_eq!(listed(&app), ["file.save_all", "view.palette"]);
    assert_eq!(palette().highlighted(app.states()), Some(0));
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "command_palette"),
        w,
        h,
        &bgra,
        2,
    );

    let (app, ran) = drive(&[open_palette(), typed("sa"), key(Key::Down), key(Key::Enter)]);
    assert_eq!(ran, ["save all"]);
    assert!(!palette().is_open(app.states()));

    // Run lately, it heads the list the next time the palette opens.
    let (app, _) = drive(&[
        open_palette(),
        typed("zoom"),
        key(Key::Enter),
        open_palette(),
    ]);
    assert_eq!(listed(&app)[0], "view.zoom");
}

#[test]
fn a_click_runs_a_row_and_escape_runs_nothing() {
    let (app, _) = drive(&[open_palette(), typed("save")]);
    let rows: Vec<_> = {
        let store = app.store();
        let mut stack = vec![app.root().unwrap()];
        let mut out = Vec::new();
        while let Some(id) = stack.pop() {
            if store
                .semantics(id)
                .is_some_and(|s| s.role == Role::ListOption)
                && !store.hidden(id)
            {
                out.push(store.bounds(id));
            }
            stack.extend(store.arena().children(id));
        }
        out.sort_by(|a, b| a.y.total_cmp(&b.y));
        out
    };
    assert_eq!(rows.len(), 2, "File: Save and File: Save All");
    let second = rows[1];
    let (x, y) = (
        f64::from(second.x + 20.0),
        f64::from(second.y + second.h * 0.5),
    );
    let (app, ran) = drive(&[open_palette(), typed("save"), click(x, y)]);
    assert_eq!(ran, ["save all"]);
    assert!(!palette().is_open(app.states()));

    let (app, ran) = drive(&[open_palette(), typed("save"), key(Key::Escape)]);
    assert!(ran.is_empty());
    assert!(!palette().is_open(app.states()));
}
