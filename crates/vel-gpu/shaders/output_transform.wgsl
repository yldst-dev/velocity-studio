struct LutParams {
    enabled: u32,
    intensity: f32,
    size: f32,
    _pad0: f32,
}

@group(0) @binding(0) var src_linear: texture_2d<f32>;
@group(0) @binding(1) var dst_srgb: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var lut_tex: texture_3d<f32>;
@group(0) @binding(3) var lut_sampler: sampler;
@group(0) @binding(4) var<uniform> lut_params: LutParams;

fn sanitize_channel(v: f32) -> f32 {
    let finite = select(0.0, v, v == v && abs(v) < 65504.0);
    return clamp(finite, 0.0, 1.0);
}

fn linear_to_srgb_channel(c: f32) -> f32 {
    let x = sanitize_channel(c);
    if x <= 0.0031308 {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

@compute @workgroup_size(8, 8, 1)
fn linear_to_srgb(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(dst_srgb);
    if gid.x >= dims.x || gid.y >= dims.y {
        return;
    }
    let ipos = vec2<i32>(gid.xy);
    let lin = textureLoad(src_linear, ipos, 0);
    var out_rgb = vec3<f32>(
        linear_to_srgb_channel(lin.r),
        linear_to_srgb_channel(lin.g),
        linear_to_srgb_channel(lin.b)
    );
    if lut_params.enabled != 0u && lut_params.intensity > 0.0001 {
        let sz = max(lut_params.size, 2.0);
        let uv = (out_rgb * (sz - 1.0) + vec3<f32>(0.5)) / sz;
        let graded = textureSampleLevel(lut_tex, lut_sampler, uv, 0.0).rgb;
        out_rgb = mix(out_rgb, graded, clamp(lut_params.intensity, 0.0, 1.0));
    }
    let out_a = sanitize_channel(lin.a);
    textureStore(dst_srgb, ipos, vec4<f32>(out_rgb, out_a));
}
