use serde::{Deserialize, Serialize};

use crate::fragmovie::{DepthFxConfig, ForegroundGlowConfig};
use crate::project::{BeatKind, EntityId};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        let clamped_x = clamp_unit(x);
        let clamped_y = clamp_unit(y);
        let max_w = (1.0 - clamped_x).max(0.0);
        let max_h = (1.0 - clamped_y).max(0.0);
        Self {
            x: clamped_x,
            y: clamped_y,
            width: clamp_unit(width).min(max_w),
            height: clamp_unit(height).min(max_h),
        }
    }

    pub fn center_crosshair_preset() -> Self {
        Self::new(0.47, 0.45, 0.06, 0.10)
    }

    pub fn top_right_killfeed_preset() -> Self {
        Self::new(0.72, 0.03, 0.26, 0.22)
    }

    pub fn top_left_minimap_preset() -> Self {
        Self::new(0.02, 0.03, 0.18, 0.28)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MotionVectorSource {
    #[default]
    RifeFlow,
    WgslOpticalFlow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HudProtectionConfig {
    pub enabled: bool,
    pub static_threshold: f32,
    pub preset_zones: Vec<NormalizedRect>,
}

impl Default for HudProtectionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            static_threshold: 0.015,
            preset_zones: vec![
                NormalizedRect::center_crosshair_preset(),
                NormalizedRect::top_right_killfeed_preset(),
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionBlurConfig {
    pub enabled: bool,
    pub shutter_angle: f32,
    pub blur_amount: f32,
    pub samples: u32,
    pub sensitivity: f32,
    pub vector_source: MotionVectorSource,
    #[serde(default)]
    pub couple_to_speed: bool,
    pub hud_protection: HudProtectionConfig,
}

impl Default for MotionBlurConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            shutter_angle: 180.0,
            blur_amount: 1.0,
            samples: 16,
            sensitivity: 0.70,
            vector_source: MotionVectorSource::RifeFlow,
            couple_to_speed: false,
            hud_protection: HudProtectionConfig::default(),
        }
    }
}

impl MotionBlurConfig {
    pub fn sanitized(mut self) -> Self {
        self.shutter_angle = if self.shutter_angle.is_finite() {
            self.shutter_angle.clamp(0.0, 720.0)
        } else {
            180.0
        };
        self.blur_amount = if self.blur_amount.is_finite() {
            self.blur_amount.clamp(0.0, 4.0)
        } else {
            1.0
        };
        self.samples = snap_blur_samples(self.samples);
        self.sensitivity = clamp_unit(self.sensitivity);
        self.hud_protection.static_threshold = clamp_unit(self.hud_protection.static_threshold);
        self.hud_protection.preset_zones = self
            .hud_protection
            .preset_zones
            .into_iter()
            .map(|r| NormalizedRect::new(r.x, r.y, r.width, r.height))
            .collect();
        self
    }
}

pub fn snap_blur_samples(samples: u32) -> u32 {
    match samples {
        0..=11 => 8,
        12..=23 => 16,
        24..=47 => 32,
        _ => 64,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatBinding {
    pub target_param: String,
    pub marker_kind: BeatKind,
    pub gain: f32,
    pub decay_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum EffectParams {
    PunchZoom {
        scale: f32,
        anchor_x: f32,
        anchor_y: f32,
        attack_ms: u32,
        release_ms: u32,
    },
    DampedCameraShake {
        amplitude_px: f32,
        frequency_hz: f32,
        damping: f32,
        rotation_deg: f32,
        mirror_edges: bool,
    },
    DualKawaseGlow {
        threshold: f32,
        intensity: f32,
        radius: f32,
        iterations: u32,
    },
    RadialRgbSplit {
        amount_px: f32,
        angle_deg: f32,
        falloff: f32,
    },
    DepthSegmentationFx {
        depth: DepthFxConfig,
        foreground_glow: ForegroundGlowConfig,
    },
    KillFlashPulse {
        exposure_ev: f32,
        contrast: f32,
        desaturate: f32,
        attack_ms: u32,
        release_ms: u32,
    },
    ShutterFlicker {
        frequency_hz: f32,
        #[serde(default = "default_shutter_duty")]
        duty_cycle: f32,
    },
}

fn default_shutter_duty() -> f32 {
    0.5
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectNode {
    pub id: EntityId,
    pub enabled: bool,
    pub params: EffectParams,
    pub beat_binding: Option<BeatBinding>,
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
