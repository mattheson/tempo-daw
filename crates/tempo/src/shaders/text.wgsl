struct Uniforms {
    logical_size: vec2<f32>,
    scale_factor: f32,
    _pad: f32,
}

struct GlyphInstance {
    // (x, y, width, height) in logical pixels, top-left origin.
    bounds: vec4<f32>,
    // (u0, v0, u1, v1) normalized atlas coordinates.
    uv_rect: vec4<f32>,
    // Linear RGBA tint color.
    color: vec4<f32>,
    // (min_x, min_y, max_x, max_y) in logical pixels.
    clip_rect: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> u: Uniforms;

@group(0) @binding(1)
var<storage, read> glyphs: array<GlyphInstance>;

@group(0) @binding(2)
var atlas_tex: texture_2d<f32>;

@group(0) @binding(3)
var atlas_sampler: sampler;

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) inst_idx: u32,
}

@vertex
fn vs_main(
    @builtin(vertex_index) v_idx: u32,
    @builtin(instance_index) inst_idx: u32,
) -> VertexOut {
    let g = glyphs[inst_idx];

    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    let c = corners[v_idx];
    let logical_pos = g.bounds.xy + c * g.bounds.zw;

    let ndc_x = (logical_pos.x / u.logical_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (logical_pos.y / u.logical_size.y) * 2.0;

    var out: VertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(g.uv_rect.xy, g.uv_rect.zw, c);
    out.inst_idx = inst_idx;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let g = glyphs[in.inst_idx];
    let p_logical = in.clip_pos.xy / u.scale_factor;

    if (p_logical.x < g.clip_rect.x || p_logical.y < g.clip_rect.y ||
        p_logical.x > g.clip_rect.z || p_logical.y > g.clip_rect.w) {
        discard;
    }

    let coverage = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0).r;
    let alpha = g.color.a * coverage;
    if (alpha <= 0.001) {
        discard;
    }

    return vec4<f32>(g.color.rgb, alpha);
}
