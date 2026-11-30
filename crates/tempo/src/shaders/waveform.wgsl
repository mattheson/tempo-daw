struct Uniforms {
    logical_size: vec2<f32>,
    scale_factor: f32,
    _pad: f32,
}

struct WaveformInstance {
    // (x, y, width, height) in logical pixels, top-left origin.
    bounds: vec4<f32>,
    // Linear RGBA waveform fill color.
    color: vec4<f32>,
    // (min_x, min_y, max_x, max_y) in logical pixels.
    clip_rect: vec4<f32>,
    // (start_sample, samples_per_logical_px, gain, 0.0)
    params: vec4<f32>,
}

struct AssetMeta {
    // x = pcm_len
    info: vec4<u32>,
    // levels[k] = (offset, len, samples_per_entry, 0) for k in 0..5 (16x..4096x).
    levels: array<vec4<u32>, 5>,
}

@group(0) @binding(0)
var<uniform> u: Uniforms;

@group(0) @binding(1)
var<storage, read> instances: array<WaveformInstance>;

@group(1) @binding(0)
var<uniform> asset_meta: AssetMeta;

@group(1) @binding(1)
var<storage, read> pcm: array<f32>;

@group(1) @binding(2)
var<storage, read> mip: array<vec2<f32>>;

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) @interpolate(flat) inst_idx: u32,
}

@vertex
fn vs_main(
    @builtin(vertex_index) v_idx: u32,
    @builtin(instance_index) inst_idx: u32,
) -> VertexOut {
    let w = instances[inst_idx];

    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    let logical_pos = w.bounds.xy + corners[v_idx] * w.bounds.zw;
    let ndc_x = (logical_pos.x / u.logical_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (logical_pos.y / u.logical_size.y) * 2.0;

    var out: VertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.inst_idx = inst_idx;
    return out;
}

fn sample_lerp(pos: f32, pcm_len: u32) -> f32 {
    let max_idx = f32(pcm_len - 1u);
    let clamped = clamp(pos, 0.0, max_idx);
    let i0 = u32(floor(clamped));
    let i1 = min(i0 + 1u, pcm_len - 1u);
    let frac = clamped - f32(i0);
    return mix(pcm[i0], pcm[i1], frac);
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let denom = dot(ba, ba);
    let h = select(0.0, clamp(dot(pa, ba) / denom, 0.0, 1.0), denom > 0.000001);
    return length(pa - ba * h);
}

// Evaluate (min, max) amplitude for one physical pixel column, scaled into physical pixels from center.
fn eval_column_px(
    col_x_phys: f32,
    start_sample: f32,
    spp_phys: f32,
    pcm_len: u32,
    gain: f32,
    half_h_px: f32,
) -> vec2<f32> {
    let s0 = start_sample + (col_x_phys - 0.5) * spp_phys;
    let s1 = start_sample + (col_x_phys + 0.5) * spp_phys;
    let max_f = f32(pcm_len - 1u);
    let cs0 = clamp(s0, 0.0, max_f);
    let cs1 = clamp(s1, 0.0, max_f);

    var v_min = 0.0;
    var v_max = 0.0;

    if (spp_phys < 1.5) {
        let v = sample_lerp(0.5 * (cs0 + cs1), pcm_len);
        v_min = v;
        v_max = v;
    } else if (spp_phys < 32.0) {
        let i0 = u32(floor(cs0));
        let i1 = min(u32(ceil(cs1)), pcm_len - 1u);
        v_min = pcm[i0];
        v_max = v_min;
        for (var i = i0 + 1u; i <= i1; i = i + 1u) {
            let v = pcm[i];
            v_min = min(v_min, v);
            v_max = max(v_max, v);
        }
    } else {
        // Choose a mip level whose stride is at most half of spp_phys so each column integrates >= 2 buckets.
        var lvl = 0u;
        if (spp_phys >= 8192.0) {
            lvl = 4u;
        } else if (spp_phys >= 2048.0) {
            lvl = 3u;
        } else if (spp_phys >= 512.0) {
            lvl = 2u;
        } else if (spp_phys >= 128.0) {
            lvl = 1u;
        }

        let lv = asset_meta.levels[lvl];
        let offset = lv.x;
        let len = lv.y;
        let stride = f32(lv.z);
        let m0 = min(u32(floor(cs0 / stride)), len - 1u);
        let m1 = min(u32(floor(cs1 / stride)), len - 1u);
        var acc = mip[offset + m0];
        for (var m = m0 + 1u; m <= m1; m = m + 1u) {
            let v = mip[offset + m];
            acc = vec2<f32>(min(acc.x, v.x), max(acc.y, v.y));
        }
        v_min = acc.x;
        v_max = acc.y;
    }

    let lo = clamp(v_min * gain, -0.95, 0.95) * half_h_px;
    let hi = clamp(v_max * gain, -0.95, 0.95) * half_h_px;
    return vec2<f32>(lo, hi);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let w = instances[in.inst_idx];
    let s = u.scale_factor;
    let p_logical = in.clip_pos.xy / s;

    if (p_logical.x < w.clip_rect.x || p_logical.y < w.clip_rect.y ||
        p_logical.x > w.clip_rect.z || p_logical.y > w.clip_rect.w) {
        discard;
    }

    let pcm_len = asset_meta.info.x;
    if (pcm_len == 0u || w.bounds.w <= 0.0) {
        discard;
    }

    let spp_phys = max(w.params.y / s, 0.0001);
    let local_x_phys = in.clip_pos.x - w.bounds.x * s;
    let s0 = w.params.x + (local_x_phys - 0.5) * spp_phys;
    let s1 = w.params.x + (local_x_phys + 0.5) * spp_phys;
    if (s1 < 0.0 || s0 >= f32(pcm_len)) {
        discard;
    }

    // Isotropic physical-pixel coordinates centered vertically on the waveform midline.
    let h_px = w.bounds.w * s;
    let half_h_px = 0.5 * h_px;
    let p_y_px = (0.5 - (p_logical.y - w.bounds.y) / w.bounds.w) * h_px;
    let p = vec2<f32>(0.0, p_y_px);

    let c_l = eval_column_px(local_x_phys - 1.0, w.params.x, spp_phys, pcm_len, w.params.z, half_h_px);
    let c_m = eval_column_px(local_x_phys,       w.params.x, spp_phys, pcm_len, w.params.z, half_h_px);
    let c_r = eval_column_px(local_x_phys + 1.0, w.params.x, spp_phys, pcm_len, w.params.z, half_h_px);

    // 1. True 2D Euclidean distance to the upper and lower envelope polylines.
    let d_hi = min(
        sd_segment(p, vec2<f32>(-1.0, c_l.y), vec2<f32>(0.0, c_m.y)),
        sd_segment(p, vec2<f32>(0.0,  c_m.y), vec2<f32>(1.0, c_r.y)),
    );
    let d_lo = min(
        sd_segment(p, vec2<f32>(-1.0, c_l.x), vec2<f32>(0.0, c_m.x)),
        sd_segment(p, vec2<f32>(0.0,  c_m.x), vec2<f32>(1.0, c_r.x)),
    );
    let half_stroke_px = 0.65 * s;
    let rim = 1.0 - smoothstep(-0.5, 0.5, min(d_hi, d_lo) - half_stroke_px);

    // 2. Slope-compensated perpendicular anti-aliasing for the peak-to-peak body and zero-fill.
    let slope_hi = 0.5 * (c_r.y - c_l.y);
    let slope_lo = 0.5 * (c_r.x - c_l.x);
    let d_above_hi = (p_y_px - c_m.y) * inverseSqrt(1.0 + slope_hi * slope_hi);
    let d_below_lo = (c_m.x - p_y_px) * inverseSqrt(1.0 + slope_lo * slope_lo);
    let span_fill = 1.0 - smoothstep(-0.5, 0.5, max(d_above_hi, d_below_lo));

    let d_zero_hi = select(p_y_px, d_above_hi, c_m.y > 0.0);
    let d_zero_lo = select(-p_y_px, d_below_lo, c_m.x < 0.0);
    let zero_fill = 1.0 - smoothstep(-0.5, 0.5, max(d_zero_hi, d_zero_lo));

    let coverage = max(zero_fill * 0.36, max(span_fill * 0.68, rim));
    let alpha = coverage * w.color.a;
    if (alpha <= 0.001) {
        discard;
    }

    return vec4<f32>(w.color.rgb, alpha);
}
