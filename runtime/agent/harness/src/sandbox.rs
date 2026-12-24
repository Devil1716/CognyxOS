use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Sandbox abstraction — strongest practical restrictions without overengineering.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub filesystem_root: Option<PathBuf>,
    pub allow_network: bool,
    pub allow_process_launch: bool,
    pub allow_gui: bool,
    pub allow_devices: bool,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            filesystem_root: None,
            allow_network: false,
            allow_process_launch: false,
            allow_gui: true,
            allow_devices: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SandboxManager {
    policy: SandboxPolicy,
}

impl SandboxManager {
    pub fn new(policy: SandboxPolicy) -> Self {
        Self { policy }
    }

    pub fn with_filesystem_root(root: impl Into<PathBuf>) -> Self {
        Self {
            policy: SandboxPolicy {
                filesystem_root: Some(root.into()),
                ..SandboxPolicy::default()
            },
        }
    }

    pub fn policy(&self) -> &SandboxPolicy {
        &self.policy
    }

    /// Fail-closed path check relative to sandbox root when configured.
    pub fn check_path(&self, relative: &Path) -> Result<PathBuf, String> {
        if relative.is_absolute()
            || relative.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::RootDir
                )
            })
        {
            return Err("SANDBOX: path must be relative within sandbox root".into());
        }
        match &self.policy.filesystem_root {
            Some(root) => Ok(root.join(relative)),
            None => Ok(relative.to_path_buf()),
        }
    }

    pub fn allows_network(&self) -> bool {
        self.policy.allow_network
    }

    pub fn allows_process_launch(&self) -> bool {
        self.policy.allow_process_launch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_dir() {
        let sb = SandboxManager::with_filesystem_root("/tmp/sandbox");
        assert!(sb.check_path(Path::new("../etc/passwd")).is_err());
        assert!(sb.check_path(Path::new("ok.txt")).is_ok());
    }
}
