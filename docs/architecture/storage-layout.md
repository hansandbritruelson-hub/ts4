# Indexed Storage, Strings, Private Fields, And Sidecars

## Decision Summary

ts4 will use the following first-shipping storage-layout contract on top of the existing object-model freeze:

- **private fields, private methods, private accessors, and brand checks** are represented through explicit `PrivateNameSymbol` metadata plus per-object `PrivateStorage` published through the owning object's sidecar
- **late-added named properties** live in an out-of-line `PropertyDictionary`; they never rewrite `FieldLayoutTable` or mutate fixed inline field offsets
- **ordinary JS arrays** use an inline `ArrayObject` prefix plus an `ElementsStorage*` that can be empty, dense SMI, dense double, dense generic-value, or dictionary-backed
- **sparse and descriptor-bearing arrays** transition to a separate `DictionaryElements` layout instead of forcing dense holes across huge index ranges
- **strings** are an explicit family of flat 8-bit, flat 16-bit, rope, external, and atomized forms with shared `StringHeader` rules
- the **rare-state sidecar field order and publication protocol** are now frozen so expandos, private state, monitor state, identity hashes, GC auxiliary state, and external-resource hooks compose under one ABI

This closes the remaining Phase 2 object-storage gap without changing the already frozen universal object header, `Value` ABI, callable layout, weak-processing contract, or vThread memory model.

## Goals And Constraints

This design has to satisfy all of these constraints at once:

1. Preserve JavaScript correctness for private names, array holes, sparse indices, ropes, and late-added properties.
2. Keep fixed-layout typed fields as the fast path for ordinary class objects.
3. Work with exact tracing, exact stack maps, and the existing sidecar rule from `object-model.md`.
4. Allow arbitrary objects to be stamped with private brands where JavaScript semantics require it.
5. Keep the backend boundary swappable: metadata identities and layout descriptors stay ts4-owned, not LLVM accidents.
6. Preserve ordinary shared-reference semantics across vThreads for heap values stored in arrays, private fields, and expando slots.

That means ts4 cannot:

- treat private fields as user-visible expando properties
- silently mutate fixed object metadata when a late property is added
- model sparse arrays as "just a dense vector with a lot of empty slots"
- require ropes or external strings to invent a second tracing model
- publish sidecar state with racy ad hoc pointer stores

## Runtime Entities

The exact Rust field layout may still change, but the logical entities below are now part of the architecture contract.

### `ObjectSidecar`

```rust
use core::sync::atomic::AtomicPtr;

#[repr(C)]
struct ObjectSidecar {
    identity_hash: u32,
    flags: u16,
    reserved: u16,
    expando: AtomicPtr<PropertyDictionary>,
    private_storage: AtomicPtr<PrivateStorage>,
    monitor: AtomicPtr<MonitorRecord>,
    gc_aux: AtomicPtr<GcAuxiliaryState>,
    external_resources: AtomicPtr<ExternalResourceSet>,
}
```

Frozen field-order rule:

1. scalar cache fields (`identity_hash`, flags) come first
2. GC-managed heap-object pointers (`expando`, `private_storage`) come next
3. synchronization and host-resource pointers come after that

`ObjectSidecar` itself is allocator-managed, non-moving, and reachable only from the owning object's `aux_word`. The GC traces through its heap-object pointer fields when `HAS_SIDECAR` is set.

### `PrivateNameSymbol` And `PrivateStorage`

```rust
#[repr(u16)]
enum PrivateElementKind {
    Field,
    Method,
    Getter,
    Setter,
    AccessorStorage,
}

#[repr(C)]
struct PrivateNameSymbol {
    header: ObjectHeader,
    brand_id: u64,
    description_atom_id: u32,
    kind: u16,
    flags: u16,
}

#[repr(C)]
struct PrivateElementDescriptor {
    name: *mut PrivateNameSymbol,
    slot_index: u32,
    kind: u16,
    flags: u16,
    shared_payload: *mut HeapObject,
}

#[repr(C)]
struct PrivateStorageShape {
    brand_count: u32,
    slot_count: u32,
    sorted_brand_ids: *const u64,
    elements: *const PrivateElementDescriptor,
}

#[repr(C)]
struct PrivateStorage {
    header: ObjectHeader,
    shape: *const PrivateStorageShape,
    slots: [Value; 0],
}
```

`PrivateNameSymbol` identity is the semantic key. The optional description atom is debugger-only text and never participates in access control.

### `PropertyDictionary`

```rust
#[repr(u16)]
enum PropertyPayloadKind {
    Data,
    Accessor,
}

#[repr(C)]
struct PropertyDictionaryEntry {
    key: *mut HeapObject,
    hash: u32,
    attributes: u16,
    payload_kind: u16,
    value: Value,
    getter: *mut HeapObject,
    setter: *mut HeapObject,
}

#[repr(C)]
struct PropertyDictionary {
    header: ObjectHeader,
    capacity: u32,
    live_count: u32,
    tombstone_count: u32,
    shape_version: u32,
    entries: [PropertyDictionaryEntry; 0],
}
```

`key` is either an `AtomString*` or a `SymbolObject*`. Private names never appear here.

### `ArrayObject` And `ElementsStorage`

```rust
#[repr(u16)]
enum ElementsKind {
    Empty,
    DenseSmi,
    DenseDouble,
    DenseValue,
    Dictionary,
}

#[repr(C)]
struct ArrayObject {
    header: ObjectHeader,
    elements: *mut ElementsStorage,
    length: u32,
    elements_kind: u16,
    array_flags: u16,
}

#[repr(C)]
struct ElementsStorage {
    header: ObjectHeader,
    capacity: u32,
    initialized_length: u32,
    live_count: u32,
    kind: u16,
    flags: u16,
}
```

Concrete dense and dictionary forms extend `ElementsStorage`:

- `DenseSmiElements`: signed-inline integer payload tail, no holes
- `DenseDoubleElements`: double payload tail plus optional hole bitmap
- `DenseValueElements`: `Value` payload tail; holes use the existing `hole` immediate tag
- `DictionaryElements`: hash table keyed by canonical array index

### String Family

```rust
#[repr(u16)]
enum StringKind {
    FlatOneByte,
    FlatTwoByte,
    Rope,
    ExternalOneByte,
    ExternalTwoByte,
    Atom,
}

#[repr(C)]
struct StringHeader {
    header: ObjectHeader,
    length: u32,
    hash_cache: u32,
    kind: u16,
    flags: u16,
}
```

Concrete string forms extend `StringHeader`:

- `FlatOneByteString`: immutable Latin-1/ASCII tail bytes
- `FlatTwoByteString`: immutable UTF-16 code-unit tail
- `RopeString`: `left`, `right`, and `depth`
- `ExternalString`: immutable host-owned buffer pointer plus `ExternalStringResource*`
- `AtomString`: canonicalized flat string registered in the isolate atom table

## Private Fields And Brand Checks

Private elements use sidecar-published `PrivateStorage`, not expando dictionaries and not fixed `FieldLayoutTable` offsets.

This is a deliberate semantic choice because JavaScript allows private-brand stamping onto arbitrary object identities during construction. A pure "private slots always live inline in the instance layout" rule would fail that language edge case or force object relayout after allocation.

Frozen rules:

1. Every class evaluation that declares private names allocates fresh `PrivateNameSymbol` objects and a corresponding `PrivateStorageShape`.
2. Brand identity is `brand_id`, not the private-name description text.
3. Brand membership lives in `PrivateStorageShape.sorted_brand_ids`; `#x in obj` is a brand check against that sorted set.
4. Private fields and auto-accessor backing state occupy per-instance `slots[]`.
5. Private methods/getters/setters use `PrivateElementDescriptor.shared_payload` for the shared callable identity; instances need brand membership but do not duplicate the function object per instance.
6. Installing a second copy of the same brand on the same object is a runtime error, matching JavaScript duplicate-brand semantics.

Publication model:

- objects with no private state keep `private_storage == null`
- constructor or stamping paths lazily allocate `PrivateStorage`, initialize all slots, then publish it through `ObjectSidecar.private_storage`
- readers acquire-load `private_storage`; if absent, private access fails immediately without consulting public property dictionaries

Optimization consequence:

- AOT and JIT fast paths may cache `PrivateStorageShape*` or a `(TypeMetadata*, PrivateStorageShape*)` pair
- correctness still comes from brand/shape identity, not from assuming the receiver's public object layout implies private membership

## Expando/Dictionary Storage For Late-Added Properties

Late-added named properties use `PropertyDictionary` through the object sidecar.

Frozen rules:

1. Fixed inline fields described by `FieldLayoutTable` never move and never gain new offsets after type metadata is published.
2. Adding an own named property that is not part of the fixed layout installs or mutates an expando entry instead of rewriting metadata.
3. Deleting or redefining a late-added property only mutates dictionary entries and descriptor flags; it does not perturb fixed inline layout.
4. Canonical array indices on ordinary non-array objects are treated as ordinary named property keys after `ToPropertyKey` atomization; only `ArrayObject` uses indexed-element storage.
5. Expando dictionaries can store both data properties and accessor properties, so later descriptor work does not require a second storage family.

Lookup order for ordinary objects is now frozen:

1. fixed-layout own fields
2. sidecar expando dictionary
3. prototype-chain lookup

This keeps typed fixed layouts as the fast path while preserving JavaScript's late-binding behavior.

## Array Storage Variants And Transitions

Ordinary JavaScript arrays use a fixed `ArrayObject` prefix plus a separately managed `ElementsStorage`.

### Dense Kinds

The first shipping dense families are:

1. `ElementsKind::Empty`
   - shared singleton backing for length-0 arrays
2. `ElementsKind::DenseSmi`
   - contiguous signed-inline integers
   - no holes
3. `ElementsKind::DenseDouble`
   - contiguous doubles
   - hole support through a side hole bitmap rather than boxing every element
4. `ElementsKind::DenseValue`
   - contiguous generic `Value`
   - holes represented by the existing `hole` immediate

### Transition Rules

The transition lattice is monotonic:

- `ElementsKind::Empty -> ElementsKind::DenseSmi`, `ElementsKind::DenseDouble`, or `ElementsKind::DenseValue` on first materialized write
- `ElementsKind::DenseSmi -> ElementsKind::DenseDouble` when a non-SMI `number` is stored
- `ElementsKind::DenseSmi -> ElementsKind::DenseValue` when a non-number or hole must be represented
- `ElementsKind::DenseDouble -> ElementsKind::DenseValue` when a non-number or accessor-style indexed value appears
- any dense kind -> `ElementsKind::Dictionary` when density or descriptor rules require it

The first shipping design does **not** transition dictionary arrays back to dense automatically. That avoids representation churn under deletes, giant index jumps, and descriptor-heavy mutation.

### Dense-To-Dictionary Triggers

An array transitions to `ElementsKind::Dictionary` when any of these become true:

1. an indexed property requires non-default property attributes or accessor payload
2. a write would create a capacity jump so large that dense capacity would exceed `max(live_count * 4, 4096)` slots
3. deletions or sparse writes reduce live density below 25% of the covered index range

These thresholds are part of the first shipping policy because they define when arrays stop being element vectors and start behaving like sparse property maps.

## Sparse Array And Dictionary-Mode Layout

`DictionaryElements` is separate from ordinary named-property expandos because array indices have special `length` interaction and integer-key ordering rules.

Logical entry contents:

- `index`
- property attributes
- payload kind (data or accessor)
- value/getter/setter payload

Frozen rules:

1. `ArrayObject.length` remains the authoritative length slot even in dictionary mode.
2. Inserting an entry at index `i` updates `length` to `max(length, i + 1)` when JavaScript semantics require it.
3. Deleting a dictionary element does not shrink `length` automatically.
4. Named non-index properties on arrays still use the sidecar `expando`, not `DictionaryElements`.
5. Enumeration order remains "ascending array indices first, then named properties" regardless of whether the array is dense or dictionary-backed.
6. Compiler/runtime bounds helpers for non-fixed array indexing publish length from this same `ArrayObject.length` slot; they do not invent a second frontend-only length source.

This split prevents array semantics from contaminating ordinary object expando behavior while still sharing the same descriptor payload model.

## Typed Arrays, DataView, And Backing Stores

Typed arrays and `DataView` are **view objects over explicit backing stores**, not alternate `ArrayObject` element kinds.

This distinction is non-negotiable for correctness because:

- `ArrayBuffer` / `SharedArrayBuffer` identity and detach/share rules are distinct from ordinary JS arrays
- multiple views may alias the same byte storage with different element widths and offsets
- native interop and `Atomics` require stable byte-addressable storage rather than movable dense-element payload tails

### Runtime Entities

```rust
use core::sync::atomic::{AtomicPtr, AtomicU32};

#[repr(u32)]
enum BufferFlags {
    Shared = 1 << 0,
    Detached = 1 << 1,
    External = 1 << 2,
    Pinned = 1 << 3,
    ResizableReserved = 1 << 4,
}

#[repr(u16)]
enum TypedArrayElementKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

#[repr(C)]
struct BackingStore {
    bytes: *mut u8,
    byte_length: u64,
    flags: u32,
    alignment_log2: u32,
    native_refcount: AtomicU32,
}

#[repr(C)]
struct ArrayBufferObject {
    header: ObjectHeader,
    store: AtomicPtr<BackingStore>,
    byte_length: u64,
    flags: u32,
    store_epoch: AtomicU32,
}

#[repr(C)]
struct TypedArrayViewObject {
    header: ObjectHeader,
    buffer: *mut ArrayBufferObject,
    cached_store: *mut BackingStore,
    byte_offset: u64,
    byte_length: u64,
    element_length: u64,
    element_kind: u16,
    element_size_log2: u16,
    observed_epoch: u32,
    view_flags: u32,
}

#[repr(C)]
struct DataViewObject {
    header: ObjectHeader,
    buffer: *mut ArrayBufferObject,
    cached_store: *mut BackingStore,
    byte_offset: u64,
    byte_length: u64,
    observed_epoch: u32,
    view_flags: u32,
}
```

The exact Rust field layout may still change, but the logical ownership model above is now frozen.

### Frozen Representation Rules

1. `ArrayBufferObject` is the owning JS-visible object for ordinary detached-capable backing stores.
2. `SharedArrayBuffer` uses the same object family with `BufferFlags::Shared` set, but its backing store is **not detachable** in the first shipping design.
3. Typed-array and `DataView` instances hold a strong reference to their buffer object plus a cached backing-store pointer and observed publication epoch for fast-path bounds checks.
4. The raw bytes live outside the moving nursery in allocator-managed or externally supplied memory with a stable address for the lifetime of the live backing store.
5. Typed-array views never reuse `ElementsStorage`, `DictionaryElements`, or expando dictionaries for indexed payload bytes.

### Ownership, Detach, And Externalization Policy

Ownership flows through the buffer object, not through each view:

1. `ArrayBufferObject.store` is the authoritative backing-store pointer.
2. Views keep only a non-owning cached pointer in `cached_store`.
3. `BackingStore.native_refcount` exists for external/native retention, not to replace GC ownership of JS buffer/view objects.
4. When native interop externalizes or pins a buffer, the runtime increments `native_refcount` and sets `BufferFlags::External` or `BufferFlags::Pinned` as appropriate.
5. The backing store is reclaimable only when:
   - no live JS buffer object still owns it
   - no native retention remains through `native_refcount`
   - all host cleanup hooks tied through the owning object's `external_resources` sidecar are complete

Detach rule for ordinary `ArrayBuffer`:

1. allocate or identify the replacement terminal state
2. release-store `core::ptr::null_mut()` into `ArrayBufferObject.store`
3. zero `byte_length`
4. increment `store_epoch`
5. set `BufferFlags::Detached` in `ArrayBufferObject.flags`

After that transition, every existing typed-array or `DataView` instance continues to exist as the same JS object identity, but any access must revalidate the observed epoch against the buffer's current state before using `cached_store`.

`SharedArrayBuffer` does **not** support detachment in this first-shipping contract.

### View Semantics And Aliasing

Frozen view rules:

1. `byte_offset`, `byte_length`, and `element_length` are stored explicitly on the view object; they are not recomputed from shape metadata on every access.
2. Typed-array element interpretation comes from `element_kind`; `DataView` remains byte-oriented and chooses endianness per operation, not per object.
3. Multiple views may legally alias the same backing store with different offsets and element widths.
4. Heap publication across vThreads preserves ordinary JS shared-reference semantics: if two threads share the same buffer or view, they observe the same underlying bytes.
5. Race freedom is **not** implied. Cross-vThread unsynchronized mutation of shared backing bytes is still a data race except where JavaScript `Atomics` semantics apply.
6. Compiler/runtime bounds helpers for typed-array indexing publish length from `TypedArrayViewObject.element_length`, so frontend-emitted bounds guards and later fast paths share the same metadata source.

### Fixed-Length First Policy

The first shipping layout freezes **fixed-length backing stores**.

- `BufferFlags::ResizableReserved` exists so the object layout can grow into resizable/growable buffer semantics later without rewriting the entire view/buffer ABI.
- This document does **not** yet freeze ECMAScript resizable `ArrayBuffer` / growable `SharedArrayBuffer` semantics; that remains coupled to the repository's broader JavaScript-baseline decisions.

## String Representation, Interning, Ropes, And External Strings

Strings are immutable heap objects with a shared `StringHeader`.

### Flat Strings

The common hot-path representation is flat:

- `FlatOneByteString` for Latin-1 / ASCII payloads
- `FlatTwoByteString` for general UTF-16 payloads

`hash_cache` lives inline in `StringHeader`, not in a sidecar, because hashing is part of property lookup, atomization, and module-resolution hot paths.

### Atomization And Interning

Property keys, module-specifier cache keys, private-name descriptions, and other canonical identifiers use `AtomString`.

Frozen atom-table rules:

1. Each isolate owns one atom table.
2. Built-in atoms and parser/runtime sentinels are strongly rooted for the isolate lifetime.
3. Dynamic atoms are held through weak table entries so unused canonical strings can be reclaimed.
4. Atomization always returns a flat string representation; ropes and external strings must flatten or copy before they become atoms.

### Ropes

`RopeString` exists for concatenation without immediate copying.

Frozen rope rules:

1. Rope nodes are binary and immutable.
2. `depth` is tracked explicitly; depth above 32 forces eager flattening on the creating path.
3. Random indexing, hashing, atomization, and externalization force flattening.
4. Ropes are not stored in expando keys, array-index dictionaries, or metadata tables.

This keeps ropes a transient optimization for string building rather than a pervasive identity format.

### External Strings

`ExternalString` wraps immutable host-owned memory.

Frozen external-string rules:

1. External strings are allocated directly into old space or pinned space; they are never nursery objects.
2. The referenced buffer must remain immutable for the life of the string.
3. Cleanup hooks live in the owning object's `external_resources` sidecar field, not on GC worker stacks.
4. External strings participate in ordinary string equality, hashing, and flattening rules, but atomization copies or canonicalizes into an `AtomString` rather than interning the host buffer directly.

This keeps host-buffer lifetime explicit and compatible with the weak/finalization model already frozen elsewhere.

## Sidecar Layout And Publication Rules

The exact sidecar publication contract is now frozen.

### Installing The Sidecar

1. Allocate and fully initialize `ObjectSidecar` with all pointer fields null.
2. Initialize any immediately needed subordinate storage objects (`PropertyDictionary`, `PrivateStorage`, and so on).
3. Store the sidecar pointer into `aux_word`.
4. Publish `HAS_SIDECAR` in `meta_word` with a release CAS.

Readers:

1. acquire-load `meta_word`
2. if `HAS_SIDECAR` is clear, stop
3. otherwise read `aux_word` and treat the pointed sidecar as fully initialized

Because the release on `meta_word` orders the prior `aux_word` store, readers that observe `HAS_SIDECAR` never see a half-built sidecar.

### Installing Subordinate Pointers

Each atomic sidecar pointer follows the same monotonic rule:

- null -> fully initialized pointer by release store or release CAS
- never reused for a different live object without an owning object teardown

`identity_hash` uses zero as "unassigned" and changes at most once with compare-and-swap. Once nonzero, it is immutable.

### Sidecar Lifetime

The sidecar is owned by the object and is destroyed only after the object is proven unreachable and all GC/host cleanup obligations are complete. The sidecar pointer itself is never repointed to a different sidecar instance while the object remains live.

## GC, Metadata, And ABI Consequences

This storage-layout freeze adds several non-optional runtime rules:

1. `PrivateStorageShape`, atom tables, string canonicalization metadata, and any dictionary layout descriptors live outside the moving nursery in metadata-managed arenas.
2. `PropertyDictionary`, `PrivateStorage`, dense element stores that contain `Value`, dictionary element stores, `ArrayBufferObject`, typed-array views, `DataView`, and all string objects get exact `TypeMetadata` plus exact tracing descriptors.
3. `DenseDoubleElements`, typed-array backing stores, and external-string resource handles are traced as scalar/native payload containers, not conservative mixed blobs.
4. The object-model custom walker path must trace through `ObjectSidecar.expando`, `ObjectSidecar.private_storage`, and typed-buffer/view strong edges when present, but it never treats raw backing bytes as GC pointers.
5. Private storage, expando storage, array element stores, and shared typed-array backing stores preserve ordinary JavaScript shared-reference semantics across vThreads; they do not imply automatic synchronization.
6. Public reflection and property enumeration start from fixed layout plus expando storage only; private storage remains invisible except to private-brand operations and debugger-only privileged tooling.
7. Tooling-visible metadata for typed-array kinds, byte lengths, and backing-store flags serializes through the same versioned metadata-image contract frozen in `docs/architecture/object-model.md`.

## Follow-On Work

This doc now closes the remaining storage-family gap. The public addon surface, versioning rules, and external-resource ownership boundaries layered on top of these layouts are now frozen in `docs/architecture/addon-abi.md`.

The remaining follow-on work here is implementation-time tests and benchmarks once native runtime code exists.
