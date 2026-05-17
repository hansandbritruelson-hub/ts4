# Object Model And Metadata ABI

## Decision Summary

ts4 will use the following first-shipping object-model contract:

- every GC-managed heap object begins with a **universal 16-byte header**
- generic dynamically typed values use a **64-bit tagged `Value` representation**
- the first shipping design uses **tagged values plus boxed heap numerics**, **not** NaN-boxing and **not** pointer compression
- every heap object points at immutable **per-type metadata tables** allocated outside the moving nursery
- every metadata record points at an exact **tracing descriptor**
- rare per-object mutable state such as expandos, identity hashes, monitor state, and external-resource hooks lives behind an optional **sidecar**, not in the common-case header

This decision optimizes for exact GC, a swappable backend boundary, explicit metadata ownership, and predictable interop. It also matches the repository direction of fixed-layout typed objects plus side dictionaries for late-added properties.

## Goals And Constraints

The object model has to satisfy the hard constraints already frozen elsewhere in the repository:

1. The GC is precise, generational, and mostly concurrent for the old generation.
2. vThreads share heap objects by ordinary JavaScript reference semantics.
3. AOT code, JIT code, runtime helper stubs, and native interop must agree on one metadata and tracing contract.
4. The runtime must support fixed typed layouts without losing JavaScript correctness for expando properties and dynamic objects.
5. Debuggers, crash symbolization, and reflection all need stable metadata entry points.

That means the object model cannot depend on hidden-class speculation for correctness, cannot hide GC information inside backend-specific codegen accidents, and cannot treat metadata as optional debug-only baggage.

## Universal Object Header

Every GC-managed heap object begins with two machine words:

```rust
#[repr(C)]
struct ObjectHeader {
    meta_word: usize,
    aux_word: usize,
}
```

On 64-bit targets, heap objects are at least 8-byte aligned and metadata records are at least 16-byte aligned.

### Header Word 0: `meta_word`

`meta_word` contains a pointer to the owning `TypeMetadata` record plus low-bit header flags.

- upper bits: `TypeMetadata*`
- low bits: header flags

The first frozen flags are:

- `FORWARDED`: the object is in from-space and `aux_word` contains the forwarding pointer
- `HAS_SIDECAR`: `aux_word` contains `ObjectSidecar*`
- `PINNED_HINT`: the object is address-stable for relocation decisions
- `RESERVED`: reserved for future header-level expansion; weak/finalizer semantics are carried by metadata and optional sidecar state rather than by a mandatory new header flavor

### Header Word 1: `aux_word`

`aux_word` is intentionally multiplexed so the common case stays compact:

- if `FORWARDED` is set, `aux_word` is the evacuation target pointer
- else if `HAS_SIDECAR` is set, `aux_word` is `ObjectSidecar*`
- otherwise `aux_word` is zero

The GC's major-mark state, remembered-set/card-table state, and region ownership do **not** live in the per-object header. They live in per-region side metadata so concurrent marking does not constantly mutate object headers and so the header remains stable for tooling and ABI consumers.

### Why The Header Is Only 16 Bytes

The universal header needs to be present on every heap object, including closures, strings, arrays, promises, typed arrays, and metadata-rich runtime helpers. Making it bigger would permanently tax the entire heap. The correct place for rare state is an optional sidecar, not mandatory inline slots on every object.

## Rare-State Sidecar

Objects that need extra mutable per-instance state allocate an out-of-line sidecar and set `HAS_SIDECAR`.

The sidecar exists for:

- expando-property dictionaries
- identity hashes
- monitor/mutex ownership metadata
- external-resource hooks for Node/native interop
- weak/finalizer bookkeeping for instances that participate in those runtime features

This preserves the preferred model for ts4:

- fixed-layout typed fields remain directly addressed and metadata-driven
- late-added properties and rare runtime features pay an extra indirection only when used

The exact sidecar field order, private-storage publication path, and synchronization rules are now frozen in `docs/architecture/storage-layout.md`, but the architectural rule remains the same: rare mutable state lives out of line behind `aux_word`, not in ad hoc per-object header variants.
The exact native rooting contract for helper frames and foreign callbacks is now frozen in `docs/architecture/handle-scope-abi.md`.

## Generic `Value` Representation

### Decision

The generic dynamically typed runtime value is one 64-bit machine word:

```rust
type Value = u64;
```

The first shipping representation is:

- **heap references** encoded directly as aligned pointers
- **small signed integers (SMIs)** encoded inline
- **singleton immediates** encoded inline
- **heap numerics** for non-SMI IEEE-754 `number` values and future extended numerics once they cross into erased generic `Value` form

ts4 is **not** using NaN-boxing as the first shipping ABI. It is also **not** using pointer compression in the first shipping ABI.

### Why Not NaN-Boxing First

NaN-boxing is attractive for density, but it creates avoidable early complexity in exactly the areas ts4 cannot afford to blur:

- precise GC root classification in a mixed AOT/JIT runtime
- debugger and crash-tooling visibility
- cross-architecture canonical-address details
- future numeric extensions beyond plain JS `number`
- native interop paths that must distinguish raw pointers, handles, and generic values cleanly

That tradeoff is wrong for the first architecture freeze. ts4 should first make the metadata and runtime ABI mechanically obvious, then revisit denser encodings only if measurements justify the extra complexity.

### Why Not Pointer Compression First

Pointer compression couples the value ABI, heap topology, codegen, and native interop around a shared base/offset scheme. That is premature before the runtime has a stable allocator, JIT, and addon strategy. The first shipping design therefore uses full native pointers in `Value` heap references.

### Initial Tag Classes

The low three bits of `Value` define the primary tag class:

- `000`: heap reference
- `001`: SMI
- `010`: singleton immediate
- `011-111`: reserved for future ABI expansion

The singleton-immediate payload space covers:

- `undefined`
- `null`
- `true`
- `false`
- `hole`
- `uninitialized`
- `deleted`

Only the `heap reference` tag class is GC-traceable. SMIs and singleton immediates are non-roots.

### Numbers And Extended Numerics

`number` values use this rule:

- if the value fits in the SMI range, it stays inline
- otherwise it materializes as a heap numeric cell such as `HeapNumber64`

Future ts4-native numeric extensions such as fixed-width signed, unsigned, and explicit-float types follow the same boundary:

- typed locals, stack slots, arrays, and fixed-layout fields may keep those values unboxed in representation-specific storage
- when such a value is erased into generic `Value`, it boxes into a dedicated heap numeric cell with exact metadata

This keeps the generic ABI simple without giving up typed fast paths in the compiler.

## Type Metadata Tables

Every heap object leads to an immutable `TypeMetadata` record:

```rust
#[repr(C)]
struct TypeMetadata {
    type_id: u32,
    kind: u16,
    flags: u16,
    instance_size: u32,
    instance_align: u32,
    layout_version: u32,
    trace: *const TraceDescriptor,
    weak: *const WeakProcessingDescriptor,
    fields: *const FieldLayoutTable,
    prototype: *const PrototypeDescriptor,
    interfaces: *const InterfaceTable,
    reflection: *const ReflectionView,
    abi_shape: *const AbiShapeDescriptor,
    debug_name: *const core::ffi::c_char,
}
```

The exact Rust field layout may change, but the logical contents are frozen:

- runtime type identity
- instance size and alignment
- trace descriptor
- weak-processing descriptor when the type carries weak, ephemeron, or finalization edges
- fixed-field layout table
- prototype information
- implemented-interface table
- reflection/tooling view
- ABI shape classification for helper stubs, JIT glue, and tooling
- human-readable debug name

These metadata records live in an immortal or metadata-managed arena, not in the moving nursery.

### Classes And Fixed Fields

Normal class-like objects use `FieldLayoutTable` entries to define inline field storage:

```rust
#[repr(C)]
struct FieldLayoutEntry {
    field_id: u32,
    byte_offset: u32,
    storage_kind: u16,
    flags: u16,
    trace_slot: u32,
    name_symbol_id: u32,
}
```

Each fixed field gets:

- a stable `field_id`
- a byte offset from the object base
- a storage kind (`Value`, raw pointer, inline integer, inline float, embedded handle, and so on)
- flags for mutability/access semantics
- a link to the tracing view when the field can hold heap references
- a symbol/name reference for reflection and diagnostics

The runtime contract is now explicit:

- `storage_kind` tells the collector whether the field is a tagged generic `Value`, a raw heap-object pointer, or a non-GC scalar/raw slot
- `trace_slot` binds strong reference-bearing fields to the exact strong-tracing view published by `TraceDescriptor`
- tagged `Value` fields are traced by decoding the current runtime tag bits, so `any`-typed fixed fields only produce edges when they currently hold heap references rather than SMIs or singleton immediates
- weak, ephemeron, and finalization participation is additive: the same fixed field layout can also bind the field to `WeakProcessingDescriptor` when the object model requires weak semantics

### Prototypes

Prototype relationships are exposed through `PrototypeDescriptor`, not inferred ad hoc from object contents. That descriptor owns:

- prototype object handle or lazy-initialization path
- parent prototype linkage
- prototype flags needed for runtime property lookup and reflection

### Interfaces

Implemented interfaces are recorded in `InterfaceTable`, which provides:

- stable interface identifiers
- metadata needed for runtime checks
- method-slot mappings required by devirtualization or interface dispatch helpers

### Reflection

`ReflectionView` is the tooling-facing projection of the same metadata graph. Reflection does **not** search separate parallel tables first. It starts from the object header:

1. load `meta_word`
2. mask off header flags
3. obtain `TypeMetadata*`
4. follow `reflection`

That gives reflection, debugging, and crash tooling one canonical entry point instead of bespoke per-subsystem lookup logic.

## Field Offsets In Codegen And Metadata

The compiler's layout contract is:

1. semantic lowering chooses a fixed field by symbolic `field_id`
2. layout assigns that field a concrete `byte_offset` inside `FieldLayoutTable`
3. AOT and JIT lowering may bake the resulting offset into code when the metadata identity is known
4. helper stubs and reflective paths may fall back to metadata-driven offset lookup by `field_id`

This keeps the backend boundary swappable:

- the frontend and mid-level IR reason about field identities and storage kinds
- the backend only needs final offsets and ABI classes
- the runtime can always recover the authoritative layout from metadata tables

`layout_version` exists so code caches, AOT images, and metadata-driven tooling can reject incompatible layout images explicitly rather than silently misreading object bodies.

## Tracing Descriptors

Every `TypeMetadata` record owns one exact `TraceDescriptor`.

```rust
#[repr(u16)]
enum TraceStrategy {
    Bitmap,
    SlotTable,
    CustomWalker,
}

#[repr(C)]
struct TraceDescriptor {
    strategy: TraceStrategy,
    flags: u16,
    fixed_size: u32,
    slot_offsets: *const u32,
    slot_count: u32,
    custom_walker: TraceCallback,
}
```

The supported tracing strategies are:

1. **Bitmap** for fixed-size objects with word-aligned tagged or reference fields.
2. **Slot table** for mixed-width layouts where exact byte offsets are clearer than a bitmap.
3. **Custom walker** for variable-length or structurally complex objects such as arrays, strings, ropes, typed-array views, closure environments with slot tails, resumable activation objects, and other runtime-managed containers.

The descriptor still stays exact:

- tagged `Value` slots are decoded and traced only when they hold `heap reference` values
- raw pointer/reference slots are traced directly
- non-reference numeric or scalar storage is skipped

Weak references, finalizer edges, and ephemeron semantics now live in the companion `WeakProcessingDescriptor` contract frozen in `docs/architecture/weak-references.md`, rather than overloading strong tracing with hidden collector-specific cases.

## Metadata Serialization For Debuggers, Crash Symbolization, And Tooling

Debuggers, crash symbolizers, heap inspectors, and offline tooling must consume one **versioned serialized metadata image** derived from the same runtime metadata graph as live execution.

They must **not** reverse-engineer in-process Rust structs or depend on raw process pointers staying stable across AOT images, JIT publications, or postmortem analysis.

### Serialization Model

Each AOT image and each published JIT code unit emits one logical metadata image plus one runtime publication record:

```rust
#[repr(u16)]
enum MetadataSectionKind {
    StringTable,
    TypeTable,
    FieldTable,
    TraceTable,
    WeakTable,
    PrototypeTable,
    InterfaceTable,
    ReflectionTable,
    AbiShapeTable,
    SourceTable,
    CodeRangeTable,
}

#[repr(C)]
struct MetadataImageHeader {
    magic: u32,
    format_version: u16,
    pointer_width_log2: u16,
    flags: u32,
    section_count: u32,
    image_uuid: u64,
    layout_epoch: u64,
}

#[repr(C)]
struct MetadataSectionRef {
    kind: MetadataSectionKind,
    record_count: u32,
    byte_offset: u64,
    byte_size: u64,
}

#[repr(C)]
struct PublishedMetadataImage {
    image: *const MetadataImageHeader,
    text_base: usize,
    text_size: u64,
    publication_epoch: u64,
}
```

The exact binary packing may evolve, but the logical rules are frozen:

1. Serialized images use **stable IDs, section-relative indices, and image-relative offsets**, not raw live heap pointers.
2. `PublishedMetadataImage.text_base` is the relocation anchor used to interpret serialized code-range offsets for AOT and JIT code.
3. Each publication unit is immutable once published.
4. Tooling rejects unknown `format_version` values or incompatible `layout_epoch` values explicitly.

### Serialized Record Requirements

The metadata image must preserve enough information to reconstruct runtime-visible structure without loading the live process's Rust layout definitions.

Required serialized record classes:

1. **Type records**
   - `type_id`
   - `kind`
   - `flags`
   - `instance_size`
   - `instance_align`
   - `layout_version`
   - string-table reference for `debug_name`
   - indices for trace, weak, field-layout, prototype, interface, reflection, and ABI-shape records
2. **Field records**
   - `field_id`
   - owning `type_id`
   - `byte_offset`
   - `storage_kind`
   - `flags`
   - string-table reference for the field/debug name
3. **Trace records**
   - trace strategy
   - fixed-size data
   - slot-offset ranges or bitmap payload
   - a **symbolic custom-walker kind**, never a raw function pointer
4. **Source and code-range records**
   - source identity or generated-source-origin linkage
   - image-relative code begin/size
   - stack-map record ID
   - unwind record ID
   - owning function/type/debug identity

This keeps crash reporting and symbolic inspection backend-agnostic: LLVM may emit the first machine code, but ts4 owns the metadata schema that explains what that code and those object bodies mean.

### Publication And Lifetime Rules

Metadata publication is part of the ABI contract:

1. Build or JIT compilation produces the metadata image before code becomes externally visible.
2. The runtime publishes `PublishedMetadataImage` with release ordering before installing callable entrypoints into dispatch tables, module records, or JIT caches.
3. Tooling enumerates published images through a runtime registry rather than scanning arbitrary memory for guessed signatures.
4. A JIT image stays registered until no live code handle, stack frame, profiler sample, or debugger reference can still name its code ranges.
5. Image teardown is epoch-based: retirement may lag code invalidation, but a retired image is never reused for unrelated code.

### Relationship To Live Metadata

The serialized image is a **projection** of the authoritative live metadata graph, not a second hand-maintained schema.

Frozen derivation rules:

1. `TypeMetadata.type_id` and `layout_version` are the stable identity anchors across live metadata, serialized metadata, and crash tooling.
2. `ReflectionView` is serialized from the same metadata graph that reflection uses at runtime; tooling does not get a bespoke parallel type universe.
3. Typed-array/DataView records, callable layouts, closure environments, weak-processing metadata, and generated-source identities all serialize through the same image format even when their runtime objects live in different architecture slices.
4. Any runtime metadata edge that cannot be serialized without a raw pointer must first be given a stable symbolic ID before the subsystem may be considered production-ready.

## ABI Consequences

This object-model freeze establishes several non-optional ABI rules:

1. The first machine word of every heap object is always metadata-addressable.
2. AOT code, JIT code, and helper stubs agree that object bodies start immediately after the 16-byte header.
3. Metadata identity, not hidden-class speculation, is the correctness source for tracing and field layout.
4. Rare state crosses subsystem boundaries through sidecars, not by inventing new object-header families.
5. Exact stack maps and exact tracing descriptors share the same root classification: only heap-reference-bearing locations are traced.

## Deferred But Constrained Work

This document intentionally does **not** freeze every specialized runtime-object layout. The callable/closure/promise family is now frozen in `docs/architecture/callable-layout.md`, the remaining private-field, array, typed-buffer/view, string, expando, and sidecar storage contracts are now frozen in `docs/architecture/storage-layout.md`, and the public addon boundary layered on top of those layouts is now frozen in `docs/architecture/addon-abi.md`.

The remaining work on top of this foundation is implementation, compatibility testing, and tooling integration rather than another round of object-model ambiguity.
