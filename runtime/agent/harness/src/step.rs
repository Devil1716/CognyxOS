use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum StepKind {
    Model,
    Capability,
    Verification,
    Plan,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
}

/// One reasoning/execution cycle within a Turn.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub step_id: String,
    pub turn_id: String,
    pub kind: StepKind,
    pub state: StepState,
    pub capability: Option<String>,
    pub inputs: Value,
    pub outputs: Value,
    pub error: Option<String>,
    pub started_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
}

impl Step {
    pub fn new(turn_id: impl Into<String>, kind: StepKind) -> Self {
        Self {
            step_id: format!("step-{}", uuid::Uuid::now_v7()),
            turn_id: turn_id.into(),
            kind,
            state: StepState::Pending,
            capability: None,
            inputs: Value::Null,
            outputs: Value::Null,
            error: None,
            started_at_ms: None,
            completed_at_ms: None,
        }
    }

    pub fn capability(turn_id: impl Into<String>, capability: impl Into<String>, inputs: Value) -> Self {
        let mut step = Self::new(turn_id, StepKind::Capability);
        step.capability = Some(capability.into());
        step.inputs = inputs;
        step
    }

    pub fn start(&mut self) {
        self.state = StepState::Running;
        self.started_at_ms = Some(now_ms());
    }

    pub fn complete(&mut self, outputs: Value) {
        self.state = StepState::Completed;
        self.outputs = outputs;
        self.completed_at_ms = Some(now_ms());
    }

    pub fn fail(&mut self, error: impl Into<String>) {
        self.state = StepState::Failed;
        self.error = Some(error.into());
        self.completed_at_ms = Some(now_ms());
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
    fn step_capability_lifecycle() {
        let mut step = Step::capability(
            "turn-1",
            "keyboard.type",
            serde_json::json!({"text": "Hello"}),
        );
        assert_eq!(step.kind, StepKind::Capability);
        step.start();
        step.complete(serde_json::json!({"ok": true}));
        assert_eq!(step.state, StepState::Completed);
    }
}
