use std::f32::consts::TAU;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use vel_audio::{WaveformCache, analyze_audio_beats, decode_audio_file};
use vel_media::{
    HardwareEncoderRegistry, StreamingVideoExporter, VideoExportSpec,
    generate_video_filmstrip_webp, probe_video_file, write_wav_stereo_16bit,
};
use vel_project::{MediaIngestMeta, ProjectBundle, put_render_cache_file};
use vel_schema::{
    AssetStorageMode, BeatBinding, BeatKind, Clip, EffectNode, EffectParams, ExportCodec,
    ExportQualityPreset, HudProtectionConfig, MediaKind, MotionBlurConfig, MotionVectorSource,
    NormalizedRect, ProjectOp, ProjectSchema, ProjectTransaction, Rational, TrackKind,
    VelocityConfig, VelocityEngine, VelocityKeyframe, new_entity_id,
};

use crate::edit_ops::{primary_video_track, sfx_track};

fn fill_rect(
    buf: &mut [u8],
    canvas: (usize, usize),
    origin: (usize, usize),
    size: (usize, usize),
    rgba: [u8; 4],
) {
    let (width, height) = canvas;
    let (x0, y0) = origin;
    let x1 = x0.saturating_add(size.0).min(width);
    let y1 = y0.saturating_add(size.1).min(height);
    for y in y0..y1 {
        let row = y * width * 4;
        for x in x0..x1 {
            let off = row + x * 4;
            buf[off..off + 4].copy_from_slice(&rgba);
        }
    }
}

fn build_range_base_frame(width: usize, height: usize) -> Vec<u8> {
    let mut buf = vec![0u8; width * height * 4];
    for y in 0..height {
        let t = y as f32 / height.max(1) as f32;
        let bg_r = (14.0 + t * 10.0) as u8;
        let bg_g = (18.0 + t * 14.0) as u8;
        let bg_b = (26.0 + t * 18.0) as u8;
        let row = y * width * 4;
        for x in 0..width {
            let off = row + x * 4;
            buf[off] = bg_r;
            buf[off + 1] = bg_g;
            buf[off + 2] = bg_b;
            buf[off + 3] = 255;
        }
    }

    let grid_step = 120usize;
    for x in (0..width).step_by(grid_step) {
        fill_rect(
            &mut buf,
            (width, height),
            (x, 0),
            (2, height),
            [34, 44, 62, 255],
        );
    }
    for y in (0..height).step_by(grid_step) {
        fill_rect(
            &mut buf,
            (width, height),
            (0, y),
            (width, 2),
            [34, 44, 62, 255],
        );
    }

    let horizon_y = (height * 54) / 100;
    fill_rect(
        &mut buf,
        (width, height),
        (0, horizon_y),
        (width, 4),
        [58, 76, 104, 255],
    );

    buf
}

fn overlay_static_hud(buf: &mut [u8], width: usize, height: usize, kill_flash: bool) {
    let cx = width / 2;
    let cy = height / 2;
    let canvas = (width, height);
    fill_rect(
        buf,
        canvas,
        (cx.saturating_sub(26), cy.saturating_sub(2)),
        (18, 4),
        [242, 248, 255, 255],
    );
    fill_rect(
        buf,
        canvas,
        (cx + 8, cy.saturating_sub(2)),
        (18, 4),
        [242, 248, 255, 255],
    );
    fill_rect(
        buf,
        canvas,
        (cx.saturating_sub(2), cy.saturating_sub(26)),
        (4, 18),
        [242, 248, 255, 255],
    );
    fill_rect(
        buf,
        canvas,
        (cx.saturating_sub(2), cy + 8),
        (4, 18),
        [242, 248, 255, 255],
    );
    fill_rect(
        buf,
        canvas,
        (cx.saturating_sub(2), cy.saturating_sub(2)),
        (4, 4),
        [54, 224, 148, 255],
    );

    let hud_x = (width * 74) / 100;
    let hud_y = (height * 9) / 100;
    let hud_w = (width * 22) / 100;
    let hud_h = (height * 8) / 100;
    fill_rect(
        buf,
        canvas,
        (hud_x, hud_y),
        (hud_w, hud_h),
        [20, 26, 38, 255],
    );
    fill_rect(buf, canvas, (hud_x, hud_y), (hud_w, 3), [64, 82, 112, 255]);
    fill_rect(
        buf,
        canvas,
        (hud_x, hud_y + hud_h - 3),
        (hud_w, 3),
        [64, 82, 112, 255],
    );
    let badge_color = if kill_flash {
        [244, 63, 94, 255]
    } else {
        [74, 141, 248, 255]
    };
    fill_rect(
        buf,
        canvas,
        (hud_x + hud_w - 96, hud_y + 18),
        (74, hud_h.saturating_sub(36)),
        badge_color,
    );
    fill_rect(
        buf,
        canvas,
        (hud_x + 22, hud_y + 24),
        (hud_w.saturating_sub(140), 14),
        [220, 228, 240, 255],
    );
    fill_rect(
        buf,
        canvas,
        (hud_x + 22, hud_y + 46),
        (hud_w.saturating_sub(190), 10),
        [136, 152, 178, 255],
    );
}

fn encode_showcase_120fps_mp4(
    output_mp4: &Path,
    registry: &HardwareEncoderRegistry,
) -> Result<(), String> {
    let width = 1920u32;
    let height = 1080u32;
    let fps = Rational::FPS_120;
    let total_frames = 480u32;

    let mut exporter = StreamingVideoExporter::open(
        output_mp4,
        VideoExportSpec {
            width,
            height,
            fps,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: Some(8),
        },
        None,
        registry,
    )
    .map_err(|err| err.to_string())?;

    let w = width as usize;
    let h = height as usize;
    let base = build_range_base_frame(w, h);
    let mut frame = vec![0u8; w * h * 4];

    for f in 0..total_frames {
        let t = f as f32 / 120.0;
        frame.copy_from_slice(&base);

        let sweep = ((t * 1.45) % 1.0) * (w as f32 - 360.0) + 120.0;
        let bob = (t * 6.0).sin() * 90.0;
        let tx = sweep as usize;
        let ty = ((h as f32 * 0.42 + bob) as usize).clamp(140, h - 280);
        fill_rect(
            &mut frame,
            (w, h),
            (tx, ty),
            (190, 190),
            [245, 142, 42, 255],
        );
        fill_rect(
            &mut frame,
            (w, h),
            (tx + 24, ty + 24),
            (142, 142),
            [28, 36, 52, 255],
        );
        fill_rect(
            &mut frame,
            (w, h),
            (tx + 60, ty + 60),
            (70, 70),
            [252, 236, 184, 255],
        );

        let fast_x = ((w as f32 - 220.0) - ((t * 2.3) % 1.0) * (w as f32 - 320.0)) as usize;
        let fast_y = ((h as f32 * 0.66) + (t * 9.5).cos() * 64.0) as usize;
        fill_rect(
            &mut frame,
            (w, h),
            (fast_x, fast_y.min(h - 140)),
            (150, 110),
            [68, 152, 248, 255],
        );
        fill_rect(
            &mut frame,
            (w, h),
            (fast_x + 28, fast_y.min(h - 140) + 28),
            (94, 54),
            [238, 244, 252, 255],
        );

        let bar_x = ((f as usize * 18) % (w.saturating_sub(80))) + 20;
        fill_rect(
            &mut frame,
            (w, h),
            (bar_x, h - 76),
            (48, 32),
            [54, 173, 103, 255],
        );

        let kill_flash = (180..=204).contains(&f) || (350..=374).contains(&f);
        overlay_static_hud(&mut frame, w, h, kill_flash);

        exporter
            .push_frame_rgba8(&frame)
            .map_err(|err| err.to_string())?;
    }

    exporter.finish().map_err(|err| err.to_string())?;
    Ok(())
}

fn generate_142bpm_bgm_wav(output_wav: &Path) -> Result<(), String> {
    let sr = 48_000u32;
    let duration_secs = 4.0f32;
    let total_frames = (sr as f32 * duration_secs) as usize;
    let beat_period = 60.0 / 142.0;
    let mut stereo = vec![0.0f32; total_frames * 2];

    for i in 0..total_frames {
        let t = i as f32 / sr as f32;
        let beat_pos = t / beat_period;
        let beat_idx = beat_pos.floor() as u32;
        let in_beat = (beat_pos - beat_pos.floor()) * beat_period;

        let kick_env = (-in_beat * 22.0).exp();
        let kick_freq = 48.0 + 110.0 * (-in_beat * 34.0).exp();
        let kick = (TAU * kick_freq * in_beat).sin() * kick_env * 0.72;

        let snare = if beat_idx % 2 == 1 {
            let env = (-in_beat * 28.0).exp();
            let tone = (TAU * 210.0 * in_beat).sin() * 0.45;
            let hash =
                (((i.wrapping_mul(1664525).wrapping_add(1013904223)) >> 16) as f32 / 32768.0) - 1.0;
            (tone + hash * 0.42) * env * 0.55
        } else {
            0.0
        };

        let eighth = (t / (beat_period * 0.5)).fract() * (beat_period * 0.5);
        let hat_env = (-eighth * 75.0).exp();
        let hat_noise = (((i.wrapping_mul(22695477).wrapping_add(1)) >> 16) as f32 / 32768.0) - 1.0;
        let hat = hat_noise * hat_env * 0.14;

        let bass = (TAU * 55.0 * t).sin() * 0.14;
        let sample = (kick + snare + hat + bass).clamp(-0.95, 0.95);
        stereo[i * 2] = sample;
        stereo[i * 2 + 1] = sample;
    }

    write_wav_stereo_16bit(output_wav, sr, &stereo).map_err(|err| err.to_string())
}

fn generate_impact_sfx_wav(output_wav: &Path) -> Result<(), String> {
    let sr = 48_000u32;
    let total_frames = (sr as f32 * 0.35) as usize;
    let mut stereo = vec![0.0f32; total_frames * 2];
    for i in 0..total_frames {
        let t = i as f32 / sr as f32;
        let env = (-t * 18.0).exp();
        let punch = (TAU * (92.0 + 260.0 * (-t * 45.0).exp()) * t).sin() * 0.7;
        let click = (TAU * 1850.0 * t).sin() * (-t * 95.0).exp() * 0.35;
        let s = ((punch + click) * env).clamp(-0.95, 0.95);
        stereo[i * 2] = s;
        stereo[i * 2 + 1] = s;
    }
    write_wav_stereo_16bit(output_wav, sr, &stereo).map_err(|err| err.to_string())
}

pub fn ensure_playable_demo_bundle(
    demos_root: &Path,
    registry: &HardwareEncoderRegistry,
) -> Result<ProjectBundle, String> {
    let bundle_dir = demos_root.join("Velocity_Showcase.vproj");
    if bundle_dir.join("project.json").is_file()
        && let Ok((bundle, _, diagnostics)) = ProjectBundle::open(&bundle_dir)
        && diagnostics.is_empty()
        && !bundle.project.assets.is_empty()
        && bundle
            .project
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Video && !t.clips.is_empty())
    {
        return Ok(bundle);
    }

    let source_dir = demos_root.join("SourceMedia");
    fs::create_dir_all(&source_dir).map_err(|err| err.to_string())?;
    let video_src = source_dir.join("showcase_flick_120fps.mp4");
    let bgm_src = source_dir.join("bgm_142bpm_beat.wav");
    let sfx_src = source_dir.join("impact_hit_sfx.wav");

    if !video_src.is_file() {
        encode_showcase_120fps_mp4(&video_src, registry)?;
    }
    if !bgm_src.is_file() {
        generate_142bpm_bgm_wav(&bgm_src)?;
    }
    if !sfx_src.is_file() {
        generate_impact_sfx_wav(&sfx_src)?;
    }

    if bundle_dir.exists() {
        let _ = fs::remove_dir_all(&bundle_dir);
    }

    let mut bundle = ProjectBundle::create_from_project(
        &bundle_dir,
        ProjectSchema::new("Velocity_Showcase", 1920, 1080, Rational::FPS_60).with_editing_tracks(),
    )
    .map_err(|err| err.to_string())?;

    let video_info = probe_video_file(&video_src).map_err(|err| err.to_string())?;
    let mut video_asset = bundle
        .ingest_file(
            &video_src,
            MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: video_info.duration_us,
                width: Some(video_info.width),
                height: Some(video_info.height),
                fps: Some(video_info.avg_fps),
                is_vfr: video_info.is_vfr,
            },
        )
        .map_err(|err| err.to_string())?
        .asset;

    let thumb_name = format!("{}.webp", video_asset.id);
    let thumb_path = bundle.paths.thumbnails_dir().join(&thumb_name);
    if generate_video_filmstrip_webp(&video_src, &thumb_path, 128, 72, 8).is_ok()
        && let Ok(bytes) = fs::read(&thumb_path)
    {
        let _ = put_render_cache_file(
            &bundle.paths,
            &bundle.db,
            &format!("thumb_{}", video_asset.id),
            "thumbnails",
            &thumb_name,
            &bytes,
            None,
        );
        video_asset.thumbnail_rel_path = Some(format!("Render Cache/thumbnails/{thumb_name}"));
        Arc::make_mut(&mut bundle.project)
            .assets
            .insert(video_asset.id.clone(), video_asset.clone());
    }

    let bgm_decoded = decode_audio_file(&bgm_src).map_err(|err| err.to_string())?;
    let bgm_mono = bgm_decoded.to_mono();
    let mut bgm_asset = bundle
        .ingest_file(
            &bgm_src,
            MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: bgm_decoded.duration_us,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .map_err(|err| err.to_string())?
        .asset;

    let wf_name = format!("{}.wf", bgm_asset.id);
    let wf_path = bundle.paths.waveforms_dir().join(&wf_name);
    let wf = WaveformCache::build(&bgm_mono, bgm_decoded.sample_rate, bgm_decoded.duration_us);
    if wf.write_to_file(&wf_path).is_ok()
        && let Ok(bytes) = fs::read(&wf_path)
    {
        let _ = put_render_cache_file(
            &bundle.paths,
            &bundle.db,
            &format!("wf_{}", bgm_asset.id),
            "waveforms",
            &wf_name,
            &bytes,
            None,
        );
        bgm_asset.waveform_rel_path = Some(format!("Render Cache/waveforms/{wf_name}"));
        Arc::make_mut(&mut bundle.project)
            .assets
            .insert(bgm_asset.id.clone(), bgm_asset.clone());
    }

    let beat_track = analyze_audio_beats(
        &bgm_mono,
        bgm_decoded.sample_rate,
        Some(bgm_asset.id.clone()),
    );

    let sfx_decoded = decode_audio_file(&sfx_src).map_err(|err| err.to_string())?;
    let sfx_asset = bundle
        .ingest_file(
            &sfx_src,
            MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: sfx_decoded.duration_us,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .map_err(|err| err.to_string())?
        .asset;

    let track_id = |track: Option<&vel_schema::Track>| {
        track
            .map(|track| track.id.clone())
            .ok_or_else(|| "Demo project has no editing tracks".to_string())
    };
    let fx_track_id = track_id(bundle.project.tracks.first())?;
    let video_track_id = track_id(primary_video_track(&bundle.project))?;
    let audio_track_id = track_id(sfx_track(&bundle.project))?;

    let clip_dur = video_info.duration_us.clamp(2_000_000, 4_000_000);
    let peak_beat = beat_track
        .markers
        .iter()
        .find(|m| m.time_us >= 1_200_000 && m.time_us <= 2_400_000)
        .or_else(|| beat_track.markers.first());
    let sfx_start_us = peak_beat.map(|m| m.time_us).unwrap_or(1_690_000);
    let sfx_beat_id = peak_beat.map(|m| m.id.clone());

    let video_clip = Clip {
        adjust: Default::default(),
        id: new_entity_id(),
        asset_id: Some(video_asset.id.clone()),
        name: "showcase_flick_120fps".to_string(),
        timeline_start_us: 0,
        duration_us: clip_dur,
        source_in_us: 0,
        velocity: VelocityConfig {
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
                    handle_in: [0.3, 0.0],
                    handle_out: [0.45, 0.0],
                },
                VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: (clip_dur as f64 * 0.45) as u64,
                    speed: 0.18,
                    handle_in: [0.5, 0.0],
                    handle_out: [0.45, 0.0],
                },
                VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: (clip_dur as f64 * 0.80) as u64,
                    speed: 3.6,
                    handle_in: [0.45, 0.0],
                    handle_out: [0.3, 0.0],
                },
                VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: clip_dur,
                    speed: 1.0,
                    handle_in: [0.3, 0.0],
                    handle_out: [0.3, 0.0],
                },
            ],
        },
        motion_blur: MotionBlurConfig {
            couple_to_speed: false,
            enabled: true,
            shutter_angle: 300.0,
            blur_amount: 1.25,
            samples: 32,
            sensitivity: 0.82,
            vector_source: MotionVectorSource::RifeFlow,
            hud_protection: HudProtectionConfig {
                enabled: true,
                static_threshold: 0.015,
                preset_zones: vec![
                    NormalizedRect {
                        x: 0.44,
                        y: 0.42,
                        width: 0.12,
                        height: 0.16,
                    },
                    NormalizedRect {
                        x: 0.73,
                        y: 0.08,
                        width: 0.24,
                        height: 0.10,
                    },
                ],
            },
        },
        effects: vec![
            EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::DampedCameraShake {
                    amplitude_px: 14.0,
                    frequency_hz: 15.0,
                    damping: 8.5,
                    rotation_deg: 1.8,
                    mirror_edges: true,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "amplitude_px".to_string(),
                    marker_kind: BeatKind::Kick,
                    gain: 0.9,
                    decay_ms: 240,
                }),
            },
            EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::PunchZoom {
                    scale: 1.18,
                    anchor_x: 0.5,
                    anchor_y: 0.5,
                    attack_ms: 35,
                    release_ms: 190,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "scale".to_string(),
                    marker_kind: BeatKind::Drop,
                    gain: 1.0,
                    decay_ms: 220,
                }),
            },
        ],
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: sfx_beat_id.clone(),
    };

    let fx_clip = Clip {
        adjust: Default::default(),
        id: new_entity_id(),
        asset_id: None,
        name: "Beat Impact Adjustment".to_string(),
        timeline_start_us: sfx_start_us.saturating_sub(250_000),
        duration_us: 1_200_000,
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: vec![EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::DualKawaseGlow {
                threshold: 0.72,
                intensity: 0.65,
                radius: 2.2,
                iterations: 2,
            },
            beat_binding: Some(BeatBinding {
                target_param: "intensity".to_string(),
                marker_kind: BeatKind::Kick,
                gain: 0.85,
                decay_ms: 220,
            }),
        }],
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: sfx_beat_id.clone(),
    };

    let sfx_clip = Clip {
        adjust: Default::default(),
        id: new_entity_id(),
        asset_id: Some(sfx_asset.id.clone()),
        name: "impact_hit_sfx".to_string(),
        timeline_start_us: sfx_start_us,
        duration_us: sfx_decoded.duration_us.max(250_000),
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
        connected_to_beat_id: sfx_beat_id,
    };

    bundle
        .commit_transaction(ProjectTransaction {
            seq: 1,
            label: "Initialize Playable Demo Montage".to_string(),
            operations: vec![
                ProjectOp::SetAudioBeatTrack {
                    audio_sync: beat_track,
                },
                ProjectOp::UpsertClip {
                    track_id: video_track_id,
                    clip: video_clip,
                },
                ProjectOp::UpsertClip {
                    track_id: fx_track_id,
                    clip: fx_clip,
                },
                ProjectOp::UpsertClip {
                    track_id: audio_track_id,
                    clip: sfx_clip,
                },
            ],
        })
        .map_err(|err| err.to_string())?;

    Ok(bundle)
}
