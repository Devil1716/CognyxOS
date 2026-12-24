use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookAction {
    Allow,
    Deny,
    Modify,
    Audit,
    Retry,
    Verify,
}

#[derive(Clone, Debug)]
pub struct HookDecision {
    pub action: HookAction,
    pub reason: Option<String>,
    pub modified_args: Option<Value>,
}

impl HookDecision {
    pub fn allow() -> Self {
        Self {
            action: HookAction::Allow,
            reason: None,
            modified_args: None,
        }
    }

    pub fn deny(reason: impl Into<String>) -> Self {
        Self {
            action: HookAction::Deny,
            reason: Some(reason.into()),
            modified_args: None,
        }
    }
}

pub trait CapabilityHook: Send + Sync {
    fn name(&self) -> &str;
    fn pre_execute(&self, capability: &str, args: &Value) -> HookDecision;
    fn post_execute(&self, capability: &str, result: &Value, success: bool) -> HookDecision;
}

/// Hooks may deny/modify/audit but cannot skip PermissionEngine or Gateway.
#[derive(Default, Clone)]
pub struct HookRegistry {
    hooks: Vec<Arc<dyn CapabilityHook>>,
}

impl HookRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, hook: Arc<dyn CapabilityHook>) {
        self.hooks.push(hook);
    }

    pub fn run_pre(&self, capability: &str, args: &Value) -> HookDecision {
        let mut current = args.clone();
        for hook in &self.hooks {
            let decision = hook.pre_execute(capability, &current);
            match decision.action {
                HookAction::Deny => return decision,
                HookAction::Modify => {
                    if let Some(modified) = decision.modified_args {
                        current = modified;
                    }
                }
                HookAction::Allow | HookAction::Audit | HookAction::Retry | HookAction::Verify => {}
            }
        }
        HookDecision {
            action: HookAction::Allow,
            reason: None,
            modified_args: Some(current),
        }
    }

    pub fn run_post(&self, capability: &str, result: &Value, success: bool) -> HookDecision {
        for hook in &self.hooks {
            let decision = hook.post_execute(capability, result, success);
            if decision.action == HookAction::Deny {
                return decision;
            }
        }
        HookDecision::allow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DenyWrite;

    impl CapabilityHook for DenyWrite {
        fn name(&self) -> &str {
            "deny-write"
        }
        fn pre_execute(&self, capability: &str, _args: &Value) -> HookDecision {
            if capability.contains("write") {
                HookDecision::deny("hook denied write")
            } else {
                HookDecision::allow()
            }
        }
        fn post_execute(&self, _: &str, _: &Value, _: bool) -> HookDecision {
            HookDecision::allow()
        }
    }

    #[test]
    fn hook_deny_blocks() {
        let mut reg = HookRegistry::new();
        reg.register(Arc::new(DenyWrite));
        let d = reg.run_pre("filesystem.write", &serde_json::json!({}));
        assert_eq!(d.action, HookAction::Deny);
    }
}
