//! Viso Vector Map: OpenStreetMap's vector tiles, drawn by Viso in the
//! app's own style, a page written in `.vs` over the app's map widget.
//!
//! The tiles are the Shortbread tiles vector.openstreetmap.org serves:
//! the map's data, not pictures of it. [`style`] decides how they look, in
//! three themes — Streets, Light and Dark — and extras/map's view draws
//! them: crisp at every zoom and turn, labels upright and in the reader's
//! language, buildings standing when the map leans.
//!
//! ```sh
//! cargo run --release --manifest-path examples/osm-vector/Cargo.toml
//! cargo run --release --manifest-path examples/osm-vector/Cargo.toml -- 35.6595,139.7005,16
//! ```
//!
//! `lat,lon[,zoom]` on the command line (or the `MAP_CENTER` launch
//! variable) says where the map opens; London otherwise. `MAP_TILES`
//! names another server of Shortbread tiles.
//!
//! Map data © OpenStreetMap contributors, available under the Open
//! Database Licence. Icons from Maki, CC0.

mod icons;
mod map;
pub mod style;

use viso::native::{NativeData, NativeLibrary, NativeWidget, WidgetImpl};
use viso::prelude::*;

pub use map::{VectorMap, View};

/// The app's native libraries: what its views import from `vector`.
pub static NATIVES: &[&NativeLibrary] = &[&VECTOR];

/// The app's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[WidgetImpl {
    name: "VectorMap",
    new: || Box::<VectorMap>::default(),
}];

static VECTOR: NativeLibrary = NativeLibrary {
    path: "vector",
    version: 1,
    functions: &[],
    types: &[View::TYPE],
    traits: &[],
    derives: &[],
    widgets: &[NativeWidget::rust("VectorMap")
        .properties(&[&map::PROPERTIES])
        .events(&[&map::EVENTS])],
    session: None,
};

/// Where the map opens without being told: central London.
const LONDON: (f64, f64, f64) = (51.5072, -0.1276, 14.0);

/// The app: the page, opening where it was told.
pub struct VectorMaps {
    start: (f64, f64, f64),
}

impl Application for VectorMaps {
    fn new(_cx: &mut AppCx) -> Self {
        let start = std::env::args()
            .skip(1)
            .find(|arg| !arg.starts_with("--"))
            .or_else(|| viso::platform::launch_var("MAP_CENTER"))
            .and_then(|s| center_of(&s))
            .unwrap_or(LONDON);
        VectorMaps { start }
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Viso Vector Map".to_owned(),
            size: (1280.0, 820.0),
            // On a Mac the map reaches the window's top, the system's
            // buttons over it in the page's own title bar; elsewhere the
            // window keeps the framework's caption and its buttons.
            caption: !cfg!(target_os = "macos"),
            // On a phone the map fills the screen, under its bars.
            edge_to_edge: true,
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let (lat, lon, zoom) = self.start;
        viso::view!("app.vs", lat: lat, lon: lon, zoom: zoom)(cx);
    }
}

/// `lat,lon` or `lat,lon,zoom`.
fn center_of(text: &str) -> Option<(f64, f64, f64)> {
    let mut parts = text.split(',').map(|p| p.trim().parse::<f64>());
    let lat = parts.next()?.ok()?;
    let lon = parts.next()?.ok()?;
    let zoom = match parts.next() {
        Some(z) => z.ok()?,
        None => 15.0,
    };
    ((-85.0..=85.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((
        lat,
        lon,
        zoom.clamp(1.0, 20.0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema() {
        viso::native::check(NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(NATIVES, WIDGETS);
    }

    #[test]
    fn a_center_reads_from_its_text() {
        assert_eq!(
            center_of("48.8584, 2.2945, 16"),
            Some((48.8584, 2.2945, 16.0))
        );
        assert_eq!(center_of("35.68,139.76").unwrap().2, 15.0);
        assert!(center_of("91,0").is_none());
        assert!(center_of("Paris").is_none());
    }
}
