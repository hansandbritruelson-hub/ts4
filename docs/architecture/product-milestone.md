# Product Definition, Milestone 0, And Evidence Bar

## Decision Summary

ts4 will use the following product and delivery contract:

- ts4 is a **native TypeScript/JavaScript compiler and runtime**, **not** a TS-to-JS transpiler
- the primary product goal is to be a **Bun replacement for performance-sensitive, Node-compatible workloads**, with the clearest wins on typed server, CLI, and data-processing code
- the first public deliverable is **Milestone 0: Native Runtime Preview**, a serious preview of the end-state architecture rather than a toy subset
- progress is tracked against explicit **performance targets** and **compatibility scorecards** instead of vague "feels fast" or "mostly works" claims
- major subsystem changes require written design review expectations before implementation is considered complete
- "production-ready" is a high evidence bar involving correctness, performance, diagnostics, and operational reliability, not just passing unit tests

This document builds on:

- `backend-decision.md`
- `semantic-baseline.md`
- `compiler-pipeline.md`
- `target-platforms.md`
- `gc-design.md`
- `vthread-model.md`

## Product Definition And Primary Goal

The product definition is now frozen:

> ts4 is a native TypeScript/JavaScript compiler and runtime that emits and executes native machine code artifacts through ts4-owned runtime, metadata, GC, JIT, and host-integration layers.

That definition excludes a whole class of misleading shortcuts:

- ts4 is **not** "just a faster transpiler"
- ts4 is **not** "a TypeScript front-end that immediately hands execution back to Node"
- ts4 is **not** "an experiment that can ignore Node semantics because LLVM exists"

The primary goal is also frozen:

> ts4 is trying to replace Bun for performance-sensitive workloads while remaining strongly compatible with Node.js APIs and ecosystem behavior.

That means:

1. **Node** is the main compatibility reference for runtime behavior and ecosystem expectations.
2. **Bun** is the main near-peer performance comparator for startup, throughput, and operational usability.
3. **Typed workloads** are the first place ts4 is expected to win decisively, because its architecture is explicitly designed to turn type evidence into metadata-backed native fast paths.

## First Public Milestone: Milestone 0 Native Runtime Preview

Milestone 0 is the first public "serious preview" bar, not the final product.

Milestone 0 is complete when ts4 can demonstrate all of the following on the supported host matrix:

1. **Native execution path**
   - compile and run real TS/JS entrypoints as native artifacts without emitting JavaScript as the execution artifact
2. **Dynamic-code path**
   - execute direct `eval`, indirect `eval`, `new Function`, and generated modules through the shared JIT/runtime pipeline with usable stack traces and debugger identities
3. **Runtime core**
   - exact GC, metadata, handle scopes, and vThread semantics operate on the written architecture contracts rather than placeholder runtimes
4. **Node-oriented host surface**
   - a declared subset of timers, process/environment, filesystem, networking, and module-loading behavior is compatible enough to run the milestone package corpus
5. **Native developer tooling**
   - build, test, benchmark, and target/toolchain diagnostics run through the native ts4 CLI/test-runner path rather than ad hoc shell wrappers

Milestone 0 is intentionally a **preview**:

- wide enough to prove the architecture is real
- narrow enough that the team can still hold a precise compatibility/performance bar

## Explicit Non-Goals For Milestone 0

Milestone 0 does **not** promise:

1. full Node core-module coverage
2. full npm ecosystem compatibility
3. full `tsc` project-service parity
4. worker-pool or work-stealing semantics for vThreads
5. a custom non-LLVM backend
6. OSR or whole-frame deoptimization
7. ts4-native numeric/operator/slice extensions
8. full native-addon compatibility beyond the declared bootstrap addon ABI surface
9. complete Windows host-I/O parity before the separate `IOCP` backend lands

Those are later milestones, not hidden requirements smuggled into milestone 0.

## Performance Targets

Milestone 0 progress is measured against the following objective targets on the declared benchmark suites and supported hosts.

| Dimension | Milestone-0 target |
| --- | --- |
| Startup latency | `hello` CLI and basic HTTP-listen startup are **at least 25% faster than Node** and **no worse than 25% slower than Bun** |
| Typed steady-state throughput | declared typed compute/server/data benchmarks are **at least 1.5x Node** and **at least 1.1x Bun** |
| General Node-style throughput | declared compatibility-heavy server/stream benchmarks are **at least 1.1x Node** and **not worse than 0.95x Bun** |
| Memory use | RSS on the declared typed benchmark suite is **at most 0.8x Node** and **at most 1.1x Bun** at matched workload settings |
| GC pause time | **p99 minor pauses <= 2 ms** and **p99 major remark/final-stop windows <= 15 ms** on the declared workload suite |

Measurement rules:

1. compare on the same host class and workload configuration
2. use the repository benchmark harnesses and saved baselines rather than one-off local anecdotes
3. treat regressions against ts4's own saved baselines as failures even when Node/Bun comparisons still look acceptable

## Compatibility Scorecards

Milestone 0 uses separate scorecards for semantics, frontend compatibility, and Node/runtime behavior.

| Scorecard | Canonical reference | Milestone-0 bar |
| --- | --- | --- |
| ECMAScript semantics | ECMAScript 2024 behavior on the declared supported surface, backed by targeted conformance and differential suites | **>= 99.5% pass** on the included supported-surface corpus, with every exclusion explicitly documented |
| TypeScript parser/checker compatibility | `tsc` on the declared TS 5.6-era corpus | **>= 99% parse-shape agreement** and **>= 98% diagnostic/category agreement** on the declared differential corpus |
| Declaration-file compatibility | real `.d.ts` packages used by the milestone package corpus | enough compatibility to load and check the declared corpus without local patching except for documented known gaps |
| Node runtime compatibility | Node.js behavior for the declared milestone module/API subset | **>= 90% pass** on the milestone Node-compat suite |
| Ecosystem smoke compatibility | declared real-package corpus | **>= 80% package pass rate** without app-specific source rewrites |

Scorecard rules:

- **Node** is the semantic reference for runtime compatibility
- **`tsc`** is the semantic reference for TypeScript parser/checker/declaration compatibility
- **Bun** is used mainly as a performance and operational comparator, not as the canonical semantic source

## Architecture Review And Design-Doc Expectations

The repository now freezes these expectations before major implementation work should count as complete:

1. any change to GC, allocator, object model, metadata/ABI, dynamic code, vThread semantics, host/runtime compatibility, or backend boundary needs an authoritative architecture note before the slice is considered done
2. the checklist must be updated when a decision closes work, reveals new work, or changes sequencing
3. README must be updated when the public architecture story changes
4. every substantial implementation slice ends with the narrowest relevant validation: focused tests, benchmarks, or doc-validation tooling
5. no subsystem should claim stability from code alone when the written contract is still missing

## Evidence Required Before Claiming Production-Ready

No subsystem is "production-ready" until it has all of the following:

1. **Written contract**
   - architecture note, public behavior summary where applicable, and checklist status sync
2. **Correctness evidence**
   - focused tests, differential suites where a canonical reference exists, and failure-mode coverage for relevant edge cases
3. **Performance evidence**
   - benchmark results on the declared harnesses with saved baselines and regression budgets
4. **Operational evidence**
   - diagnostics, telemetry, crash/symbolization hooks, and enough observability to debug failures without ad hoc prints
5. **Robustness evidence**
   - soak, stress, or fault-injection coverage appropriate to the subsystem's risk profile

Milestone 0 itself should therefore be described as a **native runtime preview**, not as "production-ready." Production-ready is a later bar that requires the same architecture to survive broader compatibility, benchmarking, diagnostics, and long-run reliability evidence.
