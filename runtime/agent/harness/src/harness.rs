//! CognyxHarness facade — composition root for CHR.

use crate::agent::AgentDefinition;
use crate::agent_loop::{
    AgentLoop, AgentLoopConfig, ExecuteAgentTurnRequest, ExecuteTurnRequest, ExecuteTurnResult,
    ResumePendingActionRequest,
};
use crate::api::HarnessApi;
use crate::approval_manager::{ApprovalManager, SharedApprovalManager};
use crate::capability_resolver::CapabilityResolver;
use crate::context::{ContextDomainHint, ContextManager};
use crate::events::EventBus;
use crate::modes::{ExecutionMode, ExecutionModeManager};
use crate::observation::ObservationEngine;
use crate::persistence::{load_world_state, persist_turn, persist_world_state};
use crate::replay::{ReplayEngine, ReplayMode, ReplayReport};
use crate::sandbox::SandboxManager;
use crate::session::{Session, SessionManager, SessionState};
use crate::skills::SkillRegistry;
use crate::strategy::ExecutionStrategy;
use crate::subagent::SubagentManager;
use crate::tool_catalog::ToolCatalog;
use crate::tool_runtime::ToolRuntime;
use crate::trajectory::TrajectoryStore;
use crate::verification::VerificationEngine;
use crate::world_state::WorldState;
use cognyx_agent_core::{ModelProvider, PermissionContext};
use cognyx_agent_core::ApprovalState;
use cognyx_agent_memory::{ContextEngine, DefaultMemoryRetriever, LongTermMemory};
use cognyx_capability::CapabilityRegistry;
use cognyx_environment::EnvironmentManager;
use cognyx_gateway::CapabilityGateway;
use dashmap::DashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub struct CognyxHarness {
    pub agents: DashMap<String, AgentDefinition>,
    pub sessions: Arc<SessionManager>,
    pub agent_loop: Arc<AgentLoop>,
    pub context: Arc<ContextManager>,
    pub skills: SkillRegistry,
    pub capability_resolver: Option<CapabilityResolver>,
    pub tools: Option<Arc<ToolRuntime>>,
    pub subagents: Arc<SubagentManager>,
    pub modes: ExecutionModeManager,
    pub sandbox: SandboxManager,
    pub environments: Arc<EnvironmentManager>,
    pub verification: VerificationEngine,
    pub bus: Arc<EventBus>,
    pub trajectory: Arc<TrajectoryStore>,
    pub replay: ReplayEngine,
    pub gateway: Option<Arc<CapabilityGateway>>,
    pub execution_strategy: ExecutionStrategy,
    pub world_states: Arc<DashMap<String, WorldState>>,
    pub observation: Option<Arc<ObservationEngine>>,
    pub long_term_memory: Option<Arc<LongTermMemory>>,
    pub approval_manager: SharedApprovalManager,
    data_dir: PathBuf,
}

impl CognyxHarness {
    pub fn open(data_dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        let data_dir = data_dir.into();
        std::fs::create_dir_all(&data_dir)?;
        let bus = Arc::new(EventBus::new());
        let trajectory = Arc::new(TrajectoryStore::new(data_dir.join("trajectories"))?);
        let sessions = Arc::new(SessionManager::new(
            data_dir.join("sessions"),
            Arc::clone(&trajectory),
            Arc::clone(&bus),
        )?);
        let context_engine = Arc::new(ContextEngine::new());
        let ltm = Arc::new(LongTermMemory::new(Arc::clone(&context_engine)));
        let retriever = Arc::new(
            DefaultMemoryRetriever::new(Arc::clone(&context_engine)).with_long_term(Arc::clone(&ltm)),
        );
        let context = Arc::new(
            ContextManager::new(context_engine, Arc::clone(&trajectory)).with_retriever(retriever),
        );
        let agent_loop = Arc::new(AgentLoop::new(
            Arc::clone(&sessions),
            Arc::clone(&trajectory),
            Arc::clone(&bus),
            AgentLoopConfig::default(),
        ));
        let subagents = Arc::new(SubagentManager::new(
            Arc::clone(&trajectory),
            Arc::clone(&bus),
        ));
        let replay = ReplayEngine::new(Arc::clone(&trajectory));
        let world_states = Arc::new(DashMap::new());
        let approval_manager = Arc::new(
            ApprovalManager::open(data_dir.join("approvals"), 300_000)?
                .with_observability(Arc::clone(&trajectory), Arc::clone(&bus)),
        );

        let harness = Self {
            agents: DashMap::new(),
            sessions,
            agent_loop,
            context,
            skills: SkillRegistry::new(),
            capability_resolver: None,
            tools: None,
            subagents,
            modes: ExecutionModeManager::new(),
            sandbox: SandboxManager::default(),
            environments: Arc::new(EnvironmentManager::new()),
            verification: VerificationEngine::new(),
            bus,
            trajectory,
            replay,
            gateway: None,
            execution_strategy: ExecutionStrategy::Plan,
            world_states,
            observation: None,
            long_term_memory: Some(ltm),
            approval_manager,
            data_dir,
        };
        harness.register_agent(AgentDefinition::desktop_agent());
        harness.register_agent(AgentDefinition::filesystem_agent());
        harness.register_agent(AgentDefinition::system_agent());
        harness.register_agent(AgentDefinition::code_agent());
        harness.register_agent(AgentDefinition::web_agent());
        harness.register_agent(AgentDefinition::productivity_agent());
        harness.register_agent(AgentDefinition::analysis_agent());
        harness.resume_incomplete_sessions();
        Ok(harness)
    }

    fn resume_incomplete_sessions(&self) {
        if let Ok(entries) = std::fs::read_dir(self.data_dir.join("sessions")) {
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(content) = std::fs::read_to_string(entry.path()) {
                    if let Ok(session) = serde_json::from_str::<Session>(&content) {
                        if session.state == SessionState::Active || session.state == SessionState::Paused {
                            if let Some(ws) = load_world_state(&self.data_dir, &session.session_id) {
                                self.world_states.insert(session.session_id.clone(), ws);
                            } else {
                                self.world_states
                                    .entry(session.session_id.clone())
                                    .or_insert_with(WorldState::new);
                            }
                            let _ = self.sessions.resume(&session.session_id);
                        }
                    }
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(crate::persistence::turns_dir(&self.data_dir)) {
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(content) = std::fs::read_to_string(entry.path()) {
                    if let Ok(turn) = serde_json::from_str::<crate::turn::Turn>(&content) {
                        if turn.state == crate::turn::TurnState::WaitingForApproval
                            || turn.state == crate::turn::TurnState::Running
                        {
                            self.sessions.checkpoint_turn(&turn);
                        }
                    }
                }
            }
        }
    }

    pub fn with_gateway(mut self, gateway: Arc<CapabilityGateway>) -> Self {
        let registry = gateway.capability_registry();
        self.capability_resolver = Some(CapabilityResolver::new(registry.clone()));
        let tools = ToolRuntime::new(Arc::clone(&gateway))
            .with_environment_manager(Arc::clone(&self.environments))
            .with_sandbox(self.sandbox.clone())
            .with_mode(ExecutionMode::Standard)
            .with_observability(Arc::clone(&self.trajectory), Arc::clone(&self.bus));
        let tools = Arc::new(tools);
        let observation = Arc::new(
            ObservationEngine::new(Arc::clone(&tools), self.verification.clone())
                .with_observability(Arc::clone(&self.trajectory), Arc::clone(&self.bus)),
        );
        self.observation = Some(observation);
        self.tools = Some(tools);
        self.gateway = Some(gateway);
        self
    }

    pub fn with_execution_strategy(mut self, strategy: ExecutionStrategy) -> Self {
        self.execution_strategy = strategy;
        self
    }

    pub fn with_capability_registry(mut self, registry: Arc<CapabilityRegistry>) -> Self {
        self.capability_resolver = Some(CapabilityResolver::new(registry));
        self
    }

    pub fn register_agent(&self, agent: AgentDefinition) {
        self.agents.insert(agent.id.clone(), agent);
    }

    pub fn get_agent(&self, id: &str) -> Option<AgentDefinition> {
        self.agents.get(id).map(|e| e.value().clone())
    }

    pub fn create_session(&self, agent_id: &str) -> Session {
        let session = self.sessions.create(agent_id);
        self.world_states
            .insert(session.session_id.clone(), WorldState::new());
        session
    }

    pub fn api(self: &Arc<Self>) -> HarnessApi {
        HarnessApi::new(Arc::clone(self), Arc::clone(&self.approval_manager))
    }

    pub async fn execute_turn(&self, req: ExecuteTurnRequest) -> ExecuteTurnResult {
        self.execute_turn_with_strategy(req, ExecutionStrategy::Plan)
            .await
    }

    pub async fn execute_turn_with_strategy(
        &self,
        req: ExecuteTurnRequest,
        strategy: ExecutionStrategy,
    ) -> ExecuteTurnResult {
        match strategy {
            ExecutionStrategy::Plan => self.agent_loop.execute_plan_turn(req).await,
            ExecutionStrategy::Agent => {
                let tools = self.tools.clone().expect("agent strategy requires gateway/tools");
                let agent = self.get_agent(&req.agent_id);
                let mode = agent
                    .as_ref()
                    .map(|a| a.execution_mode)
                    .unwrap_or(ExecutionMode::Standard);
                let registry = self
                    .capability_resolver
                    .as_ref()
                    .map(|r| r.registry())
                    .unwrap_or_else(|| Arc::new(CapabilityRegistry::new()));
                let caps: Vec<String> = agent
                    .as_ref()
                    .map(|a| a.capabilities.clone())
                    .unwrap_or_default();
                let catalog = ToolCatalog::from_capabilities(
                    &caps,
                    mode,
                    registry,
                    &self.modes,
                );
                let ctx = req
                    .permission_context
                    .clone()
                    .unwrap_or_else(|| PermissionContext {
                        user_id: "harness".into(),
                        session_id: req.session_id.clone(),
                        granted_capabilities: caps.iter().cloned().collect(),
                        is_administrator: false,
                    });
                self.agent_loop
                    .execute_model_turn(ExecuteAgentTurnRequest {
                        session_id: req.session_id,
                        agent_id: req.agent_id,
                        objective: req.turn_objective,
                        tools,
                        model: None,
                        mode,
                        permission_context: ctx,
                        context: Arc::clone(&self.context),
                        verification: self.verification.clone(),
                        agent,
                        catalog,
                        domain_hint: ContextDomainHint::General,
                        world_states: Some(Arc::clone(&self.world_states)),
                        observation: self.observation.clone(),
                        approval_manager: Some(Arc::clone(&self.approval_manager)),
                        data_dir: Some(self.data_dir.clone()),
                    })
                    .await
            }
            ExecutionStrategy::Hybrid => ExecuteTurnResult {
                turn: crate::turn::Turn::new(
                    &req.session_id,
                    &req.agent_id,
                    &req.turn_objective,
                ),
                success: false,
                error: Some(crate::failure::HarnessFailure::PlanningFailure(
                    "Hybrid execution strategy is NOT IMPLEMENTED — Plan and Agent paths cover Phase 15 scope".into(),
                )),
                step_outputs: Default::default(),
                pending: None,
            },
        }
    }

    pub async fn execute_agent_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        objective: &str,
        model: Option<Arc<dyn ModelProvider>>,
        permission_context: PermissionContext,
    ) -> ExecuteTurnResult {
        let tools = self.tools.clone().expect("agent turn requires gateway/tools");
        let agent = self.get_agent(agent_id);
        let mode = agent
            .as_ref()
            .map(|a| a.execution_mode)
            .unwrap_or(ExecutionMode::Standard);
        let registry = self
            .capability_resolver
            .as_ref()
            .map(|r| r.registry())
            .unwrap_or_else(|| Arc::new(CapabilityRegistry::new()));
        let caps: Vec<String> = agent
            .as_ref()
            .map(|a| a.capabilities.clone())
            .unwrap_or_default();
        let catalog =
            ToolCatalog::from_capabilities(&caps, mode, registry, &self.modes);
        self.agent_loop
            .execute_model_turn(ExecuteAgentTurnRequest {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
                objective: objective.to_string(),
                tools,
                model,
                mode,
                permission_context,
                context: Arc::clone(&self.context),
                verification: self.verification.clone(),
                agent,
                catalog,
                domain_hint: ContextDomainHint::Filesystem,
                world_states: Some(Arc::clone(&self.world_states)),
                observation: self.observation.clone(),
                approval_manager: Some(Arc::clone(&self.approval_manager)),
                data_dir: Some(self.data_dir.clone()),
            })
            .await
    }

    pub async fn resume_pending_action(&self, action_id: &str) -> ExecuteTurnResult {
        let tools = self.tools.clone().expect("resume requires gateway/tools");
        let Some(action) = self.approval_manager.get(action_id) else {
            return ExecuteTurnResult {
                turn: crate::turn::Turn::new("", "", ""),
                success: false,
                error: Some(crate::failure::HarnessFailure::ExecutionFailure(format!(
                    "action '{action_id}' not found"
                ))),
                step_outputs: Default::default(),
                pending: None,
            };
        };
        if action.approval_state != ApprovalState::Approved {
            return ExecuteTurnResult {
                turn: crate::turn::Turn::new(&action.session_id, &action.agent_id, ""),
                success: false,
                error: Some(crate::failure::HarnessFailure::ExecutionFailure(format!(
                    "action not approved: {:?}",
                    action.approval_state
                ))),
                step_outputs: Default::default(),
                pending: None,
            };
        }
        let agent = self.get_agent(&action.agent_id);
        let mode = agent
            .as_ref()
            .map(|a| a.execution_mode)
            .unwrap_or(ExecutionMode::Standard);
        let registry = self
            .capability_resolver
            .as_ref()
            .map(|r| r.registry())
            .unwrap_or_else(|| Arc::new(CapabilityRegistry::new()));
        let caps: Vec<String> = agent
            .as_ref()
            .map(|a| a.capabilities.clone())
            .unwrap_or_default();
        let catalog = ToolCatalog::from_capabilities(&caps, mode, registry, &self.modes);
        let permission_context = PermissionContext {
            user_id: "harness".into(),
            session_id: action.session_id.clone(),
            granted_capabilities: caps.iter().cloned().collect(),
            is_administrator: false,
        };
        self.agent_loop
            .resume_pending_action(ResumePendingActionRequest {
                action_id: action_id.to_string(),
                session_id: action.session_id.clone(),
                agent_id: action.agent_id.clone(),
                tools,
                model: None,
                mode,
                permission_context,
                context: Arc::clone(&self.context),
                verification: self.verification.clone(),
                agent,
                catalog,
                domain_hint: ContextDomainHint::Filesystem,
                world_states: Some(Arc::clone(&self.world_states)),
                observation: self.observation.clone(),
                approval_manager: Arc::clone(&self.approval_manager),
                data_dir: self.data_dir.clone(),
            })
            .await
    }

    pub fn persist_session_world_state(&self, session_id: &str) {
        if let Some(ws) = self.world_states.get(session_id) {
            let _ = persist_world_state(&self.data_dir, session_id, &ws);
        }
    }

    pub fn replay(&self, session_id: &str, mode: ReplayMode) -> Result<ReplayReport, String> {
        self.replay.replay(session_id, mode)
    }

    pub fn fork_session(&self, session_id: &str) -> Result<Session, String> {
        self.sessions.fork(session_id)
    }

    pub fn trajectory_events(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::trajectory::TrajectoryEvent>, String> {
        self.trajectory
            .read_all(session_id)
            .map_err(|e| e.to_string())
    }

    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }

    pub fn bus(&self) -> Arc<EventBus> {
        Arc::clone(&self.bus)
    }

    pub fn tools(&self) -> Option<Arc<ToolRuntime>> {
        self.tools.clone()
    }

    pub fn approval_manager(&self) -> SharedApprovalManager {
        Arc::clone(&self.approval_manager)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_opens_and_registers_default_agents() {
        let dir = tempfile::tempdir().unwrap();
        let h = CognyxHarness::open(dir.path()).unwrap();
        assert!(h.get_agent("desktop-agent").is_some());
        let session = h.create_session("desktop-agent");
        assert!(!session.session_id.is_empty());
        let events = h.trajectory_events(&session.session_id).unwrap();
        assert!(events.iter().any(|e| e.event_type == "session.created"));
    }
}
