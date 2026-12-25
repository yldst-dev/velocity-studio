pub mod cache;
mod color;
pub mod decoder;
pub mod encoders;
pub mod export;
pub mod highlights;
pub mod probe;
pub mod streaming;
pub mod thumbnails;

use std::sync::LazyLock;

use sysinfo::System;
use thiserror::Error;
use vel_schema::ExportQualityPreset;

pub use cache::{CachedFrame, FrameRingCache, ScrubThrottle};
pub use decoder::{
    DecodedVideoFrame, DecodedVideoSequence, FreezeFallbackTracker, decode_video_to_rgba8,
};
pub use encoders::{
    HardwareEncoderRegistry, ProbedEncoder, encoder_options_for_preset, ensure_ffmpeg_init,
    preferred_ffmpeg_hw_device_types, probe_encoder_dummy,
};
pub use export::{
    ExportStats, StreamingVideoExporter, VideoExportSpec, export_rgba8_video,
    export_rgba8_video_with_audio, transcode_cfr_short_gop_proxy, transcode_proxy_with_progress,
};
pub use highlights::scan_kill_highlights;
pub use probe::{VideoProbeInfo, diagnostic_if_vfr, probe_video_file};
pub use streaming::{
    FrameTimeline, Nv12Frame, PacketIndexEntry, SharedNv12Cache, StreamingVideoDecoder,
    extract_audio_pcm_48k_stereo, scan_packet_index,
};
pub use thumbnails::{FilmstripInfo, generate_video_filmstrip_webp, write_wav_stereo_16bit};

pub const DEFAULT_RING_BACK_SLOTS: usize = 16;
pub const DEFAULT_RING_FORWARD_SLOTS: usize = 32;
pub const PROXY_MAX_GOP_SIZE: u32 = 8;

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("FFmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("No compatible encoder available for codec {0}")]
    NoEncoderAvailable(String),
    #[error("Decode aborted")]
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareDecodeBackend {
    VideoToolbox,
    D3d11va,
    D3d12va,
    Vulkan,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBudget {
    pub total_system_bytes: u64,
    pub frame_cache_budget_bytes: u64,
    pub max_cached_rgba16f_frames: usize,
}

pub fn preferred_decode_backends() -> &'static [HardwareDecodeBackend] {
    #[cfg(target_os = "macos")]
    {
        &[
            HardwareDecodeBackend::VideoToolbox,
            HardwareDecodeBackend::Software,
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &[
            HardwareDecodeBackend::D3d11va,
            HardwareDecodeBackend::D3d12va,
            HardwareDecodeBackend::Vulkan,
            HardwareDecodeBackend::Software,
        ]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        &[
            HardwareDecodeBackend::Vulkan,
            HardwareDecodeBackend::Software,
        ]
    }
}

pub fn compute_frame_cache_budget(width: u32, height: u32) -> MemoryBudget {
    static TOTAL_SYSTEM_BYTES: LazyLock<u64> = LazyLock::new(|| {
        let mut sys = System::new();
        sys.refresh_memory();
        sys.total_memory()
    });
    let total = *TOTAL_SYSTEM_BYTES;
    let budget = (total as f64 * 0.15) as u64;
    let bytes_per_frame = u64::from(width.max(16)) * u64::from(height.max(16)) * 8;
    let max_frames = (budget / bytes_per_frame.max(1)).clamp(
        4,
        (DEFAULT_RING_BACK_SLOTS + DEFAULT_RING_FORWARD_SLOTS) as u64,
    ) as usize;

    MemoryBudget {
        total_system_bytes: total,
        frame_cache_budget_bytes: budget,
        max_cached_rgba16f_frames: max_frames,
    }
}

pub fn quality_preset_crf_equivalent(preset: ExportQualityPreset) -> u32 {
    match preset {
        ExportQualityPreset::Draft => 28,
        ExportQualityPreset::Balanced => 21,
        ExportQualityPreset::High => 16,
        ExportQualityPreset::VisuallyLossless => 10,
    }
}
