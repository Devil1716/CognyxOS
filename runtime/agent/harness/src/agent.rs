use crate::modes::ExecutionMode;
use serde::{Deserialize, Serialize};

/// Persistent logical actor. Does not execute OS operations directly.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model_provider: String,
    pub system_context: String,
    pub skills: Vec<String>,
    pub capabilities: Vec<String>,
    pub execution_mode: ExecutionMode,
    pub policy_profile: String,
    pub memory_profile: String,
}

impl AgentDefinition {
    pub fn desktop_agent() -> Self {
        Self {
            id: "desktop-agent".into(),
            name: "Desktop Agent".into(),
            description: "Primary desktop interaction agent".into(),
            model_provider: "mock".into(),
            system_context: "You are the CognyxOS desktop agent.".into(),
            skills: vec![],
            capabilities: vec![
                "application.search".into(),
                "application.open".into(),
                "keyboard.type".into(),
                "window.focus".into(),
                "window.inspect".into(),
                "window.list".into(),
                "window.close".into(),
                "filesystem.list".into(),
                "filesystem.read".into(),
                "filesystem.write".into(),
                "process.list".into(),
                "system.memory".into(),
                "system.cpu".into(),
                "system.storage".into(),
                "system.network".into(),
                "system.devices".into(),
                "system.overview".into(),
            ],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "default".into(),
            memory_profile: "default".into(),
        }
    }

    pub fn filesystem_agent() -> Self {
        Self {
            id: "filesystem-agent".into(),
            name: "Filesystem Agent".into(),
            description: "Scoped filesystem operations".into(),
            model_provider: "mock".into(),
            system_context: "You handle filesystem capabilities.".into(),
            skills: vec![],
            capabilities: vec!["filesystem.read".into(), "filesystem.write".into()],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "filesystem".into(),
            memory_profile: "default".into(),
        }
    }

    pub fn system_agent() -> Self {
        Self {
            id: "system-agent".into(),
            name: "System Agent".into(),
            description: "Process, memory, CPU, storage, network, and hardware device management".into(),
            model_provider: "ollama".into(),
            system_context: "You are the Cognyx OS System Agent. Use system.* and process.list capabilities to inspect real host processes, RAM, CPU, storage drives, network adapters, and devices, then summarize clearly for the user.".into(),
            skills: vec![],
            capabilities: vec![
                "process.list".into(),
                "process.inspect".into(),
                "system.memory".into(),
                "system.cpu".into(),
                "system.storage".into(),
                "system.network".into(),
                "system.devices".into(),
                "system.overview".into(),
                "filesystem.list".into(),
                "filesystem.read".into(),
            ],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "system".into(),
            memory_profile: "default".into(),
        }
    }

    pub fn code_agent() -> Self {
        Self {
            id: "code-agent".into(),
            name: "Code Agent".into(),
            description: "Reads, writes, and organizes code and text files in the workspace".into(),
            model_provider: "ollama".into(),
            system_context: "You are the Cognyx OS Code Agent. Read, list, and write workspace files accurately using relative paths.".into(),
            skills: vec![],
            capabilities: vec![
                "filesystem.list".into(),
                "filesystem.read".into(),
                "filesystem.write".into(),
            ],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "code".into(),
            memory_profile: "default".into(),
        }
    }

    pub fn web_agent() -> Self {
        Self {
            id: "web-agent".into(),
            name: "Web Agent".into(),
            description: "Browser navigation and web content capture".into(),
            model_provider: "ollama".into(),
            system_context: "You are the Cognyx OS Web Agent. Navigate pages and save notes into the workspace.".into(),
            skills: vec![],
            capabilities: vec![
                "browser.navigate".into(),
                "browser.read".into(),
                "filesystem.write".into(),
            ],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "web".into(),
            memory_profile: "default".into(),
        }
    }

    pub fn productivity_agent() -> Self {
        Self {
            id: "productivity-agent".into(),
            name: "Productivity Agent".into(),
            description: "Applications, windows, clipboard, and daily notes".into(),
            model_provider: "ollama".into(),
            system_context: "You are the Cognyx OS Productivity Agent. Help manage apps, windows, clipboard, and workspace notes.".into(),
            skills: vec![],
            capabilities: vec![
                "application.search".into(),
                "application.open".into(),
                "window.list".into(),
                "window.focus".into(),
                "clipboard.read".into(),
                "clipboard.write".into(),
                "filesystem.list".into(),
                "filesystem.read".into(),
                "filesystem.write".into(),
            ],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "productivity".into(),
            memory_profile: "default".into(),
        }
    }

    pub fn analysis_agent() -> Self {
        Self {
            id: "analysis-agent".into(),
            name: "Analysis Agent".into(),
            description: "Inspects workspace files and system telemetry to synthesize reports".into(),
            model_provider: "ollama".into(),
            system_context: "You are the Cognyx OS Analysis Agent. Inspect files and telemetry, then write clear summaries or reports.".into(),
            skills: vec![],
            capabilities: vec![
                "filesystem.list".into(),
                "filesystem.read".into(),
                "filesystem.write".into(),
                "system.memory".into(),
                "system.cpu".into(),
                "system.storage".into(),
                "system.overview".into(),
                "process.list".into(),
            ],
            execution_mode: ExecutionMode::Standard,
            policy_profile: "analysis".into(),
            memory_profile: "default".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_agent_has_phase13_capabilities() {
        let agent = AgentDefinition::desktop_agent();
        assert!(agent.capabilities.contains(&"keyboard.type".into()));
        assert_eq!(agent.execution_mode, ExecutionMode::Standard);
    }
}
