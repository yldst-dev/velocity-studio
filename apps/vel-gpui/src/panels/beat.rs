use std::collections::BTreeSet;
use std::ops::Range;
use std::time::Instant;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, IntoElement, MouseButton, MouseDownEvent,
    SharedString, Window, div, px, uniform_list,
};
use vel_schema::{BeatDetectionConfig, BeatFxTarget, BeatMarker, ProjectSchema};

use crate::format::format_timecode;
use crate::i18n::{self, StrKey};
use crate::icons::{IconName, icon};
use crate::panels::browser::channel_label;
use crate::panels::menus;
use crate::panels::properties::section;
use crate::state::{PanelId, StudioWorkspace};
use crate::theme::{THEME, tabular};
use crate::widgets::{
    FlatButton, HotText, IconButton, PanelFrame, PanelTab, ScrubPhase, checkbox_box, property_row,
};

const MARKER_ROW: f32 = 22.0;
const KIND_WIDTH: f32 = 70.0;
const ENERGY_WIDTH: f32 = 48.0;

fn visible_markers<'a>(
    ws: &'a StudioWorkspace,
    project: &'a ProjectSchema,
) -> impl Iterator<Item = &'a BeatMarker> {
    project
        .audio_sync
        .markers
        .iter()
        .filter(|marker| ws.shows_beat(marker.kind))
}

pub fn render_markers(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    if let Some(id) = project.audio_sync.bgm_asset_id.clone() {
        ws.load_audio_format(&id, cx);
    }
    let count = visible_markers(ws, &project).count();
    let tabs = vec![
        PanelTab::new(i18n::t(loc, StrKey::AudioAndMarkers), true).on_close(|ws, _| {
            ws.hide_panel(PanelId::Browser);
        }),
    ];
    let rows = uniform_list(
        "marker-rows",
        count,
        cx.processor(|ws, range: Range<usize>, _: &mut Window, cx| marker_rows(ws, range, cx)),
    )
    .flex_1()
    .min_h_0()
    .w_full();
    let body = div()
        .size_full()
        .flex()
        .flex_col()
        .child(render_music_card(ws, &project, cx))
        .child(render_tempo(ws, &project, cx))
        .child(render_tempo_buttons(ws, &project, cx))
        .child(
            div()
                .flex_none()
                .h(px(24.0))
                .w_full()
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(THEME.gutter_bg)
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(i18n::t(loc, StrKey::MarkersHeading)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(THEME.text_secondary)
                                .font_features(tabular())
                                .child(count.to_string()),
                        )
                        .child(
                            IconButton::new(
                                "clear-markers-modal",
                                IconName::Trash,
                                i18n::t(loc, StrKey::ClearMarkersModalMenu),
                                cx.listener(|ws, _, window, cx| {
                                    ws.open_modal(crate::state::Modal::ClearMarkers, window, cx);
                                }),
                            )
                            .size(11.0)
                            .disabled(
                                project.audio_sync.markers.is_empty()
                                    && project
                                        .tracks
                                        .iter()
                                        .flat_map(|t| &t.clips)
                                        .all(|c| c.markers.is_empty()),
                            ),
                        ),
                ),
        )
        .child(render_table_head(loc))
        .child(if count == 0 {
            div()
                .flex_1()
                .p(px(10.0))
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(i18n::t(loc, StrKey::MarkersEmptyHint))
                .into_any_element()
        } else {
            rows.into_any_element()
        });
    PanelFrame::new(PanelId::Browser, tabs, menus::markers_panel).render(ws, body, cx)
}

fn render_music_card(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let asset = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id));
    let name = asset.map_or_else(
        || i18n::t(loc, StrKey::NoMusic).to_string(),
        |asset| asset.name.clone(),
    );
    let detail = asset
        .and_then(|asset| ws.media.format(&asset.id))
        .map(|format| {
            format!(
                "{:.1} kHz  {}",
                f64::from(format.sample_rate) / 1_000.0,
                channel_label(loc, format.channels)
            )
        })
        .unwrap_or_else(|| i18n::t(loc, StrKey::ChooseTrackToSync).to_string());
    div()
        .id("music-card")
        .test_support()
        .flex_none()
        .w_full()
        .h(px(52.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(9.0))
        .hover(|style| style.bg(THEME.control_bg))
        .aria_label(i18n::t(loc, StrKey::ChangeMusic))
        .on_click(cx.listener(|ws, event: &ClickEvent, window, cx| {
            let items = menus::music_choices(ws);
            ws.show_menu(event.position(), items, window, cx);
        }))
        .child(
            div()
                .flex_none()
                .size(px(34.0))
                .rounded(px(2.0))
                .bg(THEME.clip_audio)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(IconName::AudioLines, 17.0, THEME.wave_audio)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(THEME.text_secondary)
                        .font_features(tabular())
                        .child(detail),
                ),
        )
        .child(icon(IconName::ChevronDown, 12.0, THEME.text_secondary))
}

fn tempo_cell(label: &'static str, value: HotText) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(1.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(label),
        )
        .child(value.text_px(20.0))
}

fn nearest_division(value: f32) -> u32 {
    1 << value.max(1.0).log2().round().clamp(0.0, 4.0) as u32
}

fn render_tempo(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let sync = &project.audio_sync;
    let set = |label: &'static str,
               apply: fn(&mut vel_schema::AudioBeatTrack, f32),
               cx: &mut Context<StudioWorkspace>| {
        let entity = cx.entity().downgrade();
        move |value: f32, phase: ScrubPhase, _: &mut Window, cx: &mut gpui_kit::App| {
            let _ = entity.update(cx, |ws, cx| {
                let result = ws
                    .engine
                    .edit_beats(label, phase == ScrubPhase::Preview, |beats| {
                        apply(beats, value);
                    });
                ws.report(label, result);
                cx.notify();
            });
        }
    };
    let bpm = HotText::new(
        "bpm",
        sync.bpm,
        (40.0, 240.0),
        set("Set BPM", |beats, value| beats.bpm = value, cx),
    )
    .default_value(120.0)
    .step(0.1);
    let offset = HotText::new(
        "grid-offset",
        sync.sync.grid_offset_ms as f32,
        (-500.0, 500.0),
        set(
            "Set Grid Offset",
            |beats, value| beats.sync.grid_offset_ms = value.round() as i32,
            cx,
        ),
    )
    .decimals(0)
    .suffix(" ms");
    let grid = HotText::new(
        "grid-division",
        sync.sync.grid_division as f32,
        (1.0, 16.0),
        set(
            "Set Grid",
            |beats, value| beats.sync.grid_division = nearest_division(value),
            cx,
        ),
    )
    .default_value(4.0)
    .step(0.12)
    .decimals(0)
    .prefix("1/");
    div()
        .flex_none()
        .w_full()
        .px(px(10.0))
        .pt(px(7.0))
        .pb(px(5.0))
        .border_t_1()
        .border_color(THEME.gutter_bg)
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(i18n::t(loc, StrKey::TempoHeading)),
        )
        .child(
            div()
                .pt(px(5.0))
                .flex()
                .child(tempo_cell(i18n::t(loc, StrKey::BpmLabel), bpm))
                .child(tempo_cell(i18n::t(loc, StrKey::OffsetLabel), offset))
                .child(tempo_cell(i18n::t(loc, StrKey::GridLabel), grid)),
        )
}

fn render_tempo_buttons(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    div()
        .flex_none()
        .w_full()
        .px(px(10.0))
        .pb(px(9.0))
        .flex()
        .gap(px(6.0))
        .child(
            FlatButton::new(
                "tap-tempo",
                i18n::t(loc, StrKey::TapTempo),
                cx.listener(|ws, _, _, cx| ws.tap_tempo(Instant::now(), cx)),
            )
            .hint(i18n::t(loc, StrKey::TapTempoHint))
            .grow(),
        )
        .child(
            FlatButton::new(
                "analyze-fft",
                i18n::t(loc, StrKey::AnalyzeFft),
                cx.listener(|ws, _, _, cx| ws.analyze_beats(cx)),
            )
            .hint(i18n::t(loc, StrKey::AnalyzeFftHint))
            .disabled(ws.busy.is_some() || project.audio_sync.bgm_asset_id.is_none())
            .grow(),
        )
}

fn render_table_head(loc: vel_schema::UiLocale) -> impl IntoElement {
    div()
        .flex_none()
        .w_full()
        .h(px(20.0))
        .px(px(10.0))
        .bg(THEME.chrome_bg)
        .flex()
        .items_center()
        .text_size(px(11.0))
        .text_color(THEME.text_secondary)
        .child(div().flex_1().child(i18n::t(loc, StrKey::ColTime)))
        .child(div().w(px(KIND_WIDTH)).child(i18n::t(loc, StrKey::ColType)))
        .child(
            div()
                .w(px(ENERGY_WIDTH))
                .flex()
                .justify_end()
                .child(i18n::t(loc, StrKey::ColEnergy)),
        )
}

fn marker_rows(
    ws: &mut StudioWorkspace,
    range: Range<usize>,
    cx: &mut Context<StudioWorkspace>,
) -> Vec<AnyElement> {
    let project = ws.engine.project();
    let markers: Vec<BeatMarker> = visible_markers(ws, &project)
        .skip(range.start)
        .take(range.len())
        .cloned()
        .collect();
    markers
        .into_iter()
        .map(|marker| render_marker_row(ws, marker, cx))
        .collect()
}

fn render_marker_row(
    ws: &StudioWorkspace,
    marker: BeatMarker,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    let fps = ws.engine.project().meta.fps;
    let is_selected = ws.selected_markers.contains(&marker.id);
    let (open_id, menu_id, kind_id) = (marker.id.clone(), marker.id.clone(), marker.id.clone());
    let kind = i18n::beat_kind_label(loc, marker.kind);
    div()
        .id(SharedString::from(format!("marker-{}", marker.id)))
        .test_support()
        .relative()
        .w_full()
        .h(px(MARKER_ROW))
        .px(px(10.0))
        .flex()
        .items_center()
        .text_size(px(11.0))
        .font_features(tabular())
        .border_b_1()
        .border_color(THEME.border_subtle)
        .aria_label(format!("{kind} {}", format_timecode(marker.time_us, fps)))
        .aria_selected(is_selected)
        .when(is_selected, |this| {
            this.bg(THEME.control_active).child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(THEME.accent_blue),
            )
        })
        .when(!is_selected, |this| {
            this.hover(|style| style.bg(THEME.control_bg))
        })
        .on_click(cx.listener(move |ws, event: &ClickEvent, window, cx| {
            ws.focus_handle.focus(window, cx);
            let modifiers = event.modifiers();
            if modifiers.platform || modifiers.shift {
                if !ws.selected_markers.remove(&open_id) {
                    ws.selected_markers.insert(open_id.clone());
                }
                cx.notify();
            } else {
                ws.go_to_marker(&open_id, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if !ws.selected_markers.contains(&menu_id) {
                    ws.selected_markers = BTreeSet::from([menu_id.clone()]);
                }
                let items = menus::marker(ws, &menu_id);
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .child(div().flex_1().child(format_timecode(marker.time_us, fps)))
        .child(
            div()
                .id(SharedString::from(format!("kind-{}", marker.id)))
                .test_support()
                .w(px(KIND_WIDTH))
                .h_full()
                .flex()
                .items_center()
                .gap(px(6.0))
                .hover(|style| style.bg(THEME.control_hover))
                .aria_label(format!("Change Type: {kind}"))
                .on_click(cx.listener(move |ws, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    let items = menus::marker_kinds(ws, &kind_id);
                    ws.show_menu(event.position(), items, window, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .size(px(7.0))
                        .rounded_full()
                        .bg(THEME.marker(marker.kind)),
                )
                .child(kind),
        )
        .child(
            div()
                .w(px(ENERGY_WIDTH))
                .flex()
                .justify_end()
                .text_color(THEME.text_secondary)
                .child(format!(
                    "{:.2}",
                    if marker.energy.is_finite() {
                        marker.energy
                    } else {
                        0.0
                    }
                )),
        )
        .into_any_element()
}

struct DetectionField {
    id: &'static str,
    range: (f32, f32),
    step: f32,
    decimals: usize,
    scale: f32,
    suffix: &'static str,
    field: fn(&mut BeatDetectionConfig) -> &mut f32,
}

fn detection_value(
    detection: BeatDetectionConfig,
    spec: DetectionField,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let DetectionField {
        id,
        range,
        step,
        decimals,
        scale,
        suffix,
        field,
    } = spec;
    let mut current = detection;
    let mut defaults = BeatDetectionConfig::default();
    let entity = cx.entity().downgrade();
    HotText::new(
        id,
        *field(&mut current) * scale,
        range,
        move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let result =
                    ws.engine
                        .edit_beats("Beat Detection", phase == ScrubPhase::Preview, |beats| {
                            *field(&mut beats.sync.detection) = value / scale;
                            let d = &mut beats.sync.detection;
                            if d.kick_high_hz < d.kick_low_hz {
                                d.kick_high_hz = d.kick_low_hz;
                            }
                            if d.snare_high_hz < d.snare_low_hz {
                                d.snare_high_hz = d.snare_low_hz;
                            }
                        });
                ws.report("Beat Detection", result);
                cx.notify();
            });
        },
    )
    .default_value(*field(&mut defaults) * scale)
    .step(step)
    .decimals(decimals)
    .suffix(suffix)
    .into_any_element()
}

pub fn render_detection(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let tabs = vec![
        PanelTab::new(i18n::t(loc, StrKey::BeatDetectionSync), true).on_close(|ws, _| {
            ws.hide_panel(PanelId::Inspector);
        }),
    ];
    let sections = [
        detection_section(ws, &project, cx),
        actions_section(ws, cx),
        bindings_section(ws, &project, cx),
    ];
    let body = div()
        .id("beat-body")
        .size_full()
        .overflow_y_scroll()
        .children(sections);
    PanelFrame::new(PanelId::Inspector, tabs, menus::inspector).render(ws, body, cx)
}

fn detection_section(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let detection = project.audio_sync.sync.detection;
    let hz = |id, range, step, field| DetectionField {
        id,
        range,
        step,
        decimals: 0,
        scale: 1.0,
        suffix: " Hz",
        field,
    };
    let kick_low = detection_value(
        detection,
        hz("kick-low", (20.0, 400.0), 1.0, |d| &mut d.kick_low_hz),
        cx,
    );
    let kick_high = detection_value(
        detection,
        hz("kick-high", (20.0, 400.0), 1.0, |d| &mut d.kick_high_hz),
        cx,
    );
    let snare_low = detection_value(
        detection,
        hz("snare-low", (80.0, 8_000.0), 5.0, |d| &mut d.snare_low_hz),
        cx,
    );
    let snare_high = detection_value(
        detection,
        hz("snare-high", (80.0, 8_000.0), 5.0, |d| &mut d.snare_high_hz),
        cx,
    );
    let sensitivity = detection_value(
        detection,
        DetectionField {
            id: "kick-sens",
            range: (0.0, 100.0),
            step: 0.5,
            decimals: 0,
            scale: 100.0,
            suffix: "%",
            field: |d| &mut d.kick_sensitivity,
        },
        cx,
    );
    let threshold = detection_value(
        detection,
        DetectionField {
            id: "drop-threshold",
            range: (0.0, 1.0),
            step: 0.005,
            decimals: 2,
            scale: 1.0,
            suffix: "",
            field: |d| &mut d.drop_threshold,
        },
        cx,
    );
    let loc = ws.locale();
    let rows = [
        property_row(
            "row-kick-band",
            None,
            i18n::t(loc, StrKey::KickBand),
            [kick_low, kick_high],
        )
        .into_any_element(),
        property_row(
            "row-kick-sens",
            None,
            i18n::t(loc, StrKey::KickSens),
            [sensitivity],
        )
        .into_any_element(),
        property_row(
            "row-snare-band",
            None,
            i18n::t(loc, StrKey::SnareBand),
            [snare_low, snare_high],
        )
        .into_any_element(),
        property_row(
            "row-drop",
            None,
            i18n::t(loc, StrKey::DropThresh),
            [threshold],
        )
        .into_any_element(),
    ];
    section(
        ws,
        "detection",
        i18n::t(loc, StrKey::FftTransientDetection),
        true,
        Some(Box::new(|ws, cx| {
            let result = ws.engine.edit_beats("Reset Detection", false, |beats| {
                beats.sync.detection = BeatDetectionConfig::default();
            });
            ws.report("Reset", result);
            cx.notify();
        })),
        rows,
        cx,
    )
}

fn actions_section(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let buttons = div()
        .w_full()
        .px(px(10.0))
        .py(px(3.0))
        .flex()
        .flex_wrap()
        .gap(px(6.0))
        .child(
            FlatButton::new(
                "snap-clips",
                i18n::t(loc, StrKey::SnapClipsToBeats),
                cx.listener(|ws, _, _, cx| ws.snap_clips_to_beats(cx)),
            )
            .hint(i18n::t(loc, StrKey::SnapClipsHint)),
        )
        .child(
            FlatButton::new(
                "align-sfx",
                i18n::t(loc, StrKey::AlignImpactSfx),
                cx.listener(|ws, _, _, cx| ws.align_impact_sfx(cx)),
            )
            .hint(i18n::t(loc, StrKey::AlignSfxHint)),
        )
        .into_any_element();
    section(
        ws,
        "auto-sync",
        i18n::t(loc, StrKey::AutoSyncActions),
        true,
        None,
        [buttons],
        cx,
    )
}

fn binding_label(loc: vel_schema::UiLocale, target: BeatFxTarget) -> &'static str {
    match target {
        BeatFxTarget::CameraShake => {
            i18n::clip_param_label(loc, vel_schema::ClipParam::CameraShake)
        }
        BeatFxTarget::PunchZoom => i18n::clip_param_label(loc, vel_schema::ClipParam::PunchZoom),
        BeatFxTarget::ExposureFlash => i18n::t(loc, StrKey::ExposureFlash),
    }
}

fn bindings_section(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    let rows: Vec<AnyElement> = project
        .audio_sync
        .sync
        .fx_bindings
        .iter()
        .enumerate()
        .map(|(index, binding)| {
            let name = binding_label(loc, binding.target);
            let label = format!(
                "{name} → {}",
                i18n::beat_kind_label(loc, binding.marker_kind)
            );
            let is_enabled = binding.enabled;
            let entity = cx.entity().downgrade();
            let gain = HotText::new(
                ("binding-gain", index),
                binding.gain,
                (0.0, 4.0),
                move |value, phase, _, cx| {
                    let _ = entity.update(cx, |ws, cx| {
                        let result = ws.engine.edit_beats(
                            "Beat FX Gain",
                            phase == ScrubPhase::Preview,
                            |beats| {
                                if let Some(binding) = beats.sync.fx_bindings.get_mut(index) {
                                    binding.gain = value;
                                }
                            },
                        );
                        ws.report("Beat FX", result);
                        cx.notify();
                    });
                },
            )
            .default_value(1.0)
            .step(0.01)
            .decimals(2)
            .suffix("x");
            let toggle = div()
                .id(("binding", index))
                .test_support()
                .flex_none()
                .size(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .aria_label(format!("Enable {label}"))
                .aria_selected(is_enabled)
                .on_click(cx.listener(move |ws, _, _, cx| {
                    let result = ws.engine.edit_beats("Beat FX Binding", false, |beats| {
                        if let Some(binding) = beats.sync.fx_bindings.get_mut(index) {
                            binding.enabled = !binding.enabled;
                        }
                    });
                    ws.report("Beat FX", result);
                    cx.notify();
                }))
                .child(checkbox_box(is_enabled));
            let picker = IconButton::new(
                ("binding-kind", index),
                IconName::ChevronDown,
                i18n::pick(loc, "Choose Beat", "비트 종류 선택"),
                cx.listener(move |ws, event: &ClickEvent, window, cx| {
                    let items = binding_kinds(ws, index);
                    ws.show_menu(event.position(), items, window, cx);
                }),
            )
            .size(10.0);
            property_row(
                ("binding-row", index),
                Some(toggle.into_any_element()),
                label,
                [gain.into_any_element(), picker.into_any_element()],
            )
            .into_any_element()
        })
        .collect();
    section(
        ws,
        "bindings",
        i18n::t(loc, StrKey::BeatToFxBinding),
        true,
        Some(Box::new(|ws, cx| {
            let result = ws.engine.edit_beats("Reset Beat FX", false, |beats| {
                beats.sync.fx_bindings = vel_schema::BeatSyncSettings::default().fx_bindings;
            });
            ws.report("Reset", result);
            cx.notify();
        })),
        rows,
        cx,
    )
}

fn binding_kinds(ws: &StudioWorkspace, index: usize) -> Vec<crate::widgets::MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let current = project
        .audio_sync
        .sync
        .fx_bindings
        .get(index)
        .map(|binding| binding.marker_kind);
    menus::MARKER_KINDS
        .map(|kind| {
            crate::widgets::MenuItem::new(i18n::beat_kind_label(loc, kind), "", move |ws, _, cx| {
                let result = ws.engine.edit_beats("Beat FX Binding", false, |beats| {
                    if let Some(binding) = beats.sync.fx_bindings.get_mut(index) {
                        binding.marker_kind = kind;
                    }
                });
                ws.report("Beat FX", result);
                cx.notify();
            })
            .checked(current == Some(kind))
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_values_settle_on_note_lengths() {
        assert_eq!(
            [0.4, 1.0, 1.6, 3.1, 6.5, 13.0, 16.0].map(nearest_division),
            [1, 1, 2, 4, 8, 16, 16]
        );
    }
}
