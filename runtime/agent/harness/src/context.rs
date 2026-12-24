//! Context assembly with token budgeting and deterministic summarization.

use crate::agent::AgentDefinition;
use crate::metrics::HarnessMetrics;
use crate::modes::ExecutionMode;
use crate::trajectory::{TrajectoryEvent, TrajectoryStore};
use cognyx_agent_memory::{
    ContextEngine, MemoryBudget, MemoryRetriever, SessionContext, WorkingMemory,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextBudget {
    pub max_tokens: usize,
    pub reserved_system: usize,
    pub reserved_tool: usize,
    pub reserved_output: usize,
    pub history_budget: usize,
    pub trajectory_budget: usize,
    pub memory_budget: usize,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            max_tokens: 8192,
            reserved_system: 512,
            reserved_tool: 512,
            reserved_output: 512,
            history_budget: 2048,
            trajectory_budget: 1024,
            memory_budget: 512,
        }
    }
}

impl ContextBudget {
    pub fn available_for_history(&self) -> usize {
        self.max_tokens
            .saturating_sub(
                self.reserved_system
                    + self.reserved_tool
                    + self.reserved_output
                    + self.trajectory_budget
                    + self.memory_budget,
            )
            .min(self.history_budget)
    }
}

#[derive(Clone, Debug)]
pub struct AssembleContextRequest {
    pub session_id: String,
    pub user_id: String,
    pub objective: String,
    pub intent_summary: Option<String>,
    pub plan_summary: Option<String>,
    pub agent: Option<AgentDefinition>,
    pub available_capabilities: Vec<String>,
    pub policy_restrictions: Vec<String>,
    pub verification_state: Option<String>,
    pub max_trajectory_events: usize,
    pub budget: Option<ContextBudget>,
    pub tool_results: Vec<Value>,
    pub domain_hint: ContextDomainHint,
    pub world_state_summary: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContextDomainHint {
    #[default]
    General,
    Filesystem,
    Gui,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssembledContext {
    pub system_context: String,
    pub objective: String,
    pub intent_summary: Option<String>,
    pub plan_summary: Option<String>,
    pub session: SessionContext,
    pub working_memory: Option<WorkingMemory>,
    pub recent_trajectory: Vec<TrajectoryEvent>,
    pub available_capabilities: Vec<String>,
    pub policy_restrictions: Vec<String>,
    pub verification_state: Option<String>,
    pub execution_mode: ExecutionMode,
    pub model_visible: Value,
    pub prompt: String,
    pub estimated_tokens: usize,
    pub world_state_summary: Option<String>,
    pub memory_snippet: Option<String>,
}

pub struct ContextManager {
    engine: Arc<ContextEngine>,
    trajectory: Arc<TrajectoryStore>,
    budget: ContextBudget,
    retriever: Option<Arc<dyn MemoryRetriever>>,
}

impl ContextManager {
    pub fn new(engine: Arc<ContextEngine>, trajectory: Arc<TrajectoryStore>) -> Self {
        Self {
            engine,
            trajectory,
            budget: ContextBudget::default(),
            retriever: None,
        }
    }

    pub fn with_budget(mut self, budget: ContextBudget) -> Self {
        self.budget = budget;
        self
    }

    pub fn with_retriever(mut self, retriever: Arc<dyn MemoryRetriever>) -> Self {
        self.retriever = Some(retriever);
        self
    }

    pub fn assemble(&self, req: AssembleContextRequest) -> AssembledContext {
        let budget = req.budget.clone().unwrap_or_else(|| self.budget.clone());
        let _mem_span = crate::metrics::memory_span(&mut HarnessMetrics::default());
        let memory_snippet = self.retriever.as_ref().map(|r| {
            let scope = match req.domain_hint {
                ContextDomainHint::Filesystem => "filesystem",
                ContextDomainHint::Gui => "gui",
                ContextDomainHint::General => "general",
            };
            let working = r.retrieve_working(&req.session_id, MemoryBudget::default_working());
            let session = r.retrieve_session(&req.session_id, &req.objective, MemoryBudget::default_session());
            let persistent = r.retrieve_persistent(
                &req.objective,
                scope,
                &req.user_id,
                MemoryBudget::default_persistent(),
            );
            format!(
                "working_goal={:?}; failures={}; ltm={}",
                working.goal,
                session.recent_failures.len(),
                persistent.len()
            )
        });
        let session = self
            .engine
            .get_or_create_session(&req.session_id, &req.user_id);
        let working = self.engine.get_working_memory(&req.session_id);
        let max = if req.max_trajectory_events == 0 {
            32
        } else {
            req.max_trajectory_events
        };
        let all = self.trajectory.read_all(&req.session_id).unwrap_or_default();
        let mut recent: Vec<_> = all.into_iter().rev().take(max).collect();
        recent.reverse();

        let mode = req
            .agent
            .as_ref()
            .map(|a| a.execution_mode)
            .unwrap_or(ExecutionMode::Standard);
        let system_context = req
            .agent
            .as_ref()
            .map(|a| a.system_context.clone())
            .unwrap_or_default();

        let policy_block = if req.policy_restrictions.is_empty() {
            String::new()
        } else {
            format!(
                "Policy restrictions (never violate): {}",
                req.policy_restrictions.join("; ")
            )
        };

        let relevant_results = Self::select_relevant_results(&req.tool_results, req.domain_hint);
        let summarized_trajectory =
            Self::summarize_trajectory(&recent, budget.trajectory_budget, req.domain_hint);
        let history_summary = Self::summarize_history(&session, budget.available_for_history());

        let model_visible = serde_json::json!({
            "objective": req.objective,
            "intent": req.intent_summary,
            "plan": req.plan_summary,
            "capabilities": req.available_capabilities,
            "policy_restrictions": req.policy_restrictions,
            "verification": req.verification_state,
            "world_state": req.world_state_summary,
            "memory": memory_snippet,
            "recent_events": summarized_trajectory,
            "tool_results": relevant_results,
            "history_summary": history_summary,
            "mode": format!("{:?}", mode),
        });

        let prompt = format!(
            "{system_context}\n{policy_block}\nObjective: {}\nIntent: {}\nPlan: {}\nTools: {}\nVerification: {}\nWorld: {}\nMemory: {}\nRecent results: {}\nTrajectory: {}\nHistory: {}",
            req.objective,
            req.intent_summary.as_deref().unwrap_or(""),
            req.plan_summary.as_deref().unwrap_or(""),
            req.available_capabilities.join(", "),
            req.verification_state.as_deref().unwrap_or("none"),
            req.world_state_summary.as_deref().unwrap_or("none"),
            memory_snippet.as_deref().unwrap_or("none"),
            serde_json::to_string(&relevant_results).unwrap_or_default(),
            summarized_trajectory,
            history_summary,
        );

        let estimated_tokens = prompt.len() / 4;

        AssembledContext {
            system_context,
            objective: req.objective,
            intent_summary: req.intent_summary,
            plan_summary: req.plan_summary,
            session,
            working_memory: working,
            recent_trajectory: recent,
            available_capabilities: req.available_capabilities,
            policy_restrictions: req.policy_restrictions,
            verification_state: req.verification_state,
            execution_mode: mode,
            model_visible,
            prompt,
            estimated_tokens,
            world_state_summary: req.world_state_summary,
            memory_snippet,
        }
    }

    pub fn select_relevant_results(results: &[Value], hint: ContextDomainHint) -> Vec<Value> {
        if results.is_empty() {
            return vec![];
        }
        let take: Vec<Value> = match hint {
            ContextDomainHint::Filesystem => results
                .iter()
                .filter(|v| {
                    v.get("tool")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.contains("filesystem"))
                })
                .cloned()
                .collect(),
            ContextDomainHint::Gui => results
                .iter()
                .filter(|v| {
                    v.get("tool").and_then(Value::as_str).is_some_and(|t| {
                        t.contains("keyboard")
                            || t.contains("window")
                            || t.contains("application")
                            || t.contains("browser")
                    })
                })
                .cloned()
                .collect(),
            ContextDomainHint::General => results.iter().rev().take(5).cloned().collect(),
        };
        if take.is_empty() {
            results.iter().rev().take(3).cloned().collect()
        } else {
            take
        }
    }

    fn summarize_trajectory(
        events: &[TrajectoryEvent],
        max_chars: usize,
        hint: ContextDomainHint,
    ) -> String {
        let priority = |t: &str| -> u8 {
            match t {
                "verification.failed" | "execution.failed" | "policy.denied" => 0,
                "capability.authorized" | "execution.completed" | "step.completed" => 1,
                "tool.called" | "capability.requested" => 2,
                _ => 3,
            }
        };
        let mut indexed: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| match hint {
                ContextDomainHint::Filesystem => {
                    e.event_type.contains("filesystem") || priority(&e.event_type) <= 1
                }
                ContextDomainHint::Gui => {
                    e.event_type.contains("keyboard")
                        || e.event_type.contains("window")
                        || e.event_type.contains("application")
                        || priority(&e.event_type) <= 1
                }
                ContextDomainHint::General => true,
            })
            .collect();
        indexed.sort_by_key(|(_, e)| priority(&e.event_type));
        let mut out = String::new();
        for (_, ev) in indexed {
            let line = format!("[{}]", ev.event_type);
            if out.len() + line.len() + 1 > max_chars {
                out.push_str("…");
                break;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&line);
        }
        out
    }

    fn summarize_history(session: &SessionContext, max_chars: usize) -> String {
        let raw = format!("session={}", session.session_id);
        if raw.len() <= max_chars {
            raw
        } else {
            format!("{}…", &raw[..max_chars.saturating_sub(1)])
        }
    }

    pub fn engine(&self) -> Arc<ContextEngine> {
        Arc::clone(&self.engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventBus;

    #[test]
    fn bounds_trajectory_history() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
        for i in 0..50 {
            traj.emit(
                "s1",
                None,
                None,
                "step.completed",
                serde_json::json!({"i": i}),
                None,
            );
        }
        let engine = Arc::new(ContextEngine::new());
        let mgr = ContextManager::new(engine, traj);
        let ctx = mgr.assemble(AssembleContextRequest {
            session_id: "s1".into(),
            user_id: "u".into(),
            objective: "test".into(),
            intent_summary: None,
            plan_summary: None,
            agent: None,
            available_capabilities: vec!["filesystem.read".into()],
            policy_restrictions: vec!["no network".into()],
            verification_state: None,
            max_trajectory_events: 10,
            budget: None,
            tool_results: vec![],
            domain_hint: ContextDomainHint::General,
            world_state_summary: None,
        });
        assert_eq!(ctx.recent_trajectory.len(), 10);
        assert!(ctx.model_visible.get("capabilities").is_some());
        assert!(ctx.prompt.contains("no network"));
        let _ = EventBus::new();
    }

    #[test]
    fn safety_policy_retained_when_history_overflows() {
        let dir = tempfile::tempdir().unwrap();
        let traj = Arc::new(TrajectoryStore::new(dir.path()).unwrap());
        let engine = Arc::new(ContextEngine::new());
        let budget = ContextBudget {
            max_tokens: 256,
            reserved_system: 64,
            ..ContextBudget::default()
        };
        let mgr = ContextManager::new(engine, traj).with_budget(budget.clone());
        let ctx = mgr.assemble(AssembleContextRequest {
            session_id: "s1".into(),
            user_id: "u".into(),
            objective: "x".repeat(5000),
            intent_summary: None,
            plan_summary: None,
            agent: None,
            available_capabilities: vec![],
            policy_restrictions: vec!["NEVER disable safety".into()],
            verification_state: None,
            max_trajectory_events: 5,
            budget: Some(budget),
            tool_results: vec![],
            domain_hint: ContextDomainHint::General,
            world_state_summary: None,
        });
        assert!(ctx.prompt.contains("NEVER disable safety"));
    }

    #[test]
    fn filesystem_domain_prefers_fs_results() {
        let results = vec![
            serde_json::json!({"tool": "keyboard.type", "out": "a"}),
            serde_json::json!({"tool": "filesystem.write", "out": "b"}),
        ];
        let selected =
            ContextManager::select_relevant_results(&results, ContextDomainHint::Filesystem);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0]["tool"], "filesystem.write");
    }
}
