# Phase 16: Environment & Windows Sandbox

Phase 16 introduces an OS-independent **Environment** abstraction so CognyxOS can treat
operating systems as controllable execution targets through the existing Capability Gateway.

## What is an Environment?

An Environment is a lifecycle-managed execution context with:

- `id`, `type`, `operating_system`, `state`, `capabilities`
- `start()`, `stop()`, `reset()`, `execute()`, `observe()`, `transfer()`, `health()`

Implemented in crate `cognyx-environment` (`runtime/agent/environment/`).

## Why CognyxOS needs it

The planner emits steps with `TargetEnvironment` (e.g. `WindowsVm`) but previously had no
unified object representing a running Windows/Linux/Android target. Phase 16 adds that layer
so multiple environments can coexist and capabilities can be routed environment-aware.

## Gateway → Provider → Environment

Production path (unchanged at the top, extended at the bottom):

```text
Shell → Intent → Planner → Harness → ToolRuntime
  → PermissionEngine → Capability Gateway → Providers → OS
                              ↑
                    Environment Manager (scope + lifecycle)
                              ↑
                    WindowsEnvironment (Phase 16)
```

The planner never calls Win32 or subprocess APIs directly. Environments delegate through
`CapabilityGateway::execute_capability`.

## Windows representation

`WindowsEnvironment` reuses:

- Phase 13.5 `gui_test` workspace isolation (`C:\CognyxOSTestWorkspace`)
- Existing Windows providers (`WindowsKeyboardProvider`, `WindowsWindowProvider`, …)
- `GuiHarness` ownership model for golden tests

**Isolation today:** `HostControlledTestHarness` — scoped test workspace on the native host.
This is **not** a Hyper-V/KVM VM. The `IsolationBackend` enum allows a real VM backend later
without API changes.

## Linux / Android (future)

- `LinuxEnvironment` — placeholder, returns `environment_start_failed`
- `AndroidEnvironment` — placeholder, not in Phase 16 scope

## Security

- Invalid lifecycle transitions rejected (`STOPPED → execute()` fails)
- Path traversal blocked on file transfer
- Cross-environment access denied when `environment_id` mismatches
- Existing PermissionEngine and GUI ownership protections preserved

## Tests

```bash
cargo test -p cognyx-environment
cargo test -p cognyx-e2e --test phase16
cargo test -p cognyx-e2e --test phase15
cargo test -p cognyx-e2e --test phase13

# Windows desktop golden (ignored by default):
cargo test -p cognyx-e2e --test phase16 -- --include-ignored --nocapture --test-threads=1
```

## Known limitations

1. No true VM isolation yet — Windows runs on native host with test workspace scoping.
2. Environment selection is minimal routing (`resolve_for_capability`), not full autonomous planning.
3. Linux/Android not implemented.

## Next recommended phase

Phase 17: Wire Hyper-V/KVM backend into `IsolationBackend::WindowsVm` while keeping the
Environment API stable; extend planner session binding for automatic environment selection.

**Status:** Implemented — see `docs/phase-17.md`.
