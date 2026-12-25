use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, ExternalPaths, IntoElement, MouseButton,
    MouseDownEvent, Pixels, ScrollEvent, SharedString, Window, canvas, div, px,
};
use vel_gpu::{StageStyle, StageView};
use vel_schema::{
    MediaKind, NormalizedRect, PlaybackQuality, ProjectSchema, Rational, TrackKind, ViewportBounds,
};

use crate::commands::ImportTarget;
use crate::gestures::Gesture;
use crate::i18n::{self, StrKey};
use crate::icons::IconName;
use crate::paint::{block, frame, polygon, rect};
use crate::panels::browser::AssetDrag;
use crate::panels::menus;
use crate::state::{PanelId, StudioWorkspace, WorkspaceTab};
use crate::theme::{THEME, faded, tabular};
use crate::underlay::sync_underlay_layout;
use crate::widgets::{
    FlatButton, HotText, IconButton, MenuItem, PanelFrame, PanelTab, flat_select, tooltip,
};

const TRANSPORT_HEIGHT: f32 = 34.0;
const VOLUME_UNITY_RATIO: f32 = 0.80;
const VOLUME_TAPER_EXP: f32 = 2.5;
const VOLUME_MAX_GAIN: f32 = 1.5;

pub fn master_volume_to_ratio(gain: f32) -> f32 {
    if !gain.is_finite() || gain <= 0.0 {
        return 0.0;
    }
    if gain <= 1.0 {
        gain.powf(1.0 / VOLUME_TAPER_EXP) * VOLUME_UNITY_RATIO
    } else {
        let boost = ((gain.min(VOLUME_MAX_GAIN) - 1.0) / (VOLUME_MAX_GAIN - 1.0)).clamp(0.0, 1.0);
        VOLUME_UNITY_RATIO + boost * (1.0 - VOLUME_UNITY_RATIO)
    }
}

pub fn master_ratio_to_volume(ratio: f32) -> f32 {
    let r = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        VOLUME_UNITY_RATIO
    };
    if r <= 0.002 {
        return 0.0;
    }
    if r <= VOLUME_UNITY_RATIO {
        (r / VOLUME_UNITY_RATIO).powf(VOLUME_TAPER_EXP)
    } else {
        let boost = (r - VOLUME_UNITY_RATIO) / (1.0 - VOLUME_UNITY_RATIO);
        (1.0 + boost * (VOLUME_MAX_GAIN - 1.0)).clamp(1.0, VOLUME_MAX_GAIN)
    }
}

pub fn apply_volume_detent(ratio: f32, fine: bool) -> f32 {
    let clamped = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        VOLUME_UNITY_RATIO
    };
    if !fine && (clamped - VOLUME_UNITY_RATIO).abs() <= 0.022 {
        VOLUME_UNITY_RATIO
    } else {
        clamped
    }
}

pub fn format_master_volume_db(gain: f32, muted: bool) -> String {
    if muted {
        return "Mute".to_string();
    }
    if !gain.is_finite() || gain <= 1e-4 {
        return "-inf dB".to_string();
    }
    let db = 20.0 * gain.log10();
    if db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else if db > 0.0 {
        format!("+{db:.1} dB")
    } else {
        format!("{db:.1} dB")
    }
}

pub fn render(
    ws: &mut StudioWorkspace,
    _: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let source = ws.engine.source_asset();
    let is_source = source.is_some();
    let shown_source_id = source.or_else(|| ws.pinned_source_asset.clone());
    let mut tabs = vec![
        PanelTab::new(
            format!(
                "{}: {}",
                i18n::t(loc, StrKey::ProgramPrefix),
                project.meta.name
            ),
            !is_source,
        )
        .on_select(|ws, cx| ws.show_program_monitor(cx)),
    ];
    if let Some(source_id) = shown_source_id
        && let Some(asset) = project.assets.get(&source_id)
    {
        let select_id = source_id.clone();
        tabs.push(
            PanelTab::new(
                format!("{}: {}", i18n::t(loc, StrKey::SourcePrefix), asset.name),
                is_source,
            )
            .on_select(move |ws, cx| ws.open_source(&select_id, cx))
            .on_close(|ws, cx| ws.close_source(cx)),
        );
    }
    let body = div()
        .size_full()
        .flex()
        .flex_col()
        .child(render_stage(ws, cx))
        .when(is_source, |this| this.child(render_range_bar(ws, cx)))
        .child(render_transport(ws, is_source, cx));
    PanelFrame::new(PanelId::Monitor, tabs, menus::monitor)
        .see_through()
        .render(ws, body, cx)
}

fn has_picture(project: &ProjectSchema) -> bool {
    project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video)
        .any(|track| !track.clips.is_empty())
}

pub fn render_stage(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let project = ws.engine.monitored_project();
    let is_asset_video_skim = ws.engine.current_asset_skim().is_some_and(|(id, _)| {
        project
            .assets
            .get(&id)
            .is_some_and(|asset| asset.kind == MediaKind::Video && !asset.is_offline)
    });
    let is_blank = project.playback_end_us() == 0 && !is_asset_video_skim;
    let zones = (ws.shows_hud_zones && has_picture(&project) && !is_asset_video_skim).then(|| {
        ws.selected_video_clip().map_or_else(Vec::new, |clip| {
            clip.motion_blur.hud_protection.preset_zones
        })
    });
    let sequence = (project.meta.width, project.meta.height);
    let engine = ws.engine.clone();
    let areas = Rc::clone(&ws.areas);
    let zoom = ws.monitor_zoom;
    let pan = ws.monitor_pan;
    let is_zoomed = zoom.is_some();
    let empties = project.playback_end_us() > 0 && !has_picture(&project) && !is_asset_video_skim;
    div()
        .id("stage")
        .test_support()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .when(is_zoomed, |this| {
            this.cursor(CursorStyle::OpenHand).on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                    ws.begin_gesture(
                        Gesture::MonitorPan {
                            last: event.position,
                        },
                        window,
                        cx,
                    );
                }),
            )
        })
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                let items = menus::monitor(ws);
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .on_drop(cx.listener(|ws, paths: &ExternalPaths, _, cx| {
            ws.import_files(paths.paths().to_vec(), ImportTarget::Sequence, cx);
        }))
        .on_drop(cx.listener(|ws, drag: &AssetDrag, _, cx| {
            ws.show_program_monitor(cx);
            if drag.ids.is_empty() {
                ws.append_asset(&drag.id, cx);
            } else {
                ws.append_assets_batch(&drag.ids, cx);
            }
        }))
        .child(
            canvas(
                move |bounds, window, _| {
                    areas.stage.set(bounds);
                    present_stage(&engine, bounds, sequence, zoom, pan, window);
                },
                move |bounds, (), window, _| {
                    if is_blank {
                        block_out(bounds, window);
                    }
                    let picture =
                        picture_bounds(bounds, sequence, zoom, pan, window.scale_factor());
                    if is_blank || empties {
                        window.paint_quad(gpui_kit::fill(picture, gpui_kit::black()));
                    }
                    if let Some(zones) = zones {
                        paint_zones(picture, &zones, window);
                    }
                },
            )
            .size_full(),
        )
        .when(is_blank, |this| {
            this.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        FlatButton::new(
                            "stage-import",
                            i18n::t(ws.locale(), StrKey::ImportMedia),
                            cx.listener(|ws, _, window, cx| {
                                ws.import_dialog(ImportTarget::Sequence, window, cx);
                            }),
                        )
                        .icon(IconName::Plus),
                    ),
            )
        })
        .into_any_element()
}

fn block_out(bounds: Bounds<Pixels>, window: &mut Window) {
    window.paint_quad(gpui_kit::fill(bounds, THEME.well_bg));
}

fn channels(color: gpui_kit::Rgba) -> [f32; 3] {
    [color.r, color.g, color.b]
}

fn present_stage(
    engine: &vel_engine::EngineHandle,
    bounds: Bounds<Pixels>,
    sequence: (u32, u32),
    zoom: Option<f32>,
    pan: [f32; 2],
    window: &Window,
) {
    let raw_scale = window.scale_factor();
    let scale = if raw_scale.is_finite() {
        raw_scale.clamp(1.0, 8.0)
    } else {
        1.0
    };
    let (surface_width, surface_height) = sync_underlay_layout(window).unwrap_or_else(|| {
        let size = window.viewport_size();
        (
            (f32::from(size.width) * scale).round().max(1.0) as u32,
            (f32::from(size.height) * scale).round().max(1.0) as u32,
        )
    });
    let pan = clamp_pan(bounds, sequence, zoom, pan, scale);
    engine.set_stage(
        StageStyle {
            background: channels(THEME.well_bg),
            matte: [0.0; 3],
            corner_radius: 0.0,
        },
        StageView {
            zoom,
            pan_px: pan.map(|offset| offset * scale),
        },
    );
    engine.sync_viewport_bounds(
        ViewportBounds {
            x: f64::from(f32::from(bounds.origin.x)),
            y: f64::from(f32::from(bounds.origin.y)),
            width: f64::from(f32::from(bounds.size.width)),
            height: f64::from(f32::from(bounds.size.height)),
            device_pixel_ratio: f64::from(scale),
        },
        surface_width,
        surface_height,
    );
}

fn picture_size(
    bounds: Bounds<Pixels>,
    sequence: (u32, u32),
    zoom: Option<f32>,
    scale: f32,
) -> (f32, f32) {
    let safe_scale = if scale.is_finite() {
        scale.max(1.0)
    } else {
        1.0
    };
    let (width, height) = (sequence.0.max(1) as f32, sequence.1.max(1) as f32);
    let factor = zoom.filter(|z| z.is_finite() && *z > 0.0).map_or_else(
        || {
            (f32::from(bounds.size.width) / width)
                .min(f32::from(bounds.size.height) / height)
                .max(0.0)
        },
        |zoom| zoom / safe_scale,
    );
    (width * factor, height * factor)
}

pub(crate) fn clamp_pan(
    bounds: Bounds<Pixels>,
    sequence: (u32, u32),
    zoom: Option<f32>,
    pan: [f32; 2],
    scale: f32,
) -> [f32; 2] {
    if zoom.is_none() {
        return [0.0; 2];
    }
    let (width, height) = picture_size(bounds, sequence, zoom, scale);
    let limit = |content: f32, visible: f32| ((content - visible) / 2.0).max(0.0);
    let x = limit(width, f32::from(bounds.size.width));
    let y = limit(height, f32::from(bounds.size.height));
    let px = if pan[0].is_finite() { pan[0] } else { 0.0 };
    let py = if pan[1].is_finite() { pan[1] } else { 0.0 };
    [px.clamp(-x, x), py.clamp(-y, y)]
}

fn picture_bounds(
    bounds: Bounds<Pixels>,
    sequence: (u32, u32),
    zoom: Option<f32>,
    pan: [f32; 2],
    scale: f32,
) -> Bounds<Pixels> {
    let pan = clamp_pan(bounds, sequence, zoom, pan, scale);
    let (width, height) = picture_size(bounds, sequence, zoom, scale);
    let center = bounds.center();
    let x0 = f32::from(center.x) - width / 2.0 + pan[0];
    let y0 = f32::from(center.y) - height / 2.0 + pan[1];
    rect(x0, y0, x0 + width, y0 + height)
}

fn paint_zones(picture: Bounds<Pixels>, zones: &[NormalizedRect], window: &mut Window) {
    let (left, top) = (f32::from(picture.left()), f32::from(picture.top()));
    let (width, height) = (
        f32::from(picture.size.width),
        f32::from(picture.size.height),
    );
    for zone in zones {
        if !zone.x.is_finite()
            || !zone.y.is_finite()
            || !zone.width.is_finite()
            || !zone.height.is_finite()
        {
            continue;
        }
        let bounds = rect(
            left + zone.x * width,
            top + zone.y * height,
            left + (zone.x + zone.width) * width,
            top + (zone.y + zone.height) * height,
        );
        frame(
            bounds,
            faded(THEME.accent_blue, 0.10),
            THEME.accent_blue,
            0.0,
            window,
        );
    }
}

pub fn render_range_bar(
    ws: &StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let end_us = ws.engine.monitored_project().playback_end_us().max(1);
    let time_us = ws.monitor_us();
    let range = ws.marked_range();
    let area = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let measured = Rc::clone(&area);
    div()
        .id("range-bar")
        .test_support()
        .flex_none()
        .h(px(18.0))
        .w_full()
        .px(px(10.0))
        .bg(THEME.panel_bg)
        .border_t_1()
        .border_color(THEME.gutter_bg)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                ws.begin_gesture(Gesture::MonitorScrub { area: area.get() }, window, cx);
                ws.track_pointer(event.position, event.modifiers, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _, _| measured.set(bounds),
                move |bounds, (), window, _| {
                    let (x0, x1) = (f32::from(bounds.left()), f32::from(bounds.right()));
                    let (y0, y1) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
                    let middle = (y0 + y1) / 2.0;
                    let x_of =
                        |at: u64| x0 + (at as f64 / end_us as f64).min(1.0) as f32 * (x1 - x0);
                    block(x0, middle - 2.0, x1, middle + 2.0, THEME.control_bg, window);
                    if let Some(range) = range {
                        block(
                            x_of(range.start_us),
                            middle - 2.0,
                            x_of(range.end_us),
                            middle + 2.0,
                            THEME.text_secondary,
                            window,
                        );
                    }
                    let x = x_of(time_us);
                    block(x - 0.5, y0 + 6.0, x + 0.5, y1, THEME.accent_blue, window);
                    polygon(
                        &[
                            (x - 5.0, y0 + 2.0),
                            (x + 5.0, y0 + 2.0),
                            (x + 5.0, y0 + 6.0),
                            (x, y0 + 11.0),
                            (x - 5.0, y0 + 6.0),
                        ],
                        THEME.accent_blue,
                        window,
                    );
                },
            )
            .size_full(),
        )
}

pub fn timecode_field(
    id: &'static str,
    time_us: u64,
    fps: Rational,
    text_px: f32,
    cx: &mut Context<StudioWorkspace>,
) -> HotText {
    let entity = cx.entity().downgrade();
    HotText::timecode(id, time_us, fps, move |time_us, _, _, cx| {
        let _ = entity.update(cx, |ws, cx| ws.go_to(time_us, cx));
    })
    .text_px(text_px)
}

fn zoom_label(loc: vel_schema::UiLocale, zoom: Option<f32>) -> SharedString {
    zoom.map_or_else(
        || i18n::t(loc, StrKey::FitZoom).into(),
        |zoom| format!("{:.0}%", zoom * 100.0).into(),
    )
}

fn quality_label(loc: vel_schema::UiLocale, quality: PlaybackQuality) -> &'static str {
    match quality {
        PlaybackQuality::Full => i18n::t(loc, StrKey::FullQuality),
        PlaybackQuality::HalfDraft => "1/2",
        PlaybackQuality::QuarterDraft => "1/4",
    }
}

pub fn zoom_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    [None, Some(0.25), Some(0.5), Some(1.0), Some(2.0)]
        .into_iter()
        .map(|zoom| {
            MenuItem::new(zoom_label(loc, zoom), "", move |ws, _, _| {
                ws.monitor_zoom = zoom;
                ws.monitor_pan = [0.0; 2];
            })
            .checked(ws.monitor_zoom == zoom)
        })
        .collect()
}

pub fn quality_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let current = ws.engine.state.current_playback_quality();
    [
        PlaybackQuality::Full,
        PlaybackQuality::HalfDraft,
        PlaybackQuality::QuarterDraft,
    ]
    .into_iter()
    .map(|quality| {
        MenuItem::new(quality_label(loc, quality), "", move |ws, _, cx| {
            ws.set_preview_quality(quality, cx);
        })
        .checked(quality == current)
    })
    .collect()
}

fn volume_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let master = ws.engine.get_master_audio();
    let mut items = vec![MenuItem::Heading(
        i18n::clip_param_label(loc, vel_schema::ClipParam::VolumeDb).into(),
    )];
    items.extend(
        [
            ("+3.5 dB (150%)", 1.5f32),
            ("0.0 dB (100%)", 1.0),
            ("-6.0 dB (50%)", 0.501_187_2),
            ("-12.0 dB (25%)", 0.251_188_64),
            ("-24.0 dB (6%)", 0.063_095_73),
            ("-36.0 dB (1.6%)", 0.015_848_932),
        ]
        .map(|(label, volume)| {
            MenuItem::new(label, "", move |ws, _, _| {
                ws.engine.set_master_audio(volume, false);
            })
            .checked(!master.muted && (master.volume - volume).abs() < 0.015)
        }),
    );
    items.push(
        MenuItem::new(i18n::t(loc, StrKey::Mute), "Shift+Cmd+U", |ws, _, cx| {
            ws.toggle_master_mute(cx)
        })
        .checked(master.muted),
    );
    items.push(MenuItem::Separator);
    items.push(MenuItem::Heading(
        i18n::t(loc, StrKey::PlaybackSpeed).into(),
    ));
    items.extend([0.25, 0.5, 1.0, 2.0].map(|rate: f32| {
        MenuItem::new(format!("{rate}x"), "", move |ws, _, cx| {
            ws.set_play_rate(rate, cx);
        })
        .checked(ws.play_rate == rate)
    }));
    items
}

fn render_volume_control(
    ws: &StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let master = ws.engine.get_master_audio();
    let ratio = if master.muted {
        0.0
    } else {
        master_volume_to_ratio(master.volume)
    };
    let volume_icon = if master.muted || master.volume <= 0.001 {
        IconName::VolumeX
    } else if master.volume < 0.15 {
        IconName::Volume
    } else if master.volume < 0.65 {
        IconName::Volume1
    } else {
        IconName::Volume2
    };
    let bar_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let measured = Rc::clone(&bar_bounds);
    let bar_width = 72.0f32;
    let thumb_w = 7.0f32;
    let travel = (bar_width - thumb_w).max(1.0);
    let thumb_x = (ratio * travel).clamp(0.0, travel);
    let unity_x = thumb_w * 0.5 + VOLUME_UNITY_RATIO * travel;
    let fill_w = (thumb_x + thumb_w * 0.5).clamp(0.0, bar_width);
    let readout = format_master_volume_db(master.volume, master.muted);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            IconButton::new(
                "monitor-mute",
                volume_icon,
                i18n::pick(
                    loc,
                    "Mute / Unmute (Shift+Cmd+U)",
                    "음소거 / 해제 (Shift+Cmd+U)",
                ),
                cx.listener(|ws, _, _, cx| ws.toggle_master_mute(cx)),
            )
            .size(13.0)
            .selected(master.muted),
        )
        .child(
            div()
                .id("monitor-volume-bar")
                .test_support()
                .relative()
                .flex_none()
                .w(px(bar_width))
                .h(px(22.0))
                .overflow_hidden()
                .cursor(CursorStyle::ResizeLeftRight)
                .aria_label("Master Volume Bar")
                .tooltip(tooltip(i18n::pick(
                    loc,
                    "Drag to adjust volume (Shift/Opt fine, Double-click 0.0 dB)",
                    "드래그하여 음량 조절 (Shift/Opt 미세 조절, 더블클릭 0.0 dB)",
                )))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if event.click_count >= 2 || event.modifiers.alt {
                            ws.engine.set_master_audio(1.0, false);
                            cx.notify();
                            return;
                        }
                        let area = bar_bounds.get();
                        let width = f32::from(area.size.width).max(1.0);
                        let fine = event.modifiers.shift;
                        let start_ratio = if fine {
                            let m = ws.engine.get_master_audio();
                            master_volume_to_ratio(m.volume)
                        } else {
                            (f32::from(event.position.x - area.left()) / width).clamp(0.0, 1.0)
                        };
                        ws.begin_gesture(
                            Gesture::MonitorVolume {
                                area,
                                start_x: f32::from(event.position.x),
                                start_ratio,
                            },
                            window,
                            cx,
                        );
                        ws.track_pointer(event.position, event.modifiers, cx);
                    }),
                )
                .on_scroll(cx.listener(|ws, event: &ScrollEvent, _, cx| {
                    cx.stop_propagation();
                    let pixel = event.delta.pixel_delta(px(28.0));
                    let delta = (f32::from(pixel.y) + f32::from(pixel.x)) / 140.0;
                    if !delta.is_finite() || delta.abs() < 1e-5 {
                        return;
                    }
                    let scale = if event.modifiers.shift || event.modifiers.alt {
                        0.3
                    } else {
                        1.0
                    };
                    let m = ws.engine.get_master_audio();
                    let base = if m.muted {
                        0.0
                    } else {
                        master_volume_to_ratio(m.volume)
                    };
                    let next_ratio = (base + delta * scale).clamp(0.0, 1.0);
                    let next_gain = master_ratio_to_volume(next_ratio);
                    ws.engine.set_master_audio(next_gain, false);
                    cx.notify();
                }))
                .child(
                    canvas(move |bounds, _, _| measured.set(bounds), |_, (), _, _| ())
                        .absolute()
                        .inset_0(),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(9.0))
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(THEME.well_bg)
                        .border_1()
                        .border_color(THEME.border_hairline),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(unity_x.round()))
                        .top(px(6.0))
                        .w(px(1.0))
                        .h(px(10.0))
                        .bg(THEME.border_hairline),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(9.0))
                        .w(px(fill_w))
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(if master.muted {
                            THEME.text_disabled
                        } else {
                            THEME.accent_blue
                        }),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(thumb_x))
                        .top(px(5.0))
                        .w(px(thumb_w))
                        .h(px(12.0))
                        .rounded(px(2.0))
                        .bg(if master.muted {
                            THEME.text_disabled
                        } else {
                            THEME.text_primary
                        })
                        .border_1()
                        .border_color(THEME.gutter_bg),
                ),
        )
        .child(
            div()
                .flex_none()
                .w(px(88.0))
                .flex()
                .justify_end()
                .font_features(tabular())
                .child(flat_select("monitor-volume", readout, volume_items, cx)),
        )
}

pub fn render_transport(
    ws: &StudioWorkspace,
    is_source: bool,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let fps = ws.engine.monitored_project().meta.fps;
    let display_us = ws
        .engine
        .current_asset_skim()
        .map_or_else(|| ws.monitor_us(), |(_, asset_us)| asset_us);
    let is_beat = ws.workspace == WorkspaceTab::BeatSync;
    let play = IconButton::new(
        "play",
        if ws.is_playing() {
            IconName::Pause
        } else {
            IconName::Play
        },
        if ws.is_playing() {
            i18n::t(loc, StrKey::PauseHint)
        } else {
            i18n::t(loc, StrKey::PlayHint)
        },
        cx.listener(|ws, _, window, cx| ws.play_pause(window, cx)),
    )
    .size(16.0)
    .color(THEME.text_primary);
    let step_back = IconButton::new(
        "step-back",
        IconName::StepBack,
        i18n::t(loc, StrKey::StepBackHint),
        cx.listener(|ws, _, _, cx| ws.step(-1, cx)),
    );
    let step_forward = IconButton::new(
        "step-forward",
        IconName::StepForward,
        i18n::t(loc, StrKey::StepForwardHint),
        cx.listener(|ws, _, _, cx| ws.step(1, cx)),
    );
    let controls = div().flex().items_center().gap(px(5.0));
    let controls = if is_beat {
        controls
            .child(IconButton::new(
                "previous-marker",
                IconName::SkipBack,
                i18n::t(loc, StrKey::PrevMarkerHint),
                cx.listener(|ws, _, _, cx| ws.jump_marker(false, cx)),
            ))
            .child(step_back)
            .child(play)
            .child(step_forward)
            .child(IconButton::new(
                "next-marker",
                IconName::SkipForward,
                i18n::t(loc, StrKey::NextMarkerHint),
                cx.listener(|ws, _, _, cx| ws.jump_marker(true, cx)),
            ))
            .child(IconButton::new(
                "monitor-add-marker",
                IconName::Flag,
                i18n::t(loc, StrKey::AddMarkerHint),
                cx.listener(|ws, _, _, cx| ws.add_marker(cx)),
            ))
    } else {
        controls
            .child(IconButton::new(
                "go-to-in",
                IconName::SkipBack,
                i18n::t(loc, StrKey::GoToInHint),
                cx.listener(|ws, _, _, cx| ws.go_to_start(cx)),
            ))
            .child(step_back)
            .child(play)
            .child(step_forward)
            .child(
                IconButton::new(
                    "mark-in",
                    IconName::ArrowLeftToLine,
                    i18n::t(loc, StrKey::MarkInHint),
                    cx.listener(|ws, _, _, cx| ws.mark_in(cx)),
                )
                .selected(ws.in_us.is_some()),
            )
            .child(
                IconButton::new(
                    "mark-out",
                    IconName::ArrowRightToLine,
                    i18n::t(loc, StrKey::MarkOutHint),
                    cx.listener(|ws, _, _, cx| ws.mark_out(cx)),
                )
                .selected(ws.out_us.is_some()),
            )
            .child(
                IconButton::new(
                    "loop",
                    IconName::Repeat,
                    i18n::t(loc, StrKey::LoopHint),
                    cx.listener(|ws, _, _, cx| ws.toggle_loop(cx)),
                )
                .selected(ws.is_looping),
            )
            .when(is_source, |this| {
                this.child(IconButton::new(
                    "insert-source",
                    IconName::BetweenVerticalStart,
                    i18n::t(loc, StrKey::InsertSourceHint),
                    cx.listener(|ws, _, _, cx| ws.insert_source(cx)),
                ))
            })
    };
    div()
        .flex_none()
        .h(px(TRANSPORT_HEIGHT))
        .w_full()
        .px(px(10.0))
        .bg(THEME.panel_bg)
        .border_t_1()
        .border_color(THEME.gutter_bg)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(div().flex_none().min_w(px(72.0)).child(timecode_field(
            "monitor-timecode",
            display_us,
            fps,
            12.0,
            cx,
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .child(controls),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(4.0))
                .child(flat_select(
                    "monitor-zoom",
                    zoom_label(loc, ws.monitor_zoom),
                    zoom_items,
                    cx,
                ))
                .child(flat_select(
                    "monitor-quality",
                    quality_label(loc, ws.engine.state.current_playback_quality()),
                    quality_items,
                    cx,
                ))
                .child(render_volume_control(ws, cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_centred_and_panning_stops_at_its_edge() {
        let bounds = rect(100.0, 50.0, 1_060.0, 650.0);
        let fitted = picture_bounds(bounds, (1920, 1080), None, [40.0, 40.0], 2.0);
        assert_eq!(fitted, rect(100.0, 80.0, 1_060.0, 620.0));
        let full = picture_bounds(bounds, (1920, 1080), Some(4.0), [9_000.0, 0.0], 2.0);
        assert_eq!(f32::from(full.left()), 100.0);
        assert_eq!(f32::from(full.size.width), 3_840.0);
        assert!((master_ratio_to_volume(f32::NAN) - 1.0).abs() < 1e-4);
        assert!((apply_volume_detent(f32::NAN, false) - VOLUME_UNITY_RATIO).abs() < 1e-4);
    }
}
