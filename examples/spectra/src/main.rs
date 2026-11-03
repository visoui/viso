//! Spectra: a showcase of what Viso's renderer draws, written in `.vs`.

use viso::prelude::*;

struct Spectra;

impl Application for Spectra {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Spectra
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Spectra".to_owned(),
            size: (1200.0, 780.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

fn main() {
    viso::run::<Spectra>();
}

#[cfg(test)]
mod tests;
