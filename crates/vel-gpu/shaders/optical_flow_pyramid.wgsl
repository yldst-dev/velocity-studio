struct FlowParams {
    width: u32,
    height: u32,
    phase: f32,
    is_scene_cut: u32,
}

@group(0) @binding(2) var fine_tex: texture_2d<f32>;
@group(0) @binding(3) var coarse_tex: texture_storage_2d<r32float, write>;

@group(0) @binding(4) var luma_a_cur: texture_2d<f32>;
@group(0) @binding(5) var luma_b_cur: texture_2d<f32>;
@group(0) @binding(6) var coarse_flow_in: texture_2d<f32>;
@group(0) @binding(10) var dst_flow: texture_storage_2d<rgba16float, write>;
@group(0) @binding(11) var<uniform> flow_params: FlowParams;

@group(0) @binding(12) var warp_frame_a: texture_2d<f32>;
@group(0) @binding(13) var warp_frame_b: texture_2d<f32>;
@group(0) @binding(14) var warp_flow: texture_2d<f32>;
@group(0) @binding(15) var warp_dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(16) var warp_sampler: sampler;

@compute @workgroup_size(8, 8, 1)
fn downsample_2x(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(coarse_tex);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let src_dims = textureDimensions(fine_tex);
    let max_coord = vec2<i32>(i32(src_dims.x) - 1, i32(src_dims.y) - 1);
    let base = vec2<i32>(gid.xy * vec2<u32>(2u, 2u));

    let s00 = textureLoad(fine_tex, clamp(base + vec2<i32>(0, 0), vec2<i32>(0), max_coord), 0);
    let s10 = textureLoad(fine_tex, clamp(base + vec2<i32>(1, 0), vec2<i32>(0), max_coord), 0);
    let s01 = textureLoad(fine_tex, clamp(base + vec2<i32>(0, 1), vec2<i32>(0), max_coord), 0);
    let s11 = textureLoad(fine_tex, clamp(base + vec2<i32>(1, 1), vec2<i32>(0), max_coord), 0);
    textureStore(coarse_tex, vec2<i32>(gid.xy), (s00 + s10 + s01 + s11) * 0.25);
}

fn sample_luma_clamped(tex: texture_2d<f32>, p: vec2<i32>, max_p: vec2<i32>) -> f32 {
    return textureLoad(tex, clamp(p, vec2<i32>(0), max_p), 0).r;
}

fn load_a(p: vec2<i32>, max_p: vec2<i32>) -> f32 {
    return sample_luma_clamped(luma_a_cur, p, max_p);
}

fn load_b(p: vec2<i32>, max_p: vec2<i32>) -> f32 {
    return sample_luma_clamped(luma_b_cur, p, max_p);
}

struct Star {
    center: f32,
    sides: vec4<f32>,
}

fn load_star_a(p: vec2<i32>, max_p: vec2<i32>) -> Star {
    return Star(
        load_a(p, max_p),
        vec4<f32>(
            load_a(p + vec2<i32>(-1, 0), max_p),
            load_a(p + vec2<i32>(1, 0), max_p),
            load_a(p + vec2<i32>(0, -1), max_p),
            load_a(p + vec2<i32>(0, 1), max_p)
        )
    );
}

fn load_star_b(p: vec2<i32>, max_p: vec2<i32>) -> Star {
    return Star(
        load_b(p, max_p),
        vec4<f32>(
            load_b(p + vec2<i32>(-1, 0), max_p),
            load_b(p + vec2<i32>(1, 0), max_p),
            load_b(p + vec2<i32>(0, -1), max_p),
            load_b(p + vec2<i32>(0, 1), max_p)
        )
    );
}

fn star_cost(a: Star, b: Star) -> f32 {
    let sides = abs(a.sides - b.sides);
    return abs(a.center - b.center) + sides.x + sides.y + sides.z + sides.w;
}

struct RowB {
    left: f32,
    mid: vec3<f32>,
    right: f32,
}

fn load_b3(p: vec2<i32>, max_p: vec2<i32>) -> vec3<f32> {
    return vec3<f32>(
        load_b(p + vec2<i32>(-1, 0), max_p),
        load_b(p, max_p),
        load_b(p + vec2<i32>(1, 0), max_p)
    );
}

fn load_row_b(p: vec2<i32>, max_p: vec2<i32>) -> RowB {
    return RowB(
        load_b(p + vec2<i32>(-2, 0), max_p),
        load_b3(p, max_p),
        load_b(p + vec2<i32>(2, 0), max_p)
    );
}

fn star_cost_row(a: Star, row: RowB, above: vec3<f32>, below: vec3<f32>) -> vec3<f32> {
    return abs(a.center - row.mid)
        + abs(a.sides.x - vec3<f32>(row.left, row.mid.xy))
        + abs(a.sides.y - vec3<f32>(row.mid.yz, row.right))
        + abs(a.sides.z - above)
        + abs(a.sides.w - below);
}

struct Match {
    cost: f32,
    offset: vec2<i32>,
}

fn closer(best: Match, cost: f32, base: vec2<i32>, offset: vec2<i32>, penalty: f32) -> Match {
    let cand = base + offset;
    let total = cost + penalty * f32(cand.x * cand.x + cand.y * cand.y);
    if total < best.cost {
        return Match(total, offset);
    }
    return best;
}

fn closer_row(best: Match, costs: vec3<f32>, base: vec2<i32>, y: i32, penalty: f32) -> Match {
    let left = closer(best, costs.x, base, vec2<i32>(-1, y), penalty);
    let mid = closer(left, costs.y, base, vec2<i32>(0, y), penalty);
    return closer(mid, costs.z, base, vec2<i32>(1, y), penalty);
}

struct Neighborhood {
    above2: vec3<f32>,
    above: RowB,
    here: RowB,
    below: RowB,
    below2: vec3<f32>,
}

fn load_neighborhood_b(p: vec2<i32>, max_p: vec2<i32>) -> Neighborhood {
    return Neighborhood(
        load_b3(p + vec2<i32>(0, -2), max_p),
        load_row_b(p + vec2<i32>(0, -1), max_p),
        load_row_b(p, max_p),
        load_row_b(p + vec2<i32>(0, 1), max_p),
        load_b3(p + vec2<i32>(0, 2), max_p)
    );
}

fn best_of_nine(a: Star, b: Neighborhood, base: vec2<i32>, penalty: f32) -> Match {
    let up = star_cost_row(a, b.above, b.above2, b.here.mid);
    let mid = star_cost_row(a, b.here, b.above.mid, b.below.mid);
    let down = star_cost_row(a, b.below, b.here.mid, b.below2);
    var best = Match(mid.y + penalty * f32(base.x * base.x + base.y * base.y), vec2<i32>(0));
    best = closer_row(best, up, base, -1, penalty);
    best = closer_row(best, mid, base, 0, penalty);
    return closer_row(best, down, base, 1, penalty);
}

const L2_REACH: i32 = 6;
const L2_SPAN: i32 = 20;

var<workgroup> l2_a: array<f32, 400>;
var<workgroup> l2_b: array<f32, 400>;

@compute @workgroup_size(8, 8, 1)
fn estimate_flow_l2(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lane: u32
) {
    let dims = textureDimensions(dst_flow);
    let max_p = vec2<i32>(i32(dims.x) - 1, i32(dims.y) - 1);
    let origin = vec2<i32>(group.xy) * 8 - vec2<i32>(L2_REACH);
    for (var i = i32(lane); i < L2_SPAN * L2_SPAN; i = i + 64) {
        let at = origin + vec2<i32>(i % L2_SPAN, i / L2_SPAN);
        l2_a[i] = load_a(at, max_p);
        l2_b[i] = load_b(at, max_p);
    }
    workgroupBarrier();

    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let p = vec2<i32>(gid.xy);
    if flow_params.is_scene_cut != 0u {
        textureStore(dst_flow, p, vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }

    let home = (i32(lid.y) + L2_REACH) * L2_SPAN + i32(lid.x) + L2_REACH;
    let a0 = l2_row_a(home - L2_SPAN);
    let a1 = l2_row_a(home);
    let a2 = l2_row_a(home + L2_SPAN);

    var best = vec2<i32>(0, 0);
    var best_cost = l2_box_cost(a0, a1, a2, home);
    for (var dy = -4; dy <= 4; dy = dy + 2) {
        for (var dx = -4; dx <= 4; dx = dx + 2) {
            let cost = l2_box_cost(a0, a1, a2, home + dy * L2_SPAN + dx)
                + 0.002 * f32(dx * dx + dy * dy);
            if cost < best_cost {
                best_cost = cost;
                best = vec2<i32>(dx, dy);
            }
        }
    }

    let center = best;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let cand = center + vec2<i32>(dx, dy);
            let cost = l2_box_cost(a0, a1, a2, home + cand.y * L2_SPAN + cand.x)
                + 0.002 * f32(cand.x * cand.x + cand.y * cand.y);
            if cost < best_cost {
                best_cost = cost;
                best = cand;
            }
        }
    }

    textureStore(dst_flow, p, vec4<f32>(f32(best.x), f32(best.y), best_cost, 0.0));
}

fn l2_row_a(at: i32) -> vec3<f32> {
    return vec3<f32>(l2_a[at - 1], l2_a[at], l2_a[at + 1]);
}

fn l2_row_b(at: i32) -> vec3<f32> {
    return vec3<f32>(l2_b[at - 1], l2_b[at], l2_b[at + 1]);
}

fn l2_box_cost(a0: vec3<f32>, a1: vec3<f32>, a2: vec3<f32>, at: i32) -> f32 {
    let diff = abs(a0 - l2_row_b(at - L2_SPAN)) + abs(a1 - l2_row_b(at)) + abs(a2 - l2_row_b(at + L2_SPAN));
    return diff.x + diff.y + diff.z;
}

@compute @workgroup_size(8, 8, 1)
fn estimate_flow_l1(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_flow);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let p = vec2<i32>(gid.xy);
    if flow_params.is_scene_cut != 0u {
        textureStore(dst_flow, p, vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }
    let max_p = vec2<i32>(i32(dims.x) - 1, i32(dims.y) - 1);
    let c_dims = textureDimensions(coarse_flow_in);
    let c_coord = clamp(p / 2, vec2<i32>(0), vec2<i32>(i32(c_dims.x) - 1, i32(c_dims.y) - 1));
    let base = vec2<i32>(round(textureLoad(coarse_flow_in, c_coord, 0).xy)) * 2;

    let star_a = load_star_a(p, max_p);
    let at = p + base;
    let near = load_neighborhood_b(at, max_p);
    var best = best_of_nine(star_a, near, base, 0.001);

    let west = Star(near.here.left, vec4<f32>(load_b(at + vec2<i32>(-3, 0), max_p), near.here.mid.x, near.above.left, near.below.left));
    let east = Star(near.here.right, vec4<f32>(near.here.mid.z, load_b(at + vec2<i32>(3, 0), max_p), near.above.right, near.below.right));
    let north = Star(near.above2.y, vec4<f32>(near.above2.x, near.above2.z, load_b(at + vec2<i32>(0, -3), max_p), near.above.mid.y));
    let south = Star(near.below2.y, vec4<f32>(near.below2.x, near.below2.z, near.below.mid.y, load_b(at + vec2<i32>(0, 3), max_p)));
    best = closer(best, star_cost(star_a, west), base, vec2<i32>(-2, 0), 0.001);
    best = closer(best, star_cost(star_a, east), base, vec2<i32>(2, 0), 0.001);
    best = closer(best, star_cost(star_a, north), base, vec2<i32>(0, -2), 0.001);
    best = closer(best, star_cost(star_a, south), base, vec2<i32>(0, 2), 0.001);

    textureStore(dst_flow, p, vec4<f32>(vec2<f32>(base + best.offset), best.cost, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn estimate_flow_l0(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= flow_params.width || gid.y >= flow_params.height {
        return;
    }
    let p0 = vec2<i32>(gid.xy);
    if flow_params.is_scene_cut != 0u {
        textureStore(dst_flow, p0, vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }
    let max_p = vec2<i32>(i32(flow_params.width) - 1, i32(flow_params.height) - 1);
    let star_a = load_star_a(p0, max_p);
    let zero_sad = star_cost(star_a, load_star_b(p0, max_p));
    if zero_sad < 0.02 {
        textureStore(dst_flow, p0, vec4<f32>(0.0, 0.0, 1.0, 0.0));
        return;
    }

    let c_dims = textureDimensions(coarse_flow_in);
    let c_coord = clamp(p0 / 2, vec2<i32>(0), vec2<i32>(i32(c_dims.x) - 1, i32(c_dims.y) - 1));
    let base = vec2<i32>(round(textureLoad(coarse_flow_in, c_coord, 0).xy)) * 2;
    let best = best_of_nine(star_a, load_neighborhood_b(p0 + base, max_p), base, 0.0005);
    let best_l0 = base + best.offset;
    let best_cost_l0 = best.cost;

    let at = p0 + best_l0;
    let c0 = max(
        best_cost_l0 - 0.0005 * f32(best_l0.x * best_l0.x + best_l0.y * best_l0.y),
        0.0
    );
    let cx_m = star_cost(star_a, load_star_b(at + vec2<i32>(-1, 0), max_p));
    let cx_p = star_cost(star_a, load_star_b(at + vec2<i32>(1, 0), max_p));
    let cy_m = star_cost(star_a, load_star_b(at + vec2<i32>(0, -1), max_p));
    let cy_p = star_cost(star_a, load_star_b(at + vec2<i32>(0, 1), max_p));
    let denom_x = max(cx_m + cx_p - 2.0 * c0, 1e-4);
    let denom_y = max(cy_m + cy_p - 2.0 * c0, 1e-4);
    let sub_x = clamp(0.5 * (cx_m - cx_p) / denom_x, -0.5, 0.5);
    let sub_y = clamp(0.5 * (cy_m - cy_p) / denom_y, -0.5, 0.5);

    var flow = vec2<f32>(best_l0) + vec2<f32>(sub_x, sub_y);
    if best_cost_l0 >= zero_sad * 0.94 {
        flow = vec2<f32>(0.0, 0.0);
    }
    let confidence = clamp(1.0 - c0 / 5.0, 0.0, 1.0);
    textureStore(dst_flow, p0, vec4<f32>(flow.x, flow.y, confidence, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn upsample_flow_2x(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= flow_params.width || gid.y >= flow_params.height {
        return;
    }
    let p0 = vec2<i32>(gid.xy);
    if flow_params.is_scene_cut != 0u {
        textureStore(dst_flow, p0, vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }
    let c_dims = textureDimensions(coarse_flow_in);
    let max_c = vec2<i32>(i32(c_dims.x) - 1, i32(c_dims.y) - 1);
    let c_coord = clamp(p0 / 2, vec2<i32>(0), max_c);
    let entry = textureLoad(coarse_flow_in, c_coord, 0);
    let flow = entry.xy * 2.0;
    let confidence = clamp(1.0 - entry.z / 5.0, 0.0, 1.0);
    textureStore(dst_flow, p0, vec4<f32>(flow.x, flow.y, confidence, 0.0));
}

fn sample_bilinear(tex: texture_2d<f32>, coord: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(f32(flow_params.width), f32(flow_params.height));
    let uv = clamp((coord + vec2<f32>(0.5)) / dims, vec2<f32>(0.0), vec2<f32>(1.0));
    return textureSampleLevel(tex, warp_sampler, uv, 0.0);
}

@compute @workgroup_size(8, 8, 1)
fn warp_interpolate(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= flow_params.width || gid.y >= flow_params.height {
        return;
    }
    let ipos = vec2<i32>(gid.xy);
    let phase = clamp(flow_params.phase, 0.0, 1.0);

    if flow_params.is_scene_cut == 2u {
        let blended = mix(
            textureLoad(warp_frame_a, ipos, 0),
            textureLoad(warp_frame_b, ipos, 0),
            phase
        );
        textureStore(warp_dst, ipos, blended);
        return;
    }

    if flow_params.is_scene_cut != 0u || phase <= 0.001 || phase >= 0.999 {
        let color = select(
            textureLoad(warp_frame_b, ipos, 0),
            textureLoad(warp_frame_a, ipos, 0),
            phase < 0.5
        );
        textureStore(warp_dst, ipos, color);
        return;
    }

    let flow_entry = textureLoad(warp_flow, ipos, 0);
    let v = flow_entry.xy;
    let hud_mask = clamp(flow_entry.w, 0.0, 1.0);

    let pos = vec2<f32>(gid.xy);
    let sample_a = sample_bilinear(warp_frame_a, pos - v * phase);
    let sample_b = sample_bilinear(warp_frame_b, pos + v * (1.0 - phase));
    let warped = mix(sample_a, sample_b, phase);
    let crisp_hud = mix(
        textureLoad(warp_frame_a, ipos, 0),
        textureLoad(warp_frame_b, ipos, 0),
        phase
    );
    textureStore(warp_dst, ipos, mix(warped, crisp_hud, hud_mask));
}
