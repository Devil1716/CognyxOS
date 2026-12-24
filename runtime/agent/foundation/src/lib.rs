//! Cognyx Agent Foundation — Rust port of PR #3.
//!
//! Structured agent lifecycle, task graphs, sequential execution, sandboxed
//! filesystem capabilities, local Ollama provider, memory, and orchestration.
//! This crate is the Rust OS counterpart to the Python PR #3 agents slice.
//! It does not replace the NL Golden path (Phase 13.5).

pub mod base_agent;
pub mod capability_adapter;
pub mod events;
pub mod filesystem_read;
pub mod filesystem_write;
pub mod lifecycle;
pub mod memory_store;
pub mod ollama_provider;
pub mod orchestrator;
pub mod planner;
pub mod task_executor;
pub mod task_graph;

pub use base_agent::{AgentIdentity, BaseAgent};
pub use capability_adapter::CapabilityAdapter;
pub use events::{Event, EventBus};
pub use filesystem_read::{FilesystemReadTool, ReadToolError};
pub use filesystem_write::{FilesystemWriteTool, WriteToolError};
pub use lifecycle::{
    AgentLifecycleCoordinator, AgentLifecycleError, AgentLifecycleRecord, AgentState,
};
pub use memory_store::{MemoryError, MemoryStore};
pub use ollama_provider::{JsonClient, OllamaProvider, OllamaProviderError};
pub use orchestrator::{Orchestrator, OrchestratorError};
pub use planner::{Planner, PlannerError, Step};
pub use task_executor::TaskExecutor;
pub use task_graph::{Task, TaskError, TaskGraph, TaskPriority, TaskState};
