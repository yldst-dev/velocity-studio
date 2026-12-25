use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use vel_media::{Nv12Frame, StreamingVideoDecoder};
use vel_schema::{EntityId, TimeUs};

use crate::state::EngineState;

pub const THUMBNAIL_WIDTH: usize = 160;
pub const THUMBNAIL_HEIGHT: usize = 90;

const MAX_PENDING: usize = 256;
const MAX_FINISHED: usize = 512;
const MAX_OPEN_DECODERS: usize = 4;
const IDLE_WAIT: Duration = Duration::from_millis(500);
const SESSION_IDLE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbnailKey {
    pub asset_id: EntityId,
    pub source_us: TimeUs,
}

pub struct Thumbnail {
    pub key: ThumbnailKey,
    pub ppm: Vec<u8>,
}

#[derive(Default)]
struct Queue {
    pending: Vec<ThumbnailKey>,
    finished: Vec<Thumbnail>,
}

#[derive(Default)]
pub struct ThumbnailQueue {
    queue: Mutex<Queue>,
    condvar: Condvar,
    generation: AtomicU64,
}

impl ThumbnailQueue {
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut queue) = self.queue.lock() {
            queue.pending.clear();
            queue.finished.clear();
        }
        self.condvar.notify_all();
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn request(&self, key: ThumbnailKey) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.pending.retain(|pending| *pending != key);
            queue.pending.push(key);
            if queue.pending.len() > MAX_PENDING {
                queue.pending.remove(0);
            }
            self.condvar.notify_one();
        }
    }

    pub fn take_finished(&self) -> Vec<Thumbnail> {
        self.queue
            .lock()
            .map(|mut queue| std::mem::take(&mut queue.finished))
            .unwrap_or_default()
    }

    fn next(&self, expected_gen: u64) -> Option<ThumbnailKey> {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut queue, _) = self
            .condvar
            .wait_timeout_while(queue, IDLE_WAIT, |queue| {
                queue.pending.is_empty() && self.generation() == expected_gen
            })
            .unwrap_or_else(PoisonError::into_inner);
        queue.pending.pop()
    }

    fn finish(&self, expected_gen: u64, thumbnail: Thumbnail) {
        if self.generation() != expected_gen {
            return;
        }
        if let Ok(mut queue) = self.queue.lock()
            && self.generation() == expected_gen
            && queue.finished.len() < MAX_FINISHED
        {
            queue.finished.push(thumbnail);
        }
    }
}

pub fn ppm_from_nv12(frame: &Nv12Frame, width: usize, height: usize) -> Vec<u8> {
    let width = width.max(1);
    let height = height.max(1);
    let (sw, sh) = (frame.width.max(1) as usize, frame.height.max(1) as usize);
    let uv_width = sw.div_ceil(2);
    let uv_height = (frame.uv_plane.len() / (uv_width * 2).max(1)).max(1);
    let (crop_w, crop_h) = if sw.saturating_mul(height) > sh.saturating_mul(width) {
        ((sh.saturating_mul(width) / height).max(1).min(sw), sh)
    } else {
        (sw, (sw.saturating_mul(height) / width).max(1).min(sh))
    };
    let (left, top) = ((sw - crop_w) / 2, (sh - crop_h) / 2);
    let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
    ppm.reserve(width.saturating_mul(height).saturating_mul(3));
    for y in 0..height {
        let y0 = (top + y * crop_h / height).min(sh - 1);
        let y1 = (top + (y * 2 + 1) * crop_h / (height * 2)).min(sh - 1);
        let uy = (y0 / 2).min(uv_height - 1);
        for x in 0..width {
            let x0 = (left + x * crop_w / width).min(sw - 1);
            let x1 = (left + (x * 2 + 1) * crop_w / (width * 2)).min(sw - 1);
            let sum: u32 = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
                .iter()
                .map(|&(sx, sy)| u32::from(frame.y_plane.get(sy * sw + sx).copied().unwrap_or(16)))
                .sum();
            let luma = (sum as f32 / 4.0 - 16.0) * (255.0 / 219.0);
            let ux = (x0 / 2).min(uv_width.saturating_sub(1));
            let uv = (uy * uv_width + ux) * 2;
            let cb_raw = frame.uv_plane.get(uv).copied().unwrap_or(128);
            let cr_raw = frame.uv_plane.get(uv + 1).copied().unwrap_or(128);
            let cb = (f32::from(cb_raw) - 128.0) * (255.0 / 224.0);
            let cr = (f32::from(cr_raw) - 128.0) * (255.0 / 224.0);
            ppm.extend([
                (luma + 1.5748 * cr).clamp(0.0, 255.0) as u8,
                (luma - 0.187324 * cb - 0.468124 * cr).clamp(0.0, 255.0) as u8,
                (luma + 1.8556 * cb).clamp(0.0, 255.0) as u8,
            ]);
        }
    }
    ppm
}

fn open_decoder(state: &EngineState, asset_id: &EntityId) -> Option<StreamingVideoDecoder> {
    let playback = {
        let session = state.session.lock().ok()?;
        Arc::clone(&session.video_sources.get(asset_id)?.playback)
    };
    let decoder = playback.lock().ok()?.open_shared_scrub_decoder();
    Some(decoder)
}

pub fn spawn_thumbnail_worker(state: Arc<EngineState>) {
    std::thread::Builder::new()
        .name("vel-thumbnails".to_string())
        .spawn(move || {
            let mut decoders: HashMap<EntityId, StreamingVideoDecoder> = HashMap::new();
            let mut seen_gen = state.thumbnails.generation();
            while !state.shutdown.load(Ordering::Acquire) {
                let current_gen = state.thumbnails.generation();
                if current_gen != seen_gen {
                    decoders.clear();
                    seen_gen = current_gen;
                }
                let Some(key) = state.thumbnails.next(seen_gen) else {
                    decoders.values_mut().for_each(|decoder| {
                        let _ = decoder.release_if_idle(SESSION_IDLE);
                    });
                    continue;
                };
                let job_gen = state.thumbnails.generation();
                if job_gen != seen_gen {
                    decoders.clear();
                    seen_gen = job_gen;
                }
                state.scrub_throttle.wait_if_scrubbing();
                if !decoders.contains_key(&key.asset_id) {
                    if decoders.len() >= MAX_OPEN_DECODERS {
                        decoders.clear();
                    }
                    if let Some(decoder) = open_decoder(&state, &key.asset_id) {
                        decoders.insert(key.asset_id.clone(), decoder);
                    }
                }
                let Some(decoder) = decoders.get_mut(&key.asset_id) else {
                    continue;
                };
                let (frame, _) = decoder.timeline().locate(key.source_us as f64);
                match decoder.decode_nv12_scrub_fast(frame) {
                    Ok(frame) => state.thumbnails.finish(
                        job_gen,
                        Thumbnail {
                            ppm: ppm_from_nv12(&frame, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT),
                            key,
                        },
                    ),
                    Err(_) => {
                        decoders.remove(&key.asset_id);
                    }
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_frame_is_cropped_to_the_tile_and_keeps_its_brightness() {
        let (width, height) = (64usize, 16usize);
        let frame = Nv12Frame {
            frame_index: 0,
            pts_us: 0,
            width: width as u32,
            height: height as u32,
            y_plane: vec![235; width * height],
            uv_plane: vec![128; width * height / 2],
            was_freeze_fallback: false,
        };
        let ppm = ppm_from_nv12(&frame, 16, 9);
        let header = b"P6\n16 9\n255\n";
        assert!(ppm.starts_with(header));
        assert_eq!(ppm.len(), header.len() + 16 * 9 * 3);
        assert!(ppm[header.len()..].iter().all(|&value| value >= 254));

        let odd = Nv12Frame {
            frame_index: 1,
            pts_us: 0,
            width: 33,
            height: 19,
            y_plane: vec![128; 33 * 19],
            uv_plane: vec![128; 17 * 9 * 2],
            was_freeze_fallback: false,
        };
        let odd_ppm = ppm_from_nv12(&odd, 16, 9);
        assert_eq!(odd_ppm.len(), header.len() + 16 * 9 * 3);
        let zero_ppm = ppm_from_nv12(&odd, 0, 0);
        assert!(zero_ppm.starts_with(b"P6\n1 1\n255\n"));
    }
}
