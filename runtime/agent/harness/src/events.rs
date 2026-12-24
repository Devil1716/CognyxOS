//! In-process harness event bus (no distributed dependency).
//! Kept separate from foundation EventBus to avoid Cargo cycles.

use cognyx_agent_core::AgentEventKind;
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct HarnessEvent {
    pub event_type: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub step_id: Option<String>,
    pub payload: Value,
    pub kind: AgentEventKind,
}

impl HarnessEvent {
    pub fn new(
        event_type: impl Into<String>,
        session_id: impl Into<String>,
        turn_id: Option<String>,
        step_id: Option<String>,
        payload: Value,
    ) -> Self {
        let event_type = event_type.into();
        let kind = AgentEventKind::from_wire(&event_type);
        Self {
            event_type,
            session_id: session_id.into(),
            turn_id,
            step_id,
            payload,
            kind,
        }
    }

    pub fn to_core_kind(&self) -> AgentEventKind {
        self.kind.clone()
    }
}

type Subscriber = Arc<dyn Fn(&HarnessEvent) + Send + Sync>;

#[derive(Clone, Default)]
pub struct EventBus {
    subscribers: Arc<Mutex<Vec<(Option<String>, Subscriber)>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe to all events, or only those whose type starts with `event_type_prefix`.
    pub fn subscribe<F>(&self, event_type_prefix: Option<&str>, handler: F)
    where
        F: Fn(&HarnessEvent) + Send + Sync + 'static,
    {
        self.subscribers
            .lock()
            .expect("event bus lock")
            .push((event_type_prefix.map(str::to_string), Arc::new(handler)));
    }

    pub fn publish(&self, event: HarnessEvent) {
        let subscribers = self.subscribers.lock().expect("event bus lock").clone();
        for (prefix, sub) in subscribers {
            let matches = match &prefix {
                None => true,
                Some(p) => event.event_type.starts_with(p.as_str()),
            };
            if matches {
                sub(&event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn subscribe_filters_by_prefix() {
        let bus = EventBus::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        bus.subscribe(Some("session."), move |_| {
            h.fetch_add(1, Ordering::SeqCst);
        });
        bus.publish(HarnessEvent::new(
            "session.created",
            "s1",
            None,
            None,
            Value::Null,
        ));
        bus.publish(HarnessEvent::new(
            "turn.started",
            "s1",
            Some("t1".into()),
            None,
            Value::Null,
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn maps_to_core_event_kind() {
        let ev = HarnessEvent::new(
            "agent.loop.started",
            "s",
            None,
            None,
            Value::Null,
        );
        assert_eq!(ev.to_core_kind(), AgentEventKind::AgentLoopStarted);
    }
}
