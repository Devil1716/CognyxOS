use serde::{Deserialize, Serialize};

/// OS-independent environment kind.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum EnvironmentType {
    Windows,
    Linux,
    Android,
}

impl EnvironmentType {
    pub fn operating_system(&self) -> OperatingSystem {
        match self {
            Self::Windows => OperatingSystem::Windows,
            Self::Linux => OperatingSystem::Linux,
            Self::Android => OperatingSystem::Android,
        }
    }

    /// Maps to planner `TargetEnvironment` for routing hints.
    pub fn planner_target(&self) -> cognyx_planner::TargetEnvironment {
        match self {
            Self::Windows => cognyx_planner::TargetEnvironment::WindowsVm,
            Self::Linux => cognyx_planner::TargetEnvironment::NativeLinux,
            Self::Android => cognyx_planner::TargetEnvironment::Container,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum OperatingSystem {
    Windows,
    Linux,
    Android,
    MacOS,
}

/// Isolation backend — honest about what is isolated today vs future VM backends.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum IsolationBackend {
    /// Controlled test harness on native host (gui_test workspace). Not a VM.
    HostControlledTestHarness,
    /// Windows VM via Hyper-V (preferred) or Mock for tests.
    WindowsVm,
    /// Future: Linux namespace sandbox.
    LinuxNamespace,
    /// Future: Android emulator.
    AndroidEmulator,
    /// Placeholder — not implemented.
    Unimplemented,
}

impl IsolationBackend {
    pub fn is_vm_isolated(&self) -> bool {
        matches!(self, Self::WindowsVm | Self::LinuxNamespace | Self::AndroidEmulator)
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::HostControlledTestHarness => {
                "Native host with scoped test workspace (CognyxOSTestWorkspace). Not VM-isolated."
            }
            Self::WindowsVm => {
                "Windows VM via Hyper-V when available; MockBackend for tests. Guest control is scoped."
            }
            Self::LinuxNamespace => "Linux namespace sandbox (future)",
            Self::AndroidEmulator => "Android emulator (future)",
            Self::Unimplemented => "Not implemented",
        }
    }
}

/// Network isolation policy for VM environments.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum NetworkMode {
    /// No host LAN access (safest default).
    #[default]
    Isolated,
    /// Limited outbound / NAT without host LAN exposure.
    Restricted,
    /// Full networking — requires explicit configuration/permission.
    Full,
}

impl NetworkMode {
    pub fn description(&self) -> &'static str {
        match self {
            Self::Isolated => "No guest↔host LAN; control channel only",
            Self::Restricted => "NAT outbound only; no host LAN share",
            Self::Full => "Full networking (explicit opt-in)",
        }
    }

    pub fn as_virt_mode(&self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::Restricted => "nat",
            Self::Full => "bridge",
        }
    }
}

/// Explicit Windows VM configuration (Phase 17).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowsVmConfig {
    pub vm_name: String,
    pub cpu_count: u32,
    pub memory_mb: u64,
    pub disk: Option<std::path::PathBuf>,
    pub network_mode: NetworkMode,
    pub display_mode: String,
    pub input_mode: String,
    pub workspace: std::path::PathBuf,
    pub snapshot_on_ready: bool,
    pub readiness_timeout_secs: u64,
    /// Force MockBackend even if Hyper-V is present (tests / CI).
    pub force_mock: bool,
    /// Ephemeral VMs are destroyed on environment destroy.
    pub ephemeral: bool,
}

impl WindowsVmConfig {
    pub fn development_defaults(vm_name: impl Into<String>) -> Self {
        let name = vm_name.into();
        let workspace = {
            #[cfg(target_os = "windows")]
            {
                std::path::PathBuf::from(r"C:\CognyxOSTestWorkspace")
                    .join("vms")
                    .join(&name)
            }
            #[cfg(not(target_os = "windows"))]
            {
                std::env::temp_dir().join("CognyxOSVms").join(&name)
            }
        };
        Self {
            vm_name: name,
            cpu_count: 2,
            memory_mb: 4096,
            disk: None,
            network_mode: NetworkMode::Isolated,
            display_mode: "headless".into(),
            input_mode: "virtual".into(),
            workspace,
            snapshot_on_ready: true,
            readiness_timeout_secs: 120,
            force_mock: false,
            ephemeral: true,
        }
    }

    pub fn for_tests(vm_name: impl Into<String>, workspace: std::path::PathBuf) -> Self {
        let mut cfg = Self::development_defaults(vm_name);
        cfg.workspace = workspace;
        cfg.force_mock = true;
        cfg.readiness_timeout_secs = 5;
        cfg
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.vm_name.trim().is_empty() {
            return Err("vm_name required".into());
        }
        if self.cpu_count == 0 || self.cpu_count > 64 {
            return Err("cpu_count must be 1..=64".into());
        }
        if self.memory_mb < 512 {
            return Err("memory_mb must be >= 512".into());
        }
        Ok(())
    }
}

/// Session-bound environment context (Phase 17).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnvironmentContext {
    pub environment_id: String,
    pub environment_type: EnvironmentType,
    pub isolation_backend: IsolationBackend,
    pub owner_session: Option<String>,
    pub lifecycle_state: crate::state::EnvironmentState,
    pub capabilities: Vec<String>,
}

/// Backend discovery report.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvailableBackends {
    pub host_controlled: bool,
    pub windows_vm_hyperv: bool,
    pub windows_vm_mock: bool,
    pub linux: bool,
    pub android: bool,
}

impl AvailableBackends {
    pub fn probe() -> Self {
        Self {
            host_controlled: true,
            windows_vm_hyperv: cognyx_virtualization::hyperv_backend_available(),
            windows_vm_mock: true,
            linux: false,
            android: false,
        }
    }
}

/// Capabilities an environment exposes when running.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvironmentCapability {
    pub name: String,
    pub environment_type: EnvironmentType,
    pub risk_level: String,
}

impl EnvironmentCapability {
    pub fn new(name: impl Into<String>, env_type: EnvironmentType) -> Self {
        Self {
            name: name.into(),
            environment_type: env_type,
            risk_level: "medium".into(),
        }
    }
}

/// Direction for controlled file transfer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TransferDirection {
    HostToEnvironment,
    EnvironmentToHost,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferRequest {
    pub direction: TransferDirection,
    pub source_path: String,
    pub destination_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferResult {
    pub success: bool,
    pub resolved_source: String,
    pub resolved_destination: String,
    pub bytes_transferred: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnvironmentHealth {
    pub environment_id: String,
    pub state: crate::state::EnvironmentState,
    pub healthy: bool,
    pub isolation_backend: IsolationBackend,
    pub filesystem_root: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnvironmentOperationLog {
    pub environment_id: String,
    pub operation: String,
    pub capability: Option<String>,
    pub timestamp_ms: u64,
    pub status: String,
    pub error: Option<String>,
}
