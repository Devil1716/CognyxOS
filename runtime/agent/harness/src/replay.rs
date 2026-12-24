//! Safe replay — DryRun / InspectOnly never call the Gateway.

use crate::trajectory::{TrajectoryEvent, TrajectoryStore};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ReplayMode {
    DryRun,
    InspectOnly,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayReport {
    pub session_id: String,
    pub mode: ReplayMode,
    pub events_replayed: usize,
    pub intent: Option<String>,
    pub plan_events: Vec<String>,
    pub capability_requests: Vec<String>,
    pub policy_decisions: Vec<String>,
    pub verification_events: Vec<String>,
    pub gateway_calls: usize,
}

pub struct ReplayEngine {
    trajectory: Arc<TrajectoryStore>,
    gateway_call_counter: Arc<AtomicUsize>,
}

impl ReplayEngine {
    pub fn new(trajectory: Arc<TrajectoryStore>) -> Self {
        Self {
            trajectory,
            gateway_call_counter: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// For tests: exposes whether any gateway execution was attempted.
    pub fn gateway_calls(&self) -> usize {
        self.gateway_call_counter.load(Ordering::SeqCst)
    }

    pub fn replay(&self, session_id: &str, mode: ReplayMode) -> Result<ReplayReport, String> {
        // Hard rule: DryRun / InspectOnly never execute capabilities.
        let events = self
            .trajectory
            .read_all(session_id)
            .map_err(|e| e.to_string())?;
        Ok(self.inspect_events(session_id, mode, &events))
    }

    fn inspect_events(
        &self,
        session_id: &str,
        mode: ReplayMode,
        events: &[TrajectoryEvent],
    ) -> ReplayReport {
        let mut report = ReplayReport {
            session_id: session_id.to_string(),
            mode,
            events_replayed: events.len(),
            intent: None,
            plan_events: vec![],
            capability_requests: vec![],
            policy_decisions: vec![],
            verification_events: vec![],
            gateway_calls: 0,
        };
        for event in events {
            match event.event_type.as_str() {
                "intent.detected" => {
                    report.intent = event
                        .payload
                        .get("prompt")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                }
                "plan.created" | "plan.updated" => {
                    report.plan_events.push(event.event_type.clone());
                }
                "capability.requested" => {
                    report.capability_requests.push(
                        event
                            .payload
                            .get("capability")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?")
                            .to_string(),
                    );
                }
                "capability.authorized" | "capability.denied" => {
                    report.policy_decisions.push(event.event_type.clone());
                }
                t if t.starts_with("verification.") => {
                    report.verification_events.push(t.to_string());
                }
                _ => {}
            }
        }
        // Explicitly never increment gateway_calls in DryRun/InspectOnly.
        report.gateway_calls = self.gateway_calls();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_makes_zero_gateway_calls() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
        traj.emit(
            "s1",
            Some("t1"),
            None,
            "capability.requested",
            serde_json::json!({"capability": "keyboard.type"}),
            None,
        );
        traj.emit(
            "s1",
            Some("t1"),
            None,
            "capability.authorized",
            serde_json::json!({}),
            None,
        );
        let engine = ReplayEngine::new(traj);
        let report = engine.replay("s1", ReplayMode::DryRun).unwrap();
        assert_eq!(report.gateway_calls, 0);
        assert_eq!(report.capability_requests, vec!["keyboard.type"]);
        assert_eq!(engine.gateway_calls(), 0);
    }
}
