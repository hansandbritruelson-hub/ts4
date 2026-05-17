# ts4

ts4 is a design-first attempt at a native TypeScript and JavaScript compiler/runtime written in Rust with the explicit goal of replacing Bun.js for performance-sensitive workloads. The target is not a TS-to-JS transpiler. The target is a full native platform: TypeScript frontend, native-code backend, runtime, allocator, concurrent garbage collector, embedded JIT for dynamic code, Node-compatible APIs, and a first-class concurrency model built around vThreads.

## Product Direction

The intended product is a hybrid AOT + JIT system:

- AOT for statically visible program structure, typed layouts, aggressive optimization, and low startup overhead.
- JIT for `eval`, `new Function`, dynamically created modules, and other cases where JavaScript semantics make pure ahead-of-time compilation insufficient.
- A Rust runtime that owns memory management, metadata, scheduling, dynamic object support, Node compatibility, and concurrency primitives.

The working assumption is that most performance-oriented users will either write enough type information or stay within patterns the checker can infer precisely enough to unlock fixed layouts and typed fast paths, while still retaining JavaScript compatibility through `any`, dynamic properties, reflection, and runtime code generation when they need them.

The roadmap and checklist in this repository are living documents. They should be updated aggressively as the design improves: add new items when new hard problems are discovered, remove items that no longer make sense, and reorder work whenever better architectural understanding changes the critical path.

The product definition, first public milestone, scorecards, and production-evidence bar are now frozen in `docs/architecture/product-milestone.md`. The JavaScript/TypeScript semantic baseline, guarded-fast-path optimization contract, and milestone-0 semantic scope now live in `docs/architecture/semantic-baseline.md`.

## Non-Negotiable Constraints

Some constraints need to be treated as first-order architecture facts rather than implementation details:

1. Full JavaScript compatibility requires a dynamic code path. A shipping system that supports `eval` and `new Function` cannot be pure AOT.
2. A production-quality runtime cannot hand-wave concurrent GC correctness. Novel ideas are welcome, but they still have to satisfy a formal invariant.
3. A race-free shared-memory concurrency model does not emerge automatically from event loops. If vThreads can observe the same mutable state, the runtime must define synchronization, ownership, and memory ordering explicitly.
4. If object metadata, field offsets, stack maps, and GC descriptors are not designed early, most later compiler/runtime work will be throwaway.
5. Replacing Bun means replacing more than code generation. It means module resolution, Node API compatibility, async I/O semantics, ecosystem behavior, tooling, diagnostics, packaging, and operational reliability.

## Core Technical Direction

### 1. Compiler Stack

ts4 now ships on a ts4-owned native backend rather than an LLVM-based path. The repository owns instruction selection, calling-convention lowering, relocation planning, object serialization, installed-code publication, and the current standalone-source build flow directly in Rust.

The current first-class compiler target is `aarch64-apple-darwin`. That slice lowers a verified LIR subset directly to AArch64 machine code, serializes Mach-O objects through the shared `MachineCodeSection` relocation contract, drives `ts4 build <file.ts>` / `ts4 run <file.ts>` through the native object pipeline on supported Apple Silicon hosts, and fails closed on unsupported architectures or executable formats. `x86_64`, `riscv64`, ELF, and PE/COFF remain explicit stub diagnostics until their real bring-up lands.

The important architectural rule did not change with the LLVM removal: the frontend, IR stack, metadata contracts, runtime ABI, stack-map schema, and code-install path remain ts4-owned. The backend consumes those contracts; it does not define them.

The compiler still needs the same structural layers regardless of backend:

- Lexer, parser, binder, checker, and project graph in Rust.
- High-level IR that preserves JavaScript semantics, type evidence, allocation points, barriers, and exception behavior.
- SSA-style mid-level IR for optimization.
- A backend interface that can lower to machine code without hard-coding platform-specific details into the frontend.
- A dynamic-code pipeline for `eval`, `new Function`, and generated modules.

That dynamic-code contract is now documented in `docs/architecture/dynamic-code.md`. It freezes direct-eval versus indirect-eval environment rules, `new Function` global binding behavior, generated-module identity, JIT cache/lifetime policy, debugger/source identity, and the shared AOT/JIT ABI boundary. The runtime now also carries a production-owned `DynamicCodeRequest` contract in `runtime/dynamic_code.rs` that derives canonical `GeneratedSourceOrigin` and `JitSemanticKey` values for direct `eval`, indirect `eval`, `new Function`, and generated modules so future frontend lowering does not re-encode those semantics piecemeal, and the compiler now exposes a production-owned dynamic frontend preparation path in `src/compiler/dynamic_frontend.rs` that chooses the correct parse goal per request, injects caller lexical bindings only for direct `eval`, preserves type-only ambient metadata without inventing fake runtime slots, binds `new Function` parameter descriptors into the synthetic constructor body as real entry arguments, and derives generated-module export manifests with declared-type metadata for loader publication/tests.
The initial HIR/MIR/LIR compiler contract, explicit effect model, verifier requirements, backend boundary, and compiler-owned specialization planning/lowering path are now documented in `docs/architecture/compiler-pipeline.md`.
The ECMAScript 2024 / TypeScript 5.6-era semantic baseline, `tsconfig` compatibility model, dynamic invalidation rules, and first guarded-fast-path-without-deopt policy are now documented in `docs/architecture/semantic-baseline.md`.
The frontend parsing strategy is now documented in `docs/architecture/frontend-parsing.md`. It freezes the hand-written goal-aware lexer plus recursive-descent/precedence parser direction, the lossless syntax-tree boundary, and the shared source/span/token contract now bootstrapped in `src/frontend/`, where the immutable green-tree/parser-result/event-stream slice now covers the core statement/expression/import-export grammar plus class declarations/expressions, heritage clauses, class members/static blocks, object-literal shorthand/computed properties plus getter/setter/async/generator member forms, computed-name class getter/setter/async members, enums, namespaces/modules, exported TypeScript declaration forms including `export * as ns`, `export type * as ns`, `export as namespace`, and `export default interface`, ambient external `declare module "pkg"` bodies, decorator lists on exported declarations/class elements/parameters, TypeScript `import =` / `export =` / `export import =` module syntax, dynamic `import()`, `import.meta`, `new.target`, optional chaining, TS postfix/`as`/`satisfies` expression forms, Stage-3 `using` / `await using` declarations, static `with {}` import/export attribute clauses, and the first JSX/TSX element/fragment plus generic-arrow ambiguity surface. The same frontend slice now also includes a first green-tree binder in `src/frontend/binder.rs` that builds ts4-owned scope/symbol/import/export tables for the current declaration surface, including reopened ambient external-module scopes, exported import-equals aliases, namespace re-exports, `export as namespace` entries, and lexical `using` bindings, plus a first checker in `src/frontend/checker.rs` that records simple declared types for local bindings, preserves destructured object/tuple binding types through optional/default pattern elements and literal initializer patterns, resolves identifier references through the binder scopes, resolves named class/interface/enum/type-alias references plus intersections into the current coarse checked-type model, carries branch-sensitive flow facts through truthiness, nullish equality, `typeof`, short-circuit/ternary expressions, logical assignment operators, exact member-expression/property-path tests and path/base assignment invalidation, `try`/`catch`/`finally` environment joins, simple `while` / `do while` / `for` loop exits with break/continue tracking, exact-local predicate/assertion, `instanceof`, and `in` conditions, performs first specificity-aware overload resolution across ambient/local functions, class constructors/methods, and merged interface methods while attaching best-candidate arity/type diagnostics to overload failures, infers coarse call/new result types from annotated local call targets and receiver-proven members, threads declaration-space generic type arguments from annotated class/interface/type-alias receivers through nested object-shape evaluation, seeds generic receiver-member method/function-property signatures from those instantiated receiver arguments so annotated member calls stop collapsing to `unknown`, records guarded member-slot evidence for exact receiver-side method and plain data-property operations, now records the same slot evidence for exact class/interface object-binding destructuring and explicit destructuring-assignment properties when the source binding or assignment RHS still has a live exact receiver proof, attaches explicit prototype/descriptor version-guard requirements to same-receiver/member evidence after targeted reflective boundaries while still suppressing host-wide ambiguity and explicit `Proxy` taint, now treats namespace value surfaces as typed objects so direct `Namespace.member`, merged class/function namespace members, and `import =` / `export import =` aliases over namespace or prepared ambient external-module surfaces keep property typing, direct call/new resolution, and qualified type-reference recovery through the current checker path, now exposes a reusable `prepare_ambient_declarations` path that prepares multi-file global ambient declaration metadata and feeds it back through the same binder/checker contracts for downstream sources, and now emits typed-AST compatibility diagnostics for incompatible initializers, assignments, and declared returns while preserving declared flow facts after rejected writes. The real frontend lowering path in `src/compiler/frontend_lowering.rs` now threads those guarded member-slot proofs through straight-line bodies, nested `if` / `else`, conditional `?:` expressions, truthy `&&` / `||` short-circuit expression CFGs, nullish `??`, logical assignment `&&=` / `||=` / `??=` branches, `switch`, `do...while`, labeled block/loop control flow, block-scoped shadowing, exact class/interface object-binding destructuring, explicit object/array destructuring assignment expressions, and strict-context helper selection for module bodies plus `"use strict"` directive prologues while still publishing HIR call-site slot-guard records that the MIR optimizer can devirtualize without synthetic evidence injection, now also lowers undefined-sensitive destructuring defaults plus object/array rest targets through compiler-owned helper branches and rest-clone helper calls, materializes non-fixed array and typed-array index lengths through runtime-owned helper values before emitting frontend HIR `CheckBounds` guards for computed indexing, lowers prototype/descriptor version requirements into compiler-owned version-token loads plus inline equality guards that survive HIR -> MIR -> LIR -> backend codegen before branching to the generic helper fallback, and still falls back to compiler-owned generic property helper calls for accessors, non-computed dot members without live guarded slot proofs, and computed member keys when guarded slot proofs are unavailable or intentionally suppressed, including strict-mode write failures for non-writable and getter-only descriptor stores. The frontend now also includes `src/frontend/tsconfig.rs`, a JSONC-aware `tsconfig` loader that merges relative `extends` chains, classifies accepted versus source-intent versus rejected emit-shaping options from `semantic-baseline.md`, surfaces explicit diagnostics instead of silently dropping unsupported settings, and now builds deterministic dependency-first project-reference graphs with cycle/missing-target diagnostics. `src/frontend/ambient.rs` now layers project-graph `.d.ts` discovery, tsconfig-driven include/exclude declaration scanning, package-wide `types`/`typeRoots` declaration collection beyond the direct package entrypoint, and content-invalidated prepared-ambient caching on top of that config surface, and the source-file frontend pipeline automatically consumes those prepared ambient declarations from the nearest `tsconfig.json` before binding/checking. That surface is exposed through `ts4 tsconfig` and `ts4 tsconfig --graph` so project-graph work can build on a production-owned config contract instead of ad hoc JSON parsing.
The first-class backend target matrix is now documented in `docs/architecture/target-platforms.md`: `x86_64` and `aarch64` across macOS, Linux, and Windows, with the installed-code execution path now concrete across that full matrix and the remaining Windows platform gap narrowed to the separate `IOCP` host-event backend.
The first public milestone, explicit non-goals, performance targets, compatibility scorecards, and architecture-review/evidence expectations are now documented in `docs/architecture/product-milestone.md`.
The current Rust compiler slice now also assigns stable LIR safepoint IDs, materializes overwritten slot loads for SATB pre-write barriers, lowers HIR closure creation into explicit callable allocation plus unpublished closure-initialization steps that preserve callable metadata/environment/realm/home-object operands, carries compiler-owned MIR value-refinement markers for non-null and object-family/type guards, derives compiler-owned inline debug records from MIR debug sites, emits ts4-owned AOT stack-map images from lowered LIR plus backend-supplied frame/root layouts, installs backend-emitted text sections into aligned code-lifetime allocations, applies compiler-owned local/external relocation fixups for AOT/JIT code ids plus runtime-helper, foreign-call, unwind, and debug targets while those sections are writable, seals the installed code pages to a W^X-style read+execute state before publication, indexes installed AOT images plus published single-fragment JIT entries through a compiler-owned symbol registry, and layers a semantic-keyed JIT fragment cache with explicit retained code handles plus targeted invalidation and byte-budget eviction over that same install/publish path.
It now also includes a compiler-owned async MIR splitting pass that turns resume-aware async bodies into outer promise/activation wrappers plus inner resume-dispatch functions, keeps resumed-value/throw entry semantics out of backend-specific codegen, rewrites async completion/rejection through explicit runtime helper calls, synthesizes activation spill stores/loads for generic pre-suspension live values in ordinary resumed regions, clones multi-root mixed-entry or sibling-overlapping shared continuation tails when resumed execution cannot safely re-enter the original blocks directly, and truncates clone frontiers at nested `await` sites while preserving merge inputs for shared suspension blocks.

### 2. Runtime Object Model

The runtime should assume two kinds of object state:

- Fixed-layout typed fields for classes and hot objects where compile-time type information exists.
- Dynamic expando storage in a side dictionary for late-added fields, prototype mutation fallout, and generic `any`-heavy code.

That matches the desired direction better than relying on hidden-class speculation everywhere. The fast path comes from typed fixed layouts and metadata-driven dispatch, while the dynamic path remains correct through dictionary-backed properties.

Every heap object should have enough metadata to support:

- GC tracing
- field offset lookup
- reflection and debug info
- interface and prototype navigation
- devirtualization opportunities
- stack walking and crash symbolization
- JIT/AOT interop

That first-shipping header/value/metadata contract is now documented in `docs/architecture/object-model.md`, including the versioned metadata-serialization image used by debuggers, crash symbolization, and tooling. The specialized callable, closure-environment, generator/async activation, and promise layouts are now documented in `docs/architecture/callable-layout.md`. Private-field branding, expando dictionaries, array storage families, typed-array/DataView backing-store ownership, sparse-array fallback, string forms, interning, ropes, external strings, and exact sidecar publication now live in `docs/architecture/storage-layout.md`.

### 3. Memory Management

The allocator and collector need to be designed together, not separately. The current GC direction is now:

- per-vThread local allocation buffers for hot-path allocation
- a stop-the-world evacuating young generation
- a mostly concurrent SATB-marked old generation that is non-moving by default in the first shipping design
- dedicated large-object and pinned spaces for address-sensitive objects
- exact stack maps for both AOT and JIT code, plus handle-scoped native roots
- background marker/sweeper threads
- per-type tracing descriptors and metadata tables

The collector choice is documented in `docs/architecture/gc-design.md`.
The exact AOT stack-map image, root-location taxonomy, and publication/retirement contract are now documented in `docs/architecture/aot-stack-maps.md`.
The allocator geometry, size classes, LAB refill policy, remembered-set publication path, page policy, NUMA locality rules, metadata-arena split, OOM ladder, and telemetry gates are now documented in `docs/architecture/allocator-design.md`.
The per-class versus per-size-class arena benchmark methodology and current results now live in `docs/architecture/allocator-benchmarks.md`, backed by `benchmarks/allocator/arena_partition_bench.rs`, the shared allocator trace ABI in `runtime/gc/allocator_trace.rs`, replayable allocator trace fixtures under `benchmarks/allocator/traces/`, and `scripts/run-allocator-benchmarks.rs`.
The exact native rooting ABI for helper frames and foreign callbacks is documented in `docs/architecture/handle-scope-abi.md`.
The public addon surface, versioning rules, and external-resource ownership boundaries are now documented in `docs/architecture/addon-abi.md`, including the concrete bootstrap C ABI v1 exported through `runtime/addon.rs` for addon API negotiation, handle-scope/persistent/pinned handle control, async-resource callback restoration, additive tagged-value construction/inspection helpers, registered foreign-call adapters, sidecar-backed property helpers, direct managed-call helpers, and external-resource wrapper ownership records.
Weak references, finalization, ephemerons, and native weak-handle cleanup are now documented in `docs/architecture/weak-references.md`.

The user-proposed `is_collectible_this_time` and `is_alive` ideas are useful prompts, but not sufficient as the sole correctness mechanism. The core issue is that alias writes do not cover all roots or all visibility races:

- stack and register references are not captured by heap stores alone
- a plain `is_alive = true` bit does not compute transitive reachability
- concurrent mutation still needs a barrier discipline to preserve the chosen GC invariant
- object death cannot be derived safely from "all references must have been overwritten" unless every root publication path is tracked with correct ordering

That evaluation now lives in `docs/architecture/gc-design.md`; object headers, value representation, metadata tables, field-offset lookup, tracing descriptors, and weak-processing metadata are now frozen across `docs/architecture/object-model.md` and `docs/architecture/weak-references.md`, native helper/addon rooting now has a written contract in `docs/architecture/handle-scope-abi.md` and `docs/architecture/addon-abi.md`, and allocator geometry plus remembered-set/page/NUMA/OOM policy now live in `docs/architecture/allocator-design.md`. The next GC-adjacent work is implementation and benchmarking against those written contracts.

### 4. vThreads

`VThread` is the proposed flagship concurrency abstraction:

```ts
let thread = new VThread();

function doSomething() {
    console.log("Did something");
}

await thread.run(doSomething, ...args);
```

The vThread model is intentionally lower-level than Go's goroutines. A vThread is not an M:N scheduled task. It is a reusable concurrency object that owns exactly one backing OS thread while it is alive. The recommended implementation is lazy spawn on first use rather than eager spawn in the constructor, but the semantic model is still 1:1 thread affinity.

Key properties:

- each `VThread` has exactly one backing thread
- backing-thread creation is lazy on first accepted work, but affinity stays 1:1 for the life of that `VThread`
- that backing thread runs a local event loop
- `thread.run(fn, ...args)` returns an awaitable task handle rather than silently detaching work
- each live `VThread` owns its own task queue, timer domain, microtask queue, and promise-continuation domain
- callbacks, timers, and queued tasks on the same `VThread` never run concurrently with each other
- once both a due timer and queued macrotasks are ready, the local event loop alternates turns between those sources so timer-ready work is not buried behind an arbitrarily deep callback backlog
- code on a `VThread` can still run concurrently with code on the main thread or another `VThread`
- shutdown is explicit and terminal: the runtime either drains already accepted work or cancels still-pending work before the backing thread exits
- work stealing is not part of the vThread model

That means a `VThread` gives the user a stable concurrency domain with serialized execution inside the domain and true parallelism across domains.

The practical memory model is shared heap plus explicit synchronization for mutable shared state:

- `VThread.run(fn, ...args)` uses ordinary JavaScript-style reference semantics by default
- primitives are passed by value as usual
- objects, arrays, functions, and other heap values preserve identity and are shared by reference rather than structured-cloned
- closures can capture outer variables and object references normally
- objects allocated on the main thread can be observed from a `VThread`
- objects allocated on a `VThread` can be observed from the main thread or another `VThread`
- mutable shared access is race-prone unless guarded by mutexes, rwlocks, atomics, channels, or other synchronization primitives

This is closer to "thread with a cooperative local event loop" than to "cheap green thread." The runtime benefit is predictability: if two callbacks are scheduled onto the same `VThread`, their execution is serialized by that `VThread`'s own loop, including `setTimeout` callbacks scheduled there. The cost is that parallelism requires multiple `VThread` instances, and shared-memory correctness still has to be designed explicitly.

That means user code should retain the normal ergonomic conveniences of an ordinary function call. If a closure can see an outer variable on the main thread, the same closure submitted to a `VThread` should still see that variable through its shared lexical environment. If an object is passed as an argument, the callee sees the same object identity, not a copy. The compiler/runtime burden is to lift escaping closure state into heap environment records, represent mutable captures through shared cells rather than snapshots, and publish arguments and captured environments safely to the destination thread.

The vThread contract is now frozen far enough to include lifecycle states, FIFO queue ordering, fair ready-turn alternation between due timers and queued macrotasks, timer/microtask/promise affinity, pending-only cancellation, drain-versus-cancel-pending shutdown, cooperative interruption checkpoints for running work, cross-vThread failure propagation, the minimum synchronization surface (`Mutex`, `RwLock`, `ConditionVariable`, `Semaphore`, channels/mailboxes, and atomics), and Node-compatible async-context propagation across `VThread.run`, mailbox receives, promise continuations, timers, and host callbacks. The lifecycle and scheduling rules live in `docs/architecture/vthread-model.md`, and the async-context rules live in `docs/architecture/async-context.md`.

Unknown or late-added properties should continue to use a slow-path expando map rather than forcing on-the-fly layout recompilation as the default behavior. Typed fixed layouts remain the fast path; dynamic property maps preserve JavaScript semantics.

### 5. Node Compatibility

Replacing Bun requires aggressive Node compatibility from the beginning:

- CommonJS and ESM module semantics
- `package.json` exports/imports resolution
- `node_modules` behavior
- Buffer, streams, timers, filesystem, network, crypto, child processes, DNS, HTTP, TLS
- N-API or a clearly defined compatibility story for native addons
- libuv-compatible async semantics or an intentionally equivalent replacement

The current source-file runtime now routes Node-style module loading through descriptor-driven Rust modules under `runtime/node_builtins/` instead of a single hard-coded shim. That path distinguishes builtin specifiers from sibling files, JSON files, and `node_modules` packages, publishes `require` and `process` as real source globals, and currently materializes builtin/native surfaces for `fs`, `fs/promises`, `os`, `http`, `path`, `querystring`, `url`, `util`, `assert`, `crypto`, `zlib`, plus native `dotenv` / `dotenv/config` loading for acceptance-file execution.

The runtime should be benchmarked against Bun, but compatibility should be measured against Node.

### 6. Language Extensions

The project also wants first-class extensions beyond standard TypeScript:

- richer numeric types such as signed/unsigned integers and explicit float widths
- operator overloading for class types
- slice notation via overloadable `[]`
- tensor-friendly arithmetic and AI-oriented ergonomics

These should be designed as explicit language extensions with a written type-system and lowering story. They should not be informal parser hacks.

## Work The Hardest Problems First

The highest-risk parts of the entire system are:

1. GC correctness and low-pause heap architecture
2. object metadata and ABI layout
3. vThread memory model and closure capture semantics
4. dynamic code compilation (`eval`, `new Function`, runtime module generation)
5. Node compatibility boundaries and runtime surface

If those five are wrong, almost every other subsystem gets rewritten. That is why this repository should not begin with low-risk parser polish, CLI cosmetics, or benchmark theater. The critical path is runtime architecture first, then compiler/backend choices constrained by that runtime, then surface-area expansion.

## Recommended Execution Order

1. Freeze GC invariants, allocator structure, stack maps, and object headers.
2. Freeze vThread semantics and shared-memory rules.
3. Freeze the dynamic-code pipeline and JIT/AOT interop boundary.
4. Freeze metadata and ABI required by the runtime, debugger, and Node interop.
5. Freeze the native backend contract, target matrix, and published metadata ABI before broadening platform coverage.
6. Scale parser/checker compatibility and the Node API surface after those foundations are stable.

## Tooling Expectations

The repository should grow toward an all-core native toolchain with:

- parallel builds
- a native parallel test runner
- targeted test filters such as `test --all`, `test --gc`, `test name1 name2`, and `test --subfolder=...`
- concise output by default, detailed artifacts on failure
- benchmark and perf regression gates
- GC/scheduler/allocator traces and low-noise diagnostics

The repository now ships a native `ts4` CLI driver at `src/main.rs` / `src/tooling.rs`:

```bash
cargo run --bin ts4 -- build
cargo run --bin ts4 -- build demo.ts
cargo run --bin ts4 -- test --list
cargo run --bin ts4 -- test --gc
cargo run --bin ts4 -- test gc_write_barrier
cargo run --bin ts4 -- test pause_histograms_bucket_samples_and_report_percentiles
cargo run --bin ts4 -- bench --list
cargo run --bin ts4 -- bench allocator --save-baseline local -- --scenario request-lifecycle
cargo run --bin ts4 -- bench vthread-mailbox --baseline local --fail-on-regression -- --senders 2 --messages-per-sender 64
cargo run --bin ts4 -- bench compiler-optimizer --baseline local --fail-on-regression -- --workloads inline-linear,frontend-project-inline,guard-refinement,frontend-project-bounds,bounds-check --scales 128,512
cargo run --bin ts4 -- bench host-net --baseline local --fail-on-regression -- --connections 32,128 --messages-per-connection 8 --payload-bytes 65536
cargo run --bin ts4 -- tsconfig --graph ./packages/app/tsconfig.json
cargo run --bin ts4 -- run demo.ts
cargo run --bin ts4 -- targets
```

`ts4 test` precompiles the selected integration suites, runs them in parallel by default, supports exact suite or case names, tag and subfolder filters, a fast-suite default versus `--all`, and writes detailed failure logs under `target/ts4-test-artifacts/`.
The old per-suite `run-*-tests` cargo wrapper binaries are retired; test workflows should call `ts4 test` directly.
`ts4 build` now keeps the existing cargo-build behavior but also copies the built `ts4` executable into the repository root when cargo emits that artifact, so after one build you can invoke the native CLI as `./ts4 ...` from the workspace root.
`ts4 build <file.ts>` now lowers top-level named functions, nested local function declarations, plus top-level script statements through the native frontend and ts4-owned object pipeline, links a standalone host executable next to the source file (`file` on macOS/Linux, `file.exe` on Windows), executes top-level script statements when present, and otherwise falls back to a zero-argument top-level `main()`. `ts4 run <file.ts>` uses that same compilation path, leaves the executable in place next to the source file, and then launches it. The current source-file subset covers top-level named functions, nested local function declarations, top-level script statements, locals, `if`/`return`, exact same-file local calls (including recursive local helpers), numeric and boolean literals, integer binary operators, builtin ambient `console.log(<single-arg>)`, `Promise.all`, `VThread.run`, runtime-compiled direct `eval(...)`, runtime-compiled `new Function(...)`, `Object`/`Reflect` prototype or data-descriptor helpers, fixed-length `ArrayBuffer` and typed-array constructors, and a first standalone class slice with declaration-only instance fields, fixed-slot field reads/writes, zero-argument `new`, helper-backed constructor/static-property installation, instance methods materialized from managed-function entry values, and direct-slot `this.member` access inside supported instance methods. In the source-file lane, exact `number` values now lower through native `f64` IR and raw AArch64 floating-point instructions not only for explicit `: number` annotations but also for unannotated locals and single-result call returns when the checker can prove an exact `number` type; that same exact-number lane now routes `~`, `&`, `|`, `^`, `<<`, `>>`, and `>>>` through native JS `ToInt32`/`ToUint32` coercions plus signed or unsigned `i32 -> f64` rematerialization, while bare parameters still default to `any` and mixed or `any`-driven numeric behavior still falls back to the existing helper-backed dynamic path. Those source-runtime builtin routes now key off builtin ambient symbol identity in the frontend, and source-file dynamic strings reuse the shared runtime dynamic-code pipeline rather than literal precompilation, so shadowed local names do not accidentally take helper-backed builtin paths.
`ts4 bench` now requests structured JSON reports from the registered allocator, vThread, compiler-optimizer, and host-network benchmark binaries, can save named baselines under `target/ts4-bench-baselines/` (or a caller-provided directory), compares tracked metrics on later runs, and can fail the command when regressions exceed the configured threshold. The compiler optimizer benchmark now spans both synthetic MIR kernels and frontend-emitted TypeScript project graphs, including exact-local call devirtualization/inlining and fixed-shape tuple bounds-check elimination.
`ts4 targets` now reports the frozen first-class backend matrix together with the current host classification and installed-code readiness for the native backend slice.

## Repository Control Files

This initial pass sets up four anchor files:

- `README.md`: the architecture and product direction
- `checklist.md`: the master roadmap and execution checklist
- `.github/copilot-instructions.md`: repo-scoped instructions for GitHub Copilot
- `scripts/copilot-loop.sh`: an unattended iteration loop for GitHub Copilot CLI

Allocator benchmark artifacts now also live under:

- `benchmarks/allocator/arena_partition_bench.rs`
- `runtime/gc/allocator_trace.rs`
- `benchmarks/allocator/traces/`
- `scripts/run-allocator-benchmarks.rs`

That slice now covers both synthetic trace replay and live old-space/pinned-space trace capture through the real Rust `GcController` / `SweepHeap` runtime, so the allocator partition benchmark can rerun against emitted runtime telemetry instead of synthetic-only workloads.

AOT stack-map runtime/prototype artifacts now also live under:

- `runtime/gc/aot_stack_map_registry.rs`
- `tests/gc/aot_stack_map_registry.rs`
- `benchmarks/gc/aot_stack_map_registry_proto.rs`
- `scripts/run-aot-stack-map-prototype.rs`

Handle-scope runtime and stress-harness artifacts now also live under:

- `runtime/gc/handle_scope.rs`
- `tests/gc/handle_scope.rs`
- `benchmarks/gc/handle_scope_proto.rs`
- `scripts/run-handle-scope-prototype.rs`

Tracing-descriptor runtime artifacts now also live under:

- `runtime/gc/tracing_descriptor.rs`
- `tests/gc/tracing_descriptor.rs`

That slice now covers exact strong-edge tracing plus collector-facing weak-processing worklists, ephemeron fixed-point resolution, and finalization enqueue preparation with metadata-driven registry/registration ordering on top of the same descriptors.

Write-barrier runtime artifacts now also live under:

- `runtime/gc/write_barrier.rs`
- `tests/gc/write_barrier.rs`
- `benchmarks/gc/write_barrier_proto.rs`
- `scripts/run-write-barrier-prototype.rs`

That slice now covers old-to-young card marking, per-mutator dirty-card buffering and publication, SATB pre-write logging into sharded collector-visible mark queues, explicit collector phase-request/acknowledgement transitions for stop-the-world entries, verification hooks for future codegen fast-path integration, and a replayable mutator/collector contention prototype plus hostile concurrent-mutation invariant coverage.
It now also includes bounded exhaustive schedule exploration over the real runtime barrier APIs so small hostile SATB/remembered-set interleavings are checked deterministically in addition to the threaded stress workload.

Compiler intrinsic execution artifacts now also live under:

- `runtime/compiler_intrinsics.rs`
- `runtime/callable.rs`

That slice replaces the emitted `ts4.lir.*` backend placeholder calls with concrete runtime-owned compiler intrinsics for environment materialization, location loads/stores, allocation-family object creation, async/generator initialization, suspend bookkeeping, and throw trapping, and wires built-in install-time resolution for those symbols plus ordinary-closure initialization so compiler-emitted native objects can execute these paths without an external synthetic linker.

Sweep/reclaim runtime artifacts now also live under:

- `runtime/gc/sweep.rs`
- `tests/gc/sweep.rs`

That slice now covers old/pinned/LOS sweep decisions, fullest-partial-run reuse plus best-fit free-span reuse, quiescent-pass decommit and empty-extent release, externally pinned LOS accounting, and non-moving fragmentation telemetry/gates for future allocator integration.

GC controller/runtime telemetry artifacts now also live under:

- `runtime/gc/controller.rs`
- `tests/gc/controller.rs`

That slice now covers safepoint-style pending stress-collection requests, phase-specific pause histograms, per-cycle collector telemetry snapshots, and emergency/explicit/stress cycle accounting on top of the existing sweep heap.

Weak cleanup runtime artifacts now also live under:

- `runtime/gc/weak_cleanup.rs`
- `tests/gc/weak_cleanup.rs`

That slice now covers runtime-owned publication of descriptor-produced `FinalizationQueueEntry` batches onto main-thread and vThread home domains, deterministic per-registry cleanup ordering, GC-visible queued cleanup roots for registry/holdings payloads, and explicit drop behavior when a destination domain has already terminated.

Addon ABI runtime artifacts now also live under:

- `runtime/addon.rs`
- `tests/addon_abi.rs`

That slice now covers bootstrap ABI v1.2 negotiation plus sidecar-backed plain-object/property helpers, managed-call dispatch through the shared runtime adapter path, runtime-owned-copy versus addon-owned external-resource wrappers, and native test-runner wiring for the addon suite.

vThread root-publication runtime artifacts now also live under:

- `runtime/gc/vthread_roots.rs`
- `tests/gc/vthread_roots.rs`

That slice now covers collector-visible publication, lifecycle transitions, and exact heap-root scanning for inbound-task queue roots, buffered mailbox messages plus mailbox-delivery transitions, explicit async-callback records, task-handle completion roots, queued microtasks, queued promise/await continuations, and one-shot timer entries on top of the existing dedicated-worker vThread runtime.

vThread synchronization runtime artifacts now also live under:

- `runtime/sync.rs`
- `tests/vthread_sync.rs`

That slice now covers fair `Mutex`, `RwLock`, `ConditionVariable`, and `Semaphore` primitives for shared-heap vThread code, plus ownership/wait snapshots that preserve vThread attribution for runtime diagnostics.

vThread interruption artifacts now also live under:

- `runtime/vthread.rs`
- `runtime/sync.rs`
- `tests/vthread_interruption.rs`

That slice now covers cooperative interruption checkpoints for long-running callbacks, shutdown-driven interruption requests for the currently executing task, and interruptible `Mutex`/`RwLock`/`Semaphore` waits that can surface cancellation instead of blocking forever during `cancel-pending` shutdown. Condition-variable waits and future host-I/O waits still need the same explicit waiter-recovery path.

vThread diagnostics artifacts now also live under:

- `runtime/diagnostics.rs`
- `tests/vthread_diagnostics.rs`

That slice now covers structured stall, blocked-wait, queue-backlog, overdue-timer, and deadlock-cycle reports over the real vThread runtime snapshots and synchronization-resource ownership/wait metadata.

vThread transfer artifacts now also live under:

- `runtime/vthread.rs`
- `tests/vthread_transfers.rs`

That slice now covers explicit immutable-copy mailbox sends, detachable ownership-transfer handles, and mutex/rwlock-backed shared synchronized handles on top of the shared-heap mailbox runtime.

vThread mailbox benchmark artifacts now also live under:

- `benchmarks/vthread/mailbox_contention_bench.rs`
- `scripts/run-vthread-mailbox-benchmarks.rs`

That slice now covers explicit mailbox-receive wait metadata in mailbox snapshots so diagnostics can report blocked receive sites, plus a replayable contention benchmark that compares immutable-copy, ownership-transfer, and synchronized-handle delivery paths under multi-sender mailbox pressure.

vThread scaling benchmark artifacts now also live under:

- `benchmarks/vthread/scaling_bench.rs`
- `scripts/run-vthread-scaling-benchmarks.rs`

That slice now covers replayable scaling/throughput workloads over the real vThread runtime for CPU fanout, mixed event-loop callback traffic (`run`, microtasks, promise reactions, await continuations, and timers), and multi-stage mailbox pipelines, with telemetry assertions that verify each workload actually exercises the intended scheduler surfaces.

vThread stress/race validation artifacts now also live under:

- `tests/vthread_stress.rs`

That slice now covers concurrent multi-producer submission against one vThread with per-producer FIFO and no same-vThread overlap assertions, microtask-to-macrotask drain ordering, cancel-pending shutdown races across queued tasks and unfired timers, mailbox delivery interleavings across pending and buffered receives under multi-sender pressure, owner-shutdown mailbox cancellation/rejection behavior, and multi-waiter semaphore FIFO acquisition validated against the runtime's published waiter queue order. The native `ts4 test` suite manifest now also registers this slice explicitly so the parallel test runner can select it by name or tags.

Compiler optimization benchmark artifacts now also live under:

- `benchmarks/compiler/optimizer_bench.rs`
- `scripts/run-compiler-optimizer-benchmarks.rs`

That slice now covers replayable local constant-folding/control-flow cleanup, local nullability/object-family refinement elimination, metadata-driven indirect-call devirtualization for managed/JIT call families, sound compiler-owned bounds-check elimination over explicit MIR guards, representative managed-inlining workloads (linear multi-block and branch-join merge cases), and frontend-emitted TypeScript project-graph workloads for exact-local helper devirtualization/inlining plus fixed-shape tuple-indexing bounds-check elimination. It emits structured benchmark reports through the native `ts4 bench` baseline workflow and also carries focused benchmark-binary regression coverage so the frontend workload accounting stays locked down alongside the existing optimizer tests.

Host-network benchmark artifacts now also live under:

- `benchmarks/host/net_bench.rs`
- `scripts/run-host-net-benchmarks.rs`

That slice now covers replayable high-connection-count accept/connect churn plus steady-state loopback stream throughput over the real `HostNetRuntime` / `host_event` path, records queue-depth and readiness-wait telemetry alongside tracked latency/throughput metrics, and feeds those results through the native `ts4 bench` baseline/regression workflow.

Compiler IR/lowering artifacts now also live under:

- `src/compiler/ir.rs`
- `src/compiler/backend_plan.rs`
- `src/compiler/crash_report.rs`
- `src/compiler/hir_lowering.rs`
- `src/compiler/specialization.rs`
- `src/compiler/verifier.rs`
- `src/compiler/gc_lowering.rs`
- `src/compiler/native_backend/mod.rs`
- `tests/compiler_ir.rs`
- `tests/compiler_specialization.rs`
- `tests/compiler_crash.rs`

That slice now covers an initial HIR/MIR/LIR split, backend-neutral call/effect metadata, verifier coverage for unwind/barrier/safepoint invariants, HIR-to-MIR environment lowering for direct-`eval`-visible and cross-vThread-shared lifted bindings, explicit closure lowering into callable allocations plus closure-initialization records, explicit async-function entry lowering into result-promise plus async-activation operations, explicit `await` suspension lowering into continuation-registration instructions keyed by logical resume-point ids, a compiler-owned MIR specialization planner plus lowering path that deduplicates future clone keys across direct managed call sites using SSA-visible constant and refinement evidence, a compiler-owned exact-callee devirtualization pass that rewrites metadata-proven indirect managed/JIT call sites to direct targets through joins and `MergeValue`, now also accepts frontend-emitted exact local callable proofs for identifier and wrapper expressions in addition to MIR-local `RefineCallTarget` facts, and now tracks separate frontend receiver-side method-slot/interface proof metadata for member expressions plus an explicit guarded lowering contract that only turns those proofs into optimizer-visible exact call-target facts when later lowering supplies the matching receiver/member identity together with a typed slot guard and slot identity. The repository now also has a first real frontend-to-HIR guarded member/property lowering slice for parsed frontend trees: parameter and local-alias identifier references lower to real SSA values, destructured parameter/local bindings preserve exact receiver identities for guarded slot evidence, explicit object/array destructuring assignment expressions can now rebind locals through the same property/index load path, simple local assignments can rebind those values without abandoning SSA, guarded member-call callees plus guarded data-property loads/stores lower through explicit fixed-slot accesses, branch/loop joins now synthesize explicit HIR/MIR `MergeValue` nodes across nested-block `if` / `else`, `switch`, `do...while`, labeled block/loop control flow, and labeled backedge paths so guarded proofs survive richer real frontend CFGs instead of a single synthetic straight-line block, and the source-file pipeline now compiles nested local function declarations as separate managed bodies so exact same-file helper calls and recursion are no longer limited to top-level discovery. The checker/runtime boundary now suppresses exact-call and guarded receiver-slot evidence once `any`-erased aliases or receivers cross the real frontend flow graph, and the resulting HIR/MIR path emits callsite callee spans/value ids plus slot guards directly from parsed frontend trees so guarded devirtualization can execute against real frontend-emitted callsites instead of synthetic MIR-only values. Broader frontend lowering across first-class local callable materialization and other scope-sensitive declaration forms still remains follow-on work. The same slice also carries explicit MIR-to-LIR GC lowering for write barriers and safepoints, stable per-function safepoint IDs, compiler-owned root derivation that now also keeps `await` activation and awaited operands live at suspension safepoints, backend-neutral lowering of runtime-helper call sites into explicit shared `handle_scope` entry-helper plans with logical thread/helper/result metadata, compiler-owned emission of ts4 AOT stack-map image sections from lowered LIR plus backend-provided frame/root layouts, native backend lowering and object serialization for the supported arm64 Darwin slice, versioned metadata and IR compatibility stamping across emitted AOT images and JIT semantic keys, live unwind-image publication for installed AOT/JIT code, and symbolized crash-report generation over captured stack/register snapshots.

Frontend parser/binder artifacts now also live under:

- `src/frontend/binder.rs`
- `src/frontend/lexer.rs`
- `src/frontend/parser.rs`
- `src/frontend/source.rs`
- `src/frontend/syntax.rs`
- `src/frontend/tree.rs`
- `tests/frontend_binder.rs`
- `tests/frontend_checker.rs`
- `tests/frontend_checker_conformance.rs`
- `tests/frontend_lexer.rs`
- `tests/frontend_parser.rs`
- `tests/frontend_parser_golden.rs`
- `tests/support/snapshot_harness.rs`

That slice now covers a hand-written lexer over the frozen source/span/token contract, full-fidelity trivia retention, keyword/contextual-keyword lookup, unicode and private identifiers, numeric/string/regex literal scanning, template-literal continuation through nested brace contexts, parser-driven JSX tag/text mode support for TSX, escaped-keyword and unterminated-literal flags, feature-gated decorator/Stage-3 diagnostics at the token boundary, plus the first immutable green tree and goal-aware parser surface for Script/Module/FunctionConstructor inputs with explicit diagnostics, event-stream traversal, lossless trivia/token retention, placeholder missing tokens, recovery over core statements/expressions/import-export forms, retained TypeScript annotation syntax, broader statement grammar covering labels, loops, switch clauses, exception handling, debugger/with statements, `using` / `await using` declarations, and `for`/`for-in`/`for-of` headers with top-level no-`in` parsing, newer TS/module expression forms including `import =`, `export =`, dynamic `import()`, `import.meta`, `new.target`, optional chaining, postfix non-null assertions, `as`/`satisfies` chains, and static `with {}` import/export attribute clauses, ambient TypeScript declaration surfaces including `declare`, `declare global`, `const enum`, declaration-only function signatures, ambient namespace/module bodies, and now structured interface bodies that reuse the same type-member parser as type literals so interface method/property signatures are visible to downstream analysis, a parser-owned lazy-lexing JSX/TSX path that now builds JSX element/fragment/attribute/expression nodes while distinguishing TSX generic arrow heads from JSX entry, a binder pass that projects the shared green tree into ts4-owned scope/symbol/import/export tables across variables, lexical `using` bindings, functions, classes, parameters, catch bindings, enums, interfaces, type aliases, imports, exports, reopened `namespace` / `module` declarations, class/function/enum namespace merges, and incompatible same-scope redeclaration diagnostics, checker coverage that already performs declared-type seeding plus flow-sensitive narrowing through branch tests, short-circuit/conditional expressions, logical assignments, `try`/`catch`/`finally` joins, exact-local type-predicate and assertion-function call flow, first-class `for...in` / `for...of` iteration-binding body typing without poisoning zero-iteration exits, `never`-returning expression termination through branch joins and assignment paths, typed function-end missing-return diagnostics, precise non-trivia specialization/call-target evidence spans for exact local callable identifiers and wrapper expressions, receiver-side method-slot/interface proof metadata for class-instance and interface member expressions, and now suppresses exact-call / receiver-method proof emission plus checker-side callable-signature recovery once `any`-erased aliases or receivers cross the current flow graph, alongside a first frontend-to-HIR lowering path that now covers straight-line function bodies, simple local assignment/rebinding, branch-joined SSA merge synthesis, nested-block return-heavy `if` / `else` control flow, and hoisted local function declarations compiled through the source-file pipeline as separately addressable same-file managed bodies, turning parameter/local identifier references plus guarded member-call callees into real SSA values and branch-shaped HIR callsites. The same frontend slice now also carries normalized parser snapshot goldens plus checker conformance snapshots so broad syntax-tree shape, flow analysis, evidence emission, diagnostics, and frontend-lowered guarded-call regressions are locked down beyond one-off unit assertions.

Architecture notes also live under `docs/architecture/`, starting with:

- `docs/architecture/aot-stack-maps.md`
- `docs/architecture/addon-abi.md`
- `docs/architecture/allocator-benchmarks.md`
- `docs/architecture/allocator-design.md`
- `docs/architecture/backend-decision.md`
- `docs/architecture/compiler-pipeline.md`
- `docs/architecture/frontend-parsing.md`
- `docs/architecture/host-event-backend.md`
- `docs/architecture/product-milestone.md`
- `docs/architecture/semantic-baseline.md`
- `docs/architecture/target-platforms.md`
- `docs/architecture/async-context.md`
- `docs/architecture/callable-layout.md`
- `docs/architecture/dynamic-code.md`
- `docs/architecture/gc-design.md`
- `docs/architecture/handle-scope-abi.md`
- `docs/architecture/object-model.md`
- `docs/architecture/storage-layout.md`
- `docs/architecture/weak-references.md`
- `docs/architecture/vthread-model.md`

The checklist is the source of truth for sequencing. The instruction file forces hardest-first execution. The loop script lets Copilot keep taking one serious bite at the hardest remaining problem until `done.txt` or a stop flag is written.

## Running The Loop

Install the current GitHub Copilot CLI so the `copilot` binary is available, then run:

```bash
cargo run --bin copilot-loop --
```

Stop conditions:

- `touch done.txt`
- `touch .ts4-stop`

Per-iteration logs are written under `.copilot-loop/logs/`.

## Current Status

This repository is still design-first rather than a full end-to-end compiler/runtime, but it is now decisively Rust-first in both implementation and tooling. The legacy native GC/runtime slice, focused GC tests, allocator benchmark, and repository control scripts have been replaced with Cargo-managed Rust targets under `runtime/gc/`, `tests/gc/`, `benchmarks/`, and `scripts/`, and the old native-source counterparts have been removed. The implemented Rust slices now cover exact handle-scope rooting and foreign-thread transitions, tracing descriptors with weak-processing dispatch and ephemeron/finalization worklists, runtime-owned weak cleanup scheduling onto main-thread and vThread home domains with GC-visible queued roots, first-class `WeakRef` / `FinalizationRegistry` / `WeakMap` / `WeakSet` runtime objects with kept-object turn buffers and ephemeron-backed storage, AOT stack-map image emission plus runtime publication/retirement, allocator arena-partition benchmarking with a shared line-oriented trace ABI plus live old-space/pinned-space capture through the current `GcController` / `SweepHeap` runtime, write-barrier slow paths with remembered-set/card-table maintenance plus sharded SATB mark-queue routing and collector phase handshakes, collector-owned sweep/reclaim decisions for old/pinned/LOS spaces with reuse/decommit/release bookkeeping, minor-collection root discovery driven by published young-pressure roots plus remembered-set dirty-card snapshots, safepoint-style GC stress triggering, phase-specific pause histograms, per-cycle collector telemetry, fragmentation telemetry, structural heap verification, debug-build corruption detection, a native `runtime/async_context.rs` slice for snapshot capture, binding overlays, `executionAsyncId`/`triggerAsyncId` state, and hook-lifecycle telemetry, a native `runtime/sync.rs` slice covering fair `Mutex`/`RwLock`/`ConditionVariable`/`Semaphore` coordination with vThread-attributed ownership and waiter snapshots plus interruptible mutex/rwlock/semaphore/condition-variable waits, a native `runtime/diagnostics.rs` slice that turns live vThread, synchronization-resource, mailbox, and generic host-wait snapshots into structured long-running-work, blocked-wait, queue-backlog, overdue-timer, and deadlock-cycle reports, a native `runtime/host_wait.rs` slice that now also provides concrete wait/notify primitives, owner-shutdown wakeups, cooperative interruption polling, and timeout-aware waits for blocking foreign/addon/host-I/O wait sites, a native `runtime/host_async.rs` slice that packages one-shot `HostIo` / `AddonIo` completion records over those shared wait resources plus captured `IoHandle` / `NativeAsyncResource` snapshots so blocked waiters inherit diagnostics/shutdown recovery, bounded waits can time out without tearing down the resource, and completion callbacks re-enter the owning vThread with preserved `AsyncLocalStorage` / `async_hooks` ancestry and explicit completion-lifetime / owner-queue telemetry, a native `runtime/host_event.rs` slice that freezes the per-platform event-backend policy and now provides real Darwin/BSD `kqueue`, Linux/Android `epoll`, and Windows `IOCP` pollers with backend-neutral readiness tokens, `EVFILT_USER` / `eventfd` / posted-completion wakeups, host-wait publication, shutdown-driven wake integration, backend-generic readiness/deregistration coverage, and low-noise poll latency / registration-depth telemetry, a native `runtime/host_fs.rs` slice that layers a dedicated blocking-file worker pool on top of that same `HostAsyncCompletion` path for whole-file read/write, streaming file-handle open/read/write/flush/close operations, ordered file-handle write/flush/close sequencing, per-handle high/low watermark backpressure snapshots plus waitable drain relief, metadata, rename, directory creation, file removal, deterministic directory enumeration primitives, per-request/runtime telemetry, and timed join surfaces for callers that need bounded waits, a native `runtime/host_net.rs` slice that layers worker-pooled DNS lookup and TCP listener/connect/accept/read/write/shutdown/close primitives onto that same completion path, now with ordered write-side sequencing for queued writes/shutdown/close plus per-stream high/low watermark backpressure snapshots and waitable drain relief alongside the existing handle-oriented telemetry and pending-only queued cancellation, plus a Unix nonblocking readiness path and a Windows `IOCP` overlapped-completion path for steady-state connected-stream reads and writes on the shared host-event boundary, a native `runtime/host_timer.rs` slice that layers runtime-owned timeout and interval scheduling onto destination vThreads with stable `Timer` async-resource lifetimes, GC-visible timer/task-handle/interval-handle root publication, pending-timeout cancellation, retained repeating-callback snapshots, and per-runtime lateness telemetry, a first Rust-native `runtime/vthread.rs` core that now covers lazy 1:1 worker bring-up, FIFO inbound task execution, first-class mailbox delivery across vThreads, explicit async-resource callback enqueueing, one-shot and repeating timer scheduling with clear-on-shutdown re-arm behavior, per-vThread microtask draining, promise/await continuation scheduling on the same local microtask domain, await-compatible task handles, interval handles, pending-only cancellation, drain-versus-cancel-pending shutdown for tasks and active timers, shutdown-driven cooperative interruption checkpoints for running work, queue/parking telemetry, GC-visible publication for task, buffered mailbox-message, async-callback, timer, interval-handle, microtask, continuation, and task-handle roots, async-context capture/install for accepted tasks, mailbox receives, queued microtasks, timers, repeating interval callbacks, and explicit host callbacks, plus opt-in immutable-copy transport, detachable ownership-transfer handles, mutex/rwlock-backed shared synchronized handles, mailbox-receive wait metadata, native mailbox contention benchmarks for the three transfer paths, a broader native scaling benchmark for CPU fanout, mixed event-loop traffic, and mailbox pipelines, structured benchmark reports for those allocator/vThread suites, and a first native `src/compiler/` slice that now combines an initial HIR/MIR/LIR stack, verifier-backed effect modeling, environment materialization/lifting for direct-`eval`-visible and cross-vThread-shared bindings, explicit closure lowering into callable allocations plus unpublished closure-initialization plans, explicit async-function entry lowering into result-promise plus async-activation operations, explicit `await` suspension lowering into continuation-registration instructions with logical resume-point ids, compiler-owned spill stores/loads for generic pre-suspension async live values, await-free mixed-entry/sibling-overlap shared-tail cloning for resumed async continuations, explicit generator-object creation plus `yield` suspension lowering into resumable HIR/MIR/LIR operations, compiler-owned outer/inner generator splitting with spill/reload support for pre-`yield` live values, continuation-clone handling for resumed `.next()` paths, configured `.throw()` / `.return()` re-entry through protected/finally-style generator regions with helper fallback for resume points that do not expose abrupt re-entry targets, `await`/`yield`-specific live-root derivation for activation/awaited and generator/yielded operands at suspension safepoints, native-backend closure adapter sequences, explicit GC lowering for barriers and safepoints, standalone poll lowering for allocation slow paths and non-call polls, a bounded direct-managed-call MIR inlining pass that now accepts straight-line and join-free branching environment-free infallible callees, clones in-block caller continuations per callee return path when the branch tree stays local to the caller block, synthesizes an explicit poll when removing a managed-call safepoint would otherwise erase the only nearby poll, backend-seeded AOT layout derivation from LIR live-root analysis with typed stack-map bindings, compiler-owned prepared AOT image artifacts that bundle normalized stack-map images plus emitted bytes and publish them into the runtime registry, install-time relocation fixups driven by compiler-owned relocation metadata plus a shared link-resolver boundary for AOT/JIT code ids, runtime-owned helper/poll entrypoints, unwind/debug records, concrete arity-specialized managed/JIT/foreign call adapters that keep direct target ids as runtime data instead of install-time patched callee addresses, and a bootstrap `runtime/call_dispatch.rs` registry for the current executable callable-entry slice that now also includes arity-aware host-entry callback adapters wired through raw `RuntimeThreadState*` foreign-callback re-entry and the shared `invoke_foreign_callback` handle-scope ABI, a host-specific Windows `VirtualAlloc` / `VirtualProtect` / `FlushInstructionCache` sealing path on the same installed-code publication boundary, installed single-fragment JIT artifacts that reuse the same publication path, compiler-owned symbol resolution for installed AOT function ids and JIT fragment ids, explicit foreign/addon call-shim lowering for direct and indirect native targets, explicit native-safe/wait metadata preservation for blocking foreign/addon shims and host callbacks, matching host-entry adapter lowering through the shared `invoke_foreign_callback` handle-scope entry helper, explicit debugger/profiler/crash-reporting JIT tooling pins that retain retired published images after cache/object handles let go, and MIR optimizer coverage for integer constant folding, branch simplification, jump threading, unreachable-block pruning, and bounded direct-call inlining. The repository also now ships a native `ts4` CLI driver for `build` / `run` / `test` / `bench` with a parallel test runner, exact-name selection, `--gc` / `--vthread` tag filters, subfolder filters, `--all` versus fast-suite defaults, per-failure artifact capture, and baseline save/compare support for tracked benchmark metrics. The next hard follow-on work is broadening the supported native backend surface, feeding the new pause telemetry from actual mutator handshakes and generated safepoint polls, capturing allocator traces from compiled JS/TS mutators and Node-style workloads on top of the new live old-space path, scaling the new Unix-readiness and Windows-`IOCP` stream/backpressure contract toward higher-throughput shared-poller networking, and bringing up the remaining built-in/Node-compatibility layers on top of the now-Rust-native foundation.

On the frontend checker path, equality-correlated narrowing now flows across compared identifiers and property paths, common comparison/arithmetic binary expressions now produce boolean/numeric/string result types instead of collapsing to `unknown`, and receiver-proven predicate/assertion members now participate in the same flow and call-result typing path as exact local helpers.

The frontend/compiler path now also publishes exact receiver-slot evidence for explicit destructuring-assignment properties, lowers exact property destructures through direct or version-guarded slot loads when compatible bindings exist, preserves loop-carried `MergeValue` joins for locals rebound through destructuring assignment, and evaluates declaration-space indexed-access types across generic aliases, `keyof` projections, alias-resolved key unions, and array/tuple element lookups so `T["value"]`, `T[number]`, and `T[keyof T]` keep checked types plus binding/receiver shapes instead of collapsing to coarse `object`/`unknown`.

Queued host-filesystem, DNS, and TCP request handles now support pending-only cancellation before any worker begins execution, and Unix steady-state TCP reads/writes now switch connected sockets to nonblocking mode and wait on the shared host-event poller before retrying long-lived operations while preserving ordered write-side backpressure. The remaining host-I/O networking follow-on is the Windows `IOCP` connected-socket path plus higher-throughput steady-state socket benchmarking.
