//! vcall: a messenger written in `.vs`, on made-up data.

use viso::prelude::*;

struct Vcall;

impl Application for Vcall {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Vcall
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "vcall".to_owned(),
            size: (1100.0, 720.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

fn main() {
    viso::run::<Vcall>();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use viso::__test_support::{DrivenApp, drive_scripted_frames};
    use viso::platform::{
        Appearance, ColorScheme, Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer,
        RawText, WindowId,
    };
    use viso::ui::{NodeId, NodeStore};
    use viso_image::snapshot::Image;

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

    /// Frames for half a second: what a click opens settles.
    fn settle() -> Vec<RawEvent> {
        (0..32).flat_map(|_| [RawEvent::Wakeup, redraw()]).collect()
    }

    /// A window `width` by `height`, settled.
    fn sized(width: u32, height: u32) -> Vec<RawEvent> {
        let mut out = vec![RawEvent::Resized {
            window: WIN,
            width,
            height,
        }];
        out.extend(settle());
        out
    }

    /// A click at `at`, and frames for what it opens to settle.
    fn click(at: (f32, f32)) -> Vec<RawEvent> {
        let mut out = vec![
            mouse(at, PointerButtons::NONE, PointerPhase::Moved),
            mouse(at, PointerButtons::PRIMARY, PointerPhase::Down),
            redraw(),
            mouse(at, PointerButtons::PRIMARY, PointerPhase::Up),
        ];
        out.extend(settle());
        out
    }

    fn drive(script: &[RawEvent]) -> DrivenApp<super::Vcall> {
        drive_scripted_frames::<super::Vcall>(script.to_vec(), STEP, script.len() as u32 + 8)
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

    /// Every shown node under `id` labelled `label`, in tree order.
    fn find_all(store: &NodeStore, id: NodeId, label: &str, out: &mut Vec<NodeId>) {
        if store.hidden(id) {
            return;
        }
        if store
            .semantics(id)
            .is_some_and(|s| s.label.as_deref() == Some(label))
        {
            out.push(id);
        }
        let kids: Vec<_> = store.arena().children(id).collect();
        for kid in kids {
            find_all(store, kid, label, out);
        }
    }

    /// The script so far, then a click on the last thing it shows labelled
    /// `label`: a switch after the text that names it.
    fn then_click_last(script: &mut Vec<RawEvent>, label: &str) {
        let app = drive(script);
        let store = app.store();
        let mut all = Vec::new();
        find_all(store, app.root().expect("mounted"), label, &mut all);
        let node = *all
            .last()
            .unwrap_or_else(|| panic!("nothing shown is labelled `{label}`"));
        let r = store.world(node);
        script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
    }

    fn shows(app: &DrivenApp<super::Vcall>, label: &str) -> bool {
        app.root()
            .is_some_and(|root| find(app.store(), root, label).is_some())
    }

    fn center_of(app: &DrivenApp<super::Vcall>, label: &str) -> (f32, f32) {
        let store = app.store();
        let node = find(store, app.root().expect("mounted"), label)
            .unwrap_or_else(|| panic!("nothing shown is labelled `{label}`"));
        let r = store.world(node);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    /// The script so far, then a click on what it shows labelled `label`.
    fn then_click(script: &mut Vec<RawEvent>, label: &str) {
        let at = center_of(&drive(script), label);
        script.extend(click(at));
    }

    /// The script so far, then `text` typed into the field labelled `label`.
    fn then_type(script: &mut Vec<RawEvent>, label: &str, text: &str) {
        then_click(script, label);
        script.push(RawEvent::Text(RawText {
            window: WIN,
            text: text.to_owned(),
        }));
        script.extend(settle());
    }

    fn png(app: &DrivenApp<super::Vcall>) -> Image {
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        Image::from_bgra8(w, h, &bgra)
    }

    #[test]
    fn each_section_of_the_rail_shows_its_page() {
        let script = settle();
        assert!(shows(&drive(&script), "Hold to talk"), "a chat is open");
        for (section, title) in [
            ("Contacts", "New Friends"),
            ("Discover", "Mini Programs"),
            ("Me", "Dark mode"),
        ] {
            let mut script = script.clone();
            then_click(&mut script, section);
            let app = drive(&script);
            assert!(shows(&app, title), "`{section}` shows `{title}`");
            assert!(!shows(&app, "Hold to talk"), "in place of the chat");
        }
    }

    #[test]
    fn a_message_sent_shows_and_a_friend_answers_it() {
        let mut script = settle();
        then_click(&mut script, "Alice Chen");
        then_type(&mut script, "Message", "Dinner at seven?");
        then_click(&mut script, "Send");
        let app = drive(&script);
        assert!(
            shows(&app, "Dinner at seven?"),
            "the message is in the chat"
        );
        assert!(shows(&app, "typing…"), "and Alice is writing back");
        assert!(!shows(&app, "Send"), "the field is empty again");
        for _ in 0..3 {
            script.extend(settle());
        }
        let app = drive(&script);
        assert!(shows(&app, "好的，没问题 👌"), "her answer arrived");
        assert!(!shows(&app, "typing…"));
    }

    #[test]
    fn an_emoji_picked_goes_into_the_message() {
        let mut script = settle();
        then_click(&mut script, "Emoji");
        then_click(&mut script, "😀");
        then_click(&mut script, "Send");
        let app = drive(&script);
        assert!(shows(&app, "😀"), "sent");
        assert!(!shows(&app, "Send"));
    }

    #[test]
    fn the_search_keeps_the_chats_that_match() {
        let mut script = settle();
        assert!(shows(&drive(&script), "Alice Chen"));
        then_type(&mut script, "Search", "hikers");
        let app = drive(&script);
        assert!(shows(&app, "周末爬山 Weekend Hikers"));
        assert!(!shows(&app, "Alice Chen"));
        then_type(&mut script, "Search", "zzz");
        assert!(shows(&drive(&script), "No chats found"));
    }

    /// Whether a shown row (a button) is labelled `label`.
    fn has_row(app: &DrivenApp<super::Vcall>, label: &str) -> bool {
        let mut all = Vec::new();
        find_all(app.store(), app.root().expect("mounted"), label, &mut all);
        all.iter().any(|&n| {
            app.store()
                .semantics(n)
                .is_some_and(|s| s.role == viso::ui::Role::Button)
        })
    }

    /// A secondary click at `at`, and frames for the menu it opens.
    fn secondary_click(script: &mut Vec<RawEvent>, at: (f32, f32)) {
        script.extend([
            mouse(at, PointerButtons::NONE, PointerPhase::Moved),
            mouse(at, PointerButtons::SECONDARY, PointerPhase::Down),
            redraw(),
            mouse(at, PointerButtons::NONE, PointerPhase::Up),
        ]);
        script.extend(settle());
    }

    #[test]
    fn a_chat_row_s_menu_pins_it_and_deletes_it_after_asking() {
        let mut script = settle();
        let app = drive(&script);
        let (alice, ben) = (center_of(&app, "Alice Chen"), center_of(&app, "Ben Carter"));
        assert!(ben.1 > alice.1, "Ben lists below Alice");
        secondary_click(&mut script, ben);
        let app = drive(&script);
        for item in ["Pin", "Mute", "Mark as Read", "Delete Chat"] {
            assert!(shows(&app, item), "the menu offers `{item}`");
        }
        then_click(&mut script, "Pin");
        let app = drive(&script);
        assert!(!shows(&app, "Mute"), "the pick closes the menu");
        assert!(
            center_of(&app, "Ben Carter").1 < center_of(&app, "Alice Chen").1,
            "pinned, Ben lists above Alice"
        );

        secondary_click(&mut script, center_of(&app, "Alice Chen"));
        then_click(&mut script, "Delete Chat");
        let app = drive(&script);
        assert!(shows(&app, "Delete this chat?"), "it asks first");
        assert!(
            has_row(&app, "Alice Chen"),
            "and keeps the chat until answered"
        );
        then_click(&mut script, "Delete Chat");
        let app = drive(&script);
        assert!(!shows(&app, "Delete this chat?"));
        assert!(!has_row(&app, "Alice Chen"), "her chat's row is gone");
    }

    #[test]
    fn on_a_narrow_window_a_chat_opens_over_the_list_and_the_tabs() {
        let mut script = sized(400, 820);
        let app = drive(&script);
        assert!(shows(&app, "Discover"), "the tab bar shows");
        assert!(!shows(&app, "Hold to talk"), "and no chat");
        then_click(&mut script, "Alice Chen");
        let app = drive(&script);
        assert!(shows(&app, "Hold to talk"), "the chat opened");
        assert!(!shows(&app, "Discover"), "over the tab bar");
        then_click(&mut script, "Chats");
        let app = drive(&script);
        assert!(
            shows(&app, "Discover") && !shows(&app, "Hold to talk"),
            "back on the list"
        );
    }

    #[test]
    fn a_contact_opens_to_a_card_that_messages_them() {
        let mut script = settle();
        then_click(&mut script, "Contacts");
        then_click(&mut script, "Ben Carter");
        let app = drive(&script);
        assert!(shows(&app, "Probably cycling."), "Ben's card");
        assert!(shows(&app, "Jump to B"), "beside the index of letters");
        then_click(&mut script, "Message");
        let app = drive(&script);
        assert!(shows(&app, "Hold to talk"), "the chat with Ben opened");
        assert!(!shows(&app, "Probably cycling."));
    }

    #[test]
    fn a_moment_liked_adds_the_user_to_its_likes() {
        let mut script = settle();
        then_click(&mut script, "Discover");
        assert!(shows(&drive(&script), "张伟, Ben Carter, 刘洋"));
        then_click(&mut script, "Like");
        let app = drive(&script);
        assert!(shows(&app, "张伟, Ben Carter, 刘洋, 林舟"));
        assert!(shows(&app, "Unlike"));
        then_click(&mut script, "Unlike");
        assert!(shows(&drive(&script), "张伟, Ben Carter, 刘洋"));
    }

    #[test]
    fn hiding_previews_hides_what_the_chats_say() {
        let mut script = settle();
        then_click(&mut script, "Me");
        then_click_last(&mut script, "Message preview");
        then_click(&mut script, "Chats");
        assert!(shows(&drive(&script), "New message"));
    }

    #[test]
    fn two_step_verification_takes_a_pin_typed_twice_alike() {
        let mut script = sized(1100, 1200);
        then_click(&mut script, "Me");
        then_click(&mut script, "Two-step verification");
        assert!(shows(&drive(&script), "Create a 6-digit PIN"));
        then_type(&mut script, "PIN", "135790");
        assert!(shows(&drive(&script), "Confirm your PIN"));
        then_type(&mut script, "PIN", "135791");
        assert!(shows(&drive(&script), "The PINs don't match. Try again."));
        then_type(&mut script, "PIN", "135790");
        let app = drive(&script);
        assert!(!shows(&app, "Confirm your PIN"), "the sheet goes");
        assert!(shows(&app, "On"), "two-step is on");
    }

    #[test]
    fn the_app_follows_the_system_into_dark_and_reads_in_chinese() {
        let mut script = vec![RawEvent::AppearanceChanged(Appearance {
            color_scheme: ColorScheme::Dark,
            ..Appearance::default()
        })];
        script.extend(settle());
        then_click(&mut script, "Me");
        assert!(shows(&drive(&script), "On"), "dark mode reads as on");
        let mut script = vec![RawEvent::LocaleChanged {
            locale: "zh-CN".to_owned(),
        }];
        script.extend(settle());
        let app = drive(&script);
        assert!(shows(&app, "通讯录") && shows(&app, "按住说话"));
    }

    /// The chats beside the open conversation, as `golden/chats-<os>.png` holds
    /// them.
    #[test]
    fn the_chats_match_their_golden() {
        let app = drive(&settle());
        let image = png(&app);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/chats.png");
        // Its text draws in the platform's fonts, so each platform has its own.
        viso_image::snapshot::golden::check_on_host(&path, &image, 0);
    }

    /// With `VCALL_SHOTS` naming a directory, the app at each size class,
    /// light and dark, as PNGs there: one per scene, a scene being the
    /// labels clicked from launch. `VCALL_SCENE`, a comma-separated list,
    /// keeps only the scenes it names.
    #[test]
    fn screenshots() {
        let Some(dir) = std::env::var_os("VCALL_SHOTS") else {
            return;
        };
        let only = std::env::var("VCALL_SCENE").unwrap_or_default();
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        let dark = RawEvent::AppearanceChanged(Appearance {
            color_scheme: ColorScheme::Dark,
            ..Appearance::default()
        });
        let scenes: &[(&str, &[&str])] = &[
            ("chats", &[]),
            ("contacts", &["Contacts"]),
            ("card", &["Contacts", "Ben Carter"]),
            ("discover", &["Discover"]),
            ("moments", &["Discover", "Moments"]),
            ("me", &["Me"]),
        ];
        for (scene, labels) in scenes {
            if !only.is_empty() && !only.split(',').any(|name| name == *scene) {
                continue;
            }
            for (size, w, h) in [
                ("wide", 1100, 720),
                ("medium", 720, 900),
                ("narrow", 400, 820),
            ] {
                for scheme in ["light", "dark"] {
                    let mut script = if scheme == "dark" {
                        vec![dark.clone()]
                    } else {
                        vec![]
                    };
                    if let Ok(locale) = std::env::var("VCALL_LOCALE") {
                        script.push(RawEvent::LocaleChanged { locale });
                    }
                    script.extend(sized(w, h));
                    for label in *labels {
                        then_click(&mut script, label);
                    }
                    let app = drive(&script);
                    let path = dir.join(format!("{scene}-{size}-{scheme}.png"));
                    std::fs::write(path, png(&app).to_png()).unwrap();
                }
            }
        }
    }
}
