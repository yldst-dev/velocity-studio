struct HudMaskParams {
    width: u32,
    height: u32,
    enabled: u32,
    zone_count: u32,
    static_threshold: f32,
    feather_px: f32,
    _pad0: f32,
    _pad1: f32,
    zones: array<vec4<f32>, 8>,
}

@group(0) @binding(0) var curr_luma: texture_2d<f32>;
@group(0) @binding(1) var prev_luma: texture_2d<f32>;
@group(0) @binding(2) var raw_flow: texture_2d<f32>;
@group(0) @binding(3) var masked_flow: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var<uniform> params: HudMaskParams;
@group(0) @binding(5) var tile_max: texture_storage_2d<rgba16float, write>;

const TILE: u32 = 16u;

var<workgroup> tile_flow: array<vec2<f32>, 256>;
var<workgroup> row_fastest: array<vec3<f32>, 16>;

fn luma_of(tex: texture_2d<f32>, p: vec2<i32>, dims: vec2<i32>) -> f32 {
    let clamped = clamp(p, vec2<i32>(0), max(dims - vec2<i32>(1), vec2<i32>(0)));
    let perceptual = textureLoad(tex, clamped, 0).r;
    return perceptual * perceptual;
}

fn zone_weight(uv: vec2<f32>, rect: vec4<f32>, feather_uv: vec2<f32>) -> f32 {
    let left = smoothstep(rect.x - feather_uv.x, rect.x + feather_uv.x, uv.x);
    let right = 1.0 - smoothstep(rect.x + rect.z - feather_uv.x, rect.x + rect.z + feather_uv.x, uv.x);
    let top = smoothstep(rect.y - feather_uv.y, rect.y + feather_uv.y, uv.y);
    let bottom = 1.0 - smoothstep(rect.y + rect.w - feather_uv.y, rect.y + rect.w + feather_uv.y, uv.y);
    return clamp(left * right * top * bottom, 0.0, 1.0);
}

fn masked_flow_at(p: vec2<i32>) -> vec4<f32> {
    let dims = vec2<i32>(i32(params.width), i32(params.height));
    let flow_entry = textureLoad(raw_flow, p, 0);

    if params.enabled == 0u {
        return vec4<f32>(flow_entry.xyz, 0.0);
    }

    let l_curr = luma_of(curr_luma, p, dims);
    let l_prev = luma_of(prev_luma, p, dims);
    let temporal_diff = abs(l_curr - l_prev);
    let threshold = max(params.static_threshold, 0.002);
    let is_static = 1.0 - smoothstep(threshold * 0.5, threshold * 2.0, temporal_diff);

    let l_l = luma_of(curr_luma, p + vec2<i32>(-1, 0), dims);
    let l_r = luma_of(curr_luma, p + vec2<i32>(1, 0), dims);
    let l_u = luma_of(curr_luma, p + vec2<i32>(0, -1), dims);
    let l_d = luma_of(curr_luma, p + vec2<i32>(0, 1), dims);
    let local_contrast = max(max(abs(l_curr - l_l), abs(l_curr - l_r)), max(abs(l_curr - l_u), abs(l_curr - l_d)));
    let sharp_static_hud = is_static * smoothstep(0.10, 0.25, local_contrast);

    let safe_w = max(f32(params.width), 1.0);
    let safe_h = max(f32(params.height), 1.0);
    let uv = (vec2<f32>(p) + vec2<f32>(0.5)) / vec2<f32>(safe_w, safe_h);
    let feather_px = max(params.feather_px, 0.5);
    let feather_uv = vec2<f32>(feather_px / safe_w, feather_px / safe_h);
    var zone_mask = 0.0;
    let count = min(params.zone_count, 8u);
    for (var i = 0u; i < count; i = i + 1u) {
        zone_mask = max(zone_mask, zone_weight(uv, params.zones[i], feather_uv));
    }

    let hud_mask = clamp(max(sharp_static_hud, zone_mask * is_static), 0.0, 1.0);
    return vec4<f32>(flow_entry.xy * (1.0 - hud_mask), flow_entry.z, hud_mask);
}

fn faster(best: vec3<f32>, candidate: vec3<f32>) -> vec3<f32> {
    return select(best, candidate, candidate.z > best.z);
}

@compute @workgroup_size(16, 16, 1)
fn apply_hud_mask(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(workgroup_id) tile: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lane: u32
) {
    var flow = vec4<f32>(0.0);
    if gid.x < params.width && gid.y < params.height {
        flow = masked_flow_at(vec2<i32>(gid.xy));
        textureStore(masked_flow, vec2<i32>(gid.xy), flow);
    }
    tile_flow[lane] = flow.xy;
    workgroupBarrier();

    if lid.x == 0u {
        var best = vec3<f32>(0.0);
        for (var x = 0u; x < TILE; x = x + 1u) {
            let v = tile_flow[lane + x];
            best = faster(best, vec3<f32>(v, dot(v, v)));
        }
        row_fastest[lid.y] = best;
    }
    workgroupBarrier();

    if lane == 0u {
        var best = vec3<f32>(0.0);
        for (var y = 0u; y < TILE; y = y + 1u) {
            best = faster(best, row_fastest[y]);
        }
        let t_dims = textureDimensions(tile_max);
        if tile.x < t_dims.x && tile.y < t_dims.y {
            textureStore(tile_max, vec2<i32>(tile.xy), vec4<f32>(best.xy, sqrt(best.z), 0.0));
        }
    }
}
