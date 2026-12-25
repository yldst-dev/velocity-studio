use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Bounds, Context, CursorStyle, Entity, FocusHandle, Pixels, Subscription, Task,
    Window,
};
use vel_audio::TapTempo;
use vel_engine::edit_ops::{bgm_track, primary_video_track, sfx_track};
use vel_engine::{EngineEvent, EngineHandle};
use vel_schema::{
    AppPreferences, AudioOutputDeviceInfo, BeatKind, Clip, CopilotProposal, EntityId, ExportCodec,
    ExportPreflightDto, ExportProgressEvent, ExportQualityPreset, GameProfile, IngestProgressEvent,
    OutputAspect, PlaybackState, ProjectSchema, Rational, TimeRangeUs, TimeUs, Track, TrackKind,
    UiLocale, YoutubeTrackInfoDto,
};

use crate::gestures::{DropHint, Gesture, PointerUpdate};
use crate::media::MediaCache;
use crate::time_view::SharedTimeViewport;
use crate::widgets::{MeterBallistics, OpenMenu};

pub const BGM_CLIP_ID: &str = "bgm";
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const TOAST_LIFETIME: Duration = Duration::from_secs(5);
const ERROR_TOAST_LIFETIME: Duration = Duration::from_secs(9);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceTab {
    Edit,
    Velocity,
    BeatSync,
    Export,
}

impl WorkspaceTab {
    pub const ALL: [Self; 4] = [Self::Edit, Self::Velocity, Self::BeatSync, Self::Export];

    pub fn key(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Velocity => "velocity",
            Self::BeatSync => "beat",
            Self::Export => "export",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PanelId {
    Browser,
    Monitor,
    Inspector,
    Graph,
    Timeline,
}

impl PanelId {
    pub fn key(self) -> &'static str {
        match self {
            Self::Browser => "panel-browser",
            Self::Monitor => "panel-monitor",
            Self::Inspector => "panel-inspector",
            Self::Graph => "panel-graph",
            Self::Timeline => "panel-timeline",
        }
    }

    pub fn is_essential(self) -> bool {
        matches!(self, Self::Monitor | Self::Timeline)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaViewSize {
    Compact,
    #[default]
    Medium,
    Large,
    Grid,
}

impl MediaViewSize {
    pub const ALL: [Self; 4] = [Self::Compact, Self::Medium, Self::Large, Self::Grid];

    pub fn key(self) -> &'static str {
        match self {
            Self::Compact => "media-size-compact",
            Self::Medium => "media-size-medium",
            Self::Large => "media-size-large",
            Self::Grid => "media-size-grid",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Compact => "S",
            Self::Medium => "M",
            Self::Large => "L",
            Self::Grid => "G",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserTab {
    Project,
    Transitions,
    VelocityPresets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    TrackSelectForward,
    TrackSelectBackward,
    Razor,
    Ripple,
    Slip,
    Hand,
    Zoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapMode {
    Beat,
    Frame,
    Off,
}

impl SnapMode {
    pub const ALL: [Self; 3] = [Self::Beat, Self::Frame, Self::Off];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modal {
    NewProject,
    ProjectSettings,
    Preferences,
    YoutubeBgm,
    Director,
    AddTrack,
    ClearMarkers,
}

#[derive(Debug, Clone, Default)]
pub struct ClearMarkersForm {
    pub beat_kinds: std::collections::HashSet<vel_schema::BeatKind>,
    pub clip_ids: BTreeSet<EntityId>,
}

pub struct AddTrackForm {
    pub kind: TrackKind,
    pub number: Entity<InputState>,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub title: String,
    pub detail: String,
    pub is_error: bool,
    pub created_at: Instant,
}

impl Toast {
    fn is_expired(&self) -> bool {
        self.created_at.elapsed()
            > if self.is_error {
                ERROR_TOAST_LIFETIME
            } else {
                TOAST_LIFETIME
            }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExportRun {
    pub is_active: bool,
    pub encoder: String,
    pub rendered_frames: u64,
    pub total_frames: u64,
    pub fps: f32,
    pub eta_seconds: u32,
    pub output: Option<PathBuf>,
    pub error: Option<String>,
}

pub struct ExportForm {
    pub preset: usize,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub codec: ExportCodec,
    pub quality: ExportQualityPreset,
    pub use_rife: bool,
    pub samples: u32,
    pub include_audio: bool,
    pub fill_frame: bool,
    pub uses_range: bool,
    pub directory: PathBuf,
    pub name: Entity<InputState>,
}

pub struct SequenceForm {
    pub name: Entity<InputState>,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub bpm: f32,
}

#[derive(Debug, Clone)]
pub struct IngestHudState {
    pub total: u32,
    pub completed: u32,
    pub current_name: String,
}

#[derive(Default)]
pub struct Areas {
    pub timeline: Cell<Bounds<Pixels>>,
    pub graph: Cell<Bounds<Pixels>>,
    pub stage: Cell<Bounds<Pixels>>,
}

pub struct StudioWorkspace {
    pub engine: EngineHandle,
    pub focus_handle: FocusHandle,
    pub workspace: WorkspaceTab,
    pub focused_panel: PanelId,
    pub browser_tab: BrowserTab,
    pub layout: BTreeMap<String, f32>,
    pub hidden_panels: BTreeSet<PanelId>,
    pub toggled_sections: BTreeSet<&'static str>,
    pub menu: Option<OpenMenu>,
    pub modal: Option<Modal>,
    pub areas: Rc<Areas>,
    pub view: SharedTimeViewport,
    pub scroll_y: f32,
    pub has_fitted: bool,
    pub gesture: Option<Gesture>,
    pub pointer: Option<PointerUpdate>,
    pub drop_hint: Option<DropHint>,
    pub tool: Tool,
    pub snap: SnapMode,
    pub snap_when_on: SnapMode,
    pub pointer_snap: bool,
    pub snap_line_us: Option<TimeUs>,
    pub hover_us: Option<TimeUs>,
    pub hover_volume_clip: Option<EntityId>,
    pub hover_skim_clip: Option<EntityId>,
    pub follows_links: bool,
    pub is_skimming: bool,
    pub selected_clips: Vec<EntityId>,
    pub selected_keyframes: BTreeSet<usize>,
    pub selected_markers: BTreeSet<EntityId>,
    pub selected_clip_marker: Option<(EntityId, EntityId)>,
    pub selected_asset: Option<EntityId>,
    pub selected_assets: Vec<EntityId>,
    pub target_video_track: Option<EntityId>,
    pub target_audio_track: Option<EntityId>,
    pub selected_track: Option<EntityId>,
    pub selected_tracks: Vec<EntityId>,
    pub track_heights: BTreeMap<EntityId, f32>,
    pub clipboard: Vec<(EntityId, Clip)>,
    pub media: MediaCache,
    pub media_view_size: MediaViewSize,
    pub media_filter: Option<GameProfile>,
    pub search: Entity<InputState>,
    pub renaming_asset: Option<EntityId>,
    pub rename_input: Entity<InputState>,
    pub pinned_source_asset: Option<EntityId>,
    pub in_us: Option<TimeUs>,
    pub out_us: Option<TimeUs>,
    pub is_looping: bool,
    pub play_rate: f32,
    pub monitor_zoom: Option<f32>,
    pub monitor_pan: [f32; 2],
    pub shows_hud_zones: bool,
    pub is_pin_locked: bool,
    pub twixtor_depth: f32,
    pub whip_snap: f32,
    pub footage_mix: f32,
    pub impact_intensity: f32,
    pub auto_trim_bgm: bool,
    pub sfx_punch_enabled: bool,
    pub hidden_beats: BTreeSet<&'static str>,
    pub tap_tempo: TapTempo,
    pub launched_at: Instant,
    pub meter: MeterBallistics,
    pub export: ExportForm,
    pub export_run: ExportRun,
    pub export_check: Option<ExportPreflightDto>,
    pub export_check_key: u64,
    pub export_check_pending: bool,
    pub export_path_exists: bool,
    pub sequence_form: SequenceForm,
    pub add_track_form: AddTrackForm,
    pub clear_markers_form: ClearMarkersForm,
    pub youtube_url: Entity<InputState>,
    pub youtube_info: Option<YoutubeTrackInfoDto>,
    pub youtube_status: Option<(bool, f32, String)>,
    pub youtube_range: [f32; 2],
    pub ollama_url: Entity<InputState>,
    pub ollama_model: Entity<InputState>,
    pub director_input: Entity<InputState>,
    pub director_proposal: Option<CopilotProposal>,
    pub preferences: AppPreferences,
    pub audio_devices: Vec<AudioOutputDeviceInfo>,
    pub proxy_progress: HashMap<EntityId, f32>,
    pub ingest_progress: Option<IngestHudState>,
    pub pending_imports: Vec<(Vec<PathBuf>, crate::commands::ImportTarget)>,
    pub busy: Option<String>,
    pub toasts: Vec<Toast>,
    pub is_title_bar_held: bool,
    pub cursor: CursorStyle,
    is_frame_armed: bool,
    pub(crate) document_epoch: u64,
    seen_project: (u64, String),
    _poll: Task<()>,
    _subscriptions: Vec<Subscription>,
}

fn text_input(
    text: &str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) -> Entity<InputState> {
    let text = text.to_string();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(text)
    })
}

impl StudioWorkspace {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let project = engine.project();
        let mut preferences = engine.load_preferences();
        if preferences.locale == UiLocale::System && project.ui_locale != UiLocale::System {
            preferences.locale = project.ui_locale;
        }
        let loc = preferences.locale.resolve_locale();
        let director = engine.get_director_backend_config();
        let search = text_input(
            "",
            crate::i18n::pick(loc, "Search media...", "미디어 검색..."),
            window,
            cx,
        );
        let rename_input = text_input(
            "",
            crate::i18n::pick(loc, "Media name", "미디어 이름"),
            window,
            cx,
        );
        let director_input = text_input(
            "",
            crate::i18n::pick(
                loc,
                "e.g. Freeze-Whip with 300deg motion blur on all clips",
                "예: 전 클립 Freeze-Whip에 300도 모션 블러",
            ),
            window,
            cx,
        );
        let export_name = text_input(
            &file_stem(&project.meta.name),
            crate::i18n::pick(loc, "File name", "파일 이름"),
            window,
            cx,
        );
        let sequence_name = text_input(
            &project.meta.name,
            crate::i18n::pick(loc, "Project name", "프로젝트 이름"),
            window,
            cx,
        );
        let next_video = project
            .next_available_track_number(TrackKind::Video)
            .to_string();
        let add_track_number = text_input(&next_video, "3", window, cx);
        let youtube_url = text_input("", "https://www.youtube.com/watch?v=...", window, cx);
        let ollama_url = text_input(&director.ollama_url, "http://127.0.0.1:11434", window, cx);
        let ollama_model = text_input(&director.ollama_model, "qwen2.5:7b", window, cx);
        let subscriptions = vec![
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &rename_input,
                window,
                |ws, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        ws.commit_rename_asset(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe(&export_name, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe_in(
                &youtube_url,
                window,
                |ws, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        ws.submit_browser_youtube(window, cx);
                    }
                    cx.notify();
                },
            ),
            cx.subscribe(&ollama_url, |ws, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    ws.save_director_backend(cx);
                }
            }),
            cx.subscribe(&ollama_model, |ws, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    ws.save_director_backend(cx);
                }
            }),
            cx.subscribe_in(
                &sequence_name,
                window,
                |ws, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        match ws.modal {
                            Some(Modal::NewProject) => ws.create_project(window, cx),
                            Some(Modal::ProjectSettings) => ws.save_project_settings(window, cx),
                            _ => {}
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &add_track_number,
                window,
                |ws, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if ws.modal == Some(Modal::AddTrack) => {
                        ws.submit_add_track_modal(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &director_input,
                window,
                |ws, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let prompt = input.read(cx).value().to_string();
                        ws.preview_director(&prompt, cx);
                    }
                    InputEvent::PressEnter { .. } => ws.commit_director(window, cx),
                    _ => {}
                },
            ),
        ];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let is_alive = this.update(cx, |ws, cx| {
                    if ws.poll_engine(cx) {
                        cx.notify();
                    }
                });
                if is_alive.is_err() {
                    break;
                }
            }
        });
        let saved_spec = project.auto_twixtor_spec.clone();
        let mut ws = Self {
            focus_handle,
            workspace: WorkspaceTab::Edit,
            focused_panel: PanelId::Timeline,
            browser_tab: BrowserTab::Project,
            layout: engine.load_layout(),
            hidden_panels: BTreeSet::new(),
            toggled_sections: BTreeSet::new(),
            menu: None,
            modal: None,
            areas: Rc::default(),
            view: SharedTimeViewport::default(),
            scroll_y: 0.0,
            has_fitted: false,
            gesture: None,
            pointer: None,
            drop_hint: None,
            tool: Tool::Select,
            snap: SnapMode::Beat,
            snap_when_on: SnapMode::Beat,
            pointer_snap: true,
            snap_line_us: None,
            hover_us: None,
            hover_volume_clip: None,
            hover_skim_clip: None,
            follows_links: true,
            is_skimming: true,
            selected_clips: Vec::new(),
            selected_keyframes: BTreeSet::new(),
            selected_markers: BTreeSet::new(),
            selected_clip_marker: None,
            selected_asset: None,
            selected_assets: Vec::new(),
            target_video_track: None,
            target_audio_track: None,
            selected_track: None,
            selected_tracks: Vec::new(),
            track_heights: BTreeMap::new(),
            clipboard: Vec::new(),
            media: MediaCache::default(),
            media_view_size: MediaViewSize::default(),
            media_filter: None,
            search,
            renaming_asset: None,
            rename_input,
            pinned_source_asset: None,
            in_us: None,
            out_us: None,
            is_looping: false,
            play_rate: 1.0,
            monitor_zoom: None,
            monitor_pan: [0.0; 2],
            shows_hud_zones: false,
            is_pin_locked: false,
            twixtor_depth: saved_spec
                .as_ref()
                .map_or(0.65, |s| sanitize_unit(s.twixtor_depth, 0.65)),
            whip_snap: saved_spec
                .as_ref()
                .map_or(0.65, |s| sanitize_unit(s.whip_snap, 0.65)),
            footage_mix: saved_spec
                .as_ref()
                .map_or(0.55, |s| sanitize_unit(s.footage_mix, 0.55)),
            impact_intensity: saved_spec
                .as_ref()
                .map_or(0.60, |s| sanitize_unit(s.impact_intensity, 0.60)),
            auto_trim_bgm: saved_spec.as_ref().is_none_or(|s| s.auto_trim_bgm),
            sfx_punch_enabled: project.audio_sync.sfx_punch_gain > 0.01
                && saved_spec.as_ref().is_some_and(|s| s.sfx_punch_gain > 0.01),
            hidden_beats: BTreeSet::new(),
            tap_tempo: TapTempo::default(),
            launched_at: Instant::now(),
            meter: MeterBallistics::default(),
            export: ExportForm {
                preset: 0,
                width: project.meta.width,
                height: project.meta.height,
                fps: project.meta.fps,
                codec: ExportCodec::H264,
                quality: ExportQualityPreset::High,
                use_rife: true,
                samples: 32,
                include_audio: true,
                fill_frame: project.meta.output_aspect == OutputAspect::Vertical9x16,
                uses_range: false,
                directory: engine.default_output_dir(),
                name: export_name,
            },
            export_run: ExportRun::default(),
            export_check: None,
            export_check_key: 0,
            export_check_pending: false,
            export_path_exists: false,
            sequence_form: SequenceForm {
                name: sequence_name,
                width: project.meta.width,
                height: project.meta.height,
                fps: project.meta.fps,
                bpm: project.audio_sync.bpm,
            },
            add_track_form: AddTrackForm {
                kind: TrackKind::Video,
                number: add_track_number,
            },
            clear_markers_form: ClearMarkersForm::default(),
            youtube_url,
            youtube_info: None,
            youtube_status: None,
            youtube_range: [0.0; 2],
            ollama_url,
            ollama_model,
            director_input,
            director_proposal: None,
            preferences,
            audio_devices: engine.list_audio_output_devices(),
            proxy_progress: HashMap::new(),
            ingest_progress: None,
            pending_imports: Vec::new(),
            busy: None,
            toasts: Vec::new(),
            is_title_bar_held: false,
            cursor: CursorStyle::Arrow,
            is_frame_armed: false,
            document_epoch: 0,
            seen_project: (u64::MAX, String::new()),
            _poll: poll,
            _subscriptions: subscriptions,
            engine,
        };
        ws.poll_engine(cx);
        ws
    }

    pub fn toast(&mut self, title: impl Into<String>, detail: impl Into<String>, is_error: bool) {
        self.toasts.push(Toast {
            title: title.into(),
            detail: detail.into(),
            is_error,
            created_at: Instant::now(),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn report<T>(&mut self, action: &str, result: Result<T, String>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(err) => {
                let (title, detail) = localize_report_error(self.locale(), action, &err);
                self.toast(title, detail, true);
                None
            }
        }
    }

    pub fn is_section_open(&self, id: &'static str, opens_by_default: bool) -> bool {
        opens_by_default != self.toggled_sections.contains(id)
    }

    pub fn locale(&self) -> UiLocale {
        self.preferences.locale.resolve_locale()
    }

    pub fn output_aspect(&self) -> OutputAspect {
        self.engine.project().meta.output_aspect
    }

    pub fn toggle_section(&mut self, id: &'static str) {
        if !self.toggled_sections.remove(id) {
            self.toggled_sections.insert(id);
        }
    }

    pub fn is_advanced_graph_open(&self) -> bool {
        !self.toggled_sections.contains("advanced-graph")
    }

    pub fn playhead_us(&self) -> TimeUs {
        self.engine
            .current_skim_us()
            .unwrap_or_else(|| self.engine.program_time_us())
    }

    pub fn monitor_us(&self) -> TimeUs {
        self.engine
            .current_skim_us()
            .unwrap_or_else(|| self.engine.current_time_us())
    }

    pub fn is_playing(&self) -> bool {
        self.engine.current_playback_state() == PlaybackState::Playing
    }

    pub fn is_source_open(&self) -> bool {
        self.engine.source_asset().is_some()
    }

    pub fn hide_panel(&mut self, panel: PanelId) {
        if !panel.is_essential() {
            self.hidden_panels.insert(panel);
        }
    }

    pub fn toggle_panel(&mut self, panel: PanelId) {
        if panel.is_essential() {
            self.hidden_panels.remove(&panel);
            return;
        }
        if !self.hidden_panels.remove(&panel) {
            self.hidden_panels.insert(panel);
        }
    }

    pub fn restore_all_panels(&mut self) {
        self.hidden_panels.clear();
    }

    pub fn selected_clip(&self) -> Option<Clip> {
        let project = self.engine.project();
        self.selected_clips
            .iter()
            .rev()
            .find_map(|id| project.find_clip(id))
            .cloned()
    }

    pub fn selected_video_clip(&self) -> Option<Clip> {
        let project = self.engine.project();
        self.selected_clips
            .iter()
            .rev()
            .find_map(|id| {
                project
                    .tracks
                    .iter()
                    .filter(|track| track.kind != TrackKind::Audio)
                    .flat_map(|track| &track.clips)
                    .find(|clip| clip.id == *id)
            })
            .cloned()
    }

    pub fn is_clip_selected(&self, clip_id: &str) -> bool {
        self.selected_clips.iter().any(|id| id == clip_id)
    }

    pub fn is_bgm_selected(&self) -> bool {
        self.is_clip_selected(BGM_CLIP_ID)
    }

    pub fn is_asset_selected(&self, asset_id: &str) -> bool {
        self.selected_assets.iter().any(|id| id == asset_id)
            || self.selected_asset.as_deref() == Some(asset_id)
    }

    pub fn select_single_asset(&mut self, asset_id: EntityId) {
        self.selected_asset = Some(asset_id.clone());
        self.selected_assets = vec![asset_id];
    }

    pub fn toggle_asset_selection(&mut self, asset_id: EntityId) {
        if let Some(pos) = self.selected_assets.iter().position(|id| *id == asset_id) {
            self.selected_assets.remove(pos);
            self.selected_asset = self.selected_assets.last().cloned();
        } else {
            self.selected_assets.push(asset_id.clone());
            self.selected_asset = Some(asset_id);
        }
    }

    pub fn select_asset_range(&mut self, ordered_ids: &[EntityId], target_id: &EntityId) {
        let Some(end) = ordered_ids.iter().position(|id| id == target_id) else {
            self.select_single_asset(target_id.clone());
            return;
        };
        let anchor = self
            .selected_asset
            .as_ref()
            .and_then(|id| ordered_ids.iter().position(|other| other == id))
            .unwrap_or(end);
        let (lo, hi) = if anchor <= end {
            (anchor, end)
        } else {
            (end, anchor)
        };
        self.selected_assets = ordered_ids[lo..=hi].to_vec();
        self.selected_asset = Some(target_id.clone());
    }

    pub fn effective_target_video_track(&self, project: &ProjectSchema) -> Option<EntityId> {
        self.target_video_track
            .as_ref()
            .filter(|id| {
                project
                    .tracks
                    .iter()
                    .any(|t| t.id == **id && t.kind == TrackKind::Video)
            })
            .cloned()
            .or_else(|| primary_video_track(project).map(|t| t.id.clone()))
    }

    pub fn effective_target_audio_track(&self, project: &ProjectSchema) -> Option<EntityId> {
        self.target_audio_track
            .as_ref()
            .filter(|id| {
                project
                    .tracks
                    .iter()
                    .any(|t| t.id == **id && t.kind == TrackKind::Audio)
            })
            .cloned()
            .or_else(|| sfx_track(project).map(|t| t.id.clone()))
    }

    pub fn is_track_selected(&self, track_id: &str) -> bool {
        self.selected_tracks.iter().any(|id| id == track_id)
            || self.selected_track.as_deref() == Some(track_id)
    }

    pub fn select_track(&mut self, track_id: &EntityId, kind: TrackKind) {
        self.selected_track = Some(track_id.clone());
        self.selected_tracks = vec![track_id.clone()];
        match kind {
            TrackKind::Video => self.target_video_track = Some(track_id.clone()),
            TrackKind::Audio => self.target_audio_track = Some(track_id.clone()),
            TrackKind::FxAdjustment => {}
        }
    }

    pub fn toggle_track_selection(&mut self, track_id: &EntityId, kind: TrackKind) {
        if let Some(pos) = self.selected_tracks.iter().position(|id| id == track_id) {
            self.selected_tracks.remove(pos);
            self.selected_track = self.selected_tracks.last().cloned();
        } else {
            self.selected_tracks.push(track_id.clone());
            self.selected_track = Some(track_id.clone());
            match kind {
                TrackKind::Video => self.target_video_track = Some(track_id.clone()),
                TrackKind::Audio => self.target_audio_track = Some(track_id.clone()),
                TrackKind::FxAdjustment => {}
            }
        }
    }

    pub fn select_track_range(
        &mut self,
        ordered_ids: &[EntityId],
        target_id: &EntityId,
        kind: TrackKind,
    ) {
        let Some(end) = ordered_ids.iter().position(|id| id == target_id) else {
            self.select_track(target_id, kind);
            return;
        };
        let anchor = self
            .selected_track
            .as_ref()
            .and_then(|id| ordered_ids.iter().position(|other| other == id))
            .unwrap_or(end);
        let (lo, hi) = if anchor <= end {
            (anchor, end)
        } else {
            (end, anchor)
        };
        self.selected_tracks = ordered_ids[lo..=hi].to_vec();
        self.selected_track = Some(target_id.clone());
        match kind {
            TrackKind::Video => self.target_video_track = Some(target_id.clone()),
            TrackKind::Audio => self.target_audio_track = Some(target_id.clone()),
            TrackKind::FxAdjustment => {}
        }
    }

    pub fn set_track_height(&mut self, track_id: EntityId, height: f32) {
        if height.is_finite() {
            self.track_heights
                .insert(track_id, height.clamp(22.0, 180.0));
        }
    }

    pub fn reset_track_height(&mut self, track_id: &EntityId) {
        self.track_heights.remove(track_id);
    }

    pub fn reset_all_track_heights(&mut self) {
        self.track_heights.clear();
    }

    pub fn lane_rows(&self) -> Vec<LaneRow> {
        lane_rows_with_heights(&self.engine.project(), self.workspace, &self.track_heights)
    }

    pub fn select_clips(&mut self, clip_ids: Vec<EntityId>) {
        self.selected_clip_marker = None;
        if self.selected_clips != clip_ids {
            self.selected_clips = clip_ids;
            self.selected_keyframes.clear();
        }
    }

    pub fn select_clip_under_playhead(&mut self) {
        let project = self.engine.project();
        let time_us = self.playhead_us();
        let video = || {
            project
                .tracks
                .iter()
                .filter(|track| track.kind == TrackKind::Video)
                .flat_map(|track| &track.clips)
        };
        let clip = video()
            .find(|clip| clip.timeline_start_us <= time_us && time_us < clip.end_us())
            .or_else(|| {
                video().min_by_key(|clip| {
                    clip.timeline_start_us
                        .abs_diff(time_us)
                        .min(clip.end_us().abs_diff(time_us))
                })
            });
        if let Some(clip) = clip {
            self.select_clips(vec![clip.id.clone()]);
        }
    }

    pub fn shows_beat(&self, kind: BeatKind) -> bool {
        match kind {
            BeatKind::Downbeat | BeatKind::RiserPeak => false,
            kind => !self.hidden_beats.contains(crate::format::beat_label(kind)),
        }
    }

    pub fn shows_flag(&self, kind: BeatKind) -> bool {
        self.shows_beat(kind)
            && (self.workspace == WorkspaceTab::BeatSync
                || matches!(kind, BeatKind::Drop | BeatKind::Kill | BeatKind::Custom))
    }

    pub fn marked_range(&self) -> Option<TimeRangeUs> {
        let end_us = self.engine.monitored_project().playback_end_us();
        if self.in_us.is_none() && self.out_us.is_none() {
            return None;
        }
        let start_us = self.in_us.unwrap_or(0);
        let end_us = self.out_us.unwrap_or(end_us);
        (end_us > start_us).then(|| TimeRangeUs::new(start_us, end_us))
    }

    pub fn sync_loop_range(&self) {
        let range = self.is_looping.then(|| {
            self.marked_range().unwrap_or_else(|| {
                TimeRangeUs::new(0, self.engine.monitored_project().playback_end_us())
            })
        });
        self.engine
            .set_loop_range(range.filter(|range| range.duration_us() > 0));
    }

    fn prune_selection(&mut self, project: &ProjectSchema) {
        self.selected_clips.retain(|id| {
            project.find_clip(id).is_some()
                || (id == BGM_CLIP_ID
                    && project.audio_sync.bgm_asset_id.is_some()
                    && !project.audio_sync.uses_track_clips)
        });
        self.selected_markers.retain(|id| {
            project
                .audio_sync
                .markers
                .iter()
                .any(|marker| marker.id == *id)
        });
        self.selected_clip_marker.take_if(|(clip_id, marker_id)| {
            project
                .find_clip(clip_id)
                .is_none_or(|clip| !clip.markers.iter().any(|m| m.id == *marker_id))
        });
        self.selected_asset
            .take_if(|id| !project.assets.contains_key(id));
        self.selected_assets
            .retain(|id| project.assets.contains_key(id));
        if self.selected_assets.is_empty()
            && let Some(id) = self.selected_asset.clone()
        {
            self.selected_assets.push(id);
        }
        self.renaming_asset
            .take_if(|id| !project.assets.contains_key(id));
        if let Some(pinned) = &self.pinned_source_asset
            && !project.assets.contains_key(pinned)
        {
            self.pinned_source_asset = None;
            self.engine.close_source_monitor();
        }
        self.target_video_track.take_if(|id| {
            !project
                .tracks
                .iter()
                .any(|t| t.id == *id && t.kind == TrackKind::Video)
        });
        self.target_audio_track.take_if(|id| {
            !project
                .tracks
                .iter()
                .any(|t| t.id == *id && t.kind == TrackKind::Audio)
        });
        self.selected_track
            .take_if(|id| !project.tracks.iter().any(|t| t.id == *id));
        self.selected_tracks
            .retain(|id| project.tracks.iter().any(|t| t.id == *id));
        if self.selected_tracks.is_empty()
            && let Some(id) = self.selected_track.clone()
        {
            self.selected_tracks.push(id);
        }
        self.track_heights
            .retain(|id, _| project.tracks.iter().any(|t| t.id == *id));
        self.proxy_progress
            .retain(|id, _| project.assets.contains_key(id));
        let keyframe_count = self
            .selected_video_clip()
            .map_or(0, |clip| clip.velocity.keyframes.len());
        self.selected_keyframes
            .retain(|index| *index < keyframe_count);
    }

    pub(crate) fn is_same_document(&self, expected_project_id: &str, expected_epoch: u64) -> bool {
        self.document_epoch == expected_epoch
            && self.engine.project().meta.id == expected_project_id
    }

    pub(crate) fn forget_document(&mut self, cx: &mut Context<Self>) {
        self.document_epoch = self.document_epoch.saturating_add(1);
        self.media.clear(cx);
        self.selected_clips.clear();
        self.selected_keyframes.clear();
        self.selected_markers.clear();
        self.selected_clip_marker = None;
        self.selected_asset = None;
        self.selected_assets.clear();
        self.renaming_asset = None;
        self.pinned_source_asset = None;
        self.engine.close_source_monitor();
        self.target_video_track = None;
        self.target_audio_track = None;
        self.selected_track = None;
        self.selected_tracks.clear();
        self.track_heights.clear();
        self.clipboard.clear();
        self.proxy_progress.clear();
        self.ingest_progress = None;
        self.pending_imports.clear();
        self.busy = None;
        self.director_proposal = None;
        self.youtube_info = None;
        self.youtube_status = None;
        self.youtube_range = [0.0; 2];
        self.hover_us = None;
        self.hover_volume_clip = None;
        self.hover_skim_clip = None;
        self.in_us = None;
        self.out_us = None;
        self.is_looping = false;
        self.has_fitted = false;
        self.scroll_y = 0.0;
        self.export_check = None;
        self.export_check_key = 0;
        self.export_check_pending = false;
        self.export_path_exists = false;
        if !self.export_run.is_active {
            self.export_run = ExportRun::default();
        }
    }

    pub(crate) fn sync_from_project(&mut self, project: &ProjectSchema) {
        let spec = project.auto_twixtor_spec.as_ref();
        self.twixtor_depth = spec.map_or(0.65, |s| sanitize_unit(s.twixtor_depth, 0.65));
        self.whip_snap = spec.map_or(0.65, |s| sanitize_unit(s.whip_snap, 0.65));
        self.footage_mix = spec.map_or(0.55, |s| sanitize_unit(s.footage_mix, 0.55));
        self.impact_intensity = spec.map_or(0.60, |s| sanitize_unit(s.impact_intensity, 0.60));
        self.auto_trim_bgm = spec.is_none_or(|s| s.auto_trim_bgm);
        self.sfx_punch_enabled = project.audio_sync.sfx_punch_gain > 0.01
            && spec.is_some_and(|s| s.sfx_punch_gain > 0.01);
        self.export.width = project.meta.width;
        self.export.height = project.meta.height;
        self.export.fps = project.meta.fps;
        self.export.fill_frame = project.meta.output_aspect == OutputAspect::Vertical9x16;
        self.export.directory = self.engine.default_output_dir();
    }

    pub fn poll_engine(&mut self, cx: &mut Context<Self>) -> bool {
        let mut has_news = self.media.receive_thumbnails(&self.engine, cx);
        for event in self.engine.drain_events() {
            has_news = true;
            self.handle_event(event, cx);
        }
        let project = self.engine.project();
        if self.seen_project.1 != project.meta.id {
            if self.seen_project.0 != u64::MAX {
                self.forget_document(cx);
                self.sync_from_project(&project);
            }
            self.seen_project = (project.last_seq, project.meta.id.clone());
            self.sync_loop_range();
            has_news = true;
        } else if self.seen_project.0 != project.last_seq {
            self.seen_project.0 = project.last_seq;
            self.prune_selection(&project);
            self.media.retain_assets(&project.assets, cx);
            self.sync_loop_range();
            has_news = true;
        }
        let toast_count = self.toasts.len();
        self.toasts.retain(|toast| !toast.is_expired());
        has_news || toast_count != self.toasts.len()
    }

    fn handle_event(&mut self, event: EngineEvent, cx: &mut Context<Self>) {
        match event {
            EngineEvent::ProjectChanged => {}
            EngineEvent::IngestProgress(progress) => match progress {
                IngestProgressEvent::Started { total_files } => {
                    self.ingest_progress = Some(IngestHudState {
                        total: total_files,
                        completed: 0,
                        current_name: String::new(),
                    });
                }
                IngestProgressEvent::FileProgress {
                    path,
                    completed_files,
                    total_files,
                    ..
                } => {
                    self.ingest_progress = Some(IngestHudState {
                        total: total_files,
                        completed: completed_files,
                        current_name: path,
                    });
                }
                IngestProgressEvent::Completed { .. } => {
                    self.ingest_progress = None;
                }
                IngestProgressEvent::AssetReady { .. } | IngestProgressEvent::Diagnostic { .. } => {
                }
            },
            EngineEvent::Toast {
                title,
                detail,
                is_error,
            } => {
                let (title, detail) = if self.locale().resolve_locale() == vel_schema::UiLocale::Ko
                {
                    if let Some(name) = title.strip_prefix("Recovered ")
                        && let Some(seq) = detail
                            .strip_prefix("WAL sequence ")
                            .and_then(|s| s.strip_suffix(" restored automatically"))
                    {
                        (
                            format!("복구됨: {name}"),
                            format!("WAL 시퀀스 {seq} 자동 복구 완료"),
                        )
                    } else if title == "Demo Montage Ready" {
                        (
                            "데모 몽타주 준비 완료".to_string(),
                            "120 FPS 샘플, 142 BPM 비트 구조, 비트 고정 베지어 로드 완료"
                                .to_string(),
                        )
                    } else if title == "AI Director Applied" {
                        ("AI 디렉터 적용됨".to_string(), detail)
                    } else if title == "YouTube BGM Ready" {
                        let ko_detail = detail
                            .strip_suffix(" analyzed with Beat & 250Hz SVF")
                            .map(|name| format!("{name} 비트·주파수 분석 완료"))
                            .unwrap_or(detail);
                        ("YouTube BGM 준비 완료".to_string(), ko_detail)
                    } else if title == "YouTube Import Failed" {
                        ("YouTube 가져오기 실패".to_string(), detail)
                    } else {
                        (title, detail)
                    }
                } else {
                    (title, detail)
                };
                self.toast(title, detail, is_error);
            }
            EngineEvent::Diagnostic(diagnostic) => {
                self.toast(diagnostic.code, diagnostic.message, true);
            }
            EngineEvent::AudioDeviceChanged(change) => {
                self.audio_devices = self.engine.list_audio_output_devices();
                if self.preferences.audio_notify_on_device_change || !change.hardware_active {
                    self.toast(
                        crate::i18n::pick(
                            self.locale(),
                            "Audio output changed",
                            "오디오 출력 장치 변경됨",
                        ),
                        format!("{} ({} Hz)", change.device_name, change.sample_rate),
                        !change.hardware_active,
                    );
                }
            }
            EngineEvent::ProxyProgress {
                asset_id,
                percent,
                is_finished,
            } => {
                if is_finished {
                    self.proxy_progress.remove(&asset_id);
                    self.media.forget_asset(&asset_id, cx);
                } else if self.engine.project().assets.contains_key(&asset_id) {
                    let safe_pct = if percent.is_finite() {
                        percent.clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    self.proxy_progress.insert(asset_id, safe_pct);
                }
            }
            EngineEvent::YoutubeStatus {
                active,
                percent,
                detail,
            } => {
                let safe_pct = if percent.is_finite() {
                    percent.clamp(0.0, 100.0)
                } else {
                    0.0
                };
                if !active && safe_pct >= 100.0 {
                    self.youtube_status = None;
                    self.youtube_info = None;
                    if self.modal == Some(Modal::YoutubeBgm) {
                        self.modal = None;
                    }
                } else {
                    self.youtube_status = Some((active, safe_pct, detail));
                }
            }
            EngineEvent::HighlightsScanned { count, .. } => {
                self.busy = None;
                let loc = self.locale();
                let detail = if loc == UiLocale::Ko {
                    format!("하이라이트 {count}개 태그 완료")
                } else {
                    format!("{count} moments tagged")
                };
                self.toast(
                    crate::i18n::pick(loc, "Kill scan finished", "킬 스캔 완료"),
                    detail,
                    false,
                );
            }
            EngineEvent::RoughCutAssembled {
                clip_count,
                variant_slots,
            } => {
                self.busy = None;
                self.has_fitted = false;
                let loc = self.locale();
                let detail = if loc == UiLocale::Ko {
                    format!("클립 {clip_count}개, 대체 테이크 슬롯 {variant_slots}개")
                } else {
                    format!("{clip_count} clips, {variant_slots} with alternates")
                };
                self.toast(
                    crate::i18n::pick(loc, "Rough cut ready", "러프 컷 준비 완료"),
                    detail,
                    false,
                );
            }
            EngineEvent::ExportProgress(progress) => self.handle_export_progress(progress, cx),
        }
    }

    fn handle_export_progress(&mut self, progress: ExportProgressEvent, cx: &Context<Self>) {
        match progress {
            ExportProgressEvent::Started {
                total_frames,
                encoder_name,
            } => {
                self.export_run = ExportRun {
                    is_active: true,
                    encoder: encoder_name,
                    total_frames,
                    ..ExportRun::default()
                };
            }
            ExportProgressEvent::FrameProgress {
                rendered_frames,
                total_frames,
                fps,
                eta_seconds,
            } => {
                self.export_run.is_active = true;
                self.export_run.rendered_frames = rendered_frames;
                self.export_run.total_frames = total_frames;
                self.export_run.fps = fps;
                self.export_run.eta_seconds = eta_seconds;
            }
            ExportProgressEvent::Completed {
                output_path,
                elapsed_ms,
                file_size_bytes,
            } => {
                let completed_path = PathBuf::from(output_path);
                self.export_run.is_active = false;
                self.export_run.rendered_frames = self.export_run.total_frames;
                self.export_path_exists =
                    completed_path == self.export_path(cx) || self.export_path_exists;
                self.export_check_key = 0;
                self.export_run.output = Some(completed_path);
                let loc = self.locale();
                let size = crate::format::format_bytes(file_size_bytes);
                let secs = elapsed_ms as f64 / 1_000.0;
                let detail = if loc == UiLocale::Ko {
                    format!("{size} · {secs:.1}초 소요")
                } else {
                    format!("{size} in {secs:.1} s")
                };
                self.toast(
                    crate::i18n::pick(loc, "Export finished", "내보내기 완료"),
                    detail,
                    false,
                );
            }
            ExportProgressEvent::Cancelled {} => {
                self.export_run = ExportRun::default();
                self.export_check_key = 0;
                let loc = self.locale();
                self.toast(
                    crate::i18n::pick(loc, "Export cancelled", "내보내기 취소됨"),
                    crate::i18n::pick(
                        loc,
                        "The partial file was removed",
                        "임시 출력 파일을 삭제했습니다",
                    ),
                    false,
                );
            }
            ExportProgressEvent::Failed { message } => {
                self.export_run.is_active = false;
                self.export_run.error = Some(message.clone());
                self.export_check_key = 0;
                let loc = self.locale();
                self.toast(
                    crate::i18n::pick(loc, "Export failed", "내보내기 실패"),
                    message,
                    true,
                );
            }
        }
    }

    fn needs_frames(&self) -> bool {
        self.is_playing()
            || self.gesture.is_some()
            || self.engine.current_skim_us().is_some()
            || self.engine.is_asset_skim_active()
            || self.busy.is_some()
            || self.ingest_progress.is_some()
            || !self.proxy_progress.is_empty()
            || (self.workspace != WorkspaceTab::Export && self.meter.is_moving())
    }

    pub fn arm_frame_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_frame_armed || !self.needs_frames() {
            return;
        }
        self.is_frame_armed = true;
        cx.on_next_frame(window, |ws, window, cx| {
            ws.is_frame_armed = false;
            ws.arm_frame_loop(window, cx);
            cx.notify();
        });
    }

    pub fn open_modal(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.cancel_gesture(cx);
        self.engine.skim(None);
        self.engine.skim_asset(None, None);
        self.hover_us = None;
        self.hover_skim_clip = None;
        self.hover_volume_clip = None;
        self.modal = Some(modal);
        let input = match modal {
            Modal::NewProject => {
                let name = self.sequence_form.name.clone();
                name.update(cx, |input, cx| {
                    input.set_value("Untitled Montage", window, cx);
                });
                self.sequence_form.width = 1920;
                self.sequence_form.height = 1080;
                self.sequence_form.fps = Rational::FPS_60;
                self.sequence_form.bpm = 0.0;
                Some(name)
            }
            Modal::ProjectSettings => {
                let project = self.engine.project();
                let name = self.sequence_form.name.clone();
                name.update(cx, |input, cx| {
                    input.set_value(project.meta.name.clone(), window, cx);
                });
                self.sequence_form.width = project.meta.width;
                self.sequence_form.height = project.meta.height;
                self.sequence_form.fps = project.meta.fps;
                self.sequence_form.bpm = project.audio_sync.bpm;
                Some(name)
            }
            Modal::Preferences => {
                self.preferences = self.engine.load_preferences();
                self.audio_devices = self.engine.list_audio_output_devices();
                None
            }
            Modal::YoutubeBgm => {
                if !self.engine.is_youtube_import_active() {
                    self.youtube_info = None;
                }
                Some(self.youtube_url.clone())
            }
            Modal::Director => {
                self.director_proposal = None;
                self.director_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                Some(self.director_input.clone())
            }
            Modal::AddTrack => {
                let next = self
                    .engine
                    .project()
                    .next_available_track_number(self.add_track_form.kind)
                    .to_string();
                let number = self.add_track_form.number.clone();
                number.update(cx, |input, cx| {
                    input.set_value(next, window, cx);
                });
                Some(number)
            }
            Modal::ClearMarkers => {
                self.populate_clear_markers_form(true);
                None
            }
        };
        match input {
            Some(input) => input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            }),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    pub fn open_add_track_modal(
        &mut self,
        kind: TrackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_track_form.kind = kind;
        self.open_modal(Modal::AddTrack, window, cx);
    }

    pub fn populate_clear_markers_form(&mut self, select_all: bool) {
        self.clear_markers_form.beat_kinds.clear();
        self.clear_markers_form.clip_ids.clear();
        if !select_all {
            return;
        }
        let project = self.engine.project();
        for marker in &project.audio_sync.markers {
            self.clear_markers_form.beat_kinds.insert(marker.kind);
        }
        for track in project.tracks.iter().filter(|t| !t.locked) {
            for clip in &track.clips {
                if !clip.markers.is_empty() {
                    self.clear_markers_form.clip_ids.insert(clip.id.clone());
                }
            }
        }
    }

    pub fn clear_markers_selected_count(&self) -> usize {
        let project = self.engine.project();
        let global_count = project
            .audio_sync
            .markers
            .iter()
            .filter(|m| self.clear_markers_form.beat_kinds.contains(&m.kind))
            .count();
        let clip_count: usize = project
            .tracks
            .iter()
            .filter(|t| !t.locked)
            .flat_map(|t| &t.clips)
            .filter(|c| self.clear_markers_form.clip_ids.contains(&c.id))
            .map(|c| c.markers.len())
            .sum();
        global_count + clip_count
    }

    pub fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.take() == Some(Modal::Director) {
            self.director_proposal = None;
            self.engine.clear_preview();
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn show_workspace(
        &mut self,
        workspace: WorkspaceTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace == workspace {
            return;
        }
        self.menu = None;
        self.cancel_gesture(cx);
        self.workspace = workspace;
        self.scroll_y = 0.0;
        self.hover_us = None;
        self.engine.skim(None);
        self.engine.skim_asset(None, None);
        self.browser_tab = match workspace {
            WorkspaceTab::Velocity => BrowserTab::VelocityPresets,
            _ => BrowserTab::Project,
        };
        if workspace != WorkspaceTab::Edit && self.is_source_open() {
            self.engine.close_source_monitor();
        }
        if workspace == WorkspaceTab::Velocity && self.selected_video_clip().is_none() {
            self.select_clip_under_playhead();
        }
        self.focused_panel = match workspace {
            WorkspaceTab::Export => PanelId::Monitor,
            _ => PanelId::Timeline,
        };
        self.focus_handle.focus(window, cx);
        cx.notify();
    }
}

pub fn file_stem(name: &str) -> String {
    let stem: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_matches(['.', ' ']);
    if stem.is_empty() {
        "Untitled".to_string()
    } else {
        stem.to_string()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaneRow {
    pub track_index: usize,
    pub track_id: EntityId,
    pub kind: TrackKind,
    pub tag: String,
    pub name: String,
    pub is_primary: bool,
    pub is_sfx: bool,
    pub is_bgm: bool,
    pub is_locked: bool,
    pub top: f32,
    pub height: f32,
}

impl LaneRow {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

#[cfg(test)]
pub fn lane_rows(project: &Arc<ProjectSchema>, workspace: WorkspaceTab) -> Vec<LaneRow> {
    lane_rows_with_heights(project, workspace, &BTreeMap::new())
}

pub fn lane_rows_with_heights(
    project: &Arc<ProjectSchema>,
    workspace: WorkspaceTab,
    custom_heights: &BTreeMap<EntityId, f32>,
) -> Vec<LaneRow> {
    let primary = primary_video_track(project).map(|track| &track.id);
    let bgm = bgm_track(project).map(|track| &track.id);
    let sfx = sfx_track(project).map(|track| &track.id);
    let video_nums = project.track_display_numbers(TrackKind::Video);
    let audio_nums = project.track_display_numbers(TrackKind::Audio);
    let fx_nums = project.track_display_numbers(TrackKind::FxAdjustment);
    let mut top = 0.0;
    let mut rows = Vec::new();
    for (track_index, track) in project.tracks.iter().enumerate() {
        let is_primary = Some(&track.id) == primary;
        let is_bgm = Some(&track.id) == bgm;
        let is_sfx = Some(&track.id) == sfx;
        let default_height = match workspace {
            WorkspaceTab::Edit => edit_row_height(track, is_primary),
            WorkspaceTab::Velocity => match track.kind {
                TrackKind::FxAdjustment => 20.0,
                TrackKind::Video if is_primary => 23.0,
                TrackKind::Video => 20.0,
                TrackKind::Audio if is_bgm => 21.0,
                TrackKind::Audio => 20.0,
            },
            _ => match track.kind {
                TrackKind::Video if is_primary => 35.0,
                TrackKind::Audio if is_sfx => 34.0,
                _ => continue,
            },
        };
        let height = custom_heights
            .get(&track.id)
            .copied()
            .filter(|h| h.is_finite())
            .map_or(default_height, |h| h.clamp(20.0, 180.0));
        let tag = match track.kind {
            TrackKind::FxAdjustment => {
                let n = fx_nums.get(&track.id).copied().unwrap_or(1);
                if n == 1 {
                    "FX".to_string()
                } else {
                    format!("FX{n}")
                }
            }
            TrackKind::Video => {
                let n = video_nums.get(&track.id).copied().unwrap_or(1);
                format!("V{n}")
            }
            TrackKind::Audio => {
                let n = audio_nums.get(&track.id).copied().unwrap_or(1);
                format!("A{n}")
            }
        };
        rows.push(LaneRow {
            track_index,
            track_id: track.id.clone(),
            kind: track.kind,
            tag,
            name: track.name.clone(),
            is_primary,
            is_sfx: is_sfx && !(is_bgm && project.audio_sync.bgm_asset_id.is_some()),
            is_bgm,
            is_locked: track.locked,
            top,
            height,
        });
        top += height + 1.0;
    }
    rows
}

fn sanitize_unit(value: f32, default: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        default
    }
}

fn localize_report_error(locale: UiLocale, action: &str, err: &str) -> (String, String) {
    if locale.resolve_locale() != UiLocale::Ko {
        return (action.to_string(), err.to_string());
    }
    let title = match action {
        "Split" => "분할",
        "Split and Lift" => "분할 후 위로 올리기",
        "Ripple Trim" => "리플 트림",
        "Reset" => "초기화",
        "Reset Volume" => "음량 초기화",
        "Add Keyframe" => "키프레임 추가",
        "Delete Keyframe" => "키프레임 삭제",
        "Set Speed" => "속도 변경",
        "Pin Frame" => "프레임 고정",
        "Impact Dip" => "임팩트 딥",
        "Sync Markers" => "마커 싱크",
        "Add Clip Marker" => "클립 마커 추가",
        "Add Marker" => "마커 추가",
        "Clear Clip Markers" => "클립 마커 삭제",
        "Clear Markers" => "마커 선택 삭제",
        "Delete Marker" => "마커 삭제",
        "Marker" => "마커",
        "Tap Tempo" => "탭 템포",
        "Analyze FFT" => "FFT 비트 분석",
        "Snap Clips to Beats" => "클립 비트 스냅",
        "Align Impact SFX" => "타격 효과음 정렬",
        "Set Music" => "음악 지정",
        "Remove Music" => "음악 제거",
        "Mute Music" => "음악 음소거",
        "Move Music" => "음악 이동",
        "Muffle Before Drop" => "드롭 전 머플",
        "Add Track" => "트랙 추가",
        "Add Adjustment Clip" => "조정 클립 추가",
        "Group Clips" => "클립 그룹화",
        "Unlink / Ungroup" => "연결·그룹 해제",
        "Show Linked Audio" => "연결 오디오 표시",
        "Mute Clip Audio" => "클립 오디오 음소거",
        "Source" => "소스 모니터",
        "Insert" => "타임라인 삽입",
        "Import" => "미디어 가져오기",
        "Rename Media" => "미디어 이름 변경",
        "Remove Media" => "미디어 삭제",
        "Remove Unused Media" => "미사용 미디어 정리",
        "Convert to CFR" => "고정 프레임 프록시 변환",
        "Tag Media" => "게임 태그",
        "Clip Role" => "클립 역할",
        "Output Aspect" => "화면 비율",
        "Kill Scan" => "킬 스캔",
        "Rough Cut" => "오토 러프컷",
        "Alternate Take" => "대체 테이크",
        "Save Snapshot" => "스냅샷 저장",
        "Restore Backup" => "백업 복원",
        "Optimize Package" => "패키지 최적화",
        "Open Project" => "프로젝트 열기",
        "New Project" => "새 프로젝트",
        "Project Settings" => "프로젝트 설정",
        "Relink Media" => "미디어 다시 연결",
        "Preferences" => "환경설정",
        "Export FCPXML" => "FCPXML 내보내기",
        "AI Director" => "AI 디렉터",
        "YouTube" => "유튜브 음악",
        "Speed" => "속도",
        "Duration" => "길이",
        "Volume" => "음량",
        "Start" => "시작 위치",
        "Mute" => "음소거",
        "HUD Threshold" => "HUD 임계값",
        "3D FX" => "3D 이펙트",
        "Rim Glow" => "림 글로우",
        "Kill Flash" => "킬 플래시",
        "Grid" => "비트 그리드",
        "Beat Detection" => "비트 감지",
        "Beat FX" => "비트 연동 FX",
        "Output Device" => "출력 장치",
        "Audio Output" => "오디오 출력",
        "Transition Length" => "트랜지션 길이",
        "Remove Transition" => "트랜지션 제거",
        "Animation" => "애니메이션",
        other => other,
    };
    let detail = match err {
        "Track is locked" | "Unlock the track first" => "트랙이 잠겨 있습니다",
        "Unlock the audio track first" => "먼저 오디오 트랙의 잠금을 해제하세요",
        "Unlock a matching track first" => "먼저 해당 종류의 트랙 잠금을 해제하세요",
        "This clip has no audio" => "이 클립에는 오디오가 없습니다",
        "No active Kick or Drop markers" => "활성화된 킥 또는 드롭 마커가 없습니다",
        "No active Kick, Drop or Kill markers" => "활성화된 킥·드롭·킬 마커가 없습니다",
        "Add an impact sound to the SFX track first" => "먼저 SFX 트랙에 타격 효과음을 추가하세요",
        "Clip not found" => "클립을 찾을 수 없습니다",
        "Track not found" => "트랙을 찾을 수 없습니다",
        "Asset not found" | "Media asset not found" => "미디어를 찾을 수 없습니다",
        "Playhead must be inside the selected clip to split" => {
            "분할하려면 플레이헤드를 선택한 클립 안으로 이동하세요"
        }
        "Move the playhead inside the audio clip to split" => {
            "분할하려면 플레이헤드를 오디오 클립 안으로 이동하세요"
        }
        "Move playhead inside clip to ripple trim" => {
            "리플 트림하려면 플레이헤드를 클립 안으로 이동하세요"
        }
        "No music track to split" => "분할할 음악 트랙이 없습니다",
        "Music is already split into clips" => "음악이 이미 클립으로 분할되어 있습니다",
        "No drop was found. Add a Drop marker first" => {
            "드롭 구간을 찾지 못했습니다. 먼저 드롭 마커를 추가하세요"
        }
        "Endpoint keyframes cannot be deleted" => "양 끝 키프레임은 삭제할 수 없습니다",
        "Track number must be 1 or greater" => "트랙 번호는 1 이상이어야 합니다",
        "Name cannot be empty" => "이름을 입력하세요",
        "No active bundle" | "No active .vproj bundle" => "열려 있는 프로젝트 파일이 없습니다",
        "No runner-up variants for this clip" => "이 클립에 전환할 대체 테이크가 없습니다",
        other => other,
    };
    (title.to_string(), detail.to_string())
}

fn edit_row_height(track: &Track, is_primary: bool) -> f32 {
    match track.kind {
        TrackKind::FxAdjustment => 28.0,
        TrackKind::Video if is_primary => 72.0,
        TrackKind::Video => 34.0,
        TrackKind::Audio => 42.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_track_has_a_lane_in_the_edit_workspace() {
        let project =
            Arc::new(ProjectSchema::new("t", 1920, 1080, Rational::FPS_60).with_editing_tracks());
        let tags = |p: &Arc<ProjectSchema>, workspace| -> Vec<String> {
            lane_rows(p, workspace)
                .into_iter()
                .map(|row| row.tag)
                .collect()
        };
        assert_eq!(
            tags(&project, WorkspaceTab::Edit),
            ["FX", "V2", "V1", "A1", "A2"]
        );
        assert_eq!(
            tags(&project, WorkspaceTab::Velocity),
            ["FX", "V2", "V1", "A1", "A2"]
        );
        assert_eq!(tags(&project, WorkspaceTab::BeatSync), ["V1", "A2"]);

        let mut expanded = (*project).clone();
        let v3_at = expanded.track_insert_index(TrackKind::Video, 3);
        expanded
            .tracks
            .insert(v3_at, Track::new("Video 3", TrackKind::Video));
        let a3_at = expanded.track_insert_index(TrackKind::Audio, 3);
        expanded
            .tracks
            .insert(a3_at, Track::new("Audio 3", TrackKind::Audio));
        let expanded = Arc::new(expanded);
        assert_eq!(
            tags(&expanded, WorkspaceTab::Velocity),
            ["FX", "V3", "V2", "V1", "A1", "A2", "A3"]
        );

        let rows = lane_rows(&project, WorkspaceTab::Edit);
        assert!(
            rows.windows(2)
                .all(|pair| pair[1].top == pair[0].bottom() + 1.0)
        );
    }

    #[test]
    fn output_names_never_leave_the_folder() {
        assert_eq!(file_stem("Frag: 01/02"), "Frag_ 01_02");
        assert_eq!(file_stem("../.."), "_");
        assert_eq!(file_stem("  "), "Untitled");
    }

    #[test]
    fn custom_track_heights_ignore_nan() {
        let project =
            Arc::new(ProjectSchema::new("t", 1920, 1080, Rational::FPS_60).with_editing_tracks());
        let mut heights = BTreeMap::new();
        heights.insert(project.tracks[0].id.clone(), f32::NAN);
        let rows = lane_rows_with_heights(&project, WorkspaceTab::Edit, &heights);
        assert!(
            rows.iter()
                .all(|row| row.height.is_finite() && row.height >= 20.0)
        );
        assert_eq!(
            localize_report_error(UiLocale::En, "Split", "Track is locked"),
            ("Split".to_string(), "Track is locked".to_string())
        );
        assert_eq!(
            localize_report_error(UiLocale::Ko, "Split", "Track is locked"),
            ("분할".to_string(), "트랙이 잠겨 있습니다".to_string())
        );
    }
}
