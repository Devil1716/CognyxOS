//! ExecutionExplanation — structured facts from trajectory (no chain-of-thought).

use crate::trajectory::TrajectoryEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExecutionExplanation {
    pub session_id: String,
    pub strategy: Option<String>,
    pub lifecycle_phases: Vec<String>,
    pub observations: Vec<Value>,
    pub recovery_actions: Vec<Value>,
    pub approvals: Vec<Value>,
    pub memory_retrievals: Vec<Value>,
    pub replan_reasons: Vec<String>,
    pub capability_calls: Vec<String>,
    pub verification_outcomes: Vec<String>,
    pub final_state: Option<String>,
}

pub fn build_explanation(session_id: &str, events: &[TrajectoryEvent]) -> ExecutionExplanation {
    let mut ex = ExecutionExplanation {
        session_id: session_id.to_string(),
        ..Default::default()
    };
    for event in events {
        match event.event_type.as_str() {
            "strategy.selected" => {
                ex.strategy = event
                    .payload
                    .get("strategy")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            t if t == "lifecycle.transition" || t.starts_with("lifecycle.") => {
                if let Some(phase) = event.payload.get("lifecycle_phase").and_then(Value::as_str) {
                    ex.lifecycle_phases.push(phase.to_string());
                }
            }
            "observation.recorded" => ex.observations.push(event.payload.clone()),
            "recovery.evaluated" => ex.recovery_actions.push(event.payload.clone()),
            "approval.pending"
                | "approval.resolved"
                | "approval.requested"
                | "approval.approved"
                | "approval.denied"
                | "approval.expired"
                | "approval.cancelled"
                | "approval.resumed" => ex.approvals.push(event.payload.clone()),
            "memory.retrieved" => ex.memory_retrievals.push(event.payload.clone()),
            t if t.contains("replan") => {
                if let Some(r) = event.payload.get("reason").and_then(Value::as_str) {
                    ex.replan_reasons.push(r.to_string());
                }
            }
            "capability.requested" | "tool.called" => {
                if let Some(c) = event
                    .payload
                    .get("capability")
                    .or_else(|| event.payload.get("tool"))
                    .and_then(Value::as_str)
                {
                    ex.capability_calls.push(c.to_string());
                }
            }
            "verification.passed" => ex.verification_outcomes.push("passed".into()),
            "verification.failed" => ex.verification_outcomes.push("failed".into()),
            "turn.completed" | "agent.loop.completed" => {
                ex.final_state = Some("completed".into());
            }
            "agent.loop.failed" | "turn.failed" => {
                ex.final_state = Some("failed".into());
            }
            _ => {}
        }
    }
    ex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explanation_from_trajectory() {
        let events = vec![
            TrajectoryEvent {
                event_id: "1".into(),
                session_id: "s".into(),
                turn_id: None,
                step_id: None,
                timestamp_ms: 1,
                event_type: "observation.recorded".into(),
                payload: serde_json::json!({"kind": "filesystem_state"}),
            },
            TrajectoryEvent {
                event_id: "2".into(),
                session_id: "s".into(),
                turn_id: None,
                step_id: None,
                timestamp_ms: 2,
                event_type: "agent.loop.completed".into(),
                payload: serde_json::json!({}),
            },
        ];
        let ex = build_explanation("s", &events);
        assert_eq!(ex.observations.len(), 1);
        assert_eq!(ex.final_state.as_deref(), Some("completed"));
    }
}
