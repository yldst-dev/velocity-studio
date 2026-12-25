use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use vel_ai::{
    FrameFlowSample, KillGapKind, PlacementRole, all_catalog_licenses_are_permissive,
    assemble_ai_rough_cut, assemble_auto_twixtor_choreography, assign_clips_ot_beam_dp,
    build_virtual_beat_track, classify_clip_role, compile_director_prompt_offline,
    detect_combat_audio_transients, detect_weapon_bounce_before_kill,
    extract_best_footage_segments, partition_kill_takes, scan_vod_highlights_multimodal,
    select_continuous_beat_span, sinkhorn_dual_potentials,
};
use vel_schema::{
    AiRoughCutSpec, AnchorRole, AssetStorageMode, AudioBeatTrack, AutoTwixtorKillConfig, BeatKind,
    BeatMarker, BeatPinTarget, BeatSource, ClipRole, FlowPulseConfig, FootageSegment, GameProfile,
    HighlightCandidate, HighlightEventKind, HighlightSource, MediaAsset, MediaKind, ProjectSchema,
    ProjectTransaction, ProxyStatus, Rational, SongSection, SongSectionKind, TimeRangeUs,
    VelocityStyleTemplate, VelocityTimeLut, WeaponClass, solve_auto_twixtor_kill_take,
    solve_flow_pulse_footage, total_curve_source_delta_us,
};

fn mock_candidate(
    id: &str,
    excitement: f32,
    weapon: WeaponClass,
    streak: u8,
) -> HighlightCandidate {
    HighlightCandidate {
        id: id.to_string(),
        asset_id: "vid-1".to_string(),
        source_time_us: 4_000_000,
        flick_start_us: 3_750_000,
        shot_impact_us: 4_000_000,
        kill_confirm_us: 4_065_000,
        window_us: TimeRangeUs {
            start_us: 2_400_000,
            end_us: 5_000_000,
        },
        kind: if streak >= 2 {
            HighlightEventKind::MultiKill { streak }
        } else {
            HighlightEventKind::Kill
        },
        weapon,
        confidence: 0.9,
        excitement,
        flick_velocity_score: 0.7,
        audio_transient_score: 0.8,
        entry_flow_xy: [4.0, 0.0],
        exit_flow_xy: [4.0, 0.0],
        focus_uv: [0.5, 0.5],
        source: HighlightSource::MultiModalAi,
        accepted: true,
        weapon_bounce_us: None,
    }
}

#[test]
fn model_catalog_blocks_all_gpl_and_non_commercial_licenses() {
    assert!(all_catalog_licenses_are_permissive());
}

#[test]
fn sinkhorn_ot_beam_dp_assigns_unique_clips_and_places_ace_on_drop() {
    let cands = vec![
        mock_candidate("c_low_1", 0.25, WeaponClass::InspectMovement, 1),
        mock_candidate("c_mid_1", 0.52, WeaponClass::OneTapRifle, 1),
        mock_candidate("c_ace_drop", 0.98, WeaponClass::SniperHeavy, 4),
        mock_candidate("c_mid_2", 0.58, WeaponClass::SmgShotgun, 1),
        mock_candidate("c_alt_1", 0.62, WeaponClass::OneTapRifle, 2),
        mock_candidate("c_alt_2", 0.48, WeaponClass::OneTapRifle, 1),
    ];

    let mut project = ProjectSchema::new("Montage", 1920, 1080, Rational::FPS_60);
    project.assets.insert(
        "vid-1".to_string(),
        MediaAsset {
            id: "vid-1".to_string(),
            name: "gameplay.mp4".to_string(),
            kind: MediaKind::Video,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: "/tmp/gameplay.mp4".to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: String::new(),
            file_size_bytes: 0,
            duration_us: 12_000_000,
            width: Some(1920),
            height: Some(1080),
            fps: Some(Rational::FPS_60),
            is_vfr: false,
            proxy_status: ProxyStatus::None,
            is_offline: false,
            corrupt_intervals: Vec::new(),
            game_profile: None,
            highlights: cands.clone(),
            clip_role: ClipRole::Auto,
            footage_segments: Vec::new(),
            scene_cuts_us: Vec::new(),
        },
    );
    project.audio_sync = AudioBeatTrack {
        sync: Default::default(),
        bgm_asset_id: None,
        offset_us: 0,
        bpm: 128.0,
        markers: vec![
            BeatMarker {
                id: "b1".to_string(),
                time_us: 1_500_000,
                kind: BeatKind::Kick,
                energy: 0.4,
                source: BeatSource::AutoFft,
            },
            BeatMarker {
                id: "b2".to_string(),
                time_us: 3_500_000,
                kind: BeatKind::Kick,
                energy: 0.6,
                source: BeatSource::AutoFft,
            },
            BeatMarker {
                id: "b3".to_string(),
                time_us: 5_500_000,
                kind: BeatKind::Drop,
                energy: 0.99,
                source: BeatSource::AutoFft,
            },
        ],
        volume_db: 0.0,
        muted: false,
        sections: vec![
            SongSection {
                id: "s1".to_string(),
                range_us: TimeRangeUs {
                    start_us: 0,
                    end_us: 2_500_000,
                },
                kind: SongSectionKind::Intro,
                energy: 0.25,
                bar_count: 1,
            },
            SongSection {
                id: "s2".to_string(),
                range_us: TimeRangeUs {
                    start_us: 2_500_000,
                    end_us: 4_500_000,
                },
                kind: SongSectionKind::PreDropBuild,
                energy: 0.55,
                bar_count: 1,
            },
            SongSection {
                id: "s3".to_string(),
                range_us: TimeRangeUs {
                    start_us: 4_500_000,
                    end_us: 7_500_000,
                },
                kind: SongSectionKind::Drop,
                energy: 0.98,
                bar_count: 2,
            },
        ],
        filter_curves: Vec::new(),
        ..AudioBeatTrack::default()
    };

    let spec = AiRoughCutSpec {
        auto_depth_scan: true,
        ..AiRoughCutSpec::default()
    };
    let slots = vel_ai::build_musical_slots(&project, &spec);
    assert_eq!(slots.len(), 3);
    let (assigned, rings) = assign_clips_ot_beam_dp(&cands, &slots);
    assert_eq!(assigned.len(), 3);
    let unique: HashSet<usize> = assigned.iter().copied().collect();
    assert_eq!(unique.len(), 3);
    assert_eq!(assigned[2], 2, "ace sniper clip must land on Drop slot");
    assert!(rings[2].len() >= 2, "runner-up variants must be populated");

    let duals = sinkhorn_dual_potentials(&[vec![0.1, 0.9], vec![0.9, 0.1]], 0.05, 25);
    assert_eq!(duals.len(), 2);

    let plan = assemble_ai_rough_cut(&project, &spec);
    assert_eq!(plan.clip_count, 3);
    assert!(plan.max_pin_error_us < 2.0);
    ProjectTransaction {
        seq: 1,
        label: "AI Rough Cut".to_string(),
        operations: plan.operations,
    }
    .apply(&mut project);
    let v_clips = &project.tracks[1].clips;
    assert_eq!(v_clips.len(), 3);
    assert!(!project.audio_sync.filter_curves.is_empty());

    let proposal = compile_director_prompt_offline(
        "드롭 직전 240Hz 먹먹하게, 모든 킬 freeze-whip, 쉐이크 강하게, 3D 깊이 스캔 추가",
        &project,
        &[],
    );
    assert!(!proposal.operations.is_empty());
    ProjectTransaction {
        seq: 2,
        label: proposal.summary,
        operations: proposal.operations,
    }
    .apply(&mut project);
    assert!(
        project.tracks[1].clips[0]
            .beat_pins
            .iter()
            .all(|p| p.style == VelocityStyleTemplate::PostKillFreezeWhip)
    );
}

#[test]
fn combat_audio_transient_detector_locates_sharp_headshot_bursts() {
    let sr = 48_000usize;
    let mut stereo = vec![0.0f32; sr * 3 * 2];
    for i in 0..800 {
        let f = sr + i;
        let v = (std::f32::consts::TAU * 4200.0 * i as f32 / sr as f32).sin()
            * (-(i as f32) / 220.0).exp()
            * 0.9;
        stereo[f * 2] = v;
        stereo[f * 2 + 1] = v;
    }
    let peaks = detect_combat_audio_transients(&stereo, sr as u32);
    assert!(!peaks.is_empty());
    assert!(peaks.iter().any(|(t, _)| t.abs_diff(1_000_000) < 40_000));
}

#[test]
fn real_gameplay_vod_multimodal_scan_extracts_kills_if_present() {
    let vod = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-media/pero_aixleft_74_solo_squads_33_kills_27H1TcyMj8Q.mp4");
    if !vod.is_file() {
        return;
    }
    let started = Instant::now();
    let cands = scan_vod_highlights_multimodal(
        &vod,
        &"pubg-vod-1".to_string(),
        &GameProfile::Pubg,
        None,
        24,
    )
    .expect("real PUBG gameplay VOD scan must succeed");
    let elapsed_s = started.elapsed().as_secs_f32();
    assert!(
        cands.len() >= 8,
        "expected >= 8 real highlight candidates from 33-kill PUBG VOD, got {} in {:.2}s",
        cands.len(),
        elapsed_s
    );
    for c in &cands {
        assert!(c.confidence.is_finite() && c.confidence > 0.0);
        assert!(c.excitement.is_finite() && c.excitement > 0.0);
        assert!(c.window_us.end_us > c.window_us.start_us);
    }
    eprintln!(
        "PUBG 10m40s VOD scan extracted {} kills in {:.2}s (top confidence {:.2}, top excitement {:.2})",
        cands.len(),
        elapsed_s,
        cands[0].confidence,
        cands[0].excitement
    );
}

fn kill_at(id: &str, asset_id: &str, impact_us: u64, bounce_us: Option<u64>) -> HighlightCandidate {
    HighlightCandidate {
        id: id.to_string(),
        asset_id: asset_id.to_string(),
        source_time_us: impact_us,
        flick_start_us: impact_us.saturating_sub(240_000),
        shot_impact_us: impact_us,
        kill_confirm_us: impact_us + 55_000,
        window_us: TimeRangeUs::new(impact_us.saturating_sub(1_400_000), impact_us + 900_000),
        kind: HighlightEventKind::Headshot,
        weapon: WeaponClass::OneTapRifle,
        confidence: 0.92,
        excitement: 0.88,
        flick_velocity_score: 0.80,
        audio_transient_score: 0.85,
        entry_flow_xy: [4.0, 0.0],
        exit_flow_xy: [4.0, 0.0],
        focus_uv: [0.5, 0.5],
        source: HighlightSource::MultiModalAi,
        accepted: true,
        weapon_bounce_us: bounce_us,
    }
}

fn video_asset(
    id: &str,
    name: &str,
    duration_us: u64,
    role: ClipRole,
    profile: Option<GameProfile>,
    highlights: Vec<HighlightCandidate>,
    footage_segments: Vec<FootageSegment>,
) -> MediaAsset {
    MediaAsset {
        id: id.to_string(),
        name: name.to_string(),
        kind: MediaKind::Video,
        storage_mode: AssetStorageMode::LeaveInPlace,
        original_path: format!("/tmp/{name}"),
        bundle_rel_path: None,
        proxy_rel_path: None,
        waveform_rel_path: None,
        thumbnail_rel_path: None,
        content_hash_xxh3: String::new(),
        file_size_bytes: 0,
        duration_us,
        width: Some(1920),
        height: Some(1080),
        fps: Some(Rational::FPS_60),
        is_vfr: false,
        proxy_status: ProxyStatus::None,
        is_offline: false,
        corrupt_intervals: Vec::new(),
        game_profile: profile,
        highlights,
        clip_role: role,
        footage_segments,
        scene_cuts_us: Vec::new(),
    }
}

#[test]
fn role_classification_footage_coherence_and_weapon_bounce_detection() {
    assert_eq!(classify_clip_role(ClipRole::Auto, 2), ClipRole::KillClip);
    assert_eq!(classify_clip_role(ClipRole::Auto, 0), ClipRole::FootageClip);
    assert_eq!(
        classify_clip_role(ClipRole::FootageClip, 5),
        ClipRole::FootageClip
    );
    assert_eq!(
        classify_clip_role(ClipRole::KillClip, 0),
        ClipRole::KillClip
    );

    let mut samples = Vec::new();
    for i in 0..24u64 {
        let t = i * 250_000;
        let scene_cut = i == 10;
        let flow_xy = if i < 10 {
            if i % 2 == 0 { [6.0, -5.0] } else { [-6.0, 5.0] }
        } else {
            [5.0, 0.2]
        };
        let weapon_delta = if t == 1_500_000 { 0.24 } else { 0.02 };
        samples.push(FrameFlowSample {
            time_us: t,
            flow_xy,
            scene_cut,
            weapon_delta,
            bg_delta: 0.03,
        });
    }

    let segments = extract_best_footage_segments(&"broll-1".to_string(), &samples, 3);
    assert!(!segments.is_empty());
    let top = &segments[0];
    assert!(
        top.range_us.start_us >= 2_500_000,
        "top segment must pick coherent post-cut pan: {top:?}"
    );
    assert!(
        top.flow_coherence > 0.95,
        "coherent pan expected: {}",
        top.flow_coherence
    );
    assert!(
        (1_000_000..=2_500_000).contains(&top.range_us.duration_us()),
        "duration out of 1.0..2.5s bounds: {}",
        top.range_us.duration_us()
    );
    for seg in &segments {
        assert!(
            !(seg.range_us.start_us < 2_500_000 && seg.range_us.end_us > 2_500_000),
            "footage segment crossed scene cut: {seg:?}"
        );
    }

    let bounce = detect_weapon_bounce_before_kill(&samples, 2_900_000);
    assert_eq!(bounce, Some(1_500_000));
    assert_eq!(detect_weapon_bounce_before_kill(&samples, 2_000_000), None);
}

#[test]
fn post_impact_micro_offset_and_weapon_bounce_preserve_area_and_stay_fast_on_kill() {
    let kill_local = 1_100_000u64;
    let kill_source = 3_200_000u64;
    let pin = BeatPinTarget {
        beat_marker_id: Some("b-drop".to_string()),
        local_time_us: kill_local,
        source_time_us: kill_source,
        role: AnchorRole::KillImpact,
        label: "Kill 1".to_string(),
    };
    let solved = solve_auto_twixtor_kill_take(
        2_200_000,
        8_000_000,
        &[pin],
        &AutoTwixtorKillConfig {
            v_min: 0.08,
            v_max: 5.0,
            post_impact_offset_us: 50_000,
            whip_entry_speed: None,
            whip_exit_speed: None,
            weapon_bounce_source_us: Some(kill_source - 1_350_000),
            engine: vel_schema::VelocityEngine::RifeV4,
        },
    );

    assert!(
        solved.max_pin_error_us < 1.0,
        "pin error {}",
        solved.max_pin_error_us
    );
    let lut = VelocityTimeLut::build(
        &solved.velocity,
        2_200_000,
        solved.source_in_us,
        Rational::FPS_60,
    );
    let speed_on_kill = lut.sample(kill_local).instant_speed;
    let speed_post_offset = lut.sample(kill_local + 50_000).instant_speed;
    assert!(
        speed_on_kill >= 1.20,
        "kill frame must pass fast on beat, got {speed_on_kill}"
    );
    assert!(
        speed_post_offset <= 0.16,
        "post-impact offset (+50ms) must drop into deep slow-mo, got {speed_post_offset}"
    );
    let min_pre_kill = (200_000..kill_local)
        .step_by(20_000)
        .map(|t| lut.sample(t).instant_speed)
        .fold(f32::INFINITY, f32::min);
    assert!(
        (0.35..1.0).contains(&min_pre_kill),
        "weapon bounce should create a crisp pre-roll bounce without crawling: {min_pre_kill}"
    );
}

#[test]
fn multikill_three_stage_segmentation_burst_continuous_and_dead_time_whip() {
    let aid = "ace-vod".to_string();
    let kills = vec![
        kill_at("k0", &aid, 2_000_000, None),
        kill_at("k1", &aid, 2_300_000, None),
        kill_at("k2", &aid, 3_800_000, None),
        kill_at("k3", &aid, 8_200_000, None),
    ];
    let takes = partition_kill_takes(&aid, &kills);
    assert_eq!(takes.len(), 2);
    assert_eq!(takes[0].kills.len(), 3);
    assert_eq!(
        takes[0].gap_kinds,
        vec![KillGapKind::Burst, KillGapKind::Continuous]
    );
    assert!(!takes[0].whip_entry && takes[0].whip_exit);
    assert_eq!(takes[1].kills.len(), 1);
    assert!(takes[1].whip_entry && !takes[1].whip_exit && takes[1].after_dead_time_split);

    let (cont_span, cont_mean) = select_continuous_beat_span(1_500_000, 422_535);
    assert!(
        (0.65..=2.20).contains(&cont_mean),
        "mean {cont_mean} span {cont_span}"
    );

    let pins0 = vec![
        BeatPinTarget {
            beat_marker_id: None,
            local_time_us: 700_000,
            source_time_us: 2_000_000,
            role: AnchorRole::KillImpact,
            label: "K1".to_string(),
        },
        BeatPinTarget {
            beat_marker_id: None,
            local_time_us: 1_000_000,
            source_time_us: 2_300_000,
            role: AnchorRole::KillImpact,
            label: "K2".to_string(),
        },
        BeatPinTarget {
            beat_marker_id: None,
            local_time_us: 1_000_000 + cont_span,
            source_time_us: 3_800_000,
            role: AnchorRole::KillImpact,
            label: "K3".to_string(),
        },
    ];
    let dur0 = 1_000_000 + cont_span + 800_000;
    let solved0 = solve_auto_twixtor_kill_take(
        dur0,
        12_000_000,
        &pins0,
        &AutoTwixtorKillConfig {
            v_min: 0.09,
            v_max: 5.0,
            post_impact_offset_us: 50_000,
            whip_entry_speed: None,
            whip_exit_speed: Some(3.6),
            weapon_bounce_source_us: None,
            engine: vel_schema::VelocityEngine::RifeV4,
        },
    );
    assert!(
        solved0.max_pin_error_us < 1.0,
        "take0 pin error {}",
        solved0.max_pin_error_us
    );
    let lut0 = VelocityTimeLut::build(
        &solved0.velocity,
        dur0,
        solved0.source_in_us,
        Rational::FPS_60,
    );
    for t in (720_000..=980_000).step_by(20_000) {
        let s = lut0.sample(t).instant_speed;
        assert!(
            (0.84..=1.16).contains(&s),
            "burst pair must stay in 0.85..1.15x without slow dip, got {s} at {t}"
        );
    }
    let after_burst_dip = lut0.sample(1_050_000).instant_speed;
    assert!(
        after_burst_dip <= 0.20,
        "expected deep slow-mo after burst end, got {after_burst_dip}"
    );
    let peak0 = solved0
        .velocity
        .keyframes
        .iter()
        .map(|k| k.speed)
        .fold(0.0f32, f32::max);
    assert!(peak0 <= 5.01, "peak exceeded 5.0x: {peak0}");
    let exit_v = solved0.velocity.keyframes.last().expect("last kf").speed;
    assert!(
        (3.2..=4.0).contains(&exit_v),
        "whip exit speed out of 3.2..4.0x: {exit_v}"
    );

    let solved1 = solve_auto_twixtor_kill_take(
        1_600_000,
        12_000_000,
        &[BeatPinTarget {
            beat_marker_id: None,
            local_time_us: 500_000,
            source_time_us: 8_200_000,
            role: AnchorRole::KillImpact,
            label: "K4".to_string(),
        }],
        &AutoTwixtorKillConfig {
            v_min: 0.09,
            v_max: 5.0,
            post_impact_offset_us: 50_000,
            whip_entry_speed: Some(3.6),
            whip_exit_speed: None,
            weapon_bounce_source_us: None,
            engine: vel_schema::VelocityEngine::RifeV4,
        },
    );
    let entry_v = solved1.velocity.keyframes[0].speed;
    assert!(
        (3.2..=4.0).contains(&entry_v),
        "whip entry speed out of 3.2..4.0x: {entry_v}"
    );
    assert!(
        (exit_v - entry_v).abs() < 0.05,
        "whip match-cut speeds must match"
    );
}

#[test]
fn flow_pulse_footage_curve_fast_entry_and_rife_glide() {
    let seg = TimeRangeUs::new(2_000_000, 4_200_000);
    let solved = solve_flow_pulse_footage(
        2_000_000,
        seg,
        &FlowPulseConfig {
            entry_fraction: 0.18,
            entry_speed: 3.4,
            glide_speed: 0.18,
            exit_whip_speed: None,
            engine: vel_schema::VelocityEngine::RifeV4,
        },
    );
    assert_eq!(solved.source_in_us, seg.start_us);
    let entry_v = solved.velocity.keyframes[0].speed;
    let glide_v = solved.velocity.keyframes[1].speed;
    assert!((3.0..=3.8).contains(&entry_v), "entry speed {entry_v}");
    assert!((0.14..=0.22).contains(&glide_v), "glide speed {glide_v}");
    let drop_frac = solved.velocity.keyframes[1].local_time_us as f64 / 2_000_000.0;
    assert!(
        (0.15..=0.20).contains(&drop_frac),
        "entry fraction {drop_frac}"
    );
    let consumed = total_curve_source_delta_us(&solved.velocity.keyframes, 0, 2_000_000);
    assert!(
        consumed <= seg.duration_us() as f64 + 1.0,
        "consumed {consumed} > {}",
        seg.duration_us()
    );
}

#[test]
fn full_auto_twixtor_choreography_interleaves_footage_and_works_without_bgm() {
    let make_project = |with_bgm: bool| {
        let mut project = ProjectSchema::new("AutoTwixtor", 1920, 1080, Rational::FPS_60);
        let kill_id = "kill-vod".to_string();
        let broll_id = "broll-cam".to_string();
        let kills = vec![
            kill_at("k0", &kill_id, 2_400_000, Some(1_050_000)),
            kill_at("k1", &kill_id, 2_720_000, None),
            kill_at("k2", &kill_id, 4_100_000, None),
            kill_at("k3", &kill_id, 8_500_000, None),
        ];
        let broll_segs = vec![
            FootageSegment {
                id: "f1".to_string(),
                asset_id: broll_id.clone(),
                range_us: TimeRangeUs::new(0, 2_000_000),
                flow_coherence: 0.96,
                mean_flow_mag: 5.0,
                score: 0.94,
                entry_flow_xy: [5.0, 0.0],
                exit_flow_xy: [5.0, 0.0],
            },
            FootageSegment {
                id: "f2".to_string(),
                asset_id: broll_id.clone(),
                range_us: TimeRangeUs::new(2_200_000, 4_200_000),
                flow_coherence: 0.93,
                mean_flow_mag: 4.4,
                score: 0.90,
                entry_flow_xy: [4.0, 0.0],
                exit_flow_xy: [4.0, 0.0],
            },
            FootageSegment {
                id: "f3".to_string(),
                asset_id: broll_id.clone(),
                range_us: TimeRangeUs::new(4_500_000, 6_500_000),
                flow_coherence: 0.91,
                mean_flow_mag: 4.1,
                score: 0.87,
                entry_flow_xy: [4.0, 0.0],
                exit_flow_xy: [4.0, 0.0],
            },
        ];
        project.assets.insert(
            kill_id.clone(),
            video_asset(
                &kill_id,
                "valorant_4k.mp4",
                12_000_000,
                ClipRole::Auto,
                Some(GameProfile::Valorant),
                kills,
                Vec::new(),
            ),
        );
        project.assets.insert(
            broll_id.clone(),
            video_asset(
                &broll_id,
                "ascent_freecam.mp4",
                7_000_000,
                ClipRole::Auto,
                Some(GameProfile::Valorant),
                Vec::new(),
                broll_segs,
            ),
        );
        if with_bgm {
            project.audio_sync = build_virtual_beat_track(Some(&GameProfile::Valorant), 16_000_000);
            project.audio_sync.bgm_asset_id = Some("bgm-1".to_string());
        }
        project
    };

    for with_bgm in [true, false] {
        let mut project = make_project(with_bgm);
        let spec = AiRoughCutSpec {
            game_profile: Some(GameProfile::Valorant),
            twixtor_depth: 0.8,
            whip_snap: 0.75,
            footage_mix: 0.75,
            ..AiRoughCutSpec::default()
        };
        let plan = assemble_auto_twixtor_choreography(&project, &spec);
        assert_eq!(plan.used_virtual_beats, !with_bgm);
        assert_eq!(plan.kill_clip_count, 2);
        assert!(
            plan.footage_clip_count >= 3,
            "expected intro + buildup + interleaved footage: {:?}",
            plan.placements
        );
        assert_eq!(plan.burst_group_count, 1);
        assert_eq!(plan.continuous_take_count, 1);
        assert_eq!(plan.dead_time_split_count, 1);
        assert!(plan.whip_match_cut_count >= 1);
        assert!(
            plan.rough_cut.max_pin_error_us < 2.0,
            "pin error {}",
            plan.rough_cut.max_pin_error_us
        );
        assert_eq!(plan.placements[0].role, PlacementRole::FootageIntroBuildup);
        assert!(
            plan.placements
                .iter()
                .any(|p| p.role == PlacementRole::FootageInterleave),
            "expected interleaved footage at Dead-Time split: {:?}",
            plan.placements
        );
        assert!(
            plan.placements.iter().any(|p| p.has_weapon_bounce),
            "expected pre-roll weapon bounce on first kill take"
        );

        ProjectTransaction {
            seq: 1,
            label: "Auto-Twixtor Choreography".to_string(),
            operations: plan.rough_cut.operations,
        }
        .apply(&mut project);
        let clips = &project.tracks[1].clips;
        assert_eq!(clips.len(), plan.kill_clip_count + plan.footage_clip_count);
        for pair in clips.windows(2) {
            assert!(
                pair[0].end_us() <= pair[1].timeline_start_us,
                "clips must not overlap: {} > {}",
                pair[0].end_us(),
                pair[1].timeline_start_us
            );
        }
    }
}

#[test]
fn smart_bgm_windowing_aligns_to_buildup_and_drop_and_trims_outro() {
    let mut project = ProjectSchema::new("BgmWindow", 1920, 1080, Rational::FPS_60);
    let kill_id = "kill-short".to_string();
    project.assets.insert(
        kill_id.clone(),
        video_asset(
            &kill_id,
            "frag.mp4",
            8_000_000,
            ClipRole::KillClip,
            Some(GameProfile::Valorant),
            vec![
                kill_at("k-win-1", &kill_id, 1_500_000, None),
                kill_at("k-win-2", &kill_id, 3_000_000, None),
            ],
            Vec::new(),
        ),
    );
    let bgm_id = "bgm-long".to_string();
    let mut bgm = video_asset(
        &bgm_id,
        "track.wav",
        90_000_000,
        ClipRole::Auto,
        None,
        Vec::new(),
        Vec::new(),
    );
    bgm.kind = MediaKind::Audio;
    project.assets.insert(bgm_id.clone(), bgm);

    let mut markers = Vec::new();
    let beat_us = 428_571u64;
    let mut t = 0u64;
    let mut idx = 0usize;
    while t < 90_000_000 {
        let is_drop_zone = (52_000_000..72_000_000).contains(&t);
        markers.push(BeatMarker {
            id: format!("m-{idx}"),
            time_us: t,
            kind: if is_drop_zone && idx.is_multiple_of(4) {
                BeatKind::Drop
            } else if idx.is_multiple_of(4) {
                BeatKind::Downbeat
            } else {
                BeatKind::Kick
            },
            energy: if is_drop_zone { 0.96 } else { 0.25 },
            source: BeatSource::AutoFft,
        });
        t += beat_us;
        idx += 1;
    }
    project.audio_sync = AudioBeatTrack {
        bgm_asset_id: Some(bgm_id),
        bpm: 140.0,
        markers,
        sections: vec![
            SongSection {
                id: "s-intro".to_string(),
                range_us: TimeRangeUs::new(0, 30_000_000),
                kind: SongSectionKind::Intro,
                energy: 0.20,
                bar_count: 16,
            },
            SongSection {
                id: "s-verse".to_string(),
                range_us: TimeRangeUs::new(30_000_000, 48_000_000),
                kind: SongSectionKind::Verse,
                energy: 0.45,
                bar_count: 10,
            },
            SongSection {
                id: "s-build".to_string(),
                range_us: TimeRangeUs::new(48_000_000, 52_000_000),
                kind: SongSectionKind::PreDropBuild,
                energy: 0.72,
                bar_count: 2,
            },
            SongSection {
                id: "s-drop".to_string(),
                range_us: TimeRangeUs::new(52_000_000, 72_000_000),
                kind: SongSectionKind::Drop,
                energy: 0.98,
                bar_count: 12,
            },
            SongSection {
                id: "s-outro".to_string(),
                range_us: TimeRangeUs::new(72_000_000, 90_000_000),
                kind: SongSectionKind::Outro,
                energy: 0.20,
                bar_count: 10,
            },
        ],
        ..AudioBeatTrack::default()
    };

    let spec = AiRoughCutSpec {
        auto_trim_bgm: true,
        impact_intensity: 0.65,
        sfx_punch_gain: 0.75,
        game_profile: Some(GameProfile::Valorant),
        ..AiRoughCutSpec::default()
    };
    let plan = assemble_auto_twixtor_choreography(&project, &spec);
    ProjectTransaction {
        seq: 1,
        label: "Smart BGM Window".to_string(),
        operations: plan.rough_cut.operations,
    }
    .apply(&mut project);

    assert!(
        project.audio_sync.trim_start_us >= 44_000_000,
        "expected BGM window to align near Buildup/Drop, got trim_start_us={}",
        project.audio_sync.trim_start_us
    );
    assert_eq!(project.audio_sync.fade_in_ms, 200);
    assert_eq!(project.audio_sync.fade_out_ms, 800);
    assert!(project.audio_sync.trim_end_us.is_some());
    let video_end = project.timeline_end_us();
    assert!(
        project.playback_end_us().abs_diff(video_end) <= 500_000,
        "trimmed BGM must end with video (video={video_end}, playback={})",
        project.playback_end_us()
    );
}

#[test]
fn seeded_fuzz_auto_twixtor_choreography_across_games_and_edge_inputs() {
    struct Rng(u64);
    impl Rng {
        fn u64(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn f32(&mut self) -> f32 {
            ((self.u64() >> 40) as f32) / ((1u32 << 24) as f32)
        }
    }
    let mut rng = Rng(0xA1_F002_7777_1337);

    let profiles = [
        GameProfile::Valorant,
        GameProfile::Overwatch2,
        GameProfile::Pubg,
        GameProfile::CounterStrike2,
        GameProfile::ApexLegends,
    ];

    for case in 0..60usize {
        let profile = profiles[case % profiles.len()].clone();
        let mut project =
            ProjectSchema::new("FuzzChoreo", 1920, 1080, Rational::FPS_60).with_editing_tracks();
        let kill_assets = (rng.u64() % 5) as usize;
        let footage_assets = (rng.u64() % 4) as usize;

        for k in 0..kill_assets {
            let aid = format!("kill-{case}-{k}");
            let dur = 4_000_000 + (rng.u64() % 14_000_000);
            let n_kills = 1 + (rng.u64() % 4) as usize;
            let mut highlights = Vec::new();
            let mut t = 1_200_000u64;
            for j in 0..n_kills {
                if t + 400_000 >= dur {
                    break;
                }
                let mut cand = mock_candidate(
                    &format!("h-{case}-{k}-{j}"),
                    0.5 + 0.5 * rng.f32(),
                    WeaponClass::OneTapRifle,
                    1,
                );
                cand.asset_id = aid.clone();
                cand.shot_impact_us = t;
                cand.source_time_us = t;
                cand.flick_start_us = t.saturating_sub(250_000);
                cand.kill_confirm_us = (t + 55_000).min(dur);
                cand.window_us =
                    TimeRangeUs::new(t.saturating_sub(900_000), (t + 900_000).min(dur));
                highlights.push(cand);
                let gap = 150_000 + (rng.u64() % 4_500_000);
                t = t.saturating_add(gap);
            }
            project.assets.insert(
                aid.clone(),
                MediaAsset {
                    id: aid,
                    name: format!("kill_{k}.mp4"),
                    kind: MediaKind::Video,
                    storage_mode: AssetStorageMode::LeaveInPlace,
                    original_path: format!("/tmp/kill_{k}.mp4"),
                    bundle_rel_path: None,
                    proxy_rel_path: None,
                    waveform_rel_path: None,
                    thumbnail_rel_path: None,
                    content_hash_xxh3: String::new(),
                    file_size_bytes: 0,
                    duration_us: dur,
                    width: Some(1920),
                    height: Some(1080),
                    fps: Some(Rational::FPS_60),
                    is_vfr: false,
                    proxy_status: ProxyStatus::None,
                    is_offline: false,
                    corrupt_intervals: Vec::new(),
                    game_profile: Some(profile.clone()),
                    highlights,
                    clip_role: ClipRole::KillClip,
                    footage_segments: Vec::new(),
                    scene_cuts_us: Vec::new(),
                },
            );
        }

        for f in 0..footage_assets {
            let aid = format!("ftg-{case}-{f}");
            let dur = 3_000_000 + (rng.u64() % 8_000_000);
            project.assets.insert(
                aid.clone(),
                MediaAsset {
                    id: aid.clone(),
                    name: format!("broll_{f}.mp4"),
                    kind: MediaKind::Video,
                    storage_mode: AssetStorageMode::LeaveInPlace,
                    original_path: format!("/tmp/broll_{f}.mp4"),
                    bundle_rel_path: None,
                    proxy_rel_path: None,
                    waveform_rel_path: None,
                    thumbnail_rel_path: None,
                    content_hash_xxh3: String::new(),
                    file_size_bytes: 0,
                    duration_us: dur,
                    width: Some(1920),
                    height: Some(1080),
                    fps: Some(Rational::FPS_60),
                    is_vfr: false,
                    proxy_status: ProxyStatus::None,
                    is_offline: false,
                    corrupt_intervals: Vec::new(),
                    game_profile: Some(profile.clone()),
                    highlights: Vec::new(),
                    clip_role: ClipRole::FootageClip,
                    footage_segments: vec![FootageSegment {
                        id: format!("seg-{case}-{f}"),
                        asset_id: aid,
                        range_us: TimeRangeUs::new(200_000, 2_000_000.min(dur)),
                        flow_coherence: 0.85,
                        mean_flow_mag: 3.2,
                        score: 0.82,
                        entry_flow_xy: [2.0, 0.2],
                        exit_flow_xy: [2.1, 0.1],
                    }],
                    scene_cuts_us: Vec::new(),
                },
            );
        }

        let has_bgm = !case.is_multiple_of(3);
        if has_bgm {
            let bgm_dur = 20_000_000 + (rng.u64() % 60_000_000);
            project.assets.insert(
                "bgm".to_string(),
                MediaAsset {
                    id: "bgm".to_string(),
                    name: "bgm.wav".to_string(),
                    kind: MediaKind::Audio,
                    storage_mode: AssetStorageMode::LeaveInPlace,
                    original_path: "/tmp/bgm.wav".to_string(),
                    bundle_rel_path: None,
                    proxy_rel_path: None,
                    waveform_rel_path: None,
                    thumbnail_rel_path: None,
                    content_hash_xxh3: String::new(),
                    file_size_bytes: 0,
                    duration_us: bgm_dur,
                    width: None,
                    height: None,
                    fps: None,
                    is_vfr: false,
                    proxy_status: ProxyStatus::None,
                    is_offline: false,
                    corrupt_intervals: Vec::new(),
                    game_profile: None,
                    highlights: Vec::new(),
                    clip_role: ClipRole::Auto,
                    footage_segments: Vec::new(),
                    scene_cuts_us: Vec::new(),
                },
            );
            let bpm = 90.0 + rng.f32() * 90.0;
            let beat_us = ((60.0 / f64::from(bpm)) * 1_000_000.0).round() as u64;
            let mut markers = Vec::new();
            let mut bt = beat_us;
            let mut idx = 0usize;
            while bt < bgm_dur {
                markers.push(BeatMarker {
                    id: format!("m-{case}-{idx}"),
                    time_us: bt,
                    kind: if idx.is_multiple_of(8) {
                        BeatKind::Drop
                    } else {
                        BeatKind::Kick
                    },
                    energy: if idx.is_multiple_of(8) { 0.95 } else { 0.6 },
                    source: BeatSource::AutoFft,
                });
                bt = bt.saturating_add(beat_us);
                idx += 1;
            }
            project.audio_sync = AudioBeatTrack {
                bgm_asset_id: Some("bgm".to_string()),
                bpm,
                markers,
                ..AudioBeatTrack::default()
            };
        }

        let spec = AiRoughCutSpec {
            twixtor_depth: rng.f32(),
            whip_snap: rng.f32(),
            footage_mix: rng.f32(),
            impact_intensity: rng.f32(),
            auto_trim_bgm: case.is_multiple_of(2),
            sfx_punch_gain: rng.f32(),
            game_profile: Some(profile),
            ..AiRoughCutSpec::default()
        };
        let plan = assemble_auto_twixtor_choreography(&project, &spec);
        ProjectTransaction {
            seq: 1,
            label: "Fuzz Auto-Twixtor".to_string(),
            operations: plan.rough_cut.operations,
        }
        .apply(&mut project);

        for track in project
            .tracks
            .iter()
            .filter(|t| t.kind == vel_schema::TrackKind::Video)
        {
            for clip in &track.clips {
                assert!(clip.duration_us > 0, "case {case} zero-duration clip");
                let lut = VelocityTimeLut::build(
                    &clip.velocity,
                    clip.duration_us,
                    clip.source_in_us,
                    Rational::FPS_60,
                );
                let mut prev = 0.0f64;
                for s in 0..=8u64 {
                    let sample = lut.sample(clip.duration_us * s / 8);
                    assert!(
                        sample.source_time_us.is_finite() && sample.source_time_us + 1e-3 >= prev,
                        "case {case} clip {} non-monotonic lut",
                        clip.id
                    );
                    prev = sample.source_time_us;
                }
            }
            for pair in track.clips.windows(2) {
                assert!(
                    pair[0].end_us() <= pair[1].timeline_start_us + 1_000,
                    "case {case} overlapping clips on {}: {} > {}",
                    track.name,
                    pair[0].end_us(),
                    pair[1].timeline_start_us
                );
            }
        }
    }
}

#[test]
fn director_compound_prompt_preserves_all_effects_and_hud_blur() {
    let mut project = ProjectSchema::new("Compound", 1920, 1080, Rational::FPS_60);
    let clip_id = "clip-compound".to_string();
    project.tracks[1].clips.push(vel_schema::Clip {
        id: clip_id.clone(),
        asset_id: None,
        name: "clip".to_string(),
        timeline_start_us: 0,
        duration_us: 2_000_000,
        source_in_us: 0,
        velocity: Default::default(),
        motion_blur: Default::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: Default::default(),
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    });
    let proposal = vel_ai::compile_director_prompt_offline(
        "valorant blur 360deg depth shake flash",
        &project,
        std::slice::from_ref(&clip_id),
    );
    ProjectTransaction {
        seq: 1,
        label: "Compound".to_string(),
        operations: proposal.operations,
    }
    .apply(&mut project);

    let clip = project.find_clip(&clip_id).expect("clip");
    assert!(clip.motion_blur.enabled);
    assert!((clip.motion_blur.shutter_angle - 360.0).abs() < 1e-3);
    assert!(clip.motion_blur.hud_protection.enabled);
    assert!(!clip.motion_blur.hud_protection.preset_zones.is_empty());
    assert!(
        clip.effects.iter().any(|e| matches!(
            e.params,
            vel_schema::EffectParams::DepthSegmentationFx { .. }
        )),
        "depth effect must not be clobbered"
    );
    assert!(
        clip.effects
            .iter()
            .any(|e| matches!(e.params, vel_schema::EffectParams::DampedCameraShake { .. })),
        "shake effect must not be clobbered"
    );
    assert!(
        clip.effects
            .iter()
            .any(|e| matches!(e.params, vel_schema::EffectParams::KillFlashPulse { .. })),
        "flash effect must not be clobbered"
    );
}

#[test]
fn sinkhorn_and_combat_audio_detector_survive_ragged_and_nan_inputs() {
    let ragged = vec![vec![0.2, 0.5], vec![0.3]];
    assert_eq!(
        vel_ai::sinkhorn_dual_potentials(&ragged, 0.05, 10),
        vec![0.0, 0.0]
    );

    let nan_cost = vec![vec![0.1, f64::NAN], vec![f64::INFINITY, 0.4]];
    let duals = vel_ai::sinkhorn_dual_potentials(&nan_cost, f64::NAN, 16);
    assert_eq!(duals.len(), 2);
    assert!(duals.iter().all(|v| v.is_finite()));

    let mut pcm = vec![0.0f32; 48_000 * 2 * 2];
    pcm[10] = f32::NAN;
    pcm[11] = f32::INFINITY;
    for i in 0..800 {
        let idx = (24_000 + i) * 2;
        let v = (2.0 * std::f32::consts::PI * 4200.0 * (i as f32 / 48_000.0)).sin() * 0.9;
        pcm[idx] = v;
        pcm[idx + 1] = v;
    }
    let peaks = vel_ai::detect_combat_audio_transients(&pcm, 48_000);
    assert!(!peaks.is_empty());
    assert!(peaks.iter().all(|(_, s)| s.is_finite()));
}

#[test]
fn auto_twixtor_choreography_survives_nan_spec_and_extreme_bpm() {
    let mut project = ProjectSchema::new("NanResilience", 1920, 1080, Rational::FPS_60);
    project.audio_sync.bpm = 1_000_000.0;
    project.audio_sync.markers.push(BeatMarker {
        id: "m-nan".to_string(),
        time_us: 1_500_000,
        kind: BeatKind::Drop,
        energy: f32::NAN,
        source: BeatSource::AutoFft,
    });
    project.assets.insert(
        "vid-nan".to_string(),
        MediaAsset {
            id: "vid-nan".to_string(),
            name: "clip.mp4".to_string(),
            kind: MediaKind::Video,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: "/tmp/clip.mp4".to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: "1".to_string(),
            file_size_bytes: 1024,
            duration_us: 6_000_000,
            width: Some(1920),
            height: Some(1080),
            fps: Some(Rational::FPS_60),
            is_vfr: false,
            proxy_status: ProxyStatus::None,
            is_offline: false,
            corrupt_intervals: Vec::new(),
            game_profile: Some(GameProfile::Valorant),
            highlights: Vec::new(),
            clip_role: ClipRole::KillClip,
            footage_segments: Vec::new(),
            scene_cuts_us: Vec::new(),
        },
    );
    let win = vel_ai::select_optimal_bgm_window(&project.audio_sync, u64::MAX, 4_000_000);
    assert!(win <= u64::MAX - 4_000_000);

    let spec = AiRoughCutSpec {
        twixtor_depth: f32::NAN,
        whip_snap: f32::INFINITY,
        footage_mix: f32::NEG_INFINITY,
        impact_intensity: f32::NAN,
        sfx_punch_gain: f32::NAN,
        min_confidence: f32::NAN,
        ..AiRoughCutSpec::default()
    };
    let plan = vel_ai::assemble_auto_twixtor_choreography(&project, &spec);
    assert!(plan.kill_clip_count >= 1);
    for op in &plan.rough_cut.operations {
        if let vel_schema::ProjectOp::UpsertClip { clip, .. } = op {
            assert!(clip.adjust.impact_intensity.is_finite());
            for kf in &clip.velocity.keyframes {
                assert!(kf.speed.is_finite() && kf.speed > 0.0);
            }
        }
    }
}

#[test]
fn auto_twixtor_removes_materialized_bgm_clips_when_slicing_virtual_bgm() {
    let mut project = ProjectSchema::new("MatBgm", 1920, 1080, Rational::FPS_60);
    let kill_id = "kill-mat".to_string();
    project.assets.insert(
        kill_id.clone(),
        video_asset(
            &kill_id,
            "frag.mp4",
            8_000_000,
            ClipRole::KillClip,
            Some(GameProfile::Valorant),
            vec![kill_at("k-m1", &kill_id, 2_000_000, None)],
            Vec::new(),
        ),
    );
    let bgm_id = "bgm-mat".to_string();
    let mut bgm = video_asset(
        &bgm_id,
        "bgm.wav",
        60_000_000,
        ClipRole::Auto,
        None,
        Vec::new(),
        Vec::new(),
    );
    bgm.kind = MediaKind::Audio;
    project.assets.insert(bgm_id.clone(), bgm);

    project.audio_sync = AudioBeatTrack {
        bgm_asset_id: Some(bgm_id.clone()),
        bpm: 140.0,
        uses_track_clips: true,
        ..AudioBeatTrack::default()
    };
    let audio_track = project
        .tracks
        .iter_mut()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("audio track");
    audio_track.clips.push(vel_schema::Clip {
        id: "bgm-mat-clip".to_string(),
        asset_id: Some(bgm_id.clone()),
        name: "bgm.wav".to_string(),
        timeline_start_us: 0,
        duration_us: 60_000_000,
        source_in_us: 0,
        velocity: Default::default(),
        motion_blur: Default::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: Default::default(),
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    });

    let plan = assemble_auto_twixtor_choreography(
        &project,
        &AiRoughCutSpec {
            auto_trim_bgm: true,
            game_profile: Some(GameProfile::Valorant),
            ..AiRoughCutSpec::default()
        },
    );
    ProjectTransaction {
        seq: 1,
        label: "Auto-Twixtor".to_string(),
        operations: plan.rough_cut.operations,
    }
    .apply(&mut project);

    assert!(!project.audio_sync.uses_track_clips);
    let remaining_bgm_clips = project
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .map_or(0, |t| {
            t.clips
                .iter()
                .filter(|c| c.asset_id.as_deref() == Some(bgm_id.as_str()))
                .count()
        });
    assert_eq!(remaining_bgm_clips, 0);

    let nan_samples = vec![
        FrameFlowSample {
            time_us: 0,
            flow_xy: [f32::NAN, f32::INFINITY],
            scene_cut: false,
            weapon_delta: 0.0,
            bg_delta: 0.0,
        },
        FrameFlowSample {
            time_us: 600_000,
            flow_xy: [3.0, 0.0],
            scene_cut: false,
            weapon_delta: 0.0,
            bg_delta: 0.0,
        },
        FrameFlowSample {
            time_us: 1_500_000,
            flow_xy: [3.0, 0.0],
            scene_cut: false,
            weapon_delta: 0.0,
            bg_delta: 0.0,
        },
    ];
    let segs = extract_best_footage_segments(&kill_id, &nan_samples, 2);
    assert!(!segs.is_empty());
    assert!(segs.iter().all(|s| s.score.is_finite()
        && s.flow_coherence.is_finite()
        && s.mean_flow_mag.is_finite()
        && s.entry_flow_xy[0].is_finite()
        && s.exit_flow_xy[0].is_finite()));
}

#[test]
fn auto_twixtor_and_rough_cut_remove_orphaned_linked_game_audio_clips() {
    let virtual_track = build_virtual_beat_track(None, u64::MAX);
    assert!(virtual_track.markers.len() <= 4_096);

    let make_project = || {
        let mut project = ProjectSchema::new("LinkedAudioCleanup", 1920, 1080, Rational::FPS_60)
            .with_editing_tracks();
        let kill_id = "kill-src".to_string();
        project.assets.insert(
            kill_id.clone(),
            MediaAsset {
                id: kill_id.clone(),
                name: "kill.mp4".to_string(),
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::LeaveInPlace,
                original_path: "/tmp/kill.mp4".to_string(),
                bundle_rel_path: None,
                proxy_rel_path: None,
                waveform_rel_path: None,
                thumbnail_rel_path: None,
                content_hash_xxh3: String::new(),
                file_size_bytes: 0,
                duration_us: 8_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_60),
                is_vfr: false,
                proxy_status: ProxyStatus::None,
                is_offline: false,
                corrupt_intervals: Vec::new(),
                game_profile: Some(GameProfile::Valorant),
                highlights: vec![HighlightCandidate {
                    id: "hl-1".to_string(),
                    asset_id: kill_id.clone(),
                    source_time_us: 3_000_000,
                    flick_start_us: 2_800_000,
                    shot_impact_us: 3_000_000,
                    kill_confirm_us: 3_060_000,
                    window_us: TimeRangeUs::new(1_500_000, 4_500_000),
                    kind: HighlightEventKind::Kill,
                    weapon: WeaponClass::OneTapRifle,
                    confidence: 0.9,
                    excitement: 0.85,
                    flick_velocity_score: 0.7,
                    audio_transient_score: 0.8,
                    entry_flow_xy: [1.0, 0.0],
                    exit_flow_xy: [1.0, 0.0],
                    focus_uv: [0.5, 0.5],
                    source: HighlightSource::MultiModalAi,
                    accepted: true,
                    weapon_bounce_us: None,
                }],
                clip_role: ClipRole::KillClip,
                footage_segments: Vec::new(),
                scene_cuts_us: Vec::new(),
            },
        );
        let mk_clip = |id: &str| vel_schema::Clip {
            id: id.to_string(),
            asset_id: Some(kill_id.clone()),
            name: id.to_string(),
            timeline_start_us: 0,
            duration_us: 5_000_000,
            source_in_us: 0,
            velocity: Default::default(),
            motion_blur: Default::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: Default::default(),
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        project
            .tracks
            .iter_mut()
            .rfind(|t| t.kind == vel_schema::TrackKind::Video)
            .unwrap()
            .clips
            .push(mk_clip("old-vid"));
        let audio = project
            .tracks
            .iter_mut()
            .rfind(|t| t.kind == vel_schema::TrackKind::Audio)
            .unwrap();
        audio.clips.push(mk_clip("old-vid-audio"));
        audio.clips.push(mk_clip("unrelated-sfx"));
        project
    };

    let mut p1 = make_project();
    let plan = assemble_auto_twixtor_choreography(&p1, &AiRoughCutSpec::default());
    ProjectTransaction {
        seq: 1,
        label: "Twixtor".to_string(),
        operations: plan.rough_cut.operations,
    }
    .apply(&mut p1);
    assert!(p1.find_clip("old-vid").is_none());
    assert!(p1.find_clip("old-vid-audio").is_none());
    assert!(p1.find_clip("unrelated-sfx").is_some());

    let mut p2 = make_project();
    let rough = assemble_ai_rough_cut(&p2, &AiRoughCutSpec::default());
    ProjectTransaction {
        seq: 1,
        label: "RoughCut".to_string(),
        operations: rough.operations,
    }
    .apply(&mut p2);
    assert!(p2.find_clip("old-vid").is_none());
    assert!(p2.find_clip("old-vid-audio").is_none());
    assert!(p2.find_clip("unrelated-sfx").is_some());

    let mut locked_p = make_project();
    for track in locked_p
        .tracks
        .iter_mut()
        .filter(|t| t.kind == vel_schema::TrackKind::Video)
    {
        track.locked = true;
    }
    let locked_twix = assemble_auto_twixtor_choreography(&locked_p, &AiRoughCutSpec::default());
    assert_eq!(locked_twix.rough_cut.clip_count, 0);
    assert!(locked_twix.rough_cut.operations.is_empty());
    let locked_rough = assemble_ai_rough_cut(&locked_p, &AiRoughCutSpec::default());
    assert_eq!(locked_rough.clip_count, 0);
    assert!(locked_rough.operations.is_empty());
}
