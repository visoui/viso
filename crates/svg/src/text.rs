//! `<text>`: its characters, in the faces the host shapes them in
//! ([`Resources::shape`](crate::Resources::shape)), laid out into paths.
//!
//! The characters of the element and its `<tspan>`, `<a>` and `<textPath>`
//! pieces are gathered in order, their white space collapsed unless
//! `xml:space="preserve"`, each carrying the style of the element holding
//! it and the `x`, `y`, `dx`, `dy` and `rotate` an element's lists give it
//! (the innermost element's value wins). A character with an absolute `x`
//! or `y` starts a chunk, which `text-anchor` places about its position.
//! Runs of characters that share a style and move nowhere on their own are
//! shaped together; each glyph's outline is set at the pen, scaled to the
//! font size, on the baseline `dominant-baseline` and `baseline-shift`
//! name, `letter-spacing` and `word-spacing` added between. On a
//! `<textPath>` each glyph is turned to the path where its middle falls,
//! and one past either end is not drawn.
//!
//! What a run of one style draws is one path, painted as a shape is (its
//! paint servers' bounding box the whole text's).

use std::sync::Arc;

use crate::convert::{Axis, Converter, State};
use crate::geom::{Affine2, PathData, Rect, Segment, Vec2};
use crate::style::{Baseline, BaselineShift, PaintLayer, Style, TextAnchor};
use crate::syntax::{self, Length, Unit};
use crate::tree::*;
use crate::xml::{NodeId, XmlKind};
use crate::{FontQuery, ShapedText};

/// A character of the text and what places it.
struct Char {
    ch: char,
    /// Its style, in [`Gathered::styles`].
    style: usize,
    /// The path it runs along, in [`Gathered::paths`].
    path: Option<usize>,
    x: Option<f32>,
    y: Option<f32>,
    dx: Option<f32>,
    dy: Option<f32>,
    rotate: Option<f32>,
}

/// A `<textPath>`'s path, flattened, in the text's user space.
struct Along {
    /// Its points and the length along it to each.
    points: Vec<(Vec2, f32)>,
    /// Where the text starts along it.
    start: f32,
}

impl Along {
    fn length(&self) -> f32 {
        self.points.last().map_or(0.0, |p| p.1)
    }

    /// The point `at` along the path and the way it runs there; `None` off
    /// either end.
    fn at(&self, at: f32) -> Option<(Vec2, Vec2)> {
        if !(0.0..=self.length()).contains(&at) || self.points.len() < 2 {
            return None;
        }
        let i = self
            .points
            .partition_point(|p| p.1 < at)
            .clamp(1, self.points.len() - 1);
        let ((a, la), (b, lb)) = (self.points[i - 1], self.points[i]);
        let t = if lb > la { (at - la) / (lb - la) } else { 0.0 };
        let d = b - a;
        let len = d.length();
        let dir = if len > 0.0 {
            d * (1.0 / len)
        } else {
            Vec2::new(1.0, 0.0)
        };
        Some((a + d * t, dir))
    }
}

/// The text's characters, gathered.
#[derive(Default)]
struct Gathered {
    chars: Vec<Char>,
    styles: Vec<State>,
    paths: Vec<Along>,
    /// Whether the last character kept was a space, so the next is dropped.
    space: bool,
}

/// An element's position lists, applied to its characters once they are
/// gathered.
struct Lists {
    x: Vec<f32>,
    y: Vec<f32>,
    dx: Vec<f32>,
    dy: Vec<f32>,
    rotate: Vec<f32>,
}

/// A glyph laid out: its outline, where it is set, and the run it draws in.
struct Placed {
    outline: Arc<PathData>,
    /// Its place before a chunk's anchor and a path move it: the pen on the
    /// baseline, the scale and turn of its font.
    origin: Vec2,
    size: f32,
    rotate: f32,
    advance: f32,
    run: usize,
    path: Option<usize>,
}

/// Elements a text's characters come from.
fn holds_chars(name: &str) -> bool {
    matches!(name, "tspan" | "a" | "textPath")
}

impl Converter<'_> {
    /// `<text>` `node`, in `st`, as paths into `out`.
    pub(crate) fn convert_text(&mut self, node: NodeId, st: &State, out: &mut Vec<Node>) {
        let Some(resources) = self.resources else {
            return;
        };
        let mut g = Gathered {
            space: true,
            ..Gathered::default()
        };
        let preserve = self.preserves_space(node, false);
        g.styles.push(st.clone());
        self.gather(node, 0, None, preserve, &mut g);
        if !preserve && g.chars.last().is_some_and(|c| c.ch == ' ') {
            g.chars.pop();
        }
        if g.chars.is_empty() {
            return;
        }
        let placed = layout(&g, resources);
        if placed.is_empty() {
            return;
        }

        // One outline per run of a style.
        let mut runs: Vec<(usize, PathData)> = Vec::new();
        for p in &placed {
            let ts = match p.path.and_then(|i| g.paths.get(i)) {
                Some(along) => {
                    let Some((at, dir)) = along.at(p.origin.x + p.advance * 0.5) else {
                        continue;
                    };
                    // The glyph's middle on the path, turned to it; its
                    // baseline offset taken across the path.
                    let normal = Vec2::new(-dir.y, dir.x);
                    let at = at + normal * p.origin.y;
                    Affine2::new(dir.x, dir.y, -dir.y, dir.x, at.x, at.y)
                        .pre_concat(&Affine2::from_rotation(p.rotate.to_radians()))
                        .pre_concat(&Affine2::translate(-p.advance * 0.5, 0.0))
                        .pre_concat(&Affine2::scale(p.size, p.size))
                }
                None => Affine2::translate(p.origin.x, p.origin.y)
                    .pre_concat(&Affine2::from_rotation(p.rotate.to_radians()))
                    .pre_concat(&Affine2::scale(p.size, p.size)),
            };
            if runs.last().is_none_or(|r| r.0 != p.run) {
                runs.push((p.run, PathData::new()));
            }
            append(&mut runs.last_mut().unwrap().1, &p.outline, &ts);
        }
        let bbox = runs
            .iter()
            .filter_map(|(_, d)| d.bounds())
            .reduce(Rect::union);
        let id = self.attr(node, "id").unwrap_or("").to_string();
        for (style, data) in runs {
            if data.is_empty() {
                continue;
            }
            let st = &g.styles[style];
            if st.in_clip {
                if st.style.visible {
                    out.push(Node::Path(Box::new(Path {
                        id: id.clone(),
                        data: Arc::new(data),
                        fill: Some(Fill {
                            paint: Paint::Color(Color::BLACK),
                            opacity: 1.0,
                            rule: st.style.clip_rule,
                        }),
                        stroke: None,
                        anti_alias: st.style.anti_alias,
                        text: true,
                    })));
                }
                continue;
            }
            if !st.style.visible {
                continue;
            }
            let fill = self.resolve_fill(st, bbox).map(|mut f| {
                // A font's outlines fill by the nonzero rule.
                f.rule = FillRule::NonZero;
                f
            });
            let stroke = self.resolve_stroke(st, bbox);
            if fill.is_none() && stroke.is_none() {
                continue;
            }
            let data = Arc::new(data);
            let path = |fill, stroke| {
                Node::Path(Box::new(Path {
                    id: id.clone(),
                    data: data.clone(),
                    fill,
                    stroke,
                    anti_alias: st.style.anti_alias,
                    text: true,
                }))
            };
            let order = st.style.paint_order;
            let at = |layer| order.iter().position(|&l| l == layer);
            if at(PaintLayer::Stroke) < at(PaintLayer::Fill) {
                out.push(path(None, stroke));
                out.push(path(fill, None));
            } else {
                out.push(path(fill, stroke));
            }
        }
    }

    /// Whether `node`'s text keeps its white space: `xml:space="preserve"`
    /// on it, or inherited when `inherited`.
    fn preserves_space(&self, node: NodeId, inherited: bool) -> bool {
        match self.attr(node, "xml:space") {
            Some("preserve") => true,
            Some("default") => false,
            _ => inherited,
        }
    }

    /// The characters of `node`'s content into `g`, in style `style` and on
    /// path `path`.
    fn gather(
        &mut self,
        node: NodeId,
        style: usize,
        path: Option<usize>,
        preserve: bool,
        g: &mut Gathered,
    ) {
        let lists = self.lists(node, &g.styles[style]);
        let start = g.chars.len();
        let children = self.sd.doc.nodes[node].children.clone();
        for child in children {
            match &self.sd.doc.nodes[child].kind {
                XmlKind::Text(t) => {
                    for ch in t.chars() {
                        let ch = match ch {
                            '\n' | '\r' if !preserve => continue,
                            '\n' | '\r' | '\t' => ' ',
                            c => c,
                        };
                        if ch == ' ' && !preserve && g.space {
                            continue;
                        }
                        g.space = ch == ' ';
                        g.chars.push(Char {
                            ch,
                            style,
                            path,
                            x: None,
                            y: None,
                            dx: None,
                            dy: None,
                            rotate: None,
                        });
                    }
                }
                XmlKind::Element { .. } => {
                    let Some(name) = self.name(child).filter(|n| holds_chars(n)) else {
                        continue;
                    };
                    let parent = &g.styles[style];
                    let child_style = Style::compute(&parent.style, self.sd, child);
                    if !child_style.display {
                        continue;
                    }
                    let st = State {
                        style: child_style,
                        ..parent.clone()
                    };
                    let path = if name == "textPath" {
                        match self.along(child, &st) {
                            Some(along) => {
                                g.paths.push(along);
                                Some(g.paths.len() - 1)
                            }
                            None => continue,
                        }
                    } else {
                        path
                    };
                    g.styles.push(st);
                    let inner = g.styles.len() - 1;
                    let preserve = self.preserves_space(child, preserve);
                    let first = g.chars.len();
                    self.gather(child, inner, path, preserve, g);
                    // A text path starts a chunk of its own at its start.
                    if name == "textPath"
                        && let Some(c) = g.chars.get_mut(first)
                    {
                        c.x = c.x.or(Some(0.0));
                        c.y = c.y.or(Some(0.0));
                    }
                }
            }
        }
        // The innermost element's value wins: an outer list fills only
        // what no inner one set. A `rotate` list's last value holds for
        // the characters past it.
        let chars = &mut g.chars[start..];
        fill(chars, &lists.x, |c| &mut c.x);
        fill(chars, &lists.y, |c| &mut c.y);
        fill(chars, &lists.dx, |c| &mut c.dx);
        fill(chars, &lists.dy, |c| &mut c.dy);
        if let Some(&last) = lists.rotate.last() {
            for (i, c) in chars.iter_mut().enumerate() {
                if c.rotate.is_none() {
                    c.rotate = Some(lists.rotate.get(i).copied().unwrap_or(last));
                }
            }
        }
    }

    /// `node`'s position lists, resolved in `st`.
    fn lists(&self, node: NodeId, st: &State) -> Lists {
        let lengths = |name: &str, axis: Axis| -> Vec<f32> {
            self.attr(node, name)
                .and_then(syntax::parse_length_list)
                .map(|l| l.into_iter().map(|l| st.resolve(l, axis)).collect())
                .unwrap_or_default()
        };
        Lists {
            x: lengths("x", Axis::X),
            y: lengths("y", Axis::Y),
            dx: lengths("dx", Axis::X),
            dy: lengths("dy", Axis::Y),
            rotate: self
                .attr(node, "rotate")
                .map(syntax::parse_number_list)
                .unwrap_or_default(),
        }
    }

    /// The path `<textPath>` `node` runs along, flattened, and where on it
    /// the text starts.
    fn along(&mut self, node: NodeId, st: &State) -> Option<Along> {
        let data = match self.attr(node, "path") {
            Some(d) => crate::path_data::parse_path(d).0,
            None => {
                let target = self.sd.href(node)?;
                if self.name(target) != Some("path") || !self.can_expand(target) {
                    return None;
                }
                let style = Style::compute(&st.style, self.sd, target);
                let target_st = State {
                    style,
                    ..st.clone()
                };
                let (data, _) = self.shape_outline(target, "path", &target_st)?;
                data.transformed(&self.element_transform(&target_st))
            }
        };
        let points = flatten(&data);
        let length = points.last().map_or(0.0, |p| p.1);
        let start = match self.attr(node, "startOffset") {
            Some(s) => match syntax::parse_length(s) {
                Some(l) if l.unit == Unit::Percent => length * l.n / 100.0,
                Some(l) => st.resolve(l, Axis::X),
                None => 0.0,
            },
            None => 0.0,
        };
        Some(Along { points, start })
    }
}

/// `values` into the slot `field` names of `chars`, in order, where no
/// inner element set one.
fn fill(chars: &mut [Char], values: &[f32], field: fn(&mut Char) -> &mut Option<f32>) {
    for (c, &v) in chars.iter_mut().zip(values) {
        let slot = field(c);
        if slot.is_none() {
            *slot = Some(v);
        }
    }
}

/// The glyphs of `g`'s characters, laid out: shaped by run, set along
/// their chunks and placed by each chunk's anchor.
fn layout(g: &Gathered, resources: &dyn crate::Resources) -> Vec<Placed> {
    let mut placed: Vec<Placed> = Vec::new();
    // Chunks: where each starts in `placed`, its anchor, and the extent of
    // its pen.
    let mut chunks: Vec<(usize, TextAnchor, f32, f32)> = Vec::new();
    let mut pen = Vec2::new(0.0, 0.0);
    let mut i = 0;
    let mut run_text = String::new();
    let mut families: Vec<&str> = Vec::new();
    while i < g.chars.len() {
        // A run: one style and path, and nothing past its first character
        // moving on its own.
        let first = &g.chars[i];
        let mut end = i + 1;
        while end < g.chars.len() {
            let c = &g.chars[end];
            let moves = c.x.is_some() || c.y.is_some() || c.dx.is_some() || c.dy.is_some();
            let turns = c.rotate.unwrap_or(0.0) != 0.0 || first.rotate.unwrap_or(0.0) != 0.0;
            if c.style != first.style || c.path != first.path || moves || turns {
                break;
            }
            end += 1;
        }
        let st = &g.styles[first.style].style;
        let starts_chunk = first.x.is_some() || first.y.is_some() || chunks.is_empty();
        if let Some(x) = first.x {
            pen.x = x;
        }
        if let Some(y) = first.y {
            pen.y = y;
        }
        if let (Some(path), Some(x)) = (first.path, first.x) {
            pen.x = g.paths[path].start + x;
            pen.y = first.y.unwrap_or(0.0);
        }
        pen.x += first.dx.unwrap_or(0.0);
        pen.y += first.dy.unwrap_or(0.0);
        if starts_chunk {
            chunks.push((placed.len(), st.text_anchor, pen.x, pen.x));
        }

        run_text.clear();
        run_text.extend(g.chars[i..end].iter().map(|c| c.ch));
        let size = st.font_size;
        families.clear();
        families.extend(
            st.font_family
                .split(',')
                .map(|f| f.trim().trim_matches(|c| c == '"' || c == '\'').trim()),
        );
        families.retain(|f| !f.is_empty());
        let query = FontQuery {
            families: &families,
            weight: st.font_weight,
            italic: st.italic,
        };
        let shaped = (size > 0.0 && size.is_finite())
            .then(|| resources.shape(&query, &run_text))
            .flatten();
        let resolve = |l: Length| l.resolve(size, size);
        let (letter, word) = (resolve(st.letter_spacing), resolve(st.word_spacing));
        if let Some(ShapedText {
            glyphs,
            ascent,
            descent,
        }) = shaped
        {
            let lift = baseline_lift(st, ascent, descent) * size;
            let mut prev_cluster = None;
            for glyph in &glyphs {
                let cluster = glyph.cluster as usize;
                let ch = run_text.get(cluster..).and_then(|s| s.chars().next());
                let new_cluster = prev_cluster != Some(cluster);
                prev_cluster = Some(cluster);
                let advance = glyph.advance * size;
                placed.push(Placed {
                    outline: glyph.outline.clone(),
                    origin: Vec2::new(
                        pen.x + glyph.offset.0 * size,
                        pen.y + glyph.offset.1 * size - lift,
                    ),
                    size,
                    rotate: first.rotate.unwrap_or(0.0),
                    advance,
                    run: first.style,
                    path: first.path,
                });
                pen.x += advance;
                if new_cluster {
                    pen.x += letter;
                    if ch == Some(' ') {
                        pen.x += word;
                    }
                }
            }
        }
        if let Some(last) = chunks.last_mut() {
            last.3 = pen.x;
        }
        i = end;
    }
    // Each chunk moved by its anchor.
    for k in 0..chunks.len() {
        let (from, anchor, start, end) = chunks[k];
        let to = chunks.get(k + 1).map_or(placed.len(), |c| c.0);
        let shift = match anchor {
            TextAnchor::Start => 0.0,
            TextAnchor::Middle => -(end - start) * 0.5,
            TextAnchor::End => -(end - start),
        };
        if shift != 0.0 {
            for p in &mut placed[from..to] {
                p.origin.x += shift;
            }
        }
    }
    placed
}

/// How far, in em, the alphabetic baseline sits above the line `st`'s
/// position names: its `dominant-baseline` and `baseline-shift`.
fn baseline_lift(st: &Style, ascent: f32, descent: f32) -> f32 {
    let base = match st.baseline {
        Baseline::Alphabetic => 0.0,
        Baseline::Central => -(ascent + descent) * 0.5,
        // Half the lowercase letters' height, about half the ascender's.
        Baseline::Middle => -ascent * 0.25,
        Baseline::Hanging => -ascent * 0.8,
        Baseline::TextTop => -ascent,
        Baseline::TextBottom => -descent,
    };
    let shift = match st.baseline_shift {
        BaselineShift::Baseline => 0.0,
        BaselineShift::Sub => -0.2,
        BaselineShift::Super => 0.4,
        // A percentage is of the font size; a length in em once resolved.
        BaselineShift::By(l) if l.unit == Unit::Percent => l.n / 100.0,
        BaselineShift::By(l) => {
            l.resolve(st.font_size, st.font_size) / st.font_size.max(f32::MIN_POSITIVE)
        }
    };
    base + shift
}

/// `glyph`'s outline moved by `ts` onto the end of `out`.
fn append(out: &mut PathData, glyph: &PathData, ts: &Affine2) {
    let p = |v: Vec2| ts.transform_point(v);
    for seg in glyph.segments() {
        match *seg {
            Segment::MoveTo(a) => {
                let a = p(a);
                out.move_to(a.x, a.y);
            }
            Segment::LineTo(a) => {
                let a = p(a);
                out.line_to(a.x, a.y);
            }
            Segment::QuadTo(c, a) => {
                let (c, a) = (p(c), p(a));
                out.quad_to(c.x, c.y, a.x, a.y);
            }
            Segment::CubicTo(c1, c2, a) => {
                let (c1, c2, a) = (p(c1), p(c2), p(a));
                out.cubic_to(c1.x, c1.y, c2.x, c2.y, a.x, a.y);
            }
            Segment::Close => out.close(),
        }
    }
}

/// `data`'s first subpath and those after it as one polyline, each point
/// with the length along it, curves cut in sixteen.
pub(crate) fn flatten(data: &PathData) -> Vec<(Vec2, f32)> {
    let mut out: Vec<(Vec2, f32)> = Vec::new();
    let mut start = Vec2::new(0.0, 0.0);
    let mut last = start;
    let push = |out: &mut Vec<(Vec2, f32)>, p: Vec2, jump: bool| {
        let along = match out.last() {
            Some(&(q, l)) if !jump => l + (p - q).length(),
            Some(&(_, l)) => l,
            None => 0.0,
        };
        out.push((p, along));
    };
    for seg in data.segments() {
        match *seg {
            Segment::MoveTo(a) => {
                // A later subpath carries on where the length left off.
                push(&mut out, a, true);
                start = a;
                last = a;
            }
            Segment::LineTo(a) => {
                push(&mut out, a, false);
                last = a;
            }
            Segment::QuadTo(c, a) => {
                for k in 1..=16 {
                    let t = k as f32 / 16.0;
                    let u = 1.0 - t;
                    push(
                        &mut out,
                        last * (u * u) + c * (2.0 * u * t) + a * (t * t),
                        false,
                    );
                }
                last = a;
            }
            Segment::CubicTo(c1, c2, a) => {
                for k in 1..=16 {
                    let t = k as f32 / 16.0;
                    let u = 1.0 - t;
                    let p = last * (u * u * u)
                        + c1 * (3.0 * u * u * t)
                        + c2 * (3.0 * u * t * t)
                        + a * (t * t * t);
                    push(&mut out, p, false);
                }
                last = a;
            }
            Segment::Close => {
                push(&mut out, start, false);
                last = start;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use crate::{FontQuery, Resources, ShapedGlyph, ShapedText};

    /// What a run asked for: its families, weight, slant and text.
    type Asked = (Vec<String>, u16, bool, String);

    /// A host whose every glyph is a unit square half an em wide, which
    /// records what each run asked for.
    #[derive(Default)]
    struct Squares {
        asked: RefCell<Vec<Asked>>,
    }

    impl Resources for Squares {
        fn fetch(&self, _: &str) -> Option<Vec<u8>> {
            None
        }

        fn shape(&self, font: &FontQuery<'_>, text: &str) -> Option<ShapedText> {
            self.asked.borrow_mut().push((
                font.families.iter().map(|f| f.to_string()).collect(),
                font.weight,
                font.italic,
                text.to_string(),
            ));
            let mut square = crate::geom::PathData::new();
            square.move_to(0.0, -0.5);
            square.line_to(0.5, -0.5);
            square.line_to(0.5, 0.0);
            square.line_to(0.0, 0.0);
            square.close();
            let square = std::sync::Arc::new(square);
            Some(ShapedText {
                glyphs: text
                    .char_indices()
                    .map(|(i, _)| ShapedGlyph {
                        cluster: i as u32,
                        advance: 0.5,
                        offset: (0.0, 0.0),
                        outline: square.clone(),
                    })
                    .collect(),
                ascent: 0.8,
                descent: -0.2,
            })
        }
    }

    fn bounds(svg: &str, host: &Squares) -> crate::geom::Rect {
        let tree = crate::parse_with(svg.as_bytes(), host).unwrap();
        tree.root.children_bbox().expect("text drew")
    }

    #[test]
    fn the_font_shorthand_and_spacing_reach_the_runs() {
        let host = Squares::default();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
            <text x="10" y="50" style="font: italic bold 20px 'Fira Sans', sans-serif"
                letter-spacing="2">abc</text></svg>"#;
        let b = bounds(svg, &host);
        let asked = host.asked.borrow();
        assert_eq!(
            asked[0],
            (
                vec!["Fira Sans".to_string(), "sans-serif".to_string()],
                700,
                true,
                "abc".to_string()
            )
        );
        // Three 10 px squares 12 px apart; the last one's spacing is past
        // its ink.
        assert!(
            (b.x - 10.0).abs() < 1e-3 && (b.w - 34.0).abs() < 1e-3,
            "{b:?}"
        );
        assert!(
            (b.y - 40.0).abs() < 1e-3 && (b.h - 10.0).abs() < 1e-3,
            "{b:?}"
        );
    }

    #[test]
    fn positions_per_character_start_chunks_and_the_inner_list_wins() {
        let host = Squares::default();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
            <text x="10 50" y="50" font-size="20">ab<tspan x="100">c</tspan></text></svg>"#;
        let b = bounds(svg, &host);
        // `a` at 10, `b` at 50, `c` at 100 (its own list over the text's).
        assert!(
            (b.x - 10.0).abs() < 1e-3 && (b.x + b.w - 110.0).abs() < 1e-3,
            "{b:?}"
        );
        assert_eq!(host.asked.borrow().len(), 3);
        // Centered about its own position, each chunk.
        let host = Squares::default();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
            <text x="100" y="50" font-size="20" text-anchor="middle"
                dominant-baseline="central">ab</text></svg>"#;
        let b = bounds(svg, &host);
        assert!(
            (b.x - 90.0).abs() < 1e-3 && (b.w - 20.0).abs() < 1e-3,
            "{b:?}"
        );
        // The central baseline 0.3 em above the alphabetic one: the squares'
        // bottoms 6 px below the position.
        assert!((b.y + b.h - 56.0).abs() < 1e-3, "{b:?}");
    }
}
