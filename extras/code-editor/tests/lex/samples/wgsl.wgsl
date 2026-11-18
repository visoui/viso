struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2f,
};

@group(0) @binding(0) var<uniform> scale: f32;
@group(0) @binding(1) var tex: texture_2d<f32>;

/* outer /* nested */ */
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VertexOut {
    var out: VertexOut;
    let x = f32(i32(i) - 1) * scale;
    out.pos = vec4<f32>(x, 0.0, 0.0, 1.0);
    return out;
}
