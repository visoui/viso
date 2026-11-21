//! A `view!` painting with a shader embeds it packed at build time: the
//! target backend's code beside the reference interpreter's program, loaded
//! once and shared by every mount, its node painting with the program and
//! the value's parameters. A build drawing on the CPU runs the program as the
//! Rust `view!` built from it. A node's `paint` draws it through an embedded
//! shader the same way.

use std::sync::Arc;

use viso::ui::{
    BindingTable, BuildCx, Content, NodeId, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists,
};
use viso_gpu::{Backend, GpuBackend, ProgramCode, ShaderLang};

/// `build` built into a fresh store: the store and the root.
fn mount<H: Into<viso::ui::Handle>>(
    build: impl FnOnce(&mut BuildCx<'_>) -> H,
) -> (NodeStore, NodeId) {
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        build(&mut cx).into().id()
    };
    (store, root)
}

/// The program the shader view of the card at `root` paints with.
fn painted(store: &NodeStore, root: NodeId) -> Arc<viso_ui::shader::BrushProgram> {
    let view = store.arena().first_child(root).unwrap();
    let Some(Content::Shader {
        program, params, ..
    }) = store.content_payload(view)
    else {
        panic!("{:?}", store.content_payload(view));
    };
    let program = Arc::clone(store.shaders().get(*program).unwrap());
    assert_eq!(params.len(), program.layout.stride as usize);
    program
}

#[test]
fn an_embedded_shader_paints_its_view_with_the_targets_code() {
    let (store, root) = mount(viso::view!("fixtures/shader_card.vs"));
    let program = painted(&store, root);
    assert_eq!(&*program.name, "Ripple");
    let langs: Vec<ShaderLang> = program.code.iter().map(|c| c.lang()).collect();
    let target = <Backend as GpuBackend>::SHADER_LANG;
    if target == ShaderLang::None {
        assert_eq!(langs, [ShaderLang::None]);
    } else {
        assert_eq!(langs, [target, ShaderLang::None]);
    }
    let Some(ProgramCode::Cpu(cpu)) = program.code_for(ShaderLang::None) else {
        panic!("the interpreter's program");
    };
    assert_eq!(
        cpu.is_native(),
        target == ShaderLang::None,
        "the CPU runs the Rust built from it where it draws"
    );

    let (again, root) = mount(viso::view!("fixtures/shader_card.vs"));
    assert!(
        Arc::ptr_eq(&painted(&again, root), &program),
        "loaded once, shared by every mount"
    );
}

#[test]
fn an_embedded_paint_draws_its_node_through_the_program() {
    let (mut store, root) = mount(viso::view!("fixtures/paint_card.vs"));
    let screen = viso_ui::Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    };
    store.layout(root, screen, &mut Vec::new());
    let mut out = Vec::new();
    viso_ui::paint::paint_tree(&store, root, &mut out);
    let draw = out
        .iter()
        .find_map(|p| match p {
            viso_ui::Primitive::LayerProgram(draw) => Some(draw),
            _ => None,
        })
        .expect("the text drawn through its program");
    let program = store.shaders().get(draw.program).unwrap();
    assert_eq!(&*program.name, "Glow");
    assert_eq!(draw.params.len(), program.layout.stride as usize);
    let at = program.layout.params[program.layout.param("strength").unwrap()].offset as usize;
    let strength = f32::from_le_bytes(draw.params[at..at + 4].try_into().unwrap());
    assert_eq!(strength, 0.5);
}
