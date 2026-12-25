use std::fs;

use sha2::{Digest, Sha256};
use tempfile::TempDir;
use vel_gpu::{
    CubeLut3D, FrameRenderParams, GpuContext, LinearRenderGraph, ModelBootstrapper, RifeEngine,
    VelocityTimeLut, compute_luma_sad_rgba8, evaluate_impact_effects, is_hard_scene_cut,
};
use vel_schema::{
    BeatBinding, BeatKind, BeatMarker, BeatSource, EffectNode, EffectParams, LayerBlendMode,
    MotionBlurConfig, Rational, VelocityConfig, VelocityEngine, VelocityKeyframe, new_entity_id,
};

#[test]
fn velocity_lut_integrates_linear_and_bezier_ramps_accurately() {
    let linear_ramp = VelocityConfig {
        scene_cut_safe: true,
        enabled: true,
        engine: VelocityEngine::RifeV4,
        scene_change_threshold: 0.28,
        uhd_internal_scale: 0.75,
        preserve_audio_pitch: true,
        keyframes: vec![
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 0,
                speed: 0.5,
                handle_in: [0.33, 0.0],
                handle_out: [0.33, 0.5],
            },
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 2_000_000,
                speed: 2.0,
                handle_in: [0.33, -0.5],
                handle_out: [0.33, 0.0],
            },
        ],
    };

    let lut = VelocityTimeLut::build(&linear_ramp, 2_000_000, 100_000, Rational::FPS_60);
    let expected_span = 0.5 * (0.5 + 2.0) * 2_000_000.0;
    assert!(
        (lut.total_source_span_us() - expected_span).abs() < 2_500.0,
        "span {} vs expected {}",
        lut.total_source_span_us(),
        expected_span
    );

    let mut prev_src = 0.0;
    for ms in (0..=2_000).step_by(50) {
        let sample = lut.sample(ms * 1_000);
        assert!(sample.source_time_us >= prev_src);
        assert!((0.0..1.0).contains(&sample.phase));
        assert_eq!(sample.frame_b, sample.frame_a + 1);
        prev_src = sample.source_time_us;
    }
}

#[test]
fn scene_cut_detector_and_beat_impact_math_work() {
    let dark = vec![20u8; 64 * 36 * 4];
    let bright = vec![235u8; 64 * 36 * 4];
    let sad_same = compute_luma_sad_rgba8(&dark, &dark, 64, 36);
    let sad_cut = compute_luma_sad_rgba8(&dark, &bright, 64, 36);
    assert!(!is_hard_scene_cut(sad_same, 0.28));
    assert!(is_hard_scene_cut(sad_cut, 0.28));

    let markers = vec![BeatMarker {
        id: new_entity_id(),
        time_us: 1_000_000,
        kind: BeatKind::Kick,
        energy: 0.95,
        source: BeatSource::AutoFft,
    }];
    let effects = vec![
        EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::PunchZoom {
                scale: 1.20,
                anchor_x: 0.5,
                anchor_y: 0.5,
                attack_ms: 40,
                release_ms: 200,
            },
            beat_binding: Some(BeatBinding {
                target_param: "scale".to_string(),
                marker_kind: BeatKind::Kick,
                gain: 1.0,
                decay_ms: 250,
            }),
        },
        EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::DampedCameraShake {
                amplitude_px: 18.0,
                frequency_hz: 14.0,
                damping: 8.0,
                rotation_deg: 2.0,
                mirror_edges: true,
            },
            beat_binding: Some(BeatBinding {
                target_param: "amplitude_px".to_string(),
                marker_kind: BeatKind::Kick,
                gain: 1.0,
                decay_ms: 300,
            }),
        },
    ];

    let at_peak = evaluate_impact_effects(&effects, &markers, 1_040_000);
    let after_decay = evaluate_impact_effects(&effects, &markers, 1_800_000);
    assert!(at_peak.zoom_scale > 1.15);
    assert!((after_decay.zoom_scale - 1.0).abs() < 0.02);
    assert!(at_peak.shake_x_px.abs() + at_peak.shake_y_px.abs() > after_decay.shake_x_px.abs());

    let mut unbound_shake = effects[1].clone();
    unbound_shake.beat_binding = None;
    let late = evaluate_impact_effects(&[unbound_shake], &markers, 60_000_000);
    assert!(late.shake_x_px.abs() + late.shake_y_px.abs() > 1.0);
}

#[test]
fn rife_missing_model_falls_back_and_sha256_verifies() {
    let mut engine = RifeEngine::load_or_fallback(None, 0);
    assert_eq!(engine.active_engine(), VelocityEngine::WgslOpticalFlow);
    assert_eq!(
        engine.diagnostic().map(|d| d.code.as_str()),
        Some("MODEL_MISSING")
    );

    let diag = engine.handle_vram_pressure("Simulated VRAM OOM");
    assert_eq!(diag.code, "GPU_FALLBACK");
    assert_eq!(engine.preview_scale(), 0.5);

    let dir = TempDir::new().expect("temp dir");
    let fake_model = dir.path().join("rife_test.onnx");
    let payload = b"velocity-studio-sha256-payload";
    fs::write(&fake_model, payload).expect("write payload");
    let expected = format!("{:x}", Sha256::digest(payload));
    assert!(ModelBootstrapper::verify_sha256(&fake_model, &expected).expect("verify ok"));
    assert!(!ModelBootstrapper::verify_sha256(&fake_model, "0000").expect("verify mismatch"));
}

fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn pb_field_varint(out: &mut Vec<u8>, field: u32, v: u64) {
    pb_varint(out, u64::from(field << 3));
    pb_varint(out, v);
}

fn pb_field_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    pb_varint(out, u64::from((field << 3) | 2));
    pb_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn onnx_value_info_f32(name: &str, dims: &[i64]) -> Vec<u8> {
    let mut shape_pb = Vec::new();
    for &d in dims {
        let mut dim_pb = Vec::new();
        pb_field_varint(&mut dim_pb, 1, d as u64);
        pb_field_bytes(&mut shape_pb, 1, &dim_pb);
    }
    let mut tensor_type = Vec::new();
    pb_field_varint(&mut tensor_type, 1, 1);
    pb_field_bytes(&mut tensor_type, 2, &shape_pb);
    let mut type_proto = Vec::new();
    pb_field_bytes(&mut type_proto, 1, &tensor_type);
    let mut vi = Vec::new();
    pb_field_bytes(&mut vi, 1, name.as_bytes());
    pb_field_bytes(&mut vi, 2, &type_proto);
    vi
}

fn onnx_node(inputs: &[&str], outputs: &[&str], op_type: &str) -> Vec<u8> {
    let mut n = Vec::new();
    for inp in inputs {
        pb_field_bytes(&mut n, 1, inp.as_bytes());
    }
    for outp in outputs {
        pb_field_bytes(&mut n, 2, outp.as_bytes());
    }
    pb_field_bytes(&mut n, 4, op_type.as_bytes());
    n
}

fn build_minimal_rife_lerp_onnx(h: i64, w: i64) -> Vec<u8> {
    let mut one_tensor = Vec::new();
    pb_field_varint(&mut one_tensor, 1, 1);
    pb_field_varint(&mut one_tensor, 2, 1);
    pb_field_bytes(&mut one_tensor, 8, b"one_c");
    pb_field_bytes(&mut one_tensor, 9, &1.0f32.to_le_bytes());

    let mut graph = Vec::new();
    pb_field_bytes(
        &mut graph,
        1,
        &onnx_node(&["one_c", "timestep"], &["inv_t"], "Sub"),
    );
    pb_field_bytes(
        &mut graph,
        1,
        &onnx_node(&["img0", "inv_t"], &["p0"], "Mul"),
    );
    pb_field_bytes(
        &mut graph,
        1,
        &onnx_node(&["img1", "timestep"], &["p1"], "Mul"),
    );
    pb_field_bytes(&mut graph, 1, &onnx_node(&["p0", "p1"], &["out"], "Add"));
    pb_field_bytes(&mut graph, 2, b"rife_lerp_test");
    pb_field_bytes(&mut graph, 5, &one_tensor);
    pb_field_bytes(&mut graph, 11, &onnx_value_info_f32("img0", &[1, 3, h, w]));
    pb_field_bytes(&mut graph, 11, &onnx_value_info_f32("img1", &[1, 3, h, w]));
    pb_field_bytes(&mut graph, 11, &onnx_value_info_f32("timestep", &[1]));
    pb_field_bytes(&mut graph, 12, &onnx_value_info_f32("out", &[1, 3, h, w]));

    let mut opset = Vec::new();
    pb_field_varint(&mut opset, 2, 13);

    let mut model = Vec::new();
    pb_field_varint(&mut model, 1, 8);
    pb_field_bytes(&mut model, 7, &graph);
    pb_field_bytes(&mut model, 8, &opset);
    model
}

#[test]
fn rife_executes_real_onnx_session_tensor_inference() {
    let dir = TempDir::new().expect("temp dir");
    let model_path = dir.path().join("rife_test_lerp.onnx");
    let onnx_bytes = build_minimal_rife_lerp_onnx(64, 64);
    fs::write(&model_path, &onnx_bytes).expect("write onnx");

    let mut engine = RifeEngine::load_or_fallback(Some(&model_path), 0);
    assert_eq!(engine.active_engine(), VelocityEngine::RifeV4);
    assert!(engine.diagnostic().is_none());

    let frame_a = vec![40u8; 64 * 64 * 4];
    let frame_b = vec![200u8; 64 * 64 * 4];
    let out = engine
        .interpolate_rgba8(&frame_a, &frame_b, 64, 64, 0.25, 1.0)
        .expect("run real ort inference");

    assert_eq!(out.len(), 64 * 64 * 4);
    assert!(
        (i32::from(out[0]) - 80).abs() <= 2,
        "expected interpolated channel ~80, got {}",
        out[0]
    );
}

#[test]
fn bundled_rife_v4_25_lite_runs_real_neural_interpolation() {
    let bundled = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/vel-gpui/resources/models/rife_v4.onnx");
    assert!(
        bundled.is_file(),
        "expected bundled RIFE ONNX at {}",
        bundled.display()
    );
    assert!(
        ModelBootstrapper::verify_sha256(&bundled, vel_gpu::DEFAULT_RIFE_MODEL_SHA256)
            .expect("sha256 verify")
    );

    let mut engine = RifeEngine::load_or_fallback(Some(&bundled), 0);
    assert_eq!(
        engine.active_engine(),
        VelocityEngine::RifeV4,
        "expected RifeV4 active, diagnostic={:?}",
        engine.diagnostic()
    );

    let w = 128u32;
    let h = 128u32;
    let make_box = |cx: u32| -> Vec<u8> {
        let mut buf = vec![20u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                buf[idx + 3] = 255;
                if x.abs_diff(cx) <= 12 && y.abs_diff(64) <= 12 {
                    buf[idx] = 240;
                    buf[idx + 1] = 240;
                    buf[idx + 2] = 240;
                }
            }
        }
        buf
    };

    let frame_a = make_box(40);
    let frame_b = make_box(64);
    let mid = engine
        .interpolate_rgba8(&frame_a, &frame_b, w, h, 0.5, 1.0)
        .expect("bundled RIFE v4.25 Lite inference");

    assert_eq!(mid.len(), (w * h * 4) as usize);
    let mut weighted_x = 0.0f64;
    let mut weight_sum = 0.0f64;
    for y in 48..80 {
        for x in 20..96 {
            let luma = f64::from(mid[((y * w + x) * 4) as usize]);
            if luma > 100.0 {
                weighted_x += f64::from(x) * luma;
                weight_sum += luma;
            }
        }
    }
    assert!(weight_sum > 0.0, "expected bright interpolated square");
    let centroid_x = weighted_x / weight_sum;
    assert!(
        (centroid_x - 52.0).abs() <= 4.0,
        "expected interpolated centroid near x=52.0, got {centroid_x:.2}"
    );

    engine.release_if_idle(std::time::Duration::ZERO);
    assert_eq!(engine.active_engine(), VelocityEngine::RifeV4);
    let after_release = engine
        .interpolate_rgba8(&frame_a, &frame_b, w, h, 0.5, 1.0)
        .expect("inference after the idle session was released");
    assert!(after_release == mid);
}

#[test]
fn cube_3d_lut_parser_and_gpu_grading_transform_colors() {
    let cube_text = "\
TITLE \"WarmSwap\"
LUT_3D_SIZE 2
DOMAIN_MIN 0.0 0.0 0.0
DOMAIN_MAX 1.0 1.0 1.0
0.0 0.0 0.0
0.0 1.0 0.0
0.0 0.0 1.0
0.0 1.0 1.0
1.0 0.0 0.0
1.0 1.0 0.0
1.0 0.0 1.0
1.0 1.0 1.0
";
    let lut = CubeLut3D::parse_str(cube_text).expect("parse .cube");
    assert_eq!(lut.title, "WarmSwap");
    assert_eq!(lut.size, 2);
    assert_eq!(lut.rgba8_data.len(), 2 * 2 * 2 * 4);

    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);

    let w = 64u32;
    let h = 64u32;
    let mut red_frame = vec![0u8; (w * h * 4) as usize];
    for px in red_frame.as_chunks_mut::<4>().0 {
        px[0] = 240;
        px[1] = 10;
        px[2] = 10;
        px[3] = 255;
    }

    let blur = MotionBlurConfig {
        enabled: false,
        ..MotionBlurConfig::default()
    };
    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: blur,
        impact: vel_gpu::EvaluatedImpactState::default(),
    };

    let ungraded = graph
        .render_rgba8_pair(&red_frame, &red_frame, &params, false)
        .expect("render ungraded");
    let center = ((h / 2) * w + (w / 2)) as usize * 4;
    assert!(ungraded.rgba8_srgb[center] > 200);
    assert!(ungraded.rgba8_srgb[center + 1] < 40);

    graph.set_cube_lut(Some(&lut), 1.0);
    let graded = graph
        .render_rgba8_pair(&red_frame, &red_frame, &params, false)
        .expect("render graded");
    assert!(
        graded.rgba8_srgb[center + 1] > 200 && graded.rgba8_srgb[center] < 40,
        "expected 3D LUT to remap red->green, got rgb=({}, {}, {})",
        graded.rgba8_srgb[center],
        graded.rgba8_srgb[center + 1],
        graded.rgba8_srgb[center + 2]
    );
}

#[test]
fn multi_layer_stack_composites_opacity_and_blend_modes_in_linear_space() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let w = 64u32;
    let h = 64u32;

    let mut red = vec![0u8; (w * h * 4) as usize];
    let mut blue = vec![0u8; (w * h * 4) as usize];
    for px in red.as_chunks_mut::<4>().0 {
        px[0] = 220;
        px[3] = 255;
    }
    for px in blue.as_chunks_mut::<4>().0 {
        px[2] = 220;
        px[3] = 255;
    }

    let blur = MotionBlurConfig {
        enabled: false,
        ..MotionBlurConfig::default()
    };
    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: blur,
        impact: vel_gpu::EvaluatedImpactState::default(),
    };

    graph.begin_layer_stack(w, h);
    graph.composite_rgba8_layer(&red, &red, &params, 1.0, LayerBlendMode::Normal);
    graph.composite_rgba8_layer(&blue, &blue, &params, 0.5, LayerBlendMode::Normal);
    let blended = graph
        .finish_layer_stack_to_rgba8(true)
        .expect("normal 50% stack");
    assert_eq!(blended.non_finite_linear_pixels, 0);
    let c = ((h / 2) * w + (w / 2)) as usize * 4;
    assert!(blended.rgba8_srgb[c] > 120 && blended.rgba8_srgb[c] < 195);
    assert!(blended.rgba8_srgb[c + 2] > 120 && blended.rgba8_srgb[c + 2] < 195);

    graph.begin_layer_stack(w, h);
    graph.composite_rgba8_layer(&red, &red, &params, 1.0, LayerBlendMode::Normal);
    graph.composite_rgba8_layer(&blue, &blue, &params, 1.0, LayerBlendMode::Add);
    let additive = graph.finish_layer_stack_to_rgba8(true).expect("add stack");
    assert_eq!(additive.non_finite_linear_pixels, 0);
    assert!(additive.rgba8_srgb[c] > 200 && additive.rgba8_srgb[c + 2] > 200);
}

#[test]
fn pair_flow_cache_blend_only_and_direct_nv12_rife_cache_work() {
    let long_ramp = VelocityConfig {
        scene_cut_safe: true,
        enabled: true,
        engine: VelocityEngine::RifeV4,
        scene_change_threshold: 0.28,
        uhd_internal_scale: 0.75,
        preserve_audio_pitch: true,
        keyframes: vec![
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 0,
                speed: 2.0,
                handle_in: [0.0, 0.0],
                handle_out: [0.75, 0.0],
            },
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 30_000_000,
                speed: 0.2,
                handle_in: [0.75, 0.0],
                handle_out: [0.75, 0.0],
            },
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 60_000_000,
                speed: 3.5,
                handle_in: [0.75, 0.0],
                handle_out: [0.0, 0.0],
            },
        ],
    };
    let lut = VelocityTimeLut::build(&long_ramp, 60_000_000, 0, Rational::FPS_60);
    assert!(lut.total_source_span_us() > 60_000_000.0);
    let mut prev = 0.0;
    for sec in 0..=60 {
        let s = lut.sample(sec * 1_000_000);
        assert!(s.source_time_us >= prev);
        prev = s.source_time_us;
    }

    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let w = 64u32;
    let h = 64u32;
    let y_a = vec![40u8; (w * h) as usize];
    let uv_a = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];
    let y_b = vec![200u8; (w * h) as usize];
    let uv_b = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];

    let blur = MotionBlurConfig {
        enabled: true,
        shutter_angle: 180.0,
        blur_amount: 1.0,
        samples: 8,
        ..MotionBlurConfig::default()
    };

    graph.set_fast_preview(true);
    graph.set_source_pair_hint(Some((101, 102)));
    let p1 = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.25,
        is_scene_cut: false,
        motion_blur: blur.clone(),
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let out1 = graph
        .render_nv12_pair(&y_a, &uv_a, &y_b, &uv_b, &p1, true)
        .expect("pair flow miss render");
    assert_eq!(out1.non_finite_linear_pixels, 0);

    let p2 = FrameRenderParams {
        phase: 0.75,
        ..p1.clone()
    };
    let out2 = graph
        .render_nv12_pair(&y_a, &uv_a, &y_b, &uv_b, &p2, true)
        .expect("pair flow hit render");
    assert_eq!(out2.non_finite_linear_pixels, 0);
    let center = ((h / 2) * w + (w / 2)) as usize * 4;
    assert!(out2.rgba8_srgb[center] > out1.rgba8_srgb[center]);

    graph.set_source_pair_hint(None);
    graph.set_blend_only_interp(true);
    let mut no_blur = blur;
    no_blur.enabled = false;
    let p_blend = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: no_blur,
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let blended = graph
        .render_nv12_pair(&y_a, &uv_a, &y_b, &uv_b, &p_blend, true)
        .expect("blend only render");
    assert_eq!(blended.non_finite_linear_pixels, 0);
    assert!(blended.rgba8_srgb[center] > 100 && blended.rgba8_srgb[center] < 210);

    let dir = TempDir::new().expect("temp dir");
    let model_path = dir.path().join("rife_nv12_test.onnx");
    fs::write(&model_path, build_minimal_rife_lerp_onnx(64, 64)).expect("write onnx");
    let mut engine = RifeEngine::load_or_fallback(Some(&model_path), 0);
    let fa_10 = vel_gpu::Nv12InputFrame {
        key: (1, 10),
        y: &y_a,
        uv: &uv_a,
    };
    let fb_11 = vel_gpu::Nv12InputFrame {
        key: (1, 11),
        y: &y_b,
        uv: &uv_b,
    };
    let fb_12 = vel_gpu::Nv12InputFrame {
        key: (1, 12),
        y: &y_b,
        uv: &uv_b,
    };
    let mid_25 = engine
        .interpolate_nv12(
            vel_gpu::Nv12InputFrame {
                key: fa_10.key,
                y: fa_10.y,
                uv: fa_10.uv,
            },
            vel_gpu::Nv12InputFrame {
                key: fb_11.key,
                y: fb_11.y,
                uv: fb_11.uv,
            },
            (w, h),
            0.25,
            1.0,
        )
        .expect("rife nv12 first");
    let mid_75 = engine
        .interpolate_nv12(fa_10, fb_11, (w, h), 0.75, 1.0)
        .expect("rife nv12 cached pair");
    let mid_swap = engine
        .interpolate_nv12(
            vel_gpu::Nv12InputFrame {
                key: (1, 11),
                y: &y_b,
                uv: &uv_b,
            },
            fb_12,
            (w, h),
            0.5,
            1.0,
        )
        .expect("rife nv12 sequential swap");
    assert!(mid_75[center] > mid_25[center]);
    assert!(mid_swap[center] >= mid_75[center]);
}

#[test]
fn neighbor_frames_are_reused_without_changing_the_picture() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut reusing = LinearRenderGraph::new(std::sync::Arc::clone(&ctx));
    let mut uploading = LinearRenderGraph::new(ctx);
    let (w, h) = (96u32, 64u32);
    let uv = vec![128u8; (w * h / 2) as usize];
    let frames: Vec<Vec<u8>> = (0..5u32)
        .map(|frame| {
            (0..w * h)
                .map(|i| {
                    if ((i % w + frame * 3) / 8 + i / w / 8) % 2 == 0 {
                        60
                    } else {
                        190
                    }
                })
                .collect()
        })
        .collect();
    let blur = MotionBlurConfig {
        enabled: true,
        shutter_angle: 180.0,
        blur_amount: 1.0,
        ..MotionBlurConfig::default()
    };
    let blurred = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.4,
        is_scene_cut: false,
        motion_blur: blur,
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let mut plain = blurred.clone();
    plain.motion_blur.enabled = false;
    let mut still = plain.clone();
    still.phase = 0.0;

    let steps = [
        (0usize, 1usize, &blurred),
        (1, 2, &blurred),
        (2, 3, &plain),
        (1, 2, &blurred),
        (2, 2, &still),
        (3, 4, &blurred),
        (4, 4, &still),
        (3, 4, &plain),
    ];
    for (a, b, params) in steps {
        reusing.set_source_pair_hint(Some((a as u64, b as u64)));
        let [reused, full] = [&mut reusing, &mut uploading].map(|graph| {
            graph
                .render_nv12_pair(&frames[a], &uv, &frames[b], &uv, params, false)
                .expect("render pair")
                .rgba8_srgb
        });
        assert!(reused == full, "frames {a} and {b} differ after reuse");
    }
}

#[test]
fn layers_keep_aspect_on_canvas_and_queued_readbacks_stay_in_order() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let solid = |w: u32, h: u32, rgb: [u8; 3]| -> Vec<u8> {
        (0..w * h)
            .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
            .collect()
    };
    let params = |width, height| FrameRenderParams {
        width,
        height,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let pixel = |frame: &[u8], x: usize, y: usize| -> [u8; 3] {
        let at = (y * 128 + x) * 4;
        [frame[at], frame[at + 1], frame[at + 2]]
    };

    let square = solid(32, 32, [230, 40, 40]);
    let wide = solid(256, 64, [40, 40, 230]);
    graph.begin_layer_stack(128, 64);
    graph.composite_rgba8_layer(
        &square,
        &square,
        &params(32, 32),
        1.0,
        LayerBlendMode::Normal,
    );
    graph.finish_layer_stack_to_view();
    graph.queue_readback();
    graph.begin_layer_stack(128, 64);
    graph.composite_rgba8_layer(&wide, &wide, &params(256, 64), 1.0, LayerBlendMode::Normal);
    graph.finish_layer_stack_to_view();
    graph.queue_readback();

    let first = graph.take_readback().expect("first").expect("queued");
    let second = graph.take_readback().expect("second").expect("queued");
    assert_eq!(graph.pending_readbacks(), 0);
    assert_eq!(pixel(&first, 10, 32), [0, 0, 0], "pillarbox stays black");
    assert_eq!(
        pixel(&first, 64, 32),
        [230, 40, 40],
        "upscaled layer fills its fit rect"
    );
    assert_eq!(pixel(&second, 64, 4), [0, 0, 0], "letterbox stays black");
    assert_eq!(
        pixel(&second, 64, 32),
        [40, 40, 230],
        "downscaled layer keeps its color"
    );
}

#[test]
fn default_glow_brightens_pixels_around_highlights() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let (w, h) = (128u32, 128u32);
    let mut frame = vec![0u8; (w * h * 4) as usize];
    for (index, px) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index as u32 % w, index as u32 / w);
        let bright = (56..72).contains(&x) && (56..72).contains(&y);
        px.copy_from_slice(&if bright {
            [255, 255, 255, 255]
        } else {
            [0, 0, 0, 255]
        });
    }
    for glow_iterations in 1..=4 {
        let params = FrameRenderParams {
            width: w,
            height: h,
            phase: 0.0,
            is_scene_cut: false,
            motion_blur: MotionBlurConfig {
                enabled: false,
                ..MotionBlurConfig::default()
            },
            impact: vel_gpu::EvaluatedImpactState {
                glow_enabled: true,
                glow_intensity: 1.0,
                glow_iterations,
                ..Default::default()
            },
        };
        let out = graph
            .render_rgba8_pair(&frame, &frame, &params, false)
            .expect("glow render");
        let beside = ((64 * w + 73) * 4) as usize;
        assert!(
            out.rgba8_srgb[beside] > 8,
            "iterations {glow_iterations}: no glow next to the highlight"
        );
    }
}

#[test]
fn depth_scan_wave_foreground_rim_and_kill_flash_render_cleanly() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let (w, h) = (128u32, 128u32);
    let mut frame = vec![0u8; (w * h * 4) as usize];
    for px in frame.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[42, 46, 54, 255]);
    }
    let mut depth_rg = vec![0u8; (w * h * 2) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 2) as usize;
            depth_rg[idx] = ((x * 255) / w) as u8;
            depth_rg[idx + 1] = if x > 80 && y > 80 { 255 } else { 0 };
        }
    }
    graph.set_depth_mask_rg8(w, h, &depth_rg);

    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState {
            depth_fx_enabled: true,
            depth_scan_progress: 0.5,
            depth_scan_width: 0.06,
            depth_scan_intensity: 3.5,
            depth_scan_color: [0.2, 0.7, 1.0],
            fg_glow_enabled: true,
            fg_rim_color: [1.0, 0.4, 0.2],
            fg_rim_width_px: 2.0,
            fg_rim_intensity: 2.5,
            fg_bg_desaturate: 0.3,
            flash_exposure_gain: 1.25,
            glow_enabled: true,
            glow_threshold: 0.7,
            glow_intensity: 0.8,
            glow_iterations: 2,
            ..Default::default()
        },
    };
    let out = graph
        .render_rgba8_pair(&frame, &frame, &params, true)
        .expect("depth scan render");
    assert_eq!(out.non_finite_linear_pixels, 0);
    let wave_px = ((64 * w + 64) * 4) as usize;
    let far_px = ((64 * w + 8) * 4) as usize;
    assert!(
        out.rgba8_srgb[wave_px + 2] > out.rgba8_srgb[far_px + 2] + 30,
        "expected bright cyan scanline at depth=0.5: wave={:?} far={:?}",
        &out.rgba8_srgb[wave_px..wave_px + 3],
        &out.rgba8_srgb[far_px..far_px + 3]
    );
}

#[test]
fn flash_vs_structural_cut_and_linear_subframe_accumulation_work() {
    let w = 64u32;
    let h = 36u32;
    let pixels = (w * h) as usize;
    let mut base_y = vec![40u8; pixels];
    for y in 0..h as usize {
        for x in 0..w as usize {
            base_y[y * w as usize + x] = if x < 32 { 30 } else { 90 };
        }
    }
    let flash_y: Vec<u8> = base_y.iter().map(|&v| v.saturating_add(130)).collect();
    let flash_disc = vel_gpu::compute_discontinuity_nv12(&base_y, &flash_y, w, h);
    assert!(flash_disc.mean_luma_delta > 0.45);
    assert!(flash_disc.structural_sad < 0.05);
    assert!(vel_gpu::flash_blur_gain(flash_disc.mean_luma_delta, 0.18) < 0.25);

    let mut cut_y = vec![40u8; pixels];
    for y in 0..h as usize {
        for x in 0..w as usize {
            cut_y[y * w as usize + x] = if x < 32 { 90 } else { 30 };
        }
    }
    let cut_disc = vel_gpu::compute_discontinuity_nv12(&base_y, &cut_y, w, h);
    assert!(cut_disc.mean_luma_delta < 0.02);
    assert!(cut_disc.structural_sad > 0.20);
    assert!(vel_gpu::subframe_blend_ratio(1.0) == 0.0);
    assert!(vel_gpu::subframe_blend_ratio(2.0) == 1.0);

    let uv_neutral = vec![128u8; (w as usize / 2) * 2 * (h as usize / 2)];
    let dark_y = vec![16u8; pixels];
    let bright_y = vec![235u8; pixels];
    let accum = vel_gpu::accumulate_subframes_linear_rgba8(
        &[
            (dark_y.as_slice(), uv_neutral.as_slice()),
            (bright_y.as_slice(), uv_neutral.as_slice()),
        ],
        &[0.5, 0.5],
        w,
        h,
    );
    assert_eq!(accum.len(), pixels * 4);
    assert!(
        accum[0] > 170 && accum[0] < 200,
        "linear 50/50 accumulation should produce ~188 sRGB, got {}",
        accum[0]
    );
}

#[test]
fn wgsl_subframe_accumulate_and_spatial_velocity_impact_render_cleanly() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let w = 64u32;
    let h = 48u32;
    let pixels = (w * h) as usize;
    let uv = vec![128u8; (w as usize / 2) * 2 * (h as usize / 2)];
    let y_dark = vec![16u8; pixels];
    let y_bright = vec![235u8; pixels];

    let subframes = [
        vel_gpu::SubframeNv12 {
            y_plane: &y_dark,
            uv_plane: &uv,
            weight: 0.5,
        },
        vel_gpu::SubframeNv12 {
            y_plane: &y_bright,
            uv_plane: &uv,
            weight: 0.5,
        },
    ];
    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let gpu_out = graph
        .render_nv12_subframes(&subframes, None, &params, true)
        .expect("gpu subframe accum");
    assert_eq!(gpu_out.non_finite_linear_pixels, 0);
    assert!(
        gpu_out.rgba8_srgb[0] > 170 && gpu_out.rgba8_srgb[0] < 202,
        "gpu linear 50/50 accumulation should match ~188 sRGB, got {}",
        gpu_out.rgba8_srgb[0]
    );

    let mut whip_state = vel_gpu::EvaluatedImpactState::default();
    vel_gpu::apply_spatial_velocity_impact(
        &mut whip_state,
        &vel_gpu::SpatialImpactContext {
            intensity: 0.8,
            speed: 3.8,
            local_time_us: 20_000,
            clip_duration_us: 2_000_000,
            frame_width: 1920,
            frame_height: 1080,
            whip_entry: true,
            whip_exit: false,
            is_scene_cut: false,
            kill_pins_local_us: &[500_000],
            anchor_uv: [0.5, 0.5],
        },
    );
    assert!(whip_state.zoom_scale > 1.02 && whip_state.zoom_scale <= 1.06);

    let mut kill_state = vel_gpu::EvaluatedImpactState::default();
    vel_gpu::apply_spatial_velocity_impact(
        &mut kill_state,
        &vel_gpu::SpatialImpactContext {
            intensity: 0.7,
            speed: 0.12,
            local_time_us: 515_000,
            clip_duration_us: 2_000_000,
            frame_width: 1920,
            frame_height: 1080,
            whip_entry: false,
            whip_exit: false,
            is_scene_cut: false,
            kill_pins_local_us: &[500_000],
            anchor_uv: [0.5, 0.5],
        },
    );
    assert!(kill_state.shake_x_px.abs() > 0.5 || kill_state.shake_y_px.abs() > 0.5);
    assert!(kill_state.radial_blur_amount > 0.005);
    assert!(kill_state.flash_exposure_gain > 1.04);
    assert!(kill_state.mirror_edges);
    assert!(kill_state.zoom_scale > 1.0);

    let mut cut_state = vel_gpu::EvaluatedImpactState::default();
    vel_gpu::apply_spatial_velocity_impact(
        &mut cut_state,
        &vel_gpu::SpatialImpactContext {
            intensity: 1.0,
            speed: 4.0,
            local_time_us: 515_000,
            clip_duration_us: 2_000_000,
            frame_width: 1920,
            frame_height: 1080,
            whip_entry: true,
            whip_exit: true,
            is_scene_cut: true,
            kill_pins_local_us: &[500_000],
            anchor_uv: [0.5, 0.5],
        },
    );
    assert_eq!(cut_state, vel_gpu::EvaluatedImpactState::default());

    let bright_rgba = [180u8, 160, 140, 255].repeat(pixels);
    let impact_params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: kill_state,
    };
    let impacted = graph
        .render_rgba8_pair(&bright_rgba, &bright_rgba, &impact_params, true)
        .expect("impact render");
    assert_eq!(impacted.non_finite_linear_pixels, 0);
    for border_px in [
        0usize,
        (w as usize - 1) * 4,
        ((h as usize - 1) * w as usize) * 4,
        ((h as usize - 1) * w as usize + w as usize - 1) * 4,
    ] {
        assert!(
            impacted.rgba8_srgb[border_px] > 120,
            "mirror-clamp/overscale must prevent black border pixels, got {}",
            impacted.rgba8_srgb[border_px]
        );
    }
}

#[test]
fn odd_resolution_nv12_and_zero_scale_composite_produce_zero_non_finite_pixels() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("headless gpu"));
    let mut graph = LinearRenderGraph::new(ctx);
    let w = 131u32;
    let h = 75u32;
    let y_plane = vec![180u8; (w * h) as usize];
    let uv_plane = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];
    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: true,
            shutter_angle: 240.0,
            samples: 12,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let out = graph
        .render_nv12_pair(&y_plane, &uv_plane, &y_plane, &uv_plane, &params, true)
        .expect("odd resolution nv12");
    assert_eq!(out.non_finite_linear_pixels, 0);
    let corner = ((h - 1) * w + (w - 1)) as usize * 4;
    assert!(
        out.rgba8_srgb[corner] > 140,
        "odd corner chroma must stay valid"
    );

    let rgba = vec![200u8; (w * h * 4) as usize];
    let zero_scale = vel_gpu::LayerPlacement {
        scale: 0.0,
        ..vel_gpu::LayerPlacement::default()
    };
    graph.begin_layer_stack(w, h);
    graph.set_layer_placement(zero_scale);
    graph.composite_rgba8_layer(&rgba, &rgba, &params, 1.0, LayerBlendMode::Normal);
    let stacked = graph
        .finish_layer_stack_to_rgba8(true)
        .expect("zero scale composite");
    assert_eq!(stacked.non_finite_linear_pixels, 0);
}

#[test]
fn rife_nv12_and_rgba_pack_survive_odd_floor_uv_and_short_buffers() {
    let dir = TempDir::new().expect("temp dir");
    let model_path = dir.path().join("rife_odd_test.onnx");
    fs::write(&model_path, build_minimal_rife_lerp_onnx(64, 64)).expect("write onnx");
    let mut engine = RifeEngine::load_or_fallback(Some(&model_path), 0);

    let (w, h) = (63u32, 63u32);
    let y_a = vec![60u8; (w * h) as usize];
    let y_b = vec![200u8; (w * h) as usize];
    let uv_floor = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];
    let out = engine
        .interpolate_nv12(
            vel_gpu::Nv12InputFrame {
                key: (9, 1),
                y: &y_a,
                uv: &uv_floor,
            },
            vel_gpu::Nv12InputFrame {
                key: (9, 2),
                y: &y_b,
                uv: &uv_floor,
            },
            (w, h),
            0.5,
            1.0,
        )
        .expect("odd floor-uv rife nv12 must not panic");
    assert_eq!(out.len(), (w * h * 4) as usize);

    let short_rgba = vec![140u8; (w * (h - 2) * 4) as usize];
    let out_rgba = engine
        .interpolate_rgba8(&short_rgba, &short_rgba, w, h, 0.5, 0.75)
        .expect("short rgba buffer must not panic");
    assert_eq!(out_rgba.len(), (w * h * 4) as usize);
}

#[test]
fn odd_height_cpu_subframe_accum_nan_cube_lut_and_unsorted_markers_behave_cleanly() {
    let (w, h) = (31u32, 19u32);
    let y = vec![160u8; (w * h) as usize];
    let uv_floor = vec![128u8; ((w.div_ceil(2) * 2) * (h / 2)) as usize];
    let acc = vel_gpu::accumulate_subframes_linear_rgba8(
        &[(&y, &uv_floor), (&y, &uv_floor)],
        &[0.5, f32::NAN],
        w,
        h,
    );
    assert_eq!(acc.len(), (w * h * 4) as usize);
    assert!(acc[((h - 1) * w + (w - 1)) as usize * 4] > 100);
    assert!((vel_gpu::flash_blur_gain(f32::NAN, f32::NAN) - 1.0).abs() < 1e-6);
    assert_eq!(vel_gpu::subframe_blend_ratio(f32::NAN), 0.0);

    let nan_cube = "LUT_3D_SIZE 2\nDOMAIN_MIN NaN 0 0\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\nNaN 1 1\n";
    assert!(
        vel_gpu::CubeLut3D::parse_str(nan_cube).is_err(),
        "NaN triplet in .cube LUT must be rejected"
    );

    let unsorted_markers = vec![
        vel_schema::BeatMarker {
            id: "newer".to_string(),
            time_us: 990_000,
            kind: vel_schema::BeatKind::Drop,
            energy: 1.0,
            source: vel_schema::BeatSource::Manual,
        },
        vel_schema::BeatMarker {
            id: "older".to_string(),
            time_us: 800_000,
            kind: vel_schema::BeatKind::Drop,
            energy: 0.2,
            source: vel_schema::BeatSource::Manual,
        },
    ];
    let node = vel_schema::EffectNode {
        id: "zoom".to_string(),
        enabled: true,
        params: vel_schema::EffectParams::PunchZoom {
            scale: 1.4,
            anchor_x: 0.5,
            anchor_y: 0.5,
            attack_ms: 10,
            release_ms: 200,
        },
        beat_binding: Some(vel_schema::BeatBinding {
            marker_kind: vel_schema::BeatKind::Drop,
            target_param: "scale".to_string(),
            gain: 1.0,
            decay_ms: 200,
        }),
    };
    let st = vel_gpu::evaluate_impact_effects(&[node], &unsorted_markers, 1_000_000);
    assert!(
        st.zoom_scale > 1.3,
        "unsorted markers must pick closer newer marker (energy=1.0), got zoom={}",
        st.zoom_scale
    );
}

#[test]
fn odd_width_even_height_nv12_chroma_and_nan_placement_stay_aligned_and_finite() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("headless gpu"));
    let mut graph = LinearRenderGraph::new(ctx);

    let (w, h) = (33u32, 32u32);
    let y_plane = vec![180u8; (w * h) as usize];
    let uv_floor_w = (w / 2) as usize;
    let uv_floor_h = (h / 2) as usize;
    let mut uv_floor = Vec::with_capacity(uv_floor_w * uv_floor_h * 2);
    for _ in 0..(uv_floor_w * uv_floor_h) {
        uv_floor.push(64);
        uv_floor.push(210);
    }

    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: f32::NAN,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig::default(),
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let out = graph
        .render_nv12_pair(&y_plane, &uv_floor, &y_plane, &uv_floor, &params, true)
        .expect("odd-width even-height nv12 render");
    assert_eq!(out.non_finite_linear_pixels, 0);
    for y in 0..h as usize {
        let right_edge_off = (y * w as usize + (w as usize - 1)) * 4;
        let inner_off = (y * w as usize + (w as usize - 2)) * 4;
        assert!(
            out.rgba8_srgb[right_edge_off].abs_diff(out.rgba8_srgb[inner_off]) <= 2,
            "row {y} right chroma edge skewed: edge={} inner={}",
            out.rgba8_srgb[right_edge_off],
            out.rgba8_srgb[inner_off]
        );
    }

    graph.begin_layer_stack(64, 64);
    graph.set_layer_placement(vel_gpu::LayerPlacement {
        offset: [f32::NAN, f32::INFINITY],
        scale: f32::NAN,
        rotation_rad: f32::NAN,
        crop_min: [f32::NAN, 0.0],
        crop_max: [1.0, f32::NAN],
        gain: f32::NAN,
        smear: f32::NAN,
        smear_y: f32::NAN,
        radial_blur: f32::NAN,
        flash_white: f32::NAN,
        glitch: f32::NAN,
        glitch_seed: f32::NAN,
    });
    graph.composite_nv12_layer(
        (&y_plane, &uv_floor),
        (&y_plane, &uv_floor),
        &params,
        f32::NAN,
        vel_schema::LayerBlendMode::Normal,
    );
    let stacked = graph
        .finish_layer_stack_to_rgba8(true)
        .expect("stacked nan placement");
    assert_eq!(stacked.non_finite_linear_pixels, 0);
}

#[test]
fn fast_translation_optical_flow_interpolates_midway_and_clear_base_works() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("headless gpu"));
    let mut graph = LinearRenderGraph::new(ctx);

    let (w, h) = (128u32, 96u32);
    let make_edge = |cx: i32| -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let d = ((x - cx) as f32 / 6.0).clamp(-1.0, 1.0);
                let l = (128.0 + 100.0 * d).clamp(0.0, 255.0) as u8;
                let off = ((y as u32 * w + x as u32) * 4) as usize;
                buf[off] = l;
                buf[off + 1] = l;
                buf[off + 2] = l;
                buf[off + 3] = 255;
            }
        }
        buf
    };

    let frame_a = make_edge(40);
    let frame_b = make_edge(56);
    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: true,
            shutter_angle: 180.0,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let out = graph
        .render_rgba8_pair(&frame_a, &frame_b, &params, true)
        .expect("fast translation flow render");
    assert_eq!(out.non_finite_linear_pixels, 0);

    let row = (h / 2) as usize;
    let mut transition_x = 0usize;
    let mut best_grad = 0i32;
    for x in 30..70 {
        let l0 = i32::from(out.rgba8_srgb[(row * w as usize + x) * 4]);
        let l1 = i32::from(out.rgba8_srgb[(row * w as usize + x + 1) * 4]);
        let g = (l1 - l0).abs();
        if g > best_grad {
            best_grad = g;
            transition_x = x;
        }
    }
    assert!(
        (43..=53).contains(&transition_x),
        "expected interpolated edge near x=48, got x={transition_x}"
    );
}

#[test]
fn subframe_render_never_poisons_pair_flow_cache_and_nan_impact_stays_finite() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("headless gpu"));
    let mut graph = LinearRenderGraph::new(ctx);
    let (w, h) = (64u32, 64u32);
    let dark_y = vec![30u8; (w * h) as usize];
    let bright_y = vec![220u8; (w * h) as usize];
    let neutral_uv = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];

    let nan_effects = vec![
        EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::PunchZoom {
                scale: f32::NAN,
                anchor_x: f32::INFINITY,
                anchor_y: f32::NEG_INFINITY,
                attack_ms: 0,
                release_ms: 0,
            },
            beat_binding: None,
        },
        EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::DampedCameraShake {
                amplitude_px: f32::NAN,
                frequency_hz: f32::NAN,
                damping: f32::NAN,
                rotation_deg: f32::INFINITY,
                mirror_edges: true,
            },
            beat_binding: None,
        },
        EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::KillFlashPulse {
                exposure_ev: f32::NAN,
                contrast: f32::INFINITY,
                desaturate: f32::NAN,
                attack_ms: 10,
                release_ms: 100,
            },
            beat_binding: None,
        },
    ];
    let evaluated = evaluate_impact_effects(&nan_effects, &[], 500_000);
    assert!(evaluated.zoom_scale.is_finite());
    assert!(evaluated.shake_x_px.is_finite());
    assert!(evaluated.flash_exposure_gain.is_finite());

    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: true,
            shutter_angle: 180.0,
            samples: 8,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState {
            zoom_scale: f32::NAN,
            shake_x_px: f32::INFINITY,
            glow_enabled: true,
            glow_intensity: f32::NAN,
            ..vel_gpu::EvaluatedImpactState::default()
        },
    };
    graph.set_source_pair_hint(Some((100, 101)));
    let subframes = [
        vel_gpu::SubframeNv12 {
            y_plane: &dark_y,
            uv_plane: &neutral_uv,
            weight: 0.5,
        },
        vel_gpu::SubframeNv12 {
            y_plane: &bright_y,
            uv_plane: &neutral_uv,
            weight: 0.5,
        },
    ];
    let sub_out = graph
        .render_nv12_subframes(&subframes, Some((&bright_y, &neutral_uv)), &params, true)
        .expect("subframe render with nan impact");
    assert_eq!(sub_out.non_finite_linear_pixels, 0);

    let pair_out = graph
        .render_nv12_pair(
            &bright_y,
            &neutral_uv,
            &bright_y,
            &neutral_uv,
            &params,
            true,
        )
        .expect("pair render after subframe");
    assert_eq!(pair_out.non_finite_linear_pixels, 0);
    assert!(
        pair_out.rgba8_srgb[(32 * 64 + 32) * 4] > 200,
        "pair render after subframe must use bright pair frames cleanly"
    );
}

#[test]
fn wgsl_static_rsmb_center_rgb_split_zero_feather_and_zero_subframe_weights_produce_zero_nan() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let w = 64u32;
    let h = 64u32;
    let mut y_a = vec![100u8; (w * h) as usize];
    let mut y_b = vec![100u8; (w * h) as usize];
    let uv = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];
    for y in 16..32 {
        for x in 10..22 {
            y_a[(y * w + x) as usize] = 230;
            y_b[(y * w + x + 6) as usize] = 230;
        }
    }

    let mut blur = MotionBlurConfig {
        enabled: true,
        shutter_angle: 300.0,
        blur_amount: 1.5,
        samples: 16,
        ..MotionBlurConfig::default()
    };
    blur.hud_protection.enabled = true;
    blur.hud_protection.static_threshold = 0.0;
    blur.hud_protection.preset_zones = vel_schema::GameProfile::Valorant.hud_protection_zones();

    let params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: blur,
        impact: vel_gpu::EvaluatedImpactState {
            rgb_amount_px: 8.0,
            rgb_falloff: 1.5,
            glow_enabled: true,
            glow_intensity: 0.8,
            ..vel_gpu::EvaluatedImpactState::default()
        },
    };
    let out = graph
        .render_nv12_pair(&y_a, &uv, &y_b, &uv, &params, true)
        .expect("static rsmb + center rgb split + zero feather render");
    assert_eq!(out.non_finite_linear_pixels, 0);

    let zero_subframes = [vel_gpu::SubframeNv12 {
        y_plane: &y_a,
        uv_plane: &uv,
        weight: 0.0,
    }];
    let zero_out = graph
        .render_nv12_subframes(&zero_subframes, None, &params, true)
        .expect("zero weight subframe render");
    assert_eq!(zero_out.non_finite_linear_pixels, 0);
}

#[test]
fn blend_only_frame_does_not_poison_pair_flow_cache_or_depth_hud_protection() {
    let ctx = std::sync::Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let mut graph = LinearRenderGraph::new(ctx);
    let (w, h) = (64u32, 64u32);
    let mut frame_a = vec![40u8; (w * h * 4) as usize];
    let mut frame_b = vec![40u8; (w * h * 4) as usize];
    for y in 20..44 {
        for x in 12..24 {
            let idx_a = ((y * w + x) * 4) as usize;
            frame_a[idx_a..idx_a + 4].copy_from_slice(&[240, 240, 240, 255]);
            let idx_b = ((y * w + x + 12) * 4) as usize;
            frame_b[idx_b..idx_b + 4].copy_from_slice(&[240, 240, 240, 255]);
        }
    }

    graph.set_source_pair_hint(Some((77, 78)));
    graph.set_blend_only_interp(true);
    let blend_params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState {
            depth_fx_enabled: true,
            depth_protect_hud: true,
            depth_scan_progress: 0.5,
            depth_scan_intensity: 0.5,
            ..vel_gpu::EvaluatedImpactState::default()
        },
    };
    let blended = graph
        .render_rgba8_pair(&frame_a, &frame_b, &blend_params, true)
        .expect("blend only render");
    assert_eq!(blended.non_finite_linear_pixels, 0);

    graph.set_blend_only_interp(false);
    let flow_params = FrameRenderParams {
        width: w,
        height: h,
        phase: 0.5,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: vel_gpu::EvaluatedImpactState::default(),
    };
    let flowed = graph
        .render_rgba8_pair(&frame_a, &frame_b, &flow_params, true)
        .expect("flow render after blend only");
    assert_eq!(flowed.non_finite_linear_pixels, 0);

    let mut fresh = LinearRenderGraph::new(std::sync::Arc::new(
        GpuContext::new_headless_blocking().expect("fresh gpu context"),
    ));
    fresh.set_source_pair_hint(Some((77, 78)));
    let expected = fresh
        .render_rgba8_pair(&frame_a, &frame_b, &flow_params, true)
        .expect("fresh flow render");
    assert_eq!(flowed.rgba8_srgb, expected.rgba8_srgb);
}
