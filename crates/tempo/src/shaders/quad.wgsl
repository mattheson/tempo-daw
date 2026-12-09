// Instanced solid-color quad shader (vertex-pulled, zero vertex buffers).
//
// Coordinate spaces:
// - `QuadInstance.bounds`: `[x, y, w, h]` in logical points, top-left origin, Y-down.
// - Clip space (NDC): `x in [-1, 1]` left-to-right, `y in [-1, 1]` bottom-to-top.
// - Colors: linear RGBA (surface format is `*Srgb`, so hardware encodes to sRGB on store).

struct FrameUniforms {
    logical_size: vec2<f32>,
    scale_factor: f32,
    _pad: f32,
};

struct QuadInstance {
    bounds: vec4<f32>,
    color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> quads: array<QuadInstance>;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    // Two triangles covering unit square `[0, 1] x [0, 1]`.
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    let quad = quads[iid];
    let pos_logical = quad.bounds.xy + corners[vid] * quad.bounds.zw;

    let ndc_x = (pos_logical.x / frame.logical_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (pos_logical.y / frame.logical_size.y) * 2.0;

    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.color = quad.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
