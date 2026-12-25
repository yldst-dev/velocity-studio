struct SubframeAccumParams {
    width: u32,
    height: u32,
    count: u32,
    _pad0: u32,
    weights0: vec4<f32>,
    weights1: vec4<f32>,
    weights2: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: SubframeAccumParams;
@group(0) @binding(1) var src_y_arr: texture_2d_array<f32>;
@group(0) @binding(2) var src_uv_arr: texture_2d_array<f32>;
@group(0) @binding(3) var dst_linear: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var dst_luma: texture_storage_2d<r32float, write>;

fn srgb_channel_to_linear(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if x <= 0.04045 {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        srgb_channel_to_linear(rgb.x),
        srgb_channel_to_linear(rgb.y),
        srgb_channel_to_linear(rgb.z)
    );
}

fn weight_at(idx: u32) -> f32 {
    if idx < 4u {
        return params.weights0[idx];
    }
    if idx < 8u {
        return params.weights1[idx - 4u];
    }
    return params.weights2[min(idx - 8u, 3u)];
}

fn accumulate_pixel(p: vec2<i32>) -> vec4<f32> {
    let n = min(params.count, 12u);
    let y_dims = vec2<i32>(textureDimensions(src_y_arr));
    let uv_dims = vec2<i32>(textureDimensions(src_uv_arr));
    let yp = clamp(p, vec2<i32>(0), max(y_dims - vec2<i32>(1), vec2<i32>(0)));
    let uv_p = clamp(p / 2, vec2<i32>(0), max(uv_dims - vec2<i32>(1), vec2<i32>(0)));
    var acc = vec3<f32>(0.0);
    var w_sum = 0.0;
    for (var i: u32 = 0u; i < n; i = i + 1u) {
        let w = max(weight_at(i), 0.0);
        if w <= 1e-6 {
            continue;
        }
        let y_sample = textureLoad(src_y_arr, yp, i32(i), 0).r;
        let uv_sample = textureLoad(src_uv_arr, uv_p, i32(i), 0).rg;
        let y = (y_sample - 16.0 / 255.0) * (255.0 / 219.0);
        let cb = (uv_sample.x - 128.0 / 255.0) * (255.0 / 224.0);
        let cr = (uv_sample.y - 128.0 / 255.0) * (255.0 / 224.0);
        let r = y + 1.5748 * cr;
        let g = y - 0.187324 * cb - 0.468124 * cr;
        let b = y + 1.8556 * cb;
        acc = acc + srgb_to_linear(vec3<f32>(r, g, b)) * w;
        w_sum = w_sum + w;
    }
    let inv = select(1.0 / max(w_sum, 1e-6), 0.0, w_sum <= 1e-6);
    return vec4<f32>(acc * inv, 1.0);
}

@compute @workgroup_size(8, 8, 1)
fn subframe_accum_nv12(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.width || gid.y >= params.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(dst_linear, p, accumulate_pixel(p));
}

@compute @workgroup_size(8, 8, 1)
fn subframe_accum_nv12_luma(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.width || gid.y >= params.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let color = accumulate_pixel(p);
    textureStore(dst_linear, p, color);
    let luma = sqrt(max(dot(color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0));
    textureStore(dst_luma, p, vec4<f32>(luma, 0.0, 0.0, 1.0));
}
