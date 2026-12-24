//! Local Ollama model provider (PR #3 port). Injected JSON client for tests.

use crate::events::{Event, EventBus};
use serde_json::{json, Value};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
#[error("{message}")]
pub struct OllamaProviderError {
    pub failure_mode: String,
    pub message: String,
}

pub type JsonClient = Box<
    dyn Fn(&str, &str, Option<&Value>, f64) -> Result<Value, OllamaProviderError> + Send + Sync,
>;

pub struct OllamaProvider {
    pub model_id: String,
    pub base_url: String,
    timeout_seconds: f64,
    json_client: JsonClient,
    event_bus: Option<EventBus>,
    publisher: Option<String>,
    loaded: Mutex<bool>,
    instance_id: Mutex<Option<String>>,
    load_result: Mutex<Value>,
}

impl OllamaProvider {
    pub const PROVIDER_ID: &'static str = "ollama";

    pub fn new(
        model_id: impl Into<String>,
        base_url: impl Into<String>,
        timeout_seconds: f64,
        json_client: JsonClient,
        event_bus: Option<EventBus>,
        publisher: Option<String>,
    ) -> Result<Self, String> {
        let model_id = model_id.into();
        if model_id.is_empty() {
            return Err("model_id is required.".into());
        }
        if event_bus.is_some() && publisher.as_ref().map(|p| p.is_empty()).unwrap_or(true) {
            return Err("publisher is required when event_bus is provided.".into());
        }
        Ok(Self {
            model_id,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            timeout_seconds,
            json_client,
            event_bus,
            publisher,
            loaded: Mutex::new(false),
            instance_id: Mutex::new(None),
            load_result: Mutex::new(Value::Null),
        })
    }

    /// Test helper: provider that always answers from the injected client.
    pub fn with_client(model_id: &str, client: JsonClient) -> Self {
        Self::new(model_id, "http://localhost:11434", 30.0, client, None, None).unwrap()
    }

    fn publish(&self, event_type: &str, payload: Value) {
        let Some(bus) = &self.event_bus else {
            return;
        };
        let publisher = self
            .publisher
            .as_ref()
            .expect("Model event publisher is not configured.");
        bus.publish(Event {
            event_type: event_type.into(),
            payload,
            publisher: publisher.clone(),
            aggregate_id: Self::PROVIDER_ID.into(),
        });
    }

    pub fn load(&self) -> Result<Value, OllamaProviderError> {
        let mut loaded = self.loaded.lock().expect("ollama loaded");
        if *loaded {
            return Ok(self.load_result.lock().expect("load result").clone());
        }
        // Probe availability.
        (self.json_client)(
            "GET",
            &format!("{}/api/tags", self.base_url),
            None,
            self.timeout_seconds.min(5.0),
        )?;
        let instance_id = Uuid::now_v7().to_string();
        let result = json!({
            "provider_id": Self::PROVIDER_ID,
            "model_id": self.model_id,
            "instance_id": instance_id,
            "loaded": true,
        });
        *self.instance_id.lock().expect("instance") = Some(instance_id.clone());
        *self.load_result.lock().expect("load result") = result.clone();
        *loaded = true;
        self.publish(
            "org.cognyx.model.loaded",
            json!({
                "provider_id": Self::PROVIDER_ID,
                "model_id": self.model_id,
                "instance_id": instance_id,
            }),
        );
        Ok(result)
    }

    pub fn unload(&self, reason: &str) -> Value {
        let mut loaded = self.loaded.lock().expect("ollama loaded");
        if !*loaded {
            return json!({"unloaded": false});
        }
        *loaded = false;
        *self.instance_id.lock().expect("instance") = None;
        self.publish(
            "org.cognyx.model.unloaded",
            json!({
                "provider_id": Self::PROVIDER_ID,
                "model_id": self.model_id,
                "reason": reason,
            }),
        );
        json!({
            "provider_id": Self::PROVIDER_ID,
            "model_id": self.model_id,
            "reason": reason,
            "unloaded": true,
        })
    }

    pub fn inference(
        &self,
        request_id: &str,
        prompt: &str,
        capability: &str,
        correlation_id: Option<&str>,
    ) -> Result<Value, OllamaProviderError> {
        if request_id.is_empty() {
            return Err(OllamaProviderError {
                failure_mode: "validation_failed".into(),
                message: "request_id is required.".into(),
            });
        }
        if prompt.is_empty() {
            return Err(OllamaProviderError {
                failure_mode: "validation_failed".into(),
                message: "prompt must be a non-empty string.".into(),
            });
        }
        if capability != "chat" {
            return Err(OllamaProviderError {
                failure_mode: "not_supported".into(),
                message: format!("Capability '{capability}' is not supported."),
            });
        }
        let payload = json!({
            "model": self.model_id,
            "prompt": prompt,
            "stream": false,
        });
        let data = (self.json_client)(
            "POST",
            &format!("{}/api/generate", self.base_url),
            Some(&payload),
            self.timeout_seconds,
        )?;
        let response_text = data.get("response").and_then(|v| v.as_str()).ok_or_else(|| {
            OllamaProviderError {
                failure_mode: "internal".into(),
                message: "Ollama returned a malformed inference response.".into(),
            }
        })?;
        Ok(json!({
            "provider_id": Self::PROVIDER_ID,
            "model_id": self.model_id,
            "request_id": request_id,
            "capability": capability,
            "correlation_id": correlation_id,
            "content": response_text,
            "done": data.get("done").and_then(|v| v.as_bool()).unwrap_or(true),
        }))
    }

    pub fn health(&self) -> &'static str {
        match (self.json_client)(
            "GET",
            &format!("{}/api/tags", self.base_url),
            None,
            self.timeout_seconds.min(5.0),
        ) {
            Ok(_) => {
                if *self.loaded.lock().expect("loaded") {
                    "ready"
                } else {
                    "degraded"
                }
            }
            Err(_) => "unavailable",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn load_publishes_once() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let bus = EventBus::new();
        let events_c = events.clone();
        bus.subscribe(move |e| {
            events_c.lock().unwrap().push(e.event_type.clone());
        });
        let client: JsonClient = Box::new(|_m, _u, _p, _t| Ok(json!({"models": []})));
        let provider = OllamaProvider::new(
            "llama3.2",
            "http://localhost:11434",
            5.0,
            client,
            Some(bus),
            Some("test".into()),
        )
        .unwrap();
        provider.load().unwrap();
        provider.load().unwrap();
        let ev = events.lock().unwrap();
        assert_eq!(ev.iter().filter(|e| *e == "org.cognyx.model.loaded").count(), 1);
    }
}
