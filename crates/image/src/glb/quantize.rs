//! A glTF's vertex attributes quantized as `KHR_mesh_quantization` allows:
//! positions to normalized 16-bit integers over their mesh's box, placed by
//! a child node that scales them back; normals and tangents to normalized
//! bytes; texture coordinates within `[0, 1]` to normalized 16-bit
//! integers. A vertex of all four takes 20 bytes in place of 48.
//!
//! Only what reads alike after is touched: an accessor of floats, whole
//! (not sparse), read by vertex attributes of one meaning alone; a mesh's
//! positions only where no skin or morph target reads them and no other
//! mesh shares them. The scale back is the same along every axis, so the
//! node's normal matrix leaves the normals' directions as they were.

use viso_ende::JsonValue;

use super::{array, as_index};

/// The extension a quantized file names in `extensionsUsed` and
/// `extensionsRequired`.
pub const EXTENSION: &str = "KHR_mesh_quantization";

const FLOAT: usize = 5126;
const BYTE: f64 = 5120.0;
const SHORT: f64 = 5122.0;
const UNSIGNED_SHORT: f64 = 5123.0;

/// A new buffer view: its bytes and its stride.
pub(super) struct NewView {
    pub bytes: Vec<u8>,
    pub stride: usize,
}

/// What an accessor is read as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    Position,
    Normal,
    Tangent,
    TexCoord,
    /// Anything else: indices, colors, joints, a skin's, an animation's, a
    /// morph target's.
    Other,
}

/// Quantize `root`'s accessors whose views `view_bytes` reads; the views
/// they now read are appended after `views` existing ones, in the order
/// returned. `None` where nothing quantizes.
pub(super) fn quantize<'b>(
    root: &mut JsonValue,
    views: usize,
    view_bytes: impl Fn(usize) -> Option<(&'b [u8], Option<usize>)>,
) -> Option<(Vec<NewView>, usize)> {
    let accessors = array(root, "accessors").len();
    let meshes = array(root, "meshes");
    // What reads each accessor, and which mesh reads a position.
    let mut uses: Vec<Option<Use>> = vec![None; accessors];
    let mut position_of: Vec<Option<usize>> = vec![None; accessors];
    let mut fixed = vec![false; meshes.len()];
    for (m, mesh) in meshes.iter().enumerate() {
        for p in array(mesh, "primitives") {
            mark(&mut uses, p.get("indices").and_then(as_index), Use::Other);
            if !array(p, "targets").is_empty() {
                fixed[m] = true;
            }
            for t in array(p, "targets") {
                if let JsonValue::Object(all) = t {
                    for (_, a) in all {
                        mark(&mut uses, as_index(a), Use::Other);
                    }
                }
            }
            let Some(JsonValue::Object(attributes)) = p.get("attributes") else {
                continue;
            };
            for (name, a) in attributes {
                let u = match name.as_str() {
                    "POSITION" => Use::Position,
                    "NORMAL" => Use::Normal,
                    "TANGENT" => Use::Tangent,
                    n if n.starts_with("TEXCOORD_") => Use::TexCoord,
                    _ => Use::Other,
                };
                let a = as_index(a);
                mark(&mut uses, a, u);
                if u == Use::Position
                    && let Some(a) = a.filter(|&a| a < accessors)
                {
                    match position_of[a] {
                        None => position_of[a] = Some(m),
                        Some(other) if other != m => {
                            fixed[m] = true;
                            fixed[other] = true;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
    }
    for skin in array(root, "skins") {
        mark(
            &mut uses,
            skin.get("inverseBindMatrices").and_then(as_index),
            Use::Other,
        );
    }
    for animation in array(root, "animations") {
        for s in array(animation, "samplers") {
            mark(&mut uses, s.get("input").and_then(as_index), Use::Other);
            mark(&mut uses, s.get("output").and_then(as_index), Use::Other);
        }
    }
    for node in array(root, "nodes") {
        if node.get("skin").is_some()
            && let Some(m) = node.get("mesh").and_then(as_index)
            && let Some(f) = fixed.get_mut(m)
        {
            *f = true;
        }
    }

    // Each accessor's floats, where it is one to quantize.
    let floats = |a: usize| -> Option<(Vec<f32>, usize)> {
        let acc = &array(root, "accessors")[a];
        if acc.get("componentType").and_then(as_index) != Some(FLOAT) || acc.get("sparse").is_some()
        {
            return None;
        }
        let lanes = match acc.get("type").and_then(JsonValue::as_str)? {
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            _ => return None,
        };
        let count = acc.get("count").and_then(as_index)?;
        let offset = acc.get("byteOffset").and_then(as_index).unwrap_or(0);
        let (bytes, stride) = view_bytes(acc.get("bufferView").and_then(as_index)?)?;
        let stride = stride.unwrap_or(lanes * 4);
        let mut out = Vec::with_capacity(count * lanes);
        for i in 0..count {
            let at = offset + i * stride;
            let e = bytes.get(at..at + lanes * 4)?;
            for l in 0..lanes {
                let v = f32::from_le_bytes([e[l * 4], e[l * 4 + 1], e[l * 4 + 2], e[l * 4 + 3]]);
                if !v.is_finite() {
                    return None;
                }
                out.push(v);
            }
        }
        Some((out, lanes))
    };

    // Each mesh's box of positions, where they quantize.
    let mut boxes: Vec<Option<([f32; 3], [f32; 3])>> = vec![None; meshes.len()];
    let mut read: Vec<Option<(Vec<f32>, usize)>> = vec![None; accessors];
    for a in 0..accessors {
        let take = match uses[a] {
            Some(Use::Position) => position_of[a].is_some_and(|m| !fixed[m]),
            Some(Use::Normal | Use::Tangent | Use::TexCoord) => true,
            _ => false,
        };
        if take {
            read[a] = floats(a);
        }
    }
    for m in 0..meshes.len() {
        if fixed[m] {
            continue;
        }
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        let mut whole = true;
        let mut any = false;
        for a in (0..accessors).filter(|&a| position_of[a] == Some(m)) {
            match &read[a] {
                Some((v, 3)) => {
                    any = true;
                    for p in v.as_chunks::<3>().0 {
                        for k in 0..3 {
                            lo[k] = lo[k].min(p[k]);
                            hi[k] = hi[k].max(p[k]);
                        }
                    }
                }
                _ => whole = false,
            }
        }
        if whole && any {
            boxes[m] = Some((lo, hi));
        }
    }

    let mut out = Vec::new();
    let mut quantized = 0;
    let mut placed: Vec<Option<([f32; 3], f32)>> = vec![None; meshes.len()];
    for (m, b) in boxes.iter().enumerate() {
        if let Some((lo, hi)) = b {
            let centre: [f32; 3] = core::array::from_fn(|k| (lo[k] + hi[k]) * 0.5);
            let half = (0..3).map(|k| (hi[k] - lo[k]) * 0.5).fold(0.0f32, f32::max);
            placed[m] = Some((centre, if half > 0.0 { half } else { 1.0 }));
        }
    }
    let Some(JsonValue::Array(all)) = root.get_mut("accessors") else {
        return None;
    };
    for (a, acc) in all.iter_mut().enumerate() {
        let Some((values, lanes)) = read[a].take() else {
            continue;
        };
        let count = values.len() / lanes;
        let (bytes, stride, component, min_max) = match uses[a] {
            Some(Use::Position) => {
                let Some((centre, half)) = position_of[a].and_then(|m| placed[m]) else {
                    continue;
                };
                let mut bytes = Vec::with_capacity(count * 8);
                let mut lo = [i16::MAX; 3];
                let mut hi = [i16::MIN; 3];
                for p in values.as_chunks::<3>().0 {
                    for k in 0..3 {
                        let q = ((p[k] - centre[k]) / half * 32767.0)
                            .round()
                            .clamp(-32767.0, 32767.0) as i16;
                        lo[k] = lo[k].min(q);
                        hi[k] = hi[k].max(q);
                        bytes.extend_from_slice(&q.to_le_bytes());
                    }
                    bytes.extend_from_slice(&[0, 0]);
                }
                (
                    bytes,
                    8,
                    SHORT,
                    Some((lo.map(f64::from), hi.map(f64::from))),
                )
            }
            Some(Use::Normal) if lanes == 3 => (snorm8(&values, 3), 4, BYTE, None),
            Some(Use::Tangent) if lanes == 4 => (snorm8(&values, 4), 4, BYTE, None),
            Some(Use::TexCoord) if lanes == 2 && values.iter().all(|v| (0.0..=1.0).contains(v)) => {
                let mut bytes = Vec::with_capacity(count * 4);
                for v in &values {
                    bytes.extend_from_slice(&((v * 65535.0).round() as u16).to_le_bytes());
                }
                (bytes, 4, UNSIGNED_SHORT, None)
            }
            _ => continue,
        };
        acc.set("bufferView", JsonValue::Number((views + out.len()) as f64));
        acc.set("byteOffset", JsonValue::Number(0.0));
        acc.set("componentType", JsonValue::Number(component));
        acc.set("normalized", JsonValue::Bool(true));
        if let JsonValue::Object(members) = acc {
            members.retain(|(k, _)| k != "min" && k != "max");
        }
        if let Some((lo, hi)) = min_max {
            let list =
                |v: [f64; 3]| JsonValue::Array(v.iter().map(|&x| JsonValue::Number(x)).collect());
            acc.set("min", list(lo));
            acc.set("max", list(hi));
        }
        out.push(NewView { bytes, stride });
        quantized += 1;
    }
    if quantized == 0 {
        return None;
    }

    // Each node of a quantized mesh draws it through a child scaling it back.
    if let Some(JsonValue::Array(nodes)) = root.get_mut("nodes") {
        let first = nodes.len();
        let mut added = Vec::new();
        for node in nodes.iter_mut() {
            let Some(m) = node.get("mesh").and_then(as_index) else {
                continue;
            };
            let Some((centre, half)) = placed.get(m).copied().flatten() else {
                continue;
            };
            if let JsonValue::Object(members) = node {
                members.retain(|(k, _)| k != "mesh");
            }
            let child = first + added.len();
            match node.get_mut("children") {
                Some(JsonValue::Array(c)) => c.push(JsonValue::Number(child as f64)),
                _ => node.set(
                    "children",
                    JsonValue::Array(vec![JsonValue::Number(child as f64)]),
                ),
            }
            let list = |v: &[f32]| {
                JsonValue::Array(v.iter().map(|&x| JsonValue::Number(f64::from(x))).collect())
            };
            added.push(JsonValue::Object(vec![
                ("mesh".to_owned(), JsonValue::Number(m as f64)),
                ("translation".to_owned(), list(&centre)),
                ("scale".to_owned(), list(&[half; 3])),
            ]));
        }
        nodes.extend(added);
    }
    Some((out, quantized))
}

/// Accessor `a` marked as read as `u`: anything read two ways is
/// [`Use::Other`].
fn mark(uses: &mut [Option<Use>], a: Option<usize>, u: Use) {
    if let Some(slot) = a.and_then(|a| uses.get_mut(a)) {
        *slot = match *slot {
            None => Some(u),
            Some(old) if old == u => Some(u),
            Some(_) => Some(Use::Other),
        };
    }
}

/// `values`, `lanes` a vertex, as normalized bytes, each vertex padded to
/// four bytes.
fn snorm8(values: &[f32], lanes: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() / lanes * 4);
    for v in values.chunks_exact(lanes) {
        for &x in v {
            bytes.push((x.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8);
        }
        bytes.resize(bytes.len().next_multiple_of(4), 0);
    }
    bytes
}
