//! Integration-style tests for ToolRuntime → Gateway (no GUI).

use cognyx_agent_core::PermissionContext;
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::{
    CognyxHarness, ExecutionMode, ExecutionModeManager, ReplayMode, ToolCall, ToolRuntime,
};
use std::collections::HashSet;
use std::sync::Arc;

fn grants() -> HashSet<String> {
    HashSet::from([
        "filesystem.read".into(),
        "filesystem.write".into(),
        "filesystem.create".into(),
    ])
}

#[tokio::test]
async fn tool_runtime_filesystem_through_gateway() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let tools = ToolRuntime::new(gateway).with_mode(ExecutionMode::Standard);
    let write = tools
        .invoke(ToolCall {
            tool_name: "filesystem.write".into(),
            arguments: serde_json::json!({"path": "a.txt", "content": "hello"}),
            task_id: "t1".into(),
            agent_id: "test".into(),
            session_id: "s1".into(),
            turn_id: None,
            step_id: None,
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: "s1".into(),
                granted_capabilities: grants(),
                is_administrator: false,
            },
            timeout_seconds: 10,
            execution_id: None,
            skip_if_executed: false,
            environment_id: None,
        })
        .await;
    assert!(write.success, "{:?}", write.error);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "hello"
    );
}

#[tokio::test]
async fn agent_loop_mock_model_completes() {
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let registry = Arc::new(cognyx_execution::RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let h = h.with_gateway(gateway);
    let session = h.create_session("desktop-agent");
    let ctx = PermissionContext {
        user_id: "test".into(),
        session_id: session.session_id.clone(),
        granted_capabilities: grants(),
        is_administrator: false,
    };
    let result = h
        .execute_agent_turn(
            &session.session_id,
            "desktop-agent",
            "say hello",
            None,
            ctx,
        )
        .await;
    assert!(result.success, "{:?}", result.error);
}

#[tokio::test]
async fn safe_mode_denies_filesystem_write() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let tools = ToolRuntime::new(gateway).with_mode(ExecutionMode::Safe);
    let write = tools
        .invoke(ToolCall {
            tool_name: "filesystem.write".into(),
            arguments: serde_json::json!({"path": "a.txt", "content": "nope"}),
            task_id: "t1".into(),
            agent_id: "test".into(),
            session_id: "s1".into(),
            turn_id: None,
            step_id: None,
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: "s1".into(),
                granted_capabilities: grants(),
                is_administrator: false,
            },
            timeout_seconds: 10,
            execution_id: None,
            skip_if_executed: false,
            environment_id: None,
        })
        .await;
    assert!(!write.success);
    assert!(matches!(
        write.error,
        Some(cognyx_harness::HarnessFailure::PolicyDenied(_))
    ));
}

#[test]
fn replay_dry_run_zero_gateway_calls() {
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let session = h.create_session("desktop-agent");
    h.trajectory.emit(
        &session.session_id,
        None,
        None,
        "capability.requested",
        serde_json::json!({"capability": "keyboard.type"}),
        None,
    );
    let report = h.replay(&session.session_id, ReplayMode::DryRun).unwrap();
    assert_eq!(report.gateway_calls, 0);
}

#[test]
fn standard_mode_allows_phase13() {
    let mgr = ExecutionModeManager::new();
    assert!(mgr.allows(ExecutionMode::Standard, "keyboard.type"));
    assert!(mgr.allows(ExecutionMode::Standard, "application.open"));
}
