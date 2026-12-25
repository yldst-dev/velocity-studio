struct RsmbParams {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    enabled: u32,
    samples: u32,
    is_scene_cut: u32,
    fit_samples_to_motion: u32,
    shutter_scale: f32,
    sensitivity: f32,
    _pad1: f32,
    _pad2: f32,
}

@group(0) @binding(0) var<uniform> params: RsmbParams;
@group(0) @binding(3) var tile_max_src: texture_2d<f32>;
@group(0) @binding(4) var neighbor_max_dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var src_color: texture_2d<f32>;
@group(0) @binding(6) var src_flow: texture_2d<f32>;
@group(0) @binding(7) var neighbor_max_tex: texture_2d<f32>;
@group(0) @binding(8) var dst_blurred: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var color_sampler: sampler;

@compute @workgroup_size(8, 8, 1)
fn neighbor_max(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.tile_width || gid.y >= params.tile_height {
        return;
    }
    let max_tile = vec2<i32>(
        i32(max(params.tile_width, 1u) - 1u),
        i32(max(params.tile_height, 1u) - 1u)
    );
    let base = vec2<i32>(gid.xy);
    var best_v = vec2<f32>(0.0, 0.0);
    var best_len_sq = 0.0;

    for (var oy = -1; oy <= 1; oy = oy + 1) {
        for (var ox = -1; ox <= 1; ox = ox + 1) {
            let coord = clamp(base + vec2<i32>(ox, oy), vec2<i32>(0), max_tile);
            let v = textureLoad(tile_max_src, coord, 0).xy;
            let len_sq = dot(v, v);
            if len_sq > best_len_sq {
                best_len_sq = len_sq;
                best_v = v;
            }
        }
    }
    textureStore(neighbor_max_dst, base, vec4<f32>(best_v.x, best_v.y, sqrt(best_len_sq), 0.0));
}

fn interleaved_gradient_noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn load_clamped_color(coord: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(f32(params.width), f32(params.height));
    let uv = clamp((coord + vec2<f32>(0.5)) / dims, vec2<f32>(0.0), vec2<f32>(1.0));
    return textureSampleLevel(src_color, color_sampler, uv, 0.0);
}

fn cone(dist: f32, speed: f32) -> f32 {
    return clamp(1.0 - dist / max(speed, 1e-3), 0.0, 1.0);
}

fn cylinder(dist: f32, speed: f32) -> f32 {
    let s = max(speed, 1e-3);
    return 1.0 - smoothstep(0.95 * s, 1.05 * s, dist);
}

fn soft_clamp_vec(v: vec2<f32>, cap: f32) -> vec2<f32> {
    let len = length(v);
    if len <= 1e-4 {
        return vec2<f32>(0.0, 0.0);
    }
    let clamped = cap * (1.0 - exp(-len / cap));
    return v * (clamped / len);
}

@compute @workgroup_size(8, 8, 1)
fn gather_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.width || gid.y >= params.height {
        return;
    }
    let ipos = vec2<i32>(gid.xy);
    let center_color = textureLoad(src_color, ipos, 0);

    if params.enabled == 0u || params.is_scene_cut != 0u || params.shutter_scale <= 0.001 {
        textureStore(dst_blurred, ipos, center_color);
        return;
    }

    let flow_entry = textureLoad(src_flow, ipos, 0);
    let hud_mask = clamp(flow_entry.w, 0.0, 1.0);
    if hud_mask >= 0.99 {
        textureStore(dst_blurred, ipos, center_color);
        return;
    }

    let tile_coord = vec2<i32>(
        i32(min(gid.x / 16u, max(params.tile_width, 1u) - 1u)),
        i32(min(gid.y / 16u, max(params.tile_height, 1u) - 1u))
    );
    let max_blur_px = max(f32(params.width) * 0.035, 24.0);
    let v_n = soft_clamp_vec(
        textureLoad(neighbor_max_tex, tile_coord, 0).xy * params.shutter_scale,
        max_blur_px
    );
    let max_speed = length(v_n);
    if max_speed < 0.35 {
        textureStore(dst_blurred, ipos, center_color);
        return;
    }

    let v_x = soft_clamp_vec(flow_entry.xy * params.shutter_scale, max_blur_px);
    let speed_x = length(v_x);
    let dir_x = select(vec2<f32>(0.0, 0.0), v_x / max(speed_x, 1e-4), speed_x > 0.35);
    let jitter = interleaved_gradient_noise(vec2<f32>(gid.xy)) - 0.5;
    let budget = max(params.samples, 8u);
    let sample_count = select(
        budget,
        clamp(u32(ceil(max_speed * 2.0)), 4u, budget),
        params.fit_samples_to_motion != 0u
    );
    let step = 2.0 / f32(sample_count);
    let first_step = (0.5 + jitter) * step - 1.0;
    let sens = clamp(params.sensitivity, 0.05, 1.0);
    let edge_sigma = mix(0.22, 2.4, sens * sens);
    let center_weight = 1.0 / max(speed_x, 0.5);

    var color_sum = center_color * center_weight;
    var weight_sum = center_weight;
    let pos = vec2<f32>(gid.xy);

    for (var i = 0u; i < sample_count; i = i + 1u) {
        let t = first_step + f32(i) * step;
        let tap_pos = pos + v_n * t;
        let tap_i = clamp(
            vec2<i32>(round(tap_pos)),
            vec2<i32>(0),
            vec2<i32>(i32(max(params.width, 1u) - 1u), i32(max(params.height, 1u) - 1u))
        );
        let tap_flow = textureLoad(src_flow, tap_i, 0);
        let tap_hud = clamp(tap_flow.w, 0.0, 1.0);
        let v_y = soft_clamp_vec(tap_flow.xy * params.shutter_scale, max_blur_px);
        let speed_y = length(v_y);
        let dist = abs(t) * max_speed;

        let fg = cone(dist, speed_y);
        let bg = cone(dist, speed_x);
        let overlap = cylinder(dist, speed_y) * cylinder(dist, speed_x) * 2.0;
        let envelope = exp(-1.15 * t * t);
        var motion_coh = 1.0;
        if speed_x > 0.5 && speed_y > 0.5 {
            let align = dot(dir_x, v_y / speed_y);
            if align < -0.15 {
                motion_coh = mix(0.15, 0.85, sens);
            }
        }
        let tap_color = load_clamped_color(tap_pos);
        var edge_keep = 1.0;
        if speed_y < 0.35 && speed_x < 0.35 {
            let diff = length(tap_color.rgb - center_color.rgb);
            edge_keep = exp(-(diff * diff) / max(edge_sigma * edge_sigma, 0.04));
        }
        let sample_w = (fg + bg + overlap) * envelope * motion_coh * edge_keep * (1.0 - tap_hud) * sens;

        if sample_w > 1e-4 {
            color_sum = color_sum + tap_color * sample_w;
            weight_sum = weight_sum + sample_w;
        }
    }

    let blurred = color_sum / max(weight_sum, 1e-4);
    textureStore(dst_blurred, ipos, mix(blurred, center_color, hud_mask));
}
