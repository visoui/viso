//! The shortcuts the app offers beside its icon reach the platform as the
//! app sets them, those with ids no shortcut can have left out; a pick
//! reaches `Application::on_app_shortcut`, in order with the links, and one
//! that starts the app waits for its window.

#![cfg(feature = "app-shortcuts")]

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::drive_scripted;
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::shell::{self, AppShortcut};
use viso::ui::{BoxStyle, EventCx, Sizing};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static PICKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct Mail;

impl Application for Mail {
    fn new(_cx: &mut AppCx) -> Self {
        shell::set_app_shortcuts(vec![
            AppShortcut::new("compose", "New message"),
            AppShortcut::new("inbox", "Inbox").subtitle("3 unread"),
            AppShortcut::new("no spaces", "Left out"),
        ]);
        Mail
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.leaf(LeafStyle {
            size: Sizing::fill(),
            style: BoxStyle::NONE,
        });
    }

    fn on_open_url(&mut self, _cx: &mut EventCx<'_>, url: &str) {
        PICKED.with(|p| p.borrow_mut().push(url.to_owned()));
    }

    fn on_app_shortcut(&mut self, _cx: &mut EventCx<'_>, id: &str) {
        PICKED.with(|p| p.borrow_mut().push(format!("shortcut {id}")));
    }
}

fn shortcut(id: &str) -> RawEvent {
    RawEvent::AppShortcut { id: id.to_owned() }
}

#[test]
fn the_shortcuts_offered_and_picked_reach_the_platform_and_the_app() {
    PICKED.with(|p| p.borrow_mut().clear());
    let redraw = || RawEvent::RedrawRequested { window: WIN };
    let app = drive_scripted::<Mail>(
        vec![
            // The pick that started the app, before its window.
            shortcut("compose"),
            redraw(),
            RawEvent::OpenUrl {
                url: "mail://message/9".to_owned(),
            },
            shortcut("inbox"),
            redraw(),
        ],
        STEP,
    );
    assert_eq!(
        PICKED.with(|p| p.borrow().clone()),
        ["shortcut compose", "mail://message/9", "shortcut inbox"]
    );
    let offered: Vec<_> = app
        .app_shortcuts()
        .iter()
        .map(|s| (s.id.as_str(), s.title.as_str(), s.subtitle.as_deref()))
        .collect();
    assert_eq!(
        offered,
        [
            ("compose", "New message", None),
            ("inbox", "Inbox", Some("3 unread"))
        ]
    );
}

#[test]
fn a_shortcut_s_id_is_what_a_command_line_carries() {
    assert!(AppShortcut::is_id("compose-2"));
    assert!(!AppShortcut::is_id(""));
    assert!(!AppShortcut::is_id("a b"));
    assert!(!AppShortcut::is_id("a=b"));
    assert!(!AppShortcut::is_id(&"x".repeat(65)));
}
