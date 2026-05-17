# ts4 Master Checklist

This checklist is the execution source of truth for the repository.

It is also a living document. Add items when new hard problems are discovered, remove items that are no longer useful, and reorder work whenever better architectural understanding changes the critical path.

Operating rules:

- Work on the most difficult open blocker first.
- Keep this checklist current as ideas improve or assumptions fail.
- Do not build toy layers that will be thrown away later.
- Do not treat parser work, CLI polish, or package-manager extras as more important than GC, object model, vThreads, JIT, and Node compatibility.
- A box is only truly complete when the implementation, validation, and documentation all exist.
- The project is not done until `done.txt` is written with a final summary and explicit residual scope.

## Phase 0. Product And Architecture Gates

- [x] Freeze the product definition as a native TypeScript/JavaScript compiler and runtime, not a transpiler.
- [x] Freeze the primary goal as a Bun replacement with Node compatibility and superior performance on typed workloads.
- [x] Decide the first supported operating systems and CPU architectures.
- [x] Decide the minimum supported Rust toolchain, backend dependency policy, and host toolchain expectations.
- [x] Decide whether the first shipping backend is fully custom and ts4-owned.
- [x] Keep the compiler IR/backend boundary backend-agnostic until that backend decision is closed.
- [x] Define the owned scope of the ts4 backend explicitly: instruction selection, register allocation, code emission, relocations, unwind info, debug info, stack maps, and JIT infrastructure.
- [x] Define objective criteria for broadening the ts4-owned backend across more targets and JIT surface area.
- [x] Define the first public milestone and the non-goals for that milestone.
- [x] Define hard performance targets for startup, steady-state throughput, memory use, and GC pause time.
- [x] Define compatibility scorecards against Node, Bun, and `tsc`.
- [x] Define architecture review and design-doc expectations before major implementation begins.
- [x] Define the evidence needed before claiming a subsystem is production-ready.

## Phase 0.5. Implementation Bootstrap

- [ ] Initialize version control and ignore policy if the repository is not already under git.
- [x] Establish the repository layout for compiler, runtime, tests, benchmarks, tools, docs, and third-party code.
- [x] Choose and wire the primary native build system for local development and CI.
- [x] Define dependency acquisition and vendoring strategy for the native backend and any required runtime libraries.
- [x] Surface native backend host support and readiness diagnostics through compiler/tooling code.
- [x] Add a bootstrap build target that can compile an initial compiler/runtime/test-runner skeleton.
- [x] Migrate the existing GC/runtime implementation slice, focused tests, and benchmarks from C++ to Rust.
- [ ] Add baseline warning, formatting, static-analysis, and sanitizer policies for native code.
- [x] Add a smoke-test entrypoint that CI and local development can both run.
- [x] Replace legacy shell workflow helpers with Rust cargo binaries.
- [ ] Add developer setup documentation for supported host platforms.

## Phase 1. Semantic Reality Checks

### 1.1 JavaScript And TypeScript Semantic Boundaries

- [x] Specify the exact JavaScript semantic baseline and target ECMAScript edition.
- [x] Specify the exact TypeScript baseline, config model, and declaration-file compatibility goals.
- [x] Define how compile-time type evidence feeds runtime fast paths.
- [x] Define when dynamic behavior invalidates static assumptions.
- [x] Define how `any`, prototype mutation, accessors, descriptors, `delete`, and `Proxy` interact with optimization.
- [x] Decide whether the system supports deoptimization, guarded fast paths only, or another fallback mechanism.
- [x] Decide what semantics are fully supported in milestone 0 and what intentionally ships later.
- [x] Extend frontend lowering and optimizer guards from exact-local/member-call proofs to descriptor/accessor/prototype-version-aware property operations on real program graphs.
  - [x] Make exact-call and receiver-method proof emission plus checker-side callable-signature recovery respect flow-visible `any`-erased aliases and receivers instead of treating stale static bindings as optimization evidence.
  - [x] Add exact receiver-side class/interface data-property slot proof emission plus real frontend HIR lowering for guarded member loads/stores on parsed function CFGs while keeping accessors and computed members on conservative paths.
  - [x] Make descriptor/prototype boundary suppression flow-sensitive in the checker so guarded property/member evidence survives on predecessor paths and sibling branches until a boundary executes on that path.
  - [x] Narrow descriptor/prototype/`delete` suppression from whole-host poisoning to receiver/member-targeted boundary tracking so unrelated receivers and sibling members keep guarded evidence across real CFG joins.
  - [x] Lower recognized `Object`/`Reflect` prototype/descriptor mutation builtins through explicit runtime-helper HIR calls so guarded and opaque property behavior can coexist in the current real frontend CFG slice.
  - [x] Extend the same mixed guarded/opaque lowering path to `delete`, `__proto__`, and prototype-member write boundaries by adding compiler-owned generic named-property helper lowering for non-computed dot-member reads/writes/calls.
  - [x] Broaden the same conservative helper-lowered fallback from non-computed dot members to computed property keys once frontend property-key value lowering exists.
  - [x] Preserve guarded member-call/property lowering after unrelated descriptor/delete boundaries while still suppressing same-member shadowing and prototype-object/type-wide invalidation cases.
  - [x] Replace same-receiver/member proof suppression after targeted prototype/descriptor/`delete` boundaries with explicit guard requirements on checker evidence plus fail-closed slot-binding validation.
  - [x] Lower version-token-aware slot guards through real frontend HIR CFG branches that keep fixed-slot fast paths and generic helper fallbacks live for same-receiver property loads/stores and member calls after reflective mutation sites.
  - [x] Extend the same real frontend lowering slice across nullish `??` plus logical assignment `&&=` / `||=` / `??=` CFGs so guarded property fast paths survive RHS-only execution paths without reintroducing synthetic evidence.
  - [x] Lower explicit prototype/descriptor version-token slot guards from the current frontend helper-branch form into MIR/LIR inline guards and dedicated side exits once runtime token loads and slow-path ABI are frozen.
  - [x] Extend the same exact-receiver slot-proof path into object binding destructuring so exact class/interface parameter and local `{ value }` bindings can materialize through direct or version-guarded slot loads while accessors stay helper-backed.
- [x] Build negative differential coverage for `any`, prototype mutation, accessors/descriptors, `delete`, `Proxy`, and direct-`eval` optimization boundaries before enabling wider specialization.
  - [x] Add negative coverage ensuring `any`-erased aliases and receivers no longer surface exact call-target / guarded receiver-slot evidence, do not trigger argument-check specialization, and do not devirtualize through `lower_checked_call_target_evidence`.
  - [x] Add negative coverage ensuring unshadowed direct `eval(...)` suppresses exact-local and guarded receiver-method proof emission/devirtualization in the current host scope while shadowed `eval` bindings and outer sibling scopes keep their existing precision.
  - [x] Add negative coverage ensuring class accessors, class property declarations, and computed member expressions do not surface receiver-method evidence, and make computed-member shape inference fall back conservatively instead of recursing through `infer_expression_type`.
  - [x] Add negative coverage ensuring `any`-erased receivers, direct-`eval` host scopes, accessors, and computed members do not surface guarded data-property slot proofs.
  - [x] Add coverage ensuring targeted prototype mutation boundaries (`Object.setPrototypeOf`, `Reflect.setPrototypeOf`, `__proto__` writes, and prototype-member writes) attach prototype-version guard requirements to same-receiver/member evidence while host-wide ambiguity still suppresses evidence when no targeted guard key exists.
  - [x] Add coverage ensuring targeted descriptor mutation and `delete` boundaries attach descriptor-version guard requirements to same-receiver/member evidence while unrelated receivers and members keep their existing precision.
  - [x] Add negative coverage ensuring explicit `Proxy` construction and alias flows do not surface exact-local or receiver-slot evidence for proxy-tainted locals while untainted locals in the same scope keep their precision.

### 1.2 Dynamic Code (`eval`, `new Function`, Generated Modules)

- [x] Specify the exact dynamic-code pipeline from source string to machine code.
- [x] Define lexical environment handling for direct `eval`.
- [x] Define environment handling for indirect `eval`.
- [x] Define global-scope handling for `new Function`.
- [x] Define how generated modules are named, cached, and bound to loader contexts.
- [x] Define security and source-origin tracking for generated code.
- [x] Define source maps, stack traces, and debugger identities for generated code.
- [x] Define JIT cache keys, invalidation, and code lifetime management.
- [x] Define how JIT code calls AOT code and how AOT code calls JIT code.
- [x] Define the compile policy for cold versus hot generated code.
- [x] Decide whether OSR is needed or explicitly out of scope.

### 1.3 vThread Semantic Contract

- [x] Write the formal `VThread` API surface and lifecycle.
- [x] Freeze the 1:1 mapping between each live `VThread` and its backing OS thread, with lazy thread creation permitted.
- [x] Define the semantics of `thread.run(fn, ...args)` and the returned awaitable handle.
- [x] Define cancellation, shutdown, reuse, and failure propagation.
- [x] Define the per-vThread task queue semantics and ordering guarantees.
- [x] Define the local event-loop semantics for each `VThread`.
- [x] Define the guarantee that callbacks, timers, and queued tasks on the same `VThread` never run concurrently.
- [x] Define how async suspension points permit interleaving within one `VThread` without allowing concurrent execution on that same `VThread`.
- [x] Choose the sharing model: shared-heap with ordinary JavaScript-style reference semantics for heap values.
- [x] Freeze the rule that `VThread.run(fn, ...args)` does not structured-clone by default and preserves object identity for heap arguments.
- [x] Freeze the rule that closures submitted to a `VThread` retain access to their outer lexical environments.
- [x] Define environment lifting/boxing rules for closure-captured locals that escape across thread boundaries.
- [x] Define publication ordering so enqueuing work onto a `VThread` safely publishes arguments and closure environments to the backing thread.
- [x] Define how mutable closure-captured state behaves under races and what synchronization primitives are required.
- [x] Define how immutable captured values are represented.
- [x] Define how mutable captured values are represented.
- [x] Define how shared external resources cross vThread boundaries.
- [x] Define memory ordering guarantees and the synchronization story.
- [x] Define whether vThreads can touch the same object graph directly.
- [x] Define channels, mutexes, rwlocks, atomics, semaphores, and condition variables.
- [x] Define per-vThread event-loop behavior for timers, microtasks, and promises.
- [x] Define how pending tasks, timers, and queue entries owned by a `VThread` are published to GC as roots.
- [x] Define how exceptions, stack traces, and rejection reasons cross vThread boundaries.
- [x] Define AsyncLocalStorage/async-context propagation across `VThread.run`, promise continuations, and Node-compatible async hooks.
- [x] Define deadlock debugging expectations.
- [x] Define fairness and starvation requirements for the scheduler.

### 1.4 GC Correctness Gate

- [x] Write a GC design document before shipping any allocator code.
- [x] Evaluate the proposed `is_collectible_this_time` idea against formal concurrent GC invariants.
- [x] Evaluate the proposed `is_alive`-on-assignment idea against root completeness and memory-ordering requirements.
- [x] Prove why heap-store bookkeeping alone cannot discover stack and register roots.
- [x] Choose the collector family: concurrent mark/sweep, regional, mostly-moving, or hybrid.
- [x] Choose the barrier family: SATB, incremental-update, or hybrid.
- [x] Define the heap snapshot or tri-color invariant the runtime must preserve.
- [x] Define pause-time, throughput, and fragmentation goals that the collector must meet.
- [x] Define which objects can move and which must remain pinned.
- [x] Define how JIT code, native code, and vThreads publish roots safely.
- [x] Define weak references, finalizers, and ephemeron processing semantics for the chosen collector.

## Phase 2. Object Model, Metadata, And ABI

- [x] Define the universal object header layout.
- [x] Define tag/value representation for primitives, references, and extended numerics.
- [x] Decide between tagged unions, NaN-boxing, pointer compression, or another value model.
- [x] Define metadata tables for classes, interfaces, prototypes, and tracing descriptors.
- [x] Define how field offsets are emitted and stored.
- [x] Publish compiler-emitted class allocation layouts through program-wide allocation-site IDs so runtime/compiler-intrinsic execution uses authoritative field metadata for direct-slot objects.
- [x] Define how reflection finds layout metadata at runtime.
- [x] Define how private fields and brand checks are represented.
- [x] Define function object layout.
- [x] Define closure environment layout.
- [x] Define bound-function layout.
- [x] Define generator and async-function layout.
- [x] Define promise layout and scheduler integration points.
- [x] Define array storage variants and transitions.
- [x] Define string representation, interning, ropes, and external strings policy.
- [x] Define expando/dictionary storage for late-added properties.
- [x] Define rare-state sidecar layout for identity hashes, monitor state, expando maps, and external-resource hooks.
- [x] Define sparse array and dictionary-mode array layouts.
- [x] Define typed-array and DataView object layout plus backing-store ownership policy.
- [x] Define weak references, finalizers, and ephemeron metadata hooks.
- [x] Define per-type tracing descriptors for GC.
- [x] Define metadata serialization for debuggers, crash symbolization, and tooling.
- [x] Define the ABI between compiled code and runtime helper stubs.
- [x] Define the ABI between AOT code and JIT code.
- [x] Define the remaining public addon API surface, versioning, and external-resource ownership boundaries.

## Phase 3. Allocator And Heap Topology

- [x] Define the overall heap topology.
- [x] Decide whether each vThread gets a local heap, local allocation buffer, or both.
- [x] Define size classes and arena/slab geometry.
- [x] Benchmark per-class versus per-size-class arena partitioning.
- [x] Add allocator-telemetry trace replay to the arena-partition benchmark harness.
- [x] Re-run the arena-partition benchmark against live allocator telemetry once old-space runs exist.
- [x] Define large-object allocation and reclamation strategy.
- [x] Define page commit/decommit policy.
- [x] Define huge-page usage policy.
- [x] Define NUMA and core-local allocation policy.
- [x] Define metadata allocation and lifetime management.
- [x] Define lock-free queues only where they are measurably better than sharded locks.
- [x] Define remembered-set storage and publication paths.
- [x] Define slow-path refill behavior for local allocation buffers.
- [x] Define OOM handling and emergency-GC behavior.
- [x] Define allocator telemetry and sampling hooks.
- [x] Define fragmentation measurements and acceptable thresholds.

## Phase 4. Concurrent Garbage Collector

### 4.1 Root Discovery And Safepoints

- [x] Define the AOT stack-map image format, exact root-location taxonomy, and runtime publication ABI.
- [x] Build a native prototype that emits normalized `PublishedAotImage` tables from synthetic safepoint specs and rejects illegal derived-pointer roots.
- [x] Implement ts4-owned emitted AOT stack-map sections plus normalization into `PublishedAotImage`.
- [x] Wire future compiler/backend lowering to emit the shared ts4-owned AOT stack-map sections.
- [x] Build a native prototype for AOT stack-map runtime registration, exact PC lookup, and epoch-based retirement.
- [x] Implement AOT stack-map runtime registration, lookup, and epoch-based retirement.
- [x] Define stack-map requirements for JIT code.
- [x] Define safepoint insertion rules in generated code.
- [x] Define stop-the-world handshake behavior.
- [x] Define root sets for stacks, registers, globals, TLS, handles, JIT metadata, and native frames.
- [x] Define root publication for pending vThread tasks, message queues, timers, and async handles.
- [x] Define the exact handle-scope ABI for Rust helper frames and foreign callbacks without stack maps.
- [x] Build a native prototype for segmented handle arenas, scope rollback, parent-scope promotion, persistent handles, pin requests, exact root scanning, and foreign-thread lifecycle rules.
- [x] Implement thread-local handle arenas, scope rollback, and parent-scope promotion.
- [x] Implement persistent-handle registries, pin requests, and GC scanning for native-owned references.
- [x] Implement foreign-thread attach/detach and native-safe-region transitions.
- [x] Integrate managed-to-native helper stubs and foreign callback adapters with runtime handle-scope entry/exit.
- [x] Implement handle-scope verification for raw managed references surviving safepoints.
- [x] Wire future AOT/JIT lowering to the shared runtime helper/callback entry helpers once real codegen exists.

### 4.2 Marking, Barriers, And Work Distribution

- [x] Implement type/shape-specific tracing descriptors.
  - [x] Tie `FieldLayoutTable` entries to published strong trace slots and weak-processing edges so fixed-layout metadata and GC traversal metadata validate together, including tagged `Value` fields that only trace when they currently hold heap references.
- [x] Implement weak-processing descriptor dispatch for weak, finalizer, and ephemeron edges.
- [x] Implement weak-clearing worklists, ephemeron fixed-point iteration, and finalization enqueueing on top of descriptor dispatch.
- [x] Implement cleanup-job publication onto main-thread and vThread home domains with GC-visible queued roots and terminated-domain drop behavior.
- [x] Lower abstract LIR write barriers into backend-neutral SATB/card-mark fast-path plans with explicit overwritten-value operands.
- [x] Lower backend-neutral write-barrier plans into concrete backend helper/inline sequences once backend frame/register lowering exists.
- [x] Implement runtime barrier slow paths.
- [x] Implement concurrent mark queues.
- [x] Implement sharded or work-stealing marker queues.
- [x] Implement remembered-set maintenance.
- [x] Implement old-to-young tracking if using generations.
- [x] Implement write-barrier verification mode.
- [x] Implement collector handshake transitions between phases.

### 4.3 Sweep, Reclaim, And Move

- [x] Implement sweep logic for each space.
- [x] Implement free-list or bump-pointer reuse rules.
- [x] Implement pinned-object handling.
- [x] Implement compaction or evacuation if selected.
- [x] Implement forwarding metadata if objects move.
- [x] Drive minor-collection root discovery from remembered-set snapshots and young-pressure slow paths instead of explicit test-supplied root IDs.
- [x] Implement fragmentation mitigation if objects do not move.
- [x] Implement large-object reclamation.

### 4.4 Validation And Perf

- [x] Implement GC stress mode.
- [x] Implement heap verifier mode.
- [x] Implement corruption detection in debug builds.
- [x] Implement GC-level weak-ref, ephemeron, and finalization conformance tests for tracing descriptors.
- [x] Implement pause-time histograms and collector telemetry.
- [x] Feed pause telemetry from real mutator handshakes and generated safepoint polls once lowering/codegen exists.
- [x] Implement allocator + GC microbenchmarks.
- [x] Implement mutator/collector contention benchmarks.
- [x] Build hostile concurrent write-barrier stress coverage against remembered-set and SATB invariants.
- [x] Falsify core SATB/remembered-set invariants under bounded exhaustive hostile concurrent mutation schedules.

## Phase 5. vThread Runtime And Scheduler

- [x] Design the worker-pool and parking/unparking strategy.
- [x] Define worker reuse policy and pool sizing heuristics.
- [x] Implement vThread states and lifecycle transitions.
- [x] Implement result handles and `await` integration.
- [x] Attach async-context snapshot capture/install to accepted vThread tasks.
- [x] Implement cross-vThread message passing.
- [x] Implement immutable-copy transfer paths.
- [x] Implement explicit ownership transfer paths.
- [x] Implement shared synchronized handle paths.
- [x] Implement the inbound task-queue event-loop core and dedicated worker parking.
- [x] Implement per-vThread microtask queues.
- [x] Attach async-context snapshot capture/install to queued microtasks and promise continuations.
- [x] Integrate timers and async callbacks into vThread event loops.
- [x] Implement repeating timers and clearInterval-style re-arming semantics.
- [x] Integrate inbound-task and task-handle vThread roots into GC publication and scanning.
- [x] Extend vThread GC root publication/scanning to microtask queues and promise continuations.
- [x] Extend vThread GC root publication/scanning to timers.
- [x] Implement pending-task cancellation plus drain/cancel-pending shutdown semantics.
- [x] Implement cooperative interruption checkpoints for long-running user code plus shutdown-driven interruption requests.
- [x] Implement cooperative interruption for runtime-owned mutex, rwlock, and semaphore waits.
- [x] Extend cooperative interruption to condition-variable waits.
- [x] Extend cooperative interruption to future host-I/O waits once those await sites carry explicit runtime wait metadata.
- [x] Implement exception propagation and join semantics.
- [x] Implement lock primitives with fairness policies.
- [x] Implement channels or mailboxes as first-class primitives.
- [x] Implement diagnostics for stalls, deadlocks, and starvation.
- [x] Extend stall/deadlock diagnostics to mailbox receives via explicit runtime wait metadata.
- [x] Extend stall/deadlock diagnostics to future host-I/O waits once those await sites carry explicit runtime wait metadata.
- [x] Implement throughput and scaling benchmarks against real workloads.
- [x] Benchmark immutable-copy, ownership-transfer, and synchronized-handle mailbox paths under contention.

## Phase 6. Frontend: Lexer, Parser, Binder, Checker

 - [x] Choose the parsing strategy and document why.
 - [x] Bootstrap frontend source-text, span, parse-goal, and token/keyword tables on the chosen parser boundary.
 - [x] Implement the lexer including JSX/TSX, templates, unicode, decorators, and future-syntax policy.
- [x] Implement the lossless green tree, parser result/diagnostic surface, and parser event stream.
- [x] Implement Script/Module/FunctionConstructor parsing for a core JS/TS grammar slice with recovery.
- [ ] Broaden the parser to the remaining JS/TS grammar for a stable full-fidelity AST.
  - [x] Broaden the module export grammar across `export * as ns`, `export type * as ns`, `export as namespace`, and `export default interface` without reopening the lossless tree/binder boundary.
- [x] Replace raw token-bag TypeScript type annotations with structured lossless nodes for function/constructor, conditional, mapped, indexed-access, tuple, type-literal, query, predicate, and operator forms while keeping generic parameter/argument lists lossless on the existing tree boundary.
- [x] Add focused parser regression coverage for advanced TypeScript type syntax and TSX generic-arrow ambiguity on top of the lossless tree/debug-dump surface.
- [x] Broaden object-literal parsing across shorthand, computed-name, getter/setter, async, and generator member forms without reopening the lossless tree/event boundary.
- [x] Extend class-member lookahead across computed-name getter/setter and async method forms without reopening the lossless tree/event boundary.
- [x] Replace placeholder balanced-token binding-pattern parsing with structured array/object destructuring nodes, nested rest/default bindings, and declaration/parameter/catch/`for`-header coverage without reopening the lossless tree/event boundary.
- [x] Broaden the expression parser across conditional, yield, and tagged-template forms without reopening the lossless tree/event boundary.
- [x] Broaden the parser across labels, loop forms, switch clauses, exception-handling statements, and no-`in` `for` headers without reopening the lossless tree/event boundary.
- [x] Broaden the parser across class declarations/expressions, heritage clauses, class members/static blocks, enums, namespaces/modules, and exported TS declaration forms without reopening the lossless tree/event boundary.
- [x] Broaden the parser across TS/module declaration forms including `import =`, `export =`, and type-only import/export specifiers without reopening the lossless tree/event boundary.
- [x] Broaden the expression parser across dynamic `import()`, `import.meta`, `new.target`, postfix non-null assertions, and `as`/`satisfies` forms without reopening the lossless tree/event boundary.
- [x] Broaden the parser across optional chaining, `using` / `await using`, and static `with {}` import/export attribute clauses without reopening the lossless tree/event boundary.
- [x] Broaden the parser across decorator lists on exported declarations, class elements, and parameter positions without reopening the lossless tree/event boundary.
- [x] Teach parser ambiguity lookahead to drive TSX `<...>` versus generic/type-assertion JSX entry on top of the lexer's explicit JSX mode controls.
- [x] Broaden the parser across ambient TypeScript `declare`/`global`/`const enum` forms plus declaration-only function signatures and ambient namespace/module bodies without reopening the lossless tree/event boundary.
- [x] Broaden the parser/binder across ambient external-module string-literal declarations and `export import =` aliases without reopening the lossless tree/event boundary.
- [x] Implement the binder and symbol tables.
- [x] Implement namespace/module merging.
- [x] Add binder diagnostics for incompatible same-scope declaration collisions while preserving legal namespace/interface/function/enum merge families.
- [ ] Implement control-flow analysis and narrowing.
  - [x] Bootstrap a first checker pass that resolves local/parameter bindings from binder tables, records declared types plus reference-site types, and performs branch-sensitive narrowing for truthiness, nullish equality, `typeof`, and simple assignment updates.
  - [ ] Extend the checker from local/parameter branch narrowing to full TypeScript control-flow facts, richer assignment/path effects, and typed-AST-driven diagnostics.
  - [x] Add tagged-union discriminator narrowing across equality branches and `switch` cases so property-path discriminators refine receiver/member access on the current checker path.
  - [x] Extend predicate/assertion control-flow and call-result typing from exact local helpers to receiver-proven methods and callable properties so member-based guards narrow flow on the same checker path.
  - [x] Extend exact member-expression typing plus property-path flow facts across structural object/class/interface shapes, nested nullish guards, and path/base assignment invalidation so obvious property reads stop collapsing to `unknown`.
  - [x] Carry checker flow facts through short-circuit `&&`/`||`/`??` expressions, ternaries, and logical assignment operators so RHS/path-local references observe the narrowed environment.
  - [x] Join checker environments across `try`/`catch`/`finally` so catch parameters and finalizers participate in the current flow model.
  - [x] Add first literal-equality and `switch`-discriminant narrowing so strict-equality matches and comparable case bodies observe refined string/number/boolean/nullish flow facts, unreachable case bodies are diagnosed, and `break`/`continue` stop same-block reference analysis after control-flow exits.
  - [x] Make `switch` clause analysis fallthrough-aware and thread safe `null`/`undefined` residual flow into later clauses and `default` bodies so reachable labels are not misdiagnosed after fallthrough.
  - [x] Add typed-AST compatibility diagnostics for incompatible initializers, assignments, and declared returns while preserving declared flow facts after rejected writes.
  - [x] Treat `never`-returning expression paths as terminating flow so assignment effects, branch joins, and typed function-end return diagnostics stop merging unreachable environments back into reachable flow.
  - [x] Add call/new arity and typed-argument diagnostics for annotated local callables, receiver-proven members, and class constructors, including alias-aware `new` calls and `as`/non-null expression argument typing.
  - [x] Infer coarse call/new result types from annotated local functions, const aliases, callable-typed bindings, receiver-proven methods/properties, and predicate/assertion calls so obvious frontend call sites stop collapsing to `unknown`.
  - [x] Preserve destructured binding types from object/tuple annotations, optional/default pattern elements, and literal initializer patterns so bound locals stop collapsing to `unknown`.
  - [x] Add loop-aware checker flow for `while` / `do while` / `for` headers plus break/continue exit tracking so simple loop-carried assignments refine post-loop environments without letting switch-local breaks escape to enclosing loops.
  - [x] Extend checker control-flow and assignment effects through labeled statements plus `++` / `--` and non-logical compound assignments so labeled loop exits, labeled block breaks, and post-update mutable locals retain sound flow facts.
  - [x] Add exact-local type-predicate and assertion-function narrowing so direct calls to local predicate helpers refine identifier arguments across `if` branches and following assertion-guarded flow.
  - [x] Resolve named class/interface/enum/type-alias references plus intersection types into the coarse checked-type model, and thread that evidence through `instanceof` / `in` control-flow narrowing.
  - [x] Refine `for...in` / `for...of` body-entry environments so iteration bindings receive loop-assigned types, iterable identifiers shed nullish facts on the body path when representable in the coarse type model, and zero-iteration exits keep the pre-loop environment.
  - [x] Correlate equality-based flow facts across compared identifiers/property paths and infer boolean/numeric/string result types for common comparison and arithmetic binary expressions so typed locals and diagnostics stop collapsing to `unknown`.
- [x] Implement overload resolution.
- [ ] Refine overload ranking and diagnostics toward `tsc` parity for generic, contextual-typing, and declaration-heavy cases.
  - [x] Prefer more specific applicable overloads over generic or wider-parameter fallbacks across free calls and receiver-member calls instead of always taking declaration order.
  - [x] Surface best-candidate arity/type diagnostics alongside overload failures for calls and constructors instead of only emitting the generic overload-miss message.
  - [x] Extend best-candidate overload failure diagnostics across receiver-member and generic overload sets so the chosen failure also surfaces constraint and explicit-type-argument detail instead of only the generic overload-miss message.
- [ ] Implement generics and constraint solving.
  - [x] Add a first checker-side generic callable slice that parses function/method/function-type type parameters, infers coarse type arguments from call/new sites, applies `extends` constraints/defaults, and instantiates return types without reopening the binder/parser architecture.
  - [x] Extend generic class constructor inference so `new Box(value)` publishes instantiated property binding shapes through direct and aliased constructor targets, destructuring, and member access on the checker path.
  - [x] Extend declaration-space generic type references through annotated class/interface/type-alias binding and receiver shapes for nested object-shape evaluation.
  - [x] Seed declaration-space generic class/interface/type-alias receiver-member call signatures from annotated receiver type arguments so generic method and function-property member calls stop collapsing to `unknown` on the current checker path.
  - [x] Parse expression-level TypeScript type argument lists for call/new syntax and thread explicit generic instantiation through checker return typing, receiver-member signatures, constructor-backed binding shapes, and constraint/arity diagnostics.
  - [x] Preserve generic call/new result binding shapes and returned receiver shapes through inferred and explicit type-argument instantiation so property/member precision survives generic object-return flows instead of collapsing to coarse `object`.
  - [x] Instantiate generic default and dependent-constraint types against earlier receiver/local type arguments, preserve omitted-default binding/receiver shapes across type references and call/new/member instantiation, and accept trailing omitted explicit type arguments when defaults make them legal.
  - [x] Propagate generic class/interface heritage through `extends` so inherited property shapes, exact receiver shapes, and member call signatures survive renamed type parameters and multi-base interface composition.
  - [x] Evaluate declaration-space indexed-access types across generic aliases, `keyof` projections, alias-resolved key unions, and array/tuple element lookups so `T["value"]`, `T[number]`, and `T[keyof T]` preserve checked types plus binding/receiver shapes instead of collapsing to coarse `object`/`unknown`.
  - [x] Preserve string/number index signatures and mapped `?` / `-?` optional modifiers through declaration-space indexed-access and mapped-type evaluation so `{ [key: string]: T }`, `{ [index: number]: T }`, and required-property clones keep object-shape precision instead of collapsing to coarse `object`/`unknown`.
  - [ ] Extend generics beyond the current callable-local and first declaration-space slices to the remaining conditional, mapped, and broader object-shape evaluation gaps.
    - [x] Evaluate declaration-space conditional and mapped type aliases through generic bindings, remapped `keyof` member sets, and indexed-access consumers so `T extends U ? X : Y` and `{ [K in keyof T as K]: T[K] }` preserve checked types plus binding/receiver shapes instead of collapsing to coarse `unknown`/`object`.
    - [x] Distribute declaration-space conditional and mapped-key evaluation across bound union type arguments, including alias-backed union expansions, so `T extends ... ? ... : ...` and conditional mapped key sources stop collapsing to the non-distributed branch for current union-preserving generic inputs.
    - [ ] Extend the remaining declaration-space generic surface across deeper distributive/object-union parity and the remaining mapped/object-shape instantiation gaps.
      - [x] Make distributed conditional/object-union binding-shape merges conservative by optionalizing branch-only properties and dropping non-shared exact-receiver structure so generic branch-local members stop presenting as always present on merged object shapes.
- [ ] Implement declaration merging semantics.
  - [x] Preserve reopened namespace/module scopes plus interface overload merging on the current single-source binder/checker path.
  - [x] Treat namespace value surfaces as typed objects in the checker so direct `Namespace.member` and merged class/function namespace members support property typing, direct call/new resolution, and callable/class alias propagation.
  - [x] Resolve `import =` / `export import =` aliases through namespace value surfaces plus prepared ambient external-module members so direct member calls, constructor aliases, and qualified type references stay typed on the current checker path.
  - [x] Finish prepared ambient external-module class/member shape propagation so constructor aliases over `import = require("pkg")` surfaces preserve instance property typing as well as callable/qualified-type flows.
  - [x] Preserve generic ambient interface/type-alias return shapes through prepared declaration reification so project-graph and `types`/`typeRoots`-loaded namespace/module call results keep member typing and wrong-type diagnostics after type-argument instantiation.
  - [x] Add a reusable prepared ambient-declaration environment for manually supplied multi-file global `.d.ts` inputs so merged interface/class/namespace metadata and qualified ambient type references can flow through the current binder/checker path.
  - [x] Extend declaration merging across ambient multi-file `.d.ts` ingestion and project-graph-loaded declaration files so referenced ambient interfaces/namespaces keep merging on the reused binder/checker path.
- [x] Implement `.d.ts` ingestion and caching.
  - [x] Add a frontend-owned `prepare_ambient_declarations` path that prepares multi-file global ambient declaration metadata and reuses it when binding/checking a target source.
  - [x] Extend ambient declaration ingestion from manually supplied global `.d.ts` inputs to project-graph-loaded declaration files plus `types`/`typeRoots` package resolution with package-entry discovery.
  - [x] Extend ambient declaration ingestion across broader `include`/`exclude` file discovery, ambient external-module package loading beyond direct declaration entrypoints, and cache invalidation.
- [x] Implement `tsconfig` parsing.
  - [x] Add a frontend-owned JSONC-aware `tsconfig` loader with relative `extends` merging, accepted/source-intent/rejected-option diagnostics, and native CLI inspection output.
- [x] Implement project references and multi-project graphs on top of parsed `tsconfig` inputs.
  - [x] Build deterministic dependency-first referenced-project ordering with cycle and missing-target diagnostics on top of normalized `tsconfig` loading.
  - [x] Surface normalized multi-project graph inspection through `ts4 tsconfig --graph` and JSON output.
- [ ] Implement incremental frontend caches.
- [ ] Build parser differential tests against `tsc`.
  - [x] Add a first frozen TypeScript 5.6 syntax-diagnostic-start differential suite for advanced accepted grammar surfaces and wire it into the native test runner.
  - [x] Add a first frozen invalid-syntax recovery diagnostic-start differential suite for ambient/module, binding/control-flow, and mapped-type parser surfaces on the snapshot-backed harness.
  - [x] Harden ambient mapped-type parsing and zero-progress statement recovery so project-graph `.d.ts` differential cases with mapped-type trailing separators stop stranding top-level braces and blowing up parser memory.
  - [ ] Broaden parser differential coverage from invalid-syntax recovery into larger corpus-driven fixtures and broader malformed-program recovery parity.
- [ ] Build checker differential tests against `tsc`.
  - [x] Add a first frozen TypeScript 5.6 semantic-diagnostic-start differential suite for call/constructor argument typing and generic constraints in the native test runner.
  - [x] Extend the frozen semantic-diagnostic-start differential suite with mapped index-signature and required-mapped-modifier coverage so declaration-space object-shape regressions stay pinned against the TypeScript 5.6 baseline.
  - [x] Extend the frozen semantic-diagnostic-start differential suite across multi-file project-graph ambient declarations and `types`/`typeRoots`-backed ambient external-module cases.
  - [x] Extend the frozen semantic-diagnostic-start differential suite with distributed conditional object-union branch-property diagnostics so generic branch-local member accesses stay pinned against the TypeScript 5.6 baseline.
  - [x] Extend the frozen semantic-diagnostic-start differential suite with project-graph ambient generics, imported merged overloads, and ambient/type-root distributive conditional object-union cases so recent declaration-heavy checker work stays pinned through real workspace loading paths.
  - [ ] Broaden checker differential coverage from those curated single-file and ambient multi-file baselines to fuller project-graph, declaration-heavy, and semantic-parity coverage.

## Phase 7. Language Extensions

### 7.1 Numeric Tower

- [ ] Specify syntax and semantics for signed integer widths.
- [ ] Specify syntax and semantics for unsigned integer widths.
- [ ] Specify syntax and semantics for explicit float widths.
- [ ] Define literal typing and suffix policy if any.
- [ ] Define promotion rules between extended numeric types.
- [ ] Define overflow, wrap, saturate, or trap behavior.
- [ ] Define interop with `number` and `bigint`.
- [ ] Define typed array and tensor interop.
- [ ] Define codegen rules for fast typed arithmetic.

### 7.2 Operator Overloading And Slice Notation

- [ ] Specify operator overloading syntax.
- [ ] Specify overload resolution rules.
- [ ] Specify precedence and ambiguity rules.
- [ ] Specify overloadability for `+` and other operators.
- [ ] Specify overloadability for `[]` and slice expressions.
- [ ] Define the slice syntax surface and AST representation.
- [ ] Define lowering rules for slices.
- [ ] Define diagnostics for ambiguous or illegal overloads.
- [ ] Define `.d.ts` and tooling representation for language extensions.
- [ ] Build conformance tests for all extension syntax and semantics.

## Phase 8. IR, Optimization, And Lowering

- [x] Define the high-level IR.
- [x] Define the SSA or mid-level IR.
- [x] Define the low-level IR or backend-lowering boundary.
- [x] Define effect modeling for exceptions, allocations, barriers, and safepoints.
- [x] Implement IR verifiers.
- [x] Implement constant folding and canonicalization.
- [x] Implement inlining heuristics.
- [x] Broaden managed-call inlining from single-block callees to linear jump-connected environment-free MIR callees while preserving explicit safepoint behavior.
- [x] Broaden managed-call inlining from linear environment-free MIR callees to bounded join-free branching MIR callees by cloning in-block continuation suffixes per return path while preserving explicit safepoint behavior.
- [x] Extend managed-call inlining across acyclic branch joins by cloning shared joined tails plus in-block continuation suffixes per path while preserving explicit safepoint behavior.
- [x] Extend managed-call inlining across branch-join value merges once MIR carries explicit join-friendly continuation semantics.
- [x] Extend managed-call inlining across unwind edges once MIR carries explicit join-friendly continuation semantics and unwind-aware continuation cloning.
- [x] Extend unwind-aware managed-call inlining to caller-side `MayThrow` call sites and landing-pad continuation cloning.
- [x] Extend managed-call inlining across debug/call-frame metadata once MIR carries explicit join-friendly continuation semantics and frame-preserving debug metadata.
- [x] Implement closure lowering.
- [x] Implement environment materialization/lifting for direct-`eval`-visible bindings and cross-vThread captures.
- [x] Lower async-function entry scaffolding into explicit result-promise plus async-activation HIR/MIR/LIR operations.
- [x] Lower `await` suspension into explicit continuation-registration instructions with logical resume-point ids and root-preserving safepoint derivation.
- [x] Lower resume-aware MIR async bodies into outer wrappers plus inner resume-dispatch functions with explicit resumed-value/throw re-entry and promise-settlement helper calls.
- [x] Extend async outer/inner splitting beyond resume-aware MIR bodies by spilling generic cross-suspension live state instead of requiring continuation blocks to reload activation/resume inputs explicitly.
- [x] Extend async spill synthesis to await-free mixed-entry and sibling-overlapping continuation regions by cloning one shared resumed tail per resume point instead of requiring strictly single-entry regions.
- [x] Extend async spill synthesis to multi-root, merge-heavy, or await-containing mixed-entry continuation regions with fully general reload placement or broader continuation cloning.
- [x] Implement generator lowering.
- [x] Extend generator lowering from explicit `.next()` resume dispatch plus abrupt completion helper blocks to full `.throw()` / `.return()` re-entry semantics across protected regions and `finally` paths.
- [x] Implement escape analysis.
- [x] Use MIR escape-analysis results for stack promotion or unpublished-store barrier elision once local-object publication rules are explicit.
- [x] Implement bounds-check elimination where sound.
- [x] Implement local nullability/object-family refinement elimination for definitely non-null values and repeated dominating MIR guards.
- [x] Extend nullability/type-guard optimization from block-local refinement elimination to cross-block dominating facts and join-safe `MergeValue` fact intersections.
- [x] Extend nullability/type-guard optimization from cross-block facts to branch-success/branch-failure path-sensitive facts once explicit guard slow-path lowering exists.
- [x] Implement explicit slow-path or deopt lowering for failed nullability/type guards.
- [x] Implement monomorphization or specialization policy.
- [x] Lower specialization plans into cloned MIR/LIR bodies and code-cache identities once specialization planning is frozen.
- [x] Feed frontend-emitted type/shape evidence into specialization keys once parser/checker land.
- [x] Implement devirtualization where metadata allows it.
- [x] Feed frontend-emitted exact local callable proofs into devirtualization for identifier and wrapper expressions.
- [x] Track frontend receiver-side method-slot and structured-interface proof metadata for member expressions.
- [x] Lower frontend receiver-side method-slot/interface proofs into optimizer-visible devirtualization facts once exact slot identities and runtime-guarded lowering exist.
- [x] Extend frontend call-target evidence through const callable aliases plus constructor/receiver alias initializers so guarded devirtualization can keep consuming checked-source proof chains before full member-call lowering lands.
- [x] Thread guarded receiver-side slot proofs through real frontend-emitted member/property HIR/MIR lowering once lowering exists beyond external evidence injection.
  - [x] Add a first real frontend-to-HIR lowering slice for straight-line function declarations that emits guarded member-slot loads plus callee span/value/slot records from parsed callsites, so guarded receiver proofs no longer rely on synthetic MIR-only value ids.
  - [x] Lower frontend call-target evidence from span-driven call-site records plus slot guards so future member-call HIR/MIR lowering only needs to publish callee spans/value ids/slot guards instead of restating checker receiver metadata by hand.
  - [x] Make guarded member/property lowering fail closed when checked slot evidence lacks a compatible slot binding or slot-guard kind, so real frontend lowering cannot silently drop back to an unsound mismatched fast path contract.
  - [x] Extend that real frontend lowering slice to nested-block, return-heavy `if` / `else` control flow so guarded receiver-slot proofs now survive real frontend CFG lowering instead of only a single straight-line block.
  - [x] Extend that real frontend lowering slice across simple local assignment/rebinding plus SSA join synthesis so guarded receiver-slot proofs survive mutable local aliases through `if` joins instead of only immutable aliases.
  - [x] Preserve exact receiver-type identities through destructured parameter/local bindings so guarded member/property proofs survive helper-backed destructuring before real HIR/MIR lowering consumes those bindings.
  - [x] Extend the same exact-receiver slot-evidence and real frontend lowering path across explicit object/array destructuring assignment expressions so exact class/interface property destructures lower through direct or version-guarded slot loads and loop-carried locals keep their HIR/MIR merges.
  - [x] Broaden the same destructuring-assignment lowering path from explicit property/element targets to default initializers and rest targets once frontend lowering owns undefined-sensitive assignment destructuring semantics end to end.
  - [x] Broaden the same real frontend lowering path from `if`-join SSA merges to loop-carried locals, block-scoped shadowing, and richer statement forms so guarded proofs keep flowing through fuller frontend CFGs.
    - [x] Extend the same real frontend lowering path across `switch` fallthrough/`break`, `do...while`, and `throw` so guarded receiver-slot proofs now survive additional real CFG shapes instead of stopping at `if`/`while`/`for`.
  - [x] Extend the same real frontend lowering path across labeled block/loop control flow and block-scoped shadowing so guarded receiver-slot proofs survive labeled `break` / `continue` paths and outer-scope reuse instead of stopping at unlabeled CFGs.
  - [x] Extend the same real frontend lowering path across conditional `?:` expression CFGs so guarded receiver-slot proofs survive expression-valued branch merges instead of only statement-level branches.
  - [x] Extend the same real frontend lowering path across truthy `&&` / `||` short-circuit expression CFGs so guarded receiver-slot proofs survive expression-level branch-and-merge lowering instead of only statement CFGs.
- [x] Extend the source-file/frontend lowering slice across hoisted local function declarations and nested same-file exact-local call compilation so recursive local helper calls no longer stop at top-level-only function discovery.
- [x] Lower loop-carried MIR `MergeValue` instructions through LIR/backend edge-copy semantics so real frontend/source `while`-lowered functions no longer fail before native codegen.
- [x] Extend frontend numeric lowering from basic `+` / `-` / `*` to `/`, `%`, and arithmetic compound assignments so real source-file top-level scripts compile without benchmark-specific rewrites.
- [x] Extend typed frontend unary lowering across `+`, `-`, `~`, `!`, `void`, and exact-checked `typeof` so common unary source expressions compile through the fast path instead of stopping at `delete`-only lowering.
- [ ] Implement vectorization opportunities for typed numerics and tensor code.
- [x] Implement GC barrier and safepoint insertion as explicit lowering steps.
- [x] Implement optimization regression tests and performance baselines.
- [x] Extend bounds-check elimination from synthetic MIR `CheckBounds` proofs to frontend-emitted array/typed-array indexing once parser/checker lowering exists.
  - [x] Emit checker-owned fixed-shape array/tuple indexing evidence and frontend HIR `CheckBounds` guards for constant in-bounds computed member loads/stores so MIR bounds-check elimination now exercises real frontend-emitted indexing instead of synthetic-only guards.
  - [x] Extend the same frontend-evidence path to typed-array indexing and non-fixed-length array length publication by threading runtime-owned array/typed-array length helpers through checker evidence and frontend-emitted `CheckBounds` lowering.
  - [x] Lower runtime-length-proven indexed array/typed-array accesses through dedicated fast-path element helpers once the runtime surface can preserve bounds proofs without routing the actual load/store through the generic named-property helper.
- [x] Extend optimization baselines from synthetic MIR workloads to frontend-emitted project graphs once parser/checker land.
  - [x] Add frontend-emitted exact-local call/devirtualization/inlining benchmark coverage over parsed same-file TypeScript helper graphs.
  - [x] Add frontend-emitted fixed-shape tuple-indexing benchmark coverage so optimizer bounds-check baselines no longer depend on synthetic MIR alone.

## Phase 9. Native Code Generation And JIT

- [x] Select first-class target architectures.
- [x] Add a ts4-owned arm64 Darwin backend slice that lowers a narrow verified LIR subset directly to AArch64 text sections, typed relocations, Mach-O objects, and installed-code execution tests while failing closed on unsupported instructions.
- [x] Add explicit native-backend stub diagnostics for `x86_64` macOS, `riscv64`, ELF targets, and PE/COFF targets instead of attempting unsupported code generation implicitly.
- [ ] Expand the ts4-owned arm64 Darwin backend to full production LIR coverage, including guard slow paths, write barriers, standalone safepoints, unwind info, and debug info.
- [ ] Lower backend-neutral runtime-helper plans through the shared handle-scope entry-helper ABI on the ts4-owned backend rather than relying on the current narrow direct-call convention.
- [x] Route source builds and standalone executables through the ts4-owned backend on supported arm64 Darwin hosts.
- [x] Replace the provisional backend-specific runtime symbol namespace and wrapper exports with backend-neutral names.
- [ ] Add ts4-owned Mach-O executable emission for standalone Darwin builds and keep ELF/PE writers explicitly stubbed until their real bring-up lands.
- [x] Remove the remaining legacy backend modules, toolchain discovery, bundling path, and external backend dependencies.
- [x] Implement Windows executable-memory installation/protection/flush support for installed AOT/JIT sections.
- [x] Integrate the chosen AOT backend.
- [x] Rebase seed-derived stack/debug layouts against compiled symbol ranges and install seeded multi-function AOT images through the shared publication path.
- [x] Replace emitted `ts4.lir.*` placeholder calls with concrete runtime-owned compiler intrinsics plus built-in install-time symbol resolution for compiler-emitted native object execution.
- [x] Build backend-neutral runtime-helper call plans that target the shared handle-scope entry helpers and preserve call safepoint identities.
- [x] Implement call lowering for runtime helper calls.
- [x] Implement call lowering for JS/TS function calls.
- [x] Extend backend-neutral call lowering to explicit foreign/addon shims and host-entry adapters without widening the GC/rooting contract.
- [x] Derive safepoint live-root sets and typed stack-map bindings from LIR into backend-facing AOT layout records.
- [x] Publish compiler-emitted stack-map images into the runtime registry.
- [x] Wire real backend machine-code section installation to the compiler-owned stack-map publication path.
- [x] Implement relocation and link strategy.
- [x] Replace the remaining symbolic JS/foreign-call and host-entry adapter relocations with typed runtime-entrypoint relocations so nontrivial compiler-emitted native objects no longer need raw placeholder-symbol resolvers for those call families.
- [x] Add bootstrap builtin target registries for direct runtime-helper/managed/JIT/foreign adapter relocation resolution so compiler-emitted images can execute without test-only external symbol resolvers while the full callable entry ABI is still pending.
- [x] Replace the provisional runtime-symbol resolver stubs for managed/JIT/foreign adapter families with concrete arity-aware runtime entrypoint implementations and executable forwarding coverage.
- [x] Replace the provisional runtime-symbol resolver stubs for host-entry adapter families once the raw `RuntimeThreadState*` foreign-callback re-entry ABI is executable end to end.
- [x] Implement code cache management for JIT fragments.
- [x] Wire JIT cache handles into GC-owned function/module objects and active-frame lifetime tracking once dynamic code objects execute.
- [x] Encode per-kind dynamic-code source-origin builders and regression coverage so generated-module/object lifetime tests cannot accidentally reuse direct-eval lexical-shape identities.
- [x] Attach debugger/profiler/crash-reporting pin records to JIT code-handle lifetime so tooling can retain retired images independently of cache/object reachability.
- [x] Extend relocation fixups beyond AOT/JIT entrypoint symbols to runtime-helper, foreign-call, unwind, and debug records once executable object emission exists.
- [x] Implement W^X or equivalent executable-memory policy.
- [x] Implement symbol resolution across AOT/JIT boundaries.
- [x] Implement debug info for both AOT and JIT code.
- [x] Serialize compiler-owned debug-record images alongside emitted stack-map artifacts for offline object/JIT consumers.
- [x] Implement crash unwinding and symbolization.
- [x] Serialize compiler-owned unwind-record images alongside emitted stack-map artifacts for offline crash decoders.
- [x] Build compiler-owned inline-debug-record derivation from MIR debug sites plus backend-supplied origin/code-offset maps, and carry per-location inline frame chains through emitted artifacts, PC symbolization, and crash reports.
- [x] Lower MIR inline call-frame metadata into emitted AOT/JIT inline debug records and symbolized crash stacks once backend debug emission consumes per-operation debug scopes.
- [ ] Implement PGO and LTO strategy.
- [ ] Benchmark compile time versus runtime benefit.

## Phase 10. Dynamic JavaScript Surface Area

- [ ] Implement class declaration/expression lowering and runtime semantics.
  - [x] Support standalone-source class declarations with helper-backed constructor/prototype objects, declaration-only instance fields without initializers, zero-argument `new`, and helper-backed instance property reads/writes.
  - [x] Route standalone-source declared instance fields through compiler-intrinsic fixed slots so supported class `new` allocation and typed field reads/writes use direct field locations instead of named-property helpers.
  - [x] Extend standalone-source class lowering to install instance methods and static properties, materialize managed-function method values, initialize instance method slots during `new`, and preserve direct-slot `this.member` access inside supported instance methods.
- [ ] Implement prototype mutation semantics.
  - [x] Execute the bootstrap generic-helper path for `Object.setPrototypeOf` / `Reflect.setPrototypeOf` on compiler-intrinsic heap objects, including prototype-chain lookup and version-token invalidation for compiled helper callers.
  - [x] Execute the bootstrap generic-helper path for `Object.getPrototypeOf` / `Reflect.getPrototypeOf` on compiler-intrinsic heap objects so compiled source can introspect prototype links through the same helper-owned object state.
- [ ] Implement property descriptors.
  - [x] Execute the bootstrap generic-helper path for `Object.defineProperty`, `Reflect.defineProperty`, and `Object.defineProperties` data descriptors on compiler-intrinsic heap objects, including configurable-delete behavior and distinct `Object` versus `Reflect` return semantics.
  - [x] Extend the same executed helper path from data descriptors to accessor invocation semantics on compiler-intrinsic heap objects, including getter/setter execution through prototype lookup and `Object.defineProperties`.
  - [x] Thread strict-mode assignment failure behavior through helper-backed property stores for non-writable and getter-only descriptors.
  - [x] Preserve omitted descriptor fields and enforce non-configurable transition invariants for helper-backed `Object.defineProperty` / `Reflect.defineProperty` updates on compiler-intrinsic heap objects.
  - [x] Materialize bootstrap `Object.getOwnPropertyDescriptor`, `Reflect.getOwnPropertyDescriptor`, and `Object.getOwnPropertyDescriptors` results as compiler-intrinsic descriptor objects that round-trip through the existing helper-backed descriptor mutation path.
- [ ] Implement getters and setters.
- [ ] Implement `Proxy` and invariant enforcement.
- [ ] Implement `Reflect` behavior.
  - [x] Execute helper-backed `Reflect.deleteProperty` through the existing named-property delete path and treat it as a descriptor-version invalidation boundary on the checker/frontend-lowering path.
  - [x] Execute helper-backed `Reflect.get`, `Reflect.set`, and `Reflect.has` on compiler-intrinsic heap objects, including explicit-receiver accessor dispatch plus boolean success reporting for `Reflect.set`.
  - [x] Lower recognized `Reflect.get` / `Reflect.set` / `Reflect.has` calls through dedicated frontend runtime helpers and standalone-source wrapper shims instead of falling back to opaque generic calls.
- [ ] Implement `delete` semantics.
  - [x] Execute helper-backed `delete` on compiler-intrinsic heap objects, including configurable-own deletion, inherited-property fallback, and descriptor-version invalidation for guarded member-slot callers.
  - [x] Route module and `"use strict"` delete expressions through a dedicated strict runtime helper that rejects non-configurable own-property deletion while preserving the existing generic helper ABI and standalone-source wrapper surface.
- [ ] Implement sparse arrays and holes.
- [ ] Implement symbols and well-known symbols.
- [ ] Implement private fields and private methods.
- [ ] Implement decorators according to the chosen baseline.
- [ ] Implement regular expression engine strategy.
- [ ] Implement Intl strategy or dependency choice.
- [ ] Implement Date, Math, JSON, URL, Encoding, and other core built-ins.
- [x] Implement `WeakRef`, `FinalizationRegistry`, `WeakMap`, and `WeakSet` built-ins on top of the weak-processing metadata/runtime queue semantics.
- [x] Add built-in conformance coverage for `WeakRef.deref()`, `FinalizationRegistry.unregister`, and cleanup-job scheduling on top of the home-domain weak cleanup runtime.
- [ ] Differential-test dynamic behavior against Node and Bun.

## Phase 11. Module System And Node Compatibility

- [ ] Implement CommonJS loading.
- [ ] Implement ESM loading.
- [ ] Implement CJS/ESM interop.
- [ ] Implement package resolution rules.
- [ ] Implement exports/imports field handling.
- [ ] Implement conditional resolution.
- [ ] Implement `node_modules` traversal and caching.
- [ ] Implement JSON, WASM, and native-addon module loading behavior.
- [ ] Implement `require` and dynamic `import()` semantics.
- [ ] Implement environment variable and process semantics.
- [ ] Implement Buffer compatibility.
- [ ] Implement stream compatibility.
- [ ] Implement timer and event-emitter compatibility.
- [x] Stabilize interval async-resource teardown so `clear()`/shutdown paths emit `async_hooks.destroy` before waiters observe terminal completion across both local vThread timers and host-timer-backed intervals.
- [ ] Implement filesystem compatibility.
- [ ] Implement net, tls, http, https, and dns compatibility.
- [ ] Implement child_process compatibility.
- [ ] Implement crypto and zlib compatibility.
- [ ] Implement worker_threads interop or coexistence strategy with vThreads.
- [ ] Implement N-API or a strong compatibility bridge.
- [ ] Build compatibility suites using real Node packages.
- [ ] Track compatibility score versus Bun and Node over time.

## Phase 12. Async I/O Runtime

- [x] Choose the per-platform eventing backend.
- [x] Route concrete event-backend waits and addon-backed I/O completions through `runtime/host_wait.rs` so platform waiters inherit shared diagnostics and shutdown recovery.
- [x] Implement the first `runtime/host_event.rs` slice with backend-neutral readiness tokens plus a Darwin/BSD `kqueue` poller, `EVFILT_USER` wakeups, and host-async/vThread integration coverage.
- [x] Extend `runtime/host_event.rs` with a Linux/Android `epoll` backend, `eventfd` wake integration, and backend-generic readiness/deregistration coverage.
- [x] Implement the Windows `IOCP` host-event backend on the same backend-neutral poller boundary.
- [x] Implement async filesystem primitives.
- [x] Extend async filesystem primitives from whole-file ops and metadata to streaming file handles, rename, and directory-enumeration semantics.
- [x] Implement host timer primitives.
- [x] Implement socket and DNS primitives.
- [x] Implement stream backpressure behavior.
- [x] Extend stream backpressure from worker-pooled ordered write-side queues to long-lived file streams.
- [x] Extend stream backpressure from worker-pooled ordered write-side queues to readiness-backed steady-state sockets on Unix-like host-event backends.
- [x] Extend readiness-backed steady-state socket waits to Windows `IOCP`-connected stream operations.
- [x] Implement timeout-aware host waits/completions plus timed host-filesystem task joins.
- [x] Extend pending-only cancellation from closed host completions to queued host-filesystem request handles.
- [x] Extend pending-only cancellation from closed host completions to queued socket and DNS request handles.
- [x] Integrate I/O completion with vThread scheduling.
- [x] Define fairness between main loops and worker-backed vThreads.
- [x] Add tracing for I/O latency and queue depth.
- [x] Stabilize host/addon async-completion queue-depth telemetry by capturing owner backlog atomically at enqueue time.
- [x] Add high-connection-count and high-throughput benchmarks.

## Phase 13. Native Interop And Addons

- [x] Define the C ABI surface.
- [x] Define handle semantics for GC-managed objects.
- [x] Define pinning rules for native callbacks.
- [x] Define async native callback integration with event loops and GC.
- [x] Expand the bootstrap addon ABI v1 with tagged-value construction/inspection helpers and registered foreign-call coverage on top of the handle/pinning/async-resource bootstrap.
- [x] Expand the bootstrap addon ABI v1 with property helpers, managed-call helpers, and external-resource constructors/ownership wrappers backed by real object-sidecar storage.
- [x] Define native-safe-region and explicit wait-metadata lowering for blocking foreign/addon shims and host callbacks.
- [x] Define addon-originated async-resource ABI and lifecycle hooks for Node-compatible `AsyncLocalStorage` / `async_hooks` propagation.
- [ ] Implement addon loading policy.
- [ ] Implement fault isolation and diagnostics around native crashes.
- [ ] Build representative compatibility tests with real native modules.

## Phase 14. Tooling And Developer Workflow

- [x] Implement a native CLI driver for build/run/test/bench.
- [x] Add a native source-file build/run path that lowers a constrained top-level-function subset through the frontend and ts4-owned object pipeline.
- [x] Implement a native parallel test runner.
- [x] Retire legacy per-suite cargo test wrapper bins and wrapper-name redirects in favor of the native test runner.
- [x] Implement test selection by exact names.
- [x] Implement test selection by tags such as `--gc`.
- [x] Implement test selection by subfolder.
- [x] Implement `--all` and default fast-suite behavior.
- [x] Implement all-core compilation orchestration.
- [x] Implement concise default test output and detailed failure artifacts.
- [x] Implement a benchmark runner with baselines.
- [x] Link native source-file CLI builds into standalone host executables instead of raw object artifacts.
- [x] Extend the source-file CLI across module parse-goal retry, builtin `fs/promises` named-import wiring, standalone wrapper indirect-call adapters, real array-backed arbitrary-arity `VThread.run(fn, ...args)` execution, and normal dynamic-array lowering so updated acceptance files can build and run end to end.
- [x] Replace the source-file CLI's one-off builtin import hook with a descriptor-driven Node builtin module registry covering default, namespace, named, and `import = require(...)` bindings, `node:` specifier aliases, pre-interned namespace export keys, and first-class `fs`, `fs/promises`, `os`, and `http` materialization on the source runtime object model.
- [x] Reorganize source-file Node module loading under `runtime/node_builtins/` with per-module descriptors, builtin-vs-package-vs-JSON resolution, first-class `require` / `process` source globals, native `dotenv` / `dotenv/config` package loading, and expanded builtin namespaces (`path`, `querystring`, `url`, `util`, `assert`, `crypto`, `zlib`) so `ts4 run <file.ts>` can resolve builtin modules, sibling files, and `node_modules` packages without the old monolithic shim path.
- [x] Publish checker-computed source expression types into frontend lowering so source-file `console.log(...)` and equality operators can take typed fast paths for exact `string` / `number` / `boolean` operands, use direct small-arity console helper shims plus array-backed arbitrary-arity fallback, and still preserve dynamic `any` behavior for `process.env` / `dotenv` comparisons through runtime equality helpers.
- [x] Move exact source-file `number` execution off the i32-only lowering path onto float64-preserving runtime helpers for literals, arithmetic, comparisons, updates, truthiness, builtin numeric properties, and mixed dynamic `Promise.all` / array-length benchmark paths, while preserving float-valued typed-array/DataView reads and writes through the same source runtime lane.
- [x] Lower explicitly typed source-file `number` values through native `ConstantF64` / `BinaryF64` / `CompareF64` / `NegF64` / `TruthyF64` HIR/MIR/LIR plus raw AArch64 `f64` codegen so typed numeric arithmetic, comparisons, updates, and truthiness execute without runtime helpers while mixed or `any`-driven cases still fail closed onto the existing helper-backed dynamic path.
- [x] Extend checker-side source exactness so unannotated local bindings and single-result callable returns can infer exact `number` / `boolean` types, bare parameters default to `any`, and those inferred exact results feed the existing native `f64` source fast path without requiring explicit annotations at each local use site.
- [x] Extend the source-file typed-`number` native fast path across JS `ToInt32`-coercing bitwise and shift operators so `~`, `&`, `|`, `^`, `<<`, `>>`, and `>>>` lower through explicit word32 coercion plus signed/unsigned `i32 -> f64` rematerialization instead of reusing raw `f64` payload bits through the legacy i32 path.
- [x] Add explicit source-file typed-array policies for annotated `number[]`, `string[]`, packed `boolean[]`, and exact class arrays so empty arrays specialize into validated runtime storage, hot ops (`length`, indexed load/store, `push`) lower through representation-specific helper lanes for primitive typed arrays, boolean lanes pack eight values per byte, in-bounds indexed stores stay on specialized storage, remembered policy survives materialization to generic element maps, `any` inserts fail closed at runtime, and nested array/object console rendering preserves quoted strings plus class-aware fixed-field/expando shapes.
- [x] Add focused source-file regression coverage for exact-number `%` semantics on positive/negative integer and float operands so the native remainder path stays validated end to end.
- [x] Extend the same source-file lowering/runtime path across object literals with managed methods and `this`, dynamic `+` string concatenation fallback, common UTF-8 string helpers (`trim`, `toLowerCase`, `slice`, `substring`, `includes`, `startsWith`, `endsWith`, `indexOf`), and common array helpers (`join`, `slice`, `includes`, `indexOf`, `pop`) while preserving array element kinds so numeric arrays do not collapse into helper immediates during dynamic rendering.
- [x] Replace the source-file lowering fallback that routes large-arity `.run(...)` calls through the array-backed helper with exact `VThread.run` receiver proof so only real `VThread` receivers take that path.
- [x] Route source-file `eval(...)` and `new Function(...)` through the real runtime dynamic-code compiler, including source-global metadata publication, linked-fragment helper relocation, and canonical source string-literal reuse so `ts4 run <file.ts>` and standalone wrappers execute runtime strings without literal precompilation.
- [x] Replace the source-file CLI's helper-backed blocking `await` path with compiler-owned resumable async lowering and same-vThread continuation scheduling so suspended async work can interleave queued tasks on that same `VThread` without concurrent execution.
- [x] Implement source-file CLI/runtime typed-array length/load/store helpers plus fixed-length `ArrayBuffer` / builtin typed-array constructor support on top of the real typed-array view/backing-store object model so frontend-emitted typed-array bounds/indexed access can execute without falling back to fake helper-side tables.
- [x] Promote source-runtime builtins (`VThread`, `Promise`, `console`, `Object`, `Reflect`, `ArrayBuffer`, and fixed-length typed-array constructors) onto real builtin ambient symbols so checker and source lowering route helper-backed behavior by symbol identity instead of raw identifier text.
- [ ] Extend source-file CLI typed-buffer support across `DataView`, additional typed-array constructor overloads such as array-like/copy forms, and broader buffer/view edge semantics beyond the first fixed-length constructor slice.
  - [x] Add `DataView` builtin ambient/checker/lowering/runtime support with shared `ArrayBuffer`-backed get/set helpers and standalone wrapper shims.
  - [x] Add typed-array copy-constructor support for source arrays and existing typed-array views, including explicit constructor argument-presence metadata so small numeric offsets/lengths no longer alias helper sentinel values.
  - [ ] Extend the same constructor path to fully generic array-like/object key semantics and the remaining broader buffer/view edge cases without current key-space ambiguities.
- [ ] Implement source maps and debug mapping to original TS where possible.
- [ ] Implement compiler diagnostics with precise spans.
  - [x] Upgrade the source-file parser/binder/checker CLI path to render snippet-backed diagnostics with Unicode/tab-aware columns and underlined spans instead of bare `path:line:col` messages.
- [ ] Implement profiler and tracing integration.
- [ ] Implement crash capture and symbolized reports.

## Phase 15. Validation Strategy

- [x] Build unit tests for runtime primitives.
- [x] Build unit tests for allocator and GC internals.
- [x] Build parser golden tests.
- [x] Build checker conformance suites.
- [x] Build IR tests.
- [x] Build codegen snapshot or execution tests.
- [x] Extend codegen execution coverage from hand-authored installed-code stubs to compiler-emitted native object code once the real backend lands.
- [x] Add executed coverage for compiler-emitted self-contained native object code through the installed-code publication path on supported hosts.
- [x] Build JIT/dynamic-code tests.
- [x] Extend JIT/dynamic-code tests from cache/lifetime/tooling coverage to direct `eval`, indirect `eval`, `new Function`, and generated-module source semantics once frontend lowering exists.
  - [x] Add a runtime-owned dynamic-code request/origin/key contract plus focused source-identity coverage so direct `eval`, indirect `eval`, `new Function`, and generated modules share one canonical invocation-to-JIT semantic mapping before full frontend execution lands.
  - [x] Add a compiler-owned dynamic-code frontend preparation path that selects the correct parse goal per request, injects caller lexical bindings only for direct `eval`, and lowers ambient value reads/writes through environment slots without polluting local scopes.
  - [x] Add backend-gated executed dynamic-fragment coverage that compiles prepared direct `eval`, indirect `eval`, `new Function`, and generated-module sources through the real frontend/MIR/LIR/JIT installation path, including direct-`eval` ambient environment slots and observable source-helper side effects.
  - [x] Extend the same executed dynamic-code path from ambient value bindings to callable/type metadata and richer generated-module loader/export semantics so dynamic fragments exercise more than numeric/local/environment-slot source subsets.
  - [x] Bind `new Function` parameter descriptors through the synthetic constructor-body scope, lower them to real entry arguments, and execute those fragments with observable argument-dependent results.
- [x] Build vThread stress and race suites.
- [ ] Build Node compatibility integration suites.
- [ ] Build ecosystem smoke suites from real projects.
- [ ] Build differential tests against Node, Bun, and `tsc`.
- [ ] Build fuzzers for parser, IR, barrier logic, and JIT inputs.
- [ ] Build ASan, UBSan, and TSan jobs where applicable.
- [ ] Build long-running soak tests.
- [ ] Define the promotion bar from experimental to production-ready.

## Phase 16. Performance Engineering

- [ ] Create benchmark suites for startup latency.
- [ ] Create benchmark suites for server throughput and tail latency.
- [ ] Create benchmark suites for CLI workloads.
- [ ] Create benchmark suites for data-processing workloads.
- [ ] Create benchmark suites for AI/tensor-oriented typed numeric workloads.
- [ ] Create benchmark suites for allocation-heavy workloads.
- [ ] Create benchmark suites for vThread scalability.
- [ ] Create benchmark suites for dynamic-code-heavy workloads.
- [ ] Add regression budgets for startup, throughput, memory, and pause times.
- [ ] Add flamegraph-first regression workflows.

## Phase 17. Reliability, Security, And Operations

- [ ] Implement deterministic build options where feasible.
- [ ] Implement release artifact signing and hashes.
- [ ] Implement secure defaults for automation and shell execution.
- [ ] Implement guardrails against destructive commands in autonomous loops.
- [ ] Implement memory-corruption triage tooling.
- [ ] Implement fault injection for OOM, stalled threads, partial I/O, and signal interruption.
- [x] Implement versioned metadata and IR compatibility rules.
- [ ] Implement upgrade and migration policies across compiler/runtime versions.
- [ ] Implement security review for dynamic code, native interop, and runtime permissions.

## Phase 18. Packaging, Docs, And Release

- [x] Decide the current artifact model for native source builds on supported hosts.
- [ ] Produce installable packages for macOS.
- [ ] Produce installable packages for Linux.
- [ ] Produce installable packages for Windows.
- [ ] Publish architecture docs per subsystem.
- [ ] Publish contributor setup docs.
- [ ] Publish benchmark methodology docs.
- [ ] Publish compatibility matrices.
- [ ] Publish release notes and support policy.

## Phase 19. Done Criteria For A Serious Bun Replacement

- [ ] Native AOT compilation works on real TS/JS programs without emitting JS as the execution artifact.
- [ ] `eval` and `new Function` compile through the embedded dynamic-code path with usable stack traces and debugger support.
- [ ] Node compatibility reaches the declared acceptance bar.
- [ ] The vThread model is implemented, documented, benchmarked, and explicit about shared-memory semantics.
- [ ] The allocator and GC meet the declared pause-time and throughput targets.
- [ ] The parallel build and test tooling is stable and fast.
- [ ] The numeric extensions, operator overloading, and slice syntax are fully specified and tested.
- [ ] Ecosystem compatibility is competitive enough to justify migration from Bun or Node for the target audience.
- [ ] Documentation is strong enough for external contributors and adopters.
- [ ] `done.txt` exists with a final summary, measured results, and residual gaps.
