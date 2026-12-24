//! Controlled file transfer shared by host and VM isolation drivers.

use crate::environment::validate_relative_path;
use crate::error::EnvironmentError;
use crate::types::{TransferDirection, TransferRequest, TransferResult};
use std::path::{Path, PathBuf};

fn is_sensitive_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    [".env", "credential", "secret", "password", "token"]
        .iter()
        .any(|needle| lower.contains(needle))
}

pub fn transfer_within_root(
    root: &Path,
    request: TransferRequest,
) -> Result<TransferResult, EnvironmentError> {
    match request.direction {
        TransferDirection::HostToEnvironment => {
            let dest_rel = validate_relative_path(&request.destination_path)?;
            let dest = root.join(&dest_rel);
            if !dest.starts_with(root) {
                return Err(EnvironmentError::PathNotAllowed(
                    "destination escapes environment root".into(),
                ));
            }
            if is_sensitive_path(&dest) {
                return Err(EnvironmentError::FileTransferDenied(
                    "destination filename not allowed".into(),
                ));
            }
            let source = PathBuf::from(&request.source_path);
            if !source.exists() {
                return Err(EnvironmentError::FileTransferDenied(format!(
                    "source does not exist: {}",
                    source.display()
                )));
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| EnvironmentError::FileTransferDenied(e.to_string()))?;
            }
            let bytes = std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
            std::fs::copy(&source, &dest)
                .map_err(|e| EnvironmentError::FileTransferDenied(e.to_string()))?;
            Ok(TransferResult {
                success: true,
                resolved_source: source.display().to_string(),
                resolved_destination: dest.display().to_string(),
                bytes_transferred: bytes,
                error: None,
            })
        }
        TransferDirection::EnvironmentToHost => {
            let src_rel = validate_relative_path(&request.source_path)?;
            let src = root.join(&src_rel);
            if !src.starts_with(root) || !src.exists() {
                return Err(EnvironmentError::FileTransferDenied(format!(
                    "environment file not found: {}",
                    src.display()
                )));
            }
            let dest = PathBuf::from(&request.destination_path);
            if is_sensitive_path(&dest) {
                return Err(EnvironmentError::FileTransferDenied(
                    "host destination not allowed".into(),
                ));
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| EnvironmentError::FileTransferDenied(e.to_string()))?;
            }
            let bytes = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
            std::fs::copy(&src, &dest)
                .map_err(|e| EnvironmentError::FileTransferDenied(e.to_string()))?;
            Ok(TransferResult {
                success: true,
                resolved_source: src.display().to_string(),
                resolved_destination: dest.display().to_string(),
                bytes_transferred: bytes,
                error: None,
            })
        }
    }
}
