//! Sequential task executor (PR #3 port).

use crate::task_graph::{Task, TaskGraph, TaskState};

pub struct TaskExecutor<'a, F>
where
    F: FnMut(&Task) -> bool,
{
    graph: &'a TaskGraph,
    run_task: F,
}

impl<'a, F> TaskExecutor<'a, F>
where
    F: FnMut(&Task) -> bool,
{
    pub fn new(graph: &'a TaskGraph, run_task: F) -> Self {
        Self { graph, run_task }
    }

    pub fn run_all(&mut self) {
        loop {
            let ready = self.graph.ready_tasks();
            if ready.is_empty() {
                return;
            }
            for task in ready {
                let _ = self.graph.transition(&task.task_id, TaskState::Ready);
                let _ = self.graph.transition(&task.task_id, TaskState::Running);
                // Capability failures return false; programming errors propagate.
                let success = (self.run_task)(&task);
                let target = if success {
                    TaskState::Completed
                } else {
                    TaskState::Failed
                };
                let _ = self.graph.transition(&task.task_id, target);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn runs_dependency_chain() {
        let g = TaskGraph::new();
        g.add_task(Task::new("a", "test", json!({}), vec![], vec![]))
            .unwrap();
        g.add_task(Task::new("b", "test", json!({}), vec![], vec!["a".into()]))
            .unwrap();
        let mut order = Vec::new();
        TaskExecutor::new(&g, |t| {
            order.push(t.task_id.clone());
            true
        })
        .run_all();
        assert_eq!(order, vec!["a", "b"]);
        assert_eq!(g.task("b").unwrap().state, TaskState::Completed);
    }

    #[test]
    fn failure_blocks_dependents() {
        let g = TaskGraph::new();
        g.add_task(Task::new("a", "test", json!({}), vec![], vec![]))
            .unwrap();
        g.add_task(Task::new("b", "test", json!({}), vec![], vec!["a".into()]))
            .unwrap();
        TaskExecutor::new(&g, |t| t.task_id != "a").run_all();
        assert_eq!(g.task("a").unwrap().state, TaskState::Failed);
        assert_eq!(g.task("b").unwrap().state, TaskState::Pending);
    }
}
