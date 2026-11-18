//! Buildings' shadows under the sun, through the view and the CPU raster:
//! cast away from the sun under the buildings and over the ground, as
//! dark where two overlap as where one falls, and gone without a sun. Held
//! to a golden (`BLESS=1` rewrites it).

mod support;

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted, golden};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::ui::{BuildCx, WindowConfig};
use viso_map::mvt::{GeomType, TileEncoder};
use viso_map::style::{Color, Layer, Style};
use viso_map::{Camera, LngLat, MemorySource, Sun, TileId, map_view};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const W: f64 = 320.0;
const H: f64 = 240.0;

type Setup = Box<dyn Fn(&mut BuildCx<'_>)>;

thread_local! {
    static SETUP: RefCell<Option<Setup>> = const { RefCell::new(None) };
}

struct App;

impl Application for App {
    fn new(_: &mut AppCx) -> Self {
        App
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            size: (W, H),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        support::patient(cx, |cx| {
            SETUP.with(|s| (s.borrow().as_ref().expect("a setup"))(cx));
        });
    }
}

/// The tile the view shows, at zoom 16 in central Europe.
const TILE: TileId = TileId::new(16, 34_000, 22_000);

/// A block of grass crossed by a road, with buildings: two towers side by
/// side whose shadows overlap, an L-shaped block and a block around a
/// courtyard.
fn town() -> Vec<u8> {
    let mut t = TileEncoder::new();
    let mut cover = t.layer("landcover", 4096);
    let all: &[[i32; 2]] = &[[-64, -64], [4160, -64], [4160, 4160], [-64, 4160]];
    cover.feature(None, GeomType::Polygon, &[all], &[]);
    cover.finish();
    let mut roads = t.layer("roads", 4096);
    let road: &[[i32; 2]] = &[[-64, 2500], [4160, 2500]];
    roads.feature(None, GeomType::Line, &[road], &[]);
    roads.finish();
    let mut b = t.layer("building", 4096);
    let mut building = |rings: &[&[[i32; 2]]], height: f64| {
        b.feature(None, GeomType::Polygon, rings, &[("height", height.into())]);
    };
    let tower: &[[i32; 2]] = &[[1500, 2000], [1800, 2000], [1800, 2300], [1500, 2300]];
    building(&[tower], 40.0);
    let twin: &[[i32; 2]] = &[[1250, 2000], [1450, 2000], [1450, 2300], [1250, 2300]];
    building(&[twin], 40.0);
    let ell: &[[i32; 2]] = &[
        [2300, 1900],
        [2900, 1900],
        [2900, 2100],
        [2500, 2100],
        [2500, 2400],
        [2300, 2400],
    ];
    building(&[ell], 15.0);
    let court: &[[i32; 2]] = &[[1000, 2650], [1800, 2650], [1800, 3000], [1000, 3000]];
    let yard: &[[i32; 2]] = &[[1150, 2700], [1150, 2960], [1650, 2960], [1650, 2700]];
    building(&[court, yard], 12.0);
    b.finish();
    t.finish()
}

fn style() -> Style {
    Style::new("town", Color::rgb(236, 232, 224))
        .with(Layer::fill("grass", "landcover", Color::rgb(198, 222, 176)))
        .with(Layer::line("road", "roads", Color::WHITE, 9.0))
        .with(Layer::extrusion(
            "building",
            "building",
            Color::rgb(214, 204, 196),
            10.0,
        ))
        .with(Layer::line(
            "building-edge",
            "building",
            Color::rgb(160, 150, 142),
            0.8,
        ))
}

/// The middle of the tile.
fn middle() -> LngLat {
    let (nw, side) = viso_map::geo::tile_square(TILE);
    viso_map::WorldPoint::new(nw.x + side / 2.0, nw.y + side / 2.0).to_lng_lat()
}

/// The view point of tile unit `p`.
fn at(p: [f64; 2]) -> [f64; 2] {
    let k = 512.0 / 4096.0;
    [W / 2.0 + (p[0] - 2048.0) * k, H / 2.0 + (p[1] - 2048.0) * k]
}

fn draw(sun: Option<Sun>) -> (u32, u32, Vec<u8>) {
    SETUP.with(|setup| {
        *setup.borrow_mut() = Some(Box::new(move |cx| {
            let mut map = map_view(MemorySource::new().with(TILE, town()))
                .source_zooms(0, 16)
                .camera(Camera::new(middle(), 16.0))
                .style(style());
            if let Some(sun) = sun {
                map = map.sun(sun);
            }
            map.build(cx);
        }))
    });
    let redraws = (0..30)
        .map(|_| RawEvent::RedrawRequested { window: WIN })
        .collect();
    let app: DrivenApp<App> = drive_scripted(redraws, STEP);
    app.pixels().expect("a software surface")
}

fn luma(px: &(u32, u32, Vec<u8>), p: [f64; 2]) -> i32 {
    let (w, _, px) = px;
    let i = ((p[1].round() as u32 * w + p[0].round() as u32) * 4) as usize;
    i32::from(px[i]) + i32::from(px[i + 1]) + i32::from(px[i + 2])
}

#[test]
fn buildings_cast_their_shadows_away_from_the_sun_and_darken_once() {
    // The sun low in the south-southeast: shadows fall north-northwest.
    let sun = Sun::new(160.0, 35.0);
    let lit = draw(None);
    let shaded = draw(Some(sun));
    support::save("sun-none", lit.0, lit.1, &lit.2);
    support::save("sun-shadows", shaded.0, shaded.1, &shaded.2);
    let grass = luma(&lit, at([2000.0, 1500.0]));
    // North of the tower its shadow lies on the grass; south of it, none.
    let north = at([1650.0, 1850.0]);
    assert!(
        luma(&shaded, north) + 40 < luma(&lit, north),
        "shaded north"
    );
    let south = at([1650.0, 2420.0]);
    assert!(
        (luma(&shaded, south) - luma(&lit, south)).abs() <= 3,
        "lit south"
    );
    // The shadow is under the building: its roof is as it was.
    let roof = at([1650.0, 2150.0]);
    assert!(
        (luma(&shaded, roof) - luma(&lit, roof)).abs() <= 3,
        "the roof"
    );
    // Where the two towers' shadows overlap it is as dark as where either
    // falls alone.
    let one = luma(&shaded, at([1600.0, 1700.0]));
    let both = luma(&shaded, at([1367.0, 1700.0]));
    let alone = luma(&shaded, at([1100.0, 1700.0]));
    assert!(one + 40 < grass, "{one} {grass}");
    assert!(
        (both - one).abs() <= 3 && (alone - one).abs() <= 3,
        "{one} {both} {alone}"
    );
    // The courtyard is shaded as far as the shadow of its southern side
    // reaches, and lit past it.
    let yard_shaded = at([1400.0, 2920.0]);
    let yard_lit = at([1400.0, 2730.0]);
    assert!(luma(&shaded, yard_shaded) + 40 < luma(&lit, yard_shaded));
    assert!((luma(&shaded, yard_lit) - luma(&lit, yard_lit)).abs() <= 3);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "sun-shadows"),
        shaded.0,
        shaded.1,
        &shaded.2,
        2,
    );
}
