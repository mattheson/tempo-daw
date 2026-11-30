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

@group(0) @binding(2)
var<storage, read_write> mip: array<vec2<f32>>;

// Reduce 16 raw Level-0 PCM samples into one (min, max) peak entry in mip level 0.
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
    for (var i = start + 1u; i < end; i = i + 1u) {
        let s = pcm[i];
        lo = min(lo, s);
        hi = max(hi, s);
    }

    mip[params.dst_offset + idx] = vec2<f32>(lo, hi);
}

// Reduce 4 (min, max) entries from the previous mip level into 1 coarser entry.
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
    var acc = mip[params.src_offset + start];
    for (var i = start + 1u; i < end; i = i + 1u) {
        let v = mip[params.src_offset + i];
        acc = vec2<f32>(min(acc.x, v.x), max(acc.y, v.y));
    }

    mip[params.dst_offset + idx] = acc;
}
