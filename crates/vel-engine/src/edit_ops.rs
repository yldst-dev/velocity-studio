use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use vel_schema::{
    BeatMarker, BeatPin, Clip, ClipMarker, EntityId, MAX_VELOCITY_SPEED, MIN_VELOCITY_SPEED,
    MediaKind, ProjectOp, ProjectSchema, Rational, TimeUs, Track, TrackKind, VelocityKeyframe,
    new_entity_id,
};

use crate::velocity_ops::{
    average_speed, ensure_keyframes, is_retimed, rescale_curve, source_us_at, split_keyframes,
};

pub const DEFAULT_BEAT_TOLERANCE_US: TimeUs = 250_000;

const LINKED_SUFFIX: &str = "-audio";
const EDGE_TOLERANCE_US: TimeUs = 1_000;
const UNLIMITED_US: TimeUs = TimeUs::MAX / 4;

fn signed_delta(after: TimeUs, before: TimeUs) -> i64 {
    (i128::from(after) - i128::from(before)).clamp(i128::from(i64::MIN), i128::from(i64::MAX))
        as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipEdge {
    Start,
    End,
}

pub fn linked_audio_id(clip_id: &str) -> EntityId {
    format!("{clip_id}{LINKED_SUFFIX}")
}

pub fn linked_parent_id(clip_id: &str) -> Option<&str> {
    clip_id.strip_suffix(LINKED_SUFFIX)
}

pub fn clip_link_group(project: &ProjectSchema, clip_id: &str) -> Vec<EntityId> {
    if project.find_clip(clip_id).is_none() {
        return Vec::new();
    }
    let mut visited = HashSet::new();
    let mut ordered = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    visited.insert(clip_id.to_string());
    queue.push_back(clip_id.to_string());
    while let Some(current) = queue.pop_front() {
        ordered.push(current.clone());
        let mut push = |candidate: EntityId| {
            if project.find_clip(&candidate).is_some() && visited.insert(candidate.clone()) {
                queue.push_back(candidate);
            }
        };
        push(linked_audio_id(&current));
        if let Some(parent) = linked_parent_id(&current) {
            push(parent.to_string());
        }
        if let Some(group_id) = project
            .find_clip(&current)
            .and_then(|clip| clip.adjust.group_id.as_ref())
        {
            for clip in project.tracks.iter().flat_map(|track| &track.clips) {
                if clip.adjust.group_id.as_ref() == Some(group_id) {
                    push(clip.id.clone());
                }
            }
        }
    }
    ordered
}

pub fn clip_is_linked_or_grouped(project: &ProjectSchema, clip_id: &str) -> bool {
    let Some(clip) = project.find_clip(clip_id) else {
        return false;
    };
    if let Some(parent) = linked_parent_id(clip_id)
        && project.find_clip(parent).is_some()
    {
        return true;
    }
    let linked_len = clip_id.len() + LINKED_SUFFIX.len();
    let group_id = clip.adjust.group_id.as_ref();
    project.tracks.iter().flat_map(|t| &t.clips).any(|c| {
        (c.id.len() == linked_len && c.id.starts_with(clip_id) && c.id.ends_with(LINKED_SUFFIX))
            || (group_id.is_some() && c.id != clip_id && c.adjust.group_id.as_ref() == group_id)
    })
}

pub fn snap_to_frame(time_us: TimeUs, fps: Rational) -> TimeUs {
    fps.frames_to_us(fps.frame_count_for_us(time_us))
}

pub fn primary_video_track(project: &ProjectSchema) -> Option<&Track> {
    project
        .tracks
        .iter()
        .rfind(|track| track.kind == TrackKind::Video)
}

pub fn bgm_track(project: &ProjectSchema) -> Option<&Track> {
    project
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Audio)
}

pub fn sfx_track(project: &ProjectSchema) -> Option<&Track> {
    let bgm_id = bgm_track(project).map(|t| &t.id);
    project
        .tracks
        .iter()
        .rfind(|track| ProjectSchema::is_sfx_named_track(track) && Some(&track.id) != bgm_id)
        .or_else(|| {
            project.tracks.iter().rfind(|track| {
                track.kind == TrackKind::Audio
                    && Some(&track.id) != bgm_id
                    && track.name != "Game Audio"
                    && !track.clips.iter().any(|c| c.id.ends_with("-audio"))
            })
        })
        .or_else(|| {
            project
                .tracks
                .iter()
                .rfind(|track| track.kind == TrackKind::Audio)
        })
}

pub fn split_clip(clip: &Clip, at_us: TimeUs, right_id: EntityId) -> (Clip, Clip) {
    let local_us = at_us
        .saturating_sub(clip.timeline_start_us)
        .min(clip.duration_us);
    let (left_keyframes, right_keyframes) = split_keyframes(&clip.velocity.keyframes, local_us);
    let mut left = clip.clone();
    left.duration_us = local_us;
    left.velocity.keyframes = left_keyframes;
    left.markers
        .retain(|marker| marker.local_time_us < local_us);
    left.beat_pins.retain(|pin| pin.local_time_us < local_us);
    left.adjust.fade_out_us = 0;
    left.adjust.fade_in_us = left.adjust.fade_in_us.min(local_us);

    let mut right = clip.clone();
    right.id = right_id;
    right.timeline_start_us = at_us;
    right.duration_us = clip.duration_us.saturating_sub(local_us);
    let split_src = source_us_at(clip, local_us);
    right.source_in_us = if split_src.is_finite() {
        split_src.max(0.0).round() as TimeUs
    } else {
        clip.source_in_us
    };
    right.velocity.keyframes = right_keyframes;
    right.markers = clip
        .markers
        .iter()
        .filter(|marker| marker.local_time_us >= local_us)
        .map(|marker| ClipMarker {
            id: new_entity_id(),
            local_time_us: marker.local_time_us - local_us,
            ..marker.clone()
        })
        .collect();
    right.beat_pins = clip
        .beat_pins
        .iter()
        .filter(|pin| pin.local_time_us >= local_us)
        .map(|pin| BeatPin {
            id: new_entity_id(),
            local_time_us: pin.local_time_us - local_us,
            ..pin.clone()
        })
        .collect();
    for effect in &mut right.effects {
        effect.id = new_entity_id();
    }
    right.adjust.transition_in = None;
    right.adjust.fade_in_us = 0;
    right.adjust.fade_out_us = right.adjust.fade_out_us.min(right.duration_us);
    let neg_local = i64::try_from(local_us).unwrap_or(i64::MAX).saturating_neg();
    right.adjust.param_tracks = clip
        .adjust
        .param_tracks
        .iter()
        .map(|track| track.shifted(neg_local))
        .collect();
    (left, right)
}

fn is_flat(a: &VelocityKeyframe, b: &VelocityKeyframe) -> bool {
    a.speed == b.speed && a.handle_out[1] == 0.0 && b.handle_in[1] == 0.0
}

fn finite_speed(value: f32) -> f64 {
    if value.is_finite() {
        f64::from(value).clamp(f64::from(MIN_VELOCITY_SPEED), f64::from(MAX_VELOCITY_SPEED))
    } else {
        1.0
    }
}

fn grow_head(clip: &mut Clip, by_us: TimeUs, keeps_source_in: bool) {
    let head_speed = clip
        .velocity
        .keyframes
        .first()
        .filter(|_| clip.velocity.enabled)
        .map_or(1.0, |kf| finite_speed(kf.speed));
    let keyframes = &mut clip.velocity.keyframes;
    let starts_flat = matches!(keyframes.as_slice(), [a, b, ..] if is_flat(a, b));
    let first = keyframes.first().cloned();
    for kf in keyframes.iter_mut() {
        kf.local_time_us = kf.local_time_us.saturating_add(by_us);
    }
    if let Some(first) = first {
        if starts_flat {
            keyframes[0].local_time_us = first.local_time_us;
        } else {
            keyframes[0].handle_in = [0.33, 0.0];
            keyframes.insert(0, VelocityKeyframe::linear(0, first.speed));
        }
    }
    for marker in &mut clip.markers {
        marker.local_time_us = marker.local_time_us.saturating_add(by_us);
    }
    for pin in &mut clip.beat_pins {
        pin.local_time_us = pin.local_time_us.saturating_add(by_us);
    }
    let shift_i64 = i64::try_from(by_us).unwrap_or(i64::MAX);
    for track in &mut clip.adjust.param_tracks {
        *track = track.shifted(shift_i64);
    }
    clip.timeline_start_us = clip.timeline_start_us.saturating_sub(by_us);
    clip.duration_us = clip.duration_us.saturating_add(by_us);
    if !keeps_source_in {
        let consumed_us = (by_us as f64 * head_speed).round() as TimeUs;
        clip.source_in_us = clip.source_in_us.saturating_sub(consumed_us);
    }
}

fn grow_tail(clip: &mut Clip, duration_us: TimeUs) {
    let keyframes = &mut clip.velocity.keyframes;
    if let Some(last) = keyframes.last().cloned() {
        let index = keyframes.len() - 1;
        let ends_flat = index > 0 && is_flat(&keyframes[index - 1], &last);
        if ends_flat {
            keyframes[index].local_time_us = duration_us;
        } else {
            keyframes[index].handle_out = [0.33, 0.0];
            keyframes.push(VelocityKeyframe::linear(duration_us, last.speed));
        }
    }
    clip.duration_us = duration_us;
}

fn cut_head(clip: &mut Clip, start_us: TimeUs) {
    let (_, right) = split_clip(clip, start_us, clip.id.clone());
    let kept = &clip.adjust;
    let (transition_in, fade_in_us) = (kept.transition_in, kept.fade_in_us);
    *clip = right;
    clip.adjust.transition_in = transition_in;
    clip.adjust.fade_in_us = fade_in_us.min(clip.duration_us);
}

fn cut_tail(clip: &mut Clip, end_us: TimeUs) {
    let fade_out_us = clip.adjust.fade_out_us;
    let (left, _) = split_clip(clip, end_us, new_entity_id());
    *clip = left;
    clip.adjust.fade_out_us = fade_out_us.min(clip.duration_us);
}

struct TrimLimits {
    earliest_us: TimeUs,
    latest_us: TimeUs,
    min_duration_us: TimeUs,
    asset_duration_us: Option<TimeUs>,
}

fn trim_edge(clip: &mut Clip, edge: ClipEdge, target_us: TimeUs, limits: &TrimLimits) {
    let has_media = clip.asset_id.is_some();
    match edge {
        ClipEdge::Start => {
            let head_speed = clip
                .velocity
                .keyframes
                .first()
                .filter(|_| clip.velocity.enabled)
                .map_or(1.0, |kf| finite_speed(kf.speed));
            let headroom_us = if has_media {
                (clip.source_in_us as f64 / head_speed) as TimeUs
            } else {
                UNLIMITED_US
            };
            let earliest_us = clip
                .timeline_start_us
                .saturating_sub(headroom_us)
                .max(limits.earliest_us.min(clip.timeline_start_us));
            let latest_us = clip
                .end_us()
                .saturating_sub(limits.min_duration_us)
                .max(clip.timeline_start_us);
            let start_us = target_us.clamp(earliest_us, latest_us);
            if start_us > clip.timeline_start_us {
                cut_head(clip, start_us);
            } else if start_us < clip.timeline_start_us {
                let by_us = clip.timeline_start_us - start_us;
                grow_head(clip, by_us, !has_media);
            }
        }
        ClipEdge::End => {
            let tail_speed = clip
                .velocity
                .keyframes
                .last()
                .filter(|_| clip.velocity.enabled)
                .map_or(1.0, |kf| finite_speed(kf.speed));
            let tailroom_us = match limits.asset_duration_us {
                Some(asset_us) => {
                    let used_us = source_us_at(clip, clip.duration_us);
                    ((asset_us as f64 - used_us).max(0.0) / tail_speed) as TimeUs
                }
                None => UNLIMITED_US,
            };
            let latest_us = clip
                .end_us()
                .saturating_add(tailroom_us)
                .min(limits.latest_us.max(clip.end_us()));
            let earliest_us = clip
                .timeline_start_us
                .saturating_add(limits.min_duration_us.min(clip.duration_us));
            let end_us = target_us.clamp(earliest_us, latest_us);
            if end_us < clip.end_us() {
                cut_tail(clip, end_us);
            } else if end_us > clip.end_us() {
                grow_tail(clip, end_us - clip.timeline_start_us);
            }
        }
    }
}

pub struct Timeline {
    before: Arc<ProjectSchema>,
    project: ProjectSchema,
    follows_links: bool,
}

impl Timeline {
    pub fn new(project: Arc<ProjectSchema>, follows_links: bool) -> Self {
        Self {
            project: (*project).clone(),
            before: project,
            follows_links,
        }
    }

    pub fn project(&self) -> &ProjectSchema {
        &self.project
    }

    pub fn into_ops(self) -> Vec<ProjectOp> {
        let locate = |project: &ProjectSchema| -> HashMap<EntityId, EntityId> {
            project
                .tracks
                .iter()
                .flat_map(|track| {
                    track
                        .clips
                        .iter()
                        .map(|clip| (clip.id.clone(), track.id.clone()))
                })
                .collect()
        };
        let before_tracks: HashSet<&str> = self
            .before
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect();
        let after = locate(&self.project);
        let mut ops: Vec<ProjectOp> = Vec::new();
        for (index, track) in self.project.tracks.iter().enumerate() {
            if !before_tracks.contains(track.id.as_str()) {
                let mut empty_track = track.clone();
                empty_track.clips.clear();
                ops.push(ProjectOp::InsertTrack {
                    index: index as u32,
                    track: empty_track,
                });
            }
        }
        ops.extend(
            self.before
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter().map(move |clip| (track, clip)))
                .filter(|(track, clip)| after.get(&clip.id) != Some(&track.id))
                .map(|(_, clip)| ProjectOp::RemoveClip {
                    clip_id: clip.id.clone(),
                }),
        );
        for track in &self.project.tracks {
            let previous = self.before.tracks.iter().find(|old| old.id == track.id);
            for clip in &track.clips {
                let is_unchanged =
                    previous.is_some_and(|old| old.clips.iter().any(|known| known == clip));
                if !is_unchanged {
                    ops.push(ProjectOp::UpsertClip {
                        track_id: track.id.clone(),
                        clip: clip.clone(),
                    });
                }
            }
        }
        if self.before.audio_sync != self.project.audio_sync {
            ops.push(ProjectOp::SetAudioBeatTrack {
                audio_sync: self.project.audio_sync.clone(),
            });
        }
        ops
    }

    fn fps(&self) -> Rational {
        self.project.meta.fps
    }

    fn min_duration_us(&self) -> TimeUs {
        self.fps().frame_duration_us().max(1)
    }

    fn position(&self, clip_id: &str) -> Option<(usize, usize)> {
        self.project
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| !track.locked)
            .find_map(|(track_index, track)| {
                let clip_index = track.clips.iter().position(|clip| clip.id == clip_id)?;
                Some((track_index, clip_index))
            })
    }

    pub fn clip(&self, clip_id: &str) -> Option<&Clip> {
        let (track, clip) = self.position(clip_id)?;
        Some(&self.project.tracks[track].clips[clip])
    }

    pub fn clip_mut(&mut self, clip_id: &str) -> Option<&mut Clip> {
        let (track, clip) = self.position(clip_id)?;
        Some(&mut self.project.tracks[track].clips[clip])
    }

    fn linked_audio(&self, clip_id: &str) -> Option<EntityId> {
        let id = linked_audio_id(clip_id);
        (self.follows_links && self.position(&id).is_some()).then_some(id)
    }

    fn linked_peers(&self, clip_id: &str) -> Vec<EntityId> {
        if !self.follows_links {
            return self
                .position(clip_id)
                .map(|_| vec![clip_id.to_string()])
                .unwrap_or_default();
        }
        clip_link_group(&self.project, clip_id)
            .into_iter()
            .filter(|id| self.position(id).is_some())
            .collect()
    }

    pub fn edit_retimed(&mut self, clip_id: &str, edit: impl FnOnce(&mut Clip)) {
        let audio_id = self.linked_audio(clip_id);
        let Some(clip) = self.clip_mut(clip_id) else {
            return;
        };
        let before = clip.clone();
        edit(clip);
        let (velocity, source_in_us) = (clip.velocity.clone(), clip.source_in_us);
        if velocity == before.velocity && source_in_us == before.source_in_us {
            return;
        }
        if let Some(audio) = audio_id.and_then(|id| self.clip_mut(&id))
            && audio.timeline_start_us == before.timeline_start_us
            && audio.source_in_us == before.source_in_us
        {
            audio.velocity = velocity;
            audio.source_in_us = source_in_us;
        }
    }

    fn asset_duration_us(&self, clip: &Clip) -> Option<TimeUs> {
        let asset = self.project.assets.get(clip.asset_id.as_ref()?)?;
        Some(asset.duration_us)
    }

    fn sort_track(&mut self, track_index: usize) {
        self.project.tracks[track_index]
            .clips
            .sort_by_key(|clip| clip.timeline_start_us);
    }

    fn take(&mut self, clip_id: &str) -> Option<(usize, Clip)> {
        let (track, clip) = self.position(clip_id)?;
        Some((track, self.project.tracks[track].clips.remove(clip)))
    }

    fn put(&mut self, track_index: usize, clip: Clip) {
        self.project.tracks[track_index].clips.push(clip);
        self.sort_track(track_index);
    }

    pub fn split(&mut self, clip_id: &str, at_us: TimeUs) -> Option<EntityId> {
        let (track_index, clip_index) = self.position(clip_id)?;
        let clip = &self.project.tracks[track_index].clips[clip_index];
        let margin_us = self.min_duration_us().min(EDGE_TOLERANCE_US);
        if at_us < clip.timeline_start_us.saturating_add(margin_us)
            || at_us.saturating_add(margin_us) > clip.end_us()
        {
            return None;
        }
        let peers = self.linked_peers(clip_id);
        let right_group = clip.adjust.group_id.as_ref().map(|_| new_entity_id());
        let primary_id = linked_parent_id(clip_id)
            .filter(|parent| peers.iter().any(|peer| peer == parent))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| clip_id.to_string());
        let right_primary = new_entity_id();
        let mut right_ids: HashMap<EntityId, EntityId> = HashMap::new();
        right_ids.insert(primary_id.clone(), right_primary.clone());
        let primary_audio = linked_audio_id(&primary_id);
        if peers.iter().any(|peer| peer == &primary_audio) {
            right_ids.insert(primary_audio, linked_audio_id(&right_primary));
        }
        for peer in &peers {
            right_ids.entry(peer.clone()).or_insert_with(new_entity_id);
        }
        for peer in &peers {
            let Some((ti, ci)) = self.position(peer) else {
                continue;
            };
            let current = self.project.tracks[ti].clips[ci].clone();
            let next_id = right_ids[peer].clone();
            if at_us >= current.timeline_start_us.saturating_add(margin_us)
                && at_us.saturating_add(margin_us) <= current.end_us()
            {
                let (left, mut right) = split_clip(&current, at_us, next_id);
                if right.adjust.group_id.is_some() {
                    right.adjust.group_id = right_group.clone();
                }
                self.project.tracks[ti].clips[ci] = left;
                self.put(ti, right);
            } else if at_us <= current.timeline_start_us {
                let target = &mut self.project.tracks[ti].clips[ci];
                if linked_parent_id(&target.id).is_some() {
                    target.id = next_id;
                }
                if target.adjust.group_id.is_some() {
                    target.adjust.group_id = right_group.clone();
                }
            }
        }
        Some(right_ids[clip_id].clone())
    }

    fn track_has_overlap(&self, track_index: usize, start_us: TimeUs, end_us: TimeUs) -> bool {
        let track = &self.project.tracks[track_index];
        if track.clips.iter().any(|clip| {
            clip.end_us() > start_us.saturating_add(EDGE_TOLERANCE_US)
                && clip.timeline_start_us.saturating_add(EDGE_TOLERANCE_US) < end_us
        }) {
            return true;
        }
        if Some(track_index) == self.bgm_track_index()
            && !self.project.audio_sync.uses_track_clips
            && let Some(bgm_id) = &self.project.audio_sync.bgm_asset_id
            && let Some(asset) = self.project.assets.get(bgm_id)
        {
            let bgm_start = self.project.audio_sync.offset_us;
            let bgm_end = bgm_start.saturating_add(
                self.project
                    .audio_sync
                    .active_bgm_duration_us(asset.duration_us),
            );
            if bgm_end > start_us.saturating_add(EDGE_TOLERANCE_US)
                && bgm_start.saturating_add(EDGE_TOLERANCE_US) < end_us
            {
                return true;
            }
        }
        false
    }

    fn resolve_free_track(
        &mut self,
        preferred_index: usize,
        start_us: TimeUs,
        end_us: TimeUs,
        is_linked_audio: bool,
        skip_track: Option<usize>,
    ) -> usize {
        if !self.track_has_overlap(preferred_index, start_us, end_us) {
            return preferred_index;
        }
        let kind = self.project.tracks[preferred_index].kind;
        let track_count = self.project.tracks.len();
        let mut candidates = Vec::with_capacity(track_count);
        if kind == TrackKind::Video {
            candidates.extend((0..preferred_index).rev());
            candidates.extend((preferred_index + 1)..track_count);
        } else {
            candidates.extend((preferred_index + 1)..track_count);
            candidates.extend((0..preferred_index).rev());
        }
        for idx in candidates {
            if skip_track == Some(idx) {
                continue;
            }
            let track = &self.project.tracks[idx];
            if track.kind != kind || track.locked {
                continue;
            }
            if is_linked_audio && ProjectSchema::is_sfx_named_track(track) {
                continue;
            }
            if !self.track_has_overlap(idx, start_us, end_us) {
                return idx;
            }
        }
        let next_num = self.project.next_available_track_number(kind);
        let name = match kind {
            TrackKind::Video => format!("Video {next_num}"),
            TrackKind::Audio => format!("Audio {next_num}"),
            TrackKind::FxAdjustment if next_num == 1 => "FX Adjustment".to_string(),
            TrackKind::FxAdjustment => format!("FX Adjustment {next_num}"),
        };
        let insert_at = self.project.track_insert_index(kind, next_num);
        self.project
            .tracks
            .insert(insert_at, Track::new(name, kind));
        insert_at
    }

    fn bgm_track_index(&self) -> Option<usize> {
        self.project
            .tracks
            .iter()
            .position(|track| track.kind == TrackKind::Audio)
    }

    fn materialize_virtual_bgm(&mut self) {
        if let Some(bgm_idx) = self.bgm_track_index() {
            self.materialize_virtual_bgm_on(bgm_idx);
        }
    }

    fn materialize_virtual_bgm_on(&mut self, target_idx: usize) -> Option<EntityId> {
        if self.project.audio_sync.uses_track_clips {
            return None;
        }
        let bgm_id = self.project.audio_sync.bgm_asset_id.clone()?;
        let asset = self.project.assets.get(&bgm_id).cloned()?;
        let bgm_idx = self.bgm_track_index()?;
        if self.project.tracks[bgm_idx].locked || self.project.tracks.get(target_idx)?.locked {
            return None;
        }
        let sync = &self.project.audio_sync;
        let duration_us = sync.active_bgm_duration_us(asset.duration_us).max(1);
        let mut clip = crate::handle::clip_from_asset(&asset, sync.offset_us);
        let clip_id = clip.id.clone();
        clip.duration_us = duration_us;
        clip.source_in_us = sync.trim_start_us;
        clip.volume_db = sync.volume_db;
        clip.muted = sync.muted;
        clip.audio_muted = sync.muted;
        clip.adjust.fade_in_us = (u64::from(sync.fade_in_ms) * 1_000).min(duration_us);
        clip.adjust.fade_out_us = (u64::from(sync.fade_out_ms) * 1_000).min(duration_us);
        self.project.audio_sync.uses_track_clips = true;
        let skip = (target_idx != bgm_idx).then_some(bgm_idx);
        let resolved_idx = self.resolve_free_track(
            target_idx,
            clip.timeline_start_us,
            clip.end_us(),
            false,
            skip,
        );
        self.put(resolved_idx, clip);
        Some(clip_id)
    }

    pub fn place(&mut self, track_id: &str, clip: Clip) -> bool {
        let Some(preferred_index) = self
            .project
            .tracks
            .iter()
            .position(|track| track.id == track_id && !track.locked)
        else {
            return false;
        };
        let is_linked_audio = linked_parent_id(&clip.id).is_some();
        let target_index = self.resolve_free_track(
            preferred_index,
            clip.timeline_start_us,
            clip.end_us(),
            is_linked_audio,
            None,
        );
        if Some(target_index) == self.bgm_track_index() {
            self.materialize_virtual_bgm();
        }
        self.put(target_index, clip);
        true
    }

    fn with_links(&self, clip_ids: &[EntityId]) -> Vec<EntityId> {
        let mut seen = HashSet::new();
        clip_ids
            .iter()
            .flat_map(|id| self.linked_peers(id))
            .filter(|id| seen.insert(id.clone()))
            .collect()
    }

    fn lane_after(&self, track_index: usize, lane_shift: i32) -> Option<usize> {
        let kind = self.project.tracks[track_index].kind;
        let lanes: Vec<usize> = self
            .project
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.kind == kind)
            .map(|(index, _)| index)
            .collect();
        let lane = lanes.iter().position(|index| *index == track_index)? as i32;
        let target_lane = lane.checked_add(lane_shift)?;
        let target = *lanes.get(usize::try_from(target_lane).ok()?)?;
        (!self.project.tracks[target].locked).then_some(target)
    }

    pub fn move_clips(&mut self, clip_ids: &[EntityId], delta_us: i64, lane_shift: i32) {
        let moving = self.with_links(clip_ids);
        let earliest_us = moving
            .iter()
            .filter_map(|id| self.clip(id))
            .map(|clip| clip.timeline_start_us)
            .min()
            .unwrap_or(0);
        let min_delta = -i64::try_from(earliest_us).unwrap_or(i64::MAX);
        let delta_us = delta_us.max(min_delta);
        let selected: HashSet<&EntityId> = clip_ids.iter().collect();
        let shift_kind = clip_ids
            .iter()
            .find_map(|id| self.position(id))
            .map(|(track, _)| self.project.tracks[track].kind);
        let shifts_kind =
            |id: &EntityId, kind: TrackKind| selected.contains(id) && Some(kind) == shift_kind;
        let can_shift = moving
            .iter()
            .filter_map(|id| self.position(id).map(|(track, _)| (id, track)))
            .filter(|(id, track)| shifts_kind(id, self.project.tracks[*track].kind))
            .all(|(_, track)| self.lane_after(track, lane_shift).is_some());
        let lane_shift = if can_shift { lane_shift } else { 0 };
        let fps = self.fps();
        let lifted: Vec<(EntityId, EntityId, Clip)> = moving
            .iter()
            .filter_map(|id| {
                let (track, mut clip) = self.take(id)?;
                let target_track = if shifts_kind(id, self.project.tracks[track].kind) {
                    self.lane_after(track, lane_shift).unwrap_or(track)
                } else {
                    track
                };
                let start_us = clip.timeline_start_us.saturating_add_signed(delta_us);
                let on_grid = snap_to_frame(start_us, fps);
                clip.timeline_start_us = if on_grid.abs_diff(start_us) <= 2 {
                    on_grid
                } else {
                    start_us
                };
                Some((
                    self.project.tracks[track].id.clone(),
                    self.project.tracks[target_track].id.clone(),
                    clip,
                ))
            })
            .collect();
        for (origin_id, preferred_id, clip) in lifted {
            let Some(preferred_idx) = self
                .project
                .tracks
                .iter()
                .position(|track| track.id == preferred_id && !track.locked)
            else {
                continue;
            };
            let skip = (preferred_id != origin_id)
                .then(|| self.project.tracks.iter().position(|t| t.id == origin_id))
                .flatten();
            let is_linked_audio = linked_parent_id(&clip.id).is_some();
            let target_idx = self.resolve_free_track(
                preferred_idx,
                clip.timeline_start_us,
                clip.end_us(),
                is_linked_audio,
                skip,
            );
            if Some(target_idx) == self.bgm_track_index() {
                self.materialize_virtual_bgm();
            }
            self.put(target_idx, clip);
        }
    }

    fn trim_limits(&self, clip_id: &str, is_bounded: bool) -> Option<TrimLimits> {
        let (track_index, clip_index) = self.position(clip_id)?;
        let track = &self.project.tracks[track_index];
        let clip = &track.clips[clip_index];
        let (mut earliest_us, mut latest_us) = (0, UNLIMITED_US);
        if is_bounded && track.kind != TrackKind::Audio {
            for other in track.clips.iter().filter(|other| other.id != clip.id) {
                if other.timeline_start_us < clip.timeline_start_us {
                    earliest_us = earliest_us.max(other.end_us());
                } else {
                    latest_us = latest_us.min(other.timeline_start_us);
                }
            }
        }
        Some(TrimLimits {
            earliest_us,
            latest_us,
            min_duration_us: self.min_duration_us(),
            asset_duration_us: self.asset_duration_us(clip),
        })
    }

    fn trim_one(&mut self, clip_id: &str, edge: ClipEdge, target_us: TimeUs, is_bounded: bool) {
        if let Some(limits) = self.trim_limits(clip_id, is_bounded)
            && let Some(clip) = self.clip_mut(clip_id)
        {
            trim_edge(clip, edge, target_us, &limits);
        }
    }

    pub fn trim(&mut self, clip_id: &str, edge: ClipEdge, target_us: TimeUs) {
        self.trim_pair(clip_id, edge, target_us, true);
    }

    fn trim_pair(&mut self, clip_id: &str, edge: ClipEdge, target_us: TimeUs, is_bounded: bool) {
        let edge_us = |clip: &Clip| match edge {
            ClipEdge::Start => clip.timeline_start_us,
            ClipEdge::End => clip.end_us(),
        };
        let peers: Vec<EntityId> = self
            .linked_peers(clip_id)
            .into_iter()
            .filter(|id| id != clip_id)
            .collect();
        let Some(before_us) = self.clip(clip_id).map(edge_us) else {
            return;
        };
        self.trim_one(clip_id, edge, target_us, is_bounded);
        let delta_us = signed_delta(
            self.clip(clip_id).map(edge_us).unwrap_or(before_us),
            before_us,
        );
        for peer_id in peers {
            if let Some(peer_us) = self.clip(&peer_id).map(edge_us) {
                self.trim_one(
                    &peer_id,
                    edge,
                    peer_us.saturating_add_signed(delta_us),
                    is_bounded,
                );
            }
        }
    }

    fn shift_following(&mut self, track_index: usize, from_us: TimeUs, delta_us: i64) {
        let following: Vec<EntityId> = self.project.tracks[track_index]
            .clips
            .iter()
            .filter(|clip| clip.timeline_start_us.saturating_add(EDGE_TOLERANCE_US) >= from_us)
            .map(|clip| clip.id.clone())
            .collect();
        for clip_id in self.with_links(&following) {
            if let Some(clip) = self.clip_mut(&clip_id) {
                clip.timeline_start_us = clip.timeline_start_us.saturating_add_signed(delta_us);
            }
        }
        for index in 0..self.project.tracks.len() {
            self.sort_track(index);
        }
    }

    fn shift_following_across_tracks(
        &mut self,
        origin_track: Option<usize>,
        from_us: TimeUs,
        delta_us: i64,
        skip_ids: &HashSet<EntityId>,
    ) -> bool {
        if delta_us == 0 {
            return false;
        }
        let bgm_idx = self.bgm_track_index();
        let bgm_only = origin_track.is_some() && origin_track == bgm_idx;
        let mut seeds = Vec::new();
        for (idx, track) in self.project.tracks.iter().enumerate() {
            if track.locked {
                continue;
            }
            if bgm_only && Some(idx) != bgm_idx {
                continue;
            }
            if !bgm_only && Some(idx) == bgm_idx {
                continue;
            }
            for clip in &track.clips {
                if !skip_ids.contains(&clip.id)
                    && clip.timeline_start_us.saturating_add(EDGE_TOLERANCE_US) >= from_us
                {
                    seeds.push(clip.id.clone());
                }
            }
        }
        if seeds.is_empty() {
            return false;
        }
        let moving: Vec<EntityId> = self
            .with_links(&seeds)
            .into_iter()
            .filter(|id| {
                !skip_ids.contains(id)
                    && self
                        .position(id)
                        .is_some_and(|(idx, _)| !self.project.tracks[idx].locked)
            })
            .collect();
        if moving.is_empty() {
            return false;
        }
        let moving_set: HashSet<EntityId> = moving.iter().cloned().collect();
        let mut shifted_any = false;
        if delta_us > 0 {
            for clip_id in &moving {
                if let Some(clip) = self.clip_mut(clip_id) {
                    clip.timeline_start_us = clip.timeline_start_us.saturating_add_signed(delta_us);
                    shifted_any = true;
                }
            }
        } else {
            let want_pull = delta_us.unsigned_abs();
            let mut visited: HashSet<EntityId> = HashSet::new();
            let mut groups: Vec<(TimeUs, Vec<EntityId>)> = Vec::new();
            for clip_id in &moving {
                if !visited.insert(clip_id.clone()) {
                    continue;
                }
                let group: Vec<EntityId> = self
                    .linked_peers(clip_id)
                    .into_iter()
                    .filter(|id| moving_set.contains(id))
                    .collect();
                for id in &group {
                    visited.insert(id.clone());
                }
                let earliest = group
                    .iter()
                    .filter_map(|id| self.clip(id))
                    .map(|clip| clip.timeline_start_us)
                    .min()
                    .unwrap_or(0);
                groups.push((earliest, group));
            }
            groups.sort_by_key(|(earliest, _)| *earliest);
            for (_, group) in groups {
                let group_set: HashSet<&str> = group.iter().map(String::as_str).collect();
                let mut allowed = want_pull;
                for id in &group {
                    let Some((idx, clip_idx)) = self.position(id) else {
                        continue;
                    };
                    let start_us = self.project.tracks[idx].clips[clip_idx].timeline_start_us;
                    let barrier_end = self.project.tracks[idx]
                        .clips
                        .iter()
                        .filter(|other| {
                            !group_set.contains(other.id.as_str())
                                && other.timeline_start_us <= start_us
                        })
                        .map(Clip::end_us)
                        .max()
                        .unwrap_or(0);
                    allowed = allowed.min(start_us.saturating_sub(barrier_end));
                }
                if allowed > 0 {
                    for id in &group {
                        if let Some(clip) = self.clip_mut(id) {
                            clip.timeline_start_us = clip.timeline_start_us.saturating_sub(allowed);
                            shifted_any = true;
                        }
                    }
                }
            }
        }
        if shifted_any {
            for index in 0..self.project.tracks.len() {
                self.sort_track(index);
            }
        }
        shifted_any
    }

    pub fn ripple_trim(&mut self, clip_id: &str, edge: ClipEdge, target_us: TimeUs) {
        let Some((track_index, _)) = self.position(clip_id) else {
            return;
        };
        if self.project.tracks[track_index].locked {
            return;
        }
        let Some(before) = self.clip(clip_id).cloned() else {
            return;
        };
        let peers = self.linked_peers(clip_id);
        self.trim_pair(clip_id, edge, target_us, false);
        let Some(after) = self.clip(clip_id) else {
            return;
        };
        let delta_us = signed_delta(after.duration_us, before.duration_us);
        if edge == ClipEdge::Start {
            let shift_us = signed_delta(before.timeline_start_us, after.timeline_start_us);
            for id in &peers {
                if let Some(clip) = self.clip_mut(id) {
                    clip.timeline_start_us = clip.timeline_start_us.saturating_add_signed(shift_us);
                }
            }
        }
        let skip_ids: HashSet<EntityId> = peers.into_iter().collect();
        self.shift_following_across_tracks(Some(track_index), before.end_us(), delta_us, &skip_ids);
    }

    pub fn ripple_trim_many(
        &mut self,
        clip_ids: &[EntityId],
        edge: ClipEdge,
        target_us: TimeUs,
    ) -> Option<TimeUs> {
        let mut seen: HashSet<EntityId> = HashSet::new();
        let mut primaries: Vec<(usize, Clip, Vec<EntityId>)> = Vec::new();
        for id in clip_ids {
            if seen.contains(id) {
                continue;
            }
            let Some((track_index, _)) = self.position(id) else {
                continue;
            };
            if self.project.tracks[track_index].locked {
                continue;
            }
            let Some(before) = self.clip(id).cloned() else {
                continue;
            };
            if target_us <= before.timeline_start_us || target_us >= before.end_us() {
                continue;
            }
            let peers = self.linked_peers(id);
            for peer in &peers {
                seen.insert(peer.clone());
            }
            primaries.push((track_index, before, peers));
        }
        if primaries.is_empty() {
            return None;
        }
        let origin_track = Some(primaries[0].0);
        let anchor_start_us = primaries[0].1.timeline_start_us;
        let mut skip_ids: HashSet<EntityId> = HashSet::new();
        let mut from_us = TimeUs::MAX;
        let mut ripple_delta_us: i64 = 0;
        let mut trimmed_any = false;
        for (_, before, peers) in primaries {
            self.trim_pair(&before.id, edge, target_us, false);
            let Some(after) = self.clip(&before.id).cloned() else {
                continue;
            };
            let delta_us = signed_delta(after.duration_us, before.duration_us);
            if delta_us != 0 {
                trimmed_any = true;
            }
            if edge == ClipEdge::Start {
                let shift_us = signed_delta(before.timeline_start_us, after.timeline_start_us);
                for id in &peers {
                    if let Some(clip) = self.clip_mut(id) {
                        clip.timeline_start_us =
                            clip.timeline_start_us.saturating_add_signed(shift_us);
                    }
                }
            }
            from_us = from_us.min(before.end_us());
            if ripple_delta_us == 0 || delta_us < ripple_delta_us {
                ripple_delta_us = delta_us;
            }
            skip_ids.extend(peers);
        }
        if !trimmed_any {
            return None;
        }
        self.shift_following_across_tracks(origin_track, from_us, ripple_delta_us, &skip_ids);
        Some(if edge == ClipEdge::Start {
            anchor_start_us
        } else {
            target_us
        })
    }

    pub fn ripple_close_gap(&mut self, time_us: TimeUs, is_start: bool) -> Option<TimeUs> {
        let bgm_idx = self.bgm_track_index();
        let has_spanning = self
            .project
            .tracks
            .iter()
            .enumerate()
            .filter(|(idx, track)| !track.locked && Some(*idx) != bgm_idx)
            .flat_map(|(_, track)| track.clips.iter())
            .any(|clip| clip.timeline_start_us < time_us && time_us < clip.end_us());
        if has_spanning {
            return None;
        }
        let empty = HashSet::new();
        if is_start {
            let prev_end_us = self
                .project
                .tracks
                .iter()
                .enumerate()
                .filter(|(idx, track)| !track.locked && Some(*idx) != bgm_idx)
                .flat_map(|(_, track)| track.clips.iter())
                .filter(|clip| clip.end_us() <= time_us.saturating_add(EDGE_TOLERANCE_US))
                .map(Clip::end_us)
                .max()
                .unwrap_or(0);
            if prev_end_us.saturating_add(EDGE_TOLERANCE_US) >= time_us {
                return None;
            }
            let gap_us = time_us - prev_end_us;
            let neg_gap = i64::try_from(gap_us).unwrap_or(i64::MAX).saturating_neg();
            self.shift_following_across_tracks(None, time_us, neg_gap, &empty)
                .then_some(prev_end_us)
        } else {
            let next_start_us = self
                .project
                .tracks
                .iter()
                .enumerate()
                .filter(|(idx, track)| !track.locked && Some(*idx) != bgm_idx)
                .flat_map(|(_, track)| track.clips.iter())
                .filter(|clip| clip.timeline_start_us.saturating_add(EDGE_TOLERANCE_US) >= time_us)
                .map(|clip| clip.timeline_start_us)
                .min()?;
            if next_start_us <= time_us.saturating_add(EDGE_TOLERANCE_US) {
                return None;
            }
            let gap_us = next_start_us - time_us;
            let neg_gap = i64::try_from(gap_us).unwrap_or(i64::MAX).saturating_neg();
            self.shift_following_across_tracks(None, next_start_us, neg_gap, &empty)
                .then_some(time_us)
        }
    }

    pub fn slip(&mut self, clip_id: &str, delta_source_us: i64) {
        let Some(clip) = self.clip(clip_id) else {
            return;
        };
        let used_us = source_us_at(clip, clip.duration_us) - clip.source_in_us as f64;
        let latest_us = self
            .asset_duration_us(clip)
            .map_or(UNLIMITED_US, |asset_us| {
                (asset_us as f64 - used_us).max(0.0) as TimeUs
            })
            .max(clip.source_in_us);
        let before_us = clip.source_in_us;
        let after_us = before_us
            .saturating_add_signed(delta_source_us)
            .min(latest_us);
        let applied_us = signed_delta(after_us, before_us);
        for id in self.with_links(&[clip_id.to_string()]) {
            if let Some(clip) = self.clip_mut(&id) {
                clip.source_in_us = clip.source_in_us.saturating_add_signed(applied_us);
                for pin in &mut clip.beat_pins {
                    pin.source_time_us = pin.source_time_us.saturating_add_signed(applied_us);
                }
            }
        }
    }

    pub fn set_average_speed(&mut self, clip_id: &str, speed: f64) {
        if !speed.is_finite() {
            return;
        }
        let Some(current) = self.clip(clip_id).map(average_speed) else {
            return;
        };
        let speed = speed.clamp(MIN_VELOCITY_SPEED.into(), MAX_VELOCITY_SPEED.into());
        let factor = speed / current.max(1e-6);
        let min_duration_us = self.min_duration_us();
        let fps = self.fps();
        for id in self.with_links(&[clip_id.to_string()]) {
            let Some(limits) = self.trim_limits(&id, true) else {
                continue;
            };
            let Some(clip) = self.clip_mut(&id) else {
                continue;
            };
            let old_duration_us = clip.duration_us;
            if !is_retimed(&clip.velocity) {
                clip.velocity.keyframes.clear();
            }
            ensure_keyframes(&mut clip.velocity, old_duration_us);
            rescale_curve(&mut clip.velocity, factor);
            clip.duration_us = (old_duration_us as f64 / factor)
                .round()
                .max(min_duration_us as f64) as TimeUs;
            let ratio = clip.duration_us as f64 / old_duration_us.max(1) as f64;
            let rescale = |time_us: &mut TimeUs| {
                *time_us = (*time_us as f64 * ratio).round() as TimeUs;
            };
            clip.markers
                .iter_mut()
                .for_each(|marker| rescale(&mut marker.local_time_us));
            clip.beat_pins
                .iter_mut()
                .for_each(|pin| rescale(&mut pin.local_time_us));
            clip.adjust
                .param_tracks
                .iter_mut()
                .flat_map(|track| &mut track.keyframes)
                .for_each(|kf| rescale(&mut kf.local_time_us));
            let end_us = snap_to_frame(clip.end_us(), fps)
                .min(limits.latest_us)
                .max(clip.timeline_start_us.saturating_add(min_duration_us));
            if end_us < clip.end_us() {
                cut_tail(clip, end_us);
            } else {
                clip.duration_us = end_us.saturating_sub(clip.timeline_start_us);
            }
            clip.adjust.fade_in_us = clip.adjust.fade_in_us.min(clip.duration_us);
            clip.adjust.fade_out_us = clip.adjust.fade_out_us.min(clip.duration_us);
        }
    }

    pub fn delete(&mut self, clip_ids: &[EntityId]) {
        for id in self.with_links(clip_ids) {
            self.take(&id);
        }
    }

    pub fn ripple_delete(&mut self, clip_ids: &[EntityId]) {
        let all = self.with_links(clip_ids);
        let mut shifted_groups: HashSet<EntityId> = HashSet::new();
        let mut removed: Vec<(usize, TimeUs, TimeUs)> = Vec::new();
        for id in &all {
            let is_secondary_link =
                linked_parent_id(id).is_some_and(|parent| all.iter().any(|c| c == parent));
            let Some((track, clip)) = self.take(id) else {
                continue;
            };
            let is_secondary_group = clip
                .adjust
                .group_id
                .as_ref()
                .is_some_and(|gid| !shifted_groups.insert(gid.clone()));
            if !is_secondary_link && !is_secondary_group {
                removed.push((track, clip.timeline_start_us, clip.duration_us));
            }
        }
        removed.sort_by_key(|(_, start_us, _)| std::cmp::Reverse(*start_us));
        for (track_index, start_us, duration_us) in removed {
            let neg_dur = i64::try_from(duration_us)
                .unwrap_or(i64::MAX)
                .saturating_neg();
            self.shift_following(track_index, start_us, neg_dur);
        }
    }

    pub fn copies_of(&self, clip_ids: &[EntityId]) -> Vec<(EntityId, Clip)> {
        self.with_links(clip_ids)
            .iter()
            .filter_map(|id| {
                let (track, clip) = self.position(id)?;
                let track = &self.project.tracks[track];
                Some((track.id.clone(), track.clips[clip].clone()))
            })
            .collect()
    }

    pub fn paste(&mut self, copies: &[(EntityId, Clip)], at_us: TimeUs) -> Vec<EntityId> {
        let Some(origin_us) = copies.iter().map(|(_, clip)| clip.timeline_start_us).min() else {
            return Vec::new();
        };
        let mut renamed: HashMap<&str, EntityId> = HashMap::new();
        let mut remapped_groups: HashMap<EntityId, EntityId> = HashMap::new();
        for (_, clip) in copies {
            renamed.insert(&clip.id, new_entity_id());
            if let Some(gid) = &clip.adjust.group_id {
                remapped_groups
                    .entry(gid.clone())
                    .or_insert_with(new_entity_id);
            }
        }
        let mut pasted = Vec::new();
        for (track_id, clip) in copies {
            let new_id = linked_parent_id(&clip.id)
                .and_then(|parent| renamed.get(parent))
                .map_or_else(
                    || renamed[clip.id.as_str()].clone(),
                    |id| linked_audio_id(id),
                );
            let mut copy = clip.clone();
            copy.id = new_id.clone();
            copy.timeline_start_us =
                at_us.saturating_add(clip.timeline_start_us.saturating_sub(origin_us));
            copy.adjust.transition_in = None;
            copy.adjust.group_id = clip
                .adjust
                .group_id
                .as_ref()
                .and_then(|gid| remapped_groups.get(gid).cloned());
            refresh_cloned_clip_ids(&mut copy);
            let same_track = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == *track_id && !track.locked)
                .map(|track| track.id.clone());
            let fallback = || {
                let kind = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == *track_id)
                    .map(|track| track.kind)
                    .unwrap_or_else(|| {
                        if linked_parent_id(&clip.id).is_some() {
                            TrackKind::Audio
                        } else if let Some(asset) = clip
                            .asset_id
                            .as_ref()
                            .and_then(|id| self.project.assets.get(id))
                        {
                            match asset.kind {
                                MediaKind::Audio => TrackKind::Audio,
                                MediaKind::Video => TrackKind::Video,
                            }
                        } else if clip.asset_id.is_none() {
                            TrackKind::FxAdjustment
                        } else {
                            TrackKind::Video
                        }
                    });
                self.project
                    .tracks
                    .iter()
                    .rfind(|track| track.kind == kind && !track.locked)
                    .map(|track| track.id.clone())
            };
            if let Some(track_id) = same_track.or_else(fallback)
                && self.place(&track_id, copy)
            {
                pasted.push(new_id);
            }
        }
        pasted
    }

    fn roll_cut(&mut self, previous_id: &str, clip_id: &str, target_us: TimeUs) -> bool {
        let min_us = self.min_duration_us();
        let (Some(previous), Some(clip)) = (self.clip(previous_id), self.clip(clip_id)) else {
            return false;
        };
        if target_us < previous.timeline_start_us.saturating_add(min_us)
            || target_us.saturating_add(min_us) > clip.end_us()
        {
            return false;
        }
        let mut trial = Self {
            before: Arc::clone(&self.before),
            project: self.project.clone(),
            follows_links: self.follows_links,
        };
        trial.trim_pair(previous_id, ClipEdge::End, target_us, false);
        trial.trim_pair(clip_id, ClipEdge::Start, target_us, false);
        let is_at = |time_us: Option<TimeUs>| {
            time_us.is_some_and(|time_us| time_us.abs_diff(target_us) <= EDGE_TOLERANCE_US)
        };
        if !is_at(trial.clip(previous_id).map(Clip::end_us)) {
            return false;
        }
        if !is_at(trial.clip(clip_id).map(|clip| clip.timeline_start_us)) {
            for id in trial.with_links(&[clip_id.to_string()]) {
                let asset_us = trial
                    .clip(&id)
                    .and_then(|clip| trial.asset_duration_us(clip));
                let Some(clip) = trial.clip_mut(&id) else {
                    return false;
                };
                let end_us = clip.end_us();
                if end_us < target_us.saturating_add(min_us) {
                    return false;
                }
                grow_tail(clip, end_us.saturating_sub(target_us));
                clip.timeline_start_us = target_us;
                let used_us = source_us_at(clip, clip.duration_us);
                if asset_us.is_some_and(|asset_us| {
                    used_us > asset_us.saturating_add(EDGE_TOLERANCE_US) as f64
                }) {
                    return false;
                }
            }
        }
        self.project = trial.project;
        true
    }

    pub fn snap_track_to_beats(
        &mut self,
        track_id: &str,
        beats: &[TimeUs],
        tolerance_us: TimeUs,
    ) -> usize {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && !track.locked)
        else {
            return 0;
        };
        let ids: Vec<EntityId> = track.clips.iter().map(|clip| clip.id.clone()).collect();
        let mut moved = 0;
        for (index, id) in ids.iter().enumerate() {
            let Some(clip) = self.clip(id) else {
                continue;
            };
            let start_us = clip.timeline_start_us;
            if start_us == 0 {
                continue;
            }
            let Some(target_us) = beats
                .iter()
                .copied()
                .min_by_key(|beat| beat.abs_diff(start_us))
                .filter(|beat| beat.abs_diff(start_us) <= tolerance_us)
            else {
                continue;
            };
            if target_us.abs_diff(start_us) <= EDGE_TOLERANCE_US {
                continue;
            }
            let previous = index
                .checked_sub(1)
                .and_then(|before| self.clip(&ids[before]));
            let previous_end_us = previous.map_or(0, Clip::end_us);
            let touches = |a: TimeUs, b: TimeUs| a.abs_diff(b) <= 2 * EDGE_TOLERANCE_US;
            let is_moved = if previous.is_some() && touches(previous_end_us, start_us) {
                self.roll_cut(&ids[index - 1], id, target_us)
            } else if target_us >= previous_end_us {
                let end_us = clip.end_us();
                let next_start_us = ids
                    .get(index + 1)
                    .and_then(|next| self.clip(next))
                    .map(|next| next.timeline_start_us);
                let delta_us = signed_delta(target_us, start_us);
                let is_free = next_start_us.is_none_or(|next_us| {
                    !touches(next_us, end_us) && end_us.saturating_add_signed(delta_us) <= next_us
                });
                if is_free {
                    self.move_clips(std::slice::from_ref(id), delta_us, 0);
                } else {
                    self.trim(id, ClipEdge::Start, target_us);
                }
                self.clip(id)
                    .is_some_and(|clip| touches(clip.timeline_start_us, target_us))
            } else {
                false
            };
            moved += usize::from(is_moved);
        }
        moved
    }

    pub fn align_impacts(
        &mut self,
        track_id: &str,
        hits: &[TimeUs],
        template: Option<&Clip>,
        tolerance_us: TimeUs,
        peak_of: &dyn Fn(&Clip) -> TimeUs,
    ) -> usize {
        let Some(track_index) = self
            .project
            .tracks
            .iter()
            .position(|track| track.id == track_id && !track.locked)
        else {
            return 0;
        };
        let mut free: Vec<(EntityId, TimeUs)> = self.project.tracks[track_index]
            .clips
            .iter()
            .map(|clip| (clip.id.clone(), peak_of(clip)))
            .collect();
        let template_peak = template.map(peak_of).unwrap_or(0);
        let mut aligned = 0;
        for &hit_us in hits {
            let nearest = free
                .iter()
                .enumerate()
                .filter_map(|(index, (id, peak_us))| {
                    let at_us = self.clip(id)?.timeline_start_us.saturating_add(*peak_us);
                    Some((index, at_us.abs_diff(hit_us)))
                })
                .min_by_key(|(_, distance)| *distance)
                .filter(|(_, distance)| *distance <= tolerance_us);
            if let Some((index, distance_us)) = nearest {
                let (id, peak_us) = free.swap_remove(index);
                if let Some(clip) = self.clip_mut(&id) {
                    clip.timeline_start_us = hit_us.saturating_sub(peak_us);
                    aligned += usize::from(distance_us > 0);
                }
            } else if let Some(template) = template {
                let mut copy = template.clone();
                copy.id = new_entity_id();
                refresh_cloned_clip_ids(&mut copy);
                copy.timeline_start_us = hit_us.saturating_sub(template_peak);
                self.project.tracks[track_index].clips.push(copy);
                aligned += 1;
            }
        }
        self.sort_track(track_index);
        aligned
    }

    pub fn move_bgm(&mut self, offset_us: TimeUs) {
        if self
            .bgm_track_index()
            .is_some_and(|i| self.project.tracks[i].locked)
        {
            return;
        }
        let sync = &mut self.project.audio_sync;
        let delta_us = signed_delta(offset_us, sync.offset_us);
        sync.offset_us = offset_us;
        crate::editing::shift_beats(sync, delta_us);
    }

    pub fn clear_sfx_punch(&mut self) {
        self.project.audio_sync.sfx_punch_gain = 0.0;
    }

    pub fn move_bgm_with_lane(&mut self, offset_us: TimeUs, lane_shift: i32) -> Option<EntityId> {
        if lane_shift == 0 {
            self.move_bgm(offset_us);
            return None;
        }
        let bgm_idx = self.bgm_track_index()?;
        if self.project.tracks[bgm_idx].locked {
            return None;
        }
        let Some(target_idx) = self.lane_after(bgm_idx, lane_shift) else {
            self.move_bgm(offset_us);
            return None;
        };
        self.move_bgm(offset_us);
        self.materialize_virtual_bgm_on(target_idx)
    }
}

fn refresh_cloned_clip_ids(copy: &mut Clip) {
    for kf in &mut copy.velocity.keyframes {
        kf.id = new_entity_id();
    }
    for marker in &mut copy.markers {
        marker.id = new_entity_id();
    }
    for pin in &mut copy.beat_pins {
        pin.id = new_entity_id();
    }
    for effect in &mut copy.effects {
        effect.id = new_entity_id();
    }
}

pub fn beat_times(markers: &[BeatMarker], accepts: impl Fn(&BeatMarker) -> bool) -> Vec<TimeUs> {
    markers
        .iter()
        .filter(|marker| accepts(marker))
        .map(|marker| marker.time_us)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vel_schema::VelocityConfig;

    #[test]
    fn extreme_timestamps_never_overflow_in_split_paste_and_move_bgm() {
        assert_eq!(signed_delta(u64::MAX, 0), i64::MAX);
        assert_eq!(signed_delta(0, u64::MAX), i64::MIN);
        let clip = Clip {
            id: "c1".to_string(),
            asset_id: Some("a1".to_string()),
            name: "c1".to_string(),
            timeline_start_us: u64::MAX - 50_000,
            duration_us: 50_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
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
        let (left, right) = split_clip(&clip, u64::MAX - 25_000, "c2".to_string());
        assert_eq!(left.duration_us, 25_000);
        assert_eq!(right.duration_us, 25_000);

        let mut project =
            ProjectSchema::new("test", 1920, 1080, Rational::FPS_60).with_editing_tracks();
        project.tracks[1].clips.push(clip);
        let mut tl = Timeline::new(Arc::new(project), true);
        let pasted = tl.paste(&tl.copies_of(&["c1".to_string()]), u64::MAX - 10_000);
        assert_eq!(pasted.len(), 1);
        tl.move_bgm(u64::MAX);
        assert_eq!(tl.project().audio_sync.offset_us, u64::MAX);
        tl.ripple_delete(&pasted);

        let mut locked_bgm_project =
            ProjectSchema::new("locked-bgm", 1920, 1080, Rational::FPS_60).with_editing_tracks();
        locked_bgm_project.audio_sync.offset_us = 1_000_000;
        if let Some(bgm) = locked_bgm_project
            .tracks
            .iter_mut()
            .find(|t| t.kind == TrackKind::Audio)
        {
            bgm.locked = true;
        }
        let mut locked_tl = Timeline::new(Arc::new(locked_bgm_project), true);
        locked_tl.move_bgm(3_000_000);
        assert_eq!(locked_tl.project().audio_sync.offset_us, 1_000_000);
    }

    #[test]
    fn extreme_lane_shift_and_short_grouped_peer_in_roll_cut_do_not_panic() {
        let mut project =
            ProjectSchema::new("test", 1920, 1080, Rational::FPS_60).with_editing_tracks();
        let make = |id: &str, start: TimeUs, dur: TimeUs, group: Option<&str>| Clip {
            id: id.to_string(),
            asset_id: None,
            name: id.to_string(),
            timeline_start_us: start,
            duration_us: dur,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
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
            adjust: vel_schema::ClipAdjustments {
                group_id: group.map(str::to_string),
                ..Default::default()
            },
        };
        let video_idx = project
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Video)
            .unwrap();
        let audio_idx = project
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Audio)
            .unwrap();
        project.tracks[video_idx]
            .clips
            .push(make("prev", 0, 2_000_000, None));
        project.tracks[video_idx]
            .clips
            .push(make("next", 2_000_000, 4_000_000, Some("g1")));
        project.tracks[audio_idx]
            .clips
            .push(make("short-peer", 1_000_000, 1_500_000, Some("g1")));
        let mut tl = Timeline::new(Arc::new(project), true);
        tl.move_clips(&["prev".to_string()], 0, i32::MAX);
        tl.move_clips(&["prev".to_string()], 0, i32::MIN);
        let rolled = tl.roll_cut("prev", "next", 3_000_000);
        assert!(!rolled || tl.clip("short-peer").is_some());
    }

    #[test]
    fn paste_and_align_regenerate_nested_ids_and_preserve_audio_fx_fallback_tracks() {
        use std::cell::Cell;
        use vel_schema::{EffectNode, EffectParams, MediaAsset, VelocityStyleTemplate};

        let mut project =
            ProjectSchema::new("test", 1920, 1080, Rational::FPS_60).with_editing_tracks();
        project.tracks.push(Track {
            id: "a2".to_string(),
            kind: TrackKind::Audio,
            name: "SFX 2".to_string(),
            muted: false,
            audio_muted: false,
            solo: false,
            locked: false,
            volume_db: 0.0,
            clips: Vec::new(),
        });
        project.assets.insert(
            "sfx1".to_string(),
            MediaAsset {
                id: "sfx1".to_string(),
                name: "hit.wav".to_string(),
                kind: MediaKind::Audio,
                storage_mode: Default::default(),
                original_path: "hit.wav".to_string(),
                bundle_rel_path: None,
                proxy_rel_path: None,
                waveform_rel_path: None,
                thumbnail_rel_path: None,
                content_hash_xxh3: String::new(),
                file_size_bytes: 1024,
                duration_us: 500_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
                proxy_status: Default::default(),
                is_offline: false,
                corrupt_intervals: Vec::new(),
                game_profile: None,
                highlights: Vec::new(),
                clip_role: Default::default(),
                footage_segments: Vec::new(),
                scene_cuts_us: Vec::new(),
            },
        );
        let audio_track_id = project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .unwrap()
            .id
            .clone();
        let clip = Clip {
            id: "sfx-clip".to_string(),
            asset_id: Some("sfx1".to_string()),
            name: "hit".to_string(),
            timeline_start_us: 100_000,
            duration_us: 500_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: Default::default(),
            effects: vec![EffectNode {
                id: "ef-1".to_string(),
                enabled: true,
                params: EffectParams::PunchZoom {
                    scale: 1.1,
                    anchor_x: 0.5,
                    anchor_y: 0.5,
                    attack_ms: 40,
                    release_ms: 120,
                },
                beat_binding: None,
            }],
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: Default::default(),
            markers: vec![ClipMarker {
                id: "mk-1".to_string(),
                local_time_us: 50_000,
                label: "Hit".to_string(),
                color: "#2D8CEB".to_string(),
            }],
            anchors: Vec::new(),
            beat_pins: vec![BeatPin {
                id: "bp-1".to_string(),
                anchor_id: "anc-1".to_string(),
                beat_marker_id: None,
                local_time_us: 50_000,
                source_time_us: 50_000,
                style: VelocityStyleTemplate::PreKillSlowDip,
                locked: true,
            }],
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        let audio_idx = project
            .tracks
            .iter()
            .position(|t| t.id == audio_track_id)
            .unwrap();
        project.tracks[audio_idx].clips.push(clip.clone());
        project.tracks[audio_idx].locked = true;

        let mut tl = Timeline::new(Arc::new(project), true);
        let pasted = tl.paste(&[(audio_track_id, clip.clone())], 1_000_000);
        assert_eq!(pasted.len(), 1);
        let a2 = tl.project().tracks.iter().find(|t| t.id == "a2").unwrap();
        assert_eq!(a2.clips.len(), 1);
        let pasted_clip = &a2.clips[0];
        assert_ne!(pasted_clip.markers[0].id, "mk-1");
        assert_ne!(pasted_clip.beat_pins[0].id, "bp-1");
        assert_ne!(pasted_clip.effects[0].id, "ef-1");

        let calls = Cell::new(0usize);
        let aligned = tl.align_impacts(
            "a2",
            &[2_000_000, 3_000_000, 4_000_000, 5_000_000],
            Some(&clip),
            100_000,
            &|c| {
                if c.id == "sfx-clip" {
                    calls.set(calls.get() + 1);
                }
                25_000
            },
        );
        assert_eq!(aligned, 4);
        assert_eq!(calls.get(), 1);
        let a2 = tl.project().tracks.iter().find(|t| t.id == "a2").unwrap();
        let marker_ids: HashSet<&str> = a2
            .clips
            .iter()
            .flat_map(|c| c.markers.iter().map(|m| m.id.as_str()))
            .collect();
        assert_eq!(marker_ids.len(), a2.clips.len());

        let short_id = pasted[0].clone();
        tl.set_average_speed(&short_id, 100.0);
        let sped = tl.clip(&short_id).expect("sped");
        assert!(sped.duration_us >= tl.min_duration_us());
        assert!(sped.markers[0].local_time_us > 0);
    }
}
