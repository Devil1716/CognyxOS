use crate::error::EnvironmentError;
use crate::types::{
    EnvironmentCapability, EnvironmentHealth, EnvironmentOperationLog, EnvironmentType,
    IsolationBackend, TransferRequest, TransferResult,
};
use crate::state::EnvironmentState;
use async_trait::async_trait;
use cognyx_gateway::{CapabilityGateway, CapabilityRequest, CapabilityResult};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// OS-independent execution environment controlled by CognyxOS.
#[async_trait]
pub trait Environment: Send + Sync {
    fn id(&self) -> &str;
    fn environment_type(&self) -> EnvironmentType;
    fn state(&self) -> EnvironmentState;
    fn isolation_backend(&self) -> IsolationBackend;
    fn capabilities(&self) -> &[EnvironmentCapability];
    fn filesystem_root(&self) -> Option<&Path>;

    async fn start(&mut self) -> Result<(), EnvironmentError>;
    async fn stop(&mut self) -> Result<(), EnvironmentError>;
    async fn reset(&mut self) -> Result<(), EnvironmentError>;

    /// Execute a capability through the gateway — only when RUNNING.
    async fn execute(&self, request: CapabilityRequest) -> Result<CapabilityResult, EnvironmentError>;

    /// Observe environment health and state.
    fn observe(&self) -> EnvironmentHealth;

    /// Controlled host ↔ environment file transfer.
    async fn transfer(&self, request: TransferRequest) -> Result<TransferResult, EnvironmentError>;

    fn operation_log(&self) -> &[EnvironmentOperationLog];

    fn supports_capability(&self, capability: &str) -> bool {
        self.capabilities().iter().any(|c| c.name == capability)
    }

    fn ensure_running(&self) -> Result<(), EnvironmentError> {
        if self.state().allows_execute() {
            Ok(())
        } else {
            Err(EnvironmentError::NotRunning {
                environment_id: self.id().to_string(),
                state: format!("{:?}", self.state()),
            })
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn log_operation(
    logs: &mut Vec<EnvironmentOperationLog>,
    environment_id: &str,
    operation: &str,
    capability: Option<&str>,
    status: &str,
    error: Option<String>,
) {
    let entry = EnvironmentOperationLog {
        environment_id: environment_id.to_string(),
        operation: operation.to_string(),
        capability: capability.map(ToString::to_string),
        timestamp_ms: now_ms(),
        status: status.to_string(),
        error,
    };
    tracing::info!(
        environment_id = %entry.environment_id,
        operation = %entry.operation,
        capability = ?entry.capability,
        status = %entry.status,
        error = ?entry.error,
        "environment operation"
    );
    logs.push(entry);
}

/// Validate a relative path stays within an allowed root (fail-closed).
pub fn validate_relative_path(relative: &str) -> Result<PathBuf, EnvironmentError> {
    let path = Path::new(relative);
    if relative.is_empty() {
        return Err(EnvironmentError::PathNotAllowed("empty path".into()));
    }
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::RootDir
            )
        })
    {
        return Err(EnvironmentError::PathNotAllowed(format!(
            "path must be relative without traversal: {relative}"
        )));
    }
    Ok(path.to_path_buf())
}

/// Attach gateway reference for environments that delegate execution.
pub type SharedGateway = std::sync::Arc<CapabilityGateway>;

/// JSON observe payload helper.
pub fn observe_payload(health: &EnvironmentHealth) -> Value {
    serde_json::json!({
        "environment_id": health.environment_id,
        "state": format!("{:?}", health.state),
        "healthy": health.healthy,
        "isolation_backend": format!("{:?}", health.isolation_backend),
        "vm_isolated": health.isolation_backend.is_vm_isolated(),
        "filesystem_root": health.filesystem_root,
        "message": health.message,
    })
}
