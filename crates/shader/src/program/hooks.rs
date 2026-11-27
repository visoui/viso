//! A program's functions as a material's hooks: the mesh programs call them
//! at fixed points of a fragment and keep the rest of its shading and all of
//! its lighting (see `viso_gpu_abi::scene::SurfaceHooks`).
//!
//! A hook is a function of the program named for its point, its first
//! parameters where the fragment lies and the value it changes:
//!
//! ```text
//! fn albedo(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, base: Vec4F32, …) -> Vec4F32
//! fn clip(world: Vec3F32, uv: Vec2F32, …) -> Bool              // true cuts it away
//! fn normal(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, …) -> Vec3F32
//! fn surface(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, rm: Vec2F32, …) -> Vec2F32
//! fn emission(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, emissive: Vec3F32, …) -> Vec3F32
//! ```
//!
//! The program's uniforms are the material's parameters, each an `F32`, a
//! vector of them or a color, up to [`HOOK_PARAMS`]. A hook reads those it
//! names as its parameters after the fixed ones, and the frame's clock as
//! one named `time`: a shader's functions read only what they are passed.
//! A hook calls the program's other functions; it may not sample, take a
//! derivative, discard or break out of a loop.
//!
//! Each hook is printed in the scene programs' language, which every
//! backend's mesh programs are written in, and run by the interpreter on
//! the CPU raster.

use std::sync::{Mutex, OnceLock};

use viso_diag::Diagnostic;
use viso_gpu_abi::scene::{HOOK_PARAMS, HookPoint};

use super::brush::{TIME, VIEWPORT_SIZE};
use super::interp::CpuFunctions;
use super::{
    BinaryOp, Block, Expr, ExprKind, Function, Intrinsic, Lane, Loop, Place, Program, Root, Scalar,
    Span, Stmt, Ty, UnaryOp, Value,
};

/// A construct outside what a hook may hold.
const SUBSET: &str = "E8105";
/// A hook whose signature is not its point's.
const SIGNATURE: &str = "E8106";

/// A point of a fragment a hook runs at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hook {
    Albedo,
    Clip,
    Normal,
    Surface,
    Emission,
}

impl Hook {
    pub const ALL: [Hook; 5] = [
        Hook::Albedo,
        Hook::Clip,
        Hook::Normal,
        Hook::Surface,
        Hook::Emission,
    ];

    /// The name of the function that is it.
    pub const fn name(self) -> &'static str {
        match self {
            Hook::Albedo => "albedo",
            Hook::Clip => "clip",
            Hook::Normal => "normal",
            Hook::Surface => "surface",
            Hook::Emission => "emission",
        }
    }

    /// Its fixed parameters' types and its value's.
    fn signature(self) -> (&'static [Ty], Ty) {
        match self {
            Hook::Albedo => (&[Ty::VEC3, Ty::VEC3, Ty::VEC2, Ty::VEC4], Ty::VEC4),
            Hook::Clip => (&[Ty::VEC3, Ty::VEC2], Ty::BOOL),
            Hook::Normal => (&[Ty::VEC3, Ty::VEC3, Ty::VEC2], Ty::VEC3),
            Hook::Surface => (&[Ty::VEC3, Ty::VEC3, Ty::VEC2, Ty::VEC2], Ty::VEC2),
            Hook::Emission => (&[Ty::VEC3, Ty::VEC3, Ty::VEC2, Ty::VEC3], Ty::VEC3),
        }
    }
}

/// A material parameter: a uniform of the program, held in vector `slot`
/// of the parameters past the material's block.
#[derive(Debug, Clone, PartialEq)]
pub struct HookParam {
    pub name: Box<str>,
    pub ty: Ty,
    pub slot: u8,
}

impl HookParam {
    /// How many floats it takes: one a lane, four for a color.
    pub fn floats(&self) -> usize {
        float_lanes(self.ty).map_or(0, usize::from)
    }
}

/// What a hook's parameter past its fixed ones is passed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Extra {
    Time,
    /// A material parameter: its slot and type.
    Param(u8, Ty),
}

/// A program's hooks, checked and printed.
#[derive(Debug, Clone)]
pub struct SurfaceHooks {
    /// Each hook's function and what its parameters past the fixed ones
    /// are passed, by [`Hook::ALL`] order.
    entries: [Option<(u32, Vec<Extra>)>; 5],
    params: Vec<HookParam>,
    /// The functions the hooks reach, in the scene programs' language.
    scene: String,
    /// Identifies what they compute: two equal keys print alike.
    key: u64,
    cpu: &'static CpuSurface,
}

impl SurfaceHooks {
    /// The hooks of `program`.
    ///
    /// # Errors
    ///
    /// What `program` breaks of a program's rules or a hook's, each at its
    /// span; and a program without any hook.
    pub fn new(program: &Program) -> Result<SurfaceHooks, Vec<Diagnostic>> {
        program.validate()?;
        let mut errors = Vec::new();
        // The material's parameters: every uniform but the brush's.
        let mut params: Vec<HookParam> = Vec::new();
        for u in &program.uniforms {
            if &*u.name == TIME || &*u.name == VIEWPORT_SIZE {
                continue;
            }
            if float_lanes(u.ty).is_none() {
                errors.push(Diagnostic::error(
                    SUBSET,
                    u.span.range(),
                    "a material parameter is an `F32`, a vector of them or a color",
                ));
            } else if params.len() == HOOK_PARAMS {
                errors.push(Diagnostic::error(
                    SUBSET,
                    u.span.range(),
                    format!("a material has at most {HOOK_PARAMS} parameters"),
                ));
            } else {
                params.push(HookParam {
                    name: u.name.clone(),
                    ty: u.ty,
                    slot: params.len() as u8,
                });
            }
        }
        let mut entries: [Option<(u32, Vec<Extra>)>; 5] = Default::default();
        for (k, hook) in Hook::ALL.into_iter().enumerate() {
            let Some(index) = program
                .functions
                .iter()
                .position(|f| &*f.name == hook.name())
            else {
                continue;
            };
            let f = &program.functions[index];
            let (fixed, ret) = hook.signature();
            let got: Vec<Ty> = f.locals[..f.params as usize].iter().map(|l| l.ty).collect();
            if !got.starts_with(fixed) || f.ret != ret {
                let spell = fixed
                    .iter()
                    .map(|t| program.spell(*t))
                    .collect::<Vec<_>>()
                    .join(", ");
                errors.push(Diagnostic::error(
                    SIGNATURE,
                    f.span.range(),
                    format!(
                        "the `{0}` hook is `fn {0}({spell}, …) -> {1}`, the parameters after those the material's it reads",
                        hook.name(),
                        program.spell(ret)
                    ),
                ));
                continue;
            }
            let mut extras = Vec::new();
            for local in &f.locals[fixed.len()..f.params as usize] {
                match params.iter().find(|p| p.name == local.name) {
                    Some(p) if p.ty == local.ty => extras.push(Extra::Param(p.slot, p.ty)),
                    _ if &*local.name == TIME && local.ty == Ty::F32 => extras.push(Extra::Time),
                    _ => errors.push(Diagnostic::error(
                        SIGNATURE,
                        f.span.range(),
                        format!(
                            "`{}`, a parameter of the `{}` hook past its fixed ones, is a material parameter of its type or `time: F32`",
                            local.name,
                            hook.name()
                        ),
                    )),
                }
            }
            entries[k] = Some((index as u32, extras));
        }
        if entries.iter().all(Option::is_none) && errors.is_empty() {
            errors.push(Diagnostic::error(
                SIGNATURE,
                Span::default().range(),
                "a material's hooks are functions named `albedo`, `clip`, `normal`, `surface` or `emission`; the program has none",
            ));
        }
        // The functions the hooks reach, callees before their callers.
        let mut reached = vec![false; program.functions.len()];
        for (index, _) in entries.iter().flatten() {
            reached[*index as usize] = true;
        }
        for index in (0..program.functions.len()).rev() {
            if reached[index] {
                program.functions[index].body.visit(&mut |e| {
                    if let ExprKind::Call(callee, _) = e.kind {
                        reached[callee as usize] = true;
                    }
                });
            }
        }
        let mut printer = Printer {
            program,
            out: String::new(),
            depth: 0,
            guards: 0,
            errors: &mut errors,
            span: Span::default(),
        };
        for (index, f) in program.functions.iter().enumerate() {
            if reached[index] {
                printer.function(index, f);
            }
        }
        let scene = printer.out;
        if !errors.is_empty() {
            return Err(errors);
        }
        let mut key = fnv(scene.as_bytes());
        for e in &entries {
            key = fnv_more(key, format!("{e:?}").as_bytes());
        }
        let cpu = cpu_surface(key, program, &entries);
        Ok(SurfaceHooks {
            entries,
            params,
            scene,
            key,
            cpu,
        })
    }

    /// The function that is `hook`, when it has it.
    pub fn function(&self, hook: Hook) -> Option<u32> {
        self.entries[hook as usize].as_ref().map(|e| e.0)
    }

    /// Whether it has `hook`.
    pub fn has(&self, hook: Hook) -> bool {
        self.function(hook).is_some()
    }

    /// Whether `hook` is passed the clock, so what it computes changes as
    /// time goes on.
    pub fn reads_time(&self, hook: Hook) -> bool {
        self.entries[hook as usize]
            .as_ref()
            .is_some_and(|(_, extras)| extras.iter().any(|e| matches!(e, Extra::Time)))
    }

    /// A call of `hook` in the scene programs' language on its fixed
    /// arguments `fixed`, the rest read from the parameters `hook_p0` to
    /// `hook_p3` and the clock `hook_t`; `None` where it lacks it.
    pub fn call(&self, hook: Hook, fixed: &str) -> Option<String> {
        let (index, extras) = self.entries[hook as usize].as_ref()?;
        let mut text = format!("hook_f{index}({fixed}");
        for extra in extras {
            match *extra {
                Extra::Time => text.push_str(", hook_t"),
                Extra::Param(slot, ty) => {
                    let lanes = match float_lanes(ty) {
                        Some(1) => ".x",
                        Some(2) => ".xy",
                        Some(3) => ".xyz",
                        _ => "",
                    };
                    text.push_str(&format!(", hook_p{slot}{lanes}"));
                }
            }
        }
        text.push(')');
        Some(text)
    }

    /// The material's parameters, in the order of their slots.
    pub fn params(&self) -> &[HookParam] {
        &self.params
    }

    /// The parameter `name`.
    pub fn param(&self, name: &str) -> Option<&HookParam> {
        self.params.iter().find(|p| &*p.name == name)
    }

    /// What identifies what they compute: hooks of equal keys print and run
    /// alike.
    pub fn key(&self) -> u64 {
        self.key
    }

    /// The functions the hooks reach, in the scene programs' language: each
    /// `hook_f{index}` (see [`call`](Self::call)).
    pub fn scene_source(&self) -> &str {
        &self.scene
    }

    /// The hooks as the CPU raster runs them.
    pub fn cpu(&self) -> &'static dyn viso_gpu_abi::scene::SurfaceHooks {
        self.cpu
    }
}

/// How many floats a parameter of `ty` takes; `None` for a type that is not
/// one.
fn float_lanes(ty: Ty) -> Option<u8> {
    match ty {
        Ty::Color => Some(4),
        Ty::Scalar(Scalar::F32) => Some(1),
        Ty::Vector(Scalar::F32, n) => Some(n),
        _ => None,
    }
}

/// The 64-bit FNV-1a hash of `bytes`.
fn fnv(bytes: &[u8]) -> u64 {
    fnv_more(0xcbf2_9ce4_8422_2325, bytes)
}

fn fnv_more(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The hooks the CPU raster runs for `key`, made once.
fn cpu_surface(
    key: u64,
    program: &Program,
    entries: &[Option<(u32, Vec<Extra>)>; 5],
) -> &'static CpuSurface {
    static MADE: OnceLock<Mutex<Vec<(u64, &'static CpuSurface)>>> = OnceLock::new();
    let mut made = MADE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, s)) = made.iter().find(|(k, _)| *k == key) {
        return s;
    }
    let surface: &'static CpuSurface = Box::leak(Box::new(CpuSurface {
        functions: CpuFunctions::new(program),
        entries: entries.clone(),
        uniforms: program
            .uniforms
            .iter()
            .map(|u| Value::zero(program, u.ty))
            .collect(),
    }));
    made.push((key, surface));
    surface
}

/// A program's hooks run by the interpreter.
#[derive(Debug)]
struct CpuSurface {
    functions: CpuFunctions,
    entries: [Option<(u32, Vec<Extra>)>; 5],
    /// Every uniform's zero: no hook reads one but through its parameters.
    uniforms: Vec<Value>,
}

/// The most arguments a hook takes: four fixed, each parameter and the
/// clock.
const MOST_ARGS: usize = 4 + HOOK_PARAMS + 1;

impl CpuSurface {
    /// `hook` on what it sees at `at` and `value`, its value's bits; `None`
    /// where it lacks it.
    fn run(&self, hook: Hook, at: &HookPoint, value: Option<&[f32]>) -> Option<[u32; 4]> {
        let (index, extras) = self.entries[hook as usize].as_ref()?;
        let mut args = [const { Value::Lanes(1, [Lane::F32(0.0); 4]) }; MOST_ARGS];
        let mut n = 0;
        let mut push = |v: Value| {
            if let Some(a) = args.get_mut(n) {
                *a = v;
                n += 1;
            }
        };
        push(Value::floats(&at.world));
        if hook != Hook::Clip {
            push(Value::floats(&at.normal));
        }
        push(Value::floats(&at.uv));
        if let Some(v) = value {
            push(Value::floats(v));
        }
        for extra in extras {
            push(match *extra {
                Extra::Time => Value::f32(at.time),
                Extra::Param(slot, ty) => {
                    let lanes = usize::from(float_lanes(ty).unwrap_or(4));
                    Value::floats(&at.params[usize::from(slot)][..lanes])
                }
            });
        }
        Some(
            self.functions
                .call(*index as usize, &self.uniforms, &args[..n]),
        )
    }
}

fn floats<const N: usize>(bits: [u32; 4]) -> [f32; N] {
    core::array::from_fn(|i| f32::from_bits(bits[i]))
}

impl viso_gpu_abi::scene::SurfaceHooks for CpuSurface {
    fn albedo(&self, at: &HookPoint, base: [f32; 4]) -> [f32; 4] {
        self.run(Hook::Albedo, at, Some(&base)).map_or(base, floats)
    }

    fn clip(&self, at: &HookPoint) -> bool {
        self.run(Hook::Clip, at, None).is_some_and(|b| b[0] != 0)
    }

    fn normal(&self, at: &HookPoint) -> [f32; 3] {
        self.run(Hook::Normal, at, None).map_or(at.normal, floats)
    }

    fn surface(&self, at: &HookPoint, rm: [f32; 2]) -> [f32; 2] {
        self.run(Hook::Surface, at, Some(&rm)).map_or(rm, floats)
    }

    fn emission(&self, at: &HookPoint, emissive: [f32; 3]) -> [f32; 3] {
        self.run(Hook::Emission, at, Some(&emissive))
            .map_or(emissive, floats)
    }
}

/// Prints a program's functions in the scene programs' language.
struct Printer<'p> {
    program: &'p Program,
    out: String,
    depth: usize,
    /// Loops so far, each its own counter.
    guards: u32,
    errors: &'p mut Vec<Diagnostic>,
    /// The function being printed, what an error points at.
    span: Span,
}

impl Printer<'_> {
    fn error(&mut self, code: &'static str, message: impl Into<String>) {
        self.errors
            .push(Diagnostic::error(code, self.span.range(), message));
    }

    fn line(&mut self, text: &str) {
        for _ in 0..self.depth {
            self.out.push_str("    ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn ty(&mut self, ty: Ty) -> &'static str {
        let name = match ty {
            Ty::Color => Some("float4"),
            Ty::Scalar(s) => Some(match s {
                Scalar::Bool => "bool",
                Scalar::I32 => "int",
                Scalar::U32 => "uint",
                Scalar::F32 => "float",
            }),
            Ty::Vector(s, n) => match (s, n) {
                (Scalar::F32, 2) => Some("float2"),
                (Scalar::F32, 3) => Some("float3"),
                (Scalar::F32, 4) => Some("float4"),
                (Scalar::I32, 2) => Some("int2"),
                (Scalar::I32, 3) => Some("int3"),
                (Scalar::I32, 4) => Some("int4"),
                (Scalar::U32, 2) => Some("uint2"),
                (Scalar::U32, 3) => Some("uint3"),
                (Scalar::U32, 4) => Some("uint4"),
                _ => None,
            },
            _ => None,
        };
        name.unwrap_or_else(|| {
            let spelled = self.program.spell(ty);
            self.error(
                SUBSET,
                format!("a hook's values are scalars, vectors and colors, not `{spelled}`"),
            );
            "float"
        })
    }

    /// The zero of `ty`.
    fn zero(&mut self, ty: Ty) -> String {
        match ty {
            Ty::Scalar(Scalar::Bool) => "(1.0 < 0.0)".to_owned(),
            Ty::Scalar(Scalar::I32) => "int(0)".to_owned(),
            Ty::Scalar(Scalar::U32) => "0u".to_owned(),
            Ty::Scalar(Scalar::F32) => "0.0".to_owned(),
            Ty::Vector(Scalar::I32, _) => format!("{}(int(0))", self.ty(ty)),
            Ty::Vector(Scalar::U32, _) => format!("{}(0u)", self.ty(ty)),
            _ => format!("{}(0.0)", self.ty(ty)),
        }
    }

    fn function(&mut self, index: usize, f: &Function) {
        self.span = f.span;
        let ret = self.ty(f.ret);
        let mut params: Vec<String> = Vec::new();
        for (k, local) in f.locals[..f.params as usize].iter().enumerate() {
            let ty = self.ty(local.ty);
            params.push(format!("{ty} l{k}"));
        }
        self.line(&format!(
            "static inline {ret} hook_f{index}({}) {{",
            params.join(", ")
        ));
        self.depth += 1;
        self.block(&f.body, f);
        if !matches!(f.body.0.last(), Some(Stmt::Return(_))) {
            let zero = self.zero(f.ret);
            self.line(&format!("return {zero};"));
        }
        self.depth -= 1;
        self.line("}");
        self.out.push('\n');
    }

    fn block(&mut self, block: &Block, f: &Function) {
        for stmt in &block.0 {
            self.stmt(stmt, f);
        }
    }

    fn nested(&mut self, block: &Block, f: &Function) {
        self.depth += 1;
        self.block(block, f);
        self.depth -= 1;
    }

    fn stmt(&mut self, stmt: &Stmt, f: &Function) {
        match stmt {
            Stmt::Let(l, e) => {
                let ty = self.ty(f.locals[*l as usize].ty);
                let value = self.expr(e);
                self.line(&format!("{ty} l{l} = {value};"));
            }
            Stmt::Declare(l) => {
                let local_ty = f.locals[*l as usize].ty;
                let ty = self.ty(local_ty);
                let zero = self.zero(local_ty);
                self.line(&format!("{ty} l{l} = {zero};"));
            }
            Stmt::Assign(place, e) => {
                let target = self.place(place, f);
                let value = self.expr(e);
                self.line(&format!("{target} = {value};"));
            }
            Stmt::If(c, a, b) => {
                let c = self.expr(c);
                self.line(&format!("if ({c}) {{"));
                self.nested(a, f);
                if b.0.is_empty() {
                    self.line("}");
                } else {
                    self.line("} else {");
                    self.nested(b, f);
                    self.line("}");
                }
            }
            Stmt::For(l) => self.for_loop(l, f),
            Stmt::Break | Stmt::Continue => {
                self.error(
                    SUBSET,
                    "a hook's loops run their whole range: no `break` or `continue`",
                );
            }
            Stmt::Return(Some(e)) => {
                let value = self.expr(e);
                self.line(&format!("return {value};"));
            }
            Stmt::Return(None) => self.error(SUBSET, "a hook's functions return a value"),
            Stmt::Discard => {
                self.error(
                    SUBSET,
                    "a hook may not discard: `clip` cuts a fragment away",
                );
            }
        }
    }

    /// A loop: its iterations counted up to its bound, its counter built
    /// from the count, the body skipped past a guarded range's end (no
    /// `break` leaves one early, so the rest would skip too).
    fn for_loop(&mut self, l: &Loop, f: &Function) {
        let local = f.locals[l.var as usize].ty;
        let ty = self.ty(local);
        let start = self.expr(&l.start);
        let (v, g, max) = (l.var, self.guards, l.max);
        self.guards += 1;
        self.line(&format!("for (uint g{g} = 0u; g{g} < {max}u; ++g{g}) {{"));
        self.depth += 1;
        self.line(&format!("{ty} l{v} = {start} + {ty}(g{g});"));
        if l.guarded {
            let end = self.expr(&l.end);
            let cmp = if l.inclusive { "<=" } else { "<" };
            self.line(&format!("if (l{v} {cmp} {end}) {{"));
            self.nested(&l.body, f);
            self.line("}");
        } else {
            self.block(&l.body, f);
        }
        self.depth -= 1;
        self.line("}");
    }

    fn place(&mut self, place: &Place, f: &Function) -> String {
        let Root::Local(l) = place.root else {
            self.error(SUBSET, "a hook writes only its own locals");
            return "l0".to_owned();
        };
        match (f.locals[l as usize].ty, place.path.as_slice()) {
            (_, []) => format!("l{l}"),
            (Ty::Vector(..) | Ty::Color, &[lane]) if lane < 4 => {
                format!("l{l}.{}", LANES[lane as usize])
            }
            _ => {
                self.error(SUBSET, "a hook writes a local or a lane of one");
                format!("l{l}")
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Bool(b) => if *b { "(0.0 < 1.0)" } else { "(1.0 < 0.0)" }.to_owned(),
            ExprKind::I32(v) => {
                if *v < 0 {
                    format!("(-int({}))", v.unsigned_abs())
                } else {
                    format!("int({v})")
                }
            }
            ExprKind::U32(v) => format!("{v}u"),
            ExprKind::F32(v) => self.float(*v),
            ExprKind::Local(l) => format!("l{l}"),
            ExprKind::Uniform(k) => {
                let name = self.program.uniforms[*k as usize].name.clone();
                self.error(
                    SUBSET,
                    format!("a hook reads `{name}` as its parameter, by that name"),
                );
                "0.0".to_owned()
            }
            ExprKind::Instance(_) | ExprKind::Varying(_) => {
                self.error(
                    SUBSET,
                    "a hook reads only its parameters, the material's and the clock",
                );
                "0.0".to_owned()
            }
            ExprKind::Texture(_) | ExprKind::Sampler(_) => {
                self.error(SUBSET, "a hook may not sample");
                "0.0".to_owned()
            }
            ExprKind::Unary(op, a) => {
                let symbol = match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                    UnaryOp::BitNot => "~",
                };
                format!("({symbol}{})", self.expr(a))
            }
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, e.ty),
            ExprKind::Construct(parts) => {
                let ty = self.ty(e.ty);
                let texts: Vec<String> = parts.iter().map(|p| self.expr(p)).collect();
                format!("{ty}({})", texts.join(", "))
            }
            ExprKind::Swizzle(base, lanes) => {
                let n = match e.ty {
                    Ty::Color => 4,
                    ty => ty.lanes().map_or(1, |(_, n)| n),
                };
                let letters: String = lanes[..usize::from(n)]
                    .iter()
                    .map(|&l| LANES[usize::from(l)])
                    .collect();
                format!("{}.{letters}", self.expr(base))
            }
            ExprKind::Member(..) => {
                self.error(SUBSET, "a hook's values are scalars, vectors and colors");
                "0.0".to_owned()
            }
            ExprKind::Index(base, index) => {
                let n = match base.ty {
                    Ty::Vector(_, n) => n,
                    Ty::Color => 4,
                    _ => {
                        self.error(SUBSET, "a hook indexes only a vector's lanes");
                        return "0.0".to_owned();
                    }
                };
                let v = self.expr(base);
                let at = self.expr(index);
                let at = if index.ty == Ty::U32 {
                    at
                } else {
                    format!("uint({at})")
                };
                // Clamped to the last lane.
                let mut text = format!("{v}.{}", LANES[usize::from(n) - 1]);
                for lane in (0..usize::from(n) - 1).rev() {
                    text = format!("({at} == {lane}u ? {v}.{} : {text})", LANES[lane]);
                }
                text
            }
            ExprKind::Call(callee, args) => {
                let texts: Vec<String> = args.iter().map(|a| self.expr(a)).collect();
                format!("hook_f{callee}({})", texts.join(", "))
            }
            ExprKind::Intrinsic(i, args) => self.intrinsic(*i, args, e.ty),
            ExprKind::Convert(a) => {
                let ty = self.ty(e.ty);
                format!("{ty}({})", self.expr(a))
            }
        }
    }

    fn float(&mut self, v: f32) -> String {
        if !v.is_finite() {
            self.error(SUBSET, "a hook's numbers are finite");
            return "0.0".to_owned();
        }
        let text = format!("{:?}", v.abs());
        if v.is_sign_negative() && v != 0.0 {
            format!("(-{text})")
        } else {
            text
        }
    }

    /// `e` spread over `ty`'s lanes, when it is a scalar beside a vector.
    fn splat(&mut self, e: &Expr, ty: Ty) -> String {
        let text = self.expr(e);
        if e.ty != ty && matches!(e.ty, Ty::Scalar(_)) && !matches!(ty, Ty::Scalar(_)) {
            format!("{}({text})", self.ty(ty))
        } else {
            text
        }
    }

    fn binary(&mut self, op: BinaryOp, a: &Expr, b: &Expr, ty: Ty) -> String {
        match op {
            // Float `%` truncates: `a - b * trunc(a / b)`.
            BinaryOp::Rem if ty.is_float() => {
                let (a, b) = (self.splat(a, ty), self.splat(b, ty));
                format!("({a} - {b} * (sign({a} / {b}) * floor(abs({a} / {b}))))")
            }
            // The shift amount is taken modulo the lane width.
            BinaryOp::Shl | BinaryOp::Shr => {
                let mask = match b.ty.lanes() {
                    Some((Scalar::U32, 1)) => "31u".to_owned(),
                    Some((_, 1)) => "int(31)".to_owned(),
                    Some((Scalar::U32, _)) => format!("{}(31u)", self.ty(b.ty)),
                    _ => format!("{}(int(31))", self.ty(b.ty)),
                };
                let (a, b) = (self.expr(a), self.expr(b));
                format!("({a} {} ({b} & {mask}))", op.symbol())
            }
            _ => {
                let (a, b) = (self.expr(a), self.expr(b));
                format!("({a} {} {b})", op.symbol())
            }
        }
    }

    fn intrinsic(&mut self, i: Intrinsic, args: &[Expr], ty: Ty) -> String {
        use Intrinsic as I;
        let call = |name: &str, parts: Vec<String>| format!("{name}({})", parts.join(", "));
        let a = |p: &mut Self, k: usize| p.expr(&args[k]);
        match i {
            I::Abs if ty.scalar() == Some(Scalar::U32) => a(self, 0),
            I::Abs => call("abs", vec![a(self, 0)]),
            I::Sign => call("sign", vec![a(self, 0)]),
            I::Floor => call("floor", vec![a(self, 0)]),
            I::Ceil => call("ceil", vec![a(self, 0)]),
            I::Trunc => {
                let x = a(self, 0);
                format!("(sign({x}) * floor(abs({x})))")
            }
            I::Fract => call("fract", vec![a(self, 0)]),
            I::Sqrt => call("sqrt", vec![a(self, 0)]),
            I::InverseSqrt => call("rsqrt", vec![a(self, 0)]),
            I::Exp => call("exp", vec![a(self, 0)]),
            I::Exp2 => call("exp2", vec![a(self, 0)]),
            I::Log => format!("(log2({}) * 0.6931472)", a(self, 0)),
            I::Log2 => call("log2", vec![a(self, 0)]),
            I::Sin => call("sin", vec![a(self, 0)]),
            I::Cos => call("cos", vec![a(self, 0)]),
            I::Tan => call("tan", vec![a(self, 0)]),
            I::Acos => call("acos", vec![a(self, 0)]),
            I::Asin => {
                let x = a(self, 0);
                let one = if matches!(ty, Ty::Scalar(_)) {
                    "1.0".to_owned()
                } else {
                    format!("{}(1.0)", self.ty(ty))
                };
                format!("atan2({x}, sqrt(max({one} - {x} * {x}, 0.0)))")
            }
            I::Atan => {
                let x = a(self, 0);
                let one = if matches!(ty, Ty::Scalar(_)) {
                    "1.0".to_owned()
                } else {
                    format!("{}(1.0)", self.ty(ty))
                };
                format!("atan2({x}, {one})")
            }
            I::Sinh => {
                let x = a(self, 0);
                format!("((exp({x}) - exp(-{x})) * 0.5)")
            }
            I::Cosh => {
                let x = a(self, 0);
                format!("((exp({x}) + exp(-{x})) * 0.5)")
            }
            I::Tanh => {
                let x = a(self, 0);
                format!("(1.0 - 2.0 / (exp(2.0 * {x}) + 1.0))")
            }
            I::Radians => format!("({} * 0.017453292)", a(self, 0)),
            I::Degrees => format!("({} * 57.29578)", a(self, 0)),
            I::Atan2 => {
                let (y, x) = (self.splat(&args[0], ty), self.splat(&args[1], ty));
                call("atan2", vec![y, x])
            }
            I::Pow => {
                let (x, y) = (self.splat(&args[0], ty), self.splat(&args[1], ty));
                call("pow", vec![x, y])
            }
            I::Step => {
                let (edge, x) = (self.splat(&args[0], ty), self.splat(&args[1], ty));
                call("step", vec![edge, x])
            }
            I::Min | I::Max => {
                let (x, y) = (self.splat(&args[0], ty), self.splat(&args[1], ty));
                call(if i == I::Min { "min" } else { "max" }, vec![x, y])
            }
            I::Clamp => {
                let parts = (0..3).map(|k| self.splat(&args[k], ty)).collect();
                call("clamp", parts)
            }
            I::Mix => {
                let parts = (0..3).map(|k| self.splat(&args[k], ty)).collect();
                call("mix", parts)
            }
            I::Smoothstep => {
                let parts = (0..3).map(|k| self.splat(&args[k], ty)).collect();
                call("smoothstep", parts)
            }
            I::Length => call("length", vec![a(self, 0)]),
            I::Distance => format!("length({} - {})", a(self, 0), a(self, 1)),
            I::Dot => call("dot", vec![a(self, 0), a(self, 1)]),
            I::Normalize => call("normalize", vec![a(self, 0)]),
            I::Cross => call("cross", vec![a(self, 0), a(self, 1)]),
            I::ToVec4 => a(self, 0),
            I::Round
            | I::Transpose
            | I::Dpdx
            | I::Dpdy
            | I::Fwidth
            | I::Sample
            | I::SampleLevel
            | I::QuadVertex
            | I::ToClip
            | I::RoundedRectSdf => {
                self.error(SUBSET, format!("a hook may not call `{}`", i.name()));
                "0.0".to_owned()
            }
        }
    }
}

const LANES: [char; 4] = ['x', 'y', 'z', 'w'];

#[cfg(test)]
mod tests;
