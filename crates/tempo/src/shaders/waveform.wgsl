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
    // Exact integer sample origin + fractional sub-sample offset + spp + gain.
    start_sample_int: u32,
    start_sample_frac: f32,
    samples_per_logical_px: f32,
    gain: f32,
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

// Mip pyramid entries: (min_peak, max_peak, mean_sq, sample_count).
@group(1) @binding(2)
var<storage, read> mip: array<vec4<f32>>;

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

fn sample_lerp_rel(base: u32, rel_pos: f32, pcm_len: u32) -> f32 {
    let fl = floor(rel_pos);
    let idx_i = i32(base) + i32(fl);
    if (idx_i < 0 || idx_i >= i32(pcm_len)) {
        return 0.0;
    }
    let i0 = u32(idx_i);
    let i1 = min(i0 + 1u, pcm_len - 1u);
    let frac = rel_pos - fl;
    return mix(pcm[i0], pcm[i1], frac);
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let denom = dot(ba, ba);
    let h = select(0.0, clamp(dot(pa, ba) / denom, 0.0, 1.0), denom > 0.000001);
    return length(pa - ba * h);
}

// Compute exact signed distance from `start_int` to `pcm_len` in integer space before casting to f32.
fn max_rel_samples(pcm_len: u32, start_int: u32) -> f32 {
    if (start_int < pcm_len) {
        return f32(pcm_len - start_int);
    } else {
        return -f32(start_int - pcm_len);
    }
}

// Evaluate (min, max, rms) for one physical pixel column, scaled into physical pixels from center.
fn eval_column_px(
    col_x_phys: f32,
    start_int: u32,
    start_frac: f32,
    spp_phys: f32,
    pcm_len: u32,
    gain: f32,
    half_h_px: f32,
) -> vec3<f32> {
    let rel0 = start_frac + (col_x_phys - 0.5) * spp_phys;
    let rel1 = start_frac + (col_x_phys + 0.5) * spp_phys;
    let max_rel = max_rel_samples(pcm_len, start_int);
    let min_rel = -f32(start_int);
    if (rel1 < min_rel || rel0 >= max_rel) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }

    let last_idx = i32(pcm_len - 1u);
    let c0_i = clamp(i32(start_int) + i32(floor(rel0)), 0, last_idx);
    let c1_i = clamp(i32(start_int) + i32(ceil(rel1)), 0, last_idx);
    let i0 = u32(c0_i);
    let i1 = max(i0, u32(c1_i));

    var v_min = 0.0;
    var v_max = 0.0;
    var v_rms = 0.0;

    if (spp_phys < 1.5) {
        let v = sample_lerp_rel(start_int, 0.5 * (rel0 + rel1), pcm_len);
        v_min = v;
        v_max = v;
        v_rms = abs(v);
    } else if (spp_phys < 32.0) {
        v_min = pcm[i0];
        v_max = v_min;
        var sum_sq = v_min * v_min;
        for (var i = i0 + 1u; i <= i1; i = i + 1u) {
            let v = pcm[i];
            v_min = min(v_min, v);
            v_max = max(v_max, v);
            sum_sq = sum_sq + v * v;
        }
        v_rms = sqrt(sum_sq / f32(i1 - i0 + 1u));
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
        let stride = lv.z;
        let m0 = min(i0 / stride, len - 1u);
        let m1 = min(i1 / stride, len - 1u);
        let first = mip[offset + m0];
        v_min = first.x;
        v_max = first.y;
        var sum_sq = first.z * first.w;
        var count = first.w;
        for (var m = m0 + 1u; m <= m1; m = m + 1u) {
            let v = mip[offset + m];
            v_min = min(v_min, v.x);
            v_max = max(v_max, v.y);
            sum_sq = sum_sq + v.z * v.w;
            count = count + v.w;
        }
        v_rms = sqrt(sum_sq / max(count, 1.0));
    }

    let lo = clamp(v_min * gain, -0.95, 0.95) * half_h_px;
    let hi = clamp(v_max * gain, -0.95, 0.95) * half_h_px;
    let rms = clamp(v_rms * gain, 0.0, 0.95) * half_h_px;
    return vec3<f32>(lo, hi, rms);
}

// Clamp the symmetric RMS band strictly inside the column's `[min, max]` peak envelope.
fn rms_bounds(c: vec3<f32>) -> vec2<f32> {
    let lo = clamp(-c.z, c.x, c.y);
    let hi = clamp(c.z, c.x, c.y);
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

    let spp_phys = max(w.samples_per_logical_px / s, 0.0001);
    let local_x_phys = in.clip_pos.x - w.bounds.x * s;
    let rel0 = w.start_sample_frac + (local_x_phys - 0.5) * spp_phys;
    let rel1 = w.start_sample_frac + (local_x_phys + 0.5) * spp_phys;
    let min_rel = -f32(w.start_sample_int);
    let max_rel = max_rel_samples(pcm_len, w.start_sample_int);
    if (rel1 < min_rel || rel0 >= max_rel) {
        discard;
    }

    // Isotropic physical-pixel coordinates centered vertically on the waveform midline.
    let h_px = w.bounds.w * s;
    let half_h_px = 0.5 * h_px;
    let p_y_px = (0.5 - (p_logical.y - w.bounds.y) / w.bounds.w) * h_px;
    let p = vec2<f32>(0.0, p_y_px);

    let c_l = eval_column_px(local_x_phys - 1.0, w.start_sample_int, w.start_sample_frac, spp_phys, pcm_len, w.gain, half_h_px);
    let c_m = eval_column_px(local_x_phys,       w.start_sample_int, w.start_sample_frac, spp_phys, pcm_len, w.gain, half_h_px);
    let c_r = eval_column_px(local_x_phys + 1.0, w.start_sample_int, w.start_sample_frac, spp_phys, pcm_len, w.gain, half_h_px);

    // Blend smoothly from two-tone Peak+RMS (zoomed out) to solid single-sample curve (zoomed in).
    let sample_mode = 1.0 - smoothstep(1.5, 6.0, spp_phys);

    // 1. Peak envelope (40% alpha zoomed out, 100% solid at sample-level zoom).
    let d_hi = min(
        sd_segment(p, vec2<f32>(-1.0, c_l.y), vec2<f32>(0.0, c_m.y)),
        sd_segment(p, vec2<f32>(0.0,  c_m.y), vec2<f32>(1.0, c_r.y)),
    );
    let d_lo = min(
        sd_segment(p, vec2<f32>(-1.0, c_l.x), vec2<f32>(0.0, c_m.x)),
        sd_segment(p, vec2<f32>(0.0,  c_m.x), vec2<f32>(1.0, c_r.x)),
    );
    let half_stroke_px = mix(0.45, 0.65, sample_mode) * s;
    let peak_rim = 1.0 - smoothstep(-0.5, 0.5, min(d_hi, d_lo) - half_stroke_px);

    let slope_hi = 0.5 * (c_r.y - c_l.y);
    let slope_lo = 0.5 * (c_r.x - c_l.x);
    let d_above_hi = (p_y_px - c_m.y) * inverseSqrt(1.0 + slope_hi * slope_hi);
    let d_below_lo = (c_m.x - p_y_px) * inverseSqrt(1.0 + slope_lo * slope_lo);
    let peak_fill = 1.0 - smoothstep(-0.5, 0.5, max(d_above_hi, d_below_lo));
    let peak_cov = max(peak_fill, peak_rim) * mix(0.40, 1.0, sample_mode);

    // 2. Solid RMS core inside the peak envelope.
    let r_l = rms_bounds(c_l);
    let r_m = rms_bounds(c_m);
    let r_r = rms_bounds(c_r);
    let slope_r_hi = 0.5 * (r_r.y - r_l.y);
    let slope_r_lo = 0.5 * (r_r.x - r_l.x);
    let d_above_r_hi = (p_y_px - r_m.y) * inverseSqrt(1.0 + slope_r_hi * slope_r_hi);
    let d_below_r_lo = (r_m.x - p_y_px) * inverseSqrt(1.0 + slope_r_lo * slope_r_lo);
    let rms_height = max(r_m.y - r_m.x, 0.0);
    let rms_fill = (1.0 - smoothstep(-0.5, 0.5, max(d_above_r_hi, d_below_r_lo)))
        * smoothstep(0.0, 1.0, rms_height);
    let rms_cov = rms_fill * (1.0 - sample_mode);

    let coverage = max(peak_cov, rms_cov);
    let alpha = coverage * w.color.a;
    if (alpha <= 0.001) {
        discard;
    }

    return vec4<f32>(w.color.rgb, alpha);
}
