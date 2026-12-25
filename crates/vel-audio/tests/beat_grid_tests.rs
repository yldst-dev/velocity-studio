use std::f32::consts::TAU;

use vel_audio::{MIX_SAMPLE_RATE, analyze_audio_beats_with, fit_beat_grid};
use vel_schema::{BeatDetectionConfig, BeatKind, TimeUs};

const RATE: f32 = MIX_SAMPLE_RATE as f32;
const BPM: f64 = 142.0;
const LEAD_IN_S: f64 = 0.2;

fn add_kick(pcm: &mut [f32], at_s: f64, gain: f32) {
    let start = (at_s * f64::from(RATE)).round() as usize;
    for (index, sample) in pcm.iter_mut().skip(start).take(19_200).enumerate() {
        let t = index as f32 / RATE;
        *sample += (TAU * (55.0 + 60.0 * (-t * 30.0).exp()) * t).sin() * (-t * 22.0).exp() * gain;
    }
}

fn add_snare(pcm: &mut [f32], at_s: f64) {
    let start = (at_s * f64::from(RATE)).round() as usize;
    for (index, sample) in pcm.iter_mut().skip(start).take(12_000).enumerate() {
        let t = index as f32 / RATE;
        let tone = (TAU * 620.0 * t).sin() + (TAU * 1_130.0 * t).sin() * 0.7;
        let attack = (t * 250.0).min(1.0);
        *sample += tone * attack * attack * (3.0 - 2.0 * attack) * (-t * 45.0).exp() * 0.35;
    }
}

fn song(seconds: f64) -> (Vec<f32>, Vec<TimeUs>, Vec<TimeUs>) {
    let mut pcm = vec![0.0f32; (seconds * f64::from(RATE)) as usize];
    let beat_s = 60.0 / BPM;
    let (mut kicks, mut snares) = (Vec::new(), Vec::new());
    for beat in 0.. {
        let at_s = LEAD_IN_S + beat as f64 * beat_s;
        if at_s > seconds - 0.3 {
            break;
        }
        let at_us = (at_s * 1e6) as TimeUs;
        if beat % 2 == 0 {
            add_kick(&mut pcm, at_s, 0.8);
            kicks.push(at_us);
        } else {
            add_snare(&mut pcm, at_s);
            snares.push(at_us);
        }
    }
    (pcm, kicks, snares)
}

fn recall(expected: &[TimeUs], detected: &[TimeUs], tolerance_us: TimeUs) -> f64 {
    let hits = expected
        .iter()
        .filter(|want| {
            detected
                .iter()
                .any(|got| got.abs_diff(**want) <= tolerance_us)
        })
        .count();
    hits as f64 / expected.len() as f64
}

#[test]
fn a_142_bpm_song_yields_its_tempo_grid_and_hits() {
    let (pcm, kicks, snares) = song(24.0);
    let track =
        analyze_audio_beats_with(&pcm, MIX_SAMPLE_RATE, None, BeatDetectionConfig::default());
    let tempo_error = [1.0, 2.0]
        .map(|factor| (f64::from(track.bpm) * factor - BPM).abs())
        .into_iter()
        .fold(f64::MAX, f64::min);
    assert!(tempo_error < 0.15, "got {} BPM", track.bpm);

    let times = |accepts: &[BeatKind]| -> Vec<TimeUs> {
        track
            .markers
            .iter()
            .filter(|marker| accepts.contains(&marker.kind))
            .map(|marker| marker.time_us)
            .collect()
    };
    let found_kicks = times(&[BeatKind::Kick, BeatKind::Drop]);
    let found_snares = times(&[BeatKind::Snare, BeatKind::Drop]);
    assert!(
        times(&[BeatKind::Drop]).is_empty(),
        "a steady loop has no drop"
    );
    assert!(
        recall(&kicks, &found_kicks, 16_000) >= 0.95,
        "{found_kicks:?}"
    );
    assert!(
        recall(&snares, &found_snares, 16_000) >= 0.95,
        "{found_snares:?}"
    );
    assert!(
        recall(&found_kicks, &kicks, 16_000) >= 0.95,
        "{found_kicks:?}"
    );
    assert!(
        recall(&found_snares, &snares, 16_000) >= 0.95,
        "{found_snares:?}"
    );

    let nearest = track
        .sync
        .nearest_grid_us(track.bpm, 0, kicks[4])
        .expect("grid");
    assert!(
        nearest.abs_diff(kicks[4]) <= 16_000,
        "{nearest} vs {}",
        kicks[4]
    );
}

#[test]
fn detection_settings_change_what_is_found() {
    let (mut pcm, _, _) = song(12.0);
    for index in 0..20 {
        add_kick(&mut pcm, 0.41 + f64::from(index) * 0.53, 0.2);
    }
    let count_in = |pcm: &[f32], detection: BeatDetectionConfig, kind: BeatKind| {
        analyze_audio_beats_with(pcm, MIX_SAMPLE_RATE, None, detection)
            .markers
            .iter()
            .filter(|marker| marker.kind == kind)
            .count()
    };
    let with_sensitivity = |kick_sensitivity| BeatDetectionConfig {
        kick_sensitivity,
        ..BeatDetectionConfig::default()
    };
    assert!(
        count_in(&pcm, with_sensitivity(1.0), BeatKind::Kick)
            > count_in(&pcm, with_sensitivity(0.0), BeatKind::Kick)
    );
    let deaf_band = BeatDetectionConfig {
        snare_low_hz: 6_000.0,
        snare_high_hz: 9_000.0,
        ..BeatDetectionConfig::default()
    };
    assert!(
        count_in(&pcm, deaf_band, BeatKind::Snare)
            < count_in(&pcm, BeatDetectionConfig::default(), BeatKind::Snare)
    );
    let quiet = pcm.len() / 2;
    pcm[..quiet].iter_mut().for_each(|sample| *sample *= 0.55);
    let with_drop = |drop_threshold| BeatDetectionConfig {
        drop_threshold,
        ..BeatDetectionConfig::default()
    };
    assert!(
        count_in(&pcm, with_drop(0.0), BeatKind::Drop)
            > count_in(&pcm, with_drop(1.0), BeatKind::Drop)
    );
}

#[test]
fn a_drop_is_the_moment_the_song_gets_much_louder() {
    let (mut pcm, kicks, _) = song(16.0);
    let drop_us = kicks[8];
    let quiet = (drop_us as f64 / 1e6 * f64::from(RATE)) as usize - 480;
    pcm[..quiet].iter_mut().for_each(|sample| *sample *= 0.2);
    let track =
        analyze_audio_beats_with(&pcm, MIX_SAMPLE_RATE, None, BeatDetectionConfig::default());
    let drops: Vec<TimeUs> = track
        .markers
        .iter()
        .filter(|marker| marker.kind == BeatKind::Drop)
        .map(|marker| marker.time_us)
        .collect();
    assert_eq!(drops.len(), 1, "{drops:?}");
    assert!(
        drops[0].abs_diff(drop_us) <= 16_000,
        "{drops:?} vs {drop_us}"
    );
}

#[test]
fn the_tempo_fit_survives_missing_and_jittered_hits() {
    let period = 60_000_000.0 / BPM;
    let hits: Vec<TimeUs> = (0..200u64)
        .filter(|index| index % 5 != 3)
        .map(|index| (150_000.0 + index as f64 * period) as TimeUs + (index * 37) % 9_000)
        .collect();
    let grid = fit_beat_grid(&hits, 140.5).expect("grid");
    assert!((f64::from(grid.bpm) - BPM).abs() < 0.05, "{grid:?}");
    assert!((grid.offset_ms - 154).abs() <= 3, "{grid:?}");
    assert!(fit_beat_grid(&hits[..2], 142.0).is_none());
}

#[test]
fn a_held_bass_note_is_not_mistaken_for_extra_kicks() {
    let (mut pcm, kicks, _) = song(24.0);
    for (index, sample) in pcm.iter_mut().enumerate() {
        let t = index as f32 / RATE;
        let note = [55.0, 65.4, 49.0][(t / 3.4) as usize % 3];
        *sample += ((TAU * note * t).sin() + 0.4 * (TAU * note * 2.0 * t).sin()) * 0.22;
    }
    let track =
        analyze_audio_beats_with(&pcm, MIX_SAMPLE_RATE, None, BeatDetectionConfig::default());
    let found: Vec<TimeUs> = track
        .markers
        .iter()
        .filter(|marker| matches!(marker.kind, BeatKind::Kick | BeatKind::Drop))
        .map(|marker| marker.time_us)
        .collect();
    assert!(recall(&kicks, &found, 30_000) >= 0.95);
    assert!(
        found.len() <= kicks.len() * 11 / 10,
        "{} of {}",
        found.len(),
        kicks.len()
    );
}
