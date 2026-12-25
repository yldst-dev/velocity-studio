struct CompositeParams {
    opacity: f32,
    blend_mode: u32,
    clear_base: u32,
    is_placed: u32,
    fit_origin: vec2<f32>,
    fit_size: vec2<f32>,
    offset: vec2<f32>,
    rotation: vec2<f32>,
    crop_min: vec2<f32>,
    crop_max: vec2<f32>,
    scale: f32,
    gain: f32,
    smear_px: f32,
    glitch: f32,
    glitch_seed: f32,
    smear_y_px: f32,
    radial_blur: f32,
    flash_white: f32,
}

@group(0) @binding(0) var dst_in: texture_2d<f32>;
@group(0) @binding(1) var src_layer: texture_2d<f32>;
@group(0) @binding(2) var dst_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(3) var<uniform> params: CompositeParams;
@group(0) @binding(4) var layer_sampler: sampler;

fn sample_catmull_rom(uv: vec2<f32>, dims: vec2<f32>) -> vec4<f32> {
    let position = uv * dims;
    let center = floor(position - 0.5) + 0.5;
    let f = position - center;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let safe_dims = max(dims, vec2<f32>(1.0));
    let w12 = max(w1 + w2, vec2<f32>(1e-5));
    let t0 = (center - 1.0) / safe_dims;
    let t12 = (center + w2 / w12) / safe_dims;
    let t3 = (center + 2.0) / safe_dims;
    var sum = textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t0.x, t0.y), 0.0) * w0.x * w0.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t12.x, t0.y), 0.0) * w12.x * w0.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t3.x, t0.y), 0.0) * w3.x * w0.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t0.x, t12.y), 0.0) * w0.x * w12.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t12.x, t12.y), 0.0) * w12.x * w12.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t3.x, t12.y), 0.0) * w3.x * w12.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t0.x, t3.y), 0.0) * w0.x * w3.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t12.x, t3.y), 0.0) * w12.x * w3.y;
    sum += textureSampleLevel(src_layer, layer_sampler, vec2<f32>(t3.x, t3.y), 0.0) * w3.x * w3.y;
    return max(sum, vec4<f32>(0.0));
}

fn sample_layer(ipos: vec2<i32>) -> vec4<f32> {
    if params.fit_size.x <= 1e-4 || params.fit_size.y <= 1e-4 {
        return vec4<f32>(0.0);
    }
    let local = vec2<f32>(ipos) + 0.5 - params.fit_origin;
    if any(local < vec2<f32>(0.0)) || any(local > params.fit_size) {
        return vec4<f32>(0.0);
    }
    let dims_i = vec2<i32>(textureDimensions(src_layer));
    let dims = vec2<f32>(dims_i);
    let ratio = dims / params.fit_size;
    if all(abs(dims - params.fit_size) < vec2<f32>(0.5)) {
        let clamped = clamp(vec2<i32>(local), vec2<i32>(0), max(dims_i - vec2<i32>(1), vec2<i32>(0)));
        return textureLoad(src_layer, clamped, 0);
    }
    if max(ratio.x, ratio.y) <= 1.0 {
        return sample_catmull_rom(local / params.fit_size, dims);
    }
    let taps = clamp(i32(ceil(max(ratio.x, ratio.y))), 2, 4);
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < taps; y = y + 1) {
        for (var x = 0; x < taps; x = x + 1) {
            let offset = (vec2<f32>(f32(x), f32(y)) + 0.5) / f32(taps) - 0.5;
            sum += textureSampleLevel(src_layer, layer_sampler, (local + offset) / params.fit_size, 0.0);
        }
    }
    return sum / f32(taps * taps);
}

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    let r = q + dot(q, q.yzx + 33.33);
    return fract((r.x + r.y) * r.z);
}

fn sample_minified(uv: vec2<f32>, dims: vec2<f32>, ratio: f32) -> vec4<f32> {
    if ratio <= 1.0 {
        return sample_catmull_rom(uv, dims);
    }
    let safe_dims = max(dims, vec2<f32>(1.0));
    let taps = clamp(i32(ceil(ratio)), 2, 4);
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < taps; y = y + 1) {
        for (var x = 0; x < taps; x = x + 1) {
            let offset = ((vec2<f32>(f32(x), f32(y)) + 0.5) / f32(taps) - 0.5) * ratio;
            sum += textureSampleLevel(src_layer, layer_sampler, uv + offset / safe_dims, 0.0);
        }
    }
    return sum / f32(taps * taps);
}

fn mirror_unit(v: f32) -> f32 {
    let m = v - floor(v * 0.5) * 2.0;
    if m > 1.0 {
        return clamp(2.0 - m, 0.0, 1.0);
    }
    return clamp(m, 0.0, 1.0);
}

fn sample_placed_at(position: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(src_layer));
    let relative = position - (params.fit_origin + params.fit_size * 0.5 + params.offset);
    let rotated = vec2<f32>(
        relative.x * params.rotation.x + relative.y * params.rotation.y,
        relative.y * params.rotation.x - relative.x * params.rotation.y
    );
    let placed_size = params.fit_size * params.scale;
    if placed_size.x <= 1e-4 || placed_size.y <= 1e-4 {
        return vec4<f32>(0.0);
    }
    let local = rotated + placed_size * 0.5;
    var uv: vec2<f32>;
    var coverage: f32;
    if params.radial_blur > 0.001 {
        let raw_uv = local / placed_size;
        uv = clamp(vec2<f32>(mirror_unit(raw_uv.x), mirror_unit(raw_uv.y)), params.crop_min, params.crop_max);
        coverage = 1.0;
    } else {
        let low = local - params.crop_min * placed_size;
        let high = params.crop_max * placed_size - local;
        let edge = min(min(low.x, low.y), min(high.x, high.y));
        coverage = clamp(edge + 0.5, 0.0, 1.0);
        if coverage <= 0.0 {
            return vec4<f32>(0.0);
        }
        uv = clamp(local / placed_size, params.crop_min, params.crop_max);
    }
    let ratio = max(dims.x / placed_size.x, dims.y / placed_size.y);
    let color = sample_minified(uv, dims, ratio);
    let lit = color.rgb * params.gain + vec3<f32>(params.flash_white);
    return vec4<f32>(lit, color.a * coverage);
}

fn sample_placed(ipos: vec2<i32>) -> vec4<f32> {
    var position = vec2<f32>(ipos) + 0.5;
    if params.glitch > 0.0 {
        let band_height = max(params.fit_size.y / 28.0, 2.0);
        let band = floor(position.y / band_height);
        let block = floor(position.x / (band_height * 5.0));
        let chance = hash21(vec2<f32>(band, params.glitch_seed));
        let jump = hash21(vec2<f32>(band * 1.7 + block * 0.31, params.glitch_seed + 11.0)) - 0.5;
        position.x += select(0.0, jump * params.fit_size.x * 0.34 * params.glitch, chance < params.glitch);
        let split = vec2<f32>(params.fit_size.x * 0.018 * params.glitch, 0.0);
        let center = sample_placed_at(position);
        return vec4<f32>(
            sample_placed_at(position + split).r,
            center.g,
            sample_placed_at(position - split).b,
            center.a
        );
    }
    let smear_vec = vec2<f32>(params.smear_px, params.smear_y_px);
    if length(smear_vec) > 1.0 {
        var sum = vec4<f32>(0.0);
        for (var i = 0; i < 24; i = i + 1) {
            let t = (f32(i) + 0.5) / 24.0 - 0.5;
            let tap = sample_placed_at(position + smear_vec * t);
            sum += vec4<f32>(tap.rgb * tap.a, tap.a);
        }
        return vec4<f32>(sum.rgb / max(sum.a, 1e-4), sum.a / 24.0);
    }
    if params.radial_blur > 0.001 {
        let center = params.fit_origin + params.fit_size * 0.5 + params.offset;
        let delta = position - center;
        var sum = vec4<f32>(0.0);
        for (var i = 0; i < 12; i = i + 1) {
            let t = (f32(i) + 0.5) / 12.0 - 0.5;
            let tap = sample_placed_at(center + delta * (1.0 + t * params.radial_blur));
            sum += vec4<f32>(tap.rgb * tap.a, tap.a);
        }
        return vec4<f32>(sum.rgb / max(sum.a, 1e-4), sum.a / 12.0);
    }
    return sample_placed_at(position);
}

fn blend_channel_overlay(b: f32, s: f32) -> f32 {
    let bc = clamp(b, 0.0, 1.0);
    let sc = clamp(s, 0.0, 1.0);
    if bc < 0.5 {
        return 2.0 * bc * sc;
    }
    return 1.0 - 2.0 * (1.0 - bc) * (1.0 - sc);
}

fn blend_rgb(base_rgb: vec3<f32>, src_rgb: vec3<f32>, mode: u32) -> vec3<f32> {
    let b = max(base_rgb, vec3<f32>(0.0));
    let s = max(src_rgb, vec3<f32>(0.0));
    if mode == 1u {
        return b + s;
    }
    if mode == 2u {
        let bc = clamp(b, vec3<f32>(0.0), vec3<f32>(1.0));
        let sc = clamp(s, vec3<f32>(0.0), vec3<f32>(1.0));
        return vec3<f32>(1.0) - (vec3<f32>(1.0) - bc) * (vec3<f32>(1.0) - sc);
    }
    if mode == 3u {
        return b * s;
    }
    if mode == 4u {
        return vec3<f32>(
            blend_channel_overlay(b.r, s.r),
            blend_channel_overlay(b.g, s.g),
            blend_channel_overlay(b.b, s.b)
        );
    }
    return s;
}

@compute @workgroup_size(8, 8, 1)
fn composite_layer(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_out);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let ipos = vec2<i32>(gid.xy);
    var base_px = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if params.clear_base == 0u {
        base_px = textureLoad(dst_in, ipos, 0);
    }
    var src_px: vec4<f32>;
    if params.is_placed != 0u {
        src_px = sample_placed(ipos);
    } else {
        src_px = sample_layer(ipos);
    }
    let alpha = clamp(params.opacity, 0.0, 1.0) * clamp(src_px.a, 0.0, 1.0);
    let blended = blend_rgb(base_px.rgb, src_px.rgb, params.blend_mode);
    let out_rgb = mix(base_px.rgb, blended, alpha);
    textureStore(dst_out, ipos, vec4<f32>(out_rgb, 1.0));
}
