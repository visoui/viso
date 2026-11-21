//! Layout: a page of a header, a sidebar beside the content, and a
//! footer, built from rows, columns, a grid, a wrap and a stack.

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
            title: "Layout".to_owned(),
            size: (720.0, 560.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}
