use std::collections::HashMap;
use std::f32::consts::TAU;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use tempfile::TempDir;
use vel_audio::{
    MIX_SAMPLE_RATE, MasterAudioClock, WaveformCache, analyze_audio_beats, db_to_linear,
    decode_audio_file, mix_sfx_at_sample, mix_timeline_window, resample_interleaved, to_stereo_48k,
};
use vel_schema::{
    BeatKind, Clip, LayerBlendMode, MotionBlurConfig, ProjectSchema, Rational, TrackKind,
    VelocityConfig, VelocityKeyframe,
};

fn write_wav_pcm16(path: &Path, sample_rate: u32, mono: &[f32]) {
    let num_samples = mono.len() as u32;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;

    let mut file = File::create(path).expect("create wav");
    file.write_all(b"RIFF").expect("riff");
    file.write_all(&riff_size.to_le_bytes()).expect("size");
    file.write_all(b"WAVE").expect("wave");
    file.write_all(b"fmt ").expect("fmt");
    file.write_all(&16u32.to_le_bytes()).expect("fmt len");
    file.write_all(&1u16.to_le_bytes()).expect("pcm");
    file.write_all(&1u16.to_le_bytes()).expect("mono");
    file.write_all(&sample_rate.to_le_bytes()).expect("sr");
    file.write_all(&(sample_rate * 2).to_le_bytes())
        .expect("byte rate");
    file.write_all(&2u16.to_le_bytes()).expect("block align");
    file.write_all(&16u16.to_le_bytes()).expect("bits");
    file.write_all(b"data").expect("data");
    file.write_all(&data_bytes.to_le_bytes())
        .expect("data size");
    for &s in mono {
        let clamped = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        file.write_all(&clamped.to_le_bytes()).expect("sample");
    }
}

#[test]
fn detects_140_bpm_synthetic_track_within_tolerance_and_caches_waveform() {
    let sample_rate = 44_100u32;
    let duration_secs = 8.0f32;
    let total_samples = (sample_rate as f32 * duration_secs) as usize;
    let mut pcm = vec![0.0f32; total_samples];

    let target_bpm = 140.0f64;
    let beat_period_s = 60.0 / target_bpm;
    let mut expected_kicks_us = Vec::new();
    let mut beat_idx = 0usize;

    loop {
        let t_s = 0.25 + beat_idx as f64 * beat_period_s;
        if t_s >= f64::from(duration_secs) - 0.2 {
            break;
        }
        let start = (t_s * f64::from(sample_rate)).round() as usize;
        expected_kicks_us.push((t_s * 1_000_000.0).round() as u64);

        let kick_len = (0.090 * sample_rate as f32) as usize;
        for i in 0..kick_len {
            if start + i >= total_samples {
                break;
            }
            let dt = i as f32 / sample_rate as f32;
            let freq = 110.0 - 50.0 * (dt / 0.090);
            let env = (-dt * 38.0).exp();
            pcm[start + i] += (TAU * freq * dt).sin() * env * 0.85;
        }

        if beat_idx % 2 == 1 {
            let snare_offset =
                start + ((beat_period_s * 0.5) * f64::from(sample_rate)).round() as usize;
            let snare_len = (0.060 * sample_rate as f32) as usize;
            for i in 0..snare_len {
                if snare_offset + i >= total_samples {
                    break;
                }
                let dt = i as f32 / sample_rate as f32;
                let env = (-dt * 55.0).exp();
                pcm[snare_offset + i] +=
                    ((TAU * 420.0 * dt).sin() + (TAU * 910.0 * dt).sin() * 0.6) * env * 0.45;
            }
        }
        beat_idx += 1;
    }

    let dir = TempDir::new().expect("temp dir");
    let wav_path = dir.path().join("track_140bpm.wav");
    write_wav_pcm16(&wav_path, sample_rate, &pcm);

    let decoded = decode_audio_file(&wav_path).expect("symphonia decode wav");
    assert_eq!(decoded.sample_rate, sample_rate);
    assert_eq!(decoded.channels, 1);

    let mono = decoded.to_mono();
    let track = analyze_audio_beats(&mono, decoded.sample_rate, Some("bgm-1".to_string()));
    assert!(
        (track.bpm - 140.0).abs() <= 1.5,
        "expected BPM 140.0 +/- 1.5, got {:.2}",
        track.bpm
    );

    let detected_beats: Vec<u64> = track
        .markers
        .iter()
        .filter(|m| matches!(m.kind, BeatKind::Kick | BeatKind::Drop))
        .map(|m| m.time_us)
        .collect();
    let matched = expected_kicks_us
        .iter()
        .filter(|&&gt| detected_beats.iter().any(|&det| det.abs_diff(gt) <= 40_000))
        .count();
    let recall = matched as f64 / expected_kicks_us.len().max(1) as f64;
    assert!(
        recall >= 0.85,
        "expected kick onset recall >= 0.85, got {recall:.2} ({matched}/{})",
        expected_kicks_us.len()
    );

    let wf = WaveformCache::build(&mono, decoded.sample_rate, decoded.duration_us);
    let wf_path = dir.path().join("track.wf");
    wf.write_to_file(&wf_path).expect("write .wf");
    let loaded_wf = WaveformCache::read_from_file(&wf_path).expect("read .wf");
    assert_eq!(loaded_wf.levels.len(), 3);
    assert_eq!(loaded_wf.sample_rate, sample_rate);
    assert_eq!(loaded_wf.levels[0].peaks.len(), wf.levels[0].peaks.len());
}

#[test]
fn resampler_sfx_mix_and_clock_work() {
    let sr = 48_000u32;
    let tone: Vec<f32> = (0..sr as usize)
        .map(|i| (TAU * 440.0 * (i as f32 / sr as f32)).sin() * 0.6)
        .collect();

    let resampled = resample_interleaved(&tone[..8192], 1, 48_000, 44_100).expect("resample");
    assert!(!resampled.is_empty());

    let mut mix = vec![0.0f32; 1000];
    mix_sfx_at_sample(&mut mix, &[0.5, -0.5, 0.25], 100, 1.0);
    assert_eq!(mix[100], 0.5);
    assert_eq!(mix[101], -0.5);

    let clock = MasterAudioClock::new(48_000);
    clock.seek_us(1_500_000);
    assert_eq!(clock.position_us(), 1_500_000);
    clock.advance_frames(48_000);
    assert_eq!(clock.position_us(), 2_500_000);
}

#[test]
fn timeline_mixer_combines_bgm_retimed_video_and_sfx_with_soft_clipping() {
    let mut project = ProjectSchema::new("mix-test", 1920, 1080, Rational::new(60, 1));
    project.audio_sync.bgm_asset_id = Some("bgm".to_string());
    project.audio_sync.offset_us = 0;

    let velocity = VelocityConfig {
        enabled: true,
        preserve_audio_pitch: true,
        keyframes: vec![
            VelocityKeyframe {
                id: "k0".to_string(),
                local_time_us: 0,
                speed: 0.5,
                handle_in: [0.33, 0.33],
                handle_out: [0.33, 0.33],
            },
            VelocityKeyframe {
                id: "k1".to_string(),
                local_time_us: 1_000_000,
                speed: 0.5,
                handle_in: [0.33, 0.33],
                handle_out: [0.33, 0.33],
            },
        ],
        ..VelocityConfig::default()
    };

    let video_clip = Clip {
        id: "vid-clip".to_string(),
        asset_id: Some("vid-asset".to_string()),
        name: "Video".to_string(),
        timeline_start_us: 0,
        duration_us: 1_000_000,
        source_in_us: 0,
        velocity,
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
    };

    let sfx_clip = Clip {
        id: "sfx-clip".to_string(),
        asset_id: Some("sfx-asset".to_string()),
        name: "Kill SFX".to_string(),
        timeline_start_us: 250_000,
        duration_us: 250_000,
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
    };

    for track in &mut project.tracks {
        match track.kind {
            TrackKind::Video => track.clips.push(video_clip.clone()),
            TrackKind::Audio => track.clips.push(sfx_clip.clone()),
            _ => {}
        }
    }

    let sr = MIX_SAMPLE_RATE as usize;
    let make_stereo_sine = |freq: f32, amp: f32, secs: usize| -> Vec<f32> {
        let mut out = Vec::with_capacity(sr * secs * 2);
        for i in 0..(sr * secs) {
            let v = (TAU * freq * (i as f32 / MIX_SAMPLE_RATE as f32)).sin() * amp;
            out.push(v);
            out.push(v);
        }
        out
    };

    let mut sources = HashMap::new();
    sources.insert("bgm".to_string(), make_stereo_sine(110.0, 0.5, 2));
    sources.insert("vid-asset".to_string(), make_stereo_sine(440.0, 0.45, 2));
    sources.insert("sfx-asset".to_string(), make_stereo_sine(880.0, 0.6, 1));

    let mixed = mix_timeline_window(&project, &sources, 0, 1_000_000);
    assert_eq!(mixed.len(), sr * 2);

    let peak = mixed.iter().fold(0.0f32, |acc, &v| acc.max(v.abs()));
    assert!(peak > 0.5, "expected non-silent mixed audio, peak={peak}");
    assert!(
        peak <= 1.0,
        "expected soft-clipped output <= 1.0, peak={peak}"
    );
    assert!(mixed.iter().all(|v| v.is_finite()));

    let rms_early = (mixed[0..4800].iter().map(|v| v * v).sum::<f32>() / 4800.0).sqrt();
    let rms_sfx = (mixed[(sr / 4) * 2..(sr / 4 + 4800) * 2]
        .iter()
        .map(|v| v * v)
        .sum::<f32>()
        / 9600.0)
        .sqrt();
    assert!(
        rms_sfx > rms_early,
        "expected SFX window to increase energy: early={rms_early:.3}, sfx={rms_sfx:.3}"
    );

    assert_eq!(db_to_linear(-90.0), 0.0);
    assert!((db_to_linear(0.0) - 1.0).abs() < 1e-5);

    let mono_decoded = vel_audio::DecodedAudio {
        sample_rate: 48_000,
        channels: 1,
        duration_us: 100_000,
        interleaved: vec![0.25; 4800],
    };
    let stereo = to_stereo_48k(&mono_decoded).expect("to stereo");
    assert_eq!(stereo.len(), 9600);
    assert_eq!(stereo[0], 0.25);
    assert_eq!(stereo[1], 0.25);
}

#[test]
fn video_audio_mute_bgm_mute_and_volume_db_work_independently() {
    let mut project = ProjectSchema::new("mute-vol-test", 1920, 1080, Rational::new(60, 1));
    project.audio_sync.bgm_asset_id = Some("bgm".to_string());
    project.audio_sync.volume_db = -6.0;

    let video_clip = Clip {
        id: "vclip".to_string(),
        asset_id: Some("vid-asset".to_string()),
        name: "Gameplay".to_string(),
        timeline_start_us: 0,
        duration_us: 500_000,
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: -100.0,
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
    let linked_audio = Clip {
        id: "vclip-audio".to_string(),
        asset_id: Some("vid-asset".to_string()),
        name: "Gameplay Audio".to_string(),
        timeline_start_us: 0,
        duration_us: 500_000,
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
    };

    for track in &mut project.tracks {
        if track.kind == TrackKind::Video {
            track.clips.push(video_clip.clone());
        } else if track.kind == TrackKind::Audio {
            track.clips.push(linked_audio.clone());
        }
    }

    let sr = MIX_SAMPLE_RATE as usize;
    let tone = vec![0.4f32; sr * 2];
    let mut sources = HashMap::new();
    sources.insert("bgm".to_string(), tone.clone());
    sources.insert("vid-asset".to_string(), tone);

    project.audio_sync.muted = true;
    let unmuted_vid = mix_timeline_window(&project, &sources, 0, 200_000);
    let peak_unmuted = unmuted_vid.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        peak_unmuted > 0.35,
        "expected linked video audio active, peak={peak_unmuted}"
    );

    project.tracks[1].clips[0].audio_muted = true;
    let muted_vid = mix_timeline_window(&project, &sources, 0, 200_000);
    let peak_muted = muted_vid.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        peak_muted < 1e-5,
        "muting video clip audio must silence linked -audio clip, peak={peak_muted}"
    );

    project.tracks[1].clips[0].audio_muted = false;
    project.tracks[1].audio_muted = true;
    let muted_vtrack = mix_timeline_window(&project, &sources, 0, 200_000);
    assert!(muted_vtrack.iter().all(|&s| s.abs() < 1e-5));

    project.tracks[1].audio_muted = false;
    project.tracks[1].volume_db = -12.0;
    let quiet_vtrack = mix_timeline_window(&project, &sources, 0, 200_000);
    let peak_quiet = quiet_vtrack.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        peak_quiet < 0.12 && peak_quiet > 0.08,
        "expected -12 dB attenuation, peak={peak_quiet}"
    );

    project.tracks[1].audio_muted = true;
    project.audio_sync.muted = false;
    let bgm_only = mix_timeline_window(&project, &sources, 0, 200_000);
    let peak_bgm = bgm_only.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        (peak_bgm - 0.4 * db_to_linear(-6.0)).abs() < 0.02,
        "expected -6 dB bgm, peak={peak_bgm}"
    );
}

#[test]
fn audio_output_resampling_and_hotswap_rebuild_preserve_clock() {
    use rtrb::RingBuffer;
    use vel_audio::{AudioPlaybackEngine, ResamplingOutputStage, list_output_devices};

    let (mut prod, mut cons) = RingBuffer::<f32>::new(65_536);
    for _ in 0..8_000 {
        let _ = prod.push(0.4);
        let _ = prod.push(-0.2);
    }

    let mut stage_44k = ResamplingOutputStage::new(48_000, 44_100, 2);
    let mut out_44k = vec![0.0f32; 4410 * 2];
    let mut last = [0.0f32; 8];
    let consumed = stage_44k.render_block(&mut cons, &mut out_44k, 1.0, 0, &mut last);
    assert!(
        (4795..=4805).contains(&consumed),
        "expected ~4800 input frames consumed for 4410 frames at 44.1kHz, got {consumed}"
    );
    assert!((out_44k[100] - 0.4).abs() < 0.02);
    assert!((out_44k[101] - (-0.2)).abs() < 0.02);

    let mut stage_mono = ResamplingOutputStage::new(48_000, 48_000, 1);
    let mut out_mono = vec![0.0f32; 256];
    let _ = stage_mono.render_block(&mut cons, &mut out_mono, 1.0, 0, &mut last);
    assert!((out_mono[10] - 0.1).abs() < 0.02);

    let mut stage_6ch = ResamplingOutputStage::new(48_000, 48_000, 6);
    let mut out_6ch = vec![0.0f32; 64 * 6];
    let _ = stage_6ch.render_block(&mut cons, &mut out_6ch, 1.0, 0, &mut last);
    assert!((out_6ch[12] - 0.4).abs() < 0.02);
    assert!((out_6ch[13] - (-0.2)).abs() < 0.02);
    assert_eq!(out_6ch[14], 0.0);
    assert_eq!(out_6ch[17], 0.0);

    let mut engine = AudioPlaybackEngine::create_with_ring(48_000, 2, 16_384);
    engine.clock.seek_us(12_345_000);
    let devices = list_output_devices();
    let fallback_info = engine.rebuild_output(Some("coreaudio:nonexistent-device-id"));
    assert_eq!(engine.clock.position_us(), 12_345_000);
    if !devices.is_empty() {
        assert!(fallback_info.hardware_active);
        assert!(fallback_info.used_fallback_default);
    }

    let default_info = engine.rebuild_output(None);
    assert_eq!(engine.clock.position_us(), 12_345_000);
    if !devices.is_empty() {
        assert!(default_info.hardware_active);
        assert!(!default_info.used_fallback_default);
    }
}

#[test]
fn slowmo_audio_auto_ducks_and_lowpasses_after_impact_attack_hold() {
    let (g_fast, f_fast) = vel_audio::slowmo_audio_mask(0.75, None);
    assert!((g_fast - 1.0).abs() < 1e-4);
    assert!(f_fast >= 17_900.0);

    let (g_hold, f_hold) = vel_audio::slowmo_audio_mask(0.15, Some(30_000));
    assert!(
        (g_hold - 1.0).abs() < 1e-4,
        "attack hold must keep full gain: {g_hold}"
    );
    assert!(
        f_hold >= 17_900.0,
        "attack hold must keep full bandwidth: {f_hold}"
    );

    let (g_slow, f_slow) = vel_audio::slowmo_audio_mask(0.18, Some(120_000));
    assert!(
        g_slow < 0.30,
        "expected deep ducking at 0.18x, got {g_slow}"
    );
    assert!(
        f_slow < 1_100.0,
        "expected low-pass cutoff below 1.1kHz, got {f_slow}"
    );

    let mut project = ProjectSchema::new("SlowMoAudio", 1920, 1080, Rational::FPS_60);
    let clip = Clip {
        id: "slow-vid".to_string(),
        asset_id: Some("gunshot".to_string()),
        name: "Slow".to_string(),
        timeline_start_us: 0,
        duration_us: 600_000,
        source_in_us: 0,
        velocity: VelocityConfig {
            enabled: true,
            preserve_audio_pitch: false,
            keyframes: vec![
                VelocityKeyframe::linear(0, 0.18),
                VelocityKeyframe::linear(600_000, 0.18),
            ],
            ..VelocityConfig::default()
        },
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: vec![vel_schema::BeatPin {
            id: "pin-1".to_string(),
            anchor_id: "anc-1".to_string(),
            beat_marker_id: None,
            local_time_us: 100_000,
            source_time_us: 18_000,
            style: vel_schema::VelocityStyleTemplate::PostKillFreezeWhip,
            locked: true,
        }],
        connected_to_beat_id: None,
        adjust: Default::default(),
    };
    project.tracks[1].clips.push(clip);

    let sr = MIX_SAMPLE_RATE as usize;
    let mut pcm = Vec::with_capacity(sr * 2);
    for i in 0..sr {
        let v = (TAU * 3_500.0 * (i as f32 / MIX_SAMPLE_RATE as f32)).sin() * 0.6;
        pcm.push(v);
        pcm.push(v);
    }
    let mut sources = HashMap::new();
    sources.insert("gunshot".to_string(), pcm);

    let mixed = mix_timeline_window(&project, &sources, 0, 400_000);
    let rms_slice = |from_ms: usize, to_ms: usize| -> f32 {
        let a = (sr * from_ms / 1000) * 2;
        let b = (sr * to_ms / 1000) * 2;
        let slice = &mixed[a..b];
        (slice.iter().map(|v| v * v).sum::<f32>() / slice.len().max(1) as f32).sqrt()
    };
    let attack_rms = rms_slice(105, 145);
    let ducked_rms = rms_slice(220, 360);
    assert!(
        attack_rms > ducked_rms * 2.5,
        "post-pin 40-60ms attack ({attack_rms:.4}) must stand clearly above ducked slow-mo tail ({ducked_rms:.4})"
    );
}

#[test]
fn beat_analyzer_handles_silence_nan_and_44100_sample_rate() {
    let silent = vec![0.0f32; 48_000 * 4];
    let silent_track = vel_audio::analyze_audio_beats(&silent, 48_000, Some("silent".to_string()));
    assert_eq!(silent_track.bpm, 0.0);
    assert!(silent_track.markers.is_empty());

    let mut noisy_nan = vec![0.0f32; 44_100 * 6];
    for beat in 0..12 {
        let pos = (beat as f64 * (60.0 / 120.0) * 44_100.0) as usize;
        for i in 0..800 {
            if pos + i < noisy_nan.len() {
                let env = (-(i as f32) / 200.0).exp();
                noisy_nan[pos + i] = (TAU * 70.0 * (i as f32 / 44_100.0)).sin() * env * 0.9;
            }
        }
    }
    noisy_nan[123] = f32::NAN;
    noisy_nan[456] = f32::INFINITY;
    let track_44k = vel_audio::analyze_audio_beats(&noisy_nan, 44_100, Some("k44".to_string()));
    assert!(track_44k.bpm.is_finite());
    assert!(
        (track_44k.bpm - 120.0).abs() <= 2.5,
        "expected ~120 BPM at 44.1kHz even with NaN/Inf samples, got {}",
        track_44k.bpm
    );
    assert!(track_44k.markers.iter().all(|m| m.energy.is_finite()));
}

#[test]
fn corrupt_waveform_header_rejects_oom_and_structure_survives_nan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let corrupt_wf = dir.path().join("corrupt.wf");
    let mut bad = Vec::new();
    bad.extend_from_slice(b"VELWF01\0");
    bad.extend_from_slice(&48_000u32.to_le_bytes());
    bad.extend_from_slice(&1_000_000u64.to_le_bytes());
    bad.extend_from_slice(&1u32.to_le_bytes());
    bad.extend_from_slice(&256u32.to_le_bytes());
    bad.extend_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(&corrupt_wf, &bad).expect("write corrupt wf");
    assert!(vel_audio::WaveformCache::read_from_file(&corrupt_wf).is_err());

    let valid_wf = dir.path().join("valid.wf");
    let mut mono = vec![0.25f32; 48_000 * 8];
    mono[100] = f32::NAN;
    mono[200] = f32::INFINITY;
    let built = vel_audio::WaveformCache::build(&mono, 48_000, 8_000_000);
    built.write_to_file(&valid_wf).expect("write wf");
    let loaded = vel_audio::WaveformCache::read_from_file(&valid_wf).expect("read wf");
    assert_eq!(loaded.levels.len(), built.levels.len());
    assert!(
        loaded
            .levels
            .iter()
            .flat_map(|l| &l.peaks)
            .all(|(mn, mx)| mn.is_finite() && mx.is_finite())
    );

    let mut track = vel_schema::AudioBeatTrack::default();
    let sections = vel_audio::analyze_song_structure(&mono, 48_000, &mut track);
    assert!(sections.iter().all(|s| s.energy.is_finite()));
    let curves = vel_audio::build_pre_drop_muffle_curves(&sections, 128.0, f32::NAN);
    assert!(
        curves
            .iter()
            .flat_map(|c| &c.keyframes)
            .all(|kf| kf.cutoff_hz.is_finite())
    );
}
