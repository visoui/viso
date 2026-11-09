//! A glTF binary's images converted to the texel format a target samples:
//! each picture a material samples decoded, given its mip chain in the
//! space its texels mean something in, encoded level by level and stored
//! as a mipped converted image ([`crate::texture::write_mipped`]) in place
//! of the PNG or JPEG, so the device reads it where it lies and decodes
//! nothing. Its vertex attributes are quantized ([`quantize`]): the views
//! they no longer read are dropped, and the rest keep their order.

use std::fmt;

use viso_ende::JsonValue;
use viso_gpu_abi::TextureFormat;

use crate::codec;
use crate::convert::{Alpha, Plan, Quality, Sampler};
use crate::mips::{self, ImageKind};
use crate::texture::{self, level_size};

mod quantize;

/// The media type of an image a conversion wrote.
pub const TEXTURE_MIME: &str = "image/x-viso-texture";

/// The extension a converted file names in `extensionsUsed`.
pub const EXTENSION: &str = "VISO_texture";

const GLB_MAGIC: u32 = 0x4654_6C67;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

/// Why a file does not convert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlbError(pub String);

impl fmt::Display for GlbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::error::Error for GlbError {}

fn fail<T>(why: impl Into<String>) -> Result<T, GlbError> {
    Err(GlbError(why.into()))
}

/// What a conversion did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GlbConverted {
    /// Images converted.
    pub images: usize,
    /// Images left as written: unsampled, external, or that do not decode.
    pub kept: usize,
    /// Vertex attribute accessors quantized.
    pub accessors: usize,
}

/// The format a model's image of `kind` and `alpha` takes under `plan`;
/// `None` to leave it as written: a lossless build, or a target that
/// samples no block format (a color map has to stay sRGB-encoded RGBA8).
pub fn model_format(plan: &Plan, kind: ImageKind, alpha: Alpha) -> Option<TextureFormat> {
    if plan.quality == Quality::Lossless || matches!(plan.sampler, Sampler::Cpu { .. }) {
        return None;
    }
    use TextureFormat as F;
    // A normal map's channels are a vector: the formats that keep each
    // channel apart and fine.
    Some(match (kind, plan.sampler) {
        (ImageKind::Normal, Sampler::Bc) => F::Bc7RgbaUnorm,
        (ImageKind::Normal, Sampler::Etc2) => F::Etc2Rgb8Unorm,
        (ImageKind::Normal, _) => F::Astc4x4Unorm,
        _ => plan.format(alpha),
    })
}

/// `rgba`, a `width × height` straight RGBA8 image of `kind`, as `format`:
/// stretched to whole blocks, its chain built, each level encoded. The
/// width and height it was stored at, and its levels.
pub fn encode_mipped(
    rgba: &[u8],
    width: u32,
    height: u32,
    kind: ImageKind,
    format: TextureFormat,
    plan: &Plan,
) -> (u32, u32, Vec<Vec<u8>>) {
    let texels: Vec<[u8; 4]> = rgba.as_chunks::<4>().0.to_vec();
    let block = format.block();
    let (tw, th) = (
        width.next_multiple_of(block.width),
        height.next_multiple_of(block.height),
    );
    let base = if (tw, th) == (width, height) {
        texels
    } else {
        crate::resample::resize(&texels, width, height, tw, th)
    };
    let base_bytes: Vec<u8> = base.iter().flatten().copied().collect();
    let chain = mips::chain(&base_bytes, tw, th, kind);
    let mut levels = Vec::with_capacity(chain.len() + 1);
    levels.push(codec::encode(format, tw, th, &base, plan.effort));
    for (k, level) in chain.iter().enumerate() {
        let (w, h) = level_size(tw, th, k as u32 + 1);
        let texels: Vec<[u8; 4]> = level.as_chunks::<4>().0.to_vec();
        // A level smaller than a block, or not whole blocks, is encoded
        // padded and keeps the blocks that cover it.
        let (pw, ph) = (
            w.next_multiple_of(block.width),
            h.next_multiple_of(block.height),
        );
        let padded = if (pw, ph) == (w, h) {
            texels
        } else {
            let mut out = Vec::with_capacity((pw * ph) as usize);
            for y in 0..ph {
                for x in 0..pw {
                    out.push(texels[(y.min(h - 1) * w + x.min(w - 1)) as usize]);
                }
            }
            out
        };
        levels.push(codec::encode(format, pw, ph, &padded, plan.effort));
    }
    (tw, th, levels)
}

/// The glTF binary `bytes` with each image a material samples converted as
/// `plan` says. A `.gltf` text file, or a binary with no images to convert,
/// comes back as written.
///
/// # Errors
///
/// A GLB container that is malformed, or JSON that does not parse.
pub fn convert_glb(bytes: &[u8], plan: &Plan) -> Result<(Vec<u8>, GlbConverted), GlbError> {
    let mut done = GlbConverted::default();
    let Some((json, bin)) = chunks(bytes)? else {
        return Ok((bytes.to_vec(), done));
    };
    let mut root = JsonValue::parse(json).map_err(|e| GlbError(format!("GLB JSON: {e}")))?;
    let kinds = kinds(&root);
    let views: Vec<(usize, usize)> = array(&root, "bufferViews")
        .iter()
        .map(|v| {
            let buffer = v.get("buffer").and_then(as_index).unwrap_or(usize::MAX);
            let offset = v.get("byteOffset").and_then(as_index).unwrap_or(0);
            let len = v.get("byteLength").and_then(as_index).unwrap_or(0);
            if buffer == 0 { (offset, len) } else { (0, 0) }
        })
        .collect();
    let strides: Vec<Option<usize>> = array(&root, "bufferViews")
        .iter()
        .map(|v| v.get("byteStride").and_then(as_index))
        .collect();
    let bin = bin.unwrap_or(&[]);
    let view_bytes = |v: usize| {
        let (offset, len) = *views.get(v)?;
        bin.get(offset..offset.checked_add(len)?)
    };
    // Each converted image's new bytes, by its buffer view.
    let mut replaced: Vec<Option<Vec<u8>>> = vec![None; views.len()];
    let images = array(&root, "images").len();
    for i in 0..images {
        let image = &array(&root, "images")[i];
        let (Some(kind), Some(view)) = (
            kinds.get(i).copied().flatten(),
            image.get("bufferView").and_then(as_index),
        ) else {
            done.kept += 1;
            continue;
        };
        let decoded = view_bytes(view).and_then(|b| crate::raster::decode_straight(b).ok());
        let Some(decoded) = decoded.filter(|d| d.width > 0 && d.height > 0) else {
            done.kept += 1;
            continue;
        };
        let alpha = Alpha::of(decoded.rgba.as_chunks::<4>().0);
        let Some(format) = model_format(plan, kind, alpha) else {
            done.kept += 1;
            continue;
        };
        let (w, h, levels) = encode_mipped(
            &decoded.rgba,
            decoded.width,
            decoded.height,
            kind,
            format,
            plan,
        );
        replaced[view] = Some(texture::write_mipped(format, w, h, &levels));
        done.images += 1;
    }
    // A lossless build keeps its vertices as written too.
    let before = view_refs(&root, views.len());
    let quantized = if plan.quality == Quality::Lossless {
        None
    } else {
        quantize::quantize(&mut root, views.len(), |v| {
            Some((view_bytes(v)?, strides.get(v).copied().flatten()))
        })
    };
    if done.images == 0 && quantized.is_none() {
        return Ok((bytes.to_vec(), done));
    }
    let added = quantized.map_or_else(Vec::new, |(added, n)| {
        done.accessors = n;
        added
    });
    // A view something read before and nothing reads now is dropped; the
    // rest keep their order, the new after them.
    let after = view_refs(&root, views.len() + added.len());
    let kept: Vec<bool> = (0..views.len() + added.len())
        .map(|v| !(before.get(v).copied().unwrap_or(false) && !after[v]))
        .collect();
    let mut index = vec![usize::MAX; kept.len()];
    let mut next = 0;
    for (v, &k) in kept.iter().enumerate() {
        if k {
            index[v] = next;
            next += 1;
        }
    }
    renumber_views(&mut root, &index);
    // The binary chunk anew, each view at a multiple of eight.
    let mut out_bin = Vec::with_capacity(bin.len());
    let mut placed = Vec::with_capacity(kept.len());
    for (v, &k) in kept.iter().enumerate() {
        out_bin.resize(out_bin.len().next_multiple_of(8), 0);
        let at = out_bin.len();
        if k {
            match (replaced.get(v), added.get(v.wrapping_sub(views.len()))) {
                (Some(Some(bytes)), _) => out_bin.extend_from_slice(bytes),
                (Some(None), _) => out_bin.extend_from_slice(view_bytes(v).unwrap_or(&[])),
                (None, Some(new)) => out_bin.extend_from_slice(&new.bytes),
                (None, None) => {}
            }
        }
        placed.push((at, out_bin.len() - at));
    }
    out_bin.resize(out_bin.len().next_multiple_of(4), 0);
    if let Some(JsonValue::Array(all)) = root.get_mut("bufferViews") {
        for (v, (at, len)) in all.iter_mut().zip(&placed) {
            if v.get("buffer").and_then(as_index) != Some(0) {
                continue;
            }
            v.set("byteOffset", JsonValue::Number(*at as f64));
            v.set("byteLength", JsonValue::Number(*len as f64));
        }
        for (new, (at, len)) in added.iter().zip(&placed[views.len()..]) {
            all.push(JsonValue::Object(vec![
                ("buffer".to_owned(), JsonValue::Number(0.0)),
                ("byteOffset".to_owned(), JsonValue::Number(*at as f64)),
                ("byteLength".to_owned(), JsonValue::Number(*len as f64)),
                (
                    "byteStride".to_owned(),
                    JsonValue::Number(new.stride as f64),
                ),
                ("target".to_owned(), JsonValue::Number(34962.0)),
            ]));
        }
        let mut v = 0;
        all.retain(|_| {
            v += 1;
            kept[v - 1]
        });
    }
    if let Some(JsonValue::Array(buffers)) = root.get_mut("buffers")
        && let Some(first) = buffers.first_mut()
    {
        first.set("byteLength", JsonValue::Number(out_bin.len() as f64));
    }
    if let Some(JsonValue::Array(all)) = root.get_mut("images") {
        for image in all.iter_mut() {
            let converted = image
                .get("bufferView")
                .and_then(as_index)
                .is_some_and(|v| replaced.get(v).is_some_and(Option::is_some));
            if converted {
                image.set("mimeType", JsonValue::String(TEXTURE_MIME.to_owned()));
            }
        }
    }
    if done.images > 0 {
        name_extension(&mut root, "extensionsUsed", EXTENSION);
    }
    if done.accessors > 0 {
        name_extension(&mut root, "extensionsUsed", quantize::EXTENSION);
        name_extension(&mut root, "extensionsRequired", quantize::EXTENSION);
    }
    let mut text = root.to_json().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let total = 12 + 8 + text.len() + 8 + out_bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&text);
    out.extend_from_slice(&(out_bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
    out.extend_from_slice(&out_bin);
    Ok((out, done))
}

/// `name` in the list `key` of `root`, once.
fn name_extension(root: &mut JsonValue, key: &str, name: &str) {
    let name = JsonValue::String(name.to_owned());
    match root.get_mut(key) {
        Some(JsonValue::Array(list)) => {
            if !list.contains(&name) {
                list.push(name);
            }
        }
        _ => root.set(key, JsonValue::Array(vec![name])),
    }
}

/// Which of the first `n` buffer views anything in `root` reads: every
/// `bufferView` member, wherever it is.
fn view_refs(root: &JsonValue, n: usize) -> Vec<bool> {
    fn walk(v: &JsonValue, out: &mut [bool]) {
        match v {
            JsonValue::Object(members) => {
                for (k, m) in members {
                    if k == "bufferView"
                        && let Some(slot) = as_index(m).and_then(|i| out.get_mut(i))
                    {
                        *slot = true;
                    }
                    walk(m, out);
                }
            }
            JsonValue::Array(all) => all.iter().for_each(|m| walk(m, out)),
            _ => {}
        }
    }
    let mut out = vec![false; n];
    // The views' own list names none.
    if let JsonValue::Object(members) = root {
        for (k, m) in members {
            if k != "bufferViews" {
                walk(m, &mut out);
            }
        }
    }
    out
}

/// Every `bufferView` member of `root` renumbered by `index`.
fn renumber_views(root: &mut JsonValue, index: &[usize]) {
    fn walk(v: &mut JsonValue, index: &[usize]) {
        match v {
            JsonValue::Object(members) => {
                for (k, m) in members.iter_mut() {
                    if k == "bufferView"
                        && let Some(&to) = as_index(m).and_then(|i| index.get(i))
                    {
                        *m = JsonValue::Number(to as f64);
                    }
                    walk(m, index);
                }
            }
            JsonValue::Array(all) => all.iter_mut().for_each(|m| walk(m, index)),
            _ => {}
        }
    }
    if let JsonValue::Object(members) = root {
        for (k, m) in members.iter_mut() {
            if k != "bufferViews" {
                walk(m, index);
            }
        }
    }
}

/// Each image's kind, by the first use its materials make of it, or `None`
/// for an image no material samples.
fn kinds(root: &JsonValue) -> Vec<Option<ImageKind>> {
    let textures = array(root, "textures");
    let mut kinds = vec![None; array(root, "images").len()];
    for m in array(root, "materials") {
        let pbr = m.get("pbrMetallicRoughness");
        let uses = [
            (
                pbr.and_then(|p| p.get("baseColorTexture")),
                ImageKind::Color,
            ),
            (m.get("emissiveTexture"), ImageKind::Color),
            (m.get("normalTexture"), ImageKind::Normal),
            (
                pbr.and_then(|p| p.get("metallicRoughnessTexture")),
                ImageKind::Data,
            ),
            (m.get("occlusionTexture"), ImageKind::Data),
        ];
        for (info, kind) in uses {
            let image = info
                .and_then(|i| i.get("index"))
                .and_then(as_index)
                .and_then(|t| textures.get(t))
                .and_then(|t| t.get("source"))
                .and_then(as_index);
            if let Some(slot) = image.and_then(|i| kinds.get_mut(i))
                && slot.is_none_or(|k: ImageKind| kind.precedence() < k.precedence())
            {
                *slot = Some(kind);
            }
        }
    }
    kinds
}

/// A GLB container's JSON text and binary chunk.
type Chunks<'a> = (&'a str, Option<&'a [u8]>);

/// The JSON text and binary chunk of a GLB container; `None` for a file
/// that is not one.
fn chunks(bytes: &[u8]) -> Result<Option<Chunks<'_>>, GlbError> {
    if read_u32(bytes, 0) != Some(GLB_MAGIC) {
        return Ok(None);
    }
    if read_u32(bytes, 4) != Some(2) {
        return fail("a GLB container of a version other than 2");
    }
    let total = (read_u32(bytes, 8).unwrap_or(0) as usize).min(bytes.len());
    let mut at = 12;
    let (mut json, mut bin) = (None, None);
    while at + 8 <= total {
        let len = read_u32(bytes, at).unwrap_or(0) as usize;
        let kind = read_u32(bytes, at + 4).unwrap_or(0);
        let start = at + 8;
        let Some(end) = start.checked_add(len).filter(|&e| e <= total) else {
            return fail("a GLB chunk runs past the file");
        };
        let data = &bytes[start..end];
        match kind {
            CHUNK_JSON if json.is_none() => {
                let text = std::str::from_utf8(data)
                    .map_err(|_| GlbError("GLB JSON is not UTF-8".into()))?;
                json = Some(text.trim_end_matches(['\0', ' ']));
            }
            CHUNK_BIN if bin.is_none() => bin = Some(data),
            _ => {}
        }
        at = end.next_multiple_of(4);
    }
    match json {
        Some(json) => Ok(Some((json, bin))),
        None => fail("a GLB with no JSON chunk"),
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn array<'a>(v: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    v.get(key).and_then(JsonValue::as_array).unwrap_or(&[])
}

fn as_index(v: &JsonValue) -> Option<usize> {
    let n = v.as_f64()?;
    (n >= 0.0 && n.fract() == 0.0 && n < 4.0e9).then_some(n as usize)
}
