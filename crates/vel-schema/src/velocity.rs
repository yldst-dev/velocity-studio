use serde::{Deserialize, Serialize};

use crate::project::{EntityId, new_entity_id};
use crate::time::TimeUs;

pub const MIN_VELOCITY_SPEED: f32 = 0.05;
pub const MAX_VELOCITY_SPEED: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VelocityEngine {
    #[default]
    RifeV4,
    WgslOpticalFlow,
    FrameBlend,
    Nearest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VelocityKeyframe {
    pub id: EntityId,
    pub local_time_us: TimeUs,
    pub speed: f32,
    pub handle_in: [f32; 2],
    pub handle_out: [f32; 2],
}

impl VelocityKeyframe {
    pub fn linear(local_time_us: TimeUs, speed: f32) -> Self {
        let safe_speed = if speed.is_finite() {
            speed.clamp(MIN_VELOCITY_SPEED, MAX_VELOCITY_SPEED)
        } else {
            1.0
        };
        Self {
            id: new_entity_id(),
            local_time_us,
            speed: safe_speed,
            handle_in: [0.33, 0.0],
            handle_out: [0.33, 0.0],
        }
    }

    pub fn sanitized(mut self) -> Self {
        self.speed = if self.speed.is_finite() {
            self.speed.clamp(MIN_VELOCITY_SPEED, MAX_VELOCITY_SPEED)
        } else {
            1.0
        };
        self.handle_in[0] = sanitize_unit(self.handle_in[0]);
        self.handle_in[1] = sanitize_finite(self.handle_in[1]);
        self.handle_out[0] = sanitize_unit(self.handle_out[0]);
        self.handle_out[1] = sanitize_finite(self.handle_out[1]);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VelocityConfig {
    pub enabled: bool,
    pub engine: VelocityEngine,
    pub scene_change_threshold: f32,
    #[serde(default = "default_scene_cut_safe")]
    pub scene_cut_safe: bool,
    pub uhd_internal_scale: f32,
    pub preserve_audio_pitch: bool,
    pub keyframes: Vec<VelocityKeyframe>,
}

fn default_scene_cut_safe() -> bool {
    true
}

impl Default for VelocityConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            engine: VelocityEngine::RifeV4,
            scene_change_threshold: 0.28,
            scene_cut_safe: true,
            uhd_internal_scale: 0.75,
            preserve_audio_pitch: true,
            keyframes: Vec::new(),
        }
    }
}

impl VelocityConfig {
    pub fn sanitized(mut self) -> Self {
        self.scene_change_threshold = if self.scene_change_threshold.is_finite() {
            self.scene_change_threshold.clamp(0.0, 1.0)
        } else {
            0.28
        };
        self.uhd_internal_scale = if self.uhd_internal_scale.is_finite() {
            self.uhd_internal_scale.clamp(0.5, 1.0)
        } else {
            0.75
        };
        self.keyframes = self
            .keyframes
            .into_iter()
            .map(VelocityKeyframe::sanitized)
            .collect();
        self.keyframes.sort_by_key(|k| k.local_time_us);
        self
    }
}

fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitize_finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}
