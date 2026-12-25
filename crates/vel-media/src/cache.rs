use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use vel_schema::TimeUs;

use crate::{DEFAULT_RING_BACK_SLOTS, DEFAULT_RING_FORWARD_SLOTS, compute_frame_cache_budget};

#[derive(Debug, Default)]
pub struct ScrubThrottle {
    active: AtomicBool,
    lock: Mutex<bool>,
    cvar: Condvar,
}

impl ScrubThrottle {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn begin_scrub(&self) {
        let mut guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = true;
        self.active.store(true, Ordering::Release);
    }

    pub fn end_scrub(&self) {
        let mut guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = false;
        self.active.store(false, Ordering::Release);
        self.cvar.notify_all();
    }

    pub fn is_scrubbing(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn wait_if_scrubbing(&self) {
        if !self.is_scrubbing() {
            return;
        }
        let mut guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        while *guard {
            guard = self
                .cvar
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[derive(Debug, Clone)]
pub struct CachedFrame {
    pub frame_index: u64,
    pub pts_us: TimeUs,
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}

pub struct FrameRingCache {
    max_slots: usize,
    back_window: u64,
    forward_window: u64,
    slots: BTreeMap<u64, CachedFrame>,
}

impl FrameRingCache {
    pub fn for_resolution(width: u32, height: u32) -> Self {
        let budget = compute_frame_cache_budget(width, height);
        Self::with_capacity(budget.max_cached_rgba16f_frames)
    }

    pub fn with_capacity(max_slots: usize) -> Self {
        Self {
            max_slots: max_slots.max(4),
            back_window: DEFAULT_RING_BACK_SLOTS as u64,
            forward_window: DEFAULT_RING_FORWARD_SLOTS as u64,
            slots: BTreeMap::new(),
        }
    }

    pub fn max_slots(&self) -> usize {
        self.max_slots
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn get(&self, frame_index: u64) -> Option<&CachedFrame> {
        self.slots.get(&frame_index)
    }

    pub fn insert(&mut self, playhead_frame: u64, frame: CachedFrame) {
        self.slots.insert(frame.frame_index, frame);
        self.evict_around(playhead_frame);
    }

    pub fn evict_around(&mut self, playhead_frame: u64) {
        let min_keep = playhead_frame.saturating_sub(self.back_window);
        let max_keep = playhead_frame.saturating_add(self.forward_window);

        while self.slots.len() > self.max_slots {
            let farthest = self.slots.keys().copied().max_by_key(|&idx| {
                if idx < min_keep {
                    (min_keep - idx).saturating_add(1_000_000)
                } else if idx > max_keep {
                    (idx - max_keep).saturating_add(1_000_000)
                } else {
                    idx.abs_diff(playhead_frame)
                }
            });
            if let Some(key) = farthest {
                self.slots.remove(&key);
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn scrub_throttle_concurrent_toggles_never_stall_waiters() {
        let throttle = ScrubThrottle::new();
        let done = Arc::new(AtomicBool::new(false));
        let passed = Arc::new(AtomicUsize::new(0));

        let mut waiters = Vec::new();
        for _ in 0..2 {
            let t = Arc::clone(&throttle);
            let d = Arc::clone(&done);
            let p = Arc::clone(&passed);
            waiters.push(std::thread::spawn(move || {
                while !d.load(Ordering::Acquire) {
                    t.wait_if_scrubbing();
                    p.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }

        let mut togglers = Vec::new();
        for i in 0..2 {
            let t = Arc::clone(&throttle);
            togglers.push(std::thread::spawn(move || {
                for step in 0..500 {
                    if (step + i) % 2 == 0 {
                        t.begin_scrub();
                    } else {
                        t.end_scrub();
                    }
                }
            }));
        }
        for handle in togglers {
            assert!(handle.join().is_ok());
        }
        throttle.end_scrub();
        assert!(!throttle.is_scrubbing());
        done.store(true, Ordering::Release);
        for handle in waiters {
            assert!(handle.join().is_ok());
        }
        assert!(passed.load(Ordering::Relaxed) > 0);
    }
}
