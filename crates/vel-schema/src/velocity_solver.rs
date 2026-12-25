use crate::fragmovie::{AnchorRole, BeatPin, ClipAnchor, VelocityStyleTemplate};
use crate::project::new_entity_id;
use crate::time::{TimeRangeUs, TimeUs};
use crate::velocity::{
    MAX_VELOCITY_SPEED, MIN_VELOCITY_SPEED, VelocityConfig, VelocityEngine, VelocityKeyframe,
};

const BINOM3: [f64; 4] = [1.0, 3.0, 3.0, 1.0];
const BINOM2: [f64; 3] = [1.0, 2.0, 1.0];
const BINOM5: [f64; 6] = [1.0, 5.0, 10.0, 10.0, 5.0, 1.0];
const BINOM6: [f64; 7] = [1.0, 6.0, 15.0, 20.0, 15.0, 6.0, 1.0];

#[inline]
fn finite_clamp(v: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback.clamp(lo, hi)
    }
}

#[inline]
pub fn bezier_area_weights(x1: f64, x2: f64) -> [f64; 4] {
    let cx1 = finite_clamp(x1, 0.0, 1.0, 1.0 / 3.0);
    let cx2 = finite_clamp(x2, 0.0, 1.0, 2.0 / 3.0);
    [
        (1.0 + 6.0 * cx1 + 3.0 * cx2) / 20.0,
        (3.0 * (1.0 + cx2)) / 20.0,
        (3.0 * (2.0 - cx1)) / 20.0,
        (10.0 - 3.0 * cx1 - 6.0 * cx2) / 20.0,
    ]
}

#[inline]
pub fn bezier_segment_area_us(k0: &VelocityKeyframe, k1: &VelocityKeyframe) -> f64 {
    let dt = k1.local_time_us.saturating_sub(k0.local_time_us) as f64;
    if dt <= 0.0 {
        return 0.0;
    }
    let min_v = f64::from(MIN_VELOCITY_SPEED);
    let max_v = f64::from(MAX_VELOCITY_SPEED);
    let x1 = finite_clamp(f64::from(k0.handle_out[0]), 0.0, 1.0, 1.0 / 3.0);
    let x2 = finite_clamp(
        1.0 - finite_clamp(f64::from(k1.handle_in[0]), 0.0, 1.0, 1.0 / 3.0),
        0.0,
        1.0,
        2.0 / 3.0,
    );
    let y0 = finite_clamp(f64::from(k0.speed), min_v, max_v, 1.0);
    let y3 = finite_clamp(f64::from(k1.speed), min_v, max_v, 1.0);
    let y1 = finite_clamp(y0 + f64::from(k0.handle_out[1]), min_v, max_v, y0);
    let y2 = finite_clamp(y3 + f64::from(k1.handle_in[1]), min_v, max_v, y3);
    let w = bezier_area_weights(x1, x2);
    (dt * (w[0] * y0 + w[1] * y1 + w[2] * y2 + w[3] * y3)).max(0.0)
}

#[inline]
pub fn bezier_segment_prefix_area_us(dt: f64, x: [f64; 2], y_ctrl: [f64; 4], u: f64) -> f64 {
    let uc = finite_clamp(u, 0.0, 1.0, 0.0);
    if !dt.is_finite() || dt <= 0.0 || uc <= 0.0 {
        return 0.0;
    }
    let min_v = f64::from(MIN_VELOCITY_SPEED);
    let max_v = f64::from(MAX_VELOCITY_SPEED);
    let x1 = finite_clamp(x[0], 0.0, 1.0, 1.0 / 3.0);
    let x2 = finite_clamp(x[1], 0.0, 1.0, 2.0 / 3.0);
    let y = [
        finite_clamp(y_ctrl[0], min_v, max_v, 1.0),
        finite_clamp(y_ctrl[1], min_v, max_v, 1.0),
        finite_clamp(y_ctrl[2], min_v, max_v, 1.0),
        finite_clamp(y_ctrl[3], min_v, max_v, 1.0),
    ];
    let d = [x1, x2 - x1, 1.0 - x2];
    let mut c = [0.0f64; 6];
    for i in 0..4 {
        for j in 0..3 {
            let k = i + j;
            c[k] += (BINOM3[i] * BINOM2[j] / BINOM5[k]) * y[i] * d[j];
        }
    }
    let inv = 1.0 - uc;
    let mut inv_pows = [1.0f64; 7];
    let mut u_pows = [1.0f64; 7];
    for r in 1..7 {
        inv_pows[r] = inv_pows[r - 1] * inv;
        u_pows[r] = u_pows[r - 1] * uc;
    }
    let mut prefix = 0.0f64;
    let mut sum = 0.0f64;
    for r in 1..=6 {
        prefix += c[r - 1];
        let b6 = BINOM6[r] * inv_pows[6 - r] * u_pows[r];
        sum += prefix * b6;
    }
    (0.5 * dt * sum).max(0.0)
}

pub fn total_curve_source_delta_us(
    keyframes: &[VelocityKeyframe],
    t_start_us: TimeUs,
    t_end_us: TimeUs,
) -> f64 {
    if keyframes.is_empty() || t_end_us <= t_start_us {
        return t_end_us.saturating_sub(t_start_us) as f64;
    }
    let min_v = f64::from(MIN_VELOCITY_SPEED);
    let max_v = f64::from(MAX_VELOCITY_SPEED);
    let mut acc = 0.0f64;
    let first = &keyframes[0];
    if t_start_us < first.local_time_us {
        let seg_end = t_end_us.min(first.local_time_us);
        acc +=
            (seg_end - t_start_us) as f64 * finite_clamp(f64::from(first.speed), min_v, max_v, 1.0);
    }
    for w in keyframes.windows(2) {
        let a = &w[0];
        let b = &w[1];
        if b.local_time_us <= t_start_us || a.local_time_us >= t_end_us {
            continue;
        }
        if a.local_time_us >= t_start_us && b.local_time_us <= t_end_us {
            acc += bezier_segment_area_us(a, b);
        } else {
            let dt = b.local_time_us.saturating_sub(a.local_time_us) as f64;
            if dt <= 0.0 {
                continue;
            }
            let x1 = finite_clamp(f64::from(a.handle_out[0]), 0.0, 1.0, 1.0 / 3.0);
            let x2 = finite_clamp(
                1.0 - finite_clamp(f64::from(b.handle_in[0]), 0.0, 1.0, 1.0 / 3.0),
                0.0,
                1.0,
                2.0 / 3.0,
            );
            let y0 = finite_clamp(f64::from(a.speed), min_v, max_v, 1.0);
            let y3 = finite_clamp(f64::from(b.speed), min_v, max_v, 1.0);
            let y1 = finite_clamp(y0 + f64::from(a.handle_out[1]), min_v, max_v, y0);
            let y2 = finite_clamp(y3 + f64::from(b.handle_in[1]), min_v, max_v, y3);
            let s0 = t_start_us.max(a.local_time_us);
            let s1 = t_end_us.min(b.local_time_us);
            let u0 = invert_bezier_x(x1, x2, (s0 - a.local_time_us) as f64 / dt);
            let u1 = invert_bezier_x(x1, x2, (s1 - a.local_time_us) as f64 / dt);
            let delta = bezier_segment_prefix_area_us(dt, [x1, x2], [y0, y1, y2, y3], u1)
                - bezier_segment_prefix_area_us(dt, [x1, x2], [y0, y1, y2, y3], u0);
            acc += delta.max(0.0);
        }
    }
    let last = &keyframes[keyframes.len() - 1];
    if t_end_us > last.local_time_us {
        let seg_start = t_start_us.max(last.local_time_us);
        acc +=
            (t_end_us - seg_start) as f64 * finite_clamp(f64::from(last.speed), min_v, max_v, 1.0);
    }
    acc
}

pub fn invert_bezier_x(x1: f64, x2: f64, target_x: f64) -> f64 {
    let x1 = finite_clamp(x1, 0.0, 1.0, 1.0 / 3.0);
    let x2 = finite_clamp(x2, 0.0, 1.0, 2.0 / 3.0);
    let tx = finite_clamp(target_x, 0.0, 1.0, 0.0);
    if tx <= 0.0 {
        return 0.0;
    }
    if tx >= 1.0 {
        return 1.0;
    }
    if (x1 - (1.0 / 3.0)).abs() < 1e-5 && (x2 - (2.0 / 3.0)).abs() < 1e-5 {
        return tx;
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut u = tx;
    for _ in 0..10 {
        let inv = 1.0 - u;
        let x = 3.0 * inv * inv * u * x1 + 3.0 * inv * u * u * x2 + u * u * u;
        let err = x - tx;
        if err.abs() < 1e-9 {
            return u;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dx = 3.0 * inv * inv * x1 + 6.0 * inv * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2);
        if dx.abs() > 1e-7 {
            let next = u - err / dx;
            if next > lo && next < hi {
                u = next;
                continue;
            }
        }
        u = 0.5 * (lo + hi);
    }
    u
}

#[derive(Debug, Clone)]
pub struct SolvedVelocityPlan {
    pub velocity: VelocityConfig,
    pub source_in_us: TimeUs,
    pub pins: Vec<BeatPin>,
    pub anchors: Vec<ClipAnchor>,
    pub max_pin_error_us: f64,
}

#[derive(Debug, Clone)]
pub struct BeatPinTarget {
    pub beat_marker_id: Option<String>,
    pub local_time_us: TimeUs,
    pub source_time_us: TimeUs,
    pub role: AnchorRole,
    pub label: String,
}

pub fn solve_beat_pinned_velocity(
    clip_duration_us: TimeUs,
    asset_duration_us: TimeUs,
    pin_targets: &[BeatPinTarget],
    style: VelocityStyleTemplate,
    engine: VelocityEngine,
    v_min: f64,
    v_max: f64,
) -> SolvedVelocityPlan {
    let min_v = finite_clamp(v_min, f64::from(MIN_VELOCITY_SPEED), 1.0, 0.10);
    let max_v = finite_clamp(v_max, min_v + 0.1, f64::from(MAX_VELOCITY_SPEED), 5.0);
    let dur = clip_duration_us.max(50_000);

    let mut targets: Vec<BeatPinTarget> = pin_targets
        .iter()
        .filter(|p| p.local_time_us > 10_000 && p.local_time_us.saturating_add(10_000) < dur)
        .cloned()
        .collect();
    targets.sort_by_key(|p| p.local_time_us);
    targets.dedup_by(|b, a| b.local_time_us.saturating_sub(a.local_time_us) < 25_000);

    if targets.is_empty() {
        let velocity = VelocityConfig {
            enabled: true,
            engine,
            keyframes: vec![
                VelocityKeyframe::linear(0, 1.0),
                VelocityKeyframe::linear(dur, 1.0),
            ],
            ..VelocityConfig::default()
        };
        return SolvedVelocityPlan {
            velocity,
            source_in_us: 0,
            pins: Vec::new(),
            anchors: Vec::new(),
            max_pin_error_us: 0.0,
        };
    }

    let first_t = targets[0].local_time_us as f64;
    let first_s = targets[0].source_time_us as f64;
    let head_mean = match style {
        VelocityStyleTemplate::PreKillSlowDip => 1.15,
        VelocityStyleTemplate::PostKillFreezeWhip => 1.55,
        VelocityStyleTemplate::DoubleTapBounce => 1.35,
        VelocityStyleTemplate::ConstantFlowRamp => 1.05,
        VelocityStyleTemplate::SpeedRampMatchCut => 2.1,
        VelocityStyleTemplate::FlowPulse => 1.2,
    };
    let desired_s0 = (first_s - head_mean * first_t).max(0.0);
    let min_s0 = (first_s - max_v * first_t).max(0.0);
    let max_s0 = (first_s - min_v * first_t).max(0.0);
    let source_in_us = desired_s0.clamp(min_s0, max_s0.max(min_s0)).round() as TimeUs;

    let mut knot_t: Vec<TimeUs> = Vec::with_capacity(targets.len() + 2);
    let mut knot_s: Vec<f64> = Vec::with_capacity(targets.len() + 2);
    knot_t.push(0);
    knot_s.push(source_in_us as f64);

    for t in &targets {
        let prev_s = *knot_s.last().unwrap_or(&0.0);
        let dt = t.local_time_us.saturating_sub(*knot_t.last().unwrap_or(&0)) as f64;
        let lo_s = prev_s + min_v * dt;
        let hi_s = prev_s + max_v * dt;
        let clamped_s = (t.source_time_us as f64).clamp(lo_s, hi_s.max(lo_s));
        knot_t.push(t.local_time_us);
        knot_s.push(clamped_s);
    }

    let last_t = *knot_t.last().unwrap_or(&0);
    let last_s = *knot_s.last().unwrap_or(&0.0);
    let tail_dt = dur.saturating_sub(last_t) as f64;
    let tail_mean = match style {
        VelocityStyleTemplate::PreKillSlowDip => 1.75,
        VelocityStyleTemplate::PostKillFreezeWhip => 1.25,
        VelocityStyleTemplate::DoubleTapBounce => 1.55,
        VelocityStyleTemplate::ConstantFlowRamp => 1.05,
        VelocityStyleTemplate::SpeedRampMatchCut => 2.4,
        VelocityStyleTemplate::FlowPulse => 0.35,
    };
    let asset_cap = if asset_duration_us > 0 {
        asset_duration_us as f64
    } else {
        last_s + max_v * tail_dt
    };
    let tail_s_raw = (last_s + tail_mean * tail_dt).min(asset_cap);
    let tail_s = tail_s_raw.clamp(last_s + min_v * tail_dt, last_s + max_v * tail_dt);
    knot_t.push(dur);
    knot_s.push(tail_s);

    let bracket_count = knot_t.len() - 1;
    let mut knot_v = vec![1.0f64; knot_t.len()];
    for i in 0..knot_t.len() {
        let left_mean = if i > 0 {
            let dt = (knot_t[i] - knot_t[i - 1]).max(1) as f64;
            (knot_s[i] - knot_s[i - 1]) / dt
        } else {
            let dt = (knot_t[1] - knot_t[0]).max(1) as f64;
            (knot_s[1] - knot_s[0]) / dt
        };
        let right_mean = if i + 1 < knot_t.len() {
            let dt = (knot_t[i + 1] - knot_t[i]).max(1) as f64;
            (knot_s[i + 1] - knot_s[i]) / dt
        } else {
            left_mean
        };
        let avg = 0.5 * (left_mean + right_mean);
        let is_boundary = i == 0 || i + 1 == knot_t.len();
        knot_v[i] = if is_boundary {
            match style {
                VelocityStyleTemplate::SpeedRampMatchCut => (avg * 1.9).clamp(min_v, max_v),
                VelocityStyleTemplate::PreKillSlowDip => (avg * 1.35).clamp(min_v, max_v),
                VelocityStyleTemplate::PostKillFreezeWhip => (avg * 1.5).clamp(min_v, max_v),
                VelocityStyleTemplate::DoubleTapBounce => (avg * 1.3).clamp(min_v, max_v),
                VelocityStyleTemplate::ConstantFlowRamp => avg.clamp(min_v, max_v),
                VelocityStyleTemplate::FlowPulse => {
                    if i == 0 {
                        3.4f64.clamp(min_v, max_v)
                    } else {
                        0.18f64.clamp(min_v, max_v)
                    }
                }
            }
        } else {
            match style {
                VelocityStyleTemplate::PreKillSlowDip => {
                    (avg * 1.25).clamp(0.85f64.max(min_v), max_v.min(3.2))
                }
                VelocityStyleTemplate::PostKillFreezeWhip => {
                    (0.14f64).clamp(min_v, (avg * 0.6).max(min_v))
                }
                VelocityStyleTemplate::DoubleTapBounce => {
                    (0.18f64).clamp(min_v, (avg * 0.7).max(min_v))
                }
                VelocityStyleTemplate::ConstantFlowRamp => (avg * 0.75).clamp(min_v, max_v),
                VelocityStyleTemplate::SpeedRampMatchCut => (avg * 0.55).clamp(min_v, max_v),
                VelocityStyleTemplate::FlowPulse => 0.18f64.clamp(min_v, max_v),
            }
        };
    }

    let mut keyframes: Vec<VelocityKeyframe> = Vec::with_capacity(bracket_count * 3 + 1);
    for b in 0..bracket_count {
        let ta = knot_t[b];
        let tb = knot_t[b + 1];
        let dt = tb.saturating_sub(ta) as f64;
        let target_area = (knot_s[b + 1] - knot_s[b]).max(min_v * dt);
        let mean_v = (target_area / dt.max(1.0)).clamp(min_v, max_v);
        let va = knot_v[b].clamp(min_v, max_v);
        let vb = knot_v[b + 1].clamp(min_v, max_v);

        let (rho, x_out_l, x_in_l, x_out_r, x_in_r, use_double_pivot) = match style {
            VelocityStyleTemplate::PreKillSlowDip => {
                if b == 0 {
                    (0.72, 0.78, 0.24, 0.32, 0.68, true)
                } else {
                    (0.36, 0.24, 0.74, 0.70, 0.26, false)
                }
            }
            VelocityStyleTemplate::PostKillFreezeWhip => (0.60, 0.72, 0.78, 0.80, 0.22, false),
            VelocityStyleTemplate::DoubleTapBounce => (0.50, 0.65, 0.35, 0.35, 0.65, true),
            VelocityStyleTemplate::ConstantFlowRamp => (0.50, 0.38, 0.38, 0.38, 0.38, false),
            VelocityStyleTemplate::SpeedRampMatchCut => (0.50, 0.75, 0.25, 0.25, 0.75, false),
            VelocityStyleTemplate::FlowPulse => (0.18, 0.22, 0.78, 0.33, 0.67, false),
        };

        if keyframes.is_empty() {
            keyframes.push(VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: ta,
                speed: va as f32,
                handle_in: [0.33, 0.0],
                handle_out: [x_out_l as f32, 0.0],
            });
        } else if let Some(prev) = keyframes.last_mut() {
            prev.handle_out = [x_out_l as f32, 0.0];
        }

        if use_double_pivot && dt >= 160_000.0 {
            let t_p1 = ta + ((dt * 0.32).round() as TimeUs);
            let t_p2 = ta + ((dt * 0.74).round() as TimeUs);
            let dt1 = (t_p1 - ta) as f64;
            let dt2 = (t_p2 - t_p1) as f64;
            let dt3 = (tb - t_p2) as f64;
            let w1 = bezier_area_weights(x_out_l, 1.0 - x_in_l);
            let w2 = bezier_area_weights(0.78, 0.22);
            let w3 = bezier_area_weights(x_out_r, 1.0 - x_in_r);

            let v_dip_pref = match style {
                VelocityStyleTemplate::PreKillSlowDip => 0.14f64.clamp(min_v, max_v),
                VelocityStyleTemplate::DoubleTapBounce => (mean_v * 1.85).clamp(min_v, max_v),
                _ => (mean_v * 0.25).clamp(min_v, max_v),
            };
            let g1 = dt1 * (w1[2] + w1[3]) + dt2 * (w2[0] + w2[1]);
            let g2 = dt2 * (w2[2] + w2[3]) + dt3 * (w3[0] + w3[1]);
            let fixed = dt1 * (w1[0] + w1[1]) * va + dt3 * (w3[2] + w3[3]) * vb;
            let mut solved = [mean_v, v_dip_pref];
            solve_bracket_waterfill(
                &[mean_v * 1.6, v_dip_pref],
                &[g1, g2],
                &[1.0, 0.12],
                &[min_v, min_v],
                &[max_v, max_v],
                target_area - fixed,
                &mut solved,
            );
            keyframes.push(VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: t_p1,
                speed: solved[0] as f32,
                handle_in: [x_in_l as f32, 0.0],
                handle_out: [0.78, 0.0],
            });
            keyframes.push(VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: t_p2,
                speed: solved[1] as f32,
                handle_in: [0.78, 0.0],
                handle_out: [x_out_r as f32, 0.0],
            });
        } else {
            let t_piv = ta
                + ((dt * rho).round() as TimeUs)
                    .clamp(1, tb.saturating_sub(ta).saturating_sub(1).max(1));
            let dt_l = (t_piv - ta) as f64;
            let dt_r = (tb - t_piv) as f64;
            let wl = bezier_area_weights(x_out_l, 1.0 - x_in_l);
            let wr = bezier_area_weights(x_out_r, 1.0 - x_in_r);
            let g_piv = dt_l * (wl[2] + wl[3]) + dt_r * (wr[0] + wr[1]);
            let fixed = dt_l * (wl[0] + wl[1]) * va + dt_r * (wr[2] + wr[3]) * vb;
            let p_raw = (target_area - fixed) / g_piv.max(1e-9);

            if p_raw >= min_v && p_raw <= max_v {
                keyframes.push(VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: t_piv,
                    speed: p_raw as f32,
                    handle_in: [x_in_l as f32, 0.0],
                    handle_out: [x_out_r as f32, 0.0],
                });
            } else if tb > ta.saturating_add(2) {
                let margin = (mean_v - min_v).min(max_v - mean_v).max(1e-4);
                let eps = (0.45 * margin / (max_v - min_v)).clamp(0.03, 0.22);
                let step = ((dt * eps).round() as TimeUs).max(1);
                let t_s1 = ta.saturating_add(step).min(tb.saturating_sub(2));
                let t_s2 = tb
                    .saturating_sub(step)
                    .max(t_s1.saturating_add(1))
                    .min(tb.saturating_sub(1));
                let dt1 = t_s1.saturating_sub(ta) as f64;
                let dt2 = t_s2.saturating_sub(t_s1) as f64;
                let dt3 = tb.saturating_sub(t_s2) as f64;
                let w_lin = bezier_area_weights(0.33, 0.67);
                let g_plat = dt1 * (w_lin[2] + w_lin[3]) + dt2 + dt3 * (w_lin[0] + w_lin[1]);
                let fixed_plat =
                    dt1 * (w_lin[0] + w_lin[1]) * va + dt3 * (w_lin[2] + w_lin[3]) * vb;
                let p_plat = ((target_area - fixed_plat) / g_plat.max(1e-9)).clamp(min_v, max_v);
                if let Some(prev) = keyframes.last_mut() {
                    prev.handle_out = [0.33, 0.0];
                }
                keyframes.push(VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: t_s1,
                    speed: p_plat as f32,
                    handle_in: [0.33, 0.0],
                    handle_out: [0.33, 0.0],
                });
                keyframes.push(VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: t_s2,
                    speed: p_plat as f32,
                    handle_in: [0.33, 0.0],
                    handle_out: [0.33, 0.0],
                });
            }
        }

        keyframes.push(VelocityKeyframe {
            id: new_entity_id(),
            local_time_us: tb,
            speed: vb as f32,
            handle_in: [x_in_r as f32, 0.0],
            handle_out: [0.33, 0.0],
        });
    }

    let velocity = VelocityConfig {
        enabled: true,
        engine,
        keyframes,
        ..VelocityConfig::default()
    }
    .sanitized();

    let mut anchors = Vec::with_capacity(targets.len());
    let mut pins = Vec::with_capacity(targets.len());
    let mut max_err = 0.0f64;

    for (idx, t) in targets.iter().enumerate() {
        let anchor_id = new_entity_id();
        let target_s = knot_s[idx + 1];
        let actual_s = source_in_us as f64
            + total_curve_source_delta_us(&velocity.keyframes, 0, t.local_time_us);
        max_err = max_err.max((actual_s - target_s).abs());
        anchors.push(ClipAnchor {
            id: anchor_id.clone(),
            source_time_us: target_s.round() as TimeUs,
            role: t.role,
            focus_uv: [0.5, 0.5],
            label: t.label.clone(),
        });
        pins.push(BeatPin {
            id: new_entity_id(),
            anchor_id,
            beat_marker_id: t.beat_marker_id.clone(),
            local_time_us: t.local_time_us,
            source_time_us: target_s.round() as TimeUs,
            style,
            locked: true,
        });
    }

    SolvedVelocityPlan {
        velocity,
        source_in_us,
        pins,
        anchors,
        max_pin_error_us: max_err,
    }
}

pub fn solve_bracket_waterfill(
    z0: &[f64],
    g: &[f64],
    omega: &[f64],
    lo: &[f64],
    hi: &[f64],
    target_residual: f64,
    out: &mut [f64],
) -> f64 {
    let d = z0.len();
    if d == 0 {
        return 0.0;
    }
    let r_min_raw: f64 = (0..d).map(|r| g[r] * lo[r]).sum();
    let r_max_raw: f64 = (0..d).map(|r| g[r] * hi[r]).sum();
    let (r_min, r_max) = if r_min_raw <= r_max_raw {
        (r_min_raw, r_max_raw)
    } else {
        (r_max_raw, r_min_raw)
    };
    let r_clamped = finite_clamp(target_residual, r_min, r_max, r_min);

    let base_sum: f64 = (0..d).map(|r| g[r] * z0[r]).sum();
    let slope_all: f64 = (0..d).map(|r| omega[r] * g[r] * g[r]).sum();
    if !slope_all.is_finite() || slope_all <= 1e-15 {
        out.copy_from_slice(z0);
        return r_clamped;
    }

    let lam0 = (r_clamped - base_sum) / slope_all;
    let mut all_inside = true;
    for r in 0..d {
        let val = z0[r] + lam0 * omega[r] * g[r];
        if val < lo[r] || val > hi[r] {
            all_inside = false;
            break;
        }
        out[r] = val;
    }
    if all_inside {
        return r_clamped;
    }

    let mut stack_bps = [0.0f64; 32];
    let mut heap_bps = Vec::new();
    let bps: &mut [f64] = if d <= 16 {
        &mut stack_bps[..d * 2]
    } else {
        heap_bps.resize(d * 2, 0.0);
        &mut heap_bps
    };
    for r in 0..d {
        let denom = (omega[r] * g[r]).max(1e-15);
        bps[r * 2] = (lo[r] - z0[r]) / denom;
        bps[r * 2 + 1] = (hi[r] - z0[r]) / denom;
    }
    bps.sort_by(|a, b| a.total_cmp(b));

    let phi = |lam: f64| -> f64 {
        (0..d)
            .map(|r| g[r] * (z0[r] + lam * omega[r] * g[r]).clamp(lo[r], hi[r]))
            .sum()
    };

    let mut lam_star = bps[bps.len() - 1];
    for j in 0..bps.len().saturating_sub(1) {
        let l0 = bps[j];
        let l1 = bps[j + 1];
        if (l1 - l0).abs() < 1e-14 {
            continue;
        }
        let p0 = phi(l0);
        let p1 = phi(l1);
        if r_clamped >= p0 - 1e-12 && r_clamped <= p1 + 1e-12 {
            let dp = (p1 - p0).max(1e-15);
            lam_star = l0 + (r_clamped - p0) * (l1 - l0) / dp;
            break;
        }
    }

    for r in 0..d {
        out[r] = (z0[r] + lam_star * omega[r] * g[r]).clamp(lo[r], hi[r]);
    }
    r_clamped
}

#[derive(Debug, Clone, Copy)]
pub struct PinLockDeformResult {
    pub bracket_start_us: TimeUs,
    pub bracket_end_us: TimeUs,
    pub clamped_speed: f32,
    pub residual_error_us: f64,
}

pub fn deform_pin_locked_bracket(
    reference_keyframes: &[VelocityKeyframe],
    working_keyframes: &mut Vec<VelocityKeyframe>,
    pins: &[BeatPin],
    dragged_index: usize,
    requested_speed: f32,
    v_min: f64,
    v_max: f64,
) -> Option<PinLockDeformResult> {
    if dragged_index >= reference_keyframes.len() || reference_keyframes.len() < 3 {
        return None;
    }
    let min_v = finite_clamp(v_min, f64::from(MIN_VELOCITY_SPEED), 1.0, 0.10);
    let max_v = finite_clamp(v_max, min_v + 0.1, f64::from(MAX_VELOCITY_SPEED), 8.0);

    *working_keyframes = reference_keyframes.to_vec();
    let drag_t = working_keyframes[dragged_index].local_time_us;

    let mut locked_times: Vec<TimeUs> = pins
        .iter()
        .filter(|p| p.locked)
        .map(|p| p.local_time_us)
        .collect();
    if let Some(first) = working_keyframes.first() {
        locked_times.push(first.local_time_us);
    }
    if let Some(last) = working_keyframes.last() {
        locked_times.push(last.local_time_us);
    }
    locked_times.sort_unstable();
    locked_times.dedup();

    let mut bracket_start_us = working_keyframes[0].local_time_us;
    let mut bracket_end_us = working_keyframes[working_keyframes.len() - 1].local_time_us;
    for w in locked_times.windows(2) {
        if drag_t > w[0] && drag_t < w[1] {
            bracket_start_us = w[0];
            bracket_end_us = w[1];
            break;
        }
    }

    let start_idx = working_keyframes
        .iter()
        .position(|k| k.local_time_us == bracket_start_us)?;
    let end_idx = working_keyframes
        .iter()
        .position(|k| k.local_time_us == bracket_end_us)?;
    if end_idx <= start_idx + 1 || dragged_index <= start_idx || dragged_index >= end_idx {
        return None;
    }

    let target_area =
        total_curve_source_delta_us(reference_keyframes, bracket_start_us, bracket_end_us);

    let mut drag_idx = dragged_index;
    let mut free_indices: Vec<usize> = ((start_idx + 1)..end_idx)
        .filter(|&i| i != drag_idx)
        .collect();

    if free_indices.is_empty() {
        let left_span = working_keyframes[drag_idx]
            .local_time_us
            .saturating_sub(bracket_start_us);
        let right_span = bracket_end_us.saturating_sub(working_keyframes[drag_idx].local_time_us);
        let (insert_at, mid_t, mid_v) = if left_span >= right_span {
            let mt = bracket_start_us + left_span / 2;
            let mv = 0.5 * (working_keyframes[start_idx].speed + working_keyframes[drag_idx].speed);
            (drag_idx, mt, mv)
        } else {
            let mt = working_keyframes[drag_idx].local_time_us + right_span / 2;
            let mv = 0.5 * (working_keyframes[drag_idx].speed + working_keyframes[end_idx].speed);
            (drag_idx + 1, mt, mv)
        };
        working_keyframes.insert(insert_at, VelocityKeyframe::linear(mid_t, mid_v));
        if insert_at <= drag_idx {
            drag_idx += 1;
            free_indices.push(insert_at);
        } else {
            free_indices.push(insert_at);
        }
    }

    let end_idx = working_keyframes
        .iter()
        .position(|k| k.local_time_us == bracket_end_us)?;

    let mut g = Vec::with_capacity(free_indices.len());
    let mut z0 = Vec::with_capacity(free_indices.len());
    let mut omega = Vec::with_capacity(free_indices.len());
    let mut lo = Vec::with_capacity(free_indices.len());
    let mut hi = Vec::with_capacity(free_indices.len());
    let bracket_span = bracket_end_us.saturating_sub(bracket_start_us).max(1) as f64;

    for &idx in &free_indices {
        let k_prev = &working_keyframes[idx - 1];
        let k_cur = &working_keyframes[idx];
        let k_next = &working_keyframes[idx + 1];
        let dt_l = k_cur.local_time_us.saturating_sub(k_prev.local_time_us) as f64;
        let dt_r = k_next.local_time_us.saturating_sub(k_cur.local_time_us) as f64;
        let wl = bezier_area_weights(
            f64::from(k_prev.handle_out[0]),
            1.0 - f64::from(k_cur.handle_in[0]),
        );
        let wr = bezier_area_weights(
            f64::from(k_cur.handle_out[0]),
            1.0 - f64::from(k_next.handle_in[0]),
        );
        let gi = dt_l * (wl[2] + wl[3]) + dt_r * (wr[0] + wr[1]);
        g.push(gi);
        z0.push(f64::from(k_cur.speed));
        let dist = (k_cur.local_time_us as f64 - drag_t as f64).abs();
        omega.push(1.0 / (dist + 0.15 * bracket_span));
        let in_off = f64::from(k_cur.handle_in[1]);
        let out_off = f64::from(k_cur.handle_out[1]);
        let li = min_v.max(min_v - in_off).max(min_v - out_off);
        let ui = max_v.min(max_v - in_off).min(max_v - out_off);
        lo.push(li.min(ui));
        hi.push(ui.max(li));
    }

    let k_dp = &working_keyframes[drag_idx - 1];
    let k_dc = &working_keyframes[drag_idx];
    let k_dn = &working_keyframes[drag_idx + 1];
    let dt_dl = k_dc.local_time_us.saturating_sub(k_dp.local_time_us) as f64;
    let dt_dr = k_dn.local_time_us.saturating_sub(k_dc.local_time_us) as f64;
    let w_dl = bezier_area_weights(
        f64::from(k_dp.handle_out[0]),
        1.0 - f64::from(k_dc.handle_in[0]),
    );
    let w_dr = bezier_area_weights(
        f64::from(k_dc.handle_out[0]),
        1.0 - f64::from(k_dn.handle_in[0]),
    );
    let g_drag = dt_dl * (w_dl[2] + w_dl[3]) + dt_dr * (w_dr[0] + w_dr[1]);

    let req_v = finite_clamp(f64::from(requested_speed), min_v, max_v, 1.0);
    working_keyframes[drag_idx].speed = req_v as f32;
    let base_area =
        total_curve_source_delta_us(working_keyframes, bracket_start_us, bracket_end_us);
    let free_cur_sum: f64 = (0..free_indices.len()).map(|r| g[r] * z0[r]).sum();
    let fixed_area = base_area - free_cur_sum;
    let r_min: f64 = (0..free_indices.len()).map(|r| g[r] * lo[r]).sum();
    let r_max: f64 = (0..free_indices.len()).map(|r| g[r] * hi[r]).sum();

    let mut desired_res = target_area - fixed_area;
    let mut final_drag_v = req_v;
    if (desired_res < r_min || desired_res > r_max) && g_drag > 1e-9 {
        let clamped_res = desired_res.clamp(r_min, r_max);
        let delta_area = desired_res - clamped_res;
        final_drag_v = (req_v + delta_area / g_drag).clamp(min_v, max_v);
        working_keyframes[drag_idx].speed = final_drag_v as f32;
        let recomputed =
            total_curve_source_delta_us(working_keyframes, bracket_start_us, bracket_end_us);
        desired_res = target_area - (recomputed - free_cur_sum);
    }

    let mut solved = vec![0.0f64; free_indices.len()];
    solve_bracket_waterfill(&z0, &g, &omega, &lo, &hi, desired_res, &mut solved);
    for (r, &idx) in free_indices.iter().enumerate() {
        working_keyframes[idx].speed = solved[r] as f32;
    }

    let after_area = total_curve_source_delta_us(
        &working_keyframes[start_idx..=end_idx],
        bracket_start_us,
        bracket_end_us,
    );

    Some(PinLockDeformResult {
        bracket_start_us,
        bracket_end_us,
        clamped_speed: final_drag_v as f32,
        residual_error_us: (after_area - target_area).abs(),
    })
}

pub const BURST_GAP_MAX_US: TimeUs = 450_000;
pub const CONTINUOUS_GAP_MAX_US: TimeUs = 2_800_000;

#[derive(Debug, Clone)]
pub struct AutoTwixtorKillConfig {
    pub v_min: f64,
    pub v_max: f64,
    pub post_impact_offset_us: TimeUs,
    pub whip_entry_speed: Option<f64>,
    pub whip_exit_speed: Option<f64>,
    pub weapon_bounce_source_us: Option<TimeUs>,
    pub engine: VelocityEngine,
}

impl Default for AutoTwixtorKillConfig {
    fn default() -> Self {
        Self {
            v_min: 0.09,
            v_max: 5.0,
            post_impact_offset_us: 50_000,
            whip_entry_speed: None,
            whip_exit_speed: None,
            weapon_bounce_source_us: None,
            engine: VelocityEngine::RifeV4,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FlowPulseConfig {
    pub entry_fraction: f64,
    pub entry_speed: f64,
    pub glide_speed: f64,
    pub exit_whip_speed: Option<f64>,
    pub engine: VelocityEngine,
}

impl Default for FlowPulseConfig {
    fn default() -> Self {
        Self {
            entry_fraction: 0.18,
            entry_speed: 3.4,
            glide_speed: 0.18,
            exit_whip_speed: None,
            engine: VelocityEngine::RifeV4,
        }
    }
}

#[derive(Clone, Copy)]
struct BracketSpan {
    ta: TimeUs,
    tb: TimeUs,
    va: f64,
    vb: f64,
    target_area: f64,
    min_v: f64,
    max_v: f64,
}

struct TwoPivotSpec {
    times: [TimeUs; 2],
    z0: [f64; 2],
    omega: [f64; 2],
    lo: [f64; 2],
    hi: [f64; 2],
    handles: [(f64, f64); 3],
}

struct SinglePivotSpec {
    time: TimeUs,
    handles: [(f64, f64); 2],
    bounds: (f64, f64),
}

fn push_plateau_bracket(keyframes: &mut Vec<VelocityKeyframe>, span: BracketSpan) {
    let BracketSpan {
        ta,
        tb,
        va,
        vb,
        target_area,
        min_v,
        max_v,
    } = span;
    if tb <= ta.saturating_add(2) {
        if let Some(prev) = keyframes.last_mut() {
            prev.handle_out = [0.33, 0.0];
        }
        keyframes.push(VelocityKeyframe {
            id: new_entity_id(),
            local_time_us: tb,
            speed: vb as f32,
            handle_in: [0.33, 0.0],
            handle_out: [0.33, 0.0],
        });
        return;
    }
    let dt = tb.saturating_sub(ta) as f64;
    let mean_v = (target_area / dt.max(1.0)).clamp(min_v, max_v);
    let margin = (mean_v - min_v).min(max_v - mean_v).max(1e-4);
    let eps = (0.45 * margin / (max_v - min_v).max(1e-4)).clamp(0.03, 0.22);
    let step = ((dt * eps).round() as TimeUs).max(1);
    let t_s1 = ta.saturating_add(step).min(tb.saturating_sub(2));
    let t_s2 = tb
        .saturating_sub(step)
        .max(t_s1.saturating_add(1))
        .min(tb.saturating_sub(1));
    let dt1 = t_s1.saturating_sub(ta) as f64;
    let dt2 = t_s2.saturating_sub(t_s1) as f64;
    let dt3 = tb.saturating_sub(t_s2) as f64;
    let w_lin = bezier_area_weights(0.33, 0.67);
    let g_plat = dt1 * (w_lin[2] + w_lin[3]) + dt2 + dt3 * (w_lin[0] + w_lin[1]);
    let fixed = dt1 * (w_lin[0] + w_lin[1]) * va + dt3 * (w_lin[2] + w_lin[3]) * vb;
    let p_plat = ((target_area - fixed) / g_plat.max(1e-9)).clamp(min_v, max_v);
    if let Some(prev) = keyframes.last_mut() {
        prev.handle_out = [0.33, 0.0];
    }
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: t_s1,
        speed: p_plat as f32,
        handle_in: [0.33, 0.0],
        handle_out: [0.33, 0.0],
    });
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: t_s2,
        speed: p_plat as f32,
        handle_in: [0.33, 0.0],
        handle_out: [0.33, 0.0],
    });
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: tb,
        speed: vb as f32,
        handle_in: [0.33, 0.0],
        handle_out: [0.33, 0.0],
    });
}

fn push_two_pivot_or_plateau(
    keyframes: &mut Vec<VelocityKeyframe>,
    span: BracketSpan,
    spec: TwoPivotSpec,
) {
    let [t_p1, t_p2] = spec.times;
    if t_p1 <= span.ta || t_p2 <= t_p1 || span.tb <= t_p2 {
        push_plateau_bracket(keyframes, span);
        return;
    }
    let dt1 = (t_p1 - span.ta) as f64;
    let dt2 = (t_p2 - t_p1) as f64;
    let dt3 = (span.tb - t_p2) as f64;
    let w1 = bezier_area_weights(spec.handles[0].0, 1.0 - spec.handles[0].1);
    let w2 = bezier_area_weights(spec.handles[1].0, 1.0 - spec.handles[1].1);
    let w3 = bezier_area_weights(spec.handles[2].0, 1.0 - spec.handles[2].1);
    let g1 = dt1 * (w1[2] + w1[3]) + dt2 * (w2[0] + w2[1]);
    let g2 = dt2 * (w2[2] + w2[3]) + dt3 * (w3[0] + w3[1]);
    let fixed = dt1 * (w1[0] + w1[1]) * span.va + dt3 * (w3[2] + w3[3]) * span.vb;
    let desired = span.target_area - fixed;
    let r_min = g1 * spec.lo[0] + g2 * spec.lo[1];
    let r_max = g1 * spec.hi[0] + g2 * spec.hi[1];
    if desired < r_min - 1.0 || desired > r_max + 1.0 {
        push_plateau_bracket(keyframes, span);
        return;
    }
    let mut solved = spec.z0;
    solve_bracket_waterfill(
        &spec.z0,
        &[g1, g2],
        &spec.omega,
        &spec.lo,
        &spec.hi,
        desired,
        &mut solved,
    );
    if let Some(prev) = keyframes.last_mut() {
        prev.handle_out = [spec.handles[0].0 as f32, 0.0];
    }
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: t_p1,
        speed: solved[0] as f32,
        handle_in: [spec.handles[0].1 as f32, 0.0],
        handle_out: [spec.handles[1].0 as f32, 0.0],
    });
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: t_p2,
        speed: solved[1] as f32,
        handle_in: [spec.handles[1].1 as f32, 0.0],
        handle_out: [spec.handles[2].0 as f32, 0.0],
    });
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: span.tb,
        speed: span.vb as f32,
        handle_in: [spec.handles[2].1 as f32, 0.0],
        handle_out: [0.33, 0.0],
    });
}

fn push_single_pivot_or_plateau(
    keyframes: &mut Vec<VelocityKeyframe>,
    span: BracketSpan,
    spec: SinglePivotSpec,
) {
    let t_piv = spec.time;
    if t_piv <= span.ta || span.tb <= t_piv {
        push_plateau_bracket(keyframes, span);
        return;
    }
    let dt_l = (t_piv - span.ta) as f64;
    let dt_r = (span.tb - t_piv) as f64;
    let [h_l, h_r] = spec.handles;
    let (lo, hi) = spec.bounds;
    let wl = bezier_area_weights(h_l.0, 1.0 - h_l.1);
    let wr = bezier_area_weights(h_r.0, 1.0 - h_r.1);
    let g_piv = dt_l * (wl[2] + wl[3]) + dt_r * (wr[0] + wr[1]);
    let fixed = dt_l * (wl[0] + wl[1]) * span.va + dt_r * (wr[2] + wr[3]) * span.vb;
    let p_raw = (span.target_area - fixed) / g_piv.max(1e-9);
    if p_raw >= lo && p_raw <= hi {
        if let Some(prev) = keyframes.last_mut() {
            prev.handle_out = [h_l.0 as f32, 0.0];
        }
        keyframes.push(VelocityKeyframe {
            id: new_entity_id(),
            local_time_us: t_piv,
            speed: p_raw as f32,
            handle_in: [h_l.1 as f32, 0.0],
            handle_out: [h_r.0 as f32, 0.0],
        });
        keyframes.push(VelocityKeyframe {
            id: new_entity_id(),
            local_time_us: span.tb,
            speed: span.vb as f32,
            handle_in: [h_r.1 as f32, 0.0],
            handle_out: [0.33, 0.0],
        });
    } else {
        push_plateau_bracket(keyframes, span);
    }
}

pub fn solve_auto_twixtor_kill_take(
    clip_duration_us: TimeUs,
    asset_duration_us: TimeUs,
    pin_targets: &[BeatPinTarget],
    config: &AutoTwixtorKillConfig,
) -> SolvedVelocityPlan {
    let min_v = finite_clamp(config.v_min, f64::from(MIN_VELOCITY_SPEED), 0.35, 0.09);
    let max_v = finite_clamp(
        config.v_max,
        min_v + 0.5,
        f64::from(MAX_VELOCITY_SPEED),
        5.0,
    );
    let dur = clip_duration_us.max(80_000);
    let post_offset = config.post_impact_offset_us.clamp(35_000, 65_000);

    let mut targets: Vec<BeatPinTarget> = pin_targets
        .iter()
        .filter(|p| p.local_time_us > 10_000 && p.local_time_us.saturating_add(10_000) < dur)
        .cloned()
        .collect();
    targets.sort_by_key(|p| p.local_time_us);
    targets.dedup_by(|b, a| b.local_time_us.saturating_sub(a.local_time_us) < 25_000);

    if targets.is_empty() {
        return solve_beat_pinned_velocity(
            dur,
            asset_duration_us,
            &[],
            VelocityStyleTemplate::PostKillFreezeWhip,
            config.engine,
            min_v,
            max_v,
        );
    }

    let first_t = targets[0].local_time_us as f64;
    let first_s = targets[0].source_time_us as f64;
    let head_mean = if config.whip_entry_speed.is_some() {
        2.15
    } else if config.weapon_bounce_source_us.is_some() {
        1.30
    } else {
        1.40
    };
    let desired_s0 = (first_s - head_mean * first_t).max(0.0);
    let min_s0 = (first_s - max_v * first_t).max(0.0);
    let max_s0 = (first_s - min_v * first_t).max(0.0);
    let source_in_us = desired_s0.clamp(min_s0, max_s0.max(min_s0)).round() as TimeUs;

    let mut knot_t = Vec::with_capacity(targets.len() + 2);
    let mut knot_s = Vec::with_capacity(targets.len() + 2);
    knot_t.push(0);
    knot_s.push(source_in_us as f64);
    for t in &targets {
        let prev_s = *knot_s.last().unwrap_or(&0.0);
        let dt = t.local_time_us.saturating_sub(*knot_t.last().unwrap_or(&0)) as f64;
        let lo_s = prev_s + min_v * dt;
        let hi_s = prev_s + max_v * dt;
        let clamped_s = (t.source_time_us as f64).clamp(lo_s, hi_s.max(lo_s));
        knot_t.push(t.local_time_us);
        knot_s.push(clamped_s);
    }

    let last_t = *knot_t.last().unwrap_or(&0);
    let last_s = *knot_s.last().unwrap_or(&0.0);
    let tail_dt = dur.saturating_sub(last_t) as f64;
    let tail_mean = if config.whip_exit_speed.is_some() {
        1.25
    } else {
        0.85
    };
    let asset_cap = if asset_duration_us > 0 {
        asset_duration_us as f64
    } else {
        last_s + max_v * tail_dt
    };
    let tail_s = (last_s + tail_mean * tail_dt)
        .min(asset_cap)
        .clamp(last_s + min_v * tail_dt, last_s + max_v * tail_dt);
    knot_t.push(dur);
    knot_s.push(tail_s);

    let bracket_count = knot_t.len() - 1;
    let mut is_burst_bracket = vec![false; bracket_count];
    for k in 0..targets.len().saturating_sub(1) {
        let delta_s = (knot_s[k + 2] - knot_s[k + 1]).max(0.0);
        if delta_s < BURST_GAP_MAX_US as f64 {
            is_burst_bracket[k + 1] = true;
        }
    }

    let mut knot_v = vec![1.0f64; knot_t.len()];
    let head_m = ((knot_s[1] - knot_s[0]) / knot_t[1].max(1) as f64).clamp(min_v, max_v);
    knot_v[0] = config
        .whip_entry_speed
        .map(|w| finite_clamp(w, 3.2, 4.0, 3.6).min(max_v))
        .unwrap_or_else(|| (head_m * 1.15).clamp(1.05, 2.6).min(max_v));

    for k in 0..targets.len() {
        let idx = k + 1;
        let left_m =
            (knot_s[idx] - knot_s[idx - 1]) / (knot_t[idx] - knot_t[idx - 1]).max(1) as f64;
        let right_m =
            (knot_s[idx + 1] - knot_s[idx]) / (knot_t[idx + 1] - knot_t[idx]).max(1) as f64;
        let in_burst = is_burst_bracket[idx] || (idx > 1 && is_burst_bracket[idx - 1]);
        knot_v[idx] = if in_burst {
            let burst_m = if is_burst_bracket[idx] {
                right_m
            } else {
                left_m
            };
            burst_m.clamp(0.85, 1.15).clamp(min_v, max_v)
        } else {
            (left_m.max(1.1) * 1.25).clamp(1.25, 2.35).min(max_v)
        };
    }

    let last_idx = knot_t.len() - 1;
    let tail_m = ((knot_s[last_idx] - knot_s[last_idx - 1])
        / (knot_t[last_idx] - knot_t[last_idx - 1]).max(1) as f64)
        .clamp(min_v, max_v);
    knot_v[last_idx] = config
        .whip_exit_speed
        .map(|w| finite_clamp(w, 3.2, 4.0, 3.6).min(max_v))
        .unwrap_or_else(|| (tail_m * 1.45).clamp(1.1, 3.0).min(max_v));

    let mut keyframes = Vec::with_capacity(bracket_count * 3 + 1);
    keyframes.push(VelocityKeyframe {
        id: new_entity_id(),
        local_time_us: knot_t[0],
        speed: knot_v[0] as f32,
        handle_in: [0.33, 0.0],
        handle_out: [0.33, 0.0],
    });

    for b in 0..bracket_count {
        let ta = knot_t[b];
        let tb = knot_t[b + 1];
        let dt = tb.saturating_sub(ta) as f64;
        let target_area = (knot_s[b + 1] - knot_s[b]).max(min_v * dt);
        let mean_v = (target_area / dt.max(1.0)).clamp(min_v, max_v);
        let va = knot_v[b];
        let vb = knot_v[b + 1];

        let span = BracketSpan {
            ta,
            tb,
            va,
            vb,
            target_area,
            min_v,
            max_v,
        };

        if b == 0 {
            let bounce = config.weapon_bounce_source_us.filter(|&wb| {
                let lead = targets[0].source_time_us.saturating_sub(wb);
                (1_000_000..=1_800_000).contains(&lead)
                    && wb >= source_in_us.saturating_add(80_000)
                    && dt >= 600_000.0
            });
            if let Some(wb_s) = bounce {
                let frac = ((wb_s as f64 - knot_s[0]) / (knot_s[1] - knot_s[0]).max(1.0))
                    .clamp(0.20, 0.55);
                let t_p1 = ta + ((dt * frac).round() as TimeUs);
                let t_p2 = ta + ((dt * (frac + 0.24).min(0.84)).round() as TimeUs);
                push_two_pivot_or_plateau(
                    &mut keyframes,
                    span,
                    TwoPivotSpec {
                        times: [t_p1, t_p2],
                        z0: [0.55f64.clamp(min_v, max_v), 1.95f64.clamp(min_v, max_v)],
                        omega: [0.25, 1.0],
                        lo: [0.40f64.max(min_v), 0.90f64.max(min_v)],
                        hi: [1.20f64.min(max_v), max_v],
                        handles: [(0.28, 0.72), (0.72, 0.28), (0.33, 0.67)],
                    },
                );
            } else {
                let t_piv = ta
                    + ((dt * 0.55).round() as TimeUs)
                        .clamp(1, tb.saturating_sub(ta).saturating_sub(1).max(1));
                let head_floor = if mean_v >= 0.75 {
                    0.70f64.max(min_v)
                } else {
                    min_v
                };
                let (h_l, h_r) = if config.whip_entry_speed.is_some() {
                    ((0.22, 0.78), (0.33, 0.67))
                } else {
                    ((0.35, 0.65), (0.65, 0.35))
                };
                push_single_pivot_or_plateau(
                    &mut keyframes,
                    span,
                    SinglePivotSpec {
                        time: t_piv,
                        handles: [h_l, h_r],
                        bounds: (head_floor, max_v),
                    },
                );
            }
        } else if is_burst_bracket[b] {
            let t_piv = ta
                + ((dt * 0.50).round() as TimeUs)
                    .clamp(1, tb.saturating_sub(ta).saturating_sub(1).max(1));
            push_single_pivot_or_plateau(
                &mut keyframes,
                span,
                SinglePivotSpec {
                    time: t_piv,
                    handles: [(0.33, 0.67), (0.33, 0.67)],
                    bounds: (0.85f64.max(min_v), 1.15f64.min(max_v)),
                },
            );
        } else if dt >= 140_000.0 {
            let eff_offset = post_offset.min(((dt * 0.30).round() as TimeUs).max(20_000));
            let t_p1 = ta + eff_offset;
            let t_p2 = (ta + ((dt * 0.62).round() as TimeUs))
                .max(t_p1 + 25_000)
                .min(tb.saturating_sub(25_000));
            let z_exit_pref = if b + 1 == bracket_count && config.whip_exit_speed.is_some() {
                (mean_v * 1.45).clamp(min_v, max_v)
            } else {
                (mean_v * 1.35).clamp(min_v, max_v)
            };
            push_two_pivot_or_plateau(
                &mut keyframes,
                span,
                TwoPivotSpec {
                    times: [t_p1, t_p2],
                    z0: [min_v, z_exit_pref],
                    omega: [0.02, 1.0],
                    lo: [min_v, min_v],
                    hi: [(min_v + 0.08).min(max_v), max_v],
                    handles: [(0.20, 0.80), (0.80, 0.20), (0.78, 0.22)],
                },
            );
        } else {
            push_plateau_bracket(&mut keyframes, span);
        }
    }

    let velocity = VelocityConfig {
        enabled: true,
        engine: config.engine,
        keyframes,
        ..VelocityConfig::default()
    }
    .sanitized();

    let mut anchors = Vec::with_capacity(targets.len());
    let mut pins = Vec::with_capacity(targets.len());
    let mut max_err = 0.0f64;
    for (idx, t) in targets.iter().enumerate() {
        let anchor_id = new_entity_id();
        let target_s = knot_s[idx + 1];
        let actual_s = source_in_us as f64
            + total_curve_source_delta_us(&velocity.keyframes, 0, t.local_time_us);
        max_err = max_err.max((actual_s - target_s).abs());
        anchors.push(ClipAnchor {
            id: anchor_id.clone(),
            source_time_us: target_s.round() as TimeUs,
            role: t.role,
            focus_uv: [0.5, 0.5],
            label: t.label.clone(),
        });
        pins.push(BeatPin {
            id: new_entity_id(),
            anchor_id,
            beat_marker_id: t.beat_marker_id.clone(),
            local_time_us: t.local_time_us,
            source_time_us: target_s.round() as TimeUs,
            style: VelocityStyleTemplate::PostKillFreezeWhip,
            locked: true,
        });
    }

    SolvedVelocityPlan {
        velocity,
        source_in_us,
        pins,
        anchors,
        max_pin_error_us: max_err,
    }
}

pub fn solve_flow_pulse_footage(
    clip_duration_us: TimeUs,
    segment_range: TimeRangeUs,
    config: &FlowPulseConfig,
) -> SolvedVelocityPlan {
    let dur = clip_duration_us.max(200_000);
    let frac = finite_clamp(config.entry_fraction, 0.15, 0.20, 0.18);
    let mut entry_v = finite_clamp(config.entry_speed, 3.0, 3.8, 3.4);
    let glide_v = finite_clamp(config.glide_speed, 0.14, 0.22, 0.18);
    let t_drop = ((dur as f64 * frac).round() as TimeUs).clamp(40_000, dur.saturating_sub(80_000));
    let tail_v = config
        .exit_whip_speed
        .map(|w| finite_clamp(w, 3.0, 4.0, 3.5))
        .unwrap_or(glide_v);

    let build_kfs = |ev: f64| -> Vec<VelocityKeyframe> {
        let mut kfs = vec![
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: 0,
                speed: ev as f32,
                handle_in: [0.33, 0.0],
                handle_out: [0.22, 0.0],
            },
            VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: t_drop,
                speed: glide_v as f32,
                handle_in: [0.78, 0.0],
                handle_out: [0.33, 0.0],
            },
        ];
        if config.exit_whip_speed.is_some() && dur > t_drop.saturating_add(160_000) {
            let t_lift = dur.saturating_sub(((dur as f64 * 0.14).round() as TimeUs).max(60_000));
            if t_lift > t_drop.saturating_add(40_000) {
                kfs.push(VelocityKeyframe {
                    id: new_entity_id(),
                    local_time_us: t_lift,
                    speed: glide_v as f32,
                    handle_in: [0.33, 0.0],
                    handle_out: [0.80, 0.0],
                });
            }
        }
        kfs.push(VelocityKeyframe {
            id: new_entity_id(),
            local_time_us: dur,
            speed: tail_v as f32,
            handle_in: [
                if config.exit_whip_speed.is_some() {
                    0.20
                } else {
                    0.33
                },
                0.0,
            ],
            handle_out: [0.33, 0.0],
        });
        kfs
    };

    let avail = segment_range.duration_us().max(250_000) as f64;
    let mut kfs = build_kfs(entry_v);
    let used = total_curve_source_delta_us(&kfs, 0, dur);
    if used > avail && entry_v > 1.2 {
        let scale = (avail / used).clamp(0.4, 1.0);
        entry_v = (entry_v * scale).clamp(1.2, 3.8);
        kfs = build_kfs(entry_v);
    }

    let velocity = VelocityConfig {
        enabled: true,
        engine: config.engine,
        keyframes: kfs,
        ..VelocityConfig::default()
    }
    .sanitized();

    SolvedVelocityPlan {
        velocity,
        source_in_us: segment_range.start_us,
        pins: Vec::new(),
        anchors: Vec::new(),
        max_pin_error_us: 0.0,
    }
}
