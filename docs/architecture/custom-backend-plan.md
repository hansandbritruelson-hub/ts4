# ts4-Owned Backend Replacement Plan

## Goal

Remove LLVM entirely and replace it with a ts4-owned backend that emits installed AOT images, native object files, standalone executables, and JIT fragments directly.

Current target policy for that replacement work:

- the first real backend target is `aarch64-apple-darwin`
- `x86_64` and `riscv64` must fail closed with explicit stub diagnostics until real backends exist
- Darwin is the first owned object/executable format target
- ELF and PE/COFF remain stubbed until the backend owns those writers

This plan is intentionally narrow first. The repository should prefer one production-shaped arm64 Darwin path over a wide collection of temporary codegen experiments that would need to be deleted later.

## Constraints

- Preserve HIR -> MIR -> LIR and `backend_plan.rs` as the backend-neutral compiler contract.
- Preserve the shared `MachineCodeSection` / relocation / installation boundary in `src/compiler/code_install.rs`.
- Do not introduce a temporary textual-IR or interpreter-style backend as a migration bridge.
- Keep one runtime ABI for AOT and JIT instead of growing separate backend-specific call conventions.
- Fail closed on unsupported instructions, targets, and object formats instead of silently emitting partial code.

## Existing Seams To Preserve

The current repository already has the right replacement seam. The backend does not need to own parsing, MIR/LIR optimization, or publication policy. It needs to own the machine-code and object-emission layer while preserving these existing contracts:

- verified LIR functions as backend input
- `AotFunctionLayout` / `AotFunctionLayoutSeed` for stack-map, unwind, and debug layout planning
- `MachineCodeSection` plus typed relocations as the install/publication handoff
- `install_aot_image` and the `AotImageRegistry` as the installed-code publication boundary
- compiler intrinsics in `runtime/compiler_intrinsics.rs`
- runtime call adapters and bootstrap registries in `runtime/call_dispatch.rs`
- the existing dynamic-code preparation and JIT cache contracts

That is the critical architectural decision for LLVM removal: keep the compiler and runtime contracts stable, replace only the backend-owned emission layer, and broaden that layer until LLVM can be deleted.

## Current Status

The repository now contains the first backend-owned slice in `src/compiler/native_backend.rs`.

What exists today:

- direct AArch64 machine-code emission for a narrow verified LIR subset
- fixed stack-slot frame layout with AArch64 prologue/epilogue emission
- lowering for `LoadArgument`, `ConstantI32`, and `BinaryI32`
- lowering for the compiler-intrinsic surface currently used by the narrow AOT slice
- lowering for selected managed, JIT-entry, foreign, and runtime-helper call relocations on the shared runtime-symbol contract
- Mach-O object serialization for `aarch64-apple-darwin`
- installed-code execution tests for constant functions, managed direct calls, and runtime-helper calls on Apple Silicon
- explicit stub diagnostics for `x86_64`, `riscv64`, ELF, and PE/COFF targets

What does not exist yet:

- source-build and dynamic-code integration through the native backend
- guard slow paths
- write-barrier lowering
- standalone safepoint lowering
- production unwind/debug emission for the native path
- ts4-owned Mach-O executable emission
- any owned ELF or PE/COFF writer
- removal of the legacy `ts4.llvm.*` runtime symbol namespace

LLVM therefore remains the default source-build and dynamic-code path today. The new backend slice is the start of the replacement, not the finished removal.

## Architecture

### 1. Backend Contract

Input:

- a verified `LirFunction` or a batch of verified functions
- optional seeded AOT layout metadata
- a concrete `CompilerTarget`

Output:

- emitted object bytes for offline/linker-facing workflows
- a `MachineCodeSection` for installation/publication
- per-function symbol ranges for layout rebasing
- enough relocation metadata to reuse the shared install/link path unchanged

The backend contract should stay explicitly machine-oriented. It should not require the frontend or optimizer to know anything about object formats, relocation encodings, or target-specific instruction selection.

### 2. arm64 Darwin Codegen

The first owned backend target is arm64 Darwin because that is the current host environment and the narrowest path to a real production-quality bring-up.

The implementation strategy is:

- start with deterministic fixed stack slots, not a speculative register allocator
- use the existing verified LIR and runtime ABI instead of inventing a second lower-level IR
- emit typed relocations directly into the shared `MachineCodeSection`
- validate through installed-code execution on the real host architecture early and often

This is not the final quality bar for all codegen, but it is the correct first step because it exercises the real object/install/runtime contract instead of a throwaway prototype.

### 3. Object And Executable Ownership

The backend must eventually own all emitted artifacts:

- Mach-O objects for Darwin AOT and source builds
- Mach-O executables for standalone `ts4 build` outputs on Darwin
- ELF objects/executables for Linux
- PE/COFF objects/executables for Windows

The replacement should happen in that order. Mach-O object emission is first because it is the narrowest way to prove the backend contract. Executable writers come after the object/install path is stable.

### 4. AOT And JIT Must Share One Backend Contract

AOT and JIT must not diverge into separate backends.

The ts4-owned backend should share the same:

- calling conventions
- relocation kinds
- stack-map and safepoint contracts
- unwind/debug publication model
- runtime symbol resolution scheme

JIT-specific work should add code-cache publication, invalidation, and lifetime policy. It should not add a second instruction-selection or emission contract.

### 5. Runtime-Helper And Safepoint Requirements

The repository already has backend-neutral runtime-helper call plans, JS-call plans, foreign-call plans, host-entry plans, barrier plans, and safepoint metadata.

The ts4-owned backend must eventually lower all of them, including:

- shared handle-scope entry-helper ABI for runtime helpers
- call safepoints with root publication
- standalone explicit polls and backedge polls
- write-barrier fast/slow paths
- guard slow paths
- unwind and inline-debug metadata

LLVM cannot be removed before those contracts are native-backend features instead of LLVM-only lowering paths.

## Removal Sequence

1. Keep the preserved seam: verified LIR -> backend plan -> `MachineCodeSection`.
2. Expand the arm64 Darwin native backend until it covers the LIR subset needed by source builds and dynamic fragments.
3. Add native unwind/debug emission and native safepoint/root publication.
4. Introduce a backend-selection facade so source builds, standalone builds, and dynamic-code compilation can choose the native backend on supported arm64 Darwin hosts.
5. Replace the legacy `ts4.llvm.*` runtime symbol namespace and wrapper exports with backend-neutral names.
6. Replace the LLVM-bundled Mach-O standalone path with a ts4-owned Mach-O executable writer.
7. Delete `llvm_backend.rs`, `llvm_ir.rs`, `llvm_lowering.rs`, `llvm_toolchain.rs`, bundle tooling, wrapper exports that only exist for LLVM, and the LLVM dependencies themselves.
8. Keep `x86_64`, `riscv64`, ELF, and PE/COFF behind explicit stub diagnostics until their real bring-up lands.

## Immediate Work Items

- expand native lowering to full production LIR coverage
- lower backend-neutral runtime-helper plans through the shared handle-scope ABI instead of the current narrow direct-call convention
- add native guard, write-barrier, and standalone safepoint lowering
- add native unwind and debug emission
- integrate backend selection into source-build and dynamic-code paths
- replace the provisional `ts4.llvm.*` symbol namespace
- add ts4-owned Mach-O executable emission for standalone binaries
- broaden executable validation from unit slices to real source-build paths on arm64 Darwin

## Validation Bar

Each native backend slice should end with focused executable validation.

Minimum expectations:

- object round-trip parsing tests
- relocation encoding/patching tests
- installed-code execution tests on the host architecture
- seeded layout rebase tests when AOT layout metadata is involved
- source-build or dynamic-code execution tests once those paths are integrated

LLVM should only be deleted when the native backend satisfies those checks across the AOT and JIT slices that the product actually needs.