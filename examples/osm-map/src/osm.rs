//! OpenStreetMap's lookups: place search and addresses from Nominatim,
//! places nearby from the Overpass API, each answered as [`Place`]s.
//!
//! Both services ask that a client names itself and keeps its requests
//! few: every request carries the app's `User-Agent` (the browser's own,
//! and its `Referer`, on the web), and the page only asks when the user
//! does — a search submitted, a pin dropped, a category chosen — never per
//! keystroke.

use std::cell::OnceCell;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::Value as Json;
use viso::native::NativeData;
use viso_net::Client;

/// How the app names itself to OpenStreetMap's servers.
pub const USER_AGENT: &str = "viso-osm-map-example/0.1 (+https://github.com/visoui/viso)";

const NOMINATIM: &str = "https://nominatim.openstreetmap.org";
const OVERPASS: &str = "https://overpass-api.de/api/interpreter";

/// How many search results a search lists.
const SEARCH_LIMIT: u32 = 12;
/// How many places nearby a category shows at most.
const NEARBY_LIMIT: usize = 40;

/// A place the map shows: a search result, a place nearby, or the address
/// under a dropped pin.
#[derive(Debug, Clone, PartialEq, NativeData)]
#[native(path = "osm::Place")]
pub struct Place {
    /// The app's own id for it, unique among the places it was given.
    pub id: i64,
    pub name: String,
    /// Its address, or what else says where it is.
    pub detail: String,
    /// What it is: `Cafe`, `Museum`, `Railway station`.
    pub kind: String,
    pub lat: f64,
    pub lon: f64,
    /// Its web site, phone number and opening hours, `""` where unknown.
    pub website: String,
    pub phone: String,
    pub hours: String,
    /// Its page on openstreetmap.org, `""` for a bare point.
    pub page: String,
}

/// A point of the map.
#[derive(Debug, Clone, Copy, PartialEq, NativeData)]
#[native(path = "osm::Spot")]
pub struct Spot {
    pub lat: f64,
    pub lon: f64,
}

/// Where the map looks: its center, zoom and bearing.
#[derive(Debug, Clone, Copy, PartialEq, NativeData)]
#[native(path = "osm::Camera")]
pub struct Camera {
    pub lat: f64,
    pub lon: f64,
    pub zoom: f64,
    pub bearing: f64,
}

/// The categories the page offers, by key: what Overpass looks for, and
/// what one is called.
const CATEGORIES: &[(&str, &str, &str)] = &[
    ("cafe", "[\"amenity\"=\"cafe\"]", "Cafe"),
    ("restaurant", "[\"amenity\"=\"restaurant\"]", "Restaurant"),
    ("bar", "[\"amenity\"~\"^(bar|pub)$\"]", "Bar"),
    ("park", "[\"leisure\"=\"park\"]", "Park"),
    ("museum", "[\"tourism\"=\"museum\"]", "Museum"),
    ("hotel", "[\"tourism\"=\"hotel\"]", "Hotel"),
    ("pharmacy", "[\"amenity\"=\"pharmacy\"]", "Pharmacy"),
    ("supermarket", "[\"shop\"=\"supermarket\"]", "Supermarket"),
];

static NEXT_ID: AtomicI64 = AtomicI64::new(1);

fn next_id() -> i64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static CLIENT: OnceCell<Client> = const { OnceCell::new() };
}

/// The client every lookup goes through.
pub fn client() -> Client {
    CLIENT.with(|cell| {
        cell.get_or_init(|| {
            let builder = Client::builder().timeout(std::time::Duration::from_secs(30));
            // A browser sends its own, and refuses a page's.
            #[cfg(not(target_arch = "wasm32"))]
            let builder = builder.header("User-Agent", USER_AGENT);
            builder.build()
        })
        .clone()
    })
}

/// The places `query` names, those around `lat`, `lon` (seen at `zoom`)
/// first.
pub async fn search(query: String, lat: f64, lon: f64, zoom: f64) -> Result<Vec<Place>, String> {
    let query = query.trim().to_owned();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let half = (360.0 / 2f64.powf(zoom.clamp(1.0, 18.0))) * 2.0;
    let tall = half * lat.to_radians().cos().max(0.2);
    let viewbox = format!(
        "{:.5},{:.5},{:.5},{:.5}",
        lon - half,
        (lat + tall).min(85.0),
        lon + half,
        (lat - tall).max(-85.0)
    );
    let json = get(client()
        .get(&format!("{NOMINATIM}/search"))
        .query("q", &query)
        .query("format", "jsonv2")
        .query("limit", SEARCH_LIMIT)
        .query("extratags", 1)
        .query("viewbox", viewbox)
        .query("accept-language", "en"))
    .await?;
    let found: Vec<Place> = json
        .as_array()
        .map(|items| items.iter().filter_map(from_nominatim).collect())
        .unwrap_or_default();
    Ok(found)
}

/// The address at `lat`, `lon`.
pub async fn reverse(lat: f64, lon: f64) -> Result<Place, String> {
    let json = get(client()
        .get(&format!("{NOMINATIM}/reverse"))
        .query("lat", format!("{lat:.6}"))
        .query("lon", format!("{lon:.6}"))
        .query("format", "jsonv2")
        .query("zoom", 18)
        .query("extratags", 1)
        .query("accept-language", "en"))
    .await?;
    if json.get("error").is_some() {
        return Ok(bare(lat, lon));
    }
    let mut place = from_nominatim(&json).unwrap_or_else(|| bare(lat, lon));
    // The pin stays where it was dropped, not on the building's center.
    place.lat = lat;
    place.lon = lon;
    Ok(place)
}

/// The places of category `kind` around `lat`, `lon`, within what a view
/// at `zoom` shows, nearest first.
pub async fn nearby(kind: String, lat: f64, lon: f64, zoom: f64) -> Result<Vec<Place>, String> {
    let Some(&(_, filter, label)) = CATEGORIES.iter().find(|(key, _, _)| *key == kind) else {
        return Err(format!("no category `{kind}`"));
    };
    let radius = radius_at(zoom);
    let query = format!(
        "[out:json][timeout:25];nwr{filter}[\"name\"](around:{radius},{lat:.6},{lon:.6});out center tags 120;"
    );
    let json = get(client().get(OVERPASS).query("data", query)).await?;
    let mut found: Vec<(f64, Place)> = json
        .get("elements")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|e| from_overpass(e, label))
                .map(|p| (meters(lat, lon, p.lat, p.lon), p))
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.truncate(NEARBY_LIMIT);
    Ok(found.into_iter().map(|(_, p)| p).collect())
}

/// How far around the view's center a category looks, in meters: about
/// what a view at `zoom` shows.
pub fn radius_at(zoom: f64) -> u32 {
    match zoom {
        z if z >= 17.0 => 500,
        z if z >= 16.0 => 900,
        z if z >= 15.0 => 1500,
        z if z >= 14.0 => 2500,
        z if z >= 13.0 => 4000,
        _ => 6000,
    }
}

/// The body of `request`, read as JSON.
async fn get(request: viso_net::RequestBuilder) -> Result<Json, String> {
    let response = request.send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    if !response.is_success() {
        return Err(match status {
            429 => "The server is busy; try again in a moment".to_owned(),
            504 => "The server took too long; try a closer view".to_owned(),
            _ => format!("The server answered {status}"),
        });
    }
    response.json::<Json>().await.map_err(|e| e.to_string())
}

/// A point with no address.
fn bare(lat: f64, lon: f64) -> Place {
    Place {
        id: next_id(),
        name: "Dropped pin".to_owned(),
        detail: String::new(),
        kind: "Point".to_owned(),
        lat,
        lon,
        website: String::new(),
        phone: String::new(),
        hours: String::new(),
        page: String::new(),
    }
}

/// A place from a Nominatim result.
fn from_nominatim(item: &Json) -> Option<Place> {
    let lat = number(item.get("lat")?)?;
    let lon = number(item.get("lon")?)?;
    let full = text(item, "display_name");
    let mut name = text(item, "name");
    if name.is_empty() {
        name = full.split(", ").next().unwrap_or_default().to_owned();
    }
    let detail = full
        .strip_prefix(name.as_str())
        .map(|rest| rest.trim_start_matches(", ").to_owned())
        .unwrap_or(full.clone());
    let kind = match text(item, "type").as_str() {
        "yes" | "" => humanize(&text(item, "category")),
        t => humanize(t),
    };
    let extra = item.get("extratags").cloned().unwrap_or(Json::Null);
    let page = match (text(item, "osm_type").as_str(), item.get("osm_id")) {
        (t @ ("node" | "way" | "relation"), Some(id)) => {
            format!("https://www.openstreetmap.org/{t}/{id}")
        }
        _ => String::new(),
    };
    Some(Place {
        id: next_id(),
        name,
        detail,
        kind,
        lat,
        lon,
        website: either(&extra, "website", "contact:website"),
        phone: either(&extra, "phone", "contact:phone"),
        hours: text(&extra, "opening_hours"),
        page,
    })
}

/// A place from an Overpass element of a category called `label`.
fn from_overpass(element: &Json, label: &str) -> Option<Place> {
    let at = element.get("center").unwrap_or(element);
    let lat = at.get("lat")?.as_f64()?;
    let lon = at.get("lon")?.as_f64()?;
    let tags = element.get("tags")?;
    let name = text(tags, "name");
    if name.is_empty() {
        return None;
    }
    let street = [text(tags, "addr:street"), text(tags, "addr:housenumber")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let detail = [street, text(tags, "addr:city")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let cuisine = text(tags, "cuisine").replace(';', ", ").replace('_', " ");
    let kind = if cuisine.is_empty() {
        label.to_owned()
    } else {
        format!("{label} · {cuisine}")
    };
    let page = match (
        element.get("type").and_then(Json::as_str),
        element.get("id"),
    ) {
        (Some(t), Some(id)) => format!("https://www.openstreetmap.org/{t}/{id}"),
        _ => String::new(),
    };
    Some(Place {
        id: next_id(),
        name,
        detail,
        kind,
        lat,
        lon,
        website: either(tags, "website", "contact:website"),
        phone: either(tags, "phone", "contact:phone"),
        hours: text(tags, "opening_hours"),
        page,
    })
}

fn text(json: &Json, key: &str) -> String {
    json.get(key)
        .and_then(Json::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn either(json: &Json, key: &str, other: &str) -> String {
    let first = text(json, key);
    if first.is_empty() {
        text(json, other)
    } else {
        first
    }
}

/// A number Nominatim writes as a string, or as a number.
fn number(json: &Json) -> Option<f64> {
    json.as_f64()
        .or_else(|| json.as_str().and_then(|s| s.parse().ok()))
}

/// `railway_station` as `Railway station`.
pub fn humanize(key: &str) -> String {
    let words = key.replace(['_', ':'], " ");
    let mut chars = words.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The distance between two points, in meters, along the earth's surface.
pub fn meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    6_371_000.0 * 2.0 * a.sqrt().atan2((1.0 - a).sqrt())
}

/// A distance as the page shows it: `350 m`, `1.2 km`, `18 km`.
pub fn distance(meters: f64) -> String {
    if meters < 1000.0 {
        format!("{} m", (meters / 10.0).round() * 10.0)
    } else if meters < 10_000.0 {
        format!("{:.1} km", meters / 1000.0)
    } else {
        format!("{:.0} km", meters / 1000.0)
    }
}

/// A point as the page shows it: `51.50740, -0.12780`.
pub fn coordinates(lat: f64, lon: f64) -> String {
    format!("{lat:.5}, {lon:.5}")
}

/// The point on openstreetmap.org, at `zoom`, with a marker.
pub fn link(lat: f64, lon: f64, zoom: f64) -> String {
    let z = zoom.round().clamp(1.0, 19.0);
    format!("https://www.openstreetmap.org/?mlat={lat:.5}&mlon={lon:.5}#map={z}/{lat:.5}/{lon:.5}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nominatim_result_reads_as_a_place() {
        let item: Json = serde_json::from_str(
            r#"{"place_id":1,"osm_type":"node","osm_id":42,"lat":"51.5","lon":"-0.12",
                "category":"railway","type":"station","name":"Charing Cross",
                "display_name":"Charing Cross, Strand, London, United Kingdom",
                "extratags":{"website":"https://example.com","opening_hours":"24/7"}}"#,
        )
        .unwrap();
        let p = from_nominatim(&item).unwrap();
        assert_eq!(p.name, "Charing Cross");
        assert_eq!(p.detail, "Strand, London, United Kingdom");
        assert_eq!(p.kind, "Station");
        assert_eq!((p.lat, p.lon), (51.5, -0.12));
        assert_eq!(p.website, "https://example.com");
        assert_eq!(p.hours, "24/7");
        assert_eq!(p.page, "https://www.openstreetmap.org/node/42");
    }

    #[test]
    fn an_overpass_way_reads_from_its_center() {
        let e: Json = serde_json::from_str(
            r#"{"type":"way","id":7,"center":{"lat":48.1,"lon":11.5},
                "tags":{"name":"Cafe Luitpold","amenity":"cafe","cuisine":"coffee_shop;cake",
                "addr:street":"Brienner Str.","addr:housenumber":"11","addr:city":"München"}}"#,
        )
        .unwrap();
        let p = from_overpass(&e, "Cafe").unwrap();
        assert_eq!(p.kind, "Cafe · coffee shop, cake");
        assert_eq!(p.detail, "Brienner Str. 11, München");
        assert_eq!(p.page, "https://www.openstreetmap.org/way/7");
        let unnamed: Json =
            serde_json::from_str(r#"{"type":"node","id":1,"lat":1.0,"lon":2.0,"tags":{}}"#)
                .unwrap();
        assert!(from_overpass(&unnamed, "Cafe").is_none());
    }

    #[test]
    fn distances_read_as_people_say_them() {
        let d = meters(51.5007, -0.1246, 51.5014, -0.1419);
        assert!((1150.0..1250.0).contains(&d), "{d}");
        assert_eq!(distance(347.0), "350 m");
        assert_eq!(distance(1234.0), "1.2 km");
        assert_eq!(distance(18_400.0), "18 km");
        assert_eq!(humanize("railway_station"), "Railway station");
    }
}
