//! State: a counter whose computed values and effect follow it, and a
//! basket of records whose total follows its rows.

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
            title: "State".to_owned(),
            size: (480.0, 420.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}
