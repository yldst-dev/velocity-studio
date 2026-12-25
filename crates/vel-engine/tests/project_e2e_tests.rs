mod support;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use support::{BPM, media_dir, write_impact, write_moving_bar, write_song};
use tempfile::TempDir;
use vel_engine::edit_ops::{ClipEdge, bgm_track, primary_video_track, sfx_track};
use vel_engine::velocity_ops::{
    KeyframeEasing, VelocityPreset, ease_keyframes, insert_keyframe, is_retimed,
};
use vel_engine::{EngineDirs, EngineEvent, EngineHandle};
use vel_media::StreamingVideoDecoder;
use vel_schema::{
    BeatFxTarget, BeatKind, ClipParam, EntityId, ExportCodec, ExportProgressEvent,
    ExportQualityPreset, ExportRequest, MediaKind, PlaybackQuality, Rational, TimeRangeUs, TimeUs,
    TransitionKind, VelocityEngine,
};

struct Studio {
    engine: EngineHandle,
    video: EntityId,
    song: EntityId,
    impact: EntityId,
    root: TempDir,
}

fn studio() -> Studio {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    write_moving_bar(&media.join("gameplay.mp4"), 240);
    write_song(&media.join("song.wav"), 9.0);
    write_impact(&media.join("impact.wav"));
    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    engine
        .create_project(
            "Gate",
            &root.path().join("Gate.vproj"),
            1280,
            720,
            Rational::FPS_60,
        )
        .expect("create project");
    let assets = engine
        .ingest_files(
            ["song.wav", "gameplay.mp4", "impact.wav"]
                .map(|name| media.join(name))
                .to_vec(),
            false,
        )
        .expect("ingest");
    assert_eq!(assets.len(), 3);
    Studio {
        song: assets[0].id.clone(),
        video: assets[1].id.clone(),
        impact: assets[2].id.clone(),
        engine,
        root,
    }
}

fn export_request(path: &Path) -> ExportRequest {
    ExportRequest {
        output_path: path.to_string_lossy().into_owned(),
        width: 640,
        height: 360,
        fps: Rational::FPS_30,
        codec: ExportCodec::H264,
        quality: ExportQualityPreset::Balanced,
        motion_blur_samples: 16,
        use_rife: true,
        include_audio: true,
        range: None,
        fill_frame: false,
    }
}

fn ffprobe(path: &Path, entries: &str, stream: &str) -> Option<String> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", stream, "-show_entries"])
        .args([entries, "-of", "csv=p=0"])
        .arg(path)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn brightness(path: &Path, frame: u64) -> f64 {
    let mut decoder = StreamingVideoDecoder::open(path).expect("open export");
    let frame = decoder.decode_nv12_at(frame).expect("decode export");
    frame
        .y_plane
        .iter()
        .map(|value| f64::from(*value))
        .sum::<f64>()
        / frame.y_plane.len() as f64
}

#[test]
fn imported_media_is_edited_and_exported_to_a_real_video_file() {
    let studio = studio();
    let engine = &studio.engine;
    let project = engine.committed_project();
    assert_eq!(project.tracks.len(), 5);
    assert_eq!(project.audio_sync.bgm_asset_id.as_ref(), Some(&studio.song));
    assert!(
        (f64::from(project.audio_sync.bpm) - BPM).abs() < 0.3,
        "{}",
        project.audio_sync.bpm
    );
    assert!(engine.stereo_waveform(&studio.song).is_some());
    assert_eq!(
        engine
            .audio_format(&studio.song)
            .map(|format| format.sample_rate),
        Some(48_000)
    );

    let first = engine
        .place_asset(&studio.video, None, 0, None)
        .expect("place the video");
    let project = engine.committed_project();
    let track = primary_video_track(&project).expect("video track");
    assert_eq!(track.name, "Video 1");
    assert_eq!(track.clips[0].id, first);

    let second = engine
        .edit_timeline("Split", true, false, |timeline| {
            timeline.split(&first, 1_900_000)
        })
        .expect("split")
        .expect("inside the clip");
    let third = engine
        .edit_timeline("Split", true, false, |timeline| {
            timeline.split(&second, 2_950_000)
        })
        .expect("split")
        .expect("inside the clip");

    engine
        .set_transition(&second, Some(TransitionKind::CrossDissolve), None, false)
        .expect("transition");
    engine.seek(1_000_000, PlaybackQuality::Full);
    engine
        .apply_velocity_preset(&first, VelocityPreset::KillDip)
        .expect("preset");
    engine
        .edit_clip("Motion Blur", &second, false, |clip| {
            clip.motion_blur.enabled = true;
            clip.motion_blur.shutter_angle = 270.0;
            clip.velocity.engine = VelocityEngine::WgslOpticalFlow;
            let index = insert_keyframe(&mut clip.velocity, clip.duration_us, 400_000);
            clip.velocity.keyframes[index].speed = 0.4;
            ease_keyframes(&mut clip.velocity, &[index], KeyframeEasing::EasyEase);
        })
        .expect("blur and speed");
    engine
        .set_clip_param(&third, ClipParam::Scale, 130.0, 3_000_000, false)
        .expect("scale");
    engine
        .set_clip_param(&third, ClipParam::FadeOut, 0.5, 3_000_000, false)
        .expect("fade");
    engine
        .edit_beats("Bind Beats", false, |sync| {
            for binding in &mut sync.sync.fx_bindings {
                binding.enabled = binding.target == BeatFxTarget::CameraShake;
            }
        })
        .expect("bindings");
    let moved = engine
        .snap_clips_to_beats(|marker| matches!(marker.kind, BeatKind::Kick | BeatKind::Drop))
        .expect("snap");
    assert!(moved >= 2, "moved {moved}");
    let project = engine.committed_project();
    for clip in &primary_video_track(&project).expect("track").clips[1..] {
        let distance = project
            .audio_sync
            .markers
            .iter()
            .map(|marker| marker.time_us.abs_diff(clip.timeline_start_us))
            .min()
            .expect("markers");
        assert!(distance <= 2_000, "{} is {distance} us off", clip.name);
    }
    engine
        .add_beat_marker(1_500_000, BeatKind::Kill)
        .expect("kill marker");
    let aligned = engine
        .align_impact_sfx(|marker| marker.kind == BeatKind::Kill, Some(&studio.impact))
        .expect("align");
    assert_eq!(aligned, 1);
    let project = engine.committed_project();
    let hit = &sfx_track(&project).expect("sfx track").clips[0];
    let peak_us = 1_500_000 - hit.timeline_start_us;
    assert!((85_000..=125_000).contains(&peak_us), "{peak_us}");

    let output = studio.root.path().join("gate.mp4");
    let request = export_request(&output);
    let preflight = engine.export_preflight(&request);
    assert!(preflight.has_video_clips && preflight.has_audio);
    assert!(preflight.available_disk_bytes > preflight.estimated_bytes);
    assert!(
        preflight
            .available_encoders
            .iter()
            .any(|encoder| encoder.codec == ExportCodec::H264)
    );
    engine.export_video_blocking(request).expect("export");

    let info = vel_media::probe_video_file(&output).expect("probe");
    assert_eq!((info.width, info.height), (640, 360));
    assert!((info.avg_fps.as_f64() - 30.0).abs() < 0.1);
    assert!(info.duration_us.abs_diff(preflight.timeline_duration_us) < 100_000);
    if let Some(video) = ffprobe(
        &output,
        "stream=codec_name,width,height,r_frame_rate",
        "v:0",
    ) {
        assert!(
            video == "h264,640,360,30/1" || video == "mpeg4,640,360,30/1",
            "unexpected video stream: {video}"
        );
        let audio = ffprobe(&output, "stream=codec_name,sample_rate,channels", "a:0");
        assert_eq!(audio.as_deref(), Some("aac,48000,2"));
    }
    assert!(std::fs::metadata(&output).expect("file").len() > 20_000);
    for frame in [5, preflight.total_frames / 2, preflight.total_frames - 3] {
        let level = brightness(&output, frame);
        assert!(
            level > 25.0,
            "frame {frame} of {} is black: {level}",
            preflight.total_frames
        );
    }
    let leftovers = std::fs::read_dir(studio.root.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
        .count();
    assert_eq!(leftovers, 0);
}

#[test]
fn every_edit_is_one_undo_step_and_previews_leave_no_history() {
    let studio = studio();
    let engine = &studio.engine;
    let clip = engine
        .place_asset(
            &studio.video,
            None,
            0,
            Some(TimeRangeUs::new(500_000, 2_500_000)),
        )
        .expect("place");
    let placed = engine.committed_project();
    assert_eq!(placed.find_clip(&clip).expect("clip").source_in_us, 500_000);
    assert_eq!(
        placed.find_clip(&clip).expect("clip").duration_us,
        2_000_000
    );

    for step in 1..=20u8 {
        engine
            .set_clip_param(&clip, ClipParam::Scale, 100.0 + f32::from(step), 0, true)
            .expect("preview");
    }
    let shown = engine
        .project()
        .find_clip(&clip)
        .expect("clip")
        .adjust
        .transform
        .scale;
    assert!((shown - 1.2).abs() < 1e-4);
    assert_eq!(engine.committed_project().last_seq, placed.last_seq);
    engine
        .set_clip_param(&clip, ClipParam::Scale, 120.0, 0, false)
        .expect("commit");
    assert!(engine.undo());
    let restored = engine.committed_project();
    assert_eq!(restored.find_clip(&clip), placed.find_clip(&clip));
    assert!(engine.redo());
    let scale = engine
        .committed_project()
        .find_clip(&clip)
        .expect("clip")
        .adjust
        .transform
        .scale;
    assert!((scale - 1.2).abs() < 1e-4);

    let audio = engine.detach_audio(&clip).expect("detach");
    engine
        .set_clip_param(&clip, ClipParam::VolumeDb, -9.0, 0, false)
        .expect("volume");
    let project = engine.committed_project();
    assert_eq!(project.find_clip(&audio).expect("audio").volume_db, -9.0);
    assert_eq!(project.find_clip(&clip).expect("video").volume_db, 0.0);
    engine
        .apply_velocity_preset(&clip, VelocityPreset::FreezeWhip)
        .expect("preset");
    let project = engine.committed_project();
    let (video, sound) = (
        project.find_clip(&clip).unwrap(),
        project.find_clip(&audio).unwrap(),
    );
    assert!(is_retimed(&video.velocity));
    assert_eq!(video.velocity, sound.velocity);
    assert_eq!(video.source_in_us, sound.source_in_us);

    engine
        .edit_timeline("Trim", true, false, |timeline| {
            timeline.trim(&clip, ClipEdge::End, 1_500_000);
        })
        .expect("trim");
    let project = engine.committed_project();
    assert_eq!(project.find_clip(&audio).unwrap().end_us(), 1_500_000);
}

#[test]
fn work_survives_a_crash_without_an_explicit_save() {
    let studio = studio();
    let bundle = studio.engine.bundle_path().expect("bundle");
    let clip = studio
        .engine
        .place_asset(&studio.video, None, 0, None)
        .expect("place");
    studio
        .engine
        .set_clip_param(&clip, ClipParam::Rotation, 15.0, 0, false)
        .expect("rotate");
    let expected = studio.engine.committed_project();

    let other = TempDir::new().expect("tempdir");
    let crashed = other.path().join("Crashed.vproj");
    let status = Command::new("cp")
        .arg("-R")
        .arg(&bundle)
        .arg(&crashed)
        .status();
    assert!(status.expect("copy").success());
    let reopened = EngineHandle::boot_headless(EngineDirs::for_root(other.path()));
    reopened.open_project(&crashed).expect("reopen");
    let restored = reopened.committed_project();
    assert_eq!(restored.tracks, expected.tracks);
    assert_eq!(restored.audio_sync, expected.audio_sync);
    assert!(restored.assets.keys().eq(expected.assets.keys()));
}

#[test]
fn cancelling_an_export_removes_the_partial_file() {
    let studio = studio();
    let engine = &studio.engine;
    engine
        .place_asset(&studio.video, None, 0, None)
        .expect("place");
    let output = studio.root.path().join("cancelled.mp4");
    engine.start_export_async(ExportRequest {
        width: 1920,
        height: 1080,
        motion_blur_samples: 64,
        ..export_request(&output)
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut is_started = false;
    loop {
        assert!(Instant::now() < deadline, "export never reacted");
        let events = engine.drain_events();
        let has = |wanted: fn(&ExportProgressEvent) -> bool| {
            events.iter().any(
                |event| matches!(event, EngineEvent::ExportProgress(progress) if wanted(progress)),
            )
        };
        if !is_started && has(|event| matches!(event, ExportProgressEvent::Started { .. })) {
            is_started = true;
            engine.cancel_export();
        }
        if has(|event| matches!(event, ExportProgressEvent::Cancelled {})) {
            break;
        }
        assert!(!has(|event| matches!(
            event,
            ExportProgressEvent::Completed { .. }
        )));
        std::thread::sleep(Duration::from_millis(5));
    }
    let files: Vec<String> = std::fs::read_dir(studio.root.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("cancelled"))
        .collect();
    assert!(files.is_empty(), "{files:?}");
}

#[test]
fn the_source_monitor_plays_one_asset_and_returns_to_the_program() {
    let studio = studio();
    let engine = &studio.engine;
    engine
        .place_asset(&studio.video, None, 0, None)
        .expect("place");
    engine.seek(1_200_000, PlaybackQuality::Full);
    let program = engine.committed_project();

    engine
        .open_source_monitor(&studio.video)
        .expect("video source");
    assert_eq!(engine.source_asset().as_ref(), Some(&studio.video));
    assert_eq!(engine.current_time_us(), 0);
    let source = engine.monitored_project();
    assert_eq!((source.meta.width, source.meta.height), (640, 360));
    engine.step_frames(3);
    assert_eq!(
        engine.current_time_us(),
        Rational::FPS_60.frames_to_us(3) as TimeUs
    );

    engine
        .open_source_monitor(&studio.impact)
        .expect("audio source");
    let source = engine.monitored_project();
    assert_eq!(
        source.assets.values().next().map(|asset| asset.kind),
        Some(MediaKind::Audio)
    );
    assert!(bgm_track(&source).expect("bgm track").clips.is_empty());

    engine.close_source_monitor();
    assert_eq!(engine.source_asset(), None);
    assert_eq!(engine.current_time_us(), 1_200_000);
    assert_eq!(engine.committed_project().tracks, program.tracks);
}

#[test]
fn a_proxy_is_built_with_progress_and_then_used() {
    let studio = studio();
    let engine = &studio.engine;
    engine.drain_events();
    engine.rebuild_proxy(&studio.video).expect("proxy");
    let percents: Vec<f32> = engine
        .drain_events()
        .into_iter()
        .filter_map(|event| match event {
            EngineEvent::ProxyProgress { percent, .. } => Some(percent),
            _ => None,
        })
        .collect();
    assert!(percents.len() > 5, "{percents:?}");
    assert!(percents.windows(2).all(|pair| pair[0] <= pair[1]));
    let project = engine.committed_project();
    let relative = project.assets[&studio.video]
        .proxy_rel_path
        .clone()
        .expect("proxy path");
    let proxy = engine.bundle_path().expect("bundle").join(relative);
    assert!(vel_media::probe_video_file(&proxy).is_ok_and(|info| !info.is_vfr));
}

#[test]
fn the_music_is_muffled_before_a_marked_drop() {
    let studio = studio();
    let engine = &studio.engine;
    engine
        .edit_beats("Markers", false, |beats| {
            beats.markers.clear();
            beats.sections.clear();
        })
        .expect("clear");
    assert!(engine.toggle_pre_drop_muffle(true).is_err());
    engine
        .add_beat_marker(4_000_000, BeatKind::Drop)
        .expect("marker");
    engine.toggle_pre_drop_muffle(true).expect("muffle");
    let curves = engine.committed_project().audio_sync.filter_curves.clone();
    assert_eq!(curves.len(), 1);
    assert!(
        curves[0].keyframes.iter().all(|kf| kf.time_us <= 4_100_000),
        "{curves:?}"
    );
    engine.toggle_pre_drop_muffle(false).expect("open up");
    assert!(
        engine
            .committed_project()
            .audio_sync
            .filter_curves
            .is_empty()
    );
}

#[test]
fn auto_twixtor_end_to_end_gpu_subframe_spatial_impact_and_9x16_export() {
    let studio = studio();
    let engine = &studio.engine;
    engine
        .set_asset_role(&studio.video, vel_schema::ClipRole::KillClip)
        .expect("set role");

    let spec = vel_schema::AiRoughCutSpec {
        twixtor_depth: 0.75,
        whip_snap: 0.85,
        footage_mix: 0.50,
        impact_intensity: 0.70,
        auto_trim_bgm: true,
        sfx_punch_gain: 0.75,
        game_profile: Some(vel_schema::GameProfile::Valorant),
        ..vel_schema::AiRoughCutSpec::default()
    };
    let plan = engine
        .run_auto_twixtor_choreography(spec.clone())
        .expect("auto twixtor");
    assert!(plan.rough_cut.clip_count >= 1);
    let scans_after_first = engine.vod_scan_count();

    let tweaked = vel_schema::AiRoughCutSpec {
        twixtor_depth: 0.90,
        whip_snap: 0.95,
        impact_intensity: 0.85,
        ..spec
    };
    engine
        .preview_auto_twixtor_choreography(tweaked.clone())
        .expect("preview macro");
    engine
        .run_auto_twixtor_choreography(tweaked)
        .expect("commit macro");
    assert_eq!(
        engine.vod_scan_count(),
        scans_after_first,
        "macro dial updates must reuse cached scan metadata with 0 vod rescans"
    );

    engine
        .set_output_aspect(vel_schema::OutputAspect::Vertical9x16)
        .expect("9:16 aspect");
    assert_eq!(
        engine.committed_project().meta.output_aspect,
        vel_schema::OutputAspect::Vertical9x16
    );

    let output = studio.root.path().join("auto_twixtor_9x16.mp4");
    let mut req = export_request(&output);
    req.width = 360;
    req.height = 640;
    req.fill_frame = true;
    let preflight = engine.export_preflight(&req);
    assert!(preflight.has_video_clips);
    engine.export_video_blocking(req).expect("9:16 export");

    let info = vel_media::probe_video_file(&output).expect("probe 9:16 export");
    assert_eq!((info.width, info.height), (360, 640));
    assert!(info.duration_us.abs_diff(preflight.timeline_duration_us) < 150_000);
    for frame in [
        3,
        preflight.total_frames / 2,
        preflight.total_frames.saturating_sub(3),
    ] {
        let level = brightness(&output, frame);
        assert!(
            level > 15.0,
            "9:16 frame {frame} must not be black: {level}"
        );
    }
    let decoded_audio = vel_media::extract_audio_pcm_48k_stereo(&output)
        .expect("extract exported audio")
        .expect("audio stream present");
    let peak = decoded_audio.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(peak > 0.02, "exported audio must not be silent");
    assert!(peak <= 0.99, "exported audio must remain unclipped: {peak}");
}

#[test]
fn audio_only_playback_works_without_video_for_bgm_and_audio_tracks() {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    write_song(&media.join("bgm_only.wav"), 3.0);
    write_impact(&media.join("sfx_only.wav"));

    let engine = EngineHandle::boot(EngineDirs::for_root(root.path()));
    engine
        .create_project(
            "AudioOnly",
            &root.path().join("AudioOnly.vproj"),
            1280,
            720,
            Rational::FPS_60,
        )
        .expect("create project");
    let assets = engine
        .ingest_files(
            vec![media.join("bgm_only.wav"), media.join("sfx_only.wav")],
            false,
        )
        .expect("ingest audio");
    assert_eq!(assets.len(), 2);
    let project = engine.committed_project();
    assert!(
        project
            .tracks
            .iter()
            .filter(|t| t.kind == vel_schema::TrackKind::Video)
            .all(|t| t.clips.is_empty())
    );
    assert!(project.playback_end_us() >= 2_500_000);

    let (snap_project, snap_sources) = engine.state.audio_snapshot().expect("audio snapshot");
    let mixed = vel_audio::mix_timeline_window(&snap_project, &snap_sources, 0, 500_000);
    let peak = mixed.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(
        peak > 0.01,
        "audio-only BGM mix must produce audible samples: {peak}"
    );

    engine.seek(0, PlaybackQuality::Full);
    engine.set_playback_state(vel_schema::PlaybackState::Playing);
    std::thread::sleep(Duration::from_millis(220));
    let pos_after = engine.current_time_us();
    assert!(
        pos_after > 50_000,
        "audio-only playback clock must advance without video clips, got {pos_after} us"
    );
    engine.set_playback_state(vel_schema::PlaybackState::Stopped);

    engine
        .edit_beats("Clear BGM", false, |beats| {
            beats.bgm_asset_id = None;
            beats.trim_start_us = 0;
            beats.trim_end_us = None;
        })
        .expect("clear bgm");
    engine
        .place_asset(&assets[1].id, None, 0, None)
        .expect("place audio clip");
    let (snap_project, snap_sources) = engine.state.audio_snapshot().expect("audio snapshot");
    assert!(snap_project.playback_end_us() > 0);
    let mixed_clip = vel_audio::mix_timeline_window(&snap_project, &snap_sources, 0, 250_000);
    let clip_peak = mixed_clip.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(
        clip_peak > 0.01,
        "audio-only track clip without video or BGM must produce audible samples: {clip_peak}"
    );
    engine.shutdown();
}

#[test]
fn parallel_multi_clip_ingest_preserves_order_and_emits_progress() {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    let paths = ["clip_a.mp4", "clip_b.mp4", "clip_c.mp4"]
        .map(|name| {
            let p = media.join(name);
            write_moving_bar(&p, 30);
            p
        })
        .to_vec();

    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    engine
        .create_project(
            "Batch",
            &root.path().join("Batch.vproj"),
            1280,
            720,
            Rational::FPS_60,
        )
        .expect("create");
    engine.drain_events();
    let assets = engine.ingest_files(paths, false).expect("parallel ingest");
    let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["clip_a.mp4", "clip_b.mp4", "clip_c.mp4"]);

    let events = engine.drain_events();
    let saw_start = events.iter().any(|e| {
        matches!(
            e,
            EngineEvent::IngestProgress(vel_schema::IngestProgressEvent::Started {
                total_files: 3
            })
        )
    });
    let progress_count = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                EngineEvent::IngestProgress(vel_schema::IngestProgressEvent::FileProgress { .. })
            )
        })
        .count();
    let saw_done = events.iter().any(|e| {
        matches!(
            e,
            EngineEvent::IngestProgress(vel_schema::IngestProgressEvent::Completed {
                ingested_count: 3
            })
        )
    });
    assert!(saw_start && progress_count == 3 && saw_done);
}

#[test]
fn high_fps_video_automatically_generates_and_activates_proxy() {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    let high_fps_path = media.join("gameplay_120fps.mp4");
    let registry = vel_media::HardwareEncoderRegistry::probe();
    let frames: Vec<Vec<u8>> = (0..48u8)
        .map(|i| vec![i.wrapping_mul(4); 320 * 180 * 4])
        .collect();
    vel_media::export_rgba8_video(
        &high_fps_path,
        vel_media::VideoExportSpec {
            width: 320,
            height: 180,
            fps: Rational::FPS_120,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Draft,
            gop_size: Some(16),
        },
        &frames,
        &registry,
    )
    .expect("export 120fps");

    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    engine
        .create_project(
            "AutoProxy",
            &root.path().join("AutoProxy.vproj"),
            1920,
            1080,
            Rational::FPS_60,
        )
        .expect("create");
    let assets = engine
        .ingest_files(vec![high_fps_path], false)
        .expect("ingest 120fps");
    assert_eq!(assets.len(), 1);
    let asset_id = assets[0].id.clone();

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let proj = engine.committed_project();
        if let Some(asset) = proj.assets.get(&asset_id)
            && asset.proxy_status == vel_schema::ProxyStatus::Ready
        {
            let rel = asset.proxy_rel_path.as_ref().expect("proxy rel path");
            let proxy_file = engine.bundle_path().expect("bundle").join(rel);
            let info = vel_media::probe_video_file(&proxy_file).expect("probe proxy");
            assert!(
                info.avg_fps.as_f64() <= 62.0,
                "120fps proxy should cap to 60fps for smooth editing, got {}",
                info.avg_fps.as_f64()
            );
            break;
        }
        assert!(Instant::now() < deadline, "auto proxy never finished");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn asset_skim_isolates_playhead_and_audio_grain() {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    let bgm_wav = media.join("bgm_440.wav");
    let pool_wav = media.join("pool_880.wav");
    write_song(&bgm_wav, 2.5);
    write_impact(&pool_wav);

    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    engine
        .create_project(
            "SkimIsolation",
            &root.path().join("SkimIsolation.vproj"),
            1920,
            1080,
            Rational::FPS_60,
        )
        .expect("create");
    let ingested = engine
        .ingest_files(vec![bgm_wav, pool_wav], false)
        .expect("ingest audio");
    let bgm_id = ingested[0].id.clone();
    let pool_id = ingested[1].id.clone();
    engine
        .edit_beats("Set BGM", false, |beats| {
            beats.bgm_asset_id = Some(bgm_id.clone());
        })
        .expect("set bgm");
    engine.seek(1_500_000, PlaybackQuality::Full);
    assert_eq!(engine.program_time_us(), 1_500_000);

    engine.skim_asset(Some(pool_id.clone()), Some(50_000));
    assert!(engine.is_asset_skim_active());
    assert_eq!(engine.current_asset_skim(), Some((pool_id.clone(), 50_000)));
    assert_eq!(engine.current_skim_us(), None);
    assert_eq!(engine.program_time_us(), 1_500_000);

    let (_, sources) = engine.state.audio_snapshot().expect("audio snapshot");
    let pool_pcm = sources.get(&pool_id).expect("pool audio loaded");
    let grain = vel_engine::engine_loop::sample_asset_scrub_grain(pool_pcm, 50_000, 1_536);
    let peak = grain.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    assert!(
        peak > 0.01,
        "expected audible pool asset scrub grain, got {peak}"
    );

    let silent_grain = vel_engine::engine_loop::sample_asset_scrub_grain(&[], 50_000, 1_536);
    assert!(silent_grain.iter().all(|&s| s == 0.0));

    engine.skim_asset(None, None);
    assert!(!engine.is_asset_skim_active());
    assert_eq!(engine.current_asset_skim(), None);
    assert_eq!(engine.program_time_us(), 1_500_000);
}

#[test]
fn bgm_game_audio_and_sfx_never_overlap_on_same_track() {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    let video_path = media.join("gameplay_with_audio.mp4");
    let bgm_path = media.join("song.wav");
    let sfx_path = media.join("hit.wav");
    write_moving_bar(&video_path, 90);
    write_song(&bgm_path, 3.0);
    write_impact(&sfx_path);

    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    let bundle_path = root.path().join("AudioSeparation.vproj");
    engine
        .create_project(
            "AudioSeparation",
            &bundle_path,
            1920,
            1080,
            Rational::FPS_60,
        )
        .expect("create");
    let v_assets = engine
        .ingest_files(vec![video_path], false)
        .expect("ingest video");
    let video_id = v_assets[0].id.clone();

    let clip_id = engine
        .place_asset_with_linked_audio(&video_id, None, 0, None)
        .expect("place video with linked audio");
    let linked_id = vel_engine::edit_ops::linked_audio_id(&clip_id);

    let a_assets = engine
        .ingest_files(vec![bgm_path, sfx_path], false)
        .expect("ingest bgm and sfx");
    let bgm_id = a_assets[0].id.clone();
    let sfx_id = a_assets[1].id.clone();
    assert_eq!(
        engine.committed_project().audio_sync.bgm_asset_id.as_ref(),
        Some(&bgm_id)
    );

    let bgm_lane_id = bgm_track(&engine.committed_project())
        .expect("bgm lane")
        .id
        .clone();
    let sfx_clip_id = engine
        .place_asset_with_linked_audio(&sfx_id, Some(&bgm_lane_id), 500_000, None)
        .expect("place sfx redirected off bgm lane");

    let project = engine.committed_project();
    let bgm_lane = bgm_track(&project).expect("bgm track");
    let sfx_lane = sfx_track(&project).expect("sfx track");
    let game_lane = project
        .tracks
        .iter()
        .find(|t| t.clips.iter().any(|c| c.id == linked_id))
        .expect("game audio track");
    let sfx_clip_lane = project
        .tracks
        .iter()
        .find(|t| t.clips.iter().any(|c| c.id == sfx_clip_id))
        .expect("sfx clip track");

    assert!(
        bgm_lane.clips.is_empty(),
        "BGM lane must stay free of overlapping clips"
    );
    assert_ne!(bgm_lane.id, game_lane.id, "Game audio must not overlap BGM");
    assert_ne!(bgm_lane.id, sfx_lane.id, "SFX must not overlap BGM");
    assert_ne!(game_lane.id, sfx_lane.id, "Game audio must not overlap SFX");
    assert_eq!(
        sfx_clip_lane.id, sfx_lane.id,
        "SFX clip must land on SFX track"
    );

    let legacy_path = root.path().join("LegacySingleSfx.vproj");
    let mut legacy = vel_schema::ProjectSchema::new("Legacy", 1920, 1080, Rational::FPS_60);
    legacy.audio_sync.bgm_asset_id = Some(bgm_id.clone());
    let single_sfx = legacy
        .tracks
        .iter_mut()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("legacy audio");
    single_sfx.name = "SFX 1".to_string();
    let mut game_clip = project.find_clip(&linked_id).expect("linked").clone();
    game_clip.timeline_start_us = 0;
    let mut sfx_clip = project.find_clip(&sfx_clip_id).expect("sfx").clone();
    sfx_clip.timeline_start_us = 100_000;
    single_sfx.clips.push(game_clip);
    single_sfx.clips.push(sfx_clip);
    let _ = vel_project::ProjectBundle::create_from_project(&legacy_path, legacy)
        .expect("create legacy");

    let (reopened, _, _) =
        vel_project::ProjectBundle::open(&legacy_path).expect("reopen heals overlap");
    let healed_bgm = bgm_track(&reopened.project).expect("healed bgm");
    let healed_sfx = sfx_track(&reopened.project).expect("healed sfx");
    let healed_game = reopened
        .project
        .tracks
        .iter()
        .find(|t| t.clips.iter().any(|c| c.id == linked_id))
        .expect("healed game audio");
    assert_eq!(healed_bgm.name, "BGM");
    assert!(healed_bgm.clips.is_empty());
    assert_ne!(healed_bgm.id, healed_game.id);
    assert_ne!(healed_bgm.id, healed_sfx.id);
    assert_ne!(healed_game.id, healed_sfx.id);
    assert!(healed_sfx.clips.iter().any(|c| c.id == sfx_clip_id));

    let multi_legacy_path = root.path().join("LegacyMultiSfx.vproj");
    let mut multi_legacy =
        vel_schema::ProjectSchema::new("LegacyMulti", 1920, 1080, Rational::FPS_60);
    multi_legacy.audio_sync.bgm_asset_id = Some(bgm_id.clone());
    let first_audio = multi_legacy
        .tracks
        .iter_mut()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("first audio");
    first_audio.name = "SFX 1".to_string();
    multi_legacy.tracks.push(vel_schema::Track::new(
        "Audio 2",
        vel_schema::TrackKind::Audio,
    ));
    let _ = vel_project::ProjectBundle::create_from_project(&multi_legacy_path, multi_legacy)
        .expect("create multi legacy");
    let (reopened_multi, _, _) =
        vel_project::ProjectBundle::open(&multi_legacy_path).expect("reopen multi legacy");
    let multi_bgm = bgm_track(&reopened_multi.project).expect("multi bgm");
    assert_eq!(multi_bgm.name, "BGM");
    assert!(!multi_bgm.name.to_ascii_uppercase().contains("SFX"));

    let video2_clip_id = engine
        .place_asset(&video_id, None, 4_000_000, None)
        .expect("place bare video");
    let detached_id = engine
        .detach_audio(&video2_clip_id)
        .expect("detach video audio");
    let after_detach = engine.committed_project();
    let detach_lane = after_detach
        .tracks
        .iter()
        .find(|t| t.clips.iter().any(|c| c.id == detached_id))
        .expect("detached lane");
    let sfx_after = sfx_track(&after_detach).expect("sfx lane");
    let bgm_after = bgm_track(&after_detach).expect("bgm lane");
    assert_ne!(detach_lane.id, sfx_after.id);
    assert_ne!(detach_lane.id, bgm_after.id);
    assert!(!detach_lane.name.to_ascii_uppercase().contains("SFX"));
}

#[test]
fn numbered_tracks_exclude_existing_and_preserve_sorted_order() {
    let root = TempDir::new().expect("tempdir");
    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    let bundle_path = root.path().join("NumberedTracks.vproj");
    engine
        .create_project("NumberedTracks", &bundle_path, 1920, 1080, Rational::FPS_60)
        .expect("create");

    assert!(
        engine
            .add_track_numbered(vel_schema::TrackKind::Video, Some(0))
            .is_err()
    );
    assert!(
        engine
            .add_track_numbered(vel_schema::TrackKind::Video, Some(1))
            .is_err()
    );
    assert!(
        engine
            .add_track_numbered(vel_schema::TrackKind::Video, Some(2))
            .is_err()
    );
    assert!(
        engine
            .add_track_numbered(vel_schema::TrackKind::Audio, Some(1))
            .is_err()
    );
    assert!(
        engine
            .add_track_numbered(vel_schema::TrackKind::Audio, Some(2))
            .is_err()
    );

    engine
        .add_track_numbered(vel_schema::TrackKind::Video, Some(5))
        .expect("add V5");
    let v3_id = engine
        .add_track_numbered(vel_schema::TrackKind::Video, Some(3))
        .expect("add V3");
    engine
        .add_track_numbered(vel_schema::TrackKind::Audio, Some(4))
        .expect("add A4");
    engine
        .add_track_numbered(vel_schema::TrackKind::Audio, Some(3))
        .expect("add A3");

    let project = engine.committed_project();
    let video_names: Vec<&str> = project
        .tracks
        .iter()
        .filter(|t| t.kind == vel_schema::TrackKind::Video)
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(
        video_names,
        vec!["Video 5", "Video 3", "Video 2", "Video 1"]
    );

    let audio_names: Vec<&str> = project
        .tracks
        .iter()
        .filter(|t| t.kind == vel_schema::TrackKind::Audio)
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(
        audio_names,
        vec!["Audio 1", "Impact SFX", "Audio 3", "Audio 4"]
    );
    assert_eq!(
        project.available_track_numbers(vel_schema::TrackKind::Video, 3),
        vec![4, 6, 7]
    );
    assert_eq!(
        project.available_track_numbers(vel_schema::TrackKind::Audio, 3),
        vec![5, 6, 7]
    );

    engine
        .commit(
            "Remove V3",
            vec![vel_schema::ProjectOp::RemoveTrack { track_id: v3_id }],
        )
        .expect("remove V3");
    assert_eq!(
        engine
            .committed_project()
            .available_track_numbers(vel_schema::TrackKind::Video, 2),
        vec![3, 4]
    );
    engine
        .add_track_numbered(vel_schema::TrackKind::Video, Some(3))
        .expect("re-add V3");
}

#[test]
fn bgm_can_be_split_trimmed_and_mixed_without_double_audio() {
    let root = TempDir::new().expect("tempdir");
    let media = media_dir(root.path());
    let bgm_path = media.join("bgm_cut.wav");
    write_song(&bgm_path, 3.0);

    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    let bundle_path = root.path().join("BgmSplit.vproj");
    engine
        .create_project("BgmSplit", &bundle_path, 1920, 1080, Rational::FPS_60)
        .expect("create");
    let assets = engine
        .ingest_files(vec![bgm_path], false)
        .expect("ingest bgm");
    let bgm_id = assets[0].id.clone();
    assert_eq!(
        engine.committed_project().audio_sync.bgm_asset_id.as_ref(),
        Some(&bgm_id)
    );

    engine
        .trim_bgm_edge(ClipEdge::Start, 500_000, false, false)
        .expect("trim bgm start");
    let after_trim = engine.committed_project();
    assert_eq!(after_trim.audio_sync.offset_us, 500_000);
    assert_eq!(after_trim.audio_sync.trim_start_us, 500_000);

    let right_id = engine
        .split_bgm_at(1_500_000, false)
        .expect("split bgm into two real clips");
    let after_split = engine.committed_project();
    assert!(after_split.audio_sync.uses_track_clips);
    let bgm_lane = bgm_track(&after_split).expect("bgm lane");
    assert_eq!(bgm_lane.clips.len(), 2);
    assert_eq!(bgm_lane.clips[0].timeline_start_us, 500_000);
    assert_eq!(bgm_lane.clips[0].duration_us, 1_000_000);
    assert_eq!(bgm_lane.clips[0].source_in_us, 500_000);
    assert_eq!(bgm_lane.clips[1].id, right_id);
    assert_eq!(bgm_lane.clips[1].timeline_start_us, 1_500_000);
    assert_eq!(bgm_lane.clips[1].source_in_us, 1_500_000);

    engine
        .delete_clip(&right_id)
        .expect("delete right bgm half");
    let after_delete = engine.committed_project();
    assert_eq!(bgm_track(&after_delete).expect("bgm").clips.len(), 1);
    assert_eq!(after_delete.playback_end_us(), 1_500_000);

    let mut mixer = vel_audio::TimelineMixer::default();
    let pcm = vec![0.4f32; (vel_audio::MIX_SAMPLE_RATE as usize) * 3 * 2];
    let mut sources = std::collections::HashMap::new();
    sources.insert(bgm_id.clone(), pcm);
    let kept_samples = mixer.mix_frames(
        &after_delete,
        &sources,
        vel_audio::us_to_mix_frame(1_000_000),
        512,
    );
    let deleted_samples = mixer.mix_frames(
        &after_delete,
        &sources,
        vel_audio::us_to_mix_frame(2_000_000),
        512,
    );
    assert!(kept_samples.iter().any(|s| s.abs() > 0.1));
    assert!(deleted_samples.iter().all(|s| s.abs() < 1e-5));

    assert!(engine.undo());
    assert!(engine.undo());
    let undone = engine.committed_project();
    assert!(!undone.audio_sync.uses_track_clips);
    assert!(bgm_track(&undone).expect("bgm").clips.is_empty());
}

#[test]
fn concurrent_seek_storm_and_rapid_export_cancel_never_deadlock_or_leak_tmp() {
    let studio = studio();
    let engine = &studio.engine;
    let clip_id = engine
        .place_asset(&studio.video, None, 0, None)
        .expect("place video");
    let export_dir = studio.root.path().join("storm_out");

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut workers = Vec::new();
    for worker_idx in 0..4u64 {
        let eng = engine.clone();
        let stop_flag = std::sync::Arc::clone(&stop);
        workers.push(std::thread::spawn(move || {
            let mut step = 0u64;
            while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                let target = (step.wrapping_mul(37_000) + worker_idx * 11_000) % 1_900_000;
                eng.seek(target, PlaybackQuality::HalfDraft);
                eng.set_playback_state(if step.is_multiple_of(3) {
                    vel_schema::PlaybackState::Playing
                } else {
                    vel_schema::PlaybackState::Stopped
                });
                step += 1;
                std::thread::yield_now();
            }
        }));
    }

    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    engine
        .state
        .events
        .subscribe(std::sync::Arc::new(move |ev| {
            if let vel_engine::EngineEvent::ExportProgress(progress) = ev {
                let _ = ev_tx.send(progress.clone());
            }
        }));

    for round in 0..3u32 {
        while ev_rx.try_recv().is_ok() {}
        let out_path = export_dir.join(format!("cancel_round_{round}.mp4"));
        let req = export_request(&out_path);
        engine.start_export_async(req);
        std::thread::sleep(Duration::from_millis(25));
        engine.cancel_export();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut terminated = false;
        while std::time::Instant::now() < deadline {
            if let Ok(ev) = ev_rx.recv_timeout(Duration::from_millis(50))
                && matches!(
                    ev,
                    vel_schema::ExportProgressEvent::Cancelled {}
                        | vel_schema::ExportProgressEvent::Completed { .. }
                        | vel_schema::ExportProgressEvent::Failed { .. }
                )
            {
                terminated = true;
                break;
            }
        }
        assert!(
            terminated,
            "export round {round} must terminate cleanly after cancel"
        );
        let _ = engine.edit_clip("Speed", &clip_id, false, |clip| {
            clip.velocity.enabled = round.is_multiple_of(2);
        });
    }

    stop.store(true, std::sync::atomic::Ordering::Release);
    for worker in workers {
        worker.join().expect("seek worker must not panic");
    }
    engine.set_playback_state(vel_schema::PlaybackState::Stopped);

    if export_dir.is_dir() {
        for entry in std::fs::read_dir(&export_dir)
            .expect("read export_dir")
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.contains(".tmp."),
                "leaked temp file after cancel: {name}"
            );
        }
    }

    let final_out = export_dir.join("final_ok.mp4");
    engine
        .export_video_blocking(export_request(&final_out))
        .expect("export after storm must succeed");
    assert!(final_out.is_file());
}

#[test]
fn adversarial_unicode_paths_one_frame_audioless_silent_bgm_and_extreme_velocity() {
    let root = TempDir::new().expect("tempdir");
    let media = root.path().join("미디어 소스 폴더");
    std::fs::create_dir_all(&media).expect("create unicode media dir");

    let one_frame_path = media.join("한글 클립 테스트 01.mp4");
    let registry = vel_media::HardwareEncoderRegistry::probe();
    let bright_frame = [210u8, 120, 60, 255].repeat(320 * 180);
    vel_media::export_rgba8_video(
        &one_frame_path,
        vel_media::VideoExportSpec {
            width: 320,
            height: 180,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: Some(4),
        },
        &[bright_frame],
        &registry,
    )
    .expect("export 1-frame audioless clip");

    let silent_bgm_path = media.join("무음 배경음 02.wav");
    let silent_pcm = vec![0.0f32; 48_000 * 2 * 2];
    vel_media::write_wav_stereo_16bit(&silent_bgm_path, 48_000, &silent_pcm)
        .expect("write silent wav");

    let bundle_path = root.path().join("프랙 무비 테스트.vproj");
    let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    engine
        .create_project(
            "프랙 무비 테스트",
            &bundle_path,
            1280,
            720,
            Rational::FPS_60,
        )
        .expect("create unicode project");

    let ingested = engine
        .ingest_files(vec![one_frame_path, silent_bgm_path], false)
        .expect("ingest unicode media");
    assert_eq!(ingested.len(), 2);
    let video_id = ingested[0].id.clone();

    let clip_id = engine
        .place_asset(&video_id, None, 0, None)
        .expect("place 1-frame clip");
    engine
        .edit_clip("Extreme Velocity", &clip_id, false, |clip| {
            clip.duration_us = 600_000;
            clip.velocity = vel_schema::VelocityConfig {
                enabled: true,
                keyframes: vec![
                    vel_schema::VelocityKeyframe::linear(0, 0.05),
                    vel_schema::VelocityKeyframe::linear(200_000, 20.0),
                    vel_schema::VelocityKeyframe::linear(400_000, 0.05),
                    vel_schema::VelocityKeyframe::linear(600_000, 12.0),
                ],
                ..Default::default()
            };
            clip.motion_blur = vel_schema::MotionBlurConfig {
                enabled: true,
                shutter_angle: 300.0,
                blur_amount: 1.0,
                samples: 12,
                sensitivity: 0.7,
                couple_to_speed: true,
                ..Default::default()
            };
        })
        .expect("apply extreme velocity");

    let aspect_res = engine.set_output_aspect(vel_schema::OutputAspect::Vertical9x16);
    assert!(aspect_res.is_ok());
    let aspect_back = engine.set_output_aspect(vel_schema::OutputAspect::Landscape16x9);
    assert!(aspect_back.is_ok());

    let out_mp4 = root.path().join("최종 출력 테스트.mp4");
    let mut req = export_request(&out_mp4);
    req.width = 320;
    req.height = 180;
    engine
        .export_video_blocking(req)
        .expect("export 1-frame audioless extreme velocity to unicode path");
    assert!(out_mp4.is_file());
    let probed = vel_media::probe_video_file(&out_mp4).expect("probe unicode export");
    assert_eq!((probed.width, probed.height), (320, 180));
    assert!(probed.duration_us >= 400_000);

    let level = brightness(&out_mp4, 2);
    assert!(
        level > 20.0,
        "1-frame audioless clip must not render black: {level}"
    );

    let reopened = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
    let loaded = reopened
        .open_project(&bundle_path)
        .expect("reopen unicode vproj");
    assert_eq!(loaded.meta.name, "프랙 무비 테스트");
    assert_eq!(loaded.assets.len(), 2);
}
