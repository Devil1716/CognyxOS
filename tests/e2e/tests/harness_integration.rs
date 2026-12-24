//! Intent → Planner → Harness → Gateway (no GUI).

use cognyx_agent_kernel::AgentKernelServer;
use cognyx_proto::cognyx::services::agent::v1::agent_kernel_service_server::AgentKernelService;
use cognyx_proto::cognyx::services::agent::v1::{SubmitTaskRequest, TaskHandle};
use std::sync::Arc;
use std::time::Duration;
use tonic::Request;

#[tokio::test]
async fn intent_planner_harness_gateway_records_trajectory() {
    let server = Arc::new(AgentKernelServer::new());
    let handle = server
        .submit_task(Request::new(SubmitTaskRequest {
            meta: None,
            cap: None,
            prompt: "Open ZyxxNotAnApp999".into(),
            priority: 5,
        }))
        .await
        .unwrap()
        .into_inner();

    // Wait until harness turn finishes (task fails on missing app or completes planning path).
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let task = server
            .get_task_status(Request::new(TaskHandle {
                task_id: handle.task_id.clone(),
                status: 0,
                submitted_at: None,
            }))
            .await
            .unwrap()
            .into_inner();
        // Failed=6 or Completed=7 in proto TaskState (check numeric via status field)
        if task.status != 2 && task.status != 3 {
            // not Running/Ready forever — accept Failed/Completed/Cancelled
            if task.status >= 5 {
                break;
            }
        }
    }

    let session_id = server
        .last_harness_session
        .lock()
        .unwrap()
        .clone()
        .expect("harness session must be set by submit_task");
    let events = server.harness.trajectory_events(&session_id).unwrap();
    assert!(
        events.iter().any(|e| e.event_type == "session.created"),
        "expected session.created"
    );
    assert!(
        events.iter().any(|e| e.event_type == "turn.started"),
        "expected turn.started — proves Harness wraps execution"
    );
    assert!(
        events
            .iter()
            .any(|e| e.event_type == "plan.created" || e.event_type == "capability.requested"),
        "expected plan or capability events: {:?}",
        events.iter().map(|e| &e.event_type).collect::<Vec<_>>()
    );
}
