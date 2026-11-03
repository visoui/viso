//! The gallery, run headless: the home page lists every page, a link or a
//! click opens one, the narrow window trades the sidebar for a list a page
//! opens over, and the samples answer the input they are given.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted_frames};
use viso::platform::{
    Appearance, KeyCode, Modifiers, PointerButtons, PointerPhase, RawEvent, RawKey, RawPointer,
    RawText, WindowId,
};
use viso::ui::{NodeId, NodeStore, Role};
use viso_example_gallery::{Gallery, PAGES};
use viso_image::snapshot::{Image, compare};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

/// Frames for what an input changes to settle, motion reduced.
fn settle() -> Vec<RawEvent> {
    frames(4)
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

/// The app launched by the link to `page` — the page shows at once, without
/// a page turn to draw — in a window `width` by `height`, with motion
/// reduced so what a click changes lands in a frame.
fn opened(page: &str, width: u32, height: u32) -> Vec<RawEvent> {
    let mut script = vec![
        RawEvent::OpenUrl {
            url: format!("gallery://{page}"),
        },
        RawEvent::AppearanceChanged(Appearance {
            reduce_motion: true,
            ..Appearance::default()
        }),
        RawEvent::Resized {
            window: WIN,
            width,
            height,
        },
    ];
    script.extend(frames(4));
    script
}

/// `n` frames.
fn frames(n: usize) -> Vec<RawEvent> {
    (0..n).flat_map(|_| [RawEvent::Wakeup, redraw()]).collect()
}

fn drive(script: &[RawEvent]) -> DrivenApp<Gallery> {
    drive_scripted_frames::<Gallery>(script.to_vec(), STEP, script.len() as u32 + 8)
}

/// The shown node under `id` that `label` names, and `role` if given.
fn find(store: &NodeStore, id: NodeId, role: Option<Role>, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store.semantics(id).is_some_and(|s| {
        s.label.as_deref() == Some(label) && role.is_none_or(|role| s.role == role)
    }) {
        return Some(id);
    }
    let kids: Vec<_> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| find(store, kid, role, label))
}

fn shows(app: &DrivenApp<Gallery>, label: &str) -> bool {
    app.root()
        .is_some_and(|root| find(app.store(), root, None, label).is_some())
}

fn heading(app: &DrivenApp<Gallery>, label: &str) -> bool {
    app.root()
        .is_some_and(|root| find(app.store(), root, Some(Role::Heading), label).is_some())
}

fn center_of(app: &DrivenApp<Gallery>, label: &str) -> (f32, f32) {
    let store = app.store();
    let node = find(store, app.root().expect("mounted"), None, label)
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

/// A press and release of `code`, and frames for what it does to settle.
fn key(code: KeyCode) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    };
    let mut out = vec![raw(true), raw(false)];
    out.extend(settle());
    out
}

/// Writes what `app` draws to `$GALLERY_SHOTS/<name>.png` when it is set.
fn shoot(app: &DrivenApp<Gallery>, name: &str) {
    let Some(dir) = std::env::var_os("GALLERY_SHOTS") else {
        return;
    };
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    std::fs::write(path, Image::from_bgra8(w, h, &bgra).to_png()).unwrap();
}

#[test]
fn the_home_page_lists_every_category() {
    let app = drive(&opened("home", 1180, 760));
    shoot(&app, "home");
    assert!(heading(&app, "Viso Gallery"));
    for category in [
        "Controls",
        "Containers & layout",
        "Overlays",
        "Content",
        "Motion & state",
        "Accessibility",
    ] {
        assert!(heading(&app, category), "`{category}` is listed");
    }
}

/// Each page's link and title.
const TITLES: &[(&str, &str)] = &[
    ("buttons", "Buttons"),
    ("toggles", "Toggles"),
    ("chips", "Chips"),
    ("sliders", "Sliders & steppers"),
    ("choices", "Choices"),
    ("text_fields", "Text fields"),
    ("color", "Color picker"),
    ("dates", "Dates & times"),
    ("forms", "Forms"),
    ("flex", "Row, Column & Flex"),
    ("wrap_grid", "Wrap & Grid"),
    ("stack", "Stack & Absolute"),
    ("scroll", "Scroll"),
    ("virtual_list", "Virtual list"),
    ("lazy_grid", "Lazy grid"),
    ("pager", "Pager & carousel"),
    ("splitter", "Splitter"),
    ("adaptive", "Adaptive layout"),
    ("tabs", "Tabs & disclosure"),
    ("dock", "Dock"),
    ("data_grid", "Data grid"),
    ("file_tree", "File tree"),
    ("viewer", "Interactive viewer"),
    ("gestures", "Gestures"),
    ("drag_drop", "Drag & drop"),
    ("menus", "Menus"),
    ("dialogs", "Modals & sheets"),
    ("notices", "Toasts & tooltips"),
    ("typography", "Typography"),
    ("rich_text", "Rich text & links"),
    ("documents", "Documents"),
    ("images", "Images"),
    ("icons", "Icons"),
    ("avatars", "Avatars & badges"),
    ("progress", "Progress"),
    ("video", "Video"),
    ("shader", "Shader view"),
    ("materials", "Materials"),
    ("transitions", "Transitions"),
    ("animations", "Animations"),
    ("reduced_motion", "Reduced motion"),
    ("state", "State & effects"),
    ("tasks", "Tasks & timers"),
    ("resources", "Resources"),
    ("persistence", "Persistence"),
    ("i18n", "Language & direction"),
    ("theme", "Theme"),
    ("environment", "Environment"),
    ("semantics", "Semantics"),
    ("focus", "Focus & keyboard"),
];

/// Opens each page of `pages` by its link at `w` by `h`, checking its title
/// shows, and shoots it as `<prefix>-<page>` when asked.
fn every_page_opens(pages: &[(&str, &str)], prefix: &str, w: u32, h: u32) {
    for (slug, title) in pages {
        let app = drive(&opened(slug, w, h));
        shoot(&app, &format!("{prefix}-{slug}"));
        assert!(heading(&app, title), "`{slug}` shows its title `{title}`");
    }
}

#[test]
fn zz_one() {
    let pages = std::env::var("PAGE").unwrap_or_else(|_| "buttons".into());
    let tall = std::env::var("TALL").map_or(860, |t| t.parse().unwrap());
    for page in pages.split(',') {
        for (w, h, tag) in [(1180, 760, "wide"), (420, tall, "narrow")] {
            let mut script = opened(page, w, h);
            if let Ok(labels) = std::env::var("CLICK") {
                for label in labels.split(',') {
                    then_click(&mut script, label);
                }
            }
            let app = drive(&script);
            shoot(&app, &format!("{tag}-{page}"));
        }
    }
}

#[test]
fn every_page_is_listed() {
    assert_eq!(TITLES.len(), PAGES.len());
    for ((slug, _), (link, _)) in TITLES.iter().zip(PAGES) {
        assert_eq!(slug, link);
    }
}

#[test]
fn the_controls_open_by_their_links() {
    every_page_opens(&TITLES[..9], "wide", 1180, 760);
}
