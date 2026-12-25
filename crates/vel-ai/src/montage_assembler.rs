use std::collections::HashMap;

use vel_audio::build_pre_drop_muffle_curves;
use vel_schema::{
    AiRoughCutSpec, AnchorRole, AudioBeatTrack, AutoTwixtorKillConfig, BeatBinding, BeatKind,
    BeatMarker, BeatPinTarget, BeatSource, Clip, ClipRole, DepthFxConfig, EffectNode, EffectParams,
    EntityId, FlowPulseConfig, FootageSegment, ForegroundGlowConfig, GameProfile,
    HighlightCandidate, HighlightEventKind, HighlightSource, HudProtectionConfig, LayerBlendMode,
    MotionBlurConfig, MotionVectorSource, ProjectOp, ProjectSchema, SongSection, SongSectionKind,
    TimeRangeUs, TimeUs, TrackKind, VelocityEngine, VelocityStyleTemplate, WeaponClass,
    new_entity_id, solve_auto_twixtor_kill_take, solve_beat_pinned_velocity,
    solve_flow_pulse_footage,
};

const BURST_GAP_MAX_US: TimeUs = 450_000;
const CONTINUOUS_GAP_MAX_US: TimeUs = 2_800_000;
const DEFAULT_POST_IMPACT_OFFSET_US: TimeUs = 50_000;

#[derive(Debug, Clone)]
pub struct MusicalSlot {
    pub index: usize,
    pub start_us: TimeUs,
    pub end_us: TimeUs,
    pub beat_us: TimeUs,
    pub beat_id: Option<EntityId>,
    pub phrase: SongSectionKind,
    pub intensity: f32,
}

#[derive(Debug, Clone)]
pub struct SlotVariantRing {
    pub clip_id: EntityId,
    pub slot_index: usize,
    pub active_variant: usize,
    pub candidate_ids: Vec<EntityId>,
}

#[derive(Debug, Clone)]
pub struct RoughCutPlan {
    pub operations: Vec<ProjectOp>,
    pub clip_count: usize,
    pub variant_rings: Vec<SlotVariantRing>,
    pub max_pin_error_us: f64,
    pub summary: String,
}

pub fn build_musical_slots(project: &ProjectSchema, spec: &AiRoughCutSpec) -> Vec<MusicalSlot> {
    let range_start = spec.work_range_us.map(|r| r.start_us).unwrap_or(0);
    let bgm_dur = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id))
        .map(|a| project.audio_sync.offset_us.saturating_add(a.duration_us))
        .unwrap_or(16_000_000);
    let range_end = spec
        .work_range_us
        .map(|r| r.end_us)
        .unwrap_or(bgm_dur)
        .max(range_start.saturating_add(2_000_000));

    let bpm = if project.audio_sync.bpm.is_finite() && project.audio_sync.bpm >= 60.0 {
        project.audio_sync.bpm
    } else {
        128.0
    };
    let beat_us = ((60.0 / f64::from(bpm)) * 1_000_000.0).round() as TimeUs;
    let min_slot_gap = beat_us.saturating_mul(2).clamp(700_000, 2_200_000);

    let mut anchors: Vec<(TimeUs, Option<EntityId>, f32)> = project
        .audio_sync
        .markers
        .iter()
        .filter(|m| {
            m.time_us >= range_start.saturating_add(350_000)
                && m.time_us.saturating_add(250_000) <= range_end
                && matches!(m.kind, BeatKind::Drop | BeatKind::Kick | BeatKind::Downbeat)
        })
        .map(|m| {
            let bonus = match m.kind {
                BeatKind::Drop => 1.0,
                BeatKind::Downbeat => 0.82,
                _ => 0.65,
            };
            (
                m.time_us,
                Some(m.id.clone()),
                (m.energy * 0.5 + bonus * 0.5).clamp(0.1, 1.0),
            )
        })
        .collect();
    anchors.sort_by_key(|a| a.0);

    let mut filtered: Vec<(TimeUs, Option<EntityId>, f32)> = Vec::new();
    for a in anchors {
        if filtered
            .last()
            .is_some_and(|prev| a.0.saturating_sub(prev.0) < min_slot_gap)
        {
            if let Some(prev) = filtered.last_mut()
                && a.2 > prev.2
            {
                *prev = a;
            }
            continue;
        }
        filtered.push(a);
    }

    if filtered.is_empty() {
        let mut t = range_start.saturating_add(beat_us.saturating_mul(2));
        while t.saturating_add(beat_us) <= range_end && filtered.len() < 4_096 {
            filtered.push((t, None, 0.72));
            let Some(next) = t.checked_add(beat_us.saturating_mul(4)) else {
                break;
            };
            t = next;
        }
    }

    let mut slots = Vec::with_capacity(filtered.len());
    for (idx, &(beat_t, ref beat_id, beat_energy)) in filtered.iter().enumerate() {
        let start_us = if idx == 0 {
            range_start
        } else {
            let prev_t = filtered[idx - 1].0;
            let step = (u128::from(beat_t.saturating_sub(prev_t)) * 45 / 100) as TimeUs;
            prev_t.saturating_add(step)
        };
        let end_us = if idx + 1 < filtered.len() {
            let next_t = filtered[idx + 1].0;
            let step = (u128::from(next_t.saturating_sub(beat_t)) * 45 / 100) as TimeUs;
            beat_t.saturating_add(step)
        } else {
            range_end.min(beat_t.saturating_add(beat_us.saturating_mul(2)))
        };
        if end_us <= start_us.saturating_add(200_000) {
            continue;
        }
        let phrase = section_at(&project.audio_sync.sections, beat_t)
            .map(|s| s.kind)
            .unwrap_or_else(|| {
                if beat_energy >= 0.85 {
                    SongSectionKind::Drop
                } else if idx == 0 {
                    SongSectionKind::Intro
                } else {
                    SongSectionKind::Verse
                }
            });
        let intensity = section_at(&project.audio_sync.sections, beat_t)
            .map(|s| (0.5 * s.energy + 0.5 * beat_energy).clamp(0.1, 1.0))
            .unwrap_or(beat_energy);
        let lo = start_us.saturating_add(100_000);
        let hi = end_us.saturating_sub(100_000).max(lo);
        slots.push(MusicalSlot {
            index: slots.len(),
            start_us,
            end_us,
            beat_us: beat_t.clamp(lo, hi),
            beat_id: beat_id.clone(),
            phrase,
            intensity,
        });
    }
    slots
}

fn section_at(sections: &[SongSection], t_us: TimeUs) -> Option<&SongSection> {
    sections
        .iter()
        .find(|s| t_us >= s.range_us.start_us && t_us <= s.range_us.end_us)
}

pub fn sinkhorn_dual_potentials(cost_matrix: &[Vec<f64>], eps: f64, iters: usize) -> Vec<f64> {
    let m = cost_matrix.len();
    if m == 0 || cost_matrix[0].is_empty() {
        return Vec::new();
    }
    let n = cost_matrix[0].len();
    if !cost_matrix.iter().all(|row| row.len() == n) {
        return vec![0.0f64; m];
    }
    let e = if eps.is_finite() { eps.max(1e-3) } else { 0.05 };
    let safe_cost = |c: f64| if c.is_finite() { c } else { 10.0 };
    let log_mu = -(m as f64).ln();
    let log_nu = -(n as f64).ln();
    let mut f = vec![0.0f64; m];
    let mut g = vec![0.0f64; n];

    for _ in 0..iters {
        for i in 0..m {
            let mut max_v = f64::NEG_INFINITY;
            for j in 0..n {
                let v = (g[j] - safe_cost(cost_matrix[i][j])) / e;
                if v > max_v {
                    max_v = v;
                }
            }
            let sum: f64 = (0..n)
                .map(|j| (((g[j] - safe_cost(cost_matrix[i][j])) / e) - max_v).exp())
                .sum();
            f[i] = e * (log_mu - (max_v + sum.max(1e-30).ln()));
        }
        for j in 0..n {
            let mut max_v = f64::NEG_INFINITY;
            for i in 0..m {
                let v = (f[i] - safe_cost(cost_matrix[i][j])) / e;
                if v > max_v {
                    max_v = v;
                }
            }
            let sum: f64 = (0..m)
                .map(|i| (((f[i] - safe_cost(cost_matrix[i][j])) / e) - max_v).exp())
                .sum();
            g[j] = e * (log_nu - (max_v + sum.max(1e-30).ln()));
        }
    }
    f
}

fn weapon_phrase_cost(weapon: WeaponClass, phrase: SongSectionKind) -> f64 {
    match (phrase, weapon) {
        (SongSectionKind::Drop, WeaponClass::SniperHeavy) => 0.05,
        (SongSectionKind::Drop, WeaponClass::OneTapRifle) => 0.12,
        (SongSectionKind::Drop, WeaponClass::SprayTransfer) => 0.18,
        (SongSectionKind::PreDropSilence, WeaponClass::SniperHeavy) => 0.08,
        (SongSectionKind::PreDropBuild, WeaponClass::SmgShotgun | WeaponClass::OneTapRifle) => 0.15,
        (SongSectionKind::Intro, WeaponClass::InspectMovement | WeaponClass::OneTapRifle) => 0.12,
        (SongSectionKind::Verse, WeaponClass::OneTapRifle | WeaponClass::SmgShotgun) => 0.15,
        _ => 0.45,
    }
}

fn flow_transition_cost(prev: &HighlightCandidate, curr: &HighlightCandidate) -> f64 {
    let a = prev.exit_flow_xy;
    let b = curr.entry_flow_xy;
    let na = (a[0] * a[0] + a[1] * a[1]).sqrt();
    let nb = (b[0] * b[0] + b[1] * b[1]).sqrt();
    let flow_term = if na.is_finite() && nb.is_finite() && na > 0.5 && nb > 0.5 {
        let dot = a[0] * b[0] + a[1] * b[1];
        let denom = na * nb;
        let cos = if dot.is_finite() && denom.is_finite() && denom > 1e-6 {
            (dot / denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        0.35 * f64::from(1.0 - cos) * 0.5
    } else {
        0.15
    };
    let jump_penalty = if prev.asset_id == curr.asset_id
        && prev.shot_impact_us.abs_diff(curr.shot_impact_us) < 12_000_000
        && curr.shot_impact_us <= prev.shot_impact_us
    {
        0.55
    } else {
        0.0
    };
    flow_term + jump_penalty
}

#[derive(Clone)]
struct BeamState {
    cost: f64,
    used_mask: u128,
    path: Vec<usize>,
}

pub fn assign_clips_ot_beam_dp(
    candidates: &[HighlightCandidate],
    slots: &[MusicalSlot],
) -> (Vec<usize>, Vec<Vec<usize>>) {
    let m = candidates.len().min(128);
    let n = slots.len();
    if m == 0 || n == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut ex_order: Vec<usize> = (0..m).collect();
    ex_order.sort_by(|&a, &b| {
        candidates[a]
            .excitement
            .total_cmp(&candidates[b].excitement)
    });
    let mut ex_rank = vec![0.5f64; m];
    for (r, &idx) in ex_order.iter().enumerate() {
        ex_rank[idx] = if m > 1 {
            r as f64 / (m - 1) as f64
        } else {
            0.5
        };
    }

    let mut int_order: Vec<usize> = (0..n).collect();
    int_order.sort_by(|&a, &b| slots[a].intensity.total_cmp(&slots[b].intensity));
    let mut int_rank = vec![0.5f64; n];
    for (r, &idx) in int_order.iter().enumerate() {
        int_rank[idx] = if n > 1 {
            r as f64 / (n - 1) as f64
        } else {
            0.5
        };
    }

    let mut q_mat = vec![vec![0.0f64; n]; m];
    for i in 0..m {
        let c = &candidates[i];
        let is_multi = matches!(c.kind, HighlightEventKind::MultiKill { streak } if streak >= 2);
        for j in 0..n {
            let s = &slots[j];
            let quantile_err = (ex_rank[i] - int_rank[j]).powi(2);
            let weapon_c = weapon_phrase_cost(c.weapon, s.phrase);
            let multi_bonus = if is_multi && s.phrase == SongSectionKind::Drop {
                -0.28
            } else {
                0.0
            };
            let raw_dur = c
                .window_us
                .end_us
                .saturating_sub(c.window_us.start_us)
                .max(200_000) as f64;
            let slot_dur = s.end_us.saturating_sub(s.start_us).max(200_000) as f64;
            let ratio = (raw_dur / slot_dur).clamp(0.1, 10.0);
            let speed_pen = (ratio.ln() * 0.25).powi(2);
            q_mat[i][j] = (1.6 * quantile_err + 0.8 * weapon_c + speed_pen + multi_bonus).max(0.0);
        }
    }

    let duals = sinkhorn_dual_potentials(&q_mat, 0.06, 28);
    let assign_len = n.min(m);
    let beam_width = 64usize;

    let mut beam: Vec<BeamState> = vec![BeamState {
        cost: 0.0,
        used_mask: 0,
        path: Vec::with_capacity(assign_len),
    }];

    for j in 0..assign_len {
        let mut next_beam: Vec<BeamState> = Vec::with_capacity(beam.len() * m.min(16));
        for st in &beam {
            for (i, (q_row, &dual)) in q_mat.iter().zip(duals.iter()).enumerate().take(m) {
                let bit = 1u128 << i;
                if (st.used_mask & bit) != 0 {
                    continue;
                }
                let trans = st
                    .path
                    .last()
                    .map(|&prev| flow_transition_cost(&candidates[prev], &candidates[i]))
                    .unwrap_or(0.0);
                let step_cost = q_row[j] - 0.35 * dual + trans;
                let mut path = st.path.clone();
                path.push(i);
                next_beam.push(BeamState {
                    cost: st.cost + step_cost,
                    used_mask: st.used_mask | bit,
                    path,
                });
            }
        }
        next_beam.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        next_beam.truncate(beam_width);
        beam = next_beam;
    }

    let mut best_path = beam.into_iter().next().map(|s| s.path).unwrap_or_default();

    for a in 0..best_path.len() {
        for b in (a + 1)..best_path.len() {
            let ca = best_path[a];
            let cb = best_path[b];
            let cur = q_mat[ca][a] + q_mat[cb][b];
            let swp = q_mat[cb][a] + q_mat[ca][b];
            if swp + 1e-4 < cur {
                best_path.swap(a, b);
            }
        }
    }

    let used_set: u128 = best_path.iter().fold(0u128, |acc, &i| acc | (1u128 << i));
    let mut runners_up = Vec::with_capacity(best_path.len());
    for (slot_j, &chosen) in best_path.iter().enumerate() {
        let mut scored: Vec<(usize, f64)> = (0..m)
            .filter(|&i| i != chosen && (used_set & (1u128 << i)) == 0)
            .map(|i| {
                let mut c = q_mat[i][slot_j];
                if slot_j > 0 {
                    c += flow_transition_cost(&candidates[best_path[slot_j - 1]], &candidates[i]);
                }
                (i, c)
            })
            .collect();
        scored.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut ring = vec![chosen];
        for (alt_idx, _) in scored.into_iter().take(3) {
            ring.push(alt_idx);
        }
        runners_up.push(ring);
    }

    (best_path, runners_up)
}

pub fn assemble_ai_rough_cut(project: &ProjectSchema, spec: &AiRoughCutSpec) -> RoughCutPlan {
    let mut pool: Vec<HighlightCandidate> = Vec::new();
    let asset_filter: Vec<&EntityId> = if spec.video_asset_ids.is_empty() {
        project
            .assets
            .values()
            .filter(|a| a.kind == vel_schema::MediaKind::Video)
            .map(|a| &a.id)
            .collect()
    } else {
        spec.video_asset_ids.iter().collect()
    };

    let min_confidence = if spec.min_confidence.is_finite() {
        spec.min_confidence.clamp(0.0, 1.0)
    } else {
        0.45
    };
    for asset_id in &asset_filter {
        if let Some(asset) = project.assets.get(*asset_id) {
            let accepted: Vec<HighlightCandidate> = asset
                .highlights
                .iter()
                .filter(|h| h.accepted && h.confidence >= min_confidence)
                .cloned()
                .collect();
            if !accepted.is_empty() {
                pool.extend(accepted);
            } else if asset.duration_us >= 1_200_000 {
                let slices = (asset.duration_us / 4_000_000).clamp(1, 6);
                for k in 0..slices {
                    let center = ((u128::from(k + 1) * u128::from(asset.duration_us))
                        / u128::from(slices + 1)) as TimeUs;
                    pool.push(HighlightCandidate {
                        id: format!("auto-seg-{}-{}", asset.id, k),
                        asset_id: asset.id.clone(),
                        source_time_us: center,
                        flick_start_us: center.saturating_sub(240_000),
                        shot_impact_us: center,
                        kill_confirm_us: center.saturating_add(65_000).min(asset.duration_us),
                        window_us: vel_schema::TimeRangeUs {
                            start_us: center.saturating_sub(1_600_000),
                            end_us: center.saturating_add(900_000).min(asset.duration_us),
                        },
                        kind: HighlightEventKind::Kill,
                        weapon: WeaponClass::OneTapRifle,
                        confidence: 0.7,
                        excitement: 0.65,
                        flick_velocity_score: 0.45,
                        audio_transient_score: 0.5,
                        entry_flow_xy: [0.0, 0.0],
                        exit_flow_xy: [0.0, 0.0],
                        focus_uv: [0.5, 0.5],
                        source: HighlightSource::MultiModalAi,
                        accepted: true,
                        weapon_bounce_us: None,
                    });
                }
            }
        }
    }

    let slots = build_musical_slots(project, spec);
    let (assigned, runner_rings) = assign_clips_ot_beam_dp(&pool, &slots);

    let Some(video_track) = project
        .tracks
        .iter()
        .rfind(|t| t.kind == TrackKind::Video && !t.locked)
    else {
        return RoughCutPlan {
            operations: Vec::new(),
            clip_count: 0,
            variant_rings: Vec::new(),
            max_pin_error_us: 0.0,
            summary: "잠기지 않은 비디오 트랙이 없어 러프컷을 생성할 수 없습니다.".to_string(),
        };
    };

    let mut ops: Vec<ProjectOp> = Vec::new();
    push_remove_video_clips_with_linked_audio(project, video_track, &mut ops);

    let mut variant_rings = Vec::new();
    let mut max_pin_error = 0.0f64;
    let asset_durations: HashMap<&str, TimeUs> = project
        .assets
        .iter()
        .map(|(k, v)| (k.as_str(), v.duration_us))
        .collect();

    for (slot_idx, &cand_idx) in assigned.iter().enumerate() {
        let slot = &slots[slot_idx];
        let cand = &pool[cand_idx];
        let clip_dur = slot.end_us.saturating_sub(slot.start_us);
        let local_beat = slot.beat_us.saturating_sub(slot.start_us);
        let asset_dur = asset_durations
            .get(cand.asset_id.as_str())
            .copied()
            .unwrap_or(10_000_000);

        let slot_style = match slot.phrase {
            SongSectionKind::Drop if slot_idx % 2 == 1 => VelocityStyleTemplate::PostKillFreezeWhip,
            SongSectionKind::PreDropBuild => VelocityStyleTemplate::SpeedRampMatchCut,
            SongSectionKind::Intro => VelocityStyleTemplate::ConstantFlowRamp,
            _ => spec.style,
        };

        let pin_target = BeatPinTarget {
            beat_marker_id: slot.beat_id.clone(),
            local_time_us: local_beat,
            source_time_us: cand.shot_impact_us,
            role: AnchorRole::KillImpact,
            label: match cand.kind {
                HighlightEventKind::MultiKill { streak } => format!("{streak}K"),
                HighlightEventKind::Headshot => "HS".to_string(),
                HighlightEventKind::FlickPeak => "Flick".to_string(),
                _ => "Kill".to_string(),
            },
        };

        let solved = solve_beat_pinned_velocity(
            clip_dur,
            asset_dur,
            &[pin_target],
            slot_style,
            VelocityEngine::RifeV4,
            0.08,
            6.0,
        );
        max_pin_error = max_pin_error.max(solved.max_pin_error_us);

        let hud_zones = project
            .assets
            .get(&cand.asset_id)
            .and_then(|a| a.game_profile.as_ref())
            .map(|g| g.hud_protection_zones())
            .unwrap_or_else(|| HudProtectionConfig::default().preset_zones);

        let mut effects = Vec::new();
        if spec.auto_impact_fx {
            let energy_gain = (0.65 + slot.intensity * 0.65).clamp(0.6, 1.35);
            let marker_kind = if slot.phrase == SongSectionKind::Drop {
                BeatKind::Drop
            } else {
                BeatKind::Kick
            };
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::DampedCameraShake {
                    amplitude_px: 16.0 * energy_gain,
                    frequency_hz: 15.5,
                    damping: 8.2,
                    rotation_deg: 1.6 * energy_gain,
                    mirror_edges: true,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "amplitude_px".to_string(),
                    marker_kind,
                    gain: energy_gain,
                    decay_ms: 210,
                }),
            });
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::PunchZoom {
                    scale: 1.14 + 0.08 * slot.intensity,
                    anchor_x: if cand.focus_uv[0].is_finite() {
                        cand.focus_uv[0].clamp(0.0, 1.0)
                    } else {
                        0.5
                    },
                    anchor_y: if cand.focus_uv[1].is_finite() {
                        cand.focus_uv[1].clamp(0.0, 1.0)
                    } else {
                        0.5
                    },
                    attack_ms: 30,
                    release_ms: 170,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "scale".to_string(),
                    marker_kind,
                    gain: energy_gain,
                    decay_ms: 190,
                }),
            });
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::DualKawaseGlow {
                    threshold: 0.72,
                    intensity: 0.55 * energy_gain,
                    radius: 2.4,
                    iterations: 2,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "intensity".to_string(),
                    marker_kind,
                    gain: energy_gain,
                    decay_ms: 220,
                }),
            });
            if slot.phrase == SongSectionKind::Drop {
                effects.push(EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::KillFlashPulse {
                        exposure_ev: 0.85,
                        contrast: 1.12,
                        desaturate: 0.0,
                        attack_ms: 20,
                        release_ms: 140,
                    },
                    beat_binding: Some(BeatBinding {
                        target_param: "exposure_ev".to_string(),
                        marker_kind: BeatKind::Drop,
                        gain: 1.0,
                        decay_ms: 160,
                    }),
                });
                effects.push(EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::RadialRgbSplit {
                        amount_px: 10.0,
                        angle_deg: 0.0,
                        falloff: 1.8,
                    },
                    beat_binding: Some(BeatBinding {
                        target_param: "amount_px".to_string(),
                        marker_kind: BeatKind::Drop,
                        gain: 1.0,
                        decay_ms: 180,
                    }),
                });
            }
            if spec.auto_depth_scan && slot.phrase == SongSectionKind::Drop {
                effects.push(EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DepthSegmentationFx {
                        depth: DepthFxConfig {
                            enabled: true,
                            scan_wave_enabled: true,
                            ..DepthFxConfig::default()
                        },
                        foreground_glow: ForegroundGlowConfig::default(),
                    },
                    beat_binding: Some(BeatBinding {
                        target_param: "scan_wave_intensity".to_string(),
                        marker_kind: BeatKind::Drop,
                        gain: 1.0,
                        decay_ms: 420,
                    }),
                });
            }
        }

        let clip_id = format!("ai-clip-{}-{}", slot_idx + 1, new_entity_id());
        let asset_name = project
            .assets
            .get(&cand.asset_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| format!("Frag {}", slot_idx + 1));

        let clip = Clip {
            adjust: Default::default(),
            id: clip_id.clone(),
            asset_id: Some(cand.asset_id.clone()),
            name: format!("{} [{}]", asset_name, slot_idx + 1),
            timeline_start_us: slot.start_us,
            duration_us: clip_dur,
            source_in_us: solved.source_in_us,
            velocity: solved.velocity,
            motion_blur: MotionBlurConfig {
                couple_to_speed: false,
                enabled: true,
                shutter_angle: 260.0,
                blur_amount: 1.1,
                samples: 16,
                sensitivity: 0.78,
                vector_source: MotionVectorSource::WgslOpticalFlow,
                hud_protection: HudProtectionConfig {
                    enabled: true,
                    static_threshold: 0.015,
                    preset_zones: hud_zones,
                },
            },
            effects,
            volume_db: -2.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: solved.anchors,
            beat_pins: solved.pins,
            connected_to_beat_id: slot.beat_id.clone(),
        };

        ops.push(ProjectOp::UpsertClip {
            track_id: video_track.id.clone(),
            clip,
        });

        let ring_ids = runner_rings
            .get(slot_idx)
            .map(|r| r.iter().map(|&idx| pool[idx].id.clone()).collect())
            .unwrap_or_else(|| vec![cand.id.clone()]);
        variant_rings.push(SlotVariantRing {
            clip_id,
            slot_index: slot_idx,
            active_variant: 0,
            candidate_ids: ring_ids,
        });
    }

    if spec.insert_pre_drop_muffle {
        let curves = build_pre_drop_muffle_curves(
            &project.audio_sync.sections,
            project.audio_sync.bpm,
            spec.muffle_cutoff_hz,
        );
        for curve in curves {
            ops.push(ProjectOp::UpsertAudioFilterCurve { curve });
        }
    }

    let clip_count = assigned.len();
    let summary = format!(
        "AI 러프컷 완료: {}개 킬 클립 비트 핀 고정 (최대 오차 {:.2}us)",
        clip_count, max_pin_error
    );
    RoughCutPlan {
        operations: ops,
        clip_count,
        variant_rings,
        max_pin_error_us: max_pin_error,
        summary,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillGapKind {
    Burst,
    Continuous,
    DeadTimeSplit,
}

#[derive(Debug, Clone)]
pub struct KillTake {
    pub asset_id: EntityId,
    pub kills: Vec<HighlightCandidate>,
    pub gap_kinds: Vec<KillGapKind>,
    pub whip_entry: bool,
    pub whip_exit: bool,
    pub after_dead_time_split: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementRole {
    KillTake,
    FootageIntroBuildup,
    FootageBridge,
    FootageInterleave,
}

#[derive(Debug, Clone)]
pub struct ChoreographyPlacement {
    pub clip_id: EntityId,
    pub asset_id: EntityId,
    pub role: PlacementRole,
    pub phrase: SongSectionKind,
    pub start_us: TimeUs,
    pub end_us: TimeUs,
    pub whip_entry: bool,
    pub whip_exit: bool,
    pub kill_count: usize,
    pub has_burst: bool,
    pub has_continuous_multi: bool,
    pub has_weapon_bounce: bool,
}

#[derive(Debug, Clone)]
pub struct ChoreographyPlan {
    pub rough_cut: RoughCutPlan,
    pub placements: Vec<ChoreographyPlacement>,
    pub kill_clip_count: usize,
    pub footage_clip_count: usize,
    pub whip_match_cut_count: usize,
    pub burst_group_count: usize,
    pub continuous_take_count: usize,
    pub dead_time_split_count: usize,
    pub used_virtual_beats: bool,
}

pub fn classify_kill_gap(delta_k_us: TimeUs) -> KillGapKind {
    if delta_k_us < BURST_GAP_MAX_US {
        KillGapKind::Burst
    } else if delta_k_us <= CONTINUOUS_GAP_MAX_US {
        KillGapKind::Continuous
    } else {
        KillGapKind::DeadTimeSplit
    }
}

pub fn partition_kill_takes(asset_id: &EntityId, kills: &[HighlightCandidate]) -> Vec<KillTake> {
    if kills.is_empty() {
        return Vec::new();
    }
    let mut sorted = kills.to_vec();
    sorted.sort_by_key(|k| k.shot_impact_us);

    let mut takes: Vec<KillTake> = Vec::new();
    let mut cur_kills = vec![sorted[0].clone()];
    let mut cur_gaps: Vec<KillGapKind> = Vec::new();
    let mut after_split = false;

    for pair in sorted.windows(2) {
        let delta = pair[1]
            .shot_impact_us
            .saturating_sub(pair[0].shot_impact_us);
        match classify_kill_gap(delta) {
            KillGapKind::DeadTimeSplit => {
                takes.push(KillTake {
                    asset_id: asset_id.clone(),
                    kills: std::mem::take(&mut cur_kills),
                    gap_kinds: std::mem::take(&mut cur_gaps),
                    whip_entry: after_split,
                    whip_exit: true,
                    after_dead_time_split: after_split,
                });
                cur_kills.push(pair[1].clone());
                after_split = true;
            }
            kind => {
                cur_gaps.push(kind);
                cur_kills.push(pair[1].clone());
            }
        }
    }
    if !cur_kills.is_empty() {
        takes.push(KillTake {
            asset_id: asset_id.clone(),
            kills: cur_kills,
            gap_kinds: cur_gaps,
            whip_entry: after_split,
            whip_exit: false,
            after_dead_time_split: after_split,
        });
    }
    takes
}

pub fn build_virtual_beat_track(
    profile: Option<&GameProfile>,
    total_duration_us: TimeUs,
) -> AudioBeatTrack {
    let bpm = profile.map_or(134.0, GameProfile::default_virtual_bpm);
    let beat_us = ((60.0 / f64::from(bpm)) * 1_000_000.0).round() as TimeUs;
    let total_us = total_duration_us.max(beat_us * 24);
    let mut markers = Vec::new();
    let mut t = beat_us;
    let mut idx = 0usize;
    while t < total_us && markers.len() < 4_096 {
        let kind = if idx == 8 || (idx > 8 && (idx - 8).is_multiple_of(12)) {
            BeatKind::Drop
        } else if idx.is_multiple_of(4) {
            BeatKind::Downbeat
        } else {
            BeatKind::Kick
        };
        let energy = match kind {
            BeatKind::Drop => 0.96,
            BeatKind::Downbeat => 0.78,
            _ => 0.62,
        };
        markers.push(BeatMarker {
            id: format!("vbeat-{}", idx + 1),
            time_us: t,
            kind,
            energy,
            source: BeatSource::AutoFft,
        });
        t = t.saturating_add(beat_us);
        idx += 1;
    }

    let intro_end = (beat_us * 4).min(total_us);
    let build_end = (beat_us * 8).min(total_us);
    let drop1_end = (beat_us * 16).min(total_us);
    let bridge_end = (beat_us * 20).min(total_us);
    let mut sections = vec![SongSection {
        id: "vsec-intro".to_string(),
        range_us: TimeRangeUs::new(0, intro_end),
        kind: SongSectionKind::Intro,
        energy: 0.30,
        bar_count: 1,
    }];
    if build_end > intro_end {
        sections.push(SongSection {
            id: "vsec-build".to_string(),
            range_us: TimeRangeUs::new(intro_end, build_end),
            kind: SongSectionKind::PreDropBuild,
            energy: 0.58,
            bar_count: 1,
        });
    }
    if drop1_end > build_end {
        sections.push(SongSection {
            id: "vsec-drop1".to_string(),
            range_us: TimeRangeUs::new(build_end, drop1_end),
            kind: SongSectionKind::Drop,
            energy: 0.96,
            bar_count: 2,
        });
    }
    if bridge_end > drop1_end {
        sections.push(SongSection {
            id: "vsec-bridge".to_string(),
            range_us: TimeRangeUs::new(drop1_end, bridge_end),
            kind: SongSectionKind::Bridge,
            energy: 0.42,
            bar_count: 1,
        });
    }
    if total_us > bridge_end {
        sections.push(SongSection {
            id: "vsec-drop2".to_string(),
            range_us: TimeRangeUs::new(bridge_end, total_us),
            kind: SongSectionKind::Drop,
            energy: 0.94,
            bar_count: ((total_us - bridge_end) / (beat_us * 4).max(1)).max(1) as u32,
        });
    }

    AudioBeatTrack {
        bgm_asset_id: None,
        offset_us: 0,
        bpm,
        markers,
        volume_db: 0.0,
        muted: false,
        sections,
        filter_curves: Vec::new(),
        sync: Default::default(),
        ..AudioBeatTrack::default()
    }
}

pub fn select_continuous_beat_span(delta_k_us: TimeUs, beat_period_us: TimeUs) -> (TimeUs, f64) {
    let bp = beat_period_us.max(200_000);
    let dk = delta_k_us.max(100_000) as f64;
    let mut best_span = bp;
    let mut best_mean = dk / bp as f64;
    let mut best_err = f64::INFINITY;
    for beats in 1u64..=8 {
        let span = bp.saturating_mul(beats);
        let mean = dk / span as f64;
        let in_band = (0.65..=2.20).contains(&mean);
        let err = if in_band {
            (mean - 1.15).abs()
        } else {
            10.0 + (mean - 1.15).abs()
        };
        if err < best_err {
            best_err = err;
            best_span = span;
            best_mean = mean;
        }
    }
    (best_span, best_mean)
}

fn asset_effective_role(asset: &vel_schema::MediaAsset, min_confidence: f32) -> ClipRole {
    match asset.clip_role {
        ClipRole::KillClip => ClipRole::KillClip,
        ClipRole::FootageClip => ClipRole::FootageClip,
        ClipRole::Auto => {
            let has_kill = asset
                .highlights
                .iter()
                .any(|h| h.accepted && h.confidence >= min_confidence);
            if has_kill {
                ClipRole::KillClip
            } else {
                ClipRole::FootageClip
            }
        }
    }
}

fn fallback_footage_segments(asset: &vel_schema::MediaAsset) -> Vec<FootageSegment> {
    if !asset.footage_segments.is_empty() {
        return asset.footage_segments.clone();
    }
    let dur = asset.duration_us;
    if dur < 1_000_000 {
        return Vec::new();
    }
    let seg_len = dur.min(1_800_000);
    let count = (dur / seg_len).clamp(1, 3);
    (0..count)
        .map(|k| {
            let start = k * seg_len;
            let end = (start + seg_len).min(dur);
            FootageSegment {
                id: format!("ftg-auto-{}-{}", asset.id, k),
                asset_id: asset.id.clone(),
                range_us: TimeRangeUs::new(start, end),
                flow_coherence: 0.72,
                mean_flow_mag: 3.5,
                score: 0.70,
                entry_flow_xy: [2.0, 0.0],
                exit_flow_xy: [2.0, 0.0],
            }
        })
        .collect()
}

pub fn select_optimal_bgm_window(
    audio_sync: &AudioBeatTrack,
    bgm_duration_us: TimeUs,
    target_duration_us: TimeUs,
) -> TimeUs {
    if bgm_duration_us <= target_duration_us.saturating_add(1_000_000)
        || target_duration_us < 1_000_000
    {
        return 0;
    }
    let bpm = if audio_sync.bpm.is_finite() && (40.0..=300.0).contains(&audio_sync.bpm) {
        audio_sync.bpm
    } else {
        132.0
    };
    let beat_us = ((60.0 / f64::from(bpm)) * 1_000_000.0).round() as TimeUs;
    let bar_us = (beat_us * 4).max(1_000_000);
    let max_start = bgm_duration_us.saturating_sub(target_duration_us);

    let mut candidates: Vec<TimeUs> = Vec::new();
    candidates.push(0);
    for sec in &audio_sync.sections {
        if sec.range_us.start_us <= max_start {
            candidates.push(sec.range_us.start_us);
        }
        if matches!(sec.kind, SongSectionKind::Drop) {
            let pre_build = sec
                .range_us
                .start_us
                .saturating_sub((target_duration_us / 3).min(bar_us * 2));
            let snapped = audio_sync
                .markers
                .iter()
                .filter(|m| matches!(m.kind, BeatKind::Downbeat | BeatKind::Kick | BeatKind::Drop))
                .min_by_key(|m| m.time_us.abs_diff(pre_build))
                .map_or(pre_build, |m| m.time_us);
            if snapped <= max_start {
                candidates.push(snapped);
            }
        }
    }
    const MAX_GRID_CANDIDATES: u64 = 512;
    let step_us = bar_us.max(max_start.div_ceil(MAX_GRID_CANDIDATES)).max(1);
    let mut t = 0u64;
    for _ in 0..=MAX_GRID_CANDIDATES {
        if t > max_start {
            break;
        }
        let snapped = audio_sync
            .markers
            .iter()
            .filter(|m| matches!(m.kind, BeatKind::Downbeat | BeatKind::Kick | BeatKind::Drop))
            .min_by_key(|m| m.time_us.abs_diff(t))
            .filter(|m| m.time_us.abs_diff(t) <= beat_us / 2)
            .map_or(t, |m| m.time_us);
        if snapped <= max_start {
            candidates.push(snapped);
        }
        let Some(next) = t.checked_add(step_us) else {
            break;
        };
        t = next;
    }
    candidates.sort_unstable();
    candidates.dedup();

    let mut best_start = 0u64;
    let mut best_score = f64::NEG_INFINITY;
    for &start in &candidates {
        let end = start.saturating_add(target_duration_us);
        let mut score = 0.0f64;
        let mut has_buildup_before_drop = false;
        let mut drop_time: Option<TimeUs> = None;

        for sec in &audio_sync.sections {
            let ov_start = sec.range_us.start_us.max(start);
            let ov_end = sec.range_us.end_us.min(end);
            if ov_end <= ov_start {
                continue;
            }
            let frac = (ov_end - ov_start) as f64 / target_duration_us.max(1) as f64;
            let sec_energy = if sec.energy.is_finite() {
                sec.energy.clamp(0.0, 2.0)
            } else {
                0.5
            };
            match sec.kind {
                SongSectionKind::Drop => {
                    score += frac * (2.6 + f64::from(sec_energy));
                    if drop_time.is_none() {
                        drop_time = Some(sec.range_us.start_us);
                    }
                    let rel = sec.range_us.start_us.saturating_sub(start) as f64
                        / target_duration_us.max(1) as f64;
                    if (0.12..=0.55).contains(&rel) {
                        score += 1.8;
                    }
                }
                SongSectionKind::PreDropBuild | SongSectionKind::PreDropSilence => {
                    score += frac * 1.4;
                    if drop_time.is_none() {
                        has_buildup_before_drop = true;
                    }
                }
                SongSectionKind::Verse => score += frac * 0.5,
                SongSectionKind::Bridge => score += frac * 0.35,
                SongSectionKind::Intro | SongSectionKind::Outro => score += frac * 0.15,
            }
        }
        if has_buildup_before_drop && drop_time.is_some() {
            score += 1.6;
        }
        for m in &audio_sync.markers {
            if m.time_us < start || m.time_us > end {
                continue;
            }
            let w = match m.kind {
                BeatKind::Drop => 2.5,
                BeatKind::Downbeat => 0.9,
                BeatKind::Kick => 0.65,
                BeatKind::Snare => 0.4,
                _ => 0.25,
            };
            let energy = if m.energy.is_finite() {
                m.energy.clamp(0.1, 1.0)
            } else {
                0.5
            };
            score += w * f64::from(energy) * 0.15;
        }
        if score > best_score {
            best_score = score;
            best_start = start;
        }
    }
    best_start
}

fn slice_audio_track_window(
    source: &AudioBeatTrack,
    trim_start_us: TimeUs,
    window_dur_us: TimeUs,
    raw_bgm_dur_us: TimeUs,
    fade_in_ms: u32,
    fade_out_ms: u32,
    sfx_punch_gain: f32,
) -> AudioBeatTrack {
    let trim_end_us = trim_start_us
        .saturating_add(window_dur_us)
        .min(raw_bgm_dur_us);
    let active_dur = trim_end_us.saturating_sub(trim_start_us);
    let markers: Vec<BeatMarker> = source
        .markers
        .iter()
        .filter(|m| m.time_us >= trim_start_us && m.time_us <= trim_end_us)
        .map(|m| BeatMarker {
            id: m.id.clone(),
            time_us: m.time_us - trim_start_us,
            kind: m.kind,
            energy: m.energy,
            source: m.source,
        })
        .collect();
    let sections: Vec<SongSection> = source
        .sections
        .iter()
        .filter_map(|s| {
            let s0 = s.range_us.start_us.max(trim_start_us);
            let s1 = s.range_us.end_us.min(trim_end_us);
            (s1 > s0).then(|| SongSection {
                id: s.id.clone(),
                range_us: TimeRangeUs::new(
                    s0 - trim_start_us,
                    (s1 - trim_start_us).min(active_dur),
                ),
                kind: s.kind,
                energy: s.energy,
                bar_count: s.bar_count,
            })
        })
        .collect();
    AudioBeatTrack {
        bgm_asset_id: source.bgm_asset_id.clone(),
        offset_us: 0,
        bpm: source.bpm,
        markers,
        volume_db: source.volume_db,
        muted: source.muted,
        sections,
        filter_curves: Vec::new(),
        sync: source.sync.clone(),
        trim_start_us,
        trim_end_us: Some(trim_end_us),
        fade_in_ms,
        fade_out_ms,
        sfx_punch_gain: if sfx_punch_gain.is_finite() {
            sfx_punch_gain.clamp(0.0, 1.5)
        } else {
            0.75
        },
        uses_track_clips: false,
    }
}

pub fn assemble_auto_twixtor_choreography(
    project: &ProjectSchema,
    spec: &AiRoughCutSpec,
) -> ChoreographyPlan {
    let asset_filter: Vec<&EntityId> = if spec.video_asset_ids.is_empty() {
        project
            .assets
            .values()
            .filter(|a| a.kind == vel_schema::MediaKind::Video)
            .map(|a| &a.id)
            .collect()
    } else {
        spec.video_asset_ids.iter().collect()
    };

    let inferred_profile = spec.game_profile.clone().or_else(|| {
        asset_filter
            .iter()
            .filter_map(|id| project.assets.get(*id)?.game_profile.clone())
            .next()
    });

    let min_confidence = if spec.min_confidence.is_finite() {
        spec.min_confidence.clamp(0.0, 1.0)
    } else {
        0.45
    };
    let mut kill_takes: Vec<KillTake> = Vec::new();
    let mut footage_pool: Vec<FootageSegment> = Vec::new();
    for id in &asset_filter {
        let Some(asset) = project.assets.get(*id) else {
            continue;
        };
        match asset_effective_role(asset, min_confidence) {
            ClipRole::KillClip => {
                let mut accepted: Vec<HighlightCandidate> = asset
                    .highlights
                    .iter()
                    .filter(|h| h.accepted && h.confidence >= min_confidence)
                    .cloned()
                    .collect();
                if accepted.is_empty() && asset.duration_us >= 1_000_000 {
                    let mid = asset.duration_us / 2;
                    accepted.push(HighlightCandidate {
                        id: format!("auto-kill-{}", asset.id),
                        asset_id: asset.id.clone(),
                        source_time_us: mid,
                        flick_start_us: mid.saturating_sub(240_000),
                        shot_impact_us: mid,
                        kill_confirm_us: (mid + 55_000).min(asset.duration_us),
                        window_us: TimeRangeUs::new(
                            mid.saturating_sub(1_400_000),
                            (mid + 900_000).min(asset.duration_us),
                        ),
                        kind: HighlightEventKind::Kill,
                        weapon: WeaponClass::OneTapRifle,
                        confidence: 0.75,
                        excitement: 0.75,
                        flick_velocity_score: 0.5,
                        audio_transient_score: 0.5,
                        entry_flow_xy: [0.0, 0.0],
                        exit_flow_xy: [0.0, 0.0],
                        focus_uv: [0.5, 0.5],
                        source: HighlightSource::MultiModalAi,
                        accepted: true,
                        weapon_bounce_us: None,
                    });
                }
                kill_takes.extend(partition_kill_takes(&asset.id, &accepted));
            }
            ClipRole::FootageClip | ClipRole::Auto => {
                footage_pool.extend(fallback_footage_segments(asset));
            }
        }
    }
    footage_pool.sort_by(|a, b| b.score.total_cmp(&a.score));

    let used_virtual_beats =
        project.audio_sync.bgm_asset_id.is_none() && project.audio_sync.markers.is_empty();
    let raw_bgm_dur_us = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id))
        .map(|a| a.duration_us)
        .unwrap_or(0);
    let base_bpm =
        if project.audio_sync.bpm.is_finite() && (40.0..=300.0).contains(&project.audio_sync.bpm) {
            project.audio_sync.bpm
        } else {
            inferred_profile
                .as_ref()
                .map_or(134.0, GameProfile::default_virtual_bpm)
        };
    let est_beat_us = ((60.0 / f64::from(base_bpm)) * 1_000_000.0).round() as TimeUs;
    let est_kill_dur: TimeUs = kill_takes
        .iter()
        .map(|t| {
            (t.kills.len() as TimeUs * est_beat_us * 2 + est_beat_us * 2)
                .clamp(1_600_000, 5_000_000)
        })
        .sum();
    let est_ftg_dur: TimeUs = (footage_pool.len().min(kill_takes.len().max(2)) as TimeUs)
        * (est_beat_us * 2).clamp(1_200_000, 2_200_000);
    let est_dur_us = est_kill_dur.saturating_add(est_ftg_dur).max(4_000_000);

    let bgm_trim_start_us = if !used_virtual_beats
        && spec.auto_trim_bgm
        && raw_bgm_dur_us > est_dur_us.saturating_add(2_000_000)
    {
        select_optimal_bgm_window(&project.audio_sync, raw_bgm_dur_us, est_dur_us)
    } else {
        0
    };

    let audio_track = if used_virtual_beats {
        build_virtual_beat_track(inferred_profile.as_ref(), est_dur_us)
    } else if bgm_trim_start_us > 0 {
        slice_audio_track_window(
            &project.audio_sync,
            bgm_trim_start_us,
            raw_bgm_dur_us.saturating_sub(bgm_trim_start_us),
            raw_bgm_dur_us,
            200,
            800,
            spec.sfx_punch_gain,
        )
    } else {
        project.audio_sync.clone()
    };

    let bpm = if audio_track.bpm.is_finite() && (40.0..=300.0).contains(&audio_track.bpm) {
        audio_track.bpm
    } else {
        inferred_profile
            .as_ref()
            .map_or(134.0, GameProfile::default_virtual_bpm)
    };
    let beat_us = ((60.0 / f64::from(bpm)) * 1_000_000.0).round() as TimeUs;

    let Some(video_track) = project
        .tracks
        .iter()
        .rfind(|t| t.kind == TrackKind::Video && !t.locked)
    else {
        return ChoreographyPlan {
            rough_cut: RoughCutPlan {
                operations: Vec::new(),
                clip_count: 0,
                variant_rings: Vec::new(),
                max_pin_error_us: 0.0,
                summary: "잠기지 않은 비디오 트랙이 없어 Auto-Twixtor 조립을 실행할 수 없습니다."
                    .to_string(),
            },
            placements: Vec::new(),
            kill_clip_count: 0,
            footage_clip_count: 0,
            whip_match_cut_count: 0,
            burst_group_count: 0,
            continuous_take_count: 0,
            dead_time_split_count: 0,
            used_virtual_beats,
        };
    };

    let sanitize_unit = |v: f32, default: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            default
        }
    };
    let depth = f64::from(sanitize_unit(spec.twixtor_depth, 0.65));
    let whip = f64::from(sanitize_unit(spec.whip_snap, 0.65));
    let mix = sanitize_unit(spec.footage_mix, 0.55);
    let impact_intensity = sanitize_unit(spec.impact_intensity, 0.60);
    let base_v_min = 0.14 - 0.07 * depth;
    let v_min = inferred_profile.as_ref().map_or(base_v_min, |g| {
        (0.5 * base_v_min + 0.5 * g.default_twixtor_v_min()).clamp(0.07, 0.18)
    });
    let whip_speed = 3.2 + 0.8 * whip;
    let flow_entry_speed = 3.0 + 0.8 * whip;
    let flow_entry_frac = 0.20 - 0.05 * whip;
    let flow_glide_speed = 0.22 - 0.08 * depth;

    let mut ops: Vec<ProjectOp> = Vec::new();
    push_remove_video_clips_with_linked_audio(project, video_track, &mut ops);

    let mut placements: Vec<ChoreographyPlacement> = Vec::new();
    let mut footage_cursor = 0usize;
    let mut kill_cursor = 0usize;
    let mut cursor_us: TimeUs = spec.work_range_us.map_or(0, |r| r.start_us);
    let mut max_pin_error = 0.0f64;
    let mut kill_clip_count = 0usize;
    let mut footage_clip_count = 0usize;
    let mut whip_match_cut_count = 0usize;
    let mut burst_group_count = 0usize;
    let mut continuous_take_count = 0usize;
    let mut dead_time_split_count = 0usize;
    let mut kills_since_interleave = 0usize;
    let interleave_stride = if mix >= 0.7 {
        2usize
    } else if mix >= 0.3 {
        3usize
    } else {
        usize::MAX
    };

    let nearest_beat = |target_us: TimeUs| -> (TimeUs, Option<EntityId>) {
        audio_track
            .markers
            .iter()
            .min_by_key(|m| m.time_us.abs_diff(target_us))
            .filter(|m| m.time_us.abs_diff(target_us) <= beat_us / 2)
            .map_or((target_us, None), |m| (m.time_us, Some(m.id.clone())))
    };

    let push_footage = |seg: &FootageSegment,
                        start_us: TimeUs,
                        dur_us: TimeUs,
                        phrase: SongSectionKind,
                        role: PlacementRole,
                        exit_whip: Option<f64>,
                        ops: &mut Vec<ProjectOp>,
                        placements: &mut Vec<ChoreographyPlacement>,
                        footage_clip_count: &mut usize| {
        let solved = solve_flow_pulse_footage(
            dur_us,
            seg.range_us,
            &FlowPulseConfig {
                entry_fraction: flow_entry_frac,
                entry_speed: flow_entry_speed,
                glide_speed: flow_glide_speed,
                exit_whip_speed: exit_whip,
                engine: VelocityEngine::RifeV4,
            },
        );
        let clip_id = format!("ftg-clip-{}-{}", placements.len() + 1, new_entity_id());
        let asset_name = project
            .assets
            .get(&seg.asset_id)
            .map_or_else(|| "Footage".to_string(), |a| a.name.clone());
        let hud_zones = project
            .assets
            .get(&seg.asset_id)
            .and_then(|a| a.game_profile.as_ref())
            .or(inferred_profile.as_ref())
            .map(GameProfile::hud_protection_zones)
            .unwrap_or_else(|| HudProtectionConfig::default().preset_zones);
        let clip = Clip {
            adjust: vel_schema::ClipAdjustments {
                impact_intensity: impact_intensity * 0.65,
                whip_entry: true,
                whip_exit: exit_whip.is_some(),
                ..Default::default()
            },
            id: clip_id.clone(),
            asset_id: Some(seg.asset_id.clone()),
            name: format!("{} [Flow]", asset_name),
            timeline_start_us: start_us,
            duration_us: dur_us,
            source_in_us: solved.source_in_us,
            velocity: solved.velocity,
            motion_blur: MotionBlurConfig {
                couple_to_speed: true,
                enabled: true,
                shutter_angle: 220.0,
                blur_amount: 1.0,
                samples: 16,
                sensitivity: 0.72,
                vector_source: MotionVectorSource::RifeFlow,
                hud_protection: HudProtectionConfig {
                    enabled: true,
                    static_threshold: 0.015,
                    preset_zones: hud_zones,
                },
            },
            effects: Vec::new(),
            volume_db: -6.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: solved.anchors,
            beat_pins: solved.pins,
            connected_to_beat_id: None,
        };
        ops.push(ProjectOp::UpsertClip {
            track_id: video_track.id.clone(),
            clip,
        });
        placements.push(ChoreographyPlacement {
            clip_id,
            asset_id: seg.asset_id.clone(),
            role,
            phrase,
            start_us,
            end_us: start_us.saturating_add(dur_us),
            whip_entry: true,
            whip_exit: exit_whip.is_some(),
            kill_count: 0,
            has_burst: false,
            has_continuous_multi: false,
            has_weapon_bounce: false,
        });
        *footage_clip_count += 1;
    };

    let intro_sections: Vec<&SongSection> = audio_track
        .sections
        .iter()
        .filter(|s| {
            matches!(
                s.kind,
                SongSectionKind::Intro | SongSectionKind::PreDropBuild
            )
        })
        .collect();
    for sec in intro_sections {
        if footage_cursor >= footage_pool.len() {
            break;
        }
        let seg = &footage_pool[footage_cursor];
        footage_cursor += 1;
        let sec_start = sec.range_us.start_us.max(cursor_us);
        let dur_us = sec
            .range_us
            .end_us
            .saturating_sub(sec_start)
            .clamp(beat_us * 2, beat_us * 4);
        let exit_whip = (sec.kind == SongSectionKind::PreDropBuild).then_some(whip_speed);
        push_footage(
            seg,
            sec_start,
            dur_us,
            sec.kind,
            PlacementRole::FootageIntroBuildup,
            exit_whip,
            &mut ops,
            &mut placements,
            &mut footage_clip_count,
        );
        cursor_us = sec_start.saturating_add(dur_us);
    }

    let mut placed_bridge = false;
    while kill_cursor < kill_takes.len() {
        let cur_phrase =
            section_at(&audio_track.sections, cursor_us).map_or(SongSectionKind::Drop, |s| s.kind);
        if cur_phrase == SongSectionKind::Bridge
            && !placed_bridge
            && footage_cursor < footage_pool.len()
        {
            let seg = &footage_pool[footage_cursor];
            footage_cursor += 1;
            let dur_us = beat_us * 4;
            push_footage(
                seg,
                cursor_us,
                dur_us,
                SongSectionKind::Bridge,
                PlacementRole::FootageBridge,
                Some(whip_speed),
                &mut ops,
                &mut placements,
                &mut footage_clip_count,
            );
            cursor_us = cursor_us.saturating_add(dur_us);
            placed_bridge = true;
            kills_since_interleave = 0;
            continue;
        }

        let take = &kill_takes[kill_cursor];
        let should_interleave = footage_cursor < footage_pool.len()
            && mix > 0.0
            && ((take.after_dead_time_split && mix >= 0.25)
                || kills_since_interleave >= interleave_stride);
        if should_interleave {
            let seg = &footage_pool[footage_cursor];
            footage_cursor += 1;
            let dur_us = (beat_us * 2).clamp(1_000_000, 2_400_000);
            push_footage(
                seg,
                cursor_us,
                dur_us,
                cur_phrase,
                PlacementRole::FootageInterleave,
                Some(whip_speed),
                &mut ops,
                &mut placements,
                &mut footage_clip_count,
            );
            cursor_us = cursor_us.saturating_add(dur_us);
            kills_since_interleave = 0;
        }

        let has_burst = take.gap_kinds.contains(&KillGapKind::Burst);
        let has_continuous = take.gap_kinds.contains(&KillGapKind::Continuous);
        if has_burst {
            burst_group_count += 1;
        }
        if has_continuous {
            continuous_take_count += 1;
        }
        if take.after_dead_time_split {
            dead_time_split_count += 1;
        }
        if take.whip_exit {
            whip_match_cut_count += 1;
        }

        let lead_in_us = if take.kills[0].weapon_bounce_us.is_some() {
            (beat_us * 2).clamp(750_000, 1_400_000)
        } else if take.whip_entry {
            (beat_us).clamp(320_000, 650_000)
        } else {
            (beat_us * 2).clamp(550_000, 1_100_000)
        };
        let mut pin_targets = Vec::with_capacity(take.kills.len());
        let first_beat_target = cursor_us.saturating_add(lead_in_us);
        let (first_beat_us, first_beat_id) = nearest_beat(first_beat_target);
        let first_local = first_beat_us
            .saturating_sub(cursor_us)
            .clamp(220_000, lead_in_us.saturating_add(beat_us / 2));
        pin_targets.push(BeatPinTarget {
            beat_marker_id: first_beat_id,
            local_time_us: first_local,
            source_time_us: take.kills[0].shot_impact_us,
            role: AnchorRole::KillImpact,
            label: "Kill 1".to_string(),
        });

        let mut prev_local = first_local;
        for i in 1..take.kills.len() {
            let delta_k = take.kills[i]
                .shot_impact_us
                .saturating_sub(take.kills[i - 1].shot_impact_us);
            let step_out = match take.gap_kinds[i - 1] {
                KillGapKind::Burst => delta_k.max(80_000),
                KillGapKind::Continuous | KillGapKind::DeadTimeSplit => {
                    select_continuous_beat_span(delta_k, beat_us).0
                }
            };
            let abs_t = cursor_us
                .saturating_add(prev_local)
                .saturating_add(step_out);
            let (snapped_t, beat_id) = if take.gap_kinds[i - 1] == KillGapKind::Burst {
                (abs_t, None)
            } else {
                nearest_beat(abs_t)
            };
            let next_local = snapped_t
                .saturating_sub(cursor_us)
                .max(prev_local.saturating_add(60_000));
            pin_targets.push(BeatPinTarget {
                beat_marker_id: beat_id,
                local_time_us: next_local,
                source_time_us: take.kills[i].shot_impact_us,
                role: AnchorRole::KillImpact,
                label: format!("Kill {}", i + 1),
            });
            prev_local = next_local;
        }

        let tail_us = (beat_us * 2).clamp(650_000, 1_300_000);
        let clip_dur = prev_local + tail_us;
        let asset_dur = project
            .assets
            .get(&take.asset_id)
            .map_or(10_000_000, |a| a.duration_us);
        let wb_source = take.kills[0].weapon_bounce_us;

        let solved = solve_auto_twixtor_kill_take(
            clip_dur,
            asset_dur,
            &pin_targets,
            &AutoTwixtorKillConfig {
                v_min,
                v_max: 5.0,
                post_impact_offset_us: DEFAULT_POST_IMPACT_OFFSET_US,
                whip_entry_speed: take.whip_entry.then_some(whip_speed),
                whip_exit_speed: take.whip_exit.then_some(whip_speed),
                weapon_bounce_source_us: wb_source,
                engine: VelocityEngine::RifeV4,
            },
        );
        max_pin_error = max_pin_error.max(solved.max_pin_error_us);

        let hud_zones = project
            .assets
            .get(&take.asset_id)
            .and_then(|a| a.game_profile.as_ref())
            .or(inferred_profile.as_ref())
            .map(GameProfile::hud_protection_zones)
            .unwrap_or_else(|| HudProtectionConfig::default().preset_zones);

        let mut effects = Vec::new();
        if spec.auto_impact_fx {
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::DampedCameraShake {
                    amplitude_px: 15.0,
                    frequency_hz: 22.0,
                    damping: 9.5,
                    rotation_deg: 1.4,
                    mirror_edges: true,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "amplitude_px".to_string(),
                    marker_kind: BeatKind::Drop,
                    gain: 1.0,
                    decay_ms: 200,
                }),
            });
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: true,
                params: EffectParams::PunchZoom {
                    scale: 1.14,
                    anchor_x: 0.5,
                    anchor_y: 0.5,
                    attack_ms: 25,
                    release_ms: 190,
                },
                beat_binding: Some(BeatBinding {
                    target_param: "scale".to_string(),
                    marker_kind: BeatKind::Drop,
                    gain: 0.14,
                    decay_ms: 190,
                }),
            });
        }

        let clip_id = format!("twix-kill-{}-{}", placements.len() + 1, new_entity_id());
        let asset_name = project
            .assets
            .get(&take.asset_id)
            .map_or_else(|| "Kill".to_string(), |a| a.name.clone());
        let clip = Clip {
            adjust: vel_schema::ClipAdjustments {
                impact_intensity,
                whip_entry: take.whip_entry,
                whip_exit: take.whip_exit,
                ..Default::default()
            },
            id: clip_id.clone(),
            asset_id: Some(take.asset_id.clone()),
            name: format!("{} [{}K]", asset_name, take.kills.len()),
            timeline_start_us: cursor_us,
            duration_us: clip_dur,
            source_in_us: solved.source_in_us,
            velocity: solved.velocity,
            motion_blur: MotionBlurConfig {
                couple_to_speed: true,
                enabled: true,
                shutter_angle: 260.0,
                blur_amount: 1.15,
                samples: 32,
                sensitivity: 0.78,
                vector_source: MotionVectorSource::RifeFlow,
                hud_protection: HudProtectionConfig {
                    enabled: true,
                    static_threshold: 0.015,
                    preset_zones: hud_zones,
                },
            },
            effects,
            volume_db: -2.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: solved.anchors,
            beat_pins: solved.pins,
            connected_to_beat_id: pin_targets[0].beat_marker_id.clone(),
        };
        ops.push(ProjectOp::UpsertClip {
            track_id: video_track.id.clone(),
            clip,
        });
        placements.push(ChoreographyPlacement {
            clip_id,
            asset_id: take.asset_id.clone(),
            role: PlacementRole::KillTake,
            phrase: cur_phrase,
            start_us: cursor_us,
            end_us: cursor_us.saturating_add(clip_dur),
            whip_entry: take.whip_entry,
            whip_exit: take.whip_exit,
            kill_count: take.kills.len(),
            has_burst,
            has_continuous_multi: has_continuous,
            has_weapon_bounce: wb_source.is_some(),
        });
        cursor_us = cursor_us.saturating_add(clip_dur);
        kill_clip_count += 1;
        kill_cursor += 1;
        kills_since_interleave += 1;
    }

    while footage_cursor < footage_pool.len() && kill_clip_count == 0 {
        let seg = &footage_pool[footage_cursor];
        footage_cursor += 1;
        let dur_us = (beat_us * 4).clamp(1_400_000, 2_800_000);
        push_footage(
            seg,
            cursor_us,
            dur_us,
            SongSectionKind::Intro,
            PlacementRole::FootageIntroBuildup,
            None,
            &mut ops,
            &mut placements,
            &mut footage_clip_count,
        );
        cursor_us = cursor_us.saturating_add(dur_us);
    }

    let mut final_audio_track = if !used_virtual_beats
        && project.audio_sync.bgm_asset_id.is_some()
        && raw_bgm_dur_us > 0
        && cursor_us > 0
    {
        if spec.auto_trim_bgm && raw_bgm_dur_us > cursor_us.saturating_add(500_000) {
            let outro_snap = audio_track
                .markers
                .iter()
                .filter(|m| {
                    m.time_us >= cursor_us && m.time_us <= cursor_us.saturating_add(beat_us / 2)
                })
                .map(|m| m.time_us)
                .min()
                .unwrap_or(cursor_us);
            Some(slice_audio_track_window(
                &project.audio_sync,
                bgm_trim_start_us,
                outro_snap,
                raw_bgm_dur_us,
                200,
                800,
                spec.sfx_punch_gain,
            ))
        } else {
            let mut updated = project.audio_sync.clone();
            updated.sfx_punch_gain = if spec.sfx_punch_gain.is_finite() {
                spec.sfx_punch_gain.clamp(0.0, 1.5)
            } else {
                0.75
            };
            Some(updated)
        }
    } else {
        None
    };

    if spec.insert_pre_drop_muffle && !used_virtual_beats {
        let target_sections = final_audio_track
            .as_ref()
            .map_or(audio_track.sections.as_slice(), |t| t.sections.as_slice());
        let curves = build_pre_drop_muffle_curves(target_sections, bpm, spec.muffle_cutoff_hz);
        if let Some(track) = final_audio_track.as_mut() {
            track.filter_curves = curves;
        } else {
            for curve in curves {
                ops.push(ProjectOp::UpsertAudioFilterCurve { curve });
            }
        }
    }

    if let Some(audio_sync) = final_audio_track {
        if project.audio_sync.uses_track_clips && !audio_sync.uses_track_clips {
            for bgm_track in project
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Audio && !t.locked)
            {
                for clip in &bgm_track.clips {
                    if !clip.id.ends_with("-audio")
                        && clip.asset_id == project.audio_sync.bgm_asset_id
                    {
                        ops.push(ProjectOp::RemoveClip {
                            clip_id: clip.id.clone(),
                        });
                    }
                }
            }
        }
        ops.push(ProjectOp::SetAudioBeatTrack { audio_sync });
    }
    ops.push(ProjectOp::SetAutoTwixtorSpec { spec: spec.clone() });

    let total_clips = kill_clip_count + footage_clip_count;
    let summary = format!(
        "Auto-Twixtor 조립 완료: 킬 {}클립, 푸티지 {}클립, 휩 매치컷 {}회 (최대 핀 오차 {:.2}us)",
        kill_clip_count, footage_clip_count, whip_match_cut_count, max_pin_error
    );
    ChoreographyPlan {
        rough_cut: RoughCutPlan {
            operations: ops,
            clip_count: total_clips,
            variant_rings: Vec::new(),
            max_pin_error_us: max_pin_error,
            summary,
        },
        placements,
        kill_clip_count,
        footage_clip_count,
        whip_match_cut_count,
        burst_group_count,
        continuous_take_count,
        dead_time_split_count,
        used_virtual_beats,
    }
}

fn push_remove_video_clips_with_linked_audio(
    project: &ProjectSchema,
    video_track: &vel_schema::Track,
    ops: &mut Vec<ProjectOp>,
) {
    for existing in &video_track.clips {
        ops.push(ProjectOp::RemoveClip {
            clip_id: existing.id.clone(),
        });
        let linked_id = format!("{}-audio", existing.id);
        let has_linked = project
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio && !t.locked)
            .flat_map(|t| &t.clips)
            .any(|c| c.id == linked_id);
        if has_linked {
            ops.push(ProjectOp::RemoveClip { clip_id: linked_id });
        }
    }
}
