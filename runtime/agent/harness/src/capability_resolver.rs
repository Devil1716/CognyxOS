//! Capability resolver — lookup only, never executes.

use cognyx_capability::{CapabilityDefinition, CapabilityRegistry};
use std::sync::Arc;

pub struct CapabilityResolver {
    registry: Arc<CapabilityRegistry>,
}

impl CapabilityResolver {
    pub fn new(registry: Arc<CapabilityRegistry>) -> Self {
        Self { registry }
    }

    pub fn exists(&self, capability_id: &str) -> bool {
        self.registry.lookup(capability_id, None).is_some()
    }

    pub fn lookup(&self, capability_id: &str) -> Option<CapabilityDefinition> {
        self.registry.lookup(capability_id, None)
    }

    pub fn provider_ids(&self, capability_id: &str) -> Vec<String> {
        self.registry.provider_ids_for(capability_id)
    }

    pub fn required_permissions(&self, capability_id: &str) -> Vec<String> {
        self.lookup(capability_id)
            .map(|d| d.metadata.required_permissions)
            .unwrap_or_default()
    }

    pub fn list(&self) -> Vec<CapabilityDefinition> {
        self.registry.list()
    }

    pub fn registry(&self) -> Arc<CapabilityRegistry> {
        Arc::clone(&self.registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognyx_capability::LocalFilesystemProvider;
    use std::sync::Arc;

    #[test]
    fn resolves_filesystem_without_executing() {
        let registry = Arc::new(CapabilityRegistry::new());
        let _ = registry.register_provider(Arc::new(LocalFilesystemProvider::new(
            "test-fs",
            "test-runtime",
            std::env::temp_dir(),
        )));
        let resolver = CapabilityResolver::new(registry);
        assert!(resolver.exists("filesystem.read"));
        assert!(!resolver.provider_ids("filesystem.read").is_empty());
    }
}
