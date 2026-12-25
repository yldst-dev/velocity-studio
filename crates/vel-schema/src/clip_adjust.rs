use serde::{Deserialize, Serialize};

use crate::effects::{EffectNode, EffectParams, snap_blur_samples};
use crate::project::{BeatKind, Clip, EntityId, Track, new_entity_id};
use crate::time::TimeUs;

const KEYFRAME_MERGE_US: TimeUs = 8_000;
const CUT_TOLERANCE_US: TimeUs = 2_000;
const SHAKE_DEGREES_PER_PX: f32 = 0.05;
const MAX_SHAKE_DEGREES: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipTransform {
    pub position_x: f32,
    pub position_y: f32,
    pub scale: f32,
    pub rotation_deg: f32,
}

impl Default for ClipTransform {
    fn default() -> Self {
        Self {
            position_x: 0.0,
            position_y: 0.0,
            scale: 1.0,
            rotation_deg: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipCrop {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    CrossDissolve,
    DipToBlack,
    DipToWhite,
    FlashCut,
    WhipPan,
    WhipUp,
    ZoomIn,
    ZoomOut,
    SpinCut,
    GlitchCut,
    ShutterCut,
    SlideLeft,
    LinearWipe,
    SplitOpen,
}

impl TransitionKind {
    pub const ALL: [Self; 14] = [
        Self::CrossDissolve,
        Self::DipToBlack,
        Self::DipToWhite,
        Self::FlashCut,
        Self::WhipPan,
        Self::WhipUp,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::SpinCut,
        Self::GlitchCut,
        Self::ShutterCut,
        Self::SlideLeft,
        Self::LinearWipe,
        Self::SplitOpen,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::CrossDissolve => "Cross Dissolve",
            Self::DipToBlack => "Dip to Black",
            Self::DipToWhite => "Dip to White",
            Self::FlashCut => "Camera Flash",
            Self::WhipPan => "Whip Pan",
            Self::WhipUp => "Whip Up",
            Self::ZoomIn => "Zoom In",
            Self::ZoomOut => "Zoom Out",
            Self::SpinCut => "Spin Cut",
            Self::GlitchCut => "Glitch Cut",
            Self::ShutterCut => "Shutter Cut",
            Self::SlideLeft => "Slide Push",
            Self::LinearWipe => "Linear Wipe",
            Self::SplitOpen => "Split Curtain",
        }
    }

    pub fn default_duration_us(self) -> TimeUs {
        match self {
            Self::CrossDissolve => 500_000,
            Self::DipToBlack => 600_000,
            Self::DipToWhite => 400_000,
            Self::FlashCut => 250_000,
            Self::WhipPan | Self::WhipUp | Self::ZoomIn | Self::ZoomOut | Self::SpinCut => 300_000,
            Self::GlitchCut => 200_000,
            Self::ShutterCut => 300_000,
            Self::SlideLeft | Self::LinearWipe | Self::SplitOpen => 400_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipTransition {
    pub kind: TransitionKind,
    pub duration_us: TimeUs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipParam {
    PositionX,
    PositionY,
    Scale,
    Rotation,
    Opacity,
    CropLeft,
    CropRight,
    CropTop,
    CropBottom,
    VolumeDb,
    FadeIn,
    FadeOut,
    SceneCut,
    ShutterAngle,
    BlurAmount,
    BlurSamples,
    BlurSensitivity,
    CameraShake,
    PunchZoom,
    Glow,
    RgbSplit,
    ShutterFlicker,
}

impl ClipParam {
    pub const IMPACT: [Self; 5] = [
        Self::CameraShake,
        Self::PunchZoom,
        Self::Glow,
        Self::RgbSplit,
        Self::ShutterFlicker,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PositionX | Self::PositionY => "Position",
            Self::Scale => "Scale",
            Self::Rotation => "Rotation",
            Self::Opacity => "Opacity",
            Self::CropLeft => "Left",
            Self::CropRight => "Right",
            Self::CropTop => "Top",
            Self::CropBottom => "Bottom",
            Self::VolumeDb => "Volume",
            Self::FadeIn => "Fade In",
            Self::FadeOut => "Fade Out",
            Self::SceneCut => "Scene Cut",
            Self::ShutterAngle => "Shutter Angle",
            Self::BlurAmount => "Blur Amount",
            Self::BlurSamples => "Samples",
            Self::BlurSensitivity => "Sensitivity",
            Self::CameraShake => "Camera Shake",
            Self::PunchZoom => "Punch Zoom",
            Self::Glow => "Linear Glow",
            Self::RgbSplit => "RGB Split",
            Self::ShutterFlicker => "Shutter Flicker",
        }
    }

    pub fn range(self) -> (f32, f32) {
        match self {
            Self::PositionX | Self::PositionY => (-16_000.0, 16_000.0),
            Self::Scale => (1.0, 1_000.0),
            Self::Rotation => (-3_600.0, 3_600.0),
            Self::Opacity | Self::CropLeft | Self::CropRight | Self::CropTop | Self::CropBottom => {
                (0.0, 100.0)
            }
            Self::VolumeDb => (-60.0, 12.0),
            Self::FadeIn | Self::FadeOut => (0.0, 5.0),
            Self::SceneCut | Self::BlurSensitivity => (0.0, 1.0),
            Self::ShutterAngle => (0.0, 720.0),
            Self::BlurAmount => (0.0, 4.0),
            Self::BlurSamples => (8.0, 64.0),
            Self::CameraShake => (0.0, 200.0),
            Self::PunchZoom => (-50.0, 150.0),
            Self::Glow => (0.0, 3.0),
            Self::RgbSplit => (0.0, 60.0),
            Self::ShutterFlicker => (0.0, 60.0),
        }
    }

    pub fn default_value(self) -> f32 {
        match self {
            Self::Scale | Self::Opacity => 100.0,
            Self::SceneCut => 0.28,
            Self::ShutterAngle => 180.0,
            Self::BlurAmount => 1.0,
            Self::BlurSamples => 16.0,
            Self::BlurSensitivity => 0.70,
            Self::CameraShake => 12.0,
            Self::PunchZoom => 12.0,
            Self::Glow => 0.35,
            Self::RgbSplit => 6.0,
            Self::ShutterFlicker => 12.0,
            _ => 0.0,
        }
    }

    pub fn is_animatable(self) -> bool {
        !matches!(self, Self::VolumeDb | Self::FadeIn | Self::FadeOut)
    }

    pub fn is_audio(self) -> bool {
        !self.is_animatable()
    }

    pub fn clamp(self, value: f32) -> f32 {
        let (min, max) = self.range();
        if value.is_finite() {
            value.clamp(min, max)
        } else {
            self.default_value()
        }
    }

    fn effect_template(self) -> Option<EffectParams> {
        Some(match self {
            Self::CameraShake => EffectParams::DampedCameraShake {
                amplitude_px: 0.0,
                frequency_hz: 14.0,
                damping: 7.0,
                rotation_deg: 0.6,
                mirror_edges: true,
            },
            Self::PunchZoom => EffectParams::PunchZoom {
                scale: 1.0,
                anchor_x: 0.5,
                anchor_y: 0.5,
                attack_ms: 40,
                release_ms: 220,
            },
            Self::Glow => EffectParams::DualKawaseGlow {
                threshold: 0.8,
                intensity: 0.0,
                radius: 3.0,
                iterations: 3,
            },
            Self::RgbSplit => EffectParams::RadialRgbSplit {
                amount_px: 0.0,
                angle_deg: 0.0,
                falloff: 1.2,
            },
            Self::ShutterFlicker => EffectParams::ShutterFlicker {
                frequency_hz: 0.0,
                duty_cycle: 0.5,
            },
            _ => return None,
        })
    }

    fn matches_effect(self, params: &EffectParams) -> bool {
        matches!(
            (self, params),
            (Self::CameraShake, EffectParams::DampedCameraShake { .. })
                | (Self::PunchZoom, EffectParams::PunchZoom { .. })
                | (Self::Glow, EffectParams::DualKawaseGlow { .. })
                | (Self::RgbSplit, EffectParams::RadialRgbSplit { .. })
                | (Self::ShutterFlicker, EffectParams::ShutterFlicker { .. })
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ParamKeyframe {
    pub local_time_us: TimeUs,
    pub value: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamTrack {
    pub param: ClipParam,
    pub keyframes: Vec<ParamKeyframe>,
}

impl ParamTrack {
    pub fn value_at(&self, local_us: TimeUs) -> Option<f32> {
        let next = self
            .keyframes
            .partition_point(|kf| kf.local_time_us <= local_us);
        let last = self.keyframes.len().checked_sub(1)?;
        if next == 0 {
            let v = self.keyframes[0].value;
            return v.is_finite().then_some(v);
        }
        if next > last {
            let v = self.keyframes[last].value;
            return v.is_finite().then_some(v);
        }
        let (a, b) = (self.keyframes[next - 1], self.keyframes[next]);
        let dt = b.local_time_us.saturating_sub(a.local_time_us);
        if dt == 0 {
            return b.value.is_finite().then_some(b.value);
        }
        let t = (local_us.saturating_sub(a.local_time_us) as f32 / dt as f32).clamp(0.0, 1.0);
        let v = a.value + (b.value - a.value) * t;
        v.is_finite().then_some(v)
    }

    pub fn integral_seconds(&self, local_us: TimeUs) -> f64 {
        let Some(first) = self.keyframes.first() else {
            return 0.0;
        };
        let clamp_non_neg = |v: f32| {
            if v.is_finite() {
                f64::from(v.max(0.0))
            } else {
                0.0
            }
        };
        let first_v = clamp_non_neg(first.value);
        if local_us <= first.local_time_us {
            return first_v * (local_us as f64 / 1_000_000.0);
        }
        let mut total = first_v * (first.local_time_us as f64 / 1_000_000.0);
        for pair in self.keyframes.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if local_us <= a.local_time_us {
                break;
            }
            let va = clamp_non_neg(a.value);
            let vb = clamp_non_neg(b.value);
            let end = local_us.min(b.local_time_us);
            let seg_dt = b.local_time_us.saturating_sub(a.local_time_us);
            let used_dt = end.saturating_sub(a.local_time_us);
            if seg_dt == 0 || used_dt == 0 {
                continue;
            }
            let ratio = used_dt as f64 / seg_dt as f64;
            let v_end = va + (vb - va) * ratio;
            total += 0.5 * (va + v_end) * (used_dt as f64 / 1_000_000.0);
        }
        if let Some(last) = self.keyframes.last()
            && local_us > last.local_time_us
        {
            total +=
                clamp_non_neg(last.value) * ((local_us - last.local_time_us) as f64 / 1_000_000.0);
        }
        total
    }

    fn upsert(&mut self, local_time_us: TimeUs, value: f32) {
        if let Some(existing) = self
            .keyframes
            .iter_mut()
            .find(|kf| kf.local_time_us.abs_diff(local_time_us) < KEYFRAME_MERGE_US)
        {
            existing.value = value;
            return;
        }
        let at = self
            .keyframes
            .partition_point(|kf| kf.local_time_us < local_time_us);
        self.keyframes.insert(
            at,
            ParamKeyframe {
                local_time_us,
                value,
            },
        );
    }

    pub fn shifted(&self, delta_us: i64) -> Self {
        let head_time = if delta_us < 0 {
            delta_us.unsigned_abs()
        } else {
            0
        };
        let head = self.value_at(head_time);
        let mut keyframes: Vec<ParamKeyframe> = self
            .keyframes
            .iter()
            .filter_map(|kf| {
                let shifted = i128::from(kf.local_time_us) + i128::from(delta_us);
                Some(ParamKeyframe {
                    local_time_us: u64::try_from(shifted).ok()?,
                    value: kf.value,
                })
            })
            .collect();
        if keyframes.len() < self.keyframes.len()
            && keyframes.first().is_none_or(|kf| kf.local_time_us > 0)
            && let Some(value) = head
        {
            keyframes.insert(
                0,
                ParamKeyframe {
                    local_time_us: 0,
                    value,
                },
            );
        }
        Self {
            param: self.param,
            keyframes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipAdjustments {
    pub transform: ClipTransform,
    pub crop: ClipCrop,
    pub fade_in_us: TimeUs,
    pub fade_out_us: TimeUs,
    pub transition_in: Option<ClipTransition>,
    pub param_tracks: Vec<ParamTrack>,
    #[serde(default)]
    pub group_id: Option<EntityId>,
    #[serde(default)]
    pub impact_intensity: f32,
    #[serde(default)]
    pub whip_entry: bool,
    #[serde(default)]
    pub whip_exit: bool,
}

impl ClipAdjustments {
    pub fn has_placement(&self) -> bool {
        self.transform != ClipTransform::default() || self.crop != ClipCrop::default()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TransitionWindow<'t> {
    pub start_us: TimeUs,
    pub end_us: TimeUs,
    pub outgoing: Option<&'t Clip>,
}

impl TransitionWindow<'_> {
    pub fn progress_at(&self, time_us: TimeUs) -> Option<f32> {
        (time_us >= self.start_us && time_us < self.end_us)
            .then(|| (time_us - self.start_us) as f32 / (self.end_us - self.start_us) as f32)
    }
}

impl Track {
    pub fn clip_ending_at(&self, cut_us: TimeUs) -> Option<&Clip> {
        self.clips
            .iter()
            .find(|clip| !clip.muted && clip.end_us().abs_diff(cut_us) <= CUT_TOLERANCE_US)
    }

    pub fn transition_window(&self, incoming: &Clip) -> Option<TransitionWindow<'_>> {
        let transition = incoming.adjust.transition_in?;
        let cut_us = incoming.timeline_start_us;
        Some(match self.clip_ending_at(cut_us) {
            Some(outgoing) => {
                let half = (transition.duration_us / 2)
                    .min(outgoing.duration_us / 2)
                    .min(incoming.duration_us / 2)
                    .max(1);
                TransitionWindow {
                    start_us: cut_us.saturating_sub(half),
                    end_us: cut_us.saturating_add(half),
                    outgoing: Some(outgoing),
                }
            }
            None => TransitionWindow {
                start_us: cut_us,
                end_us: cut_us
                    .saturating_add(transition.duration_us.clamp(1, incoming.duration_us.max(1))),
                outgoing: None,
            },
        })
    }
}

impl Clip {
    pub fn end_us(&self) -> TimeUs {
        self.timeline_start_us.saturating_add(self.duration_us)
    }

    pub fn base_param(&self, param: ClipParam) -> f32 {
        let adjust = &self.adjust;
        match param {
            ClipParam::PositionX => adjust.transform.position_x,
            ClipParam::PositionY => adjust.transform.position_y,
            ClipParam::Scale => adjust.transform.scale * 100.0,
            ClipParam::Rotation => adjust.transform.rotation_deg,
            ClipParam::Opacity => self.opacity * 100.0,
            ClipParam::CropLeft => adjust.crop.left * 100.0,
            ClipParam::CropRight => adjust.crop.right * 100.0,
            ClipParam::CropTop => adjust.crop.top * 100.0,
            ClipParam::CropBottom => adjust.crop.bottom * 100.0,
            ClipParam::VolumeDb => self.volume_db,
            ClipParam::FadeIn => adjust.fade_in_us as f32 / 1_000_000.0,
            ClipParam::FadeOut => adjust.fade_out_us as f32 / 1_000_000.0,
            ClipParam::SceneCut => self.velocity.scene_change_threshold,
            ClipParam::ShutterAngle => self.motion_blur.shutter_angle,
            ClipParam::BlurAmount => self.motion_blur.blur_amount,
            ClipParam::BlurSamples => self.motion_blur.samples as f32,
            ClipParam::BlurSensitivity => self.motion_blur.sensitivity,
            ClipParam::CameraShake
            | ClipParam::PunchZoom
            | ClipParam::Glow
            | ClipParam::RgbSplit
            | ClipParam::ShutterFlicker => self
                .impact_node(param)
                .map_or_else(|| param.default_value(), |node| effect_value(&node.params)),
        }
    }

    pub fn set_base_param(&mut self, param: ClipParam, value: f32) {
        let value = param.clamp(value);
        let adjust = &mut self.adjust;
        match param {
            ClipParam::PositionX => adjust.transform.position_x = value,
            ClipParam::PositionY => adjust.transform.position_y = value,
            ClipParam::Scale => adjust.transform.scale = value / 100.0,
            ClipParam::Rotation => adjust.transform.rotation_deg = value,
            ClipParam::Opacity => self.opacity = value / 100.0,
            ClipParam::CropLeft => adjust.crop.left = value / 100.0,
            ClipParam::CropRight => adjust.crop.right = value / 100.0,
            ClipParam::CropTop => adjust.crop.top = value / 100.0,
            ClipParam::CropBottom => adjust.crop.bottom = value / 100.0,
            ClipParam::VolumeDb => self.volume_db = value,
            ClipParam::FadeIn => adjust.fade_in_us = seconds_to_us(value).min(self.duration_us),
            ClipParam::FadeOut => adjust.fade_out_us = seconds_to_us(value).min(self.duration_us),
            ClipParam::SceneCut => self.velocity.scene_change_threshold = value,
            ClipParam::ShutterAngle => self.motion_blur.shutter_angle = value,
            ClipParam::BlurAmount => self.motion_blur.blur_amount = value,
            ClipParam::BlurSamples => {
                self.motion_blur.samples = snap_blur_samples(value.round() as u32);
            }
            ClipParam::BlurSensitivity => self.motion_blur.sensitivity = value,
            ClipParam::CameraShake
            | ClipParam::PunchZoom
            | ClipParam::Glow
            | ClipParam::RgbSplit
            | ClipParam::ShutterFlicker => {
                if let Some(node) = self.impact_node_or_insert(param) {
                    set_effect_value(&mut node.params, value);
                }
            }
        }
    }

    fn impact_node(&self, param: ClipParam) -> Option<&EffectNode> {
        self.effects
            .iter()
            .find(|node| param.matches_effect(&node.params))
    }

    fn impact_node_or_insert(&mut self, param: ClipParam) -> Option<&mut EffectNode> {
        let index = match self
            .effects
            .iter()
            .position(|node| param.matches_effect(&node.params))
        {
            Some(index) => index,
            None => {
                let mut params = param.effect_template()?;
                set_effect_value(&mut params, param.default_value());
                self.effects.push(EffectNode {
                    id: new_entity_id(),
                    enabled: false,
                    params,
                    beat_binding: None,
                });
                self.effects.len() - 1
            }
        };
        self.effects.get_mut(index)
    }

    pub fn is_impact_enabled(&self, param: ClipParam) -> bool {
        self.impact_node(param).is_some_and(|node| node.enabled)
    }

    pub fn set_impact_enabled(&mut self, param: ClipParam, enabled: bool) {
        if let Some(node) = self.impact_node_or_insert(param) {
            node.enabled = enabled;
        }
    }

    pub fn param_track(&self, param: ClipParam) -> Option<&ParamTrack> {
        self.adjust
            .param_tracks
            .iter()
            .find(|track| track.param == param)
    }

    pub fn param_at(&self, param: ClipParam, local_us: TimeUs) -> f32 {
        self.param_track(param)
            .and_then(|track| track.value_at(local_us))
            .unwrap_or_else(|| self.base_param(param))
    }

    pub fn set_param_at(&mut self, param: ClipParam, local_us: TimeUs, value: f32) {
        let value = param.clamp(value);
        let local_us = local_us.min(self.duration_us);
        match self
            .adjust
            .param_tracks
            .iter_mut()
            .find(|track| track.param == param)
        {
            Some(track) => track.upsert(local_us, value),
            None => self.set_base_param(param, value),
        }
    }

    pub fn start_param_animation(&mut self, param: ClipParam, local_us: TimeUs) {
        if !param.is_animatable() || self.param_track(param).is_some() {
            return;
        }
        let value = self.base_param(param);
        if param.effect_template().is_some() {
            self.set_base_param(param, value);
        }
        self.adjust.param_tracks.push(ParamTrack {
            param,
            keyframes: vec![ParamKeyframe {
                local_time_us: local_us.min(self.duration_us),
                value,
            }],
        });
    }

    pub fn stop_param_animation(&mut self, param: ClipParam, local_us: TimeUs) {
        let value = self.param_at(param, local_us);
        self.adjust
            .param_tracks
            .retain(|track| track.param != param);
        self.set_base_param(param, value);
    }

    pub fn resolved_at(&self, local_us: TimeUs) -> Self {
        let mut resolved = self.clone();
        for track in &self.adjust.param_tracks {
            if let Some(value) = track.value_at(local_us) {
                resolved.set_base_param(track.param, value);
            }
        }
        resolved
    }

    pub fn shutter_flicker_closed(&self, local_us: TimeUs) -> bool {
        let Some(node) = self.impact_node(ClipParam::ShutterFlicker) else {
            return false;
        };
        if !node.enabled {
            return false;
        }
        let duty = match node.params {
            EffectParams::ShutterFlicker { duty_cycle, .. } if duty_cycle.is_finite() => {
                f64::from(duty_cycle.clamp(0.05, 0.95))
            }
            _ => 0.5,
        };
        let freq = self.param_at(ClipParam::ShutterFlicker, local_us);
        if !freq.is_finite() || freq <= 0.001 {
            return false;
        }
        let cycles = match self.param_track(ClipParam::ShutterFlicker) {
            Some(track) => track.integral_seconds(local_us),
            None => f64::from(freq) * (local_us as f64 / 1_000_000.0),
        };
        (cycles + 1e-3).rem_euclid(1.0) < duty
    }
}

fn seconds_to_us(seconds: f32) -> TimeUs {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (f64::from(seconds) * 1_000_000.0).round() as TimeUs
}

fn effect_value(params: &EffectParams) -> f32 {
    match params {
        EffectParams::DampedCameraShake { amplitude_px, .. } => *amplitude_px,
        EffectParams::PunchZoom { scale, .. } => (scale - 1.0) * 100.0,
        EffectParams::DualKawaseGlow { intensity, .. } => *intensity,
        EffectParams::RadialRgbSplit { amount_px, .. } => *amount_px,
        EffectParams::ShutterFlicker { frequency_hz, .. } => *frequency_hz,
        _ => 0.0,
    }
}

fn set_effect_value(params: &mut EffectParams, value: f32) {
    match params {
        EffectParams::DampedCameraShake {
            amplitude_px,
            rotation_deg,
            ..
        } => {
            *amplitude_px = value;
            *rotation_deg = (value * SHAKE_DEGREES_PER_PX).min(MAX_SHAKE_DEGREES);
        }
        EffectParams::PunchZoom { scale, .. } => *scale = 1.0 + value / 100.0,
        EffectParams::DualKawaseGlow { intensity, .. } => *intensity = value,
        EffectParams::RadialRgbSplit { amount_px, .. } => *amount_px = value,
        EffectParams::ShutterFlicker { frequency_hz, .. } => *frequency_hz = value,
        _ => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeatDetectionConfig {
    pub kick_low_hz: f32,
    pub kick_high_hz: f32,
    pub kick_sensitivity: f32,
    pub snare_low_hz: f32,
    pub snare_high_hz: f32,
    pub drop_threshold: f32,
}

impl Default for BeatDetectionConfig {
    fn default() -> Self {
        Self {
            kick_low_hz: 40.0,
            kick_high_hz: 120.0,
            kick_sensitivity: 0.5,
            snare_low_hz: 150.0,
            snare_high_hz: 1_500.0,
            drop_threshold: 0.5,
        }
    }
}

impl BeatDetectionConfig {
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        let pick = |value: f32, fallback: f32, min: f32, max: f32| {
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                fallback
            }
        };
        let kick_low_hz = pick(self.kick_low_hz, defaults.kick_low_hz, 20.0, 400.0);
        let snare_low_hz = pick(self.snare_low_hz, defaults.snare_low_hz, 80.0, 8_000.0);
        Self {
            kick_low_hz,
            kick_high_hz: pick(
                self.kick_high_hz,
                defaults.kick_high_hz,
                kick_low_hz + 20.0,
                500.0,
            ),
            kick_sensitivity: pick(self.kick_sensitivity, defaults.kick_sensitivity, 0.0, 1.0),
            snare_low_hz,
            snare_high_hz: pick(
                self.snare_high_hz,
                defaults.snare_high_hz,
                snare_low_hz + 50.0,
                12_000.0,
            ),
            drop_threshold: pick(self.drop_threshold, defaults.drop_threshold, 0.0, 1.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BeatFxTarget {
    CameraShake,
    PunchZoom,
    ExposureFlash,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BeatFxBinding {
    pub target: BeatFxTarget,
    pub marker_kind: BeatKind,
    pub enabled: bool,
    pub gain: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeatSyncSettings {
    pub detection: BeatDetectionConfig,
    pub grid_division: u32,
    pub grid_offset_ms: i32,
    pub fx_bindings: Vec<BeatFxBinding>,
}

impl Default for BeatSyncSettings {
    fn default() -> Self {
        let binding = |target, marker_kind, gain| BeatFxBinding {
            target,
            marker_kind,
            enabled: false,
            gain,
        };
        Self {
            detection: BeatDetectionConfig::default(),
            grid_division: 4,
            grid_offset_ms: 0,
            fx_bindings: vec![
                binding(BeatFxTarget::CameraShake, BeatKind::Kick, 1.25),
                binding(BeatFxTarget::PunchZoom, BeatKind::Drop, 1.40),
                binding(BeatFxTarget::ExposureFlash, BeatKind::Snare, 0.60),
            ],
        }
    }
}

impl BeatSyncSettings {
    pub fn grid_step_us(&self, bpm: f32) -> Option<f64> {
        if !(20.0..=400.0).contains(&bpm) {
            return None;
        }
        Some(240_000_000.0 / f64::from(bpm) / f64::from(self.grid_division.clamp(1, 64)))
    }

    pub fn nearest_grid_us(&self, bpm: f32, origin_us: TimeUs, time_us: TimeUs) -> Option<TimeUs> {
        let step = self.grid_step_us(bpm)?;
        let origin = origin_us as f64 + f64::from(self.grid_offset_ms) * 1_000.0;
        let index = ((time_us as f64 - origin) / step).round();
        Some((origin + index * step).max(0.0).round() as TimeUs)
    }

    pub fn active_effects(&self) -> Vec<EffectNode> {
        self.fx_bindings
            .iter()
            .filter(|binding| binding.enabled)
            .map(|binding| EffectNode {
                id: format!("beat-fx-{:?}", binding.target),
                enabled: true,
                params: match binding.target {
                    BeatFxTarget::CameraShake => EffectParams::DampedCameraShake {
                        amplitude_px: 14.0,
                        frequency_hz: 13.0,
                        damping: 9.0,
                        rotation_deg: 0.5,
                        mirror_edges: true,
                    },
                    BeatFxTarget::PunchZoom => EffectParams::PunchZoom {
                        scale: 1.12,
                        anchor_x: 0.5,
                        anchor_y: 0.5,
                        attack_ms: 30,
                        release_ms: 260,
                    },
                    BeatFxTarget::ExposureFlash => EffectParams::KillFlashPulse {
                        exposure_ev: 1.2,
                        contrast: 1.0,
                        desaturate: 0.0,
                        attack_ms: 15,
                        release_ms: 180,
                    },
                },
                beat_binding: Some(crate::effects::BeatBinding {
                    target_param: "intensity".to_string(),
                    marker_kind: binding.marker_kind,
                    gain: if binding.gain.is_finite() {
                        binding.gain.clamp(0.0, 4.0)
                    } else {
                        1.0
                    },
                    decay_ms: 240,
                }),
            })
            .collect()
    }
}
