use viso_gpu_abi::scene::{HookPoint, SceneProgram};
use viso_gpu_abi::{ShaderCode, ShaderLang};

use super::*;
use crate::program::Local;

fn e(ty: Ty, kind: ExprKind) -> Expr {
    Expr::new(ty, kind)
}

fn local(ty: Ty, l: u32) -> Expr {
    e(ty, ExprKind::Local(l))
}

fn f32(v: f32) -> Expr {
    e(Ty::F32, ExprKind::F32(v))
}

fn bin(op: BinaryOp, ty: Ty, a: Expr, b: Expr) -> Expr {
    e(ty, ExprKind::Binary(op, Box::new(a), Box::new(b)))
}

fn function(name: &str, params: &[Ty], ret: Ty, body: Vec<Stmt>) -> Function {
    Function {
        name: name.into(),
        stage: None,
        params: params.len() as u32,
        builtins: Vec::new(),
        ret,
        locals: params
            .iter()
            .enumerate()
            .map(|(k, &ty)| Local {
                name: format!("p{k}").into(),
                ty,
                mutable: false,
            })
            .collect(),
        body: Block(body),
        span: Span::default(),
    }
}

/// Names `f`'s parameters `names`, by index.
fn named(f: &mut Function, names: &[(usize, &str)]) {
    for &(k, name) in names {
        f.locals[k].name = name.into();
    }
}

fn uniform(name: &str, ty: Ty) -> crate::program::Binding {
    crate::program::Binding {
        name: name.into(),
        ty,
        span: Span::default(),
    }
}

/// Rust: its base tinted by `tint` and darkened by the clock; cut away where
/// the first texture coordinate passes `cut`; rougher by `wear` through a
/// helper with a loop.
fn rust() -> Program {
    let at = [Ty::VEC3, Ty::VEC3, Ty::VEC2];
    // fn wear(k: F32) -> F32: k summed four times, a quarter each.
    let mut wear = function("wear", &[Ty::F32], Ty::F32, Vec::new());
    wear.locals.push(Local {
        name: "sum".into(),
        ty: Ty::F32,
        mutable: true,
    });
    wear.locals.push(Local {
        name: "i".into(),
        ty: Ty::I32,
        mutable: false,
    });
    wear.body = Block(vec![
        Stmt::Let(1, f32(0.0)),
        Stmt::For(Box::new(Loop {
            var: 2,
            start: e(Ty::I32, ExprKind::I32(0)),
            end: e(Ty::I32, ExprKind::I32(4)),
            inclusive: false,
            max: 4,
            guarded: false,
            body: Block(vec![Stmt::Assign(
                Place {
                    root: Root::Local(1),
                    path: Vec::new(),
                },
                bin(
                    BinaryOp::Add,
                    Ty::F32,
                    local(Ty::F32, 1),
                    bin(BinaryOp::Mul, Ty::F32, local(Ty::F32, 0), f32(0.25)),
                ),
            )]),
        })),
        Stmt::Return(Some(local(Ty::F32, 1))),
    ]);
    let tint = local(Ty::VEC3, 4);
    let time = local(Ty::F32, 5);
    let dim = bin(
        BinaryOp::Sub,
        Ty::F32,
        f32(1.0),
        bin(BinaryOp::Mul, Ty::F32, time, f32(0.1)),
    );
    let rgb = bin(
        BinaryOp::Mul,
        Ty::VEC3,
        bin(
            BinaryOp::Mul,
            Ty::VEC3,
            e(
                Ty::VEC3,
                ExprKind::Swizzle(Box::new(local(Ty::VEC4, 3)), [0, 1, 2, 0]),
            ),
            tint,
        ),
        dim,
    );
    let mut albedo = function(
        "albedo",
        &[at[0], at[1], at[2], Ty::VEC4, Ty::VEC3, Ty::F32],
        Ty::VEC4,
        vec![Stmt::Return(Some(e(
            Ty::VEC4,
            ExprKind::Construct(vec![
                rgb,
                e(
                    Ty::F32,
                    ExprKind::Swizzle(Box::new(local(Ty::VEC4, 3)), [3, 0, 0, 0]),
                ),
            ]),
        )))],
    );
    named(&mut albedo, &[(4, "tint"), (5, TIME)]);
    let u = e(
        Ty::F32,
        ExprKind::Swizzle(Box::new(local(Ty::VEC2, 1)), [0, 0, 0, 0]),
    );
    let mut clip = function(
        "clip",
        &[Ty::VEC3, Ty::VEC2, Ty::F32],
        Ty::BOOL,
        vec![Stmt::Return(Some(bin(
            BinaryOp::Gt,
            Ty::BOOL,
            u,
            local(Ty::F32, 2),
        )))],
    );
    named(&mut clip, &[(2, "cut")]);
    let rm = local(Ty::VEC2, 3);
    let worn = e(Ty::F32, ExprKind::Call(0, vec![local(Ty::F32, 4)]));
    let mut surface = function(
        "surface",
        &[at[0], at[1], at[2], Ty::VEC2, Ty::F32],
        Ty::VEC2,
        vec![Stmt::Return(Some(e(
            Ty::VEC2,
            ExprKind::Construct(vec![
                bin(
                    BinaryOp::Add,
                    Ty::F32,
                    e(
                        Ty::F32,
                        ExprKind::Swizzle(Box::new(rm.clone()), [0, 0, 0, 0]),
                    ),
                    worn,
                ),
                e(Ty::F32, ExprKind::Swizzle(Box::new(rm), [1, 0, 0, 0])),
            ]),
        )))],
    );
    named(&mut surface, &[(4, "wear")]);
    Program {
        name: "Rust".into(),
        uniforms: vec![
            uniform(VIEWPORT_SIZE, Ty::VEC2),
            uniform("tint", Ty::VEC3),
            uniform("cut", Ty::F32),
            uniform("wear", Ty::F32),
        ],
        functions: vec![wear, albedo, clip, surface],
        ..Program::default()
    }
}

fn point(uv: [f32; 2], time: f32) -> HookPoint {
    let mut params = [[0.0; 4]; HOOK_PARAMS];
    params[0] = [0.5, 0.25, 1.0, 0.0];
    params[1][0] = 0.6;
    params[2][0] = 0.2;
    HookPoint {
        world: [1.0, 2.0, 3.0],
        normal: [0.0, 1.0, 0.0],
        uv,
        time,
        params,
    }
}

#[test]
fn a_programs_hooks_are_found_with_its_parameters() {
    let hooks = SurfaceHooks::new(&rust()).unwrap();
    assert!(hooks.has(Hook::Albedo) && hooks.has(Hook::Clip) && hooks.has(Hook::Surface));
    assert!(!hooks.has(Hook::Normal) && !hooks.has(Hook::Emission));
    let names: Vec<(&str, u8, usize)> = hooks
        .params()
        .iter()
        .map(|p| (&*p.name, p.slot, p.floats()))
        .collect();
    assert_eq!(names, [("tint", 0, 3), ("cut", 1, 1), ("wear", 2, 1)]);
    assert_eq!(hooks.param("cut").map(|p| p.slot), Some(1));
    // Equal programs are the same hooks.
    assert_eq!(hooks.key(), SurfaceHooks::new(&rust()).unwrap().key());
}

#[test]
fn the_cpu_runs_the_hooks_as_written() {
    let hooks = SurfaceHooks::new(&rust()).unwrap();
    let cpu = hooks.cpu();
    let base = cpu.albedo(&point([0.5, 0.5], 2.0), [1.0, 1.0, 1.0, 0.5]);
    let want = [0.5 * 0.8, 0.25 * 0.8, 0.8, 0.5];
    for (b, w) in base.iter().zip(want) {
        assert!((b - w).abs() < 1e-6, "{base:?}");
    }
    assert!(!cpu.clip(&point([0.5, 0.0], 0.0)));
    assert!(cpu.clip(&point([0.7, 0.0], 0.0)));
    let rm = cpu.surface(&point([0.0; 2], 0.0), [0.3, 0.9]);
    assert!((rm[0] - 0.5).abs() < 1e-6 && rm[1] == 0.9, "{rm:?}");
    // A hook it lacks leaves its value.
    assert_eq!(
        cpu.emission(&point([0.0; 2], 0.0), [1.0, 2.0, 3.0]),
        [1.0, 2.0, 3.0]
    );
    assert_eq!(cpu.normal(&point([0.0; 2], 0.0)), [0.0, 1.0, 0.0]);
}

/// The programs that run hooks.
const HOOKED: [SceneProgram; 16] = [
    SceneProgram::Mesh,
    SceneProgram::WholeMesh,
    SceneProgram::WholeExtraMesh,
    SceneProgram::WholeDetailMesh,
    SceneProgram::WholeDetailExtraMesh,
    SceneProgram::SkinnedMesh,
    SceneProgram::ExtraMesh,
    SceneProgram::ExtraSkinnedMesh,
    SceneProgram::DetailMesh,
    SceneProgram::DetailSkinnedMesh,
    SceneProgram::DetailExtraMesh,
    SceneProgram::DetailExtraSkinnedMesh,
    SceneProgram::Depth,
    SceneProgram::SkinnedDepth,
    SceneProgram::ExtraDepth,
    SceneProgram::ExtraSkinnedDepth,
];

#[test]
fn every_mesh_and_depth_program_calls_hooks_in_every_language() {
    let hooks = SurfaceHooks::new(&rust()).unwrap();
    for program in HOOKED {
        for lang in [
            ShaderLang::Msl,
            ShaderLang::Wgsl,
            ShaderLang::Hlsl,
            ShaderLang::Glsl,
            ShaderLang::SpirV,
        ] {
            let code = crate::hooked_scene_program_code(program, &hooks, lang)
                .unwrap_or_else(|| panic!("{program:?} in {lang:?}"));
            assert_eq!(code.lang(), lang);
            match code {
                ShaderCode::Msl(s)
                | ShaderCode::Glsl(s)
                | ShaderCode::Hlsl(s)
                | ShaderCode::Wgsl(s) => {
                    assert!(
                        s.contains("hook_f1"),
                        "{program:?} in {lang:?} calls albedo"
                    );
                }
                ShaderCode::SpirV(b) => {
                    if let Some(Err(e)) = viso_spirv::khronos_validate(b, "vulkan1.0") {
                        panic!("{program:?}: {e}");
                    }
                }
                _ => unreachable!(),
            }
        }
        let cpu = crate::hooked_scene_program_code(program, &hooks, ShaderLang::None);
        assert!(matches!(cpu, Some(ShaderCode::Hooks(_))));
    }
    for other in [
        SceneProgram::LitMesh,
        SceneProgram::Sky,
        SceneProgram::Motion,
    ] {
        assert!(crate::hooked_scene_program_code(other, &hooks, ShaderLang::Msl).is_none());
    }
}

#[test]
fn a_hook_outside_its_rules_is_reported() {
    let mut p = rust();
    // The wrong signature.
    p.functions[2].ret = Ty::F32;
    p.functions[2].body = Block(vec![Stmt::Return(Some(f32(1.0)))]);
    let errors = SurfaceHooks::new(&p).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains("`clip` hook")),
        "{errors:?}"
    );
    // Too many parameters.
    let mut p = rust();
    for k in 0..3 {
        p.uniforms.push(uniform(&format!("extra{k}"), Ty::F32));
    }
    let errors = SurfaceHooks::new(&p).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains("at most")),
        "{errors:?}"
    );
    // A parameter past the fixed ones that is no material parameter.
    let mut p = rust();
    p.functions[2].locals[2].name = "nothing".into();
    let errors = SurfaceHooks::new(&p).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains("`nothing`")),
        "{errors:?}"
    );
    // No hook at all.
    let mut p = rust();
    p.functions.truncate(1);
    assert!(SurfaceHooks::new(&p).is_err());
}
