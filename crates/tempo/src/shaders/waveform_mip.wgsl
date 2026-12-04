struct MipParams {
    src_offset: u32,
    src_len: u32,
    dst_offset: u32,
    dst_len: u32,
}

@group(0) @binding(0)
var<uniform> params: MipParams;

@group(0) @binding(1)
var<storage, read> pcm: array<f32>;

// Each mip entry stores (min_peak, max_peak, mean_sq, sample_count).
@group(0) @binding(2)
var<storage, read_write> mip: array<vec4<f32>>;

// Reduce 16 raw Level-0 PCM samples into one (min, max, mean_sq, count) entry in mip level 0.
@compute @workgroup_size(64)
fn reduce_pcm_to_mip0(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) num_wg: vec3<u32>,
) {
    let idx = gid.y * (num_wg.x * 64u) + gid.x;
    if (idx >= params.dst_len) {
        return;
    }

    let start = idx * 16u;
    let end = min(start + 16u, params.src_len);
    var lo = pcm[start];
    var hi = lo;
    var sum_sq = lo * lo;
    for (var i = start + 1u; i < end; i = i + 1u) {
        let s = pcm[i];
        lo = min(lo, s);
        hi = max(hi, s);
        sum_sq = sum_sq + s * s;
    }

    let count = f32(end - start);
    mip[params.dst_offset + idx] = vec4<f32>(lo, hi, sum_sq / max(count, 1.0), count);
}

// Reduce 4 (min, max, mean_sq, count) entries from the previous mip level into 1 coarser entry.
@compute @workgroup_size(64)
fn reduce_mip_to_mip(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) num_wg: vec3<u32>,
) {
    let idx = gid.y * (num_wg.x * 64u) + gid.x;
    if (idx >= params.dst_len) {
        return;
    }

    let start = idx * 4u;
    let end = min(start + 4u, params.src_len);
    let first = mip[params.src_offset + start];
    var lo = first.x;
    var hi = first.y;
    var sum_sq = first.z * first.w;
    var count = first.w;
    for (var i = start + 1u; i < end; i = i + 1u) {
        let v = mip[params.src_offset + i];
        lo = min(lo, v.x);
        hi = max(hi, v.y);
        sum_sq = sum_sq + v.z * v.w;
        count = count + v.w;
    }

    mip[params.dst_offset + idx] = vec4<f32>(lo, hi, sum_sq / max(count, 1.0), count);
}
