use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vel_audio::mix_timeline_window;
use vel_gpu::{GpuContext, RifeEngine};
use vel_media::{
    HardwareEncoderRegistry, StreamingVideoDecoder, StreamingVideoExporter, VideoExportSpec,
};
use vel_project::{BundlePaths, resolve_asset_path, verify_export_disk_space};
use vel_schema::{
    EntityId, ExportProgressEvent, ExportQualityPreset, ExportRequest, IpcError, MediaAsset,
    MediaKind, ProjectSchema, TimeRangeUs, TrackKind,
};

use crate::compositor::{
    ComposeOutcome, ComposeRequest, Compositor, DecodeGuard, RenderMode, RenderSnapshot,
};
use crate::events::EngineEvent;
use crate::state::{
    AudioSources, EngineState, VideoSource, VideoSources, decode_asset_audio, index_cache_dir,
    playable_asset_path,
};

const FRAMES_IN_FLIGHT: usize = 3;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

enum EncoderInput {
    Frame(Vec<u8>),
    Black,
    End,
}

pub struct ExportJob<'a> {
    pub request: &'a ExportRequest,
    pub snapshot: RenderSnapshot,
    pub audio_sources: &'a AudioSources,
    pub gpu: Arc<GpuContext>,
    pub registry: &'a HardwareEncoderRegistry,
    pub rife: Option<&'a Mutex<RifeEngine>>,
    pub cancel: &'a AtomicBool,
}

impl ExportJob<'_> {
    fn range(&self) -> TimeRangeUs {
        let end_us = self.snapshot.project.timeline_end_us();
        match self.request.range {
            Some(range) if range.start_us < range.end_us.min(end_us) => {
                TimeRangeUs::new(range.start_us, range.end_us.min(end_us))
            }
            _ => TimeRangeUs::new(0, end_us),
        }
    }

    pub fn total_frames(&self) -> u64 {
        let duration_us = self.range().duration_us();
        self.request.fps.frame_count_for_us(duration_us).max(1)
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn mixed_audio(&self) -> Option<Vec<f32>> {
        if !self.request.include_audio {
            return None;
        }
        let range = self.range();
        let pcm = mix_timeline_window(
            &self.snapshot.project,
            self.audio_sources,
            range.start_us,
            range.duration_us(),
        );
        pcm.iter().any(|sample| sample.abs() > 1e-5).then_some(pcm)
    }

    pub fn write_to(
        &self,
        path: &Path,
        report: &dyn Fn(ExportProgressEvent),
    ) -> Result<bool, IpcError> {
        let audio = self.mixed_audio();
        std::thread::scope(|scope| {
            let (frame_tx, frame_rx) = sync_channel(FRAMES_IN_FLIGHT);
            let (opened_tx, opened_rx) = channel();
            let encoder = std::thread::Builder::new()
                .name("vel-export-encode".to_string())
                .spawn_scoped(scope, move || {
                    self.encode_frames(path, audio, &frame_rx, move |name| {
                        let _ = opened_tx.send(name);
                    })
                })
                .map_err(|err| IpcError::new("EXPORT_THREAD_FAILED", err.to_string()))?;

            let rendered = match opened_rx.recv() {
                Ok(encoder_name) => {
                    report(ExportProgressEvent::Started {
                        total_frames: self.total_frames(),
                        encoder_name,
                    });
                    self.render_frames(frame_tx, report)
                }
                Err(_) => {
                    drop(frame_tx);
                    Ok(false)
                }
            };
            encoder
                .join()
                .map_err(|_| {
                    IpcError::new("EXPORT_ENCODE_FAILED", "Export encoder thread panicked")
                })?
                .map_err(|reason| IpcError::new("EXPORT_ENCODE_FAILED", reason))?;
            rendered
        })
    }

    fn encode_frames(
        &self,
        path: &Path,
        audio: Option<Vec<f32>>,
        frames: &Receiver<EncoderInput>,
        on_open: impl FnOnce(String),
    ) -> Result<(), String> {
        let request = self.request;
        let mut exporter = StreamingVideoExporter::open(
            path,
            VideoExportSpec {
                width: request.width,
                height: request.height,
                fps: request.fps,
                codec: request.codec,
                quality: request.quality,
                gop_size: None,
            },
            audio,
            self.registry,
        )
        .map_err(|err| err.to_string())?;
        on_open(exporter.encoder_name().to_string());
        let mut black_rgba: Option<Vec<u8>> = None;
        for input in frames {
            match input {
                EncoderInput::Frame(rgba) => {
                    exporter
                        .push_frame_rgba8(&rgba)
                        .map_err(|err| err.to_string())?;
                }
                EncoderInput::Black => {
                    let frame = black_rgba.get_or_insert_with(|| {
                        let px_count =
                            (request.width as usize).saturating_mul(request.height as usize);
                        let mut buf = vec![0u8; px_count.saturating_mul(4)];
                        for pixel in buf.as_chunks_mut::<4>().0 {
                            pixel[3] = 255;
                        }
                        buf
                    });
                    exporter
                        .push_frame_rgba8(frame)
                        .map_err(|err| err.to_string())?;
                }
                EncoderInput::End => {
                    return exporter.finish().map(drop).map_err(|err| err.to_string());
                }
            }
        }
        Ok(())
    }

    fn render_frames(
        &self,
        frames: SyncSender<EncoderInput>,
        report: &dyn Fn(ExportProgressEvent),
    ) -> Result<bool, IpcError> {
        let request = self.request;
        let total_frames = self.total_frames();
        let start_us = self.range().start_us;
        let mode = RenderMode::Export {
            blur_samples: request.motion_blur_samples.clamp(8, 64),
            output_fps: request.fps.as_f64(),
        };
        let never_aborts = AtomicU64::new(0);
        let rife_engine = self
            .rife
            .filter(|_| request.use_rife && request.quality != ExportQualityPreset::Draft);
        let mut compositor = Compositor::new(Arc::clone(&self.gpu));
        let started = Instant::now();
        let mut last_report = started;

        let send_oldest = |compositor: &mut Compositor| -> Result<bool, IpcError> {
            let rgba = compositor
                .graph()
                .take_readback()
                .map_err(|err| IpcError::new("GPU_READBACK_FAILED", err.to_string()))?;
            Ok(rgba.is_none_or(|rgba| frames.send(EncoderInput::Frame(rgba)).is_ok()))
        };

        for index in 0..total_frames {
            if self.is_cancelled() {
                return Ok(false);
            }
            let outcome = compositor.compose(&ComposeRequest {
                snapshot: &self.snapshot,
                time_us: start_us.saturating_add(request.fps.frames_to_us(index)),
                mode,
                canvas: (request.width, request.height),
                fills_canvas: request.fill_frame
                    || self.snapshot.project.meta.output_aspect
                        == vel_schema::OutputAspect::Vertical9x16,
                divisor: 1,
                guard: DecodeGuard {
                    epoch: &never_aborts,
                    expected: 0,
                },
                rife: &|mut job| {
                    job.scale = rife_scale(request.quality, job.frame_a.width, job.scale);
                    job.run(rife_engine?)
                },
            });
            let is_encoder_alive = match outcome {
                ComposeOutcome::Rendered | ComposeOutcome::Unchanged => {
                    compositor.graph().queue_readback();
                    compositor.graph().pending_readbacks() < FRAMES_IN_FLIGHT
                        || send_oldest(&mut compositor)?
                }
                ComposeOutcome::Empty | ComposeOutcome::Aborted => {
                    let mut is_alive = true;
                    while is_alive && compositor.graph().pending_readbacks() > 0 {
                        is_alive = send_oldest(&mut compositor)?;
                    }
                    is_alive && frames.send(EncoderInput::Black).is_ok()
                }
            };
            if !is_encoder_alive {
                return Ok(false);
            }

            let is_last = index + 1 == total_frames;
            if is_last || last_report.elapsed() >= PROGRESS_INTERVAL {
                last_report = Instant::now();
                let fps = (index + 1) as f32 / started.elapsed().as_secs_f32().max(0.001);
                let remaining = total_frames.saturating_sub(index.saturating_add(1)) as f32;
                let eta_f = (remaining / fps.max(0.1)).ceil();
                let eta_seconds = if eta_f.is_finite() && eta_f >= 0.0 {
                    eta_f.min(u32::MAX as f32) as u32
                } else {
                    0
                };
                report(ExportProgressEvent::FrameProgress {
                    rendered_frames: index + 1,
                    total_frames,
                    fps,
                    eta_seconds,
                });
            }
        }
        while compositor.graph().pending_readbacks() > 0 {
            if !send_oldest(&mut compositor)? {
                return Ok(false);
            }
        }
        Ok(frames.send(EncoderInput::End).is_ok())
    }
}

fn rife_scale(quality: ExportQualityPreset, width: u32, clip_scale: f32) -> f32 {
    let safe_clip = if clip_scale.is_finite() {
        clip_scale
    } else {
        0.75
    };
    match quality {
        ExportQualityPreset::Draft | ExportQualityPreset::Balanced => 0.5,
        ExportQualityPreset::High if width >= 1920 => 0.5,
        ExportQualityPreset::High => safe_clip.clamp(0.5, 1.0),
        ExportQualityPreset::VisuallyLossless if width >= 2560 => safe_clip.clamp(0.5, 0.75),
        ExportQualityPreset::VisuallyLossless if width >= 1920 => safe_clip.clamp(0.5, 1.0),
        ExportQualityPreset::VisuallyLossless => 1.0,
    }
}

struct ActiveExportAssets<'a> {
    video: Vec<&'a MediaAsset>,
    audio: Vec<&'a MediaAsset>,
}

fn assets_in_use(project: &ProjectSchema, include_audio: bool) -> ActiveExportAssets<'_> {
    let mut video_ids: HashSet<&EntityId> = HashSet::new();
    let mut audio_ids: HashSet<&EntityId> = HashSet::new();
    let has_solo = project.tracks.iter().any(|track| track.solo);
    let primary_audio_muted = project
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Audio)
        .map(|track| track.muted || track.audio_muted || (has_solo && !track.solo))
        .unwrap_or(has_solo);
    let detached_video_ids: HashSet<&str> = project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio)
        .flat_map(|track| track.clips.iter())
        .filter_map(|clip| clip.id.strip_suffix("-audio"))
        .collect();
    for track in &project.tracks {
        match track.kind {
            TrackKind::Video => {
                let video_on = !track.muted;
                let audio_on = include_audio && !track.audio_muted && (!has_solo || track.solo);
                if !video_on && !audio_on {
                    continue;
                }
                for clip in &track.clips {
                    let Some(id) = clip.asset_id.as_ref() else {
                        continue;
                    };
                    if video_on && !clip.muted {
                        video_ids.insert(id);
                    }
                    if audio_on
                        && !clip.audio_muted
                        && !detached_video_ids.contains(clip.id.as_str())
                    {
                        audio_ids.insert(id);
                    }
                }
            }
            TrackKind::Audio
                if include_audio
                    && !track.muted
                    && !track.audio_muted
                    && (!has_solo || track.solo) =>
            {
                for clip in &track.clips {
                    if !clip.muted
                        && !clip.audio_muted
                        && let Some(id) = clip.asset_id.as_ref()
                    {
                        audio_ids.insert(id);
                    }
                }
            }
            _ => {}
        }
    }
    if include_audio
        && !project.audio_sync.uses_track_clips
        && !project.audio_sync.muted
        && !primary_audio_muted
    {
        audio_ids.extend(project.audio_sync.bgm_asset_id.as_ref());
    }
    ActiveExportAssets {
        video: video_ids
            .into_iter()
            .filter_map(|id| project.assets.get(id))
            .collect(),
        audio: audio_ids
            .into_iter()
            .filter_map(|id| project.assets.get(id))
            .collect(),
    }
}

fn source_path(paths: Option<&BundlePaths>, asset: &MediaAsset) -> PathBuf {
    let original = match paths {
        Some(paths) => resolve_asset_path(paths, asset),
        None => PathBuf::from(&asset.original_path),
    };
    if original.is_file() {
        original
    } else {
        playable_asset_path(paths, asset)
    }
}

fn open_sources(
    project: &ProjectSchema,
    paths: Option<&BundlePaths>,
    loaded_audio: &AudioSources,
    include_audio: bool,
) -> Result<(VideoSources, AudioSources), IpcError> {
    let index_dir = paths.map(index_cache_dir);
    let mut videos = VideoSources::new();
    let mut audio = loaded_audio.clone();
    let active = assets_in_use(project, include_audio);
    for asset in active.video {
        let path = source_path(paths, asset);
        if !path.is_file() {
            return Err(IpcError::new(
                "EXPORT_MEDIA_MISSING",
                format!("원본 미디어를 찾을 수 없습니다: {}", asset.name),
            ));
        }
        if asset.kind == MediaKind::Video {
            let decoder = StreamingVideoDecoder::open_with_index_cache(&path, index_dir.as_deref())
                .map_err(|err| IpcError::new("DECODE_FAILED", err.to_string()))?;
            videos.insert(asset.id.clone(), VideoSource::new(decoder));
        }
    }
    if include_audio {
        for asset in active.audio {
            if audio.contains_key(&asset.id) {
                continue;
            }
            let path = source_path(paths, asset);
            if !path.is_file() {
                return Err(IpcError::new(
                    "EXPORT_MEDIA_MISSING",
                    format!("원본 미디어를 찾을 수 없습니다: {}", asset.name),
                ));
            }
            if let Some(pcm) = decode_asset_audio(&path, asset.kind) {
                audio.insert(asset.id.clone(), pcm.into());
            }
        }
    }
    Ok((videos, audio))
}

fn overwrites_source(output: &Path, project: &ProjectSchema, paths: Option<&BundlePaths>) -> bool {
    let Ok(output) = output.canonicalize() else {
        return false;
    };
    project.assets.values().any(|asset| {
        source_path(paths, asset)
            .canonicalize()
            .is_ok_and(|source| source == output)
    })
}

fn temporary_path(output: &Path) -> PathBuf {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let part = |value: Option<&std::ffi::OsStr>, fallback: &str| {
        value
            .and_then(|v| v.to_str())
            .unwrap_or(fallback)
            .to_string()
    };
    let stem = part(output.file_stem(), "velocity_export");
    let extension = part(output.extension(), "mp4");
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    output.with_file_name(format!("{stem}.{pid}.{seq}.tmp.{extension}"))
}

pub fn run_export(
    state: &EngineState,
    mut request: ExportRequest,
    on_event: &dyn Fn(ExportProgressEvent),
) -> Result<(), IpcError> {
    request.width = request.width.clamp(16, 7680) & !1;
    request.height = request.height.clamp(16, 4320) & !1;
    request.fps = vel_schema::Rational::new(request.fps.num.max(1), request.fps.safe_den());
    let output = PathBuf::from(&request.output_path);
    let temporary = temporary_path(&output);
    let started = Instant::now();
    let report = |event: ExportProgressEvent| {
        state
            .events
            .emit(EngineEvent::ExportProgress(event.clone()));
        on_event(event);
    };
    let result = export_to(state, &request, &output, &temporary, &report);
    if !matches!(result, Ok(true)) {
        let _ = std::fs::remove_file(&temporary);
    }
    match &result {
        Ok(true) => report(ExportProgressEvent::Completed {
            output_path: request.output_path.clone(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            file_size_bytes: std::fs::metadata(&output).map_or(0, |meta| meta.len()),
        }),
        Ok(false) => report(ExportProgressEvent::Cancelled {}),
        Err(err) => report(ExportProgressEvent::Failed {
            message: err.message.clone(),
        }),
    }
    result.map(drop)
}

fn export_to(
    state: &EngineState,
    request: &ExportRequest,
    output: &Path,
    temporary: &Path,
    report: &dyn Fn(ExportProgressEvent),
) -> Result<bool, IpcError> {
    state.export_cancel.store(false, Ordering::Release);
    let (project, paths, loaded_audio) = {
        let session = state
            .session
            .lock()
            .map_err(|_| IpcError::new("STATE_LOCK_POISONED", "Failed to acquire session lock"))?;
        (
            Arc::clone(&session.project),
            session.bundle.as_ref().map(|bundle| bundle.paths.clone()),
            Arc::clone(&session.audio_sources),
        )
    };
    if let Some(directory) = output.parent()
        && !directory.as_os_str().is_empty()
    {
        std::fs::create_dir_all(directory)
            .map_err(|err| IpcError::new("EXPORT_DIR_FAILED", err.to_string()))?;
    }
    if overwrites_source(output, &project, paths.as_ref()) {
        return Err(IpcError::new(
            "EXPORT_OVERWRITES_SOURCE",
            "프로젝트에서 쓰는 원본 파일에는 덮어쓸 수 없습니다. 다른 이름으로 저장하세요.",
        ));
    }
    let gpu = match state.gpu_ctx.lock().ok().and_then(|ctx| ctx.clone()) {
        Some(ctx) => ctx,
        None => Arc::new(
            GpuContext::new_headless_blocking()
                .map_err(|err| IpcError::new("GPU_INIT_FAILED", err.to_string()))?,
        ),
    };
    let (videos, audio_sources) = open_sources(
        &project,
        paths.as_ref(),
        &loaded_audio,
        request.include_audio,
    )?;
    let job = ExportJob {
        request,
        snapshot: RenderSnapshot {
            project,
            videos: Arc::new(videos),
        },
        audio_sources: &audio_sources,
        gpu,
        registry: &state.encoder_registry,
        rife: Some(&state.rife_engine),
        cancel: &state.export_cancel,
    };
    let estimated_bytes = job
        .total_frames()
        .saturating_mul(u64::from(request.width))
        .saturating_mul(u64::from(request.height))
        / 4;
    verify_export_disk_space(output, estimated_bytes.max(1024 * 1024))
        .map_err(|err| IpcError::new("INSUFFICIENT_DISK_SPACE", err.to_string()))?;
    if !job.write_to(temporary, report)? {
        return Ok(false);
    }
    std::fs::rename(temporary, output)
        .map_err(|err| IpcError::new("EXPORT_RENAME_FAILED", err.to_string()))?;
    Ok(true)
}

pub fn has_visible_video(project: &ProjectSchema) -> bool {
    project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video && !track.muted)
        .flat_map(|track| &track.clips)
        .any(|clip| !clip.muted && clip.asset_id.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vel_schema::{AssetStorageMode, Clip, ClipRole, ProxyStatus, Rational};

    fn test_asset(id: &str, kind: MediaKind) -> MediaAsset {
        MediaAsset {
            id: id.to_string(),
            name: id.to_string(),
            kind,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: format!("/tmp/{id}"),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: "0".to_string(),
            file_size_bytes: 1,
            duration_us: 2_000_000,
            width: (kind == MediaKind::Video).then_some(1920),
            height: (kind == MediaKind::Video).then_some(1080),
            fps: (kind == MediaKind::Video).then_some(Rational::FPS_60),
            is_vfr: false,
            proxy_status: ProxyStatus::None,
            is_offline: false,
            corrupt_intervals: Vec::new(),
            game_profile: None,
            highlights: Vec::new(),
            clip_role: ClipRole::Auto,
            footage_segments: Vec::new(),
            scene_cuts_us: Vec::new(),
        }
    }

    #[test]
    fn assets_in_use_skips_muted_or_disabled_audio_sources() {
        let mut project = ProjectSchema::new("Exp", 1920, 1080, Rational::FPS_60);
        project
            .assets
            .insert("vid".to_string(), test_asset("vid", MediaKind::Video));
        project
            .assets
            .insert("bgm".to_string(), test_asset("bgm", MediaKind::Audio));
        project
            .assets
            .insert("sfx".to_string(), test_asset("sfx", MediaKind::Audio));
        project.tracks[1].clips.push(Clip {
            id: "c-vid".to_string(),
            asset_id: Some("vid".to_string()),
            name: "vid".to_string(),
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
        });
        project.tracks[2].clips.push(Clip {
            id: "c-sfx".to_string(),
            asset_id: Some("sfx".to_string()),
            name: "sfx".to_string(),
            timeline_start_us: 0,
            duration_us: 1_000_000,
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
        });
        project.audio_sync.bgm_asset_id = Some("bgm".to_string());

        fn all_ids<'a>(active: ActiveExportAssets<'a>) -> HashSet<&'a str> {
            active
                .video
                .into_iter()
                .chain(active.audio)
                .map(|a| a.id.as_str())
                .collect()
        }

        assert_eq!(
            all_ids(assets_in_use(&project, true)),
            HashSet::from(["vid", "bgm", "sfx"])
        );

        let video_only = assets_in_use(&project, false);
        assert_eq!(
            video_only
                .video
                .iter()
                .map(|a| a.id.as_str())
                .collect::<HashSet<_>>(),
            HashSet::from(["vid"])
        );
        assert!(video_only.audio.is_empty());

        project.audio_sync.muted = true;
        assert_eq!(
            all_ids(assets_in_use(&project, true)),
            HashSet::from(["vid", "sfx"])
        );

        project.audio_sync.muted = false;
        project.audio_sync.uses_track_clips = true;
        assert_eq!(
            all_ids(assets_in_use(&project, true)),
            HashSet::from(["vid", "sfx"])
        );

        project.audio_sync.uses_track_clips = false;
        project.tracks[1].solo = true;
        assert_eq!(
            all_ids(assets_in_use(&project, true)),
            HashSet::from(["vid"])
        );

        project.tracks[1].solo = false;
        project.audio_sync.bgm_asset_id = None;
        project.tracks[1].muted = true;
        project.tracks[2].clips.clear();
        let mut detached = project.tracks[1].clips[0].clone();
        detached.id = "c-vid-audio".to_string();
        project.tracks[2].clips.push(detached);
        let audio_only_vid = assets_in_use(&project, true);
        assert!(audio_only_vid.video.is_empty());
        assert_eq!(
            audio_only_vid
                .audio
                .iter()
                .map(|a| a.id.as_str())
                .collect::<HashSet<_>>(),
            HashSet::from(["vid"])
        );

        project.tracks[2].clips[0].audio_muted = true;
        let muted_detached = assets_in_use(&project, true);
        assert!(muted_detached.video.is_empty());
        assert!(muted_detached.audio.is_empty());
    }
}
