//! IR → Metal Shading Language codegen (the "backend codegen" stage; MSL
//! first).
//!
//! [`emit_msl`] prints the declarations of one [`ShaderIr`] — the `InstanceIn`/
//! `VertexIn` attribute struct, the inline `Uniforms`, the `VOut` varyings, and
//! the two entry-point signatures — from the typed interface, then splices in the
//! IR's verbatim body fragments. [`emit_schema_attrs`] projects the *same* attribute
//! field list to an [`InstanceSchema`]. Because both read one field list, the MSL
//! struct and the validated schema cannot drift — the duplication the built-ins
//! used to carry (a hand-written `packed_float*` struct beside a parallel
//! `SchemaAttr` list, kept in lockstep only by name-order test assertions) is
//! gone.
//!
//! The generated text is byte-for-byte the historical hand-written MSL: the
//! declarations reproduce the exact spacing/alignment the built-ins shipped and
//! the bodies are carried verbatim, so migrating the source of truth to the IR
//! changes no produced Metal and needs no on-device recompile to trust (the
//! headless backend never compiles MSL — see `viso-msl-reserved-half`). A test
//! asserts `emit_msl(&quad_ir())` equals the frozen pre-migration text in
//! [`testdata`](crate::ir::testdata) (and the three others).

use std::fmt::Write as _;

use viso_gpu_abi::InstanceSchema;

use crate::ir::module::{IrField, ShaderIr, Varying, VertexSource, mentions};

/// Project the IR's attribute field list onto the [`InstanceSchema`] the pipeline
/// validates the derived `#[derive(GpuPod)]` layout against. Same field
/// list, same order as the emitted MSL attribute struct.
///
/// Returns an owned attribute vector; the caller (`msl.rs`) caches it behind a
/// per-primitive `OnceLock` to hand out the `&'static` slice [`InstanceSchema`]
/// borrows — a one-time cold-path (pipeline-registration) cost.
pub fn emit_schema_attrs(ir: &ShaderIr) -> Vec<viso_gpu_abi::SchemaAttr> {
    ir.schema_attrs()
}

/// Build an [`InstanceSchema`] from a `&'static` attribute slice previously
/// produced by [`emit_schema_attrs`] and cached to `'static`. Split from
/// [`emit_schema_attrs`] because `InstanceSchema` borrows its attributes for
/// `'static`, which only the caller's cache can provide.
pub fn schema_from_attrs(attrs: &'static [viso_gpu_abi::SchemaAttr]) -> InstanceSchema {
    InstanceSchema { attributes: attrs }
}

/// Emit the complete MSL program for `ir`, byte-for-byte matching the historical
/// hand-written source for the built-ins.
pub fn emit_msl(ir: &ShaderIr) -> String {
    emit(ir, false)
}

/// Emit the MSL program for `ir`, an image program, sampling its texture out
/// of a table of `capacity` the draw binds at fragment buffer
/// [`viso_gpu_abi::TEXTURE_TABLE_BUFFER`], the entry each instance's `slot` names: draws of
/// different textures share one draw.
pub fn emit_msl_texture_table(ir: &ShaderIr, capacity: u32) -> String {
    assert_eq!(ir.texture_count, 1, "a table stands for one texture");
    let mut out = emit(ir, false);
    let open = "fragment float4 fragment_main(VOut in [[stage_in]],\n";
    let at = out
        .find(open)
        .expect("an image program has a fragment entry");
    out.insert_str(
        at,
        &format!("struct TextureTable {{\n    array<texture2d<float>, {capacity}> t;\n}};\n\n"),
    );
    let texture = "                              texture2d<float> tex [[texture(0)]],\n";
    let table = format!(
        "                              constant TextureTable& table [[buffer({})]],\n",
        viso_gpu_abi::TEXTURE_TABLE_BUFFER
    );
    out = out.replacen(texture, &table, 1);
    let body = "sampler samp [[sampler(0)]]) {\n";
    let at = out.rfind(body).expect("the fragment binds its sampler") + body.len();
    out.insert_str(at, "    texture2d<float> tex = table.t[uint(in.slot)];\n");
    out
}

/// Emit the MSL program for `ir`, a scene mesh program
/// ([`VertexSource::PerVertexInstanced`]), drawn in a two-view pass by
/// vertex amplification: its uniform block one a view, end to end, the
/// vertex stage reading its amplification's and drawing into that layer,
/// the fragment stage reading the layer's.
pub fn emit_msl_multiview(ir: &ShaderIr) -> String {
    assert_eq!(
        ir.vertex_source,
        VertexSource::PerVertexInstanced,
        "only a scene mesh program draws two views at once"
    );
    emit(ir, true)
}

fn emit(ir: &ShaderIr, multiview: bool) -> String {
    // The hand-written sources open with a newline right after `r#"` and close
    // with a trailing newline before `"#`; reproduce both.
    let mut out = String::with_capacity(1024);
    out.push('\n');
    out.push_str("#include <metal_stdlib>\n");
    out.push_str("using namespace metal;\n\n");
    let packs = [ir.vertex_body, ir.helpers, ir.fragment_body]
        .iter()
        .any(|b| b.contains("pack_half2("));
    if packs {
        out.push_str(HALF_PACKING);
    }
    if ir.dual_source() {
        out.push_str(DUAL_OUT);
    }

    emit_attr_struct(&mut out, ir);
    out.push('\n');
    emit_uniforms(&mut out, ir);
    out.push('\n');
    emit_vout(&mut out, ir, multiview);
    out.push('\n');

    if multiview {
        emit_multiview_vertex_entry(&mut out, ir);
    } else {
        emit_vertex_entry(&mut out, ir);
    }

    if !ir.helpers.is_empty() {
        out.push('\n');
        out.push_str(ir.helpers);
        out.push('\n');
    }

    out.push('\n');
    emit_fragment_entry(&mut out, ir, multiview);

    out
}

/// The body language's half-float packing, which Metal spells as casts.
const HALF_PACKING: &str = "\
static inline uint pack_half2(float2 v) {
    return as_type<uint>(half2(v));
}

static inline float2 unpack_half2(uint w) {
    return float2(as_type<half2>(w));
}

";

/// A dual-source fragment's two outputs to the blend at color 0, and the
/// `dual` its body returns them by.
const DUAL_OUT: &str = "\
struct VisoDual {
    float4 color [[color(0), index(0)]];
    float4 blend [[color(0), index(1)]];
};

static inline VisoDual dual(float4 color, float4 blend) {
    return VisoDual{color, blend};
}

";

/// `struct InstanceIn { ... };` / `struct VertexIn { ... };` — the attribute
/// struct, one `packed_*`/scalar field per IR attribute in declaration order.
fn emit_attr_struct(out: &mut String, ir: &ShaderIr) {
    out.push_str("struct ");
    out.push_str(ir.vertex_source.attr_struct_name());
    out.push_str(" {\n");
    for f in ir.attributes {
        push_field(out, f);
    }
    out.push_str("};\n");
    if ir.vertex_source == VertexSource::PerVertexInstanced {
        out.push_str("\nstruct InstanceIn {\n");
        for f in ir.instance_attributes {
            push_field(out, f);
        }
        out.push_str("};\n");
    }
}

/// `struct Uniforms { ... };` — the inline uniform block (viewport, etc.),
/// then a scene program's further blocks.
fn emit_uniforms(out: &mut String, ir: &ShaderIr) {
    out.push_str("struct Uniforms {\n");
    for f in ir.uniforms {
        push_field(out, f);
    }
    out.push_str("};\n");
    for block in ir.bindings.map_or(&[][..], |b| b.blocks) {
        let _ = writeln!(out, "\nstruct {} {{", block.struct_name);
        for f in block.fields {
            push_field(out, f);
        }
        out.push_str("};\n");
    }
}

/// `struct VOut { ... };` — the varyings. `position` carries its `[[position]]`
/// attribute; any varyings that carry a trailing line comment are column-aligned
/// exactly as the hand-written source, so the emitted text matches byte-for-byte.
fn emit_vout(out: &mut String, ir: &ShaderIr, multiview: bool) {
    out.push_str("struct VOut {\n");

    // The comment column is the widest commented field's declaration length plus
    // a four-space minimum gap, matching how the built-ins were hand-aligned.
    let comment_col = ir
        .varyings
        .iter()
        .filter(|v| !v.comment.is_empty())
        .map(varying_decl_len)
        .max()
        .map(|w| w + 4);

    for v in ir.varyings {
        push_varying(out, v, comment_col);
    }
    if multiview {
        out.push_str("    uint viso_view [[render_target_array_index]];\n");
    }
    out.push_str("};\n");
}

/// The length of a varying's `    <value-type> <name>;` declaration (four-space
/// indent + type + space + name + semicolon), used to align trailing comments.
fn varying_decl_len(v: &Varying) -> usize {
    4 + v.ty.msl_value_type().len() + 1 + v.name.len() + 1
}

/// One attribute/uniform field line: `    <field-type> <name>;`. Field types use
/// the packed spelling for vectors (`packed_float2`), bare for scalars.
fn push_field(out: &mut String, f: &IrField) {
    out.push_str("    ");
    out.push_str(&f.ty.msl_field_type());
    out.push(' ');
    out.push_str(f.name);
    if f.count > 0 {
        let _ = write!(out, "[{}]", f.count);
    }
    out.push_str(";\n");
}

/// One `VOut` varying line: `    <value-type> <name><attr>;` plus an optional
/// column-aligned `// <comment>`. Value types use the unpacked spelling
/// (`float2`), since varyings are interpolated stage-in/out values, not storage.
fn push_varying(out: &mut String, v: &Varying, comment_col: Option<usize>) {
    out.push_str("    ");
    out.push_str(&v.ty.msl_value_type());
    out.push(' ');
    out.push_str(v.name);
    out.push_str(v.attr);
    out.push(';');
    if !v.comment.is_empty() {
        // Pad from the current line width to the aligned comment column.
        let width = varying_decl_len(v);
        let col = comment_col.unwrap_or(width);
        for _ in width..col {
            out.push(' ');
        }
        out.push_str("// ");
        out.push_str(v.comment);
    }
    out.push('\n');
}

/// The `vertex VOut vertex_main(...)` entry point: the signature reflects the
/// data source (per-instance reads `[[instance_id]]` + the instance buffer;
/// per-vertex reads only the vertex buffer), then the verbatim vertex body
/// indented four spaces.
fn emit_vertex_entry(out: &mut String, ir: &ShaderIr) {
    match ir.vertex_source {
        VertexSource::PerInstance => {
            out.push_str("vertex VOut vertex_main(uint vid [[vertex_id]],\n");
            out.push_str("                        uint iid [[instance_id]],\n");
            out.push_str(
                "                        const device InstanceIn* instances [[buffer(1)]],\n",
            );
            out.push_str("                        constant Uniforms& u [[buffer(0)]]) {\n");
        }
        VertexSource::PerVertex => {
            out.push_str("vertex VOut vertex_main(uint vid [[vertex_id]],\n");
            out.push_str("                        const device VertexIn* verts [[buffer(0)]],\n");
            out.push_str("                        constant Uniforms& u [[buffer(1)]]) {\n");
        }
        VertexSource::PerVertexInstanced => {
            out.push_str("vertex VOut vertex_main(uint vid [[vertex_id]],\n");
            out.push_str("                        uint iid [[instance_id]],\n");
            out.push_str("                        const device VertexIn* verts [[buffer(0)]],\n");
            out.push_str(
                "                        const device InstanceIn* instances [[buffer(1)]],\n",
            );
            out.push_str("                        constant Uniforms& u [[buffer(2)]]");
            for (i, block) in ir.bindings.map_or(&[][..], |b| b.blocks).iter().enumerate() {
                let _ = write!(
                    out,
                    ",\n                        constant {}& {} [[buffer({})]]",
                    block.struct_name,
                    block.name,
                    3 + i
                );
            }
            // The textures and samplers the vertex stage reads, at their
            // slots.
            if let Some(b) = ir.bindings {
                for (i, t) in b.textures.iter().enumerate() {
                    if mentions(ir.vertex_body, t.name) {
                        let _ = write!(
                            out,
                            ",\n                        texture2d<float> {} [[texture({i})]]",
                            t.name
                        );
                    }
                }
                for (i, name) in b.samplers.iter().enumerate() {
                    if mentions(ir.vertex_body, name) {
                        let _ = write!(
                            out,
                            ",\n                        sampler {name} [[sampler({i})]]"
                        );
                    }
                }
            }
            out.push_str(") {\n");
        }
    }
    push_body(out, ir.vertex_body);
    out.push_str("}\n");
}

/// A scene mesh program's vertex entry drawing two views by vertex
/// amplification: its body as a function of the view's uniform block,
/// called with the amplification's, which picks the layer it draws into.
fn emit_multiview_vertex_entry(out: &mut String, ir: &ShaderIr) {
    const PAD: &str = "                        ";
    let blocks = ir.bindings.map_or(&[][..], |b| b.blocks);
    // The resources the body reads, as parameters and as arguments.
    let mut params = Vec::new();
    let mut entry = Vec::new();
    let mut args = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        params.push(format!("constant {}& {}", block.struct_name, block.name));
        entry.push(format!(
            "constant {}& {} [[buffer({})]]",
            block.struct_name,
            block.name,
            3 + i
        ));
        args.push(block.name.to_owned());
    }
    if let Some(b) = ir.bindings {
        for (i, t) in b.textures.iter().enumerate() {
            if mentions(ir.vertex_body, t.name) {
                params.push(format!("texture2d<float> {}", t.name));
                entry.push(format!("texture2d<float> {} [[texture({i})]]", t.name));
                args.push(t.name.to_owned());
            }
        }
        for (i, name) in b.samplers.iter().enumerate() {
            if mentions(ir.vertex_body, name) {
                params.push(format!("sampler {name}"));
                entry.push(format!("sampler {name} [[sampler({i})]]"));
                args.push((*name).to_owned());
            }
        }
    }
    out.push_str("static VOut viso_vertex(uint vid, uint iid,\n");
    let _ = write!(
        out,
        "{PAD}const device VertexIn* verts,\n{PAD}const device InstanceIn* instances,\n{PAD}constant Uniforms& u"
    );
    for p in &params {
        let _ = write!(out, ",\n{PAD}{p}");
    }
    out.push_str(") {\n");
    push_body(out, ir.vertex_body);
    out.push_str("}\n\n");
    out.push_str("vertex VOut vertex_main(uint vid [[vertex_id]],\n");
    let _ = write!(
        out,
        "{PAD}uint iid [[instance_id]],\n{PAD}ushort viso_amp [[amplification_id]],\n\
         {PAD}const device VertexIn* verts [[buffer(0)]],\n\
         {PAD}const device InstanceIn* instances [[buffer(1)]],\n\
         {PAD}constant Uniforms* viso_views [[buffer(2)]]"
    );
    for e in &entry {
        let _ = write!(out, ",\n{PAD}{e}");
    }
    out.push_str(") {\n");
    out.push_str("    VOut o = viso_vertex(vid, iid, verts, instances, viso_views[viso_amp]");
    for a in &args {
        let _ = write!(out, ", {a}");
    }
    out.push_str(");\n    o.viso_view = viso_amp;\n    return o;\n}\n");
}

/// The `fragment float4 fragment_main(...)` entry point, returning a
/// `VisoDual` where the body hands a blend two sources. Textured primitives
/// bind one `texture2d<float>` per texture plus a single shared `sampler`;
/// untextured ones take only `stage_in`.
///
/// Texture slots are named by role, not by index: slot 0 is always `tex` (the
/// primary source), slot 1 `dst_tex` (the destination a blend reads). One
/// sampler serves every slot — Viso's textured built-ins all sample
/// clamp-to-edge with the same filter.
fn emit_fragment_entry(out: &mut String, ir: &ShaderIr, multiview: bool) {
    let ret = if ir.dual_source() {
        "VisoDual"
    } else {
        "float4"
    };
    if let Some(bindings) = ir.bindings {
        // A scene program: its blocks after `u`, its textures and samplers
        // by slot.
        const PAD: &str = "                              ";
        let _ = writeln!(out, "fragment {ret} fragment_main(VOut in [[stage_in]],");
        let _ = write!(
            out,
            "{PAD}constant Uniforms{} [[buffer({})]]",
            if multiview { "* viso_views" } else { "& u" },
            ir.vertex_source.uniform_buffer_index()
        );
        for (i, block) in bindings.blocks.iter().enumerate() {
            let _ = write!(
                out,
                ",\n{PAD}constant {}& {} [[buffer({})]]",
                block.struct_name,
                block.name,
                ir.vertex_source.uniform_buffer_index() + 1 + i as u32
            );
        }
        for (i, t) in bindings.textures.iter().enumerate() {
            let _ = write!(out, ",\n{PAD}texture2d<float> {} [[texture({i})]]", t.name);
        }
        for (i, name) in bindings.samplers.iter().enumerate() {
            let _ = write!(out, ",\n{PAD}sampler {name} [[sampler({i})]]");
        }
        out.push_str(") {\n");
        if multiview {
            out.push_str("    constant Uniforms& u = viso_views[in.viso_view];\n");
        }
    } else if ir.texture_count >= 1 {
        let _ = writeln!(out, "fragment {ret} fragment_main(VOut in [[stage_in]],");
        if reads_uniforms(ir.fragment_body) {
            let _ = writeln!(
                out,
                "                              constant Uniforms& u [[buffer({})]],",
                ir.vertex_source.uniform_buffer_index()
            );
        }
        out.push_str("                              texture2d<float> tex [[texture(0)]],\n");
        if ir.texture_count >= 2 {
            out.push_str(
                "                              texture2d<float> dst_tex [[texture(1)]],\n",
            );
        }
        out.push_str("                              sampler samp [[sampler(0)]]) {\n");
    } else if ir.vertex_source.uniform_buffer() || reads_uniforms(ir.fragment_body) {
        let _ = writeln!(out, "fragment {ret} fragment_main(VOut in [[stage_in]],");
        let _ = writeln!(
            out,
            "                              constant Uniforms& u [[buffer({})]]) {{",
            ir.vertex_source.uniform_buffer_index()
        );
    } else {
        let _ = writeln!(out, "fragment {ret} fragment_main(VOut in [[stage_in]]) {{");
    }
    push_body(out, ir.fragment_body);
    out.push_str("}\n");
}

/// Whether a fragment body reads the uniform block `u`.
fn reads_uniforms(body: &str) -> bool {
    body.match_indices("u.").any(|(at, _)| {
        !body[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
    })
}

/// Splice a verbatim body fragment into an entry point: each non-empty line is
/// indented four spaces; empty lines stay empty (no trailing whitespace).
fn push_body(out: &mut String, body: &str) {
    for line in body.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ir::codegen_msl::emit_msl;
    use crate::ir::module::{
        analytic_capsule_ir, analytic_ellipse_ir, analytic_line_ir, analytic_rrect_ir,
        analytic_shadow_ir, glyphrun_ir, image_ir, mesh_ir, mtsdf_ir, quad_ir,
    };
    use crate::ir::testdata::{
        ANALYTIC_CAPSULE_MSL_ORIGINAL, ANALYTIC_ELLIPSE_MSL_ORIGINAL, ANALYTIC_LINE_MSL_ORIGINAL,
        ANALYTIC_RRECT_MSL_ORIGINAL, ANALYTIC_SHADOW_MSL_ORIGINAL, GLYPHRUN_MSL_ORIGINAL,
        GRADIENT_MSL_ORIGINAL, IMAGE_MSL_ORIGINAL, MESH_MSL_ORIGINAL, MTSDF_MSL_ORIGINAL,
        QUAD_MSL_ORIGINAL,
    };

    // The oracle is the *frozen* pre-Slice-Q hand-written text (see `testdata`),
    // not the live `msl.rs` accessors — those now project from the same IR the
    // codegen does, so comparing against them would be a tautology. Byte equality
    // against the frozen text proves the IR migration produced identical Metal, so
    // no on-device recompile is needed to trust it.

    #[test]
    fn quad_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&quad_ir()), QUAD_MSL_ORIGINAL);
    }

    #[test]
    fn image_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&image_ir()), IMAGE_MSL_ORIGINAL);
    }

    #[test]
    fn glyphrun_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&glyphrun_ir()), GLYPHRUN_MSL_ORIGINAL);
    }

    #[test]
    fn mtsdf_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&mtsdf_ir()), MTSDF_MSL_ORIGINAL);
    }

    #[test]
    fn mesh_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&mesh_ir()), MESH_MSL_ORIGINAL);
    }

    #[test]
    fn analytic_rrect_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&analytic_rrect_ir()), ANALYTIC_RRECT_MSL_ORIGINAL);
    }

    #[test]
    fn analytic_ellipse_msl_is_byte_equivalent() {
        assert_eq!(
            emit_msl(&analytic_ellipse_ir()),
            ANALYTIC_ELLIPSE_MSL_ORIGINAL
        );
    }

    #[test]
    fn analytic_capsule_msl_is_byte_equivalent() {
        assert_eq!(
            emit_msl(&analytic_capsule_ir()),
            ANALYTIC_CAPSULE_MSL_ORIGINAL
        );
    }

    #[test]
    fn analytic_line_msl_is_byte_equivalent() {
        assert_eq!(emit_msl(&analytic_line_ir()), ANALYTIC_LINE_MSL_ORIGINAL);
    }

    #[test]
    fn gradient_msl_is_byte_equivalent() {
        use crate::ir::module::gradient_ir;
        assert_eq!(emit_msl(&gradient_ir()), GRADIENT_MSL_ORIGINAL);
    }

    #[test]
    fn analytic_shadow_msl_is_byte_equivalent() {
        assert_eq!(
            emit_msl(&analytic_shadow_ir()),
            ANALYTIC_SHADOW_MSL_ORIGINAL
        );
    }
}
