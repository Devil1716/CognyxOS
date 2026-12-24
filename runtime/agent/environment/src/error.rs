use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum EnvironmentError {
    #[error("environment_not_found: {0}")]
    NotFound(String),
    #[error("environment_not_running: {environment_id} is {state:?}")]
    NotRunning {
        environment_id: String,
        state: String,
    },
    #[error("environment_start_failed: {0}")]
    StartFailed(String),
    #[error("environment_stop_failed: {0}")]
    StopFailed(String),
    #[error("environment_reset_failed: {0}")]
    ResetFailed(String),
    #[error("invalid_state_transition: {from:?} -> {operation}")]
    InvalidTransition {
        from: String,
        operation: String,
    },
    #[error("capability_not_supported: {capability} in {environment_id}")]
    CapabilityNotSupported {
        environment_id: String,
        capability: String,
    },
    #[error("capability_not_allowed: {0}")]
    CapabilityNotAllowed(String),
    #[error("window_not_found: {0}")]
    WindowNotFound(String),
    #[error("application_launch_failed: {0}")]
    ApplicationLaunchFailed(String),
    #[error("file_transfer_denied: {0}")]
    FileTransferDenied(String),
    #[error("path_not_allowed: {0}")]
    PathNotAllowed(String),
    #[error("environment_timeout: {0}")]
    Timeout(String),
    #[error("cross_environment_access_denied: {0}")]
    CrossEnvironmentAccessDenied(String),
}

impl EnvironmentError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "environment_not_found",
            Self::NotRunning { .. } => "environment_not_running",
            Self::StartFailed(_) => "environment_start_failed",
            Self::StopFailed(_) => "environment_stop_failed",
            Self::ResetFailed(_) => "environment_reset_failed",
            Self::InvalidTransition { .. } => "invalid_state_transition",
            Self::CapabilityNotSupported { .. } => "capability_not_supported",
            Self::CapabilityNotAllowed(_) => "capability_not_allowed",
            Self::WindowNotFound(_) => "window_not_found",
            Self::ApplicationLaunchFailed(_) => "application_launch_failed",
            Self::FileTransferDenied(_) => "file_transfer_denied",
            Self::PathNotAllowed(_) => "path_not_allowed",
            Self::Timeout(_) => "environment_timeout",
            Self::CrossEnvironmentAccessDenied(_) => "cross_environment_access_denied",
        }
    }
}
