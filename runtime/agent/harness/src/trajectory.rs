//! Append-only trajectory store (JSONL per session).

use crate::events::{EventBus, HarnessEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tracing::info;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrajectoryEvent {
    pub event_id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub step_id: Option<String>,
    pub timestamp_ms: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
}

pub struct TrajectoryStore {
    base_dir: PathBuf,
    lock: Mutex<()>,
}

impl TrajectoryStore {
    pub fn new(base_dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        let base_dir = base_dir.into();
        fs::create_dir_all(&base_dir)?;
        Ok(Self {
            base_dir,
            lock: Mutex::new(()),
        })
    }

    pub fn path_for(&self, session_id: &str) -> PathBuf {
        self.base_dir
            .join(format!("{session_id}.trajectory.jsonl"))
    }

    pub fn append(&self, mut event: TrajectoryEvent) -> std::io::Result<()> {
        event.payload = redact_payload(event.payload);
        let _guard = self.lock.lock().expect("trajectory lock");
        let path = self.path_for(&event.session_id);
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let line = serde_json::to_string(&event)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        writeln!(file, "{line}")?;
        info!(
            event = "trajectory.appended",
            session_id = %event.session_id,
            event_type = %event.event_type,
            "trajectory event appended"
        );
        Ok(())
    }

    pub fn emit(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        event_type: &str,
        payload: Value,
        bus: Option<&EventBus>,
    ) {
        let event = TrajectoryEvent {
            event_id: format!("tev-{}", uuid::Uuid::now_v7()),
            session_id: session_id.to_string(),
            turn_id: turn_id.map(str::to_string),
            step_id: step_id.map(str::to_string),
            timestamp_ms: now_ms(),
            event_type: event_type.to_string(),
            payload: payload.clone(),
        };
        let _ = self.append(event);
        if let Some(bus) = bus {
            bus.publish(HarnessEvent::new(
                event_type,
                session_id,
                turn_id.map(str::to_string),
                step_id.map(str::to_string),
                payload,
            ));
        }
    }

    pub fn read_all(&self, session_id: &str) -> std::io::Result<Vec<TrajectoryEvent>> {
        let path = self.path_for(session_id);
        if !path.exists() {
            return Ok(vec![]);
        }
        let file = fs::File::open(path)?;
        let reader = BufReader::new(file);
        let mut events = Vec::new();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let event: TrajectoryEvent = serde_json::from_str(&line)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            events.push(event);
        }
        Ok(events)
    }

    pub fn line_count(&self, session_id: &str) -> usize {
        self.read_all(session_id).map(|e| e.len()).unwrap_or(0)
    }

    /// Snapshot copy for session fork — does not mutate the source file.
    pub fn copy_to(&self, from_session: &str, to_session: &str) -> std::io::Result<()> {
        let events = self.read_all(from_session)?;
        for mut event in events {
            event.event_id = format!("tev-{}", uuid::Uuid::now_v7());
            event.session_id = to_session.to_string();
            self.append(event)?;
        }
        Ok(())
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn redact_payload(mut payload: Value) -> Value {
    const SENSITIVE: &[&str] = &[
        "password",
        "token",
        "secret",
        "credential",
        "api_key",
        "apikey",
        "authorization",
        "clipboard",
        "clipboard_content",
    ];
    if let Some(obj) = payload.as_object_mut() {
        for key in obj.keys().cloned().collect::<Vec<_>>() {
            let lower = key.to_ascii_lowercase();
            if SENSITIVE.iter().any(|s| lower.contains(s)) {
                obj.insert(key, Value::String("[REDACTED]".into()));
            }
        }
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_only_and_redaction() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrajectoryStore::new(dir.path()).unwrap();
        store
            .append(TrajectoryEvent {
                event_id: "e1".into(),
                session_id: "s1".into(),
                turn_id: None,
                step_id: None,
                timestamp_ms: 1,
                event_type: "session.created".into(),
                payload: serde_json::json!({"password": "secret123", "ok": true}),
            })
            .unwrap();
        store
            .append(TrajectoryEvent {
                event_id: "e2".into(),
                session_id: "s1".into(),
                turn_id: Some("t1".into()),
                step_id: None,
                timestamp_ms: 2,
                event_type: "turn.started".into(),
                payload: Value::Null,
            })
            .unwrap();
        let events = store.read_all("s1").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].payload["password"], "[REDACTED]");
        assert_eq!(events[0].payload["ok"], true);
        assert_eq!(store.line_count("s1"), 2);
    }
}
