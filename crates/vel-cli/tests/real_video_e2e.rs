use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use vel_audio::{
    WaveformCache, analyze_audio_beats, decode_audio_file, mix_timeline_window, to_stereo_48k,
};
use vel_gpu::{
    FrameRenderParams, GpuContext, LinearRenderGraph, RifeEngine, VelocityTimeLut,
    evaluate_impact_effects, is_hard_scene_cut,
};
use vel_media::{
    HardwareEncoderRegistry, StreamingVideoDecoder, export_rgba8_video_with_audio,
    extract_audio_pcm_48k_stereo, probe_video_file, scan_packet_index,
    transcode_cfr_short_gop_proxy,
};
use vel_project::{FramePtsRecord, ProjectBundle, put_render_cache_file, resolve_asset_path};
use vel_schema::{
    AssetStorageMode, BeatBinding, BeatKind, Clip, EffectNode, EffectParams, ExportCodec,
    ExportQualityPreset, HudProtectionConfig, MediaKind, MotionBlurConfig, MotionVectorSource,
    NormalizedRect, ProjectOp, ProjectTransaction, ProxyStatus, Rational, Track, TrackKind,
    VelocityConfig, VelocityEngine, VelocityKeyframe,
};

fn nv12_to_rgba8(y_plane: &[u8], uv_plane: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![255u8; w * h * 4];
    for y in 0..h {
        let uv_row = (y / 2) * w;
        for x in 0..w {
            let y_val = f32::from(y_plane[y * w + x]);
            let uv_idx = uv_row + (x & !1);
            let cb = f32::from(uv_plane[uv_idx]) - 128.0;
            let cr = f32::from(uv_plane[uv_idx + 1]) - 128.0;
            let c = (y_val - 16.0).max(0.0) * 1.164_383_6;
            let r = (c + 1.792_741 * cr).clamp(0.0, 255.0) as u8;
            let g = (c - 0.213_249 * cb - 0.532_909 * cr).clamp(0.0, 255.0) as u8;
            let b = (c + 2.112_402 * cb).clamp(0.0, 255.0) as u8;
            let dst = (y * w + x) * 4;
            out[dst] = r;
            out[dst + 1] = g;
            out[dst + 2] = b;
        }
    }
    out
}

fn compute_nv12_sad(a: &[u8], b: &[u8], width: u32, height: u32) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let stride = ((width * height) / 4096).max(1) as usize;
    let mut sum = 0u64;
    let mut count = 0u64;
    for i in (0..a.len()).step_by(stride) {
        sum += u64::from(a[i].abs_diff(b[i]));
        count += 1;
    }
    (sum as f32) / ((count.max(1) as f32) * 255.0)
}

fn build_synthetic_wav(path: &Path, bpm: f32, dur_secs: f32) {
    let sr = 48_000u32;
    let total = (sr as f32 * dur_secs) as usize;
    let beat_period = 60.0 / bpm;
    let mut data = Vec::with_capacity(total * 4);
    for i in 0..total {
        let t = i as f32 / sr as f32;
        let local = t % beat_period;
        let kick = (2.0 * std::f32::consts::PI * 62.0 * local).sin() * (-18.0 * local).exp() * 0.78;
        let s16 = (kick.clamp(-0.98, 0.98) * 32_767.0) as i16;
        data.extend_from_slice(&s16.to_le_bytes());
        data.extend_from_slice(&s16.to_le_bytes());
    }
    let data_len = data.len() as u32;
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&sr.to_le_bytes());
    wav.extend_from_slice(&(sr * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(path, wav).expect("write synthetic wav");
}

#[test]
fn real_video_ingest_rife_rsmb_audio_and_hardware_export_e2e() {
    let custom_media_dir = std::env::var_os("VEL_E2E_MEDIA_DIR").map(PathBuf::from);
    let custom_out_dir = std::env::var_os("VEL_E2E_OUT_DIR").map(PathBuf::from);
    let registry = HardwareEncoderRegistry::probe();

    let (work_dir, cfr_src, vfr_src_opt, bgm_src, cleanup_dir) =
        if let (Some(media_dir), Some(out_dir)) = (custom_media_dir, custom_out_dir) {
            std::fs::create_dir_all(&out_dir).expect("create e2e out dir");
            let cfr = media_dir.join("frag_cfr_60fps.mp4");
            let vfr = media_dir.join("obs_vfr_clip.mp4");
            let bgm = media_dir.join("bgm_140bpm.wav");
            assert!(cfr.is_file(), "missing {}", cfr.display());
            assert!(bgm.is_file(), "missing {}", bgm.display());
            (out_dir, cfr, vfr.is_file().then_some(vfr), bgm, false)
        } else {
            let tmp = std::env::temp_dir().join(format!(
                "vel_real_video_e2e_{}",
                vel_schema::new_entity_id()
            ));
            std::fs::create_dir_all(&tmp).expect("create temp e2e dir");
            let seq = vel_cli::generate_synthetic_120fps_sequence(320, 180, 30, 15);
            let cfr = tmp.join("frag_cfr_60fps.mp4");
            let bgm = tmp.join("bgm_140bpm.wav");
            build_synthetic_wav(&bgm, 140.0, 2.0);
            let decoded_bgm = decode_audio_file(&bgm).expect("decode synthetic bgm");
            let pcm = to_stereo_48k(&decoded_bgm).expect("stereo 48k");
            export_rgba8_video_with_audio(
                &cfr,
                vel_media::VideoExportSpec {
                    width: seq.width,
                    height: seq.height,
                    fps: Rational::FPS_60,
                    codec: ExportCodec::H264,
                    quality: ExportQualityPreset::Balanced,
                    gop_size: None,
                },
                &seq.frames,
                Some(&pcm[..(48_000 * 2 / 2)]),
                &registry,
            )
            .expect("encode synthetic source mp4");
            (tmp, cfr, None, bgm, true)
        };

    let bundle_root = work_dir.join("E2E_RealVideo.vproj");
    if bundle_root.exists() {
        std::fs::remove_dir_all(&bundle_root).expect("clean prior bundle");
    }

    let cfr_probe = probe_video_file(&cfr_src).expect("probe cfr video");
    assert!(cfr_probe.width >= 320 && cfr_probe.height >= 180);
    assert!(cfr_probe.duration_us >= 400_000);

    let mut bundle = ProjectBundle::create(
        &bundle_root,
        "E2E_RealVideo",
        cfr_probe.width,
        cfr_probe.height,
        Rational::FPS_60,
    )
    .expect("create vproj bundle");

    let cfr_outcome = bundle
        .ingest_file(
            &cfr_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: cfr_probe.duration_us,
                width: Some(cfr_probe.width),
                height: Some(cfr_probe.height),
                fps: Some(cfr_probe.avg_fps),
                is_vfr: cfr_probe.is_vfr,
            },
        )
        .expect("ingest cfr video");
    let cfr_asset_id = cfr_outcome.asset.id.clone();
    let cfr_stored_path = resolve_asset_path(&bundle.paths, &cfr_outcome.asset);

    let thumb_path = bundle
        .paths
        .thumbnails_dir()
        .join(format!("{cfr_asset_id}.webp"));
    let thumb_meta =
        vel_media::generate_video_filmstrip_webp(&cfr_stored_path, &thumb_path, 160, 90, 6)
            .expect("generate real webp filmstrip");
    assert_eq!(thumb_meta.frame_count, 6);
    let thumb_bytes = std::fs::read(&thumb_path).expect("read webp filmstrip");
    assert_eq!(&thumb_bytes[..4], b"RIFF");
    assert_eq!(&thumb_bytes[8..12], b"WEBP");

    if let Ok(packets) = scan_packet_index(&cfr_stored_path) {
        let records: Vec<FramePtsRecord> = packets
            .into_iter()
            .map(|p| FramePtsRecord {
                asset_id: cfr_asset_id.clone(),
                frame_index: p.frame_index,
                pts_us: p.pts_us,
                byte_offset: p.byte_offset,
                is_keyframe: p.is_keyframe,
            })
            .collect();
        bundle
            .db
            .insert_frame_pts_batch(&records)
            .expect("store pts index");
    }

    if let Some(vfr_src) = &vfr_src_opt {
        let vfr_probe = probe_video_file(vfr_src).expect("probe vfr video");
        assert!(
            vfr_probe.is_vfr,
            "expected obs_vfr_clip.mp4 to be detected as VFR"
        );
        let mut vfr_outcome = bundle
            .ingest_file(
                vfr_src,
                vel_project::MediaIngestMeta {
                    kind: MediaKind::Video,
                    storage_mode: AssetStorageMode::CopyToBundle,
                    duration_us: vfr_probe.duration_us,
                    width: Some(vfr_probe.width),
                    height: Some(vfr_probe.height),
                    fps: Some(vfr_probe.avg_fps),
                    is_vfr: vfr_probe.is_vfr,
                },
            )
            .expect("ingest vfr video");
        let proxy_path = bundle
            .paths
            .proxy_media_dir()
            .join(format!("{}.mp4", vfr_outcome.asset.id));
        transcode_cfr_short_gop_proxy(vfr_src, &proxy_path, Rational::FPS_60, None, &registry)
            .expect("transcode short-gop cfr proxy");
        let proxy_probe = probe_video_file(&proxy_path).expect("probe proxy video");
        assert!(!proxy_probe.is_vfr, "proxy must be CFR");
        vfr_outcome.asset.proxy_rel_path =
            Some(format!("Proxy Media/{}.mp4", vfr_outcome.asset.id));
        vfr_outcome.asset.proxy_status = ProxyStatus::Ready;
        Arc::make_mut(&mut bundle.project)
            .assets
            .insert(vfr_outcome.asset.id.clone(), vfr_outcome.asset.clone());
    }

    let bgm_decoded = decode_audio_file(&bgm_src).expect("decode bgm wav");
    let bgm_pcm = to_stereo_48k(&bgm_decoded).expect("resample bgm 48k");
    let bgm_outcome = bundle
        .ingest_file(
            &bgm_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: bgm_decoded.duration_us,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .expect("ingest bgm wav");
    let bgm_asset_id = bgm_outcome.asset.id.clone();

    let bgm_mono = bgm_decoded.to_mono();
    let beat_track = analyze_audio_beats(
        &bgm_mono,
        bgm_decoded.sample_rate,
        Some(bgm_asset_id.clone()),
    );
    assert!(
        (beat_track.bpm - 140.0).abs() <= 2.0,
        "expected ~140 BPM, got {}",
        beat_track.bpm
    );
    assert!(beat_track.markers.len() >= 3, "expected beat markers");

    let wf = WaveformCache::build(&bgm_mono, bgm_decoded.sample_rate, bgm_decoded.duration_us);
    let wf_file = bundle
        .paths
        .waveforms_dir()
        .join(format!("{bgm_asset_id}.wf"));
    wf.write_to_file(&wf_file).expect("write waveform file");
    let wf_bytes = std::fs::read(&wf_file).expect("read waveform bytes");
    put_render_cache_file(
        &bundle.paths,
        &bundle.db,
        &format!("wf_{bgm_asset_id}"),
        "waveforms",
        &format!("{bgm_asset_id}.wf"),
        &wf_bytes,
        None,
    )
    .expect("cache waveform");
    if let Some(asset) = Arc::make_mut(&mut bundle.project)
        .assets
        .get_mut(&bgm_asset_id)
    {
        asset.waveform_rel_path = Some(format!("Render Cache/waveforms/{bgm_asset_id}.wf"));
    }

    let clip_dur_us = cfr_probe.duration_us.min(2_500_000);
    let clip_id = "clip_frag_e2e".to_string();
    let video_clip = Clip {
        id: clip_id.clone(),
        asset_id: Some(cfr_asset_id.clone()),
        name: "frag_cfr_60fps".to_string(),
        timeline_start_us: 0,
        duration_us: clip_dur_us,
        source_in_us: 0,
        velocity: VelocityConfig {
            scene_cut_safe: true,
            enabled: true,
            engine: VelocityEngine::RifeV4,
            scene_change_threshold: 0.25,
            uhd_internal_scale: 0.75,
            preserve_audio_pitch: true,
            keyframes: vec![
                VelocityKeyframe {
                    id: "kf_0".to_string(),
                    local_time_us: 0,
                    speed: 1.6,
                    handle_in: [0.35, 0.0],
                    handle_out: [0.35, 0.0],
                },
                VelocityKeyframe {
                    id: "kf_1".to_string(),
                    local_time_us: clip_dur_us / 2,
                    speed: 0.35,
                    handle_in: [0.35, 0.0],
                    handle_out: [0.35, 0.0],
                },
                VelocityKeyframe {
                    id: "kf_2".to_string(),
                    local_time_us: clip_dur_us,
                    speed: 1.8,
                    handle_in: [0.35, 0.0],
                    handle_out: [0.35, 0.0],
                },
            ],
        },
        motion_blur: MotionBlurConfig {
            couple_to_speed: false,
            enabled: true,
            shutter_angle: 300.0,
            blur_amount: 1.25,
            samples: 16,
            sensitivity: 0.85,
            vector_source: MotionVectorSource::WgslOpticalFlow,
            hud_protection: HudProtectionConfig {
                enabled: true,
                static_threshold: 0.025,
                preset_zones: vec![
                    NormalizedRect::center_crosshair_preset(),
                    NormalizedRect::top_right_killfeed_preset(),
                ],
            },
        },
        effects: vec![
            EffectNode {
                id: "fx_shake".to_string(),
                enabled: true,
                params: EffectParams::DampedCameraShake {
                    amplitude_px: 12.0,
                    frequency_hz: 18.0,
                    damping: 8.0,
                    rotation_deg: 1.2,
                    mirror_edges: true,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "amplitude_px".to_string(),
                    marker_kind: BeatKind::Kick,
                    gain: 1.0,
                    decay_ms: 220,
                }),
            },
            EffectNode {
                id: "fx_zoom".to_string(),
                enabled: true,
                params: EffectParams::PunchZoom {
                    scale: 1.08,
                    anchor_x: 0.5,
                    anchor_y: 0.5,
                    attack_ms: 35,
                    release_ms: 180,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "scale".to_string(),
                    marker_kind: BeatKind::Kick,
                    gain: 1.0,
                    decay_ms: 200,
                }),
            },
        ],
        volume_db: -6.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    };

    let audio_clip = Clip {
        id: "clip_bgm_e2e".to_string(),
        asset_id: Some(bgm_asset_id.clone()),
        name: "bgm_140bpm.wav".to_string(),
        timeline_start_us: 0,
        duration_us: clip_dur_us,
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    };

    let v1_id = bundle
        .project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Video)
        .map(|t| t.id.clone())
        .unwrap_or_else(|| "v1".to_string());
    let a1_id = bundle
        .project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Audio)
        .map(|t| t.id.clone())
        .unwrap_or_else(|| "a1".to_string());

    let mut ops = vec![
        ProjectOp::SetAudioBeatTrack {
            audio_sync: beat_track.clone(),
        },
        ProjectOp::UpsertClip {
            track_id: v1_id,
            clip: video_clip.clone(),
        },
        ProjectOp::UpsertClip {
            track_id: a1_id,
            clip: audio_clip,
        },
    ];
    if !bundle
        .project
        .tracks
        .iter()
        .any(|t| t.kind == TrackKind::FxAdjustment)
    {
        ops.insert(
            0,
            ProjectOp::AddTrack {
                track: Track {
                    solo: false,
                    id: "fx1".to_string(),
                    name: "FX1".to_string(),
                    kind: TrackKind::FxAdjustment,
                    muted: false,
                    audio_muted: false,
                    volume_db: 0.0,
                    locked: false,
                    clips: Vec::new(),
                },
            },
        );
    }

    bundle
        .commit_transaction(ProjectTransaction {
            seq: bundle.project.last_seq + 1,
            label: "Assemble Real Video E2E Timeline".to_string(),
            operations: ops,
        })
        .expect("commit timeline transaction");

    let bundled_model = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/vel-gpui/resources/models/rife_v4.onnx");
    let ctx = Arc::new(GpuContext::new_headless_blocking().expect("headless gpu context"));
    let mut graph = LinearRenderGraph::new(Arc::clone(&ctx));
    let mut rife = RifeEngine::load_or_fallback(
        bundled_model.is_file().then_some(bundled_model.as_path()),
        ctx.adapter_meta.adapter_index,
    );
    if bundled_model.is_file() {
        assert_eq!(rife.active_engine(), VelocityEngine::RifeV4);
    }

    let mut streamer =
        StreamingVideoDecoder::open(&cfr_stored_path).expect("open streaming decoder");
    let lut = VelocityTimeLut::build(&video_clip.velocity, clip_dur_us, 0, streamer.fps);
    let out_fps = Rational::FPS_60;
    let total_frames = clip_dur_us
        .div_ceil(out_fps.frame_duration_us())
        .clamp(24, 120);

    let mut rendered_frames = Vec::with_capacity(total_frames as usize);
    let mut rife_invocations = 0usize;
    let mut scene_cuts_detected = 0usize;
    let mut non_finite_total = 0usize;

    for f in 0..total_frames {
        let t_us = out_fps.frames_to_us(f);
        let sample = lut.sample(t_us);
        let fa = streamer
            .decode_nv12_at(sample.frame_a)
            .expect("decode frame a");
        let fb = streamer
            .decode_nv12_at(sample.frame_b)
            .expect("decode frame b");
        let sad = compute_nv12_sad(&fa.y_plane, &fb.y_plane, fa.width, fa.height);
        let cut = is_hard_scene_cut(sad, video_clip.velocity.scene_change_threshold);
        if cut {
            scene_cuts_detected += 1;
        }
        let impact = evaluate_impact_effects(&video_clip.effects, &beat_track.markers, t_us);
        let params = FrameRenderParams {
            width: fa.width,
            height: fa.height,
            phase: sample.phase,
            is_scene_cut: cut,
            motion_blur: video_clip.motion_blur.clone(),
            impact,
        };

        let out = if rife.active_engine() == VelocityEngine::RifeV4
            && !cut
            && sample.phase > 0.02
            && sample.phase < 0.98
        {
            let rgba_a = nv12_to_rgba8(&fa.y_plane, &fa.uv_plane, fa.width, fa.height);
            let rgba_b = nv12_to_rgba8(&fb.y_plane, &fb.uv_plane, fb.width, fb.height);
            let mid = rife
                .interpolate_rgba8(
                    &rgba_a,
                    &rgba_b,
                    fa.width,
                    fa.height,
                    sample.phase,
                    video_clip.velocity.uhd_internal_scale,
                )
                .expect("rife interpolate real video frame");
            rife_invocations += 1;
            let mut rife_params = params.clone();
            rife_params.phase = 0.0;
            graph
                .render_rgba8_pair(&mid, &rgba_b, &rife_params, true)
                .expect("render rife frame")
        } else {
            graph
                .render_nv12_pair(
                    &fa.y_plane,
                    &fa.uv_plane,
                    &fb.y_plane,
                    &fb.uv_plane,
                    &params,
                    true,
                )
                .expect("render nv12 frame")
        };

        non_finite_total += out.non_finite_linear_pixels;
        assert!(
            out.rgba8_srgb
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 10 || p[1] > 10 || p[2] > 10),
            "frame {f} rendered all black"
        );
        rendered_frames.push(out.rgba8_srgb);
    }

    assert_eq!(non_finite_total, 0, "found NaN/Inf pixels in linear graph");
    if bundled_model.is_file() {
        assert!(
            rife_invocations > 0,
            "expected real RIFE neural invocations"
        );
    }

    let mut audio_sources = HashMap::new();
    audio_sources.insert(bgm_asset_id, bgm_pcm);
    if let Ok(Some(vid_pcm)) = extract_audio_pcm_48k_stereo(&cfr_stored_path) {
        audio_sources.insert(cfr_asset_id, vid_pcm);
    }
    let mixed_audio = mix_timeline_window(
        &bundle.project,
        &audio_sources,
        0,
        out_fps.frames_to_us(total_frames),
    );
    assert!(mixed_audio.iter().any(|&v| v.abs() > 0.05));

    let export_path = work_dir.join("exported_fragmovie.mp4");
    let stats = export_rgba8_video_with_audio(
        &export_path,
        vel_media::VideoExportSpec {
            width: cfr_probe.width,
            height: cfr_probe.height,
            fps: out_fps,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::High,
            gop_size: None,
        },
        &rendered_frames,
        Some(&mixed_audio),
        &registry,
    )
    .expect("hardware encode final mp4");

    let exported_probe = probe_video_file(&export_path).expect("probe exported mp4");
    assert_eq!(exported_probe.width, cfr_probe.width);
    assert_eq!(exported_probe.height, cfr_probe.height);
    assert!(exported_probe.duration_us >= 350_000);
    let exported_audio =
        extract_audio_pcm_48k_stereo(&export_path).expect("read muxed audio from exported mp4");
    assert!(
        exported_audio.is_some(),
        "exported mp4 must contain muxed audio"
    );

    println!(
        "E2E_VIDEO_OK encoder={} frames={} rife_frames={} scene_cuts={} bpm={:.2} markers={} out={}",
        stats.encoder_name,
        rendered_frames.len(),
        rife_invocations,
        scene_cuts_detected,
        beat_track.bpm,
        beat_track.markers.len(),
        export_path.display()
    );

    if cleanup_dir {
        let _ = std::fs::remove_dir_all(&work_dir);
    }
}
