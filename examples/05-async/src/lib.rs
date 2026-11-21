//! Async: a task a view starts to fetch a quote, a later start
//! superseding one still running, and the view while it waits.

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
            title: "Async".to_owned(),
            size: (480.0, 360.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}
