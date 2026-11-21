//! The shaders that turn a picture into a texture, written as SPIR-V
//! through `viso-spirv`: one triangle over the whole target whose
//! coordinates span the picture's region of the source, and a fragment stage
//! that samples it, through a Y′CbCr conversion or from NV12 planes.

use viso_spirv::*;

/// A module's start: the `vec4` types and an empty `void` entry.
struct Shader {
    m: Module,
    f: Func,
    f32: u32,
    v2: u32,
    v3: u32,
    v4: u32,
    interface: Vec<u32>,
}

impl Shader {
    fn new() -> Shader {
        let mut m = Module::new();
        let f32 = m.type_f32();
        let v2 = m.type_vector(f32, 2);
        let v3 = m.type_vector(f32, 3);
        let v4 = m.type_vector(f32, 4);
        let void = m.type_void();
        let fn_ty = m.type_function(void, &[]);
        let f = Func::new(&mut m, 0, void, fn_ty);
        Shader {
            m,
            f,
            f32,
            v2,
            v3,
            v4,
            interface: Vec::new(),
        }
    }

    /// A push-constant block of `n` `vec4`s.
    fn pushed(&mut self, n: u32) -> u32 {
        let s = self.m.type_struct_unique(&vec![self.v4; n as usize]);
        self.m.decorate(s, DECO_BLOCK, &[]);
        for i in 0..n {
            self.m.member_decorate(s, i, DECO_OFFSET, &[16 * i]);
        }
        let ptr = self.m.type_pointer(SC_PUSH_CONSTANT, s);
        self.m.global_variable(ptr, SC_PUSH_CONSTANT)
    }

    /// Member `i` of push-constant block `block`.
    fn member(&mut self, block: u32, i: u32) -> u32 {
        let at = self.m.const_u32(i);
        let p = self
            .f
            .access(&mut self.m, SC_PUSH_CONSTANT, self.v4, block, &[at]);
        self.f.load(&mut self.m, self.v4, p)
    }

    fn io(&mut self, ty: u32, storage: u32, at: Interface) -> u32 {
        let v = self.m.interface_var(ty, storage, at);
        self.interface.push(v);
        v
    }

    fn lanes(&mut self, v: u32, lanes: &[u32]) -> u32 {
        if let [one] = lanes {
            return self.f.extract(&mut self.m, self.f32, v, *one);
        }
        let ty = self.m.type_vector(self.f32, lanes.len() as u32);
        let mut ops = vec![v, v];
        ops.extend_from_slice(lanes);
        self.f.op(&mut self.m, OP_VECTOR_SHUFFLE, ty, &ops)
    }

    fn fma(&mut self, ty: u32, a: u32, b: u32, c: u32) -> u32 {
        let p = self.f.op(&mut self.m, OP_F_MUL, ty, &[a, b]);
        self.f.op(&mut self.m, OP_F_ADD, ty, &[p, c])
    }

    /// A combined image sampler at binding `binding` of set 0.
    fn sampled(&mut self, binding: u32) -> u32 {
        let image = self.m.type_image_2d();
        let ty = self.m.type_sampled_image(image);
        self.m.resource(ty, SC_UNIFORM_CONSTANT, 0, binding)
    }

    /// `texture(var, uv)`.
    fn sample(&mut self, var: u32, uv: u32) -> u32 {
        let image = self.m.type_image_2d();
        let ty = self.m.type_sampled_image(image);
        let s = self.f.load(&mut self.m, ty, var);
        self.f
            .op(&mut self.m, OP_IMAGE_SAMPLE_IMPLICIT_LOD, self.v4, &[s, uv])
    }

    /// The triangle's corner `p` of the vertex, `(0,0) (2,0) (0,2)`, written
    /// to the position as `p * 2 - 1`; `uv` from `p` by `place`.
    fn vertex(mut self, place: impl FnOnce(&mut Shader, u32) -> u32) -> Vec<u32> {
        let i32 = self.m.type_i32();
        let vid = self.io(i32, SC_INPUT, Interface::Builtin(BUILTIN_VERTEX_INDEX));
        let uv_out = self.io(self.v2, SC_OUTPUT, Interface::Location(0, false));
        let pos = self.io(self.v4, SC_OUTPUT, Interface::Builtin(BUILTIN_POSITION));
        let v = self.f.load(&mut self.m, i32, vid);
        let (one, two) = (self.m.const_i32(1), self.m.const_i32(2));
        let shifted = self
            .f
            .op(&mut self.m, OP_SHIFT_LEFT_LOGICAL, i32, &[v, one]);
        let x = self.f.op(&mut self.m, OP_BITWISE_AND, i32, &[shifted, two]);
        let y = self.f.op(&mut self.m, OP_BITWISE_AND, i32, &[v, two]);
        let x = self.f.op(&mut self.m, OP_CONVERT_S_TO_F, self.f32, &[x]);
        let y = self.f.op(&mut self.m, OP_CONVERT_S_TO_F, self.f32, &[y]);
        let p = self.f.construct(&mut self.m, self.v2, &[x, y]);
        let uv = place(&mut self, p);
        self.f.store(uv_out, uv);
        let (fone, ftwo, fzero) = (
            self.m.const_f32(1.0),
            self.m.const_f32(2.0),
            self.m.const_f32(0.0),
        );
        let ones = self.m.const_composite(self.v2, &[fone, fone]);
        let scaled = self
            .f
            .op(&mut self.m, OP_VECTOR_TIMES_SCALAR, self.v2, &[p, ftwo]);
        let xy = self.f.op(&mut self.m, OP_F_SUB, self.v2, &[scaled, ones]);
        let x = self.f.extract(&mut self.m, self.f32, xy, 0);
        let y = self.f.extract(&mut self.m, self.f32, xy, 1);
        let at = self.f.construct(&mut self.m, self.v4, &[x, y, fzero, fone]);
        self.f.store(pos, at);
        self.finish(EXEC_MODEL_VERTEX)
    }

    /// A fragment stage writing `color(uv)` to location 0.
    fn fragment(mut self, color: impl FnOnce(&mut Shader, u32) -> u32) -> Vec<u32> {
        let uv_in = self.io(self.v2, SC_INPUT, Interface::Location(0, false));
        let out = self.io(self.v4, SC_OUTPUT, Interface::Location(0, false));
        let uv = self.f.load(&mut self.m, self.v2, uv_in);
        let c = color(&mut self, uv);
        self.f.store(out, c);
        self.finish(EXEC_MODEL_FRAGMENT)
    }

    fn splat3(&mut self, v: f32) -> u32 {
        let c = self.m.const_f32(v);
        self.m.const_composite(self.v3, &[c, c, c])
    }

    fn bin(&mut self, op: u32, ty: u32, a: u32, b: u32) -> u32 {
        self.f.op(&mut self.m, op, ty, &[a, b])
    }

    fn gl(&mut self, ty: u32, which: u32, args: &[u32]) -> u32 {
        self.f.ext(&mut self.m, ty, which, args)
    }

    /// `v` in each lane of a `vec3`.
    fn spread(&mut self, v: u32) -> u32 {
        let v3 = self.v3;
        self.f.construct(&mut self.m, v3, &[v, v, v])
    }

    /// A picture's planes as gamma-encoded R'G'B', clamped: luma at
    /// binding `luma`, chroma at `chroma`, through the pushed rows and site.
    fn planar_rgb(&mut self, block: u32, luma: u32, chroma: u32, uv: u32) -> u32 {
        let site = self.member(block, 4);
        let scale = self.lanes(site, &[0, 1]);
        let offset = self.lanes(site, &[2, 3]);
        let v2 = self.v2;
        let cuv = self.fma(v2, uv, scale, offset);
        let y = self.sample(luma, uv);
        let y = self.lanes(y, &[0]);
        let cbcr = self.sample(chroma, cuv);
        let cb = self.lanes(cbcr, &[0]);
        let cr = self.lanes(cbcr, &[1]);
        let one = self.m.const_f32(1.0);
        let (f32, v3, v4) = (self.f32, self.v3, self.v4);
        let ycc = self.f.construct(&mut self.m, v4, &[y, cb, cr, one]);
        let channels = [1, 2, 3].map(|row| {
            let r = self.member(block, row);
            self.f.op(&mut self.m, OP_DOT, f32, &[ycc, r])
        });
        let rgb = self.f.construct(&mut self.m, v3, &channels);
        let lo = self.splat3(0.0);
        let hi = self.splat3(1.0);
        self.gl(v3, GL_F_CLAMP, &[rgb, lo, hi])
    }

    fn finish(self, model: u32) -> Vec<u32> {
        let Shader {
            mut m,
            f,
            interface,
            ..
        } = self;
        let id = f.id;
        f.finish(&mut m, true);
        m.entry_point(model, id, "main", &interface);
        if model == EXEC_MODEL_FRAGMENT {
            m.execution_mode(id, EXEC_MODE_ORIGIN_UPPER_LEFT, &[]);
        }
        m.finish()
    }
}

/// The planar conversion's vertex stage: the region an offset (`xy`) and a
/// scale (`zw`) in the source's texture coordinates, `uv = xy + p * zw`.
pub(super) fn region_vertex() -> Vec<u32> {
    let mut s = Shader::new();
    let block = s.pushed(1);
    s.vertex(|s, p| {
        let region = s.member(block, 0);
        let origin = s.lanes(region, &[0, 1]);
        let scale = s.lanes(region, &[2, 3]);
        let v2 = s.v2;
        s.fma(v2, p, scale, origin)
    })
}

/// A conversion's vertex stage turning the picture upright: a target point
/// `p` reads the source at `origin + p.x * across + p.y * down`, pushed as
/// `(origin, across)` and `(down, _)`.
pub(super) fn turned_vertex() -> Vec<u32> {
    let mut s = Shader::new();
    let block = s.pushed(2);
    s.vertex(|s, p| {
        let a = s.member(block, 0);
        let b = s.member(block, 1);
        let origin = s.lanes(a, &[0, 1]);
        let across = s.lanes(a, &[2, 3]);
        let down = s.lanes(b, &[0, 1]);
        let (f32, v2) = (s.f32, s.v2);
        let px = s.f.extract(&mut s.m, f32, p, 0);
        let py = s.f.extract(&mut s.m, f32, p, 1);
        let x = s.f.op(&mut s.m, OP_VECTOR_TIMES_SCALAR, v2, &[across, px]);
        let y = s.f.op(&mut s.m, OP_VECTOR_TIMES_SCALAR, v2, &[down, py]);
        let uv = s.f.op(&mut s.m, OP_F_ADD, v2, &[origin, x]);
        s.f.op(&mut s.m, OP_F_ADD, v2, &[uv, y])
    })
}

/// The source sampled through its Y′CbCr conversion (binding 0): the
/// gamma-encoded RGB, opaque.
pub(super) fn ycbcr_fragment() -> Vec<u32> {
    let mut s = Shader::new();
    let picture = s.sampled(0);
    s.fragment(|s, uv| {
        let c = s.sample(picture, uv);
        let one = s.m.const_f32(1.0);
        let v4 = s.v4;
        s.f.op(&mut s.m, OP_COMPOSITE_INSERT, v4, &[one, c, 3])
    })
}

/// A picture in NV12 planes: luma at binding 0, Cb and Cr interleaved at
/// binding 1. Each matrix row turns `(Y', Cb, Cr, 1)` into one channel of
/// gamma-encoded RGB, clamped; the chroma coordinates follow luma's by the
/// pushed site's scale (`xy`) and offset (`zw`). Pushed: the region, the
/// rows r, g and b, the site.
pub(super) fn nv12_fragment() -> Vec<u32> {
    let mut s = Shader::new();
    let block = s.pushed(5);
    let luma = s.sampled(0);
    let chroma = s.sampled(1);
    s.fragment(|s, uv| {
        let rgb = s.planar_rgb(block, luma, chroma, uv);
        let (f32, v4) = (s.f32, s.v4);
        let one = s.m.const_f32(1.0);
        let r = s.f.extract(&mut s.m, f32, rgb, 0);
        let g = s.f.extract(&mut s.m, f32, rgb, 1);
        let b = s.f.extract(&mut s.m, f32, rgb, 2);
        s.f.construct(&mut s.m, v4, &[r, g, b, one])
    })
}

const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;
const SDR_WHITE: f32 = 203.0;

/// An HDR picture in NV12 planes, as [`nv12_fragment`] reads them, to
/// sRGB-encoded SDR: its R'G'B' through PQ (absolute light) or HLG (scene
/// light, shown on a 1000-nit display), BT.2020 into BT.709 where pushed,
/// and its brightest channel rolled off by the BT.2390 knee in PQ's space
/// so the content's peak lands on SDR white. Pushed after the site:
/// `(hlg, bt2020, top, most)` and `(knee, _, _, _)`, `top` the PQ code of
/// the content's peak, `most` that of the display's over it, and `knee`
/// where the roll-off starts (above 1 for none).
pub(super) fn nv12_hdr_fragment() -> Vec<u32> {
    let mut s = Shader::new();
    let block = s.pushed(7);
    let luma = s.sampled(0);
    let chroma = s.sampled(1);
    s.fragment(|s, uv| {
        let e = s.planar_rgb(block, luma, chroma, uv);
        let (f32, v3, v4) = (s.f32, s.v3, s.v4);
        let bool_ty = s.m.type_bool();
        let b3 = s.m.type_vector(bool_ty, 3);
        let p = s.member(block, 5);
        let q = s.member(block, 6);
        let hlg = s.lanes(p, &[0]);
        let wide = s.lanes(p, &[1]);
        let top = s.lanes(p, &[2]);
        let most = s.lanes(p, &[3]);
        let knee = s.lanes(q, &[0]);
        let zero3 = s.splat3(0.0);
        // PQ: absolute light over SDR white.
        let k = s.splat3(1.0 / PQ_M2);
        let pp = s.gl(v3, GL_POW, &[e, k]);
        let c1 = s.splat3(PQ_C1);
        let num = s.bin(OP_F_SUB, v3, pp, c1);
        let num = s.gl(v3, GL_F_MAX, &[num, zero3]);
        let c3 = s.splat3(PQ_C3);
        let c2 = s.splat3(PQ_C2);
        let d = s.bin(OP_F_MUL, v3, c3, pp);
        let den = s.bin(OP_F_SUB, v3, c2, d);
        let r = s.bin(OP_F_DIV, v3, num, den);
        let k = s.splat3(1.0 / PQ_M1);
        let r = s.gl(v3, GL_POW, &[r, k]);
        let k = s.splat3(10_000.0 / SDR_WHITE);
        let pq = s.bin(OP_F_MUL, v3, r, k);
        // HLG: scene light, then the display's transform at 1000 nits.
        let third = s.splat3(1.0 / 3.0);
        let sq = s.bin(OP_F_MUL, v3, e, e);
        let lo = s.bin(OP_F_MUL, v3, sq, third);
        let (a, b, c) = (0.178_832_77f32, 0.284_668_92f32, 0.559_910_7f32);
        let cc = s.splat3(c);
        let x = s.bin(OP_F_SUB, v3, e, cc);
        let ia = s.splat3(1.0 / a);
        let x = s.bin(OP_F_MUL, v3, x, ia);
        let x = s.gl(v3, GL_EXP, &[x]);
        let bb = s.splat3(b);
        let x = s.bin(OP_F_ADD, v3, x, bb);
        let twelfth = s.splat3(1.0 / 12.0);
        let hi = s.bin(OP_F_MUL, v3, x, twelfth);
        let half = s.splat3(0.5);
        let low = s.bin(OP_F_ORD_LESS_THAN_EQUAL, b3, e, half);
        let scene = s.f.op(&mut s.m, OP_SELECT, v3, &[low, lo, hi]);
        let weights = s.m.const_f32(0.2627);
        let (wg, wb) = (s.m.const_f32(0.6780), s.m.const_f32(0.0593));
        let weights = s.m.const_composite(v3, &[weights, wg, wb]);
        let ys = s.bin(OP_DOT, f32, scene, weights);
        let tiny = s.m.const_f32(1e-6);
        let ys = s.gl(f32, GL_F_MAX, &[ys, tiny]);
        let fifth = s.m.const_f32(0.2);
        let ys = s.gl(f32, GL_POW, &[ys, fifth]);
        let peak = s.m.const_f32(1000.0 / SDR_WHITE);
        let gain = s.bin(OP_F_MUL, f32, ys, peak);
        let shown = s.f.op(&mut s.m, OP_VECTOR_TIMES_SCALAR, v3, &[scene, gain]);
        let pick = s.spread(hlg);
        let light = s.gl(v3, GL_F_MIX, &[pq, shown, pick]);
        // BT.2020's gamut into BT.709's.
        let rows = [
            [1.660_491f32, -0.587_641_1, -0.072_849_9],
            [-0.124_550_5, 1.132_899_9, -0.008_349_4],
            [-0.018_150_8, -0.100_578_9, 1.118_729_7],
        ];
        let lanes = rows.map(|row| {
            let parts = row.map(|v| s.m.const_f32(v));
            let row = s.m.const_composite(v3, &parts);
            s.bin(OP_DOT, f32, light, row)
        });
        let moved = s.f.construct(&mut s.m, v3, &lanes);
        let moved = s.gl(v3, GL_F_MAX, &[moved, zero3]);
        let pick = s.spread(wide);
        let light = s.gl(v3, GL_F_MIX, &[light, moved, pick]);
        // The brightest channel's PQ code over the peak's.
        let lx = s.f.extract(&mut s.m, f32, light, 0);
        let ly = s.f.extract(&mut s.m, f32, light, 1);
        let lz = s.f.extract(&mut s.m, f32, light, 2);
        let m = s.gl(f32, GL_F_MAX, &[lx, ly]);
        let m = s.gl(f32, GL_F_MAX, &[m, lz]);
        let m = s.gl(f32, GL_F_MAX, &[m, tiny]);
        let (zero, one) = (s.m.const_f32(0.0), s.m.const_f32(1.0));
        let k = s.m.const_f32(SDR_WHITE / 10_000.0);
        let y = s.bin(OP_F_MUL, f32, m, k);
        let y = s.gl(f32, GL_F_CLAMP, &[y, zero, one]);
        let m1 = s.m.const_f32(PQ_M1);
        let y = s.gl(f32, GL_POW, &[y, m1]);
        let (c1, c2, c3) = (
            s.m.const_f32(PQ_C1),
            s.m.const_f32(PQ_C2),
            s.m.const_f32(PQ_C3),
        );
        let n = s.gl(f32, GL_FMA, &[c2, y, c1]);
        let d = s.gl(f32, GL_FMA, &[c3, y, one]);
        let code = s.bin(OP_F_DIV, f32, n, d);
        let m2 = s.m.const_f32(PQ_M2);
        let code = s.gl(f32, GL_POW, &[code, m2]);
        let e1 = s.bin(OP_F_DIV, f32, code, top);
        // The knee: a Hermite spline from it to the display's top.
        let span = s.bin(OP_F_SUB, f32, one, knee);
        let t = s.bin(OP_F_SUB, f32, e1, knee);
        let t = s.bin(OP_F_DIV, f32, t, span);
        let t = s.gl(f32, GL_F_CLAMP, &[t, zero, one]);
        let t2 = s.bin(OP_F_MUL, f32, t, t);
        let t3 = s.bin(OP_F_MUL, f32, t2, t);
        let (two, three) = (s.m.const_f32(2.0), s.m.const_f32(3.0));
        let a2 = s.bin(OP_F_MUL, f32, two, t3);
        let b3s = s.bin(OP_F_MUL, f32, three, t2);
        let h0 = s.bin(OP_F_SUB, f32, a2, b3s);
        let h0 = s.bin(OP_F_ADD, f32, h0, one);
        let tt = s.bin(OP_F_MUL, f32, two, t2);
        let h1 = s.bin(OP_F_SUB, f32, t3, tt);
        let h1 = s.bin(OP_F_ADD, f32, h1, t);
        let h2 = s.bin(OP_F_SUB, f32, b3s, a2);
        let x0 = s.bin(OP_F_MUL, f32, h0, knee);
        let x1 = s.gl(f32, GL_FMA, &[h1, span, x0]);
        let e2 = s.gl(f32, GL_FMA, &[h2, most, x1]);
        let under = s.bin(OP_F_ORD_LESS_THAN, bool_ty, e1, knee);
        let e2 = s.f.op(&mut s.m, OP_SELECT, f32, &[under, e1, e2]);
        // Back to light, and the ratio the channels scale by.
        let e2 = s.bin(OP_F_MUL, f32, e2, top);
        let inv_m2 = s.m.const_f32(1.0 / PQ_M2);
        let pp = s.gl(f32, GL_POW, &[e2, inv_m2]);
        let num = s.bin(OP_F_SUB, f32, pp, c1);
        let num = s.gl(f32, GL_F_MAX, &[num, zero]);
        let d = s.bin(OP_F_MUL, f32, c3, pp);
        let den = s.bin(OP_F_SUB, f32, c2, d);
        let r = s.bin(OP_F_DIV, f32, num, den);
        let inv_m1 = s.m.const_f32(1.0 / PQ_M1);
        let r = s.gl(f32, GL_POW, &[r, inv_m1]);
        let k = s.m.const_f32(10_000.0 / SDR_WHITE);
        let out = s.bin(OP_F_MUL, f32, r, k);
        let ratio = s.bin(OP_F_DIV, f32, out, m);
        let rgb =
            s.f.op(&mut s.m, OP_VECTOR_TIMES_SCALAR, v3, &[light, ratio]);
        let one3 = s.splat3(1.0);
        let rgb = s.gl(v3, GL_F_CLAMP, &[rgb, zero3, one3]);
        // sRGB's encoding.
        let k = s.splat3(12.92);
        let lo = s.bin(OP_F_MUL, v3, rgb, k);
        let k = s.splat3(1.0 / 2.4);
        let hi = s.gl(v3, GL_POW, &[rgb, k]);
        let (k, off) = (s.splat3(1.055), s.splat3(-0.055));
        let hi = s.gl(v3, GL_FMA, &[hi, k, off]);
        let edge = s.splat3(0.003_130_8);
        let low = s.bin(OP_F_ORD_LESS_THAN_EQUAL, b3, rgb, edge);
        let rgb = s.f.op(&mut s.m, OP_SELECT, v3, &[low, lo, hi]);
        let r = s.f.extract(&mut s.m, f32, rgb, 0);
        let g = s.f.extract(&mut s.m, f32, rgb, 1);
        let b = s.f.extract(&mut s.m, f32, rgb, 2);
        s.f.construct(&mut s.m, v4, &[r, g, b, one])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each module passes the Khronos validator, for the Vulkan version its
    /// pipeline is made on (the Y′CbCr conversion is Vulkan 1.1).
    #[test]
    fn the_picture_shaders_are_valid_spir_v() {
        for (name, words, env) in [
            ("region vertex", region_vertex(), "vulkan1.0"),
            ("turned vertex", turned_vertex(), "vulkan1.0"),
            ("nv12 fragment", nv12_fragment(), "vulkan1.0"),
            ("nv12 hdr fragment", nv12_hdr_fragment(), "vulkan1.0"),
            ("ycbcr fragment", ycbcr_fragment(), "vulkan1.1"),
        ] {
            assert_eq!(words[0], SPIRV_MAGIC, "{name}");
            if let Some(Err(e)) = khronos_validate(&to_bytes(&words), env) {
                panic!("{name}: {e}");
            }
        }
    }
}
