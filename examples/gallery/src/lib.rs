//! The gallery: a page for every built-in widget and framework feature.
//!
//! The pages are the routes of a typed router: the `.vs` shell lists them in
//! a sidebar beside the page shown on a wide window, and pushes one over the
//! list on a narrow one; a `gallery://<page>` link opens its page. The
//! menu bar's Go menu opens the home page, goes back, and opens any page.

mod windows;

use viso::native::{NativeData, NativeLibrary, NativeWidget, WidgetImpl};
use viso::platform::{Accel, Menu, MenuCommandId, SystemAction};
use viso::prelude::*;

/// A page of the gallery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, NativeData)]
#[native(path = "gallery::Route")]
pub enum Route {
    Home,
    Buttons,
    Toggles,
    Chips,
    Sliders,
    Choices,
    TextFields,
    ColorPicking,
    Dates,
    Forms,
    Flex,
    WrapGrid,
    Stack,
    Scroll,
    VirtualList,
    LazyGrid,
    Pager,
    Splitter,
    Adaptive,
    Tabs,
    Dock,
    DataGrid,
    FileTree,
    Viewer,
    Gestures,
    DragDrop,
    Menus,
    Dialogs,
    Notices,
    Windows,
    Typography,
    RichText,
    Documents,
    Images,
    Icons,
    Avatars,
    Progress,
    Video,
    Shader,
    Materials,
    Transitions,
    Animations,
    ReducedMotion,
    State,
    Tasks,
    Resources,
    Persistence,
    I18n,
    Theme,
    Environment,
    Semantics,
    Focus,
}

/// Each page's name in a `gallery://` link.
pub const PAGES: &[(&str, Route)] = &[
    ("buttons", Route::Buttons),
    ("toggles", Route::Toggles),
    ("chips", Route::Chips),
    ("sliders", Route::Sliders),
    ("choices", Route::Choices),
    ("text_fields", Route::TextFields),
    ("color", Route::ColorPicking),
    ("dates", Route::Dates),
    ("forms", Route::Forms),
    ("flex", Route::Flex),
    ("wrap_grid", Route::WrapGrid),
    ("stack", Route::Stack),
    ("scroll", Route::Scroll),
    ("virtual_list", Route::VirtualList),
    ("lazy_grid", Route::LazyGrid),
    ("pager", Route::Pager),
    ("splitter", Route::Splitter),
    ("adaptive", Route::Adaptive),
    ("tabs", Route::Tabs),
    ("dock", Route::Dock),
    ("data_grid", Route::DataGrid),
    ("file_tree", Route::FileTree),
    ("viewer", Route::Viewer),
    ("gestures", Route::Gestures),
    ("drag_drop", Route::DragDrop),
    ("menus", Route::Menus),
    ("dialogs", Route::Dialogs),
    ("notices", Route::Notices),
    ("windows", Route::Windows),
    ("typography", Route::Typography),
    ("rich_text", Route::RichText),
    ("documents", Route::Documents),
    ("images", Route::Images),
    ("icons", Route::Icons),
    ("avatars", Route::Avatars),
    ("progress", Route::Progress),
    ("video", Route::Video),
    ("shader", Route::Shader),
    ("materials", Route::Materials),
    ("transitions", Route::Transitions),
    ("animations", Route::Animations),
    ("reduced_motion", Route::ReducedMotion),
    ("state", Route::State),
    ("tasks", Route::Tasks),
    ("resources", Route::Resources),
    ("persistence", Route::Persistence),
    ("i18n", Route::I18n),
    ("theme", Route::Theme),
    ("environment", Route::Environment),
    ("semantics", Route::Semantics),
    ("focus", Route::Focus),
];

impl Route {
    /// The page a `gallery://<page>` link names; `gallery://` alone is the
    /// home page.
    pub fn parse(url: &str) -> Option<Route> {
        let name = url.strip_prefix("gallery://")?.trim_end_matches('/');
        if name.is_empty() || name == "home" {
            return Some(Route::Home);
        }
        PAGES
            .iter()
            .find(|(slug, _)| *slug == name)
            .map(|(_, route)| *route)
    }
}

/// The pages by category, with their titles, in the sidebar's order.
pub const SECTIONS: &[(&str, &[(&str, Route)])] = &[
    (
        "Controls",
        &[
            ("Buttons", Route::Buttons),
            ("Toggles", Route::Toggles),
            ("Chips", Route::Chips),
            ("Sliders & steppers", Route::Sliders),
            ("Choices", Route::Choices),
            ("Text fields", Route::TextFields),
            ("Color picker", Route::ColorPicking),
            ("Dates & times", Route::Dates),
            ("Forms", Route::Forms),
        ],
    ),
    (
        "Containers & layout",
        &[
            ("Row, Column & Flex", Route::Flex),
            ("Wrap & Grid", Route::WrapGrid),
            ("Stack & Absolute", Route::Stack),
            ("Scroll", Route::Scroll),
            ("Virtual list", Route::VirtualList),
            ("Lazy grid", Route::LazyGrid),
            ("Pager & carousel", Route::Pager),
            ("Splitter", Route::Splitter),
            ("Adaptive layout", Route::Adaptive),
            ("Tabs & disclosure", Route::Tabs),
            ("Dock", Route::Dock),
            ("Data grid", Route::DataGrid),
            ("File tree", Route::FileTree),
            ("Interactive viewer", Route::Viewer),
            ("Gestures", Route::Gestures),
            ("Drag & drop", Route::DragDrop),
        ],
    ),
    (
        "Overlays",
        &[
            ("Menus", Route::Menus),
            ("Dialogs & sheets", Route::Dialogs),
            ("Toasts & tooltips", Route::Notices),
            ("Windows", Route::Windows),
        ],
    ),
    (
        "Content",
        &[
            ("Typography", Route::Typography),
            ("Rich text & links", Route::RichText),
            ("Documents", Route::Documents),
            ("Images", Route::Images),
            ("Icons", Route::Icons),
            ("Avatars & badges", Route::Avatars),
            ("Progress", Route::Progress),
            ("Video", Route::Video),
            ("Shader view", Route::Shader),
            ("Materials", Route::Materials),
        ],
    ),
    (
        "Motion & state",
        &[
            ("Transitions", Route::Transitions),
            ("Animations", Route::Animations),
            ("Reduced motion", Route::ReducedMotion),
            ("State & effects", Route::State),
            ("Tasks & timers", Route::Tasks),
            ("Resources", Route::Resources),
            ("Persistence", Route::Persistence),
            ("Language & direction", Route::I18n),
            ("Theme", Route::Theme),
            ("Environment", Route::Environment),
        ],
    ),
    (
        "Accessibility",
        &[
            ("Semantics", Route::Semantics),
            ("Focus & keyboard", Route::Focus),
        ],
    ),
];

const HOME: MenuCommandId = MenuCommandId(1);
const BACK: MenuCommandId = MenuCommandId(2);
/// The command of the first page in [`SECTIONS`]; each next page's is one more.
const FIRST_PAGE: u32 = 100;

/// The pages in [`SECTIONS`], in order: the `n`th is command `FIRST_PAGE + n`.
fn menu_pages() -> impl Iterator<Item = Route> {
    SECTIONS
        .iter()
        .flat_map(|(_, pages)| pages.iter().map(|&(_, route)| route))
}

/// The menu bar: the app's own menu (File off Apple systems), Edit, Go with
/// a submenu of pages per category, and Window on macOS.
fn menu_bar() -> Menu {
    let mut command = FIRST_PAGE;
    let sections = SECTIONS.iter().map(|(category, pages)| {
        Menu::sub(
            *category,
            pages.iter().map(|&(title, _)| {
                command += 1;
                Menu::item_plain(title, MenuCommandId(command - 1))
            }),
        )
    });
    let go = Menu::sub(
        "Go",
        [
            Menu::item(
                "Home",
                HOME,
                Accel {
                    shift: true,
                    ..Accel::primary("h")
                },
            ),
            Menu::item("Back", BACK, Accel::primary("[")),
            Menu::Line,
        ]
        .into_iter()
        .chain(sections.collect::<Vec<_>>()),
    );
    let edit = Menu::sub(
        "Edit",
        [
            Menu::system(SystemAction::Cut),
            Menu::system(SystemAction::Copy),
            Menu::system(SystemAction::Paste),
        ],
    );
    let items = if cfg!(target_os = "macos") {
        vec![
            Menu::sub(
                "Viso Gallery",
                [
                    Menu::system(SystemAction::Hide),
                    Menu::Line,
                    Menu::system(SystemAction::Quit),
                ],
            ),
            edit,
            go,
            Menu::sub(
                "Window",
                [
                    Menu::system(SystemAction::Minimize),
                    Menu::system(SystemAction::CloseWindow),
                ],
            ),
        ]
    } else {
        vec![
            Menu::sub(
                "File",
                [
                    Menu::system(SystemAction::CloseWindow),
                    Menu::system(SystemAction::Quit),
                ],
            ),
            edit,
            go,
        ]
    };
    Menu::Main { items }
}

/// Show `route` over the home page, whatever showed before.
fn open(nav: Navigator<Route>, cx: &mut EventCx<'_>, route: Route) {
    nav.reset(cx, Route::Home);
    if route != Route::Home {
        nav.push(cx, route);
    }
}

/// The app's native libraries: the route enum its views import, and the
/// widget opening windows.
pub static NATIVES: &[&NativeLibrary] = &[&GALLERY];

/// The app's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[WidgetImpl {
    name: "MiniPrograms",
    new: || Box::<windows::MiniPrograms>::default(),
}];

static GALLERY: NativeLibrary = NativeLibrary {
    path: "gallery",
    version: 1,
    functions: &[],
    types: &[Route::TYPE],
    traits: &[],
    derives: &[],
    widgets: &[NativeWidget::rust("MiniPrograms")],
    session: None,
};

/// The app: the shell over the router, the navigator kept for links.
pub struct Gallery {
    nav: Option<Navigator<Route>>,
}

impl Application for Gallery {
    fn new(cx: &mut AppCx) -> Self {
        // A face of its own, so its text measures and draws the same on every
        // host, headless included.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Gallery { nav: None }
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Viso Gallery".to_owned(),
            size: (1180.0, 760.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let nav = cx.handle();
        self.nav = Some(nav);
        let router = router_view(
            Route::Home,
            routes! {
                Route::Home => viso::view!("home.vs", nav: nav),
                Route::Buttons => viso::view!("pages/buttons.vs"),
                Route::Toggles => viso::view!("pages/toggles.vs"),
                Route::Chips => viso::view!("pages/chips.vs"),
                Route::Sliders => viso::view!("pages/sliders.vs"),
                Route::Choices => viso::view!("pages/choices.vs"),
                Route::TextFields => viso::view!("pages/text_fields.vs"),
                Route::ColorPicking => viso::view!("pages/color.vs"),
                Route::Dates => viso::view!("pages/dates.vs"),
                Route::Forms => viso::view!("pages/forms.vs"),
                Route::Flex => viso::view!("pages/flex.vs"),
                Route::WrapGrid => viso::view!("pages/wrap_grid.vs"),
                Route::Stack => viso::view!("pages/stack.vs"),
                Route::Scroll => viso::view!("pages/scroll.vs"),
                Route::VirtualList => viso::view!("pages/virtual_list.vs"),
                Route::LazyGrid => viso::view!("pages/lazy_grid.vs"),
                Route::Pager => viso::view!("pages/pager.vs"),
                Route::Splitter => viso::view!("pages/splitter.vs"),
                Route::Adaptive => viso::view!("pages/adaptive.vs"),
                Route::Tabs => viso::view!("pages/tabs.vs"),
                Route::Dock => viso::view!("pages/dock.vs"),
                Route::DataGrid => viso::view!("pages/data_grid.vs"),
                Route::FileTree => viso::view!("pages/file_tree.vs"),
                Route::Viewer => viso::view!("pages/viewer.vs"),
                Route::Gestures => viso::view!("pages/gestures.vs"),
                Route::DragDrop => viso::view!("pages/drag_drop.vs"),
                Route::Menus => viso::view!("pages/menus.vs"),
                Route::Dialogs => viso::view!("pages/dialogs.vs"),
                Route::Notices => viso::view!("pages/notices.vs"),
                Route::Windows => viso::view!("pages/windows.vs"),
                Route::Typography => viso::view!("pages/typography.vs"),
                Route::RichText => viso::view!("pages/rich_text.vs"),
                Route::Documents => viso::view!("pages/documents.vs"),
                Route::Images => viso::view!("pages/images.vs"),
                Route::Icons => viso::view!("pages/icons.vs"),
                Route::Avatars => viso::view!("pages/avatars.vs"),
                Route::Progress => viso::view!("pages/progress.vs"),
                Route::Video => viso::view!("pages/video.vs"),
                Route::Shader => viso::view!("pages/shader.vs"),
                Route::Materials => viso::view!("pages/materials.vs"),
                Route::Transitions => viso::view!("pages/transitions.vs"),
                Route::Animations => viso::view!("pages/animations.vs"),
                Route::ReducedMotion => viso::view!("pages/reduced_motion.vs"),
                Route::State => viso::view!("pages/state.vs"),
                Route::Tasks => viso::view!("pages/tasks.vs"),
                Route::Resources => viso::view!("pages/resources.vs"),
                Route::Persistence => viso::view!("pages/persistence.vs"),
                Route::I18n => viso::view!("pages/i18n.vs"),
                Route::Theme => viso::view!("pages/theme.vs"),
                Route::Environment => viso::view!("pages/environment.vs"),
                Route::Semantics => viso::view!("pages/semantics.vs"),
                Route::Focus => viso::view!("pages/focus.vs"),
            },
        )
        .navigator(nav);
        viso::view!("shell.vs", nav: router)(cx);
    }

    fn menu(&self) -> Option<Menu> {
        Some(menu_bar())
    }

    fn on_menu_command(&mut self, cx: &mut EventCx<'_>, command: MenuCommandId) {
        let Some(nav) = self.nav else {
            return;
        };
        match command {
            HOME => open(nav, cx, Route::Home),
            BACK => {
                nav.pop(cx);
            }
            MenuCommandId(n) => {
                if let Some(route) = n
                    .checked_sub(FIRST_PAGE)
                    .and_then(|i| menu_pages().nth(i as usize))
                {
                    open(nav, cx, route);
                }
            }
        }
    }

    fn on_open_url(&mut self, cx: &mut EventCx<'_>, url: &str) {
        if let (Some(nav), Some(route)) = (self.nav, Route::parse(url)) {
            open(nav, cx, route);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PAGES, Route, menu_pages};

    #[test]
    fn the_go_menu_lists_every_page_once() {
        let listed: Vec<Route> = menu_pages().collect();
        let pages: Vec<Route> = PAGES.iter().map(|&(_, route)| route).collect();
        assert_eq!(listed, pages);
    }

    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(super::NATIVES, super::WIDGETS);
    }

    #[test]
    fn a_link_names_its_page() {
        assert_eq!(Route::parse("gallery://"), Some(Route::Home));
        assert_eq!(Route::parse("gallery://buttons"), Some(Route::Buttons));
        assert_eq!(Route::parse("gallery://data_grid/"), Some(Route::DataGrid));
        assert_eq!(Route::parse("gallery://nothing"), None);
        assert_eq!(Route::parse("mail://buttons"), None);
    }
}
