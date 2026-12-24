//! Phase 13: natural-language application plans through the real kernel path.
//!
//! Hardware GUI tests are `#[ignore]` and must be run with:
//!   COGNYX_GUI_TEST=1 cargo test -p cognyx-e2e --test phase13 -- --include-ignored --nocapture

mod common;

use cognyx_agent_core::PermissionContext;
use cognyx_agent_kernel::AgentKernelServer;
use cognyx_execution::{native_host_runtime_id, RuntimeRegistry};
use cognyx_gateway::{CapabilityGateway, CapabilityRequest};
use cognyx_intent::IntentEngine;
use cognyx_planner::{AgentPlanner, Plan, PlanStep};
use cognyx_service_workspace::{ctx_for, WorkspaceManager};
use cognyx_shell::{AgentKernelAdapter, CognyxShell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

fn capabilities(plan: &cognyx_planner::Plan) -> Vec<&str> {
    plan.steps
        .iter()
        .map(|step| step.required_capabilities[0].as_str())
        .collect()
}

#[tokio::test]
async fn test_1_open_notepad_plans_search_then_open() {
    let intent = IntentEngine::default().parse_prompt("Open Notepad").await;
    let plan = AgentPlanner::default()
        .create_plan("task-1", &intent)
        .await
        .unwrap();
    assert!(plan.validate().is_valid);
    assert_eq!(
        capabilities(&plan),
        vec!["application.search", "application.open"]
    );
    assert_eq!(plan.steps[0].parameters["query"], "Notepad");
    assert_eq!(
        plan.steps[1].parameters["application_id"],
        "${step-1.applications[0].application_id}"
    );
    assert!(!capabilities(&plan).contains(&"bash"));
}

#[tokio::test]
async fn test_2_open_notepad_and_type_plans_search_open_type() {
    let intent = IntentEngine::default()
        .parse_prompt("Open Notepad and type Hello CognyxOS")
        .await;
    assert_eq!(intent.parameters.get("application").unwrap(), "Notepad");
    assert_eq!(intent.parameters.get("text").unwrap(), "Hello CognyxOS");
    let plan = AgentPlanner::default()
        .create_plan("task-2", &intent)
        .await
        .unwrap();
    assert!(plan.validate().is_valid);
    assert_eq!(
        capabilities(&plan),
        vec!["application.search", "application.open", "keyboard.type"]
    );
    assert_eq!(plan.steps[2].parameters["text"], "Hello CognyxOS");
    assert_eq!(plan.steps[2].depends_on_step_ids, vec!["step-2"]);
}

#[tokio::test]
async fn test_3_open_calculator_plans_search_then_open() {
    let intent = IntentEngine::default()
        .parse_prompt("Open Calculator")
        .await;
    let plan = AgentPlanner::default()
        .create_plan("task-3", &intent)
        .await
        .unwrap();
    assert!(plan.validate().is_valid);
    assert_eq!(
        capabilities(&plan),
        vec!["application.search", "application.open"]
    );
    assert_eq!(plan.steps[0].parameters["query"], "Calculator");
}

#[tokio::test]
async fn test_4_unknown_application_fails_search_through_real_shell() {
    let server = Arc::new(AgentKernelServer::new());
    let host_id = native_host_runtime_id();
    let ws_mgr = Arc::new(WorkspaceManager::new(Arc::clone(&server.registry)));
    ws_mgr.attach_in_memory_runtime(host_id);
    let ctx = ctx_for("user", &["filesystem.write", "filesystem.read"]);
    let ws = ws_mgr
        .create_workspace("phase13", "user", host_id, &ctx)
        .unwrap();
    let kernel = Arc::new(AgentKernelAdapter::from_server(Arc::clone(&server)));
    let shell = CognyxShell::new(kernel, ws_mgr, ws.id);
    let task = shell.submit_intent("Open ZyxxNotAnApp999").await.unwrap();
    assert_ne!(task.task_id, "task-1", "must not be RecordingKernel ids");
    assert!(task.task_id.len() > 8);
    let inspected = wait_shell(&shell, &task.task_id).await;
    assert_eq!(inspected.status, "failed");
    let error = inspected.error.unwrap_or_default();
    assert!(error.contains("APPLICATION_NOT_FOUND"), "got {error}");
}

#[test]
fn test_5_missing_application_id_is_plan_invalid() {
    let plan = Plan {
        plan_id: "p".into(),
        task_id: "t".into(),
        steps: vec![PlanStep {
            step_id: "step-1".into(),
            description: "open".into(),
            target_runtime_kind: "WindowsVm".into(),
            required_capabilities: vec!["application.open".into()],
            depends_on_step_ids: vec![],
            parameters: HashMap::new(),
            preconditions: vec![],
            postconditions: vec![],
        }],
        constraints: vec![],
        created_at_ms: 0,
    };
    assert!(plan
        .validate()
        .validation_errors
        .iter()
        .any(|error| error.contains("PLAN_INVALID") && error.contains("application_id")));
}

#[test]
fn test_6_missing_keyboard_text_is_plan_invalid() {
    let plan = Plan {
        plan_id: "p".into(),
        task_id: "t".into(),
        steps: vec![PlanStep {
            step_id: "step-1".into(),
            description: "type".into(),
            target_runtime_kind: "WindowsVm".into(),
            required_capabilities: vec!["keyboard.type".into()],
            depends_on_step_ids: vec![],
            parameters: HashMap::new(),
            preconditions: vec![],
            postconditions: vec![],
        }],
        constraints: vec![],
        created_at_ms: 0,
    };
    assert!(plan
        .validate()
        .validation_errors
        .iter()
        .any(|error| error.contains("keyboard.type requires 'text'")));
}

#[tokio::test]
async fn test_7_terminal_execute_still_requires_authorization() {
    let gateway = CapabilityGateway::new(Arc::new(RuntimeRegistry::new()));
    let denied = gateway
        .execute_capability(CapabilityRequest {
            request_id: "term-deny".into(),
            task_id: "t".into(),
            agent_id: "a".into(),
            capability: "terminal.execute".into(),
            target: "hostname".into(),
            arguments: vec![],
            constraints: HashMap::new(),
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: "s".into(),
                granted_capabilities: HashSet::new(),
                is_administrator: false,
            },
            timeout_seconds: 5,
        })
        .await;
    assert!(!denied.success);
    let error = denied.error.unwrap_or_default();
    assert!(
        error.contains("USER_APPROVAL_REQUIRED") || error.contains("DENIED"),
        "got {error}"
    );
}

#[tokio::test]
async fn test_8_permission_engine_still_blocks_filesystem_delete() {
    let gateway = CapabilityGateway::new(Arc::new(RuntimeRegistry::new()));
    let denied = gateway
        .execute_capability(CapabilityRequest {
            request_id: "fs-deny".into(),
            task_id: "t".into(),
            agent_id: "a".into(),
            capability: "filesystem.delete".into(),
            target: "never-delete.txt".into(),
            arguments: vec![],
            constraints: HashMap::new(),
            permission_context: PermissionContext {
                user_id: "u".into(),
                session_id: "s".into(),
                granted_capabilities: HashSet::new(),
                is_administrator: false,
            },
            timeout_seconds: 5,
        })
        .await;
    assert!(!denied.success);
    assert!(denied
        .error
        .unwrap_or_default()
        .contains("USER_APPROVAL_REQUIRED"));
}

#[tokio::test]
async fn multi_action_open_type_close_has_explicit_dependencies() {
    let intent = IntentEngine::default()
        .parse_prompt("Open Notepad, type Hello, and close it")
        .await;
    let plan = AgentPlanner::default()
        .create_plan("task-multi", &intent)
        .await
        .unwrap();
    assert!(plan.validate().is_valid);
    assert_eq!(
        capabilities(&plan),
        vec![
            "application.search",
            "application.open",
            "keyboard.type",
            "window.close"
        ]
    );
    assert_eq!(plan.steps[3].parameters["window_id"], "${step-2.window_id}");
    assert!(plan.steps[3]
        .depends_on_step_ids
        .iter()
        .any(|id| id == "step-2"));
    assert!(plan.steps[3]
        .depends_on_step_ids
        .iter()
        .any(|id| id == "step-3"));
}

/// Golden path through production Shell → AgentKernelAdapter → AgentKernelServer.
/// Requires a real Windows desktop session and COGNYX_GUI_TEST isolation.
#[tokio::test]
#[ignore = "requires real Windows desktop session with active display"]
#[cfg(target_os = "windows")]
async fn golden_shell_open_notepad_and_type_hello_cognyxos() {
    let session = common::GuiTestSession::prepare("golden-shell").expect("test workspace");
    let test_id = session.test_id.clone();
    let mut harness = session.harness;
    let server = Arc::new(AgentKernelServer::new());
    let host_id = native_host_runtime_id();
    assert!(
        host_id.contains("windows"),
        "golden test must use windows-host, got {host_id}"
    );
    let ws_mgr = Arc::new(WorkspaceManager::new(Arc::clone(&server.registry)));
    ws_mgr.attach_in_memory_runtime(host_id);
    let ctx = ctx_for("user", &["filesystem.write", "filesystem.read"]);
    let ws = ws_mgr
        .create_workspace("phase13-hw", "user", host_id, &ctx)
        .unwrap();
    let kernel = Arc::new(AgentKernelAdapter::from_server(Arc::clone(&server)));
    let shell = CognyxShell::new(kernel, ws_mgr, ws.id);
    let gw = CapabilityGateway::new(Arc::clone(&server.registry));
    harness
        .reject_leftover_golden_windows(&gw)
        .await
        .expect("leftover golden-test window");
    harness.snapshot(&gw).await.expect("window snapshot");
    harness.print_environment("native-application-provider", "Notepad");

    let task = shell
        .submit_intent("Open Notepad and type Hello CognyxOS")
        .await
        .unwrap();
    assert!(!task.task_id.eq("task-1"), "must not be RecordingKernel");
    let inspected = wait_shell(&shell, &task.task_id).await;
    println!(
        "golden status={} error={:?} runtime={:?}",
        inspected.status, inspected.error, inspected.runtime_id
    );
    assert_eq!(
        inspected.status, "completed",
        "golden kernel path failed: {:?}",
        inspected.error
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    let owned = harness
        .discover_owned(&gw)
        .await
        .expect("test-owned window");
    println!("target PID={:?}", owned.process_id);
    println!("target window_id={}", owned.window_id);
    println!("target title={}", owned.title);
    harness
        .verify_focus(&gw, &owned.window_id)
        .await
        .expect("focus");
    println!("TARGET VERIFIED = TRUE");
    match harness
        .verify_text(&gw, &owned.window_id, common::EXPECTED_TEXT)
        .await
    {
        Ok(()) => println!("TEXT_VERIFICATION = PASS"),
        Err(error) => {
            println!("TEXT_VERIFICATION = FAIL");
            let _ = harness.cleanup(&gw).await;
            panic!("{error}");
        }
    }
    let _ = harness.save_owned(&gw, &owned.window_id).await;
    common::GuiTestSession {
        test_id,
        harness,
    }
    .finish(&gw, Ok(()))
    .await
    .expect("owned cleanup");
}

/// Harness Golden Test: same real Shell path as Phase 13.5, plus CHR trajectory assertions.
#[tokio::test]
#[ignore = "requires real Windows desktop session with active display"]
#[cfg(target_os = "windows")]
async fn harness_golden_shell_open_notepad_and_type_hello_cognyxos() {
    let session = common::GuiTestSession::prepare("harness-golden").expect("test workspace");
    let test_id = session.test_id.clone();
    let mut harness = session.harness;
    let server = Arc::new(AgentKernelServer::new());
    let host_id = native_host_runtime_id();
    assert!(
        host_id.contains("windows"),
        "harness golden must use windows-host, got {host_id}"
    );
    let ws_mgr = Arc::new(WorkspaceManager::new(Arc::clone(&server.registry)));
    ws_mgr.attach_in_memory_runtime(host_id);
    let ctx = ctx_for("user", &["filesystem.write", "filesystem.read"]);
    let ws = ws_mgr
        .create_workspace("phase13-harness-hw", "user", host_id, &ctx)
        .unwrap();
    let kernel = Arc::new(AgentKernelAdapter::from_server(Arc::clone(&server)));
    let shell = CognyxShell::new(kernel, ws_mgr, ws.id);
    let gw = CapabilityGateway::new(Arc::clone(&server.registry));
    harness
        .reject_leftover_golden_windows(&gw)
        .await
        .expect("leftover golden-test window");
    harness.snapshot(&gw).await.expect("window snapshot");

    let before_lines = server
        .last_harness_session
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .map(|sid| server.harness.trajectory.line_count(&sid))
        .unwrap_or(0);

    let task = shell
        .submit_intent("Open Notepad and type Hello CognyxOS")
        .await
        .unwrap();
    let inspected = wait_shell(&shell, &task.task_id).await;
    assert_eq!(
        inspected.status, "completed",
        "harness golden kernel path failed: {:?}",
        inspected.error
    );

    let session_id = server
        .last_harness_session
        .lock()
        .expect("session lock")
        .clone()
        .expect("harness session must be recorded");
    let events = server
        .harness
        .trajectory_events(&session_id)
        .expect("trajectory");
    let types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert!(
        types.iter().any(|t| *t == "session.created"),
        "missing session.created: {types:?}"
    );
    assert!(
        types.iter().any(|t| *t == "turn.started"),
        "missing turn.started"
    );
    assert!(
        types.iter().any(|t| *t == "turn.completed"),
        "missing turn.completed"
    );
    let step_completed = types.iter().filter(|t| **t == "step.completed").count();
    assert!(
        step_completed >= 3,
        "expected >=3 step.completed, got {step_completed}"
    );
    assert!(
        types.iter().any(|t| *t == "capability.requested"),
        "missing capability.requested"
    );
    assert!(
        types.iter().any(|t| *t == "capability.authorized"),
        "missing capability.authorized / policy decision"
    );
    let after_lines = server.harness.trajectory.line_count(&session_id);
    assert!(
        after_lines > before_lines,
        "trajectory must be append-only and grow ({before_lines} -> {after_lines})"
    );

    tokio::time::sleep(Duration::from_millis(500)).await;
    let owned = harness
        .discover_owned(&gw)
        .await
        .expect("test-owned window");
    harness
        .verify_focus(&gw, &owned.window_id)
        .await
        .expect("focus");
    harness
        .verify_text(&gw, &owned.window_id, common::EXPECTED_TEXT)
        .await
        .expect("text verification");
    common::GuiTestSession {
        test_id,
        harness,
    }
    .finish(&gw, Ok(()))
    .await
    .expect("owned cleanup");
    println!("HARNESS GOLDEN TEST: PASS");
}

#[tokio::test]
#[ignore = "requires real Windows desktop session with active display"]
#[cfg(target_os = "windows")]
async fn hardware_notepad_search_open_type_close() {
    let session = common::GuiTestSession::prepare("hardware-notepad").expect("test workspace");
    let test_id = session.test_id.clone();
    let mut harness = session.harness;
    let gw = CapabilityGateway::new(Arc::new(RuntimeRegistry::new()));
    harness
        .reject_leftover_golden_windows(&gw)
        .await
        .expect("leftover golden-test window");
    harness.print_environment("native-application-provider", "Notepad");
    let search = gw
        .execute_capability(common::GuiHarness::request(
            "application.search",
            "Notepad",
            HashMap::new(),
        ))
        .await;
    assert!(search.success, "{:?}", search.error);
    assert!(
        !search.assigned_runtime_id.to_lowercase().contains("linux"),
        "{}",
        search.assigned_runtime_id
    );
    let parsed: serde_json::Value = serde_json::from_str(&search.output).unwrap();
    let app_id = parsed["applications"][0]["application_id"]
        .as_str()
        .expect("application_id")
        .to_string();
    let open = gw
        .execute_capability(common::GuiHarness::request(
            "application.open",
            app_id,
            HashMap::new(),
        ))
        .await;
    assert!(open.success, "{:?}", open.error);
    println!("application.open {}", open.output);
    let owned = harness
        .claim_from_open(&open.output)
        .expect("owned window from open");
    println!("target PID={:?}", owned.process_id);
    println!("target window_id={}", owned.window_id);
    harness
        .verify_focus(&gw, &owned.window_id)
        .await
        .expect("focus");
    println!("TARGET VERIFIED = TRUE");
    harness
        .type_text(&gw, &owned.window_id, common::EXPECTED_TEXT)
        .await
        .expect("keyboard.type");
    tokio::time::sleep(Duration::from_millis(400)).await;
    match harness
        .verify_text(&gw, &owned.window_id, common::EXPECTED_TEXT)
        .await
    {
        Ok(()) => println!("TEXT_VERIFICATION = PASS"),
        Err(error) => {
            println!("TEXT_VERIFICATION = FAIL");
            let _ = harness.cleanup(&gw).await;
            panic!("{error}");
        }
    }
    harness
        .save_owned(&gw, &owned.window_id)
        .await
        .expect("save test document");
    common::GuiTestSession {
        test_id,
        harness,
    }
    .finish(&gw, Ok(()))
    .await
    .expect("owned cleanup");
}

#[test]
fn safety_filter_rejects_personal_targets() {
    assert!(cognyx_capability::gui_test::is_protected_title(
        "*.env - Notepad"
    ));
    assert!(cognyx_capability::gui_test::is_protected_path(
        r"C:\Users\someone\Documents\notes.txt"
    ));
    assert!(cognyx_capability::gui_test::is_test_owned_title(
        "CognyxOS-Golden-Test.txt - Notepad"
    ));
    assert!(!cognyx_capability::gui_test::is_test_owned_title(
        "Untitled - Notepad"
    ));
}

async fn wait_shell(
    shell: &CognyxShell<AgentKernelAdapter>,
    task_id: &str,
) -> cognyx_shell::TaskView {
    let mut view = shell.inspect_task(task_id).await.unwrap();
    for _ in 0..60 {
        if view.status == "completed" || view.status == "failed" || view.status == "cancelled" {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        view = shell.inspect_task(task_id).await.unwrap();
    }
    view
}

/// Native Agent Golden — scripted model creates hello file via AgentLoop → Gateway → FS.
#[tokio::test]
async fn agent_loop_create_hello_cognyx_txt() {
    use cognyx_harness::{CognyxHarness, ScriptedModelProvider};
    let fs_root = std::env::temp_dir().join(format!(
        "cognyx-agent-golden-{}",
        uuid::Uuid::now_v7()
    ));
    std::fs::create_dir_all(&fs_root).unwrap();
    let harness_root = fs_root.join("harness-data");
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        &fs_root,
    ));
    let harness = CognyxHarness::open(&harness_root)
        .unwrap()
        .with_gateway(gateway);
    let session = harness.create_session("filesystem-agent");
    let model = Arc::new(ScriptedModelProvider::new(vec![
        r#"{"action":"tool_call","tool":"filesystem.write","arguments":{"path":"hello-cognyx.txt","content":"Hello CognyxOS"}}"#
            .into(),
        r#"{"action":"final","content":"done"}"#.into(),
    ]));
    let result = harness
        .execute_agent_turn(
            &session.session_id,
            "filesystem-agent",
            "Create hello-cognyx.txt",
            Some(model),
            ctx_for("user", &["filesystem.write", "filesystem.read"]),
        )
        .await;
    assert!(result.success, "{:?}", result.error);
    let written = fs_root.join("hello-cognyx.txt");
    assert!(written.exists(), "file not created at {}", written.display());
    assert_eq!(
        std::fs::read_to_string(&written).unwrap(),
        "Hello CognyxOS"
    );
    let events = harness.trajectory_events(&session.session_id).unwrap();
    assert!(events
        .iter()
        .any(|e| e.event_type == "agent.loop.started"));
    assert!(events.iter().any(|e| {
        e.event_type == "tool.called" || e.event_type == "capability.requested"
    }));
}

/// Real provider variant — requires `COGNYX_MODEL_ENDPOINT`.
#[tokio::test]
#[ignore = "requires COGNYX_MODEL_ENDPOINT and live model provider"]
async fn agent_loop_create_hello_cognyx_txt_live_provider() {
    if std::env::var("COGNYX_MODEL_ENDPOINT").is_err() {
        eprintln!("skip: COGNYX_MODEL_ENDPOINT not set");
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "cognyx-agent-live-{}",
        uuid::Uuid::now_v7()
    ));
    let fs_root = dir.join("workspace");
    std::fs::create_dir_all(&fs_root).unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        fs_root.clone(),
    ));
    let harness = cognyx_harness::CognyxHarness::open(dir.join("harness-data"))
        .unwrap()
        .with_gateway(gateway)
        .with_execution_strategy(cognyx_harness::ExecutionStrategy::Agent);
    let session = harness.create_session("filesystem-agent");
    let result = harness
        .execute_agent_turn(
            &session.session_id,
            "filesystem-agent",
            "Create a file called hello-cognyx.txt containing Hello CognyxOS",
            None,
            ctx_for("user", &["filesystem.write", "filesystem.read"]),
        )
        .await;
    assert!(result.success, "{:?}", result.error);
}
