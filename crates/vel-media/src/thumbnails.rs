use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use image_webp::{ColorType, WebPEncoder};

use crate::MediaError;
use crate::streaming::StreamingVideoDecoder;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_path(target: &Path, suffix: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = target.as_os_str().to_os_string();
    name.push(format!(".{}.{}.{}", std::process::id(), seq, suffix));
    PathBuf::from(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilmstripInfo {
    pub frame_count: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub file_bytes: u64,
}

pub fn generate_video_filmstrip_webp(
    video_path: &Path,
    output_webp_path: &Path,
    tile_width: u32,
    tile_height: u32,
    max_tiles: u32,
) -> Result<FilmstripInfo, MediaError> {
    let mut decoder = StreamingVideoDecoder::open(video_path)?;
    let total = decoder.total_frames.max(1);
    let tile_count = max_tiles
        .clamp(1, 12)
        .min(u32::try_from(total).unwrap_or(u32::MAX))
        .max(1);
    let tw = tile_width.clamp(32, 320);
    let th = tile_height.clamp(18, 180);
    let strip_w = tw * tile_count;
    let mut strip_rgb = vec![0u8; (strip_w as usize) * (th as usize) * 3];

    for t in 0..tile_count {
        let frame_idx = if tile_count == 1 {
            0
        } else {
            ((u128::from(t) * u128::from(total.saturating_sub(1))) / u128::from(tile_count - 1))
                .min(u128::from(total.saturating_sub(1))) as u64
        };
        let nv12 = decoder.decode_nv12_at(frame_idx)?;
        let sw = nv12.width.max(1) as usize;
        let sh = nv12.height.max(1) as usize;
        let uv_w = sw.div_ceil(2);
        let uv_h = (nv12.uv_plane.len() / (uv_w * 2).max(1)).max(1);

        for dy in 0..th {
            let sy = (((dy as usize) * sh) / (th as usize)).min(sh - 1);
            let uy = (sy / 2).min(uv_h - 1);
            for dx in 0..tw {
                let sx = (((dx as usize) * sw) / (tw as usize)).min(sw - 1);
                let ux = (sx / 2).min(uv_w.saturating_sub(1));
                let y_raw = nv12.y_plane.get(sy * sw + sx).copied().unwrap_or(16);
                let y_val = (f32::from(y_raw) - 16.0) * (255.0 / 219.0);
                let uv_idx = (uy * uv_w + ux) * 2;
                let cb_raw = nv12.uv_plane.get(uv_idx).copied().unwrap_or(128);
                let cr_raw = nv12.uv_plane.get(uv_idx + 1).copied().unwrap_or(128);
                let cb = (f32::from(cb_raw) - 128.0) * (255.0 / 224.0);
                let cr = (f32::from(cr_raw) - 128.0) * (255.0 / 224.0);
                let r = (y_val + 1.5748 * cr).clamp(0.0, 255.0) as u8;
                let g = (y_val - 0.187324 * cb - 0.468124 * cr).clamp(0.0, 255.0) as u8;
                let b = (y_val + 1.8556 * cb).clamp(0.0, 255.0) as u8;

                let dst_x = (t * tw + dx) as usize;
                let dst_off = ((dy as usize) * (strip_w as usize) + dst_x) * 3;
                strip_rgb[dst_off] = r;
                strip_rgb[dst_off + 1] = g;
                strip_rgb[dst_off + 2] = b;
            }
        }
    }

    if let Some(parent) = output_webp_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_tmp_path(output_webp_path, "webp.tmp");
    let write_res = (|| -> Result<(), MediaError> {
        let file = File::create(&tmp_path)?;
        let writer = BufWriter::new(file);
        let encoder = WebPEncoder::new(writer);
        encoder
            .encode(&strip_rgb, strip_w, th, ColorType::Rgb8)
            .map_err(|err| MediaError::Io(std::io::Error::other(err.to_string())))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, output_webp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    let file_bytes = fs::metadata(output_webp_path)?.len();
    Ok(FilmstripInfo {
        frame_count: tile_count,
        tile_width: tw,
        tile_height: th,
        file_bytes,
    })
}

pub fn write_wav_stereo_16bit(
    output_path: &Path,
    sample_rate: u32,
    interleaved_stereo: &[f32],
) -> Result<(), MediaError> {
    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let safe_rate = sample_rate.max(1);
    let aligned_samples = interleaved_stereo.len() & !1;
    let max_wav_samples = ((u32::MAX as usize - 36) / 2) & !1;
    let sample_count = aligned_samples.min(max_wav_samples);
    let data_bytes = (sample_count * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = safe_rate.saturating_mul(u32::from(block_align));

    let tmp_path = unique_tmp_path(output_path, "wav.tmp");
    let write_res = (|| -> Result<(), MediaError> {
        let mut out = BufWriter::new(File::create(&tmp_path)?);
        out.write_all(b"RIFF")?;
        out.write_all(&riff_size.to_le_bytes())?;
        out.write_all(b"WAVE")?;
        out.write_all(b"fmt ")?;
        out.write_all(&16u32.to_le_bytes())?;
        out.write_all(&1u16.to_le_bytes())?;
        out.write_all(&channels.to_le_bytes())?;
        out.write_all(&safe_rate.to_le_bytes())?;
        out.write_all(&byte_rate.to_le_bytes())?;
        out.write_all(&block_align.to_le_bytes())?;
        out.write_all(&bits_per_sample.to_le_bytes())?;
        out.write_all(b"data")?;
        out.write_all(&data_bytes.to_le_bytes())?;
        for &sample in &interleaved_stereo[..sample_count] {
            let clean = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let pcm = (clean * 32767.0).round() as i16;
            out.write_all(&pcm.to_le_bytes())?;
        }
        out.flush()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, output_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}
