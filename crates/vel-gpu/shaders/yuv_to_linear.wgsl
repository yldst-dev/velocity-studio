@group(0) @binding(0) var src_rgba: texture_2d<f32>;
@group(0) @binding(1) var dst_linear: texture_storage_2d<rgba16float, write>;

@group(0) @binding(2) var src_y: texture_2d<f32>;
@group(0) @binding(3) var src_uv: texture_2d<f32>;
@group(0) @binding(4) var dst_nv12_linear: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var dst_luma: texture_storage_2d<r32float, write>;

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

fn load_rgba8_linear(p: vec2<i32>) -> vec4<f32> {
    let pixel = textureLoad(src_rgba, p, 0);
    return vec4<f32>(srgb_to_linear(pixel.rgb), pixel.a);
}

fn load_nv12_linear(p: vec2<i32>) -> vec4<f32> {
    let y_dims = vec2<i32>(textureDimensions(src_y));
    let uv_dims = vec2<i32>(textureDimensions(src_uv));
    let yp = clamp(p, vec2<i32>(0), max(y_dims - vec2<i32>(1), vec2<i32>(0)));
    let uvp = clamp(p / 2, vec2<i32>(0), max(uv_dims - vec2<i32>(1), vec2<i32>(0)));
    let y_sample = textureLoad(src_y, yp, 0).r;
    let uv_sample = textureLoad(src_uv, uvp, 0).rg;

    let y = (y_sample - 16.0 / 255.0) * (255.0 / 219.0);
    let cb = (uv_sample.x - 128.0 / 255.0) * (255.0 / 224.0);
    let cr = (uv_sample.y - 128.0 / 255.0) * (255.0 / 224.0);

    let r = y + 1.5748 * cr;
    let g = y - 0.187324 * cb - 0.468124 * cr;
    let b = y + 1.8556 * cb;
    return vec4<f32>(srgb_to_linear(vec3<f32>(r, g, b)), 1.0);
}

fn perceptual_luma(rgb: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(sqrt(max(dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0)), 0.0, 0.0, 1.0);
}

@compute @workgroup_size(8, 8, 1)
fn rgba8_to_linear(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_linear);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(dst_linear, p, load_rgba8_linear(p));
}

@compute @workgroup_size(8, 8, 1)
fn rgba8_to_linear_luma(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_linear);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let color = load_rgba8_linear(p);
    textureStore(dst_linear, p, color);
    textureStore(dst_luma, p, perceptual_luma(color.rgb));
}

@compute @workgroup_size(8, 8, 1)
fn nv12_to_linear(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_nv12_linear);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(dst_nv12_linear, p, load_nv12_linear(p));
}

@compute @workgroup_size(8, 8, 1)
fn nv12_to_linear_luma(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_nv12_linear);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let color = load_nv12_linear(p);
    textureStore(dst_nv12_linear, p, color);
    textureStore(dst_luma, p, perceptual_luma(color.rgb));
}
