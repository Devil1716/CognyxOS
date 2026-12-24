pub mod backend;
pub mod hyperv;
pub mod kvm;
pub mod mock;
pub mod types;

pub use backend::{VirtualizationBackend, VirtualizationError};
pub use hyperv::{hyperv_backend_available, HyperVBackend};
pub use kvm::KvmBackend;
pub use mock::MockBackend;
pub use types::*;

/// Which virtualization backends are usable on this host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendAvailability {
    pub mock: bool,
    pub hyperv: bool,
    pub kvm: bool,
}

impl BackendAvailability {
    pub fn probe() -> Self {
        Self {
            mock: true,
            hyperv: hyperv_backend_available(),
            kvm: cfg!(target_os = "linux"),
        }
    }

    pub fn preferred_windows_vm(&self) -> Option<&'static str> {
        if self.hyperv {
            Some("hyperv")
        } else if self.kvm {
            Some("kvm")
        } else if self.mock {
            // Mock is always available for tests — not real isolation.
            Some("mock")
        } else {
            None
        }
    }
}
