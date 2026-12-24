//! Native host kernel-layer telemetry and capability provider.
//!
//! Exposes real host Process, Memory, CPU, Storage, Network, and Device information
//! through Cognyx OS's Capability Layer (and reusable by `services/*`).

use crate::model::*;
use crate::provider::*;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::env;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub usage_percent: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CpuSnapshot {
    pub name: String,
    pub cores: u32,
    pub logical_processors: u32,
    pub load_percent: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageDrive {
    pub name: String,
    pub total_gb: f64,
    pub free_gb: f64,
    pub used_gb: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkInterfaceInfo {
    pub name: String,
    pub status: String,
    pub ipv4: Vec<String>,
    pub mac: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub kind: String,
    pub name: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessSummary {
    pub pid: u32,
    pub name: String,
    pub memory_mb: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemOverview {
    pub os: String,
    pub hostname: String,
    pub cpu: CpuSnapshot,
    pub memory: MemorySnapshot,
    pub storage: Vec<StorageDrive>,
    pub network: Vec<NetworkInterfaceInfo>,
    pub devices: Vec<DeviceInfo>,
    pub top_processes: Vec<ProcessSummary>,
}

#[cfg(target_os = "windows")]
fn run_powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("powershell failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn collect_memory() -> MemorySnapshot {
    #[cfg(target_os = "windows")]
    {
        let script = "$os = Get-CimInstance Win32_OperatingSystem; @{ total_kb = [uint64]$os.TotalVisibleMemorySize; free_kb = [uint64]$os.FreePhysicalMemory } | ConvertTo-Json -Compress";
        if let Ok(raw) = run_powershell(script) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let total_kb = v.get("total_kb").and_then(Value::as_u64).unwrap_or(0);
                let free_kb = v.get("free_kb").and_then(Value::as_u64).unwrap_or(0);
                let total_mb = total_kb / 1024;
                let free_mb = free_kb / 1024;
                let used_mb = total_mb.saturating_sub(free_mb);
                let usage_percent = if total_mb > 0 {
                    (used_mb as f32 / total_mb as f32) * 100.0
                } else {
                    0.0
                };
                return MemorySnapshot {
                    total_mb,
                    used_mb,
                    free_mb,
                    usage_percent: (usage_percent * 10.0).round() / 10.0,
                };
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
            let mut total_kb = 0u64;
            let mut avail_kb = 0u64;
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
                }
            }
            let total_mb = total_kb / 1024;
            let free_mb = avail_kb / 1024;
            let used_mb = total_mb.saturating_sub(free_mb);
            let usage_percent = if total_mb > 0 {
                (used_mb as f32 / total_mb as f32) * 100.0
            } else {
                0.0
            };
            return MemorySnapshot {
                total_mb,
                used_mb,
                free_mb,
                usage_percent: (usage_percent * 10.0).round() / 10.0,
            };
        }
    }
    MemorySnapshot {
        total_mb: 0,
        used_mb: 0,
        free_mb: 0,
        usage_percent: 0.0,
    }
}

pub fn collect_cpu() -> CpuSnapshot {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    #[cfg(target_os = "windows")]
    {
        let script = "$c = Get-CimInstance Win32_Processor | Select-Object -First 1; @{ name = $c.Name; cores = [uint32]$c.NumberOfCores; logical = [uint32]$c.NumberOfLogicalProcessors; load = [double]($c.LoadPercentage) } | ConvertTo-Json -Compress";
        if let Ok(raw) = run_powershell(script) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                return CpuSnapshot {
                    name: v.get("name").and_then(Value::as_str).unwrap_or("Unknown CPU").trim().to_string(),
                    cores: v.get("cores").and_then(Value::as_u64).unwrap_or(logical as u64) as u32,
                    logical_processors: v.get("logical").and_then(Value::as_u64).unwrap_or(logical as u64) as u32,
                    load_percent: v.get("load").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                };
            }
        }
    }
    CpuSnapshot {
        name: env::consts::ARCH.to_string(),
        cores: logical,
        logical_processors: logical,
        load_percent: 0.0,
    }
}

pub fn collect_storage() -> Vec<StorageDrive> {
    #[cfg(target_os = "windows")]
    {
        let script = "@(Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3' | ForEach-Object { @{ name = $_.DeviceID; total_gb = [math]::Round($_.Size / 1GB, 1); free_gb = [math]::Round($_.FreeSpace / 1GB, 1) } }) | ConvertTo-Json -Compress";
        if let Ok(raw) = run_powershell(script) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let arr = match v {
                    Value::Array(a) => a,
                    obj @ Value::Object(_) => vec![obj],
                    _ => vec![],
                };
                return arr
                    .into_iter()
                    .filter_map(|item| {
                        let name = item.get("name")?.as_str()?.to_string();
                        let total_gb = item.get("total_gb").and_then(Value::as_f64).unwrap_or(0.0);
                        let free_gb = item.get("free_gb").and_then(Value::as_f64).unwrap_or(0.0);
                        Some(StorageDrive {
                            name,
                            total_gb,
                            free_gb,
                            used_gb: ((total_gb - free_gb).max(0.0) * 10.0).round() / 10.0,
                        })
                    })
                    .collect();
            }
        }
    }
    vec![]
}

pub fn collect_network() -> Vec<NetworkInterfaceInfo> {
    #[cfg(target_os = "windows")]
    {
        let script = "@(Get-NetAdapter | Where-Object { $_.Status -eq 'Up' } | ForEach-Object { $ips = @(Get-NetIPAddress -InterfaceIndex $_.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue | Select-Object -ExpandProperty IPAddress); @{ name = $_.Name; status = $_.Status; mac = $_.MacAddress; ipv4 = $ips } }) | ConvertTo-Json -Compress";
        if let Ok(raw) = run_powershell(script) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let arr = match v {
                    Value::Array(a) => a,
                    obj @ Value::Object(_) => vec![obj],
                    _ => vec![],
                };
                return arr
                    .into_iter()
                    .filter_map(|item| {
                        let name = item.get("name")?.as_str()?.to_string();
                        let status = item.get("status").and_then(Value::as_str).unwrap_or("Up").to_string();
                        let mac = item.get("mac").and_then(Value::as_str).map(str::to_string);
                        let ipv4 = item
                            .get("ipv4")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .or_else(|| item.get("ipv4").and_then(Value::as_str).map(|s| vec![s.to_string()]))
                            .unwrap_or_default();
                        Some(NetworkInterfaceInfo { name, status, ipv4, mac })
                    })
                    .collect();
            }
        }
    }
    vec![]
}

pub fn collect_devices() -> Vec<DeviceInfo> {
    #[cfg(target_os = "windows")]
    {
        let script = "@(Get-CimInstance Win32_VideoController | ForEach-Object { @{ kind = 'GPU'; name = $_.Name; status = $_.Status } }) + @(Get-CimInstance Win32_DiskDrive | Select-Object -First 4 | ForEach-Object { @{ kind = 'Disk'; name = $_.Model; status = $_.Status } }) + @(Get-CimInstance Win32_SoundDevice | Select-Object -First 2 | ForEach-Object { @{ kind = 'Audio'; name = $_.Name; status = $_.Status } }) | ConvertTo-Json -Compress";
        if let Ok(raw) = run_powershell(script) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let arr = match v {
                    Value::Array(a) => a,
                    obj @ Value::Object(_) => vec![obj],
                    _ => vec![],
                };
                return arr
                    .into_iter()
                    .filter_map(|item| {
                        let name = item.get("name")?.as_str()?.trim().to_string();
                        if name.is_empty() {
                            return None;
                        }
                        Some(DeviceInfo {
                            kind: item.get("kind").and_then(Value::as_str).unwrap_or("Device").to_string(),
                            name,
                            status: item.get("status").and_then(Value::as_str).unwrap_or("OK").to_string(),
                        })
                    })
                    .collect();
            }
        }
    }
    vec![]
}

pub fn collect_top_processes(limit: usize) -> Vec<ProcessSummary> {
    let limit = limit.clamp(1, 50);
    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "@(Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First {limit} | ForEach-Object {{ @{{ pid = [uint32]$_.Id; name = $_.ProcessName; memory_mb = [math]::Round($_.WorkingSet64 / 1MB, 1) }} }}) | ConvertTo-Json -Compress"
        );
        if let Ok(raw) = run_powershell(&script) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let arr = match v {
                    Value::Array(a) => a,
                    obj @ Value::Object(_) => vec![obj],
                    _ => vec![],
                };
                return arr
                    .into_iter()
                    .filter_map(|item| {
                        let pid = item.get("pid")?.as_u64()? as u32;
                        let name = item.get("name")?.as_str()?.to_string();
                        let memory_mb = item.get("memory_mb").and_then(Value::as_f64).unwrap_or(0.0);
                        Some(ProcessSummary { pid, name, memory_mb })
                    })
                    .collect();
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(out) = Command::new("ps").args(["-eo", "pid=,comm=,rss=", "--sort=-rss"]).output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                return text
                    .lines()
                    .take(limit)
                    .filter_map(|line| {
                        let mut parts = line.split_whitespace();
                        let pid = parts.next()?.parse::<u32>().ok()?;
                        let name = parts.next()?.to_string();
                        let rss_kb = parts.next()?.parse::<f64>().unwrap_or(0.0);
                        Some(ProcessSummary {
                            pid,
                            name,
                            memory_mb: ((rss_kb / 1024.0) * 10.0).round() / 10.0,
                        })
                    })
                    .collect();
            }
        }
    }
    vec![]
}

pub fn collect_overview(process_limit: usize) -> SystemOverview {
    let hostname = env::var("COMPUTERNAME")
        .or_else(|_| env::var("HOSTNAME"))
        .unwrap_or_else(|_| "cognyx-host".into());
    SystemOverview {
        os: format!("{} ({})", env::consts::OS, env::consts::ARCH),
        hostname,
        cpu: collect_cpu(),
        memory: collect_memory(),
        storage: collect_storage(),
        network: collect_network(),
        devices: collect_devices(),
        top_processes: collect_top_processes(process_limit),
    }
}

pub fn list_directory_entries(dir: &Path, limit: usize) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut items: Vec<Value> = entries
        .flatten()
        .take(limit)
        .map(|e| {
            let meta = e.metadata().ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            json!({
                "name": e.file_name().to_string_lossy().to_string(),
                "is_dir": is_dir,
                "bytes": bytes,
            })
        })
        .collect();
    items.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .cmp(&b.get("name").and_then(Value::as_str))
    });
    items
}

fn def(id: &str, description: &str) -> CapabilityDefinition {
    let runtime = match env::consts::OS {
        "windows" => CapabilityRuntime::Windows,
        "macos" => CapabilityRuntime::MacOS,
        _ => CapabilityRuntime::Linux,
    };
    let mut d = CapabilityDefinition::basic(id, description, vec![runtime], Idempotency::ReadOnly);
    d.metadata.required_permissions.push(id.into());
    d.metadata.audit_policy = AuditPolicy::Full;
    d
}

/// Real host kernel-layer telemetry capability provider.
pub struct NativeSystemProvider {
    provider_id: String,
    runtime_id: String,
}

impl NativeSystemProvider {
    pub fn new(provider_id: impl Into<String>, runtime_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            runtime_id: runtime_id.into(),
        }
    }
}

#[async_trait]
impl CapabilityProvider for NativeSystemProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    fn priority(&self) -> u8 {
        5
    }

    fn definitions(&self) -> Vec<CapabilityDefinition> {
        vec![
            def("system.memory", "Inspect real host RAM usage (total, used, free MB and %)"),
            def("system.cpu", "Inspect real host CPU model, core counts, and load %"),
            def("system.storage", "Inspect real host disk drives and free/total GB"),
            def("system.network", "Inspect real active host network adapters and IP addresses"),
            def("system.devices", "Inspect real host GPUs, disks, and audio hardware devices"),
            def("system.overview", "Inspect combined host CPU, memory, storage, network, devices, and top processes"),
        ]
    }

    async fn execute(
        &self,
        context: CapabilityProviderContext,
    ) -> Result<CapabilityProviderResult, CapabilityError> {
        let op = context.request.capability_id.clone();
        let limit = context
            .request
            .input
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(15) as usize;
        let output = tokio::task::spawn_blocking(move || match op.as_str() {
            "system.memory" => json!({ "memory": collect_memory() }),
            "system.cpu" => json!({ "cpu": collect_cpu() }),
            "system.storage" => json!({ "drives": collect_storage() }),
            "system.network" => json!({ "interfaces": collect_network() }),
            "system.devices" => json!({ "devices": collect_devices() }),
            "system.overview" => json!({ "overview": collect_overview(limit) }),
            other => json!({ "error": format!("unsupported system capability: {other}") }),
        })
        .await
        .map_err(|e| CapabilityError {
            code: CapabilityErrorCode::Internal,
            message: format!("system telemetry task failed: {e}"),
            retryable: true,
        })?;

        Ok(CapabilityProviderResult {
            output,
            artifacts: vec![],
            side_effects: vec![],
            metadata: Default::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_and_cpu_collectors_return_valid_values() {
        let mem = collect_memory();
        let cpu = collect_cpu();
        assert!(cpu.logical_processors >= 1);
        assert!(mem.usage_percent >= 0.0 && mem.usage_percent <= 100.0);
    }

    #[test]
    fn top_processes_respects_limit() {
        let procs = collect_top_processes(5);
        assert!(procs.len() <= 5);
    }
}
