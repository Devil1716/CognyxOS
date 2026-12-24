//! Capability adapter: TaskExecutor run_task → provider/tool (PR #3 port + write).

use crate::filesystem_read::{FilesystemReadTool, ReadToolError};
use crate::filesystem_write::{FilesystemWriteTool, WriteToolError};
use crate::ollama_provider::{OllamaProvider, OllamaProviderError};
use crate::task_graph::Task;
use std::collections::HashSet;
use std::sync::Arc;

pub struct CapabilityAdapter {
    model_provider: Arc<OllamaProvider>,
    filesystem_read: Arc<FilesystemReadTool>,
    filesystem_write: Option<Arc<FilesystemWriteTool>>,
}

impl CapabilityAdapter {
    pub fn new(
        model_provider: Arc<OllamaProvider>,
        filesystem_read: Arc<FilesystemReadTool>,
    ) -> Self {
        Self {
            model_provider,
            filesystem_read,
            filesystem_write: None,
        }
    }

    pub fn with_write(mut self, filesystem_write: Arc<FilesystemWriteTool>) -> Self {
        self.filesystem_write = Some(filesystem_write);
        self
    }

    fn required_caps(kind: &str) -> Option<&'static [&'static str]> {
        match kind {
            "model.inference" => Some(&["chat"]),
            "filesystem.read" => Some(&[FilesystemReadTool::CAPABILITY_ID]),
            "filesystem.write" => Some(&[FilesystemWriteTool::CAPABILITY_ID]),
            _ => None,
        }
    }

    pub fn run(&self, task: &Task) -> bool {
        let Some(required) = Self::required_caps(&task.kind) else {
            return false;
        };
        let declared: HashSet<&str> = task.capabilities.iter().map(|s| s.as_str()).collect();
        if !required.iter().any(|c| declared.contains(c)) {
            return false;
        }
        match task.kind.as_str() {
            "model.inference" => self.model_inference(task),
            "filesystem.read" => self.filesystem_read(task),
            "filesystem.write" => self.filesystem_write(task),
            _ => false,
        }
    }

    fn model_inference(&self, task: &Task) -> bool {
        let request_id = task.input.get("request_id").and_then(|v| v.as_str());
        let prompt = task.input.get("prompt").and_then(|v| v.as_str());
        let (Some(request_id), Some(prompt)) = (request_id, prompt) else {
            return false;
        };
        match self
            .model_provider
            .inference(request_id, prompt, "chat", Some(&task.task_id))
        {
            Ok(_) => true,
            Err(OllamaProviderError { .. }) => false,
        }
    }

    fn filesystem_read(&self, task: &Task) -> bool {
        match self.filesystem_read.execute(&task.input) {
            Ok(_) => true,
            Err(ReadToolError { .. }) => false,
        }
    }

    fn filesystem_write(&self, task: &Task) -> bool {
        let Some(tool) = &self.filesystem_write else {
            return false;
        };
        match tool.execute(&task.input) {
            Ok(_) => true,
            Err(WriteToolError { .. }) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ollama_provider::JsonClient;
    use serde_json::json;

    #[test]
    fn runs_filesystem_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hi").unwrap();
        let client: JsonClient = Box::new(|_, _, _, _| Ok(json!({"response": "ok", "done": true})));
        let provider = Arc::new(OllamaProvider::with_client("m", client));
        let read = Arc::new(FilesystemReadTool::new(dir.path(), None, None).unwrap());
        let adapter = CapabilityAdapter::new(provider, read);
        let task = Task::new(
            "t1",
            "filesystem.read",
            json!({"path": "a.txt"}),
            vec![FilesystemReadTool::CAPABILITY_ID.into()],
            vec![],
        );
        assert!(adapter.run(&task));
    }
}
