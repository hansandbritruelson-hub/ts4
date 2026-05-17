# Host Event Backend And Poller Boundary

## Decision Summary

ts4's first-shipping host event backend policy is:

- **Darwin/BSD:** `kqueue`
- **Linux/Android:** `epoll`
- **Windows:** `IOCP`

The runtime-facing boundary stays backend-neutral even though each platform backend uses its own native wait/completion primitive under the hood.

That boundary is responsible for:

1. registering readiness interest against host resources without exposing backend-specific flags to the rest of the runtime
2. blocking in a native-safe, interruptible wait that publishes diagnostics through `runtime/host_wait.rs`
3. translating ready events into `runtime/host_async.rs` completions that re-enter the owning vThread with the already-frozen async-context and GC-rooting rules
4. providing an explicit wake path so vThread shutdown and runtime teardown can break blocked host waits without inventing a second control plane

This builds on:

- `vthread-model.md` for per-vThread event-loop ownership and shutdown semantics
- `async-context.md` for callback resource capture/install rules
- `addon-abi.md` for addon-originated async-resource delivery

## Goals And Constraints

The host event backend layer has to satisfy all of these constraints at once:

1. preserve the existing `HostWaitSite` / `HostAsyncCompletion` / `VThread` contracts instead of bypassing them
2. keep the per-platform wait primitive swappable without leaking `kqueue`, `epoll`, or `IOCP` details into higher runtime layers
3. let blocked poll threads appear in diagnostics and participate in shutdown wakeups
4. keep completion delivery on explicit home domains so AsyncLocalStorage and `async_hooks` continue to follow logical async resources rather than raw kernel threads
5. leave room for filesystem, socket, DNS, timer, and addon-backed waits to share one backend-neutral readiness boundary later

That means the host event backend layer cannot:

- publish callbacks directly onto arbitrary worker threads
- use backend-private handles as user-visible async-resource identities
- force higher runtime layers to understand `EVFILT_*`, `epoll_event`, or `OVERLAPPED` details
- invent a second async callback path that skips `HostAsyncCompletion`

## Backend-Neutral Runtime Surface

The first frozen logical surface is:

```rust
enum HostEventBackendKind {
    Kqueue,
    Epoll,
    Iocp,
}

struct HostEventInterest {
    readable: bool,
    writable: bool,
    one_shot: bool,
}

struct HostEventToken(u64);

struct HostEvent {
    token: HostEventToken,
    readable: bool,
    writable: bool,
    wake: bool,
    eof: bool,
    error_code: Option<i32>,
}
```

Important semantic rules:

1. `HostEventToken` is runtime-owned identity for one registration slot, not a raw fd or platform handle.
2. `HostEventInterest` only exposes ts4-owned readiness intent (`readable`, `writable`, `one_shot`).
3. `HostEvent` is the normalized ready record returned from a poll cycle. Multiple native readiness records for one token may merge into one runtime event.
4. One reserved wake token exists per poller so shutdown or control-plane wakeups look like ordinary ready events instead of hidden side channels.

## Per-Platform Policy

### Darwin/BSD: `kqueue`

`kqueue` is the first implemented runtime slice because it is the native readiness API on macOS and the current repository environment is already exercising Darwin-focused runtime work.

Required usage:

- `EVFILT_READ` / `EVFILT_WRITE` for fd readiness
- `EV_ONESHOT` for one-shot delivery when requested
- `EVFILT_USER` for explicit wakeups and shutdown breaks

The initial runtime slice intentionally limits itself to readiness plus wakeup handling. Higher-level async filesystem and socket primitives remain follow-on work that should reuse the same poller rather than inventing new wait paths.

### Linux/Android: `epoll`

The Linux/Android backend uses `epoll` with:

- `EPOLLIN` / `EPOLLOUT` readiness
- one-shot re-arm when requested
- `eventfd` explicit wake integration for shutdown/control wakes

The normalization contract stays identical to the `kqueue` path.

### Windows: `IOCP`

Windows now uses `IOCP` as the first-class backend, not `select`/`poll`.

The runtime still needs the same normalized outcomes:

- backend-owned registration identity
- explicit completion routing onto a home vThread
- a wake/shutdown path that can break a blocked wait

The current runtime slice creates one completion port per poller, uses `PostQueuedCompletionStatus` for explicit wake/control packets, allows handle association on the same token/interest boundary used by other platforms, and exposes a runtime-owned posted-completion path so focused tests can validate normalization/telemetry/async-callback routing before filesystem and socket primitives land.

## Integration With `host_wait`, `host_async`, And vThreads

The control flow is:

1. A readiness-backed host primitive registers interest with the backend-neutral poller, while a regular-file primitive submits blocking work onto the runtime-owned filesystem worker pool.
2. The polling thread or filesystem worker enters a native-safe wait and publishes that blocked state through `HostWaitResource` / `HostAsyncCompletion`.
3. The backend returns one or more normalized `HostEvent` records, or the filesystem worker produces a completed operation result.
4. The owning runtime code turns that ready event or completed filesystem result into a `HostAsyncCompletion`.
5. `HostAsyncCompletion` queues the JavaScript-visible callback back onto the owning vThread with the captured async-context snapshot and GC-visible queued roots.

This preserves a single callback publication path for:

- runtime-owned I/O completions
- addon-originated async completions
- regular-file filesystem completions that cannot rely on readiness notifications
- future socket readiness bridges

## Shutdown And Wake Semantics

Blocked backend waits must be explicitly wakeable.

Frozen rules:

1. Every poller owns one reserved wake token.
2. vThread shutdown observers trigger the poller's wake path before teardown waits on worker exit.
3. The blocked wait is still visible through `HostWaitSnapshot` until the poll cycle unwinds.
4. A wake event is a real returned `HostEvent`, so callers can distinguish an ordinary resource-ready event from a shutdown/control wake without relying on hidden global state.

## Stream Backpressure And Ordered Write-Side Semantics

Long-lived socket and file streams need explicit backpressure instead of relying on "best effort" worker-pool timing.

The first frozen stream contract is:

1. write-side operations (`write`, write-side `shutdown`, and `close`) linearize on one per-handle ordered sequence, so later queued writes cannot overtake earlier ones
2. each stream handle tracks pending write bytes and pending write operations across both queued and currently running work
3. backpressure uses high/low watermark hysteresis: pressure turns on once pending bytes exceed the high watermark and only clears once pending bytes drain to or below the low watermark
4. drain publication is explicit: stream handles expose a snapshot of pending bytes/operations plus a waitable relief point, and the drain counter advances only on pressured-to-unpressured transitions
5. read-side operations remain outside that write-side sequence so full-duplex request/response traffic can still make progress while writes are queued

This preserves the existing `HostAsyncCompletion` / vThread callback path while making stream semantics explicit enough for future readiness-driven steady-state networking.

## Current Repository Slice

The current Rust implementation slice now includes:

- `runtime/host_event.rs` with backend selection policy and normalized readiness records
- a real `kqueue`-backed poller for Darwin/BSD with `EVFILT_USER` wakeups
- a real `epoll`-backed poller for Linux/Android with `eventfd` wakeups and one-shot re-arm support
- a real `IOCP`-backed poller for Windows with `PostQueuedCompletionStatus` wakeups, handle association, runtime-owned posted-completion normalization for focused coverage, and connected-socket completion routing for steady-state stream waits
- wait-state publication through `runtime/host_wait.rs`, including timeout-aware waits for shared host/addon/I/O wait sites
- shutdown wake integration through the vThread shutdown-observer path
- concrete `HostAsyncCompletion` routing from ready host events back onto the owning vThread with preserved async-context ancestry
- race-free host/addon completion telemetry that captures the owner vThread's task-queue backlog at callback acceptance time instead of sampling after the worker may already have dequeued the callback
- owner-vThread ready-turn fairness so queued host/addon callbacks and due timers alternate once both are ready instead of burying timer-ready work behind an arbitrarily deep callback backlog
- `runtime/host_fs.rs` with a dedicated worker pool for blocking regular-file operations, whole-file read/write, handle open/read/write/flush/close, ordered file-handle write/flush/close sequencing, per-handle high/low watermark backpressure snapshots plus waitable drain relief, metadata lookup, rename, directory creation, file removal, deterministic directory enumeration, per-request/runtime telemetry, timed join surfaces, and pending-only queued-request cancellation on top of that same completion path
- `runtime/host_net.rs` with a dedicated worker pool for DNS lookup plus TCP listener bind/accept, outbound connect, stream read/write/shutdown/close primitives, ordered write-side sequencing for queued writes/shutdown/close, per-stream high/low watermark backpressure snapshots plus waitable drain relief, per-request/runtime telemetry, pending-only queued-request cancellation, a Unix steady-state path that flips connected sockets to nonblocking mode and waits on `runtime/host_event.rs` readability/writability before retrying long-lived read/write operations, and a Windows steady-state path that associates connected sockets with the same `IOCP` poller boundary and consumes overlapped `WSARecv` / `WSASend` completions through that shared host-event wait path
- low-noise poller telemetry for poll latency, wake/error/ready-event counts, and current/max registration depth
- focused integration coverage proving readiness polling, deregistration, wakeups, async callback routing, filesystem callback routing, DNS/TCP callback routing, ordered stream write-side sequencing, and the new host-I/O telemetry contract
- replayable host-network benchmarks in `benchmarks/host/net_bench.rs` plus `scripts/run-host-net-benchmarks.rs` that measure high-connection-count connection churn and steady-state loopback stream throughput over the same `HostNetRuntime` / `host_event` ownership boundary while emitting queue-depth, in-flight, and readiness-wait telemetry through the native benchmark-report path

Follow-on work should extend this worker-pooled stream/backpressure slice from the current Unix-readiness and Windows-`IOCP` per-stream waiters toward higher-throughput shared-poller steady-state networking, while keeping long-lived stream semantics on the same host-event / host-async ownership boundary instead of inventing a parallel callback path.
