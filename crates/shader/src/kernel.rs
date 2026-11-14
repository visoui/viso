//! The renderer's compute kernels, in every language a backend that
//! dispatches reads: MSL, WGSL, HLSL, and SPIR-V frozen from the WGSL.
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
//! 128  counts   uvec4      rows: (rows, first kept, args, 0)
//!                          clusters: (clusters, row, args, first index word)
//! 144  init     uvec4 + u32  the five words the arguments start each frame at
//! 164  padding to 256
//! ```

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
}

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
        }
    }

    /// The threads of one of its groups.
    pub const fn threads(self) -> u32 {
        match self {
            Kernel::CullRows | Kernel::CullClusters => CULL_THREADS,
            Kernel::ResetArgs => 1,
        }
    }

    /// The slots it writes, a bit each.
    pub const fn writes(self) -> u8 {
        match self {
            Kernel::CullRows => 0b0110,
            Kernel::CullClusters | Kernel::ResetArgs => 0b0100,
        }
    }

    /// Its code in `lang`, where it has some.
    pub fn code(self, lang: ShaderLang) -> Option<ShaderCode> {
        Some(match lang {
            ShaderLang::Msl => ShaderCode::Msl(self.source(MSL)),
            ShaderLang::Wgsl => ShaderCode::Wgsl(self.wgsl()),
            ShaderLang::Hlsl => ShaderCode::Hlsl(self.source(HLSL)),
            ShaderLang::SpirV => ShaderCode::SpirV(match self {
                Kernel::CullRows => CULL_ROWS_SPIRV,
                Kernel::CullClusters => CULL_CLUSTERS_SPIRV,
                Kernel::ResetArgs => RESET_SPIRV,
            }),
            _ => return None,
        })
    }

    /// Its WGSL, which the SPIR-V is frozen from.
    pub const fn wgsl(self) -> &'static str {
        self.source(WGSL)
    }

    const fn source(self, of: [&'static str; 3]) -> &'static str {
        match self {
            Kernel::CullRows => of[0],
            Kernel::CullClusters => of[1],
            Kernel::ResetArgs => of[2],
        }
    }
}

const CULL_ROWS_SPIRV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/spirv/kernel_cull_rows.spv"
));
const CULL_CLUSTERS_SPIRV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/spirv/kernel_cull_clusters.spv"
));
const RESET_SPIRV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/spirv/kernel_reset_args.spv"
));

const MSL: [&str; 3] = [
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
    Row r = rows[i];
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
];

const WGSL: [&str; 3] = [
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
    let r = rows[i];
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
];

const HLSL: [&str; 3] = [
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
    Row r = rows[i];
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
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ALL: [(Kernel, &str); 3] = [
        (Kernel::CullRows, "kernel_cull_rows"),
        (Kernel::CullClusters, "kernel_cull_clusters"),
        (Kernel::ResetArgs, "kernel_reset_args"),
    ];

    /// The SPIR-V naga makes of `wgsl`.
    fn compile(wgsl: &str) -> Vec<u8> {
        let module = naga::front::wgsl::parse_str(wgsl).unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        let options = naga::back::spv::Options {
            lang_version: (1, 0),
            flags: naga::back::spv::WriterFlags::empty(),
            force_loop_bounding: false,
            ..Default::default()
        };
        let words = naga::back::spv::write_vec(&module, &info, &options, None).unwrap();
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn the_kernels_spirv_is_what_their_wgsl_compiles_to() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spirv");
        let bless = std::env::var_os("VISO_BLESS_SPIRV").is_some();
        for (kernel, name) in ALL {
            let spirv = compile(kernel.wgsl());
            let path = dir.join(format!("{name}.spv"));
            if bless {
                std::fs::write(&path, &spirv).unwrap();
                continue;
            }
            let Some(ShaderCode::SpirV(frozen)) = kernel.code(ShaderLang::SpirV) else {
                panic!("{name} has SPIR-V");
            };
            assert!(
                frozen == spirv.as_slice(),
                "{name}.spv is stale: VISO_BLESS_SPIRV=1"
            );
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
            // Every kernel writes the arguments.
            assert_ne!(kernel.writes() & 0b0100, 0);
        }
    }
}
