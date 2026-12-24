use cognyx_capability::system_info::{collect_storage, list_directory_entries, StorageDrive};
use std::path::Path;

pub struct FilesystemService;

impl FilesystemService {
    pub fn new() -> Self {
        Self
    }

    pub fn list_drives(&self) -> Vec<StorageDrive> {
        collect_storage()
    }

    pub fn list_entries(&self, dir: &Path, limit: usize) -> Vec<serde_json::Value> {
        list_directory_entries(dir, limit)
    }
}

impl Default for FilesystemService {
    fn default() -> Self {
        Self::new()
    }
}
