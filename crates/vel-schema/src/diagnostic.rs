use serde::{Deserialize, Serialize};

use crate::project::EntityId;
use crate::velocity::VelocityEngine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Degraded,
    AssetIssue,
    Fatal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action")]
pub enum RecoveryAction {
    RelinkAsset { asset_id: EntityId },
    TranscodeToCfr { asset_id: EntityId },
    PurgeRenderCache,
    SwitchToFallbackEngine { engine: VelocityEngine },
    DownloadModel { model_id: String },
    ReconnectAudioOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineDiagnostic {
    pub code: String,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub asset_id: Option<EntityId>,
    pub recovery: Option<RecoveryAction>,
}

impl EngineDiagnostic {
    pub fn vfr_detected(asset_id: EntityId, name: &str) -> Self {
        Self {
            code: "VFR_DETECTED".to_string(),
            severity: DiagnosticSeverity::Degraded,
            message: format!(
                "가변 프레임레이트 영상({name})을 고정 프레임 프록시로 변환해야 합니다."
            ),
            asset_id: Some(asset_id.clone()),
            recovery: Some(RecoveryAction::TranscodeToCfr { asset_id }),
        }
    }

    pub fn media_offline(asset_id: EntityId, name: &str) -> Self {
        Self {
            code: "MEDIA_OFFLINE".to_string(),
            severity: DiagnosticSeverity::AssetIssue,
            message: format!("미디어 원본({name})을 찾을 수 없습니다."),
            asset_id: Some(asset_id.clone()),
            recovery: Some(RecoveryAction::RelinkAsset { asset_id }),
        }
    }

    pub fn ingest_failed(name: &str, reason: impl std::fmt::Display) -> Self {
        Self {
            code: "INGEST_FAILED".to_string(),
            severity: DiagnosticSeverity::AssetIssue,
            message: format!("{name} 파일을 가져오지 못했습니다. ({reason})"),
            asset_id: None,
            recovery: None,
        }
    }

    pub fn journal_corrupted(dropped_entries: usize) -> Self {
        Self {
            code: "JOURNAL_CORRUPTED".to_string(),
            severity: DiagnosticSeverity::Degraded,
            message: format!(
                "편집 기록 일부가 손상되어 마지막 편집 {dropped_entries}건을 복구하지 못했습니다. 원본 기록은 journal.wal.corrupt 파일로 남겨 두었습니다."
            ),
            asset_id: None,
            recovery: None,
        }
    }

    pub fn project_save_failed(reason: impl std::fmt::Display) -> Self {
        Self {
            code: "PROJECT_SAVE_FAILED".to_string(),
            severity: DiagnosticSeverity::Degraded,
            message: format!(
                "프로젝트를 저장하지 못했습니다. 저장 공간과 폴더 권한을 확인하세요. ({reason})"
            ),
            asset_id: None,
            recovery: None,
        }
    }

    pub fn gpu_fallback(reason: impl Into<String>) -> Self {
        Self {
            code: "GPU_FALLBACK".to_string(),
            severity: DiagnosticSeverity::Degraded,
            message: reason.into(),
            asset_id: None,
            recovery: Some(RecoveryAction::SwitchToFallbackEngine {
                engine: VelocityEngine::WgslOpticalFlow,
            }),
        }
    }

    pub fn model_missing(model_id: impl Into<String>) -> Self {
        let model_id = model_id.into();
        Self {
            code: "MODEL_MISSING".to_string(),
            severity: DiagnosticSeverity::Degraded,
            message: format!(
                "AI 보간 모델({model_id})이 설치되지 않아 광학 흐름 폴백으로 동작합니다."
            ),
            asset_id: None,
            recovery: Some(RecoveryAction::DownloadModel { model_id }),
        }
    }

    pub fn audio_output_disconnected(reason: impl Into<String>) -> Self {
        Self {
            code: "AUDIO_OUTPUT_LOST".to_string(),
            severity: DiagnosticSeverity::Degraded,
            message: reason.into(),
            asset_id: None,
            recovery: Some(RecoveryAction::ReconnectAudioOutput),
        }
    }
}
