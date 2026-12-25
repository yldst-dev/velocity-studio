pub mod beats;
pub mod decoder;
pub mod engine;
pub mod meter;
pub mod mixer;
pub mod retiming;
pub mod structure;
pub mod tap_tempo;
pub mod waveform;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use thiserror::Error;
use vel_schema::{TimeUs, US_PER_SECOND};

pub use beats::{BeatGridFit, analyze_audio_beats, analyze_audio_beats_with, fit_beat_grid};
pub use decoder::{AudioFormat, DecodedAudio, decode_audio_file, probe_audio_format};
pub use engine::{
    AudioPlaybackEngine, AudioStreamSpec, DeviceEventHook, OpenedOutputInfo, ResamplingOutputStage,
    default_output_device_id, has_output_device_id, list_output_devices,
};
pub use meter::{AudioMeter, MeterLevels};
pub use mixer::{
    LIMIT_CEILING, MIX_SAMPLE_RATE, SLOWMO_ATTACK_HOLD_US, TimelineMixer, db_to_linear,
    mix_frame_to_us, mix_procedural_impact_sub_drop, mix_procedural_whip_whoosh,
    mix_timeline_window, slowmo_audio_mask, soft_limit, to_stereo_48k, us_to_mix_frame,
};
pub use retiming::{mix_sfx_at_sample, resample_interleaved};
pub use structure::{analyze_song_structure, build_pre_drop_muffle_curves};
pub use tap_tempo::TapTempo;
pub use waveform::{WAVEFORM_MIP_BINS, WaveformCache, WaveformMipLevel};

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Audio decode error: {0}")]
    Decode(String),
    #[error("Audio output device error: {0}")]
    Device(String),
}

#[derive(Debug)]
pub struct MasterAudioClock {
    sample_rate_hz: u32,
    rendered_frames: AtomicU64,
    epoch: Instant,
    last_update_ns: AtomicU64,
}

impl MasterAudioClock {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self {
            sample_rate_hz: sample_rate_hz.max(1),
            rendered_frames: AtomicU64::new(0),
            epoch: Instant::now(),
            last_update_ns: AtomicU64::new(0),
        }
    }

    pub fn advance_frames(&self, frames: u64) -> u64 {
        let next = self
            .rendered_frames
            .fetch_add(frames, Ordering::Release)
            .saturating_add(frames);
        let now_ns = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.last_update_ns.store(now_ns, Ordering::Release);
        next
    }

    pub fn seek_us(&self, time_us: TimeUs) {
        let frames = u64::try_from(
            u128::from(time_us) * u128::from(self.sample_rate_hz) / u128::from(US_PER_SECOND),
        )
        .unwrap_or(u64::MAX);
        self.rendered_frames.store(frames, Ordering::Release);
        let now_ns = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.last_update_ns.store(now_ns, Ordering::Release);
    }

    pub fn position_us(&self) -> TimeUs {
        let frames = self.rendered_frames.load(Ordering::Acquire);
        u64::try_from(
            u128::from(frames) * u128::from(US_PER_SECOND) / u128::from(self.sample_rate_hz),
        )
        .unwrap_or(TimeUs::MAX)
    }

    pub fn interpolated_position_us(&self) -> TimeUs {
        let mut frames = self.rendered_frames.load(Ordering::Acquire);
        let mut update_ns = self.last_update_ns.load(Ordering::Acquire);
        for _ in 0..3 {
            let check_frames = self.rendered_frames.load(Ordering::Acquire);
            let check_ns = self.last_update_ns.load(Ordering::Acquire);
            if check_frames == frames && check_ns == update_ns {
                break;
            }
            frames = check_frames;
            update_ns = check_ns;
        }
        let base_us = u64::try_from(
            u128::from(frames) * u128::from(US_PER_SECOND) / u128::from(self.sample_rate_hz),
        )
        .unwrap_or(TimeUs::MAX);
        let now_ns = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let delta_us = (now_ns.saturating_sub(update_ns) / 1_000).min(64_000);
        base_us.saturating_add(delta_us)
    }
}
