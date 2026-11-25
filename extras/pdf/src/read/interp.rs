//! A page's content run: its graphics state, paths, text, forms, images
//! and annotations' appearances, turned into marks in page space — points
//! from the crop box's top-left, `y` down, the page's rotation applied —
//! and the glyphs its text is made of.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use viso::render::{DashPattern, LineCap, LineJoin, PathCmd, Point, Rect, Rgba, Stroke};

use super::color::{Function, Space, to_linear, to_srgb};
use super::document::{Document, PageNode};
use super::filter::{self, Decoded};
use super::font::{Font, Kind};
use super::image::{self, PageImage};
use super::syntax::{Dict, Lexer, Object, Ref, Stream, Token};
use super::text::Glyph;

/// What a page draws, in paint order.
///
/// Each mark shows within its `clip`, the box of the page its clipping
/// paths leave: `None` for a mark the clip leaves whole. A mark the clip
/// hides is not read at all.
#[derive(Debug, Clone)]
pub enum Mark {
    /// A path filled; `text` for glyphs, which may share one path.
    Fill {
        path: Vec<PathCmd>,
        color: Rgba,
        text: bool,
        clip: Option<Rect>,
    },
    /// A path stroked, its width in page space.
    Stroke {
        path: Vec<PathCmd>,
        stroke: Stroke,
        clip: Option<Rect>,
    },
    /// An image: `transform` maps the unit square onto the page, `(0, 1)`
    /// its top-left corner.
    Image {
        image: Arc<PageImage>,
        transform: [f32; 6],
        alpha: f32,
        clip: Option<Rect>,
    },
}

impl Mark {
    /// The box of the page it covers, its clip aside.
    fn bounds(&self) -> [f32; 4] {
        match self {
            Mark::Fill { path, .. } => cmd_bounds(path),
            Mark::Stroke { path, stroke, .. } => {
                let b = cmd_bounds(path);
                let h = stroke.width / 2.0 * stroke.miter_limit.max(1.0);
                [b[0] - h, b[1] - h, b[2] + h, b[3] + h]
            }
            Mark::Image { transform: m, .. } => {
                let mut b = [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ];
                for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                    let p = apply(m, u, v);
                    b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
                }
                b
            }
        }
    }

    fn clip(&self) -> Option<Rect> {
        match self {
            Mark::Fill { clip, .. } | Mark::Stroke { clip, .. } | Mark::Image { clip, .. } => *clip,
        }
    }

    fn clip_mut(&mut self) -> &mut Option<Rect> {
        match self {
            Mark::Fill { clip, .. } | Mark::Stroke { clip, .. } | Mark::Image { clip, .. } => clip,
        }
    }
}

/// An affine matrix `[a b c d e f]`: `x' = a x + c y + e`, `y' = b x + d y + f`.
pub type M = [f32; 6];

pub const IDENTITY: M = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `a`, then `b`.
pub fn mul(a: &M, b: &M) -> M {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

#[inline]
pub fn apply(m: &M, x: f32, y: f32) -> Point {
    Point::new(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// The page's user space onto page space: the crop box's top-left at the
/// origin, `y` down, turned by `rotate`.
pub fn page_matrix(page: &PageNode) -> (M, [f32; 2]) {
    let [x0, y0, x1, y1] = page.crop;
    let (w, h) = (x1 - x0, y1 - y0);
    match page.rotate {
        90 => ([0.0, 1.0, 1.0, 0.0, -y0, -x0], [h, w]),
        180 => ([-1.0, 0.0, 0.0, 1.0, x1, -y0], [w, h]),
        270 => ([0.0, -1.0, -1.0, 0.0, y1, x1], [h, w]),
        _ => ([1.0, 0.0, 0.0, -1.0, -x0, y1], [w, h]),
    }
}

/// A color as a space and its components.
#[derive(Debug, Clone)]
struct Paint {
    space: Arc<Space>,
    comps: Vec<f32>,
    /// A pattern's stand-in color, sRGB.
    pattern: Option<[f32; 3]>,
}

impl Paint {
    fn device(space: Space) -> Paint {
        let comps = space.initial();
        Paint {
            space: Arc::new(space),
            comps,
            pattern: None,
        }
    }

    fn rgb(&self) -> [f32; 3] {
        self.pattern.unwrap_or_else(|| self.space.rgb(&self.comps))
    }
}

#[derive(Debug, Clone)]
struct State {
    ctm: M,
    fill: Paint,
    stroke: Paint,
    fill_alpha: f32,
    stroke_alpha: f32,
    line_width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Option<(Vec<f32>, f32)>,
    font: Option<Arc<Font>>,
    size: f32,
    char_spacing: f32,
    word_spacing: f32,
    scale: f32,
    leading: f32,
    rise: f32,
    mode: u8,
    /// The last clip path set, in page space.
    clip: Option<Arc<Vec<PathCmd>>>,
    /// The box every clip path set leaves, in page space.
    clip_box: Option<[f32; 4]>,
}

/// How deep forms, glyph procedures and annotations may nest.
const MAX_DEPTH: u32 = 12;
/// The most operators a page runs.
const MAX_OPS: usize = 4_000_000;

/// The widest a run of glyphs merged into one path grows, in points: a
/// path's coverage is masked whole, and a run this wide keeps its mask
/// sharp at the deepest zoom a viewer gives.
const TEXT_RUN_MAX: f32 = 64.0;

pub struct Interp<'a> {
    doc: &'a Document,
    pub marks: Vec<Mark>,
    pub glyphs: Vec<Glyph>,
    st: State,
    /// The state a page starts in.
    initial: State,
    stack: Vec<State>,
    path: Vec<PathCmd>,
    start: Point,
    current: Point,
    /// A clip set by `W` that applies when the path is ended.
    pending_clip: bool,
    tm: M,
    tlm: M,
    /// The resources in scope.
    res: Vec<Option<Arc<Object>>>,
    depth: u32,
    /// The forms running, against cycles.
    running: HashSet<u32>,
    /// A Type 3 glyph's procedure with `d1`: its colors are the text's.
    uncolored: bool,
    /// Marked content nesting, and how deep hidden content begins.
    marked: u32,
    hidden_from: Option<u32>,
    /// Each open marked-content sequence's identifier, with the form whose
    /// stream it is in (`None` for the page's), where it has one.
    mcids: Vec<Option<(Option<u32>, u32)>>,
    /// The form whose content runs, `None` for the page's.
    stream: Option<u32>,
    /// Whether the content running is outside the page's structure: an
    /// annotation's appearance.
    unstructured: bool,
    off: Arc<HashSet<u32>>,
    ops: usize,
    /// The bounds of the glyphs the last mark fills, while it is text.
    text_run: [f32; 4],
    /// The stand-in colors of the colored tilings met, by object.
    tilings: HashMap<u32, [f32; 3]>,
    /// The box of the page there is to paint, in page space.
    area: [f32; 4],
}

impl<'a> Interp<'a> {
    pub fn new(doc: &'a Document, base: M, area: [f32; 4], off: Arc<HashSet<u32>>) -> Self {
        let initial = State {
            ctm: base,
            fill: Paint::device(Space::Gray),
            stroke: Paint::device(Space::Gray),
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: None,
            font: None,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: 0,
            clip: None,
            clip_box: None,
        };
        Interp {
            doc,
            marks: Vec::new(),
            glyphs: Vec::new(),
            st: initial.clone(),
            initial,
            stack: Vec::new(),
            path: Vec::new(),
            start: Point::new(0.0, 0.0),
            current: Point::new(0.0, 0.0),
            pending_clip: false,
            tm: IDENTITY,
            tlm: IDENTITY,
            res: Vec::new(),
            depth: 0,
            running: HashSet::new(),
            uncolored: false,
            marked: 0,
            hidden_from: None,
            mcids: Vec::new(),
            stream: None,
            unstructured: false,
            off,
            ops: 0,
            text_run: [0.0; 4],
            tilings: HashMap::new(),
            area,
        }
    }

    /// Run the content `data` with resources `res`.
    pub fn run(&mut self, data: &[u8], res: Option<Arc<Object>>) {
        self.res.push(res);
        let mut lex = Lexer::new(data, 0);
        let mut args: Vec<Object> = Vec::with_capacity(8);
        while let Some(token) = lex.token() {
            match token {
                Token::Object(o) => args.push(o),
                Token::ArrayStart => args.push(Object::Array(content_array(&mut lex, 0))),
                Token::DictStart => args.push(Object::Dict(lex.dict_body(0).unwrap_or_default())),
                Token::Keyword(b"BI") => {
                    self.inline_image(&mut lex);
                    args.clear();
                }
                Token::Keyword(op) => {
                    self.ops += 1;
                    if self.ops > MAX_OPS {
                        break;
                    }
                    self.op(op, &args);
                    args.clear();
                }
                _ => {}
            }
            if args.len() > 64 {
                args.clear();
            }
        }
        self.res.pop();
    }

    /// The resource dictionary in scope.
    fn resources(&self) -> Option<&Dict> {
        self.res
            .iter()
            .rev()
            .find_map(|r| r.as_deref())
            .and_then(Object::as_dict)
    }

    /// Resource `name` of category `kind`.
    fn resource(&self, kind: &str, name: &str) -> Option<Object> {
        for r in self
            .res
            .iter()
            .rev()
            .filter_map(|r| r.as_deref())
            .filter_map(Object::as_dict)
        {
            if let Some(cat) = self.doc.lookup(r, kind)
                && let Some(o) = cat.as_dict().and_then(|d| d.get(name))
            {
                return Some(o.clone());
            }
        }
        None
    }

    fn hidden(&self) -> bool {
        self.hidden_from.is_some()
    }

    fn op(&mut self, op: &[u8], a: &[Object]) {
        let f = |i: usize| a.get(i).and_then(Object::as_f32).unwrap_or(0.0);
        // Hidden optional content draws nothing but still nests.
        match op {
            b"BMC" | b"BDC" => {
                self.marked += 1;
                let mcid = match a.get(1) {
                    Some(Object::Name(n)) => self.resource("Properties", n.as_str()),
                    Some(o) => Some(o.clone()),
                    None => None,
                }
                .and_then(|p| self.doc.resolve(&p).as_dict()?.int("MCID"))
                .and_then(|m| u32::try_from(m).ok());
                self.mcids.push(mcid.map(|m| (self.stream, m)));
                if self.hidden_from.is_none()
                    && op == b"BDC"
                    && a.first().and_then(Object::as_name) == Some("OC")
                {
                    let group = match a.get(1) {
                        Some(Object::Name(n)) => self.resource("Properties", n.as_str()),
                        Some(o) => Some(o.clone()),
                        None => None,
                    };
                    if group.is_some_and(|g| self.is_off(&g)) {
                        self.hidden_from = Some(self.marked);
                    }
                }
                return;
            }
            b"EMC" => {
                if self.hidden_from == Some(self.marked) {
                    self.hidden_from = None;
                }
                self.mcids.pop();
                self.marked = self.marked.saturating_sub(1);
                return;
            }
            _ => {}
        }
        match op {
            b"q" => {
                if self.stack.len() < 256 {
                    self.stack.push(self.st.clone());
                }
            }
            b"Q" => {
                if let Some(s) = self.stack.pop() {
                    self.st = s;
                }
            }
            b"cm" if a.len() >= 6 => {
                let m = [f(0), f(1), f(2), f(3), f(4), f(5)];
                self.st.ctm = mul(&m, &self.st.ctm);
            }
            b"w" => self.st.line_width = f(0),
            b"J" => self.st.cap = cap(f(0) as i32),
            b"j" => self.st.join = join(f(0) as i32),
            b"M" => self.st.miter = f(0),
            b"d" => {
                let dash: Vec<f32> = a
                    .first()
                    .and_then(Object::as_array)
                    .map(|d| d.iter().filter_map(Object::as_f32).collect())
                    .unwrap_or_default();
                self.st.dash =
                    (!dash.is_empty() && dash.iter().any(|&d| d > 0.0)).then(|| (dash, f(1)));
            }
            b"gs" => {
                if let Some(Object::Name(n)) = a.first()
                    && let Some(gs) = self.resource("ExtGState", n.as_str())
                {
                    self.ext_gstate(&gs);
                }
            }
            // Paths.
            b"m" => {
                let p = apply(&self.st.ctm, f(0), f(1));
                self.path.push(PathCmd::MoveTo(p));
                self.start = p;
                self.current = p;
            }
            b"l" => {
                let p = apply(&self.st.ctm, f(0), f(1));
                self.ensure_start();
                self.path.push(PathCmd::LineTo(p));
                self.current = p;
            }
            b"c" => {
                let m = &self.st.ctm;
                let (p1, p2, p3) = (
                    apply(m, f(0), f(1)),
                    apply(m, f(2), f(3)),
                    apply(m, f(4), f(5)),
                );
                self.ensure_start();
                self.path.push(PathCmd::CubicTo(p1, p2, p3));
                self.current = p3;
            }
            b"v" => {
                let m = &self.st.ctm;
                let (p2, p3) = (apply(m, f(0), f(1)), apply(m, f(2), f(3)));
                let p1 = self.current;
                self.ensure_start();
                self.path.push(PathCmd::CubicTo(p1, p2, p3));
                self.current = p3;
            }
            b"y" => {
                let m = &self.st.ctm;
                let (p1, p3) = (apply(m, f(0), f(1)), apply(m, f(2), f(3)));
                self.ensure_start();
                self.path.push(PathCmd::CubicTo(p1, p3, p3));
                self.current = p3;
            }
            b"h" => {
                if !self.path.is_empty() {
                    self.path.push(PathCmd::Close);
                    self.current = self.start;
                }
            }
            b"re" => {
                let m = &self.st.ctm;
                let (x, y, w, h) = (f(0), f(1), f(2), f(3));
                let p0 = apply(m, x, y);
                self.path.push(PathCmd::MoveTo(p0));
                self.path.push(PathCmd::LineTo(apply(m, x + w, y)));
                self.path.push(PathCmd::LineTo(apply(m, x + w, y + h)));
                self.path.push(PathCmd::LineTo(apply(m, x, y + h)));
                self.path.push(PathCmd::Close);
                self.start = p0;
                self.current = p0;
            }
            b"S" => self.paint(false, true, false),
            b"s" => self.paint(false, true, true),
            b"f" | b"F" | b"f*" => self.paint(true, false, false),
            b"B" | b"B*" => self.paint(true, true, false),
            b"b" | b"b*" => self.paint(true, true, true),
            b"n" => self.end_path(),
            b"W" | b"W*" => self.pending_clip = true,
            // Colors.
            b"CS" | b"cs" => {
                if let Some(o) = a.first() {
                    let space = Space::parse(self.doc, o, self.resources());
                    if !self.uncolored {
                        let p = Paint::device(space);
                        if op == b"CS" {
                            self.st.stroke = p;
                        } else {
                            self.st.fill = p;
                        }
                    }
                }
            }
            b"SC" | b"SCN" | b"sc" | b"scn" => {
                if self.uncolored {
                    return;
                }
                let stroke = op[0] == b'S';
                let comps: Vec<f32> = a.iter().filter_map(Object::as_f32).collect();
                let pattern = match a.last() {
                    Some(Object::Name(n)) => {
                        let space = Arc::clone(if stroke {
                            &self.st.stroke.space
                        } else {
                            &self.st.fill.space
                        });
                        let base = match &*space {
                            Space::Pattern(Some(base)) => Some(&**base),
                            _ => None,
                        };
                        Some(self.pattern_color(n.as_str(), base, &comps))
                    }
                    _ => None,
                };
                let paint = if stroke {
                    &mut self.st.stroke
                } else {
                    &mut self.st.fill
                };
                if pattern.is_some() {
                    paint.pattern = pattern;
                } else {
                    paint.pattern = None;
                    paint.comps = comps;
                }
            }
            b"G" | b"g" => self.set_device(op == b"G", Space::Gray, a),
            b"RG" | b"rg" => self.set_device(op == b"RG", Space::Rgb, a),
            b"K" | b"k" => self.set_device(op == b"K", Space::Cmyk, a),
            // Text.
            b"BT" => {
                self.tm = IDENTITY;
                self.tlm = IDENTITY;
            }
            b"ET" => {}
            b"Tc" => self.st.char_spacing = f(0),
            b"Tw" => self.st.word_spacing = f(0),
            b"Tz" => self.st.scale = f(0) / 100.0,
            b"TL" => self.st.leading = f(0),
            b"Ts" => self.st.rise = f(0),
            b"Tr" => self.st.mode = f(0).clamp(0.0, 7.0) as u8,
            b"Tf" => {
                self.st.size = f(1);
                if let Some(Object::Name(n)) = a.first() {
                    self.st.font = self
                        .resource("Font", n.as_str())
                        .and_then(|o| self.font(&o));
                }
            }
            b"Td" => self.next_line(f(0), f(1)),
            b"TD" => {
                self.st.leading = -f(1);
                self.next_line(f(0), f(1));
            }
            b"Tm" if a.len() >= 6 => {
                self.tm = [f(0), f(1), f(2), f(3), f(4), f(5)];
                self.tlm = self.tm;
            }
            b"T*" => self.next_line(0.0, -self.st.leading),
            b"Tj" => {
                if let Some(s) = a.first().and_then(Object::as_str) {
                    self.show(s);
                }
            }
            b"'" => {
                self.next_line(0.0, -self.st.leading);
                if let Some(s) = a.first().and_then(Object::as_str) {
                    self.show(s);
                }
            }
            b"\"" => {
                self.st.word_spacing = f(0);
                self.st.char_spacing = f(1);
                self.next_line(0.0, -self.st.leading);
                if let Some(s) = a.get(2).and_then(Object::as_str) {
                    self.show(s);
                }
            }
            b"TJ" => {
                if let Some(items) = a.first().and_then(Object::as_array) {
                    for item in items {
                        match item {
                            Object::Str(s) => self.show(s),
                            o => {
                                if let Some(n) = o.as_f32() {
                                    let shift = -n / 1000.0 * self.st.size;
                                    let vertical =
                                        self.st.font.as_ref().is_some_and(|f| f.vertical);
                                    if vertical {
                                        self.tm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, shift], &self.tm);
                                    } else {
                                        self.tm = mul(
                                            &[1.0, 0.0, 0.0, 1.0, shift * self.st.scale, 0.0],
                                            &self.tm,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            b"d1" => self.uncolored = true,
            b"d0" => {}
            // External objects.
            b"Do" => {
                if let Some(Object::Name(n)) = a.first()
                    && let Some(x) = self.resource("XObject", n.as_str())
                {
                    self.xobject(&x);
                }
            }
            b"sh" => {
                if let Some(Object::Name(n)) = a.first()
                    && let Some(sh) = self.resource("Shading", n.as_str())
                {
                    self.shading(&sh);
                }
            }
            _ => {}
        }
    }

    fn ensure_start(&mut self) {
        if self.path.is_empty() {
            self.path.push(PathCmd::MoveTo(self.current));
            self.start = self.current;
        }
    }

    fn set_device(&mut self, stroke: bool, space: Space, a: &[Object]) {
        if self.uncolored {
            return;
        }
        let comps: Vec<f32> = a.iter().filter_map(Object::as_f32).collect();
        let p = Paint {
            space: Arc::new(space),
            comps,
            pattern: None,
        };
        if stroke {
            self.st.stroke = p;
        } else {
            self.st.fill = p;
        }
    }

    fn color(&self, paint: &Paint, alpha: f32) -> Rgba {
        let [r, g, b] = paint.rgb();
        Rgba::new(
            to_linear(r),
            to_linear(g),
            to_linear(b),
            alpha.clamp(0.0, 1.0),
        )
    }

    /// Whether optional content group (or membership dictionary) `g` is
    /// off.
    fn is_off(&self, g: &Object) -> bool {
        let r = g.as_ref();
        if let Some(r) = r
            && self.off.contains(&r.num)
        {
            return true;
        }
        let v = self.doc.resolve(g);
        let Some(d) = v.as_dict() else { return false };
        if d.name("Type") == Some("OCMD") {
            let groups: Vec<Object> = match self.doc.lookup(d, "OCGs").as_deref() {
                Some(Object::Array(a)) => a.clone(),
                Some(o) => vec![o.clone()],
                None => return false,
            };
            let off: Vec<bool> = groups
                .iter()
                .map(|g| g.as_ref().is_some_and(|r| self.off.contains(&r.num)))
                .collect();
            return match d.name("P").unwrap_or("AnyOn") {
                "AllOn" => off.iter().any(|&o| o),
                "AnyOff" => off.iter().any(|&o| o),
                "AllOff" => off.iter().all(|&o| o),
                _ => off.iter().all(|&o| o),
            };
        }
        false
    }

    fn ext_gstate(&mut self, gs: &Object) {
        let v = self.doc.resolve(gs);
        let Some(d) = v.as_dict() else { return };
        for (k, o) in d.iter() {
            let o = self.doc.resolve(o);
            match k {
                "LW" => self.st.line_width = o.as_f32().unwrap_or(self.st.line_width),
                "LC" => self.st.cap = cap(o.as_i64().unwrap_or(0) as i32),
                "LJ" => self.st.join = join(o.as_i64().unwrap_or(0) as i32),
                "ML" => self.st.miter = o.as_f32().unwrap_or(10.0),
                "CA" => self.st.stroke_alpha = o.as_f32().unwrap_or(1.0),
                "ca" => self.st.fill_alpha = o.as_f32().unwrap_or(1.0),
                "D" => {
                    if let Some(a) = o.as_array()
                        && let (Some(dash), Some(phase)) = (
                            a.first().and_then(Object::as_array),
                            a.get(1).and_then(Object::as_f32),
                        )
                    {
                        let dash: Vec<f32> = dash.iter().filter_map(Object::as_f32).collect();
                        self.st.dash = (!dash.is_empty()).then_some((dash, phase));
                    }
                }
                "Font" => {
                    if let Some(a) = o.as_array()
                        && let (Some(font), Some(size)) =
                            (a.first(), a.get(1).and_then(Object::as_f32))
                    {
                        self.st.font = self.font(font);
                        self.st.size = size;
                    }
                }
                _ => {}
            }
        }
    }

    /// The font `o` names, loaded once per document.
    fn font(&self, o: &Object) -> Option<Arc<Font>> {
        let r = o.as_ref();
        if let Some(r) = r
            && let Some(f) = self.doc.cache.fonts.lock().unwrap().get(&r.num)
        {
            return Some(Arc::clone(f));
        }
        let v = self.doc.resolve(o);
        let dict = v.as_dict()?;
        let font = Arc::new(Font::load(self.doc, dict, &self.doc.substitutes));
        if let Some(r) = r {
            self.doc
                .cache
                .fonts
                .lock()
                .unwrap()
                .insert(r.num, Arc::clone(&font));
        }
        Some(font)
    }

    /// A pattern's stand-in color: a shading's middle; an uncolored
    /// tiling's color `comps` in the `base` space; a colored tiling's tile,
    /// its fills averaged by the area they cover.
    fn pattern_color(&mut self, name: &str, base: Option<&Space>, comps: &[f32]) -> [f32; 3] {
        let Some(p) = self.resource("Pattern", name) else {
            return [0.5; 3];
        };
        let key = match &p {
            Object::Ref(r) => Some(r.num),
            _ => None,
        };
        if let Some(rgb) = key.and_then(|k| self.tilings.get(&k)) {
            return *rgb;
        }
        let v = self.doc.resolve(&p);
        let (dict, data) = match &*v {
            Object::Dict(d) => (d, None),
            Object::Stream(s) => (&s.dict, Some(s)),
            _ => return [0.5; 3],
        };
        if dict.int("PatternType") == Some(2) {
            return dict
                .get("Shading")
                .and_then(|sh| self.shading_color(sh))
                .unwrap_or([0.5; 3]);
        }
        if dict.int("PaintType") == Some(2) {
            return match base {
                Some(base) => base.rgb(comps),
                None => [0.5; 3],
            };
        }
        let Some(stream) = data else {
            return [0.5; 3];
        };
        let rgb = self.tile_color(stream).unwrap_or([0.5; 3]);
        if let Some(k) = key {
            self.tilings.insert(k, rgb);
        }
        rgb
    }

    /// The average color of a colored tiling's tile, by the area its marks
    /// cover; `None` when it paints nothing.
    fn tile_color(&self, stream: &Stream) -> Option<[f32; 3]> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let dict = &stream.dict;
        let data = self.doc.decode(stream).bytes;
        let res = dict
            .get("Resources")
            .map(|r| Arc::new(self.doc.resolve(r).clone()));
        let bbox = rect_of(self.doc, dict.get("BBox"));
        let mut tile = Interp::new(
            self.doc,
            IDENTITY,
            bbox.unwrap_or([0.0; 4]),
            Arc::clone(&self.off),
        );
        tile.depth = self.depth + 1;
        tile.form(&data, IDENTITY, bbox, res);
        let mut sum = [0.0f32; 3];
        let mut total = 0.0f32;
        for mark in &tile.marks {
            let b = mark.bounds();
            let b = match mark.clip() {
                Some(c) => [
                    b[0].max(c.x),
                    b[1].max(c.y),
                    b[2].min(c.x + c.w),
                    b[3].min(c.y + c.h),
                ],
                None => b,
            };
            let area = (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
            let (color, weight) = match mark {
                Mark::Fill { color, .. } => (*color, area),
                // A line covers about its width along its box.
                Mark::Stroke { stroke, .. } => (
                    stroke.color,
                    (stroke.width * ((b[2] - b[0]) + (b[3] - b[1]))).min(area),
                ),
                Mark::Image { .. } => continue,
            };
            let w = weight * color.a;
            sum[0] += color.r * w;
            sum[1] += color.g * w;
            sum[2] += color.b * w;
            total += w;
        }
        (total > 0.0).then(|| sum.map(|c| to_srgb(c / total)))
    }

    /// The color in the middle of shading `sh`.
    fn shading_color(&self, sh: &Object) -> Option<[f32; 3]> {
        let v = self.doc.resolve(sh);
        let d = v.as_dict()?;
        let space = Space::parse(self.doc, d.get("ColorSpace")?, self.resources());
        let func = d.get("Function").and_then(|f| Function::parse(self.doc, f));
        let domain: Vec<f32> = d
            .get("Domain")
            .and_then(Object::as_array)
            .map(|a| a.iter().filter_map(Object::as_f32).collect())
            .unwrap_or_default();
        let mid = |i: usize| {
            (domain.get(2 * i).copied().unwrap_or(0.0)
                + domain.get(2 * i + 1).copied().unwrap_or(1.0))
                / 2.0
        };
        let comps = match (func, d.int("ShadingType")) {
            (Some(f), Some(1)) => f.eval(&[mid(0), mid(1)]),
            (Some(f), _) => f.eval(&[mid(0)]),
            (None, _) => d
                .get("Background")
                .and_then(Object::as_array)
                .map(|a| a.iter().filter_map(Object::as_f32).collect())?,
        };
        Some(space.rgb(&comps))
    }

    fn shading(&mut self, sh: &Object) {
        if self.hidden() {
            return;
        }
        let Some(rgb) = self.shading_color(sh) else {
            return;
        };
        // The clip path, or else everything there is to paint.
        let path = match &self.st.clip {
            Some(clip) => (**clip).clone(),
            None => {
                let [x0, y0, x1, y1] = self.st.clip_box.unwrap_or(self.area);
                vec![
                    PathCmd::MoveTo(Point::new(x0, y0)),
                    PathCmd::LineTo(Point::new(x1, y0)),
                    PathCmd::LineTo(Point::new(x1, y1)),
                    PathCmd::LineTo(Point::new(x0, y1)),
                    PathCmd::Close,
                ]
            }
        };
        let [r, g, b] = rgb;
        let color = Rgba::new(to_linear(r), to_linear(g), to_linear(b), self.st.fill_alpha);
        self.emit(Mark::Fill {
            path,
            color,
            text: false,
            clip: None,
        });
    }

    fn end_path(&mut self) {
        if self.pending_clip {
            let b = cmd_bounds(&self.path);
            self.clip_to(b);
            self.st.clip = Some(Arc::new(self.path.clone()));
            self.pending_clip = false;
        }
        self.path.clear();
    }

    /// Narrow the clip to the box `b` of the page.
    fn clip_to(&mut self, b: [f32; 4]) {
        let b = match self.st.clip_box {
            Some(c) => [
                c[0].max(b[0]),
                c[1].max(b[1]),
                c[2].min(b[2]),
                c[3].min(b[3]),
            ],
            None => b,
        };
        self.st.clip_box = Some(b);
    }

    /// How the clip takes a mark over the box `b`: `None` hides it, the
    /// clip it shows within otherwise.
    fn clip_of(&self, b: [f32; 4]) -> Option<Option<Rect>> {
        let Some(c) = self.st.clip_box else {
            return Some(None);
        };
        if c[2] <= c[0]
            || c[3] <= c[1]
            || b[0] >= c[2]
            || b[2] <= c[0]
            || b[1] >= c[3]
            || b[3] <= c[1]
        {
            return None;
        }
        // Within a hair of the clip is within it.
        let e = 0.01;
        if b[0] >= c[0] - e && b[1] >= c[1] - e && b[2] <= c[2] + e && b[3] <= c[3] + e {
            return Some(None);
        }
        Some(Some(Rect {
            x: c[0],
            y: c[1],
            w: c[2] - c[0],
            h: c[3] - c[1],
        }))
    }

    /// Add `mark` as the clip shows it.
    fn emit(&mut self, mut mark: Mark) {
        let Some(clip) = self.clip_of(mark.bounds()) else {
            return;
        };
        *mark.clip_mut() = clip;
        self.marks.push(mark);
    }

    fn stroke_style(&self, width_scale: f32) -> Stroke {
        let s = &self.st;
        let scale = width_scale;
        let mut stroke = Stroke::new(s.line_width * scale, self.color(&s.stroke, s.stroke_alpha));
        stroke.cap = s.cap;
        stroke.join = s.join;
        stroke.miter_limit = s.miter.max(1.0);
        if s.line_width * scale < 0.5 {
            stroke.hairline = s.line_width == 0.0;
            stroke.width = (s.line_width * scale).max(0.35);
        }
        if let Some((dash, phase)) = &s.dash {
            stroke.dash = dash_pattern(dash, *phase, scale);
        }
        stroke
    }

    /// The scale the current matrix puts on a length.
    fn ctm_scale(&self) -> f32 {
        let m = &self.st.ctm;
        (m[0] * m[3] - m[1] * m[2]).abs().sqrt()
    }

    fn paint(&mut self, fill: bool, stroke: bool, close: bool) {
        if close && !self.path.is_empty() {
            self.path.push(PathCmd::Close);
        }
        if !self.hidden() && !self.path.is_empty() {
            if fill && !self.st.fill.space.paints_nothing() {
                let color = self.color(&self.st.fill, self.st.fill_alpha);
                let path = if stroke {
                    self.path.clone()
                } else {
                    std::mem::take(&mut self.path)
                };
                self.emit(Mark::Fill {
                    path,
                    color,
                    text: false,
                    clip: None,
                });
            }
            if stroke && !self.st.stroke.space.paints_nothing() {
                let stroke = self.stroke_style(self.ctm_scale());
                let path = std::mem::take(&mut self.path);
                self.emit(Mark::Stroke {
                    path,
                    stroke,
                    clip: None,
                });
            }
        }
        self.end_path();
    }

    fn next_line(&mut self, tx: f32, ty: f32) {
        self.tlm = mul(&[1.0, 0.0, 0.0, 1.0, tx, ty], &self.tlm);
        self.tm = self.tlm;
    }

    /// Show the string `s` in the current font.
    fn show(&mut self, s: &[u8]) {
        let Some(font) = self.st.font.clone() else {
            return;
        };
        let st = &self.st;
        let (size, scale, rise) = (st.size, st.scale, st.rise);
        let mode = st.mode % 4;
        let fill = (mode == 0 || mode == 2) && !self.hidden();
        let stroke = (mode == 1 || mode == 2) && !self.hidden();
        for (code, len) in font.codes(s) {
            let w0 = font.width(code, len);
            let spacing = st_spacing(&self.st, &font, code, len);
            // Text space to page space.
            let trm = mul(
                &mul(&[size * scale, 0.0, 0.0, size, 0.0, rise], &self.tm),
                &self.st.ctm,
            );
            let (origin_shift, advance) = if font.vertical {
                ([-w0 / 2.0, -0.88], (0.0, -size + spacing))
            } else {
                ([0.0, 0.0], ((w0 * size + spacing) * scale, 0.0))
            };
            let glyph_m = mul(
                &[1.0, 0.0, 0.0, 1.0, origin_shift[0], origin_shift[1]],
                &trm,
            );
            let text = font.text(code, len);
            if self.hidden_from.is_none() {
                self.glyph_record(&font, &glyph_m, w0, text);
            }
            if font.kind == Kind::Type3 {
                if fill || stroke {
                    self.type3_glyph(&font, code, &glyph_m);
                }
            } else if (fill || stroke)
                && let Some(outline) = font.outline(code, len)
            {
                let path: Vec<PathCmd> = outline.iter().map(|&c| map_cmd(&glyph_m, c)).collect();
                if fill && !self.st.fill.space.paints_nothing() {
                    let color = self.color(&self.st.fill, self.st.fill_alpha);
                    self.push_text_fill(path.clone(), color);
                }
                if stroke {
                    let stroke = self.stroke_style(self.ctm_scale());
                    self.emit(Mark::Stroke {
                        path,
                        stroke,
                        clip: None,
                    });
                }
            }
            self.tm = mul(&[1.0, 0.0, 0.0, 1.0, advance.0, advance.1], &self.tm);
        }
    }

    /// Record a glyph of the text layer: its box from descent to ascent
    /// along its advance.
    fn glyph_record(&mut self, font: &Font, m: &M, w0: f32, text: String) {
        if text.is_empty() {
            return;
        }
        let w = if w0 > 0.0 { w0 } else { 0.5 };
        let (a, d) = (font.ascent.max(0.5), font.descent.min(-0.1));
        let corners = [
            apply(m, 0.0, d),
            apply(m, w, d),
            apply(m, w, a),
            apply(m, 0.0, a),
        ];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in corners {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        let origin = apply(m, 0.0, 0.0);
        let end = apply(m, w, 0.0);
        let up = apply(m, 0.0, 1.0);
        let size = ((up.x - origin.x).powi(2) + (up.y - origin.y).powi(2)).sqrt();
        if !(x0.is_finite() && y1.is_finite()) {
            return;
        }
        // A glyph the clip hides is no text the page shows.
        if self.clip_of([x0, y0, x1, y1]).is_none() {
            return;
        }
        let mark = if self.unstructured {
            None
        } else {
            self.mcids.iter().rev().find_map(|m| *m)
        };
        self.glyphs.push(Glyph {
            mark,
            text,
            bounds: viso::render::Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            },
            origin,
            end,
            size,
        });
    }

    /// Fill a glyph's path: into the previous glyphs' path where they share
    /// the color, so a run of text is one path.
    fn push_text_fill(&mut self, path: Vec<PathCmd>, color: Rgba) {
        let bounds = cmd_bounds(&path);
        if let Some(clip) = self.clip_of(bounds) {
            self.merge_text(path, color, clip, bounds);
        }
    }

    /// Add a glyph's fill over `bounds`, clipped by `clip`, to the run.
    fn merge_text(
        &mut self,
        path: Vec<PathCmd>,
        color: Rgba,
        clip: Option<Rect>,
        bounds: [f32; 4],
    ) {
        let run = self.text_run;
        let merged = [
            run[0].min(bounds[0]),
            run[1].min(bounds[1]),
            run[2].max(bounds[2]),
            run[3].max(bounds[3]),
        ];
        if let Some(Mark::Fill {
            path: last,
            color: c,
            text: true,
            clip: was,
        }) = self.marks.last_mut()
            && *c == color
            && *was == clip
            && color.a >= 1.0
            && merged[2] - merged[0] <= TEXT_RUN_MAX
            && merged[3] - merged[1] <= TEXT_RUN_MAX
        {
            last.extend(path);
            self.text_run = merged;
            return;
        }
        self.text_run = bounds;
        self.marks.push(Mark::Fill {
            path,
            color,
            text: true,
            clip,
        });
    }

    fn type3_glyph(&mut self, font: &Font, code: u32, m: &M) {
        let Some(t3) = &font.type3 else { return };
        let Some(name) = font.glyph_name(code) else {
            return;
        };
        let Some(proc_) = t3.procs.get(name) else {
            return;
        };
        if self.depth >= MAX_DEPTH {
            return;
        }
        let v = self.doc.resolve(proc_);
        let Some(stream) = v.as_stream() else { return };
        let data = self.doc.decode(stream).bytes;
        let saved = (
            self.st.clone(),
            std::mem::take(&mut self.path),
            self.tm,
            self.tlm,
            self.uncolored,
            self.marks.len(),
        );
        self.st.ctm = mul(&t3.matrix, m);
        self.st.clip = None;
        self.uncolored = false;
        self.depth += 1;
        let res = t3
            .resources
            .as_ref()
            .map(|r| Arc::new(self.doc.resolve(r).clone()));
        self.run(&data, res);
        self.depth -= 1;
        let (st, path, tm, tlm, uncolored, first) = saved;
        // A glyph's fills are text: one path with the run where they share
        // its color.
        let drawn: Vec<Mark> = self.marks.drain(first..).collect();
        for mark in drawn {
            match mark {
                Mark::Fill {
                    path, color, clip, ..
                } => {
                    let bounds = cmd_bounds(&path);
                    self.merge_text(path, color, clip, bounds);
                }
                other => self.marks.push(other),
            }
        }
        self.st = st;
        self.path = path;
        self.tm = tm;
        self.tlm = tlm;
        self.uncolored = uncolored;
    }

    fn xobject(&mut self, x: &Object) {
        if self.depth >= MAX_DEPTH {
            return;
        }
        let v = self.doc.resolve(x);
        let Some(stream) = v.as_stream() else { return };
        let dict = &stream.dict;
        if let Some(oc) = dict.get("OC")
            && self.is_off(oc)
        {
            return;
        }
        match dict.name("Subtype") {
            Some("Image") => {
                if self.hidden() {
                    return;
                }
                let stencil = dict
                    .get("ImageMask")
                    .and_then(Object::as_bool)
                    .unwrap_or(false);
                let fill = self.fill_srgba();
                let r = x.as_ref();
                let cached = r
                    .filter(|_| !stencil)
                    .and_then(|r| self.doc.cache.images.lock().unwrap().get(&r.num).cloned());
                let image = match cached {
                    Some(i) => i,
                    None => {
                        let decoded = self.doc.decode(stream);
                        let i = image::decode(self.doc, dict, decoded, self.resources(), fill)
                            .map(Arc::new);
                        if let Some(r) = r.filter(|_| !stencil) {
                            self.doc
                                .cache
                                .images
                                .lock()
                                .unwrap()
                                .insert(r.num, i.clone());
                        }
                        i
                    }
                };
                if let Some(image) = image {
                    self.emit(Mark::Image {
                        image,
                        transform: self.st.ctm,
                        alpha: self.st.fill_alpha,
                        clip: None,
                    });
                }
            }
            Some("Form") => {
                let key = x.as_ref().map(|r| r.num);
                if let Some(k) = key
                    && !self.running.insert(k)
                {
                    return;
                }
                let matrix = form_matrix(dict);
                let data = self.doc.decode(stream).bytes;
                let res = dict
                    .get("Resources")
                    .map(|r| Arc::new(self.doc.resolve(r).clone()));
                let bbox = rect_of(self.doc, dict.get("BBox"));
                let inner = key.or(self.stream);
                let outer = std::mem::replace(&mut self.stream, inner);
                let (marked, open) = (self.marked, self.mcids.len());
                self.form(&data, matrix, bbox, res);
                // What the form left open closes with it.
                self.stream = outer;
                self.mcids.truncate(open);
                self.marked = marked;
                if self.hidden_from.is_some_and(|h| h > marked) {
                    self.hidden_from = None;
                }
                if let Some(k) = key {
                    self.running.remove(&k);
                }
            }
            _ => {}
        }
    }

    /// Run a form's content in a state of its own, its matrix applied and
    /// clipped to its box `bbox`.
    pub fn form(
        &mut self,
        data: &[u8],
        matrix: M,
        bbox: Option<[f32; 4]>,
        res: Option<Arc<Object>>,
    ) {
        let saved = (
            self.st.clone(),
            std::mem::take(&mut self.path),
            self.tm,
            self.tlm,
            self.stack.len(),
        );
        self.st.ctm = mul(&matrix, &self.st.ctm);
        if let Some(b) = bbox {
            let m = self.st.ctm;
            let mut out = [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ];
            for (x, y) in [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])] {
                let p = apply(&m, x, y);
                out = [
                    out[0].min(p.x),
                    out[1].min(p.y),
                    out[2].max(p.x),
                    out[3].max(p.y),
                ];
            }
            self.clip_to(out);
        }
        self.depth += 1;
        self.run(data, res);
        self.depth -= 1;
        let (st, path, tm, tlm, depth) = saved;
        self.stack.truncate(depth);
        self.st = st;
        self.path = path;
        self.tm = tm;
        self.tlm = tlm;
    }

    fn fill_srgba(&self) -> [f32; 4] {
        let [r, g, b] = self.st.fill.rgb();
        [r, g, b, 1.0]
    }

    fn inline_image(&mut self, lex: &mut Lexer<'_>) {
        // The dictionary, up to `ID`.
        let mut dict = Dict::default();
        loop {
            lex.skip_white();
            if lex.at_end() {
                return;
            }
            if lex.data[lex.pos..].starts_with(b"ID")
                && lex
                    .data
                    .get(lex.pos + 2)
                    .is_none_or(|&b| super::syntax::is_white(b))
            {
                lex.pos += 2;
                break;
            }
            let Some(Object::Name(k)) = lex.object() else {
                return;
            };
            let v = lex.object().unwrap_or(Object::Null);
            dict.0.push((k, v));
        }
        // One white-space byte, then the data, to an `EI` between white space.
        lex.pos += 1;
        let start = lex.pos.min(lex.data.len());
        let data = lex.data;
        let mut end = start;
        while end + 2 <= data.len() {
            if data[end] == b'E'
                && data[end + 1] == b'I'
                && (end == start || super::syntax::is_white(data[end - 1]))
                && data
                    .get(end + 2)
                    .is_none_or(|&b| super::syntax::is_white(b))
            {
                break;
            }
            end += 1;
        }
        let bytes = &data[start..end.min(data.len())];
        lex.pos = (end + 2).min(data.len());
        if self.hidden() {
            return;
        }
        // Abbreviated names in full.
        for (k, v) in &mut dict.0 {
            let full = match k.as_str() {
                "BPC" => "BitsPerComponent",
                "CS" => "ColorSpace",
                "D" => "Decode",
                "DP" => "DecodeParms",
                "F" => "Filter",
                "H" => "Height",
                "W" => "Width",
                "IM" => "ImageMask",
                "I" => "Interpolate",
                _ => continue,
            };
            *k = super::syntax::Name(full.into());
            if let Object::Name(n) = v {
                let expanded = match n.as_str() {
                    "AHx" => "ASCIIHexDecode",
                    "A85" => "ASCII85Decode",
                    "LZW" => "LZWDecode",
                    "Fl" => "FlateDecode",
                    "RL" => "RunLengthDecode",
                    "CCF" => "CCITTFaxDecode",
                    "DCT" => "DCTDecode",
                    "G" => "DeviceGray",
                    "RGB" => "DeviceRGB",
                    "CMYK" => "DeviceCMYK",
                    "I" => "Indexed",
                    _ => continue,
                };
                *n = super::syntax::Name(expanded.into());
            }
        }
        let decoded: Decoded = filter::decode(bytes, &dict);
        let fill = self.fill_srgba();
        if let Some(image) = image::decode(self.doc, &dict, decoded, self.resources(), fill) {
            self.emit(Mark::Image {
                image: Arc::new(image),
                transform: self.st.ctm,
                alpha: self.st.fill_alpha,
                clip: None,
            });
        }
    }

    /// Draw the page's annotations' normal appearances.
    pub fn annotations(&mut self, page: &Dict) {
        // Whatever the content left of its state.
        self.st = self.initial.clone();
        self.stack.clear();
        self.path.clear();
        self.hidden_from = None;
        self.marked = 0;
        self.mcids.clear();
        self.unstructured = true;
        let Some(annots) = self.doc.lookup(page, "Annots") else {
            return;
        };
        let Some(annots) = annots.as_array() else {
            return;
        };
        for a in annots {
            let v = self.doc.resolve(a);
            let Some(d) = v.as_dict() else { continue };
            let flags = d.int("F").unwrap_or(0);
            // Hidden, or not to be viewed.
            if flags & 2 != 0 || flags & 32 != 0 || d.name("Subtype") == Some("Popup") {
                continue;
            }
            if let Some(oc) = d.get("OC")
                && self.is_off(oc)
            {
                continue;
            }
            let Some(ap) = self.doc.lookup(d, "AP") else {
                continue;
            };
            let Some(n) = ap.as_dict().and_then(|ap| ap.get("N")).cloned() else {
                continue;
            };
            let n = self.doc.resolve(&n);
            let appearance = match &*n {
                Object::Stream(_) => Some(n.clone()),
                Object::Dict(states) => d
                    .name("AS")
                    .and_then(|s| states.get(s))
                    .map(|o| self.doc.resolve(o).clone()),
                _ => None,
            };
            let Some(Object::Stream(stream)) = appearance else {
                continue;
            };
            let Some(rect) = rect_of(self.doc, d.get("Rect")) else {
                continue;
            };
            let bbox = rect_of(self.doc, stream.dict.get("BBox")).unwrap_or(rect);
            let matrix = form_matrix(&stream.dict);
            // The appearance's box, through its matrix, onto the rectangle.
            let corners = [
                apply(&matrix, bbox[0], bbox[1]),
                apply(&matrix, bbox[2], bbox[1]),
                apply(&matrix, bbox[2], bbox[3]),
                apply(&matrix, bbox[0], bbox[3]),
            ];
            let (bx0, by0) = corners
                .iter()
                .fold((f32::MAX, f32::MAX), |(x, y), p| (x.min(p.x), y.min(p.y)));
            let (bx1, by1) = corners
                .iter()
                .fold((f32::MIN, f32::MIN), |(x, y), p| (x.max(p.x), y.max(p.y)));
            if bx1 <= bx0 || by1 <= by0 {
                continue;
            }
            let sx = (rect[2] - rect[0]) / (bx1 - bx0);
            let sy = (rect[3] - rect[1]) / (by1 - by0);
            let fit = [sx, 0.0, 0.0, sy, rect[0] - bx0 * sx, rect[1] - by0 * sy];
            let data = self.doc.decode(&stream).bytes;
            let res = stream
                .dict
                .get("Resources")
                .map(|r| Arc::new(self.doc.resolve(r).clone()));
            let saved_ctm = self.st.ctm;
            self.form(&data, mul(&matrix, &fit), Some(bbox), res);
            self.st.ctm = saved_ctm;
        }
    }
}

fn st_spacing(st: &State, font: &Font, code: u32, len: usize) -> f32 {
    st.char_spacing
        + if font.is_space(code, len) {
            st.word_spacing
        } else {
            0.0
        }
}

fn map_cmd(m: &M, c: PathCmd) -> PathCmd {
    let t = |p: Point| apply(m, p.x, p.y);
    match c {
        PathCmd::MoveTo(p) => PathCmd::MoveTo(t(p)),
        PathCmd::LineTo(p) => PathCmd::LineTo(t(p)),
        PathCmd::QuadTo(a, p) => PathCmd::QuadTo(t(a), t(p)),
        PathCmd::CubicTo(a, b, p) => PathCmd::CubicTo(t(a), t(b), t(p)),
        PathCmd::Close => PathCmd::Close,
    }
}

fn content_array(lex: &mut Lexer<'_>, depth: u32) -> Vec<Object> {
    let mut out = Vec::new();
    while let Some(t) = lex.token() {
        match t {
            Token::Object(o) => out.push(o),
            Token::ArrayStart if depth < 8 => {
                out.push(Object::Array(content_array(lex, depth + 1)))
            }
            Token::DictStart => out.push(Object::Dict(lex.dict_body(0).unwrap_or_default())),
            Token::ArrayEnd => break,
            _ => {}
        }
    }
    out
}

fn form_matrix(dict: &Dict) -> M {
    dict.get("Matrix")
        .and_then(Object::as_array)
        .map(|a| a.iter().filter_map(Object::as_f32).collect::<Vec<_>>())
        .filter(|m| m.len() == 6)
        .map_or(IDENTITY, |m| [m[0], m[1], m[2], m[3], m[4], m[5]])
}

fn rect_of(doc: &Document, o: Option<&Object>) -> Option<[f32; 4]> {
    let v = doc.resolve(o?);
    let a: Vec<f32> = v
        .as_array()?
        .iter()
        .filter_map(|o| doc.num(o))
        .map(|v| v as f32)
        .collect();
    (a.len() >= 4).then(|| {
        [
            a[0].min(a[2]),
            a[1].min(a[3]),
            a[0].max(a[2]),
            a[1].max(a[3]),
        ]
    })
}

fn cap(v: i32) -> LineCap {
    match v {
        1 => LineCap::Round,
        2 => LineCap::Square,
        _ => LineCap::Butt,
    }
}

fn join(v: i32) -> LineJoin {
    match v {
        1 => LineJoin::Round,
        2 => LineJoin::Bevel,
        _ => LineJoin::Miter,
    }
}

/// The box a path's points, control points among them, lie in.
fn cmd_bounds(path: &[PathCmd]) -> [f32; 4] {
    let mut b = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    let mut add = |p: &Point| {
        b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
    };
    for cmd in path {
        match cmd {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => add(p),
            PathCmd::QuadTo(c, p) => {
                add(c);
                add(p);
            }
            PathCmd::CubicTo(c1, c2, p) => {
                add(c1);
                add(c2);
                add(p);
            }
            PathCmd::Close => {}
        }
    }
    b
}

fn dash_pattern(dash: &[f32], phase: f32, scale: f32) -> Option<DashPattern> {
    let mut pattern = DashPattern {
        segments: Default::default(),
        len: 0,
        offset: phase * scale,
    };
    let max = pattern.segments.len();
    // An odd count repeats, as the pattern does.
    let mut runs: Vec<f32> = dash.iter().map(|d| d.max(0.0) * scale).collect();
    if runs.len() % 2 == 1 {
        runs.extend_from_within(..);
    }
    runs.truncate(max - max % 2);
    if runs.is_empty() || runs.iter().all(|&r| r == 0.0) {
        return None;
    }
    pattern.segments[..runs.len()].copy_from_slice(&runs);
    pattern.len = runs.len() as u8;
    Some(pattern)
}

/// The optional content groups the document's default configuration turns
/// off.
pub fn off_groups(doc: &Document) -> HashSet<u32> {
    let mut off = HashSet::new();
    let Some(catalog) = doc.catalog() else {
        return off;
    };
    let Some(props) = catalog
        .as_dict()
        .and_then(|c| doc.lookup(c, "OCProperties"))
    else {
        return off;
    };
    let Some(d) = props.as_dict().and_then(|p| doc.lookup(p, "D")) else {
        return off;
    };
    let Some(d) = d.as_dict() else { return off };
    if let Some(list) = doc.lookup(d, "OFF")
        && let Some(list) = list.as_array()
    {
        off.extend(list.iter().filter_map(Object::as_ref).map(|r: Ref| r.num));
    }
    off
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_compose_in_order() {
        let scale = [2.0, 0.0, 0.0, 2.0, 0.0, 0.0];
        let shift = [1.0, 0.0, 0.0, 1.0, 10.0, 0.0];
        let p = apply(&mul(&scale, &shift), 1.0, 1.0);
        assert_eq!((p.x, p.y), (12.0, 2.0));
    }

    #[test]
    fn a_rotated_page_maps_its_corners() {
        let page = PageNode {
            num: None,
            dict: Arc::new(Object::Null),
            crop: [0.0, 0.0, 100.0, 200.0],
            rotate: 90,
            resources: None,
        };
        let (m, size) = page_matrix(&page);
        assert_eq!(size, [200.0, 100.0]);
        // The unrotated top-left lands top-right.
        let p = apply(&m, 0.0, 200.0);
        assert_eq!((p.x, p.y), (200.0, 0.0));
    }

    /// A one-page document of `objects`, numbered from 1: the catalog,
    /// the page tree and the page come first, the page's content fourth.
    fn document(objects: &[&str]) -> Document {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).as_bytes(),
        );
        for a in at {
            out.extend_from_slice(format!("{a:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        Document::parse(out).unwrap()
    }

    fn stream(dict: &str, data: &str) -> String {
        format!(
            "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        )
    }

    fn fill_colors(doc: &Document) -> Vec<[f32; 3]> {
        doc.page(0)
            .unwrap()
            .marks
            .iter()
            .filter_map(|m| match m {
                Mark::Fill { color, .. } => Some([color.r, color.g, color.b].map(to_srgb)),
                _ => None,
            })
            .collect()
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
    }

    #[test]
    fn a_colored_tiling_stands_in_as_its_tile_average() {
        // A tile three quarters red, a quarter blue.
        let tile = stream(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 \
             /Resources << >>",
            "1 0 0 rg 0 0 3 4 re f 0 0 1 rg 3 0 1 4 re f",
        );
        let content = stream("", "/Pattern cs /P0 scn 0 0 10 10 re f");
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R \
             /Resources << /Pattern << /P0 5 0 R >> >> >>",
            &content,
            &tile,
        ]);
        let colors = fill_colors(&doc);
        let mean = [to_srgb(0.75), 0.0, to_srgb(0.25)];
        assert!(near(colors[0], mean), "{colors:?}");
    }

    #[test]
    fn an_uncolored_tiling_takes_its_color_in_the_base_space() {
        let tile = stream(
            "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4",
            "0 0 2 2 re f",
        );
        let content = stream("", "/CS0 cs 0 1 0 /P0 scn 0 0 10 10 re f");
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R \
             /Resources << /Pattern << /P0 5 0 R >> \
             /ColorSpace << /CS0 [/Pattern /DeviceRGB] >> >> >>",
            &content,
            &tile,
        ]);
        assert!(near(fill_colors(&doc)[0], [0.0, 1.0, 0.0]));
    }

    #[test]
    fn a_shading_with_no_clip_paints_the_page() {
        let content = stream("", "/Sh0 sh");
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 20] /Contents 4 0 R \
             /Resources << /Shading << /Sh0 << /ShadingType 2 /ColorSpace /DeviceGray \
             /Coords [0 0 10 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> \
             >> >> >> >>",
            &content,
        ]);
        let page = doc.page(0).unwrap();
        let Some(Mark::Fill { path, .. }) = page.marks.first() else {
            panic!("{:?}", page.marks);
        };
        assert_eq!(cmd_bounds(path), [0.0, 0.0, 10.0, 20.0]);
        assert!(near(fill_colors(&doc)[0], [0.5; 3]));
    }

    #[test]
    fn dashes_scale_and_repeat() {
        let d = dash_pattern(&[3.0], 1.0, 2.0).unwrap();
        assert_eq!(d.len, 2);
        assert_eq!(&d.segments[..2], &[6.0, 6.0]);
        assert_eq!(d.offset, 2.0);
    }
}
