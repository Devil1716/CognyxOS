//! MemoryRetriever — deterministic Working / Session / Persistent layers.

use crate::longterm::{LongTermMemory, MemoryRecord};
use crate::memory::ContextEngine;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryBudget {
    pub max_chars: usize,
    pub max_records: usize,
}

impl MemoryBudget {
    pub fn default_working() -> Self {
        Self {
            max_chars: 2048,
            max_records: 16,
        }
    }

    pub fn default_session() -> Self {
        Self {
            max_chars: 4096,
            max_records: 32,
        }
    }

    pub fn default_persistent() -> Self {
        Self {
            max_chars: 2048,
            max_records: 8,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkingMemoryFragment {
    pub goal: Option<String>,
    pub plan_summary: Option<String>,
    pub recent_tools: Vec<String>,
    pub observations: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionMemoryFragment {
    pub turn_count: usize,
    pub recent_failures: Vec<String>,
    pub verification_summaries: Vec<String>,
    pub history_snippet: String,
}

pub trait MemoryRetriever: Send + Sync {
    fn retrieve_working(&self, session_id: &str, budget: MemoryBudget) -> WorkingMemoryFragment;
    fn retrieve_session(
        &self,
        session_id: &str,
        goal: &str,
        budget: MemoryBudget,
    ) -> SessionMemoryFragment;
    fn retrieve_persistent(
        &self,
        query: &str,
        scope: &str,
        requester: &str,
        budget: MemoryBudget,
    ) -> Vec<MemoryRecord>;
}

pub struct DefaultMemoryRetriever {
    engine: Arc<ContextEngine>,
    ltm: Option<Arc<LongTermMemory>>,
}

impl DefaultMemoryRetriever {
    pub fn new(engine: Arc<ContextEngine>) -> Self {
        Self { engine, ltm: None }
    }

    pub fn with_long_term(mut self, ltm: Arc<LongTermMemory>) -> Self {
        self.ltm = Some(ltm);
        self
    }

    fn keyword_match(text: &str, query: &str, domain_tags: &[&str]) -> bool {
        let lower = text.to_ascii_lowercase();
        let q = query.to_ascii_lowercase();
        if !q.is_empty() && lower.contains(&q) {
            return true;
        }
        domain_tags.iter().any(|t| lower.contains(t))
    }
}

impl MemoryRetriever for DefaultMemoryRetriever {
    fn retrieve_working(&self, session_id: &str, budget: MemoryBudget) -> WorkingMemoryFragment {
        let wm = self.engine.get_working_memory(session_id);
        let mut fragment = WorkingMemoryFragment::default();
        if let Some(w) = wm {
            fragment.goal = w
                .working_variables
                .get("goal")
                .map(|s| truncate(s, budget.max_chars / 4));
            fragment.plan_summary = w
                .current_plan_id
                .map(|s| truncate(&s, budget.max_chars / 4));
            fragment.recent_tools = w
                .recent_results
                .iter()
                .rev()
                .take(budget.max_records)
                .map(|s| truncate(s, 64))
                .collect();
        }
        fragment
    }

    fn retrieve_session(
        &self,
        session_id: &str,
        goal: &str,
        budget: MemoryBudget,
    ) -> SessionMemoryFragment {
        let session = self.engine.get_or_create_session(session_id, "harness");
        let history = self.engine.get_task_history(session_id);
        let mut fragment = SessionMemoryFragment {
            turn_count: history.len(),
            history_snippet: truncate(
                &format!("session={} tasks={} goal={goal}", session.session_id, history.len()),
                budget.max_chars,
            ),
            ..Default::default()
        };
        for record in history.iter().rev().take(budget.max_records) {
            if record.result.contains("fail") || record.result.contains("error") {
                fragment
                    .recent_failures
                    .push(truncate(&record.action, 128));
            }
            if record.action.contains("verify") || record.result.contains("verify") {
                fragment
                    .verification_summaries
                    .push(truncate(&record.result, 128));
            }
        }
        fragment
    }

    fn retrieve_persistent(
        &self,
        query: &str,
        scope: &str,
        requester: &str,
        budget: MemoryBudget,
    ) -> Vec<MemoryRecord> {
        let Some(ltm) = &self.ltm else {
            return vec![];
        };
        let domain_tags: Vec<&str> = match scope {
            "filesystem" => vec!["file", "path", "write", "read"],
            "gui" => vec!["window", "keyboard", "application"],
            _ => vec![],
        };
        ltm.view(requester)
            .into_iter()
            .filter(|rec| {
                Self::keyword_match(&rec.text, query, &domain_tags)
                    || rec.privacy.scope == scope
                    || scope == "general"
            })
            .take(budget.max_records)
            .collect()
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max.saturating_sub(1)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::longterm::{MemoryKind, MemoryPrivacy};
    use crate::memory::ContextEngine;

    #[test]
    fn working_bounded() {
        let engine = Arc::new(ContextEngine::new());
        let retriever = DefaultMemoryRetriever::new(Arc::clone(&engine));
        let frag = retriever.retrieve_working("s1", MemoryBudget::default_working());
        assert!(frag.recent_tools.len() <= 16);
    }

    #[tokio::test]
    async fn secrets_not_in_persistent_retrieval() {
        let engine = Arc::new(ContextEngine::new());
        let ltm = Arc::new(LongTermMemory::new(Arc::clone(&engine)));
        let privacy = MemoryPrivacy {
            owner: "u".into(),
            scope: "task".into(),
            retention_secs: 3600,
            visibility: "private".into(),
            classification: "general".into(),
            consent: true,
        };
        let err = ltm
            .ingest(
                MemoryKind::Semantic,
                "password=secret123",
                MemoryPrivacy {
                    classification: "secret".into(),
                    ..privacy.clone()
                },
                None,
                None,
                None,
            )
            .await;
        assert!(err.is_err());
        let err2 = ltm
            .ingest(MemoryKind::Semantic, "my api_key is sk-abc", privacy, None, None, None)
            .await;
        assert!(err2.is_err() || !err2.unwrap().text.contains("sk-abc"));
    }
}
