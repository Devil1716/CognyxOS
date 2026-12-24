//! Disk-backed approval manager with PendingAction lifecycle.

use crate::events::EventBus;
use crate::trajectory::TrajectoryStore;
use cognyx_agent_core::{
    args_hash, policy_fingerprint, redact_arguments, ApprovalState, PendingAction, TurnCheckpoint,
};
use cognyx_agent_core::PermissionContext;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct ApprovalManager {
    base_dir: PathBuf,
    actions: Mutex<HashMap<String, PendingAction>>,
    executed_ids: Mutex<HashSet<String>>,
    ttl_ms: u64,
    trajectory: Option<Arc<TrajectoryStore>>,
    bus: Option<Arc<EventBus>>,
}

impl ApprovalManager {
    pub fn open(base_dir: impl Into<PathBuf>, ttl_ms: u64) -> std::io::Result<Self> {
        let base_dir = base_dir.into();
        fs::create_dir_all(&base_dir)?;
        let mgr = Self {
            base_dir,
            actions: Mutex::new(HashMap::new()),
            executed_ids: Mutex::new(HashSet::new()),
            ttl_ms,
            trajectory: None,
            bus: None,
        };
        mgr.load_all()?;
        Ok(mgr)
    }

    pub fn with_observability(
        mut self,
        trajectory: Arc<TrajectoryStore>,
        bus: Arc<EventBus>,
    ) -> Self {
        self.trajectory = Some(trajectory);
        self.bus = Some(bus);
        self
    }

    pub fn create_pending_action(
        &self,
        session_id: &str,
        agent_id: &str,
        turn_id: &str,
        step_id: Option<&str>,
        tool_name: &str,
        capability_id: &str,
        arguments: &Value,
        execution_id: &str,
        execution_mode: &str,
        permission_context: &PermissionContext,
        checkpoint: TurnCheckpoint,
    ) -> PendingAction {
        let now = now_ms();
        let action_id = format!("act-{}", uuid::Uuid::now_v7());
        let action = PendingAction {
            action_id: action_id.clone(),
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            turn_id: turn_id.to_string(),
            step_id: step_id.map(str::to_string),
            tool_name: tool_name.to_string(),
            capability_id: capability_id.to_string(),
            validated_arguments: redact_arguments(arguments.clone()),
            execution_id: execution_id.to_string(),
            execution_mode: execution_mode.to_string(),
            policy_fingerprint: policy_fingerprint(
                execution_mode,
                &permission_context.granted_capabilities,
            ),
            created_at_ms: now,
            expires_at_ms: now + self.ttl_ms,
            approval_state: ApprovalState::Pending,
            trajectory_ref: None,
            checkpoint: Some(checkpoint),
        };
        self.persist_action(&action);
        self.actions
            .lock()
            .expect("approval lock")
            .insert(action_id.clone(), action.clone());
        self.emit(
            session_id,
            Some(turn_id),
            step_id,
            "approval.requested",
            json!({
                "action_id": action_id,
                "capability": capability_id,
                "execution_id": execution_id,
            }),
        );
        action
    }

    pub fn get(&self, action_id: &str) -> Option<PendingAction> {
        self.actions
            .lock()
            .expect("approval lock")
            .get(action_id)
            .cloned()
            .or_else(|| self.load_action(action_id))
    }

    pub fn list_pending(&self) -> Vec<PendingAction> {
        self.expire_stale();
        self.actions
            .lock()
            .expect("approval lock")
            .values()
            .filter(|a| a.approval_state == ApprovalState::Pending)
            .cloned()
            .collect()
    }

    pub fn approve(&self, action_id: &str) -> Result<PendingAction, String> {
        self.transition(action_id, ApprovalState::Approved, "approval.approved")?;
        self.get(action_id).ok_or_else(|| "action missing".into())
    }

    pub fn deny(&self, action_id: &str) -> Result<(), String> {
        self.transition(action_id, ApprovalState::Denied, "approval.denied")
    }

    pub fn cancel(&self, action_id: &str) -> Result<(), String> {
        self.transition(action_id, ApprovalState::Cancelled, "approval.cancelled")
    }

    pub fn mark_executed(&self, action_id: &str) -> Result<(), String> {
        let action = self.get(action_id).ok_or_else(|| "action not found".to_string())?;
        if action.approval_state != ApprovalState::Approved {
            return Err(format!(
                "cannot execute from state {:?}",
                action.approval_state
            ));
        }
        self.transition(action_id, ApprovalState::Executed, "approval.resumed")?;
        self.executed_ids
            .lock()
            .expect("executed lock")
            .insert(action.execution_id.clone());
        self.persist_executed_ids();
        Ok(())
    }

    pub fn is_execution_completed(&self, execution_id: &str) -> bool {
        self.executed_ids
            .lock()
            .expect("executed lock")
            .contains(execution_id)
    }

    pub fn expire_stale(&self) {
        let now = now_ms();
        let stale: Vec<String> = self
            .actions
            .lock()
            .expect("approval lock")
            .iter()
            .filter(|(_, a)| {
                a.approval_state == ApprovalState::Pending && a.expires_at_ms <= now
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            let _ = self.transition(&id, ApprovalState::Expired, "approval.expired");
        }
    }

    pub fn validate_for_resume(
        &self,
        action: &PendingAction,
        current_mode: &str,
        current_fingerprint: &str,
    ) -> Result<(), String> {
        if action.approval_state != ApprovalState::Approved {
            return Err(format!(
                "approval state {:?} cannot resume",
                action.approval_state
            ));
        }
        if now_ms() > action.expires_at_ms {
            return Err("APPROVAL_EXPIRED".into());
        }
        if action.execution_mode != current_mode {
            return Err("execution mode changed after approval".into());
        }
        if action.policy_fingerprint != current_fingerprint {
            return Err("policy changed after approval".into());
        }
        if self.is_execution_completed(&action.execution_id) {
            return Err("execution already completed".into());
        }
        Ok(())
    }

    fn transition(
        &self,
        action_id: &str,
        next: ApprovalState,
        event_type: &str,
    ) -> Result<(), String> {
        let mut actions = self.actions.lock().expect("approval lock");
        let action = actions
            .get_mut(action_id)
            .ok_or_else(|| format!("action '{action_id}' not found"))?;
        if !action.approval_state.can_transition_to(next) {
            return Err(format!(
                "invalid transition {:?} -> {:?}",
                action.approval_state, next
            ));
        }
        action.approval_state = next;
        let snapshot = action.clone();
        drop(actions);
        self.persist_action(&snapshot);
        self.emit(
            &snapshot.session_id,
            Some(&snapshot.turn_id),
            snapshot.step_id.as_deref(),
            event_type,
            json!({"action_id": action_id, "state": format!("{:?}", snapshot.approval_state)}),
        );
        Ok(())
    }

    fn persist_action(&self, action: &PendingAction) {
        let path = self.base_dir.join(format!("{}.json", action.action_id));
        if let Ok(body) = serde_json::to_string_pretty(action) {
            let _ = fs::write(path, body);
        }
        self.actions
            .lock()
            .expect("approval lock")
            .insert(action.action_id.clone(), action.clone());
    }

    fn load_action(&self, action_id: &str) -> Option<PendingAction> {
        let path = self.base_dir.join(format!("{action_id}.json"));
        let content = fs::read_to_string(path).ok()?;
        let action: PendingAction = serde_json::from_str(&content).ok()?;
        self.actions
            .lock()
            .expect("approval lock")
            .insert(action_id.to_string(), action.clone());
        Some(action)
    }

    fn load_all(&self) -> std::io::Result<()> {
        if !self.base_dir.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&self.base_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                if let Ok(content) = fs::read_to_string(entry.path()) {
                    if let Ok(action) = serde_json::from_str::<PendingAction>(&content) {
                        self.actions
                            .lock()
                            .expect("approval lock")
                            .insert(action.action_id.clone(), action);
                    }
                }
            }
        }
        if let Ok(content) = fs::read_to_string(self.base_dir.join("executed_ids.json")) {
            if let Ok(ids) = serde_json::from_str::<HashSet<String>>(&content) {
                *self.executed_ids.lock().expect("executed lock") = ids;
            }
        }
        Ok(())
    }

    fn persist_executed_ids(&self) {
        let ids = self.executed_ids.lock().expect("executed lock").clone();
        if let Ok(body) = serde_json::to_string(&ids) {
            let _ = fs::write(self.base_dir.join("executed_ids.json"), body);
        }
    }

    fn emit(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        event_type: &str,
        payload: Value,
    ) {
        if let Some(traj) = &self.trajectory {
            traj.emit(session_id, turn_id, step_id, event_type, payload, self.bus.as_deref());
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }
}

pub type SharedApprovalManager = Arc<ApprovalManager>;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn pending_approve_execute_flow() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = ApprovalManager::open(dir.path(), 60_000).unwrap();
        let ctx = PermissionContext {
            user_id: "u".into(),
            session_id: "s".into(),
            granted_capabilities: HashSet::from(["filesystem.delete".into()]),
            is_administrator: false,
        };
        let action = mgr.create_pending_action(
            "s",
            "a",
            "t",
            None,
            "filesystem.delete",
            "filesystem.delete",
            &json!({"path": "x"}),
            "exec-1",
            "Standard",
            &ctx,
            TurnCheckpoint::default(),
        );
        assert_eq!(action.approval_state, ApprovalState::Pending);
        mgr.approve(&action.action_id).unwrap();
        mgr.validate_for_resume(
            &mgr.get(&action.action_id).unwrap(),
            "Standard",
            &action.policy_fingerprint,
        )
        .unwrap();
        mgr.mark_executed(&action.action_id).unwrap();
        assert!(mgr.is_execution_completed("exec-1"));
        assert!(mgr.mark_executed(&action.action_id).is_err());
    }

    #[test]
    fn denied_cannot_execute() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = ApprovalManager::open(dir.path(), 60_000).unwrap();
        let ctx = PermissionContext {
            user_id: "u".into(),
            session_id: "s".into(),
            granted_capabilities: HashSet::new(),
            is_administrator: false,
        };
        let action = mgr.create_pending_action(
            "s",
            "a",
            "t",
            None,
            "camera.capture",
            "camera.capture",
            &json!({}),
            "exec-2",
            "Standard",
            &ctx,
            TurnCheckpoint::default(),
        );
        mgr.deny(&action.action_id).unwrap();
        assert!(mgr.approve(&action.action_id).is_err());
    }
}
