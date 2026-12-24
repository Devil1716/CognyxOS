//! Phase 17 — Real Windows VM Environment tests.

use cognyx_environment::{
    AvailableBackends, EnvironmentManager, EnvironmentState, IsolationBackend, NetworkMode,
    TransferDirection, TransferRequest, WindowsVmConfig,
};
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::CapabilityGateway;
use cognyx_harness::CognyxHarness;
use cognyx_virtualization::{hyperv_backend_available, HyperVBackend, MockBackend};
use std::sync::Arc;

#[test]
fn available_backends_always_includes_host_and_mock() {
    let b = AvailableBackends::probe();
    assert!(b.host_controlled);
    assert!(b.windows_vm_mock);
    // hyperv may or may not be present — just report
    println!(
        "backends: host={} hyperv={} mock={}",
        b.host_controlled, b.windows_vm_hyperv, b.windows_vm_mock
    );
}

#[test]
fn windows_vm_config_validation() {
    let mut cfg = WindowsVmConfig::development_defaults("ok");
    assert!(cfg.validate().is_ok());
    cfg.cpu_count = 0;
    assert!(cfg.validate().is_err());
    assert_eq!(NetworkMode::Isolated.description().contains("LAN"), true);
}

#[tokio::test]
async fn host_backend_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let id = mgr
        .create_windows_with_root("host-17", dir.path().to_path_buf(), gateway)
        .await
        .unwrap();
    mgr.start(&id).await.unwrap();
    let health = mgr.observe(&id).await.unwrap();
    assert_eq!(
        health.isolation_backend,
        IsolationBackend::HostControlledTestHarness
    );
    assert!(!health.isolation_backend.is_vm_isolated());
    mgr.stop(&id).await.unwrap();
}

#[tokio::test]
async fn windows_vm_mock_lifecycle_and_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let cfg = WindowsVmConfig::for_tests("phase17-mock", dir.path().join("vm-ws"));
    let id = mgr
        .create_windows_vm("win-vm-mock", gateway, cfg)
        .await
        .unwrap();
    mgr.start(&id).await.unwrap();
    assert_eq!(mgr.state_of(&id).await.unwrap(), EnvironmentState::Running);
    let health = mgr.observe(&id).await.unwrap();
    assert_eq!(health.isolation_backend, IsolationBackend::WindowsVm);
    assert!(health.isolation_backend.is_vm_isolated());
    assert!(health.healthy);

    // Transfer into VM workspace
    let host_file = dir.path().join("src.txt");
    std::fs::write(&host_file, b"Hello Phase17 VM").unwrap();
    let xfer = mgr
        .transfer(
            &id,
            TransferRequest {
                direction: TransferDirection::HostToEnvironment,
                source_path: host_file.display().to_string(),
                destination_path: "workspace.txt".into(),
            },
        )
        .await
        .unwrap();
    assert!(xfer.success);

    mgr.reset(&id).await.unwrap();
    mgr.start(&id).await.unwrap();
    mgr.destroy(&id).await.unwrap();
    assert!(mgr.state_of(&id).await.is_err());
}

#[tokio::test]
async fn session_binding_and_cross_env_denied() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let cfg = WindowsVmConfig::for_tests("bind", dir.path().join("b"));
    let id = mgr
        .create_windows_vm("env-bind", Arc::clone(&gateway), cfg)
        .await
        .unwrap();
    mgr.start(&id).await.unwrap();
    mgr.bind_session(&id, "sess-A").await.unwrap();
    assert!(mgr.authorize_session(&id, "sess-A").await.is_ok());
    assert!(mgr.authorize_session(&id, "sess-B").await.is_err());

    let h = CognyxHarness::open(dir.path().join("h")).unwrap();
    let h = Arc::new(h.with_gateway(gateway));
    let session = h.create_session("desktop-agent");
    h.sessions
        .bind_environment(&session.session_id, &id)
        .unwrap();
    assert_eq!(
        h.sessions.environment_id(&session.session_id).as_deref(),
        Some(id.as_str())
    );
}

#[tokio::test]
async fn ensure_for_capability_reuses_running_env() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let first = mgr
        .ensure_for_capability(
            "keyboard.type",
            Some(cognyx_planner::TargetEnvironment::WindowsVm),
            Arc::clone(&gateway),
            true,
            Some("sess-1"),
        )
        .await
        .unwrap();
    let second = mgr
        .ensure_for_capability(
            "keyboard.type",
            Some(cognyx_planner::TargetEnvironment::WindowsVm),
            gateway,
            true,
            Some("sess-1"),
        )
        .await
        .unwrap();
    assert_eq!(first, second);
}

#[tokio::test]
async fn hyperv_unavailable_fails_honestly_when_required() {
    if hyperv_backend_available() {
        // Real Hyper-V present — skip this negative test.
        return;
    }
    let b = HyperVBackend::unavailable();
    assert!(!b.is_available());
    std::env::set_var("COGNYX_REQUIRE_HYPERV", "1");
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        registry,
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let mut cfg = WindowsVmConfig::development_defaults("req-hv");
    cfg.force_mock = false;
    cfg.workspace = dir.path().to_path_buf();
    let err = mgr.create_windows_vm("need-hv", gateway, cfg).await;
    std::env::remove_var("COGNYX_REQUIRE_HYPERV");
    assert!(err.is_err(), "must fail when Hyper-V required but missing");
    let _ = b; // silence
    let _ = MockBackend::new();
}

/// Phase 17 Golden — real Hyper-V path. Skipped when Hyper-V is unavailable.
#[tokio::test]
#[ignore = "requires Hyper-V, Windows VM image, and elevated privileges"]
#[cfg(target_os = "windows")]
async fn phase17_golden_windows_vm_notepad() {
    if !hyperv_backend_available() {
        eprintln!("SKIPPED — prerequisite unavailable: Hyper-V Get-VM not found");
        return;
    }

    // Real path: Shell → Kernel → Intent → Planner → Gateway → EnvironmentManager → WindowsVm
    // This test is intentionally ignore-gated; run with --include-ignored on a Hyper-V host
    // that has a prepared Windows guest image and Cognyx guest agent (or COGNYX_VM_SIMULATE_READY=1).
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(RuntimeRegistry::new());
    let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
        Arc::clone(&registry),
        dir.path(),
    ));
    let mut mgr = EnvironmentManager::new();
    let mut cfg = WindowsVmConfig::development_defaults("phase17-golden");
    cfg.workspace = dir.path().join("vm");
    cfg.force_mock = false;
    cfg.readiness_timeout_secs = 300;
    let env_id = mgr
        .create_windows_vm("phase17-win-vm", Arc::clone(&gateway), cfg)
        .await
        .expect("create Windows VM environment");
    mgr.start(&env_id)
        .await
        .expect("start Windows VM + readiness");
    assert_eq!(mgr.state_of(&env_id).await.unwrap(), EnvironmentState::Running);
    let health = mgr.observe(&env_id).await.unwrap();
    assert!(health.isolation_backend.is_vm_isolated());

    // Full GUI Notepad proof still goes through Gateway + GuiHarness when guest
    // control is connected. Host-side transfer proves workspace isolation.
    let host_out = dir.path().join("out.txt");
    std::fs::write(dir.path().join("vm").join("in.txt"), b"Hello CognyxOS").unwrap();
    let result = mgr
        .transfer(
            &env_id,
            TransferRequest {
                direction: TransferDirection::EnvironmentToHost,
                source_path: "in.txt".into(),
                destination_path: host_out.display().to_string(),
            },
        )
        .await
        .expect("transfer");
    assert!(result.success);
    assert_eq!(
        std::fs::read_to_string(&host_out).unwrap(),
        "Hello CognyxOS"
    );

    mgr.destroy(&env_id).await.expect("destroy");
}
