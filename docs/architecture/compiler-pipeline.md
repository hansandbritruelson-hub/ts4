# Compiler IR Stack And Lowering Boundary

## Decision Summary

ts4 will use a **three-stage compiler IR stack** between the frontend and the LLVM-based first backend:

1. **HIR** keeps JavaScript/TypeScript semantic structure explicit: environments, closure-visible bindings, direct-`eval` boundaries, exception edges, allocation sites, and property/environment stores.
2. **MIR** is the verifier-friendly SSA-style control-flow form where allocation, exception, write-barrier, and safepoint requirements are carried as explicit effect metadata instead of backend accidents.
3. **LIR** is the backend-neutral low-level boundary that makes helper-call ABI, stack-map/safepoint ownership, and write-barrier insertion concrete while still avoiding LLVM-specific frame or register conventions.

The first shipping backend remains LLVM, but the boundary is now frozen in ts4-owned terms instead of LLVM-only concepts.

This document builds on:

- `backend-decision.md` for the LLVM-first but swappable backend policy
- `aot-stack-maps.md` for exact safepoint/stack-map publication requirements
- `handle-scope-abi.md` for helper/callback rooting and native-frame entry rules
- `dynamic-code.md` for the shared AOT/JIT pipeline and direct-`eval` environment rules
- `object-model.md` and `callable-layout.md` for environment, callable, and metadata layout

## Goals And Constraints

The compiler pipeline has to satisfy all of these constraints at once:

1. Preserve the runtime-owned GC, object-model, and helper ABI contracts already frozen elsewhere.
2. Keep `eval`, `new Function`, closures, and cross-vThread environment sharing on the same lowering path as ordinary code.
3. Make allocation, exception, barrier, and safepoint behavior explicit before code reaches LLVM.
4. Keep the LLVM boundary replaceable by expressing codegen in ts4 IR terms rather than backend-private stack-map or patchpoint structures.
5. Give the repository a verifier-friendly compiler core now instead of waiting for the full frontend to land.

## Stage 1: HIR

HIR is the last stage that still talks in source-level runtime concepts directly.

Required HIR responsibilities:

- materialize lexical environments when direct `eval`, nested closures, or cross-vThread publication can observe a binding
- keep explicit environment-slot reads/writes distinct from fixed-field object accesses
- carry explicit value-refinement markers after dominating null/type checks so later MIR passes can reason about non-null and object-family facts without re-deriving frontend control-flow details
- preserve allocation-site identity for GC telemetry and later stack-map/debug metadata
- preserve exception edges and control-flow structure before SSA canonicalization
- preserve call ABI intent (`managed`, `runtime no-safepoint`, `runtime safepoint`, JIT entry/callback, foreign)

Representative operations:

```rust
enum HirOperationKind {
    LoadArgument { index: usize },
    MaterializeEnvironment { shape_id: u32 },
    RefineValue { value: ValueId, refinement: ValueRefinement },
    CheckBounds { index: ValueId, length: ValueId },
    LoadLocation { base: ValueId, location: MemoryLocation },
    StoreLocation { base: ValueId, location: MemoryLocation, value: ValueId, edge_kind: HeapEdgeKind },
    Allocate { site: AllocationSiteId, family: AllocationFamily },
    CreateAsyncActivation { site: AllocationSiteId, metadata: CallableMetadataId, environment: ClosureEnvironmentSource, result_promise: ValueId, realm: ValueId, receiver: ValueId, initial_resume_point: u32 },
    Await { activation: ValueId, awaited: ValueId, resume_point: u32 },
    CreateGeneratorObject { site: AllocationSiteId, metadata: CallableMetadataId, environment: ClosureEnvironmentSource, realm: ValueId, receiver: ValueId, initial_resume_point: u32 },
    Yield { generator: ValueId, value: ValueId, resume_point: u32 },
    Call { target: CallTarget, abi: CallAbi, args: Vec<ValueId> },
}
```

The important point is not the exact Rust spelling. The point is that **HIR still knows whether a store targets an environment slot or an object field**, and whether a call is entering a safepoint-capable runtime helper, a managed function, or a no-safepoint fast helper.
That now also applies to the resumable-function lowering slice: HIR carries explicit async-activation creation plus `await` suspension sites with a logical resume-point id, a captured environment source, and the result promise that the outer async entry must return immediately. It also carries explicit generator-object creation plus `yield` suspension sites with the same logical resume-point model, the captured lexical-environment source, and the generator object that the outer entry wrapper returns immediately. Later MIR-only async/generator split passes lower those resumable bodies into outer wrappers plus inner resume-dispatch functions instead of letting backend codegen invent resumed-value/throw entry semantics.

## Stage 2: MIR

MIR is the first normalized SSA-style CFG used for verification and optimization.

Required MIR properties:

- one CFG with explicit blocks and terminators
- values referenced by stable SSA ids
- effect metadata attached to instructions/terminators instead of inferred from late codegen
- explicit unwind targets for may-throw operations
- explicit predecessor-tagged merge nodes when a branch join needs path-sensitive SSA value selection
- per-operation debug sites that can accumulate explicit inline call-frame chains during MIR inlining
- explicit write-barrier policy for GC-reference stores
- explicit safepoint policy for allocation slow paths, helper/managed calls, and loop backedges

The initial effect bundle is:

```rust
struct EffectBundle {
    exception: ExceptionBehavior,
    allocation: AllocationBehavior,
    safepoint: SafepointBehavior,
    barrier: WriteBarrierPlan,
}
```

The first-shipping logical meanings are:

- **`exception`**: either infallible or may-throw with an explicit unwind block
- **`allocation`**: whether the operation allocates and in which heap family (`nursery`, `old`, `pinned`, or none)
- **`safepoint`**: whether the operation lowers to a call safepoint, allocation slow-path safepoint, explicit poll, or loop-backedge poll
- **`barrier`**: whether the store emits a pre-barrier, post-barrier, both, or none

This is the key compiler-side contract that lets ts4 keep GC correctness in its own pipeline instead of deferring it to backend folklore.

The current MIR optimizer now operates on this boundary directly in six stages:

1. block-local integer constant folding, same-target branch collapse, jump threading through empty jump-only blocks, and unreachable-block pruning
2. compiler-owned refinement elimination for explicit `RefineValue` markers that assert `NonNull`, `HeapObject`, or a specific object family after dominating null/type checks; fresh allocations, materialized environments, prior retained guards, predecessor-propagated facts, then-edge non-null facts, object-family-proven false-edge pruning, and join-time `MergeValue` fact intersections can prove later refinements redundant, and only those redundant SSA aliases are removed before LIR lowering while retained guards stay executable
3. compiler-owned exact-callee devirtualization for indirect managed/JIT calls when earlier MIR carries explicit `RefineCallTarget` evidence; identical direct-target facts intersect across predecessor joins, flow through `MergeValue`, and rewrite only ABI-compatible indirect call sites to direct `ManagedFunction` or `JitFragment` targets before later lowering
4. compiler-owned bounds-check elimination for explicit `CheckBounds` markers that assert `0 <= index < length`; exact integer constants plus predecessor-intersected dominating proofs for the same `(index, length)` pair can prove later checks redundant, and only those redundant SSA aliases are removed before LIR lowering while retained checks stay executable
5. bounded direct managed-call inlining for environment-free call sites whose callees are either linear jump-connected CFGs, bounded join-free branch trees, bounded acyclic branch-join CFGs whose shared tails can be cloned per path when the inline body fits a small instruction budget, or acyclic internal-unwind CFGs whose exceptional continuations can be cloned per throwing instruction, including joins that carry explicit predecessor-tagged `MergeValue` nodes and caller-side `MayThrow` landing-pad continuations that can likewise be cloned per throwing path when the inline body still fits the budget, while preserving per-operation debug sites with explicit inline call-frame chains
6. compiler-owned specialization planning and lowering for direct managed calls to environment-free, non-resumable callees, keyed by caller-visible SSA evidence such as exact `i32` constants and closed `NonNull` / `HeapObject` / `ObjectFamily` fact sets derived from explicit refinements, allocation-family results, and join-safe `MergeValue` intersections, with deterministic per-callee variant and key-width budgets

That inlining stage stays inside the existing GC/runtime contract rather than inventing a separate backend shortcut:

- only direct `CallAbi::Managed` / `CallTarget::ManagedFunction` sites are candidates
- callees that materialize environments, require lifted/direct-`eval` contracts, or contain loops stay out of line
- when a managed call's `Call` safepoint disappears and the inlined body would otherwise contain no safepoint, the optimizer inserts an explicit poll so the lowered LIR still preserves a GC/vThread interruption point near the former call site
- branch-capable inline sites currently duplicate the caller's in-block post-call continuation per callee return path, acyclic branch joins are handled by cloning the callee's shared joined tail per path, internal unwind edges now clone the callee's exceptional continuation per throwing instruction, and caller-side `MayThrow` call sites can clone their landing-pad continuation per outward throw path; explicit predecessor-tagged `MergeValue` join nodes are resolved per cloned predecessor path during those splices, while residual merge nodes still must be eliminated before generic LIR lowering
- cloned callee instructions/terminators keep their original leaf debug site, and the inliner appends the caller's call-site frame plus any already-inlined outer frames so later backend debug emission can recover the logical inline stack without weakening the explicit safepoint/barrier model
- the current compiler-owned debug path now accepts backend-supplied `LoweringOrigin -> code_offset` maps, derives per-location inline-frame records from MIR debug sites, and feeds those derived records through the prepare/install pipeline so emitted and installed AOT/JIT artifacts plus crash stacks can recover the logical inline stack even before full standalone backend debug info lands

That means the repository now has a first inlining heuristic that improves the MIR optimizer without weakening the explicit barrier/safepoint model.
The repository now also has a compiler-owned specialization path that stays fully ts4-owned rather than smuggling clone legality into backend heuristics: only direct `CallAbi::Managed` / `CallTarget::ManagedFunction` sites participate, recursive self-calls and indirect targets stay unspecialized, direct-`eval` / lifted-environment / cross-vThread-shared callees stay on the canonical body, resumable async/generator bodies stay unspecialized until their clone/re-entry contracts are equally explicit, and duplicate keys from multiple call sites collapse onto one per-callee specialization record. Lowering now rewrites those accepted call sites to cloned specialized function ids, materializes caller-proven constant/refinement evidence inside the cloned MIR body, re-runs the existing MIR optimizer so redundant callee-side guards can collapse, lowers the resulting specialized clone through the ordinary MIR-to-LIR pipeline, and assigns a stable per-callee specialization cache identity that later AOT/JIT publication can reuse without re-deriving clone legality.
The MIR optimizer now also has a compiler-owned exact-callee devirtualization path for the cases where earlier MIR has already proven an indirect callable's concrete entry identity from metadata. Those proofs stay explicit as `RefineCallTarget` SSA markers instead of hidden backend assumptions, meet across predecessor joins only when every incoming path proves the same exact target, flow through `MergeValue`, and rewrite only ABI-compatible indirect `CallAbi::Managed`, `CallAbi::JitEntry`, and `CallAbi::JitCallback` sites to direct `ManagedFunction` or `JitFragment` targets. The `RefineCallTarget` markers themselves are then stripped before generic MIR-to-LIR lowering, so unoptimized MIR can still lower conservatively as an indirect call while optimized MIR exposes a cheaper direct adapter path without weakening the GC/safepoint contract.

The frontend now also tracks a separate class of **receiver-side call proofs** for member expressions: exact local callable identifiers and wrapper expressions still lower all the way to exact call-target evidence today, while class-instance method-slot proofs and structured-interface callable-member proofs remain distinct from bare `RefineCallTarget` facts until later lowering presents an explicit guard contract. That split is intentional. A method-slot or interface proof says that the frontend knows which receiver type and callable member name a source-level member expression refers to; it does **not** by itself claim that an exact direct entry identity is sound under prototype mutation, slot patching, same-member shadowing, or future guarded devirtualization rules. The checker-to-optimizer boundary now makes that requirement explicit: receiver-side proofs only lower to optimizer-visible exact call-target facts when the caller supplies the matching receiver type/member identity together with a typed slot guard and concrete slot identity. The same boundary now also carries guarded **data-property slot proofs** for exact class/interface receivers, but only for plain non-accessor, non-computed member operations; those proofs can drive fixed-slot frontend loads/stores while accessor, descriptor, prototype-mutation, and proxy-sensitive cases stay on conservative paths until their broader guard contract exists. That exact-receiver slot-proof boundary now also extends into object binding destructuring: when a parameter or local declaration still has a live exact class/interface receiver proof, the checker publishes the same member-slot evidence on the binding-property span so lowering can materialize `{ value }` or `{ method }` through the same direct-slot or guarded-slot branch instead of always calling the generic property helper. The repository now has a first real frontend-to-HIR lowering slice for parsed function bodies: parameter and local-alias identifier references lower to real SSA values, guarded member-call callees lower through explicit fixed-slot loads, guarded data-property reads/writes lower through explicit fixed-slot load/store operations, exact-receiver object-binding destructuring lowers through the same direct-slot or version-guarded load path, nested-block return-heavy `if` / `else`, conditional `?:`, truthy `&&` / `||`, nullish `??`, and logical assignment `&&=` / `||=` / `??=` control flow now lower into real HIR CFG branches and merge blocks instead of a single synthetic straight-line block, and the lowering path emits callee spans/value ids plus slot guards directly from parsed frontend callsites so optimizer devirtualization no longer relies on synthetic MIR-only value ids for this slice. That same destructuring path now also owns undefined-sensitive default initializers and object/array rest targets for both declaration bindings and explicit destructuring assignments: default clauses branch through a compiler-owned `is undefined` helper before merging the selected value back into the current local environment, array rest materializes through an explicit runtime-helper slice request keyed by the first unconsumed index, and object rest materializes through an explicit runtime-helper clone request keyed by the already-consumed property-name ids. The checker-side descriptor/prototype invalidation in that slice is now flow-sensitive and receiver/member-targeted rather than whole-host-scope, so safe predecessor paths keep their guarded evidence until a boundary executes on that path, unrelated receivers and sibling members survive joined CFGs, and same-member instance shadowing or prototype-object/type-wide mutation still fail closed. Targeted same-receiver/member boundaries no longer have to suppress those proofs outright: checker evidence can now carry explicit prototype-version and descriptor-version guard requirements, and frontend lowering now materializes those requirements as compiler-owned `MemoryLocation::PrototypeVersionToken(token_id)` / `MemoryLocation::DescriptorVersionToken(token_id)` loads plus inline `Eq`/`BitAnd` checks that survive HIR -> MIR -> LIR -> LLVM instead of calling a dedicated guard helper. The fixed-slot fast path still branches to the same generic named-property slow blocks, and nullish-sensitive branches now use a compiler-owned helper to decide when `??` / `??=` should execute their RHS, so the side-exit ABI remains ts4-owned and explicit rather than hidden in backend-specific speculation. The lowering path now routes recognized `Object`/`Reflect` descriptor/prototype mutation builtins through explicit runtime-helper HIR calls so those opaque boundary operations can coexist with guarded member loads/calls in the same real CFG. The same conservative helper-backed path now also covers computed member reads/writes/calls, `delete`, and accessor-bearing properties when no plain data-slot proof survives: static string or no-substitution-template keys are folded to the same helper-owned property ids used by dot members, while dynamic key expressions are lowered as runtime property-key values for the generic helper surface. Broader frontend lowering across the remaining scope-sensitive local declaration forms and top-level callable materialization still remains follow-on work, but the guarded slot-based devirtualization contract is now exercised through real frontend-emitted callsites and object-binding materialization all the way into backend-visible inline guards instead of test-only convention.
The current refinement-elimination slice is now global across normal CFG edges: it carries closed non-null / heap-object / object-family fact sets across predecessor joins, intersects `MergeValue` inputs to recover join-safe facts, strips only redundant refinement aliases before later MIR and LIR consumers run, and keeps the first retained guard as an executable value-producing operation. Those retained guards now lower into explicit backend-neutral slow-path side exits instead of disappearing into an implicit backend assumption. Path-sensitive success/failure facts for future branch-lowered guards still remain a follow-on item tied to that explicit guard-lowering contract rather than an implicit backend convention.
The MIR optimizer now also runs a compiler-owned **escape analysis** over allocation-like SSA values (`Allocate`, `MaterializeEnvironment`, `CreateClosure`, `CreateAsyncActivation`, and `CreateGeneratorObject`). The current analysis is intentionally conservative: it unions `MergeValue` aliases, tracks retained-child edges through stores and closure/activation/generator captures, marks direct escapes through calls, returns, throws, `await`, `yield`, and unknown-base stores, and propagates escaping reachability through retained-object graphs.

The first consumer of that analysis is **unpublished-store barrier elision** during MIR-to-LIR lowering. A GC-reference store may suppress its SATB/card barriers only when the store base is a compiler-tracked local candidate that is still definitely unpublished on **every** incoming path to that program point. Publication happens when the candidate itself, or an aggregate that retains it, crosses a call/return/throw/`await`/`yield`/indirect-callee boundary, or when it is stored into a base that is not itself definitely unpublished. This lets the compiler skip barriers for initialization stores into fresh async activations, generator objects, environments, and other local aggregates before first publication, while keeping the MIR verifier strict: MIR still carries explicit barrier policy on GC-reference stores, and the proof-backed elision only happens in the MIR-to-LIR lowering pass instead of becoming an implicit backend convention.
Async MIR now also keeps the same discipline: async activation creation is an allocating MIR instruction with explicit allocation-slow-path metadata, and `Await` is a distinct continuation-registration instruction that carries continuation-allocation metadata plus a `Call` safepoint and a logical resume-point id. A dedicated compiler-side async splitter now rewrites resume-aware MIR bodies into:

1. an **outer wrapper** that allocates the result promise plus async activation, captures any explicitly configured entry arguments into activation-visible storage, and performs the initial managed call into the resumed body
2. an **inner resume-dispatch function** that branches on `Initial` / `Normal` / `Throw` resume kinds, decodes logical resume-point ids, routes resumed throws into explicit rejection-settlement helpers, and rewrites ordinary `return` / `throw` exits into explicit promise-settlement helper calls
3. **compiler-owned spill stores/loads** that write generic pre-suspension live `Value`s into activation-visible fields before `await`, reload them on resumed continuation blocks, and use broader continuation cloning when a resumed path cannot safely re-enter the original blocks directly, including multi-root shared tails and nested-`await` clone frontiers that re-enter shared suspension blocks with preserved merge inputs

This keeps resumed-value/throw entry semantics in ts4-owned MIR instead of LLVM-specific accidents, and it moves ordinary cross-suspension live-state handling into the compiler-owned activation layout rather than hand-written continuation reloads. The current splitter now handles single-entry continuations, mixed-entry and sibling-overlapping shared tails, multi-root shared continuation clones, and nested-`await` clone frontiers by truncating clones before the nested suspension point and augmenting any preserved merge blocks with cloned predecessor/value mappings.

Generator MIR now uses the same resumable-state contract: `CreateGeneratorObject` is an allocating MIR instruction with explicit allocation-slow-path metadata, and `Yield` is a distinct suspension instruction that carries continuation-allocation metadata plus a `Call` safepoint and logical resume-point id. A dedicated compiler-side generator splitter now rewrites resume-aware generator bodies into:

1. an **outer wrapper** that allocates the generator object, captures any explicitly configured entry arguments into generator-visible storage, and returns the generator immediately
2. an **inner resume-dispatch function** that branches on `Initial` / `Next` / `Throw` / `Return` resume kinds, decodes logical resume-point ids, preserves explicit `yield` instructions at suspension sites, re-enters compiler-owned abrupt-resume targets for `.throw()` / `.return()` when configured, and routes invalid or otherwise-unconfigured abrupt resumes through explicit runtime helper blocks
3. **compiler-owned spill stores/loads** that write generic pre-`yield` live `Value`s into generator-visible fields before suspension, reload them on resumed continuation or abrupt-reentry blocks, and use the same broader continuation-cloning machinery when resumed execution cannot safely re-enter the original blocks directly

That keeps generator suspension semantics, spill placement, and safepoint ownership in MIR rather than backend-specific lowering. The current generator splitter preserves `yield` suspension points, mixed-entry continuation cloning, spill/reload behavior for resumed `.next()` paths, and configured `.throw()` / `.return()` re-entry through compiler-owned protected/finally-style generator regions while still falling back to explicit completion helpers when a resume point does not expose abrupt re-entry targets. Async and generator instructions remain excluded from managed-call inlining until the compiler can carry the same suspension-state contract through the broader resumable-function optimization pipeline.

## Stage 3: LIR

LIR is the backend-neutral low-level IR presented to the first LLVM lowering path.

Required LIR responsibilities:

- make write barriers and safepoints concrete instructions or concrete call-site metadata
- freeze call ABI categories in ts4 terms
- preserve exact unwind edges and safepoint origin identity
- keep stack-map ownership ts4-side even if LLVM emits the final machine code
- erase redundant compiler-owned refinement aliases before backend lowering while preserving retained executable guard checks as first-class LIR instructions

Representative low-level operations:

```rust
enum LirInstruction {
    LoadArgument { result: ValueId, index: usize },
    LoadLocation { result: ValueId, base: ValueId, location: MemoryLocation },
    StoreLocation { base: ValueId, location: MemoryLocation, value: ValueId, edge_kind: HeapEdgeKind },
    WriteBarrier { placement: BarrierPlacement, base: ValueId, location: MemoryLocation, value: ValueId, edge_kind: HeapEdgeKind },
    GuardRefinement { origin: LoweringOrigin, result: ValueId, value: ValueId, refinement: ValueRefinement, failure: GuardFailureAction },
    GuardBoundsCheck { origin: LoweringOrigin, result: ValueId, index: ValueId, length: ValueId, failure: GuardFailureAction },
    Allocate { result: ValueId, site: AllocationSiteId, family: AllocationFamily },
    InitializeAsyncActivation { origin: LoweringOrigin, activation: ValueId, metadata: CallableMetadataId, environment: Option<ValueId>, result_promise: ValueId, realm: ValueId, receiver: ValueId, initial_resume_point: u32 },
    Await { origin: LoweringOrigin, activation: ValueId, awaited: ValueId, resume_point: u32, allocation: AllocationBehavior, gc_point: LirSafepoint },
    InitializeGeneratorObject { origin: LoweringOrigin, generator: ValueId, metadata: CallableMetadataId, environment: Option<ValueId>, realm: ValueId, receiver: ValueId, initial_resume_point: u32 },
    Yield { origin: LoweringOrigin, generator: ValueId, value: ValueId, resume_point: u32, allocation: AllocationBehavior, gc_point: LirSafepoint },
    Call(LirCall),
    Safepoint(LirSafepoint),
}
```

The LLVM boundary starts **after** barrier/safepoint insertion, not before it.

LLVM therefore receives:

- already-classified helper call kinds
- already-inserted loop/backedge polls
- already-inserted pre/post barriers
- already-owned safepoint origin ids that later feed stack-map publication

For the current resumable-function slice specifically, MIR-to-LIR lowering now expands high-level async activation creation and generator creation into concrete allocation plus initialization records, and lowers both `await` and `yield` into explicit suspension/continuation-registration instructions keyed by logical resume-point ids. The stack-map derivation path treats async activation/awaited operands and generator/yielded-value operands as roots at those suspension safepoints so resumable suspension preserves the same exact-root contract as other compiler-owned safepoints.

LLVM is still responsible for machine-code emission, frame lowering, register allocation, relocations, unwind encoding, and the final stack-map payload generation, but it is not allowed to redefine ts4's GC semantics.

## Call ABI Categories

The low-level boundary freezes these logical call categories:

1. **Managed**
   - JS/TS function entry under the normal managed calling convention
   - always considered safepoint-capable
2. **RuntimeNoSafepoint**
   - fast helper that may not allocate, block, or poll
   - cannot request a safepoint
3. **RuntimeSafepoint**
   - helper that obeys `handle-scope-abi.md`
   - may allocate, block, re-enter ts4, or publish roots
4. **JitEntry / JitCallback**
   - AOT/JIT or JIT/runtime boundary calls under the same ts4-owned ABI families
5. **Foreign**
   - external/native boundary calls that lower through explicit addon/host shim adapters rather than backend-private conventions

This keeps the backend swappable because these categories are ts4 runtime concepts, not LLVM intrinsic names.

The current compiler slice now goes one step further for runtime helpers specifically: LIR runtime-helper calls first lower into backend-neutral call-site plans that explicitly preserve:

- which shared `runtime/gc/handle_scope` entry helper the backend must target
- the logical leading `RuntimeThreadState` / helper-id metadata required by the handle-scope ABI
- the helper-body argument order, result value, and safepoint identity that must survive later LLVM lowering

Those plans now lower one step further into concrete LLVM-side adapter/statepoint sequences:

- no-safepoint helpers become direct adapter calls carrying `RuntimeThreadState`, helper-id metadata, and helper-body arguments explicitly
- safepoint-capable helpers become adapter calls wrapped in explicit LLVM statepoint bundles keyed by the existing `SafepointId`
- statepoint bundles are populated from backend-supplied frame/root layouts using the same `StackMapRootBinding` records that later feed AOT image emission

That gives the LLVM path a concrete helper-call contract before full machine-code emission exists.

Managed JS/TS call sites now lower through the same kind of ts4-owned boundary instead of skipping straight to backend-private conventions:

- `CallAbi::Managed`, `CallAbi::JitEntry`, and `CallAbi::JitCallback` are validated against explicit target families (`ManagedFunction`, `JitFragment`, or indirect callee SSA values)
- LIR call sites lower into backend-neutral JS-call plans that preserve the logical ABI family, direct-versus-indirect callee form, argument order, result value, and `SafepointId`
- those plans then lower into LLVM-facing adapter/statepoint sequences carrying explicit `RuntimeThreadState`, direct managed-function / JIT-fragment ids when known, indirect callee SSA operands when not, explicit value-argument counts for the emitted adapter symbol family, and the same backend-supplied root layouts already used by runtime-helper calls
- installed code now relocates those managed/JIT call sites to runtime-owned arity-specialized adapter entrypoints rather than patching direct target addresses into the caller image at install time; direct target ids stay runtime data that the adapter resolves when the call executes

That means managed AOT calls and JIT boundary calls now share one testable, backend-neutral lowering contract before real machine-code emission exists.

The native interop side now uses that same style of explicit contract instead of leaving addon/host entrypoints as an implicit backend problem:

- `CallAbi::Foreign` now validates against direct `ForeignFunction` ids or indirect callee values and lowers into backend-neutral foreign-call plans that preserve the direct-versus-indirect target form, argument order, result value, exception/allocation metadata, and optional explicit `HostWaitSite` metadata without silently introducing GC safepoints
- blocking foreign/addon shims now must declare that they transition into a native-safe region before waiting, and they may not smuggle host-callback wait metadata into the outbound call path
- those plans then lower into LLVM-facing foreign-call adapters that carry `RuntimeThreadState` plus the direct foreign-function id or indirect callee operand explicitly, preserve the emitted value-argument count in the adapter symbol family, and retain the same `HostWaitSite` contract for later addon/host shims
- native-to-managed re-entry now has a matching host-entry-adapter contract: managed or JIT-entry targets lower into compiler-owned plans that preserve the callback helper id, target family, argument order, result value, and optional `HostWaitSite` callback metadata while forcing re-entry through the shared `runtime/gc/handle_scope::invoke_foreign_callback` entry helper
- those host-entry plans then lower into LLVM-facing adapter sequences that carry `RuntimeThreadState`, callback helper id, direct managed-function / JIT-fragment ids when known, or indirect callable operands when not, again preserving the callback wait metadata for the runtime-owned completion path

That means outbound addon shims and native callback re-entry now both share explicit compiler-owned lowering contracts without widening the exact GC/rooting ABI, even though executable host-entry re-entry still depends on a later raw `RuntimeThreadState*` callback ABI slice.

The barrier side now follows the same rule: SATB pre-write lowering first materializes the overwritten slot value as an explicit LIR SSA operand, then lowers each abstract `WriteBarrier` into a backend-neutral fast/slow path plan. Pre barriers now carry "major-marking + heap-reference" guards plus a concrete SATB enqueue slow-path symbol; post barriers carry "heap-reference + young-target + clean-card" guards plus a concrete remembered-set publish slow-path symbol. Those plans now lower again into LLVM-facing inline-guard plus slow-path call sequences with explicit `WriteBarrierSet`, mutator, slot-address, owner-region, and card-index operands.

Retained nullability/type guards now use that same explicit shape instead of vanishing before codegen: MIR `RefineValue` instructions that survive optimization lower into first-class LIR `GuardRefinement` instructions with a declared slow-path side-exit action. Backend-neutral lowering classifies those guards into non-null, heap-object, or object-family checks with concrete runtime slow-path entrypoints, and the LLVM-facing adapter layer expands them into explicit inline guards plus slow-path calls carrying the checked SSA value and, for object-family guards, the required family metadata. That keeps guard-failure handling inside the swappable ts4 compiler boundary without forcing the broader frontend fallback/deopt policy closed prematurely.

Array-style index guards now follow the same rule: MIR `CheckBounds` instructions that survive optimization lower into first-class LIR `GuardBoundsCheck` instructions with the same explicit slow-path side-exit action. Backend-neutral lowering preserves the checked index and length SSA values plus a concrete bounds-guard slow-path entrypoint, and the LLVM-facing adapter layer expands that into inline `index >= 0` / `index < length` guards plus a slow-path call carrying the thread state, failing index, and compared length. The current frontend slice now feeds that same guard family from both fixed-shape tuple/array proofs and runtime-length array/typed-array proofs by materializing runtime-owned length helper values backed by `ArrayObject.length` and `TypedArrayViewObject.element_length` before generic indexed-property fallback. That keeps bounds-failure handling inside the same swappable compiler/runtime boundary instead of turning it into a backend-private compare/branch convention.

Compiler-owned AOT image preparation now also spans the publication boundary required by `aot-stack-maps.md`: lowered functions and backend-supplied layouts first build a ts4 `ImageSpec`, normalize it into the runtime-owned `OwnedPublishedAotImage` schema, attach compiler-owned per-function debug records plus backend-neutral unwind records to that normalized image for immediate PC-to-function/source/line lookup and frame-chain recovery, and now preserve per-location logical inline call stacks alongside the owning compiled-function metadata so inlined PCs can symbolize back to their leaf source frame while still retaining the containing compiled range for crash recovery, emit the serialized bytes that future object files / JIT fragments will carry, and keep that normalized image available for immediate `AotImageRegistry` publication before code pointers are exposed. Those normalized and emitted images now also carry a compiler-owned metadata-layout version plus IR-compatibility version so the runtime can reject stale compiler artifacts without conflating that policy with the lower-level stack-map ABI tag.

The current compiler/runtime handoff now also installs backend-emitted text bytes into aligned code-lifetime section allocations before publication. The installed text-section base address becomes the `code_base` for the prepared AOT image, the normalized stack-map image is validated against the installed span before publication, compiler-owned relocation fixups patch local-image function targets plus already-published AOT/JIT symbols, runtime-owned helper/poll entrypoints, foreign-call targets, and unwind/debug metadata records against that installed base while the section is still writable, the installer then seals the code span to a W^X-style read+execute state, and callable entrypoints are only exposed after the registry has accepted the published image. That closes the old gap where tests only exercised synthetic code-base addresses instead of a real installed-section path.

On top of that publication path, the current implementation now owns a compiler-side code-symbol registry that keeps installed AOT images and installed single-fragment JIT publications alive, resolves AOT function ids and JIT fragment ids to entry addresses plus unwind/debug record identities, exposes debug/unwind record addresses back through the shared install-time resolver boundary, supports direct PC symbolization back to function/source/line metadata plus serialized inline-call-frame chains, and can build symbolized crash reports from captured register/stack snapshots by walking those compiler-owned unwind records across mixed AOT/JIT frame chains while preserving the top frame's logical inline stack. That registry now covers the compiler-owned AOT/JIT code ids specifically, while the shared install-time link-resolver boundary also resolves runtime helper symbols, foreign targets, and unwind/debug metadata records without hard-coding raw backend addresses into the compiler.

The same boundary now also has an explicit compiler-owned JIT code cache for single-fragment publications. Cache entries are keyed by the semantic inputs already frozen in `dynamic-code.md` (fragment kind, realm identity, parse goal/strictness, source hash, environment/global shape identities, loader context, parameter signature when relevant, metadata-layout version, IR-compatibility version, and optimization tier), own the installed fragment plus symbol metadata, retire stack-map images through the existing epoch-based `AotImageRegistry`, support linked installs through the same external symbol-resolver interface, and support targeted invalidation plus byte-budget LRU eviction without dropping already-retained code handles on the floor. Install-time validation now rejects fragments whose metadata/layout or compiler-lowering versions no longer match the current runtime contract. That gives the repository a concrete code-cache management layer before full dynamic-code objects or executable-memory policy land.

Standalone safepoints now follow the same compiler-owned metadata path. Allocation slow paths, explicit polls, and loop-backedge polls lower into ordinary LLVM poll/helper calls annotated with the existing `SafepointId` values and the same backend-supplied `AotFunctionLayout` root bindings already used by runtime-helper calls, managed/JIT call lowering, foreign/host adapter lowering, installed-section publication, relocation fixups, and AOT stack-map emission. The textual LLVM bridge now emits a first real `llvm.experimental.gc.statepoint` subset for safepoints whose live-root set is either empty or already fully representable as managed `ptr addrspace(1)` values, including honest `gc-live` operand bundles plus `gc.result`/`gc.relocate` emission. Mixed or tagged-root safepoints still stay on the deferred metadata-only path until those values can be relocated honestly on the managed-pointer lane. The compiler boundary now also preserves explicit native-safe / wait metadata for blocking foreign shims and host callbacks, and the runtime now has a shared `HostWaitResource` wait/notify/recovery surface that concrete wait sites can target.

The current native safepoint/codegen contract stays compiler-owned: generic JS values keep the published runtime `Value` ABI, compiler-proven managed references carry explicit root classifications in backend-facing layouts, and stack-map publication remains defined by ts4 rather than by any external backend's metadata format. That keeps the native backend bring-up narrow without ceding the runtime/rooting contract.

The remaining backend work is translating emitted object relocations into ts4 `LocalFunction` / `AotFunction` / runtime-helper / foreign / unwind / debug link targets for multi-function and helper-calling images, lowering backend-native unwind payloads into the compiler-owned unwind-image format and serializing them alongside emitted artifacts for offline crash consumers, and wiring actual platform/addon wait sites into that shared runtime path.

## Explicit GC Lowering

The first lowering pass from MIR to LIR performs one crucial correctness step:

1. insert explicit **pre/post write barriers** around GC-reference stores according to `WriteBarrierPlan`
2. attach **call safepoints** to managed/runtime/JIT calls that can block or allocate
3. insert explicit **allocation slow-path safepoints** after allocating MIR operations
4. insert explicit **loop-backedge polls** before loop backedges

That means the compiler has a concrete, testable lowering phase for:

- store barriers
- safepoint polls
- unwind targets
- helper ABI categories

before any real LLVM integration exists.
It now also means the compiler can prove when a store targets a still-unpublished local aggregate and suppress the corresponding LIR write-barrier instructions without weakening the MIR-side explicit barrier contract.

## Verifier Requirements

The initial verifier layer rejects at least these cases:

- duplicate block ids or SSA value ids
- references to undefined blocks or values
- GC-reference stores without explicit barrier policy
- scalar stores that incorrectly request write barriers
- allocating MIR operations that do not also carry a safepoint policy
- managed/runtime-safepoint/JIT calls that omit call-safepoint metadata
- runtime-no-safepoint calls that accidentally request safepoints
- foreign calls that accidentally request hidden safepoints
- foreign calls that declare explicit wait metadata without a native-safe transition or that misuse host-callback wait metadata
- loop backedges that omit loop safepoint metadata

This verifier is intentionally narrow but high leverage: it keeps the most dangerous runtime/compiler mismatches from being discovered only after codegen exists.

## Relationship To Dynamic Code

`dynamic-code.md` requires direct `eval`, indirect `eval`, `new Function`, and generated modules to lower through the same IR stack as AOT code.

That implies:

- direct-`eval`-visible bindings must be materialized into environment slots before or during HIR lowering
- environment-slot accesses stay first-class through HIR and MIR
- JIT entry/callback calls use the same call ABI categories and safepoint model as AOT code
- generated code publishes stack maps and unwind metadata through the same LIR-owned safepoint identities

The IR split here is therefore not AOT-only scaffolding. It is the shared compiler contract for both AOT and JIT paths.

## Near-Term Follow-On Work

This document intentionally stops at the first compiler slice. The next hard implementation work after this is:

1. lower real frontend output into HIR rather than hand-authored test graphs
2. teach HIR-to-MIR lowering to materialize direct-`eval`/closure/vThread-visible environment slots
3. broaden MIR inlining beyond the current linear / branch-tree / path-cloned acyclic-join / internal-unwind / caller-landing-pad environment-free support without losing richer join-value and debug/call-frame semantics across more complex branching CFGs
4. wire the serialized unwind/debug artifact payloads into future standalone offline crash-decoder and packaged-object consumers
5. wire retained JIT code handles into future GC-owned function/module objects plus active-frame lifetime tracking once dynamic code executes for real
6. route actual platform/addon wait sites through the shared `HostWaitSite` / `HostWaitResource` publication path now that the compiler/lowering contract and runtime recovery story are explicit

Those follow-ons are implementation work, not reasons to leave the current boundary implicit. The repository now has a concrete compiler-side contract to build on.
