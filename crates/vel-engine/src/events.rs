use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use vel_schema::{
    AudioDeviceChangedEvent, EngineDiagnostic, EntityId, ExportProgressEvent, IngestProgressEvent,
};

const MAX_BUFFERED_EVENTS: usize = 256;

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Diagnostic(EngineDiagnostic),
    AudioDeviceChanged(AudioDeviceChangedEvent),
    IngestProgress(IngestProgressEvent),
    ExportProgress(ExportProgressEvent),
    ProjectChanged,
    ProxyProgress {
        asset_id: EntityId,
        percent: f32,
        is_finished: bool,
    },
    HighlightsScanned {
        asset_id: EntityId,
        count: usize,
    },
    RoughCutAssembled {
        clip_count: usize,
        variant_slots: usize,
    },
    YoutubeStatus {
        active: bool,
        percent: f32,
        detail: String,
    },
    Toast {
        title: String,
        detail: String,
        is_error: bool,
    },
}

type EventListener = Arc<dyn Fn(&EngineEvent) + Send + Sync>;

#[derive(Default)]
pub struct EngineEventBus {
    queue: Mutex<VecDeque<EngineEvent>>,
    listeners: Mutex<Vec<EventListener>>,
}

impl EngineEventBus {
    pub fn emit(&self, event: EngineEvent) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(event.clone());
            while q.len() > MAX_BUFFERED_EVENTS {
                q.pop_front();
            }
        }
        if let Ok(listeners) = self.listeners.lock() {
            for listener in listeners.iter() {
                listener(&event);
            }
        }
    }

    pub fn subscribe(&self, listener: EventListener) {
        if let Ok(mut listeners) = self.listeners.lock() {
            listeners.push(listener);
        }
    }

    pub fn drain(&self) -> Vec<EngineEvent> {
        let Ok(mut q) = self.queue.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }
}
