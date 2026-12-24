//! HarnessMetrics — log-only latency instrumentation (Phase 15 Part 29).

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HarnessMetrics {
    pub intent_ms: Option<u64>,
    pub plan_ms: Option<u64>,
    pub model_ms: Option<u64>,
    pub tool_ms: Option<u64>,
    pub gateway_ms: Option<u64>,
    pub verify_ms: Option<u64>,
    pub context_assemble_ms: Option<u64>,
    pub memory_retrieve_ms: Option<u64>,
}

pub struct MetricSpan {
    label: &'static str,
    started: Instant,
    metrics: Option<*mut HarnessMetrics>,
    field: MetricField,
}

#[derive(Clone, Copy)]
enum MetricField {
    Intent,
    Plan,
    Model,
    Tool,
    Gateway,
    Verify,
    ContextAssemble,
    MemoryRetrieve,
}

impl MetricSpan {
    pub fn start(label: &'static str, metrics: &mut HarnessMetrics, field: MetricField) -> Self {
        tracing::span!(tracing::Level::DEBUG, "harness.metric", label = label).in_scope(|| {});
        Self {
            label,
            started: Instant::now(),
            metrics: Some(metrics as *mut HarnessMetrics),
            field,
        }
    }
}

impl Drop for MetricSpan {
    fn drop(&mut self) {
        let ms = self.started.elapsed().as_millis() as u64;
        tracing::debug!(label = self.label, duration_ms = ms, "harness span");
        if let Some(ptr) = self.metrics {
            // SAFETY: pointer only used within synchronous scope of owner metrics struct.
            let metrics = unsafe { &mut *ptr };
            match self.field {
                MetricField::Intent => metrics.intent_ms = Some(ms),
                MetricField::Plan => metrics.plan_ms = Some(ms),
                MetricField::Model => metrics.model_ms = Some(ms),
                MetricField::Tool => metrics.tool_ms = Some(ms),
                MetricField::Gateway => metrics.gateway_ms = Some(ms),
                MetricField::Verify => metrics.verify_ms = Some(ms),
                MetricField::ContextAssemble => metrics.context_assemble_ms = Some(ms),
                MetricField::MemoryRetrieve => metrics.memory_retrieve_ms = Some(ms),
            }
        }
    }
}

pub fn context_span(metrics: &mut HarnessMetrics) -> MetricSpan {
    MetricSpan::start("context.assemble", metrics, MetricField::ContextAssemble)
}

pub fn model_span(metrics: &mut HarnessMetrics) -> MetricSpan {
    MetricSpan::start("model.generate", metrics, MetricField::Model)
}

pub fn tool_span(metrics: &mut HarnessMetrics) -> MetricSpan {
    MetricSpan::start("tool.invoke", metrics, MetricField::Tool)
}

pub fn verify_span(metrics: &mut HarnessMetrics) -> MetricSpan {
    MetricSpan::start("verify", metrics, MetricField::Verify)
}

pub fn memory_span(metrics: &mut HarnessMetrics) -> MetricSpan {
    MetricSpan::start("memory.retrieve", metrics, MetricField::MemoryRetrieve)
}

pub fn record_duration(d: Duration) -> u64 {
    d.as_millis() as u64
}
