//! Weather layers through the view and the CPU raster: a radar loop's
//! frames crossfading at a time its timeline cells name, and wind
//! particles stepped and drawn as trails. Both are held to goldens
//! (`BLESS=1` rewrites them).

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted, drive_scripted_frames, golden};
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::render::{Border, Mesh, Primitive, Quad, Rect, Renderer, Rgba};
use viso::ui::{BuildCx, StateValue, WindowConfig};
use viso_map::geo::LngLatBounds;
use viso_map::style::{Color, Style};
use viso_map::{
    Camera, LngLat, Particles, Radar, RadarCells, RasterSource, TileId, View, Wind, WindField,
    map_view,
};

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

fn redraws(n: usize) -> Vec<RawEvent> {
    (0..n)
        .map(|_| RawEvent::RedrawRequested { window: WIN })
        .collect()
}

fn path(name: &str) -> std::path::PathBuf {
    golden::path(env!("CARGO_MANIFEST_DIR"), name)
}

/// A radar frame's tile: a band of rain of `bgra` across the tile's middle
/// third, clear elsewhere.
fn rain(bgra: [u8; 4]) -> impl Fn(TileId) -> viso_map::Reply<Option<Vec<u8>>> {
    move |_tile: TileId| {
        let n = 64usize;
        let mut px = Vec::with_capacity(n * n * 4);
        for y in 0..n {
            for _ in 0..n {
                px.extend_from_slice(if (n / 3..2 * n / 3).contains(&y) {
                    &bgra
                } else {
                    &[0, 0, 0, 0]
                });
            }
        }
        viso_map::Reply::ready(Ok(Some(support::png(n as u32, n as u32, &px))))
    }
}

fn cells_of(app: &DrivenApp<App>, cells: RadarCells) -> (f32, bool) {
    let s = app.states();
    let t = match s.get(cells.time) {
        Some(StateValue::Float(t)) => t,
        other => panic!("{other:?}"),
    };
    let p = matches!(s.get(cells.playing), Some(StateValue::Bool(true)));
    (t, p)
}

#[test]
fn a_radar_loop_crossfades_its_frames_at_its_timeline_time() {
    let cells: Rc<RefCell<Option<RadarCells>>> = Rc::default();
    let seen = Rc::clone(&cells);
    let slot = support::slot();
    let s = Rc::clone(&slot);
    SETUP.with(|setup| {
        *setup.borrow_mut() = Some(Box::new(move |cx| {
            // Paused halfway through the fade from the red frame to the
            // blue one: a fade over the last half of each 300 s step.
            let c = RadarCells {
                time: cx.state(StateValue::Float(225.0)),
                playing: cx.state(StateValue::Bool(false)),
            };
            *seen.borrow_mut() = Some(c);
            let radar = Radar::new([
                (0.0, RasterSource::new(rain([0, 0, 255, 255]), 0, 8)),
                (300.0, RasterSource::new(rain([255, 0, 0, 255]), 0, 8)),
                (600.0, RasterSource::new(rain([0, 255, 0, 255]), 0, 8)),
            ])
            .fade(0.5)
            .opacity(0.8);
            map_view(viso_map::MemorySource::new())
                .camera(Camera::new(LngLat::new(0.0, 0.0), 2.0))
                .style(Style::new("plain", Color::rgb(230, 230, 230)))
                .radar(radar)
                .radar_cells(c)
                .handle(support::bind(cx, &s))
                .build(cx);
        }))
    });
    let app = drive_scripted::<App>(redraws(20), STEP);
    let handle = slot.get().expect("built");
    let cells = cells.borrow().expect("cells");
    let (w, h, px) = app.pixels().expect("a software surface");
    support::save("radar-crossfade", w, h, &px);
    assert_eq!(handle.radar_time(app.states()), Some((225.0, false, 600.0)));
    assert_eq!(cells_of(&app, cells), (225.0, false));
    // Red and blue both show in the rain band, at the middle of a tile.
    let at = |x: usize, y: usize| {
        let i = (y * w as usize + x) * 4;
        [px[i + 2], px[i + 1], px[i]].map(i32::from)
    };
    let mut mixed = 0;
    for y in 0..h as usize {
        let c = at(w as usize / 2, y);
        if c[0] > c[1] + 40 && c[2] > c[1] + 40 {
            mixed += 1;
        }
    }
    assert!(mixed > 10, "{mixed}");
    golden::check_bgra8(&path("radar-crossfade"), w, h, &px, 2);
}

#[test]
fn a_playing_radar_moves_its_timeline_and_a_written_time_seeks_it() {
    let cells: Rc<RefCell<Option<RadarCells>>> = Rc::default();
    let seen = Rc::clone(&cells);
    SETUP.with(|setup| {
        *setup.borrow_mut() = Some(Box::new(move |cx| {
            let c = RadarCells::new(cx, true);
            *seen.borrow_mut() = Some(c);
            let radar = Radar::new([
                (0.0, RasterSource::new(rain([0, 0, 255, 255]), 0, 8)),
                (300.0, RasterSource::new(rain([255, 0, 0, 255]), 0, 8)),
            ])
            .rate(300.0)
            .repeat(None);
            map_view(viso_map::MemorySource::new())
                .camera(Camera::new(LngLat::new(0.0, 0.0), 2.0))
                .style(Style::new("plain", Color::rgb(230, 230, 230)))
                .radar(radar)
                .radar_cells(c)
                .build(cx);
        }))
    });
    let mut app = drive_scripted_frames::<App>(redraws(10), STEP, 10);
    let cells = cells.borrow().expect("cells");
    let (t, playing) = cells_of(&app, cells);
    assert!(playing && t > 0.0 && t < 300.0, "{t}");
    // Played to its end, it stops there.
    app.step(redraws(90), 90);
    assert_eq!(cells_of(&app, cells), (300.0, true));
}

/// A field of wind turning about the middle of a box of places.
fn swirl() -> Arc<WindField> {
    let (w, h) = (17u32, 13u32);
    let mut u = Vec::new();
    let mut v = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 / (w - 1) as f32 - 0.5;
            let dy = 0.5 - y as f32 / (h - 1) as f32;
            // Counter-clockwise, stronger outward.
            u.push(-dy * 40.0);
            v.push(dx * 40.0);
        }
    }
    Arc::new(
        WindField::new(
            LngLatBounds {
                west: -20.0,
                south: -15.0,
                east: 20.0,
                north: 15.0,
            },
            w,
            h,
            u,
            v,
        )
        .expect("a field"),
    )
}

#[test]
fn wind_particles_step_the_same_and_draw_their_trails() {
    let wind = Wind::new(swirl()).particles(600).seed(11).trail(10);
    let view = View::new(Camera::new(LngLat::new(0.0, 0.0), 3.0), [W, H]);
    let mut p = Particles::new(&wind);
    for _ in 0..45 {
        p.step(&wind, &view, 1.0 / 30.0);
    }
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    p.trails(&wind, &view, &mut vertices, &mut indices);

    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W as u32, H as u32);
    let format = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let frame = vec![
        Primitive::Quad(Quad {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            },
            color: Rgba::new(0.02, 0.03, 0.05, 1.0),
            radius: 0.0,
            border: Border::NONE,
        }),
        Primitive::Mesh(Mesh::new(vertices, indices)),
    ];
    r.upload(&mut gpu, &frame);
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    let px = gpu.read_pixels_bgra8(surface);
    support::save("wind-trails", W as u32, H as u32, &px);
    let lit = px.as_chunks::<4>().0.iter().filter(|p| p[1] > 40).count();
    assert!(lit > 1500, "{lit}");
    golden::check_bgra8(&path("wind-trails"), W as u32, H as u32, &px, 2);
}

#[test]
fn wind_moves_over_the_view_frame_after_frame() {
    let slot = support::slot();
    let (s, tap) = (Rc::clone(&slot), Rc::clone(&slot));
    SETUP.with(|setup| {
        *setup.borrow_mut() = Some(Box::new(move |cx| {
            let tap = Rc::clone(&tap);
            map_view(viso_map::MemorySource::new())
                .camera(Camera::new(LngLat::new(0.0, 0.0), 3.0))
                .style(Style::new("plain", Color::rgb(20, 24, 30)))
                .wind(Wind::new(swirl()).particles(800))
                .handle(support::bind(cx, &s))
                .on_tap(move |cx, _| tap.get().expect("built").set_wind(cx, None))
                .build(cx);
        }))
    });
    let mut app = drive_scripted_frames::<App>(redraws(30), STEP, 30);
    let ink = |app: &DrivenApp<App>| {
        let (_, _, px) = app.pixels().expect("pixels");
        px.as_chunks::<4>()
            .0
            .iter()
            .filter(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]) > 200)
            .count()
    };
    let (_, _, before) = app.pixels().expect("pixels");
    assert!(ink(&app) > 300, "{}", ink(&app));
    app.step(redraws(10), 10);
    let (_, _, after) = app.pixels().expect("pixels");
    assert_ne!(before, after, "the particles moved");
    // A tap takes the wind away.
    let tap = |phase| {
        RawEvent::Pointer(viso::platform::RawPointer::mouse(
            WIN,
            160.0,
            120.0,
            if phase == viso::platform::PointerPhase::Up {
                viso::platform::PointerButtons::NONE
            } else {
                viso::platform::PointerButtons::PRIMARY
            },
            viso::platform::Modifiers::default(),
            phase,
        ))
    };
    let mut script = vec![
        tap(viso::platform::PointerPhase::Down),
        tap(viso::platform::PointerPhase::Up),
    ];
    script.extend(redraws(30));
    app.step(script, 30);
    assert!(ink(&app) < 10, "{}", ink(&app));
}
