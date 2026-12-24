//! Per-capability orchestrator (PR #3 port).

use crate::capability_adapter::CapabilityAdapter;
use crate::task_executor::TaskExecutor;
use crate::task_graph::{Task, TaskGraph};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct OrchestratorError(pub String);

pub struct Orchestrator {
    adapters: HashMap<String, Arc<CapabilityAdapter>>,
}

impl Orchestrator {
    pub fn new(adapters: HashMap<String, Arc<CapabilityAdapter>>) -> Self {
        Self { adapters }
    }

    fn resolve_set(
        &self,
        required: &HashSet<String>,
        context: &str,
    ) -> Result<Arc<CapabilityAdapter>, OrchestratorError> {
        if required.is_empty() {
            return Err(OrchestratorError(context.into()));
        }
        let mut resolved: Vec<Arc<CapabilityAdapter>> = Vec::new();
        let mut caps: Vec<_> = required.iter().collect();
        caps.sort();
        for capability in caps {
            let adapter = self.adapters.get(capability).ok_or_else(|| {
                OrchestratorError(format!(
                    "No adapter registered for required capability '{capability}'."
                ))
            })?;
            if !resolved.iter().any(|a| Arc::ptr_eq(a, adapter)) {
                resolved.push(adapter.clone());
            }
        }
        if resolved.len() > 1 {
            return Err(OrchestratorError(
                "Graph requires capabilities that resolve to multiple distinct adapters and cannot be handled by a single adapter.".into(),
            ));
        }
        Ok(resolved.into_iter().next().unwrap())
    }

    pub fn route(&self, graph: &TaskGraph) -> Result<Arc<CapabilityAdapter>, OrchestratorError> {
        let tasks = graph.tasks();
        if tasks.is_empty() {
            return Err(OrchestratorError(
                "Cannot route an empty task graph: no tasks are registered.".into(),
            ));
        }
        let mut required = HashSet::new();
        for task in &tasks {
            for c in &task.capabilities {
                required.insert(c.clone());
            }
        }
        if required.is_empty() {
            return Err(OrchestratorError(
                "Cannot route a graph whose tasks declare no capabilities.".into(),
            ));
        }
        self.resolve_set(
            &required,
            "Cannot route a graph whose tasks declare no capabilities.",
        )
    }

    pub fn dispatch(&self, task: &Task) -> Result<Arc<CapabilityAdapter>, OrchestratorError> {
        let required: HashSet<String> = task.capabilities.iter().cloned().collect();
        if required.is_empty() {
            return Err(OrchestratorError(format!(
                "Task '{}' declares no capabilities.",
                task.task_id
            )));
        }
        match self.resolve_set(&required, "") {
            Ok(a) => Ok(a),
            Err(e) if e.0.contains("multiple distinct") => Err(OrchestratorError(format!(
                "Task '{}' requires capabilities that resolve to multiple distinct adapters and cannot be handled by a single adapter.",
                task.task_id
            ))),
            Err(e) => Err(e),
        }
    }

    pub fn run_graph(&self, graph: &TaskGraph) {
        let mut executor = TaskExecutor::new(graph, |task| match self.dispatch(task) {
            Ok(adapter) => adapter.run(task),
            Err(_) => false,
        });
        executor.run_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem_read::FilesystemReadTool;
    use crate::filesystem_write::FilesystemWriteTool;
    use crate::ollama_provider::{JsonClient, OllamaProvider};
    use crate::task_graph::TaskState;
    use serde_json::json;

    #[test]
    fn per_task_dispatch_runs_heterogeneous_graph() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("in.txt"), "src").unwrap();
        let client: JsonClient = Box::new(|_, _, _, _| Ok(json!({"response": "ok", "done": true})));
        let provider = Arc::new(OllamaProvider::with_client("m", client));
        let read = Arc::new(FilesystemReadTool::new(dir.path(), None, None).unwrap());
        let write = Arc::new(FilesystemWriteTool::new(dir.path(), None, None).unwrap());
        let adapter = Arc::new(
            CapabilityAdapter::new(provider, read.clone()).with_write(write.clone()),
        );
        let mut map = HashMap::new();
        map.insert(FilesystemReadTool::CAPABILITY_ID.into(), adapter.clone());
        map.insert(FilesystemWriteTool::CAPABILITY_ID.into(), adapter);
        let orch = Orchestrator::new(map);
        let g = TaskGraph::new();
        g.add_task(Task::new(
            "r",
            "filesystem.read",
            json!({"path": "in.txt"}),
            vec![FilesystemReadTool::CAPABILITY_ID.into()],
            vec![],
        ))
        .unwrap();
        g.add_task(Task::new(
            "w",
            "filesystem.write",
            json!({"path": "out.txt", "content": "dst"}),
            vec![FilesystemWriteTool::CAPABILITY_ID.into()],
            vec!["r".into()],
        ))
        .unwrap();
        orch.run_graph(&g);
        assert_eq!(g.task("r").unwrap().state, TaskState::Completed);
        assert_eq!(g.task("w").unwrap().state, TaskState::Completed);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "dst"
        );
    }
}
