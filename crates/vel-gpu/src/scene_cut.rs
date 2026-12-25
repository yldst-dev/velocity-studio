use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameDiscontinuity {
    pub mean_luma_delta: f32,
    pub structural_sad: f32,
}

pub fn compute_discontinuity_nv12(
    y_a: &[u8],
    y_b: &[u8],
    width: u32,
    height: u32,
) -> FrameDiscontinuity {
    let w = width as usize;
    let h = height as usize;
    let Some(pixels) = w.checked_mul(h) else {
        return FrameDiscontinuity {
            mean_luma_delta: 0.0,
            structural_sad: 0.0,
        };
    };
    if w < 8 || h < 8 || y_a.len() < pixels || y_b.len() < pixels {
        return FrameDiscontinuity {
            mean_luma_delta: 0.0,
            structural_sad: 0.0,
        };
    }
    let sx = (w / 64).max(1);
    let sy = (h / 36).max(1);
    let mut sum_a = 0.0f64;
    let mut sum_b = 0.0f64;
    let mut count = 0u64;
    let mut y = 0usize;
    while y < h {
        let row = y * w;
        let mut x = 0usize;
        while x < w {
            sum_a += f64::from(y_a[row + x]);
            sum_b += f64::from(y_b[row + x]);
            count += 1;
            x += sx;
        }
        y += sy;
    }
    if count == 0 {
        return FrameDiscontinuity {
            mean_luma_delta: 0.0,
            structural_sad: 0.0,
        };
    }
    let mean_a = sum_a / count as f64;
    let mean_b = sum_b / count as f64;
    let mean_luma_delta = ((mean_b - mean_a).abs() / 255.0) as f32;

    let mut struct_diff = 0.0f64;
    let mut y = 0usize;
    while y < h {
        let row = y * w;
        let mut x = 0usize;
        while x < w {
            let da = f64::from(y_a[row + x]) - mean_a;
            let db = f64::from(y_b[row + x]) - mean_b;
            struct_diff += (da - db).abs() / 255.0;
            x += sx;
        }
        y += sy;
    }
    FrameDiscontinuity {
        mean_luma_delta,
        structural_sad: (struct_diff / count as f64) as f32,
    }
}

pub fn flash_blur_gain(mean_luma_delta: f32, flash_threshold: f32) -> f32 {
    if !mean_luma_delta.is_finite() {
        return 1.0;
    }
    let t = if flash_threshold.is_finite() {
        flash_threshold.clamp(0.05, 0.9)
    } else {
        0.35
    };
    let lo = t * 0.75;
    let hi = (t * 1.35).max(lo + 0.02);
    let u = ((mean_luma_delta - lo) / (hi - lo)).clamp(0.0, 1.0);
    let smooth = u * u * (3.0 - 2.0 * u);
    1.0 - 0.85 * smooth
}

pub fn subframe_blend_ratio(instant_speed: f32) -> f32 {
    if !instant_speed.is_finite() {
        return 0.0;
    }
    let u = ((instant_speed - 1.0) / 1.0).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *slot = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

pub fn accumulate_subframes_linear_rgba8(
    frames: &[(&[u8], &[u8])],
    weights: &[f32],
    width: u32,
    height: u32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let Some(pixels) = w.checked_mul(h) else {
        return Vec::new();
    };
    let Some(acc_len) = pixels.checked_mul(3) else {
        return Vec::new();
    };
    let Some(rgba_len) = pixels.checked_mul(4) else {
        return Vec::new();
    };
    if frames.is_empty() || frames.len() != weights.len() || pixels == 0 {
        return Vec::new();
    }
    let lut = srgb_to_linear_lut();
    let mut acc = vec![0.0f32; acc_len];
    let mut w_sum = 0.0f32;
    let chroma_stride = w.div_ceil(2).saturating_mul(2).max(2);

    for (&(y_plane, uv_plane), &weight) in frames.iter().zip(weights.iter()) {
        if !weight.is_finite() || weight <= 1e-5 || y_plane.len() < pixels {
            continue;
        }
        let uv_rows = uv_plane.len() / chroma_stride;
        let max_uv_row = uv_rows.saturating_sub(1);
        w_sum += weight;
        for row in 0..h {
            let y_row = &y_plane[row * w..row * w + w];
            let uv_base = (row / 2).min(max_uv_row) * chroma_stride;
            let out_row = &mut acc[row * w * 3..(row + 1) * w * 3];
            for (col, &y_byte) in y_row.iter().enumerate() {
                let y = (f32::from(y_byte) - 16.0) * (255.0 / 219.0);
                let (cb, cr) = if uv_rows > 0 {
                    let pair = ((col / 2) * 2).min(chroma_stride - 2);
                    (
                        (f32::from(uv_plane[uv_base + pair]) - 128.0) * (255.0 / 224.0),
                        (f32::from(uv_plane[uv_base + pair + 1]) - 128.0) * (255.0 / 224.0),
                    )
                } else {
                    (0.0, 0.0)
                };
                let r = (y + 1.5748 * cr).round().clamp(0.0, 255.0) as usize;
                let g = (y - 0.187324 * cb - 0.468124 * cr)
                    .round()
                    .clamp(0.0, 255.0) as usize;
                let b = (y + 1.8556 * cb).round().clamp(0.0, 255.0) as usize;
                let dst = col * 3;
                out_row[dst] += lut[r] * weight;
                out_row[dst + 1] += lut[g] * weight;
                out_row[dst + 2] += lut[b] * weight;
            }
        }
    }

    let inv = 1.0 / w_sum.max(1e-5);
    let mut rgba = Vec::with_capacity(rgba_len);
    for px in acc.as_chunks::<3>().0 {
        rgba.push(linear_to_srgb_u8(px[0] * inv));
        rgba.push(linear_to_srgb_u8(px[1] * inv));
        rgba.push(linear_to_srgb_u8(px[2] * inv));
        rgba.push(255);
    }
    rgba
}

pub fn compute_luma_sad_rgba8(frame_a: &[u8], frame_b: &[u8], width: u32, height: u32) -> f32 {
    let stride_x = (width / 64).max(1) as usize;
    let stride_y = (height / 36).max(1) as usize;
    let w = width as usize;
    let h = height as usize;
    let Some(required) = w.checked_mul(h).and_then(|p| p.checked_mul(4)) else {
        return 0.0;
    };

    if w == 0 || h == 0 || frame_a.len() < required || frame_b.len() < required {
        return 0.0;
    }

    let mut total_diff = 0.0f64;
    let mut samples = 0u64;

    let mut y = 0usize;
    while y < h {
        let mut x = 0usize;
        while x < w {
            let idx = (y * w + x) * 4;
            let la = 0.2126 * f64::from(frame_a[idx])
                + 0.7152 * f64::from(frame_a[idx + 1])
                + 0.0722 * f64::from(frame_a[idx + 2]);
            let lb = 0.2126 * f64::from(frame_b[idx])
                + 0.7152 * f64::from(frame_b[idx + 1])
                + 0.0722 * f64::from(frame_b[idx + 2]);
            total_diff += (la - lb).abs() / 255.0;
            samples += 1;
            x += stride_x;
        }
        y += stride_y;
    }

    if samples == 0 {
        0.0
    } else {
        (total_diff / samples as f64) as f32
    }
}

pub fn is_hard_scene_cut(sad: f32, threshold: f32) -> bool {
    if !sad.is_finite() {
        return false;
    }
    let t = if threshold.is_finite() {
        threshold.clamp(0.0, 1.0)
    } else {
        0.35
    };
    sad >= t
}
