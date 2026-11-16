//! Column kernels: a pure closure over one row of a host's columns, compiled
//! to lane operations that run over many rows at a time.
//!
//! The compiler builds a [`Kernel`] for a closure passed where a native takes
//! one ([`SchemaTy::Kernel`](crate::native::SchemaTy::Kernel)): its row is a
//! record or a tuple of records the host stores as fixed layouts, its result
//! one of them or a tuple of several. Fields are named by (record, field,
//! lane), a vector field's components being its lanes; the host
//! [binds](Kernel::bind) them to byte offsets and storage kinds once, then
//! [runs](BoundKernel::run) the bound kernel over a page of rows: each
//! operation runs over [`BATCH`] rows before the next, so the dispatch cost is
//! paid per batch, not per row.
//!
//! The semantics are the bytecode's: integers are checked (a fault is the
//! first row's, in row order, the first operation's in that row), floats are
//! IEEE 754 with an `F32` result rounded after every operation (which for the
//! basic operations and `sqrt` equals computing in `f32`), casts follow Rust
//! `as`. A row spends the fuel of the path it takes ([`Bill`]): what the
//! closure's bytecode would on that row, an arm not taken costing nothing.
//!
//! Registers hold one 64-bit pattern per row: an integer or `Bool` as its
//! `i64` pattern, an `F32` as its `f32` bits, an `F64` as its `f64` bits.
//! Every operation writes a register no earlier operation wrote and reads
//! only registers written before it; [`Kernel::verify`] checks that.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};

use viso_ende::{DecodeError, Decoder, Encoder};

use crate::op::{Arith, ArithOp, Num};
use crate::value::Value;
use crate::vm::FaultKind;
use crate::wire::{ARITHS, malformed, read_list, read_num, read_u32_varint, write_list};

/// The rows each operation runs over before the next.
pub const BATCH: usize = 512;

/// What a register lane holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaneTy {
    /// `0` or `1`.
    Bool,
    /// An integer's `i64` pattern.
    Int,
    /// An `F32`'s bits.
    F32,
    /// An `F64`'s bits.
    F64,
}

/// How a host stores a field lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scalar {
    /// One byte, `0` or `1`.
    Bool,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
}

impl Scalar {
    /// The bytes it is stored in.
    pub const fn size(self) -> u32 {
        match self {
            Scalar::Bool => 1,
            Scalar::I32 | Scalar::U32 | Scalar::F32 => 4,
            Scalar::I64 | Scalar::U64 | Scalar::F64 => 8,
        }
    }

    /// Whether a lane of `ty` loads from and stores into this.
    pub fn holds(self, ty: LaneTy) -> bool {
        match self {
            Scalar::Bool => ty == LaneTy::Bool,
            Scalar::I32 | Scalar::U32 | Scalar::I64 | Scalar::U64 => ty == LaneTy::Int,
            Scalar::F32 => ty == LaneTy::F32,
            Scalar::F64 => ty == LaneTy::F64,
        }
    }
}

/// A lane of a captured value: the capture, and its field when it is an
/// aggregate (a vector), `None` for a scalar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaptureLane {
    pub capture: u8,
    pub lane: Option<u8>,
    pub ty: LaneTy,
}

/// A float function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MathFn {
    /// `sqrt` of an `F32`.
    SqrtF32,
    /// `sqrt` of an `F64`.
    SqrtF64,
    AbsF64,
    FloorF64,
    RoundF64,
    /// `a.min(b)` of `F64`s.
    MinF64,
    /// `a.max(b)` of `F64`s.
    MaxF64,
    /// `viso::math`'s transcendental functions of `F64`s, `libm`'s as the
    /// natives call them: the same bits on every target.
    SinF64,
    CosF64,
    TanF64,
    AtanF64,
    /// `atan2(a, b)`: `a` is `y`.
    Atan2F64,
    ExpF64,
    LogF64,
    PowF64,
    HypotF64,
}

const MATH_FNS: [MathFn; 16] = [
    MathFn::SqrtF32,
    MathFn::SqrtF64,
    MathFn::AbsF64,
    MathFn::FloorF64,
    MathFn::RoundF64,
    MathFn::MinF64,
    MathFn::MaxF64,
    MathFn::SinF64,
    MathFn::CosF64,
    MathFn::TanF64,
    MathFn::AtanF64,
    MathFn::Atan2F64,
    MathFn::ExpF64,
    MathFn::LogF64,
    MathFn::PowF64,
    MathFn::HypotF64,
];

impl MathFn {
    /// Whether it reads `b`.
    pub fn binary(self) -> bool {
        matches!(
            self,
            MathFn::MinF64 | MathFn::MaxF64 | MathFn::Atan2F64 | MathFn::PowF64 | MathFn::HypotF64
        )
    }
}

/// One lane operation; registers by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KernelOp {
    /// `dst` = lane `lane` of field `field` of the row's record `input`.
    Load {
        dst: u16,
        input: u8,
        field: u8,
        lane: u8,
        ty: LaneTy,
    },
    /// `dst` = the kernel's capture lane `slot`, the same in every row.
    Capture { dst: u16, slot: u8 },
    /// `dst` = `bits` in every row.
    Const { dst: u16, bits: u64 },
    /// `dst = a op b`.
    Arith {
        dst: u16,
        op: ArithOp,
        a: u16,
        b: u16,
    },
    /// `dst = a == b` (`!=` when `ne`), floats by IEEE rules.
    Eq {
        dst: u16,
        a: u16,
        b: u16,
        ty: LaneTy,
        ne: bool,
    },
    /// `dst = -src`.
    Neg { dst: u16, src: u16, num: Num },
    /// `dst = !src` of an integer.
    BitNot { dst: u16, src: u16, num: Num },
    /// `dst = !src` of a `Bool`.
    Not { dst: u16, src: u16 },
    /// `dst = src as to`.
    Cast {
        dst: u16,
        src: u16,
        from: Num,
        to: Num,
    },
    /// `dst = if cond { a } else { b }`.
    Select { dst: u16, cond: u16, a: u16, b: u16 },
    /// `dst = f(a)` or `f(a, b)`.
    Math { dst: u16, f: MathFn, a: u16, b: u16 },
    /// Lane `lane` of field `field` of the result's record `output` = `src`.
    Store {
        output: u8,
        field: u8,
        lane: u8,
        src: u16,
        ty: LaneTy,
    },
}

impl KernelOp {
    /// The register it writes.
    fn dst(&self) -> Option<u16> {
        match *self {
            KernelOp::Load { dst, .. }
            | KernelOp::Capture { dst, .. }
            | KernelOp::Const { dst, .. }
            | KernelOp::Arith { dst, .. }
            | KernelOp::Eq { dst, .. }
            | KernelOp::Neg { dst, .. }
            | KernelOp::BitNot { dst, .. }
            | KernelOp::Not { dst, .. }
            | KernelOp::Cast { dst, .. }
            | KernelOp::Select { dst, .. }
            | KernelOp::Math { dst, .. } => Some(dst),
            KernelOp::Store { .. } => None,
        }
    }

    /// The registers it reads.
    fn reads(&self) -> [Option<u16>; 3] {
        match *self {
            KernelOp::Load { .. } | KernelOp::Capture { .. } | KernelOp::Const { .. } => [None; 3],
            KernelOp::Arith { a, b, .. } | KernelOp::Eq { a, b, .. } => [Some(a), Some(b), None],
            KernelOp::Neg { src, .. }
            | KernelOp::BitNot { src, .. }
            | KernelOp::Not { src, .. }
            | KernelOp::Cast { src, .. }
            | KernelOp::Store { src, .. } => [Some(src), None, None],
            KernelOp::Select { cond, a, b, .. } => [Some(cond), Some(a), Some(b)],
            KernelOp::Math { f, a, b, .. } => [Some(a), f.binary().then_some(b), None],
        }
    }
}

/// What a row costs: `base` units on every row, and each arm's units on
/// the rows its `Bool` lane is true on, the arms a row takes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Bill {
    pub base: u32,
    /// Each arm's lane register and units.
    pub arms: Box<[(u16, u32)]>,
}

impl Bill {
    /// What a row taking every arm costs.
    pub fn most(&self) -> u64 {
        self.arms
            .iter()
            .fold(u64::from(self.base), |a, &(_, u)| a + u64::from(u))
    }
}

/// A closure compiled to lane operations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Kernel {
    /// The closure's chunk.
    pub chunk: u32,
    /// The records of a row.
    pub inputs: u8,
    /// The records of the result.
    pub outputs: u8,
    /// The captured lanes [`KernelOp::Capture`] reads, by slot.
    pub captures: Box<[CaptureLane]>,
    /// The registers.
    pub regs: u16,
    pub ops: Box<[KernelOp]>,
    /// What a row costs.
    pub bill: Bill,
}

/// Where a bound kernel loads or stores a lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The row's record of this index.
    Input(u8),
    /// The result's record of this index.
    Output(u8),
}

impl Kernel {
    /// Checks the registers, records and capture slots the operations name,
    /// that each register is written once before it is read, that every
    /// capture is one of the `captures` of the closure's chunk, and that
    /// each arm of its bill is a register written.
    pub fn verify(&self, captures: usize) -> Result<(), String> {
        let mut written = vec![false; usize::from(self.regs)];
        for (i, op) in self.ops.iter().enumerate() {
            for r in op.reads().into_iter().flatten() {
                if !written.get(usize::from(r)).copied().unwrap_or(false) {
                    return Err(format!("operation {i} reads r{r} before it is written"));
                }
            }
            match *op {
                KernelOp::Load { input, .. } if input >= self.inputs => {
                    return Err(format!("operation {i} loads record {input}"));
                }
                KernelOp::Store { output, .. } if output >= self.outputs => {
                    return Err(format!("operation {i} stores record {output}"));
                }
                KernelOp::Capture { slot, .. } if usize::from(slot) >= self.captures.len() => {
                    return Err(format!("operation {i} reads capture slot {slot}"));
                }
                _ => {}
            }
            if let Some(d) = op.dst() {
                match written.get_mut(usize::from(d)) {
                    Some(w) if !*w => *w = true,
                    _ => return Err(format!("operation {i} writes r{d} again or out of range")),
                }
            }
        }
        if let Some(c) = self
            .captures
            .iter()
            .find(|c| usize::from(c.capture) >= captures)
        {
            return Err(format!("capture {} of {captures}", c.capture));
        }
        if let Some(&(r, _)) = self
            .bill
            .arms
            .iter()
            .find(|&&(r, _)| !written.get(usize::from(r)).copied().unwrap_or(false))
        {
            return Err(format!("an arm's lane r{r} is not written"));
        }
        Ok(())
    }

    /// The kernel with each load and store bound by `at` to its byte offset
    /// in a record and its storage kind.
    pub fn bind(
        &self,
        mut at: impl FnMut(Side, u8, u8) -> Option<(u32, Scalar)>,
    ) -> Result<BoundKernel, String> {
        let mut steps = Vec::with_capacity(self.ops.len());
        let mut places = Vec::new();
        for op in self.ops.iter() {
            steps.push(match *op {
                KernelOp::Load {
                    dst,
                    input,
                    field,
                    lane,
                    ty,
                } => {
                    let (offset, scalar) = at(Side::Input(input), field, lane)
                        .filter(|(_, s)| s.holds(ty))
                        .ok_or_else(|| {
                            format!("field {field} lane {lane} of record {input} is no {ty:?}")
                        })?;
                    places.push((offset, scalar));
                    Step::Load {
                        dst,
                        input,
                        offset,
                        scalar,
                    }
                }
                KernelOp::Store {
                    output,
                    field,
                    lane,
                    src,
                    ty,
                } => {
                    let (offset, scalar) = at(Side::Output(output), field, lane)
                        .filter(|(_, s)| s.holds(ty))
                        .ok_or_else(|| {
                            format!("field {field} lane {lane} of result {output} is no {ty:?}")
                        })?;
                    places.push((offset, scalar));
                    Step::Store {
                        output,
                        offset,
                        scalar,
                        src,
                    }
                }
                other => Step::Op(other),
            });
        }
        Ok(BoundKernel {
            steps: steps.into(),
            places: places.into(),
            regs: self.regs,
            inputs: self.inputs,
            outputs: self.outputs,
            captures: self.captures.clone(),
            bill: self.bill.clone(),
        })
    }

    pub(crate) fn encode(&self, enc: &mut Encoder) {
        enc.write_varint(u64::from(self.chunk));
        enc.write_u8(self.inputs);
        enc.write_u8(self.outputs);
        write_list(enc, &self.captures, |enc, c| {
            enc.write_u8(c.capture);
            enc.write_u8(c.lane.unwrap_or(0xff));
            enc.write_u8(lane_code(c.ty));
        });
        enc.write_u16(self.regs);
        write_list(enc, &self.ops, write_op);
        enc.write_varint(u64::from(self.bill.base));
        write_list(enc, &self.bill.arms, |enc, &(r, units)| {
            enc.write_u16(r);
            enc.write_varint(u64::from(units));
        });
    }

    pub(crate) fn decode(dec: &mut Decoder<'_>) -> Result<Kernel, DecodeError> {
        let chunk = read_u32_varint(dec)?;
        let inputs = dec.read_u8()?;
        let outputs = dec.read_u8()?;
        let captures = read_list(dec, |dec| {
            let capture = dec.read_u8()?;
            let lane = dec.read_u8()?;
            Ok(CaptureLane {
                capture,
                lane: (lane != 0xff).then_some(lane),
                ty: read_lane(dec)?,
            })
        })?;
        let regs = dec.read_u16()?;
        let ops = read_list(dec, read_op)?;
        let base = read_u32_varint(dec)?;
        let arms = read_list(dec, |dec| Ok((dec.read_u16()?, read_u32_varint(dec)?)))?;
        Ok(Kernel {
            chunk,
            inputs,
            outputs,
            captures: captures.into(),
            regs,
            ops: ops.into(),
            bill: Bill {
                base,
                arms: arms.into(),
            },
        })
    }
}

fn lane_code(ty: LaneTy) -> u8 {
    match ty {
        LaneTy::Bool => 0,
        LaneTy::Int => 1,
        LaneTy::F32 => 2,
        LaneTy::F64 => 3,
    }
}

fn read_lane(dec: &mut Decoder<'_>) -> Result<LaneTy, DecodeError> {
    Ok(match dec.read_u8()? {
        0 => LaneTy::Bool,
        1 => LaneTy::Int,
        2 => LaneTy::F32,
        3 => LaneTy::F64,
        _ => return Err(malformed(dec)),
    })
}

mod code {
    pub const LOAD: u8 = 0;
    pub const CAPTURE: u8 = 1;
    pub const CONST: u8 = 2;
    pub const ARITH: u8 = 3;
    pub const EQ: u8 = 4;
    pub const NEG: u8 = 5;
    pub const BIT_NOT: u8 = 6;
    pub const NOT: u8 = 7;
    pub const CAST: u8 = 8;
    pub const SELECT: u8 = 9;
    pub const MATH: u8 = 10;
    pub const STORE: u8 = 11;
}

fn write_op(enc: &mut Encoder, op: &KernelOp) {
    use code::*;
    match *op {
        KernelOp::Load {
            dst,
            input,
            field,
            lane,
            ty,
        } => {
            enc.write_u8(LOAD);
            enc.write_u16(dst);
            enc.write_u8(input);
            enc.write_u8(field);
            enc.write_u8(lane);
            enc.write_u8(lane_code(ty));
        }
        KernelOp::Capture { dst, slot } => {
            enc.write_u8(CAPTURE);
            enc.write_u16(dst);
            enc.write_u8(slot);
        }
        KernelOp::Const { dst, bits } => {
            enc.write_u8(CONST);
            enc.write_u16(dst);
            enc.write_u64(bits);
        }
        KernelOp::Arith { dst, op, a, b } => {
            enc.write_u8(ARITH);
            enc.write_u16(dst);
            enc.write_u8(op.op() as u8);
            enc.write_u8(op.num() as u8);
            enc.write_u16(a);
            enc.write_u16(b);
        }
        KernelOp::Eq { dst, a, b, ty, ne } => {
            enc.write_u8(EQ);
            enc.write_u16(dst);
            enc.write_u16(a);
            enc.write_u16(b);
            enc.write_u8(lane_code(ty));
            enc.write_bool(ne);
        }
        KernelOp::Neg { dst, src, num } | KernelOp::BitNot { dst, src, num } => {
            enc.write_u8(if matches!(op, KernelOp::Neg { .. }) {
                NEG
            } else {
                BIT_NOT
            });
            enc.write_u16(dst);
            enc.write_u16(src);
            enc.write_u8(num as u8);
        }
        KernelOp::Not { dst, src } => {
            enc.write_u8(NOT);
            enc.write_u16(dst);
            enc.write_u16(src);
        }
        KernelOp::Cast { dst, src, from, to } => {
            enc.write_u8(CAST);
            enc.write_u16(dst);
            enc.write_u16(src);
            enc.write_u8(from as u8);
            enc.write_u8(to as u8);
        }
        KernelOp::Select { dst, cond, a, b } => {
            enc.write_u8(SELECT);
            enc.write_u16(dst);
            enc.write_u16(cond);
            enc.write_u16(a);
            enc.write_u16(b);
        }
        KernelOp::Math { dst, f, a, b } => {
            enc.write_u8(MATH);
            enc.write_u16(dst);
            enc.write_u8(f as u8);
            enc.write_u16(a);
            enc.write_u16(b);
        }
        KernelOp::Store {
            output,
            field,
            lane,
            src,
            ty,
        } => {
            enc.write_u8(STORE);
            enc.write_u8(output);
            enc.write_u8(field);
            enc.write_u8(lane);
            enc.write_u16(src);
            enc.write_u8(lane_code(ty));
        }
    }
}

fn read_op(dec: &mut Decoder<'_>) -> Result<KernelOp, DecodeError> {
    use code::*;
    let r = |dec: &mut Decoder<'_>| dec.read_u16();
    Ok(match dec.read_u8()? {
        LOAD => KernelOp::Load {
            dst: r(dec)?,
            input: dec.read_u8()?,
            field: dec.read_u8()?,
            lane: dec.read_u8()?,
            ty: read_lane(dec)?,
        },
        CAPTURE => KernelOp::Capture {
            dst: r(dec)?,
            slot: dec.read_u8()?,
        },
        CONST => KernelOp::Const {
            dst: r(dec)?,
            bits: dec.read_u64()?,
        },
        ARITH => {
            let dst = r(dec)?;
            let op = *ARITHS
                .get(usize::from(dec.read_u8()?))
                .ok_or_else(|| malformed(dec))?;
            let num = read_num(dec)?;
            KernelOp::Arith {
                dst,
                op: ArithOp::new(op, num),
                a: r(dec)?,
                b: r(dec)?,
            }
        }
        EQ => KernelOp::Eq {
            dst: r(dec)?,
            a: r(dec)?,
            b: r(dec)?,
            ty: read_lane(dec)?,
            ne: dec.read_bool()?,
        },
        NEG => KernelOp::Neg {
            dst: r(dec)?,
            src: r(dec)?,
            num: read_num(dec)?,
        },
        BIT_NOT => KernelOp::BitNot {
            dst: r(dec)?,
            src: r(dec)?,
            num: read_num(dec)?,
        },
        NOT => KernelOp::Not {
            dst: r(dec)?,
            src: r(dec)?,
        },
        CAST => KernelOp::Cast {
            dst: r(dec)?,
            src: r(dec)?,
            from: read_num(dec)?,
            to: read_num(dec)?,
        },
        SELECT => KernelOp::Select {
            dst: r(dec)?,
            cond: r(dec)?,
            a: r(dec)?,
            b: r(dec)?,
        },
        MATH => KernelOp::Math {
            dst: r(dec)?,
            f: *MATH_FNS
                .get(usize::from(dec.read_u8()?))
                .ok_or_else(|| malformed(dec))?,
            a: r(dec)?,
            b: r(dec)?,
        },
        STORE => KernelOp::Store {
            output: dec.read_u8()?,
            field: dec.read_u8()?,
            lane: dec.read_u8()?,
            src: r(dec)?,
            ty: read_lane(dec)?,
        },
        _ => return Err(malformed(dec)),
    })
}

/// A bound kernel's step.
#[derive(Debug, Clone, Copy)]
enum Step {
    Load {
        dst: u16,
        input: u8,
        offset: u32,
        scalar: Scalar,
    },
    Store {
        output: u8,
        offset: u32,
        scalar: Scalar,
        src: u16,
    },
    Op(KernelOp),
}

/// A kernel bound to its host's record layouts.
#[derive(Debug, Clone)]
pub struct BoundKernel {
    steps: Box<[Step]>,
    places: Box<[(u32, Scalar)]>,
    regs: u16,
    inputs: u8,
    outputs: u8,
    captures: Box<[CaptureLane]>,
    bill: Bill,
}

/// A kernel compiled to Rust by [`lower_systems`](crate::aot::lower_systems):
/// it runs `rows` rows as [`BoundKernel::run`] does, given the inputs and
/// outputs, the bound offset and storage kind of each load and store in the
/// kernel's op order, and the capture lanes; what the rows cost.
///
/// # Safety
///
/// As [`BoundKernel::run`]; the places are those of the kernel the code was
/// lowered from, bound.
pub type KernelCode = unsafe fn(
    usize,
    &[Rows<*const u8>],
    &[Rows<*mut u8>],
    &[(u32, Scalar)],
    &[u64],
) -> Result<u64, KernelFault>;

/// A fault a kernel raised: in which row, of what kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KernelFault {
    pub row: usize,
    pub kind: FaultKind,
}

/// A record view a kernel reads or writes: the first row's record and the
/// bytes from one row's to the next.
#[derive(Debug, Clone, Copy)]
pub struct Rows<P> {
    pub at: P,
    pub stride: usize,
}

/// The registers and capture lanes a run uses, kept between runs.
#[derive(Debug, Default)]
pub struct KernelScratch {
    regs: Vec<u64>,
    captures: Vec<u64>,
    /// The fuel the rows run since it was last taken cost.
    spent: u64,
}

impl KernelScratch {
    /// Takes the capture lanes `from` read, for a run beside its.
    pub fn share_captures(&mut self, from: &KernelScratch) {
        self.captures.clone_from(&from.captures);
    }

    /// The fuel the rows run since the last take cost, by the arms each
    /// took.
    pub fn take_spent(&mut self) -> u64 {
        core::mem::take(&mut self.spent)
    }
}

impl BoundKernel {
    /// What a row costs.
    pub fn bill(&self) -> &Bill {
        &self.bill
    }

    /// Whether every row run writes each of the first `size` bytes of its
    /// record of result `output`: its stores, each made every row, cover them.
    pub fn writes_whole(&self, output: u8, size: u32) -> bool {
        let Some(mut left) = 1u128.checked_shl(size).map(|b| b.wrapping_sub(1)) else {
            return false;
        };
        for step in self.steps.iter() {
            if let Step::Store {
                output: o,
                offset,
                scalar,
                ..
            } = *step
                && o == output
            {
                let bytes = 1u128
                    .checked_shl(scalar.size())
                    .map_or(u128::MAX, |b| b - 1);
                left &= !bytes.checked_shl(offset).unwrap_or(0);
            }
        }
        left == 0
    }

    pub fn inputs(&self) -> usize {
        usize::from(self.inputs)
    }

    pub fn outputs(&self) -> usize {
        usize::from(self.outputs)
    }

    /// Reads the capture lanes off a closure's captured values into
    /// `scratch`, for the runs that follow.
    pub fn capture(&self, scratch: &mut KernelScratch, values: &[Value]) -> Result<(), String> {
        scratch.captures.clear();
        for c in self.captures.iter() {
            let value = values
                .get(usize::from(c.capture))
                .ok_or_else(|| format!("no capture {}", c.capture))?;
            let value = match (c.lane, value) {
                (None, v) => v,
                (Some(l), Value::Agg(agg)) => agg
                    .fields
                    .get(usize::from(l))
                    .ok_or_else(|| format!("capture {} has no lane {l}", c.capture))?,
                (Some(_), _) => return Err(format!("capture {} is no vector", c.capture)),
            };
            let bits = match (c.ty, value) {
                (LaneTy::Bool | LaneTy::Int, Value::Int(v)) => *v as u64,
                (LaneTy::F32, Value::Float(f)) => u64::from((*f as f32).to_bits()),
                (LaneTy::F64, Value::Float(f)) => f.to_bits(),
                _ => return Err(format!("capture {} is no {:?}", c.capture, c.ty)),
            };
            scratch.captures.push(bits);
        }
        Ok(())
    }

    /// Runs over `rows` rows: row `r` of `inputs[i]` is the row's record
    /// `i`, its result's record `o` goes to row `r` of `outputs[o]`, which
    /// keeps the bytes of every lane no store writes; what they cost goes to
    /// `scratch`'s [`take_spent`](KernelScratch::take_spent). On a fault, the
    /// rows before the faulting one have been written, that one and the rest
    /// maybe in part.
    ///
    /// # Safety
    ///
    /// Each input holds `rows` records the kernel was bound to and each
    /// output room for as many, every load and store in bounds of its
    /// record and aligned for its scalar; the outputs overlap no input.
    pub unsafe fn run(
        &self,
        scratch: &mut KernelScratch,
        rows: usize,
        inputs: &[Rows<*const u8>],
        outputs: &[Rows<*mut u8>],
    ) -> Result<(), KernelFault> {
        assert!(inputs.len() >= self.inputs() && outputs.len() >= self.outputs());
        assert_eq!(
            scratch.captures.len(),
            self.captures.len(),
            "captures not read"
        );
        scratch.regs.resize(usize::from(self.regs) * BATCH, 0);
        let mut start = 0;
        while start < rows {
            let n = (rows - start).min(BATCH);
            // SAFETY: the caller's, for rows `start..start + n`.
            let done = unsafe { self.batch(scratch, start, n, inputs, outputs) };
            if done.is_err() {
                // Find the row-order first fault, a row at a time.
                for r in start..start + n {
                    // SAFETY: as above, for row `r`.
                    if let Err(kind) = unsafe { self.batch(scratch, r, 1, inputs, outputs) } {
                        return Err(KernelFault { row: r, kind });
                    }
                }
                return Err(KernelFault {
                    row: start,
                    kind: FaultKind::Internal,
                });
            }
            start += n;
        }
        Ok(())
    }

    /// [`run`](Self::run) through `code`, the kernel compiled to Rust.
    ///
    /// # Safety
    ///
    /// As [`run`](Self::run); `code` was lowered from this kernel.
    pub unsafe fn run_code(
        &self,
        code: KernelCode,
        scratch: &mut KernelScratch,
        rows: usize,
        inputs: &[Rows<*const u8>],
        outputs: &[Rows<*mut u8>],
    ) -> Result<(), KernelFault> {
        assert!(inputs.len() >= self.inputs() && outputs.len() >= self.outputs());
        assert_eq!(
            scratch.captures.len(),
            self.captures.len(),
            "captures not read"
        );
        // SAFETY: the caller's.
        let spent = unsafe { code(rows, inputs, outputs, &self.places, &scratch.captures) }?;
        scratch.spent += spent;
        Ok(())
    }

    /// Runs rows `start..start + n`, `n` at most [`BATCH`].
    ///
    /// # Safety
    ///
    /// As [`run`](Self::run), for those rows.
    unsafe fn batch(
        &self,
        scratch: &mut KernelScratch,
        start: usize,
        n: usize,
        inputs: &[Rows<*const u8>],
        outputs: &[Rows<*mut u8>],
    ) -> Result<(), FaultKind> {
        let regs = scratch.regs.as_mut_ptr();
        let caps = &scratch.captures;
        // SAFETY: a verified kernel names registers below `self.regs`, each
        // a `BATCH`-row span of `scratch.regs`; a step's destination is
        // never one of its sources.
        let reg = |r: u16| unsafe { regs.add(usize::from(r) * BATCH) };
        // SAFETY: as above: `n` lanes of one register, read while no step
        // writes it.
        let lanes = |r: u16| unsafe { core::slice::from_raw_parts(reg(r), n) };
        // SAFETY: as above: the step's destination, which none of its
        // sources aliases.
        let out = |r: u16| unsafe { core::slice::from_raw_parts_mut(reg(r), n) };
        for step in self.steps.iter() {
            match *step {
                Step::Load {
                    dst,
                    input,
                    offset,
                    scalar,
                } => {
                    let rows = inputs[usize::from(input)];
                    // SAFETY: the caller's: rows `start..start + n` of the
                    // input, the lane in bounds and aligned.
                    let base = unsafe { rows.at.add(start * rows.stride + offset as usize) };
                    let d = out(dst);
                    // SAFETY: as for `base`: each of the `n` rows from it,
                    // `rows.stride` apart, holds the lane's `scalar`.
                    unsafe { load(d, base, rows.stride, scalar) };
                }
                Step::Store {
                    output,
                    offset,
                    scalar,
                    src,
                } => {
                    let rows = outputs[usize::from(output)];
                    // SAFETY: as for a load, in the output.
                    let base = unsafe { rows.at.add(start * rows.stride + offset as usize) };
                    // SAFETY: as for `base`: each of the `n` rows from it,
                    // `rows.stride` apart, has room for the lane's `scalar`.
                    unsafe { store(lanes(src), base, rows.stride, scalar) };
                }
                Step::Op(op) => op_lanes(op, n, caps, &lanes, &out)?,
            }
        }
        let mut spent = u64::from(self.bill.base) * n as u64;
        for &(r, units) in self.bill.arms.iter() {
            let taken = lanes(r).iter().filter(|&&v| v != 0).count();
            spent += u64::from(units) * taken as u64;
        }
        scratch.spent += spent;
        Ok(())
    }
}

/// Loads `d.len()` lanes, `stride` apart from `base`.
///
/// # Safety
///
/// For each `i` below `d.len()`, `base + i * stride` lies in the allocation
/// `base` points into and holds a `scalar`.
#[inline]
unsafe fn load(d: &mut [u64], base: *const u8, stride: usize, scalar: Scalar) {
    for (i, d) in d.iter_mut().enumerate() {
        // SAFETY: the caller's: lane `i` is in bounds and holds a `scalar`.
        *d = unsafe { lane::load(base.add(i * stride), scalar) };
    }
}

/// Stores `s`, `stride` apart from `base`.
///
/// # Safety
///
/// For each `i` below `s.len()`, `base + i * stride` lies in the allocation
/// `base` points into, has room for a `scalar` and is not read through `s`.
#[inline]
unsafe fn store(s: &[u64], base: *mut u8, stride: usize, scalar: Scalar) {
    for (i, &v) in s.iter().enumerate() {
        // SAFETY: the caller's: lane `i` is in bounds with room for a
        // `scalar`.
        unsafe { lane::store(base.add(i * stride), scalar, v) };
    }
}

/// One lane's operations, which the interpreter runs over many lanes and
/// the code [`lower_systems`](crate::aot::lower_systems) writes for a kernel
/// calls row by row: the same functions, so both compute the same bits.
pub mod lane {
    use super::{LaneTy, MathFn, Scalar};
    use crate::arith;
    #[cfg(not(feature = "std"))]
    #[allow(unused_imports)]
    use crate::float::FloatMath;
    use crate::op::{Arith, ArithOp, Num};
    use crate::value::Value;
    use crate::vm::FaultKind;

    /// The `F32` a lane holds.
    #[inline(always)]
    pub fn f32_of(v: u64) -> f32 {
        f32::from_bits(v as u32)
    }

    /// The lane holding an `F32`.
    #[inline(always)]
    pub fn bits32(f: f32) -> u64 {
        u64::from(f.to_bits())
    }

    /// The `F64` a lane holds.
    #[inline(always)]
    pub fn f64_of(v: u64) -> f64 {
        f64::from_bits(v)
    }

    /// The float value of a lane of `num`, as the bytecode holds it.
    #[inline(always)]
    pub fn float_of(num: Num, v: u64) -> f64 {
        if num == Num::F32 {
            f64::from(f32_of(v))
        } else {
            f64::from_bits(v)
        }
    }

    /// The lane of a float value of `num`.
    #[inline(always)]
    pub fn lane_of(num: Num, f: f64) -> u64 {
        if num == Num::F32 {
            bits32(f as f32)
        } else {
            f.to_bits()
        }
    }

    /// The lane stored at `at` as `scalar`.
    ///
    /// # Safety
    ///
    /// `at` holds a `scalar`.
    #[inline(always)]
    pub unsafe fn load(at: *const u8, scalar: Scalar) -> u64 {
        // SAFETY: the caller's.
        unsafe {
            match scalar {
                Scalar::Bool => u64::from(at.read() != 0),
                Scalar::I32 => i64::from(at.cast::<i32>().read_unaligned()) as u64,
                Scalar::U32 | Scalar::F32 => u64::from(at.cast::<u32>().read_unaligned()),
                Scalar::I64 | Scalar::U64 | Scalar::F64 => at.cast::<u64>().read_unaligned(),
            }
        }
    }

    /// Stores the lane `v` at `at` as `scalar`.
    ///
    /// # Safety
    ///
    /// `at` has room for a `scalar`.
    #[inline(always)]
    pub unsafe fn store(at: *mut u8, scalar: Scalar, v: u64) {
        // SAFETY: the caller's.
        unsafe {
            match scalar {
                Scalar::Bool => at.write(u8::from(v != 0)),
                Scalar::I32 | Scalar::U32 | Scalar::F32 => {
                    at.cast::<u32>().write_unaligned(v as u32)
                }
                Scalar::I64 | Scalar::U64 | Scalar::F64 => at.cast::<u64>().write_unaligned(v),
            }
        }
    }

    /// `a op b`.
    #[inline(always)]
    pub fn arith(op: ArithOp, a: u64, b: u64) -> Result<u64, FaultKind> {
        let num = op.num();
        match (num, op.op()) {
            (Num::F32, Arith::Add) => Ok(bits32(f32_of(a) + f32_of(b))),
            (Num::F32, Arith::Sub) => Ok(bits32(f32_of(a) - f32_of(b))),
            (Num::F32, Arith::Mul) => Ok(bits32(f32_of(a) * f32_of(b))),
            (Num::F32, Arith::Div) => Ok(bits32(f32_of(a) / f32_of(b))),
            (Num::F64, Arith::Add) => Ok((f64_of(a) + f64_of(b)).to_bits()),
            (Num::F64, Arith::Sub) => Ok((f64_of(a) - f64_of(b)).to_bits()),
            (Num::F64, Arith::Mul) => Ok((f64_of(a) * f64_of(b)).to_bits()),
            (Num::F64, Arith::Div) => Ok((f64_of(a) / f64_of(b)).to_bits()),
            (_, Arith::Rem) if num.is_float() => {
                Ok(lane_of(num, float_of(num, a) % float_of(num, b)))
            }
            (_, Arith::Lt) if num.is_float() => Ok(u64::from(float_of(num, a) < float_of(num, b))),
            (_, Arith::Le) if num.is_float() => Ok(u64::from(float_of(num, a) <= float_of(num, b))),
            (_, Arith::Add | Arith::Sub | Arith::Mul) => {
                let (x, y) = (arith::wide(num, a as i64), arith::wide(num, b as i64));
                let r = match op.op() {
                    Arith::Add => x + y,
                    Arith::Sub => x - y,
                    // Two `U64` operands can multiply past `i128`.
                    _ => x.checked_mul(y).ok_or(FaultKind::Overflow)?,
                };
                arith::fit(num, r)
                    .map(|v| v as u64)
                    .ok_or(FaultKind::Overflow)
            }
            _ => arith::binary(op, &Value::Int(a as i64), &Value::Int(b as i64))?
                .as_int()
                .map(|v| v as u64)
                .ok_or(FaultKind::Internal),
        }
    }

    /// `a == b` (`!=` when `ne`) of lanes of `ty`.
    #[inline(always)]
    pub fn eq(ty: LaneTy, ne: bool, a: u64, b: u64) -> u64 {
        let same = match ty {
            LaneTy::F32 => f32_of(a) == f32_of(b),
            LaneTy::F64 => f64_of(a) == f64_of(b),
            LaneTy::Bool | LaneTy::Int => a == b,
        };
        u64::from(same != ne)
    }

    /// `-v` at `num`.
    #[inline(always)]
    pub fn neg(num: Num, v: u64) -> Result<u64, FaultKind> {
        match num {
            Num::F32 => Ok(bits32(-f32_of(v))),
            Num::F64 => Ok((-f64_of(v)).to_bits()),
            _ => arith::neg(num, &Value::Int(v as i64))?
                .as_int()
                .map(|v| v as u64)
                .ok_or(FaultKind::Internal),
        }
    }

    /// The bitwise complement of `v` at `num`.
    #[inline(always)]
    pub fn bit_not(num: Num, v: u64) -> Result<u64, FaultKind> {
        arith::bit_not(num, &Value::Int(v as i64))?
            .as_int()
            .map(|v| v as u64)
            .ok_or(FaultKind::Internal)
    }

    /// `!v` of a `Bool`.
    #[inline(always)]
    pub fn not(v: u64) -> u64 {
        u64::from(v == 0)
    }

    /// `v as to`.
    #[inline(always)]
    pub fn cast(from: Num, to: Num, v: u64) -> Result<u64, FaultKind> {
        let v = if from.is_float() {
            Value::Float(float_of(from, v))
        } else {
            Value::Int(v as i64)
        };
        match arith::cast(from, to, &v)? {
            Value::Float(f) => Ok(lane_of(to, f)),
            Value::Int(v) => Ok(v as u64),
            _ => Err(FaultKind::Internal),
        }
    }

    /// `f(a)` or `f(a, b)`.
    #[inline(always)]
    pub fn math(f: MathFn, a: u64, b: u64) -> u64 {
        match f {
            MathFn::SqrtF32 => bits32(f32_of(a).sqrt()),
            MathFn::SqrtF64 => f64_of(a).sqrt().to_bits(),
            MathFn::AbsF64 => a & !(1u64 << 63),
            MathFn::FloorF64 => f64_of(a).floor().to_bits(),
            MathFn::RoundF64 => f64_of(a).round().to_bits(),
            MathFn::MinF64 => f64_of(a).min(f64_of(b)).to_bits(),
            MathFn::MaxF64 => f64_of(a).max(f64_of(b)).to_bits(),
            MathFn::SinF64 => libm::sin(f64_of(a)).to_bits(),
            MathFn::CosF64 => libm::cos(f64_of(a)).to_bits(),
            MathFn::TanF64 => libm::tan(f64_of(a)).to_bits(),
            MathFn::AtanF64 => libm::atan(f64_of(a)).to_bits(),
            MathFn::Atan2F64 => libm::atan2(f64_of(a), f64_of(b)).to_bits(),
            MathFn::ExpF64 => libm::exp(f64_of(a)).to_bits(),
            MathFn::LogF64 => libm::log(f64_of(a)).to_bits(),
            MathFn::PowF64 => libm::pow(f64_of(a), f64_of(b)).to_bits(),
            MathFn::HypotF64 => libm::hypot(f64_of(a), f64_of(b)).to_bits(),
        }
    }

    /// `if cond { a } else { b }`.
    #[inline(always)]
    pub fn select(cond: u64, a: u64, b: u64) -> u64 {
        if cond != 0 { a } else { b }
    }
}

/// Runs one operation over `n` lanes.
#[inline]
fn op_lanes<'r>(
    op: KernelOp,
    n: usize,
    caps: &[u64],
    lanes: &impl Fn(u16) -> &'r [u64],
    out: &impl Fn(u16) -> &'r mut [u64],
) -> Result<(), FaultKind> {
    use lane::{bits32, f32_of, f64_of};
    macro_rules! zip2 {
        ($d:expr, $a:expr, $b:expr, |$x:ident, $y:ident| $e:expr) => {{
            let (d, a, b) = ($d, $a, $b);
            for i in 0..n {
                let ($x, $y) = (a[i], b[i]);
                d[i] = $e;
            }
        }};
    }
    match op {
        KernelOp::Capture { dst, slot } => out(dst).fill(caps[usize::from(slot)]),
        KernelOp::Const { dst, bits } => out(dst).fill(bits),
        KernelOp::Arith { dst, op, a, b } => {
            let (d, x, y) = (out(dst), lanes(a), lanes(b));
            // The common float operations as plain loops the compiler
            // vectorizes; the rest lane by lane.
            match (op.num(), op.op()) {
                (Num::F32, Arith::Add) => zip2!(d, x, y, |p, q| bits32(f32_of(p) + f32_of(q))),
                (Num::F32, Arith::Sub) => zip2!(d, x, y, |p, q| bits32(f32_of(p) - f32_of(q))),
                (Num::F32, Arith::Mul) => zip2!(d, x, y, |p, q| bits32(f32_of(p) * f32_of(q))),
                (Num::F32, Arith::Div) => zip2!(d, x, y, |p, q| bits32(f32_of(p) / f32_of(q))),
                (Num::F64, Arith::Add) => zip2!(d, x, y, |p, q| (f64_of(p) + f64_of(q)).to_bits()),
                (Num::F64, Arith::Sub) => zip2!(d, x, y, |p, q| (f64_of(p) - f64_of(q)).to_bits()),
                (Num::F64, Arith::Mul) => zip2!(d, x, y, |p, q| (f64_of(p) * f64_of(q)).to_bits()),
                (Num::F64, Arith::Div) => zip2!(d, x, y, |p, q| (f64_of(p) / f64_of(q)).to_bits()),
                _ => {
                    let mut bad = None;
                    for i in 0..n {
                        match lane::arith(op, x[i], y[i]) {
                            Ok(v) => d[i] = v,
                            Err(k) => bad = Some(k),
                        }
                    }
                    if let Some(k) = bad {
                        return Err(k);
                    }
                }
            }
        }
        KernelOp::Eq { dst, a, b, ty, ne } => {
            zip2!(out(dst), lanes(a), lanes(b), |p, q| lane::eq(ty, ne, p, q))
        }
        KernelOp::Neg { dst, src, num } => {
            let (d, s) = (out(dst), lanes(src));
            for i in 0..n {
                d[i] = lane::neg(num, s[i])?;
            }
        }
        KernelOp::BitNot { dst, src, num } => {
            let (d, s) = (out(dst), lanes(src));
            for i in 0..n {
                d[i] = lane::bit_not(num, s[i])?;
            }
        }
        KernelOp::Not { dst, src } => {
            let (d, s) = (out(dst), lanes(src));
            for i in 0..n {
                d[i] = lane::not(s[i]);
            }
        }
        KernelOp::Cast { dst, src, from, to } => {
            let (d, s) = (out(dst), lanes(src));
            for i in 0..n {
                d[i] = lane::cast(from, to, s[i])?;
            }
        }
        KernelOp::Select { dst, cond, a, b } => {
            let (d, c, x, y) = (out(dst), lanes(cond), lanes(a), lanes(b));
            for i in 0..n {
                d[i] = lane::select(c[i], x[i], y[i]);
            }
        }
        KernelOp::Math { dst, f, a, b } => {
            let (d, x) = (out(dst), lanes(a));
            let y = if f.binary() { lanes(b) } else { x };
            zip2!(d, x, y, |p, q| lane::math(f, p, q))
        }
        KernelOp::Load { .. } | KernelOp::Store { .. } => return Err(FaultKind::Internal),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `out.x = a.x + a.y * k; out.flag = a.x < 0` over records of
    /// `{ x: F32, y: F32, flag: Bool }`.
    fn kernel() -> Kernel {
        Kernel {
            chunk: 0,
            inputs: 1,
            outputs: 1,
            captures: [CaptureLane {
                capture: 0,
                lane: None,
                ty: LaneTy::F32,
            }]
            .into(),
            regs: 7,
            ops: [
                KernelOp::Load {
                    dst: 0,
                    input: 0,
                    field: 0,
                    lane: 0,
                    ty: LaneTy::F32,
                },
                KernelOp::Load {
                    dst: 1,
                    input: 0,
                    field: 1,
                    lane: 0,
                    ty: LaneTy::F32,
                },
                KernelOp::Capture { dst: 2, slot: 0 },
                KernelOp::Arith {
                    dst: 3,
                    op: ArithOp::new(Arith::Mul, Num::F32),
                    a: 1,
                    b: 2,
                },
                KernelOp::Arith {
                    dst: 4,
                    op: ArithOp::new(Arith::Add, Num::F32),
                    a: 0,
                    b: 3,
                },
                KernelOp::Const { dst: 5, bits: 0 },
                KernelOp::Arith {
                    dst: 6,
                    op: ArithOp::new(Arith::Lt, Num::F32),
                    a: 0,
                    b: 5,
                },
                KernelOp::Store {
                    output: 0,
                    field: 0,
                    lane: 0,
                    src: 4,
                    ty: LaneTy::F32,
                },
                KernelOp::Store {
                    output: 0,
                    field: 2,
                    lane: 0,
                    src: 6,
                    ty: LaneTy::Bool,
                },
            ]
            .into(),
            // Five units a row, three more on a row whose `x` is negative.
            bill: Bill {
                base: 5,
                arms: [(6, 3)].into(),
            },
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Rec {
        x: f32,
        y: f32,
        flag: bool,
    }

    fn bound(k: &Kernel) -> BoundKernel {
        k.bind(|_, field, _| match field {
            0 => Some((0, Scalar::F32)),
            1 => Some((4, Scalar::F32)),
            2 => Some((8, Scalar::Bool)),
            _ => None,
        })
        .unwrap()
    }

    #[test]
    fn a_lane_product_past_u64_overflows() {
        let mul = ArithOp::new(Arith::Mul, Num::U64);
        assert_eq!(lane::arith(mul, u64::MAX, 1), Ok(u64::MAX));
        assert_eq!(
            lane::arith(mul, u64::MAX, u64::MAX),
            Err(FaultKind::Overflow)
        );
        assert_eq!(
            lane::arith(mul, u64::MAX, (1 << 63) + 1),
            Err(FaultKind::Overflow)
        );
    }

    #[test]
    fn a_kernel_writes_a_record_whole_only_when_its_stores_cover_every_byte() {
        let b = bound(&kernel());
        // `x` at 0..4 and `flag` at 8: `y` and the padding are not stored.
        assert!(b.writes_whole(0, 4));
        assert!(!b.writes_whole(0, 9));
        assert!(!b.writes_whole(0, size_of::<Rec>() as u32));
        assert!(!b.writes_whole(1, 4));
        assert!(!b.writes_whole(0, 200));
    }

    #[test]
    fn a_kernel_runs_over_every_row_as_the_bytecode_computes() {
        let k = kernel();
        k.verify(1).unwrap();
        let b = bound(&k);
        let rows: Vec<Rec> = (0..200)
            .map(|i| Rec {
                x: i as f32 - 100.5,
                y: i as f32 * 0.1,
                flag: false,
            })
            .collect();
        let mut out = rows.clone();
        let mut scratch = KernelScratch::default();
        b.capture(&mut scratch, &[Value::Float(f64::from(0.3f32))])
            .unwrap();
        let stride = core::mem::size_of::<Rec>();
        // SAFETY: 200 records each side, distinct.
        unsafe {
            b.run(
                &mut scratch,
                rows.len(),
                &[Rows {
                    at: rows.as_ptr().cast(),
                    stride,
                }],
                &[Rows {
                    at: out.as_mut_ptr().cast(),
                    stride,
                }],
            )
        }
        .unwrap();
        for (r, o) in rows.iter().zip(&out) {
            // The bytecode's: each F32 operation in f64, rounded.
            let m = (f64::from(r.y) * f64::from(0.3f32)) as f32;
            let x = (f64::from(r.x) + f64::from(m)) as f32;
            assert_eq!(o.x.to_bits(), x.to_bits());
            assert_eq!(o.y, r.y, "a lane no store writes keeps its bytes");
            assert_eq!(o.flag, r.x < 0.0);
        }
        // A row pays for the arm it takes alone.
        let negative = rows.iter().filter(|r| r.x < 0.0).count() as u64;
        assert!(negative > 0 && negative < rows.len() as u64);
        assert_eq!(scratch.take_spent(), 5 * rows.len() as u64 + 3 * negative);
        assert_eq!(scratch.take_spent(), 0, "taken");
        assert_eq!(b.bill().most(), 8);
    }

    #[test]
    fn a_fault_is_the_first_rows_in_row_order() {
        // r2 = a / b (I64), r3 = a + a: row 3 overflows the add, row 5
        // divides by zero; the division comes first, but row 3 first.
        let k = Kernel {
            chunk: 0,
            inputs: 1,
            outputs: 0,
            captures: [].into(),
            regs: 4,
            ops: [
                KernelOp::Load {
                    dst: 0,
                    input: 0,
                    field: 0,
                    lane: 0,
                    ty: LaneTy::Int,
                },
                KernelOp::Load {
                    dst: 1,
                    input: 0,
                    field: 1,
                    lane: 0,
                    ty: LaneTy::Int,
                },
                KernelOp::Arith {
                    dst: 2,
                    op: ArithOp::new(Arith::Div, Num::I64),
                    a: 0,
                    b: 1,
                },
                KernelOp::Arith {
                    dst: 3,
                    op: ArithOp::new(Arith::Add, Num::I64),
                    a: 0,
                    b: 0,
                },
            ]
            .into(),
            bill: Bill::default(),
        };
        k.verify(0).unwrap();
        let b = k
            .bind(|_, f, _| Some((u32::from(f) * 8, Scalar::I64)))
            .unwrap();
        let mut rows = [[1i64, 1]; 8];
        rows[3] = [i64::MAX, 1];
        rows[5] = [1, 0];
        let mut scratch = KernelScratch::default();
        b.capture(&mut scratch, &[]).unwrap();
        // SAFETY: eight records of two `i64`s.
        let fault = unsafe {
            b.run(
                &mut scratch,
                rows.len(),
                &[Rows {
                    at: rows.as_ptr().cast(),
                    stride: 16,
                }],
                &[],
            )
        };
        assert_eq!(
            fault,
            Err(KernelFault {
                row: 3,
                kind: FaultKind::Overflow
            })
        );
    }

    #[test]
    fn verify_refuses_a_read_before_a_write_and_a_second_write() {
        let mut k = kernel();
        k.ops.swap(0, 3);
        assert!(k.verify(1).is_err());
        let mut k = kernel();
        k.ops[1] = KernelOp::Load {
            dst: 0,
            input: 0,
            field: 1,
            lane: 0,
            ty: LaneTy::F32,
        };
        assert!(k.verify(1).is_err());
        assert!(kernel().verify(0).is_err(), "a capture the closure lacks");
    }

    #[test]
    fn a_kernel_round_trips_through_its_encoding() {
        let k = kernel();
        let mut enc = Encoder::new();
        k.encode(&mut enc);
        let bytes = enc.into_bytes();
        let mut dec = Decoder::new(&bytes);
        assert_eq!(Kernel::decode(&mut dec).unwrap(), k);
    }

    #[test]
    fn binding_refuses_a_field_of_another_kind() {
        let err = kernel().bind(|_, _, _| Some((0, Scalar::I32))).unwrap_err();
        assert!(err.contains("F32"), "{err}");
    }
}
