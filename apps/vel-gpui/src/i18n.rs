use vel_schema::{BeatKind, ClipParam, OutputAspect, TransitionKind, UiLocale};

use crate::state::{SnapMode, WorkspaceTab};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StrKey {
    TabEdit,
    TabVelocity,
    TabBeatSync,
    TabExport,
    AppMenu,
    UnsavedHint,
    Undo,
    Redo,
    ExportBtn,
    ProjectSettings,
    Preferences,
    Aspect16x9,
    Aspect9x16,
    AspectHint,
    LocaleToggleHint,
    NewProjectDots,
    OpenProjectDots,
    RecentProjects,
    SaveBackupSnapshot,
    RelinkMediaDots,
    ImportMediaDots,
    ImportYoutubeMusicDots,
    ExportFcpxmlDots,
    AiDirectorDots,
    AutoRoughCut,
    LanguageHeading,
    LangSystem,
    LangEnglish,
    LangKorean,
    PanelLeft,
    PanelRight,
    PanelGraph,
    ResetLayout,
    ClosePanel,
    PanelsHeading,
    PanelSpeedGraph,
    AdvancedToggle,
    AdvancedHint,
    FitClipInView,
    DropKillHint,
    DropFootageHint,
    DropBgmHint,
    AutoTwixtorBtn,
    AutoTwixtorHint,
    MacroDepth,
    MacroDepthHint,
    MacroWhip,
    MacroWhipHint,
    MacroMix,
    MacroMixHint,
    MacroImpact,
    MacroImpactHint,
    EmptyTimelineHint,
    CompactAdvancedHint,
    GraphEmptyHint,
    PinLockBtn,
    EasyEaseBtn,
    LinearBtn,
    Whip85Btn,
    AutoTrimBgm,
    ImpactWhooshSfx,
    TabProject,
    TabTransitions,
    TabVelocityPresets,
    FindMediaHint,
    ImportBtn,
    ImportMedia,
    GameValorant,
    GameCs2,
    GamePubg,
    GameApex,
    GameOverwatch2,
    EmptyMediaFiltered,
    EmptyMediaPool,
    OfflineTag,
    MonoLabel,
    StereoLabel,
    OpenInSourceMonitor,
    InsertAtPlayhead,
    AppendToTimeline,
    RemoveFromMusicTrack,
    UseAsMusic,
    ConvertToCfrProxy,
    ScanForKills,
    GameTagHeading,
    NoneLabel,
    ClipRoleHeading,
    RoleAutoDetect,
    RoleKillClip,
    RoleFootage,
    RevealInFinder,
    RemoveFromProject,
    RemoveUnusedMedia,
    EffectControls,
    SelectClipToEdit,
    SectionVelocityInterp,
    SectionRsmb,
    SectionImpactFx,
    SectionHudProtect,
    SectionDepthFx,
    SectionRimGlow,
    SectionKillFlash,
    SceneCutGuard,
    FrameInterpRife,
    MotionBlurRsmb,
    ShutterAngle,
    BlurAmount,
    BlurSamples,
    BlurSensitivity,
    CoupleToSpeed,
    SpeedLabel,
    KeepHudSharp,
    GameLayout,
    StaticThreshold,
    ShowZonesInMonitor,
    Scene3dFx,
    ScanWave,
    ScanStrength,
    BackgroundBlur,
    FocusDepth,
    FogLabel,
    RimGlow,
    WidthLabel,
    StrengthLabel,
    DesaturateBg,
    KillFlash,
    ExposureLabel,
    ContrastLabel,
    DesaturateLabel,
    DefaultLabel,
    EngineRife,
    EngineFlow,
    EngineBlend,
    EngineNear,
    BlurOff,
    BlurClean,
    BlurFrag,
    BlurOverdrive,
    AudioAndMarkers,
    NoMusic,
    ChooseTrackToSync,
    ChangeMusic,
    TempoHeading,
    BpmLabel,
    OffsetLabel,
    GridLabel,
    TapTempo,
    TapTempoHint,
    AnalyzeFft,
    AnalyzeFftHint,
    MarkersHeading,
    MarkersEmptyHint,
    ColTime,
    ColType,
    ColEnergy,
    BeatDetectionSync,
    FftTransientDetection,
    KickBand,
    KickSens,
    SnareBand,
    DropThresh,
    AutoSyncActions,
    SnapClipsToBeats,
    SnapClipsHint,
    AlignImpactSfx,
    AlignSfxHint,
    BeatToFxBinding,
    ExposureFlash,
    ProgramPrefix,
    SourcePrefix,
    PreviewPrefix,
    FitZoom,
    FullQuality,
    PlayHint,
    PauseHint,
    StepBackHint,
    StepForwardHint,
    PrevMarkerHint,
    NextMarkerHint,
    AddMarkerHint,
    GoToInHint,
    MarkInHint,
    MarkOutHint,
    LoopHint,
    InsertSourceHint,
    PlaybackSpeed,
    Mute,
    TimelineBeatGrid,
    TimelinePrefix,
    ToolSelect,
    ToolTrackSelectForward,
    ToolTrackSelectBackward,
    ToolRazor,
    ToolRipple,
    ToolSlip,
    ToolHand,
    ToolZoom,
    FitTimeline,
    Skimming,
    PointerSnap,
    LinkedSelection,
    SnapToDots,
    AddVideoTrack,
    AddAudioTrack,
    AddFxTrack,
    AddAdjustmentClip,
    Paste,
    ImportMediaHere,
    AddMarkerHere,
    ClearAllMarkers,
    ClearMarkersModalMenu,
    ClearMarkersTitle,
    SelectAllLabel,
    SelectNoneLabel,
    AutoBeatsOnlyLabel,
    SequenceAndMusicMarkers,
    LayerClipMarkersHeading,
    NoMarkersToDelete,
    ClearSequenceMarkers,
    ClearLayerMarkers,
    Cut,
    Copy,
    Duplicate,
    SplitAtPlayhead,
    LiftDelete,
    RippleDelete,
    TransitionDots,
    VelocityPresetDots,
    ShowInSpeedGraph,
    AddSpeedKeyframe,
    ResetSpeed,
    AlternateTakes,
    ShowLinkedAudioTrack,
    GroupLink,
    UnlinkUngroup,
    AddClipMarker,
    ClearClipMarkers,
    ResetVolume,
    MuteClipAudio,
    LockTrack,
    Solo,
    Visible,
    SelectClipsOnTrack,
    MoveTrackUp,
    MoveTrackDown,
    DeleteTrack,
    MuteMusic,
    MuffleBeforeDrop,
    MoveToStart,
    RemoveMusic,
    ImportMusicDots,
    GoToMarker,
    DeleteMarker,
    AddMarker,
    SelectAllMarkers,
    DeleteSelectedMarkers,
    DeleteAllMarkers,
    Reset,
    RemoveKeyframes,
    AddKeyframeAtPlayhead,
    SelectAllKeyframes,
    DeleteSelectedKeyframes,
    PinFrameAtPlayhead,
    RemoveAllPins,
    RemoveTransition,
    PresetsTab,
    SourceHeading,
    SequenceLabel,
    FrameSizeLabel,
    FrameRateLabel,
    DurationLabel,
    ClipsLabel,
    EntireSequence,
    InToOut,
    InLabel,
    OutLabel,
    FileNameLabel,
    LocationLabel,
    BrowseDots,
    CodecLabel,
    ResolutionLabel,
    QualityLabel,
    FillFrame,
    RsmbSamples,
    IncludeAudio,
    ExportVideo,
    Cancel,
    Done,
    Create,
    Save,
    Apply,
    Close,
    ChooseDots,
    Remove,
    Restore,
    SaveSnapshot,
    CheckingEncoders,
    QualityDraft,
    QualityBalanced,
    QualityHigh,
    QualityLossless,
    NewProjectTitle,
    ProjectSettingsTitle,
    PreferencesTitle,
    ImportYoutubeTitle,
    AiDirectorTitle,
    NameLabel,
    ProjectFolder,
    ColorLut,
    FileLabel,
    IntensityLabel,
    BackupsHeading,
    NoSnapshotsHint,
    AudioHeading,
    OutputDevice,
    Reconnect,
    WhenItChanges,
    AudioNotifyToggle,
    SystemDefault,
    NoAudioDevice,
    ProjectsAndMedia,
    AutoBackup,
    LanguageLabel,
    PolicyContinue,
    PolicyPause,
    PolicyManual,
    ImportFirstWarning,
    ZoomHeading,
    PreviewResolution,
    MarkIn,
    MarkOut,
    ClearInOut,
    LoopPlayback,
    ShowHudZones,
    TrimStartToPlayhead,
    TrimEndToPlayhead,
    ResetTrackHeight,
    ResetAllTrackHeights,
    TargetTrackLabel,
    ProxyReadyTag,
    RenameAsset,
    ShowAllPanels,
    PanelsMenuHint,
    OptimizePackage,
    YoutubeFetchBtn,
    MediaSizeCompact,
    MediaSizeMedium,
    MediaSizeLarge,
    MediaSizeGrid,
    AddTrackTitle,
    AddTrackWithNumber,
    TrackTypeLabel,
    TrackNumberLabel,
    TrackVideoKind,
    TrackAudioKind,
    TrackFxKind,
    AvailableNumbersLabel,
    UsedNumbersExcluded,
    TrackNumberExistsError,
    TrackNumberInvalidError,
    AddBtn,
}

#[cfg(test)]
pub const ALL_STR_KEYS: &[StrKey] = &[
    StrKey::TabEdit,
    StrKey::TabVelocity,
    StrKey::TabBeatSync,
    StrKey::TabExport,
    StrKey::AppMenu,
    StrKey::UnsavedHint,
    StrKey::Undo,
    StrKey::Redo,
    StrKey::ExportBtn,
    StrKey::ProjectSettings,
    StrKey::Preferences,
    StrKey::Aspect16x9,
    StrKey::Aspect9x16,
    StrKey::AspectHint,
    StrKey::LocaleToggleHint,
    StrKey::NewProjectDots,
    StrKey::OpenProjectDots,
    StrKey::RecentProjects,
    StrKey::SaveBackupSnapshot,
    StrKey::RelinkMediaDots,
    StrKey::ImportMediaDots,
    StrKey::ImportYoutubeMusicDots,
    StrKey::ExportFcpxmlDots,
    StrKey::AiDirectorDots,
    StrKey::AutoRoughCut,
    StrKey::LanguageHeading,
    StrKey::LangSystem,
    StrKey::LangEnglish,
    StrKey::LangKorean,
    StrKey::PanelLeft,
    StrKey::PanelRight,
    StrKey::PanelGraph,
    StrKey::ResetLayout,
    StrKey::ClosePanel,
    StrKey::PanelsHeading,
    StrKey::PanelSpeedGraph,
    StrKey::AdvancedToggle,
    StrKey::AdvancedHint,
    StrKey::FitClipInView,
    StrKey::DropKillHint,
    StrKey::DropFootageHint,
    StrKey::DropBgmHint,
    StrKey::AutoTwixtorBtn,
    StrKey::AutoTwixtorHint,
    StrKey::MacroDepth,
    StrKey::MacroDepthHint,
    StrKey::MacroWhip,
    StrKey::MacroWhipHint,
    StrKey::MacroMix,
    StrKey::MacroMixHint,
    StrKey::MacroImpact,
    StrKey::MacroImpactHint,
    StrKey::EmptyTimelineHint,
    StrKey::CompactAdvancedHint,
    StrKey::GraphEmptyHint,
    StrKey::PinLockBtn,
    StrKey::EasyEaseBtn,
    StrKey::LinearBtn,
    StrKey::Whip85Btn,
    StrKey::AutoTrimBgm,
    StrKey::ImpactWhooshSfx,
    StrKey::TabProject,
    StrKey::TabTransitions,
    StrKey::TabVelocityPresets,
    StrKey::FindMediaHint,
    StrKey::ImportBtn,
    StrKey::ImportMedia,
    StrKey::GameValorant,
    StrKey::GameCs2,
    StrKey::GamePubg,
    StrKey::GameApex,
    StrKey::GameOverwatch2,
    StrKey::EmptyMediaFiltered,
    StrKey::EmptyMediaPool,
    StrKey::OfflineTag,
    StrKey::MonoLabel,
    StrKey::StereoLabel,
    StrKey::OpenInSourceMonitor,
    StrKey::InsertAtPlayhead,
    StrKey::AppendToTimeline,
    StrKey::RemoveFromMusicTrack,
    StrKey::UseAsMusic,
    StrKey::ConvertToCfrProxy,
    StrKey::ScanForKills,
    StrKey::GameTagHeading,
    StrKey::NoneLabel,
    StrKey::ClipRoleHeading,
    StrKey::RoleAutoDetect,
    StrKey::RoleKillClip,
    StrKey::RoleFootage,
    StrKey::RevealInFinder,
    StrKey::RemoveFromProject,
    StrKey::RemoveUnusedMedia,
    StrKey::EffectControls,
    StrKey::SelectClipToEdit,
    StrKey::SectionVelocityInterp,
    StrKey::SectionRsmb,
    StrKey::SectionImpactFx,
    StrKey::SectionHudProtect,
    StrKey::SectionDepthFx,
    StrKey::SectionRimGlow,
    StrKey::SectionKillFlash,
    StrKey::SceneCutGuard,
    StrKey::FrameInterpRife,
    StrKey::MotionBlurRsmb,
    StrKey::ShutterAngle,
    StrKey::BlurAmount,
    StrKey::BlurSamples,
    StrKey::BlurSensitivity,
    StrKey::CoupleToSpeed,
    StrKey::SpeedLabel,
    StrKey::KeepHudSharp,
    StrKey::GameLayout,
    StrKey::StaticThreshold,
    StrKey::ShowZonesInMonitor,
    StrKey::Scene3dFx,
    StrKey::ScanWave,
    StrKey::ScanStrength,
    StrKey::BackgroundBlur,
    StrKey::FocusDepth,
    StrKey::FogLabel,
    StrKey::RimGlow,
    StrKey::WidthLabel,
    StrKey::StrengthLabel,
    StrKey::DesaturateBg,
    StrKey::KillFlash,
    StrKey::ExposureLabel,
    StrKey::ContrastLabel,
    StrKey::DesaturateLabel,
    StrKey::DefaultLabel,
    StrKey::EngineRife,
    StrKey::EngineFlow,
    StrKey::EngineBlend,
    StrKey::EngineNear,
    StrKey::BlurOff,
    StrKey::BlurClean,
    StrKey::BlurFrag,
    StrKey::BlurOverdrive,
    StrKey::AudioAndMarkers,
    StrKey::NoMusic,
    StrKey::ChooseTrackToSync,
    StrKey::ChangeMusic,
    StrKey::TempoHeading,
    StrKey::BpmLabel,
    StrKey::OffsetLabel,
    StrKey::GridLabel,
    StrKey::TapTempo,
    StrKey::TapTempoHint,
    StrKey::AnalyzeFft,
    StrKey::AnalyzeFftHint,
    StrKey::MarkersHeading,
    StrKey::MarkersEmptyHint,
    StrKey::ColTime,
    StrKey::ColType,
    StrKey::ColEnergy,
    StrKey::BeatDetectionSync,
    StrKey::FftTransientDetection,
    StrKey::KickBand,
    StrKey::KickSens,
    StrKey::SnareBand,
    StrKey::DropThresh,
    StrKey::AutoSyncActions,
    StrKey::SnapClipsToBeats,
    StrKey::SnapClipsHint,
    StrKey::AlignImpactSfx,
    StrKey::AlignSfxHint,
    StrKey::BeatToFxBinding,
    StrKey::ExposureFlash,
    StrKey::ProgramPrefix,
    StrKey::SourcePrefix,
    StrKey::PreviewPrefix,
    StrKey::FitZoom,
    StrKey::FullQuality,
    StrKey::PlayHint,
    StrKey::PauseHint,
    StrKey::StepBackHint,
    StrKey::StepForwardHint,
    StrKey::PrevMarkerHint,
    StrKey::NextMarkerHint,
    StrKey::AddMarkerHint,
    StrKey::GoToInHint,
    StrKey::MarkInHint,
    StrKey::MarkOutHint,
    StrKey::LoopHint,
    StrKey::InsertSourceHint,
    StrKey::PlaybackSpeed,
    StrKey::Mute,
    StrKey::TimelineBeatGrid,
    StrKey::TimelinePrefix,
    StrKey::ToolSelect,
    StrKey::ToolTrackSelectForward,
    StrKey::ToolTrackSelectBackward,
    StrKey::ToolRazor,
    StrKey::ToolRipple,
    StrKey::ToolSlip,
    StrKey::ToolHand,
    StrKey::ToolZoom,
    StrKey::FitTimeline,
    StrKey::Skimming,
    StrKey::PointerSnap,
    StrKey::LinkedSelection,
    StrKey::SnapToDots,
    StrKey::AddVideoTrack,
    StrKey::AddAudioTrack,
    StrKey::AddFxTrack,
    StrKey::AddAdjustmentClip,
    StrKey::Paste,
    StrKey::ImportMediaHere,
    StrKey::AddMarkerHere,
    StrKey::ClearAllMarkers,
    StrKey::ClearMarkersModalMenu,
    StrKey::ClearMarkersTitle,
    StrKey::SelectAllLabel,
    StrKey::SelectNoneLabel,
    StrKey::AutoBeatsOnlyLabel,
    StrKey::SequenceAndMusicMarkers,
    StrKey::LayerClipMarkersHeading,
    StrKey::NoMarkersToDelete,
    StrKey::ClearSequenceMarkers,
    StrKey::ClearLayerMarkers,
    StrKey::Cut,
    StrKey::Copy,
    StrKey::Duplicate,
    StrKey::SplitAtPlayhead,
    StrKey::LiftDelete,
    StrKey::RippleDelete,
    StrKey::TransitionDots,
    StrKey::VelocityPresetDots,
    StrKey::ShowInSpeedGraph,
    StrKey::AddSpeedKeyframe,
    StrKey::ResetSpeed,
    StrKey::AlternateTakes,
    StrKey::ShowLinkedAudioTrack,
    StrKey::GroupLink,
    StrKey::UnlinkUngroup,
    StrKey::AddClipMarker,
    StrKey::ClearClipMarkers,
    StrKey::ResetVolume,
    StrKey::MuteClipAudio,
    StrKey::LockTrack,
    StrKey::Solo,
    StrKey::Visible,
    StrKey::SelectClipsOnTrack,
    StrKey::MoveTrackUp,
    StrKey::MoveTrackDown,
    StrKey::DeleteTrack,
    StrKey::MuteMusic,
    StrKey::MuffleBeforeDrop,
    StrKey::MoveToStart,
    StrKey::RemoveMusic,
    StrKey::ImportMusicDots,
    StrKey::GoToMarker,
    StrKey::DeleteMarker,
    StrKey::AddMarker,
    StrKey::SelectAllMarkers,
    StrKey::DeleteSelectedMarkers,
    StrKey::DeleteAllMarkers,
    StrKey::Reset,
    StrKey::RemoveKeyframes,
    StrKey::AddKeyframeAtPlayhead,
    StrKey::SelectAllKeyframes,
    StrKey::DeleteSelectedKeyframes,
    StrKey::PinFrameAtPlayhead,
    StrKey::RemoveAllPins,
    StrKey::RemoveTransition,
    StrKey::PresetsTab,
    StrKey::SourceHeading,
    StrKey::SequenceLabel,
    StrKey::FrameSizeLabel,
    StrKey::FrameRateLabel,
    StrKey::DurationLabel,
    StrKey::ClipsLabel,
    StrKey::EntireSequence,
    StrKey::InToOut,
    StrKey::InLabel,
    StrKey::OutLabel,
    StrKey::FileNameLabel,
    StrKey::LocationLabel,
    StrKey::BrowseDots,
    StrKey::CodecLabel,
    StrKey::ResolutionLabel,
    StrKey::QualityLabel,
    StrKey::FillFrame,
    StrKey::RsmbSamples,
    StrKey::IncludeAudio,
    StrKey::ExportVideo,
    StrKey::Cancel,
    StrKey::Done,
    StrKey::Create,
    StrKey::Save,
    StrKey::Apply,
    StrKey::Close,
    StrKey::ChooseDots,
    StrKey::Remove,
    StrKey::Restore,
    StrKey::SaveSnapshot,
    StrKey::CheckingEncoders,
    StrKey::QualityDraft,
    StrKey::QualityBalanced,
    StrKey::QualityHigh,
    StrKey::QualityLossless,
    StrKey::NewProjectTitle,
    StrKey::ProjectSettingsTitle,
    StrKey::PreferencesTitle,
    StrKey::ImportYoutubeTitle,
    StrKey::AiDirectorTitle,
    StrKey::NameLabel,
    StrKey::ProjectFolder,
    StrKey::ColorLut,
    StrKey::FileLabel,
    StrKey::IntensityLabel,
    StrKey::BackupsHeading,
    StrKey::NoSnapshotsHint,
    StrKey::AudioHeading,
    StrKey::OutputDevice,
    StrKey::Reconnect,
    StrKey::WhenItChanges,
    StrKey::AudioNotifyToggle,
    StrKey::SystemDefault,
    StrKey::NoAudioDevice,
    StrKey::ProjectsAndMedia,
    StrKey::AutoBackup,
    StrKey::LanguageLabel,
    StrKey::PolicyContinue,
    StrKey::PolicyPause,
    StrKey::PolicyManual,
    StrKey::ImportFirstWarning,
    StrKey::ZoomHeading,
    StrKey::PreviewResolution,
    StrKey::MarkIn,
    StrKey::MarkOut,
    StrKey::ClearInOut,
    StrKey::LoopPlayback,
    StrKey::ShowHudZones,
    StrKey::TrimStartToPlayhead,
    StrKey::TrimEndToPlayhead,
    StrKey::ResetTrackHeight,
    StrKey::ResetAllTrackHeights,
    StrKey::TargetTrackLabel,
    StrKey::ProxyReadyTag,
    StrKey::RenameAsset,
    StrKey::ShowAllPanels,
    StrKey::PanelsMenuHint,
    StrKey::OptimizePackage,
    StrKey::YoutubeFetchBtn,
    StrKey::MediaSizeCompact,
    StrKey::MediaSizeMedium,
    StrKey::MediaSizeLarge,
    StrKey::MediaSizeGrid,
    StrKey::AddTrackTitle,
    StrKey::AddTrackWithNumber,
    StrKey::TrackTypeLabel,
    StrKey::TrackNumberLabel,
    StrKey::TrackVideoKind,
    StrKey::TrackAudioKind,
    StrKey::TrackFxKind,
    StrKey::AvailableNumbersLabel,
    StrKey::UsedNumbersExcluded,
    StrKey::TrackNumberExistsError,
    StrKey::TrackNumberInvalidError,
    StrKey::AddBtn,
];

pub fn t(locale: UiLocale, key: StrKey) -> &'static str {
    let is_ko = locale.resolve_locale() == UiLocale::Ko;
    match key {
        StrKey::TabEdit => {
            if is_ko {
                "컷 편집"
            } else {
                "Edit"
            }
        }
        StrKey::TabVelocity => {
            if is_ko {
                "벨로시티 & 블러"
            } else {
                "Velocity & Blur"
            }
        }
        StrKey::TabBeatSync => {
            if is_ko {
                "비트 싱크"
            } else {
                "Beat Sync"
            }
        }
        StrKey::TabExport => {
            if is_ko {
                "내보내기"
            } else {
                "Export"
            }
        }
        StrKey::AppMenu => {
            if is_ko {
                "앱 메뉴"
            } else {
                "Application Menu"
            }
        }
        StrKey::UnsavedHint => {
            if is_ko {
                "아직 저장되지 않았습니다. 미디어를 가져오거나 편집하면 프로젝트가 생성됩니다."
            } else {
                "Not saved yet. The project is created when you import or edit."
            }
        }
        StrKey::Undo => {
            if is_ko {
                "실행 취소"
            } else {
                "Undo"
            }
        }
        StrKey::Redo => {
            if is_ko {
                "다시 실행"
            } else {
                "Redo"
            }
        }
        StrKey::ExportBtn => {
            if is_ko {
                "내보내기"
            } else {
                "Export"
            }
        }
        StrKey::ProjectSettings => {
            if is_ko {
                "프로젝트 설정"
            } else {
                "Project Settings"
            }
        }
        StrKey::Preferences => {
            if is_ko {
                "환경설정"
            } else {
                "Preferences"
            }
        }
        StrKey::Aspect16x9 => {
            if is_ko {
                "16:9 가로"
            } else {
                "16:9"
            }
        }
        StrKey::Aspect9x16 => {
            if is_ko {
                "9:16 쇼츠"
            } else {
                "9:16 Shorts"
            }
        }
        StrKey::AspectHint => {
            if is_ko {
                "출력 화면 비율 전환 (16:9 가로 / 9:16 쇼츠 센터 크롭)"
            } else {
                "Toggle output aspect ratio (16:9 landscape / 9:16 vertical center crop)"
            }
        }
        StrKey::LocaleToggleHint => {
            if is_ko {
                "언어 전환 (English / 한국어)"
            } else {
                "Switch language (English / Korean)"
            }
        }
        StrKey::NewProjectDots => {
            if is_ko {
                "새 프로젝트..."
            } else {
                "New Project..."
            }
        }
        StrKey::OpenProjectDots => {
            if is_ko {
                "프로젝트 열기..."
            } else {
                "Open Project..."
            }
        }
        StrKey::RecentProjects => {
            if is_ko {
                "최근 프로젝트"
            } else {
                "Recent Projects"
            }
        }
        StrKey::SaveBackupSnapshot => {
            if is_ko {
                "백업 스냅샷 저장"
            } else {
                "Save Backup Snapshot"
            }
        }
        StrKey::RelinkMediaDots => {
            if is_ko {
                "미디어 다시 연결..."
            } else {
                "Relink Media..."
            }
        }
        StrKey::ImportMediaDots => {
            if is_ko {
                "미디어 가져오기..."
            } else {
                "Import Media..."
            }
        }
        StrKey::ImportYoutubeMusicDots => {
            if is_ko {
                "유튜브 BGM 가져오기..."
            } else {
                "Import YouTube Music..."
            }
        }
        StrKey::ExportFcpxmlDots => {
            if is_ko {
                "FCPXML 내보내기..."
            } else {
                "Export FCPXML..."
            }
        }
        StrKey::AiDirectorDots => {
            if is_ko {
                "AI 디렉터..."
            } else {
                "AI Director..."
            }
        }
        StrKey::AutoRoughCut => {
            if is_ko {
                "자동 러프컷"
            } else {
                "Auto Rough Cut"
            }
        }
        StrKey::LanguageHeading => {
            if is_ko {
                "언어"
            } else {
                "Language"
            }
        }
        StrKey::LangSystem => {
            if is_ko {
                "시스템 기본"
            } else {
                "System Default"
            }
        }
        StrKey::LangEnglish => "English",
        StrKey::LangKorean => "한국어",
        StrKey::PanelLeft => {
            if is_ko {
                "왼쪽 패널"
            } else {
                "Left Panel"
            }
        }
        StrKey::PanelRight => {
            if is_ko {
                "오른쪽 패널"
            } else {
                "Right Panel"
            }
        }
        StrKey::PanelGraph => {
            if is_ko {
                "스피드 그래프"
            } else {
                "Speed Graph"
            }
        }
        StrKey::ResetLayout => {
            if is_ko {
                "레이아웃 초기화"
            } else {
                "Reset Layout"
            }
        }
        StrKey::ClosePanel => {
            if is_ko {
                "패널 닫기"
            } else {
                "Close Panel"
            }
        }
        StrKey::PanelsHeading => {
            if is_ko {
                "패널"
            } else {
                "Panels"
            }
        }
        StrKey::PanelSpeedGraph => {
            if is_ko {
                "자동 트윅스터 & 스피드 그래프"
            } else {
                "Auto-Twixtor & Speed Graph"
            }
        }
        StrKey::AdvancedToggle => {
            if is_ko {
                "세부 그래프"
            } else {
                "Advanced"
            }
        }
        StrKey::AdvancedHint => {
            if is_ko {
                "세부 베지어 스피드 그래프 펼치기/접기"
            } else {
                "Toggle the detailed Bezier Speed Graph editor"
            }
        }
        StrKey::FitClipInView => {
            if is_ko {
                "클립 전체 보기 (U)"
            } else {
                "Fit Clip in View (U)"
            }
        }
        StrKey::DropKillHint => {
            if is_ko {
                "킬 클립 영상 드롭 또는 가져오기"
            } else {
                "Drop or import gameplay kill clips"
            }
        }
        StrKey::DropFootageHint => {
            if is_ko {
                "시네마틱 푸티지 / 프리캠 영상 드롭 또는 가져오기"
            } else {
                "Drop or import B-roll / freecam footage clips"
            }
        }
        StrKey::DropBgmHint => {
            if is_ko {
                "BGM 음원 드롭 또는 가져오기 (없으면 가상 BPM 그리드 적용)"
            } else {
                "Drop or import optional BGM audio (virtual BPM grid used if empty)"
            }
        }
        StrKey::AutoTwixtorBtn => {
            if is_ko {
                "자동 트윅스터"
            } else {
                "Auto-Twixtor"
            }
        }
        StrKey::AutoTwixtorHint => {
            if is_ko {
                "킬 클립과 푸티지를 자동 분류하고 비트 싱크 트윅스터 컷을 조립합니다"
            } else {
                "Auto-classify kill clips & footage, then assemble beat-synced Twixtor cuts"
            }
        }
        StrKey::MacroDepth => {
            if is_ko {
                "슬로우 깊이"
            } else {
                "Depth"
            }
        }
        StrKey::MacroDepthHint => {
            if is_ko {
                "타격 직후 트윅스터 감속 강도"
            } else {
                "Post-impact slow-mo depth"
            }
        }
        StrKey::MacroWhip => {
            if is_ko {
                "휩 속도감"
            } else {
                "Whip"
            }
        }
        StrKey::MacroWhipHint => {
            if is_ko {
                "컷 전환 가속 및 벨로시티 탄력"
            } else {
                "Match-cut whip speed & snap"
            }
        }
        StrKey::MacroMix => {
            if is_ko {
                "푸티지 비중"
            } else {
                "Mix"
            }
        }
        StrKey::MacroMixHint => {
            if is_ko {
                "킬 클립 사이 시네마틱 교차 비율"
            } else {
                "Cinematic B-roll intercut ratio"
            }
        }
        StrKey::MacroImpact => {
            if is_ko {
                "타격 임팩트"
            } else {
                "Impact"
            }
        }
        StrKey::MacroImpactHint => {
            if is_ko {
                "줌 펀치 · 마이크로 셰이크 · 타격음"
            } else {
                "Zoom punch, micro-shake & sub SFX"
            }
        }
        StrKey::EmptyTimelineHint => {
            if is_ko {
                "킬 클립과 푸티지를 추가한 뒤 자동 트윅스터를 실행하세요."
            } else {
                "Drop kill clips and footage, then run Auto-Twixtor."
            }
        }
        StrKey::CompactAdvancedHint => {
            if is_ko {
                "세부 그래프를 눌러 베지어 속도 곡선을 직접 편집할 수 있습니다"
            } else {
                "Click Advanced to open the Bezier Speed Graph"
            }
        }
        StrKey::GraphEmptyHint => {
            if is_ko {
                "더블클릭해\n키프레임 추가"
            } else {
                "Double-click the graph to add a keyframe"
            }
        }
        StrKey::PinLockBtn => {
            if is_ko {
                "핀 고정"
            } else {
                "Pin-Lock"
            }
        }
        StrKey::EasyEaseBtn => {
            if is_ko {
                "이지 이즈"
            } else {
                "Easy Ease"
            }
        }
        StrKey::LinearBtn => {
            if is_ko {
                "리니어"
            } else {
                "Linear"
            }
        }
        StrKey::Whip85Btn => {
            if is_ko {
                "휩 85%"
            } else {
                "Whip 85%"
            }
        }
        StrKey::AutoTrimBgm => {
            if is_ko {
                "드롭 구간 BGM 자동 맞춤"
            } else {
                "Auto-Trim BGM to Drop"
            }
        }
        StrKey::ImpactWhooshSfx => {
            if is_ko {
                "타격 · 전환 효과음"
            } else {
                "Impact & Whoosh SFX"
            }
        }
        StrKey::TabProject => {
            if is_ko {
                "프로젝트"
            } else {
                "Project"
            }
        }
        StrKey::TabTransitions => {
            if is_ko {
                "트랜지션"
            } else {
                "Transitions"
            }
        }
        StrKey::TabVelocityPresets => {
            if is_ko {
                "벨로시티 프리셋"
            } else {
                "Velocity Presets"
            }
        }
        StrKey::FindMediaHint => {
            if is_ko {
                "미디어 검색 (Cmd+F)"
            } else {
                "Find Media (Cmd+F)"
            }
        }
        StrKey::ImportBtn => {
            if is_ko {
                "가져오기"
            } else {
                "Import"
            }
        }
        StrKey::ImportMedia => {
            if is_ko {
                "미디어 가져오기"
            } else {
                "Import Media"
            }
        }
        StrKey::GameValorant => {
            if is_ko {
                "발로란트"
            } else {
                "Valorant"
            }
        }
        StrKey::GameCs2 => "CS2",
        StrKey::GamePubg => {
            if is_ko {
                "배틀그라운드"
            } else {
                "PUBG"
            }
        }
        StrKey::GameApex => {
            if is_ko {
                "에이펙스"
            } else {
                "Apex"
            }
        }
        StrKey::GameOverwatch2 => {
            if is_ko {
                "오버워치 2"
            } else {
                "Overwatch 2"
            }
        }
        StrKey::EmptyMediaFiltered => {
            if is_ko {
                "조건에 맞는 미디어가 없습니다."
            } else {
                "No media matches this filter."
            }
        }
        StrKey::EmptyMediaPool => {
            if is_ko {
                "킬 클립과 푸티지를 추가한 뒤 자동 트윅스터를 실행하세요."
            } else {
                "Drop kill clips and footage, then run Auto-Twixtor."
            }
        }
        StrKey::OfflineTag => {
            if is_ko {
                "오프라인"
            } else {
                "Offline"
            }
        }
        StrKey::MonoLabel => {
            if is_ko {
                "모노"
            } else {
                "Mono"
            }
        }
        StrKey::StereoLabel => {
            if is_ko {
                "스테레오"
            } else {
                "Stereo"
            }
        }
        StrKey::OpenInSourceMonitor => {
            if is_ko {
                "소스 모니터에서 열기"
            } else {
                "Open in Source Monitor"
            }
        }
        StrKey::InsertAtPlayhead => {
            if is_ko {
                "재생 헤드 위치에 삽입"
            } else {
                "Insert at Playhead"
            }
        }
        StrKey::AppendToTimeline => {
            if is_ko {
                "타임라인 끝에 추가"
            } else {
                "Append to Timeline"
            }
        }
        StrKey::RemoveFromMusicTrack => {
            if is_ko {
                "BGM 트랙에서 제거"
            } else {
                "Remove from Music Track"
            }
        }
        StrKey::UseAsMusic => {
            if is_ko {
                "BGM으로 사용"
            } else {
                "Use as Music"
            }
        }
        StrKey::ConvertToCfrProxy => {
            if is_ko {
                "CFR 프록시로 변환"
            } else {
                "Convert to CFR Proxy"
            }
        }
        StrKey::ScanForKills => {
            if is_ko {
                "킬 포인트 스캔"
            } else {
                "Scan for Kills"
            }
        }
        StrKey::GameTagHeading => {
            if is_ko {
                "게임 프로필"
            } else {
                "Game Tag"
            }
        }
        StrKey::NoneLabel => {
            if is_ko {
                "없음"
            } else {
                "None"
            }
        }
        StrKey::ClipRoleHeading => {
            if is_ko {
                "클립 역할"
            } else {
                "Clip Role"
            }
        }
        StrKey::RoleAutoDetect => {
            if is_ko {
                "자동 감지"
            } else {
                "Auto Detect"
            }
        }
        StrKey::RoleKillClip => {
            if is_ko {
                "킬 클립"
            } else {
                "Kill Clip"
            }
        }
        StrKey::RoleFootage => {
            if is_ko {
                "시네마틱 푸티지"
            } else {
                "Footage (B-Roll)"
            }
        }
        StrKey::RevealInFinder => {
            if is_ko {
                "Finder에서 보기"
            } else {
                "Reveal in Finder"
            }
        }
        StrKey::RemoveFromProject => {
            if is_ko {
                "프로젝트에서 제거"
            } else {
                "Remove from Project"
            }
        }
        StrKey::RemoveUnusedMedia => {
            if is_ko {
                "미사용 미디어 정리"
            } else {
                "Remove Unused Media"
            }
        }
        StrKey::EffectControls => {
            if is_ko {
                "이펙트 컨트롤"
            } else {
                "Effect Controls"
            }
        }
        StrKey::SelectClipToEdit => {
            if is_ko {
                "타임라인에서 클립을 선택해 이펙트를 편집하세요."
            } else {
                "Select a clip in the timeline to edit its effects."
            }
        }
        StrKey::SectionVelocityInterp => {
            if is_ko {
                "벨로시티 & 프레임 보간"
            } else {
                "Velocity & Interpolation"
            }
        }
        StrKey::SectionRsmb => {
            if is_ko {
                "모션 블러 (RSMB)"
            } else {
                "Motion Blur (RSMB)"
            }
        }
        StrKey::SectionImpactFx => {
            if is_ko {
                "임팩트 FX"
            } else {
                "Impact FX"
            }
        }
        StrKey::SectionHudProtect => {
            if is_ko {
                "HUD 보호"
            } else {
                "HUD Protect"
            }
        }
        StrKey::SectionDepthFx => {
            if is_ko {
                "3D 씬 FX"
            } else {
                "3D Scene FX"
            }
        }
        StrKey::SectionRimGlow => {
            if is_ko {
                "림 글로우"
            } else {
                "Rim Glow"
            }
        }
        StrKey::SectionKillFlash => {
            if is_ko {
                "킬 플래시"
            } else {
                "Kill Flash"
            }
        }
        StrKey::SceneCutGuard => {
            if is_ko {
                "장면 전환 왜곡 방지"
            } else {
                "Scene-Cut Guard"
            }
        }
        StrKey::FrameInterpRife => {
            if is_ko {
                "프레임 보간 (RIFE)"
            } else {
                "Frame Interpolation (RIFE)"
            }
        }
        StrKey::MotionBlurRsmb => {
            if is_ko {
                "모션 블러 (RSMB)"
            } else {
                "Motion Blur (RSMB)"
            }
        }
        StrKey::ShutterAngle => {
            if is_ko {
                "셔터 각도"
            } else {
                "Shutter Angle"
            }
        }
        StrKey::BlurAmount => {
            if is_ko {
                "블러 강도"
            } else {
                "Blur Amount"
            }
        }
        StrKey::BlurSamples => {
            if is_ko {
                "샘플 수"
            } else {
                "Samples"
            }
        }
        StrKey::BlurSensitivity => {
            if is_ko {
                "감도"
            } else {
                "Sensitivity"
            }
        }
        StrKey::CoupleToSpeed => {
            if is_ko {
                "속도 연동"
            } else {
                "Couple to Speed"
            }
        }
        StrKey::SpeedLabel => {
            if is_ko {
                "속도"
            } else {
                "Speed"
            }
        }
        StrKey::KeepHudSharp => {
            if is_ko {
                "HUD 선명도 유지"
            } else {
                "Keep HUD Sharp"
            }
        }
        StrKey::GameLayout => {
            if is_ko {
                "게임 레이아웃"
            } else {
                "Game Layout"
            }
        }
        StrKey::StaticThreshold => {
            if is_ko {
                "정적 임계값"
            } else {
                "Static Threshold"
            }
        }
        StrKey::ShowZonesInMonitor => {
            if is_ko {
                "모니터에 보호 구역 표시"
            } else {
                "Show Zones in Monitor"
            }
        }
        StrKey::Scene3dFx => {
            if is_ko {
                "3D 씬 FX"
            } else {
                "3D Scene FX"
            }
        }
        StrKey::ScanWave => {
            if is_ko {
                "스캔 웨이브"
            } else {
                "Scan Wave"
            }
        }
        StrKey::ScanStrength => {
            if is_ko {
                "스캔 강도"
            } else {
                "Scan Strength"
            }
        }
        StrKey::BackgroundBlur => {
            if is_ko {
                "배경 블러"
            } else {
                "Background Blur"
            }
        }
        StrKey::FocusDepth => {
            if is_ko {
                "초점 깊이"
            } else {
                "Focus Depth"
            }
        }
        StrKey::FogLabel => {
            if is_ko {
                "안개"
            } else {
                "Fog"
            }
        }
        StrKey::RimGlow => {
            if is_ko {
                "림 글로우"
            } else {
                "Rim Glow"
            }
        }
        StrKey::WidthLabel => {
            if is_ko {
                "두께"
            } else {
                "Width"
            }
        }
        StrKey::StrengthLabel => {
            if is_ko {
                "강도"
            } else {
                "Strength"
            }
        }
        StrKey::DesaturateBg => {
            if is_ko {
                "배경 채도 감소"
            } else {
                "Desaturate Background"
            }
        }
        StrKey::KillFlash => {
            if is_ko {
                "킬 플래시"
            } else {
                "Kill Flash"
            }
        }
        StrKey::ExposureLabel => {
            if is_ko {
                "노출"
            } else {
                "Exposure"
            }
        }
        StrKey::ContrastLabel => {
            if is_ko {
                "대비"
            } else {
                "Contrast"
            }
        }
        StrKey::DesaturateLabel => {
            if is_ko {
                "채도 감소"
            } else {
                "Desaturate"
            }
        }
        StrKey::DefaultLabel => {
            if is_ko {
                "기본값"
            } else {
                "Default"
            }
        }
        StrKey::EngineRife => "RIFE",
        StrKey::EngineFlow => {
            if is_ko {
                "플로우"
            } else {
                "Flow"
            }
        }
        StrKey::EngineBlend => {
            if is_ko {
                "블렌드"
            } else {
                "Blend"
            }
        }
        StrKey::EngineNear => {
            if is_ko {
                "최근접"
            } else {
                "Near"
            }
        }
        StrKey::BlurOff => {
            if is_ko {
                "끔"
            } else {
                "Off"
            }
        }
        StrKey::BlurClean => {
            if is_ko {
                "클린"
            } else {
                "Clean"
            }
        }
        StrKey::BlurFrag => {
            if is_ko {
                "프랙"
            } else {
                "Frag"
            }
        }
        StrKey::BlurOverdrive => {
            if is_ko {
                "오버드라이브"
            } else {
                "Overdrive"
            }
        }
        StrKey::AudioAndMarkers => {
            if is_ko {
                "오디오 & 마커"
            } else {
                "Audio & Markers"
            }
        }
        StrKey::NoMusic => {
            if is_ko {
                "BGM 없음"
            } else {
                "No music"
            }
        }
        StrKey::ChooseTrackToSync => {
            if is_ko {
                "싱크할 트랙을 선택하세요"
            } else {
                "Choose a track to sync to"
            }
        }
        StrKey::ChangeMusic => {
            if is_ko {
                "BGM 변경"
            } else {
                "Change Music"
            }
        }
        StrKey::TempoHeading => {
            if is_ko {
                "템포"
            } else {
                "Tempo"
            }
        }
        StrKey::BpmLabel => "BPM",
        StrKey::OffsetLabel => {
            if is_ko {
                "오프셋"
            } else {
                "Offset"
            }
        }
        StrKey::GridLabel => {
            if is_ko {
                "그리드"
            } else {
                "Grid"
            }
        }
        StrKey::TapTempo => {
            if is_ko {
                "탭 템포"
            } else {
                "Tap Tempo"
            }
        }
        StrKey::TapTempoHint => {
            if is_ko {
                "박자에 맞춰 탭 (T)"
            } else {
                "Tap on every beat (T)"
            }
        }
        StrKey::AnalyzeFft => {
            if is_ko {
                "FFT 비트 분석"
            } else {
                "Analyze FFT"
            }
        }
        StrKey::AnalyzeFftHint => {
            if is_ko {
                "BPM, 킥, 스네어, 드롭 자동 감지"
            } else {
                "Find the tempo, kicks, snares and drops"
            }
        }
        StrKey::MarkersHeading => {
            if is_ko {
                "마커"
            } else {
                "Markers"
            }
        }
        StrKey::MarkersEmptyHint => {
            if is_ko {
                "BGM을 분석하거나 M 키를 눌러 마커를 추가하세요."
            } else {
                "Analyze the music or press M to add a marker."
            }
        }
        StrKey::ColTime => {
            if is_ko {
                "시간"
            } else {
                "Time"
            }
        }
        StrKey::ColType => {
            if is_ko {
                "종류"
            } else {
                "Type"
            }
        }
        StrKey::ColEnergy => {
            if is_ko {
                "강도"
            } else {
                "Energy"
            }
        }
        StrKey::BeatDetectionSync => {
            if is_ko {
                "비트 감지 & 싱크"
            } else {
                "Beat Detection & Sync"
            }
        }
        StrKey::FftTransientDetection => {
            if is_ko {
                "FFT 트랜지언트 감지"
            } else {
                "FFT Transient Detection"
            }
        }
        StrKey::KickBand => {
            if is_ko {
                "킥 대역"
            } else {
                "Kick Band"
            }
        }
        StrKey::KickSens => {
            if is_ko {
                "킥 감도"
            } else {
                "Kick Sens"
            }
        }
        StrKey::SnareBand => {
            if is_ko {
                "스네어 대역"
            } else {
                "Snare Band"
            }
        }
        StrKey::DropThresh => {
            if is_ko {
                "드롭 임계값"
            } else {
                "Drop Thresh"
            }
        }
        StrKey::AutoSyncActions => {
            if is_ko {
                "자동 싱크 액션"
            } else {
                "Auto-Sync Actions"
            }
        }
        StrKey::SnapClipsToBeats => {
            if is_ko {
                "클립 비트 스냅"
            } else {
                "Snap Clips to Beats"
            }
        }
        StrKey::SnapClipsHint => {
            if is_ko {
                "비디오 컷을 가장 가까운 킥·드롭에 정렬"
            } else {
                "Move the cuts on Video 1 to the nearest Kick or Drop"
            }
        }
        StrKey::AlignImpactSfx => {
            if is_ko {
                "타격 효과음 정렬"
            } else {
                "Align Impact SFX"
            }
        }
        StrKey::AlignSfxHint => {
            if is_ko {
                "효과음 피크를 킬·드롭 마커에 맞춤"
            } else {
                "Put each impact peak on a Kill, Drop or selected marker"
            }
        }
        StrKey::BeatToFxBinding => {
            if is_ko {
                "비트 연동 FX"
            } else {
                "Beat-to-FX Binding"
            }
        }
        StrKey::ExposureFlash => {
            if is_ko {
                "노출 플래시"
            } else {
                "Exposure Flash"
            }
        }
        StrKey::ProgramPrefix => {
            if is_ko {
                "프로그램"
            } else {
                "Program"
            }
        }
        StrKey::SourcePrefix => {
            if is_ko {
                "소스"
            } else {
                "Source"
            }
        }
        StrKey::PreviewPrefix => {
            if is_ko {
                "미리보기"
            } else {
                "Preview"
            }
        }
        StrKey::FitZoom => {
            if is_ko {
                "맞춤"
            } else {
                "Fit"
            }
        }
        StrKey::FullQuality => {
            if is_ko {
                "원본"
            } else {
                "Full"
            }
        }
        StrKey::PlayHint => {
            if is_ko {
                "재생 (Space)"
            } else {
                "Play (Space)"
            }
        }
        StrKey::PauseHint => {
            if is_ko {
                "일시정지 (Space)"
            } else {
                "Pause (Space)"
            }
        }
        StrKey::StepBackHint => {
            if is_ko {
                "1프레임 뒤로 (Left)"
            } else {
                "Step Back 1 Frame (Left)"
            }
        }
        StrKey::StepForwardHint => {
            if is_ko {
                "1프레임 앞으로 (Right)"
            } else {
                "Step Forward 1 Frame (Right)"
            }
        }
        StrKey::PrevMarkerHint => {
            if is_ko {
                "이전 마커 (Shift+Cmd+M)"
            } else {
                "Previous Marker (Shift+Cmd+M)"
            }
        }
        StrKey::NextMarkerHint => {
            if is_ko {
                "다음 마커 (Shift+M)"
            } else {
                "Next Marker (Shift+M)"
            }
        }
        StrKey::AddMarkerHint => {
            if is_ko {
                "마커 추가 (M)"
            } else {
                "Add Marker (M)"
            }
        }
        StrKey::GoToInHint => {
            if is_ko {
                "시작 또는 인 포인트로 이동"
            } else {
                "Go to In or Start"
            }
        }
        StrKey::MarkInHint => {
            if is_ko {
                "인 포인트 지정 (I)"
            } else {
                "Mark In (I)"
            }
        }
        StrKey::MarkOutHint => {
            if is_ko {
                "아웃 포인트 지정 (O)"
            } else {
                "Mark Out (O)"
            }
        }
        StrKey::LoopHint => {
            if is_ko {
                "반복 재생 (Cmd+L)"
            } else {
                "Loop Playback (Cmd+L)"
            }
        }
        StrKey::InsertSourceHint => {
            if is_ko {
                "타임라인에 삽입"
            } else {
                "Insert into Timeline"
            }
        }
        StrKey::PlaybackSpeed => {
            if is_ko {
                "재생 속도"
            } else {
                "Playback Speed"
            }
        }
        StrKey::Mute => {
            if is_ko {
                "음소거"
            } else {
                "Mute"
            }
        }
        StrKey::TimelineBeatGrid => {
            if is_ko {
                "비트 그리드 & 싱크 타임라인"
            } else {
                "Beat Grid & Sync Timeline"
            }
        }
        StrKey::TimelinePrefix => {
            if is_ko {
                "타임라인"
            } else {
                "Timeline"
            }
        }
        StrKey::ToolSelect => {
            if is_ko {
                "선택 도구 (V)"
            } else {
                "Selection Tool (V)"
            }
        }
        StrKey::ToolTrackSelectForward => {
            if is_ko {
                "트랙 선택 앞으로 도구 (A) · Shift: 단일 트랙"
            } else {
                "Track Select Forward Tool (A) · Shift: single track"
            }
        }
        StrKey::ToolTrackSelectBackward => {
            if is_ko {
                "트랙 선택 뒤로 도구 (Shift+A) · Shift: 단일 트랙"
            } else {
                "Track Select Backward Tool (Shift+A) · Shift: single track"
            }
        }
        StrKey::ToolRazor => {
            if is_ko {
                "자르기 도구 (C)"
            } else {
                "Razor Tool (C)"
            }
        }
        StrKey::ToolRipple => {
            if is_ko {
                "리플 편집 도구 (B)"
            } else {
                "Ripple Edit Tool (B)"
            }
        }
        StrKey::ToolSlip => {
            if is_ko {
                "슬립 도구 (Y)"
            } else {
                "Slip Tool (Y)"
            }
        }
        StrKey::ToolHand => {
            if is_ko {
                "손 도구 (H)"
            } else {
                "Hand Tool (H)"
            }
        }
        StrKey::ToolZoom => {
            if is_ko {
                "확대/축소 도구 (Z)"
            } else {
                "Zoom Tool (Z)"
            }
        }
        StrKey::FitTimeline => {
            if is_ko {
                "타임라인 전체 맞춤"
            } else {
                "Fit Timeline"
            }
        }
        StrKey::Skimming => {
            if is_ko {
                "스키밍"
            } else {
                "Skimming"
            }
        }
        StrKey::PointerSnap => {
            if is_ko {
                "마우스 스냅 (레이어·마커 붙기)"
            } else {
                "Pointer Snap (Clips & Markers)"
            }
        }
        StrKey::LinkedSelection => {
            if is_ko {
                "링크 선택"
            } else {
                "Linked Selection"
            }
        }
        StrKey::SnapToDots => {
            if is_ko {
                "스냅 대상..."
            } else {
                "Snap To..."
            }
        }
        StrKey::AddVideoTrack => {
            if is_ko {
                "비디오 트랙 추가"
            } else {
                "Add Video Track"
            }
        }
        StrKey::AddAudioTrack => {
            if is_ko {
                "오디오 트랙 추가"
            } else {
                "Add Audio Track"
            }
        }
        StrKey::AddFxTrack => {
            if is_ko {
                "FX 트랙 추가"
            } else {
                "Add FX Track"
            }
        }
        StrKey::AddAdjustmentClip => {
            if is_ko {
                "조정 클립 추가"
            } else {
                "Add Adjustment Clip at Playhead"
            }
        }
        StrKey::Paste => {
            if is_ko {
                "붙여넣기"
            } else {
                "Paste"
            }
        }
        StrKey::ImportMediaHere => {
            if is_ko {
                "여기에 미디어 가져오기..."
            } else {
                "Import Media Here..."
            }
        }
        StrKey::AddMarkerHere => {
            if is_ko {
                "여기에 마커 추가"
            } else {
                "Add Marker Here"
            }
        }
        StrKey::ClearAllMarkers => {
            if is_ko {
                "모든 마커 삭제"
            } else {
                "Clear All Markers"
            }
        }
        StrKey::ClearMarkersModalMenu => {
            if is_ko {
                "마커 선택 삭제..."
            } else {
                "Clear Markers..."
            }
        }
        StrKey::ClearMarkersTitle => {
            if is_ko {
                "마커 선택 삭제"
            } else {
                "Clear Markers"
            }
        }
        StrKey::SelectAllLabel => {
            if is_ko {
                "전체 선택"
            } else {
                "Select All"
            }
        }
        StrKey::SelectNoneLabel => {
            if is_ko {
                "전체 해제"
            } else {
                "Select None"
            }
        }
        StrKey::AutoBeatsOnlyLabel => {
            if is_ko {
                "자동 비트만"
            } else {
                "Auto Beats Only"
            }
        }
        StrKey::SequenceAndMusicMarkers => {
            if is_ko {
                "시퀀스 · 음악 마커"
            } else {
                "Sequence & Music Markers"
            }
        }
        StrKey::LayerClipMarkersHeading => {
            if is_ko {
                "레이어 클립 마커"
            } else {
                "Layer Clip Markers"
            }
        }
        StrKey::NoMarkersToDelete => {
            if is_ko {
                "삭제할 마커가 없습니다"
            } else {
                "No markers to delete"
            }
        }
        StrKey::ClearSequenceMarkers => {
            if is_ko {
                "시퀀스 마커 삭제"
            } else {
                "Clear Sequence Markers"
            }
        }
        StrKey::ClearLayerMarkers => {
            if is_ko {
                "레이어 마커 삭제"
            } else {
                "Clear Layer Markers"
            }
        }
        StrKey::Cut => {
            if is_ko {
                "잘라내기"
            } else {
                "Cut"
            }
        }
        StrKey::Copy => {
            if is_ko {
                "복사"
            } else {
                "Copy"
            }
        }
        StrKey::Duplicate => {
            if is_ko {
                "복제"
            } else {
                "Duplicate"
            }
        }
        StrKey::SplitAtPlayhead => {
            if is_ko {
                "재생 헤드에서 분할"
            } else {
                "Split at Playhead"
            }
        }
        StrKey::LiftDelete => {
            if is_ko {
                "삭제 (간격 유지)"
            } else {
                "Lift Delete"
            }
        }
        StrKey::RippleDelete => {
            if is_ko {
                "리플 삭제"
            } else {
                "Ripple Delete"
            }
        }
        StrKey::TransitionDots => {
            if is_ko {
                "트랜지션..."
            } else {
                "Transition..."
            }
        }
        StrKey::VelocityPresetDots => {
            if is_ko {
                "벨로시티 프리셋..."
            } else {
                "Velocity Preset..."
            }
        }
        StrKey::ShowInSpeedGraph => {
            if is_ko {
                "스피드 그래프에서 보기"
            } else {
                "Show in Speed Graph"
            }
        }
        StrKey::AddSpeedKeyframe => {
            if is_ko {
                "속도 키프레임 추가"
            } else {
                "Add Speed Keyframe"
            }
        }
        StrKey::ResetSpeed => {
            if is_ko {
                "속도 초기화"
            } else {
                "Reset Speed"
            }
        }
        StrKey::AlternateTakes => {
            if is_ko {
                "대체 컷 후보"
            } else {
                "Alternate Takes"
            }
        }
        StrKey::ShowLinkedAudioTrack => {
            if is_ko {
                "연결된 오디오 트랙 표시"
            } else {
                "Show Linked Audio Track"
            }
        }
        StrKey::GroupLink => {
            if is_ko {
                "그룹 / 링크"
            } else {
                "Group / Link"
            }
        }
        StrKey::UnlinkUngroup => {
            if is_ko {
                "링크 / 그룹 해제"
            } else {
                "Unlink / Ungroup"
            }
        }
        StrKey::AddClipMarker => {
            if is_ko {
                "클립 마커 추가"
            } else {
                "Add Clip Marker"
            }
        }
        StrKey::ClearClipMarkers => {
            if is_ko {
                "클립 마커 전체 삭제"
            } else {
                "Clear Clip Markers"
            }
        }
        StrKey::ResetVolume => {
            if is_ko {
                "음량 초기화 (0.0 dB)"
            } else {
                "Reset Volume (0.0 dB)"
            }
        }
        StrKey::MuteClipAudio => {
            if is_ko {
                "클립 오디오 음소거"
            } else {
                "Mute Clip Audio"
            }
        }
        StrKey::LockTrack => {
            if is_ko {
                "트랙 잠금"
            } else {
                "Lock Track"
            }
        }
        StrKey::Solo => {
            if is_ko {
                "솔로"
            } else {
                "Solo"
            }
        }
        StrKey::Visible => {
            if is_ko {
                "표시"
            } else {
                "Visible"
            }
        }
        StrKey::SelectClipsOnTrack => {
            if is_ko {
                "트랙 클립 모두 선택"
            } else {
                "Select Clips on Track"
            }
        }
        StrKey::MoveTrackUp => {
            if is_ko {
                "트랙 위로 이동"
            } else {
                "Move Track Up"
            }
        }
        StrKey::MoveTrackDown => {
            if is_ko {
                "트랙 아래로 이동"
            } else {
                "Move Track Down"
            }
        }
        StrKey::DeleteTrack => {
            if is_ko {
                "트랙 삭제"
            } else {
                "Delete Track"
            }
        }
        StrKey::MuteMusic => {
            if is_ko {
                "BGM 음소거"
            } else {
                "Mute Music"
            }
        }
        StrKey::MuffleBeforeDrop => {
            if is_ko {
                "드롭 직전 머플 필터"
            } else {
                "Muffle Before Drop"
            }
        }
        StrKey::MoveToStart => {
            if is_ko {
                "처음으로 이동"
            } else {
                "Move to Start"
            }
        }
        StrKey::RemoveMusic => {
            if is_ko {
                "BGM 제거"
            } else {
                "Remove Music"
            }
        }
        StrKey::ImportMusicDots => {
            if is_ko {
                "BGM 가져오기..."
            } else {
                "Import Music..."
            }
        }
        StrKey::GoToMarker => {
            if is_ko {
                "마커로 이동"
            } else {
                "Go to Marker"
            }
        }
        StrKey::DeleteMarker => {
            if is_ko {
                "마커 삭제"
            } else {
                "Delete Marker"
            }
        }
        StrKey::AddMarker => {
            if is_ko {
                "마커 추가"
            } else {
                "Add Marker"
            }
        }
        StrKey::SelectAllMarkers => {
            if is_ko {
                "모든 마커 선택"
            } else {
                "Select All Markers"
            }
        }
        StrKey::DeleteSelectedMarkers => {
            if is_ko {
                "선택 마커 삭제"
            } else {
                "Delete Selected Markers"
            }
        }
        StrKey::DeleteAllMarkers => {
            if is_ko {
                "모든 마커 삭제"
            } else {
                "Delete All Markers"
            }
        }
        StrKey::Reset => {
            if is_ko {
                "초기화"
            } else {
                "Reset"
            }
        }
        StrKey::RemoveKeyframes => {
            if is_ko {
                "키프레임 제거"
            } else {
                "Remove Keyframes"
            }
        }
        StrKey::AddKeyframeAtPlayhead => {
            if is_ko {
                "현재 위치에 키프레임 추가"
            } else {
                "Add Keyframe at Playhead"
            }
        }
        StrKey::SelectAllKeyframes => {
            if is_ko {
                "모든 키프레임 선택"
            } else {
                "Select All Keyframes"
            }
        }
        StrKey::DeleteSelectedKeyframes => {
            if is_ko {
                "선택 키프레임 삭제"
            } else {
                "Delete Selected Keyframes"
            }
        }
        StrKey::PinFrameAtPlayhead => {
            if is_ko {
                "현재 프레임 핀 고정"
            } else {
                "Pin Frame at Playhead"
            }
        }
        StrKey::RemoveAllPins => {
            if is_ko {
                "모든 핀 제거"
            } else {
                "Remove All Pins"
            }
        }
        StrKey::RemoveTransition => {
            if is_ko {
                "트랜지션 제거"
            } else {
                "Remove Transition"
            }
        }
        StrKey::PresetsTab => {
            if is_ko {
                "프리셋"
            } else {
                "Presets"
            }
        }
        StrKey::SourceHeading => {
            if is_ko {
                "원본 정보"
            } else {
                "Source"
            }
        }
        StrKey::SequenceLabel => {
            if is_ko {
                "시퀀스"
            } else {
                "Sequence"
            }
        }
        StrKey::FrameSizeLabel => {
            if is_ko {
                "해상도"
            } else {
                "Frame Size"
            }
        }
        StrKey::FrameRateLabel => {
            if is_ko {
                "프레임 레이트"
            } else {
                "Frame Rate"
            }
        }
        StrKey::DurationLabel => {
            if is_ko {
                "길이"
            } else {
                "Duration"
            }
        }
        StrKey::ClipsLabel => {
            if is_ko {
                "클립 수"
            } else {
                "Clips"
            }
        }
        StrKey::EntireSequence => {
            if is_ko {
                "전체 시퀀스"
            } else {
                "Entire Sequence"
            }
        }
        StrKey::InToOut => {
            if is_ko {
                "인~아웃 구간"
            } else {
                "In to Out"
            }
        }
        StrKey::InLabel => {
            if is_ko {
                "시작"
            } else {
                "In"
            }
        }
        StrKey::OutLabel => {
            if is_ko {
                "끝"
            } else {
                "Out"
            }
        }
        StrKey::FileNameLabel => {
            if is_ko {
                "파일명"
            } else {
                "File Name"
            }
        }
        StrKey::LocationLabel => {
            if is_ko {
                "저장 위치"
            } else {
                "Location"
            }
        }
        StrKey::BrowseDots => {
            if is_ko {
                "찾아보기..."
            } else {
                "Browse..."
            }
        }
        StrKey::CodecLabel => {
            if is_ko {
                "코덱"
            } else {
                "Codec"
            }
        }
        StrKey::ResolutionLabel => {
            if is_ko {
                "해상도"
            } else {
                "Resolution"
            }
        }
        StrKey::QualityLabel => {
            if is_ko {
                "화질"
            } else {
                "Quality"
            }
        }
        StrKey::FillFrame => {
            if is_ko {
                "프레임 꽉 채우기"
            } else {
                "Fill Frame"
            }
        }
        StrKey::RsmbSamples => {
            if is_ko {
                "RSMB 샘플"
            } else {
                "RSMB Samples"
            }
        }
        StrKey::IncludeAudio => {
            if is_ko {
                "오디오 포함"
            } else {
                "Include Audio"
            }
        }
        StrKey::ExportVideo => {
            if is_ko {
                "영상 내보내기"
            } else {
                "Export Video"
            }
        }
        StrKey::Cancel => {
            if is_ko {
                "취소"
            } else {
                "Cancel"
            }
        }
        StrKey::Done => {
            if is_ko {
                "완료"
            } else {
                "Done"
            }
        }
        StrKey::Create => {
            if is_ko {
                "만들기"
            } else {
                "Create"
            }
        }
        StrKey::Save => {
            if is_ko {
                "저장"
            } else {
                "Save"
            }
        }
        StrKey::Apply => {
            if is_ko {
                "적용"
            } else {
                "Apply"
            }
        }
        StrKey::Close => {
            if is_ko {
                "닫기"
            } else {
                "Close"
            }
        }
        StrKey::ChooseDots => {
            if is_ko {
                "선택..."
            } else {
                "Choose..."
            }
        }
        StrKey::Remove => {
            if is_ko {
                "제거"
            } else {
                "Remove"
            }
        }
        StrKey::Restore => {
            if is_ko {
                "복원"
            } else {
                "Restore"
            }
        }
        StrKey::SaveSnapshot => {
            if is_ko {
                "스냅샷 저장"
            } else {
                "Save Snapshot"
            }
        }
        StrKey::CheckingEncoders => {
            if is_ko {
                "인코더 확인 중..."
            } else {
                "Checking encoders..."
            }
        }
        StrKey::QualityDraft => {
            if is_ko {
                "드래프트"
            } else {
                "Draft"
            }
        }
        StrKey::QualityBalanced => {
            if is_ko {
                "균형"
            } else {
                "Balanced"
            }
        }
        StrKey::QualityHigh => {
            if is_ko {
                "고화질"
            } else {
                "High"
            }
        }
        StrKey::QualityLossless => {
            if is_ko {
                "무손실급"
            } else {
                "Visually Lossless"
            }
        }
        StrKey::NewProjectTitle => {
            if is_ko {
                "새 프로젝트"
            } else {
                "New Project"
            }
        }
        StrKey::ProjectSettingsTitle => {
            if is_ko {
                "프로젝트 설정"
            } else {
                "Project Settings"
            }
        }
        StrKey::PreferencesTitle => {
            if is_ko {
                "환경설정"
            } else {
                "Preferences"
            }
        }
        StrKey::ImportYoutubeTitle => {
            if is_ko {
                "유튜브 BGM 가져오기"
            } else {
                "Import YouTube Music"
            }
        }
        StrKey::AiDirectorTitle => {
            if is_ko {
                "AI 디렉터"
            } else {
                "AI Director"
            }
        }
        StrKey::NameLabel => {
            if is_ko {
                "이름"
            } else {
                "Name"
            }
        }
        StrKey::ProjectFolder => {
            if is_ko {
                "프로젝트 폴더"
            } else {
                "Project Folder"
            }
        }
        StrKey::ColorLut => {
            if is_ko {
                "컬러 LUT"
            } else {
                "Color LUT"
            }
        }
        StrKey::FileLabel => {
            if is_ko {
                "파일"
            } else {
                "File"
            }
        }
        StrKey::IntensityLabel => {
            if is_ko {
                "강도"
            } else {
                "Intensity"
            }
        }
        StrKey::BackupsHeading => {
            if is_ko {
                "백업"
            } else {
                "Backups"
            }
        }
        StrKey::NoSnapshotsHint => {
            if is_ko {
                "저장된 스냅샷이 없습니다. Cmd+S로 생성할 수 있습니다."
            } else {
                "No snapshots yet. Press Cmd+S to save one."
            }
        }
        StrKey::AudioHeading => {
            if is_ko {
                "오디오"
            } else {
                "Audio"
            }
        }
        StrKey::OutputDevice => {
            if is_ko {
                "출력 장치"
            } else {
                "Output Device"
            }
        }
        StrKey::Reconnect => {
            if is_ko {
                "다시 연결"
            } else {
                "Reconnect"
            }
        }
        StrKey::WhenItChanges => {
            if is_ko {
                "장치 변경 시"
            } else {
                "When It Changes"
            }
        }
        StrKey::AudioNotifyToggle => {
            if is_ko {
                "출력 장치가 변경되면 알림 표시"
            } else {
                "Tell me when the output device changes"
            }
        }
        StrKey::SystemDefault => {
            if is_ko {
                "시스템 기본값"
            } else {
                "System Default"
            }
        }
        StrKey::NoAudioDevice => {
            if is_ko {
                "연결된 오디오 장치가 없습니다"
            } else {
                "No audio device is connected"
            }
        }
        StrKey::ProjectsAndMedia => {
            if is_ko {
                "프로젝트 및 미디어"
            } else {
                "Projects and Media"
            }
        }
        StrKey::AutoBackup => {
            if is_ko {
                "자동 백업"
            } else {
                "Auto Backup"
            }
        }
        StrKey::LanguageLabel => {
            if is_ko {
                "인터페이스 언어"
            } else {
                "Interface Language"
            }
        }
        StrKey::PolicyContinue => {
            if is_ko {
                "전환 후 재생 유지"
            } else {
                "Switch and Keep Playing"
            }
        }
        StrKey::PolicyPause => {
            if is_ko {
                "전환 후 일시정지"
            } else {
                "Switch and Pause"
            }
        }
        StrKey::PolicyManual => {
            if is_ko {
                "수동 재연결 대기"
            } else {
                "Wait for Reconnect"
            }
        }
        StrKey::ImportFirstWarning => {
            if is_ko {
                "킬 클립과 푸티지를 추가한 뒤 자동 트윅스터를 실행하세요."
            } else {
                "Drop kill clips and footage, then run Auto-Twixtor."
            }
        }
        StrKey::ZoomHeading => {
            if is_ko {
                "확대/축소"
            } else {
                "Zoom"
            }
        }
        StrKey::PreviewResolution => {
            if is_ko {
                "프리뷰 해상도"
            } else {
                "Preview Resolution"
            }
        }
        StrKey::MarkIn => {
            if is_ko {
                "인 포인트 지정"
            } else {
                "Mark In"
            }
        }
        StrKey::MarkOut => {
            if is_ko {
                "아웃 포인트 지정"
            } else {
                "Mark Out"
            }
        }
        StrKey::ClearInOut => {
            if is_ko {
                "인/아웃 해제"
            } else {
                "Clear In and Out"
            }
        }
        StrKey::LoopPlayback => {
            if is_ko {
                "반복 재생"
            } else {
                "Loop Playback"
            }
        }
        StrKey::ShowHudZones => {
            if is_ko {
                "HUD 보호 구역 표시"
            } else {
                "Show HUD Zones"
            }
        }
        StrKey::TrimStartToPlayhead => {
            if is_ko {
                "앞부분 재생 헤드까지 자르기"
            } else {
                "Trim Start to Playhead"
            }
        }
        StrKey::TrimEndToPlayhead => {
            if is_ko {
                "뒷부분 재생 헤드까지 자르기"
            } else {
                "Trim End to Playhead"
            }
        }
        StrKey::ResetTrackHeight => {
            if is_ko {
                "트랙 높이 초기화"
            } else {
                "Reset Track Height"
            }
        }
        StrKey::ResetAllTrackHeights => {
            if is_ko {
                "모든 트랙 높이 초기화"
            } else {
                "Reset All Track Heights"
            }
        }
        StrKey::TargetTrackLabel => {
            if is_ko {
                "삽입 대상 트랙으로 선택"
            } else {
                "Target Track for Insert"
            }
        }
        StrKey::ProxyReadyTag => "PROXY",
        StrKey::RenameAsset => {
            if is_ko {
                "이름 바꾸기"
            } else {
                "Rename"
            }
        }
        StrKey::ShowAllPanels => {
            if is_ko {
                "모든 패널 다시 열기"
            } else {
                "Show All Panels"
            }
        }
        StrKey::PanelsMenuHint => {
            if is_ko {
                "패널 표시 및 복구"
            } else {
                "Panels & Layout"
            }
        }
        StrKey::OptimizePackage => {
            if is_ko {
                "프로젝트 패키지 최적화 (.vproj)"
            } else {
                "Optimize Project Package (.vproj)"
            }
        }
        StrKey::YoutubeFetchBtn => {
            if is_ko {
                "유튜브"
            } else {
                "YouTube"
            }
        }
        StrKey::MediaSizeCompact => {
            if is_ko {
                "작게 (S)"
            } else {
                "Compact List (S)"
            }
        }
        StrKey::MediaSizeMedium => {
            if is_ko {
                "보통 (M)"
            } else {
                "Medium List (M)"
            }
        }
        StrKey::MediaSizeLarge => {
            if is_ko {
                "크게 (L)"
            } else {
                "Large List (L)"
            }
        }
        StrKey::MediaSizeGrid => {
            if is_ko {
                "카드 그리드 (G)"
            } else {
                "Thumbnail Grid (G)"
            }
        }
        StrKey::AddTrackTitle => {
            if is_ko {
                "트랙 번호 지정 추가"
            } else {
                "Add Track with Number"
            }
        }
        StrKey::AddTrackWithNumber => {
            if is_ko {
                "트랙 번호 지정 추가..."
            } else {
                "Add Track with Number..."
            }
        }
        StrKey::TrackTypeLabel => {
            if is_ko {
                "트랙 종류"
            } else {
                "Track Type"
            }
        }
        StrKey::TrackNumberLabel => {
            if is_ko {
                "트랙 번호"
            } else {
                "Track Number"
            }
        }
        StrKey::TrackVideoKind => {
            if is_ko {
                "비디오 (V)"
            } else {
                "Video (V)"
            }
        }
        StrKey::TrackAudioKind => {
            if is_ko {
                "오디오 (A)"
            } else {
                "Audio (A)"
            }
        }
        StrKey::TrackFxKind => {
            if is_ko {
                "조정 FX"
            } else {
                "Adjustment FX"
            }
        }
        StrKey::AvailableNumbersLabel => {
            if is_ko {
                "사용 가능 번호"
            } else {
                "Available"
            }
        }
        StrKey::UsedNumbersExcluded => {
            if is_ko {
                "이미 존재하여 제외됨"
            } else {
                "Already in use (excluded)"
            }
        }
        StrKey::TrackNumberExistsError => {
            if is_ko {
                "이미 존재하는 트랙 번호입니다. 다른 번호를 선택하세요."
            } else {
                "This track number already exists. Choose another number."
            }
        }
        StrKey::TrackNumberInvalidError => {
            if is_ko {
                "1에서 999 사이의 숫자를 입력하세요."
            } else {
                "Enter a number between 1 and 999."
            }
        }
        StrKey::AddBtn => {
            if is_ko {
                "추가"
            } else {
                "Add"
            }
        }
    }
}

pub fn fmt_importing(locale: UiLocale, completed: u32, total: u32) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("미디어 불러오는 중 ({completed}/{total})")
    } else {
        format!("Importing media ({completed}/{total})")
    }
}

pub fn fmt_building_proxies(locale: UiLocale, count: usize, avg_pct: f32) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("프록시 자동 생성 중 ({count}개 · {avg_pct:.0}%)")
    } else {
        format!("Building proxies ({count} · {avg_pct:.0}%)")
    }
}

pub fn fmt_insert_selected(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("선택 {count}개 삽입")
    } else {
        format!("Insert {count} Selected")
    }
}

pub fn fmt_remove_selected(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("선택 {count}개 프로젝트에서 제거")
    } else {
        format!("Remove {count} Selected")
    }
}

pub fn fmt_tracks_selected(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("트랙 {count}개 선택됨")
    } else {
        format!("{count} Tracks Selected")
    }
}

pub fn fmt_lock_tracks(locale: UiLocale, count: usize, lock: bool) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        if lock {
            format!("트랙 {count}개 잠그기")
        } else {
            format!("트랙 {count}개 잠금 해제")
        }
    } else if lock {
        format!("Lock {count} Tracks")
    } else {
        format!("Unlock {count} Tracks")
    }
}

pub fn fmt_visible_tracks(locale: UiLocale, count: usize, show: bool) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        if show {
            format!("트랙 {count}개 표시")
        } else {
            format!("트랙 {count}개 숨기기")
        }
    } else if show {
        format!("Show {count} Tracks")
    } else {
        format!("Hide {count} Tracks")
    }
}

pub fn fmt_mute_tracks(locale: UiLocale, count: usize, mute: bool) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        if mute {
            format!("오디오 트랙 {count}개 음소거")
        } else {
            format!("오디오 트랙 {count}개 음소거 해제")
        }
    } else if mute {
        format!("Mute {count} Audio Tracks")
    } else {
        format!("Unmute {count} Audio Tracks")
    }
}

pub fn fmt_solo_tracks(locale: UiLocale, count: usize, solo: bool) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        if solo {
            format!("오디오 트랙 {count}개 솔로")
        } else {
            format!("오디오 트랙 {count}개 솔로 해제")
        }
    } else if solo {
        format!("Solo {count} Audio Tracks")
    } else {
        format!("Unsolo {count} Audio Tracks")
    }
}

pub fn fmt_select_clips_on_tracks(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("선택 트랙 {count}개의 클립 모두 선택")
    } else {
        format!("Select Clips on {count} Tracks")
    }
}

pub fn fmt_reset_selected_track_heights(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("선택 트랙 {count}개 높이 초기화")
    } else {
        format!("Reset {count} Track Heights")
    }
}

pub fn fmt_delete_tracks(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("트랙 {count}개 삭제")
    } else {
        format!("Delete {count} Tracks")
    }
}

pub fn fmt_kill_chip(locale: UiLocale, n: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("+ 킬 클립 ({n})")
    } else {
        format!("+ Kill ({n})")
    }
}

pub fn fmt_footage_chip(locale: UiLocale, n: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("+ 푸티지 ({n})")
    } else {
        format!("+ Footage ({n})")
    }
}

pub fn fmt_bgm_chip(bpm: Option<f32>) -> String {
    match bpm {
        Some(v) => format!("BGM {:.0}", v.max(60.0)),
        None => "+ BGM".to_string(),
    }
}

pub fn fmt_assembled(locale: UiLocale, cuts: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("총 {cuts}개 컷 조립 완료")
    } else {
        format!("Assembled {cuts} cuts")
    }
}

pub fn fmt_compact_summary(
    locale: UiLocale,
    clips: usize,
    depth: f32,
    whip: f32,
    mix: f32,
    impact: f32,
) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!(
            "컷 {clips}개 · 슬로우 {:.0}% · 휩 {:.0}% · 푸티지 {:.0}% · 임팩트 {:.0}%",
            depth * 100.0,
            whip * 100.0,
            mix * 100.0,
            impact * 100.0,
        )
    } else {
        format!(
            "{clips} clips  Depth {:.0}%  Whip {:.0}%  Mix {:.0}%  Impact {:.0}%",
            depth * 100.0,
            whip * 100.0,
            mix * 100.0,
            impact * 100.0,
        )
    }
}

pub fn workspace_tab_label(locale: UiLocale, tab: WorkspaceTab) -> &'static str {
    match tab {
        WorkspaceTab::Edit => t(locale, StrKey::TabEdit),
        WorkspaceTab::Velocity => t(locale, StrKey::TabVelocity),
        WorkspaceTab::BeatSync => t(locale, StrKey::TabBeatSync),
        WorkspaceTab::Export => t(locale, StrKey::TabExport),
    }
}

pub fn output_aspect_label(locale: UiLocale, aspect: OutputAspect) -> &'static str {
    match aspect {
        OutputAspect::Landscape16x9 => t(locale, StrKey::Aspect16x9),
        OutputAspect::Vertical9x16 => t(locale, StrKey::Aspect9x16),
    }
}

pub fn snap_mode_label(locale: UiLocale, mode: SnapMode) -> &'static str {
    let is_ko = locale.resolve_locale() == UiLocale::Ko;
    match mode {
        SnapMode::Beat => {
            if is_ko {
                "비트"
            } else {
                "Beat"
            }
        }
        SnapMode::Frame => {
            if is_ko {
                "프레임"
            } else {
                "Frame"
            }
        }
        SnapMode::Off => {
            if is_ko {
                "끔"
            } else {
                "Off"
            }
        }
    }
}

pub fn beat_kind_label(locale: UiLocale, kind: BeatKind) -> &'static str {
    let is_ko = locale.resolve_locale() == UiLocale::Ko;
    match kind {
        BeatKind::Kick => {
            if is_ko {
                "킥"
            } else {
                "Kick"
            }
        }
        BeatKind::Snare => {
            if is_ko {
                "스네어"
            } else {
                "Snare"
            }
        }
        BeatKind::Drop => {
            if is_ko {
                "드롭"
            } else {
                "Drop"
            }
        }
        BeatKind::Kill => {
            if is_ko {
                "킬"
            } else {
                "Kill"
            }
        }
        BeatKind::Downbeat => {
            if is_ko {
                "다운비트"
            } else {
                "Downbeat"
            }
        }
        BeatKind::RiserPeak => {
            if is_ko {
                "라이저"
            } else {
                "Riser"
            }
        }
        BeatKind::Custom => {
            if is_ko {
                "음악"
            } else {
                "Music"
            }
        }
    }
}

pub fn fmt_delete_all_kind_markers(locale: UiLocale, kind: BeatKind) -> String {
    let label = beat_kind_label(locale, kind);
    if locale.resolve_locale() == UiLocale::Ko {
        format!("{label} 마커 모두 삭제")
    } else {
        format!("Delete All {label} Markers")
    }
}

pub fn fmt_delete_selected_count(locale: UiLocale, count: usize) -> String {
    if locale.resolve_locale() == UiLocale::Ko {
        format!("선택 삭제 ({count})")
    } else {
        format!("Delete Selected ({count})")
    }
}

pub fn transition_kind_label(locale: UiLocale, kind: TransitionKind) -> &'static str {
    let is_ko = locale.resolve_locale() == UiLocale::Ko;
    match kind {
        TransitionKind::CrossDissolve => {
            if is_ko {
                "크로스 디졸브"
            } else {
                "Cross Dissolve"
            }
        }
        TransitionKind::DipToBlack => {
            if is_ko {
                "딥 투 블랙"
            } else {
                "Dip to Black"
            }
        }
        TransitionKind::DipToWhite => {
            if is_ko {
                "딥 투 화이트"
            } else {
                "Dip to White"
            }
        }
        TransitionKind::FlashCut => {
            if is_ko {
                "카메라 플래시"
            } else {
                "Camera Flash"
            }
        }
        TransitionKind::WhipPan => {
            if is_ko {
                "휩 팬"
            } else {
                "Whip Pan"
            }
        }
        TransitionKind::WhipUp => {
            if is_ko {
                "휩 업"
            } else {
                "Whip Up"
            }
        }
        TransitionKind::ZoomIn => {
            if is_ko {
                "줌 인"
            } else {
                "Zoom In"
            }
        }
        TransitionKind::ZoomOut => {
            if is_ko {
                "줌 아웃"
            } else {
                "Zoom Out"
            }
        }
        TransitionKind::SpinCut => {
            if is_ko {
                "스핀 컷"
            } else {
                "Spin Cut"
            }
        }
        TransitionKind::GlitchCut => {
            if is_ko {
                "글리치 컷"
            } else {
                "Glitch Cut"
            }
        }
        TransitionKind::ShutterCut => {
            if is_ko {
                "셔터 컷"
            } else {
                "Shutter Cut"
            }
        }
        TransitionKind::SlideLeft => {
            if is_ko {
                "슬라이드 푸시"
            } else {
                "Slide Push"
            }
        }
        TransitionKind::LinearWipe => {
            if is_ko {
                "리니어 와이프"
            } else {
                "Linear Wipe"
            }
        }
        TransitionKind::SplitOpen => {
            if is_ko {
                "스플릿 커튼"
            } else {
                "Split Curtain"
            }
        }
    }
}

pub fn pick(locale: UiLocale, en: &'static str, ko: &'static str) -> &'static str {
    if locale.resolve_locale() == UiLocale::Ko {
        ko
    } else {
        en
    }
}

pub fn clip_param_label(locale: UiLocale, param: ClipParam) -> &'static str {
    let is_ko = locale.resolve_locale() == UiLocale::Ko;
    match param {
        ClipParam::PositionX | ClipParam::PositionY => {
            if is_ko {
                "위치"
            } else {
                "Position"
            }
        }
        ClipParam::Scale => {
            if is_ko {
                "크기"
            } else {
                "Scale"
            }
        }
        ClipParam::Rotation => {
            if is_ko {
                "회전"
            } else {
                "Rotation"
            }
        }
        ClipParam::Opacity => {
            if is_ko {
                "불투명도"
            } else {
                "Opacity"
            }
        }
        ClipParam::CropLeft => {
            if is_ko {
                "왼쪽 자르기"
            } else {
                "Left"
            }
        }
        ClipParam::CropRight => {
            if is_ko {
                "오른쪽 자르기"
            } else {
                "Right"
            }
        }
        ClipParam::CropTop => {
            if is_ko {
                "위쪽 자르기"
            } else {
                "Top"
            }
        }
        ClipParam::CropBottom => {
            if is_ko {
                "아래쪽 자르기"
            } else {
                "Bottom"
            }
        }
        ClipParam::VolumeDb => {
            if is_ko {
                "음량"
            } else {
                "Volume"
            }
        }
        ClipParam::FadeIn => {
            if is_ko {
                "페이드 인"
            } else {
                "Fade In"
            }
        }
        ClipParam::FadeOut => {
            if is_ko {
                "페이드 아웃"
            } else {
                "Fade Out"
            }
        }
        ClipParam::SceneCut => {
            if is_ko {
                "장면 전환"
            } else {
                "Scene Cut"
            }
        }
        ClipParam::ShutterAngle => t(locale, StrKey::ShutterAngle),
        ClipParam::BlurAmount => t(locale, StrKey::BlurAmount),
        ClipParam::BlurSamples => t(locale, StrKey::BlurSamples),
        ClipParam::BlurSensitivity => t(locale, StrKey::BlurSensitivity),
        ClipParam::CameraShake => {
            if is_ko {
                "카메라 셰이크"
            } else {
                "Camera Shake"
            }
        }
        ClipParam::PunchZoom => {
            if is_ko {
                "펀치 줌"
            } else {
                "Punch Zoom"
            }
        }
        ClipParam::Glow => {
            if is_ko {
                "리니어 글로우"
            } else {
                "Linear Glow"
            }
        }
        ClipParam::RgbSplit => {
            if is_ko {
                "RGB 분리"
            } else {
                "RGB Split"
            }
        }
        ClipParam::ShutterFlicker => {
            if is_ko {
                "셔터 깜빡임"
            } else {
                "Shutter Flicker"
            }
        }
    }
}
