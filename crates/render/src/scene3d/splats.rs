//! Gaussian splat clouds: read from the PLY files splat training writes,
//! held on the device as one instance of the splat program a splat, and
//! drawn back to front, their order sorted along the view whenever it
//! turns (off the frame's thread, for a large cloud).

use std::sync::Arc;

use viso_gpu::scene::{SceneInstance, SplatUniforms, splat_instance};
use viso_gpu::{BufferDesc, BufferId, BufferUsage, GpuBackend};
use viso_math::{LinearStraight, Quat, Vec3};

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
/// `rot_0..3` (`w x y z`). Its other properties (normals, the color's
/// higher harmonics) are passed over; its colors are taken as sRGB.
pub fn read_ply(bytes: &[u8]) -> Result<Vec<Splat>, PlyError> {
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
    let need = count.checked_mul(stride).ok_or(PlyError::Short)?;
    let body = body.get(..need).ok_or(PlyError::Short)?;
    let mut splats = Vec::with_capacity(count);
    for v in body.chunks_exact(stride.max(1)).take(count) {
        let read = |(at, ty): (usize, Scalar)| ty.read(&v[at..]);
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
    Ok(splats)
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

/// How many splats a cloud has at most for its order to be sorted on the
/// frame's thread; a larger one's is sorted on its own, the frame drawing
/// the latest order it finished.
const SORTED_IN_FRAME: usize = 1 << 16;

/// How far the view turns before a cloud's order is sorted again: the
/// least cosine between the directions it was sorted along and the view's.
const RESORT_COSINE: f32 = 0.999_999;

/// A cloud of splats on the device: its instances in the order last
/// sorted, what that order was sorted along, and the splats it sorts.
#[derive(Debug)]
pub(crate) struct SplatCloud {
    /// Its splats' instances, as made.
    splats: Arc<[SceneInstance]>,
    /// The instance buffer, in the order sorted along `sorted`.
    pub(crate) buffer: BufferId,
    sorted: Option<[f32; 3]>,
    /// Its splats' bounds: their centre and half extents, in the cloud.
    pub(crate) bounds: ([f32; 3], [f32; 3]),
    /// Its block as last written.
    pub(crate) uniforms: Option<SplatUniforms>,
    /// The last fill that drew it: a cloud draws once a fill.
    pub(crate) drawn: u64,
    sorter: Sorter,
}

impl SplatCloud {
    /// A cloud of `splats`, its buffer made on `backend`; `None` for none.
    pub(crate) fn new<B: GpuBackend>(backend: &mut B, splats: &[Splat]) -> Option<SplatCloud> {
        if splats.is_empty() {
            return None;
        }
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
        let buffer = backend.create_buffer(&BufferDesc {
            size: splats.len() * SceneInstance::SIZE,
            usage: BufferUsage::VERTEX | BufferUsage::CPU_WRITE,
            label: "scene-splats",
        });
        Some(SplatCloud {
            sorter: Sorter::new(splats.clone()),
            splats,
            buffer,
            sorted: None,
            bounds: (
                core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
                core::array::from_fn(|i| (hi[i] - lo[i]) * 0.5),
            ),
            uniforms: None,
            drawn: 0,
        })
    }

    /// How many splats it has.
    pub(crate) fn len(&self) -> u32 {
        self.splats.len() as u32
    }

    /// Its buffer in an order back to front along `along` (in the cloud,
    /// farther greater): sorted now on a first draw or for a small cloud,
    /// else the latest order its sorter finished, a new one asked for
    /// where the view turned since. Whether its buffer was written.
    pub(crate) fn order<B: GpuBackend>(&mut self, backend: &mut B, along: [f32; 3]) -> bool {
        let len = (along[0] * along[0] + along[1] * along[1] + along[2] * along[2]).sqrt();
        if len <= 0.0 {
            return false;
        }
        let along = along.map(|c| c / len);
        let near = |to: Option<[f32; 3]>| {
            to.is_some_and(|d| d[0] * along[0] + d[1] * along[1] + d[2] * along[2] >= RESORT_COSINE)
        };
        let mut wrote = false;
        if let Some((dir, sorted)) = self.sorter.finished() {
            backend.write_buffer(self.buffer, 0, SceneInstance::as_bytes(&sorted));
            self.sorted = Some(dir);
            self.sorter.give_back(sorted);
            wrote = true;
        }
        if near(self.sorted) {
            return wrote;
        }
        if self.sorted.is_none() || self.splats.len() <= SORTED_IN_FRAME || !self.sorter.threaded()
        {
            let mut out = self.sorter.take_scratch();
            sort_back_to_front(&self.splats, along, &mut out, &mut Vec::new());
            backend.write_buffer(self.buffer, 0, SceneInstance::as_bytes(&out));
            self.sorter.give_back(out);
            self.sorted = Some(along);
            return true;
        }
        if !near(self.sorter.asked) {
            self.sorter.ask(along);
        }
        wrote
    }

    pub(crate) fn destroy<B: GpuBackend>(self, backend: &mut B) {
        backend.destroy_buffer(self.buffer);
    }
}

/// `splats` written to `out` back to front along `along`: by their
/// centres' depth along it, quantized to sixteen bits over their range,
/// a counting sort; `order` its scratch.
pub(crate) fn sort_back_to_front(
    splats: &[SceneInstance],
    along: [f32; 3],
    out: &mut Vec<SceneInstance>,
    order: &mut Vec<u32>,
) {
    const BUCKETS: usize = 1 << 16;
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
    for (s, &key) in splats.iter().zip(order.iter()) {
        let at = &mut starts[key as usize];
        out[*at as usize] = *s;
        *at += 1;
    }
}

/// A cloud's sorter: on its own thread where there are threads, sorting
/// the cloud's splats along the directions asked for.
#[derive(Debug)]
struct Sorter {
    /// What was last asked for.
    asked: Option<[f32; 3]>,
    scratch: Vec<SceneInstance>,
    #[cfg(not(target_arch = "wasm32"))]
    worker: Option<Worker>,
    #[cfg(not(target_arch = "wasm32"))]
    splats: Arc<[SceneInstance]>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct Worker {
    ask: std::sync::mpsc::Sender<([f32; 3], Vec<SceneInstance>)>,
    done: std::sync::mpsc::Receiver<([f32; 3], Vec<SceneInstance>)>,
    busy: bool,
    /// A direction asked for while it was busy, sent when it is done.
    next: Option<[f32; 3]>,
}

impl Sorter {
    fn new(splats: Arc<[SceneInstance]>) -> Sorter {
        #[cfg(target_arch = "wasm32")]
        let _ = splats;
        Sorter {
            asked: None,
            scratch: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            worker: None,
            #[cfg(not(target_arch = "wasm32"))]
            splats,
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

    /// The order it finished since asked, and the direction it was sorted
    /// along.
    fn finished(&mut self) -> Option<([f32; 3], Vec<SceneInstance>)> {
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

    /// Sort along `along` on its thread, started at its first use.
    fn ask(&mut self, along: [f32; 3]) {
        self.asked = Some(along);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let worker = self.worker.get_or_insert_with(|| {
                let (ask, asks) = std::sync::mpsc::channel::<([f32; 3], Vec<SceneInstance>)>();
                let (finish, done) = std::sync::mpsc::channel();
                let splats = self.splats.clone();
                std::thread::Builder::new()
                    .name("viso-splat-sort".into())
                    .spawn(move || {
                        let mut order = Vec::new();
                        while let Ok((dir, mut out)) = asks.recv() {
                            sort_back_to_front(&splats, dir, &mut out, &mut order);
                            if finish.send((dir, out)).is_err() {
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
                worker.next = Some(along);
            } else {
                let scratch = core::mem::take(&mut self.scratch);
                if worker.ask.send((along, scratch)).is_ok() {
                    worker.busy = true;
                }
            }
        }
    }
}

mod sog;

pub use sog::{SogError, read_sog, read_sog_with};

#[cfg(test)]
mod tests;
