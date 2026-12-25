struct DepthSegParams {
    width: u32,
    height: u32,
    depth_enabled: u32,
    fg_enabled: u32,
    protect_hud: u32,
    has_external_map: u32,
    scan_progress: f32,
    scan_width: f32,
    scan_intensity: f32,
    bokeh_radius_px: f32,
    focal_depth: f32,
    fog_density: f32,
    scan_color_r: f32,
    scan_color_g: f32,
    scan_color_b: f32,
    rim_width_px: f32,
    fog_color_r: f32,
    fog_color_g: f32,
    fog_color_b: f32,
    rim_intensity: f32,
    rim_color_r: f32,
    rim_color_g: f32,
    rim_color_b: f32,
    bg_desaturate: f32,
}

@group(0) @binding(0) var<uniform> params: DepthSegParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var depth_mask_tex: texture_2d<f32>;
@group(0) @binding(3) var masked_flow_tex: texture_2d<f32>;
@group(0) @binding(4) var dst_tex: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var linear_sampler: sampler;

fn luma_rec709(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn sample_depth_and_fg(uv: vec2<f32>, center_luma: f32) -> vec2<f32> {
    if params.has_external_map != 0u {
        let raw = textureSampleLevel(depth_mask_tex, linear_sampler, uv, 0.0).rg;
        return clamp(raw, vec2<f32>(0.0), vec2<f32>(1.0));
    }
    let radial = length((uv - vec2<f32>(0.5, 0.55)) * vec2<f32>(1.1, 1.35));
    let synth_depth = clamp(1.0 - radial * 0.85 + (uv.y - 0.5) * 0.35 + center_luma * 0.12, 0.02, 0.98);
    let weapon_dist = length((uv - vec2<f32>(0.72, 0.84)) * vec2<f32>(2.4, 2.6));
    let synth_fg = clamp(1.0 - smoothstep(0.45, 0.95, weapon_dist), 0.0, 1.0);
    return vec2<f32>(synth_depth, synth_fg);
}

@compute @workgroup_size(8, 8, 1)
fn depth_segment_composite(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.width || gid.y >= params.height {
        return;
    }
    let ipos = vec2<i32>(gid.xy);
    let max_p = vec2<i32>(
        i32(max(params.width, 1u) - 1u),
        i32(max(params.height, 1u) - 1u)
    );
    let dims = vec2<f32>(f32(params.width), f32(params.height));
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / dims;
    let center = textureLoad(src_tex, ipos, 0);
    let center_luma = luma_rec709(center.rgb);

    var hud_w = 0.0;
    if params.protect_hud != 0u {
        hud_w = clamp(textureLoad(masked_flow_tex, ipos, 0).w, 0.0, 1.0);
    }
    let df = sample_depth_and_fg(uv, center_luma);
    let depth = df.x;
    let fg_alpha = df.y;

    var out_rgb = center.rgb;

    if params.depth_enabled != 0u && params.bokeh_radius_px > 0.25 {
        let coc = clamp(abs(depth - params.focal_depth) * params.bokeh_radius_px, 0.0, 20.0);
        if coc > 0.35 {
            var acc = center.rgb;
            var wsum = 1.0;
            let golden = 2.3999632;
            for (var i = 1u; i <= 12u; i = i + 1u) {
                let r = sqrt(f32(i) / 12.0) * coc;
                let a = f32(i) * golden;
                let sp = clamp(ipos + vec2<i32>(i32(round(cos(a) * r)), i32(round(sin(a) * r))), vec2<i32>(0), max_p);
                let sc = textureLoad(src_tex, sp, 0).rgb;
                let w = 1.0 / (1.0 + abs(luma_rec709(sc) - center_luma) * 0.5);
                acc += sc * w;
                wsum += w;
            }
            out_rgb = acc / wsum;
        }
    }

    if params.depth_enabled != 0u && params.fog_density > 0.001 {
        let dist = max(1.0 - depth, 0.0);
        let trans = exp(-params.fog_density * dist * dist * 2.2);
        let fog_col = vec3<f32>(params.fog_color_r, params.fog_color_g, params.fog_color_b);
        out_rgb = mix(fog_col, out_rgb, trans);
    }

    if params.depth_enabled != 0u && params.scan_progress >= 0.0 && params.scan_intensity > 0.001 {
        let texel = vec2<f32>(1.0) / dims;
        let dx = sample_depth_and_fg(uv + vec2<f32>(texel.x * 2.0, 0.0), center_luma).x
               - sample_depth_and_fg(uv - vec2<f32>(texel.x * 2.0, 0.0), center_luma).x;
        let dy = sample_depth_and_fg(uv + vec2<f32>(0.0, texel.y * 2.0), center_luma).x
               - sample_depth_and_fg(uv - vec2<f32>(0.0, texel.y * 2.0), center_luma).x;
        let edge_boost = clamp(0.42 + length(vec2<f32>(dx, dy)) * 18.0, 0.42, 2.2);
        let diff = (depth - params.scan_progress) / max(params.scan_width, 0.008);
        let band = exp(-0.5 * diff * diff) * edge_boost;
        let scan_col = vec3<f32>(params.scan_color_r, params.scan_color_g, params.scan_color_b);
        out_rgb += scan_col * band * params.scan_intensity;
    }

    if params.fg_enabled != 0u {
        if params.bg_desaturate > 0.001 {
            let gray = vec3<f32>(luma_rec709(out_rgb));
            let bg_mix = clamp((1.0 - fg_alpha) * params.bg_desaturate, 0.0, 1.0);
            out_rgb = mix(out_rgb, gray, bg_mix);
        }
        if params.rim_intensity > 0.001 {
            let step_uv = vec2<f32>(params.rim_width_px) / dims;
            let a_r = sample_depth_and_fg(uv + vec2<f32>(step_uv.x, 0.0), center_luma).y;
            let a_l = sample_depth_and_fg(uv - vec2<f32>(step_uv.x, 0.0), center_luma).y;
            let a_d = sample_depth_and_fg(uv + vec2<f32>(0.0, step_uv.y), center_luma).y;
            let a_u = sample_depth_and_fg(uv - vec2<f32>(0.0, step_uv.y), center_luma).y;
            let rim = clamp(length(vec2<f32>(a_r - a_l, a_d - a_u)) * 1.8, 0.0, 1.0);
            let rim_col = vec3<f32>(params.rim_color_r, params.rim_color_g, params.rim_color_b);
            out_rgb += rim_col * rim * params.rim_intensity;
        }
    }

    let final_rgb = mix(out_rgb, center.rgb, hud_w);
    textureStore(dst_tex, ipos, vec4<f32>(max(final_rgb, vec3<f32>(0.0)), center.a));
}
