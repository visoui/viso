//! Viso Maps: the world from OpenStreetMap's own services, a page written
//! in `.vs` over the app's own map widget.
//!
//! The map is OpenStreetMap's standard tile layer ([`OsmMap`]). Search
//! finds places with Nominatim, the categories find places nearby with the
//! Overpass API, and a long press drops a pin and looks up its address.
//! A place's card says what and where it is, its hours, web site and
//! phone, how far it is from the view's center, and links to it on
//! openstreetmap.org.
//!
//! ```sh
//! cargo run --release --manifest-path examples/osm-map/Cargo.toml
//! cargo run --release --manifest-path examples/osm-map/Cargo.toml -- 48.8584,2.2945,16
//! ```
//!
//! `lat,lon[,zoom]` on the command line (or the `MAP_CENTER` launch
//! variable) says where the map opens; London otherwise.
//!
//! Map data © OpenStreetMap contributors, available under the Open
//! Database Licence.

mod map;
mod osm;

use viso::native::{NativeData, NativeLibrary, NativeWidget, WidgetImpl, native};
use viso::prelude::*;

pub use map::OsmMap;
pub use osm::{Camera, Place, Spot};

/// The app's native libraries: what its views import from `osm`.
pub static NATIVES: &[&NativeLibrary] = &[&OSM];

/// The app's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[WidgetImpl {
    name: "OsmMap",
    new: || Box::<OsmMap>::default(),
}];

static OSM: NativeLibrary = NativeLibrary {
    path: "osm",
    version: 1,
    functions: &[
        // The places a query names, those near the view first (Nominatim).
        native!(task "search" async |_cx, query: String, lat: f64, lon: f64, zoom: f64| -> Result<Vec<Place>, String> {
            Ok(async move { Ok(osm::search(query, lat, lon, zoom).await) })
        })
        .requires(&["network.http"]),
        // The address at a point (Nominatim).
        native!(task "reverse" async |_cx, lat: f64, lon: f64| -> Result<Place, String> {
            Ok(async move { Ok(osm::reverse(lat, lon).await) })
        })
        .requires(&["network.http"]),
        // The places of a category around a point (Overpass).
        native!(task "nearby" async |_cx, kind: String, lat: f64, lon: f64, zoom: f64| -> Result<Vec<Place>, String> {
            Ok(async move { Ok(osm::nearby(kind, lat, lon, zoom).await) })
        })
        .requires(&["network.http"]),
        // How far apart two points are, as the page says it.
        native!(fn "distance" |_cx, lat1: f64, lon1: f64, lat2: f64, lon2: f64| -> String {
            Ok(osm::distance(osm::meters(lat1, lon1, lat2, lon2)))
        }),
        // A point as the page shows it.
        native!(fn "coordinates" |_cx, lat: f64, lon: f64| -> String {
            Ok(osm::coordinates(lat, lon))
        }),
        // The point on openstreetmap.org.
        native!(fn "link" |_cx, lat: f64, lon: f64, zoom: f64| -> String {
            Ok(osm::link(lat, lon, zoom))
        }),
    ],
    types: &[Place::TYPE, Spot::TYPE, Camera::TYPE],
    traits: &[],
    derives: &[],
    widgets: &[NativeWidget::rust("OsmMap")
        .properties(&[&map::PROPERTIES])
        .events(&[&map::EVENTS])],
    session: None,
};

/// Where the map opens without being told: central London.
const LONDON: Camera = Camera {
    lat: 51.5074,
    lon: -0.1278,
    zoom: 13.0,
    bearing: 0.0,
};

/// The app: the page, opening where it was told.
pub struct Maps {
    start: Camera,
}

impl Application for Maps {
    fn new(cx: &mut AppCx) -> Self {
        // The faces in `assets/fonts/`, if it holds any; text draws in the
        // platform's fonts otherwise.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        let start = std::env::args()
            .skip(1)
            .find(|arg| !arg.starts_with("--"))
            .or_else(|| viso::platform::launch_var("MAP_CENTER"))
            .and_then(|s| center_of(&s))
            .unwrap_or(LONDON);
        Maps { start }
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Viso Maps".to_owned(),
            size: (1280.0, 820.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let Camera { lat, lon, zoom, .. } = self.start;
        viso::view!("app.vs", lat: lat, lon: lon, zoom: zoom)(cx);
    }
}

/// `lat,lon` or `lat,lon,zoom`.
fn center_of(text: &str) -> Option<Camera> {
    let mut parts = text.split(',').map(|p| p.trim().parse::<f64>());
    let lat = parts.next()?.ok()?;
    let lon = parts.next()?.ok()?;
    let zoom = match parts.next() {
        Some(z) => z.ok()?,
        None => 15.0,
    };
    ((-85.0..=85.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some(Camera {
        lat,
        lon,
        zoom: zoom.clamp(1.0, 19.0),
        bearing: 0.0,
    })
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
        let c = center_of("48.8584, 2.2945, 16").unwrap();
        assert_eq!((c.lat, c.lon, c.zoom), (48.8584, 2.2945, 16.0));
        assert_eq!(center_of("35.68,139.76").unwrap().zoom, 15.0);
        assert!(center_of("91,0").is_none());
        assert!(center_of("Paris").is_none());
    }
}
