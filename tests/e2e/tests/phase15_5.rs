//! Phase 15.5 reliability tests — approval persistence and turn checkpointing.

use cognyx_agent_core::PermissionContext;
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::{
    CognyxHarness, ContextDomainHint, ContextManager, ExecutionMode, HarnessFailure,
    ScriptedModelProvider, ToolCatalog, TurnState,
};
use cognyx_agent_memory::ContextEngine;
use std::collections::HashSet;
use std::sync::Arc;

#[tokio::test]
async fn approval_pause_persists_turn_and_pending_action() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("persist.txt");
    std::fs::write(&target, b"data").unwrap();

    let mut h = CognyxHarness::open(dir.path()).unwrap();
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::new(RuntimeRegistry::new()),
        dir.path(),
    ));
    h = h.with_gateway(gateway);
    let session = h.create_session("filesystem-agent");

    let catalog = ToolCatalog::from_capabilities(
        &["filesystem.delete".into()],
        ExecutionMode::Standard,
        h.capability_resolver.as_ref().unwrap().registry(),
        &h.modes,
    );
    let ctx = Arc::new(ContextManager::new(
        Arc::new(ContextEngine::new()),
        Arc::clone(&h.trajectory),
    ));
    let model = Arc::new(ScriptedModelProvider::new(vec![format!(
        r#"{{"action":"tool_call","tool":"filesystem.delete","arguments":{{"path":"{}"}}}}"#,
        target.file_name().unwrap().to_string_lossy()
    )]));

    let paused = h
        .agent_loop
        .execute_model_turn(cognyx_harness::ExecuteAgentTurnRequest {
            session_id: session.session_id.clone(),
            agent_id: "filesystem-agent".into(),
            objective: "delete".into(),
            tools: h.tools().unwrap(),
            model: Some(model),
            mode: ExecutionMode::Standard,
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: session.session_id.clone(),
                granted_capabilities: HashSet::from(["filesystem.read".into()]),
                is_administrator: false,
            },
            context: ctx,
            verification: cognyx_harness::VerificationEngine::new(),
            agent: h.get_agent("filesystem-agent"),
            catalog,
            domain_hint: ContextDomainHint::Filesystem,
            world_states: Some(Arc::clone(&h.world_states)),
            observation: h.observation.clone(),
            approval_manager: Some(h.approval_manager()),
            data_dir: Some(h.data_dir().clone()),
        })
        .await;

    assert!(paused.pending.is_some());
    assert_eq!(paused.turn.state, TurnState::WaitingForApproval);
    assert!(target.exists());

    let turn_path = h.data_dir().join("turns").join(format!("{}.json", paused.turn.turn_id));
    assert!(turn_path.exists(), "turn checkpoint must persist to disk");
    assert_eq!(h.approval_manager().list_pending().len(), 1);
}

#[tokio::test]
async fn finish_turn_emits_failed_not_completed() {
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let session = h.create_session("filesystem-agent");
    let mut turn = cognyx_harness::Turn::new(&session.session_id, "filesystem-agent", "fail");
    turn.start();
    turn.fail("test failure");
    h.sessions.finish_turn(&turn);
    let events = h.trajectory_events(&session.session_id).unwrap();
    assert!(events.iter().any(|e| e.event_type == "turn.failed"));
    assert!(!events.iter().any(|e| {
        e.event_type == "turn.completed" && e.payload["state"] == "Failed"
    }));
}

#[test]
fn approval_required_recovery_pauses_not_failsafe() {
    use cognyx_harness::{FailureClass, HarnessRecoveryEngine};
    let engine = HarnessRecoveryEngine::default();
    let f = HarnessFailure::ApprovalRequired {
        action_id: "act-1".into(),
        capability: "filesystem.delete".into(),
        message: "needs user".into(),
    };
    let d = engine.evaluate(&f, 0, Some("filesystem.delete"), None);
    assert_eq!(d.failure_class, FailureClass::ApprovalRequired);
    assert_eq!(
        d.action,
        cognyx_task_manager::RecoveryAction::PauseForUserIntervention
    );
}
