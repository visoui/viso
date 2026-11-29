//! Gaussian splat clouds: read from the PLY files splat training writes,
//! held on the device as one instance of the splat program a splat, and
//! drawn back to front, their order sorted along the view whenever it
//! turns (off the frame's thread, for a large cloud). A cloud's higher
//! spherical harmonics color each splat by the way the eye sees it, worked
//! out with each sort (and when the eye moves) into its instance's color,
//! so the device holds and draws no more for them.

use std::sync::Arc;

use viso_gpu::scene::{SceneInstance, SplatUniforms, splat_instance};
use viso_gpu::{BufferDesc, BufferId, BufferUsage, GpuBackend, PipelineId};
use viso_math::{LinearStraight, Quat, Vec3};
use viso_shader::kernel::{JOB_BYTES, SORT_GROUP};

use casters::Level;

/// One Gaussian splat: its centre, its standard deviations along its axes
/// turned by `rotation`, and its color, linear, its alpha its opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Splat {
    pub position: Vec3,
    pub scale: Vec3,
    pub rotation: Quat,
    pub color: LinearStraight,
}

impl Splat {
    /// Its instance of the splat program.
    fn instance(&self) -> SceneInstance {
        let q = self.rotation;
        let c = self.color;
        splat_instance(
            self.position.to_array(),
            self.scale.to_array(),
            [q.x, q.y, q.z, q.w],
            [c.r, c.g, c.b, c.a],
        )
    }
}

/// A cloud's splats and the higher harmonics of their colors, where it
/// has them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Splats {
    pub splats: Vec<Splat>,
    pub harmonics: Option<SplatHarmonics>,
}

impl From<Vec<Splat>> for Splats {
    /// `splats`, colored the same from every way.
    fn from(splats: Vec<Splat>) -> Splats {
        Splats {
            splats,
            harmonics: None,
        }
    }
}

/// The most degree of spherical harmonics a cloud's colors take.
pub const SPLAT_DEGREE: u32 = 3;

/// A cloud's colors' spherical harmonics past the zeroth: for each splat,
/// `(degree + 1)² − 1` coefficients of red, green and blue, in sRGB as
/// splat training makes them, band by band, along each splat's direction
/// from the eye in the cloud. Held in a byte each, scaled by the largest
/// of each coefficient across the cloud.
#[derive(Debug, Clone, PartialEq)]
pub struct SplatHarmonics {
    degree: u32,
    scales: [f32; 15],
    values: Vec<i8>,
}

impl SplatHarmonics {
    /// The harmonics of degree `degree` (1 to 3) of `coefficients`, each
    /// splat's [`per_splat`](Self::per_splat) in turn; `None` for another
    /// degree or a count of coefficients not a whole number of splats.
    pub fn new(degree: u32, coefficients: &[[f32; 3]]) -> Option<SplatHarmonics> {
        let per = coefficients_of(degree)?;
        if coefficients.is_empty() || !coefficients.len().is_multiple_of(per) {
            return None;
        }
        let mut scales = [0.0f32; 15];
        for (i, c) in coefficients.iter().enumerate() {
            let k = i % per;
            for v in c {
                scales[k] = scales[k].max(v.abs());
            }
        }
        for s in &mut scales {
            *s /= 127.0;
        }
        let values = coefficients
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                let s = scales[i % per];
                c.map(|v| if s > 0.0 { (v / s).round() as i8 } else { 0 })
            })
            .collect();
        Some(SplatHarmonics {
            degree,
            scales,
            values,
        })
    }

    /// Their degree.
    pub fn degree(&self) -> u32 {
        self.degree
    }

    /// How many coefficients each splat has.
    pub fn per_splat(&self) -> usize {
        coefficients_of(self.degree).unwrap_or(0)
    }

    /// How many splats they color.
    pub fn len(&self) -> usize {
        self.values.len() / (self.per_splat() * 3).max(1)
    }

    /// Whether they color none.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Splat `i`'s coefficient `k`.
    pub fn coefficient(&self, i: usize, k: usize) -> [f32; 3] {
        let at = (i * self.per_splat() + k) * 3;
        core::array::from_fn(|c| f32::from(self.values[at + c]) * self.scales[k])
    }

    /// What splat `i`'s harmonics add to its sRGB color seen along unit
    /// `d` (from the eye toward it, in the cloud).
    pub fn shade(&self, i: usize, d: [f32; 3]) -> [f32; 3] {
        let basis = sh_basis(d);
        let per = self.per_splat();
        let at = i * per * 3;
        let row = &self.values[at..at + per * 3];
        let mut out = [0.0f32; 3];
        for k in 0..per {
            let b = basis[k] * self.scales[k];
            for c in 0..3 {
                out[c] += b * f32::from(row[k * 3 + c]);
            }
        }
        out
    }
}

/// How many coefficients past the zeroth harmonics of `degree` have.
fn coefficients_of(degree: u32) -> Option<usize> {
    (1..=SPLAT_DEGREE)
        .contains(&degree)
        .then(|| ((degree + 1) * (degree + 1) - 1) as usize)
}

/// The real spherical harmonics past the zeroth at unit `d`, to the third
/// degree, as splat training orders and signs them.
fn sh_basis(d: [f32; 3]) -> [f32; 15] {
    const C1: f32 = 0.488_602_5;
    const C2: [f32; 5] = [
        1.092_548_4,
        -1.092_548_4,
        0.315_391_57,
        -1.092_548_4,
        0.546_274_2,
    ];
    const C3: [f32; 7] = [
        -0.590_043_6,
        2.890_611_4,
        -0.457_045_8,
        0.373_176_33,
        -0.457_045_8,
        1.445_305_7,
        -0.590_043_6,
    ];
    let [x, y, z] = d;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    [
        -C1 * y,
        C1 * z,
        -C1 * x,
        C2[0] * x * y,
        C2[1] * y * z,
        C2[2] * (2.0 * zz - xx - yy),
        C2[3] * x * z,
        C2[4] * (xx - yy),
        C3[0] * y * (3.0 * xx - yy),
        C3[1] * x * y * z,
        C3[2] * y * (4.0 * zz - xx - yy),
        C3[3] * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        C3[4] * x * (4.0 * zz - xx - yy),
        C3[5] * z * (xx - yy),
        C3[6] * x * (xx - 3.0 * yy),
    ]
}

/// Why a PLY file does not read as splats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlyError {
    /// Not a binary little-endian PLY file, or its header is broken.
    Header,
    /// Its vertices lack a property a splat needs: its name.
    Missing(&'static str),
    /// It ends before its vertices do.
    Short,
}

impl core::fmt::Display for PlyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PlyError::Header => f.write_str("not a binary little-endian PLY file"),
            PlyError::Missing(name) => write!(f, "its vertices have no `{name}`"),
            PlyError::Short => f.write_str("it ends before its vertices do"),
        }
    }
}

impl std::error::Error for PlyError {}

/// The zeroth spherical harmonic's constant: a splat's base color is
/// `0.5` and this times its coefficients.
const SH_C0: f32 = 0.282_094_8;

/// The splats of `bytes`, a binary little-endian PLY file as splat
/// training writes it: each vertex's `x y z`, its color's zeroth spherical
/// harmonic `f_dc_0..2` (or `red green blue` bytes), its `opacity` before
/// its logistic, its `scale_0..2` before their exponentials and its
/// `rot_0..3` (`w x y z`); and its color's higher harmonics where it has
/// them, `f_rest_*` (red's, then green's, then blue's, up to the third
/// degree). Its other properties are passed over; its colors are taken as
/// sRGB.
pub fn read_ply(bytes: &[u8]) -> Result<Splats, PlyError> {
    let end = bytes
        .windows(11)
        .position(|w| w == b"end_header\n")
        .ok_or(PlyError::Header)?;
    let header = core::str::from_utf8(&bytes[..end]).map_err(|_| PlyError::Header)?;
    let body = &bytes[end + 11..];
    let mut lines = header.lines();
    if lines.next().map(str::trim) != Some("ply") {
        return Err(PlyError::Header);
    }
    // Each element's count and properties, by their offset and type.
    let mut count = None;
    let mut stride = 0usize;
    let mut props: Vec<(&str, usize, Scalar)> = Vec::new();
    let mut in_vertex = false;
    let mut binary = false;
    for line in lines {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("format") => binary = words.next() == Some("binary_little_endian"),
            Some("element") => {
                let name = words.next().ok_or(PlyError::Header)?;
                let n: usize = words
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or(PlyError::Header)?;
                if in_vertex || count.is_some() {
                    // Elements after the vertices are passed over.
                    in_vertex = false;
                    continue;
                }
                if name == "vertex" {
                    count = Some(n);
                    in_vertex = true;
                } else {
                    return Err(PlyError::Header);
                }
            }
            Some("property") => {
                let ty = words.next().ok_or(PlyError::Header)?;
                if ty == "list" {
                    if in_vertex {
                        return Err(PlyError::Header);
                    }
                    continue;
                }
                let scalar = Scalar::of(ty).ok_or(PlyError::Header)?;
                let name = words.next().ok_or(PlyError::Header)?;
                if in_vertex {
                    props.push((name, stride, scalar));
                    stride += scalar.size();
                }
            }
            _ => {}
        }
    }
    let count = count.ok_or(PlyError::Header)?;
    if !binary {
        return Err(PlyError::Header);
    }
    let find = |name: &'static str| {
        props
            .iter()
            .find(|p| p.0 == name)
            .map(|&(_, at, ty)| (at, ty))
            .ok_or(PlyError::Missing(name))
    };
    let position = [find("x")?, find("y")?, find("z")?];
    let dc = match [find("f_dc_0"), find("f_dc_1"), find("f_dc_2")] {
        [Ok(r), Ok(g), Ok(b)] => Color::Harmonic([r, g, b]),
        _ => Color::Bytes([find("red")?, find("green")?, find("blue")?]),
    };
    let opacity = find("opacity").ok();
    let scale = [find("scale_0")?, find("scale_1")?, find("scale_2")?];
    let rot = [
        find("rot_0")?,
        find("rot_1")?,
        find("rot_2")?,
        find("rot_3")?,
    ];
    // The higher harmonics: as many coefficients a channel as a whole
    // degree takes, of those it has.
    let rest: Vec<(usize, Scalar)> = (0..)
        .map_while(|k| {
            let name = format!("f_rest_{k}");
            props
                .iter()
                .find(|p| p.0 == name)
                .map(|&(_, at, ty)| (at, ty))
        })
        .collect();
    let degree = (1..=SPLAT_DEGREE)
        .rev()
        .find(|&d| coefficients_of(d).is_some_and(|per| rest.len() >= per * 3));
    let need = count.checked_mul(stride).ok_or(PlyError::Short)?;
    let body = body.get(..need).ok_or(PlyError::Short)?;
    let mut splats = Vec::with_capacity(count);
    let per = degree.and_then(coefficients_of).unwrap_or(0);
    // Across the file a channel's coefficients, then the next channel's.
    let all = rest.len() / 3;
    let mut coefficients = Vec::with_capacity(count * per);
    for v in body.chunks_exact(stride.max(1)).take(count) {
        let read = |(at, ty): (usize, Scalar)| ty.read(&v[at..]);
        for k in 0..per {
            coefficients.push(core::array::from_fn(|c| read(rest[c * all + k])));
        }
        let color = match dc {
            Color::Harmonic(c) => c.map(|c| (0.5 + SH_C0 * read(c)).clamp(0.0, 1.0)),
            Color::Bytes(c) => c.map(|c| read(c) / 255.0),
        };
        let [r, g, b] = color.map(srgb_to_linear);
        let a = opacity.map_or(1.0, |o| 1.0 / (1.0 + (-read(o)).exp()));
        let [w, x, y, z] = rot.map(read);
        let q = Quat::new(x, y, z, w);
        splats.push(Splat {
            position: Vec3::new(read(position[0]), read(position[1]), read(position[2])),
            scale: Vec3::new(
                read(scale[0]).exp(),
                read(scale[1]).exp(),
                read(scale[2]).exp(),
            ),
            rotation: q.normalize(),
            color: LinearStraight::new(r, g, b, a),
        });
    }
    Ok(Splats {
        harmonics: degree.and_then(|d| SplatHarmonics::new(d, &coefficients)),
        splats,
    })
}

/// Where a splat's base color is.
#[derive(Clone, Copy)]
enum Color {
    Harmonic([(usize, Scalar); 3]),
    Bytes([(usize, Scalar); 3]),
}

/// A PLY property's type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Scalar {
    fn of(name: &str) -> Option<Scalar> {
        Some(match name {
            "char" | "int8" => Scalar::I8,
            "uchar" | "uint8" => Scalar::U8,
            "short" | "int16" => Scalar::I16,
            "ushort" | "uint16" => Scalar::U16,
            "int" | "int32" => Scalar::I32,
            "uint" | "uint32" => Scalar::U32,
            "float" | "float32" => Scalar::F32,
            "double" | "float64" => Scalar::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Scalar::I8 | Scalar::U8 => 1,
            Scalar::I16 | Scalar::U16 => 2,
            Scalar::I32 | Scalar::U32 | Scalar::F32 => 4,
            Scalar::F64 => 8,
        }
    }

    /// Its value at the start of `b`, as a float.
    fn read(self, b: &[u8]) -> f32 {
        match self {
            Scalar::I8 => f32::from(b[0] as i8),
            Scalar::U8 => f32::from(b[0]),
            Scalar::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])),
            Scalar::U16 => f32::from(u16::from_le_bytes([b[0], b[1]])),
            Scalar::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
            Scalar::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
            Scalar::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Scalar::F64 => {
                f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32
            }
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// How many steps across `0..=1` the sRGB decode's table has.
const DECODE_STEPS: usize = 1024;

/// sRGB `c` decoded to linear, clamped to `0..=1`, through a table: what a
/// cloud's colors are recolored by with each sort.
fn decode(c: f32) -> f32 {
    static TABLE: std::sync::OnceLock<[f32; DECODE_STEPS + 1]> = std::sync::OnceLock::new();
    let t = TABLE
        .get_or_init(|| core::array::from_fn(|i| srgb_to_linear(i as f32 / DECODE_STEPS as f32)));
    let x = c.clamp(0.0, 1.0) * DECODE_STEPS as f32;
    let i = (x as usize).min(DECODE_STEPS - 1);
    let f = x - i as f32;
    t[i] + (t[i + 1] - t[i]) * f
}

/// What colors a cloud's splats by the eye: their harmonics, and their
/// base colors in sRGB.
#[derive(Debug)]
struct Shading {
    harmonics: SplatHarmonics,
    base: Vec<[f32; 3]>,
}

impl Shading {
    fn new(splats: &[Splat], harmonics: Option<&SplatHarmonics>) -> Option<Shading> {
        let harmonics = harmonics.filter(|h| h.len() == splats.len())?.clone();
        let base = splats
            .iter()
            .map(|s| [s.color.r, s.color.g, s.color.b].map(linear_to_srgb))
            .collect();
        Some(Shading { harmonics, base })
    }

    /// `out`, the cloud's instances in some order, each recolored as seen
    /// from `eye` (in the cloud); `out[k]` is splat `index[k]`.
    fn recolor(&self, eye: [f32; 3], out: &mut [SceneInstance], index: &[u32]) {
        for (s, &i) in out.iter_mut().zip(index) {
            let i = i as usize;
            let p = s.rows[0];
            let d = [p[0] - eye[0], p[1] - eye[1], p[2] - eye[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if len <= 0.0 {
                continue;
            }
            let add = self.harmonics.shade(i, d.map(|v| v / len));
            let b = self.base[i];
            for c in 0..3 {
                s.color[c] = decode(b[c] + add[c]);
            }
        }
    }
}

/// How many splats a cloud has at most for its order to be sorted on the
/// frame's thread; a larger one's is sorted on its own, the frame drawing
/// the latest order it finished.
const SORTED_IN_FRAME: usize = 1 << 16;

/// The depth keys a sort orders by: sixteen bits over the depths' range.
const SORT_KEYS: u32 = 1 << 16;

/// How far the view turns before a cloud's order is sorted again: the
/// least cosine between the directions it was sorted along and the view's.
const RESORT_COSINE: f32 = 0.999_999;

/// How far the eye moves before a cloud with higher harmonics is colored
/// again: this share of its distance from the cloud's bounds (at least a
/// tenth of their size).
const RECOLOR_MOVE: f32 = 0.01;

/// What a cloud's order is sorted along, and the eye its colors are seen
/// from (both in the cloud).
#[derive(Debug, Clone, Copy, PartialEq)]
struct View {
    along: [f32; 3],
    eye: [f32; 3],
}

/// A cloud of splats on the device: its instances in the order last
/// sorted, what that order was sorted along, and the splats it sorts.
#[derive(Debug)]
pub(crate) struct SplatCloud {
    /// Its splats' instances, as made.
    splats: Arc<[SceneInstance]>,
    /// What colors them by the eye, where they have higher harmonics.
    shading: Option<Arc<Shading>>,
    /// The instance buffer, in the order sorted along `sorted`.
    pub(crate) buffer: BufferId,
    sorted: Option<View>,
    /// Its splats' bounds: their centre and half extents, in the cloud.
    pub(crate) bounds: ([f32; 3], [f32; 3]),
    /// Its block as last written.
    pub(crate) uniforms: Option<SplatUniforms>,
    /// The last fill that drew it: a cloud draws once a fill.
    pub(crate) drawn: u64,
    /// The last fill it cast in: once a fill too.
    pub(crate) cast: u64,
    /// Its shadow casters, where any of its splats casts.
    casters: CastersMade,
    sorter: Sorter,
    /// Its sort on the device, once a sort asked for it: a cloud too large
    /// to sort on the frame's thread and with no higher harmonics, where the
    /// device runs the sort kernels.
    device: Option<DeviceSort>,
}

/// The splat sort's kernels: keys, then each radix pass's count, scan,
/// offsets and scatter.
pub(crate) type SortKernels = [PipelineId; 5];

/// A cloud's buffers for the device's sort: its splats as made, the
/// scratch the passes share, and the three job records (the keys', then
/// each pass's).
#[derive(Debug)]
struct DeviceSort {
    source: BufferId,
    scratch: BufferId,
    jobs: BufferId,
    groups: u32,
}

/// A sort the device runs ahead of the cloud's draw: the kernels'
/// buffers, the splats and their groups.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SortJob {
    pub(crate) source: BufferId,
    pub(crate) scratch: BufferId,
    pub(crate) sorted: BufferId,
    pub(crate) jobs: BufferId,
    pub(crate) splats: u32,
    pub(crate) groups: u32,
}

/// What [`SplatCloud::order`] did.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ordered {
    /// Whether it wrote its buffer from the host.
    pub(crate) wrote: bool,
    /// The sort for the device to run first, where it sorts there.
    pub(crate) sort: Option<SortJob>,
}

/// A cloud's shadow casters as they are made.
#[derive(Debug)]
enum CastersMade {
    #[cfg(not(target_arch = "wasm32"))]
    Making(std::thread::JoinHandle<Option<(Vec<SceneInstance>, Vec<Level>)>>),
    Done(Option<Casters>),
}

/// A cloud's shadow casters: every level's splats in one buffer, and the
/// levels, finest first.
#[derive(Debug)]
pub(crate) struct Casters {
    pub(crate) buffer: BufferId,
    pub(crate) levels: Vec<Level>,
}

impl Casters {
    fn new<B: GpuBackend>(
        backend: &mut B,
        (all, levels): (Vec<SceneInstance>, Vec<Level>),
    ) -> Casters {
        let buffer = backend.create_buffer(&BufferDesc {
            size: all.len() * SceneInstance::SIZE,
            usage: BufferUsage::VERTEX | BufferUsage::CPU_WRITE,
            label: "scene-splat-casters",
        });
        backend.write_buffer(buffer, 0, SceneInstance::as_bytes(&all));
        Casters { buffer, levels }
    }

    /// The coarsest level whose cells are no wider than `cell`, or the
    /// finest.
    pub(crate) fn level(&self, cell: f32) -> &Level {
        self.levels
            .iter()
            .rev()
            .find(|l| l.cell <= cell)
            .unwrap_or(&self.levels[0])
    }
}

impl SplatCloud {
    /// A cloud of `splats`, colored by the eye through `harmonics` where
    /// they color as many, its buffer made on `backend`; `None` for none.
    pub(crate) fn new<B: GpuBackend>(
        backend: &mut B,
        splats: &[Splat],
        harmonics: Option<&SplatHarmonics>,
    ) -> Option<SplatCloud> {
        if splats.is_empty() {
            return None;
        }
        let shading = Shading::new(splats, harmonics).map(Arc::new);
        let splats: Arc<[SceneInstance]> = splats.iter().map(Splat::instance).collect();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for s in splats.iter() {
            for i in 0..3 {
                // Its centre and three deviations about it, along each axis.
                let reach = 3.0
                    * [s.rows[1][0], s.rows[1][3], s.rows[2][1]][i]
                        .max(0.0)
                        .sqrt();
                lo[i] = lo[i].min(s.rows[0][i] - reach);
                hi[i] = hi[i].max(s.rows[0][i] + reach);
            }
        }
        // A cloud the device may sort is written by its kernels.
        let storage = if splats.len() > SORTED_IN_FRAME && backend.caps().compute_dispatch {
            BufferUsage::STORAGE
        } else {
            BufferUsage::empty()
        };
        let buffer = backend.create_buffer(&BufferDesc {
            size: splats.len() * SceneInstance::SIZE,
            usage: BufferUsage::VERTEX | BufferUsage::CPU_WRITE | storage,
            label: "scene-splats",
        });
        // A large cloud's casters made off the frame's thread, cast once
        // they are done.
        let made_here = |backend: &mut B| {
            CastersMade::Done(casters::casters(&splats).map(|c| Casters::new(backend, c)))
        };
        #[cfg(not(target_arch = "wasm32"))]
        let casters = if splats.len() > SORTED_IN_FRAME {
            let of = splats.clone();
            CastersMade::Making(std::thread::spawn(move || casters::casters(&of)))
        } else {
            made_here(backend)
        };
        // A target with no threads makes them at once.
        #[cfg(target_arch = "wasm32")]
        let casters = made_here(backend);
        Some(SplatCloud {
            sorter: Sorter::new(splats.clone(), shading.clone()),
            splats,
            shading,
            buffer,
            sorted: None,
            bounds: (
                core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
                core::array::from_fn(|i| (hi[i] - lo[i]) * 0.5),
            ),
            uniforms: None,
            drawn: 0,
            cast: 0,
            casters,
            device: None,
        })
    }

    /// Its shadow casters, once they are made; `None` while they are
    /// made, or where none of its splats casts.
    pub(crate) fn casters<B: GpuBackend>(&mut self, backend: &mut B) -> Option<&Casters> {
        // A target with no threads made them at once.
        #[cfg(target_arch = "wasm32")]
        let _ = backend;
        #[cfg(not(target_arch = "wasm32"))]
        if let CastersMade::Making(job) = &self.casters
            && job.is_finished()
        {
            let CastersMade::Making(job) =
                core::mem::replace(&mut self.casters, CastersMade::Done(None))
            else {
                unreachable!()
            };
            let made = job.join().ok().flatten();
            self.casters = CastersMade::Done(made.map(|c| Casters::new(backend, c)));
        }
        self.made_casters()
    }

    /// Its shadow casters, where they are made.
    pub(crate) fn made_casters(&self) -> Option<&Casters> {
        match &self.casters {
            CastersMade::Done(c) => c.as_ref(),
            #[cfg(not(target_arch = "wasm32"))]
            CastersMade::Making(_) => None,
        }
    }

    /// How many splats it has.
    pub(crate) fn len(&self) -> u32 {
        self.splats.len() as u32
    }

    /// Whether its colors are seen from the eye.
    #[cfg(test)]
    pub(crate) fn shaded(&self) -> bool {
        self.shading.is_some()
    }

    /// Whether a view sorted and colored as `had` still serves `want`: it
    /// turned too little to sort again, and for a cloud with higher
    /// harmonics, its eye moved too little to color again.
    fn serves(&self, had: Option<View>, want: View) -> bool {
        let Some(had) = had else {
            return false;
        };
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        if dot(had.along, want.along) < RESORT_COSINE {
            return false;
        }
        if self.shading.is_none() {
            return true;
        }
        let (c, half) = self.bounds;
        let size = dot(half, half).sqrt();
        let to = [want.eye[0] - c[0], want.eye[1] - c[1], want.eye[2] - c[2]];
        let away = (dot(to, to).sqrt() - size).max(0.1 * size);
        let moved = [
            want.eye[0] - had.eye[0],
            want.eye[1] - had.eye[1],
            want.eye[2] - had.eye[2],
        ];
        dot(moved, moved).sqrt() <= RECOLOR_MOVE * away
    }

    /// Its buffer in an order back to front along `along` (in the cloud,
    /// farther greater), colored as seen from `eye` (in the cloud): sorted
    /// now on a first draw or for a small cloud, else the latest order its
    /// sorter finished, a new one asked for where the view turned (or the
    /// eye moved) since. Whether its buffer was written.
    ///
    /// Where `kernels` are given and the cloud is one the device sorts, the
    /// sort is the device's instead, run ahead of the draw.
    pub(crate) fn order<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        along: [f32; 3],
        eye: [f32; 3],
        kernels: Option<SortKernels>,
    ) -> Ordered {
        let len = (along[0] * along[0] + along[1] * along[1] + along[2] * along[2]).sqrt();
        if len <= 0.0 {
            return Ordered::default();
        }
        let want = View {
            along: along.map(|c| c / len),
            eye,
        };
        if kernels.is_some() && self.shading.is_none() && self.splats.len() > SORTED_IN_FRAME {
            if self.serves(self.sorted, want) {
                return Ordered::default();
            }
            self.sorted = Some(want);
            return Ordered {
                wrote: false,
                sort: Some(self.device_sort(backend, want.along)),
            };
        }
        let wrote = self.order_on_host(backend, want);
        Ordered { wrote, sort: None }
    }

    /// The device's sort along `along`: its buffers made at the first, its
    /// job records written for this view.
    fn device_sort<B: GpuBackend>(&mut self, backend: &mut B, along: [f32; 3]) -> SortJob {
        let n = self.splats.len() as u32;
        let groups = n.div_ceil(SORT_GROUP);
        let device = self.device.get_or_insert_with(|| {
            let source = backend.create_buffer(&BufferDesc {
                size: self.splats.len() * SceneInstance::SIZE,
                usage: BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
                label: "scene-splats-unsorted",
            });
            backend.write_buffer(source, 0, SceneInstance::as_bytes(&self.splats));
            let words = 4 * n as usize + (SORT_GROUP as usize + 2) * groups as usize;
            let scratch = backend.create_buffer(&BufferDesc {
                size: words * 4,
                usage: BufferUsage::STORAGE,
                label: "scene-splats-sort",
            });
            let jobs = backend.create_buffer(&BufferDesc {
                size: 3 * JOB_BYTES,
                usage: BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
                label: "scene-splats-sort-jobs",
            });
            DeviceSort {
                source,
                scratch,
                jobs,
                groups,
            }
        });
        // The keys' range: the bounds' extent along the view.
        let (c, half) = self.bounds;
        let mid = c[0] * along[0] + c[1] * along[1] + c[2] * along[2];
        let reach =
            (half[0] * along[0]).abs() + (half[1] * along[1]).abs() + (half[2] * along[2]).abs();
        let (far, near) = (mid + reach, mid - reach);
        let k = if far > near {
            (SORT_KEYS - 1) as f32 / (far - near)
        } else {
            0.0
        };
        let (a, b) = (0, 2 * n);
        let counts = 4 * n;
        let totals = counts + SORT_GROUP * groups;
        let offsets = totals + groups;
        let mut words = [0u32; 3 * JOB_BYTES / 4];
        for (record, (from, to, shift, last)) in [(0, a, 0, 0), (a, b, 0, 0), (b, 0, 8, 1)]
            .into_iter()
            .enumerate()
        {
            let w = &mut words[record * JOB_BYTES / 4..][..15];
            w.copy_from_slice(&[
                n,
                groups,
                shift,
                last,
                from,
                to,
                counts,
                totals,
                offsets,
                (SceneInstance::SIZE / 4) as u32,
                far.to_bits(),
                k.to_bits(),
                along[0].to_bits(),
                along[1].to_bits(),
                along[2].to_bits(),
            ]);
        }
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        backend.write_buffer(device.jobs, 0, &bytes);
        SortJob {
            source: device.source,
            scratch: device.scratch,
            sorted: self.buffer,
            jobs: device.jobs,
            splats: n,
            groups: device.groups,
        }
    }

    /// [`SplatCloud::order`] on the host.
    fn order_on_host<B: GpuBackend>(&mut self, backend: &mut B, want: View) -> bool {
        let mut wrote = false;
        if let Some((view, sorted)) = self.sorter.finished() {
            backend.write_buffer(self.buffer, 0, SceneInstance::as_bytes(&sorted));
            self.sorted = Some(view);
            self.sorter.give_back(sorted);
            wrote = true;
        }
        if self.serves(self.sorted, want) {
            return wrote;
        }
        if self.sorted.is_none() || self.splats.len() <= SORTED_IN_FRAME || !self.sorter.threaded()
        {
            let mut out = self.sorter.take_scratch();
            let mut index = Vec::new();
            sort_and_color(
                &self.splats,
                self.shading.as_deref(),
                want,
                &mut out,
                &mut Vec::new(),
                &mut index,
            );
            backend.write_buffer(self.buffer, 0, SceneInstance::as_bytes(&out));
            self.sorter.give_back(out);
            self.sorted = Some(want);
            return true;
        }
        if !self.serves(self.sorter.asked, want) {
            self.sorter.ask(want);
        }
        wrote
    }

    pub(crate) fn destroy<B: GpuBackend>(self, backend: &mut B) {
        backend.destroy_buffer(self.buffer);
        if let Some(d) = self.device {
            for b in [d.source, d.scratch, d.jobs] {
                backend.destroy_buffer(b);
            }
        }
        if let CastersMade::Done(Some(c)) = self.casters {
            backend.destroy_buffer(c.buffer);
        }
    }
}

/// `splats` written to `out` back to front along `along`: by their
/// centres' depth along it, quantized to sixteen bits over their range,
/// a counting sort; `order` its scratch.
#[cfg(test)]
pub(crate) fn sort_back_to_front(
    splats: &[SceneInstance],
    along: [f32; 3],
    out: &mut Vec<SceneInstance>,
    order: &mut Vec<u32>,
) {
    sort_into(splats, along, out, order, None);
}

/// `splats` sorted back to front along `view` into `out`, colored as
/// seen from its eye by `shading` where there is one; `order` and `index`
/// its scratch.
fn sort_and_color(
    splats: &[SceneInstance],
    shading: Option<&Shading>,
    view: View,
    out: &mut Vec<SceneInstance>,
    order: &mut Vec<u32>,
    index: &mut Vec<u32>,
) {
    match shading {
        Some(shading) => {
            sort_into(splats, view.along, out, order, Some(index));
            shading.recolor(view.eye, out, index);
        }
        None => sort_into(splats, view.along, out, order, None),
    }
}

/// [`sort_back_to_front`], each splat's place in `splats` written to
/// `index` beside it where given.
fn sort_into(
    splats: &[SceneInstance],
    along: [f32; 3],
    out: &mut Vec<SceneInstance>,
    order: &mut Vec<u32>,
    mut index: Option<&mut Vec<u32>>,
) {
    const BUCKETS: usize = SORT_KEYS as usize;
    let depth = |s: &SceneInstance| {
        let p = s.rows[0];
        p[0] * along[0] + p[1] * along[1] + p[2] * along[2]
    };
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for s in splats {
        let d = depth(s);
        lo = lo.min(d);
        hi = hi.max(d);
    }
    let k = if hi > lo {
        (BUCKETS - 1) as f32 / (hi - lo)
    } else {
        0.0
    };
    // Farthest first: the greatest depth in the first bucket.
    order.clear();
    order.extend(
        splats
            .iter()
            .map(|s| ((hi - depth(s)) * k) as u32 & (BUCKETS as u32 - 1)),
    );
    let mut starts = vec![0u32; BUCKETS + 1];
    for &key in order.iter() {
        starts[key as usize + 1] += 1;
    }
    for i in 0..BUCKETS {
        starts[i + 1] += starts[i];
    }
    out.clear();
    out.resize(splats.len(), SceneInstance::default());
    if let Some(index) = index.as_deref_mut() {
        index.clear();
        index.resize(splats.len(), 0);
    }
    for (i, (s, &key)) in splats.iter().zip(order.iter()).enumerate() {
        let at = &mut starts[key as usize];
        out[*at as usize] = *s;
        if let Some(index) = index.as_deref_mut() {
            index[*at as usize] = i as u32;
        }
        *at += 1;
    }
}

/// A cloud's sorter: on its own thread where there are threads, sorting
/// (and coloring) the cloud's splats for the views asked for.
#[derive(Debug)]
struct Sorter {
    /// What was last asked for.
    asked: Option<View>,
    scratch: Vec<SceneInstance>,
    #[cfg(not(target_arch = "wasm32"))]
    worker: Option<Worker>,
    #[cfg(not(target_arch = "wasm32"))]
    splats: Arc<[SceneInstance]>,
    #[cfg(not(target_arch = "wasm32"))]
    shading: Option<Arc<Shading>>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct Worker {
    ask: std::sync::mpsc::Sender<(View, Vec<SceneInstance>)>,
    done: std::sync::mpsc::Receiver<(View, Vec<SceneInstance>)>,
    busy: bool,
    /// A view asked for while it was busy, sent when it is done.
    next: Option<View>,
}

impl Sorter {
    fn new(splats: Arc<[SceneInstance]>, shading: Option<Arc<Shading>>) -> Sorter {
        #[cfg(target_arch = "wasm32")]
        let _ = (splats, shading);
        Sorter {
            asked: None,
            scratch: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            worker: None,
            #[cfg(not(target_arch = "wasm32"))]
            splats,
            #[cfg(not(target_arch = "wasm32"))]
            shading,
        }
    }

    /// Whether it sorts off the frame's thread.
    fn threaded(&self) -> bool {
        cfg!(not(target_arch = "wasm32"))
    }

    fn take_scratch(&mut self) -> Vec<SceneInstance> {
        core::mem::take(&mut self.scratch)
    }

    fn give_back(&mut self, v: Vec<SceneInstance>) {
        if v.capacity() > self.scratch.capacity() {
            self.scratch = v;
        }
    }

    /// The order it finished since asked, and the view it was made for.
    fn finished(&mut self) -> Option<(View, Vec<SceneInstance>)> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let w = self.worker.as_mut()?;
            if !w.busy {
                return None;
            }
            let done = w.done.try_recv().ok()?;
            w.busy = false;
            if let Some(next) = w.next.take() {
                let scratch = core::mem::take(&mut self.scratch);
                if w.ask.send((next, scratch)).is_ok() {
                    w.busy = true;
                }
            }
            Some(done)
        }
        #[cfg(target_arch = "wasm32")]
        None
    }

    /// Sort for `view` on its thread, started at its first use.
    fn ask(&mut self, view: View) {
        self.asked = Some(view);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let worker = self.worker.get_or_insert_with(|| {
                let (ask, asks) = std::sync::mpsc::channel::<(View, Vec<SceneInstance>)>();
                let (finish, done) = std::sync::mpsc::channel();
                let splats = self.splats.clone();
                let shading = self.shading.clone();
                std::thread::Builder::new()
                    .name("viso-splat-sort".into())
                    .spawn(move || {
                        let (mut order, mut index) = (Vec::new(), Vec::new());
                        while let Ok((view, mut out)) = asks.recv() {
                            sort_and_color(
                                &splats,
                                shading.as_deref(),
                                view,
                                &mut out,
                                &mut order,
                                &mut index,
                            );
                            if finish.send((view, out)).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("a thread for the splat sort");
                Worker {
                    ask,
                    done,
                    busy: false,
                    next: None,
                }
            });
            if worker.busy {
                worker.next = Some(view);
            } else {
                let scratch = core::mem::take(&mut self.scratch);
                if worker.ask.send((view, scratch)).is_ok() {
                    worker.busy = true;
                }
            }
        }
    }
}

mod casters;
mod sog;

pub use sog::{SogError, read_sog, read_sog_with};

#[cfg(test)]
mod tests;
