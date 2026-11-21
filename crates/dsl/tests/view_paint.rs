//! A node drawn through a shader by its `paint`: the value is a shader's
//! parameters, the shader samples what the node drew as its one texture,
//! `picture`; the view names the shader in its table, the mounted node is
//! drawn offscreen and composited through the program, and a parameter
//! change replaces only the parameters, repainting the node alone.

mod support;

use std::sync::Arc;

use support::Rt;
use viso_dsl::frontend::compile_file;
use viso_dsl::view_behavior::view_behavior;
use viso_schema::view::control::ControlKind;
use viso_ui::{DirtyClass, NodeId, Primitive};

/// A brush `Glow` with `members`, sampling what it is given.
fn glow(members: &str) -> String {
    format!(
        "shader Glow {{
    instance strength: F32;
    {members}
    fragment() -> Vec4F32 {{
        return Vec4F32(strength * uv.x, 0.0, 0.0, 1.0);
    }}
}}"
    )
}

const PICTURE: &str = "texture picture: Texture2D<Vec4F32>;
    sampler smooth: Sampler;";

/// A card whose text is drawn through `Glow`, after `shaders`, by `value`;
/// a click on the first row adds to the glow's strength.
fn card(shaders: &str, value: &str) -> String {
    format!(
        "{shaders}
export component Card {{
    state strength: F32 = 0.5;
    view {{
        Column {{
            width: 400dp;
            height: 300dp;
            Text {{ width: 20dp; height: 20dp; on click {{ strength = strength + 0.25; }} }}
            Text(\"hi\") {{ paint: {value}; }}
        }}
    }}
}}"
    )
}

fn errors(source: &str) -> Vec<(String, String)> {
    compile_file(source, &support::origin())
        .errors()
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect()
}

#[test]
fn a_paint_names_its_shader_in_the_views_table() {
    let source = card(&glow(PICTURE), "Glow { strength: strength }");
    let compiled = compile_file(&source, &support::origin());
    let found: Vec<_> = compiled.errors().collect();
    assert!(found.is_empty(), "{found:#?}");
    let view = view_behavior(&compiled).unwrap().unwrap();
    let names: Vec<&str> = view
        .shaders
        .iter()
        .map(|brush| &*brush.program.name)
        .collect();
    assert_eq!(names, ["Glow"]);
    let painted: Vec<_> = view
        .controls()
        .filter(|(_, control)| control.paint.is_some())
        .map(|(_, control)| (control.kind, control.paint_shader, control.shader))
        .collect();
    assert_eq!(painted, [(ControlKind::Label, Some(0), None)]);
}

#[test]
fn a_paint_takes_only_a_shaders_parameters() {
    let found = errors(&card(&glow(PICTURE), "0.5"));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].0 == "E2103" && found[0].1.contains("`paint` takes a shader's parameters"),
        "{found:?}"
    );
}

#[test]
fn a_paint_shader_samples_one_texture_what_the_node_drew() {
    for (members, samples) in [
        ("", "no texture"),
        (
            "texture photo: Texture2D<Vec4F32>;
    sampler smooth: Sampler;",
            "`photo`",
        ),
        (
            "texture picture: Texture2D<Vec4F32>;
    texture photo: Texture2D<Vec4F32>;
    sampler smooth: Sampler;",
            "`picture`, `photo`",
        ),
    ] {
        let value = match samples {
            "no texture" => "Glow { strength: 1.0 }",
            _ if members.contains("photo") => {
                "Glow { strength: 1.0, photo: asset(\"missing.png\") }"
            }
            _ => "Glow { strength: 1.0 }",
        };
        let found = errors(&card(&glow(members), value));
        assert!(
            found.iter().any(|(code, message)| code == "E8107"
                && message
                    .contains("`paint` draws the node through a shader sampling one texture")
                && message.ends_with(&format!("`Glow` samples {samples}"))),
            "{members}: {found:#?}"
        );
    }
}

/// The program marker the subtree of `node` is composited through, when
/// it is.
fn through(rt: &Rt, node: NodeId) -> Option<(viso_ui::shader::ProgramSlot, Arc<[u8]>)> {
    let mut out = Vec::new();
    viso_ui::paint::paint_tree(&rt.store, node, &mut out);
    out.iter().find_map(|p| match p {
        Primitive::LayerProgram(draw) => Some((draw.program, Arc::clone(&draw.params))),
        _ => None,
    })
}

fn strength(rt: &Rt, slot: viso_ui::shader::ProgramSlot, params: &[u8]) -> f32 {
    let program = rt.store.shaders().get(slot).expect("an occupied slot");
    assert_eq!(&*program.name, "Glow");
    assert_eq!(program.layout.textures.len(), 1);
    let param = &program.layout.params[program.layout.param("strength").expect("a parameter")];
    let at = param.offset as usize;
    f32::from_le_bytes(params[at..at + 4].try_into().unwrap())
}

#[test]
fn a_mounted_paint_draws_its_node_through_the_program_and_a_change_only_repaints() {
    for packaged in [false, true] {
        let source = card(&glow(PICTURE), "Glow { strength: strength }");
        let mut rt = match packaged {
            false => Rt::mount(&source),
            true => Rt::packaged(&source),
        };
        let nodes = rt.descendants();
        let (button, text) = (nodes[1], nodes[2]);
        assert_eq!(through(&rt, button), None, "a node without a paint");
        let (slot, params) = through(&rt, text).expect("drawn through its program");
        assert_eq!(strength(&rt, slot, &params), 0.5);

        rt.store.clear_dirty();
        rt.press(0);
        rt.settle();
        let dirty = rt.store.dirty(text);
        assert!(dirty.contains(DirtyClass::PAINT), "{dirty:?}");
        assert!(
            !dirty.intersects(DirtyClass::MEASURE | DirtyClass::LAYOUT),
            "{dirty:?}"
        );
        rt.frame();
        let (after, params) = through(&rt, text).expect("still drawn through it");
        assert_eq!(after, slot, "a parameter change keeps the program");
        assert_eq!(strength(&rt, after, &params), 0.75);
        assert_eq!(rt.store.shaders().iter().count(), 1);
    }
}

#[test]
fn a_reload_dropping_the_paint_draws_the_node_as_it_is() {
    let mut rt = Rt::mount(&card(&glow(PICTURE), "Glow { strength: 0.5 }"));
    let text = rt.descendants()[2];
    assert!(through(&rt, text).is_some());
    rt.reload(&card(&glow(PICTURE), "Glow { strength: 0.5 }").replace(
        "Text(\"hi\") { paint: Glow { strength: 0.5 }; }",
        "Text(\"hi\") { }",
    ));
    let text = rt.descendants()[2];
    assert_eq!(through(&rt, text), None);
    assert_eq!(rt.store.shaders().iter().count(), 0, "the slot let go");
}
