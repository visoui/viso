//! A filter graph evaluated on the CPU, over a raster of the filtered
//! content: every SVG 1.1 / Filter Effects 1 primitive, each in the color
//! space its `color-interpolation-filters` asks for, cut to its subregion,
//! chained by `result`/`in`.
//!
//! The graph runs on a canvas of pixels the filter region is rasterized
//! into ([`Canvas`]): user-space lengths (blur deviations, offsets, radii,
//! displacement scales, light positions) are carried onto it by the canvas
//! transform. The canvas may be finer than a document pixel; the kernels that
//! SVG defines per pixel (convolution, the lighting normals) step one
//! document pixel at a time on it, so the result is the document-resolution
//! one, sampled finer. `BackgroundImage` is transparent black.

use std::rc::Rc;
use std::sync::OnceLock;

use viso_svg::tree::{self as svg, Affine2, Vec2};

/// Premultiplied RGBA pixels, `[0, 1]` per channel, rows top first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pixmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<[f32; 4]>,
}

impl Pixmap {
    /// Transparent black.
    pub fn new(width: u32, height: u32) -> Pixmap {
        Pixmap {
            width,
            height,
            data: vec![[0.0; 4]; width as usize * height as usize],
        }
    }

    /// From straight-alpha RGBA8 (`width × height × 4` bytes), premultiplied
    /// in the space its color is encoded in.
    pub fn from_straight_rgba8(width: u32, height: u32, bytes: &[u8]) -> Pixmap {
        let data = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let a = f32::from(p[3]) / 255.0;
                [
                    f32::from(p[0]) / 255.0 * a,
                    f32::from(p[1]) / 255.0 * a,
                    f32::from(p[2]) / 255.0 * a,
                    a,
                ]
            })
            .collect();
        Pixmap {
            width,
            height,
            data,
        }
    }

    /// As straight-alpha RGBA8, its color left in the space it is in.
    pub fn to_straight_rgba8(&self) -> Vec<u8> {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let mut out = Vec::with_capacity(self.data.len() * 4);
        for p in &self.data {
            let [r, g, b, a] = unpremultiply(*p);
            out.extend_from_slice(&[q(r), q(g), q(b), q(a)]);
        }
        out
    }

    /// Whether every pixel is transparent.
    pub fn is_clear(&self) -> bool {
        self.data.iter().all(|p| p[3] <= 0.0)
    }

    fn at(&self, x: i64, y: i64) -> [f32; 4] {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return [0.0; 4];
        }
        self.data[y as usize * self.width as usize + x as usize]
    }

    /// Bilinear sample at `(x, y)` in pixel coordinates (centers at
    /// half-integers), transparent outside.
    fn sample(&self, x: f32, y: f32) -> [f32; 4] {
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        if tx == 0.0 && ty == 0.0 {
            return self.at(x0, y0);
        }
        let (p00, p10, p01, p11) = (
            self.at(x0, y0),
            self.at(x0 + 1, y0),
            self.at(x0, y0 + 1),
            self.at(x0 + 1, y0 + 1),
        );
        core::array::from_fn(|c| {
            let top = p00[c] + (p10[c] - p00[c]) * tx;
            let bottom = p01[c] + (p11[c] - p01[c]) * tx;
            top + (bottom - top) * ty
        })
    }
}

/// The pixel grid a filter is evaluated on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Canvas {
    pub width: u32,
    pub height: u32,
    /// The filtered element's user space to canvas pixels.
    pub ts: Affine2,
    /// Canvas pixels per document pixel: the step of the per-pixel kernels.
    pub unit: f32,
}

/// The pixels a canvas covers, `x0..x1` × `y0..y1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Area {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Area {
    fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn width(self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    fn height(self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }
}

impl Canvas {
    fn full(&self) -> Area {
        Area {
            x0: 0,
            y0: 0,
            x1: self.width,
            y1: self.height,
        }
    }

    /// The pixels whose centers a user-space rect covers, as their box.
    fn area(&self, r: svg::Rect) -> Area {
        let b = r.transform_bounds(&self.ts);
        let edge = |v: f32, max: u32| (v.round().max(0.0) as u32).min(max);
        Area {
            x0: edge(b.x, self.width),
            y0: edge(b.y, self.height),
            x1: edge(b.x + b.w, self.width),
            y1: edge(b.y + b.h, self.height),
        }
    }

    /// How far a user-space unit along x and along y reaches on the canvas.
    fn axis_scale(&self) -> (f32, f32) {
        let t = &self.ts;
        (t.a.hypot(t.b), t.c.hypot(t.d))
    }

    /// Whether the canvas axes are the user axes (no turn or skew).
    fn aligned(&self) -> bool {
        self.ts.b.abs() < 1e-6 && self.ts.c.abs() < 1e-6
    }
}

/// The color space a result's channels are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    Srgb,
    Linear,
}

/// One primitive's output.
#[derive(Debug, Clone)]
struct Image {
    pix: Rc<Pixmap>,
    space: Space,
    /// Where it is defined: its subregion.
    area: Area,
}

impl Image {
    /// Its pixels in `space`.
    fn in_space(&self, space: Space) -> Rc<Pixmap> {
        if self.space == space {
            return Rc::clone(&self.pix);
        }
        let mut pix = (*self.pix).clone();
        convert(&mut pix, self.space, space);
        Rc::new(pix)
    }
}

/// `source` (in sRGB) through `filter` on `canvas`, back in sRGB.
/// `image` rasterizes an `feImage`'s content onto the canvas.
pub(crate) fn evaluate(
    filter: &svg::Filter,
    source: Pixmap,
    canvas: &Canvas,
    image: &mut dyn FnMut(&svg::Group) -> Option<Pixmap>,
) -> Pixmap {
    let prims = &filter.primitives;
    let source = Image {
        pix: Rc::new(source),
        space: Space::Srgb,
        area: canvas.full(),
    };
    // Which earlier output each input reads, so an output is let go once
    // nothing later reads it.
    let refs: Vec<Vec<Option<usize>>> = prims
        .iter()
        .enumerate()
        .map(|(i, p)| {
            inputs(&p.kind)
                .into_iter()
                .map(|input| resolve(prims, i, input))
                .collect()
        })
        .collect();
    let mut last_read = vec![0usize; prims.len()];
    for (i, r) in refs.iter().enumerate() {
        for j in r.iter().flatten() {
            last_read[*j] = i;
        }
    }
    let mut outputs: Vec<Option<Image>> = vec![None; prims.len()];
    let mut source_alpha: Option<Image> = None;
    for (i, prim) in prims.iter().enumerate() {
        let space = if prim.linear_rgb {
            Space::Linear
        } else {
            Space::Srgb
        };
        let area = canvas.area(prim.region).clip_to(canvas.full());
        let mut fetch = |input: &svg::FilterInput, at: usize| -> Image {
            match input {
                svg::FilterInput::SourceGraphic => source.clone(),
                svg::FilterInput::SourceAlpha => source_alpha
                    .get_or_insert_with(|| Image {
                        pix: Rc::new(alpha_only(&source.pix)),
                        space: Space::Srgb,
                        area: canvas.full(),
                    })
                    .clone(),
                svg::FilterInput::Background => Image {
                    pix: Rc::new(Pixmap::new(canvas.width, canvas.height)),
                    space,
                    area: canvas.full(),
                },
                svg::FilterInput::Reference(_) | svg::FilterInput::Previous => {
                    match refs[i][at].and_then(|j| outputs[j].clone()) {
                        Some(img) => img,
                        None => source.clone(),
                    }
                }
            }
        };
        let mut out = primitive(prim, space, area, canvas, &mut fetch, image);
        clip(&mut out, prim.region, area, canvas);
        outputs[i] = Some(Image {
            pix: Rc::new(out.pix),
            space: out.space,
            area,
        });
        for j in 0..i {
            if last_read[j] <= i && outputs[j].is_some() && j + 1 != prims.len() {
                outputs[j] = None;
            }
        }
    }
    let Some(Some(last)) = outputs.pop() else {
        return Pixmap::new(canvas.width, canvas.height);
    };
    let mut out = Rc::try_unwrap(last.in_space(Space::Srgb)).unwrap_or_else(|rc| (*rc).clone());
    // The filter region, which may be turned on the canvas.
    clip_region(&mut out, filter.region, canvas);
    out
}

impl Area {
    fn clip_to(self, o: Area) -> Area {
        Area {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1).max(self.x0.max(o.x0)),
            y1: self.y1.min(o.y1).max(self.y0.max(o.y0)),
        }
    }
}

/// The inputs a primitive reads, in order.
fn inputs(kind: &svg::FilterKind) -> Vec<&svg::FilterInput> {
    use svg::FilterKind as K;
    match kind {
        K::GaussianBlur { input, .. }
        | K::Offset { input, .. }
        | K::ColorMatrix { input, .. }
        | K::ComponentTransfer { input, .. }
        | K::Morphology { input, .. }
        | K::Tile { input }
        | K::DropShadow { input, .. }
        | K::ConvolveMatrix { input, .. }
        | K::DiffuseLighting { input, .. }
        | K::SpecularLighting { input, .. } => vec![input],
        K::Blend { input1, input2, .. }
        | K::Composite { input1, input2, .. }
        | K::DisplacementMap { input1, input2, .. } => vec![input1, input2],
        K::Merge { inputs } => inputs.iter().collect(),
        K::Flood { .. } | K::Turbulence { .. } | K::Image { .. } | K::Empty => Vec::new(),
    }
}

/// The earlier primitive an input of primitive `at` reads; `None` for the
/// source or the backdrop.
fn resolve(prims: &[svg::FilterPrimitive], at: usize, input: &svg::FilterInput) -> Option<usize> {
    match input {
        svg::FilterInput::Previous => at.checked_sub(1),
        svg::FilterInput::Reference(name) => prims[..at].iter().rposition(|p| p.result == *name),
        _ => None,
    }
}

/// A primitive's pixels, before they are cut to its subregion.
struct Out {
    pix: Pixmap,
    space: Space,
}

fn primitive(
    prim: &svg::FilterPrimitive,
    space: Space,
    area: Area,
    canvas: &Canvas,
    fetch: &mut dyn FnMut(&svg::FilterInput, usize) -> Image,
    image: &mut dyn FnMut(&svg::Group) -> Option<Pixmap>,
) -> Out {
    use svg::FilterKind as K;
    let (w, h) = (canvas.width, canvas.height);
    let (sx, sy) = canvas.axis_scale();
    let mut input = |i: &svg::FilterInput, at: usize| fetch(i, at).in_space(space);
    let pix = match &prim.kind {
        K::GaussianBlur {
            input: i,
            std_dev_x,
            std_dev_y,
        } => {
            let src = input(i, 0);
            blur(&src, std_dev_x * sx, std_dev_y * sy)
        }
        K::Offset { input: i, dx, dy } => {
            let src = input(i, 0);
            let d = canvas.ts.transform_vector(Vec2::new(*dx, *dy));
            offset(&src, d.x, d.y, area)
        }
        K::Flood { color } => {
            let mut out = Pixmap::new(w, h);
            let c = premultiply(color_in(*color, space));
            fill(&mut out, area, c);
            out
        }
        K::Blend {
            input1,
            input2,
            mode,
        } => {
            let (top, bottom) = (input(input1, 0), input(input2, 1));
            zip(&top, &bottom, area, |s, b| blend(*mode, s, b))
        }
        K::Composite { input1, input2, op } => {
            let (a, b) = (input(input1, 0), input(input2, 1));
            zip(&a, &b, area, |a, b| composite(*op, a, b))
        }
        K::Merge { inputs } => {
            let mut out = Pixmap::new(w, h);
            for (at, i) in inputs.iter().enumerate() {
                let layer = input(i, at);
                each(&mut out, area, |x, y, d| {
                    *d = over(layer.data[y * w as usize + x], *d);
                });
            }
            out
        }
        K::ColorMatrix { input: i, matrix } => {
            let src = input(i, 0);
            map(&src, area, |p| {
                let c = unpremultiply(p);
                let row = |r: usize| {
                    let m = &matrix[r * 5..r * 5 + 5];
                    (m[0] * c[0] + m[1] * c[1] + m[2] * c[2] + m[3] * c[3] + m[4]).clamp(0.0, 1.0)
                };
                premultiply([row(0), row(1), row(2), row(3)])
            })
        }
        K::ComponentTransfer { input: i, funcs } => {
            let src = input(i, 0);
            map(&src, area, |p| {
                let c = unpremultiply(p);
                premultiply(core::array::from_fn(|k| transfer(&funcs[k], c[k])))
            })
        }
        K::Morphology {
            input: i,
            dilate,
            rx,
            ry,
        } => {
            let src = input(i, 0);
            if *rx <= 0.0 || *ry <= 0.0 {
                (*src).clone()
            } else {
                let r = |v: f32| v.round().max(0.0) as usize;
                morphology(&src, r(rx * sx), r(ry * sy), *dilate)
            }
        }
        K::Tile { input: i } => {
            let tile = fetch(i, 0);
            let area_in = tile.area;
            let src = tile.in_space(space);
            let mut out = Pixmap::new(w, h);
            if !area_in.is_empty() {
                let (tw, th) = (i64::from(area_in.width()), i64::from(area_in.height()));
                let (tx, ty) = (i64::from(area_in.x0), i64::from(area_in.y0));
                each(&mut out, area, |x, y, d| {
                    let ux = tx + (x as i64 - tx).rem_euclid(tw);
                    let uy = ty + (y as i64 - ty).rem_euclid(th);
                    *d = src.at(ux, uy);
                });
            }
            out
        }
        K::DropShadow {
            input: i,
            dx,
            dy,
            std_dev_x,
            std_dev_y,
            color,
        } => {
            let src = input(i, 0);
            let shadow = blur(&alpha_only(&src), std_dev_x * sx, std_dev_y * sy);
            let d = canvas.ts.transform_vector(Vec2::new(*dx, *dy));
            let shadow = offset(&shadow, d.x, d.y, area);
            let c = premultiply(color_in(*color, space));
            let mut out = Pixmap::new(w, h);
            each(&mut out, area, |x, y, o| {
                let k = y * w as usize + x;
                let a = shadow.data[k][3];
                *o = over(src.data[k], [c[0] * a, c[1] * a, c[2] * a, c[3] * a]);
            });
            out
        }
        K::Turbulence {
            base_frequency_x,
            base_frequency_y,
            num_octaves,
            seed,
            stitch_tiles,
            fractal_noise,
        } => turbulence(
            &Turbulence {
                freq: [*base_frequency_x, *base_frequency_y],
                octaves: *num_octaves,
                seed: *seed,
                stitch: stitch_tiles.then_some(prim.region),
                fractal: *fractal_noise,
            },
            canvas,
            area,
        ),
        K::ConvolveMatrix {
            input: i,
            order_x,
            order_y,
            kernel,
            divisor,
            bias,
            target_x,
            target_y,
            edge_mode,
            preserve_alpha,
        } => {
            let src = input(i, 0);
            convolve(
                &src,
                &Convolve {
                    order: [*order_x as usize, *order_y as usize],
                    kernel,
                    divisor: *divisor,
                    bias: *bias,
                    target: [*target_x as f32, *target_y as f32],
                    edge: *edge_mode,
                    preserve_alpha: *preserve_alpha,
                },
                canvas.unit,
                area,
            )
        }
        K::DisplacementMap {
            input1,
            input2,
            scale,
            x_channel,
            y_channel,
        } => {
            // The map is read in the primitive's space; what it moves keeps
            // its own.
            let moved = fetch(input1, 0);
            let map = fetch(input2, 1).in_space(space);
            let out = displace(
                &moved.pix,
                &map,
                [scale * sx, scale * sy],
                [*x_channel, *y_channel],
                area,
            );
            return Out {
                pix: out,
                space: moved.space,
            };
        }
        K::DiffuseLighting {
            input: i,
            surface_scale,
            diffuse_constant,
            color,
            light,
        } => {
            let src = input(i, 0);
            lighting(
                &src,
                &Lighting {
                    surface_scale: *surface_scale,
                    color: color_in(*color, space),
                    light: *light,
                    kind: Shading::Diffuse(*diffuse_constant),
                },
                canvas,
                area,
            )
        }
        K::SpecularLighting {
            input: i,
            surface_scale,
            specular_constant,
            specular_exponent,
            color,
            light,
        } => {
            let src = input(i, 0);
            lighting(
                &src,
                &Lighting {
                    surface_scale: *surface_scale,
                    color: color_in(*color, space),
                    light: *light,
                    kind: Shading::Specular(*specular_constant, *specular_exponent),
                },
                canvas,
                area,
            )
        }
        K::Image { root } => {
            let drawn = image(root).unwrap_or_else(|| Pixmap::new(w, h));
            return Out {
                pix: drawn,
                space: Space::Srgb,
            };
        }
        K::Empty => Pixmap::new(w, h),
    };
    Out { pix, space }
}

/// Clears what lies outside a primitive's subregion: outside its pixel box,
/// and, on a turned canvas, outside the turned rect.
fn clip(out: &mut Out, region: svg::Rect, area: Area, canvas: &Canvas) {
    let w = canvas.width as usize;
    for (y, row) in out.pix.data.chunks_mut(w).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let (x, y) = (x as u32, y as u32);
            if x < area.x0 || x >= area.x1 || y < area.y0 || y >= area.y1 {
                *p = [0.0; 4];
            }
        }
    }
    if !canvas.aligned() {
        clip_region(&mut out.pix, region, canvas);
    }
}

/// Clears the pixels whose centers fall outside `region` (user space).
fn clip_region(pix: &mut Pixmap, region: svg::Rect, canvas: &Canvas) {
    let Some(inv) = canvas.ts.invert() else {
        pix.data.fill([0.0; 4]);
        return;
    };
    let w = pix.width as usize;
    for (y, row) in pix.data.chunks_mut(w).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let q = inv.transform_point(Vec2::new(x as f32 + 0.5, y as f32 + 0.5));
            if q.x < region.x
                || q.y < region.y
                || q.x > region.x + region.w
                || q.y > region.y + region.h
            {
                *p = [0.0; 4];
            }
        }
    }
}

/// Calls `f` with every pixel of `area` in `out`.
fn each(out: &mut Pixmap, area: Area, mut f: impl FnMut(usize, usize, &mut [f32; 4])) {
    let w = out.width as usize;
    for y in area.y0 as usize..area.y1 as usize {
        let row = &mut out.data[y * w..(y + 1) * w];
        for (x, p) in row
            .iter_mut()
            .enumerate()
            .take(area.x1 as usize)
            .skip(area.x0 as usize)
        {
            f(x, y, p);
        }
    }
}

/// `src` mapped pixel by pixel over `area`.
fn map(src: &Pixmap, area: Area, f: impl Fn([f32; 4]) -> [f32; 4]) -> Pixmap {
    let mut out = Pixmap::new(src.width, src.height);
    let w = src.width as usize;
    each(&mut out, area, |x, y, d| *d = f(src.data[y * w + x]));
    out
}

/// Two images combined pixel by pixel over `area`.
fn zip(a: &Pixmap, b: &Pixmap, area: Area, f: impl Fn([f32; 4], [f32; 4]) -> [f32; 4]) -> Pixmap {
    let mut out = Pixmap::new(a.width, a.height);
    let w = a.width as usize;
    each(&mut out, area, |x, y, d| {
        let k = y * w + x;
        *d = f(a.data[k], b.data[k]);
    });
    out
}

fn fill(out: &mut Pixmap, area: Area, c: [f32; 4]) {
    each(out, area, |_, _, d| *d = c);
}

fn alpha_only(src: &Pixmap) -> Pixmap {
    Pixmap {
        width: src.width,
        height: src.height,
        data: src.data.iter().map(|p| [0.0, 0.0, 0.0, p[3]]).collect(),
    }
}

fn premultiply([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    [r * a, g * a, b * a, a]
}

fn unpremultiply([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    if a <= 0.0 {
        return [0.0; 4];
    }
    let k = 1.0 / a;
    [
        (r * k).min(1.0),
        (g * k).min(1.0),
        (b * k).min(1.0),
        a.min(1.0),
    ]
}

fn over(top: [f32; 4], bottom: [f32; 4]) -> [f32; 4] {
    let k = 1.0 - top[3];
    core::array::from_fn(|c| top[c] + bottom[c] * k)
}

// --- Color spaces ---------------------------------------------------------

/// Table entries across `[0, 1]` for the transfer curves.
const CURVE_STEPS: usize = 4096;

fn srgb_to_linear_exact(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_exact(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn curve(table: &'static OnceLock<Vec<f32>>, f: fn(f32) -> f32) -> &'static [f32] {
    table.get_or_init(|| {
        (0..=CURVE_STEPS)
            .map(|i| f(i as f32 / CURVE_STEPS as f32))
            .collect()
    })
}

fn lookup(table: &[f32], v: f32) -> f32 {
    let t = v.clamp(0.0, 1.0) * CURVE_STEPS as f32;
    let i = (t as usize).min(CURVE_STEPS - 1);
    let f = t - i as f32;
    table[i] + (table[i + 1] - table[i]) * f
}

fn to_linear(v: f32) -> f32 {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    lookup(curve(&T, srgb_to_linear_exact), v)
}

fn to_srgb(v: f32) -> f32 {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    lookup(curve(&T, linear_to_srgb_exact), v)
}

/// `pix`'s color carried from `from` to `to`, on its straight values.
fn convert(pix: &mut Pixmap, from: Space, to: Space) {
    if from == to {
        return;
    }
    let f = match to {
        Space::Linear => to_linear,
        Space::Srgb => to_srgb,
    };
    for p in &mut pix.data {
        if p[3] <= 0.0 {
            *p = [0.0; 4];
            continue;
        }
        let [r, g, b, a] = unpremultiply(*p);
        *p = premultiply([f(r), f(g), f(b), a]);
    }
}

/// A tree color as straight RGBA in `space`.
fn color_in(c: svg::Color, space: Space) -> [f32; 4] {
    let v = |u: u8| f32::from(u) / 255.0;
    let (r, g, b) = (v(c.r), v(c.g), v(c.b));
    match space {
        Space::Srgb => [r, g, b, v(c.a)],
        Space::Linear => [
            srgb_to_linear_exact(r),
            srgb_to_linear_exact(g),
            srgb_to_linear_exact(b),
            v(c.a),
        ],
    }
}

// --- Gaussian blur --------------------------------------------------------

/// `src` blurred by standard deviations in canvas pixels along x and y; a
/// zero deviation on both leaves it as it is.
fn blur(src: &Pixmap, sx: f32, sy: f32) -> Pixmap {
    let mut out = src.clone();
    let (w, h) = (src.width as usize, src.height as usize);
    let mut line = Vec::new();
    let mut scratch = Vec::new();
    if sx > 0.0 {
        for y in 0..h {
            line.clear();
            line.extend_from_slice(&out.data[y * w..(y + 1) * w]);
            blur_line(&mut line, &mut scratch, sx);
            out.data[y * w..(y + 1) * w].copy_from_slice(&line);
        }
    }
    if sy > 0.0 {
        for x in 0..w {
            line.clear();
            line.extend((0..h).map(|y| out.data[y * w + x]));
            blur_line(&mut line, &mut scratch, sy);
            for (y, p) in line.iter().enumerate() {
                out.data[y * w + x] = *p;
            }
        }
    }
    out
}

/// One line blurred in place: three box blurs (the Filter Effects
/// approximation) from a deviation of two pixels, a sampled Gaussian below.
fn blur_line(line: &mut [[f32; 4]], scratch: &mut Vec<[f32; 4]>, sigma: f32) {
    if sigma >= 2.0 {
        let d = (sigma * 3.0 * (2.0 * core::f32::consts::PI).sqrt() / 4.0 + 0.5).floor() as i64;
        if d < 1 {
            return;
        }
        let half = d / 2;
        if d % 2 == 1 {
            for _ in 0..3 {
                box_blur(line, scratch, -half, half);
            }
        } else {
            box_blur(line, scratch, -half, half - 1);
            box_blur(line, scratch, -half + 1, half);
            box_blur(line, scratch, -half, half);
        }
    } else {
        let r = (sigma * 3.0).ceil() as i64;
        let weights: Vec<f32> = (-r..=r)
            .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
            .collect();
        let total: f32 = weights.iter().sum();
        scratch.clear();
        scratch.extend_from_slice(line);
        let n = line.len() as i64;
        for (x, out) in line.iter_mut().enumerate() {
            let mut acc = [0.0f32; 4];
            for (k, wt) in weights.iter().enumerate() {
                let at = x as i64 + k as i64 - r;
                if (0..n).contains(&at) {
                    let p = scratch[at as usize];
                    for c in 0..4 {
                        acc[c] += p[c] * wt;
                    }
                }
            }
            *out = acc.map(|v| v / total);
        }
    }
}

/// Each pixel the mean of the window `x + lo ..= x + hi`, transparent
/// outside the line.
fn box_blur(line: &mut [[f32; 4]], scratch: &mut Vec<[f32; 4]>, lo: i64, hi: i64) {
    scratch.clear();
    scratch.extend_from_slice(line);
    let n = line.len() as i64;
    let size = (hi - lo + 1) as f32;
    let mut sum = [0.0f64; 4];
    let get = |i: i64| -> [f32; 4] {
        if (0..n).contains(&i) {
            scratch[i as usize]
        } else {
            [0.0; 4]
        }
    };
    for i in lo..=hi {
        let p = get(i);
        for c in 0..4 {
            sum[c] += f64::from(p[c]);
        }
    }
    for x in 0..n {
        line[x as usize] = sum.map(|v| (v as f32 / size).max(0.0));
        let (add, sub) = (get(x + hi + 1), get(x + lo));
        for c in 0..4 {
            sum[c] += f64::from(add[c]) - f64::from(sub[c]);
        }
    }
}

// --- Offset, morphology, displacement -------------------------------------

fn offset(src: &Pixmap, dx: f32, dy: f32, area: Area) -> Pixmap {
    let mut out = Pixmap::new(src.width, src.height);
    let whole = dx.fract() == 0.0 && dy.fract() == 0.0;
    each(&mut out, area, |x, y, d| {
        *d = if whole {
            src.at(x as i64 - dx as i64, y as i64 - dy as i64)
        } else {
            src.sample(x as f32 + 0.5 - dx, y as f32 + 0.5 - dy)
        };
    });
    out
}

/// Each channel the least (erode) or greatest (dilate) over the window
/// `±rx` × `±ry` pixels, the window cut to the image.
fn morphology(src: &Pixmap, rx: usize, ry: usize, dilate: bool) -> Pixmap {
    let mut out = src.clone();
    let (w, h) = (src.width as usize, src.height as usize);
    let mut line = Vec::new();
    let mut scratch = Scratch::default();
    if rx > 0 {
        for y in 0..h {
            line.clear();
            line.extend_from_slice(&out.data[y * w..(y + 1) * w]);
            extreme_line(&mut line, rx, dilate, &mut scratch);
            out.data[y * w..(y + 1) * w].copy_from_slice(&line);
        }
    }
    if ry > 0 {
        for x in 0..w {
            line.clear();
            line.extend((0..h).map(|y| out.data[y * w + x]));
            extreme_line(&mut line, ry, dilate, &mut scratch);
            for (y, p) in line.iter().enumerate() {
                out.data[y * w + x] = *p;
            }
        }
    }
    out
}

#[derive(Default)]
struct Scratch {
    padded: Vec<f32>,
    ahead: Vec<f32>,
    behind: Vec<f32>,
}

/// The running extreme over `±r` of every channel of a line, in constant
/// time a pixel (van Herk / Gil–Werman).
fn extreme_line(line: &mut [[f32; 4]], r: usize, dilate: bool, s: &mut Scratch) {
    let n = line.len();
    let size = 2 * r + 1;
    let none = if dilate {
        f32::NEG_INFINITY
    } else {
        f32::INFINITY
    };
    let pick = |a: f32, b: f32| if dilate { a.max(b) } else { a.min(b) };
    let len = (n + 2 * r).div_ceil(size) * size;
    for c in 0..4 {
        s.padded.clear();
        s.padded.resize(len, none);
        for (i, p) in line.iter().enumerate() {
            s.padded[i + r] = p[c];
        }
        s.ahead.clear();
        s.ahead.resize(len, none);
        s.behind.clear();
        s.behind.resize(len, none);
        for start in (0..len).step_by(size) {
            let mut acc = none;
            for i in start..start + size {
                acc = pick(acc, s.padded[i]);
                s.ahead[i] = acc;
            }
            let mut acc = none;
            for i in (start..start + size).rev() {
                acc = pick(acc, s.padded[i]);
                s.behind[i] = acc;
            }
        }
        for (i, p) in line.iter_mut().enumerate() {
            // The window over padded `i ..= i + 2r`.
            p[c] = pick(s.behind[i], s.ahead[i + 2 * r]);
        }
    }
}

fn channel(p: [f32; 4], c: svg::ColorChannel) -> f32 {
    match c {
        svg::ColorChannel::R => p[0],
        svg::ColorChannel::G => p[1],
        svg::ColorChannel::B => p[2],
        svg::ColorChannel::A => p[3],
    }
}

/// `moved` displaced by `map`'s channels: each pixel reads `moved` at
/// `scale × (channel − ½)` from itself.
fn displace(
    moved: &Pixmap,
    map: &Pixmap,
    scale: [f32; 2],
    channels: [svg::ColorChannel; 2],
    area: Area,
) -> Pixmap {
    let mut out = Pixmap::new(moved.width, moved.height);
    let w = moved.width as usize;
    each(&mut out, area, |x, y, d| {
        let m = unpremultiply(map.data[y * w + x]);
        let dx = scale[0] * (channel(m, channels[0]) - 0.5);
        let dy = scale[1] * (channel(m, channels[1]) - 0.5);
        let (sx, sy) = (x as f32 + 0.5 + dx, y as f32 + 0.5 + dy);
        *d = moved.at(sx.floor() as i64, sy.floor() as i64);
    });
    out
}

// --- Compositing ----------------------------------------------------------

/// `in` (`a`) composited with `in2` (`b`) by a Porter–Duff operator or the
/// arithmetic combination, both premultiplied.
fn composite(op: svg::CompositeOp, a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    use svg::CompositeOp as O;
    let (aa, ba) = (a[3], b[3]);
    match op {
        O::Over => core::array::from_fn(|c| a[c] + b[c] * (1.0 - aa)),
        O::In => core::array::from_fn(|c| a[c] * ba),
        O::Out => core::array::from_fn(|c| a[c] * (1.0 - ba)),
        O::Atop => core::array::from_fn(|c| a[c] * ba + b[c] * (1.0 - aa)),
        O::Xor => core::array::from_fn(|c| a[c] * (1.0 - ba) + b[c] * (1.0 - aa)),
        O::Arithmetic { k1, k2, k3, k4 } => {
            let f = |x: f32, y: f32| (k1 * x * y + k2 * x + k3 * y + k4).clamp(0.0, 1.0);
            let alpha = f(aa, ba);
            [
                f(a[0], b[0]).min(alpha),
                f(a[1], b[1]).min(alpha),
                f(a[2], b[2]).min(alpha),
                alpha,
            ]
        }
    }
}

/// `s` (`in`) blended over `b` (`in2`) by `mode`, both premultiplied.
fn blend(mode: svg::BlendMode, s: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    use svg::BlendMode as M;
    let (sa, ba) = (s[3], b[3]);
    let cs = unpremultiply(s);
    let cb = unpremultiply(b);
    let sep = |f: fn(f32, f32) -> f32| -> [f32; 3] { core::array::from_fn(|c| f(cb[c], cs[c])) };
    let mixed: [f32; 3] = match mode {
        M::Normal => [cs[0], cs[1], cs[2]],
        M::Multiply => sep(|b, s| b * s),
        M::Screen => sep(|b, s| b + s - b * s),
        M::Overlay => sep(|b, s| hard_light(s, b)),
        M::Darken => sep(f32::min),
        M::Lighten => sep(f32::max),
        M::ColorDodge => sep(|b, s| {
            if b == 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }),
        M::ColorBurn => sep(|b, s| {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }),
        M::HardLight => sep(hard_light),
        M::SoftLight => sep(|b, s| {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 {
                    ((16.0 * b - 12.0) * b + 4.0) * b
                } else {
                    b.sqrt()
                };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }),
        M::Difference => sep(|b, s| (b - s).abs()),
        M::Exclusion => sep(|b, s| b + s - 2.0 * b * s),
        M::Hue => {
            let (s3, b3) = ([cs[0], cs[1], cs[2]], [cb[0], cb[1], cb[2]]);
            set_lum(set_sat(s3, sat(b3)), lum(b3))
        }
        M::Saturation => {
            let (s3, b3) = ([cs[0], cs[1], cs[2]], [cb[0], cb[1], cb[2]]);
            set_lum(set_sat(b3, sat(s3)), lum(b3))
        }
        M::Color => {
            let (s3, b3) = ([cs[0], cs[1], cs[2]], [cb[0], cb[1], cb[2]]);
            set_lum(s3, lum(b3))
        }
        M::Luminosity => {
            let (s3, b3) = ([cs[0], cs[1], cs[2]], [cb[0], cb[1], cb[2]]);
            set_lum(b3, lum(s3))
        }
    };
    let a = sa + ba - sa * ba;
    let c = |k: usize| (1.0 - ba) * s[k] + (1.0 - sa) * b[k] + sa * ba * mixed[k];
    [c(0).min(a), c(1).min(a), c(2).min(a), a]
}

fn hard_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b * 2.0 * s
    } else {
        let s = 2.0 * s - 1.0;
        b + s - b * s
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut out = c;
    if n < 0.0 && l - n > 0.0 {
        out = out.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x - l > 0.0 {
        out = out.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    out
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    if max <= min {
        return [0.0; 3];
    }
    c.map(|v| (v - min) * s / (max - min))
}

// --- Component transfer ---------------------------------------------------

fn transfer(f: &svg::TransferFunc, c: f32) -> f32 {
    use svg::TransferFunc as F;
    let v = match f {
        F::Identity => c,
        F::Table(t) => {
            let n = t.len() - 1;
            if n == 0 {
                t[0]
            } else if c >= 1.0 {
                t[n]
            } else {
                let k = ((c * n as f32).floor() as usize).min(n - 1);
                t[k] + (c - k as f32 / n as f32) * n as f32 * (t[k + 1] - t[k])
            }
        }
        F::Discrete(t) => {
            let n = t.len();
            t[((c * n as f32).floor().max(0.0) as usize).min(n - 1)]
        }
        F::Linear { slope, intercept } => slope * c + intercept,
        F::Gamma {
            amplitude,
            exponent,
            offset,
        } => amplitude * c.powf(*exponent) + offset,
    };
    v.clamp(0.0, 1.0)
}

// --- Convolution ----------------------------------------------------------

struct Convolve<'a> {
    order: [usize; 2],
    kernel: &'a [f32],
    divisor: f32,
    bias: f32,
    target: [f32; 2],
    edge: svg::EdgeMode,
    preserve_alpha: bool,
}

/// `src` at `(x, y)` with the edge mode extending it past its edges.
fn edge_at(src: &Pixmap, x: i64, y: i64, edge: svg::EdgeMode) -> [f32; 4] {
    let (w, h) = (i64::from(src.width), i64::from(src.height));
    match edge {
        svg::EdgeMode::None => src.at(x, y),
        svg::EdgeMode::Duplicate => src.at(x.clamp(0, w - 1), y.clamp(0, h - 1)),
        svg::EdgeMode::Wrap => src.at(x.rem_euclid(w), y.rem_euclid(h)),
    }
}

/// Bilinear sample at pixel coordinates `(x, y)` (pixel `i` at `i`), the
/// edge mode extending the image.
fn edge_sample(src: &Pixmap, x: f32, y: f32, edge: svg::EdgeMode) -> [f32; 4] {
    let (x0, y0) = (x.floor(), y.floor());
    let (tx, ty) = (x - x0, y - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let p00 = edge_at(src, x0, y0, edge);
    if tx < 1e-4 && ty < 1e-4 {
        return p00;
    }
    let p10 = edge_at(src, x0 + 1, y0, edge);
    let p01 = edge_at(src, x0, y0 + 1, edge);
    let p11 = edge_at(src, x0 + 1, y0 + 1, edge);
    core::array::from_fn(|c| {
        let top = p00[c] + (p10[c] - p00[c]) * tx;
        let bottom = p01[c] + (p11[c] - p01[c]) * tx;
        top + (bottom - top) * ty
    })
}

/// The convolution, its kernel stepping `unit` canvas pixels a cell.
fn convolve(src: &Pixmap, k: &Convolve<'_>, unit: f32, area: Area) -> Pixmap {
    let mut out = Pixmap::new(src.width, src.height);
    let w = src.width as usize;
    let [ox, oy] = k.order;
    let source = if k.preserve_alpha {
        Pixmap {
            data: src.data.iter().map(|p| unpremultiply(*p)).collect(),
            ..*src
        }
    } else {
        src.clone()
    };
    each(&mut out, area, |x, y, d| {
        let mut sum = [0.0f32; 4];
        for i in 0..oy {
            for j in 0..ox {
                let kv = k.kernel[(oy - 1 - i) * ox + (ox - 1 - j)];
                if kv == 0.0 {
                    continue;
                }
                let px = x as f32 + (j as f32 - k.target[0]) * unit;
                let py = y as f32 + (i as f32 - k.target[1]) * unit;
                let p = edge_sample(&source, px, py, k.edge);
                for c in 0..4 {
                    sum[c] += p[c] * kv;
                }
            }
        }
        if k.preserve_alpha {
            let a = src.data[y * w + x][3];
            let c = |v: f32| (v / k.divisor + k.bias).clamp(0.0, 1.0) * a;
            *d = [c(sum[0]), c(sum[1]), c(sum[2]), a];
        } else {
            let a = (sum[3] / k.divisor + k.bias).clamp(0.0, 1.0);
            let c = |v: f32| (v / k.divisor + k.bias * a).clamp(0.0, a);
            *d = [c(sum[0]), c(sum[1]), c(sum[2]), a];
        }
    });
    out
}

// --- Lighting -------------------------------------------------------------

enum Shading {
    /// `diffuseConstant`.
    Diffuse(f32),
    /// `specularConstant`, `specularExponent`.
    Specular(f32, f32),
}

struct Lighting {
    surface_scale: f32,
    /// Straight, in the primitive's space.
    color: [f32; 4],
    light: svg::LightSource,
    kind: Shading,
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 { v.map(|c| c / l) } else { v }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The surface the input's alpha makes, lit. Lengths are in document pixels
/// (`unit` canvas pixels each): the surface normal comes from the alpha one
/// document pixel on either side, and the light's place is carried there.
fn lighting(src: &Pixmap, l: &Lighting, canvas: &Canvas, area: Area) -> Pixmap {
    let mut out = Pixmap::new(src.width, src.height);
    let unit = canvas.unit;
    let (w, h) = (src.width as f32, src.height as f32);
    let alpha = |x: f32, y: f32| edge_sample(src, x, y, svg::EdgeMode::Duplicate)[3];
    let depth = canvas.ts.mean_scale() / unit;
    let place = |x: f32, y: f32, z: f32| {
        let p = canvas.ts.transform_point(Vec2::new(x, y));
        [p.x / unit, p.y / unit, z * depth]
    };
    enum Light {
        Distant([f32; 3]),
        Point([f32; 3]),
        Spot {
            at: [f32; 3],
            axis: [f32; 3],
            exponent: f32,
            cos_cone: Option<f32>,
        },
    }
    let light = match l.light {
        svg::LightSource::Distant { azimuth, elevation } => {
            let (az, el) = (azimuth.to_radians(), elevation.to_radians());
            Light::Distant([az.cos() * el.cos(), az.sin() * el.cos(), el.sin()])
        }
        svg::LightSource::Point { x, y, z } => Light::Point(place(x, y, z)),
        svg::LightSource::Spot {
            x,
            y,
            z,
            points_at_x,
            points_at_y,
            points_at_z,
            specular_exponent,
            limiting_cone_angle,
        } => {
            let at = place(x, y, z);
            let to = place(points_at_x, points_at_y, points_at_z);
            Light::Spot {
                at,
                axis: normalize([to[0] - at[0], to[1] - at[1], to[2] - at[2]]),
                exponent: specular_exponent,
                cos_cone: limiting_cone_angle.map(|a| a.to_radians().cos()),
            }
        }
    };
    let ss = l.surface_scale;
    each(&mut out, area, |x, y, d| {
        let (px, py) = (x as f32, y as f32);
        let (left, right) = (px - unit >= -1e-3, px + unit <= w - 1.0 + 1e-3);
        let (up, down) = (py - unit >= -1e-3, py + unit <= h - 1.0 + 1e-3);
        let a = |dx: f32, dy: f32| alpha(px + dx * unit, py + dy * unit);
        // A row's (column's) difference across the pixel, with the one-sided
        // difference doubled at an edge.
        let across = |dy: f32| match (left, right) {
            (true, true) => a(1.0, dy) - a(-1.0, dy),
            (false, true) => 2.0 * (a(1.0, dy) - a(0.0, dy)),
            (true, false) => 2.0 * (a(0.0, dy) - a(-1.0, dy)),
            (false, false) => 0.0,
        };
        let down_diff = |dx: f32| match (up, down) {
            (true, true) => a(dx, 1.0) - a(dx, -1.0),
            (false, true) => 2.0 * (a(dx, 1.0) - a(dx, 0.0)),
            (true, false) => 2.0 * (a(dx, 0.0) - a(dx, -1.0)),
            (false, false) => 0.0,
        };
        let (mut gx, mut wx) = (2.0 * across(0.0), 2.0);
        if up {
            gx += across(-1.0);
            wx += 1.0;
        }
        if down {
            gx += across(1.0);
            wx += 1.0;
        }
        let (mut gy, mut wy) = (2.0 * down_diff(0.0), 2.0);
        if left {
            gy += down_diff(-1.0);
            wy += 1.0;
        }
        if right {
            gy += down_diff(1.0);
            wy += 1.0;
        }
        let n = normalize([-ss * gx / wx, -ss * gy / wy, 1.0]);
        let z = ss * a(0.0, 0.0);
        let at = [(px + 0.5) / unit, (py + 0.5) / unit, z];
        let (lv, color) = match &light {
            Light::Distant(v) => (*v, [l.color[0], l.color[1], l.color[2]]),
            Light::Point(p) => (
                normalize([p[0] - at[0], p[1] - at[1], p[2] - at[2]]),
                [l.color[0], l.color[1], l.color[2]],
            ),
            Light::Spot {
                at: p,
                axis,
                exponent,
                cos_cone,
            } => {
                let lv = normalize([p[0] - at[0], p[1] - at[1], p[2] - at[2]]);
                let m = -dot(lv, *axis);
                let k = if m <= 0.0 || cos_cone.is_some_and(|c| m < c) {
                    0.0
                } else {
                    m.powf(*exponent)
                };
                (lv, [l.color[0] * k, l.color[1] * k, l.color[2] * k])
            }
        };
        *d = match l.kind {
            Shading::Diffuse(kd) => {
                let f = kd * dot(n, lv);
                [
                    (f * color[0]).clamp(0.0, 1.0),
                    (f * color[1]).clamp(0.0, 1.0),
                    (f * color[2]).clamp(0.0, 1.0),
                    1.0,
                ]
            }
            Shading::Specular(ks, exp) => {
                let hv = normalize([lv[0], lv[1], lv[2] + 1.0]);
                let nh = dot(n, hv);
                let f = if nh > 0.0 { ks * nh.powf(exp) } else { 0.0 };
                let c = color.map(|v| (f * v).clamp(0.0, 1.0));
                [c[0], c[1], c[2], c[0].max(c[1]).max(c[2])]
            }
        };
    });
    out
}

// --- Turbulence -----------------------------------------------------------

struct Turbulence {
    freq: [f32; 2],
    octaves: u32,
    seed: i32,
    /// The tile it stitches to, in user space.
    stitch: Option<svg::Rect>,
    fractal: bool,
}

const B_SIZE: usize = 0x100;
const B_MASK: i64 = 0xff;
const PERLIN_N: i64 = 0x1000;

/// The lattice the noise of one seed is drawn from.
struct Lattice {
    selector: [usize; B_SIZE + B_SIZE + 2],
    gradient: [[[f64; 2]; B_SIZE + B_SIZE + 2]; 4],
}

const RAND_M: i64 = 2_147_483_647;
const RAND_A: i64 = 16807;
const RAND_Q: i64 = 127_773;
const RAND_R: i64 = 2836;

fn random(seed: i64) -> i64 {
    let r = RAND_A * (seed % RAND_Q) - RAND_R * (seed / RAND_Q);
    if r <= 0 { r + RAND_M } else { r }
}

impl Lattice {
    fn new(seed: i32) -> Box<Lattice> {
        let mut seed = i64::from(seed);
        if seed <= 0 {
            seed = -(seed % (RAND_M - 1)) + 1;
        }
        if seed > RAND_M - 1 {
            seed = RAND_M - 1;
        }
        let mut l = Box::new(Lattice {
            selector: [0; B_SIZE + B_SIZE + 2],
            gradient: [[[0.0; 2]; B_SIZE + B_SIZE + 2]; 4],
        });
        for channel in &mut l.gradient {
            for (i, g) in channel.iter_mut().take(B_SIZE).enumerate() {
                l.selector[i] = i;
                for v in g.iter_mut() {
                    seed = random(seed);
                    *v = ((seed % (B_SIZE as i64 * 2)) - B_SIZE as i64) as f64 / B_SIZE as f64;
                }
                let s = (g[0] * g[0] + g[1] * g[1]).sqrt();
                if s > 0.0 {
                    *g = [g[0] / s, g[1] / s];
                }
            }
        }
        for i in (1..B_SIZE).rev() {
            let k = l.selector[i];
            seed = random(seed);
            let j = (seed % B_SIZE as i64) as usize;
            l.selector[i] = l.selector[j];
            l.selector[j] = k;
        }
        for i in 0..B_SIZE + 2 {
            l.selector[B_SIZE + i] = l.selector[i];
            for channel in &mut l.gradient {
                channel[B_SIZE + i] = channel[i];
            }
        }
        l
    }

    /// The noise of all four channels at `v`.
    fn noise2(&self, v: [f64; 2], stitch: Option<&Stitch>) -> [f64; 4] {
        let t = v[0] + PERLIN_N as f64;
        let mut bx0 = (t as i64) & B_MASK;
        let mut bx1 = (bx0 + 1) & B_MASK;
        let rx0 = t - (t as i64) as f64;
        let rx1 = rx0 - 1.0;
        let t = v[1] + PERLIN_N as f64;
        let mut by0 = (t as i64) & B_MASK;
        let mut by1 = (by0 + 1) & B_MASK;
        let ry0 = t - (t as i64) as f64;
        let ry1 = ry0 - 1.0;
        if let Some(s) = stitch {
            if bx0 >= s.wrap_x {
                bx0 -= s.width;
            }
            if bx1 >= s.wrap_x {
                bx1 -= s.width;
            }
            if by0 >= s.wrap_y {
                by0 -= s.height;
            }
            if by1 >= s.wrap_y {
                by1 -= s.height;
            }
        }
        let (bx0, bx1, by0, by1) = (
            (bx0 & B_MASK) as usize,
            (bx1 & B_MASK) as usize,
            (by0 & B_MASK) as usize,
            (by1 & B_MASK) as usize,
        );
        let i = self.selector[bx0];
        let j = self.selector[bx1];
        let b00 = self.selector[i + by0];
        let b10 = self.selector[j + by0];
        let b01 = self.selector[i + by1];
        let b11 = self.selector[j + by1];
        let sx = rx0 * rx0 * (3.0 - 2.0 * rx0);
        let sy = ry0 * ry0 * (3.0 - 2.0 * ry0);
        let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
        core::array::from_fn(|k| {
            let g = &self.gradient[k];
            let u = rx0 * g[b00][0] + ry0 * g[b00][1];
            let v = rx1 * g[b10][0] + ry0 * g[b10][1];
            let a = lerp(sx, u, v);
            let u = rx0 * g[b01][0] + ry1 * g[b01][1];
            let v = rx1 * g[b11][0] + ry1 * g[b11][1];
            let b = lerp(sx, u, v);
            lerp(sy, a, b)
        })
    }
}

#[derive(Clone, Copy)]
struct Stitch {
    width: i64,
    height: i64,
    wrap_x: i64,
    wrap_y: i64,
}

fn turbulence(t: &Turbulence, canvas: &Canvas, area: Area) -> Pixmap {
    let mut out = Pixmap::new(canvas.width, canvas.height);
    let Some(inv) = canvas.ts.invert() else {
        return out;
    };
    let lattice = Lattice::new(t.seed);
    let (mut fx, mut fy) = (f64::from(t.freq[0]), f64::from(t.freq[1]));
    let mut stitch = None;
    if let Some(tile) = t.stitch {
        let (tx, ty, tw, th) = (
            f64::from(tile.x),
            f64::from(tile.y),
            f64::from(tile.w),
            f64::from(tile.h),
        );
        // Frequencies that put a whole number of cells across the tile.
        let fit = |f: f64, size: f64| {
            if f == 0.0 || size <= 0.0 {
                return f;
            }
            let lo = (size * f).floor() / size;
            let hi = (size * f).ceil() / size;
            if lo > 0.0 && f / lo < hi / f { lo } else { hi }
        };
        fx = fit(fx, tw);
        fy = fit(fy, th);
        let width = (tw * fx + 0.5) as i64;
        let height = (th * fy + 0.5) as i64;
        stitch = Some(Stitch {
            width,
            height,
            wrap_x: (tx * fx + PERLIN_N as f64 + width as f64) as i64,
            wrap_y: (ty * fy + PERLIN_N as f64 + height as f64) as i64,
        });
    }
    each(&mut out, area, |x, y, d| {
        let p = inv.transform_point(Vec2::new(x as f32 + 0.5, y as f32 + 0.5));
        let mut v = [f64::from(p.x) * fx, f64::from(p.y) * fy];
        let mut sum = [0.0f64; 4];
        let mut ratio = 1.0;
        let mut s = stitch;
        for _ in 0..t.octaves {
            let n = lattice.noise2(v, s.as_ref());
            for c in 0..4 {
                sum[c] += if t.fractal { n[c] } else { n[c].abs() } / ratio;
            }
            v = [v[0] * 2.0, v[1] * 2.0];
            ratio *= 2.0;
            if let Some(s) = &mut s {
                s.width *= 2;
                s.wrap_x = 2 * s.wrap_x - PERLIN_N;
                s.height *= 2;
                s.wrap_y = 2 * s.wrap_y - PERLIN_N;
            }
        }
        let c = sum.map(|v| {
            let v = if t.fractal { (v + 1.0) / 2.0 } else { v };
            v.clamp(0.0, 1.0) as f32
        });
        *d = premultiply(c);
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transfer_curves_round_trip() {
        for i in 0..=255 {
            let v = i as f32 / 255.0;
            assert!((to_srgb(to_linear(v)) - v).abs() < 1e-3, "{v}");
            assert!((to_linear(v) - srgb_to_linear_exact(v)).abs() < 1e-4);
        }
    }

    #[test]
    fn a_window_extreme_matches_the_naive_one() {
        let line: Vec<[f32; 4]> = (0..37)
            .map(|i| {
                let v = ((i * 7919) % 31) as f32 / 31.0;
                [v, 1.0 - v, v * v, 0.5]
            })
            .collect();
        for r in [1, 2, 5, 40] {
            for dilate in [false, true] {
                let mut got = line.clone();
                extreme_line(&mut got, r, dilate, &mut Scratch::default());
                for (i, g) in got.iter().enumerate() {
                    let lo = i.saturating_sub(r);
                    let hi = (i + r).min(line.len() - 1);
                    for c in 0..4 {
                        let vals = line[lo..=hi].iter().map(|p| p[c]);
                        let want = if dilate {
                            vals.fold(f32::MIN, f32::max)
                        } else {
                            vals.fold(f32::MAX, f32::min)
                        };
                        assert_eq!(g[c], want, "r {r} at {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_box_blur_keeps_the_mass_of_a_line() {
        let mut line = vec![[0.0f32; 4]; 64];
        line[32] = [1.0; 4];
        blur_line(&mut line, &mut Vec::new(), 3.0);
        let total: f32 = line.iter().map(|p| p[3]).sum();
        assert!((total - 1.0).abs() < 1e-4, "{total}");
        // Symmetric about the source pixel.
        assert!((line[30][3] - line[34][3]).abs() < 1e-6);
    }
}
