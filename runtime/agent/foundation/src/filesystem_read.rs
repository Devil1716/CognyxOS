//! Sandboxed filesystem.read capability (PR #3 port).

use crate::events::{Event, EventBus};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ReadToolError {
    pub failure_mode: String,
    pub message: String,
}

pub struct FilesystemReadTool {
    allowed_root: PathBuf,
    event_bus: Option<EventBus>,
    publisher: Option<String>,
}

impl FilesystemReadTool {
    pub const CAPABILITY_ID: &'static str = "org.cognyx.filesystem.read";
    pub const VERSION: &'static str = "1.0";
    pub const RISK_LEVEL: &'static str = "low";

    pub fn new(
        allowed_root: impl AsRef<Path>,
        event_bus: Option<EventBus>,
        publisher: Option<String>,
    ) -> Result<Self, String> {
        let root = allowed_root.as_ref();
        if root.as_os_str().is_empty() {
            return Err("allowed_root is required.".into());
        }
        if event_bus.is_some() && publisher.as_ref().map(|p| p.is_empty()).unwrap_or(true) {
            return Err("publisher is required when event_bus is provided.".into());
        }
        Ok(Self {
            allowed_root: root
                .canonicalize()
                .unwrap_or_else(|_| root.to_path_buf()),
            event_bus,
            publisher,
        })
    }

    pub fn descriptor(&self) -> Value {
        json!({
            "capability_id": Self::CAPABILITY_ID,
            "version": Self::VERSION,
            "risk_level": Self::RISK_LEVEL,
            "input_schema": "https://schemas.cognyx.org/filesystem/v1/read-input.schema.json",
            "output_schema": "https://schemas.cognyx.org/filesystem/v1/read-output.schema.json",
            "required_permissions": ["filesystem.read"],
            "failure_modes": ["validation_failed", "resource_unavailable", "internal"],
            "idempotency": "supported",
            "audit_classification": "restricted",
        })
    }

    fn publish(&self, payload: Value) {
        let Some(bus) = &self.event_bus else {
            return;
        };
        let publisher = self
            .publisher
            .as_ref()
            .expect("Tool event publisher is not configured.");
        bus.publish(Event {
            event_type: "org.cognyx.tool.executed".into(),
            payload,
            publisher: publisher.clone(),
            aggregate_id: Self::CAPABILITY_ID.into(),
        });
    }

    fn validate_request(request: &Value) -> Result<String, ReadToolError> {
        let path = request
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ReadToolError {
                failure_mode: "validation_failed".into(),
                message: "Request field 'path' must be a non-empty string.".into(),
            })?;
        Ok(path.to_string())
    }

    fn resolve_within_root(&self, path: &str) -> Result<PathBuf, ReadToolError> {
        let raw = PathBuf::from(path);
        let joined = if raw.is_absolute() {
            raw
        } else {
            self.allowed_root.join(raw)
        };
        let candidate = normalize_path(&joined);
        if !candidate.starts_with(&self.allowed_root) {
            return Err(ReadToolError {
                failure_mode: "validation_failed".into(),
                message: "Path is outside the allowed root directory.".into(),
            });
        }
        Ok(candidate.canonicalize().unwrap_or(candidate))
    }

    pub fn execute(&self, request: &Value) -> Result<Value, ReadToolError> {
        let invocation_id = Uuid::now_v7().to_string();
        match (|| {
            let path = Self::validate_request(request)?;
            let resolved = self.resolve_within_root(&path)?;
            let content = std::fs::read_to_string(&resolved).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    ReadToolError {
                        failure_mode: "resource_unavailable".into(),
                        message: format!("File not found: {}", resolved.display()),
                    }
                } else {
                    ReadToolError {
                        failure_mode: "resource_unavailable".into(),
                        message: format!("Could not read file: {} ({e})", resolved.display()),
                    }
                }
            })?;
            Ok::<_, ReadToolError>(json!({
                "path": resolved.to_string_lossy(),
                "content": content,
            }))
        })() {
            Ok(result) => {
                self.publish(json!({
                    "tool_id": Self::CAPABILITY_ID,
                    "invocation_id": invocation_id,
                    "outcome": "completed",
                }));
                Ok(result)
            }
            Err(exc) => {
                self.publish(json!({
                    "tool_id": Self::CAPABILITY_ID,
                    "invocation_id": invocation_id,
                    "outcome": "failed",
                    "failure_mode": exc.failure_mode,
                }));
                Err(exc)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_file_inside_allowed_root() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("notes.txt");
        std::fs::write(&target, "hello cognyx").unwrap();
        let tool = FilesystemReadTool::new(dir.path(), None, None).unwrap();
        let result = tool.execute(&json!({"path": "notes.txt"})).unwrap();
        assert_eq!(result["content"], "hello cognyx");
    }

    #[test]
    fn rejects_path_outside_root() {
        let dir = tempfile::tempdir().unwrap();
        let tool = FilesystemReadTool::new(dir.path(), None, None).unwrap();
        let err = tool
            .execute(&json!({"path": "../escape.txt"}))
            .unwrap_err();
        assert_eq!(err.failure_mode, "validation_failed");
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            Component::Normal(s) => out.push(s),
            Component::RootDir | Component::Prefix(_) => {
                out.push(c.as_os_str());
            }
        }
    }
    out
}
