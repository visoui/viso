//! `VectorMap`: OpenStreetMap's vector tiles drawn by extras/map's view in
//! this app's own style, as a widget `.vs` views name.
//!
//! The tiles are the Shortbread tiles vector.openstreetmap.org serves,
//! fetched through viso-tiles and kept in a disk cache. The page gives the
//! place the map opens on (`start_lat`, `start_lon`, `start_zoom`), the
//! theme (`theme`: `"streets"`, `"light"` or `"dark"`), the labels'
//! language (`lang`: `"local"` or `"en"`), and counters that ask for a move
//! each time they change: `zoom` steps in or out, `north` turns back to
//! north and flat, `tilt` leans the map to see the buildings stand or lays
//! it flat again. It reports where it came to rest.

use std::cell::Cell;
use std::rc::Rc;

use viso::native::{
    NativeData, NativeValue, RustWidget, StateCells, Value, WidgetEvent, WidgetEvents,
    WidgetProperty,
};
use viso::ui::{
    BuildCx, NodeId, Sizing, StateId, StateStore, StateValue, StateWriter, StructureCx,
};
use viso_map::{Camera, LngLat, MapHandle, ServiceError, TileId, map_view};
use viso_tiles::{TileSource as _, XyzSource};

use crate::icons;
use crate::style::{Theme, style};

/// Its own properties, by place.
pub static PROPERTIES: [WidgetProperty; 8] = [
    WidgetProperty::new("start_lat", "F64"),
    WidgetProperty::new("start_lon", "F64"),
    WidgetProperty::new("start_zoom", "F64"),
    WidgetProperty::new("theme", "String"),
    WidgetProperty::new("lang", "String"),
    WidgetProperty::new("zoom", "I64"),
    WidgetProperty::new("north", "I64"),
    WidgetProperty::new("tilt", "I64"),
];
const START_LAT: usize = 0;
const START_LON: usize = 1;
const START_ZOOM: usize = 2;
const THEME: usize = 3;
const LANG: usize = 4;
const ZOOM: usize = 5;
const NORTH: usize = 6;
const TILT: usize = 7;

/// Its own events, by place.
pub static EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("moved", "vector::Camera")];
const MOVED: usize = 0;

/// OpenStreetMap's Shortbread vector tiles. The `MAP_TILES` launch
/// variable names another server of the same schema.
const TILES: &str = "https://vector.openstreetmap.org/shortbread_v1/{z}/{x}/{y}.mvt";
/// The deepest level the tiles have; the view draws deeper from these.
const MAX_ZOOM: u8 = 14;
/// How far the map leans to show the buildings standing, in degrees.
const LEAN: f64 = 55.0;

/// Where the map looks: its center, zoom and bearing.
#[derive(Debug, Clone, Copy, PartialEq, NativeData)]
#[native(path = "vector::Camera")]
pub struct View {
    pub lat: f64,
    pub lon: f64,
    pub zoom: f64,
    pub bearing: f64,
}

/// A map's state between the values its view sets.
#[derive(Default)]
pub struct VectorMap {
    map: Option<MapHandle>,
    start: Option<Camera>,
    theme: Option<Theme>,
    /// The counters' last values; the first of each is where counting starts.
    zoom: Option<i64>,
    north: Option<i64>,
    tilt: Option<i64>,
}

impl RustWidget for VectorMap {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        let map = cx.handle::<MapHandle>();
        // Where the camera came to rest, and the cell that says it did: the
        // map tells it inside its own hook, which reports it once out.
        let rested = Rc::new(Cell::new(None::<Camera>));
        let settled: StateId = cx.state(StateValue::Int(0));
        let told = Rc::clone(&rested);
        let count = Cell::new(0);
        map_view(tiles())
            .source_zooms(0, MAX_ZOOM)
            .camera(Camera::new(LngLat::new(0.0, 20.0), 2.0))
            .style(style(self.theme.unwrap_or(Theme::Streets)))
            .icons(icons::icon_set())
            .size(Sizing::fill())
            .label("Map")
            .handle(map)
            .on_viewport(move |w: &mut dyn StateWriter, camera: &Camera| {
                told.set(Some(*camera));
                count.set(count.get() + 1);
                w.set(settled, StateValue::Int(count.get()));
            })
            .build(cx);
        let moved = events.clone();
        cx.structure(|s| {
            s.store.add_structure_hook(node, [settled], move |s, _| {
                if let Some(camera) = rested.take() {
                    let cells: &mut dyn StateCells = &mut *s.states;
                    moved.fire(cells, MOVED, view_of(&camera));
                }
            });
        });
        self.map = Some(map);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let Some(map) = self.map else { return };
        let w: &mut StateStore = &mut *cx.states;
        match property {
            START_LAT | START_LON | START_ZOOM => {
                // Where the map opens, given once as it mounts.
                let v = value.as_float().unwrap_or_default();
                let mut start = self
                    .start
                    .unwrap_or(Camera::new(LngLat::new(0.0, 20.0), 2.0));
                match property {
                    START_LAT => start.center.lat = v.clamp(-85.0, 85.0),
                    START_LON => start.center.lon = v.clamp(-180.0, 180.0),
                    _ => start.zoom = v.clamp(1.0, 20.0),
                }
                self.start = Some(start);
                map.jump_to(w, start);
            }
            THEME => {
                let theme = Theme::named(value.as_str().unwrap_or_default());
                if self.theme.replace(theme) != Some(theme) {
                    map.set_style(w, style(theme));
                }
            }
            LANG => match value.as_str().unwrap_or_default() {
                "local" | "" => map.set_languages(w, &[]),
                lang => map.set_languages(w, &[lang]),
            },
            ZOOM | NORTH | TILT => {
                let count = value.as_int().unwrap_or_default();
                let slot = match property {
                    ZOOM => &mut self.zoom,
                    NORTH => &mut self.north,
                    _ => &mut self.tilt,
                };
                let before = slot.replace(count);
                let Some(before) = before.filter(|b| *b != count) else {
                    return;
                };
                match property {
                    ZOOM => map.zoom_by(w, (count - before) as f64, None),
                    NORTH => {
                        map.rotate_to(w, 0.0);
                        map.tilt_to(w, 0.0);
                    }
                    _ => {
                        let now = map.camera(&*w).unwrap_or_default();
                        let mut to = now;
                        if now.pitch > 1.0 {
                            to.pitch = 0.0;
                        } else {
                            // Leaning in close enough for the buildings.
                            to.pitch = LEAN;
                            to.zoom = now.zoom.max(15.5);
                            to.bearing = now.bearing - 20.0;
                        }
                        map.ease_to(w, to, 0.9);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The vector tiles, as the view asks for them.
fn tiles() -> impl viso_map::TileSource {
    let template = viso::platform::launch_var("MAP_TILES").unwrap_or_else(|| TILES.to_owned());
    // The service asks that tiles be kept a week at least.
    let xyz = XyzSource::new(&client(), template)
        .zooms(0, MAX_ZOOM)
        .fallback_age(std::time::Duration::from_secs(7 * 24 * 3600));
    #[cfg(not(target_arch = "wasm32"))]
    let xyz = match viso_tiles::DiskCache::for_app("dev", "Viso", "VectorMap", 512 << 20) {
        Ok(cache) => xyz.cache(cache),
        Err(_) => xyz,
    };
    let xyz = Rc::new(xyz);
    move |t: TileId| {
        let reply = xyz.tile(t.z, t.x, t.y);
        async move { reply.await.map_err(|e| ServiceError::Failed(e.to_string())) }
    }
}

/// What the app tells the tile server it is, as the server asks.
const USER_AGENT: &str = "viso-osm-vector-example/0.1 (+https://github.com/visoui/viso)";

fn client() -> viso_net::Client {
    let builder = viso_net::Client::builder().timeout(std::time::Duration::from_secs(30));
    // A browser sends its own, and refuses a page's.
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.header("User-Agent", USER_AGENT);
    builder.build()
}

fn view_of(camera: &Camera) -> Value {
    View {
        lat: camera.center.lat,
        lon: camera.center.lon,
        zoom: camera.zoom,
        bearing: camera.bearing,
    }
    .into_value()
}
