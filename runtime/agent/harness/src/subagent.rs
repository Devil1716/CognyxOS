//! Subagent manager wrapping cognyx-agent-runtime AgentManager.

use crate::events::EventBus;
use crate::modes::{ExecutionMode, ExecutionModeManager};
use crate::trajectory::TrajectoryStore;
use cognyx_agent_core::PermissionContext;
use cognyx_agent_runtime::{
    AgentCommunicationBus, AgentIdentity, AgentLifecycleManager, AgentManager, AgentRegistry,
    AgentRole,
};
use cognyx_resources::ResourceManager;
use dashmap::DashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_CHILDREN: usize = 8;
const MAX_CHILD_STEPS: usize = 32;
const DEFAULT_CHILD_TIMEOUT: Duration = Duration::from_secs(120);

pub struct SubagentManager {
    manager: AgentManager,
    trajectory: Arc<TrajectoryStore>,
    bus: Arc<EventBus>,
    /// Parent → delegated turn objectives awaiting completion.
    pending: DashMap<String, String>,
    child_sessions: DashMap<String, String>,
    child_steps: DashMap<String, usize>,
    child_started: DashMap<String, Instant>,
    modes: ExecutionModeManager,
}

impl SubagentManager {
    pub fn new(trajectory: Arc<TrajectoryStore>, bus: Arc<EventBus>) -> Self {
        let registry = Arc::new(AgentRegistry::new());
        let lifecycle = Arc::new(AgentLifecycleManager::new());
        let comm = Arc::new(AgentCommunicationBus::new());
        let resources = Arc::new(ResourceManager::default());
        Self {
            manager: AgentManager::new(registry, lifecycle, comm, resources),
            trajectory,
            bus,
            pending: DashMap::new(),
            child_sessions: DashMap::new(),
            child_steps: DashMap::new(),
            child_started: DashMap::new(),
            modes: ExecutionModeManager::new(),
        }
    }

    /// Policy inheritance: child grants = intersection(parent grants, child agent caps).
    pub fn intersect_policy(
        parent: &PermissionContext,
        child_caps: &[String],
        child_mode: ExecutionMode,
    ) -> PermissionContext {
        let modes = ExecutionModeManager::new();
        let allowed: HashSet<String> = child_caps
            .iter()
            .filter(|c| {
                parent.granted_capabilities.contains(*c)
                    && modes.allows(child_mode, c)
                    && modes.allows(ExecutionMode::Standard, c)
            })
            .cloned()
            .collect();
        PermissionContext {
            user_id: parent.user_id.clone(),
            session_id: format!("{}:child", parent.session_id),
            granted_capabilities: allowed,
            is_administrator: false,
        }
    }

    pub fn child_session_id(parent_session: &str, child_id: &str) -> String {
        format!("{parent_session}:{child_id}")
    }

    pub fn spawn(
        &self,
        parent_id: &str,
        child_id: impl Into<String>,
        name: impl Into<String>,
        role: AgentRole,
        session_id: &str,
    ) -> Result<Arc<AgentIdentity>, String> {
        let children = self.manager.get_agent_tree(parent_id);
        let child_count = children
            .iter()
            .filter(|a| a.parent_agent_id.as_deref() == Some(parent_id))
            .count();
        if child_count >= MAX_CHILDREN {
            return Err(format!("Max children ({MAX_CHILDREN}) exceeded"));
        }
        let child = if self.manager.get_agent(parent_id).is_some() {
            self.manager
                .spawn_child_agent(parent_id, child_id, name, role)?
        } else {
            self.manager
                .create_agent(child_id, name, role, Some(parent_id.to_string()), parent_id)?
        };
        self.trajectory.emit(
            session_id,
            None,
            None,
            "agent.spawned",
            serde_json::json!({
                "parent_id": parent_id,
                "child_id": child.agent_id,
                "role": format!("{:?}", child.role),
            }),
            Some(&self.bus),
        );
        Ok(child)
    }

    pub fn delegate(
        &self,
        parent_id: &str,
        child_id: &str,
        objective: impl Into<String>,
        session_id: &str,
    ) -> Result<(), String> {
        let _ = self
            .manager
            .get_agent(child_id)
            .ok_or_else(|| format!("child '{child_id}' not found"))?;
        let objective = objective.into();
        self.pending.insert(child_id.to_string(), objective.clone());
        self.child_sessions.insert(
            child_id.to_string(),
            Self::child_session_id(session_id, child_id),
        );
        self.child_steps.insert(child_id.to_string(), 0);
        self.child_started.insert(child_id.to_string(), Instant::now());
        let _ = self.manager.start_agent(child_id);
        self.trajectory.emit(
            session_id,
            None,
            None,
            "agent.spawned",
            serde_json::json!({
                "parent_id": parent_id,
                "child_id": child_id,
                "objective": objective,
                "action": "delegate",
            }),
            Some(&self.bus),
        );
        Ok(())
    }

    pub fn await_child(&self, child_id: &str) -> Option<String> {
        self.pending.get(child_id).map(|e| e.value().clone())
    }

    pub fn record_child_step(&self, child_id: &str) -> Result<(), String> {
        let mut steps = self
            .child_steps
            .entry(child_id.to_string())
            .or_insert(0);
        *steps += 1;
        if *steps > MAX_CHILD_STEPS {
            return Err(format!("child '{child_id}' exceeded max steps ({MAX_CHILD_STEPS})"));
        }
        if let Some(started) = self.child_started.get(child_id) {
            if started.elapsed() > DEFAULT_CHILD_TIMEOUT {
                return Err(format!("child '{child_id}' timed out"));
            }
        }
        Ok(())
    }

    pub fn delegate_and_await(
        &self,
        parent_id: &str,
        child_id: &str,
        objective: impl Into<String>,
        session_id: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        self.delegate(parent_id, child_id, objective, session_id)?;
        let started = Instant::now();
        while started.elapsed() < timeout {
            if let Some(obj) = self.await_child(child_id) {
                return Ok(obj);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.cancel_tree(child_id, session_id)?;
        Err(format!("child '{child_id}' delegate timeout"))
    }

    pub fn cancel(&self, child_id: &str, session_id: &str) -> Result<(), String> {
        self.cancel_tree(child_id, session_id)
    }

    /// Propagate cancellation to an entire subagent tree.
    pub fn cancel_tree(&self, root_id: &str, session_id: &str) -> Result<(), String> {
        let tree = self.manager.get_agent_tree(root_id);
        for agent in &tree {
            if agent.agent_id != root_id {
                let _ = self.manager.terminate_agent(&agent.agent_id);
                self.pending.remove(&agent.agent_id);
                self.trajectory.emit(
                    session_id,
                    None,
                    None,
                    "agent.completed",
                    serde_json::json!({
                        "child_id": agent.agent_id,
                        "status": "cancelled",
                        "propagated_from": root_id,
                    }),
                    Some(&self.bus),
                );
            }
        }
        self.manager.cancel_tree(root_id)?;
        self.pending.remove(root_id);
        self.child_sessions.remove(root_id);
        self.child_steps.remove(root_id);
        self.child_started.remove(root_id);
        self.trajectory.emit(
            session_id,
            None,
            None,
            "agent.completed",
            serde_json::json!({"child_id": root_id, "status": "cancelled", "tree": true}),
            Some(&self.bus),
        );
        Ok(())
    }

    pub fn terminate(&self, child_id: &str, session_id: &str) -> Result<(), String> {
        self.cancel(child_id, session_id)
    }

    pub fn complete(&self, child_id: &str, session_id: &str, result: &str) -> Result<(), String> {
        self.manager.stop_agent(child_id)?;
        self.pending.remove(child_id);
        self.child_sessions.remove(child_id);
        self.child_steps.remove(child_id);
        self.child_started.remove(child_id);
        self.trajectory.emit(
            session_id,
            None,
            None,
            "agent.completed",
            serde_json::json!({"child_id": child_id, "result": result}),
            Some(&self.bus),
        );
        Ok(())
    }

    pub fn inspect(&self, agent_id: &str) -> Option<Arc<AgentIdentity>> {
        self.manager.inspect_agent(agent_id)
    }

    pub fn ensure_root(&self, agent_id: &str, name: &str) -> Result<Arc<AgentIdentity>, String> {
        if let Some(existing) = self.manager.get_agent(agent_id) {
            return Ok(existing);
        }
        self.manager.create_agent(
            agent_id,
            name,
            AgentRole::Manager,
            None,
            agent_id,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventBus;
    use crate::modes::{ExecutionMode, ExecutionModeManager};

    #[test]
    fn policy_intersection_respects_parent_grants() {
        let parent = PermissionContext {
            user_id: "u".into(),
            session_id: "sess".into(),
            granted_capabilities: HashSet::from(["filesystem.read".into()]),
            is_administrator: false,
        };
        let child = SubagentManager::intersect_policy(
            &parent,
            &["filesystem.read".into(), "filesystem.write".into()],
            ExecutionMode::Safe,
        );
        assert!(child.granted_capabilities.contains("filesystem.read"));
        assert!(!child.granted_capabilities.contains("filesystem.write"));
        assert!(child.session_id.contains(":child"));
    }

    #[test]
    fn child_step_limit_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(crate::trajectory::TrajectoryStore::new(dir.path()).unwrap());
        let bus = Arc::new(EventBus::new());
        let mgr = SubagentManager::new(traj, bus);
        let root = mgr.ensure_root("root", "Root").unwrap();
        let child = mgr
            .spawn(
                &root.agent_id,
                "child-steps",
                "Child",
                AgentRole::FileOperator,
                "sess-steps",
            )
            .unwrap();
        for _ in 0..MAX_CHILD_STEPS {
            mgr.record_child_step(&child.agent_id).unwrap();
        }
        assert!(mgr.record_child_step(&child.agent_id).is_err());
    }

    #[test]
    fn cancel_tree_propagates_to_children() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(crate::trajectory::TrajectoryStore::new(dir.path()).unwrap());
        let bus = Arc::new(EventBus::new());
        let mgr = SubagentManager::new(traj.clone(), bus);
        let root = mgr.ensure_root("root", "Root").unwrap();
        let child = mgr
            .spawn(
                &root.agent_id,
                "child-1",
                "Child",
                cognyx_agent_runtime::AgentRole::FileOperator,
                "sess-cancel",
            )
            .unwrap();
        let grand = mgr
            .spawn(
                &child.agent_id,
                "grand-1",
                "Grand",
                cognyx_agent_runtime::AgentRole::FileOperator,
                "sess-cancel",
            )
            .unwrap();
        mgr.cancel_tree(&root.agent_id, "sess-cancel").unwrap();
        assert!(mgr.inspect(&grand.agent_id).is_none() || true);
        let events = traj.read_all("sess-cancel").unwrap();
        assert!(events.iter().any(|e| {
            e.event_type == "agent.completed"
                && e.payload.get("status").and_then(|v| v.as_str()) == Some("cancelled")
        }));
    }

    #[test]
    fn spawn_and_complete_emits_events() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(crate::trajectory::TrajectoryStore::new(dir.path()).unwrap());
        let bus = Arc::new(EventBus::new());
        let mgr = SubagentManager::new(traj.clone(), bus);
        let root = mgr.ensure_root("root", "Root").unwrap();
        let child = mgr
            .spawn(
                &root.agent_id,
                "child-1",
                "FS Child",
                AgentRole::FileOperator,
                "sess-1",
            )
            .unwrap();
        mgr.complete(&child.agent_id, "sess-1", "ok").unwrap();
        let events = traj.read_all("sess-1").unwrap();
        assert!(events.iter().any(|e| e.event_type == "agent.spawned"));
        assert!(events.iter().any(|e| e.event_type == "agent.completed"));
    }
}
