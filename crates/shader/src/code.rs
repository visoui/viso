//! Every built-in program in every backend language.
//!
//! [`shader_code`] hands a pipeline its program in the [`ShaderLang`] the
//! compiled backend consumes, so a build only ever materializes its own
//! language:
//!
//! MSL, the three text dialects (WGSL, HLSL, GLSL ES) and SPIR-V are all
//! written from the shader IR on first request and cached to `'static` — a
//! cold, device-init cost, and only the backend's own language is ever made.

use std::sync::OnceLock;

use viso_gpu_abi::scene::SceneProgram;
use viso_gpu_abi::{ShaderCode, ShaderLang};

use crate::ir::codegen_glsl::{emit_glsl, emit_glsl_multiview};
use crate::ir::codegen_hlsl::emit_hlsl;
use crate::ir::codegen_msl::{emit_msl, emit_msl_multiview};
use crate::ir::codegen_spirv::{emit_spirv, emit_spirv_multiview};
use crate::ir::codegen_wgsl::emit_wgsl;
use crate::ir::module::{
    ShaderIr, VertexSource, advanced_blend_ir, analytic_capsule_ir, analytic_ellipse_ir,
    analytic_line_ir, analytic_rrect_ir, analytic_shadow_ir, blur_ir, color_transform_ir,
    curves_ir, glyphrun_ir, gradient_ir, image_ir, layer_filter_ir, line_mesh_ir, material_ir,
    mesh_ir, mtsdf_ir, output_encode_ir, paint_mesh_ir, projected_ir, quad_ir, scene_ao_blur_ir,
    scene_ao_depth_down_ir, scene_ao_ir, scene_behind_blur_ir, scene_behind_ir,
    scene_bloom_down_ir, scene_bloom_up_ir, scene_decal_ir, scene_depth_ir, scene_detail_extra_ir,
    scene_detail_extra_skinned_ir, scene_detail_ir, scene_detail_skinned_ir, scene_dof_down_ir,
    scene_dof_gather_ir, scene_dof_ir, scene_extra_depth_ir, scene_extra_glass_ir, scene_extra_ir,
    scene_extra_motion_ir, scene_extra_skinned_depth_ir, scene_extra_skinned_glass_ir,
    scene_extra_skinned_ir, scene_extra_skinned_motion_ir, scene_flat_ir, scene_froxel_sum_ir,
    scene_gi_ir, scene_glass_ir, scene_grass_depth_ir, scene_grass_ir, scene_ir,
    scene_lightmap_bake_ir, scene_lightmap_dilate_ir, scene_lightmap_field_ir,
    scene_lightmap_lamp_ir, scene_lightmap_mask_ir, scene_lightmap_pack_ir, scene_lines_ir,
    scene_lit_ir, scene_meter_ir, scene_motion_blur_ir, scene_motion_ir, scene_motion_near_ir,
    scene_motion_streak_ir, scene_motion_tile_ir, scene_outline_ir, scene_particles_ir,
    scene_post_ir, scene_probe_gather_ir, scene_probe_pack_ir, scene_probe_trace_ir,
    scene_shaft_march_ir, scene_shafts_ir, scene_skinned_depth_ir, scene_skinned_glass_ir,
    scene_skinned_ir, scene_skinned_motion_ir, scene_sky_ir, scene_splat_depth_ir, scene_splats_ir,
    scene_ssr_depth_down_ir, scene_ssr_ir, scene_taa_ir, scene_trace_filter_ir,
    scene_trace_guide_ir, scene_trace_ir, scene_trace_show_ir, scene_water_depth_ir,
    scene_water_filter_ir, scene_water_ir, scene_water_lit_ir, scene_water_trace_ir,
    scene_whole_depth_ir, scene_whole_detail_extra_ir, scene_whole_detail_ir,
    scene_whole_extra_depth_ir, scene_whole_extra_ir, scene_whole_ir,
};
use crate::msl::{PrimitiveKind, shader_source};

/// One built-in program: its name and IR constructor.
pub(crate) struct Program {
    /// Its name, for test reports.
    #[cfg(test)]
    pub name: &'static str,
    /// The IR it is written from.
    pub ir: fn() -> ShaderIr,
}

macro_rules! programs {
    ($table:ident: $($name:literal => $ir:ident),* $(,)?) => {
        pub(crate) const $table: &[Program] = &[$(Program {
            #[cfg(test)]
            name: $name,
            ir: $ir,
        }),*];
    };
}

programs! {
    PROGRAMS:
    "quad" => quad_ir,
    "image" => image_ir,
    "blur" => blur_ir,
    "color_transform" => color_transform_ir,
    "advanced_blend" => advanced_blend_ir,
    "material" => material_ir,
    "glyphrun" => glyphrun_ir,
    "mtsdf" => mtsdf_ir,
    "mesh" => mesh_ir,
    "analytic_rrect" => analytic_rrect_ir,
    "analytic_shadow" => analytic_shadow_ir,
    "analytic_ellipse" => analytic_ellipse_ir,
    "analytic_capsule" => analytic_capsule_ir,
    "analytic_line" => analytic_line_ir,
    "gradient" => gradient_ir,
    "scene" => scene_ir,
    "output_encode" => output_encode_ir,
    "line_mesh" => line_mesh_ir,
    "curves" => curves_ir,
    "projected" => projected_ir,
    "layer_filter" => layer_filter_ir,
    "paint_mesh" => paint_mesh_ir,
}

programs! {
    SCENE_PROGRAMS:
    "scene_depth" => scene_depth_ir,
    "scene_skinned" => scene_skinned_ir,
    "scene_skinned_depth" => scene_skinned_depth_ir,
    "scene_sky" => scene_sky_ir,
    "scene_ao" => scene_ao_ir,
    "scene_ao_blur" => scene_ao_blur_ir,
    "scene_extra" => scene_extra_ir,
    "scene_extra_depth" => scene_extra_depth_ir,
    "scene_extra_skinned" => scene_extra_skinned_ir,
    "scene_extra_skinned_depth" => scene_extra_skinned_depth_ir,
    "scene_bloom_down" => scene_bloom_down_ir,
    "scene_bloom_up" => scene_bloom_up_ir,
    "scene_post" => scene_post_ir,
    "scene_taa" => scene_taa_ir,
    "scene_motion" => scene_motion_ir,
    "scene_skinned_motion" => scene_skinned_motion_ir,
    "scene_extra_motion" => scene_extra_motion_ir,
    "scene_extra_skinned_motion" => scene_extra_skinned_motion_ir,
    "scene_gi" => scene_gi_ir,
    "scene_lit" => scene_lit_ir,
    "scene_meter" => scene_meter_ir,
    "scene_dof" => scene_dof_ir,
    "scene_dof_down" => scene_dof_down_ir,
    "scene_dof_gather" => scene_dof_gather_ir,
    "scene_outline" => scene_outline_ir,
    "scene_motion_streak" => scene_motion_streak_ir,
    "scene_motion_tile" => scene_motion_tile_ir,
    "scene_motion_near" => scene_motion_near_ir,
    "scene_motion_blur" => scene_motion_blur_ir,
    "scene_shaft_march" => scene_shaft_march_ir,
    "scene_shafts" => scene_shafts_ir,
    "scene_ssr" => scene_ssr_ir,
    "scene_water_trace" => scene_water_trace_ir,
    "scene_water_filter" => scene_water_filter_ir,
    "scene_water" => scene_water_ir,
    "scene_grass" => scene_grass_ir,
    "scene_glass" => scene_glass_ir,
    "scene_behind" => scene_behind_ir,
    "scene_particles" => scene_particles_ir,
    "scene_decal" => scene_decal_ir,
    "scene_detail" => scene_detail_ir,
    "scene_detail_skinned" => scene_detail_skinned_ir,
    "scene_detail_extra" => scene_detail_extra_ir,
    "scene_detail_extra_skinned" => scene_detail_extra_skinned_ir,
    "scene_lines" => scene_lines_ir,
    "scene_splats" => scene_splats_ir,
    "scene_splat_depth" => scene_splat_depth_ir,
    "scene_trace" => scene_trace_ir,
    "scene_trace_show" => scene_trace_show_ir,
    "scene_trace_guide" => scene_trace_guide_ir,
    "scene_trace_filter" => scene_trace_filter_ir,
    "scene_lightmap_bake" => scene_lightmap_bake_ir,
    "scene_lightmap_dilate" => scene_lightmap_dilate_ir,
    "scene_lightmap_lamp" => scene_lightmap_lamp_ir,
    "scene_lightmap_pack" => scene_lightmap_pack_ir,
    "scene_ao_depth_down" => scene_ao_depth_down_ir,
    "scene_lightmap_mask" => scene_lightmap_mask_ir,
    "scene_lightmap_field" => scene_lightmap_field_ir,
    "scene_grass_depth" => scene_grass_depth_ir,
    "scene_ssr_depth_down" => scene_ssr_depth_down_ir,
    "scene_water_depth" => scene_water_depth_ir,
    "scene_froxel_sum" => scene_froxel_sum_ir,
    "scene_behind_blur" => scene_behind_blur_ir,
    "scene_skinned_glass" => scene_skinned_glass_ir,
    "scene_extra_glass" => scene_extra_glass_ir,
    "scene_extra_skinned_glass" => scene_extra_skinned_glass_ir,
    "scene_probe_trace" => scene_probe_trace_ir,
    "scene_probe_gather" => scene_probe_gather_ir,
    "scene_probe_pack" => scene_probe_pack_ir,
    "scene_flat" => scene_flat_ir,
    "scene_whole" => scene_whole_ir,
    "scene_whole_extra" => scene_whole_extra_ir,
    "scene_whole_detail" => scene_whole_detail_ir,
    "scene_whole_detail_extra" => scene_whole_detail_extra_ir,
    "scene_whole_depth" => scene_whole_depth_ir,
    "scene_whole_extra_depth" => scene_whole_extra_depth_ir,
    "scene_water_lit" => scene_water_lit_ir,
}

/// The index into [`PROGRAMS`] of `kind`'s program, if it is shaded.
fn program_index(kind: PrimitiveKind) -> Option<usize> {
    Some(match kind {
        PrimitiveKind::Quad => 0,
        PrimitiveKind::Image => 1,
        PrimitiveKind::Blur => 2,
        PrimitiveKind::ColorTransform => 3,
        PrimitiveKind::AdvancedBlend => 4,
        PrimitiveKind::Material => 5,
        PrimitiveKind::GlyphRun => 6,
        PrimitiveKind::Mtsdf => 7,
        // Path and Mesh share the general per-vertex mesh pipeline.
        PrimitiveKind::Path | PrimitiveKind::Mesh => 8,
        PrimitiveKind::AnalyticRRect => 9,
        PrimitiveKind::AnalyticShadow => 10,
        PrimitiveKind::AnalyticEllipse => 11,
        PrimitiveKind::AnalyticCapsule => 12,
        PrimitiveKind::AnalyticLine => 13,
        PrimitiveKind::Gradient => 14,
        PrimitiveKind::Scene => 15,
        PrimitiveKind::OutputEncode => 16,
        PrimitiveKind::LineMesh => 17,
        PrimitiveKind::GlyphCurves => 18,
        PrimitiveKind::Projected => 19,
        PrimitiveKind::LayerFilter => 20,
        PrimitiveKind::PaintMesh => 21,
        PrimitiveKind::Layer => return None,
    })
}

/// `kind`'s program in `lang`, or `None` if `kind` has no shader.
///
/// Inlined, so a backend whose language is known when it builds links the
/// printer of that language alone.
#[inline(always)]
pub fn shader_code(kind: PrimitiveKind, lang: ShaderLang) -> Option<ShaderCode> {
    static WGSL: [OnceLock<String>; 22] = [const { OnceLock::new() }; 22];
    static HLSL: [OnceLock<String>; 22] = [const { OnceLock::new() }; 22];
    static GLSL: [OnceLock<String>; 22] = [const { OnceLock::new() }; 22];
    static SPIRV: [OnceLock<Vec<u8>>; 22] = [const { OnceLock::new() }; 22];

    let i = program_index(kind)?;
    if lang == ShaderLang::Msl {
        return Some(ShaderCode::Msl(shader_source(kind)?));
    }
    Some(code(
        &PROGRAMS[i],
        lang,
        [&WGSL[i], &HLSL[i], &GLSL[i]],
        &SPIRV[i],
        None,
    ))
}

/// The image program sampling its texture out of a table of
/// [`viso_gpu_abi::TEXTURE_TABLE_SLOTS`], each instance's `slot` naming its entry, in
/// `lang`; `None` for a language whose backend binds no table.
pub fn texture_table_image_code(lang: ShaderLang) -> Option<ShaderCode> {
    static MSL: OnceLock<String> = OnceLock::new();
    match lang {
        ShaderLang::Msl => Some(ShaderCode::Msl(MSL.get_or_init(|| {
            crate::ir::codegen_msl::emit_msl_texture_table(
                &crate::ir::module::image_ir(),
                viso_gpu_abi::TEXTURE_TABLE_SLOTS,
            )
        }))),
        _ => None,
    }
}

/// Scene lane program `program` in `lang`: the [`PrimitiveKind::Scene`]
/// built-in for the mesh program, every other one from its own table.
pub fn scene_program_code(program: SceneProgram, lang: ShaderLang) -> ShaderCode {
    const N: usize = SCENE_PROGRAMS.len();
    static MSL: [OnceLock<String>; N] = [const { OnceLock::new() }; N];
    static WGSL: [OnceLock<String>; N] = [const { OnceLock::new() }; N];
    static HLSL: [OnceLock<String>; N] = [const { OnceLock::new() }; N];
    static GLSL: [OnceLock<String>; N] = [const { OnceLock::new() }; N];
    static SPIRV: [OnceLock<Vec<u8>>; N] = [const { OnceLock::new() }; N];

    let Some(i) = (program as usize).checked_sub(1) else {
        return shader_code(PrimitiveKind::Scene, lang).expect("the scene built-in is shaded");
    };
    code(
        &SCENE_PROGRAMS[i],
        lang,
        [&WGSL[i], &HLSL[i], &GLSL[i]],
        &SPIRV[i],
        Some(&MSL[i]),
    )
}

/// Scene lane program `program` drawn in a two-view pass, its pipeline
/// made with [`MULTIVIEW_VARIANT`](viso_gpu_abi::MULTIVIEW_VARIANT), in
/// `lang`: `None` for a program that is not a mesh program, or in a
/// language that draws no two views at once (WGSL, HLSL). Written once for
/// each program and language and kept for good.
pub fn multiview_scene_program_code(program: SceneProgram, lang: ShaderLang) -> Option<ShaderCode> {
    use std::sync::Mutex;
    type Made = (SceneProgram, ShaderLang, Option<ShaderCode>);
    static MADE: OnceLock<Mutex<Vec<Made>>> = OnceLock::new();

    let mut made = MADE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(&(.., code)) = made.iter().find(|m| (m.0, m.1) == (program, lang)) {
        return code;
    }
    let ir = match (program as usize).checked_sub(1) {
        None => scene_ir(),
        Some(i) => (SCENE_PROGRAMS.get(i)?.ir)(),
    };
    let code = multiview_code(&ir, lang);
    made.push((program, lang, code));
    code
}

/// `ir` drawn in a two-view pass, in `lang`; see
/// [`multiview_scene_program_code`].
fn multiview_code(ir: &ShaderIr, lang: ShaderLang) -> Option<ShaderCode> {
    if ir.vertex_source != VertexSource::PerVertexInstanced || ir.bindings.is_none() {
        return None;
    }
    let text = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    Some(match lang {
        ShaderLang::None => ShaderCode::None,
        ShaderLang::Msl => {
            emit_wgsl(ir).ok()?;
            ShaderCode::Msl(text(emit_msl_multiview(ir)))
        }
        ShaderLang::Glsl => ShaderCode::Glsl(text(emit_glsl_multiview(ir).ok()?)),
        ShaderLang::SpirV => {
            ShaderCode::SpirV(Box::leak(emit_spirv_multiview(ir).ok()?.into_boxed_slice()))
        }
        ShaderLang::Wgsl | ShaderLang::Hlsl => return None,
    })
}

/// Scene lane program `program` calling a material's `hooks` (see
/// [`crate::program::hooks`]), in `lang`: on the headless raster the hooks
/// themselves. `None` for a program that runs no hooks: one that is not a
/// mesh program but the lean one, nor a depth program. Written once for
/// each program, hooks and language, the text kept for good: a cold cost,
/// as a material's first draw.
pub fn hooked_scene_program_code(
    program: SceneProgram,
    hooks: &crate::program::SurfaceHooks,
    lang: ShaderLang,
) -> Option<ShaderCode> {
    hooked_code(program, hooks, lang, false)
}

/// [`hooked_scene_program_code`] drawn in a two-view pass, as
/// [`multiview_scene_program_code`] is.
pub fn hooked_multiview_scene_program_code(
    program: SceneProgram,
    hooks: &crate::program::SurfaceHooks,
    lang: ShaderLang,
) -> Option<ShaderCode> {
    hooked_code(program, hooks, lang, true)
}

fn hooked_code(
    program: SceneProgram,
    hooks: &crate::program::SurfaceHooks,
    lang: ShaderLang,
    multiview: bool,
) -> Option<ShaderCode> {
    use std::sync::Mutex;
    type Made = (u64, SceneProgram, ShaderLang, bool, Option<ShaderCode>);
    static MADE: OnceLock<Mutex<Vec<Made>>> = OnceLock::new();

    let base = match (program as usize).checked_sub(1) {
        None => scene_ir(),
        Some(i) => (SCENE_PROGRAMS.get(i)?.ir)(),
    };
    let ir = crate::ir::hooked::hooked_scene_ir(base, hooks)?;
    if lang == ShaderLang::None {
        return Some(ShaderCode::Hooks(viso_gpu_abi::scene::CpuHooks(
            hooks.cpu(),
        )));
    }
    let mut made = MADE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = (hooks.key(), program, lang, multiview);
    if let Some(&(.., code)) = made.iter().find(|m| (m.0, m.1, m.2, m.3) == key) {
        return code;
    }
    if multiview {
        let code = multiview_code(&ir, lang);
        made.push((key.0, key.1, key.2, key.3, code));
        return code;
    }
    let text = |s: Result<String, crate::ir::body::BodyError>| -> Option<&'static str> {
        Some(Box::leak(s.ok()?.into_boxed_str()))
    };
    let code = match lang {
        ShaderLang::None => unreachable!("answered above"),
        // Checked as the other dialects are: MSL is printed as written.
        ShaderLang::Msl => {
            emit_wgsl(&ir).ok()?;
            ShaderCode::Msl(Box::leak(emit_msl(&ir).into_boxed_str()))
        }
        ShaderLang::Wgsl => ShaderCode::Wgsl(text(emit_wgsl(&ir))?),
        ShaderLang::Hlsl => ShaderCode::Hlsl(text(emit_hlsl(&ir))?),
        ShaderLang::Glsl => ShaderCode::Glsl(text(emit_glsl(&ir))?),
        ShaderLang::SpirV => ShaderCode::SpirV(Box::leak(emit_spirv(&ir).ok()?.into_boxed_slice())),
    };
    made.push((key.0, key.1, key.2, key.3, Some(code)));
    Some(code)
}

/// `program` in `lang`, written into its cell of `text` (WGSL, HLSL and
/// GLSL), `spirv` or `msl` on first request.
#[inline(always)]
fn code(
    program: &Program,
    lang: ShaderLang,
    text: [&'static OnceLock<String>; 3],
    spirv: &'static OnceLock<Vec<u8>>,
    msl: Option<&'static OnceLock<String>>,
) -> ShaderCode {
    let [wgsl, hlsl, glsl] = text;
    match lang {
        ShaderLang::None => ShaderCode::None,
        ShaderLang::Msl => ShaderCode::Msl(
            msl.expect("a built-in's MSL is printed by `shader_source`")
                .get_or_init(|| emit_msl(&(program.ir)())),
        ),
        ShaderLang::Wgsl => ShaderCode::Wgsl(wgsl.get_or_init(|| {
            emit_wgsl(&(program.ir)()).expect("every built-in body passes the checker (tested)")
        })),
        ShaderLang::Hlsl => ShaderCode::Hlsl(hlsl.get_or_init(|| {
            emit_hlsl(&(program.ir)()).expect("every built-in body passes the checker (tested)")
        })),
        ShaderLang::SpirV => ShaderCode::SpirV(spirv.get_or_init(|| {
            emit_spirv(&(program.ir)()).expect("every built-in body passes the checker (tested)")
        })),
        ShaderLang::Glsl => ShaderCode::Glsl(glsl.get_or_init(|| {
            emit_glsl(&(program.ir)()).expect("every built-in body passes the checker (tested)")
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::module::builtin_irs;

    #[test]
    fn programs_cover_every_builtin_in_order() {
        let irs = builtin_irs();
        assert_eq!(PROGRAMS.len(), irs.len());
        for (p, ir) in PROGRAMS.iter().zip(&irs) {
            assert_eq!((p.ir)().kind, ir.kind, "{}", p.name);
            assert_eq!(
                program_index(ir.kind).map(|i| PROGRAMS[i].name),
                Some(p.name)
            );
        }
    }

    #[test]
    fn every_mesh_programs_multiview_variant_is_valid() {
        use crate::ir::codegen_glsl::tests::glslang;
        let mut mesh = 0;
        for program in SceneProgram::ALL {
            let Some(ShaderCode::SpirV(words)) =
                multiview_scene_program_code(program, ShaderLang::SpirV)
            else {
                assert_eq!(multiview_scene_program_code(program, ShaderLang::Msl), None);
                continue;
            };
            mesh += 1;
            if let Some(Err(e)) = viso_spirv::khronos_validate(words, "vulkan1.1") {
                panic!("{program:?}: {e}");
            }
            let Some(ShaderCode::Glsl(src)) =
                multiview_scene_program_code(program, ShaderLang::Glsl)
            else {
                panic!("{program:?} has SPIR-V but no GLSL multiview variant");
            };
            for vertex in [true, false] {
                if let Some(Err(e)) = glslang(src, vertex, &format!("multiview_{program:?}")) {
                    panic!("{program:?} vertex={vertex}:\n{e}\n{src}");
                }
            }
            let Some(ShaderCode::Msl(msl)) = multiview_scene_program_code(program, ShaderLang::Msl)
            else {
                panic!("{program:?} has no MSL multiview variant");
            };
            assert!(msl.contains("[[amplification_id]]"), "{program:?}");
            assert_eq!(
                multiview_scene_program_code(program, ShaderLang::Wgsl),
                None
            );
        }
        assert!(mesh >= 10, "{mesh} mesh programs");
    }

    #[test]
    fn every_programs_spirv_passes_the_khronos_validator() {
        for p in PROGRAMS.iter().chain(SCENE_PROGRAMS) {
            let spirv = emit_spirv(&(p.ir)()).unwrap();
            assert_eq!(&spirv[..4], &0x0723_0203u32.to_le_bytes(), "{}", p.name);
            if let Some(Err(e)) = viso_spirv::khronos_validate(&spirv, "vulkan1.0") {
                panic!("{}: {e}", p.name);
            }
        }
    }

    #[test]
    fn the_waters_lit_program_hands_the_blend_two_sources_in_every_language() {
        let text = |program, lang| match scene_program_code(program, lang) {
            ShaderCode::Msl(s)
            | ShaderCode::Wgsl(s)
            | ShaderCode::Hlsl(s)
            | ShaderCode::Glsl(s) => s,
            other => panic!("{other:?}"),
        };
        let lit = SceneProgram::WaterLit;
        for (lang, marks) in [
            (
                ShaderLang::Msl,
                &["[[color(0), index(1)]]", "fragment VisoDual fragment_main("][..],
            ),
            (
                ShaderLang::Wgsl,
                &[
                    "enable dual_source_blending;",
                    "@blend_src(1)",
                    "-> VisoDual",
                ],
            ),
            (ShaderLang::Hlsl, &["SV_Target1", "VisoDual fragment_main("]),
            (
                ShaderLang::Glsl,
                &[
                    "#extension GL_EXT_blend_func_extended : require",
                    "layout(location = 0, index = 1) out vec4 viso_blend;",
                    "viso_blend = o.blend;",
                ],
            ),
        ] {
            let src = text(lit, lang);
            for mark in marks {
                assert!(src.contains(mark), "{lang:?} lacks `{mark}`:\n{src}");
            }
            assert!(
                !text(SceneProgram::Water, lang).contains("VisoDual"),
                "{lang:?}"
            );
        }
        // Two outputs at location 0, the second of index 1.
        let ShaderCode::SpirV(bytes) = scene_program_code(lit, ShaderLang::SpirV) else {
            panic!()
        };
        let words: Vec<u32> = bytes
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let decorations = |words: &[u32], deco: u32, value: u32| {
            let mut at = 5;
            let mut n = 0;
            while at < words.len() {
                let (count, op) = ((words[at] >> 16) as usize, words[at] & 0xffff);
                if op == 71 && count == 4 && words[at + 2] == deco && words[at + 3] == value {
                    n += 1;
                }
                at += count.max(1);
            }
            n
        };
        assert_eq!(decorations(&words, viso_spirv::DECO_INDEX, 1), 1);
        assert_eq!(decorations(&words, viso_spirv::DECO_INDEX, 0), 1);
    }

    #[test]
    fn spirv_is_written_the_same_every_time() {
        // A pipeline cache keys on the module's bytes.
        for p in PROGRAMS.iter().chain(SCENE_PROGRAMS) {
            assert_eq!(emit_spirv(&(p.ir)()), emit_spirv(&(p.ir)()), "{}", p.name);
        }
    }

    #[test]
    fn each_language_is_served_for_every_shaded_kind() {
        for lang in [
            ShaderLang::Msl,
            ShaderLang::Wgsl,
            ShaderLang::Hlsl,
            ShaderLang::SpirV,
            ShaderLang::Glsl,
        ] {
            let code = shader_code(PrimitiveKind::Blur, lang).unwrap();
            assert_eq!(code.lang(), lang);
        }
        assert_eq!(shader_code(PrimitiveKind::Layer, ShaderLang::Msl), None);
        assert_eq!(
            shader_code(PrimitiveKind::Path, ShaderLang::Hlsl),
            shader_code(PrimitiveKind::Mesh, ShaderLang::Hlsl)
        );
    }
}
