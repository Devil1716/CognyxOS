//! Approval continuation integration tests (Phase 15.5).

use cognyx_agent_core::{ApprovalState, PermissionContext};
use cognyx_agent_memory::ContextEngine;
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::{
    CognyxHarness, ContextDomainHint, ContextManager, ExecuteAgentTurnRequest, ExecutionMode,
    HarnessFailure, ScriptedModelProvider, ToolCatalog, TurnState, VerificationEngine,
};
use std::collections::HashSet;
use std::sync::Arc;

fn read_write_grants() -> HashSet<String> {
    HashSet::from(["filesystem.read".into(), "filesystem.write".into()])
}

fn agent_turn_request(
    session_id: &str,
    model: Arc<ScriptedModelProvider>,
    catalog: ToolCatalog,
    ctx: Arc<ContextManager>,
    harness: &CognyxHarness,
) -> ExecuteAgentTurnRequest {
    ExecuteAgentTurnRequest {
        session_id: session_id.to_string(),
        agent_id: "filesystem-agent".into(),
        objective: "delete test file".into(),
        tools: harness.tools().unwrap(),
        model: Some(model),
        mode: ExecutionMode::Standard,
        permission_context: PermissionContext {
            user_id: "u".into(),
            session_id: session_id.to_string(),
            // Delete intentionally omitted — gateway must return USER_APPROVAL_REQUIRED.
            granted_capabilities: HashSet::from([
                "filesystem.read".into(),
                "filesystem.write".into(),
            ]),
            is_administrator: false,
        },
        context: ctx,
        verification: VerificationEngine::new(),
        agent: harness.get_agent("filesystem-agent"),
        catalog,
        domain_hint: ContextDomainHint::Filesystem,
        world_states: Some(Arc::clone(&harness.world_states)),
        observation: harness.observation.clone(),
        approval_manager: Some(harness.approval_manager()),
        data_dir: Some(harness.data_dir().clone()),
    }
}

#[tokio::test]
async fn approval_required_pauses_turn_without_failing() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("del-me.txt");
    std::fs::write(&target, b"data").unwrap();

    let mut harness = CognyxHarness::open(dir.path()).unwrap();
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::new(RuntimeRegistry::new()),
        dir.path(),
    ));
    harness = harness.with_gateway(gateway);
    let session = harness.create_session("filesystem-agent");

    let catalog = ToolCatalog::from_capabilities(
        &["filesystem.delete".into()],
        ExecutionMode::Standard,
        harness
            .capability_resolver
            .as_ref()
            .unwrap()
            .registry(),
        &harness.modes,
    );
    let ctx = Arc::new(ContextManager::new(
        Arc::new(ContextEngine::new()),
        Arc::clone(&harness.trajectory),
    ));
    let model = Arc::new(ScriptedModelProvider::new(vec![format!(
        r#"{{"action":"tool_call","tool":"filesystem.delete","arguments":{{"path":"{}"}}}}"#,
        target.file_name().unwrap().to_string_lossy()
    )]));

    let result = harness
        .agent_loop
        .execute_model_turn(agent_turn_request(
            &session.session_id,
            model,
            catalog,
            ctx,
            &harness,
        ))
        .await;

    assert!(!result.success);
    assert!(result.pending.is_some());
    assert!(matches!(
        result.error,
        Some(HarnessFailure::ApprovalRequired { .. })
    ));
    assert_eq!(result.turn.state, TurnState::WaitingForApproval);
    let pending = harness.approval_manager().list_pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].approval_state, ApprovalState::Pending);
    assert!(target.exists(), "delete must not run before approval");
}

#[tokio::test]
async fn approve_resume_executes_and_marks_executed() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("del-me.txt");
    std::fs::write(&target, b"data").unwrap();

    let mut harness = CognyxHarness::open(dir.path()).unwrap();
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::new(RuntimeRegistry::new()),
        dir.path(),
    ));
    harness = harness.with_gateway(gateway);
    let session = harness.create_session("filesystem-agent");

    let catalog = ToolCatalog::from_capabilities(
        &["filesystem.delete".into()],
        ExecutionMode::Standard,
        harness
            .capability_resolver
            .as_ref()
            .unwrap()
            .registry(),
        &harness.modes,
    );
    let ctx = Arc::new(ContextManager::new(
        Arc::new(ContextEngine::new()),
        Arc::clone(&harness.trajectory),
    ));
    let model = Arc::new(ScriptedModelProvider::new(vec![
        format!(
            r#"{{"action":"tool_call","tool":"filesystem.delete","arguments":{{"path":"{}"}}}}"#,
            target.file_name().unwrap().to_string_lossy()
        ),
        r#"{"action":"final","content":"done"}"#.into(),
    ]));

    let paused = harness
        .agent_loop
        .execute_model_turn(agent_turn_request(
            &session.session_id,
            model,
            catalog,
            ctx,
            &harness,
        ))
        .await;
    let action_id = paused.pending.expect("pending action");

    harness.approval_manager().approve(&action_id).unwrap();
    let resumed = harness.resume_pending_action(&action_id).await;
    assert!(resumed.success, "{:?}", resumed.error);
    assert!(!target.exists());
    let action = harness.approval_manager().get(&action_id).unwrap();
    assert_eq!(action.approval_state, ApprovalState::Executed);
}

#[tokio::test]
async fn deny_prevents_gateway_execution() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("keep-me.txt");
    std::fs::write(&target, b"data").unwrap();

    let mut harness = CognyxHarness::open(dir.path()).unwrap();
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::new(RuntimeRegistry::new()),
        dir.path(),
    ));
    harness = harness.with_gateway(gateway);
    let session = harness.create_session("filesystem-agent");

    let catalog = ToolCatalog::from_capabilities(
        &["filesystem.delete".into()],
        ExecutionMode::Standard,
        harness
            .capability_resolver
            .as_ref()
            .unwrap()
            .registry(),
        &harness.modes,
    );
    let ctx = Arc::new(ContextManager::new(
        Arc::new(ContextEngine::new()),
        Arc::clone(&harness.trajectory),
    ));
    let model = Arc::new(ScriptedModelProvider::new(vec![format!(
        r#"{{"action":"tool_call","tool":"filesystem.delete","arguments":{{"path":"{}"}}}}"#,
        target.file_name().unwrap().to_string_lossy()
    )]));

    let paused = harness
        .agent_loop
        .execute_model_turn(agent_turn_request(
            &session.session_id,
            model,
            catalog,
            ctx,
            &harness,
        ))
        .await;
    let action_id = paused.pending.unwrap();
    harness.approval_manager().deny(&action_id).unwrap();
    assert!(target.exists());
    assert_eq!(
        harness.approval_manager().get(&action_id).unwrap().approval_state,
        ApprovalState::Denied
    );
    assert!(!harness.resume_pending_action(&action_id).await.success);
    assert!(target.exists());
}

#[tokio::test]
async fn duplicate_resume_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("once.txt");
    std::fs::write(&target, b"x").unwrap();

    let mut harness = CognyxHarness::open(dir.path()).unwrap();
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::new(RuntimeRegistry::new()),
        dir.path(),
    ));
    harness = harness.with_gateway(gateway);
    let session = harness.create_session("filesystem-agent");

    let catalog = ToolCatalog::from_capabilities(
        &["filesystem.delete".into()],
        ExecutionMode::Standard,
        harness
            .capability_resolver
            .as_ref()
            .unwrap()
            .registry(),
        &harness.modes,
    );
    let ctx = Arc::new(ContextManager::new(
        Arc::new(ContextEngine::new()),
        Arc::clone(&harness.trajectory),
    ));
    let model = Arc::new(ScriptedModelProvider::new(vec![
        format!(
            r#"{{"action":"tool_call","tool":"filesystem.delete","arguments":{{"path":"{}"}}}}"#,
            target.file_name().unwrap().to_string_lossy()
        ),
        r#"{"action":"final","content":"ok"}"#.into(),
    ]));
    let paused = harness
        .agent_loop
        .execute_model_turn(agent_turn_request(
            &session.session_id,
            model,
            catalog,
            ctx,
            &harness,
        ))
        .await;
    let action_id = paused.pending.unwrap();
    harness.approval_manager().approve(&action_id).unwrap();
    assert!(harness.resume_pending_action(&action_id).await.success);
    assert!(!harness.resume_pending_action(&action_id).await.success);
}

#[test]
fn pending_action_has_no_secrets() {
    use cognyx_agent_core::redact_arguments;
    let args = serde_json::json!({"path": "x", "password": "secret"});
    let redacted = redact_arguments(args);
    assert_eq!(
        redacted.get("password").and_then(|v| v.as_str()),
        Some("[REDACTED]")
    );
}
