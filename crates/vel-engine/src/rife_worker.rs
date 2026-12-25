use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use vel_gpu::{Nv12InputFrame, RifeEngine};
use vel_media::Nv12Frame;

use crate::state::{EngineState, WakeSignal};

const MAX_FINISHED_FRAMES: usize = 8;
const SESSION_IDLE_LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct RifeJob {
    pub asset: u64,
    pub frame_a: Arc<Nv12Frame>,
    pub frame_b: Arc<Nv12Frame>,
    pub phase: f32,
    pub scale: f32,
}

type RifeKey = (u64, u64, u64, u32, u32);

impl RifeJob {
    fn key(&self) -> RifeKey {
        (
            self.asset,
            self.frame_a.frame_index,
            self.frame_b.frame_index,
            self.phase.to_bits(),
            self.scale.to_bits(),
        )
    }

    pub fn run(&self, engine: &Mutex<RifeEngine>) -> Option<Arc<Vec<u8>>> {
        let (a, b) = (&self.frame_a, &self.frame_b);
        if a.width == 0
            || a.height == 0
            || a.width != b.width
            || a.height != b.height
            || !self.phase.is_finite()
            || !self.scale.is_finite()
        {
            return None;
        }
        engine
            .lock()
            .ok()?
            .interpolate_nv12(
                Nv12InputFrame {
                    key: (self.asset, a.frame_index),
                    y: &a.y_plane,
                    uv: &a.uv_plane,
                },
                Nv12InputFrame {
                    key: (self.asset, b.frame_index),
                    y: &b.y_plane,
                    uv: &b.uv_plane,
                },
                (a.width, a.height),
                self.phase.clamp(0.0, 1.0),
                self.scale.clamp(0.25, 1.0),
            )
            .ok()
            .map(Arc::new)
    }
}

type FinishedFrame = (RifeKey, Option<Arc<Vec<u8>>>);

#[derive(Default)]
pub struct RifePreviewQueue {
    generation: AtomicU64,
    pending: Mutex<Option<(u64, RifeJob)>>,
    finished: Mutex<VecDeque<FinishedFrame>>,
    wake: WakeSignal,
}

impl RifePreviewQueue {
    pub fn poll(&self, job: RifeJob) -> Option<Arc<Vec<u8>>> {
        let key = job.key();
        let finished = self.finished.lock().ok()?;
        if let Some((_, result)) = finished.iter().find(|(done, _)| *done == key) {
            return result.clone();
        }
        drop(finished);
        let epoch = self.generation.load(Ordering::Acquire);
        *self.pending.lock().ok()? = Some((epoch, job));
        self.wake.notify();
        None
    }

    fn take_pending(&self) -> Option<(u64, RifeJob)> {
        self.pending.lock().ok()?.take()
    }

    fn finish(&self, epoch: u64, key: RifeKey, result: Option<Arc<Vec<u8>>>) -> bool {
        if self.generation.load(Ordering::Acquire) != epoch {
            return false;
        }
        if let Ok(mut finished) = self.finished.lock() {
            if self.generation.load(Ordering::Acquire) != epoch {
                return false;
            }
            finished.retain(|(done, _)| *done != key);
            finished.push_back((key, result));
            if finished.len() > MAX_FINISHED_FRAMES {
                finished.pop_front();
            }
            return true;
        }
        false
    }

    pub fn forget_results(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
        if let Ok(mut finished) = self.finished.lock() {
            finished.clear();
        }
        self.wake.notify();
    }
}

pub fn spawn_rife_preview_worker(state: Arc<EngineState>) {
    std::thread::Builder::new()
        .name("vel-rife-preview".to_string())
        .spawn(move || {
            let mut wake_seq = 0;
            while !state.shutdown.load(Ordering::Acquire) {
                let Some((epoch, job)) = state.rife_preview.take_pending() else {
                    if let Ok(mut engine) = state.rife_engine.try_lock() {
                        engine.release_if_idle(SESSION_IDLE_LIMIT);
                    }
                    state
                        .rife_preview
                        .wake
                        .wait(&mut wake_seq, Duration::from_millis(500));
                    continue;
                };
                let result = job.run(&state.rife_engine);
                let is_ready = result.is_some();
                if state.rife_preview.finish(epoch, job.key(), result) && is_ready {
                    state.refresh_preview();
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_in_flight_rife_job_is_dropped_after_forget_results() {
        let queue = RifePreviewQueue::default();
        let frame = Arc::new(Nv12Frame {
            frame_index: 1,
            pts_us: 0,
            width: 16,
            height: 16,
            y_plane: vec![0; 256],
            uv_plane: vec![128; 128],
            was_freeze_fallback: false,
        });
        let job = RifeJob {
            asset: 42,
            frame_a: Arc::clone(&frame),
            frame_b: frame,
            phase: 0.5,
            scale: 1.0,
        };
        assert!(queue.poll(job.clone()).is_none());
        let (epoch, taken) = queue.take_pending().expect("pending job");
        queue.forget_results();
        assert!(!queue.finish(epoch, taken.key(), Some(Arc::new(vec![1, 2, 3, 4]))));
        assert!(queue.poll(job).is_none());
    }
}
