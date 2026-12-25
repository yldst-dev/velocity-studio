struct ImpactParams {
    width: u32,
    height: u32,
    mirror_edges: u32,
    glow_enabled: u32,
    zoom_scale: f32,
    anchor_x: f32,
    anchor_y: f32,
    shake_x_px: f32,
    shake_y_px: f32,
    shake_rot_rad: f32,
    rgb_amount_px: f32,
    rgb_falloff: f32,
    glow_threshold: f32,
    glow_intensity: f32,
    glow_radius: f32,
    rgb_angle_rad: f32,
    flash_exposure_gain: f32,
    flash_contrast: f32,
    flash_desaturate: f32,
    radial_blur_amount: f32,
}

@group(0) @binding(0) var<uniform> params: ImpactParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var dst_tex: texture_storage_2d<rgba16float, write>;
@group(0) @binding(3) var glow_src: texture_2d<f32>;
@group(0) @binding(4) var glow_dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var base_tex: texture_2d<f32>;
@group(0) @binding(6) var bloom_tex: texture_2d<f32>;
@group(0) @binding(7) var composite_dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var bloom_sampler: sampler;

fn mirror_coord(v: f32, max_v: f32) -> f32 {
    if max_v <= 0.0 {
        return 0.0;
    }
    let period = max_v * 2.0;
    var m = v - floor(v / period) * period;
    if m > max_v {
        m = period - m;
    }
    return clamp(m, 0.0, max_v);
}

fn sample_linear_mirror(tex: texture_2d<f32>, coord: vec2<f32>) -> vec4<f32> {
    let w_max = max(params.width, 1u) - 1u;
    let h_max = max(params.height, 1u) - 1u;
    let max_f = vec2<f32>(f32(w_max), f32(h_max));
    let c = select(
        clamp(coord, vec2<f32>(0.0), max_f),
        vec2<f32>(mirror_coord(coord.x, max_f.x), mirror_coord(coord.y, max_f.y)),
        params.mirror_edges != 0u
    );
    let p0 = vec2<i32>(floor(c));
    let p1 = min(p0 + vec2<i32>(1, 1), vec2<i32>(i32(w_max), i32(h_max)));
    let f = c - vec2<f32>(p0);
    let c00 = textureLoad(tex, p0, 0);
    let c10 = textureLoad(tex, vec2<i32>(p1.x, p0.y), 0);
    let c01 = textureLoad(tex, vec2<i32>(p0.x, p1.y), 0);
    let c11 = textureLoad(tex, p1, 0);
    return mix(mix(c00, c10, f.x), mix(c01, c11, f.x), f.y);
}

fn soft_knee_ch(c: f32) -> f32 {
    let knee = 0.82;
    let head = 0.38;
    if c <= knee {
        return max(c, 0.0);
    }
    return knee + head * tanh((c - knee) / head);
}

fn apply_kill_flash(color: vec4<f32>) -> vec4<f32> {
    if params.flash_exposure_gain <= 0.0001 {
        return vec4<f32>(0.0, 0.0, 0.0, color.a);
    }
    var rgb = color.rgb * params.flash_exposure_gain;
    if abs(params.flash_contrast - 1.0) > 0.001 {
        rgb = max((rgb - vec3<f32>(0.18)) * params.flash_contrast + vec3<f32>(0.18), vec3<f32>(0.0));
    }
    if params.flash_exposure_gain > 1.001 || params.flash_contrast > 1.001 {
        rgb = vec3<f32>(soft_knee_ch(rgb.x), soft_knee_ch(rgb.y), soft_knee_ch(rgb.z));
    }
    if params.flash_desaturate > 0.001 {
        let y = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        rgb = mix(rgb, vec3<f32>(y), clamp(params.flash_desaturate, 0.0, 1.0));
    }
    return vec4<f32>(rgb, color.a);
}

fn sample_radial_impact(tex: texture_2d<f32>, base_coord: vec2<f32>, anchor: vec2<f32>, dims: vec2<f32>) -> vec4<f32> {
    if params.radial_blur_amount <= 0.0005 {
        return sample_linear_mirror(tex, base_coord);
    }
    let delta = base_coord - anchor;
    let dist_norm = length(delta / max(dims, vec2<f32>(1.0))) * 2.0;
    let mask = smoothstep(0.08, 0.72, dist_norm);
    if mask <= 0.001 {
        return sample_linear_mirror(tex, base_coord);
    }
    let span = params.radial_blur_amount * mask;
    var acc = vec4<f32>(0.0);
    var w_sum = 0.0;
    for (var i: i32 = 0; i < 6; i = i + 1) {
        let t = f32(i) / 5.0;
        let w = exp(-1.8 * t * t);
        let sample_pos = anchor + delta * (1.0 - span * t);
        acc = acc + sample_linear_mirror(tex, sample_pos) * w;
        w_sum = w_sum + w;
    }
    return acc / max(w_sum, 1e-5);
}

@compute @workgroup_size(8, 8, 1)
fn impact_transform(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.width || gid.y >= params.height {
        return;
    }
    let dims = vec2<f32>(f32(params.width), f32(params.height));
    let anchor = vec2<f32>(params.anchor_x, params.anchor_y) * dims;
    let zoom = max(params.zoom_scale, 0.1);

    let centered = vec2<f32>(gid.xy) - anchor;
    let cs = cos(params.shake_rot_rad);
    let sn = sin(params.shake_rot_rad);
    let rotated = vec2<f32>(
        centered.x * cs - centered.y * sn,
        centered.x * sn + centered.y * cs
    );
    let base_coord = anchor + rotated / zoom + vec2<f32>(params.shake_x_px, params.shake_y_px);

    if params.rgb_amount_px <= 0.001 {
        let color = apply_kill_flash(sample_radial_impact(src_tex, base_coord, anchor, dims));
        textureStore(dst_tex, vec2<i32>(gid.xy), color);
        return;
    }

    let norm_vec = (vec2<f32>(gid.xy) / dims) - vec2<f32>(0.5, 0.5);
    let radial = length(norm_vec) * 2.0;
    let falloff = pow(clamp(radial, 0.0, 1.5), max(params.rgb_falloff, 1.0));
    var dir = vec2<f32>(0.0, 0.0);
    if radial > 1e-4 {
        dir = normalize(norm_vec);
    }
    let split_cs = cos(params.rgb_angle_rad);
    let split_sn = sin(params.rgb_angle_rad);
    let split_dir = vec2<f32>(dir.x * split_cs - dir.y * split_sn, dir.x * split_sn + dir.y * split_cs);
    let shift = split_dir * params.rgb_amount_px * falloff;

    let r = sample_radial_impact(src_tex, base_coord + shift, anchor, dims).r;
    let g_sample = sample_radial_impact(src_tex, base_coord, anchor, dims);
    let b = sample_radial_impact(src_tex, base_coord - shift, anchor, dims).b;
    textureStore(dst_tex, vec2<i32>(gid.xy), apply_kill_flash(vec4<f32>(r, g_sample.g, b, g_sample.a)));
}

@compute @workgroup_size(8, 8, 1)
fn kawase_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dims = textureDimensions(glow_dst);
    if gid.x >= dst_dims.x || gid.y >= dst_dims.y {
        return;
    }
    let src_dims = textureDimensions(glow_src);
    let max_p = vec2<i32>(
        i32(max(src_dims.x, 1u) - 1u),
        i32(max(src_dims.y, 1u) - 1u)
    );
    let c = vec2<i32>(gid.xy * vec2<u32>(2u, 2u));

    let s_c = textureLoad(glow_src, clamp(c, vec2<i32>(0), max_p), 0).rgb;
    let s_tl = textureLoad(glow_src, clamp(c + vec2<i32>(-1, -1), vec2<i32>(0), max_p), 0).rgb;
    let s_tr = textureLoad(glow_src, clamp(c + vec2<i32>(1, -1), vec2<i32>(0), max_p), 0).rgb;
    let s_bl = textureLoad(glow_src, clamp(c + vec2<i32>(-1, 1), vec2<i32>(0), max_p), 0).rgb;
    let s_br = textureLoad(glow_src, clamp(c + vec2<i32>(1, 1), vec2<i32>(0), max_p), 0).rgb;
    let avg = (s_c * 4.0 + s_tl + s_tr + s_bl + s_br) / 8.0;

    let is_first_level = dst_dims.x * 3u > params.width;
    if !is_first_level {
        textureStore(glow_dst, vec2<i32>(gid.xy), vec4<f32>(avg, 1.0));
        return;
    }
    let luma = dot(avg, vec3<f32>(0.2126, 0.7152, 0.0722));
    let knee = max(luma - params.glow_threshold, 0.0) / max(luma, 1e-4);
    textureStore(glow_dst, vec2<i32>(gid.xy), vec4<f32>(avg * knee, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn kawase_composite(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.width || gid.y >= params.height {
        return;
    }
    let ipos = vec2<i32>(gid.xy);
    let base = textureLoad(base_tex, ipos, 0);
    if params.glow_enabled == 0u || params.glow_intensity <= 0.001 {
        textureStore(composite_dst, ipos, base);
        return;
    }

    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(f32(params.width), f32(params.height));
    let step = max(params.glow_radius, 1.0) / max(vec2<f32>(textureDimensions(bloom_tex)), vec2<f32>(1.0));
    var glow = textureSampleLevel(bloom_tex, bloom_sampler, uv, 0.0).rgb * 4.0;
    for (var i = 0u; i < 4u; i = i + 1u) {
        let angle = f32(i) * 1.5707963;
        let axis = vec2<f32>(cos(angle), sin(angle));
        let diagonal = vec2<f32>(axis.x - axis.y, axis.x + axis.y) * 0.7071068;
        glow += textureSampleLevel(bloom_tex, bloom_sampler, uv + axis * step, 0.0).rgb * 2.0;
        glow += textureSampleLevel(bloom_tex, bloom_sampler, uv + diagonal * step, 0.0).rgb;
    }
    glow = glow / 16.0;

    textureStore(composite_dst, ipos, vec4<f32>(base.rgb + glow * params.glow_intensity, base.a));
}
