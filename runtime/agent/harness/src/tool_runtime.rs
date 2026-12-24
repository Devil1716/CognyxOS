//! ToolRuntime: tool → CapabilityRequest → mode check → hooks → Gateway.
//! Never executes OS operations itself.

use crate::events::EventBus;
use crate::failure::HarnessFailure;
use crate::hooks::{HookAction, HookRegistry};
use crate::modes::{ExecutionMode, ExecutionModeManager};
use crate::sandbox::SandboxManager;
use crate::trajectory::TrajectoryStore;
use cognyx_agent_core::PermissionContext;
use cognyx_environment::EnvironmentManager;
use cognyx_gateway::{CapabilityGateway, CapabilityRequest, CapabilityResult};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct ToolCall {
    pub tool_name: String,
    pub arguments: Value,
    pub task_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub step_id: Option<String>,
    pub permission_context: PermissionContext,
    pub timeout_seconds: u32,
    pub execution_id: Option<String>,
    pub skip_if_executed: bool,
    /// When set, execution is scoped to this environment (must be RUNNING).
    pub environment_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ToolRuntimeResult {
    pub success: bool,
    pub output: Value,
    pub error: Option<HarnessFailure>,
    pub gateway_result: Option<CapabilityResult>,
    pub execution_id: String,
}

pub struct ToolRuntime {
    gateway: Arc<CapabilityGateway>,
    environments: Option<Arc<EnvironmentManager>>,
    sandbox: Option<SandboxManager>,
    modes: ExecutionModeManager,
    hooks: HookRegistry,
    mode: ExecutionMode,
    trajectory: Option<Arc<TrajectoryStore>>,
    bus: Option<Arc<EventBus>>,
    completed_executions: dashmap::DashMap<String, ()>,
}

impl ToolRuntime {
    pub fn new(gateway: Arc<CapabilityGateway>) -> Self {
        Self {
            gateway,
            environments: None,
            sandbox: None,
            modes: ExecutionModeManager::new(),
            hooks: HookRegistry::new(),
            mode: ExecutionMode::Standard,
            trajectory: None,
            bus: None,
            completed_executions: dashmap::DashMap::new(),
        }
    }

    pub fn with_sandbox(mut self, sandbox: SandboxManager) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    pub fn with_environment_manager(mut self, manager: Arc<EnvironmentManager>) -> Self {
        self.environments = Some(manager);
        self
    }

    pub fn with_mode(mut self, mode: ExecutionMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_hooks(mut self, hooks: HookRegistry) -> Self {
        self.hooks = hooks;
        self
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

    pub fn set_mode(&mut self, mode: ExecutionMode) {
        self.mode = mode;
    }

    pub fn register_completed_execution(&self, execution_id: &str) {
        self.completed_executions.insert(execution_id.to_string(), ());
    }

    pub fn is_execution_completed(&self, execution_id: &str) -> bool {
        self.completed_executions.contains_key(execution_id)
    }

    /// Normalize foundation / alias capability IDs to gateway capability names.
    pub fn normalize_capability(name: &str) -> String {
        match name {
            "org.cognyx.filesystem.read" => "filesystem.read".into(),
            "org.cognyx.filesystem.write" => "filesystem.write".into(),
            other => other.to_string(),
        }
    }

    pub fn new_execution_id() -> String {
        format!("exec-{}", uuid::Uuid::now_v7())
    }

    pub async fn invoke(&self, call: ToolCall) -> ToolRuntimeResult {
        let capability = Self::normalize_capability(&call.tool_name);
        let execution_id = call
            .execution_id
            .clone()
            .unwrap_or_else(Self::new_execution_id);

        if call.skip_if_executed && self.is_execution_completed(&execution_id) {
            self.emit(
                &call,
                "execution.idempotency_check",
                serde_json::json!({
                    "execution_id": execution_id,
                    "skipped": true,
                    "reason": "already_completed",
                }),
            );
            return ToolRuntimeResult {
                success: true,
                output: serde_json::json!({"skipped": true, "execution_id": execution_id}),
                error: None,
                gateway_result: None,
                execution_id,
            };
        }

        self.emit(
            &call,
            "tool.called",
            serde_json::json!({"tool": capability, "execution_id": execution_id}),
        );
        self.emit(
            &call,
            "capability.requested",
            serde_json::json!({"capability": capability, "execution_id": execution_id}),
        );

        if let Some(reason) = self.modes.deny_reason(self.mode, &capability) {
            self.emit(
                &call,
                "capability.denied",
                serde_json::json!({"reason": reason, "layer": "execution_mode"}),
            );
            return ToolRuntimeResult {
                success: false,
                output: Value::Null,
                error: Some(HarnessFailure::PolicyDenied(reason)),
                gateway_result: None,
                execution_id,
            };
        }

        let pre = self.hooks.run_pre(&capability, &call.arguments);
        if pre.action == HookAction::Deny {
            let reason = pre.reason.unwrap_or_else(|| "hook denied".into());
            self.emit(
                &call,
                "capability.denied",
                serde_json::json!({"reason": reason, "layer": "hook"}),
            );
            return ToolRuntimeResult {
                success: false,
                output: Value::Null,
                error: Some(HarnessFailure::PolicyDenied(reason)),
                gateway_result: None,
                execution_id,
            };
        }
        let args = pre.modified_args.unwrap_or(call.arguments.clone());

        if let (Some(mgr), Some(env_id)) = (&self.environments, &call.environment_id) {
            if let Err(error) = mgr.ensure_running(env_id).await {
                self.emit(
                    &call,
                    "capability.denied",
                    serde_json::json!({"reason": error.to_string(), "layer": "environment"}),
                );
                return ToolRuntimeResult {
                    success: false,
                    output: Value::Null,
                    error: Some(HarnessFailure::PolicyDenied(error.to_string())),
                    gateway_result: None,
                    execution_id,
                };
            }
            if let Err(error) = mgr
                .authorize_session(env_id, &call.session_id)
                .await
            {
                self.emit(
                    &call,
                    "capability.denied",
                    serde_json::json!({"reason": error.to_string(), "layer": "environment_ownership"}),
                );
                return ToolRuntimeResult {
                    success: false,
                    output: Value::Null,
                    error: Some(HarnessFailure::PolicyDenied(error.to_string())),
                    gateway_result: None,
                    execution_id,
                };
            }
        }

        if let Some(sb) = &self.sandbox {
            if capability.starts_with("filesystem.") {
                if let Some(path) = call.arguments.get("path").and_then(Value::as_str) {
                    if let Err(reason) = sb.check_path(std::path::Path::new(path)) {
                        self.emit(
                            &call,
                            "capability.denied",
                            serde_json::json!({"reason": reason, "layer": "sandbox"}),
                        );
                        return ToolRuntimeResult {
                            success: false,
                            output: Value::Null,
                            error: Some(HarnessFailure::PolicyDenied(reason)),
                            gateway_result: None,
                            execution_id,
                        };
                    }
                }
            }
        }

        let (target, arguments, constraints) = Self::map_args(&capability, &args);
        let mut constraints = constraints;
        if let Some(env_id) = &call.environment_id {
            constraints.insert("environment_id".into(), env_id.clone());
        }
        let req = CapabilityRequest {
            request_id: format!("tool-{}", uuid::Uuid::now_v7()),
            task_id: call.task_id.clone(),
            agent_id: call.agent_id.clone(),
            capability: capability.clone(),
            target,
            arguments,
            constraints,
            permission_context: call.permission_context.clone(),
            timeout_seconds: call.timeout_seconds,
        };

        self.emit(
            &call,
            "execution.started",
            serde_json::json!({"capability": capability, "execution_id": execution_id}),
        );
        let result = self.gateway.execute_capability(req).await;

        if result.success {
            self.register_completed_execution(&execution_id);
            self.emit(
                &call,
                "capability.authorized",
                serde_json::json!({"capability": capability, "execution_id": execution_id}),
            );
            self.emit(
                &call,
                "execution.completed",
                serde_json::json!({"capability": capability, "execution_id": execution_id}),
            );
            let output: Value =
                serde_json::from_str(&result.output).unwrap_or(Value::String(result.output.clone()));
            let _ = self.hooks.run_post(&capability, &output, true);
            self.emit(
                &call,
                "tool.result",
                serde_json::json!({"success": true, "execution_id": execution_id}),
            );
            ToolRuntimeResult {
                success: true,
                output,
                error: None,
                gateway_result: Some(result),
                execution_id,
            }
        } else {
            let err_msg = result
                .error
                .clone()
                .unwrap_or_else(|| "capability failed".into());
            let failure = if err_msg.contains("USER_APPROVAL_REQUIRED") {
                HarnessFailure::ApprovalRequired {
                    action_id: String::new(),
                    capability: capability.clone(),
                    message: err_msg.clone(),
                }
            } else if err_msg.contains("Permission DENIED") {
                HarnessFailure::PolicyDenied(err_msg.clone())
            } else if err_msg.contains("CAPABILITY_UNAVAILABLE") {
                HarnessFailure::CapabilityNotFound(err_msg.clone())
            } else {
                HarnessFailure::ProviderFailure(err_msg.clone())
            };
            self.emit(
                &call,
                "execution.failed",
                serde_json::json!({"error": err_msg, "execution_id": execution_id}),
            );
            self.emit(
                &call,
                "capability.denied",
                serde_json::json!({"error": result.error, "execution_id": execution_id}),
            );
            ToolRuntimeResult {
                success: false,
                output: Value::Null,
                error: Some(failure),
                gateway_result: Some(result),
                execution_id,
            }
        }
    }

    fn map_args(capability: &str, args: &Value) -> (String, Vec<String>, HashMap<String, String>) {
        let mut constraints = HashMap::new();
        if let Some(obj) = args.as_object() {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    constraints.insert(k.clone(), s.to_string());
                } else {
                    constraints.insert(k.clone(), v.to_string());
                }
            }
        }
        let target = match capability {
            "filesystem.read" | "filesystem.write" | "filesystem.create" | "filesystem.delete" | "filesystem.list" => {
                args.get("path")
                    .and_then(Value::as_str)
                    .or_else(|| args.get("destination").and_then(Value::as_str))
                    .or_else(|| args.get("file_path").and_then(Value::as_str))
                    .or_else(|| args.get("filename").and_then(Value::as_str))
                    .or_else(|| args.get("file").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            }
            "application.search" => args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            "application.open" => args
                .get("application_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            "keyboard.type" => args
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            _ => args
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
        let mut arguments = Vec::new();
        if let Some(content) = args.get("content").and_then(Value::as_str) {
            arguments.push(content.to_string());
        }
        (target, arguments, constraints)
    }

    fn emit(&self, call: &ToolCall, event_type: &str, payload: Value) {
        if let Some(traj) = &self.trajectory {
            traj.emit(
                &call.session_id,
                call.turn_id.as_deref(),
                call.step_id.as_deref(),
                event_type,
                payload,
                self.bus.as_deref(),
            );
        }
    }

    pub fn gateway(&self) -> Arc<CapabilityGateway> {
        Arc::clone(&self.gateway)
    }
}
