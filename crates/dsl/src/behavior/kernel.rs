//! Column kernels from closures: a closure passed where a native takes a
//! kernel ([`SchemaTy::Kernel`](viso_behavior::native::SchemaTy::Kernel)) is
//! compiled from its lowered body to the lane operations of a
//! [`Kernel`], or refused (`E2201`) with the instruction that has no lane
//! form.
//!
//! The body is evaluated symbolically: the parameter is the row (a record, or
//! a tuple of records), a field of one of its records loads the field's
//! lanes, numbers and `Bool`s are lanes, a vector is its `F32` lanes, and a
//! record or tuple built from lanes is its fields. The result's records are
//! stored field by field. Arithmetic, comparisons, casts, `!` and the
//! vectors' and `viso::math`'s pure functions (`sqrt`, `abs`, `floor`,
//! `round`, `min`, `max` and the transcendentals) have lane forms; an `if` or a
//! `&&`/`||` becomes a select of both arms, each computed on every row: an
//! operation of an arm that may fault takes its operands under the arm's
//! condition, harmless ones on the rows that do not take the arm, so only a
//! row that takes it faults, and only a row that takes it pays for its
//! instructions, one unit each as the bytecode's;
//! a call of a function lowered before the kernel is its body, inlined;
//! anything else (a closure call, a loop, a `match`, a list, a string, state,
//! a write, an event) has none.

use std::collections::HashMap;

use viso_behavior::kernel::{Bill, CaptureLane, Kernel, KernelOp, LaneTy, MathFn};
use viso_behavior::{Arith, ArithOp, Num as VmNum};

use super::ir::{BinaryOp, Const, FuncId, Inst, Num, Program, Reg, UnaryOp};
use crate::syntax::TextRange;

/// A field of a record a kernel reads or writes: its lanes and their type,
/// `None` for a type with no lane form.
pub(crate) type FieldShape = Option<(u8, LaneTy)>;

/// A closure to compile, as the call passing it found it.
#[derive(Debug, Clone)]
pub(crate) struct KernelRequest {
    /// The closure.
    pub func: FuncId,
    /// The closure's source.
    pub at: TextRange,
    /// The fields of each record of the row, in the row's order.
    pub inputs: Vec<Vec<FieldShape>>,
    /// Whether the row is a tuple of the records rather than one.
    pub row_tuple: bool,
    /// For each record of the result, its index among the row's.
    pub outputs: Vec<usize>,
    /// Whether the result is a tuple of the records rather than one.
    pub result_tuple: bool,
}

/// Why a closure has no kernel: where, and what.
#[derive(Debug, Clone)]
pub(crate) struct NoKernel {
    pub at: TextRange,
    pub reason: String,
}

/// A symbolic value.
#[derive(Debug, Clone)]
enum Sym {
    /// The row, a tuple of its records.
    Row,
    /// The row's record of this index.
    Record(u8),
    /// Lanes of one type: a scalar is one, a vector its components.
    Lanes(Vec<u16>, LaneTy),
    /// A constant not yet given a lane type.
    Const(Const),
    /// The closure's capture of this index, not yet read as lanes.
    Capture(u8),
    /// An aggregate built of these values: a record or a tuple.
    Agg(Vec<Sym>),
    /// `if` the `Bool` lane `cond` { the first } else { the second }, given
    /// lanes when used.
    Select(u16, Box<Sym>, Box<Sym>),
}

/// `if cond == when { a } else { b }`, aggregates field by field.
fn select(cond: u16, when: bool, a: Sym, b: Sym) -> Sym {
    let (t, f) = if when { (a, b) } else { (b, a) };
    match (t, f) {
        (Sym::Agg(x), Sym::Agg(y)) if x.len() == y.len() => Sym::Agg(
            x.into_iter()
                .zip(y)
                .map(|(x, y)| select(cond, true, x, y))
                .collect(),
        ),
        (x, y) => Sym::Select(cond, Box::new(x), Box::new(y)),
    }
}

struct Compiler<'p> {
    program: &'p Program,
    req: &'p KernelRequest,
    spans: &'p [TextRange],
    ops: Vec<KernelOp>,
    regs: u16,
    captures: Vec<CaptureLane>,
    /// The register each capture lane was read into, by slot.
    capture_regs: Vec<u16>,
    /// The register each loaded (record, field, lane) is in.
    loads: HashMap<(u8, u8, u8), u16>,
    /// The instruction being compiled, for a refusal's span.
    pc: usize,
    /// How many calls deep the instructions being compiled are inlined.
    depth: u8,
    /// The `Bool` lane true on the rows that take the arm being compiled,
    /// when it may fault; `None` outside such an arm.
    guard: Option<u16>,
    /// The `Bool` lane true on the rows that take the arm being compiled;
    /// `None` outside every arm.
    arm: Option<u16>,
    /// The instructions each arm runs, by its lane: what a row taking it
    /// pays.
    bill: Vec<(Option<u16>, u32)>,
}

/// How deep calls inline.
const MAX_DEPTH: u8 = 8;

type Step<T> = Result<T, NoKernel>;

/// Compiles the closure `req` names.
pub(crate) fn compile(program: &Program, req: &KernelRequest) -> Result<Kernel, NoKernel> {
    let function = &program.functions[req.func.0 as usize];
    let refuse = |reason: &str| NoKernel {
        at: req.at,
        reason: reason.into(),
    };
    let Ok(body) = &function.body else {
        return Err(refuse("its body is not lowered"));
    };
    if function.params != 1 {
        return Err(refuse("it takes one row"));
    }
    if req.inputs.len() > 255 || function.captures.len() > 255 {
        return Err(refuse("it reads too many records or captures"));
    }
    let mut c = Compiler {
        program,
        req,
        spans: &body.spans,
        ops: Vec::new(),
        regs: 0,
        captures: Vec::new(),
        capture_regs: Vec::new(),
        loads: HashMap::new(),
        pc: 0,
        depth: 0,
        guard: None,
        arm: None,
        bill: Vec::new(),
    };
    let mut env: HashMap<Reg, Sym> = HashMap::new();
    env.insert(
        Reg(0),
        if req.row_tuple {
            Sym::Row
        } else {
            Sym::Record(0)
        },
    );
    for (i, &r) in function.captures.iter().enumerate() {
        env.insert(r, Sym::Capture(i as u8));
    }
    let result = c.block(&body.insts, 0, body.insts.len(), &mut env, true)?;
    let Some(result) = result else {
        return Err(refuse("it returns no value"));
    };
    c.pc = body.insts.len().saturating_sub(1);
    c.store_result(result)?;
    if c.ops.len() > u16::MAX as usize {
        return Err(refuse("it is too long"));
    }
    let base = c.bill.iter().find(|b| b.0.is_none()).map_or(0, |b| b.1);
    let arms = c
        .bill
        .iter()
        .filter_map(|&(lane, units)| Some((lane?, units)))
        .collect();
    Ok(Kernel {
        chunk: req.func.0,
        inputs: req.inputs.len() as u8,
        outputs: req.outputs.len() as u8,
        captures: c.captures.into(),
        regs: c.regs,
        ops: c.ops.into(),
        bill: Bill { base, arms },
    })
}

/// A dsl number type as the VM's.
fn vm_num(num: Num) -> VmNum {
    match num {
        Num::I8 => VmNum::I8,
        Num::I16 => VmNum::I16,
        Num::I32 => VmNum::I32,
        Num::I64 => VmNum::I64,
        Num::U8 => VmNum::U8,
        Num::U16 => VmNum::U16,
        Num::U32 => VmNum::U32,
        Num::U64 => VmNum::U64,
        Num::F32 => VmNum::F32,
        Num::F64 => VmNum::F64,
    }
}

fn lane_of(num: Num) -> LaneTy {
    match num {
        Num::F32 => LaneTy::F32,
        Num::F64 => LaneTy::F64,
        _ => LaneTy::Int,
    }
}

/// Whether an operator at `num` may fault: checked integer arithmetic.
fn faults(op: &BinaryOp) -> bool {
    match op {
        BinaryOp::Add(n)
        | BinaryOp::Sub(n)
        | BinaryOp::Mul(n)
        | BinaryOp::Div(n)
        | BinaryOp::Rem(n)
        | BinaryOp::Shl(n)
        | BinaryOp::Shr(n) => !n.is_float(),
        _ => false,
    }
}

impl Compiler<'_> {
    fn refuse<T>(&self, reason: impl Into<String>) -> Step<T> {
        Err(NoKernel {
            at: self.spans.get(self.pc).copied().unwrap_or(self.req.at),
            reason: reason.into(),
        })
    }

    fn reg(&mut self) -> u16 {
        let r = self.regs;
        self.regs += 1;
        r
    }

    fn op(&mut self, op: impl FnOnce(u16) -> KernelOp) -> u16 {
        let dst = self.reg();
        self.ops.push(op(dst));
        dst
    }

    /// Bills `units` to the rows that take the arm being compiled.
    fn bill(&mut self, units: u32) {
        let arm = self.arm;
        match self.bill.iter_mut().find(|b| b.0 == arm) {
            Some(b) => b.1 += units,
            None => self.bill.push((arm, units)),
        }
    }

    /// The lane true where the `Bool` lane `c` is `when`, inside the arm
    /// `outer`'s lane: an arm's.
    fn arm_lane(&mut self, c: u16, when: bool, outer: Option<u16>) -> u16 {
        let here = match when {
            true => c,
            false => self.op(|dst| KernelOp::Not { dst, src: c }),
        };
        match outer {
            // `outer && here`.
            Some(o) => self.op(|dst| KernelOp::Select {
                dst,
                cond: o,
                a: here,
                b: o,
            }),
            None => here,
        }
    }

    /// Runs `insts[from..to]`; `top` when it is the body, which ends in a
    /// return. The value returned, if it returns.
    fn block(
        &mut self,
        insts: &[Inst],
        from: usize,
        to: usize,
        env: &mut HashMap<Reg, Sym>,
        top: bool,
    ) -> Step<Option<Sym>> {
        let mut pc = from;
        while pc < to {
            self.pc = pc;
            // The bytecode spends a unit an instruction run.
            self.bill(1);
            match &insts[pc] {
                Inst::Return { src } => {
                    if !top {
                        return self.refuse("it returns from inside a branch");
                    }
                    return Ok(Some(self.get(env, *src)?));
                }
                Inst::JumpIf { cond, when, target } => {
                    let target = *target as usize;
                    if target <= pc || target > to {
                        return self.refuse("it loops");
                    }
                    pc = self.diamond(insts, pc, *cond, *when, target, to, env)?;
                    continue;
                }
                Inst::Jump { .. } => return self.refuse("it jumps"),
                inst => self.inst(inst, env)?,
            }
            pc += 1;
        }
        Ok(None)
    }

    /// An `if` at `pc`: the arm falling through runs when `cond` is not
    /// `when`, the one at `target` when it is; both run, and the registers
    /// they set differently are selected. The instruction after the join.
    #[allow(clippy::too_many_arguments)]
    fn diamond(
        &mut self,
        insts: &[Inst],
        pc: usize,
        cond: Reg,
        when: bool,
        target: usize,
        to: usize,
        env: &mut HashMap<Reg, Sym>,
    ) -> Step<usize> {
        // With an else: the fallthrough arm ends in a jump past it.
        let (fall_end, join) = match insts.get(target - 1) {
            Some(Inst::Jump { target: end })
                if target - 1 > pc && (*end as usize) >= target && (*end as usize) <= to =>
            {
                (target - 1, *end as usize)
            }
            _ => (target, target),
        };
        let c = self.lanes(env, cond, LaneTy::Bool, 1)?[0];
        let outer = self.guard;
        let outer_arm = self.arm;
        // The fallthrough arm runs where `cond != when`, with the jump past
        // the other arm when there is one.
        let mut fall = env.clone();
        self.guard = self.arm_guard(&insts[pc + 1..fall_end], c, !when, outer);
        if fall_end > pc + 1 || join > target {
            self.arm = Some(self.arm_lane(c, !when, outer_arm));
            self.block(insts, pc + 1, fall_end, &mut fall, false)?;
            if join > target {
                self.bill(1);
            }
        }
        let mut jumped = env.clone();
        self.guard = self.arm_guard(&insts[target..join], c, when, outer);
        if join > target {
            self.arm = Some(self.arm_lane(c, when, outer_arm));
            self.block(insts, target, join, &mut jumped, false)?;
        }
        self.guard = outer;
        self.arm = outer_arm;
        // Where `cond == when`, the jumped-to arm's values.
        let (yes, no) = (jumped, fall);
        let mut keys: Vec<Reg> = yes.keys().chain(no.keys()).copied().collect();
        keys.sort();
        keys.dedup();
        for r in keys {
            match (yes.get(&r), no.get(&r)) {
                (Some(a), Some(b)) if same(a, b) => {
                    env.insert(r, a.clone());
                }
                (Some(a), Some(b)) => {
                    let merged = select(c, when, a.clone(), b.clone());
                    env.insert(r, merged);
                }
                // Set in one arm only: a temporary of that arm.
                _ => {
                    env.remove(&r);
                }
            }
        }
        self.pc = join;
        Ok(join)
    }

    /// The guard of an arm of `arm`'s instructions that runs where the `Bool`
    /// lane `c` is `when`, inside the arm `outer` guards: a lane true where
    /// both hold, made only when the arm computes what may fault.
    fn arm_guard(&mut self, arm: &[Inst], c: u16, when: bool, outer: Option<u16>) -> Option<u16> {
        let faults = arm.iter().any(|inst| match inst {
            Inst::Binary { op, .. } => faults(op),
            Inst::Unary {
                op: UnaryOp::Neg(n),
                ..
            } => !n.is_float(),
            Inst::Call { func, .. } => calls_what_faults(self.program, *func, 0),
            _ => false,
        });
        if !faults {
            return outer;
        }
        let here = match when {
            true => c,
            false => self.op(|dst| KernelOp::Not { dst, src: c }),
        };
        Some(match outer {
            // `outer && here`.
            Some(o) => self.op(|dst| KernelOp::Select {
                dst,
                cond: o,
                a: here,
                b: o,
            }),
            None => here,
        })
    }

    /// `src` where the arm's guard holds, else `bits`: what an operation
    /// that may fault takes, so a row that does not take the arm computes
    /// something harmless.
    fn guarded(&mut self, src: u16, bits: u64) -> u16 {
        let Some(cond) = self.guard else {
            return src;
        };
        let safe = self.op(|dst| KernelOp::Const { dst, bits });
        self.op(|dst| KernelOp::Select {
            dst,
            cond,
            a: src,
            b: safe,
        })
    }

    /// The lane count and type of a value, if it has them.
    fn ty_of(&self, s: &Sym) -> Option<(usize, LaneTy)> {
        match s {
            Sym::Lanes(l, ty) => Some((l.len(), *ty)),
            Sym::Select(_, a, b) => self.ty_of(a).or_else(|| self.ty_of(b)),
            _ => None,
        }
    }

    fn get(&self, env: &HashMap<Reg, Sym>, r: Reg) -> Step<Sym> {
        match env.get(&r) {
            Some(s) => Ok(s.clone()),
            None => self.refuse("it reads a value no kernel computes"),
        }
    }

    /// `s` as `n` lanes of `ty`.
    fn as_lanes(&mut self, s: Sym, ty: LaneTy, n: usize) -> Step<Vec<u16>> {
        match s {
            Sym::Lanes(l, t) if t == ty && l.len() == n => Ok(l),
            Sym::Lanes(..) => self.refuse("it mixes lane types"),
            Sym::Select(cond, a, b) => {
                let a = self.as_lanes(*a, ty, n)?;
                let b = self.as_lanes(*b, ty, n)?;
                Ok(a.iter()
                    .zip(&b)
                    .map(|(&a, &b)| self.op(|dst| KernelOp::Select { dst, cond, a, b }))
                    .collect())
            }
            Sym::Const(c) if n == 1 => {
                let bits = match (&c, ty) {
                    (Const::Bool(b), LaneTy::Bool) => u64::from(*b),
                    (Const::Int(i), LaneTy::Int) => *i as i64 as u64,
                    (Const::Int(i), LaneTy::Bool) => u64::from(*i != 0),
                    (Const::Float(f), LaneTy::F32) => u64::from((*f as f32).to_bits()),
                    (Const::Float(f), LaneTy::F64) => f.to_bits(),
                    (Const::Tag(t), LaneTy::Int) => u64::from(*t),
                    _ => return self.refuse("it uses a constant of no lane type"),
                };
                Ok(vec![self.op(|dst| KernelOp::Const { dst, bits })])
            }
            Sym::Capture(k) => {
                let lanes = (0..n)
                    .map(|i| {
                        let lane = CaptureLane {
                            capture: k,
                            lane: (n > 1).then_some(i as u8),
                            ty,
                        };
                        match self.captures.iter().position(|c| *c == lane) {
                            // Read once: the register holding it.
                            Some(s) => self.capture_regs[s],
                            None => {
                                self.captures.push(lane);
                                let slot = (self.captures.len() - 1) as u8;
                                let r = self.op(|dst| KernelOp::Capture { dst, slot });
                                self.capture_regs.push(r);
                                r
                            }
                        }
                    })
                    .collect::<Vec<_>>();
                if self.captures.len() > 255 {
                    return self.refuse("it captures too many lanes");
                }
                Ok(lanes)
            }
            Sym::Agg(fields) if ty == LaneTy::F32 && fields.len() == n => {
                // A vector built field by field.
                let mut out = Vec::with_capacity(n);
                for f in fields {
                    out.extend(self.as_lanes(f, LaneTy::F32, 1)?);
                }
                Ok(out)
            }
            _ => self.refuse("it uses a value as lanes it does not have"),
        }
    }

    fn lanes(&mut self, env: &HashMap<Reg, Sym>, r: Reg, ty: LaneTy, n: usize) -> Step<Vec<u16>> {
        let s = self.get(env, r)?;
        self.as_lanes(s, ty, n)
    }

    /// Field `field` of the row's record `input`.
    fn load(&mut self, input: u8, field: u32) -> Step<Sym> {
        let shape = self.req.inputs[usize::from(input)]
            .get(field as usize)
            .copied()
            .flatten();
        let Some((n, ty)) = shape else {
            return self.refuse("it reads a field of a type a kernel cannot");
        };
        let field = field as u8;
        let lanes = (0..n)
            .map(|lane| match self.loads.get(&(input, field, lane)) {
                Some(&r) => r,
                None => {
                    let r = self.op(|dst| KernelOp::Load {
                        dst,
                        input,
                        field,
                        lane,
                        ty,
                    });
                    self.loads.insert((input, field, lane), r);
                    r
                }
            })
            .collect();
        Ok(Sym::Lanes(lanes, ty))
    }

    fn inst(&mut self, inst: &Inst, env: &mut HashMap<Reg, Sym>) -> Step<()> {
        match inst {
            Inst::Const { dst, value } => {
                env.insert(*dst, Sym::Const(value.clone()));
            }
            Inst::Move { dst, src } => {
                let s = self.get(env, *src)?;
                env.insert(*dst, s);
            }
            Inst::Field { dst, src, index } => {
                let s = match self.get(env, *src)? {
                    Sym::Row => {
                        if *index as usize >= self.req.inputs.len() {
                            return self.refuse("it reads past the row");
                        }
                        Sym::Record(*index as u8)
                    }
                    Sym::Record(i) => self.load(i, *index)?,
                    Sym::Agg(fields) => match fields.get(*index as usize) {
                        Some(f) => f.clone(),
                        None => return self.refuse("it reads past an aggregate"),
                    },
                    Sym::Lanes(l, ty) if l.len() > 1 => match l.get(*index as usize) {
                        Some(&r) => Sym::Lanes(vec![r], ty),
                        None => return self.refuse("it reads past a vector"),
                    },
                    _ => return self.refuse("it reads a field of a value that has none"),
                };
                env.insert(*dst, s);
            }
            Inst::Make {
                dst,
                tag: 0,
                fields,
            } => {
                let fields = fields
                    .iter()
                    .map(|r| self.get(env, *r))
                    .collect::<Step<Vec<_>>>()?;
                env.insert(*dst, Sym::Agg(fields));
            }
            Inst::Binary { dst, op, lhs, rhs } => {
                let s = self.binary(env, *op, *lhs, *rhs)?;
                env.insert(*dst, s);
            }
            Inst::Unary { dst, op, src } => {
                let s = match *op {
                    UnaryOp::Neg(num) => {
                        let mut src = self.lanes(env, *src, lane_of(num), 1)?[0];
                        if !num.is_float() {
                            src = self.guarded(src, 0);
                        }
                        let num = vm_num(num);
                        Sym::Lanes(
                            vec![self.op(|dst| KernelOp::Neg { dst, src, num })],
                            lane_of_vm(num),
                        )
                    }
                    UnaryOp::Not => {
                        let src = self.lanes(env, *src, LaneTy::Bool, 1)?[0];
                        Sym::Lanes(
                            vec![self.op(|dst| KernelOp::Not { dst, src })],
                            LaneTy::Bool,
                        )
                    }
                    UnaryOp::BitNot(num) => {
                        let src = self.lanes(env, *src, LaneTy::Int, 1)?[0];
                        let num = vm_num(num);
                        Sym::Lanes(
                            vec![self.op(|dst| KernelOp::BitNot { dst, src, num })],
                            LaneTy::Int,
                        )
                    }
                };
                env.insert(*dst, s);
            }
            Inst::Cast { dst, src, from, to } => {
                let src = self.lanes(env, *src, lane_of(*from), 1)?[0];
                let (from, to2) = (vm_num(*from), vm_num(*to));
                let r = self.op(|dst| KernelOp::Cast {
                    dst,
                    src,
                    from,
                    to: to2,
                });
                env.insert(*dst, Sym::Lanes(vec![r], lane_of(*to)));
            }
            Inst::Native { dst, import, args } => {
                let s = self.native(env, *import, args)?;
                env.insert(*dst, s);
            }
            Inst::Make { .. } => return self.refuse("it builds an enum value"),
            Inst::Call { dst, func, args } => {
                let s = self.call(env, *func, args)?;
                env.insert(*dst, s);
            }
            Inst::CallValue { .. } => return self.refuse("it calls a closure"),
            Inst::Closure { .. } => return self.refuse("it makes a closure"),
            Inst::List { .. }
            | Inst::Index { .. }
            | Inst::Len { .. }
            | Inst::Push { .. }
            | Inst::Insert { .. }
            | Inst::Remove { .. }
            | Inst::Truncate { .. } => return self.refuse("it uses a list"),
            Inst::Str { .. } | Inst::Display { .. } | Inst::Concat { .. } => {
                return self.refuse("it uses a string");
            }
            Inst::LoadState { .. }
            | Inst::StoreState { .. }
            | Inst::ReadState { .. }
            | Inst::TakeState { .. }
            | Inst::PutState { .. }
            | Inst::LoadInput { .. } => {
                return self.refuse("it reads or writes state");
            }
            Inst::Emit { .. } => return self.refuse("it emits an event"),
            Inst::Switch { .. } | Inst::Tag { .. } => return self.refuse("it matches"),
            _ => return self.refuse("it does what a column kernel cannot"),
        }
        Ok(())
    }

    /// A call of `func`: its body, inlined, on the arguments' values.
    fn call(&mut self, env: &HashMap<Reg, Sym>, func: FuncId, args: &[Reg]) -> Step<Sym> {
        let program = self.program;
        let callee = &program.functions[func.0 as usize];
        let body = match &callee.body {
            Ok(body) if callee.captures.is_empty() && callee.params as usize == args.len() => body,
            _ => return self.refuse(format!("it calls `{}`, not lowered before it", callee.name)),
        };
        if self.depth >= MAX_DEPTH {
            return self.refuse("it calls functions too deeply");
        }
        let mut inner = HashMap::with_capacity(args.len());
        for (i, &a) in args.iter().enumerate() {
            inner.insert(Reg(i as u32), self.get(env, a)?);
        }
        let (spans, pc) = (self.spans, self.pc);
        self.spans = &body.spans;
        self.depth += 1;
        let value = self.block(&body.insts, 0, body.insts.len(), &mut inner, true)?;
        self.depth -= 1;
        self.spans = spans;
        self.pc = pc;
        match value {
            Some(value) => Ok(value),
            None => self.refuse(format!("it calls `{}`, which returns nothing", callee.name)),
        }
    }

    fn binary(&mut self, env: &HashMap<Reg, Sym>, op: BinaryOp, lhs: Reg, rhs: Reg) -> Step<Sym> {
        let arith = |op: Arith, num: Num| (ArithOp::new(op, vm_num(num)), lane_of(num), false);
        let (aop, ty, swap) = match op {
            BinaryOp::Add(n) => arith(Arith::Add, n),
            BinaryOp::Sub(n) => arith(Arith::Sub, n),
            BinaryOp::Mul(n) => arith(Arith::Mul, n),
            BinaryOp::Div(n) => arith(Arith::Div, n),
            BinaryOp::Rem(n) => arith(Arith::Rem, n),
            BinaryOp::BitAnd(n) => arith(Arith::And, n),
            BinaryOp::BitOr(n) => arith(Arith::Or, n),
            BinaryOp::BitXor(n) => arith(Arith::Xor, n),
            BinaryOp::Shl(n) => arith(Arith::Shl, n),
            BinaryOp::Shr(n) => arith(Arith::Shr, n),
            BinaryOp::Lt(n) => arith(Arith::Lt, n),
            BinaryOp::Le(n) => arith(Arith::Le, n),
            BinaryOp::Gt(n) => (ArithOp::new(Arith::Lt, vm_num(n)), lane_of(n), true),
            BinaryOp::Ge(n) => (ArithOp::new(Arith::Le, vm_num(n)), lane_of(n), true),
            BinaryOp::Eq | BinaryOp::Ne => {
                let (a, b) = (self.get(env, lhs)?, self.get(env, rhs)?);
                let Some((1, ty)) = self.ty_of(&a).or_else(|| self.ty_of(&b)) else {
                    return self.refuse("it compares values that are not one lane each");
                };
                let a = self.as_lanes(a, ty, 1)?[0];
                let b = self.as_lanes(b, ty, 1)?[0];
                let ne = op == BinaryOp::Ne;
                let r = self.op(|dst| KernelOp::Eq { dst, a, b, ty, ne });
                return Ok(Sym::Lanes(vec![r], LaneTy::Bool));
            }
            BinaryOp::Concat => return self.refuse("it uses a string"),
        };
        // `&`, `|` and `^` of `Bool`s are at `u64`.
        let operand_ty = match (aop.op(), self.get(env, lhs)?) {
            (Arith::And | Arith::Or | Arith::Xor, Sym::Lanes(_, LaneTy::Bool)) => LaneTy::Bool,
            _ => ty,
        };
        let mut a = self.lanes(env, lhs, operand_ty, 1)?[0];
        let mut b = self.lanes(env, rhs, operand_ty, 1)?[0];
        if swap {
            core::mem::swap(&mut a, &mut b);
        }
        if faults(&op) {
            // `0 op 0`, or `0 / 1`, faults in no row.
            let one = matches!(op, BinaryOp::Div(_) | BinaryOp::Rem(_));
            a = self.guarded(a, 0);
            b = self.guarded(b, u64::from(one));
        }
        let out = match aop.op() {
            Arith::Lt | Arith::Le => LaneTy::Bool,
            _ => operand_ty,
        };
        let r = self.op(|dst| KernelOp::Arith { dst, op: aop, a, b });
        Ok(Sym::Lanes(vec![r], out))
    }

    fn f32_op(&mut self, op: Arith, a: u16, b: u16) -> u16 {
        let op = ArithOp::new(op, VmNum::F32);
        self.op(|dst| KernelOp::Arith { dst, op, a, b })
    }

    /// A call of a pure native with a lane form.
    fn native(&mut self, env: &HashMap<Reg, Sym>, import: u32, args: &[Reg]) -> Step<Sym> {
        let path = &*self.program.natives[import as usize].path;
        let (ty, name) = path.rsplit_once("::").unwrap_or(("", path));
        let width = match ty {
            "viso::math::Vec2F32" => 2,
            "viso::math::Vec3F32" => 3,
            "viso::math::Vec4F32" => 4,
            "viso::math" => 0,
            _ => return self.refuse(format!("it calls `{path}`, which has no lane form")),
        };
        let f32s = |c: &mut Self, r: Reg, n: usize| c.lanes(env, r, LaneTy::F32, n);
        if width == 0 {
            let f = match name {
                "sqrt" => MathFn::SqrtF64,
                "abs" => MathFn::AbsF64,
                "floor" => MathFn::FloorF64,
                "round" => MathFn::RoundF64,
                "min" => MathFn::MinF64,
                "max" => MathFn::MaxF64,
                "sin" => MathFn::SinF64,
                "cos" => MathFn::CosF64,
                "tan" => MathFn::TanF64,
                "atan" => MathFn::AtanF64,
                "atan2" => MathFn::Atan2F64,
                "exp" => MathFn::ExpF64,
                "log" => MathFn::LogF64,
                "pow" => MathFn::PowF64,
                "hypot" => MathFn::HypotF64,
                _ => return self.refuse(format!("it calls `{path}`, which has no lane form")),
            };
            let a = self.lanes(env, args[0], LaneTy::F64, 1)?[0];
            let b = match f.binary() {
                true => self.lanes(env, args[1], LaneTy::F64, 1)?[0],
                false => a,
            };
            let r = self.op(|dst| KernelOp::Math { dst, f, a, b });
            return Ok(Sym::Lanes(vec![r], LaneTy::F64));
        }
        let lanes = match name {
            "new" if args.len() == width => {
                let mut out = Vec::with_capacity(width);
                for &a in args {
                    out.push(f32s(self, a, 1)?[0]);
                }
                out
            }
            "x" | "y" | "z" | "w" => {
                let v = f32s(self, args[0], width)?;
                let i = match name {
                    "x" => 0,
                    "y" => 1,
                    "z" => 2,
                    _ => 3,
                };
                match v.get(i) {
                    Some(&r) => vec![r],
                    None => return self.refuse("it reads a lane the vector lacks"),
                }
            }
            "add" | "sub" => {
                let op = if name == "add" {
                    Arith::Add
                } else {
                    Arith::Sub
                };
                let a = f32s(self, args[0], width)?;
                let b = f32s(self, args[1], width)?;
                a.iter()
                    .zip(&b)
                    .map(|(&a, &b)| self.f32_op(op, a, b))
                    .collect()
            }
            "scale" => {
                let a = f32s(self, args[0], width)?;
                let k = f32s(self, args[1], 1)?[0];
                a.iter().map(|&a| self.f32_op(Arith::Mul, a, k)).collect()
            }
            "dot" | "length" => {
                let a = f32s(self, args[0], width)?;
                let b = match name {
                    "dot" => f32s(self, args[1], width)?,
                    _ => a.clone(),
                };
                // Left to right, as the vector types sum.
                let mut sum = self.f32_op(Arith::Mul, a[0], b[0]);
                for i in 1..width {
                    let p = self.f32_op(Arith::Mul, a[i], b[i]);
                    sum = self.f32_op(Arith::Add, sum, p);
                }
                if name == "length" {
                    let a = sum;
                    sum = self.op(|dst| KernelOp::Math {
                        dst,
                        f: MathFn::SqrtF32,
                        a,
                        b: a,
                    });
                }
                vec![sum]
            }
            _ => return self.refuse(format!("it calls `{path}`, which has no lane form")),
        };
        Ok(Sym::Lanes(lanes, LaneTy::F32))
    }

    /// The `n` fields of the record `record` is: built, a row's record
    /// loaded, or a select of two, field by field.
    fn fields_of(&mut self, record: Sym, n: usize) -> Step<Vec<Sym>> {
        match record {
            Sym::Agg(fields) if fields.len() == n => Ok(fields),
            Sym::Record(i) => (0..n).map(|f| self.load(i, f as u32)).collect(),
            Sym::Select(c, a, b) => {
                let (a, b) = (self.fields_of(*a, n)?, self.fields_of(*b, n)?);
                Ok(a.into_iter()
                    .zip(b)
                    .map(|(a, b)| select(c, true, a, b))
                    .collect())
            }
            _ => self.refuse("it returns no record of its result"),
        }
    }

    /// Stores the closure's result into the result's records.
    fn store_result(&mut self, result: Sym) -> Step<()> {
        let records = if self.req.result_tuple {
            match result {
                Sym::Agg(records) if records.len() == self.req.outputs.len() => records,
                _ => return self.refuse("it returns no tuple of its result's records"),
            }
        } else {
            vec![result]
        };
        for (o, record) in records.into_iter().enumerate() {
            let input = self.req.outputs[o];
            let shapes = self.req.inputs[input].clone();
            let fields = match record {
                // The record as it is: nothing to write.
                Sym::Record(i) if usize::from(i) == input => continue,
                record => self.fields_of(record, shapes.len())?,
            };
            for (f, (value, shape)) in fields.into_iter().zip(shapes).enumerate() {
                let Some((n, ty)) = shape else {
                    return self.refuse("it writes a field of a type a kernel cannot");
                };
                let lanes = self.as_lanes(value, ty, usize::from(n))?;
                for (lane, src) in lanes.into_iter().enumerate() {
                    // A lane loaded from where it is stored writes nothing.
                    if self.loads.get(&(input as u8, f as u8, lane as u8)) == Some(&src) {
                        continue;
                    }
                    self.ops.push(KernelOp::Store {
                        output: o as u8,
                        field: f as u8,
                        lane: lane as u8,
                        src,
                        ty,
                    });
                }
            }
        }
        Ok(())
    }
}

/// Whether the body of `func` computes what may fault, or cannot be told.
fn calls_what_faults(program: &Program, func: FuncId, depth: u8) -> bool {
    let Ok(body) = &program.functions[func.0 as usize].body else {
        return true;
    };
    if depth >= MAX_DEPTH {
        return true;
    }
    body.insts.iter().any(|inst| match inst {
        Inst::Binary { op, .. } => faults(op),
        Inst::Unary {
            op: UnaryOp::Neg(n),
            ..
        } => !n.is_float(),
        Inst::Call { func, .. } => calls_what_faults(program, *func, depth + 1),
        _ => false,
    })
}

fn lane_of_vm(num: VmNum) -> LaneTy {
    match num {
        VmNum::F32 => LaneTy::F32,
        VmNum::F64 => LaneTy::F64,
        _ => LaneTy::Int,
    }
}

/// Whether two symbolic values are the same one.
fn same(a: &Sym, b: &Sym) -> bool {
    match (a, b) {
        (Sym::Row, Sym::Row) => true,
        (Sym::Record(x), Sym::Record(y)) | (Sym::Capture(x), Sym::Capture(y)) => x == y,
        (Sym::Lanes(x, s), Sym::Lanes(y, t)) => x == y && s == t,
        (Sym::Const(x), Sym::Const(y)) => x == y,
        (Sym::Agg(x), Sym::Agg(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Sym::Select(c, a, b), Sym::Select(d, x, y)) => c == d && same(a, x) && same(b, y),
        _ => false,
    }
}
