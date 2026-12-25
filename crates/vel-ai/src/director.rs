use vel_audio::build_pre_drop_muffle_curves;
use vel_schema::{
    AiRoughCutSpec, AnchorRole, AudioFilterCurve, AudioFilterKind, AudioFilterTarget, BeatBinding,
    BeatKind, BeatPinTarget, CopilotProposal, DepthFxConfig, DirectorBackendConfig, EffectNode,
    EffectParams, FilterKeyframe, ForegroundGlowConfig, GameProfile, ProjectOp, ProjectSchema,
    TrackKind, VelocityStyleTemplate, new_entity_id, solve_beat_pinned_velocity,
};

use crate::montage_assembler::assemble_ai_rough_cut;

pub fn compile_director_prompt_offline(
    prompt: &str,
    project: &ProjectSchema,
    selected_clip_ids: &[String],
) -> CopilotProposal {
    let lower = prompt.trim().to_lowercase();
    let mut ops: Vec<ProjectOp> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut affected = 0u32;

    if lower.contains("러프컷")
        || lower.contains("자동 몽타주")
        || lower.contains("auto rough")
        || lower.contains("auto montage")
        || lower.contains("auto cut")
    {
        let mut spec = AiRoughCutSpec::default();
        if lower.contains("whip") || lower.contains("freeze") {
            spec.style = VelocityStyleTemplate::PostKillFreezeWhip;
        } else if lower.contains("bounce") {
            spec.style = VelocityStyleTemplate::DoubleTapBounce;
        }
        if lower.contains("depth") || lower.contains("깊이") || lower.contains("스캔") {
            spec.auto_depth_scan = true;
        }
        let plan = assemble_ai_rough_cut(project, &spec);
        return CopilotProposal {
            id: new_entity_id(),
            prompt: prompt.to_string(),
            summary: plan.summary,
            affected_clips: plan.clip_count as u32,
            operations: plan.operations,
        };
    }

    let target_clips: Vec<&vel_schema::Clip> = project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Video && !t.locked)
        .flat_map(|t| t.clips.iter())
        .filter(|c| selected_clip_ids.is_empty() || selected_clip_ids.iter().any(|id| id == &c.id))
        .collect();

    if lower.contains("muffle")
        || lower.contains("머플")
        || lower.contains("먹먹")
        || lower.contains("수중")
        || lower.contains("lowpass")
        || lower.contains("lpf")
    {
        let cutoff = extract_number_near(&lower, &["hz", "헤르츠"])
            .unwrap_or(260.0)
            .clamp(140.0, 900.0);
        let curves = if !project.audio_sync.sections.is_empty() {
            build_pre_drop_muffle_curves(
                &project.audio_sync.sections,
                project.audio_sync.bpm,
                cutoff,
            )
        } else {
            let drop_t = project
                .audio_sync
                .markers
                .iter()
                .find(|m| m.kind == BeatKind::Drop)
                .map(|m| m.time_us)
                .unwrap_or(2_000_000);
            vec![AudioFilterCurve {
                id: "director-muffle-1".to_string(),
                name: "Pre-Drop Muffle".to_string(),
                enabled: true,
                kind: AudioFilterKind::LowPassSvf,
                target: AudioFilterTarget::BgmBus,
                keyframes: vec![
                    FilterKeyframe {
                        id: new_entity_id(),
                        time_us: drop_t.saturating_sub(1_200_000),
                        cutoff_hz: 20_000.0,
                        resonance_q: 0.72,
                        wet_mix: 0.0,
                        gain_db: 0.0,
                    },
                    FilterKeyframe {
                        id: new_entity_id(),
                        time_us: drop_t.saturating_sub(900_000),
                        cutoff_hz: cutoff,
                        resonance_q: 0.95,
                        wet_mix: 1.0,
                        gain_db: -1.5,
                    },
                    FilterKeyframe {
                        id: new_entity_id(),
                        time_us: drop_t.saturating_sub(45_000),
                        cutoff_hz: cutoff,
                        resonance_q: 1.0,
                        wet_mix: 1.0,
                        gain_db: -2.0,
                    },
                    FilterKeyframe {
                        id: new_entity_id(),
                        time_us: drop_t,
                        cutoff_hz: 20_000.0,
                        resonance_q: 0.72,
                        wet_mix: 0.0,
                        gain_db: 0.0,
                    },
                ],
            }]
        };
        let count = curves.len();
        for curve in curves {
            ops.push(ProjectOp::UpsertAudioFilterCurve { curve });
        }
        notes.push(format!("BGM 수중 로우패스({cutoff:.0}Hz) {count}구간 적용"));
    }

    let requested_style =
        if lower.contains("freeze") || lower.contains("whip") || lower.contains("휩") {
            Some(VelocityStyleTemplate::PostKillFreezeWhip)
        } else if lower.contains("bounce") || lower.contains("바운스") || lower.contains("더블")
        {
            Some(VelocityStyleTemplate::DoubleTapBounce)
        } else if lower.contains("match") || lower.contains("매치") {
            Some(VelocityStyleTemplate::SpeedRampMatchCut)
        } else if lower.contains("dip") || lower.contains("슬로우") || lower.contains("slow") {
            Some(VelocityStyleTemplate::PreKillSlowDip)
        } else if lower.contains("flow") || lower.contains("부드럽") {
            Some(VelocityStyleTemplate::ConstantFlowRamp)
        } else {
            None
        };

    if let Some(style) = requested_style {
        for clip in &target_clips {
            if clip.duration_us == 0 {
                continue;
            }
            let asset_dur = clip
                .asset_id
                .as_ref()
                .and_then(|id| project.assets.get(id))
                .map(|a| a.duration_us)
                .unwrap_or_else(|| clip.duration_us.saturating_mul(2));
            let targets: Vec<BeatPinTarget> = if !clip.beat_pins.is_empty() {
                clip.beat_pins
                    .iter()
                    .map(|p| BeatPinTarget {
                        beat_marker_id: p.beat_marker_id.clone(),
                        local_time_us: p.local_time_us,
                        source_time_us: p.source_time_us,
                        role: AnchorRole::KillImpact,
                        label: "Kill".to_string(),
                    })
                    .collect()
            } else {
                vec![BeatPinTarget {
                    beat_marker_id: clip.connected_to_beat_id.clone(),
                    local_time_us: clip.duration_us / 2,
                    source_time_us: clip.source_in_us.saturating_add(clip.duration_us / 2),
                    role: AnchorRole::KillImpact,
                    label: "Kill".to_string(),
                }]
            };
            let solved = solve_beat_pinned_velocity(
                clip.duration_us,
                asset_dur,
                &targets,
                style,
                clip.velocity.engine,
                0.08,
                6.0,
            );
            ops.push(ProjectOp::SetClipAnchorsAndPins {
                clip_id: clip.id.clone(),
                anchors: solved.anchors,
                beat_pins: solved.pins,
                solved_velocity: solved.velocity,
                solved_source_in_us: solved.source_in_us,
            });
            affected += 1;
        }
        notes.push(format!("{style:?} 비트 고정 커브 재계산"));
    }

    let mut staged_effects: Vec<Option<Vec<EffectNode>>> = vec![None; target_clips.len()];
    let mut staged_blur: Vec<Option<vel_schema::MotionBlurConfig>> = vec![None; target_clips.len()];

    let requested_hud = if lower.contains("valorant") || lower.contains("발로란트") {
        Some(GameProfile::Valorant)
    } else if lower.contains("cs2") || lower.contains("카스") {
        Some(GameProfile::CounterStrike2)
    } else if lower.contains("pubg") || lower.contains("배그") {
        Some(GameProfile::Pubg)
    } else if lower.contains("apex") || lower.contains("에이펙스") {
        Some(GameProfile::ApexLegends)
    } else if lower.contains("overwatch") || lower.contains("오버워치") {
        Some(GameProfile::Overwatch2)
    } else {
        None
    };

    if let Some(profile) = requested_hud {
        let zones = profile.hud_protection_zones();
        for asset in project.assets.values() {
            if asset.kind == vel_schema::MediaKind::Video {
                ops.push(ProjectOp::SetAssetGameProfile {
                    asset_id: asset.id.clone(),
                    game_profile: Some(profile.clone()),
                });
            }
        }
        for (idx, clip) in target_clips.iter().enumerate() {
            let mb = staged_blur[idx].get_or_insert_with(|| clip.motion_blur.clone());
            mb.hud_protection.enabled = true;
            mb.hud_protection.preset_zones = zones.clone();
            affected += 1;
        }
        notes.push(format!("{profile:?} HUD 보호 구역 일괄 적용"));
    }

    let wants_depth = lower.contains("depth") || lower.contains("깊이") || lower.contains("스캔");
    let wants_rim = lower.contains("rim")
        || lower.contains("림")
        || lower.contains("무기")
        || lower.contains("글로우")
        || lower.contains("glow");
    if wants_depth || wants_rim {
        for (idx, clip) in target_clips.iter().enumerate() {
            let fx = staged_effects[idx].get_or_insert_with(|| clip.effects.clone());
            let mut updated = false;
            for node in fx.iter_mut() {
                if let EffectParams::DepthSegmentationFx {
                    depth,
                    foreground_glow,
                } = &mut node.params
                {
                    if wants_depth {
                        depth.enabled = true;
                        depth.scan_wave_enabled = true;
                    }
                    if wants_rim {
                        foreground_glow.enabled = true;
                    }
                    node.enabled = true;
                    if node.beat_binding.is_none() {
                        node.beat_binding = Some(BeatBinding {
                            target_param: if wants_depth {
                                "scan_wave_intensity"
                            } else {
                                "rim_intensity"
                            }
                            .to_string(),
                            marker_kind: BeatKind::Drop,
                            gain: 1.0,
                            decay_ms: 420,
                        });
                    }
                    updated = true;
                    break;
                }
            }
            if !updated {
                fx.push(EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DepthSegmentationFx {
                        depth: DepthFxConfig {
                            enabled: wants_depth,
                            scan_wave_enabled: wants_depth,
                            ..DepthFxConfig::default()
                        },
                        foreground_glow: ForegroundGlowConfig {
                            enabled: wants_rim,
                            ..ForegroundGlowConfig::default()
                        },
                    },
                    beat_binding: Some(BeatBinding {
                        target_param: if wants_depth {
                            "scan_wave_intensity"
                        } else {
                            "rim_intensity"
                        }
                        .to_string(),
                        marker_kind: BeatKind::Drop,
                        gain: 1.0,
                        decay_ms: 420,
                    }),
                });
            }
            affected += 1;
        }
        if wants_depth && wants_rim {
            notes.push("3D Z-Depth 스캔 및 림 글로우 추가".to_string());
        } else if wants_depth {
            notes.push("3D Z-Depth 스캔라인 패스 추가".to_string());
        } else {
            notes.push("전경 림 글로우 패스 추가".to_string());
        }
    }

    if lower.contains("shake") || lower.contains("쉐이크") || lower.contains("흔들") {
        let strong = lower.contains("강하")
            || lower.contains("강한")
            || lower.contains("heavy")
            || lower.contains("세게");
        for (idx, clip) in target_clips.iter().enumerate() {
            let fx = staged_effects[idx].get_or_insert_with(|| clip.effects.clone());
            let mut updated = false;
            for node in fx.iter_mut() {
                if let EffectParams::DampedCameraShake { amplitude_px, .. } = &mut node.params {
                    let base = if amplitude_px.is_finite() {
                        *amplitude_px
                    } else {
                        16.0
                    };
                    *amplitude_px = if strong {
                        (base * 1.45).clamp(12.0, 48.0)
                    } else {
                        18.0
                    };
                    node.enabled = true;
                    updated = true;
                }
            }
            if !updated {
                fx.push(EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DampedCameraShake {
                        amplitude_px: if strong { 26.0 } else { 16.0 },
                        frequency_hz: 16.0,
                        damping: 7.5,
                        rotation_deg: if strong { 2.4 } else { 1.4 },
                        mirror_edges: true,
                    },
                    beat_binding: Some(BeatBinding {
                        target_param: "amplitude_px".to_string(),
                        marker_kind: BeatKind::Kick,
                        gain: 1.0,
                        decay_ms: 210,
                    }),
                });
            }
            affected += 1;
        }
        notes.push("비트 반응 카메라 쉐이크 적용".to_string());
    }

    if lower.contains("flash") || lower.contains("플래시") || lower.contains("번쩍") {
        for (idx, clip) in target_clips.iter().enumerate() {
            let fx = staged_effects[idx].get_or_insert_with(|| clip.effects.clone());
            let mut updated = false;
            for node in fx.iter_mut() {
                if let EffectParams::KillFlashPulse {
                    exposure_ev,
                    contrast,
                    attack_ms,
                    release_ms,
                    ..
                } = &mut node.params
                {
                    *exposure_ev = 1.1;
                    *contrast = 1.15;
                    *attack_ms = 18;
                    *release_ms = 140;
                    node.enabled = true;
                    updated = true;
                    break;
                }
            }
            if !updated {
                fx.push(EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::KillFlashPulse {
                        exposure_ev: 1.1,
                        contrast: 1.15,
                        desaturate: 0.0,
                        attack_ms: 18,
                        release_ms: 140,
                    },
                    beat_binding: Some(BeatBinding {
                        target_param: "exposure_ev".to_string(),
                        marker_kind: BeatKind::Kick,
                        gain: 1.0,
                        decay_ms: 160,
                    }),
                });
            }
            affected += 1;
        }
        notes.push("킬 플래시 임팩트 추가".to_string());
    }

    if lower.contains("blur") || lower.contains("블러") || lower.contains("rsmb") {
        let angle = extract_number_near(&lower, &["°", "도", "deg"])
            .unwrap_or(300.0)
            .clamp(0.0, 720.0);
        for (idx, clip) in target_clips.iter().enumerate() {
            let mb = staged_blur[idx].get_or_insert_with(|| clip.motion_blur.clone());
            mb.enabled = true;
            mb.shutter_angle = angle;
            affected += 1;
        }
        notes.push(format!("RSMB 셔터 각도 {angle:.0}도 설정"));
    }

    for (idx, clip) in target_clips.iter().enumerate() {
        if let Some(motion_blur) = staged_blur[idx].take() {
            ops.push(ProjectOp::SetClipMotionBlur {
                clip_id: clip.id.clone(),
                motion_blur,
            });
        }
        if let Some(effects) = staged_effects[idx].take() {
            ops.push(ProjectOp::SetClipEffects {
                clip_id: clip.id.clone(),
                effects,
            });
        }
    }

    let summary = if notes.is_empty() {
        "일치하는 편집 명령을 찾지 못했습니다. 예: 드롭 직전 260Hz 먹먹하게, Freeze-Whip, 3D 깊이 스캔, 자동 러프컷".to_string()
    } else {
        notes.join(" / ")
    };

    CopilotProposal {
        id: new_entity_id(),
        prompt: prompt.to_string(),
        summary,
        affected_clips: affected.min(target_clips.len().max(1) as u32),
        operations: ops,
    }
}

pub fn compile_director_prompt_with_optional_llm(
    prompt: &str,
    project: &ProjectSchema,
    selected_clip_ids: &[String],
    backend: Option<&DirectorBackendConfig>,
) -> CopilotProposal {
    let offline = compile_director_prompt_offline(prompt, project, selected_clip_ids);
    if !offline.operations.is_empty() {
        return offline;
    }
    let Some(cfg) = backend else {
        return offline;
    };
    if let Some(normalized_intent) = query_local_ollama_intent(prompt, project, cfg) {
        let refined =
            compile_director_prompt_offline(&normalized_intent, project, selected_clip_ids);
        if !refined.operations.is_empty() {
            return refined;
        }
    }
    offline
}

fn query_local_ollama_intent(
    prompt: &str,
    project: &ProjectSchema,
    cfg: &DirectorBackendConfig,
) -> Option<String> {
    let trimmed_url = cfg.ollama_url.trim();
    let trimmed_model = cfg.ollama_model.trim();
    if trimmed_url.is_empty()
        || trimmed_model.is_empty()
        || trimmed_url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || (!trimmed_url.starts_with("http://") && !trimmed_url.starts_with("https://"))
    {
        return None;
    }
    let endpoint = format!("{}/api/generate", trimmed_url.trim_end_matches('/'));
    let system_prompt = format!(
        "Translate user video editing instruction into concise keywords from [auto rough cut, muffle 260hz, freeze-whip, slow dip, double bounce, depth scan, rim glow, heavy shake, kill flash, blur 300deg, valorant, cs2, pubg, apex]. Project clips: {}, BPM: {:.1}. Instruction: {}",
        project.tracks.iter().map(|t| t.clips.len()).sum::<usize>(),
        project.audio_sync.bpm,
        prompt
    );
    let body = serde_json::json!({
        "model": trimmed_model,
        "prompt": system_prompt,
        "stream": false
    });
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_millis(2500))
        .build()
        .ok()?;
    let resp = client.post(endpoint).json(&body).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: serde_json::Value = resp.json().ok()?;
    json.get("response")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn extract_number_near(text: &str, suffixes: &[&str]) -> Option<f32> {
    for suffix in suffixes {
        for (pos, _) in text.match_indices(suffix) {
            let prefix = &text[..pos];
            let digits: String = prefix
                .chars()
                .rev()
                .skip_while(|c| c.is_whitespace())
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(v) = digits.parse::<f32>()
                && v.is_finite()
            {
                return Some(v);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_quick_prompts_trigger_every_expected_operation() {
        let mut project =
            ProjectSchema::new("DirectorTest", 1920, 1080, vel_schema::Rational::FPS_60);
        let clip = vel_schema::Clip {
            id: new_entity_id(),
            asset_id: Some("asset-1".to_string()),
            name: "Kill.mp4".to_string(),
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
            blend_mode: vel_schema::LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        let video_track = project
            .tracks
            .iter_mut()
            .find(|t| t.kind == TrackKind::Video)
            .expect("video track");
        video_track.clips.push(clip);

        let p0 =
            compile_director_prompt_offline("드롭 직전 250Hz 머플하고 3D 스캔 켜줘", &project, &[]);
        assert!(
            p0.operations
                .iter()
                .any(|op| matches!(op, ProjectOp::UpsertAudioFilterCurve { .. }))
        );
        assert!(
            p0.operations
                .iter()
                .any(|op| matches!(op, ProjectOp::SetClipEffects { .. }))
        );

        let p3 =
            compile_director_prompt_offline("강한 쉐이크에 림 글로우, 더블 바운스", &project, &[]);
        assert!(
            p3.operations
                .iter()
                .any(|op| matches!(op, ProjectOp::SetClipAnchorsAndPins { .. }))
        );
        let fx = p3.operations.iter().find_map(|op| match op {
            ProjectOp::SetClipEffects { effects, .. } => Some(effects),
            _ => None,
        });
        let fx = fx.expect("effects op");
        assert!(fx.iter().any(|n| matches!(
            &n.params,
            EffectParams::DepthSegmentationFx {
                foreground_glow,
                ..
            } if foreground_glow.enabled
        )));
        assert!(fx.iter().any(|n| matches!(
            &n.params,
            EffectParams::DampedCameraShake { amplitude_px, .. } if *amplitude_px >= 24.0
        )));

        let tx0 = vel_schema::ProjectTransaction {
            seq: 1,
            label: "apply p0".to_string(),
            operations: p0.operations,
        };
        tx0.apply(&mut project);
        let p3_after =
            compile_director_prompt_offline("강한 쉐이크에 림 글로우, 킬 플래시", &project, &[]);
        let tx3 = vel_schema::ProjectTransaction {
            seq: 2,
            label: "apply p3".to_string(),
            operations: p3_after.operations,
        };
        tx3.apply(&mut project);
        let p_flash_again = compile_director_prompt_offline("킬 플래시 다시 적용", &project, &[]);
        let tx4 = vel_schema::ProjectTransaction {
            seq: 3,
            label: "apply flash again".to_string(),
            operations: p_flash_again.operations,
        };
        tx4.apply(&mut project);

        let clip_after = project
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| &t.clips)
            .next()
            .expect("clip");
        let depth_nodes: Vec<_> = clip_after
            .effects
            .iter()
            .filter(|n| matches!(n.params, EffectParams::DepthSegmentationFx { .. }))
            .collect();
        assert_eq!(depth_nodes.len(), 1);
        match &depth_nodes[0].params {
            EffectParams::DepthSegmentationFx {
                depth,
                foreground_glow,
            } => {
                assert!(depth.enabled && depth.scan_wave_enabled);
                assert!(foreground_glow.enabled);
            }
            _ => unreachable!(),
        }
        let flash_nodes = clip_after
            .effects
            .iter()
            .filter(|n| matches!(n.params, EffectParams::KillFlashPulse { .. }))
            .count();
        assert_eq!(flash_nodes, 1);

        let p_ko_angle =
            compile_director_prompt_offline("속도 맞추고 320도 블러 켜줘", &project, &[]);
        let blur_op = p_ko_angle.operations.iter().find_map(|op| match op {
            ProjectOp::SetClipMotionBlur { motion_blur, .. } => Some(motion_blur),
            _ => None,
        });
        assert_eq!(blur_op.map(|m| m.shutter_angle), Some(320.0));

        if let Some(vt) = project
            .tracks
            .iter_mut()
            .find(|t| t.kind == TrackKind::Video)
        {
            vt.locked = true;
        }
        let p_locked = compile_director_prompt_offline("320도 블러 켜줘", &project, &[]);
        assert!(
            !p_locked
                .operations
                .iter()
                .any(|op| matches!(op, ProjectOp::SetClipMotionBlur { .. }))
        );
    }
}
