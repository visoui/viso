//! `viso inspect lint`: what in the app's windows a user is likely to stumble
//! on, read from its census and the detail of its nodes.
//!
//! - `unnamed-interactive`: a node that takes focus or acts as a control,
//!   with no label of its own or of anything inside it;
//! - `truncated-text`: a text its box cuts, or that shows less than its
//!   text (lines past its limit, a line ending in an ellipsis);
//! - `low-contrast`: a text whose color, over the backgrounds under it, is
//!   below WCAG's 4.5:1 (3:1 for large text);
//! - `overlap`: two interactive nodes of one layer whose visible boxes cross,
//!   neither inside the other.

use std::collections::HashMap;

use viso_dev_protocol::inspect::{Inspected, Inspection, NodeDetail, Rect};
use viso_schema::{InspectKind, Role};

/// A rule a finding breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    UnnamedInteractive,
    TruncatedText,
    LowContrast,
    Overlap,
}

impl Rule {
    pub(super) fn name(self) -> &'static str {
        match self {
            Rule::UnnamedInteractive => "unnamed-interactive",
            Rule::TruncatedText => "truncated-text",
            Rule::LowContrast => "low-contrast",
            Rule::Overlap => "overlap",
        }
    }
}

/// A node that breaks a rule, by index into the inspection's nodes, with
/// the other node of an overlap.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Finding {
    pub(super) rule: Rule,
    pub(super) node: usize,
    pub(super) other: Option<usize>,
    pub(super) message: String,
}

/// The contrast WCAG asks of body text, and of large text.
const BODY_CONTRAST: f32 = 4.5;
const LARGE_CONTRAST: f32 = 3.0;
/// The font size, in logical pixels, from which a text is large (18pt).
const LARGE_TEXT: f32 = 24.0;
/// How far, in pixels, a box may run past another before it counts.
const SLACK: f32 = 0.5;

/// The roles that act when used.
fn acts(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::CheckBox
            | Role::Slider
            | Role::Radio
            | Role::TextField
            | Role::Tab
            | Role::SecureField
            | Role::SpinButton
            | Role::MenuItem
            | Role::Link
            | Role::MenuItemCheckBox
            | Role::MenuItemRadio
            | Role::ListOption
            | Role::ComboBox
            | Role::EditableComboBox
            | Role::SearchField
            | Role::TreeItem
    )
}

fn interactive(node: &Inspected<'_>) -> bool {
    node.node.focusable || node.node.semantics.as_ref().is_some_and(|s| acts(s.role))
}

fn labelled(node: &Inspected<'_>) -> bool {
    node.node
        .semantics
        .as_ref()
        .and_then(|s| s.label.as_deref())
        .is_some_and(|label| !label.trim().is_empty())
}

/// Every finding of `inspection`, each node's detail by its index there.
pub(super) fn lint<'d>(
    inspection: &Inspection<'_>,
    detail: &dyn Fn(usize) -> Option<&'d NodeDetail>,
) -> Vec<Finding> {
    let nodes = &inspection.nodes;
    let mut findings = Vec::new();
    // Whether a node or anything under it is labelled: children follow
    // their parents, so one pass from the end carries it up.
    let mut named: Vec<bool> = nodes.iter().map(|n| n.node.shown && labelled(n)).collect();
    for at in (0..nodes.len()).rev() {
        if named[at]
            && let Some(parent) = nodes[at].parent
        {
            named[parent] = true;
        }
    }
    for (at, node) in nodes.iter().enumerate() {
        if !node.node.shown {
            continue;
        }
        if interactive(node) && !named[at] {
            let hinted = node
                .node
                .semantics
                .as_ref()
                .and_then(|s| s.hint.as_deref())
                .is_some_and(|hint| !hint.trim().is_empty());
            findings.push(Finding {
                rule: Rule::UnnamedInteractive,
                node: at,
                other: None,
                message: if hinted {
                    "only a hint names it; assistive technology reads a label".into()
                } else {
                    "nothing names it: give it a label, or text inside it".into()
                },
            });
        }
        if node.node.kind != InspectKind::Text {
            continue;
        }
        let Some(own) = detail(at) else { continue };
        if let Some(message) = truncated(own) {
            findings.push(Finding {
                rule: Rule::TruncatedText,
                node: at,
                other: None,
                message,
            });
        }
        if let Some(message) = contrast(nodes, at, own, detail) {
            findings.push(Finding {
                rule: Rule::LowContrast,
                node: at,
                other: None,
                message,
            });
        }
    }
    overlaps(nodes, detail, &mut findings);
    findings
}

/// A property of `detail` in group `group`.
fn property<'a>(detail: &'a NodeDetail, group: &str, name: &str) -> Option<&'a str> {
    detail
        .groups
        .iter()
        .find(|g| g.name == group)?
        .properties
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn size(text: &str) -> Option<(f32, f32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Why the text of `detail` does not show whole, if it does not.
fn truncated(detail: &NodeDetail) -> Option<String> {
    if property(detail, "content", "cut") == Some("true") {
        return Some("it shows less than its text: lines dropped or cut to an ellipsis".into());
    }
    let (w, h) = size(property(detail, "content", "natural")?)?;
    let b = detail.bounds;
    if w > b.w + SLACK || h > b.h + SLACK {
        return Some(format!(
            "its text is {}×{} in a box of {}×{}",
            w.round(),
            h.round(),
            b.w.round(),
            b.h.round()
        ));
    }
    None
}

/// A `#rrggbb[aa]` color, or `transparent`, as straight linear RGBA.
fn color(text: &str) -> Option<[f32; 4]> {
    if text == "transparent" {
        return Some([0.0; 4]);
    }
    let hex = text.strip_prefix('#')?;
    let byte = |at: usize| {
        u8::from_str_radix(hex.get(at..at + 2)?, 16)
            .ok()
            .map(|b| f32::from(b) / 255.0)
    };
    match hex.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 1.0]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

/// `top` over the opaque `under`.
fn over(top: [f32; 4], under: [f32; 3]) -> [f32; 3] {
    let a = top[3];
    [0, 1, 2].map(|i| top[i] * a + under[i] * (1.0 - a))
}

/// The relative luminance of a linear color.
fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Why the text at `at` reads too faintly over what is under it, if it
/// does. The backgrounds under it are its own and its ancestors', down to
/// the first opaque one; a text over none opaque is not judged.
fn contrast<'d>(
    nodes: &[Inspected<'_>],
    at: usize,
    own: &NodeDetail,
    detail: &dyn Fn(usize) -> Option<&'d NodeDetail>,
) -> Option<String> {
    let text = color(property(own, "content", "color")?)?;
    if text[3] == 0.0 {
        return None;
    }
    let mut layers = Vec::new();
    let mut next = Some(at);
    let ground = loop {
        let at = next?;
        if let Some(fill) = detail(at)
            .and_then(|d| property(d, "style", "background"))
            .and_then(color)
        {
            if fill[3] >= 1.0 {
                break [fill[0], fill[1], fill[2]];
            }
            if fill[3] > 0.0 {
                layers.push(fill);
            }
        }
        next = nodes[at].parent;
    };
    let under = layers
        .iter()
        .rev()
        .fold(ground, |under, &layer| over(layer, under));
    let seen = over(text, under);
    let large = property(own, "content", "font_size")
        .and_then(|s| s.parse::<f32>().ok())
        .is_some_and(|size| size >= LARGE_TEXT);
    let needed = if large { LARGE_CONTRAST } else { BODY_CONTRAST };
    let got = ratio(seen, under);
    (got < needed).then(|| format!("contrast {got:.2}:1, below {needed}:1"))
}

/// The part of `node`'s box its scrolling ancestors let show.
fn visible<'d>(
    nodes: &[Inspected<'_>],
    at: usize,
    detail: &dyn Fn(usize) -> Option<&'d NodeDetail>,
) -> Option<Rect> {
    let mut seen = nodes[at].node.bounds;
    let mut next = nodes[at].parent;
    while let Some(up) = next {
        let scrolls = detail(up).and_then(|d| property(d, "layout", "kind")) == Some("scroll");
        if scrolls {
            seen = intersect(seen, nodes[up].node.bounds)?;
        }
        next = nodes[up].parent;
    }
    Some(seen)
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    (right - x > SLACK && bottom - y > SLACK).then_some(Rect {
        x,
        y,
        w: right - x,
        h: bottom - y,
    })
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x - SLACK
        && inner.y >= outer.y - SLACK
        && inner.x + inner.w <= outer.x + outer.w + SLACK
        && inner.y + inner.h <= outer.y + outer.h + SLACK
}

/// The layer `at` is drawn in: its nearest overlay ancestor, itself
/// included, or its window.
fn layer<'d>(
    nodes: &[Inspected<'_>],
    at: usize,
    detail: &dyn Fn(usize) -> Option<&'d NodeDetail>,
) -> (u32, Option<usize>) {
    let mut next = Some(at);
    while let Some(up) = next {
        if detail(up).and_then(|d| property(d, "style", "overlay")) == Some("true") {
            return (nodes[at].window, Some(up));
        }
        next = nodes[up].parent;
    }
    (nodes[at].window, None)
}

fn is_ancestor(nodes: &[Inspected<'_>], ancestor: usize, of: usize) -> bool {
    let mut next = nodes[of].parent;
    while let Some(up) = next {
        if up == ancestor {
            return true;
        }
        next = nodes[up].parent;
    }
    false
}

/// Every pair of interactive nodes of a layer whose visible boxes cross.
fn overlaps<'d>(
    nodes: &[Inspected<'_>],
    detail: &dyn Fn(usize) -> Option<&'d NodeDetail>,
    findings: &mut Vec<Finding>,
) {
    type Layer = (u32, Option<usize>);
    let mut by_layer: HashMap<Layer, Vec<(usize, Rect)>> = HashMap::new();
    for (at, node) in nodes.iter().enumerate() {
        if !node.node.shown || !interactive(node) {
            continue;
        }
        if let Some(seen) = visible(nodes, at, detail) {
            by_layer
                .entry(layer(nodes, at, detail))
                .or_default()
                .push((at, seen));
        }
    }
    let mut layers: Vec<_> = by_layer.into_values().collect();
    layers.sort_by_key(|boxes| boxes[0].0);
    for mut boxes in layers {
        // A sweep along x: only boxes that start before one ends can cross it.
        boxes.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
        for (i, &(a, ra)) in boxes.iter().enumerate() {
            for &(b, rb) in &boxes[i + 1..] {
                if rb.x >= ra.x + ra.w - SLACK {
                    break;
                }
                if intersect(ra, rb).is_none()
                    || contains(ra, rb)
                    || contains(rb, ra)
                    || is_ancestor(nodes, a, b)
                    || is_ancestor(nodes, b, a)
                {
                    continue;
                }
                let (first, second) = (a.min(b), a.max(b));
                findings.push(Finding {
                    rule: Rule::Overlap,
                    node: first,
                    other: Some(second),
                    message: format!("its box crosses that of {}", nodes[second].id()),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_dev_protocol::inspect::Census;
    use viso_dev_protocol::inspect::{
        CensusNode, NodeSemantics, PaintSpan, PropertyGroup, SourceTable, WindowCensus, resolve,
    };
    use viso_schema::SemanticState;

    fn node(index: u32, parent: Option<u32>, kind: InspectKind, bounds: Rect) -> CensusNode {
        CensusNode {
            index,
            generation: 1,
            parent,
            kind,
            bounds,
            shown: true,
            focusable: false,
            focused: false,
            semantics: None,
            origin: None,
        }
    }

    fn semantics(role: Role, label: Option<&str>) -> Option<NodeSemantics> {
        Some(NodeSemantics {
            role,
            label: label.map(str::to_owned),
            hint: None,
            value: None,
            heading_level: None,
            state: SemanticState::default(),
        })
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn detail(index: u32, bounds: Rect, groups: &[(&str, &[(&str, &str)])]) -> NodeDetail {
        NodeDetail {
            index,
            generation: 1,
            groups: groups
                .iter()
                .map(|(name, properties)| PropertyGroup {
                    name: (*name).to_owned(),
                    properties: properties
                        .iter()
                        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                        .collect(),
                })
                .collect(),
            world: bounds,
            bounds,
            chain: Vec::new(),
            dirty: 0,
            states: 0,
            route: Vec::new(),
            bindings: Vec::new(),
            paint: PaintSpan {
                start: 0,
                len: 0,
                own: Vec::new(),
                batches: Vec::new(),
            },
        }
    }

    #[test]
    fn each_rule_finds_what_it_names_and_no_more() {
        let mut root = node(
            0,
            None,
            InspectKind::Container,
            rect(0.0, 0.0, 400.0, 400.0),
        );
        root.semantics = None;
        // A labelled button, by the text inside it.
        let mut named = node(
            1,
            Some(0),
            InspectKind::Container,
            rect(0.0, 0.0, 100.0, 40.0),
        );
        named.semantics = semantics(Role::Button, None);
        let mut label = node(2, Some(1), InspectKind::Text, rect(10.0, 10.0, 80.0, 20.0));
        label.semantics = semantics(Role::Label, Some("Save"));
        // An icon button with no name, overlapping the first.
        let mut icon = node(
            3,
            Some(0),
            InspectKind::Container,
            rect(90.0, 0.0, 40.0, 40.0),
        );
        icon.semantics = semantics(Role::Button, None);
        // A faint text that its box cuts.
        let faint = node(4, Some(0), InspectKind::Text, rect(0.0, 100.0, 50.0, 20.0));
        let census = Census {
            windows: vec![WindowCensus {
                mounts: Vec::new(),
                nodes: vec![root, named, label, icon, faint],
            }],
        };
        let sources = SourceTable::default();
        let inspection = resolve(&census, &sources);
        let details = [
            detail(
                0,
                rect(0.0, 0.0, 400.0, 400.0),
                &[("style", &[("background", "#ffffff")])],
            ),
            detail(1, rect(0.0, 0.0, 100.0, 40.0), &[]),
            detail(
                2,
                rect(10.0, 10.0, 80.0, 20.0),
                &[("content", &[("color", "#000000"), ("natural", "40x16")])],
            ),
            detail(3, rect(90.0, 0.0, 40.0, 40.0), &[]),
            detail(
                4,
                rect(0.0, 100.0, 50.0, 20.0),
                &[(
                    "content",
                    &[
                        ("color", "#c0c0c0"),
                        ("natural", "120x16"),
                        ("font_size", "14"),
                    ],
                )],
            ),
        ];
        let by_index = |at: usize| {
            details
                .iter()
                .find(|d| d.index == inspection.nodes[at].node.index)
        };
        let found: Vec<(Rule, u32, Option<u32>)> = lint(&inspection, &by_index)
            .into_iter()
            .map(|f| {
                (
                    f.rule,
                    inspection.nodes[f.node].node.index,
                    f.other.map(|o| inspection.nodes[o].node.index),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (Rule::UnnamedInteractive, 3, None),
                (Rule::TruncatedText, 4, None),
                (Rule::LowContrast, 4, None),
                (Rule::Overlap, 1, Some(3)),
            ]
        );
    }

    #[test]
    fn contrast_follows_wcag() {
        let black = [0.0; 3];
        let white = [1.0; 3];
        assert!((ratio(black, white) - 21.0).abs() < 1e-3);
        assert!((ratio(white, white) - 1.0).abs() < 1e-6);
        assert_eq!(color("#ff000080").map(|c| c[3] > 0.5), Some(true));
        assert_eq!(color("transparent"), Some([0.0; 4]));
        assert_eq!(color("red"), None);
    }
}
