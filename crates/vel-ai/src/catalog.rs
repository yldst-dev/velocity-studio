use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelTier {
    BundledCore,
    HighlightPack,
    MusicStemPack,
    DepthVfxPack,
    SmartRotoPack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiModelManifestEntry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub file_name: &'static str,
    pub license: &'static str,
    pub fp16_size_mb: u32,
    pub tier: ModelTier,
    pub static_input_desc: &'static str,
}

pub const AI_MODEL_CATALOG: &[AiModelManifestEntry] = &[
    AiModelManifestEntry {
        id: "rife-v4.25-lite",
        display_name: "RIFE v4.25 Lite",
        file_name: "rife_v4.onnx",
        license: "MIT",
        fp16_size_mb: 22,
        tier: ModelTier::BundledCore,
        static_input_desc: "[1, 7, H_pad64, W_pad64]",
    },
    AiModelManifestEntry {
        id: "efficientat-mn04-as",
        display_name: "EfficientAT mn04_as",
        file_name: "efficientat_mn04_fp16.onnx",
        license: "MIT",
        fp16_size_mb: 2,
        tier: ModelTier::BundledCore,
        static_input_desc: "[64, 1, 128, 100]",
    },
    AiModelManifestEntry {
        id: "yolox-nano-hud",
        display_name: "YOLOX-Nano HUD",
        file_name: "yolox_nano_hud_fp16.onnx",
        license: "Apache-2.0",
        fp16_size_mb: 2,
        tier: ModelTier::BundledCore,
        static_input_desc: "[16, 3, 416, 416]",
    },
    AiModelManifestEntry {
        id: "pp-ocrv5-mobile-rec",
        display_name: "PP-OCRv5 Mobile Rec",
        file_name: "pp_ocrv5_rec_fp16.onnx",
        license: "Apache-2.0",
        fp16_size_mb: 6,
        tier: ModelTier::BundledCore,
        static_input_desc: "[8, 3, 48, 320]",
    },
    AiModelManifestEntry {
        id: "beat-this-small0",
        display_name: "Beat This! small0",
        file_name: "beat_this_small0_fp16.onnx",
        license: "MIT",
        fp16_size_mb: 4,
        tier: ModelTier::BundledCore,
        static_input_desc: "[7, 1500, 128]",
    },
    AiModelManifestEntry {
        id: "tinyclip-vit-8m-16",
        display_name: "TinyCLIP ViT-8M-16",
        file_name: "tinyclip_vit8m_fp16.onnx",
        license: "MIT",
        fp16_size_mb: 16,
        tier: ModelTier::HighlightPack,
        static_input_desc: "[16, 3, 224, 224]",
    },
    AiModelManifestEntry {
        id: "dfine-n-coco",
        display_name: "D-FINE-N (COCO)",
        file_name: "dfine_n_coco_fp16.onnx",
        license: "Apache-2.0",
        fp16_size_mb: 8,
        tier: ModelTier::HighlightPack,
        static_input_desc: "[1, 3, 640, 640]",
    },
    AiModelManifestEntry {
        id: "scnet-base-4stem",
        display_name: "SCNet-Base 4-Stem",
        file_name: "scnet_base_fp16.onnx",
        license: "MIT",
        fp16_size_mb: 21,
        tier: ModelTier::MusicStemPack,
        static_input_desc: "[4, 4, 2049, 256]",
    },
    AiModelManifestEntry {
        id: "allin1-structure",
        display_name: "All-In-One Structure",
        file_name: "allin1_unfolded_fp16.onnx",
        license: "MIT",
        fp16_size_mb: 6,
        tier: ModelTier::MusicStemPack,
        static_input_desc: "[1, 4, 3000, 80]",
    },
    AiModelManifestEntry {
        id: "depth-anything-v2-small",
        display_name: "Depth-Anything-V2-Small",
        file_name: "depth_anything_v2_small_fp16.onnx",
        license: "Apache-2.0",
        fp16_size_mb: 50,
        tier: ModelTier::DepthVfxPack,
        static_input_desc: "[1, 3, 294, 518]",
    },
    AiModelManifestEntry {
        id: "edgetam-video-roto",
        display_name: "EdgeTAM Video Roto",
        file_name: "edgetam_encoder_fp16.onnx",
        license: "Apache-2.0",
        fp16_size_mb: 31,
        tier: ModelTier::SmartRotoPack,
        static_input_desc: "[1, 3, 512, 512]",
    },
    AiModelManifestEntry {
        id: "modnet-alpha",
        display_name: "MODNet Character Matting",
        file_name: "modnet_fp16.onnx",
        license: "Apache-2.0",
        fp16_size_mb: 13,
        tier: ModelTier::SmartRotoPack,
        static_input_desc: "[1, 3, 288, 512]",
    },
];

#[derive(Debug, Clone)]
pub struct ModelStatus {
    pub entry: AiModelManifestEntry,
    pub path: PathBuf,
    pub installed: bool,
}

pub fn inspect_catalog_status(models_dir: &Path) -> Vec<ModelStatus> {
    AI_MODEL_CATALOG
        .iter()
        .map(|&entry| {
            let path = models_dir.join(entry.file_name);
            let installed = path.is_file();
            ModelStatus {
                entry,
                path,
                installed,
            }
        })
        .collect()
}

pub fn all_catalog_licenses_are_permissive() -> bool {
    AI_MODEL_CATALOG
        .iter()
        .all(|m| matches!(m.license, "MIT" | "Apache-2.0" | "BSD-3-Clause"))
}
