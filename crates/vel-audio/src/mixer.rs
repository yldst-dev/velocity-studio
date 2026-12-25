use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::LazyLock;

use vel_schema::{
    AnchorRole, AudioFilterCurve, AudioFilterKind, AudioFilterTarget, Clip, EntityId,
    ProjectSchema, Rational, TimeUs, TrackKind, US_PER_SECOND, VelocityConfig, VelocityTimeLut,
};

use crate::AudioError;
use crate::decoder::DecodedAudio;
use crate::retiming::resample_interleaved;

pub const MIX_SAMPLE_RATE: u32 = 48_000;

const AUDIBLE_GAIN: f32 = 1e-5;
const CENTER_CHANNEL_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;
pub const LIMIT_CEILING: f32 = 0.966_050_9;
const LIMIT_KNEE: f32 = 0.84;
const BOUNDARY_XFADE_US: TimeUs = 25_000;
const CUT_TOUCH_TOLERANCE_US: TimeUs = 2_000;
const GRAIN_LEN: usize = 1_536;
const GRAIN_HOP: usize = GRAIN_LEN / 2;
const GRAIN_SEARCH_RADIUS: i64 = 384;
const VARISPEED_BLOCK: u64 = 64;
const MAX_CACHED_RETIMERS: usize = 64;

static GRAIN_WINDOW: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..GRAIN_LEN)
        .map(|i| 0.5 * (1.0 - (TAU * i as f32 / GRAIN_LEN as f32).cos()))
        .collect()
});

pub fn to_stereo_48k(decoded: &DecodedAudio) -> Result<Vec<f32>, AudioError> {
    let channels = decoded.channels.max(1);
    let frames = decoded.interleaved.len() / channels;
    let has_center = channels == 3 || channels >= 5;
    let mut stereo = Vec::with_capacity(frames * 2);

    if channels == 1 {
        for &s in &decoded.interleaved {
            stereo.push(s);
            stereo.push(s);
        }
    } else if channels == 2 {
        stereo.extend_from_slice(&decoded.interleaved);
    } else {
        for chunk in decoded.interleaved.chunks_exact(channels) {
            let center = if has_center {
                chunk[2] * CENTER_CHANNEL_GAIN
            } else {
                0.0
            };
            stereo.push(chunk[0] + center);
            stereo.push(chunk[1] + center);
        }
    }

    if decoded.sample_rate == MIX_SAMPLE_RATE {
        Ok(stereo)
    } else {
        resample_interleaved(&stereo, 2, decoded.sample_rate, MIX_SAMPLE_RATE)
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        1.0
    } else if db <= -80.0 {
        0.0
    } else {
        10.0f32.powf(db / 20.0).clamp(0.0, 4.0)
    }
}

pub fn us_to_mix_frame(us: TimeUs) -> u64 {
    ((u128::from(us) * u128::from(MIX_SAMPLE_RATE) + u128::from(US_PER_SECOND / 2))
        / u128::from(US_PER_SECOND)) as u64
}

pub fn mix_frame_to_us(frame: u64) -> TimeUs {
    (u128::from(frame) * u128::from(US_PER_SECOND) / u128::from(MIX_SAMPLE_RATE))
        .min(u128::from(TimeUs::MAX)) as TimeUs
}

pub fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let magnitude = sample.abs();
    if magnitude <= LIMIT_KNEE {
        return sample;
    }
    let headroom = LIMIT_CEILING - LIMIT_KNEE;
    (LIMIT_KNEE + headroom * ((magnitude - LIMIT_KNEE) / headroom).tanh()).copysign(sample)
}

pub fn mix_timeline_window<S: AsRef<[f32]>>(
    project: &ProjectSchema,
    stereo_48k_sources: &HashMap<EntityId, S>,
    start_us: TimeUs,
    duration_us: TimeUs,
) -> Vec<f32> {
    let start_frame = us_to_mix_frame(start_us);
    let end_frame = us_to_mix_frame(start_us.saturating_add(duration_us));
    TimelineMixer::default().mix_frames(
        project,
        stereo_48k_sources,
        start_frame,
        (end_frame - start_frame) as usize,
    )
}

#[derive(Default, Clone, Copy)]
struct StereoSvfState {
    ic1_l: f32,
    ic2_l: f32,
    ic1_r: f32,
    ic2_r: f32,
    last_frame_end: Option<u64>,
}

impl StereoSvfState {
    fn reset(&mut self) {
        self.ic1_l = 0.0;
        self.ic2_l = 0.0;
        self.ic1_r = 0.0;
        self.ic2_r = 0.0;
    }

    fn process_block(&mut self, bus: &mut [f32], start_frame: u64, curve: &AudioFilterCurve) {
        let total_frames = bus.len() / 2;
        if total_frames == 0 {
            return;
        }
        if self.last_frame_end != Some(start_frame) {
            self.reset();
        }
        let ctrl_block = 32usize;
        let mut offset = 0usize;
        while offset < total_frames {
            let end = (offset + ctrl_block).min(total_frames);
            let t_us = mix_frame_to_us(start_frame.saturating_add(offset as u64));
            if let Some(ev) = curve.evaluate(t_us) {
                let wet = ev.wet_mix.clamp(0.0, 1.0);
                let gain = db_to_linear(ev.gain_db);
                if curve.kind == AudioFilterKind::GainDuckDb {
                    let g = 1.0 + (gain - 1.0) * wet;
                    for i in offset..end {
                        bus[i * 2] *= g;
                        bus[i * 2 + 1] *= g;
                    }
                } else if wet > 1e-4 {
                    let fc = ev.cutoff_hz.clamp(40.0, MIX_SAMPLE_RATE as f32 * 0.45);
                    let q = ev.resonance_q.clamp(0.5, 8.0);
                    let g_coeff = (PI * fc / MIX_SAMPLE_RATE as f32).tan();
                    let k = 1.0 / q;
                    let a1 = 1.0 / (1.0 + g_coeff * (g_coeff + k));
                    let a2 = g_coeff * a1;
                    let a3 = g_coeff * a2;
                    for i in offset..end {
                        let in_l = if bus[i * 2].is_finite() {
                            bus[i * 2]
                        } else {
                            0.0
                        };
                        let v3_l = in_l - self.ic2_l;
                        let v1_l = a1 * self.ic1_l + a2 * v3_l;
                        let v2_l = self.ic2_l + a2 * self.ic1_l + a3 * v3_l;
                        self.ic1_l = 2.0 * v1_l - self.ic1_l;
                        self.ic2_l = 2.0 * v2_l - self.ic2_l;
                        if !self.ic1_l.is_finite() || !self.ic2_l.is_finite() {
                            self.ic1_l = 0.0;
                            self.ic2_l = 0.0;
                        }
                        let filt_l = match curve.kind {
                            AudioFilterKind::LowPassSvf => v2_l,
                            AudioFilterKind::HighPassSvf => in_l - k * v1_l - v2_l,
                            AudioFilterKind::BandPassRadio => v1_l,
                            AudioFilterKind::GainDuckDb => in_l,
                        };
                        let out_l = (in_l * (1.0 - wet) + filt_l * wet) * gain;
                        bus[i * 2] = if out_l.is_finite() { out_l } else { 0.0 };

                        let in_r = if bus[i * 2 + 1].is_finite() {
                            bus[i * 2 + 1]
                        } else {
                            0.0
                        };
                        let v3_r = in_r - self.ic2_r;
                        let v1_r = a1 * self.ic1_r + a2 * v3_r;
                        let v2_r = self.ic2_r + a2 * self.ic1_r + a3 * v3_r;
                        self.ic1_r = 2.0 * v1_r - self.ic1_r;
                        self.ic2_r = 2.0 * v2_r - self.ic2_r;
                        if !self.ic1_r.is_finite() || !self.ic2_r.is_finite() {
                            self.ic1_r = 0.0;
                            self.ic2_r = 0.0;
                        }
                        let filt_r = match curve.kind {
                            AudioFilterKind::LowPassSvf => v2_r,
                            AudioFilterKind::HighPassSvf => in_r - k * v1_r - v2_r,
                            AudioFilterKind::BandPassRadio => v1_r,
                            AudioFilterKind::GainDuckDb => in_r,
                        };
                        let out_r = (in_r * (1.0 - wet) + filt_r * wet) * gain;
                        bus[i * 2 + 1] = if out_r.is_finite() { out_r } else { 0.0 };
                    }
                } else if (gain - 1.0).abs() > 1e-4 {
                    for i in offset..end {
                        bus[i * 2] *= gain;
                        bus[i * 2 + 1] *= gain;
                    }
                }
            }
            offset = end;
        }
        self.last_frame_end = Some(start_frame.saturating_add(total_frames as u64));
    }
}

#[derive(Default)]
pub struct TimelineMixer {
    retimers: HashMap<EntityId, ClipRetimer>,
    filter_states: HashMap<EntityId, StereoSvfState>,
    bgm_bus: Vec<f32>,
    game_bus: Vec<f32>,
    fade_bus: Vec<f32>,
    sub_events: Vec<TimeUs>,
    whoosh_events: Vec<TimeUs>,
    is_overloaded: bool,
}

#[derive(Clone, Copy)]
struct ClipFade {
    start_frame: u64,
    end_frame: u64,
    fade_in: u64,
    fade_out: u64,
}

impl ClipFade {
    fn new(
        clip: &Clip,
        start_frame: u64,
        end_frame: u64,
        auto_xfade_in: bool,
        auto_xfade_out: bool,
    ) -> Option<Self> {
        let adjust = &clip.adjust;
        let in_us = if auto_xfade_in {
            adjust.fade_in_us.max(BOUNDARY_XFADE_US)
        } else {
            adjust.fade_in_us
        };
        let out_us = if auto_xfade_out {
            adjust.fade_out_us.max(BOUNDARY_XFADE_US)
        } else {
            adjust.fade_out_us
        };
        let half_len = (end_frame.saturating_sub(start_frame)) / 2;
        (in_us > 0 || out_us > 0).then(|| Self {
            start_frame,
            end_frame,
            fade_in: us_to_mix_frame(in_us).min(half_len),
            fade_out: us_to_mix_frame(out_us).min(half_len),
        })
    }

    fn gain_at(&self, frame: u64) -> f32 {
        let ramp = |elapsed: u64, length: u64| {
            if length == 0 {
                1.0
            } else {
                ((elapsed as f32 / length as f32).min(1.0) * PI * 0.5).sin()
            }
        };
        ramp(frame.saturating_sub(self.start_frame), self.fade_in)
            * ramp(self.end_frame.saturating_sub(frame), self.fade_out)
    }
}

impl TimelineMixer {
    pub fn take_overload(&mut self) -> bool {
        std::mem::take(&mut self.is_overloaded)
    }

    pub fn mix_frames<S: AsRef<[f32]>>(
        &mut self,
        project: &ProjectSchema,
        stereo_48k_sources: &HashMap<EntityId, S>,
        start_frame: u64,
        frames: usize,
    ) -> Vec<f32> {
        let mut mix = Vec::with_capacity(frames * 2);
        self.mix_frames_into(project, stereo_48k_sources, start_frame, frames, &mut mix);
        mix
    }

    pub fn mix_frames_into<S: AsRef<[f32]>>(
        &mut self,
        project: &ProjectSchema,
        stereo_48k_sources: &HashMap<EntityId, S>,
        start_frame: u64,
        frames: usize,
        mix: &mut Vec<f32>,
    ) {
        mix.clear();
        if frames == 0 {
            return;
        }
        mix.resize(frames * 2, 0.0);
        let window_end_frame = start_frame.saturating_add(frames as u64);
        self.bgm_bus.clear();
        self.bgm_bus.resize(frames * 2, 0.0);
        self.game_bus.clear();
        self.game_bus.resize(frames * 2, 0.0);

        let primary_audio_track = project.tracks.iter().find(|t| t.kind == TrackKind::Audio);
        let has_solo = project.tracks.iter().any(|track| track.solo);
        let bgm_track_muted = primary_audio_track
            .map(|t| t.muted || t.audio_muted || (has_solo && !t.solo))
            .unwrap_or(has_solo);
        let bgm_track_gain = primary_audio_track
            .map(|t| db_to_linear(t.volume_db))
            .unwrap_or(1.0);
        let bgm_gain = if bgm_track_muted || project.audio_sync.muted {
            0.0
        } else {
            (db_to_linear(project.audio_sync.volume_db) * bgm_track_gain).clamp(0.0, 4.0)
        };

        if !project.audio_sync.uses_track_clips
            && bgm_gain > AUDIBLE_GAIN
            && let Some(bgm_id) = &project.audio_sync.bgm_asset_id
            && let Some(bgm_pcm) = stereo_48k_sources.get(bgm_id)
        {
            let bgm_slice = bgm_pcm.as_ref();
            let raw_frames = (bgm_slice.len() / 2) as u64;
            let trim_start_frame =
                us_to_mix_frame(project.audio_sync.trim_start_us).min(raw_frames);
            let trim_end_frame = project
                .audio_sync
                .trim_end_us
                .map(us_to_mix_frame)
                .unwrap_or(raw_frames)
                .min(raw_frames)
                .max(trim_start_frame);
            let active_frames = trim_end_frame.saturating_sub(trim_start_frame);
            let tl_start = us_to_mix_frame(project.audio_sync.offset_us);
            let tl_end = tl_start.saturating_add(active_frames);
            mix_direct(
                &mut self.bgm_bus,
                bgm_slice,
                start_frame,
                tl_start,
                tl_end,
                trim_start_frame,
                bgm_gain,
            );
            let fade_in_frames = us_to_mix_frame(u64::from(project.audio_sync.fade_in_ms) * 1_000);
            let fade_out_frames =
                us_to_mix_frame(u64::from(project.audio_sync.fade_out_ms) * 1_000);
            if fade_in_frames > 0 || fade_out_frames > 0 {
                let bgm_fade = ClipFade {
                    start_frame: tl_start,
                    end_frame: tl_end,
                    fade_in: fade_in_frames.min(active_frames / 2),
                    fade_out: fade_out_frames.min(active_frames / 2),
                };
                for (index, pair) in self.bgm_bus.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let level = bgm_fade.gain_at(start_frame + index as u64);
                    pair[0] *= level;
                    pair[1] *= level;
                }
            }
        }

        let has_detached_audio_for = |video_clip_id: &str| {
            project
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Audio)
                .flat_map(|t| &t.clips)
                .any(|c| c.id.strip_suffix("-audio") == Some(video_clip_id))
        };
        let parent_video_audio = |parent_id: &str| -> (bool, f32) {
            for t in &project.tracks {
                if t.kind != TrackKind::Video {
                    continue;
                }
                for c in &t.clips {
                    if c.id == parent_id {
                        return (t.audio_muted || c.audio_muted, db_to_linear(t.volume_db));
                    }
                }
            }
            (false, 1.0)
        };

        for track in &project.tracks {
            if track.kind == TrackKind::FxAdjustment
                || track.audio_muted
                || (has_solo && !track.solo)
            {
                continue;
            }
            if track.kind == TrackKind::Audio && track.muted {
                continue;
            }
            let track_gain = db_to_linear(track.volume_db);
            if track_gain <= AUDIBLE_GAIN {
                continue;
            }
            for clip in &track.clips {
                let clip_start_frame = us_to_mix_frame(clip.timeline_start_us);
                let clip_end_frame =
                    us_to_mix_frame(clip.timeline_start_us.saturating_add(clip.duration_us));
                if clip_end_frame <= start_frame || clip_start_frame >= window_end_frame {
                    continue;
                }
                if clip.audio_muted || (track.kind == TrackKind::Audio && clip.muted) {
                    continue;
                }
                if track.kind == TrackKind::Video && has_detached_audio_for(clip.id.as_str()) {
                    continue;
                }
                let mut linked_video_gain = 1.0f32;
                let is_linked_game_audio =
                    track.kind == TrackKind::Video || clip.id.ends_with("-audio");
                if track.kind == TrackKind::Audio
                    && let Some(parent_vid_id) = clip.id.strip_suffix("-audio")
                {
                    let (parent_muted, vg) = parent_video_audio(parent_vid_id);
                    if parent_muted {
                        continue;
                    }
                    linked_video_gain = vg;
                }
                let Some(src_pcm) = clip
                    .asset_id
                    .as_ref()
                    .and_then(|asset_id| stereo_48k_sources.get(asset_id))
                else {
                    continue;
                };
                let gain =
                    (db_to_linear(clip.volume_db) * track_gain * linked_video_gain).clamp(0.0, 4.0);
                if gain <= AUDIBLE_GAIN {
                    continue;
                }

                let abuts_prev = clip.adjust.whip_entry
                    || track.clips.iter().any(|other| {
                        other.id != clip.id
                            && !other.audio_muted
                            && other.end_us().abs_diff(clip.timeline_start_us)
                                <= CUT_TOUCH_TOLERANCE_US
                    });
                let abuts_next = clip.adjust.whip_exit
                    || track.clips.iter().any(|other| {
                        other.id != clip.id
                            && !other.audio_muted
                            && other.timeline_start_us.abs_diff(clip.end_us())
                                <= CUT_TOUCH_TOLERANCE_US
                    });

                let is_bgm_track_clip = project.audio_sync.uses_track_clips
                    && primary_audio_track.is_some_and(|t| t.id == track.id)
                    && clip.asset_id == project.audio_sync.bgm_asset_id
                    && !clip.id.ends_with("-audio");
                if is_bgm_track_clip && project.audio_sync.muted {
                    continue;
                }
                let clip_bus: &mut [f32] = if is_linked_game_audio {
                    &mut self.game_bus
                } else if is_bgm_track_clip {
                    &mut self.bgm_bus
                } else {
                    mix.as_mut_slice()
                };
                let fade = ClipFade::new(
                    clip,
                    clip_start_frame,
                    clip_end_frame,
                    abuts_prev,
                    abuts_next,
                );
                let is_direct = !clip.velocity.enabled || clip.velocity.keyframes.is_empty();
                let dst_bus = if fade.is_some() {
                    self.fade_bus.clear();
                    self.fade_bus.resize(frames * 2, 0.0);
                    &mut self.fade_bus
                } else {
                    &mut *clip_bus
                };

                if is_direct {
                    mix_direct(
                        dst_bus,
                        src_pcm.as_ref(),
                        start_frame,
                        clip_start_frame,
                        clip_end_frame,
                        us_to_mix_frame(clip.source_in_us),
                        gain,
                    );
                } else {
                    with_retimer(&mut self.retimers, clip, |retimer| {
                        retimer.mix_into(
                            dst_bus,
                            src_pcm.as_ref(),
                            start_frame,
                            clip_start_frame,
                            clip_end_frame,
                            gain,
                        );
                    });
                }
                if let Some(fade) = &fade {
                    for (index, (out, faded)) in clip_bus
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(self.fade_bus.as_chunks::<2>().0.iter())
                        .enumerate()
                    {
                        let level = fade.gain_at(start_frame + index as u64);
                        out[0] += faded[0] * level;
                        out[1] += faded[1] * level;
                    }
                }
                if is_direct {
                    continue;
                }

                for pin in &clip.beat_pins {
                    let is_shot = clip
                        .anchors
                        .iter()
                        .find(|a| a.id == pin.anchor_id)
                        .is_none_or(|a| {
                            matches!(a.role, AnchorRole::KillImpact | AnchorRole::ShotFired)
                        });
                    if is_shot {
                        let tl_hit_us = clip.timeline_start_us.saturating_add(pin.local_time_us);
                        mix_native_pitch_transient(
                            mix,
                            src_pcm.as_ref(),
                            start_frame,
                            tl_hit_us,
                            pin.source_time_us,
                            fade.map_or(gain, |fade| {
                                gain * fade.gain_at(us_to_mix_frame(tl_hit_us))
                            }),
                        );
                    }
                }
            }
        }

        let sfx_gain = if project.audio_sync.sfx_punch_gain.is_finite() {
            project.audio_sync.sfx_punch_gain.clamp(0.0, 1.5)
        } else {
            0.0
        };
        if sfx_gain > AUDIBLE_GAIN {
            mix_procedural_sfx_layer(
                project,
                mix,
                start_frame,
                sfx_gain,
                &mut self.sub_events,
                &mut self.whoosh_events,
            );
        }

        for curve in &project.audio_sync.filter_curves {
            if !curve.enabled {
                continue;
            }
            match curve.target {
                AudioFilterTarget::BgmBus => {
                    if !self.filter_states.contains_key(&curve.id) {
                        self.filter_states
                            .insert(curve.id.clone(), StereoSvfState::default());
                    }
                    if let Some(st) = self.filter_states.get_mut(&curve.id) {
                        st.process_block(&mut self.bgm_bus, start_frame, curve);
                    }
                }
                AudioFilterTarget::GameAudioBus => {
                    if !self.filter_states.contains_key(&curve.id) {
                        self.filter_states
                            .insert(curve.id.clone(), StereoSvfState::default());
                    }
                    if let Some(st) = self.filter_states.get_mut(&curve.id) {
                        st.process_block(&mut self.game_bus, start_frame, curve);
                    }
                }
                _ => {}
            }
        }

        for i in 0..mix.len() {
            mix[i] += self.bgm_bus[i] + self.game_bus[i];
        }

        for curve in &project.audio_sync.filter_curves {
            if curve.enabled && curve.target == AudioFilterTarget::MasterBus {
                if !self.filter_states.contains_key(&curve.id) {
                    self.filter_states
                        .insert(curve.id.clone(), StereoSvfState::default());
                }
                if let Some(st) = self.filter_states.get_mut(&curve.id) {
                    st.process_block(mix, start_frame, curve);
                }
            }
        }

        if self.filter_states.len() > 64 {
            self.filter_states
                .retain(|id, _| project.audio_sync.filter_curves.iter().any(|c| c.id == *id));
        }

        self.is_overloaded |= mix.iter().any(|sample| sample.abs() > LIMIT_CEILING);
        for sample in mix.iter_mut() {
            *sample = if sample.is_finite() {
                soft_limit(*sample)
            } else {
                0.0
            };
        }
    }
}

pub fn mix_procedural_impact_sub_drop(
    mix: &mut [f32],
    window_start_frame: u64,
    tl_hit_us: TimeUs,
    gain: f32,
) {
    let dur_frames = us_to_mix_frame(140_000).max(1);
    let tl_start = us_to_mix_frame(tl_hit_us);
    let tl_end = tl_start.saturating_add(dur_frames);
    let win_end = window_start_frame.saturating_add((mix.len() / 2) as u64);
    let from = window_start_frame.max(tl_start);
    let to = win_end.min(tl_end);
    if to <= from || !gain.is_finite() || gain <= AUDIBLE_GAIN {
        return;
    }
    let dur_s = 0.140f32;
    let f0 = 68.0f32;
    let f1 = 36.0f32;
    let k = (f1 / f0).ln() / dur_s;
    let sr = MIX_SAMPLE_RATE as f32;
    for frame in from..to {
        let t = (frame - tl_start) as f32 / sr;
        let phase = TAU * f0 * ((k * t).exp() - 1.0) / k;
        let attack = if t < 0.003 {
            (t / 0.003 * PI * 0.5).sin()
        } else {
            1.0
        };
        let tail = if t > 0.110 {
            let u = ((t - 0.110) / 0.030).clamp(0.0, 1.0);
            0.5 * (1.0 + (PI * u).cos())
        } else {
            1.0
        };
        let env = attack * (-16.0 * t).exp() * tail;
        let sample = phase.sin() * env * gain * 0.42;
        let dst = (frame - window_start_frame) as usize * 2;
        mix[dst] += sample;
        mix[dst + 1] += sample;
    }
}

pub fn mix_procedural_whip_whoosh(
    mix: &mut [f32],
    window_start_frame: u64,
    tl_center_us: TimeUs,
    gain: f32,
) {
    const FORMANT_FREQS: [f32; 12] = [
        340.0, 470.0, 620.0, 810.0, 1030.0, 1280.0, 1540.0, 1810.0, 2090.0, 2380.0, 2650.0, 2940.0,
    ];
    let dur_frames = us_to_mix_frame(160_000).max(2);
    let half = dur_frames / 2;
    let center = us_to_mix_frame(tl_center_us);
    let tl_start = center.saturating_sub(half);
    let tl_end = tl_start.saturating_add(dur_frames);
    let win_end = window_start_frame.saturating_add((mix.len() / 2) as u64);
    let from = window_start_frame.max(tl_start);
    let to = win_end.min(tl_end);
    if to <= from || !gain.is_finite() || gain <= AUDIBLE_GAIN {
        return;
    }
    let sr = MIX_SAMPLE_RATE as f32;
    let dur_f = dur_frames as f32;
    for frame in from..to {
        let rel = (frame - tl_start) as f32;
        let u = (rel / dur_f).clamp(0.0, 1.0);
        let fc = if u <= 0.45 {
            let a = u / 0.45;
            350.0 + (2400.0 - 350.0) * a * a
        } else {
            let a = (u - 0.45) / 0.55;
            2400.0 - (2400.0 - 500.0) * a
        };
        let bw = (fc * 0.42).max(180.0);
        let t = rel / sr;
        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        for (idx, &fk) in FORMANT_FREQS.iter().enumerate() {
            let d = (fk - fc) / bw;
            let bp = (-0.5 * d * d).exp();
            if bp < 0.02 {
                continue;
            }
            let jitter = ((idx as f32) * 0.754_877_7) % 1.0;
            let ph_l = TAU * fk * t + jitter * TAU;
            let ph_r = ph_l + 0.73 + (idx as f32) * 0.31;
            sum_l += ph_l.sin() * bp;
            sum_r += ph_r.sin() * bp;
        }
        let env = (PI * u).sin().max(0.0).powf(1.5);
        let scale = env * gain * 0.085;
        let dst = (frame - window_start_frame) as usize * 2;
        mix[dst] += sum_l * scale;
        mix[dst + 1] += sum_r * scale;
    }
}

fn mix_procedural_sfx_layer(
    project: &ProjectSchema,
    mix: &mut [f32],
    window_start_frame: u64,
    sfx_gain: f32,
    sub_events: &mut Vec<TimeUs>,
    whoosh_events: &mut Vec<TimeUs>,
) {
    let has_solo = project.tracks.iter().any(|t| t.solo);
    sub_events.clear();
    whoosh_events.clear();

    for track in &project.tracks {
        if track.kind != TrackKind::Video || track.muted || track.audio_muted {
            continue;
        }
        if has_solo && !track.solo {
            continue;
        }
        for clip in &track.clips {
            if clip.muted || clip.audio_muted {
                continue;
            }
            let clip_intensity = if clip.adjust.impact_intensity > 0.001 {
                clip.adjust.impact_intensity.clamp(0.0, 1.0)
            } else if !clip.beat_pins.is_empty() || clip.adjust.whip_entry || clip.adjust.whip_exit
            {
                0.75
            } else {
                0.0
            };
            if clip_intensity <= 0.001 {
                continue;
            }
            for pin in &clip.beat_pins {
                let is_kill = clip
                    .anchors
                    .iter()
                    .find(|a| a.id == pin.anchor_id)
                    .is_none_or(|a| {
                        matches!(a.role, AnchorRole::KillImpact | AnchorRole::ShotFired)
                    });
                if is_kill {
                    let t = clip.timeline_start_us.saturating_add(pin.local_time_us);
                    if !sub_events.iter().any(|&e| e.abs_diff(t) < 80_000) {
                        sub_events.push(t);
                    }
                }
            }
            if clip.adjust.whip_entry {
                let t = clip.timeline_start_us;
                if !whoosh_events.iter().any(|&e| e.abs_diff(t) < 180_000) {
                    whoosh_events.push(t);
                }
            }
            if clip.adjust.whip_exit {
                let t = clip.end_us();
                if !whoosh_events.iter().any(|&e| e.abs_diff(t) < 180_000) {
                    whoosh_events.push(t);
                }
            }
        }
    }

    for &t in sub_events.iter() {
        mix_procedural_impact_sub_drop(mix, window_start_frame, t, sfx_gain);
    }
    for &t in whoosh_events.iter() {
        mix_procedural_whip_whoosh(mix, window_start_frame, t, sfx_gain);
    }
}

fn with_retimer(
    retimers: &mut HashMap<EntityId, ClipRetimer>,
    clip: &Clip,
    run: impl FnOnce(&mut ClipRetimer),
) {
    if let Some(retimer) = retimers.get_mut(&clip.id) {
        if !retimer.matches(clip) {
            *retimer = ClipRetimer::new(clip);
        }
        run(retimer);
        return;
    }
    if retimers.len() >= MAX_CACHED_RETIMERS {
        retimers.clear();
    }
    let retimer = retimers
        .entry(clip.id.clone())
        .or_insert_with(|| ClipRetimer::new(clip));
    run(retimer);
}

fn mix_native_pitch_transient(
    mix: &mut [f32],
    src_pcm: &[f32],
    window_start_frame: u64,
    tl_hit_us: TimeUs,
    src_hit_us: TimeUs,
    gain: f32,
) {
    let pre_frames = us_to_mix_frame(6_000);
    let post_frames = us_to_mix_frame(160_000);
    let tl_center = us_to_mix_frame(tl_hit_us);
    let src_center = us_to_mix_frame(src_hit_us);
    let tl_start = tl_center.saturating_sub(pre_frames);
    let tl_end = tl_center.saturating_add(post_frames);
    let win_end = window_start_frame.saturating_add((mix.len() / 2) as u64);
    let from = window_start_frame.max(tl_start);
    let to = win_end.min(tl_end);
    if to <= from {
        return;
    }
    let src_start = src_center.saturating_sub(pre_frames);
    for frame in from..to {
        let rel = frame - tl_start;
        let env = if rel < pre_frames {
            (rel as f32) / pre_frames.max(1) as f32
        } else {
            let decay_t = (rel - pre_frames) as f32 / post_frames.max(1) as f32;
            (-3.2 * decay_t).exp()
        };
        let src_pos = i64::try_from(src_start.saturating_add(rel)).unwrap_or(i64::MAX);
        let (sl, sr) = stereo_at(src_pcm, src_pos);
        let dst = (frame - window_start_frame) as usize * 2;
        mix[dst] += sl * gain * env * 0.85;
        mix[dst + 1] += sr * gain * env * 0.85;
    }
}

fn mix_direct(
    mix: &mut [f32],
    src_pcm: &[f32],
    window_start_frame: u64,
    clip_start_frame: u64,
    clip_end_frame: u64,
    source_in_frame: u64,
    gain: f32,
) {
    let window_end_frame = window_start_frame.saturating_add((mix.len() / 2) as u64);
    let from = window_start_frame.max(clip_start_frame);
    let to = window_end_frame.min(clip_end_frame);
    if to <= from {
        return;
    }
    let Some(src_from) = usize::try_from(source_in_frame.saturating_add(from - clip_start_frame))
        .ok()
        .and_then(|f| f.checked_mul(2))
    else {
        return;
    };
    let Some(src) = src_pcm.get(src_from..) else {
        return;
    };
    let out_from = (from - window_start_frame) as usize * 2;
    let out_to = (to - window_start_frame) as usize * 2;
    for (dst, &sample) in mix[out_from..out_to].iter_mut().zip(src) {
        *dst += sample * gain;
    }
}

pub const SLOWMO_ATTACK_HOLD_US: TimeUs = 50_000;
const SLOWMO_ATTACK_RAMP_US: TimeUs = 40_000;
const SLOWMO_LPF_OPEN_HZ: f32 = 18_000.0;
const SLOWMO_LPF_DARK_HZ: f32 = 950.0;

pub fn slowmo_audio_mask(speed: f32, since_pin_us: Option<TimeUs>) -> (f32, f32) {
    if !speed.is_finite() {
        return (1.0, SLOWMO_LPF_OPEN_HZ);
    }
    let raw = ((0.50 - speed) / (0.50 - 0.20)).clamp(0.0, 1.0);
    let speed_mask = raw * raw * (3.0 - 2.0 * raw);
    let attack_ramp = match since_pin_us {
        Some(dt) if dt <= SLOWMO_ATTACK_HOLD_US => 0.0,
        Some(dt) if dt < SLOWMO_ATTACK_HOLD_US + SLOWMO_ATTACK_RAMP_US => {
            let u = (dt - SLOWMO_ATTACK_HOLD_US) as f32 / SLOWMO_ATTACK_RAMP_US as f32;
            u * u * (3.0 - 2.0 * u)
        }
        _ => 1.0,
    };
    let mask = speed_mask * attack_ramp;
    let gain_scale = 1.0 - 0.76 * mask;
    let cutoff_hz = SLOWMO_LPF_OPEN_HZ * (SLOWMO_LPF_DARK_HZ / SLOWMO_LPF_OPEN_HZ).powf(mask);
    (gain_scale, cutoff_hz)
}

struct ClipRetimer {
    velocity: VelocityConfig,
    duration_us: TimeUs,
    source_in_us: TimeUs,
    pin_times_us: Vec<TimeUs>,
    lut: VelocityTimeLut,
    grain_centers: HashMap<u64, i64>,
    lpf_state: [f32; 2],
    last_local_frame: u64,
}

impl ClipRetimer {
    fn new(clip: &Clip) -> Self {
        let mut pin_times_us: Vec<TimeUs> =
            clip.beat_pins.iter().map(|p| p.local_time_us).collect();
        pin_times_us.sort_unstable();
        Self {
            velocity: clip.velocity.clone(),
            duration_us: clip.duration_us,
            source_in_us: clip.source_in_us,
            pin_times_us,
            lut: VelocityTimeLut::build(
                &clip.velocity,
                clip.duration_us,
                clip.source_in_us,
                Rational::default(),
            ),
            grain_centers: HashMap::new(),
            lpf_state: [0.0; 2],
            last_local_frame: u64::MAX,
        }
    }

    fn matches(&self, clip: &Clip) -> bool {
        if self.duration_us != clip.duration_us
            || self.source_in_us != clip.source_in_us
            || self.velocity != clip.velocity
            || self.pin_times_us.len() != clip.beat_pins.len()
        {
            return false;
        }
        if self
            .pin_times_us
            .iter()
            .zip(&clip.beat_pins)
            .all(|(a, b)| *a == b.local_time_us)
        {
            return true;
        }
        self.pin_times_us.iter().all(|&t| {
            self.pin_times_us.iter().filter(|&&x| x == t).count()
                == clip
                    .beat_pins
                    .iter()
                    .filter(|p| p.local_time_us == t)
                    .count()
        })
    }

    fn since_preceding_pin_us(&self, local_us: TimeUs) -> Option<TimeUs> {
        let idx = self.pin_times_us.partition_point(|&t| t <= local_us);
        idx.checked_sub(1).map(|i| local_us - self.pin_times_us[i])
    }

    fn slowmo_envelope_at(&self, local_frame: u64) -> (f32, f32) {
        let local_us = mix_frame_to_us(local_frame);
        let speed = self.lut.sample(local_us).instant_speed;
        let since_pin = self.since_preceding_pin_us(local_us);
        slowmo_audio_mask(speed, since_pin)
    }

    fn filter_sample(&mut self, l: f32, r: f32, cutoff_hz: f32) -> (f32, f32) {
        let l = if l.is_finite() { l } else { 0.0 };
        let r = if r.is_finite() { r } else { 0.0 };
        if !self.lpf_state[0].is_finite() || !self.lpf_state[1].is_finite() {
            self.lpf_state = [0.0; 2];
        }
        if !cutoff_hz.is_finite() || cutoff_hz >= SLOWMO_LPF_OPEN_HZ - 10.0 {
            self.lpf_state = [l, r];
            return (l, r);
        }
        let alpha = (1.0
            - (-std::f32::consts::TAU * cutoff_hz.max(20.0) / MIX_SAMPLE_RATE as f32).exp())
        .clamp(0.01, 1.0);
        self.lpf_state[0] += alpha * (l - self.lpf_state[0]);
        self.lpf_state[1] += alpha * (r - self.lpf_state[1]);
        (self.lpf_state[0], self.lpf_state[1])
    }

    fn source_frame_at(&self, local_frame: u64) -> f64 {
        let frames_to_us = US_PER_SECOND as f64 / f64::from(MIX_SAMPLE_RATE);
        self.lut.source_time_at(local_frame as f64 * frames_to_us) / frames_to_us
    }

    fn mix_into(
        &mut self,
        mix: &mut [f32],
        src_pcm: &[f32],
        window_start_frame: u64,
        clip_start_frame: u64,
        clip_end_frame: u64,
        gain: f32,
    ) {
        if self.lut.is_unity() {
            mix_direct(
                mix,
                src_pcm,
                window_start_frame,
                clip_start_frame,
                clip_end_frame,
                us_to_mix_frame(self.source_in_us),
                gain,
            );
            return;
        }
        let window_end_frame = window_start_frame.saturating_add((mix.len() / 2) as u64);
        let from = window_start_frame.max(clip_start_frame);
        let to = window_end_frame.min(clip_end_frame);
        if to <= from {
            return;
        }
        let out_from = (from - window_start_frame) as usize * 2;
        let out_to = (to - window_start_frame) as usize * 2;
        let out = &mut mix[out_from..out_to];
        let local_from = from - clip_start_frame;
        if self.last_local_frame != local_from {
            self.lpf_state = [0.0; 2];
        }
        if self.velocity.preserve_audio_pitch {
            self.mix_pitch_preserved(out, src_pcm, local_from, gain);
        } else {
            self.mix_varispeed(out, src_pcm, local_from, gain);
        }
        self.last_local_frame = local_from.saturating_add((out.len() / 2) as u64);
    }

    fn mix_pitch_preserved(&mut self, out: &mut [f32], src: &[f32], local_from: u64, gain: f32) {
        let hop = GRAIN_HOP as u64;
        let frames = (out.len() / 2) as u64;
        let end_local = local_from.saturating_add(frames);
        let mut local = local_from;
        while local < end_local {
            let grain = local / hop;
            let run_end = grain.saturating_add(1).saturating_mul(hop).min(end_local);
            let fading_out = self.grain_center(src, grain);
            let fading_in = self.grain_center(src, grain + 1);
            let (mut duck_gain, mut cutoff_hz) = self.slowmo_envelope_at(local & !63);
            for frame in local..run_end {
                if (frame & 63) == 0 && frame != local {
                    (duck_gain, cutoff_hz) = self.slowmo_envelope_at(frame);
                }
                let within = (frame - grain * hop) as usize;
                let weight_in = GRAIN_WINDOW[within];
                let weight_out = GRAIN_WINDOW[within + GRAIN_HOP];
                let (al, ar) = stereo_at(src, fading_out + within as i64);
                let (bl, br) = stereo_at(src, fading_in + within as i64 - GRAIN_HOP as i64);
                let (fl, fr) = self.filter_sample(
                    al * weight_out + bl * weight_in,
                    ar * weight_out + br * weight_in,
                    cutoff_hz,
                );
                let dst = (frame - local_from) as usize * 2;
                let g = gain * duck_gain;
                out[dst] += fl * g;
                out[dst + 1] += fr * g;
            }
            local = run_end;
        }
    }

    fn grain_center(&mut self, src: &[f32], grain: u64) -> i64 {
        if let Some(&center) = self.grain_centers.get(&grain) {
            return center;
        }
        let ideal = self.source_frame_at(grain * GRAIN_HOP as u64).round() as i64;
        let center = match grain
            .checked_sub(1)
            .and_then(|previous| self.grain_centers.get(&previous))
        {
            None => ideal,
            Some(&previous) => {
                let natural = previous + GRAIN_HOP as i64;
                if (natural - ideal).abs() <= GRAIN_SEARCH_RADIUS {
                    natural
                } else {
                    best_aligned_center(src, previous, ideal)
                }
            }
        };
        if self.grain_centers.len() >= 8_192 {
            let prev = grain
                .checked_sub(1)
                .and_then(|previous| self.grain_centers.get(&previous).copied());
            self.grain_centers.clear();
            if let (Some(previous), Some(value)) = (grain.checked_sub(1), prev) {
                self.grain_centers.insert(previous, value);
            }
        }
        self.grain_centers.insert(grain, center);
        center
    }

    fn mix_varispeed(&mut self, out: &mut [f32], src: &[f32], local_from: u64, gain: f32) {
        let frames = (out.len() / 2) as u64;
        let end_local = local_from.saturating_add(frames);
        let mut local = local_from;
        while local < end_local {
            let block = (local / VARISPEED_BLOCK).saturating_mul(VARISPEED_BLOCK);
            let run_end = block.saturating_add(VARISPEED_BLOCK).min(end_local);
            let start = self.source_frame_at(block);
            let step = (self.source_frame_at(block.saturating_add(VARISPEED_BLOCK)) - start)
                / VARISPEED_BLOCK as f64;
            let (duck_gain, cutoff_hz) = self.slowmo_envelope_at(block);
            let g = gain * duck_gain;
            for frame in local..run_end {
                let position = start + (frame - block) as f64 * step;
                let base = position.floor();
                let t = (position - base) as f32;
                let base = base as i64;
                let p0 = stereo_at(src, base - 1);
                let p1 = stereo_at(src, base);
                let p2 = stereo_at(src, base + 1);
                let p3 = stereo_at(src, base + 2);
                let (fl, fr) = self.filter_sample(
                    hermite(p0.0, p1.0, p2.0, p3.0, t),
                    hermite(p0.1, p1.1, p2.1, p3.1, t),
                    cutoff_hz,
                );
                let dst = (frame - local_from) as usize * 2;
                out[dst] += fl * g;
                out[dst + 1] += fr * g;
            }
            local = run_end;
        }
    }
}

fn best_aligned_center(src: &[f32], previous: i64, ideal: i64) -> i64 {
    const SEARCH_SPAN: usize = 2 * GRAIN_SEARCH_RADIUS as usize + GRAIN_HOP + 1;
    let hop = GRAIN_HOP as i64;
    let mut reference = [0.0f32; GRAIN_HOP];
    for (i, slot) in reference.iter_mut().enumerate() {
        let (l, r) = stereo_at(src, previous.saturating_add(i as i64));
        *slot = l + r;
    }
    let search_from = ideal
        .saturating_sub(GRAIN_SEARCH_RADIUS)
        .saturating_sub(hop);
    let mut candidates = [0.0f32; SEARCH_SPAN];
    for (i, slot) in candidates.iter_mut().enumerate() {
        let (l, r) = stereo_at(src, search_from.saturating_add(i as i64));
        *slot = l + r;
    }
    let score = |shift: usize, stride: usize| -> f32 {
        let mut correlation = 0.0f32;
        let mut energy = 1e-6f32;
        for (a, b) in reference
            .iter()
            .step_by(stride)
            .zip(candidates[shift..].iter().step_by(stride))
        {
            correlation += a * b;
            energy += b * b;
        }
        correlation / energy.sqrt()
    };
    let last_shift = 2 * GRAIN_SEARCH_RADIUS as usize;
    let centered = GRAIN_SEARCH_RADIUS as usize;
    let pick = |best: (usize, f32), shift: usize, stride: usize| {
        let value = score(shift, stride);
        if value > best.1 { (shift, value) } else { best }
    };
    let coarse = (0..=last_shift)
        .step_by(2)
        .fold((centered, score(centered, 2)), |best, shift| {
            pick(best, shift, 2)
        })
        .0;
    let refined = (coarse.saturating_sub(1)..=(coarse + 1).min(last_shift))
        .fold((coarse, score(coarse, 1)), |best, shift| {
            pick(best, shift, 1)
        })
        .0;
    search_from
        .saturating_add(hop)
        .saturating_add(refined as i64)
}

#[inline]
fn stereo_at(src: &[f32], frame: i64) -> (f32, f32) {
    let Some(idx) = usize::try_from(frame).ok().and_then(|f| f.checked_mul(2)) else {
        return (0.0, 0.0);
    };
    let Some(end) = idx.checked_add(2) else {
        return (0.0, 0.0);
    };
    match src.get(idx..end) {
        Some(pair) => (pair[0], pair[1]),
        None => (0.0, 0.0),
    }
}

#[inline]
fn hermite(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (p2 - p0);
    let c2 = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
    let c3 = 0.5 * (p3 - p0) + 1.5 * (p1 - p2);
    ((c3 * t + c2) * t + c1) * t + p1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extreme_frame_indices_never_overflow_in_mixer_helpers() {
        assert_eq!(mix_frame_to_us(u64::MAX), TimeUs::MAX);
        assert_eq!(stereo_at(&[0.5, -0.5, 0.25, -0.25], i64::MAX), (0.0, 0.0));
        assert_eq!(stereo_at(&[0.5, -0.5], i64::MIN), (0.0, 0.0));
        let mut mix = vec![0.0f32; 8];
        mix_direct(&mut mix, &[1.0; 8], 0, 0, 4, u64::MAX, 1.0);
        assert_eq!(mix, vec![0.0; 8]);
        let _ = best_aligned_center(&[0.25; 16], i64::MIN, i64::MIN);
        let _ = best_aligned_center(&[0.25; 16], i64::MAX, i64::MAX);

        let pin = |local_time_us| vel_schema::BeatPin {
            id: "p".to_string(),
            anchor_id: "a".to_string(),
            beat_marker_id: None,
            local_time_us,
            source_time_us: local_time_us,
            style: vel_schema::VelocityStyleTemplate::default(),
            locked: true,
        };
        let mut clip = Clip {
            id: "c1".to_string(),
            asset_id: None,
            name: "c1".to_string(),
            timeline_start_us: 0,
            duration_us: 1_000_000,
            source_in_us: 0,
            velocity: VelocityConfig::default(),
            motion_blur: Default::default(),
            effects: Vec::new(),
            volume_db: 0.0,
            muted: false,
            audio_muted: false,
            opacity: 1.0,
            blend_mode: Default::default(),
            markers: Vec::new(),
            anchors: Vec::new(),
            beat_pins: vec![pin(100_000), pin(100_000)],
            connected_to_beat_id: None,
            adjust: Default::default(),
        };
        let retimer = ClipRetimer::new(&clip);
        assert!(retimer.matches(&clip));
        clip.beat_pins = vec![pin(100_000), pin(200_000)];
        assert!(!retimer.matches(&clip));
    }
}
