//! The kernels' SPIR-V, written instruction by instruction: what their WGSL
//! does, the six plane tests unrolled.
//!
//! Every buffer is a storage buffer of set 0 at its slot's binding: the rows
//! and kept rows arrays of [`Row`]s (80 bytes), the mesh and the arguments
//! arrays of `u32`, the job a [`JOB_BYTES`](crate::kernel::JOB_BYTES) record
//! (an array of them for `reset_args`).

use viso_spirv::*;

use crate::kernel::{CLUSTER_WORDS, Kernel};
use crate::spirv_lower::{self as lower, Lane, VTy};

/// The bytes of one row.
const ROW_BYTES: u32 = 80;

/// `kernel`'s module.
pub(crate) fn kernel_spirv(kernel: Kernel) -> Vec<u8> {
    let mut k = Kx::new(kernel);
    match kernel {
        Kernel::CullRows => k.cull_rows(),
        Kernel::CullClusters => k.cull_clusters(),
        Kernel::ResetArgs => k.reset_args(),
        Kernel::Morph => k.morph(),
    }
    k.finish()
}

/// The module and the entry function being written.
struct Kx {
    kernel: Kernel,
    m: Module,
    f: Func,
    id_var: u32,
    f32: u32,
    u32: u32,
    v3: u32,
    v4: u32,
    u4: u32,
    row: u32,
    job: u32,
}

/// Job members.
const PLANES: u32 = 0;
const LAG: u32 = 1;
const SPHERE: u32 = 2;
const COUNTS: u32 = 3;
const INIT: u32 = 4;
const INIT4: u32 = 5;

impl Kx {
    fn new(kernel: Kernel) -> Kx {
        let mut m = Module::new();
        m.extension("SPV_KHR_storage_buffer_storage_class");
        let f32 = m.type_f32();
        let u32 = m.type_u32();
        let v3 = m.type_vector(f32, 3);
        let v4 = m.type_vector(f32, 4);
        let u4 = m.type_vector(u32, 4);
        let u3 = m.type_vector(u32, 3);
        let row = m.type_struct_unique(&[v4; 5]);
        for i in 0..5 {
            m.member_decorate(row, i, DECO_OFFSET, &[16 * i]);
        }
        let planes = m.type_array(v4, 6, 16);
        let pad = m.type_array(v4, 5, 16);
        let job = m.type_struct_unique(&[planes, v4, v4, u4, u4, u32, u32, u32, u32, pad]);
        for (i, off) in [0u32, 96, 112, 128, 144, 160, 164, 168, 172, 176]
            .into_iter()
            .enumerate()
        {
            m.member_decorate(job, i as u32, DECO_OFFSET, &[off]);
        }
        let id_var = m.interface_var(
            u3,
            SC_INPUT,
            Interface::Builtin(BUILTIN_GLOBAL_INVOCATION_ID),
        );
        let void = m.type_void();
        let fn_ty = m.type_function(void, &[]);
        let f = Func::new(&mut m, 0, void, fn_ty);
        Kx {
            kernel,
            m,
            f,
            id_var,
            f32,
            u32,
            v3,
            v4,
            u4,
            row,
            job,
        }
    }

    fn finish(self) -> Vec<u8> {
        let Kx {
            kernel,
            mut m,
            f,
            id_var,
            ..
        } = self;
        let id = f.id;
        f.finish(&mut m, true);
        m.entry_point(EXEC_MODEL_GL_COMPUTE, id, kernel.entry(), &[id_var]);
        m.execution_mode(id, EXEC_MODE_LOCAL_SIZE, &[kernel.threads(), 1, 1]);
        m.finish_bytes()
    }

    /// A storage buffer at `binding` holding `member`, or a runtime array of
    /// them `stride` apart when `stride` is set; read-only unless the kernel
    /// writes the slot.
    fn buffer(&mut self, binding: u32, member: u32, stride: Option<u32>) -> u32 {
        let inner = match stride {
            Some(s) => self.m.type_runtime_array(member, s),
            None => member,
        };
        let block = if stride.is_some() {
            let b = self.m.type_struct_unique(&[inner]);
            self.m.member_decorate(b, 0, DECO_OFFSET, &[0]);
            b
        } else {
            inner
        };
        self.m.decorate(block, DECO_BLOCK, &[]);
        let writes = self.kernel.writes() & (1 << binding) != 0;
        if !writes {
            let members = match stride {
                Some(_) => 1,
                None => 10,
            };
            for i in 0..members {
                self.m.member_decorate(block, i, DECO_NON_WRITABLE, &[]);
            }
        }
        self.m.resource(block, SC_STORAGE_BUFFER, 0, binding)
    }

    fn c(&mut self, v: u32) -> u32 {
        self.m.const_u32(v)
    }

    /// The thread's index in the grid.
    fn thread(&mut self) -> u32 {
        let u3 = self.m.type_vector(self.u32, 3);
        let id = self.f.load(&mut self.m, u3, self.id_var);
        self.f.extract(&mut self.m, self.u32, id, 0)
    }

    /// Loads `ty` from `var` through constant-or-id `path`.
    fn load(&mut self, var: u32, ty: u32, path: &[u32]) -> u32 {
        let p = self.f.access(&mut self.m, SC_STORAGE_BUFFER, ty, var, path);
        self.f.load(&mut self.m, ty, p)
    }

    fn ptr(&mut self, var: u32, ty: u32, path: &[u32]) -> u32 {
        self.f.access(&mut self.m, SC_STORAGE_BUFFER, ty, var, path)
    }

    fn add(&mut self, a: u32, b: u32) -> u32 {
        self.f.op(&mut self.m, OP_I_ADD, self.u32, &[a, b])
    }

    fn mul(&mut self, a: u32, b: u32) -> u32 {
        self.f.op(&mut self.m, OP_I_MUL, self.u32, &[a, b])
    }

    fn fadd(&mut self, ty: u32, a: u32, b: u32) -> u32 {
        self.f.op(&mut self.m, OP_F_ADD, ty, &[a, b])
    }

    fn fmul(&mut self, ty: u32, a: u32, b: u32) -> u32 {
        self.f.op(&mut self.m, OP_F_MUL, ty, &[a, b])
    }

    fn lane(&mut self, v: u32, i: u32) -> u32 {
        let t = if i < 4 { self.f32 } else { self.u32 };
        self.f.extract(&mut self.m, t, v, i)
    }

    fn xyz(&mut self, v: u32) -> u32 {
        lower::swizzle(&mut self.m, &mut self.f, v, Lane::F32, &[0, 1, 2])
    }

    fn dot(&mut self, a: u32, b: u32) -> u32 {
        self.f.op(&mut self.m, OP_DOT, self.f32, &[a, b])
    }

    /// Returns from the kernel where `cond` holds.
    fn return_if(&mut self, cond: u32) {
        let (then, merge) = (self.m.id(), self.m.id());
        self.f.selection_merge(merge);
        self.f.branch_if(cond, then, merge);
        self.f.label(then);
        self.f.terminate(OP_RETURN, &[]);
        self.f.label(merge);
    }

    /// Row `r`'s rows `r0..r2` and motion.
    fn row_parts(&mut self, r: u32) -> [u32; 4] {
        let v4 = self.v4;
        [0, 1, 2, 4].map(|i| self.f.extract(&mut self.m, v4, r, i))
    }

    /// `place(r, c, lag)`: `c` through the row's transform, drawn `lag` back
    /// along its motion.
    fn place(&mut self, rows: [u32; 4], c: u32, lag: u32) -> u32 {
        let mut lanes = [0; 3];
        for (k, lane) in lanes.iter_mut().enumerate() {
            let xyz = self.xyz(rows[k]);
            let d = self.dot(xyz, c);
            let w = self.lane(rows[k], 3);
            *lane = self.fadd(self.f32, d, w);
        }
        let p = self.f.construct(&mut self.m, self.v3, &lanes);
        let motion = self.xyz(rows[3]);
        let back = self
            .f
            .op(&mut self.m, OP_VECTOR_TIMES_SCALAR, self.v3, &[motion, lag]);
        self.f.op(&mut self.m, OP_F_SUB, self.v3, &[p, back])
    }

    /// The squared lengths of the transform's three columns.
    fn column_scales(&mut self, rows: [u32; 4]) -> [u32; 3] {
        [0, 1, 2].map(|c| {
            let lanes = [0, 1, 2].map(|k| self.lane(rows[k], c));
            let col = self.f.construct(&mut self.m, self.v3, &lanes);
            self.dot(col, col)
        })
    }

    fn fmax3(&mut self, s: [u32; 3], max: bool) -> u32 {
        let t = VTy::scalar(Lane::F32);
        let a = lower::min_max(&mut self.m, &mut self.f, max, s[1], s[2], t);
        lower::min_max(&mut self.m, &mut self.f, max, s[0], a, t)
    }

    /// Whether a sphere at `at` of `radius` lies outside any of the job's
    /// planes.
    fn culled(&mut self, job: u32, job_path: &[u32], at: u32, radius: u32) -> u32 {
        let bool_ty = self.m.type_bool();
        let zero = self.m.const_f32(0.0);
        let mut out = 0;
        for k in 0..6 {
            let mut path = job_path.to_vec();
            path.push(self.c(PLANES));
            path.push(self.c(k));
            let p = self.load(job, self.v4, &path);
            let n = self.xyz(p);
            let d = self.dot(n, at);
            let w = self.lane(p, 3);
            let len = self.f.ext(&mut self.m, self.f32, GL_LENGTH, &[n]);
            let r = self.fmul(self.f32, radius, len);
            let s = self.fadd(self.f32, d, w);
            let s = self.fadd(self.f32, s, r);
            let out_k = self
                .f
                .op(&mut self.m, OP_F_ORD_LESS_THAN, bool_ty, &[s, zero]);
            out = if k == 0 {
                out_k
            } else {
                self.f
                    .op(&mut self.m, OP_LOGICAL_OR, bool_ty, &[out, out_k])
            };
        }
        out
    }

    fn ge_u(&mut self, a: u32, b: u32) -> u32 {
        let b_ty = self.m.type_bool();
        self.f
            .op(&mut self.m, OP_U_GREATER_THAN_EQUAL, b_ty, &[a, b])
    }

    fn cull_rows(&mut self) {
        let rows = self.buffer(0, self.row, Some(ROW_BYTES));
        let kept = self.buffer(1, self.row, Some(ROW_BYTES));
        let args = self.buffer(2, self.u32, Some(4));
        let job = self.buffer(3, self.job, None);
        let i = self.thread();
        let counts_at = self.c(COUNTS);
        let counts = self.load(job, self.u4, &[counts_at]);
        let total = self.f.extract(&mut self.m, self.u32, counts, 0);
        let past = self.ge_u(i, total);
        self.return_if(past);
        let zero = self.c(0);
        let from = self.f.extract(&mut self.m, self.u32, counts, 3);
        let src = self.add(from, i);
        let r = self.load(rows, self.row, &[zero, src]);
        let parts = self.row_parts(r);
        let sphere_at = self.c(SPHERE);
        let sphere = self.load(job, self.v4, &[sphere_at]);
        let lag_at = self.c(LAG);
        let lag = self.load(job, self.v4, &[lag_at]);
        let lag = self.lane(lag, 0);
        let centre = self.xyz(sphere);
        let at = self.place(parts, centre, lag);
        let scales = self.column_scales(parts);
        let wide = self.fmax3(scales, true);
        let root = self.f.ext(&mut self.m, self.f32, GL_SQRT, &[wide]);
        let sw = self.lane(sphere, 3);
        let radius = self.fmul(self.f32, sw, root);
        let culled = self.culled(job, &[], at, radius);
        self.return_if(culled);
        let slot = self.f.extract(&mut self.m, self.u32, counts, 2);
        let five = self.c(5);
        let one = self.c(1);
        let at_arg = self.mul(slot, five);
        let at_arg = self.add(at_arg, one);
        let p = self.ptr(args, self.u32, &[zero, at_arg]);
        let scope = self.c(SCOPE_DEVICE);
        let sem = self.c(SEMANTICS_RELAXED);
        let n = self.f.op(
            &mut self.m,
            OP_ATOMIC_I_ADD,
            self.u32,
            &[p, scope, sem, one],
        );
        let first = self.f.extract(&mut self.m, self.u32, counts, 1);
        let dst = self.add(first, n);
        let q = self.ptr(kept, self.row, &[zero, dst]);
        self.f.store(q, r);
    }

    fn cull_clusters(&mut self) {
        let rows = self.buffer(0, self.row, Some(ROW_BYTES));
        let mesh = self.buffer(1, self.u32, Some(4));
        let args = self.buffer(2, self.u32, Some(4));
        let job = self.buffer(3, self.job, None);
        let bool_ty = self.m.type_bool();
        let c = self.thread();
        let counts_at = self.c(COUNTS);
        let counts = self.load(job, self.u4, &[counts_at]);
        let total = self.f.extract(&mut self.m, self.u32, counts, 0);
        let past = self.ge_u(c, total);
        self.return_if(past);
        let zero = self.c(0);
        let which = self.f.extract(&mut self.m, self.u32, counts, 1);
        let r = self.load(rows, self.row, &[zero, which]);
        let parts = self.row_parts(r);
        let words = self.c(CLUSTER_WORDS as u32);
        let base = self.mul(c, words);
        let word = |k: &mut Kx, at: u32| {
            let off = k.c(at);
            let i = k.add(base, off);
            k.load(mesh, k.u32, &[zero, i])
        };
        let vec4_at = |k: &mut Kx, first: u32| {
            let lanes = [0, 1, 2, 3].map(|j| {
                let w = word(k, first + j);
                k.f.op(&mut k.m, OP_BITCAST, k.f32, &[w])
            });
            k.f.construct(&mut k.m, k.v4, &lanes)
        };
        let sphere = vec4_at(self, 0);
        let cone = vec4_at(self, 4);
        let lag_at = self.c(LAG);
        let lag = self.load(job, self.v4, &[lag_at]);
        let lag = self.lane(lag, 0);
        let centre = self.xyz(sphere);
        let at = self.place(parts, centre, lag);
        let scales = self.column_scales(parts);
        let wide = self.fmax3(scales, true);
        let root = self.f.ext(&mut self.m, self.f32, GL_SQRT, &[wide]);
        let sw = self.lane(sphere, 3);
        let radius = self.fmul(self.f32, sw, root);
        let culled = self.culled(job, &[], at, radius);
        self.return_if(culled);
        // The normal cone, for a cone that excludes some directions under a
        // near-uniform scale, against the eye.
        let eye_at = self.c(SPHERE);
        let eye = self.load(job, self.v4, &[eye_at]);
        let ew = self.lane(eye, 3);
        let half = self.m.const_f32(0.5);
        let one_f = self.m.const_f32(1.0);
        let slack = self.m.const_f32(1.02);
        let a = self
            .f
            .op(&mut self.m, OP_F_ORD_GREATER_THAN, bool_ty, &[ew, half]);
        let cw = self.lane(cone, 3);
        let b = self
            .f
            .op(&mut self.m, OP_F_ORD_LESS_THAN, bool_ty, &[cw, one_f]);
        let narrow = self.fmax3(scales, false);
        let narrow = self.fmul(self.f32, narrow, slack);
        let d_ = self.f.op(
            &mut self.m,
            OP_F_ORD_LESS_THAN_EQUAL,
            bool_ty,
            &[wide, narrow],
        );
        let ab = self.f.op(&mut self.m, OP_LOGICAL_AND, bool_ty, &[a, b]);
        let tested = self.f.op(&mut self.m, OP_LOGICAL_AND, bool_ty, &[ab, d_]);
        let axis_c = self.xyz(cone);
        let lanes = [0, 1, 2].map(|k| {
            let row = self.xyz(parts[k]);
            self.dot(row, axis_c)
        });
        let axis = self.f.construct(&mut self.m, self.v3, &lanes);
        let axis = self.f.ext(&mut self.m, self.v3, GL_NORMALIZE, &[axis]);
        let eye3 = self.xyz(eye);
        let d = self.f.op(&mut self.m, OP_F_SUB, self.v3, &[at, eye3]);
        let along = self.dot(d, axis);
        let len = self.f.ext(&mut self.m, self.f32, GL_LENGTH, &[d]);
        let reach = self.fmul(self.f32, cw, len);
        let reach = self.fadd(self.f32, reach, radius);
        let away = self.f.op(
            &mut self.m,
            OP_F_ORD_GREATER_THAN_EQUAL,
            bool_ty,
            &[along, reach],
        );
        let back = self
            .f
            .op(&mut self.m, OP_LOGICAL_AND, bool_ty, &[tested, away]);
        self.return_if(back);
        let tris = word(self, 9);
        let three = self.c(3);
        let n = self.mul(tris, three);
        let slot = self.f.extract(&mut self.m, self.u32, counts, 2);
        let five = self.c(5);
        let at_arg = self.mul(slot, five);
        let p = self.ptr(args, self.u32, &[zero, at_arg]);
        let scope = self.c(SCOPE_DEVICE);
        let sem = self.c(SEMANTICS_RELAXED);
        let got = self
            .f
            .op(&mut self.m, OP_ATOMIC_I_ADD, self.u32, &[p, scope, sem, n]);
        let first = self.f.extract(&mut self.m, self.u32, counts, 3);
        let dst = self.add(first, got);
        let indices = self.mul(total, words);
        let first_index = word(self, 8);
        let src = self.add(indices, first_index);
        // for (j = 0; j < n; ++j) args[dst + j] = mesh[src + j];
        let j = self.f.var(&mut self.m, self.u32);
        self.f.store(j, zero);
        let [header, check, body, cont, merge] = [(); 5].map(|_| self.m.id());
        self.f.branch(header);
        self.f.label(header);
        self.f.loop_merge(merge, cont);
        self.f.branch(check);
        self.f.label(check);
        let jv = self.f.load(&mut self.m, self.u32, j);
        let more = self.f.op(&mut self.m, OP_U_LESS_THAN, bool_ty, &[jv, n]);
        self.f.branch_if(more, body, merge);
        self.f.label(body);
        let from = self.add(src, jv);
        let v = self.load(mesh, self.u32, &[zero, from]);
        let to = self.add(dst, jv);
        let q = self.ptr(args, self.u32, &[zero, to]);
        self.f.inst(OP_ATOMIC_STORE, &[q, scope, sem, v]);
        self.f.branch(cont);
        self.f.label(cont);
        let one = self.c(1);
        let next = self.add(jv, one);
        self.f.store(j, next);
        self.f.branch(header);
        self.f.label(merge);
    }

    /// `for (j = 0; j < n; ++j) body(j)`.
    fn repeat(&mut self, n: u32, mut body: impl FnMut(&mut Kx, u32)) {
        let bool_ty = self.m.type_bool();
        let zero = self.c(0);
        let j = self.f.var(&mut self.m, self.u32);
        self.f.store(j, zero);
        let [header, check, inner, cont, merge] = [(); 5].map(|_| self.m.id());
        self.f.branch(header);
        self.f.label(header);
        self.f.loop_merge(merge, cont);
        self.f.branch(check);
        self.f.label(check);
        let jv = self.f.load(&mut self.m, self.u32, j);
        let more = self.f.op(&mut self.m, OP_U_LESS_THAN, bool_ty, &[jv, n]);
        self.f.branch_if(more, inner, merge);
        self.f.label(inner);
        body(self, jv);
        self.f.branch(cont);
        self.f.label(cont);
        let one = self.c(1);
        let next = self.add(jv, one);
        self.f.store(j, next);
        self.f.branch(header);
        self.f.label(merge);
    }

    /// `if (cond) body()`.
    fn when(&mut self, cond: u32, body: impl FnOnce(&mut Kx)) {
        let (then, merge) = (self.m.id(), self.m.id());
        self.f.selection_merge(merge);
        self.f.branch_if(cond, then, merge);
        self.f.label(then);
        body(self);
        self.f.branch(merge);
        self.f.label(merge);
    }

    /// Word `at` of runtime array `var`, as a float.
    fn float_at(&mut self, var: u32, at: u32) -> u32 {
        let zero = self.c(0);
        let w = self.load(var, self.u32, &[zero, at]);
        self.f.op(&mut self.m, OP_BITCAST, self.f32, &[w])
    }

    /// Words `at..at + 3` of runtime array `var`, as a vector.
    fn vec3_at(&mut self, var: u32, at: u32) -> u32 {
        let lanes = [0, 1, 2].map(|k| {
            let off = self.c(k);
            let i = self.add(at, off);
            self.float_at(var, i)
        });
        self.f.construct(&mut self.m, self.v3, &lanes)
    }

    /// Stores vector `v` into words `at..at + 3` of runtime array `var`.
    fn store_vec3(&mut self, var: u32, at: u32, v: u32) {
        let zero = self.c(0);
        for k in 0..3 {
            let lane = self.lane(v, k);
            let bits = self.f.op(&mut self.m, OP_BITCAST, self.u32, &[lane]);
            let off = self.c(k);
            let i = self.add(at, off);
            let q = self.ptr(var, self.u32, &[zero, i]);
            self.f.store(q, bits);
        }
    }

    fn morph(&mut self) {
        let out = self.buffer(0, self.u32, Some(4));
        let src = self.buffer(1, self.u32, Some(4));
        let job = self.buffer(3, self.u32, Some(4));
        let bool_ty = self.m.type_bool();
        let zero = self.c(0);
        let word = |k: &mut Kx, at: u32| {
            let i = k.c(at);
            k.load(job, k.u32, &[zero, i])
        };
        let v = self.thread();
        let vertices = word(self, 0);
        let past = self.ge_u(v, vertices);
        self.return_if(past);
        let stride = word(self, 1);
        let live = word(self, 2);
        let first = word(self, 3);
        let base = self.mul(v, stride);
        self.repeat(stride, |k, w| {
            let i = k.add(base, w);
            let x = k.load(src, k.u32, &[zero, i]);
            let q = k.ptr(out, k.u32, &[zero, i]);
            k.f.store(q, x);
        });
        let p = self.f.var(&mut self.m, self.v3);
        let n = self.f.var(&mut self.m, self.v3);
        let bent = self.f.var(&mut self.m, bool_ty);
        let p0 = self.vec3_at(src, base);
        self.f.store(p, p0);
        let three = self.c(3);
        let at_n = self.add(base, three);
        let n0 = self.vec3_at(src, at_n);
        self.f.store(n, n0);
        let no = self.m.const_bool(false);
        self.f.store(bent, no);
        self.repeat(live, |k, t| {
            let two = k.c(2);
            let four = k.c(4);
            let five = k.c(5);
            let t2 = k.mul(t, two);
            let at_t = k.add(t2, four);
            let at_w = k.add(t2, five);
            let target = k.load(job, k.u32, &[zero, at_t]);
            let weight = k.float_at(job, at_w);
            let mask = k.c(0x7fff_ffff);
            let index = k.f.op(&mut k.m, OP_BITWISE_AND, k.u32, &[target, mask]);
            let row = k.mul(index, vertices);
            let row = k.add(row, v);
            let six = k.c(6);
            let d = k.mul(row, six);
            let d = k.add(first, d);
            let dp = k.vec3_at(src, d);
            let dp =
                k.f.op(&mut k.m, OP_VECTOR_TIMES_SCALAR, k.v3, &[dp, weight]);
            let pv = k.f.load(&mut k.m, k.v3, p);
            let pv = k.fadd(k.v3, pv, dp);
            k.f.store(p, pv);
            let shift = k.c(31);
            let top =
                k.f.op(&mut k.m, OP_SHIFT_RIGHT_LOGICAL, k.u32, &[target, shift]);
            let normals = k.f.op(&mut k.m, OP_I_NOT_EQUAL, bool_ty, &[top, zero]);
            k.when(normals, |k| {
                let three = k.c(3);
                let at = k.add(d, three);
                let dn = k.vec3_at(src, at);
                let dn =
                    k.f.op(&mut k.m, OP_VECTOR_TIMES_SCALAR, k.v3, &[dn, weight]);
                let nv = k.f.load(&mut k.m, k.v3, n);
                let nv = k.fadd(k.v3, nv, dn);
                k.f.store(n, nv);
                let yes = k.m.const_bool(true);
                k.f.store(bent, yes);
            });
        });
        let nv = self.f.load(&mut self.m, self.v3, n);
        let len = self.f.ext(&mut self.m, self.f32, GL_LENGTH, &[nv]);
        let tiny = self.m.const_f32(1e-12);
        let long = self
            .f
            .op(&mut self.m, OP_F_ORD_GREATER_THAN, bool_ty, &[len, tiny]);
        let was = self.f.load(&mut self.m, bool_ty, bent);
        let both = self
            .f
            .op(&mut self.m, OP_LOGICAL_AND, bool_ty, &[was, long]);
        self.when(both, |k| {
            let nv = k.f.load(&mut k.m, k.v3, n);
            let one = k.m.const_f32(1.0);
            let inv = k.f.op(&mut k.m, OP_F_DIV, k.f32, &[one, len]);
            let unit = k.f.op(&mut k.m, OP_VECTOR_TIMES_SCALAR, k.v3, &[nv, inv]);
            k.f.store(n, unit);
        });
        let pv = self.f.load(&mut self.m, self.v3, p);
        self.store_vec3(out, base, pv);
        let nv = self.f.load(&mut self.m, self.v3, n);
        self.store_vec3(out, at_n, nv);
    }

    fn reset_args(&mut self) {
        let args = self.buffer(2, self.u32, Some(4));
        let jobs = self.buffer(3, self.job, Some(crate::kernel::JOB_BYTES as u32));
        let i = self.thread();
        let zero = self.c(0);
        let counts_at = self.c(COUNTS);
        let counts = self.load(jobs, self.u4, &[zero, i, counts_at]);
        let slot = self.f.extract(&mut self.m, self.u32, counts, 2);
        let five = self.c(5);
        let at = self.mul(slot, five);
        let init_at = self.c(INIT);
        let init = self.load(jobs, self.u4, &[zero, i, init_at]);
        let init4_at = self.c(INIT4);
        let init4 = self.load(jobs, self.u32, &[zero, i, init4_at]);
        for k in 0..5u32 {
            let v = if k < 4 {
                self.f.extract(&mut self.m, self.u32, init, k)
            } else {
                init4
            };
            let off = self.c(k);
            let to = self.add(at, off);
            let p = self.ptr(args, self.u32, &[zero, to]);
            self.f.store(p, v);
        }
    }
}
