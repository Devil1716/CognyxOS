//! ApprovalPolicy — pending approval flow with metadata-driven rules.

use cognyx_capability::{CapabilityMetadata, Idempotency, RiskLevel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;

pub type SharedApprovalStore = Arc<ApprovalStore>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approved,
    Denied,
    Expired,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ApprovalState {
    Pending,
    Approved,
    Denied,
    Expired,
    Cancelled,
    Executed,
}

impl ApprovalState {
    pub fn can_transition_to(&self, next: ApprovalState) -> bool {
        use ApprovalState::*;
        matches!(
            (self, next),
            (Pending, Approved)
                | (Pending, Denied)
                | (Pending, Expired)
                | (Pending, Cancelled)
                | (Approved, Executed)
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingApproval {
    pub request_id: String,
    pub capability: String,
    pub args_hash: String,
    pub session_id: String,
    pub turn_id: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

/// Full resume checkpoint for approval continuation (no secrets).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingAction {
    pub action_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub turn_id: String,
    pub step_id: Option<String>,
    pub tool_name: String,
    pub capability_id: String,
    pub validated_arguments: Value,
    pub execution_id: String,
    pub execution_mode: String,
    pub policy_fingerprint: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub approval_state: ApprovalState,
    pub trajectory_ref: Option<String>,
    pub checkpoint: Option<TurnCheckpoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TurnCheckpoint {
    pub step_idx: usize,
    pub tool_results: Vec<Value>,
    pub verification_state: Option<String>,
    pub retries: u32,
    pub tool_calls: usize,
    pub objective: String,
    pub domain_hint: String,
}

#[derive(Clone, Debug)]
pub struct ApprovalPolicy {
    pub require_destructive: bool,
    pub require_high_risk: bool,
    pub require_critical_risk: bool,
}

impl Default for ApprovalPolicy {
    fn default() -> Self {
        Self {
            require_destructive: true,
            require_high_risk: true,
            require_critical_risk: true,
        }
    }
}

impl ApprovalPolicy {
    pub fn required_for_metadata(&self, metadata: &CapabilityMetadata) -> bool {
        if self.require_critical_risk && metadata.risk_level == RiskLevel::Critical {
            return true;
        }
        if self.require_high_risk && metadata.risk_level == RiskLevel::High {
            return true;
        }
        if self.require_destructive && metadata.idempotency == Idempotency::Destructive {
            return true;
        }
        false
    }

    pub fn required_for_capability(&self, capability: &str) -> bool {
        match capability {
            "filesystem.delete" | "terminal.execute" | "process.stop" | "application.close"
            | "clipboard.read" | "camera.capture" | "microphone.capture" => true,
            c if c.contains("delete") || c.contains("destroy") => true,
            _ => false,
        }
    }
}

pub fn policy_fingerprint(mode: &str, granted: &HashSet<String>) -> String {
    let mut caps: Vec<_> = granted.iter().cloned().collect();
    caps.sort();
    format!("mode={mode};caps={}", caps.join(","))
}

pub fn redact_arguments(mut args: Value) -> Value {
    const SENSITIVE: &[&str] = &[
        "password",
        "token",
        "secret",
        "api_key",
        "apikey",
        "credential",
        "authorization",
    ];
    if let Some(obj) = args.as_object_mut() {
        for key in obj.keys().cloned().collect::<Vec<_>>() {
            let lower = key.to_ascii_lowercase();
            if SENSITIVE.iter().any(|s| lower.contains(s)) {
                obj.insert(key, Value::String("[REDACTED]".into()));
            }
        }
    }
    args
}

pub fn args_hash(args: &Value) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let redacted = redact_arguments(args.clone());
    let s = serde_json::to_string(&redacted).unwrap_or_default();
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

pub struct ApprovalStore {
    pending: dashmap::DashMap<String, PendingApproval>,
    decisions: dashmap::DashMap<String, ApprovalDecision>,
    ttl_ms: u64,
}

impl ApprovalStore {
    pub fn new(ttl_ms: u64) -> Self {
        Self {
            pending: dashmap::DashMap::new(),
            decisions: dashmap::DashMap::new(),
            ttl_ms,
        }
    }

    pub fn create_pending(
        &self,
        capability: impl Into<String>,
        args_hash: impl Into<String>,
        session_id: impl Into<String>,
        turn_id: impl Into<String>,
    ) -> PendingApproval {
        let now = now_ms();
        let request_id = format!("apr-{}", uuid::Uuid::now_v7());
        let pending = PendingApproval {
            request_id: request_id.clone(),
            capability: capability.into(),
            args_hash: args_hash.into(),
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            created_at_ms: now,
            expires_at_ms: now + self.ttl_ms,
        };
        self.pending.insert(request_id.clone(), pending.clone());
        pending
    }

    pub fn list_pending(&self) -> Vec<PendingApproval> {
        let now = now_ms();
        self.pending
            .iter()
            .filter(|e| e.expires_at_ms > now)
            .map(|e| e.value().clone())
            .collect()
    }

    pub fn get(&self, request_id: &str) -> Option<PendingApproval> {
        self.pending.get(request_id).map(|e| e.value().clone())
    }

    pub fn decide(&self, request_id: &str, decision: ApprovalDecision) -> Result<(), String> {
        let pending = self
            .pending
            .get(request_id)
            .ok_or_else(|| format!("approval '{request_id}' not found"))?;
        if now_ms() > pending.expires_at_ms {
            self.pending.remove(request_id);
            return Err("approval expired".into());
        }
        drop(pending);
        self.decisions.insert(request_id.to_string(), decision.clone());
        if decision != ApprovalDecision::Approved {
            self.pending.remove(request_id);
        }
        Ok(())
    }

    pub fn decision(&self, request_id: &str) -> Option<ApprovalDecision> {
        self.decisions.get(request_id).map(|e| e.value().clone())
    }

    pub fn consume_approved(&self, request_id: &str) -> Result<PendingApproval, String> {
        match self.decision(request_id) {
            Some(ApprovalDecision::Approved) => self
                .pending
                .remove(request_id)
                .map(|(_, p)| p)
                .ok_or_else(|| "pending record missing".into()),
            Some(ApprovalDecision::Denied) => Err("approval denied".into()),
            Some(ApprovalDecision::Expired) | None => Err("approval not granted".into()),
        }
    }

    pub fn expire_stale(&self) {
        let now = now_ms();
        let stale: Vec<String> = self
            .pending
            .iter()
            .filter(|e| e.expires_at_ms <= now)
            .map(|e| e.key().clone())
            .collect();
        for id in stale {
            self.pending.remove(&id);
            self.decisions.insert(id, ApprovalDecision::Expired);
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destructive_requires_approval() {
        let policy = ApprovalPolicy::default();
        assert!(policy.required_for_capability("filesystem.delete"));
        assert!(!policy.required_for_capability("filesystem.read"));
    }

    #[test]
    fn approval_state_transitions() {
        assert!(ApprovalState::Pending.can_transition_to(ApprovalState::Approved));
        assert!(!ApprovalState::Denied.can_transition_to(ApprovalState::Executed));
        assert!(ApprovalState::Approved.can_transition_to(ApprovalState::Executed));
    }

    #[test]
    fn approve_deny_flow() {
        let store = ApprovalStore::new(60_000);
        let p = store.create_pending("filesystem.delete", "hash1", "s1", "t1");
        store.decide(&p.request_id, ApprovalDecision::Denied).unwrap();
        assert!(store.consume_approved(&p.request_id).is_err());
    }

    #[test]
    fn secrets_redacted_in_args_hash() {
        let args = serde_json::json!({"path": "x", "password": "secret"});
        let h1 = args_hash(&args);
        let h2 = args_hash(&serde_json::json!({"path": "x", "password": "other"}));
        assert_eq!(h1, h2);
    }
}
