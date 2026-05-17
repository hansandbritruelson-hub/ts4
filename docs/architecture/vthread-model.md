# VThread Model

## Decision Summary

- `VThread` is a reusable, explicit concurrency domain with at most one backing OS thread while it is alive.
- The backing thread is created lazily on first accepted work, then remains 1:1 bound to that `VThread` until shutdown completes.
- `VThread.run(fn, ...args)` enqueues one task record and returns a `VThreadTask<T>` awaitable handle.
- Heap values cross the submission boundary by ordinary JavaScript reference semantics by default. There is no implicit structured clone or ownership transfer.
- When callers need a different message discipline, they opt in explicitly to immutable-copy transport, detachable ownership transfer, or synchronized shared handles rather than changing the default shared-heap rule.
- Each live vThread owns one inbound task queue plus one local event-loop domain for timers, microtasks, promise continuations, and async completions.
- Same-vThread execution is serialized. Async suspension allows interleaving, but never parallel callback execution on that same vThread.
- Cancellation is non-preemptive in the first design: pending work may be cancelled before it starts; running JavaScript is not forcefully unwound.
- Shutdown is explicit and terminal. A `VThread` may run many tasks while open, but a terminated one is never restarted.
- Shared mutable state is allowed but race-prone unless synchronized with mutexes, rwlocks, channels, semaphores, condition variables, or atomics.
- Ordinary JavaScript failures propagate through task handles. Fatal native/runtime corruption remains process-fatal.

## Core Model

A ts4 `VThread` is a reusable concurrency object with exactly one backing OS thread while it is alive.

Recommended implementation detail:

- create the backing thread lazily on first submitted work rather than immediately in the constructor

Semantic guarantee:

- once active, a `VThread` has stable 1:1 thread affinity
- the backing thread is never migrated to another worker and never shared with another live `VThread`

This makes a vThread lower-level and more predictable than goroutine-style M:N scheduling.

## First Runtime Slice

The first Rust-native runtime slice now freezes the worker strategy tightly enough to guide further implementation work:

- there is **no shared worker pool** in the first vThread runtime
- each `VThread` owns one dedicated worker thread for its whole live lifetime after first accepted work
- lazy startup happens on first accepted `run()` submission
- idle workers park on a condition variable and are explicitly unparked by accepted work or shutdown transitions
- worker reuse is **per-vThread only**; a terminated worker is not rebound to another `VThread`
- sizing is therefore currently **caller-controlled through the number of live `VThread` instances**, not by a hidden runtime pool heuristic

This matches the already frozen 1:1 affinity rule and keeps publication, shutdown, and eventual GC-root integration mechanically obvious while the runtime grows from the current task/microtask/timer/event-loop core toward broader host-I/O surfaces. The current Rust runtime now also includes a first mailbox primitive bound to one destination vThread: senders publish messages into a FIFO buffer, waiting receives are resumed on the owner vThread, manual close rejects future sends and cancels undeliverable receives, owner shutdown auto-closes the mailbox, and mailbox snapshots now retain explicit pending-receive wait metadata so diagnostics can distinguish "idle" from "waiting on a mailbox receive." It also now includes a native `runtime/sync.rs` slice that implements fair `Mutex`, `RwLock`, `ConditionVariable`, and `Semaphore` primitives with vThread-attributed ownership and waiter snapshots, plus explicit immutable-copy, ownership-transfer, and synchronized-handle wrappers layered on top of that mailbox/shared-heap core and a replayable mailbox-contention benchmark for those three transfer paths under multi-sender pressure.

## Public API Surface

The minimum first-shipping API surface should be:

```ts
class VThread {
    constructor(options?: {
        name?: string;
    });

    run<TArgs extends readonly unknown[], TResult>(
        fn: (...args: TArgs) => TResult | Promise<TResult>,
        ...args: TArgs
    ): VThreadTask<Awaited<TResult>>;

    shutdown(options?: {
        mode?: "drain" | "cancel-pending";
        reason?: unknown;
    }): Promise<void>;

    readonly state:
        | "cold"
        | "idle"
        | "running"
        | "shutting-down"
        | "terminated";
}

interface VThreadTask<T> extends PromiseLike<T> {
    readonly vthread: VThread;
    readonly state:
        | "pending"
        | "running"
        | "fulfilled"
        | "rejected"
        | "cancelled";
    cancel(reason?: unknown): boolean;
}
```

Important implications:

- `run()` is not fire-and-forget by default; it returns an awaitable handle for result, failure, and cancellation observation.
- `VThreadTask<T>` is the cross-thread completion object. It may have richer methods later, but it must at least be `await`-compatible.
- higher-level structured concurrency, task groups, pools, and work distribution can be layered on top later without changing the 1:1 vThread core
- the first Rust runtime slice now implements the dedicated-worker lifecycle, FIFO inbound task queue, explicit async-resource callback enqueueing, await-compatible task handles, pending-only cancellation, drain-versus-cancel-pending shutdown behavior, per-vThread microtask draining, one-shot and repeating timers with clear-on-shutdown re-arm rules, async-context installation for tasks/microtasks/timers/host callbacks, GC-root publication for task, callback, microtask, continuation, timer, and interval-handle records, and fair `Mutex`/`RwLock`/`ConditionVariable`/`Semaphore` primitives with vThread-attributed waiter metadata; broader host-I/O integrations remain follow-on work on top of that core

## Lifecycle

The required lifecycle states are:

1. **`cold`**
   - the `VThread` object exists
   - no backing OS thread has been created yet
   - the instance accepts `run()` submissions
2. **`idle`**
   - the backing thread exists and remains bound to this `VThread`
   - no task body is currently executing
   - the event loop may still own timers, promise continuations, or other ready work
3. **`running`**
   - one callback, continuation, or timer body is executing or the vThread is draining its microtask queue
4. **`shutting-down`**
   - shutdown has been requested
   - new user-visible submissions are rejected
   - previously accepted work is either drained or cancelled according to shutdown mode
5. **`terminated`**
   - the backing thread has exited
   - the instance can no longer accept work
   - the instance is not restarted or rebound to a new backing thread

State transitions:

- `cold -> running` or `cold -> idle` on first accepted submission
- `idle <-> running` for ordinary steady-state operation
- `cold|idle|running -> shutting-down` on first `shutdown()` request
- `shutting-down -> terminated` once the required drain/cancel policy completes

Repeated `shutdown()` calls are idempotent and observe the same terminal transition.

## Execution Semantics

Each vThread owns:

- one backing OS thread
- one inbound task queue
- one local event loop
- one local timer domain
- one local microtask/promise-continuation domain

Within a single vThread:

- only one callback or task body executes at a time
- queued work is serialized by the vThread's event loop
- timer callbacks scheduled onto that vThread never run concurrently with other callbacks on that same vThread
- async suspension may allow later work to run, but never in parallel on the same vThread

Across different vThreads, or between a vThread and the main thread:

- execution is truly concurrent
- shared mutable state can race without synchronization

## Task Queue And Ordering

Accepted `run()` submissions linearize onto one FIFO inbound queue owned by the destination `VThread`.

Required guarantees:

- if submission `A` happens-before submission `B` on the same producer thread, and both are accepted, `A` appears ahead of `B`
- concurrent producers are ordered by the queue's linearization point, yielding one total queue order
- the vThread consumes only one queued macrotask at a time
- a queue node retains strong references to its function, arguments, lifted environments, and completion handle until the task starts, is cancelled, or is discarded by an explicit collector-visible shutdown transition

The queue order is therefore stable, but acceptance is still conditional on lifecycle state. Once shutdown begins, submissions that have not already linearized are rejected rather than silently dropped.

## Event-Loop Semantics

Each live vThread owns one local event loop with three logical ready sources:

1. **macrotasks**
   - accepted `run()` submissions
   - resumed async continuations that are ready to re-enter user code
   - external runtime completions explicitly targeted at that vThread
2. **timers**
   - `setTimeout`/`setInterval`-style callbacks whose affinity is that vThread
3. **microtasks**
   - `Promise` reactions
   - `queueMicrotask` callbacks
   - async-function continuation steps that JavaScript would normally schedule as microtasks

Required processing model:

1. Pick one ready macrotask or due timer.
2. Execute it until synchronous return, synchronous throw, or async suspension.
3. Drain the vThread's microtask queue to quiescence.
4. Publish task-handle settlement, timer re-arming, and any newly ready continuations.
5. Repeat.

More specific guarantees:

- timers scheduled from code currently running on a vThread are affine to that same vThread unless a future API explicitly says otherwise
- `queueMicrotask()` inside a vThread targets that vThread's microtask queue
- promise reactions created on a vThread also target that vThread
- if a promise is resolved from another thread, its target vThread observes the resulting continuation through the same release/acquire publication boundary used for any other cross-thread enqueue
- once both a due timer and queued macrotasks are ready, the scheduler alternates turns between those two ready sources while still preserving FIFO order within the task queue and deadline-plus-scheduling order within the timer queue

This gives ts4 ordinary JavaScript microtask ordering inside each vThread without allowing same-vThread parallel execution.

## Async Suspension And Interleaving

Consider this shape:

```ts
const vt = new VThread();

let total = 0;

await vt.run(async () => {
    total += 1;
    await somethingAsync();
    total += 1;
});

await vt.run(() => {
    total += 1;
});
```

Required guarantee:

- while the first task is suspended at `await`, the vThread may run later ready work
- when the suspended continuation becomes ready, it is re-enqueued onto the same vThread
- the continuation still does not run concurrently with the second task

So async suspension allows **interleaving**, not same-vThread parallelism.

## Consequence

A vThread behaves like "a dedicated thread with a cooperative local event loop," not like "a green thread that can float across workers."

That is why work stealing is not part of the model.

## `run()` Semantics And Returned Handle

`VThread.run(fn, ...args)` should feel as close as possible to an ordinary JavaScript function call, except that execution happens on another thread.

Calling `run()` performs these logical steps:

1. validate that the destination `VThread` is not shutting down or terminated
2. allocate a `VThreadTask<T>` completion handle
3. capture the callable, argument vector, and any referenced closure environment objects
4. publish one queue record into the destination vThread
5. return the handle to the caller immediately

The handle then settles when:

- the callback returns a plain value: fulfill with that value
- the callback throws: reject with that thrown value
- the callback returns a promise/thenable: adopt its eventual fulfillment or rejection

If the rejection reason or fulfillment value is a heap object, the observing thread sees the same object identity, not a clone.

Attempting `run()` after shutdown has begun throws an invalid-state error synchronously because no task record is accepted.

## Call Semantics And Object Identity

Default rule:

- no structured clone
- no automatic deep copy
- no serialization boundary

Instead, the call uses normal JavaScript value semantics:

- primitive values are copied by value as usual
- heap values are passed as shared references
- object identity is preserved across the submission boundary
- function values are passed as shared callable objects
- closure environments remain attached to the submitted function

If this code runs:

```ts
const vt = new VThread();

let factor = 2;
const shared = { total: 10 };

await vt.run((delta: number) => {
    shared.total += factor * delta;
}, 3);
```

the callback on `vt` should observe:

- the same `shared` object identity
- the same captured lexical variable `factor`
- ordinary JavaScript closure behavior, not clone semantics

This is a shared-memory model. It is intentionally powerful, and intentionally dangerous unless synchronized.

## Closure Capture

The model must preserve normal JavaScript closure behavior:

- a function submitted to a vThread may capture outer variables
- captured references may point to objects allocated on the main thread or another vThread
- closure environments must be explicit runtime objects with normal GC metadata

More specifically:

- if a local variable is captured by a function that may outlive the current frame or run on another thread, that variable cannot remain only in a stack slot
- the compiler/runtime must lift that captured state into a heap environment record before cross-thread publication
- the submitted function and the originating thread then observe the same environment record through shared references

So closure capture across vThreads is not an optional convenience. It is a required semantic feature.

## Captured-State Representation

The first-shipping semantic representation should distinguish immutable and mutable capture slots:

1. **Immutable captures**
   - primitives may be copied into immutable environment slots
   - heap-object references remain shared pointers stored in immutable slots
   - once the environment record is published, these slots are read-only
2. **Mutable captures**
   - mutable bindings are represented by stable shared cells or boxed environment slots
   - all closures that capture the binding, regardless of thread, reference the same logical cell
   - updates are visible through that shared cell rather than by copying snapshots between threads

This freezes the semantic rule, and the corresponding function/environment/promise physical layouts are now frozen in `docs/architecture/callable-layout.md`.

## Heap Sharing Model

The preferred starting model is a shared heap with explicit synchronization for mutable shared state.

That supports the user goal that code on a vThread can interact with memory allocated elsewhere, while still keeping the semantics understandable:

- immutable or effectively immutable data may be shared freely
- object and closure references are shared by default rather than cloned
- different vThreads may touch the same object graph directly
- mutable shared state requires mutexes, rwlocks, atomics, channels, or similar primitives
- code running on the same vThread gets serialization for free from the local event loop
- code running on different threads does not

## Submission And Publication

Because arguments and closure environments are shared by reference, submitting work to a vThread must establish a proper publication boundary.

The minimum required guarantee is:

- once `VThread.run` successfully enqueues a task, the backing thread observes the fully initialized function object, argument array, environment record, and task-handle state in a well-defined happens-before order

This is a runtime and memory-model requirement, not an optional optimization detail.

Concrete publication rules:

- cross-thread enqueue into a vThread is a release operation
- dequeue or task start on the destination vThread is an acquire operation
- cross-thread promise resolution that wakes a continuation on another vThread is also a release/acquire edge
- timer registration and cancellation that hand off ownership between threads must use the same publication discipline

## Async-Context Propagation

Cross-thread and cross-turn work also carries async context.

Required rule:

- `VThread.run`, promise reactions, await continuations, timers, and other host-targeted callbacks capture an `AsyncContextSnapshot*` at creation or registration time
- the destination vThread installs that snapshot before entering JavaScript and restores the previous execution scope on return, throw, or async suspension
- resolving or waking work from another thread does not overwrite the already captured snapshot

This keeps AsyncLocalStorage and Node-compatible `async_hooks` aligned with logical async causality rather than with whichever backing thread last touched the resource.

The authoritative async-context details live in `docs/architecture/async-context.md`.

## Synchronization Primitives And Memory Ordering

The runtime must expose explicit synchronization for shared mutable state. The minimum semantic set is:

- **`Mutex`**
  - exclusive mutual exclusion
  - unlock on one thread happens-before a later successful lock on another
- **`RwLock`**
  - multiple readers or one writer
  - writer release happens-before later reader or writer acquisition
- **`ConditionVariable`**
  - paired with a mutex
  - wait atomically releases the mutex and parks the vThread's backing thread in a collector-visible wait state, then reacquires before returning
- **`Semaphore`**
  - permit-count synchronization
  - permit release publishes preceding writes to a waiter that acquires that permit
- **channels/mailboxes**
  - FIFO communication objects
  - send publishes to receive with release/acquire ordering
  - message payloads obey the same value semantics as `VThread.run`: primitives by value, heap values by shared reference
  - the first runtime slice exposes an owner-bound `VThreadMailbox<T>` whose buffered messages remain collector-visible until a receive callback takes ownership on the destination vThread
- **atomics**
  - explicit ordered operations for memory locations that need lock-free coordination
  - ordinary object-field or environment-slot access is not silently upgraded into an atomic operation

Critical semantic boundary:

- unsynchronized conflicting mutable access across vThreads is still a program race
- ts4 must preserve heap integrity and GC correctness even in the presence of such races
- ts4 does **not** promise deterministic higher-level language results for racy accesses that the programmer failed to synchronize

The current runtime slice now implements these primitives in `runtime/sync.rs` with FIFO waiter discipline for mutexes and semaphores, writer-fair queueing for `RwLock`, condition-variable wait queues that preserve wake order plus cooperative interruption recovery, and ownership/wait snapshots intended to feed the later stall/deadlock diagnostics work.

## Explicit Transfer Modes On Top Of The Shared-Heap Default

The default vThread and mailbox contract remains shared-reference semantics for heap values. That default does **not** prevent the runtime from exposing opt-in alternate transfer paths when a caller wants stronger structure around aliasing.

The first explicit transfer surfaces are:

1. **immutable-copy transport**
   - callers opt in explicitly rather than changing the default mailbox semantics
   - the send site captures a clone of the source value at publication time
   - later local mutation of the original source value does not affect the received snapshot
   - this is appropriate for configuration snapshots, frozen metadata, and other values that should cross a vThread boundary without introducing shared mutable aliasing
2. **explicit ownership transfer**
   - `VThreadOwned<T>` represents a locally attached resource or payload
   - `detach_for_transfer()` invalidates all local aliases of that handle and yields a one-shot `VThreadOwnedTransfer<T>`
   - the destination vThread reattaches by calling `into_owned()` or consumes the payload directly with `into_inner()`
   - detached handles must fail loudly on later access rather than silently reading stale state
   - this models the future "detached sender, attached receiver" behavior needed for transferable buffers and thread-affine native-resource handoff
3. **shared synchronized handles**
   - callers who want persistent shared identity with explicit coordination use wrappers backed by the runtime synchronization primitives
   - `VThreadShared<T>` exposes mutex-backed exclusive access
   - `VThreadSharedReadWrite<T>` exposes rwlock-backed shared reads plus exclusive writes
   - cloning one of these handles preserves shared identity, but every mutation or protected read still flows through the runtime's lock discipline and waiter/ownership snapshots

These modes are intentionally layered on top of the existing mailbox publication and GC-root contracts:

- they do not weaken the required release/acquire publication edge
- they do not bypass the mailbox's collector-visible buffering rules
- they do not change async-context capture rules for receives
- they simply make the aliasing contract of the payload explicit at the call site

## Shared External Resources

Heap wrappers for native resources may cross vThread boundaries, but the runtime must distinguish two classes:

1. **thread-neutral resources**
   - reference-counted or otherwise synchronized native state
   - may be shared directly if the wrapper's native implementation is concurrency-safe
2. **thread-affine resources**
   - resources whose correctness depends on one owning event loop or thread
   - foreign vThreads must access them through marshalled calls back to the owner rather than by raw direct mutation

This matters for future timers, I/O handles, and addon-owned external objects. Sharing the wrapper object by reference does not imply that every underlying native operation is legal from every thread.

## Cancellation, Shutdown, And Reuse

`VThreadTask.cancel(reason?)` is intentionally narrow in the first design:

- it returns `true` only if the task was still pending and was transitioned to `cancelled` before user code started
- it returns `false` once the task has started running or already settled
- cancelling a pending task rejects its handle with a cancellation error carrying the supplied reason

There is no preemptive interruption of arbitrary JavaScript already running on another thread. Forced stack unwinding would interact badly with ordinary JS cleanup, native frames, and GC bookkeeping.

The first runtime slice now adds a narrower cooperative interruption path for code that is already running on a vThread:

- the runtime may mark the **currently running callback on that vThread** as interrupted when shutdown enters `"cancel-pending"`
- generated/native code observes that request only at explicit interruption checkpoints rather than through forced unwinding
- runtime-owned `Mutex`, `RwLock`, `Semaphore`, and `ConditionVariable` waits poll the same interruption request while blocked so shutdown can bring a waiting task back to a cancellation boundary
- runtime-owned `HostWaitResource::wait()` now publishes explicit wait metadata through the shared `runtime/host_wait.rs` surface, wakes blocked waiters when the owner domain begins shutdown, and polls the same cooperative interruption request when the site is marked interruptible

`VThread.shutdown()` is explicit and terminal:

- it is idempotent
- it rejects new `run()` submissions immediately once shutdown begins
- it has two modes:
  1. **`"drain"`** (default)
     - all previously accepted tasks, due timers, and already-published continuations are allowed to finish
     - once the local queues reach quiescence, the backing thread exits
  2. **`"cancel-pending"`**
     - not-yet-started tasks and not-yet-fired timers are cancelled
     - the currently running callback and already-started promise chain are allowed to reach a safe quiescent point
     - no forceful preemption occurs

Reuse rule:

- a `VThread` is reusable for many tasks while in `cold`, `idle`, or `running`
- a `terminated` `VThread` is not reopened; callers create a new `VThread` instead

## Failure Propagation And Diagnostics

Ordinary JavaScript failure is task-scoped:

- a synchronous throw rejects the corresponding `VThreadTask`
- a rejected promise returned by the submitted callback rejects the same handle
- rejection reasons cross the boundary by ordinary JS value semantics, so heap-object identity is preserved

Stack-trace rule:

- cross-vThread failures must retain the remote execution stack
- diagnostics should also record the submission site as an async boundary
- awaiting or observing the handle on another thread should show one logical cross-thread async hop, not an unrelated local-only stack

Unhandled-failure rule:

- if a task failure is never observed through its handle, the runtime should surface an unhandled-rejection or uncaught-task diagnostic tagged with the originating vThread identity

Fatal boundary:

- a native crash, allocator corruption, or GC invariant violation is process-fatal, not merely task-fatal

## Dynamic Scheduling Within One VThread

Consider this shape:

```ts
const vt = new VThread();

let total = 0;

vt.run(() => {
    total += 1;
    setTimeout(() => {
        total += 1;
    }, 10);
});

vt.run(() => {
    total += 1;
});
```

Required guarantee:

- the bodies executed by `vt` and the timeout callback scheduled onto `vt` are serialized with respect to each other

Non-guarantee:

- code on the main thread or a different vThread touching `total` concurrently is still a race unless synchronized

## Fairness, Starvation, And Deadlock Diagnostics

Fairness requirements:

- accepted inbound tasks preserve FIFO order
- due timers are ordered by deadline, then by scheduling order for ties
- once a macrotask completes, the runtime may not indefinitely bypass older ready macrotasks in favor of newer ones
- once both queued macrotasks and due timers are ready, the scheduler alternates turns between those sources rather than letting one ready class monopolize the local loop

JavaScript-imposed starvation caveat:

- microtasks still drain to quiescence before the next macrotask
- user code that recursively schedules microtasks can therefore starve timers or later tasks, just as in other JavaScript runtimes
- long-running synchronous callbacks can also starve the local loop because the first design does not add hidden preemption

Required runtime response:

- do not violate JavaScript ordering just to "fix" starvation
- instead, provide low-noise diagnostics for long-running callbacks, deep microtask churn, queue growth, and blocked waits

Deadlock-diagnostics expectation:

- synchronization primitives should expose enough ownership/wait metadata for the runtime to report which vThread is blocked on which resource
- a deadlock or stall report should include vThread ID, currently executing task or wait site, owned locks, awaited channel/semaphore/condition, and queue depth
- the current mailbox runtime now satisfies this for blocked receives by publishing pending-receive wait durations and mailbox resource identity through `VThreadMailbox::snapshot()`, and `runtime/host_wait.rs` now exposes the same concrete wait/notify publication path for blocking foreign/addon/host-I/O waits; concrete filesystem/socket/event-backend handles still need to route their waits through that surface rather than relying on implicit idle-state inference

## Runtime Consequences

### GC

Every live vThread is a separate mutator for GC purposes.

That means ts4 needs:

- stack scanning or stack maps for each backing thread
- root publication for queued callbacks, timer entries, promise continuations, task handles, and closure environments owned by that vThread
- safepoint/handshake rules that can stop or coordinate every vThread

The current runtime slice now implements GC-visible publication and exact scanning for inbound task-queue roots, explicit async-callback records, task-handle completion roots, queued microtasks, queued promise/await continuations, one-shot timer entries, and active interval-handle roots via `runtime/gc/vthread_roots.rs` and the integrated `runtime/vthread.rs` event-loop lifecycle.

### Allocator

Per-vThread local allocation buffers are still desirable, but heap sharing means cross-thread publication rules matter.

### Debugging

The debugger and crash reporter need to understand:

- which vThread owns which task queue
- which backing thread is running which callback
- how async stack traces cross vThread boundaries
- when a vThread is idle, blocked in a runtime wait, or shutting down

## Explicit Non-Goals

The initial vThread model should not assume:

- work stealing
- M:N scheduling
- transparent race elimination
- actor isolation by default
- structured clone as the default submission model
- preemptive cancellation of arbitrary running JavaScript
- lock-free magic for all shared-memory problems

The value proposition is explicit parallelism with predictable local serialization, not hidden scheduler cleverness.
