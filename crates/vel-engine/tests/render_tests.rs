#[path = "support/video.rs"]
mod support;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, OnceLock};

use support::{HEIGHT, WIDTH, write_moving_bar, write_video};
use tempfile::TempDir;
use vel_engine::VideoSource;
use vel_engine::compositor::{
    ComposeOutcome, ComposeRequest, Compositor, DecodeGuard, RenderMode, RenderSnapshot,
};
use vel_gpu::GpuContext;
use vel_media::StreamingVideoDecoder;
use vel_schema::{
    BeatFxTarget, BeatKind, BeatMarker, BeatSource, Clip, ClipParam, ClipTransition,
    MotionBlurConfig, ProjectSchema, Rational, TimeUs, TrackKind, TransitionKind, VelocityConfig,
    VelocityEngine, VelocityKeyframe,
};

const CANVAS: (u32, u32) = (640, 360);

struct Footage {
    _dir: TempDir,
    red: PathBuf,
    blue: PathBuf,
    halves: PathBuf,
    moving: PathBuf,
}

fn footage() -> &'static Footage {
    static FOOTAGE: OnceLock<Footage> = OnceLock::new();
    FOOTAGE.get_or_init(|| {
        let dir = TempDir::new().expect("tempdir");
        let path = |name: &str| dir.path().join(name);
        let footage = Footage {
            red: path("red.mp4"),
            blue: path("blue.mp4"),
            halves: path("halves.mp4"),
            moving: path("moving.mp4"),
            _dir: dir,
        };
        write_video(&footage.red, 120, false, |_, _, _| [200, 30, 30]);
        write_video(&footage.blue, 120, false, |_, _, _| [30, 30, 200]);
        write_video(&footage.halves, 60, false, |_, x, _| {
            if x < WIDTH / 2 {
                [220, 220, 220]
            } else {
                [40, 40, 40]
            }
        });
        write_moving_bar(&footage.moving, 90);
        footage
    })
}

fn gpu() -> Arc<GpuContext> {
    static GPU: OnceLock<Arc<GpuContext>> = OnceLock::new();
    Arc::clone(
        GPU.get_or_init(|| {
            Arc::new(GpuContext::new_headless_blocking().expect("a GPU is required"))
        }),
    )
}

fn clip(id: &str, start_us: TimeUs, duration_us: TimeUs) -> Clip {
    Clip {
        id: id.to_string(),
        asset_id: Some(id.to_string()),
        name: id.to_string(),
        timeline_start_us: start_us,
        duration_us,
        source_in_us: 200_000,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..Default::default()
        },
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

struct Scene {
    project: ProjectSchema,
    videos: HashMap<String, VideoSource>,
}

impl Scene {
    fn new(clips: Vec<(Clip, &Path)>) -> Self {
        let mut project = ProjectSchema::new("render", CANVAS.0, CANVAS.1, Rational::FPS_60)
            .with_editing_tracks();
        let mut videos = HashMap::new();
        let track = project
            .tracks
            .iter_mut()
            .rfind(|track| track.kind == TrackKind::Video)
            .expect("video track");
        for (clip, path) in clips {
            let decoder = StreamingVideoDecoder::open(path).expect("open");
            videos.insert(clip.id.clone(), VideoSource::new(decoder));
            track.clips.push(clip);
        }
        Self { project, videos }
    }

    fn clip(&mut self, id: &str) -> &mut Clip {
        self.project.find_clip_mut(id).expect("clip")
    }

    fn render(&self, time_us: TimeUs) -> Picture {
        self.render_with(time_us, 1)
    }

    fn render_with(&self, time_us: TimeUs, divisor: u32) -> Picture {
        let snapshot = RenderSnapshot {
            project: Arc::new(self.project.clone()),
            videos: Arc::new(self.videos.clone()),
        };
        let never_aborts = AtomicU64::new(0);
        let mut compositor = Compositor::new(gpu());
        let outcome = compositor.compose(&ComposeRequest {
            snapshot: &snapshot,
            time_us,
            mode: RenderMode::Export {
                blur_samples: 16,
                output_fps: 60.0,
            },
            canvas: CANVAS,
            fills_canvas: false,
            divisor,
            guard: DecodeGuard {
                epoch: &never_aborts,
                expected: 0,
            },
            rife: &|_| None,
        });
        if outcome == ComposeOutcome::Empty {
            return Picture {
                width: 1,
                rgba: vec![0, 0, 0, 255],
            };
        }
        assert_eq!(outcome, ComposeOutcome::Rendered);
        let (_, width, _) = compositor.output().expect("output");
        compositor.graph().queue_readback();
        let rgba = compositor
            .graph()
            .take_readback()
            .expect("readback")
            .expect("pixels");
        Picture {
            width: width as usize,
            rgba,
        }
    }
}

struct Picture {
    width: usize,
    rgba: Vec<u8>,
}

impl Picture {
    fn at(&self, u: f32, v: f32) -> [i32; 3] {
        let height = self.rgba.len() / 4 / self.width;
        let x = ((u * self.width as f32) as usize).min(self.width - 1);
        let y = ((v * height as f32) as usize).min(height - 1);
        let offset = (y * self.width + x) * 4;
        [0, 1, 2].map(|channel| i32::from(self.rgba[offset + channel]))
    }

    fn mean(&self) -> f64 {
        let total: u64 = self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| {
                pixel[..3]
                    .iter()
                    .map(|value| u64::from(*value))
                    .sum::<u64>()
            })
            .sum();
        total as f64 / (self.rgba.len() / 4 * 3) as f64
    }

    fn difference(&self, other: &Self) -> f64 {
        assert_eq!(self.rgba.len(), other.rgba.len());
        let total: u64 = self
            .rgba
            .iter()
            .zip(&other.rgba)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        total as f64 / self.rgba.len() as f64
    }
}

fn is_dark(pixel: [i32; 3]) -> bool {
    pixel.iter().all(|value| *value < 14)
}

fn is_bright(pixel: [i32; 3]) -> bool {
    pixel.iter().all(|value| *value > 190)
}

#[test]
fn position_scale_rotation_and_opacity_move_real_pixels() {
    let mut scene = Scene::new(vec![(clip("a", 0, 500_000), &footage().halves)]);
    let plain = scene.render(100_000);
    assert!(is_bright(plain.at(0.25, 0.5)));
    assert!(plain.at(0.75, 0.5)[0] < 70 && !is_dark(plain.at(0.75, 0.5)));

    scene.clip("a").set_base_param(ClipParam::PositionX, 320.0);
    let moved = scene.render(100_000);
    assert!(is_dark(moved.at(0.25, 0.5)), "{:?}", moved.at(0.25, 0.5));
    assert!(is_bright(moved.at(0.75, 0.5)));

    scene.clip("a").set_base_param(ClipParam::PositionX, 0.0);
    scene.clip("a").set_base_param(ClipParam::Scale, 50.0);
    let small = scene.render(100_000);
    assert!(is_dark(small.at(0.1, 0.5)) && is_dark(small.at(0.4, 0.1)));
    assert!(is_bright(small.at(0.4, 0.5)));

    scene.clip("a").set_base_param(ClipParam::Scale, 100.0);
    scene.clip("a").set_base_param(ClipParam::Rotation, 180.0);
    let turned = scene.render(100_000);
    assert!(is_bright(turned.at(0.75, 0.5)) && turned.at(0.25, 0.5)[0] < 70);

    scene.clip("a").set_base_param(ClipParam::Rotation, 0.0);
    scene.clip("a").set_base_param(ClipParam::Opacity, 50.0);
    let faint = scene.render(100_000);
    let (full, half) = (plain.at(0.25, 0.5)[0], faint.at(0.25, 0.5)[0]);
    assert!(half < full - 30 && half > 40, "{half} of {full}");
}

#[test]
fn crop_hides_each_side_by_its_percentage() {
    for (param, hidden, visible) in [
        (ClipParam::CropLeft, (0.2, 0.5), (0.45, 0.5)),
        (ClipParam::CropRight, (0.8, 0.5), (0.45, 0.5)),
        (ClipParam::CropTop, (0.25, 0.2), (0.25, 0.7)),
        (ClipParam::CropBottom, (0.25, 0.8), (0.25, 0.3)),
    ] {
        let mut scene = Scene::new(vec![(clip("a", 0, 500_000), &footage().red)]);
        scene.clip("a").set_base_param(param, 40.0);
        let picture = scene.render(100_000);
        assert!(is_dark(picture.at(hidden.0, hidden.1)), "{param:?}");
        assert!(picture.at(visible.0, visible.1)[0] > 150, "{param:?}");
    }
}

#[test]
fn transitions_blend_the_two_clips_around_the_cut() {
    let scene_with = |kind: Option<TransitionKind>| {
        let mut scene = Scene::new(vec![
            (clip("a", 0, 1_000_000), &footage().red),
            (clip("b", 1_000_000, 700_000), &footage().blue),
        ]);
        scene.clip("b").adjust.transition_in = kind.map(|kind| ClipTransition {
            kind,
            duration_us: 400_000,
        });
        scene
    };
    let cut = scene_with(None);
    assert!(cut.render(950_000).at(0.5, 0.5)[0] > 150);
    assert!(cut.render(1_050_000).at(0.5, 0.5)[2] > 150);

    let dissolve = scene_with(Some(TransitionKind::CrossDissolve));
    let middle = dissolve.render(1_000_000).at(0.5, 0.5);
    assert!(middle[0] > 60 && middle[2] > 60, "{middle:?}");
    assert!(middle[0] < 190 && middle[2] < 190, "{middle:?}");
    assert!(dissolve.render(700_000).at(0.5, 0.5)[0] > 150);
    assert!(dissolve.render(1_300_000).at(0.5, 0.5)[2] > 150);

    let dip = scene_with(Some(TransitionKind::DipToBlack));
    assert!(dip.render(1_000_000).mean() < 12.0);
    assert!(dip.render(1_300_000).at(0.5, 0.5)[2] > 150);

    let white = scene_with(Some(TransitionKind::DipToWhite));
    assert!(white.render(1_000_000).mean() > 235.0);
    assert!(white.render(1_300_000).at(0.5, 0.5)[2] > 150);

    let flash = scene_with(Some(TransitionKind::FlashCut));
    assert!(flash.render(1_000_000).mean() > 220.0);

    let wipe = scene_with(Some(TransitionKind::LinearWipe));
    let wipe_mid = wipe.render(1_000_000);
    assert!(
        wipe_mid.at(0.2, 0.5)[2] > 150,
        "left half should be incoming blue"
    );
    assert!(
        wipe_mid.at(0.8, 0.5)[0] > 150,
        "right half should be outgoing red"
    );

    let split = scene_with(Some(TransitionKind::SplitOpen));
    let split_mid = split.render(1_000_000);
    assert!(
        split_mid.at(0.5, 0.5)[2] > 150,
        "center should be incoming blue"
    );
    assert!(
        split_mid.at(0.1, 0.5)[0] > 150,
        "outer edge should be outgoing red"
    );

    let shutter = scene_with(Some(TransitionKind::ShutterCut));
    assert!(
        shutter.render(820_000).mean() < 10.0,
        "shutter slice 0 black"
    );
    assert!(
        shutter.render(900_000).at(0.5, 0.5)[0] > 150,
        "shutter slice 1 outgoing red"
    );
    assert!(
        shutter.render(960_000).mean() < 10.0,
        "shutter slice 2 black"
    );
    assert!(
        shutter.render(1_040_000).at(0.5, 0.5)[2] > 150,
        "shutter slice 3 incoming blue"
    );
    assert!(
        shutter.render(1_100_000).mean() < 10.0,
        "shutter slice 4 black"
    );
    assert!(
        shutter.render(1_170_000).at(0.5, 0.5)[2] > 150,
        "shutter slice 5 incoming blue"
    );

    for kind in [
        TransitionKind::WhipPan,
        TransitionKind::WhipUp,
        TransitionKind::ZoomIn,
        TransitionKind::ZoomOut,
        TransitionKind::SpinCut,
        TransitionKind::GlitchCut,
        TransitionKind::SlideLeft,
    ] {
        let mut scene = Scene::new(vec![
            (clip("a", 0, 500_000), &footage().moving),
            (clip("b", 500_000, 400_000), &footage().halves),
        ]);
        let before = scene.render(480_000);
        scene.clip("b").adjust.transition_in = Some(ClipTransition {
            kind,
            duration_us: 300_000,
        });
        let changed = scene.render(480_000);
        assert!(changed.difference(&before) > 2.0, "{kind:?}");
        assert!(changed.mean() > 10.0, "{kind:?}");
    }
}

#[test]
fn shutter_flicker_alternates_black_and_frame_and_follows_speed_keyframes() {
    let mut scene = Scene::new(vec![(clip("a", 0, 1_500_000), &footage().red)]);
    assert!(scene.render(10_000).at(0.5, 0.5)[0] > 150);

    scene
        .clip("a")
        .set_impact_enabled(ClipParam::ShutterFlicker, true);
    scene
        .clip("a")
        .set_base_param(ClipParam::ShutterFlicker, 10.0);
    assert!(
        scene.render(10_000).mean() < 5.0,
        "first half cycle should be black"
    );
    assert!(
        scene.render(60_000).at(0.5, 0.5)[0] > 150,
        "second half cycle should be video"
    );
    assert!(scene.render(110_000).mean() < 5.0, "second cycle black");
    assert!(
        scene.render(160_000).at(0.5, 0.5)[0] > 150,
        "second cycle video"
    );

    scene
        .clip("a")
        .set_base_param(ClipParam::ShutterFlicker, 0.0);
    assert!(
        scene.render(10_000).at(0.5, 0.5)[0] > 150,
        "0 Hz stays visible"
    );

    scene
        .clip("a")
        .start_param_animation(ClipParam::ShutterFlicker, 0);
    scene
        .clip("a")
        .set_param_at(ClipParam::ShutterFlicker, 200_000, 0.0);
    scene
        .clip("a")
        .set_param_at(ClipParam::ShutterFlicker, 600_000, 20.0);
    scene
        .clip("a")
        .set_param_at(ClipParam::ShutterFlicker, 1_000_000, 0.0);

    assert!(
        scene.render(100_000).at(0.5, 0.5)[0] > 150,
        "0 Hz hold stays open"
    );
    assert!(
        scene.render(1_100_000).at(0.5, 0.5)[0] > 150,
        "post-ramp 0 Hz stays open"
    );

    let mut saw_black = false;
    let mut saw_video = false;
    for step in 0..30 {
        let t = 350_000 + step * 16_667;
        let mean = scene.render(t).mean();
        if mean < 5.0 {
            saw_black = true;
        } else if mean > 40.0 {
            saw_video = true;
        }
    }
    assert!(
        saw_black && saw_video,
        "keyframed ramp must alternate black and video"
    );
}

#[test]
fn beat_bindings_drive_the_picture_and_fade_after_the_hit() {
    let scene_with = |target: Option<BeatFxTarget>| {
        let mut scene = Scene::new(vec![(clip("a", 0, 1_200_000), &footage().moving)]);
        let sync = &mut scene.project.audio_sync;
        for kind in [BeatKind::Kick, BeatKind::Snare, BeatKind::Drop] {
            sync.markers.push(BeatMarker {
                id: format!("{kind:?}"),
                time_us: 300_000,
                kind,
                energy: 1.0,
                source: BeatSource::Manual,
            });
        }
        for binding in &mut sync.sync.fx_bindings {
            binding.enabled = Some(binding.target) == target;
        }
        scene
    };
    let plain = scene_with(None);
    for target in [
        BeatFxTarget::CameraShake,
        BeatFxTarget::PunchZoom,
        BeatFxTarget::ExposureFlash,
    ] {
        let scene = scene_with(Some(target));
        let near = |time_us| scene.render(time_us).difference(&plain.render(time_us));
        assert!(near(100_000) < 0.5, "{target:?} before the beat");
        let on_beat = near(333_333).max(near(350_000));
        assert!(on_beat > 1.0, "{target:?} on the beat: {on_beat}");
        assert!(near(1_150_000) < on_beat * 0.35, "{target:?} long after");
    }
    let mut strong = scene_with(Some(BeatFxTarget::ExposureFlash));
    let mild = strong.render(333_333).mean();
    for binding in &mut strong.project.audio_sync.sync.fx_bindings {
        binding.gain = 2.0;
    }
    assert!(strong.render(333_333).mean() > mild + 1.0);
}

#[test]
fn impact_sliders_reach_the_shader_and_follow_their_keyframes() {
    for (param, value) in [
        (ClipParam::CameraShake, 120.0),
        (ClipParam::PunchZoom, 60.0),
        (ClipParam::Glow, 2.5),
        (ClipParam::RgbSplit, 40.0),
    ] {
        let mut scene = Scene::new(vec![(clip("a", 0, 1_000_000), &footage().moving)]);
        let plain = scene.render(500_000);
        scene.clip("a").set_impact_enabled(param, true);
        scene.clip("a").set_base_param(param, value);
        let strong = scene.render(500_000).difference(&plain);
        assert!(strong > 0.8, "{param:?} changed {strong}");
        scene.clip("a").set_impact_enabled(param, false);
        assert!(
            scene.render(500_000).difference(&plain) < 0.3,
            "{param:?} off"
        );

        scene.clip("a").set_impact_enabled(param, true);
        scene.clip("a").set_base_param(param, 0.0);
        scene.clip("a").start_param_animation(param, 200_000);
        scene.clip("a").set_param_at(param, 800_000, value);
        let quiet = scene.render(150_000).difference(&{
            let mut off = Scene::new(vec![(clip("a", 0, 1_000_000), &footage().moving)]);
            off.clip("a").source_in_us = 200_000;
            off.render(150_000)
        });
        let loud = {
            let off = Scene::new(vec![(clip("a", 0, 1_000_000), &footage().moving)]);
            scene.render(816_667).difference(&off.render(816_667))
        };
        assert!(quiet < 0.3, "{param:?} starts at zero, got {quiet}");
        assert!(loud > 0.8, "{param:?} ends strong, got {loud}");
    }
}

#[test]
fn motion_blur_widens_moving_edges_only() {
    let mut scene = Scene::new(vec![(clip("a", 0, 1_000_000), &footage().moving)]);
    let edge_pixels = |picture: &Picture| {
        (0..WIDTH)
            .filter(|x| {
                let value = picture.at(*x as f32 / WIDTH as f32, 0.5)[0];
                (70..210).contains(&value)
            })
            .count()
    };
    let sharp = edge_pixels(&scene.render(400_000));
    let blur = &mut scene.clip("a").motion_blur;
    blur.enabled = true;
    blur.shutter_angle = 720.0;
    blur.blur_amount = 2.0;
    blur.samples = 32;
    blur.sensitivity = 1.0;
    let blurred = edge_pixels(&scene.render(400_000));
    assert!(blurred > sharp + 6, "{sharp} -> {blurred}");
}

#[test]
fn every_interpolation_engine_draws_an_in_between_frame() {
    let mut scene = Scene::new(vec![(clip("a", 0, 1_000_000), &footage().moving)]);
    let mut pictures = Vec::new();
    for engine in [
        VelocityEngine::Nearest,
        VelocityEngine::FrameBlend,
        VelocityEngine::WgslOpticalFlow,
    ] {
        scene.clip("a").velocity = VelocityConfig {
            enabled: true,
            engine,
            keyframes: vec![
                VelocityKeyframe::linear(0, 0.25),
                VelocityKeyframe::linear(1_000_000, 0.25),
            ],
            ..Default::default()
        };
        pictures.push(scene.render(433_333));
    }
    assert!(pictures[0].difference(&pictures[1]) > 0.2);
    assert!(pictures[1].difference(&pictures[2]) > 0.05);
    assert!(pictures.iter().all(|picture| picture.mean() > 20.0));
}

#[test]
fn quarter_resolution_preview_shows_the_same_picture() {
    let mut scene = Scene::new(vec![(clip("a", 0, 500_000), &footage().halves)]);
    scene.clip("a").set_base_param(ClipParam::Scale, 60.0);
    let (full, quarter) = (scene.render(100_000), scene.render_with(100_000, 4));
    assert!(quarter.rgba.len() * 8 < full.rgba.len());
    for (u, v) in [
        (0.05, 0.5),
        (0.35, 0.5),
        (0.65, 0.5),
        (0.95, 0.5),
        (0.35, 0.1),
    ] {
        let (a, b) = (full.at(u, v), quarter.at(u, v));
        assert!(
            a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 24),
            "({u},{v}) {a:?} vs {b:?}"
        );
    }
    assert_eq!(full.width, WIDTH);
    assert_eq!(full.rgba.len(), WIDTH * HEIGHT * 4);
}

#[test]
fn high_speed_whip_uses_linear_subframe_accumulation_motion_blur() {
    let mut scene = Scene::new(vec![(clip("a", 0, 500_000), &footage().moving)]);
    scene.clip("a").source_in_us = 100_000;
    scene.clip("a").velocity = VelocityConfig {
        enabled: true,
        keyframes: vec![
            VelocityKeyframe::linear(0, 3.5),
            VelocityKeyframe::linear(500_000, 3.5),
        ],
        ..Default::default()
    };
    scene.clip("a").motion_blur = MotionBlurConfig {
        enabled: false,
        ..Default::default()
    };
    let sharp = scene.render(160_000);
    let sharp_mid_count = (0..WIDTH)
        .filter(|&x| {
            let v = sharp.at(x as f32 / WIDTH as f32, 0.5)[0];
            v > 40 && v < 210
        })
        .count();

    scene.clip("a").motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_angle: 300.0,
        blur_amount: 1.2,
        samples: 16,
        sensitivity: 0.8,
        couple_to_speed: true,
        ..Default::default()
    };
    let blurred = scene.render(160_000);
    let blurred_mid_count = (0..WIDTH)
        .filter(|&x| {
            let v = blurred.at(x as f32 / WIDTH as f32, 0.5)[0];
            v > 40 && v < 210
        })
        .count();
    assert!(
        blurred_mid_count > sharp_mid_count + 12,
        "expected wide subframe-accumulated smear at 3.5x whip: sharp={sharp_mid_count} blurred={blurred_mid_count}"
    );
}

#[test]
fn odd_canvas_and_extreme_velocity_spikes_render_cleanly() {
    let dir = TempDir::new().expect("tempdir");
    let src_path = dir.path().join("non_mod16.mp4");
    let registry = vel_media::HardwareEncoderRegistry::probe();
    let (sw, sh) = (130u32, 74u32);
    let frames: Vec<Vec<u8>> = (0..18usize)
        .map(|f| {
            let mut rgba = vec![255u8; (sw * sh * 4) as usize];
            for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = (i as u32) % sw;
                let bar = (f as u32 * 7) % sw;
                if x.abs_diff(bar) < 8 {
                    px[..3].copy_from_slice(&[240, 210, 90]);
                } else {
                    px[..3].copy_from_slice(&[35, 90, 145]);
                }
            }
            rgba
        })
        .collect();
    vel_media::export_rgba8_video(
        &src_path,
        vel_media::VideoExportSpec {
            width: sw,
            height: sh,
            fps: Rational::FPS_60,
            codec: vel_schema::ExportCodec::H264,
            quality: vel_schema::ExportQualityPreset::Balanced,
            gop_size: Some(6),
        },
        &frames,
        &registry,
    )
    .expect("encode non-mod16 video");

    let mut scene = Scene::new(vec![(clip("a", 0, 500_000), &src_path)]);
    scene.clip("a").source_in_us = 0;
    scene.clip("a").velocity = VelocityConfig {
        enabled: true,
        keyframes: vec![
            VelocityKeyframe::linear(0, 0.05),
            VelocityKeyframe::linear(150_000, 20.0),
            VelocityKeyframe::linear(350_000, 0.05),
            VelocityKeyframe::linear(500_000, 15.0),
        ],
        ..Default::default()
    };
    scene.clip("a").motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_angle: 300.0,
        blur_amount: 1.0,
        samples: 12,
        sensitivity: 0.8,
        couple_to_speed: true,
        ..Default::default()
    };

    let snapshot = RenderSnapshot {
        project: Arc::new(scene.project),
        videos: Arc::new(scene.videos),
    };
    let mut compositor = Compositor::new(gpu());
    let epoch = AtomicU64::new(0);
    for (canvas, fill, time_us) in [
        ((321, 181), false, 80_000),
        ((321, 181), true, 180_000),
        ((181, 321), true, 320_000),
    ] {
        let outcome = compositor.compose(&ComposeRequest {
            snapshot: &snapshot,
            time_us,
            mode: RenderMode::Export {
                blur_samples: 12,
                output_fps: 60.0,
            },
            canvas,
            fills_canvas: fill,
            divisor: 1,
            guard: DecodeGuard {
                epoch: &epoch,
                expected: 0,
            },
            rife: &|_| None,
        });
        assert!(
            matches!(
                outcome,
                ComposeOutcome::Rendered | ComposeOutcome::Unchanged
            ),
            "odd canvas {canvas:?} failed to render: {outcome:?}"
        );
        compositor.graph().queue_readback();
        let rgba = compositor
            .graph()
            .take_readback()
            .expect("readback ok")
            .expect("readback pixels");
        assert_eq!(rgba.len(), (canvas.0 * canvas.1 * 4) as usize);
        let mean_luma = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| f32::from(p[0]) + f32::from(p[1]) + f32::from(p[2]))
            .sum::<f32>()
            / (rgba.len() as f32 * 0.75);
        assert!(
            mean_luma > 20.0,
            "odd canvas {canvas:?} rendered black: {mean_luma}"
        );
    }
}
