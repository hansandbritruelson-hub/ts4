# Callable, Closure, And Promise Layouts

## Decision Summary

ts4 will use the following first-shipping callable-state contract:

- ordinary function instances are **fixed-size heap objects** that point at immutable shared callable metadata and a separate closure-environment object
- closure state does **not** live as a variable-length tail on function objects; environments are separate GC-managed heap objects with shape-described slot tails
- mutable captured bindings use shared **binding cells** so closures, direct eval, and cross-vThread execution observe one logical storage location
- bound functions are dedicated wrapper objects with explicit target, `this`, and bound-argument storage rather than ad hoc flags on ordinary function objects
- generator and async function **objects** share the same ordinary callable prefix; per-invocation suspension state lives in resumable activation objects with compiler-described spill tails
- promises are fixed-size objects with inline state/result fields plus linked reaction lists; promise reactions and await continuations are separate records that carry event-loop affinity and async-context hooks
- cross-vThread promise settlement uses the same release/acquire publication boundary already frozen for `VThread.run(fn, ...args)`

This design keeps the backend boundary swappable, preserves exact GC and debug metadata, matches the shared-reference vThread model, and avoids re-freezing the object model later when dynamic code, `await`, or Node async hooks start depending on these objects heavily.

## Goals And Constraints

This slice has to satisfy all of these constraints at once:

1. Ordinary functions, generated functions, and runtime helper callables must share one object and ABI model.
2. Closure capture must preserve JavaScript reference semantics across `VThread.run`, direct `eval`, and nested closures.
3. Promise reactions and `await` continuations must land on the correct vThread-local microtask domain without inventing a second scheduler model.
4. AOT code, JIT code, runtime helpers, GC, debuggers, and crash tooling must all agree on the same metadata entry points.
5. Rare features such as constructor prototype objects, unhandled-rejection diagnostics, or promise-level async-hooks state should not bloat every common-case function or promise object.

That means ts4 cannot:

- hide closure state inside backend-specific frame accidents
- make promise affinity a property of "whichever thread touches it last"
- duplicate machine-code and debug identity on every closure instance
- require a future rewrite from "temporary" function wrappers to real runtime objects

## Runtime Entities

The exact Rust field layout may still change, but the logical entities below are now part of the architecture contract.

### Shared Callable Metadata

Every syntactic function, lambda, method, generated callable, or runtime-installed native stub has one immutable metadata record:

```rust
#[repr(u16)]
enum CallableKind {
    Ordinary,
    Arrow,
    Method,
    Generator,
    Async,
    AsyncGenerator,
    BoundWrapper,
    NativeStub,
}

#[repr(C)]
struct CallableMetadata {
    function_id: u32,
    kind: CallableKind,
    flags: u16,
    formal_count: u16,
    required_count: u16,
    lexical_shape_id: u32,
    environment_shape: *const EnvironmentShape,
    frame_layout: *const FrameLayoutDescriptor,
    entry_code: *mut CodeHandle,
    source_id: u32,
    name_symbol_id: u32,
    debug_name: *const core::ffi::c_char,
}
```

`CallableMetadata` lives in the metadata arena alongside `TypeMetadata`, tracing descriptors, and other non-moving compiler/runtime tables.

Its job is to hold the callable facts that do **not** vary per closure instance:

- callable kind and flags such as constructable, strict, needs-home-object, or has-rest-parameter
- formal arity and required-argument count
- the environment-shape identity expected by the body
- the code handle and source/debug identity
- the resumable frame layout descriptor when the callable can suspend

Important consequence:

- per-instance fields such as `.name`, `.length`, source identity, and ordinary entrypoint metadata come from `CallableMetadata`, not from per-closure object headers or per-closure side tables

### Environment Shapes

Closure and eval environments use immutable shape metadata:

```rust
#[repr(u8)]
enum EnvironmentSlotKind {
    ImmutableValue,
    MutableCell,
    ThisValue,
    ArgumentsObject,
    EvalAlias,
}

#[repr(C)]
struct EnvironmentSlotDesc {
    name_symbol_id: u32,
    kind: u16,
    flags: u16,
    slot_index: u32,
}

#[repr(C)]
struct EnvironmentShape {
    shape_id: u32,
    slot_count: u16,
    flags: u16,
    parent_shape: *const EnvironmentShape,
    slots: *const EnvironmentSlotDesc,
}
```

`EnvironmentShape` is the metadata contract between:

- closure capture
- direct-eval name resolution
- debugger local inspection
- exact tracing of variable-length environment objects

### Frame Layout Descriptors

Resumable callables need compiler-emitted spill metadata:

```rust
#[repr(C)]
struct FrameLayoutDescriptor {
    layout_id: u32,
    spill_count: u16,
    flags: u16,
    gc_spill_indices: *const u16,
    byref_cell_indices: *const u16,
}
```

This descriptor is the exact tracing/debugging contract for generator objects, async activations, and future async-generator state. It stays backend-agnostic: the compiler owns the logical spill ordering, while the backend only lowers the machine state that restores or saves those slots.

## Ordinary Function Object Layout

The common callable object is fixed-size:

```rust
#[repr(C)]
struct OrdinaryFunctionObject {
    header: ObjectHeader,
    callable: *mut CallableMetadata,
    environment: *mut EnvironmentObject,
    realm: *mut Realm,
    home_object: *mut HeapObject,
}
```

Field meanings:

- `callable`: immutable shared metadata for code identity, arity, flags, frame layout, and debug/source ownership
- `environment`: the closure or top-level environment captured by this function instance; null only for true environment-free stubs
- `realm`: the creation realm that supplies intrinsics, host policy, and default exception/prototype behavior
- `home_object`: the method home object for `super`-using methods; null for ordinary free functions and arrows

Three rules are frozen here:

1. **No inline environment tail on ordinary function objects.** Every closure instance stays fixed-size and points at a separate environment object.
2. **Constructor prototype storage is rare-state, not common-case inline state.** Lazily materialized `.prototype` objects and constructor-side own-property caches live in the function's sidecar when needed.
3. **Arrow, method, generator, and async function objects reuse this same prefix.** Behavioral differences live in `CallableMetadata.kind` and related flags rather than in incompatible object prefixes.

This keeps the hot-path call target compact while avoiding a second object model for generated code or closures published across vThreads.

## Closure Environment Layout

Captured lexical state lives in separate variable-length environment objects:

```rust
#[repr(C)]
struct BindingCell {
    header: ObjectHeader,
    current: Value,
}

#[repr(C)]
struct EnvironmentObject {
    header: ObjectHeader,
    shape: *const EnvironmentShape,
    parent: *mut EnvironmentObject,
    realm: *mut Realm,
    slots: [Value; 0],
}
```

The tail layout is interpreted by `shape.slots`:

- `EnvironmentSlotKind::ImmutableValue`: `slots[i]` stores the captured `Value` directly
- `EnvironmentSlotKind::MutableCell`: `slots[i]` stores a `BindingCell*` encoded as a heap reference
- `EnvironmentSlotKind::ThisValue`: `slots[i]` stores the captured receiver or function environment `this`
- `EnvironmentSlotKind::ArgumentsObject`: `slots[i]` stores the materialized arguments object or rest wrapper
- `EnvironmentSlotKind::EvalAlias`: `slots[i]` stores the alias record or cell that direct eval uses for name-addressable mutation

### Mutable Versus Immutable Captures

This doc now freezes the physical representation that `vthread-model.md` left only at the semantic level:

1. **Immutable captures**
   - stored inline in `EnvironmentObject::slots[]`
   - primitives remain plain `Value`s
   - heap references remain shared object identities
2. **Mutable captures**
   - stored through `BindingCell`
   - every closure, direct eval, and cross-vThread continuation that sees the binding points at the same cell
   - the cell itself is an ordinary GC-managed heap object with precise metadata

Hard rule:

- a mutable captured binding is **not** silently upgraded into an atomic variable; if different vThreads race on the same `BindingCell`, the program still needs the synchronization rules already frozen in `vthread-model.md`

### Parent Chains And Eval Overlays

`parent` links the lexical chain explicitly. Direct eval does not invent a detached environment format. Instead, it extends the same family:

- ordinary closures use `EnvironmentObject`
- direct eval or non-strict var injection may use an `EvalEnvironmentObject` subtype with the same fixed prefix plus an alias-entry tail described by `EnvironmentShape`

That keeps eval-compatible environments visible to GC, debugger locals, and vThread publication through the same metadata path as ordinary closures.

## Bound Function Layout

Bound callables are distinct wrapper objects:

```rust
#[repr(C)]
struct BoundFunctionObject {
    header: ObjectHeader,
    target: Value,
    bound_this: Value,
    bound_args: *mut FixedValueArray,
    realm: *mut Realm,
}
```

Design rules:

- `target` is the original callable object and preserves identity
- `bound_this` is the fixed receiver for non-constructor call paths
- `bound_args` is a separate fixed array so bound argument vectors remain shareable and exactly traceable
- `realm` is the wrapper's creation realm for host hooks and observable errors

`BoundFunctionObject` intentionally has no `EnvironmentObject*` field. It reuses the target callable's environment by delegation rather than pretending to be a new closure capture site.

`.name` and `.length` remain derivable from `target` plus `bound_args.len()`; any string caching or lazily materialized own properties live in the sidecar rather than in the bound wrapper's fixed prefix.

## Generator And Async Function Layout

Generator and async **function objects** reuse `OrdinaryFunctionObject`. The special state is per invocation, not per function identity.

### Generator Objects

A generator call allocates one user-visible resumable generator object:

```rust
#[repr(u16)]
enum GeneratorState {
    SuspendedStart,
    SuspendedYield,
    Executing,
    Completed,
}

#[repr(C)]
struct GeneratorObject {
    header: ObjectHeader,
    callable: *mut CallableMetadata,
    environment: *mut EnvironmentObject,
    realm: *mut Realm,
    receiver: Value,
    resume_pc: u32,
    state: u16,
    spill_count: u16,
    spill_slots: [Value; 0],
}
```

Rules:

- `spill_slots[]` holds the materialized suspended locals, temporaries, and iterator state described by `callable.frame_layout`
- `resume_pc` is a logical suspension point ID, not a raw machine address
- the same object is both the user-visible iterator and the storage for suspended execution state

### Async Function Activations

An async function call allocates an internal activation object plus the externally visible result promise:

```rust
#[repr(u16)]
enum AsyncState {
    Running,
    Awaiting,
    Completed,
}

#[repr(C)]
struct AsyncActivationObject {
    header: ObjectHeader,
    callable: *mut CallableMetadata,
    environment: *mut EnvironmentObject,
    result_promise: *mut PromiseObject,
    realm: *mut Realm,
    receiver: Value,
    resume_pc: u32,
    state: u16,
    spill_count: u16,
    spill_slots: [Value; 0],
}
```

Rules:

- `result_promise` is allocated up front and is the JS-visible result of invoking the async function
- `spill_slots[]` again follows `callable.frame_layout`
- `AwaitContinuationRecord` objects keep the activation alive across suspension
- completion or throw settles `result_promise`, then releases the activation for collection once no continuation or debugger pin still references it

Async generators are the composition of these two patterns:

- ordinary function object prefix
- resumable frame state
- an async request queue that can live in a sidecar or dedicated queue object

The first architecture freeze does not require a separate third base callable prefix just for async generators.

## Promise Layout

Promises are fixed-size state holders with externally scheduled reactions:

```rust
#[repr(u16)]
enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

#[repr(C)]
struct PromiseObject {
    header: ObjectHeader,
    realm: *mut Realm,
    fulfill_reactions: *mut PromiseReactionRecord,
    reject_reactions: *mut PromiseReactionRecord,
    result_or_reason: Value,
    state: u16,
    flags: u16,
    reserved: u32,
}
```

Field meanings:

- `realm`: creation realm for host hooks, error creation, and observable species/intrinsic behavior
- `fulfill_reactions` / `reject_reactions`: singly linked reaction lists while pending; cleared once detached for settlement
- `result_or_reason`: empty while pending, then the fulfillment value or rejection reason
- `state`: pending/fulfilled/rejected
- `flags`: handled/unhandled-rejection tracking, debugger pin hints, and host-observable bookkeeping bits

Rare-state rule:

- unhandled-rejection metadata, Node-host diagnostics, or promise-level async-hooks companion state may live in sidecars or companion records; they do not justify growing every promise object beyond the fixed prefix above

Important semantic consequence:

- a promise itself has **no single vThread affinity field** because different reactions may legitimately target different vThreads

## Promise Reactions, Await Continuations, And Scheduler Integration

Promise scheduling state lives in separate reaction records:

```rust
#[repr(u16)]
enum ReactionKind {
    Fulfill,
    Reject,
    AwaitResume,
    Finally,
}

#[repr(C)]
struct PromiseReactionRecord {
    header: ObjectHeader,
    next: *mut PromiseReactionRecord,
    handler: Value,
    capability: *mut PromiseCapability,
    home_domain: *mut EventLoopDomain,
    async_context: *mut AsyncContextSnapshot,
    kind: u16,
    flags: u16,
}

#[repr(C)]
struct AwaitContinuationRecord {
    base: PromiseReactionRecord,
    activation: *mut AsyncActivationObject,
    resume_pc: u32,
}
```

### Why Reactions Carry The Event-Loop Domain

Each reaction record owns the target execution domain because:

- `.then()` may be called from any vThread that can observe the promise
- promise resolution may happen on a different vThread than reaction registration
- the correct microtask queue is the one associated with the reaction's registration context, not the last mutator that touched the promise object

So settlement works like this:

1. transition the `PromiseObject` from pending to fulfilled/rejected exactly once
2. detach the relevant reaction list from the promise
3. for each detached reaction:
   - if `home_domain` is the current event-loop domain, enqueue onto the local microtask queue
   - otherwise publish the reaction onto `home_domain` with release ordering and wake that domain's owning vThread
4. the destination vThread consumes the reaction with acquire ordering and executes it as an ordinary microtask

This is the same publication discipline already frozen for cross-vThread task submission and cross-thread promise resolution in `vthread-model.md`.

### Await Continuations

`await` is just a specialized promise reaction:

- `AwaitContinuationRecord.activation` points at the suspended async activation
- `resume_pc` identifies the next logical resume point inside `activation.spill_slots[]`
- when the awaited promise settles, the runtime enqueues the continuation onto the activation's target event-loop domain

This means async-function resumption does **not** bypass the promise scheduler. It shares the same reaction queues, publication rules, GC visibility, and microtask ordering as ordinary user-created promises.

### Async-Context Hook

`async_context` is part of the physical reaction layout now.

Its semantic contents are now frozen in `docs/architecture/async-context.md`.

That split remains deliberate:

- this doc freezes **where** promise reactions and await continuations store their async-context pointer
- `docs/architecture/async-context.md` freezes **what** gets captured, published, restored, and exposed through that pointer

## GC, Metadata, And ABI Consequences

This callable-state freeze adds several non-optional runtime rules:

1. `CallableMetadata`, `EnvironmentShape`, and `FrameLayoutDescriptor` live outside the moving nursery in the metadata arena.
2. `OrdinaryFunctionObject`, `EnvironmentObject`, `BindingCell`, `BoundFunctionObject`, `GeneratorObject`, `AsyncActivationObject`, `PromiseObject`, and reaction records each get their own `TypeMetadata` and exact tracing descriptors.
3. Variable-length `slots[]` / `spill_slots[]` tails are traced through shape or frame-layout metadata, never by conservative scanning.
4. Queued promise reactions, await continuations, async activations, generator objects, and bound-argument arrays are GC roots whenever they are reachable from a vThread queue, microtask queue, timer queue, or task handle.
5. AOT code, JIT code, and runtime helpers all load callable entrypoints through `CallableMetadata` / `CodeHandle`, not through ad hoc raw function-body pointers stored in user-visible objects.

This also clarifies the object-model boundary:

- common-case function and promise objects stay fixed-size
- variable-size state lives in environment, spill, or reaction records with exact metadata
- rare user-visible extras continue to belong in sidecars rather than in the universal prefix

## Follow-On Work

This doc closes the callable-state layout gap, but several adjacent items still remain:

- private-field, array, string, expando, and sidecar storage now live in `docs/architecture/storage-layout.md`
- add implementation-time tests and benchmarks once native runtime code exists

Those are now follow-on tasks on top of a fixed callable/object/scheduler foundation rather than reasons to keep function and promise objects underspecified.
