//! Agent loop — PlanExecution (Phase 13.5) and model-driven AgentLoop profiles.

use crate::agent::AgentDefinition;
use crate::approval_manager::SharedApprovalManager;
use crate::context::{AssembleContextRequest, ContextDomainHint, ContextManager};
use crate::decision::{AgentAction, DecisionParser};
use crate::events::EventBus;
use crate::failure::HarnessFailure;
use crate::lifecycle::AgentLifecycle;
use crate::metrics::HarnessMetrics;
use crate::modes::{ExecutionMode, ExecutionModeManager};
use crate::observation::{ObservationEngine, ObservationKind, ObservationRequest};
use crate::persistence::{load_turn, persist_turn, persist_world_state};
use crate::recovery::HarnessRecoveryEngine;
use crate::session::SessionManager;
use crate::step::{Step, StepKind};
use crate::tool_catalog::ToolCatalog;
use crate::tool_runtime::{ToolCall, ToolRuntime};
use crate::trajectory::TrajectoryStore;
use crate::turn::Turn;
use crate::verification::{VerificationEngine, VerificationOutcome, VerificationSpec};
use crate::world_state::WorldState;
use cognyx_agent_core::{
    policy_fingerprint, AgentEventKind, MockModelProvider, ModelProvider, ModelRequest,
    PermissionContext, TurnCheckpoint,
};
use cognyx_capability::Idempotency;
use cognyx_agent_scheduler::GraphScheduler;
use cognyx_gateway::CapabilityGateway;
use cognyx_planner::{ExecutionGraph, Plan};
use cognyx_task_manager::{AgentTaskManager, TaskStatus};
use dashmap::DashMap;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::info;

#[derive(Clone, Debug)]
pub struct AgentLoopConfig {
    pub max_steps: usize,
    pub timeout: Duration,
    pub retry_count: u32,
    pub max_tool_calls: usize,
    pub verification_required: bool,
}

impl Default for AgentLoopConfig {
    fn default() -> Self {
        Self {
            max_steps: 32,
            timeout: Duration::from_secs(300),
            retry_count: 2,
            max_tool_calls: 64,
            verification_required: true,
        }
    }
}

pub struct ExecuteTurnRequest {
    pub session_id: String,
    pub agent_id: String,
    pub turn_objective: String,
    pub task_id: String,
    pub plan: Plan,
    pub graph: ExecutionGraph,
    pub gateway: Arc<CapabilityGateway>,
    pub scheduler: Arc<GraphScheduler>,
    pub task_manager: Arc<AgentTaskManager>,
    pub permission_context: Option<PermissionContext>,
}

/// Model used when a caller does not pass one explicitly.
///
/// Honors COGNYX_MODEL_PROVIDER (ollama, openai, openai_compatible). Falls back to the
/// mock provider only when no provider is configured, so existing tests are unchanged.
/// A configured provider that cannot be built fails the turn instead of silently
/// answering with the mock.
pub fn default_model_provider() -> Result<Arc<dyn ModelProvider>, HarnessFailure> {
    match cognyx_agent_core::provider_from_env() {
        Ok(Some(p)) => Ok(p),
        Ok(None) => Ok(Arc::new(MockModelProvider::default()) as Arc<dyn ModelProvider>),
        Err(e) => Err(HarnessFailure::ModelFailure(e)),
    }
}
pub struct ExecuteAgentTurnRequest {
    pub session_id: String,
    pub agent_id: String,
    pub objective: String,
    pub tools: Arc<ToolRuntime>,
    pub model: Option<Arc<dyn ModelProvider>>,
    pub mode: ExecutionMode,
    pub permission_context: PermissionContext,
    pub context: Arc<ContextManager>,
    pub verification: VerificationEngine,
    pub agent: Option<AgentDefinition>,
    pub catalog: ToolCatalog,
    pub domain_hint: ContextDomainHint,
    pub world_states: Option<Arc<DashMap<String, WorldState>>>,
    pub observation: Option<Arc<ObservationEngine>>,
    pub approval_manager: Option<SharedApprovalManager>,
    pub data_dir: Option<PathBuf>,
}

pub struct ResumePendingActionRequest {
    pub action_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub tools: Arc<ToolRuntime>,
    pub model: Option<Arc<dyn ModelProvider>>,
    pub mode: ExecutionMode,
    pub permission_context: PermissionContext,
    pub context: Arc<ContextManager>,
    pub verification: VerificationEngine,
    pub agent: Option<AgentDefinition>,
    pub catalog: ToolCatalog,
    pub domain_hint: ContextDomainHint,
    pub world_states: Option<Arc<DashMap<String, WorldState>>>,
    pub observation: Option<Arc<ObservationEngine>>,
    pub approval_manager: SharedApprovalManager,
    pub data_dir: PathBuf,
}

pub struct ExecuteTurnResult {
    pub turn: Turn,
    pub success: bool,
    pub error: Option<HarnessFailure>,
    pub step_outputs: HashMap<String, String>,
    pub pending: Option<String>,
}

pub struct AgentLoop {
    sessions: Arc<SessionManager>,
    trajectory: Arc<TrajectoryStore>,
    bus: Arc<EventBus>,
    config: AgentLoopConfig,
    modes: ExecutionModeManager,
    recovery: HarnessRecoveryEngine,
}

impl AgentLoop {
    pub fn new(
        sessions: Arc<SessionManager>,
        trajectory: Arc<TrajectoryStore>,
        bus: Arc<EventBus>,
        config: AgentLoopConfig,
    ) -> Self {
        Self {
            sessions,
            trajectory,
            bus,
            modes: ExecutionModeManager::new(),
            recovery: HarnessRecoveryEngine::new(config.retry_count.max(1)),
            config,
        }
    }

    /// Inherit session-bound environment_id when present (Phase 17).
    fn session_environment_id(&self, session_id: &str) -> Option<String> {
        self.sessions.environment_id(session_id)
    }

    fn emit(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        event_type: &str,
        payload: Value,
    ) {
        self.trajectory.emit(
            session_id,
            turn_id,
            step_id,
            event_type,
            payload,
            Some(&self.bus),
        );
    }

    /// Profile 1 — deterministic PlanExecution (Phase 13.5 semantics preserved).
    pub async fn execute_plan_turn(&self, req: ExecuteTurnRequest) -> ExecuteTurnResult {
        let mut turn = match self
            .sessions
            .begin_turn(&req.session_id, &req.agent_id, &req.turn_objective)
        {
            Ok(t) => t,
            Err(e) => {
                return ExecuteTurnResult {
                    turn: Turn::new(&req.session_id, &req.agent_id, &req.turn_objective),
                    success: false,
                    error: Some(HarnessFailure::ExecutionFailure(e)),
                    step_outputs: HashMap::new(),
                    pending: None,
                };
            }
        };

        self.emit(
            &req.session_id,
            Some(&turn.turn_id),
            None,
            AgentEventKind::TurnStarted.as_str(),
            json!({"objective": req.turn_objective, "task_id": req.task_id}),
        );

        let mut lifecycle = AgentLifecycle::new(self.config.retry_count);
        lifecycle.start_turn();
        lifecycle.begin_plan();
        self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);

        let mut completed = HashSet::new();
        let mut outputs = HashMap::new();
        let mut steps_run = 0usize;
        let started = Instant::now();

        loop {
            if steps_run >= self.config.max_steps {
                let err = HarnessFailure::Timeout("max_steps reached".into());
                turn.fail(err.to_string());
                self.sessions.finish_turn(&turn);
                let _ = req
                    .task_manager
                    .update_status(&req.task_id, TaskStatus::Failed(err.to_string()));
                return ExecuteTurnResult {
                    turn,
                    success: false,
                    error: Some(err),
                    step_outputs: outputs,
                    pending: None,
                };
            }
            if started.elapsed() > self.config.timeout {
                let err = HarnessFailure::Timeout("turn timeout".into());
                turn.fail(err.to_string());
                self.sessions.finish_turn(&turn);
                return ExecuteTurnResult {
                    turn,
                    success: false,
                    error: Some(err),
                    step_outputs: outputs,
                    pending: None,
                };
            }

            let ready_nodes = req.scheduler.get_ready_nodes(&req.graph, &completed);
            if ready_nodes.is_empty() {
                if completed.len() == req.graph.nodes.len() {
                    lifecycle.complete();
                    turn.complete();
                    self.sessions.finish_turn(&turn);
                    let _ = req
                        .task_manager
                        .update_status(&req.task_id, TaskStatus::Completed);
                    self.emit(
                        &req.session_id,
                        Some(&turn.turn_id),
                        None,
                        AgentEventKind::TurnCompleted.as_str(),
                        json!({}),
                    );
                    return ExecuteTurnResult {
                        turn,
                        success: true,
                        error: None,
                        step_outputs: outputs,
                        pending: None,
                    };
                }
                let err = HarnessFailure::PlanningFailure(
                    "execution graph has unsatisfied dependencies".into(),
                );
                turn.fail(err.to_string());
                self.sessions.finish_turn(&turn);
                let _ = req
                    .task_manager
                    .update_status(&req.task_id, TaskStatus::Failed(err.to_string()));
                return ExecuteTurnResult {
                    turn,
                    success: false,
                    error: Some(err),
                    step_outputs: outputs,
                    pending: None,
                };
            }

            for node in ready_nodes {
                steps_run += 1;
                let mut step = Step::capability(
                    &turn.turn_id,
                    node.required_capabilities
                        .first()
                        .cloned()
                        .unwrap_or_default(),
                    json!({"node_id": node.node_id}),
                );
                step.start();
                turn.add_step(step.step_id.clone());
                lifecycle.begin_act();
                self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
                self.emit(
                    &req.session_id,
                    Some(&turn.turn_id),
                    Some(&step.step_id),
                    AgentEventKind::StepStarted.as_str(),
                    json!({
                        "node_id": node.node_id,
                        "capability": node.required_capabilities,
                    }),
                );
                self.emit(
                    &req.session_id,
                    Some(&turn.turn_id),
                    Some(&step.step_id),
                    AgentEventKind::CapabilityRequested.as_str(),
                    json!({"capability": node.required_capabilities}),
                );

                let step_started = Instant::now();
                match req
                    .gateway
                    .dispatch_node_execution_with_outputs(&node, &outputs)
                    .await
                {
                    Ok(out) => {
                        info!(
                            task_id = %req.task_id,
                            node_id = %node.node_id,
                            duration_ms = step_started.elapsed().as_millis() as u64,
                            "harness plan step completed"
                        );
                        self.emit(
                            &req.session_id,
                            Some(&turn.turn_id),
                            Some(&step.step_id),
                            AgentEventKind::CapabilityAuthorized.as_str(),
                            json!({"node_id": node.node_id}),
                        );
                        self.emit(
                            &req.session_id,
                            Some(&turn.turn_id),
                            Some(&step.step_id),
                            AgentEventKind::ExecutionCompleted.as_str(),
                            json!({"node_id": node.node_id}),
                        );
                        step.complete(Value::String(out.clone()));
                        self.emit(
                            &req.session_id,
                            Some(&turn.turn_id),
                            Some(&step.step_id),
                            AgentEventKind::StepCompleted.as_str(),
                            json!({"node_id": node.node_id}),
                        );
                        outputs.insert(node.node_id.clone(), out);
                        completed.insert(node.node_id.clone());
                        lifecycle.begin_observe();
                        self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
                    }
                    Err(err) => {
                        let failure = if err.contains("Permission") || err.contains("DENIED") {
                            HarnessFailure::PolicyDenied(err.clone())
                        } else {
                            HarnessFailure::ExecutionFailure(err.clone())
                        };
                        lifecycle.diagnose(failure.to_string());
                        let decision = self.recovery.evaluate(
                            &failure,
                            lifecycle.replan_count(),
                            node.required_capabilities.first().map(String::as_str),
                            None,
                        );
                        self.emit_recovery(&req.session_id, Some(&turn.turn_id), &decision);
                        self.emit(
                            &req.session_id,
                            Some(&turn.turn_id),
                            Some(&step.step_id),
                            AgentEventKind::ExecutionFailed.as_str(),
                            json!({"error": err}),
                        );
                        step.fail(err.clone());
                        turn.fail(err.clone());
                        self.sessions.finish_turn(&turn);
                        let _ = req
                            .task_manager
                            .update_status(&req.task_id, TaskStatus::Failed(err));
                        return ExecuteTurnResult {
                            turn,
                            success: false,
                            error: Some(failure),
                            step_outputs: outputs,
                            pending: None,
                        };
                    }
                }
            }
        }
    }

    /// Profile 2 — model-driven loop with context, verification, and policy gates.
    pub async fn execute_model_turn(&self, req: ExecuteAgentTurnRequest) -> ExecuteTurnResult {
        let model = match req.model.clone() {
            Some(m) => m,
            None => match default_model_provider() {
                Ok(m) => m,
                Err(e) => {
                    return ExecuteTurnResult {
                        turn: Turn::new(&req.session_id, &req.agent_id, &req.objective),
                        success: false,
                        error: Some(e),
                        step_outputs: HashMap::new(),
                        pending: None,
                    };
                }
            },
        };
        let mut turn = match self
            .sessions
            .begin_turn(&req.session_id, &req.agent_id, &req.objective)
        {
            Ok(t) => t,
            Err(e) => {
                return ExecuteTurnResult {
                    turn: Turn::new(&req.session_id, &req.agent_id, &req.objective),
                    success: false,
                    error: Some(HarnessFailure::ExecutionFailure(e)),
                    step_outputs: HashMap::new(),
                    pending: None,
                };
            }
        };

        self.emit(
            &req.session_id,
            Some(&turn.turn_id),
            None,
            AgentEventKind::AgentLoopStarted.as_str(),
            json!({"objective": req.objective}),
        );

        let _metrics = HarnessMetrics::default();
        let started = Instant::now();
        let mut tool_calls = 0usize;
        let mut retries = 0u32;
        let mut tool_results: Vec<Value> = Vec::new();
        let mut verification_state: Option<String> = None;
        let mut lifecycle = AgentLifecycle::new(self.config.retry_count);
        lifecycle.start_turn();
        self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
        let capabilities: Vec<String> = req
            .catalog
            .tools()
            .iter()
            .map(|t| t.name.clone())
            .collect();

        for step_idx in 0..self.config.max_steps {
            if started.elapsed() > self.config.timeout {
                return self.fail_turn(
                    &req.session_id,
                    turn,
                    HarnessFailure::Timeout("agent loop timeout".into()),
                );
            }

            let world_summary = req
                .world_states
                .as_ref()
                .and_then(|ws| ws.get(&req.session_id))
                .map(|e| e.summary(512));

            let ctx = req.context.assemble(AssembleContextRequest {
                session_id: req.session_id.clone(),
                user_id: req.permission_context.user_id.clone(),
                objective: req.objective.clone(),
                intent_summary: None,
                plan_summary: None,
                agent: req.agent.clone(),
                available_capabilities: capabilities.clone(),
                policy_restrictions: vec![format!("mode={:?}", req.mode)],
                verification_state: verification_state.clone(),
                max_trajectory_events: 32,
                budget: None,
                tool_results: tool_results.clone(),
                domain_hint: req.domain_hint,
                world_state_summary: world_summary,
            });

            self.emit(
                &req.session_id,
                Some(&turn.turn_id),
                None,
                AgentEventKind::ContextAssembled.as_str(),
                json!({"step": step_idx, "tokens": ctx.estimated_tokens}),
            );

            let mut model_step = Step::new(&turn.turn_id, StepKind::Model);
            model_step.start();
            turn.add_step(model_step.step_id.clone());

            self.emit(
                &req.session_id,
                Some(&turn.turn_id),
                Some(&model_step.step_id),
                AgentEventKind::ModelRequested.as_str(),
                json!({"step": step_idx, "provider": model.provider_name()}),
            );

            let model_prompt = format!(
                "{}\n\nAvailable tools (use these exact names and argument keys):\n{}\n\nRules: reply with exactly one JSON object and nothing else. To use a tool: {{\"action\":\"tool_call\",\"tool\":\"<tool name>\",\"arguments\":{{...}}}}. When the objective is done, or no tool is needed, reply {{\"action\":\"final\",\"content\":\"<answer>\"}}. File paths must be relative to the workspace, for example hello-cognyx.txt, never absolute paths. The action value must be exactly tool_call, final, or replan. After a tool result appears in Recent results, do not repeat the same tool call; finish with final.",
                ctx.prompt,
                serde_json::to_string(&req.catalog.to_json()).unwrap_or_default(),
            );

            let response = match model
                .generate(ModelRequest {
                    model_id: model.provider_name().to_string(),
                    prompt: model_prompt,
                    messages: None,
                    temperature: 0.0,
                    max_tokens: 512,
                })
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    return self.fail_turn(
                        &req.session_id,
                        turn,
                        HarnessFailure::ModelFailure(e),
                    );
                }
            };

            self.emit(
                &req.session_id,
                Some(&turn.turn_id),
                Some(&model_step.step_id),
                AgentEventKind::ModelResponded.as_str(),
                json!({"text_len": response.text.len(), "provider": model.provider_name(), "tokens_used": response.tokens_used, "text": response.text}),
            );
            model_step.complete(json!({"text": response.text}));

            let action = match DecisionParser::parse(&response.text) {
                Ok(a) => a,
                Err(e) => {
                    retries += 1;
                    if retries > self.config.retry_count {
                        return self.fail_turn(&req.session_id, turn, e);
                    }
                    verification_state = Some(format!("model parse retry {retries}: previous reply was rejected ({e}); reply with action tool_call or final"));
                    continue;
                }
            };

            match action {
                AgentAction::Final { content } => {
                    // Host diagnostics answers must only report data that was
                    // actually collected; collect skipped host resources and
                    // rebuild the host facts from real tool results.
                    let content = match crate::host_grounding::ground_host_answer(
                        &req.objective,
                        &mut tool_results,
                        &req.tools,
                        &req.catalog,
                        req.mode,
                        &self.modes,
                        &req.permission_context,
                        crate::host_grounding::GroundingIds {
                            session_id: &req.session_id,
                            agent_id: &req.agent_id,
                            turn_id: &turn.turn_id,
                            environment_id: self.session_environment_id(&req.session_id),
                        },
                    )
                    .await
                    {
                        Some((grounded, extra)) => {
                            self.emit(
                                &req.session_id,
                                Some(&turn.turn_id),
                                None,
                                "answer.grounded",
                                json!({"extra_capabilities": extra, "model_answer": content}),
                            );
                            grounded
                        }
                        None => content,
                    };
                    lifecycle.complete();
                    turn.complete();
                    self.sessions.finish_turn(&turn);
                    self.emit(
                        &req.session_id,
                        Some(&turn.turn_id),
                        None,
                        AgentEventKind::AgentLoopCompleted.as_str(),
                        json!({"content": content}),
                    );
                    let mut step_outputs = HashMap::new();
                    step_outputs.insert("final_answer".to_string(), content);
                    return ExecuteTurnResult {
                        turn,
                        success: true,
                        error: None,
                        step_outputs,
                        pending: None,
                    };
                }
                AgentAction::Replan { reason } => {
                    verification_state = Some(format!("replan: {reason}"));
                    if !lifecycle.replan(&reason) {
                        return self.fail_turn(
                            &req.session_id,
                            turn,
                            HarnessFailure::VerificationFailure(reason),
                        );
                    }
                    self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
                    retries += 1;
                    if retries > self.config.retry_count {
                        return self.fail_turn(
                            &req.session_id,
                            turn,
                            HarnessFailure::VerificationFailure(reason),
                        );
                    }
                    continue;
                }
                AgentAction::ToolCall { tool, arguments } => {
                    tool_calls += 1;
                    if tool_calls > self.config.max_tool_calls {
                        return self.fail_turn(
                            &req.session_id,
                            turn,
                            HarnessFailure::Timeout("max_tool_calls reached".into()),
                        );
                    }

                    let normalized = ToolRuntime::normalize_capability(&tool);
                    if !self.modes.allows(req.mode, &normalized) {
                        let err = HarnessFailure::PolicyDenied(format!(
                            "mode {:?} denies {normalized}",
                            req.mode
                        ));
                        self.emit(
                            &req.session_id,
                            Some(&turn.turn_id),
                            None,
                            AgentEventKind::PolicyDenied.as_str(),
                            json!({"tool": normalized}),
                        );
                        if req.catalog.tools().iter().any(|t| {
                            self.modes.allows(req.mode, &t.name) && t.name != normalized
                        }) {
                            verification_state = Some(err.to_string());
                            continue;
                        }
                        return self.fail_turn(&req.session_id, turn, err);
                    }

                    if let Err(e) = req.catalog.validate_call(&tool, &arguments) {
                        retries += 1;
                        verification_state = Some(e.clone());
                        if retries > self.config.retry_count {
                            return self.fail_turn(
                                &req.session_id,
                                turn,
                                HarnessFailure::ModelFailure(e),
                            );
                        }
                        continue;
                    }

                    let mut cap_step = Step::capability(&turn.turn_id, &normalized, arguments.clone());
                    cap_step.start();
                    turn.add_step(cap_step.step_id.clone());

                    let execution_id = ToolRuntime::new_execution_id();
                    let result = req
                        .tools
                        .invoke(ToolCall {
                            tool_name: normalized.clone(),
                            arguments: arguments.clone(),
                            task_id: turn.turn_id.clone(),
                            agent_id: req.agent_id.clone(),
                            session_id: req.session_id.clone(),
                            turn_id: Some(turn.turn_id.clone()),
                            step_id: Some(cap_step.step_id.clone()),
                            permission_context: req.permission_context.clone(),
                            timeout_seconds: 30,
                            execution_id: Some(execution_id.clone()),
                            skip_if_executed: false,
                            environment_id: self.session_environment_id(&req.session_id),
                        })
                        .await;

                    tool_results.push(json!({
                        "tool": normalized,
                        "success": result.success,
                        "output": result.output,
                    }));

                    if !result.success {
                        let err = result.error.unwrap_or_else(|| {
                            HarnessFailure::ExecutionFailure("tool failed".into())
                        });
                        if err.is_approval_required() {
                            if let (Some(mgr), Some(data_dir)) =
                                (&req.approval_manager, &req.data_dir)
                            {
                                return self.pause_for_approval(
                                    &req,
                                    turn,
                                    cap_step,
                                    &normalized,
                                    &arguments,
                                    &result.execution_id,
                                    step_idx,
                                    tool_calls,
                                    retries,
                                    &tool_results,
                                    verification_state.clone(),
                                    mgr,
                                    data_dir,
                                    err,
                                );
                            }
                        }
                        cap_step.fail(err.to_string());
                        lifecycle.diagnose(err.to_string());
                        let decision = self.recovery.evaluate(
                            &err,
                            retries,
                            Some(&normalized),
                            idempotency_for(&normalized),
                        );
                        self.emit_recovery(&req.session_id, Some(&turn.turn_id), &decision);
                        if HarnessRecoveryEngine::should_replan(&decision) {
                            lifecycle.replan(err.to_string());
                            self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
                        }
                        if err.prefers_replan() || HarnessRecoveryEngine::should_retry(&decision) {
                            retries += 1;
                            verification_state = Some(err.to_string());
                            continue;
                        }
                        return self.fail_turn(&req.session_id, turn, err);
                    }

                    cap_step.complete(result.output.clone());
                    if let Some(ws_map) = &req.world_states {
                        ws_map
                            .entry(req.session_id.clone())
                            .or_insert_with(WorldState::new)
                            .apply_tool_result(&normalized, true, &result.output);
                    }

                    if let Some(obs_engine) = &req.observation {
                        lifecycle.begin_observe();
                        let obs = obs_engine
                            .observe(
                                &req.session_id,
                                Some(&turn.turn_id),
                                Some(&cap_step.step_id),
                                ObservationRequest {
                                    kind: if normalized.contains("filesystem") {
                                        ObservationKind::FilesystemState
                                    } else if normalized.contains("window") {
                                        ObservationKind::WindowState
                                    } else {
                                        ObservationKind::CommandResult
                                    },
                                    capability: Some(normalized.clone()),
                                    arguments: json!({
                                        "tool": normalized,
                                        "output": result.output,
                                    }),
                                    source_step: Some(cap_step.step_id.clone()),
                                },
                                &req.permission_context,
                            )
                            .await;
                        if let Some(ws_map) = &req.world_states {
                            ws_map
                                .entry(req.session_id.clone())
                                .or_insert_with(WorldState::new)
                                .apply_observation(&obs);
                        }
                        self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
                    }

                    if self.config.verification_required {
                        lifecycle.begin_verify();
                        self.emit_lifecycle(&req.session_id, Some(&turn.turn_id), &lifecycle);
                        if let Some(verify_outcome) = Self::verify_tool_result(
                            &req,
                            &normalized,
                            &arguments,
                            &result.output,
                        )
                        .await
                        {
                            match verify_outcome {
                                VerificationOutcome::Passed => {
                                    self.emit(
                                        &req.session_id,
                                        Some(&turn.turn_id),
                                        Some(&cap_step.step_id),
                                        AgentEventKind::VerificationPassed.as_str(),
                                        json!({"tool": normalized}),
                                    );
                                }
                                VerificationOutcome::Failed(msg) => {
                                    self.emit(
                                        &req.session_id,
                                        Some(&turn.turn_id),
                                        Some(&cap_step.step_id),
                                        AgentEventKind::VerificationFailed.as_str(),
                                        json!({"error": msg}),
                                    );
                                    verification_state = Some(msg.clone());
                                    lifecycle.diagnose(&msg);
                                    let decision = self.recovery.evaluate(
                                        &HarnessFailure::VerificationFailure(msg.clone()),
                                        retries,
                                        Some(&normalized),
                                        idempotency_for(&normalized),
                                    );
                                    self.emit_recovery(
                                        &req.session_id,
                                        Some(&turn.turn_id),
                                        &decision,
                                    );
                                    retries += 1;
                                    if retries <= self.config.retry_count {
                                        continue;
                                    }
                                    return self.fail_turn(
                                        &req.session_id,
                                        turn,
                                        HarnessFailure::VerificationFailure(msg),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        self.fail_turn(
            &req.session_id,
            turn,
            HarnessFailure::Timeout("max_steps reached in agent loop".into()),
        )
    }

    pub async fn resume_pending_action(
        &self,
        req: ResumePendingActionRequest,
    ) -> ExecuteTurnResult {
        let action = match req.approval_manager.get(&req.action_id) {
            Some(a) => a,
            None => {
                return ExecuteTurnResult {
                    turn: Turn::new(&req.session_id, &req.agent_id, ""),
                    success: false,
                    error: Some(HarnessFailure::ExecutionFailure(format!(
                        "action '{}' not found",
                        req.action_id
                    ))),
                    step_outputs: HashMap::new(),
                    pending: None,
                };
            }
        };
        let fingerprint = policy_fingerprint(
            &format!("{:?}", req.mode),
            &req.permission_context.granted_capabilities,
        );
        if let Err(reason) = req.approval_manager.validate_for_resume(
            &action,
            &format!("{:?}", req.mode),
            &fingerprint,
        ) {
            return self.fail_turn(
                &req.session_id,
                load_turn(&req.data_dir, &action.turn_id)
                    .or_else(|| self.sessions.get_turn(&action.turn_id))
                    .unwrap_or_else(|| Turn::new(&req.session_id, &req.agent_id, "")),
                HarnessFailure::ExecutionFailure(reason),
            );
        }

        let checkpoint = action.checkpoint.clone().unwrap_or_default();
        let mut turn = load_turn(&req.data_dir, &action.turn_id)
            .or_else(|| self.sessions.get_turn(&action.turn_id))
            .unwrap_or_else(|| Turn::new(&req.session_id, &req.agent_id, &checkpoint.objective));
        turn.resume_from_approval();

        let mut resume_ctx = req.permission_context.clone();
        resume_ctx
            .granted_capabilities
            .insert(action.capability_id.clone());

        if let Some(obs_engine) = &req.observation {
            if action.capability_id.contains("delete")
                || action.capability_id.contains("destroy")
            {
                let _ = obs_engine
                    .observe(
                        &req.session_id,
                        Some(&turn.turn_id),
                        action.step_id.as_deref(),
                        ObservationRequest {
                            kind: ObservationKind::FilesystemState,
                            capability: Some(action.capability_id.clone()),
                            arguments: action.validated_arguments.clone(),
                            source_step: action.step_id.clone(),
                        },
                        &req.permission_context,
                    )
                    .await;
            }
        }

        let mut cap_step = Step::capability(
            &turn.turn_id,
            &action.capability_id,
            action.validated_arguments.clone(),
        );
        cap_step.start();

        let result = req
            .tools
            .invoke(ToolCall {
                tool_name: action.tool_name.clone(),
                arguments: action.validated_arguments.clone(),
                task_id: turn.turn_id.clone(),
                agent_id: req.agent_id.clone(),
                session_id: req.session_id.clone(),
                turn_id: Some(turn.turn_id.clone()),
                step_id: action.step_id.clone(),
                permission_context: resume_ctx.clone(),
                timeout_seconds: 30,
                execution_id: Some(action.execution_id.clone()),
                skip_if_executed: true,
                environment_id: self.session_environment_id(&req.session_id),
            })
            .await;

        if !result.success {
            let err = result.error.unwrap_or_else(|| {
                HarnessFailure::ExecutionFailure("resume tool failed".into())
            });
            return self.fail_turn(&req.session_id, turn, err);
        }

        if let Err(e) = req.approval_manager.mark_executed(&req.action_id) {
            if e.contains("already completed") {
                self.emit(
                    &req.session_id,
                    Some(&turn.turn_id),
                    action.step_id.as_deref(),
                    "execution.idempotency_check",
                    json!({
                        "execution_id": action.execution_id,
                        "action_id": req.action_id,
                        "skipped": true,
                    }),
                );
            } else {
                return self.fail_turn(
                    &req.session_id,
                    turn,
                    HarnessFailure::ExecutionFailure(e),
                );
            }
        }

        cap_step.complete(result.output.clone());
        if let Some(ws_map) = &req.world_states {
            ws_map
                .entry(req.session_id.clone())
                .or_insert_with(WorldState::new)
                .apply_tool_result(&action.capability_id, true, &result.output);
            if let Some(ws) = ws_map.get(&req.session_id) {
                let _ = persist_world_state(&req.data_dir, &req.session_id, &ws);
            }
        }

        let mut agent_req = ExecuteAgentTurnRequest {
            session_id: req.session_id.clone(),
            agent_id: req.agent_id.clone(),
            objective: checkpoint.objective.clone(),
            tools: req.tools,
            model: req.model,
            mode: req.mode,
            permission_context: resume_ctx,
            context: req.context,
            verification: req.verification,
            agent: req.agent,
            catalog: req.catalog,
            domain_hint: req.domain_hint,
            world_states: req.world_states,
            observation: req.observation,
            approval_manager: Some(req.approval_manager),
            data_dir: Some(req.data_dir),
        };

        let mut tool_results = checkpoint.tool_results;
        tool_results.push(json!({
            "tool": action.capability_id,
            "success": true,
            "output": result.output,
        }));

        self.continue_model_turn_from_checkpoint(
            &mut agent_req,
            turn,
            checkpoint.step_idx,
            tool_results,
            checkpoint.verification_state,
            checkpoint.retries,
            checkpoint.tool_calls,
        )
        .await
    }

    fn pause_for_approval(
        &self,
        req: &ExecuteAgentTurnRequest,
        mut turn: Turn,
        cap_step: Step,
        capability: &str,
        arguments: &Value,
        execution_id: &str,
        step_idx: usize,
        tool_calls: usize,
        retries: u32,
        tool_results: &[Value],
        verification_state: Option<String>,
        mgr: &crate::approval_manager::ApprovalManager,
        data_dir: &PathBuf,
        err: HarnessFailure,
    ) -> ExecuteTurnResult {
        let checkpoint = TurnCheckpoint {
            step_idx,
            tool_results: tool_results.to_vec(),
            verification_state,
            retries,
            tool_calls,
            objective: req.objective.clone(),
            domain_hint: format!("{:?}", req.domain_hint),
        };
        let action = mgr.create_pending_action(
            &req.session_id,
            &req.agent_id,
            &turn.turn_id,
            Some(&cap_step.step_id),
            capability,
            capability,
            arguments,
            execution_id,
            &format!("{:?}", req.mode),
            &req.permission_context,
            checkpoint,
        );
        turn.wait_for_approval(&action.action_id);
        let _ = persist_turn(data_dir, &turn);
        if let Some(ws_map) = &req.world_states {
            if let Some(ws) = ws_map.get(&req.session_id) {
                let _ = persist_world_state(data_dir, &req.session_id, &ws);
            }
        }
        self.sessions.checkpoint_turn(&turn);
        self.emit(
            &req.session_id,
            Some(&turn.turn_id),
            Some(&cap_step.step_id),
            AgentEventKind::ApprovalPending.as_str(),
            json!({"action_id": action.action_id, "capability": capability}),
        );
        ExecuteTurnResult {
            turn,
            success: false,
            pending: Some(action.action_id.clone()),
            error: Some(HarnessFailure::ApprovalRequired {
                action_id: action.action_id,
                capability: capability.to_string(),
                message: err.to_string(),
            }),
            step_outputs: HashMap::new(),
        }
    }

    async fn continue_model_turn_from_checkpoint(
        &self,
        req: &mut ExecuteAgentTurnRequest,
        mut turn: Turn,
        start_step: usize,
        mut tool_results: Vec<Value>,
        mut verification_state: Option<String>,
        mut retries: u32,
        mut tool_calls: usize,
    ) -> ExecuteTurnResult {
        let model = match req.model.clone() {
            Some(m) => m,
            None => match default_model_provider() {
                Ok(m) => m,
                Err(e) => {
                    return ExecuteTurnResult {
                        turn: Turn::new(&req.session_id, &req.agent_id, &req.objective),
                        success: false,
                        error: Some(e),
                        step_outputs: HashMap::new(),
                        pending: None,
                    };
                }
            },
        };
        let _metrics = HarnessMetrics::default();
        let started = Instant::now();
        let mut lifecycle = AgentLifecycle::new(self.config.retry_count);
        lifecycle.start_turn();
        let capabilities: Vec<String> = req
            .catalog
            .tools()
            .iter()
            .map(|t| t.name.clone())
            .collect();

        for step_idx in start_step..self.config.max_steps {
            if started.elapsed() > self.config.timeout {
                return self.fail_turn(
                    &req.session_id,
                    turn,
                    HarnessFailure::Timeout("agent loop timeout".into()),
                );
            }

            let world_summary = req
                .world_states
                .as_ref()
                .and_then(|ws| ws.get(&req.session_id))
                .map(|e| e.summary(512));

            let ctx = req.context.assemble(AssembleContextRequest {
                session_id: req.session_id.clone(),
                user_id: req.permission_context.user_id.clone(),
                objective: req.objective.clone(),
                intent_summary: None,
                plan_summary: None,
                agent: req.agent.clone(),
                available_capabilities: capabilities.clone(),
                policy_restrictions: vec![format!("mode={:?}", req.mode)],
                verification_state: verification_state.clone(),
                max_trajectory_events: 32,
                budget: None,
                tool_results: tool_results.clone(),
                domain_hint: req.domain_hint,
                world_state_summary: world_summary,
            });

            let model_prompt = format!(
                "{}\n\nAvailable tools (use these exact names and argument keys):\n{}\n\nRules: reply with exactly one JSON object and nothing else. To use a tool: {{\"action\":\"tool_call\",\"tool\":\"<tool name>\",\"arguments\":{{...}}}}. When the objective is done, or no tool is needed, reply {{\"action\":\"final\",\"content\":\"<answer>\"}}. File paths must be relative to the workspace, for example hello-cognyx.txt, never absolute paths. The action value must be exactly tool_call, final, or replan. After a tool result appears in Recent results, do not repeat the same tool call; finish with final.",
                ctx.prompt,
                serde_json::to_string(&req.catalog.to_json()).unwrap_or_default(),
            );
            let response = match model
                .generate(ModelRequest {
                    model_id: model.provider_name().to_string(),
                    prompt: model_prompt,
                    messages: None,
                    temperature: 0.0,
                    max_tokens: 512,
                })
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    return self.fail_turn(
                        &req.session_id,
                        turn,
                        HarnessFailure::ModelFailure(e),
                    );
                }
            };

            let action = match DecisionParser::parse(&response.text) {
                Ok(a) => a,
                Err(e) => {
                    retries += 1;
                    if retries > self.config.retry_count {
                        return self.fail_turn(&req.session_id, turn, e);
                    }
                    verification_state = Some(format!("model parse retry {retries}: previous reply was rejected ({e}); reply with action tool_call or final"));
                    continue;
                }
            };

            match action {
                AgentAction::Final { content } => {
                    turn.complete();
                    self.sessions.finish_turn(&turn);
                    return ExecuteTurnResult {
                        turn,
                        success: true,
                        error: None,
                        step_outputs: HashMap::new(),
                        pending: None,
                    };
                }
                AgentAction::Replan { reason } => {
                    retries += 1;
                    if retries > self.config.retry_count {
                        return self.fail_turn(
                            &req.session_id,
                            turn,
                            HarnessFailure::VerificationFailure(reason),
                        );
                    }
                    verification_state = Some(format!("replan: {reason}"));
                    continue;
                }
                AgentAction::ToolCall { tool, arguments } => {
                    tool_calls += 1;
                    let normalized = ToolRuntime::normalize_capability(&tool);
                    let execution_id = ToolRuntime::new_execution_id();
                    let result = req
                        .tools
                        .invoke(ToolCall {
                            tool_name: normalized.clone(),
                            arguments: arguments.clone(),
                            task_id: turn.turn_id.clone(),
                            agent_id: req.agent_id.clone(),
                            session_id: req.session_id.clone(),
                            turn_id: Some(turn.turn_id.clone()),
                            step_id: None,
                            permission_context: req.permission_context.clone(),
                            timeout_seconds: 30,
                            execution_id: Some(execution_id),
                            skip_if_executed: false,
                            environment_id: self.session_environment_id(&req.session_id),
                        })
                        .await;
                    tool_results.push(json!({
                        "tool": normalized,
                        "success": result.success,
                        "output": result.output,
                    }));
                    if !result.success {
                        let err = result.error.unwrap_or_else(|| {
                            HarnessFailure::ExecutionFailure("tool failed".into())
                        });
                        if err.is_approval_required() {
                            if let (Some(mgr), Some(data_dir)) =
                                (&req.approval_manager, &req.data_dir)
                            {
                                let cap_step =
                                    Step::capability(&turn.turn_id, &normalized, arguments.clone());
                                return self.pause_for_approval(
                                    req,
                                    turn,
                                    cap_step,
                                    &normalized,
                                    &arguments,
                                    &result.execution_id,
                                    step_idx,
                                    tool_calls,
                                    retries,
                                    &tool_results,
                                    verification_state.clone(),
                                    mgr,
                                    data_dir,
                                    err,
                                );
                            }
                        }
                        return self.fail_turn(&req.session_id, turn, err);
                    }
                }
            }
        }

        self.fail_turn(
            &req.session_id,
            turn,
            HarnessFailure::Timeout("max_steps reached after resume".into()),
        )
    }

    fn emit_lifecycle(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        lifecycle: &AgentLifecycle,
    ) {
        self.emit(
            session_id,
            turn_id,
            None,
            AgentEventKind::LifecycleTransition.as_str(),
            lifecycle.trajectory_payload(),
        );
    }

    fn emit_recovery(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        decision: &crate::recovery::RecoveryDecision,
    ) {
        self.emit(
            session_id,
            turn_id,
            None,
            AgentEventKind::RecoveryEvaluated.as_str(),
            HarnessRecoveryEngine::trajectory_payload(decision),
        );
    }

    async fn verify_tool_result(
        req: &ExecuteAgentTurnRequest,
        tool: &str,
        args: &Value,
        _output: &Value,
    ) -> Option<VerificationOutcome> {
        match tool {
            "filesystem.write" | "filesystem.create" => {
                let path = args
                    .get("path")
                    .or_else(|| args.get("destination"))
                    .and_then(Value::as_str)?;
                let expected = args.get("content").and_then(Value::as_str).unwrap_or("");
                let read = req
                    .tools
                    .invoke(ToolCall {
                        tool_name: "filesystem.read".into(),
                        arguments: json!({"path": path}),
                        task_id: "verify".into(),
                        agent_id: req.agent_id.clone(),
                        session_id: req.session_id.clone(),
                        turn_id: None,
                        step_id: None,
                        permission_context: req.permission_context.clone(),
                        timeout_seconds: 15,
                        execution_id: None,
                        skip_if_executed: false,
                        environment_id: None,
                    })
                    .await;
                if !read.success {
                    return Some(VerificationOutcome::Failed(
                        read.error
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "readback failed".into()),
                    ));
                }
                let content = read
                    .output
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if content.contains(expected) {
                    Some(VerificationOutcome::Passed)
                } else {
                    Some(VerificationOutcome::Failed(format!(
                        "readback mismatch for {path}"
                    )))
                }
            }
            "keyboard.type" => {
                // Optional: GUI verify when window_id is present.
                let window_id = args.get("window_id").and_then(Value::as_str)?;
                let expected = args.get("text").and_then(Value::as_str).unwrap_or("");
                let spec = VerificationSpec::TextContent {
                    window_id: window_id.to_string(),
                    expected: expected.to_string(),
                    document_path: None,
                };
                Some(
                    req.verification
                        .verify(&req.tools.gateway(), &spec, Some(&req.permission_context))
                        .await,
                )
            }
            _ => None,
        }
    }

    fn fail_turn(
        &self,
        session_id: &str,
        mut turn: Turn,
        err: HarnessFailure,
    ) -> ExecuteTurnResult {
        turn.fail(err.to_string());
        self.sessions.finish_turn(&turn);
        self.emit(
            session_id,
            Some(&turn.turn_id),
            None,
            AgentEventKind::AgentLoopFailed.as_str(),
            json!({"error": err.to_string()}),
        );
        ExecuteTurnResult {
            turn,
            success: false,
            error: Some(err),
            step_outputs: HashMap::new(),
            pending: None,
        }
    }
}

fn idempotency_for(capability: &str) -> Option<Idempotency> {
    match capability {
        "filesystem.read" | "filesystem.list" | "filesystem.metadata" | "process.list"
        | "window.list" | "window.inspect" => Some(Idempotency::ReadOnly),
        "filesystem.delete" | "application.close" | "process.stop" => Some(Idempotency::Destructive),
        "filesystem.write" | "filesystem.create" | "keyboard.type" => Some(Idempotency::NonIdempotent),
        _ => Some(Idempotency::Idempotent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::ContextManager;
    use crate::model_adapters::ScriptedModelProvider;
    use crate::tool_catalog::ToolCatalog;
    use crate::turn::TurnState;
    use crate::verification::VerificationEngine;
    use cognyx_agent_memory::ContextEngine;
    use cognyx_capability::CapabilityRegistry;
    use cognyx_execution::RuntimeRegistry;
    use cognyx_gateway::CapabilityGateway;
    use std::collections::HashSet;

    fn grants() -> HashSet<String> {
        HashSet::from([
            "filesystem.read".into(),
            "filesystem.write".into(),
            "filesystem.create".into(),
        ])
    }

    #[test]
    fn turn_state_starts_created() {
        let t = Turn::new("s", "a", "obj");
        assert_eq!(t.state, TurnState::Created);
    }

    #[tokio::test]
    async fn structured_model_final_completes() {
        let dir = tempfile::tempdir().unwrap();
        let bus = Arc::new(EventBus::new());
        let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
        let sessions = Arc::new(SessionManager::new(
            dir.path().join("sessions"),
            Arc::clone(&traj),
            Arc::clone(&bus),
        ).unwrap());
        let loop_ = AgentLoop::new(sessions.clone(), traj, bus, AgentLoopConfig::default());
        let session = sessions.create("filesystem-agent");

        let registry = Arc::new(RuntimeRegistry::new());
        let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
            Arc::clone(&registry),
            dir.path(),
        ));
        let tools = Arc::new(ToolRuntime::new(gateway));
        let cap_registry = CapabilityRegistry::new();
        let catalog = ToolCatalog::from_capabilities(
            &["filesystem.read".into()],
            ExecutionMode::Safe,
            Arc::new(cap_registry),
            &ExecutionModeManager::new(),
        );
        let ctx = Arc::new(ContextManager::new(
            Arc::new(ContextEngine::new()),
            Arc::new(TrajectoryStore::new(dir.path().join("t2")).unwrap()),
        ));
        let model = Arc::new(ScriptedModelProvider::new(vec![
            r#"{"action":"final","content":"done"}"#.into(),
        ]));
        let result = loop_
            .execute_model_turn(ExecuteAgentTurnRequest {
                session_id: session.session_id.clone(),
                agent_id: "filesystem-agent".into(),
                objective: "test".into(),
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
                domain_hint: ContextDomainHint::General,
                world_states: None,
                observation: None,
                approval_manager: None,
                data_dir: None,
            })
            .await;
        assert!(result.success, "{:?}", result.error);
    }

    #[tokio::test]
    async fn max_steps_terminates() {
        let dir = tempfile::tempdir().unwrap();
        let bus = Arc::new(EventBus::new());
        let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
        let sessions = Arc::new(SessionManager::new(
            dir.path().join("sessions"),
            Arc::clone(&traj),
            Arc::clone(&bus),
        ).unwrap());
        let config = AgentLoopConfig {
            max_steps: 2,
            ..AgentLoopConfig::default()
        };
        let loop_ = AgentLoop::new(sessions.clone(), traj, bus, config);
        let session = sessions.create("a");
        let registry = Arc::new(RuntimeRegistry::new());
        let gateway = Arc::new(CapabilityGateway::with_filesystem_root(
            registry,
            dir.path(),
        ));
        let tools = Arc::new(ToolRuntime::new(gateway));
        let model = Arc::new(ScriptedModelProvider::new(vec![
            r#"{"action":"replan","reason":"again"}"#.into(),
            r#"{"action":"replan","reason":"again"}"#.into(),
            r#"{"action":"replan","reason":"again"}"#.into(),
        ]));
        let catalog = ToolCatalog::empty();
        let ctx = Arc::new(ContextManager::new(
            Arc::new(ContextEngine::new()),
            Arc::new(TrajectoryStore::new(dir.path().join("t3")).unwrap()),
        ));
        let result = loop_
            .execute_model_turn(ExecuteAgentTurnRequest {
                session_id: session.session_id,
                agent_id: "a".into(),
                objective: "loop".into(),
                tools,
                model: Some(model),
                mode: ExecutionMode::Standard,
                permission_context: PermissionContext {
                    user_id: "u".into(),
                    session_id: "s".into(),
                    granted_capabilities: grants(),
                    is_administrator: false,
                },
                context: ctx,
                verification: VerificationEngine::new(),
                agent: None,
                catalog,
                domain_hint: ContextDomainHint::General,
                world_states: None,
                observation: None,
                approval_manager: None,
                data_dir: None,
            })
            .await;
        assert!(!result.success);
        assert!(matches!(
            result.error,
            Some(HarnessFailure::Timeout(_))
        ));
    }
}
