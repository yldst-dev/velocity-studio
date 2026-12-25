use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rtrb::{Consumer, Producer, RingBuffer};
use vel_schema::AudioOutputDeviceInfo;

use crate::MasterAudioClock;
use crate::meter::AudioMeter;
use crate::mixer::soft_limit;

pub type DeviceEventHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedOutputInfo {
    pub device_id: Option<String>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub hardware_active: bool,
    pub used_fallback_default: bool,
}

impl OpenedOutputInfo {
    pub fn offline(sample_rate: u32, channels: u16) -> Self {
        Self {
            device_id: None,
            device_name: "No Audio Output Device".to_string(),
            sample_rate,
            channels,
            hardware_active: false,
            used_fallback_default: false,
        }
    }
}

pub fn list_output_devices() -> Vec<AudioOutputDeviceInfo> {
    let host = cpal::default_host();
    let default_id = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());

    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for dev in devices {
        let Ok(dev_id) = dev.id() else {
            continue;
        };
        let id_str = dev_id.to_string();
        let name = dev.to_string();
        let (sample_rate, channels) = dev
            .default_output_config()
            .map(|cfg| (cfg.sample_rate(), cfg.channels()))
            .unwrap_or((48_000, 2));
        let is_default = default_id.as_deref() == Some(id_str.as_str());
        out.push(AudioOutputDeviceInfo {
            id: id_str,
            name,
            is_default,
            sample_rate,
            channels,
        });
    }

    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

pub fn default_output_device_id() -> Option<(String, String)> {
    let host = cpal::default_host();
    let dev = host.default_output_device()?;
    let id = dev.id().ok()?.to_string();
    let name = dev.to_string();
    Some((id, name))
}

pub fn has_output_device_id(target_id: &str) -> bool {
    let host = cpal::default_host();
    if let Ok(parsed) = cpal::DeviceId::from_str(target_id)
        && host.device_by_id(&parsed).is_some()
    {
        return true;
    }
    let Ok(devices) = host.output_devices() else {
        return false;
    };
    for dev in devices {
        if let Ok(id) = dev.id()
            && id.to_string() == target_id
        {
            return true;
        }
    }
    false
}

#[inline]
fn limit_boosted(sample: f32, master_gain: f32) -> f32 {
    if !sample.is_finite() {
        0.0
    } else if master_gain > 1.0 {
        soft_limit(sample)
    } else {
        sample
    }
}

pub struct ResamplingOutputStage {
    input_rate: u32,
    output_rate: u32,
    output_channels: usize,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    curr_l: f32,
    curr_r: f32,
    primed: bool,
    smoothed_gain: Option<f32>,
}

impl ResamplingOutputStage {
    pub fn new(input_rate: u32, output_rate: u32, output_channels: u16) -> Self {
        Self {
            input_rate: input_rate.max(1),
            output_rate: output_rate.max(1),
            output_channels: usize::from(output_channels.max(1)),
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            curr_l: 0.0,
            curr_r: 0.0,
            primed: false,
            smoothed_gain: None,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.curr_l = 0.0;
        self.curr_r = 0.0;
        self.primed = false;
        self.smoothed_gain = None;
    }

    pub fn render_block(
        &mut self,
        cons: &mut Consumer<f32>,
        out: &mut [f32],
        master_gain: f32,
        fade_in_frames: usize,
        last_out: &mut [f32; 8],
    ) -> u64 {
        let ch = self.output_channels;
        let frames = out.len() / ch;
        if frames == 0 {
            return 0;
        }
        let master_gain = if master_gain.is_finite() {
            master_gain.clamp(0.0, 2.0)
        } else {
            0.0
        };
        let step =
            (f64::from(self.input_rate) / f64::from(self.output_rate)).clamp(1.0 / 32.0, 32.0);
        let mut consumed_input_frames = 0u64;

        let pop_stereo = |c: &mut Consumer<f32>| -> (f32, f32) {
            let l = c.pop().unwrap_or(0.0);
            let r = c.pop().unwrap_or(0.0);
            (
                if l.is_finite() { l } else { 0.0 },
                if r.is_finite() { r } else { 0.0 },
            )
        };

        if !self.primed {
            let (l0, r0) = pop_stereo(cons);
            let (l1, r1) = pop_stereo(cons);
            self.prev_l = l0;
            self.prev_r = r0;
            self.curr_l = l1;
            self.curr_r = r1;
            self.phase = 0.0;
            self.primed = true;
            consumed_input_frames += 2;
        }

        let mut cur_gain = self.smoothed_gain.unwrap_or(master_gain);
        let smooth_alpha = (1.0 / (self.output_rate as f32 * 0.0025).max(1.0)).clamp(0.002, 0.25);

        for f in 0..frames {
            while self.phase >= 1.0 {
                self.prev_l = self.curr_l;
                self.prev_r = self.curr_r;
                let (nl, nr) = pop_stereo(cons);
                self.curr_l = nl;
                self.curr_r = nr;
                self.phase -= 1.0;
                consumed_input_frames += 1;
            }
            cur_gain += (master_gain - cur_gain) * smooth_alpha;
            let frac = self.phase as f32;
            let env = if f < fade_in_frames {
                (f + 1) as f32 / fade_in_frames as f32
            } else {
                1.0
            };
            let raw_l = (self.prev_l + (self.curr_l - self.prev_l) * frac) * cur_gain * env;
            let raw_r = (self.prev_r + (self.curr_r - self.prev_r) * frac) * cur_gain * env;
            let sl = limit_boosted(raw_l, cur_gain);
            let sr = limit_boosted(raw_r, cur_gain);

            let base = f * ch;
            if ch == 1 {
                let mono = 0.5 * (sl + sr);
                out[base] = mono;
                last_out[0] = mono;
            } else {
                out[base] = sl;
                out[base + 1] = sr;
                last_out[0] = sl;
                last_out[1] = sr;
                for c in 2..ch {
                    out[base + c] = 0.0;
                    if c < last_out.len() {
                        last_out[c] = 0.0;
                    }
                }
            }

            self.phase += step;
        }

        self.smoothed_gain = Some(cur_gain);
        consumed_input_frames
    }
}

pub struct AudioPlaybackEngine {
    pub clock: Arc<MasterAudioClock>,
    pub playing: Arc<AtomicBool>,
    pub scrub_audio_active: Arc<AtomicBool>,
    pub master_muted: Arc<AtomicBool>,
    pub master_gain_bits: Arc<AtomicU32>,
    pub meter: Arc<AudioMeter>,
    input_sample_rate: u32,
    input_channels: u16,
    capacity_samples: usize,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    route_changed: Arc<AtomicBool>,
    stream_lost: Arc<AtomicBool>,
    device_event_hook: Option<DeviceEventHook>,
    active_output: OpenedOutputInfo,
    pub producer: Producer<f32>,
    _stream: Option<cpal::Stream>,
}

impl AudioPlaybackEngine {
    pub fn create_with_ring(sample_rate: u32, channels: u16, capacity_samples: usize) -> Self {
        let clock = Arc::new(MasterAudioClock::new(sample_rate));
        let playing = Arc::new(AtomicBool::new(false));
        Self::create_with_shared(clock, playing, sample_rate, channels, capacity_samples)
    }

    pub fn create_with_clock(
        clock: Arc<MasterAudioClock>,
        sample_rate: u32,
        channels: u16,
        capacity_samples: usize,
    ) -> Self {
        let playing = Arc::new(AtomicBool::new(false));
        Self::create_with_shared(clock, playing, sample_rate, channels, capacity_samples)
    }

    pub fn create_with_shared(
        clock: Arc<MasterAudioClock>,
        playing: Arc<AtomicBool>,
        sample_rate: u32,
        channels: u16,
        capacity_samples: usize,
    ) -> Self {
        let master_muted = Arc::new(AtomicBool::new(false));
        let master_gain_bits = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        Self::create_with_controls(
            clock,
            playing,
            master_muted,
            master_gain_bits,
            sample_rate,
            channels,
            capacity_samples,
        )
    }

    pub fn create_with_controls(
        clock: Arc<MasterAudioClock>,
        playing: Arc<AtomicBool>,
        master_muted: Arc<AtomicBool>,
        master_gain_bits: Arc<AtomicU32>,
        sample_rate: u32,
        channels: u16,
        capacity_samples: usize,
    ) -> Self {
        Self::create_with_device(
            clock,
            playing,
            master_muted,
            master_gain_bits,
            AudioStreamSpec {
                sample_rate,
                channels,
                capacity_samples,
                preferred_device_id: None,
                device_event_hook: None,
            },
        )
    }

    pub fn create_with_device(
        clock: Arc<MasterAudioClock>,
        playing: Arc<AtomicBool>,
        master_muted: Arc<AtomicBool>,
        master_gain_bits: Arc<AtomicU32>,
        spec: AudioStreamSpec<'_>,
    ) -> Self {
        let cap = spec.capacity_samples.max(4096);
        let input_channels = spec.channels.max(1);
        let scrub_audio_active = Arc::new(AtomicBool::new(false));
        let flush_epoch = Arc::new(AtomicU64::new(0));
        let flush_ack = Arc::new(AtomicU64::new(0));
        let route_changed = Arc::new(AtomicBool::new(false));
        let stream_lost = Arc::new(AtomicBool::new(false));
        let meter = Arc::new(AudioMeter::default());

        let handles = AudioRingHandles {
            clock: Arc::clone(&clock),
            playing: Arc::clone(&playing),
            scrub_audio_active: Arc::clone(&scrub_audio_active),
            master_muted: Arc::clone(&master_muted),
            master_gain_bits: Arc::clone(&master_gain_bits),
            flush_epoch: Arc::clone(&flush_epoch),
            flush_ack: Arc::clone(&flush_ack),
            route_changed: Arc::clone(&route_changed),
            stream_lost: Arc::clone(&stream_lost),
            meter: Arc::clone(&meter),
            device_event_hook: spec.device_event_hook.clone(),
        };
        let (producer, stream, active_output) = open_cpal_with_ring(
            spec.sample_rate,
            input_channels,
            cap,
            spec.preferred_device_id,
            handles,
        );

        Self {
            clock,
            playing,
            scrub_audio_active,
            master_muted,
            master_gain_bits,
            meter,
            input_sample_rate: spec.sample_rate,
            input_channels,
            capacity_samples: cap,
            flush_epoch,
            flush_ack,
            route_changed,
            stream_lost,
            device_event_hook: spec.device_event_hook,
            active_output,
            producer,
            _stream: stream,
        }
    }

    pub fn rebuild_output(&mut self, preferred_device_id: Option<&str>) -> OpenedOutputInfo {
        let was_playing = self.playing.load(Ordering::Acquire);
        self.playing.store(false, Ordering::Release);
        self.scrub_audio_active.store(false, Ordering::Release);
        self._stream = None;

        self.flush_epoch.store(0, Ordering::Release);
        self.flush_ack.store(0, Ordering::Release);
        self.route_changed.store(false, Ordering::Release);
        self.stream_lost.store(false, Ordering::Release);

        let handles = AudioRingHandles {
            clock: Arc::clone(&self.clock),
            playing: Arc::clone(&self.playing),
            scrub_audio_active: Arc::clone(&self.scrub_audio_active),
            master_muted: Arc::clone(&self.master_muted),
            master_gain_bits: Arc::clone(&self.master_gain_bits),
            flush_epoch: Arc::clone(&self.flush_epoch),
            flush_ack: Arc::clone(&self.flush_ack),
            route_changed: Arc::clone(&self.route_changed),
            stream_lost: Arc::clone(&self.stream_lost),
            meter: Arc::clone(&self.meter),
            device_event_hook: self.device_event_hook.clone(),
        };
        let (producer, stream, info) = open_cpal_with_ring(
            self.input_sample_rate,
            self.input_channels,
            self.capacity_samples,
            preferred_device_id,
            handles,
        );

        self.producer = producer;
        self._stream = stream;
        self.active_output = info.clone();
        if was_playing && info.hardware_active {
            self.playing.store(true, Ordering::Release);
        }
        info
    }

    pub fn drop_hardware_stream(&mut self) -> OpenedOutputInfo {
        self.playing.store(false, Ordering::Release);
        self.scrub_audio_active.store(false, Ordering::Release);
        self._stream = None;
        self.route_changed.store(false, Ordering::Release);
        self.stream_lost.store(false, Ordering::Release);
        let (producer, _) = RingBuffer::<f32>::new(self.capacity_samples);
        self.producer = producer;
        self.active_output = OpenedOutputInfo::offline(self.input_sample_rate, self.input_channels);
        self.active_output.clone()
    }

    pub fn active_output(&self) -> &OpenedOutputInfo {
        &self.active_output
    }

    pub fn take_route_changed(&self) -> bool {
        self.route_changed.swap(false, Ordering::AcqRel)
    }

    pub fn take_stream_lost(&self) -> bool {
        self.stream_lost.swap(false, Ordering::AcqRel)
    }

    pub fn set_scrub_audio_active(&self, active: bool) {
        self.scrub_audio_active.store(active, Ordering::Release);
    }

    pub fn set_master_muted(&self, muted: bool) {
        self.master_muted.store(muted, Ordering::Release);
    }

    pub fn set_master_volume(&self, volume: f32) {
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.master_gain_bits
            .store(clamped.to_bits(), Ordering::Release);
    }

    pub fn has_hardware_output(&self) -> bool {
        self._stream.is_some()
    }

    pub fn push_interleaved(&mut self, samples: &[f32]) -> usize {
        let mut pushed = 0usize;
        for &s in samples {
            if self.producer.push(s).is_ok() {
                pushed += 1;
            } else {
                break;
            }
        }
        pushed
    }

    pub fn request_flush(&self) {
        self.flush_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn is_flush_complete(&self) -> bool {
        if self._stream.is_none() {
            return true;
        }
        self.flush_ack.load(Ordering::Acquire) == self.flush_epoch.load(Ordering::Acquire)
    }

    pub fn set_playing(&self, is_playing: bool) {
        self.playing.store(is_playing, Ordering::Release);
    }
}

fn resolve_target_device(
    host: &cpal::Host,
    preferred_device_id: Option<&str>,
) -> (Option<cpal::Device>, bool) {
    if let Some(pref) = preferred_device_id
        && !pref.trim().is_empty()
    {
        if let Ok(parsed) = cpal::DeviceId::from_str(pref)
            && let Some(dev) = host.device_by_id(&parsed)
        {
            return (Some(dev), false);
        }
        if let Ok(devices) = host.output_devices() {
            for dev in devices {
                if let Ok(id) = dev.id()
                    && id.to_string() == pref
                {
                    return (Some(dev), false);
                }
            }
        }
        return (host.default_output_device(), true);
    }
    (host.default_output_device(), false)
}

pub struct AudioStreamSpec<'a> {
    pub sample_rate: u32,
    pub channels: u16,
    pub capacity_samples: usize,
    pub preferred_device_id: Option<&'a str>,
    pub device_event_hook: Option<DeviceEventHook>,
}

struct AudioRingHandles {
    clock: Arc<MasterAudioClock>,
    playing: Arc<AtomicBool>,
    scrub_audio_active: Arc<AtomicBool>,
    master_muted: Arc<AtomicBool>,
    master_gain_bits: Arc<AtomicU32>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    route_changed: Arc<AtomicBool>,
    stream_lost: Arc<AtomicBool>,
    meter: Arc<AudioMeter>,
    device_event_hook: Option<DeviceEventHook>,
}

fn open_cpal_with_ring(
    input_sample_rate: u32,
    input_channels: u16,
    capacity_samples: usize,
    preferred_device_id: Option<&str>,
    handles: AudioRingHandles,
) -> (Producer<f32>, Option<cpal::Stream>, OpenedOutputInfo) {
    let AudioRingHandles {
        clock,
        playing,
        scrub_audio_active,
        master_muted,
        master_gain_bits,
        flush_epoch,
        flush_ack,
        route_changed,
        stream_lost,
        meter,
        device_event_hook,
    } = handles;
    let host = cpal::default_host();
    let (Some(device), used_fallback_default) = resolve_target_device(&host, preferred_device_id)
    else {
        let (producer, _) = RingBuffer::<f32>::new(capacity_samples);
        return (
            producer,
            None,
            OpenedOutputInfo::offline(input_sample_rate, input_channels),
        );
    };

    let dev_id = device.id().ok().map(|id| id.to_string());
    let dev_name = device.to_string();

    let mut candidates = vec![
        cpal::StreamConfig {
            channels: input_channels,
            sample_rate: input_sample_rate,
            buffer_size: cpal::BufferSize::Fixed(256),
        },
        cpal::StreamConfig {
            channels: input_channels,
            sample_rate: input_sample_rate,
            buffer_size: cpal::BufferSize::Default,
        },
    ];

    if let Ok(def_cfg) = device.default_output_config() {
        let def_ch = def_cfg.channels().max(1);
        let def_rate = def_cfg.sample_rate().max(8_000);
        if def_ch != input_channels || def_rate != input_sample_rate {
            candidates.push(cpal::StreamConfig {
                channels: def_ch,
                sample_rate: def_rate,
                buffer_size: cpal::BufferSize::Fixed(256),
            });
            candidates.push(cpal::StreamConfig {
                channels: def_ch,
                sample_rate: def_rate,
                buffer_size: cpal::BufferSize::Default,
            });
        }
    }

    for config in candidates {
        let out_rate = config.sample_rate;
        let out_channels = config.channels.max(1);
        let direct_fast_path = out_rate == input_sample_rate && out_channels == input_channels;

        let (producer, mut cons) = RingBuffer::<f32>::new(capacity_samples);
        let clock_c = Arc::clone(&clock);
        let playing_c = Arc::clone(&playing);
        let scrub_c = Arc::clone(&scrub_audio_active);
        let muted_c = Arc::clone(&master_muted);
        let gain_c = Arc::clone(&master_gain_bits);
        let flush_epoch_c = Arc::clone(&flush_epoch);
        let flush_ack_c = Arc::clone(&flush_ack);
        let route_changed_c = Arc::clone(&route_changed);
        let stream_lost_c = Arc::clone(&stream_lost);
        let meter_c = Arc::clone(&meter);
        let hook_c = device_event_hook.clone();

        let ch = usize::from(out_channels);
        let mut seen_flush = 0u64;
        let mut was_active = false;
        let mut smoothed_direct_gain: Option<f32> = None;
        let mut last_out = [0.0f32; 8];
        let mut resampler = ResamplingOutputStage::new(input_sample_rate, out_rate, out_channels);

        if let Ok(stream) = device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                let current_flush = flush_epoch_c.load(Ordering::Acquire);
                if current_flush != seen_flush {
                    while cons.pop().is_ok() {}
                    resampler.reset();
                    smoothed_direct_gain = None;
                    seen_flush = current_flush;
                    flush_ack_c.store(current_flush, Ordering::Release);
                }
                let is_playing = playing_c.load(Ordering::Acquire);
                let is_scrubbing_audio = !is_playing && scrub_c.load(Ordering::Acquire);
                let active_now = is_playing || is_scrubbing_audio;
                if !active_now {
                    meter_c.silence();
                    smoothed_direct_gain = None;
                    if was_active {
                        let frames = data.len() / ch;
                        let fade_frames = frames.clamp(1, 64);
                        for f in 0..frames {
                            let gain = if f < fade_frames {
                                1.0 - ((f + 1) as f32 / fade_frames as f32)
                            } else {
                                0.0
                            };
                            let base = f * ch;
                            for c in 0..ch {
                                let prev = if c < last_out.len() { last_out[c] } else { 0.0 };
                                data[base + c] = prev * gain;
                            }
                        }
                        last_out.fill(0.0);
                        was_active = false;
                    } else {
                        data.fill(0.0);
                    }
                    return;
                }
                let muted = muted_c.load(Ordering::Acquire);
                let raw_gain = f32::from_bits(gain_c.load(Ordering::Acquire));
                let master_gain = if muted || !raw_gain.is_finite() {
                    0.0
                } else {
                    raw_gain.clamp(0.0, 2.0)
                };
                let frames = data.len() / ch;
                let fade_in = if !was_active { frames.min(64) } else { 0 };

                let consumed_in_frames = if direct_fast_path {
                    let mut cur_gain = smoothed_direct_gain.unwrap_or(master_gain);
                    let smooth_alpha =
                        (1.0 / (out_rate as f32 * 0.0025).max(1.0)).clamp(0.002, 0.25);
                    for f in 0..frames {
                        cur_gain += (master_gain - cur_gain) * smooth_alpha;
                        let env = if f < fade_in {
                            (f + 1) as f32 / fade_in as f32
                        } else {
                            1.0
                        };
                        let base = f * ch;
                        for c in 0..ch {
                            let raw = cons.pop().unwrap_or(0.0) * cur_gain * env;
                            let s = limit_boosted(raw, cur_gain);
                            data[base + c] = s;
                            if c < last_out.len() {
                                last_out[c] = s;
                            }
                        }
                    }
                    smoothed_direct_gain = Some(cur_gain);
                    frames as u64
                } else {
                    resampler.render_block(&mut cons, data, master_gain, fade_in, &mut last_out)
                };

                was_active = true;
                meter_c.observe_block(data, ch, out_rate);
                if is_playing {
                    clock_c.advance_frames(consumed_in_frames);
                }
            },
            move |err| {
                match err.kind() {
                    cpal::ErrorKind::DeviceChanged => {
                        route_changed_c.store(true, Ordering::Release);
                    }
                    cpal::ErrorKind::DeviceNotAvailable
                    | cpal::ErrorKind::StreamInvalidated
                    | cpal::ErrorKind::HostUnavailable
                    | cpal::ErrorKind::DeviceBusy => {
                        stream_lost_c.store(true, Ordering::Release);
                    }
                    _ => {}
                }
                if let Some(hook) = &hook_c {
                    hook();
                }
            },
            None,
        ) && stream.play().is_ok()
        {
            return (
                producer,
                Some(stream),
                OpenedOutputInfo {
                    device_id: dev_id,
                    device_name: dev_name,
                    sample_rate: out_rate,
                    channels: out_channels,
                    hardware_active: true,
                    used_fallback_default,
                },
            );
        }
    }

    let (producer, _) = RingBuffer::<f32>::new(capacity_samples);
    (
        producer,
        None,
        OpenedOutputInfo::offline(input_sample_rate, input_channels),
    )
}
