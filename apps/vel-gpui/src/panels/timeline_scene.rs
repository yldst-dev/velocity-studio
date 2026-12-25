use gpui_kit::{Bounds, ContentMask, Context, Corners, Pixels, Rgba, Window};
use vel_audio::WaveformCache;
use vel_engine::edit_ops::{
    bgm_track, clip_is_linked_or_grouped, linked_audio_id, linked_parent_id, snap_to_frame,
};
use vel_engine::velocity_ops::{average_speed, is_retimed, source_offset_us, source_us_at};
use vel_schema::{BeatKind, BeatMarker, BeatSource, Clip, ProjectSchema, TimeUs, Track, TrackKind};

use crate::format::{format_marker_time, format_short_time};
use crate::gestures::{Gesture, RULER_HEIGHT, SCROLLBAR_SIZE, bgm_span, bgm_track_span};
use crate::i18n;
use crate::paint::{block, diagonal_hatch, diamond, frame, label, line, polygon, rect};
use crate::state::{BGM_CLIP_ID, LaneRow, SnapMode, StudioWorkspace, Tool, WorkspaceTab};
use crate::theme::{THEME, faded};
use crate::time_view::SharedTimeViewport;

const FLAG_LANE: f32 = 16.0;
const NAME_BAR: f32 = 16.0;
const RETIME_STEP_PX: f32 = 12.0;
const ENVELOPE_PX: f32 = 6.0;
const MUTED_OPACITY: f32 = 0.42;
const EMBEDDED_AUDIO_HEIGHT: f32 = 18.0;

pub fn volume_band_for_clip(
    project: &ProjectSchema,
    row: &LaneRow,
    clip: &Clip,
    top: f32,
    bottom: f32,
    has_waveform: bool,
) -> Option<(f32, f32)> {
    let height = bottom - top;
    match row.kind {
        TrackKind::Audio if height >= 14.0 => Some((top + 4.0, bottom - 4.0)),
        TrackKind::Video
            if height >= 48.0
                && has_waveform
                && !clip.audio_muted
                && project.find_clip(&linked_audio_id(&clip.id)).is_none() =>
        {
            Some((bottom - EMBEDDED_AUDIO_HEIGHT - 2.0, bottom - 2.0))
        }
        _ => None,
    }
}

pub fn volume_y(volume_db: f32, top: f32, bottom: f32) -> f32 {
    let height = (bottom - top).max(1.0);
    let db = if volume_db.is_finite() {
        volume_db.clamp(-60.0, 12.0)
    } else {
        0.0
    };
    let norm = if db >= 0.0 {
        0.70 + (db / 12.0) * 0.30
    } else {
        ((db + 60.0) / 60.0).powf(1.5) * 0.70
    };
    bottom - norm * height
}

pub fn db_at_y(y: f32, top: f32, bottom: f32) -> f32 {
    if !y.is_finite() {
        return 0.0;
    }
    let height = (bottom - top).max(1.0);
    let norm = ((bottom - y) / height).clamp(0.0, 1.0);
    let db = if norm >= 0.70 {
        ((norm - 0.70) / 0.30) * 12.0
    } else {
        (norm / 0.70).powf(1.0 / 1.5) * 60.0 - 60.0
    };
    let rounded = (db * 10.0).round() / 10.0;
    if rounded.abs() <= 0.35 {
        0.0
    } else {
        rounded.clamp(-60.0, 12.0)
    }
}

pub fn audio_visual_gain(volume_db: f32) -> f32 {
    if !volume_db.is_finite() {
        return 1.0;
    }
    if volume_db <= -59.5 {
        0.0
    } else {
        10f32.powf(volume_db / 20.0).clamp(0.0, 2.0)
    }
}

fn format_volume_db(db: f32) -> String {
    if !db.is_finite() {
        return "0.0 dB".to_string();
    }
    if db <= -59.5 {
        "-inf dB".to_string()
    } else if db > 0.05 {
        format!("+{db:.1} dB")
    } else {
        format!("{db:.1} dB")
    }
}

#[derive(Clone, Copy)]
struct Lane {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

pub fn paint(
    ws: &mut StudioWorkspace,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let project = ws.engine.project();
    let area = Lane {
        left: f32::from(bounds.left()),
        right: f32::from(bounds.right()),
        top: f32::from(bounds.top()),
        bottom: f32::from(bounds.bottom()) - SCROLLBAR_SIZE,
    };
    let wave_height = ws.wave_height();
    let rows_top = area.top + RULER_HEIGHT + wave_height;
    let rows = ws.lane_rows();
    let origin = rows_top - ws.scroll_y;
    let rows_area = Lane {
        top: rows_top,
        ..area
    };
    masked(rows_area, window, |window| {
        for row in &rows {
            let lane = Lane {
                top: origin + row.top,
                bottom: origin + row.bottom(),
                ..area
            };
            if lane.bottom < rows_top || lane.top > area.bottom {
                continue;
            }
            block(
                area.left,
                lane.top,
                area.right,
                lane.bottom,
                THEME.graph_bg,
                window,
            );
            block(
                area.left,
                lane.bottom,
                area.right,
                lane.bottom + 1.0,
                THEME.gutter_bg,
                window,
            );
        }
        paint_grid(ws, &project, rows_area, window);
        for row in &rows {
            let lane = Lane {
                top: origin + row.top + 1.0,
                bottom: origin + row.bottom() - 1.0,
                ..area
            };
            if lane.bottom < rows_top || lane.top > area.bottom {
                continue;
            }
            paint_row(ws, &project, row, lane, window, cx);
        }
        paint_drop_hint(ws, &rows, origin, area, window, cx);
    });
    if wave_height > 0.0 {
        let lane = Lane {
            top: area.top + RULER_HEIGHT,
            bottom: rows_top,
            ..area
        };
        masked(lane, window, |window| {
            paint_music(ws, &project, lane, window, cx);
            if bgm_track(&project).is_some_and(|track| track.locked) {
                paint_locked_lane(lane, window);
            }
        });
    }
    masked(area, window, |window| {
        paint_ruler(ws, area, window, cx);
        paint_markers(ws, &project, area, window, cx);
        paint_overlays(ws, area, rows_top, window, cx);
        paint_playhead(ws, area, window);
    });
}

fn masked(lane: Lane, window: &mut Window, draw: impl FnOnce(&mut Window)) {
    let mask = ContentMask {
        bounds: rect(lane.left, lane.top, lane.right, lane.bottom),
    };
    window.with_content_mask(Some(mask), draw);
}

pub fn playhead_x(ws: &StudioWorkspace, left: f32) -> f32 {
    (left + ws.view.x_of(ws.engine.program_time_us())).round()
}

pub fn paint_playhead_line(x: f32, top: f32, bottom: f32, window: &mut Window) {
    block(x - 0.5, top, x + 0.5, bottom, THEME.accent_blue, window);
}

fn paint_playhead(ws: &StudioWorkspace, area: Lane, window: &mut Window) {
    let x = playhead_x(ws, area.left);
    if x < area.left - 8.0 || x > area.right + 8.0 {
        return;
    }
    let top = area.top + RULER_HEIGHT - 15.0;
    paint_playhead_line(x, top, area.bottom, window);
    polygon(
        &[
            (x - 6.0, top),
            (x + 6.0, top),
            (x + 6.0, top + 8.0),
            (x, top + 14.0),
            (x - 6.0, top + 8.0),
        ],
        THEME.accent_blue,
        window,
    );
}

fn paint_grid(ws: &StudioWorkspace, project: &ProjectSchema, area: Lane, window: &mut Window) {
    if ws.workspace != WorkspaceTab::BeatSync {
        return;
    }
    let sync = &project.audio_sync;
    let Some(step_us) = sync.sync.grid_step_us(sync.bpm) else {
        return;
    };
    let px_per_step = ws.view.width_of(step_us as TimeUs);
    let stride = (5.0 / px_per_step.max(0.01)).ceil().max(1.0) as i64;
    let origin_us = sync.offset_us as f64 + f64::from(sync.sync.grid_offset_ms) * 1_000.0;
    let first_us = ws.view.time_at(0.0) as f64;
    let last_us = ws.view.time_at(area.right - area.left) as f64;
    if !(step_us.is_finite()
        && step_us > 0.0
        && origin_us.is_finite()
        && first_us.is_finite()
        && last_us.is_finite())
    {
        return;
    }
    let bar = i64::from(sync.sync.grid_division.max(1));
    let mut index = ((first_us - origin_us) / step_us).ceil() as i64;
    index = index.saturating_add((-index).rem_euclid(stride));
    for _ in 0..4096 {
        let at_us = origin_us + index as f64 * step_us;
        if at_us > last_us {
            break;
        }
        if at_us >= 0.0 {
            let x = (area.left + ws.view.x_of(at_us as TimeUs)).round();
            let color = if index.rem_euclid(bar) == 0 {
                THEME.control_active
            } else {
                THEME.border_subtle
            };
            block(x, area.top, x + 1.0, area.bottom, color, window);
        }
        let Some(next) = index.checked_add(stride) else {
            break;
        };
        index = next;
    }
}

fn paint_ruler(
    ws: &StudioWorkspace,
    area: Lane,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let bottom = area.top + RULER_HEIGHT;
    block(
        area.left,
        area.top,
        area.right,
        bottom,
        THEME.chrome_bg,
        window,
    );
    block(
        area.left,
        bottom - 1.0,
        area.right,
        bottom,
        THEME.gutter_bg,
        window,
    );
    let view = ws.view;
    if !ws.is_source_open()
        && let Some(range) = ws.marked_range()
    {
        let (x0, x1) = (
            area.left + view.x_of(range.start_us),
            area.left + view.x_of(range.end_us),
        );
        block(
            x0,
            area.top,
            x1,
            bottom - 1.0,
            faded(THEME.accent_blue, 0.18),
            window,
        );
        block(
            x0,
            area.top,
            x0 + 1.0,
            bottom - 1.0,
            THEME.accent_blue,
            window,
        );
        block(
            x1 - 1.0,
            area.top,
            x1,
            bottom - 1.0,
            THEME.accent_blue,
            window,
        );
    }
    let step = view.tick_seconds();
    let minor = if step <= 0.25 { 2 } else { 5 };
    let minor_step = step / f64::from(minor);
    let mut index = (view.time_at(0.0) as f64 / 1e6 / minor_step)
        .floor()
        .max(0.0) as i64;
    index -= index % i64::from(minor);
    for _ in 0..4096 {
        let seconds = index as f64 * minor_step;
        let time_us = (seconds * 1e6).round() as TimeUs;
        let x = (area.left + view.x_of(time_us)).round();
        if x > area.right {
            break;
        }
        if index % i64::from(minor) == 0 {
            block(
                x,
                bottom - 8.0,
                x + 1.0,
                bottom - 1.0,
                THEME.text_disabled,
                window,
            );
            label(
                tick_label(time_us, step),
                x + 4.0,
                area.top + 2.0,
                10.5,
                THEME.text_secondary,
            )
            .paint_if_fits(area.right - 3.0, window, cx);
        } else {
            block(
                x,
                bottom - 4.0,
                x + 1.0,
                bottom - 1.0,
                THEME.border_hairline,
                window,
            );
        }
        let Some(next) = index.checked_add(1) else {
            break;
        };
        index = next;
    }
}

fn tick_label(time_us: TimeUs, step: f64) -> String {
    if step >= 1.0 {
        format_short_time(time_us)
    } else {
        let mut text = format_marker_time(time_us);
        text.pop();
        text
    }
}

fn paint_markers(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    area: Lane,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let is_beat = ws.workspace == WorkspaceTab::BeatSync;
    if !is_beat {
        paint_beat_ticks(ws, project, area, window);
    }
    let visible: Vec<(&BeatMarker, f32)> = project
        .audio_sync
        .markers
        .iter()
        .filter(|marker| ws.shows_flag(marker.kind) && (is_beat || marker.kind != BeatKind::Custom))
        .map(|marker| (marker, (area.left + ws.view.x_of(marker.time_us)).round()))
        .filter(|(_, x)| *x > area.left - 60.0 && *x < area.right + 8.0)
        .collect();
    let ruler_bottom = area.top + RULER_HEIGHT;
    let music_bottom = (ruler_bottom + ws.wave_height()).min(area.bottom);
    let crowding = (area.right - area.left) / visible.len().max(1) as f32;
    let line_opacity = (crowding / 70.0).clamp(0.12, 0.8);
    for (marker, x) in &visible {
        let is_selected = ws.selected_markers.contains(&marker.id);
        let is_music = marker.kind == BeatKind::Custom;
        let is_major = matches!(
            marker.kind,
            BeatKind::Drop | BeatKind::Kill | BeatKind::Custom
        );
        let opacity = match (is_selected, is_beat, is_major) {
            (true, ..) => 1.0,
            (_, true, true) => 0.85,
            (_, false, _) => 0.35,
            _ => line_opacity,
        };
        let line_bottom = if is_beat && is_music {
            music_bottom
        } else {
            area.bottom
        };
        block(
            *x,
            ruler_bottom,
            *x + 1.0,
            line_bottom,
            faded(THEME.marker(marker.kind), opacity),
            window,
        );
    }
    let is_priority = |marker: &BeatMarker| {
        ws.selected_markers.contains(&marker.id)
            || marker.source == BeatSource::Manual
            || matches!(
                marker.kind,
                BeatKind::Drop | BeatKind::Kill | BeatKind::Custom
            )
    };
    let mut paint_group = |items: &[(&BeatMarker, f32)], keep_prominent: bool| {
        for (index, (marker, x)) in items.iter().enumerate() {
            let is_selected = ws.selected_markers.contains(&marker.id);
            let color = THEME.marker(marker.kind);
            let room = items
                .get(index + 1)
                .map_or(f32::INFINITY, |(_, next)| next - x);
            let text = label(
                i18n::beat_kind_label(ws.locale(), marker.kind),
                x + 4.0,
                ruler_bottom + 1.5,
                10.0,
                THEME.text_on_light,
            );
            let width = text.width(window) + 8.0;
            if is_beat && (room >= width + 1.0 || is_selected) {
                let flag = rect(*x, ruler_bottom, x + width, ruler_bottom + 14.0);
                frame(
                    flag,
                    color,
                    if is_selected {
                        THEME.text_primary
                    } else {
                        color
                    },
                    1.0,
                    window,
                );
                text.paint(window, cx);
            } else if room < 9.0 && !is_selected && !keep_prominent {
                block(*x, ruler_bottom, x + 2.0, ruler_bottom + 8.0, color, window);
            } else {
                let top = if is_beat {
                    ruler_bottom
                } else {
                    ruler_bottom - 11.0
                };
                polygon(
                    &[
                        (*x, top),
                        (x + 7.0, top),
                        (x + 7.0, top + 5.0),
                        (*x, top + 10.0),
                    ],
                    color,
                    window,
                );
                if is_selected {
                    block(
                        *x - 1.0,
                        top,
                        x + 1.0,
                        ruler_bottom,
                        THEME.text_primary,
                        window,
                    );
                }
            }
        }
    };
    if is_beat {
        let mut background = Vec::new();
        let mut foreground = Vec::new();
        for item in visible {
            if is_priority(item.0) {
                foreground.push(item);
            } else {
                background.push(item);
            }
        }
        let mut fg_xs: Vec<f32> = foreground.iter().map(|(_, fx)| *fx).collect();
        fg_xs.sort_by(f32::total_cmp);
        background.retain(|(_, bx)| {
            let pos = fg_xs.partition_point(|fx| *fx < *bx - 28.0);
            !fg_xs.get(pos).is_some_and(|fx| (*fx - *bx).abs() < 28.0)
        });
        paint_group(&background, false);
        paint_group(&foreground, true);
    } else {
        paint_group(&visible, false);
    }
}

fn paint_beat_ticks(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    area: Lane,
    window: &mut Window,
) {
    let bottom = area.top + RULER_HEIGHT - 1.0;
    let mut last_x = f32::NEG_INFINITY;
    for marker in &project.audio_sync.markers {
        let x = (area.left + ws.view.x_of(marker.time_us)).round();
        let is_tick = ws.shows_beat(marker.kind) && !ws.shows_flag(marker.kind);
        if is_tick && x - last_x >= 4.0 && x >= area.left && x <= area.right {
            block(
                x,
                bottom - 2.0,
                x + 2.0,
                bottom,
                faded(THEME.marker(marker.kind), 0.7),
                window,
            );
            last_x = x;
        }
    }
}

fn paint_overlays(
    ws: &StudioWorkspace,
    area: Lane,
    rows_top: f32,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    if let Some(time_us) = ws.snap_line_us {
        let x = (area.left + ws.view.x_of(time_us)).round();
        let ruler_bottom = area.top + RULER_HEIGHT;
        block(
            x,
            ruler_bottom - 8.0,
            x + 1.0,
            area.bottom,
            THEME.text_primary,
            window,
        );
        diamond(x + 0.5, ruler_bottom - 1.0, 3.5, THEME.accent_blue, window);
    }
    if let Some(time_us) = ws.engine.current_skim_us() {
        let x = (area.left + ws.view.x_of(time_us)).round();
        if x >= area.left - 4.0 && x <= area.right + 4.0 {
            let top = area.top + RULER_HEIGHT - 9.0;
            block(x, top, x + 1.0, area.bottom, THEME.vu_amber, window);
            polygon(
                &[(x - 4.0, top), (x + 4.0, top), (x, top + 6.0)],
                THEME.vu_amber,
                window,
            );
        }
    } else if let Some(time_us) = ws.hover_us
        && matches!(
            ws.tool,
            Tool::Razor | Tool::TrackSelectForward | Tool::TrackSelectBackward
        )
    {
        let x = (area.left + ws.view.x_of(time_us)).round();
        let line_color = if ws.tool == Tool::Razor {
            THEME.text_primary
        } else {
            THEME.accent_blue
        };
        block(x, rows_top, x + 1.0, area.bottom, line_color, window);
        match ws.tool {
            Tool::TrackSelectForward => {
                polygon(
                    &[
                        (x + 2.0, rows_top + 2.0),
                        (x + 8.0, rows_top + 6.0),
                        (x + 2.0, rows_top + 10.0),
                    ],
                    THEME.accent_blue,
                    window,
                );
                polygon(
                    &[
                        (x + 8.0, rows_top + 2.0),
                        (x + 14.0, rows_top + 6.0),
                        (x + 8.0, rows_top + 10.0),
                    ],
                    faded(THEME.accent_blue, 0.7),
                    window,
                );
            }
            Tool::TrackSelectBackward => {
                polygon(
                    &[
                        (x - 1.0, rows_top + 2.0),
                        (x - 7.0, rows_top + 6.0),
                        (x - 1.0, rows_top + 10.0),
                    ],
                    THEME.accent_blue,
                    window,
                );
                polygon(
                    &[
                        (x - 7.0, rows_top + 2.0),
                        (x - 13.0, rows_top + 6.0),
                        (x - 7.0, rows_top + 10.0),
                    ],
                    faded(THEME.accent_blue, 0.7),
                    window,
                );
            }
            _ => {}
        }
    }
    match &ws.gesture {
        Some(Gesture::Marquee { start, end, .. }) => frame(
            rect(
                f32::from(start.x.min(end.x)),
                f32::from(start.y.min(end.y)),
                f32::from(start.x.max(end.x)),
                f32::from(start.y.max(end.y)),
            ),
            faded(THEME.accent_blue, 0.12),
            THEME.accent_blue,
            0.0,
            window,
        ),
        Some(Gesture::ZoomRange { start_x, end_x, .. }) => frame(
            rect(
                start_x.min(*end_x),
                rows_top,
                start_x.max(*end_x),
                area.bottom,
            ),
            faded(THEME.text_primary, 0.08),
            THEME.text_secondary,
            0.0,
            window,
        ),
        Some(Gesture::VolumeLine { cursor, db, .. }) => {
            let bx = (f32::from(cursor.x) + 12.0).min(area.right - 92.0);
            let by = (f32::from(cursor.y) - 22.0).max(area.top + 4.0);
            label(
                format!(
                    "{} {}",
                    crate::i18n::pick(ws.locale(), "Volume", "음량"),
                    format_volume_db(*db)
                ),
                bx + 4.0,
                by + 1.5,
                10.5,
                THEME.gutter_bg,
            )
            .semibold()
            .paint_badge(by, 16.0, THEME.accent_blue, window, cx);
        }
        _ => {}
    }
}

fn paint_drop_hint(
    ws: &StudioWorkspace,
    rows: &[LaneRow],
    origin: f32,
    area: Lane,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let Some(hint) = &ws.drop_hint else {
        return;
    };
    let row = rows
        .iter()
        .find(|row| hint.track_id.as_ref() == Some(&row.track_id));
    let Some(row) = row else {
        return;
    };
    let x0 = area.left + ws.view.x_of(hint.range.start_us);
    let x1 = area.left + ws.view.x_of(hint.range.end_us);
    let ghost = rect(
        x0,
        origin + row.top + 1.0,
        x1.max(x0 + 3.0),
        origin + row.bottom() - 1.0,
    );
    let (color, _) = THEME.clip(row.kind, row.is_sfx);
    frame(ghost, faded(color, 0.6), THEME.accent_blue, 2.0, window);
    label(
        hint.label.clone(),
        x0 + 6.0,
        origin + row.top + 2.0,
        11.0,
        THEME.text_primary,
    )
    .paint_fitted(x1 - x0 - 10.0, window, cx);
}

fn paint_row(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    row: &LaneRow,
    lane: Lane,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let Some(track) = project.tracks.get(row.track_index) else {
        return;
    };
    if row.is_bgm {
        paint_music_clip(ws, project, track, lane, window, cx);
    }
    for clip in &track.clips {
        let x0 = area_x(ws, lane, clip.timeline_start_us);
        let x1 = area_x(ws, lane, clip.end_us());
        if x1 < lane.left - 1.0 || x0 > lane.right + 1.0 {
            continue;
        }
        paint_clip(
            ws,
            project,
            (track, row, clip),
            (
                Lane {
                    left: x0,
                    right: x1,
                    ..lane
                },
                lane,
            ),
            window,
            cx,
        );
    }
    for clip in &track.clips {
        paint_transition(ws, track, clip, lane, window);
    }
    if ws.workspace != WorkspaceTab::BeatSync && row.is_bgm {
        paint_music_layer_markers(ws, project, track, lane, window);
    }
    if track.locked {
        paint_locked_lane(
            Lane {
                top: lane.top - 1.0,
                bottom: lane.bottom + 1.0,
                ..lane
            },
            window,
        );
    }
}

fn paint_music_layer_markers(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    track: &Track,
    lane: Lane,
    window: &mut Window,
) {
    if !ws.shows_flag(BeatKind::Custom) {
        return;
    }
    let is_silent = track.muted || track.audio_muted || project.audio_sync.muted;
    let opacity = if is_silent { MUTED_OPACITY } else { 1.0 };
    let color = THEME.marker(BeatKind::Custom);
    let flag_top = lane.top + 1.0;
    for marker in project
        .audio_sync
        .markers
        .iter()
        .filter(|m| m.kind == BeatKind::Custom)
    {
        let mx = (lane.left + ws.view.x_of(marker.time_us)).round();
        if mx < lane.left - 5.0 || mx > lane.right + 5.0 {
            continue;
        }
        let is_picked = ws.selected_markers.contains(&marker.id);
        block(
            if is_picked { mx - 0.5 } else { mx },
            flag_top + 8.0,
            if is_picked { mx + 1.5 } else { mx + 1.0 },
            lane.bottom - 1.0,
            faded(
                if is_picked { THEME.text_primary } else { color },
                if is_picked { 0.9 } else { 0.6 } * opacity,
            ),
            window,
        );
        if is_picked {
            polygon(
                &[
                    (mx - 5.5, flag_top - 0.5),
                    (mx + 5.5, flag_top - 0.5),
                    (mx + 5.5, flag_top + 6.0),
                    (mx, flag_top + 11.0),
                    (mx - 5.5, flag_top + 6.0),
                ],
                THEME.text_primary,
                window,
            );
        }
        polygon(
            &[
                (mx - 4.5, flag_top),
                (mx + 4.5, flag_top),
                (mx + 4.5, flag_top + 5.5),
                (mx, flag_top + 9.5),
                (mx - 4.5, flag_top + 5.5),
            ],
            faded(color, opacity),
            window,
        );
        block(
            mx - 4.5,
            flag_top,
            mx + 4.5,
            flag_top + 1.0,
            faded(
                THEME.text_primary,
                if is_picked { 1.0 } else { 0.7 } * opacity,
            ),
            window,
        );
    }
}

fn paint_locked_lane(lane: Lane, window: &mut Window) {
    masked(lane, window, |window| {
        block(
            lane.left,
            lane.top,
            lane.right,
            lane.bottom,
            faded(THEME.gutter_bg, 0.34),
            window,
        );
        diagonal_hatch(
            (lane.left, lane.top, lane.right, lane.bottom),
            12.0,
            5.0,
            0.0,
            faded(THEME.gutter_bg, 0.52),
            window,
        );
        diagonal_hatch(
            (lane.left, lane.top, lane.right, lane.bottom),
            12.0,
            2.5,
            5.0,
            faded(THEME.text_primary, 0.18),
            window,
        );
        block(
            lane.left,
            lane.top,
            lane.right,
            lane.top + 1.0,
            faded(THEME.text_secondary, 0.28),
            window,
        );
        block(
            lane.left,
            lane.bottom - 1.0,
            lane.right,
            lane.bottom,
            faded(THEME.text_secondary, 0.28),
            window,
        );
    });
}

fn area_x(ws: &StudioWorkspace, lane: Lane, time_us: TimeUs) -> f32 {
    lane.left + ws.view.x_of(time_us)
}

fn clip_opacity(track: &Track, clip: &Clip) -> f32 {
    let is_silent = track.kind == TrackKind::Audio && (track.audio_muted || clip.audio_muted);
    if track.muted || clip.muted || is_silent {
        MUTED_OPACITY
    } else {
        1.0
    }
}

fn paint_clip(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    target: (&Track, &LaneRow, &Clip),
    lanes: (Lane, Lane),
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let (track, row, clip) = target;
    let (span, lane) = lanes;
    let opacity = clip_opacity(track, clip);
    let is_selected = ws.is_clip_selected(&clip.id);
    let (base, wave) = THEME.clip(track.kind, row.is_sfx);
    let body = rect(
        span.left,
        span.top,
        (span.right - 1.0).max(span.left + 1.0),
        span.bottom,
    );
    let height = span.bottom - span.top;
    let asset = clip.asset_id.as_ref().and_then(|id| project.assets.get(id));
    let is_offline = asset.is_some_and(|asset| asset.is_offline);
    let edge = faded(THEME.gutter_bg, 0.6);
    frame(body, faded(base, opacity), edge, 2.0, window);
    let visible = Lane {
        left: span.left.max(lane.left),
        right: (span.right - 1.0).min(lane.right),
        ..span
    };
    let has_filmstrip = track.kind == TrackKind::Video && height >= 36.0;
    let waveform = clip.asset_id.as_ref().and_then(|id| ws.media.waveform(id));
    let volume_band = volume_band_for_clip(
        project,
        row,
        clip,
        span.top,
        span.bottom,
        waveform.is_some(),
    );
    let volume_active = ws.hover_volume_clip.as_ref() == Some(&clip.id)
        || matches!(&ws.gesture, Some(Gesture::VolumeLine { clip_id, .. }) if clip_id == &clip.id);
    masked(visible, window, |window| {
        if has_filmstrip && !is_offline {
            let film_bottom = volume_band
                .filter(|_| track.kind == TrackKind::Video)
                .map_or(span.bottom - 1.0, |(vt, _)| vt - 1.0);
            let strip = Lane {
                top: span.top + NAME_BAR,
                bottom: film_bottom.max(span.top + NAME_BAR + 8.0),
                ..span
            };
            let aspect = asset
                .filter(|asset| asset.width.is_some() && asset.height.is_some())
                .map_or(16.0 / 9.0, |asset| {
                    let w = asset.width.unwrap_or(16).max(1) as f32;
                    let h = asset.height.unwrap_or(9).max(1) as f32;
                    (w / h).clamp(0.2, 5.0)
                });
            paint_filmstrip(ws, clip, strip, visible, aspect, opacity, window);
        }
        if track.kind == TrackKind::Video
            && let (Some((vt, vb)), Some(waveform)) = (volume_band, &waveform)
        {
            block(
                visible.left,
                vt,
                visible.right,
                vb,
                faded(THEME.clip_audio, 0.62 * opacity),
                window,
            );
            block(
                visible.left,
                vt,
                visible.right,
                vt + 1.0,
                faded(THEME.gutter_bg, 0.7),
                window,
            );
            let strip = Lane {
                top: vt + 1.0,
                bottom: vb - 1.0,
                ..span
            };
            paint_clip_wave(
                &ws.view,
                clip,
                &waveform.channels[0],
                (strip, visible),
                faded(THEME.wave_audio, opacity),
                audio_visual_gain(clip.volume_db),
                window,
            );
            paint_volume_line(
                clip.volume_db,
                vt,
                vb,
                visible,
                volume_active,
                opacity,
                window,
            );
        }
        if track.kind == TrackKind::Audio {
            if let Some(waveform) = &waveform {
                let strip = Lane {
                    top: span.top + 3.0,
                    bottom: span.bottom - 3.0,
                    ..span
                };
                paint_clip_wave(
                    &ws.view,
                    clip,
                    &waveform.channels[0],
                    (strip, visible),
                    faded(wave, opacity),
                    audio_visual_gain(clip.volume_db),
                    window,
                );
                paint_fades(&ws.view, clip, span, window);
            }
            if let Some((vt, vb)) = volume_band {
                paint_volume_line(
                    clip.volume_db,
                    vt,
                    vb,
                    visible,
                    volume_active,
                    opacity,
                    window,
                );
            }
        }
    });
    let chip = track
        .transition_window(clip)
        .filter(|_| !has_filmstrip)
        .map_or(0.0, |window| {
            (ws.view
                .width_of(window.end_us.saturating_sub(clip.timeline_start_us)))
            .max(9.0)
        });
    let text_left = visible.left.max(span.left + 1.0 + chip) + 5.0;
    let is_linked = clip_is_linked_or_grouped(project, &clip.id);
    let prefix = if is_linked {
        match track.kind {
            TrackKind::Video => "[V] ",
            TrackKind::Audio if linked_parent_id(&clip.id).is_some() => "[A] ",
            _ => "[G] ",
        }
    } else {
        ""
    };
    let mut name = format!("{prefix}{}", clip.name);
    if is_retimed(&clip.velocity) {
        let avg = average_speed(clip);
        if avg.is_finite() {
            name = format!("{name}  {:.0}%", avg * 100.0);
        }
    }
    if volume_band.is_some() && (!clip.volume_db.is_finite() || clip.volume_db.abs() >= 0.05) {
        name = format!("{name}  {}", format_volume_db(clip.volume_db));
    }
    if is_offline {
        name = format!(
            "{}: {name}",
            crate::i18n::pick(ws.locale(), "Offline", "오프라인")
        );
    }
    let text_top = if has_filmstrip {
        span.top + 0.5
    } else if track.kind == TrackKind::Audio {
        span.top + 1.0
    } else {
        span.top + (height - 14.0) / 2.0
    };
    label(
        name,
        text_left,
        text_top,
        11.0,
        faded(
            if is_offline {
                THEME.vu_amber
            } else {
                THEME.text_primary
            },
            opacity,
        ),
    )
    .paint_fitted(visible.right - text_left - 5.0, window, cx);
    if !clip.markers.is_empty() {
        let marker_color = match track.kind {
            TrackKind::Video => THEME.telemetry_ok,
            TrackKind::Audio => THEME.vu_amber,
            TrackKind::FxAdjustment => THEME.marker_snare,
        };
        let flag_top = span.top + 1.0;
        for marker in &clip.markers {
            let is_picked = ws
                .selected_clip_marker
                .as_ref()
                .is_some_and(|(cid, mid)| *cid == clip.id && *mid == marker.id);
            let mx = (span.left + ws.view.width_of(marker.local_time_us)).round();
            if mx >= visible.left - 5.0 && mx <= visible.right + 5.0 {
                block(
                    if is_picked { mx - 0.5 } else { mx },
                    flag_top + 8.0,
                    if is_picked { mx + 1.5 } else { mx + 1.0 },
                    span.bottom - 1.0,
                    faded(
                        if is_picked {
                            THEME.text_primary
                        } else {
                            marker_color
                        },
                        if is_picked { 0.9 } else { 0.5 } * opacity,
                    ),
                    window,
                );
                if is_picked {
                    polygon(
                        &[
                            (mx - 5.5, flag_top - 0.5),
                            (mx + 5.5, flag_top - 0.5),
                            (mx + 5.5, flag_top + 6.0),
                            (mx, flag_top + 11.0),
                            (mx - 5.5, flag_top + 6.0),
                        ],
                        THEME.text_primary,
                        window,
                    );
                }
                polygon(
                    &[
                        (mx - 4.5, flag_top),
                        (mx + 4.5, flag_top),
                        (mx + 4.5, flag_top + 5.5),
                        (mx, flag_top + 9.5),
                        (mx - 4.5, flag_top + 5.5),
                    ],
                    faded(marker_color, opacity),
                    window,
                );
                block(
                    mx - 4.5,
                    flag_top,
                    mx + 4.5,
                    flag_top + 1.0,
                    faded(
                        THEME.text_primary,
                        if is_picked { 1.0 } else { 0.7 } * opacity,
                    ),
                    window,
                );
            }
        }
    }
    if ws.workspace == WorkspaceTab::Velocity && track.kind == TrackKind::Video {
        for (index, kf) in clip.velocity.keyframes.iter().enumerate() {
            let x = span.left + ws.view.width_of(kf.local_time_us);
            if x >= lane.left && x <= lane.right {
                let is_picked = is_selected && ws.selected_keyframes.contains(&index);
                diamond(
                    x,
                    span.top + 1.0,
                    4.0,
                    if is_picked {
                        THEME.curve_blue
                    } else {
                        THEME.check_fill
                    },
                    window,
                );
            }
        }
    }
    if is_selected {
        frame(
            body,
            faded(THEME.accent_blue, 0.0),
            THEME.accent_blue,
            2.0,
            window,
        );
    }
    if ws.hover_skim_clip.as_ref() == Some(&clip.id)
        && let Some(skim_us) = ws.engine.current_skim_us()
    {
        let sx = (lane.left + ws.view.x_of(skim_us)).round();
        if sx >= visible.left && sx <= visible.right {
            block(
                sx - 0.5,
                span.top,
                sx + 1.5,
                span.bottom,
                THEME.vu_amber,
                window,
            );
        }
    }
}

fn paint_volume_line(
    volume_db: f32,
    top: f32,
    bottom: f32,
    visible: Lane,
    is_active: bool,
    opacity: f32,
    window: &mut Window,
) {
    let y = volume_y(volume_db, top, bottom).round();
    let thickness = if is_active { 2.0 } else { 1.0 };
    let color = if is_active {
        THEME.accent_blue
    } else {
        faded(THEME.text_primary, 0.72 * opacity)
    };
    block(visible.left, y, visible.right, y + thickness, color, window);
}

fn paint_fades(view: &SharedTimeViewport, clip: &Clip, span: Lane, window: &mut Window) {
    let color = faded(THEME.text_primary, 0.7);
    let shade = faded(THEME.gutter_bg, 0.45);
    let (top, bottom) = (span.top + 1.0, span.bottom - 1.0);
    if clip.adjust.fade_in_us > 0 {
        let x = span.left + view.width_of(clip.adjust.fade_in_us.min(clip.duration_us));
        polygon(
            &[(span.left, top), (x, top), (span.left, bottom)],
            shade,
            window,
        );
        line(&[(span.left, bottom), (x, top)], 1.0, color, window);
    }
    if clip.adjust.fade_out_us > 0 {
        let x = span.right - view.width_of(clip.adjust.fade_out_us.min(clip.duration_us));
        polygon(
            &[(x, top), (span.right, top), (span.right, bottom)],
            shade,
            window,
        );
        line(&[(x, top), (span.right, bottom)], 1.0, color, window);
    }
}

fn paint_transition(
    ws: &StudioWorkspace,
    track: &Track,
    clip: &Clip,
    lane: Lane,
    window: &mut Window,
) {
    let Some(span) = track.transition_window(clip) else {
        return;
    };
    let x0 = area_x(ws, lane, span.start_us);
    let x1 = area_x(ws, lane, span.end_us);
    if x1 < lane.left || x0 > lane.right {
        return;
    }
    let height = (lane.bottom - lane.top).min(18.0);
    let top = lane.bottom - height - 1.0;
    let middle = area_x(ws, lane, clip.timeline_start_us);
    let half = ((x1 - x0) / 2.0).max(9.0);
    let (x0, x1) = if span.outgoing.is_some() {
        (middle - half, middle + half)
    } else {
        (middle, middle + half * 2.0)
    };
    let bottom = top + height;
    frame(
        rect(x0, top, x1, bottom),
        THEME.control_active,
        THEME.text_secondary,
        2.0,
        window,
    );
    let center = (x0 + x1) / 2.0;
    let (y0, y1) = (top + 4.0, bottom - 4.0);
    polygon(
        &[
            (center - 5.0, y0),
            (center, (y0 + y1) / 2.0),
            (center - 5.0, y1),
        ],
        THEME.text_primary,
        window,
    );
    polygon(
        &[
            (center + 5.0, y0),
            (center + 5.0, y1),
            (center, (y0 + y1) / 2.0),
        ],
        THEME.text_primary,
        window,
    );
}

fn thumbnail_step_us(tile_us: TimeUs) -> TimeUs {
    let mut step_us = 250_000;
    while step_us <= tile_us / 2 {
        step_us *= 2;
    }
    step_us
}

fn paint_filmstrip(
    ws: &StudioWorkspace,
    clip: &Clip,
    strip: Lane,
    visible: Lane,
    aspect: f32,
    opacity: f32,
    window: &mut Window,
) {
    let Some(asset_id) = &clip.asset_id else {
        return;
    };
    if !(visible.left.is_finite() && visible.right.is_finite() && visible.right > visible.left) {
        return;
    }
    let height = strip.bottom - strip.top;
    let tile = (height * aspect).max(8.0);
    let step_us = thumbnail_step_us(ws.view.span_us(tile));
    let first = ((visible.left - strip.left) / tile).floor().max(0.0) as usize;
    let last = ((visible.right - strip.left) / tile).ceil().max(0.0) as usize;
    for index in first..last.min(first.saturating_add(512)) {
        let x0 = strip.left + index as f32 * tile;
        let local_us = ws
            .view
            .span_us((index as f32 + 0.5) * tile)
            .min(clip.duration_us);
        let raw_source = source_us_at(clip, local_us);
        let source_us = if raw_source.is_finite() {
            raw_source.max(0.0) as TimeUs
        } else {
            clip.source_in_us
        };
        let source_us = source_us / step_us * step_us;
        let image = ws
            .media
            .thumbnail(&ws.engine, asset_id, source_us)
            .or_else(|| ws.media.nearest_thumbnail(asset_id, source_us));
        if let Some(image) = image {
            let bounds = rect(x0, strip.top, x0 + tile, strip.bottom);
            let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
        }
        block(
            x0 + tile - 0.5,
            strip.top,
            x0 + tile,
            strip.bottom,
            faded(THEME.gutter_bg, 0.5),
            window,
        );
    }
    if opacity < 1.0 {
        block(
            visible.left,
            strip.top,
            visible.right,
            strip.bottom,
            faded(THEME.well_bg, 1.0 - opacity),
            window,
        );
    }
}

pub fn peaks_between(waveform: &WaveformCache, from_us: f64, to_us: f64) -> (f32, f32) {
    let per_us = f64::from(waveform.sample_rate) / 1e6;
    let (from, to) = (from_us.max(0.0) * per_us, to_us.max(0.0) * per_us);
    let span = (to - from).max(1.0);
    let level = waveform
        .levels
        .iter()
        .rev()
        .find(|level| f64::from(level.samples_per_bin) <= span)
        .or_else(|| waveform.levels.first());
    let Some(level) = level else {
        return (0.0, 0.0);
    };
    let bin = f64::from(level.samples_per_bin.max(1));
    let first = (from / bin) as usize;
    let last = ((to / bin).ceil() as usize)
        .max(first.saturating_add(1))
        .min(level.peaks.len());
    level
        .peaks
        .get(first..last)
        .unwrap_or_default()
        .iter()
        .fold((0.0, 0.0), |(low, high), (min, max)| {
            (f32::min(low, *min), f32::max(high, *max))
        })
}

fn paint_wave_linear(
    waveform: &WaveformCache,
    lanes: (Lane, Lane),
    source: (f64, f64),
    color: Rgba,
    gain: f32,
    window: &mut Window,
) {
    let (strip, visible) = lanes;
    let (origin_us, per_px_us) = source;
    if !(visible.left.is_finite()
        && visible.right.is_finite()
        && visible.right > visible.left
        && origin_us.is_finite()
        && per_px_us.is_finite())
    {
        return;
    }
    let gain = if gain.is_finite() { gain } else { 1.0 };
    let per_us = f64::from(waveform.sample_rate) / 1e6;
    let span_samples = (per_px_us.abs() * per_us).max(1.0);
    let Some(level) = waveform
        .levels
        .iter()
        .rev()
        .find(|level| f64::from(level.samples_per_bin) <= span_samples)
        .or_else(|| waveform.levels.first())
    else {
        return;
    };
    let peaks = &level.peaks;
    let peak_len = peaks.len();
    let inv_bin = per_us / f64::from(level.samples_per_bin.max(1));
    let middle = (strip.top + strip.bottom) / 2.0;
    let reach = (strip.bottom - strip.top) / 2.0;
    let mut x = visible.left.floor();
    let mut from_us = origin_us + f64::from(x - visible.left) * per_px_us;
    for _ in 0..8192 {
        if x >= visible.right {
            break;
        }
        let to_us = from_us + per_px_us;
        let first = (from_us.max(0.0) * inv_bin) as usize;
        let last = ((to_us.max(0.0) * inv_bin).ceil() as usize)
            .max(first.saturating_add(1))
            .min(peak_len);
        let (low, high) = peaks.get(first..last).unwrap_or_default().iter().fold(
            (0.0f32, 0.0f32),
            |(lo, hi), (min, max)| {
                let min_v = if min.is_finite() { *min } else { 0.0 };
                let max_v = if max.is_finite() { *max } else { 0.0 };
                (lo.min(min_v), hi.max(max_v))
            },
        );
        from_us = to_us;
        let top = middle - ((high * gain).min(1.0) * reach).max(0.5);
        let bottom = middle - ((low * gain).max(-1.0) * reach).min(-0.5);
        block(x, top, x + 1.0, bottom, color, window);
        let next_x = x + 1.0;
        if next_x <= x {
            break;
        }
        x = next_x;
    }
}

fn paint_clip_wave(
    view: &SharedTimeViewport,
    clip: &Clip,
    waveform: &WaveformCache,
    lanes: (Lane, Lane),
    color: Rgba,
    gain: f32,
    window: &mut Window,
) {
    let (strip, visible) = lanes;
    let us_per_px = 1e6 / f64::from(view.px_per_sec.max(1e-3));
    if !is_retimed(&clip.velocity) {
        let start_us = clip.source_in_us as f64 + f64::from(visible.left - strip.left) * us_per_px;
        paint_wave_linear(
            waveform,
            (strip, visible),
            (start_us, us_per_px),
            color,
            gain,
            window,
        );
        return;
    }
    let mut x = visible.left;
    if !(x.is_finite()
        && visible.right.is_finite()
        && strip.left.is_finite()
        && visible.right > x
        && clip.duration_us > 0)
    {
        return;
    }
    let mut local_x = view.span_us(x - strip.left).min(clip.duration_us);
    let mut from_us = source_us_at(clip, local_x);
    for _ in 0..4096 {
        if x >= visible.right {
            break;
        }
        let end = (x + RETIME_STEP_PX).min(visible.right);
        if end <= x {
            break;
        }
        let next_local = view.span_us(end - strip.left).min(clip.duration_us);
        let to_us = from_us + source_offset_us(&clip.velocity, local_x, next_local);
        let per_px = (to_us - from_us) / f64::from((end - x).max(0.01));
        paint_wave_linear(
            waveform,
            (
                strip,
                Lane {
                    left: x,
                    right: end,
                    ..visible
                },
            ),
            (from_us, per_px),
            color,
            gain,
            window,
        );
        x = end;
        local_x = next_local;
        from_us = to_us;
    }
}

fn paint_music_clip(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    track: &Track,
    lane: Lane,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    let (Some(range), Some(asset_id)) = (bgm_track_span(project), &project.audio_sync.bgm_asset_id)
    else {
        return;
    };
    let span = Lane {
        left: area_x(ws, lane, range.start_us),
        right: area_x(ws, lane, range.end_us),
        ..lane
    };
    if span.right < lane.left || span.left > lane.right {
        return;
    }
    let is_silent = track.muted || track.audio_muted || project.audio_sync.muted;
    let opacity = if is_silent { MUTED_OPACITY } else { 1.0 };
    let is_selected = ws.is_clip_selected(BGM_CLIP_ID);
    let body = rect(
        span.left,
        span.top,
        (span.right - 1.0).max(span.left + 1.0),
        span.bottom,
    );
    frame(
        body,
        faded(THEME.clip_audio, opacity),
        if is_selected {
            THEME.accent_blue
        } else {
            faded(THEME.gutter_bg, 0.6)
        },
        2.0,
        window,
    );
    let visible = Lane {
        left: span.left.max(lane.left),
        right: (span.right - 1.0).min(lane.right),
        ..span
    };
    if let Some(waveform) = ws.media.waveform(asset_id) {
        let strip = Lane {
            top: span.top + 3.0,
            bottom: span.bottom - 3.0,
            ..span
        };
        let trim_start = project.audio_sync.trim_start_us as f64;
        let per_px = 1e6 / f64::from(ws.view.px_per_sec.max(1e-3));
        let origin_us = trim_start + f64::from(visible.left - span.left) * per_px;
        masked(visible, window, |window| {
            paint_wave_linear(
                &waveform.channels[0],
                (strip, visible),
                (origin_us, per_px),
                faded(THEME.wave_audio, opacity),
                audio_visual_gain(project.audio_sync.volume_db),
                window,
            );
        });
    }
    let name = project
        .assets
        .get(asset_id)
        .map_or(String::new(), |asset| asset.name.clone());
    let text_left = visible.left + 6.0;
    label(
        name,
        text_left,
        span.top + 1.0,
        11.0,
        faded(THEME.text_primary, opacity),
    )
    .paint_fitted(visible.right - text_left - 5.0, window, cx);
}

fn paint_music(
    ws: &StudioWorkspace,
    project: &ProjectSchema,
    lane: Lane,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) {
    block(
        lane.left,
        lane.top,
        lane.right,
        lane.bottom,
        THEME.graph_bg,
        window,
    );
    paint_grid(ws, project, lane, window);
    let inner = Lane {
        top: lane.top + FLAG_LANE,
        bottom: lane.bottom - 1.0,
        ..lane
    };
    let height = inner.bottom - inner.top;
    let channel_height = height * 0.41;
    let waveform = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| ws.media.waveform(id));
    let Some(range) = bgm_span(project) else {
        label(
            crate::i18n::pick(
                ws.locale(),
                "Import a music file to see its waveform and beats",
                "음악 파일을 가져오면 파형과 비트가 표시됩니다",
            ),
            lane.left + 14.0,
            inner.top + height / 2.0 - 8.0,
            11.5,
            THEME.text_secondary,
        )
        .paint(window, cx);
        return;
    };
    let left = area_x(ws, lane, range.start_us);
    let visible = Lane {
        left: left.max(lane.left),
        right: area_x(ws, lane, range.end_us).min(lane.right),
        ..inner
    };
    let opacity = if project.audio_sync.muted {
        MUTED_OPACITY
    } else {
        1.0
    };
    let trim_start = project.audio_sync.trim_start_us as f64;
    let per_px = 1e6 / f64::from(ws.view.px_per_sec.max(1e-3));
    let origin_us = trim_start + f64::from(visible.left - left) * per_px;
    let source_us = |x: f32| trim_start + f64::from(x - left) * per_px;
    for side in 0..2 {
        let top = inner.top + side as f32 * channel_height;
        let strip = Lane {
            top: top + 2.0,
            bottom: top + channel_height - 2.0,
            ..visible
        };
        let middle = (strip.top + strip.bottom) / 2.0;
        block(
            lane.left,
            middle,
            lane.right,
            middle + 1.0,
            THEME.border_subtle,
            window,
        );
        if let Some(waveform) = &waveform {
            paint_wave_linear(
                &waveform.channels[side],
                (strip, visible),
                (origin_us, per_px),
                faded(THEME.wave_audio, opacity),
                audio_visual_gain(project.audio_sync.volume_db),
                window,
            );
        }
    }
    let Some(waveform) = &waveform else {
        label(
            crate::i18n::pick(
                ws.locale(),
                "Building the waveform...",
                "파형을 분석하는 중...",
            ),
            visible.left + 14.0,
            inner.top + 6.0,
            11.0,
            THEME.text_secondary,
        )
        .paint(window, cx);
        return;
    };
    let energy_top = inner.top + channel_height * 2.0 + 2.0;
    let energy_height = inner.bottom - energy_top;
    let level_at = |x: f32| {
        let (low, high) = peaks_between(
            &waveform.channels[0],
            source_us(x),
            source_us(x + ENVELOPE_PX),
        );
        ((high - low) / 2.0).clamp(0.0, 1.0)
    };
    if !(visible.left.is_finite() && visible.right.is_finite() && visible.right > visible.left) {
        return;
    }
    let mut x = (visible.left / ENVELOPE_PX).floor() * ENVELOPE_PX;
    let mut contour = vec![(x, inner.bottom)];
    for _ in 0..4096 {
        if x >= visible.right + ENVELOPE_PX {
            break;
        }
        let level =
            (level_at(x - ENVELOPE_PX) + 2.0 * level_at(x) + level_at(x + ENVELOPE_PX)) / 4.0;
        contour.push((x + ENVELOPE_PX / 2.0, inner.bottom - level * energy_height));
        let next_x = x + ENVELOPE_PX;
        if next_x <= x {
            break;
        }
        x = next_x;
    }
    contour.push((x, inner.bottom));
    polygon(&contour, faded(THEME.clip_audio, opacity * 0.6), window);
}

pub fn frame_under(ws: &StudioWorkspace, time_us: TimeUs) -> TimeUs {
    frame_under_with_modifiers(ws, time_us, false)
}

pub fn frame_under_with_modifiers(
    ws: &StudioWorkspace,
    time_us: TimeUs,
    shift_held: bool,
) -> TimeUs {
    let project = ws.engine.project();
    if !shift_held && (!ws.pointer_snap || ws.snap == SnapMode::Off) {
        return snap_to_frame(time_us, project.meta.fps);
    }
    let targets = if shift_held && ws.snap == SnapMode::Off {
        ws.scrub_snap_targets()
    } else {
        ws.snap_targets(&[])
    };
    crate::time_view::snap_time(
        &[time_us],
        targets,
        ws.view.span_us(if shift_held { 12.0 } else { 8.0 }),
    )
    .map_or_else(
        || snap_to_frame(time_us, project.meta.fps),
        |(_, target)| target,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_come_from_the_matching_moment() {
        let mut samples = vec![0.0f32; 48_000];
        samples[24_000] = 0.8;
        samples[24_010] = -0.6;
        let waveform = WaveformCache::build(&samples, 48_000, 1_000_000);
        for width_us in [1_000.0, 20_000.0, 200_000.0] {
            let hit = peaks_between(&waveform, 500_000.0 - width_us / 2.0, 500_000.0 + width_us);
            assert_eq!(hit, (-0.6, 0.8), "{width_us}");
        }
        assert_eq!(peaks_between(&waveform, 0.0, 100_000.0), (0.0, 0.0));
        assert_eq!(
            peaks_between(&waveform, 5_000_000.0, 5_100_000.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn thumbnail_steps_stay_stable_while_zooming() {
        assert_eq!(thumbnail_step_us(100), 250_000);
        assert_eq!(thumbnail_step_us(900_000), 500_000);
        assert_eq!(thumbnail_step_us(1_000_000), 1_000_000);
        assert!(thumbnail_step_us(u64::MAX) >= 250_000);
    }
}
