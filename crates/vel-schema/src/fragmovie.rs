use serde::{Deserialize, Serialize};

use crate::effects::NormalizedRect;
use crate::ipc::ProjectOp;
use crate::project::EntityId;
use crate::time::{TimeRangeUs, TimeUs};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "game")]
pub enum GameProfile {
    Valorant,
    CounterStrike2,
    Pubg,
    ApexLegends,
    Overwatch2,
    CallOfDuty,
    Custom {
        name: String,
        killfeed_roi: NormalizedRect,
        banner_roi: NormalizedRect,
        crosshair_roi: NormalizedRect,
    },
}

impl GameProfile {
    pub fn killfeed_roi(&self) -> NormalizedRect {
        match self {
            Self::Valorant => NormalizedRect::new(0.72, 0.03, 0.27, 0.24),
            Self::CounterStrike2 => NormalizedRect::new(0.68, 0.02, 0.31, 0.25),
            Self::Pubg => NormalizedRect::new(0.68, 0.04, 0.30, 0.24),
            Self::ApexLegends => NormalizedRect::new(0.70, 0.04, 0.28, 0.24),
            Self::Overwatch2 => NormalizedRect::new(0.70, 0.03, 0.28, 0.24),
            Self::CallOfDuty => NormalizedRect::new(0.02, 0.56, 0.30, 0.22),
            Self::Custom { killfeed_roi, .. } => *killfeed_roi,
        }
    }

    pub fn banner_roi(&self) -> NormalizedRect {
        match self {
            Self::Valorant => NormalizedRect::new(0.42, 0.70, 0.16, 0.20),
            Self::CounterStrike2 => NormalizedRect::new(0.42, 0.80, 0.16, 0.16),
            Self::Pubg => NormalizedRect::new(0.36, 0.62, 0.28, 0.18),
            Self::ApexLegends => NormalizedRect::new(0.36, 0.68, 0.28, 0.18),
            Self::Overwatch2 => NormalizedRect::new(0.38, 0.66, 0.24, 0.16),
            Self::CallOfDuty => NormalizedRect::new(0.40, 0.55, 0.20, 0.18),
            Self::Custom { banner_roi, .. } => *banner_roi,
        }
    }

    pub fn weapon_roi(&self) -> NormalizedRect {
        NormalizedRect::new(0.56, 0.58, 0.42, 0.40)
    }

    pub fn default_virtual_bpm(&self) -> f32 {
        match self {
            Self::Valorant => 142.0,
            Self::CounterStrike2 => 136.0,
            Self::Pubg => 124.0,
            Self::ApexLegends => 146.0,
            Self::Overwatch2 => 150.0,
            Self::CallOfDuty => 140.0,
            Self::Custom { .. } => 134.0,
        }
    }

    pub fn default_twixtor_v_min(&self) -> f64 {
        match self {
            Self::Valorant => 0.08,
            Self::Overwatch2 => 0.14,
            Self::Pubg => 0.18,
            Self::CounterStrike2 | Self::ApexLegends | Self::CallOfDuty | Self::Custom { .. } => {
                0.10
            }
        }
    }

    pub fn scene_cut_threshold(&self) -> f32 {
        match self {
            Self::Overwatch2 => 0.20,
            Self::Pubg => 0.22,
            Self::Valorant => 0.26,
            Self::CounterStrike2 | Self::ApexLegends | Self::CallOfDuty | Self::Custom { .. } => {
                0.28
            }
        }
    }

    pub fn flash_luma_threshold(&self) -> f32 {
        match self {
            Self::Valorant => 0.18,
            Self::Pubg => 0.22,
            Self::Overwatch2
            | Self::CounterStrike2
            | Self::ApexLegends
            | Self::CallOfDuty
            | Self::Custom { .. } => 0.24,
        }
    }

    pub fn default_impact_intensity(&self) -> f32 {
        match self {
            Self::Valorant => 0.65,
            Self::Overwatch2 => 0.50,
            Self::Pubg => 0.45,
            Self::CounterStrike2 | Self::ApexLegends | Self::CallOfDuty | Self::Custom { .. } => {
                0.55
            }
        }
    }

    pub fn hud_protection_zones(&self) -> Vec<NormalizedRect> {
        match self {
            Self::Valorant => vec![
                NormalizedRect::center_crosshair_preset(),
                self.killfeed_roi(),
                NormalizedRect::new(0.01, 0.02, 0.18, 0.28),
                NormalizedRect::new(0.28, 0.86, 0.44, 0.13),
            ],
            Self::CounterStrike2 => vec![
                NormalizedRect::center_crosshair_preset(),
                self.killfeed_roi(),
                NormalizedRect::new(0.01, 0.02, 0.17, 0.26),
                NormalizedRect::new(0.01, 0.88, 0.98, 0.11),
            ],
            Self::Pubg => vec![
                NormalizedRect::center_crosshair_preset(),
                self.killfeed_roi(),
                NormalizedRect::new(0.79, 0.67, 0.19, 0.30),
                NormalizedRect::new(0.35, 0.86, 0.30, 0.12),
            ],
            Self::ApexLegends => vec![
                NormalizedRect::center_crosshair_preset(),
                self.killfeed_roi(),
                NormalizedRect::new(0.01, 0.02, 0.16, 0.25),
                NormalizedRect::new(0.02, 0.82, 0.24, 0.16),
                NormalizedRect::new(0.75, 0.82, 0.23, 0.16),
            ],
            Self::Overwatch2 => vec![
                NormalizedRect::center_crosshair_preset(),
                self.killfeed_roi(),
                NormalizedRect::new(0.02, 0.78, 0.25, 0.20),
                NormalizedRect::new(0.74, 0.78, 0.24, 0.20),
            ],
            Self::CallOfDuty => vec![
                NormalizedRect::center_crosshair_preset(),
                self.killfeed_roi(),
                NormalizedRect::new(0.01, 0.02, 0.17, 0.24),
                NormalizedRect::new(0.74, 0.82, 0.24, 0.16),
            ],
            Self::Custom {
                killfeed_roi,
                crosshair_roi,
                ..
            } => vec![*crosshair_roi, *killfeed_roi],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WeaponClass {
    SniperHeavy,
    #[default]
    OneTapRifle,
    SprayTransfer,
    SmgShotgun,
    AbilityMelee,
    InspectMovement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum HighlightEventKind {
    Kill,
    Headshot,
    MultiKill { streak: u8 },
    FlickPeak,
    ShotFired,
    Hitmarker,
    Clutch,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HighlightSource {
    #[default]
    MultiModalAi,
    OnnxHud,
    OpticalFlowFlick,
    AudioTransient,
    OneShotClip,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ClipRole {
    #[default]
    Auto,
    KillClip,
    FootageClip,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootageSegment {
    pub id: EntityId,
    pub asset_id: EntityId,
    pub range_us: TimeRangeUs,
    pub flow_coherence: f32,
    pub mean_flow_mag: f32,
    pub score: f32,
    pub entry_flow_xy: [f32; 2],
    pub exit_flow_xy: [f32; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HighlightCandidate {
    pub id: EntityId,
    pub asset_id: EntityId,
    pub source_time_us: TimeUs,
    pub flick_start_us: TimeUs,
    pub shot_impact_us: TimeUs,
    pub kill_confirm_us: TimeUs,
    pub window_us: TimeRangeUs,
    pub kind: HighlightEventKind,
    pub weapon: WeaponClass,
    pub confidence: f32,
    pub excitement: f32,
    pub flick_velocity_score: f32,
    pub audio_transient_score: f32,
    pub entry_flow_xy: [f32; 2],
    pub exit_flow_xy: [f32; 2],
    pub focus_uv: [f32; 2],
    pub source: HighlightSource,
    pub accepted: bool,
    #[serde(default)]
    pub weapon_bounce_us: Option<TimeUs>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SongSectionKind {
    Intro,
    #[default]
    Verse,
    PreDropBuild,
    PreDropSilence,
    Drop,
    Bridge,
    Outro,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SongSection {
    pub id: EntityId,
    pub range_us: TimeRangeUs,
    pub kind: SongSectionKind,
    pub energy: f32,
    pub bar_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioFilterKind {
    #[default]
    LowPassSvf,
    HighPassSvf,
    BandPassRadio,
    GainDuckDb,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "scope")]
pub enum AudioFilterTarget {
    #[default]
    BgmBus,
    GameAudioBus,
    MasterBus,
    Track {
        track_id: EntityId,
    },
    Clip {
        clip_id: EntityId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterKeyframe {
    pub id: EntityId,
    pub time_us: TimeUs,
    pub cutoff_hz: f32,
    pub resonance_q: f32,
    pub wet_mix: f32,
    pub gain_db: f32,
}

impl FilterKeyframe {
    pub fn evaluated(&self) -> EvaluatedFilterState {
        EvaluatedFilterState {
            cutoff_hz: if self.cutoff_hz.is_finite() {
                self.cutoff_hz.clamp(40.0, 22_000.0)
            } else {
                20_000.0
            },
            resonance_q: if self.resonance_q.is_finite() {
                self.resonance_q.clamp(0.4, 8.0)
            } else {
                0.85
            },
            wet_mix: if self.wet_mix.is_finite() {
                self.wet_mix.clamp(0.0, 1.0)
            } else {
                0.0
            },
            gain_db: if self.gain_db.is_finite() {
                self.gain_db.clamp(-48.0, 12.0)
            } else {
                0.0
            },
        }
    }

    pub fn sanitized(mut self) -> Self {
        let state = self.evaluated();
        self.cutoff_hz = state.cutoff_hz;
        self.resonance_q = state.resonance_q;
        self.wet_mix = state.wet_mix;
        self.gain_db = state.gain_db;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioFilterCurve {
    pub id: EntityId,
    pub name: String,
    pub enabled: bool,
    pub kind: AudioFilterKind,
    pub target: AudioFilterTarget,
    pub keyframes: Vec<FilterKeyframe>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvaluatedFilterState {
    pub cutoff_hz: f32,
    pub resonance_q: f32,
    pub wet_mix: f32,
    pub gain_db: f32,
}

impl AudioFilterCurve {
    pub fn sanitized(mut self) -> Self {
        self.keyframes = self
            .keyframes
            .into_iter()
            .map(FilterKeyframe::sanitized)
            .collect();
        self.keyframes.sort_by_key(|k| k.time_us);
        self
    }

    pub fn evaluate(&self, time_us: TimeUs) -> Option<EvaluatedFilterState> {
        if !self.enabled || self.keyframes.is_empty() {
            return None;
        }
        let first_kf = &self.keyframes[0];
        if time_us <= first_kf.time_us || self.keyframes.len() == 1 {
            return Some(first_kf.evaluated());
        }
        let last_kf = &self.keyframes[self.keyframes.len() - 1];
        if time_us >= last_kf.time_us {
            return Some(last_kf.evaluated());
        }
        let idx = self
            .keyframes
            .partition_point(|k| k.time_us <= time_us)
            .saturating_sub(1)
            .min(self.keyframes.len().saturating_sub(2));
        let kf_a = &self.keyframes[idx];
        let kf_b = &self.keyframes[idx + 1];
        let a = kf_a.evaluated();
        let b = kf_b.evaluated();
        let span = kf_b.time_us.saturating_sub(kf_a.time_us).max(1) as f64;
        let t = (time_us.saturating_sub(kf_a.time_us) as f64 / span).clamp(0.0, 1.0);
        let f_a = f64::from(a.cutoff_hz.max(40.0));
        let f_b = f64::from(b.cutoff_hz.max(40.0));
        let cutoff_hz = (f_a * (f_b / f_a).powf(t)) as f32;
        let tf = t as f32;
        Some(EvaluatedFilterState {
            cutoff_hz,
            resonance_q: a.resonance_q + (b.resonance_q - a.resonance_q) * tf,
            wet_mix: a.wet_mix + (b.wet_mix - a.wet_mix) * tf,
            gain_db: a.gain_db + (b.gain_db - a.gain_db) * tf,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnchorRole {
    AimStart,
    ShotFired,
    #[default]
    KillImpact,
    KillConfirm,
    Exit,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipAnchor {
    pub id: EntityId,
    pub source_time_us: TimeUs,
    pub role: AnchorRole,
    pub focus_uv: [f32; 2],
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VelocityStyleTemplate {
    #[default]
    PreKillSlowDip,
    PostKillFreezeWhip,
    DoubleTapBounce,
    ConstantFlowRamp,
    SpeedRampMatchCut,
    FlowPulse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeatPin {
    pub id: EntityId,
    pub anchor_id: EntityId,
    pub beat_marker_id: Option<EntityId>,
    pub local_time_us: TimeUs,
    pub source_time_us: TimeUs,
    pub style: VelocityStyleTemplate,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DepthFxConfig {
    pub enabled: bool,
    pub scan_wave_enabled: bool,
    pub scan_wave_color: [f32; 3],
    pub scan_wave_width: f32,
    pub scan_wave_intensity: f32,
    pub scan_wave_duration_ms: u32,
    pub bokeh_radius_px: f32,
    pub focal_depth: f32,
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub protect_hud: bool,
}

impl Default for DepthFxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            scan_wave_enabled: true,
            scan_wave_color: [0.22, 0.65, 1.0],
            scan_wave_width: 0.045,
            scan_wave_intensity: 2.8,
            scan_wave_duration_ms: 420,
            bokeh_radius_px: 0.0,
            focal_depth: 0.72,
            fog_density: 0.0,
            fog_color: [0.06, 0.09, 0.16],
            protect_hud: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForegroundGlowConfig {
    pub enabled: bool,
    pub rim_color: [f32; 3],
    pub rim_width_px: f32,
    pub rim_intensity: f32,
    pub bg_desaturate: f32,
}

impl Default for ForegroundGlowConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            rim_color: [0.35, 0.72, 1.0],
            rim_width_px: 2.5,
            rim_intensity: 1.8,
            bg_desaturate: 0.0,
        }
    }
}

fn default_macro_depth() -> f32 {
    0.65
}

fn default_macro_whip() -> f32 {
    0.65
}

fn default_macro_footage_mix() -> f32 {
    0.55
}

fn default_macro_impact() -> f32 {
    0.60
}

fn default_auto_trim_bgm() -> bool {
    true
}

fn default_sfx_punch_gain() -> f32 {
    0.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiRoughCutSpec {
    pub video_asset_ids: Vec<EntityId>,
    pub bgm_asset_id: Option<EntityId>,
    pub work_range_us: Option<TimeRangeUs>,
    pub style: VelocityStyleTemplate,
    pub min_confidence: f32,
    pub insert_pre_drop_muffle: bool,
    pub muffle_cutoff_hz: f32,
    pub auto_impact_fx: bool,
    pub auto_depth_scan: bool,
    pub enable_native_gunshot_split: bool,
    pub sniper_duck_db: f32,
    #[serde(default = "default_macro_depth")]
    pub twixtor_depth: f32,
    #[serde(default = "default_macro_whip")]
    pub whip_snap: f32,
    #[serde(default = "default_macro_footage_mix")]
    pub footage_mix: f32,
    #[serde(default = "default_macro_impact")]
    pub impact_intensity: f32,
    #[serde(default = "default_auto_trim_bgm")]
    pub auto_trim_bgm: bool,
    #[serde(default = "default_sfx_punch_gain")]
    pub sfx_punch_gain: f32,
    #[serde(default)]
    pub game_profile: Option<GameProfile>,
}

impl Default for AiRoughCutSpec {
    fn default() -> Self {
        Self {
            video_asset_ids: Vec::new(),
            bgm_asset_id: None,
            work_range_us: None,
            style: VelocityStyleTemplate::PreKillSlowDip,
            min_confidence: 0.45,
            insert_pre_drop_muffle: true,
            muffle_cutoff_hz: 260.0,
            auto_impact_fx: true,
            auto_depth_scan: false,
            enable_native_gunshot_split: true,
            sniper_duck_db: -5.5,
            twixtor_depth: default_macro_depth(),
            whip_snap: default_macro_whip(),
            footage_mix: default_macro_footage_mix(),
            impact_intensity: default_macro_impact(),
            auto_trim_bgm: default_auto_trim_bgm(),
            sfx_punch_gain: default_sfx_punch_gain(),
            game_profile: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopilotProposal {
    pub id: EntityId,
    pub prompt: String,
    pub summary: String,
    pub affected_clips: u32,
    pub operations: Vec<ProjectOp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectorBackendConfig {
    pub ollama_url: String,
    pub ollama_model: String,
    pub byok_endpoint: Option<String>,
    pub byok_model: Option<String>,
    pub byok_api_key_env: Option<String>,
}

impl Default for DirectorBackendConfig {
    fn default() -> Self {
        Self {
            ollama_url: "http://127.0.0.1:11434".to_string(),
            ollama_model: "qwen2.5:7b-instruct".to_string(),
            byok_endpoint: None,
            byok_model: None,
            byok_api_key_env: None,
        }
    }
}
