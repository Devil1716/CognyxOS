//! Agent lifecycle coordination (PR #3 port).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct AgentLifecycleError(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentState {
    Created,
    Initializing,
    Idle,
    Planning,
    Waiting,
    Executing,
    Observing,
    Reasoning,
    Paused,
    Recovering,
    Completed,
    Failed,
    Shutdown,
}

impl AgentState {
    fn as_label(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Initializing => "Initializing",
            Self::Idle => "Idle",
            Self::Planning => "Planning",
            Self::Waiting => "Waiting",
            Self::Executing => "Executing",
            Self::Observing => "Observing",
            Self::Reasoning => "Reasoning",
            Self::Paused => "Paused",
            Self::Recovering => "Recovering",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Shutdown => "Shutdown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentLifecycleRecord {
    pub previous: AgentState,
    pub current: AgentState,
    pub reason: String,
    pub correlation_id: String,
    pub timestamp: String,
}

fn allowed_transitions() -> HashMap<AgentState, HashSet<AgentState>> {
    use AgentState::*;
    let mut m = HashMap::new();
    m.insert(Created, HashSet::from([Initializing]));
    m.insert(Initializing, HashSet::from([Idle, Failed]));
    m.insert(Idle, HashSet::from([Planning, Paused, Completed]));
    m.insert(Planning, HashSet::from([Reasoning, Waiting, Paused]));
    m.insert(Waiting, HashSet::from([Planning]));
    m.insert(Executing, HashSet::from([Observing, Waiting, Paused, Failed]));
    m.insert(Observing, HashSet::from([Idle]));
    m.insert(Reasoning, HashSet::from([Executing]));
    m.insert(Paused, HashSet::from([Recovering]));
    m.insert(Recovering, HashSet::from([Idle, Failed]));
    m.insert(Completed, HashSet::from([Shutdown]));
    m.insert(Failed, HashSet::from([Shutdown]));
    m.insert(Shutdown, HashSet::new());
    m
}

pub struct AgentLifecycleCoordinator {
    state: Mutex<AgentState>,
    history: Mutex<Vec<AgentLifecycleRecord>>,
    transitions: HashMap<AgentState, HashSet<AgentState>>,
    checkpoint: Option<Box<dyn Fn(&AgentLifecycleRecord) + Send + Sync>>,
}

impl Default for AgentLifecycleCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentLifecycleCoordinator {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(AgentState::Created),
            history: Mutex::new(Vec::new()),
            transitions: allowed_transitions(),
            checkpoint: None,
        }
    }

    pub fn with_checkpoint<F>(checkpoint: F) -> Self
    where
        F: Fn(&AgentLifecycleRecord) + Send + Sync + 'static,
    {
        let mut c = Self::new();
        c.checkpoint = Some(Box::new(checkpoint));
        c
    }

    pub fn state(&self) -> AgentState {
        *self.state.lock().expect("lifecycle lock")
    }

    pub fn history(&self) -> Vec<AgentLifecycleRecord> {
        self.history.lock().expect("lifecycle history").clone()
    }

    pub fn transition(
        &self,
        target: AgentState,
        reason: impl Into<String>,
        correlation_id: impl Into<String>,
    ) -> Result<AgentLifecycleRecord, AgentLifecycleError> {
        let reason = reason.into();
        let correlation_id = correlation_id.into();
        if reason.is_empty() {
            return Err(AgentLifecycleError(
                "Transition reason is required.".into(),
            ));
        }
        if correlation_id.is_empty() {
            return Err(AgentLifecycleError(
                "Correlation ID is required.".into(),
            ));
        }

        let mut state = self.state.lock().expect("lifecycle lock");
        let allowed = self
            .transitions
            .get(&*state)
            .cloned()
            .unwrap_or_default();
        if !allowed.contains(&target) {
            return Err(AgentLifecycleError(format!(
                "{} cannot transition to {}",
                state.as_label(),
                target.as_label()
            )));
        }

        let record = AgentLifecycleRecord {
            previous: *state,
            current: target,
            reason,
            correlation_id,
            timestamp: chrono_like_now(),
        };

        if let Some(cp) = &self.checkpoint {
            cp(&record);
        }

        *state = target;
        self.history
            .lock()
            .expect("lifecycle history")
            .push(record.clone());
        Ok(record)
    }

    pub fn cancel(
        &self,
        reason: impl Into<String>,
        correlation_id: impl Into<String>,
        shutdown: bool,
    ) -> Result<AgentLifecycleRecord, AgentLifecycleError> {
        let reason = reason.into();
        let correlation_id = correlation_id.into();
        let mut state = self.state.lock().expect("lifecycle lock");
        if matches!(
            *state,
            AgentState::Completed | AgentState::Failed | AgentState::Shutdown
        ) {
            return Err(AgentLifecycleError(format!(
                "Cannot cancel terminal state {}.",
                state.as_label()
            )));
        }

        let target = if shutdown {
            AgentState::Shutdown
        } else {
            AgentState::Paused
        };
        let record = AgentLifecycleRecord {
            previous: *state,
            current: target,
            reason,
            correlation_id,
            timestamp: chrono_like_now(),
        };
        if let Some(cp) = &self.checkpoint {
            cp(&record);
        }
        *state = target;
        self.history
            .lock()
            .expect("lifecycle history")
            .push(record.clone());
        Ok(record)
    }
}

fn chrono_like_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_state_is_created() {
        let c = AgentLifecycleCoordinator::new();
        assert_eq!(c.state(), AgentState::Created);
        assert!(c.history().is_empty());
    }

    #[test]
    fn valid_transition_records_metadata() {
        let c = AgentLifecycleCoordinator::new();
        let r = c
            .transition(AgentState::Initializing, "start", "c1")
            .unwrap();
        assert_eq!(r.previous, AgentState::Created);
        assert_eq!(r.current, AgentState::Initializing);
        assert_eq!(c.state(), AgentState::Initializing);
    }

    #[test]
    fn invalid_transition_errors() {
        let c = AgentLifecycleCoordinator::new();
        let err = c
            .transition(AgentState::Completed, "bad", "c1")
            .unwrap_err();
        assert!(err.0.contains("cannot transition"));
    }
}
