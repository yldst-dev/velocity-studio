use std::collections::HashMap;
use std::f32::consts::TAU;

use vel_audio::{MIX_SAMPLE_RATE, TimelineMixer, mix_timeline_window, resample_interleaved};
use vel_schema::{
    Clip, LayerBlendMode, MotionBlurConfig, ProjectOp, ProjectSchema, ProjectTransaction, Rational,
    TimeUs, TrackKind, VelocityConfig, VelocityKeyframe, VelocityTimeLut,
};

const RATE: usize = MIX_SAMPLE_RATE as usize;

fn clip(id: &str, start_us: TimeUs, duration_us: TimeUs, source_in_us: TimeUs) -> Clip {
    Clip {
        id: id.to_string(),
        asset_id: Some("asset".to_string()),
        name: id.to_string(),
        timeline_start_us: start_us,
        duration_us,
        source_in_us,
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
    }
}

fn velocity(points: &[(TimeUs, f32)], preserve_audio_pitch: bool) -> VelocityConfig {
    VelocityConfig {
        enabled: true,
        preserve_audio_pitch,
        keyframes: points
            .iter()
            .map(|&(local_time_us, speed)| VelocityKeyframe::linear(local_time_us, speed))
            .collect(),
        ..VelocityConfig::default()
    }
}

fn project_with(kind: TrackKind, clips: Vec<Clip>) -> ProjectSchema {
    let mut project = ProjectSchema::new("mixer", 1920, 1080, Rational::new(60, 1));
    let track = project
        .tracks
        .iter_mut()
        .find(|track| track.kind == kind)
        .expect("default track");
    track.clips = clips;
    project
}

fn stereo_sine(freq: f32, seconds: usize) -> Vec<f32> {
    (0..RATE * seconds)
        .flat_map(|i| {
            let v = (TAU * freq * (i as f32 / RATE as f32)).sin() * 0.5;
            [v, v]
        })
        .collect()
}

fn zero_crossing_hz(stereo: &[f32]) -> f32 {
    let left: Vec<f32> = stereo.iter().step_by(2).copied().collect();
    let crossings = left
        .windows(2)
        .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
        .count();
    crossings as f32 * RATE as f32 / left.len() as f32
}

fn mix_in_chunks(
    project: &ProjectSchema,
    sources: &HashMap<String, Vec<f32>>,
    frames: usize,
    chunk: usize,
) -> Vec<f32> {
    let mut mixer = TimelineMixer::default();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor < frames {
        let take = chunk.min(frames - cursor);
        out.extend(mixer.mix_frames(project, sources, cursor as u64, take));
        cursor += take;
    }
    out
}

#[test]
fn unity_speed_playback_is_sample_exact() {
    let source: Vec<f32> = (0..RATE * 2 * 2)
        .map(|i| ((i * 7919) % 1000) as f32 / 1250.0 - 0.4)
        .collect();
    let project = project_with(
        TrackKind::Video,
        vec![clip("a", 500_000, 1_000_000, 250_000)],
    );
    let sources = HashMap::from([("asset".to_string(), source.clone())]);

    let mixed = mix_timeline_window(&project, &sources, 0, 2_000_000);
    let clip_from = RATE / 2 * 2;
    let source_from = RATE / 4 * 2;
    assert!(mixed[..clip_from].iter().all(|&v| v == 0.0));
    assert_eq!(
        &mixed[clip_from..clip_from + RATE * 2],
        &source[source_from..source_from + RATE * 2]
    );
    assert!(mixed[clip_from + RATE * 2..].iter().all(|&v| v == 0.0));
}

#[test]
fn chunked_mix_matches_single_pass_mix() {
    for preserve in [true, false] {
        let mut retimed = clip("a", 100_000, 1_500_000, 0);
        retimed.velocity = velocity(&[(0, 1.0), (700_000, 3.0), (1_500_000, 0.4)], preserve);
        let project = project_with(TrackKind::Video, vec![retimed]);
        let sources = HashMap::from([("asset".to_string(), stereo_sine(330.0, 6))]);
        let whole = mix_timeline_window(&project, &sources, 0, 2_000_000);
        let chunked = mix_in_chunks(&project, &sources, RATE * 2, 1_111);
        assert_eq!(whole, chunked, "preserve_audio_pitch={preserve}");
    }
}

#[test]
fn constant_speed_keeps_or_shifts_pitch_on_request() {
    for (speed, preserve, expected_hz) in [
        (0.5, true, 440.0),
        (2.0, true, 440.0),
        (2.0, false, 880.0),
        (0.5, false, 220.0),
    ] {
        let mut retimed = clip("a", 0, 1_000_000, 0);
        retimed.velocity = velocity(&[(0, speed)], preserve);
        let project = project_with(TrackKind::Video, vec![retimed]);
        let sources = HashMap::from([("asset".to_string(), stereo_sine(440.0, 3))]);
        let mixed = mix_timeline_window(&project, &sources, 0, 1_000_000);
        let hz = zero_crossing_hz(&mixed);
        assert!(
            (hz - expected_hz).abs() < 6.0,
            "speed={speed} preserve={preserve} expected={expected_hz} got={hz}"
        );
        let peak = mixed.iter().fold(0.0f32, |acc, v| acc.max(v.abs()));
        assert!((0.45..0.56).contains(&peak), "peak={peak}");
    }
}

#[test]
fn velocity_ramp_keeps_audio_events_in_sync_with_video() {
    let burst_starts = [40_000usize, 90_000, 150_000];
    let mut source = vec![0.0f32; RATE * 5 * 2];
    for &start in &burst_starts {
        for i in 0..960 {
            let v = (TAU * 1_000.0 * i as f32 / RATE as f32).sin() * 0.5;
            source[(start + i) * 2] = v;
            source[(start + i) * 2 + 1] = v;
        }
    }
    for preserve in [true, false] {
        let mut retimed = clip("a", 0, 3_000_000, 0);
        retimed.velocity = velocity(&[(0, 0.5), (1_500_000, 4.0), (3_000_000, 0.5)], preserve);
        let lut = VelocityTimeLut::build(&retimed.velocity, 3_000_000, 0, Rational::new(60, 1));
        let project = project_with(TrackKind::Video, vec![retimed]);
        let sources = HashMap::from([("asset".to_string(), source.clone())]);
        let mixed = mix_timeline_window(&project, &sources, 0, 3_000_000);
        for &start in &burst_starts {
            let source_us = start as f64 * 1e6 / RATE as f64;
            let expected = (0..RATE * 3)
                .find(|&f| lut.source_time_at(f as f64 * 1e6 / RATE as f64) >= source_us)
                .expect("burst is inside the clip");
            let tolerance = RATE / 40;
            let window = expected - tolerance..expected + tolerance;
            let energy: f32 = window.clone().map(|f| mixed[f * 2].powi(2)).sum();
            assert!(
                energy > 1.0,
                "preserve={preserve} burst at source frame {start} missing near {expected}, energy={energy}"
            );
        }
    }
}

#[test]
fn linked_audio_clip_follows_parent_velocity() {
    let mut project = project_with(TrackKind::Video, vec![clip("a", 0, 1_000_000, 0)]);
    project
        .tracks
        .iter_mut()
        .find(|track| track.kind == TrackKind::Audio)
        .expect("audio track")
        .clips
        .push(clip("a-audio", 0, 1_000_000, 0));
    let config = velocity(&[(0, 2.0)], true);
    ProjectTransaction {
        seq: 1,
        label: "velocity".to_string(),
        operations: vec![ProjectOp::SetClipVelocity {
            clip_id: "a".to_string(),
            velocity: config.clone(),
        }],
    }
    .apply(&mut project);
    let linked = project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .find(|clip| clip.id == "a-audio")
        .expect("linked clip");
    assert_eq!(linked.velocity.keyframes, config.sanitized().keyframes);
    assert!(linked.velocity.enabled);
}

#[test]
fn loud_mix_is_limited_without_steps() {
    let ramp: Vec<f32> = (0..RATE)
        .flat_map(|i| [i as f32 / RATE as f32 * 3.0; 2])
        .collect();
    let project = project_with(TrackKind::Video, vec![clip("a", 0, 1_000_000, 0)]);
    let sources = HashMap::from([("asset".to_string(), ramp)]);
    let mixed = mix_timeline_window(&project, &sources, 0, 1_000_000);
    for pair in mixed
        .as_chunks::<2>()
        .0
        .iter()
        .collect::<Vec<_>>()
        .windows(2)
    {
        let delta = pair[1][0] - pair[0][0];
        assert!((-1e-6..1e-3).contains(&delta), "discontinuity {delta}");
        assert!(pair[1][0] <= 1.0);
    }
}

#[test]
fn resampler_is_time_aligned_and_rejects_aliases() {
    let mut impulse = vec![0.0f32; 44_100];
    impulse[22_050] = 1.0;
    let out = resample_interleaved(&impulse, 1, 44_100, 48_000).expect("resample");
    assert!(out.len().abs_diff(48_000) <= 1, "len={}", out.len());
    let peak_at = (0..out.len())
        .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
        .expect("samples");
    assert!(peak_at.abs_diff(24_000) <= 1, "peak at {peak_at}");

    let ultrasonic: Vec<f32> = (0..96_000)
        .map(|i| (TAU * 30_000.0 * (i as f32 / 96_000.0)).sin() * 0.5)
        .collect();
    let folded = resample_interleaved(&ultrasonic, 1, 96_000, 48_000).expect("resample");
    let middle = &folded[4_800..43_200];
    let peak = middle.iter().fold(0.0f32, |acc, v| acc.max(v.abs()));
    assert!(peak < 0.005, "aliased energy {peak}");
}

#[test]
fn svf_lowpass_muffle_sweep_and_song_structure_work() {
    let dur_frames = RATE;
    let mut hi_tone = vec![0.0f32; dur_frames * 2];
    for i in 0..dur_frames {
        let t = i as f32 / RATE as f32;
        let s = (TAU * 5_000.0 * t).sin() * 0.4 + (TAU * 90.0 * t).sin() * 0.25;
        hi_tone[i * 2] = s;
        hi_tone[i * 2 + 1] = s;
    }

    let mut project = vel_schema::ProjectSchema::new("MuffleTest", 1920, 1080, Rational::FPS_60);
    project.audio_sync.bgm_asset_id = Some("bgm".to_string());
    project.audio_sync.filter_curves = vec![vel_schema::AudioFilterCurve {
        id: "lpf".to_string(),
        name: "Muffle".to_string(),
        enabled: true,
        kind: vel_schema::AudioFilterKind::LowPassSvf,
        target: vel_schema::AudioFilterTarget::BgmBus,
        keyframes: vec![
            vel_schema::FilterKeyframe {
                id: "k0".to_string(),
                time_us: 0,
                cutoff_hz: 240.0,
                resonance_q: 0.9,
                wet_mix: 1.0,
                gain_db: 0.0,
            },
            vel_schema::FilterKeyframe {
                id: "k1".to_string(),
                time_us: 500_000,
                cutoff_hz: 240.0,
                resonance_q: 0.9,
                wet_mix: 1.0,
                gain_db: 0.0,
            },
            vel_schema::FilterKeyframe {
                id: "k2".to_string(),
                time_us: 550_000,
                cutoff_hz: 20_000.0,
                resonance_q: 0.72,
                wet_mix: 0.0,
                gain_db: 0.0,
            },
        ],
    }];

    let sources = HashMap::from([("bgm".to_string(), hi_tone)]);
    let mixed = mix_timeline_window(&project, &sources, 0, 1_000_000);
    let muffled_rms: f32 = (4_800..20_000)
        .map(|f| mixed[f * 2] * mixed[f * 2])
        .sum::<f32>()
        .sqrt();
    let open_rms: f32 = (30_000..45_200)
        .map(|f| mixed[f * 2] * mixed[f * 2])
        .sum::<f32>()
        .sqrt();
    assert!(
        muffled_rms < open_rms * 0.72,
        "expected 240Hz SVF muffle to attenuate 5kHz component: muffled={muffled_rms}, open={open_rms}"
    );

    let sr = 48_000u32;
    let total_sec = 16usize;
    let mut song = vec![0.0f32; sr as usize * total_sec];
    for (i, sample) in song.iter_mut().enumerate() {
        let t = i as f32 / sr as f32;
        let beat_phase = (t * 2.0) % 1.0;
        let amp = if t < 6.0 {
            0.12
        } else if t < 7.5 {
            0.01
        } else {
            0.85
        };
        let kick = (-beat_phase * 28.0).exp() * (TAU * 65.0 * t).sin();
        *sample = amp * (kick + 0.25 * (TAU * 440.0 * t).sin());
    }
    let mut track = vel_audio::analyze_audio_beats(&song, sr, Some("bgm".to_string()));
    let sections = vel_audio::analyze_song_structure(&song, sr, &mut track);
    assert!(!sections.is_empty());
    assert!(
        sections
            .iter()
            .any(|s| s.kind == vel_schema::SongSectionKind::Drop)
    );
    let auto_curves = vel_audio::build_pre_drop_muffle_curves(&sections, track.bpm, 260.0);
    assert!(!auto_curves.is_empty());
}

fn constant_sources(value: f32) -> HashMap<String, Vec<f32>> {
    HashMap::from([("asset".to_string(), vec![value; RATE * 2 * 4])])
}

#[test]
fn fades_shape_the_clip_edges_in_every_chunk_size() {
    let mut faded = clip("a", 0, 2_000_000, 0);
    faded.adjust.fade_in_us = 500_000;
    faded.adjust.fade_out_us = 500_000;
    let project = project_with(TrackKind::Video, vec![faded]);
    let sources = constant_sources(0.4);
    let mixed = mix_in_chunks(&project, &sources, RATE * 2, 777);
    let level = |seconds: f32| mixed[(seconds * RATE as f32) as usize * 2];
    assert!(level(0.0).abs() < 1e-3);
    assert!(level(0.1) < level(0.3) && level(0.3) < level(0.5));
    assert!((level(1.0) - 0.4).abs() < 1e-4);
    assert!(level(1.9) < level(1.7) && level(1.7) < level(1.5));
    assert!(mixed[RATE * 4 - 2].abs() < 1e-3);
    assert_eq!(mixed, mix_timeline_window(&project, &sources, 0, 2_000_000));
}

#[test]
fn solo_silences_every_other_track_and_the_song() {
    let mut project =
        ProjectSchema::new("solo", 1920, 1080, Rational::FPS_60).with_editing_tracks();
    project.tracks[2].clips = vec![clip("video", 0, 1_000_000, 0)];
    project.tracks[4].clips = vec![clip("sfx", 0, 1_000_000, 0)];
    project.audio_sync.bgm_asset_id = Some("asset".to_string());
    let sources = constant_sources(0.1);
    let level = |project: &ProjectSchema| mix_timeline_window(project, &sources, 0, 100_000)[2_000];
    assert!((level(&project) - 0.3).abs() < 1e-3);
    project.tracks[4].solo = true;
    assert!((level(&project) - 0.1).abs() < 1e-3);
    project.tracks[3].solo = true;
    assert!((level(&project) - 0.2).abs() < 1e-3);
}

#[test]
fn detached_audio_replaces_the_sound_inside_the_video_clip() {
    let mut project =
        ProjectSchema::new("link", 1920, 1080, Rational::FPS_60).with_editing_tracks();
    project.tracks[2].clips = vec![clip("video", 0, 1_000_000, 0)];
    let mut detached = clip("video-audio", 0, 1_000_000, 0);
    detached.volume_db = -6.0206;
    project.tracks[4].clips = vec![detached];
    let mixed = mix_timeline_window(&project, &constant_sources(0.4), 0, 100_000);
    assert!((mixed[2_000] - 0.2).abs() < 1e-3, "{}", mixed[2_000]);
}

#[test]
fn bgm_auto_trim_fades_boundary_xfade_procedural_sfx_and_minus_0_3_dbfs_limiter() {
    let mut left_clip = clip("c1", 0, 1_000_000, 0);
    left_clip.adjust.whip_exit = true;
    let mut right_clip = clip("c2", 1_000_000, 1_000_000, 0);
    right_clip.asset_id = Some("neg".to_string());
    right_clip.adjust.whip_entry = true;
    let mut project = project_with(TrackKind::Video, vec![left_clip, right_clip]);
    project.audio_sync.sfx_punch_gain = 0.0;
    let sources = HashMap::from([
        ("asset".to_string(), vec![0.5f32; RATE * 4]),
        ("neg".to_string(), vec![-0.5f32; RATE * 4]),
    ]);
    let mixed = mix_timeline_window(&project, &sources, 0, 2_000_000);
    let cut_idx = RATE * 2;
    let max_step = ((cut_idx - 200)..(cut_idx + 200))
        .step_by(2)
        .map(|i| (mixed[i] - mixed[i - 2]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_step < 0.05,
        "25ms equal-power boundary crossfade must prevent click discontinuity: max_step={max_step}"
    );

    let mut sub_buf = vec![0.0f32; RATE];
    vel_audio::mix_procedural_impact_sub_drop(&mut sub_buf, 0, 100_000, 0.8);
    let sub_peak: f32 = sub_buf.iter().map(|v| v.abs()).fold(0.0, f32::max);
    assert!(
        sub_peak > 0.15,
        "sub-drop must generate punchy low end: {sub_peak}"
    );
    let after_end_peak: f32 = sub_buf[(RATE / 2)..]
        .iter()
        .map(|v| v.abs())
        .fold(0.0, f32::max);
    assert!(
        after_end_peak < 1e-5,
        "sub-drop must finish cleanly after 140ms"
    );

    let mut whoosh_buf = vec![0.0f32; RATE];
    vel_audio::mix_procedural_whip_whoosh(&mut whoosh_buf, 0, 250_000, 0.8);
    let whoosh_peak: f32 = whoosh_buf.iter().map(|v| v.abs()).fold(0.0, f32::max);
    assert!(
        whoosh_peak > 0.05,
        "whip whoosh must generate audible sweep: {whoosh_peak}"
    );

    let mut fast_clip = clip("fast", 0, 2_000_000, 0);
    fast_clip.asset_id = None;
    fast_clip.velocity.enabled = true;
    fast_clip.velocity.keyframes = vec![
        vel_schema::VelocityKeyframe::linear(0, 1.0),
        vel_schema::VelocityKeyframe::linear(500_000, 4.0),
        vel_schema::VelocityKeyframe::linear(2_000_000, 1.0),
    ];
    let mut preset_proj = project_with(TrackKind::Video, vec![fast_clip]);
    preset_proj.audio_sync.sfx_punch_gain = 0.75;
    let empty_sources: HashMap<String, Vec<f32>> = HashMap::new();
    let silent = mix_timeline_window(&preset_proj, &empty_sources, 0, 2_000_000);
    let preset_peak = silent.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    assert_eq!(
        preset_peak, 0.0,
        "velocity preset keyframes must never synthesize ding/whoosh tones"
    );

    let mut bgm_proj = ProjectSchema::new("trim", 1920, 1080, Rational::FPS_60);
    bgm_proj.audio_sync.bgm_asset_id = Some("bgm".to_string());
    bgm_proj.audio_sync.trim_start_us = 1_000_000;
    bgm_proj.audio_sync.trim_end_us = Some(3_000_000);
    bgm_proj.audio_sync.fade_in_ms = 200;
    bgm_proj.audio_sync.fade_out_ms = 800;
    bgm_proj.audio_sync.volume_db = 12.0;
    let mut bgm_pcm = vec![0.0f32; RATE * 2 * 4];
    for frame in RATE..(RATE * 3) {
        bgm_pcm[frame * 2] = 0.85;
        bgm_pcm[frame * 2 + 1] = 0.85;
    }
    let bgm_sources = HashMap::from([("bgm".to_string(), bgm_pcm)]);
    let trimmed = mix_timeline_window(&bgm_proj, &bgm_sources, 0, 2_500_000);
    let chunked = mix_in_chunks(&bgm_proj, &bgm_sources, RATE * 5 / 2, 1_333);
    assert_eq!(trimmed, chunked);
    assert!(trimmed[0].abs() < 0.05, "fade-in must start near 0");
    assert!(
        trimmed[RATE * 4 - 2].abs() < 0.05,
        "fade-out must end near 0"
    );
    assert!(
        trimmed[RATE * 4 + 400].abs() < 1e-5,
        "audio after trim_end must be silent"
    );
    let peak = trimmed.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    assert!(
        peak <= vel_audio::LIMIT_CEILING + 1e-5,
        "master soft limiter must clamp strictly <= -0.3 dBFS ({}), got {peak}",
        vel_audio::LIMIT_CEILING
    );
}

#[test]
fn svf_filter_curves_recover_cleanly_from_non_finite_pcm_spikes() {
    use vel_schema::{AudioFilterCurve, AudioFilterKind, AudioFilterTarget, FilterKeyframe};

    let mut project =
        ProjectSchema::new("nan_svf", 1920, 1080, Rational::FPS_60).with_editing_tracks();
    project.audio_sync.bgm_asset_id = Some("bgm".to_string());
    project.audio_sync.filter_curves = vec![AudioFilterCurve {
        id: "lpf_guard".to_string(),
        name: "LPF Guard".to_string(),
        enabled: true,
        target: AudioFilterTarget::BgmBus,
        kind: AudioFilterKind::LowPassSvf,
        keyframes: vec![
            FilterKeyframe {
                id: "k1".to_string(),
                time_us: 0,
                cutoff_hz: 600.0,
                resonance_q: 2.0,
                wet_mix: 1.0,
                gain_db: 0.0,
            },
            FilterKeyframe {
                id: "k2".to_string(),
                time_us: 1_000_000,
                cutoff_hz: 2400.0,
                resonance_q: 1.0,
                wet_mix: 1.0,
                gain_db: 0.0,
            },
        ],
    }];

    let mut pcm = vec![0.35f32; RATE * 2];
    pcm[200] = f32::NAN;
    pcm[201] = f32::INFINITY;
    pcm[202] = f32::NEG_INFINITY;
    let sources = HashMap::from([("bgm".to_string(), pcm)]);

    let mixed = mix_timeline_window(&project, &sources, 0, 500_000);
    assert!(
        mixed.iter().all(|s| s.is_finite()),
        "SVF filter must never output NaN/Inf after non-finite input spikes"
    );
    let tail_energy = mixed[mixed.len() - 400..]
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert!(
        tail_energy > 0.1,
        "SVF must recover to audible signal after NaN spike: {tail_energy}"
    );
}

#[test]
fn mix_frames_into_matches_mix_frames_and_reuses_capacity() {
    let mut project =
        ProjectSchema::new("reuse", 1920, 1080, Rational::FPS_60).with_editing_tracks();
    project.tracks[2].clips = vec![clip("v1", 0, 1_000_000, 0)];
    project.audio_sync.bgm_asset_id = Some("asset".to_string());
    let sources = constant_sources(0.25);

    let mut mixer_alloc = TimelineMixer::default();
    let mut mixer_reuse = TimelineMixer::default();
    let mut scratch = Vec::with_capacity(1_024 * 2);
    let initial_cap = scratch.capacity();
    for block in 0..8u64 {
        let start = block * 1_024;
        let expected = mixer_alloc.mix_frames(&project, &sources, start, 1_024);
        mixer_reuse.mix_frames_into(&project, &sources, start, 1_024, &mut scratch);
        assert_eq!(scratch, expected);
        assert_eq!(scratch.capacity(), initial_cap);
    }
}

#[test]
fn seeded_fuzz_chunked_mixing_and_limiter_invariants() {
    use vel_schema::{AudioFilterCurve, AudioFilterKind, AudioFilterTarget, FilterKeyframe};

    struct Rng(u64);
    impl Rng {
        fn u64(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn f32(&mut self, lo: f32, hi: f32) -> f32 {
            let u = ((self.u64() >> 40) as f32) / ((1u32 << 24) as f32);
            lo + u * (hi - lo)
        }
    }
    let mut rng = Rng(0xA0D1_0F02_4800_0048);

    let tone: Vec<f32> = (0..(RATE * 3))
        .flat_map(|i| {
            let v = (std::f32::consts::TAU * 220.0 * i as f32 / RATE as f32).sin() * 0.55;
            [v, v * 0.8]
        })
        .collect();
    let sources = HashMap::from([("asset".to_string(), tone)]);

    for case in 0..40usize {
        let mut project =
            ProjectSchema::new("FuzzMix", 1920, 1080, Rational::FPS_60).with_editing_tracks();
        project.audio_sync.bgm_asset_id = Some("asset".to_string());
        project.audio_sync.volume_db = rng.f32(-18.0, 9.0);
        project.audio_sync.fade_in_ms = (rng.u64() % 200) as u32;
        project.audio_sync.fade_out_ms = (rng.u64() % 300) as u32;
        project.audio_sync.sfx_punch_gain = rng.f32(0.0, 1.2);

        let mut vclip = clip("v1", rng.u64() % 300_000, 700_000, 0);
        vclip.volume_db = rng.f32(-12.0, 8.0);
        vclip.adjust.fade_in_us = rng.u64() % 80_000;
        vclip.adjust.fade_out_us = rng.u64() % 80_000;
        if case.is_multiple_of(2) {
            vclip.velocity = VelocityConfig {
                enabled: true,
                keyframes: vec![
                    VelocityKeyframe::linear(0, rng.f32(0.15, 2.5)),
                    VelocityKeyframe::linear(350_000, rng.f32(0.15, 3.0)),
                    VelocityKeyframe::linear(700_000, rng.f32(0.25, 2.5)),
                ],
                ..VelocityConfig::default()
            };
        }
        project.tracks[2].clips = vec![vclip];

        if case.is_multiple_of(3) {
            project.audio_sync.filter_curves = vec![AudioFilterCurve {
                id: format!("flt-{case}"),
                name: "Fuzz LPF".to_string(),
                enabled: true,
                kind: AudioFilterKind::LowPassSvf,
                target: AudioFilterTarget::BgmBus,
                keyframes: vec![
                    FilterKeyframe {
                        id: "f1".to_string(),
                        time_us: 0,
                        cutoff_hz: rng.f32(200.0, 1200.0),
                        resonance_q: rng.f32(0.7, 3.0),
                        wet_mix: rng.f32(0.2, 1.0),
                        gain_db: rng.f32(-6.0, 2.0),
                    },
                    FilterKeyframe {
                        id: "f2".to_string(),
                        time_us: 1_000_000,
                        cutoff_hz: rng.f32(1500.0, 8000.0),
                        resonance_q: 1.0,
                        wet_mix: rng.f32(0.0, 0.8),
                        gain_db: 0.0,
                    },
                ],
            }];
        }

        let total_frames = RATE;
        let chunk_frames = [64usize, 192, 512, 1_024, 1_333][case % 5];
        let single = mix_timeline_window(&project, &sources, 0, 1_000_000);
        let mut chunked_mixer = TimelineMixer::default();
        let mut scratch = Vec::with_capacity(chunk_frames * 2);
        let mut chunked = Vec::with_capacity(total_frames * 2);
        let mut cursor = 0u64;
        while (cursor as usize) < total_frames {
            let take = chunk_frames.min(total_frames - cursor as usize);
            chunked_mixer.mix_frames_into(&project, &sources, cursor, take, &mut scratch);
            chunked.extend_from_slice(&scratch);
            cursor += take as u64;
        }
        assert_eq!(single.len(), chunked.len());
        let mut max_diff = 0.0f32;
        for (&a, &b) in single.iter().zip(&chunked) {
            assert!(
                a.is_finite() && b.is_finite(),
                "case {case} non-finite audio"
            );
            assert!(
                a.abs() <= vel_audio::LIMIT_CEILING + 1e-5
                    && b.abs() <= vel_audio::LIMIT_CEILING + 1e-5,
                "case {case} exceeded limiter ceiling"
            );
            max_diff = max_diff.max((a - b).abs());
        }
        assert!(
            max_diff < 5e-3,
            "case {case} (chunk={chunk_frames}) chunked vs single-pass mismatch: max_diff={max_diff}"
        );
    }
}

#[test]
fn non_finite_gain_limiter_slowmo_and_retimer_source_stay_finite() {
    assert_eq!(vel_audio::db_to_linear(f32::NAN), 1.0);
    assert_eq!(vel_audio::db_to_linear(f32::INFINITY), 1.0);
    assert_eq!(vel_audio::soft_limit(f32::NAN), 0.0);
    assert_eq!(vel_audio::soft_limit(f32::NEG_INFINITY), 0.0);

    let (gain, cutoff) = vel_audio::slowmo_audio_mask(f32::NAN, None);
    assert_eq!(gain, 1.0);
    assert!(cutoff.is_finite() && cutoff >= 10_000.0);

    let mut bad_pcm = stereo_sine(440.0, 2);
    for i in 100..200 {
        bad_pcm[i * 2] = f32::NAN;
        bad_pcm[i * 2 + 1] = f32::INFINITY;
    }
    let mut retimed = clip("slow", 0, 1_000_000, 0);
    retimed.velocity = velocity(&[(0, 0.25)], true);
    retimed.volume_db = f32::NAN;
    let project = project_with(TrackKind::Video, vec![retimed]);
    let sources = HashMap::from([("asset".to_string(), bad_pcm)]);
    let mixed = mix_timeline_window(&project, &sources, 0, 1_000_000);
    assert!(mixed.iter().all(|s| s.is_finite()));
    let tail_energy: f32 = mixed[RATE..RATE + 4096].iter().map(|s| s * s).sum();
    assert!(
        tail_energy > 1.0,
        "retimer LPF must recover after NaN burst instead of latching: tail_energy={tail_energy}"
    );

    let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(64);
    for sample in [f32::NAN, f32::INFINITY, 0.25, -0.25, 0.5, -0.5, 0.25, -0.25] {
        let _ = prod.push(sample);
    }
    let mut stage = vel_audio::ResamplingOutputStage::new(48_000, 44_100, 2);
    let mut last_out = [0.0f32; 8];
    let mut empty = [];
    assert_eq!(
        stage.render_block(&mut cons, &mut empty, 1.0, 0, &mut last_out),
        0
    );
    let mut out = vec![0.0f32; 16];
    let _ = stage.render_block(&mut cons, &mut out, f32::NAN, 0, &mut last_out);
    assert!(out.iter().all(|s| s.is_finite()));
    let clock = vel_audio::MasterAudioClock::new(48_000);
    clock.seek_us(u64::MAX);
    assert!(clock.position_us() > 0);
    assert!(clock.interpolated_position_us() >= clock.position_us());
}
