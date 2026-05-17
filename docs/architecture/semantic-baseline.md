# JavaScript/TypeScript Semantic Baseline And Optimization Contract

## Decision Summary

ts4 will use the following first-shipping semantic and optimization contract:

- the **runtime language baseline** is **ECMAScript 2024**
- the **frontend/declaration baseline** is **TypeScript 5.6-era source and `.d.ts` semantics**, with ts4-native extensions intentionally out of scope for milestone 0
- `tsconfig.json` is treated as a **program-shape, module-resolution, and type-checking contract**, not as a JavaScript emit-shaping surface
- compile-time type evidence enables **guarded fast paths** for layouts, calls, numeric storage, bounds checks, and barriers, but never changes language correctness by itself
- **direct `eval`**, `any`-erased flow, prototype mutation, descriptor/accessor updates, `delete`, and `Proxy` are explicit optimization boundaries unless later guards re-establish the required facts
- milestone 0 uses **guarded fast paths plus generic runtime fallbacks**, **not** speculative whole-frame deoptimization and **not** OSR

This document builds on:

- `compiler-pipeline.md` for the HIR/MIR/LIR and guard-lowering boundary
- `dynamic-code.md` for direct/indirect `eval` and `new Function`
- `object-model.md`, `storage-layout.md`, and `callable-layout.md` for metadata, layout, and callable identity
- `backend-decision.md` for the LLVM-first but swappable backend policy

## JavaScript Baseline And Target ECMAScript Edition

ts4's first semantic baseline is **ECMAScript 2024**.

That means the correctness target for milestone 0 is:

1. ordinary script and module execution semantics
2. closures, classes, private names, generators, async functions, promises, and ordinary prototype-chain behavior
3. reflective and dynamic features such as property descriptors, accessors, `delete`, `Proxy`, and direct versus indirect `eval`
4. the ordinary JavaScript object-identity model across shared-heap vThreads

Important boundary:

- the parser may intentionally recognize selected post-2024 or proposal-stage syntax where `frontend-parsing.md` already freezes repository direction
- recognizing syntax does **not** automatically make that feature part of the supported semantic baseline
- a feature only counts as "supported" when the checker/runtime/lowering behavior and milestone scorecards say so explicitly

So the semantic baseline is not "whatever syntax the parser currently accepts." It is the subset with a written runtime/checker contract and scorecard coverage.

## TypeScript Baseline, Config Model, And Declaration Goals

The first frontend compatibility target is the **TypeScript 5.6-era** source-language and declaration ecosystem.

That means:

1. ts4 aims to parse, bind, check, and consume `.d.ts` files for the TypeScript language surface commonly exercised by modern Node/server projects on that baseline
2. ts4-native language extensions remain separate work and are not silently folded into the TypeScript compatibility claim
3. declaration **consumption** is part of milestone-0 planning; declaration **emit** is not

### `tsconfig.json` Model

ts4 is not a TS-to-JS transpiler, so it does **not** adopt the full `tsc` emit-option surface as a compatibility goal.

Instead, milestone 0 uses three categories:

1. **Accepted and semantically honored**
   - project-graph, source-interpretation, and type-checking options such as `allowJs`, `checkJs`, `jsx`, `baseUrl`, `paths`, `types`, `typeRoots`, `lib`, the `strict` family, `moduleResolution`, `moduleDetection`, `resolvePackageJsonExports`, `resolvePackageJsonImports`, and `customConditions`
2. **Accepted only as source-intent hints**
   - options such as `module` when they describe loader intent or package interpretation rather than a JavaScript emit transform
3. **Rejected or diagnosed as non-goals**
   - transpile-only emit shapers such as downlevel target selection, helper-injection modes, bundled JS emit modes, and other options whose meaning is "what JavaScript text should `tsc` print"

The fixed rule is:

> If an option exists only to shape emitted JavaScript text, ts4 does not treat it as part of the first compatibility promise.

### Declaration-File Compatibility Goal

The milestone-0 `.d.ts` goal is:

- consume ordinary package and platform declarations needed by the declared Node-compatible milestone corpus
- preserve TypeScript-visible symbol identity closely enough for differential parser/checker testing against `tsc`
- reject ts4-native extension syntax in ambient declarations until those extensions have a separate written tooling story

## Compile-Time Type Evidence And Runtime Fast Paths

Compile-time type evidence exists to unlock faster code paths without becoming the source of semantic truth.

The first-shipping evidence families are:

1. **layout evidence**
   - exact `TypeMetadata*`, fixed field ids/offsets, array-element-kind proofs, and storage-family identity
2. **call evidence**
   - exact local callable identity, guarded receiver-slot proofs, and ABI-compatible managed/JIT entry identity
3. **value evidence**
   - non-null, heap-object, object-family, literal, integer-range, and checked-bounds facts
4. **publication/lifetime evidence**
   - definitely-unpublished aggregate proofs for barrier elision before first publication

That evidence may enable:

- direct fixed-offset field loads/stores
- guarded direct-call or slot-call lowering
- bounds-check elimination
- unboxed typed local or field storage
- better numeric lowering for typed values
- elision of barriers that are proven unnecessary under the GC contract

Frozen rule:

> Compile-time type evidence can select a faster path only when the compiler/runtime also preserve a semantically correct generic path.

Evidence never licenses the compiler to assume away JavaScript behavior that the runtime still allows.

## When Dynamic Behavior Invalidates Static Assumptions

Static assumptions stop being globally valid when the program crosses a dynamic-observation or dynamic-mutation boundary.

The first explicit invalidation boundaries are:

1. **direct `eval` visibility**
   - locals that direct `eval` can observe or mutate must remain materializable in an addressable environment
2. **cross-closure and cross-vThread publication**
   - captured state visible outside the current activation cannot live only in ephemeral SSA assumptions
3. **`any`-erased or unknown reflective flow**
   - once a value is treated as `any` for property/call/update behavior, typed assumptions must be re-proven before fast paths resume
4. **prototype-chain mutation**
   - `Object.setPrototypeOf`, `__proto__`, class/prototype method replacement, or equivalent reflective writes invalidate unguarded receiver-slot assumptions
5. **descriptor/accessor mutation**
   - `Object.defineProperty`, `Object.defineProperties`, accessor replacement, or configurability/writability changes invalidate plain data-slot assumptions
6. **property deletion**
   - `delete` invalidates assumptions about the continuing presence of deletable late-bound properties
7. **proxy mediation**
   - once a receiver or callable may be a `Proxy`, property/call/construct assumptions fall back to proxy-aware generic behavior unless a later proof excludes proxies
8. **foreign/native opaque effects**
   - addon or host calls that can mutate reachable JS state end guard scopes unless the called surface is explicitly documented as no-observable-mutation

This is the central semantic guardrail for later optimization work: ts4 may specialize aggressively only where one of the docs in this repository provides a sound proof model for re-establishing the needed fact.

## `any`, Prototype Mutation, Accessors, Descriptors, `delete`, And `Proxy`

These surfaces need explicit first-shipping rules because they are exactly where a fast static runtime can drift from JavaScript correctness.

### `any`

`any` is an optimization escape hatch.

Rules:

- values flowing through `any` use the ordinary generic `Value` model
- property access, call, construct, and update through `any` stay on generic runtime paths unless later control flow re-establishes a stronger fact
- ts4 may still keep temporary local refinements inside a dominating checked region, but `any` itself does not preserve typed-layout guarantees

### Prototype Mutation

Prototype mutation is allowed by JavaScript and therefore part of the correctness contract.

Rules:

- unguarded direct member-call or fixed-property assumptions may not survive prototype mutation sites
- fast paths that depend on prototype-slot identity must guard on the receiver metadata together with whatever prototype/slot validity token the runtime exposes
- targeted same-receiver/member accesses may keep emitting guarded evidence after reflective prototype mutation sites only when lowering carries an explicit prototype-version token requirement and a live generic fallback
- when no such token exists yet, ts4 must use the generic lookup/call path

### Accessors And Descriptor Mutation

Descriptor-bearing properties are not plain fixed data slots.

Rules:

- the compiler may use a direct data-slot fast path only when metadata or a runtime guard proves the property is an ordinary data field with compatible attributes
- targeted same-receiver/member accesses may keep emitting guarded evidence after descriptor mutation or `delete` only when lowering carries an explicit descriptor-version token requirement, verifies the slot is still data-versus-accessor compatible, and keeps a generic helper fallback live
- if a property can be an accessor or can transition through `defineProperty`, ts4 must route through the descriptor-aware helper path
- descriptor changes are correctness boundaries first and optimization opportunities second

### `delete`

`delete` must be able to make previously present late-bound properties disappear.

Rules:

- fast presence assumptions for deletable expando/dictionary properties require a guard that covers the relevant property-shape/version state
- fixed-slot same-receiver/member evidence after `delete` needs the same descriptor/version guard discipline rather than unconditional suppression
- if no such guard exists, ts4 must use the generic lookup/update path
- fixed non-configurable inline fields remain governed by their metadata contract rather than by expando deletion semantics

### `Proxy`

`Proxy` is a hard semantic boundary in milestone 0.

Rules:

- property access, assignment, enumeration-sensitive queries, calls, and construction on maybe-proxied values use proxy-aware generic helpers
- milestone-0 optimization work does **not** attempt speculative proxy-transparent fast paths
- future proxy-aware specialization requires a separate written invalidation and trap-observability contract

## Guarded Fast Paths Instead Of Deoptimization

The first shipping optimization strategy is:

1. generate **generic semantically complete** code paths
2. layer **guarded specialized fast paths** on top when explicit metadata/type facts prove them sound
3. on guard failure, branch to a generic helper or unspecialized continuation

The repository is **not** choosing:

- whole-frame speculative deoptimization
- hidden-class-style invalidation as the universal correctness mechanism
- OSR in milestone 0

This does **not** ban future deoptimization forever. It means the first architecture contract does not depend on it.

Practical consequences:

- emitted AOT code stays valid even when a guard fails; it just stops taking the faster path
- JIT tiering may install a different future version of a function, but active frames are not required to reconstruct a higher-level state for deopt
- guard placement, side exits, and helper ABI remain ts4-owned in MIR/LIR rather than backend accidents

## Milestone-0 Semantic Support And Deferred Areas

Milestone 0 will claim correctness for:

- the ECMAScript 2024 core language surface on the accepted parser/checker/runtime path
- direct `eval`, indirect `eval`, `new Function`, and generated-module behavior under `dynamic-code.md`
- classes, private fields, descriptors, accessors, `delete`, and `Proxy` correctness, even where that means generic slow paths instead of optimized ones
- the shared-heap vThread and async-context semantics already frozen in `vthread-model.md` and `async-context.md`

Milestone 0 intentionally does **not** claim:

- ts4-native numeric/operator/slice language extensions
- whole-program deoptimization or OSR
- parity with every `tsc` emit option
- declaration emit, full project-reference parity, or the full TypeScript project-service surface
- optimization that relies on pretending `Proxy`, reflective descriptor updates, or prototype mutation are rare enough to ignore

That division is deliberate: milestone 0 should prove ts4's native runtime semantics and optimization discipline on a serious but bounded surface instead of promising the entire language/tooling frontier at once.
