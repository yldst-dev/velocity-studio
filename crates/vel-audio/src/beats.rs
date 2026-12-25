use std::f32::consts::TAU;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use vel_schema::{
    AudioBeatTrack, BeatDetectionConfig, BeatKind, BeatMarker, BeatSource, BeatSyncSettings,
    EntityId, TimeUs, US_PER_SECOND, new_entity_id,
};

const FFT_SIZE: usize = 2048;
const HOP_SIZE: usize = 512;
const DROP_WINDOW_SECS: f32 = 1.8;
const DROP_MIN_LEAD_SECS: f32 = 0.4;
const BAND_NOISE_FLOOR: f32 = 0.05;
const MIN_BPM: f32 = 70.0;
const MAX_BPM: f32 = 200.0;

pub fn analyze_audio_beats(
    mono: &[f32],
    sample_rate: u32,
    bgm_asset_id: Option<EntityId>,
) -> AudioBeatTrack {
    analyze_audio_beats_with(
        mono,
        sample_rate,
        bgm_asset_id,
        BeatDetectionConfig::default(),
    )
}

pub fn analyze_audio_beats_with(
    mono: &[f32],
    sample_rate: u32,
    bgm_asset_id: Option<EntityId>,
    detection: BeatDetectionConfig,
) -> AudioBeatTrack {
    let detection = detection.sanitized();
    let sync = BeatSyncSettings {
        detection,
        ..BeatSyncSettings::default()
    };
    if mono.len() < FFT_SIZE || sample_rate == 0 {
        return AudioBeatTrack {
            bgm_asset_id,
            sync,
            ..AudioBeatTrack::default()
        };
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);

    let window: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.5 * (1.0 - (TAU * i as f32 / (FFT_SIZE - 1) as f32).cos()))
        .collect();

    let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
    let kick_lo = ((detection.kick_low_hz / bin_hz).floor() as usize).clamp(1, FFT_SIZE / 2);
    let kick_hi = ((detection.kick_high_hz / bin_hz).ceil() as usize).clamp(kick_lo, FFT_SIZE / 2);
    let snare_lo = ((detection.snare_low_hz / bin_hz).floor() as usize)
        .max(kick_hi + 1)
        .min(FFT_SIZE / 2);
    let snare_hi =
        ((detection.snare_high_hz / bin_hz).ceil() as usize).clamp(snare_lo, FFT_SIZE / 2);

    let frame_count = (mono.len() - FFT_SIZE) / HOP_SIZE + 1;
    let mut prev_mag = vec![0.0f32; FFT_SIZE / 2 + 1];
    let mut kick_flux = Vec::with_capacity(frame_count);
    let mut snare_flux = Vec::with_capacity(frame_count);
    let mut full_flux = Vec::with_capacity(frame_count);
    let mut loudness = Vec::with_capacity(frame_count + 1);
    loudness.push(0.0f64);
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); FFT_SIZE];

    for frame_idx in 0..frame_count {
        let start = frame_idx * HOP_SIZE;
        for i in 0..FFT_SIZE {
            let s = mono[start + i];
            let safe = if s.is_finite() { s } else { 0.0 };
            buf[i] = Complex::new(safe * window[i], 0.0);
        }
        fft.process(&mut buf);

        let mut k_sum = 0.0f32;
        let mut s_sum = 0.0f32;
        let mut f_sum = 0.0f32;
        let mut energy = 0.0f64;

        for bin in 1..=(FFT_SIZE / 2) {
            let mag = (buf[bin].re * buf[bin].re + buf[bin].im * buf[bin].im).sqrt();
            let diff = (mag - prev_mag[bin]).max(0.0);
            prev_mag[bin] = mag;
            energy += f64::from(mag);
            f_sum += diff;
            if bin >= kick_lo && bin <= kick_hi {
                k_sum += diff;
            } else if bin >= snare_lo && bin <= snare_hi {
                s_sum += diff;
            }
        }
        kick_flux.push(k_sum);
        snare_flux.push(s_sum);
        full_flux.push(f_sum);
        loudness.push(loudness[frame_idx] + energy);
    }

    let time_of = |frame: usize| {
        let sr = u128::from(sample_rate);
        let num =
            (frame as u128 * HOP_SIZE as u128 + (FFT_SIZE / 2) as u128) * u128::from(US_PER_SECOND);
        ((num + sr / 2) / sr) as u64
    };
    let refractory_frames = ((0.120 * sample_rate as f32) / HOP_SIZE as f32).round() as usize;

    let kick_threshold = 1.8 * 2.0f32.powf((0.5 - detection.kick_sensitivity) * 1.4);
    let drop_jump = 1.1 + 1.0 * detection.drop_threshold;
    let loudest_flux = full_flux.iter().copied().fold(0.0f32, f32::max);
    let band_floor = |low: usize, high: usize| {
        let bins = high.saturating_sub(low) + 1;
        BAND_NOISE_FLOOR * loudest_flux * bins as f32 / (FFT_SIZE / 2) as f32
    };
    let audible = |mut peaks: Vec<(usize, f32)>, floor: f32| {
        peaks.retain(|(_, flux)| *flux > floor);
        peaks
    };
    let neighbourhood = (2.0 * sample_rate as f32 / HOP_SIZE as f32) as usize;
    let kick_peaks = without_echoes(
        &audible(
            pick_peaks(&kick_flux, 12, kick_threshold, refractory_frames),
            band_floor(kick_lo, kick_hi),
        ),
        neighbourhood,
        0.6 * (1.0 - detection.kick_sensitivity),
    );
    let snare_peaks = without_echoes(
        &audible(
            pick_peaks(&snare_flux, 12, 2.0, refractory_frames),
            band_floor(snare_lo, snare_hi),
        ),
        neighbourhood,
        0.3,
    );
    let frames_in = |seconds: f32| (seconds * sample_rate as f32 / HOP_SIZE as f32) as usize;
    let drop_peaks = pick_drops(
        &pick_peaks(&full_flux, 24, 1.4, refractory_frames),
        &loudness,
        frames_in(DROP_WINDOW_SECS),
        frames_in(DROP_MIN_LEAD_SECS),
        drop_jump,
    );

    let max_kick = kick_peaks.iter().map(|p| p.1).fold(1e-6f32, f32::max);
    let max_snare = snare_peaks.iter().map(|p| p.1).fold(1e-6f32, f32::max);
    let max_drop = drop_peaks.iter().map(|p| p.1).fold(1e-6f32, f32::max);
    let energy_near = |peaks: &[(usize, f32)], frame: usize, loudest: f32| {
        peaks
            .iter()
            .filter(|(idx, _)| time_of(*idx).abs_diff(time_of(frame)) < 40_000)
            .map(|(_, value)| value / loudest)
            .fold(0.0f32, f32::max)
    };

    let mut markers: Vec<BeatMarker> = Vec::new();
    for (idx, val) in &drop_peaks {
        markers.push(BeatMarker {
            id: new_entity_id(),
            time_us: time_of(*idx),
            kind: BeatKind::Drop,
            energy: (val / max_drop).clamp(0.0, 1.0),
            source: BeatSource::AutoFft,
        });
    }
    for (idx, val) in &kick_peaks {
        let t = time_of(*idx);
        if val / max_kick < 0.25 * energy_near(&snare_peaks, *idx, max_snare) {
            continue;
        }
        if !markers.iter().any(|m| m.time_us.abs_diff(t) < 40_000) {
            markers.push(BeatMarker {
                id: new_entity_id(),
                time_us: t,
                kind: BeatKind::Kick,
                energy: (val / max_kick).clamp(0.0, 1.0),
                source: BeatSource::AutoFft,
            });
        }
    }
    for (idx, val) in &snare_peaks {
        let t = time_of(*idx);
        if !markers.iter().any(|m| m.time_us.abs_diff(t) < 40_000) {
            markers.push(BeatMarker {
                id: new_entity_id(),
                time_us: t,
                kind: BeatKind::Snare,
                energy: (val / max_snare).clamp(0.0, 1.0),
                source: BeatSource::AutoFft,
            });
        }
    }

    markers.sort_by_key(|m| m.time_us);

    let kick_times: Vec<TimeUs> = kick_peaks.iter().map(|(idx, _)| time_of(*idx)).collect();
    let mut bpm = estimate_bpm(&kick_times, &full_flux, sample_rate);
    let mut sync = sync;
    if let Some(grid) = fit_beat_grid(&kick_times, bpm) {
        bpm = grid.bpm;
        sync.grid_offset_ms = grid.offset_ms;
    }

    AudioBeatTrack {
        bgm_asset_id,
        bpm,
        markers,
        sync,
        ..AudioBeatTrack::default()
    }
}

fn without_echoes(peaks: &[(usize, f32)], reach: usize, ratio: f32) -> Vec<(usize, f32)> {
    peaks
        .iter()
        .filter(|(frame, value)| {
            let loudest = peaks
                .iter()
                .filter(|(other, _)| other.abs_diff(*frame) <= reach)
                .map(|(_, value)| *value)
                .fold(0.0, f32::max);
            *value >= loudest * ratio
        })
        .copied()
        .collect()
}

fn pick_drops(
    onsets: &[(usize, f32)],
    loudness: &[f64],
    window: usize,
    min_lead: usize,
    min_jump: f32,
) -> Vec<(usize, f32)> {
    let Some(last) = loudness.len().checked_sub(1) else {
        return Vec::new();
    };
    let mean = |from: usize, to: usize| (loudness[to] - loudness[from]) / (to - from).max(1) as f64;
    let mut drops: Vec<(usize, f32)> = Vec::new();
    for &(frame, _) in onsets {
        if frame < min_lead || frame.saturating_add(min_lead) > last {
            continue;
        }
        let before = mean(frame.saturating_sub(window), frame);
        let after = mean(frame, frame.saturating_add(window).min(last));
        let jump = (after / before.max(1e-6)).min(20.0) as f32;
        if jump < min_jump {
            continue;
        }
        match drops.last_mut() {
            Some(previous) if frame.saturating_sub(previous.0) < window => {
                if jump > previous.1 {
                    *previous = (frame, jump);
                }
            }
            _ => drops.push((frame, jump)),
        }
    }
    drops
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatGridFit {
    pub bpm: f32,
    pub offset_ms: i32,
}

pub fn fit_beat_grid(hits: &[TimeUs], near_bpm: f32) -> Option<BeatGridFit> {
    let (first, last) = (*hits.first()?, *hits.last()?);
    if hits.len() < 4 || !(20.0..=400.0).contains(&near_bpm) {
        return None;
    }
    let near_period = 60_000_000.0 / f64::from(near_bpm);
    let beats = (last.saturating_sub(first) as f64 / near_period).max(1.0);
    let step = 0.08 / beats;
    let steps = ((0.04 / step).ceil() as i64).clamp(1, 2_048);
    let resonance = |period: f64| {
        let (sin, cos) = hits
            .iter()
            .map(|&hit| (std::f64::consts::TAU * hit as f64 / period).sin_cos())
            .fold((0.0, 0.0), |sum, (sin, cos)| (sum.0 + sin, sum.1 + cos));
        (sin.hypot(cos), sin.atan2(cos))
    };
    let (period, (strength, phase)) = (-steps..=steps)
        .map(|index| {
            let period = near_period * (1.0 + index as f64 * step);
            (period, resonance(period))
        })
        .max_by(|a, b| a.1.0.total_cmp(&b.1.0))?;
    if strength < 0.5 * hits.len() as f64 {
        return None;
    }
    Some(BeatGridFit {
        bpm: ((60_000_000.0 / period * 100.0).round() / 100.0) as f32,
        offset_ms: (phase / std::f64::consts::TAU * period / 1_000.0)
            .round()
            .clamp(-500.0, 500.0) as i32,
    })
}

fn pick_peaks(
    series: &[f32],
    window_radius: usize,
    threshold_mult: f32,
    refractory: usize,
) -> Vec<(usize, f32)> {
    if series.len() < 3 {
        return Vec::new();
    }
    let global_mean = series.iter().sum::<f32>() / series.len() as f32;
    let floor = global_mean * 1.15;
    let mut peaks: Vec<(usize, f32)> = Vec::new();
    let mut last_peak: Option<usize> = None;

    for i in 1..(series.len() - 1) {
        let v = series[i];
        if v <= floor || v < series[i - 1] || v < series[i + 1] {
            continue;
        }
        let lo = i.saturating_sub(window_radius);
        let hi = (i + window_radius + 1).min(series.len());
        let local_mean = series[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
        if v < local_mean * threshold_mult {
            continue;
        }
        if let Some(prev) = last_peak
            && i.saturating_sub(prev) < refractory.max(1)
        {
            if let Some(last) = peaks.last_mut()
                && v > last.1
            {
                *last = (i, v);
                last_peak = Some(i);
            }
            continue;
        }
        peaks.push((i, v));
        last_peak = Some(i);
    }

    peaks
}

fn estimate_bpm(kick_times: &[TimeUs], flux: &[f32], sample_rate: u32) -> f32 {
    if kick_times.len() >= 4 {
        let mut intervals_bpm = Vec::new();
        for w in kick_times.windows(2) {
            let dt = w[1].saturating_sub(w[0]);
            if dt > 0 {
                let mut bpm = 60_000_000.0 / (dt as f64);
                if bpm.is_finite() && bpm > 0.0 {
                    while bpm < f64::from(MIN_BPM) {
                        bpm *= 2.0;
                    }
                    while bpm > f64::from(MAX_BPM) {
                        bpm *= 0.5;
                    }
                    intervals_bpm.push(bpm as f32);
                }
            }
        }
        if !intervals_bpm.is_empty() {
            intervals_bpm.sort_by(|a, b| a.total_cmp(b));
            let median = intervals_bpm[intervals_bpm.len() / 2];
            let cluster: Vec<f32> = intervals_bpm
                .iter()
                .copied()
                .filter(|b| (*b - median).abs() <= 6.0)
                .collect();
            if !cluster.is_empty() {
                return cluster.iter().sum::<f32>() / cluster.len() as f32;
            }
            return median;
        }
    }

    let hop_sec = HOP_SIZE as f32 / sample_rate.max(1) as f32;
    let min_lag = ((60.0 / MAX_BPM) / hop_sec).floor().max(1.0) as usize;
    let max_lag = ((60.0 / MIN_BPM) / hop_sec).ceil() as usize;
    let mut best_lag = min_lag;
    let mut best_score = -1.0f32;

    for lag in min_lag..=max_lag.min(flux.len().saturating_sub(1)) {
        let mut corr = 0.0f32;
        for i in 0..(flux.len() - lag) {
            corr += flux[i] * flux[i + lag];
        }
        if corr > best_score {
            best_score = corr;
            best_lag = lag;
        }
    }

    if best_score <= 1e-6 {
        return 0.0;
    }

    (60.0 / (best_lag as f32 * hop_sec)).clamp(MIN_BPM, MAX_BPM)
}
