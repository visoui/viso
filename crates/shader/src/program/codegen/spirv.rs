//! A program as SPIR-V, for Vulkan: one module holding both entries,
//! written straight from the typed body.
//!
//! The interface is the program ABI's:
//!
//! - the uniform block a uniform buffer at set 0, binding 0, one member per
//!   leaf at the layout's offset (matrices by column, at the layout's
//!   stride);
//! - the instance array a read-only storage buffer of 32-bit words at set 0,
//!   binding 1, each leaf's lanes read at its offset and reinterpreted;
//! - texture `i` at set 1, binding `i`, sampler `j` at binding
//!   `PROGRAM_TEXTURES + j`;
//! - the varyings at their locations, then the instance leaves the fragment
//!   entry reads as flat varyings (a matrix a column a location).
//!
//! The vertex entry keeps its varyings in function variables and writes them
//! out at each `return`, the clip `y` negated. Integer division never divides
//! by zero, a shift amount is taken modulo 32, and a computed index is clamped
//! to the last lane, as on every target.

use viso_gpu_abi::PROGRAM_TEXTURES;
use viso_spirv::*;

use super::super::layout::{FRAGMENT_ENTRY, Interpolation, ShaderInterface, VERTEX_ENTRY};
use super::super::{
    BinaryOp, Block, Builtin, Expr, ExprKind, Function, Intrinsic, Loop, Place, Program, Root,
    Scalar, Stage, Stmt, Texel, Ty, UnaryOp,
};
use super::{forwarded_instance, leaf_lanes};
use crate::spirv_lower::{self as lower, Lane, Op, SampleAt, VTy};

/// The program, laid out by `interface`, as a SPIR-V module's bytes.
pub(super) fn spirv(program: &Program, interface: &ShaderInterface) -> Vec<u8> {
    let mut g = Gen {
        p: program,
        i: interface,
        m: Module::new(),
        uniforms: None,
        instances: None,
        textures: vec![None; interface.textures.len()],
        samplers: vec![None; interface.samplers.len()],
        fn_ids: Vec::new(),
        forwarded: forwarded_instance(program),
    };
    g.fn_ids = (0..program.functions.len()).map(|_| g.m.id()).collect();
    for (index, f) in program.functions.iter().enumerate() {
        g.function(index, f);
    }
    if let Some(f) = &program.vertex {
        g.entry(f, Stage::Vertex);
    }
    if let Some(f) = &program.fragment {
        g.entry(f, Stage::Fragment);
    }
    g.m.finish_bytes()
}

struct Gen<'a> {
    p: &'a Program,
    i: &'a ShaderInterface,
    m: Module,
    uniforms: Option<u32>,
    instances: Option<u32>,
    textures: Vec<Option<u32>>,
    samplers: Vec<Option<u32>>,
    fn_ids: Vec<u32>,
    /// The instance members the fragment entry reads.
    forwarded: Vec<u32>,
}

fn lane(s: Scalar) -> Lane {
    match s {
        Scalar::Bool => Lane::Bool,
        Scalar::I32 => Lane::I32,
        Scalar::U32 => Lane::U32,
        Scalar::F32 => Lane::F32,
    }
}

/// A scalar's, vector's or color's value type.
fn vty(t: Ty) -> VTy {
    match t {
        Ty::Scalar(s) => VTy::scalar(lane(s)),
        Ty::Vector(s, n) => VTy::new(lane(s), n),
        Ty::Color => VTy::new(Lane::F32, 4),
        other => unreachable!("not a scalar or vector: {other:?}"),
    }
}

impl<'a> Gen<'a> {
    fn ty(&mut self, t: Ty) -> u32 {
        match t {
            Ty::Unit => self.m.type_void(),
            Ty::Scalar(_) | Ty::Vector(..) | Ty::Color => lower::ty_id(&mut self.m, vty(t)),
            Ty::Matrix(n) => {
                let col = lower::ty_id(&mut self.m, VTy::new(Lane::F32, n));
                self.m.type_matrix(col, u32::from(n))
            }
            Ty::Record(r) => {
                let fields: Vec<Ty> = self.p.records[r as usize]
                    .fields
                    .iter()
                    .map(|f| f.ty)
                    .collect();
                let members: Vec<u32> = fields.into_iter().map(|t| self.ty(t)).collect();
                self.m.type_struct(&members)
            }
            Ty::VertexOutput => {
                let v4 = lower::ty_id(&mut self.m, VTy::new(Lane::F32, 4));
                self.m.type_struct(&[v4])
            }
            Ty::Texture(_) => self.m.type_image_2d(),
            Ty::Sampler => self.m.type_sampler(),
        }
    }

    /// The uniform buffer's variable.
    fn uniforms(&mut self) -> u32 {
        if let Some(v) = self.uniforms {
            return v;
        }
        let leaves: Vec<_> = self.i.uniforms.fields.iter().map(|f| f.ty).collect();
        let members: Vec<u32> = leaves.into_iter().map(|t| self.ty(t)).collect();
        let s = self.m.type_struct_unique(&members);
        self.m.decorate(s, DECO_BLOCK, &[]);
        for (k, f) in self.i.uniforms.fields.iter().enumerate() {
            self.m
                .member_decorate(s, k as u32, DECO_OFFSET, &[f.offset]);
            if matches!(f.ty, Ty::Matrix(_)) {
                self.m.member_decorate(s, k as u32, DECO_COL_MAJOR, &[]);
                self.m
                    .member_decorate(s, k as u32, DECO_MATRIX_STRIDE, &[f.matrix_stride]);
            }
        }
        let v = self.m.resource(s, SC_UNIFORM, 0, 0);
        self.uniforms = Some(v);
        v
    }

    /// The instance buffer's variable: a block of one runtime array of words.
    fn instances(&mut self) -> u32 {
        if let Some(v) = self.instances {
            return v;
        }
        self.m.extension("SPV_KHR_storage_buffer_storage_class");
        let u = self.m.type_u32();
        let words = self.m.type_runtime_array(u, 4);
        let s = self.m.type_struct_unique(&[words]);
        self.m.decorate(s, DECO_BLOCK, &[]);
        self.m.member_decorate(s, 0, DECO_OFFSET, &[0]);
        self.m.member_decorate(s, 0, DECO_NON_WRITABLE, &[]);
        let v = self.m.resource(s, SC_STORAGE_BUFFER, 0, 1);
        self.instances = Some(v);
        v
    }

    fn texture(&mut self, t: u32, sampler: bool) -> u32 {
        let slot = if sampler {
            &mut self.samplers[t as usize]
        } else {
            &mut self.textures[t as usize]
        };
        if let Some(v) = *slot {
            return v;
        }
        let (ty, binding) = if sampler {
            (self.m.type_sampler(), PROGRAM_TEXTURES + t)
        } else {
            (self.m.type_image_2d(), t)
        };
        let v = self.m.resource(ty, SC_UNIFORM_CONSTANT, 1, binding);
        if sampler {
            self.samplers[t as usize] = Some(v);
        } else {
            self.textures[t as usize] = Some(v);
        }
        v
    }

    fn function(&mut self, index: usize, f: &Function) {
        let ret = self.ty(f.ret);
        let params: Vec<u32> = f.locals[..f.params as usize]
            .iter()
            .map(|l| self.ty(l.ty))
            .collect();
        let fn_ty = self.m.type_function(ret, &params);
        let func = Func::new(&mut self.m, self.fn_ids[index], ret, fn_ty);
        let mut fx = Fx::new(self, func, None, f);
        for (i, ty) in params.into_iter().enumerate() {
            let p = fx.f.param(&mut fx.g.m, ty);
            fx.bind(i as u32, p);
        }
        fx.block(&f.body);
        let Fx { f: func, g, .. } = fx;
        func.finish(&mut g.m, f.ret == Ty::Unit);
    }

    fn entry(&mut self, f: &Function, stage: Stage) {
        let void = self.m.type_void();
        let fn_ty = self.m.type_function(void, &[]);
        let func = Func::new(&mut self.m, 0, void, fn_ty);
        let mut fx = Fx::new(self, func, Some(stage), f);
        fx.open(f);
        fx.block(&f.body);
        let Fx {
            f: func,
            g,
            interface,
            ..
        } = fx;
        let id = func.id;
        func.finish(&mut g.m, true);
        match stage {
            Stage::Vertex => {
                g.m.entry_point(EXEC_MODEL_VERTEX, id, VERTEX_ENTRY, &interface)
            }
            Stage::Fragment => {
                g.m.entry_point(EXEC_MODEL_FRAGMENT, id, FRAGMENT_ENTRY, &interface);
                g.m.execution_mode(id, EXEC_MODE_ORIGIN_UPPER_LEFT, &[]);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Slot {
    Unset,
    Value(u32),
    Var(u32),
}

/// A loop's exits.
#[derive(Clone, Copy)]
struct Exits {
    merge: u32,
    cont: u32,
}

/// The function being written.
struct Fx<'g, 'a> {
    g: &'g mut Gen<'a>,
    f: Func,
    stage: Option<Stage>,
    locals: Vec<Slot>,
    local_tys: Vec<Ty>,
    mutable: Vec<bool>,
    loops: Vec<Exits>,
    interface: Vec<u32>,
    /// The vertex entry's clip position and varyings, as variables.
    clip: u32,
    varyings: Vec<u32>,
    /// The vertex entry's outputs: the position, then the varyings.
    outputs: Vec<u32>,
    /// The fragment entry's inputs: the varyings, then each forwarded leaf's
    /// columns; its color output.
    inputs: Vec<u32>,
    forwarded_in: Vec<(usize, Vec<u32>)>,
    frag_coord: u32,
    vertex_index: u32,
    instance_index: u32,
}

impl<'g, 'a> Fx<'g, 'a> {
    fn new(g: &'g mut Gen<'a>, f: Func, stage: Option<Stage>, func: &Function) -> Self {
        Fx {
            g,
            f,
            stage,
            locals: vec![Slot::Unset; func.locals.len()],
            local_tys: func.locals.iter().map(|l| l.ty).collect(),
            mutable: func.locals.iter().map(|l| l.mutable).collect(),
            loops: Vec::new(),
            interface: Vec::new(),
            clip: 0,
            varyings: Vec::new(),
            outputs: Vec::new(),
            inputs: Vec::new(),
            forwarded_in: Vec::new(),
            frag_coord: 0,
            vertex_index: 0,
            instance_index: 0,
        }
    }

    /// Local `l` holds `value`: a variable when the body writes it.
    fn bind(&mut self, l: u32, value: u32) {
        let i = l as usize;
        self.locals[i] = if self.mutable[i] {
            let t = self.g.ty(self.local_tys[i]);
            let var = self.f.var(&mut self.g.m, t);
            self.f.store(var, value);
            Slot::Var(var)
        } else {
            Slot::Value(value)
        };
    }

    fn builtin_input(&mut self, ty: VTy, builtin: u32) -> u32 {
        let t = lower::ty_id(&mut self.g.m, ty);
        let v = self
            .g
            .m
            .interface_var(t, SC_INPUT, Interface::Builtin(builtin));
        self.interface.push(v);
        v
    }

    /// The entry's interface and its builtin parameters.
    fn open(&mut self, f: &Function) {
        let v4 = VTy::new(Lane::F32, 4);
        let i = self.g.i;
        let varyings: Vec<(Ty, bool)> = i
            .varyings
            .iter()
            .map(|v| (v.ty, v.interpolation == Interpolation::Flat))
            .collect();
        let mut forwarded: Vec<(usize, Ty)> = Vec::new();
        for (k, leaf) in i.instance.fields.iter().enumerate() {
            if self.g.forwarded.contains(&leaf.member) {
                forwarded.push((k, leaf.ty));
            }
        }
        match self.stage {
            Some(Stage::Vertex) => {
                let t = lower::ty_id(&mut self.g.m, v4);
                let pos =
                    self.g
                        .m
                        .interface_var(t, SC_OUTPUT, Interface::Builtin(BUILTIN_POSITION));
                self.outputs.push(pos);
                self.interface.push(pos);
                self.clip = self.f.var(&mut self.g.m, t);
                let zero = self.g.m.const_null(t);
                self.f.store(self.clip, zero);
                for (location, &(ty, flat)) in varyings.iter().enumerate() {
                    let t = self.g.ty(ty);
                    let out = self.g.m.interface_var(
                        t,
                        SC_OUTPUT,
                        Interface::Location(location as u32, flat),
                    );
                    self.outputs.push(out);
                    self.interface.push(out);
                    let var = self.f.var(&mut self.g.m, t);
                    let zero = self.g.m.const_null(t);
                    self.f.store(var, zero);
                    self.varyings.push(var);
                }
                self.vertex_index =
                    self.builtin_input(VTy::scalar(Lane::U32), BUILTIN_VERTEX_INDEX);
                self.instance_index =
                    self.builtin_input(VTy::scalar(Lane::U32), BUILTIN_INSTANCE_INDEX);
                // The forwarded leaves cross as they are fetched.
                let mut location = varyings.len() as u32;
                for (k, ty) in forwarded {
                    let columns = self.instance_columns(k, ty);
                    let col_ty = column_ty(ty);
                    for c in columns {
                        let t = self.g.ty(col_ty);
                        let out = self.g.m.interface_var(
                            t,
                            SC_OUTPUT,
                            Interface::Location(location, true),
                        );
                        self.interface.push(out);
                        self.f.store(out, c);
                        location += 1;
                    }
                }
            }
            Some(Stage::Fragment) => {
                let t = lower::ty_id(&mut self.g.m, v4);
                let color = self
                    .g
                    .m
                    .interface_var(t, SC_OUTPUT, Interface::Location(0, false));
                self.outputs.push(color);
                self.interface.push(color);
                self.frag_coord = self.builtin_input(v4, BUILTIN_FRAG_COORD);
                for (location, &(ty, flat)) in varyings.iter().enumerate() {
                    let t = self.g.ty(ty);
                    let input = self.g.m.interface_var(
                        t,
                        SC_INPUT,
                        Interface::Location(location as u32, flat),
                    );
                    self.inputs.push(input);
                    self.interface.push(input);
                }
                let mut location = varyings.len() as u32;
                for (k, ty) in forwarded {
                    let n = match ty {
                        Ty::Matrix(n) => n,
                        _ => 1,
                    };
                    let t = self.g.ty(column_ty(ty));
                    let mut cols = Vec::new();
                    for _ in 0..n {
                        let input = self.g.m.interface_var(
                            t,
                            SC_INPUT,
                            Interface::Location(location, true),
                        );
                        self.interface.push(input);
                        cols.push(input);
                        location += 1;
                    }
                    self.forwarded_in.push((k, cols));
                }
            }
            None => {}
        }
        for (local, builtin) in f.builtins.iter().enumerate() {
            let (var, ty) = match builtin {
                Builtin::VertexId => (self.vertex_index, VTy::scalar(Lane::U32)),
                Builtin::InstanceId => (self.instance_index, VTy::scalar(Lane::U32)),
                Builtin::FragCoord => (self.frag_coord, v4),
            };
            let t = lower::ty_id(&mut self.g.m, ty);
            let v = self.f.load(&mut self.g.m, t, var);
            self.bind(local as u32, v);
        }
    }

    // ---- statements ----

    fn block(&mut self, b: &Block) {
        for s in &b.0 {
            if !self.f.is_open() {
                break;
            }
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let(l, e) => {
                let v = self.expr(e);
                self.bind(*l, v);
            }
            Stmt::Declare(l) => {
                let t = self.g.ty(self.local_tys[*l as usize]);
                let zero = self.g.m.const_null(t);
                self.bind(*l, zero);
            }
            Stmt::Assign(place, e) => {
                let v = self.expr(e);
                let ptr = self.place(place);
                self.f.store(ptr, v);
            }
            Stmt::If(c, then, otherwise) => {
                let c = self.expr(c);
                let (then_l, merge) = (self.g.m.id(), self.g.m.id());
                let else_l = if otherwise.0.is_empty() {
                    merge
                } else {
                    self.g.m.id()
                };
                self.f.selection_merge(merge);
                self.f.branch_if(c, then_l, else_l);
                self.f.label(then_l);
                self.block(then);
                if self.f.is_open() {
                    self.f.branch(merge);
                }
                if else_l != merge {
                    self.f.label(else_l);
                    self.block(otherwise);
                    if self.f.is_open() {
                        self.f.branch(merge);
                    }
                }
                self.f.label(merge);
            }
            Stmt::For(l) => self.for_loop(l),
            Stmt::Break => {
                let to = self.loops.last().expect("`break` is in a loop").merge;
                self.f.branch(to);
            }
            Stmt::Continue => {
                let to = self.loops.last().expect("`continue` is in a loop").cont;
                self.f.branch(to);
            }
            Stmt::Return(value) => self.ret(value.as_ref()),
            Stmt::Discard => self.f.terminate(OP_KILL, &[]),
        }
    }

    fn ret(&mut self, value: Option<&Expr>) {
        let Some(e) = value else {
            self.f.terminate(OP_RETURN, &[]);
            return;
        };
        let v = self.expr(e);
        match self.stage {
            None => self.f.terminate(OP_RETURN_VALUE, &[v]),
            Some(Stage::Fragment) => {
                self.f.store(self.outputs[0], v);
                self.f.terminate(OP_RETURN, &[]);
            }
            Some(Stage::Vertex) => {
                let v4 = lower::ty_id(&mut self.g.m, VTy::new(Lane::F32, 4));
                let clip = self.f.extract(&mut self.g.m, v4, v, 0);
                self.f.store(self.clip, clip);
                let clip = self.f.load(&mut self.g.m, v4, self.clip);
                let clip = lower::flip_y(&mut self.g.m, &mut self.f, clip);
                self.f.store(self.outputs[0], clip);
                for k in 0..self.varyings.len() {
                    let t = self.g.ty(self.g.i.varyings[k].ty);
                    let value = self.f.load(&mut self.g.m, t, self.varyings[k]);
                    self.f.store(self.outputs[1 + k], value);
                }
                self.f.terminate(OP_RETURN, &[]);
            }
        }
    }

    fn for_loop(&mut self, l: &Loop) {
        let u = VTy::scalar(Lane::U32);
        let u_ty = self.g.m.type_u32();
        let bool_ty = self.g.m.type_bool();
        let counter_ty = self.local_tys[l.var as usize];
        let ct = vty(counter_ty);
        let g = self.f.var(&mut self.g.m, u_ty);
        let zero = self.g.m.const_u32(0);
        self.f.store(g, zero);
        let max = self.g.m.const_u32(l.max);
        let counter = if l.guarded {
            let start = self.expr(&l.start);
            let t = lower::ty_id(&mut self.g.m, ct);
            let var = self.f.var(&mut self.g.m, t);
            self.f.store(var, start);
            self.locals[l.var as usize] = Slot::Var(var);
            Some(var)
        } else {
            None
        };
        let [header, check, body, cont, merge] = [(); 5].map(|_| self.g.m.id());
        self.f.branch(header);
        self.f.label(header);
        self.f.loop_merge(merge, cont);
        self.f.branch(check);
        self.f.label(check);
        let gv = self.f.load(&mut self.g.m, u_ty, g);
        let mut go = self
            .f
            .op(&mut self.g.m, OP_U_LESS_THAN, bool_ty, &[gv, max]);
        if let Some(var) = counter {
            let t = lower::ty_id(&mut self.g.m, ct);
            let at = self.f.load(&mut self.g.m, t, var);
            let end = self.expr(&l.end);
            let op = if l.inclusive { Op::Le } else { Op::Lt };
            let b = VTy::scalar(Lane::Bool);
            let within = lower::binary(&mut self.g.m, &mut self.f, op, at, ct, end, ct, b);
            go = self
                .f
                .op(&mut self.g.m, OP_LOGICAL_AND, bool_ty, &[within, go]);
        }
        self.f.branch_if(go, body, merge);
        self.f.label(body);
        if counter.is_none() {
            // A literal range: the counter is rebuilt from the trip count.
            let start = self.expr(&l.start);
            let gv = self.f.load(&mut self.g.m, u_ty, g);
            let gc = lower::convert(&mut self.g.m, &mut self.f, gv, u, ct);
            let v = lower::binary(&mut self.g.m, &mut self.f, Op::Add, start, ct, gc, ct, ct);
            self.bind(l.var, v);
        }
        self.loops.push(Exits { merge, cont });
        self.block(&l.body);
        self.loops.pop();
        if self.f.is_open() {
            self.f.branch(cont);
        }
        self.f.label(cont);
        let one = self.g.m.const_u32(1);
        let gv = self.f.load(&mut self.g.m, u_ty, g);
        let next = self.f.op(&mut self.g.m, OP_I_ADD, u_ty, &[gv, one]);
        self.f.store(g, next);
        if let Some(var) = counter {
            let t = lower::ty_id(&mut self.g.m, ct);
            let at = self.f.load(&mut self.g.m, t, var);
            let one = lower::const_num(&mut self.g.m, ct.lane, 1.0);
            let next = self.f.op(&mut self.g.m, OP_I_ADD, t, &[at, one]);
            self.f.store(var, next);
        }
        self.f.branch(header);
        self.f.label(merge);
    }

    /// A pointer to what `place` names.
    fn place(&mut self, place: &Place) -> u32 {
        let (base, mut ty) = match place.root {
            Root::Local(l) => match self.locals[l as usize] {
                Slot::Var(v) => (v, self.local_tys[l as usize]),
                other => unreachable!("an assigned local is a variable, not {other:?}"),
            },
            Root::Varying(v) => (self.varyings[v as usize], self.g.p.varyings[v as usize].ty),
        };
        if place.path.is_empty() {
            return base;
        }
        let mut indices = Vec::with_capacity(place.path.len());
        for &step in &place.path {
            indices.push(self.g.m.const_u32(step));
            ty = match ty {
                Ty::Vector(s, _) => Ty::Scalar(s),
                Ty::Color => Ty::F32,
                Ty::Matrix(n) => Ty::Vector(Scalar::F32, n),
                Ty::VertexOutput => Ty::VEC4,
                Ty::Record(r) => self.g.p.records[r as usize].fields[step as usize].ty,
                other => other,
            };
        }
        let t = self.g.ty(ty);
        self.f.access(&mut self.g.m, SC_FUNCTION, t, base, &indices)
    }

    // ---- interface reads ----

    /// Leaf `k` of the uniform block.
    fn uniform_leaf(&mut self, k: usize, ty: Ty) -> u32 {
        let var = self.g.uniforms();
        let t = self.g.ty(ty);
        let index = self.g.m.const_u32(k as u32);
        let ptr = self.f.access(&mut self.g.m, SC_UNIFORM, t, var, &[index]);
        self.f.load(&mut self.g.m, t, ptr)
    }

    /// Instance leaf `k`'s value in the vertex entry, as its columns (one for
    /// a non-matrix).
    fn instance_columns(&mut self, k: usize, ty: Ty) -> Vec<u32> {
        let leaf = &self.g.i.instance.fields[k];
        let (first, stride) = (leaf.offset / 4, self.g.i.instance.size / 4);
        let var = self.g.instances();
        let u = self.g.m.type_u32();
        let iid = self.f.load(&mut self.g.m, u, self.instance_index);
        let stride = self.g.m.const_u32(stride);
        let base = self.f.op(&mut self.g.m, OP_I_MUL, u, &[iid, stride]);
        let lane_ty = match ty.scalar() {
            Some(s) => lane(s),
            None => Lane::F32,
        };
        let zero = self.g.m.const_u32(0);
        let word = |fx: &mut Self, j: u32| {
            let off = fx.g.m.const_u32(first + j);
            let at = fx.f.op(&mut fx.g.m, OP_I_ADD, u, &[base, off]);
            let ptr =
                fx.f.access(&mut fx.g.m, SC_STORAGE_BUFFER, u, var, &[zero, at]);
            let w = fx.f.load(&mut fx.g.m, u, ptr);
            if lane_ty == Lane::U32 {
                w
            } else {
                let t = lower::lane_id(&mut fx.g.m, lane_ty);
                fx.f.op(&mut fx.g.m, OP_BITCAST, t, &[w])
            }
        };
        let (columns, n) = match ty {
            Ty::Matrix(n) => (n, n),
            other => (1, leaf_lanes(other)),
        };
        let mut out = Vec::with_capacity(usize::from(columns));
        for c in 0..u32::from(columns) {
            let lanes: Vec<u32> = (0..u32::from(n))
                .map(|j| word(self, c * u32::from(n) + j))
                .collect();
            out.push(if n == 1 {
                lanes[0]
            } else {
                let t = lower::ty_id(&mut self.g.m, VTy::new(lane_ty, n));
                self.f.construct(&mut self.g.m, t, &lanes)
            });
        }
        out
    }

    /// Instance leaf `k`'s value, as the current stage reads it.
    fn instance_leaf(&mut self, k: usize, ty: Ty) -> u32 {
        let columns = if self.stage == Some(Stage::Fragment) {
            let inputs = self
                .forwarded_in
                .iter()
                .find(|(leaf, _)| *leaf == k)
                .map(|(_, cols)| cols.clone())
                .expect("the fragment reads a forwarded leaf");
            let t = self.g.ty(column_ty(ty));
            inputs
                .into_iter()
                .map(|v| self.f.load(&mut self.g.m, t, v))
                .collect()
        } else {
            self.instance_columns(k, ty)
        };
        match ty {
            Ty::Matrix(_) => {
                let t = self.g.ty(ty);
                self.f.construct(&mut self.g.m, t, &columns)
            }
            _ => columns[0],
        }
    }

    /// Interface member `member` of the uniform or instance block at record
    /// path `path`, rebuilt from its leaves.
    fn member(&mut self, uniform: bool, member: u32, ty: Ty, path: &mut Vec<u32>) -> u32 {
        if let Ty::Record(r) = ty {
            let fields: Vec<Ty> = self.g.p.records[r as usize]
                .fields
                .iter()
                .map(|f| f.ty)
                .collect();
            let mut parts = Vec::with_capacity(fields.len());
            for (f, field) in fields.into_iter().enumerate() {
                path.push(f as u32);
                parts.push(self.member(uniform, member, field, path));
                path.pop();
            }
            let t = self.g.ty(ty);
            return self.f.construct(&mut self.g.m, t, &parts);
        }
        let fields = if uniform {
            &self.g.i.uniforms.fields
        } else {
            &self.g.i.instance.fields
        };
        let k = fields
            .iter()
            .position(|f| f.member == member && *f.path == **path)
            .unwrap_or(0);
        if uniform {
            self.uniform_leaf(k, ty)
        } else {
            self.instance_leaf(k, ty)
        }
    }

    /// A member chain into a uniform or instance member, read leaf-wise.
    fn global_member(&mut self, e: &Expr) -> Option<u32> {
        let mut path = Vec::new();
        let mut at = e;
        while let ExprKind::Member(base, field) = &at.kind {
            if !matches!(base.ty, Ty::Record(_)) {
                return None;
            }
            path.push(*field);
            at = base;
        }
        path.reverse();
        let (uniform, member) = match at.kind {
            ExprKind::Uniform(i) => (true, i),
            ExprKind::Instance(i) => (false, i),
            _ => return None,
        };
        Some(self.member(uniform, member, e.ty, &mut path))
    }

    // ---- expressions ----

    fn expr(&mut self, e: &Expr) -> u32 {
        if let Some(v) = self.global_member(e) {
            return v;
        }
        match &e.kind {
            ExprKind::Bool(b) => self.g.m.const_bool(*b),
            ExprKind::I32(v) => self.g.m.const_i32(*v),
            ExprKind::U32(v) => self.g.m.const_u32(*v),
            ExprKind::F32(v) => self.g.m.const_f32(*v),
            ExprKind::Local(l) => match self.locals[*l as usize] {
                Slot::Value(v) => v,
                Slot::Var(var) => {
                    let t = self.g.ty(self.local_tys[*l as usize]);
                    self.f.load(&mut self.g.m, t, var)
                }
                Slot::Unset => unreachable!("local {l} read before it is bound"),
            },
            ExprKind::Varying(v) => {
                let t = self.g.ty(e.ty);
                let var = match self.stage {
                    Some(Stage::Fragment) => self.inputs[*v as usize],
                    _ => self.varyings[*v as usize],
                };
                self.f.load(&mut self.g.m, t, var)
            }
            ExprKind::Uniform(_) | ExprKind::Instance(_) => {
                unreachable!("read through global_member")
            }
            ExprKind::Texture(t) => {
                let var = self.g.texture(*t, false);
                let ty = self.g.m.type_image_2d();
                self.f.load(&mut self.g.m, ty, var)
            }
            ExprKind::Sampler(s) => {
                let var = self.g.texture(*s, true);
                let ty = self.g.m.type_sampler();
                self.f.load(&mut self.g.m, ty, var)
            }
            ExprKind::Unary(op, a) => {
                let x = self.expr(a);
                match (op, a.ty) {
                    (UnaryOp::Neg, Ty::Matrix(n)) => self.per_column(n, &[x], |fx, c| {
                        let t = lower::ty_id(&mut fx.g.m, VTy::new(Lane::F32, n));
                        fx.f.op(&mut fx.g.m, OP_F_NEGATE, t, &[c[0]])
                    }),
                    (UnaryOp::Neg, t) => lower::negate(&mut self.g.m, &mut self.f, x, vty(t)),
                    (UnaryOp::Not, _) => {
                        let b = self.g.m.type_bool();
                        self.f.op(&mut self.g.m, OP_LOGICAL_NOT, b, &[x])
                    }
                    (UnaryOp::BitNot, t) => {
                        let t = self.g.ty(t);
                        self.f.op(&mut self.g.m, OP_NOT, t, &[x])
                    }
                }
            }
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, e.ty),
            ExprKind::Construct(parts) => self.construct(e.ty, parts),
            ExprKind::Swizzle(base, lanes) => {
                let v = self.expr(base);
                let n = e.ty.lanes().map_or(1, |(_, n)| n);
                let l = vty(base.ty).lane;
                lower::swizzle(&mut self.g.m, &mut self.f, v, l, &lanes[..usize::from(n)])
            }
            ExprKind::Member(base, field) => {
                let v = self.expr(base);
                let t = self.g.ty(e.ty);
                self.f.extract(&mut self.g.m, t, v, *field)
            }
            ExprKind::Index(base, index) => self.index(base, index, e.ty),
            ExprKind::Call(callee, args) => {
                let mut ops = vec![self.g.fn_ids[*callee as usize]];
                for a in args {
                    ops.push(self.expr(a));
                }
                let t = self.g.ty(e.ty);
                self.f.op(&mut self.g.m, OP_FUNCTION_CALL, t, &ops)
            }
            ExprKind::Intrinsic(i, args) => self.intrinsic(*i, args, e.ty),
            ExprKind::Convert(a) => {
                let x = self.expr(a);
                lower::convert(&mut self.g.m, &mut self.f, x, vty(a.ty), vty(e.ty))
            }
        }
    }

    /// A matrix of `n` columns, each built by `col` from the operands'
    /// columns.
    fn per_column(
        &mut self,
        n: u8,
        operands: &[u32],
        mut col: impl FnMut(&mut Self, &[u32]) -> u32,
    ) -> u32 {
        let ct = lower::ty_id(&mut self.g.m, VTy::new(Lane::F32, n));
        let columns: Vec<u32> = (0..u32::from(n))
            .map(|c| {
                let parts: Vec<u32> = operands
                    .iter()
                    .map(|&m| self.f.extract(&mut self.g.m, ct, m, c))
                    .collect();
                col(self, &parts)
            })
            .collect();
        let t = self.g.ty(Ty::Matrix(n));
        self.f.construct(&mut self.g.m, t, &columns)
    }

    fn binary(&mut self, op: BinaryOp, a: &Expr, b: &Expr, ty: Ty) -> u32 {
        let x = self.expr(a);
        let y = self.expr(b);
        let t = self.g.ty(ty);
        match (op, a.ty, b.ty) {
            (BinaryOp::Add | BinaryOp::Sub, Ty::Matrix(n), Ty::Matrix(_)) => {
                let code = if op == BinaryOp::Add {
                    OP_F_ADD
                } else {
                    OP_F_SUB
                };
                return self.per_column(n, &[x, y], |fx, c| {
                    let ct = lower::ty_id(&mut fx.g.m, VTy::new(Lane::F32, n));
                    fx.f.op(&mut fx.g.m, code, ct, &[c[0], c[1]])
                });
            }
            (BinaryOp::Mul, Ty::Matrix(_), Ty::Matrix(_)) => {
                return self.f.op(&mut self.g.m, OP_MATRIX_TIMES_MATRIX, t, &[x, y]);
            }
            (BinaryOp::Mul, Ty::Matrix(_), Ty::Vector(..)) => {
                return self.f.op(&mut self.g.m, OP_MATRIX_TIMES_VECTOR, t, &[x, y]);
            }
            (BinaryOp::Mul, Ty::Vector(..), Ty::Matrix(_)) => {
                return self.f.op(&mut self.g.m, OP_VECTOR_TIMES_MATRIX, t, &[x, y]);
            }
            (BinaryOp::Mul, Ty::Matrix(_), _) => {
                return self.f.op(&mut self.g.m, OP_MATRIX_TIMES_SCALAR, t, &[x, y]);
            }
            (BinaryOp::Mul, _, Ty::Matrix(_)) => {
                return self.f.op(&mut self.g.m, OP_MATRIX_TIMES_SCALAR, t, &[y, x]);
            }
            _ => {}
        }
        let (xt, yt) = (vty(a.ty), vty(b.ty));
        let y = if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
            // The amount is taken modulo the lane width on every target.
            let mask = lower::const_splat(&mut self.g.m, yt, 31.0);
            let yt_id = lower::ty_id(&mut self.g.m, yt);
            self.f.op(&mut self.g.m, OP_BITWISE_AND, yt_id, &[y, mask])
        } else {
            y
        };
        let res = match ty {
            Ty::Scalar(Scalar::Bool) => VTy::scalar(Lane::Bool),
            other => vty(other),
        };
        lower::binary(&mut self.g.m, &mut self.f, op_of(op), x, xt, y, yt, res)
    }

    fn construct(&mut self, ty: Ty, parts: &[Expr]) -> u32 {
        let ids: Vec<u32> = parts.iter().map(|p| self.expr(p)).collect();
        let t = self.g.ty(ty);
        match ty {
            Ty::Vector(s, n) if parts.len() == 1 && matches!(parts[0].ty, Ty::Scalar(_)) => {
                lower::splat(&mut self.g.m, &mut self.f, ids[0], lane(s), n)
            }
            Ty::Color if parts.len() == 1 => ids[0],
            Ty::Matrix(n) if parts.len() == usize::from(n * n) => {
                let ct = lower::ty_id(&mut self.g.m, VTy::new(Lane::F32, n));
                let columns: Vec<u32> = ids
                    .chunks(usize::from(n))
                    .map(|c| self.f.construct(&mut self.g.m, ct, c))
                    .collect();
                self.f.construct(&mut self.g.m, t, &columns)
            }
            _ => self.f.construct(&mut self.g.m, t, &ids),
        }
    }

    fn index(&mut self, base: &Expr, index: &Expr, ty: Ty) -> u32 {
        let n = match base.ty {
            Ty::Vector(_, n) | Ty::Matrix(n) => n,
            _ => 4,
        };
        let b = self.expr(base);
        let i = self.expr(index);
        let u = VTy::scalar(Lane::U32);
        let i = lower::convert(&mut self.g.m, &mut self.f, i, vty(index.ty), u);
        let last = self.g.m.const_u32(u32::from(n - 1));
        let i = lower::min_max(&mut self.g.m, &mut self.f, false, i, last, u);
        let t = self.g.ty(ty);
        match base.ty {
            Ty::Matrix(_) => {
                // A matrix has no dynamic extract: index it in a variable.
                let mt = self.g.ty(base.ty);
                let var = self.f.var(&mut self.g.m, mt);
                self.f.store(var, b);
                let ptr = self.f.access(&mut self.g.m, SC_FUNCTION, t, var, &[i]);
                self.f.load(&mut self.g.m, t, ptr)
            }
            _ => self
                .f
                .op(&mut self.g.m, OP_VECTOR_EXTRACT_DYNAMIC, t, &[b, i]),
        }
    }

    fn intrinsic(&mut self, i: Intrinsic, args: &[Expr], ty: Ty) -> u32 {
        use Intrinsic as I;
        if matches!(i, I::Sample | I::SampleLevel) {
            let image = self.expr(&args[0]);
            let sampler = self.expr(&args[1]);
            let uv = self.expr(&args[2]);
            let at = if i == I::SampleLevel {
                SampleAt::Lod(self.expr(&args[3]))
            } else {
                SampleAt::Implicit
            };
            let v = lower::sample(&mut self.g.m, &mut self.f, image, sampler, uv, at);
            return match args[0].ty {
                Ty::Texture(Texel::F32) => {
                    let f = self.g.m.type_f32();
                    self.f.extract(&mut self.g.m, f, v, 0)
                }
                _ => v,
            };
        }
        let vals: Vec<u32> = args.iter().map(|a| self.expr(a)).collect();
        let arg_ty: Vec<Ty> = args.iter().map(|a| a.ty).collect();
        let t = self.g.ty(ty);
        // Argument `k` spread to the result's lanes.
        let wide = |fx: &mut Self, k: usize| {
            lower::widen(&mut fx.g.m, &mut fx.f, vals[k], vty(arg_ty[k]), vty(ty))
        };
        let (m, f) = (&mut self.g.m, &mut self.f);
        let ext = |m: &mut Module, f: &mut Func, which: u32, ops: &[u32]| f.ext(m, t, which, ops);
        match i {
            I::Abs => lower::abs(m, f, vals[0], vty(ty)),
            I::Sign => lower::sign(m, f, vals[0], vty(ty)),
            I::Floor => ext(m, f, GL_FLOOR, &vals),
            I::Ceil => ext(m, f, GL_CEIL, &vals),
            I::Round => ext(m, f, GL_ROUND_EVEN, &vals),
            I::Trunc => ext(m, f, GL_TRUNC, &vals),
            I::Fract => ext(m, f, GL_FRACT, &vals),
            I::Sqrt => ext(m, f, GL_SQRT, &vals),
            I::InverseSqrt => ext(m, f, GL_INVERSE_SQRT, &vals),
            I::Exp => ext(m, f, GL_EXP, &vals),
            I::Exp2 => ext(m, f, GL_EXP2, &vals),
            I::Log => ext(m, f, GL_LOG, &vals),
            I::Log2 => ext(m, f, GL_LOG2, &vals),
            I::Sin => ext(m, f, GL_SIN, &vals),
            I::Cos => ext(m, f, GL_COS, &vals),
            I::Tan => ext(m, f, GL_TAN, &vals),
            I::Asin => ext(m, f, GL_ASIN, &vals),
            I::Acos => ext(m, f, GL_ACOS, &vals),
            I::Atan => ext(m, f, GL_ATAN, &vals),
            I::Sinh => ext(m, f, GL_SINH, &vals),
            I::Cosh => ext(m, f, GL_COSH, &vals),
            I::Tanh => ext(m, f, GL_TANH, &vals),
            I::Radians | I::Degrees => {
                let k = if i == I::Radians {
                    0.017_453_292
                } else {
                    57.295_78
                };
                let k = m.const_f32(k);
                let r = vty(ty);
                let s = VTy::scalar(Lane::F32);
                lower::binary(m, f, Op::Mul, vals[0], r, k, s, r)
            }
            I::Atan2 => ext(m, f, GL_ATAN2, &vals),
            I::Pow => ext(m, f, GL_POW, &vals),
            I::Length => ext(m, f, GL_LENGTH, &vals),
            I::Distance => ext(m, f, GL_DISTANCE, &vals),
            I::Normalize => ext(m, f, GL_NORMALIZE, &vals),
            I::Cross => ext(m, f, GL_CROSS, &vals),
            I::Dot => f.op(m, OP_DOT, t, &vals),
            I::Transpose => f.op(m, OP_TRANSPOSE, t, &vals),
            I::Dpdx => f.op(m, OP_DPDX, t, &vals),
            I::Dpdy => f.op(m, OP_DPDY, t, &vals),
            I::Fwidth => f.op(m, OP_FWIDTH, t, &vals),
            I::Min => lower::min_max(m, f, false, vals[0], vals[1], vty(ty)),
            I::Max => lower::min_max(m, f, true, vals[0], vals[1], vty(ty)),
            I::ToVec4 => vals[0],
            I::Step => {
                let edge = wide(self, 0);
                self.f.ext(&mut self.g.m, t, GL_STEP, &[edge, vals[1]])
            }
            I::Clamp => {
                let (lo, hi) = (wide(self, 1), wide(self, 2));
                lower::clamp(&mut self.g.m, &mut self.f, vals[0], lo, hi, vty(ty))
            }
            I::Mix => {
                let w = wide(self, 2);
                self.f
                    .ext(&mut self.g.m, t, GL_F_MIX, &[vals[0], vals[1], w])
            }
            I::Smoothstep => {
                let (e0, e1) = (wide(self, 0), wide(self, 1));
                self.f
                    .ext(&mut self.g.m, t, GL_SMOOTH_STEP, &[e0, e1, vals[2]])
            }
            I::QuadVertex => self.quad_vertex(vals[0]),
            I::ToClip => self.clip_of(vals[0], vals[1]),
            I::RoundedRectSdf => self.rounded_rect_sdf(vals[0], vals[1], vals[2]),
            I::Sample | I::SampleLevel => unreachable!("handled above"),
        }
    }

    fn f32s(&mut self) -> (u32, u32) {
        let f = self.g.m.type_f32();
        let v2 = lower::ty_id(&mut self.g.m, VTy::new(Lane::F32, 2));
        (f, v2)
    }

    /// `vec2(f32(v & 1), f32((v >> 1) & 1))`.
    fn quad_vertex(&mut self, v: u32) -> u32 {
        let (f, v2) = self.f32s();
        let u = self.g.m.type_u32();
        let one = self.g.m.const_u32(1);
        let x = self.f.op(&mut self.g.m, OP_BITWISE_AND, u, &[v, one]);
        let s = self
            .f
            .op(&mut self.g.m, OP_SHIFT_RIGHT_LOGICAL, u, &[v, one]);
        let y = self.f.op(&mut self.g.m, OP_BITWISE_AND, u, &[s, one]);
        let x = self.f.op(&mut self.g.m, OP_CONVERT_U_TO_F, f, &[x]);
        let y = self.f.op(&mut self.g.m, OP_CONVERT_U_TO_F, f, &[y]);
        self.f.construct(&mut self.g.m, v2, &[x, y])
    }

    /// `vec4(p.x / vp.x * 2 - 1, 1 - p.y / vp.y * 2, 0, 1)`.
    fn clip_of(&mut self, p: u32, vp: u32) -> u32 {
        let (f, _) = self.f32s();
        let v4 = lower::ty_id(&mut self.g.m, VTy::new(Lane::F32, 4));
        let two = self.g.m.const_f32(2.0);
        let one = self.g.m.const_f32(1.0);
        let zero = self.g.m.const_f32(0.0);
        let axis = |fx: &mut Self, i: u32| {
            let a = fx.f.extract(&mut fx.g.m, f, p, i);
            let b = fx.f.extract(&mut fx.g.m, f, vp, i);
            let q = fx.f.op(&mut fx.g.m, OP_F_DIV, f, &[a, b]);
            fx.f.op(&mut fx.g.m, OP_F_MUL, f, &[q, two])
        };
        let x = axis(self, 0);
        let x = self.f.op(&mut self.g.m, OP_F_SUB, f, &[x, one]);
        let y = axis(self, 1);
        let y = self.f.op(&mut self.g.m, OP_F_SUB, f, &[one, y]);
        self.f.construct(&mut self.g.m, v4, &[x, y, zero, one])
    }

    /// The signed distance to a `size` rectangle with `radius` corners.
    fn rounded_rect_sdf(&mut self, p: u32, size: u32, radius: u32) -> u32 {
        let (f, v2) = self.f32s();
        let s = VTy::scalar(Lane::F32);
        let v = VTy::new(Lane::F32, 2);
        let half = self.g.m.const_f32(0.5);
        let zero = self.g.m.const_f32(0.0);
        let (m, fx) = (&mut self.g.m, &mut self.f);
        let extent = fx.op(m, OP_VECTOR_TIMES_SCALAR, v2, &[size, half]);
        let ex = fx.extract(m, f, extent, 0);
        let ey = fx.extract(m, f, extent, 1);
        let lim = lower::min_max(m, fx, false, ex, ey, s);
        let r = lower::clamp(m, fx, radius, zero, lim, s);
        let d = fx.op(m, OP_F_SUB, v2, &[p, extent]);
        let d = lower::abs(m, fx, d, v);
        let rv = lower::splat(m, fx, r, Lane::F32, 2);
        let inner = fx.op(m, OP_F_SUB, v2, &[extent, rv]);
        let q = fx.op(m, OP_F_SUB, v2, &[d, inner]);
        let zv = lower::const_splat(m, v, 0.0);
        let out = lower::min_max(m, fx, true, q, zv, v);
        let len = fx.ext(m, f, GL_LENGTH, &[out]);
        let qx = fx.extract(m, f, q, 0);
        let qy = fx.extract(m, f, q, 1);
        let mq = lower::min_max(m, fx, true, qx, qy, s);
        let inside = lower::min_max(m, fx, false, mq, zero, s);
        let sum = fx.op(m, OP_F_ADD, f, &[len, inside]);
        fx.op(m, OP_F_SUB, f, &[sum, r])
    }
}

/// The type of one of a leaf's columns: a matrix's column, else the leaf.
fn column_ty(ty: Ty) -> Ty {
    match ty {
        Ty::Matrix(n) => Ty::Vector(Scalar::F32, n),
        Ty::Color => Ty::VEC4,
        other => other,
    }
}

fn op_of(op: BinaryOp) -> Op {
    match op {
        BinaryOp::Add => Op::Add,
        BinaryOp::Sub => Op::Sub,
        BinaryOp::Mul => Op::Mul,
        BinaryOp::Div => Op::Div,
        BinaryOp::Rem => Op::Rem,
        BinaryOp::BitAnd => Op::BitAnd,
        BinaryOp::BitOr => Op::BitOr,
        BinaryOp::BitXor => Op::BitXor,
        BinaryOp::Shl => Op::Shl,
        BinaryOp::Shr => Op::Shr,
        BinaryOp::Eq => Op::Eq,
        BinaryOp::Ne => Op::Ne,
        BinaryOp::Lt => Op::Lt,
        BinaryOp::Le => Op::Le,
        BinaryOp::Gt => Op::Gt,
        BinaryOp::Ge => Op::Ge,
        BinaryOp::And => Op::And,
        BinaryOp::Or => Op::Or,
    }
}
