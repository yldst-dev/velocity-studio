use std::f32::consts::TAU;

use rustfft::{FftPlanner, num_complex::Complex};
use vel_schema::{
    AudioBeatTrack, AudioFilterCurve, AudioFilterKind, AudioFilterTarget, BeatKind, BeatMarker,
    BeatSource, FilterKeyframe, SongSection, SongSectionKind, TimeRangeUs, TimeUs, US_PER_SECOND,
    new_entity_id,
};

const STRUCT_FFT: usize = 2048;
const STRUCT_HOP: usize = 1024;
const MAX_DOWNBEAT_MARKERS: usize = 4_096;
const MAX_STRUCT_BEATS: usize = 16_384;

pub fn analyze_song_structure(
    mono: &[f32],
    sample_rate: u32,
    track: &mut AudioBeatTrack,
) -> Vec<SongSection> {
    if mono.len() < STRUCT_FFT * 4 || sample_rate == 0 {
        track.sections.clear();
        return Vec::new();
    }

    let duration_us = (u128::from(mono.len() as u64) * u128::from(US_PER_SECOND)
        / u128::from(sample_rate)) as TimeUs;
    let bpm = if track.bpm.is_finite() && track.bpm >= 60.0 && track.bpm <= 220.0 {
        track.bpm
    } else {
        128.0
    };
    let beat_us = ((60.0 / f64::from(bpm)) * US_PER_SECOND as f64).round() as TimeUs;
    let bar_us = (beat_us * 4).max(500_000);

    let first_beat_us = track
        .markers
        .iter()
        .filter(|m| matches!(m.kind, BeatKind::Kick | BeatKind::Drop | BeatKind::Downbeat))
        .min_by_key(|m| m.time_us)
        .map(|m| m.time_us % beat_us.max(1))
        .unwrap_or(0);

    let mut t_bar = first_beat_us;
    let mut downbeat_steps = 0usize;
    while t_bar < duration_us && downbeat_steps < MAX_DOWNBEAT_MARKERS {
        let exists = track
            .markers
            .iter()
            .any(|m| m.kind == BeatKind::Downbeat && m.time_us.abs_diff(t_bar) < 60_000);
        if !exists {
            track.markers.push(BeatMarker {
                id: new_entity_id(),
                time_us: t_bar,
                kind: BeatKind::Downbeat,
                energy: 0.78,
                source: BeatSource::AutoFft,
            });
        }
        let Some(next) = t_bar.checked_add(bar_us) else {
            break;
        };
        t_bar = next;
        downbeat_steps += 1;
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(STRUCT_FFT);
    let window: Vec<f32> = (0..STRUCT_FFT)
        .map(|i| 0.5 * (1.0 - (TAU * i as f32 / (STRUCT_FFT - 1) as f32).cos()))
        .collect();
    let bin_hz = sample_rate as f32 / STRUCT_FFT as f32;
    let sub_hi = ((110.0 / bin_hz).ceil() as usize).clamp(2, STRUCT_FFT / 2 - 1);
    let mid_hi = ((2500.0 / bin_hz).ceil() as usize).clamp(sub_hi + 1, STRUCT_FFT / 2);

    let frame_count = (mono.len() - STRUCT_FFT) / STRUCT_HOP + 1;
    let frame_us = (u128::from(STRUCT_HOP as u64) * u128::from(US_PER_SECOND)
        / u128::from(sample_rate)) as TimeUs;
    let mut sub_e = Vec::with_capacity(frame_count);
    let mut mid_e = Vec::with_capacity(frame_count);
    let mut high_e = Vec::with_capacity(frame_count);
    let mut centroid = Vec::with_capacity(frame_count);
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); STRUCT_FFT];

    for f in 0..frame_count {
        let start = f * STRUCT_HOP;
        for i in 0..STRUCT_FFT {
            let raw = mono[start + i];
            let clean = if raw.is_finite() { raw } else { 0.0 };
            buf[i] = Complex::new(clean * window[i], 0.0);
        }
        fft.process(&mut buf);
        let mut s = 0.0f32;
        let mut m = 0.0f32;
        let mut h = 0.0f32;
        let mut num = 0.0f32;
        let mut den = 1e-6f32;
        for (bin, sample) in buf.iter().enumerate().take(STRUCT_FFT / 2 + 1).skip(1) {
            let mag = (sample.re * sample.re + sample.im * sample.im).sqrt();
            num += mag * (bin as f32 * bin_hz);
            den += mag;
            if bin <= sub_hi {
                s += mag;
            } else if bin <= mid_hi {
                m += mag;
            } else {
                h += mag;
            }
        }
        sub_e.push(s / sub_hi as f32);
        mid_e.push(m / (mid_hi - sub_hi).max(1) as f32);
        high_e.push(h / ((STRUCT_FFT / 2) - mid_hi).max(1) as f32);
        centroid.push(num / den);
    }

    let beat_count = (duration_us.div_ceil(beat_us) as usize).clamp(1, MAX_STRUCT_BEATS);
    let mut beat_feats: Vec<[f32; 4]> = vec![[0.0; 4]; beat_count];
    let mut beat_rms: Vec<f32> = vec![0.0; beat_count];
    let mut beat_sub: Vec<f32> = vec![0.0; beat_count];
    let mut beat_cent: Vec<f32> = vec![0.0; beat_count];

    for b in 0..beat_count {
        let t0 = (b as u64).saturating_mul(beat_us);
        let t1 = (b as u64)
            .saturating_add(1)
            .saturating_mul(beat_us)
            .min(duration_us);
        let f0 = ((t0 / frame_us.max(1)) as usize).min(frame_count.saturating_sub(1));
        let f1 = (((t1 / frame_us.max(1)) as usize).max(f0 + 1)).min(frame_count);
        let cnt = (f1 - f0).max(1) as f32;
        let mut s = 0.0;
        let mut m = 0.0;
        let mut h = 0.0;
        let mut c = 0.0;
        for f in f0..f1 {
            s += sub_e[f];
            m += mid_e[f];
            h += high_e[f];
            c += centroid[f];
        }
        s /= cnt;
        m /= cnt;
        h /= cnt;
        c /= cnt;
        let tot = s + m + h;
        beat_rms[b] = tot;
        beat_sub[b] = s;
        beat_cent[b] = c;
        let norm = (s * s + m * m + h * h + (c * 1e-4) * (c * 1e-4))
            .sqrt()
            .max(1e-6);
        beat_feats[b] = [s / norm, m / norm, h / norm, (c * 1e-4) / norm];
    }

    let kernel_half = (beat_count / 6).clamp(4, 16);
    let mut novelty = vec![0.0f32; beat_count];
    for i in kernel_half..beat_count.saturating_sub(kernel_half) {
        let mut sum = 0.0f32;
        for di in -(kernel_half as isize)..=(kernel_half as isize) {
            for dj in -(kernel_half as isize)..=(kernel_half as isize) {
                let sign = if (di < 0) == (dj < 0) {
                    1.0f32
                } else {
                    -1.0f32
                };
                let r2 = (di * di + dj * dj) as f32 / (kernel_half * kernel_half) as f32;
                let w = sign * (-2.0 * r2).exp();
                let a = &beat_feats[(i as isize + di) as usize];
                let b = &beat_feats[(i as isize + dj) as usize];
                let sim = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
                sum += w * sim;
            }
        }
        novelty[i] = sum.max(0.0);
    }

    let mean_nov = novelty.iter().sum::<f32>() / novelty.len().max(1) as f32;
    let var_nov = novelty
        .iter()
        .map(|&v| (v - mean_nov) * (v - mean_nov))
        .sum::<f32>()
        / novelty.len().max(1) as f32;
    let nov_thresh = mean_nov + 0.85 * var_nov.sqrt();

    let mut boundaries: Vec<usize> = vec![0];
    let min_sec_beats = 8usize;
    let mut idx = min_sec_beats;
    while idx + min_sec_beats < beat_count {
        if novelty[idx] >= nov_thresh {
            let local_max = (idx.saturating_sub(3)..=(idx + 3).min(beat_count - 1))
                .all(|j| novelty[idx] >= novelty[j]);
            if local_max {
                let snapped = ((idx + 2) / 4) * 4;
                if snapped >= boundaries.last().copied().unwrap_or(0) + min_sec_beats
                    && snapped + 4 < beat_count
                {
                    boundaries.push(snapped);
                    idx = snapped + min_sec_beats;
                    continue;
                }
            }
        }
        idx += 1;
    }
    if boundaries.len() == 1 && beat_count >= 16 {
        let step = ((beat_count / 4) / 4).max(1) * 4;
        let mut p = step;
        while p + 4 < beat_count {
            boundaries.push(p);
            p += step;
        }
    }
    boundaries.push(beat_count);

    let max_rms = beat_rms.iter().copied().fold(1e-6f32, f32::max);
    let max_sub = beat_sub.iter().copied().fold(1e-6f32, f32::max);

    let mut raw_sections: Vec<(usize, usize, f32, f32, f32)> = Vec::new();
    for w in boundaries.windows(2) {
        let b0 = w[0];
        let b1 = w[1].max(b0 + 1).min(beat_count);
        let len = (b1 - b0).max(1) as f32;
        let avg_rms = beat_rms[b0..b1].iter().sum::<f32>() / len / max_rms;
        let avg_sub = beat_sub[b0..b1].iter().sum::<f32>() / len / max_sub;
        let slope = if b1 > b0 + 2 {
            let half = b0 + (b1 - b0) / 2;
            let c0 = beat_cent[b0..half].iter().sum::<f32>() / (half - b0).max(1) as f32;
            let c1 = beat_cent[half..b1].iter().sum::<f32>() / (b1 - half).max(1) as f32;
            (c1 - c0) / c0.max(100.0)
        } else {
            0.0
        };
        raw_sections.push((b0, b1, avg_rms, avg_sub, slope));
    }

    let max_drop_score = raw_sections
        .iter()
        .map(|s| 0.55 * s.2 + 0.45 * s.3)
        .fold(0.0f32, f32::max);

    let mut sections: Vec<SongSection> = Vec::new();
    let total_raw = raw_sections.len();
    for (i, &(b0, b1, avg_rms, avg_sub, cent_slope)) in raw_sections.iter().enumerate() {
        let score = 0.55 * avg_rms + 0.45 * avg_sub;
        let next_is_drop = raw_sections
            .get(i + 1)
            .is_some_and(|n| 0.55 * n.2 + 0.45 * n.3 >= max_drop_score * 0.80);

        let kind = if score >= max_drop_score * 0.82 && max_drop_score > 0.15 {
            SongSectionKind::Drop
        } else if next_is_drop && (cent_slope > 0.05 || avg_rms >= 0.25) {
            SongSectionKind::PreDropBuild
        } else if i == 0 && avg_rms < 0.65 {
            SongSectionKind::Intro
        } else if i + 1 == total_raw && avg_rms < 0.65 {
            SongSectionKind::Outro
        } else if avg_rms < 0.42 {
            SongSectionKind::Bridge
        } else {
            SongSectionKind::Verse
        };

        if kind == SongSectionKind::Drop && b0 >= 2 {
            let silence_beats = (1..=4.min(b0)).rev().find(|&k| {
                let s_rms = beat_rms[b0 - k..b0].iter().sum::<f32>() / k as f32 / max_rms;
                s_rms < avg_rms * 0.38
            });
            if let Some(sb) = silence_beats {
                let s_start = ((b0 - sb) as u64).saturating_mul(beat_us);
                let s_end = (b0 as u64).saturating_mul(beat_us);
                if let Some(prev) = sections.last_mut()
                    && prev.range_us.end_us > s_start
                    && s_start > prev.range_us.start_us.saturating_add(beat_us)
                {
                    prev.range_us.end_us = s_start;
                }
                sections.push(SongSection {
                    id: new_entity_id(),
                    range_us: TimeRangeUs {
                        start_us: s_start,
                        end_us: s_end,
                    },
                    kind: SongSectionKind::PreDropSilence,
                    energy: 0.12,
                    bar_count: sb.div_ceil(4).max(1) as u32,
                });
                track.markers.push(BeatMarker {
                    id: new_entity_id(),
                    time_us: s_end,
                    kind: BeatKind::RiserPeak,
                    energy: 0.96,
                    source: BeatSource::AutoFft,
                });
            }
        }

        let start_us = (b0 as u64).saturating_mul(beat_us).min(duration_us);
        let end_us = (b1 as u64).saturating_mul(beat_us).min(duration_us);
        if end_us > start_us {
            sections.push(SongSection {
                id: new_entity_id(),
                range_us: TimeRangeUs { start_us, end_us },
                kind,
                energy: score.clamp(0.0, 1.0),
                bar_count: (b1 - b0).div_ceil(4).max(1) as u32,
            });
        }
    }

    track.markers.sort_by_key(|m| m.time_us);
    track.sections = sections.clone();
    sections
}

pub fn build_pre_drop_muffle_curves(
    sections: &[SongSection],
    bpm: f32,
    muffle_cutoff_hz: f32,
) -> Vec<AudioFilterCurve> {
    let safe_bpm = if bpm.is_finite() && (60.0..=220.0).contains(&bpm) {
        bpm
    } else {
        128.0
    };
    let bar_us = ((240.0 / f64::from(safe_bpm)) * US_PER_SECOND as f64).round() as TimeUs;
    let cutoff = if muffle_cutoff_hz.is_finite() {
        muffle_cutoff_hz.clamp(140.0, 900.0)
    } else {
        260.0
    };
    let mut curves = Vec::new();

    for (idx, sec) in sections.iter().enumerate() {
        if sec.kind != SongSectionKind::Drop || sec.range_us.start_us < 250_000 {
            continue;
        }
        let drop_us = sec.range_us.start_us;
        let sweep_start = drop_us.saturating_sub(bar_us.min(2_400_000));
        let hold_end = drop_us
            .saturating_sub(45_000)
            .max(sweep_start.saturating_add(50_000));
        let dip_in = sweep_start.saturating_add(180_000).min(hold_end);
        curves.push(AudioFilterCurve {
            id: format!("auto-muffle-drop-{}", idx + 1),
            name: format!("Pre-Drop Muffle #{}", idx + 1),
            enabled: true,
            kind: AudioFilterKind::LowPassSvf,
            target: AudioFilterTarget::BgmBus,
            keyframes: vec![
                FilterKeyframe {
                    id: new_entity_id(),
                    time_us: sweep_start,
                    cutoff_hz: 20_000.0,
                    resonance_q: 0.72,
                    wet_mix: 0.0,
                    gain_db: 0.0,
                },
                FilterKeyframe {
                    id: new_entity_id(),
                    time_us: dip_in,
                    cutoff_hz: cutoff,
                    resonance_q: 0.95,
                    wet_mix: 1.0,
                    gain_db: -1.5,
                },
                FilterKeyframe {
                    id: new_entity_id(),
                    time_us: hold_end,
                    cutoff_hz: cutoff,
                    resonance_q: 1.05,
                    wet_mix: 1.0,
                    gain_db: -2.0,
                },
                FilterKeyframe {
                    id: new_entity_id(),
                    time_us: drop_us,
                    cutoff_hz: 20_000.0,
                    resonance_q: 0.72,
                    wet_mix: 0.0,
                    gain_db: 0.0,
                },
            ],
        });
    }
    curves
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_song_structure_handles_very_low_sample_rate_and_extreme_drop_times() {
        let mono = vec![0.25f32; STRUCT_FFT * 8];
        let mut track = AudioBeatTrack::default();
        let sections = analyze_song_structure(&mono, 100, &mut track);
        assert!(sections.iter().all(|s| s.energy.is_finite()));

        let mut extreme_rate_track = AudioBeatTrack::default();
        let extreme_sections = analyze_song_structure(&mono, 1, &mut extreme_rate_track);
        assert!(extreme_rate_track.markers.len() <= MAX_DOWNBEAT_MARKERS + 256);
        assert!(extreme_sections.iter().all(|s| s.energy.is_finite()));

        let extreme = vec![SongSection {
            id: new_entity_id(),
            range_us: TimeRangeUs {
                start_us: u64::MAX - 10_000,
                end_us: u64::MAX,
            },
            kind: SongSectionKind::Drop,
            energy: 1.0,
            bar_count: 4,
        }];
        let curves = build_pre_drop_muffle_curves(&extreme, f32::NAN, f32::INFINITY);
        assert_eq!(curves.len(), 1);
        assert!(curves[0].keyframes.iter().all(|k| k.cutoff_hz.is_finite()));
    }
}
