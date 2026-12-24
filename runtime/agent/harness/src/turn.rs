use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TurnState {
    Created,
    Running,
    Paused,
    WaitingForApproval,
    Completed,
    Failed,
    Cancelled,
}

/// One user objective within a session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Turn {
    pub turn_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub objective: String,
    pub state: TurnState,
    pub step_ids: Vec<String>,
    pub task_id: Option<String>,
    pub started_at_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub error: Option<String>,
    pub pending_action_id: Option<String>,
}

impl Turn {
    pub fn new(session_id: impl Into<String>, agent_id: impl Into<String>, objective: impl Into<String>) -> Self {
        Self {
            turn_id: format!("turn-{}", uuid::Uuid::now_v7()),
            session_id: session_id.into(),
            agent_id: agent_id.into(),
            objective: objective.into(),
            state: TurnState::Created,
            step_ids: vec![],
            task_id: None,
            started_at_ms: now_ms(),
            completed_at_ms: None,
            error: None,
            pending_action_id: None,
        }
    }

    pub fn start(&mut self) {
        self.state = TurnState::Running;
    }

    pub fn complete(&mut self) {
        self.state = TurnState::Completed;
        self.completed_at_ms = Some(now_ms());
    }

    pub fn fail(&mut self, error: impl Into<String>) {
        self.state = TurnState::Failed;
        self.error = Some(error.into());
        self.completed_at_ms = Some(now_ms());
    }

    pub fn pause(&mut self) {
        self.state = TurnState::Paused;
    }

    pub fn wait_for_approval(&mut self, action_id: impl Into<String>) {
        self.state = TurnState::WaitingForApproval;
        self.pending_action_id = Some(action_id.into());
    }

    pub fn resume_from_approval(&mut self) {
        self.state = TurnState::Running;
    }

    pub fn add_step(&mut self, step_id: impl Into<String>) {
        self.step_ids.push(step_id.into());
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
    fn turn_lifecycle() {
        let mut turn = Turn::new("sess-1", "desktop-agent", "Open Notepad");
        assert_eq!(turn.state, TurnState::Created);
        turn.start();
        assert_eq!(turn.state, TurnState::Running);
        turn.add_step("step-1");
        turn.complete();
        assert_eq!(turn.state, TurnState::Completed);
        assert!(turn.completed_at_ms.is_some());
    }
}
