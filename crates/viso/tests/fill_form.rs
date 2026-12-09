//! A form as the system's fill service sees it, where it sees a whole one:
//! every field that asks to be filled, top to bottom, with its hint, its
//! box, the focus and its text; a fill puts its texts in the fields it
//! names at once, each as the user's edit.

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::drive_scripted_with_caps;
use viso::platform::{
    FilledField, Modifiers as RawModifiers, PlatformCaps, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{Autofill, Axis, FlexStyle, Sizing};
use viso::widgets::text_input;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    /// What each field reported through `on_change`, by its label.
    static CHANGES: RefCell<Vec<(&'static str, String)>> = const { RefCell::new(Vec::new()) };
}

/// A login: a name, a password and a note that asks for nothing.
struct Login;

impl Application for Login {
    fn new(_cx: &mut AppCx) -> Self {
        Login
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
                axis: Axis::Column,
                size: Sizing::fill(),
                ..FlexStyle::default()
            },
            |cx| {
                let field = |label: &'static str| {
                    text_input(label)
                        .size(Sizing::fixed(160.0, 30.0))
                        .on_change(move |_ev, text| {
                            CHANGES.with(|c| c.borrow_mut().push((label, text.to_owned())))
                        })
                };
                field("Note").value("hi").build(cx);
                field("Name").autofill(Autofill::Username).build(cx);
                field("Password").secure(true).build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click(x: f64, y: f64) -> [RawEvent; 2] {
    let mouse = |phase, buttons| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            x,
            y,
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    [
        mouse(RawPhase::Down, RawButtons::PRIMARY),
        mouse(RawPhase::Up, RawButtons::NONE),
    ]
}

fn form_host() -> PlatformCaps {
    PlatformCaps {
        fill_form: true,
        ..PlatformCaps::MOBILE
    }
}

#[test]
fn one_fill_completes_the_fields_of_a_form() {
    CHANGES.with(|c| c.borrow_mut().clear());
    let mut app = drive_scripted_with_caps::<Login>(vec![redraw(), redraw()], STEP, form_host());

    // The note asks for nothing; the name and the password, top to bottom.
    let form = app.fill_form().to_vec();
    let [name, password] = &form[..] else {
        panic!("two fields, not {form:?}")
    };
    assert_eq!((name.autofill, name.secure), (Autofill::Username, false));
    assert_eq!(
        (password.autofill, password.secure),
        (Autofill::Password, true),
        "a secure field holds a password"
    );
    assert!(name.area.y < password.area.y);
    assert_eq!((name.area.width, name.area.height), (160.0, 30.0));
    assert!(!name.focused && !password.focused);

    // The focus on the name, as the service hears when it offers a login.
    let at = name.area;
    app.step(click(at.x + 10.0, at.y + 10.0), 0);
    app.step([redraw()], 0);
    assert!(app.fill_form()[0].focused && !app.fill_form()[1].focused);

    // A login picked fills both, and a field it does not know of is left.
    app.step(
        [
            RawEvent::Autofill {
                window: WIN,
                fills: vec![
                    FilledField {
                        id: name.id,
                        text: "ada".into(),
                    },
                    FilledField {
                        id: password.id,
                        text: "correct horse".into(),
                    },
                    FilledField {
                        id: u64::MAX,
                        text: "nobody".into(),
                    },
                ],
            },
            redraw(),
        ],
        0,
    );
    let changes = CHANGES.with(|c| c.borrow().clone());
    assert_eq!(
        changes,
        [
            ("Name", "ada".to_owned()),
            ("Password", "correct horse".to_owned())
        ]
    );
    assert_eq!(
        app.focused_text(),
        Some("ada"),
        "the focus stays where it was"
    );
    // The service sees what they now hold, to save.
    let texts: Vec<&str> = app.fill_form().iter().map(|f| f.text.as_str()).collect();
    assert_eq!(texts, ["ada", "correct horse"]);
}

#[test]
fn a_host_that_serves_the_focused_field_alone_is_shown_no_form() {
    let app =
        drive_scripted_with_caps::<Login>(vec![redraw(), redraw()], STEP, PlatformCaps::MOBILE);
    assert!(app.fill_form().is_empty());
}
