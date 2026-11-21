//! A form: text fields bound to a record, each field's problem computed
//! from it, and a submit enabled once the form is complete and valid.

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
            title: "Sign up".to_owned(),
            size: (480.0, 520.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}
