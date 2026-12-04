//! DOM → normalized [`Tree`].
//!
//! Walks the styled document from the root `<svg>`, expanding `<use>`,
//! `<symbol>`, nested `<svg>` and `<switch>`, converting basic shapes to
//! paths, resolving units against the nearest viewport, and building paint
//! servers, clip paths, masks, markers and filters in the referencing
//! element's user space.

use std::sync::Arc;

use crate::animate::{AnimTarget, AnimValues, Animation, CalcMode, TransformKind};
use crate::color::Color;
use crate::geom::{Affine2, PathData, Rect};
use crate::path_data::{self, CmdSpan};
use crate::style::{PaintLayer, PaintSpec, Style, StyledDoc};
use crate::syntax::{self, Length, Unit};
use crate::tree::*;
use crate::xml::NodeId;

/// Upper bound on converted elements; `<use>` chains can grow a small
/// document exponentially.
const ELEMENT_BUDGET: usize = 1_000_000;

/// Upper bound on the `data:` URL bytes images decode while converting; a
/// `<use>` chain can decode one image many times.
const DATA_BUDGET: usize = 256 << 20;

/// Upper bound on references expanded inside one another (`<use>` targets,
/// clip paths, masks, patterns, markers, filters): each link of a chain
/// recurses, so a reference deeper than this resolves to nothing.
const REFERENCE_DEPTH: usize = 256;

/// Upper bound on elements converted inside one another, through references
/// and nested documents alike: conversion recurses once per level, and a
/// reference chain multiplies the nesting the parser bounds. It matches the
/// parser's own bound, so a document drawn without references never meets it.
const NESTING_DEPTH: usize = 1024;

/// What converting a document may still spend, shared with the documents its
/// images nest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budget {
    /// Elements converted.
    pub elements: usize,
    /// `data:` URL bytes decoded.
    pub data: usize,
    /// Levels of element nesting left below the element being converted.
    pub depth: usize,
}

impl Budget {
    /// A whole document's budget.
    pub(crate) const FULL: Budget = Budget {
        elements: ELEMENT_BUDGET,
        data: DATA_BUDGET,
        depth: NESTING_DEPTH,
    };
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Axis {
    X,
    Y,
    Diag,
}

/// Inherited conversion state.
#[derive(Clone)]
pub(crate) struct State {
    pub style: Style,
    /// Nearest viewport size, the base for percentages.
    pub vp: (f32, f32),
    /// Inside a `<clipPath>`: only raw geometry matters.
    pub in_clip: bool,
    /// `context-fill` / `context-stroke` paints (inside markers).
    pub context: Option<(Option<Paint>, Option<Paint>)>,
}

impl State {
    pub(crate) fn resolve(&self, l: Length, axis: Axis) -> f32 {
        let base = match axis {
            Axis::X => self.vp.0,
            Axis::Y => self.vp.1,
            Axis::Diag => ((self.vp.0 * self.vp.0 + self.vp.1 * self.vp.1) / 2.0).sqrt(),
        };
        l.resolve(self.style.font_size, base)
    }
}

/// Outcome of resolving a clip/mask reference.
pub(crate) enum Ref<T> {
    /// No (usable) reference: render without the effect.
    None,
    Some(T),
    /// A broken reference that makes the element not render.
    Invalid,
}

pub(crate) struct Converter<'a> {
    pub sd: &'a StyledDoc,
    /// Elements being expanded (`use` targets, resources), innermost last.
    pub stack: Vec<NodeId>,
    budget: Budget,
    /// Geometry attributes read as other values: an animation's, while its
    /// outlines are built.
    overrides: Vec<(NodeId, String, String)>,
    /// Where external resources come from.
    pub(crate) resources: Option<&'a dyn crate::Resources>,
    /// The documents external `<use>`s read, by file, each read once.
    fetched: Vec<(String, Option<std::rc::Rc<StyledDoc>>)>,
}

/// The transform mapping the unit square onto `r`.
pub(crate) fn bbox_transform(r: Rect) -> Affine2 {
    Affine2::new(r.w, 0.0, 0.0, r.h, r.x, r.y)
}

/// Convert a styled document into a render tree, spending `budget`, left
/// with what it did not spend, its external resources read through
/// `resources`.
pub(crate) fn convert_doc_within(
    sd: &StyledDoc,
    budget: &mut Budget,
    resources: Option<&dyn crate::Resources>,
) -> Result<Tree, ParseError> {
    let root = sd.doc.root;
    if sd.doc.element_name(root) != Some("svg") {
        return Err(ParseError::NotSvg);
    }
    let style = Style::compute(&Style::root(), sd, root);
    let view_box = sd
        .doc
        .attr(root, "viewBox")
        .and_then(syntax::parse_view_box)
        .filter(|r| r.has_area());
    let aspect = sd
        .doc
        .attr(root, "preserveAspectRatio")
        .map(syntax::parse_aspect)
        .unwrap_or_default();

    let len = |name: &str| sd.geometry(root, name).and_then(syntax::parse_length);
    let abs = |l: Option<Length>| {
        l.filter(|l| l.unit != Unit::Percent)
            .map(|l| l.resolve(style.font_size, 0.0))
    };
    let pct = |l: Option<Length>| l.filter(|l| l.unit == Unit::Percent).map(|l| l.n / 100.0);
    let (mut w, mut h) = (abs(len("width")), abs(len("height")));
    match (w, h, view_box) {
        (Some(w0), None, Some(vb)) => h = Some(w0 * vb.h / vb.w),
        (None, Some(h0), Some(vb)) => w = Some(h0 * vb.w / vb.h),
        _ => {}
    }
    let w = w.unwrap_or_else(|| view_box.map_or(100.0, |v| v.w) * pct(len("width")).unwrap_or(1.0));
    let h =
        h.unwrap_or_else(|| view_box.map_or(100.0, |v| v.h) * pct(len("height")).unwrap_or(1.0));
    if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
        return Err(ParseError::InvalidSize);
    }

    let vp = view_box.map_or((w, h), |v| (v.w, v.h));
    let st = State {
        style,
        vp,
        in_clip: false,
        context: None,
    };
    let vb_ts = view_box.map_or(Affine2::IDENTITY, |vb| {
        syntax::view_box_transform(vb, aspect, w, h)
    });
    let mut c = Converter {
        sd,
        stack: Vec::new(),
        budget: *budget,
        overrides: Vec::new(),
        resources,
        fetched: Vec::new(),
    };
    let mut out = Vec::new();
    c.with_group(root, &st, Affine2::IDENTITY, &mut out, |c, st, kids| {
        let mut inner = Group {
            transform: vb_ts,
            ..Group::default()
        };
        c.convert_children(root, st, &mut inner.children);
        push_group(kids, inner);
    });
    *budget = c.budget;
    let root_group = match out.len() {
        1 if matches!(out[0], Node::Group(_)) => match out.pop() {
            Some(Node::Group(g)) => *g,
            _ => unreachable!(),
        },
        _ => Group {
            children: out,
            ..Group::default()
        },
    };
    Ok(Tree {
        size: (w, h),
        view_box: view_box.unwrap_or(Rect::new(0.0, 0.0, w, h)),
        root: root_group,
    })
}

fn values_len(v: &AnimValues) -> usize {
    match v {
        AnimValues::Numbers(v) => v.len(),
        AnimValues::Colors(v) => v.len(),
        AnimValues::Paths(v) => v.len(),
    }
}

/// Push `g`, or just its children when it is a plain identity group.
fn push_group(out: &mut Vec<Node>, mut g: Group) {
    if g.children.is_empty() && g.filters.is_empty() {
        return;
    }
    if g.transform.is_identity() && !g.needs_layer() && g.animations.is_empty() {
        out.append(&mut g.children);
    } else {
        out.push(Node::Group(Box::new(g)));
    }
}

/// Whether an element of `name` draws: a shape, or a container, an image or
/// text. A switch passes over the others.
fn is_rendered(name: &str) -> bool {
    is_shape(name)
        || matches!(
            name,
            "g" | "a" | "switch" | "svg" | "use" | "image" | "text"
        )
}

fn is_shape(name: &str) -> bool {
    matches!(
        name,
        "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path"
    )
}

impl<'a> Converter<'a> {
    pub(crate) fn attr(&self, node: NodeId, name: &str) -> Option<&'a str> {
        self.sd.doc.attr(node, name)
    }

    pub(crate) fn name(&self, node: NodeId) -> Option<&'a str> {
        self.sd.doc.element_name(node)
    }

    /// A geometry property or attribute as written, or as an animation
    /// being read overrides it.
    fn raw(&self, node: NodeId, name: &str) -> Option<&str> {
        if let Some((_, _, v)) = self
            .overrides
            .iter()
            .rev()
            .find(|(n, k, _)| *n == node && k == name)
        {
            return Some(v.as_str());
        }
        self.sd.geometry(node, name)
    }

    /// A length attribute/geometry property resolved in `st`.
    pub(crate) fn length(
        &self,
        node: NodeId,
        name: &str,
        st: &State,
        axis: Axis,
        default: Length,
    ) -> f32 {
        let l = self
            .raw(node, name)
            .and_then(syntax::parse_length)
            .unwrap_or(default);
        st.resolve(l, axis)
    }

    fn opt_length(&self, node: NodeId, name: &str, st: &State, axis: Axis) -> Option<f32> {
        let l = self.raw(node, name).and_then(syntax::parse_length)?;
        Some(st.resolve(l, axis))
    }

    /// Whether `target` can be expanded inside the references being
    /// expanded: it is none of them (no cycle) and the chain is shorter than
    /// [`REFERENCE_DEPTH`].
    pub(crate) fn can_expand(&self, target: NodeId) -> bool {
        self.stack.len() < REFERENCE_DEPTH && !self.stack.contains(&target)
    }

    pub(crate) fn convert_children(&mut self, parent: NodeId, st: &State, out: &mut Vec<Node>) {
        let kids: Vec<NodeId> = self.sd.doc.element_children(parent).collect();
        for k in kids {
            self.convert_element(k, st, out);
        }
    }

    /// Conditional processing attributes (SVG 2 §5.8).
    fn conditions_pass(&self, node: NodeId) -> bool {
        if self.attr(node, "requiredExtensions").is_some() {
            // We implement no extensions; an empty list is false too.
            return false;
        }
        if let Some(langs) = self.attr(node, "systemLanguage") {
            return langs.split(',').map(str::trim).any(|l| {
                let l = l.to_ascii_lowercase();
                l == "en" || l.starts_with("en-")
            });
        }
        true
    }

    pub(crate) fn convert_element(&mut self, node: NodeId, parent: &State, out: &mut Vec<Node>) {
        let Some(name) = self.name(node) else { return };
        if parent.in_clip && !is_shape(name) && !matches!(name, "use" | "text") {
            return;
        }
        if !is_rendered(name) {
            return;
        }
        if !self.conditions_pass(node) || self.budget.elements == 0 || self.budget.depth == 0 {
            return;
        }
        self.budget.elements -= 1;
        let style = Style::compute(&parent.style, self.sd, node);
        if !style.display {
            return;
        }
        let st = State {
            style,
            ..parent.clone()
        };
        self.budget.depth -= 1;
        match name {
            "g" | "a" => self.with_group(node, &st, Affine2::IDENTITY, out, |c, st, kids| {
                c.convert_children(node, st, kids)
            }),
            "switch" => self.with_group(node, &st, Affine2::IDENTITY, out, |c, st, kids| {
                let child =
                    c.sd.doc
                        .element_children(node)
                        .find(|&k| c.name(k).is_some_and(is_rendered) && c.conditions_pass(k));
                if let Some(k) = child {
                    c.convert_element(k, st, kids);
                }
            }),
            "svg" => self.convert_nested_svg(node, None, &st, out),
            "use" => self.convert_use(node, &st, out),
            "image" => self.convert_image(node, &st, out),
            "text" => self.with_group(node, &st, Affine2::IDENTITY, out, |c, st, kids| {
                c.convert_text(node, st, kids)
            }),
            _ => self.with_group(node, &st, Affine2::IDENTITY, out, |c, st, kids| {
                c.convert_shape(node, name, st, kids)
            }),
        }
        self.budget.depth += 1;
    }

    /// The element's own transform (`transform` + `transform-origin`).
    pub(crate) fn element_transform(&self, st: &State) -> Affine2 {
        about_origin(st.style.transform, st.style.transform_origin, st)
    }

    /// Build the element's group (transform + compositing effects) around the
    /// content produced by `build`, then push it (or its children, when the
    /// group turns out to be trivial) onto `out`.
    pub(crate) fn with_group(
        &mut self,
        node: NodeId,
        st: &State,
        extra: Affine2,
        out: &mut Vec<Node>,
        build: impl FnOnce(&mut Self, &State, &mut Vec<Node>),
    ) {
        let transform = self.element_transform(st).pre_concat(&extra);
        if !transform.is_valid() {
            return;
        }
        let mut g = Group {
            id: self.attr(node, "id").unwrap_or("").to_string(),
            transform,
            ..Group::default()
        };
        build(self, st, &mut g.children);
        if !st.in_clip {
            g.animations = self.animations(node, st);
        }

        if !st.in_clip {
            g.opacity = st.style.opacity;
            g.blend_mode = st.style.blend_mode;
            g.isolate = st.style.isolate;
        }
        let needs_bbox = st.style.clip_path.is_some()
            || (!st.in_clip && (st.style.mask.is_some() || st.style.filter.is_some()));
        let bbox = if needs_bbox { g.children_bbox() } else { None };

        if let Some(id) = &st.style.clip_path {
            match self.resolve_clip(id, st, bbox) {
                Ref::None => {}
                Ref::Some(c) => g.clip_path = Some(c),
                Ref::Invalid => return,
            }
        }
        if !st.in_clip {
            if let Some(id) = &st.style.mask {
                match self.resolve_mask(id, st, bbox) {
                    Ref::None => {}
                    Ref::Some(m) => g.mask = Some(m),
                    Ref::Invalid => return,
                }
            }
            if let Some(f) = st.style.filter.clone() {
                match crate::filter::resolve_filters(self, &f, st, bbox) {
                    Ref::None => {}
                    Ref::Some(fs) => g.filters = fs,
                    Ref::Invalid => return,
                }
            }
        }
        if g.opacity <= 0.0 && g.filters.is_empty() {
            return;
        }
        fold_opacity(&mut g);
        push_group(out, g);
    }

    /// The SMIL animations among `node`'s children, read in `st`.
    fn animations(&mut self, node: NodeId, st: &State) -> Vec<Arc<Animation>> {
        use crate::animate as a;
        let animates = |k: NodeId| {
            matches!(
                self.sd.doc.element_name(k),
                Some("animate" | "set" | "animateTransform")
            )
        };
        // Most elements hold no animation: nothing to gather.
        if !self.sd.doc.element_children(node).any(animates) {
            return Vec::new();
        }
        let kids: Vec<NodeId> = self.sd.doc.element_children(node).collect();
        let mut out = Vec::new();
        for k in kids {
            let Some(kind) = self.name(k) else { continue };
            if !matches!(kind, "animate" | "set" | "animateTransform") {
                continue;
            }
            let sd = self.sd;
            let attr = |n: &str| sd.doc.attr(k, n);
            let attribute = attr("attributeName").map(str::trim).unwrap_or("");
            let target = if kind == "animateTransform" {
                AnimTarget::Transform(a::kind_of(attr("type")))
            } else {
                match a::target_of(attribute) {
                    Some(t) => t,
                    None => continue,
                }
            };
            let mode = match (kind, attr("calcMode").map(str::trim)) {
                ("set", _) | (_, Some("discrete")) => CalcMode::Discrete,
                (_, Some("spline")) => CalcMode::Spline,
                _ => CalcMode::Linear,
            };
            // The values as written: `values`, else `from`, `to` and `by`.
            let written: Vec<String> = match (kind, attr("values")) {
                ("set", _) => attr("to").map(|t| vec![t.to_string()]).unwrap_or_default(),
                (_, Some(v)) => v
                    .split(';')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect(),
                _ => {
                    let (from, to, by) = (attr("from"), attr("to"), attr("by"));
                    let mut v = Vec::new();
                    match from {
                        Some(f) => v.push(f.to_string()),
                        // From the element's own value.
                        None => v.push(String::new()),
                    }
                    match (to, by) {
                        (Some(t), _) => v.push(t.to_string()),
                        (None, Some(b)) => v.push(format!("+{b}")),
                        _ => {}
                    }
                    v
                }
            };
            if written.is_empty() {
                continue;
            }
            let Some(values) = self.anim_values(node, st, target, attribute, &written) else {
                continue;
            };
            let count = values_len(&values);
            let dur = attr("dur").and_then(a::clock).filter(|d| *d > 0.0);
            let repeat = match attr("repeatCount").map(str::trim) {
                Some("indefinite") => f32::INFINITY,
                Some(n) => n.parse().ok().filter(|n: &f32| *n > 0.0).unwrap_or(1.0),
                None => 1.0,
            };
            let repeat_dur = match attr("repeatDur").map(str::trim) {
                Some("indefinite") => Some(f32::INFINITY),
                Some(d) => a::clock(d),
                None => None,
            };
            // A repeat with no count but a duration repeats for it.
            let repeat = if attr("repeatCount").is_none() && repeat_dur.is_some() {
                f32::INFINITY
            } else {
                repeat
            };
            out.push(Arc::new(Animation {
                target,
                key_times: a::key_times(attr("keyTimes"), mode, count),
                key_splines: a::splines(attr("keySplines")),
                values,
                mode,
                begin: a::begin(attr("begin")),
                dur: dur.unwrap_or(f32::INFINITY),
                repeat,
                repeat_dur,
                freeze: attr("fill").map(str::trim) == Some("freeze"),
                additive: attr("additive").map(str::trim) == Some("sum"),
            }));
        }
        out
    }

    /// The values `written` read as `target`'s: an empty one the element's
    /// own, a `+by` one the first plus it.
    fn anim_values(
        &mut self,
        node: NodeId,
        st: &State,
        target: AnimTarget,
        attribute: &str,
        written: &[String],
    ) -> Option<AnimValues> {
        use crate::animate as a;
        match target {
            AnimTarget::Transform(kind) => {
                let own = match kind {
                    TransformKind::Scale => [1.0, 1.0, 0.0],
                    _ => [0.0; 3],
                };
                let mut v = Vec::new();
                for w in written {
                    v.push(match w.strip_prefix('+') {
                        _ if w.is_empty() => own,
                        Some(by) => {
                            let b = a::transform_value(kind, by)?;
                            let f = v.first().copied().unwrap_or(own);
                            [f[0] + b[0], f[1] + b[1], f[2] + b[2]]
                        }
                        None => a::transform_value(kind, w)?,
                    });
                }
                Some(AnimValues::Numbers(v))
            }
            AnimTarget::Fill | AnimTarget::Stroke => {
                let spec = if target == AnimTarget::Fill {
                    &st.style.fill
                } else {
                    &st.style.stroke
                };
                let own = match spec {
                    PaintSpec::Color(c) => *c,
                    PaintSpec::CurrentColor => st.style.color,
                    _ => Color::BLACK,
                };
                let v = written
                    .iter()
                    .map(|w| {
                        if w.is_empty() {
                            Some(own)
                        } else if w.trim() == "currentColor" {
                            Some(st.style.color)
                        } else {
                            a::color_value(w)
                        }
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(AnimValues::Colors(v))
            }
            AnimTarget::Data => {
                let name = self.name(node)?;
                if !is_shape(name) {
                    return None;
                }
                let mut v = Vec::new();
                for w in written {
                    if !w.is_empty() {
                        self.overrides
                            .push((node, attribute.to_string(), w.clone()));
                    }
                    let outline = self.shape_outline(node, name, st);
                    if !w.is_empty() {
                        self.overrides.pop();
                    }
                    v.push(Arc::new(outline?.0));
                }
                Some(AnimValues::Paths(v))
            }
            _ => {
                let own = match target {
                    AnimTarget::Opacity => st.style.opacity,
                    AnimTarget::FillOpacity => st.style.fill_opacity,
                    AnimTarget::StrokeOpacity => st.style.stroke_opacity,
                    _ => st.resolve(st.style.stroke_width, Axis::Diag),
                };
                let mut v: Vec<[f32; 3]> = Vec::new();
                for w in written {
                    v.push(match w.strip_prefix('+') {
                        _ if w.is_empty() => [own, 0.0, 0.0],
                        Some(by) => {
                            let b = a::number_value(target, by)?[0];
                            [v.first().map_or(own, |f| f[0]) + b, 0.0, 0.0]
                        }
                        None => a::number_value(target, w)?,
                    });
                }
                Some(AnimValues::Numbers(v))
            }
        }
    }

    fn convert_nested_svg(
        &mut self,
        node: NodeId,
        use_node: Option<NodeId>,
        st: &State,
        out: &mut Vec<Node>,
    ) {
        let x = self.length(node, "x", st, Axis::X, Length::ZERO);
        let y = self.length(node, "y", st, Axis::Y, Length::ZERO);
        let full_w = Length::new(100.0, Unit::Percent);
        let dim = |c: &Self, name: &str, axis| {
            use_node
                .and_then(|u| c.opt_length(u, name, st, axis))
                .unwrap_or_else(|| c.length(node, name, st, axis, full_w))
        };
        let w = dim(self, "width", Axis::X);
        let h = dim(self, "height", Axis::Y);
        self.viewport_element(node, st, Rect::new(x, y, w, h), out);
    }

    /// `<svg>`/`<symbol>` content placed into viewport `rect`.
    fn viewport_element(&mut self, node: NodeId, st: &State, rect: Rect, out: &mut Vec<Node>) {
        if !rect.has_area() {
            return;
        }
        let view_box = self.attr(node, "viewBox").and_then(syntax::parse_view_box);
        if view_box.is_some_and(|v| !v.has_area()) {
            return;
        }
        let aspect = self
            .attr(node, "preserveAspectRatio")
            .map(syntax::parse_aspect)
            .unwrap_or_default();
        let inner_ts = Affine2::translate(rect.x, rect.y).pre_concat(
            &view_box.map_or(Affine2::IDENTITY, |vb| {
                syntax::view_box_transform(vb, aspect, rect.w, rect.h)
            }),
        );
        let mut inner_st = st.clone();
        inner_st.vp = view_box.map_or((rect.w, rect.h), |v| (v.w, v.h));
        let clip = !st.style.overflow_visible;
        self.with_group(node, st, Affine2::IDENTITY, out, |c, _, kids| {
            let mut inner = Group {
                transform: inner_ts,
                ..Group::default()
            };
            c.convert_children(node, &inner_st, &mut inner.children);
            if clip && !inner.children.is_empty() {
                let viewport = Group {
                    clip_path: Some(Arc::new(rect_clip(rect))),
                    children: vec![Node::Group(Box::new(inner))],
                    ..Group::default()
                };
                kids.push(Node::Group(Box::new(viewport)));
            } else {
                push_group(kids, inner);
            }
        });
    }

    fn convert_use(&mut self, node: NodeId, st: &State, out: &mut Vec<Node>) {
        let Some(target) = self.sd.href(node) else {
            self.convert_external_use(node, st, out);
            return;
        };
        if !self.can_expand(target) || self.is_ancestor(target, node) {
            return;
        }
        let Some(tname) = self.name(target) else {
            return;
        };
        if st.in_clip && !is_shape(tname) {
            return;
        }
        let x = self.length(node, "x", st, Axis::X, Length::ZERO);
        let y = self.length(node, "y", st, Axis::Y, Length::ZERO);
        self.stack.push(target);
        self.with_group(
            node,
            st,
            Affine2::translate(x, y),
            out,
            |c, st, kids| match tname {
                "symbol" => {
                    if !c.conditions_pass(target) {
                        return;
                    }
                    let style = Style::compute(&st.style, c.sd, target);
                    if !style.display {
                        return;
                    }
                    let sst = State {
                        style,
                        ..st.clone()
                    };
                    let full = Length::new(100.0, Unit::Percent);
                    let w = c
                        .opt_length(node, "width", st, Axis::X)
                        .unwrap_or_else(|| c.length(target, "width", st, Axis::X, full));
                    let h = c
                        .opt_length(node, "height", st, Axis::Y)
                        .unwrap_or_else(|| c.length(target, "height", st, Axis::Y, full));
                    // Its viewport sits at its own x and y (SVG 2).
                    let sx = c.length(target, "x", st, Axis::X, Length::ZERO);
                    let sy = c.length(target, "y", st, Axis::Y, Length::ZERO);
                    c.viewport_element(target, &sst, Rect::new(sx, sy, w, h), kids);
                }
                "svg" => {
                    let style = Style::compute(&st.style, c.sd, target);
                    if !style.display {
                        return;
                    }
                    let sst = State {
                        style,
                        ..st.clone()
                    };
                    c.convert_nested_svg(target, Some(node), &sst, kids);
                }
                _ => c.convert_element(target, st, kids),
            },
        );
        self.stack.pop();
    }

    /// An external resource `href` names, as an image's data, its kind
    /// sniffed: read through the host's resources and charged to the data
    /// budget.
    fn fetch_image(&mut self, href: &str) -> Option<crate::data_url::DataUrl> {
        let bytes = self.fetch(href)?;
        let mime = if bytes.trim_ascii_start().starts_with(b"<") || crate::gzip::is_gzip(&bytes) {
            "image/svg+xml"
        } else {
            ""
        };
        Some(crate::data_url::DataUrl {
            mime: mime.to_string(),
            bytes,
        })
    }

    /// The bytes the host's resources give for `href`, charged to the data
    /// budget; `None` past it, without resources, or for one they lack.
    fn fetch(&mut self, href: &str) -> Option<Vec<u8>> {
        let bytes = self.resources?.fetch(href.trim())?;
        if bytes.len() > self.budget.data {
            return None;
        }
        self.budget.data -= bytes.len();
        Some(bytes)
    }

    /// A `<use>` of an element in another document (`icons.svg#star`): the
    /// document read through the host's resources, once, and the element
    /// converted from it in place of the `<use>`.
    fn convert_external_use(&mut self, node: NodeId, st: &State, out: &mut Vec<Node>) {
        let Some(href) = self.attr(node, "href") else {
            return;
        };
        let Some((file, id)) = href.trim().split_once('#') else {
            return;
        };
        if file.is_empty() || id.is_empty() || self.resources.is_none() {
            return;
        }
        let doc = match self.fetched.iter().find(|(f, _)| f == file) {
            Some((_, doc)) => doc.clone(),
            None => {
                let doc = self
                    .fetch(file)
                    .and_then(|bytes| crate::tree::styled(&bytes).ok())
                    .map(std::rc::Rc::new);
                self.fetched.push((file.to_string(), doc.clone()));
                doc
            }
        };
        let Some(doc) = doc else {
            return;
        };
        let Some(target) = doc.by_id(id) else {
            return;
        };
        let Some(tname) = doc.doc.element_name(target) else {
            return;
        };
        if st.in_clip && !is_shape(tname) {
            return;
        }
        let x = self.length(node, "x", st, Axis::X, Length::ZERO);
        let y = self.length(node, "y", st, Axis::Y, Length::ZERO);
        let size = [
            self.opt_length(node, "width", st, Axis::X),
            self.opt_length(node, "height", st, Axis::Y),
        ];
        self.with_group(node, st, Affine2::translate(x, y), out, |c, st, kids| {
            let mut other = Converter {
                sd: &doc,
                stack: vec![target],
                budget: c.budget,
                overrides: Vec::new(),
                resources: c.resources,
                fetched: Vec::new(),
            };
            match tname {
                "symbol" => {
                    let style = Style::compute(&st.style, &doc, target);
                    if style.display {
                        let sst = State {
                            style,
                            ..st.clone()
                        };
                        let full = Length::new(100.0, Unit::Percent);
                        let w = size[0]
                            .unwrap_or_else(|| other.length(target, "width", st, Axis::X, full));
                        let h = size[1]
                            .unwrap_or_else(|| other.length(target, "height", st, Axis::Y, full));
                        let sx = other.length(target, "x", st, Axis::X, Length::ZERO);
                        let sy = other.length(target, "y", st, Axis::Y, Length::ZERO);
                        other.viewport_element(target, &sst, Rect::new(sx, sy, w, h), kids);
                    }
                }
                _ => other.convert_element(target, st, kids),
            }
            c.budget = other.budget;
        });
    }

    fn is_ancestor(&self, a: NodeId, mut n: NodeId) -> bool {
        while let Some(p) = self.sd.doc.nodes[n].parent {
            if p == a {
                return true;
            }
            n = p;
        }
        a == n
    }

    pub(crate) fn convert_image(&mut self, node: NodeId, st: &State, out: &mut Vec<Node>) {
        if !st.style.visible {
            return;
        }
        let Some(href) = self.attr(node, "href") else {
            return;
        };
        // Each drawing of the image decodes its URL again.
        if href.len() > self.budget.data {
            return;
        }
        self.budget.data -= href.len();
        let Some(data) = crate::data_url::decode(href).or_else(|| self.fetch_image(href)) else {
            return;
        };
        let x = self.length(node, "x", st, Axis::X, Length::ZERO);
        let y = self.length(node, "y", st, Axis::Y, Length::ZERO);
        let aspect = self
            .attr(node, "preserveAspectRatio")
            .map(syntax::parse_aspect)
            .unwrap_or_default();

        if data.mime.contains("svg") || data.bytes.trim_ascii_start().starts_with(b"<") {
            // Nested SVG documents are fully converted and inlined.
            let Ok(tree) = Tree::from_data_within(&data.bytes, &mut self.budget, self.resources)
            else {
                return;
            };
            let (iw, ih) = tree.size;
            let w = self.opt_length(node, "width", st, Axis::X).unwrap_or(iw);
            let h = self.opt_length(node, "height", st, Axis::Y).unwrap_or(ih);
            let rect = Rect::new(x, y, w, h);
            if !rect.has_area() {
                return;
            }
            let ts = Affine2::translate(x, y).pre_concat(&syntax::view_box_transform(
                Rect::new(0.0, 0.0, iw, ih),
                aspect,
                w,
                h,
            ));
            self.with_group(node, st, Affine2::IDENTITY, out, |_, _, kids| {
                let inner = Group {
                    transform: ts,
                    children: vec![Node::Group(Box::new(tree.root))],
                    ..Group::default()
                };
                kids.push(Node::Group(Box::new(Group {
                    clip_path: Some(Arc::new(rect_clip(rect))),
                    children: vec![Node::Group(Box::new(inner))],
                    ..Group::default()
                })));
            });
            return;
        }

        let Some((kind, (iw, ih))) = crate::data_url::sniff_image(data.bytes) else {
            return;
        };
        let w = self
            .opt_length(node, "width", st, Axis::X)
            .unwrap_or(iw as f32);
        let h = self
            .opt_length(node, "height", st, Axis::Y)
            .unwrap_or(ih as f32);
        let viewport = Rect::new(x, y, w, h);
        if !viewport.has_area() || iw == 0 || ih == 0 {
            return;
        }
        // Fit the intrinsic size into the viewport per preserveAspectRatio;
        // the renderer clips to `view_rect ∩ viewport`.
        let ts =
            syntax::view_box_transform(Rect::new(0.0, 0.0, iw as f32, ih as f32), aspect, w, h);
        let fitted = Rect::new(x + ts.e, y + ts.f, iw as f32 * ts.a, ih as f32 * ts.d);
        let pixelated = st.style.pixelated;
        let id = self.attr(node, "id").unwrap_or("").to_string();
        self.with_group(node, st, Affine2::IDENTITY, out, |_, _, kids| {
            let img = Node::Image(Box::new(Image {
                id,
                view_rect: fitted,
                kind,
                pixelated,
            }));
            if aspect.slice {
                kids.push(Node::Group(Box::new(Group {
                    clip_path: Some(Arc::new(rect_clip(viewport))),
                    children: vec![img],
                    ..Group::default()
                })));
            } else {
                kids.push(img);
            }
        });
    }

    /// Outline of a basic shape or `<path>`, plus marker vertex spans.
    pub(crate) fn shape_outline(
        &self,
        node: NodeId,
        name: &str,
        st: &State,
    ) -> Option<(PathData, Vec<CmdSpan>)> {
        let z = Length::ZERO;
        let mut p = PathData::new();
        match name {
            "rect" => {
                let x = self.length(node, "x", st, Axis::X, z);
                let y = self.length(node, "y", st, Axis::Y, z);
                let w = self.length(node, "width", st, Axis::X, z);
                let h = self.length(node, "height", st, Axis::Y, z);
                if !(w > 0.0 && h > 0.0) {
                    return None;
                }
                let rx = self
                    .opt_length(node, "rx", st, Axis::X)
                    .filter(|v| *v >= 0.0);
                let ry = self
                    .opt_length(node, "ry", st, Axis::Y)
                    .filter(|v| *v >= 0.0);
                let (rx, ry) = match (rx, ry) {
                    (None, None) => (0.0, 0.0),
                    (Some(rx), None) => (rx, rx),
                    (None, Some(ry)) => (ry, ry),
                    (Some(rx), Some(ry)) => (rx, ry),
                };
                p.push_rounded_rect(Rect::new(x, y, w, h), rx.min(w / 2.0), ry.min(h / 2.0));
                let spans = path_data::simple_spans(&p);
                Some((p, spans))
            }
            "circle" => {
                let cx = self.length(node, "cx", st, Axis::X, z);
                let cy = self.length(node, "cy", st, Axis::Y, z);
                let r = self.length(node, "r", st, Axis::Diag, z);
                if r.is_nan() || r <= 0.0 {
                    return None;
                }
                p.push_ellipse(cx, cy, r, r);
                Some((p, Vec::new()))
            }
            "ellipse" => {
                let cx = self.length(node, "cx", st, Axis::X, z);
                let cy = self.length(node, "cy", st, Axis::Y, z);
                let rx = self
                    .opt_length(node, "rx", st, Axis::X)
                    .filter(|v| *v >= 0.0);
                let ry = self
                    .opt_length(node, "ry", st, Axis::Y)
                    .filter(|v| *v >= 0.0);
                let (rx, ry) = match (rx, ry) {
                    (Some(rx), Some(ry)) => (rx, ry),
                    (Some(r), None) | (None, Some(r)) => (r, r),
                    (None, None) => return None,
                };
                if !(rx > 0.0 && ry > 0.0) {
                    return None;
                }
                p.push_ellipse(cx, cy, rx, ry);
                Some((p, Vec::new()))
            }
            "line" => {
                let x1 = self.length(node, "x1", st, Axis::X, z);
                let y1 = self.length(node, "y1", st, Axis::Y, z);
                let x2 = self.length(node, "x2", st, Axis::X, z);
                let y2 = self.length(node, "y2", st, Axis::Y, z);
                p.move_to(x1, y1);
                p.line_to(x2, y2);
                let spans = path_data::simple_spans(&p);
                Some((p, spans))
            }
            "polyline" | "polygon" => {
                let pts = syntax::parse_number_list(self.raw(node, "points")?);
                if pts.len() < 4 {
                    return None;
                }
                for (i, &[x, y]) in pts.as_chunks::<2>().0.iter().enumerate() {
                    if i == 0 {
                        p.move_to(x, y);
                    } else {
                        p.line_to(x, y);
                    }
                }
                if name == "polygon" {
                    p.close();
                }
                let spans = path_data::simple_spans(&p);
                Some((p, spans))
            }
            "path" => {
                let d = self.raw(node, "d")?;
                let d = d.trim();
                let d = match d.strip_prefix("path(") {
                    Some(rest) => rest
                        .trim_end()
                        .strip_suffix(')')?
                        .trim()
                        .trim_matches(|c| c == '"' || c == '\''),
                    None => d,
                };
                let (p, spans) = path_data::parse_path(d);
                (p.len() >= 2).then_some((p, spans))
            }
            _ => None,
        }
    }

    fn convert_shape(&mut self, node: NodeId, name: &str, st: &State, out: &mut Vec<Node>) {
        let Some((data, spans)) = self.shape_outline(node, name, st) else {
            return;
        };
        let id = self.attr(node, "id").unwrap_or("").to_string();
        if st.in_clip {
            if st.style.visible {
                out.push(Node::Path(Box::new(Path {
                    id,
                    data: Arc::new(data),
                    fill: Some(Fill {
                        paint: Paint::Color(Color::BLACK),
                        opacity: 1.0,
                        rule: st.style.clip_rule,
                    }),
                    stroke: None,
                    anti_alias: st.style.anti_alias,
                    text: false,
                })));
            }
            return;
        }
        let bbox = data.bounds();
        let fill = self.resolve_fill(st, bbox);
        let mut stroke = self.resolve_stroke(st, bbox);
        // An author's `pathLength` measures the dashes: they scale by the
        // path's own length over it, without end for a zero one.
        if let Some(s) = stroke.as_mut()
            && let Some(dashes) = s.dasharray.as_mut()
            && let Some(length) = self
                .attr(node, "pathLength")
                .and_then(syntax::parse_number)
                .filter(|l| *l >= 0.0)
        {
            let scale = if length > 0.0 {
                crate::text::flatten(&data).last().map_or(0.0, |p| p.1) / length
            } else {
                1e9
            };
            dashes.iter_mut().for_each(|d| *d *= scale);
            s.dashoffset *= scale;
        }
        let data = Arc::new(data);
        let markers = if matches!(name, "path" | "line" | "polyline" | "polygon") {
            crate::marker::convert_markers(self, &data, &spans, st, &fill, &stroke)
        } else {
            Vec::new()
        };
        let visible = st.style.visible;
        let make = |fill: Option<Fill>, stroke: Option<Stroke>| {
            Node::Path(Box::new(Path {
                id: id.clone(),
                data: data.clone(),
                fill,
                stroke,
                anti_alias: st.style.anti_alias,
                text: false,
            }))
        };
        let order = st.style.paint_order;
        let mut markers = Some(markers);
        if order[0] == PaintLayer::Fill && order[1] == PaintLayer::Stroke {
            if visible && (fill.is_some() || stroke.is_some()) {
                out.push(make(fill, stroke));
            }
            out.extend(markers.take().into_iter().flatten());
            return;
        }
        for layer in order {
            match layer {
                PaintLayer::Fill if visible && fill.is_some() => out.push(make(fill.clone(), None)),
                PaintLayer::Stroke if visible && stroke.is_some() => {
                    out.push(make(None, stroke.clone()))
                }
                PaintLayer::Markers => out.extend(markers.take().into_iter().flatten()),
                _ => {}
            }
        }
    }

    pub(crate) fn resolve_fill(&mut self, st: &State, bbox: Option<Rect>) -> Option<Fill> {
        let paint = self.resolve_paint(&st.style.fill, st, bbox)?;
        Some(Fill {
            paint,
            opacity: st.style.fill_opacity,
            rule: st.style.fill_rule,
        })
    }

    pub(crate) fn resolve_stroke(&mut self, st: &State, bbox: Option<Rect>) -> Option<Stroke> {
        let width = st.resolve(st.style.stroke_width, Axis::Diag);
        if !(width > 0.0 && width.is_finite()) {
            return None;
        }
        let paint = self.resolve_paint(&st.style.stroke, st, bbox)?;
        let dasharray = st.style.dasharray.as_ref().and_then(|list| {
            let mut d: Vec<f32> = list.iter().map(|l| st.resolve(*l, Axis::Diag)).collect();
            if d.len() % 2 == 1 {
                d.extend_from_within(..);
            }
            let sum: f32 = d.iter().sum();
            (sum > 0.0 && sum.is_finite()).then_some(d)
        });
        Some(Stroke {
            paint,
            opacity: st.style.stroke_opacity,
            width,
            cap: st.style.linecap,
            join: st.style.linejoin,
            miter_limit: st.style.miterlimit,
            dashoffset: if dasharray.is_some() {
                st.resolve(st.style.dashoffset, Axis::Diag)
            } else {
                0.0
            },
            dasharray,
            non_scaling: st.style.non_scaling_stroke,
        })
    }

    fn resolve_paint(&mut self, spec: &PaintSpec, st: &State, bbox: Option<Rect>) -> Option<Paint> {
        match spec {
            PaintSpec::None => None,
            PaintSpec::Color(c) => Some(Paint::Color(*c)),
            PaintSpec::CurrentColor => Some(Paint::Color(st.style.color)),
            PaintSpec::ContextFill => st.context.as_ref().and_then(|c| c.0.clone()),
            PaintSpec::ContextStroke => st.context.as_ref().and_then(|c| c.1.clone()),
            PaintSpec::Url(id, fallback) => {
                let server = self.sd.by_id(id).and_then(|n| Some((n, self.name(n)?)));
                match server {
                    Some((n, "linearGradient" | "radialGradient")) => {
                        crate::paint::gradient(self, n, st, bbox)
                    }
                    Some((n, "pattern")) => crate::paint::pattern(self, n, st, bbox),
                    _ => fallback
                        .as_ref()
                        .and_then(|f| self.resolve_paint(f, st, bbox)),
                }
            }
        }
    }

    fn resolve_clip(&mut self, id: &str, st: &State, bbox: Option<Rect>) -> Ref<Arc<ClipPath>> {
        let Some(cp) = self.sd.by_id(id) else {
            return Ref::None;
        };
        if self.name(cp) != Some("clipPath") {
            return Ref::None;
        }
        if !self.can_expand(cp) {
            return Ref::Invalid;
        }
        let cstyle = self.sd.style_from_ancestors(cp);
        // The transform applies in the clipped element's user space, past
        // the bounding box's mapping.
        let mut transform = about_origin(cstyle.transform, cstyle.transform_origin, st);
        if self.attr(cp, "clipPathUnits") == Some("objectBoundingBox") {
            let Some(b) = bbox.filter(|r| r.has_area()) else {
                return Ref::Invalid;
            };
            transform = transform.pre_concat(&bbox_transform(b));
        }
        if !transform.is_valid() {
            return Ref::Invalid;
        }
        self.stack.push(cp);
        let cst = State {
            style: cstyle.clone(),
            vp: st.vp,
            in_clip: true,
            context: None,
        };
        let mut root = Group::default();
        self.convert_children(cp, &cst, &mut root.children);
        let nested = match &cstyle.clip_path {
            Some(nid) => match self.resolve_clip(nid, st, bbox) {
                Ref::None => None,
                Ref::Some(c) => Some(c),
                Ref::Invalid => {
                    self.stack.pop();
                    return Ref::Invalid;
                }
            },
            None => None,
        };
        self.stack.pop();
        Ref::Some(Arc::new(ClipPath {
            id: id.to_string(),
            transform,
            clip_path: nested,
            root,
        }))
    }

    fn resolve_mask(&mut self, id: &str, st: &State, bbox: Option<Rect>) -> Ref<Arc<Mask>> {
        let Some(m) = self.sd.by_id(id) else {
            return Ref::None;
        };
        if self.name(m) != Some("mask") {
            return Ref::None;
        }
        if !self.can_expand(m) {
            return Ref::Invalid;
        }
        let mstyle = self.sd.style_from_ancestors(m);
        let obb_units = self.attr(m, "maskUnits") != Some("userSpaceOnUse");
        let obb_content = self.attr(m, "maskContentUnits") == Some("objectBoundingBox");
        let mut mst = State {
            style: mstyle.clone(),
            vp: st.vp,
            in_clip: false,
            context: None,
        };
        let rect = if obb_units {
            let Some(b) = bbox.filter(|r| r.has_area()) else {
                return Ref::Invalid;
            };
            let f = |name: &str, d: f32| self.attr(m, name).and_then(obb_fraction).unwrap_or(d);
            Rect::new(
                b.x + f("x", -0.1) * b.w,
                b.y + f("y", -0.1) * b.h,
                f("width", 1.2) * b.w,
                f("height", 1.2) * b.h,
            )
        } else {
            let pc = |n: f32| Length::new(n, Unit::Percent);
            Rect::new(
                self.length(m, "x", &mst, Axis::X, pc(-10.0)),
                self.length(m, "y", &mst, Axis::Y, pc(-10.0)),
                self.length(m, "width", &mst, Axis::X, pc(120.0)),
                self.length(m, "height", &mst, Axis::Y, pc(120.0)),
            )
        };
        if !rect.has_area() {
            return Ref::Invalid;
        }
        self.stack.push(m);
        let mut content = Group::default();
        if obb_content {
            let Some(b) = bbox.filter(|r| r.has_area()) else {
                self.stack.pop();
                return Ref::Invalid;
            };
            content.transform = bbox_transform(b);
            mst.vp = (1.0, 1.0);
        }
        self.convert_children(m, &mst, &mut content.children);
        let nested = match &mstyle.mask {
            Some(nid) => match self.resolve_mask(nid, st, bbox) {
                Ref::None => None,
                Ref::Some(x) => Some(x),
                Ref::Invalid => {
                    self.stack.pop();
                    return Ref::Invalid;
                }
            },
            None => None,
        };
        self.stack.pop();
        let mut root = Group::default();
        push_group(&mut root.children, content);
        Ref::Some(Arc::new(Mask {
            id: id.to_string(),
            rect,
            kind: mstyle.mask_type,
            mask: nested,
            root,
        }))
    }
}

/// `t` about the point `origin` (a `transform-origin`, its percentages of
/// `st`'s viewport) rather than about the origin.
pub(crate) fn about_origin(t: Affine2, origin: Option<(Length, Length)>, st: &State) -> Affine2 {
    match origin {
        Some((ox, oy)) if !t.is_identity() => {
            let (ox, oy) = (st.resolve(ox, Axis::X), st.resolve(oy, Axis::Y));
            Affine2::translate(ox, oy)
                .pre_concat(&t)
                .pre_concat(&Affine2::translate(-ox, -oy))
        }
        _ => t,
    }
}

/// An `objectBoundingBox`-units value: a fraction (`0.5`) or percent (`50%`).
pub(crate) fn obb_fraction(s: &str) -> Option<f32> {
    let l = syntax::parse_length(s)?;
    Some(match l.unit {
        Unit::Percent => l.n / 100.0,
        _ => l.resolve(16.0, 1.0),
    })
}

/// A clip path consisting of one rectangle (viewport clipping).
pub(crate) fn rect_clip(r: Rect) -> ClipPath {
    ClipPath {
        id: String::new(),
        transform: Affine2::IDENTITY,
        clip_path: None,
        root: Group {
            children: vec![Node::Path(Box::new(Path {
                id: String::new(),
                data: Arc::new(PathData::from_rect(r)),
                fill: Some(Fill {
                    paint: Paint::Color(Color::BLACK),
                    opacity: 1.0,
                    rule: FillRule::NonZero,
                }),
                stroke: None,
                anti_alias: true,
                text: false,
            }))],
            ..Group::default()
        },
    }
}

/// Fold a plain group opacity into a lone single-paint path child: identical
/// output without an offscreen layer.
fn fold_opacity(g: &mut Group) {
    if g.opacity >= 1.0
        || !g.animations.is_empty()
        || g.clip_path.is_some()
        || g.mask.is_some()
        || !g.filters.is_empty()
        || g.blend_mode != BlendMode::Normal
        || g.isolate
        || g.children.len() != 1
    {
        return;
    }
    if let Node::Path(p) = &mut g.children[0] {
        match (&mut p.fill, &mut p.stroke) {
            (Some(f), None) => f.opacity *= g.opacity,
            (None, Some(s)) => s.opacity *= g.opacity,
            _ => return,
        }
        g.opacity = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document drawing, as a `data:` URL image, one holding three rects.
    fn nesting() -> String {
        let inner = "<svg xmlns='http://www.w3.org/2000/svg'>\
                     <rect width='1' height='1'/><rect width='1' height='1'/>\
                     <rect width='1' height='1'/></svg>"
            .replace('<', "%3C")
            .replace('>', "%3E");
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image width="10" height="10" href="data:image/svg+xml,{inner}"/></svg>"#
        )
    }

    /// The paths `outer` draws within `budget`, and the budget left.
    fn drawn(outer: &str, mut budget: Budget) -> (usize, Budget) {
        let tree = Tree::from_data_within(outer.as_bytes(), &mut budget, None).unwrap();
        let mut paths = 0;
        tree.root
            .for_each_path(&Affine2::IDENTITY, &mut |_, _| paths += 1);
        (paths, budget)
    }

    /// The paths and images `tree` draws, and the bounds of its paths.
    fn contents(tree: &Tree) -> (usize, usize, Rect) {
        fn images(g: &Group) -> usize {
            g.children
                .iter()
                .map(|n| match n {
                    Node::Group(g) => images(g),
                    Node::Image(_) => 1,
                    Node::Path(_) => 0,
                })
                .sum()
        }
        let (mut paths, mut bounds) = (0, None::<Rect>);
        tree.root.for_each_path(&Affine2::IDENTITY, &mut |p, ts| {
            paths += 1;
            let b = p.data.bounds_with(ts).unwrap_or_default();
            bounds = Some(bounds.map_or(b, |a| a.union(b)));
        });
        (paths, images(&tree.root), bounds.unwrap_or_default())
    }

    #[test]
    fn external_resources_are_read_through_the_hosts_resources() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x04\0\0\0\x02\x08\x06\0\0\0".to_vec();
        let icons = b"<svg xmlns='http://www.w3.org/2000/svg'><defs>\
            <symbol id='star' viewBox='0 0 10 10'><rect width='10' height='10'/></symbol>\
            <rect id='dot' width='2' height='2'/></defs></svg>"
            .to_vec();
        let fetch = |href: &str| match href {
            "photo.png" => Some(png.clone()),
            "icons.svg" => Some(icons.clone()),
            _ => None,
        };
        let doc = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <image href="photo.png" width="4" height="2"/>
            <use href="icons.svg#star" x="50" y="50" width="20" height="20"/>
            <use href="icons.svg#dot" x="10" y="80"/>
            <use href="icons.svg#none"/>
            <use href="missing.svg#star"/>
        </svg>"#;
        let tree = Tree::from_data_with(doc, Some(&fetch)).unwrap();
        let (paths, images, bounds) = contents(&tree);
        assert_eq!(
            (paths, images),
            (2, 1),
            "the symbol, the rect and the image"
        );
        assert_eq!(bounds, Rect::new(10.0, 50.0, 60.0, 32.0));
        // Without resources only the document's own elements are read.
        let tree = Tree::from_data(doc).unwrap();
        assert_eq!(contents(&tree).0 + contents(&tree).1, 0);
    }

    #[test]
    fn a_nested_document_spends_the_budget_of_the_one_drawing_it() {
        let outer = nesting();
        let (paths, left) = drawn(
            &outer,
            Budget {
                elements: 100,
                ..Budget::FULL
            },
        );
        assert_eq!(paths, 3);
        // The image and its three rects.
        assert_eq!(left.elements, 96);
        let (paths, left) = drawn(
            &outer,
            Budget {
                elements: 3,
                ..Budget::FULL
            },
        );
        assert_eq!(paths, 2, "the image and two rects fit");
        assert_eq!(left.elements, 0);
    }

    #[test]
    fn an_image_past_the_data_budget_is_not_decoded() {
        let outer = nesting();
        let (paths, left) = drawn(
            &outer,
            Budget {
                data: 16,
                ..Budget::FULL
            },
        );
        assert_eq!(paths, 0);
        assert_eq!(left.data, 16);
    }

    #[test]
    fn nesting_past_the_depth_left_is_not_converted_and_the_depth_comes_back() {
        let mut outer = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
        for _ in 0..5 {
            outer.push_str("<g><rect width='1' height='1'/>");
        }
        outer.push_str(&"</g>".repeat(5));
        outer.push_str("</svg>");
        let depth = |depth| Budget {
            depth,
            ..Budget::FULL
        };
        // Each group takes a level and its rect the next.
        let (paths, left) = drawn(&outer, depth(3));
        assert_eq!(paths, 2);
        assert_eq!(left.depth, 3, "a converted level gives its depth back");
        assert_eq!(drawn(&outer, Budget::FULL).0, 5);
        // A nested document starts at the depth its image is drawn at.
        assert_eq!(drawn(&nesting(), depth(1)).0, 0);
        assert_eq!(drawn(&nesting(), depth(2)).0, 3);
    }

    /// A document whose `<use>` expands a chain of `links` groups, each
    /// drawing a rect and using the next.
    fn use_chain(links: usize) -> String {
        let mut doc = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg"><defs>"#);
        for i in 0..links {
            doc.push_str(&format!(
                r##"<g id="g{i}"><rect width="1" height="1"/><use href="#g{}"/></g>"##,
                i + 1
            ));
        }
        doc.push_str(r##"</defs><use href="#g0"/></svg>"##);
        doc
    }

    #[test]
    fn a_use_chain_past_the_reference_depth_draws_only_the_links_within_it() {
        // On a stack far short of what expanding all ten thousand links takes.
        let counts = std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(|| [3, 10_000].map(|links| drawn(&use_chain(links), Budget::FULL).0))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(counts, [3, REFERENCE_DEPTH]);
    }
}
