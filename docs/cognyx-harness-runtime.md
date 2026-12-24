# Cognyx Harness Runtime (CHR)

## Overview

The **Cognyx Harness Runtime** is the agent execution orchestration layer inside CognyxOS.
It does **not** replace Intent, Planner, Capability Gateway, or Providers.

```text
Experience (Shell)
    ↓
Intent Engine
    ↓
Planner
    ↓
Cognyx Harness Runtime   ← Agent / Session / Turn / Step / Trajectory
    ↓
ToolRuntime
    ↓
Capability Gateway       ← security boundary (PermissionEngine)
    ↓
Providers (Windows / Linux / …)
    ↓
Real OS
```

Crate: `cognyx-harness` at `runtime/agent/harness/`.

## Layer distinctions

| Layer | Responsibility |
|-------|----------------|
| **Intent** | WHAT the user means |
| **Planner** | WHAT needs to happen (plan / execution graph) |
| **Harness** | HOW the agent carries out the plan (lifecycle, loop, observability) |
| **Gateway** | WHETHER a capability may execute |
| **Provider** | HOW the OS performs the operation |

## Agent → Turn → Step

- **Agent** (`AgentDefinition`): persistent logical actor (e.g. `desktop-agent`). Never calls OS APIs directly.
- **Session**: durable container for turns + append-only trajectory.
- **Turn**: one user objective (maps to one kernel `submit_task`).
- **Step**: one capability / model / verification cycle within a turn.

## Sessions

`SessionManager` supports: create, resume, pause, terminate, inspect, fork.

Storage (default):

- Windows: `%LOCALAPPDATA%/CognyxOS/harness/sessions/`
- Linux: `/var/lib/cognyxos/harness/sessions/` (falls back to temp if unavailable)

## Trajectory (append-only)

`TrajectoryStore` writes JSONL: `{session_id}.trajectory.jsonl`.

Events include `session.*`, `turn.*`, `step.*`, `capability.*`, `execution.*`, `verification.*`, `agent.*`.

Sensitive keys (`password`, `token`, `secret`, `clipboard`, …) are redacted.

Historical lines are never mutated.

## Event bus

In-process `EventBus` with prefix subscribe. TrajectoryStore and future UI/audit consumers subscribe here.
Foundation keeps its own EventBus to avoid Cargo cycles; CHR does not depend on foundation.

## Execution profiles

1. **PlanExecution** (default / Phase 13.5): Intent → Planner → Harness wraps GraphScheduler → Gateway.
2. **AgentLoop** (incremental): Model → ToolRuntime → Gateway → verify → context update. v1 proven with `MockModelProvider`.

## ToolRuntime & CapabilityResolver

- Resolver: lookup only (exists / providers / permissions). Never executes.
- ToolRuntime: mode check → hooks → `CapabilityGateway::execute_capability`.

Hooks may allow/deny/modify/audit; they **cannot** skip PermissionEngine or Gateway.

## Execution modes

`STANDARD`, `MINIMAL`, `SAFE`, `AUTONOMOUS`, `CREATOR`.

`SAFE` denies write/keyboard/network/process launch.
`STANDARD` allows Phase 13.5 capabilities.
Enforced before Gateway; Gateway remains second gate.

## Subagents

`SubagentManager` wraps `cognyx-agent-runtime::AgentManager` (max 8 children).
Spawn / delegate / await / cancel / inspect / terminate.
All capability calls still go through ToolRuntime → Gateway.

## Verification

`VerificationEngine` promotes Phase 13.5 primitives:

- window title ownership (fail-closed)
- focus verification
- text content verification

`GuiHarness` delegates focus verification to this engine.

## Replay & fork

- `ReplayEngine` (`DryRun` / `InspectOnly`): **zero** Gateway execution calls.
- `SessionManager::fork`: new session id; original immutable; trajectory snapshotted.

## Security rules

Never:

```text
LLM → OS / subprocess / filesystem / keyboard / network
```

Always:

```text
Agent → Harness → ToolRuntime → Capability → Policy → Gateway → Provider → OS
```

Foundation filesystem demos now route through Gateway (`foundation_bridge`).

## Adding a capability

1. Implement `CapabilityProvider` and register it with the Gateway / UniversalCapabilityLayer.
2. Do **not** modify Planner, Agent Loop, Shell, or Harness for a normal capability.

## Execution strategies (Phase 14.5)

| Strategy | Default | Path |
|----------|---------|------|
| `Plan` | yes | `execute_plan_turn` → GraphScheduler → Gateway (Phase 13.5 semantics) |
| `Agent` | no | `execute_model_turn` → ModelProvider → DecisionParser → ToolRuntime → Gateway |
| `Hybrid` | — | reserved stub |

Select Agent strategy via `COGNYX_EXECUTION_STRATEGY=agent` (golden tests only).
Production NL GUI path remains Plan.

## ModelProvider & decisions

- Single trait: `cognyx_agent_core::ModelProvider`
- Adapters: `HttpOpenAiCompatibleProvider`, `OllamaModelAdapter` (injectable HTTP, no network in CI)
- `DecisionParser` maps model JSON → `AgentAction::{ToolCall, Final, Replan}`
- Legacy `DONE` / `TOOL:` mock protocol remains for existing tests

## Context budgeting

`ContextBudget` prioritizes: system/policy → objective → tools → verification → recent results → trajectory → history.
Deterministic `summarize_trajectory` / `summarize_history` — no second LLM required.

## Event contracts

Typed `AgentEventKind` lives in `cognyx-agent-core`. Harness `HarnessEvent` converts via `from_wire`.
No Cargo cycle between harness and foundation.

## Shell migration (Phase 14.5)

File-create prompts route through Kernel → Intent → Planner → PlanExecution.
Shell no longer calls `foundation_write_verify` directly.
`foundation_write_verify` remains on kernel for foundation crate compat tests.

## Kernel integration

`AgentKernelServer::submit_task` creates a harness session and calls `CognyxHarness::execute_turn` (Plan default).
Shell uses `AgentKernelAdapter` → kernel only.

## Tests

```bash
cargo test -p cognyx-harness
cargo test -p cognyx-harness --test security
cargo test -p cognyx-agent-kernel foundation
cargo test -p cognyx-e2e --test phase13
# GUI golden (Windows desktop):
cargo test -p cognyx-e2e --test phase13 -- --include-ignored --nocapture --test-threads=1
# Native agent golden (scripted model):
cargo test -p cognyx-e2e --test phase13 agent_loop_create_hello_cognyx_txt -- --nocapture
```
