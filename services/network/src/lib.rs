use cognyx_capability::system_info::{collect_network, NetworkInterfaceInfo};

pub struct NetworkService;

impl NetworkService {
    pub fn new() -> Self {
        Self
    }

    pub fn list_interfaces(&self) -> Vec<NetworkInterfaceInfo> {
        collect_network()
    }
}

impl Default for NetworkService {
    fn default() -> Self {
        Self::new()
    }
}
