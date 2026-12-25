use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vel_audio::{
    AudioPlaybackEngine, MIX_SAMPLE_RATE, TimelineMixer, default_output_device_id,
    has_output_device_id, us_to_mix_frame,
};
use vel_gpu::{GpuContext, PresentStatus, RifeEngine, StageStyle, StageView, SurfacePresenter};
use vel_media::StreamingVideoDecoder;
use vel_project::{CheckpointJob, write_rolling_backup};
use vel_schema::{
    AudioDeviceChangePolicy, AudioDeviceChangedEvent, EngineDiagnostic, PlaybackQuality,
    PlaybackState, Rational, TimeUs, VelocityEngine, ViewportBounds,
};

use crate::compositor::{
    ClipSampler, ComposeOutcome, ComposeRequest, Compositor, DecodeGuard, DecoderLane, RenderMode,
    RenderSnapshot, upcoming_frames,
};
use crate::events::EngineEvent;
use crate::rife_worker::spawn_rife_preview_worker;
use crate::state::{EngineState, MediaLoadJob, VideoSource};
use crate::thumbnails::spawn_thumbnail_worker;

const PLAYBACK_LOOKAHEAD_FRAMES: i64 = 36;
const PAUSED_LOOKAHEAD_FRAMES: i64 = 24;
const SKIM_BACKWARD_FRAMES: i64 = 8;
const MAX_EXACT_PLAYBACK_RATE: f32 = 2.05;
const SKIM_SETTLE_TIME: Duration = Duration::from_millis(18);
const SKIM_REFINE_DELAY: Duration = Duration::from_millis(18);
const REFINE_DELAY: Duration = Duration::from_millis(80);
const SAVE_COALESCE_TIME: Duration = Duration::from_millis(120);
const IDLE_RELEASE_AFTER: Duration = Duration::from_secs(30);
const MAX_IDLE_OPEN_SOURCES: usize = 4;
const MAX_BACKUPS: usize = 20;
const END_STOP_GRACE_US: TimeUs = 300_000;
const MIX_CHUNK_FRAMES: usize = 1_200;
const SCRUB_GRAIN_FRAMES: usize = 1_920;
const PRIMED_CHUNKS: usize = 5;

pub fn init_gpu_and_background_loops(state: Arc<EngineState>) -> Option<Arc<GpuContext>> {
    spawn_audio_feeder_loop(Arc::clone(&state));
    spawn_decode_prefetch_loop(Arc::clone(&state));
    spawn_persistence_loop(Arc::clone(&state));
    spawn_rife_preview_worker(Arc::clone(&state));
    spawn_thumbnail_worker(Arc::clone(&state));

    let ctx = match GpuContext::new_headless_blocking() {
        Ok(c) => Arc::new(c),
        Err(err) => {
            state
                .events
                .emit(EngineEvent::Diagnostic(EngineDiagnostic::gpu_fallback(
                    format!("GPU 초기화 실패: {err}"),
                )));
            return None;
        }
    };

    if let Ok(mut g) = state.gpu_ctx.lock() {
        *g = Some(Arc::clone(&ctx));
    }
    if let Ok(mut name) = state.gpu_name.lock() {
        *name = ctx.adapter_meta.name.clone();
    }
    if let Ok(mut backend) = state.gpu_backend.lock() {
        *backend = ctx.adapter_meta.backend.clone();
    }

    let state_rife = Arc::clone(&state);
    let adapter_index = ctx.adapter_meta.adapter_index;
    std::thread::Builder::new()
        .name("vel-rife-init".to_string())
        .spawn(move || {
            if let Some(model_path) = state_rife.dirs.resolve_rife_model_path() {
                let loaded = RifeEngine::load_or_fallback(Some(&model_path), adapter_index);
                let active = loaded.active_engine();
                if let Ok(mut rife) = state_rife.rife_engine.lock() {
                    *rife = loaded;
                }
                if let Ok(mut eng) = state_rife.active_engine.lock() {
                    *eng = active;
                }
                state_rife.rife_preview.forget_results();
                state_rife.refresh_preview();
            }
        })
        .ok();

    Some(ctx)
}

pub fn attach_surface_presenter(
    state: Arc<EngineState>,
    ctx: Arc<GpuContext>,
    mut presenter: SurfacePresenter,
    actual_w: u32,
    actual_h: u32,
) {
    presenter.present_texture_view(
        &ViewportBounds {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            device_pixel_ratio: 1.0,
        },
        None,
        1920,
        1080,
    );

    if let Ok(mut guard) = state.surface_size.lock() {
        *guard = (actual_w.max(1), actual_h.max(1));
    }

    std::thread::Builder::new()
        .name("vel-wgpu-underlay".to_string())
        .spawn(move || {
            run_video_loop(state, ctx, presenter);
        })
        .ok();
}

pub fn spawn_media_load(state: Arc<EngineState>, job: MediaLoadJob) {
    std::thread::Builder::new()
        .name("vel-media-open".to_string())
        .spawn(move || state.load_media(job))
        .ok();
}

struct PrefetchPlan {
    origin_us: TimeUs,
    step_us: i64,
    steps: i64,
    backward_steps: i64,
}

impl PrefetchPlan {
    fn fill_times(&self, out: &mut Vec<TimeUs>) {
        out.clear();
        let (origin, step) = (self.origin_us, self.step_us);
        let needed = (self.steps + self.backward_steps + 1).max(0) as usize;
        if out.capacity() < needed {
            out.reserve(needed - out.capacity());
        }
        out.push(origin);
        let max_k = self.steps.max(self.backward_steps);
        for k in 1..=max_k {
            let offset = k.saturating_mul(step);
            if k <= self.steps {
                out.push(origin.saturating_add_signed(offset));
            }
            if k <= self.backward_steps {
                out.push(origin.saturating_add_signed(offset.saturating_neg()));
            }
        }
    }
}

struct PrefetchScratch {
    times: Vec<TimeUs>,
    seen_per_source: HashMap<*const Mutex<StreamingVideoDecoder>, HashSet<u64>>,
}

impl Default for PrefetchScratch {
    fn default() -> Self {
        Self {
            times: Vec::with_capacity(PLAYBACK_LOOKAHEAD_FRAMES as usize + 1),
            seen_per_source: HashMap::new(),
        }
    }
}

fn next_missing_frame(
    snapshot: &RenderSnapshot,
    sampler: &mut ClipSampler,
    plan: &PrefetchPlan,
    scratch: &mut PrefetchScratch,
) -> Option<(VideoSource, u64, DecoderLane)> {
    plan.fill_times(&mut scratch.times);
    for seen in scratch.seen_per_source.values_mut() {
        seen.clear();
    }
    if scratch.seen_per_source.len() > snapshot.videos.len().saturating_mul(2).max(16) {
        scratch.seen_per_source.clear();
    }
    for &time_us in &scratch.times {
        for (video, frame, lane) in upcoming_frames(snapshot, sampler, time_us) {
            let seen = scratch
                .seen_per_source
                .entry(Arc::as_ptr(&video.playback))
                .or_default();
            seen.insert(frame);
            if seen.len() > video.cache.ring_capacity() * 3 / 4 {
                return None;
            }
            if video.cache.get(frame).is_none() {
                return Some((video, frame, lane));
            }
        }
    }
    None
}

fn warm_next_keyframe(state: &EngineState, snapshot: &RenderSnapshot) -> bool {
    for video in snapshot.videos.values() {
        if state.current_playback_state() != PlaybackState::Stopped
            || state.skim_active.load(Ordering::Acquire)
            || state.is_asset_skim_active()
        {
            return false;
        }
        let capacity = video.cache.keyframe_capacity();
        if video.cache.keyframe_count() >= capacity {
            continue;
        }
        let Ok(mut scrub) = video.scrub.try_lock() else {
            continue;
        };
        let missing = scrub
            .sampled_keyframe_targets(capacity)
            .into_iter()
            .find(|&keyframe| !video.cache.has_keyframe(keyframe));
        if let Some(keyframe) = missing
            && scrub.decode_keyframe_only(keyframe).is_ok()
        {
            return true;
        }
    }
    false
}

fn spawn_decode_prefetch_loop(state: Arc<EngineState>) {
    std::thread::Builder::new()
        .name("vel-decode-prefetch".to_string())
        .spawn(move || {
            let mut sampler = ClipSampler::default();
            let mut scratch = PrefetchScratch::default();
            let mut wake_seq = 0u64;
            let mut last_skim_gen = 0u64;
            let mut last_skim_change_at = Instant::now();
            let mut last_release_check = Instant::now();

            while !state.shutdown.load(Ordering::Acquire) {
                let abort_snap = state.decode_abort_epoch.load(Ordering::Acquire);
                let skim_gen = state.skim_generation.load(Ordering::Acquire);
                if skim_gen != last_skim_gen {
                    last_skim_gen = skim_gen;
                    last_skim_change_at = Instant::now();
                }
                let skim_active = state.skim_active.load(Ordering::Acquire);
                let is_asset_skim = state.is_asset_skim_active();
                let rate = state.current_playback_rate();
                let playback_state = state.current_playback_state();
                let Some(snapshot) = state.render_snapshot() else {
                    return;
                };
                let frame_us = snapshot.project.meta.fps.frame_duration_us().max(1) as i64;

                let plan = if is_asset_skim {
                    state.wait_prefetch(&mut wake_seq, Duration::from_millis(25));
                    continue;
                } else {
                    match playback_state {
                        PlaybackState::Playing if plays_exact_frames(rate) => PrefetchPlan {
                            origin_us: state.latest_seek_us.load(Ordering::Acquire),
                            step_us: (frame_us as f64 * f64::from(rate)) as i64,
                            steps: PLAYBACK_LOOKAHEAD_FRAMES,
                            backward_steps: 0,
                        },
                        PlaybackState::Stopped if skim_active => {
                            let settled_for = last_skim_change_at.elapsed();
                            if settled_for < SKIM_SETTLE_TIME {
                                state.wait_prefetch(&mut wake_seq, SKIM_SETTLE_TIME - settled_for);
                                continue;
                            }
                            PrefetchPlan {
                                origin_us: state.skim_us.load(Ordering::Acquire),
                                step_us: frame_us,
                                steps: PAUSED_LOOKAHEAD_FRAMES,
                                backward_steps: SKIM_BACKWARD_FRAMES,
                            }
                        }
                        PlaybackState::Stopped => PrefetchPlan {
                            origin_us: state.latest_seek_us.load(Ordering::Acquire),
                            step_us: frame_us,
                            steps: PAUSED_LOOKAHEAD_FRAMES,
                            backward_steps: 0,
                        },
                        PlaybackState::Playing | PlaybackState::Scrubbing => {
                            state.wait_prefetch(&mut wake_seq, Duration::from_millis(12));
                            continue;
                        }
                    }
                };

                if let Some((video, frame, lane)) =
                    next_missing_frame(&snapshot, &mut sampler, &plan, &mut scratch)
                {
                    let Ok(mut decoder) = video.decoder(lane).try_lock() else {
                        state.wait_prefetch(&mut wake_seq, Duration::from_millis(2));
                        continue;
                    };
                    let (epoch, expected) = if skim_active {
                        (&state.skim_generation, skim_gen)
                    } else {
                        (&*state.decode_abort_epoch, abort_snap)
                    };
                    let decoded = decoder.decode_nv12_arc_at_interruptible(frame, epoch, expected);
                    drop(decoder);
                    if decoded.is_err() {
                        state.wait_prefetch(&mut wake_seq, Duration::from_millis(4));
                    } else if skim_active {
                        state.refresh_preview();
                    }
                    continue;
                }

                let is_idle = playback_state == PlaybackState::Stopped && !skim_active;
                if is_idle && warm_next_keyframe(&state, &snapshot) {
                    continue;
                }
                if is_idle
                    && snapshot.videos.len() > MAX_IDLE_OPEN_SOURCES
                    && last_release_check.elapsed() >= IDLE_RELEASE_AFTER
                {
                    last_release_check = Instant::now();
                    for video in snapshot.videos.values() {
                        video.release_if_idle(IDLE_RELEASE_AFTER);
                    }
                }
                let idle_wait = if is_idle { 90 } else { 3 };
                state.wait_prefetch(&mut wake_seq, Duration::from_millis(idle_wait));
            }
        })
        .ok();
}

fn save_pending_changes(state: &EngineState) -> Result<(), String> {
    let job = state
        .session
        .lock()
        .ok()
        .and_then(|mut session| session.take_checkpoint_job());
    let Some(job) = job else {
        return Ok(());
    };
    let outcome = job.write();
    let cache_bytes = state.session.lock().ok().and_then(|mut session| {
        session.finish_checkpoint(&job, &outcome);
        session.bundle.as_ref()?.db.total_cache_bytes().ok()
    });
    if let Some(bytes) = cache_bytes {
        state.cached_render_bytes.store(bytes, Ordering::Release);
    }
    outcome.map_err(|err| err.to_string())?;
    state
        .last_saved_unix_ms
        .store(crate::recovery::now_unix_ms(), Ordering::Release);
    write_due_backup(state, &job);
    Ok(())
}

fn write_due_backup(state: &EngineState, job: &CheckpointJob) {
    let prefs = crate::preferences::load_preferences(&state.dirs);
    let interval_secs = u64::from(prefs.auto_backup_minutes.max(1)) * 60;
    let now_secs = crate::recovery::now_unix_secs();
    let is_due = state.session.lock().is_ok_and(|mut session| {
        session
            .bundle
            .as_mut()
            .is_some_and(|bundle| bundle.claim_due_backup(now_secs, interval_secs))
    });
    if is_due {
        let _ = write_rolling_backup(&job.paths, &job.project, now_secs, MAX_BACKUPS);
    }
}

fn spawn_persistence_loop(state: Arc<EngineState>) {
    std::thread::Builder::new()
        .name("vel-persist".to_string())
        .spawn(move || {
            let mut wake_seq = 0u64;
            let mut last_recorded = None;
            let mut was_failing = false;
            while !state.shutdown.load(Ordering::Acquire) {
                state
                    .wake_persist
                    .wait(&mut wake_seq, Duration::from_secs(5));
                if state.shutdown.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(SAVE_COALESCE_TIME);
                if state.shutdown.load(Ordering::Acquire) {
                    return;
                }
                match save_pending_changes(&state) {
                    Ok(()) => was_failing = false,
                    Err(reason) => {
                        if !was_failing {
                            state.events.emit(EngineEvent::Diagnostic(
                                EngineDiagnostic::project_save_failed(reason),
                            ));
                        }
                        was_failing = true;
                    }
                }

                let playhead_us = state.latest_seek_us.load(Ordering::Acquire);
                let active = state.session.lock().ok().and_then(|session| {
                    let bundle = session.bundle.as_ref()?;
                    Some((
                        bundle.paths.root.to_string_lossy().to_string(),
                        session.project.meta.name.clone(),
                        session.project.last_seq,
                        playhead_us,
                    ))
                });
                if active != last_recorded {
                    if let Some((path, name, last_seq, playhead_us)) = &active {
                        crate::recovery::mark_session_active(
                            &state.dirs,
                            path,
                            name,
                            *last_seq,
                            *playhead_us,
                        );
                    }
                    last_recorded = active;
                }
            }
        })
        .ok();
}

fn spawn_audio_feeder_loop(state: Arc<EngineState>) {
    std::thread::Builder::new()
        .name("vel-cpal-mixer".to_string())
        .spawn(move || {
            let shared_clock = Arc::clone(&state.audio_clock);
            let shared_playing = Arc::clone(&state.audio_playing);
            let shared_muted = Arc::clone(&state.master_muted);
            let shared_gain = Arc::clone(&state.master_gain_bits);
            let initial_pref = state.current_preferred_audio_device();

            let state_hook = Arc::clone(&state);
            let device_hook: vel_audio::DeviceEventHook = Arc::new(move || {
                state_hook.notify_audio();
            });
            let audio_ring_cap: usize = 48_000 * 2;
            let mut engine = AudioPlaybackEngine::create_with_device(
                shared_clock,
                shared_playing,
                shared_muted,
                shared_gain,
                vel_audio::AudioStreamSpec {
                    sample_rate: MIX_SAMPLE_RATE,
                    channels: 2,
                    capacity_samples: audio_ring_cap,
                    preferred_device_id: initial_pref.as_deref(),
                    device_event_hook: Some(device_hook),
                },
            );
            let mut reconnect_count = 0u64;
            state.update_audio_output_status(engine.active_output(), reconnect_count);
            let _ = state.audio_meter.set(Arc::clone(&engine.meter));

            let mut mixer = TimelineMixer::default();
            let mut mix_buf = Vec::with_capacity(MIX_CHUNK_FRAMES * 2);
            let mut feeder_cursor = 0u64;
            let mut last_flush_epoch = u64::MAX;
            let mut waiting_flush_since: Option<Instant> = None;
            let mut last_scrub_gen = u64::MAX;
            let mut last_scrub_pos_us = u64::MAX;
            let mut last_scrub_pushed_at = Instant::now() - Duration::from_secs(1);
            let mut scrub_audio_until: Option<Instant> = None;
            let mut was_asset_skim = false;
            let mut was_interactive_scrub = false;
            let mut last_asset_skim_gen = u64::MAX;
            let mut last_asset_skim_pos_us = u64::MAX;
            let mut last_asset_skim_id: Option<vel_schema::EntityId> = None;
            let mut audio_wake_seq = 0u64;
            let mut seen_reconnect_epoch = state.audio_reconnect_epoch.load(Ordering::Acquire);
            let mut last_observed_default_id = default_output_device_id().map(|(id, _)| id);
            let mut last_device_poll = Instant::now();
            let mut last_offline_retry = Instant::now() - Duration::from_secs(2);
            let mut offline_clock_tick: Option<Instant> = None;

            while !state.shutdown.load(Ordering::Acquire) {
                let req_reconnect = state.audio_reconnect_epoch.load(Ordering::Acquire);
                if req_reconnect != seen_reconnect_epoch {
                    offline_clock_tick = None;
                    let preferred = state.current_preferred_audio_device();
                    let was_playing_now = state.current_playback_state() == PlaybackState::Playing;
                    let resume_pos_us = if was_playing_now {
                        state.audio_clock.position_us()
                    } else {
                        state.latest_seek_us.load(Ordering::Acquire)
                    };
                    engine.set_playing(false);
                    let info = engine.rebuild_output(preferred.as_deref());
                    state.audio_clock.seek_us(resume_pos_us);
                    state.invalidate_audio_prime();
                    feeder_cursor = us_to_mix_frame(resume_pos_us);
                    last_flush_epoch = state.audio_flush_epoch.load(Ordering::Acquire);
                    waiting_flush_since = None;
                    scrub_audio_until = None;
                    reconnect_count = reconnect_count.saturating_add(1);
                    state.update_audio_output_status(&info, reconnect_count);
                    seen_reconnect_epoch = req_reconnect;
                    state
                        .audio_reconnect_done_epoch
                        .store(req_reconnect, Ordering::Release);
                    last_observed_default_id = default_output_device_id().map(|(id, _)| id);
                    last_device_poll = Instant::now();
                    if !info.hardware_active && was_playing_now {
                        let _ = state.set_playback_state(PlaybackState::Stopped);
                    }
                    state
                        .events
                        .emit(EngineEvent::AudioDeviceChanged(AudioDeviceChangedEvent {
                            device_name: info.device_name.clone(),
                            sample_rate: info.sample_rate,
                            channels: info.channels,
                            paused_for_safety: !info.hardware_active && was_playing_now,
                            reason: "manual_reconnect".to_string(),
                            hardware_active: info.hardware_active,
                        }));
                } else {
                    let stream_lost = engine.take_stream_lost();
                    let route_changed = engine.take_route_changed();
                    let mut default_changed = false;
                    let mut preferred_reappeared = false;
                    let mut offline_recover = false;
                    let preferred = state.current_preferred_audio_device();
                    let policy = state.current_audio_policy();

                    if last_device_poll.elapsed() >= Duration::from_millis(600) {
                        last_device_poll = Instant::now();
                        let polled = default_output_device_id().map(|(id, _)| id);
                        if polled != last_observed_default_id {
                            last_observed_default_id = polled.clone();
                            default_changed = true;
                        }
                        if let Some(pref_id) = preferred.as_deref()
                            && engine.active_output().used_fallback_default
                            && has_output_device_id(pref_id)
                        {
                            preferred_reappeared = true;
                        }
                        if !engine.has_hardware_output()
                            && policy != AudioDeviceChangePolicy::ManualReconnect
                            && polled.is_some()
                            && last_offline_retry.elapsed() >= Duration::from_millis(1200)
                        {
                            last_offline_retry = Instant::now();
                            offline_recover = true;
                        }
                    }

                    let following_default = preferred.is_none();
                    let needs_switch = stream_lost
                        || preferred_reappeared
                        || offline_recover
                        || (following_default && (route_changed || default_changed));

                    if needs_switch {
                        let was_playing_now =
                            state.current_playback_state() == PlaybackState::Playing;
                        let current_pos_us = if was_playing_now {
                            state.audio_clock.position_us()
                        } else {
                            state.latest_seek_us.load(Ordering::Acquire)
                        };

                        match policy {
                            AudioDeviceChangePolicy::ManualReconnect => {
                                if stream_lost {
                                    if was_playing_now {
                                        let _ = state.set_playback_state(PlaybackState::Stopped);
                                    }
                                    let info = engine.drop_hardware_stream();
                                    state.invalidate_audio_prime();
                                    scrub_audio_until = None;
                                    state.update_audio_output_status(&info, reconnect_count);
                                    state.events.emit(EngineEvent::AudioDeviceChanged(
                                        AudioDeviceChangedEvent {
                                            device_name: info.device_name,
                                            sample_rate: info.sample_rate,
                                            channels: info.channels,
                                            paused_for_safety: was_playing_now,
                                            reason: "device_disconnected".to_string(),
                                            hardware_active: false,
                                        },
                                    ));
                                }
                            }
                            AudioDeviceChangePolicy::AutoSwitchAndPause
                            | AudioDeviceChangePolicy::AutoSwitchContinue => {
                                let should_pause = policy
                                    == AudioDeviceChangePolicy::AutoSwitchAndPause
                                    && was_playing_now;
                                if should_pause {
                                    let _ = state.set_playback_state(PlaybackState::Stopped);
                                }
                                offline_clock_tick = None;
                                engine.set_playing(false);
                                let info = engine.rebuild_output(preferred.as_deref());
                                state.audio_clock.seek_us(current_pos_us);
                                state.invalidate_audio_prime();
                                feeder_cursor = us_to_mix_frame(current_pos_us);
                                last_flush_epoch = state.audio_flush_epoch.load(Ordering::Acquire);
                                waiting_flush_since = None;
                                scrub_audio_until = None;
                                reconnect_count = reconnect_count.saturating_add(1);
                                state.update_audio_output_status(&info, reconnect_count);
                                let paused_for_safety =
                                    should_pause || (!info.hardware_active && was_playing_now);
                                if !info.hardware_active && was_playing_now {
                                    let _ = state.set_playback_state(PlaybackState::Stopped);
                                }
                                state.events.emit(EngineEvent::AudioDeviceChanged(
                                    AudioDeviceChangedEvent {
                                        device_name: info.device_name,
                                        sample_rate: info.sample_rate,
                                        channels: info.channels,
                                        paused_for_safety,
                                        reason: if stream_lost {
                                            "device_disconnected"
                                        } else {
                                            "default_changed"
                                        }
                                        .to_string(),
                                        hardware_active: info.hardware_active,
                                    },
                                ));
                            }
                        }
                    }
                }

                if let Some((asset_id, asset_pos_us)) = state.current_asset_skim() {
                    offline_clock_tick = None;
                    engine.set_playing(false);
                    state.invalidate_audio_prime();
                    last_flush_epoch = u64::MAX;
                    was_interactive_scrub = false;
                    let switched =
                        !was_asset_skim || last_asset_skim_id.as_ref() != Some(&asset_id);
                    if switched {
                        engine.set_scrub_audio_active(false);
                        scrub_audio_until = None;
                        if engine.producer.slots() + 64 < audio_ring_cap {
                            flush_audio_ring_sync(
                                &engine,
                                &state,
                                &mut audio_wake_seq,
                                Duration::from_millis(20),
                            );
                        }
                        was_asset_skim = true;
                        last_asset_skim_id = Some(asset_id.clone());
                        last_asset_skim_gen = u64::MAX;
                        last_asset_skim_pos_us = u64::MAX;
                    }
                    let asset_gen = state.skim_asset_generation.load(Ordering::Acquire);
                    let should_emit = asset_gen != last_asset_skim_gen
                        && asset_pos_us.abs_diff(last_asset_skim_pos_us) >= 4_000
                        && last_scrub_pushed_at.elapsed() >= Duration::from_millis(24);
                    if should_emit {
                        let grain = state.audio_snapshot().and_then(|(_, sources)| {
                            let pcm = sources.get(&asset_id)?;
                            (!pcm.is_empty()).then(|| {
                                sample_asset_scrub_grain(pcm, asset_pos_us, SCRUB_GRAIN_FRAMES)
                            })
                        });
                        if let Some(grain) = grain {
                            if engine.producer.slots() + 64 < audio_ring_cap {
                                flush_audio_ring_sync(
                                    &engine,
                                    &state,
                                    &mut audio_wake_seq,
                                    Duration::from_millis(12),
                                );
                            }
                            engine.push_interleaved(&grain);
                            engine.set_scrub_audio_active(true);
                            scrub_audio_until = Some(Instant::now() + Duration::from_millis(64));
                        } else {
                            engine.set_scrub_audio_active(false);
                            scrub_audio_until = None;
                        }
                        last_asset_skim_gen = asset_gen;
                        last_asset_skim_pos_us = asset_pos_us;
                        last_scrub_pushed_at = Instant::now();
                    }
                    if scrub_audio_until.is_some_and(|t| Instant::now() >= t) {
                        engine.set_scrub_audio_active(false);
                        scrub_audio_until = None;
                    }
                    state.wait_audio(&mut audio_wake_seq, Duration::from_millis(3));
                    continue;
                } else if was_asset_skim {
                    was_asset_skim = false;
                    last_asset_skim_id = None;
                    last_asset_skim_gen = u64::MAX;
                    last_asset_skim_pos_us = u64::MAX;
                    engine.set_scrub_audio_active(false);
                    scrub_audio_until = None;
                    state.invalidate_audio_prime();
                    last_flush_epoch = u64::MAX;
                    if engine.producer.slots() + 64 < audio_ring_cap {
                        engine.request_flush();
                    }
                }

                let playback_state = state.current_playback_state();
                let rate = state.current_playback_rate();
                let is_normal_1x = (rate - 1.0).abs() < 0.01;
                let is_playing = playback_state == PlaybackState::Playing;
                let is_playing_1x = is_playing && is_normal_1x;
                let flush_epoch = state.audio_flush_epoch.load(Ordering::Acquire);

                if is_playing_1x {
                    was_interactive_scrub = false;
                    engine.set_scrub_audio_active(false);
                    scrub_audio_until = None;
                    let consumed_primed = state.audio_primed_us.swap(u64::MAX, Ordering::AcqRel);
                    if consumed_primed != u64::MAX && flush_epoch == last_flush_epoch {
                        feeder_cursor = state.audio_primed_cursor.load(Ordering::Acquire);
                        waiting_flush_since = None;
                    } else if flush_epoch != last_flush_epoch {
                        feeder_cursor = us_to_mix_frame(state.audio_clock.position_us());
                        last_flush_epoch = flush_epoch;
                        if engine.producer.slots() + 64 >= audio_ring_cap {
                            waiting_flush_since = None;
                        } else {
                            engine.set_playing(false);
                            engine.request_flush();
                            waiting_flush_since = Some(Instant::now());
                        }
                    }

                    if let Some(started) = waiting_flush_since {
                        if !engine.is_flush_complete()
                            && started.elapsed() < Duration::from_millis(40)
                        {
                            state.wait_audio(&mut audio_wake_seq, Duration::from_millis(1));
                            continue;
                        }
                        feeder_cursor = us_to_mix_frame(state.audio_clock.position_us());
                        waiting_flush_since = None;
                    }

                    let pos_us = state.audio_clock.position_us();
                    feeder_cursor = feeder_cursor.max(us_to_mix_frame(pos_us));
                    if let Some((project, sources)) = state.audio_snapshot() {
                        let end_us = project.playback_end_us();
                        let looped = state.loop_range.lock().ok().and_then(|r| *r);
                        if let Some(range) = looped {
                            if pos_us >= range.end_us && range.end_us > range.start_us {
                                state.record_seek(range.start_us, state.current_playback_quality());
                                state.wait_audio(&mut audio_wake_seq, Duration::from_millis(1));
                                continue;
                            }
                        } else if end_us == 0 || pos_us >= end_us.saturating_add(END_STOP_GRACE_US)
                        {
                            engine.set_playing(false);
                            state.set_playback_state(PlaybackState::Stopped);
                            state.record_seek(end_us, state.current_playback_quality());
                            state.wait_audio(&mut audio_wake_seq, Duration::from_millis(4));
                            continue;
                        }

                        if !engine.has_hardware_output() {
                            let step_frames = offline_step_frames(
                                &mut offline_clock_tick,
                                Instant::now(),
                                MIX_SAMPLE_RATE,
                            );
                            if step_frames > 0 {
                                let mix_frames = (step_frames as usize).min(MIX_CHUNK_FRAMES * 4);
                                mixer.mix_frames_into(
                                    &project,
                                    &sources,
                                    feeder_cursor,
                                    mix_frames,
                                    &mut mix_buf,
                                );
                                engine.meter.observe_block(&mix_buf, 2, MIX_SAMPLE_RATE);
                                if mixer.take_overload() {
                                    engine.meter.mark_clipped();
                                }
                                feeder_cursor = feeder_cursor.saturating_add(step_frames);
                                state.audio_clock.advance_frames(step_frames);
                                state
                                    .latest_seek_us
                                    .store(state.audio_clock.position_us(), Ordering::Release);
                            }
                            state.wait_audio(&mut audio_wake_seq, Duration::from_millis(16));
                            continue;
                        }
                        offline_clock_tick = None;

                        if engine.producer.slots() >= MIX_CHUNK_FRAMES * 4 {
                            for _ in 0..4 {
                                if engine.producer.slots() < MIX_CHUNK_FRAMES * 4 {
                                    break;
                                }
                                mixer.mix_frames_into(
                                    &project,
                                    &sources,
                                    feeder_cursor,
                                    MIX_CHUNK_FRAMES,
                                    &mut mix_buf,
                                );
                                engine.push_interleaved(&mix_buf);
                                if mixer.take_overload() {
                                    engine.meter.mark_clipped();
                                }
                                feeder_cursor =
                                    feeder_cursor.saturating_add(MIX_CHUNK_FRAMES as u64);
                            }
                        }
                    }

                    if state.current_playback_state() == PlaybackState::Playing
                        && (state.current_playback_rate() - 1.0).abs() < 0.01
                    {
                        engine.set_playing(true);
                    }
                    state.wait_audio(&mut audio_wake_seq, Duration::from_millis(3));
                    continue;
                }

                offline_clock_tick = None;
                engine.set_playing(false);

                let is_shuttle = is_playing && !is_normal_1x;
                let skim_active = !is_playing && state.skim_active.load(Ordering::Acquire);
                let interactive =
                    playback_state == PlaybackState::Scrubbing || skim_active || is_shuttle;
                if interactive {
                    if !was_interactive_scrub {
                        if engine.producer.slots() + 64 < audio_ring_cap {
                            flush_audio_ring_sync(
                                &engine,
                                &state,
                                &mut audio_wake_seq,
                                Duration::from_millis(20),
                            );
                        }
                        was_interactive_scrub = true;
                    }
                    state.invalidate_audio_prime();
                    last_flush_epoch = u64::MAX;
                    let active_pos = if skim_active {
                        state.skim_us.load(Ordering::Acquire)
                    } else {
                        state.latest_seek_us.load(Ordering::Acquire)
                    };
                    let cur_gen = state.seek_generation.load(Ordering::Acquire);
                    let min_interval_ms = if is_shuttle { 44 } else { 24 };
                    let should_emit = if is_shuttle {
                        active_pos.abs_diff(last_scrub_pos_us) >= 16_000
                            && last_scrub_pushed_at.elapsed()
                                >= Duration::from_millis(min_interval_ms)
                    } else {
                        cur_gen != last_scrub_gen
                            && active_pos.abs_diff(last_scrub_pos_us) >= 4_000
                            && last_scrub_pushed_at.elapsed()
                                >= Duration::from_millis(min_interval_ms)
                    };
                    if should_emit {
                        if let Some((project, sources)) = state.audio_snapshot() {
                            mixer.mix_frames_into(
                                &project,
                                &sources,
                                us_to_mix_frame(active_pos),
                                SCRUB_GRAIN_FRAMES,
                                &mut mix_buf,
                            );
                            apply_scrub_envelope(&mut mix_buf, 2);
                            if engine.producer.slots() < mix_buf.len() {
                                flush_audio_ring_sync(
                                    &engine,
                                    &state,
                                    &mut audio_wake_seq,
                                    Duration::from_millis(12),
                                );
                            }
                            engine.push_interleaved(&mix_buf);
                            engine.set_scrub_audio_active(true);
                            scrub_audio_until = Some(Instant::now() + Duration::from_millis(64));
                        }
                        last_scrub_gen = cur_gen;
                        last_scrub_pos_us = active_pos;
                        last_scrub_pushed_at = Instant::now();
                    }
                } else {
                    was_interactive_scrub = false;
                    last_scrub_pos_us = u64::MAX;
                }

                if scrub_audio_until.is_some_and(|t| Instant::now() >= t)
                    || (!interactive && scrub_audio_until.is_some())
                {
                    engine.set_scrub_audio_active(false);
                    scrub_audio_until = None;
                }

                if playback_state == PlaybackState::Stopped
                    && engine.has_hardware_output()
                    && scrub_audio_until.is_none()
                    && (!skim_active || last_scrub_pushed_at.elapsed() >= Duration::from_millis(75))
                {
                    let target_us = if skim_active {
                        state.skim_us.load(Ordering::Acquire)
                    } else {
                        state.latest_seek_us.load(Ordering::Acquire)
                    };
                    if state.audio_primed_us.load(Ordering::Acquire) != target_us {
                        if engine.producer.slots() + 64 < audio_ring_cap {
                            engine.request_flush();
                            let flush_start = Instant::now();
                            while !engine.is_flush_complete()
                                && flush_start.elapsed() < Duration::from_millis(40)
                            {
                                if state.current_playback_state() != PlaybackState::Stopped {
                                    break;
                                }
                                state.wait_audio(&mut audio_wake_seq, Duration::from_millis(1));
                            }
                        }
                        let still_target = if skim_active {
                            state.skim_active.load(Ordering::Acquire)
                                && state.skim_us.load(Ordering::Acquire) == target_us
                        } else {
                            !state.skim_active.load(Ordering::Acquire)
                                && state.latest_seek_us.load(Ordering::Acquire) == target_us
                        };
                        if state.current_playback_state() == PlaybackState::Stopped
                            && still_target
                            && engine.producer.slots() + 64 >= audio_ring_cap
                        {
                            let mut prime_cursor = us_to_mix_frame(target_us);
                            if let Some((project, sources)) = state.audio_snapshot() {
                                for _ in 0..PRIMED_CHUNKS {
                                    mixer.mix_frames_into(
                                        &project,
                                        &sources,
                                        prime_cursor,
                                        MIX_CHUNK_FRAMES,
                                        &mut mix_buf,
                                    );
                                    engine.push_interleaved(&mix_buf);
                                    prime_cursor =
                                        prime_cursor.saturating_add(MIX_CHUNK_FRAMES as u64);
                                }
                            }
                            let still_valid = if skim_active {
                                state.skim_active.load(Ordering::Acquire)
                                    && state.skim_us.load(Ordering::Acquire) == target_us
                            } else {
                                !state.skim_active.load(Ordering::Acquire)
                                    && state.latest_seek_us.load(Ordering::Acquire) == target_us
                            };
                            if state.current_playback_state() == PlaybackState::Stopped
                                && still_valid
                            {
                                state
                                    .audio_primed_cursor
                                    .store(prime_cursor, Ordering::Release);
                                state.audio_primed_us.store(target_us, Ordering::Release);
                                last_flush_epoch = state.audio_flush_epoch.load(Ordering::Acquire);
                            }
                        }
                    }
                }

                let idle_wait = if interactive || scrub_audio_until.is_some() {
                    Duration::from_millis(3)
                } else {
                    Duration::from_millis(24)
                };
                state.wait_audio(&mut audio_wake_seq, idle_wait);
            }
        })
        .ok();
}

fn flush_audio_ring_sync(
    engine: &AudioPlaybackEngine,
    state: &EngineState,
    wake_seq: &mut u64,
    budget: Duration,
) {
    engine.request_flush();
    let flush_start = Instant::now();
    while !engine.is_flush_complete() && flush_start.elapsed() < budget {
        state.wait_audio(wake_seq, Duration::from_millis(1));
    }
}

pub fn sample_asset_scrub_grain(pcm: &[f32], pos_us: TimeUs, frames: usize) -> Vec<f32> {
    let mut grain = vec![0.0f32; frames.saturating_mul(2)];
    let usable_len = pcm.len() & !1;
    let start_sample = (us_to_mix_frame(pos_us) as usize).saturating_mul(2);
    if start_sample < usable_len {
        let avail = (usable_len - start_sample).min(grain.len());
        for (dst, &src) in grain[..avail]
            .iter_mut()
            .zip(&pcm[start_sample..start_sample + avail])
        {
            *dst = if src.is_finite() { src } else { 0.0 };
        }
    }
    apply_scrub_envelope(&mut grain, 2);
    grain
}

fn apply_scrub_envelope(interleaved: &mut [f32], channels: usize) {
    let ch = channels.max(1);
    let frames = interleaved.len() / ch;
    if frames < 8 {
        return;
    }
    let fade_in = (frames / 8).clamp(16, 240);
    let fade_out = (frames / 4).clamp(24, 480);
    for i in 0..frames {
        let mut env = 1.0f32;
        if i < fade_in {
            let t = i as f32 / fade_in as f32;
            env = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        } else if i + fade_out >= frames {
            let rem = frames - 1 - i;
            let t = rem as f32 / fade_out as f32;
            env = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        }
        let base = i * ch;
        for c in 0..ch {
            interleaved[base + c] *= env;
        }
    }
}

fn offline_step_frames(tick: &mut Option<Instant>, now: Instant, sample_rate: u32) -> u64 {
    let rate = u128::from(sample_rate.max(1));
    let Some(prev) = *tick else {
        *tick = Some(now);
        return 0;
    };
    let clamped_prev = match now.checked_duration_since(prev) {
        Some(elapsed) if elapsed > Duration::from_millis(100) => {
            now.checked_sub(Duration::from_millis(100)).unwrap_or(prev)
        }
        Some(_) => prev,
        None => {
            *tick = Some(now);
            return 0;
        }
    };
    let elapsed_ns = now.duration_since(clamped_prev).as_nanos();
    let frames = (elapsed_ns * rate / 1_000_000_000) as u64;
    if frames > 0 {
        let consumed_ns = (u128::from(frames) * 1_000_000_000 / rate) as u64;
        *tick = Some(clamped_prev + Duration::from_nanos(consumed_ns));
    }
    frames
}

fn plays_exact_frames(rate: f32) -> bool {
    rate > 0.0 && rate <= MAX_EXACT_PLAYBACK_RATE
}

fn time_until_next_frame(position_us: TimeUs, fps: Rational, rate: f32) -> Duration {
    let abs_rate = if rate.is_finite() {
        rate.abs().max(0.1)
    } else {
        1.0
    };
    let frame_idx = fps.us_to_frame_index(position_us);
    let delta_us = if rate.is_finite() && rate < 0.0 {
        let cur_us = fps.frames_to_us(frame_idx);
        if position_us > cur_us {
            position_us - cur_us
        } else {
            fps.frame_duration_us()
        }
    } else {
        let next_us = fps.frames_to_us(frame_idx.saturating_add(1));
        next_us.saturating_sub(position_us)
    };
    let remaining = delta_us as f64 / f64::from(abs_rate);
    Duration::from_micros((remaining as u64).clamp(500, 8_000))
}

fn run_video_loop(state: Arc<EngineState>, ctx: Arc<GpuContext>, mut presenter: SurfacePresenter) {
    let mut compositor = Compositor::new(Arc::clone(&ctx));
    compositor.graph().enable_gpu_timing();
    let mut last_stage = (StageStyle::default(), StageView::default());
    let mut last_had_frame = false;
    let mut last_gen = u64::MAX;
    let mut last_canvas = (0u32, 0u32);
    let mut last_fps = Rational::FPS_60;
    let mut last_frame: Option<u64> = None;
    let mut last_playing_us: TimeUs = 0;
    let mut was_playing = false;
    let mut pending_refine_at: Option<Instant> = None;
    let mut video_wake_seq = 0u64;
    let mut last_bounds = ViewportBounds {
        x: -1.0,
        y: -1.0,
        width: 0.0,
        height: 0.0,
        device_pixel_ratio: 1.0,
    };
    let mut last_tick = Instant::now();

    while !state.shutdown.load(Ordering::Acquire) {
        let now = Instant::now();
        let dt_us = now.duration_since(last_tick).as_micros().min(100_000) as u64;
        last_tick = now;

        let current_gen = state.seek_generation.load(Ordering::Acquire);
        let gen_changed = current_gen != last_gen;
        let playback_state = state.current_playback_state();
        let asset_skim = state.current_asset_skim();
        let is_playing = playback_state == PlaybackState::Playing && asset_skim.is_none();
        let rate = state.current_playback_rate();
        let is_normal_1x = (rate - 1.0).abs() < 0.01;

        if is_playing {
            pending_refine_at = None;
            if !was_playing || gen_changed {
                last_playing_us = if is_normal_1x {
                    state.audio_clock.position_us()
                } else {
                    state.latest_seek_us.load(Ordering::Acquire)
                };
                last_frame = None;
            }
            if is_normal_1x {
                last_playing_us = state
                    .audio_clock
                    .interpolated_position_us()
                    .max(last_playing_us);
            } else if rate.is_finite() {
                let delta_us = (dt_us as f64 * f64::from(rate)).round() as i64;
                last_playing_us = last_playing_us.saturating_add_signed(delta_us);
                state.audio_clock.seek_us(last_playing_us);
            }
            state
                .latest_seek_us
                .store(last_playing_us, Ordering::Release);
        } else {
            last_frame = None;
        }
        was_playing = is_playing;

        let bounds = state
            .viewport_bounds
            .lock()
            .map(|b| *b)
            .unwrap_or(last_bounds);
        let (surf_w, surf_h) = state.surface_size.lock().map(|s| *s).unwrap_or((1440, 900));

        let stage = state.stage.lock().map_or(last_stage, |stage| *stage);
        let bounds_changed = bounds != last_bounds || stage != last_stage;
        if stage != last_stage {
            presenter.set_stage(stage.0, stage.1);
            last_stage = stage;
        }
        if let Some(gpu_us) = compositor.graph().poll_gpu_time_us()
            && gpu_us.is_finite()
            && gpu_us >= 0.0
        {
            state.frame_time_us.store(gpu_us as u64, Ordering::Release);
        }
        let current_frame = is_playing.then(|| last_fps.us_to_frame_index(last_playing_us));
        let frame_advanced = is_playing && current_frame != last_frame;
        let refine_due = !is_playing && pending_refine_at.is_some_and(|t| now >= t);

        if (gen_changed || bounds_changed || frame_advanced || refine_due)
            && let Some(snapshot) = state.render_snapshot()
        {
            presenter.resize_surface(surf_w, surf_h);
            let canvas = snapshot.canvas();
            let fps = snapshot.project.meta.fps;
            last_fps = fps;
            let canvas_changed = canvas != last_canvas;
            if canvas_changed {
                state.update_seq_dims(canvas.0, canvas.1);
            }

            let skim_active =
                !is_playing && asset_skim.is_none() && state.skim_active.load(Ordering::Acquire);
            let is_any_skim = asset_skim.is_some() || skim_active;
            let is_dragging = playback_state == PlaybackState::Scrubbing;
            let quality = state.current_playback_quality();
            let is_draft = quality != PlaybackQuality::Full;
            let divisor = match quality {
                PlaybackQuality::Full => 1,
                PlaybackQuality::HalfDraft => 2,
                PlaybackQuality::QuarterDraft => 4,
            };
            let mode = if is_playing && plays_exact_frames(rate) {
                RenderMode::Playback { draft: is_draft }
            } else if is_playing || ((is_any_skim || is_dragging) && !refine_due) {
                RenderMode::Scrub
            } else {
                RenderMode::Still { draft: is_draft }
            };
            pending_refine_at =
                ((is_dragging || is_any_skim) && mode == RenderMode::Scrub).then(|| {
                    Instant::now()
                        + if is_any_skim {
                            SKIM_REFINE_DELAY
                        } else {
                            REFINE_DELAY
                        }
                });

            let time_us = if let Some((_, asset_us)) = &asset_skim {
                *asset_us
            } else if is_playing {
                let frame = fps.us_to_frame_index(last_playing_us);
                last_frame = Some(frame);
                fps.frames_to_us(frame)
            } else if skim_active {
                state.skim_us.load(Ordering::Acquire)
            } else {
                state.latest_seek_us.load(Ordering::Acquire)
            };
            let abort_snap = state.decode_abort_epoch.load(Ordering::Acquire);

            let outcome = if let Some((asset_id, _)) = asset_skim {
                match snapshot.videos.get(&asset_id) {
                    Some(video) => compositor.compose_asset_frame(
                        &asset_id,
                        video,
                        &snapshot.project.color_lut,
                        time_us,
                        mode != RenderMode::Scrub,
                        DecodeGuard {
                            epoch: &state.decode_abort_epoch,
                            expected: abort_snap,
                        },
                    ),
                    None => ComposeOutcome::Unchanged,
                }
            } else {
                let end_us = snapshot.project.playback_end_us();
                let is_at_end =
                    end_us > 0 && time_us >= end_us && time_us - end_us < fps.frame_duration_us();
                let has_rife = state
                    .active_engine
                    .lock()
                    .is_ok_and(|engine| *engine == VelocityEngine::RifeV4);
                compositor.compose(&ComposeRequest {
                    snapshot: &snapshot,
                    time_us: if is_at_end {
                        end_us.saturating_sub(1)
                    } else {
                        time_us
                    },
                    mode,
                    canvas,
                    fills_canvas: snapshot.project.meta.output_aspect
                        == vel_schema::OutputAspect::Vertical9x16,
                    divisor,
                    guard: DecodeGuard {
                        epoch: &state.decode_abort_epoch,
                        expected: abort_snap,
                    },
                    rife: &|job| has_rife.then(|| state.rife_preview.poll(job)).flatten(),
                })
            };

            let needs_present = bounds_changed || canvas_changed;
            let present_status = match outcome {
                ComposeOutcome::Rendered => {
                    last_had_frame = true;
                    let status = present_output(&mut presenter, &bounds, &compositor, canvas);
                    state
                        .gpu_texture_bytes
                        .store(compositor.graph().texture_bytes(), Ordering::Release);
                    Some(status)
                }
                ComposeOutcome::Unchanged | ComposeOutcome::Aborted if needs_present => {
                    Some(if last_had_frame {
                        present_output(&mut presenter, &bounds, &compositor, canvas)
                    } else {
                        presenter.present_texture_view(&bounds, None, canvas.0, canvas.1)
                    })
                }
                ComposeOutcome::Unchanged | ComposeOutcome::Aborted => None,
                ComposeOutcome::Empty => {
                    if last_had_frame || needs_present || gen_changed {
                        last_had_frame = false;
                        compositor.forget_last_frame();
                        Some(presenter.present_texture_view(&bounds, None, canvas.0, canvas.1))
                    } else {
                        None
                    }
                }
            };

            if present_status == Some(PresentStatus::DeviceLost) {
                state
                    .events
                    .emit(EngineEvent::Diagnostic(EngineDiagnostic::gpu_fallback(
                        "GPU 드라이버 리셋이 감지되어 서피스를 복구했습니다.",
                    )));
            }

            if outcome != ComposeOutcome::Aborted {
                last_gen = current_gen;
            }
            last_bounds = bounds;
            last_canvas = canvas;

            let end_us = snapshot.project.playback_end_us();
            let looped = state.loop_range.lock().ok().and_then(|range| *range);
            if let Some(range) = looped.filter(|r| is_playing && r.end_us > r.start_us) {
                if rate > 0.0 && last_playing_us >= range.end_us {
                    state.record_seek(range.start_us, quality);
                } else if rate < 0.0 && last_playing_us <= range.start_us {
                    state.record_seek(range.end_us, quality);
                }
            } else if is_playing
                && rate > 0.0
                && last_playing_us >= end_us.saturating_add(END_STOP_GRACE_US)
            {
                state.set_playback_state(PlaybackState::Stopped);
                state.record_seek(end_us, quality);
            } else if is_playing && rate < 0.0 && last_playing_us == 0 {
                state.set_playback_state(PlaybackState::Stopped);
                state.record_seek(0, quality);
            }
        }

        let wait_dur = if is_playing {
            time_until_next_frame(last_playing_us, last_fps, rate)
        } else if let Some(refine_at) = pending_refine_at {
            refine_at
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(16))
        } else {
            Duration::from_millis(30)
        };
        if !wait_dur.is_zero() {
            state.wait_video(&mut video_wake_seq, wait_dur);
        }
    }
}

fn present_output(
    presenter: &mut SurfacePresenter,
    bounds: &ViewportBounds,
    compositor: &Compositor,
    canvas: (u32, u32),
) -> PresentStatus {
    let output = compositor.output();
    let frame = output
        .as_ref()
        .map(|(view, width, height)| (view, *width, *height));
    presenter.present_texture_view(bounds, frame, canvas.0, canvas.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_asset_scrub_grain_sanitizes_non_finite_and_odd_pcm() {
        let mut pcm = vec![0.25f32; 256];
        pcm[10] = f32::NAN;
        pcm[11] = f32::INFINITY;
        pcm[12] = f32::NEG_INFINITY;
        pcm.push(0.5);
        let grain = sample_asset_scrub_grain(&pcm, 0, 128);
        assert_eq!(grain.len(), 256);
        assert!(grain.iter().all(|s| s.is_finite()));
        assert_eq!(grain[10], 0.0);
        assert_eq!(grain[11], 0.0);
        assert_eq!(grain[12], 0.0);
    }

    #[test]
    fn prefetch_plan_handles_extreme_step_without_overflow() {
        let plan = PrefetchPlan {
            origin_us: 1_000_000,
            step_us: i64::MAX,
            steps: 3,
            backward_steps: 3,
        };
        let mut times = Vec::new();
        plan.fill_times(&mut times);
        assert_eq!(times.len(), 7);
        assert_eq!(times[0], 1_000_000);
    }

    #[test]
    fn time_until_next_frame_handles_reverse_max_and_nan() {
        let fwd = time_until_next_frame(1_000, Rational::FPS_60, 1.0);
        assert!(fwd >= Duration::from_micros(500) && fwd <= Duration::from_micros(8_000));
        let rev = time_until_next_frame(17_667, Rational::FPS_60, -1.0);
        assert_eq!(rev, Duration::from_micros(1_000));
        let max = time_until_next_frame(TimeUs::MAX, Rational::FPS_60, 1.0);
        assert_eq!(max, Duration::from_micros(500));
        let nan = time_until_next_frame(0, Rational::FPS_60, f32::NAN);
        assert_eq!(nan, Duration::from_micros(8_000));
    }

    #[test]
    fn offline_step_frames_tracks_realtime_and_ignores_spurious_wakeups() {
        let start = Instant::now();
        let mut tick = None;
        assert_eq!(offline_step_frames(&mut tick, start, 48_000), 0);

        let mut total = 0u64;
        for step in 1..=1_000u64 {
            let t = start + Duration::from_micros(step * 100);
            total += offline_step_frames(&mut tick, t, 48_000);
        }
        assert!((4_790..=4_810).contains(&total), "total={total}");

        let after_suspend = start + Duration::from_secs(10);
        let capped = offline_step_frames(&mut tick, after_suspend, 48_000);
        assert_eq!(capped, 4_800);
    }
}
