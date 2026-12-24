//! In-memory WorldState per session — updated by observations and tool results.

use crate::observation::{Observation, ObservationKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

const MAX_RECENT_OBSERVATIONS: usize = 32;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct WindowSnapshot {
    pub window_id: String,
    pub title: Option<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct FileSnapshot {
    pub path: String,
    pub exists: bool,
    pub content_preview: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ProcessSnapshot {
    pub process_id: String,
    pub name: Option<String>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TaskStateSnapshot {
    pub objective: Option<String>,
    pub current_step: Option<String>,
    pub completed_steps: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CapabilityStateSnapshot {
    pub last_capability: Option<String>,
    pub last_success: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorldState {
    pub active_windows: Vec<WindowSnapshot>,
    pub relevant_files: HashMap<String, FileSnapshot>,
    pub running_processes: Vec<ProcessSnapshot>,
    pub task_state: TaskStateSnapshot,
    pub capability_state: CapabilityStateSnapshot,
    pub verification_state: Option<String>,
    pub recent_observations: Vec<Observation>,
}

impl WorldState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_observation(&mut self, obs: &Observation) {
        match obs.kind {
            ObservationKind::FilesystemState => self.merge_filesystem_observation(obs),
            ObservationKind::WindowState => self.merge_window_observation(obs),
            ObservationKind::ProcessState => self.merge_process_observation(obs),
            ObservationKind::VerificationResult => {
                self.verification_state = obs
                    .payload
                    .get("outcome")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            ObservationKind::CommandResult => {}
        }
        self.push_observation(obs.clone());
    }

    pub fn apply_tool_result(&mut self, tool: &str, success: bool, output: &Value) {
        self.capability_state.last_capability = Some(tool.to_string());
        self.capability_state.last_success = success;
        if tool.contains("filesystem") {
            if let Some(path) = output
                .get("path")
                .or_else(|| output.get("target"))
                .and_then(Value::as_str)
            {
                let preview = output
                    .get("content")
                    .and_then(Value::as_str)
                    .map(|s| truncate(s, 256));
                self.relevant_files.insert(
                    path.to_string(),
                    FileSnapshot {
                        path: path.to_string(),
                        exists: success,
                        content_preview: preview,
                        size_bytes: output.get("size").and_then(Value::as_u64),
                    },
                );
            }
        }
    }

    fn merge_filesystem_observation(&mut self, obs: &Observation) {
        let path = obs
            .payload
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("");
        if path.is_empty() {
            return;
        }
        let success = obs.payload["success"].as_bool().unwrap_or(false);
        let data = obs.payload.get("data").cloned().unwrap_or(Value::Null);
        let preview = data
            .get("content")
            .and_then(Value::as_str)
            .map(|s| truncate(s, 256));
        self.relevant_files.insert(
            path.to_string(),
            FileSnapshot {
                path: path.to_string(),
                exists: success,
                content_preview: preview,
                size_bytes: data.get("size").and_then(Value::as_u64),
            },
        );
    }

    fn merge_window_observation(&mut self, obs: &Observation) {
        let windows = obs.payload.get("windows").cloned().unwrap_or(Value::Null);
        if let Some(arr) = windows.as_array() {
            self.active_windows = arr
                .iter()
                .filter_map(|w| {
                    Some(WindowSnapshot {
                        window_id: w.get("window_id")?.as_str()?.to_string(),
                        title: w
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        focused: w.get("focused").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect();
        } else if let Some(wid) = obs
            .payload
            .get("window_id")
            .and_then(Value::as_str)
        {
            self.active_windows.push(WindowSnapshot {
                window_id: wid.to_string(),
                title: obs
                    .payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                focused: obs.payload.get("focused").and_then(Value::as_bool).unwrap_or(false),
            });
        }
    }

    fn merge_process_observation(&mut self, obs: &Observation) {
        let processes = obs.payload.get("processes").cloned().unwrap_or(Value::Null);
        if let Some(arr) = processes.as_array() {
            self.running_processes = arr
                .iter()
                .filter_map(|p| {
                    let process_id = p
                        .get("process_id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            p.get("pid")
                                .and_then(Value::as_u64)
                                .map(|n| n.to_string())
                        })?;
                    Some(ProcessSnapshot {
                        process_id,
                        name: p.get("name").and_then(Value::as_str).map(str::to_string),
                        status: p.get("status").and_then(Value::as_str).map(str::to_string),
                    })
                })
                .collect();
        }
    }

    fn push_observation(&mut self, obs: Observation) {
        self.recent_observations.push(obs);
        if self.recent_observations.len() > MAX_RECENT_OBSERVATIONS {
            let drain = self.recent_observations.len() - MAX_RECENT_OBSERVATIONS;
            self.recent_observations.drain(0..drain);
        }
    }

    /// Budget-aware summary for ContextManager (not full trajectory dump).
    pub fn summary(&self, max_chars: usize) -> String {
        let mut parts = Vec::new();
        if !self.relevant_files.is_empty() {
            parts.push(format!("files={}", self.relevant_files.len()));
        }
        if !self.active_windows.is_empty() {
            parts.push(format!("windows={}", self.active_windows.len()));
        }
        if !self.running_processes.is_empty() {
            parts.push(format!("processes={}", self.running_processes.len()));
        }
        if let Some(v) = &self.verification_state {
            parts.push(format!("verify={v}"));
        }
        if let Some(cap) = &self.capability_state.last_capability {
            parts.push(format!(
                "last_cap={cap}:{}",
                if self.capability_state.last_success {
                    "ok"
                } else {
                    "fail"
                }
            ));
        }
        parts.push(format!("observations={}", self.recent_observations.len()));
        let raw = parts.join("; ");
        if raw.len() <= max_chars {
            raw
        } else {
            format!("{}…", &raw[..max_chars.saturating_sub(1)])
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max.saturating_sub(1)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::{ObservationKind, ObservationRequest};
    use serde_json::json;

    fn obs(kind: ObservationKind, payload: Value) -> Observation {
        Observation {
            observation_type: kind.as_str().into(),
            kind,
            payload,
            timestamp_ms: 1,
            source_step: None,
            capability: None,
        }
    }

    #[test]
    fn state_survives_turn_boundaries() {
        let mut ws = WorldState::new();
        ws.apply_observation(&obs(
            ObservationKind::FilesystemState,
            json!({"path": "a.txt", "success": true, "data": {"content": "hello"}}),
        ));
        ws.apply_tool_result("filesystem.write", true, &json!({"path": "b.txt", "content": "world"}));
        assert_eq!(ws.relevant_files.len(), 2);
        assert!(ws.summary(512).contains("files=2"));
    }

    #[test]
    fn bounded_observations() {
        let mut ws = WorldState::new();
        for i in 0..50 {
            ws.apply_observation(&obs(
                ObservationKind::CommandResult,
                json!({"i": i}),
            ));
        }
        assert!(ws.recent_observations.len() <= MAX_RECENT_OBSERVATIONS);
    }
}
