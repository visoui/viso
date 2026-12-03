//! The map's own look over OpenStreetMap's Shortbread tiles, in three
//! themes: Streets, a full-color map; Light, a quiet grey one for data to
//! sit on; and Dark, for night.
//!
//! The ground is calm and light, water a clear blue, green spaces soft.
//! Roads are white with a thin warm casing, the motorways and trunk roads
//! amber, and every width grows exponentially with the zoom so the network
//! reads as one hierarchy at every scale. Labels are haloed in the land's
//! color: places by size, neighbourhoods in spaced capitals, streets along
//! their lines, and places of interest under a round badge colored by kind.

use std::ops::Not;

use viso_map::mvt::{GeomType, Value};
use viso_map::style::{
    Cap, Cmp, Color, Filter, FontWeight, Layer, Placement, Prop, Shield, Style, Symbol, TextField,
};

use crate::icons::{self, Badge};

/// One of the map's looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Streets,
    Light,
    Dark,
}

impl Theme {
    /// The theme a page names: `"streets"`, `"light"` or `"dark"`.
    pub fn named(name: &str) -> Theme {
        match name {
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => Theme::Streets,
        }
    }

    fn palette(self) -> &'static Palette {
        match self {
            Theme::Streets => &STREETS,
            Theme::Light => &LIGHT,
            Theme::Dark => &DARK,
        }
    }
}

/// The colors a theme draws with.
struct Palette {
    land: Color,
    water: Color,
    water_label: Color,
    wood: Color,
    park: Color,
    grass: Color,
    farmland: Color,
    sand: Color,
    wetland: Color,
    ice: Color,
    residential: Color,
    commercial: Color,
    industrial: Color,
    cemetery: Color,
    education: Color,
    hospital: Color,
    parking: Color,
    pedestrian: Color,
    building: Color,
    building_edge: Color,
    /// The motorway's fill and casing.
    motorway: (Color, Color),
    trunk: (Color, Color),
    /// Every other road's fill at mid zooms and close up.
    road_far: Color,
    road: Color,
    casing: Color,
    path: Color,
    cycleway: Color,
    rail: Color,
    rail_tie: Color,
    country: Color,
    state: Color,
    label: Color,
    label_minor: Color,
    label_faint: Color,
    halo: Color,
    shield: (Color, Color, Color),
    /// Whether places of interest wear their kinds' colors, or a grey one.
    colored_pois: bool,
    dark: bool,
}

const STREETS: Palette = Palette {
    land: Color::hex(0xf5f2ed),
    water: Color::hex(0x9ecff2),
    water_label: Color::hex(0x3b7cb4),
    wood: Color::hex(0xc5e3b0),
    park: Color::hex(0xcdebb9),
    grass: Color::hex(0xddeecd),
    farmland: Color::hex(0xedeedd),
    sand: Color::hex(0xf4e9cb),
    wetland: Color::hex(0xd3e8dc),
    ice: Color::hex(0xffffff),
    residential: Color::hex(0xf0ece6),
    commercial: Color::hex(0xf6ebe5),
    industrial: Color::hex(0xede8ee),
    cemetery: Color::hex(0xd8e8cd),
    education: Color::hex(0xf3e8d3),
    hospital: Color::hex(0xf9e1e1),
    parking: Color::hex(0xeceaea),
    pedestrian: Color::hex(0xfbfaf8),
    building: Color::hex(0xe6e0d7),
    building_edge: Color::hex(0xd4cbbf),
    motorway: (Color::hex(0xfbb35e), Color::hex(0xe5954a)),
    trunk: (Color::hex(0xfdd27f), Color::hex(0xe4b25a)),
    road_far: Color::hex(0xe4ddd3),
    road: Color::hex(0xffffff),
    casing: Color::hex(0xdcd3c7),
    path: Color::hex(0xbcad9b),
    cycleway: Color::hex(0x5fb18a),
    rail: Color::hex(0xc5bfb7),
    rail_tie: Color::hex(0xc5bfb7),
    country: Color::hex(0xb3a8bf),
    state: Color::hex(0xc8bfd0),
    label: Color::hex(0x1f2328),
    label_minor: Color::hex(0x5c6168),
    label_faint: Color::hex(0x8b9097),
    halo: Color::rgba(255, 255, 255, 0.92),
    shield: (
        Color::hex(0xffffff),
        Color::hex(0xc9c0b4),
        Color::hex(0x333840),
    ),
    colored_pois: true,
    dark: false,
};

const LIGHT: Palette = Palette {
    land: Color::hex(0xf6f6f4),
    water: Color::hex(0xd2dce1),
    water_label: Color::hex(0x8798a3),
    wood: Color::hex(0xe5eadf),
    park: Color::hex(0xe8ede2),
    grass: Color::hex(0xedf0e8),
    farmland: Color::hex(0xf1f2ec),
    sand: Color::hex(0xf2f0e8),
    wetland: Color::hex(0xe6ece9),
    ice: Color::hex(0xffffff),
    residential: Color::hex(0xf3f3f1),
    commercial: Color::hex(0xf2f1ef),
    industrial: Color::hex(0xefeff0),
    cemetery: Color::hex(0xe8ece4),
    education: Color::hex(0xf1f0eb),
    hospital: Color::hex(0xf3eded),
    parking: Color::hex(0xefefef),
    pedestrian: Color::hex(0xfbfbfa),
    building: Color::hex(0xebebe9),
    building_edge: Color::hex(0xdfdfdc),
    motorway: (Color::hex(0xffffff), Color::hex(0xd4d4d0)),
    trunk: (Color::hex(0xffffff), Color::hex(0xd8d8d4)),
    road_far: Color::hex(0xe6e6e2),
    road: Color::hex(0xffffff),
    casing: Color::hex(0xe1e1dd),
    path: Color::hex(0xcfcfca),
    cycleway: Color::hex(0xc3cdc6),
    rail: Color::hex(0xd6d6d2),
    rail_tie: Color::hex(0xd6d6d2),
    country: Color::hex(0xc3c3c8),
    state: Color::hex(0xd3d3d8),
    label: Color::hex(0x5f636a),
    label_minor: Color::hex(0x868a91),
    label_faint: Color::hex(0xa2a6ac),
    halo: Color::rgba(255, 255, 255, 0.92),
    shield: (
        Color::hex(0xffffff),
        Color::hex(0xd8d8d4),
        Color::hex(0x6b6f75),
    ),
    colored_pois: false,
    dark: false,
};

const DARK: Palette = Palette {
    land: Color::hex(0x1b1f27),
    water: Color::hex(0x0e1824),
    water_label: Color::hex(0x5f87ad),
    wood: Color::hex(0x1b2a24),
    park: Color::hex(0x1c2b25),
    grass: Color::hex(0x1e2825),
    farmland: Color::hex(0x1e2229),
    sand: Color::hex(0x26252a),
    wetland: Color::hex(0x1a2629),
    ice: Color::hex(0x2a3038),
    residential: Color::hex(0x1e222b),
    commercial: Color::hex(0x222330),
    industrial: Color::hex(0x20212d),
    cemetery: Color::hex(0x1d2925),
    education: Color::hex(0x24242b),
    hospital: Color::hex(0x2a2229),
    parking: Color::hex(0x23272f),
    pedestrian: Color::hex(0x272c36),
    building: Color::hex(0x272c35),
    building_edge: Color::hex(0x313743),
    motorway: (Color::hex(0x8f6b42), Color::hex(0x5a432b)),
    trunk: (Color::hex(0x7a6545), Color::hex(0x4d402d)),
    road_far: Color::hex(0x323844),
    road: Color::hex(0x3a414e),
    casing: Color::hex(0x161a21),
    path: Color::hex(0x4a5260),
    cycleway: Color::hex(0x3f6e5c),
    rail: Color::hex(0x3a404b),
    rail_tie: Color::hex(0x3a404b),
    country: Color::hex(0x6d6580),
    state: Color::hex(0x4c4a5c),
    label: Color::hex(0xdfe3ea),
    label_minor: Color::hex(0xa4abb7),
    label_faint: Color::hex(0x7b8391),
    halo: Color::rgba(27, 31, 39, 0.92),
    shield: (
        Color::hex(0x2c323d),
        Color::hex(0x454d5b),
        Color::hex(0xd8dce3),
    ),
    colored_pois: true,
    dark: true,
};

/// A road class: the street kinds it holds, its widths in points at zoom
/// 5, 10, 14 and 18, the zoom it appears at and the zoom its casing does.
struct RoadClass {
    id: &'static str,
    kinds: &'static [&'static str],
    widths: [f32; 4],
    from: f32,
    cased_from: f32,
}

const MOTORWAY: RoadClass = RoadClass {
    id: "motorway",
    kinds: &["motorway"],
    widths: [0.7, 2.2, 7.0, 28.0],
    from: 5.0,
    cased_from: 8.0,
};
const TRUNK: RoadClass = RoadClass {
    id: "trunk",
    kinds: &["trunk"],
    widths: [0.6, 2.0, 6.5, 26.0],
    from: 5.0,
    cased_from: 9.0,
};
const PRIMARY: RoadClass = RoadClass {
    id: "primary",
    kinds: &["primary"],
    widths: [0.4, 1.6, 6.0, 24.0],
    from: 7.0,
    cased_from: 10.0,
};
const SECONDARY: RoadClass = RoadClass {
    id: "secondary",
    kinds: &["secondary", "tertiary"],
    widths: [0.3, 1.2, 5.0, 21.0],
    from: 9.0,
    cased_from: 11.0,
};
const STREET: RoadClass = RoadClass {
    id: "street",
    kinds: &["residential", "unclassified", "living_street", "busway"],
    widths: [0.2, 0.6, 3.4, 16.0],
    from: 11.0,
    cased_from: 13.0,
};
const PEDESTRIAN: RoadClass = RoadClass {
    id: "pedestrian",
    kinds: &["pedestrian"],
    widths: [0.2, 0.5, 2.8, 13.0],
    from: 13.0,
    cased_from: 14.0,
};
const SERVICE: RoadClass = RoadClass {
    id: "service",
    kinds: &["service", "track"],
    widths: [0.1, 0.3, 1.6, 9.0],
    from: 13.0,
    cased_from: 15.0,
};

/// The classes from least to most important: later ones draw over.
const CLASSES: [&RoadClass; 7] = [
    &SERVICE,
    &PEDESTRIAN,
    &STREET,
    &SECONDARY,
    &PRIMARY,
    &TRUNK,
    &MOTORWAY,
];

impl RoadClass {
    /// Its width grown by `extra` points close up, a ramp a slip road
    /// takes three fifths of.
    fn width(&self, extra: f32) -> Prop<f32> {
        let ramp = |share: f32| {
            let [a, b, c, d] = self.widths.map(|w| w * share);
            Prop::exp(
                1.55,
                [
                    (5.0, a),
                    (10.0, b + extra * 0.4),
                    (14.0, c + extra),
                    (18.0, d + extra * 1.6),
                ],
            )
        };
        Prop::Match {
            key: "link".into(),
            cases: vec![(vec![Value::Bool(true)], ramp(0.6))],
            default: Box::new(ramp(1.0)),
        }
    }

    /// Its fill and casing in `p`.
    fn colors(&self, p: &Palette) -> (Prop<Color>, Color) {
        match self.id {
            "motorway" => (Prop::Const(p.motorway.0), p.motorway.1),
            "trunk" => (Prop::Const(p.trunk.0), p.trunk.1),
            // Grey when far, so the network does not glare; white close up.
            _ => (
                Prop::linear([(self.from + 1.0, p.road_far), (self.from + 3.5, p.road)]),
                p.casing,
            ),
        }
    }
}

/// Which streets a pass draws: those in tunnels, on the ground, or on
/// bridges.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    Tunnel,
    Ground,
    Bridge,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Tunnel => "tunnel",
            Level::Ground => "road",
            Level::Bridge => "bridge",
        }
    }

    fn filter(self) -> Filter {
        let yes = |key: &str| Filter::In(key.to_owned(), vec![Value::Bool(true)]);
        match self {
            Level::Tunnel => yes("tunnel"),
            Level::Bridge => yes("bridge"),
            Level::Ground => Filter::Or(vec![yes("tunnel"), yes("bridge")]).not(),
        }
    }
}

fn kinds(values: &[&str]) -> Filter {
    Filter::is_in("kind", values.iter().copied())
}

fn named() -> Filter {
    Filter::Has("name".into())
}

/// The map in `theme`.
pub fn style(theme: Theme) -> Style {
    let p = theme.palette();
    let name = match theme {
        Theme::Streets => "streets",
        Theme::Light => "light",
        Theme::Dark => "dark",
    };
    let mut s = Style::new(name, p.land);
    s.dark = p.dark;
    s.layers.push(Layer::fill("ocean", "ocean", p.water));
    land(&mut s, p);
    water(&mut s, p);
    buildings(&mut s, p);
    s.layers.push(
        Layer::fill("street-areas", "street_polygons", p.pedestrian)
            .zooms(14.0, 24.0)
            .filter(Filter::Kind(GeomType::Polygon)),
    );
    for level in [Level::Tunnel, Level::Ground, Level::Bridge] {
        streets(&mut s, p, level);
    }
    boundaries(&mut s, p);
    labels(&mut s, p);
    s
}

fn land(s: &mut Style, p: &Palette) {
    let cover: &[(&str, &[&str], Color, f32)] = &[
        (
            "farmland",
            &[
                "farmland",
                "farmyard",
                "orchard",
                "vineyard",
                "allotments",
                "greenhouse_horticulture",
                "plant_nursery",
            ],
            p.farmland,
            7.0,
        ),
        (
            "residential",
            &["residential", "garages"],
            p.residential,
            10.0,
        ),
        ("commercial", &["commercial", "retail"], p.commercial, 11.0),
        (
            "industrial",
            &["industrial", "railway", "landfill", "brownfield", "quarry"],
            p.industrial,
            11.0,
        ),
        (
            "sand",
            &["sand", "beach", "bare_rock", "scree", "shingle"],
            p.sand,
            7.0,
        ),
        ("ice", &["glacier"], p.ice, 7.0),
        (
            "wetland",
            &["swamp", "bog", "marsh", "wet_meadow", "string_bog"],
            p.wetland,
            7.0,
        ),
        (
            "grass",
            &[
                "grass",
                "grassland",
                "meadow",
                "heath",
                "scrub",
                "village_green",
                "recreation_ground",
                "greenfield",
            ],
            p.grass,
            7.0,
        ),
        ("wood", &["forest"], p.wood, 7.0),
        ("cemetery", &["cemetery", "grave_yard"], p.cemetery, 12.0),
        (
            "park",
            &["park", "garden", "playground", "golf_course", "dog_park"],
            p.park,
            9.0,
        ),
    ];
    for (id, values, color, from) in cover {
        s.layers.push(
            Layer::fill(&format!("land-{id}"), "land", *color)
                .zooms(*from, 24.0)
                .filter(kinds(values))
                .opacity(Prop::linear([(*from, 0.0), (*from + 1.5, 1.0)])),
        );
    }
    let sites: &[(&str, &[&str], Color)] = &[
        (
            "education",
            &["school", "college", "university", "kindergarten"],
            p.education,
        ),
        ("hospital", &["hospital"], p.hospital),
        ("parking", &["parking", "bicycle_parking"], p.parking),
        ("sport", &["sports_center", "stadium", "pitch"], p.park),
    ];
    for (id, values, color) in sites {
        s.layers.push(
            Layer::fill(&format!("site-{id}"), "sites", *color)
                .zooms(14.0, 24.0)
                .filter(kinds(values)),
        );
    }
}

fn water(s: &mut Style, p: &Palette) {
    s.layers
        .push(Layer::fill("water", "water_polygons", p.water));
    s.layers.push(
        Layer::line(
            "river",
            "water_lines",
            p.water,
            Prop::exp(1.5, [(9.0, 0.8), (14.0, 3.0), (18.0, 14.0)]),
        )
        .zooms(9.0, 24.0)
        .filter(kinds(&["river", "canal"]))
        .cap(Cap::Round),
    );
    s.layers.push(
        Layer::line(
            "stream",
            "water_lines",
            p.water,
            Prop::exp(1.5, [(13.0, 0.6), (18.0, 4.0)]),
        )
        .zooms(13.0, 24.0)
        .filter(kinds(&["stream", "drain", "ditch"]))
        .cap(Cap::Round),
    );
    // Piers and dams stand on the water in the land's color.
    s.layers.push(
        Layer::fill("pier", "pier_polygons", p.land)
            .zooms(12.0, 24.0)
            .filter(Filter::Kind(GeomType::Polygon)),
    );
    s.layers.push(
        Layer::line(
            "pier-line",
            "pier_lines",
            p.land,
            Prop::exp(1.5, [(13.0, 1.0), (18.0, 8.0)]),
        )
        .zooms(13.0, 24.0),
    );
    s.layers.push(
        Layer::line(
            "dam",
            "dam_lines",
            p.casing,
            Prop::exp(1.5, [(14.0, 1.5), (18.0, 6.0)]),
        )
        .zooms(14.0, 24.0),
    );
}

/// Buildings: a flat tint looking straight down, standing when the camera
/// tilts, their edges drawn close up.
fn buildings(s: &mut Style, p: &Palette) {
    s.layers.push(
        Layer::extrusion(
            "building",
            "buildings",
            Prop::linear([(14.0, p.land), (15.5, p.building)]),
            12.0,
        )
        .zooms(14.0, 24.0),
    );
    s.layers.push(
        Layer::line("building-edge", "buildings", p.building_edge, 0.6)
            .zooms(16.0, 24.0)
            .opacity(Prop::linear([(16.0, 0.0), (17.0, 1.0)])),
    );
}

fn streets(s: &mut Style, p: &Palette, level: Level) {
    let tag = level.tag();
    // Tunnels lie under the ground, faint; bridges are cased over what
    // they cross.
    let faint = if level == Level::Tunnel { 0.45 } else { 1.0 };
    let on = |values: &[&str]| {
        Filter::And(vec![
            kinds(values),
            level.filter(),
            Filter::Kind(GeomType::Polygon).not(),
        ])
    };
    // Paths: a dash on a pale casing that parts them from the ground.
    let paths: &[(&str, &[&str], Color, &[f32])] = &[
        (
            "footway",
            &["footway", "path", "bridleway"],
            p.path,
            &[2.0, 1.2],
        ),
        ("steps", &["steps"], p.path, &[0.6, 0.4]),
        ("cycleway", &["cycleway"], p.cycleway, &[2.5, 1.0]),
    ];
    for (id, values, color, dashes) in paths {
        s.layers.push(
            Layer::line(
                &format!("{tag}-{id}-casing"),
                "streets",
                p.land.mix(Color::WHITE, if p.dark { 0.0 } else { 0.6 }),
                Prop::exp(1.5, [(16.0, 2.0), (18.0, 5.0)]),
            )
            .zooms(16.0, 24.0)
            .filter(on(values))
            .opacity(Prop::linear([(16.0, 0.0), (17.0, faint * 0.8)])),
        );
        // Quiet among the streets, the way a sidewalk is.
        s.layers.push(
            Layer::line(
                &format!("{tag}-{id}"),
                "streets",
                *color,
                Prop::exp(1.5, [(14.0, 0.5), (18.0, 1.8)]),
            )
            .zooms(14.0, 24.0)
            .filter(on(values))
            .dashed(dashes)
            .opacity(Prop::linear([
                (14.0, 0.0),
                (15.5, faint * 0.6),
                (17.0, faint),
            ])),
        );
    }
    // Casings first, then fills, so crossing roads of a class merge.
    for class in CLASSES {
        let (_, casing) = class.colors(p);
        s.layers.push(
            Layer::line(
                &format!("{tag}-{}-casing", class.id),
                "streets",
                casing,
                class.width(2.0),
            )
            .zooms(class.cased_from, 24.0)
            .filter(on(class.kinds))
            .opacity(Prop::linear([
                (class.cased_from, 0.0),
                (class.cased_from + 1.0, faint),
            ]))
            .cap(if level == Level::Bridge {
                Cap::Butt
            } else {
                Cap::Round
            }),
        );
    }
    for class in CLASSES {
        let (fill, _) = class.colors(p);
        let fill = if level == Level::Tunnel {
            match fill {
                Prop::Const(c) => Prop::Const(c.mix(p.land, 0.55)),
                _ => Prop::Const(p.road.mix(p.land, 0.4)),
            }
        } else {
            fill
        };
        s.layers.push(
            Layer::line(
                &format!("{tag}-{}", class.id),
                "streets",
                fill,
                class.width(0.0),
            )
            .zooms(class.from, 24.0)
            .filter(on(class.kinds))
            .cap(Cap::Round),
        );
    }
    // Rail: a line crossed by ties, close up.
    let rail = on(&[
        "rail",
        "light_rail",
        "narrow_gauge",
        "tram",
        "monorail",
        "funicular",
    ]);
    s.layers.push(
        Layer::line(
            &format!("{tag}-rail"),
            "streets",
            p.rail,
            Prop::exp(1.4, [(11.0, 0.6), (18.0, 2.4)]),
        )
        .zooms(11.0, 24.0)
        .filter(rail.clone())
        .opacity(faint),
    );
    s.layers.push(
        Layer::line(
            &format!("{tag}-rail-ties"),
            "streets",
            p.rail_tie,
            Prop::exp(1.4, [(15.0, 4.0), (18.0, 8.0)]),
        )
        .zooms(15.0, 24.0)
        .filter(rail)
        .dashed(&[0.15, 1.4])
        .opacity(faint),
    );
}

fn boundaries(s: &mut Style, p: &Palette) {
    let admin = |level: f64| Filter::cmp("admin_level", Cmp::Le, level);
    let on_land = Filter::In(
        "maritime".into(),
        vec![Value::Bool(true), Value::Number(1.0)],
    )
    .not();
    s.layers.push(
        Layer::line(
            "boundary-state",
            "boundaries",
            p.state,
            Prop::exp(1.3, [(3.0, 0.5), (12.0, 1.2)]),
        )
        .zooms(4.0, 24.0)
        .filter(Filter::And(vec![
            admin(4.0),
            admin(2.0).not(),
            on_land.clone(),
        ]))
        .dashed(&[2.5, 2.0]),
    );
    // The country's line on a soft band of its own color.
    s.layers.push(
        Layer::line(
            "boundary-country-band",
            "boundaries",
            p.country,
            Prop::exp(1.3, [(2.0, 2.0), (10.0, 6.0)]),
        )
        .filter(Filter::And(vec![admin(2.0), on_land.clone()]))
        .opacity(0.25),
    );
    s.layers.push(
        Layer::line(
            "boundary-country",
            "boundaries",
            p.country,
            Prop::exp(1.3, [(2.0, 0.6), (10.0, 1.6)]),
        )
        .filter(Filter::And(vec![admin(2.0), on_land])),
    );
}

/// A name label: the feature's name in the reader's language, haloed.
fn text(size: Prop<f32>, color: impl Into<Prop<Color>>, p: &Palette) -> Symbol {
    Symbol {
        text: Some(TextField::shortbread()),
        size,
        color: color.into(),
        halo: Prop::Const(p.halo),
        halo_width: Prop::Const(1.5),
        ..Symbol::default()
    }
}

/// Labels, least important first: later layers place first.
fn labels(s: &mut Style, p: &Palette) {
    // House numbers, close up.
    let mut number = text(Prop::Const(10.0), p.label_faint, p);
    number.text = Some(TextField::Key("housenumber".into()));
    number.halo_width = Prop::Const(1.0);
    s.layers
        .push(Layer::symbol("housenumber", "addresses", number).zooms(17.0, 24.0));
    // Water: lakes and bays at their middle, rivers along them.
    let mut water = text(
        Prop::exp(1.2, [(8.0, 11.0), (16.0, 15.0)]),
        p.water_label,
        p,
    );
    water.halo = Prop::Const(p.water.alpha(0.7));
    water.letter_spacing = 0.04;
    water.rank = Some("way_area".into());
    water.larger_first = true;
    // Lakes as the zoom makes room for them, ponds and fountains close up.
    for (id, from, area) in [("lake", 9.0, 1e6), ("pond", 13.0, 2e4), ("pool", 16.5, 0.0)] {
        s.layers.push(
            Layer::symbol(
                &format!("water-name-{id}"),
                "water_polygons_labels",
                water.clone(),
            )
            .zooms(from, 24.0)
            .filter(Filter::cmp("way_area", Cmp::Ge, area)),
        );
    }
    water.placement = Placement::Line;
    water.spacing = 420.0;
    s.layers.push(
        Layer::symbol("waterway-name", "water_lines_labels", water)
            .zooms(13.0, 24.0)
            .filter(named()),
    );
    pois(s, p);
    // Street names along the streets, and the numbers of main roads on
    // shields.
    let mut street = text(
        Prop::exp(1.25, [(13.0, 10.0), (18.0, 14.5)]),
        p.label_minor,
        p,
    );
    street.placement = Placement::Line;
    street.spacing = 380.0;
    s.layers.push(
        Layer::symbol("street-name-minor", "street_labels", street.clone())
            .zooms(15.0, 24.0)
            .filter(Filter::And(vec![
                kinds(&[
                    "service",
                    "footway",
                    "path",
                    "pedestrian",
                    "cycleway",
                    "track",
                ]),
                named(),
            ])),
    );
    s.layers.push(
        Layer::symbol("street-name", "street_labels", street)
            .zooms(13.0, 24.0)
            .filter(Filter::And(vec![
                kinds(&[
                    "residential",
                    "unclassified",
                    "living_street",
                    "tertiary",
                    "secondary",
                    "primary",
                    "trunk",
                    "motorway",
                ]),
                named(),
            ])),
    );
    let (fill, border, ink) = p.shield;
    let shield = Symbol {
        text: Some(TextField::Key("ref".into())),
        size: Prop::Const(10.0),
        color: Prop::Const(ink),
        halo_width: Prop::Const(0.0),
        weight: FontWeight::Bold,
        placement: Placement::Line,
        spacing: 1100.0,
        padding: 24.0,
        shield: Some(Shield {
            radius: 4.0,
            padding: 3.0,
            ..Shield::new(fill, border)
        }),
        ..Symbol::default()
    };
    s.layers.push(
        Layer::symbol("road-shield", "street_labels", shield)
            .zooms(9.0, 24.0)
            .filter(Filter::And(vec![
                Filter::Has("ref".into()),
                kinds(&["motorway", "trunk", "primary"]),
            ])),
    );
    // Places: neighbourhoods in spaced capitals, then villages, towns and
    // cities by size, regions, countries.
    let mut quarter = text(
        Prop::exp(1.2, [(12.0, 10.0), (16.0, 12.5)]),
        p.label_faint,
        p,
    );
    quarter.uppercase = true;
    quarter.letter_spacing = 0.16;
    quarter.weight = FontWeight::Medium;
    quarter.max_width = 7.0;
    s.layers.push(
        Layer::symbol("place-quarter", "place_labels", quarter.clone())
            .zooms(13.5, 24.0)
            .filter(kinds(&["neighbourhood", "quarter", "locality"])),
    );
    quarter.size = Prop::exp(1.2, [(11.0, 10.5), (15.0, 13.5)]);
    quarter.color = Prop::Const(p.label_minor);
    s.layers.push(
        Layer::symbol("place-suburb", "place_labels", quarter)
            .zooms(11.0, 16.0)
            .filter(kinds(&["suburb"])),
    );
    let mut village = text(
        Prop::exp(1.2, [(10.0, 10.5), (15.0, 15.0)]),
        p.label_minor,
        p,
    );
    village.rank = Some("population".into());
    village.larger_first = true;
    s.layers.push(
        Layer::symbol("place-village", "place_labels", village)
            .zooms(11.0, 24.0)
            .filter(kinds(&["village", "hamlet", "isolated_dwelling", "island"])),
    );
    let mut town = text(Prop::exp(1.2, [(7.0, 11.0), (14.0, 17.0)]), p.label, p);
    town.rank = Some("population".into());
    town.larger_first = true;
    town.weight = FontWeight::Medium;
    s.layers.push(
        Layer::symbol("place-town", "place_labels", town)
            .zooms(8.0, 24.0)
            .filter(kinds(&["town"])),
    );
    // A capital a size above the cities around it.
    let mut city = text(
        Prop::Match {
            key: "kind".into(),
            cases: vec![(
                vec![Value::from("capital")],
                Prop::exp(1.25, [(4.0, 14.5), (13.0, 24.0)]),
            )],
            default: Box::new(Prop::exp(1.25, [(4.0, 12.0), (13.0, 22.0)])),
        },
        p.label,
        p,
    );
    city.rank = Some("population".into());
    city.larger_first = true;
    city.weight = FontWeight::Medium;
    city.halo_width = Prop::Const(1.8);
    s.layers.push(
        Layer::symbol("place-city", "place_labels", city)
            .zooms(4.0, 15.0)
            .filter(kinds(&["city", "capital", "state_capital"])),
    );
    let mut state = text(Prop::exp(1.2, [(4.0, 10.0), (7.0, 13.0)]), p.label_faint, p);
    state.uppercase = true;
    state.letter_spacing = 0.18;
    state.rank = Some("way_area".into());
    state.larger_first = true;
    s.layers.push(
        Layer::symbol("place-state", "boundary_labels", state)
            .zooms(4.0, 8.5)
            .filter(Filter::eq("admin_level", 4.0)),
    );
    // Countries by size: the large from the first zooms, the small, as an
    // island state, once they are more than a speck.
    let mut country = text(Prop::exp(1.3, [(1.0, 11.0), (6.0, 18.0)]), p.label, p);
    country.weight = FontWeight::Bold;
    country.letter_spacing = 0.04;
    country.rank = Some("way_area".into());
    country.larger_first = true;
    country.max_width = 6.0;
    let large = Filter::cmp("way_area", Cmp::Ge, 2e10);
    s.layers.push(
        Layer::symbol(
            "place-country-small",
            "boundary_labels",
            Symbol {
                size: Prop::exp(1.2, [(5.0, 11.0), (8.0, 13.0)]),
                weight: FontWeight::Medium,
                ..country.clone()
            },
        )
        .zooms(5.0, 8.0)
        .filter(Filter::And(vec![
            Filter::eq("admin_level", 2.0),
            large.clone().not(),
        ])),
    );
    s.layers.push(
        Layer::symbol("place-country", "boundary_labels", country)
            .zooms(1.0, 7.0)
            .filter(Filter::And(vec![Filter::eq("admin_level", 2.0), large])),
    );
}

/// Places of interest: a badge of the kind's color over a name in that
/// color, the busiest kinds placed first.
fn pois(s: &mut Style, p: &Palette) {
    let badge = |b: &Badge| {
        if p.colored_pois {
            b.icon_name()
        } else {
            b.grey_name()
        }
    };
    // The icon and the color, chosen by the first key a feature has of
    // the badge table's, then by its value.
    let mut icon: Prop<String> = Prop::Const(String::from(icons::FALLBACK.icon_name()));
    let mut color: Prop<Color> = Prop::Const(name_color(&icons::FALLBACK, p));
    for key in icons::KEYS.iter().rev() {
        let mut icon_cases = Vec::new();
        let mut color_cases = Vec::new();
        for b in icons::BADGES.iter().filter(|b| b.key == *key) {
            let values: Vec<Value> = b.values.iter().map(|v| Value::from(*v)).collect();
            icon_cases.push((values.clone(), Prop::Const(badge(b))));
            color_cases.push((values, Prop::Const(name_color(b, p))));
        }
        icon = Prop::Match {
            key: (*key).into(),
            cases: icon_cases,
            default: Box::new(icon),
        };
        color = Prop::Match {
            key: (*key).into(),
            cases: color_cases,
            default: Box::new(color),
        };
    }
    let mut poi = text(Prop::Const(11.5), color, p);
    poi.icon = Some(icon);
    poi.icon_size = 18.0;
    poi.max_width = 8.0;
    poi.padding = 6.0;
    poi.weight = FontWeight::Medium;
    // Only named places of the kinds the badge table names: a map of every
    // bench and camera says nothing. Landmarks come in first; shops, food
    // and services once the streets have room for them.
    let known = |landmarks: bool| {
        let parts = icons::KEYS.iter().filter_map(|key| {
            let values: Vec<&str> = icons::BADGES
                .iter()
                .filter(|b| b.key == *key && b.landmark() == landmarks)
                .flat_map(|b| b.values.iter().copied())
                .collect();
            (!values.is_empty()).then(|| Filter::is_in(key, values))
        });
        Filter::And(vec![named(), Filter::Or(parts.collect())])
    };
    s.layers.push(
        Layer::symbol("poi", "pois", poi.clone())
            .zooms(16.5, 24.0)
            .filter(known(false)),
    );
    s.layers.push(
        Layer::symbol("poi-landmark", "pois", poi.clone())
            .zooms(15.0, 24.0)
            .filter(known(true)),
    );
    // Railway and metro stations, before every other place.
    poi.icon = Some(Prop::Const(badge(&icons::STATION)));
    poi.color = Prop::Const(name_color(&icons::STATION, p));
    poi.size = Prop::exp(1.2, [(13.0, 11.0), (17.0, 12.5)]);
    s.layers.push(
        Layer::symbol("station", "public_transport", poi)
            .zooms(13.0, 24.0)
            .filter(Filter::And(vec![named(), kinds(&["station", "halt"])])),
    );
}

/// The color a place of interest's name is drawn in.
fn name_color(b: &Badge, p: &Palette) -> Color {
    if !p.colored_pois {
        return p.label_minor;
    }
    let c = b.color();
    if p.dark {
        c.mix(Color::WHITE, 0.35)
    } else {
        c.mix(Color::BLACK, 0.12)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_draws_the_same_layers() {
        let ids = |t: Theme| -> Vec<String> { style(t).layers.into_iter().map(|l| l.id).collect() };
        let streets = ids(Theme::Streets);
        assert!(streets.len() > 60, "{} layers", streets.len());
        assert_eq!(streets, ids(Theme::Light));
        assert_eq!(streets, ids(Theme::Dark));
        assert!(style(Theme::Dark).dark && !style(Theme::Streets).dark);
    }

    /// Every icon name a value can take, through its matches.
    fn names(p: &Prop<String>, out: &mut Vec<String>) {
        match p {
            Prop::Const(v) => out.push(v.clone()),
            Prop::Zoom { stops, .. } => out.extend(stops.iter().map(|s| s.1.clone())),
            Prop::Match { cases, default, .. } => {
                for (_, c) in cases {
                    names(c, out);
                }
                names(default, out);
            }
        }
    }

    #[test]
    fn every_layer_reads_a_shortbread_layer_and_every_badge_is_drawn() {
        const SHORTBREAD: &[&str] = &[
            "ocean",
            "water_polygons",
            "water_polygons_labels",
            "water_lines",
            "water_lines_labels",
            "dam_polygons",
            "dam_lines",
            "pier_polygons",
            "pier_lines",
            "boundaries",
            "boundary_labels",
            "place_labels",
            "land",
            "sites",
            "buildings",
            "addresses",
            "streets",
            "street_polygons",
            "street_labels",
            "street_labels_points",
            "bridges",
            "aerialways",
            "ferries",
            "public_transport",
            "pois",
        ];
        let set = crate::icons::icon_set();
        for theme in [Theme::Streets, Theme::Light, Theme::Dark] {
            for layer in style(theme).layers {
                assert!(
                    SHORTBREAD.contains(&layer.source_layer.as_str()),
                    "{}",
                    layer.id
                );
                if let viso_map::style::Paint::Symbol(sym) = &layer.paint
                    && let Some(icon) = &sym.icon
                {
                    let mut all = Vec::new();
                    names(icon, &mut all);
                    for name in all {
                        assert!(set.has(&name), "{theme:?} {}: no icon {name}", layer.id);
                    }
                }
            }
        }
    }

    #[test]
    fn a_theme_is_named_by_the_page() {
        assert_eq!(Theme::named("dark"), Theme::Dark);
        assert_eq!(Theme::named("light"), Theme::Light);
        assert_eq!(Theme::named("anything"), Theme::Streets);
    }
}
