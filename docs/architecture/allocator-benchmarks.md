# Allocator Arena-Partition Benchmarks

## Decision Summary

The first allocator benchmark slice keeps **per-size-class runs** as the default old-space and pinned-space partitioning policy.

Under the frozen allocator geometry from `docs/architecture/allocator-design.md`, a deterministic arena-partition harness shows that per-size-class partitioning materially reduces committed-memory overhead versus per-metadata/per-class partitioning:

| Scenario | Avg committed delta | Peak committed delta |
| --- | ---: | ---: |
| `request-lifecycle` | `-11.1%` | `-11.1%` |
| `phase-shifted-hot-classes` | `-63.7%` | `-58.3%` |
| `pinned-wrapper-churn` | `-11.0%` | `-13.8%` |
| Overall | `-19.5%` | `-20.3%` |

That is enough evidence to keep the allocator design anchored on size classes rather than reopening per-class arenas as the first-shipping default.

## Scope

This benchmark is intentionally about **allocator geometry and fragmentation**, not whole-runtime throughput:

- it models the frozen size-class table from `allocator-design.md`
- it uses the same **64 KiB** and **128 KiB** run geometry
- it includes empty-run quiescent retention windows
- it compares **partition-by-size-class** versus **partition-by-metadata kind**
- it measures committed bytes, retained-empty-run bytes, and run slack under churn

It does **not** claim to replace future end-to-end JS/TS runtime measurements. What it now does have is a Rust-native old-space/pinned-space capture path built on the real `GcController` / `SweepHeap` slice, so the same harness can compare synthetic workloads with live allocator-event traces emitted by the current runtime prototype.

## Harness

- Source: `benchmarks/allocator/arena_partition_bench.rs`
- Shared trace ABI: `runtime/gc/allocator_trace.rs`
- Runner: `scripts/run-allocator-benchmarks.rs`
- Sample traces: `benchmarks/allocator/traces/*.trace`

Run everything with:

```bash
cargo run --bin run-allocator-benchmarks -- --validate
```

The `--validate` mode enforces the key design expectation that size-class partitioning stays at or below per-class partitioning on average and peak committed bytes for the benchmarked scenarios, and it round-trips the workloads through the shared trace serializer/parser so the replay path stays bit-for-bit aligned with both the built-in generator and the live runtime-capture path.

## Telemetry Trace Replay

The harness now accepts allocator-event traces in addition to its built-in synthetic workloads:

```bash
cargo run --bin run-allocator-benchmarks -- \
  --trace benchmarks/allocator/traces/phase_shifted_sample.trace \
  --trace benchmarks/allocator/traces/pinned_wrapper_sample.trace
```

The benchmark now has both sides of that bridge:

- it still accepts standalone trace files through `--trace`
- it now also captures **live old-space telemetry** from the real Rust `GcController` / `SweepHeap` runtime slice with `--live-old-space`

Run the live capture mode with:

```bash
cargo run --bin run-allocator-benchmarks -- --validate --live-old-space --all
```

In that mode, the harness:

1. builds the deterministic workload stream for each built-in scenario
2. executes that stream through the real old-space/pinned-space allocation and sweep code
3. emits the shared line-oriented allocator trace format from the runtime-observed alloc/free events
4. replays that captured trace through the partition-policy simulator

This is still not the same thing as running full JS/TS programs, but it is now a real old-space telemetry rerun over the repository's current Rust allocator/GC prototype rather than a synthetic-only placeholder.

### Trace Format

The trace format is deliberately line-oriented and easy for a future Rust allocator to emit without dragging in JSON or ad hoc post-processing:

```text
ts4-allocator-trace-v1
name phase-shifted-sample-trace
description Small replay trace that phases metadata kinds through shared size classes.
active_ticks 6
total_ticks 10
empty_run_quiescent_ticks 2
type 0 Reaction80A 73
alloc 0 1 0
free 2 1
```

Required records:

- `name <identifier>`
- `description <free text>`
- `active_ticks <count>`: the sampled window used for steady-state averages
- `total_ticks <count>`: full replay length, including any tail needed to observe empty-run retirement
- `empty_run_quiescent_ticks <count>`: the retention window before empty runs decommit
- `type <type_id> <debug_name> <requested_bytes>`
- `alloc <tick> <object_id> <type_id>`
- `free <tick> <object_id>`

Lines starting with `#` are ignored. Type identifiers are trace-local; object identifiers must stay unique enough for matching `free` records.

## Compared Policies

### Size-Class Partitioning

- one partition per frozen slot size
- different metadata kinds share runs when they map to the same slot size
- type identity still comes from metadata, not allocation origin

### Per-Class Partitioning

- one partition per metadata kind
- objects that share the same slot size still cannot reuse each other's runs
- this is the main source of extra fragmentation under churn and phase shifts

## Metrics

The harness emits:

- **avg committed**: primary steady-state memory-cost signal
- **peak committed**: burst worst case
- **avg empty**: bytes retained in empty-but-not-yet-decommitted runs
- **avg slack**: unused bytes in non-empty runs
- **committed-over-live**: committed-byte overhead relative to requested live payload
- **internal fragmentation**: slot rounding overhead only

The primary decision metric is committed-byte overhead, because per-class partitioning mainly loses by splitting reuse pools, not by changing size-class rounding.

## Scenarios

### `request-lifecycle`

Closure environments, promise records/reactions, timers, request contexts, and buffer/addon wrappers churn together on hot request paths. This is the closest thing in the current repository to a realistic mixed server allocation pattern.

### `phase-shifted-hot-classes`

Different metadata kinds rotate through the same `80`, `96`, `128`, and `160` byte slot sizes. This isolates the cost of per-class partitioning when hot type mixes shift over time instead of remaining perfectly stationary.

### `pinned-wrapper-churn`

Pinned and medium-size wrapper objects force the two-page run path and longer quiescent reuse windows. This checks that the size-class win still holds once the allocator is operating on larger small-object classes.

## Current Results

### Synthetic workload results

| Scenario | Policy | Avg committed | Peak committed | Avg empty | Avg slack | Peak runs | Peak partitions |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `request-lifecycle` | size-class | `512.0 KiB` | `512.0 KiB` | `0.0 KiB` | `419.4 KiB` | `8` | `8` |
| `request-lifecycle` | per-class | `576.0 KiB` | `576.0 KiB` | `0.0 KiB` | `483.4 KiB` | `9` | `9` |
| `phase-shifted-hot-classes` | size-class | `278.8 KiB` | `320.0 KiB` | `0.7 KiB` | `139.5 KiB` | `5` | `4` |
| `phase-shifted-hot-classes` | per-class | `768.0 KiB` | `768.0 KiB` | `0.0 KiB` | `629.1 KiB` | `12` | `12` |
| `pinned-wrapper-churn` | size-class | `3025.6 KiB` | `3200.0 KiB` | `29.6 KiB` | `402.8 KiB` | `25` | `4` |
| `pinned-wrapper-churn` | per-class | `3399.2 KiB` | `3712.0 KiB` | `32.3 KiB` | `770.1 KiB` | `29` | `8` |

### Live old-space telemetry rerun

Measured with:

```bash
cargo run --bin run-allocator-benchmarks -- --validate --live-old-space --all
```

The live capture path currently uses explicit sweep cadence at `max(empty_run_quiescent_ticks / 2, 4)` ticks, captures `request-lifecycle` and `phase-shifted-hot-classes` through the real old-space path, and captures `pinned-wrapper-churn` through the real pinned-space path before replaying the emitted trace through the partition simulator.

| Scenario | Policy | Avg committed | Peak committed | Avg empty | Avg slack | Peak runs | Peak partitions |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `request-lifecycle-live-old-space` | size-class | `512.0 KiB` | `512.0 KiB` | `0.0 KiB` | `412.4 KiB` | `8` | `8` |
| `request-lifecycle-live-old-space` | per-class | `576.0 KiB` | `576.0 KiB` | `0.0 KiB` | `476.4 KiB` | `9` | `9` |
| `phase-shifted-hot-classes-live-old-space` | size-class | `308.1 KiB` | `384.0 KiB` | `1.3 KiB` | `159.2 KiB` | `6` | `4` |
| `phase-shifted-hot-classes-live-old-space` | per-class | `768.0 KiB` | `768.0 KiB` | `0.0 KiB` | `620.1 KiB` | `12` | `12` |
| `pinned-wrapper-churn-live-old-space` | size-class | `3336.1 KiB` | `3584.0 KiB` | `19.8 KiB` | `546.2 KiB` | `28` | `4` |
| `pinned-wrapper-churn-live-old-space` | per-class | `3604.2 KiB` | `3968.0 KiB` | `25.8 KiB` | `805.3 KiB` | `31` | `8` |

Overall live rerun deltas:

- avg committed: `-16.0%`
- peak committed: `-15.7%`

Two takeaways matter most:

1. The size-class policy wins in every scenario on both average and peak committed bytes.
2. The biggest gap still appears when hot metadata mixes change over time, which is exactly where per-class arenas strand reusable capacity behind metadata boundaries.
3. The live old-space rerun preserves the same conclusion as the synthetic model: adding real sweep cadence and pinned-space capture changes the absolute numbers, but it does not overturn the size-class decision.

## Interpretation

This benchmark does **not** prove the allocator is implemented or production-ready. It proves something narrower and still valuable:

- the repository now has a concrete harness for the exact checklist item that asked whether per-class arenas deserve to replace per-size-class runs
- that harness now has a shared trace ABI plus a real old-space/pinned-space capture path through the current Rust GC prototype
- the current evidence says **no**
- future work should spend effort on compiled-program trace capture, GC interaction, and broader workload coverage rather than reopening the default partitioning policy without stronger evidence

## Follow-On Work

The remaining allocator-benchmark work is:

1. capture allocator traces from compiled JS/TS mutators and host-I/O-heavy workloads once execution and lowering exist
2. add mutator/collector contention and pause-oriented benchmarks on top of the live capture path
3. compare synthetic and live-captured traces against representative Node/Bun-style workload traces after the runtime can execute them
