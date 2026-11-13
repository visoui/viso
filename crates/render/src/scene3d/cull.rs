//! Body buckets culled on the GPU: a kernel tests each row's bounding sphere
//! against the view's frustum, appends the rows it sees to a compacted
//! buffer and counts them into an indirect draw's arguments, which the
//! bucket is drawn through.
//!
//! The lane enters it for a frame that asks ([`SceneFrame::gpu_cull`]) on a
//! backend that dispatches and draws indirectly, for a bucket of at least
//! [`GPU_CULL_ROWS`] rows; any other is culled by pages on the CPU.
//!
//! [`SceneFrame::gpu_cull`]: super::SceneFrame::gpu_cull

use viso_gpu::ShaderLang;
use viso_gpu::scene::SceneInstance;

/// The rows a bucket holds at least before it is culled on the GPU: below
/// it the pages' boxes cull it for less than a dispatch costs.
pub const GPU_CULL_ROWS: u32 = 1024;

/// The threads of one of the kernel's groups.
pub(super) const THREADS: u32 = 64;

/// The kernel's entry point.
pub(super) const ENTRY: &str = "cull_rows";

/// The kernel in `lang`, where the lane has one.
pub(super) fn kernel(lang: ShaderLang) -> Option<&'static str> {
    match lang {
        ShaderLang::Msl => Some(MSL),
        _ => None,
    }
}

/// One bucket's cull: its rows in `source`, the sphere about its mesh in the
/// mesh's space, where its kept rows go in the slot's compacted buffer and
/// which of the slot's arguments it counts into.
#[derive(Debug, Clone, Copy)]
pub(super) struct CullJob {
    pub source: viso_gpu::BufferId,
    pub rows: u32,
    pub sphere: [f32; 4],
    pub first: u32,
    /// The mesh's index count, its draw's first argument.
    pub indices: u32,
}

impl CullJob {
    /// The job's inline uniforms: the sphere, then its rows, first kept row
    /// and arguments, as the kernel's `Job` lays them out.
    pub(super) fn uniforms(&self, args: u32) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (k, v) in self.sphere.iter().enumerate() {
            out[k * 4..k * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (k, v) in [self.rows, self.first, args, 0].iter().enumerate() {
            out[16 + k * 4..20 + k * 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// The bytes of the view block the kernel reads: the frustum's six planes,
/// then the lag.
pub(super) const VIEW_BYTES: usize = 112;

/// The view block of `planes` and `lag`.
pub(super) fn view_bytes(planes: &[[f32; 4]; 6], lag: f32) -> [u8; VIEW_BYTES] {
    let mut out = [0u8; VIEW_BYTES];
    let values = planes.iter().flatten().copied().chain([lag, 0.0, 0.0, 0.0]);
    for (k, v) in values.enumerate() {
        out[k * 4..k * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// What the kernel reads and keeps of a row is a whole [`SceneInstance`].
const _: () = assert!(SceneInstance::SIZE == 80);

const MSL: &str = r#"#include <metal_stdlib>
using namespace metal;

struct Row {
    float4 r0;
    float4 r1;
    float4 r2;
    float4 color;
    float4 motion;
};

struct View {
    float4 planes[6];
    float4 lag;
};

struct Job {
    float4 sphere;
    uint rows;
    uint first;
    uint args;
    uint pad;
};

kernel void cull_rows(
    device const Row* rows [[buffer(0)]],
    device Row* kept [[buffer(1)]],
    device atomic_uint* args [[buffer(2)]],
    constant View& view [[buffer(3)]],
    constant Job& job [[buffer(4)]],
    uint i [[thread_position_in_grid]])
{
    if (i >= job.rows) {
        return;
    }
    Row r = rows[i];
    float3 c = job.sphere.xyz;
    float3 at = float3(
        dot(r.r0.xyz, c) + r.r0.w,
        dot(r.r1.xyz, c) + r.r1.w,
        dot(r.r2.xyz, c) + r.r2.w) - r.motion.xyz * view.lag.x;
    float3 c0 = float3(r.r0.x, r.r1.x, r.r2.x);
    float3 c1 = float3(r.r0.y, r.r1.y, r.r2.y);
    float3 c2 = float3(r.r0.z, r.r1.z, r.r2.z);
    float scale = sqrt(max(dot(c0, c0), max(dot(c1, c1), dot(c2, c2))));
    float radius = job.sphere.w * scale;
    for (int k = 0; k < 6; ++k) {
        float4 p = view.planes[k];
        if (dot(p.xyz, at) + p.w + radius * length(p.xyz) < 0.0) {
            return;
        }
    }
    uint n = atomic_fetch_add_explicit(&args[job.args * 5 + 1], 1u, memory_order_relaxed);
    kept[job.first + n] = r;
}
"#;
