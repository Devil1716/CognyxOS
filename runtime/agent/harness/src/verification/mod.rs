//! Reusable verification primitives promoted from Phase 13.5 GuiHarness.

use cognyx_agent_core::PermissionContext;
use cognyx_capability::gui_test;
use cognyx_gateway::{CapabilityGateway, CapabilityRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum VerificationSpec {
    /// Title-only ownership check (no gateway call).
    WindowTitleOwnership { title: String },
    Focus { window_id: String },
    TextContent {
        window_id: String,
        expected: String,
        document_path: Option<PathBuf>,
    },
    /// Local filesystem readback (no GUI).
    FilesystemReadback {
        path: PathBuf,
        expected: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum VerificationOutcome {
    Passed,
    Failed(String),
}

impl VerificationOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Passed)
    }
}

#[derive(Clone, Default)]
pub struct VerificationEngine;

impl VerificationEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn default_permission_context() -> PermissionContext {
        PermissionContext {
            user_id: "harness-verify".into(),
            session_id: "harness-verify".into(),
            granted_capabilities: HashSet::from([
                "window.focus".into(),
                "window.inspect".into(),
                "window.list".into(),
                "keyboard.hotkey".into(),
                "clipboard.read".into(),
                "clipboard.write".into(),
            ]),
            is_administrator: false,
        }
    }

    fn request(
        capability: &str,
        target: impl Into<String>,
        constraints: HashMap<String, String>,
        ctx: &PermissionContext,
    ) -> CapabilityRequest {
        CapabilityRequest {
            request_id: format!("verify-{}", uuid::Uuid::now_v7()),
            task_id: "verify".into(),
            agent_id: "harness".into(),
            capability: capability.into(),
            target: target.into(),
            arguments: vec![],
            constraints,
            permission_context: ctx.clone(),
            timeout_seconds: 20,
        }
    }

    /// Fail-closed ownership check on title.
    pub fn verify_window_ownership(title: &str) -> VerificationOutcome {
        if gui_test::is_protected_title(title) {
            return VerificationOutcome::Failed(format!(
                "TEST_TARGET_UNSAFE: protected title '{title}'"
            ));
        }
        if gui_test::is_test_owned_title(title) {
            VerificationOutcome::Passed
        } else {
            VerificationOutcome::Failed(format!(
                "TEST_TARGET_UNSAFE: title '{title}' is not test-owned"
            ))
        }
    }

    pub async fn verify_focus(
        &self,
        gw: &CapabilityGateway,
        window_id: &str,
        ctx: &PermissionContext,
    ) -> VerificationOutcome {
        let focused = gw
            .execute_capability(Self::request(
                "window.focus",
                window_id,
                HashMap::new(),
                ctx,
            ))
            .await;
        if !focused.success {
            return VerificationOutcome::Failed(format!(
                "TEST_TARGET_UNSAFE: focus failed: {:?}",
                focused.error
            ));
        }
        let parsed: Value = serde_json::from_str(&focused.output).unwrap_or_default();
        if parsed.get("focused").and_then(Value::as_bool) != Some(true) {
            return VerificationOutcome::Failed(
                "TEST_TARGET_UNSAFE: focus could not be verified for the owned window".into(),
            );
        }
        let inspected = gw
            .execute_capability(Self::request(
                "window.inspect",
                window_id,
                HashMap::new(),
                ctx,
            ))
            .await;
        let inspect: Value = serde_json::from_str(&inspected.output).unwrap_or_default();
        let title = inspect
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if gui_test::is_protected_title(title) || !gui_test::is_test_owned_title(title) {
            return VerificationOutcome::Failed(format!(
                "TEST_TARGET_UNSAFE: focused window title '{title}' is not the test document"
            ));
        }
        VerificationOutcome::Passed
    }

    pub async fn verify_text_content(
        &self,
        gw: &CapabilityGateway,
        window_id: &str,
        expected: &str,
        document_path: Option<&PathBuf>,
        ctx: &PermissionContext,
    ) -> VerificationOutcome {
        if let outcome @ VerificationOutcome::Failed(_) =
            self.verify_focus(gw, window_id, ctx).await
        {
            return outcome;
        }
        let inspected = gw
            .execute_capability(Self::request(
                "window.inspect",
                window_id,
                HashMap::new(),
                ctx,
            ))
            .await;
        let inspect: Value = serde_json::from_str(&inspected.output).unwrap_or_default();
        let document_text = inspect
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if document_text.contains(expected) {
            return VerificationOutcome::Passed;
        }
        if let Some(path) = document_path {
            if let Ok(contents) = std::fs::read_to_string(path) {
                if contents.contains(expected) {
                    return VerificationOutcome::Passed;
                }
            }
        }
        let previous = gw
            .execute_capability(Self::request(
                "clipboard.read",
                String::new(),
                HashMap::new(),
                ctx,
            ))
            .await;
        let previous_text = clipboard_payload(&previous.output);
        let window = HashMap::from([("window_id".into(), window_id.to_string())]);
        for hotkey in ["ctrl+a", "ctrl+c"] {
            let sent = gw
                .execute_capability(Self::request("keyboard.hotkey", hotkey, window.clone(), ctx))
                .await;
            if !sent.success {
                return VerificationOutcome::Failed(format!("{hotkey} failed: {:?}", sent.error));
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        let clip = gw
            .execute_capability(Self::request(
                "clipboard.read",
                String::new(),
                HashMap::new(),
                ctx,
            ))
            .await;
        let clip_text = clipboard_payload(&clip.output);
        let _ = gw
            .execute_capability(Self::request(
                "clipboard.write",
                previous_text,
                HashMap::new(),
                ctx,
            ))
            .await;
        if clip.success && clip_text.contains(expected) {
            return VerificationOutcome::Passed;
        }
        VerificationOutcome::Failed(format!(
            "TEXT_VERIFICATION failed: inspect_text={document_text:?} clipboard={clip_text:?}"
        ))
    }

    pub async fn verify(
        &self,
        gw: &CapabilityGateway,
        spec: &VerificationSpec,
        ctx: Option<&PermissionContext>,
    ) -> VerificationOutcome {
        let default_ctx = Self::default_permission_context();
        let ctx = ctx.unwrap_or(&default_ctx);
        match spec {
            VerificationSpec::WindowTitleOwnership { title } => {
                Self::verify_window_ownership(title)
            }
            VerificationSpec::Focus { window_id } => self.verify_focus(gw, window_id, ctx).await,
            VerificationSpec::TextContent {
                window_id,
                expected,
                document_path,
            } => {
                self.verify_text_content(gw, window_id, expected, document_path.as_ref(), ctx)
                    .await
            }
            VerificationSpec::FilesystemReadback { path, expected } => {
                match std::fs::read_to_string(path) {
                    Ok(contents) if contents.contains(expected) => VerificationOutcome::Passed,
                    Ok(contents) => VerificationOutcome::Failed(format!(
                        "filesystem readback mismatch: got {contents:?}"
                    )),
                    Err(e) => VerificationOutcome::Failed(format!("filesystem readback: {e}")),
                }
            }
        }
    }
}

fn clipboard_payload(output: &str) -> String {
    serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|v| {
            v.get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| output.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_fail_closed_on_protected() {
        let outcome = VerificationEngine::verify_window_ownership("secrets.env - Notepad");
        assert!(!outcome.is_ok());
    }

    #[test]
    fn ownership_passes_golden_title() {
        let outcome =
            VerificationEngine::verify_window_ownership("CognyxOS-Golden-Test.txt - Notepad");
        assert!(outcome.is_ok());
    }
}
