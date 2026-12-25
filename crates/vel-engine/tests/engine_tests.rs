use tempfile::TempDir;
use vel_engine::{EngineDirs, EngineHandle};
use vel_schema::{
    AiRoughCutSpec, ExportCodec, ExportQualityPreset, ExportRequest, ForegroundGlowConfig,
    LayerBlendMode, PlaybackQuality, ProjectSettingsPatch, Rational, TrackKind,
    VelocityStyleTemplate,
};

#[test]
fn engine_demo_auto_rough_cut_variant_swap_and_pin_lock_work_end_to_end() {
    let temp = TempDir::new().expect("tempdir");
    let dirs = EngineDirs::for_root(temp.path());
    let engine = EngineHandle::boot_headless(dirs);

    let demo = engine
        .open_playable_demo()
        .expect("demo montage should generate and open");
    assert!(
        demo.assets.len() >= 3,
        "demo should ingest video + bgm + sfx assets"
    );
    assert!(
        !demo.audio_sync.markers.is_empty(),
        "demo BGM should contain analyzed beat markers"
    );

    let first_video_clip = demo
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Video)
        .flat_map(|t| &t.clips)
        .next()
        .expect("demo video clip")
        .id
        .clone();

    let ring = engine
        .clip_variant_ring(&first_video_clip)
        .expect("demo clip should expose runner-up kill variants");
    assert!(ring.candidate_ids.len() >= 2);

    engine
        .swap_clip_variant(&first_video_clip, 1)
        .expect("variant swap should succeed");
    assert_eq!(
        engine
            .clip_variant_ring(&first_video_clip)
            .expect("ring")
            .active_variant,
        1
    );

    engine
        .apply_velocity_style(&first_video_clip, VelocityStyleTemplate::PostKillFreezeWhip)
        .expect("apply freeze-whip velocity style");

    let ref_kfs = engine
        .committed_project()
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .find(|c| c.id == first_video_clip)
        .expect("clip")
        .velocity
        .keyframes
        .clone();
    assert!(ref_kfs.len() >= 3);
    engine
        .deform_pin_locked(&first_video_clip, &ref_kfs, 1, 0.25, false)
        .expect("pin-lock bracket deformation should commit cleanly");
    engine
        .apply_easy_ease_all(&first_video_clip, 0.72)
        .expect("easy ease should apply cleanly");
    engine
        .upsert_clip_foreground_glow(
            &first_video_clip,
            ForegroundGlowConfig {
                enabled: true,
                rim_intensity: 2.2,
                bg_desaturate: 0.45,
                ..ForegroundGlowConfig::default()
            },
            false,
        )
        .expect("weapon rim glow should apply");
    engine
        .set_clip_composite(&first_video_clip, 0.95, LayerBlendMode::Normal)
        .expect("composite update");

    let proposal = engine.compile_director_prompt(
        "드롭 직전 250hz 머플하고 3d 스캔 켜줘",
        std::slice::from_ref(&first_video_clip),
    );
    assert!(!proposal.operations.is_empty());
    engine.preview_director_proposal(&proposal);
    engine
        .commit_director_proposal(&proposal)
        .expect("director commit should persist to WAL");

    let placed = engine
        .run_ai_rough_cut(AiRoughCutSpec::default())
        .expect("AI rough cut should assemble");
    assert!(placed >= 1);

    let backup = engine.create_backup_now().expect("manual backup snapshot");
    assert!(!backup.filename.is_empty());
    assert!(!engine.list_backups().is_empty());

    let updated = engine
        .update_project_settings(ProjectSettingsPatch {
            name: "Verified Frag".to_string(),
            width: 1280,
            height: 720,
            fps: Rational::FPS_60,
            bgm_bpm: 142.0,
        })
        .expect("settings update");
    assert_eq!(updated.meta.name, "Verified Frag");

    let out_mp4 = temp.path().join("verified_export.mp4");
    engine
        .export_video_blocking(ExportRequest {
            fill_frame: false,
            output_path: out_mp4.to_string_lossy().into_owned(),
            width: 640,
            height: 360,
            fps: Rational::FPS_30,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Draft,
            motion_blur_samples: 8,
            use_rife: false,
            include_audio: true,
            range: Some(vel_schema::TimeRangeUs::new(0, 1_000_000)),
        })
        .expect("real hardware export from vel-engine must succeed");
    let probed = vel_media::probe_video_file(&out_mp4).expect("exported mp4 must probe cleanly");
    assert_eq!(probed.width, 640);
    assert_eq!(probed.height, 360);
    assert!(probed.duration_us >= 800_000);

    assert!(engine.can_undo());
    assert!(engine.undo());
    assert!(engine.can_redo());
    assert!(engine.redo());

    engine.seek(500_000, PlaybackQuality::Full);
    assert_eq!(engine.current_time_us(), 500_000);
    engine.shutdown();
}
