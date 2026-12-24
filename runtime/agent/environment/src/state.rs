use serde::{Deserialize, Serialize};

/// Explicit environment lifecycle states (Phase 16).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum EnvironmentState {
    Created,
    Starting,
    Running,
    Stopping,
    Stopped,
    Resetting,
    Error,
}

impl EnvironmentState {
    pub fn allows_execute(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn allows_start(&self) -> bool {
        matches!(self, Self::Created | Self::Stopped | Self::Error)
    }

    pub fn allows_stop(&self) -> bool {
        matches!(self, Self::Running | Self::Starting | Self::Error)
    }

    pub fn allows_reset(&self) -> bool {
        matches!(
            self,
            Self::Running | Self::Stopped | Self::Created | Self::Error
        )
    }
}
