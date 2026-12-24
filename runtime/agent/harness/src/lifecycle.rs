//! Agent lifecycle state machine — first-class harness concept.

use cognyx_agent_core::AgentEventKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LifecyclePhase {
    Goal,
    Understand,
    Plan,
    Act,
    Observe,
    Verify,
    Diagnose,
    Replan,
    Complete,
    Failed,
}

impl LifecyclePhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Understand => "understand",
            Self::Plan => "plan",
            Self::Act => "act",
            Self::Observe => "observe",
            Self::Verify => "verify",
            Self::Diagnose => "diagnose",
            Self::Replan => "replan",
            Self::Complete => "complete",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LifecycleTransition {
    pub from: LifecyclePhase,
    pub to: LifecyclePhase,
    pub reason: Option<String>,
    pub timestamp_ms: u64,
}

pub struct AgentLifecycle {
    phase: LifecyclePhase,
    transitions: Vec<LifecycleTransition>,
    max_replans: u32,
    replan_count: u32,
}

impl AgentLifecycle {
    pub fn new(max_replans: u32) -> Self {
        Self {
            phase: LifecyclePhase::Goal,
            transitions: vec![],
            max_replans,
            replan_count: 0,
        }
    }

    pub fn phase(&self) -> LifecyclePhase {
        self.phase
    }

    pub fn replan_count(&self) -> u32 {
        self.replan_count
    }

    pub fn transitions(&self) -> &[LifecycleTransition] {
        &self.transitions
    }

    pub fn transition(&mut self, to: LifecyclePhase, reason: Option<String>) {
        let from = self.phase;
        if from == to {
            return;
        }
        if to == LifecyclePhase::Replan {
            self.replan_count += 1;
        }
        self.transitions.push(LifecycleTransition {
            from,
            to,
            reason,
            timestamp_ms: now_ms(),
        });
        self.phase = to;
    }

    pub fn start_turn(&mut self) {
        self.transition(LifecyclePhase::Understand, None);
    }

    pub fn begin_plan(&mut self) {
        self.transition(LifecyclePhase::Plan, None);
    }

    pub fn begin_act(&mut self) {
        self.transition(LifecyclePhase::Act, None);
    }

    pub fn begin_observe(&mut self) {
        self.transition(LifecyclePhase::Observe, None);
    }

    pub fn begin_verify(&mut self) {
        self.transition(LifecyclePhase::Verify, None);
    }

    pub fn diagnose(&mut self, reason: impl Into<String>) {
        self.transition(LifecyclePhase::Diagnose, Some(reason.into()));
    }

    pub fn replan(&mut self, reason: impl Into<String>) -> bool {
        if self.replan_count >= self.max_replans {
            self.transition(LifecyclePhase::Failed, Some("max replans exceeded".into()));
            return false;
        }
        self.transition(LifecyclePhase::Replan, Some(reason.into()));
        self.transition(LifecyclePhase::Plan, None);
        true
    }

    pub fn complete(&mut self) {
        self.transition(LifecyclePhase::Complete, None);
    }

    pub fn fail(&mut self, reason: impl Into<String>) {
        self.transition(LifecyclePhase::Failed, Some(reason.into()));
    }

    pub fn trajectory_payload(&self) -> Value {
        json!({
            "lifecycle_phase": self.phase.as_str(),
            "replan_count": self.replan_count,
            "transitions": self.transitions.len(),
        })
    }

    pub fn event_kind_for_phase(phase: LifecyclePhase) -> &'static str {
        match phase {
            LifecyclePhase::Observe => AgentEventKind::from_wire("observation.recorded").as_str(),
            LifecyclePhase::Verify => AgentEventKind::VerificationPassed.as_str(),
            LifecyclePhase::Diagnose | LifecyclePhase::Replan => {
                AgentEventKind::from_wire("recovery.evaluated").as_str()
            }
            _ => "lifecycle.transition",
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_flow_goal_to_complete() {
        let mut lc = AgentLifecycle::new(3);
        lc.start_turn();
        lc.begin_plan();
        lc.begin_act();
        lc.begin_observe();
        lc.begin_verify();
        lc.complete();
        assert_eq!(lc.phase(), LifecyclePhase::Complete);
        assert!(lc.transitions().len() >= 5);
    }

    #[test]
    fn replan_bounded() {
        let mut lc = AgentLifecycle::new(2);
        assert!(lc.replan("a"));
        assert!(lc.replan("b"));
        assert!(!lc.replan("c"));
        assert_eq!(lc.phase(), LifecyclePhase::Failed);
    }
}
