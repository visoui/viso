//! The gallery: a page for every built-in widget and framework feature.
//!
//! The pages are the routes of a typed router: the `.vs` shell lists them in
//! a sidebar beside the page shown on a wide window, and pushes one over the
//! list on a narrow one; a `gallery://<page>` link opens its page.

use viso::native::{NativeData, NativeLibrary};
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

/// The app's native libraries: the route enum its views import.
pub static NATIVES: &[&NativeLibrary] = &[&GALLERY];

static GALLERY: NativeLibrary = NativeLibrary {
    path: "gallery",
    version: 1,
    functions: &[],
    types: &[Route::TYPE],
    traits: &[],
    derives: &[],
    widgets: &[],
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

    fn on_open_url(&mut self, cx: &mut EventCx<'_>, url: &str) {
        let (Some(nav), Some(route)) = (self.nav, Route::parse(url)) else {
            return;
        };
        // A link opens its page over the home page, whatever showed before.
        nav.reset(cx, Route::Home);
        if route != Route::Home {
            nav.push(cx, route);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Route;

    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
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
