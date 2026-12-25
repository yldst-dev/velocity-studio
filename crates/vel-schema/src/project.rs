use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::clip_adjust::{BeatSyncSettings, ClipAdjustments};
use crate::effects::{EffectNode, MotionBlurConfig};
use crate::fragmovie::{
    AiRoughCutSpec, AudioFilterCurve, BeatPin, ClipAnchor, ClipRole, FootageSegment, GameProfile,
    HighlightCandidate, SongSection,
};
use crate::time::{Rational, TimeRangeUs, TimeUs};
use crate::velocity::VelocityConfig;

pub const CURRENT_SCHEMA_VERSION: u32 = 2;

pub type EntityId = String;

pub fn new_entity_id() -> EntityId {
    Uuid::new_v4().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OutputAspect {
    #[default]
    Landscape16x9,
    Vertical9x16,
}

impl OutputAspect {
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Landscape16x9 => (1920, 1080),
            Self::Vertical9x16 => (1080, 1920),
        }
    }

    pub fn from_dimensions(width: u32, height: u32) -> Self {
        if height > width {
            Self::Vertical9x16
        } else {
            Self::Landscape16x9
        }
    }

    pub fn resized_dimensions(self, width: u32, height: u32) -> (u32, u32) {
        let w = width.max(16) & !1;
        let h = height.max(16) & !1;
        match self {
            Self::Landscape16x9 => {
                if h > w {
                    (h, w)
                } else {
                    (w, h)
                }
            }
            Self::Vertical9x16 => {
                if w > h {
                    (h, w)
                } else {
                    (w, h)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiLocale {
    #[default]
    System,
    En,
    Ko,
}

impl UiLocale {
    pub fn resolve_locale(self) -> Self {
        match self {
            Self::En => Self::En,
            Self::Ko => Self::Ko,
            Self::System => detect_system_locale(),
        }
    }

    pub fn resolve_from_tag(tag: Option<&str>) -> Self {
        let Some(raw) = tag else {
            return Self::En;
        };
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("ko") {
            Self::Ko
        } else {
            Self::En
        }
    }
}

fn detect_system_locale() -> UiLocale {
    static DETECTED: OnceLock<UiLocale> = OnceLock::new();
    *DETECTED.get_or_init(|| {
        for key in ["VEL_LOCALE", "LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                    return UiLocale::resolve_from_tag(Some(trimmed));
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(out) = std::process::Command::new("defaults")
                .args(["read", "-g", "AppleLanguages"])
                .output()
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let cleaned = line
                        .trim()
                        .trim_matches(|c| c == '"' || c == ',' || c == '(' || c == ')');
                    if !cleaned.is_empty() {
                        return UiLocale::resolve_from_tag(Some(cleaned));
                    }
                }
            }
        }
        UiLocale::En
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub id: EntityId,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    #[serde(default)]
    pub output_aspect: OutputAspect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AssetStorageMode {
    #[default]
    CopyToBundle,
    LeaveInPlace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProxyStatus {
    #[default]
    None,
    Pending,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: EntityId,
    pub name: String,
    pub kind: MediaKind,
    pub storage_mode: AssetStorageMode,
    pub original_path: String,
    pub bundle_rel_path: Option<String>,
    pub proxy_rel_path: Option<String>,
    pub waveform_rel_path: Option<String>,
    #[serde(default)]
    pub thumbnail_rel_path: Option<String>,
    pub content_hash_xxh3: String,
    pub file_size_bytes: u64,
    pub duration_us: TimeUs,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<Rational>,
    pub is_vfr: bool,
    pub proxy_status: ProxyStatus,
    pub is_offline: bool,
    pub corrupt_intervals: Vec<TimeRangeUs>,
    #[serde(default)]
    pub game_profile: Option<GameProfile>,
    #[serde(default)]
    pub highlights: Vec<HighlightCandidate>,
    #[serde(default)]
    pub clip_role: ClipRole,
    #[serde(default)]
    pub footage_segments: Vec<FootageSegment>,
    #[serde(default)]
    pub scene_cuts_us: Vec<TimeUs>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BeatKind {
    Kick,
    Snare,
    Drop,
    Downbeat,
    RiserPeak,
    Custom,
    Kill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BeatSource {
    AutoFft,
    NeuralBeat,
    DrumStem,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatMarker {
    pub id: EntityId,
    pub time_us: TimeUs,
    pub kind: BeatKind,
    pub energy: f32,
    pub source: BeatSource,
}

fn default_audio_sfx_punch_gain() -> f32 {
    0.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioBeatTrack {
    pub bgm_asset_id: Option<EntityId>,
    pub offset_us: TimeUs,
    pub bpm: f32,
    pub markers: Vec<BeatMarker>,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub sections: Vec<SongSection>,
    #[serde(default)]
    pub filter_curves: Vec<AudioFilterCurve>,
    #[serde(default)]
    pub sync: BeatSyncSettings,
    #[serde(default)]
    pub trim_start_us: TimeUs,
    #[serde(default)]
    pub trim_end_us: Option<TimeUs>,
    #[serde(default)]
    pub fade_in_ms: u32,
    #[serde(default)]
    pub fade_out_ms: u32,
    #[serde(default = "default_audio_sfx_punch_gain")]
    pub sfx_punch_gain: f32,
    #[serde(default)]
    pub uses_track_clips: bool,
}

impl Default for AudioBeatTrack {
    fn default() -> Self {
        Self {
            bgm_asset_id: None,
            offset_us: 0,
            bpm: 0.0,
            markers: Vec::new(),
            volume_db: 0.0,
            muted: false,
            sections: Vec::new(),
            filter_curves: Vec::new(),
            sync: BeatSyncSettings::default(),
            trim_start_us: 0,
            trim_end_us: None,
            fade_in_ms: 0,
            fade_out_ms: 0,
            sfx_punch_gain: default_audio_sfx_punch_gain(),
            uses_track_clips: false,
        }
    }
}

impl AudioBeatTrack {
    pub fn active_bgm_duration_us(&self, raw_duration_us: TimeUs) -> TimeUs {
        let end = self
            .trim_end_us
            .unwrap_or(raw_duration_us)
            .min(raw_duration_us);
        end.saturating_sub(self.trim_start_us)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Video,
    Audio,
    FxAdjustment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LayerBlendMode {
    #[default]
    Normal,
    Add,
    Screen,
    Multiply,
    Overlay,
}

fn default_opacity() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipMarker {
    pub id: EntityId,
    pub local_time_us: TimeUs,
    pub label: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: EntityId,
    pub asset_id: Option<EntityId>,
    pub name: String,
    pub timeline_start_us: TimeUs,
    pub duration_us: TimeUs,
    pub source_in_us: TimeUs,
    pub velocity: VelocityConfig,
    pub motion_blur: MotionBlurConfig,
    pub effects: Vec<EffectNode>,
    pub volume_db: f32,
    pub muted: bool,
    #[serde(default)]
    pub audio_muted: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub blend_mode: LayerBlendMode,
    #[serde(default)]
    pub markers: Vec<ClipMarker>,
    #[serde(default)]
    pub anchors: Vec<ClipAnchor>,
    #[serde(default)]
    pub beat_pins: Vec<BeatPin>,
    pub connected_to_beat_id: Option<EntityId>,
    #[serde(default)]
    pub adjust: ClipAdjustments,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: EntityId,
    pub name: String,
    pub kind: TrackKind,
    pub muted: bool,
    #[serde(default)]
    pub audio_muted: bool,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub solo: bool,
    pub locked: bool,
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn new(name: impl Into<String>, kind: TrackKind) -> Self {
        Self {
            id: new_entity_id(),
            name: name.into(),
            kind,
            muted: false,
            audio_muted: false,
            volume_db: 0.0,
            solo: false,
            locked: false,
            clips: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LutConfig {
    pub enabled: bool,
    pub name: Option<String>,
    pub path: Option<String>,
    pub intensity: f32,
}

impl Default for LutConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            name: None,
            path: None,
            intensity: 1.0,
        }
    }
}

impl LutConfig {
    pub fn sanitized(mut self) -> Self {
        self.intensity = if self.intensity.is_finite() {
            self.intensity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if self.path.as_deref().is_none_or(|p| p.trim().is_empty()) {
            self.enabled = false;
            self.path = None;
            self.name = None;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSchema {
    pub schema_version: u32,
    pub last_seq: u64,
    pub meta: ProjectMeta,
    pub assets: BTreeMap<EntityId, MediaAsset>,
    pub audio_sync: AudioBeatTrack,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub color_lut: LutConfig,
    #[serde(default)]
    pub auto_twixtor_spec: Option<AiRoughCutSpec>,
    #[serde(default)]
    pub ui_locale: UiLocale,
}

impl ProjectSchema {
    pub fn new(name: impl Into<String>, width: u32, height: u32, fps: Rational) -> Self {
        let w = width.max(16);
        let h = height.max(16);
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            last_seq: 0,
            meta: ProjectMeta {
                id: new_entity_id(),
                name: name.into(),
                width: w,
                height: h,
                fps,
                output_aspect: OutputAspect::from_dimensions(w, h),
            },
            assets: BTreeMap::new(),
            audio_sync: AudioBeatTrack::default(),
            tracks: vec![
                Track::new("FX Adjustment", TrackKind::FxAdjustment),
                Track::new("Video 1", TrackKind::Video),
                Track::new("Audio 1", TrackKind::Audio),
            ],
            color_lut: LutConfig::default(),
            auto_twixtor_spec: None,
            ui_locale: UiLocale::System,
        }
    }

    pub fn with_editing_tracks(mut self) -> Self {
        self.tracks = vec![
            Track::new("FX Adjustment", TrackKind::FxAdjustment),
            Track::new("Video 2", TrackKind::Video),
            Track::new("Video 1", TrackKind::Video),
            Track::new("Audio 1", TrackKind::Audio),
            Track::new("Impact SFX", TrackKind::Audio),
        ];
        self
    }

    pub fn find_clip_mut(&mut self, clip_id: &str) -> Option<&mut Clip> {
        self.tracks
            .iter_mut()
            .flat_map(|t| t.clips.iter_mut())
            .find(|c| c.id == clip_id)
    }

    pub fn set_clip_velocity(&mut self, clip_id: &str, velocity: &VelocityConfig) {
        if let Some(clip) = self.find_clip_mut(clip_id) {
            clip.velocity = velocity.clone().sanitized();
            self.sync_linked_audio_velocity(clip_id);
        }
    }

    pub fn sync_linked_audio_velocity(&mut self, clip_id: &str) {
        let Some(parent) = self.find_clip(clip_id) else {
            return;
        };
        let asset_id = parent.asset_id.clone();
        let start_us = parent.timeline_start_us;
        let source_in_us = parent.source_in_us;
        let velocity = parent.velocity.clone();
        if let Some(audio) = self.find_clip_mut(&format!("{clip_id}-audio"))
            && audio.asset_id == asset_id
            && audio.timeline_start_us == start_us
            && audio.source_in_us == source_in_us
        {
            audio.velocity = velocity;
        }
    }

    pub fn sync_all_linked_audio_velocity(&mut self) {
        let video_ids: Vec<EntityId> = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.velocity.enabled)
            .map(|c| c.id.clone())
            .collect();
        for id in video_ids {
            self.sync_linked_audio_velocity(&id);
        }
    }

    pub fn track_number(track: &Track) -> Option<u32> {
        let trimmed = track.name.trim();
        if track.kind == TrackKind::FxAdjustment && trimmed.eq_ignore_ascii_case("FX Adjustment") {
            return Some(1);
        }
        if let Some(last) = trimmed.split_whitespace().last()
            && let Ok(n) = last.parse::<u32>()
            && n > 0
        {
            return Some(n);
        }
        let stripped = match track.kind {
            TrackKind::Video => trimmed
                .strip_prefix('V')
                .or_else(|| trimmed.strip_prefix('v')),
            TrackKind::Audio => trimmed
                .strip_prefix('A')
                .or_else(|| trimmed.strip_prefix('a')),
            TrackKind::FxAdjustment => trimmed
                .strip_prefix("FX")
                .or_else(|| trimmed.strip_prefix("fx")),
        };
        stripped
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n > 0)
    }

    pub fn track_display_numbers(&self, kind: TrackKind) -> BTreeMap<EntityId, u32> {
        let mut used = std::collections::BTreeSet::new();
        let mut assigned = BTreeMap::new();
        for track in self.tracks.iter().filter(|t| t.kind == kind) {
            if let Some(n) = Self::track_number(track)
                && used.insert(n)
            {
                assigned.insert(track.id.clone(), n);
            }
        }
        for track in self.tracks.iter().filter(|t| t.kind == kind) {
            if !assigned.contains_key(&track.id) {
                let next = (1u32..).find(|n| !used.contains(n)).unwrap_or(1);
                used.insert(next);
                assigned.insert(track.id.clone(), next);
            }
        }
        assigned
    }

    pub fn used_track_numbers(&self, kind: TrackKind) -> std::collections::BTreeSet<u32> {
        self.track_display_numbers(kind).into_values().collect()
    }

    pub fn next_available_track_number(&self, kind: TrackKind) -> u32 {
        let used = self.used_track_numbers(kind);
        (1u32..).find(|n| !used.contains(n)).unwrap_or(1)
    }

    pub fn available_track_numbers(&self, kind: TrackKind, count: usize) -> Vec<u32> {
        let used = self.used_track_numbers(kind);
        (1u32..).filter(|n| !used.contains(n)).take(count).collect()
    }

    pub fn track_insert_index(&self, kind: TrackKind, number: u32) -> usize {
        let nums = self.track_display_numbers(kind);
        match kind {
            TrackKind::FxAdjustment => {
                for (i, t) in self.tracks.iter().enumerate() {
                    if t.kind == TrackKind::FxAdjustment
                        && nums.get(&t.id).copied().unwrap_or(0) > number
                    {
                        return i;
                    }
                }
                self.tracks
                    .iter()
                    .rposition(|t| t.kind == TrackKind::FxAdjustment)
                    .map_or(0, |last| last + 1)
            }
            TrackKind::Video => {
                for (i, t) in self.tracks.iter().enumerate() {
                    if t.kind == TrackKind::Video && nums.get(&t.id).copied().unwrap_or(0) < number
                    {
                        return i;
                    }
                }
                if let Some(last) = self.tracks.iter().rposition(|t| t.kind == TrackKind::Video) {
                    return last + 1;
                }
                self.tracks
                    .iter()
                    .rposition(|t| t.kind == TrackKind::FxAdjustment)
                    .map_or(0, |last| last + 1)
            }
            TrackKind::Audio => {
                for (i, t) in self.tracks.iter().enumerate() {
                    if t.kind == TrackKind::Audio && nums.get(&t.id).copied().unwrap_or(0) > number
                    {
                        return i;
                    }
                }
                self.tracks.len()
            }
        }
    }

    pub fn is_sfx_named_track(track: &Track) -> bool {
        track.kind == TrackKind::Audio && track.name.to_ascii_uppercase().contains("SFX")
    }

    pub fn separate_audio_track_roles(&mut self) -> bool {
        let mut changed = false;
        let has_bgm = self.audio_sync.bgm_asset_id.is_some();

        let audio_indices: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TrackKind::Audio)
            .map(|(i, _)| i)
            .collect();
        if audio_indices.is_empty() {
            return false;
        }

        let bgm_idx = audio_indices[0];
        if has_bgm {
            if Self::is_sfx_named_track(&self.tracks[bgm_idx]) {
                self.tracks[bgm_idx].name = "BGM".to_string();
                changed = true;
            }
            if audio_indices.len() == 1 {
                self.tracks.push(Track::new("Impact SFX", TrackKind::Audio));
                changed = true;
            }
            if !self.tracks[bgm_idx].clips.is_empty() {
                let keep_bgm_clips = self.audio_sync.uses_track_clips;
                let drained = std::mem::take(&mut self.tracks[bgm_idx].clips);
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
                self.tracks[bgm_idx].clips = kept_bgm;
                if !sfx.is_empty() {
                    let sfx_idx = self.ensure_dedicated_sfx_track_index(bgm_idx);
                    self.tracks[sfx_idx].clips.extend(sfx);
                    self.tracks[sfx_idx]
                        .clips
                        .sort_by_key(|c| c.timeline_start_us);
                    changed = true;
                }
                if !linked.is_empty() {
                    let game_idx = self.ensure_dedicated_game_audio_track_index();
                    self.tracks[game_idx].clips.extend(linked);
                    self.tracks[game_idx]
                        .clips
                        .sort_by_key(|c| c.timeline_start_us);
                    changed = true;
                }
            }
        } else if self.tracks[bgm_idx].name.eq_ignore_ascii_case("SFX 1") {
            self.tracks[bgm_idx].name = "Audio 1".to_string();
            changed = true;
        }

        let sfx_track_indices: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.kind == TrackKind::Audio
                    && (Self::is_sfx_named_track(t)
                        || (t.clips.iter().any(|c| c.id.ends_with("-audio"))
                            && t.clips.iter().any(|c| !c.id.ends_with("-audio"))))
            })
            .map(|(i, _)| i)
            .collect();
        let mut displaced_linked = Vec::new();
        for idx in sfx_track_indices {
            if !self.tracks[idx]
                .clips
                .iter()
                .any(|c| c.id.ends_with("-audio"))
            {
                continue;
            }
            let mut kept = Vec::new();
            for clip in std::mem::take(&mut self.tracks[idx].clips) {
                if clip.id.ends_with("-audio") {
                    displaced_linked.push(clip);
                } else {
                    kept.push(clip);
                }
            }
            self.tracks[idx].clips = kept;
        }
        if !displaced_linked.is_empty() {
            let game_idx = self.ensure_dedicated_game_audio_track_index();
            self.tracks[game_idx].clips.extend(displaced_linked);
            self.tracks[game_idx]
                .clips
                .sort_by_key(|c| c.timeline_start_us);
            changed = true;
        }

        changed
    }

    fn ensure_dedicated_sfx_track_index(&mut self, bgm_idx: usize) -> usize {
        if let Some(idx) = self
            .tracks
            .iter()
            .enumerate()
            .rev()
            .find(|(i, t)| *i != bgm_idx && Self::is_sfx_named_track(t))
            .map(|(i, _)| i)
        {
            return idx;
        }
        if let Some(idx) = self
            .tracks
            .iter()
            .enumerate()
            .rev()
            .find(|(i, t)| {
                *i != bgm_idx
                    && t.kind == TrackKind::Audio
                    && t.name != "Game Audio"
                    && !t.clips.iter().any(|c| c.id.ends_with("-audio"))
            })
            .map(|(i, _)| i)
        {
            return idx;
        }
        self.tracks.push(Track::new("Impact SFX", TrackKind::Audio));
        self.tracks.len() - 1
    }

    fn ensure_dedicated_game_audio_track_index(&mut self) -> usize {
        let audio_indices: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TrackKind::Audio)
            .map(|(i, _)| i)
            .collect();
        let bgm_idx = audio_indices.first().copied();
        let sfx_idx = audio_indices
            .iter()
            .copied()
            .rev()
            .find(|&i| Some(i) != bgm_idx && Self::is_sfx_named_track(&self.tracks[i]))
            .or_else(|| audio_indices.last().copied());
        if let Some(&idx) = audio_indices.iter().find(|&&i| {
            Some(i) != bgm_idx
                && !Self::is_sfx_named_track(&self.tracks[i])
                && self.tracks[i].name == "Game Audio"
        }) {
            return idx;
        }
        if let Some(&idx) = audio_indices.iter().find(|&&i| {
            Some(i) != bgm_idx
                && Some(i) != sfx_idx
                && !Self::is_sfx_named_track(&self.tracks[i])
                && self.tracks[i]
                    .clips
                    .iter()
                    .all(|c| c.id.ends_with("-audio"))
        }) {
            return idx;
        }
        let insert_at = sfx_idx
            .filter(|&last| Some(last) != bgm_idx)
            .unwrap_or(self.tracks.len());
        self.tracks
            .insert(insert_at, Track::new("Game Audio", TrackKind::Audio));
        insert_at
    }

    pub fn timeline_end_us(&self) -> TimeUs {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .map(|c| c.timeline_start_us.saturating_add(c.duration_us))
            .max()
            .unwrap_or(0)
    }

    pub fn playback_end_us(&self) -> TimeUs {
        let bgm_end_us = if self.audio_sync.uses_track_clips {
            0
        } else {
            self.audio_sync
                .bgm_asset_id
                .as_ref()
                .and_then(|id| self.assets.get(id))
                .map_or(0, |bgm| {
                    self.audio_sync
                        .offset_us
                        .saturating_add(self.audio_sync.active_bgm_duration_us(bgm.duration_us))
                })
        };
        self.timeline_end_us().max(bgm_end_us)
    }

    pub fn find_clip(&self, clip_id: &str) -> Option<&Clip> {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find(|c| c.id == clip_id)
    }
}
