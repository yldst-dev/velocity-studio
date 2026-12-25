use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use vel_ai::SlotVariantRing;
use vel_audio::{AudioMeter, MasterAudioClock, OpenedOutputInfo};
use vel_gpu::{RifeEngine, StageStyle, StageView};
use vel_media::{
    FrameTimeline, HardwareEncoderRegistry, ScrubThrottle, SharedNv12Cache, StreamingVideoDecoder,
};
use vel_project::{
    BundlePaths, CheckpointJob, ProjectBundle, ProjectError, read_project, resolve_asset_path,
};
use vel_schema::{
    AudioBeatTrack, AudioDeviceChangePolicy, AudioOutputStatus, ClipRole, DirectorBackendConfig,
    EntityId, FootageSegment, HighlightCandidate, MasterAudioState, MediaAsset, MediaKind,
    PlaybackQuality, PlaybackState, ProjectOp, ProjectSchema, ProjectTransaction, Rational,
    RecoveryStatus, TelemetrySnapshot, TimeRangeUs, TimeUs, VelocityEngine, ViewportBounds,
};

use crate::compositor::RenderSnapshot;
use crate::dirs::EngineDirs;
use crate::events::EngineEventBus;
use crate::rife_worker::RifePreviewQueue;
use crate::thumbnails::ThumbnailQueue;

const MAX_UNDO_HISTORY: usize = 200;
const MEDIA_OPEN_WORKERS: usize = 4;

pub type AudioSources = HashMap<EntityId, Arc<[f32]>>;
pub type VideoSources = HashMap<EntityId, VideoSource>;

#[derive(Clone)]
pub struct VideoSource {
    pub playback: Arc<Mutex<StreamingVideoDecoder>>,
    pub scrub: Arc<Mutex<StreamingVideoDecoder>>,
    pub cache: SharedNv12Cache,
    pub timeline: FrameTimeline,
    pub total_frames: u64,
    pub width: u32,
    pub height: u32,
}

impl VideoSource {
    pub fn new(streamer: StreamingVideoDecoder) -> Self {
        Self {
            cache: streamer.frame_cache(),
            timeline: streamer.timeline(),
            total_frames: streamer.total_frames,
            width: streamer.width,
            height: streamer.height,
            scrub: Arc::new(Mutex::new(streamer.open_shared_scrub_decoder())),
            playback: Arc::new(Mutex::new(streamer)),
        }
    }

    pub fn last_frame(&self) -> u64 {
        self.total_frames.saturating_sub(1)
    }

    pub fn release_if_idle(&self, idle_for: Duration) {
        let released = [&self.playback, &self.scrub].map(|decoder| {
            decoder
                .try_lock()
                .is_ok_and(|mut streamer| streamer.release_if_idle(idle_for))
        });
        if released[0] {
            self.cache.clear_ring();
        }
    }
}

#[derive(Clone)]
pub struct SourceMonitor {
    pub asset_id: EntityId,
    pub project: Arc<ProjectSchema>,
    pub program_playhead_us: TimeUs,
}

pub struct MediaLoadJob {
    epoch: u64,
    paths: Option<BundlePaths>,
    assets: Vec<MediaAsset>,
}

pub struct DocumentSession {
    pub bundle: Option<ProjectBundle>,
    pub project: Arc<ProjectSchema>,
    pub undo_stack: Vec<Arc<ProjectSchema>>,
    pub redo_stack: Vec<Arc<ProjectSchema>>,
    preview: Option<Arc<ProjectSchema>>,
    pub video_sources: Arc<VideoSources>,
    pub audio_sources: Arc<AudioSources>,
    media_epoch: u64,
    persist_dirty: bool,
}

impl Default for DocumentSession {
    fn default() -> Self {
        Self {
            bundle: None,
            project: Arc::new(
                ProjectSchema::new("Untitled Montage", 1920, 1080, Rational::FPS_60)
                    .with_editing_tracks(),
            ),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            preview: None,
            video_sources: Arc::default(),
            audio_sources: Arc::default(),
            media_epoch: 0,
            persist_dirty: false,
        }
    }
}

impl DocumentSession {
    pub fn register_video_streamer(&mut self, asset_id: EntityId, streamer: StreamingVideoDecoder) {
        Arc::make_mut(&mut self.video_sources).insert(asset_id, VideoSource::new(streamer));
    }

    pub fn register_audio_source(&mut self, asset_id: EntityId, pcm: Vec<f32>) {
        Arc::make_mut(&mut self.audio_sources).insert(asset_id, pcm.into());
    }

    pub fn edit_project(&mut self) -> &mut ProjectSchema {
        Arc::make_mut(&mut self.project)
    }

    pub fn set_preview(&mut self, operations: Vec<ProjectOp>) {
        self.preview = (!operations.is_empty()).then(|| {
            let mut project = (*self.project).clone();
            ProjectTransaction {
                seq: project.last_seq,
                label: String::new(),
                operations,
            }
            .apply(&mut project);
            Arc::new(project)
        });
    }

    pub fn clear_preview(&mut self) {
        self.preview = None;
    }

    pub fn displayed_project(&self) -> Arc<ProjectSchema> {
        Arc::clone(self.preview.as_ref().unwrap_or(&self.project))
    }

    pub fn render_snapshot(&self) -> RenderSnapshot {
        RenderSnapshot {
            project: self.displayed_project(),
            videos: Arc::clone(&self.video_sources),
        }
    }

    pub fn push_undo_snapshot(&mut self) {
        let snapshot = Arc::clone(&self.project);
        self.push_undo(snapshot);
    }

    fn push_undo(&mut self, snapshot: Arc<ProjectSchema>) {
        self.undo_stack.push(snapshot);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn commit(&mut self, mut transaction: ProjectTransaction) -> Result<(), ProjectError> {
        self.clear_preview();
        transaction.seq = transaction.seq.max(self.project.last_seq.saturating_add(1));
        let before = Arc::clone(&self.project);
        if let Some(bundle) = &mut self.bundle {
            bundle.project = Arc::clone(&self.project);
            bundle.record_wal_only(transaction)?;
            self.project = Arc::clone(&bundle.project);
        } else {
            transaction.apply(self.edit_project());
        }
        self.push_undo(before);
        self.mark_changed();
        Ok(())
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.swap_project(previous);
        self.redo_stack.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.swap_project(next);
        self.undo_stack.push(current);
        true
    }

    fn swap_project(&mut self, mut next: Arc<ProjectSchema>) -> Arc<ProjectSchema> {
        Arc::make_mut(&mut next).last_seq = self.project.last_seq.saturating_add(1);
        let current = std::mem::replace(&mut self.project, next);
        self.clear_preview();
        self.mark_changed();
        current
    }

    pub fn insert_asset(&mut self, asset: &MediaAsset) {
        self.for_each_snapshot(|project| {
            project.assets.insert(asset.id.clone(), asset.clone());
        });
    }

    pub fn update_asset(&mut self, asset_id: &EntityId, update: impl Fn(&mut MediaAsset)) {
        self.for_each_snapshot(|project| {
            if let Some(asset) = project.assets.get_mut(asset_id) {
                update(asset);
            }
        });
    }

    pub fn record_asset(&mut self, asset: &MediaAsset) -> Result<(), ProjectError> {
        self.insert_asset(asset);
        if let Some(bundle) = &mut self.bundle {
            bundle.record_wal_only(ProjectTransaction {
                seq: 0,
                label: format!("Import {}", asset.name),
                operations: vec![ProjectOp::UpsertAsset {
                    asset: asset.clone(),
                }],
            })?;
            self.project = Arc::clone(&bundle.project);
        }
        Ok(())
    }

    fn for_each_snapshot(&mut self, edit: impl Fn(&mut ProjectSchema)) {
        for snapshot in self
            .undo_stack
            .iter_mut()
            .chain(&mut self.redo_stack)
            .chain([&mut self.project])
            .chain(&mut self.preview)
        {
            edit(Arc::make_mut(snapshot));
        }
        self.mark_changed();
    }

    pub fn mark_changed(&mut self) {
        if let Some(bundle) = &mut self.bundle {
            bundle.project = Arc::clone(&self.project);
        }
        self.persist_dirty = true;
    }

    pub fn take_checkpoint_job(&mut self) -> Option<CheckpointJob> {
        let bundle = self.bundle.as_mut()?;
        std::mem::take(&mut self.persist_dirty).then(|| bundle.begin_checkpoint())
    }

    pub fn finish_checkpoint(&mut self, job: &CheckpointJob, outcome: &Result<(), ProjectError>) {
        if outcome.is_err() {
            self.persist_dirty = true;
        } else if let Some(bundle) = &mut self.bundle
            && bundle.finish_checkpoint(job).is_err()
        {
            self.persist_dirty = true;
        }
    }

    pub fn flush_to_disk(&mut self) -> Result<(), ProjectError> {
        if let Some(bundle) = &mut self.bundle
            && self.persist_dirty
        {
            bundle.checkpoint()?;
            self.persist_dirty = false;
        }
        Ok(())
    }

    pub fn ensure_autosave_bundle(&mut self, autosave_path: &Path) -> Option<String> {
        if let Some(bundle) = &self.bundle {
            return Some(bundle.paths.root.to_string_lossy().to_string());
        }
        set_aside_previous_autosave(autosave_path);
        let bundle =
            ProjectBundle::create_from_project(autosave_path, (*self.project).clone()).ok()?;
        let root = bundle.paths.root.to_string_lossy().to_string();
        self.bundle = Some(bundle);
        Some(root)
    }

    pub fn adopt_bundle(&mut self, bundle: ProjectBundle) -> MediaLoadJob {
        self.project = Arc::clone(&bundle.project);
        self.bundle = Some(bundle);
        self.persist_dirty = false;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.clear_preview();
        self.begin_media_reload()
    }

    pub fn begin_media_reload(&mut self) -> MediaLoadJob {
        self.media_epoch += 1;
        self.video_sources = Arc::default();
        self.audio_sources = Arc::default();
        let mut first_use: HashMap<&EntityId, TimeUs> = HashMap::new();
        for clip in self.project.tracks.iter().flat_map(|track| &track.clips) {
            if let Some(asset_id) = &clip.asset_id {
                let earliest = first_use.entry(asset_id).or_insert(TimeUs::MAX);
                *earliest = (*earliest).min(clip.timeline_start_us);
            }
        }
        let mut assets: Vec<MediaAsset> = self
            .project
            .assets
            .values()
            .filter(|asset| !asset.is_offline)
            .cloned()
            .collect();
        assets.sort_by_key(|asset| first_use.get(&asset.id).copied().unwrap_or(TimeUs::MAX));
        MediaLoadJob {
            epoch: self.media_epoch,
            paths: self.bundle.as_ref().map(|bundle| bundle.paths.clone()),
            assets,
        }
    }
}

fn set_aside_previous_autosave(autosave_path: &Path) {
    let Ok(previous) = read_project(&BundlePaths::new(autosave_path)) else {
        return;
    };
    let has_work =
        !previous.assets.is_empty() || previous.tracks.iter().any(|track| !track.clips.is_empty());
    if has_work {
        let kept = autosave_path.with_file_name(format!(
            "Untitled-{}-{}.vproj",
            crate::recovery::now_unix_ms(),
            std::process::id()
        ));
        let _ = std::fs::rename(autosave_path, kept);
    }
}

pub fn playable_asset_path(paths: Option<&BundlePaths>, asset: &MediaAsset) -> PathBuf {
    let Some(paths) = paths else {
        return PathBuf::from(&asset.original_path);
    };
    asset
        .proxy_rel_path
        .as_ref()
        .map(|rel| paths.root.join(rel))
        .filter(|proxy| proxy.is_file())
        .unwrap_or_else(|| resolve_asset_path(paths, asset))
}

pub fn index_cache_dir(paths: &BundlePaths) -> PathBuf {
    paths.render_cache_dir().join("index")
}

#[derive(Default)]
pub struct WakeSignal {
    sequence: Mutex<u64>,
    condvar: Condvar,
}

impl WakeSignal {
    pub fn notify(&self) {
        if let Ok(mut sequence) = self.sequence.lock() {
            *sequence = sequence.wrapping_add(1);
            self.condvar.notify_all();
        }
    }

    pub fn wait(&self, last_seen: &mut u64, timeout: Duration) {
        let Ok(guard) = self.sequence.lock() else {
            return;
        };
        let seen = *last_seen;
        let (guard, _) = self
            .condvar
            .wait_timeout_while(guard, timeout, |sequence| *sequence == seen)
            .unwrap_or_else(PoisonError::into_inner);
        *last_seen = *guard;
    }
}

pub fn decode_asset_audio(path: &Path, kind: MediaKind) -> Option<Vec<f32>> {
    if kind == MediaKind::Video {
        vel_media::extract_audio_pcm_48k_stereo(path)
            .ok()
            .flatten()
            .filter(|pcm| !pcm.is_empty())
    } else {
        if let Ok(decoded) = vel_audio::decode_audio_file(path)
            && let Ok(stereo) = vel_audio::to_stereo_48k(&decoded)
            && !stereo.is_empty()
        {
            return Some(stereo);
        }
        vel_media::extract_audio_pcm_48k_stereo(path)
            .ok()
            .flatten()
            .filter(|pcm| !pcm.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct CachedAssetScan {
    pub role: ClipRole,
    pub highlights: Vec<HighlightCandidate>,
    pub footage_segments: Vec<FootageSegment>,
    pub scene_cuts_us: Vec<TimeUs>,
    pub content_hash: String,
    pub file_size_bytes: u64,
}

pub struct EngineState {
    pub dirs: EngineDirs,
    pub events: Arc<EngineEventBus>,
    pub variant_rings: Mutex<HashMap<EntityId, SlotVariantRing>>,
    pub twixtor_scan_cache: Mutex<HashMap<(EntityId, String), CachedAssetScan>>,
    pub twixtor_bgm_cache: Mutex<HashMap<EntityId, AudioBeatTrack>>,
    pub vod_scan_count: AtomicU64,
    pub director_config: Mutex<DirectorBackendConfig>,
    pub session: Mutex<DocumentSession>,
    pub viewport_bounds: Mutex<ViewportBounds>,
    pub surface_size: Mutex<(u32, u32)>,
    pub stage: Mutex<(StageStyle, StageView)>,
    pub source_monitor: Mutex<Option<SourceMonitor>>,
    pub loop_range: Mutex<Option<TimeRangeUs>>,
    pub latest_seek_us: AtomicU64,
    pub seek_generation: AtomicU64,
    pub decode_abort_epoch: Arc<AtomicU64>,
    pub skim_us: AtomicU64,
    pub skim_active: AtomicBool,
    pub skim_generation: AtomicU64,
    pub skim_asset_us: AtomicU64,
    pub skim_asset_active: AtomicBool,
    pub skim_asset_generation: AtomicU64,
    pub skim_asset_id: Mutex<Option<EntityId>>,
    pub playback_quality: AtomicU8,
    pub playback_state: AtomicU8,
    pub playback_rate_bits: AtomicU32,
    pub audio_primed_us: AtomicU64,
    pub audio_primed_cursor: AtomicU64,
    pub cached_seq_dims: AtomicU64,
    pub cached_render_bytes: AtomicU64,
    pub gpu_texture_bytes: AtomicU64,
    pub wake_video: WakeSignal,
    pub wake_audio: WakeSignal,
    pub wake_prefetch: WakeSignal,
    pub wake_persist: WakeSignal,
    pub frame_time_us: AtomicU64,
    pub gpu_ctx: Mutex<Option<Arc<vel_gpu::GpuContext>>>,
    pub gpu_name: Mutex<String>,
    pub gpu_backend: Mutex<String>,
    pub active_engine: Mutex<VelocityEngine>,
    pub rife_engine: Mutex<RifeEngine>,
    pub rife_preview: RifePreviewQueue,
    pub thumbnails: ThumbnailQueue,
    pub audio_clock: Arc<MasterAudioClock>,
    pub audio_playing: Arc<AtomicBool>,
    pub master_muted: Arc<AtomicBool>,
    pub master_gain_bits: Arc<AtomicU32>,
    pub audio_meter: OnceLock<Arc<AudioMeter>>,
    pub audio_flush_epoch: AtomicU64,
    pub audio_hw_active: AtomicBool,
    pub audio_preferred_device_id: Mutex<Option<String>>,
    pub audio_change_policy: AtomicU8,
    pub audio_notify_on_change: AtomicBool,
    pub audio_reconnect_epoch: AtomicU64,
    pub audio_reconnect_done_epoch: AtomicU64,
    pub audio_output_status: Mutex<AudioOutputStatus>,
    pub scrub_throttle: Arc<ScrubThrottle>,
    pub encoder_registry: Arc<HardwareEncoderRegistry>,
    pub shutdown: Arc<AtomicBool>,
    pub export_cancel: Arc<AtomicBool>,
    pub youtube_cancel: Arc<AtomicBool>,
    pub youtube_active: Arc<AtomicBool>,
    pub last_saved_unix_ms: AtomicU64,
    pub pending_recovery: Mutex<Option<RecoveryStatus>>,
}

impl Default for EngineState {
    fn default() -> Self {
        Self::with_dirs(EngineDirs::detect())
    }
}

impl EngineState {
    pub fn with_dirs(dirs: EngineDirs) -> Self {
        Self {
            dirs,
            events: Arc::new(EngineEventBus::default()),
            variant_rings: Mutex::new(HashMap::new()),
            twixtor_scan_cache: Mutex::new(HashMap::new()),
            twixtor_bgm_cache: Mutex::new(HashMap::new()),
            vod_scan_count: AtomicU64::new(0),
            director_config: Mutex::new(DirectorBackendConfig::default()),
            session: Mutex::new(DocumentSession::default()),
            viewport_bounds: Mutex::new(ViewportBounds {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
                device_pixel_ratio: 1.0,
            }),
            surface_size: Mutex::new((1440, 900)),
            stage: Mutex::new((StageStyle::default(), StageView::default())),
            source_monitor: Mutex::new(None),
            loop_range: Mutex::new(None),
            latest_seek_us: AtomicU64::new(0),
            seek_generation: AtomicU64::new(0),
            decode_abort_epoch: Arc::new(AtomicU64::new(0)),
            skim_us: AtomicU64::new(0),
            skim_active: AtomicBool::new(false),
            skim_generation: AtomicU64::new(0),
            skim_asset_us: AtomicU64::new(0),
            skim_asset_active: AtomicBool::new(false),
            skim_asset_generation: AtomicU64::new(0),
            skim_asset_id: Mutex::new(None),
            playback_quality: AtomicU8::new(0),
            playback_state: AtomicU8::new(0),
            playback_rate_bits: AtomicU32::new(1.0f32.to_bits()),
            audio_primed_us: AtomicU64::new(u64::MAX),
            audio_primed_cursor: AtomicU64::new(0),
            cached_seq_dims: AtomicU64::new((1920u64 << 32) | 1080u64),
            cached_render_bytes: AtomicU64::new(0),
            gpu_texture_bytes: AtomicU64::new(0),
            wake_video: WakeSignal::default(),
            wake_audio: WakeSignal::default(),
            wake_prefetch: WakeSignal::default(),
            wake_persist: WakeSignal::default(),
            frame_time_us: AtomicU64::new(0),
            gpu_ctx: Mutex::new(None),
            gpu_name: Mutex::new("Initializing GPU".to_string()),
            gpu_backend: Mutex::new(format!("{:?}", vel_gpu::preferred_wgpu_backends())),
            active_engine: Mutex::new(VelocityEngine::WgslOpticalFlow),
            rife_engine: Mutex::new(RifeEngine::load_or_fallback(None, 0)),
            rife_preview: RifePreviewQueue::default(),
            thumbnails: ThumbnailQueue::default(),
            audio_clock: Arc::new(MasterAudioClock::new(vel_audio::MIX_SAMPLE_RATE)),
            audio_playing: Arc::new(AtomicBool::new(false)),
            master_muted: Arc::new(AtomicBool::new(false)),
            master_gain_bits: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            audio_meter: OnceLock::new(),
            audio_flush_epoch: AtomicU64::new(0),
            audio_hw_active: AtomicBool::new(false),
            audio_preferred_device_id: Mutex::new(None),
            audio_change_policy: AtomicU8::new(0),
            audio_notify_on_change: AtomicBool::new(true),
            audio_reconnect_epoch: AtomicU64::new(0),
            audio_reconnect_done_epoch: AtomicU64::new(0),
            audio_output_status: Mutex::new(AudioOutputStatus {
                active_device_id: None,
                active_device_name: "Initializing Audio".to_string(),
                sample_rate: vel_audio::MIX_SAMPLE_RATE,
                channels: 2,
                hardware_active: false,
                policy: AudioDeviceChangePolicy::AutoSwitchContinue,
                preferred_device_id: None,
                is_fallback_default: false,
                reconnect_count: 0,
            }),
            scrub_throttle: ScrubThrottle::new(),
            encoder_registry: Arc::new(HardwareEncoderRegistry::probe()),
            shutdown: Arc::new(AtomicBool::new(false)),
            export_cancel: Arc::new(AtomicBool::new(false)),
            youtube_cancel: Arc::new(AtomicBool::new(false)),
            youtube_active: Arc::new(AtomicBool::new(false)),
            last_saved_unix_ms: AtomicU64::new(0),
            pending_recovery: Mutex::new(None),
        }
    }

    pub fn set_master_audio(&self, volume: f32, muted: bool) -> MasterAudioState {
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 1.5)
        } else {
            1.0
        };
        self.master_gain_bits
            .store(clamped.to_bits(), Ordering::Release);
        self.master_muted.store(muted, Ordering::Release);
        MasterAudioState {
            volume: clamped,
            muted,
        }
    }

    pub fn get_master_audio(&self) -> MasterAudioState {
        let raw = f32::from_bits(self.master_gain_bits.load(Ordering::Acquire));
        let volume = if raw.is_finite() {
            raw.clamp(0.0, 1.5)
        } else {
            1.0
        };
        MasterAudioState {
            volume,
            muted: self.master_muted.load(Ordering::Acquire),
        }
    }

    pub fn current_audio_policy(&self) -> AudioDeviceChangePolicy {
        match self.audio_change_policy.load(Ordering::Acquire) {
            1 => AudioDeviceChangePolicy::AutoSwitchAndPause,
            2 => AudioDeviceChangePolicy::ManualReconnect,
            _ => AudioDeviceChangePolicy::AutoSwitchContinue,
        }
    }

    pub fn current_preferred_audio_device(&self) -> Option<String> {
        self.audio_preferred_device_id
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub fn apply_audio_preferences(
        &self,
        preferred_device_id: Option<String>,
        policy: AudioDeviceChangePolicy,
        notify_on_change: bool,
    ) -> bool {
        let clean_pref = preferred_device_id.and_then(|id| {
            let trimmed = id.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        });
        let policy_u8 = match policy {
            AudioDeviceChangePolicy::AutoSwitchContinue => 0,
            AudioDeviceChangePolicy::AutoSwitchAndPause => 1,
            AudioDeviceChangePolicy::ManualReconnect => 2,
        };
        self.audio_change_policy.store(policy_u8, Ordering::Release);
        self.audio_notify_on_change
            .store(notify_on_change, Ordering::Release);

        let mut device_changed = false;
        if let Ok(mut pref) = self.audio_preferred_device_id.lock()
            && *pref != clean_pref
        {
            *pref = clean_pref.clone();
            device_changed = true;
        }
        if let Ok(mut status) = self.audio_output_status.lock() {
            status.policy = policy;
            status.preferred_device_id = clean_pref;
        }
        device_changed
    }

    pub fn request_audio_reconnect(&self) -> u64 {
        let next = self.audio_reconnect_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.notify_audio();
        next
    }

    pub fn wait_audio_reconnect(&self, target_epoch: u64, timeout: Duration) {
        let started = std::time::Instant::now();
        while self.audio_reconnect_done_epoch.load(Ordering::Acquire) < target_epoch
            && started.elapsed() < timeout
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn update_audio_output_status(&self, info: &OpenedOutputInfo, reconnect_count: u64) {
        self.audio_hw_active
            .store(info.hardware_active, Ordering::Release);
        let policy = self.current_audio_policy();
        let preferred_device_id = self.current_preferred_audio_device();
        if let Ok(mut status) = self.audio_output_status.lock() {
            *status = AudioOutputStatus {
                active_device_id: info.device_id.clone(),
                active_device_name: info.device_name.clone(),
                sample_rate: info.sample_rate,
                channels: info.channels,
                hardware_active: info.hardware_active,
                policy,
                preferred_device_id,
                is_fallback_default: info.used_fallback_default,
                reconnect_count,
            };
        }
    }

    pub fn get_audio_output_status(&self) -> AudioOutputStatus {
        let policy = self.current_audio_policy();
        let preferred_device_id = self.current_preferred_audio_device();
        if let Ok(mut status) = self.audio_output_status.lock() {
            status.policy = policy;
            status.preferred_device_id = preferred_device_id;
            return status.clone();
        }
        AudioOutputStatus {
            active_device_id: None,
            active_device_name: "Unknown Audio Output".to_string(),
            sample_rate: vel_audio::MIX_SAMPLE_RATE,
            channels: 2,
            hardware_active: self.audio_hw_active.load(Ordering::Acquire),
            policy,
            preferred_device_id,
            is_fallback_default: false,
            reconnect_count: 0,
        }
    }

    pub fn notify_video(&self) {
        self.wake_video.notify();
    }

    pub fn notify_audio(&self) {
        self.wake_audio.notify();
    }

    pub fn notify_prefetch(&self) {
        self.wake_prefetch.notify();
    }

    pub fn wait_video(&self, last_seq: &mut u64, timeout: Duration) {
        self.wake_video.wait(last_seq, timeout);
    }

    pub fn wait_audio(&self, last_seq: &mut u64, timeout: Duration) {
        self.wake_audio.wait(last_seq, timeout);
    }

    pub fn wait_prefetch(&self, last_seq: &mut u64, timeout: Duration) {
        self.wake_prefetch.wait(last_seq, timeout);
    }

    pub fn source_monitor(&self) -> Option<SourceMonitor> {
        self.source_monitor.lock().ok()?.clone()
    }

    pub fn render_snapshot(&self) -> Option<RenderSnapshot> {
        let source = self.source_monitor();
        let mut snapshot = self.session.lock().ok()?.render_snapshot();
        if let Some(source) = source {
            snapshot.project = source.project;
        }
        Some(snapshot)
    }

    pub fn audio_snapshot(&self) -> Option<(Arc<ProjectSchema>, Arc<AudioSources>)> {
        let source = self.source_monitor();
        let session = self.session.lock().ok()?;
        let project = source.map_or_else(|| session.displayed_project(), |source| source.project);
        Some((project, Arc::clone(&session.audio_sources)))
    }

    pub fn refresh_after_edit(&self) {
        self.wake_persist.notify();
        self.invalidate_audio_prime();
        self.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
        self.notify_video();
        self.notify_audio();
        self.notify_prefetch();
    }

    pub fn refresh_after_visual_edit(&self) {
        self.wake_persist.notify();
        self.refresh_preview();
        self.notify_prefetch();
    }

    pub fn refresh_preview(&self) {
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
        self.notify_video();
    }

    pub fn load_media(&self, job: MediaLoadJob) {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..MEDIA_OPEN_WORKERS.min(job.assets.len()) {
                scope.spawn(|| {
                    while let Some(asset) = job.assets.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if !self.load_asset(&job, asset) {
                            return;
                        }
                    }
                });
            }
        });
    }

    fn load_asset(&self, job: &MediaLoadJob, asset: &MediaAsset) -> bool {
        let register = |apply: &mut dyn FnMut(&mut DocumentSession)| -> bool {
            let Ok(mut session) = self.session.lock() else {
                return false;
            };
            if session.media_epoch != job.epoch || self.shutdown.load(Ordering::Acquire) {
                return false;
            }
            apply(&mut session);
            true
        };
        let path = playable_asset_path(job.paths.as_ref(), asset);
        if asset.kind == MediaKind::Video && path.is_file() {
            let index_dir = job.paths.as_ref().map(index_cache_dir);
            if let Ok(mut streamer) =
                StreamingVideoDecoder::open_with_index_cache(&path, index_dir.as_deref())
            {
                streamer.release_if_idle(Duration::ZERO);
                let mut streamer = Some(streamer);
                if !register(&mut |session| {
                    if let Some(streamer) = streamer.take() {
                        session.register_video_streamer(asset.id.clone(), streamer);
                    }
                }) {
                    return false;
                }
                self.seek_generation.fetch_add(1, Ordering::AcqRel);
                self.notify_video();
                self.notify_prefetch();
            }
        }
        let audio_path = match &job.paths {
            Some(paths) => resolve_asset_path(paths, asset),
            None => path,
        };
        let mut pcm = decode_asset_audio(&audio_path, asset.kind);
        let registered_audio = pcm.is_some();
        if registered_audio
            && !register(&mut |session| {
                if let Some(pcm) = pcm.take() {
                    session.register_audio_source(asset.id.clone(), pcm);
                }
            })
        {
            return false;
        }
        if registered_audio {
            self.invalidate_audio_prime();
            self.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.notify_audio();
        true
    }

    pub fn update_seq_dims(&self, width: u32, height: u32) {
        let packed = (u64::from(width.max(16)) << 32) | u64::from(height.max(16));
        self.cached_seq_dims.store(packed, Ordering::Release);
    }

    pub fn invalidate_audio_prime(&self) {
        self.audio_primed_us.store(u64::MAX, Ordering::Release);
    }

    pub fn set_playback_rate(&self, rate: f32) -> f32 {
        let sanitized = if !rate.is_finite() || rate.abs() < 0.1 {
            1.0
        } else {
            rate.clamp(-8.0, 8.0)
        };
        let prev = self.current_playback_rate();
        self.playback_rate_bits
            .store(sanitized.to_bits(), Ordering::Release);
        if (sanitized - 1.0).abs() >= 0.01 {
            self.audio_playing.store(false, Ordering::Release);
            self.invalidate_audio_prime();
        }
        if (prev - sanitized).abs() >= 0.01 {
            self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
            self.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
            self.seek_generation.fetch_add(1, Ordering::AcqRel);
            self.notify_audio();
            self.notify_video();
            self.notify_prefetch();
        }
        sanitized
    }

    pub fn current_playback_rate(&self) -> f32 {
        let raw = f32::from_bits(self.playback_rate_bits.load(Ordering::Acquire));
        if raw.is_finite() && raw.abs() >= 0.1 {
            raw.clamp(-8.0, 8.0)
        } else {
            1.0
        }
    }

    pub fn is_asset_skim_active(&self) -> bool {
        self.skim_asset_active.load(Ordering::Acquire)
    }

    pub fn current_asset_skim(&self) -> Option<(EntityId, TimeUs)> {
        if !self.skim_asset_active.load(Ordering::Acquire) {
            return None;
        }
        let asset_id = self.skim_asset_id.lock().ok().and_then(|g| g.clone())?;
        Some((asset_id, self.skim_asset_us.load(Ordering::Acquire)))
    }

    pub fn clear_asset_skim(&self) -> bool {
        let had_id = self
            .skim_asset_id
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .is_some();
        let was_active = self.skim_asset_active.swap(false, Ordering::AcqRel);
        if had_id || was_active {
            self.skim_asset_generation.fetch_add(1, Ordering::AcqRel);
            true
        } else {
            false
        }
    }

    pub fn set_skim(&self, time_us: Option<TimeUs>) {
        match time_us {
            Some(t) => {
                if self.current_playback_state() == PlaybackState::Playing {
                    return;
                }
                let had_asset = self.clear_asset_skim();
                let was_active = self.skim_active.swap(true, Ordering::AcqRel);
                let prev = self.skim_us.swap(t, Ordering::AcqRel);
                if was_active && !had_asset && prev == t {
                    return;
                }
                if prev != t || had_asset {
                    self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
                }
                self.scrub_throttle.begin_scrub();
            }
            None => {
                if !self.skim_active.swap(false, Ordering::AcqRel) {
                    return;
                }
                if self.current_playback_state() != PlaybackState::Scrubbing
                    && !self.is_asset_skim_active()
                {
                    self.scrub_throttle.end_scrub();
                }
            }
        }
        self.skim_generation.fetch_add(1, Ordering::AcqRel);
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
        self.notify_video();
        self.notify_audio();
        self.notify_prefetch();
    }

    pub fn set_skim_asset(&self, asset_id: Option<EntityId>, time_us: Option<TimeUs>) {
        match (asset_id, time_us) {
            (Some(id), Some(t)) => {
                self.skim_active.store(false, Ordering::Release);
                let same_asset = self.skim_asset_id.lock().ok().is_some_and(|mut aid| {
                    let same = aid.as_ref() == Some(&id);
                    *aid = Some(id);
                    same
                });
                let was_active = self.skim_asset_active.swap(true, Ordering::AcqRel);
                let prev = self.skim_asset_us.swap(t, Ordering::AcqRel);
                if was_active && same_asset && prev == t {
                    return;
                }
                self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
                self.scrub_throttle.begin_scrub();
                self.skim_asset_generation.fetch_add(1, Ordering::AcqRel);
                self.seek_generation.fetch_add(1, Ordering::AcqRel);
                self.notify_video();
                self.notify_audio();
            }
            _ => {
                if !self.clear_asset_skim() {
                    return;
                }
                if self.current_playback_state() != PlaybackState::Scrubbing
                    && !self.skim_active.load(Ordering::Acquire)
                {
                    self.scrub_throttle.end_scrub();
                }
                self.seek_generation.fetch_add(1, Ordering::AcqRel);
                self.notify_video();
                self.notify_audio();
                self.notify_prefetch();
            }
        }
    }

    pub fn record_seek(&self, time_us: TimeUs, quality: PlaybackQuality) {
        let quality_bits = match quality {
            PlaybackQuality::Full => 0,
            PlaybackQuality::HalfDraft => 1,
            PlaybackQuality::QuarterDraft => 2,
        };
        let was_asset_skim = self.clear_asset_skim();
        let was_skim_same = self.skim_active.swap(false, Ordering::AcqRel)
            && self.skim_us.load(Ordering::Acquire) == time_us;
        let prev = self.latest_seek_us.swap(time_us, Ordering::AcqRel);
        self.playback_quality.store(quality_bits, Ordering::Release);
        self.audio_clock.seek_us(time_us);
        if was_asset_skim || (prev != time_us && !was_skim_same) {
            self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
        }
        if self.audio_primed_us.load(Ordering::Acquire) != time_us {
            self.invalidate_audio_prime();
            self.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
        self.notify_video();
        self.notify_audio();
        self.notify_prefetch();
    }

    pub fn set_playback_state(&self, state: PlaybackState) -> TimeUs {
        let next_bits = match state {
            PlaybackState::Stopped => 0,
            PlaybackState::Playing => 1,
            PlaybackState::Scrubbing => 2,
        };
        let prev_bits = self.playback_state.swap(next_bits, Ordering::AcqRel);
        if state == PlaybackState::Scrubbing {
            self.scrub_throttle.begin_scrub();
            self.invalidate_audio_prime();
            self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
        } else {
            self.scrub_throttle.end_scrub();
        }
        if prev_bits == 1 && next_bits != 1 {
            self.audio_playing.store(false, Ordering::Release);
            self.skim_active.store(false, Ordering::Release);
            let is_normal_1x = (self.current_playback_rate() - 1.0).abs() < 0.01;
            let frozen_us = if is_normal_1x {
                self.audio_clock.interpolated_position_us()
            } else {
                self.latest_seek_us.load(Ordering::Acquire)
            };
            self.audio_clock.seek_us(frozen_us);
            self.latest_seek_us.store(frozen_us, Ordering::Release);
            self.invalidate_audio_prime();
            if !is_normal_1x {
                self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
            }
            self.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
            self.seek_generation.fetch_add(1, Ordering::AcqRel);
            self.notify_audio();
            self.notify_video();
            self.notify_prefetch();
            return frozen_us;
        }
        if prev_bits != 1 && next_bits == 1 {
            self.clear_asset_skim();
            let from_skim = self.skim_active.swap(false, Ordering::AcqRel);
            let prev_seek = self.latest_seek_us.load(Ordering::Acquire);
            let start_us = if from_skim {
                let s = self.skim_us.load(Ordering::Acquire);
                self.latest_seek_us.store(s, Ordering::Release);
                if s != prev_seek {
                    self.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
                }
                s
            } else {
                prev_seek
            };
            let is_normal_1x = (self.current_playback_rate() - 1.0).abs() < 0.01;
            let primed_hit =
                is_normal_1x && self.audio_primed_us.load(Ordering::Acquire) == start_us;
            self.audio_clock.seek_us(start_us);
            if primed_hit {
                self.audio_playing.store(true, Ordering::Release);
            } else {
                self.invalidate_audio_prime();
                self.audio_flush_epoch.fetch_add(1, Ordering::AcqRel);
            }
            self.seek_generation.fetch_add(1, Ordering::AcqRel);
            self.notify_audio();
            self.notify_video();
            self.notify_prefetch();
            return start_us;
        }
        if next_bits != 1 {
            self.audio_playing.store(false, Ordering::Release);
        }
        self.notify_audio();
        self.notify_video();
        self.notify_prefetch();
        self.latest_seek_us.load(Ordering::Acquire)
    }

    pub fn current_playback_state(&self) -> PlaybackState {
        match self.playback_state.load(Ordering::Acquire) {
            1 => PlaybackState::Playing,
            2 => PlaybackState::Scrubbing,
            _ => PlaybackState::Stopped,
        }
    }

    pub fn current_playback_quality(&self) -> PlaybackQuality {
        match self.playback_quality.load(Ordering::Acquire) {
            1 => PlaybackQuality::HalfDraft,
            2 => PlaybackQuality::QuarterDraft,
            _ => PlaybackQuality::Full,
        }
    }

    pub fn telemetry_snapshot(&self) -> TelemetrySnapshot {
        let dims = self.cached_seq_dims.load(Ordering::Acquire);
        let width = ((dims >> 32) as u32).max(16);
        let height = ((dims & 0xFFFF_FFFF) as u32).max(16);
        let render_cache_bytes = self.cached_render_bytes.load(Ordering::Acquire);
        let budget = vel_media::compute_frame_cache_budget(width, height);
        let gpu_name = self
            .gpu_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "GPU".to_string());
        let backend = self
            .gpu_backend
            .lock()
            .map(|b| b.clone())
            .unwrap_or_else(|_| "Metal".to_string());
        let active_engine = self
            .active_engine
            .lock()
            .map(|e| *e)
            .unwrap_or(VelocityEngine::WgslOpticalFlow);
        let playback_state = self.current_playback_state();
        let is_normal_1x = (self.current_playback_rate() - 1.0).abs() < 0.01;
        let playback_time_us = if playback_state == PlaybackState::Playing && is_normal_1x {
            self.audio_clock.interpolated_position_us()
        } else {
            self.latest_seek_us.load(Ordering::Acquire)
        };
        let frame_time_ms = (self.frame_time_us.load(Ordering::Acquire) as f32) / 1000.0;

        TelemetrySnapshot {
            gpu_name,
            backend,
            vram_used_mb: (self.gpu_texture_bytes.load(Ordering::Acquire) / (1024 * 1024)) as u32,
            vram_budget_mb: (budget.frame_cache_budget_bytes / (1024 * 1024)) as u32,
            frame_time_ms,
            active_engine,
            playback_time_us,
            playback_state,
            render_cache_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vel_schema::{ProjectOp, new_entity_id};

    fn rename_lut(session: &mut DocumentSession, path: &str) {
        let mut lut = session.project.color_lut.clone();
        lut.path = Some(path.to_string());
        session
            .commit(ProjectTransaction {
                seq: 0,
                label: "lut".to_string(),
                operations: vec![ProjectOp::SetProjectLut { lut }],
            })
            .expect("commit");
    }

    #[test]
    fn undo_keeps_imported_assets_and_sequence_numbers_move_forward() {
        let mut session = DocumentSession::default();
        rename_lut(&mut session, "first.cube");
        let asset = MediaAsset {
            id: new_entity_id(),
            name: "clip.mp4".to_string(),
            kind: MediaKind::Video,
            storage_mode: vel_schema::AssetStorageMode::LeaveInPlace,
            original_path: "/tmp/clip.mp4".to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: String::new(),
            file_size_bytes: 0,
            duration_us: 1_000_000,
            width: Some(1920),
            height: Some(1080),
            fps: Some(Rational::FPS_60),
            is_vfr: false,
            proxy_status: vel_schema::ProxyStatus::None,
            is_offline: false,
            corrupt_intervals: Vec::new(),
            game_profile: None,
            highlights: Vec::new(),
            clip_role: Default::default(),
            footage_segments: Vec::new(),
            scene_cuts_us: Vec::new(),
        };
        rename_lut(&mut session, "second.cube");
        session.insert_asset(&asset);
        let seq_before = session.project.last_seq;

        assert!(session.undo());
        assert_eq!(
            session.project.color_lut.path.as_deref(),
            Some("first.cube")
        );
        assert!(session.project.assets.contains_key(&asset.id));
        assert!(session.project.last_seq > seq_before);

        assert!(session.redo());
        assert_eq!(
            session.project.color_lut.path.as_deref(),
            Some("second.cube")
        );
        assert!(session.project.assets.contains_key(&asset.id));
        assert!(!session.redo());
    }
}
