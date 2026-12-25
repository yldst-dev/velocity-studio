use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::*;
use gpui_kit::{Context, Image, ImageFormat, RenderImage};
use vel_audio::AudioFormat;
use vel_engine::EngineHandle;
use vel_engine::editing::StereoWaveform;
use vel_schema::{EntityId, TimeUs};

use crate::state::StudioWorkspace;

const MAX_THUMBNAILS: usize = 600;
const REQUEST_AGAIN: Duration = Duration::from_secs(2);

type ThumbnailId = (EntityId, TimeUs);

enum Loading<T> {
    Pending(u64),
    Ready(T),
}

#[derive(Default)]
pub struct MediaCache {
    thumbnails: HashMap<EntityId, HashMap<TimeUs, Arc<RenderImage>>>,
    thumbnail_count: usize,
    order: RefCell<VecDeque<ThumbnailId>>,
    pending: RefCell<HashMap<EntityId, HashMap<TimeUs, Instant>>>,
    waveforms: HashMap<EntityId, Loading<Option<Arc<StereoWaveform>>>>,
    formats: HashMap<EntityId, Loading<Option<AudioFormat>>>,
    next_request: u64,
}

impl MediaCache {
    pub fn thumbnail(
        &self,
        engine: &EngineHandle,
        asset_id: &EntityId,
        source_us: TimeUs,
    ) -> Option<Arc<RenderImage>> {
        if let Some(image) = self
            .thumbnails
            .get(asset_id)
            .and_then(|by_time| by_time.get(&source_us))
        {
            return Some(Arc::clone(image));
        }
        let mut pending = self.pending.borrow_mut();
        let pending_count: usize = pending.values().map(HashMap::len).sum();
        if pending_count > MAX_THUMBNAILS * 2 {
            pending.retain(|_, by_time| {
                by_time.retain(|_, asked_at| asked_at.elapsed() < REQUEST_AGAIN);
                !by_time.is_empty()
            });
        }
        let is_waiting = pending
            .get(asset_id)
            .and_then(|by_time| by_time.get(&source_us))
            .is_some_and(|asked_at| asked_at.elapsed() < REQUEST_AGAIN);
        if !is_waiting && engine.is_video_ready(asset_id) {
            engine.request_thumbnail(asset_id, source_us);
            pending
                .entry(asset_id.clone())
                .or_default()
                .insert(source_us, Instant::now());
        }
        None
    }

    pub fn nearest_thumbnail(
        &self,
        asset_id: &EntityId,
        source_us: TimeUs,
    ) -> Option<Arc<RenderImage>> {
        self.thumbnails
            .get(asset_id)?
            .iter()
            .min_by_key(|(at, _)| at.abs_diff(source_us))
            .map(|(_, image)| Arc::clone(image))
    }

    pub fn receive_thumbnails(
        &mut self,
        engine: &EngineHandle,
        cx: &mut Context<StudioWorkspace>,
    ) -> bool {
        let finished = engine.take_thumbnails();
        if finished.is_empty() {
            return false;
        }
        for thumbnail in finished {
            let asset_id = thumbnail.key.asset_id;
            let source_us = thumbnail.key.source_us;
            {
                let mut pending = self.pending.borrow_mut();
                if let Entry::Occupied(mut entry) = pending.entry(asset_id.clone()) {
                    entry.get_mut().remove(&source_us);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
            if !engine.is_video_ready(&asset_id) {
                continue;
            }
            let image = Image::from_bytes(ImageFormat::Pnm, thumbnail.ppm);
            if let Ok(image) = image.to_image_data(cx.svg_renderer()) {
                let replaced = self
                    .thumbnails
                    .entry(asset_id.clone())
                    .or_default()
                    .insert(source_us, image);
                if let Some(replaced) = replaced {
                    cx.drop_image(replaced, None);
                } else {
                    self.thumbnail_count += 1;
                    self.order.borrow_mut().push_back((asset_id, source_us));
                }
            }
        }
        while self.thumbnail_count > MAX_THUMBNAILS {
            let Some((asset_id, source_us)) = self.order.borrow_mut().pop_front() else {
                break;
            };
            let removed = match self.thumbnails.entry(asset_id) {
                Entry::Occupied(mut entry) => {
                    let img = entry.get_mut().remove(&source_us);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                    img
                }
                Entry::Vacant(_) => None,
            };
            if let Some(image) = removed {
                self.thumbnail_count = self.thumbnail_count.saturating_sub(1);
                cx.drop_image(image, None);
            }
        }
        true
    }

    pub fn forget_asset(&mut self, asset_id: &EntityId, cx: &mut Context<StudioWorkspace>) {
        if let Some(by_time) = self.thumbnails.remove(asset_id) {
            self.thumbnail_count = self.thumbnail_count.saturating_sub(by_time.len());
            for (_, image) in by_time {
                cx.drop_image(image, None);
            }
        }
        self.order.borrow_mut().retain(|(id, _)| id != asset_id);
        self.pending.borrow_mut().remove(asset_id);
        self.waveforms.remove(asset_id);
        self.formats.remove(asset_id);
    }

    pub fn retain_assets(
        &mut self,
        assets: &std::collections::BTreeMap<EntityId, vel_schema::MediaAsset>,
        cx: &mut Context<StudioWorkspace>,
    ) {
        let stale: Vec<EntityId> = self
            .thumbnails
            .keys()
            .filter(|id| !assets.contains_key(*id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(by_time) = self.thumbnails.remove(&id) {
                self.thumbnail_count = self.thumbnail_count.saturating_sub(by_time.len());
                for (_, image) in by_time {
                    cx.drop_image(image, None);
                }
            }
        }
        self.order
            .borrow_mut()
            .retain(|(id, _)| assets.contains_key(id));
        self.pending
            .borrow_mut()
            .retain(|id, _| assets.contains_key(id));
        self.waveforms.retain(|id, _| assets.contains_key(id));
        self.formats.retain(|id, _| assets.contains_key(id));
    }

    pub fn clear(&mut self, cx: &mut Context<StudioWorkspace>) {
        for (_, by_time) in self.thumbnails.drain() {
            for (_, image) in by_time {
                cx.drop_image(image, None);
            }
        }
        self.thumbnail_count = 0;
        self.order.borrow_mut().clear();
        self.pending.borrow_mut().clear();
        self.waveforms.clear();
        self.formats.clear();
    }

    pub fn waveform(&self, asset_id: &str) -> Option<Arc<StereoWaveform>> {
        match self.waveforms.get(asset_id)? {
            Loading::Ready(waveform) => waveform.clone(),
            Loading::Pending(_) => None,
        }
    }

    pub fn format(&self, asset_id: &str) -> Option<AudioFormat> {
        match self.formats.get(asset_id)? {
            Loading::Ready(format) => *format,
            Loading::Pending(_) => None,
        }
    }

    fn alloc_request(&mut self) -> u64 {
        self.next_request = self.next_request.wrapping_add(1);
        self.next_request
    }

    fn begin_waveform(&mut self, asset_id: &EntityId) -> Option<u64> {
        if self.waveforms.contains_key(asset_id) {
            return None;
        }
        let req = self.alloc_request();
        self.waveforms
            .insert(asset_id.clone(), Loading::Pending(req));
        Some(req)
    }

    fn finish_waveform(
        &mut self,
        asset_id: EntityId,
        req: u64,
        waveform: Option<Arc<StereoWaveform>>,
    ) -> bool {
        if !matches!(self.waveforms.get(&asset_id), Some(Loading::Pending(cur)) if *cur == req) {
            return false;
        }
        self.waveforms.insert(asset_id, Loading::Ready(waveform));
        true
    }

    fn begin_format(&mut self, asset_id: &EntityId) -> Option<u64> {
        if self.formats.contains_key(asset_id) {
            return None;
        }
        let req = self.alloc_request();
        self.formats.insert(asset_id.clone(), Loading::Pending(req));
        Some(req)
    }

    fn finish_format(&mut self, asset_id: EntityId, req: u64, format: Option<AudioFormat>) -> bool {
        if !matches!(self.formats.get(&asset_id), Some(Loading::Pending(cur)) if *cur == req) {
            return false;
        }
        self.formats.insert(asset_id, Loading::Ready(format));
        true
    }
}

impl StudioWorkspace {
    pub fn load_waveform(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        let Some(req) = self.media.begin_waveform(asset_id) else {
            return;
        };
        let engine = self.engine.clone();
        let id = asset_id.clone();
        let work = cx.background_spawn(async move { engine.stereo_waveform(&id).map(Arc::new) });
        let id = asset_id.clone();
        cx.spawn(async move |this, cx| {
            let waveform = work.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.media.finish_waveform(id, req, waveform) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn load_audio_format(&mut self, asset_id: &EntityId, cx: &mut Context<Self>) {
        let Some(req) = self.media.begin_format(asset_id) else {
            return;
        };
        let engine = self.engine.clone();
        let id = asset_id.clone();
        let work = cx.background_spawn(async move { engine.audio_format(&id) });
        let id = asset_id.clone();
        cx.spawn(async move |this, cx| {
            let format = work.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.media.finish_format(id, req, format) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_waveform_and_format_completions_are_dropped() {
        let mut cache = MediaCache::default();
        let id = "asset-1".to_string();
        let req1 = cache.begin_waveform(&id).expect("first waveform request");
        assert!(cache.begin_waveform(&id).is_none());

        cache.waveforms.clear();
        assert!(!cache.finish_waveform(id.clone(), req1, None));
        assert!(!cache.waveforms.contains_key(&id));

        let req2 = cache.begin_waveform(&id).expect("second waveform request");
        assert!(!cache.finish_waveform(id.clone(), req1, None));
        assert!(cache.finish_waveform(id.clone(), req2, None));

        let f_req1 = cache.begin_format(&id).expect("first format request");
        cache.formats.remove(&id);
        let f_req2 = cache.begin_format(&id).expect("second format request");
        let fmt = Some(AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        });
        assert!(!cache.finish_format(id.clone(), f_req1, fmt));
        assert!(cache.format(&id).is_none());
        assert!(cache.finish_format(id.clone(), f_req2, fmt));
        assert_eq!(cache.format(&id), fmt);
    }
}
