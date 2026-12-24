# Phase 17: Real Windows VM Environment

Phase 17 extends Phase 16 so `WindowsEnvironment` can run on a **Windows VM isolation backend**
while keeping `HostControlledTestHarness` for CI and fast regression.

## Architecture

```text
Gateway
  ↓
Environment Manager
  ↓
WindowsEnvironment
  ↓
IsolationDriver
  ├── HostControlledDriver   (Phase 16 — scoped host workspace)
  └── WindowsVmDriver        (Phase 17 — Hyper-V or Mock)
        ↓
   VirtualizationBackend
  ├── HyperVBackend
  └── MockBackend (tests / Hyper-V unavailable)
```

Production execution path is unchanged at the top:

```text
Shell → Kernel → Intent → Planner → Gateway → Environment Manager
  → WindowsEnvironment → IsolationDriver → Windows VM / Host
```

The planner never calls Hyper-V, PowerShell, or Win32 APIs directly.

## Backends

| Backend | Isolation | When |
|---------|-----------|------|
| `HostControlledTestHarness` | Scoped host workspace only | Default Phase 16; CI; GUI golden |
| `WindowsVm` + Hyper-V | Real Hyper-V VM when `Get-VM` exists | Lab / production VM hosts |
| `WindowsVm` + Mock | In-memory VM lifecycle | Unit/integration without Hyper-V |

Probe:

```rust
AvailableBackends::probe()
// host_controlled=true, windows_vm_hyperv=?, windows_vm_mock=true
```

## VM configuration

`WindowsVmConfig` (explicit, not machine-hardcoded):

- `vm_name`, `cpu_count`, `memory_mb`, `disk`
- `network_mode`: `Isolated` (default) | `Restricted` | `Full`
- `workspace`, `snapshot_on_ready`, `readiness_timeout_secs`
- `force_mock`, `ephemeral`

## Lifecycle & readiness

```text
CREATED → STARTING → (vm_create, vm_start, wait_ready) → RUNNING
RUNNING → STOPPING → STOPPED
reset → baseline snapshot restore when available
destroy → stop + delete ephemeral VM
```

Readiness is **not** “process started”. `WindowsVmDriver::wait_ready` requires:

1. Virtualization backend reports `Running`
2. Guest ping succeeds (`WindowsGuestCommunication`)

When Hyper-V is missing, tests use Mock + simulated guest ready.
Set `COGNYX_VM_SIMULATE_READY=1` for lab Hyper-V without a guest agent.
Set `COGNYX_REQUIRE_HYPERV=1` to refuse mock fallback.

## Session → environment binding

```text
Session.metadata["environment_id"]
  ↓
AgentLoop ToolCall.environment_id (inherited)
  ↓
ToolRuntime ensure_running + authorize_session
```

Cross-session access is denied when another session owns the environment.

## Network modes

| Mode | Meaning |
|------|---------|
| Isolated | Safest default — no guest↔host LAN; control channel only |
| Restricted | NAT outbound only |
| Full | Explicit opt-in full networking |

## Security boundary

```text
Cognyx host
     │ controlled channel (Gateway → Environment → Driver)
     ▼
Windows VM workspace
```

- No NL → raw `virsh` / `Start-VM` / PowerShell hypervisor commands
- No Environment A → Environment B
- File transfer path-validated against environment workspace
- Guest agent RPC fail-closed when agent is absent (except simulate mode)

## Prerequisites (real Hyper-V golden)

1. Windows Pro/Enterprise/Education with Hyper-V **already enabled** (Cognyx never enables it)
2. Hyper-V PowerShell module (`Get-VM` available)
3. Appropriate privileges to create/start VMs
4. Windows guest image / disk prepared for the VM name
5. Optional: Cognyx guest agent inside the VM for real readiness
6. Or: `COGNYX_VM_SIMULATE_READY=1` for lifecycle-only lab runs

## Tests

```bash
cargo test -p cognyx-environment
cargo test -p cognyx-virtualization
cargo test -p cognyx-e2e --test phase16
cargo test -p cognyx-e2e --test phase17
cargo test -p cognyx-e2e --test phase15
cargo test -p cognyx-e2e --test phase13

# Real Hyper-V golden (ignore-gated):
cargo test -p cognyx-e2e --test phase17 -- --include-ignored --nocapture --test-threads=1
```

## Known limitations

1. Hyper-V create assumes a VM switch exists; disk image provisioning is minimal.
2. True guest GUI (Notepad inside VM) requires guest agent + display channel — not fully shipped.
3. Shared-folder transfer uses host-side VM workspace binding, not virtio-fs yet.
4. Without Hyper-V, `WindowsVm` uses MockBackend — **not real isolation**; docs and `is_vm_isolated()` describe intent, observe message discloses backend.
5. Linux/Android environments remain placeholders.

## Honest isolation claim

- **HostControlledTestHarness**: not VM-isolated (Phase 16).
- **WindowsVm + Mock**: lifecycle tested; **not** hardware-isolated.
- **WindowsVm + Hyper-V**: VM process isolation when Hyper-V is available and VM starts successfully.
