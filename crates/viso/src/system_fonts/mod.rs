//! System fonts: the platform bindings behind [`viso_text::SystemFontProvider`]
//! and [`viso_text::ColorGlyphRasterizer`].
//!
//! viso-text stays a pure algorithm layer, so each OS query lives here in the
//! facade, one module per platform font API:
//!
//! | target                          | resolver                       | module         |
//! |---------------------------------|--------------------------------|----------------|
//! | macOS / iOS                     | CoreText cascade               | `coretext`     |
//! | Windows                         | DirectWrite system collection  | `directwrite`  |
//! | Linux / BSD (not Android)       | fontconfig, loaded at runtime  | `fontconfig`   |
//! | Android                         | `AFontMatcher`, else `fonts.xml` | `android`    |
//! | everything else (WASM)          | none — the application's fonts | —              |
//! | an embedded build               | none — the application's fonts | —              |
//!
//! Every resolver answers the same question — a face for a role, style,
//! language and sample run — with the face's own file bytes and collection
//! index, so shaping, coverage and the portable color raster
//! ([`viso_text::raster_color`]) read the real tables. Only Apple targets
//! rasterize glyphs through the platform ([`PlatformColorRaster`]); elsewhere color glyphs
//! are painted from the face's `COLR` / `CBDT` / `sbix` tables and the platform
//! raster declines.
//!
//! An embedded profile reads no system font unless built with `system-fonts`
//! (`cfg(viso_no_system_fonts)`). A headless build reads them as its target
//! does, behind the application's own: an app that packages every face it
//! draws in draws the same on every host.

#[cfg(all(target_os = "android", not(viso_no_system_fonts)))]
mod android;
#[cfg(any(all(target_os = "android", not(viso_no_system_fonts)), test))]
mod android_config;
#[cfg(all(any(target_os = "macos", target_os = "ios"), not(viso_no_system_fonts)))]
mod coretext;
#[cfg(all(target_os = "windows", not(viso_no_system_fonts)))]
mod directwrite;
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios")),
    not(viso_no_system_fonts)
))]
mod dylib;
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android")),
    not(viso_no_system_fonts)
))]
mod fontconfig;
#[cfg(any(
    all(
        any(
            target_os = "windows",
            all(unix, not(any(target_os = "macos", target_os = "ios")))
        ),
        not(viso_no_system_fonts)
    ),
    test
))]
mod sample;

#[cfg(all(any(target_os = "macos", target_os = "ios"), not(viso_no_system_fonts)))]
pub use coretext::{
    CoreTextColorRaster as PlatformColorRaster, CoreTextProvider as PlatformFontProvider,
    LiveFontRegistry, WorkerFont as PlatformWorkerFont, WorkerMasks as PlatformMasks,
};

#[cfg(any(not(any(target_os = "macos", target_os = "ios")), viso_no_system_fonts))]
pub use declining::{
    LiveFontRegistry, NoColorRaster as PlatformColorRaster, NoMasks as PlatformMasks,
    NoWorkerFont as PlatformWorkerFont,
};

#[cfg(all(target_os = "windows", not(viso_no_system_fonts)))]
pub use directwrite::DirectWriteProvider as PlatformFontProvider;

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android")),
    not(viso_no_system_fonts)
))]
pub use fontconfig::FontconfigProvider as PlatformFontProvider;

#[cfg(all(target_os = "android", not(viso_no_system_fonts)))]
pub use android::AndroidFontProvider as PlatformFontProvider;

#[cfg(any(not(any(target_os = "windows", unix)), viso_no_system_fonts))]
pub use no_system::NoSystemFonts as PlatformFontProvider;

/// A system font file's contents, shared by every window and shaper in the
/// process: a file still held anywhere is handed out again instead of being
/// read once more, and one no longer held is read afresh.
#[cfg(all(
    any(
        target_os = "windows",
        all(unix, not(any(target_os = "macos", target_os = "ios")))
    ),
    not(viso_no_system_fonts)
))]
fn read_font_file(path: &std::path::Path) -> Option<std::sync::Arc<[u8]>> {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    static FILES: OnceLock<Mutex<HashMap<PathBuf, Weak<[u8]>>>> = OnceLock::new();
    let files = FILES.get_or_init(Default::default);
    if let Some(held) = files.lock().ok()?.get(path).and_then(Weak::upgrade) {
        return Some(held);
    }
    let bytes: Arc<[u8]> = std::fs::read(path).ok()?.into();
    let mut files = files.lock().ok()?;
    if let Some(held) = files.get(path).and_then(Weak::upgrade) {
        return Some(held);
    }
    files.retain(|_, file| file.strong_count() > 0);
    files.insert(path.to_path_buf(), Arc::downgrade(&bytes));
    Some(bytes)
}

/// Whether the platform's own text is drawn smoothed, so text drawn here is
/// grown to match: on macOS unless the user turned `AppleFontSmoothing` to
/// `0` (for this app or every app), as AppKit reads it; never elsewhere, and
/// never in a headless build, whose images are the same on every host.
pub(crate) fn font_smoothing() -> bool {
    #[cfg(all(target_os = "macos", not(feature = "headless")))]
    {
        use objc2_core_foundation::{
            CFNumber, CFPreferencesCopyAppValue, CFString, kCFPreferencesCurrentApplication,
        };
        // SAFETY: a constant CoreFoundation exports, valid for the life of the
        // process.
        let app = unsafe { kCFPreferencesCurrentApplication };
        let key = CFString::from_static_str("AppleFontSmoothing");
        let Some(value) = CFPreferencesCopyAppValue(&key, app) else {
            return true;
        };
        // A string counts as its number, as `NSUserDefaults` reads one.
        let level = match value.downcast::<CFNumber>() {
            Ok(number) => number.as_i64(),
            Err(value) => (value.downcast::<CFString>().ok())
                .and_then(|text| text.to_string().trim().parse::<i64>().ok()),
        };
        level != Some(0)
    }
    #[cfg(not(all(target_os = "macos", not(feature = "headless"))))]
    {
        false
    }
}

/// Whether the platform's own text is fitted to the pixel grid, so text drawn
/// here on a low-density display is fitted to match: on Windows always, as
/// DirectWrite fits glyphs vertically; on Linux and the BSDs unless
/// fontconfig turns `hinting` off or asks for `hintnone`; never elsewhere,
/// and never in a headless build.
pub(crate) fn font_hinting() -> bool {
    #[cfg(all(target_os = "windows", not(feature = "headless")))]
    let hints = true;
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android")),
        not(viso_no_system_fonts),
        not(feature = "headless")
    ))]
    let hints = fontconfig::hints();
    #[cfg(not(any(
        all(target_os = "windows", not(feature = "headless")),
        all(
            unix,
            not(any(target_os = "macos", target_os = "ios", target_os = "android")),
            not(viso_no_system_fonts),
            not(feature = "headless")
        )
    )))]
    let hints = false;
    hints
}

/// The system face an SVG's text run asks for: the first of its families
/// the platform has (a generic one by its role), else the platform's UI
/// face, covering `sample`. Each answer is kept for the process by the
/// script the run needs past ASCII, so a document's runs, and every document
/// after, reuse it; a face two scripts both found is held once.
#[cfg(not(viso_converted_svg))]
pub(crate) fn svg_face(
    query: &viso_render::svg::FontQuery<'_>,
    sample: &str,
) -> Option<viso_render::svg::SvgFace> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    use viso_text::{
        FontRole, FontSlant, FontWeight, FontWidth, SystemFontProvider, SystemFontQuery, Variations,
    };

    type Key = (Vec<String>, u16, bool, Option<Result<&'static str, char>>);
    static FACES: OnceLock<Mutex<HashMap<Key, Option<viso_render::svg::SvgFace>>>> =
        OnceLock::new();
    // A run all of ASCII shares one face; one past it asks for a face of the
    // script it reaches there, or, with no script there (an emoji, a
    // symbol), for one covering that character.
    let script = sample.find(|c: char| !c.is_ascii()).map(|at| {
        let rest = &sample[at..];
        match viso_text::fallback::FontFallback::run_script(rest).short_name() {
            "Zyyy" | "Zinh" => Err(rest.chars().next().unwrap_or_default()),
            script => Ok(script),
        }
    });
    let key: Key = (
        query.families.iter().map(|f| f.to_string()).collect(),
        query.weight,
        query.italic,
        script,
    );
    let faces = FACES.get_or_init(Mutex::default);
    if let Some(face) = faces.lock().ok()?.get(&key) {
        return face.clone();
    }
    let provider = PlatformFontProvider::new(LiveFontRegistry::new());
    let weight = FontWeight(query.weight);
    let slant = if query.italic {
        FontSlant::Italic
    } else {
        FontSlant::Normal
    };
    let ask = |family: Option<&str>, role: FontRole| {
        provider.resolve_system_face(&SystemFontQuery {
            family: family.map(str::to_string),
            role,
            weight,
            width: FontWidth::NORMAL,
            slant,
            lang: String::new(),
            sample: sample.to_string(),
        })
    };
    let found = query
        .families
        .iter()
        .find_map(|&family| match family {
            "serif" | "fantasy" => ask(None, FontRole::Serif),
            "sans-serif" | "system-ui" | "cursive" => ask(None, FontRole::Ui),
            "monospace" => ask(None, FontRole::Mono),
            name => ask(Some(name), FontRole::Ui),
        })
        .or_else(|| ask(None, FontRole::Ui));
    let Ok(mut faces) = faces.lock() else {
        return None;
    };
    let face = found.map(|f| {
        let variations = f.variations.unwrap_or_else(|| {
            Variations::for_style(&f.bytes, f.index, weight, FontWidth::NORMAL, slant)
        });
        // A face already held, for another script or style, lends its bytes.
        let held = faces.values().flatten().find(|held| {
            held.index == f.index && held.bytes.len() == f.bytes.len() && *held.bytes == *f.bytes
        });
        viso_render::svg::SvgFace {
            bytes: held.map_or_else(|| f.bytes.clone(), |held| held.bytes.clone()),
            index: f.index,
            variations,
        }
    });
    faces.insert(key, face.clone());
    face
}

/// The shared pieces for targets whose platform raster has nothing to add:
/// no live font handles to share, and a color raster that always declines so
/// color glyphs come from the portable raster alone.
#[cfg(any(not(any(target_os = "macos", target_os = "ios")), viso_no_system_fonts))]
mod declining {
    /// A zero-sized, cheap-to-clone stand-in for the Apple registry of live
    /// CoreText handles, so the shaper is built the same way on every target.
    #[derive(Clone, Default)]
    pub struct LiveFontRegistry;

    impl LiveFontRegistry {
        pub fn new() -> Self {
            Self
        }
    }

    /// A color raster that declines every glyph.
    pub struct NoColorRaster;

    impl NoColorRaster {
        pub fn new(_live: LiveFontRegistry) -> Self {
            Self
        }

        /// Nothing to bind: the portable raster reads the face bytes directly.
        pub fn register_face(
            &self,
            _face: viso_text::FontFaceId,
            _ps_name: &str,
            _expected_glyph_count: u16,
        ) {
        }

        pub fn forget_face(&self, _face: viso_text::FontFaceId) {}

        /// No face draws through the platform, so none goes to the worker.
        pub fn worker_font(&self, _face: viso_text::FontFaceId) -> Option<NoWorkerFont> {
            None
        }

        /// Grayscale recovery of outlines the parser cannot read is a CoreText
        /// path (`hvgl`); nothing else needs it.
        pub fn rasterize_coverage_glyph(
            &self,
            _face: viso_text::FontFaceId,
            _glyph: viso_text::GlyphId,
            _pixels_per_em: u16,
            _ink: u8,
        ) -> Option<viso_text::CoverageBitmap> {
            None
        }
    }

    /// The platform font a face hands the text worker: none is ever made.
    #[derive(Debug)]
    pub enum NoWorkerFont {}

    /// The text worker's platform raster, which draws nothing.
    #[derive(Debug, Default)]
    pub struct NoMasks;

    impl NoMasks {
        pub fn insert(&mut self, _face: viso_text::FontFaceId, font: NoWorkerFont) {
            match font {}
        }

        pub fn forget(&mut self, _face: viso_text::FontFaceId) {}

        pub fn rasterize(
            &mut self,
            _face: viso_text::FontFaceId,
            _glyph: viso_text::GlyphId,
            _pixels_per_em: u16,
            _ink: u8,
        ) -> Option<viso_text::CoverageBitmap> {
            None
        }

        pub fn paint(
            &mut self,
            _face: viso_text::FontFaceId,
            _glyph: viso_text::GlyphId,
            _pixels_per_em: u16,
        ) -> Option<viso_text::ColorGlyph> {
            None
        }
    }

    impl viso_text::ColorGlyphRasterizer for NoColorRaster {
        fn rasterize_color_glyph(
            &self,
            _face: viso_text::FontFaceId,
            _glyph: viso_text::GlyphId,
            _pixels_per_em: u16,
        ) -> Option<viso_text::ColorGlyph> {
            None
        }
    }
}

/// A target with no system-font source, or a headless build.
#[cfg(any(not(any(target_os = "windows", unix)), viso_no_system_fonts))]
mod no_system {
    use super::LiveFontRegistry;

    /// Every query declines, so text resolves through the application's own
    /// fonts only.
    pub struct NoSystemFonts;

    impl NoSystemFonts {
        pub fn new(_live: LiveFontRegistry) -> Self {
            Self
        }
    }

    impl viso_text::SystemFontProvider for NoSystemFonts {
        fn resolve_system_face(
            &self,
            _query: &viso_text::SystemFontQuery,
        ) -> Option<viso_text::SystemFontResult> {
            None
        }
    }
}
