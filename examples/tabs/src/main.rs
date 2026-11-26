//! Tabs in the title bar, over a window the desktop shows through.
//!
//! The window draws its own chrome: its content fills it to the top, the
//! system's window buttons float over its corner, and the tab strip sits
//! beside them. Tabs open, close, pin, reorder by dragging and take a color
//! of their own; the strip's empty band drags the window and a double click
//! on it zooms it. The window is clear, and the page picks what shows behind
//! it as it runs: the desktop blurred, the desktop as it is, or nothing; over
//! that the window is a tint at an opacity the page sets. Every menu is the
//! app's own, drawn in `.vs`: on a tab, on the strip and on the page.
//!
//! The whole app is `app.vs`; the two title-bar pieces a view cannot make
//! yet, the room the window buttons take and the band that drags the
//! window, are Rust widgets of the `window` package beside it.

use viso::prelude::*;

struct Tabs;

impl Application for Tabs {
    fn new(cx: &mut AppCx) -> Self {
        // A face of its own, so its text draws the same on every host,
        // headless included.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Tabs
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Tabs".to_owned(),
            size: (1100.0, 720.0),
            // The app draws the title bar: no caption band of the framework's.
            chrome: WindowChrome::SelfDrawn,
            caption: false,
            // Opened over the blurred desktop; the page may show it as it
            // is, or not at all, later.
            material: viso::WindowMaterial::Blur,
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

fn main() {
    viso::run::<Tabs>();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use viso::__test_support::{DrivenApp, drive_scripted_frames};
    use viso::platform::{Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId};
    use viso::ui::{NodeId, NodeStore, Palette, Role};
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

    /// A press and release of `button` at `at`.
    fn click_with(at: (f32, f32), button: PointerButtons) -> Vec<RawEvent> {
        vec![
            mouse(at, PointerButtons::NONE, PointerPhase::Moved),
            mouse(at, button, PointerPhase::Down),
            redraw(),
            mouse(at, button, PointerPhase::Up),
            redraw(),
        ]
    }

    fn click(at: (f32, f32)) -> Vec<RawEvent> {
        click_with(at, PointerButtons::PRIMARY)
    }

    fn launch() -> DrivenApp<super::Tabs> {
        drive_scripted_frames::<super::Tabs>(vec![redraw()], STEP, 6)
    }

    fn run(app: &mut DrivenApp<super::Tabs>, events: Vec<RawEvent>) {
        app.step(events, 6);
    }

    /// Every shown node under `id` with `role`, and its label and box.
    fn collect(store: &NodeStore, id: NodeId, role: Role, out: &mut Vec<(String, NodeId)>) {
        if store.hidden(id) {
            return;
        }
        if let Some(s) = store.semantics(id)
            && s.role == role
        {
            out.push((s.label.clone().unwrap_or_default(), id));
        }
        let kids: Vec<_> = store.arena().children(id).collect();
        for kid in kids {
            collect(store, kid, role, out);
        }
    }

    /// The titles of the strip's tabs, left to right.
    fn titles(app: &DrivenApp<super::Tabs>) -> Vec<String> {
        let store = app.store();
        let mut tabs = Vec::new();
        collect(store, app.root().expect("mounted"), Role::Tab, &mut tabs);
        tabs.sort_by(|a, b| store.world(a.1).x.total_cmp(&store.world(b.1).x));
        tabs.into_iter().map(|(label, _)| label).collect()
    }

    /// The middle of the shown node with `role` labelled `label`.
    fn center(app: &DrivenApp<super::Tabs>, role: Role, label: &str) -> (f32, f32) {
        let store = app.store();
        let mut found = Vec::new();
        collect(store, app.root().expect("mounted"), role, &mut found);
        let (_, node) = found
            .into_iter()
            .find(|(l, _)| l == label)
            .unwrap_or_else(|| panic!("no {role:?} `{label}`"));
        let r = store.world(node);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    fn shows(app: &DrivenApp<super::Tabs>, role: Role, label: &str) -> bool {
        let mut found = Vec::new();
        collect(app.store(), app.root().expect("mounted"), role, &mut found);
        found.iter().any(|(l, _)| l == label)
    }

    const STARTER: [&str; 6] = [
        "Calendar",
        "Music",
        "Appearance",
        "Inbox",
        "Design review",
        "Release notes",
    ];

    #[test]
    fn the_strip_opens_with_its_pinned_tabs_first() {
        let app = launch();
        assert_eq!(titles(&app), STARTER);
    }

    #[test]
    fn the_new_tab_button_opens_one_at_the_end_and_shows_it() {
        let mut app = launch();
        let plus = center(&app, Role::Button, "New tab");
        run(&mut app, click(plus));
        let titles = titles(&app);
        assert_eq!(titles.len(), 7);
        assert_eq!(titles.last().map(String::as_str), Some("New Tab"));
        assert!(shows(&app, Role::Heading, "New Tab"), "the page shows it");
    }

    #[test]
    fn a_tab_closes_from_its_close_button_and_its_neighbor_shows() {
        let mut app = launch();
        // The shown tab, Appearance, has its close button out.
        let close = center(&app, Role::Button, "Close tab");
        run(&mut app, click(close));
        assert_eq!(
            titles(&app),
            [
                "Calendar",
                "Music",
                "Inbox",
                "Design review",
                "Release notes"
            ]
        );
        assert!(shows(&app, Role::Heading, "Inbox"));
    }

    #[test]
    fn a_tab_s_menu_pins_it() {
        let mut app = launch();
        let inbox = center(&app, Role::Tab, "Inbox");
        run(&mut app, click_with(inbox, PointerButtons::SECONDARY));
        assert!(
            shows(&app, Role::MenuItem, "Close other tabs"),
            "the tab's menu"
        );
        let pin = center(&app, Role::MenuItem, "Pin");
        run(&mut app, click(pin));
        assert!(!shows(&app, Role::MenuItem, "Pin"), "the menu closed");
        assert_eq!(
            titles(&app),
            [
                "Calendar",
                "Music",
                "Inbox",
                "Appearance",
                "Design review",
                "Release notes"
            ]
        );
    }

    #[test]
    fn a_tab_s_menu_closes_the_tabs_to_its_right() {
        let mut app = launch();
        let inbox = center(&app, Role::Tab, "Inbox");
        run(&mut app, click_with(inbox, PointerButtons::SECONDARY));
        let right = center(&app, Role::MenuItem, "Close tabs to the right");
        run(&mut app, click(right));
        assert_eq!(titles(&app), ["Calendar", "Music", "Appearance", "Inbox"]);
    }

    #[test]
    fn the_strip_s_menu_reopens_a_closed_tab_and_a_press_outside_closes_it() {
        let mut app = launch();
        let close = center(&app, Role::Button, "Close tab");
        run(&mut app, click(close));
        let plus = center(&app, Role::Button, "New tab");
        let empty = (plus.0 + 120.0, plus.1);
        run(&mut app, click_with(empty, PointerButtons::SECONDARY));
        assert!(
            shows(&app, Role::MenuItem, "Reopen closed tab"),
            "the strip's menu"
        );
        assert!(!shows(&app, Role::MenuItem, "Duplicate"), "not a tab's");
        let reopen = center(&app, Role::MenuItem, "Reopen closed tab");
        run(&mut app, click(reopen));
        assert_eq!(titles(&app).last().map(String::as_str), Some("Appearance"));

        run(&mut app, click_with(empty, PointerButtons::SECONDARY));
        run(&mut app, click((600.0, 600.0)));
        assert!(
            !shows(&app, Role::MenuItem, "New tab"),
            "a press outside closed it"
        );
    }

    #[test]
    fn a_tab_dragged_past_its_neighbor_trades_places_with_it() {
        let mut app = launch();
        let inbox = center(&app, Role::Tab, "Inbox");
        let design = center(&app, Role::Tab, "Design review");
        let step = design.0 - inbox.0;
        let mut drag = vec![
            mouse(inbox, PointerButtons::NONE, PointerPhase::Moved),
            mouse(inbox, PointerButtons::PRIMARY, PointerPhase::Down),
            redraw(),
        ];
        for i in 1..=8 {
            let x = inbox.0 + step * i as f32 / 8.0;
            drag.push(mouse(
                (x, inbox.1),
                PointerButtons::PRIMARY,
                PointerPhase::Moved,
            ));
            drag.push(redraw());
        }
        drag.push(mouse(
            (design.0, inbox.1),
            PointerButtons::PRIMARY,
            PointerPhase::Up,
        ));
        drag.push(redraw());
        run(&mut app, drag);
        assert_eq!(
            titles(&app),
            [
                "Calendar",
                "Music",
                "Appearance",
                "Design review",
                "Inbox",
                "Release notes"
            ]
        );
    }

    #[test]
    fn the_page_s_menu_turns_the_window_light() {
        let mut app = launch();
        assert_eq!(*app.store().palette(), Palette::dark(), "it opens dark");
        run(
            &mut app,
            click_with((640.0, 500.0), PointerButtons::SECONDARY),
        );
        let light = center(&app, Role::MenuItem, "Light appearance");
        run(&mut app, click(light));
        run(
            &mut app,
            click_with((640.0, 500.0), PointerButtons::SECONDARY),
        );
        assert!(shows(&app, Role::MenuItem, "Dark appearance"));
        assert_eq!(*app.store().palette(), Palette::light());
    }

    #[test]
    fn the_window_s_card_stops_blurring_the_desktop() {
        let mut app = launch();
        let page = (640.0, 500.0);
        run(&mut app, click_with(page, PointerButtons::SECONDARY));
        assert!(shows(&app, Role::MenuItem, "Stop blurring the desktop"));
        run(&mut app, click(page));
        let clear = center(&app, Role::Radio, "Clear");
        run(&mut app, click(clear));
        run(&mut app, click_with(page, PointerButtons::SECONDARY));
        assert!(
            shows(&app, Role::MenuItem, "Blur the desktop"),
            "the desktop shows as it is"
        );
    }

    /// The window as `golden/tabs.png` holds it.
    #[test]
    fn the_window_matches_its_golden() {
        let app = launch();
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        let image = Image::from_bgra8(w, h, &bgra);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/tabs.png");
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
}
