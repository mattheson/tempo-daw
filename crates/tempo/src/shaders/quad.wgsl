struct Uniforms {
    // Logical viewport size (width, height) in logical pixels.
    logical_size: vec2<f32>,
    // HiDPI scale factor (e.g. 2.0 on macOS Retina).
    scale_factor: f32,
    _pad: f32,
}

struct QuadInstance {
    // (x, y, width, height) in logical pixels, top-left origin.
    bounds: vec4<f32>,
    // Linear RGBA fill color.
    fill_color: vec4<f32>,
    // Linear RGBA inner border color.
    border_color: vec4<f32>,
    // (min_x, min_y, max_x, max_y) in logical pixels.
    clip_rect: vec4<f32>,
    // (corner_radius, border_width, shape_kind, shape_param).
    // shape_kind: 0 = rounded/sharp rect, 1 = directional triangle, 2 = right-triangle corner wedge.
    style: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> u: Uniforms;

@group(0) @binding(1)
var<storage, read> quads: array<QuadInstance>;

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) @interpolate(flat) inst_idx: u32,
}

@vertex
fn vs_main(
    @builtin(vertex_index) v_idx: u32,
    @builtin(instance_index) inst_idx: u32,
) -> VertexOut {
    let q = quads[inst_idx];

    // 2 triangles (6 vertices) covering the quad's bounding box.
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    // Pad by 1 logical pixel on each side so AA fringes are never clipped by geometry edges.
    let pad = 1.0;
    let logical_pos = q.bounds.xy - vec2<f32>(pad) + corners[v_idx] * (q.bounds.zw + vec2<f32>(2.0 * pad));

    // Logical pixels (top-left origin) -> NDC ([-1, +1], Y up).
    let ndc_x = (logical_pos.x / u.logical_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (logical_pos.y / u.logical_size.y) * 2.0;

    var out: VertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.inst_idx = inst_idx;
    return out;
}

fn sd_triangle(p: vec2<f32>, p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>) -> f32 {
    let e0 = p1 - p0;
    let e1 = p2 - p1;
    let e2 = p0 - p2;
    let v0 = p - p0;
    let v1 = p - p1;
    let v2 = p - p2;
    let pq0 = v0 - e0 * clamp(dot(v0, e0) / max(dot(e0, e0), 0.000001), 0.0, 1.0);
    let pq1 = v1 - e1 * clamp(dot(v1, e1) / max(dot(e1, e1), 0.000001), 0.0, 1.0);
    let pq2 = v2 - e2 * clamp(dot(v2, e2) / max(dot(e2, e2), 0.000001), 0.0, 1.0);
    let s = sign(e0.x * e2.y - e0.y * e2.x);
    let d = min(
        min(
            vec2<f32>(dot(pq0, pq0), s * (v0.x * e0.y - v0.y * e0.x)),
            vec2<f32>(dot(pq1, pq1), s * (v1.x * e1.y - v1.y * e1.x)),
        ),
        vec2<f32>(dot(pq2, pq2), s * (v2.x * e2.y - v2.y * e2.x)),
    );
    return -sqrt(d.x) * sign(d.y);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let q = quads[in.inst_idx];
    let s = u.scale_factor;

    // Fragment center in logical pixels.
    let p_logical = in.clip_pos.xy / s;

    // Per-quad clip rect.
    if (p_logical.x < q.clip_rect.x || p_logical.y < q.clip_rect.y ||
        p_logical.x > q.clip_rect.z || p_logical.y > q.clip_rect.w) {
        discard;
    }

    // Shape SDF in physical pixels for crisp 1px anti-aliasing.
    let half_size = q.bounds.zw * 0.5 * s;
    let center = (q.bounds.xy + q.bounds.zw * 0.5) * s;
    let local = in.clip_pos.xy - center;
    let kind = u32(round(q.style.z));
    let param = u32(round(q.style.w));

    var d = 0.0;
    if (kind == 1u) {
        let hx = half_size.x;
        let hy = half_size.y;
        if (param == 0u) {
            // Right-pointing triangle.
            d = sd_triangle(local, vec2<f32>(-hx, -hy), vec2<f32>(hx, 0.0), vec2<f32>(-hx, hy));
        } else if (param == 1u) {
            // Down-pointing triangle.
            d = sd_triangle(local, vec2<f32>(-hx, -hy), vec2<f32>(hx, -hy), vec2<f32>(0.0, hy));
        } else if (param == 2u) {
            // Left-pointing triangle.
            d = sd_triangle(local, vec2<f32>(hx, -hy), vec2<f32>(hx, hy), vec2<f32>(-hx, 0.0));
        } else {
            // Up-pointing triangle.
            d = sd_triangle(local, vec2<f32>(0.0, -hy), vec2<f32>(hx, hy), vec2<f32>(-hx, hy));
        }
    } else if (kind == 2u) {
        let hx = half_size.x;
        let hy = half_size.y;
        if (param == 0u) {
            // Top-left corner right triangle.
            d = sd_triangle(local, vec2<f32>(-hx, -hy), vec2<f32>(hx, -hy), vec2<f32>(-hx, hy));
        } else if (param == 1u) {
            // Top-right corner right triangle.
            d = sd_triangle(local, vec2<f32>(-hx, -hy), vec2<f32>(hx, -hy), vec2<f32>(hx, hy));
        } else if (param == 2u) {
            // Bottom-left corner right triangle.
            d = sd_triangle(local, vec2<f32>(-hx, -hy), vec2<f32>(hx, hy), vec2<f32>(-hx, hy));
        } else {
            // Bottom-right corner right triangle.
            d = sd_triangle(local, vec2<f32>(hx, -hy), vec2<f32>(hx, hy), vec2<f32>(-hx, hy));
        }
    } else {
        let radius = clamp(q.style.x * s, 0.0, min(half_size.x, half_size.y));
        let inner_half = half_size - vec2<f32>(radius);
        let q_vec = abs(local) - inner_half;
        d = length(max(q_vec, vec2<f32>(0.0))) + min(max(q_vec.x, q_vec.y), 0.0) - radius;
    }

    let outer_alpha = 1.0 - smoothstep(-0.5, 0.5, d);
    if (outer_alpha <= 0.0001) {
        discard;
    }

    // Optional inner border band: -bw <= d <= 0.
    let bw = q.style.y * s;
    let border_mix = select(0.0, smoothstep(-0.5, 0.5, d + bw), bw > 0.0);

    // Blend fill and border in premultiplied linear RGBA to avoid color fringes.
    let fill_pm = vec4<f32>(q.fill_color.rgb * q.fill_color.a, q.fill_color.a);
    let border_pm = vec4<f32>(q.border_color.rgb * q.border_color.a, q.border_color.a);
    let mixed_pm = mix(fill_pm, border_pm, border_mix);

    let out_a = mixed_pm.a * outer_alpha;
    if (out_a <= 0.0001) {
        discard;
    }

    // Un-premultiply for BlendState::ALPHA_BLENDING.
    let out_rgb = mixed_pm.rgb / max(mixed_pm.a, 0.0001);
    return vec4<f32>(out_rgb, out_a);
}
