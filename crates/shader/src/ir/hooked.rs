//! A mesh or depth program calling a material's hooks: its fragment with
//! each hook's call spliced in at its point, the functions they reach among
//! its helpers, and the hooked material's block in the material's place.

use std::sync::{Mutex, OnceLock};

use crate::ir::module::{IrBlock, SCENE_HOOKED_MATERIAL, SCENE_MATERIAL, SceneBindings, ShaderIr};
use crate::program::hooks::{Hook, SurfaceHooks};

/// What the mesh programs' fragment holds once, after which each hook's
/// call goes (or before, for `Before`).
enum At {
    After(&'static str),
    Before(&'static str),
}

/// Where the parameters are read, once the material's mode is.
const MESH_PRELUDE: &str = "float4 mode = float4(material.mode);\nuint bits = uint(mode.w);\n";
const DEPTH_PRELUDE: &str = "float4 mode = float4(material.mode);\n";

const ALBEDO: At =
    At::After("base = float4(base.xyz * (in.color.xyz / tint_a), base.w * tint_a);\n");
const CLIP: At = At::Before("float4 camera = float4(u.camera);\nfloat3 to_eye");
const NORMAL: At =
    At::Before("    // The clear coat lies over the base, smooth over its flakes: each cell");
const SURFACE: At =
    At::Before("    // The occlusion map's, and the view's ambient occlusion where this\n");
const EMISSION: At = At::After("    if (rooms_on) {\n        emissive = room * emissive;\n    }\n");
const DEPTH_CLIP: At = At::Before("\n// 24 bits of depth, a byte to each of red, green and blue.");

/// The parameters read once a fragment starts.
fn prelude() -> String {
    let mut s = String::new();
    for k in 0..viso_gpu_abi::scene::HOOK_PARAMS {
        s.push_str(&format!("float4 hook_p{k} = float4(material.hook[{k}]);\n"));
    }
    s.push_str("float hook_t = float4(u.wind[1]).w;\n");
    s
}

/// `body` with `text` put at `at`; `None` where `at` is not in it once.
fn splice(body: &str, at: &At, text: &str) -> Option<String> {
    let (anchor, after) = match at {
        At::After(a) => (*a, true),
        At::Before(a) => (*a, false),
    };
    let mut found = body.match_indices(anchor);
    let (i, _) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let i = if after { i + anchor.len() } else { i };
    let mut out = String::with_capacity(body.len() + text.len());
    out.push_str(&body[..i]);
    out.push_str(text);
    out.push_str(&body[i..]);
    Some(out)
}

/// A discard where `call` is true.
fn cut(call: &str, indent: &str) -> String {
    format!(
        "{indent}if ({call}) {{\n{indent}    discard_fragment();\n{indent}    return float4(0.0);\n{indent}}}\n"
    )
}

/// The fragment `body` of a mesh program (`depth` false) or a depth
/// program calling `hooks`; `None` where its points are not in it.
fn hooked_body(body: &str, depth: bool, hooks: &SurfaceHooks) -> Option<String> {
    let call = |hook: Hook, args: &str| hooks.call(hook, args);
    if depth {
        let mut body = splice(body, &At::After(DEPTH_PRELUDE), &prelude())?;
        if let Some(c) = call(Hook::Clip, "in.world, in.uv") {
            body = splice(&body, &DEPTH_CLIP, &format!("\n{}", cut(&c, "").trim_end()))?;
        }
        return Some(body);
    }
    let mut body = splice(body, &At::After(MESH_PRELUDE), &prelude())?;
    // Every point must be there, called or not: a program without them
    // shades another way.
    for at in [&ALBEDO, &CLIP, &NORMAL, &SURFACE, &EMISSION] {
        splice(&body, at, "")?;
    }
    if let Some(c) = call(Hook::Albedo, "in.world, n_geom, uv0, base") {
        body = splice(&body, &ALBEDO, &format!("base = {c};\n"))?;
    }
    if let Some(c) = call(Hook::Clip, "in.world, uv0") {
        body = splice(&body, &CLIP, &cut(&c, ""))?;
    }
    if let Some(c) = call(Hook::Normal, "in.world, n, uv0") {
        body = splice(&body, &NORMAL, &format!("    n = normalize({c});\n"))?;
    }
    if let Some(c) = call(
        Hook::Surface,
        "in.world, n, uv0, float2(roughness, metallic)",
    ) {
        body = splice(
            &body,
            &SURFACE,
            &format!(
                "    float2 hook_rm = {c};\n    roughness = clamp(hook_rm.x, 0.045, 1.0);\n    metallic = clamp(hook_rm.y, 0.0, 1.0);\n"
            ),
        )?;
    }
    if let Some(c) = call(Hook::Emission, "in.world, n, uv0, emissive") {
        body = splice(&body, &EMISSION, &format!("    emissive = {c};\n"))?;
    }
    Some(body)
}

/// `bindings` with the hooked material's block in the material's place,
/// made once for each.
fn hooked_bindings(bindings: &'static SceneBindings) -> Option<&'static SceneBindings> {
    static MADE: OnceLock<Mutex<Vec<(usize, &'static SceneBindings)>>> = OnceLock::new();
    if bindings.blocks.first().map(|b| b.struct_name) != Some(SCENE_MATERIAL.struct_name) {
        return None;
    }
    let mut made = MADE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = core::ptr::from_ref(bindings) as usize;
    if let Some(&(_, b)) = made.iter().find(|(k, _)| *k == key) {
        return Some(b);
    }
    let mut blocks: Vec<IrBlock> = bindings.blocks.to_vec();
    blocks[0] = SCENE_HOOKED_MATERIAL;
    let hooked: &'static SceneBindings = Box::leak(Box::new(SceneBindings {
        blocks: Box::leak(blocks.into_boxed_slice()),
        textures: bindings.textures,
        samplers: bindings.samplers,
    }));
    made.push((key, hooked));
    Some(hooked)
}

/// `ir`, a mesh or depth program's, calling `hooks` at their points; `None`
/// for a program without them. Made once for each program and hooks: the
/// IR's text is `'static`.
pub fn hooked_scene_ir(ir: ShaderIr, hooks: &SurfaceHooks) -> Option<ShaderIr> {
    type Made = (u64, usize, &'static str, &'static str);
    static MADE: OnceLock<Mutex<Vec<Made>>> = OnceLock::new();
    let bindings = hooked_bindings(ir.bindings?)?;
    let key = (hooks.key(), ir.fragment_body.as_ptr() as usize);
    let made = |helpers, body| ShaderIr {
        bindings: Some(bindings),
        helpers,
        fragment_body: body,
        ..ir
    };
    let mut cache = MADE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, _, helpers, body)) = cache.iter().find(|m| (m.0, m.1) == key) {
        return Some(made(helpers, body));
    }
    let depth = ir.fragment_body.contains(DEPTH_PRELUDE.trim_end())
        && match DEPTH_CLIP {
            At::Before(a) | At::After(a) => ir.fragment_body.contains(a),
        };
    let body = hooked_body(ir.fragment_body, depth, hooks)?;
    let helpers = format!("{}\n{}", ir.helpers, hooks.scene_source());
    let helpers: &'static str = Box::leak(helpers.into_boxed_str());
    let body: &'static str = Box::leak(body.into_boxed_str());
    cache.push((key.0, key.1, helpers, body));
    Some(made(helpers, body))
}
