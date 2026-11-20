//! The splat sort's kernels in MSL, WGSL and HLSL: each splat's depth
//! key, then two stable 8-bit radix passes over the keys, the last
//! gathering the splats into their sorted places.
//!
//! Every buffer is an array of words: slot 0 the splats, slot 1 the
//! scratch (the key and index pairs twice, the counts, the totals, the
//! offsets), slot 2 the sorted splats, slot 3 the job, its words:
//!
//! ```text
//!  0  splats, groups of SORT_GROUP, the digit's shift, 1 on the last pass
//!  4  the scratch's words: pairs read, pairs written, counts, totals
//!  8  offsets, the words of a splat, the far depth, the keys a depth
//! 12  the view's axis (three floats), farther greater
//! ```

/// The MSL of [`Kernel::SplatKeys`](crate::kernel::Kernel) and the radix
/// kernels, in their order.
pub(crate) const MSL: [&str; 5] = [
    r#"#include <metal_stdlib>
using namespace metal;
kernel void splat_keys(
    device const uint* splats [[buffer(0)]],
    device uint* scratch [[buffer(1)]],
    device const uint* job [[buffer(3)]],
    uint i [[thread_position_in_grid]])
{
    if (i >= job[0]) {
        return;
    }
    uint at = i * job[9];
    float3 c = float3(as_type<float>(splats[at]), as_type<float>(splats[at + 1]),
        as_type<float>(splats[at + 2]));
    float3 along = float3(as_type<float>(job[12]), as_type<float>(job[13]),
        as_type<float>(job[14]));
    float far = (as_type<float>(job[10]) - dot(c, along)) * as_type<float>(job[11]);
    uint key = min(uint(max(far, 0.0)), 65535u);
    scratch[job[5] + 2u * i] = key;
    scratch[job[5] + 2u * i + 1u] = i;
}
"#,
    r#"#include <metal_stdlib>
using namespace metal;
kernel void radix_count(
    device uint* scratch [[buffer(1)]],
    device const uint* job [[buffer(3)]],
    uint t [[thread_position_in_threadgroup]],
    uint g [[threadgroup_position_in_grid]])
{
    threadgroup uint digits[256];
    uint i = g * 256u + t;
    uint d = 256u;
    if (i < job[0]) {
        d = (scratch[job[4] + 2u * i] >> job[2]) & 255u;
    }
    digits[t] = d;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint n = 0u;
    for (uint j = 0u; j < 256u; ++j) {
        n += digits[j] == t ? 1u : 0u;
    }
    scratch[job[6] + t * job[1] + g] = n;
}
"#,
    r#"#include <metal_stdlib>
using namespace metal;
kernel void radix_scan(
    device uint* scratch [[buffer(1)]],
    device const uint* job [[buffer(3)]],
    uint c [[thread_position_in_grid]])
{
    if (c >= job[1]) {
        return;
    }
    uint base = job[6] + c * 256u;
    uint sum = 0u;
    for (uint k = 0u; k < 256u; ++k) {
        uint v = scratch[base + k];
        scratch[base + k] = sum;
        sum += v;
    }
    scratch[job[7] + c] = sum;
}
"#,
    r#"#include <metal_stdlib>
using namespace metal;
kernel void radix_offsets(
    device uint* scratch [[buffer(1)]],
    device const uint* job [[buffer(3)]],
    uint c [[thread_position_in_grid]])
{
    if (c >= job[1]) {
        return;
    }
    uint sum = 0u;
    for (uint k = 0u; k < c; ++k) {
        sum += scratch[job[7] + k];
    }
    scratch[job[8] + c] = sum;
}
"#,
    r#"#include <metal_stdlib>
using namespace metal;
kernel void radix_scatter(
    device const uint* splats [[buffer(0)]],
    device uint* scratch [[buffer(1)]],
    device uint* sorted [[buffer(2)]],
    device const uint* job [[buffer(3)]],
    uint t [[thread_position_in_threadgroup]],
    uint g [[threadgroup_position_in_grid]])
{
    threadgroup uint digits[256];
    uint i = g * 256u + t;
    bool live = i < job[0];
    uint key = 0u;
    uint index = 0u;
    uint d = 256u;
    if (live) {
        key = scratch[job[4] + 2u * i];
        index = scratch[job[4] + 2u * i + 1u];
        d = (key >> job[2]) & 255u;
    }
    digits[t] = d;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (!live) {
        return;
    }
    uint rank = 0u;
    for (uint j = 0u; j < t; ++j) {
        rank += digits[j] == d ? 1u : 0u;
    }
    uint at = d * job[1] + g;
    uint dest = scratch[job[6] + at] + scratch[job[8] + at / 256u] + rank;
    if (job[3] == 0u) {
        scratch[job[5] + 2u * dest] = key;
        scratch[job[5] + 2u * dest + 1u] = index;
    } else {
        uint stride = job[9];
        for (uint w = 0u; w < stride; ++w) {
            sorted[dest * stride + w] = splats[index * stride + w];
        }
    }
}
"#,
];

/// The WGSL, as [`MSL`].
pub(crate) const WGSL: [&str; 5] = [
    r#"@group(0) @binding(0) var<storage, read> splats: array<u32>;
@group(0) @binding(1) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(3) var<storage, read> job: array<u32>;

@compute @workgroup_size(64)
fn splat_keys(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= job[0]) {
        return;
    }
    let at = i * job[9];
    let c = vec3<f32>(bitcast<f32>(splats[at]), bitcast<f32>(splats[at + 1u]),
        bitcast<f32>(splats[at + 2u]));
    let along = vec3<f32>(bitcast<f32>(job[12]), bitcast<f32>(job[13]),
        bitcast<f32>(job[14]));
    let far = (bitcast<f32>(job[10]) - dot(c, along)) * bitcast<f32>(job[11]);
    let key = min(u32(max(far, 0.0)), 65535u);
    scratch[job[5] + 2u * i] = key;
    scratch[job[5] + 2u * i + 1u] = i;
}
"#,
    r#"@group(0) @binding(1) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(3) var<storage, read> job: array<u32>;
var<workgroup> digits: array<u32, 256>;

@compute @workgroup_size(256)
fn radix_count(@builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>) {
    let t = lid.x;
    let g = wid.x;
    let i = g * 256u + t;
    var d = 256u;
    if (i < job[0]) {
        d = (scratch[job[4] + 2u * i] >> job[2]) & 255u;
    }
    digits[t] = d;
    workgroupBarrier();
    var n = 0u;
    for (var j = 0u; j < 256u; j = j + 1u) {
        n = n + select(0u, 1u, digits[j] == t);
    }
    scratch[job[6] + t * job[1] + g] = n;
}
"#,
    r#"@group(0) @binding(1) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(3) var<storage, read> job: array<u32>;

@compute @workgroup_size(64)
fn radix_scan(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = id.x;
    if (c >= job[1]) {
        return;
    }
    let base = job[6] + c * 256u;
    var sum = 0u;
    for (var k = 0u; k < 256u; k = k + 1u) {
        let v = scratch[base + k];
        scratch[base + k] = sum;
        sum = sum + v;
    }
    scratch[job[7] + c] = sum;
}
"#,
    r#"@group(0) @binding(1) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(3) var<storage, read> job: array<u32>;

@compute @workgroup_size(64)
fn radix_offsets(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = id.x;
    if (c >= job[1]) {
        return;
    }
    var sum = 0u;
    for (var k = 0u; k < c; k = k + 1u) {
        sum = sum + scratch[job[7] + k];
    }
    scratch[job[8] + c] = sum;
}
"#,
    r#"@group(0) @binding(0) var<storage, read> splats: array<u32>;
@group(0) @binding(1) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(2) var<storage, read_write> sorted: array<u32>;
@group(0) @binding(3) var<storage, read> job: array<u32>;
var<workgroup> digits: array<u32, 256>;

@compute @workgroup_size(256)
fn radix_scatter(@builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>) {
    let t = lid.x;
    let g = wid.x;
    let i = g * 256u + t;
    let live = i < job[0];
    var key = 0u;
    var index = 0u;
    var d = 256u;
    if (live) {
        key = scratch[job[4] + 2u * i];
        index = scratch[job[4] + 2u * i + 1u];
        d = (key >> job[2]) & 255u;
    }
    digits[t] = d;
    workgroupBarrier();
    if (!live) {
        return;
    }
    var rank = 0u;
    for (var j = 0u; j < t; j = j + 1u) {
        rank = rank + select(0u, 1u, digits[j] == d);
    }
    let at = d * job[1] + g;
    let dest = scratch[job[6] + at] + scratch[job[8] + at / 256u] + rank;
    if (job[3] == 0u) {
        scratch[job[5] + 2u * dest] = key;
        scratch[job[5] + 2u * dest + 1u] = index;
    } else {
        let stride = job[9];
        for (var w = 0u; w < stride; w = w + 1u) {
            sorted[dest * stride + w] = splats[index * stride + w];
        }
    }
}
"#,
];

/// The HLSL, as [`MSL`]; read-only slots are `t` registers, written ones
/// `u`.
pub(crate) const HLSL: [&str; 5] = [
    r#"ByteAddressBuffer splats : register(t0);
RWByteAddressBuffer scratch : register(u1);
ByteAddressBuffer job : register(t3);

[numthreads(64, 1, 1)]
void splat_keys(uint3 id : SV_DispatchThreadID)
{
    uint i = id.x;
    if (i >= job.Load(0)) {
        return;
    }
    uint at = i * job.Load(36);
    float3 c = asfloat(splats.Load3(at * 4));
    float3 along = asfloat(job.Load3(48));
    float far = (asfloat(job.Load(40)) - dot(c, along)) * asfloat(job.Load(44));
    uint key = min((uint)max(far, 0.0), 65535u);
    uint to = job.Load(20) + 2 * i;
    scratch.Store(to * 4, key);
    scratch.Store((to + 1) * 4, i);
}
"#,
    r#"RWByteAddressBuffer scratch : register(u1);
ByteAddressBuffer job : register(t3);
groupshared uint digits[256];

[numthreads(256, 1, 1)]
void radix_count(uint3 lid : SV_GroupThreadID, uint3 wid : SV_GroupID)
{
    uint t = lid.x;
    uint g = wid.x;
    uint i = g * 256 + t;
    uint d = 256;
    if (i < job.Load(0)) {
        d = (scratch.Load((job.Load(16) + 2 * i) * 4) >> job.Load(8)) & 255u;
    }
    digits[t] = d;
    GroupMemoryBarrierWithGroupSync();
    uint n = 0;
    for (uint j = 0; j < 256; ++j) {
        n += digits[j] == t ? 1u : 0u;
    }
    scratch.Store((job.Load(24) + t * job.Load(4) + g) * 4, n);
}
"#,
    r#"RWByteAddressBuffer scratch : register(u1);
ByteAddressBuffer job : register(t3);

[numthreads(64, 1, 1)]
void radix_scan(uint3 id : SV_DispatchThreadID)
{
    uint c = id.x;
    if (c >= job.Load(4)) {
        return;
    }
    uint base = job.Load(24) + c * 256;
    uint sum = 0;
    for (uint k = 0; k < 256; ++k) {
        uint v = scratch.Load((base + k) * 4);
        scratch.Store((base + k) * 4, sum);
        sum += v;
    }
    scratch.Store((job.Load(28) + c) * 4, sum);
}
"#,
    r#"RWByteAddressBuffer scratch : register(u1);
ByteAddressBuffer job : register(t3);

[numthreads(64, 1, 1)]
void radix_offsets(uint3 id : SV_DispatchThreadID)
{
    uint c = id.x;
    if (c >= job.Load(4)) {
        return;
    }
    uint totals = job.Load(28);
    uint sum = 0;
    for (uint k = 0; k < c; ++k) {
        sum += scratch.Load((totals + k) * 4);
    }
    scratch.Store((job.Load(32) + c) * 4, sum);
}
"#,
    r#"ByteAddressBuffer splats : register(t0);
RWByteAddressBuffer scratch : register(u1);
RWByteAddressBuffer sorted : register(u2);
ByteAddressBuffer job : register(t3);
groupshared uint digits[256];

[numthreads(256, 1, 1)]
void radix_scatter(uint3 lid : SV_GroupThreadID, uint3 wid : SV_GroupID)
{
    uint t = lid.x;
    uint g = wid.x;
    uint i = g * 256 + t;
    bool live = i < job.Load(0);
    uint key = 0;
    uint index = 0;
    uint d = 256;
    uint from = job.Load(16) + 2 * i;
    if (live) {
        key = scratch.Load(from * 4);
        index = scratch.Load((from + 1) * 4);
        d = (key >> job.Load(8)) & 255u;
    }
    digits[t] = d;
    GroupMemoryBarrierWithGroupSync();
    if (!live) {
        return;
    }
    uint rank = 0;
    for (uint j = 0; j < t; ++j) {
        rank += digits[j] == d ? 1u : 0u;
    }
    uint groups = job.Load(4);
    uint at = d * groups + g;
    uint dest = scratch.Load((job.Load(24) + at) * 4) + scratch.Load((job.Load(32) + at / 256) * 4)
        + rank;
    if (job.Load(12) == 0) {
        uint to = job.Load(20) + 2 * dest;
        scratch.Store(to * 4, key);
        scratch.Store((to + 1) * 4, index);
    } else {
        uint stride = job.Load(36);
        for (uint w = 0; w < stride; ++w) {
            sorted.Store((dest * stride + w) * 4, splats.Load((index * stride + w) * 4));
        }
    }
}
"#,
];
