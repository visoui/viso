//! A model written out as a `.glb`: what [`ModelAsset::decode`] reads back
//! as it was.
//!
//! Its geometry, materials (with the extensions it reads), textures and
//! their samplers, images (PNG; an image a build converted, in its own
//! container), node hierarchy, skins, animations, morph weights and
//! `KHR_lights_punctual` lights, in one binary chunk. What the reader
//! derives (bounds, mip chains, a skin's reach, the nodes' order) is not
//! written.

use std::fmt::Write as _;

use super::{
    AlphaMode, ChannelPath, Interpolation, ModelAsset, ModelLightKind, ModelPrimitive, TextureRef,
    Wrap,
};

const GLB_MAGIC: u32 = 0x4654_6c67;
const CHUNK_JSON: u32 = 0x4e4f_534a;
const CHUNK_BIN: u32 = 0x004e_4942;

const FLOAT: u32 = 5126;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;
const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;

impl ModelAsset {
    /// It as a `.glb`, which [`decode`](Self::decode) reads back as it is.
    pub fn to_glb(&self) -> Vec<u8> {
        let mut w = Writer::default();
        let json = w.document(self);
        glb(&json, &w.bin)
    }
}

/// The JSON and binary chunk being written.
#[derive(Default)]
struct Writer {
    bin: Vec<u8>,
    views: Vec<String>,
    accessors: Vec<String>,
    used: Vec<&'static str>,
}

impl Writer {
    /// `bytes` as a buffer view, four-byte aligned: its index.
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut v = format!(
            r#"{{"buffer":0,"byteOffset":{},"byteLength":{}"#,
            self.bin.len(),
            bytes.len().max(1)
        );
        if let Some(t) = target {
            let _ = write!(v, r#","target":{t}"#);
        }
        v.push('}');
        self.bin.extend_from_slice(bytes);
        if bytes.is_empty() {
            self.bin.push(0);
        }
        self.views.push(v);
        self.views.len() - 1
    }

    /// `values`, `lanes` floats an element of `kind`, as an accessor (with
    /// its bounds where `bounded`): its index.
    fn floats(
        &mut self,
        values: &[f32],
        lanes: usize,
        kind: &str,
        bounded: bool,
        target: Option<u32>,
    ) -> usize {
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let view = self.view(&bytes, target);
        let count = values.len() / lanes.max(1);
        let mut a = format!(
            r#"{{"bufferView":{view},"componentType":{FLOAT},"count":{count},"type":"{kind}""#
        );
        if bounded && count > 0 {
            let (mut lo, mut hi) = (vec![f32::MAX; lanes], vec![f32::MIN; lanes]);
            for e in values.chunks_exact(lanes) {
                for (k, &v) in e.iter().enumerate() {
                    lo[k] = lo[k].min(v);
                    hi[k] = hi[k].max(v);
                }
            }
            let _ = write!(a, r#","min":{},"max":{}"#, list(&lo), list(&hi));
        }
        a.push('}');
        self.accessors.push(a);
        self.accessors.len() - 1
    }

    /// `values` as an accessor of unsigned integers of `component`, `kind`.
    fn uints(
        &mut self,
        values: &[u32],
        lanes: usize,
        component: u32,
        kind: &str,
        target: Option<u32>,
    ) -> usize {
        let bytes: Vec<u8> = if component == UNSIGNED_SHORT {
            values
                .iter()
                .flat_map(|&v| (v.min(u32::from(u16::MAX)) as u16).to_le_bytes())
                .collect()
        } else {
            values.iter().flat_map(|v| v.to_le_bytes()).collect()
        };
        let view = self.view(&bytes, target);
        let count = values.len() / lanes.max(1);
        self.accessors.push(format!(
            r#"{{"bufferView":{view},"componentType":{component},"count":{count},"type":"{kind}"}}"#
        ));
        self.accessors.len() - 1
    }

    fn uses(&mut self, extension: &'static str) {
        if !self.used.contains(&extension) {
            self.used.push(extension);
        }
    }

    fn document(&mut self, asset: &ModelAsset) -> String {
        let rig = &asset.rig;
        let mut meshes = Vec::new();
        // Each mesh's levels: a node and a mesh of its own each, past the
        // rig's, in no scene; its primitives drawing the base's vertices by
        // their own indices (a primitive of fewer levels its last, one of
        // none its own), the error each stands for in its extras.
        let (mut lod_nodes, mut lod_meshes) = (Vec::new(), Vec::new());
        let mut lods_of: Vec<Vec<u32>> = vec![Vec::new(); asset.meshes.len()];
        for (mi, m) in asset.meshes.iter().enumerate() {
            let written: Vec<(String, String)> =
                m.primitives.iter().map(|p| self.primitive(p)).collect();
            let levels = m.primitives.iter().map(|p| p.lods.len()).max().unwrap_or(0);
            let user = rig.nodes.iter().any(|n| n.mesh == Some(mi as u32));
            for i in 0..if user { levels } else { 0 } {
                let primitives: Vec<String> = m
                    .primitives
                    .iter()
                    .zip(&written)
                    .map(|(p, (_, attrs))| {
                        let (indices, error) = match p.lods.get(i).or(p.lods.last()) {
                            Some(l) => (&l.indices, Some(l.error)),
                            None => (&p.indices, None),
                        };
                        let a = self.uints(
                            indices,
                            1,
                            UNSIGNED_INT,
                            "SCALAR",
                            Some(ELEMENT_ARRAY_BUFFER),
                        );
                        let mut s = format!(r#"{{"attributes":{{{attrs}}},"indices":{a}"#);
                        if let Some(m) = p.material {
                            let _ = write!(s, r#","material":{m}"#);
                        }
                        if let Some(e) = error {
                            let _ = write!(s, r#","extras":{{"error":{}}}"#, num(e));
                        }
                        s.push('}');
                        s
                    })
                    .collect();
                lods_of[mi].push((rig.nodes.len() + lod_nodes.len()) as u32);
                lod_nodes.push(format!(
                    r#"{{"name":{},"mesh":{}}}"#,
                    text(&format!("{} LOD{}", m.name, i + 1)),
                    asset.meshes.len() + lod_meshes.len()
                ));
                lod_meshes.push(format!(
                    r#"{{"name":{},"primitives":[{}]}}"#,
                    text(&m.name),
                    primitives.join(",")
                ));
            }
            let primitives: Vec<&str> = written.iter().map(|(s, _)| s.as_str()).collect();
            meshes.push(format!(
                r#"{{"name":{},"primitives":[{}]}}"#,
                text(&m.name),
                primitives.join(",")
            ));
        }
        if !lod_nodes.is_empty() {
            self.uses("MSFT_lod");
        }
        let materials: Vec<String> = asset.materials.iter().map(|m| self.material(m)).collect();
        let samplers: Vec<String> = asset
            .textures
            .iter()
            .map(|t| {
                let wrap = match t.wrap {
                    Wrap::Repeat => 10497,
                    Wrap::Clamp => 33071,
                    Wrap::Mirror => 33648,
                };
                let mag = if t.nearest { 9728 } else { 9729 };
                format!(r#"{{"magFilter":{mag},"wrapS":{wrap},"wrapT":{wrap}}}"#)
            })
            .collect();
        let textures: Vec<String> = asset
            .textures
            .iter()
            .enumerate()
            .map(|(i, t)| match t.image {
                Some(image) => format!(r#"{{"sampler":{i},"source":{image}}}"#),
                None => format!(r#"{{"sampler":{i}}}"#),
            })
            .collect();
        let images: Vec<String> = asset
            .images
            .iter()
            .map(|image| {
                let (bytes, mime) = match &image.encoded {
                    // A format the container does not hold stays unread.
                    Some(e) if viso_image::texture::format_code(e.format).is_none() => {
                        (Vec::new(), "application/octet-stream")
                    }
                    Some(e) => (
                        viso_image::texture::write_mipped(
                            e.format,
                            image.width,
                            image.height,
                            &e.levels,
                        ),
                        "application/octet-stream",
                    ),
                    // An image that did not decode stays one that does not.
                    None if image.width == 0 || image.height == 0 => (Vec::new(), "image/png"),
                    None => (png(image.width, image.height, &image.rgba), "image/png"),
                };
                let view = self.view(&bytes, None);
                format!(r#"{{"bufferView":{view},"mimeType":"{mime}"}}"#)
            })
            .collect();
        let lights: Vec<String> = asset
            .lights
            .iter()
            .map(|l| {
                let mut s = format!(
                    r#"{{"color":{},"intensity":{}"#,
                    list(&l.color),
                    num(l.intensity)
                );
                match l.kind {
                    ModelLightKind::Directional => s.push_str(r#","type":"directional""#),
                    ModelLightKind::Point => s.push_str(r#","type":"point""#),
                    ModelLightKind::Spot { inner, outer } => {
                        let _ = write!(
                            s,
                            r#","type":"spot","spot":{{"innerConeAngle":{},"outerConeAngle":{}}}"#,
                            num(inner),
                            num(outer)
                        );
                    }
                }
                if let Some(r) = l.range {
                    let _ = write!(s, r#","range":{}"#, num(r));
                }
                s.push('}');
                s
            })
            .collect();
        if !lights.is_empty() {
            self.uses("KHR_lights_punctual");
        }
        let nodes: Vec<String> = rig
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let mut s = format!(r#"{{"name":{}"#, text(&n.name));
                if !n.children.is_empty() {
                    let _ = write!(s, r#","children":{}"#, ints(&n.children));
                }
                let (t, r, k) = (n.rest.translation, n.rest.rotation, n.rest.scale);
                let _ = write!(
                    s,
                    r#","translation":{},"rotation":{},"scale":{}"#,
                    list(&[t.x, t.y, t.z]),
                    list(&[r.x, r.y, r.z, r.w]),
                    list(&[k.x, k.y, k.z])
                );
                if let Some(m) = n.mesh {
                    let _ = write!(s, r#","mesh":{m}"#);
                }
                if let Some(k) = n.skin {
                    let _ = write!(s, r#","skin":{k}"#);
                }
                if let Some(m) = rig.morphs.iter().find(|m| m.node == i as u32) {
                    let _ = write!(s, r#","weights":{}"#, list(&m.weights));
                }
                // A node holds one light; the first to draw a mesh, its levels.
                let mut extensions = Vec::new();
                if let Some(l) = asset.lights.iter().position(|l| l.node == i as u32) {
                    extensions.push(format!(r#""KHR_lights_punctual":{{"light":{l}}}"#));
                }
                if let Some(m) = n.mesh
                    && rig.nodes.iter().position(|o| o.mesh == Some(m)) == Some(i)
                    && let Some(ids) = lods_of.get(m as usize).filter(|l| !l.is_empty())
                {
                    extensions.push(format!(r#""MSFT_lod":{{"ids":{}}}"#, ints(ids)));
                }
                if !extensions.is_empty() {
                    let _ = write!(s, r#","extensions":{{{}}}"#, extensions.join(","));
                }
                s.push('}');
                s
            })
            .chain(lod_nodes)
            .collect();
        meshes.extend(lod_meshes);
        let skins: Vec<String> = rig
            .skins
            .iter()
            .map(|skin| {
                let m: Vec<f32> = skin.inverse_bind.iter().flat_map(|m| m.v).collect();
                let mut s = format!(
                    r#"{{"name":{},"joints":{}"#,
                    text(&skin.name),
                    ints(&skin.joints)
                );
                if !skin.joints.is_empty() {
                    let a = self.floats(&m, 16, "MAT4", false, None);
                    let _ = write!(s, r#","inverseBindMatrices":{a}"#);
                }
                s.push('}');
                s
            })
            .collect();
        let animations: Vec<String> = rig
            .animations
            .iter()
            .map(|anim| {
                let (mut channels, mut samplers) = (Vec::new(), Vec::new());
                for (k, c) in anim.channels.iter().enumerate() {
                    let (path, lanes, kind) = match c.path {
                        ChannelPath::Translation => ("translation", 3, "VEC3"),
                        ChannelPath::Rotation => ("rotation", 4, "VEC4"),
                        ChannelPath::Scale => ("scale", 3, "VEC3"),
                        ChannelPath::Weights => ("weights", 1, "SCALAR"),
                    };
                    let interpolation = match c.interpolation {
                        Interpolation::Step => "STEP",
                        Interpolation::Linear => "LINEAR",
                        Interpolation::CubicSpline => "CUBICSPLINE",
                    };
                    let input = self.floats(&c.times, 1, "SCALAR", true, None);
                    let output = self.floats(&c.values, lanes, kind, false, None);
                    samplers.push(format!(
                        r#"{{"input":{input},"output":{output},"interpolation":"{interpolation}"}}"#
                    ));
                    channels.push(format!(
                        r#"{{"sampler":{k},"target":{{"node":{},"path":"{path}"}}}}"#,
                        c.node
                    ));
                }
                format!(
                    r#"{{"name":{},"channels":[{}],"samplers":[{}]}}"#,
                    text(&anim.name),
                    channels.join(","),
                    samplers.join(",")
                )
            })
            .collect();
        let mut out = String::from(r#"{"asset":{"version":"2.0","generator":"viso"}"#);
        let mut put = |key: &str, items: &[String]| {
            if !items.is_empty() {
                let _ = write!(out, r#","{key}":[{}]"#, items.join(","));
            }
        };
        put("scenes", &[format!(r#"{{"nodes":{}}}"#, ints(&rig.roots))]);
        put("nodes", &nodes);
        put("meshes", &meshes);
        put("materials", &materials);
        put("samplers", &samplers);
        put("textures", &textures);
        put("images", &images);
        put("skins", &skins);
        put("animations", &animations);
        put("accessors", &self.accessors);
        put("bufferViews", &self.views);
        let _ = write!(
            out,
            r#","scene":0,"buffers":[{{"byteLength":{}}}]"#,
            self.bin.len().next_multiple_of(4).max(4)
        );
        if !lights.is_empty() {
            let _ = write!(
                out,
                r#","extensions":{{"KHR_lights_punctual":{{"lights":[{}]}}}}"#,
                lights.join(",")
            );
        }
        if !self.used.is_empty() {
            let used: Vec<String> = self.used.iter().map(|e| text(e)).collect();
            let _ = write!(out, r#","extensionsUsed":[{}]"#, used.join(","));
        }
        out.push('}');
        out
    }

    /// A primitive, and its attributes for its levels to share.
    fn primitive(&mut self, p: &ModelPrimitive) -> (String, String) {
        let flat = |v: &[[f32; 3]]| -> Vec<f32> { v.iter().flatten().copied().collect() };
        let mut attrs = Vec::new();
        let position = self.floats(&flat(&p.positions), 3, "VEC3", true, Some(ARRAY_BUFFER));
        attrs.push(format!(r#""POSITION":{position}"#));
        let lanes2 = |v: &[[f32; 2]]| -> Vec<f32> { v.iter().flatten().copied().collect() };
        let lanes4 = |v: &[[f32; 4]]| -> Vec<f32> { v.iter().flatten().copied().collect() };
        let floats = [
            ("NORMAL", flat(&p.normals), 3, "VEC3"),
            ("TEXCOORD_0", lanes2(&p.uvs), 2, "VEC2"),
            ("TEXCOORD_1", lanes2(&p.uvs1), 2, "VEC2"),
            ("TANGENT", lanes4(&p.tangents), 4, "VEC4"),
            ("COLOR_0", lanes4(&p.colors), 4, "VEC4"),
        ];
        for (name, values, lanes, kind) in floats {
            if !values.is_empty() {
                let a = self.floats(&values, lanes, kind, false, Some(ARRAY_BUFFER));
                attrs.push(format!(r#""{name}":{a}"#));
            }
        }
        if p.skinned() {
            let joints: Vec<u32> = p.joints.iter().flatten().map(|&j| u32::from(j)).collect();
            let a = self.uints(&joints, 4, UNSIGNED_SHORT, "VEC4", Some(ARRAY_BUFFER));
            attrs.push(format!(r#""JOINTS_0":{a}"#));
            let w = self.floats(&lanes4(&p.weights), 4, "VEC4", false, Some(ARRAY_BUFFER));
            attrs.push(format!(r#""WEIGHTS_0":{w}"#));
        }
        let indices = self.uints(
            &p.indices,
            1,
            UNSIGNED_INT,
            "SCALAR",
            Some(ELEMENT_ARRAY_BUFFER),
        );
        let attrs = attrs.join(",");
        let mut s = format!(r#"{{"attributes":{{{attrs}}},"indices":{indices}"#);
        if let Some(m) = p.material {
            let _ = write!(s, r#","material":{m}"#);
        }
        if !p.targets.is_empty() {
            let targets: Vec<String> = p
                .targets
                .iter()
                .map(|t| {
                    let a = self.floats(&flat(&t.positions), 3, "VEC3", true, Some(ARRAY_BUFFER));
                    let mut s = format!(r#"{{"POSITION":{a}"#);
                    if !t.normals.is_empty() {
                        let n =
                            self.floats(&flat(&t.normals), 3, "VEC3", false, Some(ARRAY_BUFFER));
                        let _ = write!(s, r#","NORMAL":{n}"#);
                    }
                    s.push('}');
                    s
                })
                .collect();
            let _ = write!(s, r#","targets":[{}]"#, targets.join(","));
        }
        s.push('}');
        (s, attrs)
    }

    fn material(&mut self, m: &super::ModelMaterial) -> String {
        let tex = |t: TextureRef| format!(r#"{{"index":{},"texCoord":{}}}"#, t.texture, t.uv_set);
        let mut pbr = format!(
            r#""baseColorFactor":{},"metallicFactor":{},"roughnessFactor":{}"#,
            list(&m.base_color),
            num(m.metallic),
            num(m.roughness)
        );
        if let Some(t) = m.base_color_texture {
            let _ = write!(pbr, r#","baseColorTexture":{}"#, tex(t));
        }
        if let Some(t) = m.metallic_roughness_texture {
            let _ = write!(pbr, r#","metallicRoughnessTexture":{}"#, tex(t));
        }
        let mut s = format!(
            r#"{{"name":{},"pbrMetallicRoughness":{{{pbr}}}"#,
            text(&m.name)
        );
        if let Some(t) = m.normal_texture {
            let _ = write!(
                s,
                r#","normalTexture":{{"index":{},"texCoord":{},"scale":{}}}"#,
                t.texture,
                t.uv_set,
                num(m.normal_scale)
            );
        }
        if let Some(t) = m.occlusion_texture {
            let _ = write!(
                s,
                r#","occlusionTexture":{{"index":{},"texCoord":{},"strength":{}}}"#,
                t.texture,
                t.uv_set,
                num(m.occlusion_strength)
            );
        }
        if let Some(t) = m.emissive_texture {
            let _ = write!(s, r#","emissiveTexture":{}"#, tex(t));
        }
        // A factor past one is a strength times a factor within it.
        let strength = m.emissive.iter().copied().fold(1.0f32, f32::max);
        let _ = write!(
            s,
            r#","emissiveFactor":{}"#,
            list(&m.emissive.map(|c| c / strength))
        );
        match m.alpha {
            AlphaMode::Opaque => {}
            AlphaMode::Mask(cutoff) => {
                let _ = write!(s, r#","alphaMode":"MASK","alphaCutoff":{}"#, num(cutoff));
            }
            AlphaMode::Blend => s.push_str(r#","alphaMode":"BLEND""#),
        }
        if m.double_sided {
            s.push_str(r#","doubleSided":true"#);
        }
        let mut ext = Vec::new();
        let mut put = |w: &mut Writer, name: &'static str, body: String| {
            w.uses(name);
            ext.push(format!(r#""{name}":{{{body}}}"#));
        };
        if strength > 1.0 {
            put(
                self,
                "KHR_materials_emissive_strength",
                format!(r#""emissiveStrength":{}"#, num(strength)),
            );
        }
        if m.unlit {
            put(self, "KHR_materials_unlit", String::new());
        }
        if m.specular != 1.0 {
            put(
                self,
                "KHR_materials_specular",
                format!(r#""specularFactor":{}"#, num(m.specular)),
            );
        }
        if m.clearcoat > 0.0 || m.clearcoat_roughness > 0.0 {
            put(
                self,
                "KHR_materials_clearcoat",
                format!(
                    r#""clearcoatFactor":{},"clearcoatRoughnessFactor":{}"#,
                    num(m.clearcoat),
                    num(m.clearcoat_roughness)
                ),
            );
        }
        if m.sheen != [0.0; 3] || m.sheen_roughness > 0.0 {
            put(
                self,
                "KHR_materials_sheen",
                format!(
                    r#""sheenColorFactor":{},"sheenRoughnessFactor":{}"#,
                    list(&m.sheen),
                    num(m.sheen_roughness)
                ),
            );
        }
        if m.transmission > 0.0 {
            put(
                self,
                "KHR_materials_transmission",
                format!(r#""transmissionFactor":{}"#, num(m.transmission)),
            );
        }
        if m.ior != 1.5 {
            put(
                self,
                "KHR_materials_ior",
                format!(r#""ior":{}"#, num(m.ior)),
            );
        }
        if m.thickness > 0.0 {
            put(
                self,
                "KHR_materials_volume",
                format!(r#""thicknessFactor":{}"#, num(m.thickness)),
            );
        }
        if !ext.is_empty() {
            let _ = write!(s, r#","extensions":{{{}}}"#, ext.join(","));
        }
        s.push('}');
        s
    }
}

/// `v` as a JSON number: its shortest form that reads back as it is, `0`
/// for one not finite.
fn num(v: f32) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "0".into()
    }
}

fn list(v: &[f32]) -> String {
    let items: Vec<String> = v.iter().map(|&x| num(x)).collect();
    format!("[{}]", items.join(","))
}

fn ints(v: &[u32]) -> String {
    let items: Vec<String> = v.iter().map(u32::to_string).collect();
    format!("[{}]", items.join(","))
}

/// `s` as a JSON string.
fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The `.glb` of `json` and `bin`, each chunk padded to four bytes (the
/// JSON with spaces).
fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut json = json.as_bytes().to_vec();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) || bin.is_empty() {
        bin.push(0);
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    for v in [GLB_MAGIC, 2, total as u32] {
        out.extend(v.to_le_bytes());
    }
    out.extend((json.len() as u32).to_le_bytes());
    out.extend(CHUNK_JSON.to_le_bytes());
    out.extend(json);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(CHUNK_BIN.to_le_bytes());
    out.extend(bin);
    out
}

/// A PNG of `rgba`, `width × height` straight RGBA8, rows top first.
fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row = width as usize * 4;
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for y in 0..height as usize {
        // Each row its own filter: none.
        raw.push(0);
        raw.extend_from_slice(&rgba[y * row..(y + 1) * row]);
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    };
    let mut header = Vec::with_capacity(13);
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    // Eight bits a channel, RGBA, deflated, adaptive filters, not
    // interlaced.
    header.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6),
    );
    chunk(b"IEND", &[]);
    out
}

/// The CRC-32 PNG's chunks carry.
fn crc32(bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        core::array::from_fn(|n| {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            c
        })
    });
    !bytes.iter().fold(!0u32, |c, &b| {
        table[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
}
