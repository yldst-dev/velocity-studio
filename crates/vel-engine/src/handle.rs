use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use vel_ai::{
    ChoreographyPlan, ModelStatus, SlotVariantRing, assemble_ai_rough_cut,
    assemble_auto_twixtor_choreography, classify_and_scan_asset,
    compile_director_prompt_with_optional_llm, inspect_catalog_status,
    scan_vod_highlights_multimodal,
};
use vel_audio::{
    MIX_SAMPLE_RATE, WaveformCache, analyze_audio_beats, analyze_song_structure,
    build_pre_drop_muffle_curves, decode_audio_file, list_output_devices, to_stereo_48k,
};
use vel_gpu::SurfacePresenter;
use vel_media::{
    ProbedEncoder, StreamingVideoDecoder, extract_audio_pcm_48k_stereo,
    generate_video_filmstrip_webp, probe_video_file,
};
use vel_project::{
    BundlePaths, MediaIngestMeta, ProjectBundle, export_project_fcpxml, put_render_cache_file,
    resolve_asset_path, stage_media_file,
};
use vel_schema::{
    AiRoughCutSpec, AnchorRole, AppPreferences, AssetStorageMode, AudioBeatTrack,
    AudioDeviceChangePolicy, AudioOutputDeviceInfo, AudioOutputStatus, BackupSnapshotInfo,
    BeatKind, BeatMarker, BeatPinTarget, BeatSource, Clip, ClipMarker, ClipRole, CopilotProposal,
    DepthFxConfig, DirectorBackendConfig, EffectNode, EffectParams, EngineDiagnostic, EntityId,
    ExportCodec, ExportRequest, ForegroundGlowConfig, GameProfile, HighlightCandidate,
    HighlightEventKind, HighlightSource, IngestProgressEvent, LayerBlendMode, LutConfig,
    MasterAudioState, MediaAsset, MediaKind, MotionBlurConfig, OutputAspect, PlaybackQuality,
    PlaybackState, ProjectOp, ProjectSchema, ProjectSettingsPatch, ProjectTransaction, ProxyStatus,
    Rational, RecoveryStatus, SongSection, SongSectionKind, TelemetrySnapshot, TimeRangeUs, TimeUs,
    Track, TrackKind, UiLocale, VelocityConfig, VelocityEngine, VelocityKeyframe,
    VelocityStyleTemplate, ViewportBounds, WeaponClass, YoutubeTrackInfoDto,
    deform_pin_locked_bracket, new_entity_id, solve_beat_pinned_velocity,
};

use crate::demo::ensure_playable_demo_bundle;
use crate::dirs::EngineDirs;
use crate::edit_ops::{ClipEdge, Timeline};
use crate::engine_loop::{
    attach_surface_presenter, init_gpu_and_background_loops, spawn_media_load,
};
use crate::events::EngineEvent;
use crate::exporter::run_export;
use crate::preferences::{
    self, load_preferences, record_recent_project, remove_recent_project, save_preferences,
};
use crate::recovery::{
    inspect_unclean_session, install_crash_hook, mark_session_clean_shutdown, now_unix_ms,
    now_unix_secs,
};
use crate::state::{EngineState, index_cache_dir, playable_asset_path};
use crate::velocity_ops::{
    FragmovieRecipe, VelocityPreset, apply_style, insert_impact_dip, sync_clip_to_markers,
};
use crate::youtube::{
    convert_downloaded_audio_to_wav, download_youtube_audio_blocking, fetch_youtube_info_blocking,
    resolve_or_bootstrap_yt_dlp, sanitize_bgm_filename, validate_youtube_url,
};

#[derive(Clone)]
pub struct EngineHandle {
    pub state: Arc<EngineState>,
}

impl EngineHandle {
    pub fn boot(dirs: EngineDirs) -> Self {
        install_crash_hook(dirs.app_data_dir.clone());
        let state = Arc::new(EngineState::with_dirs(dirs));
        let prefs = load_preferences(&state.dirs);
        let _ = state.apply_audio_preferences(
            prefs.audio_output_device_id.clone(),
            prefs.audio_device_change_policy,
            prefs.audio_notify_on_device_change,
        );
        let _ = init_gpu_and_background_loops(Arc::clone(&state));

        if let Some(unclean) = inspect_unclean_session(&state.dirs) {
            let bundle_path = PathBuf::from(&unclean.bundle_path);
            if let Ok((bundle, replay, _diags)) = ProjectBundle::open(&bundle_path) {
                let restored_name = bundle.project.meta.name.clone();
                let restored_seq = bundle.project.last_seq;
                let restored_dims = (bundle.project.meta.width, bundle.project.meta.height);
                let restored_playhead = unclean.playhead_us.min(bundle.project.playback_end_us());
                if let Ok(mut session) = state.session.lock() {
                    let load_job = session.adopt_bundle(bundle);
                    drop(session);
                    state.update_seq_dims(restored_dims.0, restored_dims.1);
                    state.record_seek(restored_playhead, PlaybackQuality::Full);
                    if let Ok(mut pending) = state.pending_recovery.lock() {
                        *pending = Some(RecoveryStatus {
                            recovered_after_crash: true,
                            recovered_from_backup: replay.recovered_from_backup,
                            replayed_transactions: replay.applied_transactions as u32,
                            bundle_path: unclean.bundle_path.clone(),
                            project_name: restored_name.clone(),
                            playhead_us: restored_playhead,
                            last_seq: restored_seq,
                            last_saved_unix_ms: now_unix_ms(),
                        });
                    }
                    spawn_media_load(Arc::clone(&state), load_job);
                    state.events.emit(EngineEvent::Toast {
                        title: format!("Recovered {restored_name}"),
                        detail: format!("WAL sequence {restored_seq} restored automatically"),
                        is_error: false,
                    });
                }
            }
        }

        Self { state }
    }

    pub fn boot_headless(dirs: EngineDirs) -> Self {
        let state = Arc::new(EngineState::with_dirs(dirs));
        Self { state }
    }

    pub fn attach_presenter(
        &self,
        presenter: SurfacePresenter,
        actual_w: u32,
        actual_h: u32,
    ) -> Result<(), String> {
        let ctx = self
            .state
            .gpu_ctx
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "GPU context not initialized".to_string())?;
        attach_surface_presenter(Arc::clone(&self.state), ctx, presenter, actual_w, actual_h);
        Ok(())
    }

    pub fn gpu_context(&self) -> Option<Arc<vel_gpu::GpuContext>> {
        self.state.gpu_ctx.lock().ok().and_then(|g| g.clone())
    }

    pub fn drain_events(&self) -> Vec<EngineEvent> {
        self.state.events.drain()
    }

    pub fn project(&self) -> Arc<ProjectSchema> {
        self.state
            .session
            .lock()
            .map(|s| s.displayed_project())
            .unwrap_or_else(|_| {
                Arc::new(ProjectSchema::new("Untitled", 1920, 1080, Rational::FPS_60))
            })
    }

    pub fn committed_project(&self) -> Arc<ProjectSchema> {
        self.state
            .session
            .lock()
            .map(|s| Arc::clone(&s.project))
            .unwrap_or_else(|_| {
                Arc::new(ProjectSchema::new("Untitled", 1920, 1080, Rational::FPS_60))
            })
    }

    pub fn bundle_path(&self) -> Option<PathBuf> {
        self.state
            .session
            .lock()
            .ok()
            .and_then(|s| s.bundle.as_ref().map(|b| b.paths.root.clone()))
    }

    pub fn can_undo(&self) -> bool {
        self.state
            .session
            .lock()
            .is_ok_and(|s| !s.undo_stack.is_empty())
    }

    pub fn can_redo(&self) -> bool {
        self.state
            .session
            .lock()
            .is_ok_and(|s| !s.redo_stack.is_empty())
    }

    pub fn create_project(
        &self,
        name: &str,
        bundle_path: &Path,
        width: u32,
        height: u32,
        fps: Rational,
    ) -> Result<Arc<ProjectSchema>, String> {
        let bundle = ProjectBundle::create_from_project(
            bundle_path,
            ProjectSchema::new(name, width, height, fps).with_editing_tracks(),
        )
        .map_err(|err| err.to_string())?;
        let project = Arc::clone(&bundle.project);
        let load_job = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            session.adopt_bundle(bundle)
        };
        self.clear_project_caches();
        record_recent_project(&self.state.dirs, &bundle_path.to_string_lossy(), &project);
        self.state.update_seq_dims(width, height);
        self.state.record_seek(0, PlaybackQuality::Full);
        spawn_media_load(Arc::clone(&self.state), load_job);
        self.state.events.emit(EngineEvent::ProjectChanged);
        Ok(project)
    }

    pub fn open_project(&self, bundle_path: &Path) -> Result<Arc<ProjectSchema>, String> {
        let (bundle, _replay, _diags) =
            ProjectBundle::open(bundle_path).map_err(|err| err.to_string())?;
        let project = Arc::clone(&bundle.project);
        let load_job = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            session.adopt_bundle(bundle)
        };
        self.clear_project_caches();
        record_recent_project(&self.state.dirs, &bundle_path.to_string_lossy(), &project);
        self.state
            .update_seq_dims(project.meta.width, project.meta.height);
        self.state.record_seek(0, PlaybackQuality::Full);
        spawn_media_load(Arc::clone(&self.state), load_job);
        self.state.events.emit(EngineEvent::ProjectChanged);
        Ok(project)
    }

    pub fn open_playable_demo(&self) -> Result<Arc<ProjectSchema>, String> {
        let demo_path = self.state.dirs.demo_bundle_path();
        let mut bundle = ensure_playable_demo_bundle(&demo_path, &self.state.encoder_registry)?;
        enrich_demo_with_ai_metadata(&mut bundle);

        let project = Arc::clone(&bundle.project);
        let variant_rings = build_demo_variant_rings(&project);
        let load_job = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            session.adopt_bundle(bundle)
        };
        self.clear_project_caches();
        if let Ok(mut rings) = self.state.variant_rings.lock() {
            *rings = variant_rings;
        }
        record_recent_project(&self.state.dirs, &demo_path.to_string_lossy(), &project);
        self.state
            .update_seq_dims(project.meta.width, project.meta.height);
        self.state.record_seek(0, PlaybackQuality::Full);
        self.state.load_media(load_job);
        self.state.refresh_after_edit();
        self.state.events.emit(EngineEvent::ProjectChanged);
        self.state.events.emit(EngineEvent::Toast {
            title: "Demo Montage Ready".to_string(),
            detail: "120 FPS showcase, 142 BPM structure, and Beat-Pinned Bezier loaded"
                .to_string(),
            is_error: false,
        });
        Ok(project)
    }

    pub fn commit(
        &self,
        label: impl Into<String>,
        mut operations: Vec<ProjectOp>,
    ) -> Result<Arc<ProjectSchema>, String> {
        if operations.is_empty() {
            return Ok(self.project());
        }
        let sets_bgm = operations.iter().any(|op| {
            matches!(
                op,
                ProjectOp::SetAudioBeatTrack { audio_sync } if audio_sync.bgm_asset_id.is_some()
            )
        });
        let project = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            let autosave = self.state.dirs.default_autosave_bundle_path();
            session.ensure_autosave_bundle(&autosave);
            let next_seq = session.project.last_seq.saturating_add(1);
            if sets_bgm {
                let mut preview = (*session.project).clone();
                ProjectTransaction {
                    seq: next_seq,
                    label: String::new(),
                    operations: operations.clone(),
                }
                .apply(&mut preview);
                operations.extend(crate::editing::audio_separation_ops(&preview));
            }
            session
                .commit(ProjectTransaction {
                    seq: next_seq,
                    label: label.into(),
                    operations,
                })
                .map_err(|err| err.to_string())?;
            Arc::clone(&session.project)
        };
        self.state
            .update_seq_dims(project.meta.width, project.meta.height);
        self.state.refresh_after_edit();
        self.state.events.emit(EngineEvent::ProjectChanged);
        Ok(project)
    }

    pub fn set_preview(&self, operations: Vec<ProjectOp>) {
        if let Ok(mut session) = self.state.session.lock() {
            session.set_preview(operations);
        }
        self.state.refresh_preview();
    }

    pub fn clear_preview(&self) {
        if let Ok(mut session) = self.state.session.lock() {
            session.clear_preview();
        }
        self.state.refresh_preview();
    }

    pub fn undo(&self) -> bool {
        let dims = self.state.session.lock().ok().and_then(|mut session| {
            session
                .undo()
                .then(|| (session.project.meta.width, session.project.meta.height))
        });
        if let Some((w, h)) = dims {
            self.state.update_seq_dims(w, h);
            self.state.refresh_after_edit();
            self.state.events.emit(EngineEvent::ProjectChanged);
            true
        } else {
            false
        }
    }

    pub fn redo(&self) -> bool {
        let dims = self.state.session.lock().ok().and_then(|mut session| {
            session
                .redo()
                .then(|| (session.project.meta.width, session.project.meta.height))
        });
        if let Some((w, h)) = dims {
            self.state.update_seq_dims(w, h);
            self.state.refresh_after_edit();
            self.state.events.emit(EngineEvent::ProjectChanged);
            true
        } else {
            false
        }
    }

    pub fn sync_viewport_bounds(&self, bounds: ViewportBounds, surface_w: u32, surface_h: u32) {
        let mut changed = false;
        if let Ok(mut b) = self.state.viewport_bounds.lock()
            && *b != bounds
        {
            *b = bounds;
            changed = true;
        }
        if let Ok(mut s) = self.state.surface_size.lock()
            && *s != (surface_w.max(1), surface_h.max(1))
        {
            *s = (surface_w.max(1), surface_h.max(1));
            changed = true;
        }
        if changed {
            self.state.notify_video();
        }
    }

    pub fn seek(&self, time_us: TimeUs, quality: PlaybackQuality) {
        self.state.record_seek(time_us, quality);
    }

    pub fn skim(&self, time_us: Option<TimeUs>) {
        self.state.set_skim(time_us);
    }

    pub fn skim_asset(&self, asset_id: Option<EntityId>, time_us: Option<TimeUs>) {
        self.state.set_skim_asset(asset_id, time_us);
    }

    pub fn set_playback_state(&self, state: PlaybackState) -> TimeUs {
        self.state.set_playback_state(state)
    }

    pub fn toggle_play_pause(&self) -> (PlaybackState, TimeUs) {
        let current = self.state.current_playback_state();
        let next = if current == PlaybackState::Playing {
            PlaybackState::Stopped
        } else {
            PlaybackState::Playing
        };
        let pos = self.state.set_playback_state(next);
        (next, pos)
    }

    pub fn set_playback_rate(&self, rate: f32) -> f32 {
        self.state.set_playback_rate(rate)
    }

    pub fn current_playback_rate(&self) -> f32 {
        self.state.current_playback_rate()
    }

    pub fn current_playback_state(&self) -> PlaybackState {
        self.state.current_playback_state()
    }

    pub fn current_time_us(&self) -> TimeUs {
        let state = self.state.current_playback_state();
        let is_normal = (self.state.current_playback_rate() - 1.0).abs() < 0.01;
        if state == PlaybackState::Playing && is_normal {
            self.state.audio_clock.interpolated_position_us()
        } else {
            self.state.latest_seek_us.load(Ordering::Acquire)
        }
    }

    pub fn current_skim_us(&self) -> Option<TimeUs> {
        (!self.state.is_asset_skim_active() && self.state.skim_active.load(Ordering::Acquire))
            .then(|| self.state.skim_us.load(Ordering::Acquire))
    }

    pub fn is_asset_skim_active(&self) -> bool {
        self.state.is_asset_skim_active()
    }

    pub fn current_asset_skim(&self) -> Option<(EntityId, TimeUs)> {
        self.state.current_asset_skim()
    }

    pub fn set_master_audio(&self, volume: f32, muted: bool) -> MasterAudioState {
        self.state.set_master_audio(volume, muted)
    }

    pub fn get_master_audio(&self) -> MasterAudioState {
        self.state.get_master_audio()
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        self.state.telemetry_snapshot()
    }

    pub fn ingest_files(
        &self,
        paths: Vec<PathBuf>,
        auto_place_timeline: bool,
    ) -> Result<Vec<MediaAsset>, String> {
        self.ingest_files_with_mode(paths, auto_place_timeline, None)
    }

    fn ingest_files_with_mode(
        &self,
        paths: Vec<PathBuf>,
        auto_place_timeline: bool,
        storage_override: Option<AssetStorageMode>,
    ) -> Result<Vec<MediaAsset>, String> {
        let (expected_project_id, bundle_paths) = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            let autosave = self.state.dirs.default_autosave_bundle_path();
            session.ensure_autosave_bundle(&autosave);
            let paths = session
                .bundle
                .as_ref()
                .map(|b| b.paths.clone())
                .ok_or_else(|| "No active .vproj bundle".to_string())?;
            (session.project.meta.id.clone(), paths)
        };
        let files: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let prefs = self.load_preferences();
        let storage_mode =
            storage_override.unwrap_or_else(|| AssetStorageMode::from(prefs.default_ingest_mode));
        let total_files = files.len() as u32;
        self.state
            .events
            .emit(EngineEvent::IngestProgress(IngestProgressEvent::Started {
                total_files,
            }));

        let workers = files.len().min(
            std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(4)
                .clamp(2, 4),
        );
        let next_index = AtomicUsize::new(0);
        let completed_count = AtomicUsize::new(0);
        let collected: Mutex<Vec<(usize, PreparedSummary)>> =
            Mutex::new(Vec::with_capacity(files.len()));

        std::thread::scope(|scope| {
            for _ in 0..workers {
                let files = &files;
                let bundle_paths = &bundle_paths;
                let expected_project_id = &expected_project_id;
                let next_index = &next_index;
                let completed_count = &completed_count;
                let collected = &collected;
                scope.spawn(move || {
                    loop {
                        let idx = next_index.fetch_add(1, Ordering::Relaxed);
                        let Some(src_path) = files.get(idx) else {
                            break;
                        };
                        let name = src_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        match prepare_single_ingest(
                            src_path,
                            bundle_paths,
                            storage_mode,
                            prefs.auto_vfr_proxy,
                        ) {
                            Ok(prepared) => {
                                match self.commit_prepared_ingest(prepared, expected_project_id) {
                                    Ok(summary) => {
                                        let done = completed_count.fetch_add(1, Ordering::AcqRel)
                                            as u32
                                            + 1;
                                        self.state.events.emit(EngineEvent::IngestProgress(
                                            IngestProgressEvent::FileProgress {
                                                path: name,
                                                completed_files: done,
                                                total_files,
                                                progress: (done as f32 / total_files as f32)
                                                    .min(1.0),
                                            },
                                        ));
                                        self.state.events.emit(EngineEvent::IngestProgress(
                                            IngestProgressEvent::AssetReady {
                                                asset: Box::new(summary.asset.clone()),
                                            },
                                        ));
                                        if let Ok(mut guard) = collected.lock() {
                                            guard.push((idx, summary));
                                        }
                                    }
                                    Err(err) => {
                                        let done = completed_count.fetch_add(1, Ordering::AcqRel)
                                            as u32
                                            + 1;
                                        self.state.events.emit(EngineEvent::IngestProgress(
                                            IngestProgressEvent::FileProgress {
                                                path: name.clone(),
                                                completed_files: done,
                                                total_files,
                                                progress: (done as f32 / total_files as f32)
                                                    .min(1.0),
                                            },
                                        ));
                                        self.state.events.emit(EngineEvent::Diagnostic(
                                            EngineDiagnostic::ingest_failed(&name, err),
                                        ));
                                    }
                                }
                            }
                            Err(err) => {
                                let done =
                                    completed_count.fetch_add(1, Ordering::AcqRel) as u32 + 1;
                                self.state.events.emit(EngineEvent::IngestProgress(
                                    IngestProgressEvent::FileProgress {
                                        path: name.clone(),
                                        completed_files: done,
                                        total_files,
                                        progress: (done as f32 / total_files as f32).min(1.0),
                                    },
                                ));
                                self.state.events.emit(EngineEvent::Diagnostic(
                                    EngineDiagnostic::ingest_failed(&name, err),
                                ));
                            }
                        }
                    }
                });
            }
        });

        let mut ordered = collected.into_inner().unwrap_or_else(|e| e.into_inner());
        ordered.sort_by_key(|(idx, _)| *idx);

        let mut ingested = Vec::with_capacity(ordered.len());
        let mut auto_proxy_ids = Vec::new();
        for (_, summary) in ordered {
            if self.committed_project().meta.id != expected_project_id {
                break;
            }
            if summary.needs_proxy {
                auto_proxy_ids.push(summary.asset.id.clone());
            }
            if summary.asset.kind == MediaKind::Audio
                && self.committed_project().audio_sync.bgm_asset_id.is_none()
                && let Some(mono) = summary.audio_mono
            {
                let mut track =
                    analyze_audio_beats(&mono, MIX_SAMPLE_RATE, Some(summary.asset.id.clone()));
                analyze_song_structure(&mono, MIX_SAMPLE_RATE, &mut track);
                track.filter_curves =
                    build_pre_drop_muffle_curves(&track.sections, track.bpm, 250.0);
                let _ = self.commit(
                    "Set BGM",
                    vec![ProjectOp::SetAudioBeatTrack { audio_sync: track }],
                );
            }
            let project = self.committed_project();
            let is_bgm = project.audio_sync.bgm_asset_id.as_ref() == Some(&summary.asset.id);
            if auto_place_timeline && !is_bgm {
                let end_us = project.timeline_end_us();
                let _ = self.insert_asset_to_timeline(&summary.asset.id, end_us);
            }
            ingested.push(summary.asset);
        }

        self.state.events.emit(EngineEvent::IngestProgress(
            IngestProgressEvent::Completed {
                ingested_count: ingested.len() as u32,
            },
        ));
        if self.committed_project().meta.id == expected_project_id {
            self.state.refresh_after_edit();
            self.state.events.emit(EngineEvent::ProjectChanged);
            if !auto_proxy_ids.is_empty() {
                self.spawn_auto_proxy_batch(auto_proxy_ids);
            }
        }
        Ok(ingested)
    }

    fn commit_prepared_ingest(
        &self,
        mut prepared: PreparedIngest,
        expected_project_id: &str,
    ) -> Result<PreparedSummary, String> {
        let asset_id = prepared.asset.id.clone();
        let mut session = self.state.session.lock().map_err(|_| "session lock")?;
        if session.project.meta.id != expected_project_id {
            return Err("Project changed during import".to_string());
        }
        if let Some(bundle) = &mut session.bundle {
            bundle
                .db
                .upsert_asset(&prepared.asset)
                .map_err(|err| err.to_string())?;
            if let Some(wf_bytes) = prepared.wf_bytes.take()
                && put_render_cache_file(
                    &bundle.paths,
                    &bundle.db,
                    &format!("wf_{asset_id}"),
                    "waveforms",
                    &format!("{asset_id}.wf"),
                    &wf_bytes,
                    None,
                )
                .is_ok()
            {
                prepared.asset.waveform_rel_path =
                    Some(format!("Render Cache/waveforms/{asset_id}.wf"));
            }
            if let Some(thumb_bytes) = prepared.thumb_bytes.take()
                && put_render_cache_file(
                    &bundle.paths,
                    &bundle.db,
                    &format!("thumb_{asset_id}"),
                    "thumbnails",
                    &format!("{asset_id}.webp"),
                    &thumb_bytes,
                    None,
                )
                .is_ok()
            {
                prepared.asset.thumbnail_rel_path =
                    Some(format!("Render Cache/thumbnails/{asset_id}.webp"));
            }
            let _ = bundle.db.upsert_asset(&prepared.asset);
        }
        if let Some(stereo) = prepared.stereo_48k.take() {
            session.register_audio_source(asset_id.clone(), stereo);
        }
        if let Some(streamer) = prepared.streamer.take() {
            session.register_video_streamer(asset_id.clone(), streamer);
        }
        session
            .record_asset(&prepared.asset)
            .map_err(|err| err.to_string())?;
        Ok(PreparedSummary {
            asset: prepared.asset,
            audio_mono: prepared.audio_mono,
            needs_proxy: prepared.needs_proxy,
        })
    }

    fn spawn_auto_proxy_batch(&self, asset_ids: Vec<EntityId>) {
        if asset_ids.is_empty() {
            return;
        }
        for id in &asset_ids {
            self.state.events.emit(EngineEvent::ProxyProgress {
                asset_id: id.clone(),
                percent: 0.0,
                is_finished: false,
            });
        }
        let engine = self.clone();
        let fallback_events = Arc::clone(&self.state.events);
        let fallback_ids = asset_ids.clone();
        if std::thread::Builder::new()
            .name("vel-auto-proxy-pool".to_string())
            .spawn(move || {
                let workers = asset_ids.len().min(2);
                let cursor = AtomicUsize::new(0);
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        let engine = &engine;
                        let asset_ids = &asset_ids;
                        let cursor = &cursor;
                        scope.spawn(move || {
                            while !engine.state.shutdown.load(Ordering::Acquire) {
                                let idx = cursor.fetch_add(1, Ordering::Relaxed);
                                let Some(id) = asset_ids.get(idx) else {
                                    break;
                                };
                                let _ = engine.rebuild_proxy(id);
                            }
                        });
                    }
                });
            })
            .is_err()
        {
            for id in fallback_ids {
                fallback_events.emit(EngineEvent::ProxyProgress {
                    asset_id: id,
                    percent: 0.0,
                    is_finished: true,
                });
            }
        }
    }

    pub fn insert_asset_to_timeline(
        &self,
        asset_id: &EntityId,
        at_us: TimeUs,
    ) -> Result<Clip, String> {
        let clip_id = self.place_asset(asset_id, None, at_us, None)?;
        self.committed_project()
            .find_clip(&clip_id)
            .cloned()
            .ok_or_else(|| "The clip was not placed".to_string())
    }

    pub fn rename_asset(&self, asset_id: &EntityId, name: impl Into<String>) -> Result<(), String> {
        let name = name.into();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Name cannot be empty".to_string());
        }
        let project = self.committed_project();
        if !project.assets.contains_key(asset_id) {
            return Err("Media asset not found".to_string());
        }
        let _ = self.commit(
            "Rename Media Asset",
            vec![ProjectOp::RenameAsset {
                asset_id: asset_id.clone(),
                name: trimmed.to_string(),
            }],
        )?;
        Ok(())
    }

    pub fn remove_asset(&self, asset_id: &EntityId) -> Result<(), String> {
        self.remove_assets(std::slice::from_ref(asset_id))
    }

    pub fn remove_assets(&self, asset_ids: &[EntityId]) -> Result<(), String> {
        if asset_ids.is_empty() {
            return Ok(());
        }
        let mut seen = std::collections::HashSet::with_capacity(asset_ids.len());
        let ops: Vec<ProjectOp> = asset_ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .map(|asset_id| ProjectOp::RemoveAsset {
                asset_id: asset_id.clone(),
            })
            .collect();
        let label = if ops.len() == 1 {
            "Remove Media Asset".to_string()
        } else {
            format!("Remove {} Media Assets", ops.len())
        };
        let _ = self.commit(label, ops)?;
        Ok(())
    }

    pub fn split_clip_at(
        &self,
        clip_id: &EntityId,
        timeline_us: TimeUs,
        lift_to_upper_layer: bool,
    ) -> Result<EntityId, String> {
        let project = self.committed_project();
        let track_index = project
            .tracks
            .iter()
            .position(|track| track.clips.iter().any(|clip| clip.id == *clip_id))
            .ok_or_else(|| "Clip not found".to_string())?;
        let mut timeline = Timeline::new(Arc::clone(&project), true);
        let right_id = timeline
            .split(clip_id, timeline_us)
            .ok_or_else(|| "Playhead must be inside the selected clip to split".to_string())?;
        if !lift_to_upper_layer {
            self.commit("Split Clip", timeline.into_ops())?;
            return Ok(right_id);
        }
        let lifted = timeline
            .clip(&right_id)
            .cloned()
            .ok_or_else(|| "Clip not found".to_string())?;
        let kind = project.tracks[track_index].kind;
        let next_num = project.next_available_track_number(kind);
        let mut upper = Track::new(track_name_for_number(kind, next_num), kind);
        upper.clips.push(lifted);
        let insert_idx = project.track_insert_index(kind, next_num) as u32;
        let mut operations = timeline.into_ops();
        operations.extend([
            ProjectOp::RemoveClip {
                clip_id: right_id.clone(),
            },
            ProjectOp::InsertTrack {
                index: insert_idx,
                track: upper,
            },
        ]);
        self.commit("Split & Lift Layer", operations)?;
        Ok(right_id)
    }

    pub fn split_bgm_at(
        &self,
        at_us: TimeUs,
        lift_to_upper_layer: bool,
    ) -> Result<EntityId, String> {
        let project = self.committed_project();
        let sync = &project.audio_sync;
        if sync.uses_track_clips {
            return Err("Music is already split into clips".to_string());
        }
        let bgm_id = sync
            .bgm_asset_id
            .as_ref()
            .ok_or_else(|| "No music track to split".to_string())?;
        let asset = project
            .assets
            .get(bgm_id)
            .ok_or_else(|| "Music asset not found".to_string())?;
        let bgm_lane =
            crate::edit_ops::bgm_track(&project).ok_or_else(|| "No audio track".to_string())?;
        if bgm_lane.locked {
            return Err("Unlock the audio track first".to_string());
        }
        let start_us = sync.offset_us;
        let duration_us = sync.active_bgm_duration_us(asset.duration_us);
        let end_us = start_us.saturating_add(duration_us);
        let frame_us = project.meta.fps.frame_duration_us().max(1);
        if at_us <= start_us.saturating_add(frame_us) || at_us >= end_us.saturating_sub(frame_us) {
            return Err("Move the playhead inside the audio clip to split".to_string());
        }
        let left_dur = at_us - start_us;
        let right_dur = end_us - at_us;

        let mut left = clip_from_asset(asset, start_us);
        left.duration_us = left_dur;
        left.source_in_us = sync.trim_start_us;
        left.volume_db = sync.volume_db;
        left.muted = sync.muted;
        left.audio_muted = sync.muted;
        left.adjust.fade_in_us = (u64::from(sync.fade_in_ms) * 1_000).min(left_dur);
        left.adjust.fade_out_us = 0;

        let mut right = clip_from_asset(asset, at_us);
        let right_id = right.id.clone();
        right.duration_us = right_dur;
        right.source_in_us = sync.trim_start_us.saturating_add(left_dur);
        right.volume_db = sync.volume_db;
        right.muted = sync.muted;
        right.audio_muted = sync.muted;
        right.adjust.fade_in_us = 0;
        right.adjust.fade_out_us = (u64::from(sync.fade_out_ms) * 1_000).min(right_dur);

        let mut next_sync = sync.clone();
        next_sync.uses_track_clips = true;

        let mut ops = vec![
            ProjectOp::SetAudioBeatTrack {
                audio_sync: next_sync,
            },
            ProjectOp::UpsertClip {
                track_id: bgm_lane.id.clone(),
                clip: left,
            },
        ];
        if lift_to_upper_layer {
            let next_num = project.next_available_track_number(TrackKind::Audio);
            let mut upper = Track::new(
                track_name_for_number(TrackKind::Audio, next_num),
                TrackKind::Audio,
            );
            upper.clips.push(right);
            let insert_idx = project.track_insert_index(TrackKind::Audio, next_num) as u32;
            ops.push(ProjectOp::InsertTrack {
                index: insert_idx,
                track: upper,
            });
        } else {
            ops.push(ProjectOp::UpsertClip {
                track_id: bgm_lane.id.clone(),
                clip: right,
            });
        }
        self.commit("Split Audio", ops)?;
        Ok(right_id)
    }

    pub fn trim_bgm_edge(
        &self,
        edge: crate::edit_ops::ClipEdge,
        target_us: TimeUs,
        is_ripple: bool,
        is_preview: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let sync = &project.audio_sync;
        if sync.uses_track_clips {
            return Ok(());
        }
        let Some(bgm_id) = sync.bgm_asset_id.as_ref() else {
            return Ok(());
        };
        let Some(asset) = project.assets.get(bgm_id) else {
            return Ok(());
        };
        if crate::edit_ops::bgm_track(&project).is_some_and(|t| t.locked) {
            return Err("Unlock the audio track first".to_string());
        }
        let raw_dur = asset.duration_us;
        let cur_start = sync.offset_us;
        let cur_trim_start = sync.trim_start_us.min(raw_dur);
        let cur_trim_end = sync
            .trim_end_us
            .unwrap_or(raw_dur)
            .min(raw_dur)
            .max(cur_trim_start);
        let cur_end = cur_start.saturating_add(cur_trim_end - cur_trim_start);
        let min_dur: TimeUs = 50_000;
        let mut next = sync.clone();
        match edge {
            crate::edit_ops::ClipEdge::Start => {
                let earliest_us = cur_start.saturating_sub(cur_trim_start);
                let latest_us = cur_end.saturating_sub(min_dur);
                if earliest_us >= latest_us {
                    return Ok(());
                }
                let clamped = target_us.clamp(earliest_us, latest_us);
                let delta = (i128::from(clamped) - i128::from(cur_start))
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX))
                    as i64;
                next.trim_start_us = cur_trim_start
                    .saturating_add_signed(delta)
                    .min(cur_trim_end.saturating_sub(min_dur));
                if !is_ripple {
                    next.offset_us = clamped;
                }
            }
            crate::edit_ops::ClipEdge::End => {
                let earliest_us = cur_start.saturating_add(min_dur);
                let max_end_us = cur_start.saturating_add(raw_dur.saturating_sub(cur_trim_start));
                if earliest_us > max_end_us {
                    return Ok(());
                }
                let clamped = target_us.clamp(earliest_us, max_end_us);
                let new_trim_end = cur_trim_start
                    .saturating_add(clamped - cur_start)
                    .min(raw_dur);
                next.trim_end_us = (new_trim_end < raw_dur).then_some(new_trim_end);
            }
        }
        let ops = vec![ProjectOp::SetAudioBeatTrack { audio_sync: next }];
        if is_preview {
            self.set_preview(ops);
        } else {
            self.commit("Trim Audio", ops)?;
        }
        Ok(())
    }

    pub fn delete_clip(&self, clip_id: &EntityId) -> Result<(), String> {
        let project = self.committed_project();
        let _ = unlocked_clip(&project, clip_id)?;
        self.commit(
            "Delete Clip",
            vec![ProjectOp::RemoveClip {
                clip_id: clip_id.clone(),
            }],
        )?;
        Ok(())
    }

    pub fn delete_clips(&self, clip_ids: &[EntityId]) -> Result<(), String> {
        if clip_ids.is_empty() {
            return Ok(());
        }
        let project = self.committed_project();
        let ops: Vec<ProjectOp> = clip_ids
            .iter()
            .filter(|id| unlocked_clip(&project, id).is_ok())
            .map(|id| ProjectOp::RemoveClip {
                clip_id: id.clone(),
            })
            .collect();
        if ops.is_empty() {
            return Err("Track is locked".to_string());
        }
        self.commit(format!("Delete {} Clip(s)", ops.len()), ops)?;
        Ok(())
    }

    pub fn move_clips(
        &self,
        moves: &[(EntityId, TimeUs)],
        preview_only: bool,
    ) -> Result<(), String> {
        if moves.is_empty() {
            return Ok(());
        }
        let project = self.committed_project();
        let mut ops = Vec::with_capacity(moves.len());
        for (clip_id, new_start_us) in moves {
            if let Ok((track, clip)) = unlocked_clip(&project, clip_id) {
                let mut moved = clip.clone();
                moved.timeline_start_us = *new_start_us;
                ops.push(ProjectOp::UpsertClip {
                    track_id: track.id.clone(),
                    clip: moved,
                });
            }
        }
        if ops.is_empty() {
            return Ok(());
        }
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Move Clip(s)", ops)?;
        }
        Ok(())
    }

    pub fn ripple_trim_clip(
        &self,
        clip_id: &EntityId,
        playhead_us: TimeUs,
        trim_in: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        if playhead_us <= clip.timeline_start_us || playhead_us >= clip.end_us() {
            return Err("Move playhead inside clip to ripple trim".to_string());
        }
        let (label, edge) = if trim_in {
            ("Ripple Trim In", ClipEdge::Start)
        } else {
            ("Ripple Trim Out", ClipEdge::End)
        };
        self.edit_timeline(label, true, false, |timeline| {
            timeline.ripple_trim(clip_id, edge, playhead_us);
        })
    }

    pub fn ripple_trim_at_playhead(
        &self,
        clip_ids: &[EntityId],
        playhead_us: TimeUs,
        is_start: bool,
        follows_links: bool,
    ) -> Result<Option<TimeUs>, String> {
        let (label, edge) = if is_start {
            ("Ripple Trim In", ClipEdge::Start)
        } else {
            ("Ripple Trim Out", ClipEdge::End)
        };
        self.edit_timeline(label, follows_links, false, |timeline| {
            if clip_ids.is_empty() {
                timeline.ripple_close_gap(playhead_us, is_start)
            } else {
                timeline.ripple_trim_many(clip_ids, edge, playhead_us)
            }
        })
    }

    pub fn toggle_track_audio_mute(&self, track_id: &EntityId) -> Result<(), String> {
        let project = self.committed_project();
        let track = project
            .tracks
            .iter()
            .find(|t| t.id == *track_id)
            .ok_or_else(|| "Track not found".to_string())?;
        let next_muted = !track.audio_muted;
        self.commit(
            "Toggle Track Audio Mute",
            vec![ProjectOp::SetTrackAudio {
                track_id: track.id.clone(),
                volume_db: track.volume_db,
                audio_muted: next_muted,
            }],
        )?;
        Ok(())
    }

    pub fn toggle_bgm_mute(&self) -> Result<(), String> {
        let project = self.committed_project();
        let mut sync = project.audio_sync.clone();
        sync.muted = !sync.muted;
        self.commit(
            "Toggle BGM Mute",
            vec![ProjectOp::SetAudioBeatTrack { audio_sync: sync }],
        )?;
        Ok(())
    }

    pub fn clear_markers_by_scope(&self, scope: &str) -> Result<usize, String> {
        let project = self.committed_project();
        let mut ops = Vec::new();
        if scope == "video" || scope == "all" {
            for t in project.tracks.iter().filter(|t| !t.locked) {
                for c in &t.clips {
                    for m in &c.markers {
                        ops.push(ProjectOp::RemoveClipMarker {
                            clip_id: c.id.clone(),
                            marker_id: m.id.clone(),
                        });
                    }
                }
            }
        }
        if scope == "audio" || scope == "all" {
            for m in &project.audio_sync.markers {
                ops.push(ProjectOp::RemoveBeatMarker {
                    marker_id: m.id.clone(),
                });
            }
        }
        let count = ops.len();
        if count > 0 {
            self.commit(format!("Clear {count} Marker(s)"), ops)?;
        }
        Ok(count)
    }

    pub fn clear_markers_filtered(
        &self,
        beat_kinds: &[BeatKind],
        clip_ids: &[EntityId],
    ) -> Result<usize, String> {
        let project = self.committed_project();
        let mut ops = Vec::new();
        if !clip_ids.is_empty() {
            for t in project.tracks.iter().filter(|t| !t.locked) {
                for c in &t.clips {
                    if !clip_ids.contains(&c.id) {
                        continue;
                    }
                    for m in &c.markers {
                        ops.push(ProjectOp::RemoveClipMarker {
                            clip_id: c.id.clone(),
                            marker_id: m.id.clone(),
                        });
                    }
                }
            }
        }
        if !beat_kinds.is_empty() {
            for m in &project.audio_sync.markers {
                if beat_kinds.contains(&m.kind) {
                    ops.push(ProjectOp::RemoveBeatMarker {
                        marker_id: m.id.clone(),
                    });
                }
            }
        }
        let count = ops.len();
        if count > 0 {
            self.commit(format!("Clear {count} Marker(s)"), ops)?;
        }
        Ok(count)
    }

    pub fn remove_nearest_marker(
        &self,
        clip_id: Option<&EntityId>,
        time_us: TimeUs,
    ) -> Result<bool, String> {
        let project = self.committed_project();
        if let Some(cid) = clip_id
            && let Ok((_, clip)) = unlocked_clip(&project, cid)
        {
            let local_t = time_us.saturating_sub(clip.timeline_start_us);
            if let Some(m) = clip
                .markers
                .iter()
                .min_by_key(|m| m.local_time_us.abs_diff(local_t))
                .filter(|m| m.local_time_us.abs_diff(local_t) <= 300_000)
            {
                self.commit(
                    "Remove Clip Marker",
                    vec![ProjectOp::RemoveClipMarker {
                        clip_id: cid.clone(),
                        marker_id: m.id.clone(),
                    }],
                )?;
                return Ok(true);
            }
        }
        if let Some(m) = project
            .audio_sync
            .markers
            .iter()
            .min_by_key(|m| m.time_us.abs_diff(time_us))
            .filter(|m| m.time_us.abs_diff(time_us) <= 300_000)
        {
            self.commit(
                "Remove Beat Marker",
                vec![ProjectOp::RemoveBeatMarker {
                    marker_id: m.id.clone(),
                }],
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn remove_unused_assets(&self) -> Result<usize, String> {
        let project = self.committed_project();
        let mut used = std::collections::HashSet::new();
        if let Some(bgm) = &project.audio_sync.bgm_asset_id {
            used.insert(bgm.clone());
        }
        for t in &project.tracks {
            for c in &t.clips {
                if let Some(aid) = &c.asset_id {
                    used.insert(aid.clone());
                }
            }
        }
        let ops: Vec<ProjectOp> = project
            .assets
            .keys()
            .filter(|id| !used.contains(*id))
            .map(|id| ProjectOp::RemoveAsset {
                asset_id: id.clone(),
            })
            .collect();
        let count = ops.len();
        if count > 0 {
            self.commit(format!("Remove {count} Unused Asset(s)"), ops)?;
            let _ = self.compact_project();
        }
        Ok(count)
    }

    pub fn compact_project(&self) -> Result<u64, String> {
        let mut session = self
            .state
            .session
            .lock()
            .map_err(|_| "Session lock poisoned".to_string())?;
        let Some(bundle) = session.bundle.as_mut() else {
            return Ok(0);
        };
        bundle.compact().map_err(|err| err.to_string())
    }

    pub fn step_frames(&self, delta_frames: i64) {
        let project = self.monitored_project();
        let fps = project.meta.fps;
        self.set_playback_state(PlaybackState::Stopped);
        let frame = fps.us_to_frame_index(self.current_time_us());
        let last_frame = fps.us_to_frame_index(project.playback_end_us());
        let next = frame.saturating_add_signed(delta_frames).min(last_frame);
        self.seek(
            fps.frames_to_us(next),
            self.state.current_playback_quality(),
        );
    }

    pub fn jump_edit_point(&self, forward: bool) {
        let project = self.project();
        let cur = self.current_time_us();
        let mut pts: Vec<TimeUs> = vec![0, project.playback_end_us()];
        if !project.audio_sync.uses_track_clips && project.audio_sync.bgm_asset_id.is_some() {
            pts.push(project.audio_sync.offset_us);
        }
        for t in &project.tracks {
            for c in &t.clips {
                pts.push(c.timeline_start_us);
                pts.push(c.timeline_start_us.saturating_add(c.duration_us));
                for kf in &c.velocity.keyframes {
                    pts.push(c.timeline_start_us.saturating_add(kf.local_time_us));
                }
                for m in &c.markers {
                    pts.push(c.timeline_start_us.saturating_add(m.local_time_us));
                }
            }
        }
        pts.sort_unstable();
        pts.dedup();
        let target = if forward {
            pts.into_iter().find(|&p| p > cur.saturating_add(2_000))
        } else {
            pts.into_iter()
                .rev()
                .find(|&p| p.saturating_add(2_000) < cur)
        };
        if let Some(t) = target {
            self.seek(t, self.state.current_playback_quality());
        }
    }

    pub fn move_clip(
        &self,
        clip_id: &EntityId,
        new_start_us: TimeUs,
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (track, existing) = unlocked_clip(&project, clip_id)?;
        let mut clip = existing.clone();
        clip.timeline_start_us = new_start_us;
        let ops = vec![ProjectOp::UpsertClip {
            track_id: track.id.clone(),
            clip,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Move Clip", ops)?;
        }
        Ok(())
    }

    pub fn toggle_clip_audio_mute(&self, clip_id: &EntityId) -> Result<(), String> {
        let project = self.committed_project();
        let target_id = crate::editing::audio_target_id(&project, clip_id);
        let (track, clip) = project
            .tracks
            .iter()
            .find_map(|t| t.clips.iter().find(|c| c.id == target_id).map(|c| (t, c)))
            .ok_or_else(|| "Clip not found".to_string())?;
        if track.locked {
            return Err("Track is locked".to_string());
        }
        self.commit(
            "Toggle Clip Audio Mute",
            vec![ProjectOp::SetClipAudio {
                clip_id: target_id,
                volume_db: clip.volume_db,
                audio_muted: !clip.audio_muted,
            }],
        )?;
        Ok(())
    }

    pub fn add_marker_at(
        &self,
        clip_id: Option<&EntityId>,
        timeline_us: TimeUs,
        label: String,
    ) -> Result<(), String> {
        let project = self.committed_project();
        if let Some(cid) = clip_id
            && let Some((track, clip)) = project
                .tracks
                .iter()
                .find_map(|t| t.clips.iter().find(|c| c.id == *cid).map(|c| (t, c)))
            && timeline_us >= clip.timeline_start_us
            && timeline_us <= clip.timeline_start_us.saturating_add(clip.duration_us)
        {
            if track.locked {
                return Err("Track is locked".to_string());
            }
            self.commit(
                "Add Clip Marker",
                vec![ProjectOp::UpsertClipMarker {
                    clip_id: cid.clone(),
                    marker: ClipMarker {
                        id: new_entity_id(),
                        local_time_us: timeline_us - clip.timeline_start_us,
                        label,
                        color: "#3B82F6".to_string(),
                    },
                }],
            )?;
            return Ok(());
        }

        self.commit(
            "Add Beat Marker",
            vec![ProjectOp::UpsertBeatMarker {
                marker: BeatMarker {
                    id: new_entity_id(),
                    time_us: timeline_us,
                    kind: BeatKind::Custom,
                    energy: 0.9,
                    source: BeatSource::Manual,
                },
            }],
        )?;
        Ok(())
    }

    pub fn clear_markers(&self, clip_id: Option<&EntityId>) -> Result<(), String> {
        let project = self.committed_project();
        if let Some(cid) = clip_id {
            let (track, existing) = unlocked_clip(&project, cid)?;
            let mut clip = existing.clone();
            clip.markers.clear();
            self.commit(
                "Clear Clip Markers",
                vec![ProjectOp::UpsertClip {
                    track_id: track.id.clone(),
                    clip,
                }],
            )?;
            return Ok(());
        }
        let mut sync = project.audio_sync.clone();
        sync.markers.clear();
        self.commit(
            "Clear Beat Markers",
            vec![ProjectOp::SetAudioBeatTrack { audio_sync: sync }],
        )?;
        Ok(())
    }

    pub fn apply_velocity_style(
        &self,
        clip_id: &EntityId,
        style: VelocityStyleTemplate,
    ) -> Result<(), String> {
        self.retime_clip_silent(
            format!("Apply {style:?}"),
            clip_id,
            |clip, asset_us, local_us| {
                apply_style(clip, asset_us, style, local_us);
            },
        )
    }

    pub fn apply_velocity_preset(
        &self,
        clip_id: &EntityId,
        preset: VelocityPreset,
    ) -> Result<(), String> {
        self.retime_clip_silent(preset.label(), clip_id, |clip, asset_us, local_us| {
            preset.apply(clip, asset_us, local_us);
        })
    }

    pub fn apply_fragmovie_recipe(
        &self,
        clip_id: &EntityId,
        recipe: FragmovieRecipe,
    ) -> Result<(), String> {
        self.retime_clip_silent(recipe.label(), clip_id, |clip, asset_us, local_us| {
            recipe.apply(clip, asset_us, local_us);
        })
    }

    pub fn insert_clip_impact_dip(
        &self,
        clip_id: &EntityId,
        local_us: TimeUs,
    ) -> Result<usize, String> {
        let mut hit_index = 0;
        self.edit_clip("Insert Impact Dip", clip_id, false, |clip| {
            hit_index = insert_impact_dip(clip, local_us);
        })?;
        Ok(hit_index)
    }

    pub fn sync_clip_velocity_to_markers(
        &self,
        clip_id: &EntityId,
        marker_locals: &[TimeUs],
        style: VelocityStyleTemplate,
    ) -> Result<usize, String> {
        let mut count = 0;
        self.retime_clip_silent("Sync Velocity to Markers", clip_id, |clip, asset_us, _| {
            count = sync_clip_to_markers(clip, asset_us, marker_locals, style);
        })?;
        Ok(count)
    }

    fn retime_clip_silent(
        &self,
        label: impl Into<String>,
        clip_id: &EntityId,
        retime: impl FnOnce(&mut Clip, TimeUs, Option<TimeUs>),
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let asset_us = clip
            .asset_id
            .as_ref()
            .and_then(|id| project.assets.get(id))
            .map_or(
                clip.source_in_us
                    .saturating_add(clip.duration_us.saturating_mul(2)),
                |asset| asset.duration_us,
            );
        let playhead_us = self
            .program_time_us()
            .checked_sub(clip.timeline_start_us)
            .filter(|local_us| *local_us <= clip.duration_us);
        self.edit_timeline(label, true, false, |timeline| {
            timeline.edit_retimed(clip_id, |clip| retime(clip, asset_us, playhead_us));
            timeline.clear_sfx_punch();
        })
    }

    pub fn deform_pin_locked(
        &self,
        clip_id: &EntityId,
        reference_keyframes: &[VelocityKeyframe],
        dragged_index: usize,
        requested_speed: f32,
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;

        let safe_speed = if requested_speed.is_finite() {
            requested_speed.clamp(0.08, 8.0)
        } else {
            1.0
        };
        let mut velocity = clip.velocity.clone();
        if deform_pin_locked_bracket(
            reference_keyframes,
            &mut velocity.keyframes,
            &clip.beat_pins,
            dragged_index,
            safe_speed,
            0.08,
            8.0,
        )
        .is_none()
            && let Some(kf) = velocity.keyframes.get_mut(dragged_index)
        {
            kf.speed = safe_speed;
        }
        let ops = vec![ProjectOp::SetClipVelocity {
            clip_id: clip_id.clone(),
            velocity,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Pin-Lock Curve Sculpt", ops)?;
        }
        Ok(())
    }

    pub fn update_clip_motion_blur(
        &self,
        clip_id: &EntityId,
        motion_blur: MotionBlurConfig,
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let _ = unlocked_clip(&project, clip_id)?;
        let ops = vec![ProjectOp::SetClipMotionBlur {
            clip_id: clip_id.clone(),
            motion_blur,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Update Motion Blur", ops)?;
        }
        Ok(())
    }

    pub fn toggle_clip_effect(
        &self,
        clip_id: &EntityId,
        effect_id: &EntityId,
        enabled: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut effects = clip.effects.clone();
        if let Some(node) = effects.iter_mut().find(|n| n.id == *effect_id) {
            node.enabled = enabled;
        }
        self.commit(
            "Toggle Effect",
            vec![ProjectOp::SetClipEffects {
                clip_id: clip_id.clone(),
                effects,
            }],
        )?;
        Ok(())
    }

    pub fn upsert_clip_depth_fx(
        &self,
        clip_id: &EntityId,
        depth_fx: DepthFxConfig,
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut effects = clip.effects.clone();
        if let Some(node) = effects
            .iter_mut()
            .find(|n| matches!(n.params, EffectParams::DepthSegmentationFx { .. }))
        {
            let fg = match &node.params {
                EffectParams::DepthSegmentationFx {
                    foreground_glow, ..
                } => foreground_glow.clone(),
                _ => ForegroundGlowConfig::default(),
            };
            node.enabled = depth_fx.enabled || fg.enabled;
            node.params = EffectParams::DepthSegmentationFx {
                depth: depth_fx,
                foreground_glow: fg,
            };
        } else {
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: depth_fx.enabled,
                params: EffectParams::DepthSegmentationFx {
                    depth: depth_fx,
                    foreground_glow: ForegroundGlowConfig::default(),
                },
                beat_binding: None,
            });
        }
        let ops = vec![ProjectOp::SetClipEffects {
            clip_id: clip_id.clone(),
            effects,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Update 3D Depth FX", ops)?;
        }
        Ok(())
    }

    pub fn toggle_pre_drop_muffle(&self, enabled: bool) -> Result<(), String> {
        let project = self.committed_project();
        let mut sync = project.audio_sync.clone();
        sync.filter_curves = if enabled {
            let mut sections = sync.sections.clone();
            if !sections
                .iter()
                .any(|section| section.kind == SongSectionKind::Drop)
            {
                sections = sync
                    .markers
                    .iter()
                    .filter(|marker| marker.kind == BeatKind::Drop)
                    .map(|marker| SongSection {
                        id: marker.id.clone(),
                        range_us: TimeRangeUs::new(
                            marker.time_us,
                            marker.time_us.saturating_add(1),
                        ),
                        kind: SongSectionKind::Drop,
                        energy: marker.energy,
                        bar_count: 0,
                    })
                    .collect();
            }
            let curves = build_pre_drop_muffle_curves(&sections, sync.bpm, 250.0);
            if curves.is_empty() {
                return Err("No drop was found. Add a Drop marker first".to_string());
            }
            curves
        } else {
            Vec::new()
        };
        self.commit(
            if enabled {
                "Enable 250Hz Pre-Drop Muffle"
            } else {
                "Disable Pre-Drop Muffle"
            },
            vec![ProjectOp::SetAudioBeatTrack { audio_sync: sync }],
        )?;
        Ok(())
    }

    pub fn scan_asset_highlights(
        &self,
        asset_id: &EntityId,
        profile: GameProfile,
    ) -> Result<Vec<HighlightCandidate>, String> {
        let (expected_project_id, path) = {
            let session = self.state.session.lock().map_err(|_| "session lock")?;
            let asset = session
                .project
                .assets
                .get(asset_id)
                .ok_or_else(|| "Asset not found".to_string())?;
            (
                session.project.meta.id.clone(),
                playable_asset_path(session.bundle.as_ref().map(|b| &b.paths), asset),
            )
        };

        let candidates = scan_vod_highlights_multimodal(&path, asset_id, &profile, None, 24)
            .map_err(|err| err.to_string())?;

        let current = self.committed_project();
        if current.meta.id != expected_project_id || !current.assets.contains_key(asset_id) {
            return Err("Project changed during highlight scan".to_string());
        }

        self.commit(
            format!("AI Kill Scan ({} highlights)", candidates.len()),
            vec![
                ProjectOp::SetAssetGameProfile {
                    asset_id: asset_id.clone(),
                    game_profile: Some(profile.clone()),
                },
                ProjectOp::SetAssetHighlights {
                    asset_id: asset_id.clone(),
                    highlights: candidates.clone(),
                },
            ],
        )?;
        self.state.events.emit(EngineEvent::HighlightsScanned {
            asset_id: asset_id.clone(),
            count: candidates.len(),
        });
        Ok(candidates)
    }

    pub fn analyze_bgm_structure(&self, asset_id: &EntityId) -> Result<AudioBeatTrack, String> {
        self.analyze_bgm(asset_id, self.committed_project().audio_sync.sync.detection)
    }

    pub fn set_asset_role(&self, asset_id: &EntityId, role: ClipRole) -> Result<(), String> {
        if let Ok(mut cache) = self.state.twixtor_scan_cache.lock() {
            for ((cached_id, _), entry) in cache.iter_mut() {
                if cached_id == asset_id {
                    entry.role = role;
                }
            }
        }
        self.commit(
            "Set Clip Role",
            vec![ProjectOp::SetAssetRole {
                asset_id: asset_id.clone(),
                clip_role: role,
            }],
        )?;
        Ok(())
    }

    pub fn vod_scan_count(&self) -> u64 {
        self.state.vod_scan_count.load(Ordering::Acquire)
    }

    pub fn set_output_aspect(&self, aspect: OutputAspect) -> Result<Arc<ProjectSchema>, String> {
        self.commit(
            "Set Output Aspect",
            vec![ProjectOp::SetOutputAspect { aspect }],
        )
    }

    pub fn set_project_locale(&self, locale: UiLocale) -> Result<Arc<ProjectSchema>, String> {
        self.commit(
            "Set Project Locale",
            vec![ProjectOp::SetProjectLocale { locale }],
        )
    }

    fn prepare_auto_twixtor(
        &self,
        spec: &AiRoughCutSpec,
        allow_scan: bool,
    ) -> (Vec<ProjectOp>, ChoreographyPlan) {
        let mut working = (*self.committed_project()).clone();
        if let Some(bgm_id) = working.audio_sync.bgm_asset_id.clone()
            && let Ok(mut bgm_cache) = self.state.twixtor_bgm_cache.lock()
        {
            if working.audio_sync.trim_start_us == 0
                && working.audio_sync.trim_end_us.is_none()
                && !working.audio_sync.markers.is_empty()
            {
                bgm_cache.insert(bgm_id, working.audio_sync.clone());
            } else if let Some(full_bgm) = bgm_cache.get(&bgm_id) {
                let volume_db = working.audio_sync.volume_db;
                let muted = working.audio_sync.muted;
                let sync = working.audio_sync.sync.clone();
                let sfx_punch_gain = working.audio_sync.sfx_punch_gain;
                let current_bpm = working.audio_sync.bpm;
                let current_offset = working.audio_sync.offset_us;
                let current_trim_start = working.audio_sync.trim_start_us;
                let uses_track_clips = working.audio_sync.uses_track_clips;
                let manual_markers: Vec<BeatMarker> = working
                    .audio_sync
                    .markers
                    .iter()
                    .filter(|m| m.source == BeatSource::Manual)
                    .map(|m| {
                        let mut shifted = m.clone();
                        shifted.time_us = shifted
                            .time_us
                            .saturating_sub(current_offset)
                            .saturating_add(current_trim_start);
                        shifted
                    })
                    .collect();
                working.audio_sync = full_bgm.clone();
                working.audio_sync.volume_db = volume_db;
                working.audio_sync.muted = muted;
                working.audio_sync.sync = sync;
                working.audio_sync.sfx_punch_gain = sfx_punch_gain;
                working.audio_sync.uses_track_clips = uses_track_clips;
                if current_bpm.is_finite() && current_bpm > 0.0 {
                    working.audio_sync.bpm = current_bpm;
                }
                if !manual_markers.is_empty() {
                    working
                        .audio_sync
                        .markers
                        .retain(|m| m.source != BeatSource::Manual);
                    working.audio_sync.markers.extend(manual_markers);
                    working.audio_sync.markers.sort_by_key(|m| m.time_us);
                }
            }
        }

        let bundle_paths = self
            .state
            .session
            .lock()
            .ok()
            .and_then(|s| s.bundle.as_ref().map(|b| b.paths.clone()));
        let video_ids: Vec<EntityId> = if spec.video_asset_ids.is_empty() {
            working
                .assets
                .values()
                .filter(|a| a.kind == MediaKind::Video)
                .map(|a| a.id.clone())
                .collect()
        } else {
            spec.video_asset_ids.clone()
        };

        let mut scan_ops: Vec<ProjectOp> = Vec::new();
        for asset_id in &video_ids {
            let Some(asset) = working.assets.get(asset_id).cloned() else {
                continue;
            };
            let profile = asset
                .game_profile
                .clone()
                .or_else(|| spec.game_profile.clone())
                .unwrap_or(GameProfile::Valorant);
            let cache_key = (asset_id.clone(), profile_cache_key(&profile));
            let cached = self
                .state
                .twixtor_scan_cache
                .lock()
                .ok()
                .and_then(|c| c.get(&cache_key).cloned())
                .filter(|entry| {
                    entry.content_hash == asset.content_hash_xxh3
                        && entry.file_size_bytes == asset.file_size_bytes
                });
            if let Some(hit) = cached {
                if let Some(entry) = working.assets.get_mut(asset_id) {
                    if entry.clip_role == ClipRole::Auto {
                        entry.clip_role = hit.role;
                    }
                    entry.highlights = hit.highlights;
                    entry.footage_segments = hit.footage_segments;
                    entry.scene_cuts_us = hit.scene_cuts_us;
                }
                continue;
            }
            if !asset.highlights.is_empty() || !asset.footage_segments.is_empty() {
                if let Ok(mut cache) = self.state.twixtor_scan_cache.lock() {
                    cache.insert(
                        cache_key,
                        crate::state::CachedAssetScan {
                            role: asset.clip_role,
                            highlights: asset.highlights.clone(),
                            footage_segments: asset.footage_segments.clone(),
                            scene_cuts_us: asset.scene_cuts_us.clone(),
                            content_hash: asset.content_hash_xxh3.clone(),
                            file_size_bytes: asset.file_size_bytes,
                        },
                    );
                }
                continue;
            }
            if !allow_scan {
                continue;
            }
            let path = playable_asset_path(bundle_paths.as_ref(), &asset);
            if !path.is_file() {
                continue;
            }
            self.state.vod_scan_count.fetch_add(1, Ordering::AcqRel);
            if let Ok(report) =
                classify_and_scan_asset(&path, asset_id, &profile, asset.clip_role, None, 16)
                && let Some(entry) = working.assets.get_mut(asset_id)
            {
                let effective_role = if entry.clip_role == ClipRole::Auto {
                    entry.clip_role = report.role;
                    scan_ops.push(ProjectOp::SetAssetRole {
                        asset_id: asset_id.clone(),
                        clip_role: report.role,
                    });
                    report.role
                } else {
                    entry.clip_role
                };
                entry.highlights = report.highlights.clone();
                entry.footage_segments = report.footage_segments.clone();
                entry.scene_cuts_us = report.scene_cuts_us.clone();
                if let Ok(mut cache) = self.state.twixtor_scan_cache.lock() {
                    cache.insert(
                        cache_key,
                        crate::state::CachedAssetScan {
                            role: effective_role,
                            highlights: report.highlights.clone(),
                            footage_segments: report.footage_segments.clone(),
                            scene_cuts_us: report.scene_cuts_us.clone(),
                            content_hash: asset.content_hash_xxh3.clone(),
                            file_size_bytes: asset.file_size_bytes,
                        },
                    );
                }
                scan_ops.push(ProjectOp::SetAssetHighlights {
                    asset_id: asset_id.clone(),
                    highlights: report.highlights,
                });
                scan_ops.push(ProjectOp::SetAssetFootageSegments {
                    asset_id: asset_id.clone(),
                    footage_segments: report.footage_segments,
                });
                scan_ops.push(ProjectOp::SetAssetSceneCuts {
                    asset_id: asset_id.clone(),
                    scene_cuts_us: report.scene_cuts_us,
                });
            }
        }

        let plan = assemble_auto_twixtor_choreography(&working, spec);
        (scan_ops, plan)
    }

    pub fn has_uncached_auto_twixtor_scans(&self, spec: &AiRoughCutSpec) -> bool {
        let project = self.committed_project();
        let bundle_paths = self
            .state
            .session
            .lock()
            .ok()
            .and_then(|s| s.bundle.as_ref().map(|b| b.paths.clone()));
        let cache = self.state.twixtor_scan_cache.lock().ok();
        let filter_empty = spec.video_asset_ids.is_empty();
        project
            .assets
            .values()
            .filter(|a| {
                a.kind == MediaKind::Video
                    && (filter_empty || spec.video_asset_ids.iter().any(|id| id == &a.id))
            })
            .any(|asset| {
                if !asset.highlights.is_empty() || !asset.footage_segments.is_empty() {
                    return false;
                }
                let profile = asset
                    .game_profile
                    .clone()
                    .or_else(|| spec.game_profile.clone())
                    .unwrap_or(GameProfile::Valorant);
                let key = (asset.id.clone(), profile_cache_key(&profile));
                let is_cached = cache
                    .as_ref()
                    .and_then(|c| c.get(&key))
                    .is_some_and(|entry| {
                        entry.content_hash == asset.content_hash_xxh3
                            && entry.file_size_bytes == asset.file_size_bytes
                    });
                if is_cached {
                    return false;
                }
                playable_asset_path(bundle_paths.as_ref(), asset).is_file()
            })
    }

    pub fn preview_auto_twixtor_choreography(
        &self,
        spec: AiRoughCutSpec,
    ) -> Result<ChoreographyPlan, String> {
        let (_, plan) = self.prepare_auto_twixtor(&spec, false);
        self.set_preview(plan.rough_cut.operations.clone());
        Ok(plan)
    }

    pub fn run_auto_twixtor_choreography(
        &self,
        spec: AiRoughCutSpec,
    ) -> Result<ChoreographyPlan, String> {
        let expected_project_id = self.committed_project().meta.id.clone();
        let (scan_ops, plan) = self.prepare_auto_twixtor(&spec, true);
        if self.committed_project().meta.id != expected_project_id {
            return Err("Project changed during Auto-Twixtor assembly".to_string());
        }
        let mut all_ops = scan_ops;
        all_ops.extend(plan.rough_cut.operations.clone());
        self.commit(plan.rough_cut.summary.clone(), all_ops)?;
        Ok(plan)
    }

    pub fn run_ai_rough_cut(&self, spec: AiRoughCutSpec) -> Result<usize, String> {
        let project = self.committed_project();
        let expected_project_id = project.meta.id.clone();
        let assembled = assemble_ai_rough_cut(&project, &spec);
        if self.committed_project().meta.id != expected_project_id {
            return Err("Project changed during rough cut assembly".to_string());
        }
        let clip_count = assembled.clip_count;
        let variant_slots = assembled.variant_rings.len();
        self.commit(assembled.summary.clone(), assembled.operations)?;
        if let Ok(mut rings) = self.state.variant_rings.lock() {
            rings.clear();
            for ring in assembled.variant_rings {
                rings.insert(ring.clip_id.clone(), ring);
            }
        }
        self.state.events.emit(EngineEvent::RoughCutAssembled {
            clip_count,
            variant_slots,
        });
        Ok(clip_count)
    }

    pub fn clip_variant_ring(&self, clip_id: &EntityId) -> Option<SlotVariantRing> {
        self.state
            .variant_rings
            .lock()
            .ok()
            .and_then(|rings| rings.get(clip_id).cloned())
    }

    pub fn swap_clip_variant(
        &self,
        clip_id: &EntityId,
        variant_index: usize,
    ) -> Result<(), String> {
        let mut ring = self
            .clip_variant_ring(clip_id)
            .ok_or_else(|| "No runner-up variants for this clip".to_string())?;
        let candidate_id = ring
            .candidate_ids
            .get(variant_index)
            .cloned()
            .ok_or_else(|| "Variant slot out of range".to_string())?;

        let project = self.committed_project();
        let candidate = project
            .assets
            .values()
            .flat_map(|a| a.highlights.iter())
            .find(|h| h.id == candidate_id)
            .cloned()
            .ok_or_else(|| "Candidate highlight not found".to_string())?;

        let (track, existing) = unlocked_clip(&project, clip_id)?;
        let track_id = track.id.clone();
        let mut clip = existing.clone();

        let impact_local = clip
            .beat_pins
            .first()
            .map(|p| p.local_time_us)
            .unwrap_or(clip.duration_us / 2);
        let style = clip
            .beat_pins
            .first()
            .map(|p| p.style)
            .unwrap_or(VelocityStyleTemplate::PreKillSlowDip);
        let asset_dur = project
            .assets
            .get(&candidate.asset_id)
            .map(|a| a.duration_us)
            .unwrap_or(candidate.window_us.end_us);

        let solved = solve_beat_pinned_velocity(
            clip.duration_us,
            asset_dur,
            &[BeatPinTarget {
                beat_marker_id: clip
                    .beat_pins
                    .first()
                    .and_then(|p| p.beat_marker_id.clone()),
                local_time_us: impact_local,
                source_time_us: candidate.shot_impact_us,
                role: AnchorRole::KillImpact,
                label: format!("{:?}", candidate.weapon),
            }],
            style,
            clip.velocity.engine,
            0.12,
            6.5,
        );

        let prev_asset_id = clip.asset_id.clone();
        clip.asset_id = Some(candidate.asset_id.clone());
        clip.name = format!(
            "Slot {} · {:?} [V{}]",
            ring.slot_index + 1,
            candidate.weapon,
            variant_index + 1
        );
        clip.source_in_us = solved.source_in_us;
        clip.velocity = solved.velocity;
        clip.anchors = solved.anchors;
        clip.beat_pins = solved.pins;

        let linked_audio_id = format!("{clip_id}-audio");
        let mut ops = vec![ProjectOp::UpsertClip {
            track_id,
            clip: clip.clone(),
        }];
        if let Some((audio_track_id, mut linked_audio)) = project
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio && !t.locked)
            .find_map(|t| {
                t.clips
                    .iter()
                    .find(|c| c.id == linked_audio_id && c.asset_id == prev_asset_id)
                    .map(|c| (t.id.clone(), c.clone()))
            })
        {
            linked_audio.asset_id = clip.asset_id.clone();
            linked_audio.source_in_us = clip.source_in_us;
            linked_audio.velocity = clip.velocity.clone();
            ops.push(ProjectOp::UpsertClip {
                track_id: audio_track_id,
                clip: linked_audio,
            });
        }

        self.commit(format!("Swap Kill Variant #{}", variant_index + 1), ops)?;
        ring.active_variant = variant_index;
        if let Ok(mut rings) = self.state.variant_rings.lock() {
            rings.insert(clip_id.clone(), ring);
        }
        Ok(())
    }

    pub fn compile_director_prompt(
        &self,
        prompt: &str,
        selected_clip_ids: &[EntityId],
    ) -> CopilotProposal {
        let project = self.committed_project();
        let cfg = self
            .state
            .director_config
            .lock()
            .map(|c| c.clone())
            .unwrap_or_else(|_| DirectorBackendConfig::default());
        compile_director_prompt_with_optional_llm(prompt, &project, selected_clip_ids, Some(&cfg))
    }

    pub fn preview_director_proposal(&self, proposal: &CopilotProposal) {
        self.set_preview(proposal.operations.clone());
    }

    pub fn commit_director_proposal(&self, proposal: &CopilotProposal) -> Result<(), String> {
        self.commit(
            format!("AI Director: {}", proposal.summary),
            proposal.operations.clone(),
        )?;
        self.state.events.emit(EngineEvent::Toast {
            title: "AI Director Applied".to_string(),
            detail: proposal.summary.clone(),
            is_error: false,
        });
        Ok(())
    }

    pub fn model_catalog_status(&self) -> Vec<ModelStatus> {
        let mut list = inspect_catalog_status(&self.state.dirs.models_dir());
        for item in &mut list {
            if item.installed {
                continue;
            }
            for dir in &self.state.dirs.resource_dirs {
                for rel in [
                    format!("models/{}", item.entry.file_name),
                    item.entry.file_name.to_string(),
                ] {
                    let cand = dir.join(rel);
                    if cand.is_file() {
                        item.path = cand;
                        item.installed = true;
                        break;
                    }
                }
                if item.installed {
                    break;
                }
            }
        }
        list
    }

    pub fn available_encoders(&self) -> Vec<ProbedEncoder> {
        let mut out = Vec::new();
        for codec in [
            ExportCodec::H264,
            ExportCodec::Hevc,
            ExportCodec::ProRes,
            ExportCodec::Av1,
        ] {
            if let Ok(best) = self.state.encoder_registry.best_for(codec) {
                out.push(best.clone());
            }
        }
        out
    }

    pub fn start_export_async(&self, request: ExportRequest) {
        let state = Arc::clone(&self.state);
        let fallback_events = Arc::clone(&self.state.events);
        if let Err(err) = std::thread::Builder::new()
            .name("vel-gpui-export".to_string())
            .spawn(move || {
                let _ = run_export(&state, request, &|_| {});
            })
        {
            fallback_events.emit(EngineEvent::ExportProgress(
                vel_schema::ExportProgressEvent::Failed {
                    message: format!("Failed to start export worker: {err}"),
                },
            ));
        }
    }

    pub fn cancel_export(&self) {
        self.state.export_cancel.store(true, Ordering::Release);
    }

    pub fn export_fcpxml(&self, path: &Path) -> Result<(), String> {
        let (project, paths) = {
            let session = self.state.session.lock().map_err(|_| "session lock")?;
            let paths = session.bundle.as_ref().map(|b| b.paths.clone());
            (Arc::clone(&session.project), paths)
        };
        export_project_fcpxml(&project, paths.as_ref(), path)
            .map(drop)
            .map_err(|err| err.to_string())
    }

    pub fn export_video_blocking(&self, request: ExportRequest) -> Result<(), String> {
        run_export(&self.state, request, &|_| {}).map_err(|e| e.message)
    }

    pub fn load_preferences(&self) -> AppPreferences {
        load_preferences(&self.state.dirs)
    }

    pub fn save_preferences(&self, prefs: AppPreferences) -> Result<AppPreferences, String> {
        let saved = save_preferences(&self.state.dirs, prefs)?;
        let device_changed = self.state.apply_audio_preferences(
            saved.audio_output_device_id.clone(),
            saved.audio_device_change_policy,
            saved.audio_notify_on_device_change,
        );
        if device_changed {
            self.state.request_audio_reconnect();
        }
        Ok(saved)
    }

    pub fn load_layout(&self) -> std::collections::BTreeMap<String, f32> {
        preferences::load_layout(&self.state.dirs)
    }

    pub fn save_layout(
        &self,
        layout: &std::collections::BTreeMap<String, f32>,
    ) -> Result<(), String> {
        preferences::save_layout(&self.state.dirs, layout)
    }

    pub fn remove_recent_project(&self, bundle_path: &str) -> Result<AppPreferences, String> {
        remove_recent_project(&self.state.dirs, bundle_path)
    }

    pub fn update_project_settings(
        &self,
        patch: ProjectSettingsPatch,
    ) -> Result<Arc<ProjectSchema>, String> {
        let project = self.committed_project();
        let name = match patch.name.trim() {
            "" => project.meta.name.clone(),
            name => name.to_string(),
        };
        let mut operations = vec![ProjectOp::SetProjectMeta {
            name,
            width: patch.width.clamp(320, 7680) & !1,
            height: patch.height.clamp(240, 4320) & !1,
            fps: patch.fps,
        }];
        if (40.0..=260.0).contains(&patch.bgm_bpm) && patch.bgm_bpm != project.audio_sync.bpm {
            let mut audio_sync = project.audio_sync.clone();
            audio_sync.bpm = patch.bgm_bpm;
            operations.push(ProjectOp::SetAudioBeatTrack { audio_sync });
        }
        self.commit("Project Settings", operations)
    }

    pub fn list_audio_output_devices(&self) -> Vec<AudioOutputDeviceInfo> {
        list_output_devices()
    }

    pub fn get_audio_output_status(&self) -> AudioOutputStatus {
        self.state.get_audio_output_status()
    }

    pub fn set_audio_output_device(
        &self,
        device_id: Option<String>,
    ) -> Result<AudioOutputStatus, String> {
        let mut prefs = self.load_preferences();
        prefs.audio_output_device_id = device_id;
        let _ = self.save_preferences(prefs)?;
        let epoch = self.state.request_audio_reconnect();
        self.state
            .wait_audio_reconnect(epoch, std::time::Duration::from_millis(600));
        Ok(self.state.get_audio_output_status())
    }

    pub fn set_audio_device_change_policy(
        &self,
        policy: AudioDeviceChangePolicy,
        notify: bool,
    ) -> Result<AudioOutputStatus, String> {
        let mut prefs = self.load_preferences();
        prefs.audio_device_change_policy = policy;
        prefs.audio_notify_on_device_change = notify;
        let _ = self.save_preferences(prefs)?;
        Ok(self.state.get_audio_output_status())
    }

    pub fn reconnect_audio_output(&self) -> AudioOutputStatus {
        let epoch = self.state.request_audio_reconnect();
        self.state
            .wait_audio_reconnect(epoch, std::time::Duration::from_millis(600));
        self.state.get_audio_output_status()
    }

    pub fn list_backups(&self) -> Vec<BackupSnapshotInfo> {
        self.state
            .session
            .lock()
            .ok()
            .and_then(|s| s.bundle.as_ref()?.list_backups().ok())
            .unwrap_or_default()
    }

    pub fn create_backup_now(&self) -> Result<BackupSnapshotInfo, String> {
        let mut session = self.state.session.lock().map_err(|_| "session lock")?;
        let autosave = self.state.dirs.default_autosave_bundle_path();
        session.ensure_autosave_bundle(&autosave);
        let proj = Arc::clone(&session.project);
        let bundle = session
            .bundle
            .as_mut()
            .ok_or_else(|| "No active bundle".to_string())?;
        bundle.project = proj;
        bundle
            .create_backup_now(now_unix_secs(), 20)
            .map_err(|err| err.to_string())
    }

    pub fn restore_backup(&self, filename: &str) -> Result<Arc<ProjectSchema>, String> {
        let (project, load_job) = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            let bundle = session
                .bundle
                .as_mut()
                .ok_or_else(|| "No active bundle".to_string())?;
            bundle
                .restore_backup(filename, now_unix_secs())
                .map_err(|err| err.to_string())?;
            session.project = Arc::clone(&bundle.project);
            session.undo_stack.clear();
            session.redo_stack.clear();
            session.clear_preview();
            let job = session.begin_media_reload();
            (Arc::clone(&session.project), job)
        };
        self.clear_project_caches();
        self.state
            .update_seq_dims(project.meta.width, project.meta.height);
        let max_end_us = project.playback_end_us();
        if self.current_time_us() > max_end_us {
            self.state.record_seek(max_end_us, PlaybackQuality::Full);
        }
        spawn_media_load(Arc::clone(&self.state), load_job);
        self.state.refresh_after_edit();
        self.state.events.emit(EngineEvent::ProjectChanged);
        Ok(project)
    }

    fn clear_project_caches(&self) {
        self.set_playback_state(PlaybackState::Stopped);
        if let Ok(mut monitor) = self.state.source_monitor.lock() {
            *monitor = None;
        }
        if let Ok(mut range) = self.state.loop_range.lock() {
            *range = None;
        }
        self.state.skim_active.store(false, Ordering::Release);
        self.state.clear_asset_skim();
        if let Ok(mut rings) = self.state.variant_rings.lock() {
            rings.clear();
        }
        if let Ok(mut cache) = self.state.twixtor_scan_cache.lock() {
            cache.clear();
        }
        if let Ok(mut cache) = self.state.twixtor_bgm_cache.lock() {
            cache.clear();
        }
        self.state.rife_preview.forget_results();
        self.state.thumbnails.clear();
    }

    pub fn relink_offline_directory(&self, dir: &Path) -> Result<usize, String> {
        let (expected_project_id, offline_targets) = {
            let session = self.state.session.lock().map_err(|_| "session lock")?;
            if session.bundle.is_none() {
                return Err("No active bundle".to_string());
            }
            let targets: Vec<(EntityId, u64, String)> = session
                .project
                .assets
                .values()
                .filter(|asset| asset.is_offline)
                .map(|asset| {
                    (
                        asset.id.clone(),
                        asset.file_size_bytes,
                        asset.content_hash_xxh3.clone(),
                    )
                })
                .collect();
            (session.project.meta.id.clone(), targets)
        };
        if offline_targets.is_empty() {
            return Ok(0);
        }
        let matches = vel_project::find_relink_matches_in_dir(&offline_targets, dir);
        if matches.is_empty() {
            return Ok(0);
        }
        let (relinked, load_job) = {
            let mut session = self.state.session.lock().map_err(|_| "session lock")?;
            if session.project.meta.id != expected_project_id {
                return Err("Project changed during media relink".to_string());
            }
            let proj = Arc::clone(&session.project);
            let bundle = session
                .bundle
                .as_mut()
                .ok_or_else(|| "No active bundle".to_string())?;
            bundle.project = proj;
            let ids = bundle
                .apply_relink_matches(&matches)
                .map_err(|err| err.to_string())?;
            session.project = Arc::clone(&bundle.project);
            let job = session.begin_media_reload();
            (ids.len(), job)
        };
        if relinked > 0 {
            spawn_media_load(Arc::clone(&self.state), load_job);
            self.state.refresh_after_edit();
            self.state.events.emit(EngineEvent::ProjectChanged);
        }
        Ok(relinked)
    }

    pub fn set_project_lut(&self, mut lut: LutConfig) -> Result<(), String> {
        lut.intensity = if lut.intensity.is_finite() {
            lut.intensity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let _ = self.commit(
            "Update 3D Color LUT",
            vec![ProjectOp::SetProjectLut { lut }],
        )?;
        Ok(())
    }

    pub fn trim_clip(
        &self,
        clip_id: &EntityId,
        new_start_us: TimeUs,
        new_duration_us: TimeUs,
        new_source_in_us: TimeUs,
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (track, existing) = unlocked_clip(&project, clip_id)?;
        let mut clip = existing.clone();
        clip.timeline_start_us = new_start_us;
        clip.duration_us = new_duration_us.max(50_000);
        clip.source_in_us = new_source_in_us;
        let ops = vec![ProjectOp::UpsertClip {
            track_id: track.id.clone(),
            clip,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Trim Clip", ops)?;
        }
        Ok(())
    }

    pub fn add_track(&self, kind: TrackKind) -> Result<EntityId, String> {
        self.add_track_numbered(kind, None)
    }

    pub fn add_track_numbered(
        &self,
        kind: TrackKind,
        number: Option<u32>,
    ) -> Result<EntityId, String> {
        let project = self.committed_project();
        let used = project.used_track_numbers(kind);
        let chosen = match number {
            Some(0) => return Err("Track number must be 1 or greater".to_string()),
            Some(n) if used.contains(&n) => {
                let prefix = match kind {
                    TrackKind::Video => "Video",
                    TrackKind::Audio => "Audio",
                    TrackKind::FxAdjustment => "FX",
                };
                return Err(format!("{prefix} {n} already exists"));
            }
            Some(n) => n,
            None => project.next_available_track_number(kind),
        };
        let name = track_name_for_number(kind, chosen);
        let track = Track::new(name, kind);
        let id = track.id.clone();
        let insert_idx = project.track_insert_index(kind, chosen) as u32;
        self.commit(
            "Add Layer Track",
            vec![ProjectOp::InsertTrack {
                index: insert_idx,
                track,
            }],
        )?;
        Ok(id)
    }

    pub fn set_clip_composite(
        &self,
        clip_id: &EntityId,
        opacity: f32,
        blend_mode: LayerBlendMode,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let _ = unlocked_clip(&project, clip_id)?;
        let safe_opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let _ = self.commit(
            "Update Clip Composite",
            vec![ProjectOp::SetClipComposite {
                clip_id: clip_id.clone(),
                opacity: safe_opacity,
                blend_mode,
            }],
        )?;
        Ok(())
    }

    pub fn set_clip_volume_db(&self, clip_id: &EntityId, volume_db: f32) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let audio_muted = clip.audio_muted;
        let safe_db = if volume_db.is_finite() {
            volume_db.clamp(-60.0, 12.0)
        } else {
            0.0
        };
        let _ = self.commit(
            "Update Clip Volume",
            vec![ProjectOp::SetClipAudio {
                clip_id: clip_id.clone(),
                volume_db: safe_db,
                audio_muted,
            }],
        )?;
        Ok(())
    }

    pub fn add_clip_effect(
        &self,
        clip_id: &EntityId,
        params: EffectParams,
        beat_kind: Option<BeatKind>,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut effects = clip.effects.clone();
        effects.push(EffectNode {
            id: new_entity_id(),
            enabled: true,
            params,
            beat_binding: beat_kind.map(|marker_kind| vel_schema::BeatBinding {
                target_param: "intensity".to_string(),
                marker_kind,
                gain: 0.9,
                decay_ms: 210,
            }),
        });
        let _ = self.commit(
            "Add Impact Effect",
            vec![ProjectOp::SetClipEffects {
                clip_id: clip_id.clone(),
                effects,
            }],
        )?;
        Ok(())
    }

    pub fn remove_clip_effect(
        &self,
        clip_id: &EntityId,
        effect_id: &EntityId,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut effects = clip.effects.clone();
        effects.retain(|e| e.id != *effect_id);
        let _ = self.commit(
            "Remove Impact Effect",
            vec![ProjectOp::SetClipEffects {
                clip_id: clip_id.clone(),
                effects,
            }],
        )?;
        Ok(())
    }

    pub fn upsert_clip_foreground_glow(
        &self,
        clip_id: &EntityId,
        fg: ForegroundGlowConfig,
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut effects = clip.effects.clone();
        if let Some(node) = effects
            .iter_mut()
            .find(|n| matches!(n.params, EffectParams::DepthSegmentationFx { .. }))
        {
            let depth = match &node.params {
                EffectParams::DepthSegmentationFx { depth, .. } => depth.clone(),
                _ => DepthFxConfig::default(),
            };
            node.enabled = depth.enabled || fg.enabled;
            node.params = EffectParams::DepthSegmentationFx {
                depth,
                foreground_glow: fg,
            };
        } else {
            effects.push(EffectNode {
                id: new_entity_id(),
                enabled: fg.enabled,
                params: EffectParams::DepthSegmentationFx {
                    depth: DepthFxConfig::default(),
                    foreground_glow: fg,
                },
                beat_binding: None,
            });
        }
        let ops = vec![ProjectOp::SetClipEffects {
            clip_id: clip_id.clone(),
            effects,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Update Weapon Rim Glow", ops)?;
        }
        Ok(())
    }

    pub fn set_clip_velocity_engine(
        &self,
        clip_id: &EntityId,
        engine: VelocityEngine,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut velocity = clip.velocity.clone();
        velocity.engine = engine;
        let _ = self.commit(
            format!("Set Engine {:?}", engine),
            vec![ProjectOp::SetClipVelocity {
                clip_id: clip_id.clone(),
                velocity,
            }],
        )?;
        Ok(())
    }

    pub fn add_velocity_keyframe(
        &self,
        clip_id: &EntityId,
        local_time_us: TimeUs,
        speed: f32,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut velocity = clip.velocity.clone();
        velocity.enabled = true;
        let clamped_t = local_time_us.min(clip.duration_us);
        if velocity
            .keyframes
            .iter()
            .any(|k| k.local_time_us.abs_diff(clamped_t) < 25_000)
        {
            return Ok(());
        }
        let safe_speed = if speed.is_finite() {
            speed.clamp(0.08, 8.0)
        } else {
            1.0
        };
        velocity
            .keyframes
            .push(VelocityKeyframe::linear(clamped_t, safe_speed));
        velocity.keyframes.sort_by_key(|k| k.local_time_us);
        let _ = self.commit(
            "Add Velocity Keyframe",
            vec![ProjectOp::SetClipVelocity {
                clip_id: clip_id.clone(),
                velocity,
            }],
        )?;
        Ok(())
    }

    pub fn remove_velocity_keyframe(&self, clip_id: &EntityId, index: usize) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut velocity = clip.velocity.clone();
        if velocity.keyframes.len() <= 2 || index == 0 || index + 1 >= velocity.keyframes.len() {
            return Err("Endpoint keyframes cannot be deleted".to_string());
        }
        velocity.keyframes.remove(index);
        let _ = self.commit(
            "Delete Velocity Keyframe",
            vec![ProjectOp::SetClipVelocity {
                clip_id: clip_id.clone(),
                velocity,
            }],
        )?;
        Ok(())
    }

    pub fn update_velocity_handles(
        &self,
        clip_id: &EntityId,
        index: usize,
        handle_in: [f32; 2],
        handle_out: [f32; 2],
        preview_only: bool,
    ) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut velocity = clip.velocity.clone();
        let Some(kf) = velocity.keyframes.get_mut(index) else {
            return Err("Keyframe out of bounds".to_string());
        };
        let sanitize_x = |v: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.3
            }
        };
        let sanitize_y = |v: f32| {
            if v.is_finite() {
                v.clamp(-6.0, 6.0)
            } else {
                0.0
            }
        };
        kf.handle_in = [sanitize_x(handle_in[0]), sanitize_y(handle_in[1])];
        kf.handle_out = [sanitize_x(handle_out[0]), sanitize_y(handle_out[1])];
        let ops = vec![ProjectOp::SetClipVelocity {
            clip_id: clip_id.clone(),
            velocity,
        }];
        if preview_only {
            self.set_preview(ops);
        } else {
            self.commit("Sculpt Bezier Handle", ops)?;
        }
        Ok(())
    }

    pub fn apply_easy_ease_all(&self, clip_id: &EntityId, influence: f32) -> Result<(), String> {
        let project = self.committed_project();
        let (_, clip) = unlocked_clip(&project, clip_id)?;
        let mut velocity = clip.velocity.clone();
        let inf = if influence.is_finite() {
            influence.clamp(0.0, 0.95)
        } else {
            0.35
        };
        for kf in &mut velocity.keyframes {
            kf.handle_in = [1.0 - inf, 0.0];
            kf.handle_out = [inf, 0.0];
        }
        let _ = self.commit(
            format!("Apply Easy Ease ({:.0}%)", inf * 100.0),
            vec![ProjectOp::SetClipVelocity {
                clip_id: clip_id.clone(),
                velocity,
            }],
        )?;
        Ok(())
    }

    pub fn get_director_backend_config(&self) -> DirectorBackendConfig {
        self.state
            .director_config
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    pub fn set_director_backend_config(&self, cfg: DirectorBackendConfig) {
        if let Ok(mut guard) = self.state.director_config.lock() {
            *guard = cfg;
        }
    }

    pub fn fetch_youtube_info(&self, raw_url: &str) -> Result<YoutubeTrackInfoDto, String> {
        let url = validate_youtube_url(raw_url)?;
        let yt_dlp = resolve_or_bootstrap_yt_dlp(&self.state.dirs, &|msg| {
            self.state.events.emit(EngineEvent::YoutubeStatus {
                active: true,
                percent: 0.0,
                detail: msg.to_string(),
            });
        })?;
        fetch_youtube_info_blocking(&yt_dlp, &url)
    }

    pub fn cancel_youtube_import(&self) {
        self.state.youtube_cancel.store(true, Ordering::Release);
    }

    pub fn is_youtube_import_active(&self) -> bool {
        self.state.youtube_active.load(Ordering::Acquire)
    }

    pub fn import_youtube_bgm_async(
        &self,
        raw_url: String,
        start_secs: Option<f32>,
        end_secs: Option<f32>,
    ) -> bool {
        if self
            .state
            .youtube_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        struct ActiveGuard(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for ActiveGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let engine = self.clone();
        let active_flag = Arc::clone(&self.state.youtube_active);
        self.state.youtube_cancel.store(false, Ordering::Release);
        let spawned = std::thread::Builder::new()
            .name("vel-yt-bgm".to_string())
            .spawn(move || {
                let _guard = ActiveGuard(active_flag);
                let res = engine.import_youtube_bgm_blocking(&raw_url, start_secs, end_secs);
                match res {
                    Ok(asset) => {
                        engine.state.events.emit(EngineEvent::YoutubeStatus {
                            active: false,
                            percent: 100.0,
                            detail: format!("Imported {}", asset.name),
                        });
                        engine.state.events.emit(EngineEvent::Toast {
                            title: "YouTube BGM Ready".to_string(),
                            detail: format!("{} analyzed with Beat & 250Hz SVF", asset.name),
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        engine.state.events.emit(EngineEvent::YoutubeStatus {
                            active: false,
                            percent: 0.0,
                            detail: err.clone(),
                        });
                        engine.state.events.emit(EngineEvent::Toast {
                            title: "YouTube Import Failed".to_string(),
                            detail: err,
                            is_error: true,
                        });
                    }
                }
            });
        if spawned.is_err() {
            self.state.youtube_active.store(false, Ordering::Release);
            return false;
        }
        true
    }

    fn import_youtube_bgm_blocking(
        &self,
        raw_url: &str,
        start_secs: Option<f32>,
        end_secs: Option<f32>,
    ) -> Result<MediaAsset, String> {
        struct StageDirGuard(PathBuf);
        impl Drop for StageDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let expected_project_id = self.committed_project().meta.id.clone();
        let check_active = || -> Result<(), String> {
            if self.state.youtube_cancel.load(Ordering::Acquire) {
                return Err("CANCELLED".to_string());
            }
            if self.committed_project().meta.id != expected_project_id {
                return Err("Project changed during YouTube import".to_string());
            }
            Ok(())
        };
        let url = validate_youtube_url(raw_url)?;
        let emit = |pct: f32, msg: &str| {
            let safe_pct = if pct.is_finite() {
                pct.clamp(0.0, 100.0)
            } else {
                0.0
            };
            self.state.events.emit(EngineEvent::YoutubeStatus {
                active: true,
                percent: safe_pct,
                detail: msg.to_string(),
            });
        };
        let yt_dlp = resolve_or_bootstrap_yt_dlp(&self.state.dirs, &|m| emit(5.0, m))?;
        check_active()?;
        emit(10.0, "Fetching YouTube track metadata...");
        let info = fetch_youtube_info_blocking(&yt_dlp, &url)?;
        check_active()?;
        let stage_dir = self.state.dirs.app_data_dir.join("yt_tmp").join(format!(
            "yt_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;
        let _stage_guard = StageDirGuard(stage_dir.clone());

        let downloaded = download_youtube_audio_blocking(
            &yt_dlp,
            &url,
            &stage_dir,
            Arc::clone(&self.state.youtube_cancel),
            |pct, speed, eta| {
                let safe_pct = if pct.is_finite() {
                    pct.clamp(0.0, 100.0)
                } else {
                    0.0
                };
                emit(
                    10.0 + safe_pct * 0.65,
                    &format!("Downloading {:.0}% ({speed} ETA {eta})", safe_pct),
                );
            },
        )?;
        check_active()?;

        emit(80.0, "Converting to 48kHz Stereo WAV...");
        let safe_name = sanitize_bgm_filename(&info.title);
        let wav_path = stage_dir.join(format!("{safe_name}.wav"));
        convert_downloaded_audio_to_wav(&downloaded, &wav_path, start_secs, end_secs)?;
        check_active()?;

        emit(92.0, "Analyzing BPM, Song Sections & 250Hz Pre-Drop SVF...");
        let mut assets = self.ingest_files_with_mode(
            vec![wav_path],
            false,
            Some(AssetStorageMode::CopyToBundle),
        )?;
        check_active()?;
        let asset = assets
            .pop()
            .ok_or_else(|| "Failed to ingest YouTube BGM WAV".to_string())?;
        let _ = self.analyze_bgm_structure(&asset.id);
        Ok(asset)
    }

    pub fn shutdown(&self) {
        self.state.shutdown.store(true, Ordering::Release);
        self.state.export_cancel.store(true, Ordering::Release);
        self.state.youtube_cancel.store(true, Ordering::Release);
        self.state.decode_abort_epoch.fetch_add(1, Ordering::AcqRel);
        self.state.rife_preview.forget_results();
        self.state.thumbnails.clear();
        self.state.notify_video();
        self.state.notify_audio();
        self.state.notify_prefetch();
        self.state.wake_persist.notify();
        if let Ok(mut session) = self.state.session.lock() {
            let _ = session.flush_to_disk();
        }
        let pos = self.current_time_us();
        mark_session_clean_shutdown(&self.state.dirs, pos);
    }
}

fn unlocked_clip<'a>(
    project: &'a ProjectSchema,
    clip_id: &str,
) -> Result<(&'a Track, &'a Clip), String> {
    let (track, clip) = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| c.id == clip_id).map(|c| (t, c)))
        .ok_or_else(|| "Clip not found".to_string())?;
    if track.locked {
        return Err("Track is locked".to_string());
    }
    Ok((track, clip))
}

fn profile_cache_key(profile: &GameProfile) -> String {
    match profile {
        GameProfile::Valorant => "valorant".to_string(),
        GameProfile::CounterStrike2 => "cs2".to_string(),
        GameProfile::Pubg => "pubg".to_string(),
        GameProfile::ApexLegends => "apex".to_string(),
        GameProfile::Overwatch2 => "ow2".to_string(),
        GameProfile::CallOfDuty => "cod".to_string(),
        GameProfile::Custom { name, .. } => format!("custom:{name}"),
    }
}

fn track_name_for_number(kind: TrackKind, number: u32) -> String {
    match kind {
        TrackKind::Video => format!("Video {number}"),
        TrackKind::Audio => format!("Audio {number}"),
        TrackKind::FxAdjustment if number == 1 => "FX Adjustment".to_string(),
        TrackKind::FxAdjustment => format!("FX Adjustment {number}"),
    }
}

pub(crate) fn clip_from_asset(asset: &MediaAsset, start_us: TimeUs) -> Clip {
    Clip {
        id: new_entity_id(),
        asset_id: Some(asset.id.clone()),
        name: asset.name.clone(),
        timeline_start_us: start_us,
        duration_us: asset.duration_us.max(500_000),
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    }
}

pub(crate) fn mono_from_stereo(stereo: &[f32]) -> Vec<f32> {
    stereo
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| 0.5 * (pair[0] + pair[1]))
        .collect()
}

struct PreparedIngest {
    asset: MediaAsset,
    stereo_48k: Option<Vec<f32>>,
    audio_mono: Option<Vec<f32>>,
    wf_bytes: Option<Vec<u8>>,
    thumb_bytes: Option<Vec<u8>>,
    streamer: Option<StreamingVideoDecoder>,
    needs_proxy: bool,
}

struct PreparedSummary {
    asset: MediaAsset,
    audio_mono: Option<Vec<f32>>,
    needs_proxy: bool,
}

pub fn needs_auto_proxy(
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<Rational>,
    is_vfr: bool,
    auto_vfr_proxy: bool,
) -> bool {
    let high_res = width.unwrap_or(0) >= 2560 || height.unwrap_or(0) >= 1440;
    let high_fps = fps.is_some_and(|r| r.as_f64() > 65.0);
    (is_vfr && auto_vfr_proxy) || high_res || high_fps
}

fn decode_audio_ingest(src_path: &Path) -> Result<(Vec<f32>, TimeUs), String> {
    if let Ok(decoded) = decode_audio_file(src_path)
        && let Ok(stereo) = to_stereo_48k(&decoded)
        && !stereo.is_empty()
    {
        let duration_us = if decoded.duration_us > 0 {
            decoded.duration_us
        } else {
            ((stereo.len() / 2) as u128 * 1_000_000 / u128::from(MIX_SAMPLE_RATE)) as TimeUs
        };
        return Ok((stereo, duration_us));
    }
    let stereo = extract_audio_pcm_48k_stereo(src_path)
        .map_err(|err| err.to_string())?
        .filter(|pcm| !pcm.is_empty())
        .ok_or_else(|| "Could not decode audio stream".to_string())?;
    let duration_us =
        ((stereo.len() / 2) as u128 * 1_000_000 / u128::from(MIX_SAMPLE_RATE)) as TimeUs;
    Ok((stereo, duration_us))
}

fn prepare_single_ingest(
    src_path: &Path,
    bundle_paths: &BundlePaths,
    storage_mode: AssetStorageMode,
    auto_vfr_proxy: bool,
) -> Result<PreparedIngest, String> {
    let is_audio = is_audio_extension(src_path);
    let (kind, duration_us, video_info, stereo_48k) = if is_audio {
        let (stereo, duration_us) = decode_audio_ingest(src_path)?;
        (MediaKind::Audio, duration_us, None, Some(stereo))
    } else {
        match probe_video_file(src_path) {
            Ok(info) => {
                let stereo = extract_audio_pcm_48k_stereo(src_path)
                    .ok()
                    .flatten()
                    .filter(|pcm| !pcm.is_empty());
                (MediaKind::Video, info.duration_us, Some(info), stereo)
            }
            Err(video_err) => {
                if let Ok((stereo, duration_us)) = decode_audio_ingest(src_path) {
                    (MediaKind::Audio, duration_us, None, Some(stereo))
                } else {
                    return Err(video_err.to_string());
                }
            }
        }
    };

    let is_vfr = video_info.as_ref().is_some_and(|i| i.is_vfr);
    let width = video_info.as_ref().map(|i| i.width);
    let height = video_info.as_ref().map(|i| i.height);
    let fps = video_info.as_ref().map(|i| i.avg_fps);
    let needs_proxy =
        kind == MediaKind::Video && needs_auto_proxy(width, height, fps, is_vfr, auto_vfr_proxy);

    let mut asset = stage_media_file(
        bundle_paths,
        src_path,
        MediaIngestMeta {
            kind,
            storage_mode,
            duration_us,
            width,
            height,
            fps,
            is_vfr,
        },
    )
    .map_err(|err| err.to_string())?
    .asset;
    if needs_proxy {
        asset.proxy_status = ProxyStatus::Pending;
    }

    let asset_id = asset.id.clone();
    let mut audio_mono = None;
    let mut wf_bytes = None;
    if let Some(stereo) = stereo_48k.as_ref() {
        let mono = mono_from_stereo(stereo);
        let wf = WaveformCache::build(&mono, MIX_SAMPLE_RATE, duration_us);
        let _ = std::fs::create_dir_all(bundle_paths.waveforms_dir());
        let wf_path = bundle_paths.waveforms_dir().join(format!("{asset_id}.wf"));
        if wf.write_to_file(&wf_path).is_ok() {
            wf_bytes = std::fs::read(&wf_path).ok();
        }
        if kind == MediaKind::Audio {
            audio_mono = Some(mono);
        }
    }

    let mut thumb_bytes = None;
    let mut streamer = None;
    if kind == MediaKind::Video {
        let playable = playable_asset_path(Some(bundle_paths), &asset);
        let _ = std::fs::create_dir_all(bundle_paths.thumbnails_dir());
        let thumb_path = bundle_paths
            .thumbnails_dir()
            .join(format!("{asset_id}.webp"));
        if generate_video_filmstrip_webp(&playable, &thumb_path, 128, 72, 8).is_ok() {
            thumb_bytes = std::fs::read(&thumb_path).ok();
        }
        streamer = StreamingVideoDecoder::open_with_index_cache(
            &playable,
            Some(&index_cache_dir(bundle_paths)),
        )
        .ok();
    }

    Ok(PreparedIngest {
        asset,
        stereo_48k,
        audio_mono,
        wf_bytes,
        thumb_bytes,
        streamer,
        needs_proxy,
    })
}

fn is_audio_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("wav" | "mp3" | "flac" | "aac" | "m4a" | "ogg" | "opus")
    )
}

fn enrich_demo_with_ai_metadata(bundle: &mut ProjectBundle) {
    let project = Arc::make_mut(&mut bundle.project);
    let bgm_path = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id))
        .map(|asset| resolve_asset_path(&bundle.paths, asset));
    if let Some(path) = bgm_path
        && let Ok(decoded) = decode_audio_file(&path)
        && let Ok(stereo) = to_stereo_48k(&decoded)
    {
        let mono = mono_from_stereo(&stereo);
        analyze_song_structure(&mono, MIX_SAMPLE_RATE, &mut project.audio_sync);
        project.audio_sync.filter_curves = build_pre_drop_muffle_curves(
            &project.audio_sync.sections,
            project.audio_sync.bpm,
            250.0,
        );
    }

    let video_asset_id = project
        .assets
        .values()
        .find(|a| a.kind == MediaKind::Video)
        .map(|a| a.id.clone());
    if let Some(vid_id) = video_asset_id
        && let Some(asset) = project.assets.get_mut(&vid_id)
    {
        asset.game_profile = Some(GameProfile::Valorant);
        let dur = asset.duration_us.max(4_000_000);
        if asset.highlights.is_empty() {
            asset.highlights = vec![
                HighlightCandidate {
                    id: "demo-kill-1".to_string(),
                    asset_id: vid_id.clone(),
                    source_time_us: dur / 2,
                    flick_start_us: (dur / 2).saturating_sub(260_000),
                    shot_impact_us: dur / 2,
                    kill_confirm_us: (dur / 2 + 55_000).min(dur),
                    window_us: TimeRangeUs::new(0, dur),
                    kind: HighlightEventKind::Headshot,
                    weapon: WeaponClass::SniperHeavy,
                    confidence: 0.95,
                    excitement: 0.96,
                    flick_velocity_score: 0.92,
                    audio_transient_score: 0.94,
                    entry_flow_xy: [0.6, 0.05],
                    exit_flow_xy: [0.8, -0.05],
                    focus_uv: [0.5, 0.5],
                    source: HighlightSource::MultiModalAi,
                    accepted: true,
                    weapon_bounce_us: None,
                },
                HighlightCandidate {
                    id: "demo-kill-2".to_string(),
                    asset_id: vid_id.clone(),
                    source_time_us: (dur * 3) / 4,
                    flick_start_us: ((dur * 3) / 4).saturating_sub(240_000),
                    shot_impact_us: (dur * 3) / 4,
                    kill_confirm_us: ((dur * 3) / 4 + 55_000).min(dur),
                    window_us: TimeRangeUs::new(dur / 4, dur),
                    kind: HighlightEventKind::MultiKill { streak: 3 },
                    weapon: WeaponClass::SprayTransfer,
                    confidence: 0.90,
                    excitement: 0.91,
                    flick_velocity_score: 0.86,
                    audio_transient_score: 0.89,
                    entry_flow_xy: [0.4, 0.08],
                    exit_flow_xy: [0.5, -0.02],
                    focus_uv: [0.52, 0.48],
                    source: HighlightSource::MultiModalAi,
                    accepted: true,
                    weapon_bounce_us: None,
                },
                HighlightCandidate {
                    id: "demo-kill-3".to_string(),
                    asset_id: vid_id.clone(),
                    source_time_us: dur / 3,
                    flick_start_us: (dur / 3).saturating_sub(220_000),
                    shot_impact_us: dur / 3,
                    kill_confirm_us: (dur / 3 + 55_000).min(dur),
                    window_us: TimeRangeUs::new(0, (dur * 4) / 5),
                    kind: HighlightEventKind::FlickPeak,
                    weapon: WeaponClass::OneTapRifle,
                    confidence: 0.88,
                    excitement: 0.85,
                    flick_velocity_score: 0.88,
                    audio_transient_score: 0.84,
                    entry_flow_xy: [-0.5, 0.02],
                    exit_flow_xy: [-0.6, -0.04],
                    focus_uv: [0.48, 0.5],
                    source: HighlightSource::MultiModalAi,
                    accepted: true,
                    weapon_bounce_us: None,
                },
            ];
        }
    }

    let asset_durs: std::collections::HashMap<EntityId, TimeUs> = project
        .assets
        .iter()
        .map(|(k, v)| (k.clone(), v.duration_us))
        .collect();
    let markers = project.audio_sync.markers.clone();
    for track in project
        .tracks
        .iter_mut()
        .filter(|t| t.kind == TrackKind::Video)
    {
        for clip in &mut track.clips {
            let needs_solve = clip.beat_pins.is_empty()
                || clip
                    .beat_pins
                    .first()
                    .is_some_and(|p| p.local_time_us < clip.duration_us / 4);
            if needs_solve {
                let target_center = clip.timeline_start_us + (clip.duration_us * 48) / 100;
                let drop_beat = markers
                    .iter()
                    .filter(|m| {
                        matches!(m.kind, BeatKind::Drop | BeatKind::Kick | BeatKind::Downbeat)
                            && m.time_us > clip.timeline_start_us + clip.duration_us / 4
                            && m.time_us + clip.duration_us / 4
                                < clip.timeline_start_us + clip.duration_us
                    })
                    .min_by_key(|m| m.time_us.abs_diff(target_center))
                    .cloned();
                let impact_local = drop_beat
                    .as_ref()
                    .and_then(|b| b.time_us.checked_sub(clip.timeline_start_us))
                    .unwrap_or((clip.duration_us * 48) / 100);
                let src_impact = clip.source_in_us + impact_local;
                let asset_dur = clip
                    .asset_id
                    .as_ref()
                    .and_then(|id| asset_durs.get(id).copied())
                    .unwrap_or(clip.duration_us * 2);
                let solved = solve_beat_pinned_velocity(
                    clip.duration_us,
                    asset_dur,
                    &[BeatPinTarget {
                        beat_marker_id: drop_beat.as_ref().map(|b| b.id.clone()),
                        local_time_us: impact_local,
                        source_time_us: src_impact,
                        role: AnchorRole::KillImpact,
                        label: "Drop Headshot".to_string(),
                    }],
                    VelocityStyleTemplate::PreKillSlowDip,
                    clip.velocity.engine,
                    0.12,
                    6.5,
                );
                clip.velocity = solved.velocity;
                clip.source_in_us = solved.source_in_us;
                clip.anchors = solved.anchors;
                clip.beat_pins = solved.pins;
            }
        }
    }
    let _ = bundle.checkpoint();
}

fn build_demo_variant_rings(
    project: &ProjectSchema,
) -> std::collections::HashMap<EntityId, SlotVariantRing> {
    let mut map = std::collections::HashMap::new();
    let candidate_ids: Vec<EntityId> = project
        .assets
        .values()
        .flat_map(|a| a.highlights.iter())
        .map(|h| h.id.clone())
        .collect();
    if candidate_ids.len() < 2 {
        return map;
    }
    if let Some(clip) = project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Video)
        .flat_map(|t| t.clips.iter())
        .next()
    {
        map.insert(
            clip.id.clone(),
            SlotVariantRing {
                clip_id: clip.id.clone(),
                slot_index: 0,
                active_variant: 0,
                candidate_ids,
            },
        );
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dirs::EngineDirs;

    #[test]
    fn disabling_depth_fx_preserves_active_foreground_rim_glow() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let dirs = EngineDirs {
            app_data_dir: dir.path().to_path_buf(),
            default_projects_dir: dir.path().to_path_buf(),
            resource_dirs: Vec::new(),
        };
        let engine = EngineHandle::boot_headless(dirs);
        let bundle_path = dir.path().join("depth_rim.vproj");
        engine
            .create_project("DepthRim", &bundle_path, 1920, 1080, Rational::FPS_60)
            .expect("create");
        let track_id = engine
            .committed_project()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .expect("video track")
            .id
            .clone();
        let clip_id = new_entity_id();
        let clip = Clip {
            id: clip_id.clone(),
            asset_id: None,
            name: "clip".to_string(),
            timeline_start_us: 0,
            duration_us: 2_000_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: MotionBlurConfig::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        engine
            .commit("Add clip", vec![ProjectOp::UpsertClip { track_id, clip }])
            .expect("add clip");

        let fg = ForegroundGlowConfig {
            enabled: true,
            rim_intensity: 2.2,
            ..ForegroundGlowConfig::default()
        };
        engine
            .upsert_clip_foreground_glow(&clip_id, fg, false)
            .expect("enable rim glow");

        let depth = DepthFxConfig {
            enabled: false,
            bokeh_radius_px: 12.0,
            ..DepthFxConfig::default()
        };
        engine
            .upsert_clip_depth_fx(&clip_id, depth, false)
            .expect("update depth while disabled");

        let proj = engine.committed_project();
        let updated = proj.find_clip(&clip_id).expect("clip");
        let node = updated
            .effects
            .iter()
            .find(|n| matches!(n.params, EffectParams::DepthSegmentationFx { .. }))
            .expect("depth/rim node");
        assert!(node.enabled);
        match &node.params {
            EffectParams::DepthSegmentationFx {
                depth,
                foreground_glow,
            } => {
                assert!(!depth.enabled);
                assert!((depth.bokeh_radius_px - 12.0).abs() < 1e-4);
                assert!(foreground_glow.enabled);
                assert!((foreground_glow.rim_intensity - 2.2).abs() < 1e-4);
            }
            other => panic!("unexpected params: {other:?}"),
        }
    }

    #[test]
    fn switching_projects_clears_source_monitor_playback_and_batch_remove_is_one_undo() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let dirs = EngineDirs {
            app_data_dir: dir.path().to_path_buf(),
            default_projects_dir: dir.path().to_path_buf(),
            resource_dirs: Vec::new(),
        };
        let engine = EngineHandle::boot_headless(dirs);
        let p1 = dir.path().join("p1.vproj");
        engine
            .create_project("P1", &p1, 1920, 1080, Rational::FPS_60)
            .expect("p1");

        let make_asset = |id: &str| MediaAsset {
            id: id.to_string(),
            name: id.to_string(),
            kind: MediaKind::Video,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: format!("/tmp/{id}.mp4"),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: id.to_string(),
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
        engine
            .commit(
                "Add assets",
                vec![
                    ProjectOp::UpsertAsset {
                        asset: make_asset("a1"),
                    },
                    ProjectOp::UpsertAsset {
                        asset: make_asset("a2"),
                    },
                ],
            )
            .expect("assets");
        engine
            .open_source_monitor(&"a1".to_string())
            .expect("source monitor");
        engine.set_loop_range(Some(TimeRangeUs::new(0, 1_000_000)));
        engine.set_playback_state(PlaybackState::Playing);
        assert_eq!(engine.source_asset().as_deref(), Some("a1"));

        engine
            .remove_assets(&["a1".to_string(), "a2".to_string()])
            .expect("batch remove");
        assert!(engine.committed_project().assets.is_empty());
        assert!(engine.undo());
        assert_eq!(engine.committed_project().assets.len(), 2);

        let p2 = dir.path().join("p2.vproj");
        engine
            .create_project("P2", &p2, 1920, 1080, Rational::FPS_60)
            .expect("p2");
        assert!(engine.source_asset().is_none());
        assert_eq!(engine.current_playback_state(), PlaybackState::Stopped);
        assert!(engine.state.loop_range.lock().expect("loop").is_none());
    }

    #[test]
    fn toggle_track_audio_mute_preserves_per_clip_mute_flags() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let dirs = EngineDirs {
            app_data_dir: dir.path().to_path_buf(),
            default_projects_dir: dir.path().to_path_buf(),
            resource_dirs: Vec::new(),
        };
        let engine = EngineHandle::boot_headless(dirs);
        let path = dir.path().join("track_mute.vproj");
        engine
            .create_project("TrackMute", &path, 1920, 1080, Rational::FPS_60)
            .expect("create");
        let v1_id = engine
            .committed_project()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .expect("v1")
            .id
            .clone();
        let make_clip = |id: &str, start_us: u64, audio_muted: bool| Clip {
            id: id.to_string(),
            asset_id: None,
            name: id.to_string(),
            timeline_start_us: start_us,
            duration_us: 1_000_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: MotionBlurConfig::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        engine
            .commit(
                "Add clips",
                vec![
                    ProjectOp::UpsertClip {
                        track_id: v1_id.clone(),
                        clip: make_clip("c1", 0, true),
                    },
                    ProjectOp::UpsertClip {
                        track_id: v1_id.clone(),
                        clip: make_clip("c2", 1_000_000, false),
                    },
                ],
            )
            .expect("add");

        engine.toggle_track_audio_mute(&v1_id).expect("mute track");
        let proj = engine.committed_project();
        assert!(
            proj.tracks
                .iter()
                .find(|t| t.id == v1_id)
                .expect("t")
                .audio_muted
        );
        assert!(proj.find_clip("c1").expect("c1").audio_muted);
        assert!(!proj.find_clip("c2").expect("c2").audio_muted);

        engine
            .toggle_track_audio_mute(&v1_id)
            .expect("unmute track");
        let proj = engine.committed_project();
        assert!(
            !proj
                .tracks
                .iter()
                .find(|t| t.id == v1_id)
                .expect("t")
                .audio_muted
        );
        assert!(proj.find_clip("c1").expect("c1").audio_muted);
        assert!(!proj.find_clip("c2").expect("c2").audio_muted);
    }

    #[test]
    fn toggle_clip_audio_mute_routes_to_linked_audio_and_respects_lock() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let dirs = EngineDirs {
            app_data_dir: dir.path().to_path_buf(),
            default_projects_dir: dir.path().to_path_buf(),
            resource_dirs: Vec::new(),
        };
        let engine = EngineHandle::boot_headless(dirs);
        let path = dir.path().join("linked_mute.vproj");
        engine
            .create_project("LinkedMute", &path, 1920, 1080, Rational::FPS_60)
            .expect("create");
        let proj = engine.committed_project();
        let v1_id = proj
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .expect("v1")
            .id
            .clone();
        let a1_id = proj
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .expect("a1")
            .id
            .clone();
        let make_clip = |id: &str| Clip {
            id: id.to_string(),
            asset_id: None,
            name: id.to_string(),
            timeline_start_us: 0,
            duration_us: 1_000_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: MotionBlurConfig::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        engine
            .commit(
                "Add linked pair",
                vec![
                    ProjectOp::UpsertClip {
                        track_id: v1_id,
                        clip: make_clip("vclip"),
                    },
                    ProjectOp::UpsertClip {
                        track_id: a1_id.clone(),
                        clip: make_clip("vclip-audio"),
                    },
                ],
            )
            .expect("add");

        engine
            .toggle_clip_audio_mute(&"vclip".to_string())
            .expect("mute linked audio");
        let proj = engine.committed_project();
        assert!(!proj.find_clip("vclip").expect("vclip").audio_muted);
        assert!(proj.find_clip("vclip-audio").expect("linked").audio_muted);

        engine
            .commit(
                "Lock audio",
                vec![ProjectOp::SetTrackFlags {
                    track_id: a1_id,
                    muted: false,
                    locked: true,
                }],
            )
            .expect("lock");
        assert!(engine.toggle_clip_audio_mute(&"vclip".to_string()).is_err());
    }

    #[test]
    fn locked_track_blocks_direct_clip_mutations_and_scan_check_respects_filter() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let dirs = EngineDirs {
            app_data_dir: dir.path().to_path_buf(),
            default_projects_dir: dir.path().to_path_buf(),
            resource_dirs: Vec::new(),
        };
        let engine = EngineHandle::boot_headless(dirs);
        let path = dir.path().join("locked_ops.vproj");
        engine
            .create_project("LockedOps", &path, 1920, 1080, Rational::FPS_60)
            .expect("create");
        let v1_id = engine
            .committed_project()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .expect("v1")
            .id
            .clone();
        let clip_id = "locked-clip".to_string();
        let clip = Clip {
            id: clip_id.clone(),
            asset_id: None,
            name: "clip".to_string(),
            timeline_start_us: 0,
            duration_us: 2_000_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: MotionBlurConfig::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: vec![ClipMarker {
                id: "m1".to_string(),
                local_time_us: 500_000,
                label: "Hit".to_string(),
                color: "#3B82F6".to_string(),
            }],
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        engine
            .commit(
                "Add clip and lock",
                vec![
                    ProjectOp::UpsertClip {
                        track_id: v1_id.clone(),
                        clip,
                    },
                    ProjectOp::SetTrackFlags {
                        track_id: v1_id,
                        muted: false,
                        locked: true,
                    },
                ],
            )
            .expect("setup");

        assert!(engine.move_clip(&clip_id, 500_000, false).is_err());
        assert!(engine.trim_clip(&clip_id, 0, 1_000_000, 0, false).is_err());
        assert!(engine.delete_clip(&clip_id).is_err());
        assert!(engine.delete_clips(std::slice::from_ref(&clip_id)).is_err());
        assert!(
            engine
                .add_marker_at(Some(&clip_id), 250_000, "M".to_string())
                .is_err()
        );
        assert!(engine.clear_markers(Some(&clip_id)).is_err());
        assert_eq!(engine.clear_markers_by_scope("video").expect("scope"), 0);
        assert!(
            engine
                .update_clip_motion_blur(&clip_id, MotionBlurConfig::default(), false)
                .is_err()
        );
        assert!(
            engine
                .upsert_clip_depth_fx(&clip_id, DepthFxConfig::default(), false)
                .is_err()
        );
        assert!(
            engine
                .upsert_clip_foreground_glow(&clip_id, ForegroundGlowConfig::default(), false)
                .is_err()
        );
        assert!(engine.set_clip_volume_db(&clip_id, -6.0).is_err());
        assert!(
            engine
                .set_clip_composite(&clip_id, 0.5, LayerBlendMode::Screen)
                .is_err()
        );
        assert!(
            engine
                .add_velocity_keyframe(&clip_id, 500_000, 2.0)
                .is_err()
        );
        assert!(engine.apply_easy_ease_all(&clip_id, 0.5).is_err());

        let after = engine.committed_project();
        let preserved = after.find_clip(&clip_id).expect("clip still present");
        assert_eq!(preserved.timeline_start_us, 0);
        assert_eq!(preserved.markers.len(), 1);
        assert!(after.audio_sync.markers.is_empty());

        let dummy_video = dir.path().join("dummy.mp4");
        std::fs::write(&dummy_video, b"stub").expect("write dummy");
        let asset_a = MediaAsset {
            id: "vid-a".to_string(),
            name: "a.mp4".to_string(),
            kind: MediaKind::Video,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: dummy_video.to_string_lossy().to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: "ha".to_string(),
            file_size_bytes: 4,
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
        engine
            .commit(
                "Add video asset",
                vec![ProjectOp::UpsertAsset { asset: asset_a }],
            )
            .expect("asset");
        let filtered_spec = AiRoughCutSpec {
            video_asset_ids: vec!["other-id".to_string()],
            ..AiRoughCutSpec::default()
        };
        assert!(!engine.has_uncached_auto_twixtor_scans(&filtered_spec));
        assert!(engine.has_uncached_auto_twixtor_scans(&AiRoughCutSpec::default()));
    }

    #[test]
    fn retime_clip_uses_program_playhead_while_source_monitor_is_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let engine = EngineHandle::boot_headless(EngineDirs::for_root(dir.path()));
        engine
            .create_project(
                "SourceRetime",
                &dir.path().join("SourceRetime.vproj"),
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
            id: "vid-src".to_string(),
            name: "src.mp4".to_string(),
            kind: MediaKind::Video,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: dir.path().join("src.mp4").to_string_lossy().to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: "hsrc".to_string(),
            file_size_bytes: 100,
            duration_us: 10_000_000,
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
        let clip_id = "clip-src".to_string();
        let clip = Clip {
            id: clip_id.clone(),
            asset_id: Some(asset.id.clone()),
            name: "src".to_string(),
            timeline_start_us: 0,
            duration_us: 4_000_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: MotionBlurConfig::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: Vec::new(),
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        engine
            .commit(
                "Seed",
                vec![
                    ProjectOp::UpsertAsset { asset },
                    ProjectOp::UpsertClip {
                        track_id: v1_id,
                        clip,
                    },
                ],
            )
            .expect("seed");

        engine.seek(3_000_000, PlaybackQuality::Full);
        engine
            .open_source_monitor(&"vid-src".to_string())
            .expect("open source");
        engine.seek(200_000, PlaybackQuality::Full);
        engine
            .apply_velocity_preset(&clip_id, VelocityPreset::KillDip)
            .expect("apply preset");
        let after = engine.committed_project();
        let retimed = after.find_clip(&clip_id).expect("clip");
        assert_eq!(retimed.beat_pins.len(), 1);
        assert_eq!(retimed.beat_pins[0].local_time_us, 3_000_000);
    }
}
