# Native Handle-Scope ABI

## Decision Summary

ts4 will use an explicit native handle-rooting ABI instead of conservative scanning for arbitrary native frames.

The first-shipping handle contract is:

- every thread that may touch managed objects owns a `RuntimeThreadState`
- local handles live in a **thread-owned segmented handle arena** and are valid only while their `HandleScope` is active
- every native helper frame or foreign callback that may allocate, safepoint, block, or re-enter ts4 must link a `NativeFrameRecord` and enter a `HandleScope`
- any managed reference that lives across a safepoint, blocking transition, or nested helper call must live in a local handle or persistent handle slot rather than only in raw Rust locals
- cross-scope, cross-thread, and async native lifetimes use **persistent handles**, not escaped local slots
- raw object-body pointers are valid only inside a no-safepoint region or while protected by an explicit **pin request**
- AOT code, JIT code, runtime helper stubs, and foreign callbacks all obey this one logical ABI

This design preserves the exact root model already chosen in `gc-design.md`, keeps the backend boundary swappable, and gives addons/runtime helpers one debuggable rule for native interaction with the managed heap.

## Goals And Constraints

The handle ABI has to satisfy all of these constraints at once:

1. The collector stays precise even when Rust helper frames are on the stack.
2. AOT code, JIT code, and native helper code share one rooting discipline.
3. vThreads and foreign callbacks can publish work without smuggling raw stack addresses across threads.
4. Helper calls stay cheap enough for allocation slow paths, barriers, and runtime dispatch.
5. The design leaves room for a future stable addon API without freezing the entire external surface today.

That means ts4 cannot rely on conservative stack scanning for correctness, cannot let raw `Value` or heap-object pointers survive arbitrary safepoints in native code, and cannot make handle validity depend on LLVM-specific frame metadata.

## Runtime Entities

The exact Rust field layout may change, but the logical fields below are part of the ABI contract.

### `RuntimeThreadState`

Every mutator thread or foreign thread attached to ts4 has one runtime thread record:

```rust
#[repr(C)]
struct HandleArenaCursor {
    segment: *mut HandleSegment,
    index: u32,
}

#[repr(C)]
struct RuntimeThreadState {
    native_frame_top: *mut NativeFrameRecord,
    handle_scope_top: *mut HandleScope,
    handle_cursor: HandleArenaCursor,
    persistent_handles: *mut PersistentHandleSet,
    state_flags: u32,
    attached_realm_id: u32,
}
```

`RuntimeThreadState` is the collector-visible entry point for native frames:

- `native_frame_top` links the current native-helper / foreign-callback stack
- `handle_scope_top` identifies the active local-handle scopes
- `handle_cursor` points at the next free local-handle slot
- `persistent_handles` is the GC-visible registry for long-lived native roots

### Local Handle Arena

Local handles do **not** allocate per handle. They allocate out of a per-thread segmented arena:

```rust
#[repr(C)]
struct HandleSegment {
    prev: *mut HandleSegment,
    next: *mut HandleSegment,
    capacity: u32,
    reserved: u32,
    slots: [Value; 0], // 16-byte-aligned tail allocation
}
```

Each local handle is conceptually a pointer to one `Value` slot inside the current thread's arena. The slot, not the Rust local binding that points to it, is the GC root.

### `HandleScope`

Every safepoint-capable native frame owns a linked handle scope:

```rust
#[repr(u16)]
enum HandleScopeFlags {
    None = 0,
    ForeignEntry = 1 << 0,
    EscapedValue = 1 << 1,
    AllowsPinning = 1 << 2,
}

#[repr(C)]
struct HandleScope {
    owner: *mut RuntimeThreadState,
    parent: *mut HandleScope,
    frame: *mut NativeFrameRecord,
    base: HandleArenaCursor,
    flags: u16,
    depth: u16,
}
```

On scope entry, `base` snapshots the thread's current arena cursor. On scope exit, the cursor rewinds to `base`, instantly invalidating every local handle created in that scope and its children unless the value was explicitly promoted elsewhere.

### `NativeFrameRecord`

```rust
#[repr(u16)]
enum NativeFrameKind {
    RuntimeHelper,
    ForeignCallback,
    NativeSafeRegion,
}

#[repr(C)]
struct NativeFrameRecord {
    parent: *mut NativeFrameRecord,
    scope: *mut HandleScope,
    helper_id: u32,
    kind: u16,
    state_flags: u16,
    return_pc_cookie: *const core::ffi::c_void,
}
```

`NativeFrameRecord` gives diagnostics, the safepoint handshake, and crash tooling a uniform description of native frames that lack stack maps.

### Persistent Handles

Long-lived native references use a separate GC-visible registry:

```rust
#[repr(u32)]
enum PersistentHandleFlags {
    None = 0,
    Weak = 1 << 0,
    Pinned = 1 << 1,
}

#[repr(C)]
struct PersistentHandleNode {
    next: *mut PersistentHandleNode,
    slot: Value,
    flags: u32,
    owner_realm_id: u32,
}
```

Persistent handles are required whenever a managed reference survives:

- the lifetime of a local `HandleScope`
- publication to another thread or callback registration
- storage inside addon-owned/native-owned data structures

Weak persistent handles, native finalizer payload rules, and ephemeron interaction are now frozen in `docs/architecture/weak-references.md`.

## Handle Classes And Lifetime Rules

ts4 freezes four handle classes:

1. **Local handle**
   - allocated in the current `HandleScope`
   - thread-affine
   - invalid when the scope unwinds
2. **Promoted handle**
   - created by copying a local handle's `Value` into a parent scope slot
   - still thread-affine and still bounded by the parent scope's lifetime
3. **Persistent handle**
   - allocated in `PersistentHandleSet`
   - visible to GC independent of native stack shape
   - required for async/native-owned/cross-thread lifetimes
4. **Pinned handle**
   - a persistent handle with relocation prohibition attached
   - required before native code may retain a raw object-body address across a safepoint or callback return

Two hard rules follow:

- a local handle slot address is never itself a publishable value; only the underlying `Value` may be copied into a heap object, queue record, or persistent handle
- raw `HeapObject*` / raw object-body pointers may not outlive a no-safepoint region unless backed by a pin request

## Managed-To-Native Helper ABI

### Logical Call Shape

Every generated call from managed code into a safepoint-capable helper obeys this logical ABI:

1. The caller already has `RuntimeThreadState*` in a dedicated runtime context register or spill slot.
2. Before the helper call, generated code links a `NativeFrameRecord` onto `thread.native_frame_top`.
3. The caller enters a `HandleScope`, linking it onto `thread.handle_scope_top`.
4. The helper receives `RuntimeThreadState*` as its first logical argument, followed by helper-specific arguments in the ordinary machine calling convention.
5. On return, the caller unlinks the scope/frame and rewinds the local-handle arena cursor.

The swappable backend boundary is preserved because this contract is expressed in ts4 runtime terms, not in LLVM-specific frame-lowering details.

### Helper Categories

ts4 distinguishes two native-helper categories:

1. **No-safepoint helpers**
   - may inspect raw incoming `Value` arguments directly
   - may not allocate, block, poll for safepoints, call safepoint-capable helpers, or store managed references anywhere that survives the call
   - do not require a fresh `HandleScope` if the caller proves the call is no-safepoint
2. **Safepoint-capable helpers**
   - must run with an active `NativeFrameRecord` and `HandleScope`
   - must copy every managed reference that remains live across allocation, blocking, nested helper calls, or callback publication into handle slots first

This means "I only used a raw `Value` local in Rust" is not a correctness argument once a helper can safepoint.

### Result Passing

Helpers may return scalar data or a `Value` directly, but the returned managed value must be fully initialized before the helper unwinds its scope/frame. If a helper needs to keep the result alive across nested safepoints before return, it must root that result in a local handle first.

## Foreign Callback And Thread Attachment ABI

### Entering From Native Code

Foreign code may not touch managed objects until it has:

1. an attached `RuntimeThreadState`
2. a linked `NativeFrameRecord` with kind `NativeFrameKind::ForeignCallback`
3. an active root `HandleScope`

There are two entry cases:

1. **Callback on an already-attached ts4-owned thread**
   - push `NativeFrameRecord`
   - enter `HandleScope`
   - operate normally under the existing thread state
2. **Callback on an external thread**
   - call an explicit attach API to create or borrow `RuntimeThreadState`
   - join the safepoint/handshake protocol before touching managed objects
   - push `NativeFrameRecord`
   - enter `HandleScope`

Detaching an external thread is only legal once its handle-scope stack is empty and it has no outstanding thread-affine state.

### Native Safe Regions

Native code that blocks in foreign code or waits on external resources must transition its current `NativeFrameRecord` to `NativeFrameKind::NativeSafeRegion`.

Entering a native-safe region requires:

- no raw managed references left live outside handle slots or persistent handles
- any raw object-body pointer either discarded or protected by a pin
- the thread state left in a form the collector can scan without inspecting arbitrary native frames

This allows stop-the-world handshakes and concurrent marking to treat blocked native code as precise and quiescent rather than conservatively opaque.

## GC Scanning And Safepoint Contract

The collector discovers native-frame roots by walking runtime data structures, not by guessing through native stacks.

For each attached thread, the collector scans:

1. every live slot in active local-handle ranges described by `handle_scope_top` and `handle_cursor`
2. the thread's `persistent_handles`
3. any thread-state singleton roots such as pending exception/result slots
4. GC-visible queue/timer/callback records already required by `gc-design.md`

The collector does **not** need arbitrary helper-frame locals to be conservative roots. If a native helper fails to place a live managed reference in a handle before safepointing, that is a runtime bug.

Publication rules:

- publishing a persistent handle or a native-owned callback registration to another thread is a release operation
- observing or consuming it on the destination thread is an acquire operation
- local handle slot addresses are never shared across vThreads

## Native Interop Boundary

This document freezes the rooting boundary for native interop, but it does **not** yet freeze the whole addon API surface.

The contract that is now fixed is:

- runtime-internal helpers may use Rust RAII guards over `HandleScope`, but the underlying ABI is the thread-state / frame-record / handle-slot model above
- external/native-addon APIs must expose **opaque** local/persistent/pinned handle types rather than raw pointers into ts4 heap layouts
- addons that need stable object-body addresses must request a pinned handle instead of assuming old-generation non-movement is sufficient forever
- async callbacks registered by addons must retain managed references through persistent handles or heap-owned callback records, never through borrowed local handles

The public addon surface, versioning strategy, and external buffer/resource ownership rules layered on top of this rooting boundary are now frozen in `docs/architecture/addon-abi.md`.

## Consequences For Adjacent Subsystems

This handle ABI constrains nearby design work:

1. **GC:** native rooting is exact only through handle slots and persistent-handle registries.
2. **Object model:** raw object pointers are not a stable foreign ABI; metadata and body layout stay ts4-owned.
3. **Dynamic code:** JIT helpers and AOT helpers call through one rooting contract.
4. **vThreads:** native publications across thread queues copy `Value`s into heap-visible records; they do not transfer stack-local handle addresses.
5. **Node/addons:** stable-address use sites must become explicit pin consumers, making pin pressure observable in telemetry.

## Follow-On Work

This document closes the handle-rooting ABI, and the repository now includes a runtime implementation under `runtime/gc/handle_scope.rs`, focused tests at `tests/gc/handle_scope.rs` runnable through `cargo run --bin ts4 -- test gc_handle_scope`, and a stress harness at `benchmarks/gc/handle_scope_proto.rs` runnable through `scripts/run-handle-scope-prototype.rs`. Together they exercise segmented local-handle arenas, scope rewind, parent-scope promotion, persistent handles, pin requests, exact root scanning, managed-helper and foreign-callback adapter entry/exit, raw-reference safepoint verification, native-safe transitions, and external-thread detach checks.

The remaining work is production hardening and compiler/runtime wiring:

- backend/codegen lowering that targets the shared runtime helper/callback entry helpers rather than open-coding frame/scope linkage
- pin admission thresholds and reclamation policy
- broader debug-only verifier coverage for future generated helper stubs and addon shims

Those are follow-ons on top of a frozen native-rooting contract rather than reasons to leave Rust helper frames or foreign callbacks underspecified.
