use std::path::Path;

use ffmpeg_next::codec::Context;
use ffmpeg_next::format::{self, Pixel};
use ffmpeg_next::media::Type as MediaType;
use ffmpeg_next::software::scaling::{Context as ScalerContext, Flags as ScaleFlags};
use ffmpeg_next::util::frame::video::Video as VideoFrame;
use vel_schema::{BeatKind, BeatMarker, BeatSource, NormalizedRect, US_PER_SECOND, new_entity_id};

use crate::MediaError;
use crate::encoders::ensure_ffmpeg_init;
use crate::streaming::extract_audio_pcm_48k_stereo;

pub fn scan_kill_highlights(
    video_path: &Path,
    killfeed_roi: NormalizedRect,
    max_markers: usize,
) -> Result<Vec<BeatMarker>, MediaError> {
    ensure_ffmpeg_init();
    let mut ictx = format::input(video_path)?;
    let stream = ictx
        .streams()
        .best(MediaType::Video)
        .ok_or(MediaError::Ffmpeg(ffmpeg_next::Error::StreamNotFound))?;
    let stream_idx = stream.index();
    let tb = stream.time_base();
    let avg_fps = {
        let r = stream.avg_frame_rate();
        if r.denominator() > 0 && r.numerator() > 0 {
            (r.numerator() as f64 / r.denominator() as f64).clamp(1.0, 240.0)
        } else {
            60.0
        }
    };
    let sample_stride = (avg_fps / 4.0).round().max(1.0) as u64;

    let dec_ctx = Context::from_parameters(stream.parameters())?;
    let mut decoder = dec_ctx.decoder().video()?;
    let width = decoder.width();
    let height = decoder.height();
    let expected_format = decoder.format();
    if width == 0 || height == 0 {
        return Ok(Vec::new());
    }

    let mut scaler = ScalerContext::get(
        expected_format,
        width,
        height,
        Pixel::RGBA,
        width,
        height,
        ScaleFlags::FAST_BILINEAR,
    )?;

    let roi_x = if killfeed_roi.x.is_finite() {
        killfeed_roi.x.clamp(0.0, 0.95)
    } else {
        0.0
    };
    let roi_y = if killfeed_roi.y.is_finite() {
        killfeed_roi.y.clamp(0.0, 0.95)
    } else {
        0.0
    };
    let roi_w = if killfeed_roi.width.is_finite() {
        killfeed_roi.width.clamp(0.05, 1.0)
    } else {
        0.25
    };
    let roi_h = if killfeed_roi.height.is_finite() {
        killfeed_roi.height.clamp(0.05, 1.0)
    } else {
        0.25
    };

    let roi_x0 = ((roi_x * width as f32).round() as usize).min(width as usize - 1);
    let roi_y0 = ((roi_y * height as f32).round() as usize).min(height as usize - 1);
    let roi_x1 = (((roi_x + roi_w).clamp(0.05, 1.0) * width as f32).round() as usize)
        .clamp(roi_x0 + 1, width as usize);
    let roi_y1 = (((roi_y + roi_h).clamp(0.05, 1.0) * height as f32).round() as usize)
        .clamp(roi_y0 + 1, height as usize);

    let mut decoded = VideoFrame::empty();
    let mut rgba_frame = VideoFrame::empty();
    let roi_cap = ((roi_x1 - roi_x0) / 2 + 1) * ((roi_y1 - roi_y0) / 2 + 1) * 3;
    let mut prev_roi: Vec<u8> = Vec::with_capacity(roi_cap);
    let mut cur_roi: Vec<u8> = Vec::with_capacity(roi_cap);
    let mut scores: Vec<(u64, f32)> = Vec::new();
    let mut frame_idx = 0u64;

    let mut drain_frames = |dec: &mut ffmpeg_next::decoder::Video| -> Result<(), MediaError> {
        while dec.receive_frame(&mut decoded).is_ok() {
            let current_idx = frame_idx;
            frame_idx += 1;
            if !current_idx.is_multiple_of(sample_stride) {
                continue;
            }
            if decoded.width() != width
                || decoded.height() != height
                || decoded.format() != expected_format
            {
                continue;
            }
            scaler.run(&decoded, &mut rgba_frame)?;
            let pts_us = decoded
                .timestamp()
                .filter(|&pts| pts >= 0)
                .map(|pts| {
                    let num = i128::from(pts)
                        * i128::from(tb.numerator().max(1))
                        * i128::from(US_PER_SECOND);
                    u64::try_from(num / i128::from(tb.denominator().max(1))).unwrap_or(u64::MAX)
                })
                .unwrap_or_else(|| ((current_idx as f64 / avg_fps) * US_PER_SECOND as f64) as u64);

            let stride = rgba_frame.stride(0);
            let data = rgba_frame.data(0);
            cur_roi.clear();
            let mut red_accent_count = 0u32;
            let mut total_px = 0u32;

            for y in (roi_y0..roi_y1).step_by(2) {
                let row = y * stride;
                for x in (roi_x0..roi_x1).step_by(2) {
                    let off = row + x * 4;
                    if off + 2 >= data.len() {
                        continue;
                    }
                    let r = data[off];
                    let g = data[off + 1];
                    let b = data[off + 2];
                    cur_roi.push(r);
                    cur_roi.push(g);
                    cur_roi.push(b);
                    if r > 175 && g < 95 && b < 95 {
                        red_accent_count += 1;
                    }
                    total_px += 1;
                }
            }

            if prev_roi.len() == cur_roi.len() && !cur_roi.is_empty() {
                let diff_sum: u64 = prev_roi
                    .iter()
                    .zip(cur_roi.iter())
                    .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                    .sum();
                let visual_delta = (diff_sum as f32) / (cur_roi.len() as f32 * 255.0);
                let red_ratio = (red_accent_count as f32) / (total_px.max(1) as f32);
                let score = visual_delta * 2.4 + red_ratio * 0.65;
                if score.is_finite() {
                    scores.push((pts_us, score));
                }
            }
            std::mem::swap(&mut prev_roi, &mut cur_roi);
        }
        Ok(())
    };

    for (pkt_stream, packet) in ictx.packets() {
        if pkt_stream.index() != stream_idx {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        drain_frames(&mut decoder)?;
    }
    let _ = decoder.send_eof();
    drain_frames(&mut decoder)?;

    if scores.is_empty() {
        return Ok(Vec::new());
    }

    if let Ok(Some(pcm)) = extract_audio_pcm_48k_stereo(video_path) {
        for (pts_us, score) in &mut scores {
            let center_sample =
                usize::try_from((u128::from(*pts_us) * 48_000) / u128::from(US_PER_SECOND))
                    .unwrap_or(usize::MAX)
                    .saturating_mul(2);
            let win = 48_000 / 8 * 2;
            let start = center_sample.saturating_sub(win).min(pcm.len());
            let end = center_sample.saturating_add(win).min(pcm.len());
            if end > start {
                let mut energy_sum = 0.0f32;
                let mut valid_count = 0usize;
                for &s in &pcm[start..end] {
                    if s.is_finite() {
                        energy_sum += s * s;
                        valid_count += 1;
                    }
                }
                if valid_count > 0 {
                    let rms = (energy_sum / valid_count as f32).sqrt();
                    if rms.is_finite() {
                        *score += rms * 0.45;
                    }
                }
            }
        }
    }

    let mean = scores.iter().map(|(_, s)| *s).sum::<f32>() / scores.len() as f32;
    let var = scores
        .iter()
        .map(|(_, s)| {
            let d = *s - mean;
            d * d
        })
        .sum::<f32>()
        / scores.len() as f32;
    let threshold = (mean + var.sqrt() * 1.15).max(0.06);
    let max_score = scores.iter().map(|(_, s)| *s).fold(threshold, f32::max);

    let mut markers = Vec::new();
    let mut last_marker_us: Option<u64> = None;
    let min_spacing_us = 1_200_000u64;

    for (idx, &(pts_us, score)) in scores.iter().enumerate() {
        let prev_s = idx.checked_sub(1).map(|i| scores[i].1).unwrap_or(0.0);
        let next_s = scores.get(idx + 1).map(|v| v.1).unwrap_or(0.0);
        if score >= threshold && score >= prev_s && score >= next_s {
            if let Some(prev_t) = last_marker_us
                && pts_us.saturating_sub(prev_t) < min_spacing_us
            {
                continue;
            }
            let energy = (score / max_score.max(1e-5)).clamp(0.55, 1.0);
            markers.push(BeatMarker {
                id: format!("kill_{}", new_entity_id()),
                time_us: pts_us,
                kind: BeatKind::Drop,
                energy,
                source: BeatSource::AutoFft,
            });
            last_marker_us = Some(pts_us);
            if markers.len() >= max_markers.max(1) {
                break;
            }
        }
    }

    Ok(markers)
}
