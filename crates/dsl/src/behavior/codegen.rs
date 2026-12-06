//! Bytecode generation: a [`Program`] becomes a verified
//! [`viso_behavior::Module`].
//!
//! Each IR instruction maps to one [`Op`] and keeps its span. `I64` and `F64`
//! arithmetic and ordering use the dedicated fast-path ops; `>`/`>=` are `<`/`<=`
//! with swapped operands; integer and scalar constants that fit an `i32` are
//! immediates; everything else goes to the chunk's constant pool (strings are
//! pooled once per chunk). A function whose frame, field index or unit-suffix
//! pool index does not fit the instruction encoding becomes a chunk without a
//! body, like any other unsupported function.

use std::collections::HashMap;

use viso_behavior::{
    Arith, ArithOp, Body, Chunk, ChunkKind, Code, Component, ComponentEffect, DisplayKind,
    HookAccess, Module, Num, Op, RegTy, SnapshotSlot, Span, StableId, System, Text, Value,
    VerifyError,
};

use super::ir::{self, BinaryOp, Const, FunctionKind, Inst, PathStep, Program, Reg, UnaryOp};
use crate::resolve::SymbolId;

impl Program {
    /// The program as a verified bytecode module: chunk `i` is function `i`,
    /// and component layouts and systems keep their order.
    ///
    /// # Errors
    ///
    /// A [`VerifyError`] means the lowering produced malformed code, a compiler
    /// bug.
    pub fn bytecode(&self) -> Result<Module, VerifyError> {
        let chunks = self.functions.iter().map(chunk).collect();
        let components = self
            .components
            .iter()
            .map(|c| Component {
                name: c.name.as_str().into(),
                states: names(&c.states),
                inputs: names(&c.inputs),
                events: names(&c.events),
                state_inits: c.state_inits.iter().map(|f| f.map(|f| f.0)).collect(),
                input_defaults: c.input_defaults.iter().map(|f| f.map(|f| f.0)).collect(),
                members: c
                    .members
                    .iter()
                    .map(|(n, f)| (n.as_str().into(), f.0))
                    .collect(),
                handlers: c.handlers.iter().map(|(_, f)| f.0).collect(),
                effects: c
                    .effects
                    .iter()
                    .filter(|e| !c.regional.iter().any(|r| r.instance == e.instance))
                    .map(|e| ComponentEffect {
                        deps: e.deps,
                        body: e.body,
                        run: e.run,
                        resource: e.resource,
                    })
                    .collect(),
                persist: c.persist.clone().into(),
                shared: c.shared.clone().into(),
            })
            .collect();
        let systems = self
            .systems
            .iter()
            .map(|s| {
                let slots = |states: &[(SymbolId, u32, u64)]| {
                    let mut slots: Vec<SnapshotSlot> = states
                        .iter()
                        .map(|&(state, slot, schema)| SnapshotSlot {
                            id: stable(state),
                            slot,
                            schema,
                        })
                        .collect();
                    slots.sort_by_key(|state| state.id);
                    slots.into()
                };
                System {
                    component: s.component,
                    hooks: s.hooks.iter().map(|&(hook, f)| (hook, f.0)).collect(),
                    every: s.every,
                    id: stable(s.symbol),
                    snapshot: slots(&s.snapshot),
                    locals: slots(&s.locals),
                    persist: s.persist.clone().into(),
                    access: s.hooks.iter().map(|(_, f)| self.hook_access(*f)).collect(),
                }
            })
            .collect();
        let mut module = Module::new(chunks, components, systems, self.natives.clone())?
            .with_capabilities(self.capabilities.iter().map(String::as_str))
            .with_session(self.session.as_deref())
            .with_physics(self.physics.as_deref());
        if let Some(rate) = self.tick_rate {
            module = module.with_tick_rate(rate)?;
        }
        if let Some((determinism, delivery)) = self.simulation_profile {
            module = module.with_simulation_profile(determinism, delivery);
        }
        module = module.with_net(self.net);
        module = module.with_cell_size(self.cell_size);
        if let Some(n) = self.reduced_every {
            module = module.with_reduced_every(n);
        }
        module = module.with_budget(self.budget);
        if let Some(max) = self.max_contacts {
            module = module.with_max_contacts(max);
        }
        if !self.migrators.is_empty() {
            module = module.with_migrators(self.migrators.clone())?;
        }
        if !self.kernels.is_empty() {
            module = module.with_kernels(self.kernels.clone())?;
        }
        module = module.with_derived(self.derived.clone());
        let themes = self.themes.iter();
        module = module.with_themes(themes.map(|(n, f)| (n.as_str().into(), f.0)).collect())?;
        let translates = self.functions.iter().any(|f| {
            f.body
                .as_ref()
                .is_ok_and(|b| b.insts.iter().any(|i| matches!(i, Inst::Translate { .. })))
        });
        module = module.with_catalog(self.catalog.clone().filter(|_| translates))?;
        match &self.input {
            Some(input) => module.with_input(input.clone()),
            None => Ok(module),
        }
    }
}

/// A declaration's durable identity on the runtime side.
impl Program {
    /// What the hook `hook` reaches, through every function it calls or
    /// closes over, of the world the systems share.
    fn hook_access(&self, hook: ir::FuncId) -> HookAccess {
        let mut seen = vec![false; self.functions.len()];
        let mut stack = vec![hook.0];
        let mut reads = std::collections::BTreeSet::new();
        let mut writes = std::collections::BTreeSet::new();
        while let Some(f) = stack.pop() {
            let Some(done) = seen.get_mut(f as usize) else {
                return HookAccess::all();
            };
            if std::mem::replace(done, true) {
                continue;
            }
            let Ok(body) = &self.functions[f as usize].body else {
                return HookAccess::all();
            };
            let mut consts: HashMap<Reg, Option<i128>> = HashMap::new();
            for inst in &body.insts {
                if let Inst::Const {
                    dst,
                    value: Const::Int(v),
                } = inst
                {
                    let known = consts.entry(*dst).or_insert(Some(*v));
                    if *known != Some(*v) {
                        *known = None;
                    }
                }
            }
            for inst in &body.insts {
                match inst {
                    Inst::Call { func, .. } | Inst::Closure { func, .. } => stack.push(func.0),
                    Inst::Start { task, .. } => stack.push(task.0),
                    Inst::Native { import, args, .. } => {
                        match self.native_access.get(*import as usize) {
                            Some(ir::ImportAccess::None) => {}
                            Some(&ir::ImportAccess::Keys {
                                arg,
                                derive,
                                set,
                                write,
                            }) => {
                                let key = args
                                    .get(usize::from(arg))
                                    .and_then(|r| consts.get(r).copied().flatten());
                                let Some(key) = key.and_then(|k| u64::try_from(k).ok()) else {
                                    return HookAccess::all();
                                };
                                let keys: Vec<u32> = match set {
                                    true => viso_behavior::native::TypeKeys::<0>(key)
                                        .keys()
                                        .map(|k| k as u32)
                                        .collect(),
                                    false => vec![key as u32],
                                };
                                let into = if write { &mut writes } else { &mut reads };
                                into.extend(keys.into_iter().map(|k| (derive, k)));
                            }
                            Some(ir::ImportAccess::All) | None => return HookAccess::all(),
                        }
                    }
                    _ => {}
                }
            }
        }
        let text = |(d, k): &(&str, u32)| (Text::from(*d), *k);
        HookAccess {
            reads: reads.difference(&writes).map(text).collect(),
            writes: writes.iter().map(text).collect(),
            all: false,
        }
    }
}

fn stable(symbol: SymbolId) -> StableId {
    StableId {
        hi: symbol.hi,
        lo: symbol.lo,
    }
}

fn names(names: &[String]) -> Box<[Text]> {
    names.iter().map(|n| n.as_str().into()).collect()
}

fn chunk(function: &ir::Function) -> Chunk {
    let kind = match function.kind {
        FunctionKind::Fn => ChunkKind::Fn,
        FunctionKind::Action => ChunkKind::Action,
        FunctionKind::Closure => ChunkKind::Closure,
        FunctionKind::Computed => ChunkKind::Computed,
        FunctionKind::StateInit => ChunkKind::StateInit,
        FunctionKind::InputDefault => ChunkKind::InputDefault,
        FunctionKind::Const => ChunkKind::Const,
        FunctionKind::FieldDefault => ChunkKind::FieldDefault,
        FunctionKind::Handler => ChunkKind::Handler,
        FunctionKind::RegionEntry => ChunkKind::RegionEntry,
        FunctionKind::Effect => ChunkKind::Effect,
        FunctionKind::Task => ChunkKind::Task,
    };
    let params = u16::try_from(function.params).unwrap_or(u16::MAX);
    let frame = match &function.body {
        Ok(body) => u16::try_from(body.regs).ok(),
        Err(_) => Some(params.max(1)),
    };
    let captures: Option<Box<[u16]>> = function
        .captures
        .iter()
        .map(|r| u16::try_from(r.0).ok())
        .collect();
    let (Some(regs), Some(captures)) = (frame, captures) else {
        // Callers still see the declared arity and capture count; register 0
        // stands in for every capture.
        return Chunk {
            name: function.name.as_str().into(),
            kind,
            module: function.module as u32,
            params,
            regs: params.max(1),
            captures: vec![0; function.captures.len()].into(),
            body: Body::Missing("the frame has more than 65535 registers".into()),
        };
    };
    let body = match &function.body {
        Ok(body) => match Emitter::default().body(body, regs.max(params)) {
            Ok(code) => Body::Code(code),
            Err(reason) => Body::Missing(reason.into()),
        },
        Err(unsupported) => Body::Missing(unsupported.reason.as_str().into()),
    };
    Chunk {
        name: function.name.as_str().into(),
        kind,
        module: function.module as u32,
        params,
        regs: regs.max(params),
        captures,
        body,
    }
}

/// Builds one chunk's code.
#[derive(Default)]
struct Emitter {
    ops: Vec<Op>,
    consts: Vec<Value>,
    ext: Vec<u32>,
    strings: HashMap<String, u32>,
}

fn reg(r: Reg) -> u16 {
    // The frame size was checked to fit `u16`, and every register is below it.
    r.0 as u16
}

fn num(n: ir::Num) -> Num {
    match n {
        ir::Num::I8 => Num::I8,
        ir::Num::I16 => Num::I16,
        ir::Num::I32 => Num::I32,
        ir::Num::I64 => Num::I64,
        ir::Num::U8 => Num::U8,
        ir::Num::U16 => Num::U16,
        ir::Num::U32 => Num::U32,
        ir::Num::U64 => Num::U64,
        ir::Num::F32 => Num::F32,
        ir::Num::F64 => Num::F64,
    }
}

impl Emitter {
    fn body(mut self, body: &ir::Body, regs: u16) -> Result<Code, Box<str>> {
        for inst in &body.insts {
            let op = self.inst(inst)?;
            self.ops.push(op);
        }
        let spans = body
            .spans
            .iter()
            .map(|s| Span {
                start: s.start().to_u32(),
                end: s.end().to_u32(),
            })
            .collect();
        // An untyped body carries no table at all.
        let types = match body
            .types
            .iter()
            .any(|t| t.as_ref().is_some_and(|t| *t != RegTy::Dynamic))
        {
            true => (0..usize::from(regs))
                .map(|r| body.types.get(r).cloned().flatten().unwrap_or_default())
                .collect(),
            false => Box::default(),
        };
        Ok(Code {
            ops: self.ops.into(),
            consts: self.consts.into(),
            ext: self.ext.into(),
            spans,
            types,
        })
    }

    /// Appends `path`'s steps as `kind, operand` words.
    fn steps(&mut self, path: &[PathStep]) {
        for step in path {
            match step {
                PathStep::Field(i) => self.ext.extend([0, *i]),
                PathStep::Index(r) => self.ext.extend([1, r.0]),
            }
        }
    }

    fn constant(&mut self, value: Value) -> u32 {
        if let Value::Str(s) = &value
            && let Some(&index) = self.strings.get(s.as_str())
        {
            return index;
        }
        let index = self.consts.len() as u32;
        if let Value::Str(s) = &value {
            self.strings.insert(s.as_str().to_owned(), index);
        }
        self.consts.push(value);
        index
    }

    /// Appends `head` then `regs` (as a count and the registers) to the operand
    /// table and returns its offset.
    fn operands(&mut self, head: &[u32], regs: &[Reg]) -> u32 {
        let at = self.ext.len() as u32;
        self.ext.extend_from_slice(head);
        self.ext.push(regs.len() as u32);
        self.ext.extend(regs.iter().map(|r| r.0));
        at
    }

    fn int(&mut self, dst: u16, value: i64) -> Op {
        match i32::try_from(value) {
            Ok(value) => Op::Int { dst, value },
            Err(_) => Op::Const {
                dst,
                index: self.constant(Value::Int(value)),
            },
        }
    }

    fn inst(&mut self, inst: &Inst) -> Result<Op, Box<str>> {
        Ok(match inst {
            Inst::Const { dst, value } => {
                let dst = reg(*dst);
                match value {
                    Const::Unit => Op::Int { dst, value: 0 },
                    Const::Bool(b) => Op::Int {
                        dst,
                        value: i32::from(*b),
                    },
                    // A `U64` above `i64::MAX` keeps its 64-bit pattern.
                    Const::Int(v) => self.int(dst, *v as i64),
                    Const::Float(v) => Op::Const {
                        dst,
                        index: self.constant(Value::Float(*v)),
                    },
                    Const::Char(c) => self.int(dst, i64::from(u32::from(*c))),
                    Const::Str(s) => Op::Const {
                        dst,
                        index: self.constant(Value::str(s)),
                    },
                    Const::Color(rgba) => self.int(dst, i64::from(*rgba)),
                    Const::Nil => Op::Nil { dst },
                    Const::Tag(t) => self.int(dst, i64::from(*t)),
                }
            }
            Inst::Move { dst, src } => Op::Move {
                dst: reg(*dst),
                src: reg(*src),
            },
            Inst::LoadState { dst, slot } => Op::LoadState {
                dst: reg(*dst),
                slot: *slot,
            },
            Inst::StoreState { slot, src } => Op::StoreState {
                src: reg(*src),
                slot: *slot,
            },
            Inst::ReadState { dst, slot, path } => {
                let at = self.ext.len() as u32;
                self.ext.push(*slot);
                self.ext.push(path.len() as u32);
                self.steps(path);
                Op::ReadState {
                    dst: reg(*dst),
                    ext: at,
                }
            }
            Inst::TakeState { dst, slot } => Op::TakeState {
                dst: reg(*dst),
                slot: *slot,
            },
            Inst::PutState { slot, src } => Op::PutState {
                src: reg(*src),
                slot: *slot,
            },
            Inst::LoadInput { dst, slot } => Op::LoadInput {
                dst: reg(*dst),
                slot: *slot,
            },
            Inst::Unary { dst, op, src } => {
                let (dst, src) = (reg(*dst), reg(*src));
                match op {
                    UnaryOp::Neg(n) => Op::Neg {
                        num: num(*n),
                        dst,
                        src,
                    },
                    UnaryOp::Not => Op::Not { dst, src },
                    UnaryOp::BitNot(n) => Op::BitNot {
                        num: num(*n),
                        dst,
                        src,
                    },
                }
            }
            Inst::Binary { dst, op, lhs, rhs } => {
                binary(*op, reg(*dst), reg(*lhs), reg(*rhs), |parts| {
                    self.operands(&[], parts)
                })
            }
            Inst::Cast { dst, src, from, to } => Op::Cast {
                from: num(*from),
                to: num(*to),
                dst: reg(*dst),
                src: reg(*src),
            },
            Inst::Call { dst, func, args } => Op::Call {
                dst: reg(*dst),
                ext: self.operands(&[func.0], args),
            },
            Inst::Native { dst, import, args } => Op::Native {
                dst: reg(*dst),
                ext: self.operands(&[*import], args),
            },
            Inst::CallValue { dst, callee, args } => Op::CallValue {
                dst: reg(*dst),
                ext: self.operands(&[callee.0], args),
            },
            Inst::Closure {
                dst,
                func,
                captures,
            } => Op::Closure {
                dst: reg(*dst),
                ext: self.operands(&[func.0], captures),
            },
            Inst::Make { dst, tag, fields } => Op::Make {
                dst: reg(*dst),
                ext: self.operands(&[*tag], fields),
            },
            Inst::List { dst, items } => Op::List {
                dst: reg(*dst),
                ext: self.operands(&[], items),
            },
            Inst::Field { dst, src, index } => Op::Field {
                dst: reg(*dst),
                src: reg(*src),
                index: u16::try_from(*index).map_err(|_| "a field index above 65535")?,
            },
            Inst::Index { dst, list, index } => Op::Index {
                dst: reg(*dst),
                list: reg(*list),
                index: reg(*index),
            },
            Inst::SetPath { root, path, src } => {
                let at = self.ext.len() as u32;
                self.ext.push(src.0);
                self.ext.push(path.len() as u32);
                self.steps(path);
                Op::SetPath {
                    root: reg(*root),
                    ext: at,
                }
            }
            Inst::Len { dst, src } => Op::Len {
                dst: reg(*dst),
                src: reg(*src),
            },
            Inst::Str { dst, op, src, arg } => Op::Str {
                op: *op,
                dst: reg(*dst),
                a: reg(*src),
                b: reg(*arg),
            },
            Inst::Push { list, item } => Op::Push {
                list: reg(*list),
                item: reg(*item),
            },
            Inst::Insert { list, index, item } => Op::Insert {
                list: reg(*list),
                index: reg(*index),
                item: reg(*item),
            },
            Inst::Remove { dst, list, index } => Op::Remove {
                dst: reg(*dst),
                list: reg(*list),
                index: reg(*index),
            },
            Inst::Truncate { list, len } => Op::Truncate {
                list: reg(*list),
                len: reg(*len),
            },
            Inst::Tag { dst, src } => Op::Tag {
                dst: reg(*dst),
                src: reg(*src),
            },
            Inst::IsNil { dst, src } => Op::IsNil {
                dst: reg(*dst),
                src: reg(*src),
            },
            Inst::Jump { target } => Op::Jump { target: *target },
            Inst::JumpIf { cond, when, target } => {
                let (cond, target) = (reg(*cond), *target);
                if *when {
                    Op::JumpIf { cond, target }
                } else {
                    Op::JumpUnless { cond, target }
                }
            }
            Inst::Switch {
                src,
                base,
                targets,
                default,
            } => {
                let at = self.ext.len() as u32;
                let pattern = *base as u64;
                self.ext.extend([
                    pattern as u32,
                    (pattern >> 32) as u32,
                    *default,
                    targets.len() as u32,
                ]);
                self.ext.extend_from_slice(targets);
                Op::Switch {
                    src: reg(*src),
                    ext: at,
                }
            }
            Inst::Return { src } => Op::Return { src: reg(*src) },
            Inst::Emit { event, args } => Op::Emit {
                ext: self.operands(&[*event], args),
            },
            Inst::NodeRef { dst, node } => self.int(reg(*dst), i64::from(*node)),
            Inst::Node {
                dst,
                action,
                node,
                args,
            } => Op::Node {
                dst: reg(*dst),
                ext: self.operands(&[*action as u32, node.0], args),
            },
            Inst::Start {
                task,
                args,
                done,
                cancelled,
                instance,
                slot,
                policy,
            } => {
                let at = self.operands(&[task.0], args);
                let handler = |r: &Option<Reg>| r.map_or(u32::MAX, |r| r.0);
                self.ext.extend_from_slice(&[
                    handler(done),
                    handler(cancelled),
                    *instance,
                    slot.unwrap_or(u32::MAX),
                    policy.word(),
                ]);
                Op::Start { ext: at }
            }
            Inst::Display { dst, src, kind } => {
                let (dst, src) = (reg(*dst), reg(*src));
                let kind = match kind {
                    ir::DisplayKind::Bool => DisplayKind::Bool,
                    ir::DisplayKind::Signed => DisplayKind::Signed,
                    ir::DisplayKind::Unsigned => DisplayKind::Unsigned,
                    ir::DisplayKind::F32 => DisplayKind::F32,
                    ir::DisplayKind::F64 => DisplayKind::F64,
                    ir::DisplayKind::Char => DisplayKind::Char,
                    ir::DisplayKind::Str => DisplayKind::Str,
                    ir::DisplayKind::Dimension(suffix) => {
                        let index = self.constant(Value::str(*suffix));
                        return Ok(Op::DisplayDim {
                            dst,
                            src,
                            suffix: u16::try_from(index)
                                .map_err(|_| "more than 65535 constants")?,
                        });
                    }
                };
                Op::Display { kind, dst, src }
            }
            Inst::Concat { dst, parts } => Op::Concat {
                dst: reg(*dst),
                ext: self.operands(&[], parts),
            },
            Inst::Translate {
                dst,
                message,
                locale,
                args,
            } => Op::Translate {
                dst: reg(*dst),
                ext: self.operands(&[message.0, locale.0], args),
            },
            Inst::Unreachable => Op::Unreachable,
        })
    }
}

/// The op for `dst = a op b`; `concat` emits a two-part concatenation's operands.
fn binary(op: BinaryOp, dst: u16, a: u16, b: u16, concat: impl FnOnce(&[Reg]) -> u32) -> Op {
    let generic = |arith: Arith, n: ir::Num, a: u16, b: u16| Op::Arith {
        op: ArithOp::new(arith, num(n)),
        dst,
        a,
        b,
    };
    match op {
        BinaryOp::Add(ir::Num::I64) => Op::AddI64 { dst, a, b },
        BinaryOp::Sub(ir::Num::I64) => Op::SubI64 { dst, a, b },
        BinaryOp::Mul(ir::Num::I64) => Op::MulI64 { dst, a, b },
        BinaryOp::Lt(ir::Num::I64) => Op::LtI64 { dst, a, b },
        BinaryOp::Le(ir::Num::I64) => Op::LeI64 { dst, a, b },
        BinaryOp::Gt(ir::Num::I64) => Op::LtI64 { dst, a: b, b: a },
        BinaryOp::Ge(ir::Num::I64) => Op::LeI64 { dst, a: b, b: a },
        BinaryOp::Add(ir::Num::F64) => Op::AddF64 { dst, a, b },
        BinaryOp::Sub(ir::Num::F64) => Op::SubF64 { dst, a, b },
        BinaryOp::Mul(ir::Num::F64) => Op::MulF64 { dst, a, b },
        BinaryOp::Div(ir::Num::F64) => Op::DivF64 { dst, a, b },
        BinaryOp::Lt(ir::Num::F64) => Op::LtF64 { dst, a, b },
        BinaryOp::Le(ir::Num::F64) => Op::LeF64 { dst, a, b },
        BinaryOp::Gt(ir::Num::F64) => Op::LtF64 { dst, a: b, b: a },
        BinaryOp::Ge(ir::Num::F64) => Op::LeF64 { dst, a: b, b: a },
        BinaryOp::Add(n) => generic(Arith::Add, n, a, b),
        BinaryOp::Sub(n) => generic(Arith::Sub, n, a, b),
        BinaryOp::Mul(n) => generic(Arith::Mul, n, a, b),
        BinaryOp::Div(n) => generic(Arith::Div, n, a, b),
        BinaryOp::Rem(n) => generic(Arith::Rem, n, a, b),
        BinaryOp::BitAnd(n) => generic(Arith::And, n, a, b),
        BinaryOp::BitOr(n) => generic(Arith::Or, n, a, b),
        BinaryOp::BitXor(n) => generic(Arith::Xor, n, a, b),
        BinaryOp::Shl(n) => generic(Arith::Shl, n, a, b),
        BinaryOp::Shr(n) => generic(Arith::Shr, n, a, b),
        BinaryOp::Lt(n) => generic(Arith::Lt, n, a, b),
        BinaryOp::Le(n) => generic(Arith::Le, n, a, b),
        BinaryOp::Gt(n) => generic(Arith::Lt, n, b, a),
        BinaryOp::Ge(n) => generic(Arith::Le, n, b, a),
        BinaryOp::Eq => Op::Eq { dst, a, b },
        BinaryOp::Ne => Op::Ne { dst, a, b },
        BinaryOp::Concat => Op::Concat {
            dst,
            ext: concat(&[Reg(u32::from(a)), Reg(u32::from(b))]),
        },
    }
}
