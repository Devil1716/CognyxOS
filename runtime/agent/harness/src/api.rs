//! External Harness API facade.

use crate::approval_manager::SharedApprovalManager;
use crate::harness::CognyxHarness;
use crate::session::{Session, SessionState};
use crate::strategy::ExecutionStrategy;
use crate::trajectory::TrajectoryEvent;
use crate::turn::TurnState;
use crate::world_state::WorldState;
use cognyx_agent_core::{ApprovalState, PendingAction, PermissionContext};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionHandle {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnHandle {
    pub turn_id: String,
    pub session_id: String,
    pub objective: String,
    pub pending_action_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session: Session,
    pub trajectory_count: usize,
    pub world_state_summary: String,
    pub pending_approvals: usize,
}

pub struct HarnessApi {
    harness: Arc<CognyxHarness>,
    approvals: SharedApprovalManager,
}

impl HarnessApi {
    pub fn new(harness: Arc<CognyxHarness>, approvals: SharedApprovalManager) -> Self {
        Self { harness, approvals }
    }

    pub fn create_session(&self, agent_id: &str) -> Result<SessionHandle, String> {
        if self.harness.get_agent(agent_id).is_none() {
            return Err(format!("agent '{agent_id}' not registered"));
        }
        let session = self.harness.create_session(agent_id);
        Ok(SessionHandle {
            session_id: session.session_id,
            agent_id: agent_id.to_string(),
        })
    }

    pub async fn send_task(
        &self,
        session_id: &str,
        objective: &str,
        _strategy: ExecutionStrategy,
        permission_context: PermissionContext,
    ) -> Result<TurnHandle, String> {
        let session = self
            .harness
            .sessions
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        let _tools = self.harness.tools().ok_or("gateway not configured")?;
        let result = self
            .harness
            .execute_agent_turn(session_id, &session.agent_id, objective, None, permission_context)
            .await;
        if !result.success {
            if let Some(pending) = result.pending {
                return Ok(TurnHandle {
                    turn_id: result.turn.turn_id,
                    session_id: session_id.to_string(),
                    objective: objective.to_string(),
                    pending_action_id: Some(pending),
                });
            }
            if let Some(err) = result.error {
                return Err(err.to_string());
            }
        }
        Ok(TurnHandle {
            turn_id: result.turn.turn_id,
            session_id: session_id.to_string(),
            objective: objective.to_string(),
            pending_action_id: None,
        })
    }

    pub fn observe_session(&self, session_id: &str) -> Result<SessionSnapshot, String> {
        let session = self
            .harness
            .sessions
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        let trajectory_count = self
            .harness
            .trajectory_events(session_id)
            .map(|e| e.len())
            .unwrap_or(0);
        let ws = self
            .harness
            .world_states
            .get(session_id)
            .map(|e| e.summary(512))
            .unwrap_or_default();
        Ok(SessionSnapshot {
            session,
            trajectory_count,
            world_state_summary: ws,
            pending_approvals: self.approvals.list_pending().len(),
        })
    }

    pub fn inspect_trajectory(&self, session_id: &str) -> Result<Vec<TrajectoryEvent>, String> {
        self.harness.trajectory_events(session_id)
    }

    pub fn cancel_task(&self, turn_id: &str) -> Result<(), String> {
        if let Some(turn) = self.harness.sessions.get_turn(turn_id) {
            if turn.state == TurnState::Running
                || turn.state == TurnState::Created
                || turn.state == TurnState::WaitingForApproval
            {
                return Ok(());
            }
        }
        Err(format!("turn '{turn_id}' not cancellable"))
    }

    pub fn approve_pending_action(&self, action_id: &str) -> Result<PendingAction, String> {
        self.approvals.approve(action_id)
    }

    pub fn deny_pending_action(&self, action_id: &str) -> Result<(), String> {
        self.approvals.deny(action_id)?;
        if let Some(action) = self.approvals.get(action_id) {
            if let Some(turn) = self.harness.sessions.get_turn(&action.turn_id) {
                let mut failed = turn;
                failed.fail("approval denied");
                self.harness.sessions.finish_turn(&failed);
            }
        }
        Ok(())
    }

    pub async fn resume_pending_action(
        &self,
        action_id: &str,
    ) -> Result<crate::agent_loop::ExecuteTurnResult, String> {
        Ok(self.harness.resume_pending_action(action_id).await)
    }

    pub fn list_pending_approvals(&self) -> Vec<PendingAction> {
        self.approvals.list_pending()
    }

    /// Legacy alias — prefer `approve_pending_action`.
    pub fn approve_action(&self, action_id: &str) -> Result<(), String> {
        self.approve_pending_action(action_id).map(|_| ())
    }

    pub fn resume_session(&self, session_id: &str) -> Result<Session, String> {
        let session = self.harness.sessions.resume(session_id)?;
        if session.state == SessionState::Active {
            self.harness
                .world_states
                .entry(session_id.to_string())
                .or_insert_with(WorldState::new);
        }
        Ok(session)
    }

    pub fn world_state(&self, session_id: &str) -> Option<WorldState> {
        self.harness
            .world_states
            .get(session_id)
            .map(|e| e.clone())
    }

    pub fn set_world_state(&self, session_id: &str, state: WorldState) {
        self.harness
            .world_states
            .insert(session_id.to_string(), state);
    }

    pub fn harness(&self) -> Arc<CognyxHarness> {
        Arc::clone(&self.harness)
    }

    pub fn approvals(&self) -> SharedApprovalManager {
        Arc::clone(&self.approvals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognyx_execution::RuntimeRegistry;
    use cognyx_gateway::CapabilityGateway;

    #[test]
    fn cli_roundtrip_create_inspect() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = CognyxHarness::open(dir.path()).unwrap();
        let registry = Arc::new(RuntimeRegistry::new());
        let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
            registry,
            dir.path(),
        ));
        h = h.with_gateway(gateway);
        let h = Arc::new(h);
        let api = h.api();
        let handle = api.create_session("filesystem-agent").unwrap();
        let snap = api.observe_session(&handle.session_id).unwrap();
        assert_eq!(snap.session.agent_id, "filesystem-agent");
        assert!(snap.trajectory_count >= 1);
        let traj = api.inspect_trajectory(&handle.session_id).unwrap();
        assert!(traj.iter().any(|e| e.event_type == "session.created"));
    }
}
