//! Harness RecoveryEngine bridge — failure classification + retry policy.

use crate::failure::HarnessFailure;
use cognyx_capability::Idempotency;
use cognyx_task_manager::RecoveryAction;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    TransientFailure,
    PermanentFailure,
    PolicyDenied,
    ApprovalRequired,
    EnvironmentChanged,
    VerificationFailed,
    InvalidPlan,
    MissingCapability,
    ProviderFailure,
}

impl FailureClass {
    pub fn from_harness_failure(f: &HarnessFailure) -> Self {
        match f {
            HarnessFailure::PolicyDenied(_) => Self::PolicyDenied,
            HarnessFailure::VerificationFailure(_) => Self::VerificationFailed,
            HarnessFailure::PlanningFailure(_) => Self::InvalidPlan,
            HarnessFailure::CapabilityNotFound(_) => Self::MissingCapability,
            HarnessFailure::ProviderFailure(_) => Self::ProviderFailure,
            HarnessFailure::Timeout(_) => Self::TransientFailure,
            HarnessFailure::ModelFailure(_) => Self::TransientFailure,
            HarnessFailure::ExecutionFailure(msg) => {
                if msg.contains("changed") || msg.contains("not found") {
                    Self::EnvironmentChanged
                } else {
                    Self::PermanentFailure
                }
            }
            HarnessFailure::UserCancelled(_) => Self::PermanentFailure,
            HarnessFailure::ApprovalRequired { .. } => Self::ApprovalRequired,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecoveryDecision {
    pub failure_class: FailureClass,
    pub action: RecoveryAction,
    pub reason: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub capability: Option<String>,
    pub idempotency: Option<Idempotency>,
}

pub struct HarnessRecoveryEngine {
    max_attempts: u32,
}

impl Default for HarnessRecoveryEngine {
    fn default() -> Self {
        Self { max_attempts: 3 }
    }
}

impl HarnessRecoveryEngine {
    pub fn new(max_attempts: u32) -> Self {
        Self { max_attempts }
    }

    pub fn evaluate(
        &self,
        failure: &HarnessFailure,
        attempt: u32,
        capability: Option<&str>,
        idempotency: Option<Idempotency>,
    ) -> RecoveryDecision {
        let failure_class = FailureClass::from_harness_failure(failure);
        let action = self.map_action(&failure_class, attempt, capability, idempotency.clone());
        RecoveryDecision {
            failure_class: failure_class.clone(),
            action,
            reason: failure.to_string(),
            attempt,
            max_attempts: self.max_attempts,
            capability: capability.map(str::to_string),
            idempotency,
        }
    }

    fn map_action(
        &self,
        class: &FailureClass,
        attempt: u32,
        capability: Option<&str>,
        idempotency: Option<Idempotency>,
    ) -> RecoveryAction {
        match class {
            FailureClass::PolicyDenied => RecoveryAction::FailSafe,
            FailureClass::ApprovalRequired => RecoveryAction::PauseForUserIntervention,
            FailureClass::VerificationFailed => {
                if attempt < self.max_attempts {
                    // Focus-window-then-retry-keyboard pattern for GUI caps.
                    if capability.is_some_and(|c| c.contains("keyboard")) {
                        RecoveryAction::RetryWithBackoff { delay_ms: 200 }
                    } else {
                        RecoveryAction::Replan
                    }
                } else {
                    RecoveryAction::PauseForUserIntervention
                }
            }
            FailureClass::InvalidPlan | FailureClass::MissingCapability => RecoveryAction::Replan,
            FailureClass::EnvironmentChanged => RecoveryAction::Replan,
            FailureClass::TransientFailure | FailureClass::ProviderFailure => {
                if attempt >= self.max_attempts {
                    RecoveryAction::Replan
                } else if idempotency == Some(Idempotency::Destructive) {
                    RecoveryAction::FailSafe
                } else if idempotency == Some(Idempotency::NonIdempotent) {
                    RecoveryAction::PauseForUserIntervention
                } else {
                    let delay_ms = 100 * (2u64.pow(attempt.saturating_sub(1)));
                    RecoveryAction::RetryWithBackoff { delay_ms }
                }
            }
            FailureClass::PermanentFailure => RecoveryAction::FailSafe,
        }
    }

    pub fn trajectory_payload(decision: &RecoveryDecision) -> Value {
        json!({
            "failure_class": format!("{:?}", decision.failure_class),
            "recovery_action": format!("{:?}", decision.action),
            "reason": decision.reason,
            "attempt": decision.attempt,
            "max_attempts": decision.max_attempts,
            "capability": decision.capability,
        })
    }

    pub fn should_retry(decision: &RecoveryDecision) -> bool {
        matches!(
            decision.action,
            RecoveryAction::RetryWithBackoff { .. }
        ) && decision.attempt < decision.max_attempts
    }

    pub fn should_replan(decision: &RecoveryDecision) -> bool {
        matches!(decision.action, RecoveryAction::Replan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_denial_never_retries() {
        let engine = HarnessRecoveryEngine::default();
        let f = HarnessFailure::PolicyDenied("denied".into());
        let d = engine.evaluate(&f, 0, Some("filesystem.delete"), None);
        assert_eq!(d.failure_class, FailureClass::PolicyDenied);
        assert_eq!(d.action, RecoveryAction::FailSafe);
        assert!(!HarnessRecoveryEngine::should_retry(&d));
    }

    #[test]
    fn destructive_write_no_blind_retry() {
        let engine = HarnessRecoveryEngine::default();
        let f = HarnessFailure::ProviderFailure("io error".into());
        let d = engine.evaluate(
            &f,
            1,
            Some("filesystem.write"),
            Some(Idempotency::Destructive),
        );
        assert_eq!(d.action, RecoveryAction::FailSafe);
    }

    #[test]
    fn focus_then_retry_keyboard() {
        let engine = HarnessRecoveryEngine::default();
        let f = HarnessFailure::VerificationFailure("text mismatch".into());
        let d = engine.evaluate(&f, 1, Some("keyboard.type"), Some(Idempotency::NonIdempotent));
        assert!(matches!(d.action, RecoveryAction::RetryWithBackoff { .. }));
    }

    #[test]
    fn transient_backoff() {
        let engine = HarnessRecoveryEngine::default();
        let f = HarnessFailure::Timeout("slow".into());
        let d = engine.evaluate(&f, 1, Some("filesystem.read"), Some(Idempotency::ReadOnly));
        assert!(matches!(d.action, RecoveryAction::RetryWithBackoff { delay_ms: 100 }));
    }
}
