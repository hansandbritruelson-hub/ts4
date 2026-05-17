# GC Design

## Decision Summary

ts4 will use a **hybrid generational collector**:

- a **stop-the-world evacuating young generation** for short-lived objects
- a **mostly concurrent old-generation mark/sweep collector**
- a **non-moving large-object space**
- a **non-moving pinned space** for address-sensitive objects exposed to native code or runtime subsystems that cannot tolerate relocation

The barrier strategy is also hybrid:

- **post-write card marking** for old-to-young remembered sets
- **SATB pre-write barriers** during concurrent old-generation marking
- **no read barrier** in the first shipping design

The major-cycle correctness invariant is **snapshot-at-the-beginning (SATB)**: once a major cycle begins, the collector must retain the transitive closure of the root snapshot plus any reference overwritten by a mutator during that cycle. The minor-cycle invariant is exact young-generation reachability from current roots plus remembered sets.

This design is chosen because it fits ts4's hardest constraints at once:

- shared-heap vThreads with true parallel mutators
- LLVM-based AOT and JIT code that must publish exact roots
- Node/native interop where stable addresses are sometimes required
- low-pause allocation-heavy JavaScript workloads without pretending that all objects can move freely

## Goals And Constraints

The collector must be designed around the actual ts4 runtime model rather than around a toy single-threaded language runtime.

Non-negotiable inputs:

1. All live `VThread`s are independent mutators with their own stacks, task queues, timers, and local event loops.
2. `VThread.run(fn, ...args)` shares heap values by ordinary JavaScript reference semantics, so cross-thread publication is common and must be correct.
3. AOT code, JIT code, runtime helper stubs, and native interop all need one coherent root model.
4. Node compatibility and addon support mean some objects must keep stable addresses for nontrivial periods.
5. The first design must be debuggable and mechanically checkable; "clever" liveness bits are not enough.

The collector therefore optimizes for:

- exact root discovery
- low minor-pause times
- bounded major-cycle stop-the-world windows
- stable old-generation addresses by default
- straightforward mutator barriers that can be emitted by both AOT and JIT paths

## Heap Topology

The heap is shared across all vThreads, but allocation is not globally serialized.

### 1. Young Generation

Young objects allocate into **eden regions** through per-vThread local allocation buffers (LABs). Minor collection evacuates live young objects into:

- **survivor regions** when they are still young
- **old-generation regions** when they age out or become expensive to keep copying

The young generation is the only moving space in the first design.

### 2. Old Generation

The old generation is **regional and mostly non-moving**:

- marking is concurrent
- sweeping is primarily concurrent
- reclaimed memory returns to region-local free structures

The first shipping design should not depend on whole-heap compaction. That keeps native interop, JIT metadata references, and debugger/crash tooling simpler while the rest of the runtime is still being frozen.

Future targeted compaction of selected old-generation regions remains possible, but it is not part of the first correctness contract.

### 3. Large-Object Space

Objects above the large-object threshold live in a dedicated **large-object space (LOS)**:

- never copied during young collection
- individually tracked
- reclaimed after marking proves them unreachable

### 4. Pinned Space

Objects that cannot move safely live in a dedicated **pinned space**. Typical reasons:

- exported to native addons or C APIs
- referenced by runtime subsystems that need stable addresses across asynchronous boundaries
- temporarily pinned for debugger, profiler, or code-patching activity

Pinned space is an explicit cost center and should stay small.

### 5. Metadata And Immortal Structures

Compiler-emitted metadata tables, tracing descriptors, interned runtime singletons, and allocator bookkeeping that do not participate in ordinary JS object lifetime should live outside the moving nursery. They may be manually managed or live in an immortal/metadata arena, but they must still be visible to diagnostics and leak accounting. The concrete allocator-side split between immutable metadata, code-lifetime metadata, and allocator bookkeeping arenas is now frozen in `docs/architecture/allocator-design.md`.

## Collector Family

The collector family is:

1. **Minor GC:** stop-the-world young-generation evacuation.
2. **Major GC:** concurrent old-generation marking with SATB, followed by mostly concurrent sweeping.
3. **Emergency GC:** stop-the-world fallback when allocation pressure or fragmentation leaves insufficient reclaimable space.

Why this family fits ts4 better than the alternatives:

- A pure non-generational collector wastes too much work on nursery churn.
- A fully moving concurrent collector raises the cost of native interop, JIT handles, pinned objects, and debugger integration too early.
- A purely stop-the-world collector conflicts with the project's latency goals once multiple vThreads are active.

This hybrid gives ts4 the high-return generational win immediately while keeping the old generation address-stable enough for the broader runtime to mature.

## Barrier Strategy

The barrier family is **hybrid**.

### 1. Generational Barrier

Every pointer store from an old object to a young object must perform a **post-write remembered-set/card-marking barrier**.

Requirements:

- cheap inline fast path in generated code
- card or slot recording into a sharded remembered-set structure
- slow path only when a clean card transitions to dirty or when buffer space is exhausted

### 2. Concurrent-Marking Barrier

During a major collection, pointer overwrites must perform an **SATB pre-write barrier**:

- before a mutator destroys an old reference, the overwritten reference is enqueued if it may point into the mark domain
- the collector then marks the snapshot closure even if mutators later sever those edges

The compiler may elide both SATB pre-barriers and remembered-set post-barriers for stores into a **definitely unpublished local aggregate** before that aggregate is first published. This is only sound when the aggregate is still compiler-tracked as unreachable from any current root or already-published heap object on every incoming path to the store; once publication occurs, subsequent stores revert to the ordinary barrier discipline.

### 3. No Read Barrier Initially

The first shipping design does **not** require a read barrier. That keeps generated code simpler, avoids pervasive load-path tax, and matches the decision to keep the old generation mostly non-moving.

## Correctness Invariant

### Major Cycle Invariant

The major collector preserves this invariant:

> No object reachable from the root snapshot taken at major-cycle start may be reclaimed in that cycle.

Operationally, ts4 enforces that with SATB:

- roots are snapshotted during the initial stop-the-world phase
- mutators resume
- overwritten pre-state references are logged by the SATB barrier
- the collector marks the closure of the snapshot plus those logged references

This is a tri-color collector in the usual sense, but the contract the runtime must reason about is **snapshot preservation**, not merely color bookkeeping.

### Minor Cycle Invariant

The minor collector preserves:

> Every young object reachable from current roots or from old-to-young remembered edges is copied or promoted before from-space is reclaimed.

Because minor collections are stop-the-world in the initial design, this invariant is exact and easier to audit than a concurrent nursery.

## Root Model

Heap-store bookkeeping is not sufficient for liveness because reachability originates from more than heap edges. ts4 must publish all of the following roots:

- JS/TS stacks and callee-saved registers for every live mutator
- JIT and AOT compiled frames through exact stack maps
- runtime global handles and process-wide singletons
- thread-local storage roots
- pending `VThread` tasks, timer entries, microtask queues, promise continuations, and async handles
- native interop handles created by runtime helpers or addons
- JIT metadata objects and code-associated runtime descriptors that own heap references

### Why Heap-Store Bookkeeping Alone Fails

An `is_alive` bit flipped on assignment, or an "object was not overwritten this round" bit, cannot compute reachability:

1. A root may live only in a stack slot or register and never participate in a heap write.
2. A reachable subgraph may remain unchanged for an entire epoch.
3. The last mutator to overwrite one alias says nothing about whether another alias still exists.
4. Concurrent publication requires ordering guarantees, not just boolean liveness marks.

The collector must therefore discover roots explicitly and trace transitively from them.

## Stack Maps And Native Frames

### Compiled JS/TS Frames

AOT and JIT code must share one exact stack-map contract:

- safepoint ID
- frame size and spill layout
- locations of all tagged/value roots
- locations of boxed environment references and handle slots
- metadata needed to identify callee-saved registers that hold heap references

JIT code may use a different code cache and relocation path than AOT code, but it does **not** get a different GC root model.
The exact AOT image format, normalized root-location taxonomy, derived-pointer rule, and publication/retirement contract now live in `docs/architecture/aot-stack-maps.md`.

### Native Helper Frames

The runtime should not rely on conservative scanning of arbitrary native frames for correctness.

Instead:

- native helpers that hold GC references across safepoints must place them in explicit handle scopes or persistent handles
- helper frames without exact maps are considered root-visible only through those handle structures
- foreign callbacks that enter ts4 must establish a handle scope before touching managed objects

This keeps the collector precise even when compiled Rust or foreign-native frames are on the stack.
The exact frame/scope/handle-slot ABI for that rule is now frozen in `docs/architecture/handle-scope-abi.md`.

## Safepoints And Handshake

### Safepoint Insertion Rules

Generated code must poll for safepoints at:

- allocation slow paths
- loop backedges
- calls into runtime helpers that may block, allocate, or transition state
- async suspension boundaries
- explicit long-running basic-block boundaries when no other poll appears within the allowed instruction budget

The compiler may optimize redundant polls, but it may not emit code paths that can run indefinitely without a safepoint check.

### Stop-The-World Handshake

The collector coordinates a stop-the-world phase with a handshake:

1. Collector flips the global phase request.
2. Mutators observe it at a safepoint poll or when entering/leaving managed runtime helpers.
3. Each mutator publishes its register/stack roots, current state, and whether it is already in a native-safe region.
4. Once all mutators acknowledge, the collector performs the required stop-the-world work:
   - minor evacuation
   - major initial root snapshot
   - major remark/final root catch-up
   - any emergency fallback work
5. Collector releases mutators.

Blocked vThreads parked in a runtime wait state must still have a published root record visible to the collector.

## vThread Root Publication

Each live `VThread` owns runtime-managed root-bearing structures:

- inbound task queue
- timer heap/wheel entries
- microtask queue
- promise/await continuation records
- cancellation and result-handle state

These structures must be registered as GC-visible roots even when their owning thread is idle.

Publication rules:

- enqueuing work onto a vThread is a release operation with respect to the task record and referenced heap objects
- dequeuing on the target thread is an acquire operation
- queue nodes retain strong references until the task starts, is cancelled, or is explicitly discarded under a stop-the-world collector-visible transition
- timers and async registrations retain their closures/arguments through GC-visible handle records, not raw opaque pointers

This is the same correctness boundary required by `VThread.run(fn, ...args)`: the backing thread must observe fully initialized function objects, arguments, and lifted closure environments.

The current Rust runtime slice now implements collector-visible publication, lifecycle transitions, and exact heap-root scanning for inbound-task queue roots plus task-handle completion roots in `runtime/gc/vthread_roots.rs`, integrated with `runtime/vthread.rs`. Timer, microtask, and promise-continuation root publication remains follow-on work until those queues exist.

## Movement Policy

The relocation policy is:

- **young generation:** movable
- **old generation:** non-moving in the initial design
- **large-object space:** non-moving
- **pinned space:** non-moving by definition

Objects become pinned when the runtime cannot tolerate relocation with existing metadata and synchronization. Pinning is explicit and observable in telemetry so the runtime can track when native integration or debugging is degrading compaction options.

## Evaluation Of The Proposed Liveness-Bit Ideas

### `is_collectible_this_time`

As a primary correctness mechanism, this idea is rejected.

Why:

- collection eligibility is not a local object property; it depends on global reachability from roots
- concurrent mutators can expose an object after another thread considered it "collectible"
- unchanged but reachable objects would look collectible if the bit were tied to recent writes

What survives:

- an epoch or phase bit may still be useful as sweep metadata, quarantine bookkeeping, or verifier state
- it can help debug "object was not marked this cycle" conditions
- it cannot replace marking from roots

### `is_alive` On Assignment

As a primary correctness mechanism, this idea is also rejected.

Why:

- heap stores do not enumerate stack/register/TLS/native roots
- assignment traffic does not compute transitive closure
- shared-memory races require ordering and publication, not just a sticky alive mark
- the last observed assignment to one alias does not prove all aliases disappeared

What survives:

- assignment hooks are still the right place to run remembered-set and SATB barriers
- the useful information from writes is "which edges changed," not "therefore the target is alive"

## Performance Targets

These are the design targets the collector must be engineered to hit before it can be called production-ready:

- **Minor pause target:** p99 under 2 ms on representative allocation-heavy server workloads at milestone-0 heap sizes.
- **Major pause target:** p99 initial-mark/remark stop-the-world windows under 10 ms on the same workload class.
- **Throughput target:** within 10% of a stop-the-world generational baseline on steady-state request throughput after enabling concurrent major marking.
- **Fragmentation target:** old-generation and LOS external fragmentation below 20% in steady-state benchmark suites unless a workload is explicitly pin-heavy.

These numbers are not marketing claims yet. They are engineering gates that future allocator/collector benchmarks must validate.

## Consequences For The Compiler And Runtime

This GC decision constrains adjacent subsystems:

1. **Object metadata:** every heap object must lead to a tracing descriptor without hidden-class speculation being required for correctness.
2. **Closure environments:** lifted environments are first-class heap objects with exact tracing metadata.
3. **IR/lowering:** barriers and safepoints are explicit lowering steps, not backend accidents.
4. **AOT/JIT ABI:** both code paths must emit compatible stack-map records and call helpers that obey the same handle rules.
5. **Allocator:** per-vThread LABs are required for hot allocation, and the concrete region/page/run geometry, remembered-set publication path, paging policy, NUMA policy, and telemetry gates are now frozen in `docs/architecture/allocator-design.md`.
6. **Interop:** native code must use handle scopes or persistent handles whenever managed references live across safepoints.
7. **Weak processing:** weak references, finalization queues, ephemeron fixed-point marking, and native weak handles now obey the semantics frozen in `docs/architecture/weak-references.md`.

## Follow-On Work

This document intentionally does **not** freeze every numeric tuning constant or every object-header bit. The collector-family choice now relies on the linked allocator policy in `docs/architecture/allocator-design.md`. The next implementation slices should close:

- remembered-set, LAB-refill, and paging machinery that obey the written allocator contract
- handle-scope implementation and verification for runtime helpers and addons
- benchmark harnesses for pause time, contention, fragmentation, and allocator geometry

Current validation for this slice now includes both threaded hostile-mutation stress and bounded exhaustive schedule exploration at the runtime barrier API boundary. The current Rust runtime slice also drives minor-collection root discovery from published young-pressure roots plus remembered-set dirty-card snapshots in `runtime/gc/controller.rs`. The remaining correctness gap is wiring compiler-emitted barrier fast paths, safepoint polls, and real mutator handshake publications onto the same invariant surface.

Those are follow-on steps, not reasons to postpone the collector-family decision.
