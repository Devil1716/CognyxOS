use crate::environment::{log_operation, SharedGateway};
use crate::error::EnvironmentError;
use crate::isolation::{HostControlledDriver, IsolationDriver, WindowsVmDriver};
use crate::state::EnvironmentState;
use crate::types::{
    EnvironmentCapability, EnvironmentHealth, EnvironmentOperationLog, EnvironmentType,
    IsolationBackend, TransferRequest, TransferResult, WindowsVmConfig,
};
use crate::Environment;
use async_trait::async_trait;
use cognyx_capability::gui_test;
use cognyx_gateway::{CapabilityGateway, CapabilityRequest, CapabilityResult};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Windows execution environment — host harness (Phase 16) or Windows VM (Phase 17).
pub struct WindowsEnvironment {
    id: String,
    state: EnvironmentState,
    filesystem_root: PathBuf,
    test_document: Option<PathBuf>,
    gateway: Option<SharedGateway>,
    isolation: IsolationBackend,
    capabilities: Vec<EnvironmentCapability>,
    logs: Vec<EnvironmentOperationLog>,
    owner_session: Option<String>,
    driver: Box<dyn IsolationDriver>,
}

impl WindowsEnvironment {
    pub fn new(id: impl Into<String>) -> Self {
        Self::with_root(id, gui_test::test_workspace())
    }

    pub fn with_root(id: impl Into<String>, root: PathBuf) -> Self {
        let id = id.into();
        let driver = HostControlledDriver::new(root.clone());
        Self {
            id: id.clone(),
            state: EnvironmentState::Created,
            filesystem_root: root,
            test_document: None,
            gateway: None,
            isolation: IsolationBackend::HostControlledTestHarness,
            capabilities: Self::default_capabilities(),
            logs: Vec::new(),
            owner_session: None,
            driver: Box::new(driver),
        }
    }

    /// Create a Windows VM-backed environment (Phase 17).
    pub fn with_vm(id: impl Into<String>, config: WindowsVmConfig) -> Result<Self, EnvironmentError> {
        config
            .validate()
            .map_err(EnvironmentError::StartFailed)?;
        let id = id.into();
        let root = config.workspace.clone();
        let driver = if config.force_mock {
            WindowsVmDriver::with_mock(config)
        } else {
            WindowsVmDriver::with_auto_backend(config)
        };
        if !driver.is_available() && !driver.simulate_guest_ready {
            return Err(EnvironmentError::StartFailed(
                "Windows VM backend unavailable: Hyper-V not found. \
                 Use HostControlledTestHarness or force_mock for tests."
                    .into(),
            ));
        }
        Ok(Self {
            id: id.clone(),
            state: EnvironmentState::Created,
            filesystem_root: root,
            test_document: None,
            gateway: None,
            isolation: IsolationBackend::WindowsVm,
            capabilities: Self::default_capabilities(),
            logs: Vec::new(),
            owner_session: None,
            driver: Box::new(driver),
        })
    }

    pub fn with_gateway(mut self, gateway: SharedGateway) -> Self {
        self.gateway = Some(gateway);
        self
    }

    pub fn with_test_document(mut self, document: PathBuf) -> Self {
        self.test_document = Some(document);
        self
    }

    pub fn with_owner_session(mut self, session_id: impl Into<String>) -> Self {
        self.owner_session = Some(session_id.into());
        self
    }

    pub fn owner_session(&self) -> Option<&str> {
        self.owner_session.as_deref()
    }

    pub fn set_owner_session(&mut self, session_id: impl Into<String>) {
        self.owner_session = Some(session_id.into());
    }

    fn default_capabilities() -> Vec<EnvironmentCapability> {
        [
            "launch_application",
            "execute_command",
            "read_file",
            "write_file",
            "list_files",
            "take_screenshot",
            "keyboard_input",
            "mouse_input",
            "window_discovery",
            "window_focus",
            "clipboard",
            "application.search",
            "application.open",
            "keyboard.type",
            "keyboard.hotkey",
            "window.list",
            "window.focus",
            "window.inspect",
            "window.close",
            "filesystem.read",
            "filesystem.write",
            "clipboard.read",
            "clipboard.write",
        ]
        .into_iter()
        .map(|name| EnvironmentCapability::new(name, EnvironmentType::Windows))
        .collect()
    }

    fn gateway(&self) -> Result<&CapabilityGateway, EnvironmentError> {
        self.gateway.as_deref().ok_or_else(|| {
            EnvironmentError::StartFailed("gateway not attached to environment".into())
        })
    }

    fn map_capability(capability: &str) -> &str {
        match capability {
            "launch_application" => "application.open",
            "read_file" => "filesystem.read",
            "write_file" => "filesystem.write",
            "list_files" => "filesystem.list",
            "take_screenshot" => "screen.capture",
            "keyboard_input" => "keyboard.type",
            "mouse_input" => "mouse.click",
            "window_discovery" => "window.list",
            "window_focus" => "window.focus",
            other => other,
        }
    }
}

#[async_trait]
impl Environment for WindowsEnvironment {
    fn id(&self) -> &str {
        &self.id
    }

    fn environment_type(&self) -> EnvironmentType {
        EnvironmentType::Windows
    }

    fn state(&self) -> EnvironmentState {
        self.state.clone()
    }

    fn isolation_backend(&self) -> IsolationBackend {
        self.isolation.clone()
    }

    fn capabilities(&self) -> &[EnvironmentCapability] {
        &self.capabilities
    }

    fn filesystem_root(&self) -> Option<&Path> {
        Some(&self.filesystem_root)
    }

    async fn start(&mut self) -> Result<(), EnvironmentError> {
        if !self.state.allows_start() {
            return Err(EnvironmentError::InvalidTransition {
                from: format!("{:?}", self.state),
                operation: "start".into(),
            });
        }
        self.state = EnvironmentState::Starting;
        log_operation(&mut self.logs, &self.id, "start", None, "starting", None);

        if let Err(e) = self.driver.create().await {
            self.state = EnvironmentState::Error;
            log_operation(
                &mut self.logs,
                &self.id,
                "start",
                None,
                "failed",
                Some(e.to_string()),
            );
            return Err(e);
        }
        if let Err(e) = self.driver.start().await {
            self.state = EnvironmentState::Error;
            log_operation(
                &mut self.logs,
                &self.id,
                "start",
                None,
                "failed",
                Some(e.to_string()),
            );
            return Err(e);
        }

        if let Some(doc) = &self.test_document {
            if let Some(parent) = doc.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if !doc.exists() {
                if let Err(e) = std::fs::write(doc, b"") {
                    self.state = EnvironmentState::Error;
                    return Err(EnvironmentError::StartFailed(e.to_string()));
                }
            }
        }

        self.state = EnvironmentState::Running;
        log_operation(&mut self.logs, &self.id, "start", None, "success", None);
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), EnvironmentError> {
        if !self.state.allows_stop() {
            return Err(EnvironmentError::InvalidTransition {
                from: format!("{:?}", self.state),
                operation: "stop".into(),
            });
        }
        self.state = EnvironmentState::Stopping;
        log_operation(&mut self.logs, &self.id, "stop", None, "stopping", None);
        if let Err(e) = self.driver.stop().await {
            self.state = EnvironmentState::Error;
            return Err(e);
        }
        self.state = EnvironmentState::Stopped;
        log_operation(&mut self.logs, &self.id, "stop", None, "success", None);
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), EnvironmentError> {
        if !self.state.allows_reset() {
            return Err(EnvironmentError::InvalidTransition {
                from: format!("{:?}", self.state),
                operation: "reset".into(),
            });
        }
        self.state = EnvironmentState::Resetting;
        log_operation(&mut self.logs, &self.id, "reset", None, "resetting", None);
        if let Err(e) = self.driver.reset().await {
            self.state = EnvironmentState::Error;
            return Err(e);
        }
        self.state = EnvironmentState::Created;
        log_operation(&mut self.logs, &self.id, "reset", None, "success", None);
        Ok(())
    }

    async fn execute(
        &self,
        mut request: CapabilityRequest,
    ) -> Result<CapabilityResult, EnvironmentError> {
        self.ensure_running()?;

        let mapped = Self::map_capability(&request.capability).to_string();
        if !self.supports_capability(&request.capability) && !self.supports_capability(&mapped) {
            return Err(EnvironmentError::CapabilityNotSupported {
                environment_id: self.id.clone(),
                capability: request.capability.clone(),
            });
        }

        request.capability = mapped.clone();
        request
            .constraints
            .entry("environment_id".into())
            .or_insert_with(|| self.id.clone());
        request.constraints.insert(
            "isolation_backend".into(),
            format!("{:?}", self.isolation),
        );

        if let Some(session) = &self.owner_session {
            request
                .constraints
                .entry("environment_owner".into())
                .or_insert_with(|| session.clone());
        }

        let gw = self.gateway()?;
        let result = gw.execute_capability(request).await;
        let status = if result.success { "success" } else { "failed" };
        tracing::info!(
            environment_id = %self.id,
            backend = ?self.isolation,
            capability = %mapped,
            status = status,
            "environment execute"
        );
        Ok(result)
    }

    fn observe(&self) -> EnvironmentHealth {
        let healthy = matches!(self.state, EnvironmentState::Running);
        EnvironmentHealth {
            environment_id: self.id.clone(),
            state: self.state.clone(),
            healthy,
            isolation_backend: self.isolation.clone(),
            filesystem_root: Some(self.filesystem_root.display().to_string()),
            message: format!(
                "Windows environment ({}) vm_isolated={}",
                self.isolation.description(),
                self.isolation.is_vm_isolated()
            ),
        }
    }

    async fn transfer(&self, request: TransferRequest) -> Result<TransferResult, EnvironmentError> {
        self.ensure_running()?;
        // HostControlledDriver / WindowsVmDriver both scope to workspace root.
        // Re-resolve via shared transfer helper against filesystem_root for consistency
        // when driver was swapped; prefer driver.transfer when available.
        crate::transfer::transfer_within_root(&self.filesystem_root, request)
    }

    fn operation_log(&self) -> &[EnvironmentOperationLog] {
        &self.logs
    }
}

impl WindowsEnvironment {
    pub async fn destroy_backend(&mut self) -> Result<(), EnvironmentError> {
        let _ = self.driver.destroy().await;
        if matches!(
            self.state,
            EnvironmentState::Running | EnvironmentState::Starting | EnvironmentState::Error
        ) {
            let _ = self.stop().await;
        }
        Ok(())
    }

    pub async fn wait_ready(&mut self, timeout: Duration) -> Result<(), EnvironmentError> {
        self.driver.wait_ready(timeout).await
    }
}

/// Future Linux environment placeholder.
pub struct LinuxEnvironment {
    id: String,
    state: EnvironmentState,
}

impl LinuxEnvironment {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            state: EnvironmentState::Created,
        }
    }
}

#[async_trait]
impl Environment for LinuxEnvironment {
    fn id(&self) -> &str {
        &self.id
    }
    fn environment_type(&self) -> EnvironmentType {
        EnvironmentType::Linux
    }
    fn state(&self) -> EnvironmentState {
        self.state.clone()
    }
    fn isolation_backend(&self) -> IsolationBackend {
        IsolationBackend::Unimplemented
    }
    fn capabilities(&self) -> &[EnvironmentCapability] {
        &[]
    }
    fn filesystem_root(&self) -> Option<&Path> {
        None
    }
    async fn start(&mut self) -> Result<(), EnvironmentError> {
        Err(EnvironmentError::StartFailed(
            "Linux environment not implemented in Phase 17".into(),
        ))
    }
    async fn stop(&mut self) -> Result<(), EnvironmentError> {
        Err(EnvironmentError::StopFailed(
            "Linux environment not implemented in Phase 17".into(),
        ))
    }
    async fn reset(&mut self) -> Result<(), EnvironmentError> {
        Err(EnvironmentError::ResetFailed(
            "Linux environment not implemented in Phase 17".into(),
        ))
    }
    async fn execute(&self, _: CapabilityRequest) -> Result<CapabilityResult, EnvironmentError> {
        Err(EnvironmentError::NotRunning {
            environment_id: self.id.clone(),
            state: "unimplemented".into(),
        })
    }
    fn observe(&self) -> EnvironmentHealth {
        EnvironmentHealth {
            environment_id: self.id.clone(),
            state: self.state.clone(),
            healthy: false,
            isolation_backend: IsolationBackend::Unimplemented,
            filesystem_root: None,
            message: "Linux environment placeholder".into(),
        }
    }
    async fn transfer(&self, _: TransferRequest) -> Result<TransferResult, EnvironmentError> {
        Err(EnvironmentError::FileTransferDenied(
            "Linux environment not implemented".into(),
        ))
    }
    fn operation_log(&self) -> &[EnvironmentOperationLog] {
        &[]
    }
}

/// Future Android environment placeholder.
pub struct AndroidEnvironment {
    id: String,
    state: EnvironmentState,
}

impl AndroidEnvironment {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            state: EnvironmentState::Created,
        }
    }
}

#[async_trait]
impl Environment for AndroidEnvironment {
    fn id(&self) -> &str {
        &self.id
    }
    fn environment_type(&self) -> EnvironmentType {
        EnvironmentType::Android
    }
    fn state(&self) -> EnvironmentState {
        self.state.clone()
    }
    fn isolation_backend(&self) -> IsolationBackend {
        IsolationBackend::Unimplemented
    }
    fn capabilities(&self) -> &[EnvironmentCapability] {
        &[]
    }
    fn filesystem_root(&self) -> Option<&Path> {
        None
    }
    async fn start(&mut self) -> Result<(), EnvironmentError> {
        Err(EnvironmentError::StartFailed(
            "Android environment not implemented in Phase 17".into(),
        ))
    }
    async fn stop(&mut self) -> Result<(), EnvironmentError> {
        Err(EnvironmentError::StopFailed(
            "Android environment not implemented in Phase 17".into(),
        ))
    }
    async fn reset(&mut self) -> Result<(), EnvironmentError> {
        Err(EnvironmentError::ResetFailed(
            "Android environment not implemented in Phase 17".into(),
        ))
    }
    async fn execute(&self, _: CapabilityRequest) -> Result<CapabilityResult, EnvironmentError> {
        Err(EnvironmentError::NotRunning {
            environment_id: self.id.clone(),
            state: "unimplemented".into(),
        })
    }
    fn observe(&self) -> EnvironmentHealth {
        EnvironmentHealth {
            environment_id: self.id.clone(),
            state: self.state.clone(),
            healthy: false,
            isolation_backend: IsolationBackend::Unimplemented,
            filesystem_root: None,
            message: "Android environment placeholder — not in Phase 17 scope".into(),
        }
    }
    async fn transfer(&self, _: TransferRequest) -> Result<TransferResult, EnvironmentError> {
        Err(EnvironmentError::FileTransferDenied(
            "Android environment not implemented".into(),
        ))
    }
    fn operation_log(&self) -> &[EnvironmentOperationLog] {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognyx_agent_core::PermissionContext;
    use std::collections::{HashMap, HashSet};

    #[tokio::test]
    async fn lifecycle_transitions() {
        let mut env = WindowsEnvironment::new("win-test");
        assert_eq!(env.state(), EnvironmentState::Created);
        env.start().await.unwrap();
        assert_eq!(env.state(), EnvironmentState::Running);
        assert!(env.ensure_running().is_ok());
        env.stop().await.unwrap();
        assert_eq!(env.state(), EnvironmentState::Stopped);
        assert!(env.ensure_running().is_err());
    }

    #[tokio::test]
    async fn execute_fails_when_not_running() {
        let env = WindowsEnvironment::new("win-stopped");
        let req = CapabilityRequest {
            request_id: "r".into(),
            task_id: "t".into(),
            agent_id: "a".into(),
            capability: "filesystem.read".into(),
            target: "test.txt".into(),
            arguments: vec![],
            constraints: HashMap::new(),
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: "s".into(),
                granted_capabilities: HashSet::new(),
                is_administrator: false,
            },
            timeout_seconds: 5,
        };
        assert!(matches!(
            env.execute(req).await,
            Err(EnvironmentError::NotRunning { .. })
        ));
    }

    #[tokio::test]
    async fn transfer_rejects_traversal() {
        let mut env =
            WindowsEnvironment::with_root("win-fs", tempfile::tempdir().unwrap().keep());
        env.start().await.unwrap();
        let result = env
            .transfer(TransferRequest {
                direction: crate::types::TransferDirection::HostToEnvironment,
                source_path: "C:\\Windows\\System32\\notepad.exe".into(),
                destination_path: "../escape.txt".into(),
            })
            .await;
        assert!(matches!(result, Err(EnvironmentError::PathNotAllowed(_))));
    }

    #[tokio::test]
    async fn vm_mock_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = WindowsVmConfig::for_tests("phase17-unit", dir.path().to_path_buf());
        let mut env = WindowsEnvironment::with_vm("win-vm-unit", cfg).unwrap();
        assert_eq!(env.isolation_backend(), IsolationBackend::WindowsVm);
        env.start().await.unwrap();
        assert!(env.observe().isolation_backend.is_vm_isolated());
        env.stop().await.unwrap();
    }
}
