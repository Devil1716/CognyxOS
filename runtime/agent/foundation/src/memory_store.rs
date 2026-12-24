//! In-memory memory store (PR #3 port).

use crate::events::{Event, EventBus};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{message}")]
pub struct MemoryError {
    pub failure_mode: String,
    pub message: String,
}

pub struct MemoryStore {
    event_bus: Option<EventBus>,
    publisher: Option<String>,
    data: Mutex<HashMap<String, Value>>,
    revisions: Mutex<HashMap<String, u64>>,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl MemoryStore {
    pub fn new(event_bus: Option<EventBus>, publisher: Option<String>) -> Self {
        if event_bus.is_some() && publisher.as_ref().map(|p| p.is_empty()).unwrap_or(true) {
            panic!("publisher is required when event_bus is provided.");
        }
        Self {
            event_bus,
            publisher,
            data: Mutex::new(HashMap::new()),
            revisions: Mutex::new(HashMap::new()),
        }
    }

    fn publish(&self, memory_id: &str, operation: &str, revision: u64) {
        let Some(bus) = &self.event_bus else {
            return;
        };
        let publisher = self
            .publisher
            .as_ref()
            .expect("Memory event publisher is not configured.");
        bus.publish(Event {
            event_type: "org.cognyx.memory.updated".into(),
            payload: serde_json::json!({
                "memory_id": memory_id,
                "operation": operation,
                "revision": revision,
            }),
            publisher: publisher.clone(),
            aggregate_id: memory_id.into(),
        });
    }

    pub fn set(&self, memory_id: impl Into<String>, value: Value) {
        let memory_id = memory_id.into();
        let revision = {
            let mut revisions = self.revisions.lock().expect("memory rev");
            let rev = revisions.get(&memory_id).copied().unwrap_or(0) + 1;
            revisions.insert(memory_id.clone(), rev);
            self.data
                .lock()
                .expect("memory data")
                .insert(memory_id.clone(), value);
            rev
        };
        self.publish(&memory_id, "write", revision);
    }

    pub fn get(&self, memory_id: &str) -> Result<Value, MemoryError> {
        self.data
            .lock()
            .expect("memory data")
            .get(memory_id)
            .cloned()
            .ok_or_else(|| MemoryError {
                failure_mode: "resource_unavailable".into(),
                message: format!("Memory not found: {memory_id}"),
            })
    }

    pub fn delete(&self, memory_id: &str) {
        let revision = {
            let mut data = self.data.lock().expect("memory data");
            if !data.contains_key(memory_id) {
                return;
            }
            data.remove(memory_id);
            let mut revisions = self.revisions.lock().expect("memory rev");
            let rev = revisions.get(memory_id).copied().unwrap_or(0) + 1;
            revisions.insert(memory_id.to_string(), rev);
            rev
        };
        self.publish(memory_id, "delete", revision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_then_get() {
        let store = MemoryStore::default();
        store.set("greeting", serde_json::json!("hello"));
        assert_eq!(store.get("greeting").unwrap(), serde_json::json!("hello"));
    }

    #[test]
    fn get_missing_raises() {
        let store = MemoryStore::default();
        let err = store.get("missing").unwrap_err();
        assert_eq!(err.failure_mode, "resource_unavailable");
    }
}
