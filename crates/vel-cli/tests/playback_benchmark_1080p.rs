use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use vel_gpu::{EvaluatedImpactState, FrameRenderParams, GpuContext, LinearRenderGraph};
use vel_media::{HardwareEncoderRegistry, StreamingVideoDecoder, export_rgba8_video_with_audio};
use vel_schema::{ExportCodec, ExportQualityPreset, MotionBlurConfig, Rational};

fn build_synthetic_1080p_mp4() -> PathBuf {
    let tmp = std::env::temp_dir().join(format!(
        "vel_bench_1080p_{}.mp4",
        vel_schema::new_entity_id()
    ));
    let registry = HardwareEncoderRegistry::probe();
    let seq = vel_cli::generate_synthetic_120fps_sequence(1920, 1080, 40, 20);
    export_rgba8_video_with_audio(
        &tmp,
        vel_media::VideoExportSpec {
            width: 1920,
            height: 1080,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: None,
        },
        &seq.frames,
        None,
        &registry,
    )
    .expect("encode synthetic 1080p mp4");
    tmp
}

#[test]
fn playback_1080p_60fps_decode_and_gpu_budget_benchmark() {
    let real_pubg = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-media/pero_aixleft_74_solo_squads_33_kills_27H1TcyMj8Q.mp4");
    let (video_path, cleanup) = if real_pubg.is_file() {
        (real_pubg, false)
    } else {
        (build_synthetic_1080p_mp4(), true)
    };

    let t_open = Instant::now();
    let mut decoder = StreamingVideoDecoder::open(&video_path).expect("open decoder");
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    let sample_frames = 60u64.min(decoder.total_frames.saturating_sub(2));
    let start_frame = if decoder.total_frames > 1200 { 600 } else { 0 };
    let _ = decoder
        .decode_nv12_arc_at(start_frame)
        .expect("warmup decode");

    let mut decode_times_ms = Vec::with_capacity(sample_frames as usize);
    let mut frames = Vec::with_capacity(sample_frames as usize);
    for i in 1..=sample_frames {
        let t0 = Instant::now();
        let f = decoder
            .decode_nv12_arc_at(start_frame + i)
            .expect("decode sequential frame");
        decode_times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        frames.push(f);
    }
    decode_times_ms.sort_by(|a, b| a.total_cmp(b));
    let dec_avg = decode_times_ms.iter().sum::<f64>() / decode_times_ms.len() as f64;
    let dec_p95 = decode_times_ms
        [((decode_times_ms.len() as f64 * 0.95) as usize).min(decode_times_ms.len() - 1)];
    let dec_max = *decode_times_ms.last().unwrap_or(&0.0);

    let ctx = Arc::new(GpuContext::new_headless_blocking().expect("gpu context"));
    let device_type = format!("{:?}", ctx.adapter_meta.device_type);
    let is_software_gpu = device_type == "Cpu";
    let mut graph = LinearRenderGraph::new(Arc::clone(&ctx));

    let bench_gpu = |graph: &mut LinearRenderGraph,
                     label: &str,
                     blur: MotionBlurConfig,
                     impact: EvaluatedImpactState|
     -> (f64, f64) {
        let target_frames = if is_software_gpu { 4 } else { 24 };
        let count = target_frames.min(frames.len().saturating_sub(1));
        let mut times = Vec::with_capacity(count);
        for i in 0..count {
            let fa = &frames[i];
            let fb = &frames[i + 1];
            let params = FrameRenderParams {
                width: fa.width,
                height: fa.height,
                phase: 0.0,
                is_scene_cut: false,
                motion_blur: blur.clone(),
                impact,
            };
            let t0 = Instant::now();
            graph.render_nv12_pair_to_view(
                &fa.y_plane,
                &fa.uv_plane,
                &fb.y_plane,
                &fb.uv_plane,
                &params,
            );
            ctx.wait_idle();
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|a, b| a.total_cmp(b));
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        let p95 = times[((times.len() as f64 * 0.95) as usize).min(times.len() - 1)];
        println!("GPU_1080P[{label}]: avg={avg:.2}ms p95={p95:.2}ms");
        (avg, p95)
    };

    let blur_off = MotionBlurConfig {
        enabled: false,
        ..MotionBlurConfig::default()
    };
    let blur_12 = MotionBlurConfig {
        enabled: true,
        shutter_angle: 180.0,
        blur_amount: 1.0,
        samples: 12,
        ..MotionBlurConfig::default()
    };
    let glow_on = EvaluatedImpactState {
        glow_enabled: true,
        glow_intensity: 0.65,
        glow_radius: 2.2,
        glow_iterations: 2,
        ..EvaluatedImpactState::default()
    };

    let (off_avg, _) = bench_gpu(
        &mut graph,
        "passthrough",
        blur_off,
        EvaluatedImpactState::default(),
    );
    graph.set_fast_preview(false);
    let (blur12_full_avg, _) = bench_gpu(
        &mut graph,
        "blur12_hud_full",
        blur_12.clone(),
        EvaluatedImpactState::default(),
    );
    graph.set_fast_preview(true);
    let (blur12_live_avg, _) = bench_gpu(
        &mut graph,
        "blur12_hud_live",
        blur_12.clone(),
        EvaluatedImpactState::default(),
    );
    let (blur12_glow_live_avg, _) = bench_gpu(&mut graph, "blur12_hud_glow_live", blur_12, glow_on);

    println!(
        "PLAYBACK_1080P_BENCH: hw_decode={} open={open_ms:.1}ms dec_avg={dec_avg:.2}ms dec_p95={dec_p95:.2}ms dec_max={dec_max:.2}ms gpu_off={off_avg:.2}ms gpu_full={blur12_full_avg:.2}ms gpu_live={blur12_live_avg:.2}ms gpu_live_glow={blur12_glow_live_avg:.2}ms",
        decoder.using_hardware_decode
    );

    if cleanup {
        let _ = std::fs::remove_file(&video_path);
    }

    let is_ci = std::env::var_os("CI").is_some();
    let (pass_limit, live_limit) = if is_software_gpu {
        (3_000.0, 6_000.0)
    } else if is_ci || device_type == "VirtualGpu" {
        (32.0, 64.0)
    } else {
        (16.0, 16.0)
    };

    assert!(
        off_avg < pass_limit,
        "1080p passthrough exceeded {pass_limit:.1}ms ({device_type}): {off_avg:.2}ms"
    );
    assert!(
        blur12_glow_live_avg < live_limit,
        "1080p live playback with blur+hud+glow exceeded {live_limit:.1}ms ({device_type}): {blur12_glow_live_avg:.2}ms"
    );
}
