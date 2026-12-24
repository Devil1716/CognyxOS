use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExecutionMode {
    Standard,
    Minimal,
    Safe,
    Autonomous,
    Creator,
}

impl Default for ExecutionMode {
    fn default() -> Self {
        Self::Standard
    }
}

#[derive(Clone, Debug, Default)]
pub struct ExecutionModeManager;

impl ExecutionModeManager {
    pub fn new() -> Self {
        Self
    }

    /// Returns true if the capability is allowed under the mode.
    /// Enforcement is defense-in-depth; Gateway PermissionEngine remains authoritative.
    pub fn allows(&self, mode: ExecutionMode, capability: &str) -> bool {
        match mode {
            ExecutionMode::Safe => matches!(
                capability,
                "filesystem.read"
                    | "filesystem.list"
                    | "filesystem.metadata"
                    | "application.list"
                    | "application.search"
                    | "application.inspect"
                    | "window.list"
                    | "window.inspect"
                    | "process.list"
                    | "process.inspect"
                    | "system.memory"
                    | "system.cpu"
                    | "system.storage"
                    | "system.network"
                    | "system.devices"
                    | "system.overview"
            ),
            ExecutionMode::Minimal => matches!(
                capability,
                "filesystem.read"
                    | "filesystem.list"
                    | "application.search"
                    | "application.list"
                    | "window.list"
            ),
            ExecutionMode::Standard => !matches!(
                capability,
                "process.start" | "process.launch" | "terminal.execute" | "camera.capture"
            ),
            ExecutionMode::Autonomous | ExecutionMode::Creator => true,
        }
    }

    pub fn filter_capabilities(&self, mode: ExecutionMode, caps: &[String]) -> Vec<String> {
        caps.iter()
            .filter(|c| self.allows(mode, c))
            .cloned()
            .collect()
    }

    pub fn deny_reason(&self, mode: ExecutionMode, capability: &str) -> Option<String> {
        if self.allows(mode, capability) {
            None
        } else {
            Some(format!(
                "Execution mode {:?} denies capability '{}'",
                mode, capability
            ))
        }
    }

    pub fn standard_grants() -> HashSet<String> {
        HashSet::from([
            "application.search".into(),
            "application.open".into(),
            "keyboard.type".into(),
            "keyboard.hotkey".into(),
            "window.list".into(),
            "window.focus".into(),
            "window.inspect".into(),
            "window.close".into(),
            "clipboard.read".into(),
            "clipboard.write".into(),
            "filesystem.read".into(),
            "filesystem.write".into(),
            "gui".into(),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_denies_write_and_keyboard() {
        let mgr = ExecutionModeManager::new();
        assert!(mgr.allows(ExecutionMode::Safe, "filesystem.read"));
        assert!(!mgr.allows(ExecutionMode::Safe, "filesystem.write"));
        assert!(!mgr.allows(ExecutionMode::Safe, "keyboard.type"));
    }

    #[test]
    fn standard_allows_phase13_caps() {
        let mgr = ExecutionModeManager::new();
        assert!(mgr.allows(ExecutionMode::Standard, "application.open"));
        assert!(mgr.allows(ExecutionMode::Standard, "keyboard.type"));
        assert!(mgr.allows(ExecutionMode::Standard, "filesystem.write"));
    }

    #[test]
    fn autonomous_allows_multi_step_caps_still_gateway_gated() {
        let mgr = ExecutionModeManager::new();
        assert!(mgr.allows(ExecutionMode::Autonomous, "filesystem.write"));
        assert!(mgr.allows(ExecutionMode::Autonomous, "keyboard.type"));
        assert!(mgr.allows(ExecutionMode::Autonomous, "application.open"));
        // Autonomous widens discovery only — Gateway / PermissionContext still enforce grants.
    }
}
