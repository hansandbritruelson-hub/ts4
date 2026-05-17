# Target Platform Matrix

## Decision Summary

ts4's first-class backend target matrix for the LLVM-first shipping path is:

- `x86_64-apple-darwin`
- `aarch64-apple-darwin`
- `x86_64-unknown-linux-gnu`
- `aarch64-unknown-linux-gnu`
- `x86_64-pc-windows-msvc`
- `aarch64-pc-windows-msvc`

That freezes two CPU architectures for the first serious bring-up:

1. `x86_64`
2. `aarch64`

And three first-class operating-system families for the backend/runtime contract:

1. macOS
2. Linux
3. Windows

BSD and Android still matter to the long-term runtime design because the host-event backend policy already reserves `kqueue` and `epoll` families for them, but they are not part of the first-class milestone-0 target matrix. The first goal is to keep the compiler/backend boundary, GC metadata, code installation, and host-runtime integration rigorous across the six triples above instead of declaring a broader support surface before the low-level bring-up work exists.

This document builds on:

- `backend-decision.md` for the LLVM-first backend policy
- `compiler-pipeline.md` for the backend-neutral HIR/MIR/LIR contract
- `host-event-backend.md` for per-platform runtime wait backends
- `aot-stack-maps.md` for target-independent stack-map publication

## Why This Matrix

The first-class matrix has to satisfy several constraints at once:

1. cover the two dominant 64-bit server/workstation CPU families that matter for Bun replacement workloads
2. keep AOT/JIT ABI, relocation, executable-memory, unwind, and stack-map work focused on a small enough set of calling-convention and page-protection combinations
3. line up with the already-frozen runtime event-backend policy (`kqueue`, `epoll`, `IOCP`) instead of inventing a separate compiler target story
4. leave room for broader Unix and mobile follow-on support without overcommitting before the low-level host bring-up is real

That means the repository should not treat "whatever the current host compiles on" as the target policy. The target matrix needs to be owned explicitly so later LLVM integration, code-install policy, CI, and benchmark reporting can all reason about the same set of triples.

## Frozen First-Class Rules

### CPU Architecture

The first-class backend architectures are:

- `x86_64`
- `aarch64`

No 32-bit target is first-class in the current bring-up plan. That keeps the value ABI, unwind layouts, stack-map records, pointer-width assumptions, and executable-memory policy aligned with the 64-bit object model already documented elsewhere.

### Operating Systems

The first-class operating-system families are:

- **macOS** using the Darwin toolchain family
- **Linux** using the glibc GNU userspace/toolchain family
- **Windows** using the MSVC ABI family

For the current milestone, this freezes the canonical Rust/LLVM triples listed above. The repository should not grow an uncontrolled mix of ad hoc target strings until the first backend and runtime layers are proven on this narrower matrix.

### Runtime Host Backends

Each first-class operating system maps onto the already-documented host-event backend policy:

- macOS -> `kqueue`
- Linux -> `epoll`
- Windows -> `IOCP`

The compiler target matrix and runtime wait backends therefore move together instead of drifting into separate platform policies.

## Code Installation And Executable-Memory Policy

The first-class matrix does **not** mean every target already has identical bring-up depth today.

Current repository status:

- Unix hosts (`macOS`, `Linux`) have a concrete executable-memory installation path for installed AOT/JIT text sections with W^X-style sealing.
- Windows now uses the same compiler-owned install/publish path with a host-specific `VirtualAlloc` reservation+commit flow, `VirtualProtect` sealing to read+execute, and `FlushInstructionCache` before publication.
- `aarch64` hosts still require an explicit instruction-cache flush after patching executable memory, while the Windows host-event layer separately still needs the remaining `IOCP` backend work described in `host-event-backend.md`.

That is the right split to keep explicit. The target matrix answers **what ts4 is committing to bring up first**, and the code-install path now reaches all six first-class triples even though other platform-specific runtime work remains.

## Tooling Contract

The repository now owns this target matrix in code rather than scattering it across `cfg` checks:

- compiler code can classify the current host against the first-class matrix
- CLI tooling can report the supported triples and current-host capability status
- future LLVM/backend bring-up can key target selection, benchmark labels, and validation policy off one shared source of truth

That is the right shape for an LLVM-first compiler/runtime: the IR boundary stays backend-neutral, but target selection and host bring-up are explicit repository decisions instead of accidental properties of the current machine.
