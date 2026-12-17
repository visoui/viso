//! The standard native libraries every registry holds: `viso::text`,
//! `viso::math`, `viso::time`, `viso::clipboard`, `viso::appearance`,
//! `viso::i18n`, the event methods of `viso::event`, the navigator of
//! `viso::nav`, the widgets of `viso::widgets`, the URL parsers of
//! `viso::url`, the window title, badge and shortcuts of `viso::shell`, and
//! the alerts, confirmations and action sheets of `viso::dialog`. The
//! scheduler traits (`viso::game` and its `quick` module) are the game
//! runtime's, registered by it.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::future::Future;
use core::pin::Pin;
use core::time::Duration;

use super::{
    NativeCx, NativeError, NativeFunction, NativeLibrary, NativeObject, NativeType, Obj, Timers,
};
use viso_schema::env::ColorScheme;

#[cfg(not(feature = "std"))]
#[allow(unused_imports)]
use crate::float::FloatMath as _;

/// The Rust name of each standard library under
/// [`libraries`](super::libraries), by its path.
pub const STANDARD_NAMES: &[(&str, &str)] = &[
    ("viso::text", "TEXT"),
    ("viso::math", "MATH"),
    ("viso::color", "COLOR"),
    ("viso::time", "TIME"),
    ("viso::clipboard", "CLIPBOARD"),
    ("viso::appearance", "APPEARANCE"),
    ("viso::i18n", "I18N"),
    ("viso::input", "INPUT"),
    ("viso::event", "EVENT"),
    ("viso::nav", "NAV"),
    ("viso::widgets", "WIDGETS"),
    ("viso::url", "URL"),
    ("viso::shell", "SHELL"),
    ("viso::dialog", "DIALOG"),
];

/// The standard library holding the native at `path`, by its Rust name: the
/// one whose path is the longest prefix of it.
pub fn standard_name(path: &str) -> Option<&'static str> {
    STANDARD_NAMES
        .iter()
        .filter(|(library, _)| {
            path.strip_prefix(library)
                .is_some_and(|rest| rest.starts_with("::"))
        })
        .max_by_key(|(library, _)| library.len())
        .map(|&(_, name)| name)
}

/// Every standard library.
pub static STANDARD: &[&NativeLibrary] = &[
    &TEXT,
    &MATH,
    &COLOR,
    &TIME,
    &CLIPBOARD,
    &APPEARANCE,
    &crate::i18n::I18N,
    &crate::input::INPUT,
    &crate::event::EVENT,
    &crate::nav::NAV,
    &super::widgets::WIDGETS,
    &crate::url::URL,
    &crate::shell::SHELL,
    &crate::dialog::DIALOG,
];

/// Text functions; `len` counts Unicode scalar values.
pub static TEXT: NativeLibrary = NativeLibrary {
    path: "viso::text",
    version: 1,
    functions: &[
        crate::native!(fn "upper" |cx, text: String| -> String {
            cx.spend(scan_units(&text))?;
            Ok(text.to_uppercase())
        })
        .pure(),
        crate::native!(fn "lower" |cx, text: String| -> String {
            cx.spend(scan_units(&text))?;
            Ok(text.to_lowercase())
        })
        .pure(),
        crate::native!(fn "trim" |_cx, text: String| -> String { Ok(text.trim().to_owned()) })
            .pure(),
        crate::native!(fn "len" |cx, text: String| -> i64 {
            cx.spend(scan_units(&text))?;
            Ok(text.chars().count() as i64)
        })
        .pure(),
        crate::native!(fn "contains" |cx, text: String, part: String| -> bool {
            cx.spend(scan_units(&text))?;
            Ok(text.contains(&part))
        })
        .pure(),
        // A whole decimal number, its sign optional; `None` for anything
        // else and for one past `I64`.
        crate::native!(fn "parse_int" |_cx, text: String| -> Option<i64> {
            Ok(text.parse().ok())
        })
        .pure(),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// The fuel a text native reading all of `text` spends past its call's
/// own: a unit per 64 bytes, as the VM's string ops spend.
fn scan_units(text: &str) -> u64 {
    (text.len() / 64) as u64
}

/// Colors past what a hex literal names: Display P3's wider gamut and light
/// past SDR white. Each is an ordinary `Color`; a display that cannot show
/// it maps it into what it can, its hue kept, and a window showing one draws
/// into an extended-range surface while it does.
pub static COLOR: NativeLibrary = NativeLibrary {
    path: "viso::color",
    version: 1,
    functions: &[
        // Display P3 channels in `[0, 1]`, sRGB-encoded, as CSS's
        // `color(display-p3 r g b)`.
        crate::native!(fn "p3" |_cx, r: f32, g: f32, b: f32| -> super::PackedColor {
            Ok(super::PackedColor::of(
                viso_math::DisplayP3 { r, g, b, a: 1.0 }.into_linear_straight(),
            ))
        })
        .pure()
        .realtime_safe(),
        // OkLCh lightness `[0, 1]`, chroma and hue in degrees, as CSS's
        // `oklch(l c h)`.
        crate::native!(fn "oklch" |_cx, l: f32, c: f32, h: f32| -> super::PackedColor {
            Ok(super::PackedColor::of(viso_math::LinearStraight::oklch(l, c, h, 1.0)))
        })
        .pure()
        .realtime_safe(),
        // Linear sRGB channels, unbounded: `1` is SDR white, `2` twice as
        // bright, a negative one outside sRGB's gamut.
        crate::native!(fn "linear" |_cx, r: f32, g: f32, b: f32| -> super::PackedColor {
            Ok(super::PackedColor::of(viso_math::LinearStraight::new(r, g, b, 1.0)))
        })
        .pure()
        .realtime_safe(),
        // `color` at opacity `a`, `[0, 1]`.
        crate::native!(fn "alpha" |_cx, color: super::PackedColor, a: f32| -> super::PackedColor {
            let c = color.color();
            Ok(super::PackedColor::of(viso_math::LinearStraight {
                a: a.clamp(0.0, 1.0),
                ..c
            }))
        })
        .pure()
        .realtime_safe(),
        // How much brighter than SDR white its brightest channel is: `1` for
        // every color a hex literal names.
        crate::native!(fn "brightness" |_cx, color: super::PackedColor| -> f32 {
            let c = color.color();
            Ok(c.r.max(c.g).max(c.b).max(0.0))
        })
        .pure()
        .realtime_safe(),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// `F64` math and the `F32` vectors. Every function is `cross_platform`:
/// the basic operations and `sqrt` round as IEEE 754 says, and the
/// transcendentals are computed by [`libm`]'s software implementations, never
/// the host's, so each Tier-1 target returns the same bits.
pub static MATH: NativeLibrary = NativeLibrary {
    path: "viso::math",
    version: 1,
    functions: &[
        crate::native!(fn "sqrt" |_cx, x: f64| -> f64 { Ok(x.sqrt()) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "abs" |_cx, x: f64| -> f64 { Ok(x.abs()) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "floor" |_cx, x: f64| -> f64 { Ok(x.floor()) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "round" |_cx, x: f64| -> f64 { Ok(x.round()) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "min" |_cx, a: f64, b: f64| -> f64 { Ok(a.min(b)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "max" |_cx, a: f64, b: f64| -> f64 { Ok(a.max(b)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "clamp" |_cx, x: f64, low: f64, high: f64| -> f64 {
            if low <= high {
                Ok(x.clamp(low, high))
            } else {
                Err(NativeError::new(format!("the range {low}..={high} is empty")))
            }
        })
        .pure()
        .realtime_safe(),
        crate::native!(fn "sin" |_cx, x: f64| -> f64 { Ok(libm::sin(x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "cos" |_cx, x: f64| -> f64 { Ok(libm::cos(x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "tan" |_cx, x: f64| -> f64 { Ok(libm::tan(x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "atan" |_cx, x: f64| -> f64 { Ok(libm::atan(x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "atan2" |_cx, y: f64, x: f64| -> f64 { Ok(libm::atan2(y, x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "exp" |_cx, x: f64| -> f64 { Ok(libm::exp(x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "log" |_cx, x: f64| -> f64 { Ok(libm::log(x)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "pow" |_cx, x: f64, y: f64| -> f64 { Ok(libm::pow(x, y)) })
            .pure()
            .realtime_safe(),
        crate::native!(fn "hypot" |_cx, x: f64, y: f64| -> f64 { Ok(libm::hypot(x, y)) })
            .pure()
            .realtime_safe(),
    ],
    types: &[
        NativeType::value("Vec2F32", &super::vector::VEC2_METHODS),
        NativeType::value("Vec3F32", &super::vector::VEC3_METHODS),
        NativeType::value("Vec4F32", &super::vector::VEC4_METHODS),
        NativeType::value("QuatF32", &super::vector::QUAT_METHODS),
    ],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// A running clock, the object behind a `viso::time::Stopwatch` handle.
/// Starting one needs the monotonic clock of `std`; without it `start`
/// fails.
#[derive(Debug)]
pub struct Stopwatch(#[cfg(feature = "std")] std::time::Instant);

impl NativeObject for Stopwatch {
    const PATH: &'static str = "viso::time::Stopwatch";
}

static STOPWATCH_METHODS: [NativeFunction; 2] = [
    crate::native!(action "start" |_cx| -> Obj<Stopwatch> {
        start_stopwatch().map(Obj::new)
    }),
    crate::native!(action "elapsed_ms" |_cx, this: Obj<Stopwatch>| -> f64 {
        Ok(elapsed_ms(&this))
    }),
];

/// A stopwatch started now.
#[cfg(feature = "std")]
fn start_stopwatch() -> Result<Stopwatch, NativeError> {
    Ok(Stopwatch(std::time::Instant::now()))
}

/// An error: without `std` there is no clock to start one on.
#[cfg(not(feature = "std"))]
fn start_stopwatch() -> Result<Stopwatch, NativeError> {
    Err(NativeError::new(
        "`viso::time::Stopwatch` needs a monotonic clock, which a build without `std` lacks",
    ))
}

/// The milliseconds since `stopwatch` started.
#[cfg(feature = "std")]
fn elapsed_ms(stopwatch: &Stopwatch) -> f64 {
    stopwatch.0.elapsed().as_secs_f64() * 1000.0
}

/// Without `std` a stopwatch measures nothing.
#[cfg(not(feature = "std"))]
fn elapsed_ms(_stopwatch: &Stopwatch) -> f64 {
    0.0
}

/// Clocks and waits. Reading a clock is an action: two reads differ.
pub static TIME: NativeLibrary = NativeLibrary {
    path: "viso::time",
    version: 1,
    functions: &[
        crate::native!(task "sleep" async |cx, duration: Duration| -> () {
            let wait = wait_for(cx, duration)?;
            Ok(async move {
                wait.await;
                Ok(())
            })
        }),
        crate::native!(action "now" |cx| -> f64 { now(cx) }),
    ],
    types: &[NativeType::new("Stopwatch", &STOPWATCH_METHODS)],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// The seconds the host's clock has run, which a brush reads as `time`;
/// without one, the seconds since the process first read it.
#[cfg(feature = "std")]
fn now(cx: &mut NativeCx<'_>) -> Result<f64, NativeError> {
    static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let host = cx
        .service::<Box<dyn Timers>>()
        .ok()
        .and_then(|timers| timers.elapsed());
    let elapsed = host.unwrap_or_else(|| ORIGIN.get_or_init(std::time::Instant::now).elapsed());
    Ok(elapsed.as_secs_f64())
}

/// The seconds the host's clock has run: without `std` only a host can
/// tell.
#[cfg(not(feature = "std"))]
fn now(cx: &mut NativeCx<'_>) -> Result<f64, NativeError> {
    let timers = cx.service::<Box<dyn Timers>>()?;
    timers
        .elapsed()
        .map(|elapsed| elapsed.as_secs_f64())
        .ok_or_else(|| NativeError::new("the host keeps no clock for `viso::time::now`"))
}

/// Work that finishes once `duration` has passed, on the host's [`Timers`],
/// else on the process's timer thread.
#[cfg(feature = "std")]
fn wait_for(
    cx: &mut NativeCx<'_>,
    duration: Duration,
) -> Result<Pin<Box<dyn Future<Output = ()>>>, NativeError> {
    Ok(match cx.service::<Box<dyn Timers>>() {
        Ok(timers) => timers.sleep(duration),
        Err(_) => super::timers::sleep_on_thread(duration),
    })
}

/// Work that finishes once `duration` has passed, on the host's [`Timers`]:
/// without `std` there is no timer thread to fall back to.
#[cfg(not(feature = "std"))]
fn wait_for(
    cx: &mut NativeCx<'_>,
    duration: Duration,
) -> Result<Pin<Box<dyn Future<Output = ()>>>, NativeError> {
    Ok(cx.service::<Box<dyn Timers>>()?.sleep(duration))
}

/// The host clipboard service natives read and write, installed on a
/// [`Vm`](crate::Vm) as a `Box<dyn Clipboard>`.
pub trait Clipboard {
    /// The clipboard text, if it holds text, once the platform answers: a
    /// read may wait on a permission prompt, so it never blocks the loop.
    fn read_text(&mut self) -> Pin<Box<dyn Future<Output = Option<String>>>>;

    /// Replaces the clipboard contents with `text`.
    fn write_text(&mut self, text: &str);
}

/// The host service the appearance natives reach, installed on a
/// [`Vm`](crate::Vm) as a `Box<dyn Appearance>`.
pub trait Appearance {
    /// Asks the app to draw every window in `scheme`, or with `None` in the
    /// system's scheme again.
    fn set_color_scheme(&mut self, scheme: Option<ColorScheme>);

    /// Asks the app to show `material` behind its windows.
    fn set_window_material(&mut self, material: WindowMaterial);

    /// Asks the app to blur what lies behind its windows by `radius` points
    /// while they show [`WindowMaterial::Blur`], or by the system's radius
    /// with `None`.
    fn set_window_blur(&mut self, radius: Option<f32>);
}

crate::schema_enum! {
    /// What the system shows behind a window where the app draws nothing:
    /// nothing but the app's background, one of the system's materials, or
    /// the desktop behind, blurred or as it is. A window opened opaque stays
    /// opaque, as it does where the platform draws no material.
    WindowMaterial = "viso::appearance::WindowMaterial" {
        None = "none", Mica = "mica", MicaAlt = "mica_alt", Acrylic = "acrylic",
        Vibrancy = "vibrancy", Blur = "blur", Transparent = "transparent",
    }
}

/// The scheme the app draws in: `prefer_light()` and `prefer_dark()` hold
/// it whatever the system's, `follow_system()` lets it follow the system
/// again. `env.color_scheme` reads the scheme in effect.
/// `set_window_material(m)` shows `m` behind the app's windows;
/// `set_window_blur(r)` blurs the desktop behind them by `r` points, and
/// `system_window_blur()` by the system's radius again.
pub static APPEARANCE: NativeLibrary = NativeLibrary {
    path: "viso::appearance",
    version: 1,
    functions: &[
        crate::native!(action "prefer_light" |cx| -> () {
            cx.service::<Box<dyn Appearance>>()?.set_color_scheme(Some(ColorScheme::Light));
            Ok(())
        }),
        crate::native!(action "prefer_dark" |cx| -> () {
            cx.service::<Box<dyn Appearance>>()?.set_color_scheme(Some(ColorScheme::Dark));
            Ok(())
        }),
        crate::native!(action "follow_system" |cx| -> () {
            cx.service::<Box<dyn Appearance>>()?.set_color_scheme(None);
            Ok(())
        }),
        crate::native!(action "set_window_material" |cx, material: WindowMaterial| -> () {
            cx.service::<Box<dyn Appearance>>()?.set_window_material(material);
            Ok(())
        }),
        crate::native!(action "set_window_blur" |cx, radius: f32| -> () {
            cx.service::<Box<dyn Appearance>>()?.set_window_blur(Some(radius));
            Ok(())
        }),
        crate::native!(action "system_window_blur" |cx| -> () {
            cx.service::<Box<dyn Appearance>>()?.set_window_blur(None);
            Ok(())
        }),
    ],
    types: &[NativeType::enumeration(
        "WindowMaterial",
        WindowMaterial::VARIANTS,
    )],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// The clipboard, behind the `clipboard.read` and `clipboard.write`
/// capabilities.
pub static CLIPBOARD: NativeLibrary = NativeLibrary {
    path: "viso::clipboard",
    version: 1,
    functions: &[
        crate::native!(task "read_text" async |cx| -> Option<String> {
            let read = cx.service::<Box<dyn Clipboard>>()?.read_text();
            Ok(async move { Ok(read.await) })
        })
        .requires(&["clipboard.read"]),
        crate::native!(action "write_text" |cx, text: String| -> () {
            cx.service::<Box<dyn Clipboard>>()?.write_text(&text);
            Ok(())
        })
        .requires(&["clipboard.write"]),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
