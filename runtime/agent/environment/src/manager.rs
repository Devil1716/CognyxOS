use crate::environment::{log_operation, SharedGateway};
use crate::error::EnvironmentError;
use crate::state::EnvironmentState;
use crate::types::{
    AvailableBackends, EnvironmentContext, EnvironmentOperationLog, EnvironmentType,
    WindowsVmConfig,
};
use crate::windows::WindowsEnvironment;
use crate::Environment;
use cognyx_gateway::CapabilityRequest;
use cognyx_planner::TargetEnvironment;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

enum ManagedEnvironment {
    Windows(WindowsEnvironment),
}

impl ManagedEnvironment {
    fn id(&self) -> &str {
        match self {
            Self::Windows(e) => e.id(),
        }
    }

    fn environment_type(&self) -> EnvironmentType {
        match self {
            Self::Windows(e) => e.environment_type(),
        }
    }

    fn state(&self) -> EnvironmentState {
        match self {
            Self::Windows(e) => e.state(),
        }
    }

    async fn start(&mut self) -> Result<(), EnvironmentError> {
        match self {
            Self::Windows(e) => e.start().await,
        }
    }

    async fn stop(&mut self) -> Result<(), EnvironmentError> {
        match self {
            Self::Windows(e) => e.stop().await,
        }
    }

    async fn reset(&mut self) -> Result<(), EnvironmentError> {
        match self {
            Self::Windows(e) => e.reset().await,
        }
    }

    async fn execute(&self, req: CapabilityRequest) -> Result<cognyx_gateway::CapabilityResult, EnvironmentError> {
        match self {
            Self::Windows(e) => e.execute(req).await,
        }
    }

    fn observe(&self) -> crate::types::EnvironmentHealth {
        match self {
            Self::Windows(e) => e.observe(),
        }
    }

    async fn transfer(&self, req: crate::types::TransferRequest) -> Result<crate::types::TransferResult, EnvironmentError> {
        match self {
            Self::Windows(e) => e.transfer(req).await,
        }
    }

    fn supports_capability(&self, cap: &str) -> bool {
        match self {
            Self::Windows(e) => e.supports_capability(cap),
        }
    }

    fn owner_session(&self) -> Option<&str> {
        match self {
            Self::Windows(e) => e.owner_session(),
        }
    }

    fn isolation_backend(&self) -> crate::types::IsolationBackend {
        match self {
            Self::Windows(e) => e.isolation_backend(),
        }
    }

    async fn destroy_backend(&mut self) -> Result<(), EnvironmentError> {
        match self {
            Self::Windows(e) => e.destroy_backend().await,
        }
    }
}

/// Registry for multiple controllable execution environments.
pub struct EnvironmentManager {
    environments: RwLock<HashMap<String, Arc<RwLock<ManagedEnvironment>>>>,
    logs: RwLock<Vec<EnvironmentOperationLog>>,
    default_windows_id: Option<String>,
}

impl Default for EnvironmentManager {
    fn default() -> Self {
        Self::new()
    }
}

impl EnvironmentManager {
    pub fn new() -> Self {
        Self {
            environments: RwLock::new(HashMap::new()),
            logs: RwLock::new(Vec::new()),
            default_windows_id: None,
        }
    }

    pub async fn create_windows(
        &mut self,
        id: impl Into<String>,
        gateway: SharedGateway,
    ) -> Result<String, EnvironmentError> {
        let id = id.into();
        let env = WindowsEnvironment::new(&id).with_gateway(gateway);
        self.register(ManagedEnvironment::Windows(env)).await?;
        Ok(id)
    }

    pub async fn create_windows_with_root(
        &mut self,
        id: impl Into<String>,
        root: std::path::PathBuf,
        gateway: SharedGateway,
    ) -> Result<String, EnvironmentError> {
        let id = id.into();
        let env = WindowsEnvironment::with_root(&id, root).with_gateway(gateway);
        self.register(ManagedEnvironment::Windows(env)).await?;
        Ok(id)
    }

    /// Create a Windows VM environment (Phase 17). Uses Mock when Hyper-V unavailable
    /// if `config.force_mock` is set; otherwise fails honestly when Hyper-V is missing.
    pub async fn create_windows_vm(
        &mut self,
        id: impl Into<String>,
        gateway: SharedGateway,
        mut config: WindowsVmConfig,
    ) -> Result<String, EnvironmentError> {
        let id = id.into();
        // Prefer mock when Hyper-V is unavailable so CI/dev can exercise the VM path.
        if !config.force_mock && !cognyx_virtualization::hyperv_backend_available() {
            if std::env::var("COGNYX_REQUIRE_HYPERV")
                .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
                .unwrap_or(false)
            {
                return Err(EnvironmentError::StartFailed(
                    "Windows VM backend unavailable: Hyper-V cmdlets not found. \
                     Install Hyper-V or unset COGNYX_REQUIRE_HYPERV and use force_mock."
                        .into(),
                ));
            }
            config.force_mock = true;
        }
        let env = WindowsEnvironment::with_vm(&id, config)?.with_gateway(gateway);
        self.register(ManagedEnvironment::Windows(env)).await?;
        Ok(id)
    }

    pub fn available_backends() -> AvailableBackends {
        AvailableBackends::probe()
    }

    /// Bind an environment to a session (ownership). Rejects rebinding across owners.
    pub async fn bind_session(
        &self,
        environment_id: &str,
        session_id: &str,
    ) -> Result<(), EnvironmentError> {
        self.set_owner_session(environment_id, session_id).await
    }

    async fn set_owner_session(
        &self,
        environment_id: &str,
        session_id: &str,
    ) -> Result<(), EnvironmentError> {
        let env = self.get(environment_id).await?;
        let mut guard = env.write().await;
        match &mut *guard {
            ManagedEnvironment::Windows(w) => {
                if let Some(owner) = w.owner_session() {
                    if owner != session_id {
                        return Err(EnvironmentError::CrossEnvironmentAccessDenied(format!(
                            "environment {environment_id} owned by session {owner}"
                        )));
                    }
                    return Ok(());
                }
                w.set_owner_session(session_id);
                Ok(())
            }
        }
    }

    /// Ensure a RUNNING Windows environment exists for a capability (reuse or create).
    pub async fn ensure_for_capability(
        &mut self,
        capability: &str,
        target_env: Option<TargetEnvironment>,
        gateway: SharedGateway,
        prefer_vm: bool,
        session_id: Option<&str>,
    ) -> Result<String, EnvironmentError> {
        if let Some(existing) = self.resolve_for_capability(capability, target_env.clone()).await {
            if let Some(sid) = session_id {
                let _ = self.bind_session(&existing, sid).await;
            }
            return Ok(existing);
        }
        let id = format!("env-{}", uuid::Uuid::now_v7());
        if prefer_vm {
            let mut cfg = WindowsVmConfig::development_defaults(&id);
            cfg.force_mock = !cognyx_virtualization::hyperv_backend_available();
            self.create_windows_vm(&id, gateway, cfg).await?;
        } else {
            self.create_windows(&id, gateway).await?;
        }
        self.start(&id).await?;
        if let Some(sid) = session_id {
            self.bind_session(&id, sid).await?;
        }
        Ok(id)
    }

    pub async fn context_of(
        &self,
        id: &str,
    ) -> Result<EnvironmentContext, EnvironmentError> {
        let env = self.get(id).await?;
        let guard = env.read().await;
        Ok(EnvironmentContext {
            environment_id: guard.id().to_string(),
            environment_type: guard.environment_type(),
            isolation_backend: guard.isolation_backend(),
            owner_session: guard.owner_session().map(str::to_string),
            lifecycle_state: guard.state(),
            capabilities: match &*guard {
                ManagedEnvironment::Windows(w) => {
                    w.capabilities().iter().map(|c| c.name.clone()).collect()
                }
            },
        })
    }

    /// Reject Session A using Environment owned by Session B.
    pub async fn authorize_session(
        &self,
        environment_id: &str,
        session_id: &str,
    ) -> Result<(), EnvironmentError> {
        let env = self.get(environment_id).await?;
        let guard = env.read().await;
        if let Some(owner) = guard.owner_session() {
            if owner != session_id {
                return Err(EnvironmentError::CrossEnvironmentAccessDenied(format!(
                    "session {session_id} cannot access environment owned by {owner}"
                )));
            }
        }
        Ok(())
    }

    async fn register(&mut self, env: ManagedEnvironment) -> Result<(), EnvironmentError> {
        let id = env.id().to_string();
        let mut map = self.environments.write().await;
        if map.contains_key(&id) {
            return Err(EnvironmentError::StartFailed(format!(
                "environment already exists: {id}"
            )));
        }
        map.insert(id.clone(), Arc::new(RwLock::new(env)));
        if self.default_windows_id.is_none() {
            self.default_windows_id = Some(id);
        }
        Ok(())
    }

    async fn get(&self, id: &str) -> Result<Arc<RwLock<ManagedEnvironment>>, EnvironmentError> {
        self.environments
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| EnvironmentError::NotFound(id.to_string()))
    }

    pub async fn state_of(&self, id: &str) -> Result<EnvironmentState, EnvironmentError> {
        let env = self.get(id).await?;
        let state = env.read().await.state();
        Ok(state)
    }

    pub async fn start(&self, id: &str) -> Result<(), EnvironmentError> {
        let env = self.get(id).await?;
        let mut guard = env.write().await;
        let result = guard.start().await;
        self.record(id, "start", None, &result).await;
        result
    }

    pub async fn stop(&self, id: &str) -> Result<(), EnvironmentError> {
        let env = self.get(id).await?;
        let mut guard = env.write().await;
        let result = guard.stop().await;
        self.record(id, "stop", None, &result).await;
        result
    }

    pub async fn reset(&self, id: &str) -> Result<(), EnvironmentError> {
        let env = self.get(id).await?;
        let mut guard = env.write().await;
        let result = guard.reset().await;
        self.record(id, "reset", None, &result).await;
        result
    }

    pub async fn destroy(&mut self, id: &str) -> Result<(), EnvironmentError> {
        if let Ok(env) = self.get(id).await {
            let mut guard = env.write().await;
            let _ = guard.destroy_backend().await;
        }
        let _ = self.stop(id).await;
        let removed = self.environments.write().await.remove(id);
        if removed.is_none() {
            return Err(EnvironmentError::NotFound(id.to_string()));
        }
        if self.default_windows_id.as_deref() == Some(id) {
            self.default_windows_id = None;
        }
        Ok(())
    }

    pub async fn execute(
        &self,
        environment_id: &str,
        request: CapabilityRequest,
    ) -> Result<cognyx_gateway::CapabilityResult, EnvironmentError> {
        // Cross-environment guard: request must target this environment
        if let Some(req_env) = request.constraints.get("environment_id") {
            if req_env != environment_id {
                return Err(EnvironmentError::CrossEnvironmentAccessDenied(format!(
                    "request targets {req_env} but caller owns {environment_id}"
                )));
            }
        }

        let env = self.get(environment_id).await?;
        let guard = env.read().await;
        if !guard.state().allows_execute() {
            return Err(EnvironmentError::NotRunning {
                environment_id: environment_id.to_string(),
                state: format!("{:?}", guard.state()),
            });
        }
        let cap = request.capability.clone();
        let result = guard.execute(request).await;
        self.record(environment_id, "execute", Some(&cap), &result).await;
        result
    }

    pub async fn observe(&self, id: &str) -> Result<crate::types::EnvironmentHealth, EnvironmentError> {
        let env = self.get(id).await?;
        let health = env.read().await.observe();
        Ok(health)
    }

    pub async fn transfer(
        &self,
        id: &str,
        request: crate::types::TransferRequest,
    ) -> Result<crate::types::TransferResult, EnvironmentError> {
        let env = self.get(id).await?;
        let guard = env.read().await;
        guard.transfer(request).await
    }

    pub async fn list_ids(&self) -> Vec<String> {
        self.environments.read().await.keys().cloned().collect()
    }

    /// Minimum environment-aware routing: pick a RUNNING environment for capability.
    pub async fn resolve_for_capability(
        &self,
        capability: &str,
        target_env: Option<TargetEnvironment>,
    ) -> Option<String> {
        let map = self.environments.read().await;
        for (id, env) in map.iter() {
            let guard = env.read().await;
            if !guard.state().allows_execute() {
                continue;
            }
            if !guard.supports_capability(capability) {
                continue;
            }
            if let Some(te) = &target_env {
                let expected = match te {
                    TargetEnvironment::WindowsVm => EnvironmentType::Windows,
                    TargetEnvironment::NativeLinux => EnvironmentType::Linux,
                    TargetEnvironment::MacOsVm => EnvironmentType::Windows, // no mac env yet
                    TargetEnvironment::Container => EnvironmentType::Android,
                };
                if guard.environment_type() != expected {
                    continue;
                }
            }
            return Some(id.clone());
        }
        None
    }

    pub async fn ensure_running(&self, id: &str) -> Result<(), EnvironmentError> {
        let state = self.state_of(id).await?;
        if state.allows_execute() {
            Ok(())
        } else {
            Err(EnvironmentError::NotRunning {
                environment_id: id.to_string(),
                state: format!("{state:?}"),
            })
        }
    }

    pub async fn operation_logs(&self) -> Vec<EnvironmentOperationLog> {
        self.logs.read().await.clone()
    }

    async fn record<T, E: std::fmt::Display>(
        &self,
        environment_id: &str,
        operation: &str,
        capability: Option<&str>,
        result: &Result<T, E>,
    ) {
        let (status, error) = match result {
            Ok(_) => ("success", None),
            Err(e) => ("failed", Some(e.to_string())),
        };
        let mut logs = self.logs.write().await;
        log_operation(
            &mut logs,
            environment_id,
            operation,
            capability,
            status,
            error,
        );
    }
}
