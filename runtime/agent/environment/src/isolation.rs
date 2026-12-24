//! Isolation drivers beneath WindowsEnvironment (Phase 17).
//!
//! The Environment layer stays OS-independent; drivers own host vs VM details.

use crate::error::EnvironmentError;
use crate::types::{IsolationBackend, NetworkMode, TransferRequest, TransferResult};
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::info;

/// Pluggable isolation implementation for a Windows environment.
#[async_trait]
pub trait IsolationDriver: Send + Sync {
    fn backend_kind(&self) -> IsolationBackend;
    fn is_available(&self) -> bool;
    fn workspace_root(&self) -> &Path;

    async fn create(&mut self) -> Result<(), EnvironmentError>;
    async fn start(&mut self) -> Result<(), EnvironmentError>;
    /// Wait until the environment is ready to accept control commands.
    async fn wait_ready(&mut self, timeout: Duration) -> Result<(), EnvironmentError>;
    async fn stop(&mut self) -> Result<(), EnvironmentError>;
    async fn reset(&mut self) -> Result<(), EnvironmentError>;
    async fn destroy(&mut self) -> Result<(), EnvironmentError>;
    async fn health(&self) -> Result<DriverHealth, EnvironmentError>;
    async fn transfer(&self, request: TransferRequest) -> Result<TransferResult, EnvironmentError>;
}

#[derive(Clone, Debug)]
pub struct DriverHealth {
    pub ready: bool,
    pub vm_id: Option<String>,
    pub network_mode: NetworkMode,
    pub message: String,
}

/// Host-scoped test workspace (Phase 16 default). Not VM-isolated.
pub struct HostControlledDriver {
    root: PathBuf,
    created: bool,
}

impl HostControlledDriver {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            created: false,
        }
    }
}

#[async_trait]
impl IsolationDriver for HostControlledDriver {
    fn backend_kind(&self) -> IsolationBackend {
        IsolationBackend::HostControlledTestHarness
    }

    fn is_available(&self) -> bool {
        true
    }

    fn workspace_root(&self) -> &Path {
        &self.root
    }

    async fn create(&mut self) -> Result<(), EnvironmentError> {
        std::fs::create_dir_all(&self.root)
            .map_err(|e| EnvironmentError::StartFailed(e.to_string()))?;
        self.created = true;
        info!(root = %self.root.display(), "host-controlled workspace ready");
        Ok(())
    }

    async fn start(&mut self) -> Result<(), EnvironmentError> {
        if !self.created {
            self.create().await?;
        }
        Ok(())
    }

    async fn wait_ready(&mut self, _timeout: Duration) -> Result<(), EnvironmentError> {
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), EnvironmentError> {
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), EnvironmentError> {
        Ok(())
    }

    async fn destroy(&mut self) -> Result<(), EnvironmentError> {
        // Do not delete host workspace contents automatically — ephemeral files
        // are cleaned by GuiHarness / explicit transfer cleanup.
        self.created = false;
        Ok(())
    }

    async fn health(&self) -> Result<DriverHealth, EnvironmentError> {
        Ok(DriverHealth {
            ready: self.created || self.root.exists(),
            vm_id: None,
            network_mode: NetworkMode::Isolated,
            message: "HostControlledTestHarness — scoped workspace, not VM-isolated".into(),
        })
    }

    async fn transfer(&self, request: TransferRequest) -> Result<TransferResult, EnvironmentError> {
        crate::transfer::transfer_within_root(&self.root, request)
    }
}

/// Windows VM isolation via Hyper-V / Mock virtualization backend.
pub struct WindowsVmDriver {
    pub config: crate::types::WindowsVmConfig,
    pub vm_manager: cognyx_windows::WindowsVmManager,
    pub vm_id: Option<String>,
    pub baseline_snapshot: Option<String>,
    pub ready: bool,
    pub ephemeral: bool,
    /// When true, readiness succeeds after VM Running without guest agent
    /// (used with MockBackend for CI). Real Hyper-V waits for guest ping.
    pub simulate_guest_ready: bool,
}

impl WindowsVmDriver {
    pub fn new(
        config: crate::types::WindowsVmConfig,
        vm_manager: cognyx_windows::WindowsVmManager,
    ) -> Self {
        let simulate = matches!(
            std::env::var("COGNYX_VM_SIMULATE_READY")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "1" | "true" | "yes"
        ) || !cognyx_virtualization::hyperv_backend_available();
        Self {
            config,
            vm_manager,
            vm_id: None,
            baseline_snapshot: None,
            ready: false,
            ephemeral: true,
            simulate_guest_ready: simulate,
        }
    }

    /// Prefer Hyper-V when available; otherwise Mock for deterministic tests.
    pub fn with_auto_backend(config: crate::types::WindowsVmConfig) -> Self {
        use cognyx_virtualization::{hyperv_backend_available, HyperVBackend, MockBackend};
        use std::sync::Arc;
        let backend: Arc<dyn cognyx_virtualization::VirtualizationBackend> =
            if hyperv_backend_available() && !config.force_mock {
                Arc::new(HyperVBackend::new())
            } else {
                Arc::new(MockBackend::new())
            };
        let simulate = config.force_mock || !hyperv_backend_available();
        let mut driver = Self::new(config, cognyx_windows::WindowsVmManager::new(backend));
        driver.simulate_guest_ready = simulate;
        driver
    }

    pub fn with_mock(config: crate::types::WindowsVmConfig) -> Self {
        use cognyx_virtualization::MockBackend;
        use std::sync::Arc;
        let mut cfg = config;
        cfg.force_mock = true;
        let mut driver = Self::new(
            cfg,
            cognyx_windows::WindowsVmManager::new(Arc::new(MockBackend::new())),
        );
        driver.simulate_guest_ready = true;
        driver
    }
}

#[async_trait]
impl IsolationDriver for WindowsVmDriver {
    fn backend_kind(&self) -> IsolationBackend {
        IsolationBackend::WindowsVm
    }

    fn is_available(&self) -> bool {
        // Mock path is always "available" for tests; Hyper-V path requires host support
        // unless force_mock.
        self.config.force_mock
            || cognyx_virtualization::hyperv_backend_available()
            || self.simulate_guest_ready
    }

    fn workspace_root(&self) -> &Path {
        &self.config.workspace
    }

    async fn create(&mut self) -> Result<(), EnvironmentError> {
        std::fs::create_dir_all(&self.config.workspace)
            .map_err(|e| EnvironmentError::StartFailed(e.to_string()))?;
        let disk = self
            .config
            .disk
            .clone()
            .unwrap_or_else(|| self.config.workspace.join("disk.vhdx"));
        if let Some(parent) = disk.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let vm_id = self
            .vm_manager
            .create_windows_vm(
                &self.config.vm_name,
                self.config.cpu_count,
                self.config.memory_mb,
                disk,
            )
            .await
            .map_err(|e| EnvironmentError::StartFailed(format!("vm_create: {e}")))?;
        info!(
            environment_backend = "WindowsVm",
            operation = "vm_create",
            vm_id = %vm_id,
            status = "success",
            "environment vm operation"
        );
        self.vm_id = Some(vm_id);
        Ok(())
    }

    async fn start(&mut self) -> Result<(), EnvironmentError> {
        if self.vm_id.is_none() {
            self.create().await?;
        }
        let vm_id = self.vm_id.clone().unwrap();
        self.vm_manager
            .start_windows_vm(&vm_id)
            .await
            .map_err(|e| EnvironmentError::StartFailed(format!("vm_start: {e}")))?;
        info!(
            operation = "vm_start",
            vm_id = %vm_id,
            status = "success",
            "environment vm operation"
        );
        self.wait_ready(Duration::from_secs(self.config.readiness_timeout_secs))
            .await?;
        if self.config.snapshot_on_ready && self.baseline_snapshot.is_none() {
            match self
                .vm_manager
                .snapshot_windows_vm(&vm_id, "cognyx-baseline")
                .await
            {
                Ok(snap) => {
                    self.baseline_snapshot = Some(snap);
                    info!(operation = "vm_snapshot", status = "success", "baseline snapshot");
                }
                Err(e) => {
                    info!(
                        operation = "vm_snapshot",
                        status = "skipped",
                        error = %e,
                        "baseline snapshot unavailable — reset will recreate"
                    );
                }
            }
        }
        Ok(())
    }

    async fn wait_ready(&mut self, timeout: Duration) -> Result<(), EnvironmentError> {
        let vm_id = self
            .vm_id
            .clone()
            .ok_or_else(|| EnvironmentError::StartFailed("no vm_id".into()))?;
        let started = Instant::now();
        loop {
            let state = self
                .vm_manager
                .get_windows_status(&vm_id)
                .await
                .map_err(|e| EnvironmentError::Timeout(e))?;
            let running = matches!(
                state,
                cognyx_virtualization::VirtualMachineState::Running
            );
            if running {
                if self.simulate_guest_ready {
                    self.ready = true;
                    info!(operation = "vm_ready", vm_id = %vm_id, status = "success", "guest ready (simulated)");
                    return Ok(());
                }
                let guest = cognyx_windows::WindowsGuestCommunication::new(&vm_id, 5000);
                if guest.ping_guest().await.unwrap_or(false) {
                    self.ready = true;
                    info!(operation = "vm_ready", vm_id = %vm_id, status = "success", "guest ready");
                    return Ok(());
                }
            }
            if started.elapsed() > timeout {
                return Err(EnvironmentError::Timeout(format!(
                    "VM '{vm_id}' readiness timeout after {}s",
                    timeout.as_secs()
                )));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn stop(&mut self) -> Result<(), EnvironmentError> {
        self.ready = false;
        if let Some(vm_id) = &self.vm_id {
            self.vm_manager
                .stop_windows_vm(vm_id)
                .await
                .map_err(|e| EnvironmentError::StopFailed(format!("vm_stop: {e}")))?;
            info!(operation = "vm_stop", vm_id = %vm_id, status = "success", "environment vm operation");
        }
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), EnvironmentError> {
        if let (Some(vm_id), Some(snap)) = (&self.vm_id, &self.baseline_snapshot) {
            self.vm_manager
                .restore_windows_vm(vm_id, snap)
                .await
                .map_err(|e| EnvironmentError::ResetFailed(format!("vm_reset: {e}")))?;
            self.ready = false;
            self.start().await?;
            return Ok(());
        }
        // Fallback: stop + start without snapshot
        let _ = self.stop().await;
        self.ready = false;
        if let Some(vm_id) = self.vm_id.clone() {
            self.vm_manager
                .start_windows_vm(&vm_id)
                .await
                .map_err(|e| EnvironmentError::ResetFailed(e))?;
            self.wait_ready(Duration::from_secs(self.config.readiness_timeout_secs))
                .await?;
        }
        Ok(())
    }

    async fn destroy(&mut self) -> Result<(), EnvironmentError> {
        let _ = self.stop().await;
        if self.ephemeral {
            if let Some(vm_id) = self.vm_id.take() {
                match self.vm_manager.delete_windows_vm(&vm_id).await {
                    Ok(()) => {
                        info!(
                            operation = "vm_destroy",
                            vm_id = %vm_id,
                            status = "success",
                            "ephemeral VM deleted"
                        );
                    }
                    Err(e) => {
                        info!(
                            operation = "vm_destroy",
                            vm_id = %vm_id,
                            status = "failed",
                            error = %e,
                            "VM delete failed — handle released"
                        );
                    }
                }
            }
        }
        self.ready = false;
        self.baseline_snapshot = None;
        Ok(())
    }

    async fn health(&self) -> Result<DriverHealth, EnvironmentError> {
        let msg = if self.ready {
            "Windows VM ready".into()
        } else if self.vm_id.is_some() {
            "Windows VM present but not ready".into()
        } else {
            "Windows VM not created".into()
        };
        Ok(DriverHealth {
            ready: self.ready,
            vm_id: self.vm_id.clone(),
            network_mode: self.config.network_mode.clone(),
            message: msg,
        })
    }

    async fn transfer(&self, request: TransferRequest) -> Result<TransferResult, EnvironmentError> {
        // Controlled shared-folder transfer into the VM workspace on the host.
        // True guest virtio-fs is future work; paths stay scoped to workspace.
        crate::transfer::transfer_within_root(&self.config.workspace, request)
    }
}

pub type SharedIsolationDriver = Arc<tokio::sync::Mutex<Box<dyn IsolationDriver>>>;
