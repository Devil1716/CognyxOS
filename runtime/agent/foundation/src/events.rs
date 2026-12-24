//! Minimal event bus used by foundation agents, tools, and memory.

use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Event {
    pub event_type: String,
    pub payload: Value,
    pub publisher: String,
    pub aggregate_id: String,
}

type Subscriber = Arc<dyn Fn(&Event) + Send + Sync>;

#[derive(Default, Clone)]
pub struct EventBus {
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe<F>(&self, f: F)
    where
        F: Fn(&Event) + Send + Sync + 'static,
    {
        self.subscribers
            .lock()
            .expect("event bus lock")
            .push(Arc::new(f));
    }

    pub fn publish(&self, event: Event) {
        let subscribers = self.subscribers.lock().expect("event bus lock").clone();
        for sub in subscribers {
            sub(&event);
        }
    }
}
