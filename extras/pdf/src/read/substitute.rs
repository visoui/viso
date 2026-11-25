//! The faces text in a font the document does not embed is drawn in: the
//! platform's own, metric-compatible with the standard fonts where it has
//! them (Arial, Times New Roman and Courier New; Liberation on Linux), or
//! faces the app gives.

use std::sync::{Arc, OnceLock};

/// What a font is like, to stand in for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Helvetica, Arial and the other sans serifs.
    Sans,
    /// Times and the other serifs.
    Serif,
    /// Courier and the other fixed-pitch faces.
    Mono,
    /// Chinese, Japanese and Korean.
    Cjk,
}

/// A face standing in: its sfnt bytes and its index in a collection.
#[derive(Clone)]
pub struct Face {
    pub data: Arc<[u8]>,
    pub index: u32,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Face")
            .field("bytes", &self.data.len())
            .field("index", &self.index)
            .finish()
    }
}

/// The faces standing in for fonts not embedded, by family, weight and
/// slant: those the app gives, then the platform's, each read when first
/// needed. A slot left empty falls back to the family's regular face, then
/// to sans.
#[derive(Clone, Default, Debug)]
pub struct Substitutes {
    faces: [[Option<Face>; 4]; 4],
    system: bool,
}

fn slot(bold: bool, italic: bool) -> usize {
    usize::from(bold) | usize::from(italic) << 1
}

fn family(f: Family) -> usize {
    match f {
        Family::Sans => 0,
        Family::Serif => 1,
        Family::Mono => 2,
        Family::Cjk => 3,
    }
}

impl Substitutes {
    /// No faces: text in a font not embedded is not drawn, though it still
    /// selects and copies.
    pub fn none() -> Self {
        Self::default()
    }

    /// The platform's faces, each read when first needed and shared.
    pub fn system() -> Self {
        Substitutes {
            system: true,
            ..Self::default()
        }
    }

    /// With `face` standing in for `family` at `bold` and `italic`.
    pub fn with(
        mut self,
        family_: Family,
        bold: bool,
        italic: bool,
        data: impl Into<Arc<[u8]>>,
    ) -> Self {
        self.faces[family(family_)][slot(bold, italic)] = Some(Face {
            data: data.into(),
            index: 0,
        });
        self
    }

    /// The face for `family_` at `bold` and `italic`, or the nearest there
    /// is.
    pub fn face(&self, family_: Family, bold: bool, italic: bool) -> Option<&Face> {
        let f = family(family_);
        [slot(bold, italic), slot(bold, false), 0]
            .into_iter()
            .find_map(|s| self.faces[f][s].as_ref().or_else(|| self.system_face(f, s)))
            .or_else(|| {
                (family_ != Family::Sans)
                    .then(|| self.face(Family::Sans, bold, italic))
                    .flatten()
            })
    }

    fn system_face(&self, f: usize, s: usize) -> Option<&'static Face> {
        if !self.system {
            return None;
        }
        static SYSTEM: [[OnceLock<Option<Face>>; 4]; 4] =
            [const { [const { OnceLock::new() }; 4] }; 4];
        SYSTEM[f][s].get_or_init(|| find(CANDIDATES[f][s])).as_ref()
    }
}

/// Candidate files for each family's four styles, regular, bold, italic,
/// bold italic: a path and the face's index in it.
type Candidates = [[&'static [(&'static str, u32)]; 4]; 4];

#[cfg(target_os = "macos")]
const CANDIDATES: Candidates = [
    [
        &[
            ("/System/Library/Fonts/Supplemental/Arial.ttf", 0),
            ("/System/Library/Fonts/Helvetica.ttc", 0),
        ],
        &[
            ("/System/Library/Fonts/Supplemental/Arial Bold.ttf", 0),
            ("/System/Library/Fonts/Helvetica.ttc", 1),
        ],
        &[
            ("/System/Library/Fonts/Supplemental/Arial Italic.ttf", 0),
            ("/System/Library/Fonts/Helvetica.ttc", 2),
        ],
        &[
            (
                "/System/Library/Fonts/Supplemental/Arial Bold Italic.ttf",
                0,
            ),
            ("/System/Library/Fonts/Helvetica.ttc", 3),
        ],
    ],
    [
        &[
            ("/System/Library/Fonts/Supplemental/Times New Roman.ttf", 0),
            ("/System/Library/Fonts/Times.ttc", 0),
        ],
        &[
            (
                "/System/Library/Fonts/Supplemental/Times New Roman Bold.ttf",
                0,
            ),
            ("/System/Library/Fonts/Times.ttc", 1),
        ],
        &[
            (
                "/System/Library/Fonts/Supplemental/Times New Roman Italic.ttf",
                0,
            ),
            ("/System/Library/Fonts/Times.ttc", 2),
        ],
        &[
            (
                "/System/Library/Fonts/Supplemental/Times New Roman Bold Italic.ttf",
                0,
            ),
            ("/System/Library/Fonts/Times.ttc", 3),
        ],
    ],
    [
        &[
            ("/System/Library/Fonts/Supplemental/Courier New.ttf", 0),
            ("/System/Library/Fonts/Courier.ttc", 0),
        ],
        &[
            ("/System/Library/Fonts/Supplemental/Courier New Bold.ttf", 0),
            ("/System/Library/Fonts/Courier.ttc", 1),
        ],
        &[
            (
                "/System/Library/Fonts/Supplemental/Courier New Italic.ttf",
                0,
            ),
            ("/System/Library/Fonts/Courier.ttc", 2),
        ],
        &[
            (
                "/System/Library/Fonts/Supplemental/Courier New Bold Italic.ttf",
                0,
            ),
            ("/System/Library/Fonts/Courier.ttc", 3),
        ],
    ],
    [
        &[
            ("/System/Library/Fonts/PingFang.ttc", 0),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ],
        &[],
        &[],
        &[],
    ],
];

#[cfg(target_os = "ios")]
const CANDIDATES: Candidates = [
    [
        &[("/System/Library/Fonts/Core/Helvetica.ttc", 0)],
        &[("/System/Library/Fonts/Core/Helvetica.ttc", 1)],
        &[],
        &[],
    ],
    [
        &[("/System/Library/Fonts/Core/Times.ttc", 0)],
        &[],
        &[],
        &[],
    ],
    [
        &[("/System/Library/Fonts/Core/Courier.ttc", 0)],
        &[],
        &[],
        &[],
    ],
    [
        &[("/System/Library/Fonts/Core/PingFang.ttc", 0)],
        &[],
        &[],
        &[],
    ],
];

#[cfg(target_os = "windows")]
const CANDIDATES: Candidates = [
    [
        &[("C:\\Windows\\Fonts\\arial.ttf", 0)],
        &[("C:\\Windows\\Fonts\\arialbd.ttf", 0)],
        &[("C:\\Windows\\Fonts\\ariali.ttf", 0)],
        &[("C:\\Windows\\Fonts\\arialbi.ttf", 0)],
    ],
    [
        &[("C:\\Windows\\Fonts\\times.ttf", 0)],
        &[("C:\\Windows\\Fonts\\timesbd.ttf", 0)],
        &[("C:\\Windows\\Fonts\\timesi.ttf", 0)],
        &[("C:\\Windows\\Fonts\\timesbi.ttf", 0)],
    ],
    [
        &[("C:\\Windows\\Fonts\\cour.ttf", 0)],
        &[("C:\\Windows\\Fonts\\courbd.ttf", 0)],
        &[("C:\\Windows\\Fonts\\couri.ttf", 0)],
        &[("C:\\Windows\\Fonts\\courbi.ttf", 0)],
    ],
    [
        &[
            ("C:\\Windows\\Fonts\\msyh.ttc", 0),
            ("C:\\Windows\\Fonts\\simsun.ttc", 0),
        ],
        &[],
        &[],
        &[],
    ],
];

#[cfg(target_os = "android")]
const CANDIDATES: Candidates = [
    [
        &[("/system/fonts/Roboto-Regular.ttf", 0)],
        &[("/system/fonts/Roboto-Bold.ttf", 0)],
        &[("/system/fonts/Roboto-Italic.ttf", 0)],
        &[("/system/fonts/Roboto-BoldItalic.ttf", 0)],
    ],
    [
        &[("/system/fonts/NotoSerif-Regular.ttf", 0)],
        &[("/system/fonts/NotoSerif-Bold.ttf", 0)],
        &[("/system/fonts/NotoSerif-Italic.ttf", 0)],
        &[("/system/fonts/NotoSerif-BoldItalic.ttf", 0)],
    ],
    [
        &[
            ("/system/fonts/DroidSansMono.ttf", 0),
            ("/system/fonts/CutiveMono.ttf", 0),
        ],
        &[],
        &[],
        &[],
    ],
    [
        &[("/system/fonts/NotoSansCJK-Regular.ttc", 0)],
        &[],
        &[],
        &[],
    ],
];

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "android",
    target_arch = "wasm32"
)))]
const CANDIDATES: Candidates = [
    [
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSans-Regular.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
            ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSans-Bold.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSans-Italic.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-sans/LiberationSans-Italic.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSans-Italic.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSans-BoldItalic.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-sans/LiberationSans-BoldItalic.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSans-BoldItalic.ttf", 0),
        ],
    ],
    [
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-serif/LiberationSerif-Regular.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSerif-Regular.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSerif-Bold.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-serif/LiberationSerif-Bold.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSerif-Bold.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSerif-Italic.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-serif/LiberationSerif-Italic.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSerif-Italic.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationSerif-BoldItalic.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-serif/LiberationSerif-BoldItalic.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationSerif-BoldItalic.ttf", 0),
        ],
    ],
    [
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-mono/LiberationMono-Regular.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationMono-Regular.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
        ],
        &[
            (
                "/usr/share/fonts/truetype/liberation/LiberationMono-Bold.ttf",
                0,
            ),
            (
                "/usr/share/fonts/liberation-mono/LiberationMono-Bold.ttf",
                0,
            ),
            ("/usr/share/fonts/TTF/LiberationMono-Bold.ttf", 0),
        ],
        &[],
        &[],
    ],
    [
        &[
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
            (
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
                0,
            ),
        ],
        &[],
        &[],
        &[],
    ],
];

#[cfg(target_arch = "wasm32")]
const CANDIDATES: Candidates = [[&[]; 4]; 4];

/// The first of `candidates` that reads and parses; a collection's file
/// read once for all the slots it fills.
fn find(candidates: &[(&'static str, u32)]) -> Option<Face> {
    type Files = Vec<(&'static str, Arc<[u8]>)>;
    static FILES: std::sync::Mutex<Files> = std::sync::Mutex::new(Vec::new());
    for &(path, index) in candidates {
        let cached = FILES
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, d)| Arc::clone(d));
        let data = match cached {
            Some(d) => d,
            None => {
                let Ok(bytes) = std::fs::read(path) else {
                    continue;
                };
                let d: Arc<[u8]> = bytes.into();
                FILES.lock().unwrap().push((path, Arc::clone(&d)));
                d
            }
        };
        if ttf_parser::Face::parse(&data, index).is_ok() {
            return Some(Face { data, index });
        }
    }
    None
}
