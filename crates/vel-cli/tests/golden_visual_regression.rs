use std::sync::Arc;

use vel_cli::{
    compute_region_psnr_db, crosshair_pixel_coords, generate_synthetic_120fps_sequence,
    render_synthetic_sequence_headless,
};
use vel_gpu::{
    EvaluatedImpactState, FrameRenderParams, GpuContext, LinearRenderGraph, compute_luma_sad_rgba8,
    is_hard_scene_cut,
};
use vel_schema::{
    HudProtectionConfig, MotionBlurConfig, MotionVectorSource, NormalizedRect, Rational,
    VelocityConfig, VelocityEngine, VelocityKeyframe,
};

fn is_all_black(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0)
}

fn horizontal_transition_spread_score(
    rgba: &[u8],
    width: u32,
    height: u32,
    y_min: u32,
    y_max: u32,
) -> f64 {
    let mut mid_tone_pixels = 0usize;
    let mut luma_values = Vec::new();
    for y in y_min..y_max.min(height) {
        for x in 10..(width - 10) {
            let idx = ((y * width + x) * 4) as usize;
            let r = f64::from(rgba[idx]);
            if r > 45.0 && r < 195.0 {
                mid_tone_pixels += 1;
            }
            luma_values.push(r);
        }
    }
    let mean = luma_values.iter().sum::<f64>() / (luma_values.len().max(1) as f64);
    let _var = luma_values
        .iter()
        .map(|v| (v - mean) * (v - mean))
        .sum::<f64>()
        / (luma_values.len().max(1) as f64);
    mid_tone_pixels as f64
}

#[test]
fn golden_visual_regression_suite_verifies_linear_graph_hud_and_scene_cuts() {
    let width = 256;
    let height = 144;
    let seq = generate_synthetic_120fps_sequence(width, height, 24, 12);

    let velocity = VelocityConfig {
        scene_cut_safe: true,
        enabled: true,
        engine: VelocityEngine::WgslOpticalFlow,
        scene_change_threshold: 0.25,
        uhd_internal_scale: 1.0,
        preserve_audio_pitch: true,
        keyframes: vec![
            VelocityKeyframe::linear(0, 1.0),
            VelocityKeyframe::linear(100_000, 0.75),
            VelocityKeyframe::linear(200_000, 1.25),
        ],
    };

    let blur_enabled = MotionBlurConfig {
        couple_to_speed: false,
        enabled: true,
        shutter_angle: 360.0,
        blur_amount: 1.5,
        samples: 16,
        sensitivity: 0.9,
        vector_source: MotionVectorSource::WgslOpticalFlow,
        hud_protection: HudProtectionConfig {
            enabled: true,
            static_threshold: 0.02,
            preset_zones: vec![NormalizedRect::center_crosshair_preset()],
        },
    };

    let timeline_duration_us = 166_667;
    let report = render_synthetic_sequence_headless(
        &seq,
        &velocity,
        &blur_enabled,
        Rational::FPS_60,
        timeline_duration_us,
    )
    .expect("headless render sequence");

    let expected_frame_count = 10;
    assert_eq!(report.rendered_frames.len(), expected_frame_count);
    assert_eq!(report.total_non_finite_pixels, 0);
    for (i, frame) in report.rendered_frames.iter().enumerate() {
        assert!(!is_all_black(frame), "frame {i} rendered all black");
    }

    let ctx = Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);

    let blur_disabled = MotionBlurConfig {
        enabled: false,
        ..blur_enabled.clone()
    };

    let params_sharp = FrameRenderParams {
        width,
        height,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: blur_disabled,
        impact: EvaluatedImpactState::default(),
    };
    let params_blurred = FrameRenderParams {
        width,
        height,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: blur_enabled.clone(),
        impact: EvaluatedImpactState::default(),
    };

    let out_sharp = graph
        .render_rgba8_pair(&seq.frames[4], &seq.frames[5], &params_sharp, true)
        .expect("render sharp frame");
    let out_blurred = graph
        .render_rgba8_pair(&seq.frames[4], &seq.frames[5], &params_blurred, true)
        .expect("render blurred frame");

    assert_eq!(out_sharp.non_finite_linear_pixels, 0);
    assert_eq!(out_blurred.non_finite_linear_pixels, 0);

    let spread_sharp =
        horizontal_transition_spread_score(&out_sharp.rgba8_srgb, width, height, 52, 92);
    let spread_blurred =
        horizontal_transition_spread_score(&out_blurred.rgba8_srgb, width, height, 52, 92);
    assert!(
        spread_blurred > spread_sharp + 25.0,
        "expected motion blur spread increase: blurred={spread_blurred} vs sharp={spread_sharp}"
    );

    let hud_coords = crosshair_pixel_coords(width, height);
    let out_hud_crossing = graph
        .render_rgba8_pair(&seq.frames[6], &seq.frames[7], &params_blurred, true)
        .expect("render crosshair crossing frame");
    let hud_psnr = compute_region_psnr_db(
        &seq.frames[6],
        &out_hud_crossing.rgba8_srgb,
        width,
        &hud_coords,
    );
    assert!(
        hud_psnr >= 38.0,
        "expected protected HUD crosshair PSNR >= 38.0 dB, got {hud_psnr:.2} dB"
    );

    let cut_sad = compute_luma_sad_rgba8(&seq.frames[11], &seq.frames[12], width, height);
    assert!(
        is_hard_scene_cut(cut_sad, velocity.scene_change_threshold),
        "hard cut SAD {cut_sad:.3} must exceed threshold"
    );

    let params_cut_pre = FrameRenderParams {
        width,
        height,
        phase: 0.35,
        is_scene_cut: true,
        motion_blur: blur_enabled.clone(),
        impact: EvaluatedImpactState::default(),
    };
    let params_cut_post = FrameRenderParams {
        width,
        height,
        phase: 0.65,
        is_scene_cut: true,
        motion_blur: blur_enabled,
        impact: EvaluatedImpactState::default(),
    };
    let cut_pre = graph
        .render_rgba8_pair(&seq.frames[11], &seq.frames[12], &params_cut_pre, true)
        .expect("render cut pre");
    let cut_post = graph
        .render_rgba8_pair(&seq.frames[11], &seq.frames[12], &params_cut_post, true)
        .expect("render cut post");

    let all_coords: Vec<(u32, u32)> = (0..height)
        .step_by(2)
        .flat_map(|y| (0..width).step_by(2).map(move |x| (x, y)))
        .collect();
    let pre_psnr = compute_region_psnr_db(&seq.frames[11], &cut_pre.rgba8_srgb, width, &all_coords);
    let post_psnr =
        compute_region_psnr_db(&seq.frames[12], &cut_post.rgba8_srgb, width, &all_coords);
    assert!(
        pre_psnr >= 42.0 && post_psnr >= 42.0,
        "hard cut must bypass morphing: pre_psnr={pre_psnr:.2} dB, post_psnr={post_psnr:.2} dB"
    );
}
