pub mod context;
pub mod impact;
pub mod lut;
pub mod pipeline;
pub mod presenter;
pub mod rife;
pub mod scene_cut;
mod timer;

use thiserror::Error;
use wgpu::Backends;

pub use context::{GpuContext, SelectedAdapterMeta};
pub use impact::{
    EvaluatedImpactState, SpatialImpactContext, apply_spatial_velocity_impact,
    evaluate_impact_effects,
};
pub use lut::CubeLut3D;
pub use pipeline::{
    FrameRenderParams, LayerPlacement, LinearRenderGraph, RenderedFrameOutput, SubframeNv12,
};
pub use presenter::{
    ClampedScissorRect, PresentStatus, StageStyle, StageView, SurfacePresenter,
    clamp_viewport_to_surface, compute_aspect_fit_rect,
};
pub use rife::{
    DEFAULT_RIFE_MODEL_ID, DEFAULT_RIFE_MODEL_SHA256, DEFAULT_RIFE_MODEL_URL, ModelBootstrapper,
    ModelSpec, Nv12InputFrame, RifeEngine, default_rife_model_spec,
};
pub use scene_cut::{
    FrameDiscontinuity, accumulate_subframes_linear_rgba8, compute_discontinuity_nv12,
    compute_luma_sad_rgba8, flash_blur_gain, is_hard_scene_cut, subframe_blend_ratio,
};
pub use vel_schema::{VelocitySample, VelocityTimeLut};

pub const LINEAR_WORKING_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[derive(Debug, Error)]
pub enum GpuError {
    #[error("No compatible GPU adapter found")]
    AdapterNotFound,
    #[error("Failed to create GPU device: {0}")]
    DeviceRequest(String),
    #[error("ONNX Runtime error: {0}")]
    OnnxRuntime(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionProviderKind {
    CoreMlCpuAndGpu,
    TensorRt,
    Cuda,
    DirectMl,
    Cpu,
}

pub fn preferred_wgpu_backends() -> Backends {
    #[cfg(target_os = "macos")]
    {
        Backends::METAL
    }
    #[cfg(target_os = "windows")]
    {
        Backends::DX12 | Backends::VULKAN
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Backends::VULKAN
    }
}

pub fn preferred_ort_providers() -> &'static [ExecutionProviderKind] {
    #[cfg(target_os = "macos")]
    {
        &[
            ExecutionProviderKind::CoreMlCpuAndGpu,
            ExecutionProviderKind::Cpu,
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &[
            ExecutionProviderKind::TensorRt,
            ExecutionProviderKind::Cuda,
            ExecutionProviderKind::DirectMl,
            ExecutionProviderKind::Cpu,
        ]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        &[ExecutionProviderKind::Cpu]
    }
}
