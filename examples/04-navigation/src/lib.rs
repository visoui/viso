//! A mail app's navigation: the routes are a Rust enum, the router view keeps
//! a page per route on its back stack, and the `.vs` shell reads and drives
//! it as a `Navigator<Route>`. The shell opens a `mail://` link's page over
//! the inbox, the system back action pops a page unless the shell keeps it,
//! and the inbox keeps its state under every page pushed over it.

use viso::native::{NativeData, NativeLibrary};
use viso::prelude::*;

/// A page of the app.
#[derive(Debug, Clone, PartialEq, NativeData)]
#[native(path = "mail::Route")]
pub enum Route {
    Inbox,
    Message { id: i64 },
    Settings,
}

/// The app's native libraries: the route enum its views import.
pub static NATIVES: &[&NativeLibrary] = &[&MAIL];

static MAIL: NativeLibrary = NativeLibrary {
    path: "mail",
    version: 1,
    functions: &[],
    types: &[Route::TYPE],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// The app: the shell over the router view.
pub struct Mail;

impl Application for Mail {
    fn new(cx: &mut AppCx) -> Self {
        // The faces in `assets/fonts/`, if it holds any; text draws in the
        // platform's fonts otherwise.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Mail
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let nav = cx.handle();
        let router = router_view(
            Route::Inbox,
            routes! {
                Route::Inbox => viso::view!("inbox.vs"),
                Route::Message { id } => viso::view!("message.vs", id: *id),
                Route::Settings => viso::view!("settings.vs"),
            },
        )
        .navigator(nav);
        viso::view!("shell.vs", nav: router)(cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }
}
