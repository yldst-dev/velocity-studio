use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const RMS_WINDOW_SECONDS: f32 = 0.06;

#[derive(Debug, Default)]
pub struct AudioMeter {
    peak: [AtomicU32; 2],
    rms: [AtomicU32; 2],
    is_clipped: AtomicBool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterLevels {
    pub peak: [f32; 2],
    pub rms: [f32; 2],
    pub is_clipped: bool,
}

impl AudioMeter {
    pub fn observe_block(&self, interleaved: &[f32], channels: usize, sample_rate: u32) {
        let channels = channels.max(1);
        let frames = interleaved.len() / channels;
        if frames == 0 {
            return;
        }
        let blend =
            1.0 - (-(frames as f32) / (sample_rate.max(1) as f32 * RMS_WINDOW_SECONDS)).exp();
        for side in 0..2 {
            let channel = side.min(channels - 1);
            let (peak, energy) = interleaved
                .chunks_exact(channels)
                .map(|frame| frame[channel])
                .fold((0.0f32, 0.0f32), |(peak, energy), sample| {
                    let s = if sample.is_finite() {
                        sample.abs().min(16.0)
                    } else {
                        0.0
                    };
                    (peak.max(s), energy + s * s)
                });
            self.peak[side].fetch_max(peak.to_bits(), Ordering::AcqRel);
            let raw_prev = f32::from_bits(self.rms[side].load(Ordering::Acquire));
            let previous = if raw_prev.is_finite() {
                raw_prev.clamp(0.0, 16.0)
            } else {
                0.0
            };
            let mean = previous * previous;
            let next = (mean + (energy / frames as f32 - mean) * blend)
                .max(0.0)
                .sqrt();
            let safe_next = if next.is_finite() { next } else { 0.0 };
            self.rms[side].store(safe_next.to_bits(), Ordering::Release);
        }
    }

    pub fn silence(&self) {
        for rms in &self.rms {
            rms.store(0, Ordering::Release);
        }
    }

    pub fn mark_clipped(&self) {
        self.is_clipped.store(true, Ordering::Release);
    }

    pub fn reset_clip(&self) {
        self.is_clipped.store(false, Ordering::Release);
    }

    pub fn take_levels(&self) -> MeterLevels {
        let read = |bits: u32| f32::from_bits(bits);
        MeterLevels {
            peak: [0, 1].map(|side| read(self.peak[side].swap(0, Ordering::AcqRel))),
            rms: [0, 1].map(|side| read(self.rms[side].load(Ordering::Acquire))),
            is_clipped: self.is_clipped.load(Ordering::Acquire),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_channels_apart_and_holds_the_loudest_peak_until_read() {
        let meter = AudioMeter::default();
        let loud: Vec<f32> = (0..4_800)
            .flat_map(|i| {
                let phase = i as f32 * std::f32::consts::TAU * 440.0 / 48_000.0;
                [phase.sin() * 0.5, 0.0]
            })
            .collect();
        for block in loud.chunks(512) {
            meter.observe_block(block, 2, 48_000);
        }
        meter.observe_block(&[0.1, 0.0], 2, 48_000);
        let levels = meter.take_levels();
        assert!((levels.peak[0] - 0.5).abs() < 0.01, "{levels:?}");
        assert!(
            (levels.rms[0] - 0.5 / 2.0f32.sqrt()).abs() < 0.08,
            "{levels:?}"
        );
        assert_eq!((levels.peak[1], levels.rms[1]), (0.0, 0.0));
        assert_eq!(meter.take_levels().peak[0], 0.0);
    }

    #[test]
    fn clip_light_stays_on_until_it_is_reset() {
        let meter = AudioMeter::default();
        meter.mark_clipped();
        meter.take_levels();
        assert!(meter.take_levels().is_clipped);
        meter.reset_clip();
        assert!(!meter.take_levels().is_clipped);
    }

    #[test]
    fn non_finite_samples_never_latch_meter_levels() {
        let meter = AudioMeter::default();
        meter.observe_block(
            &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.25],
            2,
            48_000,
        );
        let levels = meter.take_levels();
        assert!(levels.peak.iter().all(|v| v.is_finite() && *v >= 0.0));
        assert!(levels.rms.iter().all(|v| v.is_finite() && *v >= 0.0));
        meter.observe_block(&[0.5, 0.5, 0.5, 0.5], 2, 48_000);
        let recovered = meter.take_levels();
        assert!((recovered.peak[0] - 0.5).abs() < 0.01);
        assert!(recovered.rms[0] > 0.0 && recovered.rms[0].is_finite());
    }
}
