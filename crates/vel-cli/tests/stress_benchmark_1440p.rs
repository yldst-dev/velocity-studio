use std::sync::Arc;
use std::time::Instant;

use vel_gpu::{
    CubeLut3D, EvaluatedImpactState, FrameRenderParams, GpuContext, LinearRenderGraph, RifeEngine,
};
use vel_media::{
    HardwareEncoderRegistry, StreamingVideoExporter, compute_frame_cache_budget, probe_video_file,
};
use vel_schema::{ExportCodec, ExportQualityPreset, MotionBlurConfig, Rational, VelocityEngine};

fn build_1440p_frame(width: u32, height: u32, offset_x: u32) -> Vec<u8> {
    let mut buf = vec![24u8; (width * height * 4) as usize];
    for px in buf.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    let rect_x0 = (220 + offset_x).min(width.saturating_sub(240));
    let rect_x1 = (rect_x0 + 220).min(width);
    for y in 420..760.min(height) {
        for x in rect_x0..rect_x1 {
            let idx = ((y * width + x) * 4) as usize;
            buf[idx] = 220;
            buf[idx + 1] = 160;
            buf[idx + 2] = 60;
            buf[idx + 3] = 255;
        }
    }
    buf
}

#[test]
fn stress_benchmark_1440p_120fps_streaming_pipeline_and_rife_coreml() {
    let width = 2560u32;
    let height = 1440u32;
    let fps = Rational::FPS_120;

    let budget = compute_frame_cache_budget(width, height);
    assert!(budget.frame_cache_budget_bytes > 0);
    assert!(budget.max_cached_rgba16f_frames <= 48);

    let ctx = Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let is_software_gpu = format!("{:?}", ctx.adapter_meta.device_type) == "Cpu";
    let total_frames = if is_software_gpu { 8u64 } else { 36u64 };
    let mut graph = LinearRenderGraph::new(ctx);
    let identity_lut = CubeLut3D::identity(17);
    graph.set_cube_lut(Some(&identity_lut), 0.85);

    let registry = HardwareEncoderRegistry::probe();
    let dir_path =
        std::env::temp_dir().join(format!("vel_stress_1440p_{}", vel_schema::new_entity_id()));
    std::fs::create_dir_all(&dir_path).expect("create temp dir");
    let out_mp4 = dir_path.join("stress_1440p_120fps.mp4");

    let mut exporter = StreamingVideoExporter::open(
        &out_mp4,
        vel_media::VideoExportSpec {
            width,
            height,
            fps,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: Some(8),
        },
        None,
        &registry,
    )
    .expect("open streaming exporter");

    let blur = MotionBlurConfig {
        samples: 16,
        ..MotionBlurConfig::default()
    };

    let started = Instant::now();
    let mut prev_frame = build_1440p_frame(width, height, 0);
    for f in 0..total_frames {
        let next_frame = build_1440p_frame(width, height, ((f + 1) * 18) as u32);
        let params = FrameRenderParams {
            width,
            height,
            phase: 0.5,
            is_scene_cut: f == total_frames / 2,
            motion_blur: blur.clone(),
            impact: EvaluatedImpactState::default(),
        };
        let rendered = graph
            .render_rgba8_pair(&prev_frame, &next_frame, &params, false)
            .expect("render 1440p frame");
        exporter
            .push_frame_rgba8(&rendered.rgba8_srgb)
            .expect("stream frame to encoder");
        prev_frame = next_frame;
    }
    let stats = exporter.finish().expect("finish 1440p export");
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let per_frame_ms = elapsed_ms / total_frames as f64;

    assert_eq!(stats.encoded_frames, total_frames);
    assert!(stats.output_bytes > 10_000);

    let probed = probe_video_file(&out_mp4).expect("probe 1440p export");
    assert_eq!(probed.width, width);
    assert_eq!(probed.height, height);

    let bundled = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/vel-gpui/resources/models/rife_v4.onnx");
    let mut rife_ms = None;
    let mut rife_steady_ms = None;
    let mut rife_half_1080_ms = None;
    if bundled.is_file() {
        let mut rife = RifeEngine::load_or_fallback(Some(&bundled), 0);
        if rife.active_engine() == VelocityEngine::RifeV4 {
            let fa = build_1440p_frame(width, height, 100);
            let fb = build_1440p_frame(width, height, 130);
            let r_start = Instant::now();
            let mid = rife
                .interpolate_rgba8(&fa, &fb, width, height, 0.5, 0.5)
                .expect("rife 1440p 0.5x scale inference");
            assert_eq!(mid.len(), (width * height * 4) as usize);
            rife_ms = Some(r_start.elapsed().as_secs_f64() * 1000.0);

            let y_a = vec![80u8; (1920 * 1080) as usize];
            let uv_a = vec![128u8; (960 * 540 * 2) as usize];
            let y_b = vec![140u8; (1920 * 1080) as usize];
            let uv_b = vec![128u8; (960 * 540 * 2) as usize];
            let fa = vel_gpu::Nv12InputFrame {
                key: (1, 0),
                y: &y_a,
                uv: &uv_a,
            };
            let fb = vel_gpu::Nv12InputFrame {
                key: (1, 1),
                y: &y_b,
                uv: &uv_b,
            };
            let _ = rife.interpolate_nv12(
                vel_gpu::Nv12InputFrame {
                    key: fa.key,
                    y: fa.y,
                    uv: fa.uv,
                },
                vel_gpu::Nv12InputFrame {
                    key: fb.key,
                    y: fb.y,
                    uv: fb.uv,
                },
                (1920, 1080),
                0.25,
                0.75,
            );
            let phases: &[f32] = if is_software_gpu {
                &[0.4]
            } else {
                &[0.4, 0.6, 0.8]
            };
            let s75 = Instant::now();
            for &p in phases {
                let _ = rife.interpolate_nv12(
                    vel_gpu::Nv12InputFrame {
                        key: fa.key,
                        y: fa.y,
                        uv: fa.uv,
                    },
                    vel_gpu::Nv12InputFrame {
                        key: fb.key,
                        y: fb.y,
                        uv: fb.uv,
                    },
                    (1920, 1080),
                    p,
                    0.75,
                );
            }
            rife_steady_ms = Some(s75.elapsed().as_secs_f64() * 1000.0 / phases.len() as f64);

            let _ = rife.interpolate_nv12(
                vel_gpu::Nv12InputFrame {
                    key: fa.key,
                    y: fa.y,
                    uv: fa.uv,
                },
                vel_gpu::Nv12InputFrame {
                    key: fb.key,
                    y: fb.y,
                    uv: fb.uv,
                },
                (1920, 1080),
                0.25,
                0.5,
            );
            let s50 = Instant::now();
            for &p in phases {
                let _ = rife.interpolate_nv12(
                    vel_gpu::Nv12InputFrame {
                        key: fa.key,
                        y: fa.y,
                        uv: fa.uv,
                    },
                    vel_gpu::Nv12InputFrame {
                        key: fb.key,
                        y: fb.y,
                        uv: fb.uv,
                    },
                    (1920, 1080),
                    p,
                    0.5,
                );
            }
            rife_half_1080_ms = Some(s50.elapsed().as_secs_f64() * 1000.0 / phases.len() as f64);
        }
    }

    println!(
        "STRESS_1440P_120FPS: frames={total_frames} total_ms={elapsed_ms:.1} avg_frame_ms={per_frame_ms:.2} encoder={} bytes={} cache_budget_mb={} max_slots={} rife_1440p_ms={:?} rife_1080_s75_ms={:?} rife_1080_s50_ms={:?}",
        stats.encoder_name,
        stats.output_bytes,
        budget.frame_cache_budget_bytes / (1024 * 1024),
        budget.max_cached_rgba16f_frames,
        rife_ms,
        rife_steady_ms,
        rife_half_1080_ms,
    );
    let _ = std::fs::remove_dir_all(&dir_path);
}
