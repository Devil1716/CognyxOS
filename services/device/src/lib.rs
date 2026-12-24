use cognyx_capability::system_info::{collect_devices, DeviceInfo};

pub struct DeviceService;

impl DeviceService {
    pub fn new() -> Self {
        Self
    }

    pub fn list_devices(&self) -> Vec<DeviceInfo> {
        collect_devices()
    }
}

impl Default for DeviceService {
    fn default() -> Self {
        Self::new()
    }
}
