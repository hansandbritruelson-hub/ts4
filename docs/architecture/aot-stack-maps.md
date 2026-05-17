# AOT Stack Maps And Safepoint ABI

## Decision Summary

ts4 will use a **ts4-owned exact AOT stack-map format** for compiled JS/TS code.

The first-shipping contract is:

- every safepoint-capable AOT frame publishes one exact **safepoint record** keyed by code range and safepoint ID
- every record enumerates only locations that may hold traceable managed references at that safepoint, normalized into ts4 location kinds rather than backend-private metadata
- the same root classification applies across AOT stack maps, JIT stack maps, object tracing descriptors, and native handle scopes
- raw interior pointers into movable managed objects may **not** survive safepoints unless the owning object is pinned and the raw pointer can be revalidated from a separately rooted owner
- AOT images publish stack maps, code-range tables, and unwind linkage before entrypoints become callable, and retire them by epoch rather than immediate teardown

This keeps the GC precise, keeps the LLVM backend replaceable, and gives the runtime one durable contract for stack walking, safepoint scanning, and crash/debug metadata linkage.

## Goals And Constraints

The AOT stack-map design has to satisfy all of these constraints at once:

1. Match the exact root model already frozen in `docs/architecture/gc-design.md`.
2. Stay backend-agnostic even though LLVM is the first shipping backend.
3. Work with the existing object model, `Value` ABI, closure environments, and handle-scope ABI.
4. Avoid a separate "debugger locals" or deoptimization metadata system masquerading as GC metadata.
5. Support vThreads, safepoint handshakes, and parked-thread scanning without conservative fallback.
6. Leave room for future optimized lowering without forcing a rewrite of the published runtime schema.

That means ts4 cannot let AOT code depend on backend-private stack-frame accidents, cannot trace arbitrary spill slots conservatively, and cannot allow raw object-body pointers to stay live across safepoints without an explicit ownership rule.

## Runtime Entities

The exact field packing may change, but the logical entities below are part of the contract.

### `StackMapLocation`

```rust
#[repr(u8)]
enum StackMapLocationKind {
    CfaOffset,
    FrameBaseOffset,
    Register,
}

#[repr(u8)]
enum StackMapRootKind {
    TaggedValue,
    HeapObject,
    EnvironmentObject,
    FrameHandleValue,
}

#[repr(C)]
struct StackMapLocation {
    location_kind: StackMapLocationKind,
    root_kind: StackMapRootKind,
    register_id: u16,
    offset_or_index: i32,
    flags: u32,
}
```

Logical meaning:

- `location_kind` identifies whether the root lives at an offset from the canonical frame address (CFA), an offset from an explicit frame base, or in a machine register
- `root_kind` identifies how the scanner interprets the location's contents
- `register_id` uses a ts4-owned logical register numbering, not a raw LLVM-internal enum
- `offset_or_index` is the displacement from CFA/frame base or an auxiliary slot index
- `flags` carries properties such as callee-saved, spilled-from-register, or debug-only expansion room

### `SafepointRecord`

```rust
#[repr(C)]
struct SafepointRecord {
    safepoint_id: u32,
    frame_size: u32,
    code_offset: u32,
    root_count: u16,
    callee_saved_root_mask: u16,
    roots: *const StackMapLocation,
}
```

Each record describes one precise collector-visible execution state in one compiled function:

- `safepoint_id`: stable per-function safepoint identity used by diagnostics and verifier output
- `frame_size`: stack-frame extent needed to interpret CFA-relative slots
- `code_offset`: image-relative PC offset for the safepoint continuation or poll site
- `root_count`: number of exact root locations in `roots`
- `callee_saved_root_mask`: summary of callee-saved registers that may hold roots at this site

### `AotCodeRangeRecord`

```rust
#[repr(C)]
struct AotCodeRangeRecord {
    function_id: u32,
    begin_offset: u32,
    end_offset: u32,
    unwind_record_id: u32,
    first_safepoint_index: u32,
    safepoint_count: u32,
}
```

This ties executable code ranges to safepoint records, unwind metadata, and the owning function identity already required by `docs/architecture/object-model.md`.

### `PublishedAotImage`

```rust
#[repr(C)]
struct PublishedAotImage {
    image_id: u64,
    abi_version: u32,
    metadata_layout_version: u32,
    ir_compatibility_version: u32,
    code_epoch: u32,
    code_ranges: *const AotCodeRangeRecord,
    safepoints: *const SafepointRecord,
    debug_records: *const CodeDebugRecord,
    unwind_image: *const core::ffi::c_void,
}
```

The runtime registry publishes one image record per loadable AOT code image. `abi_version` freezes the stack-map wire format itself, while `metadata_layout_version` and `ir_compatibility_version` let the runtime reject code compiled against incompatible object-layout or compiler-lowering contracts before publication. Stack maps live in the allocator's code-lifetime metadata arena described in `docs/architecture/allocator-design.md`, not in the GC heap.

Compiler-emitted stack-map artifacts now also carry a serialized debug-record trailer for offline object/JIT consumers plus a serialized unwind-image trailer for offline crash decoders. The debug trailer stores one normalized debug record per published function, its line-table locations, per-location logical inline-frame chains, and a compact UTF-8 string table for function/source names so emitted artifacts can round-trip debugger and crash-symbolization metadata without requiring an already-live runtime registry image. Each debug location may therefore describe both the containing compiled function and an overriding logical leaf frame plus its inline callers, which lets emitted and installed images symbolize inlined PCs without inventing a separate deoptimization metadata path. The unwind trailer stores the compiler-owned per-range CFA, return-address, and preserved-register recovery rules already used by live `OwnedPublishedAotImage` values, so installed and offline consumers share one normalized unwind schema.

## Exact Root Taxonomy

Only four AOT root kinds are part of the first shipping stack-map contract.

### 1. `kTaggedValue`

The location contains a normal ts4 `Value`.

Scanning rule:

- load the `Value`
- trace it only if its tag class is a heap reference

This is the common case for generic locals, spills, arguments, and temporaries in erased JS/TS code.

### 2. `kHeapObject`

The location contains a direct pointer to a known heap object family rather than a tagged `Value`.

Typical examples:

- internal runtime fast-path temporaries that hold `HeapObject*`
- metadata-addressable helper operands that are already proven heap references

Scanning rule:

- treat the location as an exact heap-object edge without tag decoding

### 3. `kEnvironmentObject`

The location contains a pointer to a closure or eval environment object.

This remains a distinct logical root kind even though environment records are ordinary heap objects, because environment visibility is central to direct `eval`, closure capture, async suspension, and cross-vThread publication.

Scanning rule:

- trace as an exact heap-object edge
- debugger/tooling may additionally correlate the slot with environment-shape metadata

### 4. `kFrameHandleValue`

The location contains a frame-resident value slot that the compiler/runtime explicitly treats as a handle-like root during a managed-to-helper transition.

This exists for compiled-frame lowering convenience only. It does **not** replace the segmented native handle arena in `docs/architecture/handle-scope-abi.md`, and it does **not** make raw addresses of native handle slots part of the managed stack-map ABI.

Scanning rule:

- treat the slot contents as a tagged `Value`
- do not trace the slot's address as a root

### Excluded From Stack Maps

The following are **not** traceable AOT stack-map roots:

- unboxed integers, floats, booleans, and other non-reference scalars
- metadata pointers, code pointers, and unwind pointers
- raw addresses into typed-array backing stores, string bodies, or object interiors
- raw native handles stored outside the current compiled frame
- values reachable only through `RuntimeThreadState`, persistent handles, queue nodes, timer records, or other runtime structures already covered by separate GC rules

This matches the object-model rule that exact stack maps and exact tracing descriptors share one root classification: only heap-reference-bearing locations are traced.

## Frame-State And Register Rules

### Canonical Frame Address

The scanner reasons about frames through a **canonical frame address (CFA)** view rather than through a backend-specific prologue shape.

Required rule:

- every AOT safepoint record must be interpretable from CFA-relative or explicit frame-base-relative offsets plus the machine register set captured by the thread handshake

This keeps the published schema stable even if the backend omits frame pointers or changes spill layout internally.

### Register Liveness Across Safepoints

At every safepoint:

- every live managed reference in a general-purpose register must appear as a `kRegister` location
- any reference live across a safepoint-capable call must either remain in a recorded callee-saved register or be spilled to a recorded stack slot before the call
- caller-saved registers may not silently carry live managed references across a safepoint-capable call unless the backend proves the safepoint cannot observe them

This is one of the reasons safepoints are explicit lowering artifacts rather than backend accidents.

### No Derived Pointers Across Safepoints

The first shipping rule is intentionally strict:

> AOT code may not keep a raw interior pointer into a movable managed object live across a safepoint.

Examples that must follow this rule:

- pointer into an array element payload
- pointer into a string's character storage
- pointer into a typed-array or DataView managed backing store
- pointer to a field inside an object body

Allowed cases:

1. the pointer is used entirely inside a no-safepoint helper or basic-block region
2. the owner object is separately rooted and the raw pointer is recomputed after resuming from the safepoint
3. the referenced storage is native/external and obeys a separate lifetime contract rather than GC relocation rules
4. the owner object is explicitly pinned under a contract that already permits stable raw access

This rule keeps the first AOT stack-map ABI precise without forcing immediate derived-pointer relocation machinery.

### No Deopt-Only Liveness Inflation

The first shipping AOT maps are for **GC precision**, not whole-program deoptimization or source-level variable reconstruction.

That means:

- source variables that are dead for GC at a safepoint do not need to appear just for a future deopt story
- optional debugger enrichment may layer on additional metadata later, but the GC root map remains exact and minimal

## Safepoint Placement And Polling

AOT code uses the same high-level safepoint placement rules already frozen in `docs/architecture/gc-design.md`, but the AOT contract adds the exact record requirement.

Required AOT safepoint classes:

1. **allocation safepoints**
   - allocation slow paths
   - slow allocation helpers
2. **loop safepoints**
   - loop backedges
   - explicit long-running basic-block polls when no natural backedge/call poll exists
3. **helper-call safepoints**
   - before or at the continuation of any helper that may allocate, block, transition to native-safe state, or enter the collector handshake
4. **async suspension safepoints**
   - boundaries where a continuation object is materialized and the current activation may stop being represented as an ordinary running frame

No-safepoint helpers remain legal, but they must obey the no-safepoint restrictions from `docs/architecture/handle-scope-abi.md`.

### Call-Site Convention

For safepoint-capable helper calls, the record describes the caller continuation state rather than an arbitrary internal backend state.

Operationally:

- the return address into the caller identifies the safepoint record
- the helper's own managed references are covered by the native handle-scope ABI, not by pretending the helper frame has an AOT stack map

This cleanly composes compiled-frame scanning with native-frame scanning.

## Async Suspension, Continuations, And Parked Threads

Async suspension changes where the roots live.

Rules:

- once an async/generator activation is suspended into a heap continuation object, its live state is traced through that object's metadata, not through a dormant AOT frame
- parked or blocked vThreads must publish enough machine state to identify their current managed frame or else transition to a native-safe region with roots already moved into runtime-visible structures
- the collector never guesses whether a dormant task still owns stack roots; the ownership state must be explicit

This matches the vThread model's requirement that parked threads and queued work remain precisely root-visible.

## AOT Image Format And Publication

The backend may use LLVM stack-map/statepoint machinery internally, but the runtime-facing artifact is a **ts4-owned normalized image**.

Required publication pipeline:

1. compile/lower the function with explicit safepoint IDs and root-liveness sets
2. produce backend-private metadata as needed for the first backend
3. normalize that metadata into `PublishedAotImage` plus ts4 `AotCodeRangeRecord` and `SafepointRecord` tables
4. allocate those tables in the code-lifetime metadata arena
5. publish the metadata image with release ordering
6. only then publish function entrypoints into module tables, dispatch metadata, or other callable runtime structures

Two hard rules follow:

- a code pointer is never externally callable before its stack-map image is registered
- image teardown is epoch-based: code invalidation may happen first, but the image is reclaimed only after no stack walker, profiler, debugger, or live frame can still reference it

## Runtime Lookup And Scanning

At a collector handshake or stop-the-world phase, each managed thread publishes:

- current PC
- stack pointer / CFA basis
- preserved register set required by the calling convention
- current runtime state flags (managed, native-safe, blocked, shutting down, and so on)

The collector then:

1. finds the owning `PublishedAotImage` by PC range
2. resolves the `AotCodeRangeRecord`
3. finds the active `SafepointRecord`
4. traces the exact locations listed there
5. separately scans native handle scopes, persistent handles, TLS/global roots, and GC-visible runtime queues

If the thread is currently inside a native helper frame that has transitioned to native-safe state, the collector scans the handle data structures instead of trying to decode arbitrary native frame contents.

## Backend Boundary And LLVM Integration

LLVM is the first backend, but the stack-map ABI is not defined in LLVM terms.

The swappable boundary requires:

- ts4 IR/lowering owns the notion of safepoint ID and root-liveness set
- the LLVM adapter may use statepoints, stackmap intrinsics, or another suitable lowering strategy internally
- whatever the backend emits must be normalized into the ts4-owned `PublishedAotImage` schema before runtime publication
- a future non-LLVM backend must produce the same logical schema, not a parallel runtime root model

This keeps "replace LLVM later if measurements justify it" compatible with the GC and metadata contracts already frozen elsewhere in the repository.

## Tooling, Debugging, And Crash Consequences

The AOT stack-map image intentionally lines up with existing tooling-oriented metadata rules:

- `function_id`, code ranges, and unwind linkage connect stack maps to the serialized metadata image described in `docs/architecture/object-model.md`
- crash and profiler tooling can name code ranges without reverse-engineering backend-private record layouts
- verifier and debug modes can dump safepoint IDs, exact root locations, and publication epochs without needing LLVM-specific symbol decoding

This is part of the broader rule that ts4 must own its metadata schema even when LLVM emits the first machine code.

## Follow-On Work

This document freezes the AOT stack-map contract. The follow-on work is implementation, not another round of ABI ambiguity:

The repository now includes:

- a reusable runtime component at `runtime/gc/aot_stack_map_registry.rs`
- focused validation at `tests/gc/aot_stack_map_registry.rs`, runnable through `cargo run --bin ts4 -- test gc_aot_stack_map_registry`
- a prototype/stress driver at `benchmarks/gc/aot_stack_map_registry_proto.rs`, runnable through `scripts/run-aot-stack-map-prototype.rs`
- a ts4-owned emitted-image path that serializes normalized code-range/safepoint/root tables into versioned stack-map sections and decodes them back into `PublishedAotImage` before registry publication

Together those artifacts normalize synthetic `PublishedAotImage` data, emit and verify the ts4-owned section image, reject illegal derived-pointer roots, and exercise registry lookup plus epoch-based retirement without pretending the full compiler/runtime path already exists.

- lower explicit safepoint/root sets from ts4 IR into backend records
- wire the future backend adapter to emit the shared ts4-owned AOT stack-map sections directly from real lowering rather than synthetic specs
- add verifier tests that round-trip synthetic safepoint records and reject illegal derived-pointer-across-safepoint cases

Those are now concrete implementation slices on top of a written contract rather than reasons to leave AOT rooting underspecified.
