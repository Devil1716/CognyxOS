//! Cognyx Harness Runtime (CHR)
//!
//! Orchestrates Agent → Session → Turn → Step execution without bypassing
//! Intent, Planner, PermissionEngine, or CapabilityGateway.

pub mod agent;
pub mod agent_loop;
pub mod api;
pub mod approval_manager;
pub mod capability_resolver;
pub mod context;
pub mod decision;
pub mod event_adapter;
pub mod events;
pub mod explain;
pub mod failure;
pub mod harness;
pub mod hooks;
pub mod host_grounding;
pub mod lifecycle;
pub mod metrics;
pub mod model_adapters;
pub mod modes;
pub mod observation;
pub mod persistence;
pub mod recovery;
pub mod replay;
pub mod sandbox;
pub mod session;
pub mod skills;
pub mod step;
pub mod strategy;
pub mod subagent;
pub mod tool_catalog;
pub mod tool_runtime;
pub mod trajectory;
pub mod turn;
pub mod verification;
pub mod world_state;

pub use agent::AgentDefinition;
pub use agent_loop::{
    AgentLoop, AgentLoopConfig, ExecuteAgentTurnRequest, ExecuteTurnRequest, ExecuteTurnResult,
    ResumePendingActionRequest,
};
pub use approval_manager::{ApprovalManager, SharedApprovalManager};
pub use api::{HarnessApi, SessionHandle, SessionSnapshot, TurnHandle};
pub use capability_resolver::CapabilityResolver;
pub use context::{
    AssembledContext, AssembleContextRequest, ContextBudget, ContextDomainHint, ContextManager,
};
pub use decision::{AgentAction, DecisionParser};
pub use event_adapter::foundation_event_to_kind;
pub use events::{EventBus, HarnessEvent};
pub use explain::{build_explanation, ExecutionExplanation};
pub use failure::HarnessFailure;
pub use harness::CognyxHarness;
pub use hooks::{HookAction, HookDecision, HookRegistry};
pub use lifecycle::{AgentLifecycle, LifecyclePhase};
pub use metrics::HarnessMetrics;
pub use model_adapters::{
    HttpOpenAiCompatibleProvider, HttpTransport, OllamaJsonClient, OllamaModelAdapter,
    ScriptedModelProvider,
};
pub use modes::{ExecutionMode, ExecutionModeManager};
pub use observation::{Observation, ObservationEngine, ObservationKind, ObservationRequest};
pub use recovery::{FailureClass, HarnessRecoveryEngine, RecoveryDecision};
pub use replay::{ReplayEngine, ReplayMode, ReplayReport};
pub use sandbox::SandboxManager;
pub use cognyx_environment::{
    AvailableBackends, EnvironmentManager, EnvironmentState, IsolationBackend, NetworkMode,
    WindowsEnvironment, WindowsVmConfig,
};
pub use session::{Session, SessionManager, SessionState};
pub use skills::SkillRegistry;
pub use step::{Step, StepKind, StepState};
pub use strategy::ExecutionStrategy;
pub use subagent::SubagentManager;
pub use tool_catalog::{ToolCatalog, ToolSchema};
pub use tool_runtime::{ToolCall, ToolRuntime, ToolRuntimeResult};
pub use trajectory::{TrajectoryEvent, TrajectoryStore};
pub use turn::{Turn, TurnState};
pub use verification::{VerificationEngine, VerificationOutcome, VerificationSpec};
pub use world_state::WorldState;
