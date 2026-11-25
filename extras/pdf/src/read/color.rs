//! Color spaces and the functions they and shadings compute colors with:
//! device gray, RGB and CMYK, the CIE-based spaces by their components,
//! indexed colors, separations and DeviceN through their tint transforms.
//! Every color ends as sRGB.

use super::document::Document;
use super::syntax::{Dict, Lexer, Object, Token};

/// A color space.
#[derive(Debug, Clone)]
pub enum Space {
    Gray,
    Rgb,
    Cmyk,
    Lab {
        range: [f32; 4],
        white: [f32; 3],
    },
    Indexed {
        base: Box<Space>,
        hival: u32,
        lookup: Vec<u8>,
    },
    /// A separation or DeviceN: `n` tints through `func` into `alt`.
    Tint {
        n: usize,
        alt: Box<Space>,
        func: Option<Function>,
        none: bool,
    },
    /// A pattern: its colors are its own, but for an uncolored tiling's,
    /// which are in the base space.
    Pattern(Option<Box<Space>>),
}

impl Space {
    /// The space `o` names, against the `ColorSpace` resources of `res`.
    pub fn parse(doc: &Document, o: &Object, res: Option<&Dict>) -> Space {
        Self::parse_at(doc, o, res, 0)
    }

    fn parse_at(doc: &Document, o: &Object, res: Option<&Dict>, depth: u32) -> Space {
        if depth > 8 {
            return Space::Rgb;
        }
        let o = doc.resolve(o);
        match &*o {
            Object::Name(n) => match n.as_str() {
                "DeviceGray" | "G" | "CalGray" => Space::Gray,
                "DeviceRGB" | "RGB" | "CalRGB" => Space::Rgb,
                "DeviceCMYK" | "CMYK" => Space::Cmyk,
                "Pattern" => Space::Pattern(None),
                "Indexed" | "I" => Space::Gray,
                other => {
                    // A resource name.
                    let named = res
                        .and_then(|r| doc.lookup(r, "ColorSpace"))
                        .and_then(|cs| cs.as_dict().and_then(|d| d.get(other)).cloned());
                    match named {
                        Some(o) => Self::parse_at(doc, &o, res, depth + 1),
                        None => Space::Rgb,
                    }
                }
            },
            Object::Array(a) => {
                let kind = a.first().and_then(Object::as_name).unwrap_or_default();
                let arg = |i: usize| a.get(i).map(|o| doc.resolve(o));
                match kind {
                    "DeviceGray" | "CalGray" | "G" => Space::Gray,
                    "DeviceRGB" | "CalRGB" | "RGB" => Space::Rgb,
                    "DeviceCMYK" | "CMYK" => Space::Cmyk,
                    "Lab" => {
                        let d = arg(1);
                        let dict = d.as_deref().and_then(Object::as_dict);
                        let nums = |key: &str, n: usize| -> Option<Vec<f32>> {
                            let v: Vec<f32> = dict?
                                .get(key)?
                                .as_array()?
                                .iter()
                                .filter_map(Object::as_f32)
                                .collect();
                            (v.len() == n).then_some(v)
                        };
                        let white = nums("WhitePoint", 3).unwrap_or(vec![0.9505, 1.0, 1.089]);
                        let range = nums("Range", 4).unwrap_or(vec![-100.0, 100.0, -100.0, 100.0]);
                        Space::Lab {
                            range: [range[0], range[1], range[2], range[3]],
                            white: [white[0], white[1], white[2]],
                        }
                    }
                    "ICCBased" => {
                        let s = arg(1);
                        let dict = s.as_deref().and_then(Object::as_dict);
                        if let Some(alt) = dict.and_then(|d| d.get("Alternate")) {
                            return Self::parse_at(doc, alt, res, depth + 1);
                        }
                        match dict.and_then(|d| d.int("N")) {
                            Some(1) => Space::Gray,
                            Some(4) => Space::Cmyk,
                            _ => Space::Rgb,
                        }
                    }
                    "Indexed" | "I" => {
                        let base = a
                            .get(1)
                            .map_or(Space::Rgb, |b| Self::parse_at(doc, b, res, depth + 1));
                        let hival = a
                            .get(2)
                            .and_then(|h| doc.num(h))
                            .unwrap_or(0.0)
                            .clamp(0.0, 255.0) as u32;
                        let lookup = match a.get(3).map(|l| doc.resolve(l)).as_deref() {
                            Some(Object::Str(s)) => s.clone(),
                            Some(Object::Stream(s)) => doc.decode(s).bytes,
                            _ => Vec::new(),
                        };
                        Space::Indexed {
                            base: Box::new(base),
                            hival,
                            lookup,
                        }
                    }
                    "Separation" | "DeviceN" => {
                        let names: Vec<String> = match arg(1).as_deref() {
                            Some(Object::Name(n)) => vec![n.as_str().to_string()],
                            Some(Object::Array(a)) => a
                                .iter()
                                .filter_map(|o| o.as_name().map(str::to_string))
                                .collect(),
                            _ => Vec::new(),
                        };
                        let alt = a
                            .get(2)
                            .map_or(Space::Gray, |b| Self::parse_at(doc, b, res, depth + 1));
                        let func = a.get(3).and_then(|f| Function::parse(doc, f));
                        Space::Tint {
                            n: names.len().max(1),
                            alt: Box::new(alt),
                            func,
                            none: names.iter().all(|n| n == "None"),
                        }
                    }
                    "Pattern" => Space::Pattern(
                        arg(1).map(|b| Box::new(Self::parse_at(doc, &b, res, depth + 1))),
                    ),
                    _ => Space::Rgb,
                }
            }
            _ => Space::Rgb,
        }
    }

    /// How many components a color of it has.
    pub fn components(&self) -> usize {
        match self {
            Space::Gray | Space::Indexed { .. } => 1,
            Space::Rgb | Space::Lab { .. } => 3,
            Space::Cmyk => 4,
            Space::Tint { n, .. } => *n,
            Space::Pattern(_) => 1,
        }
    }

    /// The color its space starts at.
    pub fn initial(&self) -> Vec<f32> {
        match self {
            Space::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            Space::Tint { n, .. } => vec![1.0; *n],
            Space::Lab { .. } => vec![0.0, 0.0, 0.0],
            other => vec![0.0; other.components()],
        }
    }

    /// The sRGB color of components `c`, and whether it paints at all (a
    /// separation named `None` does not).
    pub fn rgb(&self, c: &[f32]) -> [f32; 3] {
        let at = |i: usize| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        match self {
            Space::Gray => [at(0); 3],
            Space::Rgb => [at(0), at(1), at(2)],
            Space::Cmyk => cmyk(at(0), at(1), at(2), at(3)),
            Space::Lab { range, white } => lab(
                c.first().copied().unwrap_or(0.0),
                c.get(1).copied().unwrap_or(0.0).clamp(range[0], range[1]),
                c.get(2).copied().unwrap_or(0.0).clamp(range[2], range[3]),
                *white,
            ),
            Space::Indexed {
                base,
                hival,
                lookup,
            } => {
                let i = (c.first().copied().unwrap_or(0.0).round().max(0.0) as u32).min(*hival)
                    as usize;
                let n = base.components();
                let comps: Vec<f32> = (0..n)
                    .map(|k| f32::from(lookup.get(i * n + k).copied().unwrap_or(0)) / 255.0)
                    .collect();
                let comps = match **base {
                    // Lab's components span its ranges, not 0 to 1.
                    Space::Lab { range, .. } => vec![
                        comps[0] * 100.0,
                        range[0] + comps[1] * (range[1] - range[0]),
                        range[2] + comps[2] * (range[3] - range[2]),
                    ],
                    _ => comps,
                };
                base.rgb(&comps)
            }
            Space::Tint { alt, func, n, .. } => match func {
                Some(f) => alt.rgb(&f.eval(&c[..c.len().min(*n)])),
                // No transform: the tint as an amount of black.
                None => [1.0 - at(0); 3],
            },
            Space::Pattern(_) => [0.5; 3],
        }
    }

    /// Whether colors in it paint nothing.
    pub fn paints_nothing(&self) -> bool {
        matches!(self, Space::Tint { none: true, .. })
    }
}

fn cmyk(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    [
        (1.0 - c) * (1.0 - k),
        (1.0 - m) * (1.0 - k),
        (1.0 - y) * (1.0 - k),
    ]
}

/// CIE L*a*b* to sRGB under white point `white`.
fn lab(l: f32, a: f32, b: f32, white: [f32; 3]) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let g = |t: f32| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            108.0 / 841.0 * (t - 4.0 / 29.0)
        }
    };
    let (x, y, z) = (white[0] * g(fx), white[1] * g(fy), white[2] * g(fz));
    let r = 3.2406 * x - 1.5372 * y - 0.4986 * z;
    let gr = -0.9689 * x + 1.8758 * y + 0.0415 * z;
    let bl = 0.0557 * x - 0.2040 * y + 1.0570 * z;
    let enc = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    [enc(r), enc(gr), enc(bl)]
}

/// A PDF function: exponential, stitching, sampled or PostScript, or an
/// array of one-output functions.
#[derive(Debug, Clone)]
pub enum Function {
    Exponential {
        c0: Vec<f32>,
        c1: Vec<f32>,
        n: f32,
        domain: [f32; 2],
    },
    Stitching {
        functions: Vec<Function>,
        bounds: Vec<f32>,
        encode: Vec<f32>,
        domain: [f32; 2],
    },
    Sampled {
        size: Vec<usize>,
        encode: Vec<f32>,
        decode: Vec<f32>,
        domain: Vec<f32>,
        outputs: usize,
        samples: Vec<f32>,
    },
    PostScript {
        ops: Vec<Ps>,
        outputs: usize,
        range: Vec<f32>,
    },
    Array(Vec<Function>),
}

/// A PostScript calculator operation.
#[derive(Debug, Clone)]
pub enum Ps {
    Num(f32),
    Op(Box<str>),
    /// `{ … } if` and `{ … } { … } ifelse`.
    If(Vec<Ps>, Option<Vec<Ps>>),
}

fn floats(o: Option<&Object>) -> Vec<f32> {
    o.and_then(Object::as_array)
        .map(|a| a.iter().filter_map(Object::as_f32).collect())
        .unwrap_or_default()
}

impl Function {
    pub fn parse(doc: &Document, o: &Object) -> Option<Function> {
        Self::parse_at(doc, o, 0)
    }

    fn parse_at(doc: &Document, o: &Object, depth: u32) -> Option<Function> {
        if depth > 8 {
            return None;
        }
        let o = doc.resolve(o);
        if let Object::Array(a) = &*o {
            return Some(Function::Array(
                a.iter()
                    .filter_map(|f| Self::parse_at(doc, f, depth + 1))
                    .collect(),
            ));
        }
        let dict = o.as_dict()?;
        let domain = floats(dict.get("Domain"));
        let d2 = [
            domain.first().copied().unwrap_or(0.0),
            domain.get(1).copied().unwrap_or(1.0),
        ];
        match dict.int("FunctionType")? {
            2 => {
                let c0 = dict
                    .get("C0")
                    .map(|_| floats(dict.get("C0")))
                    .unwrap_or(vec![0.0]);
                let c1 = dict
                    .get("C1")
                    .map(|_| floats(dict.get("C1")))
                    .unwrap_or(vec![1.0]);
                Some(Function::Exponential {
                    c0,
                    c1,
                    n: dict.num("N").unwrap_or(1.0) as f32,
                    domain: d2,
                })
            }
            3 => {
                let fns = doc.lookup(dict, "Functions")?;
                let functions: Vec<Function> = fns
                    .as_array()?
                    .iter()
                    .filter_map(|f| Self::parse_at(doc, f, depth + 1))
                    .collect();
                Some(Function::Stitching {
                    functions,
                    bounds: floats(dict.get("Bounds")),
                    encode: floats(dict.get("Encode")),
                    domain: d2,
                })
            }
            0 => {
                let stream = o.as_stream()?;
                let size: Vec<usize> = floats(dict.get("Size"))
                    .iter()
                    .map(|&s| s.max(1.0) as usize)
                    .collect();
                let bps = dict.int("BitsPerSample").unwrap_or(8).clamp(1, 32) as u32;
                let range = floats(dict.get("Range"));
                let outputs = range.len() / 2;
                let bytes = doc.decode(stream).bytes;
                let count: usize = size.iter().product::<usize>() * outputs;
                let mut samples = Vec::with_capacity(count.min(1 << 20));
                let max = ((1u64 << bps) - 1) as f32;
                let mut bit = 0usize;
                for _ in 0..count.min(1 << 20) {
                    let mut v = 0u64;
                    for _ in 0..bps {
                        let byte = bytes.get(bit / 8).copied().unwrap_or(0);
                        v = v << 1 | u64::from(byte >> (7 - bit % 8) & 1);
                        bit += 1;
                    }
                    samples.push(v as f32 / max);
                }
                let mut encode = floats(dict.get("Encode"));
                if encode.is_empty() {
                    encode = size.iter().flat_map(|&s| [0.0, (s - 1) as f32]).collect();
                }
                let mut decode = floats(dict.get("Decode"));
                if decode.is_empty() {
                    decode = range.clone();
                }
                Some(Function::Sampled {
                    size,
                    encode,
                    decode,
                    domain,
                    outputs,
                    samples,
                })
            }
            4 => {
                let stream = o.as_stream()?;
                let bytes = doc.decode(stream).bytes;
                let mut lex = Lexer::new(&bytes, 0);
                // To the opening brace.
                while let Some(t) = lex.token() {
                    if t == Token::BraceStart {
                        break;
                    }
                }
                let ops = ps_block(&mut lex, 0);
                let range = floats(dict.get("Range"));
                Some(Function::PostScript {
                    ops,
                    outputs: range.len() / 2,
                    range,
                })
            }
            _ => None,
        }
    }

    /// The outputs for inputs `x`.
    pub fn eval(&self, x: &[f32]) -> Vec<f32> {
        match self {
            Function::Exponential { c0, c1, n, domain } => {
                let t = x
                    .first()
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(domain[0], domain[1]);
                let p = if *n == 1.0 { t } else { t.powf(*n) };
                c0.iter().zip(c1).map(|(a, b)| a + p * (b - a)).collect()
            }
            Function::Stitching {
                functions,
                bounds,
                encode,
                domain,
            } => {
                let t = x
                    .first()
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(domain[0], domain[1]);
                let k = bounds
                    .iter()
                    .take_while(|&&b| t >= b)
                    .count()
                    .min(functions.len().saturating_sub(1));
                let lo = if k == 0 { domain[0] } else { bounds[k - 1] };
                let hi = bounds.get(k).copied().unwrap_or(domain[1]);
                let (e0, e1) = (
                    encode.get(2 * k).copied().unwrap_or(0.0),
                    encode.get(2 * k + 1).copied().unwrap_or(1.0),
                );
                let u = if hi > lo {
                    e0 + (t - lo) / (hi - lo) * (e1 - e0)
                } else {
                    e0
                };
                functions.get(k).map_or_else(Vec::new, |f| f.eval(&[u]))
            }
            Function::Sampled {
                size,
                encode,
                decode,
                domain,
                outputs,
                samples,
            } => {
                // Linear along the first input, the others at their nearest
                // sample.
                let m = size.len();
                let mut index = 0usize;
                let mut stride = 1usize;
                let mut frac = 0.0;
                let mut step = 0usize;
                for i in 0..m {
                    let d0 = domain.get(2 * i).copied().unwrap_or(0.0);
                    let d1 = domain.get(2 * i + 1).copied().unwrap_or(1.0);
                    let xi = x.get(i).copied().unwrap_or(0.0).clamp(d0, d1);
                    let (e0, e1) = (encode[2 * i], encode[2 * i + 1]);
                    let e = if d1 > d0 {
                        e0 + (xi - d0) / (d1 - d0) * (e1 - e0)
                    } else {
                        e0
                    };
                    let e = e.clamp(0.0, (size[i] - 1) as f32);
                    let base = e.floor() as usize;
                    if i == 0 {
                        frac = e - base as f32;
                        step = if base + 1 < size[0] { stride } else { 0 };
                        index += base * stride;
                    } else {
                        index += (e.round() as usize) * stride;
                    }
                    stride *= size[i];
                }
                (0..*outputs)
                    .map(|j| {
                        let a = samples.get(index * outputs + j).copied().unwrap_or(0.0);
                        let b = samples
                            .get((index + step) * outputs + j)
                            .copied()
                            .unwrap_or(a);
                        let v = a + (b - a) * frac;
                        let (d0, d1) = (
                            decode.get(2 * j).copied().unwrap_or(0.0),
                            decode.get(2 * j + 1).copied().unwrap_or(1.0),
                        );
                        d0 + v * (d1 - d0)
                    })
                    .collect()
            }
            Function::PostScript {
                ops,
                outputs,
                range,
            } => {
                let mut stack: Vec<f32> = x.to_vec();
                ps_run(ops, &mut stack, 0);
                let n = *outputs;
                let start = stack.len().saturating_sub(n);
                let mut out: Vec<f32> = stack[start..].to_vec();
                out.resize(n, 0.0);
                for (j, v) in out.iter_mut().enumerate() {
                    if let (Some(&lo), Some(&hi)) = (range.get(2 * j), range.get(2 * j + 1)) {
                        *v = v.clamp(lo, hi);
                    }
                }
                out
            }
            Function::Array(fs) => fs.iter().flat_map(|f| f.eval(x)).collect(),
        }
    }
}

fn ps_block(lex: &mut Lexer<'_>, depth: u32) -> Vec<Ps> {
    let mut ops = Vec::new();
    let mut blocks: Vec<Vec<Ps>> = Vec::new();
    while let Some(t) = lex.token() {
        match t {
            Token::BraceEnd => break,
            Token::BraceStart if depth < 16 => blocks.push(ps_block(lex, depth + 1)),
            Token::Object(o) => {
                if let Some(v) = o.as_f32() {
                    ops.push(Ps::Num(v));
                } else if let Some(b) = o.as_bool() {
                    ops.push(Ps::Num(if b { 1.0 } else { 0.0 }));
                }
            }
            Token::Keyword(b"if") => {
                if let Some(b) = blocks.pop() {
                    ops.push(Ps::If(b, None));
                }
            }
            Token::Keyword(b"ifelse") => {
                if blocks.len() >= 2 {
                    let e = blocks.pop().unwrap();
                    let t = blocks.pop().unwrap();
                    ops.push(Ps::If(t, Some(e)));
                }
            }
            Token::Keyword(w) => ops.push(Ps::Op(String::from_utf8_lossy(w).into())),
            _ => {}
        }
    }
    ops
}

fn ps_run(ops: &[Ps], s: &mut Vec<f32>, depth: u32) {
    if depth > 16 {
        return;
    }
    for op in ops {
        if s.len() > 1000 {
            return;
        }
        match op {
            Ps::Num(v) => s.push(*v),
            Ps::If(t, e) => {
                let c = s.pop().unwrap_or(0.0) != 0.0;
                if c {
                    ps_run(t, s, depth + 1);
                } else if let Some(e) = e {
                    ps_run(e, s, depth + 1);
                }
            }
            Ps::Op(name) => {
                let mut pop = || s.pop().unwrap_or(0.0);
                let b2 = |v: bool| if v { 1.0 } else { 0.0 };
                let r = match &**name {
                    "add" => {
                        let b = pop();
                        let a = pop();
                        Some(a + b)
                    }
                    "sub" => {
                        let b = pop();
                        let a = pop();
                        Some(a - b)
                    }
                    "mul" => {
                        let b = pop();
                        let a = pop();
                        Some(a * b)
                    }
                    "div" => {
                        let b = pop();
                        let a = pop();
                        Some(if b != 0.0 { a / b } else { 0.0 })
                    }
                    "idiv" => {
                        let b = pop() as i64;
                        let a = pop() as i64;
                        Some(if b != 0 { (a / b) as f32 } else { 0.0 })
                    }
                    "mod" => {
                        let b = pop() as i64;
                        let a = pop() as i64;
                        Some(if b != 0 { (a % b) as f32 } else { 0.0 })
                    }
                    "neg" => Some(-pop()),
                    "abs" => Some(pop().abs()),
                    "ceiling" => Some(pop().ceil()),
                    "floor" => Some(pop().floor()),
                    "round" => Some((pop() + 0.5).floor()),
                    "truncate" | "cvi" => Some(pop().trunc()),
                    "cvr" => Some(pop()),
                    "sqrt" => Some(pop().max(0.0).sqrt()),
                    "sin" => Some(pop().to_radians().sin()),
                    "cos" => Some(pop().to_radians().cos()),
                    "atan" => {
                        let b = pop();
                        let a = pop();
                        let d = a.atan2(b).to_degrees();
                        Some(if d < 0.0 { d + 360.0 } else { d })
                    }
                    "exp" => {
                        let b = pop();
                        let a = pop();
                        Some(a.powf(b))
                    }
                    "ln" => Some(pop().max(f32::MIN_POSITIVE).ln()),
                    "log" => Some(pop().max(f32::MIN_POSITIVE).log10()),
                    "eq" => {
                        let b = pop();
                        let a = pop();
                        Some(b2(a == b))
                    }
                    "ne" => {
                        let b = pop();
                        let a = pop();
                        Some(b2(a != b))
                    }
                    "gt" => {
                        let b = pop();
                        let a = pop();
                        Some(b2(a > b))
                    }
                    "ge" => {
                        let b = pop();
                        let a = pop();
                        Some(b2(a >= b))
                    }
                    "lt" => {
                        let b = pop();
                        let a = pop();
                        Some(b2(a < b))
                    }
                    "le" => {
                        let b = pop();
                        let a = pop();
                        Some(b2(a <= b))
                    }
                    "and" => {
                        let b = pop() as i64;
                        let a = pop() as i64;
                        Some((a & b) as f32)
                    }
                    "or" => {
                        let b = pop() as i64;
                        let a = pop() as i64;
                        Some((a | b) as f32)
                    }
                    "xor" => {
                        let b = pop() as i64;
                        let a = pop() as i64;
                        Some((a ^ b) as f32)
                    }
                    "not" => {
                        let a = pop();
                        Some(if a == 0.0 {
                            1.0
                        } else if a == 1.0 {
                            0.0
                        } else {
                            !(a as i64) as f32
                        })
                    }
                    "bitshift" => {
                        let b = pop() as i64;
                        let a = pop() as i64;
                        Some(if b >= 0 {
                            (a << b.min(31)) as f32
                        } else {
                            (a >> (-b).min(31)) as f32
                        })
                    }
                    "true" => Some(1.0),
                    "false" => Some(0.0),
                    "pop" => {
                        pop();
                        None
                    }
                    "dup" => {
                        let a = pop();
                        s.push(a);
                        Some(a)
                    }
                    "exch" => {
                        let b = pop();
                        let a = pop();
                        s.push(b);
                        Some(a)
                    }
                    "copy" => {
                        let n = (pop().max(0.0) as usize).min(s.len());
                        let start = s.len() - n;
                        s.extend_from_within(start..);
                        None
                    }
                    "index" => {
                        let n = pop().max(0.0) as usize;
                        let v = s.len().checked_sub(n + 1).map_or(0.0, |i| s[i]);
                        Some(v)
                    }
                    "roll" => {
                        let j = pop() as i64;
                        let n = (pop().max(0.0) as usize).min(s.len());
                        if n > 0 {
                            let start = s.len() - n;
                            let k = j.rem_euclid(n as i64) as usize;
                            s[start..].rotate_right(k);
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(v) = r {
                    s.push(v);
                }
            }
        }
    }
}

/// Linear light back to sRGB.
pub fn to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB to the linear light the renderer blends in.
pub fn to_linear(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_postscript_function_computes() {
        let mut lex = Lexer::new(b"{ dup 0.5 gt { 1 exch sub } if 2 mul }", 1);
        let ops = ps_block(&mut lex, 0);
        let f = Function::PostScript {
            ops,
            outputs: 1,
            range: vec![0.0, 10.0],
        };
        assert_eq!(f.eval(&[0.25]), vec![0.5]);
        assert_eq!(f.eval(&[0.75]), vec![0.5]);
    }

    #[test]
    fn an_exponential_and_a_stitching_function_compute() {
        let a = Function::Exponential {
            c0: vec![0.0],
            c1: vec![1.0],
            n: 1.0,
            domain: [0.0, 1.0],
        };
        let b = Function::Exponential {
            c0: vec![1.0],
            c1: vec![0.0],
            n: 1.0,
            domain: [0.0, 1.0],
        };
        let s = Function::Stitching {
            functions: vec![a, b],
            bounds: vec![0.5],
            encode: vec![0.0, 1.0, 0.0, 1.0],
            domain: [0.0, 1.0],
        };
        assert_eq!(s.eval(&[0.25]), vec![0.5]);
        assert_eq!(s.eval(&[0.75]), vec![0.5]);
    }

    #[test]
    fn spaces_convert_to_rgb() {
        assert_eq!(Space::Cmyk.rgb(&[0.0, 1.0, 1.0, 0.0]), [1.0, 0.0, 0.0]);
        let indexed = Space::Indexed {
            base: Box::new(Space::Rgb),
            hival: 1,
            lookup: vec![0, 0, 0, 255, 0, 255],
        };
        assert_eq!(indexed.rgb(&[1.0]), [1.0, 0.0, 1.0]);
        let white = lab(100.0, 0.0, 0.0, [0.9505, 1.0, 1.089]);
        assert!(white.iter().all(|&v| v > 0.99));
    }
}
