use std::path::Path;

use rustfft::{FftPlanner, num_complex::Complex};
use vel_media::{Nv12Frame, StreamingVideoDecoder, extract_audio_pcm_48k_stereo};
use vel_schema::{
    ClipRole, EntityId, FootageSegment, GameProfile, HighlightCandidate, HighlightEventKind,
    HighlightSource, NormalizedRect, TimeRangeUs, TimeUs, US_PER_SECOND, WeaponClass,
    new_entity_id,
};

use crate::AiError;

#[derive(Debug, Clone)]
pub struct OneShotPrototype {
    pub roi: NormalizedRect,
    pub descriptor: [f32; 64],
}

#[derive(Debug, Clone, Copy)]
pub struct FrameFlowSample {
    pub time_us: TimeUs,
    pub flow_xy: [f32; 2],
    pub scene_cut: bool,
    pub weapon_delta: f32,
    pub bg_delta: f32,
}

#[derive(Debug, Clone)]
pub struct AssetScanReport {
    pub role: ClipRole,
    pub highlights: Vec<HighlightCandidate>,
    pub footage_segments: Vec<FootageSegment>,
    pub scene_cuts_us: Vec<TimeUs>,
}

pub fn classify_clip_role(manual_role: ClipRole, real_kill_count: usize) -> ClipRole {
    match manual_role {
        ClipRole::KillClip => ClipRole::KillClip,
        ClipRole::FootageClip => ClipRole::FootageClip,
        ClipRole::Auto => {
            if real_kill_count > 0 {
                ClipRole::KillClip
            } else {
                ClipRole::FootageClip
            }
        }
    }
}

pub fn detect_weapon_bounce_before_kill(
    samples: &[FrameFlowSample],
    kill_us: TimeUs,
) -> Option<TimeUs> {
    let min_t = kill_us.saturating_sub(1_800_000);
    let max_t = kill_us.saturating_sub(1_000_000);
    if max_t <= min_t {
        return None;
    }
    samples
        .iter()
        .filter(|s| s.time_us >= min_t && s.time_us <= max_t && !s.scene_cut)
        .filter(|s| s.weapon_delta >= 0.08 && s.weapon_delta >= s.bg_delta * 1.45)
        .max_by(|a, b| {
            let sa = a.weapon_delta - a.bg_delta * 0.5;
            let sb = b.weapon_delta - b.bg_delta * 0.5;
            sa.total_cmp(&sb)
        })
        .map(|s| s.time_us)
}

pub fn extract_best_footage_segments(
    asset_id: &EntityId,
    samples: &[FrameFlowSample],
    max_segments: usize,
) -> Vec<FootageSegment> {
    if samples.len() < 3 || max_segments == 0 {
        return Vec::new();
    }
    let mut clean_spans: Vec<&[FrameFlowSample]> = Vec::new();
    let mut span_start = 0usize;
    for i in 1..samples.len() {
        if samples[i].scene_cut {
            if i > span_start + 1 {
                clean_spans.push(&samples[span_start..i]);
            }
            span_start = i;
        }
    }
    if samples.len() > span_start + 1 {
        clean_spans.push(&samples[span_start..]);
    }

    let mut candidates: Vec<FootageSegment> = Vec::new();
    for span in clean_spans {
        for i in 0..span.len() {
            let start_us = span[i].time_us;
            let mut sum_x = 0.0f32;
            let mut sum_y = 0.0f32;
            let mut sum_mag = 0.0f32;
            let mut cnt = 0u32;
            for j in (i + 1)..span.len() {
                let s = &span[j];
                let fx = if s.flow_xy[0].is_finite() {
                    s.flow_xy[0]
                } else {
                    0.0
                };
                let fy = if s.flow_xy[1].is_finite() {
                    s.flow_xy[1]
                } else {
                    0.0
                };
                let mag = (fx * fx + fy * fy).sqrt();
                sum_x += fx;
                sum_y += fy;
                sum_mag += mag;
                cnt += 1;
                let dur = s.time_us.saturating_sub(start_us);
                if dur < 1_000_000 {
                    continue;
                }
                if dur > 2_500_000 {
                    break;
                }
                let mean_mag = sum_mag / cnt.max(1) as f32;
                let net_mag = (sum_x * sum_x + sum_y * sum_y).sqrt();
                let coherence = if sum_mag > 1e-3 {
                    (net_mag / sum_mag).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let motion_sweet = if mean_mag < 0.4 {
                    mean_mag / 0.4 * 0.25
                } else if mean_mag <= 12.0 {
                    0.45 + 0.55 * ((mean_mag - 0.4) / 11.6)
                } else {
                    (1.0 - (mean_mag - 12.0) / 18.0).clamp(0.25, 1.0)
                };
                let dur_bonus = 1.0 - ((dur as f32 / 1_000_000.0 - 1.75).abs() / 1.5).min(0.4);
                let score =
                    (coherence * 0.60 + motion_sweet * 0.30 + dur_bonus * 0.10).clamp(0.0, 1.0);
                let entry_flow_xy = [
                    if span[i + 1].flow_xy[0].is_finite() {
                        span[i + 1].flow_xy[0]
                    } else {
                        0.0
                    },
                    if span[i + 1].flow_xy[1].is_finite() {
                        span[i + 1].flow_xy[1]
                    } else {
                        0.0
                    },
                ];
                candidates.push(FootageSegment {
                    id: format!("ftg-{}", new_entity_id()),
                    asset_id: asset_id.clone(),
                    range_us: TimeRangeUs::new(start_us, s.time_us),
                    flow_coherence: coherence,
                    mean_flow_mag: mean_mag,
                    score,
                    entry_flow_xy,
                    exit_flow_xy: [fx, fy],
                });
            }
        }
    }

    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut picked: Vec<FootageSegment> = Vec::new();
    for seg in candidates {
        let overlaps = picked.iter().any(|p| {
            seg.range_us.start_us < p.range_us.end_us && p.range_us.start_us < seg.range_us.end_us
        });
        if overlaps {
            continue;
        }
        picked.push(seg);
        if picked.len() >= max_segments {
            break;
        }
    }
    picked
}

pub fn classify_and_scan_asset(
    video_path: &Path,
    asset_id: &EntityId,
    profile: &GameProfile,
    manual_role: ClipRole,
    one_shot: Option<&OneShotPrototype>,
    max_candidates: usize,
) -> Result<AssetScanReport, AiError> {
    let mut streamer = StreamingVideoDecoder::open(video_path)?;
    let fps =
        (f64::from(streamer.fps.num.max(1)) / f64::from(streamer.fps.safe_den())).clamp(1.0, 240.0);
    let total_frames = streamer.total_frames.max(1);
    let duration_us = ((total_frames as f64 / fps) * US_PER_SECOND as f64).round() as TimeUs;

    let audio_peaks = extract_audio_pcm_48k_stereo(video_path)
        .ok()
        .flatten()
        .map(|pcm| detect_combat_audio_transients(&pcm, 48_000))
        .unwrap_or_default();

    let killfeed_roi = profile.killfeed_roi();
    let banner_roi = profile.banner_roi();
    let weapon_roi = profile.weapon_roi();
    let bg_roi = NormalizedRect::new(0.10, 0.14, 0.35, 0.35);
    let stride_3hz = (fps / 3.0).round().max(1.0) as u64;
    let step = stride_3hz.max((total_frames / 600).max(1));

    let mut stage2_scores: Vec<(u64, TimeUs, f32, f32)> = Vec::new();
    let mut genuine_combat_hits = 0usize;
    let mut flow_samples: Vec<FrameFlowSample> = Vec::new();
    let mut scene_cuts_us: Vec<TimeUs> = Vec::new();
    let mut prev_kf: Option<Vec<u8>> = None;
    let mut prev_bn: Option<Vec<u8>> = None;
    let mut prev_wp: Option<Vec<u8>> = None;
    let mut prev_bg: Option<Vec<u8>> = None;
    let mut prev_frame: Option<std::sync::Arc<Nv12Frame>> = None;

    let mut frame_idx = 0u64;
    while frame_idx < total_frames {
        let Ok(frame) = streamer.decode_nv12_scrub_fast(frame_idx) else {
            frame_idx = frame_idx.saturating_add(step);
            continue;
        };
        let pts_us = ((frame_idx as f64 / fps) * US_PER_SECOND as f64).round() as TimeUs;
        let (kf_luma, kf_red_ratio) = crop_nv12_roi_features(&frame, killfeed_roi);
        let (bn_luma, _) = crop_nv12_roi_features(&frame, banner_roi);
        let (wp_luma, _) = crop_nv12_roi_features(&frame, weapon_roi);
        let (bg_luma, _) = crop_nv12_roi_features(&frame, bg_roi);

        let kf_delta = prev_kf
            .as_ref()
            .filter(|p| p.len() == kf_luma.len() && !kf_luma.is_empty())
            .map(|p| mean_abs_diff_u8(p, &kf_luma))
            .unwrap_or(0.0);
        let bn_delta = prev_bn
            .as_ref()
            .filter(|p| p.len() == bn_luma.len() && !bn_luma.is_empty())
            .map(|p| mean_abs_diff_u8(p, &bn_luma))
            .unwrap_or(0.0);
        let weapon_delta = prev_wp
            .as_ref()
            .filter(|p| p.len() == wp_luma.len() && !wp_luma.is_empty())
            .map(|p| mean_abs_diff_u8(p, &wp_luma))
            .unwrap_or(0.0);
        let bg_delta = prev_bg
            .as_ref()
            .filter(|p| p.len() == bg_luma.len() && !bg_luma.is_empty())
            .map(|p| mean_abs_diff_u8(p, &bg_luma))
            .unwrap_or(0.0);

        let (flow_xy, scene_cut) = if let Some(prev) = &prev_frame {
            let disc = vel_gpu::compute_discontinuity_nv12(
                &prev.y_plane,
                &frame.y_plane,
                prev.width.min(frame.width),
                prev.height.min(frame.height),
            );
            let is_cut = disc.structural_sad >= profile.scene_cut_threshold();
            let shift = if is_cut {
                (0.0, 0.0)
            } else {
                coarse_nv12_camera_shift(prev, &frame)
            };
            ([shift.0, shift.1], is_cut)
        } else {
            ([0.0, 0.0], false)
        };
        if scene_cut {
            scene_cuts_us.push(pts_us);
        }
        flow_samples.push(FrameFlowSample {
            time_us: pts_us,
            flow_xy,
            scene_cut,
            weapon_delta,
            bg_delta,
        });

        let one_shot_sim = one_shot
            .map(|proto| {
                let d = extract_nv12_roi_descriptor(&frame, proto.roi);
                cosine_similarity_64(&d, &proto.descriptor).max(0.0)
            })
            .unwrap_or(0.0);
        let audio_near = nearest_audio_score(&audio_peaks, pts_us, 650_000);
        let kill_signal = kf_delta * 2.2
            + bn_delta * 1.4
            + kf_red_ratio * 0.75
            + audio_near * 1.15
            + one_shot_sim * 1.8;
        let has_genuine_combat = (kf_delta > 0.045 && (kf_red_ratio > 0.015 || bn_delta > 0.03))
            || audio_near > 0.50
            || one_shot_sim > 0.55;
        if has_genuine_combat && kill_signal > 0.12 {
            genuine_combat_hits += 1;
        }
        if kill_signal > 0.04 || audio_near > 0.35 {
            stage2_scores.push((frame_idx, pts_us, kill_signal, audio_near));
        }

        prev_kf = Some(kf_luma);
        prev_bn = Some(bn_luma);
        prev_wp = Some(wp_luma);
        prev_bg = Some(bg_luma);
        prev_frame = Some(frame);
        frame_idx = frame_idx.saturating_add(step);
    }

    let role = classify_clip_role(manual_role, genuine_combat_hits);
    let footage_segments = extract_best_footage_segments(asset_id, &flow_samples, 6);

    if role == ClipRole::FootageClip {
        return Ok(AssetScanReport {
            role,
            highlights: Vec::new(),
            footage_segments,
            scene_cuts_us,
        });
    }

    let mut highlights = finalize_highlights_from_scores(
        &mut streamer,
        HighlightFinalizeCtx {
            asset_id,
            fps,
            total_frames,
            duration_us,
            audio_peaks: &audio_peaks,
            has_one_shot: one_shot.is_some(),
            max_candidates,
        },
        stage2_scores,
    );
    if let Some(first) = highlights.first_mut() {
        first.weapon_bounce_us =
            detect_weapon_bounce_before_kill(&flow_samples, first.shot_impact_us);
    }
    if highlights.is_empty() && duration_us >= 1_000_000 {
        return Ok(AssetScanReport {
            role: classify_clip_role(manual_role, 0),
            highlights: Vec::new(),
            footage_segments,
            scene_cuts_us,
        });
    }

    Ok(AssetScanReport {
        role,
        highlights,
        footage_segments,
        scene_cuts_us,
    })
}

pub fn extract_nv12_roi_descriptor(frame: &Nv12Frame, roi: NormalizedRect) -> [f32; 64] {
    let mut desc = [0.0f32; 64];
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 8 || h < 8 || frame.y_plane.len() < w.saturating_mul(h) {
        return desc;
    }
    let rx = if roi.x.is_finite() {
        roi.x.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ry = if roi.y.is_finite() {
        roi.y.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let rw = if roi.width.is_finite() {
        roi.width.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let rh = if roi.height.is_finite() {
        roi.height.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let x0 = ((rx * w as f32).round() as usize).min(w - 1);
    let y0 = ((ry * h as f32).round() as usize).min(h - 1);
    let x1 = (((rx + rw).min(1.0) * w as f32).round() as usize).clamp(x0 + 1, w);
    let y1 = (((ry + rh).min(1.0) * h as f32).round() as usize).clamp(y0 + 1, h);
    let cell_w = (x1 - x0) as f32 / 8.0;
    let cell_h = (y1 - y0) as f32 / 8.0;

    for gy in 0..8 {
        for gx in 0..8 {
            let cx0 = (x0 + (gx as f32 * cell_w).floor() as usize).min(x1 - 1);
            let cy0 = (y0 + (gy as f32 * cell_h).floor() as usize).min(y1 - 1);
            let cx1 = (x0 + ((gx + 1) as f32 * cell_w).ceil() as usize).clamp(cx0 + 1, x1);
            let cy1 = (y0 + ((gy + 1) as f32 * cell_h).ceil() as usize).clamp(cy0 + 1, y1);
            let mut sum = 0.0f32;
            let mut cnt = 0u32;
            for y in cy0..cy1 {
                let row = y * w;
                for x in cx0..cx1 {
                    sum += f32::from(frame.y_plane[row + x]) / 255.0;
                    cnt += 1;
                }
            }
            desc[gy * 8 + gx] = sum / cnt.max(1) as f32;
        }
    }
    let mean = desc.iter().sum::<f32>() / 64.0;
    let mut norm = 0.0f32;
    for v in &mut desc {
        *v -= mean;
        norm += *v * *v;
    }
    let inv = 1.0 / norm.sqrt().max(1e-6);
    for v in &mut desc {
        *v *= inv;
    }
    desc
}

pub fn cosine_similarity_64(a: &[f32; 64], b: &[f32; 64]) -> f32 {
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x * y)
        .sum::<f32>()
        .clamp(-1.0, 1.0)
}

pub fn scan_vod_highlights_multimodal(
    video_path: &Path,
    asset_id: &EntityId,
    profile: &GameProfile,
    one_shot: Option<&OneShotPrototype>,
    max_candidates: usize,
) -> Result<Vec<HighlightCandidate>, AiError> {
    let mut streamer = StreamingVideoDecoder::open(video_path)?;
    let fps =
        (f64::from(streamer.fps.num.max(1)) / f64::from(streamer.fps.safe_den())).clamp(1.0, 240.0);
    let total_frames = streamer.total_frames.max(1);
    let duration_us = ((total_frames as f64 / fps) * US_PER_SECOND as f64).round() as TimeUs;

    let audio_peaks = extract_audio_pcm_48k_stereo(video_path)
        .ok()
        .flatten()
        .map(|pcm| detect_combat_audio_transients(&pcm, 48_000))
        .unwrap_or_default();

    let killfeed_roi = profile.killfeed_roi();
    let banner_roi = profile.banner_roi();
    let stride_2hz = (fps / 2.0).round().max(1.0) as u64;
    let max_samples = 600u64;
    let step = stride_2hz.max((total_frames / max_samples).max(1));

    let mut stage2_scores: Vec<(u64, TimeUs, f32, f32)> = Vec::new();
    let mut prev_kf: Option<Vec<u8>> = None;
    let mut prev_bn: Option<Vec<u8>> = None;

    let mut frame_idx = 0u64;
    while frame_idx < total_frames {
        let Ok(frame) = streamer.decode_nv12_scrub_fast(frame_idx) else {
            frame_idx = frame_idx.saturating_add(step);
            continue;
        };
        let pts_us = ((frame_idx as f64 / fps) * US_PER_SECOND as f64).round() as TimeUs;

        let (kf_luma, kf_red_ratio) = crop_nv12_roi_features(&frame, killfeed_roi);
        let (bn_luma, _) = crop_nv12_roi_features(&frame, banner_roi);

        let kf_delta = prev_kf
            .as_ref()
            .filter(|p| p.len() == kf_luma.len() && !kf_luma.is_empty())
            .map(|p| mean_abs_diff_u8(p, &kf_luma))
            .unwrap_or(0.0);
        let bn_delta = prev_bn
            .as_ref()
            .filter(|p| p.len() == bn_luma.len() && !bn_luma.is_empty())
            .map(|p| mean_abs_diff_u8(p, &bn_luma))
            .unwrap_or(0.0);

        let one_shot_sim = one_shot
            .map(|proto| {
                let d = extract_nv12_roi_descriptor(&frame, proto.roi);
                cosine_similarity_64(&d, &proto.descriptor).max(0.0)
            })
            .unwrap_or(0.0);

        let audio_near = nearest_audio_score(&audio_peaks, pts_us, 650_000);
        let combined = kf_delta * 2.2
            + bn_delta * 1.4
            + kf_red_ratio * 0.75
            + audio_near * 1.15
            + one_shot_sim * 1.8;

        if combined > 0.04 || audio_near > 0.35 {
            stage2_scores.push((frame_idx, pts_us, combined, audio_near));
        }

        prev_kf = Some(kf_luma);
        prev_bn = Some(bn_luma);
        frame_idx = frame_idx.saturating_add(step);
    }

    Ok(finalize_highlights_from_scores(
        &mut streamer,
        HighlightFinalizeCtx {
            asset_id,
            fps,
            total_frames,
            duration_us,
            audio_peaks: &audio_peaks,
            has_one_shot: one_shot.is_some(),
            max_candidates,
        },
        stage2_scores,
    ))
}

struct HighlightFinalizeCtx<'a> {
    asset_id: &'a EntityId,
    fps: f64,
    total_frames: u64,
    duration_us: TimeUs,
    audio_peaks: &'a [(TimeUs, f32)],
    has_one_shot: bool,
    max_candidates: usize,
}

fn finalize_highlights_from_scores(
    streamer: &mut StreamingVideoDecoder,
    ctx: HighlightFinalizeCtx<'_>,
    mut stage2_scores: Vec<(u64, TimeUs, f32, f32)>,
) -> Vec<HighlightCandidate> {
    if stage2_scores.is_empty() && ctx.duration_us >= 1_000_000 {
        let mid_idx = ctx.total_frames / 2;
        let mid_us = ctx.duration_us / 2;
        stage2_scores.push((mid_idx, mid_us, 0.55, 0.35));
    }

    let mean_score =
        stage2_scores.iter().map(|s| s.2).sum::<f32>() / stage2_scores.len().max(1) as f32;
    let var_score = stage2_scores
        .iter()
        .map(|s| (s.2 - mean_score) * (s.2 - mean_score))
        .sum::<f32>()
        / stage2_scores.len().max(1) as f32;
    let threshold = (mean_score + 0.55 * var_score.sqrt()).max(0.05);

    let mut peaks: Vec<(u64, TimeUs, f32, f32)> = stage2_scores
        .iter()
        .copied()
        .filter(|s| s.2 >= threshold || s.3 >= 0.55)
        .collect();
    if peaks.is_empty() && !stage2_scores.is_empty() {
        stage2_scores.sort_by(|a, b| b.2.total_cmp(&a.2));
        peaks.extend(stage2_scores.into_iter().take(ctx.max_candidates.min(4)));
    }
    peaks.sort_by(|a, b| b.2.total_cmp(&a.2));

    let mut selected: Vec<(u64, TimeUs, f32, f32)> = Vec::new();
    for p in peaks {
        if selected.iter().any(|s| s.1.abs_diff(p.1) < 1_300_000) {
            continue;
        }
        selected.push(p);
        if selected.len() >= ctx.max_candidates.max(1) {
            break;
        }
    }
    selected.sort_by_key(|s| s.1);

    let max_raw = selected.iter().map(|s| s.2).fold(1e-4f32, f32::max);
    let mut candidates = Vec::with_capacity(selected.len());
    let refine_radius = (ctx.fps * 0.45).round().clamp(3.0, 24.0) as u64;

    for (idx, &(_, approx_us, raw_score, audio_score)) in selected.iter().enumerate() {
        let exact_audio_us =
            nearest_audio_time(ctx.audio_peaks, approx_us, 450_000).unwrap_or(approx_us);
        let anchor_frame = ((exact_audio_us as f64 / US_PER_SECOND as f64) * ctx.fps)
            .round()
            .clamp(0.0, (ctx.total_frames - 1) as f64) as u64;

        let (flick_us, impact_us, flick_vel, entry_flow, exit_flow) = refine_flick_kinematics(
            streamer,
            anchor_frame,
            refine_radius,
            ctx.fps,
            exact_audio_us,
        );

        let nearby_streak = selected
            .iter()
            .filter(|o| o.1 >= approx_us && o.1 <= approx_us.saturating_add(4_500_000))
            .count() as u8;
        let confidence = (raw_score / max_raw * 0.72 + audio_score * 0.28).clamp(0.35, 0.99);
        let excitement =
            (confidence * 0.6 + (flick_vel.min(1.0) * 0.25) + (nearby_streak.min(4) as f32 * 0.08))
                .clamp(0.2, 1.0);

        let kind = if nearby_streak >= 2 {
            HighlightEventKind::MultiKill {
                streak: nearby_streak,
            }
        } else if flick_vel > 0.65 {
            HighlightEventKind::FlickPeak
        } else if audio_score > 0.62 {
            HighlightEventKind::Headshot
        } else {
            HighlightEventKind::Kill
        };

        let weapon = if flick_vel > 0.7 && audio_score > 0.6 {
            WeaponClass::SniperHeavy
        } else if nearby_streak >= 3 {
            WeaponClass::SprayTransfer
        } else {
            WeaponClass::OneTapRifle
        };

        let win_start = impact_us.saturating_sub(1_600_000);
        let win_end = (impact_us.saturating_add(900_000))
            .min(ctx.duration_us.max(impact_us.saturating_add(250_000)));
        let source = if ctx.has_one_shot {
            HighlightSource::OneShotClip
        } else {
            HighlightSource::MultiModalAi
        };

        candidates.push(HighlightCandidate {
            id: format!("hl-{}-{}", idx + 1, new_entity_id()),
            asset_id: ctx.asset_id.clone(),
            source_time_us: impact_us,
            flick_start_us: flick_us,
            shot_impact_us: impact_us,
            kill_confirm_us: impact_us.saturating_add(65_000).min(win_end),
            window_us: TimeRangeUs {
                start_us: win_start,
                end_us: win_end,
            },
            kind,
            weapon,
            confidence,
            excitement,
            flick_velocity_score: flick_vel,
            audio_transient_score: audio_score,
            entry_flow_xy: entry_flow,
            exit_flow_xy: exit_flow,
            focus_uv: [0.5, 0.5],
            source,
            accepted: true,
            weapon_bounce_us: None,
        });
    }

    candidates
}

fn refine_flick_kinematics(
    streamer: &mut StreamingVideoDecoder,
    center_frame: u64,
    radius: u64,
    fps: f64,
    fallback_us: TimeUs,
) -> (TimeUs, TimeUs, f32, [f32; 2], [f32; 2]) {
    let start_f = center_frame.saturating_sub(radius);
    let end_f =
        (center_frame.saturating_add(radius / 2)).min(streamer.total_frames.saturating_sub(1));
    if end_f <= start_f + 2 {
        return (
            fallback_us.saturating_sub(240_000),
            fallback_us,
            0.35,
            [0.0, 0.0],
            [0.0, 0.0],
        );
    }

    let step = ((end_f - start_f) / 10).max(1);
    let mut prev: Option<std::sync::Arc<Nv12Frame>> = None;
    let mut best_flick_f = start_f;
    let mut best_flick_mag = 0.0f32;
    let mut best_impact_f = center_frame;
    let mut best_impact_score = 0.0f32;
    let mut entry_flow = [0.0f32; 2];
    let mut exit_flow = [0.0f32; 2];
    let mut first_flow_set = false;

    let mut f = start_f;
    while f <= end_f {
        if let Ok(cur) = streamer.decode_nv12_arc_at(f) {
            if let Some(p) = &prev {
                let (dx, dy) = coarse_nv12_camera_shift(p, &cur);
                let mag = (dx * dx + dy * dy).sqrt();
                if !first_flow_set {
                    entry_flow = [dx, dy];
                    first_flow_set = true;
                }
                exit_flow = [dx, dy];
                if f <= center_frame && mag > best_flick_mag {
                    best_flick_mag = mag;
                    best_flick_f = f;
                }
                let recoil_up = (-dy).max(0.0);
                let cross_delta = center_crosshair_luma_delta(p, &cur);
                let impact_score = recoil_up * 0.45 + cross_delta * 2.5;
                if impact_score > best_impact_score {
                    best_impact_score = impact_score;
                    best_impact_f = f;
                }
            }
            prev = Some(cur);
        }
        f = f.saturating_add(step);
    }

    let flick_us = ((best_flick_f as f64 / fps) * US_PER_SECOND as f64).round() as TimeUs;
    let impact_us = if best_impact_score > 0.14 {
        ((best_impact_f as f64 / fps) * US_PER_SECOND as f64).round() as TimeUs
    } else {
        fallback_us
    };
    let safe_flick = flick_us.min(impact_us.saturating_sub(80_000));
    let flick_norm = (best_flick_mag / 18.0).clamp(0.0, 1.0);
    (safe_flick, impact_us, flick_norm, entry_flow, exit_flow)
}

fn coarse_nv12_camera_shift(a: &Nv12Frame, b: &Nv12Frame) -> (f32, f32) {
    let aw = a.width as usize;
    let ah = a.height as usize;
    let bw = b.width as usize;
    let bh = b.height as usize;
    let w = aw.min(bw);
    let h = ah.min(bh);
    if w < 64
        || h < 64
        || a.y_plane.len() < aw.saturating_mul(ah)
        || b.y_plane.len() < bw.saturating_mul(bh)
    {
        return (0.0, 0.0);
    }
    let mut best_dx = 0i32;
    let mut best_dy = 0i32;
    let mut best_sad = u64::MAX;
    let x0 = w / 4;
    let x1 = (w * 3) / 4;
    let y0 = h / 4;
    let y1 = (h * 3) / 4;
    for dy in (-12i32..=12).step_by(4) {
        for dx in (-16i32..=16).step_by(4) {
            let mut sad = 0u64;
            for y in (y0..y1).step_by(12) {
                let ny = (y as i32 + dy).clamp(0, (h - 1) as i32) as usize;
                let ra = y * aw;
                let rb = ny * bw;
                for x in (x0..x1).step_by(12) {
                    let nx = (x as i32 + dx).clamp(0, (w - 1) as i32) as usize;
                    sad += u64::from(a.y_plane[ra + x].abs_diff(b.y_plane[rb + nx]));
                }
            }
            if sad < best_sad {
                best_sad = sad;
                best_dx = dx;
                best_dy = dy;
            }
        }
    }
    (best_dx as f32, best_dy as f32)
}

fn center_crosshair_luma_delta(a: &Nv12Frame, b: &Nv12Frame) -> f32 {
    let aw = a.width as usize;
    let ah = a.height as usize;
    let bw = b.width as usize;
    let bh = b.height as usize;
    let w = aw.min(bw);
    let h = ah.min(bh);
    if w < 32
        || h < 32
        || a.y_plane.len() < aw.saturating_mul(ah)
        || b.y_plane.len() < bw.saturating_mul(bh)
    {
        return 0.0;
    }
    let cx = w / 2;
    let cy = h / 2;
    let r = (w.min(h) / 16).clamp(8, 32);
    let mut sum = 0u64;
    let mut cnt = 0u64;
    for y in (cy.saturating_sub(r)..(cy + r).min(h)).step_by(2) {
        let ra = y * aw;
        let rb = y * bw;
        for x in (cx.saturating_sub(r)..(cx + r).min(w)).step_by(2) {
            sum += u64::from(a.y_plane[ra + x].abs_diff(b.y_plane[rb + x]));
            cnt += 1;
        }
    }
    (sum as f32) / (cnt.max(1) as f32 * 255.0)
}

fn crop_nv12_roi_features(frame: &Nv12Frame, roi: NormalizedRect) -> (Vec<u8>, f32) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 16 || h < 16 || frame.y_plane.len() < w.saturating_mul(h) {
        return (Vec::new(), 0.0);
    }
    let rx = if roi.x.is_finite() {
        roi.x.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ry = if roi.y.is_finite() {
        roi.y.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let rw = if roi.width.is_finite() {
        roi.width.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let rh = if roi.height.is_finite() {
        roi.height.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let x0 = ((rx * w as f32).round() as usize).min(w - 1);
    let y0 = ((ry * h as f32).round() as usize).min(h - 1);
    let x1 = (((rx + rw).min(1.0) * w as f32).round() as usize).clamp(x0 + 1, w);
    let y1 = (((ry + rh).min(1.0) * h as f32).round() as usize).clamp(y0 + 1, h);
    let uv_w = w.div_ceil(2);

    let mut out = Vec::with_capacity(((x1 - x0) / 4 + 1) * ((y1 - y0) / 4 + 1));
    let mut accent = 0u32;
    let mut total = 0u32;
    for y in (y0..y1).step_by(4) {
        let y_row = y * w;
        let uv_row = (y / 2) * uv_w * 2;
        for x in (x0..x1).step_by(4) {
            let luma = frame.y_plane[y_row + x];
            out.push(luma);
            let uv_idx = uv_row + (x / 2) * 2;
            if uv_idx + 1 < frame.uv_plane.len() {
                let cb = frame.uv_plane[uv_idx];
                let cr = frame.uv_plane[uv_idx + 1];
                if cr > 165 && cb < 118 && luma > 60 {
                    accent += 1;
                }
            }
            total += 1;
        }
    }
    (out, accent as f32 / total.max(1) as f32)
}

fn mean_abs_diff_u8(a: &[u8], b: &[u8]) -> f32 {
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| u64::from(x.abs_diff(y)))
        .sum();
    sum as f32 / (a.len().max(1) as f32 * 255.0)
}

pub fn detect_combat_audio_transients(stereo_pcm: &[f32], sample_rate: u32) -> Vec<(TimeUs, f32)> {
    let frames = stereo_pcm.len() / 2;
    let n_fft = 1024usize;
    let hop = 512usize;
    if frames < n_fft * 2 || sample_rate == 0 {
        return Vec::new();
    }
    let mono: Vec<f32> = stereo_pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            let l = if c[0].is_finite() { c[0] } else { 0.0 };
            let r = if c[1].is_finite() { c[1] } else { 0.0 };
            0.5 * (l + r)
        })
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n_fft);
    let bin_hz = sample_rate as f32 / n_fft as f32;
    let gun_lo = ((120.0 / bin_hz) as usize).max(1);
    let gun_hi = ((1_200.0 / bin_hz) as usize).min(n_fft / 2);
    let dink_lo = ((2_800.0 / bin_hz) as usize).max(gun_hi);
    let dink_hi = ((8_500.0 / bin_hz) as usize).min(n_fft / 2);

    let count = (mono.len() - n_fft) / hop + 1;
    let mut prev_mag = vec![0.0f32; n_fft / 2 + 1];
    let mut scores = Vec::with_capacity(count);
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); n_fft];

    for i in 0..count {
        let base = i * hop;
        for k in 0..n_fft {
            buf[k] = Complex::new(mono[base + k], 0.0);
        }
        fft.process(&mut buf);
        let mut gun_flux = 0.0f32;
        let mut dink_flux = 0.0f32;
        for bin in 1..=(n_fft / 2) {
            let mag = (buf[bin].re * buf[bin].re + buf[bin].im * buf[bin].im).sqrt();
            let diff = (mag - prev_mag[bin]).max(0.0);
            prev_mag[bin] = mag;
            if bin >= gun_lo && bin <= gun_hi {
                gun_flux += diff;
            } else if bin >= dink_lo && bin <= dink_hi {
                dink_flux += diff;
            }
        }
        scores.push(gun_flux * 0.55 + dink_flux * 1.15);
    }

    let mean = scores.iter().sum::<f32>() / scores.len().max(1) as f32;
    let std = (scores.iter().map(|&v| (v - mean) * (v - mean)).sum::<f32>()
        / scores.len().max(1) as f32)
        .sqrt();
    let thresh = mean + 1.9 * std;
    let max_v = scores.iter().copied().fold(1e-5f32, f32::max);
    let hop_us =
        (u128::from(hop as u64) * u128::from(US_PER_SECOND) / u128::from(sample_rate)) as TimeUs;
    let mut out = Vec::new();
    let mut last_t = 0u64;
    for (i, &v) in scores.iter().enumerate() {
        let t = (i as u64) * hop_us;
        if v >= thresh && (out.is_empty() || t >= last_t + 180_000) {
            out.push((t, (v / max_v).clamp(0.0, 1.0)));
            last_t = t;
        }
    }
    out
}

fn nearest_audio_score(peaks: &[(TimeUs, f32)], t_us: TimeUs, radius_us: TimeUs) -> f32 {
    peaks
        .iter()
        .filter(|(pt, _)| pt.abs_diff(t_us) <= radius_us)
        .map(|(_, s)| *s)
        .fold(0.0f32, f32::max)
}

fn nearest_audio_time(peaks: &[(TimeUs, f32)], t_us: TimeUs, radius_us: TimeUs) -> Option<TimeUs> {
    peaks
        .iter()
        .filter(|(pt, _)| pt.abs_diff(t_us) <= radius_us)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(pt, _)| *pt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_nv12_roi_descriptor_handles_tiny_and_non_finite_rois() {
        let frame = Nv12Frame {
            frame_index: 0,
            pts_us: 0,
            width: 16,
            height: 16,
            y_plane: vec![128; 256],
            uv_plane: vec![128; 128],
            was_freeze_fallback: false,
        };
        for roi in [
            NormalizedRect::new(0.0, 0.0, 0.0, 0.0),
            NormalizedRect::new(0.5, 0.5, 0.01, 0.01),
            NormalizedRect::new(0.99, 0.99, 0.5, 0.5),
            NormalizedRect::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN),
        ] {
            let desc = extract_nv12_roi_descriptor(&frame, roi);
            assert!(desc.iter().all(|v| v.is_finite()));
            let (_, ratio) = crop_nv12_roi_features(&frame, roi);
            assert!(ratio.is_finite());
        }
    }
}
