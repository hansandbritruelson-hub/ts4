use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn require_file(path: &Path) -> Result<(), String> {
    if path.is_file() {
        Ok(())
    } else {
        Err(format!("Missing required file: {}", path.display()))
    }
}

fn require_in_file(needle: &str, path: &Path) -> Result<(), String> {
    let contents = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    if contents.contains(needle) {
        Ok(())
    } else {
        Err(format!("Expected to find {needle:?} in {}", path.display()))
    }
}

fn require_all(path: &Path, needles: &[&str]) -> Result<(), String> {
    for needle in needles {
        require_in_file(needle, path)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    let addon_abi = root.join("docs/architecture/addon-abi.md");
    let aot_stack_maps = root.join("docs/architecture/aot-stack-maps.md");
    let aot_stack_map_proto = root.join("benchmarks/gc/aot_stack_map_registry_proto.rs");
    let allocator_bench = root.join("docs/architecture/allocator-benchmarks.md");
    let allocator_doc = root.join("docs/architecture/allocator-design.md");
    let backend_decision = root.join("docs/architecture/backend-decision.md");
    let object_model = root.join("docs/architecture/object-model.md");
    let product_milestone = root.join("docs/architecture/product-milestone.md");
    let semantic_baseline = root.join("docs/architecture/semantic-baseline.md");
    let storage_layout = root.join("docs/architecture/storage-layout.md");
    let async_context = root.join("docs/architecture/async-context.md");
    let callable_layout = root.join("docs/architecture/callable-layout.md");
    let dynamic_code = root.join("docs/architecture/dynamic-code.md");
    let handle_scope = root.join("docs/architecture/handle-scope-abi.md");
    let weak_refs = root.join("docs/architecture/weak-references.md");
    let vthread = root.join("docs/architecture/vthread-model.md");
    let readme = root.join("README.md");
    let checklist = root.join("checklist.md");
    let loop_script = root.join("scripts/copilot-loop.sh");
    let allocator_runner = root.join("scripts/run-allocator-benchmarks.rs");
    let aot_proto_runner = root.join("scripts/run-aot-stack-map-prototype.rs");

    for path in [
        &addon_abi,
        &aot_stack_maps,
        &aot_stack_map_proto,
        &allocator_bench,
        &allocator_doc,
        &backend_decision,
        &object_model,
        &product_milestone,
        &semantic_baseline,
        &storage_layout,
        &async_context,
        &callable_layout,
        &dynamic_code,
        &handle_scope,
        &weak_refs,
        &vthread,
        &readme,
        &checklist,
        &loop_script,
        &allocator_runner,
        &aot_proto_runner,
    ] {
        if let Err(error) = require_file(path) {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    }

    let validations: [(&Path, &[&str]); 15] = [
        (
            allocator_doc.as_path(),
            &[
                "# Allocator Geometry, Regions, And Memory Policy",
                "## Core Allocation Units",
                "## Size Classes And Slab Geometry",
                "## Young LABs And Slow-Path Refill",
                "## Remembered Sets And Card Publication",
                "## Large-Object Allocation And Reclamation",
                "## Page Commit/Decommit Policy",
                "## Huge-Page Usage Policy",
                "## NUMA And Core-Local Allocation Policy",
                "## Metadata Allocation And Lifetime Management",
                "## Synchronization Strategy And The Lock-Free Rule",
                "## OOM Handling And Emergency GC",
                "## Allocator Telemetry, Sampling, And Fragmentation Gates",
            ],
        ),
        (
            allocator_bench.as_path(),
            &[
                "# Allocator Arena-Partition Benchmarks",
                "## Decision Summary",
                "## Harness",
                "## Compared Policies",
                "## Current Results",
                "## Follow-On Work",
                "benchmarks/allocator/arena_partition_bench.rs",
                "scripts/run-allocator-benchmarks.rs",
            ],
        ),
        (
            backend_decision.as_path(),
            &[
                "# Backend Decision",
                "## Objective Triggers For A Future Custom Backend",
                "## Owned Scope If ts4 Replaces LLVM Later",
            ],
        ),
        (
            addon_abi.as_path(),
            &[
                "# Addon API Surface, Versioning, And External Resource Ownership",
                "## Runtime Entities",
                "## Public Surface Families",
                "## Versioning And Feature Negotiation",
                "## External Resources, Buffers, And Ownership",
                "## Async Resources, Callbacks, And vThread Domains",
            ],
        ),
        (
            aot_stack_maps.as_path(),
            &[
                "# AOT Stack Maps And Safepoint ABI",
                "## Runtime Entities",
                "## Exact Root Taxonomy",
                "## Frame-State And Register Rules",
                "## Safepoint Placement And Polling",
                "## AOT Image Format And Publication",
                "## Runtime Lookup And Scanning",
                "## Backend Boundary And LLVM Integration",
                "runtime/gc/aot_stack_map_registry.rs",
                "tests/gc/aot_stack_map_registry.rs",
                "benchmarks/gc/aot_stack_map_registry_proto.rs",
                "scripts/run-aot-stack-map-prototype.rs",
            ],
        ),
        (
            object_model.as_path(),
            &[
                "# Object Model And Metadata ABI",
                "## Universal Object Header",
                "## Generic `Value` Representation",
                "## Type Metadata Tables",
                "## Field Offsets In Codegen And Metadata",
                "## Tracing Descriptors",
                "## Metadata Serialization For Debuggers, Crash Symbolization, And Tooling",
            ],
        ),
        (
            storage_layout.as_path(),
            &[
                "# Indexed Storage, Strings, Private Fields, And Sidecars",
                "## Runtime Entities",
                "## Private Fields And Brand Checks",
                "## Expando/Dictionary Storage For Late-Added Properties",
                "## Array Storage Variants And Transitions",
                "## Sparse Array And Dictionary-Mode Layout",
                "## Typed Arrays, DataView, And Backing Stores",
                "## String Representation, Interning, Ropes, And External Strings",
                "## Sidecar Layout And Publication Rules",
                "## GC, Metadata, And ABI Consequences",
            ],
        ),
        (
            async_context.as_path(),
            &[
                "# Async Context, AsyncLocalStorage, And Async Hooks",
                "## Runtime Entities",
                "### `VThread.run` Propagation",
                "### Promise Reactions And `await`",
                "### Timers, I/O, And Native Resources",
                "## Callback Entry, Exit, And Hook Ordering",
                "## GC, Metadata, And ABI Consequences",
            ],
        ),
        (
            callable_layout.as_path(),
            &[
                "# Callable, Closure, And Promise Layouts",
                "## Ordinary Function Object Layout",
                "## Closure Environment Layout",
                "## Bound Function Layout",
                "## Generator And Async Function Layout",
                "## Promise Layout",
                "## Promise Reactions, Await Continuations, And Scheduler Integration",
            ],
        ),
        (
            product_milestone.as_path(),
            &[
                "# Product Definition, Milestone 0, And Evidence Bar",
                "## Product Definition And Primary Goal",
                "## First Public Milestone: Milestone 0 Native Runtime Preview",
                "## Explicit Non-Goals For Milestone 0",
                "## Performance Targets",
                "## Compatibility Scorecards",
                "## Architecture Review And Design-Doc Expectations",
                "## Evidence Required Before Claiming Production-Ready",
            ],
        ),
        (
            semantic_baseline.as_path(),
            &[
                "# JavaScript/TypeScript Semantic Baseline And Optimization Contract",
                "## JavaScript Baseline And Target ECMAScript Edition",
                "## TypeScript Baseline, Config Model, And Declaration Goals",
                "## Compile-Time Type Evidence And Runtime Fast Paths",
                "## When Dynamic Behavior Invalidates Static Assumptions",
                "## `any`, Prototype Mutation, Accessors, Descriptors, `delete`, And `Proxy`",
                "## Guarded Fast Paths Instead Of Deoptimization",
                "## Milestone-0 Semantic Support And Deferred Areas",
            ],
        ),
        (
            dynamic_code.as_path(),
            &[
                "# Dynamic Code And JIT Pipeline",
                "## Invocation Modes And Scope Rules",
                "## Pipeline From Source String To Published Code",
                "## Code Identity, Cache Keys, And Lifetime",
                "## AOT/JIT Interop Contract",
                "## OSR Decision",
            ],
        ),
        (
            handle_scope.as_path(),
            &[
                "# Native Handle-Scope ABI",
                "## Runtime Entities",
                "## Handle Classes And Lifetime Rules",
                "## Managed-To-Native Helper ABI",
                "## Foreign Callback And Thread Attachment ABI",
                "## GC Scanning And Safepoint Contract",
                "## Native Interop Boundary",
                "runtime/gc/handle_scope.rs",
                "tests/gc/handle_scope.rs",
                "benchmarks/gc/handle_scope_proto.rs",
                "scripts/run-handle-scope-prototype.rs",
            ],
        ),
        (
            weak_refs.as_path(),
            &[
                "# Weak References, Finalizers, And Ephemerons",
                "## `WeakRef` Semantics",
                "## `FinalizationRegistry` Semantics",
                "## Ephemeron Semantics",
                "## Major-Collection Processing Order",
                "## Minor-Collection Integration",
                "## Metadata And Object-Model Hooks",
                "## Native Handles And Host-Resource Finalization",
                "## Cleanup Scheduling And vThread Affinity",
            ],
        ),
        (
            vthread.as_path(),
            &[
                "# VThread Model",
                "## Public API Surface",
                "## Lifecycle",
                "## Task Queue And Ordering",
                "## Event-Loop Semantics",
                "## Async-Context Propagation",
                "## Captured-State Representation",
                "## Synchronization Primitives And Memory Ordering",
                "## Cancellation, Shutdown, And Reuse",
                "## Failure Propagation And Diagnostics",
                "## Fairness, Starvation, And Deadlock Diagnostics",
            ],
        ),
    ];

    for (path, needles) in validations {
        if let Err(error) = require_all(path, needles) {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    }

    if let Err(error) = require_all(
        &readme,
        &[
            "docs/architecture/allocator-design.md",
            "docs/architecture/allocator-benchmarks.md",
            "docs/architecture/aot-stack-maps.md",
            "docs/architecture/backend-decision.md",
            "docs/architecture/compiler-pipeline.md",
            "docs/architecture/frontend-parsing.md",
            "docs/architecture/host-event-backend.md",
            "docs/architecture/object-model.md",
            "docs/architecture/product-milestone.md",
            "docs/architecture/semantic-baseline.md",
            "docs/architecture/storage-layout.md",
            "docs/architecture/target-platforms.md",
            "docs/architecture/async-context.md",
            "docs/architecture/callable-layout.md",
            "docs/architecture/dynamic-code.md",
            "docs/architecture/handle-scope-abi.md",
            "docs/architecture/addon-abi.md",
            "docs/architecture/weak-references.md",
            "docs/architecture/vthread-model.md",
            "The target is not a TS-to-JS transpiler.",
            "explicit goal of replacing Bun.js for performance-sensitive workloads",
            "The product definition, first public milestone, scorecards, and production-evidence bar are now frozen",
            "The ECMAScript 2024 / TypeScript 5.6-era semantic baseline",
            "first guarded-fast-path-without-deopt policy",
            "The first public milestone, explicit non-goals, performance targets, compatibility scorecards",
            "benchmarks/gc/aot_stack_map_registry_proto.rs",
            "scripts/run-aot-stack-map-prototype.rs",
            "versioned metadata-serialization image used by debuggers, crash symbolization, and tooling",
            "typed-array/DataView backing-store ownership",
            "public addon surface, versioning rules, and external-resource ownership boundaries",
            "benchmarks/allocator/arena_partition_bench.rs",
            "scripts/run-allocator-benchmarks.rs",
        ],
    ) {
        eprintln!("{error}");
        return ExitCode::from(1);
    }

    if let Err(error) = require_all(
        &checklist,
        &[
            "- [x] Define size classes and arena/slab geometry.",
            "- [x] Benchmark per-class versus per-size-class arena partitioning.",
            "- [x] Re-run the arena-partition benchmark against live allocator telemetry once old-space runs exist.",
            "- [x] Define large-object allocation and reclamation strategy.",
            "- [x] Define page commit/decommit policy.",
            "- [x] Define huge-page usage policy.",
            "- [x] Define NUMA and core-local allocation policy.",
            "- [x] Define metadata allocation and lifetime management.",
            "- [x] Define lock-free queues only where they are measurably better than sharded locks.",
            "- [x] Define remembered-set storage and publication paths.",
            "- [x] Define slow-path refill behavior for local allocation buffers.",
            "- [x] Define OOM handling and emergency-GC behavior.",
            "- [x] Define allocator telemetry and sampling hooks.",
            "- [x] Define fragmentation measurements and acceptable thresholds.",
            "- [x] Define the universal object header layout.",
            "- [x] Define tag/value representation for primitives, references, and extended numerics.",
            "- [x] Decide between tagged unions, NaN-boxing, pointer compression, or another value model.",
            "- [x] Define metadata tables for classes, interfaces, prototypes, and tracing descriptors.",
            "- [x] Define how field offsets are emitted and stored.",
            "- [x] Define how reflection finds layout metadata at runtime.",
            "- [x] Define how private fields and brand checks are represented.",
            "- [x] Define function object layout.",
            "- [x] Define closure environment layout.",
            "- [x] Define bound-function layout.",
            "- [x] Define generator and async-function layout.",
            "- [x] Define promise layout and scheduler integration points.",
            "- [x] Define array storage variants and transitions.",
            "- [x] Define string representation, interning, ropes, and external strings policy.",
            "- [x] Define expando/dictionary storage for late-added properties.",
            "- [x] Define rare-state sidecar layout for identity hashes, monitor state, expando maps, and external-resource hooks.",
            "- [x] Define sparse array and dictionary-mode array layouts.",
            "- [x] Define typed-array and DataView object layout plus backing-store ownership policy.",
            "- [x] Define per-type tracing descriptors for GC.",
            "- [x] Define metadata serialization for debuggers, crash symbolization, and tooling.",
            "- [x] Define weak references, finalizers, and ephemeron processing semantics for the chosen collector.",
            "- [x] Define the remaining public addon API surface, versioning, and external-resource ownership boundaries.",
            "- [x] Freeze the product definition as a native TypeScript/JavaScript compiler and runtime, not a transpiler.",
            "- [x] Freeze the primary goal as a Bun replacement with Node compatibility and superior performance on typed workloads.",
            "- [x] Keep the compiler IR/backend boundary backend-agnostic until that backend decision is closed.",
            "- [x] If ts4 later replaces LLVM, define the owned scope explicitly: instruction selection, register allocation, code emission, relocations, unwind info, debug info, stack maps, and JIT infrastructure.",
            "- [x] Define objective criteria that would justify replacing the LLVM-based first backend with a ts4-owned custom backend later.",
            "- [x] Define the first public milestone and the non-goals for that milestone.",
            "- [x] Define hard performance targets for startup, steady-state throughput, memory use, and GC pause time.",
            "- [x] Define compatibility scorecards against Node, Bun, and `tsc`.",
            "- [x] Define architecture review and design-doc expectations before major implementation begins.",
            "- [x] Define the evidence needed before claiming a subsystem is production-ready.",
            "- [x] Specify the exact dynamic-code pipeline from source string to machine code.",
            "- [x] Define lexical environment handling for direct `eval`.",
            "- [x] Define environment handling for indirect `eval`.",
            "- [x] Define global-scope handling for `new Function`.",
            "- [x] Define how generated modules are named, cached, and bound to loader contexts.",
            "- [x] Define security and source-origin tracking for generated code.",
            "- [x] Define source maps, stack traces, and debugger identities for generated code.",
            "- [x] Define JIT cache keys, invalidation, and code lifetime management.",
            "- [x] Define how JIT code calls AOT code and how AOT code calls JIT code.",
            "- [x] Define the compile policy for cold versus hot generated code.",
            "- [x] Decide whether OSR is needed or explicitly out of scope.",
            "- [x] Specify the exact JavaScript semantic baseline and target ECMAScript edition.",
            "- [x] Specify the exact TypeScript baseline, config model, and declaration-file compatibility goals.",
            "- [x] Define how compile-time type evidence feeds runtime fast paths.",
            "- [x] Define when dynamic behavior invalidates static assumptions.",
            "- [x] Define how `any`, prototype mutation, accessors, descriptors, `delete`, and `Proxy` interact with optimization.",
            "- [x] Decide whether the system supports deoptimization, guarded fast paths only, or another fallback mechanism.",
            "- [x] Decide what semantics are fully supported in milestone 0 and what intentionally ships later.",
            "- [x] Define the ABI between compiled code and runtime helper stubs.",
            "- [x] Define the ABI between AOT code and JIT code.",
            "- [x] Define the AOT stack-map image format, exact root-location taxonomy, and runtime publication ABI.",
            "- [x] Implement ts4-owned emitted AOT stack-map sections plus normalization into `PublishedAotImage`.",
            "- [x] Wire future compiler/backend lowering to emit the shared ts4-owned AOT stack-map sections.",
            "- [x] Implement AOT stack-map runtime registration, lookup, and epoch-based retirement.",
            "- [x] Define weak references, finalizers, and ephemeron metadata hooks.",
            "- [x] Define the exact handle-scope ABI for Rust helper frames and foreign callbacks without stack maps.",
            "- [x] Write the formal `VThread` API surface and lifecycle.",
            "- [x] Define the semantics of `thread.run(fn, ...args)` and the returned awaitable handle.",
            "- [x] Define cancellation, shutdown, reuse, and failure propagation.",
            "- [x] Define the per-vThread task queue semantics and ordering guarantees.",
            "- [x] Define the local event-loop semantics for each `VThread`.",
            "- [x] Define how mutable closure-captured state behaves under races and what synchronization primitives are required.",
            "- [x] Define channels, mutexes, rwlocks, atomics, semaphores, and condition variables.",
            "- [x] Define how exceptions, stack traces, and rejection reasons cross vThread boundaries.",
            "- [x] Define AsyncLocalStorage/async-context propagation across `VThread.run`, promise continuations, and Node-compatible async hooks.",
            "- [x] Define fairness and starvation requirements for the scheduler.",
        ],
    ) {
        eprintln!("{error}");
        return ExitCode::from(1);
    }

    if let Err(error) = require_all(
        &loop_script,
        &[
            "docs/architecture/allocator-benchmarks.md",
            "docs/architecture/allocator-design.md",
            "docs/architecture/aot-stack-maps.md",
            "docs/architecture/compiler-pipeline.md",
            "docs/architecture/frontend-parsing.md",
            "docs/architecture/object-model.md",
            "docs/architecture/product-milestone.md",
            "docs/architecture/semantic-baseline.md",
            "docs/architecture/storage-layout.md",
            "docs/architecture/target-platforms.md",
            "docs/architecture/async-context.md",
            "docs/architecture/callable-layout.md",
            "docs/architecture/dynamic-code.md",
            "docs/architecture/handle-scope-abi.md",
            "docs/architecture/addon-abi.md",
            "docs/architecture/weak-references.md",
        ],
    ) {
        eprintln!("{error}");
        return ExitCode::from(1);
    }

    println!("Architecture docs look consistent.");
    ExitCode::SUCCESS
}
