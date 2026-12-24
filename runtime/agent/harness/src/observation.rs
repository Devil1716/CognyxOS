//! ObservationEngine — structured read-only state via ToolRuntime → Gateway.

use crate::events::EventBus;
use crate::tool_runtime::{ToolCall, ToolRuntime};
use crate::trajectory::TrajectoryStore;
use crate::verification::{VerificationEngine, VerificationOutcome, VerificationSpec};
use cognyx_agent_core::{AgentEventKind, PermissionContext};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    FilesystemState,
    WindowState,
    ProcessState,
    VerificationResult,
    CommandResult,
}

impl ObservationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FilesystemState => "filesystem_state",
            Self::WindowState => "window_state",
            Self::ProcessState => "process_state",
            Self::VerificationResult => "verification_result",
            Self::CommandResult => "command_result",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObservationRequest {
    pub kind: ObservationKind,
    pub capability: Option<String>,
    pub arguments: Value,
    pub source_step: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Observation {
    pub observation_type: String,
    pub kind: ObservationKind,
    pub payload: Value,
    pub timestamp_ms: u64,
    pub source_step: Option<String>,
    pub capability: Option<String>,
}

pub struct ObservationEngine {
    tools: Arc<ToolRuntime>,
    verification: VerificationEngine,
    trajectory: Option<Arc<TrajectoryStore>>,
    bus: Option<Arc<EventBus>>,
}

impl ObservationEngine {
    pub fn new(tools: Arc<ToolRuntime>, verification: VerificationEngine) -> Self {
        Self {
            tools,
            verification,
            trajectory: None,
            bus: None,
        }
    }

    pub fn with_observability(
        mut self,
        trajectory: Arc<TrajectoryStore>,
        bus: Arc<EventBus>,
    ) -> Self {
        self.trajectory = Some(trajectory);
        self.bus = Some(bus);
        self
    }

    pub async fn observe(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        request: ObservationRequest,
        permission_context: &PermissionContext,
    ) -> Observation {
        let obs = match request.kind {
            ObservationKind::FilesystemState => {
                self.observe_filesystem(session_id, turn_id, step_id, &request, permission_context)
                    .await
            }
            ObservationKind::WindowState => {
                self.observe_window(session_id, turn_id, step_id, &request, permission_context)
                    .await
            }
            ObservationKind::ProcessState => {
                self.observe_process(session_id, turn_id, step_id, &request, permission_context)
                    .await
            }
            ObservationKind::VerificationResult => {
                self.observe_verification(session_id, turn_id, step_id, &request, permission_context)
                    .await
            }
            ObservationKind::CommandResult => {
                self.observe_command_result(session_id, turn_id, step_id, &request)
            }
        };
        self.emit_observation(session_id, turn_id, step_id, &obs);
        obs
    }

    async fn observe_filesystem(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        request: &ObservationRequest,
        ctx: &PermissionContext,
    ) -> Observation {
        let path = request
            .arguments
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("");
        let list_dir = request.arguments.get("list").and_then(Value::as_bool).unwrap_or(false);
        let capability = if list_dir {
            "filesystem.list".to_string()
        } else if request
            .arguments
            .get("metadata")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "filesystem.metadata".to_string()
        } else {
            request
                .capability
                .clone()
                .unwrap_or_else(|| "filesystem.read".into())
        };
        let args = if list_dir {
            json!({"path": path})
        } else {
            json!({"path": path})
        };
        let result = self
            .invoke_readonly(session_id, turn_id, step_id, &capability, args, ctx)
            .await;
        Observation {
            observation_type: ObservationKind::FilesystemState.as_str().into(),
            kind: ObservationKind::FilesystemState,
            payload: json!({
                "path": path,
                "success": result.success,
                "data": result.output,
                "error": result.error.map(|e| e.to_string()),
            }),
            timestamp_ms: now_ms(),
            source_step: request.source_step.clone(),
            capability: Some(capability),
        }
    }

    async fn observe_window(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        request: &ObservationRequest,
        ctx: &PermissionContext,
    ) -> Observation {
        let capability = request
            .capability
            .clone()
            .unwrap_or_else(|| "window.list".into());
        let result = self
            .invoke_readonly(
                session_id,
                turn_id,
                step_id,
                &capability,
                request.arguments.clone(),
                ctx,
            )
            .await;
        Observation {
            observation_type: ObservationKind::WindowState.as_str().into(),
            kind: ObservationKind::WindowState,
            payload: json!({
                "success": result.success,
                "windows": result.output,
            }),
            timestamp_ms: now_ms(),
            source_step: request.source_step.clone(),
            capability: Some(capability),
        }
    }

    async fn observe_process(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        request: &ObservationRequest,
        ctx: &PermissionContext,
    ) -> Observation {
        let capability = request
            .capability
            .clone()
            .unwrap_or_else(|| "process.list".into());
        let result = self
            .invoke_readonly(
                session_id,
                turn_id,
                step_id,
                &capability,
                request.arguments.clone(),
                ctx,
            )
            .await;
        Observation {
            observation_type: ObservationKind::ProcessState.as_str().into(),
            kind: ObservationKind::ProcessState,
            payload: json!({
                "success": result.success,
                "processes": result.output,
            }),
            timestamp_ms: now_ms(),
            source_step: request.source_step.clone(),
            capability: Some(capability),
        }
    }

    async fn observe_verification(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        request: &ObservationRequest,
        ctx: &PermissionContext,
    ) -> Observation {
        let window_id = request
            .arguments
            .get("window_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let expected = request
            .arguments
            .get("expected")
            .and_then(Value::as_str)
            .unwrap_or("");
        let spec = VerificationSpec::TextContent {
            window_id: window_id.to_string(),
            expected: expected.to_string(),
            document_path: request
                .arguments
                .get("document_path")
                .and_then(Value::as_str)
                .map(std::path::PathBuf::from),
        };
        let outcome = self
            .verification
            .verify(&self.tools.gateway(), &spec, Some(ctx))
            .await;
        let passed = matches!(outcome, VerificationOutcome::Passed);
        Observation {
            observation_type: ObservationKind::VerificationResult.as_str().into(),
            kind: ObservationKind::VerificationResult,
            payload: json!({
                "passed": passed,
                "outcome": format!("{:?}", outcome),
            }),
            timestamp_ms: now_ms(),
            source_step: request.source_step.clone(),
            capability: None,
        }
    }

    fn observe_command_result(
        &self,
        _session_id: &str,
        _turn_id: Option<&str>,
        _step_id: Option<&str>,
        request: &ObservationRequest,
    ) -> Observation {
        Observation {
            observation_type: ObservationKind::CommandResult.as_str().into(),
            kind: ObservationKind::CommandResult,
            payload: request.arguments.clone(),
            timestamp_ms: now_ms(),
            source_step: request.source_step.clone(),
            capability: request.capability.clone(),
        }
    }

    async fn invoke_readonly(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        capability: &str,
        arguments: Value,
        ctx: &PermissionContext,
    ) -> crate::tool_runtime::ToolRuntimeResult {
        self.tools
            .invoke(ToolCall {
                tool_name: capability.to_string(),
                arguments,
                task_id: format!("observe-{}", uuid::Uuid::now_v7()),
                agent_id: "observation-engine".into(),
                session_id: session_id.to_string(),
                turn_id: turn_id.map(str::to_string),
                step_id: step_id.map(str::to_string),
                permission_context: ctx.clone(),
                timeout_seconds: 15,
                execution_id: None,
                skip_if_executed: false,
                environment_id: None,
            })
            .await
    }

    fn emit_observation(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        obs: &Observation,
    ) {
        if let Some(traj) = &self.trajectory {
            traj.emit(
                session_id,
                turn_id,
                step_id,
                AgentEventKind::ObservationRecorded.as_str(),
                json!({
                    "kind": obs.kind.as_str(),
                    "observation": obs.payload,
                    "source_step": obs.source_step,
                }),
                self.bus.as_deref(),
            );
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventBus;
    use cognyx_execution::RuntimeRegistry;
    use cognyx_gateway::CapabilityGateway;
    use std::collections::HashSet;
    use std::path::Path;

    fn ctx(session: &str) -> PermissionContext {
        PermissionContext {
            user_id: "u".into(),
            session_id: session.into(),
            granted_capabilities: HashSet::from([
                "filesystem.read".into(),
                "filesystem.write".into(),
            ]),
            is_administrator: false,
        }
    }

    #[tokio::test]
    async fn observation_filesystem_readback() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, "Hello Phase15").unwrap();
        let registry = Arc::new(RuntimeRegistry::new());
        let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
            registry,
            dir.path(),
        ));
        let tools = Arc::new(ToolRuntime::new(gateway));
        let engine = ObservationEngine::new(tools, VerificationEngine::new());
        let obs = engine
            .observe(
                "sess-obs",
                None,
                None,
                ObservationRequest {
                    kind: ObservationKind::FilesystemState,
                    capability: Some("filesystem.read".into()),
                    arguments: json!({"path": "hello.txt"}),
                    source_step: Some("step-1".into()),
                },
                &ctx("sess-obs"),
            )
            .await;
        assert_eq!(obs.kind, ObservationKind::FilesystemState);
        assert!(obs.payload["success"].as_bool().unwrap_or(false));
        let content = obs.payload["data"]["content"]
            .as_str()
            .or_else(|| obs.payload["data"].as_str())
            .unwrap_or("");
        assert!(
            content.contains("Hello Phase15") || obs.payload["data"].to_string().contains("Hello"),
            "payload={}",
            obs.payload
        );
    }

    #[tokio::test]
    async fn command_result_no_gateway() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(RuntimeRegistry::new());
        let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
            registry,
            dir.path(),
        ));
        let tools = Arc::new(ToolRuntime::new(gateway));
        let engine = ObservationEngine::new(tools, VerificationEngine::new());
        let prior = json!({"tool": "filesystem.write", "output": {"status": "ok"}});
        let obs = engine
            .observe(
                "s",
                None,
                None,
                ObservationRequest {
                    kind: ObservationKind::CommandResult,
                    capability: None,
                    arguments: prior.clone(),
                    source_step: None,
                },
                &ctx("s"),
            )
            .await;
        assert_eq!(obs.kind, ObservationKind::CommandResult);
        assert_eq!(obs.payload, prior);
    }

    #[test]
    fn observation_emits_to_trajectory() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
        let bus = Arc::new(EventBus::new());
        let registry = Arc::new(RuntimeRegistry::new());
        let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
            registry,
            Path::new("."),
        ));
        let tools = Arc::new(ToolRuntime::new(gateway));
        let engine = ObservationEngine::new(tools, VerificationEngine::new())
            .with_observability(Arc::clone(&traj), bus);
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let _ = engine
                .observe(
                    "sess-traj",
                    Some("turn-1"),
                    None,
                    ObservationRequest {
                        kind: ObservationKind::CommandResult,
                        capability: None,
                        arguments: json!({"parsed": true}),
                        source_step: None,
                    },
                    &ctx("sess-traj"),
                )
                .await;
        });
        let events = traj.read_all("sess-traj").unwrap();
        assert!(events.iter().any(|e| e.event_type == "observation.recorded"));
    }
}
