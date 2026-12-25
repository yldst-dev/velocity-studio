use vel_schema::{
    AnchorRole, AudioFilterCurve, AudioFilterKind, AudioFilterTarget, BeatKind, BeatMarker,
    BeatPinTarget, BeatSource, Clip, ClipMarker, EffectNode, EffectParams, EngineDiagnostic,
    ExportProgressEvent, ExportRequest, FilterKeyframe, HudProtectionConfig, IngestProgressEvent,
    IpcError, LayerBlendMode, MasterAudioState, MotionBlurConfig, MotionVectorSource,
    NormalizedRect, PlaybackQuality, PlaybackState, ProjectOp, ProjectSchema, ProjectTransaction,
    Rational, TelemetrySnapshot, Track, TrackKind, VelocityConfig, VelocityEngine,
    VelocityKeyframe, VelocityPreset, VelocityStyleTemplate, VelocityTimeLut, ViewportBounds,
    bezier_area_weights, bezier_segment_area_us, deform_pin_locked_bracket, new_entity_id,
    solve_beat_pinned_velocity, total_curve_source_delta_us,
};

#[test]
fn rational_timebase_conversions_avoid_drift() {
    assert_eq!(Rational::FPS_60.frames_to_us(60), 1_000_000);
    assert_eq!(Rational::FPS_120.frames_to_us(120), 1_000_000);
    assert_eq!(Rational::FPS_240.frames_to_us(240), 1_000_000);
    assert_eq!(Rational::FPS_23_976.frames_to_us(24_000), 1_001_000_000);
    assert_eq!(Rational::FPS_60.us_to_frame_index(1_000_000), 60);
}

#[test]
fn velocity_and_motion_blur_sanitize_invariants() {
    let config = VelocityConfig {
        scene_cut_safe: true,
        enabled: true,
        engine: VelocityEngine::RifeV4,
        scene_change_threshold: 1.8,
        uhd_internal_scale: 0.2,
        preserve_audio_pitch: true,
        keyframes: vec![
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 2_000_000,
                speed: 99.0,
                handle_in: [-0.5, 0.2],
                handle_out: [1.5, -0.3],
            },
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 500_000,
                speed: 0.001,
                handle_in: [f32::NAN, 0.0],
                handle_out: [0.4, f32::INFINITY],
            },
        ],
    }
    .sanitized();

    assert_eq!(config.scene_change_threshold, 1.0);
    assert_eq!(config.uhd_internal_scale, 0.5);
    assert_eq!(config.keyframes[0].local_time_us, 500_000);
    assert_eq!(config.keyframes[0].speed, 0.05);
    assert_eq!(config.keyframes[0].handle_in[0], 0.0);
    assert_eq!(config.keyframes[0].handle_out[1], 0.0);
    assert_eq!(config.keyframes[1].speed, 20.0);
    assert_eq!(config.keyframes[1].handle_in[0], 0.0);
    assert_eq!(config.keyframes[1].handle_out[0], 1.0);

    let blur = MotionBlurConfig {
        couple_to_speed: false,
        enabled: true,
        shutter_angle: 900.0,
        blur_amount: -2.0,
        samples: 25,
        sensitivity: 1.5,
        vector_source: MotionVectorSource::WgslOpticalFlow,
        hud_protection: HudProtectionConfig {
            enabled: true,
            static_threshold: 2.0,
            preset_zones: vec![NormalizedRect::new(0.8, 0.8, 0.5, 0.5)],
        },
    }
    .sanitized();

    assert_eq!(blur.shutter_angle, 720.0);
    assert_eq!(blur.blur_amount, 0.0);
    assert_eq!(blur.samples, 32);
    assert_eq!(blur.sensitivity, 1.0);
    assert_eq!(blur.hud_protection.static_threshold, 1.0);
    assert!((blur.hud_protection.preset_zones[0].width - 0.2).abs() < 1e-5);
}

#[test]
fn playback_end_covers_background_music() {
    let mut project = ProjectSchema::new("Tail", 1920, 1080, Rational::FPS_60);
    assert_eq!(project.playback_end_us(), 0);
    let bgm: vel_schema::MediaAsset = serde_json::from_value(serde_json::json!({
        "id": "bgm", "name": "bgm", "kind": "Audio", "storage_mode": "LeaveInPlace",
        "original_path": "/bgm.wav", "bundle_rel_path": null, "proxy_rel_path": null,
        "waveform_rel_path": null, "content_hash_xxh3": "", "file_size_bytes": 0,
        "duration_us": 9_000_000, "width": null, "height": null, "fps": null,
        "is_vfr": false, "proxy_status": "None", "is_offline": false,
        "corrupt_intervals": []
    }))
    .unwrap();
    project.assets.insert(bgm.id.clone(), bgm);
    project.audio_sync.bgm_asset_id = Some("bgm".to_string());
    project.audio_sync.offset_us = 500_000;
    assert_eq!(project.timeline_end_us(), 0);
    assert_eq!(project.playback_end_us(), 9_500_000);
}

#[test]
fn project_transaction_and_roundtrip_work() {
    let mut project = ProjectSchema::new("Montage Test", 1920, 1080, Rational::FPS_60);
    let video_track_id = project.tracks[1].id.clone();
    let clip_id = new_entity_id();

    let clip = Clip {
        id: clip_id.clone(),
        asset_id: None,
        name: "Ace Clip".to_string(),
        timeline_start_us: 1_000_000,
        duration_us: 4_000_000,
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: vec![EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::PunchZoom {
                scale: 1.18,
                anchor_x: 0.5,
                anchor_y: 0.5,
                attack_ms: 40,
                release_ms: 180,
            },
            beat_binding: None,
        }],
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    };

    let tx = ProjectTransaction {
        seq: 1,
        label: "Add clip and beat marker".to_string(),
        operations: vec![
            ProjectOp::UpsertClip {
                track_id: video_track_id,
                clip,
            },
            ProjectOp::UpsertBeatMarker {
                marker: BeatMarker {
                    id: new_entity_id(),
                    time_us: 1_500_000,
                    kind: BeatKind::Kick,
                    energy: 0.92,
                    source: BeatSource::AutoFft,
                },
            },
        ],
    };

    tx.apply(&mut project);
    assert_eq!(project.last_seq, 1);
    assert!(project.find_clip(&clip_id).is_some());
    assert_eq!(project.audio_sync.markers.len(), 1);

    let json = serde_json::to_string(&project).expect("serialize project");
    let decoded: ProjectSchema = serde_json::from_str(&json).expect("deserialize project");
    assert_eq!(decoded, project);
}

#[test]
fn core_schema_and_event_types_roundtrip_serde_cleanly() {
    let project = ProjectSchema::new("Serde Roundtrip", 1920, 1080, Rational::FPS_60);
    let tx = ProjectTransaction {
        seq: 1,
        label: "noop".to_string(),
        operations: Vec::new(),
    };
    let preset = VelocityPreset {
        schema_version: 1,
        name: "Default".to_string(),
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: vec![EffectNode {
            id: new_entity_id(),
            enabled: true,
            params: EffectParams::PunchZoom {
                scale: 1.15,
                anchor_x: 0.5,
                anchor_y: 0.5,
                attack_ms: 40,
                release_ms: 140,
            },
            beat_binding: None,
        }],
    };
    let diag = EngineDiagnostic::vfr_detected(new_entity_id(), "clip.mp4");
    let vp = ViewportBounds {
        x: 0.0,
        y: 0.0,
        width: 1280.0,
        height: 720.0,
        device_pixel_ratio: 2.0,
    };
    let req = ExportRequest {
        output_path: "out.mp4".to_string(),
        width: 1920,
        height: 1080,
        fps: Rational::FPS_60,
        codec: Default::default(),
        quality: Default::default(),
        use_rife: true,
        motion_blur_samples: 16,
        include_audio: true,
        range: None,
        fill_frame: false,
    };
    let ingest_ev = IngestProgressEvent::Started { total_files: 2 };
    let export_ev = ExportProgressEvent::Cancelled {};
    let telemetry = TelemetrySnapshot {
        gpu_name: "Apple M".to_string(),
        backend: "Metal".to_string(),
        vram_used_mb: 128,
        vram_budget_mb: 2048,
        frame_time_ms: 2.5,
        active_engine: VelocityEngine::RifeV4,
        playback_time_us: 0,
        playback_state: PlaybackState::Stopped,
        render_cache_bytes: 0,
    };
    let master = MasterAudioState {
        volume: 1.0,
        muted: false,
    };
    let err = IpcError::new("E", "msg");

    assert_eq!(
        serde_json::from_str::<ProjectSchema>(&serde_json::to_string(&project).unwrap()).unwrap(),
        project
    );
    assert_eq!(
        serde_json::from_str::<ProjectTransaction>(&serde_json::to_string(&tx).unwrap()).unwrap(),
        tx
    );
    assert_eq!(
        serde_json::from_str::<VelocityPreset>(&serde_json::to_string(&preset).unwrap()).unwrap(),
        preset
    );
    assert_eq!(
        serde_json::from_str::<EngineDiagnostic>(&serde_json::to_string(&diag).unwrap()).unwrap(),
        diag
    );
    assert_eq!(
        serde_json::from_str::<ViewportBounds>(&serde_json::to_string(&vp).unwrap()).unwrap(),
        vp
    );
    assert_eq!(
        serde_json::from_str::<ExportRequest>(&serde_json::to_string(&req).unwrap()).unwrap(),
        req
    );
    assert_eq!(
        serde_json::from_str::<IngestProgressEvent>(&serde_json::to_string(&ingest_ev).unwrap())
            .unwrap(),
        ingest_ev
    );
    assert_eq!(
        serde_json::from_str::<ExportProgressEvent>(&serde_json::to_string(&export_ev).unwrap())
            .unwrap(),
        export_ev
    );
    assert_eq!(
        serde_json::from_str::<TelemetrySnapshot>(&serde_json::to_string(&telemetry).unwrap())
            .unwrap(),
        telemetry
    );
    assert_eq!(
        serde_json::from_str::<MasterAudioState>(&serde_json::to_string(&master).unwrap()).unwrap(),
        master
    );
    assert_eq!(
        serde_json::from_str::<LayerBlendMode>(
            &serde_json::to_string(&LayerBlendMode::Add).unwrap()
        )
        .unwrap(),
        LayerBlendMode::Add
    );
    assert_eq!(
        serde_json::from_str::<PlaybackQuality>(
            &serde_json::to_string(&PlaybackQuality::Full).unwrap()
        )
        .unwrap(),
        PlaybackQuality::Full
    );
    assert_eq!(
        serde_json::from_str::<IpcError>(&serde_json::to_string(&err).unwrap()).unwrap(),
        err
    );
}

#[test]
fn layer_stack_and_audio_ops_apply_cleanly() {
    let mut project = ProjectSchema::new("Layer Stack Test", 1920, 1080, Rational::FPS_60);
    let v1_id = project.tracks[1].id.clone();
    let v2_id = new_entity_id();
    let clip_id = new_entity_id();

    let tx = ProjectTransaction {
        seq: 1,
        label: "Add V2 above V1 and set audio/composite".to_string(),
        operations: vec![
            ProjectOp::InsertTrack {
                index: 0,
                track: Track {
                    solo: false,
                    id: v2_id.clone(),
                    name: "Video 2".to_string(),
                    kind: TrackKind::Video,
                    muted: false,
                    audio_muted: false,
                    volume_db: 0.0,
                    locked: false,
                    clips: Vec::new(),
                },
            },
            ProjectOp::UpsertClip {
                track_id: v2_id.clone(),
                clip: Clip {
                    id: clip_id.clone(),
                    asset_id: None,
                    name: "Overlay".to_string(),
                    timeline_start_us: 0,
                    duration_us: 1_000_000,
                    source_in_us: 0,
                    velocity: VelocityConfig::default(),
                    motion_blur: MotionBlurConfig::default(),
                    effects: Vec::new(),
                    volume_db: 0.0,
                    muted: false,
                    audio_muted: false,
                    opacity: 1.0,
                    blend_mode: LayerBlendMode::Normal,
                    markers: Vec::new(),
                    anchors: Vec::new(),
                    beat_pins: Vec::new(),
                    connected_to_beat_id: None,
                    adjust: Default::default(),
                },
            },
            ProjectOp::UpsertClipMarker {
                clip_id: clip_id.clone(),
                marker: ClipMarker {
                    id: "cm-1".to_string(),
                    local_time_us: 250_000,
                    label: "Kill".to_string(),
                    color: "#F5AA2F".to_string(),
                },
            },
            ProjectOp::SetTrackAudio {
                track_id: v1_id.clone(),
                volume_db: -6.0,
                audio_muted: true,
            },
            ProjectOp::SetClipAudio {
                clip_id: clip_id.clone(),
                volume_db: 3.5,
                audio_muted: true,
            },
            ProjectOp::SetClipComposite {
                clip_id: clip_id.clone(),
                opacity: 0.55,
                blend_mode: LayerBlendMode::Screen,
            },
            ProjectOp::ReorderTrack {
                track_id: v2_id.clone(),
                to_index: 2,
            },
        ],
    };

    tx.apply(&mut project);
    assert_eq!(project.tracks[2].id, v2_id);
    let v1 = project.tracks.iter().find(|t| t.id == v1_id).unwrap();
    assert!(v1.audio_muted);
    assert!((v1.volume_db - (-6.0)).abs() < 1e-4);
    let clip = project.find_clip(&clip_id).unwrap();
    assert!(clip.audio_muted);
    assert!(!clip.muted);
    assert!((clip.volume_db - 3.5).abs() < 1e-4);
    assert!((clip.opacity - 0.55).abs() < 1e-4);
    assert_eq!(clip.blend_mode, LayerBlendMode::Screen);
    assert_eq!(clip.markers.len(), 1);
    assert_eq!(clip.markers[0].local_time_us, 250_000);

    let remove_marker_tx = ProjectTransaction {
        seq: 2,
        label: "Remove clip marker".to_string(),
        operations: vec![ProjectOp::RemoveClipMarker {
            clip_id: clip_id.clone(),
            marker_id: "cm-1".to_string(),
        }],
    };
    remove_marker_tx.apply(&mut project);
    assert!(project.find_clip(&clip_id).unwrap().markers.is_empty());

    let remove_tx = ProjectTransaction {
        seq: 3,
        label: "Remove V2".to_string(),
        operations: vec![ProjectOp::RemoveTrack {
            track_id: v2_id.clone(),
        }],
    };
    remove_tx.apply(&mut project);
    assert!(!project.tracks.iter().any(|t| t.id == v2_id));
}

#[test]
fn closed_form_bezier_area_and_beat_pinned_solver_have_zero_drift() {
    for (x1, x2) in [(0.33, 0.67), (0.85, 0.15), (0.95, 0.05), (0.1, 0.9)] {
        let w = bezier_area_weights(x1, x2);
        let sum: f64 = w.iter().sum();
        assert!((sum - 1.0).abs() < 1e-12);
        assert!(w.iter().all(|&wi| wi > 0.0));
    }

    let k0 = VelocityKeyframe {
        id: "a".to_string(),
        local_time_us: 0,
        speed: 4.2,
        handle_in: [0.33, 0.0],
        handle_out: [0.85, 0.0],
    };
    let k1 = VelocityKeyframe {
        id: "b".to_string(),
        local_time_us: 1_000_000,
        speed: 0.14,
        handle_in: [0.85, 0.0],
        handle_out: [0.33, 0.0],
    };
    let analytic = bezier_segment_area_us(&k0, &k1);
    let cfg = VelocityConfig {
        enabled: true,
        engine: VelocityEngine::WgslOpticalFlow,
        keyframes: vec![k0, k1],
        ..VelocityConfig::default()
    };
    let lut = VelocityTimeLut::build(&cfg, 1_000_000, 0, Rational::FPS_120);
    assert!((lut.total_source_span_us() - analytic).abs() < 1.0);

    let targets = vec![
        BeatPinTarget {
            beat_marker_id: Some("beat-1".to_string()),
            local_time_us: 1_100_000,
            source_time_us: 2_800_000,
            role: AnchorRole::KillImpact,
            label: "Kill 1".to_string(),
        },
        BeatPinTarget {
            beat_marker_id: Some("beat-2".to_string()),
            local_time_us: 2_300_000,
            source_time_us: 4_100_000,
            role: AnchorRole::KillImpact,
            label: "Kill 2".to_string(),
        },
    ];

    for style in [
        VelocityStyleTemplate::PreKillSlowDip,
        VelocityStyleTemplate::PostKillFreezeWhip,
        VelocityStyleTemplate::DoubleTapBounce,
        VelocityStyleTemplate::ConstantFlowRamp,
        VelocityStyleTemplate::SpeedRampMatchCut,
    ] {
        let plan = solve_beat_pinned_velocity(
            3_200_000,
            10_000_000,
            &targets,
            style,
            VelocityEngine::RifeV4,
            0.08,
            6.0,
        );
        assert!(
            plan.max_pin_error_us < 2.0,
            "style {:?} pin error too large: {}",
            style,
            plan.max_pin_error_us
        );
        let solved_lut = VelocityTimeLut::build(
            &plan.velocity,
            3_200_000,
            plan.source_in_us,
            Rational::FPS_120,
        );
        for pin in &plan.pins {
            let sampled = solved_lut.sample(pin.local_time_us).source_time_us;
            assert!(
                (sampled - pin.source_time_us as f64).abs() < 5.0,
                "style {:?} LUT drift at pin {}: {} vs {}",
                style,
                pin.local_time_us,
                sampled,
                pin.source_time_us
            );
        }
    }
}

#[test]
fn pin_lock_waterfill_deform_and_lut_patch_keep_exact_beat_sync() {
    let targets = vec![BeatPinTarget {
        beat_marker_id: Some("drop-1".to_string()),
        local_time_us: 1_500_000,
        source_time_us: 3_000_000,
        role: AnchorRole::KillImpact,
        label: "Drop Kill".to_string(),
    }];
    let plan = solve_beat_pinned_velocity(
        2_500_000,
        10_000_000,
        &targets,
        VelocityStyleTemplate::PreKillSlowDip,
        VelocityEngine::WgslOpticalFlow,
        0.08,
        6.0,
    );
    let pin = &plan.pins[0];
    let mut lut = VelocityTimeLut::build(
        &plan.velocity,
        2_500_000,
        plan.source_in_us,
        Rational::FPS_120,
    );
    let before_pin_s = lut.sample(pin.local_time_us).source_time_us;

    let mut working = plan.velocity.keyframes.clone();
    let res = deform_pin_locked_bracket(
        &plan.velocity.keyframes,
        &mut working,
        &plan.pins,
        2,
        0.09,
        0.08,
        6.0,
    )
    .expect("deform bracket");
    assert!(res.residual_error_us < 1.0);
    let after_area = total_curve_source_delta_us(&working, 0, pin.local_time_us);
    assert!(((plan.source_in_us as f64 + after_area) - before_pin_s).abs() < 1.5);

    let mut updated_cfg = plan.velocity.clone();
    updated_cfg.keyframes = working;
    lut.patch_bracket(&updated_cfg, res.bracket_start_us, res.bracket_end_us);
    let patched_s = lut.sample(pin.local_time_us).source_time_us;
    assert!((patched_s - before_pin_s).abs() < 2.0);

    let curve = AudioFilterCurve {
        id: "muffle-1".to_string(),
        name: "Pre-Drop Muffle".to_string(),
        enabled: true,
        kind: AudioFilterKind::LowPassSvf,
        target: AudioFilterTarget::BgmBus,
        keyframes: vec![
            FilterKeyframe {
                id: "f0".to_string(),
                time_us: 1_000_000,
                cutoff_hz: 250.0,
                resonance_q: 0.9,
                wet_mix: 1.0,
                gain_db: 0.0,
            },
            FilterKeyframe {
                id: "f1".to_string(),
                time_us: 2_000_000,
                cutoff_hz: 20_000.0,
                resonance_q: 0.7,
                wet_mix: 0.0,
                gain_db: 0.0,
            },
        ],
    };
    let mid = curve.evaluate(1_500_000).expect("mid eval");
    assert!((mid.cutoff_hz - (250.0f32 * 20_000.0).sqrt()).abs() < 2.0);
}

#[test]
fn velocity_solver_and_lut_resist_nan_inf_and_zero_dt() {
    let w = bezier_area_weights(f64::NAN, f64::INFINITY);
    assert!(w.iter().all(|v| v.is_finite()));
    assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-6);

    let k_bad = VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: 100_000,
        speed: f32::NAN,
        handle_in: [f32::INFINITY, f32::NAN],
        handle_out: [f32::NEG_INFINITY, f32::INFINITY],
    };
    let k_zero_dt = VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: 100_000,
        speed: 20.0,
        handle_in: [0.33, 0.0],
        handle_out: [0.33, 0.0],
    };
    assert_eq!(bezier_segment_area_us(&k_bad, &k_zero_dt), 0.0);

    let k_end = VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: 2_000_000,
        speed: f32::INFINITY,
        handle_in: [f32::NAN, f32::NEG_INFINITY],
        handle_out: [0.0, 0.0],
    };
    let area = bezier_segment_area_us(&k_bad, &k_end);
    assert!(area.is_finite() && area > 0.0);

    let cfg = VelocityConfig {
        enabled: true,
        keyframes: vec![k_bad, k_zero_dt, k_end],
        ..VelocityConfig::default()
    };
    let lut = VelocityTimeLut::build(&cfg, 2_000_000, 0, Rational::FPS_240);
    let mut prev_s = -1.0f64;
    for t in (0..=2_000_000).step_by(50_000) {
        let s = lut.sample(t);
        assert!(s.source_time_us.is_finite());
        assert!(s.instant_speed.is_finite() && s.instant_speed >= 0.05);
        assert!(s.phase.is_finite() && (0.0..=1.0).contains(&s.phase));
        assert!(s.source_time_us >= prev_s);
        prev_s = s.source_time_us;
    }
}

#[test]
fn seeded_fuzz_bezier_pin_lock_and_lut_invariants() {
    struct Rng(u64);
    impl Rng {
        fn u64(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn f64(&mut self, lo: f64, hi: f64) -> f64 {
            let u = (self.u64() >> 11) as f64 / ((1u64 << 53) as f64);
            lo + u * (hi - lo)
        }
    }
    let mut rng = Rng(0x5EED_CAFE_1234_9876);

    for case in 0..400usize {
        let dur_us = 100_000 + (rng.u64() % 8_000_000);
        let kf_count = 2 + (rng.u64() % 10) as usize;
        let mut kfs = Vec::with_capacity(kf_count);
        for i in 0..kf_count {
            let t = if i == 0 {
                0
            } else if i + 1 == kf_count {
                dur_us
            } else {
                rng.u64() % (dur_us + 1)
            };
            let speed = match rng.u64() % 16 {
                0 => 0.05,
                1 => 20.0,
                2 if case.is_multiple_of(17) => f32::NAN,
                3 if case.is_multiple_of(19) => f32::INFINITY,
                _ => rng.f64(0.05, 8.0) as f32,
            };
            let hi_x = rng.f64(-0.5, 1.5) as f32;
            let hi_y = rng.f64(-4.0, 4.0) as f32;
            let ho_x = rng.f64(-0.5, 1.5) as f32;
            let ho_y = rng.f64(-4.0, 4.0) as f32;
            kfs.push(VelocityKeyframe {
                id: format!("k{i}"),
                local_time_us: t,
                speed,
                handle_in: [hi_x, hi_y],
                handle_out: [ho_x, ho_y],
            });
        }
        let cfg = VelocityConfig {
            enabled: true,
            keyframes: kfs,
            ..VelocityConfig::default()
        }
        .sanitized();
        let lut = VelocityTimeLut::build(&cfg, dur_us, 50_000, Rational::FPS_60);
        let mut prev_src = 0.0f64;
        for step in 0..=24u64 {
            let t = dur_us * step / 24;
            let sample = lut.sample(t);
            assert!(
                sample.source_time_us.is_finite(),
                "case {case} non-finite source_time_us"
            );
            assert!(
                sample.instant_speed.is_finite() && (0.05..=20.0).contains(&sample.instant_speed),
                "case {case} bad speed {}",
                sample.instant_speed
            );
            assert!(
                sample.source_time_us + 1e-3 >= prev_src,
                "case {case} non-monotonic source_time_us: {} < {prev_src}",
                sample.source_time_us
            );
            prev_src = sample.source_time_us;
        }
        let direct_total = total_curve_source_delta_us(&cfg.keyframes, 0, dur_us);
        assert!(direct_total.is_finite() && direct_total >= 0.0);
    }

    let styles = [
        VelocityStyleTemplate::PreKillSlowDip,
        VelocityStyleTemplate::PostKillFreezeWhip,
        VelocityStyleTemplate::DoubleTapBounce,
        VelocityStyleTemplate::ConstantFlowRamp,
        VelocityStyleTemplate::SpeedRampMatchCut,
    ];
    for case in 0..150usize {
        let dur_us = 400_000 + (rng.u64() % 4_000_000);
        let asset_dur = dur_us.saturating_mul(3);
        let pin_count = 1 + (rng.u64() % 3) as usize;
        let mut pins = Vec::with_capacity(pin_count);
        let mut cur_src = 200_000 + (rng.u64() % 400_000);
        for p in 0..pin_count {
            let local_us = dur_us * (p as u64 + 1) / (pin_count as u64 + 1);
            cur_src = cur_src.saturating_add(180_000 + (rng.u64() % 900_000));
            pins.push(BeatPinTarget {
                beat_marker_id: None,
                local_time_us: local_us,
                source_time_us: cur_src.min(asset_dur.saturating_sub(100_000)),
                role: AnchorRole::KillImpact,
                label: format!("p{p}"),
            });
        }
        let style = styles[case % styles.len()];
        let solved = solve_beat_pinned_velocity(
            dur_us,
            asset_dur,
            &pins,
            style,
            VelocityEngine::RifeV4,
            0.08,
            6.5,
        );
        let lut = VelocityTimeLut::build(
            &solved.velocity,
            dur_us,
            solved.source_in_us,
            Rational::FPS_60,
        );
        let mut prev_s = 0.0f64;
        for step in 0..=16u64 {
            let s = lut.sample(dur_us * step / 16);
            assert!(s.source_time_us.is_finite() && s.source_time_us + 1e-3 >= prev_s);
            prev_s = s.source_time_us;
        }
        if solved.velocity.keyframes.len() >= 3 {
            let reference = solved.velocity.keyframes.clone();
            let mut working = reference.clone();
            let orig_area = total_curve_source_delta_us(&reference, 0, dur_us);
            if deform_pin_locked_bracket(&reference, &mut working, &solved.pins, 1, 0.35, 0.08, 6.5)
                .is_some()
            {
                let new_area = total_curve_source_delta_us(&working, 0, dur_us);
                assert!(
                    new_area.is_finite() && (new_area - orig_area).abs() <= 25_000.0,
                    "case {case} pin-lock drift: orig={orig_area} new={new_area}"
                );
            }
        }
        let twix = vel_schema::solve_auto_twixtor_kill_take(
            dur_us,
            asset_dur,
            &pins,
            &vel_schema::AutoTwixtorKillConfig::default(),
        );
        assert!(twix.velocity.keyframes.iter().all(|k| k.speed.is_finite()));
        let fp = vel_schema::solve_flow_pulse_footage(
            dur_us,
            vel_schema::TimeRangeUs::new(100_000, asset_dur.clamp(500_000, 2_500_000)),
            &vel_schema::FlowPulseConfig::default(),
        );
        assert!(fp.velocity.keyframes.iter().all(|k| k.speed.is_finite()));
    }
}

#[test]
fn schema_edge_guards_resist_nan_inf_zero_dt_and_large_waterfill() {
    let dup_track = vel_schema::ParamTrack {
        param: vel_schema::ClipParam::Opacity,
        keyframes: vec![
            vel_schema::ParamKeyframe {
                local_time_us: 100_000,
                value: 50.0,
            },
            vel_schema::ParamKeyframe {
                local_time_us: 100_000,
                value: 80.0,
            },
        ],
    };
    let v = dup_track.value_at(100_000).expect("value");
    assert!(v.is_finite());
    let shifted = dup_track.shifted(i64::MIN);
    assert!(shifted.keyframes.len() <= 1);

    assert_eq!(Rational::FPS_60.locate_frame(f64::INFINITY), (0, 0.0));
    assert_eq!(Rational::FPS_60.locate_frame(f64::NAN), (0, 0.0));
    assert_eq!(Rational::FPS_60.frames_to_us(u64::MAX), u64::MAX);

    let lut = VelocityTimeLut::build(
        &VelocityConfig::default(),
        2_000_000,
        500_000,
        Rational::FPS_60,
    );
    assert_eq!(lut.source_time_at(f64::INFINITY), 500_000.0);
    assert_eq!(lut.source_time_at(f64::NAN), 500_000.0);

    let d = 24usize;
    let z0 = vec![1.0; d];
    let g = vec![100_000.0; d];
    let omega = vec![1.0; d];
    let lo = vec![0.1; d];
    let hi = vec![4.0; d];
    let mut out = vec![0.0; d];
    let target = 50.0 * 100_000.0;
    let achieved = vel_schema::solve_bracket_waterfill(&z0, &g, &omega, &lo, &hi, target, &mut out);
    assert!(achieved.is_finite());
    assert!(
        out.iter()
            .all(|x| x.is_finite() && *x >= 0.1 - 1e-6 && *x <= 4.0 + 1e-6)
    );
    let nan_out =
        vel_schema::solve_bracket_waterfill(&z0, &g, &omega, &lo, &hi, f64::NAN, &mut out);
    assert!(nan_out.is_finite());

    let curve = vel_schema::AudioFilterCurve {
        id: "c1".to_string(),
        name: "bad".to_string(),
        enabled: true,
        kind: vel_schema::AudioFilterKind::LowPassSvf,
        target: vel_schema::AudioFilterTarget::BgmBus,
        keyframes: vec![
            vel_schema::FilterKeyframe {
                id: "k1".to_string(),
                time_us: 0,
                cutoff_hz: f32::NAN,
                resonance_q: f32::INFINITY,
                wet_mix: f32::NAN,
                gain_db: f32::NEG_INFINITY,
            },
            vel_schema::FilterKeyframe {
                id: "k2".to_string(),
                time_us: 1_000_000,
                cutoff_hz: 300.0,
                resonance_q: 1.0,
                wet_mix: 1.0,
                gain_db: -3.0,
            },
        ],
    };
    let eval = curve.evaluate(500_000).expect("eval");
    assert!(eval.cutoff_hz.is_finite() && eval.resonance_q.is_finite());
    assert!(eval.wet_mix.is_finite() && eval.gain_db.is_finite());

    let bad_vp = vel_schema::ViewportBounds {
        x: f64::NAN,
        y: f64::NEG_INFINITY,
        width: f64::INFINITY,
        height: 100.0,
        device_pixel_ratio: 2.0,
    };
    assert_eq!(bad_vp.physical_rect(), (0, 0, 0, 200));

    let extreme_vel = VelocityConfig {
        enabled: true,
        keyframes: vec![
            VelocityKeyframe::linear(0, 0.5),
            VelocityKeyframe::linear(1_000_000, 2.5),
        ],
        ..VelocityConfig::default()
    };
    let huge_lut = VelocityTimeLut::build(&extreme_vel, u64::MAX, 0, Rational::FPS_60);
    assert!(huge_lut.sample(u64::MAX).source_time_us.is_finite());

    let partial_lut = VelocityTimeLut::build(&extreme_vel, 10_500, 100, Rational::FPS_60);
    let at_mid = partial_lut.sample(10_250).source_time_us;
    let at_mid_exact = partial_lut.source_time_at(10_250.0);
    assert!((at_mid - at_mid_exact).abs() < 1e-6);
    let at_end = partial_lut.sample(10_500).source_time_us;
    let expected_end = 100.0 + partial_lut.total_source_span_us();
    assert!((at_end - expected_end).abs() < 1e-6);
    let short_lut = VelocityTimeLut::build(&extreme_vel, 500, 0, Rational::FPS_60);
    assert!((short_lut.sample(500).source_time_us - short_lut.total_source_span_us()).abs() < 1e-6);
    assert!((short_lut.sample(250).source_time_us - short_lut.source_time_at(250.0)).abs() < 1e-6);

    let kfs = vec![
        VelocityKeyframe::linear(0, 1.0),
        VelocityKeyframe::linear(500_000, 0.5),
        VelocityKeyframe::linear(1_000_000, 2.0),
    ];
    let mut working = kfs.clone();
    assert!(deform_pin_locked_bracket(&kfs, &mut working, &[], 0, 1.5, 0.1, 5.0).is_none());
    assert!(deform_pin_locked_bracket(&kfs, &mut working, &[], 2, 1.5, 0.1, 5.0).is_none());

    let extreme_pin = BeatPinTarget {
        beat_marker_id: None,
        local_time_us: u64::MAX,
        source_time_us: 100_000,
        role: AnchorRole::KillImpact,
        label: "max".to_string(),
    };
    let solved = solve_beat_pinned_velocity(
        2_000_000,
        4_000_000,
        std::slice::from_ref(&extreme_pin),
        VelocityStyleTemplate::PostKillFreezeWhip,
        VelocityEngine::RifeV4,
        0.1,
        5.0,
    );
    assert!(solved.pins.is_empty());
    let twix = vel_schema::solve_auto_twixtor_kill_take(
        2_000_000,
        4_000_000,
        &[extreme_pin],
        &vel_schema::AutoTwixtorKillConfig::default(),
    );
    assert!(twix.pins.is_empty());

    let mut project = ProjectSchema::new("LinkedPinSync", 1920, 1080, Rational::FPS_60);
    let vid = Clip {
        id: "v1".to_string(),
        asset_id: Some("asset-1".to_string()),
        name: "clip".to_string(),
        timeline_start_us: 100_000,
        duration_us: 2_000_000,
        source_in_us: 500_000,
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
    let mut aud = vid.clone();
    aud.id = "v1-audio".to_string();
    project.tracks[1].clips.push(vid);
    project.tracks[2].clips.push(aud);

    let solved_vel = VelocityConfig {
        enabled: true,
        keyframes: vec![
            VelocityKeyframe::linear(0, 2.0),
            VelocityKeyframe::linear(2_000_000, 0.5),
        ],
        ..VelocityConfig::default()
    };
    ProjectTransaction {
        seq: 1,
        label: "pin sync".to_string(),
        operations: vec![
            ProjectOp::SetClipAnchorsAndPins {
                clip_id: "v1".to_string(),
                anchors: Vec::new(),
                beat_pins: Vec::new(),
                solved_velocity: solved_vel.clone(),
                solved_source_in_us: 900_000,
            },
            ProjectOp::SetAudioBeatTrack {
                audio_sync: vel_schema::AudioBeatTrack {
                    bpm: f32::NAN,
                    volume_db: f32::INFINITY,
                    sfx_punch_gain: f32::NEG_INFINITY,
                    markers: vec![BeatMarker {
                        id: "m1".to_string(),
                        time_us: 500_000,
                        kind: BeatKind::Kick,
                        energy: f32::NAN,
                        source: BeatSource::Manual,
                    }],
                    ..vel_schema::AudioBeatTrack::default()
                },
            },
            ProjectOp::UpsertBeatMarker {
                marker: BeatMarker {
                    id: "m2".to_string(),
                    time_us: 1_000_000,
                    kind: BeatKind::Drop,
                    energy: f32::INFINITY,
                    source: BeatSource::Manual,
                },
            },
        ],
    }
    .apply(&mut project);

    let aud_after = project.find_clip("v1-audio").expect("linked audio");
    assert_eq!(aud_after.source_in_us, 900_000);
    assert!(aud_after.velocity.enabled);
    assert_eq!(aud_after.velocity.keyframes.len(), 2);
    assert_eq!(project.audio_sync.bpm, 0.0);
    assert_eq!(project.audio_sync.volume_db, 0.0);
    assert_eq!(project.audio_sync.sfx_punch_gain, 0.0);
    assert!(
        project
            .audio_sync
            .markers
            .iter()
            .all(|m| m.energy.is_finite() && (0.0..=1.0).contains(&m.energy))
    );
}
