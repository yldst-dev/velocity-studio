use crate::time::{Rational, TimeUs};
use crate::velocity::{VelocityConfig, VelocityKeyframe};
use crate::velocity_solver::{bezier_segment_area_us, bezier_segment_prefix_area_us};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VelocitySample {
    pub source_time_us: f64,
    pub frame_a: u64,
    pub frame_b: u64,
    pub phase: f32,
    pub instant_speed: f32,
    pub slope: f32,
}

#[derive(Debug, Clone)]
pub struct VelocityTimeLut {
    clip_duration_us: TimeUs,
    source_in_us: TimeUs,
    source_fps: Rational,
    step_us: TimeUs,
    constant_speed: Option<f64>,
    cumulative_source_us: Vec<f64>,
    instant_speeds: Vec<f32>,
}

fn finite_speed(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.05, 20.0)
    } else {
        1.0
    }
}

fn finite_unit(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

fn detect_constant_speed(config: &VelocityConfig) -> Option<f64> {
    if !config.enabled || config.keyframes.is_empty() {
        return Some(1.0);
    }
    let first = finite_speed(f64::from(config.keyframes[0].speed));
    for kf in &config.keyframes {
        if !kf.speed.is_finite() || (finite_speed(f64::from(kf.speed)) - first).abs() > 1e-4 {
            return None;
        }
        if !kf.handle_in[1].is_finite()
            || !kf.handle_out[1].is_finite()
            || kf.handle_in[1].abs() > 1e-4
            || kf.handle_out[1].abs() > 1e-4
        {
            return None;
        }
    }
    Some(first)
}

fn adaptive_step_us(clip_duration_us: TimeUs) -> TimeUs {
    const MAX_LUT_STEPS: u64 = 120_000;
    let base = if clip_duration_us <= 15_000_000 {
        1_000
    } else if clip_duration_us <= 60_000_000 {
        2_000
    } else if clip_duration_us <= 240_000_000 {
        4_000
    } else {
        8_000
    };
    base.max(clip_duration_us.div_ceil(MAX_LUT_STEPS))
}

struct BezierSegment {
    t0: f64,
    t1: f64,
    span: f64,
    inv_span: f64,
    x1: f64,
    x2: f64,
    y0: f64,
    y1: f64,
    y2: f64,
    y3: f64,
    is_linear_x: bool,
    start_source_us: f64,
}

impl BezierSegment {
    fn from_pair(k0: &VelocityKeyframe, k1: &VelocityKeyframe, start_source_us: f64) -> Self {
        let t0 = k0.local_time_us as f64;
        let t1 = k1.local_time_us as f64;
        let span = (t1 - t0).max(1e-6);
        let x1 = finite_unit(f64::from(k0.handle_out[0]), 1.0 / 3.0);
        let x2 = finite_unit(
            1.0 - finite_unit(f64::from(k1.handle_in[0]), 1.0 / 3.0),
            2.0 / 3.0,
        );
        let y0 = finite_speed(f64::from(k0.speed));
        let y1 = finite_speed(y0 + f64::from(k0.handle_out[1]));
        let y3 = finite_speed(f64::from(k1.speed));
        let y2 = finite_speed(y3 + f64::from(k1.handle_in[1]));
        let is_linear_x = (x1 - (1.0 / 3.0)).abs() < 1e-4 && (x2 - (2.0 / 3.0)).abs() < 1e-4;
        Self {
            t0,
            t1,
            span,
            inv_span: 1.0 / span,
            x1,
            x2,
            y0,
            y1,
            y2,
            y3,
            is_linear_x,
            start_source_us,
        }
    }

    #[inline]
    fn eval_source_and_speed(&self, t_us: f64, u_hint: &mut f64) -> (f64, f64) {
        let target_x = ((t_us - self.t0) * self.inv_span).clamp(0.0, 1.0);
        let u = if target_x <= 0.0 {
            0.0
        } else if target_x >= 1.0 {
            1.0
        } else if self.is_linear_x {
            target_x
        } else {
            let mut lo = 0.0;
            let mut hi = 1.0;
            let mut u = if *u_hint > 0.0 && *u_hint < 1.0 {
                *u_hint
            } else {
                target_x
            };
            for _ in 0..8 {
                let x = cubic_bezier(0.0, self.x1, self.x2, 1.0, u);
                let err = x - target_x;
                if err.abs() < 1e-7 {
                    break;
                }
                if err < 0.0 {
                    lo = u;
                } else {
                    hi = u;
                }
                let dx = cubic_bezier_deriv(0.0, self.x1, self.x2, 1.0, u);
                if dx.abs() > 1e-6 {
                    let next = u - err / dx;
                    if next > lo && next < hi {
                        u = next;
                        continue;
                    }
                }
                u = 0.5 * (lo + hi);
            }
            u
        };
        *u_hint = u;
        let speed = cubic_bezier(self.y0, self.y1, self.y2, self.y3, u).clamp(0.05, 20.0);
        let delta = bezier_segment_prefix_area_us(
            self.span,
            [self.x1, self.x2],
            [self.y0, self.y1, self.y2, self.y3],
            u,
        );
        (self.start_source_us + delta, speed)
    }
}

fn build_segments(kfs: &[VelocityKeyframe], source_in_us: TimeUs) -> (Vec<BezierSegment>, f64) {
    let first_t = kfs[0].local_time_us as f64;
    let first_v = f64::from(kfs[0].speed).clamp(0.05, 20.0);
    let mut acc = source_in_us as f64 + first_t * first_v;
    let mut segments = Vec::with_capacity(kfs.len().saturating_sub(1));
    for w in kfs.windows(2) {
        let seg = BezierSegment::from_pair(&w[0], &w[1], acc);
        acc += bezier_segment_area_us(&w[0], &w[1]);
        segments.push(seg);
    }
    (segments, acc)
}

impl VelocityTimeLut {
    pub fn build(
        config: &VelocityConfig,
        clip_duration_us: TimeUs,
        source_in_us: TimeUs,
        source_fps: Rational,
    ) -> Self {
        let sanitized = config.clone().sanitized();
        let step_us = adaptive_step_us(clip_duration_us);
        if let Some(const_v) = detect_constant_speed(&sanitized) {
            return Self {
                clip_duration_us,
                source_in_us,
                source_fps,
                step_us,
                constant_speed: Some(const_v),
                cumulative_source_us: Vec::new(),
                instant_speeds: Vec::new(),
            };
        }

        let kfs = &sanitized.keyframes;
        let first_t = kfs[0].local_time_us as f64;
        let first_v = f64::from(kfs[0].speed).clamp(0.05, 20.0);
        let last_kf = &kfs[kfs.len() - 1];
        let last_t = last_kf.local_time_us as f64;
        let last_v = f64::from(last_kf.speed).clamp(0.05, 20.0);
        let (segments, last_source_us) = build_segments(kfs, source_in_us);

        let steps = (clip_duration_us.div_ceil(step_us) as usize).saturating_add(1);
        let mut cumulative_source_us = Vec::with_capacity(steps);
        let mut instant_speeds = Vec::with_capacity(steps);

        let mut seg_idx = 0usize;
        let mut u_hint = 0.0f64;
        for i in 0..steps {
            let t_us = (i as u64).saturating_mul(step_us).min(clip_duration_us) as f64;
            let (s_us, v) = if segments.is_empty() || t_us <= first_t {
                (source_in_us as f64 + t_us * first_v, first_v)
            } else if t_us >= last_t {
                (last_source_us + (t_us - last_t) * last_v, last_v)
            } else {
                while seg_idx + 1 < segments.len() && t_us > segments[seg_idx].t1 {
                    seg_idx += 1;
                    u_hint = 0.0;
                }
                segments[seg_idx].eval_source_and_speed(t_us, &mut u_hint)
            };
            cumulative_source_us.push(s_us);
            instant_speeds.push(v as f32);
        }

        Self {
            clip_duration_us,
            source_in_us,
            source_fps,
            step_us,
            constant_speed: None,
            cumulative_source_us,
            instant_speeds,
        }
    }

    pub fn patch_bracket(&mut self, config: &VelocityConfig, t_start_us: TimeUs, t_end_us: TimeUs) {
        if self.constant_speed.is_some() || self.cumulative_source_us.is_empty() {
            *self = Self::build(
                config,
                self.clip_duration_us,
                self.source_in_us,
                self.source_fps,
            );
            return;
        }
        let sanitized = config.clone().sanitized();
        if sanitized.keyframes.is_empty() || detect_constant_speed(&sanitized).is_some() {
            *self = Self::build(
                &sanitized,
                self.clip_duration_us,
                self.source_in_us,
                self.source_fps,
            );
            return;
        }

        let kfs = &sanitized.keyframes;
        let first_t = kfs[0].local_time_us as f64;
        let first_v = f64::from(kfs[0].speed).clamp(0.05, 20.0);
        let last_kf = &kfs[kfs.len() - 1];
        let last_t = last_kf.local_time_us as f64;
        let last_v = f64::from(last_kf.speed).clamp(0.05, 20.0);
        let (segments, last_source_us) = build_segments(kfs, self.source_in_us);

        let step = self.step_us.max(1);
        let i0 = (t_start_us / step) as usize;
        let i1 = (t_end_us.div_ceil(step) as usize).min(self.cumulative_source_us.len() - 1);
        let mut seg_idx = 0usize;
        let mut u_hint = 0.0f64;

        for i in i0..=i1 {
            let t_us = (i as u64).saturating_mul(step).min(self.clip_duration_us) as f64;
            let (s_us, v) = if segments.is_empty() || t_us <= first_t {
                (self.source_in_us as f64 + t_us * first_v, first_v)
            } else if t_us >= last_t {
                (last_source_us + (t_us - last_t) * last_v, last_v)
            } else {
                while seg_idx + 1 < segments.len() && t_us > segments[seg_idx].t1 {
                    seg_idx += 1;
                    u_hint = 0.0;
                }
                segments[seg_idx].eval_source_and_speed(t_us, &mut u_hint)
            };
            self.cumulative_source_us[i] = s_us;
            self.instant_speeds[i] = v as f32;
        }
    }

    pub fn sample(&self, local_time_us: TimeUs) -> VelocitySample {
        let clamped = local_time_us.min(self.clip_duration_us);
        let (source_time_us, instant_speed, slope) = if let Some(const_v) = self.constant_speed {
            (
                self.source_in_us as f64 + (clamped as f64) * const_v,
                const_v as f32,
                0.0,
            )
        } else if self.cumulative_source_us.is_empty() {
            (self.source_in_us as f64, 1.0, 0.0)
        } else {
            let step = self.step_us.max(1);
            let idx = (clamped / step) as usize;
            let max_idx = self.cumulative_source_us.len().saturating_sub(1);

            if clamped >= self.clip_duration_us || idx >= max_idx {
                let last_t = self.cumulative_source_us[max_idx];
                let last_v = self.instant_speeds[max_idx];
                let prev_v = if max_idx > 0 {
                    self.instant_speeds[max_idx - 1]
                } else {
                    last_v
                };
                let last_span = self
                    .clip_duration_us
                    .saturating_sub((max_idx.saturating_sub(1) as u64).saturating_mul(step))
                    .min(step)
                    .max(1);
                let inv_step_sec = 1_000_000.0 / (last_span as f32);
                (last_t, last_v, (last_v - prev_v) * inv_step_sec)
            } else {
                let cell_start = (idx as u64).saturating_mul(step);
                let cell_span = self
                    .clip_duration_us
                    .saturating_sub(cell_start)
                    .min(step)
                    .max(1);
                let inv_step_sec = 1_000_000.0 / (cell_span as f32);
                let frac = clamped.saturating_sub(cell_start) as f64 / cell_span as f64;
                let s0 = self.cumulative_source_us[idx];
                let s1 = self.cumulative_source_us[idx + 1];
                let v0 = self.instant_speeds[idx];
                let v1 = self.instant_speeds[idx + 1];
                (
                    s0 + (s1 - s0) * frac,
                    v0 + (v1 - v0) * frac as f32,
                    (v1 - v0) * inv_step_sec,
                )
            }
        };

        let (frame_a, phase) = self.source_fps.locate_frame(source_time_us);
        let frame_b = frame_a.saturating_add(1);

        VelocitySample {
            source_time_us,
            frame_a,
            frame_b,
            phase,
            instant_speed,
            slope,
        }
    }

    pub fn source_time_at(&self, local_us: f64) -> f64 {
        let source_in = self.source_in_us as f64;
        if !local_us.is_finite() || local_us <= 0.0 {
            return source_in;
        }
        if let Some(const_v) = self.constant_speed {
            return source_in + local_us * const_v;
        }
        if self.cumulative_source_us.is_empty() {
            return source_in;
        }
        let end_us = self.clip_duration_us as f64;
        let step = self.step_us.max(1) as f64;
        let max_idx = self.cumulative_source_us.len() - 1;
        if local_us >= end_us || max_idx == 0 {
            return self.cumulative_source_us[max_idx]
                + (local_us - end_us).max(0.0) * f64::from(self.instant_speeds[max_idx]);
        }
        let position = local_us / step;
        let idx = (position as usize).min(max_idx - 1);
        let cell_start = idx as f64 * step;
        let cell_end = (cell_start + step).min(end_us);
        let frac = (local_us - cell_start) / (cell_end - cell_start).max(1.0);
        let s0 = self.cumulative_source_us[idx];
        s0 + (self.cumulative_source_us[idx + 1] - s0) * frac
    }

    pub fn source_in_us(&self) -> TimeUs {
        self.source_in_us
    }

    pub fn is_unity(&self) -> bool {
        self.constant_speed.is_some_and(|v| (v - 1.0).abs() < 1e-4)
    }

    pub fn total_source_span_us(&self) -> f64 {
        if let Some(const_v) = self.constant_speed {
            return (self.clip_duration_us as f64) * const_v;
        }
        let last = self
            .cumulative_source_us
            .last()
            .copied()
            .unwrap_or(self.source_in_us as f64);
        (last - self.source_in_us as f64).max(0.0)
    }
}

#[inline]
fn cubic_bezier(p0: f64, p1: f64, p2: f64, p3: f64, u: f64) -> f64 {
    let inv = 1.0 - u;
    inv * inv * inv * p0 + 3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u * p3
}

#[inline]
fn cubic_bezier_deriv(p0: f64, p1: f64, p2: f64, p3: f64, u: f64) -> f64 {
    let inv = 1.0 - u;
    3.0 * inv * inv * (p1 - p0) + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (p3 - p2)
}
