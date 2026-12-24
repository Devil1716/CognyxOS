use async_trait::async_trait;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub reasoning: bool,
    pub code_generation: bool,
    pub function_calling: bool,
    pub vision: bool,
    pub max_context_tokens: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelConfig {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    pub timeout_seconds: f64,
    pub temperature: f32,
    pub max_tokens: usize,
    /// Name of env var holding API key — never logged.
    pub api_key_env: Option<String>,
}

impl ModelConfig {
    /// Load from `COGNYX_MODEL_*` environment variables.
    pub fn from_env() -> Option<Self> {
        let provider = std::env::var("COGNYX_MODEL_PROVIDER").ok()?;
        if provider.is_empty() {
            return None;
        }
        let endpoint = std::env::var("COGNYX_MODEL_ENDPOINT")
            .unwrap_or_else(|_| "http://localhost:11434".into());
        let model = std::env::var("COGNYX_MODEL_NAME").unwrap_or_else(|_| "llama3".into());
        let timeout_seconds = std::env::var("COGNYX_MODEL_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60.0);
        let temperature = std::env::var("COGNYX_MODEL_TEMPERATURE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        let max_tokens = std::env::var("COGNYX_MODEL_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1024);
        let api_key_env = std::env::var("COGNYX_MODEL_API_KEY_ENV").ok();
        Some(Self {
            provider,
            endpoint,
            model,
            timeout_seconds,
            temperature,
            max_tokens,
            api_key_env,
        })
    }

    /// Load from a TOML file (e.g. config/system/model.toml).
    pub fn from_file(path: &std::path::Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let parsed: toml::Value = raw.parse().ok()?;
        let provider = parsed.get("provider")?.as_str()?.trim().to_string();
        if provider.is_empty() {
            return None;
        }
        let endpoint = parsed
            .get("endpoint")
            .and_then(toml::Value::as_str)
            .unwrap_or("http://127.0.0.1:11434")
            .to_string();
        let model = parsed
            .get("model")
            .and_then(toml::Value::as_str)
            .unwrap_or("qwen3:8b")
            .to_string();
        let timeout_seconds = parsed
            .get("timeout_seconds")
            .and_then(toml::Value::as_float)
            .or_else(|| parsed.get("timeout_seconds").and_then(toml::Value::as_integer).map(|v| v as f64))
            .unwrap_or(90.0);
        let temperature = parsed
            .get("temperature")
            .and_then(toml::Value::as_float)
            .map(|v| v as f32)
            .unwrap_or(0.0);
        let max_tokens = parsed
            .get("max_tokens")
            .and_then(toml::Value::as_integer)
            .map(|v| v.max(64) as usize)
            .unwrap_or(1024);
        let api_key_env = parsed
            .get("api_key_env")
            .and_then(toml::Value::as_str)
            .map(str::to_string);
        Some(Self {
            provider,
            endpoint,
            model,
            timeout_seconds,
            temperature,
            max_tokens,
            api_key_env,
        })
    }

    /// Search standard config file locations for model.toml.
    pub fn from_config_files() -> Option<Self> {
        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("config").join("system").join("model.toml"));
        }
        if let Ok(exe) = std::env::current_exe() {
            for anc in exe.ancestors().take(5) {
                candidates.push(anc.join("config").join("system").join("model.toml"));
            }
        }
        #[cfg(target_os = "windows")]
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(std::path::PathBuf::from(local).join("CognyxOS").join("model.toml"));
        }
        #[cfg(not(target_os = "windows"))]
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(std::path::PathBuf::from(home).join(".config").join("cognyxos").join("model.toml"));
        }
        for path in candidates {
            if let Some(cfg) = Self::from_file(&path) {
                return Some(cfg);
            }
        }
        None
    }

    /// Resolve from COGNYX_MODEL_* env vars first, then fall back to model.toml config files.
    pub fn from_env_or_config() -> Option<Self> {
        Self::from_env().or_else(Self::from_config_files)
    }

    pub fn api_key(&self) -> Option<String> {
        self.api_key_env
            .as_ref()
            .and_then(|name| std::env::var(name).ok())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelRequest {
    pub model_id: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<ChatMessage>>,
    pub temperature: f32,
    pub max_tokens: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelResponse {
    pub text: String,
    pub tokens_used: usize,
    pub finish_reason: String,
}

#[async_trait]
pub trait ModelProvider: Send + Sync {
    fn provider_name(&self) -> &str;
    fn capabilities(&self) -> ModelCapabilities;
    async fn generate(&self, req: ModelRequest) -> Result<ModelResponse, String>;
}

pub struct MockModelProvider {
    name: String,
}

impl Default for MockModelProvider {
    fn default() -> Self {
        Self::new("mock-llm-v1")
    }
}

impl MockModelProvider {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

#[async_trait]
impl ModelProvider for MockModelProvider {
    fn provider_name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            reasoning: true,
            code_generation: true,
            function_calling: true,
            vision: false,
            max_context_tokens: 32768,
        }
    }

    async fn generate(&self, req: ModelRequest) -> Result<ModelResponse, String> {
        Ok(ModelResponse {
            text: format!("Mock LLM response for: '{}'", req.prompt),
            tokens_used: 42,
            finish_reason: "stop".to_string(),
        })
    }
}

pub struct ModelRegistry {
    providers: DashMap<String, Arc<dyn ModelProvider>>,
}

impl Default for ModelRegistry {
    fn default() -> Self {
        let registry = Self::new();
        registry.register_provider(Arc::new(MockModelProvider::default()));
        registry
    }
}

impl ModelRegistry {
    pub fn new() -> Self {
        Self {
            providers: DashMap::new(),
        }
    }

    pub fn register_provider(&self, provider: Arc<dyn ModelProvider>) {
        self.providers
            .insert(provider.provider_name().to_string(), provider);
    }

    pub fn get_provider(&self, name: &str) -> Option<Arc<dyn ModelProvider>> {
        self.providers.get(name).map(|entry| entry.value().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_mock_model_provider() {
        let registry = ModelRegistry::default();
        let provider = registry.get_provider("mock-llm-v1").unwrap();

        let req = ModelRequest {
            model_id: "mock-llm-v1".to_string(),
            prompt: "Test prompt".to_string(),
            messages: None,
            temperature: 0.7,
            max_tokens: 100,
        };

        let res = provider.generate(req).await.unwrap();
        assert!(res.text.contains("Mock LLM response"));
    }

    #[test]
    fn model_config_from_env() {
        std::env::set_var("COGNYX_MODEL_PROVIDER", "ollama");
        std::env::set_var("COGNYX_MODEL_ENDPOINT", "http://127.0.0.1:11434");
        std::env::set_var("COGNYX_MODEL_NAME", "test-model");
        let cfg = ModelConfig::from_env().unwrap();
        assert_eq!(cfg.provider, "ollama");
        assert_eq!(cfg.model, "test-model");
        std::env::remove_var("COGNYX_MODEL_PROVIDER");
        std::env::remove_var("COGNYX_MODEL_ENDPOINT");
        std::env::remove_var("COGNYX_MODEL_NAME");
    }
}
