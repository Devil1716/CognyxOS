//! Typed agent event kinds shared across harness, kernel, and foundation adapters.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentEventKind {
    SessionCreated,
    TurnStarted,
    TurnCompleted,
    TurnFailed,
    StepStarted,
    StepCompleted,
    ModelRequested,
    ModelResponded,
    ToolCalled,
    CapabilityRequested,
    CapabilityAuthorized,
    CapabilityDenied,
    ExecutionCompleted,
    ExecutionFailed,
    VerificationFailed,
    VerificationPassed,
    AgentLoopStarted,
    AgentLoopCompleted,
    AgentLoopFailed,
    ContextAssembled,
    AgentSpawned,
    AgentCompleted,
    PolicyDenied,
    UserCancelled,
    ObservationRecorded,
    RecoveryEvaluated,
    LifecycleTransition,
    ApprovalPending,
    ApprovalResolved,
    ApprovalRequested,
    ApprovalApproved,
    ApprovalDenied,
    ApprovalExpired,
    ApprovalCancelled,
    ApprovalResumed,
    ExecutionIdempotencyCheck,
    ExecutionUncertain,
    MemoryRetrieved,
    SessionResumed,
    Unknown,
}

impl AgentEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SessionCreated => "session.created",
            Self::TurnStarted => "turn.started",
            Self::TurnCompleted => "turn.completed",
            Self::TurnFailed => "turn.failed",
            Self::StepStarted => "step.started",
            Self::StepCompleted => "step.completed",
            Self::ModelRequested => "model.requested",
            Self::ModelResponded => "model.responded",
            Self::ToolCalled => "tool.called",
            Self::CapabilityRequested => "capability.requested",
            Self::CapabilityAuthorized => "capability.authorized",
            Self::CapabilityDenied => "capability.denied",
            Self::ExecutionCompleted => "execution.completed",
            Self::ExecutionFailed => "execution.failed",
            Self::VerificationFailed => "verification.failed",
            Self::VerificationPassed => "verification.passed",
            Self::AgentLoopStarted => "agent.loop.started",
            Self::AgentLoopCompleted => "agent.loop.completed",
            Self::AgentLoopFailed => "agent.loop.failed",
            Self::ContextAssembled => "context.assembled",
            Self::AgentSpawned => "agent.spawned",
            Self::AgentCompleted => "agent.completed",
            Self::PolicyDenied => "policy.denied",
            Self::UserCancelled => "user.cancelled",
            Self::ObservationRecorded => "observation.recorded",
            Self::RecoveryEvaluated => "recovery.evaluated",
            Self::LifecycleTransition => "lifecycle.transition",
            Self::ApprovalPending => "approval.pending",
            Self::ApprovalResolved => "approval.resolved",
            Self::ApprovalRequested => "approval.requested",
            Self::ApprovalApproved => "approval.approved",
            Self::ApprovalDenied => "approval.denied",
            Self::ApprovalExpired => "approval.expired",
            Self::ApprovalCancelled => "approval.cancelled",
            Self::ApprovalResumed => "approval.resumed",
            Self::ExecutionIdempotencyCheck => "execution.idempotency_check",
            Self::ExecutionUncertain => "execution.uncertain",
            Self::MemoryRetrieved => "memory.retrieved",
            Self::SessionResumed => "session.resumed",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_wire(s: &str) -> Self {
        match s {
            "session.created" => Self::SessionCreated,
            "turn.started" => Self::TurnStarted,
            "turn.completed" => Self::TurnCompleted,
            "turn.failed" => Self::TurnFailed,
            "step.started" => Self::StepStarted,
            "step.completed" => Self::StepCompleted,
            "model.requested" => Self::ModelRequested,
            "model.responded" => Self::ModelResponded,
            "tool.called" => Self::ToolCalled,
            "capability.requested" => Self::CapabilityRequested,
            "capability.authorized" => Self::CapabilityAuthorized,
            "capability.denied" => Self::CapabilityDenied,
            "execution.completed" => Self::ExecutionCompleted,
            "execution.failed" => Self::ExecutionFailed,
            "verification.failed" => Self::VerificationFailed,
            "verification.passed" => Self::VerificationPassed,
            "agent.loop.started" => Self::AgentLoopStarted,
            "agent.loop.completed" => Self::AgentLoopCompleted,
            "agent.loop.failed" => Self::AgentLoopFailed,
            "context.assembled" => Self::ContextAssembled,
            "agent.spawned" => Self::AgentSpawned,
            "agent.completed" => Self::AgentCompleted,
            "policy.denied" => Self::PolicyDenied,
            "user.cancelled" => Self::UserCancelled,
            "observation.recorded" => Self::ObservationRecorded,
            "recovery.evaluated" => Self::RecoveryEvaluated,
            "lifecycle.transition" => Self::LifecycleTransition,
            "approval.pending" => Self::ApprovalPending,
            "approval.resolved" => Self::ApprovalResolved,
            "approval.requested" => Self::ApprovalRequested,
            "approval.approved" => Self::ApprovalApproved,
            "approval.denied" => Self::ApprovalDenied,
            "approval.expired" => Self::ApprovalExpired,
            "approval.cancelled" => Self::ApprovalCancelled,
            "approval.resumed" => Self::ApprovalResumed,
            "execution.idempotency_check" => Self::ExecutionIdempotencyCheck,
            "execution.uncertain" => Self::ExecutionUncertain,
            "memory.retrieved" => Self::MemoryRetrieved,
            "session.resumed" => Self::SessionResumed,
            other if other.starts_with("agent.loop.") => match other {
                "agent.loop.started" => Self::AgentLoopStarted,
                "agent.loop.completed" => Self::AgentLoopCompleted,
                "agent.loop.failed" => Self::AgentLoopFailed,
                _ => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_wire_names() {
        let kinds = [
            AgentEventKind::SessionCreated,
            AgentEventKind::AgentLoopStarted,
            AgentEventKind::VerificationFailed,
        ];
        for kind in kinds {
            assert_eq!(AgentEventKind::from_wire(kind.as_str()), kind);
        }
    }
}
