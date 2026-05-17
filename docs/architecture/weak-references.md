# Weak References, Finalizers, And Ephemerons

## Decision Summary

ts4 will treat weak references, finalization, and ephemeron containers as **first-class GC semantics**, not as ad hoc library behavior.

The first-shipping contract is:

- **ordinary tracing remains exact and strong-only**; weak reachability is processed in a separate weak-processing phase
- **`WeakRef` targets never keep objects alive**, and `deref()` success keeps the target alive only through the caller's current event-loop turn
- **`FinalizationRegistry` cells hold targets weakly, holdings strongly, and unregister tokens weakly**
- **ephemeron containers** such as `WeakMap`, `WeakSet`, and native ephemeron tables use a **fixed-point marking rule**: the value side becomes strongly reachable only after the key is proven strongly reachable
- **weak references are cleared before cleanup callbacks or native finalizers become observable**
- **cleanup callbacks never run on GC worker threads**; they are published onto the registry's home event-loop domain as ordinary runtime jobs with release/acquire ordering
- **native weak persistent handles** use the same reachability contract as JS weak references and may request finalization only through explicit GC-visible records

This decision builds directly on the existing repository architecture:

- `docs/architecture/gc-design.md`: hybrid generational collector, SATB major marking, exact roots, and vThread publication rules
- `docs/architecture/object-model.md`: universal header, sidecars, immutable per-type metadata, and exact tracing descriptors
- `docs/architecture/handle-scope-abi.md`: exact native rooting and persistent-handle registries
- `docs/architecture/vthread-model.md`: event-loop affinity, serialized same-vThread execution, and cross-thread publication ordering

## Goals And Constraints

This design has to satisfy all of these constraints at once:

1. Preserve JavaScript-observable weak-reference behavior without weakening GC correctness.
2. Work with ts4's mostly concurrent SATB old-generation collector and stop-the-world young evacuation.
3. Keep the object-model and metadata ABI explicit enough for AOT code, JIT code, runtime helpers, and tooling.
4. Avoid finalizer execution on collector threads or in arbitrary native contexts.
5. Support native weak handles and host-resource cleanup without allowing hidden object resurrection.

That means ts4 cannot:

- trace weak edges as if they were strong edges
- decide finalization from local object-header bits alone
- expose cleanup ordering that depends on accidental collector-thread timing
- let native code smuggle hidden strong reachability through untracked finalizer state

## Runtime Entities

The exact Rust field layout may change, but the logical entities below are part of the design contract.

### `WeakRefCell`

```rust
#[repr(C)]
struct WeakRefCell {
    target: *mut HeapObject,
    realm_id: RealmId,
}
```

- `target` is a weak edge
- `realm_id` selects the observable realm for `deref()`
- successful `deref()` results are protected by the **calling** event-loop domain's kept-objects buffer until that current turn finishes

### `FinalizationCell`

```rust
#[repr(C)]
struct FinalizationCell {
    target: *mut HeapObject,
    holdings: Value,
    unregister_token: *mut HeapObject,
    registry: *mut FinalizationRegistryObject,
    registration_id: u64,
}
```

- `target` is weak
- `holdings` is strong and remains alive until the cell is either unregistered or queued for cleanup
- `unregister_token` is weak
- `registry` is strong while the cell is live or queued for cleanup
- `registration_id` provides stable diagnostics and deterministic per-registry queue ordering

### `EphemeronEntry`

```rust
#[repr(C)]
struct EphemeronEntry {
    key: *mut HeapObject,
    value: Value,
}
```

- `key` is an ephemeron key edge
- `value` is promoted to strong reachability only if the key becomes strongly reachable during ephemeron fixed-point processing

### `WeakPersistentHandleNode`

```rust
#[repr(C)]
struct WeakPersistentHandleNode {
    base: PersistentHandleNode,
    finalizer: NativeFinalizerCallback,
    finalizer_payload: *mut core::ffi::c_void,
}
```

This extends the persistent-handle registry already defined in `handle-scope-abi.md`:

- `base.slot` is weak when `PersistentHandleFlags::Weak` is set
- `finalizer` is optional and receives only `finalizer_payload`, never the dead managed object
- `PersistentHandleFlags::Weak` and `PersistentHandleFlags::Pinned` are mutually exclusive in the first shipping design

## Strong, Weak, And Ephemeron Edges

ts4 freezes three GC edge classes:

1. **strong edge**
   - traced during ordinary graph walk
   - keeps the referent alive directly
2. **weak edge**
   - never traced strongly
   - cleared or nulled if the referent is not strongly reachable after weak processing
3. **ephemeron edge pair**
   - key is observed during weak processing
   - value becomes strongly reachable only when the key is already strongly reachable

This means weak-reference support is not "just another tracing mode." It is a separate phase layered on top of exact strong tracing.

## `WeakRef` Semantics

`WeakRef` follows the JavaScript rule that the reference is observably weak:

- the `WeakRef` object does **not** keep its target alive
- `deref()` returns the original target object identity if that target is still strongly reachable when observed
- otherwise `deref()` returns `undefined`

To avoid same-turn flapping, ts4 also freezes this kept-object rule:

- if `deref()` returns a target, the runtime pushes that target into the current vThread's **kept-objects buffer**
- everything in the kept-objects buffer is treated as an additional strong root until the current macrotask/timer callback and its microtask drain complete
- after that turn boundary, the kept-object protection expires automatically

This keeps repeated `deref()` calls within one logical event-loop turn stable without turning weak references into hidden long-lived strong references.

## `FinalizationRegistry` Semantics

`FinalizationRegistry` uses one GC-visible cell per registration.

Registration rules:

1. `target` is held weakly.
2. `holdings` is held strongly by the cell.
3. `unregister_token`, when present, is held weakly.
4. `target` and `holdings` may not be the same heap object identity.

Unregistration rule:

- `unregister(token)` removes every not-yet-queued cell in that registry whose live unregister token matches `token`

Cleanup rule:

- when a cell's target is proven unreachable for the current collection domain, the collector clears the weak target edge and moves the cell's `holdings` into the registry's pending-cleanup queue
- the cleanup callback receives `holdings`, never the dead target
- the registry object itself stays alive until its queued cleanup work is either run or discarded because its home event-loop domain has terminated

There is **no promptness guarantee**. Cleanup may be delayed, coalesced, or skipped at process teardown or after fatal runtime corruption.

## Ephemeron Semantics

Ephemeron processing is the correctness rule for `WeakMap`, `WeakSet`, and native tables that behave like key-conditioned reachability.

Examples:

- `WeakMap<K, V>`: key is ephemeron-key, value is ephemeron-value
- `WeakSet<K>`: key is ephemeron-key, value is an internal unit payload
- native side tables: runtime-defined payload activated by key liveness

Processing rule:

1. Ordinary strong marking ignores ephemeron values initially.
2. Each discovered ephemeron whose key is not yet strongly reachable is placed on an ephemeron worklist.
3. When a key becomes strongly reachable, the collector traces the value strongly.
4. If tracing that value reaches more keys, the collector repeats until no new strong objects are discovered.

This fixed-point rule is required because ephemerons can become reachable through chains of other ephemeron values; one pass is not enough.

## Major-Collection Processing Order

During a major SATB cycle, weak processing happens in this order:

1. stop the world and snapshot ordinary roots
2. resume mutators under the SATB barrier
3. mark the strong closure of the root snapshot
4. accumulate weak containers, finalization cells, and ephemeron entries encountered through strong marking
5. run the ephemeron fixed-point loop until no new objects are marked
6. determine which weak targets remain unmarked after strong plus ephemeron closure
7. clear weak references and weak unregister tokens to those dead targets
8. enqueue finalization records and native weak-handle callbacks for dead targets
9. finish remark and sweep/reclaim

Two observability rules are frozen here:

- a target chosen dead in step 6 is never returned by `WeakRef.deref()` after step 7
- cleanup jobs and native finalizers become visible only after step 7, so user code cannot observe a stale weak ref and a queued cleanup for the same target in opposite order

## Minor-Collection Integration

Young-generation collection must obey the same semantics inside the collection domain being evacuated.

Requirements:

- nursery `WeakRef` targets are cleared if they are not reachable from current roots or remembered strong edges
- young finalization cells may queue cleanup if their targets die during minor collection
- old objects that contain young weak targets or young ephemeron keys/values must register in a **weak-container remembered set** when those edges are installed
- weak edges alone do **not** count as remembered strong edges

This does not freeze the exact card-table or slot-buffer geometry; that remains separate allocator/GC follow-on work. It does freeze the semantic requirement that old weak containers with young participants cannot be invisible to a minor cycle.

## Metadata And Object-Model Hooks

Weak processing is explicit metadata, not a hidden collector special case.

Every `TypeMetadata` may optionally point at a companion weak-processing descriptor:

```rust
#[repr(u8)]
enum WeakEdgeKind {
    WeakSlot,
    EphemeronKey,
    EphemeronValue,
    FinalizationTarget,
    FinalizationHoldings,
    WeakUnregisterToken,
}

#[repr(C)]
struct WeakEdgeDescriptor {
    byte_offset: u32,
    kind: WeakEdgeKind,
    pair_index: u16,
}

#[repr(C)]
struct WeakProcessingDescriptor {
    edges: *const WeakEdgeDescriptor,
    edge_count: u16,
    flags: u16,
    finalization_registry_offset: u32,
    finalization_registration_id_offset: u32,
    custom_processor: WeakProcessCallback,
}
```

Frozen rule:

- `TraceDescriptor` remains the exact description of **strong** traceable slots
- `WeakProcessingDescriptor` is the exact description of **non-strong** GC edges and container-specific weak processing
- descriptors that publish finalization pairs must also publish the strong `registry` slot and scalar `registration_id` slot needed to queue cleanup without type-specific hardcoding

Why this matters:

- AOT and JIT code can treat weak containers as ordinary metadata-addressable heap objects
- the backend boundary stays swappable because weak processing is expressed in ts4 runtime metadata, not LLVM-specific GC hooks
- debuggers and heap verifiers can explain why a value stayed alive, died, or queued finalization
- the collector can preserve deterministic per-registry cleanup ordering by sorting queued entries on metadata-addressable `registration_id` values rather than relying on discovery order

Rare per-instance weak bookkeeping may still live in `ObjectSidecar`, but only as an implementation detail under this metadata contract.

## Native Handles And Host-Resource Finalization

The native handle ABI now freezes the weak-handle rules:

- persistent handles with `PersistentHandleFlags::Weak` do **not** keep `slot` alive
- a weak persistent handle is cleared during the same weak-clearing phase as JS `WeakRef`
- if a weak persistent handle has a native finalizer, that callback is queued only after the slot is cleared
- native finalizers receive `finalizer_payload`, not a resurrectable managed object pointer
- a weak handle may be promoted to a strong persistent handle only by an explicit runtime operation performed before the referent dies

Pinned-handle rule:

- `PersistentHandleFlags::Pinned` implies strong reachability
- `PersistentHandleFlags::Weak | PersistentHandleFlags::Pinned` is invalid because a weak edge cannot also require relocation prohibition for a dead or dying object

For JS wrappers around external resources, the wrapper object may register a native finalizer token through metadata or a sidecar record, but the cleanup path must still be GC-visible and must not smuggle hidden strong references back into the heap.

## Cleanup Scheduling And vThread Affinity

Cleanup callbacks are normal runtime work items, not collector-thread callbacks.

Each `FinalizationRegistry` is bound at construction to:

- a **home realm**
- a **home event-loop domain** (main thread or one specific vThread)

When cleanup becomes pending:

- the collector publishes a cleanup job to that home domain with release ordering
- the destination event loop observes it with acquire ordering
- the callback runs serialized with other work on that same domain, just like any other macrotask source

Turn-order rule:

- cleanup jobs run only after the current callback and its microtask drain complete
- they are not inserted into the middle of an already-running callback or microtask drain

Termination rule:

- if the registry's home event-loop domain has already terminated, pending cleanup callbacks for that registry may be dropped

This preserves vThread serialization and keeps finalization best-effort rather than pretending it is a guaranteed delivery channel.

## Resurrection And Observability

ts4 freezes these resurrection rules:

1. Clearing weak refs happens before cleanup becomes observable.
2. JS cleanup callbacks never receive the dead target object.
3. Native finalizers never receive a raw managed pointer that can be re-published as a live heap reference.
4. If user code or native code still holds an independent strong reference, the object was not dead and no weak clearing/finalization occurs.

This means ts4 supports **ordinary resurrection only through pre-existing strong reachability**, not through the cleanup mechanism itself.

## Diagnostics And Verification Consequences

Weak processing must be visible to tooling and validation:

- heap verifiers need to distinguish strong edges, weak edges, and ephemeron pairs explicitly
- GC traces should report cleared weak refs, queued cleanup counts, ephemeron fixed-point iterations, and native weak-handle callbacks
- conformance tests need to cover same-turn `WeakRef.deref()` stability, unregister behavior, ephemeron reachability chains, and cleanup scheduling onto the correct event-loop domain

## Follow-On Work

This document freezes the semantics, but implementation and tuning work still remains:

- remembered-set/card-table geometry for weak-container tracking
- integrating the first Rust `WeakRef` / `FinalizationRegistry` / `WeakMap` / `WeakSet` runtime layouts with the future GC allocator and JS built-in construction paths
- exact cleanup-job queue budgets, batching heuristics, and telemetry
- conformance and stress suites for weak references, ephemerons, and hostile concurrent publication

The public addon APIs layered on top of weak persistent handles and native finalizer payloads are now frozen in `docs/architecture/addon-abi.md`.
