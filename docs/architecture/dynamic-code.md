# Dynamic Code And JIT Pipeline

## Decision Summary

ts4 will support dynamic JavaScript code through the same frontend, metadata model, GC root model, and runtime ABI as statically visible code.

The first-shipping dynamic-code contract is:

- `eval`, `new Function`, and generated modules all lower through the ordinary ts4 parse/bind/check/IR pipeline and end in the LLVM-based in-process JIT
- direct `eval` resolves names against the caller's live lexical/variable environment rather than a cloned snapshot
- indirect `eval` resolves against the target realm's global environment and does **not** capture caller locals
- `new Function` creates a new function in the target realm's global scope and does **not** capture outer lexical bindings
- generated modules compile as ordinary module records with their own top-level environment, loader identity, and async evaluation state
- generated code gets stable source identities, stack-map registration, unwind/debug metadata, and GC-visible code/metadata handles
- cold dynamic code compiles with a latency-biased tier first; hotter fragments may be recompiled at a higher optimization tier later
- on-stack replacement is explicitly out of scope for the first shipping design

This builds directly on the existing repository decisions:

- `docs/architecture/backend-decision.md`: LLVM remains the first backend and the final dynamic-code lowering substrate
- `docs/architecture/gc-design.md`: JIT code must publish exact stack maps and obey the same handle/root rules as AOT code
- `docs/architecture/handle-scope-abi.md`: native helpers and foreign callbacks use one exact rooting ABI across AOT and JIT paths
- `docs/architecture/object-model.md`: closures, environments, function objects, and generated-module records are ordinary heap objects with exact metadata/tracing descriptors
- `docs/architecture/vthread-model.md`: dynamic code may be submitted across vThreads under the same shared-reference and publication rules as any other callable object

## Goals And Constraints

The dynamic-code path has to satisfy all of these constraints at once:

1. Preserve JavaScript name-resolution semantics for direct versus indirect `eval`.
2. Preserve the shared-heap closure model already chosen for vThreads.
3. Reuse the same runtime `Value`, object-header, metadata, and tracing contracts as AOT code.
4. Produce stack traces, debugger identities, and crash-unwinding metadata that do not treat generated code as anonymous machine code blobs.
5. Keep the backend boundary swappable by making the frontend/runtime contract independent of LLVM-specific quirks.
6. Avoid a fake "interpreter now, real runtime later" detour. Even cold dynamic code still compiles to native code.

## Runtime Entities

The dynamic-code pipeline refers to these runtime concepts:

- **Realm**: owns the global object, intrinsic set, host policy, and global environment for a VM context.
- **Lexical environment chain**: the linked environment records visible to a running function, module, or eval activation.
- **Environment shape**: immutable metadata describing the names, slots, and mutability of an environment record layout.
- **Generated source origin**: the stable identity attached to one dynamic-code fragment for diagnostics, caching, policy, and debugging.
- **Code handle**: the runtime-owned record for JIT entrypoints, stack maps, unwind data, debug line tables, and dependent heap metadata handles.

Representative identity record:

```rust
#[repr(u8)]
enum DynamicCodeKind {
    DirectEval,
    IndirectEval,
    FunctionConstructor,
    GeneratedModule,
}

#[repr(C)]
struct GeneratedSourceOrigin {
    kind: DynamicCodeKind,
    realm_id: u32,
    owner_script_id: u32,
    lexical_shape_id: u32,
    global_shape_id: u32,
    source_hash: u64,
    policy_flags: u32,
    display_name: *const core::ffi::c_char,
}
```

The exact Rust field layout may change, but those logical fields are required:

- **kind**: direct eval, indirect eval, function constructor, or generated module
- **realm_id**: which global environment and host policy apply
- **owner_script_id**: the parent script/module/function used for stack traces and debugger ancestry
- **lexical/global shape ids**: the binding layout identities relevant to cache reuse and invalidation
- **source_hash**: stable content hash for cache lookup and tooling
- **policy flags**: host permissions or disablement state captured when the fragment is created
- **display name**: human-readable debugger/stack-trace label

## Invocation Modes And Scope Rules

### 1. Direct `eval`

Direct `eval` is the hardest case because it executes against the caller's live environment.

The contract is:

1. Parse using the Script parse goal, not the Module parse goal.
2. Bind unresolved names against the caller's current lexical/variable environment chain.
3. Observe the caller's realm, strictness, and `this`/super/private-name context as required by JavaScript semantics.
4. Materialize any caller bindings that may be observed or mutated by the eval body in an addressable environment record rather than leaving them only in ephemeral SSA form or untracked stack slots.

This means direct `eval` is an optimization boundary. If a scope can perform direct `eval`, or can expose a closure that may later perform direct `eval`, the compiler must preserve a name-addressable environment layout for the bindings that eval can legally access.

Non-strict direct eval needs one additional rule: declarations introduced by the eval body that are supposed to affect the surrounding variable environment must target a runtime-managed eval environment record that aliases the correct caller-visible slots. ts4 may implement that with an overlay record, but it may not fake the semantics with a detached copy.

### 2. Indirect `eval`

Indirect `eval` does **not** capture the caller's local lexical environment.

Its contract is:

- resolve in the target realm's global environment
- use the realm's global object and intrinsics
- treat the fragment as dynamically generated script code, not as a closure over the caller's activation

That means cache reuse for indirect eval depends on the global-environment shape rather than the caller's lexical-shape identity.

### 3. `new Function`

`new Function(arg1, ..., body)` also does **not** capture outer lexical bindings.

Its contract is:

- parse the parameter list and body as a function-constructor source unit
- bind free names against the target realm's global environment only
- allocate an ordinary function object plus metadata/debug identity like any other compiled function
- create a fresh function environment at call time, not at construction time

So `new Function` behaves like a realm-bound top-level function factory, not like a closure constructor.
The current compiler-owned preparation path now takes explicit constructor-parameter descriptors alongside the body source, binds those names in the synthetic function-constructor root scope, seeds checker-visible types from those descriptors, and lowers them to ordinary entry `LoadArgument` operations rather than smuggling them through ambient lexical capture.

### 4. Generated Modules

Generated modules compile as ordinary module records, not as disguised eval scripts.

The contract is:

- parse with the Module parse goal
- allocate a distinct module record and top-level lexical environment
- resolve imports/exports through the current loader/resolution context
- retain source-origin and loader identity so diagnostics and cache entries distinguish generated modules from files on disk
- keep async module-evaluation state and namespace-object semantics identical to statically loaded modules

Generated modules therefore share the same lowering and codegen machinery as ordinary modules, but their source origin is synthetic and must stay visible to the loader, debugger, and cache.

## Pipeline From Source String To Published Code

All dynamic-code entrypoints use this pipeline:

1. **Capture invocation context**
   - determine `DynamicCodeKind`
   - capture the target realm
   - capture the source text, display name, and caller/owner script identity
   - capture the relevant environment-shape identity and host policy snapshot
2. **Parse**
   - choose Script, FunctionConstructor, or Module parse goal
   - produce a full-fidelity AST
3. **Bind and semantic resolution**
   - direct eval binds against the live lexical chain
   - indirect eval and `new Function` bind against the realm global
   - generated modules bind against a fresh module environment plus loader context
4. **Environment materialization analysis**
   - determine which bindings need boxed/environment-record storage
   - build or reuse the environment-shape metadata needed for codegen, GC, and debugging
5. **Lower through the ordinary ts4 IR stack**
   - emit the same high-level semantic IR as AOT code
   - preserve allocation points, exception edges, barriers, and safepoints explicitly
6. **Emit machine code through the in-process JIT**
   - use the same calling convention and `Value` ABI as AOT code
   - emit stack maps, unwind data, line tables, and relocation metadata
7. **Publish runtime artifacts**
   - allocate the function/module objects
   - register stack maps, unwind info, and debug metadata
   - install code handles into caches and owning runtime objects with release ordering

There is no separate semantic path for generated code. The parser/binder may have different inputs, but the mid-level IR, GC rules, metadata rules, and runtime ABI remain shared.

## Environment Materialization And Closure Interaction

Dynamic code must compose with the already-chosen closure model:

- closure environments are explicit heap objects
- vThreads may share function and environment objects by reference
- GC traces environment records through ordinary metadata and tracing descriptors

Dynamic code therefore uses the same environment-object family rather than inventing a separate eval-only environment representation.

The required rule is:

> If a binding may be observed by direct `eval`, by a nested closure, or by code published across a vThread boundary, that binding must have an addressable environment slot with stable metadata identity for the duration of that visibility.

That does **not** mean every local is heap-boxed forever. It means the compiler must materialize the subset of bindings whose semantics require it, and the metadata describing those materialized slots must be stable enough for:

- direct-eval name lookup
- closure capture
- debugger local-variable inspection
- exact GC tracing

## Source Identity, Debugger Names, And Stack Traces

Every generated fragment gets a stable synthetic source identity.

Recommended naming shapes:

- direct eval: `eval@<owner-script>:<line>:<column>#<ordinal>`
- indirect eval: `indirect-eval@realm-<id>#<ordinal>`
- `new Function`: `Function@realm-<id>#<ordinal>`
- generated module: `generated-module:<display-name-or-hash>`

Required debugger/stack-trace rules:

1. Stack traces must preserve the ancestry of generated code rather than collapsing it into `<anonymous>`.
2. Generated fragments must register line tables and source text handles so crash reports and debuggers can symbolize frames.
3. Nested evals must keep parent/child source-origin links.
4. If the host provides an explicit source URL or display name, that becomes the preferred debugger label but does not replace the stable internal source identity.

If a host transformation synthesizes generated code from another source artifact, ts4 may attach an optional source map chain. Even without an external source map, the generated text itself must remain debugger-addressable.

## Security, Policy, And Source-Origin Tracking

Dynamic code does not get implicit sandboxing.

The base rule is:

- a fragment executes with the ambient privileges of its target realm unless host policy blocks dynamic code creation entirely

ts4 still has to track provenance explicitly. `GeneratedSourceOrigin` must therefore retain:

- the creating realm/context
- the owner script/module/function
- policy flags active at creation time
- a content hash
- the display name or host-specified source URL if any

That supports:

- policy enforcement such as "dynamic code disabled in this realm"
- debugger/source listings
- audit logs and diagnostics
- cache invalidation when host policy or realm identity changes

The runtime may deny dynamic-code creation before parsing if the target realm's policy forbids it, but it may not silently reinterpret a denied eval as some different execution mode.

## Code Identity, Cache Keys, And Lifetime

Dynamic-code caching is necessary, but the key must respect semantics.

### Cache Keys

The required logical key parts are:

- fragment kind
- realm identity
- parse goal and strictness mode
- source hash
- environment-shape identity when lexical resolution depends on caller locals
- global-environment shape identity when global name layout matters
- loader identity and module-resolution conditions for generated modules
- function-constructor parameter signature for `new Function`
- optimization tier

Practical consequences:

- **direct eval** cache entries are reusable only when the lexical environment shape matches
- **indirect eval** cache entries are reusable across calls in the same compatible realm/global shape
- **`new Function`** cache entries are reusable when realm, parameter signature, body hash, and policy match
- **generated modules** are keyed by loader context plus source identity, not just raw source text

### Invalidation

A cached fragment must be invalidated when any semantic input in the key changes, including:

- realm destruction or replacement
- incompatible lexical/global environment-shape version change
- loader-policy change
- metadata-layout version mismatch affecting referenced runtime helpers or environment objects
- optimizer-tier eviction or code-cache memory pressure

### Code Lifetime

Generated code remains alive while any of these exist:

- an active stack frame in the fragment
- a reachable function/module object that owns the code handle
- a debugger/profiler/crash-reporting pin
- a cache entry retaining the code handle

Eviction therefore needs a collector-visible code-handle object, not raw executable-memory pointers forgotten by the heap.

The current compiler slice now includes a semantic-keyed JIT fragment cache with explicit retained `JitCodeHandle` objects, targeted invalidation, and byte-budget eviction layered over the same publication/retirement path as AOT images. That satisfies the immediate compiler-side cache-management requirement, but the long-term architecture rule above still stands: once dynamic function/module objects are real heap objects, those retained handles need to become GC-visible owners rather than compiler-only retainers.
The current implementation now also exposes explicit debugger/profiler/crash-reporting `JitToolingPinRecord`s from each `JitCodeHandle`, so tooling can keep a retired published image, its code-range identity, and its unwind/stack-map metadata alive after cache invalidation and after the owning dynamic objects have let go of the code handle.
Owning dynamic function/module objects must also reject JIT handles whose semantic-key identity does not match the published source origin, parse goal, realm/shape identity, or generated-module loader identity; otherwise cache invalidation and debugger provenance would diverge from the runtime-visible object identity.

## AOT/JIT Interop Contract

Dynamic code and statically compiled code obey one shared ABI contract:

1. Arguments and returns use the same `Value` representation and calling convention.
2. Heap-object access uses the same metadata layout and field-offset rules.
3. Both paths emit compatible exact stack maps.
4. Both paths obey the same handle-scope rules when calling native helpers.
5. Exceptions propagate through shared runtime unwind/personality hooks.
6. Helper calls, barriers, and safepoint polls are explicit lowering artifacts in both paths.

That means:

- JIT code may call AOT functions directly through normal function-entry metadata
- AOT code may call JIT functions directly once their code handles are published
- neither side gets a private object model or a private GC contract

The swappable backend boundary remains intact because the contract is expressed in ts4-owned IR/runtime terms, not in LLVM-specific machine-function details.

## Publication And Cross-vThread Visibility

Dynamic code can cross vThread boundaries because functions and environment records are shared heap objects by default.

The publication rule is the same as the one already frozen for `VThread.run(fn, ...args)`:

- code handles, function objects, argument arrays, and environment records must be fully initialized before the publishing thread makes them visible to another vThread
- publishing a callable or module record into another vThread's queue is a release operation
- consuming it on the target vThread is an acquire operation

If a direct-eval-produced closure or a `new Function` result is passed to another vThread, the receiving thread observes the same callable identity and the same captured environment objects that the publisher saw.

## Compile Policy For Cold And Hot Dynamic Code

The first shipping policy is two-tier but still all-native:

1. **Cold tier**
   - compile immediately to machine code through the shared pipeline
   - bias for low latency over aggressive optimization
   - emit full stack maps and debug metadata anyway
2. **Hot tier**
   - if the same fragment crosses a hotness threshold, enqueue background recompilation at a higher optimization tier
   - preserve the same semantic cache identity, source identity, and ABI

This gives ts4 a real dynamic-code path without requiring a toy interpreter or pretending one-shot evals can wait for maximum optimization before first execution.

## OSR Decision

On-stack replacement is explicitly **out of scope** for the first shipping dynamic-code design.

Why:

- it complicates stack-map, deopt, and environment-state transfer machinery substantially
- ts4 still has more urgent architecture freezes in GC, vThreads, handle scopes, and specialized object layouts
- hot generated code can still be optimized on future entries without requiring OSR on day one

That means optimized recompilation may replace future entries into a fragment, but it does not patch execution into an already-running frame in the first design.

## Follow-On Work

This document freezes the semantic and ABI boundary for dynamic code. The function-object and closure-environment physical layouts are now frozen in `docs/architecture/callable-layout.md`. Follow-on slices still need to define:

- generated-module loader APIs and Node `vm`/loader integration details
- tiering heuristics and JIT-latency targets backed by measurements
- dynamic-code tests, debugger integration tests, and performance benchmarks

Those are now implementation/design follow-ons on top of a fixed dynamic-code contract rather than reasons to keep `eval` and `new Function` underspecified.
