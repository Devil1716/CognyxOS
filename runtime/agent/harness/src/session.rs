//! Session manager with create/resume/pause/terminate/fork/inspect.

use crate::events::EventBus;
use crate::trajectory::TrajectoryStore;
use crate::turn::Turn;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionState {
    Active,
    Paused,
    Terminated,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub session_id: String,
    pub agent_id: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub state: SessionState,
    pub turn_ids: Vec<String>,
    pub metadata: HashMap<String, String>,
    pub forked_from: Option<String>,
}

pub struct SessionManager {
    sessions: Arc<DashMap<String, Session>>,
    turns: Arc<DashMap<String, Turn>>,
    base_dir: PathBuf,
    trajectory: Arc<TrajectoryStore>,
    bus: Arc<EventBus>,
}

impl SessionManager {
    pub fn new(
        base_dir: impl Into<PathBuf>,
        trajectory: Arc<TrajectoryStore>,
        bus: Arc<EventBus>,
    ) -> std::io::Result<Self> {
        let base_dir = base_dir.into();
        fs::create_dir_all(&base_dir)?;
        let mgr = Self {
            sessions: Arc::new(DashMap::new()),
            turns: Arc::new(DashMap::new()),
            base_dir,
            trajectory,
            bus,
        };
        mgr.load_all();
        Ok(mgr)
    }

    pub fn default_sessions_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
            PathBuf::from(local).join("CognyxOS").join("sessions")
        }
        #[cfg(not(target_os = "windows"))]
        {
            PathBuf::from("/var/lib/cognyxos/sessions")
        }
    }

    pub fn create(&self, agent_id: impl Into<String>) -> Session {
        let now = now_ms();
        let session = Session {
            session_id: format!("sess-{}", uuid::Uuid::now_v7()),
            agent_id: agent_id.into(),
            created_at_ms: now,
            updated_at_ms: now,
            state: SessionState::Active,
            turn_ids: vec![],
            metadata: HashMap::new(),
            forked_from: None,
        };
        self.persist(&session);
        self.trajectory.emit(
            &session.session_id,
            None,
            None,
            "session.created",
            serde_json::json!({"agent_id": session.agent_id}),
            Some(&self.bus),
        );
        self.sessions
            .insert(session.session_id.clone(), session.clone());
        session
    }

    pub fn resume(&self, session_id: &str) -> Result<Session, String> {
        let mut session = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        if session.state == SessionState::Terminated {
            return Err("cannot resume terminated session".into());
        }
        session.state = SessionState::Active;
        session.updated_at_ms = now_ms();
        self.persist(&session);
        self.sessions
            .insert(session.session_id.clone(), session.clone());
        self.trajectory.emit(
            &session.session_id,
            None,
            None,
            "session.resumed",
            serde_json::json!({}),
            Some(&self.bus),
        );
        Ok(session)
    }

    pub fn pause(&self, session_id: &str) -> Result<Session, String> {
        let mut session = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        session.state = SessionState::Paused;
        session.updated_at_ms = now_ms();
        self.persist(&session);
        self.sessions
            .insert(session.session_id.clone(), session.clone());
        self.trajectory.emit(
            &session.session_id,
            None,
            None,
            "session.paused",
            serde_json::json!({}),
            Some(&self.bus),
        );
        Ok(session)
    }

    pub fn terminate(&self, session_id: &str) -> Result<Session, String> {
        let mut session = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        session.state = SessionState::Terminated;
        session.updated_at_ms = now_ms();
        self.persist(&session);
        self.sessions
            .insert(session.session_id.clone(), session.clone());
        self.trajectory.emit(
            &session.session_id,
            None,
            None,
            "session.completed",
            serde_json::json!({"state": "terminated"}),
            Some(&self.bus),
        );
        Ok(session)
    }

    pub fn complete(&self, session_id: &str) -> Result<Session, String> {
        let mut session = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        session.state = SessionState::Completed;
        session.updated_at_ms = now_ms();
        self.persist(&session);
        self.sessions
            .insert(session.session_id.clone(), session.clone());
        self.trajectory.emit(
            &session.session_id,
            None,
            None,
            "session.completed",
            serde_json::json!({}),
            Some(&self.bus),
        );
        Ok(session)
    }

    pub fn inspect(&self, session_id: &str) -> Option<Session> {
        self.sessions
            .get(session_id)
            .map(|e| e.value().clone())
            .or_else(|| self.load_session(session_id))
    }

    /// Bind a session to an environment (Phase 17). Stored in session metadata.
    pub fn bind_environment(
        &self,
        session_id: &str,
        environment_id: &str,
    ) -> Result<Session, String> {
        let mut session = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        session
            .metadata
            .insert("environment_id".into(), environment_id.to_string());
        session.updated_at_ms = now_ms();
        self.persist(&session);
        self.sessions
            .insert(session.session_id.clone(), session.clone());
        self.trajectory.emit(
            &session.session_id,
            None,
            None,
            "session.environment_bound",
            serde_json::json!({"environment_id": environment_id}),
            Some(&self.bus),
        );
        Ok(session)
    }

    pub fn environment_id(&self, session_id: &str) -> Option<String> {
        self.inspect(session_id)
            .and_then(|s| s.metadata.get("environment_id").cloned())
    }

    /// Fork creates an independent session; original remains immutable.
    pub fn fork(&self, session_id: &str) -> Result<Session, String> {
        let original = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        let now = now_ms();
        let forked = Session {
            session_id: format!("sess-{}", uuid::Uuid::now_v7()),
            agent_id: original.agent_id.clone(),
            created_at_ms: now,
            updated_at_ms: now,
            state: SessionState::Active,
            turn_ids: original.turn_ids.clone(),
            metadata: original.metadata.clone(),
            forked_from: Some(original.session_id.clone()),
        };
        let _ = self
            .trajectory
            .copy_to(&original.session_id, &forked.session_id);
        self.persist(&forked);
        self.sessions
            .insert(forked.session_id.clone(), forked.clone());
        self.trajectory.emit(
            &forked.session_id,
            None,
            None,
            "session.created",
            serde_json::json!({"forked_from": session_id}),
            Some(&self.bus),
        );
        Ok(forked)
    }

    pub fn begin_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        objective: &str,
    ) -> Result<Turn, String> {
        let mut session = self
            .inspect(session_id)
            .ok_or_else(|| format!("session '{session_id}' not found"))?;
        let mut turn = Turn::new(session_id, agent_id, objective);
        turn.start();
        session.turn_ids.push(turn.turn_id.clone());
        session.updated_at_ms = now_ms();
        self.persist(&session);
        self.sessions.insert(session_id.to_string(), session);
        self.turns.insert(turn.turn_id.clone(), turn.clone());
        self.trajectory.emit(
            session_id,
            Some(&turn.turn_id),
            None,
            "turn.started",
            serde_json::json!({"objective": objective}),
            Some(&self.bus),
        );
        Ok(turn)
    }

    pub fn checkpoint_turn(&self, turn: &Turn) {
        self.turns.insert(turn.turn_id.clone(), turn.clone());
    }

    pub fn finish_turn(&self, turn: &Turn) {
        self.turns.insert(turn.turn_id.clone(), turn.clone());
        let event = match turn.state {
            crate::turn::TurnState::Completed => "turn.completed",
            crate::turn::TurnState::Failed | crate::turn::TurnState::Cancelled => "turn.failed",
            crate::turn::TurnState::WaitingForApproval | crate::turn::TurnState::Paused => {
                "turn.paused"
            }
            _ => "turn.updated",
        };
        self.trajectory.emit(
            &turn.session_id,
            Some(&turn.turn_id),
            None,
            event,
            serde_json::json!({"state": format!("{:?}", turn.state), "error": turn.error}),
            Some(&self.bus),
        );
    }

    pub fn get_turn(&self, turn_id: &str) -> Option<Turn> {
        self.turns.get(turn_id).map(|e| e.value().clone())
    }

    pub fn trajectory(&self) -> Arc<TrajectoryStore> {
        Arc::clone(&self.trajectory)
    }

    fn persist(&self, session: &Session) {
        let path = self.base_dir.join(format!("{}.json", session.session_id));
        if let Ok(json) = serde_json::to_string_pretty(session) {
            let _ = fs::write(path, json);
        }
    }

    fn load_session(&self, session_id: &str) -> Option<Session> {
        let path = self.base_dir.join(format!("{session_id}.json"));
        let content = fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }

    fn load_all(&self) {
        if let Ok(entries) = fs::read_dir(&self.base_dir) {
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                    if let Ok(content) = fs::read_to_string(entry.path()) {
                        if let Ok(session) = serde_json::from_str::<Session>(&content) {
                            self.sessions.insert(session.session_id.clone(), session);
                        }
                    }
                }
            }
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
    fn create_persist_resume_fork() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(TrajectoryStore::new(dir.path().join("traj")).unwrap());
        let bus = Arc::new(EventBus::new());
        let mgr = SessionManager::new(dir.path().join("sess"), traj, bus).unwrap();
        let session = mgr.create("desktop-agent");
        let sid = session.session_id.clone();
        mgr.pause(&sid).unwrap();
        let resumed = mgr.resume(&sid).unwrap();
        assert_eq!(resumed.state, SessionState::Active);
        let forked = mgr.fork(&sid).unwrap();
        assert_ne!(forked.session_id, sid);
        assert_eq!(forked.forked_from.as_deref(), Some(sid.as_str()));
        assert!(mgr.inspect(&sid).is_some());
    }
}
