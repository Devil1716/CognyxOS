pub mod foundation_bridge;
pub mod service;

pub use foundation_bridge::{foundation_write_verify, run_structured_steps, FoundationRunResult};
pub use service::{route_goal_to_agent, AgentKernelServer, AuditEntry, GoalRecord};
