//! Lists: a short list keyed by name that adds and removes rows in
//! place, and a virtual list of ten thousand rows that mounts only those
//! in view.

use viso::prelude::*;

/// The app: its own face, so text measures the same on every host, and
/// the view in `app.vs`.
pub struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!());
        App
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Lists".to_owned(),
            size: (520.0, 600.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}
