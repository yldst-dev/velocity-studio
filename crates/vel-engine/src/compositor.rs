use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use vel_gpu::{
    EvaluatedImpactState, FrameRenderParams, GpuContext, LayerPlacement, LinearRenderGraph,
    SpatialImpactContext, SubframeNv12, VelocityTimeLut, apply_spatial_velocity_impact,
    compute_aspect_fit_rect, compute_discontinuity_nv12, evaluate_impact_effects, flash_blur_gain,
    is_hard_scene_cut, subframe_blend_ratio,
};
use vel_media::{MediaError, Nv12Frame, StreamingVideoDecoder};
use vel_schema::{
    AnchorRole, Clip, EffectParams, EntityId, GameProfile, LayerBlendMode, LutConfig,
    MotionBlurConfig, ProjectSchema, TimeUs, Track, TrackKind, TransitionKind, VelocityConfig,
    VelocityEngine,
};

use crate::rife_worker::RifeJob;
use crate::state::{VideoSource, VideoSources};

const DRAFT_BLUR_SAMPLES: u32 = 8;
const PLAYBACK_BLUR_SAMPLES: u32 = 12;
const PHASE_SNAP: f32 = 0.01;
const REDUCED_FRAME_SLOTS: usize = 8;

#[derive(Clone)]
pub struct RenderSnapshot {
    pub project: Arc<ProjectSchema>,
    pub videos: Arc<VideoSources>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RenderMode {
    Scrub,
    Playback { draft: bool },
    Still { draft: bool },
    Export { blur_samples: u32, output_fps: f64 },
}

#[derive(Clone, Copy)]
pub struct DecodeGuard<'a> {
    pub epoch: &'a AtomicU64,
    pub expected: u64,
}

pub struct ComposeRequest<'a> {
    pub snapshot: &'a RenderSnapshot,
    pub time_us: TimeUs,
    pub mode: RenderMode,
    pub canvas: (u32, u32),
    pub fills_canvas: bool,
    pub divisor: u32,
    pub guard: DecodeGuard<'a>,
    pub rife: &'a dyn Fn(RifeJob) -> Option<Arc<Vec<u8>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeOutcome {
    Rendered,
    Unchanged,
    Empty,
    Aborted,
}

struct CachedLut {
    duration_us: TimeUs,
    source_in_us: TimeUs,
    velocity: VelocityConfig,
    lut: VelocityTimeLut,
}

#[derive(Default)]
pub struct ClipSampler {
    luts: HashMap<EntityId, CachedLut>,
}

#[derive(Debug, Clone, Copy)]
pub struct ClipSample {
    pub frame_a: u64,
    pub frame_b: u64,
    pub phase: f32,
    pub speed: f32,
}

impl ClipSampler {
    pub fn sample(&mut self, clip: &Clip, video: &VideoSource, time_us: TimeUs) -> ClipSample {
        let velocity = &clip.velocity;
        let is_current = self.luts.get(&clip.id).is_some_and(|cached| {
            cached.duration_us == clip.duration_us
                && cached.source_in_us == clip.source_in_us
                && cached.velocity == *velocity
        });
        if !is_current {
            if self.luts.len() >= 256 {
                self.luts.clear();
            }
            let lut = VelocityTimeLut::build(
                velocity,
                clip.duration_us,
                clip.source_in_us,
                video.timeline.fps(),
            );
            self.luts.insert(
                clip.id.clone(),
                CachedLut {
                    duration_us: clip.duration_us,
                    source_in_us: clip.source_in_us,
                    velocity: velocity.clone(),
                    lut,
                },
            );
        }
        let lut = &self.luts[&clip.id].lut;
        let offset_us = i128::from(time_us) - i128::from(clip.timeline_start_us);
        let inside_us = offset_us.clamp(0, i128::from(clip.duration_us));
        let sample = lut.sample(inside_us as TimeUs);
        let handle_us = (offset_us - inside_us) as f64 * f64::from(sample.instant_speed);
        let (frame, raw_phase) = video
            .timeline
            .locate((sample.source_time_us + handle_us).max(0.0));
        let frame_a = frame.min(video.last_frame());
        let frame_b = (frame_a + 1).min(video.last_frame());
        let plays_natively = !velocity.enabled || lut.is_unity();
        let phase = if frame_b == frame_a || plays_natively || raw_phase <= PHASE_SNAP {
            0.0
        } else if velocity.engine == VelocityEngine::Nearest {
            raw_phase.round()
        } else if raw_phase >= 1.0 - PHASE_SNAP {
            1.0
        } else {
            raw_phase
        };
        ClipSample {
            frame_a,
            frame_b,
            phase,
            speed: sample.instant_speed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TransitionMotion {
    opacity: f32,
    gain: f32,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
    rotation_rad: f32,
    crop_min_x: f32,
    crop_max_x: f32,
    smear_x: f32,
    smear_y: f32,
    radial_blur: f32,
    flash_white: f32,
    glitch: f32,
}

const AT_REST: TransitionMotion = TransitionMotion {
    opacity: 1.0,
    gain: 1.0,
    shift_x: 0.0,
    shift_y: 0.0,
    scale: 1.0,
    rotation_rad: 0.0,
    crop_min_x: 0.0,
    crop_max_x: 1.0,
    smear_x: 0.0,
    smear_y: 0.0,
    radial_blur: 0.0,
    flash_white: 0.0,
    glitch: 0.0,
};

fn transition_motion(
    kind: TransitionKind,
    progress: f32,
) -> (Option<TransitionMotion>, Option<TransitionMotion>) {
    let progress = progress.clamp(0.0, 1.0);
    let peak = 1.0 - (2.0 * progress - 1.0).abs();
    let smooth = progress * progress * (3.0 - 2.0 * progress);
    match kind {
        TransitionKind::CrossDissolve => (
            Some(AT_REST),
            Some(TransitionMotion {
                opacity: progress,
                ..AT_REST
            }),
        ),
        TransitionKind::DipToBlack => {
            let motion = Some(TransitionMotion {
                gain: (1.0 - peak).powf(2.2),
                ..AT_REST
            });
            if progress < 0.5 {
                (motion, None)
            } else {
                (None, motion)
            }
        }
        TransitionKind::DipToWhite => {
            let motion = Some(TransitionMotion {
                flash_white: peak.powf(1.8) * 1.6,
                ..AT_REST
            });
            if progress < 0.5 {
                (motion, None)
            } else {
                (None, motion)
            }
        }
        TransitionKind::FlashCut => {
            let motion = Some(TransitionMotion {
                gain: 1.0 + 0.45 * peak,
                scale: 1.0 + 0.08 * peak,
                radial_blur: 0.12 * peak,
                flash_white: peak.powf(2.2) * 1.4,
                ..AT_REST
            });
            if progress < 0.5 {
                (motion, None)
            } else {
                (None, motion)
            }
        }
        TransitionKind::WhipPan => {
            let smear_x = 6.0 * progress * (1.0 - progress) * 0.12;
            let motion = |shift_x| {
                Some(TransitionMotion {
                    shift_x,
                    smear_x,
                    ..AT_REST
                })
            };
            (motion(-smooth), motion(1.0 - smooth))
        }
        TransitionKind::WhipUp => {
            let smear_y = 6.0 * progress * (1.0 - progress) * 0.14;
            let motion = |shift_y| {
                Some(TransitionMotion {
                    shift_y,
                    smear_y,
                    ..AT_REST
                })
            };
            (motion(-smooth), motion(1.0 - smooth))
        }
        TransitionKind::ZoomIn => {
            if progress < 0.5 {
                let u = progress * 2.0;
                let e = u * u;
                (
                    Some(TransitionMotion {
                        scale: 1.0 + 1.25 * e,
                        radial_blur: 0.04 + 0.28 * e,
                        ..AT_REST
                    }),
                    None,
                )
            } else {
                let u = (progress - 0.5) * 2.0;
                let inv = (1.0 - u) * (1.0 - u);
                (
                    None,
                    Some(TransitionMotion {
                        scale: 1.0 - 0.45 * inv,
                        radial_blur: 0.04 + 0.28 * inv,
                        ..AT_REST
                    }),
                )
            }
        }
        TransitionKind::ZoomOut => {
            if progress < 0.5 {
                let u = progress * 2.0;
                let e = u * u;
                (
                    Some(TransitionMotion {
                        scale: 1.0 - 0.45 * e,
                        radial_blur: 0.04 + 0.28 * e,
                        ..AT_REST
                    }),
                    None,
                )
            } else {
                let u = (progress - 0.5) * 2.0;
                let inv = (1.0 - u) * (1.0 - u);
                (
                    None,
                    Some(TransitionMotion {
                        scale: 1.0 + 1.25 * inv,
                        radial_blur: 0.04 + 0.28 * inv,
                        ..AT_REST
                    }),
                )
            }
        }
        TransitionKind::SpinCut => {
            if progress < 0.5 {
                let u = progress * 2.0;
                let e = u * u;
                (
                    Some(TransitionMotion {
                        scale: 1.0 + 0.18 * e,
                        rotation_rad: e * std::f32::consts::FRAC_PI_2,
                        radial_blur: 0.04 + 0.26 * e,
                        ..AT_REST
                    }),
                    None,
                )
            } else {
                let u = (progress - 0.5) * 2.0;
                let inv = (1.0 - u) * (1.0 - u);
                (
                    None,
                    Some(TransitionMotion {
                        scale: 1.0 + 0.18 * inv,
                        rotation_rad: -inv * std::f32::consts::FRAC_PI_2,
                        radial_blur: 0.04 + 0.26 * inv,
                        ..AT_REST
                    }),
                )
            }
        }
        TransitionKind::GlitchCut => {
            let motion = Some(TransitionMotion {
                glitch: peak,
                ..AT_REST
            });
            if progress < 0.5 {
                (motion, None)
            } else {
                (None, motion)
            }
        }
        TransitionKind::ShutterCut => {
            let step = (progress * 6.0).floor() as u32;
            let motion = Some(TransitionMotion {
                gain: if step.is_multiple_of(2) { 0.0 } else { 1.0 },
                ..AT_REST
            });
            if progress < 0.5 {
                (motion, None)
            } else {
                (None, motion)
            }
        }
        TransitionKind::SlideLeft => (
            Some(TransitionMotion {
                shift_x: -smooth,
                ..AT_REST
            }),
            Some(TransitionMotion {
                shift_x: 1.0 - smooth,
                ..AT_REST
            }),
        ),
        TransitionKind::LinearWipe => (
            Some(AT_REST),
            Some(TransitionMotion {
                crop_max_x: smooth,
                ..AT_REST
            }),
        ),
        TransitionKind::SplitOpen => {
            let half = 0.5 * smooth;
            (
                Some(AT_REST),
                Some(TransitionMotion {
                    crop_min_x: 0.5 - half,
                    crop_max_x: 0.5 + half,
                    ..AT_REST
                }),
            )
        }
    }
}

struct VideoLayer<'p> {
    clip: &'p Clip,
    video: &'p VideoSource,
    motion: TransitionMotion,
}

impl VideoLayer<'_> {
    fn is_plain(&self) -> bool {
        self.motion == AT_REST
            && !self.clip.adjust.has_placement()
            && self.clip.adjust.param_tracks.is_empty()
            && is_opaque(self.clip)
    }
}

enum StackItem<'p> {
    Video(VideoLayer<'p>),
    Adjustment(&'p Track),
}

fn track_layers<'p>(
    track: &'p Track,
    videos: &'p VideoSources,
    time_us: TimeUs,
) -> Vec<VideoLayer<'p>> {
    let layer = |clip: &'p Clip, motion| {
        Some(VideoLayer {
            clip,
            video: videos.get(clip.asset_id.as_ref()?)?,
            motion,
        })
    };
    let transition = track
        .clips
        .iter()
        .filter(|clip| !clip.muted)
        .find_map(|clip| {
            let window = track.transition_window(clip)?;
            Some((clip, window, window.progress_at(time_us)?))
        });
    if let Some((incoming, window, progress)) = transition
        && let Some(applied) = incoming.adjust.transition_in
    {
        let (leaving, entering) = transition_motion(applied.kind, progress);
        let outgoing = window.outgoing.zip(leaving);
        return outgoing
            .into_iter()
            .chain(entering.map(|motion| (incoming, motion)))
            .filter_map(|(clip, motion)| layer(clip, motion))
            .collect();
    }
    track
        .clips
        .iter()
        .find(|clip| is_visible_at(clip, time_us))
        .and_then(|clip| layer(clip, AT_REST))
        .into_iter()
        .collect()
}

fn is_visible_at(clip: &Clip, time_us: TimeUs) -> bool {
    !clip.muted
        && time_us >= clip.timeline_start_us
        && time_us < clip.timeline_start_us.saturating_add(clip.duration_us)
}

fn covers_canvas(video: &VideoSource, canvas: (u32, u32)) -> bool {
    let bounds = vel_gpu::ClampedScissorRect {
        x: 0,
        y: 0,
        width: canvas.0,
        height: canvas.1,
    };
    compute_aspect_fit_rect(bounds, video.width, video.height) == bounds
}

fn is_opaque(clip: &Clip) -> bool {
    let opacity = if clip.opacity.is_finite() {
        clip.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    opacity >= 0.999 && clip.blend_mode == LayerBlendMode::Normal
}

fn visible_stack<'p>(
    project: &'p ProjectSchema,
    videos: &'p VideoSources,
    canvas: (u32, u32),
    time_us: TimeUs,
) -> Vec<StackItem<'p>> {
    let mut top_down = Vec::new();
    for track in project.tracks.iter().filter(|track| !track.muted) {
        match track.kind {
            TrackKind::FxAdjustment => {
                if track.clips.iter().any(|clip| is_visible_at(clip, time_us)) {
                    top_down.push(StackItem::Adjustment(track));
                }
            }
            TrackKind::Video => {
                let layers = track_layers(track, videos, time_us);
                let hides_below = matches!(
                    layers.as_slice(),
                    [only] if only.is_plain() && covers_canvas(only.video, canvas)
                );
                top_down.extend(layers.into_iter().rev().map(StackItem::Video));
                if hides_below {
                    break;
                }
            }
            TrackKind::Audio => {}
        }
    }
    let bottom_up: Vec<StackItem<'p>> = top_down.into_iter().rev().collect();
    let first_video = bottom_up
        .iter()
        .position(|item| matches!(item, StackItem::Video(..)));
    match first_video {
        Some(position) => bottom_up.into_iter().skip(position).collect(),
        None => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderLane {
    Main,
    Side,
}

impl VideoSource {
    pub fn decoder(&self, lane: DecoderLane) -> &Mutex<StreamingVideoDecoder> {
        match lane {
            DecoderLane::Main => &self.playback,
            DecoderLane::Side => &self.scrub,
        }
    }
}

fn decoder_lane(stack: &[StackItem<'_>], position: usize) -> DecoderLane {
    let StackItem::Video(layer) = &stack[position] else {
        return DecoderLane::Main;
    };
    let is_shared_above = stack[position + 1..].iter().any(
        |item| matches!(item, StackItem::Video(above) if std::ptr::eq(above.video, layer.video)),
    );
    if is_shared_above {
        DecoderLane::Side
    } else {
        DecoderLane::Main
    }
}

pub fn upcoming_frames(
    snapshot: &RenderSnapshot,
    sampler: &mut ClipSampler,
    time_us: TimeUs,
) -> Vec<(VideoSource, u64, DecoderLane)> {
    let canvas = snapshot.canvas();
    let mut wanted = Vec::new();
    let stack = visible_stack(&snapshot.project, &snapshot.videos, canvas, time_us);
    for (position, item) in stack.iter().enumerate() {
        let StackItem::Video(VideoLayer { clip, video, .. }) = item else {
            continue;
        };
        let lane = decoder_lane(&stack, position);
        let sample = sampler.sample(clip, video, time_us);
        wanted.push(((*video).clone(), sample.frame_a, lane));
        if sample.phase > 0.0 || clip.motion_blur.enabled {
            wanted.push(((*video).clone(), sample.frame_b, lane));
        }
        if clip.motion_blur.enabled && sample.speed >= 1.8 && video.total_frames > 2 {
            let max_f = video.total_frames - 1;
            for delta in [-1i64, 1, 2] {
                let target = sample.frame_a.saturating_add_signed(delta).min(max_f);
                if target != sample.frame_a && target != sample.frame_b {
                    wanted.push(((*video).clone(), target, lane));
                }
            }
        }
    }
    wanted
}

impl RenderSnapshot {
    pub fn canvas(&self) -> (u32, u32) {
        let meta = &self.project.meta;
        (meta.width.max(16), meta.height.max(16))
    }
}

#[derive(PartialEq)]
struct LayerKey {
    asset_id: EntityId,
    frame_a: u64,
    frame_b: u64,
    uses_rife: bool,
    subframe_count: u8,
    subframe_hash: u64,
    blend_only: bool,
    opacity: f32,
    blend_mode: LayerBlendMode,
    placement: LayerPlacement,
    params: FrameRenderParams,
}

struct Layer {
    key: LayerKey,
    frame_a: Arc<Nv12Frame>,
    frame_b: Arc<Nv12Frame>,
    rife: Option<Arc<Vec<u8>>>,
    subframes: Vec<(Arc<Nv12Frame>, f32)>,
}

enum Step {
    Layer(Box<Layer>),
    Adjustment(EvaluatedImpactState),
}

#[derive(PartialEq)]
enum StepKey {
    Layer(LayerKey),
    Adjustment(EvaluatedImpactState),
}

#[derive(PartialEq)]
struct FrameKey {
    lut: LutConfig,
    canvas: Option<(u32, u32)>,
    fast_preview: bool,
    steps: Vec<StepKey>,
}

pub struct Compositor {
    graph: LinearRenderGraph,
    sampler: ClipSampler,
    reduced: VecDeque<((u64, u64), u32, Arc<Nv12Frame>)>,
    rife_next_rgba: Option<(u64, u64, u32, u32, Vec<u8>)>,
    kill_pins_buf: Vec<TimeUs>,
    last_key: Option<FrameKey>,
}

impl Compositor {
    pub fn new(ctx: Arc<GpuContext>) -> Self {
        Self {
            graph: LinearRenderGraph::new(ctx),
            sampler: ClipSampler::default(),
            reduced: VecDeque::new(),
            rife_next_rgba: None,
            kill_pins_buf: Vec::new(),
            last_key: None,
        }
    }

    pub fn graph(&mut self) -> &mut LinearRenderGraph {
        &mut self.graph
    }

    pub fn output(&self) -> Option<(wgpu::TextureView, u32, u32)> {
        self.graph.current_output_view()
    }

    pub fn forget_last_frame(&mut self) {
        self.last_key = None;
    }

    pub fn compose_asset_frame(
        &mut self,
        asset_id: &EntityId,
        video: &VideoSource,
        lut: &LutConfig,
        source_us: TimeUs,
        exact: bool,
        guard: DecodeGuard<'_>,
    ) -> ComposeOutcome {
        let (index, _) = video.timeline.locate(source_us as f64);
        let index = index.min(video.last_frame());
        let frame = if exact {
            match fetch_exact(video, DecoderLane::Side, index, guard) {
                Ok(frame) => frame,
                Err(MediaError::Aborted) => return ComposeOutcome::Aborted,
                Err(_) => return ComposeOutcome::Empty,
            }
        } else {
            match fetch_skim(video, index, guard) {
                Ok((frame, _)) => frame,
                Err(MediaError::Aborted) => return ComposeOutcome::Aborted,
                Err(_) => return ComposeOutcome::Empty,
            }
        };
        let layer = Layer {
            key: LayerKey {
                asset_id: asset_id.clone(),
                frame_a: frame.frame_index,
                frame_b: frame.frame_index,
                uses_rife: false,
                subframe_count: 0,
                subframe_hash: 0,
                blend_only: false,
                opacity: 1.0,
                blend_mode: LayerBlendMode::Normal,
                placement: LayerPlacement::default(),
                params: still_params(&frame),
            },
            frame_b: Arc::clone(&frame),
            frame_a: frame,
            rife: None,
            subframes: Vec::new(),
        };
        self.draw(vec![Step::Layer(Box::new(layer))], lut, None, true)
    }

    pub fn compose(&mut self, request: &ComposeRequest<'_>) -> ComposeOutcome {
        let snapshot = request.snapshot;
        let project = &snapshot.project;
        let markers = &project.audio_sync.markers;
        let stack = visible_stack(project, &snapshot.videos, request.canvas, request.time_us);
        let video_count = stack
            .iter()
            .filter(|item| matches!(item, StackItem::Video(..)))
            .count();
        let is_single = video_count == 1
            && !request.fills_canvas
            && matches!(stack.first(), Some(StackItem::Video(layer)) if layer.is_plain());
        let beat_effects = project.audio_sync.sync.active_effects();

        let adjustment_effects = |track: &Track| {
            let mut effects = Vec::new();
            let mut shutter_closed = false;
            for clip in track
                .clips
                .iter()
                .filter(|clip| is_visible_at(clip, request.time_us))
            {
                let local_us = request
                    .time_us
                    .saturating_sub(clip.timeline_start_us)
                    .min(clip.duration_us);
                shutter_closed |= clip.shutter_flicker_closed(local_us);
                effects.extend(
                    clip.resolved_at(local_us)
                        .effects
                        .into_iter()
                        .filter(|node| !matches!(node.params, EffectParams::ShutterFlicker { .. })),
                );
            }
            (effects, shutter_closed)
        };

        let mut steps = Vec::with_capacity(stack.len() + 1);
        for (position, item) in stack.iter().enumerate() {
            match item {
                StackItem::Video(layer) => {
                    let local_us = request
                        .time_us
                        .saturating_sub(layer.clip.timeline_start_us)
                        .min(layer.clip.duration_us);
                    let resolved = layer.clip.resolved_at(local_us);
                    let mut shutter_closed = layer.clip.shutter_flicker_closed(local_us);
                    let mut effects: Vec<_> = resolved
                        .effects
                        .iter()
                        .filter(|node| !matches!(node.params, EffectParams::ShutterFlicker { .. }))
                        .cloned()
                        .collect();
                    if is_single {
                        for above in &stack[position + 1..] {
                            if let StackItem::Adjustment(track) = above {
                                let (adj_fx, adj_closed) = adjustment_effects(track);
                                effects.extend(adj_fx);
                                shutter_closed |= adj_closed;
                            }
                        }
                        effects.extend(beat_effects.iter().cloned());
                    }
                    let mut impact = evaluate_impact_effects(&effects, markers, request.time_us);
                    if shutter_closed {
                        impact.flash_exposure_gain = 0.0;
                    }
                    let lane = decoder_lane(&stack, position);
                    match self.prepare_layer(request, layer, lane, &resolved, impact) {
                        Ok(layer) => steps.push(Step::Layer(Box::new(layer))),
                        Err(MediaError::Aborted) => return ComposeOutcome::Aborted,
                        Err(_) => {}
                    }
                }
                StackItem::Adjustment(track) if !is_single && !steps.is_empty() => {
                    let (adj_fx, adj_closed) = adjustment_effects(track);
                    let mut impact = evaluate_impact_effects(&adj_fx, markers, request.time_us);
                    if adj_closed {
                        impact.flash_exposure_gain = 0.0;
                    }
                    steps.push(Step::Adjustment(reduce_impact(impact, request.divisor)));
                }
                StackItem::Adjustment(_) => {}
            }
        }
        if steps.is_empty() {
            return ComposeOutcome::Empty;
        }
        if !is_single && !beat_effects.is_empty() {
            steps.push(Step::Adjustment(reduce_impact(
                evaluate_impact_effects(&beat_effects, markers, request.time_us),
                request.divisor,
            )));
        }

        let fills_output = match (&stack[0], request.mode) {
            (StackItem::Video(layer), RenderMode::Export { .. }) => {
                (layer.video.width, layer.video.height) == request.canvas
            }
            (StackItem::Video(layer), _) => covers_canvas(layer.video, request.canvas),
            _ => false,
        };
        let canvas = (!(is_single && fills_output)).then(|| {
            let divisor = request.divisor.max(1);
            (
                (request.canvas.0 / divisor).max(16),
                (request.canvas.1 / divisor).max(16),
            )
        });
        let fast_preview = matches!(
            request.mode,
            RenderMode::Scrub | RenderMode::Playback { .. }
        );
        self.draw(steps, &project.color_lut, canvas, fast_preview)
    }

    fn reduce_frame(&mut self, asset: u64, frame: Arc<Nv12Frame>, divisor: u32) -> Arc<Nv12Frame> {
        if divisor <= 1 || frame.width < 64 * divisor || frame.height < 64 * divisor {
            return frame;
        }
        let key = (asset, frame.frame_index);
        let expected_w = ((frame.width / divisor) & !1).max(2);
        let expected_h = ((frame.height / divisor) & !1).max(2);
        let hit = self.reduced.iter().position(|(cached, by, reduced)| {
            *cached == key
                && *by == divisor
                && reduced.width == expected_w
                && reduced.height == expected_h
                && reduced.was_freeze_fallback == frame.was_freeze_fallback
        });
        if let Some(index) = hit {
            return Arc::clone(&self.reduced[index].2);
        }
        let reduced = Arc::new(downscale_nv12(&frame, divisor));
        if self.reduced.len() >= REDUCED_FRAME_SLOTS {
            self.reduced.pop_front();
        }
        self.reduced.push_back((key, divisor, Arc::clone(&reduced)));
        reduced
    }

    fn prepare_layer(
        &mut self,
        request: &ComposeRequest<'_>,
        layer: &VideoLayer<'_>,
        lane: DecoderLane,
        clip: &Clip,
        impact: EvaluatedImpactState,
    ) -> Result<Layer, MediaError> {
        let video = layer.video;
        let velocity = &clip.velocity;
        let sample = self.sampler.sample(layer.clip, video, request.time_us);
        let is_scrub = request.mode == RenderMode::Scrub;

        let mut motion_blur = clip.motion_blur.clone().sanitized();
        match request.mode {
            RenderMode::Scrub => motion_blur.enabled = false,
            RenderMode::Playback { draft: true } | RenderMode::Still { draft: true } => {
                motion_blur.samples = motion_blur.samples.min(DRAFT_BLUR_SAMPLES);
            }
            RenderMode::Playback { draft: false } => {
                motion_blur.samples = motion_blur.samples.min(PLAYBACK_BLUR_SAMPLES);
            }
            RenderMode::Still { draft: false } => {}
            RenderMode::Export { blur_samples, .. } => motion_blur.samples = blur_samples,
        }
        if motion_blur.couple_to_speed {
            let safe_speed = if sample.speed.is_finite() {
                sample.speed.max(0.05)
            } else {
                1.0
            };
            let base_shutter = if motion_blur.shutter_angle.is_finite() {
                motion_blur.shutter_angle.clamp(0.0, 720.0)
            } else {
                180.0
            };
            let speed_factor = safe_speed.powf(0.75).clamp(0.28, 3.0);
            motion_blur.shutter_angle = (base_shutter * speed_factor).min(720.0);
        }

        let frame_a = if is_scrub {
            fetch_skim(video, sample.frame_a, request.guard)?.0
        } else {
            fetch_exact(video, lane, sample.frame_a, request.guard)?
        };
        let phase = if is_scrub { 0.0 } else { sample.phase };
        let is_between_frames = phase > 0.0 && phase < 1.0;
        let has_blur = sample.frame_b != sample.frame_a
            && motion_blur.enabled
            && motion_blur.shutter_angle > 0.5
            && motion_blur.blur_amount > 0.001;
        let frame_b = if phase > 0.0 || has_blur {
            match fetch_exact(video, lane, sample.frame_b, request.guard) {
                Err(MediaError::Aborted) => return Err(MediaError::Aborted),
                other => other.unwrap_or_else(|_| Arc::clone(&frame_a)),
            }
        } else {
            Arc::clone(&frame_a)
        };
        let asset_id = clip.asset_id.clone().unwrap_or_default();
        let game_profile = request
            .snapshot
            .project
            .assets
            .get(&asset_id)
            .and_then(|a| a.game_profile.as_ref());
        let cut_threshold = if (velocity.scene_change_threshold - 0.28).abs() < 0.005 {
            game_profile.map_or(
                velocity.scene_change_threshold,
                GameProfile::scene_cut_threshold,
            )
        } else {
            velocity.scene_change_threshold
        };
        let flash_threshold = game_profile.map_or(0.24, GameProfile::flash_luma_threshold);

        let disc = if !Arc::ptr_eq(&frame_a, &frame_b) {
            compute_discontinuity_nv12(
                &frame_a.y_plane,
                &frame_b.y_plane,
                frame_a.width,
                frame_a.height,
            )
        } else {
            vel_gpu::FrameDiscontinuity {
                mean_luma_delta: 0.0,
                structural_sad: 0.0,
            }
        };
        let is_scene_cut =
            velocity.scene_cut_safe && is_hard_scene_cut(disc.structural_sad, cut_threshold);
        if !is_scene_cut && motion_blur.enabled {
            motion_blur.blur_amount *= flash_blur_gain(disc.mean_luma_delta, flash_threshold);
        }

        let asset = hash_entity_id(&asset_id);
        let frame_a = self.reduce_frame(asset, frame_a, request.divisor);
        let frame_b = self.reduce_frame(asset, frame_b, request.divisor);

        let mut impact = impact;
        if clip.adjust.impact_intensity.is_finite()
            && clip.adjust.impact_intensity > 0.001
            && !is_scrub
        {
            let local_us = request
                .time_us
                .saturating_sub(clip.timeline_start_us)
                .min(clip.duration_us);
            self.kill_pins_buf.clear();
            self.kill_pins_buf.extend(
                clip.beat_pins
                    .iter()
                    .filter(|pin| {
                        clip.anchors
                            .iter()
                            .find(|a| a.id == pin.anchor_id)
                            .is_none_or(|a| {
                                matches!(a.role, AnchorRole::KillImpact | AnchorRole::ShotFired)
                            })
                    })
                    .map(|pin| pin.local_time_us),
            );
            let anchor_uv = clip
                .anchors
                .iter()
                .find(|a| a.role == AnchorRole::KillImpact)
                .map_or([0.5, 0.5], |a| a.focus_uv);
            apply_spatial_velocity_impact(
                &mut impact,
                &SpatialImpactContext {
                    intensity: clip.adjust.impact_intensity,
                    speed: sample.speed,
                    local_time_us: local_us,
                    clip_duration_us: clip.duration_us,
                    frame_width: frame_a.width,
                    frame_height: frame_a.height,
                    whip_entry: clip.adjust.whip_entry,
                    whip_exit: clip.adjust.whip_exit,
                    is_scene_cut,
                    kill_pins_local_us: &self.kill_pins_buf,
                    anchor_uv,
                },
            );
        }

        let mut subframe_count = 0u8;
        let mut subframe_hash = 0u64;
        let out_fps = match request.mode {
            RenderMode::Export { output_fps, .. } => output_fps,
            _ => request.snapshot.project.meta.fps.as_f64(),
        }
        .max(1.0);
        let src_fps = video.timeline.fps().as_f64().max(1.0);
        let shutter_span_frames = (f64::from(motion_blur.shutter_angle) / 360.0) / out_fps
            * src_fps
            * f64::from(sample.speed);

        let subframes: Vec<(Arc<Nv12Frame>, f32)> = if !is_scrub
            && !is_scene_cut
            && motion_blur.enabled
            && motion_blur.shutter_angle > 0.5
            && motion_blur.blur_amount > 0.001
            && sample.speed.is_finite()
            && sample.speed > 1.0
            && shutter_span_frames.is_finite()
            && shutter_span_frames >= 2.5
            && video.total_frames >= 3
        {
            let max_samples: usize = match request.mode {
                RenderMode::Export { .. } => 11,
                _ => 7,
            };
            let clamped_span = shutter_span_frames.min(1_000.0);
            let desired = (clamped_span.ceil() as usize + 1).clamp(3, max_samples);
            let half = ((desired - 1) / 2) as i64;
            let stride = ((clamped_span / (desired - 1) as f64).round() as i64).max(1);
            let max_idx = video.total_frames.saturating_sub(1);

            let mut left_frames: Vec<(i64, Arc<Nv12Frame>)> = Vec::with_capacity(half as usize);
            let mut prev_l = Arc::clone(&frame_a);
            for step in 1..=half {
                let offset = -step * stride;
                let Some(idx) = sample.frame_a.checked_sub((-offset) as u64) else {
                    break;
                };
                let cand = match fetch_exact(video, lane, idx, request.guard) {
                    Ok(cand) => cand,
                    Err(MediaError::Aborted) => return Err(MediaError::Aborted),
                    Err(_) => break,
                };
                let cand = self.reduce_frame(asset, cand, request.divisor);
                if cand.width != frame_a.width || cand.height != frame_a.height {
                    break;
                }
                let d = compute_discontinuity_nv12(
                    &prev_l.y_plane,
                    &cand.y_plane,
                    cand.width,
                    cand.height,
                );
                if velocity.scene_cut_safe && is_hard_scene_cut(d.structural_sad, cut_threshold) {
                    break;
                }
                prev_l = Arc::clone(&cand);
                left_frames.push((offset, cand));
            }
            left_frames.reverse();

            let mut right_frames: Vec<(i64, Arc<Nv12Frame>)> = Vec::with_capacity(half as usize);
            let mut prev_r = Arc::clone(&frame_a);
            for step in 1..=half {
                let offset = step * stride;
                let idx = sample.frame_a.saturating_add(offset as u64);
                if idx > max_idx {
                    break;
                }
                let cand = match fetch_exact(video, lane, idx, request.guard) {
                    Ok(cand) => cand,
                    Err(MediaError::Aborted) => return Err(MediaError::Aborted),
                    Err(_) => break,
                };
                let cand = self.reduce_frame(asset, cand, request.divisor);
                if cand.width != frame_a.width || cand.height != frame_a.height {
                    break;
                }
                let d = compute_discontinuity_nv12(
                    &prev_r.y_plane,
                    &cand.y_plane,
                    cand.width,
                    cand.height,
                );
                if velocity.scene_cut_safe && is_hard_scene_cut(d.structural_sad, cut_threshold) {
                    break;
                }
                prev_r = Arc::clone(&cand);
                right_frames.push((offset, cand));
            }

            let mut gathered: Vec<(i64, Arc<Nv12Frame>)> =
                Vec::with_capacity(left_frames.len() + 1 + right_frames.len());
            gathered.extend(left_frames);
            gathered.push((0, Arc::clone(&frame_a)));
            gathered.extend(right_frames);

            if gathered.len() >= 3 {
                let sigma = ((half * stride) as f32 * 0.45).max(0.8);
                let mut weighted = Vec::with_capacity(gathered.len());
                let mut h = 0xcbf2_9ce4_8422_2325u64;
                for (off, frame) in gathered {
                    let x = off as f32 / sigma;
                    let w = (-0.5 * x * x).exp();
                    h = (h ^ frame.frame_index).wrapping_mul(0x0000_0100_0000_01b3);
                    h = (h ^ u64::from(w.to_bits())).wrapping_mul(0x0000_0100_0000_01b3);
                    weighted.push((frame, w));
                }
                subframe_count = weighted.len().min(u8::MAX as usize) as u8;
                subframe_hash = h;
                let rsmb_mix = 1.0 - subframe_blend_ratio(sample.speed);
                if rsmb_mix <= 0.02 {
                    motion_blur.enabled = false;
                } else {
                    motion_blur.blur_amount *= rsmb_mix;
                }
                weighted
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let gains_from_rife = match request.mode {
            RenderMode::Still { .. } => sample.speed < 0.99,
            RenderMode::Export { output_fps, .. } => {
                video.timeline.fps().as_f64() * f64::from(sample.speed) < output_fps * 0.98
            }
            RenderMode::Scrub | RenderMode::Playback { .. } => false,
        };
        let rife = if !subframes.is_empty() {
            None
        } else if gains_from_rife
            && velocity.engine == VelocityEngine::RifeV4
            && is_between_frames
            && !is_scene_cut
        {
            (request.rife)(RifeJob {
                asset: asset.rotate_left(request.divisor),
                frame_a: Arc::clone(&frame_a),
                frame_b: Arc::clone(&frame_b),
                phase,
                scale: velocity.uhd_internal_scale,
            })
        } else {
            None
        };

        let effective_phase = if rife.is_some() || !subframes.is_empty() {
            0.0
        } else {
            phase
        };

        let safe_clip_opacity = if clip.opacity.is_finite() {
            clip.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        Ok(Layer {
            key: LayerKey {
                asset_id,
                frame_a: frame_a.frame_index,
                frame_b: frame_b.frame_index,
                uses_rife: rife.is_some(),
                subframe_count,
                subframe_hash,
                blend_only: velocity.engine == VelocityEngine::FrameBlend,
                opacity: safe_clip_opacity * layer.motion.opacity,
                blend_mode: clip.blend_mode,
                placement: placement_for(request, layer, clip),
                params: FrameRenderParams {
                    width: frame_a.width,
                    height: frame_a.height,
                    phase: effective_phase,
                    is_scene_cut,
                    motion_blur,
                    impact: reduce_impact(impact, request.divisor),
                },
            },
            frame_a,
            frame_b,
            rife,
            subframes,
        })
    }

    fn draw(
        &mut self,
        steps: Vec<Step>,
        lut: &LutConfig,
        canvas: Option<(u32, u32)>,
        fast_preview: bool,
    ) -> ComposeOutcome {
        let (steps, prepared): (Vec<StepKey>, Vec<_>) = steps
            .into_iter()
            .map(|step| match step {
                Step::Layer(layer) => {
                    let Layer {
                        key,
                        frame_a,
                        frame_b,
                        rife,
                        subframes,
                    } = *layer;
                    (
                        StepKey::Layer(key),
                        Some((frame_a, frame_b, rife, subframes)),
                    )
                }
                Step::Adjustment(impact) => (StepKey::Adjustment(impact), None),
            })
            .unzip();
        let key = FrameKey {
            lut: lut.clone(),
            canvas,
            fast_preview,
            steps,
        };
        if self.last_key.as_ref() == Some(&key) {
            return ComposeOutcome::Unchanged;
        }

        self.graph.begin_timed_frame();
        self.graph.sync_lut_config(lut);
        self.graph.set_fast_preview(fast_preview);
        if let Some((width, height)) = canvas {
            self.graph.begin_layer_stack(width, height);
        }
        for (step, frames) in key.steps.iter().zip(&prepared) {
            match (step, frames) {
                (StepKey::Layer(layer), Some((frame_a, frame_b, rife, subframes))) => {
                    self.draw_layer(
                        layer,
                        frame_a,
                        frame_b,
                        rife.as_deref(),
                        subframes,
                        canvas.is_some(),
                    );
                }
                (StepKey::Adjustment(impact), _) => {
                    self.graph.apply_adjustment_impact_to_stack(impact);
                }
                (StepKey::Layer(_), None) => {}
            }
        }
        if canvas.is_some() {
            self.graph.finish_layer_stack_to_view();
        }
        self.graph.end_timed_frame();
        self.last_key = Some(key);
        ComposeOutcome::Rendered
    }

    fn draw_layer(
        &mut self,
        layer: &LayerKey,
        frame_a: &Arc<Nv12Frame>,
        frame_b: &Arc<Nv12Frame>,
        rife: Option<&Vec<u8>>,
        subframes: &[(Arc<Nv12Frame>, f32)],
        on_canvas: bool,
    ) {
        let graph = &mut self.graph;
        let params = &layer.params;
        graph.set_layer_placement(layer.placement);
        if !subframes.is_empty() {
            graph.set_source_pair_hint(None);
            graph.set_blend_only_interp(false);
            let entries: Vec<SubframeNv12<'_>> = subframes
                .iter()
                .map(|(frame, weight)| SubframeNv12 {
                    y_plane: frame.y_plane.as_slice(),
                    uv_plane: frame.uv_plane.as_slice(),
                    weight: *weight,
                })
                .collect();
            let next_b = params
                .motion_blur
                .enabled
                .then_some((frame_b.y_plane.as_slice(), frame_b.uv_plane.as_slice()));
            if on_canvas {
                graph.composite_nv12_subframes_layer(
                    &entries,
                    next_b,
                    params,
                    layer.opacity,
                    layer.blend_mode,
                );
            } else {
                graph.render_nv12_subframes_to_view(&entries, next_b, params);
            }
            return;
        }
        if let Some(interpolated) = rife {
            let asset = hash_entity_id(&layer.asset_id);
            let next: &[u8] = if params.motion_blur.enabled {
                let expected_len = (frame_b.width as usize)
                    .checked_mul(frame_b.height as usize)
                    .and_then(|px| px.checked_mul(4))
                    .unwrap_or(0);
                if expected_len > 0 {
                    let needs_convert =
                        self.rife_next_rgba
                            .as_ref()
                            .is_none_or(|(a, idx, w, h, buf)| {
                                *a != asset
                                    || *idx != frame_b.frame_index
                                    || *w != frame_b.width
                                    || *h != frame_b.height
                                    || buf.len() != expected_len
                            });
                    if needs_convert {
                        let mut buf = self
                            .rife_next_rgba
                            .take()
                            .map(|(_, _, _, _, b)| b)
                            .unwrap_or_default();
                        nv12_into_rgba8(frame_b, &mut buf);
                        self.rife_next_rgba = Some((
                            asset,
                            frame_b.frame_index,
                            frame_b.width,
                            frame_b.height,
                            buf,
                        ));
                    }
                    self.rife_next_rgba
                        .as_ref()
                        .filter(|(_, _, _, _, b)| b.len() == expected_len)
                        .map_or(interpolated.as_slice(), |(_, _, _, _, b)| b.as_slice())
                } else {
                    interpolated.as_slice()
                }
            } else {
                interpolated.as_slice()
            };
            let graph = &mut self.graph;
            graph.set_source_pair_hint(None);
            graph.set_blend_only_interp(false);
            if on_canvas {
                graph.composite_rgba8_layer(
                    interpolated,
                    next,
                    params,
                    layer.opacity,
                    layer.blend_mode,
                );
            } else {
                graph.render_rgba8_pair_to_view(interpolated, next, params);
            }
            return;
        }

        let asset = hash_entity_id(&layer.asset_id);
        let is_decoded = !frame_a.was_freeze_fallback && !frame_b.was_freeze_fallback;
        graph.set_source_pair_hint(
            is_decoded.then_some((asset ^ frame_a.frame_index, asset ^ frame_b.frame_index)),
        );
        graph.set_blend_only_interp(layer.blend_only);
        if on_canvas {
            graph.composite_nv12_layer(
                (&frame_a.y_plane, &frame_a.uv_plane),
                (&frame_b.y_plane, &frame_b.uv_plane),
                params,
                layer.opacity,
                layer.blend_mode,
            );
        } else {
            graph.render_nv12_pair_to_view(
                &frame_a.y_plane,
                &frame_a.uv_plane,
                &frame_b.y_plane,
                &frame_b.uv_plane,
                params,
            );
        }
    }
}

fn placement_for(
    request: &ComposeRequest<'_>,
    layer: &VideoLayer<'_>,
    clip: &Clip,
) -> LayerPlacement {
    let transform = &clip.adjust.transform;
    let crop = &clip.adjust.crop;
    let (sequence_width, sequence_height) = request.snapshot.canvas();
    let fill = if request.fills_canvas {
        let [canvas_w, canvas_h, w, h] = [
            request.canvas.0,
            request.canvas.1,
            layer.video.width,
            layer.video.height,
        ]
        .map(|side| side.max(1) as f32);
        let (x, y) = (canvas_w / w, canvas_h / h);
        x.max(y) / x.min(y)
    } else {
        1.0
    };
    let unit = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let finite_or = |v: f32, default: f32| if v.is_finite() { v } else { default };
    let crop_min_x = unit(crop.left).max(layer.motion.crop_min_x);
    let crop_min = [crop_min_x, unit(crop.top)];
    let crop_right = unit(crop.right);
    let crop_bottom = unit(crop.bottom);
    let pos_x = finite_or(transform.position_x, 0.0);
    let pos_y = finite_or(transform.position_y, 0.0);
    let scale = finite_or(transform.scale, 1.0).clamp(0.01, 20.0);
    let rotation_deg = finite_or(transform.rotation_deg, 0.0);
    LayerPlacement {
        offset: [
            pos_x / sequence_width.max(1) as f32 + layer.motion.shift_x,
            pos_y / sequence_height.max(1) as f32 + layer.motion.shift_y,
        ],
        scale: scale * fill * layer.motion.scale,
        rotation_rad: rotation_deg.to_radians() + layer.motion.rotation_rad,
        crop_min,
        crop_max: [
            (1.0 - crop_right)
                .min(layer.motion.crop_max_x)
                .clamp(crop_min[0], 1.0),
            (1.0 - crop_bottom).clamp(crop_min[1], 1.0),
        ],
        gain: layer.motion.gain,
        smear: layer.motion.smear_x,
        smear_y: layer.motion.smear_y,
        radial_blur: layer.motion.radial_blur,
        flash_white: layer.motion.flash_white,
        glitch: layer.motion.glitch,
        glitch_seed: if layer.motion.glitch > 0.0 {
            (request.time_us / 33_333 % 1_000) as f32
        } else {
            0.0
        },
    }
}

fn reduce_impact(mut impact: EvaluatedImpactState, divisor: u32) -> EvaluatedImpactState {
    if divisor > 1 {
        let scale = 1.0 / divisor as f32;
        impact.shake_x_px *= scale;
        impact.shake_y_px *= scale;
        impact.rgb_amount_px *= scale;
        impact.depth_bokeh_radius_px *= scale;
        impact.fg_rim_width_px *= scale;
        impact.glow_radius = (impact.glow_radius * scale).max(1.0);
    }
    impact
}

fn downscale_plane(
    plane: &[u8],
    stride: usize,
    channels: usize,
    divisor: usize,
    width: usize,
    height: usize,
    fill: u8,
) -> Vec<u8> {
    let total = width.saturating_mul(channels).saturating_mul(height);
    if stride == 0 || channels == 0 || divisor == 0 || total == 0 {
        return vec![fill; total];
    }
    let Some(row_group) = stride.checked_mul(divisor) else {
        return vec![fill; total];
    };
    let Some(pixel_group) = channels.checked_mul(divisor) else {
        return vec![fill; total];
    };
    let mut out = Vec::with_capacity(total);
    let mut sums = vec![0u32; width * channels];
    let area = (divisor as u32).saturating_mul(divisor as u32).max(1);
    for rows in plane.chunks_exact(row_group).take(height) {
        sums.fill(0);
        for row in rows.chunks_exact(stride) {
            for (sum, block) in sums
                .chunks_exact_mut(channels)
                .zip(row.chunks_exact(pixel_group))
            {
                for pixel in block.chunks_exact(channels) {
                    for (total, value) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*value);
                    }
                }
            }
        }
        out.extend(sums.iter().map(|sum| ((sum + area / 2) / area) as u8));
    }
    out.resize(total, fill);
    out
}

fn downscale_nv12(frame: &Nv12Frame, divisor: u32) -> Nv12Frame {
    let divisor = divisor.max(1);
    let width = ((frame.width / divisor) & !1).max(2);
    let height = ((frame.height / divisor) & !1).max(2);
    let (w, h, by) = (width as usize, height as usize, divisor as usize);
    Nv12Frame {
        width,
        height,
        y_plane: downscale_plane(&frame.y_plane, frame.width as usize, 1, by, w, h, 16),
        uv_plane: downscale_plane(
            &frame.uv_plane,
            frame.width.div_ceil(2) as usize * 2,
            2,
            by,
            w / 2,
            h / 2,
            128,
        ),
        frame_index: frame.frame_index,
        pts_us: frame.pts_us,
        was_freeze_fallback: frame.was_freeze_fallback,
    }
}

fn lock_decoder(decoder: &Mutex<StreamingVideoDecoder>) -> MutexGuard<'_, StreamingVideoDecoder> {
    decoder.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fetch_skim(
    video: &VideoSource,
    frame: u64,
    guard: DecodeGuard<'_>,
) -> Result<(Arc<Nv12Frame>, bool), MediaError> {
    match video.cache.get(frame) {
        Some(hit) => Ok((hit, true)),
        None => {
            lock_decoder(&video.scrub).decode_nv12_skim_frame(frame, guard.epoch, guard.expected)
        }
    }
}

fn fetch_exact(
    video: &VideoSource,
    lane: DecoderLane,
    frame: u64,
    guard: DecodeGuard<'_>,
) -> Result<Arc<Nv12Frame>, MediaError> {
    match video.cache.get(frame) {
        Some(hit) => Ok(hit),
        None => lock_decoder(video.decoder(lane)).decode_nv12_arc_at_interruptible(
            frame,
            guard.epoch,
            guard.expected,
        ),
    }
}

fn still_params(frame: &Nv12Frame) -> FrameRenderParams {
    FrameRenderParams {
        width: frame.width,
        height: frame.height,
        phase: 0.0,
        is_scene_cut: false,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..MotionBlurConfig::default()
        },
        impact: EvaluatedImpactState::default(),
    }
}

fn hash_entity_id(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn nv12_into_rgba8(frame: &Nv12Frame, out: &mut Vec<u8>) {
    let width = frame.width as usize;
    let height = frame.height as usize;
    out.clear();
    let Some(needed) = width.checked_mul(height).and_then(|px| px.checked_mul(4)) else {
        return;
    };
    if needed == 0 {
        return;
    }
    if out.capacity() < needed {
        out.reserve(needed - out.capacity());
    }
    let chroma_stride = (width.div_ceil(2) * 2).max(2);
    let uv_rows = frame.uv_plane.len() / chroma_stride;
    let max_uv_row = uv_rows.saturating_sub(1);
    for (row, luma) in frame.y_plane.chunks_exact(width).take(height).enumerate() {
        let uv_base = (row / 2).min(max_uv_row) * chroma_stride;
        for (column, &y) in luma.iter().enumerate() {
            let y = (f32::from(y) - 16.0) * (255.0 / 219.0);
            let (cb, cr) = if uv_rows > 0 {
                let pair = ((column / 2) * 2).min(chroma_stride - 2);
                (
                    (f32::from(frame.uv_plane[uv_base + pair]) - 128.0) * (255.0 / 224.0),
                    (f32::from(frame.uv_plane[uv_base + pair + 1]) - 128.0) * (255.0 / 224.0),
                )
            } else {
                (0.0, 0.0)
            };
            out.extend_from_slice(&[
                (y + 1.5748 * cr).clamp(0.0, 255.0).round() as u8,
                (y - 0.187324 * cb - 0.468124 * cr)
                    .clamp(0.0, 255.0)
                    .round() as u8,
                (y + 1.8556 * cb).clamp(0.0, 255.0).round() as u8,
                255,
            ]);
        }
    }
    out.resize(needed, 255);
}
