//! Phase 16 — Environment abstraction and Windows execution environment tests.

mod common;

use cognyx_agent_core::PermissionContext;
use cognyx_agent_kernel::AgentKernelServer;
use cognyx_environment::{
    EnvironmentManager, EnvironmentState, TransferDirection, TransferRequest,
};
use cognyx_execution::{native_host_runtime_id, RuntimeRegistry};
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::CognyxHarness;
use cognyx_service_workspace::{ctx_for, WorkspaceManager};
use cognyx_shell::{AgentKernelAdapter, CognyxShell};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn environment_lifecycle_unit() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let env_id = mgr
        .create_windows_with_root("win-unit", dir.path().to_path_buf(), gateway)
        .await
        .unwrap();
    assert_eq!(mgr.state_of(&env_id).await.unwrap(), EnvironmentState::Created);
    mgr.start(&env_id).await.unwrap();
    assert_eq!(mgr.state_of(&env_id).await.unwrap(), EnvironmentState::Running);
    mgr.stop(&env_id).await.unwrap();
    assert_eq!(mgr.state_of(&env_id).await.unwrap(), EnvironmentState::Stopped);
    assert!(mgr.ensure_running(&env_id).await.is_err());
}

#[tokio::test]
async fn environment_execute_rejects_when_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let env_id = mgr
        .create_windows_with_root("win-stopped", dir.path().to_path_buf(), gateway.clone())
        .await
        .unwrap();

    let grants: HashSet<String> = ["filesystem.read".into()].into_iter().collect();
    let req = cognyx_gateway::CapabilityRequest {
        request_id: "r".into(),
        task_id: "t".into(),
        agent_id: "a".into(),
        capability: "filesystem.read".into(),
        target: "test.txt".into(),
        arguments: vec![],
        constraints: Default::default(),
        permission_context: PermissionContext {
            user_id: "u".into(),
            session_id: "s".into(),
            granted_capabilities: grants,
            is_administrator: false,
        },
        timeout_seconds: 5,
    };
    assert!(mgr.execute(&env_id, req).await.is_err());
}

#[tokio::test]
async fn environment_file_transfer_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let host_file = dir.path().join("host.txt");
    std::fs::write(&host_file, b"phase16 transfer").unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let env_id = mgr
        .create_windows_with_root("win-transfer", dir.path().to_path_buf(), gateway)
        .await
        .unwrap();
    mgr.start(&env_id).await.unwrap();

    let result = mgr
        .transfer(
            &env_id,
            TransferRequest {
                direction: TransferDirection::HostToEnvironment,
                source_path: host_file.display().to_string(),
                destination_path: "env-copy.txt".into(),
            },
        )
        .await
        .unwrap();
    assert!(result.success);
    assert!(dir.path().join("env-copy.txt").exists());

    let denied = mgr
        .transfer(
            &env_id,
            TransferRequest {
                direction: TransferDirection::HostToEnvironment,
                source_path: host_file.display().to_string(),
                destination_path: "../escape.txt".into(),
            },
        )
        .await;
    assert!(denied.is_err());
}

#[tokio::test]
async fn harness_has_environment_manager() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let h = CognyxHarness::open(dir.path().join("h")).unwrap();
    let h = Arc::new(h.with_gateway(gateway));
    assert!(h.environments.list_ids().await.is_empty());
}

#[tokio::test]
async fn environment_resolve_for_windows_capability() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let env_id = mgr
        .create_windows("win-route", gateway)
        .await
        .unwrap();
    mgr.start(&env_id).await.unwrap();
    let resolved = mgr
        .resolve_for_capability(
            "keyboard.type",
            Some(cognyx_planner::TargetEnvironment::WindowsVm),
        )
        .await;
    assert_eq!(resolved, Some(env_id));
}

/// Phase 16 Golden Test — full production path through Shell → Kernel → Gateway → Environment → Windows.
#[tokio::test]
#[ignore = "requires real Windows desktop session with active display"]
#[cfg(target_os = "windows")]
async fn phase16_golden_windows_environment_notepad() {
    let session = common::GuiTestSession::prepare("phase16-golden").expect("test workspace");
    let test_id = session.test_id.clone();
    let mut gui = session.harness;

    let server = Arc::new(AgentKernelServer::new());
    let host_id = native_host_runtime_id();
    assert!(host_id.contains("windows"), "must use windows-host");

    let ws_mgr = Arc::new(WorkspaceManager::new(Arc::clone(&server.registry)));
    ws_mgr.attach_in_memory_runtime(host_id);
    let ctx = ctx_for("user", &[
        "filesystem.write",
        "filesystem.read",
        "application.search",
        "application.open",
        "keyboard.type",
        "window.list",
        "window.focus",
        "window.inspect",
        "window.close",
        "clipboard.read",
    ]);
    let ws = ws_mgr
        .create_workspace("phase16", "user", host_id, &ctx)
        .unwrap();

    let kernel = Arc::new(AgentKernelAdapter::from_server(Arc::clone(&server)));
    let shell = CognyxShell::new(kernel, ws_mgr, ws.id);
    let gw = Arc::new(CapabilityGateway::new(Arc::clone(&server.registry)));

    // 1–3. Create and start Windows Environment
    let mut env_mgr = EnvironmentManager::new();
    let env_id = env_mgr
        .create_windows_with_root(
            "phase16-win",
            gui.workspace.clone(),
            Arc::clone(&gw),
        )
        .await
        .expect("create environment");
    env_mgr.start(&env_id).await.expect("start environment");
    assert_eq!(
        env_mgr.state_of(&env_id).await.unwrap(),
        EnvironmentState::Running
    );

    gui.reject_leftover_golden_windows(&gw)
        .await
        .expect("no leftover windows");
    gui.snapshot(&gw).await.expect("snapshot");

    // 4–7. Launch Notepad and type via production Shell path
    let task = shell
        .submit_intent("Open Notepad and type Hello CognyxOS")
        .await
        .unwrap();
    let inspected = wait_shell(&shell, &task.task_id).await;
    assert_eq!(
        inspected.status, "completed",
        "kernel path failed: {:?}",
        inspected.error
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    let owned = gui.discover_owned(&gw).await.expect("owned window");
    gui.verify_focus(&gw, &owned.window_id)
        .await
        .expect("focus");
    gui.verify_text(&gw, &owned.window_id, common::EXPECTED_TEXT)
        .await
        .expect("text verification");

    // 8–10. Save and verify file in environment workspace
    let _ = gui.save_owned(&gw, &owned.window_id).await;
    let doc_content = std::fs::read_to_string(&gui.document).unwrap_or_default();
    assert!(
        doc_content.contains(common::EXPECTED_TEXT),
        "file must contain typed text, got: {doc_content}"
    );

    // 11–13. Stop/destroy environment and cleanup
    env_mgr.stop(&env_id).await.expect("stop environment");
    assert_eq!(
        env_mgr.state_of(&env_id).await.unwrap(),
        EnvironmentState::Stopped
    );
    env_mgr.destroy(&env_id).await.expect("destroy environment");

    common::GuiTestSession {
        test_id,
        harness: gui,
    }
    .finish(&gw, Ok(()))
    .await
    .expect("cleanup");

    let logs = env_mgr.operation_logs().await;
    assert!(logs.iter().any(|l| l.operation == "start" && l.status == "success"));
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
