# Rust Port of PR #3 — Agent Foundation

## Decision

- **GitHub `master`**: hosts PR #2 (cognyx-host daemon, docs, CI). Python PR #3 agents were reverted and are **not** on master.
- **GitHub / local `main` (Rust OS)**: hosts the **Rust port** of PR #3 as `cognyx-agent-foundation`, wired through `cognyx-agent-kernel::foundation_bridge`.

## Crate

`runtime/agent/foundation` (`cognyx-agent-foundation`)

| Module | Role |
|---|---|
| `lifecycle` | Agent state machine |
| `base_agent` | Identity + `run_task_graph` + memory recall |
| `task_graph` / `planner` | Structured steps → DAG |
| `task_executor` | Sequential ready→running→completed/failed |
| `capability_adapter` | model.inference / filesystem.read / filesystem.write |
| `orchestrator` | Per-capability adapter dispatch |
| `memory_store` | In-memory run summaries |
| `filesystem_read` / `filesystem_write` | Sandboxed allowed-root tools |
| `ollama_provider` | Local model provider (injectable JSON client) |

## OS integration

```text
AgentKernel
  └── foundation_bridge::run_structured_steps / foundation_write_verify
        └── Planner → TaskExecutor → ToolRuntime (cognyx-harness)
              → CapabilityGateway → LocalFilesystemProvider
```

Filesystem tools no longer execute directly. All foundation FS ops pass through
the Capability Gateway and PermissionEngine. Allowed-root sandboxing is preserved
via `CapabilityGateway::with_filesystem_root`.

The Phase 13 / 13.5 NL Golden path (`IntentEngine` → `AgentPlanner` → Harness →
Gateway → Windows GUI) is **unchanged** in provider behavior.

## Tests

```bash
cargo test -p cognyx-agent-foundation
cargo test -p cognyx-agent-kernel foundation
```

## Explicit gaps (same as PR #3)

- No natural-language intent parsing in this crate
- Permissions declared on descriptors; gateway enforcement remains on the existing CapabilityGateway path
- Verification/recovery beyond task failed/completed not implemented here
