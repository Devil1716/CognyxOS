//! CognyxOS Environment abstraction (Phase 16/17).
//!
//! OS-independent execution contexts controlled through the Capability Gateway.
//! Windows supports HostControlledTestHarness and WindowsVm isolation backends.

pub mod environment;
pub mod error;
pub mod isolation;
pub mod manager;
pub mod state;
pub mod transfer;
pub mod types;
pub mod windows;

pub use environment::{observe_payload, validate_relative_path, Environment, SharedGateway};
pub use error::EnvironmentError;
pub use isolation::{HostControlledDriver, IsolationDriver, WindowsVmDriver};
pub use manager::EnvironmentManager;
pub use state::EnvironmentState;
pub use types::{
    AvailableBackends, EnvironmentCapability, EnvironmentContext, EnvironmentHealth,
    EnvironmentOperationLog, EnvironmentType, IsolationBackend, NetworkMode, OperatingSystem,
    TransferDirection, TransferRequest, TransferResult, WindowsVmConfig,
};
pub use windows::{AndroidEnvironment, LinuxEnvironment, WindowsEnvironment};
