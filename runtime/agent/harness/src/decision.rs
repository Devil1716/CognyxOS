//! Structured model decision parsing for AgentLoop.

use crate::failure::HarnessFailure;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AgentAction {
    ToolCall {
        tool: String,
        arguments: Value,
    },
    Final {
        content: String,
    },
    Replan {
        reason: String,
    },
}

pub struct DecisionParser;

impl DecisionParser {
    /// Parse structured JSON decisions. Falls back to legacy `DONE` / `TOOL:` protocol.
    pub fn parse(text: &str) -> Result<AgentAction, HarnessFailure> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(HarnessFailure::ModelFailure(
                "empty model response".into(),
            ));
        }

        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            return Self::parse_json(&value);
        }

        // Legacy mock protocol must win over incidental `{...}` argument blobs.
        if trimmed.eq_ignore_ascii_case("DONE")
            || trimmed.starts_with("TOOL:")
            || trimmed.starts_with("tool:")
        {
            return Self::parse_legacy(trimmed);
        }

        // Some providers wrap JSON in markdown fences.
        if let Some(inner) = Self::extract_json_block(trimmed) {
            if let Ok(value) = serde_json::from_str::<Value>(&inner) {
                return Self::parse_json(&value);
            }
        }

        Self::parse_legacy(trimmed)
    }

    fn parse_json(value: &Value) -> Result<AgentAction, HarnessFailure> {
        if let Ok(action) = serde_json::from_value::<AgentAction>(value.clone()) {
            return Ok(action);
        }
        let action = value
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| HarnessFailure::ModelFailure("missing action field".into()))?;
        match action {
            "tool_call" | "tool" | "call_tool" => {
                let tool = value
                    .get("tool")
                    .or_else(|| value.get("name"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| HarnessFailure::ModelFailure("tool_call missing tool".into()))?
                    .to_string();
                let arguments = value
                    .get("arguments")
                    .or_else(|| value.get("args"))
                    .cloned()
                    .unwrap_or(Value::Object(Default::default()));
                Ok(AgentAction::ToolCall { tool, arguments })
            }
            "final" | "done" | "complete" => {
                let content = value
                    .get("content")
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                Ok(AgentAction::Final { content })
            }
            "replan" => {
                let reason = value
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("replan requested")
                    .to_string();
                Ok(AgentAction::Replan { reason })
            }
            // Some models echo the word "plan" or name the action after the tool.
            other
                if value.get("tool").or_else(|| value.get("name")).is_some()
                    && value.get("arguments").or_else(|| value.get("args")).is_some() =>
            {
                let tool = value
                    .get("tool")
                    .or_else(|| value.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(other)
                    .to_string();
                let arguments = value
                    .get("arguments")
                    .or_else(|| value.get("args"))
                    .cloned()
                    .unwrap_or(Value::Object(Default::default()));
                Ok(AgentAction::ToolCall { tool, arguments })
            }
            other => Err(HarnessFailure::ModelFailure(format!(
                "unknown action '{other}'"
            ))),
        }
    }

    fn parse_legacy(text: &str) -> Result<AgentAction, HarnessFailure> {
        if text.eq_ignore_ascii_case("DONE") {
            return Ok(AgentAction::Final {
                content: String::new(),
            });
        }
        if let Some(rest) = text.strip_prefix("TOOL:") {
            let mut parts = rest.splitn(2, ':');
            let tool = parts.next().unwrap_or("").trim().to_string();
            let args_raw = parts.next().unwrap_or("{}").trim();
            let arguments: Value =
                serde_json::from_str(args_raw).unwrap_or(Value::Object(Default::default()));
            if tool.is_empty() {
                return Err(HarnessFailure::ModelFailure(
                    "TOOL: prefix missing capability".into(),
                ));
            }
            return Ok(AgentAction::ToolCall { tool, arguments });
        }
        // Non-structured free text from mock providers → treat as final.
        Ok(AgentAction::Final {
            content: text.to_string(),
        })
    }

    fn extract_json_block(text: &str) -> Option<String> {
        let start = text.find('{')?;
        let end = text.rfind('}')?;
        if end > start {
            Some(text[start..=end].to_string())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_call_json() {
        let action = DecisionParser::parse(
            r#"{"action":"tool_call","tool":"filesystem.write","arguments":{"path":"a.txt","content":"hi"}}"#,
        )
        .unwrap();
        assert!(matches!(
            action,
            AgentAction::ToolCall { ref tool, .. } if tool == "filesystem.write"
        ));
    }

    #[test]
    fn parses_final_json() {
        let action = DecisionParser::parse(r#"{"action":"final","content":"done"}"#).unwrap();
        assert!(matches!(action, AgentAction::Final { .. }));
    }

    #[test]
    fn rejects_malformed_json_action() {
        let err = DecisionParser::parse(r#"{"action":"tool_call"}"#).unwrap_err();
        assert!(matches!(err, HarnessFailure::ModelFailure(_)));
    }

    #[test]
    fn legacy_tool_prefix_still_works() {
        let action =
            DecisionParser::parse(r#"TOOL:filesystem.read:{"path":"hello.txt"}"#).unwrap();
        assert!(matches!(
            action,
            AgentAction::ToolCall { ref tool, .. } if tool == "filesystem.read"
        ));
    }

    #[test]
    fn legacy_done_works() {
        let action = DecisionParser::parse("DONE").unwrap();
        assert!(matches!(action, AgentAction::Final { .. }));
    }
}
