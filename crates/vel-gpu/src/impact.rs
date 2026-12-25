use std::f32::consts::{PI, TAU};

use vel_schema::{BeatBinding, BeatMarker, EffectNode, EffectParams, TimeUs};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvaluatedImpactState {
    pub zoom_scale: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub shake_x_px: f32,
    pub shake_y_px: f32,
    pub shake_rot_rad: f32,
    pub mirror_edges: bool,
    pub rgb_amount_px: f32,
    pub rgb_falloff: f32,
    pub rgb_angle_rad: f32,
    pub glow_enabled: bool,
    pub glow_threshold: f32,
    pub glow_intensity: f32,
    pub glow_radius: f32,
    pub glow_iterations: u32,
    pub flash_exposure_gain: f32,
    pub flash_contrast: f32,
    pub flash_desaturate: f32,
    pub radial_blur_amount: f32,
    pub depth_fx_enabled: bool,
    pub depth_scan_progress: f32,
    pub depth_scan_width: f32,
    pub depth_scan_intensity: f32,
    pub depth_scan_color: [f32; 3],
    pub depth_bokeh_radius_px: f32,
    pub depth_focal_depth: f32,
    pub depth_fog_density: f32,
    pub depth_fog_color: [f32; 3],
    pub depth_protect_hud: bool,
    pub fg_glow_enabled: bool,
    pub fg_rim_color: [f32; 3],
    pub fg_rim_width_px: f32,
    pub fg_rim_intensity: f32,
    pub fg_bg_desaturate: f32,
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

impl EvaluatedImpactState {
    pub fn sanitized(self) -> Self {
        let def = Self::default();
        let color = |rgb: [f32; 3], fallback: [f32; 3]| {
            [
                finite_or(rgb[0], fallback[0]).clamp(0.0, 4.0),
                finite_or(rgb[1], fallback[1]).clamp(0.0, 4.0),
                finite_or(rgb[2], fallback[2]).clamp(0.0, 4.0),
            ]
        };
        Self {
            zoom_scale: finite_or(self.zoom_scale, def.zoom_scale).clamp(0.5, 4.0),
            anchor_x: finite_or(self.anchor_x, def.anchor_x).clamp(0.0, 1.0),
            anchor_y: finite_or(self.anchor_y, def.anchor_y).clamp(0.0, 1.0),
            shake_x_px: finite_or(self.shake_x_px, 0.0).clamp(-512.0, 512.0),
            shake_y_px: finite_or(self.shake_y_px, 0.0).clamp(-512.0, 512.0),
            shake_rot_rad: finite_or(self.shake_rot_rad, 0.0).clamp(-PI, PI),
            mirror_edges: self.mirror_edges,
            rgb_amount_px: finite_or(self.rgb_amount_px, 0.0).clamp(0.0, 128.0),
            rgb_falloff: finite_or(self.rgb_falloff, def.rgb_falloff).clamp(1.0, 6.0),
            rgb_angle_rad: finite_or(self.rgb_angle_rad, 0.0),
            glow_enabled: self.glow_enabled,
            glow_threshold: finite_or(self.glow_threshold, def.glow_threshold).clamp(0.0, 4.0),
            glow_intensity: finite_or(self.glow_intensity, 0.0).clamp(0.0, 10.0),
            glow_radius: finite_or(self.glow_radius, def.glow_radius).clamp(1.0, 8.0),
            glow_iterations: self.glow_iterations.clamp(1, 4),
            flash_exposure_gain: finite_or(self.flash_exposure_gain, 1.0).clamp(0.0, 16.0),
            flash_contrast: finite_or(self.flash_contrast, 1.0).clamp(0.5, 2.5),
            flash_desaturate: finite_or(self.flash_desaturate, 0.0).clamp(0.0, 1.0),
            radial_blur_amount: finite_or(self.radial_blur_amount, 0.0).clamp(0.0, 0.15),
            depth_fx_enabled: self.depth_fx_enabled,
            depth_scan_progress: finite_or(self.depth_scan_progress, -1.0).clamp(-1.0, 1.0),
            depth_scan_width: finite_or(self.depth_scan_width, def.depth_scan_width)
                .clamp(0.008, 0.25),
            depth_scan_intensity: finite_or(self.depth_scan_intensity, 0.0).clamp(0.0, 12.0),
            depth_scan_color: color(self.depth_scan_color, def.depth_scan_color),
            depth_bokeh_radius_px: finite_or(self.depth_bokeh_radius_px, 0.0).clamp(0.0, 24.0),
            depth_focal_depth: finite_or(self.depth_focal_depth, def.depth_focal_depth)
                .clamp(0.0, 1.0),
            depth_fog_density: finite_or(self.depth_fog_density, 0.0).clamp(0.0, 4.0),
            depth_fog_color: color(self.depth_fog_color, def.depth_fog_color),
            depth_protect_hud: self.depth_protect_hud,
            fg_glow_enabled: self.fg_glow_enabled,
            fg_rim_color: color(self.fg_rim_color, def.fg_rim_color),
            fg_rim_width_px: finite_or(self.fg_rim_width_px, def.fg_rim_width_px).clamp(0.5, 10.0),
            fg_rim_intensity: finite_or(self.fg_rim_intensity, 0.0).clamp(0.0, 10.0),
            fg_bg_desaturate: finite_or(self.fg_bg_desaturate, 0.0).clamp(0.0, 1.0),
        }
    }
}

impl Default for EvaluatedImpactState {
    fn default() -> Self {
        Self {
            zoom_scale: 1.0,
            anchor_x: 0.5,
            anchor_y: 0.5,
            shake_x_px: 0.0,
            shake_y_px: 0.0,
            shake_rot_rad: 0.0,
            mirror_edges: true,
            rgb_amount_px: 0.0,
            rgb_falloff: 2.0,
            rgb_angle_rad: 0.0,
            glow_enabled: false,
            glow_threshold: 0.85,
            glow_intensity: 0.0,
            glow_radius: 2.0,
            glow_iterations: 2,
            flash_exposure_gain: 1.0,
            flash_contrast: 1.0,
            flash_desaturate: 0.0,
            radial_blur_amount: 0.0,
            depth_fx_enabled: false,
            depth_scan_progress: -1.0,
            depth_scan_width: 0.045,
            depth_scan_intensity: 0.0,
            depth_scan_color: [0.22, 0.65, 1.0],
            depth_bokeh_radius_px: 0.0,
            depth_focal_depth: 0.72,
            depth_fog_density: 0.0,
            depth_fog_color: [0.06, 0.09, 0.16],
            depth_protect_hud: true,
            fg_glow_enabled: false,
            fg_rim_color: [0.35, 0.72, 1.0],
            fg_rim_width_px: 2.5,
            fg_rim_intensity: 0.0,
            fg_bg_desaturate: 0.0,
        }
    }
}

pub fn evaluate_impact_effects(
    effects: &[EffectNode],
    markers: &[BeatMarker],
    timeline_time_us: TimeUs,
) -> EvaluatedImpactState {
    let mut state = EvaluatedImpactState::default();

    for node in effects {
        if !node.enabled {
            continue;
        }
        let beat_pulse = node
            .beat_binding
            .as_ref()
            .map(|binding| sample_beat_envelope(binding, markers, timeline_time_us));

        match &node.params {
            EffectParams::PunchZoom {
                scale,
                anchor_x,
                anchor_y,
                attack_ms,
                release_ms,
            } => {
                let env = match (&node.beat_binding, beat_pulse) {
                    (Some(binding), Some((dt_s, energy))) => {
                        asymmetric_pulse(dt_s, *attack_ms, *release_ms)
                            * energy
                            * finite_or(binding.gain, 1.0)
                    }
                    _ => 1.0,
                };
                let delta = (finite_or(*scale, 1.0) - 1.0) * finite_or(env, 0.0).clamp(0.0, 2.5);
                state.zoom_scale = (state.zoom_scale + delta).clamp(0.5, 4.0);
                state.anchor_x = finite_or(*anchor_x, 0.5).clamp(0.0, 1.0);
                state.anchor_y = finite_or(*anchor_y, 0.5).clamp(0.0, 1.0);
            }
            EffectParams::DampedCameraShake {
                amplitude_px,
                frequency_hz,
                damping,
                rotation_deg,
                mirror_edges,
            } => {
                let (dt_s, amp_scale) = match (&node.beat_binding, beat_pulse) {
                    (Some(binding), Some((dt_s, energy))) => {
                        (f64::from(dt_s), energy * finite_or(binding.gain, 1.0))
                    }
                    (Some(_), None) => (0.0, 0.0),
                    (None, _) => (timeline_time_us as f64 / 1_000_000.0, 1.0),
                };
                let amp_scale = finite_or(amp_scale, 0.0);
                let amplitude = finite_or(*amplitude_px, 0.0);
                let freq = finite_or(*frequency_hz, 12.0).clamp(0.5, 120.0);
                let damp = finite_or(*damping, 6.0).clamp(0.1, 100.0);
                let rot_deg = finite_or(*rotation_deg, 0.0);
                if amp_scale > 0.0 {
                    let decay = if node.beat_binding.is_some() {
                        (-damp * dt_s as f32).exp()
                    } else {
                        1.0
                    };
                    let omega = f64::from(TAU) * f64::from(freq);
                    let ph_x = ((omega * dt_s) % f64::from(TAU)) as f32;
                    let ph_y = ((omega * 1.17 * dt_s + 1.1) % f64::from(TAU)) as f32;
                    let ph_r = ((omega * 0.85 * dt_s) % f64::from(TAU)) as f32;
                    let sx = amplitude * amp_scale * decay * ph_x.cos();
                    let sy = amplitude * 0.72 * amp_scale * decay * ph_y.sin();
                    let rot = rot_deg.to_radians() * amp_scale * decay * ph_r.sin();
                    state.shake_x_px += finite_or(sx, 0.0);
                    state.shake_y_px += finite_or(sy, 0.0);
                    state.shake_rot_rad += finite_or(rot, 0.0);
                    state.mirror_edges = *mirror_edges;
                }
            }
            EffectParams::DualKawaseGlow {
                threshold,
                intensity,
                radius,
                iterations,
            } => {
                let mod_factor = match (&node.beat_binding, beat_pulse) {
                    (Some(binding), Some((dt_s, energy))) => {
                        let decay_s = (binding.decay_ms.max(1) as f32) / 1000.0;
                        (-dt_s / decay_s * 3.0).exp() * energy * finite_or(binding.gain, 1.0)
                    }
                    (Some(_), None) => 0.0,
                    (None, _) => 1.0,
                };
                let effective = (finite_or(*intensity, 0.0) * finite_or(mod_factor, 0.0)).max(0.0);
                if effective > 0.001 {
                    state.glow_enabled = true;
                    state.glow_threshold = finite_or(*threshold, 0.85).clamp(0.0, 4.0);
                    state.glow_intensity += effective;
                    state.glow_radius = finite_or(*radius, 2.0).clamp(1.0, 8.0);
                    state.glow_iterations = (*iterations).clamp(1, 4);
                }
            }
            EffectParams::RadialRgbSplit {
                amount_px,
                angle_deg,
                falloff,
            } => {
                let mod_factor = match (&node.beat_binding, beat_pulse) {
                    (Some(binding), Some((dt_s, energy))) => {
                        let decay_s = (binding.decay_ms.max(1) as f32) / 1000.0;
                        (-dt_s / decay_s * 3.0).exp() * energy * finite_or(binding.gain, 1.0)
                    }
                    (Some(_), None) => 0.0,
                    (None, _) => 1.0,
                };
                state.rgb_amount_px +=
                    (finite_or(*amount_px, 0.0) * finite_or(mod_factor, 0.0)).max(0.0);
                state.rgb_falloff = finite_or(*falloff, 2.0).clamp(1.0, 6.0);
                state.rgb_angle_rad = finite_or(*angle_deg, 0.0).to_radians();
            }
            EffectParams::DepthSegmentationFx {
                depth,
                foreground_glow,
            } => {
                if depth.enabled {
                    state.depth_fx_enabled = true;
                    state.depth_bokeh_radius_px =
                        finite_or(depth.bokeh_radius_px, 0.0).clamp(0.0, 24.0);
                    state.depth_focal_depth = finite_or(depth.focal_depth, 0.72).clamp(0.0, 1.0);
                    state.depth_fog_density = finite_or(depth.fog_density, 0.0).clamp(0.0, 4.0);
                    state.depth_fog_color = depth.fog_color;
                    state.depth_protect_hud = depth.protect_hud;
                    if depth.scan_wave_enabled {
                        let dur_s = (depth.scan_wave_duration_ms.max(40) as f32) / 1000.0;
                        let (progress, amp) = match (&node.beat_binding, beat_pulse) {
                            (Some(binding), Some((dt_s, energy))) => {
                                if dt_s <= dur_s {
                                    (
                                        1.0 - (dt_s / dur_s).clamp(0.0, 1.0),
                                        energy * finite_or(binding.gain, 1.0),
                                    )
                                } else {
                                    (-1.0, 0.0)
                                }
                            }
                            (Some(_), None) => (-1.0, 0.0),
                            (None, _) => {
                                let t_sec = ((timeline_time_us as f64 / 1_000_000.0)
                                    % f64::from(dur_s))
                                    as f32;
                                (1.0 - (t_sec / dur_s).clamp(0.0, 1.0), 1.0)
                            }
                        };
                        let amp = finite_or(amp, 0.0);
                        if progress >= 0.0 && amp > 0.001 {
                            state.depth_scan_progress = progress;
                            state.depth_scan_width =
                                finite_or(depth.scan_wave_width, 0.045).clamp(0.008, 0.25);
                            state.depth_scan_intensity =
                                (finite_or(depth.scan_wave_intensity, 0.0) * amp).clamp(0.0, 12.0);
                            state.depth_scan_color = depth.scan_wave_color;
                        }
                    }
                }
                if foreground_glow.enabled {
                    let mod_factor = match (&node.beat_binding, beat_pulse) {
                        (Some(binding), Some((dt_s, energy))) => {
                            let decay_s = (binding.decay_ms.max(1) as f32) / 1000.0;
                            (-dt_s / decay_s * 2.4).exp() * energy * finite_or(binding.gain, 1.0)
                        }
                        (Some(_), None) => 0.0,
                        (None, _) => 1.0,
                    };
                    let mod_factor = finite_or(mod_factor, 0.0);
                    let bg_desat = finite_or(foreground_glow.bg_desaturate, 0.0);
                    if mod_factor > 0.001 || bg_desat > 0.001 {
                        state.fg_glow_enabled = true;
                        state.fg_rim_color = foreground_glow.rim_color;
                        state.fg_rim_width_px =
                            finite_or(foreground_glow.rim_width_px, 2.5).clamp(0.5, 10.0);
                        state.fg_rim_intensity = (finite_or(foreground_glow.rim_intensity, 0.0)
                            * mod_factor)
                            .clamp(0.0, 10.0);
                        state.fg_bg_desaturate = bg_desat.clamp(0.0, 1.0);
                    }
                }
            }
            EffectParams::KillFlashPulse {
                exposure_ev,
                contrast,
                desaturate,
                attack_ms,
                release_ms,
            } => {
                let env = match (&node.beat_binding, beat_pulse) {
                    (Some(binding), Some((dt_s, energy))) => {
                        asymmetric_pulse(dt_s, *attack_ms, *release_ms)
                            * energy
                            * finite_or(binding.gain, 1.0)
                    }
                    (Some(_), None) => 0.0,
                    (None, _) => 1.0,
                };
                let env = finite_or(env, 0.0).clamp(0.0, 2.5);
                if env > 0.001 {
                    state.flash_exposure_gain *=
                        2.0f32.powf((finite_or(*exposure_ev, 0.0) * env).clamp(-3.0, 3.5));
                    state.flash_contrast = (state.flash_contrast
                        + (finite_or(*contrast, 1.0) - 1.0) * env)
                        .clamp(0.5, 2.5);
                    state.flash_desaturate = (state.flash_desaturate
                        + finite_or(*desaturate, 0.0).clamp(0.0, 1.0) * env)
                        .clamp(0.0, 1.0);
                }
            }
            EffectParams::ShutterFlicker {
                frequency_hz,
                duty_cycle,
            } => {
                let freq = finite_or(*frequency_hz, 0.0).clamp(0.0, 60.0);
                let duty = finite_or(*duty_cycle, 0.5).clamp(0.05, 0.95);
                if freq > 0.001 {
                    let cycles = f64::from(freq) * (timeline_time_us as f64 / 1_000_000.0);
                    if (cycles + 1e-3).rem_euclid(1.0) < f64::from(duty) {
                        state.flash_exposure_gain = 0.0;
                    }
                }
            }
        }
    }

    state.sanitized()
}

fn sample_beat_envelope(
    binding: &BeatBinding,
    markers: &[BeatMarker],
    time_us: TimeUs,
) -> (f32, f32) {
    let decay_us = u64::from(binding.decay_ms.max(1)) * 1_000;
    let mut best: Option<(f32, f32)> = None;

    for marker in markers {
        if marker.kind != binding.marker_kind || marker.time_us > time_us {
            continue;
        }
        let dt_us = time_us - marker.time_us;
        if dt_us <= decay_us.saturating_mul(4) {
            let dt_s = dt_us as f32 / 1_000_000.0;
            let energy = if marker.energy.is_finite() {
                marker.energy.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if best.is_none_or(|(prev_dt, _)| dt_s < prev_dt) {
                best = Some((dt_s, energy));
            }
        }
    }

    best.unwrap_or((10.0, 0.0))
}

fn asymmetric_pulse(dt_s: f32, attack_ms: u32, release_ms: u32) -> f32 {
    let attack_s = (attack_ms.max(1) as f32) / 1000.0;
    let release_s = (release_ms.max(1) as f32) / 1000.0;
    if dt_s < 0.0 {
        return 0.0;
    }
    if dt_s <= attack_s {
        let u = dt_s / attack_s;
        1.0 - (1.0 - u) * (1.0 - u)
    } else {
        let u = ((dt_s - attack_s) / release_s).clamp(0.0, 1.0);
        let inv = 1.0 - u;
        inv * inv * inv
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SpatialImpactContext<'a> {
    pub intensity: f32,
    pub speed: f32,
    pub local_time_us: TimeUs,
    pub clip_duration_us: TimeUs,
    pub frame_width: u32,
    pub frame_height: u32,
    pub whip_entry: bool,
    pub whip_exit: bool,
    pub is_scene_cut: bool,
    pub kill_pins_local_us: &'a [TimeUs],
    pub anchor_uv: [f32; 2],
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = (edge1 - edge0).max(1e-6);
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn apply_spatial_velocity_impact(
    state: &mut EvaluatedImpactState,
    ctx: &SpatialImpactContext<'_>,
) {
    if ctx.is_scene_cut || !ctx.intensity.is_finite() || ctx.intensity <= 0.001 {
        return;
    }
    let intensity = ctx.intensity.clamp(0.0, 1.0);
    let safe_speed = if ctx.speed.is_finite() {
        ctx.speed.max(0.0)
    } else {
        1.0
    };
    let anchor_x = if ctx.anchor_uv[0].is_finite() {
        ctx.anchor_uv[0].clamp(0.1, 0.9)
    } else {
        0.5
    };
    let anchor_y = if ctx.anchor_uv[1].is_finite() {
        ctx.anchor_uv[1].clamp(0.1, 0.9)
    } else {
        0.5
    };
    let speed_pump = smoothstep(2.6, 4.0, safe_speed);
    let entry_pump = if ctx.whip_entry && ctx.local_time_us < 180_000 {
        let u = ctx.local_time_us as f32 / 180_000.0;
        0.5 * (1.0 + (PI * u).cos())
    } else {
        0.0
    };
    let rem_us = ctx.clip_duration_us.saturating_sub(ctx.local_time_us);
    let exit_pump = if ctx.whip_exit && rem_us < 160_000 {
        let u = rem_us as f32 / 160_000.0;
        0.5 * (1.0 + (PI * u).cos())
    } else {
        0.0
    };
    let whip_pump = speed_pump.max(entry_pump).max(exit_pump);
    if whip_pump > 0.001 {
        state.zoom_scale = (state.zoom_scale + 0.055 * intensity * whip_pump).clamp(0.5, 4.0);
        state.anchor_x = anchor_x;
        state.anchor_y = anchor_y;
    }

    let w = ctx.frame_width.max(320) as f32;
    let h = ctx.frame_height.max(180) as f32;
    let mut touched_post_kill = false;
    for &pin_us in ctx.kill_pins_local_us {
        let Some(dt_us) = ctx.local_time_us.checked_sub(pin_us) else {
            continue;
        };
        if dt_us > 125_000 {
            continue;
        }
        touched_post_kill = true;
        let dt_s = dt_us as f32 / 1_000_000.0;
        let fade = 1.0 - smoothstep(0.090, 0.125, dt_s);
        let decay = (-20.0 * dt_s).exp() * fade;
        let amp = w * (0.006 + 0.006 * intensity) * intensity;
        state.shake_x_px += amp * decay * (TAU * 16.0 * dt_s).sin();
        state.shake_y_px += amp * 0.72 * decay * (TAU * 17.2 * dt_s + 0.7).cos();
        state.shake_rot_rad += 0.007 * intensity * decay * (TAU * 15.0 * dt_s).sin();
        state.radial_blur_amount =
            (state.radial_blur_amount + 0.022 * intensity * (-22.0 * dt_s).exp() * fade).min(0.06);

        if dt_us <= 45_000 {
            let u = dt_s / 0.045;
            let pop = (1.0 - u) * (1.0 - u);
            state.flash_exposure_gain =
                (state.flash_exposure_gain * (1.0 + 0.18 * intensity * pop)).min(2.2);
            state.flash_contrast = (state.flash_contrast + 0.12 * intensity * pop).clamp(0.5, 2.5);
        }
    }

    if touched_post_kill {
        state.anchor_x = anchor_x;
        state.anchor_y = anchor_y;
    }

    let has_shake = state.shake_x_px.abs() > 0.01
        || state.shake_y_px.abs() > 0.01
        || state.shake_rot_rad.abs() > 1e-4;
    if has_shake {
        let overscale = 1.0
            + (state.shake_x_px.abs() / w + state.shake_y_px.abs() / h + state.shake_rot_rad.abs())
                * 1.12;
        state.zoom_scale = state.zoom_scale.max(overscale).clamp(0.5, 4.0);
        state.mirror_edges = true;
    }
    *state = state.sanitized();
}
