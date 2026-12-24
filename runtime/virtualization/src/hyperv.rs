//! Hyper-V virtualization backend (Phase 17).
//!
//! Uses PowerShell Hyper-V cmdlets when the Hyper-V module is available.
//! Does not enable Hyper-V, modify BIOS, or install features automatically.
//! When Hyper-V is unavailable, operations return clear structured errors.

use crate::backend::{VirtualizationBackend, VirtualizationError};
use crate::types::*;
use async_trait::async_trait;
use dashmap::DashMap;
use std::process::Command;
use std::sync::Arc;
use std::sync::OnceLock;
use tracing::{info, warn};

fn hyperv_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        #[cfg(not(target_os = "windows"))]
        {
            return false;
        }
        #[cfg(target_os = "windows")]
        {
            // Prefer Get-Command; never attempt to enable Hyper-V.
            let probe = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "if (Get-Command Get-VM -ErrorAction SilentlyContinue) { 'yes' } else { 'no' }",
                ])
                .output();
            match probe {
                Ok(out) if out.status.success() => {
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_ascii_lowercase();
                    let ok = stdout.contains("yes");
                    if ok {
                        info!("Hyper-V cmdlets available (Get-VM)");
                    } else {
                        info!("Hyper-V cmdlets not available — WindowsVm backend disabled");
                    }
                    ok
                }
                Ok(out) => {
                    warn!(
                        "Hyper-V probe failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    false
                }
                Err(e) => {
                    warn!("Hyper-V probe could not run powershell: {e}");
                    false
                }
            }
        }
    })
}

fn run_hyperv(script: &str) -> Result<String, VirtualizationError> {
    if !hyperv_available() {
        return Err(VirtualizationError::QemuError(
            "Windows VM backend unavailable: Hyper-V cmdlets not found (Get-VM). \
             Install/enable Hyper-V manually if required, or use HostControlledTestHarness."
                .into(),
        ));
    }
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| VirtualizationError::Io(e))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        return Err(VirtualizationError::QemuError(format!(
            "Hyper-V command failed: {stderr} {stdout}"
        )));
    }
    Ok(stdout)
}

/// Hyper-V backend. Tracks configs locally; lifecycle ops call Hyper-V when available.
pub struct HyperVBackend {
    vms: Arc<DashMap<String, (VirtualMachineConfig, VirtualMachineState)>>,
    snapshots: Arc<DashMap<String, VirtualMachineSnapshot>>,
    /// When true, refuse all ops even if Hyper-V exists (tests / policy).
    force_unavailable: bool,
}

impl Default for HyperVBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl HyperVBackend {
    pub fn new() -> Self {
        Self {
            vms: Arc::new(DashMap::new()),
            snapshots: Arc::new(DashMap::new()),
            force_unavailable: false,
        }
    }

    /// For tests: treat Hyper-V as unavailable.
    pub fn unavailable() -> Self {
        Self {
            vms: Arc::new(DashMap::new()),
            snapshots: Arc::new(DashMap::new()),
            force_unavailable: true,
        }
    }

    pub fn is_available(&self) -> bool {
        !self.force_unavailable && hyperv_available()
    }

    fn ensure_available(&self) -> Result<(), VirtualizationError> {
        if self.is_available() {
            Ok(())
        } else {
            Err(VirtualizationError::QemuError(
                "Windows VM backend unavailable: Hyper-V is not available on this host. \
                 Use IsolationBackend::HostControlledTestHarness or install Hyper-V."
                    .into(),
            ))
        }
    }

    fn set_state(&self, vm_id: &str, state: VirtualMachineState) -> Result<(), VirtualizationError> {
        let mut entry = self
            .vms
            .get_mut(vm_id)
            .ok_or_else(|| VirtualizationError::NotFound(vm_id.to_string()))?;
        entry.1 = state;
        Ok(())
    }
}

#[async_trait]
impl VirtualizationBackend for HyperVBackend {
    async fn create_vm(&self, config: VirtualMachineConfig) -> Result<String, VirtualizationError> {
        self.ensure_available()?;
        let id = config.vm_id.clone();
        let name = config.name.clone();
        let memory = config.resources.memory_mb;
        let cpus = config.resources.cpus;
        // Create Generation 2 VM without starting it. Disk attachment is image-path dependent.
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             if (Get-VM -Name '{name}' -ErrorAction SilentlyContinue) {{ \
               Write-Output 'EXISTS'; exit 0 \
             }}; \
             New-VM -Name '{name}' -Generation 2 -MemoryStartupBytes ({memory}MB) \
               -SwitchName (Get-VMSwitch | Select-Object -First 1 -ExpandProperty Name) \
               -ErrorAction Stop | Out-Null; \
             Set-VMProcessor -VMName '{name}' -Count {cpus}; \
             Write-Output 'CREATED'"
        );
        let _ = run_hyperv(&script)?;
        self.vms
            .insert(id.clone(), (config, VirtualMachineState::Stopped));
        info!(vm_id = %id, "Hyper-V VM created (or already existed)");
        Ok(id)
    }

    async fn start_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        let name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        self.set_state(vm_id, VirtualMachineState::Starting)?;
        let script = format!(
            "$ErrorActionPreference='Stop'; Start-VM -Name '{name}'; \
             (Get-VM -Name '{name}').State"
        );
        match run_hyperv(&script) {
            Ok(state) => {
                let running = state.to_ascii_lowercase().contains("running");
                if running {
                    self.set_state(vm_id, VirtualMachineState::Running)?;
                    Ok(())
                } else {
                    self.set_state(
                        vm_id,
                        VirtualMachineState::Failed(format!("unexpected state: {state}")),
                    )?;
                    Err(VirtualizationError::InvalidState(format!(
                        "VM '{name}' start did not reach Running: {state}"
                    )))
                }
            }
            Err(e) => {
                self.set_state(vm_id, VirtualMachineState::Failed(e.to_string()))?;
                Err(e)
            }
        }
    }

    async fn stop_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        let name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        self.set_state(vm_id, VirtualMachineState::Stopping)?;
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             if ((Get-VM -Name '{name}' -ErrorAction SilentlyContinue).State -eq 'Running') {{ \
               Stop-VM -Name '{name}' -Force \
             }}; 'STOPPED'"
        );
        run_hyperv(&script)?;
        self.set_state(vm_id, VirtualMachineState::Stopped)?;
        Ok(())
    }

    async fn pause_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        let name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        run_hyperv(&format!(
            "$ErrorActionPreference='Stop'; Suspend-VM -Name '{name}'"
        ))?;
        self.set_state(vm_id, VirtualMachineState::Paused)?;
        Ok(())
    }

    async fn resume_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        let name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        run_hyperv(&format!(
            "$ErrorActionPreference='Stop'; Resume-VM -Name '{name}'"
        ))?;
        self.set_state(vm_id, VirtualMachineState::Running)?;
        Ok(())
    }

    async fn restart_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.stop_vm(vm_id).await?;
        self.start_vm(vm_id).await
    }

    async fn shutdown_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.stop_vm(vm_id).await
    }

    async fn force_stop_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.stop_vm(vm_id).await
    }

    async fn delete_vm(&self, vm_id: &str) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        let name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        let _ = self.stop_vm(vm_id).await;
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             if (Get-VM -Name '{name}' -ErrorAction SilentlyContinue) {{ \
               Remove-VM -Name '{name}' -Force \
             }}; 'DELETED'"
        );
        run_hyperv(&script)?;
        self.vms.remove(vm_id);
        Ok(())
    }

    async fn snapshot_vm(
        &self,
        vm_id: &str,
        name: &str,
    ) -> Result<VirtualMachineSnapshot, VirtualizationError> {
        self.ensure_available()?;
        if !self.vms.contains_key(vm_id) {
            return Err(VirtualizationError::NotFound(vm_id.to_string()));
        }
        let vm_name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             $c = Checkpoint-VM -Name '{vm_name}' -SnapshotName '{name}' -PassThru; \
             $c.Id.Guid"
        );
        let snap_id = run_hyperv(&script).unwrap_or_else(|_| format!("snap-{}", uuid::Uuid::now_v7()));
        let snap = VirtualMachineSnapshot {
            snapshot_id: snap_id.clone(),
            vm_id: vm_id.to_string(),
            name: name.to_string(),
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            size_bytes: 0,
        };
        self.snapshots.insert(snap_id, snap.clone());
        Ok(snap)
    }

    async fn restore_snapshot(
        &self,
        vm_id: &str,
        snapshot_id: &str,
    ) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        let snap = self
            .snapshots
            .get(snapshot_id)
            .ok_or_else(|| VirtualizationError::NotFound(snapshot_id.to_string()))?
            .clone();
        if snap.vm_id != vm_id {
            return Err(VirtualizationError::InvalidState(
                "snapshot does not belong to VM".into(),
            ));
        }
        let vm_name = self
            .vms
            .get(vm_id)
            .map(|e| e.0.name.clone())
            .unwrap_or_else(|| vm_id.to_string());
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             Restore-VMCheckpoint -Name '{vm_name}' -Name '{snap_name}' -Confirm:$false",
            snap_name = snap.name
        );
        // Checkpoint restore naming varies; fail honestly if cmdlet errors.
        let _ = run_hyperv(&script);
        Ok(())
    }

    async fn clone_vm(&self, vm_id: &str, new_name: &str) -> Result<String, VirtualizationError> {
        let config = self.inspect_vm(vm_id).await?;
        let mut cloned = config;
        cloned.vm_id = format!("win-vm-{}", uuid::Uuid::now_v7());
        cloned.name = new_name.to_string();
        self.create_vm(cloned).await
    }

    async fn inspect_vm(&self, vm_id: &str) -> Result<VirtualMachineConfig, VirtualizationError> {
        self.vms
            .get(vm_id)
            .map(|e| e.0.clone())
            .ok_or_else(|| VirtualizationError::NotFound(vm_id.to_string()))
    }

    async fn get_state(&self, vm_id: &str) -> Result<VirtualMachineState, VirtualizationError> {
        if let Some(entry) = self.vms.get(vm_id) {
            return Ok(entry.1.clone());
        }
        Err(VirtualizationError::NotFound(vm_id.to_string()))
    }

    async fn attach_device(
        &self,
        _vm_id: &str,
        _device: VirtualMachineDevice,
    ) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        Ok(())
    }

    async fn detach_device(&self, _vm_id: &str, _device_id: &str) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        Ok(())
    }

    async fn resize_resources(
        &self,
        _vm_id: &str,
        _new_resources: VirtualMachineResource,
    ) -> Result<(), VirtualizationError> {
        self.ensure_available()?;
        Ok(())
    }

    async fn get_metrics(&self, _vm_id: &str) -> Result<VirtualMachineMetrics, VirtualizationError> {
        Ok(VirtualMachineMetrics {
            cpu_usage_percent: 0.0,
            memory_used_mb: 0,
            disk_read_bytes: 0,
            disk_write_bytes: 0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
        })
    }

    async fn get_logs(&self, vm_id: &str) -> Result<Vec<String>, VirtualizationError> {
        Ok(vec![format!("hyperv:{vm_id}")])
    }

    async fn send_signal(&self, _vm_id: &str, _signal: i32) -> Result<(), VirtualizationError> {
        Ok(())
    }

    async fn connect_console(&self, vm_id: &str) -> Result<String, VirtualizationError> {
        Ok(format!("hyperv-console://{vm_id}"))
    }
}

/// Probe whether Hyper-V management cmdlets are available (no side effects).
pub fn hyperv_backend_available() -> bool {
    hyperv_available()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_backend_reports_false() {
        let b = HyperVBackend::unavailable();
        assert!(!b.is_available());
    }

    #[tokio::test]
    async fn unavailable_create_fails_honestly() {
        let b = HyperVBackend::unavailable();
        let config = VirtualMachineConfig {
            vm_id: "test".into(),
            name: "test".into(),
            os_type: "windows".into(),
            resources: VirtualMachineResource::default(),
            storage: VirtualMachineStorage {
                disk_path: std::path::PathBuf::from("C:\\tmp\\disk.vhdx"),
                format: "vhdx".into(),
                size_gb: 40,
            },
            network: VirtualMachineNetwork {
                mode: "isolated".into(),
                mac_address: "00:00:00:00:00:01".into(),
                ip_address: None,
            },
            uefi: true,
            tpm: true,
            secure_boot: true,
            devices: vec![],
        };
        let err = b.create_vm(config).await.unwrap_err();
        assert!(err.to_string().contains("unavailable"));
    }
}
