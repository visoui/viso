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
        let site = s.member(block, 4);
        let scale = s.lanes(site, &[0, 1]);
        let offset = s.lanes(site, &[2, 3]);
        let v2 = s.v2;
        let cuv = s.fma(v2, uv, scale, offset);
        let y = s.sample(luma, uv);
        let y = s.lanes(y, &[0]);
        let cbcr = s.sample(chroma, cuv);
        let cb = s.lanes(cbcr, &[0]);
        let cr = s.lanes(cbcr, &[1]);
        let one = s.m.const_f32(1.0);
        let (f32, v3, v4) = (s.f32, s.v3, s.v4);
        let ycc = s.f.construct(&mut s.m, v4, &[y, cb, cr, one]);
        let channels = [1, 2, 3].map(|row| {
            let r = s.member(block, row);
            s.f.op(&mut s.m, OP_DOT, f32, &[ycc, r])
        });
        let rgb = s.f.construct(&mut s.m, v3, &channels);
        let zero = s.m.const_f32(0.0);
        let lo = s.m.const_composite(v3, &[zero; 3]);
        let hi = s.m.const_composite(v3, &[one; 3]);
        let rgb = s.f.ext(&mut s.m, v3, GL_F_CLAMP, &[rgb, lo, hi]);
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
            ("ycbcr fragment", ycbcr_fragment(), "vulkan1.1"),
        ] {
            assert_eq!(words[0], SPIRV_MAGIC, "{name}");
            if let Some(Err(e)) = khronos_validate(&to_bytes(&words), env) {
                panic!("{name}: {e}");
            }
        }
    }
}
