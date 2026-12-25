use serde::{Deserialize, Serialize};

use crate::diagnostic::EngineDiagnostic;
use crate::effects::{EffectNode, MotionBlurConfig};
use crate::fragmovie::{
    AiRoughCutSpec, AudioFilterCurve, BeatPin, ClipAnchor, ClipRole, FootageSegment, GameProfile,
    HighlightCandidate, SongSection,
};
use crate::project::{
    AssetStorageMode, AudioBeatTrack, BeatMarker, CURRENT_SCHEMA_VERSION, Clip, ClipMarker,
    EntityId, LayerBlendMode, MediaAsset, OutputAspect, ProjectSchema, Track, UiLocale,
};
use crate::time::{Rational, TimeRangeUs, TimeUs};
use crate::velocity::{VelocityConfig, VelocityEngine};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VelocityPreset {
    pub schema_version: u32,
    pub name: String,
    pub velocity: VelocityConfig,
    pub motion_blur: MotionBlurConfig,
    pub effects: Vec<EffectNode>,
}

impl VelocityPreset {
    pub fn from_clip(name: impl Into<String>, clip: &Clip) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            name: name.into(),
            velocity: clip.velocity.clone().sanitized(),
            motion_blur: clip.motion_blur.clone().sanitized(),
            effects: clip.effects.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum ProjectOp {
    UpsertAsset {
        asset: MediaAsset,
    },
    RenameAsset {
        asset_id: EntityId,
        name: String,
    },
    RemoveAsset {
        asset_id: EntityId,
    },
    AddTrack {
        track: Track,
    },
    UpsertClip {
        track_id: EntityId,
        clip: Clip,
    },
    RemoveClip {
        clip_id: EntityId,
    },
    SetClipVelocity {
        clip_id: EntityId,
        velocity: VelocityConfig,
    },
    SetClipMotionBlur {
        clip_id: EntityId,
        motion_blur: MotionBlurConfig,
    },
    SetClipEffects {
        clip_id: EntityId,
        effects: Vec<EffectNode>,
    },
    SetAudioBeatTrack {
        audio_sync: AudioBeatTrack,
    },
    UpsertBeatMarker {
        marker: BeatMarker,
    },
    RemoveBeatMarker {
        marker_id: EntityId,
    },
    SetProjectLut {
        lut: crate::LutConfig,
    },
    SetTrackFlags {
        track_id: EntityId,
        muted: bool,
        locked: bool,
    },
    InsertTrack {
        index: u32,
        track: Track,
    },
    RemoveTrack {
        track_id: EntityId,
    },
    ReorderTrack {
        track_id: EntityId,
        to_index: u32,
    },
    SetTrackAudio {
        track_id: EntityId,
        volume_db: f32,
        audio_muted: bool,
    },
    SetTrackSolo {
        track_id: EntityId,
        solo: bool,
    },
    RenameTrack {
        track_id: EntityId,
        name: String,
    },
    SetProjectMeta {
        name: String,
        width: u32,
        height: u32,
        fps: Rational,
    },
    SetClipAudio {
        clip_id: EntityId,
        volume_db: f32,
        audio_muted: bool,
    },
    SetClipComposite {
        clip_id: EntityId,
        opacity: f32,
        blend_mode: LayerBlendMode,
    },
    UpsertClipMarker {
        clip_id: EntityId,
        marker: ClipMarker,
    },
    RemoveClipMarker {
        clip_id: EntityId,
        marker_id: EntityId,
    },
    SetAssetGameProfile {
        asset_id: EntityId,
        game_profile: Option<GameProfile>,
    },
    SetAssetHighlights {
        asset_id: EntityId,
        highlights: Vec<HighlightCandidate>,
    },
    SetAssetRole {
        asset_id: EntityId,
        clip_role: ClipRole,
    },
    SetAssetFootageSegments {
        asset_id: EntityId,
        footage_segments: Vec<FootageSegment>,
    },
    SetAssetSceneCuts {
        asset_id: EntityId,
        scene_cuts_us: Vec<TimeUs>,
    },
    SetOutputAspect {
        aspect: OutputAspect,
    },
    SetProjectLocale {
        locale: UiLocale,
    },
    SetAutoTwixtorSpec {
        spec: AiRoughCutSpec,
    },
    SetSongSections {
        sections: Vec<SongSection>,
    },
    UpsertAudioFilterCurve {
        curve: AudioFilterCurve,
    },
    RemoveAudioFilterCurve {
        curve_id: EntityId,
    },
    SetClipAnchorsAndPins {
        clip_id: EntityId,
        anchors: Vec<ClipAnchor>,
        beat_pins: Vec<BeatPin>,
        solved_velocity: VelocityConfig,
        solved_source_in_us: TimeUs,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectTransaction {
    pub seq: u64,
    pub label: String,
    pub operations: Vec<ProjectOp>,
}

impl ProjectTransaction {
    pub fn apply(&self, project: &mut ProjectSchema) {
        for op in &self.operations {
            match op {
                ProjectOp::UpsertAsset { asset } => {
                    project.assets.insert(asset.id.clone(), asset.clone());
                }
                ProjectOp::RenameAsset { asset_id, name } => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty()
                        && let Some(asset) = project.assets.get_mut(asset_id)
                    {
                        let previous = asset.name.clone();
                        asset.name = trimmed.to_string();
                        for track in &mut project.tracks {
                            for clip in &mut track.clips {
                                if clip.asset_id.as_deref() == Some(asset_id.as_str())
                                    && clip.name == previous
                                {
                                    clip.name = trimmed.to_string();
                                }
                            }
                        }
                    }
                }
                ProjectOp::RemoveAsset { asset_id } => {
                    project.assets.remove(asset_id);
                }
                ProjectOp::AddTrack { track } => {
                    if !project.tracks.iter().any(|t| t.id == track.id) {
                        project.tracks.push(track.clone());
                    }
                }
                ProjectOp::UpsertClip { track_id, clip } => {
                    if let Some(track) = project.tracks.iter_mut().find(|t| t.id == *track_id) {
                        if let Some(existing) = track.clips.iter_mut().find(|c| c.id == clip.id) {
                            *existing = clip.clone();
                        } else {
                            track.clips.push(clip.clone());
                        }
                        track.clips.sort_by_key(|c| c.timeline_start_us);
                    }
                }
                ProjectOp::RemoveClip { clip_id } => {
                    for track in &mut project.tracks {
                        track.clips.retain(|c| c.id != *clip_id);
                    }
                }
                ProjectOp::SetClipVelocity { clip_id, velocity } => {
                    project.set_clip_velocity(clip_id, velocity);
                }
                ProjectOp::SetClipMotionBlur {
                    clip_id,
                    motion_blur,
                } => {
                    if let Some(clip) = project.find_clip_mut(clip_id) {
                        clip.motion_blur = motion_blur.clone().sanitized();
                    }
                }
                ProjectOp::SetClipEffects { clip_id, effects } => {
                    if let Some(clip) = project.find_clip_mut(clip_id) {
                        clip.effects = effects.clone();
                    }
                }
                ProjectOp::SetAudioBeatTrack { audio_sync } => {
                    let mut clean = audio_sync.clone();
                    clean.bpm = if clean.bpm.is_finite() {
                        clean.bpm.clamp(0.0, 400.0)
                    } else {
                        0.0
                    };
                    clean.volume_db = if clean.volume_db.is_finite() {
                        clean.volume_db.clamp(-100.0, 12.0)
                    } else {
                        0.0
                    };
                    clean.sfx_punch_gain = if clean.sfx_punch_gain.is_finite() {
                        clean.sfx_punch_gain.clamp(0.0, 2.0)
                    } else {
                        0.0
                    };
                    for marker in &mut clean.markers {
                        marker.energy = if marker.energy.is_finite() {
                            marker.energy.clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                    }
                    clean.markers.sort_by_key(|m| m.time_us);
                    project.audio_sync = clean;
                }
                ProjectOp::UpsertBeatMarker { marker } => {
                    let mut clean = marker.clone();
                    clean.energy = if clean.energy.is_finite() {
                        clean.energy.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    if let Some(existing) = project
                        .audio_sync
                        .markers
                        .iter_mut()
                        .find(|m| m.id == clean.id)
                    {
                        *existing = clean;
                    } else {
                        project.audio_sync.markers.push(clean);
                    }
                    project.audio_sync.markers.sort_by_key(|m| m.time_us);
                }
                ProjectOp::RemoveBeatMarker { marker_id } => {
                    project.audio_sync.markers.retain(|m| m.id != *marker_id);
                }
                ProjectOp::SetProjectLut { lut } => {
                    project.color_lut = lut.clone().sanitized();
                }
                ProjectOp::SetTrackFlags {
                    track_id,
                    muted,
                    locked,
                } => {
                    if let Some(track) = project.tracks.iter_mut().find(|t| t.id == *track_id) {
                        track.muted = *muted;
                        track.locked = *locked;
                    }
                }
                ProjectOp::InsertTrack { index, track } => {
                    if !project.tracks.iter().any(|t| t.id == track.id) {
                        let idx = (*index as usize).min(project.tracks.len());
                        project.tracks.insert(idx, track.clone());
                    }
                }
                ProjectOp::RemoveTrack { track_id } => {
                    project.tracks.retain(|t| t.id != *track_id);
                }
                ProjectOp::ReorderTrack { track_id, to_index } => {
                    if let Some(from_idx) = project.tracks.iter().position(|t| t.id == *track_id) {
                        let track = project.tracks.remove(from_idx);
                        let target = (*to_index as usize).min(project.tracks.len());
                        project.tracks.insert(target, track);
                    }
                }
                ProjectOp::SetTrackAudio {
                    track_id,
                    volume_db,
                    audio_muted,
                } => {
                    if let Some(track) = project.tracks.iter_mut().find(|t| t.id == *track_id) {
                        track.volume_db = if volume_db.is_finite() {
                            volume_db.clamp(-48.0, 12.0)
                        } else {
                            0.0
                        };
                        track.audio_muted = *audio_muted;
                    }
                }
                ProjectOp::SetTrackSolo { track_id, solo } => {
                    if let Some(track) = project.tracks.iter_mut().find(|t| t.id == *track_id) {
                        track.solo = *solo;
                    }
                }
                ProjectOp::RenameTrack { track_id, name } => {
                    if let Some(track) = project.tracks.iter_mut().find(|t| t.id == *track_id) {
                        track.name = name.clone();
                    }
                }
                ProjectOp::SetProjectMeta {
                    name,
                    width,
                    height,
                    fps,
                } => {
                    let w = (*width).max(16);
                    let h = (*height).max(16);
                    project.meta.name = name.clone();
                    project.meta.width = w;
                    project.meta.height = h;
                    project.meta.fps = Rational::new(fps.num.max(1), fps.safe_den());
                    project.meta.output_aspect = OutputAspect::from_dimensions(w, h);
                }
                ProjectOp::SetClipAudio {
                    clip_id,
                    volume_db,
                    audio_muted,
                } => {
                    if let Some(clip) = project.find_clip_mut(clip_id) {
                        clip.volume_db = if volume_db.is_finite() {
                            volume_db.clamp(-100.0, 12.0)
                        } else {
                            0.0
                        };
                        clip.audio_muted = *audio_muted;
                    }
                }
                ProjectOp::SetClipComposite {
                    clip_id,
                    opacity,
                    blend_mode,
                } => {
                    if let Some(clip) = project.find_clip_mut(clip_id) {
                        clip.opacity = if opacity.is_finite() {
                            opacity.clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        clip.blend_mode = *blend_mode;
                    }
                }
                ProjectOp::UpsertClipMarker { clip_id, marker } => {
                    if let Some(clip) = project.find_clip_mut(clip_id) {
                        let mut clamped = marker.clone();
                        clamped.local_time_us = clamped.local_time_us.min(clip.duration_us);
                        if let Some(existing) = clip.markers.iter_mut().find(|m| m.id == clamped.id)
                        {
                            *existing = clamped;
                        } else {
                            clip.markers.push(clamped);
                        }
                        clip.markers.sort_by_key(|m| m.local_time_us);
                    }
                }
                ProjectOp::RemoveClipMarker { clip_id, marker_id } => {
                    if let Some(clip) = project.find_clip_mut(clip_id) {
                        clip.markers.retain(|m| m.id != *marker_id);
                    }
                }
                ProjectOp::SetAssetGameProfile {
                    asset_id,
                    game_profile,
                } => {
                    if let Some(asset) = project.assets.get_mut(asset_id) {
                        asset.game_profile = game_profile.clone();
                    }
                }
                ProjectOp::SetAssetHighlights {
                    asset_id,
                    highlights,
                } => {
                    if let Some(asset) = project.assets.get_mut(asset_id) {
                        asset.highlights = highlights.clone();
                    }
                }
                ProjectOp::SetAssetRole {
                    asset_id,
                    clip_role,
                } => {
                    if let Some(asset) = project.assets.get_mut(asset_id) {
                        asset.clip_role = *clip_role;
                    }
                }
                ProjectOp::SetAssetFootageSegments {
                    asset_id,
                    footage_segments,
                } => {
                    if let Some(asset) = project.assets.get_mut(asset_id) {
                        asset.footage_segments = footage_segments.clone();
                    }
                }
                ProjectOp::SetAssetSceneCuts {
                    asset_id,
                    scene_cuts_us,
                } => {
                    if let Some(asset) = project.assets.get_mut(asset_id) {
                        asset.scene_cuts_us = scene_cuts_us.clone();
                    }
                }
                ProjectOp::SetOutputAspect { aspect } => {
                    let (w, h) = aspect.resized_dimensions(project.meta.width, project.meta.height);
                    project.meta.output_aspect = *aspect;
                    project.meta.width = w;
                    project.meta.height = h;
                }
                ProjectOp::SetProjectLocale { locale } => {
                    project.ui_locale = *locale;
                }
                ProjectOp::SetAutoTwixtorSpec { spec } => {
                    project.auto_twixtor_spec = Some(spec.clone());
                }
                ProjectOp::SetSongSections { sections } => {
                    project.audio_sync.sections = sections.clone();
                    project
                        .audio_sync
                        .sections
                        .sort_by_key(|s| s.range_us.start_us);
                }
                ProjectOp::UpsertAudioFilterCurve { curve } => {
                    let sanitized = curve.clone().sanitized();
                    if let Some(existing) = project
                        .audio_sync
                        .filter_curves
                        .iter_mut()
                        .find(|c| c.id == sanitized.id)
                    {
                        *existing = sanitized;
                    } else {
                        project.audio_sync.filter_curves.push(sanitized);
                    }
                }
                ProjectOp::RemoveAudioFilterCurve { curve_id } => {
                    project
                        .audio_sync
                        .filter_curves
                        .retain(|c| c.id != *curve_id);
                }
                ProjectOp::SetClipAnchorsAndPins {
                    clip_id,
                    anchors,
                    beat_pins,
                    solved_velocity,
                    solved_source_in_us,
                } => {
                    let sanitized_vel = solved_velocity.clone().sanitized();
                    let linked_match = project.find_clip_mut(clip_id).map(|clip| {
                        let prev_source_in = clip.source_in_us;
                        clip.anchors = anchors.clone();
                        clip.beat_pins = beat_pins.clone();
                        clip.source_in_us = *solved_source_in_us;
                        clip.velocity = sanitized_vel.clone();
                        (
                            clip.asset_id.clone(),
                            clip.timeline_start_us,
                            prev_source_in,
                        )
                    });
                    if let Some((asset_id, start_us, prev_source_in)) = linked_match
                        && let Some(audio) = project.find_clip_mut(&format!("{clip_id}-audio"))
                        && audio.asset_id == asset_id
                        && audio.timeline_start_us == start_us
                        && (audio.source_in_us == prev_source_in
                            || audio.source_in_us == *solved_source_in_us)
                    {
                        audio.source_in_us = *solved_source_in_us;
                        audio.velocity = sanitized_vel;
                    }
                }
            }
        }
        project.last_seq = project.last_seq.max(self.seq);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlaybackQuality {
    #[default]
    Full,
    HalfDraft,
    QuarterDraft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Playing,
    Scrubbing,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewportBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub device_pixel_ratio: f64,
}

impl ViewportBounds {
    pub fn physical_rect(&self) -> (u32, u32, u32, u32) {
        let dpr = if self.device_pixel_ratio.is_finite() && self.device_pixel_ratio > 0.0 {
            self.device_pixel_ratio
        } else {
            1.0
        };
        let to_px = |v: f64| {
            if v.is_finite() && v > 0.0 {
                (v * dpr).round().min(f64::from(u32::MAX)) as u32
            } else {
                0
            }
        };
        (
            to_px(self.x),
            to_px(self.y),
            to_px(self.width),
            to_px(self.height),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum IngestMode {
    #[default]
    CopyToBundle,
    LeaveInPlace,
}

impl From<IngestMode> for AssetStorageMode {
    fn from(mode: IngestMode) -> Self {
        match mode {
            IngestMode::CopyToBundle => AssetStorageMode::CopyToBundle,
            IngestMode::LeaveInPlace => AssetStorageMode::LeaveInPlace,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportQualityPreset {
    Draft,
    #[default]
    Balanced,
    High,
    VisuallyLossless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ExportCodec {
    #[default]
    H264,
    Hevc,
    Av1,
    ProRes,
}

fn default_export_blur_samples() -> u32 {
    32
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRequest {
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub codec: ExportCodec,
    pub quality: ExportQualityPreset,
    pub use_rife: bool,
    #[serde(default = "default_export_blur_samples")]
    pub motion_blur_samples: u32,
    #[serde(default = "default_true")]
    pub include_audio: bool,
    #[serde(default)]
    pub range: Option<TimeRangeUs>,
    #[serde(default)]
    pub fill_frame: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportEncoderOption {
    pub codec: ExportCodec,
    pub encoder_name: String,
    pub label: String,
    pub is_hardware: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPreflightDto {
    pub timeline_duration_us: TimeUs,
    pub total_frames: u64,
    pub estimated_bytes: u64,
    pub available_disk_bytes: u64,
    pub default_output_dir: String,
    pub has_video_clips: bool,
    pub has_audio: bool,
    pub available_encoders: Vec<ExportEncoderOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YoutubeTrackInfoDto {
    pub url: String,
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub duration_secs: u64,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data")]
pub enum IngestProgressEvent {
    Started {
        total_files: u32,
    },
    FileProgress {
        path: String,
        completed_files: u32,
        total_files: u32,
        progress: f32,
    },
    AssetReady {
        asset: Box<MediaAsset>,
    },
    Diagnostic {
        diagnostic: EngineDiagnostic,
    },
    Completed {
        ingested_count: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data")]
pub enum ExportProgressEvent {
    Started {
        total_frames: u64,
        encoder_name: String,
    },
    FrameProgress {
        rendered_frames: u64,
        total_frames: u64,
        fps: f32,
        eta_seconds: u32,
    },
    Completed {
        output_path: String,
        elapsed_ms: u64,
        file_size_bytes: u64,
    },
    Cancelled {},
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub gpu_name: String,
    pub backend: String,
    pub vram_used_mb: u32,
    pub vram_budget_mb: u32,
    pub frame_time_ms: f32,
    pub active_engine: VelocityEngine,
    pub playback_time_us: TimeUs,
    pub playback_state: PlaybackState,
    #[serde(default)]
    pub render_cache_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcError {
    pub code: String,
    pub message: String,
    pub diagnostic: Option<Box<EngineDiagnostic>>,
}

impl IpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            diagnostic: None,
        }
    }

    pub fn with_diagnostic(
        code: impl Into<String>,
        message: impl Into<String>,
        diagnostic: EngineDiagnostic,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            diagnostic: Some(Box::new(diagnostic)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KeymapMode {
    #[default]
    Fcp,
    Ae,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StartupBehavior {
    #[default]
    ShowWelcomeHub,
    ReopenLastProject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProjectEntry {
    pub name: String,
    pub bundle_path: String,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub last_opened_unix_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioDeviceChangePolicy {
    #[default]
    AutoSwitchContinue,
    AutoSwitchAndPause,
    ManualReconnect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioOutputDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioOutputStatus {
    pub active_device_id: Option<String>,
    pub active_device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub hardware_active: bool,
    pub policy: AudioDeviceChangePolicy,
    pub preferred_device_id: Option<String>,
    pub is_fallback_default: bool,
    pub reconnect_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceChangedEvent {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub paused_for_safety: bool,
    pub reason: String,
    pub hardware_active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPreferences {
    pub keymap: KeymapMode,
    pub startup_behavior: StartupBehavior,
    pub auto_backup_minutes: u32,
    pub default_ingest_mode: IngestMode,
    pub auto_vfr_proxy: bool,
    pub render_cache_limit_gb: u32,
    pub ring_cache_ram_percent: u32,
    pub default_velocity_engine: VelocityEngine,
    pub uhd_internal_scale: f32,
    pub preserve_audio_pitch_default: bool,
    #[serde(default)]
    pub audio_output_device_id: Option<String>,
    #[serde(default)]
    pub audio_device_change_policy: AudioDeviceChangePolicy,
    #[serde(default = "default_true")]
    pub audio_notify_on_device_change: bool,
    pub default_project_dir: String,
    pub recent_projects: Vec<RecentProjectEntry>,
    #[serde(default)]
    pub locale: UiLocale,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            keymap: KeymapMode::Fcp,
            startup_behavior: StartupBehavior::ShowWelcomeHub,
            auto_backup_minutes: 15,
            default_ingest_mode: IngestMode::CopyToBundle,
            auto_vfr_proxy: true,
            render_cache_limit_gb: 25,
            ring_cache_ram_percent: 15,
            default_velocity_engine: VelocityEngine::RifeV4,
            uhd_internal_scale: 0.75,
            preserve_audio_pitch_default: true,
            audio_output_device_id: None,
            audio_device_change_policy: AudioDeviceChangePolicy::AutoSwitchContinue,
            audio_notify_on_device_change: true,
            default_project_dir: String::new(),
            recent_projects: Vec::new(),
            locale: UiLocale::System,
        }
    }
}

impl AppPreferences {
    pub fn sanitized(mut self) -> Self {
        self.auto_backup_minutes = self.auto_backup_minutes.clamp(1, 120);
        self.render_cache_limit_gb = self.render_cache_limit_gb.clamp(2, 200);
        self.ring_cache_ram_percent = self.ring_cache_ram_percent.clamp(5, 35);
        self.uhd_internal_scale = if self.uhd_internal_scale.is_finite() {
            self.uhd_internal_scale.clamp(0.5, 1.0)
        } else {
            0.75
        };
        if let Some(id) = self.audio_output_device_id.as_deref()
            && id.trim().is_empty()
        {
            self.audio_output_device_id = None;
        }
        if self.recent_projects.len() > 12 {
            self.recent_projects.truncate(12);
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSettingsPatch {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub bgm_bpm: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryStatus {
    pub recovered_after_crash: bool,
    pub recovered_from_backup: bool,
    pub replayed_transactions: u32,
    pub bundle_path: String,
    pub project_name: String,
    pub playhead_us: TimeUs,
    pub last_seq: u64,
    pub last_saved_unix_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MasterAudioState {
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSnapshotInfo {
    pub filename: String,
    pub created_unix_secs: u64,
    pub size_bytes: u64,
    pub last_seq: u64,
}
