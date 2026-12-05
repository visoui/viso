//! IR → SPIR-V, for Vulkan: one module holding `vertex_main` and
//! `fragment_main`, written straight from the checked body tree.
//!
//! The interface, by the descriptor set the Vulkan backend lays out:
//!
//! - attributes at `Location`s in declaration order, a scene program's
//!   instance fields after its vertex fields;
//! - `VOut` varyings numbered after the position, `Flat` when integer-typed
//!   or marked `[[flat]]`; the vertex stage keeps `VOut` in a function
//!   variable and copies it out at each `return`, negating the clip `y`;
//! - the uniforms as push constants, or (a scene program) a uniform buffer at
//!   binding 3 of the only set, laid out by WGSL's rules;
//! - textures and the shared sampler in set 0: `tex` 0, `dst_tex` 1,
//!   `samp` 2, a scene program's slots at their native bindings.
//!
//! An integer literal takes the type its context gives it, as every printer
//! spells it. Locals that are never written after their declaration are SSA
//! values; the rest are function variables, zeroed where declared without a
//! value. A sample reads level 0 (the textures carry one).

use std::collections::HashMap;

use viso_gpu_abi::scene::{
    NATIVE_SAMPLER_BINDINGS, NATIVE_TEXTURE_BINDINGS, NATIVE_UNIFORM_BINDINGS,
};
use viso_spirv::*;

use crate::ir::body::ast::{
    AssignOp, BinOp, Case, Else, Expr, ExprKind, Function, Global, Item, Res, Scalar, Stmt,
    StmtKind, StructName, Ty, TypeName, UnOp,
};
use crate::ir::body::check::{Builtin, swizzle_lanes};
use crate::ir::body::{BodyError, parse_ir};
use crate::ir::module::{IrField, ShaderIr, Varying, VertexSource};
use crate::ir::types::{IrType, ScalarType};
use crate::spirv_lower::{self as lower, Lane, Op, SampleAt, VTy};

/// `M_PI_F`.
const PI: f32 = std::f32::consts::PI;

/// The SPIR-V module for `ir`, as the bytes a Vulkan device reads.
pub fn emit_spirv(ir: &ShaderIr) -> Result<Vec<u8>, BodyError> {
    emit_views(ir, 1)
}

/// The SPIR-V module for `ir` drawn in a two-view pass (`VK_KHR_multiview`):
/// its uniform block one a view, end to end, each stage reading its view's
/// (the vertex stage by its `ViewIndex`, handing it to the fragment stage
/// as a flat varying after the others).
pub fn emit_spirv_multiview(ir: &ShaderIr) -> Result<Vec<u8>, BodyError> {
    emit_views(ir, 2)
}

fn emit_views(ir: &ShaderIr, views: u32) -> Result<Vec<u8>, BodyError> {
    let parsed = parse_ir(ir)?;
    let mut g = Gen {
        ir,
        views,
        m: Module::new(),
        uniforms: None,
        blocks: vec![None; ir.bindings.map_or(0, |b| b.blocks.len())],
        resources: HashMap::new(),
        helpers: Vec::new(),
        vout_ty: 0,
    };
    let members: Vec<u32> = ir
        .varyings
        .iter()
        .map(|v| ty_id(&mut g.m, ir_vty(v.ty)))
        .collect();
    g.vout_ty = g.m.type_struct_unique(&members);
    if views > 1 {
        g.m.capability(CAP_MULTI_VIEW);
        g.m.extension("SPV_KHR_multiview");
    }
    for item in &parsed.helpers {
        if let Item::Function { func, .. } = item {
            g.helper(func);
        }
    }
    g.entry(&parsed.vertex, Stage::Vertex);
    g.entry(&parsed.fragment, Stage::Fragment);
    Ok(g.m.finish_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Vertex,
    Fragment,
    Helper,
}

/// A helper's id and signature.
struct Helper {
    name: String,
    id: u32,
    ret: Ty,
    params: Vec<Ty>,
}

struct Gen<'a> {
    ir: &'a ShaderIr,
    /// The views a pass draws at once: above one, the uniform block is an
    /// array of them.
    views: u32,
    m: Module,
    /// The uniform block's variable, storage class and member offsets'
    /// struct, once read.
    uniforms: Option<(u32, u32)>,
    /// Each scene block's variable, once read.
    blocks: Vec<Option<u32>>,
    /// Texture and sampler variables by (is sampler, binding).
    resources: HashMap<(bool, u32), u32>,
    helpers: Vec<Helper>,
    /// The `VOut` value struct.
    vout_ty: u32,
}

/// What a local of the function being written is.
#[derive(Debug, Clone, Copy)]
enum Slot {
    Unset,
    /// An SSA value.
    Value(u32),
    /// A function variable holding it.
    Var(u32),
    /// The opening attribute fetch of this struct.
    Fetch(StructName),
}

/// The function being written.
struct Fx<'g, 'a> {
    g: &'g mut Gen<'a>,
    f: Func,
    stage: Stage,
    locals: Vec<Slot>,
    local_tys: Vec<TypeName>,
    /// Whether each local is written after its declaration.
    mutated_flags: Vec<bool>,
    ret: Ty,
    /// The merge blocks a `break` may leave to, innermost last.
    breaks: Vec<u32>,
    /// The stage's input and output variables, for the entry point.
    interface: Vec<u32>,
    inputs: HashMap<String, u32>,
    /// The vertex stage's varying outputs, in `VOut` order; the fragment's
    /// color output.
    outputs: Vec<u32>,
    /// A multiview vertex stage's output of its view, after the varyings.
    view_out: Option<u32>,
}

fn scalar_lane(s: Scalar) -> Lane {
    match s {
        Scalar::Bool => Lane::Bool,
        Scalar::I32 => Lane::I32,
        Scalar::U32 => Lane::U32,
        Scalar::F32 => Lane::F32,
    }
}

fn ir_vty(t: IrType) -> VTy {
    let lane = |s: ScalarType| match s {
        ScalarType::F32 => Lane::F32,
        ScalarType::U32 => Lane::U32,
    };
    match t {
        IrType::Scalar(s) => VTy::scalar(lane(s)),
        IrType::Vector { scalar, lanes } => VTy::new(lane(scalar), lanes),
    }
}

/// The value type of a scalar or vector [`Ty`].
fn vty(t: Ty) -> VTy {
    match t {
        Ty::Scalar(s) => VTy::scalar(scalar_lane(s)),
        Ty::Vector(s, n) => VTy::new(scalar_lane(s), n),
        Ty::AbsInt => VTy::scalar(Lane::I32),
        other => unreachable!("not a scalar or vector: {other:?}"),
    }
}

fn ty_id(m: &mut Module, t: VTy) -> u32 {
    lower::ty_id(m, t)
}

/// WGSL's alignment and size of an interface field type.
fn wgsl_align_size(t: IrType) -> (u32, u32) {
    let v = ir_vty(t);
    let align = match v.n {
        1 => 4,
        2 => 8,
        _ => 16,
    };
    (align, 4 * u32::from(v.n))
}

/// The offset of each member of a uniform struct, by WGSL's rules.
fn wgsl_offsets(fields: &[IrField]) -> Vec<u32> {
    let mut offset = 0u32;
    fields
        .iter()
        .map(|f| {
            let (align, size) = wgsl_align_size(f.ty);
            let (align, size) = match f.count {
                0 => (align, size),
                n => {
                    let stride = size.div_ceil(align) * align;
                    (align.max(16), stride.max(16) * n)
                }
            };
            offset = offset.div_ceil(align) * align;
            let at = offset;
            offset += size;
            at
        })
        .collect()
}

/// The stride of an array member's elements.
fn array_stride(t: IrType) -> u32 {
    let (align, size) = wgsl_align_size(t);
    (size.div_ceil(align) * align).max(16)
}

fn is_float(t: IrType) -> bool {
    ir_vty(t).lane == Lane::F32
}

fn parse_int(text: &str) -> u64 {
    let text = text.trim_end_matches('u');
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).unwrap_or(0),
        None => text.parse().unwrap_or(0),
    }
}

impl<'a> Gen<'a> {
    /// A uniform struct of `fields`, decorated as a `Block`.
    fn block_struct(&mut self, fields: &[IrField]) -> u32 {
        let s = self.laid_struct(fields);
        self.m.decorate(s, DECO_BLOCK, &[]);
        s
    }

    /// A struct of `fields` laid out as a uniform block's.
    fn laid_struct(&mut self, fields: &[IrField]) -> u32 {
        let members: Vec<u32> = fields
            .iter()
            .map(|f| {
                let t = ty_id(&mut self.m, ir_vty(f.ty));
                match f.count {
                    0 => t,
                    n => self.m.type_array(t, n, array_stride(f.ty)),
                }
            })
            .collect();
        let s = self.m.type_struct_unique(&members);
        for (i, off) in wgsl_offsets(fields).into_iter().enumerate() {
            self.m.member_decorate(s, i as u32, DECO_OFFSET, &[off]);
        }
        s
    }

    /// The uniforms' variable and storage class.
    fn uniforms(&mut self) -> (u32, u32) {
        if let Some(u) = self.uniforms {
            return u;
        }
        let u = if self.views > 1 {
            // One block a view, end to end: `{ Uniforms views[n]; }`.
            let fields = self.ir.uniforms;
            let each = self.laid_struct(fields);
            let size = wgsl_offsets(fields)
                .last()
                .zip(fields.last())
                .map_or(0, |(&at, f)| {
                    let (_, size) = wgsl_align_size(f.ty);
                    at + match f.count {
                        0 => size,
                        n => array_stride(f.ty) * n,
                    }
                });
            let array = self.m.type_array(each, self.views, size.div_ceil(16) * 16);
            let s = self.m.type_struct_unique(&[array]);
            self.m.decorate(s, DECO_BLOCK, &[]);
            self.m.member_decorate(s, 0, DECO_OFFSET, &[0]);
            let var = self
                .m
                .resource(s, SC_UNIFORM, 0, NATIVE_UNIFORM_BINDINGS[0]);
            (var, SC_UNIFORM)
        } else if self.ir.vertex_source.uniform_buffer() {
            let s = self.block_struct(self.ir.uniforms);
            let var = self
                .m
                .resource(s, SC_UNIFORM, 0, NATIVE_UNIFORM_BINDINGS[0]);
            (var, SC_UNIFORM)
        } else {
            let s = self.block_struct(self.ir.uniforms);
            let ptr = self.m.type_pointer(SC_PUSH_CONSTANT, s);
            (
                self.m.global_variable(ptr, SC_PUSH_CONSTANT),
                SC_PUSH_CONSTANT,
            )
        };
        self.uniforms = Some(u);
        u
    }

    /// Scene block `i`'s variable.
    fn block(&mut self, i: u8) -> u32 {
        if let Some(v) = self.blocks[usize::from(i)] {
            return v;
        }
        let b = self.ir.bindings.expect("a block is a scene binding").blocks[usize::from(i)];
        let s = self.block_struct(b.fields);
        let v = self.m.resource(
            s,
            SC_UNIFORM,
            0,
            NATIVE_UNIFORM_BINDINGS[1 + usize::from(i)],
        );
        self.blocks[usize::from(i)] = Some(v);
        v
    }

    /// The texture or sampler variable a global names.
    fn resource(&mut self, g: Global) -> (u32, bool) {
        let (sampler, binding) = match g {
            Global::Tex => (false, 0),
            Global::DstTex => (false, 1),
            Global::Samp => (true, 2),
            Global::Texture(i, _) => (false, NATIVE_TEXTURE_BINDINGS[usize::from(i)]),
            Global::Sampler(i, _) => (true, NATIVE_SAMPLER_BINDINGS[usize::from(i)]),
            other => unreachable!("not a texture or sampler: {other:?}"),
        };
        if let Some(&v) = self.resources.get(&(sampler, binding)) {
            return (v, sampler);
        }
        let ty = if sampler {
            self.m.type_sampler()
        } else {
            self.m.type_image_2d()
        };
        let v = self.m.resource(ty, SC_UNIFORM_CONSTANT, 0, binding);
        self.resources.insert((sampler, binding), v);
        (v, sampler)
    }

    fn type_name(&mut self, t: TypeName) -> u32 {
        match t {
            TypeName::Struct(StructName::VOut) => self.vout_ty,
            TypeName::Struct(s) => unreachable!("no value of struct {s:?}"),
            other => ty_id(&mut self.m, vty(other.ty())),
        }
    }

    fn helper(&mut self, func: &Function) {
        let ret = self.type_name(func.ret);
        let params: Vec<u32> = func.locals[..func.params]
            .iter()
            .map(|l| self.type_name(l.ty))
            .collect();
        let fn_ty = self.m.type_function(ret, &params);
        let f = Func::new(&mut self.m, 0, ret, fn_ty);
        self.helpers.push(Helper {
            name: func.name.clone(),
            id: f.id,
            ret: func.ret.ty(),
            params: func.locals[..func.params]
                .iter()
                .map(|l| l.ty.ty())
                .collect(),
        });
        let mut fx = Fx::new(self, f, Stage::Helper, func);
        for (i, (l, ty)) in func.locals[..func.params].iter().zip(params).enumerate() {
            let p = fx.f.param(&mut fx.g.m, ty);
            fx.locals[i] = if l.mutated {
                let var = fx.f.var(&mut fx.g.m, ty);
                fx.f.store(var, p);
                Slot::Var(var)
            } else {
                Slot::Value(p)
            };
        }
        fx.block(&func.body);
        let Fx { f, g, .. } = fx;
        f.finish(&mut g.m, false);
    }

    fn entry(&mut self, func: &Function, stage: Stage) {
        let void = self.m.type_void();
        let fn_ty = self.m.type_function(void, &[]);
        let f = Func::new(&mut self.m, 0, void, fn_ty);
        let mut fx = Fx::new(self, f, stage, func);
        fx.open_outputs();
        fx.block(&func.body);
        let Fx {
            f, g, interface, ..
        } = fx;
        let id = f.id;
        f.finish(&mut g.m, true);
        match stage {
            Stage::Vertex => {
                g.m.entry_point(EXEC_MODEL_VERTEX, id, "vertex_main", &interface)
            }
            _ => {
                g.m.entry_point(EXEC_MODEL_FRAGMENT, id, "fragment_main", &interface);
                g.m.execution_mode(id, EXEC_MODE_ORIGIN_UPPER_LEFT, &[]);
            }
        }
    }
}

impl<'g, 'a> Fx<'g, 'a> {
    fn new(g: &'g mut Gen<'a>, f: Func, stage: Stage, func: &Function) -> Self {
        Fx {
            g,
            f,
            stage,
            locals: vec![Slot::Unset; func.locals.len()],
            local_tys: func.locals.iter().map(|l| l.ty).collect(),
            mutated_flags: func.locals.iter().map(|l| l.mutated).collect(),
            ret: func.ret.ty(),
            breaks: Vec::new(),
            interface: Vec::new(),
            inputs: HashMap::new(),
            outputs: Vec::new(),
            view_out: None,
        }
    }

    /// The location after every varying's: where a multiview program's
    /// view passes from the vertex stage to the fragment's.
    fn view_location(&self) -> u32 {
        let mut location = 0;
        for v in self.g.ir.varyings {
            varying_interface(v, &mut location);
        }
        location
    }

    /// The view this invocation draws, in a multiview program.
    fn view(&mut self) -> u32 {
        let at = match self.stage {
            Stage::Vertex => Interface::Builtin(BUILTIN_VIEW_INDEX),
            _ => Interface::Location(self.view_location(), true),
        };
        self.load_input("view", VTy::scalar(Lane::I32), at)
    }

    fn m(&mut self) -> &mut Module {
        &mut self.g.m
    }

    /// The stage's outputs: every varying, or the fragment color (and, for a
    /// dual-source fragment, the blend's second source at the same location).
    fn open_outputs(&mut self) {
        match self.stage {
            Stage::Vertex => {
                let mut location = 0;
                for v in self.g.ir.varyings {
                    let at = varying_interface(v, &mut location);
                    let ty = ty_id(&mut self.g.m, ir_vty(v.ty));
                    let var = self.g.m.interface_var(ty, SC_OUTPUT, at);
                    self.outputs.push(var);
                    self.interface.push(var);
                }
                if self.g.views > 1 {
                    let ty = ty_id(&mut self.g.m, VTy::scalar(Lane::I32));
                    let var = self.g.m.interface_var(
                        ty,
                        SC_OUTPUT,
                        Interface::Location(self.view_location(), true),
                    );
                    self.view_out = Some(var);
                    self.interface.push(var);
                }
            }
            Stage::Fragment => {
                let ty = ty_id(&mut self.g.m, VTy::new(Lane::F32, 4));
                let dual = self.g.ir.dual_source();
                for index in 0..1 + dual as u32 {
                    let var = self
                        .g
                        .m
                        .interface_var(ty, SC_OUTPUT, Interface::Location(0, false));
                    if dual {
                        self.g.m.decorate(var, DECO_INDEX, &[index]);
                    }
                    self.outputs.push(var);
                    self.interface.push(var);
                }
            }
            Stage::Helper => {}
        }
    }

    /// The stage input `key`, made on first use.
    fn input(&mut self, key: &str, ty: VTy, at: Interface) -> u32 {
        if let Some(&v) = self.inputs.get(key) {
            return v;
        }
        let t = ty_id(&mut self.g.m, ty);
        let v = self.g.m.interface_var(t, SC_INPUT, at);
        self.inputs.insert(key.to_owned(), v);
        self.interface.push(v);
        v
    }

    fn load_input(&mut self, key: &str, ty: VTy, at: Interface) -> u32 {
        let v = self.input(key, ty, at);
        let t = ty_id(&mut self.g.m, ty);
        self.f.load(&mut self.g.m, t, v)
    }

    /// Attribute `name` of the fetched struct `s`.
    fn attribute(&mut self, s: StructName, name: &str) -> u32 {
        let ir = self.g.ir;
        let (fields, first) = match (s, ir.vertex_source) {
            (StructName::InstanceIn, VertexSource::PerVertexInstanced) => {
                (ir.instance_attributes, ir.attributes.len())
            }
            _ => (ir.attributes, 0),
        };
        let i = fields
            .iter()
            .position(|f| f.name == name)
            .expect("the checker resolved the attribute");
        let key = format!("attr:{s:?}:{name}");
        self.load_input(
            &key,
            ir_vty(fields[i].ty),
            Interface::Location((first + i) as u32, false),
        )
    }

    /// The fragment's varying `name`.
    fn varying_in(&mut self, name: &str) -> u32 {
        let mut location = 0;
        for v in self.g.ir.varyings {
            let mut at = varying_interface(v, &mut location);
            if at == Interface::Builtin(BUILTIN_POSITION) {
                at = Interface::Builtin(BUILTIN_FRAG_COORD);
            }
            if v.name == name {
                return self.load_input(&format!("in:{name}"), ir_vty(v.ty), at);
            }
        }
        unreachable!("the checker resolved `in.{name}`")
    }

    fn ty_of(&mut self, t: Ty) -> u32 {
        match t {
            Ty::Struct(StructName::VOut) => self.g.vout_ty,
            other => ty_id(&mut self.g.m, vty(other)),
        }
    }

    // ---- statements ----

    fn block(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            if !self.f.is_open() {
                // The rest of the block follows a return, break or discard.
                break;
            }
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Comment(_) => {}
            StmtKind::Decl {
                ty, local, init, ..
            } => self.decl(*ty, *local, init.as_ref()),
            StmtKind::Assign { target, op, value } => {
                let tt = vty(target.ty);
                let new = match op {
                    AssignOp::Set => self.expr_as(value, Some(tt.lane)),
                    AssignOp::Compound(bop) => {
                        let shift = matches!(bop, BinOp::Shl | BinOp::Shr);
                        let want = if shift { Lane::U32 } else { tt.lane };
                        let old = self.expr(target, None).0;
                        let (v, vt) = self.expr(value, Some(want));
                        lower::binary(
                            &mut self.g.m,
                            &mut self.f,
                            op_of(*bop),
                            old,
                            tt,
                            v,
                            vty(vt),
                            tt,
                        )
                    }
                };
                self.store_to(target, new);
            }
            StmtKind::Step {
                target, decrement, ..
            } => {
                let t = vty(target.ty);
                let old = self.expr(target, None).0;
                let one = lower::const_num(self.m(), t.lane, 1.0);
                let op = if *decrement { Op::Sub } else { Op::Add };
                let new = lower::binary(&mut self.g.m, &mut self.f, op, old, t, one, t, t);
                self.store_to(target, new);
            }
            StmtKind::If { .. } => self.if_stmt(s),
            StmtKind::Switch { selector, cases } => self.switch(selector, cases),
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => self.for_loop(init, cond, step, body),
            StmtKind::Return(value) => self.ret(value.as_ref()),
            StmtKind::Break => {
                let to = *self.breaks.last().expect("`break` ends a switch case");
                self.f.branch(to);
            }
            StmtKind::Discard => self.f.terminate(OP_KILL, &[]),
        }
    }

    fn decl(&mut self, ty: TypeName, local: u32, init: Option<&Expr>) {
        let l = local as usize;
        if let (TypeName::Struct(s @ (StructName::InstanceIn | StructName::VertexIn)), Some(_)) =
            (ty, init)
        {
            self.locals[l] = Slot::Fetch(s);
            return;
        }
        let want = match ty {
            TypeName::Scalar(s) | TypeName::Vector(s, _) => Some(scalar_lane(s)),
            TypeName::Struct(_) => None,
        };
        let value = init.map(|e| self.expr_as(e, want));
        let t = self.g.type_name(ty);
        let mutated = matches!(ty, TypeName::Struct(_)) || self.mutated(l);
        self.locals[l] = if mutated {
            let var = self.f.var(&mut self.g.m, t);
            let v = match value {
                Some(v) => v,
                None => self.g.m.const_null(t),
            };
            self.f.store(var, v);
            Slot::Var(var)
        } else {
            Slot::Value(value.unwrap_or_else(|| self.g.m.const_null(t)))
        };
    }

    /// Whether local `l` is written after its declaration.
    fn mutated(&self, l: usize) -> bool {
        self.mutated_flags.get(l).copied().unwrap_or(true)
    }

    fn if_stmt(&mut self, s: &Stmt) {
        let StmtKind::If { cond, then, els } = &s.kind else {
            unreachable!("if_stmt is only called on `if`");
        };
        let c = self.expr(cond, None).0;
        let (then_l, merge) = (self.m().id(), self.m().id());
        let else_l = if els.is_some() { self.m().id() } else { merge };
        self.f.selection_merge(merge);
        self.f.branch_if(c, then_l, else_l);
        self.f.label(then_l);
        self.block(then);
        if self.f.is_open() {
            self.f.branch(merge);
        }
        if let Some(els) = els {
            self.f.label(else_l);
            match els {
                Else::Block(b) => self.block(b),
                Else::If(next) => self.if_stmt(next),
            }
            if self.f.is_open() {
                self.f.branch(merge);
            }
        }
        self.f.label(merge);
    }

    fn switch(&mut self, selector: &Expr, cases: &[Case]) {
        let (sel, _) = self.expr(selector, Some(Lane::I32));
        let merge = self.m().id();
        let labels: Vec<u32> = cases.iter().map(|_| self.g.m.id()).collect();
        let default = cases
            .iter()
            .position(|c| c.label.is_none())
            .map_or(merge, |i| labels[i]);
        let mut ops = vec![sel, default];
        for (case, &l) in cases.iter().zip(&labels) {
            if let Some(label) = &case.label {
                let v = match &label.kind {
                    ExprKind::Int(t) | ExprKind::Uint(t) => parse_int(t),
                    _ => unreachable!("a case label is an integer literal"),
                };
                ops.push(v as u32);
                ops.push(l);
            }
        }
        self.f.selection_merge(merge);
        self.f.terminate(OP_SWITCH, &ops);
        self.breaks.push(merge);
        for (case, &l) in cases.iter().zip(&labels) {
            self.f.label(l);
            self.block(&case.body);
            if self.f.is_open() {
                self.f.branch(merge);
            }
        }
        self.breaks.pop();
        self.f.label(merge);
    }

    fn for_loop(&mut self, init: &Stmt, cond: &Expr, step: &Stmt, body: &[Stmt]) {
        self.stmt(init);
        let [header, check, body_l, cont, merge] = [(); 5].map(|_| self.g.m.id());
        self.f.branch(header);
        self.f.label(header);
        self.f.loop_merge(merge, cont);
        self.f.branch(check);
        self.f.label(check);
        let c = self.expr(cond, None).0;
        self.f.branch_if(c, body_l, merge);
        self.f.label(body_l);
        self.block(body);
        if self.f.is_open() {
            self.f.branch(cont);
        }
        self.f.label(cont);
        self.stmt(step);
        self.f.branch(header);
        self.f.label(merge);
    }

    fn ret(&mut self, value: Option<&Expr>) {
        let Some(e) = value else {
            self.f.terminate(OP_RETURN, &[]);
            return;
        };
        match self.stage {
            Stage::Helper => {
                let want = self.ret.scalar().map(scalar_lane);
                let v = self.expr_as(e, want);
                self.f.terminate(OP_RETURN_VALUE, &[v]);
            }
            Stage::Fragment => {
                if let ExprKind::Call { name, args } = &e.kind
                    && e.ty == Ty::Dual
                {
                    debug_assert_eq!(name, "dual");
                    for (i, a) in args.iter().enumerate() {
                        let v = self.expr_as(a, Some(Lane::F32));
                        self.f.store(self.outputs[i], v);
                    }
                } else {
                    let v = self.expr_as(e, Some(Lane::F32));
                    self.f.store(self.outputs[0], v);
                }
                self.f.terminate(OP_RETURN, &[]);
            }
            Stage::Vertex => {
                let out = match &e.kind {
                    ExprKind::Var {
                        res: Res::Local(l), ..
                    } => match self.locals[*l as usize] {
                        Slot::Var(v) => v,
                        other => unreachable!("`VOut` is a variable, not {other:?}"),
                    },
                    _ => unreachable!("the vertex body returns its `VOut`"),
                };
                for (i, v) in self.g.ir.varyings.iter().enumerate() {
                    let t = ty_id(&mut self.g.m, ir_vty(v.ty));
                    let index = self.g.m.const_u32(i as u32);
                    let ptr = self.f.access(&mut self.g.m, SC_FUNCTION, t, out, &[index]);
                    let mut value = self.f.load(&mut self.g.m, t, ptr);
                    if v.attr.contains("[[position]]") {
                        value = lower::flip_y(&mut self.g.m, &mut self.f, value);
                    }
                    self.f.store(self.outputs[i], value);
                }
                if let Some(out) = self.view_out {
                    let view = self.view();
                    self.f.store(out, view);
                }
                self.f.terminate(OP_RETURN, &[]);
            }
        }
    }

    /// Stores `value` through assignment target `target`.
    fn store_to(&mut self, target: &Expr, value: u32) {
        match &target.kind {
            ExprKind::Var {
                res: Res::Local(l), ..
            } => match self.locals[*l as usize] {
                Slot::Var(v) => self.f.store(v, value),
                other => unreachable!("an assigned local is a variable, not {other:?}"),
            },
            ExprKind::Field { base, name } if base.ty == Ty::Struct(StructName::VOut) => {
                let ptr = self.vout_member(base, name, target.ty);
                self.f.store(ptr, value);
            }
            ExprKind::Field { base, name } => {
                let bt = vty(base.ty);
                let lanes = swizzle_lanes(name).expect("the checker validated the swizzle");
                let old = self.expr(base, None).0;
                let new = lower::insert_lanes(&mut self.g.m, &mut self.f, old, bt, &lanes, value);
                self.store_to(base, new);
            }
            ExprKind::Paren(inner) => self.store_to(inner, value),
            _ => unreachable!("the checker admits only local, member and swizzle stores"),
        }
    }

    /// A pointer to member `name` of the `VOut` variable `base`.
    fn vout_member(&mut self, base: &Expr, name: &str, ty: Ty) -> u32 {
        let var = match &base.kind {
            ExprKind::Var {
                res: Res::Local(l), ..
            } => match self.locals[*l as usize] {
                Slot::Var(v) => v,
                other => unreachable!("`VOut` is a variable, not {other:?}"),
            },
            _ => unreachable!("`VOut` is read through its local"),
        };
        let i = self
            .g
            .ir
            .varyings
            .iter()
            .position(|v| v.name == name)
            .expect("the checker resolved the varying");
        let t = self.ty_of(ty);
        let index = self.g.m.const_u32(i as u32);
        self.f.access(&mut self.g.m, SC_FUNCTION, t, var, &[index])
    }

    // ---- expressions ----

    /// `e`'s value, an integer literal typed as `want` (else `int`).
    fn expr_as(&mut self, e: &Expr, want: Option<Lane>) -> u32 {
        self.expr(e, want).0
    }

    /// `e`'s value and its type, an integer literal typed by `want`.
    fn expr(&mut self, e: &Expr, want: Option<Lane>) -> (u32, Ty) {
        let ty = match e.ty {
            Ty::AbsInt => Ty::Scalar(match want {
                Some(Lane::U32) => Scalar::U32,
                Some(Lane::F32) => Scalar::F32,
                _ => Scalar::I32,
            }),
            t => t,
        };
        // An integer literal subtree's own operands take its type.
        let inner = ty.scalar().map(scalar_lane);
        let id = match &e.kind {
            ExprKind::Float(t) => self.g.m.const_f32(t.parse().unwrap_or(0.0)),
            ExprKind::Int(t) => {
                let v = parse_int(t);
                match ty {
                    Ty::Scalar(Scalar::F32) => self.g.m.const_f32(v as f32),
                    Ty::Scalar(Scalar::U32) => self.g.m.const_u32(v as u32),
                    _ => self.g.m.const_i32(v as u32 as i32),
                }
            }
            ExprKind::Uint(t) => self.g.m.const_u32(parse_int(t) as u32),
            ExprKind::Var { res, .. } => self.var(*res, ty),
            ExprKind::Paren(inner_e) => self.expr(inner_e, inner).0,
            ExprKind::Unary(op, a) => {
                let x = self.expr(a, inner).0;
                let t = vty(ty);
                match op {
                    UnOp::Neg => lower::negate(&mut self.g.m, &mut self.f, x, t),
                    UnOp::Not => {
                        let bt = ty_id(self.m(), t);
                        self.f.op(&mut self.g.m, OP_LOGICAL_NOT, bt, &[x])
                    }
                    UnOp::BitNot => {
                        let it = ty_id(self.m(), t);
                        self.f.op(&mut self.g.m, OP_NOT, it, &[x])
                    }
                }
            }
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, ty),
            ExprKind::Ternary(c, a, b) => {
                let c = self.expr(c, None).0;
                let lane = Some(vty(ty).lane);
                let x = self.expr(a, lane).0;
                let y = self.expr(b, lane).0;
                lower::select(&mut self.g.m, &mut self.f, c, x, y, vty(ty))
            }
            ExprKind::Field { base, name } => self.field(base, name, ty),
            ExprKind::Method { base, method, args } => self.method(base, method, args),
            ExprKind::Index { base, index } => {
                let ExprKind::Field { base: block, name } = &base.kind else {
                    unreachable!("only a uniform array is indexed outside the fetch");
                };
                let i = self.expr_as(index, Some(Lane::I32));
                let t = self.ty_of(ty);
                let (var, storage, mut path) = self.uniform_path(block, name);
                path.push(i);
                let ptr = self.f.access(&mut self.g.m, storage, t, var, &path);
                self.f.load(&mut self.g.m, t, ptr)
            }
            ExprKind::Construct { ty: to, args } => self.construct(*to, args),
            ExprKind::Call { name, args } => match Builtin::from_name(name) {
                Some(b) => self.builtin(b, args, ty),
                None => self.call(name, args),
            },
        };
        (id, ty)
    }

    fn var(&mut self, res: Res, ty: Ty) -> u32 {
        match res {
            Res::Local(l) => match self.locals[l as usize] {
                Slot::Value(v) => v,
                Slot::Var(v) => {
                    let t = self.g.type_name(self.local_tys[l as usize]);
                    self.f.load(&mut self.g.m, t, v)
                }
                other => unreachable!("local read as a value: {other:?} ({ty:?})"),
            },
            Res::Global(Global::Vid) => self.load_input(
                "vid",
                VTy::scalar(Lane::U32),
                Interface::Builtin(BUILTIN_VERTEX_INDEX),
            ),
            Res::Global(Global::Iid) => self.load_input(
                "iid",
                VTy::scalar(Lane::U32),
                Interface::Builtin(BUILTIN_INSTANCE_INDEX),
            ),
            Res::Global(Global::Pi) => self.g.m.const_f32(PI),
            other => unreachable!("not read as a value: {other:?}"),
        }
    }

    /// The variable, storage class and access chain of uniform member
    /// `name` of the block `block` names: in a multiview program, through
    /// this invocation's view's block.
    fn uniform_path(&mut self, block: &Expr, name: &str) -> (u32, u32, Vec<u32>) {
        let (var, storage, member) = self.uniform_member(block, name);
        let m = self.g.m.const_u32(member);
        let views = matches!(
            block.kind,
            ExprKind::Var {
                res: Res::Global(Global::Uniforms),
                ..
            }
        ) && self.g.views > 1;
        if views {
            let zero = self.g.m.const_u32(0);
            let view = self.view();
            (var, storage, vec![zero, view, m])
        } else {
            (var, storage, vec![m])
        }
    }

    /// The variable, storage class and member index of uniform member
    /// `name` of the block `block` names.
    fn uniform_member(&mut self, block: &Expr, name: &str) -> (u32, u32, u32) {
        let ExprKind::Var {
            res: Res::Global(g),
            ..
        } = &block.kind
        else {
            unreachable!("a uniform member is read from its block");
        };
        let ir = self.g.ir;
        match g {
            Global::Uniforms => {
                let (var, storage) = self.g.uniforms();
                let i = ir.uniforms.iter().position(|f| f.name == name);
                (
                    var,
                    storage,
                    i.expect("the checker resolved the member") as u32,
                )
            }
            Global::Block(b, _) => {
                let var = self.g.block(*b);
                let fields = ir.bindings.expect("a scene block").blocks[usize::from(*b)].fields;
                let i = fields.iter().position(|f| f.name == name);
                (
                    var,
                    SC_UNIFORM,
                    i.expect("the checker resolved the member") as u32,
                )
            }
            other => unreachable!("not a uniform block: {other:?}"),
        }
    }

    fn field(&mut self, base: &Expr, name: &str, ty: Ty) -> u32 {
        match &base.kind {
            ExprKind::Var {
                res: Res::Global(Global::Uniforms | Global::Block(..)),
                ..
            } => {
                let t = self.ty_of(ty);
                let (var, storage, path) = self.uniform_path(base, name);
                let ptr = self.f.access(&mut self.g.m, storage, t, var, &path);
                self.f.load(&mut self.g.m, t, ptr)
            }
            ExprKind::Var {
                res: Res::Global(Global::In),
                ..
            } => self.varying_in(name),
            ExprKind::Var {
                res: Res::Local(l), ..
            } if matches!(self.locals[*l as usize], Slot::Fetch(_)) => {
                let Slot::Fetch(s) = self.locals[*l as usize] else {
                    unreachable!("matched a fetch");
                };
                self.attribute(s, name)
            }
            _ if base.ty == Ty::Struct(StructName::VOut) => {
                let t = self.ty_of(ty);
                let ptr = self.vout_member(base, name, ty);
                self.f.load(&mut self.g.m, t, ptr)
            }
            _ => {
                let (v, bt) = self.expr(base, None);
                let lanes = swizzle_lanes(name).expect("the checker validated the swizzle");
                lower::swizzle(&mut self.g.m, &mut self.f, v, vty(bt).lane, &lanes)
            }
        }
    }

    fn resource_of(&mut self, e: &Expr) -> u32 {
        let ExprKind::Var {
            res: Res::Global(g),
            ..
        } = &e.kind
        else {
            unreachable!("a texture or sampler is a global");
        };
        let (var, sampler) = self.g.resource(*g);
        let ty = if sampler {
            self.g.m.type_sampler()
        } else {
            self.g.m.type_image_2d()
        };
        self.f.load(&mut self.g.m, ty, var)
    }

    fn method(&mut self, base: &Expr, method: &str, args: &[Expr]) -> u32 {
        let image = self.resource_of(base);
        match method {
            "sample" => {
                let sampler = self.resource_of(&args[0]);
                let uv = self.expr_as(&args[1], Some(Lane::F32));
                let at = match args.get(2).map(|g| &g.kind) {
                    Some(ExprKind::Call { name, args: d }) if name == "level" => {
                        SampleAt::Lod(self.expr_as(&d[0], Some(Lane::F32)))
                    }
                    Some(ExprKind::Call { args: d, .. }) => {
                        let dx = self.expr_as(&d[0], Some(Lane::F32));
                        let dy = self.expr_as(&d[1], Some(Lane::F32));
                        SampleAt::Grad(dx, dy)
                    }
                    _ => SampleAt::Lod(self.g.m.const_f32(0.0)),
                };
                lower::sample(&mut self.g.m, &mut self.f, image, sampler, uv, at)
            }
            "get_width" | "get_height" => {
                let size = lower::image_size(&mut self.g.m, &mut self.f, image);
                let u = self.g.m.type_u32();
                let lane = u32::from(method == "get_height");
                self.f.extract(&mut self.g.m, u, size, lane)
            }
            m => unreachable!("the checker admits no method `{m}`"),
        }
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, ty: Ty) -> u32 {
        let concrete = |t: Ty| (t != Ty::AbsInt).then(|| t.scalar()).flatten();
        let res = vty(ty);
        let (wa, wb) = if op.is_comparison() || matches!(op, BinOp::And | BinOp::Or) {
            let s = concrete(a.ty)
                .or(concrete(b.ty))
                .map_or(Lane::I32, scalar_lane);
            (s, s)
        } else if matches!(op, BinOp::Shl | BinOp::Shr) {
            (res.lane, Lane::U32)
        } else {
            (res.lane, res.lane)
        };
        let (x, xt) = self.expr(a, Some(wa));
        let (y, yt) = self.expr(b, Some(wb));
        lower::binary(
            &mut self.g.m,
            &mut self.f,
            op_of(op),
            x,
            vty(xt),
            y,
            vty(yt),
            res,
        )
    }

    fn construct(&mut self, to: TypeName, args: &[Expr]) -> u32 {
        let t = vty(to.ty());
        let parts: Vec<(u32, Ty)> = args.iter().map(|a| self.expr(a, Some(t.lane))).collect();
        match parts.as_slice() {
            [(v, from)] if t.n == 1 || vty(*from).n == t.n || vty(*from).n == 1 => {
                let from = vty(*from);
                let v = lower::convert(&mut self.g.m, &mut self.f, *v, from, t.with_lanes(from.n));
                lower::widen(&mut self.g.m, &mut self.f, v, from.with_lanes(from.n), t)
            }
            _ => {
                let ty = ty_id(self.m(), t);
                let ids: Vec<u32> = parts.iter().map(|p| p.0).collect();
                self.f.construct(&mut self.g.m, ty, &ids)
            }
        }
    }

    fn call(&mut self, name: &str, args: &[Expr]) -> u32 {
        let h = self
            .g
            .helpers
            .iter()
            .position(|h| h.name == name)
            .expect("the checker resolved the helper");
        let params = self.g.helpers[h].params.clone();
        let (id, ret) = (self.g.helpers[h].id, self.g.helpers[h].ret);
        let mut ops = vec![id];
        for (a, p) in args.iter().zip(&params) {
            let want = p.scalar().map(scalar_lane);
            ops.push(self.expr_as(a, want));
        }
        let rt = self.ty_of(ret);
        self.f.op(&mut self.g.m, OP_FUNCTION_CALL, rt, &ops)
    }

    fn builtin(&mut self, b: Builtin, args: &[Expr], ty: Ty) -> u32 {
        let res = vty(ty);
        if b == Builtin::UnpackHalf2 {
            let w = self.expr_as(&args[0], Some(Lane::U32));
            let rt = ty_id(self.m(), res);
            return self.f.ext(&mut self.g.m, rt, GL_UNPACK_HALF_2X16, &[w]);
        }
        if b == Builtin::PackHalf2 {
            let v = self.expr_as(&args[0], Some(Lane::F32));
            let rt = ty_id(self.m(), res);
            return self.f.ext(&mut self.g.m, rt, GL_PACK_HALF_2X16, &[v]);
        }
        // A literal argument takes the lanes' scalar of its siblings, else of
        // the result.
        let want = args
            .iter()
            .find_map(|a| (a.ty != Ty::AbsInt).then(|| a.ty.scalar()).flatten())
            .map_or(res.lane, scalar_lane);
        let vals: Vec<(u32, VTy)> = args
            .iter()
            .map(|a| {
                let (v, t) = self.expr(a, Some(want));
                (v, vty(t))
            })
            .collect();
        // Spread a scalar argument to the result's lanes where the builtin
        // broadcasts it.
        let wide: Vec<u32> = vals
            .iter()
            .map(|&(v, t)| lower::widen(&mut self.g.m, &mut self.f, v, t, res))
            .collect();
        let rt = ty_id(self.m(), res);
        let (m, f) = (&mut self.g.m, &mut self.f);
        let ext1 = |m: &mut Module, f: &mut Func, which| f.ext(m, rt, which, &[vals[0].0]);
        match b {
            Builtin::Abs => lower::abs(m, f, vals[0].0, res),
            Builtin::Sign => lower::sign(m, f, vals[0].0, res),
            Builtin::Fabs => ext1(m, f, GL_F_ABS),
            Builtin::Floor => ext1(m, f, GL_FLOOR),
            Builtin::Ceil => ext1(m, f, GL_CEIL),
            Builtin::Fract => ext1(m, f, GL_FRACT),
            Builtin::Exp => ext1(m, f, GL_EXP),
            Builtin::Sqrt => ext1(m, f, GL_SQRT),
            Builtin::Rsqrt => ext1(m, f, GL_INVERSE_SQRT),
            Builtin::Sin => ext1(m, f, GL_SIN),
            Builtin::Cos => ext1(m, f, GL_COS),
            Builtin::Acos => ext1(m, f, GL_ACOS),
            Builtin::Exp2 => ext1(m, f, GL_EXP2),
            Builtin::Log2 => ext1(m, f, GL_LOG2),
            Builtin::Tan => ext1(m, f, GL_TAN),
            Builtin::Normalize => ext1(m, f, GL_NORMALIZE),
            Builtin::Length => ext1(m, f, GL_LENGTH),
            Builtin::Dfdx => f.op(m, OP_DPDX, rt, &[vals[0].0]),
            Builtin::Dfdy => f.op(m, OP_DPDY, rt, &[vals[0].0]),
            Builtin::Saturate => {
                let zero = lower::const_splat(m, res, 0.0);
                let one = lower::const_splat(m, res, 1.0);
                f.ext(m, rt, GL_F_CLAMP, &[vals[0].0, zero, one])
            }
            Builtin::Dot => f.op(m, OP_DOT, rt, &[vals[0].0, vals[1].0]),
            Builtin::Cross => f.ext(m, rt, GL_CROSS, &[vals[0].0, vals[1].0]),
            Builtin::Reflect => f.ext(m, rt, GL_REFLECT, &[vals[0].0, vals[1].0]),
            Builtin::Pow => f.ext(m, rt, GL_POW, &[vals[0].0, vals[1].0]),
            Builtin::Atan2 => f.ext(m, rt, GL_ATAN2, &[vals[0].0, vals[1].0]),
            Builtin::Min => lower::min_max(m, f, false, wide[0], wide[1], res),
            Builtin::Max => lower::min_max(m, f, true, wide[0], wide[1], res),
            Builtin::Clamp => lower::clamp(m, f, wide[0], wide[1], wide[2], res),
            Builtin::Mix => f.ext(m, rt, GL_F_MIX, &[wide[0], wide[1], wide[2]]),
            Builtin::Step => f.ext(m, rt, GL_STEP, &[wide[0], wide[1]]),
            Builtin::Smoothstep => f.ext(m, rt, GL_SMOOTH_STEP, &[wide[0], wide[1], wide[2]]),
            Builtin::Gradient2d
            | Builtin::Level
            | Builtin::PackHalf2
            | Builtin::UnpackHalf2
            | Builtin::Dual => {
                unreachable!("handled where it is read")
            }
        }
    }
}

/// The interface of varying `v`, numbering the non-position ones from
/// `location`.
fn varying_interface(v: &Varying, location: &mut u32) -> Interface {
    if v.attr.contains("[[position]]") {
        return Interface::Builtin(BUILTIN_POSITION);
    }
    let flat = v.attr.contains("[[flat]]") || !is_float(v.ty);
    let at = Interface::Location(*location, flat);
    *location += 1;
    at
}

fn op_of(op: BinOp) -> Op {
    match op {
        BinOp::Mul => Op::Mul,
        BinOp::Div => Op::Div,
        BinOp::Rem => Op::Rem,
        BinOp::Add => Op::Add,
        BinOp::Sub => Op::Sub,
        BinOp::Shl => Op::Shl,
        BinOp::Shr => Op::Shr,
        BinOp::Lt => Op::Lt,
        BinOp::Le => Op::Le,
        BinOp::Gt => Op::Gt,
        BinOp::Ge => Op::Ge,
        BinOp::Eq => Op::Eq,
        BinOp::Ne => Op::Ne,
        BinOp::BitAnd => Op::BitAnd,
        BinOp::BitXor => Op::BitXor,
        BinOp::BitOr => Op::BitOr,
        BinOp::And => Op::And,
        BinOp::Or => Op::Or,
    }
}
