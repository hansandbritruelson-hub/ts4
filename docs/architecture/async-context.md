# Async Context, AsyncLocalStorage, And Async Hooks

## Decision Summary

ts4 will use the following first-shipping async-context contract:

- async context follows **logical async-resource creation**, not raw OS-thread-local state
- every async boundary that can resume JavaScript carries an **`AsyncContextSnapshot*`**
- each snapshot records a stable **`async_id`**, its **`trigger_async_id`**, the destination **event-loop domain**, and the captured **AsyncLocalStorage store bindings**
- `VThread.run(fn, ...args)` creates a child async resource from the submitting execution context and installs that snapshot when the destination vThread runs the callback
- promise reactions, `await` continuations, timers, I/O completions, and native-created async resources capture context at **registration or creation time**, not at settlement or wakeup time
- AsyncLocalStorage store values keep ordinary JavaScript value semantics: primitives copy by value, heap values stay shared by reference, and object identity is preserved across vThreads
- Node-compatible `async_hooks` lifecycle events are defined over the same snapshots, so `executionAsyncId()`, `triggerAsyncId()`, `init`, `before`, `after`, `destroy`, and `promiseResolve` do not require a separate hidden scheduler model

This closes the remaining vThread-adjacent semantic gap without changing the already frozen callable, promise-reaction, or object-header layouts.

## Goals And Constraints

This design has to satisfy all of these constraints at once:

1. AsyncLocalStorage must propagate across `VThread.run`, promises, timers, and host callbacks in a way that is compatible with Node expectations.
2. Async context cannot be modeled as plain thread-local state because ts4 uses multiple backing threads plus per-vThread serialized event loops.
3. Cross-vThread propagation must preserve ordinary JavaScript shared-reference semantics for heap values.
4. The design must fit the already frozen `PromiseReactionRecord.async_context` hook in `docs/architecture/callable-layout.md`.
5. AOT code, JIT code, runtime helpers, GC, and native interop must all agree on one exact rooting and publication story.
6. Rare async-hooks bookkeeping must not bloat every common-case promise, function, or object layout.

That means ts4 cannot:

- infer async context from "whichever thread is currently running"
- let the resolving thread overwrite the context of a promise reaction that was registered elsewhere
- require a second object-model rewrite later just to support `AsyncLocalStorage` or `async_hooks`
- hide async ancestry in debug-only metadata or backend-specific accidents

## Runtime Entities

The exact physical packing may still change, but the logical runtime entities below are now part of the architecture contract.

```rust
#[repr(u16)]
enum AsyncResourceKind {
    Bootstrap,
    VThreadTask,
    QueueMicrotask,
    PromiseReaction,
    AwaitContinuation,
    Timer,
    Immediate,
    IoHandle,
    NativeAsyncResource,
    NeutralHostCallback,
}

#[repr(C)]
struct AsyncContextBinding {
    header: ObjectHeader,
    parent: *mut AsyncContextBinding,
    owner: *mut AsyncLocalStorageObject,
    store: Value,
}

#[repr(C)]
struct AsyncContextSnapshot {
    header: ObjectHeader,
    parent: *mut AsyncContextSnapshot,
    bindings: *mut AsyncContextBinding,
    home_domain: *mut EventLoopDomain,
    async_id: u64,
    trigger_async_id: u64,
    resource_kind: u16,
    flags: u16,
}
```

### `AsyncContextSnapshot`

`AsyncContextSnapshot` is the runtime object that travels with async work.

It carries:

- the **logical async resource identity** (`async_id`)
- the **causal parent identity** (`trigger_async_id`)
- the destination **event-loop domain** that must restore this context before running JavaScript
- the captured AsyncLocalStorage binding set
- a pointer to the causal parent snapshot for diagnostics, destroy bookkeeping, and future tooling

`async_id` values come from a per-isolate monotonic 64-bit counter and are not reused during the lifetime of that isolate.

### `AsyncContextBinding`

The store mapping is semantically an immutable persistent map from `AsyncLocalStorage` instance identity to `Value`.

The first frozen representation is a persistent binding chain:

- each node binds one `AsyncLocalStorageObject*` to one store `Value`
- `parent` points at the previous overlay node
- lookup walks from newest to oldest and returns the first matching binding

The implementation may later optimize lookup with a HAMT or other persistent map, but the semantic contract is already fixed:

- snapshot creation is copy-on-write
- old snapshots remain immutable
- store values are traced exactly and preserve ordinary JavaScript reference semantics

### Current Execution Scope

Each backing thread keeps one runtime-managed current-execution pointer:

- entering an async callback pushes the destination `AsyncContextSnapshot*`
- leaving the callback restores the previous pointer
- async suspension restores the previous pointer immediately; the later continuation will install its own captured snapshot when it resumes

This is a runtime execution-scope stack, not a user-visible JavaScript stack API.

## AsyncLocalStorage Store Semantics

`AsyncLocalStorage` is defined over the current `AsyncContextSnapshot`, not over raw thread-local storage.

Required rules:

- `getStore()` looks up the current snapshot's binding chain for the queried `AsyncLocalStorage` instance
- if no binding exists, `getStore()` returns `undefined`
- `run(store, fn)` derives a synchronous execution scope with the **same** `async_id` / `trigger_async_id` as the current scope but with one additional binding overlay for the duration of `fn`
- `enterWith(store)` replaces the current synchronous scope's binding overlay until the current synchronous turn unwinds; async resources created after that call capture the derived bindings
- `exit(fn)` runs `fn` under the nearest outer binding set, then restores the previous one on return or throw

Important semantic consequence:

- AsyncLocalStorage store values are ordinary `Value`s
- heap objects stored in AsyncLocalStorage stay shared by reference across vThreads
- there is no structured clone and no hidden serialization boundary

So if an AsyncLocalStorage store holds an object and a callback created under that context later runs on another vThread, it observes the same object identity, subject to the same synchronization rules as any other shared heap access.

## Capture Rules By Async Boundary

### `VThread.run` Propagation

On successful `VThread.run(fn, ...args)` acceptance:

1. read the submitting thread's current `AsyncContextSnapshot*`
2. allocate a child snapshot with:
   - `resource_kind = AsyncResourceKind::VThreadTask as u16`
   - fresh `async_id`
    - `trigger_async_id = submitting_snapshot.map_or(0, |snapshot| snapshot.async_id)`
    - `home_domain = destination_vthread.event_loop_domain`
    - `bindings = submitting_snapshot.map_or(core::ptr::null_mut(), |snapshot| snapshot.bindings)`
    - `parent = submitting_snapshot`
3. store that snapshot on the queue record and task handle
4. publish the queue record with the same release operation already required by `docs/architecture/vthread-model.md`
5. emit `async_hooks.init` for the accepted task resource before it becomes observable to the destination thread

When the destination vThread begins running the callback:

- it performs the queue acquire
- installs the stored snapshot as the current execution scope
- emits `async_hooks.before`
- runs the callback
- emits `async_hooks.after` on synchronous return, synchronous throw, or async suspension
- restores the previous destination-thread execution scope

This means AsyncLocalStorage propagation across `VThread.run` is defined by the **submission site**, not by any previously running context on the destination vThread.

If the task is cancelled before it starts:

- `before` / `after` do not fire
- `destroy` still fires exactly once when the task record can no longer resume user code

### `queueMicrotask` Callbacks

`queueMicrotask()`-style callbacks capture context when the callback is registered.

When host/runtime code queues a microtask callback:

1. read the current execution snapshot
2. allocate a child snapshot with:
   - `resource_kind = AsyncResourceKind::QueueMicrotask as u16`
   - fresh `async_id`
    - `trigger_async_id = current_snapshot.map_or(0, |snapshot| snapshot.async_id)`
    - `home_domain = destination_vthread.event_loop_domain`
    - `bindings = current_snapshot.map_or(core::ptr::null_mut(), |snapshot| snapshot.bindings)`
    - `parent = current_snapshot`
3. store that snapshot on the queued microtask record
4. emit `async_hooks.init` for the queued microtask resource

When the destination vThread drains that microtask:

- it installs the stored snapshot before entering JavaScript
- emits `async_hooks.before` / `after` around the callback body
- restores the previous execution scope on return or throw

This keeps `queueMicrotask()` aligned with the same registration-site causality used by promise reactions and other async resources.

### Mailbox Receives

`VThreadMailbox.receive()` / `receive_map()` capture async context when the receive is registered, not when a sender later publishes a message.

When code registers a mailbox receive:

1. read the current execution snapshot
2. allocate a child snapshot with:
   - `resource_kind = AsyncResourceKind::MailboxReceive as u16`
   - fresh `async_id`
    - `trigger_async_id = current_snapshot.map_or(0, |snapshot| snapshot.async_id)`
    - `home_domain = mailbox.owner_domain`
    - `bindings = current_snapshot.map_or(core::ptr::null_mut(), |snapshot| snapshot.bindings)`
    - `parent = current_snapshot`
3. store that snapshot on the pending receive record and returned task handle
4. emit `async_hooks.init` for the receive resource

When a sender later delivers a message:

- the sender only publishes the message payload into the mailbox's FIFO buffer or directly into the oldest waiting receive
- it does **not** overwrite the receive record's stored snapshot
- the destination vThread later installs the already captured snapshot before running the receive callback

If the mailbox is closed or the owner vThread shuts down before delivery:

- `before` / `after` do not fire
- `destroy` still fires exactly once when the pending receive can no longer resume user code

### Promise Reactions And `await`

Promise reactions capture context when the reaction is created, not when the promise later settles.

When `.then()`, `.catch()`, `.finally()`, or internal `await` machinery registers a reaction:

1. read the current execution snapshot
2. allocate a child snapshot with:
   - `resource_kind = AsyncResourceKind::PromiseReaction as u16` or `AsyncResourceKind::AwaitContinuation as u16`
   - fresh `async_id`
    - `trigger_async_id = current_snapshot.map_or(0, |snapshot| snapshot.async_id)`
    - `home_domain = reaction.home_domain`
    - `bindings = current_snapshot.map_or(core::ptr::null_mut(), |snapshot| snapshot.bindings)`
    - `parent = current_snapshot`
3. store that pointer in `PromiseReactionRecord.async_context`
4. emit `async_hooks.init` for that reaction resource

When the promise settles:

- the settling thread publishes the already-captured reaction record onto the reaction's `home_domain`
- it does **not** substitute its own current async context
- the destination vThread later installs the stored snapshot before running the reaction microtask

`await` continuations use the same rule because `await` is already modeled as a specialized promise reaction in `docs/architecture/callable-layout.md`.

### Promise Resource Identity And `promiseResolve`

Promise reactions need inline async-context pointers because propagation depends on them.

Promise objects themselves do **not** grow new mandatory inline async-context fields. Instead:

- when promise-level `async_hooks` visibility is required, a `PromiseObject` may lazily materialize a companion async-hooks record or promise sidecar
- that companion record stores the promise resource's `async_id`, `trigger_async_id`, and bookkeeping for one-shot `promiseResolve`
- the promise object layout in `docs/architecture/callable-layout.md` remains unchanged

Required hook rule:

- `promiseResolve` fires when a promise resource transitions from pending to fulfilled or rejected
- reaction and await-continuation resources still get their own `init` / `before` / `after` / `destroy` events separately

### Timers, I/O, And Native Resources

Timer, immediate, I/O, and host-callback resources follow the same capture principle: capture at registration or creation time, restore at callback execution time.

#### Timers And Immediates

- a one-shot timer or immediate allocates one snapshot when registered
- that snapshot is stored with the timer record
- callback execution installs that stored snapshot
- cancellation before firing produces `destroy` without `before` / `after`

For repeating timers:

- the timer handle keeps one stable snapshot for its lifetime
- each fired callback re-enters that same snapshot
- `destroy` fires when the interval is cleared or otherwise becomes unable to schedule future callbacks

This preserves the registration-site AsyncLocalStorage state across repeated callbacks without leaking changes from one callback invocation into the next.

#### I/O Handles And Evented Resources

Long-lived I/O handles such as sockets or filesystem-watch resources behave like repeating timers:

- resource creation captures a snapshot
- each completion or readiness callback re-enters that stored snapshot on the handle's owning event-loop domain
- close or terminal failure emits `destroy` once the handle can no longer schedule JS callbacks

If a host API intentionally retargets a callback to another event-loop domain, the new published work item must carry a new child snapshot whose `trigger_async_id` points back to the originating resource's `async_id`.

#### Native And Addon-Created Async Resources

Native code that wants Node-compatible async-context behavior must create explicit async resources through the runtime's async-resource API:

- capture the current snapshot
- allocate a child snapshot with a fresh `async_id`
- retain and publish that snapshot alongside the native operation
- restore it before calling back into JavaScript

If foreign-thread code calls into JavaScript without providing an explicit async resource:

- the runtime attaches under a **neutral host callback** snapshot
- `resource_kind = AsyncResourceKind::NeutralHostCallback as u16`
- `trigger_async_id = 0`
- the binding chain is empty

That is intentionally strict. ts4 must not silently inherit arbitrary OS-thread-local state and pretend it is AsyncLocalStorage propagation.

## Callback Entry, Exit, And Hook Ordering

The Node-compatible hook order is defined over `AsyncContextSnapshot` lifetimes.

### Hook Meanings

- `init(asyncId, type, triggerAsyncId, resource)` fires exactly once when the async resource becomes published or otherwise observable
- `before(asyncId)` fires immediately before entering JavaScript for that resource
- `after(asyncId)` fires immediately after the synchronous callback body returns, throws, or reaches an async suspension point
- `destroy(asyncId)` fires exactly once when the resource can no longer schedule user-visible JavaScript and no queue/handle/continuation still retains its snapshot
- `promiseResolve(asyncId)` fires when the logical promise resource settles

### Current-ID Observability

While a callback, microtask, or continuation is executing under a snapshot:

- `executionAsyncId()` returns `snapshot.async_id`
- `triggerAsyncId()` returns `snapshot.trigger_async_id`

Outside an entered async callback scope, host/helper code may observe `0`.

### Microtask Checkpoints

During a microtask drain:

- each `queueMicrotask()` callback installs its own stored snapshot
- each promise reaction or await continuation installs its own stored snapshot
- `before` / `after` bracket each queued microtask or reaction execution independently
- one callback's AsyncLocalStorage changes do not silently leak into a later microtask unless user code explicitly creates child async resources under the modified synchronous scope

### Synchronous Nesting

Ordinary synchronous calls within one callback do **not** allocate new async IDs.

The async resource changes only when code:

- creates a new async resource
- enters a different already-created async resource
- or uses synchronous AsyncLocalStorage scope-manipulation APIs such as `run()` or `enterWith()`

## GC, Metadata, And ABI Consequences

This async-context freeze establishes several non-optional runtime rules:

1. `AsyncContextSnapshot` and `AsyncContextBinding` are GC-managed objects with their own `TypeMetadata` and exact tracing descriptors.
2. `PromiseReactionRecord.async_context`, vThread queue nodes, timer records, I/O handle records, active execution-scope stacks, and native async-resource handles are all GC roots while they retain snapshots.
3. Cross-thread publication of snapshots uses the same release/acquire edges already required for vThread queue publication, timer handoff, and cross-thread promise wakeups.
4. AsyncLocalStorage store values are traced as ordinary `Value` slots, so shared heap objects remain precise GC roots with no conservative side channel.
5. Promise-level async-hooks state, when needed, lives in sidecars or companion records rather than by growing the fixed promise-object prefix.
6. AOT code, JIT code, and runtime helpers observe the current async context through a runtime execution-scope pointer, not through backend-specific hidden fields in user-visible frames or promise objects.

## Follow-On Work

This document closes the missing async-context propagation contract, but several adjacent items still remain:

- define the public native/addon ABI for creating async resources and surfacing them through the eventual addon API
- define worker-thread interoperability boundaries if Node `worker_threads` coexist with ts4 vThreads
- add implementation-time AsyncLocalStorage / `async_hooks` conformance suites once the runtime exists

Those are now follow-on tasks on top of a fixed async-context contract rather than reasons to keep `VThread.run`, promise reactions, or Node-compatible host callbacks semantically underspecified.
