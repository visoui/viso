use viso::prelude::*;

/// The app, whose view is `app.vs`.
pub struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        // Text renders with the faces in `assets/fonts/`, the same on every
        // platform and in headless snapshots; while it holds none, in the
        // platform's fonts.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        // The game steps on the rigid-body server `Viso.toml` names.
        viso_game_view::install_plugin(|| Box::new(viso_game_rigid::RigidPhysics));
        App
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Ember Isle".to_owned(),
            size: (1200.0, 720.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}
