// Instanced 2D glyph-atlas text shader (vertex-pulled, zero vertex buffers).
//
// Coordinate spaces:
// - `GlyphInstance.bounds`: `[x, y, w, h]` in logical points, top-left origin, Y-down.
// - `GlyphInstance.uv_rect`: `[u0, v0, u1, v1]` normalized coordinates into the `R8Unorm` atlas.
// - `GlyphInstance.clip_rect`: `[min_x, min_y, max_x, max_y]` in logical points.
// - `GlyphInstance.color`: linear RGBA tint (surface format is `*Srgb`, encoding to sRGB on store).

struct FrameUniforms {
    logical_size: vec2<f32>,
    scale_factor: f32,
    _pad: f32,
};

struct GlyphInstance {
    bounds: vec4<f32>,
    uv_rect: vec4<f32>,
    color: vec4<f32>,
    clip_rect: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<storage, read> glyphs: array<GlyphInstance>;
@group(1) @binding(1) var atlas_tex: texture_2d<f32>;
@group(1) @binding(2) var atlas_sampler: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) inst_idx: u32,
};

@vertex
fn vs_main(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    let g = glyphs[iid];

    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    let c = corners[vid];
    let logical_pos = g.bounds.xy + c * g.bounds.zw;

    let ndc_x = (logical_pos.x / frame.logical_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (logical_pos.y / frame.logical_size.y) * 2.0;

    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(g.uv_rect.xy, g.uv_rect.zw, c);
    out.inst_idx = iid;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = glyphs[in.inst_idx];
    let p_logical = in.clip_pos.xy / frame.scale_factor;

    if (p_logical.x < g.clip_rect.x || p_logical.y < g.clip_rect.y ||
        p_logical.x >= g.clip_rect.z || p_logical.y >= g.clip_rect.w) {
        discard;
    }

    let coverage = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0).r;
    let alpha = g.color.a * coverage;
    if (alpha <= 0.001) {
        discard;
    }

    return vec4<f32>(g.color.rgb, alpha);
}
