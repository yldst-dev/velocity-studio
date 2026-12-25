use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, DragMoveEvent, ExternalPaths, FontWeight,
    HitboxBehavior, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, PinchEvent, Pixels,
    Point, ScrollEvent, SharedString, canvas, div, px,
};
use vel_engine::edit_ops::clip_link_group;
use vel_schema::{BeatKind, EntityId, MediaKind, ProjectSchema, Track, TrackKind};

use crate::commands::ImportTarget;
use crate::format::beat_label;
use crate::gestures::{Gesture, LANE_HEADER_WIDTH, RULER_HEIGHT, SCROLLBAR_SIZE};
use crate::i18n::{self, StrKey};
use crate::icons::{IconName, icon};
use crate::paint::measure;
use crate::panels::browser::{AssetDrag, PresetDrag, TransitionDrag};
use crate::panels::monitor::timecode_field;
use crate::panels::{menus, timeline_scene};
use crate::state::{BGM_CLIP_ID, LaneRow, PanelId, SnapMode, StudioWorkspace, Tool, WorkspaceTab};
use crate::theme::THEME;
use crate::widgets::{IconButton, MenuItem, PanelFrame, PanelTab, flat_select, tooltip, vu_meter};

const TOOL_STRIP_WIDTH: f32 = 34.0;
const WHEEL_LINE_PX: f32 = 40.0;

const TOOLS: [(Tool, IconName, &str, StrKey); 8] = [
    (
        Tool::Select,
        IconName::MousePointer2,
        "Selection Tool (V)",
        StrKey::ToolSelect,
    ),
    (
        Tool::TrackSelectForward,
        IconName::ArrowRightFromLine,
        "Track Select Forward Tool (A)",
        StrKey::ToolTrackSelectForward,
    ),
    (
        Tool::TrackSelectBackward,
        IconName::ArrowLeftFromLine,
        "Track Select Backward Tool (Shift+A)",
        StrKey::ToolTrackSelectBackward,
    ),
    (
        Tool::Razor,
        IconName::Scissors,
        "Razor Tool (C)",
        StrKey::ToolRazor,
    ),
    (
        Tool::Ripple,
        IconName::FoldHorizontal,
        "Ripple Edit Tool (B)",
        StrKey::ToolRipple,
    ),
    (
        Tool::Slip,
        IconName::MoveHorizontal,
        "Slip Tool (Y)",
        StrKey::ToolSlip,
    ),
    (
        Tool::Hand,
        IconName::Hand,
        "Hand Tool (H)",
        StrKey::ToolHand,
    ),
    (
        Tool::Zoom,
        IconName::Search,
        "Zoom Tool (Z)",
        StrKey::ToolZoom,
    ),
];

pub fn render(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    load_waveforms(ws, &project, cx);
    ws.scroll_rows(0.0);
    let title = match ws.workspace {
        WorkspaceTab::BeatSync => i18n::t(loc, StrKey::TimelineBeatGrid).to_string(),
        _ => format!(
            "{}: {}",
            i18n::t(loc, StrKey::TimelinePrefix),
            project.meta.name
        ),
    };
    let tabs = vec![PanelTab::new(title, true)];
    let trailing = render_header_tools(ws, &project, cx);
    let meter = ws.meter;
    let body = div()
        .size_full()
        .flex()
        .when(ws.workspace == WorkspaceTab::Edit, |this| {
            this.child(render_tool_strip(ws, cx)).child(gutter())
        })
        .child(render_lane_headers(ws, &project, cx))
        .child(gutter())
        .child(render_canvas(ws, &project, cx))
        .when(ws.workspace != WorkspaceTab::Velocity, |this| {
            this.child(gutter()).child(vu_meter(
                meter,
                cx.listener(|ws, _, _, cx| {
                    ws.engine.reset_clip_light();
                    cx.notify();
                }),
            ))
        });
    PanelFrame::new(PanelId::Timeline, tabs, menus::timeline)
        .trailing(trailing)
        .render(ws, body, cx)
}

fn gutter() -> impl IntoElement {
    div().flex_none().w(px(1.0)).h_full().bg(THEME.gutter_bg)
}

fn load_waveforms(
    ws: &mut StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) {
    let mut wanted: BTreeSet<EntityId> = project
        .tracks
        .iter()
        .filter(|track| matches!(track.kind, TrackKind::Audio | TrackKind::Video))
        .flat_map(|track| &track.clips)
        .filter_map(|clip| clip.asset_id.clone())
        .collect();
    wanted.extend(project.audio_sync.bgm_asset_id.clone());
    for asset_id in wanted {
        ws.load_waveform(&asset_id, cx);
    }
}

fn render_header_tools(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement + use<> {
    let is_beat = ws.workspace == WorkspaceTab::BeatSync;
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .pr(px(4.0))
        .when(is_beat, |this| {
            let loc = ws.locale();
            let division = project.audio_sync.sync.grid_division;
            this.child(flat_select(
                "snap-select",
                format!(
                    "{}: {}",
                    i18n::pick(loc, "Snap", "스냅"),
                    i18n::snap_mode_label(loc, ws.snap)
                ),
                menus::snap_items,
                cx,
            ))
            .child(flat_select(
                "grid-select",
                format!("1/{division} {}", i18n::pick(loc, "Bar", "마디")),
                grid_items,
                cx,
            ))
            .child(div().w(px(4.0)))
            .children(
                [
                    BeatKind::Kick,
                    BeatKind::Snare,
                    BeatKind::Drop,
                    BeatKind::Custom,
                ]
                .map(|kind| render_beat_filter(ws, kind, cx)),
            )
            .child(div().w(px(4.0)))
        })
        .when(ws.workspace == WorkspaceTab::Velocity, |this| {
            let loc = ws.locale();
            this.children(TOOLS.map(|(tool, name, id, key)| {
                IconButton::new(
                    id,
                    name,
                    i18n::t(loc, key),
                    cx.listener(move |ws, _, _, cx| ws.pick_tool(tool, cx)),
                )
                .size(12.0)
                .selected(ws.tool == tool)
            }))
        })
        .child(render_zoom_slider(ws, cx))
}

pub fn grid_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let current = ws.engine.project().audio_sync.sync.grid_division;
    [1, 2, 4, 8, 16]
        .map(|division| {
            MenuItem::new(
                format!("1/{division} {}", i18n::pick(loc, "Bar", "마디")),
                "",
                move |ws, _, cx| {
                    let result = ws.engine.edit_beats("Set Grid", false, |beats| {
                        beats.sync.grid_division = division
                    });
                    ws.report("Grid", result);
                    cx.notify();
                },
            )
            .checked(current == division)
        })
        .into()
}

fn render_beat_filter(
    ws: &StudioWorkspace,
    kind: BeatKind,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement + use<> {
    let label = beat_label(kind);
    let shown_label = i18n::beat_kind_label(ws.locale(), kind);
    let is_shown = ws.shows_beat(kind);
    div()
        .id(SharedString::from(format!("filter-{label}")))
        .test_support()
        .h(px(20.0))
        .px(px(4.0))
        .rounded(px(2.0))
        .hover(|style| style.bg(THEME.control_hover))
        .flex()
        .items_center()
        .gap(px(5.0))
        .text_size(px(11.0))
        .text_color(if is_shown {
            THEME.text_primary
        } else {
            THEME.text_disabled
        })
        .aria_label(format!("Show {label}"))
        .aria_selected(is_shown)
        .on_click(cx.listener(move |ws, _, _, cx| {
            if !ws.hidden_beats.remove(label) {
                ws.hidden_beats.insert(label);
            }
            cx.notify();
        }))
        .child(
            div()
                .size(px(7.0))
                .rounded_full()
                .border_1()
                .border_color(THEME.marker(kind))
                .when(is_shown, |this| this.bg(THEME.marker(kind))),
        )
        .child(shown_label)
}

fn render_zoom_slider(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> impl IntoElement {
    let loc = ws.locale();
    let ratio = ws.zoom_ratio();
    let area = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measured = Rc::clone(&area);
    div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(
            IconButton::new(
                "zoom-out",
                IconName::Minus,
                i18n::pick(loc, "Zoom Out (-)", "축소 (-)"),
                cx.listener(|ws, _, _, cx| ws.zoom_timeline(1.0 / 1.4, cx)),
            )
            .size(12.0),
        )
        .child(
            div()
                .id("zoom-slider")
                .test_support()
                .relative()
                .w(px(76.0))
                .h(px(18.0))
                .aria_label("Timeline Zoom")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                        ws.begin_gesture(Gesture::ZoomSlider { area: area.get() }, window, cx);
                        ws.track_pointer(event.position, event.modifiers, cx);
                    }),
                )
                .child(measure(measured))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(8.0))
                        .h(px(2.0))
                        .bg(THEME.control_active),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(ratio * 67.0))
                        .top(px(4.5))
                        .size(px(9.0))
                        .rounded_full()
                        .bg(THEME.check_fill),
                ),
        )
        .child(
            IconButton::new(
                "zoom-in",
                IconName::Plus,
                i18n::pick(loc, "Zoom In (+)", "확대 (+)"),
                cx.listener(|ws, _, _, cx| ws.zoom_timeline(1.4, cx)),
            )
            .size(12.0),
        )
        .child(
            IconButton::new(
                "zoom-fit",
                IconName::Maximize2,
                i18n::pick(loc, "Fit Timeline (\\)", "타임라인 맞춤 (\\)"),
                cx.listener(|ws, _, _, cx| ws.fit_timeline(cx)),
            )
            .size(11.0),
        )
}

fn render_tool_strip(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> impl IntoElement {
    div()
        .id("tool-strip")
        .flex_none()
        .w(px(TOOL_STRIP_WIDTH))
        .h_full()
        .overflow_y_scroll()
        .bg(THEME.panel_bg)
        .flex()
        .flex_col()
        .items_center()
        .pt(px(5.0))
        .gap(px(3.0))
        .children(TOOLS.map(|(tool, name, id, key)| {
            let is_active = ws.tool == tool;
            let label = i18n::t(ws.locale(), key);
            div()
                .id(id)
                .test_support()
                .flex_none()
                .size(px(25.0))
                .rounded(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .aria_label(label)
                .aria_selected(is_active)
                .tooltip(tooltip(label))
                .map(|this| {
                    if is_active {
                        this.bg(THEME.accent_blue)
                    } else {
                        this.hover(|style| style.bg(THEME.control_hover))
                    }
                })
                .on_click(cx.listener(move |ws, _, _, cx| ws.pick_tool(tool, cx)))
                .child(icon(
                    name,
                    14.0,
                    if is_active {
                        THEME.gutter_bg
                    } else {
                        THEME.text_secondary
                    },
                ))
        }))
}

fn render_lane_headers(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let rows = ws.lane_rows();
    let ordered_ids: Vec<EntityId> = rows.iter().map(|row| row.track_id.clone()).collect();
    let wave_height = ws.wave_height();
    let height = rows.last().map_or(0.0, LaneRow::bottom);
    let headers: Vec<AnyElement> = rows
        .iter()
        .map(|row| {
            render_lane_header(
                ws,
                project,
                row,
                &project.tracks[row.track_index],
                &ordered_ids,
                cx,
            )
        })
        .collect();
    div()
        .id("lane-headers")
        .flex_none()
        .w(px(LANE_HEADER_WIDTH))
        .h_full()
        .bg(THEME.panel_bg)
        .flex()
        .flex_col()
        .on_scroll(cx.listener(|ws, event: &ScrollEvent, _, cx| {
            let delta = event.delta.pixel_delta(px(WHEEL_LINE_PX));
            let dy = f32::from(delta.y);
            if dy.is_finite() {
                ws.scroll_rows(-dy);
                cx.notify();
            }
            cx.stop_propagation();
        }))
        .child(render_corner(ws, cx))
        .when(wave_height > 0.0, |this| {
            this.child(render_music_header(ws.locale(), project, wave_height, cx))
        })
        .child(
            div().relative().flex_1().min_h_0().overflow_hidden().child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-ws.scroll_y))
                    .h(px(height))
                    .children(headers),
            ),
        )
        .child(
            div()
                .flex_none()
                .w_full()
                .h(px(SCROLLBAR_SIZE))
                .bg(THEME.panel_bg),
        )
}

fn render_corner(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> impl IntoElement {
    let loc = ws.locale();
    let fps = ws.engine.project().meta.fps;
    let is_edit = ws.workspace == WorkspaceTab::Edit;
    let snap = IconButton::new(
        "snap",
        IconName::Magnet,
        i18n::pick(loc, "Snap (S)", "스냅 (S)"),
        cx.listener(|ws, _, _, cx| ws.toggle_snap(cx)),
    )
    .size(12.0)
    .selected(ws.snap != SnapMode::Off);
    let pointer_snap = IconButton::new(
        "pointer-snap",
        if ws.pointer_snap {
            IconName::LocateFixed
        } else {
            IconName::LocateOff
        },
        i18n::t(loc, StrKey::PointerSnap),
        cx.listener(|ws, _, _, cx| {
            ws.pointer_snap = !ws.pointer_snap;
            ws.snap_line_us = None;
            cx.notify();
        }),
    )
    .size(12.0)
    .selected(ws.pointer_snap);
    let links = IconButton::new(
        "linked-selection",
        IconName::Link2,
        i18n::t(loc, StrKey::LinkedSelection),
        cx.listener(|ws, _, _, cx| {
            ws.follows_links = !ws.follows_links;
            cx.notify();
        }),
    )
    .size(12.0)
    .selected(ws.follows_links);
    let skimming = IconButton::new(
        "skimming",
        IconName::ScanLine,
        i18n::t(loc, StrKey::Skimming),
        cx.listener(|ws, _, _, cx| ws.toggle_skimming(cx)),
    )
    .size(12.0)
    .selected(ws.is_skimming);
    let marker = IconButton::new(
        "add-marker",
        IconName::Bookmark,
        i18n::t(loc, StrKey::AddMarkerHint),
        cx.listener(|ws, _, _, cx| ws.add_marker(cx)),
    )
    .size(12.0);
    let add_num_hint = i18n::t(loc, StrKey::AddTrackWithNumber);
    div()
        .flex_none()
        .h(px(RULER_HEIGHT))
        .w_full()
        .pl(px(4.0))
        .pr(px(4.0))
        .bg(THEME.chrome_bg)
        .border_b_1()
        .border_color(THEME.gutter_bg)
        .flex()
        .items_center()
        .gap(px(1.0))
        .child(snap)
        .child(pointer_snap)
        .child(links)
        .child(skimming)
        .child(marker)
        .when(is_edit, |this| {
            this.child(div().flex_1())
                .children(
                    [
                        (
                            "+V",
                            "Add Video Track",
                            StrKey::AddVideoTrack,
                            TrackKind::Video,
                        ),
                        (
                            "+A",
                            "Add Audio Track",
                            StrKey::AddAudioTrack,
                            TrackKind::Audio,
                        ),
                        (
                            "+FX",
                            "Add FX Track",
                            StrKey::AddFxTrack,
                            TrackKind::FxAdjustment,
                        ),
                    ]
                    .map(|(label, id, key, kind)| {
                        let hint = i18n::t(loc, key);
                        div()
                            .id(id)
                            .test_support()
                            .h(px(20.0))
                            .px(px(3.0))
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(THEME.text_secondary)
                            .hover(|style| {
                                style.bg(THEME.control_hover).text_color(THEME.text_primary)
                            })
                            .aria_label(hint)
                            .tooltip(tooltip(hint))
                            .on_click(cx.listener(move |ws, _, _, cx| ws.add_track(kind, cx)))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let items = menus::add_track_numbers(ws, kind);
                                    ws.show_menu(event.position, items, window, cx);
                                }),
                            )
                            .child(label)
                    }),
                )
                .child(
                    div()
                        .id("Add Track Number")
                        .test_support()
                        .h(px(20.0))
                        .px(px(3.0))
                        .rounded(px(2.0))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .text_color(THEME.accent_blue)
                        .hover(|style| style.bg(THEME.control_hover).text_color(THEME.text_primary))
                        .aria_label(add_num_hint)
                        .tooltip(tooltip(add_num_hint))
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.open_add_track_modal(TrackKind::Video, window, cx);
                        }))
                        .child("+#"),
                )
        })
        .when(!is_edit, |this| {
            this.child(div().flex_1()).child(timecode_field(
                "timeline-timecode",
                ws.playhead_us(),
                fps,
                12.0,
                cx,
            ))
        })
}

fn render_music_header(
    loc: vel_schema::UiLocale,
    project: &ProjectSchema,
    height: f32,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let is_muted = project.audio_sync.muted;
    let name = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id))
        .map_or_else(
            || i18n::t(loc, StrKey::NoMusic).to_string(),
            |asset| asset.name.clone(),
        );
    div()
        .id("music-header")
        .test_support()
        .flex_none()
        .w_full()
        .h(px(height))
        .px(px(9.0))
        .py(px(7.0))
        .border_b_1()
        .border_color(THEME.gutter_bg)
        .flex()
        .flex_col()
        .gap(px(5.0))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                let items = menus::clip(ws, &BGM_CLIP_ID.to_string());
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(icon(IconName::AudioLines, 13.0, THEME.text_secondary))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .child(letter_toggle(
                    "music-m",
                    "M",
                    i18n::pick(loc, "Mute Music", "음악 음소거"),
                    is_muted,
                    cx.listener(|ws, _, _, cx| {
                        let result = ws.engine.toggle_bgm_mute();
                        ws.report("Mute Music", result);
                        cx.notify();
                    }),
                )),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .justify_around()
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child("L")
                .child("R"),
        )
}

fn letter_toggle(
    id: impl Into<SharedString>,
    letter: &'static str,
    label: impl Into<SharedString>,
    is_on: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    let label = label.into();
    div()
        .id(id.into())
        .test_support()
        .flex_none()
        .size(px(18.0))
        .rounded(px(2.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .map(|this| {
            if is_on {
                this.bg(THEME.accent_blue).text_color(THEME.gutter_bg)
            } else {
                this.text_color(THEME.text_secondary)
                    .hover(|style| style.bg(THEME.control_hover))
            }
        })
        .aria_label(label.clone())
        .aria_selected(is_on)
        .tooltip(tooltip(label))
        .on_click(on_click)
        .child(letter)
}

fn render_lane_header(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    row: &LaneRow,
    track: &Track,
    ordered_ids: &[EntityId],
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let is_edit = ws.workspace == WorkspaceTab::Edit;
    let show_tag = matches!(ws.workspace, WorkspaceTab::Edit | WorkspaceTab::Velocity);
    let (lock_id, eye_id, mute_id, solo_id, menu_id, select_id, badge_id, resize_id) = (
        track.id.clone(),
        track.id.clone(),
        track.id.clone(),
        track.id.clone(),
        track.id.clone(),
        track.id.clone(),
        track.id.clone(),
        track.id.clone(),
    );
    let row_range_ids = ordered_ids.to_vec();
    let badge_range_ids = ordered_ids.to_vec();
    let track_kind = track.kind;
    let row_height = row.height;
    let tag = row.tag.clone();
    let target_video = ws.effective_target_video_track(project);
    let target_audio = ws.effective_target_audio_track(project);
    let is_target =
        Some(&track.id) == target_video.as_ref() || Some(&track.id) == target_audio.as_ref();
    let is_selected = ws.is_track_selected(&track.id);
    let is_multi_selected = is_selected && ws.selected_tracks.len() > 1;
    let is_audio = row.kind == TrackKind::Audio;
    let is_tall = row.height >= 60.0;
    let is_ko = ws.locale().resolve_locale() == vel_schema::UiLocale::Ko;
    let fps = project.meta.fps;
    div()
        .id(SharedString::from(format!("lane-{}", track.id)))
        .test_support()
        .absolute()
        .left_0()
        .right_0()
        .top(px(row.top))
        .h(px(row.height + 1.0))
        .pl(px(7.0))
        .pr(px(5.0))
        .when(track.locked && !is_selected, |this| this.bg(THEME.well_bg))
        .when(is_multi_selected, |this| this.bg(THEME.control_active))
        .when(!is_multi_selected && is_selected, |this| {
            this.bg(THEME.control_bg)
        })
        .border_b_1()
        .border_color(THEME.gutter_bg)
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(5.0))
        .aria_label(format!("Track {tag}"))
        .aria_selected(is_selected)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, event: &MouseDownEvent, _, cx| {
                if event.modifiers.platform || event.modifiers.control {
                    ws.toggle_track_selection(&select_id, track_kind);
                } else if event.modifiers.shift {
                    ws.select_track_range(&row_range_ids, &select_id, track_kind);
                } else if event.click_count >= 2 {
                    ws.select_track(&select_id, track_kind);
                    ws.reset_track_height(&select_id);
                    ws.scroll_rows(0.0);
                } else {
                    ws.select_track(&select_id, track_kind);
                }
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if !ws.is_track_selected(&menu_id) {
                    ws.select_track(&menu_id, track_kind);
                }
                let items = menus::track(ws, &menu_id);
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .when(is_selected, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(THEME.accent_blue),
            )
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(2.0))
                .when(show_tag, |this| {
                    this.child(
                        div()
                            .id(SharedString::from(format!("target-{tag}")))
                            .test_support()
                            .flex_none()
                            .w(px(27.0))
                            .h(px(18.0))
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .aria_label(format!("Target {tag}"))
                            .aria_selected(is_target || is_selected)
                            .map(|this| {
                                if is_target {
                                    this.bg(THEME.accent_blue).text_color(THEME.gutter_bg)
                                } else {
                                    this.text_color(THEME.text_primary)
                                        .hover(|style| style.bg(THEME.control_hover))
                                }
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |ws, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if event.modifiers.platform || event.modifiers.control {
                                        ws.toggle_track_selection(&badge_id, track_kind);
                                    } else if event.modifiers.shift {
                                        ws.select_track_range(
                                            &badge_range_ids,
                                            &badge_id,
                                            track_kind,
                                        );
                                    } else if event.click_count >= 2 {
                                        ws.select_track(&badge_id, track_kind);
                                        ws.reset_track_height(&badge_id);
                                        ws.scroll_rows(0.0);
                                    } else {
                                        ws.select_track(&badge_id, track_kind);
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(tag.clone()),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(3.0))
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(if track.locked {
                            THEME.text_disabled
                        } else if is_selected || !show_tag {
                            THEME.text_primary
                        } else {
                            THEME.text_secondary
                        })
                        .child(track.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .when(is_audio, |this| {
                            this.child(letter_toggle(
                                format!("mute-{tag}"),
                                "M",
                                if is_ko {
                                    format!("{tag} 음소거")
                                } else {
                                    format!("Mute {tag}")
                                },
                                track.audio_muted,
                                cx.listener(move |ws, _, _, cx| ws.toggle_track_mute(&mute_id, cx)),
                            ))
                            .child(letter_toggle(
                                format!("solo-{tag}"),
                                "S",
                                if is_ko {
                                    format!("{tag} 솔로")
                                } else {
                                    format!("Solo {tag}")
                                },
                                track.solo,
                                cx.listener(move |ws, _, _, cx| ws.toggle_track_solo(&solo_id, cx)),
                            ))
                        })
                        .when(!is_audio, |this| {
                            this.child(
                                IconButton::new(
                                    SharedString::from(format!("eye-{tag}")),
                                    if track.muted {
                                        IconName::EyeOff
                                    } else {
                                        IconName::Eye
                                    },
                                    if is_ko {
                                        format!("{tag} 표시 전환")
                                    } else {
                                        format!("Toggle {tag} Output")
                                    },
                                    cx.listener(move |ws, _, _, cx| {
                                        ws.toggle_track_visibility(&eye_id, cx);
                                    }),
                                )
                                .size(12.0)
                                .color(if track.muted {
                                    THEME.text_disabled
                                } else {
                                    THEME.text_secondary
                                }),
                            )
                        })
                        .child(
                            IconButton::new(
                                SharedString::from(format!("lock-{tag}")),
                                if track.locked {
                                    IconName::Lock
                                } else {
                                    IconName::LockOpen
                                },
                                if is_ko {
                                    format!("{tag} 잠금")
                                } else {
                                    format!("Lock {tag}")
                                },
                                cx.listener(move |ws, _, _, cx| ws.toggle_track_lock(&lock_id, cx)),
                            )
                            .size(12.0)
                            .selected(track.locked)
                            .color(THEME.text_disabled),
                        ),
                ),
        )
        .when(is_edit && row.is_primary && is_tall, |this| {
            this.child(
                div()
                    .pl(px(3.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(timecode_field(
                        "timeline-timecode",
                        ws.playhead_us(),
                        fps,
                        13.0,
                        cx,
                    )),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("lane-resize-{}", track.id)))
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(5.0))
                .cursor(CursorStyle::ResizeUpDown)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if event.click_count >= 2 {
                            ws.reset_track_height(&resize_id);
                            ws.scroll_rows(0.0);
                            cx.notify();
                        } else {
                            ws.begin_gesture(
                                Gesture::ResizeTrack {
                                    track_id: resize_id.clone(),
                                    grab_y: f32::from(event.position.y),
                                    start_height: row_height,
                                },
                                window,
                                cx,
                            );
                        }
                    }),
                ),
        )
        .into_any_element()
}

fn render_canvas(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let measuring = cx.entity().downgrade();
    let painting = cx.entity().downgrade();
    let is_empty = project.tracks.iter().all(|track| track.clips.is_empty())
        && project.audio_sync.bgm_asset_id.is_none();
    div()
        .id("timeline-canvas")
        .test_support()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(THEME.well_bg)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                window.prevent_default();
                ws.focus_handle.focus(window, cx);
                ws.press_timeline(
                    event.position,
                    event.modifiers,
                    event.click_count,
                    window,
                    cx,
                );
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                ws.begin_gesture(
                    Gesture::Pan {
                        last: event.position,
                    },
                    window,
                    cx,
                );
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                let items = ws.timeline_menu(event.position);
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .on_mouse_move(cx.listener(|ws, event: &MouseMoveEvent, _, cx| {
            ws.hover_timeline(event, cx);
        }))
        .on_hover(cx.listener(|ws, is_hovered: &bool, _, cx| {
            if !is_hovered {
                ws.leave_timeline(cx);
            }
        }))
        .on_scroll(cx.listener(|ws, event: &ScrollEvent, _, cx| {
            ws.wheel_timeline(event, cx);
            cx.stop_propagation();
        }))
        .on_pinch(cx.listener(|ws, event: &PinchEvent, _, cx| {
            if event.delta.is_finite() {
                let time_us = ws.time_at_x(event.position.x);
                ws.view
                    .zoom_about(time_us, (1.0 + event.delta).clamp(0.5, 2.0));
                cx.notify();
            }
        }))
        .on_drag_move(cx.listener(|ws, event: &DragMoveEvent<AssetDrag>, _, cx| {
            let drag = event.drag(cx).clone();
            ws.hint_asset(&drag, event.bounds, event.event.position, cx);
        }))
        .on_drag_move(cx.listener(|ws, event: &DragMoveEvent<PresetDrag>, _, cx| {
            let preset = event.drag(cx).0;
            ws.hint_clip(preset.label(), event.bounds, event.event.position, cx);
        }))
        .on_drag_move(
            cx.listener(|ws, event: &DragMoveEvent<TransitionDrag>, _, cx| {
                let kind = event.drag(cx).0;
                ws.hint_cut(kind, event.bounds, event.event.position, cx);
            }),
        )
        .on_drag_move(
            cx.listener(|ws, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let count = event.drag(cx).paths().len();
                ws.hint_files(count, event.bounds, event.event.position, cx);
            }),
        )
        .on_drop(cx.listener(|ws, drag: &AssetDrag, window, cx| {
            ws.drop_asset(drag, window.mouse_position(), cx);
        }))
        .on_drop(cx.listener(|ws, drag: &PresetDrag, window, cx| {
            ws.drop_hint = None;
            let hit = ws.clip_at(window.mouse_position());
            match hit.filter(|hit| hit.row.kind == TrackKind::Video) {
                Some(hit) if hit.row.is_locked => {
                    let loc = ws.locale();
                    let detail = if loc == vel_schema::UiLocale::Ko {
                        format!("{} 트랙 잠금을 해제한 뒤 편집하세요", hit.row.tag)
                    } else {
                        format!("Unlock {} to edit it", hit.row.tag)
                    };
                    ws.toast(i18n::pick(loc, "Track locked", "트랙 잠금됨"), detail, true);
                }
                Some(hit) => ws.apply_preset(drag.0, Some(hit.clip_id), cx),
                None => ws.toast(
                    drag.0.label(),
                    i18n::pick(
                        ws.locale(),
                        "Drop it on a video clip",
                        "비디오 클립 위에 드롭하세요",
                    ),
                    true,
                ),
            }
            cx.notify();
        }))
        .on_drop(cx.listener(|ws, drag: &TransitionDrag, window, cx| {
            ws.drop_transition(drag.0, window.mouse_position(), cx);
        }))
        .on_drop(cx.listener(|ws, paths: &ExternalPaths, window, cx| {
            let hint = ws.drop_hint.take();
            let mouse = window.mouse_position();
            let at_us = ws.time_at_x(mouse.x);
            let track_id = hint
                .as_ref()
                .and_then(|hint| hint.track_id.clone())
                .or_else(|| {
                    ws.row_at(mouse.y)
                        .filter(|row| !row.is_locked && row.kind != TrackKind::FxAdjustment)
                        .map(|row| row.track_id)
                });
            let target =
                ImportTarget::Track(track_id, hint.map_or(at_us, |hint| hint.range.start_us));
            ws.import_files(paths.paths().to_vec(), target, cx);
        }))
        .child(
            canvas(
                move |bounds, window, cx| {
                    let _ = measuring.update(cx, |ws, cx| {
                        let has_moved = ws.areas.timeline.replace(bounds) != bounds;
                        if !ws.has_fitted {
                            ws.has_fitted = true;
                            ws.fit_timeline(cx);
                        } else if !has_moved {
                            return;
                        }
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    });
                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                },
                move |bounds, hitbox, window, cx| {
                    let _ = painting.update(cx, |ws, cx| {
                        window.set_cursor_style(ws.cursor, &hitbox);
                        timeline_scene::paint(ws, bounds, window, cx);
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .when(is_empty && ws.workspace == WorkspaceTab::Edit, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(RULER_HEIGHT))
                    .bottom(px(SCROLLBAR_SIZE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .child(i18n::pick(
                        ws.locale(),
                        "Drag media here to start editing",
                        "미디어를 이곳으로 드래그해 편집을 시작하세요",
                    )),
            )
        })
        .child(render_scrollbars(ws, project, cx))
}

fn render_scrollbars(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let area = ws.areas.timeline.get();
    let width = ws.lane_width();
    let content = (ws.view.width_of(project.playback_end_us()) + width * 0.5)
        .max(ws.view.scroll_x_px + width);
    let track_width = (width - 4.0).max(1.0);
    let thumb = (width / content * track_width).clamp(24.0, track_width);
    let travel = (track_width - thumb).max(1.0);
    let hidden = (content - width).max(1.0);
    let left = (ws.view.scroll_x_px / hidden).clamp(0.0, 1.0) * travel;
    let scroll_x = ws.view.scroll_x_px;

    let rows = ws.lane_rows();
    let rows_height = rows.last().map_or(0.0, LaneRow::bottom);
    let top = RULER_HEIGHT + ws.wave_height();
    let visible = (f32::from(area.size.height) - top - SCROLLBAR_SIZE).max(0.0);
    let overflow = rows_height - visible;
    let scroll_y = ws.scroll_y;
    let thumb_y = (visible / rows_height.max(1.0) * visible)
        .max(20.0)
        .min(visible.max(1.0));
    let travel_y = (visible - thumb_y).max(1.0);

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("scroll-x")
                .test_support()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(SCROLLBAR_SIZE))
                .bg(THEME.panel_bg)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let x = f32::from(event.position.x);
                        let origin = f32::from(ws.areas.timeline.get().left()) + 2.0;
                        let is_on_thumb = (origin + left..=origin + left + thumb).contains(&x);
                        let scroll_px = if is_on_thumb {
                            scroll_x
                        } else {
                            ((x - origin - thumb / 2.0) / travel).clamp(0.0, 1.0) * hidden
                        };
                        ws.view.scroll_x_px = scroll_px;
                        ws.begin_gesture(
                            Gesture::ScrollX {
                                grab_x: x,
                                scroll_px,
                                px_per_px: hidden / travel,
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(2.0 + left))
                        .top(px(2.0))
                        .h(px(SCROLLBAR_SIZE - 4.0))
                        .w(px(thumb))
                        .rounded(px(3.0))
                        .bg(THEME.control_active),
                ),
        )
        .when(overflow > 1.0, |this| {
            this.child(
                div()
                    .id("scroll-y")
                    .test_support()
                    .absolute()
                    .right_0()
                    .top(px(top))
                    .h(px(visible.max(0.0)))
                    .w(px(SCROLLBAR_SIZE))
                    .bg(THEME.panel_bg)
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let y = f32::from(event.position.y);
                            let origin = f32::from(ws.areas.timeline.get().top()) + top;
                            let thumb_top = (scroll_y / overflow).clamp(0.0, 1.0) * travel_y;
                            let is_on_thumb =
                                (origin + thumb_top..=origin + thumb_top + thumb_y).contains(&y);
                            let next_scroll = if is_on_thumb {
                                scroll_y
                            } else {
                                ((y - origin - thumb_y / 2.0) / travel_y).clamp(0.0, 1.0) * overflow
                            };
                            ws.scroll_y = next_scroll;
                            ws.begin_gesture(
                                Gesture::ScrollY {
                                    grab_y: y,
                                    scroll_px: next_scroll,
                                    px_per_px: overflow / travel_y,
                                },
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(2.0))
                            .top(px((scroll_y / overflow).clamp(0.0, 1.0) * travel_y))
                            .w(px(SCROLLBAR_SIZE - 4.0))
                            .h(px(thumb_y))
                            .rounded(px(3.0))
                            .bg(THEME.control_active),
                    ),
            )
        })
}

impl StudioWorkspace {
    fn timeline_menu(&mut self, position: Point<Pixels>) -> Vec<MenuItem> {
        if let Some(id) = self.marker_at(position) {
            self.selected_clip_marker = None;
            if !self.selected_markers.contains(&id) {
                self.selected_markers = BTreeSet::from([id.clone()]);
            }
            return menus::marker(self, &id);
        }
        if let Some((clip_id, marker_id)) = self.clip_marker_at(position) {
            self.selected_markers.clear();
            self.selected_clip_marker = Some((clip_id.clone(), marker_id.clone()));
            return menus::clip_marker(self, &clip_id, &marker_id);
        }
        let at_us = timeline_scene::frame_under(self, self.time_at_x(position.x));
        match self.clip_at(position) {
            Some(hit) => {
                if !self.is_clip_selected(&hit.clip_id) {
                    let project = self.engine.committed_project();
                    let picked = if self.follows_links {
                        clip_link_group(&project, &hit.clip_id)
                    } else {
                        vec![hit.clip_id.clone()]
                    };
                    self.select_clips(picked);
                }
                menus::clip(self, &hit.clip_id)
            }
            None => menus::lane(self, at_us),
        }
    }

    fn hover_timeline(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.modal.is_some() || self.menu.is_some() {
            return;
        }
        if self.gesture.is_some() {
            let cursor = match self.gesture {
                Some(Gesture::MoveClips { .. } | Gesture::MoveBgm { .. } | Gesture::Pan { .. }) => {
                    CursorStyle::ClosedHand
                }
                Some(Gesture::VolumeLine { .. } | Gesture::ResizeTrack { .. }) => {
                    CursorStyle::ResizeUpDown
                }
                _ => self.cursor,
            };
            if cursor != self.cursor {
                self.cursor = cursor;
                cx.notify();
            }
            return;
        }
        if cx.has_active_drag() || event.pressed_button.is_some() || self.drop_hint.is_some() {
            let mut changed = self.hover_skim_clip.take().is_some()
                || self.hover_volume_clip.take().is_some()
                || self.hover_us.take().is_some();
            if self.engine.current_skim_us().is_some() {
                self.engine.skim(None);
                changed = true;
            }
            if changed {
                cx.notify();
            }
            return;
        }
        let position = event.position;
        let modifiers = event.modifiers;
        let area = self.areas.timeline.get();
        let is_on_rows = f32::from(position.y - area.top()) >= RULER_HEIGHT + self.wave_height();
        let hit = self.clip_at(position).filter(|_| is_on_rows);
        let hover_volume = (self.tool == Tool::Select)
            .then_some(&hit)
            .and_then(|hit| hit.as_ref())
            .filter(|hit| !hit.row.is_locked && hit.is_on_volume_line)
            .map(|hit| hit.clip_id.clone());
        let row_locked = is_on_rows && self.row_at(position.y).is_some_and(|row| row.is_locked);
        let cursor = if self.marker_at(position).is_some()
            || (!matches!(
                self.tool,
                Tool::Razor | Tool::TrackSelectForward | Tool::TrackSelectBackward
            ) && self.clip_marker_at(position).is_some())
        {
            CursorStyle::ResizeLeftRight
        } else if !is_on_rows {
            CursorStyle::Arrow
        } else if hover_volume.is_some() {
            CursorStyle::ResizeUpDown
        } else {
            match (self.tool, &hit) {
                (Tool::Hand, _) => CursorStyle::OpenHand,
                (Tool::Zoom, _) => CursorStyle::Crosshair,
                (Tool::TrackSelectForward, _) if modifiers.shift && row_locked => {
                    CursorStyle::OperationNotAllowed
                }
                (Tool::TrackSelectBackward, _) if modifiers.shift && row_locked => {
                    CursorStyle::OperationNotAllowed
                }
                (Tool::TrackSelectForward, _) => CursorStyle::ResizeRight,
                (Tool::TrackSelectBackward, _) => CursorStyle::ResizeLeft,
                _ if row_locked => CursorStyle::OperationNotAllowed,
                (Tool::Razor, _) => CursorStyle::Crosshair,
                (_, Some(hit)) if hit.row.is_locked => CursorStyle::OperationNotAllowed,
                (Tool::Slip, Some(_)) => CursorStyle::ResizeLeftRight,
                (_, Some(hit)) if hit.edge.is_some() => CursorStyle::ResizeLeftRight,
                (_, Some(_)) => CursorStyle::OpenHand,
                _ => CursorStyle::Arrow,
            }
        };
        let hover_us = (matches!(
            self.tool,
            Tool::Razor | Tool::TrackSelectForward | Tool::TrackSelectBackward
        ) && is_on_rows)
            .then(|| {
                timeline_scene::frame_under_with_modifiers(
                    self,
                    self.time_at_x(position.x),
                    modifiers.shift,
                )
            });
        let mut hover_skim_clip = None;
        let mut skim_changed = false;
        if self.is_skimming && !self.is_playing() && !self.is_source_open() {
            let end_us = self.engine.project().playback_end_us();
            let snapped = self.snap_skim_us(position.x, modifiers);
            let next_skim = (snapped <= end_us).then_some(snapped);
            if next_skim.is_some() {
                hover_skim_clip = hit.as_ref().map(|h| h.clip_id.clone());
            }
            if self.engine.current_skim_us() != next_skim {
                self.engine.skim(next_skim);
                skim_changed = true;
            }
        }
        if skim_changed
            || cursor != self.cursor
            || hover_us != self.hover_us
            || hover_volume != self.hover_volume_clip
            || hover_skim_clip != self.hover_skim_clip
        {
            self.cursor = cursor;
            self.hover_us = hover_us;
            self.hover_volume_clip = hover_volume;
            self.hover_skim_clip = hover_skim_clip;
            cx.notify();
        }
    }

    fn leave_timeline(&mut self, cx: &mut Context<Self>) {
        self.hover_us = None;
        self.hover_volume_clip = None;
        self.hover_skim_clip = None;
        self.drop_hint = None;
        if self.engine.current_skim_us().is_some() {
            self.engine.skim(None);
        }
        cx.notify();
    }

    pub fn wheel_timeline(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(WHEEL_LINE_PX));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if !(dx.is_finite() && dy.is_finite()) {
            return;
        }
        if event.modifiers.platform || event.modifiers.alt || event.modifiers.control {
            if dy.is_finite() {
                let time_us = self.time_at_x(event.position.x);
                self.view
                    .zoom_about(time_us, (dy * 0.008).exp().clamp(0.4, 2.5));
            }
        } else {
            let end_us = self.engine.project().playback_end_us();
            let width = self.lane_width();
            let is_vertical = dy.abs() > dx.abs() && !event.modifiers.shift;
            let before = self.scroll_y;
            if is_vertical {
                self.scroll_rows(-dy);
            }
            if !is_vertical {
                let amount = if dx.abs() > dy.abs() { dx } else { dy };
                self.view.scroll_by(-amount, end_us, width);
            } else if before == self.scroll_y && !self.rows_overflow() {
                self.view.scroll_by(-dy, end_us, width);
            }
        }
        cx.notify();
    }

    fn rows_overflow(&self) -> bool {
        let rows = self.lane_rows();
        let visible = f32::from(self.areas.timeline.get().size.height)
            - RULER_HEIGHT
            - self.wave_height()
            - SCROLLBAR_SIZE;
        rows.last().map_or(0.0, LaneRow::bottom) > visible + 1.0
    }

    fn hint_asset(
        &mut self,
        drag: &AssetDrag,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hint = bounds.contains(&position).then(|| {
            let lane_kind = lane_kind_for(drag.kind);
            self.place_drop(drag.name.clone(), drag.duration_us, position, |row| {
                row.kind == lane_kind
            })
        });
        self.show_drop_hint(hint, cx);
    }

    fn hint_files(
        &mut self,
        count: usize,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hint = bounds.contains(&position).then(|| {
            let label = if self.locale().resolve_locale() == vel_schema::UiLocale::Ko {
                format!("파일 {count}개")
            } else if count == 1 {
                "1 file".to_string()
            } else {
                format!("{count} files")
            };
            self.place_drop(label.into(), 5_000_000, position, |row| {
                row.kind != TrackKind::FxAdjustment
            })
        });
        self.show_drop_hint(hint, cx);
    }

    fn hint_clip(
        &mut self,
        label: &'static str,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hint = bounds
            .contains(&position)
            .then(|| self.clip_at(position))
            .flatten()
            .filter(|hit| hit.row.kind == TrackKind::Video && !hit.row.is_locked)
            .map(|hit| crate::gestures::DropHint {
                label: label.into(),
                track_id: Some(hit.row.track_id),
                range: vel_schema::TimeRangeUs::new(hit.start_us, hit.end_us),
            });
        self.show_drop_hint(hint, cx);
    }

    fn hint_cut(
        &mut self,
        kind: vel_schema::TransitionKind,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.project();
        let hint = bounds
            .contains(&position)
            .then(|| self.cut_at(position).zip(self.row_at(position.y)))
            .flatten()
            .filter(|(_, row)| row.kind == TrackKind::Video && !row.is_locked)
            .and_then(|(clip_id, row)| {
                let clip = project.find_clip(&clip_id)?;
                let half_us = kind.default_duration_us() / 2;
                Some(crate::gestures::DropHint {
                    label: kind.label().into(),
                    track_id: Some(row.track_id),
                    range: vel_schema::TimeRangeUs::new(
                        clip.timeline_start_us.saturating_sub(half_us),
                        clip.timeline_start_us.saturating_add(half_us),
                    ),
                })
            });
        self.show_drop_hint(hint, cx);
    }

    fn show_drop_hint(&mut self, hint: Option<crate::gestures::DropHint>, cx: &mut Context<Self>) {
        let mut changed = self.hover_skim_clip.take().is_some()
            || self.hover_volume_clip.take().is_some()
            || self.hover_us.take().is_some();
        if self.engine.current_skim_us().is_some() {
            self.engine.skim(None);
            changed = true;
        }
        if self.drop_hint != hint {
            self.drop_hint = hint;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn drop_asset(&mut self, drag: &AssetDrag, position: Point<Pixels>, cx: &mut Context<Self>) {
        let lane_kind = lane_kind_for(drag.kind);
        let hint = self.place_drop(drag.name.clone(), drag.duration_us, position, |row| {
            row.kind == lane_kind
        });
        self.drop_hint = None;
        if drag.ids.len() > 1 {
            self.place_assets_batch(&drag.ids, hint.track_id.as_ref(), hint.range.start_us, cx);
        } else {
            self.place_asset(
                &drag.id,
                hint.track_id.as_ref(),
                hint.range.start_us,
                None,
                cx,
            );
        }
    }
}

fn lane_kind_for(kind: MediaKind) -> TrackKind {
    match kind {
        MediaKind::Audio => TrackKind::Audio,
        _ => TrackKind::Video,
    }
}
