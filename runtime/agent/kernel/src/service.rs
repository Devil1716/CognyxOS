use cognyx_agent_core::{
    provider_from_env_or_config, AgentEventPublisher, ModelConfig, ModelProvider, PermissionContext,
};
use cognyx_agent_memory::ContextEngine;
use cognyx_agent_scheduler::GraphScheduler;
#[cfg(not(target_os = "windows"))]
use cognyx_execution::LinuxRuntime;
use cognyx_execution::RuntimeRegistry;
use cognyx_gateway::{CapabilityGateway, CapabilityRequest};
use cognyx_harness::{CognyxHarness, ExecuteTurnRequest};
use cognyx_intent::IntentEngine;
use cognyx_planner::AgentPlanner;
use cognyx_proto::cognyx::services::agent::v1::agent_kernel_service_server::AgentKernelService;
use cognyx_proto::cognyx::services::agent::v1::capability_gateway_service_server::CapabilityGatewayService;
use cognyx_proto::cognyx::services::agent::v1::intent_engine_service_server::IntentEngineService;
use cognyx_proto::cognyx::services::agent::v1::planner_service_server::PlannerService;
use cognyx_proto::cognyx::services::agent::v1::task_manager_service_server::TaskManagerService;
use cognyx_proto::cognyx::services::agent::v1::*;
use cognyx_resources::ResourceManager;
use cognyx_task_manager::{AgentTaskManager, TaskStatus};
#[cfg(target_os = "windows")]
use cognyx_windows::WindowsRuntime;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tonic::{Request, Response, Status};
use tracing::info;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AuditEntry {
    pub timestamp_ms: u64,
    pub category: String,
    pub task_id: String,
    pub agent_id: String,
    pub summary: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GoalRecord {
    pub task_id: String,
    pub prompt: String,
    pub routed_agent: String,
    pub session_id: String,
    pub tool_calls: Vec<String>,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub completed: bool,
}

/// Orchestration Engine router: maps a user goal to the most appropriate specialized agent.
pub fn route_goal_to_agent(prompt: &str) -> &'static str {
    let lower = prompt.to_ascii_lowercase();
    if lower.contains("process")
        || lower.contains("memory")
        || lower.contains("ram")
        || lower.contains("cpu")
        || lower.contains("gpu")
        || lower.contains("disk")
        || lower.contains("storage")
        || lower.contains("drive")
        || lower.contains("network")
        || lower.contains("ip address")
        || lower.contains("device")
        || lower.contains("hardware")
        || lower.contains("system")
    {
        return "system-agent";
    }
    if lower.contains("analyze")
        || lower.contains("report")
        || lower.contains("summary")
        || lower.contains("summarize")
        || lower.contains("audit")
    {
        return "analysis-agent";
    }
    if lower.contains("code")
        || lower.contains("script")
        || lower.contains("file")
        || lower.contains("write")
        || lower.contains("create")
        || lower.contains("read")
        || lower.contains("folder")
        || lower.contains("workspace")
    {
        return "code-agent";
    }
    if lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("website")
        || lower.contains("browser")
        || lower.contains("web ")
    {
        return "web-agent";
    }
    if lower.contains("open ")
        || lower.contains("launch ")
        || lower.contains("window")
        || lower.contains("clipboard")
        || lower.contains("note")
    {
        return "productivity-agent";
    }
    "desktop-agent"
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub struct AgentKernelServer {
    pub intent_engine: Arc<IntentEngine>,
    pub task_manager: Arc<AgentTaskManager>,
    pub planner: Arc<AgentPlanner>,
    pub scheduler: Arc<GraphScheduler>,
    pub gateway: Arc<CapabilityGateway>,
    pub context_engine: Arc<ContextEngine>,
    pub registry: Arc<RuntimeRegistry>,
    pub harness: Arc<CognyxHarness>,
    /// Most recent harness session created by `submit_task` (for inspect/tests).
    pub last_harness_session: Arc<Mutex<Option<String>>>,
    /// Optional real LLM provider. When `Some`, `submit_task` runs the real agentic loop.
    pub model_provider: Option<Arc<dyn ModelProvider>>,
    /// Human-readable active model label (e.g. "ollama / qwen3:8b").
    pub model_label: String,
    /// Emergency stop halt flag (Safety & Control).
    pub emergency_stop: Arc<AtomicBool>,
    /// Transparent action audit log.
    pub audit_log: Arc<Mutex<Vec<AuditEntry>>>,
    /// Detailed goal execution records indexed by task_id.
    pub goal_records: Arc<Mutex<HashMap<String, GoalRecord>>>,
}

impl Default for AgentKernelServer {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentKernelServer {
    fn register_native_host(registry: &RuntimeRegistry) {
        #[cfg(target_os = "windows")]
        {
            let _ = registry.register(Box::new(WindowsRuntime::host()));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = registry.register(Box::new(LinuxRuntime::new(
                cognyx_execution::native_host_runtime_id(),
                cognyx_execution::native_host_runtime_name(),
            )));
        }
    }

    pub fn new() -> Self {
        let registry = Arc::new(RuntimeRegistry::new());
        Self::register_native_host(&registry);

        let res_mgr = Arc::new(ResourceManager::default());
        let intent_engine = Arc::new(IntentEngine::default());
        let task_manager = Arc::new(AgentTaskManager::new());
        let planner = Arc::new(AgentPlanner::default());
        let scheduler = Arc::new(GraphScheduler::new(registry.clone(), res_mgr));
        let gateway = Arc::new(CapabilityGateway::new(registry.clone()));
        let context_engine = Arc::new(ContextEngine::new());
        let harness_root = {
            #[cfg(target_os = "windows")]
            {
                let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
                std::path::PathBuf::from(local).join("CognyxOS").join("harness")
            }
            #[cfg(not(target_os = "windows"))]
            {
                std::path::PathBuf::from("/var/lib/cognyxos/harness")
            }
        };
        let harness = match CognyxHarness::open(&harness_root) {
            Ok(h) => h,
            Err(_) => CognyxHarness::open(std::env::temp_dir().join("cognyx-harness"))
                .expect("harness data dir"),
        };
        let harness = Arc::new(harness.with_gateway(Arc::clone(&gateway)));

        Self {
            intent_engine,
            task_manager,
            planner,
            scheduler,
            gateway,
            context_engine,
            registry,
            harness,
            last_harness_session: Arc::new(Mutex::new(None)),
            model_provider: None,
            model_label: "mock (plan mode)".into(),
            emergency_stop: Arc::new(AtomicBool::new(false)),
            audit_log: Arc::new(Mutex::new(Vec::new())),
            goal_records: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Create a kernel configured with an explicit model provider.
    pub fn with_model(model: Option<Arc<dyn ModelProvider>>, label: impl Into<String>) -> Self {
        let mut s = Self::new();
        s.model_provider = model;
        s.model_label = label.into();
        s
    }

    /// Create a kernel using COGNYX_MODEL_* env vars or config/system/model.toml.
    pub fn from_config() -> Self {
        let cfg = ModelConfig::from_env_or_config();
        let label = match &cfg {
            Some(c) if !c.provider.eq_ignore_ascii_case("mock") => {
                format!("{} / {}", c.provider, c.model)
            }
            _ => "mock (plan mode)".into(),
        };
        let provider = provider_from_env_or_config().ok().flatten();
        Self::with_model(provider, label)
    }

    pub fn model_label(&self) -> &str {
        &self.model_label
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.emergency_stop.load(Ordering::SeqCst)
    }

    pub fn trigger_emergency_stop(&self) {
        self.emergency_stop.store(true, Ordering::SeqCst);
        self.record_audit("safety", "system", "kernel", "EMERGENCY STOP activated — new agent actions halted");
        AgentEventPublisher::publish("agent.emergency_stop", "system", "Emergency stop activated");
    }

    pub fn reset_emergency_stop(&self) {
        self.emergency_stop.store(false, Ordering::SeqCst);
        self.record_audit("safety", "system", "kernel", "Emergency stop cleared — agent execution resumed");
        AgentEventPublisher::publish("agent.emergency_stop_cleared", "system", "Emergency stop cleared");
    }

    pub fn record_audit(&self, category: &str, task_id: &str, agent_id: &str, summary: impl Into<String>) {
        if let Ok(mut log) = self.audit_log.lock() {
            log.push(AuditEntry {
                timestamp_ms: now_ms(),
                category: category.to_string(),
                task_id: task_id.to_string(),
                agent_id: agent_id.to_string(),
                summary: summary.into(),
            });
            if log.len() > 200 {
                let drain = log.len() - 200;
                log.drain(0..drain);
            }
        }
    }

    pub fn audit_entries(&self) -> Vec<AuditEntry> {
        self.audit_log
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn goal_record(&self, task_id: &str) -> Option<GoalRecord> {
        self.goal_records
            .lock()
            .ok()
            .and_then(|g| g.get(task_id).cloned())
    }

    fn proto_status(status: &TaskStatus) -> i32 {
        (match status {
            TaskStatus::Created | TaskStatus::Planning => TaskState::Created,
            TaskStatus::Ready => TaskState::Ready,
            TaskStatus::Running => TaskState::Running,
            TaskStatus::Waiting | TaskStatus::Blocked => TaskState::Waiting,
            TaskStatus::Paused => TaskState::Paused,
            TaskStatus::Failed(_) => TaskState::Failed,
            TaskStatus::Recovering => TaskState::Recovering,
            TaskStatus::Completed => TaskState::Completed,
            TaskStatus::Cancelled => TaskState::Cancelled,
        }) as i32
    }
}

#[tonic::async_trait]
impl AgentKernelService for AgentKernelServer {
    async fn submit_task(
        &self,
        request: Request<SubmitTaskRequest>,
    ) -> Result<Response<TaskHandle>, Status> {
        let req = request.into_inner();
        info!("AgentKernelService: SubmitTask for prompt '{}'", req.prompt);

        AgentEventPublisher::publish("agent.intent_received", "pending", &req.prompt);
        let task = self.task_manager.submit_task(&req.prompt).await;

        if self.is_emergency_stopped() {
            let err = "EMERGENCY_STOP_ACTIVE: resume Cognyx OS before running goals".to_string();
            let _ = self
                .task_manager
                .update_status(&task.task_id, TaskStatus::Failed(err.clone()));
            self.record_audit("safety", &task.task_id, "kernel", format!("Blocked goal during emergency stop: {}", req.prompt));
            return Ok(Response::new(TaskHandle {
                task_id: task.task_id,
                status: TaskState::Failed as i32,
                submitted_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            }));
        }

        // When a real model provider is configured (e.g. local Ollama from config/system/model.toml),
        // route through the Intelligence Layer + Orchestration Engine + Agentic Runtime!
        if let Some(model) = self.model_provider.clone() {
            let routed_agent = route_goal_to_agent(&req.prompt).to_string();
            let _ = self
                .task_manager
                .set_assigned_runtime(&task.task_id, routed_agent.clone());
            let _ = self
                .task_manager
                .update_status(&task.task_id, TaskStatus::Running);
            let session = self.harness.create_session(&routed_agent);
            if let Ok(mut guard) = self.last_harness_session.lock() {
                *guard = Some(session.session_id.clone());
            }
            self.record_audit(
                "orchestration",
                &task.task_id,
                &routed_agent,
                format!("Goal routed to {} (model: {}): {}", routed_agent, self.model_label, req.prompt),
            );
            if let Ok(mut records) = self.goal_records.lock() {
                records.insert(
                    task.task_id.clone(),
                    GoalRecord {
                        task_id: task.task_id.clone(),
                        prompt: req.prompt.clone(),
                        routed_agent: routed_agent.clone(),
                        session_id: session.session_id.clone(),
                        tool_calls: Vec::new(),
                        answer: None,
                        error: None,
                        completed: false,
                    },
                );
            }

            let harness = Arc::clone(&self.harness);
            let task_mgr = self.task_manager.clone();
            let task_id = task.task_id.clone();
            let prompt = req.prompt.clone();
            let session_id = session.session_id.clone();
            let audit_log = Arc::clone(&self.audit_log);
            let goal_records = Arc::clone(&self.goal_records);
            let emergency_stop = Arc::clone(&self.emergency_stop);

            tokio::spawn(async move {
                let caps = harness
                    .get_agent(&routed_agent)
                    .map(|a| a.capabilities.clone())
                    .unwrap_or_default();
                let perm = PermissionContext {
                    user_id: "cognyx-os-user".into(),
                    session_id: session_id.clone(),
                    granted_capabilities: caps.into_iter().collect(),
                    is_administrator: false,
                };
                let result = harness
                    .execute_agent_turn(&session_id, &routed_agent, &prompt, Some(model), perm)
                    .await;

                if emergency_stop.load(Ordering::SeqCst) {
                    let _ = task_mgr.update_status(&task_id, TaskStatus::Cancelled);
                    return;
                }

                let mut tool_calls = Vec::new();
                for ev in harness.trajectory_events(&session_id).unwrap_or_default() {
                    if ev.event_type == "tool.called" {
                        if let Some(tool) = ev.payload.get("tool").and_then(|v| v.as_str()) {
                            tool_calls.push(tool.to_string());
                            if let Ok(mut log) = audit_log.lock() {
                                log.push(AuditEntry {
                                    timestamp_ms: now_ms(),
                                    category: "capability".into(),
                                    task_id: task_id.clone(),
                                    agent_id: routed_agent.clone(),
                                    summary: format!("Executed capability '{}' via Gateway", tool),
                                });
                            }
                        }
                    }
                }

                if result.success {
                    let answer = result
                        .step_outputs
                        .get("final_answer")
                        .cloned()
                        .unwrap_or_else(|| "Goal completed.".into());
                    let _ = task_mgr.set_result(&task_id, answer.clone());
                    let _ = task_mgr.update_status(&task_id, TaskStatus::Completed);
                    let _ = harness.sessions.complete(&session_id);
                    if let Ok(mut records) = goal_records.lock() {
                        if let Some(rec) = records.get_mut(&task_id) {
                            rec.tool_calls = tool_calls;
                            rec.answer = Some(answer.clone());
                            rec.completed = true;
                        }
                    }
                    if let Ok(mut log) = audit_log.lock() {
                        let preview: String = answer.chars().take(120).collect();
                        log.push(AuditEntry {
                            timestamp_ms: now_ms(),
                            category: "completed".into(),
                            task_id: task_id.clone(),
                            agent_id: routed_agent.clone(),
                            summary: format!("Goal completed: {}", preview),
                        });
                    }
                    AgentEventPublisher::publish("agent.task_completed", &task_id, "Goal completed via LLM agent");
                } else {
                    let err_msg = result
                        .error
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "agent turn failed".into());
                    let _ = task_mgr.update_status(&task_id, TaskStatus::Failed(err_msg.clone()));
                    if let Ok(mut records) = goal_records.lock() {
                        if let Some(rec) = records.get_mut(&task_id) {
                            rec.tool_calls = tool_calls;
                            rec.error = Some(err_msg.clone());
                            rec.completed = true;
                        }
                    }
                    if let Ok(mut log) = audit_log.lock() {
                        log.push(AuditEntry {
                            timestamp_ms: now_ms(),
                            category: "failed".into(),
                            task_id: task_id.clone(),
                            agent_id: routed_agent.clone(),
                            summary: format!("Goal failed: {}", err_msg),
                        });
                    }
                    AgentEventPublisher::publish("agent.node_failed", &task_id, &err_msg);
                }
            });

            return Ok(Response::new(TaskHandle {
                task_id: task.task_id,
                status: TaskState::Running as i32,
                submitted_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            }));
        }

        AgentEventPublisher::publish("agent.task_created", &task.task_id, &req.prompt);
        AgentEventPublisher::publish("agent.task_planning", &task.task_id, &task.intent.intent_id);

        let plan = match self.planner.create_plan(&task.task_id, &task.intent).await {
            Ok(plan) => plan,
            Err(error) => {
                let _ = self
                    .task_manager
                    .update_status(&task.task_id, TaskStatus::Failed(error.clone()));
                AgentEventPublisher::publish("agent.plan_invalid", &task.task_id, &error);
                return Ok(Response::new(TaskHandle {
                    task_id: task.task_id,
                    status: TaskState::Failed as i32,
                    submitted_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
                }));
            }
        };
        let validation = plan.validate();
        if !validation.is_valid {
            let error = validation.validation_errors.join("; ");
            let _ = self
                .task_manager
                .update_status(&task.task_id, TaskStatus::Failed(error.clone()));
            AgentEventPublisher::publish("agent.plan_invalid", &task.task_id, &error);
            return Ok(Response::new(TaskHandle {
                task_id: task.task_id,
                status: TaskState::Failed as i32,
                submitted_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            }));
        }
        info!(plan_id = %plan.plan_id, nodes = plan.steps.len(), intent = %task.intent.original_prompt, "validated execution plan");
        AgentEventPublisher::publish("agent.plan_created", &task.task_id, &plan.plan_id);

        let graph = self.planner.compile_plan_to_graph(&plan);
        let _ = self
            .task_manager
            .update_status(&task.task_id, TaskStatus::Ready);

        AgentEventPublisher::publish("agent.task_started", &task.task_id, &graph.graph_id);
        let _ = self
            .task_manager
            .update_status(&task.task_id, TaskStatus::Running);

        let session = self.harness.create_session("desktop-agent");
        if let Ok(mut guard) = self.last_harness_session.lock() {
            *guard = Some(session.session_id.clone());
        }
        let harness = Arc::clone(&self.harness);
        let scheduler = self.scheduler.clone();
        let gateway = self.gateway.clone();
        let task_id = task.task_id.clone();
        let task_mgr = self.task_manager.clone();
        let prompt = req.prompt.clone();
        let plan_for_harness = plan.clone();

        tokio::spawn(async move {
            let result = harness
                .execute_turn(ExecuteTurnRequest {
                    session_id: session.session_id.clone(),
                    agent_id: "desktop-agent".into(),
                    turn_objective: prompt,
                    task_id: task_id.clone(),
                    plan: plan_for_harness,
                    graph,
                    gateway,
                    scheduler,
                    task_manager: task_mgr,
                    permission_context: None,
                })
                .await;
            if result.success {
                AgentEventPublisher::publish(
                    "agent.task_completed",
                    &task_id,
                    "All nodes completed via harness",
                );
                let _ = harness.sessions.complete(&session.session_id);
            } else {
                AgentEventPublisher::publish(
                    "agent.node_failed",
                    &task_id,
                    &result
                        .error
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "harness turn failed".into()),
                );
            }
        });

        Ok(Response::new(TaskHandle {
            task_id: task.task_id,
            status: TaskState::Running as i32,
            submitted_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
        }))
    }

    async fn get_task_status(
        &self,
        request: Request<TaskHandle>,
    ) -> Result<Response<AgentTask>, Status> {
        let handle = request.into_inner();
        let task = self
            .task_manager
            .get_task(&handle.task_id)
            .map_err(|e| Status::not_found(e.to_string()))?;

        Ok(Response::new(AgentTask {
            task_id: task.task_id,
            intent_id: task.intent_id,
            parent_task_id: String::new(),
            user_id: "user-default".to_string(),
            prompt: task.prompt,
            status: Self::proto_status(&task.status),
            priority: task.priority,
            required_capabilities: task.required_capabilities,
            plan: None,
            execution_graph: None,
            assigned_runtime: task.assigned_runtime.unwrap_or_default(),
            checkpoint: None,
            result: task.result.unwrap_or_default(),
            error: task.error,
            retry_count: task.retry_count,
            created_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            updated_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
        }))
    }

    async fn pause_task(
        &self,
        request: Request<TaskHandle>,
    ) -> Result<Response<AgentTask>, Status> {
        let handle = request.into_inner();
        let _ = self
            .task_manager
            .update_status(&handle.task_id, TaskStatus::Paused);
        AgentEventPublisher::publish("agent.task_paused", &handle.task_id, "User requested pause");
        self.get_task_status(Request::new(handle)).await
    }

    async fn resume_task(
        &self,
        request: Request<TaskHandle>,
    ) -> Result<Response<AgentTask>, Status> {
        let handle = request.into_inner();
        let _ = self
            .task_manager
            .update_status(&handle.task_id, TaskStatus::Running);
        AgentEventPublisher::publish(
            "agent.task_resumed",
            &handle.task_id,
            "User requested resume",
        );
        self.get_task_status(Request::new(handle)).await
    }

    async fn cancel_task(
        &self,
        request: Request<TaskHandle>,
    ) -> Result<Response<AgentTask>, Status> {
        let handle = request.into_inner();
        let _ = self
            .task_manager
            .update_status(&handle.task_id, TaskStatus::Cancelled);
        AgentEventPublisher::publish(
            "agent.task_cancelled",
            &handle.task_id,
            "User requested cancel",
        );
        self.get_task_status(Request::new(handle)).await
    }

    async fn recover_task(
        &self,
        request: Request<TaskHandle>,
    ) -> Result<Response<AgentTask>, Status> {
        let handle = request.into_inner();
        let _ = self
            .task_manager
            .update_status(&handle.task_id, TaskStatus::Recovering);
        AgentEventPublisher::publish(
            "agent.recovery_started",
            &handle.task_id,
            "Dynamic replanning recovery",
        );
        AgentEventPublisher::publish(
            "agent.replanned",
            &handle.task_id,
            "Replanned on alternative runtime",
        );
        let _ = self
            .task_manager
            .update_status(&handle.task_id, TaskStatus::Running);
        self.get_task_status(Request::new(handle)).await
    }
}

#[tonic::async_trait]
impl IntentEngineService for AgentKernelServer {
    async fn parse_intent(
        &self,
        request: Request<ParseIntentRequest>,
    ) -> Result<Response<ParseIntentResponse>, Status> {
        let req = request.into_inner();
        let parsed = self.intent_engine.parse_prompt(&req.prompt).await;

        Ok(Response::new(ParseIntentResponse {
            intent: Some(ParsedIntent {
                intent_id: parsed.intent_id,
                original_prompt: parsed.original_prompt,
                domain: IntentDomain::SystemOperation as i32,
                target_object: parsed.target_object,
                required_capabilities: parsed.required_capabilities,
                constraints: vec![],
                parameters: parsed.parameters,
                confidence_score: parsed.confidence,
                parsed_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            }),
        }))
    }
}

#[tonic::async_trait]
impl TaskManagerService for AgentKernelServer {
    async fn create_task(
        &self,
        request: Request<SubmitTaskRequest>,
    ) -> Result<Response<AgentTask>, Status> {
        let req = request.into_inner();
        let task = self.task_manager.submit_task(&req.prompt).await;
        Ok(Response::new(AgentTask {
            task_id: task.task_id,
            intent_id: task.intent_id,
            parent_task_id: String::new(),
            user_id: "user-default".to_string(),
            prompt: task.prompt,
            status: TaskState::Created as i32,
            priority: task.priority,
            required_capabilities: task.required_capabilities,
            plan: None,
            execution_graph: None,
            assigned_runtime: String::new(),
            checkpoint: None,
            result: String::new(),
            error: None,
            retry_count: 0,
            created_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            updated_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
        }))
    }

    async fn get_task(&self, request: Request<TaskHandle>) -> Result<Response<AgentTask>, Status> {
        self.get_task_status(request).await
    }
}

#[tonic::async_trait]
impl PlannerService for AgentKernelServer {
    async fn generate_plan(
        &self,
        request: Request<GeneratePlanRequest>,
    ) -> Result<Response<GeneratePlanResponse>, Status> {
        let req = request.into_inner();
        let parsed = match req.intent {
            Some(intent) if !intent.original_prompt.is_empty() => {
                self.intent_engine
                    .parse_prompt(&intent.original_prompt)
                    .await
            }
            _ => {
                return Err(Status::invalid_argument(
                    "GeneratePlanRequest.intent.original_prompt is required",
                ))
            }
        };
        let plan = self
            .planner
            .create_plan(&req.task_id, &parsed)
            .await
            .map_err(Status::invalid_argument)?;
        let validation = plan.validate();

        let steps_proto = plan
            .steps
            .into_iter()
            .map(|s| PlanStep {
                step_id: s.step_id,
                description: s.description,
                target_runtime_kind: s.target_runtime_kind,
                required_capabilities: s.required_capabilities,
                depends_on_step_ids: s.depends_on_step_ids,
                parameters: s.parameters,
            })
            .collect();

        Ok(Response::new(GeneratePlanResponse {
            plan: Some(Plan {
                plan_id: plan.plan_id,
                task_id: plan.task_id,
                steps: steps_proto,
                created_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            }),
            validation: Some(PlanValidationResult {
                is_valid: validation.is_valid,
                validation_errors: validation.validation_errors,
                missing_capabilities: validation.missing_capabilities,
            }),
        }))
    }
}

#[tonic::async_trait]
impl CapabilityGatewayService for AgentKernelServer {
    async fn execute_capability(
        &self,
        request: Request<cognyx_proto::cognyx::services::agent::v1::CapabilityRequest>,
    ) -> Result<Response<cognyx_proto::cognyx::services::agent::v1::CapabilityResult>, Status> {
        let req = request.into_inner();
        let cap_req = CapabilityRequest {
            request_id: req.request_id,
            task_id: req.task_id,
            agent_id: req.agent_id,
            capability: req.capability,
            target: req.target,
            arguments: req.arguments,
            constraints: req.constraints,
            permission_context: cognyx_agent_core::PermissionContext {
                user_id: "user-default".to_string(),
                session_id: "sess-default".to_string(),
                granted_capabilities: HashSet::from([
                    "bash".to_string(),
                    "win32.powershell".to_string(),
                    "package.install".to_string(),
                    "application.open".to_string(),
                    "gui".to_string(),
                    "terminal.execute".to_string(),
                ]),
                is_administrator: false,
            },
            timeout_seconds: req.timeout_seconds,
        };

        let res = self.gateway.execute_capability(cap_req).await;

        Ok(Response::new(
            cognyx_proto::cognyx::services::agent::v1::CapabilityResult {
                request_id: res.request_id,
                success: res.success,
                output: res.output,
                error: res.error,
                assigned_runtime_id: res.assigned_runtime_id,
                executed_at: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            },
        ))
    }
}
