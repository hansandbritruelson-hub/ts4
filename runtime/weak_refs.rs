use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::gc::tracing_descriptor::{
    FIELD_LAYOUT_FLAG_WEAK_EDGE, FIELD_TRACE_SLOT_NONE, FieldLayoutEntry, FieldLayoutTable,
    FieldStorageKind, FinalizationQueueEntry, GcResult, HeapObject, NULL_VALUE, ObjectHeader,
    TraceDescriptor, TraceSlotDescriptor, TraceSlotKind, TypeMetadata, Value,
    WeakEdgeDescriptor, WeakEdgeKind, WeakProcessVisitor, WeakProcessingDescriptor,
    WeakProcessingHooks, WeakProcessingStats, WeakProcessingWorklists,
    collect_weak_processing_worklists, decode_heap_reference, encode_heap_object,
    is_heap_reference, process_weak_heap_object_edge, process_weak_tagged_value_edge,
    resolve_weak_processing, set_object_type_metadata,
};
use super::gc::vthread_roots::{PublishedVThreadRootRecord, VThreadRootKind, VThreadRootRegistry};
use super::gc::weak_cleanup::{
    FinalizationCallback, WeakCleanupHomeDomain, WeakCleanupPublishReport, WeakCleanupScheduler,
};
use super::vthread::VThread;

#[repr(C, align(16))]
#[derive(Default)]
pub struct WeakRefObject {
    header: ObjectHeader,
    target: *const HeapObject,
    realm_id: u32,
    reserved: u32,
}

#[repr(C, align(16))]
#[derive(Default)]
pub struct FinalizationRegistryObject {
    header: ObjectHeader,
}

#[repr(C, align(16))]
#[derive(Default)]
pub struct FinalizationCellObject {
    header: ObjectHeader,
    target: *const HeapObject,
    holdings: Value,
    unregister_token: *const HeapObject,
    registry: *const HeapObject,
    registration_id: u64,
}

#[repr(C, align(16))]
#[derive(Default)]
pub struct WeakMapObject {
    header: ObjectHeader,
    entry_count: u32,
    reserved: u32,
    keys: *const *const HeapObject,
    values: *const Value,
}

#[repr(C, align(16))]
#[derive(Default)]
pub struct WeakSetObject {
    header: ObjectHeader,
    entry_count: u32,
    reserved: u32,
    keys: *const *const HeapObject,
    values: *const Value,
}

#[repr(align(16))]
struct AlignedMetadata(TypeMetadata);

static EMPTY_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: super::gc::tracing_descriptor::TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: 0,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: None,
};

static FINALIZATION_STRONG_SLOTS: [TraceSlotDescriptor; 2] = [
    TraceSlotDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, holdings) as u32,
        kind: TraceSlotKind::TaggedValue,
        flags: 0,
    },
    TraceSlotDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, registry) as u32,
        kind: TraceSlotKind::HeapObjectPointer,
        flags: 0,
    },
];

static FINALIZATION_CELL_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: super::gc::tracing_descriptor::TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<FinalizationCellObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: FINALIZATION_STRONG_SLOTS.as_ptr(),
    slot_count: FINALIZATION_STRONG_SLOTS.len() as u32,
    custom_walker: None,
};

static WEAK_REF_EDGES: [WeakEdgeDescriptor; 1] = [WeakEdgeDescriptor {
    byte_offset: offset_of!(WeakRefObject, target) as u32,
    kind: WeakEdgeKind::WeakSlot,
    pair_index: 0,
}];

static WEAK_REF_DESCRIPTOR: WeakProcessingDescriptor = WeakProcessingDescriptor {
    edges: WEAK_REF_EDGES.as_ptr(),
    edge_count: WEAK_REF_EDGES.len() as u16,
    flags: 0,
    finalization_registry_offset: 0,
    finalization_registration_id_offset: 0,
    custom_processor: None,
};

static FINALIZATION_EDGES: [WeakEdgeDescriptor; 3] = [
    WeakEdgeDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, target) as u32,
        kind: WeakEdgeKind::FinalizationTarget,
        pair_index: 1,
    },
    WeakEdgeDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, holdings) as u32,
        kind: WeakEdgeKind::FinalizationHoldings,
        pair_index: 1,
    },
    WeakEdgeDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, unregister_token) as u32,
        kind: WeakEdgeKind::WeakUnregisterToken,
        pair_index: 1,
    },
];

static FINALIZATION_DESCRIPTOR: WeakProcessingDescriptor = WeakProcessingDescriptor {
    edges: FINALIZATION_EDGES.as_ptr(),
    edge_count: FINALIZATION_EDGES.len() as u16,
    flags: 0,
    finalization_registry_offset: offset_of!(FinalizationCellObject, registry) as u32,
    finalization_registration_id_offset: offset_of!(FinalizationCellObject, registration_id) as u32,
    custom_processor: None,
};

static WEAK_MAP_DESCRIPTOR: WeakProcessingDescriptor = WeakProcessingDescriptor {
    edges: ptr::null(),
    edge_count: 0,
    flags: 0,
    finalization_registry_offset: 0,
    finalization_registration_id_offset: 0,
    custom_processor: Some(process_weak_map_edges),
};

static WEAK_SET_DESCRIPTOR: WeakProcessingDescriptor = WeakProcessingDescriptor {
    edges: ptr::null(),
    edge_count: 0,
    flags: 0,
    finalization_registry_offset: 0,
    finalization_registration_id_offset: 0,
    custom_processor: Some(process_weak_set_edges),
};

static WEAK_REF_FIELDS: [FieldLayoutEntry; 2] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(WeakRefObject, target) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(WeakRefObject, realm_id) as u32,
        storage_kind: FieldStorageKind::InlineU32,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
];

static WEAK_REF_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: WEAK_REF_FIELDS.as_ptr(),
    entry_count: WEAK_REF_FIELDS.len() as u32,
};

static FINALIZATION_CELL_FIELDS: [FieldLayoutEntry; 5] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(FinalizationCellObject, target) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(FinalizationCellObject, holdings) as u32,
        storage_kind: FieldStorageKind::TaggedValue,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: 0,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 3,
        byte_offset: offset_of!(FinalizationCellObject, unregister_token) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 4,
        byte_offset: offset_of!(FinalizationCellObject, registry) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: 0,
        trace_slot: 1,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 5,
        byte_offset: offset_of!(FinalizationCellObject, registration_id) as u32,
        storage_kind: FieldStorageKind::InlineU64,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
];

static FINALIZATION_CELL_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: FINALIZATION_CELL_FIELDS.as_ptr(),
    entry_count: FINALIZATION_CELL_FIELDS.len() as u32,
};

static WEAK_MAP_FIELDS: [FieldLayoutEntry; 3] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(WeakMapObject, entry_count) as u32,
        storage_kind: FieldStorageKind::InlineU32,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(WeakMapObject, keys) as u32,
        storage_kind: FieldStorageKind::RawPointer,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 3,
        byte_offset: offset_of!(WeakMapObject, values) as u32,
        storage_kind: FieldStorageKind::RawPointer,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
];

static WEAK_MAP_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: WEAK_MAP_FIELDS.as_ptr(),
    entry_count: WEAK_MAP_FIELDS.len() as u32,
};

static WEAK_SET_FIELDS: [FieldLayoutEntry; 3] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(WeakSetObject, entry_count) as u32,
        storage_kind: FieldStorageKind::InlineU32,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(WeakSetObject, keys) as u32,
        storage_kind: FieldStorageKind::RawPointer,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 3,
        byte_offset: offset_of!(WeakSetObject, values) as u32,
        storage_kind: FieldStorageKind::RawPointer,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
];

static WEAK_SET_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: WEAK_SET_FIELDS.as_ptr(),
    entry_count: WEAK_SET_FIELDS.len() as u32,
};

static WEAK_REF_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 1_001,
    kind: 0,
    flags: 0,
    instance_size: size_of::<WeakRefObject>() as u32,
    instance_align: std::mem::align_of::<WeakRefObject>() as u32,
    layout_version: 1,
    trace: &EMPTY_TRACE_DESCRIPTOR,
    weak: &WEAK_REF_DESCRIPTOR,
    fields: &WEAK_REF_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("WeakRefObject"),
});

static FINALIZATION_REGISTRY_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 1_002,
    kind: 0,
    flags: 0,
    instance_size: size_of::<FinalizationRegistryObject>() as u32,
    instance_align: std::mem::align_of::<FinalizationRegistryObject>() as u32,
    layout_version: 1,
    trace: &EMPTY_TRACE_DESCRIPTOR,
    weak: ptr::null(),
    fields: ptr::null(),
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("FinalizationRegistryObject"),
});

static FINALIZATION_CELL_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 1_003,
    kind: 0,
    flags: 0,
    instance_size: size_of::<FinalizationCellObject>() as u32,
    instance_align: std::mem::align_of::<FinalizationCellObject>() as u32,
    layout_version: 1,
    trace: &FINALIZATION_CELL_TRACE_DESCRIPTOR,
    weak: &FINALIZATION_DESCRIPTOR,
    fields: &FINALIZATION_CELL_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("FinalizationCellObject"),
});

static WEAK_MAP_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 1_004,
    kind: 0,
    flags: 0,
    instance_size: size_of::<WeakMapObject>() as u32,
    instance_align: std::mem::align_of::<WeakMapObject>() as u32,
    layout_version: 1,
    trace: &EMPTY_TRACE_DESCRIPTOR,
    weak: &WEAK_MAP_DESCRIPTOR,
    fields: &WEAK_MAP_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("WeakMapObject"),
});

static WEAK_SET_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 1_005,
    kind: 0,
    flags: 0,
    instance_size: size_of::<WeakSetObject>() as u32,
    instance_align: std::mem::align_of::<WeakSetObject>() as u32,
    layout_version: 1,
    trace: &EMPTY_TRACE_DESCRIPTOR,
    weak: &WEAK_SET_DESCRIPTOR,
    fields: &WEAK_SET_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("WeakSetObject"),
});

fn weak_ref_type() -> &'static TypeMetadata {
    &WEAK_REF_TYPE_STORAGE.0
}

fn finalization_registry_type() -> &'static TypeMetadata {
    &FINALIZATION_REGISTRY_TYPE_STORAGE.0
}

fn finalization_cell_type() -> &'static TypeMetadata {
    &FINALIZATION_CELL_TYPE_STORAGE.0
}

fn weak_map_type() -> &'static TypeMetadata {
    &WEAK_MAP_TYPE_STORAGE.0
}

fn weak_set_type() -> &'static TypeMetadata {
    &WEAK_SET_TYPE_STORAGE.0
}

fn ensure_pair_capacity(next_len: usize) -> GcResult<()> {
    if next_len > u16::MAX as usize {
        return Err("weak collection exceeds u16 pair-index capacity".into());
    }
    Ok(())
}

fn process_dynamic_ephemeron_edges(
    owner: *const c_void,
    entry_count: usize,
    keys: *const *const HeapObject,
    values: *const Value,
    key_base_offset: u32,
    value_base_offset: u32,
    visitor: &WeakProcessVisitor,
) -> GcResult<()> {
    if entry_count == 0 {
        return Ok(());
    }
    if keys.is_null() || values.is_null() {
        return Err("weak ephemeron object publishes entries without backing storage".into());
    }

    for index in 0..entry_count {
        let pair_index = u16::try_from(index + 1)
            .map_err(|_| "weak collection exceeds u16 pair-index capacity".to_string())?;
        let key_slot = unsafe { keys.add(index) };
        let value_slot = unsafe { values.add(index) };
        process_weak_heap_object_edge(
            visitor,
            owner,
            key_slot.cast(),
            key_base_offset + (index * size_of::<*const HeapObject>()) as u32,
            WeakEdgeKind::EphemeronKey,
            pair_index,
            unsafe { *key_slot },
        )?;
        process_weak_tagged_value_edge(
            visitor,
            owner,
            value_slot.cast(),
            value_base_offset + (index * size_of::<Value>()) as u32,
            WeakEdgeKind::EphemeronValue,
            pair_index,
            unsafe { *value_slot },
        )?;
    }
    Ok(())
}

fn process_weak_map_edges(
    object: &HeapObject,
    _: &TypeMetadata,
    visitor: &WeakProcessVisitor,
) -> GcResult<()> {
    let map = unsafe { &*(ptr::from_ref(object).cast::<WeakMapObject>()) };
    process_dynamic_ephemeron_edges(
        ptr::from_ref(map).cast(),
        map.entry_count as usize,
        map.keys,
        map.values,
        offset_of!(WeakMapObject, keys) as u32,
        offset_of!(WeakMapObject, values) as u32,
        visitor,
    )
}

fn process_weak_set_edges(
    object: &HeapObject,
    _: &TypeMetadata,
    visitor: &WeakProcessVisitor,
) -> GcResult<()> {
    let set = unsafe { &*(ptr::from_ref(object).cast::<WeakSetObject>()) };
    process_dynamic_ephemeron_edges(
        ptr::from_ref(set).cast(),
        set.entry_count as usize,
        set.keys,
        set.values,
        offset_of!(WeakSetObject, keys) as u32,
        offset_of!(WeakSetObject, values) as u32,
        visitor,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptObjectsDomain {
    MainThread,
    VThread(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeptObjectsStats {
    pub published_records: usize,
    pub total_slots: usize,
    pub heap_slots: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptObjectsSnapshot {
    pub domain: KeptObjectsDomain,
    pub roots: Vec<Value>,
    pub stats: KeptObjectsStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptObjectsRootSlot {
    pub slot_index: usize,
    pub value: Value,
}

#[derive(Clone)]
pub struct KeptObjects {
    inner: Arc<KeptObjectsInner>,
}

impl KeptObjects {
    pub fn main_thread() -> Self {
        Self {
            inner: Arc::new(KeptObjectsInner {
                domain: KeptObjectsDomain::MainThread,
                roots: Mutex::new(Vec::new()),
                backend: KeptObjectsBackend::MainThread,
            }),
        }
    }

    pub fn for_vthread(vthread: &VThread) -> Self {
        let registry = vthread.gc_root_registry();
        Self {
            inner: Arc::new(KeptObjectsInner {
                domain: KeptObjectsDomain::VThread(registry.vthread_id()),
                roots: Mutex::new(Vec::new()),
                backend: KeptObjectsBackend::VThread {
                    registry,
                    record: Mutex::new(None),
                },
            }),
        }
    }

    pub fn keep_object(&self, object: *const HeapObject) -> GcResult<()> {
        if object.is_null() {
            return Ok(());
        }

        let mut roots = self
            .inner
            .roots
            .lock()
            .expect("kept-objects mutex poisoned");
        let value = encode_heap_object(object);
        if roots.contains(&value) {
            return Ok(());
        }
        roots.push(value);
        self.inner.sync_record_locked(&roots)
    }

    pub fn contains(&self, object: *const HeapObject) -> bool {
        if object.is_null() {
            return false;
        }
        let value = encode_heap_object(object);
        self.inner
            .roots
            .lock()
            .expect("kept-objects mutex poisoned")
            .contains(&value)
    }

    pub fn clear_turn(&self) -> GcResult<()> {
        let mut roots = self
            .inner
            .roots
            .lock()
            .expect("kept-objects mutex poisoned");
        roots.clear();
        self.inner.sync_record_locked(&roots)
    }

    pub fn snapshot(&self) -> KeptObjectsSnapshot {
        let roots = self
            .inner
            .roots
            .lock()
            .expect("kept-objects mutex poisoned")
            .clone();
        let published_records = match &self.inner.backend {
            KeptObjectsBackend::MainThread => usize::from(!roots.is_empty()),
            KeptObjectsBackend::VThread { record, .. } => usize::from(
                record
                    .lock()
                    .expect("kept-objects vthread record mutex poisoned")
                    .is_some(),
            ),
        };
        KeptObjectsSnapshot {
            domain: self.inner.domain,
            stats: KeptObjectsStats {
                published_records,
                total_slots: roots.len(),
                heap_slots: roots
                    .iter()
                    .copied()
                    .filter(|value| is_heap_reference(*value))
                    .count(),
            },
            roots,
        }
    }

    pub fn scan_heap_roots<F>(&self, mut visitor: F) -> GcResult<KeptObjectsStats>
    where
        F: FnMut(KeptObjectsRootSlot) -> GcResult<()>,
    {
        let snapshot = self.snapshot();
        for (slot_index, value) in snapshot.roots.iter().copied().enumerate() {
            if !is_heap_reference(value) {
                continue;
            }
            visitor(KeptObjectsRootSlot { slot_index, value })?;
        }
        Ok(snapshot.stats)
    }
}

struct KeptObjectsInner {
    domain: KeptObjectsDomain,
    roots: Mutex<Vec<Value>>,
    backend: KeptObjectsBackend,
}

enum KeptObjectsBackend {
    MainThread,
    VThread {
        registry: VThreadRootRegistry,
        record: Mutex<Option<PublishedVThreadRootRecord>>,
    },
}

impl KeptObjectsInner {
    fn sync_record_locked(&self, roots: &[Value]) -> GcResult<()> {
        match &self.backend {
            KeptObjectsBackend::MainThread => Ok(()),
            KeptObjectsBackend::VThread { registry, record } => {
                let mut record = record
                    .lock()
                    .expect("kept-objects vthread record mutex poisoned");
                if roots.is_empty() {
                    if let Some(published) = record.take() {
                        published.retire()?;
                    }
                    return Ok(());
                }

                if let Some(published) = record.as_ref() {
                    published.transition_with_roots(VThreadRootKind::KeptObjects, roots.to_vec())
                } else {
                    *record =
                        Some(registry.publish_record(VThreadRootKind::KeptObjects, roots.to_vec()));
                    Ok(())
                }
            }
        }
    }
}

impl Drop for KeptObjectsInner {
    fn drop(&mut self) {
        if let KeptObjectsBackend::VThread { record, .. } = &self.backend {
            if let Some(published) = record
                .lock()
                .expect("kept-objects vthread record mutex poisoned")
                .take()
            {
                let _ = published.retire();
            }
        }
    }
}

pub struct WeakRef {
    object: Box<WeakRefObject>,
}

impl WeakRef {
    pub fn new(target: *const HeapObject, realm_id: u32) -> GcResult<Self> {
        if target.is_null() {
            return Err("weak ref target must not be null".into());
        }
        let mut object = Box::new(WeakRefObject::default());
        set_object_type_metadata(&mut object.header, weak_ref_type(), 0)?;
        object.target = target;
        object.realm_id = realm_id;
        Ok(Self { object })
    }

    pub fn header(&self) -> &HeapObject {
        &self.object.header
    }

    pub fn target(&self) -> *const HeapObject {
        self.object.target
    }

    pub fn realm_id(&self) -> u32 {
        self.object.realm_id
    }

    pub fn deref(
        &self,
        kept_objects: &KeptObjects,
        is_marked: impl Fn(*const HeapObject) -> bool,
    ) -> GcResult<Option<*const HeapObject>> {
        let target = self.object.target;
        if target.is_null() {
            return Ok(None);
        }
        if kept_objects.contains(target) || is_marked(target) {
            kept_objects.keep_object(target)?;
            return Ok(Some(target));
        }
        Ok(None)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalizationSweepReport {
    pub stats: WeakProcessingStats,
    pub cleanup: WeakCleanupPublishReport,
    pub enqueued: Vec<FinalizationQueueEntry>,
}

pub struct FinalizationRegistry {
    object: Box<FinalizationRegistryObject>,
    scheduler: WeakCleanupScheduler,
    next_registration_id: AtomicU64,
    cells: BTreeMap<u64, Box<FinalizationCellObject>>,
}

impl FinalizationRegistry {
    pub fn new(
        scheduler: WeakCleanupScheduler,
        home_domain: WeakCleanupHomeDomain,
        callback: Arc<FinalizationCallback>,
    ) -> GcResult<Self> {
        let mut object = Box::new(FinalizationRegistryObject::default());
        set_object_type_metadata(&mut object.header, finalization_registry_type(), 0)?;
        scheduler.register_registry(ptr::from_ref(&object.header), home_domain, callback)?;
        Ok(Self {
            object,
            scheduler,
            next_registration_id: AtomicU64::new(1),
            cells: BTreeMap::new(),
        })
    }

    pub fn header(&self) -> &HeapObject {
        &self.object.header
    }

    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    pub fn registration_ids(&self) -> Vec<u64> {
        self.cells.keys().copied().collect()
    }

    pub fn register(
        &mut self,
        target: *const HeapObject,
        holdings: Value,
        unregister_token: Option<*const HeapObject>,
    ) -> GcResult<u64> {
        if target.is_null() {
            return Err("finalization target must not be null".into());
        }
        if is_heap_reference(holdings)
            && decode_heap_reference(holdings).cast::<HeapObject>() == target
        {
            return Err("finalization holdings must not alias the target".into());
        }

        let registration_id = self.next_registration_id.fetch_add(1, Ordering::Relaxed);
        let mut cell = Box::new(FinalizationCellObject::default());
        set_object_type_metadata(&mut cell.header, finalization_cell_type(), 0)?;
        cell.target = target;
        cell.holdings = holdings;
        cell.unregister_token = unregister_token.unwrap_or(ptr::null());
        cell.registry = ptr::from_ref(&self.object.header);
        cell.registration_id = registration_id;
        self.cells.insert(registration_id, cell);
        Ok(registration_id)
    }

    pub fn unregister(&mut self, token: *const HeapObject) -> usize {
        if token.is_null() {
            return 0;
        }
        let before = self.cells.len();
        self.cells.retain(|_, cell| cell.unregister_token != token);
        before - self.cells.len()
    }

    pub fn collect_worklists(&self, worklists: &mut WeakProcessingWorklists) -> GcResult<()> {
        for cell in self.cells.values() {
            collect_weak_processing_worklists(&cell.header, worklists)?;
        }
        Ok(())
    }

    pub fn process_gc_cycle(
        &mut self,
        is_marked: impl Fn(*const HeapObject) -> bool,
    ) -> GcResult<FinalizationSweepReport> {
        let mut worklists = WeakProcessingWorklists::default();
        self.collect_worklists(&mut worklists)?;
        let is_marked = &is_marked as &dyn Fn(*const HeapObject) -> bool;
        let mut context = FinalizationResolveContext {
            is_marked,
            enqueued: Vec::new(),
        };
        let stats = resolve_weak_processing(
            &mut worklists,
            &WeakProcessingHooks {
                context: ptr::from_mut(&mut context).cast(),
                is_marked: Some(FinalizationResolveContext::is_marked_callback),
                mark_value: None,
                enqueue_finalization: Some(
                    FinalizationResolveContext::enqueue_finalization_callback,
                ),
            },
        )?;
        let cleanup = if context.enqueued.is_empty() {
            WeakCleanupPublishReport::default()
        } else {
            self.scheduler.publish(context.enqueued.iter().copied())?
        };
        for entry in &context.enqueued {
            self.cells.remove(&entry.registration_id);
        }
        Ok(FinalizationSweepReport {
            stats,
            cleanup,
            enqueued: context.enqueued,
        })
    }
}

impl Drop for FinalizationRegistry {
    fn drop(&mut self) {
        let _ = self
            .scheduler
            .unregister_registry(ptr::from_ref(&self.object.header));
    }
}

struct FinalizationResolveContext<'a> {
    is_marked: &'a dyn Fn(*const HeapObject) -> bool,
    enqueued: Vec<FinalizationQueueEntry>,
}

impl FinalizationResolveContext<'_> {
    fn is_marked_callback(context: *mut c_void, object: *const HeapObject) -> bool {
        let context = unsafe { &*context.cast::<Self>() };
        (context.is_marked)(object)
    }

    fn enqueue_finalization_callback(context: *mut c_void, entry: &FinalizationQueueEntry) {
        let context = unsafe { &mut *context.cast::<Self>() };
        context.enqueued.push(*entry);
    }
}

pub struct WeakMap {
    object: Box<WeakMapObject>,
    keys: Vec<*const HeapObject>,
    values: Vec<Value>,
}

impl WeakMap {
    pub fn new() -> GcResult<Self> {
        let mut object = Box::new(WeakMapObject::default());
        set_object_type_metadata(&mut object.header, weak_map_type(), 0)?;
        Ok(Self {
            object,
            keys: Vec::new(),
            values: Vec::new(),
        })
    }

    pub fn header(&self) -> &HeapObject {
        &self.object.header
    }

    pub fn entry_count(&self) -> usize {
        self.keys.len()
    }

    pub fn insert(&mut self, key: *const HeapObject, value: Value) -> GcResult<Option<Value>> {
        if key.is_null() {
            return Err("weak map keys must not be null".into());
        }
        if let Some(index) = self.keys.iter().position(|candidate| *candidate == key) {
            return Ok(Some(std::mem::replace(&mut self.values[index], value)));
        }
        ensure_pair_capacity(self.keys.len() + 1)?;
        self.keys.push(key);
        self.values.push(value);
        self.sync_backing();
        Ok(None)
    }

    pub fn get(&self, key: *const HeapObject) -> Option<Value> {
        self.keys
            .iter()
            .position(|candidate| *candidate == key)
            .map(|index| self.values[index])
    }

    pub fn contains_key(&self, key: *const HeapObject) -> bool {
        self.get(key).is_some()
    }

    pub fn remove(&mut self, key: *const HeapObject) -> Option<Value> {
        let index = self.keys.iter().position(|candidate| *candidate == key)?;
        self.keys.remove(index);
        let value = self.values.remove(index);
        self.sync_backing();
        Some(value)
    }

    pub fn collect_worklists(&self, worklists: &mut WeakProcessingWorklists) -> GcResult<()> {
        collect_weak_processing_worklists(&self.object.header, worklists)
    }

    pub fn compact_dead_entries(
        &mut self,
        mut is_marked: impl FnMut(*const HeapObject) -> bool,
    ) -> usize {
        let mut removed = 0;
        let mut index = 0;
        while index < self.keys.len() {
            let key = self.keys[index];
            if key.is_null() || !is_marked(key) {
                self.keys.remove(index);
                self.values.remove(index);
                removed += 1;
            } else {
                index += 1;
            }
        }
        if removed != 0 {
            self.sync_backing();
        }
        removed
    }

    fn sync_backing(&mut self) {
        self.object.entry_count = self.keys.len() as u32;
        self.object.keys = if self.keys.is_empty() {
            ptr::null()
        } else {
            self.keys.as_ptr()
        };
        self.object.values = if self.values.is_empty() {
            ptr::null()
        } else {
            self.values.as_ptr()
        };
    }
}

pub struct WeakSet {
    object: Box<WeakSetObject>,
    keys: Vec<*const HeapObject>,
    values: Vec<Value>,
}

impl WeakSet {
    pub fn new() -> GcResult<Self> {
        let mut object = Box::new(WeakSetObject::default());
        set_object_type_metadata(&mut object.header, weak_set_type(), 0)?;
        Ok(Self {
            object,
            keys: Vec::new(),
            values: Vec::new(),
        })
    }

    pub fn header(&self) -> &HeapObject {
        &self.object.header
    }

    pub fn entry_count(&self) -> usize {
        self.keys.len()
    }

    pub fn insert(&mut self, key: *const HeapObject) -> GcResult<bool> {
        if key.is_null() {
            return Err("weak set keys must not be null".into());
        }
        if self.keys.contains(&key) {
            return Ok(false);
        }
        ensure_pair_capacity(self.keys.len() + 1)?;
        self.keys.push(key);
        self.values.push(NULL_VALUE);
        self.sync_backing();
        Ok(true)
    }

    pub fn contains(&self, key: *const HeapObject) -> bool {
        self.keys.contains(&key)
    }

    pub fn remove(&mut self, key: *const HeapObject) -> bool {
        let Some(index) = self.keys.iter().position(|candidate| *candidate == key) else {
            return false;
        };
        self.keys.remove(index);
        self.values.remove(index);
        self.sync_backing();
        true
    }

    pub fn collect_worklists(&self, worklists: &mut WeakProcessingWorklists) -> GcResult<()> {
        collect_weak_processing_worklists(&self.object.header, worklists)
    }

    pub fn compact_dead_entries(
        &mut self,
        mut is_marked: impl FnMut(*const HeapObject) -> bool,
    ) -> usize {
        let mut removed = 0;
        let mut index = 0;
        while index < self.keys.len() {
            let key = self.keys[index];
            if key.is_null() || !is_marked(key) {
                self.keys.remove(index);
                self.values.remove(index);
                removed += 1;
            } else {
                index += 1;
            }
        }
        if removed != 0 {
            self.sync_backing();
        }
        removed
    }

    fn sync_backing(&mut self) {
        self.object.entry_count = self.keys.len() as u32;
        self.object.keys = if self.keys.is_empty() {
            ptr::null()
        } else {
            self.keys.as_ptr()
        };
        self.object.values = if self.values.is_empty() {
            ptr::null()
        } else {
            self.values.as_ptr()
        };
    }
}
