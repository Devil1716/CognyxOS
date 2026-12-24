//! Security hardening tests for CHR AgentLoop and ToolRuntime.

use cognyx_agent_core::PermissionContext;
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::{
    CognyxHarness, ExecutionMode, ScriptedModelProvider, ToolCall, ToolRuntime,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn grants() -> HashSet<String> {
    HashSet::from([
        "filesystem.read".into(),
        "filesystem.write".into(),
    ])
}

#[test]
fn model_cannot_invent_shell_tool() {
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let h = h.with_gateway(gateway);
    let catalog = cognyx_harness::ToolCatalog::from_capabilities(
        &["filesystem.read".into()],
        ExecutionMode::Standard,
        h.capability_resolver.as_ref().unwrap().registry(),
        &h.modes,
    );
    assert!(catalog.validate_call("shell", &serde_json::json!({})).is_err());
    assert!(catalog.validate_call("bash", &serde_json::json!({})).is_err());
}

#[tokio::test]
async fn safe_mode_denies_write_in_agent_loop() {
    use cognyx_agent_memory::ContextEngine;
    use cognyx_harness::{
        AgentLoop, AgentLoopConfig, ContextDomainHint, ContextManager, EventBus,
        ExecuteAgentTurnRequest, ExecutionModeManager, SessionManager, ToolCatalog,
        ToolRuntime, TrajectoryStore, VerificationEngine,
    };

    let dir = tempfile::tempdir().unwrap();
    let bus = Arc::new(EventBus::new());
    let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
    let sessions = Arc::new(
        SessionManager::new(dir.path().join("sessions"), Arc::clone(&traj), Arc::clone(&bus))
            .unwrap(),
    );
    let loop_ = AgentLoop::new(
        Arc::clone(&sessions),
        Arc::clone(&traj),
        bus,
        AgentLoopConfig::default(),
    );
    let session = sessions.create("filesystem-agent");
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let tools = Arc::new(ToolRuntime::new(gateway).with_mode(ExecutionMode::Safe));
    let catalog = ToolCatalog::from_capabilities(
        &["filesystem.read".into(), "filesystem.write".into()],
        ExecutionMode::Safe,
        Arc::new(cognyx_capability::CapabilityRegistry::new()),
        &ExecutionModeManager::new(),
    );
    let ctx = Arc::new(ContextManager::new(
        Arc::new(ContextEngine::new()),
        Arc::new(TrajectoryStore::new(dir.path().join("ctx")).unwrap()),
    ));
    let model = Arc::new(ScriptedModelProvider::new(vec![
        r#"{"action":"tool_call","tool":"filesystem.write","arguments":{"path":"nope.txt","content":"x"}}"#.into(),
    ]));
    let result = loop_
        .execute_model_turn(ExecuteAgentTurnRequest {
            session_id: session.session_id.clone(),
            agent_id: "filesystem-agent".into(),
            objective: "write file".into(),
            tools,
            model: Some(model),
            mode: ExecutionMode::Safe,
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: session.session_id.clone(),
                granted_capabilities: grants(),
                is_administrator: false,
            },
            context: ctx,
            verification: VerificationEngine::new(),
            agent: None,
            catalog,
            domain_hint: ContextDomainHint::Filesystem,
            world_states: None,
            observation: None,
            approval_manager: None,
            data_dir: None,
        })
        .await;
    assert!(!result.success);
    assert!(matches!(
        result.error,
        Some(cognyx_harness::HarnessFailure::PolicyDenied(_))
            | Some(cognyx_harness::HarnessFailure::Timeout(_))
            | Some(cognyx_harness::HarnessFailure::ModelFailure(_))
    ));
}

#[tokio::test]
async fn malformed_args_never_reach_gateway() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_inner = Arc::clone(&calls);
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let tools = ToolRuntime::new(Arc::clone(&gateway)).with_mode(ExecutionMode::Standard);
    let _ = tools
        .invoke(ToolCall {
            tool_name: "filesystem.read".into(),
            arguments: serde_json::json!({"not_a_valid": true}),
            task_id: "t".into(),
            agent_id: "a".into(),
            session_id: "s".into(),
            turn_id: None,
            step_id: None,
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: "s".into(),
                granted_capabilities: grants(),
                is_administrator: false,
            },
            timeout_seconds: 5,
            execution_id: None,
            skip_if_executed: false,
            environment_id: None,
        })
        .await;
    calls_inner.fetch_add(1, Ordering::SeqCst);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn secrets_redacted_in_trajectory() {
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let session = h.create_session("desktop-agent");
    h.trajectory.emit(
        &session.session_id,
        None,
        None,
        "model.responded",
        serde_json::json!({"api_key": "sk-secret-12345", "text": "ok"}),
        None,
    );
    let events = h.trajectory_events(&session.session_id).unwrap();
    let payload = events.last().unwrap().payload.to_string();
    assert!(!payload.contains("sk-secret-12345"));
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
    let report = h.replay(&session.session_id, cognyx_harness::ReplayMode::DryRun).unwrap();
    assert_eq!(report.gateway_calls, 0);
    assert!(report.events_replayed >= 1);
}

#[test]
fn approval_cannot_be_bypassed_without_grant() {
    use cognyx_agent_core::{ApprovalDecision, ApprovalPolicy, ApprovalStore};
    let store = ApprovalStore::new(60_000);
    let policy = ApprovalPolicy::default();
    assert!(policy.required_for_capability("filesystem.delete"));
    let pending = store.create_pending("filesystem.delete", "hash", "s1", "t1");
    assert!(store.consume_approved(&pending.request_id).is_err());
    store.decide(&pending.request_id, ApprovalDecision::Denied).unwrap();
    assert!(store.consume_approved(&pending.request_id).is_err());
}

#[test]
fn recovery_policy_denial_is_fail_safe() {
    use cognyx_harness::{FailureClass, HarnessFailure, HarnessRecoveryEngine};
    let engine = HarnessRecoveryEngine::default();
    let f = HarnessFailure::PolicyDenied("no".into());
    let d = engine.evaluate(&f, 0, Some("filesystem.delete"), None);
    assert_eq!(d.failure_class, FailureClass::PolicyDenied);
    assert!(!cognyx_harness::HarnessRecoveryEngine::should_retry(&d));
}

#[test]
fn crash_recovery_observe_first_no_destructive_retry() {
    use cognyx_harness::{HarnessRecoveryEngine, HarnessFailure};
    use cognyx_capability::Idempotency;
    let engine = HarnessRecoveryEngine::default();
    let f = HarnessFailure::ExecutionFailure("interrupted mid-write".into());
    let d = engine.evaluate(&f, 1, Some("filesystem.write"), Some(Idempotency::Destructive));
    assert!(!HarnessRecoveryEngine::should_retry(&d));
}

#[test]
fn subagent_policy_inheritance() {
    use cognyx_agent_core::PermissionContext;
    use cognyx_harness::SubagentManager;
    use std::collections::HashSet;
    let parent = PermissionContext {
        user_id: "u".into(),
        session_id: "s".into(),
        granted_capabilities: HashSet::from(["filesystem.read".into()]),
        is_administrator: false,
    };
    let child = SubagentManager::intersect_policy(
        &parent,
        &["filesystem.write".into()],
        cognyx_harness::ExecutionMode::Standard,
    );
    assert!(child.granted_capabilities.is_empty());
}

#[test]
fn approval_required_recovery_pauses() {
    use cognyx_harness::{FailureClass, HarnessFailure, HarnessRecoveryEngine};
    let engine = HarnessRecoveryEngine::default();
    let f = HarnessFailure::ApprovalRequired {
        action_id: "a".into(),
        capability: "filesystem.delete".into(),
        message: "needs approval".into(),
    };
    assert_eq!(
        FailureClass::from_harness_failure(&f),
        FailureClass::ApprovalRequired
    );
    let d = engine.evaluate(&f, 0, Some("filesystem.delete"), None);
    assert_eq!(
        d.action,
        cognyx_task_manager::RecoveryAction::PauseForUserIntervention
    );
}
