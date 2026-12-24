//! Execution strategy selection — Plan (default) vs Agent loop.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionStrategy {
    #[default]
    Plan,
    Agent,
    /// Reserved stub — not implemented in Phase 14.5.
    Hybrid,
}

impl ExecutionStrategy {
    pub fn from_env() -> Self {
        match std::env::var("COGNYX_EXECUTION_STRATEGY")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "agent" => Self::Agent,
            "hybrid" => Self::Hybrid,
            _ => Self::Plan,
        }
    }
}
