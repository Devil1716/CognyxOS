use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Error, Serialize, Deserialize, PartialEq, Eq)]
pub enum HarnessFailure {
    #[error("MODEL_FAILURE: {0}")]
    ModelFailure(String),
    #[error("PLANNING_FAILURE: {0}")]
    PlanningFailure(String),
    #[error("CAPABILITY_NOT_FOUND: {0}")]
    CapabilityNotFound(String),
    #[error("POLICY_DENIED: {0}")]
    PolicyDenied(String),
    #[error("PROVIDER_FAILURE: {0}")]
    ProviderFailure(String),
    #[error("EXECUTION_FAILURE: {0}")]
    ExecutionFailure(String),
    #[error("VERIFICATION_FAILURE: {0}")]
    VerificationFailure(String),
    #[error("TIMEOUT: {0}")]
    Timeout(String),
    #[error("USER_CANCELLED: {0}")]
    UserCancelled(String),
    #[error("APPROVAL_REQUIRED: {action_id} — {message}")]
    ApprovalRequired {
        action_id: String,
        capability: String,
        message: String,
    },
}

impl HarnessFailure {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ModelFailure(_) => "MODEL_FAILURE",
            Self::PlanningFailure(_) => "PLANNING_FAILURE",
            Self::CapabilityNotFound(_) => "CAPABILITY_NOT_FOUND",
            Self::PolicyDenied(_) => "POLICY_DENIED",
            Self::ProviderFailure(_) => "PROVIDER_FAILURE",
            Self::ExecutionFailure(_) => "EXECUTION_FAILURE",
            Self::VerificationFailure(_) => "VERIFICATION_FAILURE",
            Self::Timeout(_) => "TIMEOUT",
            Self::UserCancelled(_) => "USER_CANCELLED",
            Self::ApprovalRequired { .. } => "APPROVAL_REQUIRED",
        }
    }

    pub fn is_approval_required(&self) -> bool {
        matches!(self, Self::ApprovalRequired { .. })
    }

    /// Verification failures prefer replan over blind retry.
    pub fn prefers_replan(&self) -> bool {
        matches!(self, Self::VerificationFailure(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_prefers_replan() {
        let f = HarnessFailure::VerificationFailure("text mismatch".into());
        assert!(f.prefers_replan());
        assert_eq!(f.code(), "VERIFICATION_FAILURE");
    }
}
