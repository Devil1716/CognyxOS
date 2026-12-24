//! Bridge from AgentKernel into structured foundation steps via Harness ToolRuntime.
//!
//! All filesystem operations go through CapabilityGateway — never direct tool execution.

use cognyx_agent_core::PermissionContext;
use cognyx_agent_foundation::{BaseAgent, Planner, Step, TaskExecutor, TaskState};
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::{ToolCall, ToolRuntime};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug)]
pub struct FoundationRunResult {
    pub agent_state: String,
    pub completed_task_ids: Vec<String>,
    pub failed_task_ids: Vec<String>,
}

fn grants() -> HashSet<String> {
    HashSet::from([
        "filesystem.read".into(),
        "filesystem.write".into(),
        "filesystem.create".into(),
        "filesystem.list".into(),
    ])
}

/// Execute a structured step list through ToolRuntime → CapabilityGateway.
///
/// Natural-language planning continues to use IntentEngine + AgentPlanner (Phase 13).
pub fn run_structured_steps(
    goal_id: &str,
    steps: &[Step],
    allowed_root: impl AsRef<Path>,
    _model_client: Option<cognyx_agent_foundation::JsonClient>,
) -> Result<FoundationRunResult, String> {
    let root: PathBuf = allowed_root.as_ref().to_path_buf();
    let mut available = HashSet::new();
    available.insert("org.cognyx.filesystem.read".to_string());
    available.insert("org.cognyx.filesystem.write".to_string());
    available.insert("filesystem.read".to_string());
    available.insert("filesystem.write".to_string());
    available.insert("chat".to_string());

    let graph = Planner::new()
        .build_graph(steps, &available)
        .map_err(|e| e.0)?;

    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        &root,
    ));
    let tools = ToolRuntime::new(gateway);

    let memory_agent = BaseAgent::new(goal_id, None, None, None, None, None)?;
    memory_agent.initialize(memory_agent.run_id())?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    TaskExecutor::new(&graph, |task| {
        let capability = task
            .capabilities
            .first()
            .cloned()
            .unwrap_or_else(|| task.kind.clone());

        if capability == "chat" || capability == "model.inference" {
            return true;
        }

        let result = rt.block_on(tools.invoke(ToolCall {
            tool_name: capability,
            arguments: task.input.clone(),
            task_id: task.task_id.clone(),
            agent_id: "foundation".into(),
            session_id: goal_id.to_string(),
            turn_id: None,
            step_id: Some(task.task_id.clone()),
            permission_context: PermissionContext {
                user_id: "foundation".into(),
                session_id: goal_id.to_string(),
                granted_capabilities: grants(),
                is_administrator: false,
            },
            timeout_seconds: 30,
            execution_id: None,
            skip_if_executed: false,
            environment_id: None,
        }));
        result.success
    })
    .run_all();

    let failed: Vec<String> = graph
        .tasks()
        .into_iter()
        .filter(|t| t.state == TaskState::Failed)
        .map(|t| t.task_id)
        .collect();
    let completed: Vec<String> = graph
        .tasks()
        .into_iter()
        .filter(|t| t.state == TaskState::Completed)
        .map(|t| t.task_id)
        .collect();

    if failed.is_empty() {
        let _ = memory_agent.start_planning(memory_agent.run_id());
        let _ = memory_agent.begin_reasoning(memory_agent.run_id());
        let _ = memory_agent.begin_execution(memory_agent.run_id());
        let _ = memory_agent.begin_observation(memory_agent.run_id());
        let _ = memory_agent.return_to_idle(memory_agent.run_id());
        let _ = memory_agent.complete(memory_agent.run_id());
    }

    Ok(FoundationRunResult {
        agent_state: format!("{:?}", memory_agent.state()),
        completed_task_ids: completed,
        failed_task_ids: failed,
    })
}

/// Convenience: write then read a file through Gateway-backed foundation path.
pub fn foundation_write_verify(
    root: impl AsRef<Path>,
    relative_path: &str,
    content: &str,
) -> Result<Value, String> {
    let steps = vec![
        Step::new(
            "write",
            "filesystem.write",
            vec!["org.cognyx.filesystem.write".into()],
            serde_json::json!({"path": relative_path, "content": content}),
            vec![],
        ),
        Step::new(
            "read",
            "filesystem.read",
            vec!["org.cognyx.filesystem.read".into()],
            serde_json::json!({"path": relative_path}),
            vec!["write".into()],
        ),
    ];
    let result = run_structured_steps("foundation-write-verify", &steps, root, None)?;
    if !result.failed_task_ids.is_empty() {
        return Err(format!(
            "foundation tasks failed: {:?}",
            result.failed_task_ids
        ));
    }
    Ok(serde_json::json!({
        "completed": result.completed_task_ids,
        "agent_state": result.agent_state,
        "via_gateway": true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_verify_roundtrip_through_gateway() {
        let dir = tempfile::tempdir().unwrap();
        let out = foundation_write_verify(dir.path(), "hello.txt", "Hello CognyxOS").unwrap();
        assert_eq!(out["via_gateway"], true);
        assert!(out["completed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "write"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "Hello CognyxOS"
        );
    }
}
