//! Sandboxed filesystem.write capability (PR #3 port).

use crate::events::{Event, EventBus};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
#[error("{message}")]
pub struct WriteToolError {
    pub failure_mode: String,
    pub message: String,
}

pub struct FilesystemWriteTool {
    allowed_root: PathBuf,
    event_bus: Option<EventBus>,
    publisher: Option<String>,
}

impl FilesystemWriteTool {
    pub const CAPABILITY_ID: &'static str = "org.cognyx.filesystem.write";
    pub const VERSION: &'static str = "1.0";
    pub const RISK_LEVEL: &'static str = "medium";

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
            "input_schema": "https://schemas.cognyx.org/filesystem/v1/write-input.schema.json",
            "output_schema": "https://schemas.cognyx.org/filesystem/v1/write-output.schema.json",
            "required_permissions": ["filesystem.write"],
            "failure_modes": ["validation_failed", "internal"],
            "idempotency": "supported",
            "audit_classification": "restricted",
            "rollback": {"strategy": "delete_created_or_restore_previous", "supported": false},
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

    fn validate_request(request: &Value) -> Result<(String, String), WriteToolError> {
        let path = request
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| WriteToolError {
                failure_mode: "validation_failed".into(),
                message: "Request field 'path' must be a non-empty string.".into(),
            })?
            .to_string();
        let content = request
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| WriteToolError {
                failure_mode: "validation_failed".into(),
                message: "Request field 'content' must be a string.".into(),
            })?
            .to_string();
        Ok((path, content))
    }

    fn resolve_within_root(&self, path: &str) -> Result<PathBuf, WriteToolError> {
        let raw = PathBuf::from(path);
        let joined = if raw.is_absolute() {
            raw
        } else {
            self.allowed_root.join(raw)
        };
        let candidate = normalize_path(&joined);
        let parent = candidate
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.allowed_root.clone());
        if !candidate.starts_with(&self.allowed_root) || !parent.starts_with(&self.allowed_root)
        {
            return Err(WriteToolError {
                failure_mode: "validation_failed".into(),
                message: "Path is outside the allowed root directory.".into(),
            });
        }
        Ok(candidate)
    }

    pub fn execute(&self, request: &Value) -> Result<Value, WriteToolError> {
        let invocation_id = Uuid::now_v7().to_string();
        match (|| {
            let (path, content) = Self::validate_request(request)?;
            let resolved = self.resolve_within_root(&path)?;
            let bytes = content.as_bytes();
            std::fs::write(&resolved, bytes).map_err(|e| WriteToolError {
                failure_mode: "internal".into(),
                message: format!("Could not write file: {} ({e})", resolved.display()),
            })?;
            Ok::<_, WriteToolError>(json!({
                "path": resolved.to_string_lossy(),
                "bytes_written": bytes.len(),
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
    fn writes_text_inside_allowed_root() {
        let dir = tempfile::tempdir().unwrap();
        let tool = FilesystemWriteTool::new(dir.path(), None, None).unwrap();
        let result = tool
            .execute(&json!({"path": "notes.txt", "content": "hello cognyx"}))
            .unwrap();
        assert_eq!(result["bytes_written"], "hello cognyx".len());
        let on_disk = std::fs::read_to_string(dir.path().join("notes.txt")).unwrap();
        assert_eq!(on_disk, "hello cognyx");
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
