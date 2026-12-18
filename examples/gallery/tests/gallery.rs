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
use viso_image::snapshot::Image;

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

/// Whether the sidebar lists a page titled `label`.
fn listed(app: &DrivenApp<Gallery>, label: &str) -> bool {
    let store = app.store();
    app.root()
        .and_then(|root| find(store, root, Some(Role::Navigation), "Pages"))
        .is_some_and(|bar| find(store, bar, Some(Role::Link), label).is_some())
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

/// The shown text field under `id` that `label` names.
fn field(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    [Role::TextField, Role::SecureField, Role::SearchField]
        .into_iter()
        .find_map(|role| find(store, id, Some(role), label))
}

/// The script so far, then `text` typed into the field labelled `label`.
fn then_type(script: &mut Vec<RawEvent>, label: &str, text: &str) {
    let app = drive(script);
    let store = app.store();
    let node = field(store, app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("no field is labelled `{label}`"));
    let r = store.world(node);
    script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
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
            logical: code.us_char(),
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

/// Each page's link, its title, and something one of its samples shows.
const PAGES_SHOWN: &[(&str, &str, &str)] = &[
    ("buttons", "Buttons", "Variants"),
    ("toggles", "Toggles", "Check boxes"),
    ("chips", "Chips", "Filter chips"),
    ("sliders", "Sliders & steppers", "Continuous"),
    ("choices", "Choices", "Segmented control"),
    ("text_fields", "Text fields", "Single line"),
    ("color", "Color picker", "Square and bars"),
    ("dates", "Dates & times", "Calendar"),
    ("forms", "Forms", "Sign up"),
    ("flex", "Row, Column & Flex", "Justify"),
    ("wrap_grid", "Wrap & Grid", "Wrap"),
    ("stack", "Stack & Absolute", "Content alignment"),
    ("scroll", "Scroll", "Vertical, reported, scrolled from code"),
    ("virtual_list", "Virtual list", "Row 50,000"),
    ("lazy_grid", "Lazy grid", "A photo wall"),
    ("pager", "Pager & carousel", "Pager"),
    ("splitter", "Splitter", "Side by side"),
    ("adaptive", "Adaptive layout", "The window's size class"),
    ("tabs", "Tabs & disclosure", "Tabs"),
    ("dock", "Dock", "An editor's panels"),
    ("data_grid", "Data grid", "Orders"),
    ("file_tree", "File tree", "A project"),
    ("viewer", "Interactive viewer", "Pan and zoom"),
    ("gestures", "Gestures", "Tap, double tap, long press"),
    ("drag_drop", "Drag & drop", "Between baskets"),
    ("menus", "Menus", "Menu button"),
    ("dialogs", "Dialogs & sheets", "In a line"),
    ("notices", "Notices", "Toast"),
    ("windows", "Windows", "Mini programs"),
    ("typography", "Typography", "Sizes"),
    ("rich_text", "Rich text & links", "Spans"),
    ("documents", "Documents", "Markdown, edited live"),
    ("images", "Images", "Fit"),
    ("icons", "Icons", "SVG icons"),
    ("avatars", "Avatars & badges", "Avatars"),
    ("progress", "Progress", "Determinate"),
    ("video", "Video", "A clip"),
    ("shader", "Shader view", "Ripples"),
    ("materials", "Materials", "Shadows"),
    ("transitions", "Transitions", "Easing"),
    ("animations", "Animations", "Keyframes"),
    ("reduced_motion", "Reduced motion", "The setting"),
    ("state", "State & effects", "State and computed"),
    ("tasks", "Tasks & timers", "A stopwatch"),
    ("resources", "Resources", "A profile by its key"),
    ("persistence", "Persistence", "Kept across launches"),
    ("i18n", "Language & direction", "Messages"),
    ("theme", "Theme", "Light and dark"),
    ("environment", "Environment", "The window"),
    ("semantics", "Semantics", "Roles, names and values"),
    ("focus", "Focus & keyboard", "Tab order"),
];

#[test]
fn every_page_is_listed() {
    assert_eq!(PAGES_SHOWN.len(), PAGES.len());
    for ((slug, ..), (link, _)) in PAGES_SHOWN.iter().zip(PAGES) {
        assert_eq!(slug, link);
    }
}

/// Opens each page of `pages` by its link, wide beside the sidebar and
/// narrow under its back bar, checking its title and a sample show; shoots
/// each as `wide-<page>` and `narrow-<page>` when asked.
fn every_page_opens(pages: &[(&str, &str, &str)]) {
    for (slug, title, sample) in pages {
        for (w, h, tag) in [(1180, 760, "wide"), (420, 860, "narrow")] {
            let app = drive(&opened(slug, w, h));
            shoot(&app, &format!("{tag}-{slug}"));
            assert!(
                heading(&app, title),
                "{tag} `{slug}` shows its title `{title}`"
            );
            assert!(shows(&app, sample), "{tag} `{slug}` shows `{sample}`");
        }
    }
}

/// The pages of the category whose first page is `first`.
fn category(first: &str, count: usize) -> &'static [(&'static str, &'static str, &'static str)] {
    let at = PAGES_SHOWN
        .iter()
        .position(|(slug, ..)| *slug == first)
        .expect("a page");
    &PAGES_SHOWN[at..at + count]
}

#[test]
fn the_controls_open() {
    every_page_opens(category("buttons", 9));
}

#[test]
fn the_flex_and_scroll_pages_open() {
    every_page_opens(category("flex", 8));
}

#[test]
fn the_panes_and_gesture_pages_open() {
    every_page_opens(category("adaptive", 8));
}

#[test]
fn the_overlays_open() {
    every_page_opens(category("menus", 4));
}

#[test]
fn the_content_pages_open() {
    every_page_opens(category("typography", 10));
}

#[test]
fn the_motion_and_state_pages_open() {
    every_page_opens(category("transitions", 10));
}

#[test]
fn the_accessibility_pages_open() {
    every_page_opens(category("semantics", 2));
}

/// The sidebar's search narrows the pages to those it matches, and Enter
/// opens the first.
#[test]
fn the_search_narrows_the_sidebar_and_enter_opens_the_first() {
    let mut script = opened("home", 1180, 760);
    let app = drive(&script);
    assert!(listed(&app, "Buttons") && listed(&app, "Dock"));
    then_type(&mut script, "Search pages", "dock");
    let app = drive(&script);
    assert!(listed(&app, "Dock"), "the match is listed");
    assert!(!listed(&app, "Buttons"), "the rest are not");
    script.extend(key(KeyCode::Enter));
    let app = drive(&script);
    shoot(&app, "search");
    assert!(heading(&app, "Dock"), "Enter opens it");
}

/// A click in the sidebar opens a page beside it.
#[test]
fn a_click_in_the_sidebar_opens_its_page() {
    let mut script = opened("home", 1180, 760);
    then_click(&mut script, "Toggles");
    let app = drive(&script);
    assert!(heading(&app, "Toggles"));
    assert!(shows(&app, "Check boxes"));
}

/// On a narrow window the home page is the list: a row opens its page over
/// it, and the bar leads back.
#[test]
fn a_narrow_window_pushes_a_page_and_goes_back() {
    let mut script = opened("home", 420, 860);
    let app = drive(&script);
    shoot(&app, "narrow-home");
    assert!(!shows(&app, "Pages"), "no sidebar");
    assert!(!shows(&app, "Back to the gallery"), "no bar on the list");
    then_click(&mut script, "Buttons");
    let app = drive(&script);
    assert!(heading(&app, "Buttons"));
    then_click(&mut script, "Back to the gallery");
    let app = drive(&script);
    assert!(heading(&app, "Viso Gallery"));
    assert!(!heading(&app, "Buttons"));
}

/// A check box's click flips its state, and what reads it follows.
#[test]
fn a_check_box_counts_the_channels_on() {
    let mut script = opened("toggles", 1180, 760);
    assert!(shows(&drive(&script), "2 of 3"));
    then_click(&mut script, "Text messages");
    assert!(shows(&drive(&script), "3 of 3"));
}

/// A modal opens over the page, and its answer comes back.
#[test]
fn a_modal_opens_and_answers() {
    let mut script = opened("dialogs", 1180, 760);
    assert!(!shows(&drive(&script), "Delete the album?"));
    then_click(&mut script, "Delete the album…");
    let app = drive(&script);
    shoot(&app, "modal");
    assert!(shows(&app, "Delete the album?"));
    then_click(&mut script, "Cancel");
    let app = drive(&script);
    assert!(!shows(&app, "Delete the album?"));
    assert!(shows(&app, "kept"));
}

/// A confirmation asked in a line shows the platform's dialog, and its task
/// finishes with the action taken.
#[test]
fn a_confirmation_in_a_line_answers() {
    let mut script = opened("dialogs", 1180, 760);
    then_click(&mut script, "Confirm");
    script.extend(frames(30));
    let app = drive(&script);
    shoot(&app, "confirm");
    assert!(shows(&app, "Its 128 photos move to the trash."));
    then_click(&mut script, "Delete");
    script.extend(frames(30));
    let app = drive(&script);
    assert!(!shows(&app, "Its 128 photos move to the trash."));
    assert!(shows(&app, "deleted"));
}

/// A wrong code filling the verification field clears it, marked wrong;
/// the right one is verified.
#[test]
fn a_verification_code_is_checked_as_its_last_cell_fills() {
    let mut script = opened("text_fields", 1180, 1600);
    then_type(&mut script, "Verification code", "111111");
    script.extend(frames(30));
    let app = drive(&script);
    assert!(shows(&app, "yes"), "marked wrong");
    assert!(!shows(&app, "111111"), "and cleared");
    then_type(&mut script, "Verification code", "246810");
    let app = drive(&script);
    shoot(&app, "code-field");
    assert!(shows(&app, "no"));
    assert!(shows(&app, "246810"), "verified");
}

/// The sharing popover opens below its button, and its Done closes it.
#[test]
fn the_sharing_popover_opens_below_its_button_and_done_closes_it() {
    let card = "Shared with 3 people";
    let mut script = opened("menus", 1180, 1800);
    assert!(!shows(&drive(&script), card), "closed at first");
    then_click(&mut script, "Sharing");
    let app = drive(&script);
    shoot(&app, "popover");
    assert!(shows(&app, card), "opened");
    let (_, button) = center_of(&app, "Sharing");
    let (_, title) = center_of(&app, card);
    assert!(
        title > button + 20.0,
        "below its button: {title} vs {button}"
    );
    then_click(&mut script, "Done");
    assert!(!shows(&drive(&script), card), "closed again");
}

/// What the page's first readout named `name` shows.
fn readout(app: &DrivenApp<Gallery>, name: &str) -> String {
    fn walk(store: &NodeStore, id: NodeId, name: &str) -> Option<String> {
        let label = |id| store.semantics(id).and_then(|s| s.label.clone());
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        if let [shown, value] = kids[..]
            && label(shown).as_deref() == Some(name)
        {
            return label(value);
        }
        kids.into_iter().find_map(|kid| walk(store, kid, name))
    }
    walk(app.store(), app.root().expect("mounted"), name).unwrap_or_default()
}

/// What the page's readout of the last pick shows.
fn last_picked(app: &DrivenApp<Gallery>) -> String {
    readout(app, "last picked")
}

/// The split button opens its menu from its chevron, an item reporting
/// itself; the speed dial opens its actions, the one pressed reported.
#[test]
fn the_split_button_and_the_speed_dial_report_what_was_pressed() {
    let mut script = opened("buttons", 1180, 2600);
    assert!(!shows(&drive(&script), "Save a copy"), "shut at first");
    then_click(&mut script, "More actions");
    let app = drive(&script);
    shoot(&app, "split-button");
    assert!(shows(&app, "Save a copy"), "opened");
    let (_, chevron) = center_of(&app, "More actions");
    let (_, item) = center_of(&app, "Save as…");
    assert!(item > chevron + 10.0, "below it: {item} vs {chevron}");
    then_click(&mut script, "Save a copy");
    let app = drive(&script);
    assert_eq!(readout(&app, "Last pressed"), "Save a copy");
    assert!(!shows(&app, "Save all"), "closed by the pick");
    assert!(!shows(&app, "Note"), "the dial is shut");
    then_click(&mut script, "Create");
    let app = drive(&script);
    shoot(&app, "speed-dial");
    assert!(shows(&app, "Note"), "the dial opened");
    then_click(&mut script, "Note");
    let app = drive(&script);
    assert_eq!(readout(&app, "Last pressed"), "Note");
    let root = app.root().expect("mounted");
    assert!(
        find(app.store(), root, Some(Role::Button), "Note").is_none(),
        "the pick shuts it"
    );
}

/// The narrow toolbar keeps its most important tools in its row, folds the
/// rest into the list its more button opens, and reports the tool pressed
/// in either.
#[test]
fn the_toolbar_folds_its_least_important_tools_and_reports_the_one_pressed() {
    let mut script = opened("buttons", 1180, 3000);
    let app = drive(&script);
    assert!(shows(&app, "Bold"), "the most important stays");
    assert!(!shows(&app, "Code"), "the least folds");
    then_click(&mut script, "Bold");
    let app = drive(&script);
    assert_eq!(readout(&app, "Last pressed"), "Bold");
    then_click(&mut script, "More");
    let app = drive(&script);
    shoot(&app, "toolbar");
    let root = app.root().expect("mounted");
    assert!(
        find(app.store(), root, Some(Role::MenuItem), "Code").is_some(),
        "the list shows what folded"
    );
    then_click(&mut script, "Code");
    let app = drive(&script);
    assert_eq!(readout(&app, "Last pressed"), "Code");
    let root = app.root().expect("mounted");
    assert!(
        find(app.store(), root, Some(Role::MenuItem), "Code").is_none(),
        "the pick closes the list"
    );
}

/// The edit menu opens below its anchor and reports its picks, its check
/// item turning over; the context menu opens at a secondary press; the
/// menu bar's titles open their menus.
#[test]
fn the_menus_open_and_report_what_was_picked() {
    let mut script = opened("menus", 1180, 1400);
    assert!(!shows(&drive(&script), "Copy"), "closed at first");
    then_click(&mut script, "Edit");
    let app = drive(&script);
    shoot(&app, "menu");
    assert!(shows(&app, "Copy") && shows(&app, "Show ruler"), "opened");
    let (_, anchor) = center_of(&app, "Edit");
    let (_, cut) = center_of(&app, "Cut");
    assert!(cut > anchor + 10.0, "below its anchor: {cut} vs {anchor}");
    then_click(&mut script, "Copy");
    let app = drive(&script);
    assert!(last_picked(&app).ends_with("Copy"), "{}", last_picked(&app));
    assert!(!shows(&app, "Show ruler"), "closed by the pick");
    then_click(&mut script, "Edit");
    then_click(&mut script, "Show ruler");
    let app = drive(&script);
    assert!(
        last_picked(&app).ends_with("Show ruler: on"),
        "{}",
        last_picked(&app)
    );

    let at = center_of(&drive(&script), "Context menu area");
    script.push(mouse(at, PointerButtons::NONE, PointerPhase::Moved));
    script.push(mouse(at, PointerButtons::SECONDARY, PointerPhase::Down));
    script.push(redraw());
    script.push(mouse(at, PointerButtons::NONE, PointerPhase::Up));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "context-menu");
    assert!(shows(&app, "Rename"), "opened at the press");
    then_click(&mut script, "Rename");
    assert!(last_picked(&drive(&script)).ends_with("Rename"));

    then_click(&mut script, "File");
    let app = drive(&script);
    shoot(&app, "menu-bar");
    assert!(shows(&app, "Open Recent"), "the File menu");
    then_click(&mut script, "Save");
    assert!(last_picked(&drive(&script)).ends_with("Save"));
}

/// The radial menu opens its ring round a secondary press; a click on a
/// wedge picks its item, and the disabled one is passed over.
#[test]
fn the_radial_menu_opens_round_the_press_and_picks_a_wedge() {
    let mut script = opened("menus", 1180, 1600);
    assert!(!shows(&drive(&script), "Archive"), "closed at first");
    let at = center_of(&drive(&script), "Radial menu area");
    let open = |script: &mut Vec<RawEvent>| {
        script.push(mouse(at, PointerButtons::NONE, PointerPhase::Moved));
        script.push(mouse(at, PointerButtons::SECONDARY, PointerPhase::Down));
        script.push(redraw());
        script.push(mouse(at, PointerButtons::NONE, PointerPhase::Up));
        script.extend(settle());
    };
    open(&mut script);
    let app = drive(&script);
    shoot(&app, "radial-menu");
    assert!(
        shows(&app, "Reply") && shows(&app, "Delete"),
        "the ring is open"
    );
    let (rx, ry) = center_of(&app, "Message actions");
    assert!(
        (rx - at.0).abs() < 1.0 && (ry - at.1).abs() < 1.0,
        "round the press: {rx},{ry} vs {at:?}"
    );
    // The fourth of five wedges, clockwise from the top: down and to the left.
    let flag = (at.0 - 60.0 * 0.588, at.1 + 60.0 * 0.809);
    script.extend(click(flag));
    let app = drive(&script);
    assert!(last_picked(&app).ends_with("Flag"), "{}", last_picked(&app));
    assert!(!shows(&app, "Archive"), "closed by the pick");
    // The fifth, Delete, up and to the left, is disabled; the third is Archive.
    open(&mut script);
    script.extend(click((at.0 - 60.0 * 0.951, at.1 - 60.0 * 0.309)));
    script.extend(click((at.0 + 60.0 * 0.588, at.1 + 60.0 * 0.809)));
    let app = drive(&script);
    assert!(
        last_picked(&app).ends_with("Archive"),
        "{}",
        last_picked(&app)
    );
}

/// The command palette opens over the page from its button or Ctrl+K
/// (⌘K), narrows its commands as the query is typed and runs the one Enter
/// picks; a command's own shortcut runs it with the palette closed.
#[test]
fn the_command_palette_finds_and_runs_a_command() {
    let mut script = opened("menus", 1180, 1800);
    assert!(!shows(&drive(&script), "View: Toggle Ruler"), "closed");
    then_click(&mut script, "Open the palette");
    let app = drive(&script);
    assert!(shows(&app, "View: Toggle Sidebar") && shows(&app, "Share: Share by Mail"));
    assert!(
        !shows(&app, "File: Delete"),
        "a disabled command is not listed"
    );
    script.push(RawEvent::Text(RawText {
        window: WIN,
        text: "rul".to_owned(),
    }));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "command-palette");
    assert!(shows(&app, "View: Toggle Ruler") && !shows(&app, "Edit: Copy"));
    script.extend(key(KeyCode::Enter));
    let app = drive(&script);
    assert_eq!(last_picked(&app), "palette: view.ruler");
    assert_eq!(readout(&app, "ruler"), "shown");
    assert!(!shows(&app, "View: Toggle Ruler"), "closed by the pick");
    // Its own shortcut runs a command anywhere in the window.
    script.extend(chord(KeyCode::B, true));
    script.extend(settle());
    let app = drive(&script);
    assert_eq!(readout(&app, "sidebar"), "hidden");
    script.extend(chord(KeyCode::K, false));
    script.extend(settle());
    assert!(shows(&drive(&script), "Edit: Cut"), "Ctrl+K opens it");
}

/// A press and release of `code` with the platform's primary modifier, and
/// Shift if `shift`.
fn chord(code: KeyCode, shift: bool) -> [RawEvent; 2] {
    let apple = viso::platform::primary_is_logo();
    let modifiers = Modifiers {
        logo: apple,
        control: !apple,
        shift,
        ..Modifiers::default()
    };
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
    [raw(true), raw(false)]
}

/// The shown node `label` names that takes the focus, a control rather
/// than its caption, else any shown node it names.
fn control(app: &DrivenApp<Gallery>, label: &str) -> NodeId {
    fn walk(store: &NodeStore, id: NodeId, label: &str, focusable: bool) -> Option<NodeId> {
        if store.hidden(id) {
            return None;
        }
        if store.semantics(id).and_then(|s| s.label.as_deref()) == Some(label)
            && (!focusable || store.focusable(id))
        {
            return Some(id);
        }
        let kids: Vec<_> = store.arena().children(id).collect();
        kids.into_iter()
            .find_map(|kid| walk(store, kid, label, focusable))
    }
    let (store, root) = (app.store(), app.root().expect("mounted"));
    walk(store, root, label, true)
        .or_else(|| walk(store, root, label, false))
        .unwrap_or_else(|| panic!("nothing shown is labelled `{label}`"))
}

/// The script so far, then a click on the control labelled `label`.
fn then_press(script: &mut Vec<RawEvent>, label: &str) {
    let app = drive(script);
    let r = app.store().world(control(&app, label));
    script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
}

/// What the control labelled `label` reports as its value.
fn value_of(app: &DrivenApp<Gallery>, label: &str) -> String {
    app.store()
        .semantics(control(app, label))
        .and_then(|s| s.value.clone())
        .unwrap_or_default()
}

/// The shortcut editor records the chord that opens the command palette,
/// and Backspace clears it back to the default.
#[test]
fn the_shortcut_editor_rebinds_the_command_palette() {
    let mut script = opened("menus", 1180, 2000);
    assert_eq!(readout(&drive(&script), "palette shortcut"), "set");
    then_press(&mut script, "Palette shortcut");
    script.extend(chord(KeyCode::J, false));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "shortcut-editor");
    assert!(
        value_of(&app, "Palette shortcut").ends_with('J'),
        "{}",
        value_of(&app, "Palette shortcut")
    );
    script.extend(chord(KeyCode::J, false));
    script.extend(settle());
    assert!(
        shows(&drive(&script), "Edit: Cut"),
        "the new chord opens it"
    );
    script.extend(key(KeyCode::Escape));
    then_press(&mut script, "Palette shortcut");
    script.extend(key(KeyCode::Backspace));
    let app = drive(&script);
    assert_eq!(readout(&app, "palette shortcut"), "default");
    assert_eq!(value_of(&app, "Palette shortcut"), "None");
}

/// The tree select opens a folder and chooses a leaf of it; the transfer
/// moves a marked person onto the team.
#[test]
fn the_tree_select_chooses_a_leaf_and_the_transfer_moves_a_person() {
    let mut script = opened("choices", 1180, 2200);
    let app = drive(&script);
    assert_eq!(readout(&app, "food key"), "none");
    assert_eq!(readout(&app, "team"), "2 of 6");
    then_press(&mut script, "Food");
    then_press(&mut script, "Vegetables");
    then_press(&mut script, "Leek");
    let app = drive(&script);
    assert_eq!(readout(&app, "food key"), "7");
    assert_eq!(value_of(&app, "Food"), "Vegetables / Leek");
    then_press(&mut script, "Ada");
    then_press(&mut script, "Move to the right");
    let app = drive(&script);
    shoot(&app, "tree-select-transfer");
    assert_eq!(readout(&app, "team"), "3 of 6");
}

/// The waveform seeks to the point pressed and steps with the arrow keys;
/// the voice wave is shown beside the slider that sets its level.
#[test]
fn the_waveform_seeks_where_it_is_pressed() {
    let mut script = opened("progress", 1180, 2000);
    let app = drive(&script);
    assert_eq!(readout(&app, "played"), "30%");
    assert!(shows(&app, "Listening"), "the voice wave");
    let r = app.store().world(control(&app, "Voice message"));
    script.extend(click((r.x + r.w * 0.75, r.y + r.h * 0.5)));
    let app = drive(&script);
    assert_eq!(readout(&app, "played"), "75%");
    script.extend(key(KeyCode::Right));
    let app = drive(&script);
    shoot(&app, "waveform");
    assert_eq!(readout(&app, "played"), "80%");
}

/// What the meter labelled `label` reads, within its range.
fn reading(app: &DrivenApp<Gallery>, label: &str) -> Option<f32> {
    app.store()
        .semantic_state(control(app, label))
        .and_then(|s| s.value)
}

/// The meters follow the voice level the slider sets.
#[test]
fn the_meters_follow_the_voice_level() {
    let mut script = opened("progress", 1180, 2400);
    let app = drive(&script);
    assert_eq!(reading(&app, "Input level"), Some(0.0));
    let r = app.store().world(control(&app, "Voice level"));
    script.extend(click((r.x + r.w * 0.75, r.y + r.h * 0.5)));
    let app = drive(&script);
    shoot(&app, "meters");
    let level = reading(&app, "Input level").expect("a reading");
    assert!((level - 0.75).abs() < 0.05, "the level meter rose: {level}");
    assert_eq!(reading(&app, "Input level, upright"), Some(level));
    let gain = reading(&app, "Gain").expect("a reading");
    assert!(
        (gain - level * 100.0).abs() < 0.5,
        "the needle swung: {gain}"
    );
}

/// The QR codes encode the text typed above them.
#[test]
fn the_qr_codes_show_the_text_typed() {
    let mut script = opened("images", 1180, 2000);
    assert_eq!(
        value_of(&drive(&script), "QR code of the text"),
        "https://viso.dev"
    );
    then_type(&mut script, "QR text", "/start");
    let app = drive(&script);
    shoot(&app, "qr-code");
    for qr in ["QR code of the text", "Themed QR code of the text"] {
        assert_eq!(value_of(&app, qr), "https://viso.dev/start");
    }
}

/// The property inspector's edits restyle the card beside it, each
/// reported by its key.
#[test]
fn the_property_inspector_edits_the_card() {
    let mut script = opened("forms", 1180, 2200);
    let app = drive(&script);
    assert!(shows(&app, "Hello"), "the card's title");
    assert_eq!(readout(&app, "last edit"), "none");
    then_press(&mut script, "Bold");
    assert_eq!(readout(&drive(&script), "last edit"), "bold");
    then_type(&mut script, "Title", "!");
    let app = drive(&script);
    assert_eq!(readout(&app, "last edit"), "title");
    assert!(!shows(&app, "Hello"), "the title retyped");
    assert_eq!(value_of(&app, "Color"), "#3B6CF0", "a swatch of the colour");
    then_press(&mut script, "Color");
    let app = drive(&script);
    shoot(&app, "property-inspector");
    assert!(shows(&app, "Hue"), "the swatch opens its picker");
}

/// The country select opens its list, and the option pressed is what the
/// page reads.
#[test]
fn the_country_select_chooses_from_its_list() {
    let mut script = opened("choices", 1180, 1400);
    let app = drive(&script);
    assert!(shows(&app, "Choose a country"), "the placeholder");
    let field = center_of(&app, "Country");
    script.extend(click(field));
    let app = drive(&script);
    shoot(&app, "select");
    assert!(shows(&app, "Brazil"), "the list");
    then_click(&mut script, "Brazil");
    let app = drive(&script);
    assert!(!shows(&app, "Canada"), "closed by the choice");
    assert!(
        shows(&app, "Brazil"),
        "shown in the field and read by the page"
    );
}

/// The toppings' multi-select names what starts checked, opens its check
/// boxes and keeps them open while checking another.
#[test]
fn the_toppings_multi_select_checks_several() {
    let mut script = opened("choices", 1180, 1400);
    let app = drive(&script);
    assert!(shows(&app, "Basil, Tomato"), "names what starts checked");
    assert!(shows(&app, "2 of 7"));
    let field = center_of(&app, "Toppings");
    script.extend(click(field));
    let app = drive(&script);
    assert!(shows(&app, "Mushroom"), "the list");
    then_click(&mut script, "Olive");
    let app = drive(&script);
    shoot(&app, "multi-select");
    assert!(shows(&app, "Mushroom"), "kept open");
    assert!(shows(&app, "Basil, Olive, Tomato"), "named in the field");
    assert!(shows(&app, "3 of 7"), "read by the page");
}

/// The chips page's tag field takes typed tags as chips and drops one by
/// its cross.
#[test]
fn the_tag_field_takes_typed_tags_as_chips() {
    let mut script = opened("chips", 1180, 1400);
    let app = drive(&script);
    assert!(
        shows(&app, "design") && shows(&app, "rust"),
        "its first tags"
    );
    assert!(shows(&app, "2 of 6"));
    then_click(&mut script, "Labels");
    script.push(RawEvent::Text(RawText {
        window: WIN,
        text: "ui, gpu,".to_owned(),
    }));
    script.extend(frames(2));
    let app = drive(&script);
    shoot(&app, "tag-field");
    assert!(shows(&app, "ui") && shows(&app, "gpu"), "typed into chips");
    assert!(shows(&app, "4 of 6"), "read by the page");
}

/// The dates page's calendar picks a day, its time picker steps an hour
/// and its wheel turns to the option pressed.
#[test]
fn the_dates_page_picks_a_day_an_hour_and_a_size() {
    let mut script = opened("dates", 1180, 2300);
    let app = drive(&script);
    assert!(shows(&app, "2026-11-12"), "the day it starts on");
    assert!(shows(&app, "M, 3 of 6"));
    then_click(&mut script, "Friday, November 20, 2026");
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "calendar");
    assert!(shows(&app, "2026-11-20"), "read by the page");
    then_click(&mut script, "Hours");
    script.extend(key(KeyCode::Up));
    assert!(shows(&drive(&script), "10:30"), "an hour on");
    let app = drive(&script);
    let wheel =
        find(app.store(), app.root().unwrap(), Some(Role::Slider), "Size").expect("the wheel");
    let r = app.store().world(wheel);
    // Five rows of 32: M rests in the middle, L below it.
    script.extend(click((r.x + r.w * 0.5, r.y + 32.0 * 3.5)));
    script.extend(frames(60));
    let app = drive(&script);
    shoot(&app, "wheel-picker");
    assert!(shows(&app, "L, 4 of 6"), "turned to L");
}

/// The dates page's range calendar takes a range from two presses.
#[test]
fn the_range_calendar_takes_a_range_from_two_presses() {
    let mut script = opened("dates", 1180, 2000);
    let app = drive(&script);
    assert!(
        shows(&app, "2026-11-12 – 2026-11-15"),
        "the range it starts on"
    );
    let day = |app: &DrivenApp<Gallery>, label: &str| {
        let store = app.store();
        let stay =
            find(store, app.root().unwrap(), Some(Role::Group), "Stay").expect("the calendar");
        let node = find(store, stay, Some(Role::Cell), label)
            .unwrap_or_else(|| panic!("no day `{label}`"));
        let r = store.world(node);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    };
    let (twenty, twenty_three) = (
        day(&app, "Friday, November 20, 2026"),
        day(&app, "Monday, November 23, 2026"),
    );
    script.extend(click(twenty));
    script.extend(click(twenty_three));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "date-range");
    assert!(shows(&app, "2026-11-20 – 2026-11-23"), "read by the page");
}

/// The range slider's lower thumb, dragged past the upper, stops its gap
/// short of it, and the page reads the range.
#[test]
fn the_range_slider_s_thumbs_keep_their_gap() {
    let mut script = opened("sliders", 1180, 1600);
    let app = drive(&script);
    assert!(shows(&app, "$20 to $80"), "the range it starts on");
    let store = app.store();
    let track = find(store, app.root().unwrap(), Some(Role::Group), "Price").expect("the slider");
    let r = store.world(track);
    let along = |v: f32| (r.x + r.w * v / 100.0, r.y + r.h * 0.5);
    script.push(mouse(
        along(20.0),
        PointerButtons::NONE,
        PointerPhase::Moved,
    ));
    script.push(mouse(
        along(20.0),
        PointerButtons::PRIMARY,
        PointerPhase::Down,
    ));
    script.push(mouse(
        along(95.0),
        PointerButtons::PRIMARY,
        PointerPhase::Moved,
    ));
    script.push(mouse(
        along(95.0),
        PointerButtons::PRIMARY,
        PointerPhase::Up,
    ));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "range-slider");
    assert!(shows(&app, "$70 to $80"), "ten short of the upper");
}

/// A press on the fifth star scores five, and the page reads it.
#[test]
fn the_rating_takes_a_score_from_a_star() {
    let mut script = opened("sliders", 1180, 1900);
    let app = drive(&script);
    assert!(shows(&app, "3 of 5"), "the score it starts on");
    let store = app.store();
    let row = find(
        store,
        app.root().unwrap(),
        Some(Role::Slider),
        "Your rating",
    )
    .expect("the rating");
    let five = store.arena().children(row).nth(4).expect("the fifth star");
    let r = store.world(five);
    script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "rating");
    assert!(shows(&app, "5 of 5"));
}

/// A press on a page number goes there, and the page reads it.
#[test]
fn the_pagination_goes_to_the_page_pressed() {
    let mut script = opened("pager", 1180, 1400);
    let at = {
        let app = drive(&script);
        assert!(shows(&app, "results 1 to 10"));
        let store = app.store();
        let five = find(store, app.root().unwrap(), Some(Role::Button), "Page 5").expect("page 5");
        let r = store.world(five);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    };
    script.extend(click(at));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "pagination");
    assert!(shows(&app, "results 41 to 50"));
}

/// The accordion opens a section and shuts the one open, and a press on
/// the open one's header shuts it.
#[test]
fn the_accordion_opens_one_section_at_a_time() {
    let mut script = opened("tabs", 1180, 1800);
    let expanded = |app: &DrivenApp<Gallery>, label: &str| {
        let node = find(app.store(), app.root().unwrap(), None, label).expect(label);
        app.store().semantic_state(node).and_then(|s| s.expanded)
    };
    let app = drive(&script);
    assert_eq!(readout(&app, "Open"), "Delivery");
    assert_eq!(expanded(&app, "Delivery"), Some(true));
    then_click(&mut script, "Refunds");
    let app = drive(&script);
    shoot(&app, "accordion");
    assert_eq!(readout(&app, "Open"), "Refunds");
    assert_eq!(expanded(&app, "Delivery"), Some(false));
    assert_eq!(expanded(&app, "Refunds"), Some(true));
    then_click(&mut script, "Refunds");
    let app = drive(&script);
    assert_eq!(readout(&app, "Open"), "none");
    assert_eq!(expanded(&app, "Refunds"), Some(false));
}

/// The breadcrumb folds its middle, and a press on an earlier step cuts
/// the path back to it.
#[test]
fn the_breadcrumb_goes_back_up_the_path() {
    let mut script = opened("tabs", 1180, 1600);
    let at = {
        let app = drive(&script);
        let store = app.store();
        let nav = find(
            store,
            app.root().unwrap(),
            Some(Role::Navigation),
            "Breadcrumb",
        )
        .expect("the breadcrumb");
        assert!(
            find(store, nav, Some(Role::Link), "Documents").is_none(),
            "folded"
        );
        let home = find(store, nav, Some(Role::Link), "Home").expect("the first step");
        let r = store.world(home);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    };
    script.extend(click(at));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "breadcrumb");
    let store = app.store();
    let nav = find(
        store,
        app.root().unwrap(),
        Some(Role::Navigation),
        "Breadcrumb",
    )
    .unwrap();
    assert!(
        find(store, nav, Some(Role::Label), "Home").is_some(),
        "home is the current place"
    );
}

/// A rest on a toolbar button shows what it does in a bubble.
#[test]
fn a_toolbar_button_says_what_it_does_after_a_rest() {
    let tip = "Bold (⌘B)";
    let mut script = opened("notices", 1180, 1400);
    let at = center_of(&drive(&script), "B");
    assert!(!shows(&drive(&script), tip), "no bubble before the rest");
    script.push(mouse(at, PointerButtons::NONE, PointerPhase::Moved));
    script.extend(frames(60));
    let app = drive(&script);
    shoot(&app, "tooltip");
    assert!(shows(&app, tip), "the bubble after the rest");
}

/// The splitter page's bars move under a drag and the keys, and their
/// readouts say where they stand.
#[test]
fn the_splitters_bars_move_and_say_where_they_stand() {
    let mut script = opened("splitter", 1180, 1100);
    let app = drive(&script);
    assert_eq!(readout(&app, "split at"), "35.0%");
    assert_eq!(readout(&app, "console"), "120.0dp from the end");
    let store = app.store();
    let root = app.root().expect("mounted");
    let bar = find(store, root, Some(Role::Separator), "Sidebar and content").expect("the bar");
    let sidebar = find(store, root, Some(Role::Region), "Sidebar").expect("the sidebar");
    let width = store.world(sidebar).w;
    let r = store.world(bar);
    let at = (r.x + r.w * 0.5, r.y + r.h * 0.5);
    script.push(mouse(at, PointerButtons::NONE, PointerPhase::Moved));
    script.push(mouse(at, PointerButtons::PRIMARY, PointerPhase::Down));
    script.push(mouse(
        (at.0 + 100.0, at.1),
        PointerButtons::PRIMARY,
        PointerPhase::Moved,
    ));
    script.push(mouse(
        (at.0 + 100.0, at.1),
        PointerButtons::PRIMARY,
        PointerPhase::Up,
    ));
    script.extend(frames(2));
    let app = drive(&script);
    shoot(&app, "splitter");
    let store = app.store();
    let sidebar = find(
        store,
        app.root().expect("mounted"),
        Some(Role::Region),
        "Sidebar",
    )
    .unwrap();
    assert!(
        (store.world(sidebar).w - width - 100.0).abs() < 1.0,
        "the sidebar grew by the drag"
    );
    assert_ne!(readout(&app, "split at"), "35.0%", "the readout follows");
    script.extend(key(KeyCode::Home));
    let app = drive(&script);
    let store = app.store();
    let sidebar = find(
        store,
        app.root().expect("mounted"),
        Some(Role::Region),
        "Sidebar",
    )
    .unwrap();
    assert!(
        (store.world(sidebar).w - 80.0).abs() < 1.0,
        "Home: the sidebar's least"
    );
}

/// The adaptive split stands its inbox beside the letter open; narrowed, the
/// letter comes in over the inbox, and its back button returns to it.
#[test]
fn the_adaptive_split_stacks_the_letter_over_the_inbox_when_narrow() {
    let laid = |app: &DrivenApp<Gallery>, label: &str| {
        let store = app.store();
        find(store, app.root().expect("mounted"), None, label).is_some_and(|n| store.shows(n))
    };
    let mut script = opened("adaptive", 1180, 2400);
    let app = drive(&script);
    assert!(laid(&app, "Inbox") && laid(&app, "Letter"), "side by side");
    then_click(&mut script, "Build is green");
    let app = drive(&script);
    assert_eq!(readout(&app, "detail shown"), "true");
    assert!(shows(
        &app,
        "All 412 tests pass on every target. Shipping tonight."
    ));
    then_click(&mut script, "Mailbox width");
    script.extend(key(KeyCode::Home));
    let app = drive(&script);
    shoot(&app, "adaptive-split");
    assert!(
        !laid(&app, "Inbox") && laid(&app, "Letter"),
        "narrow: the letter in front"
    );
    then_click(&mut script, "Back to inbox");
    let app = drive(&script);
    assert!(laid(&app, "Inbox") && !laid(&app, "Letter"), "back");
    assert_eq!(readout(&app, "detail shown"), "false");
}

/// The adaptive navigation sample turns its pages from its destinations,
/// keeps what a page holds across a switch, and moves its destinations into
/// a bar below the page when narrowed.
#[test]
fn adaptive_navigation_turns_its_pages_and_becomes_a_bar_when_narrow() {
    let tab = |app: &DrivenApp<Gallery>, label: &str| {
        let store = app.store();
        let node = find(store, app.root().expect("mounted"), Some(Role::Tab), label)
            .unwrap_or_else(|| panic!("no tab is labelled `{label}`"));
        store.world(node)
    };
    let click_tab = |script: &mut Vec<RawEvent>, label: &str| {
        let r = tab(&drive(script), label);
        script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
    };
    let mut script = opened("adaptive", 1180, 3200);
    let app = drive(&script);
    assert!(shows(&app, "Home page") && !shows(&app, "Search page"));
    let (home, search) = (tab(&app, "Home"), tab(&app, "Search"));
    assert!(
        search.y > home.y,
        "the destinations stand down a rail or a sidebar"
    );
    click_tab(&mut script, "Search");
    let app = drive(&script);
    assert_eq!(readout(&app, "destination"), "1");
    assert!(shows(&app, "Search page") && !shows(&app, "Home page"));
    click_tab(&mut script, "Home");
    then_click(&mut script, "Liked 0");
    click_tab(&mut script, "Plans");
    click_tab(&mut script, "Home");
    let app = drive(&script);
    assert!(shows(&app, "Liked 1"), "what the page held");
    shoot(&app, "adaptive-navigation-wide");
    then_click(&mut script, "Navigation width");
    script.extend(key(KeyCode::Home));
    let app = drive(&script);
    shoot(&app, "adaptive-navigation");
    let (home, plans) = (tab(&app, "Home"), tab(&app, "Plans"));
    assert!((home.y - plans.y).abs() < 0.5, "a bar: {home:?} {plans:?}");
    assert!(plans.x > home.x, "along it");
    let store = app.store();
    let page = find(store, app.root().unwrap(), None, "Home page").expect("the page");
    let page = store.world(page);
    assert!(
        home.y >= page.y + page.h - 1.0,
        "below the page: {home:?} {page:?}"
    );
}

/// The file tree page nests its flat entries, writes back what the user
/// selects and opens, reports the file opened and loads a folder's
/// thousand entries as it first opens.
#[test]
fn the_file_tree_selects_opens_and_loads_a_folder() {
    let row = |app: &DrivenApp<Gallery>, label: &str| {
        find(
            app.store(),
            app.root().expect("mounted"),
            Some(Role::TreeItem),
            label,
        )
    };
    let click_row = |script: &mut Vec<RawEvent>, label: &str| {
        let app = drive(script);
        let node = row(&app, label).unwrap_or_else(|| panic!("no row `{label}`"));
        let r = app.store().world(node);
        script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
    };
    let mut script = opened("file_tree", 1180, 900);
    let app = drive(&script);
    for label in ["viso", "src", "widgets", "button.rs", "assets", "README.md"] {
        assert!(row(&app, label).is_some(), "{label}");
    }
    assert!(row(&app, "logo.svg").is_none(), "under a closed folder");
    assert_eq!(readout(&app, "open folders"), "3");
    click_row(&mut script, "README.md");
    script.extend(key(KeyCode::Enter));
    let app = drive(&script);
    assert_eq!(readout(&app, "selected"), "1");
    assert_eq!(readout(&app, "opened"), "README.md");
    click_row(&mut script, "generated");
    script.extend(key(KeyCode::Right));
    let app = drive(&script);
    shoot(&app, "file-tree");
    assert_eq!(readout(&app, "open folders"), "4");
    assert!(row(&app, "part_0.rs").is_some(), "the entries that came");
    assert!(row(&app, "part_999.rs").is_none(), "virtual: not mounted");
}

/// The data grid page shows its orders virtually, activates the cell a row
/// is clicked in, and sorts by a header, keeping the selection on its order.
#[test]
fn the_data_grid_selects_activates_and_sorts_its_orders() {
    let at = |app: &DrivenApp<Gallery>, role: Option<Role>, label: &str| {
        let node = find(app.store(), app.root().expect("mounted"), role, label)
            .unwrap_or_else(|| panic!("no `{label}`"));
        let r = app.store().world(node);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    };
    let mut script = opened("data_grid", 1180, 900);
    let app = drive(&script);
    assert!(shows(&app, "#10000"), "the first order");
    assert!(!shows(&app, "#10999"), "virtual: not mounted");
    assert_eq!(readout(&app, "selected rows"), "none");
    script.extend(click(at(&app, None, "#10002")));
    script.extend(key(KeyCode::Enter));
    let app = drive(&script);
    assert_eq!(readout(&app, "selected rows"), "1, first 2");
    assert_eq!(readout(&app, "activated"), "#10002");
    let amount = at(&app, Some(Role::ColumnHeader), "Amount");
    script.extend(click(amount));
    let app = drive(&script);
    assert_eq!(readout(&app, "sorted by"), "Amount");
    script.extend(click(amount));
    let app = drive(&script);
    shoot(&app, "data-grid");
    assert_eq!(readout(&app, "sorted by"), "Amount, descending");
    assert_eq!(
        readout(&app, "selected rows"),
        "1, first 2",
        "the selection names the order, not the place it sorted to"
    );
}

/// The dock lays the editor's panels out in its groups: a press on a tab
/// shows its panel, a tab dragged near a group's edge splits it, and Gather
/// puts every panel in one group; each change the user makes is counted.
#[test]
fn the_dock_shows_moves_and_gathers_the_editors_panels() {
    let at = |app: &DrivenApp<Gallery>, role: Role, label: &str| {
        let node = find(app.store(), app.root().expect("mounted"), Some(role), label)
            .unwrap_or_else(|| panic!("no `{label}`"));
        app.store().world(node)
    };
    let middle = |r: viso::ui::Rect| (r.x + r.w * 0.5, r.y + r.h * 0.5);
    let mut script = opened("dock", 1180, 900);
    let app = drive(&script);
    assert_eq!(readout(&app, "groups"), "4");
    assert_eq!(readout(&app, "changes"), "0");
    assert!(shows(&app, "fn main() — drag a bar"), "main.rs is shown");
    assert!(!shows(&app, "pub mod widgets;"), "lib.rs waits behind it");
    script.extend(click(middle(at(&app, Role::Tab, "lib.rs"))));
    let app = drive(&script);
    assert!(shows(&app, "pub mod widgets;"), "lib.rs is shown");
    assert_eq!(readout(&app, "changes"), "1");
    // Problems, dragged near the bottom of the Files group, splits it.
    let from = middle(at(&app, Role::Tab, "Problems"));
    let files = at(&app, Role::TabPanel, "Files");
    let to = (files.x + files.w * 0.5, files.y + files.h - 12.0);
    script.push(mouse(from, PointerButtons::NONE, PointerPhase::Moved));
    script.push(mouse(from, PointerButtons::PRIMARY, PointerPhase::Down));
    script.push(redraw());
    for t in [0.25, 0.5, 1.0] {
        let p = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        script.push(mouse(p, PointerButtons::PRIMARY, PointerPhase::Moved));
        script.push(redraw());
    }
    script.push(mouse(to, PointerButtons::PRIMARY, PointerPhase::Up));
    script.extend(settle());
    let app = drive(&script);
    shoot(&app, "dock");
    assert_eq!(readout(&app, "groups"), "5");
    assert_eq!(readout(&app, "changes"), "2");
    let (files, problems) = (
        at(&app, Role::Tab, "Files"),
        at(&app, Role::Tab, "Problems"),
    );
    assert!(
        (files.x - problems.x).abs() < 1.0 && problems.y > files.y + 100.0,
        "Problems stands under Files: {files:?} {problems:?}"
    );
    then_click(&mut script, "Gather");
    let app = drive(&script);
    assert_eq!(readout(&app, "groups"), "1");
    assert_eq!(
        readout(&app, "changes"),
        "2",
        "a layout the page sets is not counted"
    );
    let tabs = [
        "Files", "main.rs", "lib.rs", "Console", "Problems", "Outline",
    ]
    .map(|title| at(&app, Role::Tab, title));
    assert!(
        tabs.windows(2)
            .all(|w| (w[0].y - w[1].y).abs() < 1.0 && w[0].x < w[1].x),
        "one strip, in the panels' order"
    );
}

/// The documents page renders its Markdown and HTML as headings and text,
/// and a task box ticked in the document rewrites the source it shows.
#[test]
fn the_documents_render_and_a_ticked_task_rewrites_the_source() {
    let mut script = opened("documents", 1180, 1500);
    let app = drive(&script);
    for title in [
        "Release notes",
        "What changed",
        "Before the release",
        "Weekly digest",
    ] {
        assert!(heading(&app, title), "the heading {title}");
    }
    assert!(shows(&app, "Small steps, every day."), "the HTML's quote");
    assert_eq!(readout(&app, "task boxes ticked"), "0");
    let store = app.store();
    let root = app.root().expect("mounted");
    let mut boxes = Vec::new();
    every(store, root, Role::CheckBox, &mut boxes);
    assert_eq!(boxes.len(), 3, "the three tasks");
    let r = store.world(boxes[1]);
    script.extend(click((r.x + r.w * 0.5, r.y + r.h * 0.5)));
    let app = drive(&script);
    shoot(&app, "documents");
    assert_eq!(readout(&app, "task boxes ticked"), "1");
    let store = app.store();
    let mut boxes = Vec::new();
    every(
        store,
        app.root().expect("mounted"),
        Role::CheckBox,
        &mut boxes,
    );
    let ticked: Vec<_> = boxes
        .iter()
        .map(|&b| store.semantic_state(b).and_then(|s| s.checked))
        .collect();
    assert_eq!(
        ticked,
        [Some(true), Some(true), Some(false)],
        "laid out again from the rewritten source"
    );
}

/// The shown nodes under `id` with `role`, in order.
fn every(store: &NodeStore, id: NodeId, role: Role, out: &mut Vec<NodeId>) {
    if store.hidden(id) {
        return;
    }
    if store.semantics(id).is_some_and(|s| s.role == role) {
        out.push(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    for kid in kids {
        every(store, kid, role, out);
    }
}

/// The tour walks its steps in a bubble beside each, and Done reports it
/// finished.
#[test]
fn the_tour_walks_its_steps_and_reports_when_done() {
    let dialog = |app: &DrivenApp<Gallery>, title: &str| {
        find(
            app.store(),
            app.root().expect("mounted"),
            Some(Role::Dialog),
            title,
        )
        .is_some()
    };
    let mut script = opened("notices", 1180, 1400);
    assert!(!dialog(&drive(&script), "Find anything"), "not running");
    then_click(&mut script, "Start the tour");
    let app = drive(&script);
    shoot(&app, "tour");
    assert!(dialog(&app, "Find anything"), "the first step");
    assert!(shows(&app, "1 of 3"));
    then_click(&mut script, "Next");
    assert!(dialog(&drive(&script), "Write a message"), "the second");
    then_click(&mut script, "Skip");
    let app = drive(&script);
    assert!(!dialog(&app, "Write a message"), "stopped");
    assert_eq!(readout(&app, "finished"), "0", "not finished");
    then_click(&mut script, "Start the tour");
    then_click(&mut script, "Next");
    then_click(&mut script, "Next");
    then_click(&mut script, "Done");
    let app = drive(&script);
    assert!(!dialog(&app, "Your account"), "the walk is over");
    assert_eq!(readout(&app, "finished"), "1", "and finished once");
}

/// The update banner's action reports in a toast, and its close button
/// takes it away.
#[test]
fn the_update_banner_acts_and_closes() {
    let mut script = opened("notices", 1180, 1600);
    assert!(shows(&drive(&script), "Update available"));
    then_click(&mut script, "Install");
    let app = drive(&script);
    shoot(&app, "banners");
    assert!(shows(&app, "Installing the update"), "the action reported");
    then_click(&mut script, "Dismiss");
    assert!(!shows(&drive(&script), "Update available"), "closed");
    then_click(&mut script, "Show the update again");
    assert!(shows(&drive(&script), "Update available"));
}

/// The progress page's placeholder shows its skeleton until loading is
/// turned off, then the profile it stood for.
#[test]
fn the_placeholder_shows_the_profile_once_loaded() {
    let mut script = opened("progress", 1180, 1400);
    let app = drive(&script);
    assert!(shows(&app, "Loading profile"), "the skeleton, as progress");
    assert!(!shows(&app, "Ada Lovelace"));
    then_click(&mut script, "Still loading");
    let app = drive(&script);
    shoot(&app, "placeholder");
    assert!(shows(&app, "Ada Lovelace"));
    assert!(!shows(&app, "Loading profile"));
}

/// The progress page's timeline moves an order on a step at a press.
#[test]
fn the_timeline_moves_on_a_step() {
    let state = |app: &DrivenApp<Gallery>, title: &str| {
        let store = app.store();
        let item = find(
            store,
            app.root().expect("mounted"),
            Some(Role::ListItem),
            title,
        )
        .unwrap_or_else(|| panic!("no entry `{title}`"));
        store
            .semantics(item)
            .and_then(|s| s.value.clone())
            .unwrap_or_default()
    };
    let mut script = opened("progress", 1180, 1800);
    let app = drive(&script);
    assert_eq!(state(&app, "Shipped"), "current");
    assert_eq!(state(&app, "Delivered"), "pending");
    then_click(&mut script, "Next step");
    let app = drive(&script);
    shoot(&app, "timeline");
    assert_eq!(state(&app, "Shipped"), "done");
    assert_eq!(state(&app, "Delivered"), "current");
}

/// The icons page draws each built-in glyph as an icon named for it.
#[test]
fn the_icons_page_draws_the_built_in_glyphs() {
    let script = opened("icons", 1180, 1400);
    let app = drive(&script);
    shoot(&app, "glyphs");
    for name in ["check", "chevron_down", "search", "more"] {
        let store = app.store();
        let icon = find(store, app.root().expect("mounted"), Some(Role::Image), name)
            .unwrap_or_else(|| panic!("no icon `{name}`"));
        let r = store.world(icon);
        assert_eq!((r.w, r.h), (24.0, 24.0), "`{name}` at the page's size");
    }
}

/// The theme page's switch draws the window dark and back.
#[test]
fn the_theme_switch_draws_the_window_dark() {
    let mut script = opened("theme", 1180, 760);
    then_click(&mut script, "Dark");
    let app = drive(&script);
    shoot(&app, "dark-theme");
    assert!(shows(&app, "dark"));
    let (w, _, bgra) = app.pixels().expect("a surface");
    // A pixel of the page, right of the sidebar near the top.
    let at = ((60 * w + 1100) * 4) as usize;
    let [b, g, r, _] = [bgra[at], bgra[at + 1], bgra[at + 2], bgra[at + 3]];
    assert!(r < 80 && g < 80 && b < 80, "the page is dark: {r} {g} {b}");
    then_click(&mut script, "Light");
    assert!(shows(&drive(&script), "light"));
}

/// The effect logs each settled count.
#[test]
fn an_effect_logs_each_new_count() {
    let mut script = opened("state", 1180, 760);
    then_click(&mut script, "Increase");
    then_click(&mut script, "Increase");
    let app = drive(&script);
    assert!(shows(&app, "count became 1") && shows(&app, "count became 2"));
}

/// A form with its fields filled in is complete and valid.
#[test]
fn a_filled_form_is_valid() {
    let mut script = opened("forms", 1180, 760);
    assert!(shows(&drive(&script), "no"));
    then_type(&mut script, "Name", "Ada Lovelace");
    then_type(&mut script, "Email", "ada@example.com");
    then_type(&mut script, "Password", "analytical1");
    then_type(&mut script, "Confirm password", "analytical1");
    then_click(&mut script, "I accept the terms");
    let app = drive(&script);
    shoot(&app, "form");
    assert!(shows(&app, "yes"), "complete and valid");
}

/// The home page at its wide size, held to a golden; `BLESS=1` writes it.
#[test]
fn the_home_page_matches_its_golden() {
    let app = drive(&opened("home", 1180, 760));
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    let image = Image::from_bgra8(w, h, &bgra);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/home.png");
    // Its text draws in the platform's fonts, so each platform has its own.
    viso_image::snapshot::golden::check_on_host(&path, &image, 0);
}

/// Renders the pages `PAGE` lists (`buttons` by default), after clicking
/// what `CLICK` lists, wide and narrow — `TALL` sets the narrow height — to
/// `$GALLERY_SHOTS`; run by name to look at a page.
#[test]
#[ignore = "renders pages to look at"]
fn shots() {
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

/// A click at `at` in window `window`.
fn click_in(window: WindowId, at: (f32, f32)) -> Vec<RawEvent> {
    let pointer = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            window,
            f64::from(at.0),
            f64::from(at.1),
            buttons,
            Modifiers::default(),
            phase,
        ))
    };
    vec![
        pointer(PointerButtons::NONE, PointerPhase::Moved),
        pointer(PointerButtons::PRIMARY, PointerPhase::Down),
        RawEvent::RedrawRequested { window },
        pointer(PointerButtons::PRIMARY, PointerPhase::Up),
    ]
}

#[test]
fn a_mini_program_opens_in_a_window_of_its_own_and_its_capsule_opens_and_closes() {
    let mut script = opened("windows", 1180, 760);
    then_click(&mut script, "Open Tally");
    then_click(&mut script, "Open Notes");
    let mut app = drive(&script);
    assert_eq!(app.window_count(), 3, "the gallery and two mini programs");
    assert!(
        find(
            app.store_at(1),
            app.root_at(1).unwrap(),
            Some(Role::Heading),
            "Tally"
        )
        .is_some(),
        "the first opened holds Tally"
    );

    // The ••• of Tally's capsule opens the next program, once.
    let tally = app.window_id_at(1);
    let store = app.store_at(1);
    let more = find(
        store,
        app.root_at(1).unwrap(),
        Some(Role::Button),
        "Open the next mini program",
    )
    .expect("the capsule has a menu button");
    let r = store.world(more);
    app.step(click_in(tally, (r.x + r.w * 0.5, r.y + r.h * 0.5)), 4);
    app.settle(4);
    assert_eq!(app.window_count(), 4, "one more window for one click");

    // The ✕ of Tally's capsule closes Tally's window alone.
    let store = app.store_at(1);
    let close = find(
        store,
        app.root_at(1).unwrap(),
        Some(Role::Button),
        "Close the mini program",
    )
    .expect("the capsule has a close button");
    let r = store.world(close);
    app.step(click_in(tally, (r.x + r.w * 0.5, r.y + r.h * 0.5)), 4);
    app.settle(4);
    assert_eq!(app.window_count(), 3);
    assert!(
        find(
            app.store_at(1),
            app.root_at(1).unwrap(),
            Some(Role::Heading),
            "Notes"
        )
        .is_some(),
        "Notes is left"
    );

    // The page's last button closes the rest.
    let store = app.store();
    let all = find(store, app.root().unwrap(), None, "Close them all").expect("shown");
    let r = store.world(all);
    app.step(click_in(WIN, (r.x + r.w * 0.5, r.y + r.h * 0.5)), 4);
    app.settle(4);
    assert_eq!(app.window_count(), 1);
}

#[test]
fn an_assistive_click_opens_a_mini_program() {
    let mut app = viso::__test_support::drive_accessible::<Gallery>(STEP);
    app.step(
        [RawEvent::OpenUrl {
            url: "gallery://windows".into(),
        }],
        4,
    );
    app.settle(4);
    assert!(app.click("Open Weather"), "the button is published");
    assert_eq!(app.window_count(), 2);
}
