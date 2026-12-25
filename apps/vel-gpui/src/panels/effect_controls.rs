use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, ClickEvent, Context, IntoElement, SharedString, div, px};
use vel_engine::velocity_ops::{BlurProfile, speed_at};
use vel_schema::{
    Clip, ClipParam, DepthFxConfig, EffectNode, EffectParams, EntityId, ForegroundGlowConfig,
    GameProfile, MotionBlurConfig, VelocityEngine, new_entity_id,
};

use crate::i18n::{self, StrKey};
use crate::panels::menus;
use crate::panels::properties::{confirm_removal, indented, param_row, section, small_checkbox};
use crate::state::{PanelId, StudioWorkspace};
use crate::theme::THEME;
use crate::widgets::{
    HotText, MenuItem, PanelFrame, PanelTab, ScrubPhase, checkbox, flat_select, property_row,
    segmented, stopwatch,
};

type Reset = Option<Box<dyn Fn(&mut StudioWorkspace, &mut Context<StudioWorkspace>)>>;

pub fn render(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let clip = ws.selected_video_clip();
    let base_title = i18n::t(loc, StrKey::EffectControls);
    let title = clip.as_ref().map_or(base_title.to_string(), |clip| {
        format!("{base_title}: {}", clip.name)
    });
    let tabs = vec![PanelTab::new(title, true).on_close(|ws, _| {
        ws.hide_panel(PanelId::Inspector);
    })];
    let content = match &clip {
        Some(clip) => {
            let mut sections = Vec::new();
            if clip.asset_id.is_some() {
                sections.push(velocity_section(ws, clip, cx));
            }
            sections.extend([
                blur_section(ws, clip, cx),
                impact_section(ws, clip, cx),
                hud_section(ws, clip, cx),
                depth_section(ws, clip, cx),
                rim_section(ws, clip, cx),
                flash_section(ws, clip, cx),
            ]);
            sections
        }
        None => vec![
            div()
                .p(px(14.0))
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(i18n::t(loc, StrKey::SelectClipToEdit))
                .into_any_element(),
        ],
    };
    let body = div()
        .id("effect-controls-body")
        .size_full()
        .overflow_y_scroll()
        .children(content);
    PanelFrame::new(PanelId::Inspector, tabs, menus::inspector).render(ws, body, cx)
}

fn velocity_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    let entity = cx.entity().downgrade();
    let engine = div()
        .w_full()
        .px(px(10.0))
        .pt(px(2.0))
        .pb(px(6.0))
        .child(segmented(
            "engine",
            &[
                (i18n::t(loc, StrKey::EngineRife), VelocityEngine::RifeV4),
                (
                    i18n::t(loc, StrKey::EngineFlow),
                    VelocityEngine::WgslOpticalFlow,
                ),
                (
                    i18n::t(loc, StrKey::EngineBlend),
                    VelocityEngine::FrameBlend,
                ),
                (i18n::t(loc, StrKey::EngineNear), VelocityEngine::Nearest),
            ],
            clip.velocity.engine,
            move |engine, _, cx| {
                let _ = entity.update(cx, |ws, cx| {
                    ws.edit_selected("Interpolation", cx, |clip| clip.velocity.engine = engine);
                });
            },
        ))
        .into_any_element();
    let clip_id = clip.id.clone();
    let reset: Reset = Some(Box::new(move |ws, cx| {
        let result = ws
            .engine
            .edit_clip("Reset Velocity", &clip_id, false, |clip| {
                clip.velocity.keyframes.clear();
                clip.velocity.enabled = false;
                clip.velocity.scene_change_threshold = ClipParam::SceneCut.default_value();
                clip.velocity.scene_cut_safe = true;
                clip.adjust
                    .param_tracks
                    .retain(|track| track.param != ClipParam::SceneCut);
            });
        ws.report("Reset", result);
        ws.selected_keyframes.clear();
        cx.notify();
    }));
    let rows = [
        engine,
        speed_row(ws, clip, cx),
        param_row(ws, clip, &[ClipParam::SceneCut], None, true, cx),
        toggle_row(
            "scene-cut-safe",
            i18n::t(loc, StrKey::SceneCutGuard),
            clip.velocity.scene_cut_safe,
            cx,
            |clip| {
                clip.velocity.scene_cut_safe = !clip.velocity.scene_cut_safe;
            },
        ),
    ];
    section(
        ws,
        "velocity",
        i18n::t(loc, StrKey::SectionVelocityInterp),
        true,
        reset,
        rows,
        cx,
    )
}

fn speed_row(ws: &StudioWorkspace, clip: &Clip, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let local_us = ws
        .playhead_us()
        .saturating_sub(clip.timeline_start_us)
        .min(clip.duration_us);
    let tolerance_us = ws.engine.project().meta.fps.frame_duration_us() / 2;
    let keyframes = &clip.velocity.keyframes;
    let count = keyframes.len();
    let clip_id = clip.id.clone();
    let watch = stopwatch(
        ws.locale(),
        "stopwatch-speed",
        count > 0,
        keyframes
            .iter()
            .any(|kf| kf.local_time_us.abs_diff(local_us) <= tolerance_us),
        cx.listener(move |ws, event: &ClickEvent, window, cx| {
            if count == 0 {
                ws.add_speed_keyframe(cx);
                return;
            }
            let id = clip_id.clone();
            let items = confirm_removal(ws.locale(), count, move |ws, cx| {
                let result = ws
                    .engine
                    .edit_clip("Remove Speed Keyframes", &id, false, |clip| {
                        clip.velocity.keyframes.clear();
                        clip.velocity.enabled = false;
                    });
                ws.report("Speed", result);
                ws.selected_keyframes.clear();
                cx.notify();
            });
            ws.show_menu(event.position(), items, window, cx);
        }),
    );
    let entity = cx.entity().downgrade();
    let value = HotText::new(
        "speed-here",
        speed_at(&clip.velocity, local_us) * 100.0,
        (10.0, 1_000.0),
        move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                ws.set_speed_here(value / 100.0, phase == ScrubPhase::Preview, cx);
            });
        },
    )
    .default_value(100.0)
    .suffix("%");
    property_row(
        "row-speed",
        Some(watch.into_any_element()),
        i18n::t(ws.locale(), StrKey::SpeedLabel),
        [value.into_any_element()],
    )
    .into_any_element()
}

fn toggle_row(
    id: &'static str,
    label: &'static str,
    is_checked: bool,
    cx: &mut Context<StudioWorkspace>,
    toggle: impl Fn(&mut Clip) + Copy + 'static,
) -> AnyElement {
    indented(checkbox(
        id,
        label,
        is_checked,
        cx.listener(move |ws, _, _, cx| ws.edit_selected(label, cx, toggle)),
    ))
}

fn blur_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    const BLUR: &[ClipParam] = &[
        ClipParam::ShutterAngle,
        ClipParam::BlurAmount,
        ClipParam::BlurSamples,
        ClipParam::BlurSensitivity,
    ];
    let entity = cx.entity().downgrade();
    let profile_bar = div()
        .w_full()
        .px(px(10.0))
        .pt(px(2.0))
        .pb(px(6.0))
        .child(segmented(
            "rsmb-profile",
            &[
                (i18n::t(loc, StrKey::BlurOff), Some(BlurProfile::Off)),
                (i18n::t(loc, StrKey::BlurClean), Some(BlurProfile::Clean)),
                (i18n::t(loc, StrKey::BlurFrag), Some(BlurProfile::Frag)),
                (
                    i18n::t(loc, StrKey::BlurOverdrive),
                    Some(BlurProfile::Overdrive),
                ),
            ],
            BlurProfile::detect(&clip.motion_blur),
            move |profile, _, cx| {
                if let Some(profile) = profile {
                    let _ = entity.update(cx, |ws, cx| ws.apply_blur_profile(profile, cx));
                }
            },
        ))
        .into_any_element();
    let mut rows = vec![
        profile_bar,
        toggle_row(
            "motion-blur",
            i18n::t(loc, StrKey::MotionBlurRsmb),
            clip.motion_blur.enabled,
            cx,
            |clip| clip.motion_blur.enabled = !clip.motion_blur.enabled,
        ),
    ];
    rows.extend(
        [
            &[ClipParam::ShutterAngle] as &'static [ClipParam],
            &[ClipParam::BlurAmount],
            &[ClipParam::BlurSamples],
            &[ClipParam::BlurSensitivity],
        ]
        .map(|param| param_row(ws, clip, param, None, true, cx)),
    );
    rows.push(toggle_row(
        "couple-to-speed",
        i18n::t(loc, StrKey::CoupleToSpeed),
        clip.motion_blur.couple_to_speed,
        cx,
        |clip| clip.motion_blur.couple_to_speed = !clip.motion_blur.couple_to_speed,
    ));
    let clip_id = clip.id.clone();
    let reset: Reset = Some(Box::new(move |ws, cx| {
        let result = ws
            .engine
            .edit_clip("Reset Motion Blur", &clip_id, false, |clip| {
                clip.motion_blur = MotionBlurConfig {
                    hud_protection: clip.motion_blur.hud_protection.clone(),
                    ..MotionBlurConfig::default()
                };
                clip.adjust
                    .param_tracks
                    .retain(|track| !BLUR.contains(&track.param));
            });
        ws.report("Reset", result);
        cx.notify();
    }));
    section(
        ws,
        "blur",
        i18n::t(loc, StrKey::SectionRsmb),
        true,
        reset,
        rows,
        cx,
    )
}

fn impact_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let rows = [
        &[ClipParam::CameraShake] as &'static [ClipParam],
        &[ClipParam::PunchZoom],
        &[ClipParam::Glow],
        &[ClipParam::RgbSplit],
        &[ClipParam::ShutterFlicker],
    ]
    .map(|params| {
        let param = params[0];
        let is_enabled = clip.is_impact_enabled(param);
        let toggle = small_checkbox(
            SharedString::from(format!("enable-{param:?}")),
            param.label(),
            is_enabled,
            cx.listener(move |ws, _: &ClickEvent, _, cx| {
                ws.edit_selected(param.label(), cx, |clip| {
                    let next = !clip.is_impact_enabled(param);
                    clip.set_impact_enabled(param, next);
                });
            }),
        );
        param_row(ws, clip, params, Some(toggle), true, cx)
    });
    let clip_id = clip.id.clone();
    let reset: Reset = Some(Box::new(move |ws, cx| {
        ws.reset_params(&clip_id, &ClipParam::IMPACT, cx);
    }));
    section(
        ws,
        "impact",
        i18n::t(ws.locale(), StrKey::SectionImpactFx),
        true,
        reset,
        rows,
        cx,
    )
}

fn number_row(id: &'static str, label: &'static str, value: HotText) -> AnyElement {
    property_row(id, None, label, [value.into_any_element()]).into_any_element()
}

fn hud_section(ws: &StudioWorkspace, clip: &Clip, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    const GAMES: [(&str, GameProfile); 6] = [
        ("Valorant", GameProfile::Valorant),
        ("CS2", GameProfile::CounterStrike2),
        ("PUBG", GameProfile::Pubg),
        ("Apex", GameProfile::ApexLegends),
        ("Overwatch 2", GameProfile::Overwatch2),
        ("Call of Duty", GameProfile::CallOfDuty),
    ];
    let hud = &clip.motion_blur.hud_protection;
    let zones = hud.preset_zones.clone();
    let current = GAMES
        .iter()
        .find(|(_, game)| game.hud_protection_zones() == zones)
        .map_or(i18n::t(ws.locale(), StrKey::DefaultLabel), |(label, _)| {
            label
        });
    let layout = flat_select(
        "hud-layout",
        current,
        move |_| {
            GAMES
                .iter()
                .map(|(label, game)| {
                    let zones = game.hud_protection_zones();
                    MenuItem::new(*label, "", move |ws, _, cx| {
                        let zones = zones.clone();
                        ws.edit_selected("HUD Layout", cx, |clip| {
                            clip.motion_blur.hud_protection.preset_zones = zones.clone();
                        });
                    })
                    .checked(*label == current)
                })
                .collect()
        },
        cx,
    );
    let clip_id = clip.id.clone();
    let entity = cx.entity().downgrade();
    let threshold = HotText::new(
        "hud-threshold",
        hud.static_threshold,
        (0.0, 1.0),
        move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let result = ws.engine.edit_clip(
                    "HUD Threshold",
                    &clip_id,
                    phase == ScrubPhase::Preview,
                    |clip| clip.motion_blur.hud_protection.static_threshold = value,
                );
                ws.report("HUD Threshold", result);
                cx.notify();
            });
        },
    )
    .default_value(0.015)
    .step(0.001)
    .decimals(3);
    let shows_zones = ws.shows_hud_zones;
    let loc = ws.locale();
    let rows = [
        toggle_row(
            "hud-protect",
            i18n::t(loc, StrKey::KeepHudSharp),
            hud.enabled,
            cx,
            |clip| {
                clip.motion_blur.hud_protection.enabled = !clip.motion_blur.hud_protection.enabled;
            },
        ),
        property_row(
            "row-hud-layout",
            None,
            i18n::t(loc, StrKey::GameLayout),
            [layout.into_any_element()],
        )
        .into_any_element(),
        number_row(
            "row-hud-threshold",
            i18n::t(loc, StrKey::StaticThreshold),
            threshold,
        ),
        indented(checkbox(
            "hud-zones",
            i18n::t(loc, StrKey::ShowZonesInMonitor),
            shows_zones,
            cx.listener(|ws, _, _, cx| {
                ws.shows_hud_zones = !ws.shows_hud_zones;
                cx.notify();
            }),
        )),
    ];
    section(
        ws,
        "hud",
        i18n::t(loc, StrKey::SectionHudProtect),
        false,
        None,
        rows,
        cx,
    )
}

fn depth_of(clip: &Clip) -> (DepthFxConfig, ForegroundGlowConfig) {
    clip.effects
        .iter()
        .find_map(|node| match &node.params {
            EffectParams::DepthSegmentationFx {
                depth,
                foreground_glow,
            } => {
                let mut d = depth.clone();
                let mut fg = foreground_glow.clone();
                if !node.enabled {
                    d.enabled = false;
                    fg.enabled = false;
                }
                Some((d, fg))
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            (
                DepthFxConfig {
                    enabled: false,
                    ..DepthFxConfig::default()
                },
                ForegroundGlowConfig {
                    enabled: false,
                    ..ForegroundGlowConfig::default()
                },
            )
        })
}

fn depth_value(
    id: &'static str,
    clip_id: &EntityId,
    depth: &DepthFxConfig,
    range: (f32, f32),
    field: fn(&mut DepthFxConfig) -> &mut f32,
    cx: &mut Context<StudioWorkspace>,
) -> HotText {
    let mut shown = depth.clone();
    let value = *field(&mut shown);
    let default = *field(&mut DepthFxConfig::default());
    let clip_id = clip_id.clone();
    let fallback = depth.clone();
    let entity = cx.entity().downgrade();
    HotText::new(id, value, range, move |value, phase, _, cx| {
        let _ = entity.update(cx, |ws, cx| {
            let mut next = ws
                .engine
                .project()
                .find_clip(&clip_id)
                .map_or_else(|| fallback.clone(), |clip| depth_of(clip).0);
            *field(&mut next) = value;
            let result =
                ws.engine
                    .upsert_clip_depth_fx(&clip_id, next, phase == ScrubPhase::Preview);
            ws.report("3D FX", result);
            cx.notify();
        });
    })
    .default_value(default)
}

fn depth_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let (depth, _) = depth_of(clip);
    let toggle = |id: &'static str,
                  label: &'static str,
                  is_checked: bool,
                  flip: fn(&mut DepthFxConfig),
                  cx: &mut Context<StudioWorkspace>| {
        let clip_id = clip.id.clone();
        let fallback = depth.clone();
        indented(checkbox(
            id,
            label,
            is_checked,
            cx.listener(move |ws, _, _, cx| {
                let mut next = ws
                    .engine
                    .project()
                    .find_clip(&clip_id)
                    .map_or_else(|| fallback.clone(), |clip| depth_of(clip).0);
                flip(&mut next);
                let result = ws.engine.upsert_clip_depth_fx(&clip_id, next, false);
                ws.report(label, result);
                cx.notify();
            }),
        ))
    };
    let loc = ws.locale();
    let rows = [
        toggle(
            "depth-on",
            i18n::t(loc, StrKey::Scene3dFx),
            depth.enabled,
            |depth| {
                depth.enabled = !depth.enabled;
            },
            cx,
        ),
        toggle(
            "depth-scan",
            i18n::t(loc, StrKey::ScanWave),
            depth.scan_wave_enabled,
            |depth| {
                depth.scan_wave_enabled = !depth.scan_wave_enabled;
            },
            cx,
        ),
        number_row(
            "row-scan-strength",
            i18n::t(loc, StrKey::ScanStrength),
            depth_value(
                "scan-strength",
                &clip.id,
                &depth,
                (0.0, 4.0),
                |d| &mut d.scan_wave_intensity,
                cx,
            )
            .step(0.01)
            .decimals(2),
        ),
        number_row(
            "row-bokeh",
            i18n::t(loc, StrKey::BackgroundBlur),
            depth_value(
                "bokeh",
                &clip.id,
                &depth,
                (0.0, 64.0),
                |d| &mut d.bokeh_radius_px,
                cx,
            )
            .step(0.2)
            .suffix(" px"),
        ),
        number_row(
            "row-focus",
            i18n::t(loc, StrKey::FocusDepth),
            depth_value(
                "focus-depth",
                &clip.id,
                &depth,
                (0.0, 1.0),
                |d| &mut d.focal_depth,
                cx,
            )
            .step(0.005)
            .decimals(2),
        ),
        number_row(
            "row-fog",
            i18n::t(loc, StrKey::FogLabel),
            depth_value(
                "fog",
                &clip.id,
                &depth,
                (0.0, 1.0),
                |d| &mut d.fog_density,
                cx,
            )
            .step(0.005)
            .decimals(2),
        ),
    ];
    section(
        ws,
        "depth",
        i18n::t(loc, StrKey::SectionDepthFx),
        false,
        None,
        rows,
        cx,
    )
}

fn rim_section(ws: &StudioWorkspace, clip: &Clip, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let (_, glow) = depth_of(clip);
    let value = |id: &'static str,
                 range: (f32, f32),
                 field: fn(&mut ForegroundGlowConfig) -> &mut f32,
                 cx: &mut Context<StudioWorkspace>| {
        let mut shown = glow.clone();
        let current = *field(&mut shown);
        let default = *field(&mut ForegroundGlowConfig::default());
        let clip_id = clip.id.clone();
        let fallback = glow.clone();
        let entity = cx.entity().downgrade();
        HotText::new(id, current, range, move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let mut next = ws
                    .engine
                    .project()
                    .find_clip(&clip_id)
                    .map_or_else(|| fallback.clone(), |clip| depth_of(clip).1);
                *field(&mut next) = value;
                let result = ws.engine.upsert_clip_foreground_glow(
                    &clip_id,
                    next,
                    phase == ScrubPhase::Preview,
                );
                ws.report("Rim Glow", result);
                cx.notify();
            });
        })
        .default_value(default)
    };
    let clip_id = clip.id.clone();
    let fallback_glow = glow.clone();
    let loc = ws.locale();
    let rows = [
        indented(checkbox(
            "rim-on",
            i18n::t(loc, StrKey::RimGlow),
            glow.enabled,
            cx.listener(move |ws, _, _, cx| {
                let mut next = ws
                    .engine
                    .project()
                    .find_clip(&clip_id)
                    .map_or_else(|| fallback_glow.clone(), |clip| depth_of(clip).1);
                next.enabled = !next.enabled;
                let result = ws.engine.upsert_clip_foreground_glow(&clip_id, next, false);
                ws.report("Rim Glow", result);
                cx.notify();
            }),
        )),
        number_row(
            "row-rim-width",
            i18n::t(loc, StrKey::WidthLabel),
            value("rim-width", (0.0, 40.0), |g| &mut g.rim_width_px, cx)
                .step(0.1)
                .suffix(" px"),
        ),
        number_row(
            "row-rim-strength",
            i18n::t(loc, StrKey::StrengthLabel),
            value("rim-strength", (0.0, 4.0), |g| &mut g.rim_intensity, cx)
                .step(0.01)
                .decimals(2),
        ),
        number_row(
            "row-rim-desaturate",
            i18n::t(loc, StrKey::DesaturateBg),
            value("rim-desaturate", (0.0, 1.0), |g| &mut g.bg_desaturate, cx)
                .step(0.005)
                .decimals(2),
        ),
    ];
    section(
        ws,
        "rim",
        i18n::t(loc, StrKey::SectionRimGlow),
        false,
        None,
        rows,
        cx,
    )
}

const FLASH: EffectParams = EffectParams::KillFlashPulse {
    exposure_ev: 1.2,
    contrast: 1.15,
    desaturate: 0.25,
    attack_ms: 20,
    release_ms: 180,
};

fn flash_node(clip: &mut Clip) -> &mut EffectNode {
    let index = clip
        .effects
        .iter()
        .position(|node| matches!(node.params, EffectParams::KillFlashPulse { .. }))
        .unwrap_or_else(|| {
            clip.effects.push(EffectNode {
                id: new_entity_id(),
                enabled: false,
                params: FLASH,
                beat_binding: None,
            });
            clip.effects.len() - 1
        });
    &mut clip.effects[index]
}

fn flash_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let existing = clip
        .effects
        .iter()
        .find(|node| matches!(node.params, EffectParams::KillFlashPulse { .. }));
    let is_enabled = existing.is_some_and(|node| node.enabled);
    let active_params = existing.map_or(&FLASH, |node| &node.params);
    let value = |id: &'static str,
                 range: (f32, f32),
                 default: f32,
                 read: fn(&EffectParams) -> Option<f32>,
                 field: fn(&mut EffectParams) -> Option<&mut f32>,
                 cx: &mut Context<StudioWorkspace>| {
        let current = read(active_params).unwrap_or(default);
        let clip_id = clip.id.clone();
        let entity = cx.entity().downgrade();
        HotText::new(id, current, range, move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let result = ws.engine.edit_clip(
                    "Kill Flash",
                    &clip_id,
                    phase == ScrubPhase::Preview,
                    |clip| {
                        if let Some(target) = field(&mut flash_node(clip).params) {
                            *target = value;
                        }
                    },
                );
                ws.report("Kill Flash", result);
                cx.notify();
            });
        })
        .default_value(default)
        .step(0.01)
        .decimals(2)
    };
    let loc = ws.locale();
    let rows = [
        toggle_row(
            "flash-on",
            i18n::t(loc, StrKey::KillFlash),
            is_enabled,
            cx,
            |clip| {
                let node = flash_node(clip);
                node.enabled = !node.enabled;
            },
        ),
        number_row(
            "row-flash-exposure",
            i18n::t(loc, StrKey::ExposureLabel),
            value(
                "flash-exposure",
                (0.0, 6.0),
                1.2,
                |params| match params {
                    EffectParams::KillFlashPulse { exposure_ev, .. } => Some(*exposure_ev),
                    _ => None,
                },
                |params| match params {
                    EffectParams::KillFlashPulse { exposure_ev, .. } => Some(exposure_ev),
                    _ => None,
                },
                cx,
            )
            .suffix(" EV"),
        ),
        number_row(
            "row-flash-contrast",
            i18n::t(loc, StrKey::ContrastLabel),
            value(
                "flash-contrast",
                (0.5, 3.0),
                1.15,
                |params| match params {
                    EffectParams::KillFlashPulse { contrast, .. } => Some(*contrast),
                    _ => None,
                },
                |params| match params {
                    EffectParams::KillFlashPulse { contrast, .. } => Some(contrast),
                    _ => None,
                },
                cx,
            ),
        ),
        number_row(
            "row-flash-desaturate",
            i18n::t(loc, StrKey::DesaturateLabel),
            value(
                "flash-desaturate",
                (0.0, 1.0),
                0.25,
                |params| match params {
                    EffectParams::KillFlashPulse { desaturate, .. } => Some(*desaturate),
                    _ => None,
                },
                |params| match params {
                    EffectParams::KillFlashPulse { desaturate, .. } => Some(desaturate),
                    _ => None,
                },
                cx,
            ),
        ),
    ];
    section(
        ws,
        "flash",
        i18n::t(loc, StrKey::SectionKillFlash),
        false,
        None,
        rows,
        cx,
    )
}
