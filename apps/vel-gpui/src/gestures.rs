use std::collections::BTreeSet;

use gpui_kit::{Bounds, Context, Modifiers, Pixels, Point, SharedString, Window};
use vel_engine::edit_ops::{ClipEdge, clip_link_group, snap_to_frame};
use vel_engine::velocity_ops::{move_keyframe, restore_pins};
use vel_schema::{
    BeatPin, Clip, ClipParam, EntityId, ProjectSchema, Rational, TimeRangeUs, TimeUs,
    TransitionKind,
};

use crate::i18n;
use crate::panels::timeline_scene::{db_at_y, volume_band_for_clip, volume_y};
use crate::state::{BGM_CLIP_ID, LaneRow, SnapMode, StudioWorkspace, Tool, WorkspaceTab};
use crate::time_view::snap_time;

pub const RULER_HEIGHT: f32 = 28.0;
pub const SCROLLBAR_SIZE: f32 = 11.0;
pub const LANE_HEADER_WIDTH: f32 = 206.0;
const SNAP_PX: f32 = 8.0;
const EDGE_PX: f32 = 6.0;
const FLAG_HALF_PX: f32 = 7.0;
const CLICK_TRAVEL_PX: f32 = 3.0;
const AUTO_SCROLL_MARGIN_PX: f32 = 18.0;
const MIN_WAVE_HEIGHT: f32 = 84.0;

#[derive(Debug, Clone, Copy)]
pub struct PointerUpdate {
    pub position: Point<Pixels>,
    pub modifiers: Modifiers,
    pub is_fresh: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DropHint {
    pub label: SharedString,
    pub track_id: Option<EntityId>,
    pub range: TimeRangeUs,
}

#[derive(Debug, Clone)]
pub enum Gesture {
    Split {
        key: String,
        is_vertical: bool,
        area: Bounds<Pixels>,
        min_px: [f32; 2],
    },
    Scrub,
    Marquee {
        start: Point<Pixels>,
        end: Point<Pixels>,
        kept: Vec<EntityId>,
    },
    MoveClips {
        ids: Vec<EntityId>,
        clicked: EntityId,
        grab: Point<Pixels>,
        grab_us: TimeUs,
        origin_track_id: EntityId,
        edges: Vec<TimeUs>,
        keeps_selection: bool,
        bgm_origin_us: Option<TimeUs>,
        has_moved: bool,
    },
    MoveBgm {
        grab: Point<Pixels>,
        grab_us: TimeUs,
        offset_us: TimeUs,
        origin_track_id: EntityId,
        has_moved: bool,
    },
    TrimBgm {
        edge: ClipEdge,
        grab_dx: f32,
        is_ripple: bool,
        has_moved: bool,
    },
    Trim {
        clip_id: EntityId,
        edge: ClipEdge,
        grab_dx: f32,
        is_ripple: bool,
        has_moved: bool,
    },
    Slip {
        clip_id: EntityId,
        grab_x: f32,
        has_moved: bool,
    },
    Pan {
        last: Point<Pixels>,
    },
    ZoomRange {
        start_x: f32,
        end_x: f32,
        zooms_out: bool,
    },
    Marker {
        id: EntityId,
        grab_x: f32,
        has_moved: bool,
    },
    ClipMarker {
        clip_id: EntityId,
        marker_id: EntityId,
        grab_x: f32,
        has_moved: bool,
    },
    ScrollX {
        grab_x: f32,
        scroll_px: f32,
        px_per_px: f32,
    },
    ScrollY {
        grab_y: f32,
        scroll_px: f32,
        px_per_px: f32,
    },
    SpeedKey {
        clip_id: EntityId,
        index: usize,
        grab: Point<Pixels>,
        has_moved: bool,
    },
    SpeedHandle {
        clip_id: EntityId,
        index: usize,
        is_out: bool,
    },
    SpeedMarquee {
        start: Point<Pixels>,
        end: Point<Pixels>,
        kept: BTreeSet<usize>,
    },
    ZoomSlider {
        area: Bounds<Pixels>,
    },
    MonitorPan {
        last: Point<Pixels>,
    },
    MonitorScrub {
        area: Bounds<Pixels>,
    },
    MonitorVolume {
        area: Bounds<Pixels>,
        start_x: f32,
        start_ratio: f32,
    },
    VolumeLine {
        clip_id: EntityId,
        top: f32,
        bottom: f32,
        cursor: Point<Pixels>,
        db: f32,
    },
    ResizeTrack {
        track_id: EntityId,
        grab_y: f32,
        start_height: f32,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct GraphScale {
    pub left: f32,
    pub top: f32,
    pub bottom: f32,
    pub max_speed: f32,
}

impl GraphScale {
    pub fn y_of(&self, speed: f32) -> f32 {
        let safe_speed = if speed.is_finite() { speed } else { 1.0 };
        let safe_max = if self.max_speed.is_finite() {
            self.max_speed.max(0.1)
        } else {
            5.0
        };
        self.bottom - safe_speed / safe_max * (self.bottom - self.top)
    }

    pub fn speed_at(&self, y: f32) -> f32 {
        let safe_max = if self.max_speed.is_finite() {
            self.max_speed.max(0.1)
        } else {
            5.0
        };
        (self.bottom - y) / (self.bottom - self.top).max(1.0) * safe_max
    }
}

#[derive(Debug, Clone)]
pub struct ClipHit {
    pub row: LaneRow,
    pub clip_id: EntityId,
    pub edge: Option<ClipEdge>,
    pub start_us: TimeUs,
    pub end_us: TimeUs,
    pub volume_band: Option<(f32, f32)>,
    pub is_on_volume_line: bool,
}

fn travel(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    f32::from(a.x - b.x).abs().max(f32::from(a.y - b.y).abs())
}

impl StudioWorkspace {
    pub fn rows_origin_y(&self) -> f32 {
        let area = self.areas.timeline.get();
        f32::from(area.top()) + RULER_HEIGHT + self.wave_height() - self.scroll_y
    }

    pub fn wave_height(&self) -> f32 {
        if self.workspace != WorkspaceTab::BeatSync {
            return 0.0;
        }
        let rows = self.lane_rows();
        let used = rows.last().map_or(0.0, LaneRow::bottom) + RULER_HEIGHT + SCROLLBAR_SIZE;
        (f32::from(self.areas.timeline.get().size.height) - used).max(MIN_WAVE_HEIGHT)
    }

    pub fn lane_width(&self) -> f32 {
        f32::from(self.areas.timeline.get().size.width).max(120.0)
    }

    pub fn time_at_x(&self, x: Pixels) -> TimeUs {
        self.view
            .time_at(f32::from(x - self.areas.timeline.get().left()))
    }

    fn frame_time_at(&self, x: Pixels) -> TimeUs {
        snap_to_frame(self.time_at_x(x), self.engine.project().meta.fps)
    }

    pub fn row_at(&self, y: Pixels) -> Option<LaneRow> {
        let y = f32::from(y) - self.rows_origin_y();
        self.lane_rows()
            .into_iter()
            .find(|row| y >= row.top && y < row.bottom() + 1.0)
    }

    pub fn clip_at(&self, position: Point<Pixels>) -> Option<ClipHit> {
        let row = self.row_at(position.y)?;
        let project = self.engine.project();
        let x = f32::from(position.x - self.areas.timeline.get().left());
        let y = f32::from(position.y);
        let top = self.rows_origin_y() + row.top + 1.0;
        let bottom = self.rows_origin_y() + row.bottom() - 1.0;
        let track = project.tracks.get(row.track_index)?;
        let spans = track
            .clips
            .iter()
            .map(|clip| {
                (
                    Some(clip),
                    clip.id.clone(),
                    clip.timeline_start_us,
                    clip.end_us(),
                )
            })
            .chain(
                bgm_track_span(&project)
                    .filter(|_| row.is_bgm)
                    .map(|range| (None, BGM_CLIP_ID.to_string(), range.start_us, range.end_us)),
            );
        let mut best: Option<(f32, ClipHit)> = None;
        for (clip_ref, clip_id, start_us, end_us) in spans {
            let (x0, x1) = (self.view.x_of(start_us), self.view.x_of(end_us));
            let reach = EDGE_PX.min(((x1 - x0) / 3.0).max(0.0));
            if x < x0 - 2.0 || x > x1 + 2.0 {
                continue;
            }
            let edge = if x < x0 + reach {
                Some(ClipEdge::Start)
            } else if x > x1 - reach {
                Some(ClipEdge::End)
            } else {
                None
            };
            let volume_band = clip_ref.and_then(|clip| {
                let has_wave = clip.asset_id.as_ref().is_some_and(|aid| {
                    self.media.waveform(aid).is_some() || self.engine.has_embedded_audio(aid)
                });
                volume_band_for_clip(&project, &row, clip, top, bottom, has_wave)
            });
            let is_on_volume_line = edge.is_none()
                && clip_ref.is_some_and(|clip| {
                    volume_band
                        .is_some_and(|(vt, vb)| (y - volume_y(clip.volume_db, vt, vb)).abs() <= 4.5)
                });
            let distance = (x0 - x).max(x - x1).max(0.0);
            if best.as_ref().is_none_or(|(nearest, _)| distance < *nearest) {
                best = Some((
                    distance,
                    ClipHit {
                        row: row.clone(),
                        clip_id,
                        edge,
                        start_us,
                        end_us,
                        volume_band,
                        is_on_volume_line,
                    },
                ));
            }
        }
        best.map(|(_, hit)| hit)
    }

    pub fn marker_at(&self, position: Point<Pixels>) -> Option<EntityId> {
        let area = self.areas.timeline.get();
        let y = f32::from(position.y - area.top());
        let x = f32::from(position.x - area.left());
        let project = self.engine.project();
        if self.workspace == WorkspaceTab::BeatSync {
            let wave_bottom = RULER_HEIGHT + self.wave_height();
            if (RULER_HEIGHT - 13.0..=RULER_HEIGHT + 16.0).contains(&y)
                && let Some(id) = project
                    .audio_sync
                    .markers
                    .iter()
                    .filter(|marker| self.shows_flag(marker.kind))
                    .map(|marker| ((self.view.x_of(marker.time_us) - x).abs(), marker))
                    .filter(|(distance, _)| *distance <= FLAG_HALF_PX)
                    .min_by(|(a, _), (b, _)| a.total_cmp(b))
                    .map(|(_, marker)| marker.id.clone())
            {
                return Some(id);
            }
            if (RULER_HEIGHT..=wave_bottom).contains(&y) {
                return project
                    .audio_sync
                    .markers
                    .iter()
                    .filter(|marker| {
                        marker.kind == vel_schema::BeatKind::Custom && self.shows_flag(marker.kind)
                    })
                    .map(|marker| ((self.view.x_of(marker.time_us) - x).abs(), marker))
                    .filter(|(distance, _)| *distance <= 5.0)
                    .min_by(|(a, _), (b, _)| a.total_cmp(b))
                    .map(|(_, marker)| marker.id.clone());
            }
            return None;
        }
        if (RULER_HEIGHT - 13.0..=RULER_HEIGHT).contains(&y) {
            return project
                .audio_sync
                .markers
                .iter()
                .filter(|marker| {
                    marker.kind != vel_schema::BeatKind::Custom && self.shows_flag(marker.kind)
                })
                .map(|marker| ((self.view.x_of(marker.time_us) - x).abs(), marker))
                .filter(|(distance, _)| *distance <= FLAG_HALF_PX)
                .min_by(|(a, _), (b, _)| a.total_cmp(b))
                .map(|(_, marker)| marker.id.clone());
        }
        if y >= RULER_HEIGHT
            && let Some(row) = self.row_at(position.y)
            && row.is_bgm
            && self.shows_flag(vel_schema::BeatKind::Custom)
        {
            let py = f32::from(position.y);
            let top = self.rows_origin_y() + row.top + 1.0;
            let row_bottom = self.rows_origin_y() + row.bottom();
            let flag_bottom = (top + 22.0).min(row_bottom);
            let max_dx = if py <= flag_bottom { 9.0 } else { 5.0 };
            return project
                .audio_sync
                .markers
                .iter()
                .filter(|marker| marker.kind == vel_schema::BeatKind::Custom)
                .map(|marker| ((self.view.x_of(marker.time_us) - x).abs(), marker))
                .filter(|(distance, _)| *distance <= max_dx)
                .min_by(|(a, _), (b, _)| a.total_cmp(b))
                .map(|(_, marker)| marker.id.clone());
        }
        None
    }

    pub fn clip_marker_at(&self, position: Point<Pixels>) -> Option<(EntityId, EntityId)> {
        let area = self.areas.timeline.get();
        if f32::from(position.y - area.top()) < RULER_HEIGHT + self.wave_height() {
            return None;
        }
        let row = self.row_at(position.y)?;
        let y = f32::from(position.y);
        let top = self.rows_origin_y() + row.top + 1.0;
        let row_bottom = self.rows_origin_y() + row.bottom();
        if !(top - 3.0..=row_bottom).contains(&y) {
            return None;
        }
        let flag_bottom = (top + 22.0).min(row_bottom);
        let max_dx = if y <= flag_bottom { 9.0 } else { 5.0 };
        let x = f32::from(position.x - area.left());
        let project = self.engine.project();
        let track = project.tracks.get(row.track_index)?;
        track
            .clips
            .iter()
            .flat_map(|clip| {
                clip.markers.iter().map(move |marker| {
                    let at_us = clip.timeline_start_us.saturating_add(marker.local_time_us);
                    (
                        (self.view.x_of(at_us) - x).abs(),
                        clip.id.clone(),
                        marker.id.clone(),
                    )
                })
            })
            .filter(|(distance, _, _)| *distance <= max_dx)
            .min_by(|(a, _, _), (b, _, _)| a.total_cmp(b))
            .map(|(_, clip_id, marker_id)| (clip_id, marker_id))
    }

    pub fn graph_clip_marker_at(&self, position: Point<Pixels>) -> Option<(EntityId, EntityId)> {
        let bounds = self.areas.graph.get();
        let y = f32::from(position.y);
        let top = f32::from(bounds.top());
        let bottom = f32::from(bounds.bottom());
        if !(top..=bottom).contains(&y) {
            return None;
        }
        let max_dx = if y <= top + 22.0 { 9.0 } else { 5.0 };
        let clip = self
            .selected_video_clip()
            .filter(|clip| clip.asset_id.is_some())?;
        let x = f32::from(position.x - bounds.left());
        clip.markers
            .iter()
            .map(|marker| {
                let at_us = clip.timeline_start_us.saturating_add(marker.local_time_us);
                ((self.view.x_of(at_us) - x).abs(), marker.id.clone())
            })
            .filter(|(distance, _)| *distance <= max_dx)
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, marker_id)| (clip.id, marker_id))
    }

    fn snap_tolerance_us(&self) -> TimeUs {
        self.view.span_us(SNAP_PX)
    }

    pub fn snap_skim_us(&self, x: Pixels, modifiers: Modifiers) -> TimeUs {
        let fps = self.engine.project().meta.fps;
        let raw_us = self.time_at_x(x);
        let quantized = snap_to_frame(raw_us, fps);
        if (!self.pointer_snap && !modifiers.shift) || modifiers.alt {
            return quantized;
        }
        let tol_px: f32 = if modifiers.shift { 12.0 } else { 8.0 };
        let mut best: Option<(TimeUs, TimeUs)> = None;
        let mut consider = |target_us: TimeUs, px_radius: f32| {
            let diff = raw_us.abs_diff(target_us);
            if diff <= self.view.span_us(px_radius)
                && best.is_none_or(|(best_diff, _)| diff < best_diff)
            {
                best = Some((diff, target_us));
            }
        };
        consider(self.engine.program_time_us(), tol_px.max(9.0));
        for target_us in self.scrub_snap_targets() {
            consider(target_us, tol_px);
        }
        best.map_or(quantized, |(_, target)| target)
    }

    pub fn scrub_snap_targets(&self) -> Vec<TimeUs> {
        let project = self.engine.committed_project();
        let mut targets = vec![0];
        for clip in project.tracks.iter().flat_map(|track| &track.clips) {
            targets.extend([clip.timeline_start_us, clip.end_us()]);
            for kf in &clip.velocity.keyframes {
                targets.push(clip.timeline_start_us.saturating_add(kf.local_time_us));
            }
            for marker in &clip.markers {
                targets.push(clip.timeline_start_us.saturating_add(marker.local_time_us));
            }
        }
        targets.extend([self.in_us, self.out_us].into_iter().flatten());
        targets.extend(
            project
                .audio_sync
                .markers
                .iter()
                .filter(|marker| self.shows_beat(marker.kind))
                .map(|marker| marker.time_us),
        );
        targets
    }

    pub fn snap_targets(&self, skipped: &[EntityId]) -> Vec<TimeUs> {
        if self.snap == SnapMode::Off {
            return Vec::new();
        }
        let project = self.engine.committed_project();
        let mut targets = vec![0, self.engine.program_time_us()];
        for clip in project.tracks.iter().flat_map(|track| &track.clips) {
            if !skipped.contains(&clip.id) {
                targets.extend([clip.timeline_start_us, clip.end_us()]);
                for marker in &clip.markers {
                    targets.push(clip.timeline_start_us.saturating_add(marker.local_time_us));
                }
            }
        }
        targets.extend([self.in_us, self.out_us].into_iter().flatten());
        if self.snap == SnapMode::Beat {
            targets.extend(
                project
                    .audio_sync
                    .markers
                    .iter()
                    .filter(|marker| self.shows_beat(marker.kind))
                    .map(|marker| marker.time_us),
            );
        }
        targets
    }

    pub fn snapped_scrub(&mut self, raw_us: TimeUs) -> TimeUs {
        let targets = self.scrub_snap_targets();
        if let Some((_, target)) =
            snap_time(&[raw_us], targets.iter().copied(), self.view.span_us(12.0))
        {
            self.snap_line_us = Some(target);
            return target;
        }
        if let Some(locked) = self.snap_line_us
            && targets.contains(&locked)
            && raw_us.abs_diff(locked) <= self.view.span_us(14.0)
        {
            return locked;
        }
        self.snap_line_us = None;
        snap_to_frame(raw_us, self.engine.project().meta.fps)
    }

    fn snapped(&mut self, time_us: TimeUs, skipped: &[EntityId]) -> TimeUs {
        let targets = self.snap_targets(skipped);
        self.snapped_to(time_us, targets)
    }

    fn snapped_to(&mut self, time_us: TimeUs, targets: Vec<TimeUs>) -> TimeUs {
        let hit = snap_time(&[time_us], targets, self.snap_tolerance_us());
        self.snap_line_us = hit.map(|(_, target)| target);
        hit.map_or_else(
            || snap_to_frame(time_us, self.engine.project().meta.fps),
            |(_, target)| target,
        )
    }

    pub fn graph_scale(&self) -> GraphScale {
        let area = self.areas.graph.get();
        let fastest = self
            .engine
            .committed_project()
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| self.is_clip_selected(&clip.id) && clip.velocity.enabled)
            .flat_map(|clip| &clip.velocity.keyframes)
            .fold(5.0f32, |fastest, kf| {
                if kf.speed.is_finite() {
                    fastest.max(kf.speed.clamp(0.0, 100.0).ceil())
                } else {
                    fastest
                }
            });
        GraphScale {
            left: f32::from(area.left()),
            top: f32::from(area.top()) + 14.0,
            bottom: f32::from(area.bottom()) - 10.0,
            max_speed: fastest,
        }
    }

    pub fn begin_gesture(&mut self, gesture: Gesture, window: &mut Window, cx: &mut Context<Self>) {
        self.engine.skim(None);
        self.hover_us = None;
        self.gesture = Some(gesture);
        self.pointer = None;
        self.arm_frame_loop(window, cx);
        cx.notify();
    }

    pub fn scrub_to(&mut self, time_us: TimeUs) {
        let end_us = self.engine.monitored_project().playback_end_us();
        self.engine.seek(
            time_us.min(end_us.max(1)),
            self.engine.state.current_playback_quality(),
        );
    }

    pub fn press_timeline(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let area = self.areas.timeline.get();
        let x = f32::from(position.x);
        let on_playhead_handle = f32::from(position.y - area.top()) < RULER_HEIGHT
            && (f32::from(position.x - area.left())
                - self.view.x_of(self.engine.program_time_us()))
            .abs()
                <= 6.0;
        if !on_playhead_handle && let Some(id) = self.marker_at(position) {
            let project = self.engine.project();
            let is_locked_music = project
                .audio_sync
                .markers
                .iter()
                .find(|m| m.id == id)
                .is_some_and(|m| m.kind == vel_schema::BeatKind::Custom)
                && vel_engine::edit_ops::bgm_track(&project).is_some_and(|track| track.locked);
            if is_locked_music {
                let loc = self.locale();
                self.toast(
                    i18n::pick(loc, "Track locked", "트랙 잠금됨"),
                    i18n::pick(
                        loc,
                        "Unlock A1 to edit music markers",
                        "음악 마커를 편집하려면 A1 트랙 잠금을 해제하세요",
                    ),
                    true,
                );
                cx.notify();
                return;
            }
            self.selected_clip_marker = None;
            if modifiers.shift || modifiers.platform {
                if !self.selected_markers.remove(&id) {
                    self.selected_markers.insert(id);
                }
                cx.notify();
                return;
            }
            self.selected_markers = BTreeSet::from([id.clone()]);
            self.begin_gesture(
                Gesture::Marker {
                    id,
                    grab_x: x,
                    has_moved: false,
                },
                window,
                cx,
            );
            return;
        }
        if f32::from(position.y - area.top()) < RULER_HEIGHT + self.wave_height() {
            self.selected_clip_marker = None;
            if self.is_source_open() {
                self.show_program_monitor(cx);
            }
            self.begin_gesture(Gesture::Scrub, window, cx);
            let time_us = if modifiers.shift {
                let raw = self.time_at_x(position.x);
                self.snapped_scrub(raw)
            } else {
                self.snap_line_us = None;
                self.frame_time_at(position.x)
            };
            self.scrub_to(time_us);
            return;
        }
        match self.tool {
            Tool::Hand => {
                self.begin_gesture(Gesture::Pan { last: position }, window, cx);
                return;
            }
            Tool::Zoom => {
                self.begin_gesture(
                    Gesture::ZoomRange {
                        start_x: x,
                        end_x: x,
                        zooms_out: modifiers.alt,
                    },
                    window,
                    cx,
                );
                return;
            }
            Tool::TrackSelectForward | Tool::TrackSelectBackward => {
                let is_forward = self.tool == Tool::TrackSelectForward;
                let single_track = modifiers.shift;
                if single_track
                    && let Some(row) = self.row_at(position.y)
                    && row.is_locked
                {
                    let loc = self.locale();
                    let detail = if loc == vel_schema::UiLocale::Ko {
                        format!("{} 트랙 잠금을 해제한 뒤 편집하세요", row.tag)
                    } else {
                        format!("Unlock {} to edit it", row.tag)
                    };
                    self.toast(i18n::pick(loc, "Track locked", "트랙 잠금됨"), detail, true);
                    cx.notify();
                    return;
                }
                let (ids, primary, bgm_origin_us) =
                    self.track_select_clips(position, is_forward, single_track);
                let mut shown = ids.clone();
                if bgm_origin_us.is_some() {
                    shown.push(BGM_CLIP_ID.to_string());
                }
                self.select_clips(shown);
                if ids.is_empty() {
                    if let Some(offset_us) = bgm_origin_us
                        && let Some(bgm_track_id) =
                            vel_engine::edit_ops::bgm_track(&self.engine.committed_project())
                                .map(|track| track.id.clone())
                    {
                        self.begin_gesture(
                            Gesture::MoveBgm {
                                grab: position,
                                grab_us: self.time_at_x(position.x),
                                offset_us,
                                origin_track_id: bgm_track_id,
                                has_moved: false,
                            },
                            window,
                            cx,
                        );
                    }
                    cx.notify();
                    return;
                }
                let project = self.engine.committed_project();
                let mut edges: Vec<TimeUs> = ids
                    .iter()
                    .filter_map(|id| project.find_clip(id))
                    .flat_map(|clip| [clip.timeline_start_us, clip.end_us()])
                    .collect();
                if bgm_origin_us.is_some()
                    && let Some(range) = bgm_track_span(&project)
                {
                    edges.extend([range.start_us, range.end_us]);
                }
                let (clicked, origin_track_id) = primary.unwrap_or_else(|| {
                    let first_id = ids[0].clone();
                    let track_id = project
                        .tracks
                        .iter()
                        .find(|t| t.clips.iter().any(|c| c.id == first_id))
                        .map(|t| t.id.clone())
                        .unwrap_or_default();
                    (first_id, track_id)
                });
                self.begin_gesture(
                    Gesture::MoveClips {
                        ids,
                        clicked,
                        grab: position,
                        grab_us: self.time_at_x(position.x),
                        origin_track_id,
                        edges,
                        keeps_selection: true,
                        bgm_origin_us,
                        has_moved: false,
                    },
                    window,
                    cx,
                );
                return;
            }
            _ => {}
        }
        if self.tool != Tool::Razor
            && let Some((clip_id, marker_id)) = self.clip_marker_at(position)
        {
            if let Some(row) = self.row_at(position.y)
                && row.is_locked
            {
                let loc = self.locale();
                let detail = if loc == vel_schema::UiLocale::Ko {
                    format!("{} 트랙 잠금을 해제한 뒤 편집하세요", row.tag)
                } else {
                    format!("Unlock {} to edit it", row.tag)
                };
                self.toast(i18n::pick(loc, "Track locked", "트랙 잠금됨"), detail, true);
                cx.notify();
                return;
            }
            self.selected_markers.clear();
            self.selected_clip_marker = Some((clip_id.clone(), marker_id.clone()));
            self.begin_gesture(
                Gesture::ClipMarker {
                    clip_id,
                    marker_id,
                    grab_x: x,
                    has_moved: false,
                },
                window,
                cx,
            );
            return;
        }
        let Some(hit) = self.clip_at(position) else {
            let extends = modifiers.shift || modifiers.platform;
            if !extends {
                self.select_clips(Vec::new());
            }
            self.begin_gesture(
                Gesture::Marquee {
                    start: position,
                    end: position,
                    kept: self.selected_clips.clone(),
                },
                window,
                cx,
            );
            return;
        };
        if hit.row.is_locked {
            let loc = self.locale();
            let detail = if loc == vel_schema::UiLocale::Ko {
                format!("{} 트랙 잠금을 해제한 뒤 편집하세요", hit.row.tag)
            } else {
                format!("Unlock {} to edit it", hit.row.tag)
            };
            self.toast(i18n::pick(loc, "Track locked", "트랙 잠금됨"), detail, true);
            cx.notify();
            return;
        }
        if click_count >= 2 && self.tool == Tool::Select && hit.clip_id != BGM_CLIP_ID {
            self.open_clip_source(&hit.clip_id, cx);
            return;
        }
        if hit.clip_id == BGM_CLIP_ID {
            if self.tool == Tool::Razor {
                let time_us = self.time_at_x(position.x);
                let at_us = if modifiers.shift {
                    self.snapped_scrub(time_us)
                } else {
                    self.snapped(time_us, &[])
                };
                self.snap_line_us = None;
                self.split_clips(&[hit.clip_id], at_us, cx);
                return;
            }
            self.select_clips(vec![hit.clip_id]);
            if let Some(edge) = hit.edge {
                let area = self.areas.timeline.get();
                let edge_x = match edge {
                    ClipEdge::Start => self.view.x_of(hit.start_us),
                    ClipEdge::End => self.view.x_of(hit.end_us),
                };
                self.begin_gesture(
                    Gesture::TrimBgm {
                        edge,
                        grab_dx: x - f32::from(area.left()) - edge_x,
                        is_ripple: self.tool == Tool::Ripple,
                        has_moved: false,
                    },
                    window,
                    cx,
                );
                return;
            }
            let offset_us = self.engine.committed_project().audio_sync.offset_us;
            self.begin_gesture(
                Gesture::MoveBgm {
                    grab: position,
                    grab_us: self.time_at_x(position.x),
                    offset_us,
                    origin_track_id: hit.row.track_id,
                    has_moved: false,
                },
                window,
                cx,
            );
            return;
        }
        match self.tool {
            Tool::Razor => {
                let time_us = self.time_at_x(position.x);
                let at_us = if modifiers.shift {
                    self.snapped_scrub(time_us)
                } else {
                    self.snapped(time_us, &[])
                };
                self.snap_line_us = None;
                self.split_clips(&[hit.clip_id], at_us, cx);
                return;
            }
            Tool::Slip => {
                self.select_clips(vec![hit.clip_id.clone()]);
                self.begin_gesture(
                    Gesture::Slip {
                        clip_id: hit.clip_id,
                        grab_x: x,
                        has_moved: false,
                    },
                    window,
                    cx,
                );
                return;
            }
            _ => {}
        }
        if self.tool == Tool::Select
            && hit.is_on_volume_line
            && let Some((vt, vb)) = hit.volume_band
        {
            if modifiers.alt {
                let result = self.engine.set_clip_param(
                    &hit.clip_id,
                    ClipParam::VolumeDb,
                    0.0,
                    self.playhead_us(),
                    false,
                );
                self.report("Reset Volume", result);
                cx.notify();
                return;
            }
            let project = self.engine.committed_project();
            let picked = if self.follows_links {
                clip_link_group(&project, &hit.clip_id)
            } else {
                vec![hit.clip_id.clone()]
            };
            self.select_clips(picked);
            let db = db_at_y(f32::from(position.y), vt, vb);
            self.begin_gesture(
                Gesture::VolumeLine {
                    clip_id: hit.clip_id,
                    top: vt,
                    bottom: vb,
                    cursor: position,
                    db,
                },
                window,
                cx,
            );
            return;
        }
        if let Some(edge) = hit.edge {
            let edge_us = match edge {
                ClipEdge::Start => hit.start_us,
                ClipEdge::End => hit.end_us,
            };
            let project = self.engine.committed_project();
            let picked = if self.follows_links && !modifiers.alt {
                clip_link_group(&project, &hit.clip_id)
            } else {
                vec![hit.clip_id.clone()]
            };
            self.select_clips(picked);
            self.begin_gesture(
                Gesture::Trim {
                    clip_id: hit.clip_id,
                    edge,
                    grab_dx: x - f32::from(area.left()) - self.view.x_of(edge_us),
                    is_ripple: self.tool == Tool::Ripple,
                    has_moved: false,
                },
                window,
                cx,
            );
            return;
        }
        let project = self.engine.committed_project();
        let target_group = if self.follows_links && !modifiers.alt {
            clip_link_group(&project, &hit.clip_id)
        } else {
            vec![hit.clip_id.clone()]
        };
        if modifiers.shift || modifiers.platform {
            if self.is_clip_selected(&hit.clip_id) {
                self.selected_clips.retain(|id| !target_group.contains(id));
            } else {
                for id in target_group {
                    if !self.selected_clips.contains(&id) {
                        self.selected_clips.push(id);
                    }
                }
            }
            self.selected_keyframes.clear();
            cx.notify();
            return;
        }
        if modifiers.alt || !self.is_clip_selected(&hit.clip_id) {
            self.select_clips(target_group);
        }
        let mut ids: Vec<EntityId> = self
            .selected_clips
            .iter()
            .filter(|id| project.find_clip(id).is_some())
            .cloned()
            .collect();
        if let Some(pos) = ids.iter().position(|id| *id == hit.clip_id) {
            ids.swap(0, pos);
        }
        let edges = ids
            .iter()
            .filter_map(|id| project.find_clip(id))
            .flat_map(|clip| [clip.timeline_start_us, clip.end_us()])
            .collect();
        self.begin_gesture(
            Gesture::MoveClips {
                ids,
                clicked: hit.clip_id,
                grab: position,
                grab_us: self.time_at_x(position.x),
                origin_track_id: hit.row.track_id,
                edges,
                keeps_selection: false,
                bgm_origin_us: None,
                has_moved: false,
            },
            window,
            cx,
        );
    }

    pub fn track_pointer(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.gesture.is_some() {
            self.pointer = Some(PointerUpdate {
                position,
                modifiers,
                is_fresh: true,
            });
            cx.notify();
        }
    }

    pub fn follow_pointer(&mut self, cx: &mut Context<Self>) {
        let Some(mut pointer) = self.pointer else {
            return;
        };
        let scrolls = matches!(
            self.gesture,
            Some(
                Gesture::Scrub
                    | Gesture::Marquee { .. }
                    | Gesture::MoveClips {
                        has_moved: true,
                        ..
                    }
                    | Gesture::MoveBgm {
                        has_moved: true,
                        ..
                    }
                    | Gesture::Trim {
                        has_moved: true,
                        ..
                    }
                    | Gesture::ClipMarker {
                        has_moved: true,
                        ..
                    }
            )
        );
        if scrolls {
            let area = self.areas.timeline.get();
            let past_right = f32::from(pointer.position.x - area.right()) + AUTO_SCROLL_MARGIN_PX;
            let past_left = f32::from(area.left() - pointer.position.x);
            let step = if past_right > 0.0 {
                past_right.min(60.0) * 0.5
            } else if past_left > 0.0 {
                -past_left.min(60.0) * 0.5
            } else {
                0.0
            };
            if step != 0.0 {
                self.view.scroll_x_px = (self.view.scroll_x_px + step).max(0.0);
                pointer.is_fresh = true;
            }
            if matches!(
                self.gesture,
                Some(
                    Gesture::Marquee { .. }
                        | Gesture::MoveClips {
                            has_moved: true,
                            ..
                        }
                        | Gesture::MoveBgm {
                            has_moved: true,
                            ..
                        }
                )
            ) {
                let rows_top = f32::from(area.top()) + RULER_HEIGHT + self.wave_height();
                let rows_bottom = f32::from(area.bottom()) - SCROLLBAR_SIZE;
                let py = f32::from(pointer.position.y);
                let step_y = if py > rows_bottom - AUTO_SCROLL_MARGIN_PX {
                    (py - (rows_bottom - AUTO_SCROLL_MARGIN_PX)).min(40.0) * 0.45
                } else if py < rows_top + AUTO_SCROLL_MARGIN_PX {
                    -((rows_top + AUTO_SCROLL_MARGIN_PX) - py).min(40.0) * 0.45
                } else {
                    0.0
                };
                if step_y != 0.0 {
                    let before_y = self.scroll_y;
                    self.scroll_rows(step_y);
                    if self.scroll_y != before_y {
                        pointer.is_fresh = true;
                    }
                }
            }
        }
        if pointer.is_fresh {
            self.pointer = Some(PointerUpdate {
                is_fresh: false,
                ..pointer
            });
            self.apply_gesture(pointer.position, pointer.modifiers, true, cx);
        }
    }

    pub fn finish_gesture(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.gesture.is_none() {
            return;
        }
        self.apply_gesture(position, modifiers, false, cx);
        self.pointer = None;
        self.snap_line_us = None;
        match self.gesture.take() {
            Some(Gesture::Split { .. }) => {
                let _ = self.engine.save_layout(&self.layout);
            }
            Some(Gesture::MoveClips {
                clicked,
                keeps_selection: false,
                has_moved: false,
                ..
            }) => {
                let project = self.engine.committed_project();
                let picked = if self.follows_links && !modifiers.alt {
                    clip_link_group(&project, &clicked)
                } else {
                    vec![clicked]
                };
                self.select_clips(picked);
            }
            Some(Gesture::Marker {
                id,
                has_moved: false,
                ..
            }) => self.go_to_marker(&id, cx),
            Some(Gesture::ClipMarker {
                clip_id,
                marker_id,
                has_moved: false,
                ..
            }) => self.go_to_clip_marker(&clip_id, &marker_id, cx),
            Some(Gesture::SpeedMarquee { start, end, .. })
                if travel(start, end) <= CLICK_TRAVEL_PX =>
            {
                let time_us = self.frame_time_at(start.x);
                self.scrub_to(time_us);
            }
            Some(Gesture::ZoomRange {
                start_x,
                end_x,
                zooms_out,
            }) => {
                let left = f32::from(self.areas.timeline.get().left());
                let (from, to) = (start_x.min(end_x) - left, start_x.max(end_x) - left);
                if to - from < CLICK_TRAVEL_PX * 2.0 {
                    let time_us = self.view.time_at(from);
                    self.view
                        .zoom_about(time_us, if zooms_out { 0.5 } else { 2.0 });
                } else {
                    let range = TimeRangeUs::new(self.view.time_at(from), self.view.time_at(to));
                    let width = self.lane_width();
                    self.view.fit(range, width);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub fn cancel_gesture(&mut self, cx: &mut Context<Self>) -> bool {
        if self.gesture.take().is_none() {
            return false;
        }
        self.pointer = None;
        self.snap_line_us = None;
        self.engine.clear_preview();
        cx.notify();
        true
    }

    pub fn edit_velocity(
        &self,
        label: &str,
        clip_id: &EntityId,
        is_preview: bool,
        edit: impl FnOnce(&mut Clip),
    ) -> Result<(), String> {
        let is_locked = self.is_pin_locked;
        self.engine.edit_clip(label, clip_id, is_preview, |clip| {
            let pins: Vec<BeatPin> = if is_locked {
                clip.beat_pins.clone()
            } else {
                Vec::new()
            };
            edit(clip);
            if !pins.is_empty() {
                restore_pins(clip, &pins);
            }
        })
    }

    fn apply_gesture(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        is_preview: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut gesture) = self.gesture.take() else {
            return;
        };
        let x = f32::from(position.x);
        let outcome = self.drive(&mut gesture, position, x, modifiers, is_preview, cx);
        if let Err(err) = outcome
            && !is_preview
        {
            self.toast(
                i18n::pick(self.locale(), "Edit failed", "편집 실패"),
                err,
                true,
            );
        }
        self.gesture = Some(gesture);
    }

    fn drive(
        &mut self,
        gesture: &mut Gesture,
        position: Point<Pixels>,
        x: f32,
        modifiers: Modifiers,
        is_preview: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match gesture {
            Gesture::Split {
                key,
                is_vertical,
                area,
                min_px,
            } => {
                let (at, extent) = if *is_vertical {
                    (position.y - area.top(), area.size.height)
                } else {
                    (position.x - area.left(), area.size.width)
                };
                let (at, extent) = (f32::from(at), f32::from(extent).max(1.0));
                if at.is_finite() && extent.is_finite() {
                    let high = (extent - min_px[1]).max(min_px[0]);
                    self.layout
                        .insert(key.clone(), at.clamp(min_px[0], high) / extent);
                }
            }
            Gesture::Scrub => {
                let time_us = self.time_at_x(position.x);
                let time_us = if modifiers.shift {
                    self.snapped_scrub(time_us)
                } else {
                    self.snap_line_us = None;
                    snap_to_frame(time_us, self.engine.project().meta.fps)
                };
                self.scrub_to(time_us);
            }
            Gesture::Marquee { start, end, kept } => {
                *end = position;
                if travel(*start, *end) > CLICK_TRAVEL_PX {
                    let mut selected = kept.clone();
                    for id in self.clips_in_marquee(*start, *end) {
                        if !selected.contains(&id) {
                            selected.push(id);
                        }
                    }
                    self.select_clips(selected);
                }
            }
            Gesture::MoveClips {
                ids,
                grab,
                grab_us,
                origin_track_id,
                edges,
                keeps_selection,
                bgm_origin_us,
                has_moved,
                ..
            } => {
                *has_moved |= travel(*grab, position) > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                let fps = self.engine.project().meta.fps;
                let mut delta_us = (i128::from(self.time_at_x(position.x)) - i128::from(*grab_us))
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX))
                    as i64;
                let first_us = edges.iter().copied().min().unwrap_or(0);
                let min_delta = -i64::try_from(first_us).unwrap_or(i64::MAX);
                delta_us = delta_us.max(min_delta);
                let moved: Vec<TimeUs> = edges
                    .iter()
                    .map(|edge| edge.saturating_add_signed(delta_us))
                    .collect();
                let targets = self.snap_targets(ids);
                let hit = snap_time(&moved, targets, self.snap_tolerance_us());
                self.snap_line_us = hit.map(|(_, target)| target);
                delta_us = delta_us.saturating_add(match hit {
                    Some((adjust_us, _)) => adjust_us,
                    None => {
                        let start_us = first_us.saturating_add_signed(delta_us);
                        (i128::from(snap_to_frame(start_us, fps)) - i128::from(start_us))
                            .clamp(i128::from(i64::MIN), i128::from(i64::MAX))
                            as i64
                    }
                });
                let lane_shift = if *keeps_selection {
                    0
                } else {
                    self.lane_shift(origin_track_id, position.y)
                };
                let bgm_origin = *bgm_origin_us;
                self.engine.edit_timeline(
                    "Move Clips",
                    self.follows_links && !*keeps_selection,
                    is_preview,
                    |timeline| {
                        timeline.move_clips(ids, delta_us, lane_shift);
                        if let Some(origin_us) = bgm_origin {
                            timeline.move_bgm(origin_us.saturating_add_signed(delta_us));
                        }
                    },
                )?;
            }
            Gesture::MoveBgm {
                grab,
                grab_us,
                offset_us,
                origin_track_id,
                has_moved,
            } => {
                *has_moved |= travel(*grab, position) > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                let delta_us = (i128::from(self.time_at_x(position.x)) - i128::from(*grab_us))
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX))
                    as i64;
                let target_us = self.snapped(offset_us.saturating_add_signed(delta_us), &[]);
                let lane_shift = self.lane_shift(origin_track_id, position.y);
                let moved_id =
                    self.engine
                        .edit_timeline("Move Music", false, is_preview, |timeline| {
                            timeline.move_bgm_with_lane(target_us, lane_shift)
                        })?;
                if !is_preview && let Some(clip_id) = moved_id {
                    self.select_clips(vec![clip_id]);
                }
            }
            Gesture::TrimBgm {
                edge,
                grab_dx,
                is_ripple,
                has_moved,
            } => {
                let area = self.areas.timeline.get();
                let edge_x = x - f32::from(area.left()) - *grab_dx;
                let time_us = self.view.time_at(edge_x);
                let target_us = self.snapped(time_us, &[]);
                let before_us = bgm_track_span(&self.engine.committed_project()).map_or(
                    0,
                    |range| match edge {
                        ClipEdge::Start => range.start_us,
                        ClipEdge::End => range.end_us,
                    },
                );
                *has_moved |= self.view.width_of(target_us.abs_diff(before_us)) > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                self.engine
                    .trim_bgm_edge(*edge, target_us, *is_ripple, is_preview)?;
            }
            Gesture::Trim {
                clip_id,
                edge,
                grab_dx,
                is_ripple,
                has_moved,
            } => {
                let area = self.areas.timeline.get();
                let edge_x = x - f32::from(area.left()) - *grab_dx;
                let time_us = self.view.time_at(edge_x);
                let skipped = std::slice::from_ref(&*clip_id);
                let target_us = self.snapped(time_us, skipped);
                let before_us = self.engine.committed_project().find_clip(clip_id).map_or(
                    0,
                    |clip| match edge {
                        ClipEdge::Start => clip.timeline_start_us,
                        ClipEdge::End => clip.end_us(),
                    },
                );
                *has_moved |= self.view.width_of(target_us.abs_diff(before_us)) > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                let label = if *is_ripple {
                    "Ripple Trim"
                } else {
                    "Trim Clip"
                };
                self.engine
                    .edit_timeline(label, self.follows_links, is_preview, |timeline| {
                        if *is_ripple {
                            timeline.ripple_trim(clip_id, *edge, target_us);
                        } else {
                            timeline.trim(clip_id, *edge, target_us);
                        }
                    })?;
            }
            Gesture::Slip {
                clip_id,
                grab_x,
                has_moved,
            } => {
                *has_moved |= (x - *grab_x).abs() > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                let fps = self.engine.project().meta.fps;
                let span_us =
                    i64::try_from(snap_to_frame(self.view.span_us((x - *grab_x).abs()), fps))
                        .unwrap_or(i64::MAX);
                let delta_us = if x > *grab_x {
                    span_us.saturating_neg()
                } else {
                    span_us
                };
                self.engine.edit_timeline(
                    "Slip Clip",
                    self.follows_links,
                    is_preview,
                    |timeline| timeline.slip(clip_id, delta_us),
                )?;
            }
            Gesture::Pan { last } => {
                let delta = *last - position;
                *last = position;
                self.view.scroll_x_px = (self.view.scroll_x_px + f32::from(delta.x)).max(0.0);
                self.scroll_rows(f32::from(delta.y));
            }
            Gesture::ZoomRange { end_x, .. } => *end_x = x,
            Gesture::Marker {
                id,
                grab_x,
                has_moved,
            } => {
                *has_moved |= (x - *grab_x).abs() > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                let raw_us = self.time_at_x(position.x);
                let time_us = if modifiers.alt || self.snap == SnapMode::Off {
                    raw_us
                } else {
                    snap_to_frame(raw_us, self.engine.project().meta.fps)
                };
                self.engine.edit_beats("Move Marker", is_preview, |beats| {
                    if let Some(marker) = beats.markers.iter_mut().find(|m| m.id == *id) {
                        marker.time_us = time_us;
                    }
                    beats.markers.sort_by_key(|marker| marker.time_us);
                })?;
            }
            Gesture::ClipMarker {
                clip_id,
                marker_id,
                grab_x,
                has_moved,
            } => {
                *has_moved |= (x - *grab_x).abs() > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                let raw_us = self.time_at_x(position.x);
                let time_us = if modifiers.alt || self.snap == SnapMode::Off {
                    self.snap_line_us = None;
                    raw_us
                } else if modifiers.shift {
                    self.snapped_scrub(raw_us)
                } else {
                    self.snap_line_us = None;
                    snap_to_frame(raw_us, self.engine.project().meta.fps)
                };
                self.engine
                    .edit_clip("Move Clip Marker", clip_id, is_preview, |clip| {
                        let local_us = time_us
                            .saturating_sub(clip.timeline_start_us)
                            .min(clip.duration_us);
                        if let Some(marker) = clip.markers.iter_mut().find(|m| m.id == *marker_id) {
                            marker.local_time_us = local_us;
                        }
                        clip.markers.sort_by_key(|marker| marker.local_time_us);
                    })?;
            }
            Gesture::ScrollX {
                grab_x,
                scroll_px,
                px_per_px,
            } => {
                self.view.scroll_x_px = (*scroll_px + (x - *grab_x) * *px_per_px).max(0.0);
            }
            Gesture::ScrollY {
                grab_y,
                scroll_px,
                px_per_px,
            } => {
                let moved = (f32::from(position.y) - *grab_y) * *px_per_px;
                self.scroll_y = 0.0;
                self.scroll_rows(*scroll_px + moved);
            }
            Gesture::SpeedKey {
                clip_id,
                index,
                grab,
                has_moved,
            } => {
                *has_moved |= travel(*grab, position) > CLICK_TRAVEL_PX;
                if !*has_moved {
                    return Ok(());
                }
                self.drag_keyframe(clip_id, *index, *grab, position, modifiers, is_preview)?;
            }
            Gesture::SpeedHandle {
                clip_id,
                index,
                is_out,
            } => self.drag_handle(clip_id, *index, *is_out, position, modifiers, is_preview)?,
            Gesture::SpeedMarquee { start, end, kept } => {
                *end = position;
                if travel(*start, *end) > CLICK_TRAVEL_PX {
                    let mut selected = kept.clone();
                    selected.extend(self.keyframes_in_marquee(*start, *end));
                    self.selected_keyframes = selected;
                }
            }
            Gesture::ZoomSlider { area } => {
                let width = f32::from(area.size.width).max(1.0);
                let ratio = (f32::from(position.x - area.left()) / width).clamp(0.0, 1.0);
                self.set_zoom_ratio(ratio);
            }
            Gesture::MonitorScrub { area } => {
                let width = f32::from(area.size.width).max(1.0);
                let ratio = (f32::from(position.x - area.left()) / width).clamp(0.0, 1.0);
                let project = self.engine.monitored_project();
                let end_us = project.playback_end_us() as f64;
                let time_us = (f64::from(ratio) * end_us) as TimeUs;
                self.scrub_to(snap_to_frame(time_us, project.meta.fps));
            }
            Gesture::MonitorVolume {
                area,
                start_x,
                start_ratio,
            } => {
                let width = f32::from(area.size.width).max(1.0);
                let fine = modifiers.shift || modifiers.alt;
                let raw_ratio = if fine {
                    *start_ratio + ((f32::from(position.x) - *start_x) / width) * 0.2
                } else {
                    (f32::from(position.x - area.left()) / width).clamp(0.0, 1.0)
                };
                let ratio = crate::panels::monitor::apply_volume_detent(raw_ratio, fine);
                let gain = crate::panels::monitor::master_ratio_to_volume(ratio);
                self.engine.set_master_audio(gain, false);
            }
            Gesture::MonitorPan { last } => {
                let delta = position - *last;
                *last = position;
                let next = [
                    self.monitor_pan[0] + f32::from(delta.x),
                    self.monitor_pan[1] + f32::from(delta.y),
                ];
                let project = self.engine.monitored_project();
                let scale = self
                    .engine
                    .state
                    .viewport_bounds
                    .lock()
                    .map(|b| b.device_pixel_ratio as f32)
                    .unwrap_or(1.0);
                self.monitor_pan = crate::panels::monitor::clamp_pan(
                    self.areas.stage.get(),
                    (project.meta.width, project.meta.height),
                    self.monitor_zoom,
                    next,
                    scale,
                );
            }
            Gesture::VolumeLine {
                clip_id,
                top,
                bottom,
                cursor,
                db,
            } => {
                *cursor = position;
                *db = db_at_y(f32::from(position.y), *top, *bottom);
                self.engine.set_clip_param(
                    clip_id,
                    ClipParam::VolumeDb,
                    *db,
                    self.playhead_us(),
                    is_preview,
                )?;
            }
            Gesture::ResizeTrack {
                track_id,
                grab_y,
                start_height,
            } => {
                let next = (*start_height + (f32::from(position.y) - *grab_y)).clamp(20.0, 180.0);
                self.set_track_height(track_id.clone(), next);
                self.scroll_rows(0.0);
            }
        }
        cx.notify();
        Ok(())
    }

    pub fn scroll_rows(&mut self, delta: f32) {
        if !delta.is_finite() {
            return;
        }
        let rows = self.lane_rows();
        let content = rows.last().map_or(0.0, LaneRow::bottom);
        let visible = f32::from(self.areas.timeline.get().size.height)
            - RULER_HEIGHT
            - self.wave_height()
            - SCROLLBAR_SIZE;
        let current = if self.scroll_y.is_finite() {
            self.scroll_y
        } else {
            0.0
        };
        self.scroll_y = (current + delta).clamp(0.0, (content - visible).max(0.0));
    }

    fn track_select_clips(
        &self,
        position: Point<Pixels>,
        is_forward: bool,
        single_track: bool,
    ) -> (Vec<EntityId>, Option<(EntityId, EntityId)>, Option<TimeUs>) {
        let project = self.engine.committed_project();
        let clicked_row = self.row_at(position.y);
        let target_track_id = single_track
            .then(|| clicked_row.as_ref().map(|row| row.track_id.clone()))
            .flatten();
        if single_track && target_track_id.is_none() {
            return (Vec::new(), None, None);
        }
        let hit = self.clip_at(position).filter(|h| !h.row.is_locked);
        let pivot_us = match &hit {
            Some(h) if is_forward => h.start_us,
            Some(h) => h.end_us,
            None => self.time_at_x(position.x),
        };
        let mut ids: Vec<EntityId> = Vec::new();
        let push_unique = |ids: &mut Vec<EntityId>, id: EntityId| {
            if !ids.contains(&id) {
                ids.push(id);
            }
        };
        let mut primary: Option<(EntityId, EntityId)> = None;
        if let Some(h) = &hit
            && h.clip_id != BGM_CLIP_ID
            && target_track_id
                .as_ref()
                .is_none_or(|tid| *tid == h.row.track_id)
        {
            push_unique(&mut ids, h.clip_id.clone());
            primary = Some((h.clip_id.clone(), h.row.track_id.clone()));
        }
        const TOLERANCE_US: TimeUs = 1_000;
        for track in &project.tracks {
            if track.locked {
                continue;
            }
            if let Some(tid) = &target_track_id
                && track.id != *tid
            {
                continue;
            }
            for clip in &track.clips {
                let matches = if is_forward {
                    clip.timeline_start_us.saturating_add(TOLERANCE_US) >= pivot_us
                } else {
                    clip.end_us() <= pivot_us.saturating_add(TOLERANCE_US)
                };
                if matches {
                    push_unique(&mut ids, clip.id.clone());
                    if primary.is_none() {
                        primary = Some((clip.id.clone(), track.id.clone()));
                    }
                }
            }
        }
        if self.follows_links && !single_track {
            let locked_ids: BTreeSet<&EntityId> = project
                .tracks
                .iter()
                .filter(|t| t.locked)
                .flat_map(|t| t.clips.iter().map(|c| &c.id))
                .collect();
            let base = ids.clone();
            for id in base {
                for peer in clip_link_group(&project, &id) {
                    if !locked_ids.contains(&peer) {
                        push_unique(&mut ids, peer);
                    }
                }
            }
        }
        let bgm_origin_us = bgm_track_span(&project).and_then(|span| {
            let bgm_track = vel_engine::edit_ops::bgm_track(&project)?;
            if bgm_track.locked {
                return None;
            }
            if let Some(tid) = &target_track_id
                && bgm_track.id != *tid
            {
                return None;
            }
            let is_direct_hit = hit.as_ref().is_some_and(|h| h.clip_id == BGM_CLIP_ID);
            let matches = is_direct_hit
                || if is_forward {
                    span.start_us.saturating_add(TOLERANCE_US) >= pivot_us
                } else {
                    span.end_us <= pivot_us.saturating_add(TOLERANCE_US)
                };
            matches.then_some(project.audio_sync.offset_us)
        });
        (ids, primary, bgm_origin_us)
    }

    fn lane_shift(&self, origin_track_id: &EntityId, y: Pixels) -> i32 {
        let project = self.engine.committed_project();
        let Some(origin_track) = project.tracks.iter().position(|t| t.id == *origin_track_id)
        else {
            return 0;
        };
        let kind = project.tracks[origin_track].kind;
        let rows =
            crate::state::lane_rows_with_heights(&project, self.workspace, &self.track_heights);
        let kind_rows: Vec<LaneRow> = rows.into_iter().filter(|row| row.kind == kind).collect();
        let (Some(first), Some(last)) = (kind_rows.first(), kind_rows.last()) else {
            return 0;
        };
        let rel_y = f32::from(y) - self.rows_origin_y();
        let row = if rel_y < first.top {
            first
        } else if rel_y >= last.bottom() {
            last
        } else {
            kind_rows
                .iter()
                .find(|row| rel_y >= row.top && rel_y < row.bottom() + 1.0)
                .unwrap_or_else(|| {
                    kind_rows
                        .iter()
                        .min_by(|a, b| {
                            let da = (rel_y - (a.top + a.height * 0.5)).abs();
                            let db = (rel_y - (b.top + b.height * 0.5)).abs();
                            da.total_cmp(&db)
                        })
                        .unwrap_or(first)
                })
        };
        if row.track_index >= project.tracks.len() {
            return 0;
        }
        let lane = |index: usize| {
            project.tracks[..index]
                .iter()
                .filter(|track| track.kind == kind)
                .count() as i32
        };
        lane(row.track_index) - lane(origin_track)
    }

    fn clips_in_marquee(&self, start: Point<Pixels>, end: Point<Pixels>) -> Vec<EntityId> {
        let project = self.engine.project();
        let (from_us, to_us) = (
            self.time_at_x(start.x.min(end.x)),
            self.time_at_x(start.x.max(end.x)),
        );
        let origin = self.rows_origin_y();
        let (y0, y1) = (
            f32::from(start.y.min(end.y)) - origin,
            f32::from(start.y.max(end.y)) - origin,
        );
        self.lane_rows()
            .iter()
            .filter(|row| !row.is_locked && row.top < y1 && row.bottom() > y0)
            .filter_map(|row| project.tracks.get(row.track_index))
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.timeline_start_us < to_us && clip.end_us() > from_us)
            .map(|clip| clip.id.clone())
            .collect()
    }

    fn keyframes_in_marquee(&self, start: Point<Pixels>, end: Point<Pixels>) -> Vec<usize> {
        let Some(clip) = self
            .selected_video_clip()
            .filter(|clip| clip.asset_id.is_some())
        else {
            return Vec::new();
        };
        let scale = self.graph_scale();
        let (x0, x1) = (f32::from(start.x.min(end.x)), f32::from(start.x.max(end.x)));
        let (y0, y1) = (f32::from(start.y.min(end.y)), f32::from(start.y.max(end.y)));
        clip.velocity
            .keyframes
            .iter()
            .enumerate()
            .filter_map(|(index, kf)| {
                let x = scale.left
                    + self
                        .view
                        .x_of(clip.timeline_start_us.saturating_add(kf.local_time_us));
                let y = scale.y_of(kf.speed);
                ((x0..=x1).contains(&x) && (y0..=y1).contains(&y)).then_some(index)
            })
            .collect()
    }

    fn drag_keyframe(
        &mut self,
        clip_id: &EntityId,
        index: usize,
        grab: Point<Pixels>,
        position: Point<Pixels>,
        modifiers: Modifiers,
        is_preview: bool,
    ) -> Result<(), String> {
        let project = self.engine.committed_project();
        let Some(clip) = project.find_clip(clip_id) else {
            return Ok(());
        };
        let Some(kf) = clip.velocity.keyframes.get(index) else {
            return Ok(());
        };
        let scale = self.graph_scale();
        let mut moved = position - grab;
        if modifiers.shift {
            if moved.x.abs() > moved.y.abs() {
                moved.y = gpui_kit::px(0.0);
            } else {
                moved.x = gpui_kit::px(0.0);
            }
        }
        let origin_us = clip.timeline_start_us.saturating_add(kf.local_time_us);
        let span_us =
            i64::try_from(self.view.span_us(f32::from(moved.x).abs())).unwrap_or(i64::MAX);
        let dragged_us = origin_us.saturating_add_signed(if f32::from(moved.x) < 0.0 {
            span_us.saturating_neg()
        } else {
            span_us
        });
        let at_us = if f32::from(moved.x) == 0.0 {
            origin_us
        } else {
            self.snapped(dragged_us, &[])
        };
        let base_speed = if kf.speed.is_finite() { kf.speed } else { 1.0 };
        let speed = scale.speed_at(scale.y_of(base_speed) + f32::from(moved.y));
        let speed = (speed * 100.0).round() / 100.0;
        let speed_delta = speed - base_speed;
        let local_us = at_us.saturating_sub(clip.timeline_start_us);
        let others: Vec<usize> = self
            .selected_keyframes
            .iter()
            .copied()
            .filter(|other| *other != index)
            .collect();
        self.edit_velocity("Move Keyframe", clip_id, is_preview, |clip| {
            let duration_us = clip.duration_us;
            move_keyframe(&mut clip.velocity, duration_us, index, local_us, speed);
            for other in others {
                if let Some(kf) = clip.velocity.keyframes.get(other).cloned() {
                    move_keyframe(
                        &mut clip.velocity,
                        duration_us,
                        other,
                        kf.local_time_us,
                        kf.speed + speed_delta,
                    );
                }
            }
        })
    }

    fn drag_handle(
        &mut self,
        clip_id: &EntityId,
        index: usize,
        is_out: bool,
        position: Point<Pixels>,
        modifiers: Modifiers,
        is_preview: bool,
    ) -> Result<(), String> {
        let project = self.engine.committed_project();
        let Some(clip) = project.find_clip(clip_id) else {
            return Ok(());
        };
        let keyframes = &clip.velocity.keyframes;
        let neighbour = if is_out {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        let (Some(kf), Some(other)) = (
            keyframes.get(index),
            neighbour.and_then(|neighbour| keyframes.get(neighbour)),
        ) else {
            return Ok(());
        };
        let scale = self.graph_scale();
        let kf_x = scale.left
            + self
                .view
                .x_of(clip.timeline_start_us.saturating_add(kf.local_time_us));
        let width = self
            .view
            .width_of(kf.local_time_us.abs_diff(other.local_time_us))
            .max(1.0);
        let reach = if is_out {
            f32::from(position.x) - kf_x
        } else {
            kf_x - f32::from(position.x)
        };
        let raw_inf = reach / width;
        let influence = if raw_inf.is_finite() {
            raw_inf.clamp(0.0, 1.0)
        } else {
            0.33
        };
        let raw_rise = if modifiers.shift {
            0.0
        } else {
            scale.speed_at(f32::from(position.y)) - kf.speed
        };
        let rise = if raw_rise.is_finite() {
            raw_rise.clamp(-20.0, 20.0)
        } else {
            0.0
        };
        self.edit_velocity("Adjust Tangent", clip_id, is_preview, |clip| {
            if let Some(kf) = clip.velocity.keyframes.get_mut(index) {
                let handle = [influence, rise];
                if is_out {
                    kf.handle_out = handle;
                } else {
                    kf.handle_in = handle;
                }
                if modifiers.alt {
                    let mirrored = [influence, -rise];
                    if is_out {
                        kf.handle_in = mirrored;
                    } else {
                        kf.handle_out = mirrored;
                    }
                }
            }
        })
    }

    pub fn place_drop(
        &self,
        label: SharedString,
        duration_us: TimeUs,
        position: Point<Pixels>,
        accepts: impl Fn(&LaneRow) -> bool,
    ) -> DropHint {
        let project = self.engine.project();
        let fps: Rational = project.meta.fps;
        let raw_us = snap_to_frame(self.time_at_x(position.x), fps);
        let targets = self.snap_targets(&[]);
        let start_us = snap_time(&[raw_us], targets, self.snap_tolerance_us())
            .map_or(raw_us, |(_, target)| target);
        let end_us = start_us.saturating_add(duration_us);
        let track_has_overlap = |track_index: usize| -> bool {
            let Some(track) = project.tracks.get(track_index) else {
                return false;
            };
            if track.clips.iter().any(|clip| {
                clip.end_us() > start_us.saturating_add(1_000)
                    && clip.timeline_start_us.saturating_add(1_000) < end_us
            }) {
                return true;
            }
            let bgm_idx = project
                .tracks
                .iter()
                .position(|t| t.kind == vel_schema::TrackKind::Audio);
            if Some(track_index) == bgm_idx
                && let Some(range) = bgm_track_span(&project)
                && range.end_us > start_us.saturating_add(1_000)
                && range.start_us.saturating_add(1_000) < end_us
            {
                return true;
            }
            false
        };
        let hovered = self
            .row_at(position.y)
            .filter(|row| !row.is_locked && accepts(row));
        let track_id = hovered.map(|row| {
            if !track_has_overlap(row.track_index) {
                return row.track_id;
            }
            let track_count = project.tracks.len();
            let mut candidates = Vec::with_capacity(track_count);
            if row.kind == vel_schema::TrackKind::Video {
                candidates.extend((0..row.track_index).rev());
                candidates.extend((row.track_index + 1)..track_count);
            } else {
                candidates.extend((row.track_index + 1)..track_count);
                candidates.extend((0..row.track_index).rev());
            }
            candidates
                .into_iter()
                .find(|&idx| {
                    let t = &project.tracks[idx];
                    t.kind == row.kind && !t.locked && !track_has_overlap(idx)
                })
                .map_or(row.track_id, |idx| project.tracks[idx].id.clone())
        });
        DropHint {
            label,
            track_id,
            range: TimeRangeUs::new(start_us, end_us),
        }
    }

    pub fn cut_at(&self, position: Point<Pixels>) -> Option<EntityId> {
        let row = self.row_at(position.y)?;
        if row.kind != vel_schema::TrackKind::Video || row.is_locked {
            return None;
        }
        let project = self.engine.project();
        let track = project.tracks.get(row.track_index)?;
        let x = f32::from(position.x - self.areas.timeline.get().left());
        track
            .clips
            .iter()
            .map(|clip| (clip, (self.view.x_of(clip.timeline_start_us) - x).abs()))
            .filter(|(clip, distance)| {
                *distance < 24.0
                    || (x >= self.view.x_of(clip.timeline_start_us)
                        && x <= self.view.x_of(clip.end_us()))
            })
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(clip, _)| clip.id.clone())
    }

    pub fn drop_transition(
        &mut self,
        kind: TransitionKind,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.drop_hint = None;
        match self.cut_at(position) {
            Some(clip_id) => self.apply_transition(&clip_id, kind, cx),
            None => {
                let loc = self.locale();
                self.toast(
                    kind.label(),
                    i18n::pick(
                        loc,
                        "Drop it on a cut between two clips",
                        "두 클립 사이의 컷 경계에 놓으세요",
                    ),
                    true,
                );
            }
        }
        cx.notify();
    }
}

pub fn bgm_span(project: &ProjectSchema) -> Option<TimeRangeUs> {
    let sync = &project.audio_sync;
    let asset = project.assets.get(sync.bgm_asset_id.as_ref()?)?;
    Some(TimeRangeUs::new(
        sync.offset_us,
        sync.offset_us
            .saturating_add(sync.active_bgm_duration_us(asset.duration_us)),
    ))
}

pub fn bgm_track_span(project: &ProjectSchema) -> Option<TimeRangeUs> {
    if project.audio_sync.uses_track_clips {
        return None;
    }
    bgm_span(project)
}
