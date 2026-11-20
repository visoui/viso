//! The renderer's compute kernels, in every language a backend that
//! dispatches reads: MSL, WGSL, HLSL, and SPIR-V written to match the WGSL.
//!
//! A kernel binds four buffers, slots `0..4`; [`Kernel::writes`] names the
//! slots it writes. Slot 2 is always the draws' arguments, slot 3 a job
//! record of [`JOB_BYTES`].
//!
//! A job record, every word little-endian:
//!
//! ```text
//!   0  planes   6 × vec4   the view's frustum, inward
//!  96  lag      vec4       x: how far back each row's motion is drawn
//! 112  sphere   vec4       rows: the mesh's sphere; clusters: the eye, w the cone test
//! 128  counts   uvec4      rows: (rows, first kept, args, first row)
//!                          clusters: (clusters, row, args, first index word)
//! 144  init     uvec4 + u32  the five words the arguments start each frame at
//! 164  padding to 256
//! ```

use std::sync::OnceLock;

use viso_gpu_abi::{ShaderCode, ShaderLang};

/// The MSL types and helpers every kernel shares.
macro_rules! msl_types {
    () => {
        r#"
struct Row {
    float4 r0;
    float4 r1;
    float4 r2;
    float4 color;
    float4 motion;
};

struct Job {
    float4 planes[6];
    float4 lag;
    float4 sphere;
    uint4 counts;
    uint4 init;
    uint init4;
    uint pad0;
    uint pad1;
    uint pad2;
    float4 pad[5];
};

static float3 place(Row r, float3 c, float lag) {
    return float3(
        dot(r.r0.xyz, c) + r.r0.w,
        dot(r.r1.xyz, c) + r.r1.w,
        dot(r.r2.xyz, c) + r.r2.w) - r.motion.xyz * lag;
}

static float widest(Row r) {
    float3 c0 = float3(r.r0.x, r.r1.x, r.r2.x);
    float3 c1 = float3(r.r0.y, r.r1.y, r.r2.y);
    float3 c2 = float3(r.r0.z, r.r1.z, r.r2.z);
    return max(dot(c0, c0), max(dot(c1, c1), dot(c2, c2)));
}

static float narrowest(Row r) {
    float3 c0 = float3(r.r0.x, r.r1.x, r.r2.x);
    float3 c1 = float3(r.r0.y, r.r1.y, r.r2.y);
    float3 c2 = float3(r.r0.z, r.r1.z, r.r2.z);
    return min(dot(c0, c0), min(dot(c1, c1), dot(c2, c2)));
}

static bool seen(device const Job& job, float3 at, float radius) {
    for (int k = 0; k < 6; ++k) {
        float4 p = job.planes[k];
        if (dot(p.xyz, at) + p.w + radius * length(p.xyz) < 0.0) {
            return false;
        }
    }
    return true;
}
"#
    };
}

/// The WGSL types and helpers every kernel shares.
macro_rules! wgsl_types {
    () => {
        r#"struct Row {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    color: vec4<f32>,
    motion: vec4<f32>,
}

struct Job {
    planes: array<vec4<f32>, 6>,
    lag: vec4<f32>,
    sphere: vec4<f32>,
    counts: vec4<u32>,
    init: vec4<u32>,
    init4: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
    pad: array<vec4<f32>, 5>,
}

fn place(r: Row, c: vec3<f32>, lag: f32) -> vec3<f32> {
    return vec3<f32>(
        dot(r.r0.xyz, c) + r.r0.w,
        dot(r.r1.xyz, c) + r.r1.w,
        dot(r.r2.xyz, c) + r.r2.w) - r.motion.xyz * lag;
}

fn widest(r: Row) -> f32 {
    let c0 = vec3<f32>(r.r0.x, r.r1.x, r.r2.x);
    let c1 = vec3<f32>(r.r0.y, r.r1.y, r.r2.y);
    let c2 = vec3<f32>(r.r0.z, r.r1.z, r.r2.z);
    return max(dot(c0, c0), max(dot(c1, c1), dot(c2, c2)));
}

fn narrowest(r: Row) -> f32 {
    let c0 = vec3<f32>(r.r0.x, r.r1.x, r.r2.x);
    let c1 = vec3<f32>(r.r0.y, r.r1.y, r.r2.y);
    let c2 = vec3<f32>(r.r0.z, r.r1.z, r.r2.z);
    return min(dot(c0, c0), min(dot(c1, c1), dot(c2, c2)));
}
"#
    };
}

/// The HLSL types and helpers every kernel shares.
macro_rules! hlsl_types {
    () => {
        r#"struct Row {
    float4 r0;
    float4 r1;
    float4 r2;
    float4 color;
    float4 motion;
};

struct Job {
    float4 planes[6];
    float4 lag;
    float4 sphere;
    uint4 counts;
    uint4 init;
    uint init4;
    uint pad0;
    uint pad1;
    uint pad2;
    float4 pad[5];
};

float3 place(Row r, float3 c, float lag) {
    return float3(
        dot(r.r0.xyz, c) + r.r0.w,
        dot(r.r1.xyz, c) + r.r1.w,
        dot(r.r2.xyz, c) + r.r2.w) - r.motion.xyz * lag;
}

float widest(Row r) {
    float3 c0 = float3(r.r0.x, r.r1.x, r.r2.x);
    float3 c1 = float3(r.r0.y, r.r1.y, r.r2.y);
    float3 c2 = float3(r.r0.z, r.r1.z, r.r2.z);
    return max(dot(c0, c0), max(dot(c1, c1), dot(c2, c2)));
}

float narrowest(Row r) {
    float3 c0 = float3(r.r0.x, r.r1.x, r.r2.x);
    float3 c1 = float3(r.r0.y, r.r1.y, r.r2.y);
    float3 c2 = float3(r.r0.z, r.r1.z, r.r2.z);
    return min(dot(c0, c0), min(dot(c1, c1), dot(c2, c2)));
}

bool seen(Job j, float3 at, float radius) {
    [unroll]
    for (int k = 0; k < 6; ++k) {
        float4 p = j.planes[k];
        if (dot(p.xyz, at) + p.w + radius * length(p.xyz) < 0.0) {
            return false;
        }
    }
    return true;
}
"#
    };
}

/// A compute kernel of the renderer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kernel {
    /// Culls one bucket's rows against a view: each row's sphere tested
    /// against the job's six planes, the rows it sees appended to the kept
    /// rows (slot 1) from the job's first, counted into its arguments'
    /// instance count. One thread a row, [`CULL_THREADS`] a group; slot 0
    /// the rows, slot 3 the job.
    CullRows,
    /// Culls one placed mesh's clusters against a view: each cluster's
    /// sphere against the planes, its normal cone against the eye, the
    /// indices of those it keeps appended past the arguments in slot 2,
    /// counted into its arguments' index count. One thread a cluster,
    /// [`CULL_THREADS`] a group; slot 0 the rows, slot 1 the mesh's
    /// clusters, slot 3 the job.
    CullClusters,
    /// Starts each job's arguments over at its five words. One thread a
    /// job, one a group, the whole job list in slot 3.
    ResetArgs,
    /// Morphs one mesh's vertices by its live targets' weights: each vertex
    /// copied from its base (slot 1) into slot 0, its position moved by
    /// each target's offset times the target's weight, its normal too for
    /// a target with normals and then normalized. One thread a vertex,
    /// [`MORPH_THREADS`] a group; slot 3 the job, its words:
    ///
    /// ```text
    ///  0  vertices, the words of one vertex, live targets, the first
    ///     offset's word in slot 1
    ///  4  each live target: its index (its top bit set where it moves
    ///     normals), then its weight's bits, up to MORPH_TARGETS
    /// ```
    ///
    /// Slot 1 holds the base vertices, laid out as the mesh's, then each
    /// target's six words a vertex: its position's and its normal's offset.
    Morph,
    /// Each splat's depth key along a view: one thread a splat,
    /// [`SORT_THREADS`] a group, the key and the splat's index written to
    /// the scratch as a pair. The splat sort's job record is laid out as
    /// [`crate::kernel_sort`] says.
    SplatKeys,
    /// Counts each [`SORT_GROUP`] of pairs' digits: one thread a digit, the
    /// counts by digit then group.
    RadixCount,
    /// Each [`SORT_GROUP`] counts' exclusive sum, and their total: one
    /// thread a run.
    RadixScan,
    /// Each run's offset: the totals before it summed.
    RadixOffsets,
    /// Each pair to its place, stable: its digit's offset for its group,
    /// plus the pairs ahead of it in its group with the same digit; on the
    /// last pass the splat itself copied there instead.
    RadixScatter,
}

/// The threads of one of [`Kernel::SplatKeys`]', [`Kernel::RadixScan`]'s or
/// [`Kernel::RadixOffsets`]' groups.
pub const SORT_THREADS: u32 = 64;

/// The pairs one of [`Kernel::RadixCount`]'s or [`Kernel::RadixScatter`]'s
/// groups takes, a thread each.
pub const SORT_GROUP: u32 = 256;

/// The threads of one of [`Kernel::Morph`]'s groups.
pub const MORPH_THREADS: u32 = 64;

/// The most targets one [`Kernel::Morph`] job blends.
pub const MORPH_TARGETS: usize = (JOB_BYTES / 4 - 4) / 2;

/// The threads of one of [`Kernel::CullRows`]' or [`Kernel::CullClusters`]'
/// groups.
pub const CULL_THREADS: u32 = 64;

/// The bytes of one job record, padded to the 256-byte alignment a storage
/// binding's offset keeps.
pub const JOB_BYTES: usize = 256;

/// The words of one cluster's record in a mesh's clusters: its sphere,
/// its cone, then its first index word and triangle count, two spare.
pub const CLUSTER_WORDS: usize = 12;

/// The most triangles a cluster holds.
pub const CLUSTER_TRIANGLES: usize = 64;

impl Kernel {
    /// Its entry point.
    pub const fn entry(self) -> &'static str {
        match self {
            Kernel::CullRows => "cull_rows",
            Kernel::CullClusters => "cull_clusters",
            Kernel::ResetArgs => "reset_args",
            Kernel::Morph => "morph",
            Kernel::SplatKeys => "splat_keys",
            Kernel::RadixCount => "radix_count",
            Kernel::RadixScan => "radix_scan",
            Kernel::RadixOffsets => "radix_offsets",
            Kernel::RadixScatter => "radix_scatter",
        }
    }

    /// The threads of one of its groups.
    pub const fn threads(self) -> u32 {
        match self {
            Kernel::CullRows | Kernel::CullClusters => CULL_THREADS,
            Kernel::ResetArgs => 1,
            Kernel::Morph => MORPH_THREADS,
            Kernel::SplatKeys | Kernel::RadixScan | Kernel::RadixOffsets => SORT_THREADS,
            Kernel::RadixCount | Kernel::RadixScatter => SORT_GROUP,
        }
    }

    /// The slots it writes, a bit each.
    pub const fn writes(self) -> u8 {
        match self {
            Kernel::CullRows => 0b0110,
            Kernel::CullClusters | Kernel::ResetArgs => 0b0100,
            Kernel::Morph => 0b0001,
            Kernel::SplatKeys | Kernel::RadixCount | Kernel::RadixScan | Kernel::RadixOffsets => {
                0b0010
            }
            Kernel::RadixScatter => 0b0110,
        }
    }

    /// Its code in `lang`, where it has some.
    pub fn code(self, lang: ShaderLang) -> Option<ShaderCode> {
        Some(match lang {
            ShaderLang::Msl => ShaderCode::Msl(self.source(MSL, crate::kernel_sort::MSL)),
            ShaderLang::Wgsl => ShaderCode::Wgsl(self.wgsl()),
            ShaderLang::Hlsl => ShaderCode::Hlsl(self.source(HLSL, crate::kernel_sort::HLSL)),
            ShaderLang::SpirV => {
                static SPIRV: [OnceLock<Vec<u8>>; 9] = [const { OnceLock::new() }; 9];
                let i = self as usize;
                ShaderCode::SpirV(SPIRV[i].get_or_init(|| crate::kernel_spirv::kernel_spirv(self)))
            }
            _ => return None,
        })
    }

    /// Its WGSL.
    pub const fn wgsl(self) -> &'static str {
        self.source(WGSL, crate::kernel_sort::WGSL)
    }

    const fn source(self, of: [&'static str; 4], sort: [&'static str; 5]) -> &'static str {
        match self {
            Kernel::CullRows => of[0],
            Kernel::CullClusters => of[1],
            Kernel::ResetArgs => of[2],
            Kernel::Morph => of[3],
            Kernel::SplatKeys => sort[0],
            Kernel::RadixCount => sort[1],
            Kernel::RadixScan => sort[2],
            Kernel::RadixOffsets => sort[3],
            Kernel::RadixScatter => sort[4],
        }
    }
}

const MSL: [&str; 4] = [
    concat!(
        "#include <metal_stdlib>\nusing namespace metal;\n",
        msl_types!(),
        r#"
kernel void cull_rows(
    device const Row* rows [[buffer(0)]],
    device Row* kept [[buffer(1)]],
    device atomic_uint* args [[buffer(2)]],
    device const Job& job [[buffer(3)]],
    uint i [[thread_position_in_grid]])
{
    if (i >= job.counts.x) {
        return;
    }
    Row r = rows[job.counts.w + i];
    float3 at = place(r, job.sphere.xyz, job.lag.x);
    float radius = job.sphere.w * sqrt(widest(r));
    if (!seen(job, at, radius)) {
        return;
    }
    uint n = atomic_fetch_add_explicit(&args[job.counts.z * 5 + 1], 1u, memory_order_relaxed);
    kept[job.counts.y + n] = r;
}
"#
    ),
    concat!(
        "#include <metal_stdlib>\nusing namespace metal;\n",
        msl_types!(),
        r#"
kernel void cull_clusters(
    device const Row* rows [[buffer(0)]],
    device const uint* mesh [[buffer(1)]],
    device atomic_uint* args [[buffer(2)]],
    device const Job& job [[buffer(3)]],
    uint c [[thread_position_in_grid]])
{
    if (c >= job.counts.x) {
        return;
    }
    Row r = rows[job.counts.y];
    uint base = c * 12;
    float4 sphere = float4(as_type<float>(mesh[base]), as_type<float>(mesh[base + 1]),
        as_type<float>(mesh[base + 2]), as_type<float>(mesh[base + 3]));
    float4 cone = float4(as_type<float>(mesh[base + 4]), as_type<float>(mesh[base + 5]),
        as_type<float>(mesh[base + 6]), as_type<float>(mesh[base + 7]));
    float3 at = place(r, sphere.xyz, job.lag.x);
    float wide = widest(r);
    float radius = sphere.w * sqrt(wide);
    if (!seen(job, at, radius)) {
        return;
    }
    if (job.sphere.w > 0.5 && cone.w < 1.0 && wide <= narrowest(r) * 1.02) {
        float3 axis = normalize(float3(dot(r.r0.xyz, cone.xyz), dot(r.r1.xyz, cone.xyz),
            dot(r.r2.xyz, cone.xyz)));
        float3 d = at - job.sphere.xyz;
        if (dot(d, axis) >= cone.w * length(d) + radius) {
            return;
        }
    }
    uint n = mesh[base + 9] * 3;
    uint dst = job.counts.w
        + atomic_fetch_add_explicit(&args[job.counts.z * 5], n, memory_order_relaxed);
    uint src = job.counts.x * 12 + mesh[base + 8];
    for (uint j = 0; j < n; ++j) {
        atomic_store_explicit(&args[dst + j], mesh[src + j], memory_order_relaxed);
    }
}
"#
    ),
    concat!(
        "#include <metal_stdlib>\nusing namespace metal;\n",
        msl_types!(),
        r#"
kernel void reset_args(
    device uint* args [[buffer(2)]],
    device const Job* jobs [[buffer(3)]],
    uint i [[thread_position_in_grid]])
{
    uint at = jobs[i].counts.z * 5;
    args[at] = jobs[i].init.x;
    args[at + 1] = jobs[i].init.y;
    args[at + 2] = jobs[i].init.z;
    args[at + 3] = jobs[i].init.w;
    args[at + 4] = jobs[i].init4;
}
"#
    ),
    r#"#include <metal_stdlib>
using namespace metal;

kernel void morph(
    device uint* out [[buffer(0)]],
    device const uint* src [[buffer(1)]],
    device const uint* job [[buffer(3)]],
    uint v [[thread_position_in_grid]])
{
    uint vertices = job[0];
    if (v >= vertices) {
        return;
    }
    uint stride = job[1];
    uint base = v * stride;
    for (uint w = 0; w < stride; ++w) {
        out[base + w] = src[base + w];
    }
    float3 p = float3(as_type<float>(src[base]), as_type<float>(src[base + 1]),
        as_type<float>(src[base + 2]));
    float3 n = float3(as_type<float>(src[base + 3]), as_type<float>(src[base + 4]),
        as_type<float>(src[base + 5]));
    bool bent = false;
    for (uint k = 0; k < job[2]; ++k) {
        uint t = job[4 + 2 * k];
        float weight = as_type<float>(job[5 + 2 * k]);
        uint d = job[3] + ((t & 0x7fffffffu) * vertices + v) * 6;
        p += weight * float3(as_type<float>(src[d]), as_type<float>(src[d + 1]),
            as_type<float>(src[d + 2]));
        if ((t >> 31) != 0u) {
            n += weight * float3(as_type<float>(src[d + 3]), as_type<float>(src[d + 4]),
                as_type<float>(src[d + 5]));
            bent = true;
        }
    }
    float len = length(n);
    if (bent && len > 1e-12) {
        n = n / len;
    }
    out[base] = as_type<uint>(p.x);
    out[base + 1] = as_type<uint>(p.y);
    out[base + 2] = as_type<uint>(p.z);
    out[base + 3] = as_type<uint>(n.x);
    out[base + 4] = as_type<uint>(n.y);
    out[base + 5] = as_type<uint>(n.z);
}
"#,
];

const WGSL: [&str; 4] = [
    concat!(
        wgsl_types!(),
        r#"
@group(0) @binding(0) var<storage, read> rows: array<Row>;
@group(0) @binding(1) var<storage, read_write> kept: array<Row>;
@group(0) @binding(2) var<storage, read_write> args: array<atomic<u32>>;
@group(0) @binding(3) var<storage, read> job: Job;

fn seen(at: vec3<f32>, radius: f32) -> bool {
    for (var k = 0u; k < 6u; k = k + 1u) {
        let p = job.planes[k];
        if (dot(p.xyz, at) + p.w + radius * length(p.xyz) < 0.0) {
            return false;
        }
    }
    return true;
}

@compute @workgroup_size(64)
fn cull_rows(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= job.counts.x) {
        return;
    }
    let r = rows[job.counts.w + i];
    let at = place(r, job.sphere.xyz, job.lag.x);
    let radius = job.sphere.w * sqrt(widest(r));
    if (!seen(at, radius)) {
        return;
    }
    let n = atomicAdd(&args[job.counts.z * 5u + 1u], 1u);
    kept[job.counts.y + n] = r;
}
"#
    ),
    concat!(
        wgsl_types!(),
        r#"
@group(0) @binding(0) var<storage, read> rows: array<Row>;
@group(0) @binding(1) var<storage, read> mesh: array<u32>;
@group(0) @binding(2) var<storage, read_write> args: array<atomic<u32>>;
@group(0) @binding(3) var<storage, read> job: Job;

fn seen(at: vec3<f32>, radius: f32) -> bool {
    for (var k = 0u; k < 6u; k = k + 1u) {
        let p = job.planes[k];
        if (dot(p.xyz, at) + p.w + radius * length(p.xyz) < 0.0) {
            return false;
        }
    }
    return true;
}

@compute @workgroup_size(64)
fn cull_clusters(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = id.x;
    if (c >= job.counts.x) {
        return;
    }
    let r = rows[job.counts.y];
    let base = c * 12u;
    let sphere = vec4<f32>(bitcast<f32>(mesh[base]), bitcast<f32>(mesh[base + 1u]),
        bitcast<f32>(mesh[base + 2u]), bitcast<f32>(mesh[base + 3u]));
    let cone = vec4<f32>(bitcast<f32>(mesh[base + 4u]), bitcast<f32>(mesh[base + 5u]),
        bitcast<f32>(mesh[base + 6u]), bitcast<f32>(mesh[base + 7u]));
    let at = place(r, sphere.xyz, job.lag.x);
    let wide = widest(r);
    let radius = sphere.w * sqrt(wide);
    if (!seen(at, radius)) {
        return;
    }
    if (job.sphere.w > 0.5 && cone.w < 1.0 && wide <= narrowest(r) * 1.02) {
        let axis = normalize(vec3<f32>(dot(r.r0.xyz, cone.xyz), dot(r.r1.xyz, cone.xyz),
            dot(r.r2.xyz, cone.xyz)));
        let d = at - job.sphere.xyz;
        if (dot(d, axis) >= cone.w * length(d) + radius) {
            return;
        }
    }
    let n = mesh[base + 9u] * 3u;
    let dst = job.counts.w + atomicAdd(&args[job.counts.z * 5u], n);
    let src = job.counts.x * 12u + mesh[base + 8u];
    for (var j = 0u; j < n; j = j + 1u) {
        atomicStore(&args[dst + j], mesh[src + j]);
    }
}
"#
    ),
    concat!(
        wgsl_types!(),
        r#"
@group(0) @binding(2) var<storage, read_write> args: array<u32>;
@group(0) @binding(3) var<storage, read> jobs: array<Job>;

@compute @workgroup_size(1)
fn reset_args(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = jobs[id.x].counts.z * 5u;
    args[at] = jobs[id.x].init.x;
    args[at + 1u] = jobs[id.x].init.y;
    args[at + 2u] = jobs[id.x].init.z;
    args[at + 3u] = jobs[id.x].init.w;
    args[at + 4u] = jobs[id.x].init4;
}
"#
    ),
    r#"
@group(0) @binding(0) var<storage, read_write> out: array<u32>;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(3) var<storage, read> job: array<u32>;

@compute @workgroup_size(64)
fn morph(@builtin(global_invocation_id) id: vec3<u32>) {
    let v = id.x;
    let vertices = job[0];
    if (v >= vertices) {
        return;
    }
    let stride = job[1];
    let base = v * stride;
    for (var w = 0u; w < stride; w = w + 1u) {
        out[base + w] = src[base + w];
    }
    var p = vec3<f32>(bitcast<f32>(src[base]), bitcast<f32>(src[base + 1u]),
        bitcast<f32>(src[base + 2u]));
    var n = vec3<f32>(bitcast<f32>(src[base + 3u]), bitcast<f32>(src[base + 4u]),
        bitcast<f32>(src[base + 5u]));
    var bent = false;
    for (var k = 0u; k < job[2]; k = k + 1u) {
        let t = job[4u + 2u * k];
        let weight = bitcast<f32>(job[5u + 2u * k]);
        let d = job[3] + ((t & 0x7fffffffu) * vertices + v) * 6u;
        p = p + weight * vec3<f32>(bitcast<f32>(src[d]), bitcast<f32>(src[d + 1u]),
            bitcast<f32>(src[d + 2u]));
        if ((t >> 31u) != 0u) {
            n = n + weight * vec3<f32>(bitcast<f32>(src[d + 3u]), bitcast<f32>(src[d + 4u]),
                bitcast<f32>(src[d + 5u]));
            bent = true;
        }
    }
    let len = length(n);
    if (bent && len > 1e-12) {
        n = n / len;
    }
    out[base] = bitcast<u32>(p.x);
    out[base + 1u] = bitcast<u32>(p.y);
    out[base + 2u] = bitcast<u32>(p.z);
    out[base + 3u] = bitcast<u32>(n.x);
    out[base + 4u] = bitcast<u32>(n.y);
    out[base + 5u] = bitcast<u32>(n.z);
}
"#,
];

const HLSL: [&str; 4] = [
    concat!(
        hlsl_types!(),
        r#"
StructuredBuffer<Row> rows : register(t0);
RWStructuredBuffer<Row> kept : register(u1);
RWByteAddressBuffer args : register(u2);
StructuredBuffer<Job> job : register(t3);

[numthreads(64, 1, 1)]
void cull_rows(uint3 id : SV_DispatchThreadID)
{
    Job j = job[0];
    uint i = id.x;
    if (i >= j.counts.x) {
        return;
    }
    Row r = rows[j.counts.w + i];
    float3 at = place(r, j.sphere.xyz, j.lag.x);
    float radius = j.sphere.w * sqrt(widest(r));
    if (!seen(j, at, radius)) {
        return;
    }
    uint n;
    args.InterlockedAdd((j.counts.z * 5 + 1) * 4, 1, n);
    kept[j.counts.y + n] = r;
}
"#
    ),
    concat!(
        hlsl_types!(),
        r#"
StructuredBuffer<Row> rows : register(t0);
ByteAddressBuffer mesh : register(t1);
RWByteAddressBuffer args : register(u2);
StructuredBuffer<Job> job : register(t3);

[numthreads(64, 1, 1)]
void cull_clusters(uint3 id : SV_DispatchThreadID)
{
    Job j = job[0];
    uint c = id.x;
    if (c >= j.counts.x) {
        return;
    }
    Row r = rows[j.counts.y];
    uint base = c * 12;
    float4 sphere = asfloat(mesh.Load4(base * 4));
    float4 cone = asfloat(mesh.Load4((base + 4) * 4));
    float3 at = place(r, sphere.xyz, j.lag.x);
    float wide = widest(r);
    float radius = sphere.w * sqrt(wide);
    if (!seen(j, at, radius)) {
        return;
    }
    if (j.sphere.w > 0.5 && cone.w < 1.0 && wide <= narrowest(r) * 1.02) {
        float3 axis = normalize(float3(dot(r.r0.xyz, cone.xyz), dot(r.r1.xyz, cone.xyz),
            dot(r.r2.xyz, cone.xyz)));
        float3 d = at - j.sphere.xyz;
        if (dot(d, axis) >= cone.w * length(d) + radius) {
            return;
        }
    }
    uint n = mesh.Load((base + 9) * 4) * 3;
    uint got;
    args.InterlockedAdd(j.counts.z * 20, n, got);
    uint dst = j.counts.w + got;
    uint src = j.counts.x * 12 + mesh.Load((base + 8) * 4);
    for (uint k = 0; k < n; ++k) {
        args.Store((dst + k) * 4, mesh.Load((src + k) * 4));
    }
}
"#
    ),
    concat!(
        hlsl_types!(),
        r#"
RWByteAddressBuffer args : register(u2);
StructuredBuffer<Job> jobs : register(t3);

[numthreads(1, 1, 1)]
void reset_args(uint3 id : SV_DispatchThreadID)
{
    Job j = jobs[id.x];
    uint at = j.counts.z * 20;
    args.Store4(at, j.init);
    args.Store(at + 16, j.init4);
}
"#
    ),
    r#"
RWByteAddressBuffer out_words : register(u0);
ByteAddressBuffer src : register(t1);
ByteAddressBuffer job : register(t3);

[numthreads(64, 1, 1)]
void morph(uint3 id : SV_DispatchThreadID)
{
    uint v = id.x;
    uint vertices = job.Load(0);
    if (v >= vertices) {
        return;
    }
    uint stride = job.Load(4);
    uint base = v * stride;
    for (uint w = 0; w < stride; ++w) {
        out_words.Store((base + w) * 4, src.Load((base + w) * 4));
    }
    float3 p = asfloat(src.Load3(base * 4));
    float3 n = asfloat(src.Load3((base + 3) * 4));
    bool bent = false;
    uint live = job.Load(8);
    uint first = job.Load(12);
    for (uint k = 0; k < live; ++k) {
        uint t = job.Load((4 + 2 * k) * 4);
        float weight = asfloat(job.Load((5 + 2 * k) * 4));
        uint d = first + ((t & 0x7fffffffu) * vertices + v) * 6;
        p += weight * asfloat(src.Load3(d * 4));
        if ((t >> 31) != 0u) {
            n += weight * asfloat(src.Load3((d + 3) * 4));
            bent = true;
        }
    }
    float len = length(n);
    if (bent && len > 1e-12) {
        n = n / len;
    }
    out_words.Store3(base * 4, asuint(p));
    out_words.Store3((base + 3) * 4, asuint(n));
}
"#,
];

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [(Kernel, &str); 9] = [
        (Kernel::CullRows, "kernel_cull_rows"),
        (Kernel::CullClusters, "kernel_cull_clusters"),
        (Kernel::ResetArgs, "kernel_reset_args"),
        (Kernel::Morph, "kernel_morph"),
        (Kernel::SplatKeys, "kernel_splat_keys"),
        (Kernel::RadixCount, "kernel_radix_count"),
        (Kernel::RadixScan, "kernel_radix_scan"),
        (Kernel::RadixOffsets, "kernel_radix_offsets"),
        (Kernel::RadixScatter, "kernel_radix_scatter"),
    ];

    #[test]
    fn the_kernels_spirv_passes_the_khronos_validator() {
        for (kernel, name) in ALL {
            let Some(ShaderCode::SpirV(spirv)) = kernel.code(ShaderLang::SpirV) else {
                panic!("{name} has SPIR-V");
            };
            if let Some(Err(e)) = viso_spirv::khronos_validate(spirv, "vulkan1.0") {
                panic!("{name}: {e}");
            }
        }
    }

    #[test]
    fn the_kernels_wgsl_is_valid() {
        for (kernel, name) in ALL {
            let module = naga::front::wgsl::parse_str(kernel.wgsl())
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(kernel.wgsl())));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    #[test]
    fn a_job_record_is_the_size_every_language_lays_it_out_at() {
        // Six planes, the lag, the sphere, the counts, the first four words
        // the arguments start at, the fifth and three spare, five of padding.
        assert_eq!(6 * 16 + 16 + 16 + 16 + 16 + 16 + 5 * 16, JOB_BYTES);
        for (kernel, _) in ALL {
            for lang in [
                ShaderLang::Msl,
                ShaderLang::Wgsl,
                ShaderLang::Hlsl,
                ShaderLang::SpirV,
            ] {
                assert!(kernel.code(lang).is_some());
            }
            assert!(kernel.code(ShaderLang::Glsl).is_none());
            // Every culling kernel writes the arguments; the morph its
            // vertices; the sort its scratch.
            let writes = match kernel {
                Kernel::Morph => 0b0001,
                Kernel::CullRows | Kernel::CullClusters | Kernel::ResetArgs => 0b0100,
                _ => 0b0010,
            };
            assert_ne!(kernel.writes() & writes, 0);
        }
    }
}
