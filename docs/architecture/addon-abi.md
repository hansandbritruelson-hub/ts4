# Addon API Surface, Versioning, And External Resource Ownership

## Decision Summary

ts4's first-shipping addon contract is layered on top of the internal handle-scope ABI rather than bypassing it.

The frozen high-level contract is:

- addons interact with managed values through **opaque environment and handle types**, never raw heap-object or object-body pointers
- the public surface is organized into stable families: environment/scope management, value construction and inspection, property/call helpers, persistent and pinned lifetime control, async-resource registration, and external resource wrapping
- addon compatibility uses **explicit ABI negotiation**: major version, minor version, and feature bits
- external resources, external strings, and external buffers live behind **GC-visible resource records** with explicit ownership modes instead of ad hoc native side tables
- stable-address access to managed storage requires either a **pinned handle** or an **external backing store**; old-generation non-movement is not itself a foreign ABI guarantee
- addon-created async callbacks run on explicit event-loop domains and preserve async-context rules through the same snapshot model used elsewhere in the runtime

This now also freezes the first concrete byte-level **bootstrap C ABI v1** for scope management, persistent/pinned handles, async-resource capture, version negotiation, last-error reporting, additive tagged-value construction/inspection helpers, registered foreign-call adapters, sidecar-backed object/property helpers, direct managed-call helpers, and external-resource wrapper construction/readback, while still leaving the eventual N-API bridge plus broader exception, typed-buffer, and string/symbol helper inventory as later additive work.

## Goals And Constraints

This contract has to satisfy all of these constraints at once:

1. Compose with the exact handle-scope ABI from `docs/architecture/handle-scope-abi.md`.
2. Preserve the shared-heap, shared-reference vThread model from `docs/architecture/vthread-model.md`.
3. Preserve GC correctness for persistent handles, weak handles, pins, and external resources under `docs/architecture/gc-design.md` and `docs/architecture/weak-references.md`.
4. Support Node-style native addons and host resources without turning ts4 heap layouts into a public forever-ABI.
5. Leave the backend boundary swappable: no addon contract may depend on LLVM-specific frame or codegen accidents.

That means ts4 cannot:

- expose `TypeMetadata*`, object-header words, inline field offsets, or raw heap addresses as ordinary addon API values
- let borrowed local handles escape their `HandleScope`
- let external-buffer cleanup or async callback delivery happen on arbitrary GC worker threads
- make addon compatibility hinge on guessing runtime capabilities from struct layout accidents

## Runtime Entities

The bootstrap C ABI uses the size-tagged and opaque-wrapper entities below:

```rust
#[repr(u16)]
enum AddonOwnershipMode {
    RuntimeOwnedCopy,
    AddonOwnedExternal,
    SharedRefCounted,
}

#[repr(C)]
struct Ts4AddonVersion {
    major: u16,
    minor: u16,
    feature_bits: u64,
}

#[repr(C)]
struct Ts4Env {
    thread: *mut RuntimeThreadState,
    realm_id: u32,
    home_domain_id: u32,
    negotiated_version: *const Ts4AddonVersion,
    opaque_state: *mut core::ffi::c_void, // runtime-private env state
}

#[repr(C)]
struct Ts4LocalHandle {
    opaque_slot: *mut core::ffi::c_void,
}

#[repr(C)]
struct Ts4PersistentHandle {
    opaque_node: *mut core::ffi::c_void,
}

#[repr(C)]
struct Ts4PinnedHandle {
    opaque_node: *mut core::ffi::c_void,
    pin_cookie: u64,
}

#[repr(C)]
struct Ts4AsyncResource {
    async_id: u64,
    trigger_async_id: u64,
    home_domain_id: u32,
    opaque_snapshot: *mut core::ffi::c_void,
}

#[repr(C)]
struct Ts4ExternalResourceRecord {
    payload: *mut core::ffi::c_void,
    ownership: AddonOwnershipMode,
    flags: u32,
    finalizer: NativeFinalizerCallback,
}
```

Logical meaning:

- `Ts4Env` is the addon's thread- and realm-bound execution context
- `Ts4LocalHandle` is scoped and thread-affine
- `Ts4PersistentHandle` is the long-lived cross-safepoint / cross-callback root
- `Ts4PinnedHandle` is the only stable-address token for managed storage
- `Ts4AsyncResource` carries async-context and callback-domain identity
- `Ts4ExternalResourceRecord` is the GC-visible ownership descriptor for native payloads

## Public Surface Families

This document now freezes both the high-level families and the first exported bootstrap symbol set.

### Exported Bootstrap Symbols

The current byte-level addon entrypoints are:

1. `ts4_addon_negotiate(request, out)`  
   - validates the caller's version range plus required/optional feature bits  
   - returns `Ts4NegotiatedAddonApi { version, api }` on success
2. `ts4_addon_last_error_message()`  
   - returns the thread-local diagnostic string for the most recent failed addon ABI call

`Ts4NegotiatedAddonApi.api` currently points at `Ts4AddonApiV1`, a versioned function table whose `size` field allows later additive tail growth. The bootstrap v1 table includes:

- env teardown
- handle-scope open/close
- local-handle create/read/destroy
- local-to-parent and local-to-persistent promotion
- persistent-handle weaken/read/destroy
- pin acquire/release
- async-resource create/run/destroy
- tagged-value classification plus SMI/singleton construction and SMI decode helpers
- registered foreign-call helpers for invoking runtime-registered native entrypoints without inventing a second call ABI
- sidecar-backed plain-object creation plus property get/set/delete helpers
- direct managed-function call helpers for the shared runtime-managed call-adapter path
- external-resource wrapper construction plus record readback for copied or addon-owned payloads

The bootstrap table still intentionally stops short of exception helpers, managed constructor helpers, typed-buffer construction, and string/symbol helper families. Those remain additive follow-on work on top of the now-concrete ABI.

### 1. Environment And Scope Management

The addon surface must provide:

- addon initialization and teardown against a `Ts4Env`
- nested local-handle scope entry and exit
- promotion from local handle to persistent handle
- persistent-handle release, weakening, and pin acquisition/release
- foreign-thread attach/detach helpers that join the runtime handshake before touching managed values

### 2. Value Construction And Inspection

The stable logical surface includes helpers for:

- primitives, strings, symbols, and object/function references
- arrays, typed arrays, `DataView`, and `ArrayBuffer`/`SharedArrayBuffer` values when the negotiated feature set includes them
- property get/set/define/delete operations
- function call, constructor call, and promise/callback settlement helpers
- exception creation, throw, pending-exception query, and result propagation

This freezes the semantic categories, not the final function naming scheme.

### 3. Lifetime Control

Frozen lifetime rules:

1. Local handles are valid only inside the active native `HandleScope`.
2. Any addon-visible reference that survives a callback return, safepoint, async wait, or cross-thread handoff must be promoted to a persistent handle first.
3. Stable object-body or backing-store addresses require a pinned handle or an external backing-store API; ordinary strong handles are not enough.
4. Weak persistent handles and native finalizers obey the same weak-processing order already frozen in `docs/architecture/weak-references.md`.

### 4. Async-Resource And Callback Registration

Addons need an explicit async-resource API surface for:

- creating callback resources that participate in AsyncLocalStorage / `async_hooks`
- targeting callbacks at a chosen home event-loop domain
- publishing completion or readiness callbacks from foreign/native work
- cancelling or closing a resource so `destroy` semantics become observable exactly once

### 5. External Resource Wrapping

The addon surface must include explicit constructors or factories for:

- wrapper objects around native payloads
- external strings backed by immutable host memory
- external `ArrayBuffer` / typed-array backing stores
- host-resource finalizer records and close hooks

These wrappers are not "just `void*` fields in heap objects." They are GC-visible resources owned through metadata and sidecar records.

The current bootstrap helpers now materialize those wrappers as real addon-managed heap objects with lazily published `ObjectSidecar` state: late-added properties live in the sidecar's expando dictionary slot, while external payload ownership records live in `ObjectSidecar.external_resources`.

## Versioning And Feature Negotiation

Addon compatibility is explicit.

### Negotiation Rules

1. Every addon declares:
   - minimum supported ABI version
   - maximum tested ABI version
   - required feature bits
   - optional feature bits
2. The runtime either:
   - returns one negotiated version and feature set, or
   - rejects addon loading before user code can call into it
3. Major-version changes may remove or redefine semantics.
4. Minor-version changes are additive only.
5. Optional features are discovered through negotiated feature bits, not by probing raw struct sizes or null function pointers.

The concrete bootstrap negotiation path is now:

```rust
#[repr(C)]
struct Ts4AddonApiRequest {
    min_version: Ts4AddonVersion,
    max_version: Ts4AddonVersion,
    required_feature_bits: u64,
    optional_feature_bits: u64,
}

#[repr(C)]
struct Ts4NegotiatedAddonApi {
    version: Ts4AddonVersion,
    api: *const Ts4AddonApiV1,
}
```

`ts4_addon_negotiate` rejects requests whose version range excludes ABI v1 or whose required feature bits are not implemented. On success it returns one negotiated version record plus a `Ts4AddonApiV1*`.

Representative feature-bit families:

- handle scopes and scoped local handles
- persistent handles and weakening
- stable-address pinning
- async-resource / `async_hooks` integration
- external buffers and strings
- typed-array / `DataView` helpers
- vThread-aware callback targeting
- BigInt and extended numeric helpers
- inspector / tooling metadata hooks

### ABI Stability Rules

The public ABI must use:

- opaque handles, or
- size-tagged structs whose unknown trailing fields may be ignored safely

It must not use public structs that expose runtime-private pointers, inline object layouts, or backend-specific calling-convention details as stable addon state.

## External Resources, Buffers, And Ownership

External resource lifetime is explicit, not best-effort folklore.

### Ownership Modes

`Ts4ExternalResourceRecord.ownership` freezes three modes:

1. **`kRuntimeOwnedCopy`**
   - the runtime copies the incoming bytes or payload into ts4-managed storage
   - the addon may release its original buffer after the call returns
2. **`kAddonOwnedExternal`**
   - the addon keeps native ownership
   - the runtime holds only the wrapper/resource record plus the finalizer payload
   - cleanup notifies the addon through the registered finalizer or close callback
3. **`kSharedRefCounted`**
   - the runtime and addon share an explicit native refcounted payload
   - release occurs when both sides drop their ownership

### External Strings And Buffers

Frozen rules:

1. External strings must point at immutable storage for their full live lifetime.
2. External `ArrayBuffer` / typed-array backing stores must use the explicit typed-buffer ownership path from `docs/architecture/storage-layout.md`, not improvised hidden side tables.
3. If addon code needs a raw backing-store pointer across a safepoint or async boundary, it must hold a pinned handle or an external backing-store token whose ownership mode keeps the bytes alive.
4. Ordinary `ArrayBuffer` detachment is legal only through the runtime API that updates buffer/view epochs and ownership state consistently.
5. `SharedArrayBuffer` external stores are never detachable in the first shipping design.

### Finalization And Close Hooks

External cleanup callbacks obey these rules:

1. They receive the addon payload or ownership token, not a resurrectable managed object pointer.
2. They run on the wrapper's home event-loop domain or a documented runtime-managed teardown domain, never on an arbitrary GC worker thread.
3. They may schedule JS-visible follow-up work only through the ordinary async-resource / callback APIs.
4. They must tolerate delayed or dropped delivery during fatal process teardown, matching the weak/finalization contract elsewhere in the runtime.

## Async Resources, Callbacks, And vThread Domains

Addon callbacks participate in the same domain and context rules as runtime-created async resources.

Frozen rules:

1. A callback registration captures async context through an explicit `Ts4AsyncResource`.
2. The callback's home domain is explicit at registration time.
3. Cross-thread or cross-vThread publication copies managed references through persistent handles or heap-owned callback records with release/acquire ordering.
4. Local handles are never publishable across callback records, queue nodes, or thread hops.
5. A callback invoked on an external thread must first attach that thread and establish a root handle scope before touching managed values.
6. Addon-backed I/O completions are one-shot runtime records that pair:
   - an interruptible `HostWaitResource` / `HostWaitSite { kind = AddonShim, transitions_to_native_safe = true }` for blocking native waits, diagnostics, and owner-shutdown wakeups
   - a captured `Ts4AsyncResource` snapshot with `resource_kind = NativeAsyncResource` for the eventual JS-visible completion callback
7. The first successful completion publication wakes any blocked native waiters, transfers the stored async-resource handle into the queued vThread callback, and leaves `destroy` responsibility with that queued callback record.
8. Explicit close, drop, or owner-termination of a pending addon completion wakes blocked waiters and emits `destroy` exactly once without running JS.

This keeps addon-created async work compatible with `AsyncLocalStorage`, `async_hooks`, and vThread serialization.

## Relationship To The Internal Handle ABI

This public addon contract is layered directly on the internal rules already frozen elsewhere:

1. `docs/architecture/handle-scope-abi.md` defines the exact rooting model underneath local, persistent, and pinned addon handles.
2. `docs/architecture/weak-references.md` defines weak-handle clearing order and finalizer observability.
3. `docs/architecture/async-context.md` defines the async-resource capture and callback restoration rules.
4. `docs/architecture/storage-layout.md` defines external buffer and typed-array backing-store ownership semantics.

The later Phase 13 work still has to finish:

- the remaining exception, managed-constructor, typed-buffer, and string/symbol helper inventory on top of the bootstrap v1 table
- the exact N-API compatibility bridge shape
- addon loading policy plus representative compatibility suites

Those are implementation and compatibility follow-ons on top of a now-frozen addon-boundary contract, not reasons to keep the ownership or versioning model vague.
