//! Value-level SPIR-V lowering both shader generators share: scalar and
//! vector types, splats, conversions, arithmetic and comparisons, and the
//! lane-wise math of GLSL.std.450.
//!
//! Lowering rules that keep the Vulkan code's meaning that of the WGSL the
//! other backends read: integer division and remainder never divide by zero
//! or overflow (the divisor becomes 1), a float converted to an integer is
//! clamped into its range first, integer `clamp` is max-then-min, and `!=` on
//! floats is unordered (true for NaN).

use viso_spirv::*;

/// A lane type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    Bool,
    I32,
    U32,
    F32,
}

/// A scalar (`n == 1`) or vector value type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VTy {
    pub lane: Lane,
    pub n: u8,
}

impl VTy {
    pub const fn new(lane: Lane, n: u8) -> VTy {
        VTy { lane, n }
    }
    pub const fn scalar(lane: Lane) -> VTy {
        VTy { lane, n: 1 }
    }
    pub const fn with_lanes(self, n: u8) -> VTy {
        VTy { lane: self.lane, n }
    }
    pub const fn is_vector(self) -> bool {
        self.n > 1
    }
}

/// An arithmetic, bitwise or logical operator, shared by both IRs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// The lane type's id.
pub(crate) fn lane_id(m: &mut Module, l: Lane) -> u32 {
    match l {
        Lane::Bool => m.type_bool(),
        Lane::I32 => m.type_i32(),
        Lane::U32 => m.type_u32(),
        Lane::F32 => m.type_f32(),
    }
}

/// The value type's id.
pub(crate) fn ty_id(m: &mut Module, t: VTy) -> u32 {
    let s = lane_id(m, t.lane);
    if t.n == 1 {
        s
    } else {
        m.type_vector(s, u32::from(t.n))
    }
}

/// The constant `v` as a scalar of `lane`.
pub(crate) fn const_num(m: &mut Module, lane: Lane, v: f64) -> u32 {
    match lane {
        Lane::Bool => m.const_bool(v != 0.0),
        Lane::I32 => m.const_i32(v as i32),
        Lane::U32 => m.const_u32(v as u32),
        Lane::F32 => m.const_f32(v as f32),
    }
}

/// The constant `v` in every lane of `t`.
pub(crate) fn const_splat(m: &mut Module, t: VTy, v: f64) -> u32 {
    let s = const_num(m, t.lane, v);
    if t.n == 1 {
        return s;
    }
    let ty = ty_id(m, t);
    m.const_composite(ty, &vec![s; usize::from(t.n)])
}

/// Scalar `id` of lane `lane` spread to `n` lanes; a constant stays one.
pub(crate) fn splat(m: &mut Module, f: &mut Func, id: u32, lane: Lane, n: u8) -> u32 {
    if n == 1 {
        return id;
    }
    let ty = ty_id(m, VTy::new(lane, n));
    let parts = vec![id; usize::from(n)];
    if m.is_constant(id) {
        m.const_composite(ty, &parts)
    } else {
        f.construct(m, ty, &parts)
    }
}

/// `id` of type `from` widened to `to`'s lanes when it is a scalar.
pub(crate) fn widen(m: &mut Module, f: &mut Func, id: u32, from: VTy, to: VTy) -> u32 {
    if from.n == 1 && to.n > 1 {
        splat(m, f, id, from.lane, to.n)
    } else {
        id
    }
}

/// `id` of type `from` converted lane by lane to `to`'s lane type.
pub(crate) fn convert(m: &mut Module, f: &mut Func, id: u32, from: VTy, to: VTy) -> u32 {
    let id = widen(m, f, id, from, to);
    let from = from.with_lanes(to.n);
    if from.lane == to.lane {
        return id;
    }
    let ty = ty_id(m, to);
    match (from.lane, to.lane) {
        (Lane::F32, Lane::I32 | Lane::U32) => {
            // Saturate into the target's range: the largest float below
            // 2^31 (2^32) and the least at or above -2^31 (0).
            let (lo, hi) = if to.lane == Lane::I32 {
                (-2_147_483_648.0, 2_147_483_520.0)
            } else {
                (0.0, 4_294_967_040.0)
            };
            let fty = ty_id(m, from);
            let lo = const_splat(m, from, lo);
            let hi = const_splat(m, from, hi);
            let c = f.ext(m, fty, GL_F_CLAMP, &[id, lo, hi]);
            let op = if to.lane == Lane::I32 {
                OP_CONVERT_F_TO_S
            } else {
                OP_CONVERT_F_TO_U
            };
            f.op(m, op, ty, &[c])
        }
        (Lane::I32, Lane::F32) => f.op(m, OP_CONVERT_S_TO_F, ty, &[id]),
        (Lane::U32, Lane::F32) => f.op(m, OP_CONVERT_U_TO_F, ty, &[id]),
        (Lane::I32, Lane::U32) | (Lane::U32, Lane::I32) => f.op(m, OP_BITCAST, ty, &[id]),
        (Lane::Bool, _) => {
            let one = const_splat(m, to, 1.0);
            let zero = const_splat(m, to, 0.0);
            f.op(m, OP_SELECT, ty, &[id, one, zero])
        }
        (_, Lane::Bool) => {
            let zero = const_splat(m, from, 0.0);
            let op = if from.lane == Lane::F32 {
                OP_F_UNORD_NOT_EQUAL
            } else {
                OP_I_NOT_EQUAL
            };
            f.op(m, op, ty, &[id, zero])
        }
        _ => id,
    }
}

/// `x op y`, each of its own type, giving `res`: a scalar operand beside a
/// vector one is spread to its lanes (a shift amount to unsigned lanes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn binary(
    m: &mut Module,
    f: &mut Func,
    op: Op,
    x: u32,
    xt: VTy,
    y: u32,
    yt: VTy,
    res: VTy,
) -> u32 {
    let rty = ty_id(m, res);
    match op {
        Op::And => return f.op(m, OP_LOGICAL_AND, rty, &[x, y]),
        Op::Or => return f.op(m, OP_LOGICAL_OR, rty, &[x, y]),
        Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
            return compare(m, f, op, x, y, xt, res);
        }
        Op::Shl | Op::Shr => {
            let y = widen(m, f, y, yt, res);
            let code = match (op, res.lane) {
                (Op::Shl, _) => OP_SHIFT_LEFT_LOGICAL,
                (_, Lane::I32) => OP_SHIFT_RIGHT_ARITHMETIC,
                _ => OP_SHIFT_RIGHT_LOGICAL,
            };
            return f.op(m, code, rty, &[x, y]);
        }
        _ => {}
    }
    // A float vector times a float scalar has its own instruction.
    if op == Op::Mul && res.lane == Lane::F32 && res.is_vector() && (xt.n == 1) != (yt.n == 1) {
        let (v, s) = if xt.n == 1 { (y, x) } else { (x, y) };
        return f.op(m, OP_VECTOR_TIMES_SCALAR, rty, &[v, s]);
    }
    let x = widen(m, f, x, xt, res);
    let y = widen(m, f, y, yt, res);
    let float = res.lane == Lane::F32;
    let signed = res.lane == Lane::I32;
    let code = match op {
        Op::Add if float => OP_F_ADD,
        Op::Add => OP_I_ADD,
        Op::Sub if float => OP_F_SUB,
        Op::Sub => OP_I_SUB,
        Op::Mul if float => OP_F_MUL,
        Op::Mul => OP_I_MUL,
        Op::Div if float => OP_F_DIV,
        Op::Rem if float => OP_F_REM,
        Op::Div | Op::Rem => {
            let y = safe_divisor(m, f, x, y, res);
            let code = match (op, signed) {
                (Op::Div, true) => OP_S_DIV,
                (Op::Div, false) => OP_U_DIV,
                (_, true) => OP_S_REM,
                (_, false) => OP_U_MOD,
            };
            return f.op(m, code, rty, &[x, y]);
        }
        Op::BitAnd => OP_BITWISE_AND,
        Op::BitOr => OP_BITWISE_OR,
        Op::BitXor => OP_BITWISE_XOR,
        _ => unreachable!("handled above"),
    };
    f.op(m, code, rty, &[x, y])
}

/// The divisor `y` of `x / y`, 1 where it is zero or (signed) where the
/// quotient overflows; a constant divisor is taken as it is.
fn safe_divisor(m: &mut Module, f: &mut Func, x: u32, y: u32, t: VTy) -> u32 {
    if m.is_constant(y) {
        return y;
    }
    let bt = ty_id(m, VTy::new(Lane::Bool, t.n));
    let ty = ty_id(m, t);
    let zero = const_splat(m, t, 0.0);
    let one = const_splat(m, t, 1.0);
    let mut bad = f.op(m, OP_I_EQUAL, bt, &[y, zero]);
    if t.lane == Lane::I32 {
        let min = const_splat(m, t, f64::from(i32::MIN));
        let neg = const_splat(m, t, -1.0);
        let a = f.op(m, OP_I_EQUAL, bt, &[x, min]);
        let b = f.op(m, OP_I_EQUAL, bt, &[y, neg]);
        let ovf = f.op(m, OP_LOGICAL_AND, bt, &[a, b]);
        bad = f.op(m, OP_LOGICAL_OR, bt, &[bad, ovf]);
    }
    f.op(m, OP_SELECT, ty, &[bad, one, y])
}

/// A scalar comparison of `x` and `y`, both of `t`.
fn compare(m: &mut Module, f: &mut Func, op: Op, x: u32, y: u32, t: VTy, res: VTy) -> u32 {
    let rty = ty_id(m, res);
    let code = match (t.lane, op) {
        (Lane::Bool, Op::Eq) => OP_LOGICAL_EQUAL,
        (Lane::Bool, _) => OP_LOGICAL_NOT_EQUAL,
        (Lane::F32, Op::Eq) => OP_F_ORD_EQUAL,
        (Lane::F32, Op::Ne) => OP_F_UNORD_NOT_EQUAL,
        (Lane::F32, Op::Lt) => OP_F_ORD_LESS_THAN,
        (Lane::F32, Op::Le) => OP_F_ORD_LESS_THAN_EQUAL,
        (Lane::F32, Op::Gt) => OP_F_ORD_GREATER_THAN,
        (Lane::F32, _) => OP_F_ORD_GREATER_THAN_EQUAL,
        (_, Op::Eq) => OP_I_EQUAL,
        (_, Op::Ne) => OP_I_NOT_EQUAL,
        (Lane::I32, Op::Lt) => OP_S_LESS_THAN,
        (Lane::I32, Op::Le) => OP_S_LESS_THAN_EQUAL,
        (Lane::I32, Op::Gt) => OP_S_GREATER_THAN,
        (Lane::I32, _) => OP_S_GREATER_THAN_EQUAL,
        (_, Op::Lt) => OP_U_LESS_THAN,
        (_, Op::Le) => OP_U_LESS_THAN_EQUAL,
        (_, Op::Gt) => OP_U_GREATER_THAN,
        (_, _) => OP_U_GREATER_THAN_EQUAL,
    };
    f.op(m, code, rty, &[x, y])
}

/// `-x`.
pub(crate) fn negate(m: &mut Module, f: &mut Func, x: u32, t: VTy) -> u32 {
    let ty = ty_id(m, t);
    let op = if t.lane == Lane::F32 {
        OP_F_NEGATE
    } else {
        OP_S_NEGATE
    };
    f.op(m, op, ty, &[x])
}

/// `c ? a : b` of type `t`, a scalar condition spread to its lanes.
pub(crate) fn select(m: &mut Module, f: &mut Func, c: u32, a: u32, b: u32, t: VTy) -> u32 {
    let c = splat(m, f, c, Lane::Bool, t.n);
    let ty = ty_id(m, t);
    f.op(m, OP_SELECT, ty, &[c, a, b])
}

/// `min` / `max` of `x` and `y` of `t`.
pub(crate) fn min_max(m: &mut Module, f: &mut Func, max: bool, x: u32, y: u32, t: VTy) -> u32 {
    let ty = ty_id(m, t);
    let which = match (t.lane, max) {
        (Lane::F32, false) => GL_F_MIN,
        (Lane::F32, true) => GL_F_MAX,
        (Lane::I32, false) => GL_S_MIN,
        (Lane::I32, true) => GL_S_MAX,
        (_, false) => GL_U_MIN,
        (_, true) => GL_U_MAX,
    };
    f.ext(m, ty, which, &[x, y])
}

/// `clamp(x, lo, hi)` of `t`: `FClamp` for floats, max-then-min for integers.
pub(crate) fn clamp(m: &mut Module, f: &mut Func, x: u32, lo: u32, hi: u32, t: VTy) -> u32 {
    if t.lane == Lane::F32 {
        let ty = ty_id(m, t);
        return f.ext(m, ty, GL_F_CLAMP, &[x, lo, hi]);
    }
    let a = min_max(m, f, true, x, lo, t);
    min_max(m, f, false, a, hi, t)
}

/// `abs(x)` of `t`: unsigned lanes are their own.
pub(crate) fn abs(m: &mut Module, f: &mut Func, x: u32, t: VTy) -> u32 {
    let ty = ty_id(m, t);
    match t.lane {
        Lane::F32 => f.ext(m, ty, GL_F_ABS, &[x]),
        Lane::I32 => f.ext(m, ty, GL_S_ABS, &[x]),
        _ => x,
    }
}

/// `sign(x)` of `t`.
pub(crate) fn sign(m: &mut Module, f: &mut Func, x: u32, t: VTy) -> u32 {
    let ty = ty_id(m, t);
    let which = if t.lane == Lane::F32 {
        GL_F_SIGN
    } else {
        GL_S_SIGN
    };
    f.ext(m, ty, which, &[x])
}

/// One lane of `v` (`lanes` one long), or several shuffled into a vector.
pub(crate) fn swizzle(m: &mut Module, f: &mut Func, v: u32, lane: Lane, lanes: &[u8]) -> u32 {
    if let [one] = lanes {
        let ty = lane_id(m, lane);
        return f.extract(m, ty, v, u32::from(*one));
    }
    let ty = ty_id(m, VTy::new(lane, lanes.len() as u8));
    let mut ops = vec![v, v];
    ops.extend(lanes.iter().map(|&l| u32::from(l)));
    f.op(m, OP_VECTOR_SHUFFLE, ty, &ops)
}

/// Vector `old` of `t` with `lanes` (in order, consecutive) replaced by
/// `value`.
pub(crate) fn insert_lanes(
    m: &mut Module,
    f: &mut Func,
    old: u32,
    t: VTy,
    lanes: &[u8],
    value: u32,
) -> u32 {
    let ty = ty_id(m, t);
    if let [one] = lanes {
        return f.op(m, OP_COMPOSITE_INSERT, ty, &[value, old, u32::from(*one)]);
    }
    let mut ops = vec![old, value];
    for i in 0..t.n {
        match lanes.iter().position(|&l| l == i) {
            Some(k) => ops.push(u32::from(t.n) + k as u32),
            None => ops.push(u32::from(i)),
        }
    }
    f.op(m, OP_VECTOR_SHUFFLE, ty, &ops)
}

/// The clip-space position `pos` with its `y` negated: Vulkan's clip space
/// points `y` down where the programs' points it up.
pub(crate) fn flip_y(m: &mut Module, f: &mut Func, pos: u32) -> u32 {
    let ft = m.type_f32();
    let v4 = ty_id(m, VTy::new(Lane::F32, 4));
    let y = f.extract(m, ft, pos, 1);
    let ny = f.op(m, OP_F_NEGATE, ft, &[y]);
    f.op(m, OP_COMPOSITE_INSERT, v4, &[ny, pos, 1])
}

/// `textureSampleLevel(tex, samp, uv, lod)` (or at gradients `dx`, `dy`),
/// a `vec4<f32>`.
pub(crate) fn sample(
    m: &mut Module,
    f: &mut Func,
    image: u32,
    sampler: u32,
    uv: u32,
    at: SampleAt,
) -> u32 {
    let img_ty = m.type_image_2d();
    let si_ty = m.type_sampled_image(img_ty);
    let si = f.op(m, OP_SAMPLED_IMAGE, si_ty, &[image, sampler]);
    let v4 = ty_id(m, VTy::new(Lane::F32, 4));
    match at {
        SampleAt::Implicit => f.op(m, OP_IMAGE_SAMPLE_IMPLICIT_LOD, v4, &[si, uv]),
        SampleAt::Lod(lod) => f.op(
            m,
            OP_IMAGE_SAMPLE_EXPLICIT_LOD,
            v4,
            &[si, uv, IMAGE_OPERAND_LOD, lod],
        ),
        SampleAt::Grad(dx, dy) => f.op(
            m,
            OP_IMAGE_SAMPLE_EXPLICIT_LOD,
            v4,
            &[si, uv, IMAGE_OPERAND_GRAD, dx, dy],
        ),
    }
}

/// How a sample picks its mip level.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SampleAt {
    /// From the coordinates' screen-space derivatives.
    Implicit,
    /// At this level (an `f32` id).
    Lod(u32),
    /// From these coordinate derivatives (`vec2<f32>` ids).
    Grad(u32, u32),
}

/// Texture `image`'s level-0 size as `vec2<u32>`.
pub(crate) fn image_size(m: &mut Module, f: &mut Func, image: u32) -> u32 {
    m.capability(CAP_IMAGE_QUERY);
    let u2 = ty_id(m, VTy::new(Lane::U32, 2));
    let lod = m.const_i32(0);
    f.op(m, OP_IMAGE_QUERY_SIZE_LOD, u2, &[image, lod])
}
