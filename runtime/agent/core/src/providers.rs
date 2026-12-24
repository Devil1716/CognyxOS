//! Real model providers backed by HTTP: local Ollama and OpenAI-compatible servers.
//!
//! Selection is driven by the COGNYX_MODEL_* environment variables:
//!   COGNYX_MODEL_PROVIDER = ollama | openai | openai_compatible
//!   COGNYX_MODEL_ENDPOINT = http://127.0.0.1:11434 (default for ollama)
//!   COGNYX_MODEL_NAME     = model tag, e.g. llama3.2:3b
//! When COGNYX_MODEL_PROVIDER is unset, Cognyx keeps using the mock provider.

use crate::http_client::http_json;
use crate::model::{ModelCapabilities, ModelConfig, ModelProvider, ModelRequest, ModelResponse};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

/// Remove <think>...</think> blocks that reasoning models (e.g. Qwen3) emit.
pub fn strip_thinking(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</think>") {
            Some(end) => rest = &rest[start + end + "</think>".len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    // A stray closing tag means the opening tag came from the prompt template.
    if let Some(end) = out.find("</think>") {
        out = out[end + "</think>".len()..].to_string();
    }
    out.trim().to_string()
}

/// Real provider for a local (or LAN) Ollama server, using POST /api/chat.
pub struct OllamaProvider {
    config: ModelConfig,
}

impl OllamaProvider {
    pub fn new(config: ModelConfig) -> Self {
        Self { config }
    }

    pub fn model(&self) -> &str {
        &self.config.model
    }

    pub fn endpoint(&self) -> &str {
        &self.config.endpoint
    }

    /// List model tags installed on the server (GET /api/tags).
    pub fn list_models(&self) -> Result<Vec<String>, String> {
        let url = format!("{}/api/tags", self.config.endpoint.trim_end_matches('/'));
        let body = http_json(&url, "GET", None, 5.0, None)?;
        Ok(body
            .get("models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }
}

fn chat_messages(req: &ModelRequest) -> Vec<Value> {
    let mut messages = Vec::new();
    if let Some(msgs) = &req.messages {
        for m in msgs {
            messages.push(json!({"role": m.role, "content": m.content}));
        }
    }
    if !req.prompt.is_empty() || messages.is_empty() {
        messages.push(json!({"role": "user", "content": req.prompt}));
    }
    messages
}

#[async_trait]
impl ModelProvider for OllamaProvider {
    fn provider_name(&self) -> &str {
        "ollama"
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            reasoning: true,
            code_generation: true,
            function_calling: true,
            vision: false,
            max_context_tokens: 32_768,
        }
    }

    async fn generate(&self, req: ModelRequest) -> Result<ModelResponse, String> {
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || {
            let mut payload = json!({
                "model": config.model,
                "messages": chat_messages(&req),
                "stream": false,
                "options": {
                    "temperature": req.temperature,
                    "num_predict": req.max_tokens.max(1),
                },
            });
            // Reasoning models spend the token budget thinking; turn it off unless asked.
            let think = std::env::var("COGNYX_MODEL_THINK")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if !think {
                payload["think"] = json!(false);
            }
            let url = format!("{}/api/chat", config.endpoint.trim_end_matches('/'));
            let body = http_json(&url, "POST", Some(&payload), config.timeout_seconds, None)?;
            if let Some(err) = body.get("error").and_then(Value::as_str) {
                return Err(format!("ollama error: {err}"));
            }
            let text = body
                .pointer("/message/content")
                .and_then(Value::as_str)
                .ok_or_else(|| "ollama response missing message.content".to_string())?;
            let tokens = body
                .get("prompt_eval_count")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                + body.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
            Ok(ModelResponse {
                text: strip_thinking(text),
                tokens_used: tokens as usize,
                finish_reason: body
                    .get("done_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("stop")
                    .to_string(),
            })
        })
        .await
        .map_err(|e| format!("model task failed: {e}"))?
    }
}

/// Real provider for any OpenAI-compatible /v1/chat/completions server.
pub struct OpenAiCompatibleProvider {
    config: ModelConfig,
}

impl OpenAiCompatibleProvider {
    pub fn new(config: ModelConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl ModelProvider for OpenAiCompatibleProvider {
    fn provider_name(&self) -> &str {
        "openai-compatible"
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            reasoning: true,
            code_generation: true,
            function_calling: true,
            vision: false,
            max_context_tokens: 128_000,
        }
    }

    async fn generate(&self, req: ModelRequest) -> Result<ModelResponse, String> {
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || {
            let payload = json!({
                "model": config.model,
                "messages": chat_messages(&req),
                "temperature": req.temperature,
                "max_tokens": req.max_tokens.max(1),
            });
            let url = format!(
                "{}/v1/chat/completions",
                config.endpoint.trim_end_matches('/')
            );
            let key = config.api_key();
            let body = http_json(
                &url,
                "POST",
                Some(&payload),
                config.timeout_seconds,
                key.as_deref(),
            )?;
            let text = body
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing choices[0].message.content".to_string())?;
            Ok(ModelResponse {
                text: strip_thinking(text),
                tokens_used: body
                    .pointer("/usage/total_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
                finish_reason: body
                    .pointer("/choices/0/finish_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("stop")
                    .to_string(),
            })
        })
        .await
        .map_err(|e| format!("model task failed: {e}"))?
    }
}

/// Build the real provider selected by COGNYX_MODEL_PROVIDER, if any.
/// Returns Ok(None) when the variable is unset or names the mock provider.
pub fn provider_from_env() -> Result<Option<Arc<dyn ModelProvider>>, String> {
    let Some(config) = ModelConfig::from_env() else {
        return Ok(None);
    };
    provider_from_config(config)
}

/// Build the real provider from COGNYX_MODEL_* env vars or config/system/model.toml.
pub fn provider_from_env_or_config() -> Result<Option<Arc<dyn ModelProvider>>, String> {
    let Some(config) = ModelConfig::from_env_or_config() else {
        return Ok(None);
    };
    provider_from_config(config)
}

pub fn provider_from_config(
    config: ModelConfig,
) -> Result<Option<Arc<dyn ModelProvider>>, String> {
    match config.provider.to_ascii_lowercase().as_str() {
        "mock" => Ok(None),
        "ollama" => Ok(Some(Arc::new(OllamaProvider::new(config)))),
        "openai" | "openai_compatible" | "openai-compatible" => {
            Ok(Some(Arc::new(OpenAiCompatibleProvider::new(config))))
        }
        other => Err(format!(
            "unknown COGNYX_MODEL_PROVIDER '{other}' (expected ollama, openai, openai_compatible or mock)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn strips_thinking_blocks() {
        assert_eq!(strip_thinking("<think>hmm</think>\nhello"), "hello");
        assert_eq!(strip_thinking("hmm</think>answer"), "answer");
        assert_eq!(strip_thinking("plain"), "plain");
    }

    #[tokio::test]
    async fn ollama_provider_calls_api_chat_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 16384];
            let mut data = Vec::new();
            loop {
                let n = s.read(&mut buf).unwrap();
                data.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&data).to_string();
                if let Some(i) = text.find("\r\n\r\n") {
                    let len: usize = text
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                        .and_then(|l| l.split(':').nth(1))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if data.len() >= i + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let resp_body = json!({
                "message": {"role": "assistant", "content": "<think>x</think>{\"action\":\"final\",\"content\":\"real\"}"},
                "done": true,
                "done_reason": "stop",
                "eval_count": 7,
                "prompt_eval_count": 3
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            s.write_all(resp.as_bytes()).unwrap();
            String::from_utf8_lossy(&data).to_string()
        });
        let provider = OllamaProvider::new(ModelConfig {
            provider: "ollama".into(),
            endpoint: format!("http://{addr}"),
            model: "llama3.2:3b".into(),
            timeout_seconds: 5.0,
            temperature: 0.0,
            max_tokens: 64,
            api_key_env: None,
        });
        let res = provider
            .generate(ModelRequest {
                model_id: "ollama".into(),
                prompt: "hi".into(),
                messages: None,
                temperature: 0.0,
                max_tokens: 64,
            })
            .await
            .unwrap();
        assert_eq!(res.text, "{\"action\":\"final\",\"content\":\"real\"}");
        assert_eq!(res.tokens_used, 10);
        let req = server.join().unwrap();
        assert!(req.starts_with("POST /api/chat HTTP/1.1"), "{req}");
        assert!(req.contains("\"model\":\"llama3.2:3b\""), "{req}");
    }

    #[test]
    fn unknown_provider_is_an_error() {
        let cfg = ModelConfig {
            provider: "nope".into(),
            endpoint: "http://127.0.0.1:1".into(),
            model: "x".into(),
            timeout_seconds: 1.0,
            temperature: 0.0,
            max_tokens: 1,
            api_key_env: None,
        };
        assert!(provider_from_config(cfg).is_err());
    }
}
