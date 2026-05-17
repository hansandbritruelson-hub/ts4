# Backend Decision

## Decision

The first shipping ts4 backend will be LLVM-based.

This is a delivery decision, not an ideological commitment. The compiler IR/backend boundary must remain swappable so ts4 can adopt a fully custom backend later if real measurements and architectural pressure justify it.

## Why This Is The Right First Decision

The hardest risks in ts4 are not instruction selection or register allocation. They are:

- concurrent GC correctness
- object headers, field metadata, and tracing descriptors
- vThread semantics and synchronization
- `eval` and `new Function` with proper closure and environment capture
- Node compatibility and async runtime behavior

If ts4 tries to build a custom backend before those semantics are frozen, the project will spend years validating code generation while the runtime contract is still moving underneath it.

LLVM reduces that risk. It gives ts4 a serious AOT and JIT code-generation substrate now, so the repository can spend its early complexity budget on runtime architecture instead of backend construction.

## What LLVM Does Not Solve

LLVM is not the runtime design.

LLVM does not solve:

- class and object metadata layout
- GC invariants
- safepoint policy
- closure environment representation
- event loops
- promise semantics
- Node module resolution
- expando-property behavior
- vThread memory ordering

Those are all ts4-owned design problems.

## Why LLVM Does Not Block The Required Runtime Model

### Event Loops

The vThread event loop is a Rust runtime concern. LLVM only emits machine code for the callback bodies and runtime entry stubs. Whether each vThread has its own serialized event loop is entirely under ts4's runtime control.

### Runtime Metadata

ts4 must own class metadata, field offsets, tracing descriptors, prototype metadata, reflection tables, closure environment layouts, and JIT-visible ABI descriptors. Those data structures should exist as ts4 runtime objects and compiler-emitted tables regardless of backend.

LLVM neither prevents nor replaces this. It simply consumes lowered IR and emits machine code that uses those tables.

### `eval` And `new Function`

LLVM can support the dynamic-code path. The required pipeline is:

1. parse and bind generated source
2. resolve lexical/global environment rules
3. lower through the same ts4 IR stack
4. emit machine code through an in-process JIT
5. publish the resulting code plus stack maps, unwind data, and metadata handles to the runtime

The correctness burden is in ts4's frontend, environment model, metadata model, and runtime ABI. LLVM is an implementation substrate for the final lowering step.

### Closure Capture

LLVM does not need to "understand JavaScript closures" at the language level. ts4 models closures explicitly by allocating environment records, emitting loads and stores against those records, and preserving the metadata necessary for GC and debugging. The JIT path for `eval` uses the same mechanism.

### Dynamic Properties

The choice to use fixed typed layouts plus a slow-path expando map for unknown properties is also a ts4 decision, not an LLVM decision. LLVM is perfectly capable of generating code for:

- direct field loads/stores using fixed offsets
- slow-path property lookups in expando maps
- runtime helper calls that bridge the two

## Real Costs Of Choosing LLVM

LLVM is not free. It introduces real long-term costs:

- heavyweight dependency footprint
- slower full builds and more complex toolchain integration
- potential friction with custom calling conventions, safepoints, and GC stack-map requirements
- less precise control over every codegen and JIT detail
- eventual migration cost if ts4 later adopts a custom backend

These are serious concerns, but they are still cheaper than building a production-grade backend before the runtime architecture is proven.

## Known Areas Where LLVM May Hurt

These are the main areas to watch closely:

### GC Integration

Precise stack maps and safepoints are mandatory. LLVM can support this, but the integration is nontrivial and may require careful use of stack-map/statepoint machinery or a constrained lowering strategy.

### JIT Latency

For `eval` and `new Function`, compile latency matters. If LLVM JIT latency becomes unacceptable for the intended workloads, ts4 may need aggressive caching, tiering, or a future custom backend for that slice.

### Runtime-Specific ABI Control

If ts4 eventually needs machine-code conventions or patchpoints that LLVM handles poorly, LLVM may become a limiting factor.

### Toolchain Velocity

LLVM can slow iteration speed, especially for a Rust codebase that already has heavy build/test cycles.

## Objective Triggers For A Future Custom Backend

ts4 should only replace LLVM when concrete evidence exists. Good trigger conditions would be:

- GC stack-map or safepoint integration proves fundamentally awkward or fragile
- JIT latency for dynamic code remains materially above target after caching and pipeline tuning
- a required ts4 calling convention or patchpoint strategy cannot be expressed cleanly
- generated code quality misses key performance targets in ways a custom backend can plausibly fix
- toolchain size, portability, or operational constraints make LLVM untenable

Until one of those triggers is demonstrated with measurements, replacing LLVM would be premature.

## Owned Scope If ts4 Replaces LLVM Later

If ts4 ever crosses that replacement bar, the project is not merely "swapping code generators." A future ts4-owned backend would have to own all of this explicitly:

1. instruction selection and legalization for the supported target matrix
2. register allocation, stack-frame layout, and calling-convention lowering across managed/runtime/native/JIT edges
3. machine-code and object-image emission, including relocations and code/data section layout
4. unwind metadata, debug metadata, inline-frame mapping, and crash-symbolization inputs
5. stack-map/statepoint/safepoint emission for exact GC and interruption polling
6. executable-memory management, relocation fixups, JIT linking/publication, and W^X-safe install paths
7. per-target bring-up, verification, and performance tuning across `x86_64` and `aarch64` on macOS, Linux, and Windows

That list is intentionally expensive. It is why ts4 should only leave LLVM after the runtime semantics and objective measurements show that owning this scope is worth the cost.

## Practical Recommendation

Use LLVM for the first shipping backend.

Design the IR, ABI, metadata, and runtime so LLVM is replaceable later.

Do not spend the early life of ts4 building a custom backend while GC, vThreads, metadata, and dynamic-code semantics are still fluid.
