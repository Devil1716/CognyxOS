//! Grounding for host resource answers.
//!
//! The model writes the final answer text itself. When it finishes a host
//! diagnostics goal after calling only part of what the goal asked for (for
//! example it calls system.memory for "memory usage and top 3 processes"),
//! it can fill the rest with invented data such as "Process 1".
//!
//! For read only host diagnostics goals this module makes sure every host
//! resource the goal asks about was actually collected through the Tool
//! Runtime (and so the Capability Gateway), then builds the host facts in the
//! answer only from those collected results.

use crate::modes::{ExecutionMode, ExecutionModeManager};
use crate::tool_catalog::ToolCatalog;
use crate::tool_runtime::{ToolCall, ToolRuntime};
use cognyx_agent_core::PermissionContext;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostFacets {
    pub memory: bool,
    pub cpu: bool,
    pub storage: bool,
    pub network: bool,
    pub devices: bool,
    pub processes: bool,
}

impl HostFacets {
    pub fn any(&self) -> bool {
        self.memory || self.cpu || self.storage || self.network || self.devices || self.processes
    }

    fn union(&mut self, other: &HostFacets) {
        self.memory |= other.memory;
        self.cpu |= other.cpu;
        self.storage |= other.storage;
        self.network |= other.network;
        self.devices |= other.devices;
        self.processes |= other.processes;
    }

    fn missing_from(&self, have: &HostFacets) -> HostFacets {
        HostFacets {
            memory: self.memory && !have.memory,
            cpu: self.cpu && !have.cpu,
            storage: self.storage && !have.storage,
            network: self.network && !have.network,
            devices: self.devices && !have.devices,
            processes: self.processes && !have.processes,
        }
    }
}

fn has_word(lower: &str, words: &[&str]) -> bool {
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    words.iter().any(|w| tokens.contains(w))
}

/// Host resources a goal asks to see.
pub fn requested_facets(objective: &str) -> HostFacets {
    let l = objective.to_ascii_lowercase();
    let mut f = HostFacets {
        memory: has_word(&l, &["memory", "ram"]),
        cpu: has_word(&l, &["cpu", "processor", "processors"]),
        storage: has_word(&l, &["disk", "disks", "storage", "drive", "drives"]),
        network: has_word(&l, &["network", "networks", "adapter", "adapters", "wifi", "ethernet"])
            || l.contains("ip address"),
        devices: has_word(&l, &["device", "devices", "gpu", "hardware"]),
        processes: has_word(&l, &["process", "processes", "tasklist"]),
    };
    if !f.any()
        && (has_word(&l, &["overview", "diagnostics", "telemetry", "specs"])
            || l.contains("system info")
            || l.contains("system status")
            || l.contains("system information"))
    {
        f = HostFacets {
            memory: true,
            cpu: true,
            storage: true,
            network: true,
            devices: true,
            processes: true,
        };
    }
    f
}

/// True when the goal changes something, so the model's own answer (which
/// describes that change) must be kept.
fn is_mutating_goal(objective: &str) -> bool {
    let l = objective.to_ascii_lowercase();
    has_word(
        &l,
        &[
            "create", "write", "save", "delete", "remove", "open", "launch", "start", "stop",
            "kill", "close", "type", "rename", "move", "copy", "install", "append", "edit",
            "modify", "make", "generate",
        ],
    )
}

/// Number of processes the goal asks for ("top 3"), if given.
pub fn requested_process_limit(objective: &str) -> Option<usize> {
    let l = objective.to_ascii_lowercase();
    let tokens: Vec<&str> = l
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let words = [
        ("one", 1),
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("six", 6),
        ("seven", 7),
        ("eight", 8),
        ("nine", 9),
        ("ten", 10),
    ];
    for (i, t) in tokens.iter().enumerate() {
        if *t == "top" || *t == "first" {
            if let Some(n) = tokens.get(i + 1) {
                if let Ok(v) = n.parse::<usize>() {
                    return Some(v.clamp(1, 50));
                }
                if let Some((_, v)) = words.iter().find(|(w, _)| w == n) {
                    return Some(*v);
                }
            }
        }
    }
    None
}

fn facets_from_tool(tool: &str, output: &Value) -> HostFacets {
    let mut f = HostFacets::default();
    match tool {
        "system.memory" => f.memory = output.get("memory").is_some(),
        "system.cpu" => f.cpu = output.get("cpu").is_some(),
        "system.storage" => f.storage = output.get("drives").is_some(),
        "system.network" => f.network = output.get("interfaces").is_some(),
        "system.devices" => f.devices = output.get("devices").is_some(),
        "process.list" => f.processes = output.get("processes").is_some(),
        "system.overview" => {
            if output.get("overview").is_some() {
                f = HostFacets {
                    memory: true,
                    cpu: true,
                    storage: true,
                    network: true,
                    devices: true,
                    processes: true,
                };
            }
        }
        _ => {}
    }
    f
}

fn collected_facets(tool_results: &[Value]) -> HostFacets {
    let mut have = HostFacets::default();
    for r in tool_results {
        if r.get("success").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let tool = r.get("tool").and_then(Value::as_str).unwrap_or("");
        let out = r.get("output").cloned().unwrap_or(Value::Null);
        have.union(&facets_from_tool(tool, &out));
    }
    have
}

/// Latest successful output of a tool.
fn latest_output<'a>(tool_results: &'a [Value], tool: &str) -> Option<&'a Value> {
    tool_results.iter().rev().find_map(|r| {
        if r.get("success").and_then(Value::as_bool) == Some(true)
            && r.get("tool").and_then(Value::as_str) == Some(tool)
        {
            r.get("output")
        } else {
            None
        }
    })
}

fn overview(tool_results: &[Value]) -> Option<Value> {
    latest_output(tool_results, "system.overview").and_then(|o| o.get("overview").cloned())
}

fn facet_value(tool_results: &[Value], specific: &str, key: &str, ov_key: &str) -> Option<Value> {
    if let Some(v) = latest_output(tool_results, specific).and_then(|o| o.get(key).cloned()) {
        return Some(v);
    }
    overview(tool_results).and_then(|o| o.get(ov_key).cloned())
}

fn num(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::Number(n)) => {
            if let Some(f) = n.as_f64() {
                if n.is_f64() && f.fract() != 0.0 {
                    return format!("{f:.1}");
                }
            }
            n.to_string()
        }
        Some(Value::String(s)) => s.clone(),
        _ => "?".into(),
    }
}

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string()
}

/// Render the requested host facts using only collected tool results.
pub fn render_host_facts(objective: &str, want: &HostFacets, tool_results: &[Value]) -> String {
    let mut out: Vec<String> = Vec::new();
    let not_collected = "not collected, so no data is reported";

    if want.memory {
        out.push("Memory:".into());
        match facet_value(tool_results, "system.memory", "memory", "memory") {
            Some(m) => {
                out.push(format!("- Total RAM: {} MB", num(&m, "total_mb")));
                out.push(format!("- Used RAM: {} MB", num(&m, "used_mb")));
                out.push(format!("- Free RAM: {} MB", num(&m, "free_mb")));
                out.push(format!("- RAM usage: {}%", num(&m, "usage_percent")));
            }
            None => out.push(format!("- Memory {not_collected}.")),
        }
        out.push(String::new());
    }
    if want.cpu {
        out.push("CPU:".into());
        match facet_value(tool_results, "system.cpu", "cpu", "cpu") {
            Some(c) => {
                out.push(format!("- Model: {}", s(&c, "name")));
                out.push(format!(
                    "- Cores: {}, logical processors: {}",
                    num(&c, "cores"),
                    num(&c, "logical_processors")
                ));
                out.push(format!("- Load: {}%", num(&c, "load_percent")));
            }
            None => out.push(format!("- CPU {not_collected}.")),
        }
        out.push(String::new());
    }
    if want.storage {
        out.push("Storage:".into());
        match facet_value(tool_results, "system.storage", "drives", "storage")
            .and_then(|v| v.as_array().cloned())
        {
            Some(drives) if !drives.is_empty() => {
                for d in drives {
                    out.push(format!(
                        "- {}: {} GB total, {} GB used, {} GB free",
                        s(&d, "name").trim_end_matches(':'),
                        num(&d, "total_gb"),
                        num(&d, "used_gb"),
                        num(&d, "free_gb")
                    ));
                }
            }
            Some(_) => out.push("- No drives reported.".into()),
            None => out.push(format!("- Storage {not_collected}.")),
        }
        out.push(String::new());
    }
    if want.network {
        out.push("Network:".into());
        match facet_value(tool_results, "system.network", "interfaces", "network")
            .and_then(|v| v.as_array().cloned())
        {
            Some(ifs) if !ifs.is_empty() => {
                for i in ifs {
                    let ips = i
                        .get("ipv4")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    out.push(format!(
                        "- {} ({}){}",
                        s(&i, "name"),
                        s(&i, "status"),
                        if ips.is_empty() { String::new() } else { format!(": {ips}") }
                    ));
                }
            }
            Some(_) => out.push("- No network adapters reported.".into()),
            None => out.push(format!("- Network {not_collected}.")),
        }
        out.push(String::new());
    }
    if want.devices {
        out.push("Devices:".into());
        match facet_value(tool_results, "system.devices", "devices", "devices")
            .and_then(|v| v.as_array().cloned())
        {
            Some(devs) if !devs.is_empty() => {
                for d in devs {
                    out.push(format!("- {}: {} ({})", s(&d, "kind"), s(&d, "name").trim_end_matches(':'), s(&d, "status")));
                }
            }
            Some(_) => out.push("- No devices reported.".into()),
            None => out.push(format!("- Devices {not_collected}.")),
        }
        out.push(String::new());
    }
    if want.processes {
        let limit = requested_process_limit(objective);
        // Prefer the overview list, which is sorted by RAM (top processes).
        let from_overview = overview(tool_results)
            .and_then(|o| o.get("top_processes").cloned())
            .and_then(|v| v.as_array().cloned());
        let from_list = latest_output(tool_results, "process.list")
            .and_then(|o| o.get("processes").cloned())
            .and_then(|v| v.as_array().cloned());
        let (list, by_ram) = match (from_overview, from_list) {
            (Some(l), _) => (Some(l), true),
            (None, Some(l)) => (Some(l), false),
            (None, None) => (None, false),
        };
        match list {
            Some(procs) => {
                let n = limit.unwrap_or(10).min(procs.len());
                out.push(if by_ram {
                    format!("Top {n} running processes (by RAM):")
                } else {
                    format!("Running processes (first {n} from process.list):")
                });
                for (i, p) in procs.iter().take(n).enumerate() {
                    let name = s(p, "name");
                    let pid = p
                        .get("pid")
                        .or_else(|| p.get("process_id"))
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "?".into());
                    if p.get("memory_mb").is_some() {
                        out.push(format!(
                            "{}. {} (PID {}, {} MB)",
                            i + 1,
                            name,
                            pid,
                            num(p, "memory_mb")
                        ));
                    } else {
                        out.push(format!("{}. {} (PID {})", i + 1, name, pid));
                    }
                }
            }
            None => {
                out.push("Running processes:".into());
                out.push(format!("- Process list {not_collected}."));
            }
        }
        out.push(String::new());
    }
    while out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out.join("\n")
}

pub struct GroundingIds<'a> {
    pub session_id: &'a str,
    pub agent_id: &'a str,
    pub turn_id: &'a str,
    pub environment_id: Option<String>,
}

/// If the objective is a read only host diagnostics goal, collect any
/// requested host resource that the model skipped (through the Tool Runtime
/// and Capability Gateway), and return an answer built only from collected
/// data. Returns None when the goal is not a host diagnostics goal.
pub async fn ground_host_answer(
    objective: &str,
    tool_results: &mut Vec<Value>,
    tools: &ToolRuntime,
    catalog: &ToolCatalog,
    mode: ExecutionMode,
    modes: &ExecutionModeManager,
    permission_context: &PermissionContext,
    ids: GroundingIds<'_>,
) -> Option<(String, Vec<String>)> {
    let want = requested_facets(objective);
    if !want.any() || is_mutating_goal(objective) {
        return None;
    }

    let allowed = |cap: &str| {
        catalog.contains(cap)
            && modes.allows(mode, cap)
            && (permission_context.is_administrator
                || permission_context.granted_capabilities.contains(cap))
    };

    let mut extra_calls = Vec::new();
    let missing = want.missing_from(&collected_facets(tool_results));
    if missing.any() {
        let missing_count = [
            missing.memory,
            missing.cpu,
            missing.storage,
            missing.network,
            missing.devices,
            missing.processes,
        ]
        .iter()
        .filter(|b| **b)
        .count();
        let mut plan: Vec<&str> = Vec::new();
        if allowed("system.overview") && (missing.processes || missing_count >= 2) {
            plan.push("system.overview");
        } else {
            if missing.memory {
                plan.push("system.memory");
            }
            if missing.cpu {
                plan.push("system.cpu");
            }
            if missing.storage {
                plan.push("system.storage");
            }
            if missing.network {
                plan.push("system.network");
            }
            if missing.devices {
                plan.push("system.devices");
            }
            if missing.processes {
                plan.push(if allowed("system.overview") { "system.overview" } else { "process.list" });
            }
        }
        for cap in plan {
            if !allowed(cap) {
                continue;
            }
            let arguments = if cap == "system.overview" {
                json!({"limit": requested_process_limit(objective).unwrap_or(10).max(10)})
            } else {
                json!({})
            };
            let result = tools
                .invoke(ToolCall {
                    tool_name: cap.to_string(),
                    arguments,
                    task_id: ids.turn_id.to_string(),
                    agent_id: ids.agent_id.to_string(),
                    session_id: ids.session_id.to_string(),
                    turn_id: Some(ids.turn_id.to_string()),
                    step_id: None,
                    permission_context: permission_context.clone(),
                    timeout_seconds: 30,
                    execution_id: Some(ToolRuntime::new_execution_id()),
                    skip_if_executed: false,
                    environment_id: ids.environment_id.clone(),
                })
                .await;
            extra_calls.push(cap.to_string());
            tool_results.push(json!({
                "tool": cap,
                "success": result.success,
                "output": result.output,
                "grounding": true,
            }));
        }
    }

    Some((render_host_facts(objective, &want, tool_results), extra_calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_memory_and_processes_in_goal() {
        let f = requested_facets("Show my current host memory usage and top 3 running processes");
        assert!(f.memory && f.processes);
        assert!(!f.cpu && !f.storage);
        assert_eq!(
            requested_process_limit("Show my current host memory usage and top 3 running processes"),
            Some(3)
        );
    }

    #[test]
    fn mutating_goals_are_not_grounded() {
        assert!(is_mutating_goal("Create notes.txt about memory usage"));
        assert!(!is_mutating_goal("Show memory usage"));
    }

    #[test]
    fn memory_only_results_never_invent_processes() {
        let results = vec![json!({
            "tool": "system.memory",
            "success": true,
            "output": {"memory": {"total_mb": 15654, "used_mb": 14638, "free_mb": 1016, "usage_percent": 93.5}}
        })];
        let want = requested_facets("Show my current host memory usage and top 3 running processes");
        let have = collected_facets(&results);
        assert!(have.memory && !have.processes);
        assert!(want.missing_from(&have).processes);
        let text = render_host_facts(
            "Show my current host memory usage and top 3 running processes",
            &want,
            &results,
        );
        assert!(text.contains("Used RAM: 14638 MB"));
        assert!(text.contains("Process list not collected"));
        assert!(!text.contains("Process 1"));
    }

    #[test]
    fn overview_processes_are_real_and_limited() {
        let results = vec![json!({
            "tool": "system.overview",
            "success": true,
            "output": {"overview": {
                "memory": {"total_mb": 100, "used_mb": 50, "free_mb": 50, "usage_percent": 50.0},
                "top_processes": [
                    {"pid": 1, "name": "alpha.exe", "memory_mb": 900.0},
                    {"pid": 2, "name": "beta.exe", "memory_mb": 800.0},
                    {"pid": 3, "name": "gamma.exe", "memory_mb": 700.0},
                    {"pid": 4, "name": "delta.exe", "memory_mb": 600.0}
                ]
            }}
        })];
        let goal = "Show memory and top 3 processes";
        let text = render_host_facts(goal, &requested_facets(goal), &results);
        assert!(text.contains("alpha.exe"));
        assert!(text.contains("gamma.exe"));
        assert!(!text.contains("delta.exe"));
    }
}
