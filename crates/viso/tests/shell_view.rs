//! A `.vs` view titles its window, badges the app's icon and offers the
//! shortcuts beside it through `viso::shell`, and hears a pick as
//! `on app_shortcut(e)`, after the app's own handler.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::drive_accessible;
use viso::platform::RawEvent;
use viso::prelude::*;
use viso::shell::AppBadge;

const STEP: Duration = Duration::from_millis(16);

struct App;

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("fixtures/shell.vs")(cx);
    }
}

#[test]
fn a_view_titles_its_window_badges_the_icon_and_hears_its_shortcuts() {
    let mut app = drive_accessible::<App>(STEP);
    let shortcuts = cfg!(feature = "app-shortcuts");
    assert!(
        app.says(&format!("badge true shortcuts {shortcuts}")),
        "{:?}",
        app.published()
    );

    assert!(app.click("Offer"));
    app.step([], 4);
    assert_eq!(app.badge(), Some(&AppBadge::Count(2)));
    let offered: Vec<_> = app
        .app_shortcuts()
        .iter()
        .map(|s| (s.id.as_str(), s.title.as_str(), s.subtitle.as_deref()))
        .collect();
    if shortcuts {
        assert_eq!(
            offered,
            [
                ("compose", "New message", None),
                ("inbox", "Inbox", Some("3 unread"))
            ]
        );
    } else {
        assert!(offered.is_empty(), "{offered:?}");
    }

    assert!(app.click("Label"));
    app.step([], 4);
    assert_eq!(app.badge(), Some(&AppBadge::Label("new".into())));
    assert!(app.click("Clear"));
    app.step([], 4);
    assert_eq!(app.badge(), None);

    assert_eq!(app.window_title(), None);
    app.step(
        [RawEvent::AppShortcut {
            id: "inbox".to_owned(),
        }],
        4,
    );
    assert!(app.says("picked inbox"), "{:?}", app.published());
    assert_eq!(app.window_title(), Some("Picked inbox"));
}
