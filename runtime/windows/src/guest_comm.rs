use tracing::{info, warn};

/// Guest control channel between Cognyx host and Windows VM (Phase 17).
///
/// Today: vsock-oriented guest agent protocol. Mock / simulate mode answers
/// immediately. Real guest agent wiring is readiness-gated and fail-closed.
pub struct WindowsGuestCommunication {
    pub vm_id: String,
    pub vsock_port: u32,
    /// When true, ping always succeeds (MockBackend / CI).
    pub simulate: bool,
}

impl WindowsGuestCommunication {
    pub fn new(vm_id: impl Into<String>, vsock_port: u32) -> Self {
        let simulate = !cognyx_virtualization::hyperv_backend_available()
            || matches!(
                std::env::var("COGNYX_VM_SIMULATE_READY")
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "1" | "true" | "yes"
            );
        Self {
            vm_id: vm_id.into(),
            vsock_port,
            simulate,
        }
    }

    pub fn with_simulate(mut self, simulate: bool) -> Self {
        self.simulate = simulate;
        self
    }

    pub async fn ping_guest(&self) -> Result<bool, String> {
        info!(
            operation = "vm_health_check",
            vm_id = %self.vm_id,
            vsock_port = self.vsock_port,
            simulate = self.simulate,
            "Ping guest agent"
        );
        if self.simulate {
            return Ok(true);
        }
        // Real guest agent is not shipped yet — fail closed rather than fake success.
        warn!(
            vm_id = %self.vm_id,
            "Guest agent not installed in VM — readiness requires COGNYX_VM_SIMULATE_READY or agent"
        );
        Err(
            "guest agent unavailable: install Cognyx guest agent or set COGNYX_VM_SIMULATE_READY=1 for lab use"
                .into(),
        )
    }

    pub async fn send_rpc_command(&self, method: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
        info!(
            operation = "vm_control",
            method = method,
            bytes = payload.len(),
            vm_id = %self.vm_id,
            "RPC to Windows guest agent"
        );
        if self.simulate {
            return Ok(format!("RPC Response for {method}").into_bytes());
        }
        Err(format!(
            "guest RPC unavailable for method '{method}' — guest agent not connected"
        ))
    }
}
