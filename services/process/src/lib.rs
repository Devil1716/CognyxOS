use cognyx_capability::system_info::{collect_cpu, collect_memory, collect_top_processes, CpuSnapshot, MemorySnapshot, ProcessSummary};

pub struct ProcessManagerService;

impl ProcessManagerService {
    pub fn new() -> Self {
        Self
    }

    pub fn top_processes(&self, limit: usize) -> Vec<ProcessSummary> {
        collect_top_processes(limit)
    }

    pub fn memory_snapshot(&self) -> MemorySnapshot {
        collect_memory()
    }

    pub fn cpu_snapshot(&self) -> CpuSnapshot {
        collect_cpu()
    }
}

impl Default for ProcessManagerService {
    fn default() -> Self {
        Self::new()
    }
}
