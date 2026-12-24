//! Structured step planner → TaskGraph (PR #3 port).

use crate::task_graph::{Task, TaskGraph};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct PlannerError(pub String);

#[derive(Clone, Debug)]
pub struct Step {
    pub label: String,
    pub kind: String,
    pub capabilities: Vec<String>,
    pub input: Value,
    pub depends_on: Vec<String>,
}

impl Step {
    pub fn new(
        label: impl Into<String>,
        kind: impl Into<String>,
        capabilities: Vec<String>,
        input: Value,
        depends_on: Vec<String>,
    ) -> Self {
        Self {
            label: label.into(),
            kind: kind.into(),
            capabilities,
            input,
            depends_on,
        }
    }
}

pub struct Planner;

impl Default for Planner {
    fn default() -> Self {
        Self
    }
}

impl Planner {
    pub fn new() -> Self {
        Self
    }

    pub fn build_graph(
        &self,
        steps: &[Step],
        available_capabilities: &HashSet<String>,
    ) -> Result<TaskGraph, PlannerError> {
        let labels: Vec<&str> = steps.iter().map(|s| s.label.as_str()).collect();
        let mut seen = HashSet::new();
        let mut duplicates = Vec::new();
        for label in &labels {
            if !seen.insert(*label) {
                duplicates.push((*label).to_string());
            }
        }
        duplicates.sort();
        duplicates.dedup();
        if !duplicates.is_empty() {
            return Err(PlannerError(format!(
                "Duplicate step labels are not allowed: {}",
                duplicates
                    .iter()
                    .map(|d| format!("'{d}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }

        let by_label: HashMap<&str, &Step> =
            steps.iter().map(|s| (s.label.as_str(), s)).collect();

        let mut missing: Vec<String> = steps
            .iter()
            .flat_map(|s| s.capabilities.iter())
            .filter(|c| !available_capabilities.contains(*c))
            .cloned()
            .collect();
        missing.sort();
        missing.dedup();
        if !missing.is_empty() {
            return Err(PlannerError(format!(
                "Capabilities not available to the planner: {}",
                missing
                    .iter()
                    .map(|c| format!("'{c}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }

        let mut unknown: Vec<String> = steps
            .iter()
            .flat_map(|s| s.depends_on.iter())
            .filter(|d| !by_label.contains_key(d.as_str()))
            .cloned()
            .collect();
        unknown.sort();
        unknown.dedup();
        if !unknown.is_empty() {
            return Err(PlannerError(format!(
                "Steps depend on labels that are not present: {}",
                unknown
                    .iter()
                    .map(|d| format!("'{d}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }

        Self::assert_acyclic(steps, &by_label)?;

        let graph = TaskGraph::new();
        for step in steps {
            graph
                .add_task(Task::new(
                    step.label.clone(),
                    step.kind.clone(),
                    step.input.clone(),
                    step.capabilities.clone(),
                    step.depends_on.clone(),
                ))
                .map_err(|e| PlannerError(e.0))?;
        }
        Ok(graph)
    }

    fn assert_acyclic(
        steps: &[Step],
        by_label: &HashMap<&str, &Step>,
    ) -> Result<(), PlannerError> {
        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();

        fn visit(
            label: &str,
            by_label: &HashMap<&str, &Step>,
            visiting: &mut HashSet<String>,
            visited: &mut HashSet<String>,
        ) -> Result<(), PlannerError> {
            if visited.contains(label) {
                return Ok(());
            }
            if !visiting.insert(label.to_string()) {
                return Err(PlannerError(format!(
                    "Circular dependency detected involving step '{label}'."
                )));
            }
            if let Some(step) = by_label.get(label) {
                for dep in &step.depends_on {
                    visit(dep, by_label, visiting, visited)?;
                }
            }
            visiting.remove(label);
            visited.insert(label.to_string());
            Ok(())
        }

        for step in steps {
            visit(
                &step.label,
                by_label,
                &mut visiting,
                &mut visited,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_graph::TaskState;
    use serde_json::json;

    const CAP_READ: &str = "org.cognyx.filesystem.read";

    #[test]
    fn linear_chain_starts_with_first_step_ready() {
        let steps = vec![
            Step::new(
                "one",
                "filesystem.read",
                vec![CAP_READ.into()],
                json!({"path": "a.txt"}),
                vec![],
            ),
            Step::new(
                "two",
                "filesystem.read",
                vec![CAP_READ.into()],
                json!({"path": "b.txt"}),
                vec!["one".into()],
            ),
        ];
        let caps = HashSet::from([CAP_READ.to_string()]);
        let graph = Planner::new().build_graph(&steps, &caps).unwrap();
        let ready = graph.ready_tasks();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].task_id, "one");
        assert_eq!(ready[0].state, TaskState::Pending);
    }

    #[test]
    fn rejects_cycles() {
        let steps = vec![
            Step::new("a", "filesystem.read", vec![CAP_READ.into()], json!({}), vec!["b".into()]),
            Step::new("b", "filesystem.read", vec![CAP_READ.into()], json!({}), vec!["a".into()]),
        ];
        let caps = HashSet::from([CAP_READ.to_string()]);
        let err = Planner::new()
            .build_graph(&steps, &caps)
            .err()
            .expect("cycle should fail");
        assert!(err.0.contains("Circular"));
    }
}
