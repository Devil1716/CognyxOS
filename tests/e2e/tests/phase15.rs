//! Phase 15 golden and integration tests.

use cognyx_agent_core::{ApprovalDecision, ApprovalPolicy, ApprovalStore, PermissionContext};
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::{
    build_explanation, CognyxHarness, ExecutionStrategy, HarnessRecoveryEngine, HarnessFailure,
    ObservationKind, ObservationRequest, ReplayMode, WorldState,
};
use std::collections::HashSet;
use std::sync::Arc;

fn fs_grants() -> HashSet<String> {
    HashSet::from([
        "filesystem.read".into(),
        "filesystem.write".into(),
        "filesystem.create".into(),
    ])
}

#[tokio::test]
async fn observation_filesystem_readback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("phase15.txt");
    std::fs::write(&path, "Hello Phase15 Golden").unwrap();

    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let h = CognyxHarness::open(dir.path().join("harness")).unwrap();
    let h = Arc::new(h.with_gateway(gateway));
    let session = h.create_session("filesystem-agent");
    let obs_engine = h.observation.as_ref().unwrap();
    let ctx = PermissionContext {
        user_id: "test".into(),
        session_id: session.session_id.clone(),
        granted_capabilities: fs_grants(),
        is_administrator: false,
    };
    let obs = obs_engine
        .observe(
            &session.session_id,
            None,
            None,
            ObservationRequest {
                kind: ObservationKind::FilesystemState,
                capability: Some("filesystem.read".into()),
                arguments: serde_json::json!({"path": "phase15.txt"}),
                source_step: Some("golden".into()),
            },
            &ctx,
        )
        .await;
    assert_eq!(obs.kind, ObservationKind::FilesystemState);
    assert!(obs.payload["success"].as_bool().unwrap_or(false));
    let payload = obs.payload.to_string();
    assert!(payload.contains("Hello Phase15") || payload.contains("Phase15"));
}

#[test]
fn recovery_focus_then_retry_type() {
    let engine = HarnessRecoveryEngine::default();
    let f = HarnessFailure::VerificationFailure("focus lost".into());
    let d = engine.evaluate(&f, 1, Some("keyboard.type"), None);
    assert!(HarnessRecoveryEngine::should_retry(&d));
}

#[tokio::test]
async fn session_resume_golden() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let h = CognyxHarness::open(dir.path().join("h")).unwrap();
    let h = Arc::new(h.with_gateway(gateway));
    let api = h.api();
    let handle = api.create_session("filesystem-agent").unwrap();

    let mut ws = WorldState::new();
    ws.apply_tool_result(
        "filesystem.write",
        true,
        &serde_json::json!({"path": "resume.txt", "content": "partial"}),
    );
    api.set_world_state(&handle.session_id, ws);

    h.sessions.pause(&handle.session_id).unwrap();
    let resumed = api.resume_session(&handle.session_id).unwrap();
    assert_eq!(resumed.state, cognyx_harness::SessionState::Active);
    let snap = api.observe_session(&handle.session_id).unwrap();
    assert!(snap.world_state_summary.contains("files="));
}

#[test]
fn harness_api_cli_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let h = Arc::new(CognyxHarness::open(dir.path()).unwrap());
    let api = h.api();
    let handle = api.create_session("desktop-agent").unwrap();
    let traj = api.inspect_trajectory(&handle.session_id).unwrap();
    assert!(traj.iter().any(|e| e.event_type == "session.created"));
}

#[test]
fn explainability_from_trajectory() {
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let session = h.create_session("desktop-agent");
    h.trajectory.emit(
        &session.session_id,
        None,
        None,
        "observation.recorded",
        serde_json::json!({"kind": "filesystem_state"}),
        None,
    );
    h.trajectory.emit(
        &session.session_id,
        None,
        None,
        "recovery.evaluated",
        serde_json::json!({"action": "Replan"}),
        None,
    );
    let events = h.trajectory_events(&session.session_id).unwrap();
    let ex = build_explanation(&session.session_id, &events);
    assert_eq!(ex.observations.len(), 1);
    assert_eq!(ex.recovery_actions.len(), 1);
}

#[test]
fn hybrid_strategy_not_implemented() {
    use cognyx_resources::ResourceManager;
    let dir = tempfile::tempdir().unwrap();
    let h = CognyxHarness::open(dir.path()).unwrap();
    let session = h.create_session("desktop-agent");
    let registry = Arc::new(RuntimeRegistry::new());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(async {
        h.execute_turn_with_strategy(
            cognyx_harness::ExecuteTurnRequest {
                session_id: session.session_id,
                agent_id: "desktop-agent".into(),
                turn_objective: "test".into(),
                task_id: "task-1".into(),
                plan: cognyx_planner::Plan {
                    plan_id: "p".into(),
                    task_id: "task-1".into(),
                    steps: vec![],
                    constraints: vec![],
                    created_at_ms: 0,
                },
                graph: cognyx_planner::ExecutionGraph::new("g", "task-1"),
                gateway: Arc::new(CapabilityGateway::new(Arc::clone(&registry))),
                scheduler: Arc::new(cognyx_agent_scheduler::GraphScheduler::new(
                    registry,
                    Arc::new(ResourceManager::default()),
                )),
                task_manager: Arc::new(cognyx_task_manager::AgentTaskManager::new()),
                permission_context: None,
            },
            ExecutionStrategy::Hybrid,
        )
        .await
    });
    assert!(!result.success);
    assert!(
        result
            .error
            .map(|e| e.to_string())
            .unwrap_or_default()
            .contains("NOT IMPLEMENTED")
    );
}
