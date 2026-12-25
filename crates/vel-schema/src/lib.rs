pub mod clip_adjust;
pub mod diagnostic;
pub mod effects;
pub mod fragmovie;
pub mod ipc;
pub mod project;
pub mod time;
pub mod velocity;
pub mod velocity_lut;
pub mod velocity_solver;

pub use clip_adjust::{
    BeatDetectionConfig, BeatFxBinding, BeatFxTarget, BeatSyncSettings, ClipAdjustments, ClipCrop,
    ClipParam, ClipTransform, ClipTransition, ParamKeyframe, ParamTrack, TransitionKind,
    TransitionWindow,
};
pub use diagnostic::{DiagnosticSeverity, EngineDiagnostic, RecoveryAction};
pub use effects::{
    BeatBinding, EffectNode, EffectParams, HudProtectionConfig, MotionBlurConfig,
    MotionVectorSource, NormalizedRect,
};
pub use fragmovie::{
    AiRoughCutSpec, AnchorRole, AudioFilterCurve, AudioFilterKind, AudioFilterTarget, BeatPin,
    ClipAnchor, ClipRole, CopilotProposal, DepthFxConfig, DirectorBackendConfig,
    EvaluatedFilterState, FilterKeyframe, FootageSegment, ForegroundGlowConfig, GameProfile,
    HighlightCandidate, HighlightEventKind, HighlightSource, SongSection, SongSectionKind,
    VelocityStyleTemplate, WeaponClass,
};
pub use ipc::{
    AppPreferences, AudioDeviceChangePolicy, AudioDeviceChangedEvent, AudioOutputDeviceInfo,
    AudioOutputStatus, BackupSnapshotInfo, ExportCodec, ExportEncoderOption, ExportPreflightDto,
    ExportProgressEvent, ExportQualityPreset, ExportRequest, IngestMode, IngestProgressEvent,
    IpcError, KeymapMode, MasterAudioState, PlaybackQuality, PlaybackState, ProjectOp,
    ProjectSettingsPatch, ProjectTransaction, RecentProjectEntry, RecoveryStatus, StartupBehavior,
    TelemetrySnapshot, VelocityPreset, ViewportBounds, YoutubeTrackInfoDto,
};
pub use project::{
    AssetStorageMode, AudioBeatTrack, BeatKind, BeatMarker, BeatSource, CURRENT_SCHEMA_VERSION,
    Clip, ClipMarker, EntityId, LayerBlendMode, LutConfig, MediaAsset, MediaKind, OutputAspect,
    ProjectMeta, ProjectSchema, ProxyStatus, Track, TrackKind, UiLocale, new_entity_id,
};
pub use time::{Rational, TimeRangeUs, TimeUs, US_PER_SECOND};
pub use velocity::{
    MAX_VELOCITY_SPEED, MIN_VELOCITY_SPEED, VelocityConfig, VelocityEngine, VelocityKeyframe,
};
pub use velocity_lut::{VelocitySample, VelocityTimeLut};
pub use velocity_solver::{
    AutoTwixtorKillConfig, BeatPinTarget, FlowPulseConfig, PinLockDeformResult, SolvedVelocityPlan,
    bezier_area_weights, bezier_segment_area_us, bezier_segment_prefix_area_us,
    deform_pin_locked_bracket, invert_bezier_x, solve_auto_twixtor_kill_take,
    solve_beat_pinned_velocity, solve_bracket_waterfill, solve_flow_pulse_footage,
    total_curve_source_delta_us,
};
