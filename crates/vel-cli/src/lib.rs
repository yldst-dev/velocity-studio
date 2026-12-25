use std::sync::Arc;

use vel_gpu::{
    EvaluatedImpactState, FrameRenderParams, GpuContext, LinearRenderGraph, VelocityTimeLut,
    compute_luma_sad_rgba8, is_hard_scene_cut,
};
use vel_schema::{MotionBlurConfig, Rational, TimeUs, VelocityConfig};

pub struct SyntheticSequence {
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub hard_cut_frame: usize,
    pub frames: Vec<Vec<u8>>,
}

pub fn generate_synthetic_120fps_sequence(
    width: u32,
    height: u32,
    frame_count: usize,
    hard_cut_frame: usize,
) -> SyntheticSequence {
    let mut frames = Vec::with_capacity(frame_count);
    let cx = (width / 2) as i32;
    let cy = (height / 2) as i32;

    for f in 0..frame_count {
        let mut buf = vec![0u8; (width * height * 4) as usize];
        let post_cut = f >= hard_cut_frame;

        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let (r, g, b) = if post_cut {
                    let grad = ((x * 90) / width.max(1)) as u8;
                    (170u8.saturating_add(grad / 3), 125u8, 65u8)
                } else {
                    let tile = (((x / 16) + (y / 16)) % 2) as u8 * 8;
                    (18 + tile, 22 + tile, 32 + tile)
                };
                buf[idx] = r;
                buf[idx + 1] = g;
                buf[idx + 2] = b;
                buf[idx + 3] = 255;
            }
        }

        if !post_cut {
            let box_w = 34i32;
            let box_h = 34i32;
            let box_x = 18 + (f as i32) * 14;
            let box_y = cy - box_h / 2;

            for y in box_y.max(0)..(box_y + box_h).min(height as i32) {
                for x in box_x.max(0)..(box_x + box_w).min(width as i32) {
                    let idx = ((y as u32 * width + x as u32) * 4) as usize;
                    let stripe = if ((x - box_x) / 6) % 2 == 0 { 245 } else { 205 };
                    buf[idx] = stripe;
                    buf[idx + 1] = 88;
                    buf[idx + 2] = 64;
                    buf[idx + 3] = 255;
                }
            }
        } else {
            let bar_x = 40 + ((f - hard_cut_frame) as i32) * 8;
            for y in 20..(height as i32 - 20) {
                for x in bar_x.max(0)..(bar_x + 28).min(width as i32) {
                    let idx = ((y as u32 * width + x as u32) * 4) as usize;
                    buf[idx] = 48;
                    buf[idx + 1] = 210;
                    buf[idx + 2] = 235;
                    buf[idx + 3] = 255;
                }
            }
        }

        draw_static_crosshair(&mut buf, width, height, cx, cy);
        frames.push(buf);
    }

    SyntheticSequence {
        width,
        height,
        fps: Rational::FPS_120,
        hard_cut_frame,
        frames,
    }
}

pub fn draw_static_crosshair(buf: &mut [u8], width: u32, height: u32, cx: i32, cy: i32) {
    let set_px = |b: &mut [u8], x: i32, y: i32, rgb: [u8; 3]| {
        if x >= 0 && y >= 0 && x < width as i32 && y < height as i32 {
            let idx = ((y as u32 * width + x as u32) * 4) as usize;
            b[idx] = rgb[0];
            b[idx + 1] = rgb[1];
            b[idx + 2] = rgb[2];
            b[idx + 3] = 255;
        }
    };

    for d in -7i32..=7 {
        if d.abs() >= 2 {
            set_px(buf, cx + d, cy, [40, 255, 130]);
            set_px(buf, cx, cy + d, [40, 255, 130]);
        }
    }
    set_px(buf, cx, cy, [255, 255, 255]);
}

pub struct HeadlessRenderReport {
    pub rendered_frames: Vec<Vec<u8>>,
    pub total_non_finite_pixels: usize,
    pub detected_scene_cuts: usize,
}

pub fn render_synthetic_sequence_headless(
    seq: &SyntheticSequence,
    velocity: &VelocityConfig,
    motion_blur: &MotionBlurConfig,
    output_fps: Rational,
    timeline_duration_us: TimeUs,
) -> Result<HeadlessRenderReport, vel_gpu::GpuError> {
    let ctx = Arc::new(GpuContext::new_headless_blocking()?);
    let mut graph = LinearRenderGraph::new(ctx);
    let lut = VelocityTimeLut::build(velocity, timeline_duration_us, 0, seq.fps);
    let out_frame_dur = output_fps.frame_duration_us().max(1);
    let out_frame_count = timeline_duration_us.div_ceil(out_frame_dur) as usize;
    let last_src = seq.frames.len().saturating_sub(1);

    let mut rendered_frames = Vec::with_capacity(out_frame_count);
    let mut total_non_finite_pixels = 0usize;
    let mut detected_scene_cuts = 0usize;

    for i in 0..out_frame_count {
        let t_us = output_fps.frames_to_us(i as u64);
        let sample = lut.sample(t_us);
        let idx_a = (sample.frame_a as usize).min(last_src);
        let idx_b = (sample.frame_b as usize).min(last_src);
        let sad = compute_luma_sad_rgba8(
            &seq.frames[idx_a],
            &seq.frames[idx_b],
            seq.width,
            seq.height,
        );
        let scene_cut = is_hard_scene_cut(sad, velocity.scene_change_threshold);
        if scene_cut {
            detected_scene_cuts += 1;
        }

        let params = FrameRenderParams {
            width: seq.width,
            height: seq.height,
            phase: sample.phase,
            is_scene_cut: scene_cut,
            motion_blur: motion_blur.clone(),
            impact: EvaluatedImpactState::default(),
        };

        let out = graph.render_rgba8_pair(&seq.frames[idx_a], &seq.frames[idx_b], &params, true)?;
        total_non_finite_pixels += out.non_finite_linear_pixels;
        rendered_frames.push(out.rgba8_srgb);
    }

    Ok(HeadlessRenderReport {
        rendered_frames,
        total_non_finite_pixels,
        detected_scene_cuts,
    })
}

pub fn compute_region_psnr_db(a: &[u8], b: &[u8], width: u32, coords: &[(u32, u32)]) -> f64 {
    if coords.is_empty() {
        return 99.0;
    }
    let mut mse_sum = 0.0f64;
    let mut count = 0usize;
    for &(x, y) in coords {
        let Some(idx) = y
            .checked_mul(width)
            .and_then(|row| row.checked_add(x))
            .and_then(|px| px.checked_mul(4))
            .map(|b| b as usize)
        else {
            continue;
        };
        if idx.saturating_add(3) >= a.len() || idx.saturating_add(3) >= b.len() {
            continue;
        }
        for c in 0..3 {
            let diff = f64::from(a[idx + c]) - f64::from(b[idx + c]);
            mse_sum += diff * diff;
            count += 1;
        }
    }
    let mse = mse_sum / (count.max(1) as f64);
    if mse <= 1e-9 {
        return 99.0;
    }
    10.0 * ((255.0 * 255.0) / mse).log10()
}

pub fn crosshair_pixel_coords(width: u32, height: u32) -> Vec<(u32, u32)> {
    let cx = (width / 2) as i32;
    let cy = (height / 2) as i32;
    let mut coords = vec![(cx as u32, cy as u32)];
    for d in -7i32..=7 {
        if d.abs() >= 2 {
            coords.push(((cx + d) as u32, cy as u32));
            coords.push((cx as u32, (cy + d) as u32));
        }
    }
    coords
}
