# Allocator Geometry, Regions, And Memory Policy

## Decision Summary

ts4 will use the following first-shipping allocator policy:

- the shared heap is divided into **2 MiB region-aligned virtual extents**
- the allocator commits and decommits memory in **64 KiB heap pages**
- young-generation hot-path allocation uses **per-vThread bump-pointer LABs**
- old-generation and pinned-space small objects use **size-classed runs**, not per-type arenas
- the first shipping small-object size classes are:
  - `16, 24, 32, 40, 48, 56, 64`
  - `80, 96, 112, 128, 160, 192, 224, 256`
  - `320, 384, 448, 512, 640, 768, 896, 1024`
  - `1280, 1536, 1792, 2048, 2560, 3072, 3584, 4096`
  - `5120, 6144, 7168, 8192`
- objects larger than **8 KiB** but at most **128 KiB** allocate from whole-page spans inside a region
- objects larger than **128 KiB** allocate in the **large-object space (LOS)**
- remembered sets use **per-region 512-byte cards** plus per-vThread dirty-card buffers
- metadata, allocator bookkeeping, card tables, and tracing tables live in **non-GC metadata arenas**
- the allocator prefers **sharded locks and thread-local fast paths**; lock-free queues are not the default design
- NUMA locality is **home-node first** with global fallback, not object migration
- ordinary heap OOM is handled by **minor GC -> major GC request -> emergency stop-the-world recovery -> fatal OOM**
- allocator telemetry and fragmentation thresholds are part of the architecture contract, not an optional debugging add-on

This complements `docs/architecture/gc-design.md`: that document freezes the collector family and invariants, while this document freezes the allocator geometry, refill policy, remembered-set publication path, paging policy, and locality rules that the collector depends on.

## Goals And Constraints

The allocator has to satisfy the already frozen runtime constraints:

1. Multiple live `VThread`s allocate concurrently against one shared heap.
2. The young generation moves; the old generation, pinned space, and LOS are non-moving in the first shipping design.
3. AOT code, JIT code, runtime helpers, and native interop all need one coherent object/address policy.
4. Shared-heap JavaScript semantics mean cross-thread publication is normal; allocation and remembered-set publication must therefore have explicit ordering rules.
5. The allocator must expose measurable pause, locality, fragmentation, and OOM behavior instead of hiding behind vague "the OS will handle it" assumptions.

That rules out both extremes:

- a single global heap lock on every allocation
- a maze of speculative per-type arenas that would have to be redesigned once the GC, JIT, and addon ABI mature

## Core Allocation Units

The allocator uses four nested units:

1. **Virtual extent:** a 2 MiB, 2 MiB-aligned reservation acquired from the OS.
2. **Heap page:** a 64 KiB commit/decommit unit inside an extent.
3. **Run/span:** one or more contiguous heap pages dedicated to one allocation regime.
4. **LAB:** a thread-local bump-allocation window carved from an eden or promotion run.

The 2 MiB extent size is intentional:

- it is large enough to amortize region metadata and TLB churn
- it lines up with common huge-page granularities without forcing huge pages everywhere
- it gives the collector a stable unit for region ownership, remembered-set/card-table metadata, and sweeping telemetry

The 64 KiB heap page is the first shipping internal paging unit because it is:

- coarse enough to avoid pathological VM call frequency
- fine enough to decommit cold spans without waiting for entire 2 MiB extents to empty
- large enough that per-page metadata remains small relative to payload

## Region Roles

Every extent has one space role for its active lifetime:

- **eden extent:** bump allocation for young objects through per-vThread LABs
- **survivor extent:** evacuation targets for young objects that remain young
- **old extent:** non-moving old-generation storage
- **pinned extent:** non-moving storage for address-sensitive objects that are not simply "large"
- **LOS extent:** one or more large objects tracked at page-span granularity

Role changes happen only at collector-controlled boundaries. The mutator fast path never retags an extent on the fly.

## Size Classes And Slab Geometry

### Small Objects

For old-space and pinned-space small objects, the first shipping size-class table is:

| Class set | Slot sizes |
| --- | --- |
| Tiny | `16, 24, 32, 40, 48, 56, 64` |
| Small | `80, 96, 112, 128, 160, 192, 224, 256` |
| Medium | `320, 384, 448, 512, 640, 768, 896, 1024` |
| Large-small | `1280, 1536, 1792, 2048, 2560, 3072, 3584, 4096, 5120, 6144, 7168, 8192` |

These are **size classes**, not per-type arenas. Multiple metadata kinds may occupy the same class as long as they share size/alignment requirements. That keeps the allocator compact and benchmarkable while preserving the object-model rule that type identity comes from metadata, not from where an object happened to allocate.

### Runs

Runs are dedicated to exactly one size class at a time:

- classes up to **2048 bytes** use **one 64 KiB page per run**
- classes above **2048 bytes** and up to **8192 bytes** use **two-page (128 KiB) runs**

Run-local metadata tracks:

- slot size
- total slot count
- live slot count
- free bitmap or free-index stack
- owning region/extent
- whether the run is currently eligible for decommit when emptied

Run metadata lives in the allocator bookkeeping arena, not inline in object bodies.

### Medium Objects

Objects larger than **8192 bytes** but not larger than **131072 bytes** allocate from whole-page spans inside old or pinned extents:

- `8193..65536` bytes consume one full heap page
- `65537..131072` bytes consume two contiguous heap pages

These objects bypass slot bitmaps and use span descriptors instead. This avoids pathological internal fragmentation from pretending a 48 KiB object is a "small-object class" while still keeping it out of the LOS.

### Why Not Per-Class Arenas

Per-class or per-metadata arenas remain a benchmark topic, not the first shipping design. The frozen default is **per-size-class runs inside GC regions** because:

- the GC already reasons in regions/extents
- metadata identity and tracing descriptors do not require type-specific arenas
- per-class arenas would multiply fragmentation and sweeping policy complexity before measurements justify it

That benchmark now exists in `docs/architecture/allocator-benchmarks.md` with a runnable harness in `benchmarks/allocator/arena_partition_bench.rs`. Under the frozen run geometry in this document, the current scenarios keep the default decision unchanged: per-size-class partitioning lowers average and peak committed bytes relative to per-class arenas, with the biggest win appearing when different metadata kinds phase through the same slot sizes over time.

## Young LABs And Slow-Path Refill

Young allocation is bump-pointer allocation out of per-vThread LABs.

Each live mutator owns:

- one active **eden LAB**
- one standby eden refill descriptor
- temporary **promotion LABs** during evacuation into survivor or old extents

### Eden LAB Refill

The refill policy is:

1. Fast path bumps `cursor` if `cursor + size <= limit`.
2. On exhaustion, the mutator requests a new slice from the current eden extent.
3. Slices are at least **32 KiB**, rounded up to the request size, and capped at **256 KiB** so one vThread cannot hoard an entire eden extent.
4. If the current eden extent cannot satisfy the slice, the mutator acquires a fresh eden extent from the home-node nursery pool.
5. If the nursery pool is empty, the runtime triggers the normal young-pressure slow path: minor collection first, nursery growth second if policy allows.

Unused LAB tail bytes are recorded as allocator waste on refill or thread park; they are not silently lost.

### Promotion LABs

Minor GC workers use the same pattern for survivor and promotion targets:

- survivor promotion uses bump-pointer LABs in survivor extents
- direct-to-old promotion uses bump-pointer LABs inside old extents reserved for evacuation targets

Those promotion LABs are collector-owned, not mutator-owned, and disappear once evacuation completes.

### Publication Ordering

Handing a fresh LAB to a mutator is a **release** publication of:

- the committed page range
- the extent ownership metadata
- the remembered-set/card-table side metadata for that extent

The mutator's first allocation load is the matching **acquire** edge. This keeps the allocation path consistent with the repository-wide rule that cross-thread publication must be explicit.

## Remembered Sets And Card Publication

The first shipping remembered-set geometry is:

- **512-byte cards**
- **1 byte per card**
- one card table per old, pinned, or LOS extent that can contain reference fields

For a 2 MiB extent, that yields a 4096-byte card table, which is small enough to keep side metadata compact while still being precise enough for nursery rescanning.

### Barrier Path

The post-write generational barrier works like this:

1. Inline fast path computes the target extent and card index from the destination address.
2. The barrier dirties the card byte.
3. If the card transitioned from clean to dirty, the slow path appends the card index to a per-vThread dirty-card buffer for that extent shard.
4. Buffer flush to the extent's dirty-card summary is published with **release** ordering.
5. Minor-collection preparation snapshots those buffers with **acquire** ordering before scanning.

This avoids per-store global synchronization while still giving the collector a precise "which cards became dirty" publication path.

The allocator does **not** use per-object remembered sets in the first shipping design. Card tables scale better with regional sweeping, promotion, and telemetry.

## Large-Object Allocation And Reclamation

Objects larger than **128 KiB** go to the LOS.

LOS policy:

- allocation granularity is whole heap pages
- objects are individually described by span metadata
- LOS objects are never evacuated by the young collector
- LOS reclamation occurs after marking proves the object unreachable
- adjacent free LOS spans are coalesced before the allocator asks the OS to decommit or release memory

Large objects that are also address-sensitive for native or tooling reasons still use LOS span metadata; pinning changes telemetry and ownership bookkeeping, not the physical fact that the object already lives in a non-moving space.

Types whose payload is entirely external or non-reference-bearing may skip per-card remembered-set side metadata, but the decision comes from type metadata, not from ad hoc allocation call sites.

## Page Commit/Decommit Policy

The allocator reserves address space in 2 MiB extents and commits 64 KiB heap pages on demand.

### Commit Rules

- eden pages commit during LAB refill
- survivor/old/pinned pages commit when an evacuation span or run becomes active
- LOS pages commit for the requested span plus guard/alignment requirements

### Decommit Rules

- fully empty eden extents beyond the current nursery reserve target may be decommitted immediately after a minor GC
- empty old or pinned runs are decommitted only after they remain unused through at least one collector-controlled quiescent pass, to avoid commit/decommit thrash
- an entirely empty old, pinned, or LOS extent is eligible for full decommit or release back to the OS

The allocator never depends on transparent overcommit as a correctness mechanism. Committed bytes, reserved bytes, and releasable bytes are tracked explicitly.

## Huge-Page Usage Policy

Huge pages are **not mandatory** in the first shipping design.

The default policy is:

- **disabled** for eden, because nursery churn and frequent decommit make huge pages a bad fit
- **allowed as an opt-in optimization** for long-lived densely committed old or LOS extents
- **allowed** for large read-mostly metadata mappings such as immutable type/trace tables if the host platform can back them efficiently

This keeps the ABI and allocator geometry independent of huge-page availability while preserving a clear optimization path once measurements exist.

## NUMA And Core-Local Allocation Policy

The allocator is **NUMA-aware but not migration-happy**.

### Home-Node Rule

Each `VThread` is assigned a home NUMA node when its backing OS thread starts. Fast-path allocation prefers:

1. current LAB
2. home-node extent pool
3. global fallback pool

Objects do not migrate between nodes simply because a different thread reads them later. Shared-heap JavaScript semantics preserve identity; locality is best-effort, not a reason to rewrite object ownership rules.

### Cross-Node Coordination

- remote frees and emptied-run returns are batched to the owning node's allocator shard
- dirty-card publication is allowed cross-node, but buffer flushes remain batched
- collector threads may sweep any node, but ownership metadata still identifies the node-local shard responsible for reuse decisions

On single-node hosts or hosts where NUMA topology is unavailable, the policy collapses to one logical node with no semantic change.

## Metadata Allocation And Lifetime Management

The allocator uses three non-GC metadata arenas:

1. **Immutable metadata arena**
   - `TypeMetadata`
   - tracing descriptors
   - fixed-field layout tables
   - reflection/debug-name tables
   - lifetime: process or loaded-image lifetime
2. **Code-lifetime metadata arena**
   - JIT stack maps
   - code-to-metadata descriptors
   - relocation and patchpoint side data
   - lifetime: tied to AOT image unload or JIT code-cache epoch reclamation
3. **Allocator bookkeeping arena**
   - extent descriptors
   - run/span descriptors
   - card tables
   - free bitmaps
   - telemetry buffers
   - lifetime: manually managed; reclaimed only when the owning region data is quiescent

None of these arenas are ordinary GC heap spaces. They may contain handles or explicit managed references only through the contracts already frozen in the handle-scope and GC documents.

## Synchronization Strategy And The Lock-Free Rule

The first shipping allocator uses lock-free machinery only where it is structurally unavoidable or already thread-local:

- bump-pointer LAB allocation
- atomic slice reservation inside an already-owned extent
- card-byte dirtying

Central structures use **sharded locks**:

- per-node extent pools
- non-empty run lists
- empty-run return lists
- LOS free-span trees
- decommit queues

This is deliberate. The repository should not assume lock-free queues are automatically better than sharded locks for allocator slow paths. The hot path is already thread-local. The remaining coordination points are infrequent enough that simplicity and observability win until benchmarks prove otherwise.

If future measurements justify it, remote-free or extent-handoff queues may become lock-free without changing the object header, tracing ABI, or GC invariants.

## OOM Handling And Emergency GC

Allocation failure follows one mandatory escalation ladder:

1. retry local refill
2. retry from home-node pool
3. retry from global pool
4. trigger or join **minor GC** if young pressure is implicated
5. request **major GC** if old-space, LOS, or fragmentation pressure is implicated
6. run **emergency stop-the-world recovery** if allocation still cannot proceed
7. if recovery fails, terminate with **fatal OOM**

The first shipping runtime does **not** promise recoverable heap OOM for arbitrary JS allocation sites. Pretending otherwise would force speculative rollback and partial-runtime states before the allocator/collector implementation is mature enough to guarantee them safely.

Metadata-arena exhaustion is also fatal unless a future subsystem defines a narrower recoverable contract explicitly.

## Allocator Telemetry, Sampling, And Fragmentation Gates

Allocator telemetry is part of the design contract.

### Mandatory Counters

The runtime must expose at least:

- allocated bytes and allocation rate by space
- LAB refill count, refill latency, and abandoned-tail waste
- committed, reserved, and decommittable bytes by node and by space
- per-size-class run occupancy
- dirty-card counts and flush counts
- LOS live bytes, free bytes, and coalescing events
- OOM escalation counts by stage

### Sampling

Hot-path allocation sampling defaults to **1 / 1024 allocations**, with `0` meaning disabled and other valid rates required to be powers of two. The sampling rate is runtime-configurable but must be reported in diagnostics so measurements stay comparable.

### Fragmentation Definitions And Gates

The first shipping thresholds are:

- **size-class internal fragmentation:** under **12%** steady-state on representative allocator benchmarks
- **old + LOS external fragmentation:** under **20%** steady-state, matching the GC design target
- **LAB abandoned-tail waste:** under **5%** of total young allocated bytes on representative server workloads
- **pinned-space share:** warn when pinned committed bytes exceed **10%** of total committed managed-heap bytes

These are engineering gates, not marketing claims. Breaching them should emit diagnostics and fail allocator-focused perf gates once the benchmark harness exists.

## Consequences And Remaining Work

This document closes the allocator-policy design gap without pretending implementation is done.

What is now frozen:

- extent/page/run/LAB geometry
- size-class table and medium/large cutovers
- remembered-set/card publication path
- page commit/decommit and huge-page policy
- NUMA locality policy
- metadata arena split and lifetime
- lock-free versus sharded-lock default
- OOM escalation ladder
- allocator telemetry and fragmentation gates

What still remains:

- implement the allocator and collector machinery that obeys this contract
- feed live allocator telemetry and real traces into the existing arena-partition benchmark once the allocator exists
- validate the numeric thresholds against real workloads once the runtime exists
