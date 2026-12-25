use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::{AppContext as _, Context, PathPromptOptions, SharedString, Window};
use vel_engine::edit_ops::{
    ClipEdge, Timeline, bgm_track, clip_is_linked_or_grouped, clip_link_group, linked_audio_id,
    primary_video_track, snap_to_frame,
};
use vel_engine::editing::audio_target_id;
use vel_engine::velocity_ops::{
    BlurProfile, FragmovieRecipe, KeyframeEasing, VelocityPreset, ease_keyframes, ensure_keyframes,
    insert_keyframe, remove_keyframes, source_us_at,
};
use vel_schema::{
    AiRoughCutSpec, BeatKind, BeatMarker, BeatPin, Clip, ClipParam, ClipRole, EntityId,
    ExportCodec, ExportRequest, GameProfile, LutConfig, MediaKind, OutputAspect, PlaybackQuality,
    PlaybackState, ProjectOp, ProjectSettingsPatch, TimeRangeUs, TimeUs, Track, TrackKind,
    TransitionKind, UiLocale, VelocityStyleTemplate, new_entity_id,
};

use crate::format::beat_label;
use crate::i18n::{self, StrKey};
use crate::state::{
    BGM_CLIP_ID, BrowserTab, ExportRun, IngestHudState, Modal, PanelId, SnapMode, StudioWorkspace,
    WorkspaceTab, file_stem,
};
use crate::time_view::{MAX_PX_PER_SEC, MIN_PX_PER_SEC};

const PIN_REACH_US: TimeUs = 120_000;

#[derive(Debug, Clone, PartialEq)]
pub enum ImportTarget {
    Bin,
    Sequence,
    Track(Option<EntityId>, TimeUs),
    KillClip,
    FootageClip,
    BgmMusic,
}

impl StudioWorkspace {
    pub fn play_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_playing() {
            let project = self.engine.monitored_project();
            let end_us = project.playback_end_us();
            if end_us == 0 {
                return;
            }
            let range = self.marked_range().filter(|_| self.is_looping);
            let (from_us, to_us) = range.map_or((0, end_us), |r| (r.start_us, r.end_us));
            let active_skim = (!self.is_source_open())
                .then(|| self.engine.current_skim_us())
                .flatten();
            let time_us = active_skim.unwrap_or_else(|| self.engine.current_time_us());
            if time_us.saturating_add(project.meta.fps.frame_duration_us()) >= to_us
                || time_us < from_us
            {
                self.engine.skim(None);
                self.scrub_to(from_us);
            }
            self.engine.set_playback_rate(self.play_rate);
            if self.is_source_open() {
                self.engine.skim(None);
            }
        }
        self.engine.toggle_play_pause();
        self.hover_skim_clip = None;
        self.arm_frame_loop(window, cx);
        cx.notify();
    }

    pub fn shuttle(&mut self, direction: f32, window: &mut Window, cx: &mut Context<Self>) {
        let rate = self.engine.current_playback_rate();
        let next = if self.is_playing() && rate * direction > 0.0 {
            (rate * 2.0).clamp(-4.0, 4.0)
        } else {
            direction
        };
        if self.is_source_open() {
            self.engine.skim(None);
        }
        self.hover_skim_clip = None;
        self.engine.set_playback_rate(next);
        self.engine.set_playback_state(PlaybackState::Playing);
        self.arm_frame_loop(window, cx);
        cx.notify();
    }

    pub fn stop_playback(&mut self, cx: &mut Context<Self>) {
        self.engine.set_playback_state(PlaybackState::Stopped);
        self.engine.set_playback_rate(1.0);
        cx.notify();
    }

    pub fn step(&mut self, frames: i64, cx: &mut Context<Self>) {
        self.engine.skim(None);
        self.engine.set_playback_state(PlaybackState::Stopped);
        self.engine.step_frames(frames);
        self.reveal_playhead();
        cx.notify();
    }

    pub fn go_to(&mut self, time_us: TimeUs, cx: &mut Context<Self>) {
        self.engine.skim(None);
        self.scrub_to(time_us);
        self.reveal_playhead();
        cx.notify();
    }

    fn reveal_playhead(&mut self) {
        if !self.is_source_open() {
            let width = self.lane_width();
            self.view.reveal(self.engine.current_time_us(), width);
        }
    }

    pub fn go_to_start(&mut self, cx: &mut Context<Self>) {
        let time_us = self.engine.current_time_us();
        let target = self.in_us.filter(|in_us| time_us > *in_us).unwrap_or(0);
        self.go_to(target, cx);
    }

    pub fn go_to_end(&mut self, cx: &mut Context<Self>) {
        let end_us = self.engine.monitored_project().playback_end_us();
        self.go_to(end_us, cx);
    }

    pub fn jump_edit(&mut self, is_forward: bool, cx: &mut Context<Self>) {
        self.engine.jump_edit_point(is_forward);
        self.reveal_playhead();
        cx.notify();
    }

    pub fn mark_in(&mut self, cx: &mut Context<Self>) {
        let time_us = self.monitor_us();
        self.in_us = Some(time_us);
        self.out_us.take_if(|out_us| *out_us <= time_us);
        self.sync_loop_range();
        cx.notify();
    }

    pub fn mark_out(&mut self, cx: &mut Context<Self>) {
        let time_us = self.monitor_us();
        self.out_us = Some(time_us);
        self.in_us.take_if(|in_us| *in_us >= time_us);
        self.sync_loop_range();
        cx.notify();
    }

    pub fn clear_in_out(&mut self, cx: &mut Context<Self>) {
        self.in_us = None;
        self.out_us = None;
        self.sync_loop_range();
        cx.notify();
    }

    pub fn toggle_loop(&mut self, cx: &mut Context<Self>) {
        self.is_looping = !self.is_looping;
        self.sync_loop_range();
        cx.notify();
    }

    pub fn toggle_master_mute(&mut self, cx: &mut Context<Self>) {
        let master = self.engine.get_master_audio();
        self.engine.set_master_audio(master.volume, !master.muted);
        cx.notify();
    }

    pub fn set_play_rate(&mut self, rate: f32, cx: &mut Context<Self>) {
        self.play_rate = rate;
        if self.is_playing() {
            self.engine.set_playback_rate(rate);
        }
        cx.notify();
    }

    pub fn set_preview_quality(&mut self, quality: PlaybackQuality, cx: &mut Context<Self>) {
        self.engine.set_preview_quality(quality);
        cx.notify();
    }

    pub fn toggle_snap(&mut self, cx: &mut Context<Self>) {
        let next = if self.snap == SnapMode::Off {
            self.snap_when_on
        } else {
            SnapMode::Off
        };
        self.set_snap(next, cx);
    }

    pub fn set_snap(&mut self, snap: SnapMode, cx: &mut Context<Self>) {
        if snap != SnapMode::Off {
            self.snap_when_on = snap;
        }
        self.snap = snap;
        cx.notify();
    }

    pub fn toggle_skimming(&mut self, cx: &mut Context<Self>) {
        self.is_skimming = !self.is_skimming;
        self.hover_us = None;
        self.hover_skim_clip = None;
        self.engine.skim(None);
        self.engine.skim_asset(None, None);
        let loc = self.locale();
        self.toast(
            i18n::t(loc, StrKey::Skimming),
            if self.is_skimming {
                i18n::pick(loc, "On", "켜짐")
            } else {
                i18n::pick(loc, "Off", "꺼짐")
            },
            false,
        );
        cx.notify();
    }

    fn clips_under(&self, time_us: TimeUs, kind_filter: impl Fn(&Track) -> bool) -> Vec<EntityId> {
        self.engine
            .committed_project()
            .tracks
            .iter()
            .filter(|track| !track.locked && kind_filter(track))
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.timeline_start_us < time_us && time_us < clip.end_us())
            .map(|clip| clip.id.clone())
            .collect()
    }

    fn bgm_is_under(&self, time_us: TimeUs) -> bool {
        let project = self.engine.committed_project();
        if bgm_track(&project).is_none_or(|track| track.locked) {
            return false;
        }
        crate::gestures::bgm_track_span(&project)
            .is_some_and(|range| range.start_us < time_us && time_us < range.end_us)
    }

    fn split_targets(&self, time_us: TimeUs) -> Vec<EntityId> {
        let under = self.clips_under(time_us, |_| true);
        let bgm_hit = self.bgm_is_under(time_us);
        let mut selected: Vec<EntityId> = under
            .iter()
            .filter(|id| self.is_clip_selected(id))
            .cloned()
            .collect();
        if bgm_hit && self.is_clip_selected(BGM_CLIP_ID) {
            selected.push(BGM_CLIP_ID.to_string());
        }
        if !selected.is_empty() {
            return selected;
        }
        let primary =
            primary_video_track(&self.engine.committed_project()).map(|track| track.id.clone());
        let on_primary = self.clips_under(time_us, |track| Some(&track.id) == primary.as_ref());
        if !on_primary.is_empty() {
            return on_primary;
        }
        if !under.is_empty() {
            return under;
        }
        if bgm_hit {
            vec![BGM_CLIP_ID.to_string()]
        } else {
            Vec::new()
        }
    }

    pub fn split_clips(&mut self, ids: &[EntityId], at_us: TimeUs, cx: &mut Context<Self>) {
        let mut regular = Vec::new();
        let mut splits_bgm = false;
        for id in ids {
            if id == BGM_CLIP_ID {
                splits_bgm = true;
            } else {
                regular.push(id.clone());
            }
        }
        let mut right_ids = Vec::new();
        if !regular.is_empty() {
            let result =
                self.engine
                    .edit_timeline("Split Clip", self.follows_links, false, |timeline| {
                        regular
                            .iter()
                            .filter_map(|id| timeline.split(id, at_us))
                            .collect::<Vec<_>>()
                    });
            if let Some(ids) = self.report("Split", result) {
                right_ids.extend(ids);
            }
        }
        if splits_bgm {
            let result = self.engine.split_bgm_at(at_us, false);
            if let Some(id) = self.report("Split", result) {
                right_ids.push(id);
            }
        }
        if !right_ids.is_empty() {
            self.select_clips(right_ids);
        }
        cx.notify();
    }

    pub fn split_at_playhead(&mut self, cx: &mut Context<Self>) {
        let time_us = snap_to_frame(self.playhead_us(), self.engine.project().meta.fps);
        let targets = self.split_targets(time_us);
        if targets.is_empty() {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Split", "분할"),
                i18n::pick(
                    loc,
                    "Move the playhead over an unlocked clip",
                    "잠기지 않은 클립 위로 플레이헤드를 이동하세요",
                ),
                true,
            );
            cx.notify();
            return;
        }
        self.split_clips(&targets, time_us, cx);
    }

    pub fn split_and_lift(&mut self, cx: &mut Context<Self>) {
        let time_us = snap_to_frame(self.playhead_us(), self.engine.project().meta.fps);
        let Some(target) = self.split_targets(time_us).into_iter().next() else {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Split and Lift", "분할 후 위로 올리기"),
                i18n::pick(
                    loc,
                    "Move the playhead over a clip",
                    "클립 위로 플레이헤드를 이동하세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        let result = if target == BGM_CLIP_ID {
            self.engine.split_bgm_at(time_us, true)
        } else {
            self.engine.split_clip_at(&target, time_us, true)
        };
        if let Some(lifted) = self.report("Split and Lift", result) {
            self.select_clips(vec![lifted]);
        }
        cx.notify();
    }

    fn ripple_trim_targets(&self, time_us: TimeUs) -> Vec<EntityId> {
        let project = self.engine.committed_project();
        let bgm_id = bgm_track(&project).map(|track| track.id.clone());
        let under = self.clips_under(time_us, |_| true);
        let bgm_hit = self.bgm_is_under(time_us);
        let mut selected: Vec<EntityId> = under
            .iter()
            .filter(|id| self.is_clip_selected(id))
            .cloned()
            .collect();
        if bgm_hit && self.is_clip_selected(BGM_CLIP_ID) {
            selected.push(BGM_CLIP_ID.to_string());
        }
        if !selected.is_empty() {
            return selected;
        }
        let target_video = self.effective_target_video_track(&project);
        let on_target_video =
            self.clips_under(time_us, |track| Some(&track.id) == target_video.as_ref());
        if !on_target_video.is_empty() {
            return on_target_video;
        }
        let non_bgm_video = self.clips_under(time_us, |track| {
            track.kind == TrackKind::Video && Some(&track.id) != bgm_id.as_ref()
        });
        if let Some(first) = non_bgm_video.into_iter().next() {
            return vec![first];
        }
        let non_bgm_other = self.clips_under(time_us, |track| Some(&track.id) != bgm_id.as_ref());
        if !non_bgm_other.is_empty() {
            return non_bgm_other;
        }
        let has_any_non_bgm = project.tracks.iter().any(|track| {
            !track.locked && Some(&track.id) != bgm_id.as_ref() && !track.clips.is_empty()
        });
        if has_any_non_bgm {
            return Vec::new();
        }
        if !under.is_empty() {
            return under;
        }
        if bgm_hit {
            vec![BGM_CLIP_ID.to_string()]
        } else {
            Vec::new()
        }
    }

    pub fn ripple_trim_to_playhead(&mut self, is_start: bool, cx: &mut Context<Self>) {
        let time_us = snap_to_frame(self.playhead_us(), self.engine.project().meta.fps);
        let targets = self.ripple_trim_targets(time_us);
        let edge = if is_start {
            ClipEdge::Start
        } else {
            ClipEdge::End
        };
        if targets.len() == 1 && targets[0] == BGM_CLIP_ID {
            let anchor_us = self.engine.committed_project().audio_sync.offset_us;
            let result = self.engine.trim_bgm_edge(edge, time_us, true, false);
            if self.report("Ripple Trim", result).is_some() {
                if is_start {
                    self.go_to(anchor_us, cx);
                    return;
                }
                self.engine.skim(None);
            }
            cx.notify();
            return;
        }
        let regular: Vec<EntityId> = targets.into_iter().filter(|id| id != BGM_CLIP_ID).collect();
        let result =
            self.engine
                .ripple_trim_at_playhead(&regular, time_us, is_start, self.follows_links);
        if let Some(Some(next_playhead_us)) = self.report("Ripple Trim", result) {
            self.go_to(next_playhead_us, cx);
            return;
        }
        cx.notify();
    }

    pub fn trim_to_playhead(&mut self, is_start: bool, cx: &mut Context<Self>) {
        let time_us = snap_to_frame(self.playhead_us(), self.engine.project().meta.fps);
        let targets = self.split_targets(time_us);
        if targets.is_empty() {
            return;
        }
        let edge = if is_start {
            ClipEdge::Start
        } else {
            ClipEdge::End
        };
        let label = if is_start {
            "Trim Start to Playhead"
        } else {
            "Trim End to Playhead"
        };
        let mut regular = Vec::new();
        let mut trims_bgm = false;
        for id in targets {
            if id == BGM_CLIP_ID {
                trims_bgm = true;
            } else {
                regular.push(id);
            }
        }
        if !regular.is_empty() {
            let result = self
                .engine
                .edit_timeline(label, self.follows_links, false, |timeline| {
                    for id in &regular {
                        timeline.trim(id, edge, time_us);
                    }
                });
            self.report(label, result);
        }
        if trims_bgm {
            let result = self.engine.trim_bgm_edge(edge, time_us, false, false);
            self.report(label, result);
        }
        cx.notify();
    }

    pub fn delete_selection(&mut self, is_ripple: bool, cx: &mut Context<Self>) {
        if let Some((clip_id, marker_id)) = self.selected_clip_marker.take() {
            self.remove_clip_marker(&clip_id, &marker_id, cx);
            return;
        }
        if self.focused_panel == PanelId::Graph && !self.selected_keyframes.is_empty() {
            self.delete_keyframes(cx);
            return;
        }
        if !self.selected_markers.is_empty() && self.selected_clips.is_empty() {
            self.delete_markers(cx);
            return;
        }
        if self.is_bgm_selected() {
            self.clear_bgm(cx);
            return;
        }
        if self.selected_clips.is_empty() {
            if self.focused_panel == PanelId::Browser {
                let ids = if !self.selected_assets.is_empty() {
                    self.selected_assets.clone()
                } else {
                    self.selected_asset.iter().cloned().collect()
                };
                if !ids.is_empty() {
                    self.remove_assets(&ids, cx);
                }
            }
            return;
        }
        let ids = self.selected_clips.clone();
        let label = if is_ripple {
            "Ripple Delete"
        } else {
            "Delete Clips"
        };
        let result = self
            .engine
            .edit_timeline(label, self.follows_links, false, |timeline| {
                if is_ripple {
                    timeline.ripple_delete(&ids);
                } else {
                    timeline.delete(&ids);
                }
            });
        if self.report(label, result).is_some() {
            self.select_clips(Vec::new());
        }
        cx.notify();
    }

    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<EntityId> = self
            .selected_clips
            .iter()
            .filter(|id| *id != BGM_CLIP_ID)
            .cloned()
            .collect();
        if ids.is_empty() {
            return;
        }
        let timeline = Timeline::new(self.engine.committed_project(), self.follows_links);
        self.clipboard = timeline.copies_of(&ids);
        cx.notify();
    }

    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        self.copy_selection(cx);
        if !self.selected_clips.is_empty() {
            self.delete_selection(false, cx);
        }
    }

    fn paste_at(&mut self, label: &str, time_us: TimeUs, cx: &mut Context<Self>) {
        let copies = std::mem::take(&mut self.clipboard);
        let result = self
            .engine
            .edit_timeline(label, self.follows_links, false, |timeline| {
                timeline.paste(&copies, time_us)
            });
        self.clipboard = copies;
        if let Some(pasted) = self.report(label, result) {
            self.select_clips(pasted);
        }
        cx.notify();
    }

    pub fn paste_clips(&mut self, cx: &mut Context<Self>) {
        if self.clipboard.is_empty() {
            return;
        }
        let time_us = snap_to_frame(self.playhead_us(), self.engine.project().meta.fps);
        self.paste_at("Paste Clips", time_us, cx);
    }

    pub fn duplicate_selection(&mut self, cx: &mut Context<Self>) {
        let project = self.engine.committed_project();
        let end_us = self
            .selected_clips
            .iter()
            .filter_map(|id| project.find_clip(id))
            .map(Clip::end_us)
            .max();
        let Some(end_us) = end_us else {
            return;
        };
        let kept = std::mem::take(&mut self.clipboard);
        self.copy_selection(cx);
        self.paste_at("Duplicate Clips", end_us, cx);
        self.clipboard = kept;
    }

    pub fn select_all_clips(&mut self, cx: &mut Context<Self>) {
        if self.focused_panel == PanelId::Browser {
            let project = self.engine.project();
            let ids: Vec<EntityId> = project.assets.keys().cloned().collect();
            self.selected_asset = ids.last().cloned();
            self.selected_assets = ids;
            cx.notify();
            return;
        }
        let ids = self
            .engine
            .project()
            .tracks
            .iter()
            .filter(|track| !track.locked)
            .flat_map(|track| &track.clips)
            .map(|clip| clip.id.clone())
            .collect();
        self.select_clips(ids);
        cx.notify();
    }

    pub fn edit_selected(&mut self, label: &str, cx: &mut Context<Self>, edit: impl Fn(&mut Clip)) {
        let ids = self.selected_clips.clone();
        let result = self
            .engine
            .edit_timeline(label, self.follows_links, false, |timeline| {
                for id in &ids {
                    timeline.edit_retimed(id, &edit);
                }
            });
        self.report(label, result);
        cx.notify();
    }

    pub fn set_param(
        &mut self,
        clip_id: &EntityId,
        param: ClipParam,
        value: f32,
        is_preview: bool,
        cx: &mut Context<Self>,
    ) {
        let result =
            self.engine
                .set_clip_param(clip_id, param, value, self.playhead_us(), is_preview);
        self.report(param.label(), result);
        cx.notify();
    }

    pub fn toggle_animation(
        &mut self,
        clip_id: &EntityId,
        params: &[ClipParam],
        cx: &mut Context<Self>,
    ) {
        let result = self
            .engine
            .toggle_param_animation(clip_id, params, self.playhead_us());
        self.report("Animation", result);
        cx.notify();
    }

    pub fn reset_params(
        &mut self,
        clip_id: &EntityId,
        params: &[ClipParam],
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.committed_project();
        let audio_id = audio_target_id(&project, clip_id);
        let result = self.engine.edit_timeline("Reset", true, false, |timeline| {
            for param in params {
                let target = if param.is_audio() { &audio_id } else { clip_id };
                if let Some(clip) = timeline.clip_mut(target) {
                    clip.adjust
                        .param_tracks
                        .retain(|track| track.param != *param);
                    clip.set_base_param(*param, param.default_value());
                    if ClipParam::IMPACT.contains(param) {
                        clip.set_impact_enabled(*param, false);
                    }
                }
            }
        });
        self.report("Reset", result);
        cx.notify();
    }

    pub fn active_velocity_clip(&mut self) -> Option<Clip> {
        if self.selected_video_clip().is_none() {
            self.select_clip_under_playhead();
        }
        self.selected_video_clip()
            .filter(|clip| clip.asset_id.is_some())
    }

    pub fn add_speed_keyframe(&mut self, cx: &mut Context<Self>) {
        let time_us = self.playhead_us();
        let clip = self
            .active_velocity_clip()
            .filter(|clip| (clip.timeline_start_us..=clip.end_us()).contains(&time_us));
        let Some(clip) = clip else {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Add Keyframe", "키프레임 추가"),
                i18n::pick(
                    loc,
                    "Move the playhead over a video clip",
                    "비디오 클립 위로 플레이헤드를 이동하세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        let local_us = time_us - clip.timeline_start_us;
        let mut index = 0;
        let result = self
            .engine
            .edit_clip("Add Speed Keyframe", &clip.id, false, |clip| {
                let duration_us = clip.duration_us;
                index = insert_keyframe(&mut clip.velocity, duration_us, local_us);
            });
        if self.report("Add Keyframe", result).is_some() {
            self.selected_keyframes = BTreeSet::from([index]);
        }
        cx.notify();
    }

    pub fn set_speed_here(&mut self, speed: f32, is_preview: bool, cx: &mut Context<Self>) {
        if !speed.is_finite() {
            return;
        }
        let speed = speed.clamp(0.08, 8.0);
        let time_us = self.playhead_us();
        let Some(clip) = self.active_velocity_clip() else {
            return;
        };
        let local_us = time_us
            .saturating_sub(clip.timeline_start_us)
            .min(clip.duration_us);
        let result = self.edit_velocity("Set Speed", &clip.id, is_preview, |clip| {
            let duration_us = clip.duration_us;
            if clip.velocity.keyframes.is_empty() {
                ensure_keyframes(&mut clip.velocity, duration_us);
                for kf in &mut clip.velocity.keyframes {
                    kf.speed = speed;
                }
                return;
            }
            let index = insert_keyframe(&mut clip.velocity, duration_us, local_us);
            clip.velocity.enabled = true;
            clip.velocity.keyframes[index].speed = speed;
        });
        self.report("Set Speed", result);
        cx.notify();
    }

    pub fn ease_selection(&mut self, easing: KeyframeEasing, cx: &mut Context<Self>) {
        let Some(clip) = self.active_velocity_clip() else {
            return;
        };
        let indices: Vec<usize> = if self.selected_keyframes.is_empty() {
            (0..clip.velocity.keyframes.len()).collect()
        } else {
            self.selected_keyframes.iter().copied().collect()
        };
        if indices.is_empty() {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Easing", "이지 커브"),
                i18n::pick(
                    loc,
                    "Add a speed keyframe first",
                    "먼저 속도 키프레임을 추가하세요",
                ),
                true,
            );
            cx.notify();
            return;
        }
        let label = match easing {
            KeyframeEasing::EasyEase => "Easy Ease",
            KeyframeEasing::Linear => "Linear Speed",
            KeyframeEasing::Whip => "Whip 85%",
        };
        let result = self.edit_velocity(label, &clip.id, false, |clip| {
            ease_keyframes(&mut clip.velocity, &indices, easing);
        });
        self.report(label, result);
        cx.notify();
    }

    pub fn delete_keyframes(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.active_velocity_clip() else {
            return;
        };
        let indices: Vec<usize> = self.selected_keyframes.iter().copied().collect();
        if indices.is_empty() {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Delete Keyframe", "키프레임 삭제"),
                i18n::pick(loc, "Select a keyframe first", "먼저 키프레임을 선택하세요"),
                true,
            );
            cx.notify();
            return;
        }
        let result = self.edit_velocity("Delete Keyframes", &clip.id, false, |clip| {
            remove_keyframes(&mut clip.velocity, &indices);
        });
        if self.report("Delete Keyframe", result).is_some() {
            self.selected_keyframes.clear();
        }
        cx.notify();
    }

    pub fn focus_speed_keyframes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_workspace(WorkspaceTab::Velocity, window, cx);
        self.focused_panel = PanelId::Graph;
        if let Some(clip) = self.active_velocity_clip() {
            let local_us = self.playhead_us().saturating_sub(clip.timeline_start_us);
            self.selected_keyframes = clip
                .velocity
                .keyframes
                .iter()
                .enumerate()
                .min_by_key(|(_, kf)| kf.local_time_us.abs_diff(local_us))
                .map(|(index, _)| index)
                .into_iter()
                .collect();
            let width = self.lane_width();
            let margin_us = clip.duration_us / 12;
            self.view.fit(
                TimeRangeUs::new(
                    clip.timeline_start_us.saturating_sub(margin_us),
                    clip.end_us().saturating_add(margin_us),
                ),
                width,
            );
        }
        cx.notify();
    }

    pub fn toggle_pin_lock(&mut self, cx: &mut Context<Self>) {
        self.is_pin_locked = !self.is_pin_locked;
        if self.is_pin_locked
            && let Some(clip) = self.active_velocity_clip()
            && clip.beat_pins.is_empty()
        {
            self.pin_here(cx);
        }
        cx.notify();
    }

    pub fn pin_here(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.active_velocity_clip() else {
            return;
        };
        let time_us = self
            .playhead_us()
            .clamp(clip.timeline_start_us, clip.end_us());
        let project = self.engine.committed_project();
        let beat = project
            .audio_sync
            .markers
            .iter()
            .filter(|marker| self.shows_beat(marker.kind))
            .filter(|marker| {
                marker.time_us.abs_diff(time_us) <= PIN_REACH_US
                    && (clip.timeline_start_us..=clip.end_us()).contains(&marker.time_us)
            })
            .min_by_key(|marker| marker.time_us.abs_diff(time_us));
        let at_us = beat.map_or(time_us, |marker| marker.time_us);
        let beat_marker_id = beat.map(|marker| marker.id.clone());
        let result = self.engine.edit_clip("Pin Frame", &clip.id, false, |clip| {
            let local_us = at_us - clip.timeline_start_us;
            let raw_source = source_us_at(clip, local_us);
            let source_time_us = if raw_source.is_finite() {
                raw_source.max(0.0).round() as TimeUs
            } else {
                clip.source_in_us
            };
            clip.beat_pins
                .retain(|pin| pin.local_time_us.abs_diff(local_us) > PIN_REACH_US / 4);
            clip.beat_pins.push(BeatPin {
                id: new_entity_id(),
                anchor_id: new_entity_id(),
                beat_marker_id,
                local_time_us: local_us,
                source_time_us,
                style: VelocityStyleTemplate::default(),
                locked: true,
            });
            clip.beat_pins.sort_by_key(|pin| pin.local_time_us);
        });
        self.report("Pin Frame", result);
        cx.notify();
    }

    pub fn clear_pins(&mut self, cx: &mut Context<Self>) {
        self.edit_selected("Remove Pins", cx, |clip| clip.beat_pins.clear());
    }

    pub fn apply_preset(
        &mut self,
        preset: VelocityPreset,
        clip_id: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        let Some(clip_id) = clip_id.or_else(|| self.active_velocity_clip().map(|clip| clip.id))
        else {
            let loc = self.locale();
            self.toast(
                preset.label(),
                i18n::pick(
                    loc,
                    "Select a video clip first",
                    "먼저 비디오 클립을 선택하세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        let result = self.engine.apply_velocity_preset(&clip_id, preset);
        if self.report(preset.label(), result).is_some() {
            self.sfx_punch_enabled = false;
            self.select_clips(vec![clip_id]);
            self.selected_keyframes.clear();
        }
        cx.notify();
    }

    pub fn apply_blur_profile(&mut self, profile: BlurProfile, cx: &mut Context<Self>) {
        if self.selected_video_clip().is_none() {
            self.select_clip_under_playhead();
        }
        if self.selected_video_clip().is_none() {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "RSMB Profile", "RSMB 프로필"),
                i18n::pick(
                    loc,
                    "Select a video clip first",
                    "먼저 비디오 클립을 선택하세요",
                ),
                true,
            );
            cx.notify();
            return;
        }
        let label = format!("RSMB {}", profile.label());
        self.edit_selected(&label, cx, |clip| {
            profile.apply(clip);
        });
    }

    pub fn apply_fragmovie_recipe(&mut self, recipe: FragmovieRecipe, cx: &mut Context<Self>) {
        let Some(clip_id) = self.active_velocity_clip().map(|clip| clip.id) else {
            let loc = self.locale();
            self.toast(
                recipe.label(),
                i18n::pick(
                    loc,
                    "Select a video clip first",
                    "먼저 비디오 클립을 선택하세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        let result = self.engine.apply_fragmovie_recipe(&clip_id, recipe);
        if self.report(recipe.label(), result).is_some() {
            self.sfx_punch_enabled = false;
            self.select_clips(vec![clip_id]);
            self.selected_keyframes.clear();
            self.toast(recipe.label(), recipe.summary(), false);
        }
        cx.notify();
    }

    pub fn insert_impact_dip_here(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.active_velocity_clip() else {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Impact Dip", "임팩트 딥"),
                i18n::pick(
                    loc,
                    "Select a video clip first",
                    "먼저 비디오 클립을 선택하세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        let local_us = self
            .playhead_us()
            .saturating_sub(clip.timeline_start_us)
            .min(clip.duration_us);
        let result = self.engine.insert_clip_impact_dip(&clip.id, local_us);
        if let Some(index) = self.report("Impact Dip", result) {
            self.selected_keyframes = BTreeSet::from([index]);
        }
        cx.notify();
    }

    pub fn clip_sync_marker_locals(&self, clip: &Clip) -> Vec<TimeUs> {
        let low = clip.duration_us / 20;
        let high = clip.duration_us.saturating_sub(low);
        let mut locals: Vec<TimeUs> = clip
            .markers
            .iter()
            .map(|marker| marker.local_time_us)
            .filter(|t| (low..=high).contains(t))
            .collect();
        if locals.is_empty() {
            let project = self.engine.project();
            locals.extend(
                project
                    .audio_sync
                    .markers
                    .iter()
                    .filter(|marker| {
                        self.shows_beat(marker.kind)
                            && matches!(marker.kind, BeatKind::Drop | BeatKind::Kill)
                    })
                    .filter_map(|marker| marker.time_us.checked_sub(clip.timeline_start_us))
                    .filter(|t| (low..=high).contains(t)),
            );
        }
        locals.sort_unstable();
        locals.dedup_by(|b, a| b.saturating_sub(*a) < 80_000);
        locals
    }

    pub fn sync_velocity_markers(&mut self, cx: &mut Context<Self>) {
        let loc = self.locale();
        let title = i18n::pick(loc, "Sync Markers", "마커 싱크");
        let Some(clip) = self.active_velocity_clip() else {
            self.toast(
                title,
                i18n::pick(
                    loc,
                    "Select a video clip first",
                    "먼저 비디오 클립을 선택하세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        let locals = self.clip_sync_marker_locals(&clip);
        if locals.is_empty() {
            self.toast(
                title,
                i18n::pick(
                    loc,
                    "Press M on the clip to mark kill frames first",
                    "먼저 클립 위에서 M 키로 킬 프레임을 표시하세요",
                ),
                true,
            );
            cx.notify();
            return;
        }
        let result = self.engine.sync_clip_velocity_to_markers(
            &clip.id,
            &locals,
            VelocityStyleTemplate::PostKillFreezeWhip,
        );
        if let Some(count) = self.report("Sync Markers", result) {
            self.sfx_punch_enabled = false;
            self.selected_keyframes.clear();
            let detail = if loc == UiLocale::Ko {
                format!("마커 {count}개에 속도를 맞췄습니다")
            } else {
                format!("Synced velocity to {count} marker(s)")
            };
            self.toast(title, detail, false);
        }
        cx.notify();
    }

    pub fn apply_transition(
        &mut self,
        clip_id: &EntityId,
        kind: TransitionKind,
        cx: &mut Context<Self>,
    ) {
        let result = self.engine.set_transition(clip_id, Some(kind), None, false);
        if self.report(kind.label(), result).is_some() {
            self.select_clips(vec![clip_id.clone()]);
        }
        cx.notify();
    }

    pub fn apply_transition_to_selection(&mut self, kind: TransitionKind, cx: &mut Context<Self>) {
        match self.selected_video_clip() {
            Some(clip) => self.apply_transition(&clip.id, kind, cx),
            None => {
                let loc = self.locale();
                self.toast(
                    kind.label(),
                    i18n::pick(
                        loc,
                        "Select the clip after the cut first",
                        "먼저 컷 뒤쪽 클립을 선택하세요",
                    ),
                    true,
                );
                cx.notify();
            }
        }
    }

    pub fn add_marker(&mut self, cx: &mut Context<Self>) {
        if self.workspace == WorkspaceTab::BeatSync {
            self.add_music_marker(cx);
            return;
        }
        let time_us = self.playhead_us();
        let project = self.engine.committed_project();
        let visible_tracks: BTreeSet<EntityId> = self
            .lane_rows()
            .into_iter()
            .map(|row| row.track_id)
            .collect();
        let target_clips: Vec<EntityId> = self
            .selected_clips
            .iter()
            .filter(|id| id.as_str() != BGM_CLIP_ID)
            .filter(|id| {
                project.tracks.iter().any(|track| {
                    !track.locked
                        && visible_tracks.contains(&track.id)
                        && track.clips.iter().any(|clip| {
                            clip.id == **id
                                && time_us >= clip.timeline_start_us
                                && time_us <= clip.end_us()
                        })
                })
            })
            .cloned()
            .collect();
        if !target_clips.is_empty() {
            let result = self.engine.add_clip_markers(&target_clips, time_us);
            if let Some(added) = self.report("Add Clip Marker", result) {
                self.selected_markers.clear();
                self.selected_clip_marker = added.into_iter().next();
            }
            cx.notify();
            return;
        }
        if self
            .selected_clips
            .iter()
            .any(|id| id.as_str() == BGM_CLIP_ID)
        {
            self.add_music_marker(cx);
            return;
        }
        self.add_global_marker(cx);
    }

    pub fn add_music_marker(&mut self, cx: &mut Context<Self>) {
        let project = self.engine.committed_project();
        if bgm_track(&project).is_some_and(|track| track.locked) {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Track locked", "트랙 잠금됨"),
                i18n::pick(
                    loc,
                    "Unlock A1 to add a music marker",
                    "음악 마커를 추가하려면 A1 트랙 잠금을 해제하세요",
                ),
                true,
            );
            cx.notify();
            return;
        }
        let result = self
            .engine
            .add_beat_marker(self.playhead_us(), BeatKind::Custom);
        if let Some(id) = self.report("Add Marker", result) {
            self.selected_clip_marker = None;
            self.selected_markers = BTreeSet::from([id]);
        }
        cx.notify();
    }

    pub fn add_clip_marker(&mut self, clip_id: &EntityId, cx: &mut Context<Self>) {
        let result = self
            .engine
            .add_clip_markers(std::slice::from_ref(clip_id), self.playhead_us());
        if let Some(added) = self.report("Add Clip Marker", result) {
            self.selected_markers.clear();
            self.selected_clip_marker = added.into_iter().next();
        }
        cx.notify();
    }

    pub fn add_global_marker(&mut self, cx: &mut Context<Self>) {
        let result = self
            .engine
            .add_beat_marker(self.playhead_us(), BeatKind::Kill);
        if let Some(id) = self.report("Add Marker", result) {
            self.selected_clip_marker = None;
            self.selected_markers = BTreeSet::from([id]);
        }
        cx.notify();
    }

    pub fn clear_clip_markers(&mut self, clip_id: &EntityId, cx: &mut Context<Self>) {
        if self
            .selected_clip_marker
            .as_ref()
            .is_some_and(|(cid, _)| cid == clip_id)
        {
            self.selected_clip_marker = None;
        }
        let result = self.engine.clear_markers(Some(clip_id));
        self.report("Clear Clip Markers", result);
        cx.notify();
    }

    pub fn remove_clip_marker(
        &mut self,
        clip_id: &EntityId,
        marker_id: &EntityId,
        cx: &mut Context<Self>,
    ) {
        if self
            .selected_clip_marker
            .as_ref()
            .is_some_and(|(cid, mid)| cid == clip_id && mid == marker_id)
        {
            self.selected_clip_marker = None;
        }
        let result = self.engine.remove_clip_marker(clip_id, marker_id);
        self.report("Delete Marker", result);
        cx.notify();
    }

    pub fn go_to_clip_marker(
        &mut self,
        clip_id: &EntityId,
        marker_id: &EntityId,
        cx: &mut Context<Self>,
    ) {
        let time_us = self.engine.project().find_clip(clip_id).and_then(|clip| {
            clip.markers
                .iter()
                .find(|marker| marker.id == *marker_id)
                .map(|marker| clip.timeline_start_us.saturating_add(marker.local_time_us))
        });
        if let Some(time_us) = time_us {
            self.selected_markers.clear();
            self.selected_clip_marker = Some((clip_id.clone(), marker_id.clone()));
            self.go_to(time_us, cx);
        }
    }

    pub fn clear_markers_scope(&mut self, scope: &str, label: &str, cx: &mut Context<Self>) {
        let result = self.engine.clear_markers_by_scope(scope);
        if let Some(count) = self.report(label, result) {
            if scope != "video" {
                self.selected_markers.clear();
            }
            if scope != "audio" {
                self.selected_clip_marker = None;
            }
            if count > 0 {
                let loc = self.locale();
                let title = if loc == UiLocale::Ko {
                    match scope {
                        "audio" => "시퀀스 마커 삭제",
                        "video" => "레이어 마커 삭제",
                        _ => "모든 마커 삭제",
                    }
                } else {
                    label
                };
                let detail = if loc == UiLocale::Ko {
                    format!("마커 {count}개를 삭제했습니다")
                } else {
                    format!("Removed {count} marker(s)")
                };
                self.toast(title, detail, false);
            }
        }
        cx.notify();
    }

    pub fn clear_markers_of_kind(&mut self, kind: BeatKind, cx: &mut Context<Self>) {
        let result = self.engine.clear_markers_filtered(&[kind], &[]);
        if let Some(count) = self.report("Clear Markers", result) {
            let remaining: BTreeSet<EntityId> = self
                .engine
                .project()
                .audio_sync
                .markers
                .iter()
                .map(|m| m.id.clone())
                .collect();
            self.selected_markers.retain(|id| remaining.contains(id));
            if count > 0 {
                let loc = self.locale();
                let kind_label = i18n::beat_kind_label(loc, kind);
                let title = i18n::fmt_delete_all_kind_markers(loc, kind);
                let detail = if loc == UiLocale::Ko {
                    format!("{kind_label} 마커 {count}개를 삭제했습니다")
                } else {
                    format!("Removed {count} {kind_label} marker(s)")
                };
                self.toast(title, detail, false);
            }
        }
        cx.notify();
    }

    pub fn submit_clear_markers_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kinds: Vec<BeatKind> = self.clear_markers_form.beat_kinds.iter().copied().collect();
        let clips: Vec<EntityId> = self.clear_markers_form.clip_ids.iter().cloned().collect();
        let result = self.engine.clear_markers_filtered(&kinds, &clips);
        if let Some(count) = self.report("Clear Markers", result) {
            let project = self.engine.project();
            let remaining: BTreeSet<EntityId> = project
                .audio_sync
                .markers
                .iter()
                .map(|m| m.id.clone())
                .collect();
            self.selected_markers.retain(|id| remaining.contains(id));
            if let Some((cid, _)) = &self.selected_clip_marker
                && clips.contains(cid)
            {
                self.selected_clip_marker = None;
            }
            if count > 0 {
                let loc = self.locale();
                let title = i18n::t(loc, StrKey::ClearMarkersTitle);
                let detail = if loc == UiLocale::Ko {
                    format!("선택한 마커 {count}개를 삭제했습니다")
                } else {
                    format!("Removed {count} selected marker(s)")
                };
                self.toast(title, detail, false);
            }
            self.close_modal(window, cx);
        }
        cx.notify();
    }

    pub fn go_to_marker(&mut self, marker_id: &EntityId, cx: &mut Context<Self>) {
        let time_us = self
            .engine
            .project()
            .audio_sync
            .markers
            .iter()
            .find(|marker| marker.id == *marker_id)
            .map(|marker| marker.time_us);
        if let Some(time_us) = time_us {
            self.selected_clip_marker = None;
            self.selected_markers = BTreeSet::from([marker_id.clone()]);
            self.go_to(time_us, cx);
        }
    }

    pub fn jump_marker(&mut self, is_forward: bool, cx: &mut Context<Self>) {
        enum JumpTarget {
            Global(EntityId),
            Clip(EntityId, EntityId),
        }
        let time_us = self.engine.program_time_us();
        let project = self.engine.project();
        let mut candidates: Vec<(TimeUs, JumpTarget)> = project
            .audio_sync
            .markers
            .iter()
            .filter(|marker| self.shows_flag(marker.kind))
            .map(|marker| (marker.time_us, JumpTarget::Global(marker.id.clone())))
            .collect();
        for clip in project.tracks.iter().flat_map(|track| &track.clips) {
            for marker in &clip.markers {
                candidates.push((
                    clip.timeline_start_us.saturating_add(marker.local_time_us),
                    JumpTarget::Clip(clip.id.clone(), marker.id.clone()),
                ));
            }
        }
        let target = if is_forward {
            candidates
                .into_iter()
                .filter(|(t, _)| *t > time_us.saturating_add(1_000))
                .min_by_key(|(t, _)| *t)
        } else {
            candidates
                .into_iter()
                .filter(|(t, _)| t.saturating_add(1_000) < time_us)
                .max_by_key(|(t, _)| *t)
        };
        if let Some((_, dest)) = target {
            match dest {
                JumpTarget::Global(id) => self.go_to_marker(&id, cx),
                JumpTarget::Clip(clip_id, marker_id) => {
                    self.go_to_clip_marker(&clip_id, &marker_id, cx);
                }
            }
        }
    }

    pub fn delete_markers(&mut self, cx: &mut Context<Self>) {
        let ids = std::mem::take(&mut self.selected_markers);
        let label = if ids.len() == 1 {
            "Delete Marker"
        } else {
            "Delete Markers"
        };
        let result = self.engine.edit_beats(label, false, |beats| {
            beats.markers.retain(|marker| !ids.contains(&marker.id));
        });
        self.report(label, result);
        cx.notify();
    }

    pub fn set_marker_kind(
        &mut self,
        marker_id: &EntityId,
        kind: BeatKind,
        cx: &mut Context<Self>,
    ) {
        let ids = if self.selected_markers.contains(marker_id) {
            self.selected_markers.clone()
        } else {
            BTreeSet::from([marker_id.clone()])
        };
        let result =
            self.engine
                .edit_beats(format!("Mark as {}", beat_label(kind)), false, |beats| {
                    for marker in &mut beats.markers {
                        if ids.contains(&marker.id) {
                            marker.kind = kind;
                        }
                    }
                });
        self.report("Marker", result);
        cx.notify();
    }

    pub fn remove_nearest_marker(&mut self, cx: &mut Context<Self>) {
        let time_us = self.playhead_us();
        let project = self.engine.project();
        if self.workspace != WorkspaceTab::BeatSync
            && let Some((clip_id, marker_id)) = self.selected_clip_marker.clone()
            && project.tracks.iter().any(|track| {
                !track.locked
                    && track.clips.iter().any(|clip| {
                        clip.id == clip_id && clip.markers.iter().any(|m| m.id == marker_id)
                    })
            })
        {
            self.remove_clip_marker(&clip_id, &marker_id, cx);
            return;
        }
        let nearest_selected_clip = (self.workspace != WorkspaceTab::BeatSync)
            .then(|| {
                project
                    .tracks
                    .iter()
                    .filter(|track| !track.locked)
                    .flat_map(|track| &track.clips)
                    .filter(|clip| self.is_clip_selected(&clip.id))
                    .flat_map(|clip| {
                        clip.markers.iter().map(move |marker| {
                            let at_us = clip.timeline_start_us.saturating_add(marker.local_time_us);
                            (at_us.abs_diff(time_us), clip.id.clone(), marker.id.clone())
                        })
                    })
                    .min_by_key(|(dist, _, _)| *dist)
            })
            .flatten();
        let nearest_any_clip = (self.workspace != WorkspaceTab::BeatSync)
            .then(|| {
                project
                    .tracks
                    .iter()
                    .filter(|track| !track.locked)
                    .flat_map(|track| &track.clips)
                    .flat_map(|clip| {
                        clip.markers.iter().map(move |marker| {
                            let at_us = clip.timeline_start_us.saturating_add(marker.local_time_us);
                            (at_us.abs_diff(time_us), clip.id.clone(), marker.id.clone())
                        })
                    })
                    .min_by_key(|(dist, _, _)| *dist)
            })
            .flatten();
        let nearest_global = project
            .audio_sync
            .markers
            .iter()
            .filter(|marker| self.shows_flag(marker.kind))
            .map(|marker| (marker.time_us.abs_diff(time_us), marker.id.clone()))
            .min_by_key(|(dist, _)| *dist);
        if let Some((clip_dist, clip_id, marker_id)) = nearest_selected_clip {
            let prefer_clip = clip_dist <= 300_000
                || nearest_global
                    .as_ref()
                    .is_none_or(|(g_dist, _)| clip_dist <= *g_dist || *g_dist > 300_000);
            if prefer_clip {
                self.remove_clip_marker(&clip_id, &marker_id, cx);
                return;
            }
        }
        if let Some((clip_dist, clip_id, marker_id)) = nearest_any_clip.as_ref() {
            let prefer_clip = *clip_dist <= 300_000
                || nearest_global
                    .as_ref()
                    .is_none_or(|(g_dist, _)| *clip_dist <= *g_dist);
            if prefer_clip {
                self.remove_clip_marker(clip_id, marker_id, cx);
                return;
            }
        }
        if let Some((_, id)) = nearest_global {
            self.selected_markers = BTreeSet::from([id]);
            self.delete_markers(cx);
            return;
        }
        if let Some((_, clip_id, marker_id)) = nearest_any_clip {
            self.remove_clip_marker(&clip_id, &marker_id, cx);
        }
    }

    pub fn tap_tempo(&mut self, at: Instant, cx: &mut Context<Self>) {
        let elapsed = at.saturating_duration_since(self.launched_at);
        if let Some(bpm) = self.tap_tempo.tap(elapsed) {
            let result = self
                .engine
                .edit_beats("Tap Tempo", false, |beats| beats.bpm = bpm);
            self.report("Tap Tempo", result);
        }
        cx.notify();
    }

    pub fn analyze_beats(&mut self, cx: &mut Context<Self>) {
        let sync = self.engine.project().audio_sync.clone();
        let Some(asset_id) = sync.bgm_asset_id else {
            let loc = self.locale();
            self.toast(
                i18n::t(loc, StrKey::AnalyzeFft),
                i18n::pick(
                    loc,
                    "Import a music file first",
                    "먼저 음악 파일을 가져오세요",
                ),
                true,
            );
            cx.notify();
            return;
        };
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(i18n::pick(self.locale(), "Analyzing beats", "비트 분석 중").to_string());
        let doc_id = self.engine.project().meta.id.clone();
        let doc_epoch = self.document_epoch;
        let engine = self.engine.clone();
        let detection = sync.sync.detection;
        let work = cx.background_spawn(async move { engine.analyze_bgm(&asset_id, detection) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.is_same_document(&doc_id, doc_epoch) {
                    return;
                }
                ws.busy = None;
                if let Some(track) = ws.report("Analyze FFT", result) {
                    let count = |kind| track.markers.iter().filter(|m| m.kind == kind).count();
                    let loc = ws.locale();
                    let detail = if loc == UiLocale::Ko {
                        format!(
                            "킥 {}개, 스네어 {}개, 드롭 {}개",
                            count(BeatKind::Kick),
                            count(BeatKind::Snare),
                            count(BeatKind::Drop)
                        )
                    } else {
                        format!(
                            "{} kicks, {} snares, {} drops",
                            count(BeatKind::Kick),
                            count(BeatKind::Snare),
                            count(BeatKind::Drop)
                        )
                    };
                    ws.toast(format!("{:.1} BPM", track.bpm), detail, false);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn picks_marker(&self, marker: &BeatMarker, kinds: &[BeatKind]) -> bool {
        if !kinds.contains(&marker.kind) || !self.shows_beat(marker.kind) {
            return false;
        }
        self.selected_markers.len() < 2 || self.selected_markers.contains(&marker.id)
    }

    pub fn snap_clips_to_beats(&mut self, cx: &mut Context<Self>) {
        let result = self.engine.snap_clips_to_beats(|marker| {
            self.picks_marker(marker, &[BeatKind::Kick, BeatKind::Drop])
        });
        if let Some(count) = self.report("Snap Clips to Beats", result) {
            let loc = self.locale();
            let detail = if loc == UiLocale::Ko {
                format!("컷 {count}개를 비트에 맞췄습니다")
            } else if count == 1 {
                "1 cut moved".to_string()
            } else {
                format!("{count} cuts moved")
            };
            self.toast(i18n::t(loc, StrKey::SnapClipsToBeats), detail, false);
        }
        cx.notify();
    }

    pub fn align_impact_sfx(&mut self, cx: &mut Context<Self>) {
        let project = self.engine.project();
        let template = self
            .selected_asset
            .clone()
            .filter(|id| project.assets.get(id).is_some_and(is_sound_effect));
        let chosen: Vec<BeatKind> = project
            .audio_sync
            .markers
            .iter()
            .filter(|marker| self.selected_markers.contains(&marker.id))
            .map(|marker| marker.kind)
            .collect();
        let has_kills = project
            .audio_sync
            .markers
            .iter()
            .any(|marker| marker.kind == BeatKind::Kill);
        let kinds: Vec<BeatKind> = if !chosen.is_empty() {
            chosen
        } else if has_kills {
            vec![BeatKind::Kill]
        } else {
            vec![BeatKind::Drop, BeatKind::Kill]
        };
        let only_selected = !self.selected_markers.is_empty();
        let result = self.engine.align_impact_sfx(
            |marker| {
                kinds.contains(&marker.kind)
                    && (!only_selected || self.selected_markers.contains(&marker.id))
            },
            template.as_ref(),
        );
        if let Some(count) = self.report("Align Impact SFX", result) {
            let loc = self.locale();
            let detail = if loc == UiLocale::Ko {
                format!("타격음 {count}개를 정렬했습니다")
            } else {
                format!("{count} hits aligned")
            };
            self.toast(i18n::t(loc, StrKey::AlignImpactSfx), detail, false);
        }
        cx.notify();
    }

    pub fn set_bgm(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        self.set_bgm_at(asset_id, 0, cx);
    }

    pub fn set_bgm_at(&mut self, asset_id: &EntityId, offset_us: TimeUs, cx: &mut Context<Self>) {
        let asset_id = asset_id.clone();
        let project = self.engine.committed_project();
        let prev_bgm = project.audio_sync.bgm_asset_id.clone();
        let mut ops = Vec::new();
        if prev_bgm.as_ref() != Some(&asset_id) || project.audio_sync.uses_track_clips {
            if let Some(bgm_lane) = bgm_track(&project) {
                for clip in &bgm_lane.clips {
                    if !clip.id.ends_with("-audio") && clip.asset_id == prev_bgm {
                        ops.push(ProjectOp::RemoveClip {
                            clip_id: clip.id.clone(),
                        });
                    }
                }
            }
            let mut beats = project.audio_sync.clone();
            beats.bgm_asset_id = Some(asset_id);
            beats.offset_us = offset_us;
            beats.trim_start_us = 0;
            beats.trim_end_us = None;
            beats.fade_in_ms = 0;
            beats.fade_out_ms = 0;
            beats.uses_track_clips = false;
            beats
                .markers
                .retain(|marker| marker.source == vel_schema::BeatSource::Manual);
            beats.sections.clear();
            beats.filter_curves.clear();
            ops.push(ProjectOp::SetAudioBeatTrack { audio_sync: beats });
        }
        let result = if ops.is_empty() {
            Ok(project)
        } else {
            self.engine.commit("Set Music", ops)
        };
        if self.report("Set Music", result).is_some() {
            self.analyze_beats(cx);
        }
        cx.notify();
    }

    pub fn clear_bgm(&mut self, cx: &mut Context<Self>) {
        let project = self.engine.committed_project();
        let prev_bgm = project.audio_sync.bgm_asset_id.clone();
        let mut ops = Vec::new();
        if let Some(bgm_lane) = bgm_track(&project) {
            for clip in &bgm_lane.clips {
                if !clip.id.ends_with("-audio") && clip.asset_id == prev_bgm {
                    ops.push(ProjectOp::RemoveClip {
                        clip_id: clip.id.clone(),
                    });
                }
            }
        }
        let mut beats = project.audio_sync.clone();
        beats.bgm_asset_id = None;
        beats.offset_us = 0;
        beats.trim_start_us = 0;
        beats.trim_end_us = None;
        beats.fade_in_ms = 0;
        beats.fade_out_ms = 0;
        beats.uses_track_clips = false;
        beats
            .markers
            .retain(|marker| marker.source == vel_schema::BeatSource::Manual);
        beats.sections.clear();
        beats.filter_curves.clear();
        ops.push(ProjectOp::SetAudioBeatTrack { audio_sync: beats });
        let result = self.engine.commit("Remove Music", ops);
        self.report("Remove Music", result);
        cx.notify();
    }

    pub fn commit_ops(&mut self, label: &str, operations: Vec<ProjectOp>, cx: &mut Context<Self>) {
        let result = self.engine.commit(label, operations);
        self.report(label, result);
        cx.notify();
    }

    pub fn toggle_track_lock(&mut self, track_id: &EntityId, cx: &mut Context<Self>) {
        self.edit_track(track_id, "Lock Track", cx, |track| {
            ProjectOp::SetTrackFlags {
                track_id: track.id.clone(),
                muted: track.muted,
                locked: !track.locked,
            }
        });
    }

    pub fn toggle_track_visibility(&mut self, track_id: &EntityId, cx: &mut Context<Self>) {
        self.edit_track(track_id, "Toggle Track Output", cx, |track| {
            ProjectOp::SetTrackFlags {
                track_id: track.id.clone(),
                muted: !track.muted,
                locked: track.locked,
            }
        });
    }

    pub fn toggle_track_mute(&mut self, track_id: &EntityId, cx: &mut Context<Self>) {
        self.edit_track(track_id, "Mute Track", cx, |track| {
            ProjectOp::SetTrackAudio {
                track_id: track.id.clone(),
                volume_db: track.volume_db,
                audio_muted: !track.audio_muted,
            }
        });
    }

    pub fn toggle_track_solo(&mut self, track_id: &EntityId, cx: &mut Context<Self>) {
        self.edit_track(track_id, "Solo Track", cx, |track| {
            ProjectOp::SetTrackSolo {
                track_id: track.id.clone(),
                solo: !track.solo,
            }
        });
    }

    fn edit_track(
        &mut self,
        track_id: &EntityId,
        label: &str,
        cx: &mut Context<Self>,
        op: impl FnOnce(&Track) -> ProjectOp,
    ) {
        let project = self.engine.committed_project();
        if let Some(track) = project.tracks.iter().find(|track| track.id == *track_id) {
            self.commit_ops(label, vec![op(track)], cx);
        }
    }

    pub fn add_track(&mut self, kind: TrackKind, cx: &mut Context<Self>) {
        self.add_track_numbered(kind, None, cx);
    }

    pub fn add_track_numbered(
        &mut self,
        kind: TrackKind,
        number: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let result = self.engine.add_track_numbered(kind, number);
        if let Some(id) = self.report("Add Track", result) {
            self.select_track(&id, kind);
        }
        cx.notify();
    }

    pub fn set_add_track_kind(
        &mut self,
        kind: TrackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_track_form.kind = kind;
        let next = self
            .engine
            .project()
            .next_available_track_number(kind)
            .to_string();
        let input = self.add_track_form.number.clone();
        input.update(cx, |state, cx| {
            state.set_value(next, window, cx);
        });
        cx.notify();
    }

    pub fn set_add_track_number(
        &mut self,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = number.clamp(1, 999).to_string();
        let input = self.add_track_form.number.clone();
        input.update(cx, |state, cx| {
            state.set_value(value, window, cx);
        });
        cx.notify();
    }

    pub fn step_add_track_number(
        &mut self,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.project();
        let kind = self.add_track_form.kind;
        let used = project.used_track_numbers(kind);
        let current = self
            .add_track_form
            .number
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&n| (1..=999).contains(&n))
            .unwrap_or_else(|| project.next_available_track_number(kind).clamp(1, 999));
        let next = if delta >= 0 {
            (current.saturating_add(1)..=999).find(|n| !used.contains(n))
        } else {
            (1..current).rev().find(|n| !used.contains(n))
        };
        if let Some(target) = next {
            self.set_add_track_number(target, window, cx);
        }
    }

    pub fn parsed_add_track_number(&self, cx: &gpui_kit::App) -> Result<u32, StrKey> {
        let raw = self.add_track_form.number.read(cx).value();
        let Ok(number) = raw.trim().parse::<u32>() else {
            return Err(StrKey::TrackNumberInvalidError);
        };
        if !(1..=999).contains(&number) {
            return Err(StrKey::TrackNumberInvalidError);
        }
        let used = self
            .engine
            .project()
            .used_track_numbers(self.add_track_form.kind);
        if used.contains(&number) {
            return Err(StrKey::TrackNumberExistsError);
        }
        Ok(number)
    }

    pub fn submit_add_track_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.add_track_form.kind;
        let Ok(number) = self.parsed_add_track_number(cx) else {
            cx.notify();
            return;
        };
        let result = self.engine.add_track_numbered(kind, Some(number));
        if let Some(id) = self.report("Add Track", result) {
            self.select_track(&id, kind);
            self.close_modal(window, cx);
        } else {
            cx.notify();
        }
    }

    pub fn remove_track(&mut self, track_id: &EntityId, cx: &mut Context<Self>) {
        self.commit_ops(
            "Delete Track",
            vec![ProjectOp::RemoveTrack {
                track_id: track_id.clone(),
            }],
            cx,
        );
    }

    pub fn set_tracks_locked(
        &mut self,
        track_ids: &[EntityId],
        locked: bool,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.committed_project();
        let ops: Vec<ProjectOp> = project
            .tracks
            .iter()
            .filter(|track| track_ids.contains(&track.id) && track.locked != locked)
            .map(|track| ProjectOp::SetTrackFlags {
                track_id: track.id.clone(),
                muted: track.muted,
                locked,
            })
            .collect();
        if !ops.is_empty() {
            self.commit_ops(
                if locked {
                    "Lock Tracks"
                } else {
                    "Unlock Tracks"
                },
                ops,
                cx,
            );
        }
    }

    pub fn set_tracks_visible(
        &mut self,
        track_ids: &[EntityId],
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.committed_project();
        let muted = !visible;
        let ops: Vec<ProjectOp> = project
            .tracks
            .iter()
            .filter(|track| {
                track.kind != TrackKind::Audio
                    && track_ids.contains(&track.id)
                    && track.muted != muted
            })
            .map(|track| ProjectOp::SetTrackFlags {
                track_id: track.id.clone(),
                muted,
                locked: track.locked,
            })
            .collect();
        if !ops.is_empty() {
            self.commit_ops(
                if visible {
                    "Show Tracks"
                } else {
                    "Hide Tracks"
                },
                ops,
                cx,
            );
        }
    }

    pub fn set_tracks_muted(
        &mut self,
        track_ids: &[EntityId],
        audio_muted: bool,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.committed_project();
        let ops: Vec<ProjectOp> = project
            .tracks
            .iter()
            .filter(|track| {
                track.kind == TrackKind::Audio
                    && track_ids.contains(&track.id)
                    && track.audio_muted != audio_muted
            })
            .map(|track| ProjectOp::SetTrackAudio {
                track_id: track.id.clone(),
                volume_db: track.volume_db,
                audio_muted,
            })
            .collect();
        if !ops.is_empty() {
            self.commit_ops(
                if audio_muted {
                    "Mute Tracks"
                } else {
                    "Unmute Tracks"
                },
                ops,
                cx,
            );
        }
    }

    pub fn set_tracks_solo(&mut self, track_ids: &[EntityId], solo: bool, cx: &mut Context<Self>) {
        let project = self.engine.committed_project();
        let ops: Vec<ProjectOp> = project
            .tracks
            .iter()
            .filter(|track| {
                track.kind == TrackKind::Audio
                    && track_ids.contains(&track.id)
                    && track.solo != solo
            })
            .map(|track| ProjectOp::SetTrackSolo {
                track_id: track.id.clone(),
                solo,
            })
            .collect();
        if !ops.is_empty() {
            self.commit_ops(if solo { "Solo Tracks" } else { "Unsolo Tracks" }, ops, cx);
        }
    }

    pub fn removable_tracks(&self, track_ids: &[EntityId]) -> Vec<EntityId> {
        let project = self.engine.committed_project();
        let mut remaining = [0usize; 3];
        for track in &project.tracks {
            remaining[track.kind as usize] += 1;
        }
        let mut removable = Vec::new();
        for track in &project.tracks {
            if !track_ids.contains(&track.id) || track.locked {
                continue;
            }
            let slot = track.kind as usize;
            if remaining[slot] > 1 {
                remaining[slot] -= 1;
                removable.push(track.id.clone());
            }
        }
        removable
    }

    pub fn remove_tracks(&mut self, track_ids: &[EntityId], cx: &mut Context<Self>) {
        let removable = self.removable_tracks(track_ids);
        if removable.is_empty() {
            return;
        }
        let ops: Vec<ProjectOp> = removable
            .iter()
            .map(|track_id| ProjectOp::RemoveTrack {
                track_id: track_id.clone(),
            })
            .collect();
        for id in &removable {
            self.track_heights.remove(id);
        }
        self.commit_ops("Delete Tracks", ops, cx);
    }

    pub fn reset_tracks_heights(&mut self, track_ids: &[EntityId], cx: &mut Context<Self>) {
        for id in track_ids {
            self.track_heights.remove(id);
        }
        self.scroll_rows(0.0);
        cx.notify();
    }

    pub fn move_track(&mut self, track_id: &EntityId, step: i32, cx: &mut Context<Self>) {
        let project = self.engine.committed_project();
        let Some(index) = project
            .tracks
            .iter()
            .position(|track| track.id == *track_id)
        else {
            return;
        };
        let target = index as i32 + step;
        let kind = project.tracks[index].kind;
        let is_valid = usize::try_from(target)
            .ok()
            .and_then(|target| project.tracks.get(target))
            .is_some_and(|track| track.kind == kind);
        if is_valid {
            self.commit_ops(
                "Reorder Track",
                vec![ProjectOp::ReorderTrack {
                    track_id: track_id.clone(),
                    to_index: target as u32,
                }],
                cx,
            );
        }
    }

    fn zoom_anchor_us(&self) -> TimeUs {
        let time_us = self.engine.program_time_us();
        let x = self.view.x_of(time_us);
        let width = self.lane_width();
        if (0.0..=width).contains(&x) {
            time_us
        } else {
            self.view.time_at(width / 2.0)
        }
    }

    pub fn zoom_timeline(&mut self, factor: f32, cx: &mut Context<Self>) {
        let anchor_us = self.zoom_anchor_us();
        self.view.zoom_about(anchor_us, factor);
        cx.notify();
    }

    pub fn fit_timeline(&mut self, cx: &mut Context<Self>) {
        let end_us = self.engine.project().playback_end_us().max(5_000_000);
        let width = self.lane_width();
        self.view.fit(TimeRangeUs::new(0, end_us), width);
        cx.notify();
    }

    pub fn zoom_ratio(&self) -> f32 {
        ((self.view.px_per_sec / MIN_PX_PER_SEC).ln() / (MAX_PX_PER_SEC / MIN_PX_PER_SEC).ln())
            .clamp(0.0, 1.0)
    }

    pub fn set_zoom_ratio(&mut self, ratio: f32) {
        if !ratio.is_finite() || self.view.px_per_sec <= 0.0 || !self.view.px_per_sec.is_finite() {
            return;
        }
        let px_per_sec =
            MIN_PX_PER_SEC * (MAX_PX_PER_SEC / MIN_PX_PER_SEC).powf(ratio.clamp(0.0, 1.0));
        let factor = px_per_sec / self.view.px_per_sec;
        let anchor_us = self.zoom_anchor_us();
        self.view.zoom_about(anchor_us, factor);
    }

    pub fn can_group_selection(&self) -> bool {
        let project = self.engine.project();
        let clips: Vec<&Clip> = self
            .selected_clips
            .iter()
            .filter(|id| id.as_str() != BGM_CLIP_ID)
            .filter_map(|id| project.find_clip(id))
            .collect();
        if clips.len() < 2 {
            return false;
        }
        let first_group = clips[0].adjust.group_id.as_ref();
        first_group.is_none()
            || clips
                .iter()
                .any(|clip| clip.adjust.group_id.as_ref() != first_group)
    }

    pub fn can_unlink_selection(&self) -> bool {
        let project = self.engine.project();
        self.selected_clips.iter().any(|id| {
            if id == BGM_CLIP_ID {
                return false;
            }
            if clip_is_linked_or_grouped(&project, id) {
                return true;
            }
            project.tracks.iter().any(|track| {
                track.kind == TrackKind::Video
                    && !track.locked
                    && track.clips.iter().any(|clip| {
                        clip.id == *id
                            && !clip.audio_muted
                            && clip
                                .asset_id
                                .as_ref()
                                .is_some_and(|aid| self.engine.has_embedded_audio(aid))
                    })
            })
        })
    }

    pub fn group_selection(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<EntityId> = self
            .selected_clips
            .iter()
            .filter(|id| id.as_str() != BGM_CLIP_ID)
            .cloned()
            .collect();
        let result = self.engine.group_clips(&ids);
        if self.report("Group Clips", result).is_some() {
            let project = self.engine.committed_project();
            if let Some(first) = ids.first() {
                self.select_clips(clip_link_group(&project, first));
            }
            let loc = self.locale();
            let detail = if loc == UiLocale::Ko {
                format!("클립 {}개를 그룹으로 묶었습니다", self.selected_clips.len())
            } else {
                format!("{} clips grouped", self.selected_clips.len())
            };
            self.toast(i18n::pick(loc, "Grouped", "그룹 지정됨"), detail, false);
        }
        cx.notify();
    }

    pub fn ungroup_selection(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<EntityId> = self
            .selected_clips
            .iter()
            .filter(|id| id.as_str() != BGM_CLIP_ID)
            .cloned()
            .collect();
        let result = self.engine.unlink_clips(&ids);
        if let Some(updated) = self.report("Unlink / Ungroup", result) {
            if let Some(first) = updated.first() {
                self.select_clips(vec![first.clone()]);
            }
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Unlinked", "연결 해제됨"),
                i18n::pick(
                    loc,
                    "Clips can now be edited independently",
                    "이제 클립을 개별적으로 편집할 수 있습니다",
                ),
                false,
            );
        }
        cx.notify();
    }

    pub fn toggle_link_selection(&mut self, cx: &mut Context<Self>) {
        if self.can_group_selection() {
            self.group_selection(cx);
        } else if self.can_unlink_selection() {
            self.ungroup_selection(cx);
        }
    }

    pub fn show_linked_audio(&mut self, clip_id: &EntityId, cx: &mut Context<Self>) {
        let result = self.engine.show_linked_audio(clip_id);
        if self.report("Show Linked Audio", result).is_some() {
            let project = self.engine.committed_project();
            self.select_clips(if self.follows_links {
                clip_link_group(&project, clip_id)
            } else {
                vec![linked_audio_id(clip_id)]
            });
        }
        cx.notify();
    }

    pub fn open_source(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        let result = self.engine.open_source_monitor(asset_id);
        if self.report("Source", result).is_some() {
            self.pinned_source_asset = Some(asset_id.clone());
            self.selected_asset = Some(asset_id.clone());
            self.focused_panel = PanelId::Monitor;
            self.in_us = None;
            self.out_us = None;
            self.sync_loop_range();
        }
        cx.notify();
    }

    pub fn show_program_monitor(&mut self, cx: &mut Context<Self>) {
        if !self.is_source_open() {
            return;
        }
        self.engine.close_source_monitor();
        self.in_us = None;
        self.out_us = None;
        self.sync_loop_range();
        cx.notify();
    }

    pub fn close_source(&mut self, cx: &mut Context<Self>) {
        self.pinned_source_asset = None;
        self.engine.close_source_monitor();
        self.in_us = None;
        self.out_us = None;
        self.sync_loop_range();
        cx.notify();
    }

    pub fn open_clip_source(&mut self, clip_id: &EntityId, cx: &mut Context<Self>) {
        let project = self.engine.project();
        let Some(clip) = project.find_clip(clip_id) else {
            return;
        };
        let Some(asset_id) = clip.asset_id.clone() else {
            return;
        };
        let source_us = source_us_at(
            clip,
            self.playhead_us()
                .saturating_sub(clip.timeline_start_us)
                .min(clip.duration_us),
        );
        let target_us = if source_us.is_finite() {
            source_us.max(0.0).round() as TimeUs
        } else {
            clip.source_in_us
        };
        self.open_source(&asset_id, cx);
        self.scrub_to(target_us);
    }

    pub fn insert_source(&mut self, cx: &mut Context<Self>) {
        let Some(asset_id) = self.engine.source_asset() else {
            return;
        };
        let range = self.marked_range();
        let at_us = snap_to_frame(
            self.engine.program_time_us(),
            self.engine.project().meta.fps,
        );
        self.place_asset(&asset_id, None, at_us, range, cx);
    }

    pub fn place_asset(
        &mut self,
        asset_id: &EntityId,
        track_id: Option<&EntityId>,
        at_us: TimeUs,
        source: Option<TimeRangeUs>,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.committed_project();
        let asset_kind = project.assets.get(asset_id).map(|a| a.kind);
        let fallback_target = match asset_kind {
            Some(MediaKind::Audio) => self.effective_target_audio_track(&project),
            Some(_) => self.effective_target_video_track(&project),
            None => None,
        };
        let resolved_track = track_id.cloned().or(fallback_target);
        let bgm_lane = bgm_track(&project);
        let is_bgm_lane =
            resolved_track.is_some() && bgm_lane.map(|track| &track.id) == resolved_track.as_ref();
        let goes_to_music_lane = asset_kind == Some(MediaKind::Audio)
            && project.audio_sync.bgm_asset_id.is_none()
            && is_bgm_lane
            && source.is_none()
            && bgm_lane.is_some_and(|track| track.clips.is_empty())
            && project
                .tracks
                .iter()
                .filter(|track| track.kind == TrackKind::Audio)
                .count()
                > 1;
        if goes_to_music_lane {
            self.set_bgm_at(asset_id, at_us, cx);
            return;
        }
        let was_empty = project.timeline_end_us() == 0;
        let result = if is_bgm_lane && asset_kind == Some(MediaKind::Audio) {
            self.engine
                .place_asset_on_track(asset_id, resolved_track.as_ref(), at_us, source)
        } else {
            self.engine.place_asset_with_linked_audio(
                asset_id,
                resolved_track.as_ref(),
                at_us,
                source,
            )
        };
        if let Some(clip_id) = self.report("Insert", result) {
            let updated = self.engine.committed_project();
            let picked = if self.follows_links {
                clip_link_group(&updated, &clip_id)
            } else {
                vec![clip_id]
            };
            self.select_clips(picked);
            if was_empty {
                self.has_fitted = false;
            }
        }
        cx.notify();
    }

    pub fn append_asset(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        let project = self.engine.committed_project();
        let target_id = match project.assets.get(asset_id).map(|a| a.kind) {
            Some(MediaKind::Audio) => self.effective_target_audio_track(&project),
            _ => self.effective_target_video_track(&project),
        };
        let end_us = target_id
            .as_ref()
            .and_then(|id| project.tracks.iter().find(|t| t.id == *id))
            .or_else(|| primary_video_track(&project))
            .and_then(|track| track.clips.iter().map(Clip::end_us).max())
            .unwrap_or(0);
        self.place_asset(asset_id, target_id.as_ref(), end_us, None, cx);
    }

    pub fn place_assets_batch(
        &mut self,
        asset_ids: &[EntityId],
        track_id: Option<&EntityId>,
        start_us: TimeUs,
        cx: &mut Context<Self>,
    ) {
        let mut cursor = start_us;
        for id in asset_ids {
            let duration_us = self
                .engine
                .committed_project()
                .assets
                .get(id)
                .map_or(0, |a| a.duration_us);
            self.place_asset(id, track_id, cursor, None, cx);
            cursor = cursor.saturating_add(duration_us);
        }
    }

    pub fn append_assets_batch(&mut self, asset_ids: &[EntityId], cx: &mut Context<Self>) {
        for id in asset_ids {
            self.append_asset(id, cx);
        }
    }

    pub fn import_files(
        &mut self,
        paths: Vec<PathBuf>,
        target: ImportTarget,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if self.busy.is_some() {
            self.pending_imports.push((paths, target));
            cx.notify();
            return;
        }
        let first_name = paths
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.ingest_progress = Some(IngestHudState {
            total: paths.len() as u32,
            completed: 0,
            current_name: first_name,
        });
        self.busy = Some(if paths.len() == 1 {
            "Importing 1 file".to_string()
        } else {
            format!("Importing {} files", paths.len())
        });
        let doc_id = self.engine.project().meta.id.clone();
        let doc_epoch = self.document_epoch;
        let engine = self.engine.clone();
        let work = cx.background_spawn(async move {
            let expanded = expand_import_paths(paths);
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            engine.ingest_files(expanded, false)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.is_same_document(&doc_id, doc_epoch) {
                    return;
                }
                ws.busy = None;
                ws.ingest_progress = None;
                if let Some(assets) = ws.report("Import", result) {
                    let ids: Vec<EntityId> = assets.iter().map(|a| a.id.clone()).collect();
                    ws.selected_asset = ids.last().cloned();
                    ws.selected_assets = ids;
                    let mut cursor = match &target {
                        ImportTarget::Track(_, at_us) => Some(*at_us),
                        _ => None,
                    };
                    for asset in &assets {
                        let project = ws.engine.committed_project();
                        let is_music = project.audio_sync.bgm_asset_id.as_ref() == Some(&asset.id);
                        match &target {
                            ImportTarget::Bin => {}
                            ImportTarget::KillClip if asset.kind == MediaKind::Video => {
                                let _ = ws.engine.set_asset_role(&asset.id, ClipRole::KillClip);
                            }
                            ImportTarget::FootageClip if asset.kind == MediaKind::Video => {
                                let _ = ws.engine.set_asset_role(&asset.id, ClipRole::FootageClip);
                            }
                            ImportTarget::BgmMusic if asset.kind == MediaKind::Audio => {
                                ws.set_bgm(&asset.id, cx);
                            }
                            ImportTarget::KillClip
                            | ImportTarget::FootageClip
                            | ImportTarget::BgmMusic => {}
                            ImportTarget::Track(track_id, _) if is_music => {
                                let at_us = cursor.unwrap_or(0);
                                let bgm_id = bgm_track(&project).map(|t| &t.id);
                                if track_id.is_none() || track_id.as_ref() == bgm_id {
                                    if at_us > 0 {
                                        let _ = ws.engine.edit_timeline(
                                            "Move Music",
                                            false,
                                            false,
                                            |timeline| timeline.move_bgm(at_us),
                                        );
                                    }
                                } else {
                                    ws.clear_bgm(cx);
                                    ws.place_asset(&asset.id, track_id.as_ref(), at_us, None, cx);
                                }
                                cursor = Some(at_us.saturating_add(asset.duration_us));
                            }
                            _ if is_music => {}
                            ImportTarget::Sequence => ws.append_asset(&asset.id, cx),
                            ImportTarget::Track(track_id, _) => {
                                let at_us = cursor.unwrap_or(0);
                                ws.place_asset(&asset.id, track_id.as_ref(), at_us, None, cx);
                                cursor = Some(at_us.saturating_add(asset.duration_us));
                            }
                        }
                    }
                }
                if let Some((next_paths, next_target)) = ws.pending_imports.first().cloned() {
                    ws.pending_imports.remove(0);
                    ws.import_files(next_paths, next_target, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn import_dialog(
        &mut self,
        target: ImportTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pick_paths(
            "Import media",
            true,
            true,
            window,
            cx,
            move |ws, paths, _, cx| {
                ws.import_files(paths, target, cx);
            },
        );
    }

    fn pick_paths(
        &mut self,
        prompt: &'static str,
        picks_files: bool,
        is_multiple: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: picks_files,
            directories: !picks_files,
            multiple: is_multiple,
            prompt: Some(SharedString::from(prompt)),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && !paths.is_empty()
            {
                let _ = this.update_in(cx, |ws, window, cx| then(ws, paths, window, cx));
            }
        })
        .detach();
    }

    pub fn begin_rename_asset(
        &mut self,
        asset_id: &EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.project();
        let Some(asset) = project.assets.get(asset_id) else {
            return;
        };
        self.renaming_asset = Some(asset_id.clone());
        self.select_single_asset(asset_id.clone());
        self.browser_tab = BrowserTab::Project;
        let current = asset.name.clone();
        self.rename_input.update(cx, |input, cx| {
            input.set_value(current, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    pub fn commit_rename_asset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asset_id) = self.renaming_asset.take() else {
            return;
        };
        let next = self.rename_input.read(cx).value().trim().to_string();
        if !next.is_empty() {
            let current = self
                .engine
                .project()
                .assets
                .get(&asset_id)
                .map(|a| a.name.clone());
            if current.as_deref() != Some(next.as_str()) {
                let result = self.engine.rename_asset(&asset_id, next);
                self.report("Rename Media", result);
            }
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn cancel_rename_asset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming_asset.take().is_some() {
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
    }

    pub fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focused_panel == PanelId::Browser
            && let Some(asset_id) = self.selected_asset.clone()
        {
            self.begin_rename_asset(&asset_id, window, cx);
        }
    }

    pub fn submit_browser_youtube(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_url = !self.youtube_url.read(cx).value().trim().is_empty();
        if self.modal != Some(Modal::YoutubeBgm) {
            self.open_modal(Modal::YoutubeBgm, window, cx);
        }
        if has_url {
            self.check_youtube(cx);
        }
    }

    pub fn remove_asset(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        self.remove_assets(std::slice::from_ref(asset_id), cx);
    }

    pub fn remove_assets(&mut self, asset_ids: &[EntityId], cx: &mut Context<Self>) {
        if asset_ids.is_empty() {
            return;
        }
        let result = self.engine.remove_assets(asset_ids);
        if self.report("Remove Media", result).is_some() {
            let closes_source = self
                .engine
                .source_asset()
                .is_some_and(|id| asset_ids.contains(&id))
                || self
                    .pinned_source_asset
                    .as_ref()
                    .is_some_and(|id| asset_ids.contains(id));
            if closes_source {
                self.close_source(cx);
            }
            if self
                .renaming_asset
                .as_ref()
                .is_some_and(|id| asset_ids.contains(id))
            {
                self.renaming_asset = None;
            }
            self.selected_assets.retain(|id| !asset_ids.contains(id));
            if self
                .selected_asset
                .as_ref()
                .is_some_and(|id| asset_ids.contains(id))
            {
                self.selected_asset = self.selected_assets.last().cloned();
            }
        }
        cx.notify();
    }

    pub fn convert_to_cfr(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        if self.proxy_progress.contains_key(asset_id) {
            return;
        }
        self.proxy_progress.insert(asset_id.clone(), 0.0);
        let doc_id = self.engine.project().meta.id.clone();
        let doc_epoch = self.document_epoch;
        let engine = self.engine.clone();
        let id = asset_id.clone();
        let work = cx.background_spawn(async move { engine.rebuild_proxy(&id) });
        let id = asset_id.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.is_same_document(&doc_id, doc_epoch) {
                    return;
                }
                ws.proxy_progress.remove(&id);
                if ws.report("Convert to CFR", result).is_some() {
                    let loc = ws.locale();
                    ws.toast(
                        i18n::pick(loc, "Convert to CFR", "CFR 변환 완료"),
                        i18n::pick(
                            loc,
                            "The constant frame rate proxy is in use",
                            "고정 프레임률 프록시가 활성화되었습니다",
                        ),
                        false,
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn tag_asset(
        &mut self,
        asset_id: &EntityId,
        profile: Option<GameProfile>,
        cx: &mut Context<Self>,
    ) {
        let result = self.engine.set_asset_tag(asset_id, profile);
        self.report("Tag Media", result);
        cx.notify();
    }

    pub fn set_asset_role(&mut self, asset_id: &EntityId, role: ClipRole, cx: &mut Context<Self>) {
        let result = self.engine.set_asset_role(asset_id, role);
        self.report("Clip Role", result);
        cx.notify();
    }

    pub fn sync_input_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loc = self.locale();
        let search_ph = i18n::pick(loc, "Search media...", "미디어 검색...");
        self.search
            .update(cx, |input, cx| input.set_placeholder(search_ph, window, cx));
        let rename_ph = i18n::pick(loc, "Media name", "미디어 이름");
        self.rename_input
            .update(cx, |input, cx| input.set_placeholder(rename_ph, window, cx));
        let director_ph = i18n::pick(
            loc,
            "e.g. Freeze-Whip with 300deg motion blur on all clips",
            "예: 전 클립 Freeze-Whip에 300도 모션 블러",
        );
        self.director_input.update(cx, |input, cx| {
            input.set_placeholder(director_ph, window, cx)
        });
        let export_ph = i18n::pick(loc, "File name", "파일 이름");
        self.export
            .name
            .update(cx, |input, cx| input.set_placeholder(export_ph, window, cx));
        let seq_ph = i18n::pick(loc, "Project name", "프로젝트 이름");
        self.sequence_form
            .name
            .update(cx, |input, cx| input.set_placeholder(seq_ph, window, cx));
    }

    pub fn set_locale(&mut self, locale: UiLocale, window: &mut Window, cx: &mut Context<Self>) {
        self.preferences.locale = locale;
        self.save_preferences(cx);
        let _ = self.engine.set_project_locale(locale);
        self.sync_input_placeholders(window, cx);
        cx.notify();
    }

    pub fn toggle_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if self.locale() == UiLocale::Ko {
            UiLocale::En
        } else {
            UiLocale::Ko
        };
        self.set_locale(next, window, cx);
    }

    pub fn set_output_aspect(&mut self, aspect: OutputAspect, cx: &mut Context<Self>) {
        let result = self.engine.set_output_aspect(aspect);
        if let Some(project) = self.report("Output Aspect", result) {
            self.export.width = project.meta.width;
            self.export.height = project.meta.height;
            self.export.fill_frame = aspect == OutputAspect::Vertical9x16;
            self.sequence_form.width = project.meta.width;
            self.sequence_form.height = project.meta.height;
        }
        cx.notify();
    }

    pub fn toggle_output_aspect(&mut self, cx: &mut Context<Self>) {
        let next = match self.output_aspect() {
            OutputAspect::Landscape16x9 => OutputAspect::Vertical9x16,
            OutputAspect::Vertical9x16 => OutputAspect::Landscape16x9,
        };
        self.set_output_aspect(next, cx);
    }

    pub fn auto_twixtor_spec(&self) -> AiRoughCutSpec {
        AiRoughCutSpec {
            twixtor_depth: self.twixtor_depth.clamp(0.0, 1.0),
            whip_snap: self.whip_snap.clamp(0.0, 1.0),
            footage_mix: self.footage_mix.clamp(0.0, 1.0),
            impact_intensity: self.impact_intensity.clamp(0.0, 1.0),
            auto_trim_bgm: self.auto_trim_bgm,
            sfx_punch_gain: if self.sfx_punch_enabled { 0.75 } else { 0.0 },
            game_profile: self.media_filter.clone(),
            ..AiRoughCutSpec::default()
        }
    }

    pub fn run_auto_twixtor(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let loc = self.locale();
        let has_video = self
            .engine
            .project()
            .assets
            .values()
            .any(|a| a.kind == MediaKind::Video);
        if !has_video {
            self.toast(
                i18n::t(loc, StrKey::AutoTwixtorBtn),
                i18n::t(loc, StrKey::ImportFirstWarning),
                true,
            );
            cx.notify();
            return;
        }
        let spec = self.auto_twixtor_spec();
        if self.engine.has_uncached_auto_twixtor_scans(&spec) {
            self.busy = Some(i18n::t(loc, StrKey::AutoTwixtorBtn).to_string());
            let doc_id = self.engine.project().meta.id.clone();
            let doc_epoch = self.document_epoch;
            let engine = self.engine.clone();
            let work =
                cx.background_spawn(async move { engine.run_auto_twixtor_choreography(spec) });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |ws, cx| {
                    if !ws.is_same_document(&doc_id, doc_epoch) {
                        return;
                    }
                    ws.busy = None;
                    let loc = ws.locale();
                    if let Some(plan) = ws.report(i18n::t(loc, StrKey::AutoTwixtorBtn), result) {
                        if let Some(first) = plan.placements.first() {
                            ws.select_clips(vec![first.clip_id.clone()]);
                        }
                        ws.selected_keyframes.clear();
                        ws.toast(
                            i18n::t(loc, StrKey::AutoTwixtorBtn),
                            i18n::fmt_assembled(loc, plan.rough_cut.clip_count),
                            false,
                        );
                        ws.fit_timeline(cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let result = self.engine.run_auto_twixtor_choreography(spec);
        if let Some(plan) = self.report(i18n::t(loc, StrKey::AutoTwixtorBtn), result) {
            if let Some(first) = plan.placements.first() {
                self.select_clips(vec![first.clip_id.clone()]);
            }
            self.selected_keyframes.clear();
            self.toast(
                i18n::t(loc, StrKey::AutoTwixtorBtn),
                i18n::fmt_assembled(loc, plan.rough_cut.clip_count),
                false,
            );
            self.fit_timeline(cx);
        }
        cx.notify();
    }

    pub fn update_twixtor_macro(
        &mut self,
        which: u8,
        value_pct: f32,
        is_preview: bool,
        cx: &mut Context<Self>,
    ) {
        if !value_pct.is_finite() {
            return;
        }
        let normalized = (value_pct / 100.0).clamp(0.0, 1.0);
        match which {
            0 => self.twixtor_depth = normalized,
            1 => self.whip_snap = normalized,
            2 => self.footage_mix = normalized,
            _ => self.impact_intensity = normalized,
        }
        let has_video = self
            .engine
            .project()
            .assets
            .values()
            .any(|a| a.kind == MediaKind::Video);
        if has_video {
            if is_preview {
                let _ = self
                    .engine
                    .preview_auto_twixtor_choreography(self.auto_twixtor_spec());
            } else {
                self.run_auto_twixtor(cx);
                return;
            }
        }
        cx.notify();
    }

    pub fn toggle_auto_trim_bgm(&mut self, cx: &mut Context<Self>) {
        self.auto_trim_bgm = !self.auto_trim_bgm;
        let has_video = self
            .engine
            .project()
            .assets
            .values()
            .any(|a| a.kind == MediaKind::Video);
        if has_video {
            self.run_auto_twixtor(cx);
            return;
        }
        cx.notify();
    }

    pub fn toggle_sfx_punch(&mut self, cx: &mut Context<Self>) {
        self.sfx_punch_enabled = !self.sfx_punch_enabled;
        let gain = if self.sfx_punch_enabled { 0.75 } else { 0.0 };
        let _ = self.engine.edit_beats("SFX Punch", false, |beats| {
            beats.sfx_punch_gain = gain;
        });
        cx.notify();
    }

    pub fn scan_highlights(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let project = self.engine.project();
        let profile = project
            .assets
            .get(asset_id)
            .and_then(|asset| asset.game_profile.clone())
            .or_else(|| self.media_filter.clone())
            .unwrap_or(GameProfile::Valorant);
        self.busy = Some(
            i18n::pick(self.locale(), "Scanning for kills", "킬 하이라이트 스캔 중").to_string(),
        );
        let doc_id = project.meta.id.clone();
        let doc_epoch = self.document_epoch;
        let engine = self.engine.clone();
        let asset_id = asset_id.clone();
        let work = cx.background_spawn(async move {
            engine.scan_asset_highlights(&asset_id, profile).map(drop)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.is_same_document(&doc_id, doc_epoch) {
                    return;
                }
                ws.busy = None;
                ws.report("Kill Scan", result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn auto_rough_cut(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy =
            Some(i18n::pick(self.locale(), "Building a rough cut", "러프 컷 조립 중").to_string());
        let doc_id = self.engine.project().meta.id.clone();
        let doc_epoch = self.document_epoch;
        let engine = self.engine.clone();
        let work = cx.background_spawn(async move {
            engine.run_ai_rough_cut(AiRoughCutSpec::default()).map(drop)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.is_same_document(&doc_id, doc_epoch) {
                    return;
                }
                ws.busy = None;
                ws.report("Rough Cut", result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn swap_variant(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(clip) = self.selected_video_clip() {
            let result = self.engine.swap_clip_variant(&clip.id, index);
            self.report("Alternate Take", result);
        }
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.cancel_gesture(cx);
        self.engine.undo();
        cx.notify();
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.cancel_gesture(cx);
        self.engine.redo();
        cx.notify();
    }

    pub fn save_snapshot(&mut self, cx: &mut Context<Self>) {
        let result = self.engine.create_backup_now();
        if let Some(backup) = self.report("Save Snapshot", result) {
            self.toast(
                i18n::pick(self.locale(), "Snapshot saved", "스냅샷 저장됨"),
                backup.filename,
                false,
            );
        }
        cx.notify();
    }

    pub fn open_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from("Open .vproj project")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.first()
            {
                let _ = this.update_in(cx, |ws, window, cx| ws.open_project(path, window, cx));
            }
        })
        .detach();
    }

    pub fn compact_project_package(&mut self, cx: &mut Context<Self>) {
        let result = self.engine.compact_project();
        if let Some(freed) = self.report("Optimize Package", result) {
            let loc = self.locale();
            let size = crate::format::format_bytes(freed);
            let detail = if loc == UiLocale::Ko {
                format!("{size} 정리됨")
            } else {
                format!("Freed {size}")
            };
            self.toast(
                i18n::pick(loc, "Package optimized", "패키지 최적화 완료"),
                detail,
                false,
            );
        }
        cx.notify();
    }

    pub fn open_project(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_playback(cx);
        let result = self.engine.open_project(path);
        if self.report("Open Project", result).is_some() {
            self.preferences = self.engine.load_preferences();
            let export_stem = file_stem(&self.engine.project().meta.name);
            self.export
                .name
                .update(cx, |input, cx| input.set_value(export_stem, window, cx));
            self.close_modal(window, cx);
        }
        cx.notify();
    }

    pub fn create_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.sequence_form.name.read(cx).value().trim().to_string();
        let stem = file_stem(&name);
        let root = if self.preferences.default_project_dir.trim().is_empty() {
            self.engine.default_output_dir()
        } else {
            PathBuf::from(self.preferences.default_project_dir.trim())
        };
        let mut path = root.join(format!("{stem}.vproj"));
        let mut copy = 2u32;
        while path.exists() && copy <= 10_000 {
            path = root.join(format!("{stem} {copy}.vproj"));
            copy += 1;
        }
        let result = std::fs::create_dir_all(&root)
            .map_err(|err| err.to_string())
            .and_then(|()| {
                self.engine.create_project(
                    if name.is_empty() { &stem } else { &name },
                    &path,
                    self.sequence_form.width,
                    self.sequence_form.height,
                    self.sequence_form.fps,
                )
            });
        if self.report("New Project", result).is_some() {
            self.preferences = self.engine.load_preferences();
            let export_stem = file_stem(&self.engine.project().meta.name);
            self.export
                .name
                .update(cx, |input, cx| input.set_value(export_stem, window, cx));
            self.close_modal(window, cx);
        }
        cx.notify();
    }

    pub fn save_project_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let patch = ProjectSettingsPatch {
            name: self.sequence_form.name.read(cx).value().trim().to_string(),
            width: self.sequence_form.width,
            height: self.sequence_form.height,
            fps: self.sequence_form.fps,
            bgm_bpm: self.sequence_form.bpm,
        };
        let result = self.engine.update_project_settings(patch);
        if self.report("Project Settings", result).is_some() {
            self.close_modal(window, cx);
        }
        cx.notify();
    }

    pub fn pick_lut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_paths(
            "Choose a .cube LUT",
            true,
            false,
            window,
            cx,
            |ws, paths, _, cx| {
                let name = paths[0]
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                let result = ws.engine.set_project_lut(LutConfig {
                    enabled: true,
                    name,
                    path: Some(paths[0].to_string_lossy().into_owned()),
                    intensity: 1.0,
                });
                ws.report("LUT", result);
                cx.notify();
            },
        );
    }

    pub fn relink_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_paths(
            "Choose the folder that holds the media",
            false,
            false,
            window,
            cx,
            |ws, paths, _, cx| {
                if ws.busy.is_some() {
                    return;
                }
                let dir = paths[0].clone();
                let doc_id = ws.engine.project().meta.id.clone();
                let doc_epoch = ws.document_epoch;
                let engine = ws.engine.clone();
                ws.busy = Some(
                    i18n::pick(ws.locale(), "Relinking media", "미디어 다시 연결 중").to_string(),
                );
                let work =
                    cx.background_spawn(async move { engine.relink_offline_directory(&dir) });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |ws, cx| {
                        if !ws.is_same_document(&doc_id, doc_epoch) {
                            return;
                        }
                        ws.busy = None;
                        if let Some(count) = ws.report("Relink Media", result) {
                            let loc = ws.locale();
                            let detail = if loc == UiLocale::Ko {
                                format!("파일 {count}개를 다시 연결했습니다")
                            } else {
                                format!("{count} files relinked")
                            };
                            ws.toast(
                                i18n::pick(loc, "Relink Media", "미디어 재연결"),
                                detail,
                                false,
                            );
                        }
                        cx.notify();
                    });
                })
                .detach();
                cx.notify();
            },
        );
    }

    pub fn choose_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_paths(
            "Choose the project folder",
            false,
            false,
            window,
            cx,
            |ws, paths, _, cx| {
                ws.preferences.default_project_dir = paths[0].to_string_lossy().into_owned();
                ws.save_preferences(cx);
            },
        );
    }

    pub fn save_preferences(&mut self, cx: &mut Context<Self>) {
        let result = self.engine.save_preferences(self.preferences.clone());
        if let Some(saved) = self.report("Preferences", result) {
            self.preferences = saved;
        }
        cx.notify();
    }

    pub fn export_extension(&self) -> &'static str {
        if self.export.codec == ExportCodec::ProRes {
            "mov"
        } else {
            "mp4"
        }
    }

    pub fn export_path(&self, cx: &gpui_kit::App) -> PathBuf {
        let typed = self.export.name.read(cx).value().to_string();
        let trimmed = typed.trim();
        let lower = trimmed.to_ascii_lowercase();
        let without_ext = if lower.ends_with(".mp4") || lower.ends_with(".mov") {
            &trimmed[..trimmed.len() - 4]
        } else {
            trimmed
        };
        let stem = file_stem(without_ext);
        self.export
            .directory
            .join(format!("{stem}.{}", self.export_extension()))
    }

    pub fn export_request(&self, cx: &gpui_kit::App) -> ExportRequest {
        ExportRequest {
            output_path: self.export_path(cx).to_string_lossy().into_owned(),
            width: self.export.width,
            height: self.export.height,
            fps: self.export.fps,
            codec: self.export.codec,
            quality: self.export.quality,
            use_rife: self.export.use_rife,
            motion_blur_samples: self.export.samples,
            include_audio: self.export.include_audio,
            range: self.marked_range().filter(|_| self.export.uses_range),
            fill_frame: self.export.fill_frame,
        }
    }

    pub fn browse_export_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.export_path(cx);
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&self.export.directory, Some(&file_name));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = receiver.await {
                let _ = this.update_in(cx, |ws, window, cx| {
                    if let (Some(directory), Some(stem)) = (path.parent(), path.file_stem()) {
                        ws.export.directory = directory.to_path_buf();
                        let stem = stem.to_string_lossy().into_owned();
                        ws.export
                            .name
                            .update(cx, |input, cx| input.set_value(stem, window, cx));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn start_export(&mut self, cx: &mut Context<Self>) {
        if self.export_run.is_active {
            return;
        }
        let request = self.export_request(cx);
        self.stop_playback(cx);
        self.export_run = ExportRun {
            is_active: true,
            ..ExportRun::default()
        };
        self.engine.start_export_async(request);
        cx.notify();
    }

    pub fn export_fcpxml_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = file_stem(&self.engine.project().meta.name);
        let receiver =
            cx.prompt_for_new_path(&self.export.directory, Some(&format!("{name}.fcpxml")));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = receiver.await {
                let _ = this.update_in(cx, |ws, _, cx| {
                    let result = ws.engine.export_fcpxml(&path);
                    if ws.report("Export FCPXML", result).is_some() {
                        ws.toast(
                            i18n::pick(ws.locale(), "Export FCPXML", "FCPXML 내보내기"),
                            path.to_string_lossy(),
                            false,
                        );
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn preview_director(&mut self, prompt: &str, cx: &mut Context<Self>) {
        if self.modal != Some(crate::state::Modal::Director) {
            return;
        }
        if prompt.trim().is_empty() {
            self.director_proposal = None;
            self.engine.clear_preview();
        } else {
            let proposal = self
                .engine
                .compile_director_prompt(prompt, &self.selected_clips);
            self.engine.preview_director_proposal(&proposal);
            self.director_proposal = Some(proposal);
        }
        cx.notify();
    }

    pub fn commit_director(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(proposal) = self.director_proposal.take() else {
            return;
        };
        if proposal.operations.is_empty() {
            let loc = self.locale();
            self.toast(
                i18n::t(loc, StrKey::AiDirectorTitle),
                i18n::pick(loc, "Nothing to change", "변경할 항목이 없습니다"),
                true,
            );
            self.director_proposal = Some(proposal);
            cx.notify();
            return;
        }
        let result = self.engine.commit_director_proposal(&proposal);
        self.report("AI Director", result);
        self.close_modal(window, cx);
    }

    pub fn check_youtube(&mut self, cx: &mut Context<Self>) {
        let is_importing = self.youtube_status.as_ref().is_some_and(|s| s.0)
            || self.engine.is_youtube_import_active();
        let url = self.youtube_url.read(cx).value().trim().to_string();
        if url.is_empty() || self.busy.is_some() || is_importing {
            return;
        }
        self.busy =
            Some(i18n::pick(self.locale(), "Checking the link", "링크 확인 중").to_string());
        let doc_id = self.engine.project().meta.id.clone();
        let doc_epoch = self.document_epoch;
        let engine = self.engine.clone();
        let work = cx.background_spawn(async move { engine.fetch_youtube_info(&url) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.is_same_document(&doc_id, doc_epoch) {
                    return;
                }
                ws.busy = None;
                ws.youtube_status = None;
                if let Some(info) = ws.report("YouTube", result) {
                    ws.youtube_range = [0.0, info.duration_secs as f32];
                    ws.youtube_info = Some(info);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn import_youtube(&mut self, cx: &mut Context<Self>) {
        if self.youtube_status.as_ref().is_some_and(|s| s.0)
            || self.engine.is_youtube_import_active()
            || self.busy.is_some()
        {
            return;
        }
        let url = self.youtube_url.read(cx).value().trim().to_string();
        if url.is_empty() {
            return;
        }
        let whole = self
            .youtube_info
            .as_ref()
            .map_or(0.0, |info| info.duration_secs as f32);
        let [start, end] = self.youtube_range;
        let start_opt = (start.is_finite() && start > 0.0).then_some(start);
        let end_opt =
            (start.is_finite() && end.is_finite() && end > start && end < whole).then_some(end);
        if !self
            .engine
            .import_youtube_bgm_async(url, start_opt, end_opt)
        {
            return;
        }
        self.youtube_status = Some((true, 0.0, "Starting...".to_string()));
        cx.notify();
    }
}

fn is_sound_effect(asset: &vel_schema::MediaAsset) -> bool {
    asset.kind == MediaKind::Audio
}

fn expand_import_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if path.is_file() {
            out.push(path);
        } else if path.is_dir() {
            collect_media_files_recursive(&path, &mut out);
        }
    }
    out
}

fn collect_media_files_recursive(root: &Path, out: &mut Vec<PathBuf>) {
    const MAX_IMPORT_DEPTH: usize = 16;
    const MAX_IMPORT_DIRS: usize = 4_096;
    const MAX_IMPORT_FILES: usize = 1_024;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited_dirs = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= MAX_IMPORT_FILES || visited_dirs >= MAX_IMPORT_DIRS {
            break;
        }
        visited_dirs += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<(PathBuf, std::fs::FileType)> = entries
            .filter_map(|e| {
                let entry = e.ok()?;
                let ft = entry.file_type().ok()?;
                Some((entry.path(), ft))
            })
            .collect();
        children.sort_by(|a, b| a.0.cmp(&b.0));
        let mut subdirs = Vec::new();
        for (path, ft) in children {
            if out.len() >= MAX_IMPORT_FILES {
                break;
            }
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < MAX_IMPORT_DEPTH
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| !n.starts_with('.'))
                {
                    subdirs.push((path, depth + 1));
                }
            } else if ft.is_file() && is_supported_media_file(&path) {
                out.push(path);
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
}

fn is_supported_media_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some(
            "mp4"
                | "mov"
                | "mkv"
                | "webm"
                | "avi"
                | "m4v"
                | "ts"
                | "m2ts"
                | "wav"
                | "mp3"
                | "flac"
                | "aac"
                | "m4a"
                | "ogg"
                | "opus"
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_import_paths_skips_symlinks_hidden_dirs_and_respects_depth() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path();
        std::fs::write(root.join("clip.mp4"), b"x").expect("write");
        std::fs::create_dir(root.join(".hidden")).expect("mkdir");
        std::fs::write(root.join(".hidden").join("skip.mp4"), b"x").expect("write");
        let sub = root.join("sub");
        std::fs::create_dir(&sub).expect("mkdir sub");
        std::fs::write(sub.join("bgm.wav"), b"x").expect("write");
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(root, sub.join("loop_back"));
        }
        let found = expand_import_paths(vec![root.to_path_buf()]);
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|p| p.ends_with("clip.mp4")));
        assert!(found.iter().any(|p| p.ends_with("bgm.wav")));
    }
}
