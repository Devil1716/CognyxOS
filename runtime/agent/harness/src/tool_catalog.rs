//! Policy-aware tool catalog for model context.

use crate::agent::AgentDefinition;
use crate::modes::{ExecutionMode, ExecutionModeManager};
use cognyx_capability::CapabilityRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

pub struct ToolCatalog {
    tools: Vec<ToolSchema>,
}

impl ToolCatalog {
    pub fn empty() -> Self {
        Self { tools: vec![] }
    }

    pub fn for_agent(
        agent: &AgentDefinition,
        mode: ExecutionMode,
        registry: &CapabilityRegistry,
        modes: &ExecutionModeManager,
    ) -> Self {
        let mut tools = Vec::new();
        for cap in &agent.capabilities {
            let normalized = crate::tool_runtime::ToolRuntime::normalize_capability(cap);
            if !modes.allows(mode, &normalized) {
                continue;
            }
            if registry.lookup(&normalized, None).is_some() {
                tools.push(Self::schema_for(&normalized));
            }
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        Self { tools }
    }

    pub fn from_capabilities(
        capabilities: &[String],
        mode: ExecutionMode,
        registry: Arc<CapabilityRegistry>,
        modes: &ExecutionModeManager,
    ) -> Self {
        let mut tools = Vec::new();
        for cap in capabilities {
            let normalized = crate::tool_runtime::ToolRuntime::normalize_capability(cap);
            if !modes.allows(mode, &normalized) {
                continue;
            }
            if registry.lookup(&normalized, None).is_some() {
                tools.push(Self::schema_for(&normalized));
            }
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        Self { tools }
    }

    fn schema_for(capability: &str) -> ToolSchema {
        let (description, parameters) = match capability {
            "filesystem.list" => (
                "List files and folders in the workspace root or a relative subdirectory",
                json!({"type":"object","properties":{"path":{"type":"string"}}}),
            ),
            "filesystem.read" => (
                "Read file contents from allowed workspace root",
                json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}),
            ),
            "process.list" => (
                "List running processes on the host machine",
                json!({"type":"object","properties":{}}),
            ),
            "system.memory" => (
                "Get real host RAM usage (total_mb, used_mb, free_mb, usage_percent)",
                json!({"type":"object","properties":{}}),
            ),
            "system.cpu" => (
                "Get real host CPU model, core count, and current load percent",
                json!({"type":"object","properties":{}}),
            ),
            "system.storage" => (
                "Get real host disk drives with total, used, and free GB",
                json!({"type":"object","properties":{}}),
            ),
            "system.network" => (
                "Get active host network adapters and IPv4 addresses",
                json!({"type":"object","properties":{}}),
            ),
            "system.devices" => (
                "Get real host hardware devices (GPUs, disks, audio)",
                json!({"type":"object","properties":{}}),
            ),
            "system.overview" => (
                "BEST single tool for host diagnostics: returns real CPU, RAM memory usage, storage drives, network adapters, GPU/devices, and top running processes by RAM in one call",
                json!({"type":"object","properties":{"limit":{"type":"integer"}}}),
            ),
            "filesystem.write" | "filesystem.create" => (
                "Write content to a relative file path under the workspace root (always provide both path and content)",
                json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}),
            ),
            "keyboard.type" => (
                "Type text into the active input context",
                json!({"type":"object","properties":{"text":{"type":"string"},"window_id":{"type":"string"}},"required":["text"]}),
            ),
            "application.search" => (
                "Search for an installed application",
                json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}),
            ),
            "application.open" => (
                "Open an application by id",
                json!({"type":"object","properties":{"application_id":{"type":"string"}},"required":["application_id"]}),
            ),
            _ => (
                "Invoke capability via gateway",
                json!({"type":"object","additionalProperties": true}),
            ),
        };
        ToolSchema {
            name: capability.to_string(),
            description: description.to_string(),
            parameters,
        }
    }

    pub fn tools(&self) -> &[ToolSchema] {
        &self.tools
    }

    pub fn contains(&self, tool: &str) -> bool {
        let normalized = crate::tool_runtime::ToolRuntime::normalize_capability(tool);
        self.tools.iter().any(|t| t.name == normalized)
    }

    pub fn to_json(&self) -> Value {
        json!(self.tools)
    }

    pub fn validate_call(&self, tool: &str, args: &Value) -> Result<(), String> {
        let normalized = crate::tool_runtime::ToolRuntime::normalize_capability(tool);
        if normalized == "shell" || normalized == "bash" {
            return Err(format!("invented tool '{normalized}' is not allowed"));
        }
        let schema = self
            .tools
            .iter()
            .find(|t| t.name == normalized)
            .ok_or_else(|| format!("tool '{normalized}' not in catalog"))?;
        if let Some(required) = schema.parameters.get("required").and_then(|r| r.as_array()) {
            if let Some(obj) = args.as_object() {
                for key in required {
                    if let Some(k) = key.as_str() {
                        if !obj.contains_key(k) {
                            // filesystem.write accepts path OR destination
                            if normalized.starts_with("filesystem.write")
                                && (k == "path" || k == "destination")
                                && (obj.contains_key("path") || obj.contains_key("destination"))
                            {
                                continue;
                            }
                            return Err(format!("missing required argument '{k}'"));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentDefinition;

    #[test]
    fn safe_mode_excludes_write_tools() {
        let modes = ExecutionModeManager::new();
        let agent = AgentDefinition::filesystem_agent();
        for cap in &agent.capabilities {
            let normalized = crate::tool_runtime::ToolRuntime::normalize_capability(cap);
            if normalized == "filesystem.write" {
                assert!(!modes.allows(ExecutionMode::Safe, &normalized));
            }
            if normalized == "filesystem.read" {
                assert!(modes.allows(ExecutionMode::Safe, &normalized));
            }
        }
    }

    #[test]
    fn rejects_invented_shell_tool() {
        let catalog = ToolCatalog {
            tools: vec![ToolSchema {
                name: "filesystem.read".into(),
                description: "read".into(),
                parameters: json!({}),
            }],
        };
        assert!(catalog.validate_call("shell", &json!({})).is_err());
    }
}
