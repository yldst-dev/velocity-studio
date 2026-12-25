use vel_schema::velocity_solver::{invert_bezier_x, total_curve_source_delta_us};
use vel_schema::{
    AnchorRole, BeatBinding, BeatKind, BeatPin, BeatPinTarget, Clip, ClipParam, EffectNode,
    EffectParams, GameProfile, MAX_VELOCITY_SPEED, MIN_VELOCITY_SPEED, TimeUs, VelocityConfig,
    VelocityKeyframe, VelocityStyleTemplate, new_entity_id, solve_beat_pinned_velocity,
};

pub const EASY_EASE_INFLUENCE: f32 = 0.66;
pub const WHIP_INFLUENCE: f32 = 0.85;
pub const MIN_KEYFRAME_GAP_US: TimeUs = 10_000;

const THIRD: f32 = 1.0 / 3.0;
const FLAT_HANDLE: [f32; 2] = [0.33, 0.0];
const SAME_KEYFRAME_US: TimeUs = 1_000;
const PRESET_MIN_SPEED: f64 = 0.12;
const PRESET_MAX_SPEED: f64 = 6.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VelocityPreset {
    SlowDip,
    FreezeWhip,
    DoubleBounce,
    FlowRamp,
    MatchCut,
    KillDip,
}

impl VelocityPreset {
    pub const ALL: [Self; 6] = [
        Self::SlowDip,
        Self::FreezeWhip,
        Self::DoubleBounce,
        Self::FlowRamp,
        Self::MatchCut,
        Self::KillDip,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SlowDip => "Slow Dip",
            Self::FreezeWhip => "Freeze-Whip",
            Self::DoubleBounce => "Double Bounce",
            Self::FlowRamp => "Flow Ramp",
            Self::MatchCut => "Match Cut",
            Self::KillDip => "Kill Dip 200-15-400",
        }
    }

    fn template(self) -> Option<VelocityStyleTemplate> {
        Some(match self {
            Self::SlowDip => VelocityStyleTemplate::PreKillSlowDip,
            Self::FreezeWhip => VelocityStyleTemplate::PostKillFreezeWhip,
            Self::DoubleBounce => VelocityStyleTemplate::DoubleTapBounce,
            Self::FlowRamp => VelocityStyleTemplate::ConstantFlowRamp,
            Self::MatchCut => VelocityStyleTemplate::SpeedRampMatchCut,
            Self::KillDip => return None,
        })
    }

    pub fn apply(
        self,
        clip: &mut Clip,
        asset_duration_us: TimeUs,
        playhead_local_us: Option<TimeUs>,
    ) {
        match self.template() {
            Some(style) => apply_style(clip, asset_duration_us, style, playhead_local_us),
            None => {
                let hit_us = impact_local_us(clip, playhead_local_us);
                let pin = BeatPin {
                    id: new_entity_id(),
                    anchor_id: new_entity_id(),
                    beat_marker_id: None,
                    local_time_us: hit_us,
                    source_time_us: finite_source_us(clip, hit_us),
                    style: VelocityStyleTemplate::PostKillFreezeWhip,
                    locked: true,
                };
                clip.velocity.enabled = true;
                clip.velocity.keyframes = kill_dip(clip.duration_us, hit_us);
                clip.anchors.clear();
                clip.beat_pins = vec![pin.clone()];
                restore_pins(clip, &[pin]);
            }
        }
    }
}

fn finite_source_us(clip: &Clip, local_us: TimeUs) -> TimeUs {
    let raw = source_us_at(clip, local_us);
    if raw.is_finite() {
        raw.max(0.0).round() as TimeUs
    } else {
        clip.source_in_us
    }
}

fn impact_local_us(clip: &Clip, playhead_local_us: Option<TimeUs>) -> TimeUs {
    let low = clip.duration_us / 10;
    let high = low.saturating_mul(9);
    playhead_local_us
        .filter(|local_us| (low..=high).contains(local_us))
        .unwrap_or(clip.duration_us / 2)
}

pub fn apply_style(
    clip: &mut Clip,
    asset_duration_us: TimeUs,
    style: VelocityStyleTemplate,
    playhead_local_us: Option<TimeUs>,
) {
    let on_beat: Vec<BeatPinTarget> = clip
        .beat_pins
        .iter()
        .filter(|pin| pin.beat_marker_id.is_some())
        .map(|pin| BeatPinTarget {
            beat_marker_id: pin.beat_marker_id.clone(),
            local_time_us: pin.local_time_us,
            source_time_us: pin.source_time_us,
            role: AnchorRole::KillImpact,
            label: "Kill Pin".to_string(),
        })
        .collect();
    let from_markers: Vec<BeatPinTarget> = if on_beat.is_empty() {
        let low = clip.duration_us / 20;
        let high = clip.duration_us.saturating_sub(low);
        clip.markers
            .iter()
            .filter(|marker| (low..=high).contains(&marker.local_time_us))
            .map(|marker| BeatPinTarget {
                beat_marker_id: None,
                local_time_us: marker.local_time_us,
                source_time_us: finite_source_us(clip, marker.local_time_us),
                role: AnchorRole::KillImpact,
                label: "Marker Pin".to_string(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let targets = if !on_beat.is_empty() {
        on_beat
    } else if !from_markers.is_empty() {
        from_markers
    } else {
        let local_time_us = impact_local_us(clip, playhead_local_us);
        vec![BeatPinTarget {
            beat_marker_id: None,
            local_time_us,
            source_time_us: finite_source_us(clip, local_time_us),
            role: AnchorRole::KillImpact,
            label: "Impact".to_string(),
        }]
    };
    let solved = solve_beat_pinned_velocity(
        clip.duration_us,
        asset_duration_us,
        &targets,
        style,
        clip.velocity.engine,
        PRESET_MIN_SPEED,
        PRESET_MAX_SPEED,
    );
    clip.velocity.enabled = true;
    clip.velocity.keyframes = solved.velocity.keyframes;
    clip.source_in_us = solved.source_in_us;
    clip.anchors = solved.anchors;
    clip.beat_pins = solved.pins;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyframeEasing {
    EasyEase,
    Linear,
    Whip,
}

struct Segment {
    x1: f64,
    x2: f64,
    y: [f64; 4],
}

impl Segment {
    fn between(k0: &VelocityKeyframe, k1: &VelocityKeyframe) -> Self {
        let clamp = |value: f64| {
            if value.is_finite() {
                value.clamp(MIN_VELOCITY_SPEED.into(), MAX_VELOCITY_SPEED.into())
            } else {
                1.0
            }
        };
        let unit = |value: f32, fallback: f64| {
            if value.is_finite() {
                f64::from(value).clamp(0.0, 1.0)
            } else {
                fallback
            }
        };
        let offset = |value: f32| {
            if value.is_finite() {
                f64::from(value)
            } else {
                0.0
            }
        };
        let (y0, y3) = (clamp(k0.speed.into()), clamp(k1.speed.into()));
        Self {
            x1: unit(k0.handle_out[0], 0.33),
            x2: (1.0 - unit(k1.handle_in[0], 0.33)).clamp(0.0, 1.0),
            y: [
                y0,
                clamp(y0 + offset(k0.handle_out[1])),
                clamp(y3 + offset(k1.handle_in[1])),
                y3,
            ],
        }
    }

    fn speed_at(&self, x: f64) -> f64 {
        let speed = cut_cubic(self.y, invert_bezier_x(self.x1, self.x2, x)).at;
        if speed.is_finite() {
            speed.clamp(MIN_VELOCITY_SPEED.into(), MAX_VELOCITY_SPEED.into())
        } else {
            1.0
        }
    }
}

struct CubicCut {
    l1: f64,
    l2: f64,
    at: f64,
    r1: f64,
    r2: f64,
}

fn cut_cubic([p0, p1, p2, p3]: [f64; 4], u: f64) -> CubicCut {
    let mix = |a: f64, b: f64| a + (b - a) * u;
    let middle = mix(p1, p2);
    let (l1, r2) = (mix(p0, p1), mix(p2, p3));
    let (l2, r1) = (mix(l1, middle), mix(middle, r2));
    CubicCut {
        l1,
        l2,
        at: mix(l2, r1),
        r1,
        r2,
    }
}

pub fn is_retimed(velocity: &VelocityConfig) -> bool {
    velocity.enabled && !velocity.keyframes.is_empty()
}

pub fn speed_at(velocity: &VelocityConfig, local_us: TimeUs) -> f32 {
    if !is_retimed(velocity) {
        return 1.0;
    }
    let keyframes = &velocity.keyframes;
    let next = keyframes.partition_point(|kf| kf.local_time_us <= local_us);
    match (
        next.checked_sub(1).map(|index| &keyframes[index]),
        keyframes.get(next),
    ) {
        (Some(k0), Some(k1)) => {
            let span_us = k1.local_time_us.saturating_sub(k0.local_time_us);
            if span_us == 0 {
                return if k1.speed.is_finite() { k1.speed } else { 1.0 };
            }
            let x =
                (local_us.saturating_sub(k0.local_time_us) as f64 / span_us as f64).clamp(0.0, 1.0);
            Segment::between(k0, k1).speed_at(x) as f32
        }
        (Some(edge), None) | (None, Some(edge)) => {
            if edge.speed.is_finite() {
                edge.speed
            } else {
                1.0
            }
        }
        (None, None) => 1.0,
    }
}

pub fn source_offset_us(velocity: &VelocityConfig, from_us: TimeUs, to_us: TimeUs) -> f64 {
    if is_retimed(velocity) {
        total_curve_source_delta_us(&velocity.keyframes, from_us, to_us)
    } else {
        to_us as f64 - from_us as f64
    }
}

pub fn source_us_at(clip: &Clip, local_us: TimeUs) -> f64 {
    clip.source_in_us as f64 + source_offset_us(&clip.velocity, 0, local_us.min(clip.duration_us))
}

pub fn average_speed(clip: &Clip) -> f64 {
    source_offset_us(&clip.velocity, 0, clip.duration_us) / clip.duration_us.max(1) as f64
}

fn edge_keyframe(local_time_us: TimeUs, speed: f32) -> VelocityKeyframe {
    VelocityKeyframe {
        id: new_entity_id(),
        local_time_us,
        speed,
        handle_in: FLAT_HANDLE,
        handle_out: FLAT_HANDLE,
    }
}

fn sanitize_keyframe(kf: &mut VelocityKeyframe) {
    kf.speed = if kf.speed.is_finite() {
        kf.speed.clamp(MIN_VELOCITY_SPEED, MAX_VELOCITY_SPEED)
    } else {
        1.0
    };
    for handle in [&mut kf.handle_in, &mut kf.handle_out] {
        handle[0] = if handle[0].is_finite() {
            handle[0].clamp(0.0, 1.0)
        } else {
            0.33
        };
        if !handle[1].is_finite() {
            handle[1] = 0.0;
        }
    }
}

pub fn split_keyframes(
    keyframes: &[VelocityKeyframe],
    local_us: TimeUs,
) -> (Vec<VelocityKeyframe>, Vec<VelocityKeyframe>) {
    let Some(first) = keyframes.first() else {
        return (Vec::new(), Vec::new());
    };
    let count = keyframes.partition_point(|kf| kf.local_time_us < local_us);
    let mut left: Vec<VelocityKeyframe> = keyframes[..count]
        .iter()
        .cloned()
        .map(|mut kf| {
            sanitize_keyframe(&mut kf);
            kf
        })
        .collect();
    let mut right: Vec<VelocityKeyframe> = keyframes[count..]
        .iter()
        .map(|kf| {
            let mut copy = VelocityKeyframe {
                id: new_entity_id(),
                local_time_us: kf.local_time_us - local_us,
                ..kf.clone()
            };
            sanitize_keyframe(&mut copy);
            copy
        })
        .collect();
    let next = keyframes.get(count);
    if let Some(exact) = next.filter(|kf| kf.local_time_us == local_us) {
        let mut copy = VelocityKeyframe {
            id: new_entity_id(),
            ..exact.clone()
        };
        sanitize_keyframe(&mut copy);
        left.push(copy);
        return (left, right);
    }
    let previous = count.checked_sub(1).map(|index| &keyframes[index]);
    let raw_edge_speed = next.or(previous).unwrap_or(first).speed;
    let edge_speed = if raw_edge_speed.is_finite() {
        raw_edge_speed.clamp(MIN_VELOCITY_SPEED, MAX_VELOCITY_SPEED)
    } else {
        1.0
    };
    let mut left_edge = edge_keyframe(local_us, edge_speed);
    let mut right_edge = edge_keyframe(0, edge_speed);
    if let (Some(k0), Some(k1)) = (previous, next) {
        let span_us = k1.local_time_us.saturating_sub(k0.local_time_us);
        if span_us > 0 {
            let segment = Segment::between(k0, k1);
            let x = (local_us.saturating_sub(k0.local_time_us) as f64 / span_us as f64)
                .clamp(1e-6, 1.0 - 1e-6);
            let u = invert_bezier_x(segment.x1, segment.x2, x);
            let cx = cut_cubic([0.0, segment.x1, segment.x2, 1.0], u);
            let cy = cut_cubic(segment.y, u);
            let handle = |hx: f64, hy: f64| {
                let sx = if hx.is_finite() {
                    hx.clamp(0.0, 1.0)
                } else {
                    0.33
                };
                let sy = if hy.is_finite() { hy } else { 0.0 };
                [sx as f32, sy as f32]
            };
            let cut_speed = if cy.at.is_finite() {
                cy.at
                    .clamp(MIN_VELOCITY_SPEED.into(), MAX_VELOCITY_SPEED.into())
                    as f32
            } else {
                edge_speed
            };
            left_edge.speed = cut_speed;
            left_edge.handle_in = handle(1.0 - cx.l2 / x, cy.l2 - cy.at);
            right_edge.speed = cut_speed;
            right_edge.handle_out = handle((cx.r1 - x) / (1.0 - x), cy.r1 - cy.at);
            if let Some(kf) = left.last_mut() {
                kf.handle_out = handle(cx.l1 / x, cy.l1 - segment.y[0]);
            }
            if let Some(kf) = right.first_mut() {
                kf.handle_in = handle((1.0 - cx.r2) / (1.0 - x), cy.r2 - segment.y[3]);
            }
        }
    }
    left.push(left_edge);
    right.insert(0, right_edge);
    (left, right)
}

pub fn ensure_keyframes(velocity: &mut VelocityConfig, duration_us: TimeUs) {
    if velocity.keyframes.is_empty() {
        velocity.keyframes = vec![
            VelocityKeyframe::linear(0, 1.0),
            VelocityKeyframe::linear(duration_us.max(1), 1.0),
        ];
    }
    velocity.enabled = true;
}

pub fn insert_keyframe(
    velocity: &mut VelocityConfig,
    duration_us: TimeUs,
    local_us: TimeUs,
) -> usize {
    ensure_keyframes(velocity, duration_us);
    let local_us = local_us.min(duration_us);
    if let Some(existing) = velocity
        .keyframes
        .iter()
        .position(|kf| kf.local_time_us.abs_diff(local_us) < SAME_KEYFRAME_US)
    {
        return existing;
    }
    let (mut left, right) = split_keyframes(&velocity.keyframes, local_us);
    let index = left.len() - 1;
    left[index].handle_out = right[0].handle_out;
    let kept_ids = &velocity.keyframes[index..];
    left.extend(
        right
            .into_iter()
            .skip(1)
            .zip(kept_ids)
            .map(|(kf, kept)| VelocityKeyframe {
                id: kept.id.clone(),
                local_time_us: kf.local_time_us.saturating_add(local_us),
                ..kf
            }),
    );
    velocity.keyframes = left;
    index
}

pub fn remove_keyframes(velocity: &mut VelocityConfig, indices: &[usize]) {
    let mut index = 0;
    velocity.keyframes.retain(|_| {
        index += 1;
        !indices.contains(&(index - 1))
    });
    if velocity.keyframes.is_empty() {
        velocity.enabled = false;
    }
}

pub fn ease_keyframes(velocity: &mut VelocityConfig, indices: &[usize], easing: KeyframeEasing) {
    let speeds: Vec<f32> = velocity.keyframes.iter().map(|kf| kf.speed).collect();
    for &index in indices {
        let Some(kf) = velocity.keyframes.get_mut(index) else {
            continue;
        };
        let cur_speed = if speeds[index].is_finite() {
            speeds[index]
        } else {
            1.0
        };
        let slope_to = |neighbor: Option<&f32>| {
            neighbor
                .copied()
                .filter(|v| v.is_finite())
                .map_or(0.0, |v| (v - cur_speed) / 3.0)
        };
        (kf.handle_in, kf.handle_out) = match easing {
            KeyframeEasing::EasyEase => ([EASY_EASE_INFLUENCE, 0.0], [EASY_EASE_INFLUENCE, 0.0]),
            KeyframeEasing::Whip => ([WHIP_INFLUENCE, 0.0], [WHIP_INFLUENCE, 0.0]),
            KeyframeEasing::Linear => (
                [
                    THIRD,
                    slope_to(
                        index
                            .checked_sub(1)
                            .and_then(|previous| speeds.get(previous)),
                    ),
                ],
                [THIRD, slope_to(speeds.get(index + 1))],
            ),
        };
    }
}

pub fn move_keyframe(
    velocity: &mut VelocityConfig,
    duration_us: TimeUs,
    index: usize,
    local_us: TimeUs,
    speed: f32,
) {
    let low = match index.checked_sub(1) {
        Some(previous) => velocity
            .keyframes
            .get(previous)
            .map_or(0, |kf| kf.local_time_us.saturating_add(MIN_KEYFRAME_GAP_US)),
        None => 0,
    };
    let high = velocity.keyframes.get(index + 1).map_or(duration_us, |kf| {
        kf.local_time_us.saturating_sub(MIN_KEYFRAME_GAP_US)
    });
    if let Some(kf) = velocity.keyframes.get_mut(index) {
        if low <= high {
            kf.local_time_us = local_us.clamp(low, high);
        }
        if speed.is_finite() {
            kf.speed = speed.clamp(MIN_VELOCITY_SPEED, MAX_VELOCITY_SPEED);
        }
    }
}

fn scale_speed(kf: &mut VelocityKeyframe, factor: f64) {
    let base = if kf.speed.is_finite() {
        f64::from(kf.speed)
    } else {
        1.0
    };
    kf.speed = (base * factor).clamp(MIN_VELOCITY_SPEED.into(), MAX_VELOCITY_SPEED.into()) as f32;
    for handle in [&mut kf.handle_in, &mut kf.handle_out] {
        let dy = if handle[1].is_finite() {
            f64::from(handle[1]) * factor
        } else {
            0.0
        };
        handle[1] = if dy.is_finite() { dy as f32 } else { 0.0 };
    }
}

pub fn rescale_curve(velocity: &mut VelocityConfig, factor: f64) {
    if !factor.is_finite() || factor <= 1e-6 {
        return;
    }
    for kf in &mut velocity.keyframes {
        scale_speed(kf, factor);
        kf.local_time_us = (kf.local_time_us as f64 / factor).round() as TimeUs;
    }
}

fn fit_span(velocity: &mut VelocityConfig, from_us: TimeUs, to_us: TimeUs, target_us: f64) {
    if !target_us.is_finite() || to_us <= from_us {
        return;
    }
    let is_inside = |kf: &VelocityKeyframe| {
        kf.local_time_us > from_us.saturating_add(SAME_KEYFRAME_US)
            && kf.local_time_us.saturating_add(SAME_KEYFRAME_US) < to_us
    };
    if !velocity.keyframes.iter().any(is_inside) {
        insert_keyframe(velocity, to_us, from_us.midpoint(to_us));
    }
    let originals: Vec<(usize, f32, f32, f32)> = velocity
        .keyframes
        .iter()
        .enumerate()
        .filter(|(_, kf)| is_inside(kf))
        .map(|(i, kf)| {
            (
                i,
                if kf.speed.is_finite() { kf.speed } else { 1.0 },
                if kf.handle_in[1].is_finite() {
                    kf.handle_in[1]
                } else {
                    0.0
                },
                if kf.handle_out[1].is_finite() {
                    kf.handle_out[1]
                } else {
                    0.0
                },
            )
        })
        .collect();
    let apply_factor = |vel: &mut VelocityConfig, factor: f64| {
        for &(i, speed, hi, ho) in &originals {
            let kf = &mut vel.keyframes[i];
            kf.speed = (f64::from(speed) * factor)
                .clamp(MIN_VELOCITY_SPEED.into(), MAX_VELOCITY_SPEED.into())
                as f32;
            kf.handle_in[1] = (f64::from(hi) * factor) as f32;
            kf.handle_out[1] = (f64::from(ho) * factor) as f32;
        }
    };
    let (mut low, mut high) = (1e-3f64, 1e3f64);
    for _ in 0..48 {
        let factor = (low * high).sqrt();
        apply_factor(velocity, factor);
        if source_offset_us(velocity, from_us, to_us) < target_us {
            low = factor;
        } else {
            high = factor;
        }
    }
    apply_factor(velocity, (low * high).sqrt());
}

pub fn restore_pins(clip: &mut Clip, pins: &[BeatPin]) {
    let mut pins: Vec<&BeatPin> = pins
        .iter()
        .filter(|pin| pin.local_time_us <= clip.duration_us)
        .collect();
    pins.sort_by_key(|pin| pin.local_time_us);
    let Some(first) = pins.first() else {
        return;
    };
    for pin in &pins {
        insert_keyframe(&mut clip.velocity, clip.duration_us, pin.local_time_us);
    }
    let head_us = source_offset_us(&clip.velocity, 0, first.local_time_us);
    let source_in = first.source_time_us as f64 - head_us;
    if source_in.is_finite() && source_in < 0.0 && first.local_time_us > 4 * SAME_KEYFRAME_US {
        fit_span(
            &mut clip.velocity,
            0,
            first.local_time_us,
            first.source_time_us as f64,
        );
    }
    clip.source_in_us = if source_in.is_finite() {
        source_in.max(0.0).round() as TimeUs
    } else {
        0
    };
    for pair in pins.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let target_us = b.source_time_us as f64 - a.source_time_us as f64;
        if target_us > 0.0 && b.local_time_us > a.local_time_us.saturating_add(4 * SAME_KEYFRAME_US)
        {
            fit_span(
                &mut clip.velocity,
                a.local_time_us,
                b.local_time_us,
                target_us,
            );
        }
    }
}

pub fn kill_dip(duration_us: TimeUs, hit_us: TimeUs) -> Vec<VelocityKeyframe> {
    let duration_us = duration_us.max(100_000);
    let fifth = duration_us / 5;
    let hit_us = hit_us.clamp(fifth, fifth.saturating_mul(4));
    let ramp_us = (hit_us / 2).min((duration_us - hit_us) / 2).min(420_000);
    [
        (0, 2.0, [0.33, 0.0], [0.33, 0.0]),
        (hit_us - ramp_us, 2.0, [0.33, 0.0], [0.22, 0.0]),
        (hit_us, 0.15, [0.78, 0.0], [0.80, 0.0]),
        (
            hit_us.saturating_add(ramp_us),
            4.2,
            [0.20, 0.0],
            [0.33, 0.0],
        ),
        (duration_us, 4.2, [0.33, 0.0], [0.33, 0.0]),
    ]
    .into_iter()
    .map(
        |(local_time_us, speed, handle_in, handle_out)| VelocityKeyframe {
            handle_in,
            handle_out,
            ..edge_keyframe(local_time_us, speed)
        },
    )
    .collect()
}

pub fn insert_impact_dip(clip: &mut Clip, local_us: TimeUs) -> usize {
    let duration_us = clip.duration_us.max(120_000);
    let margin = (duration_us / 12).clamp(40_000, 180_000);
    let hit_us = local_us.clamp(margin, duration_us.saturating_sub(margin));
    let lead_us = (hit_us / 2).clamp(40_000, 240_000);
    let tail_us = ((duration_us - hit_us) / 2).clamp(40_000, 260_000);
    let source_at_hit = finite_source_us(clip, hit_us);
    ensure_keyframes(&mut clip.velocity, duration_us);
    let pre_us = hit_us.saturating_sub(lead_us);
    let post_us = hit_us.saturating_add(tail_us).min(duration_us);
    let pre_idx = insert_keyframe(&mut clip.velocity, duration_us, pre_us);
    if let Some(kf) = clip.velocity.keyframes.get_mut(pre_idx) {
        kf.speed = kf.speed.max(1.85);
        kf.handle_out = [0.22, 0.0];
    }
    let hit_idx = insert_keyframe(&mut clip.velocity, duration_us, hit_us);
    if let Some(kf) = clip.velocity.keyframes.get_mut(hit_idx) {
        kf.speed = 0.18;
        kf.handle_in = [0.78, 0.0];
        kf.handle_out = [0.82, 0.0];
    }
    let post_idx = insert_keyframe(&mut clip.velocity, duration_us, post_us);
    if let Some(kf) = clip.velocity.keyframes.get_mut(post_idx) {
        kf.speed = 3.8;
        kf.handle_in = [0.18, 0.0];
        kf.handle_out = [EASY_EASE_INFLUENCE, 0.0];
    }
    clip.beat_pins
        .retain(|pin| pin.local_time_us.abs_diff(hit_us) > 50_000);
    clip.beat_pins.push(BeatPin {
        id: new_entity_id(),
        anchor_id: new_entity_id(),
        beat_marker_id: None,
        local_time_us: hit_us,
        source_time_us: source_at_hit,
        style: VelocityStyleTemplate::PostKillFreezeWhip,
        locked: true,
    });
    clip.beat_pins.sort_by_key(|pin| pin.local_time_us);
    let pins = clip.beat_pins.clone();
    restore_pins(clip, &pins);
    clip.velocity
        .keyframes
        .iter()
        .position(|kf| kf.local_time_us.abs_diff(hit_us) < SAME_KEYFRAME_US)
        .unwrap_or(hit_idx)
}

pub fn sync_clip_to_markers(
    clip: &mut Clip,
    asset_duration_us: TimeUs,
    marker_locals: &[TimeUs],
    style: VelocityStyleTemplate,
) -> usize {
    let low = clip.duration_us / 20;
    let high = clip.duration_us.saturating_sub(low);
    let mut locals: Vec<TimeUs> = marker_locals
        .iter()
        .copied()
        .filter(|t| (low..=high).contains(t))
        .collect();
    locals.sort_unstable();
    locals.dedup_by(|b, a| b.saturating_sub(*a) < 80_000);
    if locals.is_empty() {
        return 0;
    }
    let targets: Vec<BeatPinTarget> = locals
        .iter()
        .map(|&local_time_us| BeatPinTarget {
            beat_marker_id: None,
            local_time_us,
            source_time_us: finite_source_us(clip, local_time_us),
            role: AnchorRole::KillImpact,
            label: "Marker Pin".to_string(),
        })
        .collect();
    let solved = solve_beat_pinned_velocity(
        clip.duration_us,
        asset_duration_us,
        &targets,
        style,
        clip.velocity.engine,
        PRESET_MIN_SPEED,
        PRESET_MAX_SPEED,
    );
    clip.velocity.enabled = true;
    clip.velocity.keyframes = solved.velocity.keyframes;
    clip.source_in_us = solved.source_in_us;
    clip.anchors = solved.anchors;
    clip.beat_pins = solved.pins;
    locals.len()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlurProfile {
    Off,
    Clean,
    Frag,
    Overdrive,
}

impl BlurProfile {
    pub const ALL: [Self; 4] = [Self::Off, Self::Clean, Self::Frag, Self::Overdrive];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Clean => "Clean",
            Self::Frag => "Frag",
            Self::Overdrive => "Overdrive",
        }
    }

    pub fn detect(blur: &vel_schema::MotionBlurConfig) -> Option<Self> {
        if !blur.enabled {
            return Some(Self::Off);
        }
        if !blur.couple_to_speed {
            return None;
        }
        Self::ALL.into_iter().skip(1).find(|profile| {
            let (shutter, amount, sens) = profile.params();
            (blur.shutter_angle - shutter).abs() <= 10.0
                && (blur.blur_amount - amount).abs() <= 0.12
                && (blur.sensitivity - sens).abs() <= 0.08
        })
    }

    fn params(self) -> (f32, f32, f32) {
        match self {
            Self::Off => (0.0, 0.0, 0.70),
            Self::Clean => (180.0, 0.70, 0.60),
            Self::Frag => (270.0, 1.15, 0.78),
            Self::Overdrive => (360.0, 1.65, 0.88),
        }
    }

    pub fn apply(self, clip: &mut Clip) {
        const BLUR_PARAMS: &[ClipParam] = &[
            ClipParam::ShutterAngle,
            ClipParam::BlurAmount,
            ClipParam::BlurSamples,
            ClipParam::BlurSensitivity,
        ];
        clip.adjust
            .param_tracks
            .retain(|track| !BLUR_PARAMS.contains(&track.param));
        if self == Self::Off {
            clip.motion_blur.enabled = false;
            return;
        }
        let (shutter_angle, blur_amount, sensitivity) = self.params();
        clip.motion_blur.enabled = true;
        clip.motion_blur.shutter_angle = shutter_angle;
        clip.motion_blur.blur_amount = blur_amount;
        clip.motion_blur.samples = match self {
            Self::Clean => 16,
            Self::Frag | Self::Overdrive => 32,
            Self::Off => 16,
        };
        clip.motion_blur.sensitivity = sensitivity;
        clip.motion_blur.couple_to_speed = true;
        clip.motion_blur.hud_protection.enabled = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmovieRecipe {
    ValorantFlick,
    PubgSniper,
    OverwatchRush,
}

impl FragmovieRecipe {
    pub const ALL: [Self; 3] = [Self::ValorantFlick, Self::PubgSniper, Self::OverwatchRush];

    pub fn label(self) -> &'static str {
        match self {
            Self::ValorantFlick => "Valorant Flick",
            Self::PubgSniper => "PUBG Sniper",
            Self::OverwatchRush => "Overwatch Rush",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::ValorantFlick => "Freeze-Whip  270° RSMB  Punch + Glow + Flash",
            Self::PubgSniper => "Slow Dip  180° RSMB  Shake + Crisp Flash",
            Self::OverwatchRush => "Double Bounce  360° RSMB  Glow + RGB + Zoom",
        }
    }

    pub fn apply(
        self,
        clip: &mut Clip,
        asset_duration_us: TimeUs,
        playhead_local_us: Option<TimeUs>,
    ) {
        let (preset, blur, game) = match self {
            Self::ValorantFlick => (
                VelocityPreset::FreezeWhip,
                BlurProfile::Frag,
                GameProfile::Valorant,
            ),
            Self::PubgSniper => (
                VelocityPreset::SlowDip,
                BlurProfile::Clean,
                GameProfile::Pubg,
            ),
            Self::OverwatchRush => (
                VelocityPreset::DoubleBounce,
                BlurProfile::Overdrive,
                GameProfile::Overwatch2,
            ),
        };
        preset.apply(clip, asset_duration_us, playhead_local_us);
        blur.apply(clip);
        clip.velocity.scene_cut_safe = true;
        clip.velocity.scene_change_threshold = game.scene_cut_threshold();
        clip.motion_blur.hud_protection.enabled = true;
        clip.motion_blur.hud_protection.preset_zones = game.hud_protection_zones();
        clip.effects
            .retain(|node| matches!(node.params, EffectParams::DepthSegmentationFx { .. }));
        let bind = |target: &str, kind: BeatKind, gain: f32, decay_ms: u32| {
            Some(BeatBinding {
                target_param: target.to_string(),
                marker_kind: kind,
                gain,
                decay_ms,
            })
        };
        let mut nodes = match self {
            Self::ValorantFlick => vec![
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::PunchZoom {
                        scale: 1.14,
                        anchor_x: 0.5,
                        anchor_y: 0.5,
                        attack_ms: 25,
                        release_ms: 220,
                    },
                    beat_binding: bind("scale", BeatKind::Kill, 0.16, 200),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DampedCameraShake {
                        amplitude_px: 14.0,
                        frequency_hz: 24.0,
                        damping: 10.5,
                        rotation_deg: 1.2,
                        mirror_edges: true,
                    },
                    beat_binding: bind("amplitude_px", BeatKind::Kill, 1.0, 220),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DualKawaseGlow {
                        threshold: 0.68,
                        intensity: 0.95,
                        radius: 2.8,
                        iterations: 3,
                    },
                    beat_binding: bind("intensity", BeatKind::Drop, 0.7, 260),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::RadialRgbSplit {
                        amount_px: 4.5,
                        angle_deg: 0.0,
                        falloff: 2.2,
                    },
                    beat_binding: bind("amount_px", BeatKind::Kill, 0.85, 160),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::KillFlashPulse {
                        exposure_ev: 1.1,
                        contrast: 1.14,
                        desaturate: 0.18,
                        attack_ms: 18,
                        release_ms: 170,
                    },
                    beat_binding: bind("exposure_ev", BeatKind::Kill, 1.0, 170),
                },
            ],
            Self::PubgSniper => vec![
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DampedCameraShake {
                        amplitude_px: 18.0,
                        frequency_hz: 19.0,
                        damping: 8.5,
                        rotation_deg: 1.6,
                        mirror_edges: true,
                    },
                    beat_binding: bind("amplitude_px", BeatKind::Kill, 1.15, 280),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::PunchZoom {
                        scale: 1.09,
                        anchor_x: 0.5,
                        anchor_y: 0.5,
                        attack_ms: 30,
                        release_ms: 260,
                    },
                    beat_binding: bind("scale", BeatKind::Kill, 0.10, 240),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::KillFlashPulse {
                        exposure_ev: 0.85,
                        contrast: 1.22,
                        desaturate: 0.25,
                        attack_ms: 20,
                        release_ms: 190,
                    },
                    beat_binding: bind("exposure_ev", BeatKind::Kill, 0.9, 190),
                },
            ],
            Self::OverwatchRush => vec![
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::PunchZoom {
                        scale: 1.18,
                        anchor_x: 0.5,
                        anchor_y: 0.5,
                        attack_ms: 20,
                        release_ms: 180,
                    },
                    beat_binding: bind("scale", BeatKind::Kick, 0.18, 180),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DampedCameraShake {
                        amplitude_px: 16.0,
                        frequency_hz: 26.0,
                        damping: 9.5,
                        rotation_deg: 1.8,
                        mirror_edges: true,
                    },
                    beat_binding: bind("amplitude_px", BeatKind::Drop, 1.1, 240),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::DualKawaseGlow {
                        threshold: 0.60,
                        intensity: 1.25,
                        radius: 3.4,
                        iterations: 3,
                    },
                    beat_binding: bind("intensity", BeatKind::Drop, 0.9, 280),
                },
                EffectNode {
                    id: new_entity_id(),
                    enabled: true,
                    params: EffectParams::RadialRgbSplit {
                        amount_px: 7.0,
                        angle_deg: 0.0,
                        falloff: 1.9,
                    },
                    beat_binding: bind("amount_px", BeatKind::Kick, 1.0, 180),
                },
            ],
        };
        clip.effects.append(&mut nodes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nan_handles_and_extreme_durations_never_produce_nan_or_overflow() {
        let mut vel = VelocityConfig {
            enabled: true,
            keyframes: vec![
                VelocityKeyframe {
                    id: "k0".to_string(),
                    local_time_us: 0,
                    speed: f32::NAN,
                    handle_in: [f32::NAN, f32::INFINITY],
                    handle_out: [f32::NAN, f32::NEG_INFINITY],
                },
                VelocityKeyframe {
                    id: "k1".to_string(),
                    local_time_us: 2_000_000,
                    speed: f32::INFINITY,
                    handle_in: [f32::NAN, f32::NAN],
                    handle_out: [0.33, 0.0],
                },
            ],
            ..VelocityConfig::default()
        };
        let mid = speed_at(&vel, 1_000_000);
        assert!(mid.is_finite() && (MIN_VELOCITY_SPEED..=MAX_VELOCITY_SPEED).contains(&mid));

        let (left, right) = split_keyframes(&vel.keyframes, 1_000_000);
        assert!(left.iter().chain(&right).all(|kf| kf.speed.is_finite()
            && kf.handle_in[0].is_finite()
            && kf.handle_in[1].is_finite()
            && kf.handle_out[0].is_finite()
            && kf.handle_out[1].is_finite()));

        rescale_curve(&mut vel, 1.5);
        assert!(vel.keyframes.iter().all(|kf| kf.speed.is_finite()));

        let dip = kill_dip(u64::MAX - 10, u64::MAX / 2);
        assert_eq!(dip.len(), 5);
        assert!(
            dip.windows(2)
                .all(|w| w[0].local_time_us <= w[1].local_time_us)
        );
    }
}
