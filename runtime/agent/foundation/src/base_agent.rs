//! BaseAgent lifecycle + task-graph runner (PR #3 port).

use crate::capability_adapter::CapabilityAdapter;
use crate::events::{Event, EventBus};
use crate::lifecycle::{AgentLifecycleCoordinator, AgentState};
use crate::memory_store::{MemoryError, MemoryStore};
use crate::task_executor::TaskExecutor;
use crate::task_graph::{TaskGraph, TaskState};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct AgentIdentity {
    pub agent_id: String,
    pub run_id: String,
    pub goal_id: String,
}

pub struct BaseAgent {
    pub identity: AgentIdentity,
    pub lifecycle: AgentLifecycleCoordinator,
    event_bus: Option<EventBus>,
    publisher: Option<String>,
    memory_store: Option<Arc<MemoryStore>>,
}

impl BaseAgent {
    pub fn new(
        goal_id: impl Into<String>,
        agent_id: Option<String>,
        run_id: Option<String>,
        event_bus: Option<EventBus>,
        publisher: Option<String>,
        memory_store: Option<Arc<MemoryStore>>,
    ) -> Result<Self, String> {
        let goal_id = goal_id.into();
        if goal_id.is_empty() {
            return Err("goal_id is required.".into());
        }
        if event_bus.is_some() && publisher.as_ref().map(|p| p.is_empty()).unwrap_or(true) {
            return Err("publisher is required when event_bus is provided.".into());
        }
        Ok(Self {
            identity: AgentIdentity {
                agent_id: agent_id.unwrap_or_else(|| Uuid::now_v7().to_string()),
                run_id: run_id.unwrap_or_else(|| Uuid::now_v7().to_string()),
                goal_id,
            },
            lifecycle: AgentLifecycleCoordinator::new(),
            event_bus,
            publisher,
            memory_store,
        })
    }

    pub fn agent_id(&self) -> &str {
        &self.identity.agent_id
    }
    pub fn run_id(&self) -> &str {
        &self.identity.run_id
    }
    pub fn goal_id(&self) -> &str {
        &self.identity.goal_id
    }
    pub fn state(&self) -> AgentState {
        self.lifecycle.state()
    }

    fn publish(&self, event_type: &str, payload: Value) {
        let Some(bus) = &self.event_bus else {
            return;
        };
        let publisher = self
            .publisher
            .as_ref()
            .expect("Agent event publisher is not configured.");
        bus.publish(Event {
            event_type: event_type.into(),
            payload,
            publisher: publisher.clone(),
            aggregate_id: self.agent_id().into(),
        });
    }

    pub fn initialize(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(
                AgentState::Initializing,
                "Agent initialization started.",
                correlation_id,
            )
            .map_err(|e| e.0)?;
        self.lifecycle
            .transition(
                AgentState::Idle,
                "Agent initialization completed.",
                correlation_id,
            )
            .map_err(|e| e.0)?;
        self.publish(
            "org.cognyx.agent.started",
            json!({
                "agent_id": self.agent_id(),
                "run_id": self.run_id(),
                "goal_id": self.goal_id(),
            }),
        );
        Ok(())
    }

    pub fn start_planning(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(AgentState::Planning, "Agent planning started.", correlation_id)
            .map_err(|e| e.0)?;
        Ok(())
    }

    pub fn begin_reasoning(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(AgentState::Reasoning, "Agent reasoning started.", correlation_id)
            .map_err(|e| e.0)?;
        Ok(())
    }

    pub fn begin_execution(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(AgentState::Executing, "Agent execution started.", correlation_id)
            .map_err(|e| e.0)?;
        Ok(())
    }

    pub fn begin_observation(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(
                AgentState::Observing,
                "Agent observation started.",
                correlation_id,
            )
            .map_err(|e| e.0)?;
        Ok(())
    }

    pub fn return_to_idle(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(
                AgentState::Idle,
                "Agent observation completed.",
                correlation_id,
            )
            .map_err(|e| e.0)?;
        Ok(())
    }

    pub fn complete(&self, correlation_id: &str) -> Result<(), String> {
        self.lifecycle
            .transition(
                AgentState::Completed,
                "Agent completed successfully.",
                correlation_id,
            )
            .map_err(|e| e.0)?;
        self.publish(
            "org.cognyx.agent.finished",
            json!({
                "agent_id": self.agent_id(),
                "run_id": self.run_id(),
                "outcome": "completed",
            }),
        );
        Ok(())
    }

    pub fn fail(&self, correlation_id: &str, reason: &str) -> Result<(), String> {
        self.lifecycle
            .transition(AgentState::Failed, reason, correlation_id)
            .map_err(|e| e.0)?;
        self.publish(
            "org.cognyx.agent.finished",
            json!({
                "agent_id": self.agent_id(),
                "run_id": self.run_id(),
                "outcome": "failed",
            }),
        );
        Ok(())
    }

    pub fn recall_previous_run(&self) -> Option<Value> {
        let store = self.memory_store.as_ref()?;
        match store.get(self.agent_id()) {
            Ok(v) if v.is_object() => Some(v),
            Ok(_) => None,
            Err(MemoryError { .. }) => None,
        }
    }

    pub fn run_task_graph(
        &self,
        graph: &TaskGraph,
        adapter: &CapabilityAdapter,
        skip_completed_from_history: bool,
    ) -> Result<(), String> {
        let correlation_id = self.run_id().to_string();
        self.start_planning(&correlation_id)?;
        self.begin_reasoning(&correlation_id)?;
        self.begin_execution(&correlation_id)?;

        if skip_completed_from_history {
            if let Some(previous) = self.recall_previous_run() {
                if let Some(ids) = previous.get("completed_task_ids").and_then(|v| v.as_array()) {
                    let completed: std::collections::HashSet<&str> = ids
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect();
                    for task in graph.tasks() {
                        if completed.contains(task.task_id.as_str()) {
                            let _ = graph.transition(&task.task_id, TaskState::Completed);
                        }
                    }
                }
            }
        }

        TaskExecutor::new(graph, |task| adapter.run(task)).run_all();

        let failed: Vec<String> = graph
            .tasks()
            .into_iter()
            .filter(|t| t.state == TaskState::Failed)
            .map(|t| t.task_id)
            .collect();
        if !failed.is_empty() {
            self.fail(
                &correlation_id,
                &format!("Tasks failed: {}", failed.join(", ")),
            )?;
            return Ok(());
        }

        self.begin_observation(&correlation_id)?;
        self.return_to_idle(&correlation_id)?;

        if let Some(store) = &self.memory_store {
            let completed_ids: Vec<Value> = graph
                .tasks()
                .into_iter()
                .filter(|t| t.state == TaskState::Completed)
                .map(|t| Value::String(t.task_id))
                .collect();
            let summary = json!({
                "completed_task_ids": completed_ids,
                "outcome": "completed",
            });
            store.set(self.run_id(), summary.clone());
            store.set(self.agent_id(), summary);
        }

        self.complete(&correlation_id)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem_read::FilesystemReadTool;
    use crate::ollama_provider::{JsonClient, OllamaProvider};
    use serde_json::json;

    #[test]
    fn agent_has_required_identity() {
        let agent = BaseAgent::new("goal-123", None, None, None, None, None).unwrap();
        assert!(!agent.agent_id().is_empty());
        assert!(!agent.run_id().is_empty());
        assert_eq!(agent.goal_id(), "goal-123");
        assert_eq!(agent.state(), AgentState::Created);
    }

    #[test]
    fn run_task_graph_completes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("n.txt"), "x").unwrap();
        let client: JsonClient = Box::new(|_, _, _, _| Ok(json!({"response": "ok", "done": true})));
        let provider = Arc::new(OllamaProvider::with_client("m", client));
        let read = Arc::new(FilesystemReadTool::new(dir.path(), None, None).unwrap());
        let adapter = CapabilityAdapter::new(provider, read);
        let agent = BaseAgent::new("g", None, None, None, None, None).unwrap();
        agent.initialize(agent.run_id()).unwrap();
        let g = TaskGraph::new();
        g.add_task(crate::task_graph::Task::new(
            "r",
            "filesystem.read",
            json!({"path": "n.txt"}),
            vec![FilesystemReadTool::CAPABILITY_ID.into()],
            vec![],
        ))
        .unwrap();
        agent.run_task_graph(&g, &adapter, false).unwrap();
        assert_eq!(agent.state(), AgentState::Completed);
    }
}
