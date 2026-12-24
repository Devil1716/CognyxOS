//! Task graph structure and dependency resolution (PR #3 port).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct TaskError(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskPriority {
    Critical,
    High,
    Normal,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Pending,
    Ready,
    Running,
    Verifying,
    Completed,
    Retrying,
    Failed,
    Cancelled,
    RolledBack,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub task_id: String,
    pub kind: String,
    pub input: Value,
    pub capabilities: Vec<String>,
    pub priority: TaskPriority,
    pub dependencies: Vec<String>,
    pub state: TaskState,
}

impl Task {
    pub fn new(
        task_id: impl Into<String>,
        kind: impl Into<String>,
        input: Value,
        capabilities: Vec<String>,
        dependencies: Vec<String>,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            kind: kind.into(),
            input,
            capabilities,
            priority: TaskPriority::Normal,
            dependencies,
            state: TaskState::Pending,
        }
    }
}

pub struct TaskGraph {
    tasks: Mutex<HashMap<String, Task>>,
    order: Mutex<Vec<String>>,
}

impl Default for TaskGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskGraph {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
        }
    }

    pub fn add_task(&self, task: Task) -> Result<(), TaskError> {
        let mut tasks = self.tasks.lock().expect("task graph lock");
        if tasks.contains_key(&task.task_id) {
            return Err(TaskError(format!("Task already exists: {}", task.task_id)));
        }
        let id = task.task_id.clone();
        tasks.insert(id.clone(), task);
        self.order.lock().expect("task order lock").push(id);
        Ok(())
    }

    pub fn task(&self, task_id: &str) -> Result<Task, TaskError> {
        self.tasks
            .lock()
            .expect("task graph lock")
            .get(task_id)
            .cloned()
            .ok_or_else(|| TaskError(format!("Unknown task: {task_id}")))
    }

    pub fn tasks(&self) -> Vec<Task> {
        let tasks = self.tasks.lock().expect("task graph lock");
        let order = self.order.lock().expect("task order lock");
        order
            .iter()
            .filter_map(|id| tasks.get(id).cloned())
            .collect()
    }

    pub fn transition(&self, task_id: &str, target: TaskState) -> Result<Task, TaskError> {
        let mut tasks = self.tasks.lock().expect("task graph lock");
        let task = tasks
            .get_mut(task_id)
            .ok_or_else(|| TaskError(format!("Unknown task: {task_id}")))?;
        task.state = target;
        Ok(task.clone())
    }

    pub fn ready_tasks(&self) -> Vec<Task> {
        let tasks = self.tasks.lock().expect("task graph lock");
        let order = self.order.lock().expect("task order lock");
        let mut ready = Vec::new();
        for id in order.iter() {
            let Some(task) = tasks.get(id) else {
                continue;
            };
            if task.state != TaskState::Pending {
                continue;
            }
            let deps_ok = task.dependencies.iter().all(|dep| {
                tasks
                    .get(dep)
                    .map(|t| t.state == TaskState::Completed)
                    .unwrap_or(false)
            });
            if deps_ok {
                ready.push(task.clone());
            }
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn task_with_no_dependencies_is_immediately_ready() {
        let g = TaskGraph::new();
        g.add_task(Task::new("a", "test", json!({}), vec![], vec![]))
            .unwrap();
        assert_eq!(
            g.ready_tasks()
                .iter()
                .map(|t| t.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
    }

    #[test]
    fn task_becomes_ready_only_after_dependency_completes() {
        let g = TaskGraph::new();
        g.add_task(Task::new("a", "test", json!({}), vec![], vec![]))
            .unwrap();
        g.add_task(Task::new("b", "test", json!({}), vec![], vec!["a".into()]))
            .unwrap();
        assert_eq!(g.ready_tasks().len(), 1);
        g.transition("a", TaskState::Completed).unwrap();
        assert_eq!(g.ready_tasks()[0].task_id, "b");
    }
}
