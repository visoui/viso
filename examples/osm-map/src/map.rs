//! `OsmMap`: OpenStreetMap's standard tile layer in extras/map's view, as a
//! widget `.vs` views name.
//!
//! The tiles come from tile.openstreetmap.org through viso-tiles, kept in a
//! disk cache off the web; the view pans, zooms, turns and tilts under
//! the pointer, the wheel, two fingers and the keys. The page gives it the
//! place it opens on (`start_lat`, `start_lon`, `start_zoom`), the places to mark (`places`), the one to single out (`selected`, which it
//! eases to), a dropped pin (`pin`), and counters that ask for a move each
//! time they change: `zoom` steps in or out, `north` turns back to north
//! and flat, `home` flies to `start`, `fit` frames every place. It reports
//! a tap, a long press and a tap on a marker, and where it came to rest.

use std::cell::Cell;
use std::rc::Rc;

use viso::native::{
    NativeValue, RustWidget, StateCells, Value, WidgetEvent, WidgetEvents, WidgetProperty,
};
use viso::render::{Border, Rgba};
use viso::ui::{
    Alignment2D, BoxStyle, BuildCx, LeafStyle, NodeId, Sizing, StateId, StateStore, StateValue,
    StateWriter, StructureCx,
};
use viso_map::style::{Color, Layer, Style};
use viso_map::{
    Camera, LngLat, LngLatBounds, MapHandle, MapPoint, Marker, MemorySource, Padding, RasterSource,
    ServiceError, TileId, map_view,
};
use viso_tiles::{TileSource as _, XyzSource};

use crate::osm::{self, Place, Spot};

/// Its own properties, by place.
pub static PROPERTIES: [WidgetProperty; 11] = [
    WidgetProperty::new("start_lat", "F64"),
    WidgetProperty::new("start_lon", "F64"),
    WidgetProperty::new("start_zoom", "F64"),
    WidgetProperty::new("places", "List<osm::Place>"),
    WidgetProperty::new("selected", "I64"),
    WidgetProperty::new("pin", "Option<osm::Spot>"),
    WidgetProperty::new("zoom", "I64"),
    WidgetProperty::new("north", "I64"),
    WidgetProperty::new("home", "I64"),
    WidgetProperty::new("fit", "I64"),
    WidgetProperty::new("inset", "F32"),
];
const START_LAT: usize = 0;
const START_LON: usize = 1;
const START_ZOOM: usize = 2;
const PLACES: usize = 3;
const SELECTED: usize = 4;
const PIN: usize = 5;
const ZOOM: usize = 6;
const NORTH: usize = 7;
const HOME: usize = 8;
const FIT: usize = 9;
const INSET: usize = 10;

/// Its own events, by place.
pub static EVENTS: [WidgetEvent; 4] = [
    WidgetEvent::new("tapped", "osm::Spot"),
    WidgetEvent::new("long_pressed", "osm::Spot"),
    WidgetEvent::new("marker_tapped", "I64"),
    WidgetEvent::new("moved", "osm::Camera"),
];
const TAPPED: usize = 0;
const LONG_PRESSED: usize = 1;
const MARKER_TAPPED: usize = 2;
const MOVED: usize = 3;

/// OpenStreetMap's standard tile layer.
const TILES: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
/// The deepest level the tile layer has.
const MAX_ZOOM: u8 = 19;
/// The marker id of the dropped pin; places count up from 1.
const PIN_ID: u64 = u64::MAX;
/// How close a selected place is shown, at least.
const PLACE_ZOOM: f64 = 16.0;

const MARK: Rgba = Rgba::new(0.16, 0.48, 0.37, 1.0);
const SINGLED: Rgba = Rgba::new(0.85, 0.2, 0.22, 1.0);
const PINNED: Rgba = Rgba::new(0.42, 0.27, 0.85, 1.0);
const WHITE: Rgba = Rgba::new(1.0, 1.0, 1.0, 1.0);

/// A map's state between the values its view sets.
#[derive(Default)]
pub struct OsmMap {
    map: Option<MapHandle>,
    start: Option<Camera>,
    places: Vec<Place>,
    selected: i64,
    pin: Option<Spot>,
    /// The counters' last values; the first of each is where counting starts.
    zoom: Option<i64>,
    north: Option<i64>,
    home: Option<i64>,
    fit: Option<i64>,
    inset: f64,
}

impl RustWidget for OsmMap {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        let map = cx.handle::<MapHandle>();
        // Where the camera came to rest, and the cell that says it did: the
        // map tells it inside its own hook, which reports it once out.
        let rested = Rc::new(Cell::new(None::<Camera>));
        let settled: StateId = cx.state(StateValue::Int(0));
        let (tap, long, marker) = (events.clone(), events.clone(), events.clone());
        let told = Rc::clone(&rested);
        let count = Cell::new(0);
        map_view(MemorySource::new())
            .camera(Camera::new(LngLat::new(0.0, 20.0), 2.0))
            .style(Style::new("osm", Color::rgb(170, 211, 223)).with(Layer::raster("osm", "osm")))
            .raster_source("osm", RasterSource::new(tiles(), 0, MAX_ZOOM))
            .size(Sizing::fill())
            .label("Map")
            .handle(map)
            .on_tap(move |ev, p: MapPoint| {
                tap.fire(ev, TAPPED, spot(p.place));
            })
            .on_long_press(move |ev, p: MapPoint| {
                long.fire(ev, LONG_PRESSED, spot(p.place));
            })
            .on_marker_tap(move |ev, id| {
                let id = if id == PIN_ID { 0 } else { id as i64 };
                marker.fire(ev, MARKER_TAPPED, Value::Int(id));
            })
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
                    _ => start.zoom = v.clamp(1.0, 19.0),
                }
                self.start = Some(start);
                map.jump_to(w, start);
            }
            PLACES => {
                let places = Vec::<Place>::from_value(value).unwrap_or_default();
                for old in &self.places {
                    if !places.iter().any(|p| p.id == old.id) {
                        map.remove_marker(w, old.id as u64);
                    }
                }
                self.places = places;
                for p in &self.places {
                    map.set_marker(w, mark(p, p.id == self.selected));
                }
                self.frame(w, map);
            }
            SELECTED => {
                let selected = value.as_int().unwrap_or_default();
                if selected == self.selected {
                    return;
                }
                let before = std::mem::replace(&mut self.selected, selected);
                for p in &self.places {
                    if p.id == before || p.id == selected {
                        map.set_marker(w, mark(p, p.id == selected));
                    }
                }
                if let Some(p) = self.places.iter().find(|p| p.id == selected) {
                    let now = map.camera(&*w).unwrap_or_default();
                    let mut to = now;
                    to.center = LngLat::new(p.lon, p.lat);
                    to.zoom = now.zoom.max(PLACE_ZOOM);
                    map.ease_to(w, to, 0.6);
                }
            }
            PIN => {
                self.pin = Option::<Spot>::from_value(value).flatten();
                match self.pin {
                    Some(at) => map.set_marker(
                        w,
                        Marker::new(PIN_ID, LngLat::new(at.lon, at.lat), |cx| {
                            dot(cx, 22.0, PINNED)
                        })
                        .anchor(Alignment2D::Center)
                        .unclustered(),
                    ),
                    None => {
                        map.remove_marker(w, PIN_ID);
                    }
                }
            }
            ZOOM | NORTH | HOME | FIT => {
                let count = value.as_int().unwrap_or_default();
                let slot = match property {
                    ZOOM => &mut self.zoom,
                    NORTH => &mut self.north,
                    HOME => &mut self.home,
                    _ => &mut self.fit,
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
                    HOME => {
                        if let Some(start) = self.start {
                            map.fly_to(w, start, None);
                        }
                    }
                    _ => self.frame(w, map),
                }
            }
            INSET => {
                self.inset = value.as_float().unwrap_or_default().max(0.0);
                map.set_padding(
                    w,
                    Padding {
                        left: self.inset,
                        ..Padding::default()
                    },
                );
            }
            _ => {}
        }
    }
}

impl OsmMap {
    /// Shows every place: one closely, several framed together.
    fn frame(&self, w: &mut StateStore, map: MapHandle) {
        match self.places.as_slice() {
            [] => {}
            [one] => {
                let now = map.camera(&*w).unwrap_or_default();
                let mut to = now;
                to.center = LngLat::new(one.lon, one.lat);
                to.zoom = now.zoom.max(PLACE_ZOOM);
                map.fly_to(w, to, None);
            }
            many => {
                let Some(bounds) =
                    LngLatBounds::around(many.iter().map(|p| LngLat::new(p.lon, p.lat)))
                else {
                    return;
                };
                map.fit_bounds(w, bounds, Padding::all(64.0), 0.0, 17.0);
            }
        }
    }
}

/// OpenStreetMap's tiles, as the view asks for them.
fn tiles() -> impl viso_map::TileSource {
    let xyz = XyzSource::new(&osm::client(), TILES).zooms(0, MAX_ZOOM);
    // Tiles kept on disk, so a place seen once draws at once and offline.
    #[cfg(not(target_arch = "wasm32"))]
    let xyz = match viso_tiles::DiskCache::for_app("dev", "Viso", "OsmMap", 256 << 20) {
        Ok(cache) => xyz.cache(cache),
        Err(_) => xyz,
    };
    let xyz = Rc::new(xyz);
    move |t: TileId| {
        let reply = xyz.tile(t.z, t.x, t.y);
        async move { reply.await.map_err(|e| ServiceError::Failed(e.to_string())) }
    }
}

/// The marker of place `p`, singled out or not.
fn mark(p: &Place, singled: bool) -> Marker {
    let (size, color) = if singled {
        (26.0, SINGLED)
    } else {
        (18.0, MARK)
    };
    Marker::new(p.id as u64, LngLat::new(p.lon, p.lat), move |cx| {
        dot(cx, size, color)
    })
    .anchor(Alignment2D::Center)
}

/// A round mark, ringed in white.
fn dot(cx: &mut BuildCx<'_>, size: f32, color: Rgba) {
    cx.leaf(LeafStyle {
        size: Sizing::fixed(size, size),
        style: BoxStyle {
            border: Border {
                width: 3.0,
                color: WHITE,
            },
            ..BoxStyle::solid(color).with_radius(size / 2.0)
        },
    });
}

fn spot(at: LngLat) -> Value {
    Spot {
        lat: at.lat,
        lon: at.lon,
    }
    .into_value()
}

fn view_of(camera: &Camera) -> Value {
    osm::Camera {
        lat: camera.center.lat,
        lon: camera.center.lon,
        zoom: camera.zoom,
        bearing: camera.bearing,
    }
    .into_value()
}
