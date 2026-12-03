//! The badges places of interest wear: a Maki symbol in white on a disc of
//! its kind's color, and the same in grey for the quiet theme.
//!
//! Maki is Mapbox's icon set, released under CC0.

use viso_map::IconSet;
use viso_map::style::Color;

/// A family of places, which colors its badges and names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Food,
    Shop,
    Culture,
    Lodging,
    Outdoors,
    Health,
    Transport,
    Education,
    Money,
    Service,
}

impl Kind {
    pub fn color(self) -> Color {
        Color::hex(match self {
            Kind::Food => 0xe8833a,
            Kind::Shop => 0x3d84e6,
            Kind::Culture => 0x9b5bc7,
            Kind::Lodging => 0xd9467b,
            Kind::Outdoors => 0x3aa45c,
            Kind::Health => 0xe2474d,
            Kind::Transport => 0x4a6fd8,
            Kind::Education => 0xa77f4e,
            Kind::Money => 0x1d9b8f,
            Kind::Service => 0x6f7782,
        })
    }
}

/// The badge of the places whose `key` holds one of `values`.
#[derive(Debug)]
pub struct Badge {
    pub key: &'static str,
    pub values: &'static [&'static str],
    /// The Maki symbol, by file name.
    pub icon: &'static str,
    pub kind: Kind,
}

impl Badge {
    pub fn color(&self) -> Color {
        self.kind.color()
    }

    /// Whether its places are landmarks, shown before the everyday ones.
    pub fn landmark(&self) -> bool {
        matches!(
            self.kind,
            Kind::Culture | Kind::Lodging | Kind::Outdoors | Kind::Education
        ) || self.icon == "hospital"
    }

    /// Its name in the icon set, colored.
    pub fn icon_name(&self) -> String {
        format!("b-{}", self.icon)
    }

    /// Its name in the icon set, in grey.
    pub fn grey_name(&self) -> String {
        format!("g-{}", self.icon)
    }
}

const fn badge(
    key: &'static str,
    values: &'static [&'static str],
    icon: &'static str,
    kind: Kind,
) -> Badge {
    Badge {
        key,
        values,
        icon,
        kind,
    }
}

/// The keys a place's kind is read from, in the order they are asked.
pub const KEYS: [&str; 5] = ["amenity", "shop", "tourism", "leisure", "historic"];

/// The badge of a place whose kind no other names.
pub const FALLBACK: Badge = badge("", &[], "marker", Kind::Service);

/// The badge of a railway station.
pub const STATION: Badge = badge("", &[], "rail", Kind::Transport);

use Kind::*;

/// Every badge, by the key and values it is for.
pub const BADGES: &[Badge] = &[
    badge("amenity", &["restaurant", "food_court"], "restaurant", Food),
    badge("amenity", &["cafe"], "cafe", Food),
    badge("amenity", &["fast_food"], "fast-food", Food),
    badge("amenity", &["bar", "nightclub"], "bar", Food),
    badge("amenity", &["pub", "biergarten"], "beer", Food),
    badge("amenity", &["ice_cream"], "ice-cream", Food),
    badge("amenity", &["cinema"], "cinema", Culture),
    badge("amenity", &["theatre", "arts_centre"], "theatre", Culture),
    badge("amenity", &["library"], "library", Culture),
    badge(
        "amenity",
        &["place_of_worship"],
        "place-of-worship",
        Culture,
    ),
    badge("amenity", &["hospital"], "hospital", Health),
    badge("amenity", &["pharmacy"], "pharmacy", Health),
    badge("amenity", &["doctors", "clinic"], "doctor", Health),
    badge("amenity", &["dentist"], "dentist", Health),
    badge("amenity", &["veterinary"], "veterinary", Health),
    badge("amenity", &["school", "kindergarten"], "school", Education),
    badge("amenity", &["college", "university"], "college", Education),
    badge("amenity", &["bank", "bureau_de_change"], "bank", Money),
    badge("amenity", &["fuel"], "fuel", Transport),
    badge(
        "amenity",
        &["charging_station"],
        "charging-station",
        Transport,
    ),
    badge("amenity", &["parking"], "parking", Transport),
    badge("amenity", &["bus_station"], "bus", Transport),
    badge("amenity", &["bicycle_rental"], "bicycle", Transport),
    badge("amenity", &["car_rental"], "car", Transport),
    badge("amenity", &["post_office"], "post", Service),
    badge("amenity", &["police"], "police", Service),
    badge("amenity", &["fire_station"], "fire-station", Service),
    badge("amenity", &["townhall", "courthouse"], "town-hall", Service),
    badge("amenity", &["toilets"], "toilet", Service),
    badge("amenity", &["embassy"], "embassy", Service),
    badge(
        "shop",
        &["supermarket", "convenience", "greengrocer", "deli"],
        "grocery",
        Shop,
    ),
    badge(
        "shop",
        &["bakery", "pastry", "confectionery"],
        "bakery",
        Food,
    ),
    badge(
        "shop",
        &["clothes", "shoes", "fashion", "boutique"],
        "clothing-store",
        Shop,
    ),
    badge("shop", &["hairdresser", "beauty"], "hairdresser", Shop),
    badge(
        "shop",
        &["mobile_phone", "electronics"],
        "mobile-phone",
        Shop,
    ),
    badge(
        "shop",
        &[
            "department_store",
            "mall",
            "gift",
            "books",
            "jewelry",
            "florist",
            "chemist",
            "sports",
            "toys",
            "furniture",
            "hardware",
            "doityourself",
            "garden_centre",
            "optician",
            "variety_store",
        ],
        "shop",
        Shop,
    ),
    badge("tourism", &["museum", "gallery"], "museum", Culture),
    badge("tourism", &["attraction"], "attraction", Culture),
    badge("tourism", &["viewpoint"], "viewpoint", Outdoors),
    badge(
        "tourism",
        &["zoo", "aquarium", "theme_park"],
        "zoo",
        Outdoors,
    ),
    badge(
        "tourism",
        &["hotel", "hostel", "guest_house", "motel", "apartment"],
        "lodging",
        Lodging,
    ),
    badge("tourism", &["information"], "information", Service),
    badge("leisure", &["park", "nature_reserve"], "park", Outdoors),
    badge("leisure", &["garden"], "garden", Outdoors),
    badge("leisure", &["playground"], "playground", Outdoors),
    badge(
        "leisure",
        &["stadium", "sports_centre"],
        "stadium",
        Outdoors,
    ),
    badge(
        "leisure",
        &["swimming_pool", "water_park"],
        "swimming",
        Outdoors,
    ),
    badge("historic", &["castle", "fort"], "castle", Culture),
    badge("historic", &["monument"], "monument", Culture),
    badge(
        "historic",
        &["ruins", "archaeological_site"],
        "landmark",
        Culture,
    ),
];

/// A Maki symbol by name.
fn maki(name: &str) -> Option<&'static str> {
    macro_rules! maki {
        ($($name:literal),* $(,)?) => {
            match name {
                $($name => Some(include_str!(concat!("../assets/maki/", $name, ".svg"))),)*
                _ => None,
            }
        };
    }
    maki!(
        "attraction",
        "bakery",
        "bank",
        "bar",
        "beer",
        "bicycle",
        "bus",
        "cafe",
        "car",
        "castle",
        "charging-station",
        "cinema",
        "clothing-store",
        "college",
        "dentist",
        "doctor",
        "embassy",
        "fast-food",
        "fire-station",
        "fuel",
        "garden",
        "grocery",
        "hairdresser",
        "hospital",
        "ice-cream",
        "information",
        "landmark",
        "library",
        "lodging",
        "marker",
        "mobile-phone",
        "monument",
        "museum",
        "park",
        "parking",
        "pharmacy",
        "place-of-worship",
        "playground",
        "police",
        "post",
        "rail",
        "restaurant",
        "school",
        "shop",
        "stadium",
        "swimming",
        "theatre",
        "toilet",
        "town-hall",
        "veterinary",
        "viewpoint",
        "zoo",
    )
}

/// The outline a Maki symbol draws: its one path's data.
fn path_of(svg: &str) -> &str {
    let start = svg.find(" d=\"").map(|i| i + 4).unwrap_or(svg.len());
    let end = svg[start..].find('"').map_or(svg.len(), |i| start + i);
    &svg[start..end]
}

/// Symbol `icon` in white on a disc of `fill`, ringed in `ring`.
fn badge_svg(icon: &str, fill: Color, ring: &str) -> String {
    let [r, g, b] = [fill.r, fill.g, fill.b].map(|c| (c * 255.0).round() as u8);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="23" height="23" viewBox="0 0 23 23"><circle cx="11.5" cy="11.5" r="11" fill="{ring}"/><circle cx="11.5" cy="11.5" r="9.6" fill="#{r:02x}{g:02x}{b:02x}"/><path transform="translate(5.6 5.6) scale(0.787)" fill="#ffffff" d="{}"/></svg>"##,
        path_of(maki(icon).unwrap_or(include_str!("../assets/maki/marker.svg")))
    )
}

/// Every badge, colored and grey, the railway station's among them.
pub fn icon_set() -> IconSet {
    let mut set = IconSet::new();
    let grey = Color::hex(0x9aa0a8);
    for b in BADGES.iter().chain([&FALLBACK, &STATION]) {
        if set.has(&b.icon_name()) {
            continue;
        }
        let colored = badge_svg(b.icon, b.color(), "#ffffff");
        let quiet = badge_svg(b.icon, grey, "#ffffff");
        set = set
            .svg(&b.icon_name(), colored.as_bytes(), false)
            .and_then(|s| s.svg(&b.grey_name(), quiet.as_bytes(), false))
            .unwrap_or_else(|e| panic!("badge {}: {e:?}", b.icon));
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_badge_has_its_symbol_and_draws() {
        for b in BADGES.iter().chain([&FALLBACK, &STATION]) {
            let svg = maki(b.icon).unwrap_or_else(|| panic!("no Maki symbol {}", b.icon));
            assert!(path_of(svg).len() > 20, "{}", b.icon);
        }
        let set = icon_set();
        assert!(set.has("b-cafe") && set.has("g-cafe") && set.has("b-rail"));
    }

    #[test]
    fn no_value_wears_two_badges() {
        let mut seen = std::collections::HashSet::new();
        for b in BADGES {
            assert!(KEYS.contains(&b.key), "{}", b.key);
            for v in b.values {
                assert!(seen.insert((b.key, *v)), "{}={v} twice", b.key);
            }
        }
    }
}
