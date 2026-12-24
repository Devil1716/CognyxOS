//! HTTP OpenAI-compatible and Ollama ModelProvider adapters.

use async_trait::async_trait;
use cognyx_agent_core::{
    ModelCapabilities, ModelConfig, ModelProvider, ModelRequest, ModelResponse,
};
use serde_json::{json, Value};
use std::sync::Arc;

/// Injectable HTTP transport for tests (no network in CI).
pub type HttpTransport = Arc<
    dyn Fn(&str, &str, Value) -> Result<Value, String> + Send + Sync,
>;

pub struct HttpOpenAiCompatibleProvider {
    config: ModelConfig,
    transport: HttpTransport,
}

impl HttpOpenAiCompatibleProvider {
    pub fn new(config: ModelConfig, transport: HttpTransport) -> Self {
        Self { config, transport }
    }

    pub fn from_env(transport: HttpTransport) -> Option<Self> {
        let config = ModelConfig::from_env()?;
        if config.provider != "openai" && config.provider != "openai_compatible" {
            return None;
        }
        Some(Self::new(config, transport))
    }

    fn endpoint(&self) -> String {
        let base = self.config.endpoint.trim_end_matches('/');
        format!("{base}/v1/chat/completions")
    }

    fn build_body(&self, req: &ModelRequest) -> Value {
        let mut messages = Vec::new();
        if let Some(msgs) = &req.messages {
            for m in msgs {
                messages.push(json!({"role": m.role, "content": m.content}));
            }
        }
        if !req.prompt.is_empty() {
            messages.push(json!({"role": "user", "content": req.prompt}));
        }
        json!({
            "model": self.config.model,
            "messages": messages,
            "temperature": req.temperature,
            "max_tokens": req.max_tokens,
        })
    }

    fn parse_response(body: &Value) -> Result<ModelResponse, String> {
        let text = body
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing choices[0].message.content".to_string())?
            .to_string();
        let tokens = body
            .pointer("/usage/total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let finish = body
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .unwrap_or("stop")
            .to_string();
        Ok(ModelResponse {
            text,
            tokens_used: tokens,
            finish_reason: finish,
        })
    }
}

#[async_trait]
impl ModelProvider for HttpOpenAiCompatibleProvider {
    fn provider_name(&self) -> &str {
        "http-openai-compatible"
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
        let body = self.build_body(&req);
        let endpoint = self.endpoint();
        let response = (self.transport)(&endpoint, "POST", body)?;
        Self::parse_response(&response)
    }
}

pub type OllamaJsonClient = Arc<
    dyn Fn(&str, &str, Option<&Value>, f64) -> Result<Value, String> + Send + Sync,
>;

pub struct OllamaModelAdapter {
    model_id: String,
    base_url: String,
    timeout_seconds: f64,
    client: OllamaJsonClient,
}

impl OllamaModelAdapter {
    pub fn new(
        model_id: impl Into<String>,
        base_url: impl Into<String>,
        timeout_seconds: f64,
        client: OllamaJsonClient,
    ) -> Self {
        Self {
            model_id: model_id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            timeout_seconds,
            client,
        }
    }

    pub fn from_env(client: OllamaJsonClient) -> Option<Self> {
        let config = ModelConfig::from_env()?;
        if config.provider != "ollama" {
            return None;
        }
        Some(Self::new(
            config.model,
            config.endpoint,
            config.timeout_seconds,
            client,
        ))
    }
}

#[async_trait]
impl ModelProvider for OllamaModelAdapter {
    fn provider_name(&self) -> &str {
        "ollama"
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            reasoning: true,
            code_generation: true,
            function_calling: false,
            vision: false,
            max_context_tokens: 32_768,
        }
    }

    async fn generate(&self, req: ModelRequest) -> Result<ModelResponse, String> {
        let prompt = if !req.prompt.is_empty() {
            req.prompt.clone()
        } else {
            req.messages
                .as_ref()
                .map(|msgs| {
                    msgs.iter()
                        .map(|m| format!("{}: {}", m.role, m.content))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default()
        };
        let payload = json!({
            "model": self.model_id,
            "prompt": prompt,
            "stream": false,
            "options": {"temperature": req.temperature},
        });
        let url = format!("{}/api/generate", self.base_url);
        let body = (self.client)(
            &url,
            "POST",
            Some(&payload),
            self.timeout_seconds,
        )?;
        let text = body
            .get("response")
            .and_then(Value::as_str)
            .ok_or_else(|| "ollama response missing 'response' field".to_string())?
            .to_string();
        Ok(ModelResponse {
            text,
            tokens_used: body
                .get("eval_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            finish_reason: if body.get("done").and_then(Value::as_bool) == Some(true) {
                "stop".into()
            } else {
                "unknown".into()
            },
        })
    }
}

/// Mock provider returning a fixed sequence of structured JSON responses.
pub struct ScriptedModelProvider {
    responses: Vec<String>,
    index: std::sync::Mutex<usize>,
}

impl ScriptedModelProvider {
    pub fn new(responses: Vec<String>) -> Self {
        Self {
            responses,
            index: std::sync::Mutex::new(0),
        }
    }
}

#[async_trait]
impl ModelProvider for ScriptedModelProvider {
    fn provider_name(&self) -> &str {
        "scripted-mock"
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            reasoning: true,
            code_generation: true,
            function_calling: true,
            vision: false,
            max_context_tokens: 8192,
        }
    }

    async fn generate(&self, _req: ModelRequest) -> Result<ModelResponse, String> {
        let mut idx = self.index.lock().map_err(|e| e.to_string())?;
        let text = if *idx < self.responses.len() {
            let t = self.responses[*idx].clone();
            *idx += 1;
            t
        } else {
            r#"{"action":"final","content":"done"}"#.to_string()
        };
        Ok(ModelResponse {
            text,
            tokens_used: 1,
            finish_reason: "stop".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn openai_adapter_parses_injected_response() {
        let transport: HttpTransport = Arc::new(|_url, _method, _body| {
            Ok(json!({
                "choices": [{"message": {"content": r#"{"action":"final","content":"ok"}"#}, "finish_reason": "stop"}],
                "usage": {"total_tokens": 10}
            }))
        });
        let config = ModelConfig {
            provider: "openai_compatible".into(),
            endpoint: "http://localhost:8080".into(),
            model: "gpt-test".into(),
            timeout_seconds: 30.0,
            temperature: 0.0,
            max_tokens: 256,
            api_key_env: None,
        };
        let provider = HttpOpenAiCompatibleProvider::new(config, transport);
        let res = provider
            .generate(ModelRequest {
                model_id: "gpt-test".into(),
                prompt: "hello".into(),
                messages: None,
                temperature: 0.0,
                max_tokens: 64,
            })
            .await
            .unwrap();
        assert!(res.text.contains("final"));
    }

    #[tokio::test]
    async fn ollama_adapter_uses_injected_client() {
        let client: OllamaJsonClient = Arc::new(|_url, _method, _payload, _timeout| {
            Ok(json!({"response": r#"{"action":"final","content":"hi"}"#, "done": true}))
        });
        let provider = OllamaModelAdapter::new("llama3", "http://localhost:11434", 30.0, client);
        let res = provider
            .generate(ModelRequest {
                model_id: "llama3".into(),
                prompt: "test".into(),
                messages: None,
                temperature: 0.0,
                max_tokens: 64,
            })
            .await
            .unwrap();
        assert!(res.text.contains("final"));
    }
}
