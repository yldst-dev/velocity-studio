use std::collections::{BTreeMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use ffmpeg_next::ffi;
use ffmpeg_next::format::{self, Pixel, Sample};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::resampling::Context as AudioResampler;
use ffmpeg_next::util::channel_layout::ChannelLayout;
use ffmpeg_next::util::frame::audio::Audio as AudioFrame;
use ffmpeg_next::util::frame::video::Video as VideoFrame;
use vel_schema::{Rational, TimeRangeUs, TimeUs, US_PER_SECOND};

use crate::color::{ColorProfile, FrameConverter};
use crate::encoders::{ensure_ffmpeg_init, preferred_ffmpeg_hw_device_types};
use crate::{
    DEFAULT_RING_BACK_SLOTS, DEFAULT_RING_FORWARD_SLOTS, MediaError, compute_frame_cache_budget,
};

const MAX_RECYCLED_BUFFERS: usize = 4;
const KEYFRAME_DECODE_PACKET_LIMIT: u32 = 12;
const MAX_READ_ERRORS: u32 = 64;
const PTS_TOLERANCE_FRAMES: f64 = 0.25;
const INDEX_CACHE_MAGIC: &[u8] = b"VIDX0001";
const INDEX_RECORD_BYTES: usize = 17;
const MAX_AV_START_OFFSET_US: i64 = 60_000_000;

static VIDX_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct Nv12Frame {
    pub frame_index: u64,
    pub pts_us: TimeUs,
    pub width: u32,
    pub height: u32,
    pub y_plane: Vec<u8>,
    pub uv_plane: Vec<u8>,
    pub was_freeze_fallback: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PacketIndexEntry {
    pub frame_index: u64,
    pub raw_pts: i64,
    pub pts_us: TimeUs,
    pub byte_offset: u64,
    pub is_keyframe: bool,
}

type PlaneBuffers = (Vec<u8>, Vec<u8>);

static LIVE_CACHES: AtomicUsize = AtomicUsize::new(0);

struct RingSlot {
    frame: Arc<Nv12Frame>,
    last_used: AtomicU64,
}

struct Nv12RingCache {
    frame_bytes: u64,
    budget_bytes: u64,
    slots: BTreeMap<u64, RingSlot>,
    use_counter: AtomicU64,
    keyframe_slots: BTreeMap<u64, Arc<Nv12Frame>>,
    keyframe_order: VecDeque<u64>,
    recycled: Vec<PlaneBuffers>,
}

impl Drop for Nv12RingCache {
    fn drop(&mut self) {
        LIVE_CACHES.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Nv12RingCache {
    fn new(width: u32, height: u32) -> Self {
        LIVE_CACHES.fetch_add(1, Ordering::AcqRel);
        Self {
            frame_bytes: (u64::from(width.max(16)) * u64::from(height.max(16)) * 3) / 2,
            budget_bytes: compute_frame_cache_budget(width, height).frame_cache_budget_bytes,
            slots: BTreeMap::new(),
            use_counter: AtomicU64::new(0),
            keyframe_slots: BTreeMap::new(),
            keyframe_order: VecDeque::new(),
            recycled: Vec::new(),
        }
    }

    fn frames_within_share(&self) -> usize {
        let live = LIVE_CACHES.load(Ordering::Acquire).max(1) as u64;
        (self.budget_bytes / live / self.frame_bytes.max(1)) as usize
    }

    fn max_slots(&self) -> usize {
        self.frames_within_share()
            .clamp(24, DEFAULT_RING_BACK_SLOTS + DEFAULT_RING_FORWARD_SLOTS)
    }

    fn max_keyframe_slots(&self) -> usize {
        (self.frames_within_share() / 2).clamp(8, 160)
    }

    fn get(&self, idx: u64) -> Option<Arc<Nv12Frame>> {
        if let Some(slot) = self.slots.get(&idx) {
            slot.last_used.store(self.next_use(), Ordering::Relaxed);
            return Some(Arc::clone(&slot.frame));
        }
        self.keyframe_slots.get(&idx).cloned()
    }

    fn next_use(&self) -> u64 {
        self.use_counter.fetch_add(1, Ordering::Relaxed)
    }

    fn recycle(&mut self, frame: Option<Arc<Nv12Frame>>) {
        if self.recycled.len() < MAX_RECYCLED_BUFFERS
            && let Some(frame) = frame.and_then(Arc::into_inner)
        {
            self.recycled.push((frame.y_plane, frame.uv_plane));
        }
    }

    fn insert_keyframe(&mut self, frame: Arc<Nv12Frame>) {
        let idx = frame.frame_index;
        if self.keyframe_slots.insert(idx, frame).is_none() {
            self.keyframe_order.push_back(idx);
        }
        while self.keyframe_slots.len() > self.max_keyframe_slots() {
            let Some(oldest) = self.keyframe_order.pop_front() else {
                break;
            };
            let evicted = self.keyframe_slots.remove(&oldest);
            self.recycle(evicted);
        }
    }

    fn insert(&mut self, frame: Arc<Nv12Frame>) {
        let slot = RingSlot {
            last_used: AtomicU64::new(self.next_use()),
            frame,
        };
        self.slots.insert(slot.frame.frame_index, slot);
        while self.slots.len() > self.max_slots() {
            let Some(stalest) = self
                .slots
                .iter()
                .min_by_key(|(_, slot)| slot.last_used.load(Ordering::Relaxed))
                .map(|(&index, _)| index)
            else {
                break;
            };
            let evicted = self.slots.remove(&stalest).map(|slot| slot.frame);
            self.recycle(evicted);
        }
    }
}

#[derive(Clone)]
pub struct SharedNv12Cache {
    inner: Arc<RwLock<Nv12RingCache>>,
}

impl SharedNv12Cache {
    fn new(width: u32, height: u32) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Nv12RingCache::new(width, height))),
        }
    }

    pub fn get(&self, idx: u64) -> Option<Arc<Nv12Frame>> {
        self.inner.read().ok().and_then(|c| c.get(idx))
    }

    pub fn has_keyframe(&self, idx: u64) -> bool {
        self.inner
            .read()
            .ok()
            .is_some_and(|c| c.keyframe_slots.contains_key(&idx))
    }

    pub fn keyframe_count(&self) -> usize {
        self.inner.read().map_or(0, |c| c.keyframe_slots.len())
    }

    pub fn keyframe_capacity(&self) -> usize {
        self.inner.read().map_or(0, |c| c.max_keyframe_slots())
    }

    pub fn ring_capacity(&self) -> usize {
        self.inner.read().map_or(0, |c| c.max_slots())
    }

    pub fn clear_ring(&self) {
        if let Ok(mut guard) = self.inner.write() {
            guard.slots.clear();
            guard.recycled.clear();
        }
    }

    fn take_buffers(&self) -> PlaneBuffers {
        self.inner
            .write()
            .ok()
            .and_then(|mut guard| guard.recycled.pop())
            .unwrap_or_default()
    }

    fn insert_keyframe(&self, frame: Arc<Nv12Frame>) {
        if let Ok(mut guard) = self.inner.write() {
            guard.insert_keyframe(frame);
        }
    }

    fn insert(&self, frame: Arc<Nv12Frame>) {
        if let Ok(mut guard) = self.inner.write() {
            guard.insert(frame);
        }
    }
}

#[derive(Debug, Clone)]
pub struct FrameTimeline {
    fps: Rational,
    irregular: Option<Arc<Vec<PacketIndexEntry>>>,
}

impl FrameTimeline {
    pub fn new(fps: Rational, index: &Arc<Vec<PacketIndexEntry>>) -> Self {
        let origin_us = index.first().map_or(0, |e| e.pts_us);
        let half_frame_us = fps.frame_duration_us() / 2;
        let is_irregular = index.iter().any(|e| {
            e.pts_us
                .saturating_sub(origin_us)
                .abs_diff(fps.frames_to_us(e.frame_index))
                > half_frame_us
        });
        Self {
            fps,
            irregular: is_irregular.then(|| Arc::clone(index)),
        }
    }

    pub fn fps(&self) -> Rational {
        self.fps
    }

    pub fn is_irregular(&self) -> bool {
        self.irregular.is_some()
    }

    pub fn locate(&self, source_time_us: f64) -> (u64, f32) {
        let Some(index) = &self.irregular else {
            return self.fps.locate_frame(source_time_us);
        };
        let origin_us = index[0].pts_us as f64;
        let time_us = source_time_us.max(0.0) + origin_us;
        let tolerance_us = self.fps.frame_duration_us() as f64 * PTS_TOLERANCE_FRAMES;
        let after = index.partition_point(|e| e.pts_us as f64 <= time_us + tolerance_us);
        let current = after.saturating_sub(1);
        let phase = index.get(current + 1).map_or(0.0, |next| {
            let start = index[current].pts_us as f64;
            let span = (next.pts_us as f64 - start).max(1.0);
            ((time_us - start) / span).clamp(0.0, 1.0) as f32
        });
        (current as u64, phase)
    }
}

struct DecodeSession {
    ictx: format::context::Input,
    decoder: ffmpeg_next::decoder::Video,
    raw_frame: VideoFrame,
    sw_frame: VideoFrame,
    nv12_frame: VideoFrame,
    converter: FrameConverter,
    hw_device_ctx: *mut ffi::AVBufferRef,
    last_decoded_index: Option<u64>,
    first_valid_index: u64,
}

impl Drop for DecodeSession {
    fn drop(&mut self) {
        if !self.hw_device_ctx.is_null() {
            unsafe {
                ffi::av_buffer_unref(&mut self.hw_device_ctx);
            }
        }
    }
}

pub struct StreamingVideoDecoder {
    path: PathBuf,
    stream_idx: usize,
    time_base: ffmpeg_next::Rational,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub total_frames: u64,
    pub using_hardware_decode: bool,
    pub index: Arc<Vec<PacketIndexEntry>>,
    pub corrupt_intervals: Vec<TimeRangeUs>,
    cache: SharedNv12Cache,
    last_valid_nv12: Option<Arc<Nv12Frame>>,
    low_latency: bool,
    session: Option<DecodeSession>,
    last_used: Instant,
}

unsafe impl Send for StreamingVideoDecoder {}

impl StreamingVideoDecoder {
    pub fn open(path: &Path) -> Result<Self, MediaError> {
        Self::open_with_index_cache(path, None)
    }

    pub fn open_with_index_cache(
        path: &Path,
        index_cache_dir: Option<&Path>,
    ) -> Result<Self, MediaError> {
        ensure_ffmpeg_init();
        let index = Arc::new(load_or_scan_index(path, index_cache_dir)?);
        let ictx = format::input(path)?;
        let stream = ictx
            .streams()
            .best(Type::Video)
            .ok_or_else(|| MediaError::NoEncoderAvailable("No video stream found".to_string()))?;
        let stream_idx = stream.index();
        let time_base = stream.time_base();
        let avg = stream.avg_frame_rate();
        let fps = if avg.numerator() > 0 && avg.denominator() > 0 {
            Rational::new(avg.numerator() as u32, avg.denominator() as u32)
        } else {
            Rational::FPS_60
        };
        let (session, using_hardware_decode) = open_decode_session(ictx, stream_idx, false)?;
        let width = session.decoder.width().max(16);
        let height = session.decoder.height().max(16);
        Ok(Self {
            path: path.to_path_buf(),
            stream_idx,
            time_base,
            width,
            height,
            fps,
            total_frames: index.len().max(1) as u64,
            using_hardware_decode,
            index,
            corrupt_intervals: Vec::new(),
            cache: SharedNv12Cache::new(width, height),
            last_valid_nv12: None,
            low_latency: false,
            session: Some(session),
            last_used: Instant::now(),
        })
    }

    pub fn open_shared_scrub_decoder(&self) -> Self {
        Self {
            path: self.path.clone(),
            stream_idx: self.stream_idx,
            time_base: self.time_base,
            width: self.width,
            height: self.height,
            fps: self.fps,
            total_frames: self.total_frames,
            using_hardware_decode: false,
            index: Arc::clone(&self.index),
            corrupt_intervals: Vec::new(),
            cache: self.cache.clone(),
            last_valid_nv12: None,
            low_latency: true,
            session: None,
            last_used: Instant::now(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn frame_cache(&self) -> SharedNv12Cache {
        self.cache.clone()
    }

    pub fn timeline(&self) -> FrameTimeline {
        FrameTimeline::new(self.fps, &self.index)
    }

    pub fn release_if_idle(&mut self, idle_for: Duration) -> bool {
        let should_release = self.session.is_some() && self.last_used.elapsed() >= idle_for;
        if should_release {
            self.session = None;
            self.last_valid_nv12 = None;
        }
        should_release
    }

    fn ensure_session(&mut self) -> Result<&mut DecodeSession, MediaError> {
        self.last_used = Instant::now();
        if self.session.is_none() {
            let (session, _) = open_decode_session(
                format::input(&self.path)?,
                self.stream_idx,
                self.low_latency,
            )?;
            return Ok(self.session.insert(session));
        }
        self.session
            .as_mut()
            .ok_or(MediaError::Ffmpeg(ffmpeg_next::Error::InvalidData))
    }

    pub fn decode_nv12_at(&mut self, target_frame: u64) -> Result<Nv12Frame, MediaError> {
        self.decode_nv12_arc_at(target_frame).map(|f| (*f).clone())
    }

    pub fn sampled_keyframe_targets(&self, max_count: usize) -> Vec<u64> {
        let keyframes: Vec<u64> = self
            .index
            .iter()
            .filter(|e| e.is_keyframe)
            .map(|e| e.frame_index)
            .collect();
        if keyframes.len() <= max_count || max_count == 0 {
            return keyframes;
        }
        let last = keyframes.len() - 1;
        let mut sampled: Vec<u64> = (0..max_count)
            .map(|i| keyframes[(i * last) / (max_count - 1).max(1)])
            .collect();
        sampled.dedup();
        sampled
    }

    fn keyframe_at_or_before(&self, frame: u64) -> Option<PacketIndexEntry> {
        let split = self.index.partition_point(|e| e.frame_index <= frame);
        self.index[..split]
            .iter()
            .rev()
            .find(|e| e.is_keyframe)
            .copied()
    }

    pub fn nearest_keyframe_index(&self, target_frame: u64) -> Option<u64> {
        let clamped = target_frame.min(self.total_frames.saturating_sub(1));
        let previous = self.keyframe_at_or_before(clamped).map(|e| e.frame_index);
        let split = self.index.partition_point(|e| e.frame_index <= clamped);
        let next = self.index[split..]
            .iter()
            .find(|e| e.is_keyframe)
            .map(|e| e.frame_index);
        previous
            .into_iter()
            .chain(next)
            .min_by_key(|&kf| kf.abs_diff(clamped))
    }

    pub fn decode_keyframe_only(&mut self, kf_frame: u64) -> Result<Arc<Nv12Frame>, MediaError> {
        let clamped = kf_frame.min(self.total_frames.saturating_sub(1));
        if let Some(hit) = self.cache.get(clamped) {
            return Ok(hit);
        }
        let keyframe = self.keyframe_at_or_before(clamped);
        let expected = keyframe.map_or(clamped, |e| e.frame_index);
        self.seek_to(keyframe)?;

        let stream_idx = self.stream_idx;
        let mut packets_sent = 0u32;
        while packets_sent < KEYFRAME_DECODE_PACKET_LIMIT {
            let session = self.ensure_session()?;
            let mut packet = ffmpeg_next::Packet::empty();
            match packet.read(&mut session.ictx) {
                Ok(()) if packet.stream() != stream_idx => continue,
                Ok(()) => {
                    packets_sent += 1;
                    let _ = session.decoder.send_packet(&packet);
                }
                Err(_) => break,
            }
            if session
                .decoder
                .receive_frame(&mut session.raw_frame)
                .is_ok()
            {
                return self.finish_keyframe(expected);
            }
        }

        let session = self.ensure_session()?;
        let _ = session.decoder.send_eof();
        let drained = session
            .decoder
            .receive_frame(&mut session.raw_frame)
            .is_ok();
        if drained {
            let frame = self.finish_keyframe(expected);
            if let Some(session) = &mut self.session {
                session.last_decoded_index = None;
            }
            return frame;
        }
        session.last_decoded_index = None;
        self.decode_nv12_arc_at(expected)
    }

    fn finish_keyframe(&mut self, expected: u64) -> Result<Arc<Nv12Frame>, MediaError> {
        let (resolved, nv12) = self.convert_current(expected)?;
        if let Some(session) = &mut self.session {
            session.last_decoded_index = Some(resolved);
        }
        self.cache.insert_keyframe(Arc::clone(&nv12));
        Ok(nv12)
    }

    pub fn decode_nv12_scrub_fast(
        &mut self,
        target_frame: u64,
    ) -> Result<Arc<Nv12Frame>, MediaError> {
        let clamped = target_frame.min(self.total_frames.saturating_sub(1));
        if let Some(hit) = self.cache.get(clamped) {
            return Ok(hit);
        }
        match self.nearest_keyframe_index(clamped) {
            Some(keyframe) => self.decode_keyframe_only(keyframe),
            None => self.decode_nv12_arc_at(clamped),
        }
    }

    pub fn decode_nv12_skim_frame(
        &mut self,
        target_frame: u64,
        cancel_counter: &AtomicU64,
        expected_val: u64,
    ) -> Result<(Arc<Nv12Frame>, bool), MediaError> {
        let clamped = target_frame.min(self.total_frames.saturating_sub(1));
        if let Some(hit) = self.cache.get(clamped) {
            return Ok((hit, true));
        }
        let is_sequential = self
            .session
            .as_ref()
            .and_then(|s| s.last_decoded_index)
            .is_some_and(|prev| clamped > prev && clamped <= prev.saturating_add(16));
        let keyframe_idx = self
            .keyframe_at_or_before(clamped)
            .map_or(0, |e| e.frame_index);
        let is_near_keyframe = clamped.saturating_sub(keyframe_idx) <= 24;
        if is_sequential || is_near_keyframe {
            let frame =
                self.decode_nv12_arc_inner(clamped, Some((cancel_counter, expected_val)))?;
            return Ok((frame, true));
        }
        match self.nearest_keyframe_index(clamped) {
            Some(keyframe) => Ok((self.decode_keyframe_only(keyframe)?, keyframe == clamped)),
            None => Ok((
                self.decode_nv12_arc_inner(clamped, Some((cancel_counter, expected_val)))?,
                true,
            )),
        }
    }

    pub fn decode_nv12_arc_at(&mut self, target_frame: u64) -> Result<Arc<Nv12Frame>, MediaError> {
        self.decode_nv12_arc_inner(target_frame, None)
    }

    pub fn decode_nv12_arc_at_interruptible(
        &mut self,
        target_frame: u64,
        cancel_counter: &AtomicU64,
        expected_val: u64,
    ) -> Result<Arc<Nv12Frame>, MediaError> {
        self.decode_nv12_arc_inner(target_frame, Some((cancel_counter, expected_val)))
    }

    fn seek_to(&mut self, entry: Option<PacketIndexEntry>) -> Result<(), MediaError> {
        let stream_idx = self.stream_idx as i32;
        let session = self.ensure_session()?;
        unsafe {
            ffi::av_seek_frame(
                session.ictx.as_mut_ptr(),
                stream_idx,
                entry.map_or(0, |e| e.raw_pts),
                ffi::AVSEEK_FLAG_BACKWARD,
            );
        }
        session.decoder.flush();
        session.last_decoded_index = None;
        session.first_valid_index = entry.map_or(0, |e| e.frame_index);
        Ok(())
    }

    fn decode_nv12_arc_inner(
        &mut self,
        target_frame: u64,
        cancel: Option<(&AtomicU64, u64)>,
    ) -> Result<Arc<Nv12Frame>, MediaError> {
        let clamped = target_frame.min(self.total_frames.saturating_sub(1));
        if let Some(hit) = self.cache.get(clamped) {
            return Ok(hit);
        }
        let is_cancelled = || {
            cancel.is_some_and(|(counter, expected)| counter.load(Ordering::Relaxed) != expected)
        };
        if is_cancelled() {
            return Err(MediaError::Aborted);
        }

        let keyframe = self.keyframe_at_or_before(clamped);
        let keyframe_idx = keyframe.map_or(0, |e| e.frame_index);
        let last_decoded = self.ensure_session()?.last_decoded_index;
        let mut next_idx = match last_decoded {
            Some(prev)
                if clamped > prev
                    && (clamped <= prev.saturating_add(32) || prev >= keyframe_idx) =>
            {
                prev + 1
            }
            _ => {
                self.seek_to(keyframe)?;
                keyframe_idx
            }
        };

        let stream_idx = self.stream_idx;
        let index = Arc::clone(&self.index);
        let mut read_errors = 0u32;
        let mut draining = false;
        while !draining {
            if is_cancelled() {
                return Err(MediaError::Aborted);
            }
            let session = self.ensure_session()?;
            let mut packet = ffmpeg_next::Packet::empty();
            match packet.read(&mut session.ictx) {
                Ok(()) if packet.stream() != stream_idx => continue,
                Ok(()) => match session.decoder.send_packet(&packet) {
                    Ok(()) => {}
                    Err(ffmpeg_next::Error::InvalidData) => {
                        let frozen = self.freeze_corrupt(next_idx);
                        if next_idx >= clamped {
                            return Ok(frozen);
                        }
                        next_idx += 1;
                        continue;
                    }
                    Err(err) => return Err(MediaError::Ffmpeg(err)),
                },
                Err(ffmpeg_next::Error::Eof) => draining = true,
                Err(_) => {
                    read_errors += 1;
                    draining = read_errors > MAX_READ_ERRORS;
                    if !draining {
                        continue;
                    }
                }
            }
            if draining {
                let _ = self.ensure_session()?.decoder.send_eof();
            }

            loop {
                let session = self.ensure_session()?;
                match session.decoder.receive_frame(&mut session.raw_frame) {
                    Ok(()) => {
                        let resolved = resolve_frame_index_in(&index, &session.raw_frame, next_idx);
                        if resolved < session.first_valid_index {
                            continue;
                        }
                        session.last_decoded_index = Some(resolved);
                        next_idx = resolved + 1;
                        if resolved.saturating_add(16) < clamped {
                            continue;
                        }
                        let (_, nv12) = self.convert_current(resolved)?;
                        self.cache.insert(Arc::clone(&nv12));
                        if index.get(resolved as usize).is_some_and(|e| e.is_keyframe) {
                            self.cache.insert_keyframe(Arc::clone(&nv12));
                        }
                        if resolved >= clamped {
                            return Ok(nv12);
                        }
                    }
                    Err(ffmpeg_next::Error::InvalidData) => {
                        let frozen = self.freeze_corrupt(next_idx);
                        if next_idx >= clamped {
                            return Ok(frozen);
                        }
                        next_idx += 1;
                        break;
                    }
                    Err(ffmpeg_next::Error::Other { errno })
                        if errno == ffmpeg_next::error::EAGAIN =>
                    {
                        break;
                    }
                    Err(ffmpeg_next::Error::Eof) => break,
                    Err(err) => return Err(MediaError::Ffmpeg(err)),
                }
            }
        }

        if let Some(session) = &mut self.session {
            session.last_decoded_index = None;
        }
        if let Some(hit) = self.cache.get(clamped) {
            return Ok(hit);
        }
        let frozen = Arc::new(make_freeze_fallback(
            self.last_valid_nv12.as_deref(),
            self.width,
            self.height,
            clamped,
            self.fps.frames_to_us(clamped),
        ));
        self.cache.insert(Arc::clone(&frozen));
        Ok(frozen)
    }

    fn convert_current(
        &mut self,
        fallback_index: u64,
    ) -> Result<(u64, Arc<Nv12Frame>), MediaError> {
        let buffers = self.cache.take_buffers();
        let session = self
            .session
            .as_mut()
            .ok_or(MediaError::Ffmpeg(ffmpeg_next::Error::InvalidData))?;
        let resolved = resolve_frame_index_in(&self.index, &session.raw_frame, fallback_index);
        let pts_us = compute_frame_pts_us(&session.raw_frame, self.time_base, self.fps, resolved);
        let nv12 = Arc::new(convert_frame_to_nv12(
            session,
            self.last_valid_nv12.as_deref(),
            (self.width, self.height),
            (resolved, pts_us),
            buffers,
        )?);
        self.last_valid_nv12 = Some(Arc::clone(&nv12));
        Ok((resolved, nv12))
    }

    fn freeze_corrupt(&mut self, frame_index: u64) -> Arc<Nv12Frame> {
        let pts_us = self.fps.frames_to_us(frame_index);
        self.corrupt_intervals.push(TimeRangeUs::new(
            pts_us,
            pts_us.saturating_add(self.fps.frame_duration_us()),
        ));
        let frozen = Arc::new(make_freeze_fallback(
            self.last_valid_nv12.as_deref(),
            self.width,
            self.height,
            frame_index,
            pts_us,
        ));
        self.cache.insert(Arc::clone(&frozen));
        if let Some(session) = &mut self.session {
            session.last_decoded_index = Some(frame_index);
        }
        frozen
    }
}

fn configure_threads(context: &mut ffmpeg_next::codec::Context, low_latency: bool) {
    unsafe {
        let ctx_ptr = context.as_mut_ptr();
        if low_latency {
            (*ctx_ptr).thread_count = 4;
            (*ctx_ptr).thread_type = ffi::FF_THREAD_SLICE;
        } else {
            (*ctx_ptr).thread_count = 0;
            (*ctx_ptr).thread_type = ffi::FF_THREAD_FRAME | ffi::FF_THREAD_SLICE;
        }
    }
}

fn open_decode_session(
    ictx: format::context::Input,
    stream_idx: usize,
    low_latency: bool,
) -> Result<(DecodeSession, bool), MediaError> {
    let parameters = ictx
        .stream(stream_idx)
        .ok_or_else(|| MediaError::NoEncoderAvailable("No video stream found".to_string()))?
        .parameters();
    let mut context = ffmpeg_next::codec::Context::from_parameters(parameters.clone())?;
    configure_threads(&mut context, low_latency);

    let coded_width = unsafe { (*parameters.as_ptr()).width };
    let prefer_software = low_latency
        || (cfg!(target_os = "macos")
            && parameters.id() == ffmpeg_next::codec::Id::H264
            && coded_width <= 2560);
    let mut hw_device_ctx: *mut ffi::AVBufferRef = std::ptr::null_mut();
    if !prefer_software {
        for hw_type in preferred_ffmpeg_hw_device_types() {
            let rc = unsafe {
                ffi::av_hwdevice_ctx_create(
                    &mut hw_device_ctx,
                    hw_type,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if rc >= 0 && !hw_device_ctx.is_null() {
                unsafe {
                    (*context.as_mut_ptr()).hw_device_ctx = ffi::av_buffer_ref(hw_device_ctx);
                }
                break;
            }
        }
    }

    let decoder = match context.decoder().video() {
        Ok(decoder) => decoder,
        Err(_) if !hw_device_ctx.is_null() => {
            unsafe {
                ffi::av_buffer_unref(&mut hw_device_ctx);
            }
            let mut fallback = ffmpeg_next::codec::Context::from_parameters(parameters)?;
            configure_threads(&mut fallback, low_latency);
            fallback.decoder().video()?
        }
        Err(err) => return Err(MediaError::Ffmpeg(err)),
    };
    let (width, height) = (decoder.width().max(16), decoder.height().max(16));
    let session = DecodeSession {
        ictx,
        decoder,
        raw_frame: VideoFrame::empty(),
        sw_frame: VideoFrame::empty(),
        nv12_frame: VideoFrame::new(Pixel::NV12, width, height),
        converter: FrameConverter::new(Pixel::NV12, width, height),
        hw_device_ctx,
        last_decoded_index: None,
        first_valid_index: 0,
    };
    Ok((session, !hw_device_ctx.is_null()))
}

fn resolve_frame_index_in(index: &[PacketIndexEntry], frame: &VideoFrame, fallback: u64) -> u64 {
    if let Some(ts) = frame.timestamp()
        && let Ok(pos) = index.binary_search_by_key(&ts, |e| e.raw_pts)
    {
        return index[pos].frame_index;
    }
    fallback
}

fn compute_frame_pts_us(
    frame: &VideoFrame,
    time_base: ffmpeg_next::Rational,
    fps: Rational,
    frame_index: u64,
) -> TimeUs {
    frame
        .timestamp()
        .map(|ts| pts_to_us(ts, time_base))
        .unwrap_or_else(|| fps.frames_to_us(frame_index))
}

fn convert_frame_to_nv12(
    session: &mut DecodeSession,
    last_valid: Option<&Nv12Frame>,
    (width, height): (u32, u32),
    (frame_index, pts_us): (u64, TimeUs),
    buffers: PlaneBuffers,
) -> Result<Nv12Frame, MediaError> {
    let raw_frame = &session.raw_frame;
    let is_hw_frame = unsafe { !(*raw_frame.as_ptr()).hw_frames_ctx.is_null() };
    let src_ref: &VideoFrame = if is_hw_frame {
        let rc = unsafe {
            ffi::av_hwframe_transfer_data(session.sw_frame.as_mut_ptr(), raw_frame.as_ptr(), 0)
        };
        if rc < 0 {
            return Ok(make_freeze_fallback(
                last_valid,
                width,
                height,
                frame_index,
                pts_us,
            ));
        }
        &session.sw_frame
    } else {
        raw_frame
    };

    let profile = ColorProfile::of(raw_frame);
    if profile == ColorProfile::WORKING && src_ref.width() == width && src_ref.height() == height {
        match src_ref.format() {
            Pixel::NV12 => return Ok(copy_nv12_planes(src_ref, frame_index, pts_us, buffers)),
            Pixel::YUV420P => {
                return Ok(pack_yuv420p_to_nv12(src_ref, frame_index, pts_us, buffers));
            }
            _ => {}
        }
    }
    session
        .converter
        .convert(src_ref, profile, &mut session.nv12_frame)?;
    Ok(copy_nv12_planes(
        &session.nv12_frame,
        frame_index,
        pts_us,
        buffers,
    ))
}

fn make_freeze_fallback(
    last_valid: Option<&Nv12Frame>,
    width: u32,
    height: u32,
    frame_index: u64,
    pts_us: TimeUs,
) -> Nv12Frame {
    if let Some(prev) = last_valid {
        let mut cloned = prev.clone();
        cloned.frame_index = frame_index;
        cloned.pts_us = pts_us;
        cloned.was_freeze_fallback = true;
        return cloned;
    }
    let y_len = (width as usize).saturating_mul(height as usize);
    let uv_len = (width.div_ceil(2) as usize)
        .saturating_mul(height.div_ceil(2) as usize)
        .saturating_mul(2);
    Nv12Frame {
        frame_index,
        pts_us,
        width,
        height,
        y_plane: vec![16u8; y_len],
        uv_plane: vec![128u8; uv_len],
        was_freeze_fallback: true,
    }
}

type RawIndexEntry = (i64, u64, bool);

pub fn scan_packet_index(path: &Path) -> Result<Vec<PacketIndexEntry>, MediaError> {
    load_or_scan_index(path, None)
}

fn load_or_scan_index(
    path: &Path,
    cache_dir: Option<&Path>,
) -> Result<Vec<PacketIndexEntry>, MediaError> {
    ensure_ffmpeg_init();
    let mut ictx = format::input(path)?;
    let stream = ictx
        .streams()
        .best(Type::Video)
        .ok_or_else(|| MediaError::NoEncoderAvailable("No video stream found".to_string()))?;
    let stream_idx = stream.index();
    let time_base = stream.time_base();

    let cached = cache_dir.and_then(|dir| index_cache_file(dir, path));
    let entries = match cached.as_deref().and_then(read_index_cache) {
        Some(entries) => entries,
        None => {
            let entries = scan_raw_index(&mut ictx, stream_idx);
            if let Some(file) = &cached {
                let _ = write_index_cache(file, &entries);
            }
            entries
        }
    };
    Ok(entries
        .into_iter()
        .enumerate()
        .map(
            |(idx, (raw_pts, byte_offset, is_keyframe))| PacketIndexEntry {
                frame_index: idx as u64,
                raw_pts,
                pts_us: pts_to_us(raw_pts, time_base),
                byte_offset,
                is_keyframe,
            },
        )
        .collect())
}

fn scan_raw_index(ictx: &mut format::context::Input, stream_idx: usize) -> Vec<RawIndexEntry> {
    for mut stream in ictx.streams_mut() {
        if stream.index() != stream_idx {
            unsafe {
                (*stream.as_mut_ptr()).discard = ffi::AVDiscard::AVDISCARD_ALL;
            }
        }
    }
    let mut entries: Vec<RawIndexEntry> = Vec::new();
    for (stream, packet) in ictx.packets() {
        if stream.index() != stream_idx {
            continue;
        }
        let pts = packet
            .pts()
            .or_else(|| packet.dts())
            .unwrap_or(entries.len() as i64);
        entries.push((pts, packet.position().max(0) as u64, packet.is_key()));
    }
    entries.sort_by_key(|entry| entry.0);
    entries
}

fn index_cache_file(cache_dir: &Path, media_path: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(media_path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut hasher = DefaultHasher::new();
    (media_path, meta.len(), modified).hash(&mut hasher);
    Some(cache_dir.join(format!("{:016x}.vidx", hasher.finish())))
}

fn read_index_cache(file: &Path) -> Option<Vec<RawIndexEntry>> {
    let raw = std::fs::read(file).ok()?;
    let body = raw.strip_prefix(INDEX_CACHE_MAGIC)?;
    let (records, remainder) = body.as_chunks::<INDEX_RECORD_BYTES>();
    if body.is_empty() || !remainder.is_empty() {
        return None;
    }
    let entries: Vec<RawIndexEntry> = records
        .iter()
        .map(|record| {
            Some((
                i64::from_le_bytes(record[..8].try_into().ok()?),
                u64::from_le_bytes(record[8..16].try_into().ok()?),
                record[16] != 0,
            ))
        })
        .collect::<Option<_>>()?;
    if !entries.windows(2).all(|w| w[0].0 <= w[1].0) {
        return None;
    }
    Some(entries)
}

fn write_index_cache(file: &Path, entries: &[RawIndexEntry]) -> std::io::Result<()> {
    if let Some(dir) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut raw = Vec::with_capacity(INDEX_CACHE_MAGIC.len() + entries.len() * INDEX_RECORD_BYTES);
    raw.extend_from_slice(INDEX_CACHE_MAGIC);
    for &(pts, offset, is_keyframe) in entries {
        raw.extend_from_slice(&pts.to_le_bytes());
        raw.extend_from_slice(&offset.to_le_bytes());
        raw.push(u8::from(is_keyframe));
    }
    let seq = VIDX_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = file.as_os_str().to_os_string();
    tmp_name.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let temporary = PathBuf::from(tmp_name);
    if let Err(err) = std::fs::write(&temporary, raw) {
        let _ = std::fs::remove_file(&temporary);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&temporary, file) {
        let _ = std::fs::remove_file(&temporary);
        return Err(err);
    }
    Ok(())
}

pub fn extract_audio_pcm_48k_stereo(path: &Path) -> Result<Option<Vec<f32>>, MediaError> {
    ensure_ffmpeg_init();
    let mut ictx = format::input(path)?;
    let video_start_us = ictx
        .streams()
        .best(Type::Video)
        .and_then(|video| stream_start_us(&video));
    let Some(stream) = ictx.streams().best(Type::Audio) else {
        return Ok(None);
    };
    let stream_idx = stream.index();
    let lead_us = match (stream_start_us(&stream), video_start_us) {
        (Some(audio), Some(video)) => audio
            .saturating_sub(video)
            .clamp(-MAX_AV_START_OFFSET_US, MAX_AV_START_OFFSET_US),
        _ => 0,
    };
    let dec_ctx = ffmpeg_next::codec::Context::from_parameters(stream.parameters())?;
    let mut decoder = dec_ctx.decoder().audio()?;

    let in_layout = if decoder.channel_layout().is_empty() {
        ChannelLayout::default(decoder.channels() as i32)
    } else {
        decoder.channel_layout()
    };
    let mut resampler = AudioResampler::get(
        decoder.format(),
        in_layout,
        decoder.rate(),
        Sample::F32(format::sample::Type::Packed),
        ChannelLayout::STEREO,
        48_000,
    )?;

    let mut decoded = AudioFrame::empty();
    let mut resampled = AudioFrame::empty();
    const MAX_EXTRACTED_AUDIO_SAMPLES: usize = 250_000_000;
    let lead_samples = (lead_us.unsigned_abs() * 48 / 1_000) as usize * 2;
    let mut interleaved = vec![0.0f32; if lead_us > 0 { lead_samples } else { 0 }];

    let append_samples = |frame: &AudioFrame, out: &mut Vec<f32>| {
        if out.len() >= MAX_EXTRACTED_AUDIO_SAMPLES {
            return;
        }
        let samples_per_ch = frame.samples();
        let total_f32 = samples_per_ch.saturating_mul(2);
        let remaining = MAX_EXTRACTED_AUDIO_SAMPLES.saturating_sub(out.len()) & !1;
        let capped_f32 = total_f32.min(remaining);
        let raw_bytes = frame.data(0);
        let byte_len = capped_f32.saturating_mul(4).min(raw_bytes.len());
        out.extend(
            raw_bytes[..byte_len]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| {
                    let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if v.is_finite() { v } else { 0.0 }
                }),
        );
    };

    for (pkt_stream, packet) in ictx.packets() {
        if interleaved.len() >= MAX_EXTRACTED_AUDIO_SAMPLES {
            break;
        }
        if pkt_stream.index() != stream_idx {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut decoded).is_ok() {
            if resampler.run(&decoded, &mut resampled).is_ok() {
                append_samples(&resampled, &mut interleaved);
            }
        }
    }
    let _ = decoder.send_eof();
    while decoder.receive_frame(&mut decoded).is_ok() {
        if resampler.run(&decoded, &mut resampled).is_ok() {
            append_samples(&resampled, &mut interleaved);
        }
    }
    if resampler.flush(&mut resampled).is_ok() && resampled.samples() > 0 {
        append_samples(&resampled, &mut interleaved);
    }
    if lead_us < 0 {
        interleaved.drain(..lead_samples.min(interleaved.len()));
    }

    Ok(Some(interleaved))
}

fn stream_start_us(stream: &format::stream::Stream) -> Option<i64> {
    let start = stream.start_time();
    if start == ffi::AV_NOPTS_VALUE {
        return None;
    }
    let time_base = stream.time_base();
    let raw = i128::from(start) * i128::from(time_base.numerator()) * 1_000_000
        / i128::from(time_base.denominator().max(1));
    Some(raw.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

fn copy_rows(
    src: &[u8],
    stride: usize,
    row_bytes: usize,
    rows: usize,
    fill: u8,
    out: &mut Vec<u8>,
) {
    out.clear();
    let total = row_bytes.saturating_mul(rows);
    if total == 0 {
        return;
    }
    if stride == row_bytes && src.len() >= total {
        out.extend_from_slice(&src[..total]);
        return;
    }
    out.reserve(total);
    if stride < row_bytes {
        let copy = src.len().min(total);
        out.extend_from_slice(&src[..copy]);
        out.resize(total, fill);
        return;
    }
    for row in src.chunks(stride).take(rows) {
        let copy = row.len().min(row_bytes);
        out.extend_from_slice(&row[..copy]);
        if copy < row_bytes {
            out.resize(out.len() + (row_bytes - copy), fill);
        }
    }
    if out.len() < total {
        out.resize(total, fill);
    }
}

fn pack_yuv420p_to_nv12(
    frame: &VideoFrame,
    frame_index: u64,
    pts_us: TimeUs,
    (mut y_plane, mut uv_plane): PlaneBuffers,
) -> Nv12Frame {
    let (width, height) = (frame.width(), frame.height());
    copy_rows(
        frame.data(0),
        frame.stride(0),
        width as usize,
        height as usize,
        16,
        &mut y_plane,
    );

    let uv_w = width.div_ceil(2) as usize;
    let uv_h = height.div_ceil(2) as usize;
    uv_plane.clear();
    uv_plane.resize(uv_w.saturating_mul(uv_h).saturating_mul(2), 128);
    let u_stride = frame.stride(1);
    let v_stride = frame.stride(2);
    if u_stride > 0 && v_stride > 0 && uv_w > 0 {
        let u_rows = frame.data(1).chunks(u_stride);
        let v_rows = frame.data(2).chunks(v_stride);
        for ((dst, u_row), v_row) in uv_plane.chunks_exact_mut(uv_w * 2).zip(u_rows).zip(v_rows) {
            for ((pair, &u), &v) in dst.as_chunks_mut::<2>().0.iter_mut().zip(u_row).zip(v_row) {
                pair[0] = u;
                pair[1] = v;
            }
        }
    }

    Nv12Frame {
        frame_index,
        pts_us,
        width,
        height,
        y_plane,
        uv_plane,
        was_freeze_fallback: false,
    }
}

fn copy_nv12_planes(
    frame: &VideoFrame,
    frame_index: u64,
    pts_us: TimeUs,
    (mut y_plane, mut uv_plane): PlaneBuffers,
) -> Nv12Frame {
    let (width, height) = (frame.width(), frame.height());
    copy_rows(
        frame.data(0),
        frame.stride(0),
        width as usize,
        height as usize,
        16,
        &mut y_plane,
    );
    copy_rows(
        frame.data(1),
        frame.stride(1),
        width.div_ceil(2) as usize * 2,
        height.div_ceil(2) as usize,
        128,
        &mut uv_plane,
    );
    Nv12Frame {
        frame_index,
        pts_us,
        width,
        height,
        y_plane,
        uv_plane,
        was_freeze_fallback: false,
    }
}

pub(crate) fn pts_to_us(raw_pts: i64, tb: ffmpeg_next::Rational) -> TimeUs {
    let us = (raw_pts.max(0) as u128)
        * u128::from(tb.numerator().max(1) as u64)
        * u128::from(US_PER_SECOND)
        / u128::from(tb.denominator().max(1) as u64);
    u64::try_from(us).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_rows_survives_zero_stride_and_truncated_source() {
        let mut out = Vec::new();
        copy_rows(&[1, 2, 3], 0, 4, 3, 128, &mut out);
        assert_eq!(out.len(), 12);
        assert_eq!(&out[..3], &[1, 2, 3]);
        assert!(out[3..].iter().all(|&b| b == 128));

        copy_rows(&[9, 8, 7, 6, 5], 6, 4, 2, 16, &mut out);
        assert_eq!(out.len(), 8);
        assert_eq!(&out[..4], &[9, 8, 7, 6]);
        assert!(out[4..].iter().all(|&b| b == 16));
    }

    #[test]
    fn frame_timeline_and_pts_to_us_survive_non_monotonic_and_extreme_pts() {
        let entries = Arc::new(vec![
            PacketIndexEntry {
                frame_index: 0,
                raw_pts: 100,
                pts_us: 100_000,
                byte_offset: 0,
                is_keyframe: true,
            },
            PacketIndexEntry {
                frame_index: 1,
                raw_pts: 50,
                pts_us: 50_000,
                byte_offset: 10,
                is_keyframe: false,
            },
        ]);
        let timeline = FrameTimeline::new(Rational::FPS_60, &entries);
        let (frame, phase) = timeline.locate(f64::NAN);
        assert!(frame < entries.len() as u64);
        assert!(phase.is_finite());

        assert_eq!(
            pts_to_us(i64::MAX, ffmpeg_next::Rational::new(1000, 1)),
            u64::MAX
        );
    }
}
