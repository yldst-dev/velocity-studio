use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use vel_audio::{
    AudioFormat, MIX_SAMPLE_RATE, MeterLevels, WaveformCache, analyze_audio_beats_with,
    analyze_song_structure, build_pre_drop_muffle_curves,
};
use vel_gpu::{StageStyle, StageView};
use vel_media::{StreamingVideoDecoder, transcode_proxy_with_progress};
use vel_project::{resolve_asset_path, verify_export_disk_space};
use vel_schema::{
    AudioBeatTrack, BeatDetectionConfig, BeatKind, BeatMarker, BeatSource, Clip, ClipMarker,
    ClipParam, ClipTransition, EntityId, ExportCodec, ExportEncoderOption, ExportPreflightDto,
    ExportQualityPreset, ExportRequest, GameProfile, MediaAsset, MediaKind, PlaybackQuality,
    PlaybackState, ProjectOp, ProjectSchema, ProxyStatus, Rational, TimeRangeUs, TimeUs, Track,
    TrackKind, TransitionKind, new_entity_id,
};

use crate::edit_ops::{
    DEFAULT_BEAT_TOLERANCE_US, Timeline, beat_times, bgm_track, clip_link_group, linked_audio_id,
    linked_parent_id, primary_video_track, sfx_track,
};
use crate::events::EngineEvent;
use crate::exporter::has_visible_video;
use crate::handle::{EngineHandle, clip_from_asset, mono_from_stereo};
use crate::state::{SourceMonitor, decode_asset_audio, index_cache_dir};
use crate::thumbnails::{Thumbnail, ThumbnailKey};

const SAME_MARKER_US: TimeUs = 10_000;
const ADJUSTMENT_DURATION_US: TimeUs = 2_000_000;
const PROGRESS_STEP: f32 = 1.0;

pub struct StereoWaveform {
    pub channels: [WaveformCache; 2],
}

pub struct ExportEstimate {
    pub duration_us: TimeUs,
    pub total_frames: u64,
    pub bytes: u64,
}

pub fn estimate_export(project: &ProjectSchema, request: &ExportRequest) -> ExportEstimate {
    let end_us = project.timeline_end_us();
    let duration_us = request
        .range
        .filter(|range| range.start_us < range.end_us.min(end_us))
        .map_or(end_us, |range| range.end_us.min(end_us) - range.start_us);
    let total_frames = request.fps.frame_count_for_us(duration_us);
    let bits_per_pixel = match (request.codec, request.quality) {
        (ExportCodec::ProRes, _) => 1.85,
        (_, ExportQualityPreset::Draft) => 0.08,
        (_, ExportQualityPreset::Balanced) => 0.16,
        (_, ExportQualityPreset::High) => 0.30,
        (_, ExportQualityPreset::VisuallyLossless) => 0.55,
    };
    let pixels = f64::from(request.width.max(16)) * f64::from(request.height.max(16));
    let raw_bytes = total_frames as f64 * pixels * bits_per_pixel / 8.0;
    let bytes = if raw_bytes.is_finite() && raw_bytes >= 0.0 {
        raw_bytes.min(u64::MAX as f64).round() as u64
    } else {
        0
    };
    ExportEstimate {
        duration_us,
        total_frames,
        bytes,
    }
}

pub fn audio_target_id(project: &ProjectSchema, clip_id: &EntityId) -> EntityId {
    let linked = linked_audio_id(clip_id);
    if project.find_clip(&linked).is_some() {
        return linked;
    }
    if let Some(clip) = project.find_clip(clip_id)
        && let Some(group_id) = clip.adjust.group_id.as_ref()
    {
        let mut grouped_audio = project
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Audio)
            .flat_map(|track| &track.clips)
            .filter(|other| {
                other.id != *clip_id && other.adjust.group_id.as_ref() == Some(group_id)
            });
        if let Some(first) = grouped_audio.next()
            && grouped_audio.next().is_none()
        {
            return first.id.clone();
        }
    }
    clip_id.clone()
}

fn track_accepts(track: &Track, kind: MediaKind) -> bool {
    !track.locked
        && match kind {
            MediaKind::Audio => track.kind == TrackKind::Audio,
            _ => track.kind == TrackKind::Video,
        }
}

fn resolve_linked_audio_track(
    project: &ProjectSchema,
) -> Option<(Option<(usize, Track)>, EntityId)> {
    let audio_indices: Vec<usize> = project
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.kind == TrackKind::Audio)
        .map(|(i, _)| i)
        .collect();
    let bgm_idx = audio_indices.first().copied();
    let sfx_idx = audio_indices
        .iter()
        .copied()
        .rev()
        .find(|&i| Some(i) != bgm_idx && ProjectSchema::is_sfx_named_track(&project.tracks[i]))
        .or_else(|| audio_indices.last().copied());
    if let Some(&idx) = audio_indices.iter().find(|&&i| {
        Some(i) != bgm_idx
            && !ProjectSchema::is_sfx_named_track(&project.tracks[i])
            && !project.tracks[i].locked
            && project.tracks[i].name == "Game Audio"
    }) {
        return Some((None, project.tracks[idx].id.clone()));
    }
    if let Some(&idx) = audio_indices.iter().find(|&&i| {
        Some(i) != bgm_idx
            && Some(i) != sfx_idx
            && !ProjectSchema::is_sfx_named_track(&project.tracks[i])
            && !project.tracks[i].locked
            && !project.tracks[i].clips.is_empty()
            && project.tracks[i]
                .clips
                .iter()
                .all(|clip| clip.id.ends_with("-audio"))
    }) {
        return Some((None, project.tracks[idx].id.clone()));
    }
    let insert_at = sfx_idx
        .filter(|&last| Some(last) != bgm_idx)
        .unwrap_or(project.tracks.len());
    let track = Track::new("Game Audio", TrackKind::Audio);
    let id = track.id.clone();
    Some((Some((insert_at, track)), id))
}

fn resolve_sfx_audio_track(
    project: &ProjectSchema,
    requested: Option<&EntityId>,
    allow_virtual_bgm: bool,
) -> Option<(Option<(usize, Track)>, EntityId)> {
    let bgm_id = bgm_track(project).map(|t| &t.id);
    let has_bgm = project.audio_sync.bgm_asset_id.is_some();
    let blocks_bgm = has_bgm && !project.audio_sync.uses_track_clips && !allow_virtual_bgm;
    if let Some(track) = requested
        .and_then(|id| project.tracks.iter().find(|t| t.id == *id))
        .filter(|t| track_accepts(t, MediaKind::Audio))
        .filter(|t| !(blocks_bgm && Some(&t.id) == bgm_id))
    {
        return Some((None, track.id.clone()));
    }
    if let Some(sfx) = project
        .tracks
        .iter()
        .rfind(|t| {
            ProjectSchema::is_sfx_named_track(t) && !t.locked && !(has_bgm && Some(&t.id) == bgm_id)
        })
        .or_else(|| {
            sfx_track(project)
                .filter(|t| !t.locked)
                .filter(|t| !(has_bgm && Some(&t.id) == bgm_id))
                .filter(|t| {
                    t.name != "Game Audio" && !t.clips.iter().any(|c| c.id.ends_with("-audio"))
                })
        })
    {
        return Some((None, sfx.id.clone()));
    }
    if has_bgm
        || project.tracks.iter().any(|t| {
            t.kind == TrackKind::Audio
                && (t.name == "Game Audio" || t.clips.iter().any(|c| c.id.ends_with("-audio")))
        })
    {
        let track = Track::new("Impact SFX", TrackKind::Audio);
        let id = track.id.clone();
        return Some((Some((project.tracks.len(), track)), id));
    }
    sfx_track(project)
        .filter(|t| !t.locked)
        .map(|t| (None, t.id.clone()))
}

pub(crate) fn audio_separation_ops(project: &ProjectSchema) -> Vec<ProjectOp> {
    let mut ops = Vec::new();
    let has_bgm = project.audio_sync.bgm_asset_id.is_some();
    let audio_indices: Vec<usize> = project
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind == TrackKind::Audio)
        .map(|(i, _)| i)
        .collect();
    if audio_indices.is_empty() {
        return ops;
    }

    let mut working = project.clone();
    let bgm_idx = audio_indices[0];
    let bgm_track_id = working.tracks[bgm_idx].id.clone();
    if has_bgm {
        if ProjectSchema::is_sfx_named_track(&working.tracks[bgm_idx]) {
            working.tracks[bgm_idx].name = "BGM".to_string();
            ops.push(ProjectOp::RenameTrack {
                track_id: bgm_track_id.clone(),
                name: "BGM".to_string(),
            });
        }
        if audio_indices.len() == 1 {
            let sfx_new = Track::new("Impact SFX", TrackKind::Audio);
            let insert_at = working.tracks.len();
            working.tracks.push(sfx_new.clone());
            ops.push(ProjectOp::InsertTrack {
                index: insert_at as u32,
                track: sfx_new,
            });
        }
        if !working.tracks[bgm_idx].clips.is_empty() {
            let keep_bgm_clips = working.audio_sync.uses_track_clips;
            let drained = std::mem::take(&mut working.tracks[bgm_idx].clips);
            let mut kept_bgm = Vec::new();
            let mut linked = Vec::new();
            let mut sfx = Vec::new();
            for clip in drained {
                if keep_bgm_clips && !clip.id.ends_with("-audio") {
                    kept_bgm.push(clip);
                } else if clip.id.ends_with("-audio") {
                    linked.push(clip);
                } else {
                    sfx.push(clip);
                }
            }
            working.tracks[bgm_idx].clips = kept_bgm;
            if !sfx.is_empty()
                && let Some((inserted, sfx_id)) = resolve_sfx_audio_track(&working, None, false)
            {
                if let Some((insert_at, new_track)) = inserted {
                    working.tracks.insert(insert_at, new_track.clone());
                    ops.push(ProjectOp::InsertTrack {
                        index: insert_at as u32,
                        track: new_track,
                    });
                }
                for clip in sfx {
                    ops.push(ProjectOp::RemoveClip {
                        clip_id: clip.id.clone(),
                    });
                    ops.push(ProjectOp::UpsertClip {
                        track_id: sfx_id.clone(),
                        clip: clip.clone(),
                    });
                    if let Some(t) = working.tracks.iter_mut().find(|t| t.id == sfx_id) {
                        t.clips.push(clip);
                    }
                }
            }
            if !linked.is_empty()
                && let Some((inserted, game_id)) = resolve_linked_audio_track(&working)
            {
                if let Some((insert_at, new_track)) = inserted {
                    working.tracks.insert(insert_at, new_track.clone());
                    ops.push(ProjectOp::InsertTrack {
                        index: insert_at as u32,
                        track: new_track,
                    });
                }
                for clip in linked {
                    ops.push(ProjectOp::RemoveClip {
                        clip_id: clip.id.clone(),
                    });
                    ops.push(ProjectOp::UpsertClip {
                        track_id: game_id.clone(),
                        clip: clip.clone(),
                    });
                    if let Some(t) = working.tracks.iter_mut().find(|t| t.id == game_id) {
                        t.clips.push(clip);
                    }
                }
            }
        }
    }

    let sfx_track_indices: Vec<usize> = working
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.kind == TrackKind::Audio
                && (ProjectSchema::is_sfx_named_track(t)
                    || (t.clips.iter().any(|c| c.id.ends_with("-audio"))
                        && t.clips.iter().any(|c| !c.id.ends_with("-audio"))))
        })
        .map(|(i, _)| i)
        .collect();
    let mut displaced_linked = Vec::new();
    for idx in sfx_track_indices {
        let mut kept = Vec::new();
        for clip in std::mem::take(&mut working.tracks[idx].clips) {
            if clip.id.ends_with("-audio") {
                displaced_linked.push(clip);
            } else {
                kept.push(clip);
            }
        }
        working.tracks[idx].clips = kept;
    }
    if !displaced_linked.is_empty()
        && let Some((inserted, game_id)) = resolve_linked_audio_track(&working)
    {
        if let Some((insert_at, new_track)) = inserted {
            ops.push(ProjectOp::InsertTrack {
                index: insert_at as u32,
                track: new_track,
            });
        }
        for clip in displaced_linked {
            ops.push(ProjectOp::RemoveClip {
                clip_id: clip.id.clone(),
            });
            ops.push(ProjectOp::UpsertClip {
                track_id: game_id.clone(),
                clip,
            });
        }
    }

    ops
}

fn make_audio_companion(clip: &Clip, id: EntityId) -> Clip {
    Clip {
        id,
        effects: Vec::new(),
        markers: Vec::new(),
        adjust: vel_schema::ClipAdjustments {
            fade_in_us: clip.adjust.fade_in_us,
            fade_out_us: clip.adjust.fade_out_us,
            group_id: clip.adjust.group_id.clone(),
            ..Default::default()
        },
        ..clip.clone()
    }
}

impl EngineHandle {
    pub fn has_embedded_audio(&self, asset_id: &EntityId) -> bool {
        self.state
            .session
            .lock()
            .is_ok_and(|session| session.audio_sources.contains_key(asset_id))
    }

    pub fn edit_timeline<T>(
        &self,
        label: impl Into<String>,
        follows_links: bool,
        is_preview: bool,
        edit: impl FnOnce(&mut Timeline) -> T,
    ) -> Result<T, String> {
        let mut timeline = Timeline::new(self.committed_project(), follows_links);
        let outcome = edit(&mut timeline);
        let operations = timeline.into_ops();
        if is_preview {
            self.set_preview(operations);
        } else if operations.is_empty() {
            self.clear_preview();
        } else {
            self.commit(label, operations)?;
        }
        Ok(outcome)
    }

    pub fn edit_clip(
        &self,
        label: impl Into<String>,
        clip_id: &EntityId,
        is_preview: bool,
        edit: impl FnOnce(&mut Clip),
    ) -> Result<(), String> {
        self.edit_timeline(label, true, is_preview, |timeline| {
            timeline.edit_retimed(clip_id, edit);
        })
    }

    pub fn set_clip_param(
        &self,
        clip_id: &EntityId,
        param: ClipParam,
        value: f32,
        at_us: TimeUs,
        is_preview: bool,
    ) -> Result<(), String> {
        let target = if param.is_audio() {
            audio_target_id(&self.committed_project(), clip_id)
        } else {
            clip_id.clone()
        };
        self.edit_clip(
            format!("Set {}", param.label()),
            &target,
            is_preview,
            |clip| {
                let local_us = at_us.saturating_sub(clip.timeline_start_us);
                clip.set_param_at(param, local_us, value);
                if param == ClipParam::ShutterFlicker && value > 0.0 {
                    clip.set_impact_enabled(ClipParam::ShutterFlicker, true);
                }
            },
        )
    }

    pub fn toggle_param_animation(
        &self,
        clip_id: &EntityId,
        params: &[ClipParam],
        at_us: TimeUs,
    ) -> Result<(), String> {
        self.edit_clip("Toggle Animation", clip_id, false, |clip| {
            let local_us = at_us.saturating_sub(clip.timeline_start_us);
            let is_animated = params
                .iter()
                .any(|param| clip.param_track(*param).is_some());
            for param in params {
                if is_animated {
                    clip.stop_param_animation(*param, local_us);
                } else {
                    clip.start_param_animation(*param, local_us);
                    if *param == ClipParam::ShutterFlicker {
                        clip.set_impact_enabled(ClipParam::ShutterFlicker, true);
                    }
                }
            }
        })
    }

    pub fn place_asset(
        &self,
        asset_id: &EntityId,
        track_id: Option<&EntityId>,
        at_us: TimeUs,
        source: Option<TimeRangeUs>,
    ) -> Result<EntityId, String> {
        let project = self.committed_project();
        let asset = project
            .assets
            .get(asset_id)
            .ok_or_else(|| "Media not found".to_string())?;
        let (inserted_track, resolved_track_id) = if asset.kind == MediaKind::Audio {
            resolve_sfx_audio_track(&project, track_id, false)
                .ok_or_else(|| "Unlock a matching track first".to_string())?
        } else {
            let track = track_id
                .and_then(|id| project.tracks.iter().find(|track| track.id == *id))
                .filter(|track| track_accepts(track, asset.kind))
                .or_else(|| primary_video_track(&project))
                .filter(|track| !track.locked)
                .ok_or_else(|| "Unlock a matching track first".to_string())?;
            (None, track.id.clone())
        };
        let mut clip = clip_from_asset(asset, at_us);
        let prefs = self.load_preferences();
        clip.velocity.engine = prefs.default_velocity_engine;
        clip.velocity.uhd_internal_scale = prefs.uhd_internal_scale;
        clip.velocity.preserve_audio_pitch = prefs.preserve_audio_pitch_default;
        if let Some(source) = source.filter(|range| range.duration_us() > 0) {
            clip.source_in_us = source.start_us;
            clip.duration_us = source.duration_us();
        }
        let clip_id = clip.id.clone();
        let label = format!("Insert {}", asset.name);
        let mut ops = Vec::new();
        let timeline_project = if let Some((insert_at, new_track)) = inserted_track {
            let mut next = (*project).clone();
            next.tracks.insert(insert_at, new_track.clone());
            ops.push(ProjectOp::InsertTrack {
                index: insert_at as u32,
                track: new_track,
            });
            Arc::new(next)
        } else {
            project
        };
        let mut timeline = Timeline::new(timeline_project, true);
        timeline.place(&resolved_track_id, clip);
        ops.extend(timeline.into_ops());
        self.commit(label, ops)?;
        Ok(clip_id)
    }

    pub fn place_asset_with_linked_audio(
        &self,
        asset_id: &EntityId,
        track_id: Option<&EntityId>,
        at_us: TimeUs,
        source: Option<TimeRangeUs>,
    ) -> Result<EntityId, String> {
        self.place_asset_with_linked_audio_inner(asset_id, track_id, at_us, source, false)
    }

    pub fn place_asset_on_track(
        &self,
        asset_id: &EntityId,
        track_id: Option<&EntityId>,
        at_us: TimeUs,
        source: Option<TimeRangeUs>,
    ) -> Result<EntityId, String> {
        self.place_asset_with_linked_audio_inner(asset_id, track_id, at_us, source, true)
    }

    fn place_asset_with_linked_audio_inner(
        &self,
        asset_id: &EntityId,
        track_id: Option<&EntityId>,
        at_us: TimeUs,
        source: Option<TimeRangeUs>,
        allow_virtual_bgm: bool,
    ) -> Result<EntityId, String> {
        let project = self.committed_project();
        let asset = project
            .assets
            .get(asset_id)
            .ok_or_else(|| "Media not found".to_string())?;
        let (inserted_primary, primary_track_id) = if asset.kind == MediaKind::Audio {
            resolve_sfx_audio_track(&project, track_id, allow_virtual_bgm)
                .ok_or_else(|| "Unlock a matching track first".to_string())?
        } else {
            let track = track_id
                .and_then(|id| project.tracks.iter().find(|track| track.id == *id))
                .filter(|track| track_accepts(track, asset.kind))
                .or_else(|| primary_video_track(&project))
                .filter(|track| !track.locked)
                .ok_or_else(|| "Unlock a matching track first".to_string())?;
            (None, track.id.clone())
        };
        let mut clip = clip_from_asset(asset, at_us);
        let prefs = self.load_preferences();
        clip.velocity.engine = prefs.default_velocity_engine;
        clip.velocity.uhd_internal_scale = prefs.uhd_internal_scale;
        clip.velocity.preserve_audio_pitch = prefs.preserve_audio_pitch_default;
        if let Some(source) = source.filter(|range| range.duration_us() > 0) {
            clip.source_in_us = source.start_us;
            clip.duration_us = source.duration_us();
        }
        let clip_id = clip.id.clone();
        let mut ops = Vec::new();
        let mut working = (*project).clone();
        if let Some((insert_at, new_track)) = inserted_primary {
            working.tracks.insert(insert_at, new_track.clone());
            ops.push(ProjectOp::InsertTrack {
                index: insert_at as u32,
                track: new_track,
            });
        }
        let audio_companion = (asset.kind == MediaKind::Video && self.has_embedded_audio(asset_id))
            .then(|| resolve_linked_audio_track(&working))
            .flatten()
            .map(|(inserted_audio, audio_track_id)| {
                if let Some((insert_at, new_track)) = inserted_audio {
                    working.tracks.insert(insert_at, new_track.clone());
                    ops.push(ProjectOp::InsertTrack {
                        index: insert_at as u32,
                        track: new_track,
                    });
                }
                let audio = make_audio_companion(&clip, linked_audio_id(&clip_id));
                (audio_track_id, audio)
            });
        let mut timeline = Timeline::new(Arc::new(working), true);
        timeline.place(&primary_track_id, clip);
        if let Some((audio_track_id, audio)) = audio_companion {
            timeline.place(&audio_track_id, audio);
        }
        ops.extend(timeline.into_ops());
        self.commit(format!("Insert {}", asset.name), ops)?;
        Ok(clip_id)
    }

    pub fn show_linked_audio(&self, clip_id: &EntityId) -> Result<EntityId, String> {
        let project = self.committed_project();
        let (track_id, locked, clip) = project
            .tracks
            .iter()
            .find_map(|track| {
                track
                    .clips
                    .iter()
                    .find(|clip| clip.id == *clip_id)
                    .map(|clip| (track.id.clone(), track.locked, clip.clone()))
            })
            .ok_or_else(|| "Clip not found".to_string())?;
        if locked {
            return Err("Track is locked".to_string());
        }
        let audio_id = linked_audio_id(clip_id);
        if project.find_clip(&audio_id).is_some() {
            return Ok(audio_id);
        }
        let has_sound = clip
            .asset_id
            .as_ref()
            .is_some_and(|asset_id| self.has_embedded_audio(asset_id));
        if !has_sound {
            return Err("This clip has no audio".to_string());
        }
        let (inserted_audio, audio_track_id) = resolve_linked_audio_track(&project)
            .ok_or_else(|| "Unlock an audio track first".to_string())?;
        let audio = make_audio_companion(&clip, audio_id.clone());
        let mut updated_video = clip;
        updated_video.volume_db = 0.0;
        updated_video.audio_muted = false;
        let mut ops = Vec::new();
        if let Some((insert_at, new_track)) = inserted_audio {
            ops.push(ProjectOp::InsertTrack {
                index: insert_at as u32,
                track: new_track,
            });
        }
        ops.extend([
            ProjectOp::UpsertClip {
                track_id,
                clip: updated_video,
            },
            ProjectOp::UpsertClip {
                track_id: audio_track_id,
                clip: audio,
            },
        ]);
        self.commit("Show Linked Audio", ops)?;
        Ok(audio_id)
    }

    pub fn group_clips(&self, clip_ids: &[EntityId]) -> Result<EntityId, String> {
        let project = self.committed_project();
        let mut members: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
        for id in clip_ids {
            for peer in clip_link_group(&project, id) {
                if project
                    .tracks
                    .iter()
                    .any(|t| !t.locked && t.clips.iter().any(|c| c.id == peer))
                {
                    members.insert(peer);
                }
            }
        }
        if members.len() < 2 {
            return Err("Select at least two clips to group".to_string());
        }
        let group_id = new_entity_id();
        let mut ops = Vec::with_capacity(members.len());
        for track in &project.tracks {
            if track.locked {
                continue;
            }
            for clip in &track.clips {
                if members.contains(&clip.id) {
                    let mut updated = clip.clone();
                    updated.adjust.group_id = Some(group_id.clone());
                    ops.push(ProjectOp::UpsertClip {
                        track_id: track.id.clone(),
                        clip: updated,
                    });
                }
            }
        }
        self.commit("Group Clips", ops)?;
        Ok(group_id)
    }

    pub fn unlink_clips(&self, clip_ids: &[EntityId]) -> Result<Vec<EntityId>, String> {
        let project = self.committed_project();
        let mut members: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
        for id in clip_ids {
            for peer in clip_link_group(&project, id) {
                if project
                    .tracks
                    .iter()
                    .any(|t| !t.locked && t.clips.iter().any(|c| c.id == peer))
                {
                    members.insert(peer);
                }
            }
        }
        if members.is_empty() {
            return Err("Select a clip to unlink".to_string());
        }
        let mut ops = Vec::new();
        let mut resulting_ids = Vec::new();
        let mut changed = false;
        let mut pending_audio_track = resolve_linked_audio_track(&project);

        for track in &project.tracks {
            if track.locked {
                continue;
            }
            for clip in &track.clips {
                if !members.contains(&clip.id) {
                    continue;
                }
                if track.kind == TrackKind::Audio && linked_parent_id(&clip.id).is_some() {
                    let detached_id = new_entity_id();
                    let mut detached = clip.clone();
                    detached.id = detached_id.clone();
                    detached.adjust.group_id = None;
                    ops.push(ProjectOp::RemoveClip {
                        clip_id: clip.id.clone(),
                    });
                    ops.push(ProjectOp::UpsertClip {
                        track_id: track.id.clone(),
                        clip: detached,
                    });
                    resulting_ids.push(detached_id);
                    changed = true;
                } else if track.kind == TrackKind::Video {
                    let linked_id = linked_audio_id(&clip.id);
                    let linked_audio_exists = project.find_clip(&linked_id).is_some();
                    let detached_linked_audio = members.contains(&linked_id);
                    let has_embedded = !linked_audio_exists
                        && !clip.audio_muted
                        && clip
                            .asset_id
                            .as_ref()
                            .is_some_and(|asset_id| self.has_embedded_audio(asset_id));
                    let mut updated = clip.clone();
                    let cleared_group = updated.adjust.group_id.take().is_some();
                    if detached_linked_audio {
                        updated.audio_muted = true;
                        ops.push(ProjectOp::UpsertClip {
                            track_id: track.id.clone(),
                            clip: updated,
                        });
                        resulting_ids.push(clip.id.clone());
                        changed = true;
                    } else if has_embedded
                        && let Some((inserted_audio, target_audio_track)) =
                            pending_audio_track.as_mut()
                    {
                        if let Some((insert_at, new_track)) = inserted_audio.take() {
                            ops.push(ProjectOp::InsertTrack {
                                index: insert_at as u32,
                                track: new_track,
                            });
                        }
                        let detached_id = new_entity_id();
                        let mut detached = make_audio_companion(clip, detached_id.clone());
                        detached.adjust.group_id = None;
                        updated.audio_muted = true;
                        updated.volume_db = 0.0;
                        ops.push(ProjectOp::UpsertClip {
                            track_id: track.id.clone(),
                            clip: updated,
                        });
                        ops.push(ProjectOp::UpsertClip {
                            track_id: target_audio_track.clone(),
                            clip: detached,
                        });
                        resulting_ids.push(clip.id.clone());
                        resulting_ids.push(detached_id);
                        changed = true;
                    } else if cleared_group {
                        ops.push(ProjectOp::UpsertClip {
                            track_id: track.id.clone(),
                            clip: updated,
                        });
                        resulting_ids.push(clip.id.clone());
                        changed = true;
                    }
                } else if clip.adjust.group_id.is_some() {
                    let mut updated = clip.clone();
                    updated.adjust.group_id = None;
                    ops.push(ProjectOp::UpsertClip {
                        track_id: track.id.clone(),
                        clip: updated,
                    });
                    resulting_ids.push(clip.id.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            return Err("Nothing to unlink or ungroup".to_string());
        }
        self.commit("Unlink / Ungroup", ops)?;
        Ok(resulting_ids)
    }

    pub fn add_adjustment_clip(&self, at_us: TimeUs) -> Result<EntityId, String> {
        let project = self.committed_project();
        let track_id = project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::FxAdjustment && !track.locked)
            .map(|track| track.id.clone())
            .ok_or_else(|| "Add an FX track first".to_string())?;
        let clip = Clip {
            name: "Adjustment".to_string(),
            duration_us: ADJUSTMENT_DURATION_US,
            ..empty_clip(at_us)
        };
        let clip_id = clip.id.clone();
        self.edit_timeline("Add Adjustment Clip", true, false, |timeline| {
            timeline.place(&track_id, clip)
        })?;
        Ok(clip_id)
    }

    pub fn detach_audio(&self, clip_id: &EntityId) -> Result<EntityId, String> {
        let project = self.committed_project();
        let (video_track_id, locked, clip) = project
            .tracks
            .iter()
            .find_map(|track| {
                track
                    .clips
                    .iter()
                    .find(|clip| clip.id == *clip_id)
                    .map(|clip| (track.id.clone(), track.locked, clip.clone()))
            })
            .ok_or_else(|| "Clip not found".to_string())?;
        if locked {
            return Err("Track is locked".to_string());
        }
        let audio_id = linked_audio_id(clip_id);
        if project.find_clip(&audio_id).is_some() {
            return Err("Audio is already detached".to_string());
        }
        let has_sound = clip.asset_id.as_ref().is_some_and(|asset_id| {
            self.state
                .session
                .lock()
                .is_ok_and(|session| session.audio_sources.contains_key(asset_id))
        });
        if !has_sound {
            return Err("This clip has no audio".to_string());
        }
        let (inserted_audio, track_id) = resolve_linked_audio_track(&project)
            .ok_or_else(|| "Unlock an audio track first".to_string())?;
        let audio = make_audio_companion(&clip, audio_id.clone());
        let mut updated_video = clip;
        updated_video.volume_db = 0.0;
        updated_video.audio_muted = false;
        let mut ops = Vec::new();
        if let Some((insert_at, new_track)) = inserted_audio {
            ops.push(ProjectOp::InsertTrack {
                index: insert_at as u32,
                track: new_track,
            });
        }
        ops.extend([
            ProjectOp::UpsertClip {
                track_id: video_track_id,
                clip: updated_video,
            },
            ProjectOp::UpsertClip {
                track_id,
                clip: audio,
            },
        ]);
        self.commit("Detach Audio", ops)?;
        Ok(audio_id)
    }

    pub fn set_transition(
        &self,
        clip_id: &EntityId,
        kind: Option<TransitionKind>,
        duration_us: Option<TimeUs>,
        is_preview: bool,
    ) -> Result<(), String> {
        let label = kind.map_or("Remove Transition", TransitionKind::label);
        self.edit_clip(label, clip_id, is_preview, |clip| {
            clip.adjust.transition_in = kind.map(|kind| ClipTransition {
                kind,
                duration_us: duration_us
                    .or(clip
                        .adjust
                        .transition_in
                        .map(|transition| transition.duration_us))
                    .unwrap_or_else(|| kind.default_duration_us())
                    .clamp(33_000, 5_000_000),
            });
        })
    }

    pub fn edit_beats(
        &self,
        label: impl Into<String>,
        is_preview: bool,
        edit: impl FnOnce(&mut AudioBeatTrack),
    ) -> Result<(), String> {
        let project = self.committed_project();
        let mut audio_sync = project.audio_sync.clone();
        edit(&mut audio_sync);
        let is_changed = audio_sync != project.audio_sync;
        let operations = if is_changed {
            vec![ProjectOp::SetAudioBeatTrack { audio_sync }]
        } else {
            Vec::new()
        };
        if is_preview {
            self.set_preview(operations);
        } else if is_changed {
            self.commit(label, operations)?;
        } else {
            self.clear_preview();
        }
        Ok(())
    }

    pub fn add_beat_marker(&self, time_us: TimeUs, kind: BeatKind) -> Result<EntityId, String> {
        let project = self.committed_project();
        let marker = BeatMarker {
            id: project
                .audio_sync
                .markers
                .iter()
                .find(|marker| {
                    marker.source == BeatSource::Manual
                        && marker.time_us.abs_diff(time_us) < SAME_MARKER_US
                })
                .map_or_else(new_entity_id, |marker| marker.id.clone()),
            time_us,
            kind,
            energy: 1.0,
            source: BeatSource::Manual,
        };
        let id = marker.id.clone();
        self.commit("Add Marker", vec![ProjectOp::UpsertBeatMarker { marker }])?;
        Ok(id)
    }

    pub fn add_clip_markers(
        &self,
        clip_ids: &[EntityId],
        time_us: TimeUs,
    ) -> Result<Vec<(EntityId, EntityId)>, String> {
        let project = self.committed_project();
        let mut seen = std::collections::HashSet::new();
        let mut ops = Vec::new();
        let mut added = Vec::new();
        for clip_id in clip_ids {
            if !seen.insert(clip_id) {
                continue;
            }
            let Some((track, clip)) = project.tracks.iter().find_map(|track| {
                track
                    .clips
                    .iter()
                    .find(|clip| clip.id == *clip_id)
                    .map(|clip| (track, clip))
            }) else {
                continue;
            };
            if track.locked || time_us < clip.timeline_start_us || time_us > clip.end_us() {
                continue;
            }
            let local_time_us = time_us - clip.timeline_start_us;
            let id = clip
                .markers
                .iter()
                .find(|marker| marker.local_time_us.abs_diff(local_time_us) < SAME_MARKER_US)
                .map_or_else(new_entity_id, |marker| marker.id.clone());
            let color = match track.kind {
                TrackKind::Video => "#49B675",
                TrackKind::Audio => "#E5A91A",
                TrackKind::FxAdjustment => "#8E75D6",
            };
            added.push((clip.id.clone(), id.clone()));
            ops.push(ProjectOp::UpsertClipMarker {
                clip_id: clip.id.clone(),
                marker: ClipMarker {
                    id,
                    local_time_us,
                    label: String::new(),
                    color: color.to_string(),
                },
            });
        }
        let count = ops.len();
        if count > 0 {
            let label = if count == 1 {
                "Add Clip Marker"
            } else {
                "Add Clip Markers"
            };
            self.commit(label, ops)?;
        }
        Ok(added)
    }

    pub fn remove_clip_marker(
        &self,
        clip_id: &EntityId,
        marker_id: &EntityId,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let is_locked = project
            .tracks
            .iter()
            .find(|track| track.clips.iter().any(|clip| clip.id == *clip_id))
            .is_some_and(|track| track.locked);
        if is_locked {
            return Err("Track is locked".to_string());
        }
        self.commit(
            "Remove Clip Marker",
            vec![ProjectOp::RemoveClipMarker {
                clip_id: clip_id.clone(),
                marker_id: marker_id.clone(),
            }],
        )?;
        Ok(())
    }

    pub fn snap_clips_to_beats(
        &self,
        accepts: impl Fn(&BeatMarker) -> bool,
    ) -> Result<usize, String> {
        let project = self.committed_project();
        let track = primary_video_track(&project).ok_or_else(|| "No video track".to_string())?;
        if track.locked {
            return Err("Track is locked".to_string());
        }
        let track_id = track.id.clone();
        let beats = beat_times(&project.audio_sync.markers, accepts);
        if beats.is_empty() {
            return Err("No active Kick or Drop markers".to_string());
        }
        self.edit_timeline("Snap Clips to Beats", true, false, |timeline| {
            timeline.snap_track_to_beats(&track_id, &beats, DEFAULT_BEAT_TOLERANCE_US)
        })
    }

    pub fn align_impact_sfx(
        &self,
        accepts: impl Fn(&BeatMarker) -> bool,
        template_asset: Option<&EntityId>,
    ) -> Result<usize, String> {
        let project = self.committed_project();
        let track = sfx_track(&project).ok_or_else(|| "No SFX track".to_string())?;
        if track.locked {
            return Err("Unlock the audio track first".to_string());
        }
        let hits = beat_times(&project.audio_sync.markers, accepts);
        if hits.is_empty() {
            return Err("No active Kick, Drop or Kill markers".to_string());
        }
        let template = template_asset
            .and_then(|id| project.assets.get(id))
            .map(|asset| clip_from_asset(asset, 0))
            .or_else(|| track.clips.first().cloned());
        if template.is_none() {
            return Err("Add an impact sound to the SFX track first".to_string());
        }
        let track_id = track.id.clone();
        self.edit_timeline("Align Impact SFX", false, false, |timeline| {
            timeline.align_impacts(
                &track_id,
                &hits,
                template.as_ref(),
                DEFAULT_BEAT_TOLERANCE_US,
                &|clip| self.peak_offset_us(clip),
            )
        })
    }

    fn peak_offset_us(&self, clip: &Clip) -> TimeUs {
        let Some(pcm) = clip.asset_id.as_ref().and_then(|asset_id| {
            let session = self.state.session.lock().ok()?;
            session.audio_sources.get(asset_id).cloned()
        }) else {
            return 0;
        };
        let frame_of = |time_us: TimeUs| vel_audio::us_to_mix_frame(time_us) as usize;
        let from = frame_of(clip.source_in_us);
        let count = frame_of(clip.duration_us);
        pcm.as_chunks::<2>()
            .0
            .iter()
            .skip(from)
            .take(count)
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                let loudness = |frame: &[f32; 2]| {
                    let l = if frame[0].is_finite() {
                        frame[0].abs()
                    } else {
                        0.0
                    };
                    let r = if frame[1].is_finite() {
                        frame[1].abs()
                    } else {
                        0.0
                    };
                    l.max(r)
                };
                loudness(a).total_cmp(&loudness(b))
            })
            .map_or(0, |(index, _)| vel_audio::mix_frame_to_us(index as u64))
    }

    pub fn analyze_bgm(
        &self,
        asset_id: &EntityId,
        detection: BeatDetectionConfig,
    ) -> Result<AudioBeatTrack, String> {
        let expected_project_id = self.committed_project().meta.id.clone();
        let pcm = self.asset_pcm(asset_id)?;
        let mono = mono_from_stereo(&pcm);
        let mut track =
            analyze_audio_beats_with(&mono, MIX_SAMPLE_RATE, Some(asset_id.clone()), detection);
        analyze_song_structure(&mono, MIX_SAMPLE_RATE, &mut track);
        track.filter_curves = build_pre_drop_muffle_curves(&track.sections, track.bpm, 250.0);
        let current = self.committed_project();
        if current.meta.id != expected_project_id || !current.assets.contains_key(asset_id) {
            return Err("Project changed during beat analysis".to_string());
        }
        let previous = current.audio_sync.clone();
        let is_same_song = previous.bgm_asset_id.as_ref() == Some(asset_id);
        if is_same_song {
            remap_beats_to_bgm_window(
                &mut track,
                previous.offset_us,
                previous.trim_start_us,
                previous.trim_end_us,
            );
            track.offset_us = previous.offset_us;
            track.trim_start_us = previous.trim_start_us;
            track.trim_end_us = previous.trim_end_us;
            track.fade_in_ms = previous.fade_in_ms;
            track.fade_out_ms = previous.fade_out_ms;
            track.uses_track_clips = previous.uses_track_clips;
        }
        if previous.bgm_asset_id.is_some() && previous.filter_curves.is_empty() {
            track.filter_curves.clear();
        }
        track.volume_db = previous.volume_db;
        track.muted = previous.muted;
        track.sync.grid_division = previous.sync.grid_division;
        track.sync.fx_bindings = previous.sync.fx_bindings;
        track.markers.extend(
            previous
                .markers
                .into_iter()
                .filter(|marker| marker.source == BeatSource::Manual),
        );
        track.markers.sort_by_key(|marker| marker.time_us);
        if let Ok(mut bgm_cache) = self.state.twixtor_bgm_cache.lock() {
            bgm_cache.remove(asset_id);
        }
        self.commit(
            format!("Analyze Beats ({:.1} BPM)", track.bpm),
            vec![ProjectOp::SetAudioBeatTrack {
                audio_sync: track.clone(),
            }],
        )?;
        Ok(track)
    }

    pub(crate) fn asset_pcm(&self, asset_id: &EntityId) -> Result<Arc<[f32]>, String> {
        let (expected_project_id, path, kind) = {
            let session = self.state.session.lock().map_err(|_| "session lock")?;
            if let Some(pcm) = session.audio_sources.get(asset_id) {
                return Ok(Arc::clone(pcm));
            }
            let asset = session
                .project
                .assets
                .get(asset_id)
                .ok_or_else(|| "Audio asset not found".to_string())?;
            let path = session.bundle.as_ref().map_or_else(
                || PathBuf::from(&asset.original_path),
                |bundle| resolve_asset_path(&bundle.paths, asset),
            );
            (session.project.meta.id.clone(), path, asset.kind)
        };
        let pcm = decode_asset_audio(&path, kind)
            .ok_or_else(|| "Could not decode the audio".to_string())?;
        let pcm: Arc<[f32]> = pcm.into();
        if let Ok(mut session) = self.state.session.lock()
            && session.project.meta.id == expected_project_id
            && session.project.assets.contains_key(asset_id)
        {
            Arc::make_mut(&mut session.audio_sources).insert(asset_id.clone(), Arc::clone(&pcm));
            drop(session);
            self.state.invalidate_audio_prime();
            self.state.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
            self.state.notify_audio();
        }
        Ok(pcm)
    }

    pub fn stereo_waveform(&self, asset_id: &EntityId) -> Option<StereoWaveform> {
        let (files, duration_us) = {
            let session = self.state.session.lock().ok()?;
            let asset = session.project.assets.get(asset_id)?;
            let files = session.bundle.as_ref().map(|bundle| {
                let dir = bundle.paths.waveforms_dir();
                ["L", "R"].map(|side| dir.join(format!("{asset_id}.{side}.wf")))
            });
            (files, asset.duration_us)
        };
        if let Some([left, right]) = &files
            && let (Ok(left), Ok(right)) = (
                WaveformCache::read_from_file(left),
                WaveformCache::read_from_file(right),
            )
        {
            return Some(StereoWaveform {
                channels: [left, right],
            });
        }
        let pcm = self.asset_pcm(asset_id).ok()?;
        let channels = [0, 1].map(|channel| {
            let samples: Vec<f32> = pcm.iter().skip(channel).step_by(2).copied().collect();
            WaveformCache::build(&samples, MIX_SAMPLE_RATE, duration_us)
        });
        for (cache, file) in channels.iter().zip(files.iter().flatten()) {
            let _ = cache.write_to_file(file);
        }
        Some(StereoWaveform { channels })
    }

    pub fn request_thumbnail(&self, asset_id: &EntityId, source_us: TimeUs) {
        self.state.thumbnails.request(ThumbnailKey {
            asset_id: asset_id.clone(),
            source_us,
        });
    }

    pub fn take_thumbnails(&self) -> Vec<Thumbnail> {
        self.state.thumbnails.take_finished()
    }

    pub fn is_video_ready(&self, asset_id: &EntityId) -> bool {
        self.state
            .session
            .lock()
            .is_ok_and(|session| session.video_sources.contains_key(asset_id))
    }

    pub fn audio_format(&self, asset_id: &EntityId) -> Option<AudioFormat> {
        vel_audio::probe_audio_format(&self.original_path(asset_id)?)
    }

    pub fn original_path(&self, asset_id: &EntityId) -> Option<PathBuf> {
        let session = self.state.session.lock().ok()?;
        let asset = session.project.assets.get(asset_id)?;
        Some(session.bundle.as_ref().map_or_else(
            || PathBuf::from(&asset.original_path),
            |bundle| resolve_asset_path(&bundle.paths, asset),
        ))
    }

    pub fn set_asset_tag(
        &self,
        asset_id: &EntityId,
        game_profile: Option<GameProfile>,
    ) -> Result<(), String> {
        self.commit(
            "Tag Media",
            vec![ProjectOp::SetAssetGameProfile {
                asset_id: asset_id.clone(),
                game_profile,
            }],
        )
        .map(drop)
    }

    pub fn rebuild_proxy(&self, asset_id: &EntityId) -> Result<(), String> {
        let (expected_project_id, source, bundle_paths, fps, duration_us) = {
            let session = self.state.session.lock().map_err(|_| "session lock")?;
            let asset = session
                .project
                .assets
                .get(asset_id)
                .filter(|asset| asset.kind == MediaKind::Video)
                .ok_or_else(|| "Select a video first".to_string())?;
            let bundle = session
                .bundle
                .as_ref()
                .ok_or_else(|| "No active project".to_string())?;
            (
                session.project.meta.id.clone(),
                resolve_asset_path(&bundle.paths, asset),
                bundle.paths.clone(),
                asset.fps.unwrap_or(Rational::FPS_60),
                asset.duration_us.max(1),
            )
        };
        if !source.is_file() {
            return Err("The source file is offline".to_string());
        }
        let report = |percent: f32, is_finished: bool| {
            self.state.events.emit(EngineEvent::ProxyProgress {
                asset_id: asset_id.clone(),
                percent,
                is_finished,
            });
        };
        report(0.0, false);
        let relative = format!("Proxy Media/{asset_id}.mp4");
        let output = bundle_paths
            .proxy_media_dir()
            .join(format!("{asset_id}.mp4"));
        static PROXY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = PROXY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let partial = bundle_paths.proxy_media_dir().join(format!(
            "{asset_id}.{}.{}.tmp.mp4",
            std::process::id(),
            seq
        ));
        let target_fps = if fps.as_f64() <= 0.0 || fps.as_f64() > 65.0 {
            Rational::FPS_60
        } else {
            fps
        };
        let last_percent = std::cell::Cell::new(0.0f32);
        let mut renamed = false;
        let result = transcode_proxy_with_progress(
            &source,
            &partial,
            target_fps,
            Some(&self.state.scrub_throttle),
            &self.state.encoder_registry,
            &|time_us| {
                let percent = (time_us as f32 / duration_us as f32 * 100.0).min(99.0);
                if percent - last_percent.get() >= PROGRESS_STEP {
                    last_percent.set(percent);
                    report(percent, false);
                }
            },
        )
        .map_err(|err| err.to_string())
        .and_then(|_| {
            std::fs::rename(&partial, &output).map_err(|err| err.to_string())?;
            renamed = true;
            Ok(())
        })
        .and_then(|()| {
            StreamingVideoDecoder::open_with_index_cache(
                &output,
                Some(&index_cache_dir(&bundle_paths)),
            )
            .map_err(|err| err.to_string())
        });
        report(100.0, true);
        let streamer = match result {
            Ok(streamer) => streamer,
            Err(err) => {
                let _ = std::fs::remove_file(&partial);
                if renamed {
                    let _ = std::fs::remove_file(&output);
                }
                if let Ok(mut session) = self.state.session.lock()
                    && session.project.meta.id == expected_project_id
                {
                    session.update_asset(asset_id, |asset| {
                        if asset.proxy_status == ProxyStatus::Pending {
                            asset.proxy_status = ProxyStatus::Failed;
                        }
                    });
                }
                return Err(err);
            }
        };
        if let Ok(mut session) = self.state.session.lock() {
            if session.project.meta.id != expected_project_id
                || !session.project.assets.contains_key(asset_id)
            {
                return Ok(());
            }
            session.register_video_streamer(asset_id.clone(), streamer);
            session.update_asset(asset_id, |asset| {
                asset.proxy_rel_path = Some(relative.clone());
                asset.proxy_status = ProxyStatus::Ready;
            });
            let updated = session.project.assets.get(asset_id).cloned();
            if let (Some(bundle), Some(updated)) = (&session.bundle, updated) {
                let _ = bundle.db.upsert_asset(&updated);
            }
        }
        self.state.refresh_after_edit();
        self.state.events.emit(EngineEvent::ProjectChanged);
        Ok(())
    }

    pub fn open_source_monitor(&self, asset_id: &EntityId) -> Result<(), String> {
        let project = self.committed_project();
        let asset = project
            .assets
            .get(asset_id)
            .ok_or_else(|| "Media not found".to_string())?;
        let program_playhead_us = self.program_time_us();
        let source = source_project(&project, asset);
        self.set_playback_state(PlaybackState::Stopped);
        self.set_loop_range(None);
        if let Ok(mut monitor) = self.state.source_monitor.lock() {
            *monitor = Some(SourceMonitor {
                asset_id: asset_id.clone(),
                project: Arc::new(source),
                program_playhead_us,
            });
        }
        self.state.skim_active.store(false, Ordering::Release);
        self.state.clear_asset_skim();
        self.seek(0, self.state.current_playback_quality());
        self.state.refresh_after_edit();
        Ok(())
    }

    pub fn close_source_monitor(&self) {
        let closed = self
            .state
            .source_monitor
            .lock()
            .ok()
            .and_then(|mut monitor| monitor.take());
        if let Some(source) = closed {
            self.set_playback_state(PlaybackState::Stopped);
            self.set_loop_range(None);
            let clamped = source
                .program_playhead_us
                .min(self.committed_project().playback_end_us());
            self.seek(clamped, self.state.current_playback_quality());
            self.state.refresh_after_edit();
        }
    }

    pub fn source_asset(&self) -> Option<EntityId> {
        self.state.source_monitor().map(|source| source.asset_id)
    }

    pub fn program_time_us(&self) -> TimeUs {
        self.state.source_monitor().map_or_else(
            || self.current_time_us(),
            |source| source.program_playhead_us,
        )
    }

    pub fn monitored_project(&self) -> Arc<ProjectSchema> {
        self.state
            .source_monitor()
            .map_or_else(|| self.project(), |source| source.project)
    }

    pub fn set_loop_range(&self, range: Option<TimeRangeUs>) {
        if let Ok(mut current) = self.state.loop_range.lock() {
            *current = range;
        }
    }

    pub fn set_stage(&self, style: StageStyle, view: StageView) {
        if let Ok(mut stage) = self.state.stage.lock()
            && *stage != (style, view)
        {
            *stage = (style, view);
            drop(stage);
            self.state.refresh_preview();
        }
    }

    pub fn set_preview_quality(&self, quality: PlaybackQuality) {
        let state = self.current_playback_state();
        self.seek(self.current_time_us(), quality);
        if state == PlaybackState::Playing {
            self.set_playback_state(PlaybackState::Stopped);
            self.set_playback_state(PlaybackState::Playing);
        }
    }

    pub fn take_meter_levels(&self) -> MeterLevels {
        self.state
            .audio_meter
            .get()
            .map(|meter| meter.take_levels())
            .unwrap_or_default()
    }

    pub fn reset_clip_light(&self) {
        if let Some(meter) = self.state.audio_meter.get() {
            meter.reset_clip();
        }
    }

    pub fn default_output_dir(&self) -> PathBuf {
        self.bundle_path()
            .and_then(|root| root.parent().map(Path::to_path_buf))
            .filter(|parent| !parent.starts_with(&self.state.dirs.app_data_dir))
            .unwrap_or_else(|| {
                std::env::home_dir()
                    .map(|home| home.join("Movies"))
                    .filter(|movies| movies.is_dir())
                    .unwrap_or_else(std::env::temp_dir)
            })
    }

    pub fn export_preflight(&self, request: &ExportRequest) -> ExportPreflightDto {
        let project = self.committed_project();
        let estimate = estimate_export(&project, request);
        let has_audio = project_has_audible_audio(&project);
        let folder = Path::new(&request.output_path)
            .parent()
            .filter(|parent| parent.is_dir())
            .map_or_else(|| self.default_output_dir(), Path::to_path_buf);
        ExportPreflightDto {
            timeline_duration_us: estimate.duration_us,
            total_frames: estimate.total_frames,
            estimated_bytes: estimate.bytes,
            available_disk_bytes: verify_export_disk_space(&folder, 0).unwrap_or(0),
            default_output_dir: self.default_output_dir().to_string_lossy().into_owned(),
            has_video_clips: has_visible_video(&project),
            has_audio,
            available_encoders: self
                .available_encoders()
                .into_iter()
                .map(|encoder| ExportEncoderOption {
                    codec: encoder.codec,
                    label: encoder_label(encoder.codec, &encoder.name),
                    encoder_name: encoder.name,
                    is_hardware: encoder.is_hardware,
                })
                .collect(),
        }
    }
}

fn encoder_label(codec: ExportCodec, name: &str) -> String {
    let codec = match codec {
        ExportCodec::H264 => "H.264",
        ExportCodec::Hevc => "HEVC",
        ExportCodec::Av1 => "AV1",
        ExportCodec::ProRes => "ProRes 422",
    };
    let vendor = [
        ("videotoolbox", "VideoToolbox"),
        ("nvenc", "NVENC"),
        ("amf", "AMF"),
        ("qsv", "Quick Sync"),
        ("vaapi", "VAAPI"),
    ]
    .iter()
    .find(|(tag, _)| name.contains(tag))
    .map_or("Software", |(_, vendor)| vendor);
    format!("{codec} {vendor}")
}

pub(crate) fn shift_beats(sync: &mut AudioBeatTrack, delta_us: i64) {
    let shift = |time_us: &mut TimeUs| *time_us = time_us.saturating_add_signed(delta_us);
    sync.markers
        .iter_mut()
        .filter(|marker| marker.source != BeatSource::Manual)
        .for_each(|marker| shift(&mut marker.time_us));
    for section in &mut sync.sections {
        shift(&mut section.range_us.start_us);
        shift(&mut section.range_us.end_us);
    }
    sync.filter_curves
        .iter_mut()
        .flat_map(|curve| &mut curve.keyframes)
        .for_each(|kf| shift(&mut kf.time_us));
}

fn remap_beats_to_bgm_window(
    sync: &mut AudioBeatTrack,
    offset_us: TimeUs,
    trim_start_us: TimeUs,
    trim_end_us: Option<TimeUs>,
) {
    if trim_start_us == 0 && trim_end_us.is_none() {
        shift_beats(sync, i64::try_from(offset_us).unwrap_or(i64::MAX));
        return;
    }
    let upper = trim_end_us.unwrap_or(TimeUs::MAX).max(trim_start_us);
    sync.markers.retain_mut(|marker| {
        if marker.source == BeatSource::Manual {
            return true;
        }
        if marker.time_us < trim_start_us || marker.time_us > upper {
            return false;
        }
        marker.time_us = offset_us.saturating_add(marker.time_us - trim_start_us);
        true
    });
    sync.sections.retain_mut(|section| {
        let s0 = section.range_us.start_us.max(trim_start_us);
        let s1 = section.range_us.end_us.min(upper);
        if s1 <= s0 {
            return false;
        }
        section.range_us = TimeRangeUs::new(
            offset_us.saturating_add(s0 - trim_start_us),
            offset_us.saturating_add(s1 - trim_start_us),
        );
        true
    });
    sync.filter_curves.retain_mut(|curve| {
        curve.keyframes.retain_mut(|kf| {
            if kf.time_us < trim_start_us || kf.time_us > upper {
                return false;
            }
            kf.time_us = offset_us.saturating_add(kf.time_us - trim_start_us);
            true
        });
        !curve.keyframes.is_empty()
    });
}

fn empty_clip(start_us: TimeUs) -> Clip {
    Clip {
        id: new_entity_id(),
        asset_id: None,
        name: String::new(),
        timeline_start_us: start_us,
        duration_us: 0,
        source_in_us: 0,
        velocity: Default::default(),
        motion_blur: Default::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: Default::default(),
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    }
}

fn source_project(project: &ProjectSchema, asset: &MediaAsset) -> ProjectSchema {
    let mut source = ProjectSchema::new(
        asset.name.clone(),
        asset.width.unwrap_or(project.meta.width),
        asset.height.unwrap_or(project.meta.height),
        asset.fps.unwrap_or(project.meta.fps),
    )
    .with_editing_tracks();
    source.assets.insert(asset.id.clone(), asset.clone());
    let kind = if asset.kind == MediaKind::Audio {
        TrackKind::Audio
    } else {
        TrackKind::Video
    };
    let bgm_track_id = bgm_track(&source).map(|track| track.id.clone());
    if let Some(track) = source
        .tracks
        .iter_mut()
        .rfind(|track| track.kind == kind && Some(&track.id) != bgm_track_id.as_ref())
    {
        track.clips.push(Clip {
            motion_blur: vel_schema::MotionBlurConfig {
                enabled: false,
                ..Default::default()
            },
            ..clip_from_asset(asset, 0)
        });
    }
    source
}

fn project_has_audible_audio(project: &ProjectSchema) -> bool {
    let has_solo = project.tracks.iter().any(|track| track.solo);
    let primary_audio_muted = project
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Audio)
        .map(|track| track.muted || track.audio_muted || (has_solo && !track.solo))
        .unwrap_or(has_solo);
    let has_virtual_bgm = !project.audio_sync.uses_track_clips
        && !project.audio_sync.muted
        && !primary_audio_muted
        && project.audio_sync.bgm_asset_id.is_some();
    if has_virtual_bgm {
        return true;
    }
    let detached_video_ids: std::collections::HashSet<&str> = project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio)
        .flat_map(|track| track.clips.iter())
        .filter_map(|clip| clip.id.strip_suffix("-audio"))
        .collect();
    project.tracks.iter().any(|track| {
        if track.kind == TrackKind::FxAdjustment
            || track.audio_muted
            || (has_solo && !track.solo)
            || (track.kind == TrackKind::Audio && track.muted)
        {
            return false;
        }
        track.clips.iter().any(|clip| {
            if track.kind == TrackKind::Video && detached_video_ids.contains(clip.id.as_str()) {
                return false;
            }
            !clip.audio_muted
                && !(track.kind == TrackKind::Audio && clip.muted)
                && clip.asset_id.is_some()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EngineDirs;
    use vel_schema::{
        AssetStorageMode, AudioFilterCurve, AudioFilterKind, AudioFilterTarget, ClipRole,
        FilterKeyframe, ProxyStatus, SongSection, SongSectionKind,
    };

    #[test]
    fn unlink_clips_preserves_video_audio_when_linked_audio_track_is_locked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let engine = EngineHandle::boot_headless(EngineDirs::for_root(dir.path()));
        engine
            .create_project(
                "LockUnlink",
                &dir.path().join("LockUnlink.vproj"),
                1920,
                1080,
                Rational::FPS_60,
            )
            .expect("create project");
        let project = engine.committed_project();
        let video_track_id = project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .expect("video track")
            .id
            .clone();
        let audio_track_id = project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .expect("audio track")
            .id
            .clone();
        let vid = Clip {
            id: "clip-v1".to_string(),
            asset_id: Some("asset-v1".to_string()),
            name: "clip".to_string(),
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
            blend_mode: Default::default(),
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        let mut linked_audio = vid.clone();
        linked_audio.id = linked_audio_id(&vid.id);
        engine
            .commit(
                "Seed Linked Clips",
                vec![
                    ProjectOp::UpsertClip {
                        track_id: video_track_id,
                        clip: vid.clone(),
                    },
                    ProjectOp::UpsertClip {
                        track_id: audio_track_id.clone(),
                        clip: linked_audio,
                    },
                    ProjectOp::SetTrackFlags {
                        track_id: audio_track_id,
                        muted: false,
                        locked: true,
                    },
                ],
            )
            .expect("seed");

        assert!(engine.unlink_clips(std::slice::from_ref(&vid.id)).is_err());
        let after = engine.committed_project();
        let v_after = after.find_clip(&vid.id).expect("video clip");
        assert!(!v_after.audio_muted);
        assert!(after.find_clip(&linked_audio_id(&vid.id)).is_some());
    }

    #[test]
    fn project_has_audible_audio_respects_mute_materialized_and_solo_flags() {
        let mut project = ProjectSchema::new("Preflight", 1920, 1080, Rational::FPS_60);
        project.assets.insert(
            "bgm".to_string(),
            MediaAsset {
                id: "bgm".to_string(),
                name: "bgm.wav".to_string(),
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::LeaveInPlace,
                original_path: "/tmp/bgm.wav".to_string(),
                bundle_rel_path: None,
                proxy_rel_path: None,
                waveform_rel_path: None,
                thumbnail_rel_path: None,
                content_hash_xxh3: "0".to_string(),
                file_size_bytes: 1,
                duration_us: 2_000_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
                proxy_status: ProxyStatus::None,
                is_offline: false,
                corrupt_intervals: Vec::new(),
                game_profile: None,
                highlights: Vec::new(),
                clip_role: ClipRole::Auto,
                footage_segments: Vec::new(),
                scene_cuts_us: Vec::new(),
            },
        );
        project.audio_sync.bgm_asset_id = Some("bgm".to_string());
        assert!(project_has_audible_audio(&project));

        project.audio_sync.muted = true;
        assert!(!project_has_audible_audio(&project));

        project.audio_sync.muted = false;
        project.audio_sync.uses_track_clips = true;
        assert!(!project_has_audible_audio(&project));

        project.audio_sync.uses_track_clips = false;
        let audio_idx = project
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Audio)
            .expect("audio track");
        project.tracks[audio_idx].muted = true;
        assert!(!project_has_audible_audio(&project));

        project.tracks[audio_idx].muted = false;
        project.tracks[1].solo = true;
        assert!(!project_has_audible_audio(&project));

        project.tracks[1].solo = false;
        project.audio_sync.bgm_asset_id = None;
        let mut vid_clip = empty_clip(0);
        vid_clip.id = "v1".to_string();
        vid_clip.asset_id = Some("bgm".to_string());
        vid_clip.duration_us = 1_000_000;
        let mut linked_audio = vid_clip.clone();
        linked_audio.id = "v1-audio".to_string();
        linked_audio.audio_muted = true;
        project.tracks[1].clips.push(vid_clip);
        project.tracks[audio_idx].clips.push(linked_audio);
        assert!(!project_has_audible_audio(&project));
    }

    #[test]
    fn remap_beats_to_bgm_window_aligns_trimmed_markers_sections_and_curves() {
        let mut sync = AudioBeatTrack {
            markers: vec![
                BeatMarker {
                    id: "before".to_string(),
                    time_us: 10_000_000,
                    kind: BeatKind::Kick,
                    energy: 0.8,
                    source: BeatSource::AutoFft,
                },
                BeatMarker {
                    id: "inside".to_string(),
                    time_us: 50_000_000,
                    kind: BeatKind::Drop,
                    energy: 0.95,
                    source: BeatSource::AutoFft,
                },
                BeatMarker {
                    id: "after".to_string(),
                    time_us: 70_000_000,
                    kind: BeatKind::Kick,
                    energy: 0.7,
                    source: BeatSource::AutoFft,
                },
            ],
            sections: vec![SongSection {
                id: "drop".to_string(),
                range_us: TimeRangeUs::new(45_000_000, 65_000_000),
                kind: SongSectionKind::Drop,
                energy: 0.95,
                bar_count: 8,
            }],
            filter_curves: vec![AudioFilterCurve {
                id: "muffle".to_string(),
                name: "Muffle".to_string(),
                enabled: true,
                kind: AudioFilterKind::default(),
                target: AudioFilterTarget::default(),
                keyframes: vec![
                    FilterKeyframe {
                        id: "kf-1".to_string(),
                        time_us: 40_000_000,
                        cutoff_hz: 250.0,
                        resonance_q: 0.7,
                        wet_mix: 1.0,
                        gain_db: 0.0,
                    },
                    FilterKeyframe {
                        id: "kf-2".to_string(),
                        time_us: 52_000_000,
                        cutoff_hz: 18_000.0,
                        resonance_q: 0.7,
                        wet_mix: 0.0,
                        gain_db: 0.0,
                    },
                ],
            }],
            ..AudioBeatTrack::default()
        };

        remap_beats_to_bgm_window(&mut sync, 1_000_000, 48_000_000, Some(60_000_000));

        assert_eq!(sync.markers.len(), 1);
        assert_eq!(sync.markers[0].id, "inside");
        assert_eq!(sync.markers[0].time_us, 3_000_000);
        assert_eq!(sync.sections.len(), 1);
        assert_eq!(
            sync.sections[0].range_us,
            TimeRangeUs::new(1_000_000, 13_000_000)
        );
        assert_eq!(sync.filter_curves.len(), 1);
        assert_eq!(sync.filter_curves[0].keyframes.len(), 1);
        assert_eq!(sync.filter_curves[0].keyframes[0].time_us, 5_000_000);
    }

    #[test]
    fn remove_clip_marker_and_show_linked_audio_respect_locked_track_and_close_source_clamps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let engine = EngineHandle::boot_headless(EngineDirs::for_root(dir.path()));
        engine
            .create_project(
                "LockMarker",
                &dir.path().join("LockMarker.vproj"),
                1920,
                1080,
                Rational::FPS_60,
            )
            .expect("create");
        let project = engine.committed_project();
        let v1_id = project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .expect("v1")
            .id
            .clone();
        let asset = MediaAsset {
            id: "vid1".to_string(),
            name: "vid1.mp4".to_string(),
            kind: MediaKind::Video,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: "/tmp/vid1.mp4".to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: "h1".to_string(),
            file_size_bytes: 100,
            duration_us: 2_000_000,
            width: Some(1920),
            height: Some(1080),
            fps: Some(Rational::FPS_60),
            is_vfr: false,
            proxy_status: ProxyStatus::None,
            is_offline: false,
            corrupt_intervals: Vec::new(),
            game_profile: None,
            highlights: Vec::new(),
            clip_role: ClipRole::Auto,
            footage_segments: Vec::new(),
            scene_cuts_us: Vec::new(),
        };
        let mut clip = empty_clip(0);
        clip.id = "c1".to_string();
        clip.asset_id = Some("vid1".to_string());
        clip.duration_us = 2_000_000;
        clip.markers.push(ClipMarker {
            id: "m1".to_string(),
            local_time_us: 500_000,
            label: String::new(),
            color: "#49B675".to_string(),
        });
        engine
            .commit(
                "Seed",
                vec![
                    ProjectOp::UpsertAsset { asset },
                    ProjectOp::UpsertClip {
                        track_id: v1_id.clone(),
                        clip,
                    },
                ],
            )
            .expect("seed");
        engine.seek(1_500_000, PlaybackQuality::Full);
        engine
            .open_source_monitor(&"vid1".to_string())
            .expect("open source");
        engine
            .commit(
                "Clear clip",
                vec![ProjectOp::RemoveClip {
                    clip_id: "c1".to_string(),
                }],
            )
            .expect("clear");
        engine.close_source_monitor();
        assert_eq!(engine.current_time_us(), 0);

        engine.undo();
        engine
            .commit(
                "Lock V1",
                vec![ProjectOp::SetTrackFlags {
                    track_id: v1_id,
                    muted: false,
                    locked: true,
                }],
            )
            .expect("lock");
        assert!(
            engine
                .remove_clip_marker(&"c1".to_string(), &"m1".to_string())
                .is_err()
        );
        assert!(engine.show_linked_audio(&"c1".to_string()).is_err());
        assert!(engine.detach_audio(&"c1".to_string()).is_err());
        assert!(engine.snap_clips_to_beats(|_| true).is_err());
    }
}
