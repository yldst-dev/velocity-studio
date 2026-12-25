use std::collections::BTreeSet;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, ContentMask, Context, CursorStyle, ExternalPaths, HitboxBehavior,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, PinchEvent, Pixels, Point,
    ScrollEvent, Window, canvas, div, px,
};
use vel_engine::velocity_ops::{KeyframeEasing, insert_keyframe, move_keyframe, speed_at};
use vel_schema::{Clip, ClipRole, MediaKind, TimeUs, VelocityKeyframe};

use crate::commands::ImportTarget;
use crate::gestures::{Gesture, GraphScale, LANE_HEADER_WIDTH};
use crate::i18n::{self, StrKey};
use crate::icons::IconName;
use crate::paint::{block, diamond, frame, label, line, polygon, rect};
use crate::panels::menus;
use crate::panels::timeline_scene::{paint_playhead_line, playhead_x};
use crate::state::{PanelId, StudioWorkspace};
use crate::theme::{THEME, faded, tabular};
use crate::widgets::{
    FlatButton, HotText, IconButton, PanelFrame, PanelTab, ScrubPhase, checkbox, tooltip,
};

const GRAB_PX: f32 = 8.0;
const CURVE_STEP_PX: f32 = 2.0;
const MIN_HANDLE_PX: f32 = 14.0;

enum GraphHit {
    Key(usize),
    Handle(usize, bool),
}

pub fn render(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let clip = ws
        .selected_video_clip()
        .filter(|clip| clip.asset_id.is_some());
    let is_advanced = ws.is_advanced_graph_open();
    let tabs = vec![
        PanelTab::new(i18n::t(loc, StrKey::PanelSpeedGraph), true).on_close(|ws, _| {
            ws.hide_panel(PanelId::Graph);
        }),
    ];
    let trailing = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            FlatButton::new(
                "toggle-advanced-graph",
                i18n::t(loc, StrKey::AdvancedToggle),
                cx.listener(|ws, _, _, cx| {
                    ws.toggle_section("advanced-graph");
                    cx.notify();
                }),
            )
            .hint(i18n::t(loc, StrKey::AdvancedHint))
            .active(is_advanced),
        )
        .child(
            IconButton::new(
                "graph-fit",
                IconName::Maximize2,
                i18n::t(loc, StrKey::FitClipInView),
                cx.listener(|ws, _, window, cx| ws.focus_speed_keyframes(window, cx)),
            )
            .size(11.0),
        );
    let body = div()
        .size_full()
        .flex()
        .flex_col()
        .child(render_auto_twixtor_bar(ws, cx))
        .when(is_advanced, |this| {
            this.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(render_side(ws, clip.as_ref(), cx))
                    .child(div().flex_none().w(px(1.0)).h_full().bg(THEME.gutter_bg))
                    .child(render_canvas(loc, clip.is_none(), cx)),
            )
            .child(render_buttons(ws, clip.as_ref(), cx))
        })
        .when(!is_advanced, |this| {
            this.child(render_compact_summary(ws, cx))
        });
    PanelFrame::new(PanelId::Graph, tabs, menus::graph)
        .trailing(trailing)
        .render(ws, body, cx)
}

fn render_auto_twixtor_bar(
    ws: &StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let mut kill_count = 0usize;
    let mut footage_count = 0usize;
    for asset in project
        .assets
        .values()
        .filter(|a| a.kind == MediaKind::Video)
    {
        match asset.clip_role {
            ClipRole::KillClip => kill_count += 1,
            ClipRole::FootageClip => footage_count += 1,
            ClipRole::Auto => {
                if !asset.highlights.is_empty() {
                    kill_count += 1;
                } else {
                    footage_count += 1;
                }
            }
        }
    }
    let has_video = kill_count + footage_count > 0;
    let bgm_bpm = project
        .audio_sync
        .bgm_asset_id
        .is_some()
        .then_some(project.audio_sync.bpm);
    let bpm_label = i18n::fmt_bgm_chip(bgm_bpm);

    let drop_chip = |id: &'static str,
                     label_text: String,
                     hint_text: &'static str,
                     target: ImportTarget,
                     cx: &mut Context<StudioWorkspace>| {
        let click_target = target.clone();
        let drop_target = target;
        div()
            .id(id)
            .test_support()
            .flex_none()
            .h(px(22.0))
            .px(px(8.0))
            .rounded(px(2.0))
            .bg(THEME.well_bg)
            .border_1()
            .border_color(THEME.border_hairline)
            .hover(|style| style.bg(THEME.control_hover))
            .flex()
            .items_center()
            .text_size(px(10.5))
            .text_color(THEME.text_primary)
            .font_features(tabular())
            .aria_label(label_text.clone())
            .tooltip(tooltip(hint_text))
            .on_click(cx.listener(move |ws, _, window, cx| {
                ws.import_dialog(click_target.clone(), window, cx);
            }))
            .on_drop(cx.listener(move |ws, paths: &ExternalPaths, _, cx| {
                ws.import_files(paths.paths().to_vec(), drop_target.clone(), cx);
            }))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.border_color(THEME.accent_blue).bg(THEME.control_bg)
            })
            .child(label_text)
    };

    let macro_dial = |id: &'static str,
                      title: &'static str,
                      hint_text: &'static str,
                      which: u8,
                      current: f32,
                      default: f32,
                      cx: &mut Context<StudioWorkspace>| {
        let entity = cx.entity().downgrade();
        let scrubber = HotText::new(
            id,
            current * 100.0,
            (0.0, 100.0),
            move |value, phase, _, cx| {
                let _ = entity.update(cx, |ws, cx| {
                    ws.update_twixtor_macro(which, value, phase == ScrubPhase::Preview, cx);
                });
            },
        )
        .default_value(default * 100.0)
        .decimals(0)
        .suffix("%");
        div()
            .id(gpui_kit::SharedString::from(format!("{id}-wrap")))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0))
            .tooltip(tooltip(hint_text))
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(THEME.text_secondary)
                    .child(title),
            )
            .child(div().flex_none().min_w(px(34.0)).child(scrubber))
    };

    div()
        .id("auto-twixtor-bar")
        .flex_none()
        .w_full()
        .h(px(32.0))
        .px(px(8.0))
        .bg(THEME.chrome_bg)
        .border_b_1()
        .border_color(THEME.gutter_bg)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(drop_chip(
            "drop-kill-zone",
            i18n::fmt_kill_chip(loc, kill_count),
            i18n::t(loc, StrKey::DropKillHint),
            ImportTarget::KillClip,
            cx,
        ))
        .child(drop_chip(
            "drop-footage-zone",
            i18n::fmt_footage_chip(loc, footage_count),
            i18n::t(loc, StrKey::DropFootageHint),
            ImportTarget::FootageClip,
            cx,
        ))
        .child(drop_chip(
            "drop-bgm-zone",
            bpm_label,
            i18n::t(loc, StrKey::DropBgmHint),
            ImportTarget::BgmMusic,
            cx,
        ))
        .child(
            FlatButton::new(
                "auto-twixtor-assemble",
                i18n::t(loc, StrKey::AutoTwixtorBtn),
                cx.listener(|ws, _, _, cx| ws.run_auto_twixtor(cx)),
            )
            .icon(IconName::Sparkles)
            .hint(i18n::t(loc, StrKey::AutoTwixtorHint))
            .active(has_video)
            .disabled(!has_video || ws.busy.is_some()),
        )
        .child(div().flex_1().min_w(px(8.0)))
        .child(macro_dial(
            "macro-twixtor-depth",
            i18n::t(loc, StrKey::MacroDepth),
            i18n::t(loc, StrKey::MacroDepthHint),
            0,
            ws.twixtor_depth,
            0.65,
            cx,
        ))
        .child(macro_dial(
            "macro-whip-snap",
            i18n::t(loc, StrKey::MacroWhip),
            i18n::t(loc, StrKey::MacroWhipHint),
            1,
            ws.whip_snap,
            0.65,
            cx,
        ))
        .child(macro_dial(
            "macro-footage-mix",
            i18n::t(loc, StrKey::MacroMix),
            i18n::t(loc, StrKey::MacroMixHint),
            2,
            ws.footage_mix,
            0.55,
            cx,
        ))
        .child(macro_dial(
            "macro-impact-intensity",
            i18n::t(loc, StrKey::MacroImpact),
            i18n::t(loc, StrKey::MacroImpactHint),
            3,
            ws.impact_intensity,
            0.60,
            cx,
        ))
}

fn render_compact_summary(
    ws: &StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let clip_count: usize = project
        .tracks
        .iter()
        .filter(|t| t.kind == vel_schema::TrackKind::Video)
        .map(|t| t.clips.len())
        .sum();
    let summary = if clip_count == 0 {
        i18n::t(loc, StrKey::EmptyTimelineHint).to_string()
    } else {
        i18n::fmt_compact_summary(
            loc,
            clip_count,
            ws.twixtor_depth,
            ws.whip_snap,
            ws.footage_mix,
            ws.impact_intensity,
        )
    };
    div()
        .flex_1()
        .w_full()
        .px(px(12.0))
        .bg(THEME.graph_bg)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .text_size(px(11.0))
        .text_color(THEME.text_secondary)
        .font_features(tabular())
        .child(div().min_w_0().truncate().child(summary))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(checkbox(
                    "toggle-auto-trim-bgm",
                    i18n::t(loc, StrKey::AutoTrimBgm),
                    ws.auto_trim_bgm,
                    cx.listener(|ws, _, _, cx| ws.toggle_auto_trim_bgm(cx)),
                ))
                .child(checkbox(
                    "toggle-sfx-punch",
                    i18n::t(loc, StrKey::ImpactWhooshSfx),
                    ws.sfx_punch_enabled,
                    cx.listener(|ws, _, _, cx| ws.toggle_sfx_punch(cx)),
                ))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(THEME.text_disabled)
                        .child(i18n::t(loc, StrKey::CompactAdvancedHint)),
                ),
        )
}

fn grid_speeds(max_speed: f32) -> impl Iterator<Item = f32> {
    let step = if max_speed <= 6.0 { 1.0 } else { 2.0 };
    let count = ((max_speed + 0.01) / step).floor().max(0.0) as usize;
    std::iter::once(0.2).chain((1..=count).map(move |index| index as f32 * step))
}

fn render_side(
    ws: &StudioWorkspace,
    clip: Option<&Clip>,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let painting = cx.entity().downgrade();
    let picked = clip.and_then(|clip| {
        let index = *ws.selected_keyframes.iter().next()?;
        Some((clip, index, clip.velocity.keyframes.get(index)?))
    });
    div()
        .relative()
        .flex_none()
        .w(px(LANE_HEADER_WIDTH))
        .h_full()
        .bg(THEME.panel_bg)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let _ = painting.update(cx, |ws, cx| {
                        let scale = ws.graph_scale();
                        let right = f32::from(bounds.right());
                        for speed in grid_speeds(scale.max_speed) {
                            label(
                                format!("{:.0}%", speed * 100.0),
                                0.0,
                                scale.y_of(speed) - 7.0,
                                10.0,
                                THEME.text_secondary,
                            )
                            .paint_right_aligned(
                                right - 7.0,
                                window,
                                cx,
                            );
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(match picked {
            Some((clip, index, kf)) => render_keyframe_fields(ws.locale(), clip, index, kf, cx),
            None => div()
                .w(px(130.0))
                .pt(px(9.0))
                .pl(px(10.0))
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(match clip {
                    Some(clip) if clip.velocity.keyframes.is_empty() => {
                        i18n::t(ws.locale(), StrKey::GraphEmptyHint).to_string()
                    }
                    Some(clip) => {
                        if ws.locale().resolve_locale() == vel_schema::UiLocale::Ko {
                            format!("키프레임 {}개", clip.velocity.keyframes.len())
                        } else {
                            format!("{} keyframes", clip.velocity.keyframes.len())
                        }
                    }
                    None => String::new(),
                })
                .into_any_element(),
        })
}

type KeyframeEditFn = Box<dyn Fn(f32, ScrubPhase, &mut Window, &mut gpui_kit::App)>;

fn render_keyframe_fields(
    loc: vel_schema::UiLocale,
    clip: &Clip,
    index: usize,
    kf: &VelocityKeyframe,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let edit = |label: &'static str, run: fn(&mut Clip, usize, f32)| -> KeyframeEditFn {
        let entity = cx.entity().downgrade();
        let clip_id = clip.id.clone();
        Box::new(move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let result =
                    ws.edit_velocity(label, &clip_id, phase == ScrubPhase::Preview, |clip| {
                        run(clip, index, value)
                    });
                ws.report(label, result);
                cx.notify();
            });
        })
    };
    let time = HotText::new(
        "kf-time",
        kf.local_time_us as f32 / 1e6,
        (0.0, clip.duration_us as f32 / 1e6),
        edit("Keyframe Time", |clip, index, value| {
            let duration_us = clip.duration_us;
            if let Some(speed) = clip.velocity.keyframes.get(index).map(|kf| kf.speed) {
                let at_us = (f64::from(value).max(0.0) * 1e6).round() as TimeUs;
                move_keyframe(&mut clip.velocity, duration_us, index, at_us, speed);
            }
        }),
    )
    .default_value(kf.local_time_us as f32 / 1e6)
    .step(0.01)
    .decimals(2)
    .suffix(" s");
    let speed = HotText::new(
        "kf-speed",
        kf.speed * 100.0,
        (10.0, 1_000.0),
        edit("Keyframe Speed", |clip, index, value| {
            if let Some(kf) = clip.velocity.keyframes.get_mut(index) {
                kf.speed = value / 100.0;
            }
        }),
    )
    .default_value(100.0)
    .suffix("%");
    let influence_in = HotText::new(
        "kf-in",
        kf.handle_in[0] * 100.0,
        (0.0, 100.0),
        edit("Incoming Influence", |clip, index, value| {
            if let Some(kf) = clip.velocity.keyframes.get_mut(index) {
                kf.handle_in[0] = value / 100.0;
            }
        }),
    )
    .default_value(33.0)
    .decimals(0)
    .suffix("%");
    let influence_out = HotText::new(
        "kf-out",
        kf.handle_out[0] * 100.0,
        (0.0, 100.0),
        edit("Outgoing Influence", |clip, index, value| {
            if let Some(kf) = clip.velocity.keyframes.get_mut(index) {
                kf.handle_out[0] = value / 100.0;
            }
        }),
    )
    .default_value(33.0)
    .decimals(0)
    .suffix("%");
    div()
        .w(px(136.0))
        .pt(px(5.0))
        .children(
            [
                ("Time", i18n::pick(loc, "Time", "시간"), time),
                ("Speed", i18n::pick(loc, "Speed", "속도"), speed),
                ("In", i18n::pick(loc, "In", "진입"), influence_in),
                ("Out", i18n::pick(loc, "Out", "진출"), influence_out),
            ]
            .map(|(id_key, label_text, value)| {
                div()
                    .id(gpui_kit::SharedString::from(format!("kf-row-{id_key}")))
                    .flex_none()
                    .h(px(22.0))
                    .w_full()
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .w(px(42.0))
                            .text_size(px(11.0))
                            .text_color(THEME.text_secondary)
                            .child(label_text),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .child(value.into_any_element()),
                    )
            }),
        )
        .into_any_element()
}

fn render_buttons(
    ws: &StudioWorkspace,
    clip: Option<&Clip>,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let has_keyframes = clip.is_some_and(|clip| !clip.velocity.keyframes.is_empty());
    let ease = |id: &'static str,
                label: &'static str,
                hint: &'static str,
                easing: KeyframeEasing,
                cx: &mut Context<StudioWorkspace>| {
        FlatButton::new(
            id,
            label,
            cx.listener(move |ws, _, _, cx| ws.ease_selection(easing, cx)),
        )
        .hint(hint)
        .disabled(!has_keyframes)
    };
    let loc = ws.locale();
    let has_sync_markers = clip.is_some_and(|clip| !ws.clip_sync_marker_locals(clip).is_empty());
    div()
        .flex_none()
        .w_full()
        .h(px(32.0))
        .px(px(8.0))
        .bg(THEME.panel_bg)
        .border_t_1()
        .border_color(THEME.gutter_bg)
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(ease(
            "f9-ease",
            i18n::t(loc, StrKey::EasyEaseBtn),
            i18n::pick(
                loc,
                "Easy Ease the selected keyframes (F9)",
                "선택한 키프레임에 이지 이즈 적용 (F9)",
            ),
            KeyframeEasing::EasyEase,
            cx,
        ))
        .child(ease(
            "linear",
            i18n::t(loc, StrKey::LinearBtn),
            i18n::pick(
                loc,
                "Straight speed changes between keyframes",
                "키프레임 사이를 선형 속도로 연결",
            ),
            KeyframeEasing::Linear,
            cx,
        ))
        .child(ease(
            "whip",
            i18n::t(loc, StrKey::Whip85Btn),
            i18n::pick(
                loc,
                "Snap between speeds with 85% influence",
                "85% 영향도로 급격한 속도 전환 적용",
            ),
            KeyframeEasing::Whip,
            cx,
        ))
        .child(
            FlatButton::new(
                "pin-lock",
                i18n::t(loc, StrKey::PinLockBtn),
                cx.listener(|ws, _, _, cx| ws.toggle_pin_lock(cx)),
            )
            .hint(i18n::pick(
                loc,
                "Keep pinned frames on their beat while the curve changes",
                "커브를 수정해도 고정된 프레임을 비트에 유지",
            ))
            .active(ws.is_pin_locked)
            .disabled(clip.is_none()),
        )
        .child(
            FlatButton::new(
                "impact-dip",
                i18n::pick(loc, "Impact Dip", "임팩트 딥"),
                cx.listener(|ws, _, _, cx| ws.insert_impact_dip_here(cx)),
            )
            .hint(i18n::pick(
                loc,
                "Drop a Twixtor 18%-to-380% whip dip at the playhead",
                "플레이헤드 위치에 18%→380% 트윅스터 임팩트 딥 삽입",
            ))
            .disabled(clip.is_none()),
        )
        .child(
            FlatButton::new(
                "sync-markers",
                i18n::pick(loc, "Sync Markers", "마커 싱크"),
                cx.listener(|ws, _, _, cx| ws.sync_velocity_markers(cx)),
            )
            .hint(i18n::pick(
                loc,
                "Fit an elastic Twixtor curve across every clip or kill marker",
                "모든 클립·킬 마커에 탄성 트윅스터 커브 자동 맞춤",
            ))
            .disabled(!has_sync_markers),
        )
        .child(div().flex_1())
        .child(
            FlatButton::new(
                "add-kf",
                i18n::pick(loc, "Add KF", "키프레임 +"),
                cx.listener(|ws, _, _, cx| ws.add_speed_keyframe(cx)),
            )
            .hint(i18n::pick(
                loc,
                "Add a keyframe at the playhead (Shift+B)",
                "플레이헤드에 키프레임 추가 (Shift+B)",
            ))
            .disabled(clip.is_none()),
        )
        .child(
            FlatButton::new(
                "del-kf",
                i18n::pick(loc, "Del KF", "키프레임 -"),
                cx.listener(|ws, _, _, cx| ws.delete_keyframes(cx)),
            )
            .hint(i18n::pick(
                loc,
                "Delete the selected keyframes (Delete)",
                "선택한 키프레임 삭제 (Delete)",
            ))
            .disabled(ws.selected_keyframes.is_empty()),
        )
}

fn render_canvas(
    loc: vel_schema::UiLocale,
    is_empty: bool,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let measuring = cx.entity().downgrade();
    let painting = cx.entity().downgrade();
    div()
        .id("speed-graph")
        .test_support()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(THEME.graph_bg)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                window.prevent_default();
                ws.focus_handle.focus(window, cx);
                ws.press_graph(event, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                if let Some((clip_id, marker_id)) = ws.graph_clip_marker_at(event.position) {
                    ws.selected_markers.clear();
                    ws.selected_clip_marker = Some((clip_id.clone(), marker_id.clone()));
                    let items = menus::clip_marker(ws, &clip_id, &marker_id);
                    ws.show_menu(event.position, items, window, cx);
                    return;
                }
                if let Some(GraphHit::Key(index) | GraphHit::Handle(index, _)) =
                    ws.graph_hit(event.position)
                    && !ws.selected_keyframes.contains(&index)
                {
                    ws.selected_keyframes = BTreeSet::from([index]);
                }
                let items = menus::keyframe(ws);
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .on_mouse_move(cx.listener(|ws, event: &MouseMoveEvent, _, cx| {
            if ws.modal.is_some() || ws.menu.is_some() || ws.gesture.is_some() {
                return;
            }
            if cx.has_active_drag() || event.pressed_button.is_some() || ws.drop_hint.is_some() {
                if ws.engine.current_skim_us().is_some() {
                    ws.engine.skim(None);
                    cx.notify();
                }
                return;
            }
            let cursor = if ws.graph_clip_marker_at(event.position).is_some() {
                CursorStyle::ResizeLeftRight
            } else {
                match ws.graph_hit(event.position) {
                    Some(GraphHit::Key(_)) => CursorStyle::OpenHand,
                    Some(GraphHit::Handle(..)) => CursorStyle::Crosshair,
                    None => CursorStyle::Arrow,
                }
            };
            let mut changed = false;
            if ws.is_skimming && !ws.is_playing() && !ws.is_source_open() {
                let end_us = ws.engine.project().playback_end_us();
                let snapped = ws.snap_skim_us(event.position.x, event.modifiers);
                let next_skim = (snapped <= end_us).then_some(snapped);
                if ws.engine.current_skim_us() != next_skim {
                    ws.engine.skim(next_skim);
                    changed = true;
                }
            }
            if ws.cursor != cursor {
                ws.cursor = cursor;
                changed = true;
            }
            if changed {
                cx.notify();
            }
        }))
        .on_hover(cx.listener(|ws, is_hovered: &bool, _, cx| {
            if !is_hovered && ws.engine.current_skim_us().is_some() {
                ws.engine.skim(None);
                cx.notify();
            }
        }))
        .on_scroll(cx.listener(|ws, event: &ScrollEvent, _, cx| {
            ws.wheel_timeline(event, cx);
            cx.stop_propagation();
        }))
        .on_pinch(cx.listener(|ws, event: &PinchEvent, _, cx| {
            if !event.delta.is_finite() {
                return;
            }
            let time_us = ws.time_at_x(event.position.x);
            ws.view
                .zoom_about(time_us, (1.0 + event.delta).clamp(0.5, 2.0));
            cx.notify();
        }))
        .child(
            canvas(
                move |bounds, window, cx| {
                    let _ = measuring.update(cx, |ws, cx| {
                        if ws.areas.graph.replace(bounds) != bounds {
                            cx.on_next_frame(window, |_, _, cx| cx.notify());
                        }
                    });
                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                },
                move |bounds, hitbox, window, cx| {
                    let _ = painting.update(cx, |ws, cx| {
                        window.set_cursor_style(ws.cursor, &hitbox);
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            paint_graph(ws, bounds, window, cx);
                        });
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .when(is_empty, |this| {
            this.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .child(i18n::pick(
                        loc,
                        "Select a video clip to shape its speed",
                        "속도를 조절할 비디오 클립을 선택하세요",
                    )),
            )
        })
}

struct Curve<'a> {
    ws: &'a StudioWorkspace,
    scale: GraphScale,
    clip: &'a Clip,
}

impl Curve<'_> {
    fn x_of(&self, local_us: TimeUs) -> f32 {
        self.scale.left
            + self
                .ws
                .view
                .x_of(self.clip.timeline_start_us.saturating_add(local_us))
    }

    fn point(&self, kf: &VelocityKeyframe) -> (f32, f32) {
        (self.x_of(kf.local_time_us), self.scale.y_of(kf.speed))
    }

    fn handle(&self, index: usize, is_out: bool) -> Option<(f32, f32)> {
        let keyframes = &self.clip.velocity.keyframes;
        let kf = keyframes.get(index)?;
        let other = keyframes.get(if is_out {
            index.checked_add(1)?
        } else {
            index.checked_sub(1)?
        })?;
        let [raw_influence, raw_rise] = if is_out { kf.handle_out } else { kf.handle_in };
        let influence = if raw_influence.is_finite() {
            raw_influence.clamp(0.0, 1.0)
        } else {
            0.33
        };
        let rise = if raw_rise.is_finite() { raw_rise } else { 0.0 };
        let base_speed = if kf.speed.is_finite() { kf.speed } else { 1.0 };
        let width = self
            .ws
            .view
            .width_of(kf.local_time_us.abs_diff(other.local_time_us));
        let reach = (influence * width).max(MIN_HANDLE_PX);
        let x = self.x_of(kf.local_time_us) + if is_out { reach } else { -reach };
        Some((x, self.scale.y_of(base_speed + rise)))
    }
}

fn paint_graph(
    ws: &StudioWorkspace,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let scale = ws.graph_scale();
    let (left, right) = (f32::from(bounds.left()), f32::from(bounds.right()));
    let (top, bottom) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
    let y_unity = scale.y_of(1.0).clamp(top, bottom);
    block(
        left,
        y_unity,
        right,
        bottom,
        faded(THEME.accent_blue, 0.045),
        window,
    );
    for speed in grid_speeds(scale.max_speed) {
        let y = scale.y_of(speed).round();
        let color = if (speed - 1.0).abs() < 0.01 {
            THEME.border_hairline
        } else {
            THEME.graph_grid
        };
        block(left, y, right, y + 1.0, color, window);
    }
    let project = ws.engine.project();
    let visible_markers = project
        .audio_sync
        .markers
        .iter()
        .filter(|marker| ws.shows_beat(marker.kind))
        .map(|marker| left + ws.view.x_of(marker.time_us))
        .filter(|x| (left..=right).contains(x))
        .count();
    let opacity = ((right - left) / visible_markers.max(1) as f32 / 90.0).clamp(0.05, 0.3);
    for marker in &project.audio_sync.markers {
        if !ws.shows_beat(marker.kind) {
            continue;
        }
        let x = left + ws.view.x_of(marker.time_us);
        if !(left..=right).contains(&x) {
            continue;
        }
        let x = x.round();
        let line_alpha = if marker.kind == vel_schema::BeatKind::Drop {
            0.45
        } else {
            opacity
        };
        block(
            x,
            top,
            x + 1.0,
            bottom,
            faded(THEME.marker(marker.kind), line_alpha),
            window,
        );
    }
    let playhead = playhead_x(ws, left);
    let clip = ws
        .selected_video_clip()
        .filter(|clip| clip.asset_id.is_some());
    if let Some(clip) = &clip {
        for marker in &clip.markers {
            let is_picked = ws
                .selected_clip_marker
                .as_ref()
                .is_some_and(|(cid, mid)| *cid == clip.id && *mid == marker.id);
            let mx = (left
                + ws.view
                    .x_of(clip.timeline_start_us.saturating_add(marker.local_time_us)))
            .round();
            if (left..=right).contains(&mx) {
                block(
                    if is_picked { mx - 0.5 } else { mx },
                    top,
                    if is_picked { mx + 1.5 } else { mx + 1.0 },
                    bottom,
                    faded(
                        if is_picked {
                            THEME.text_primary
                        } else {
                            THEME.telemetry_ok
                        },
                        if is_picked { 0.9 } else { 0.5 },
                    ),
                    window,
                );
                if is_picked {
                    polygon(
                        &[
                            (mx - 5.5, top),
                            (mx + 5.5, top),
                            (mx + 5.5, top + 6.0),
                            (mx, top + 11.0),
                            (mx - 5.5, top + 6.0),
                        ],
                        THEME.text_primary,
                        window,
                    );
                }
                polygon(
                    &[
                        (mx - 4.5, top),
                        (mx + 4.5, top),
                        (mx + 4.5, top + 5.5),
                        (mx, top + 9.5),
                        (mx - 4.5, top + 5.5),
                    ],
                    THEME.telemetry_ok,
                    window,
                );
            }
        }
        let curve = Curve { ws, scale, clip };
        paint_curve(&curve, (left, right), (top, bottom), window);
    }
    if let Some(Gesture::SpeedMarquee { start, end, .. }) = &ws.gesture
        && f32::from(start.x - end.x)
            .abs()
            .max(f32::from(start.y - end.y).abs())
            > 3.0
    {
        frame(
            rect(
                f32::from(start.x.min(end.x)),
                f32::from(start.y.min(end.y)),
                f32::from(start.x.max(end.x)),
                f32::from(start.y.max(end.y)),
            ),
            faded(THEME.accent_blue, 0.14),
            THEME.accent_blue,
            0.0,
            window,
        );
    }
    if playhead >= left - 8.0 && playhead <= right + 8.0 {
        paint_playhead_line(playhead, top, bottom, window);
        let time_us = ws.engine.program_time_us();
        if let Some(clip) = &clip
            && (clip.timeline_start_us..=clip.end_us()).contains(&time_us)
        {
            let speed = speed_at(&clip.velocity, time_us - clip.timeline_start_us);
            let badge_top = (scale.y_of(speed) - 26.0).max(top + 3.0);
            let badge_x = if playhead + 56.0 > right {
                (playhead - 46.0).max(left + 4.0)
            } else {
                playhead + 10.0
            };
            label(
                format!("{:.0}%", speed * 100.0),
                badge_x,
                badge_top + 1.0,
                10.5,
                THEME.gutter_bg,
            )
            .semibold()
            .paint_badge(badge_top, 16.0, THEME.accent_blue, window, cx);
            diamond(playhead, scale.y_of(speed), 3.0, THEME.text_primary, window);
        }
    }
    if let Some(skim_us) = ws.engine.current_skim_us() {
        let sx = (left + ws.view.x_of(skim_us)).round();
        if sx >= left && sx <= right {
            block(sx, top, sx + 1.0, bottom, THEME.vu_amber, window);
            if let Some(clip) = &clip
                && (clip.timeline_start_us..=clip.end_us()).contains(&skim_us)
            {
                let speed = speed_at(&clip.velocity, skim_us - clip.timeline_start_us);
                let sy = scale.y_of(speed);
                let badge_top = (sy - 26.0).max(top + 3.0);
                let place_left = (sx - playhead).abs() < 56.0 || sx + 56.0 > right;
                let text_x = if place_left {
                    (sx - 44.0).max(left + 4.0)
                } else {
                    sx + 10.0
                };
                label(
                    format!("{:.0}%", speed * 100.0),
                    text_x,
                    badge_top + 1.0,
                    10.5,
                    THEME.gutter_bg,
                )
                .semibold()
                .paint_badge(badge_top, 16.0, THEME.vu_amber, window, cx);
                diamond(sx, sy, 3.0, THEME.vu_amber, window);
            }
        }
    }
}

fn paint_curve(
    curve: &Curve,
    (left, right): (f32, f32),
    (top, bottom): (f32, f32),
    window: &mut Window,
) {
    let Curve { ws, scale, clip } = curve;
    let start = curve.x_of(0);
    let end = curve.x_of(clip.duration_us);
    let shade = faded(THEME.gutter_bg, 0.35);
    block(left, top, start, bottom, shade, window);
    block(end, top, right, bottom, shade, window);
    for x in [start, end] {
        block(
            x.round(),
            top,
            x.round() + 1.0,
            bottom,
            THEME.border_hairline,
            window,
        );
    }
    for pin in &clip.beat_pins {
        let x = curve.x_of(pin.local_time_us).round();
        block(x, top, x + 1.0, bottom, THEME.vu_amber, window);
        block(
            x - 3.0,
            bottom - 7.0,
            x + 4.0,
            bottom,
            THEME.vu_amber,
            window,
        );
    }
    let (from, to) = (start.max(left - 4.0), end.min(right + 4.0));
    if from.is_finite() && to.is_finite() && to > from {
        let span = (to - from).min(16_384.0);
        let max_points = 4_096usize;
        let step = CURVE_STEP_PX.max(span / max_points as f32);
        let mut points = Vec::with_capacity(((span / step) as usize + 2).min(max_points + 2));
        let mut x = from;
        for _ in 0..=max_points {
            let local_us = ws.view.span_us(x - start).min(clip.duration_us);
            points.push((x, scale.y_of(speed_at(&clip.velocity, local_us))));
            if x >= to {
                break;
            }
            x = (x + step).min(to);
        }
        line(&points, 1.75, THEME.curve_blue, window);
    }
    for (index, kf) in clip.velocity.keyframes.iter().enumerate() {
        let (x, y) = curve.point(kf);
        let is_selected = ws.selected_keyframes.contains(&index);
        if is_selected {
            for is_out in [false, true] {
                if let Some((hx, hy)) = curve.handle(index, is_out) {
                    line(&[(x, y), (hx, hy)], 1.0, THEME.text_secondary, window);
                    frame(
                        rect(hx - 3.5, hy - 3.5, hx + 3.5, hy + 3.5),
                        THEME.check_fill,
                        THEME.text_secondary,
                        3.5,
                        window,
                    );
                }
            }
        }
        diamond(
            x,
            y,
            if is_selected { 6.5 } else { 5.5 },
            THEME.gutter_bg,
            window,
        );
        diamond(
            x,
            y,
            if is_selected { 5.5 } else { 4.5 },
            if is_selected {
                THEME.text_primary
            } else {
                THEME.curve_blue
            },
            window,
        );
    }
}

impl StudioWorkspace {
    fn graph_hit(&self, position: Point<Pixels>) -> Option<GraphHit> {
        let clip = self.selected_video_clip()?;
        let curve = Curve {
            ws: self,
            scale: self.graph_scale(),
            clip: &clip,
        };
        let (px_x, px_y) = (f32::from(position.x), f32::from(position.y));
        let distance = |(x, y): (f32, f32)| (x - px_x).abs().max((y - px_y).abs());
        let key = clip
            .velocity
            .keyframes
            .iter()
            .enumerate()
            .map(|(index, kf)| (distance(curve.point(kf)), index))
            .filter(|(reach, _)| *reach <= GRAB_PX)
            .min_by(|(a, _), (b, _)| a.total_cmp(b));
        if let Some((_, index)) = key {
            return Some(GraphHit::Key(index));
        }
        self.selected_keyframes
            .iter()
            .flat_map(|index| [(*index, false), (*index, true)])
            .find(|(index, is_out)| {
                curve
                    .handle(*index, *is_out)
                    .is_some_and(|handle| distance(handle) <= GRAB_PX)
            })
            .map(|(index, is_out)| GraphHit::Handle(index, is_out))
    }

    fn add_key_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let time_us = self.time_at_x(position.x);
        let clip = self.selected_video_clip().filter(|clip| {
            clip.asset_id.is_some() && (clip.timeline_start_us..=clip.end_us()).contains(&time_us)
        });
        let Some(clip) = clip else {
            return;
        };
        let raw_speed = self.graph_scale().speed_at(f32::from(position.y));
        let speed = if raw_speed.is_finite() {
            raw_speed.clamp(0.1, 10.0)
        } else {
            1.0
        };
        let mut index = 0;
        let result = self.edit_velocity("Add Speed Keyframe", &clip.id, false, |clip| {
            let local_us = time_us - clip.timeline_start_us;
            index = insert_keyframe(&mut clip.velocity, clip.duration_us, local_us);
            clip.velocity.keyframes[index].speed = (speed * 100.0).round() / 100.0;
        });
        if self.report("Add Keyframe", result).is_some() {
            self.selected_keyframes = BTreeSet::from([index]);
        }
        cx.notify();
    }

    fn clip_locked_track_name(&self, clip_id: &vel_schema::EntityId) -> Option<String> {
        self.engine
            .project()
            .tracks
            .iter()
            .find(|t| t.locked && t.clips.iter().any(|c| c.id == *clip_id))
            .map(|t| t.name.clone())
    }

    fn warn_locked_track(&mut self, track_name: &str, cx: &mut Context<Self>) {
        let loc = self.locale();
        let detail = if loc == vel_schema::UiLocale::Ko {
            format!("{track_name} 트랙 잠금을 해제한 뒤 편집하세요")
        } else {
            format!("Unlock {track_name} to edit it")
        };
        self.toast(i18n::pick(loc, "Track locked", "트랙 잠금됨"), detail, true);
        cx.notify();
    }

    fn press_graph(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((clip_id, marker_id)) = self.graph_clip_marker_at(event.position) {
            if let Some(track_name) = self.clip_locked_track_name(&clip_id) {
                self.warn_locked_track(&track_name, cx);
                return;
            }
            self.selected_markers.clear();
            self.selected_clip_marker = Some((clip_id.clone(), marker_id.clone()));
            self.begin_gesture(
                Gesture::ClipMarker {
                    clip_id,
                    marker_id,
                    grab_x: f32::from(event.position.x),
                    has_moved: false,
                },
                window,
                cx,
            );
            return;
        }
        self.selected_clip_marker = None;
        let clip_id = self.selected_video_clip().map(|clip| clip.id);
        match (self.graph_hit(event.position), clip_id) {
            (Some(GraphHit::Key(index)), Some(clip_id)) => {
                if let Some(track_name) = self.clip_locked_track_name(&clip_id) {
                    self.warn_locked_track(&track_name, cx);
                    return;
                }
                if event.modifiers.shift || event.modifiers.platform {
                    if !self.selected_keyframes.remove(&index) {
                        self.selected_keyframes.insert(index);
                    }
                    cx.notify();
                    return;
                }
                if !self.selected_keyframes.contains(&index) {
                    self.selected_keyframes = BTreeSet::from([index]);
                }
                self.begin_gesture(
                    Gesture::SpeedKey {
                        clip_id,
                        index,
                        grab: event.position,
                        has_moved: false,
                    },
                    window,
                    cx,
                );
            }
            (Some(GraphHit::Handle(index, is_out)), Some(clip_id)) => {
                if let Some(track_name) = self.clip_locked_track_name(&clip_id) {
                    self.warn_locked_track(&track_name, cx);
                    return;
                }
                self.begin_gesture(
                    Gesture::SpeedHandle {
                        clip_id,
                        index,
                        is_out,
                    },
                    window,
                    cx,
                );
            }
            (_, clip_id) => {
                if event.click_count >= 2 {
                    if let Some(ref cid) = clip_id
                        && let Some(track_name) = self.clip_locked_track_name(cid)
                    {
                        self.warn_locked_track(&track_name, cx);
                        return;
                    }
                    self.add_key_at(event.position, cx);
                    return;
                }
                let playhead = playhead_x(self, self.graph_scale().left);
                if (f32::from(event.position.x) - playhead).abs() <= GRAB_PX
                    && !event.modifiers.platform
                {
                    let raw_us = self.time_at_x(event.position.x);
                    self.begin_gesture(Gesture::Scrub, window, cx);
                    let time_us = if event.modifiers.shift {
                        self.snapped_scrub(raw_us)
                    } else {
                        self.snap_line_us = None;
                        vel_engine::edit_ops::snap_to_frame(raw_us, self.engine.project().meta.fps)
                    };
                    self.scrub_to(time_us);
                    return;
                }
                let extends = event.modifiers.shift || event.modifiers.platform;
                let kept = if extends {
                    self.selected_keyframes.clone()
                } else {
                    self.selected_keyframes.clear();
                    BTreeSet::new()
                };
                self.begin_gesture(
                    Gesture::SpeedMarquee {
                        start: event.position,
                        end: event.position,
                        kept,
                    },
                    window,
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_lines_match_the_reference_scale() {
        assert_eq!(
            grid_speeds(5.0).collect::<Vec<_>>(),
            [0.2, 1.0, 2.0, 3.0, 4.0, 5.0]
        );
        assert_eq!(
            grid_speeds(10.0).collect::<Vec<_>>(),
            [0.2, 2.0, 4.0, 6.0, 8.0, 10.0]
        );
    }
}
