pub mod catalog;
pub mod director;
pub mod montage_assembler;
pub mod vod_scanner;

use thiserror::Error;

pub use catalog::{
    AI_MODEL_CATALOG, AiModelManifestEntry, ModelStatus, ModelTier,
    all_catalog_licenses_are_permissive, inspect_catalog_status,
};
pub use director::{compile_director_prompt_offline, compile_director_prompt_with_optional_llm};
pub use montage_assembler::{
    ChoreographyPlacement, ChoreographyPlan, KillGapKind, KillTake, MusicalSlot, PlacementRole,
    RoughCutPlan, SlotVariantRing, assemble_ai_rough_cut, assemble_auto_twixtor_choreography,
    assign_clips_ot_beam_dp, build_musical_slots, build_virtual_beat_track, classify_kill_gap,
    partition_kill_takes, select_continuous_beat_span, select_optimal_bgm_window,
    sinkhorn_dual_potentials,
};
pub use vod_scanner::{
    AssetScanReport, FrameFlowSample, OneShotPrototype, classify_and_scan_asset,
    classify_clip_role, cosine_similarity_64, detect_combat_audio_transients,
    detect_weapon_bounce_before_kill, extract_best_footage_segments, extract_nv12_roi_descriptor,
    scan_vod_highlights_multimodal,
};

#[derive(Debug, Error)]
pub enum AiError {
    #[error("Media error: {0}")]
    Media(#[from] vel_media::MediaError),
    #[error("Audio error: {0}")]
    Audio(#[from] vel_audio::AudioError),
    #[error("GPU error: {0}")]
    Gpu(#[from] vel_gpu::GpuError),
    #[error("AI pipeline error: {0}")]
    Pipeline(String),
}
