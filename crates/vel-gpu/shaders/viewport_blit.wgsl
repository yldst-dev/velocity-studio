struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx & 1u) << 1u);
    let y = f32((idx & 2u));
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

struct Stage {
    uv_origin: vec2<f32>,
    uv_size: vec2<f32>,
    matte: vec3<f32>,
    corner_radius: f32,
}

@group(0) @binding(0) var frame_tex: texture_2d<f32>;
@group(0) @binding(1) var frame_sampler: sampler;
@group(0) @binding(2) var<uniform> stage: Stage;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let color = textureSample(frame_tex, frame_sampler, stage.uv_origin + in.uv * stage.uv_size);
    let aspect = abs(dpdy(in.uv.y)) / max(abs(dpdx(in.uv.x)), 1e-6);
    if stage.corner_radius <= 0.0 {
        return vec4<f32>(color.rgb, 1.0);
    }
    let p = vec2<f32>((in.uv.x - 0.5) * aspect, in.uv.y - 0.5);
    let half_ext = vec2<f32>(0.5 * aspect, 0.5);
    let r = stage.corner_radius;
    let q = abs(p) - (half_ext - vec2<f32>(r, r));
    let dist = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    let mask = 1.0 - smoothstep(-0.002, 0.002, dist);
    return vec4<f32>(mix(stage.matte, color.rgb, mask), 1.0);
}
