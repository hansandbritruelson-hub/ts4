use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::Ordering;

use ts4::runtime::gc::tracing_descriptor::{
    FIELD_LAYOUT_FLAG_WEAK_EDGE, FIELD_TRACE_SLOT_NONE, FieldLayoutEntry, FieldLayoutTable,
    FieldStorageKind, FinalizationQueueEntry, GcResult, HeapObject, NULL_VALUE,
    OBJECT_HEADER_FLAG_PINNED_HINT, ObjectHeader, ObjectSidecar, TraceBitmapWord,
    TraceDescriptor, TraceSlotDescriptor, TraceSlotKind, TraceStrategy, TraceVisitor,
    TracedEdge, TracedWeakEdge, TypeMetadata, UNDEFINED_VALUE, VALUE_TAG_MASK, Value,
    WeakEdgeDescriptor, WeakEdgeKind, WeakProcessVisitor, WeakProcessingDescriptor,
    WeakProcessingHooks, WeakProcessingWorklists, WeakSlotKind,
    collect_weak_processing_worklists, decode_heap_reference, encode_heap_object,
    object_header_flags, object_sidecar, object_type_metadata, process_weak_edges,
    process_weak_heap_object_edge, process_weak_tagged_value_edge, resolve_weak_processing,
    set_object_sidecar, set_object_type_metadata, trace_object, trace_object_sidecar_edges,
    trace_tagged_value_edge, validate_trace_descriptor, validate_weak_processing_descriptor,
};

#[repr(align(16))]
struct AlignedMetadata(TypeMetadata);

fn expect_error<T: std::fmt::Debug>(result: GcResult<T>, needle: &str) {
    let error = result.expect_err("expected an error");
    assert!(
        error.contains(needle),
        "expected error containing {needle:?}, got {error:?}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EdgeRecord {
    owner: *const c_void,
    slot_address: *const c_void,
    byte_offset: u32,
    kind: TraceSlotKind,
    raw_bits: usize,
}

impl EdgeRecord {
    fn target(self) -> *const HeapObject {
        self.raw_bits as *const HeapObject
    }
}

#[derive(Default)]
struct EdgeCollector {
    edges: Vec<EdgeRecord>,
}

impl EdgeCollector {
    fn visitor(&mut self) -> TraceVisitor {
        TraceVisitor {
            context: ptr::from_mut(self).cast(),
            visit_edge: Some(Self::record),
        }
    }

    fn record(context: *mut c_void, edge: &TracedEdge) -> GcResult<()> {
        let collector = unsafe { &mut *context.cast::<EdgeCollector>() };
        collector.edges.push(EdgeRecord {
            owner: edge.owner,
            slot_address: edge.slot_address,
            byte_offset: edge.byte_offset,
            kind: edge.kind,
            raw_bits: edge.raw_bits,
        });
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WeakEdgeRecord {
    owner: *const c_void,
    slot_address: *const c_void,
    byte_offset: u32,
    kind: WeakEdgeKind,
    slot_kind: WeakSlotKind,
    pair_index: u16,
    raw_bits: usize,
}

impl WeakEdgeRecord {
    fn target(self) -> *const HeapObject {
        self.raw_bits as *const HeapObject
    }
}

#[derive(Default)]
struct WeakEdgeCollector {
    edges: Vec<WeakEdgeRecord>,
}

impl WeakEdgeCollector {
    fn visitor(&mut self) -> WeakProcessVisitor {
        WeakProcessVisitor {
            context: ptr::from_mut(self).cast(),
            visit_edge: Some(Self::record),
        }
    }

    fn record(context: *mut c_void, edge: &TracedWeakEdge) -> GcResult<()> {
        let collector = unsafe { &mut *context.cast::<WeakEdgeCollector>() };
        collector.edges.push(WeakEdgeRecord {
            owner: edge.owner,
            slot_address: edge.slot_address,
            byte_offset: edge.byte_offset,
            kind: edge.kind,
            slot_kind: edge.slot_kind,
            pair_index: edge.pair_index,
            raw_bits: edge.raw_bits,
        });
        Ok(())
    }
}

#[repr(C, align(16))]
#[derive(Default)]
struct LeafObject {
    header: ObjectHeader,
}

#[repr(C, align(16))]
#[derive(Default)]
struct BitmapObject {
    header: ObjectHeader,
    tagged_child: Value,
    pointer_child: *const HeapObject,
    scalar: u64,
    maybe_immediate: Value,
}

#[repr(C, align(16))]
#[derive(Default)]
struct SlotTableObject {
    header: ObjectHeader,
    left_padding: u32,
    right_padding: u32,
    pointer_child: *const HeapObject,
    scalar: u64,
    tagged_child: Value,
}

#[repr(C, align(16))]
#[derive(Default)]
struct VariableTailObject {
    header: ObjectHeader,
    length: u32,
    reserved: u32,
    elements: [Value; 4],
}

#[repr(C, align(16))]
#[derive(Default)]
struct WeakRefCellObject {
    header: ObjectHeader,
    target: *const HeapObject,
    realm_id: u32,
    reserved: u32,
}

#[repr(C, align(16))]
#[derive(Default)]
struct EphemeronEntryObject {
    header: ObjectHeader,
    key: *const HeapObject,
    value: Value,
}

#[repr(C, align(16))]
#[derive(Default)]
struct FinalizationRegistryObject {
    header: ObjectHeader,
}

#[repr(C, align(16))]
#[derive(Default)]
struct FinalizationCellObject {
    header: ObjectHeader,
    target: *const HeapObject,
    holdings: Value,
    unregister_token: *const HeapObject,
    registry: *const HeapObject,
    registration_id: u64,
}

#[repr(C, align(16))]
#[derive(Default)]
struct DynamicEphemeronTableObject {
    header: ObjectHeader,
    entry_count: u32,
    reserved: u32,
    keys: [*const HeapObject; 2],
    values: [Value; 2],
}

#[derive(Default)]
struct MarkState {
    marked: Vec<*const HeapObject>,
    finalizations: Vec<FinalizationQueueEntry>,
}

impl MarkState {
    fn is_marked(&self, object: *const HeapObject) -> bool {
        !object.is_null() && self.marked.contains(&object)
    }

    fn mark_object(&mut self, object: *const HeapObject) {
        if object.is_null() || self.is_marked(object) {
            return;
        }

        self.marked.push(object);
        trace_object(
            unsafe { &*object },
            &TraceVisitor {
                context: ptr::from_mut(self).cast(),
                visit_edge: Some(Self::record_mark_edge),
            },
        )
        .expect("marking should not fail");
    }

    fn mark_value(&mut self, value: Value) {
        if value == 0 || (value & VALUE_TAG_MASK) != 0 {
            return;
        }
        self.mark_object(decode_heap_reference(value).cast::<HeapObject>());
    }

    fn record_mark_edge(context: *mut c_void, edge: &TracedEdge) -> GcResult<()> {
        let state = unsafe { &mut *context.cast::<MarkState>() };
        state.mark_object(edge.raw_bits as *const HeapObject);
        Ok(())
    }

    fn is_marked_callback(context: *mut c_void, object: *const HeapObject) -> bool {
        unsafe { &*context.cast::<MarkState>() }.is_marked(object)
    }

    fn mark_value_callback(context: *mut c_void, value: Value) {
        unsafe { &mut *context.cast::<MarkState>() }.mark_value(value);
    }

    fn enqueue_finalization_callback(context: *mut c_void, entry: &FinalizationQueueEntry) {
        let state = unsafe { &mut *context.cast::<MarkState>() };
        let cell = unsafe { &*(entry.owner as *const FinalizationCellObject) };
        assert!(
            cell.target.is_null(),
            "finalization enqueue should happen after target clearing"
        );
        state.finalizations.push(*entry);
    }
}

fn trace_variable_tail_object(
    object: &HeapObject,
    _: &TypeMetadata,
    visitor: &TraceVisitor,
) -> GcResult<()> {
    let vector = unsafe { &*(ptr::from_ref(object).cast::<VariableTailObject>()) };
    let sidecar = object_sidecar(object)?;
    if !sidecar.is_null() {
        trace_object_sidecar_edges(unsafe { &*sidecar }, visitor)?;
    }
    for index in 0..vector.length as usize {
        trace_tagged_value_edge(
            visitor,
            ptr::from_ref(vector).cast(),
            ptr::from_ref(&vector.elements[index]).cast(),
            (offset_of!(VariableTailObject, elements) + index * size_of::<Value>()) as u32,
            vector.elements[index],
        )?;
    }
    Ok(())
}

fn trace_dynamic_ephemeron_table_weak_edges(
    object: &HeapObject,
    _: &TypeMetadata,
    visitor: &WeakProcessVisitor,
) -> GcResult<()> {
    let table = unsafe { &*(ptr::from_ref(object).cast::<DynamicEphemeronTableObject>()) };
    for index in 0..table.entry_count as usize {
        let pair_index = (index + 1) as u16;
        process_weak_heap_object_edge(
            visitor,
            ptr::from_ref(table).cast(),
            ptr::from_ref(&table.keys[index]).cast(),
            (offset_of!(DynamicEphemeronTableObject, keys) + index * size_of::<*const HeapObject>())
                as u32,
            WeakEdgeKind::EphemeronKey,
            pair_index,
            table.keys[index],
        )?;
        process_weak_tagged_value_edge(
            visitor,
            ptr::from_ref(table).cast(),
            ptr::from_ref(&table.values[index]).cast(),
            (offset_of!(DynamicEphemeronTableObject, values) + index * size_of::<Value>()) as u32,
            WeakEdgeKind::EphemeronValue,
            pair_index,
            table.values[index],
        )?;
    }
    Ok(())
}

static LEAF_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<LeafObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: None,
};

static LEAF_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 1,
    kind: 0,
    flags: 0,
    instance_size: size_of::<LeafObject>() as u32,
    instance_align: std::mem::align_of::<LeafObject>() as u32,
    layout_version: 1,
    trace: &LEAF_TRACE_DESCRIPTOR,
    weak: ptr::null(),
    fields: ptr::null(),
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("LeafObject"),
});

static BITMAP_WORDS: [TraceBitmapWord; 1] = [TraceBitmapWord {
    base_offset: offset_of!(BitmapObject, tagged_child) as u32,
    tagged_value_bits: (1 << 0) | (1 << 3),
    heap_pointer_bits: 1 << 1,
}];

static BITMAP_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::Bitmap,
    flags: 0,
    fixed_size: size_of::<BitmapObject>() as u32,
    bitmap_words: BITMAP_WORDS.as_ptr(),
    bitmap_word_count: BITMAP_WORDS.len() as u32,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: None,
};

static BITMAP_FIELDS: [FieldLayoutEntry; 4] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(BitmapObject, tagged_child) as u32,
        storage_kind: FieldStorageKind::TaggedValue,
        flags: 0,
        trace_slot: 0,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(BitmapObject, pointer_child) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: 0,
        trace_slot: 1,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 3,
        byte_offset: offset_of!(BitmapObject, scalar) as u32,
        storage_kind: FieldStorageKind::InlineU64,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 4,
        byte_offset: offset_of!(BitmapObject, maybe_immediate) as u32,
        storage_kind: FieldStorageKind::TaggedValue,
        flags: 0,
        trace_slot: 2,
        name_symbol_id: 0,
    },
];

static BITMAP_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: BITMAP_FIELDS.as_ptr(),
    entry_count: BITMAP_FIELDS.len() as u32,
};

static BITMAP_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 2,
    kind: 0,
    flags: 0,
    instance_size: size_of::<BitmapObject>() as u32,
    instance_align: std::mem::align_of::<BitmapObject>() as u32,
    layout_version: 1,
    trace: &BITMAP_TRACE_DESCRIPTOR,
    weak: ptr::null(),
    fields: &BITMAP_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("BitmapObject"),
});

static SLOT_TABLE_SLOTS: [TraceSlotDescriptor; 2] = [
    TraceSlotDescriptor {
        byte_offset: offset_of!(SlotTableObject, pointer_child) as u32,
        kind: TraceSlotKind::HeapObjectPointer,
        flags: 0,
    },
    TraceSlotDescriptor {
        byte_offset: offset_of!(SlotTableObject, tagged_child) as u32,
        kind: TraceSlotKind::TaggedValue,
        flags: 0,
    },
];

static SLOT_TABLE_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<SlotTableObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: SLOT_TABLE_SLOTS.as_ptr(),
    slot_count: SLOT_TABLE_SLOTS.len() as u32,
    custom_walker: None,
};

static SLOT_TABLE_FIELDS: [FieldLayoutEntry; 3] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(SlotTableObject, pointer_child) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: 0,
        trace_slot: 0,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(SlotTableObject, scalar) as u32,
        storage_kind: FieldStorageKind::InlineU64,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 3,
        byte_offset: offset_of!(SlotTableObject, tagged_child) as u32,
        storage_kind: FieldStorageKind::TaggedValue,
        flags: 0,
        trace_slot: 1,
        name_symbol_id: 0,
    },
];

static SLOT_TABLE_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: SLOT_TABLE_FIELDS.as_ptr(),
    entry_count: SLOT_TABLE_FIELDS.len() as u32,
};

static SLOT_TABLE_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 3,
    kind: 0,
    flags: 0,
    instance_size: size_of::<SlotTableObject>() as u32,
    instance_align: std::mem::align_of::<SlotTableObject>() as u32,
    layout_version: 1,
    trace: &SLOT_TABLE_TRACE_DESCRIPTOR,
    weak: ptr::null(),
    fields: &SLOT_TABLE_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("SlotTableObject"),
});

static VARIABLE_TAIL_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::CustomWalker,
    flags: 0,
    fixed_size: offset_of!(VariableTailObject, elements) as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: Some(trace_variable_tail_object),
};

static VARIABLE_TAIL_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 4,
    kind: 0,
    flags: 0,
    instance_size: size_of::<VariableTailObject>() as u32,
    instance_align: std::mem::align_of::<VariableTailObject>() as u32,
    layout_version: 1,
    trace: &VARIABLE_TAIL_TRACE_DESCRIPTOR,
    weak: ptr::null(),
    fields: ptr::null(),
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("VariableTailObject"),
});

static WEAK_REF_CELL_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<WeakRefCellObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: None,
};

static WEAK_REF_EDGES: [WeakEdgeDescriptor; 1] = [WeakEdgeDescriptor {
    byte_offset: offset_of!(WeakRefCellObject, target) as u32,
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

static WEAK_REF_CELL_FIELDS: [FieldLayoutEntry; 2] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(WeakRefCellObject, target) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(WeakRefCellObject, realm_id) as u32,
        storage_kind: FieldStorageKind::InlineU32,
        flags: 0,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
];

static WEAK_REF_CELL_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: WEAK_REF_CELL_FIELDS.as_ptr(),
    entry_count: WEAK_REF_CELL_FIELDS.len() as u32,
};

static WEAK_REF_CELL_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 5,
    kind: 0,
    flags: 0,
    instance_size: size_of::<WeakRefCellObject>() as u32,
    instance_align: std::mem::align_of::<WeakRefCellObject>() as u32,
    layout_version: 1,
    trace: &WEAK_REF_CELL_TRACE_DESCRIPTOR,
    weak: &WEAK_REF_DESCRIPTOR,
    fields: &WEAK_REF_CELL_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("WeakRefCellObject"),
});

static EPHEMERON_ENTRY_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<EphemeronEntryObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: None,
};

static EPHEMERON_EDGES: [WeakEdgeDescriptor; 2] = [
    WeakEdgeDescriptor {
        byte_offset: offset_of!(EphemeronEntryObject, key) as u32,
        kind: WeakEdgeKind::EphemeronKey,
        pair_index: 7,
    },
    WeakEdgeDescriptor {
        byte_offset: offset_of!(EphemeronEntryObject, value) as u32,
        kind: WeakEdgeKind::EphemeronValue,
        pair_index: 7,
    },
];

static EPHEMERON_DESCRIPTOR: WeakProcessingDescriptor = WeakProcessingDescriptor {
    edges: EPHEMERON_EDGES.as_ptr(),
    edge_count: EPHEMERON_EDGES.len() as u16,
    flags: 0,
    finalization_registry_offset: 0,
    finalization_registration_id_offset: 0,
    custom_processor: None,
};

static EPHEMERON_ENTRY_FIELDS: [FieldLayoutEntry; 2] = [
    FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(EphemeronEntryObject, key) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
    FieldLayoutEntry {
        field_id: 2,
        byte_offset: offset_of!(EphemeronEntryObject, value) as u32,
        storage_kind: FieldStorageKind::TaggedValue,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: FIELD_TRACE_SLOT_NONE,
        name_symbol_id: 0,
    },
];

static EPHEMERON_ENTRY_FIELD_TABLE: FieldLayoutTable = FieldLayoutTable {
    entries: EPHEMERON_ENTRY_FIELDS.as_ptr(),
    entry_count: EPHEMERON_ENTRY_FIELDS.len() as u32,
};

static EPHEMERON_ENTRY_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 6,
    kind: 0,
    flags: 0,
    instance_size: size_of::<EphemeronEntryObject>() as u32,
    instance_align: std::mem::align_of::<EphemeronEntryObject>() as u32,
    layout_version: 1,
    trace: &EPHEMERON_ENTRY_TRACE_DESCRIPTOR,
    weak: &EPHEMERON_DESCRIPTOR,
    fields: &EPHEMERON_ENTRY_FIELD_TABLE,
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("EphemeronEntryObject"),
});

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
    strategy: TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<FinalizationCellObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: FINALIZATION_STRONG_SLOTS.as_ptr(),
    slot_count: FINALIZATION_STRONG_SLOTS.len() as u32,
    custom_walker: None,
};

static FINALIZATION_EDGES: [WeakEdgeDescriptor; 3] = [
    WeakEdgeDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, target) as u32,
        kind: WeakEdgeKind::FinalizationTarget,
        pair_index: 2,
    },
    WeakEdgeDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, holdings) as u32,
        kind: WeakEdgeKind::FinalizationHoldings,
        pair_index: 2,
    },
    WeakEdgeDescriptor {
        byte_offset: offset_of!(FinalizationCellObject, unregister_token) as u32,
        kind: WeakEdgeKind::WeakUnregisterToken,
        pair_index: 2,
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

static FINALIZATION_REGISTRY_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 7,
    kind: 0,
    flags: 0,
    instance_size: size_of::<FinalizationRegistryObject>() as u32,
    instance_align: std::mem::align_of::<FinalizationRegistryObject>() as u32,
    layout_version: 1,
    trace: &LEAF_TRACE_DESCRIPTOR,
    weak: ptr::null(),
    fields: ptr::null(),
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("FinalizationRegistryObject"),
});

static FINALIZATION_CELL_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 8,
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

static DYNAMIC_EPHEMERON_TRACE_DESCRIPTOR: TraceDescriptor = TraceDescriptor {
    strategy: TraceStrategy::SlotTable,
    flags: 0,
    fixed_size: size_of::<DynamicEphemeronTableObject>() as u32,
    bitmap_words: ptr::null(),
    bitmap_word_count: 0,
    slots: ptr::null(),
    slot_count: 0,
    custom_walker: None,
};

static DYNAMIC_EPHEMERON_DESCRIPTOR: WeakProcessingDescriptor = WeakProcessingDescriptor {
    edges: ptr::null(),
    edge_count: 0,
    flags: 0,
    finalization_registry_offset: 0,
    finalization_registration_id_offset: 0,
    custom_processor: Some(trace_dynamic_ephemeron_table_weak_edges),
};

static DYNAMIC_EPHEMERON_TYPE_STORAGE: AlignedMetadata = AlignedMetadata(TypeMetadata {
    type_id: 9,
    kind: 0,
    flags: 0,
    instance_size: size_of::<DynamicEphemeronTableObject>() as u32,
    instance_align: std::mem::align_of::<DynamicEphemeronTableObject>() as u32,
    layout_version: 1,
    trace: &DYNAMIC_EPHEMERON_TRACE_DESCRIPTOR,
    weak: &DYNAMIC_EPHEMERON_DESCRIPTOR,
    fields: ptr::null(),
    prototype: ptr::null(),
    interfaces: ptr::null(),
    reflection: ptr::null(),
    abi_shape: ptr::null(),
    debug_name: Some("DynamicEphemeronTableObject"),
});

fn leaf_type() -> &'static TypeMetadata {
    &LEAF_TYPE_STORAGE.0
}

fn bitmap_type() -> &'static TypeMetadata {
    &BITMAP_TYPE_STORAGE.0
}

fn slot_table_type() -> &'static TypeMetadata {
    &SLOT_TABLE_TYPE_STORAGE.0
}

fn variable_tail_type() -> &'static TypeMetadata {
    &VARIABLE_TAIL_TYPE_STORAGE.0
}

fn weak_ref_cell_type() -> &'static TypeMetadata {
    &WEAK_REF_CELL_TYPE_STORAGE.0
}

fn ephemeron_entry_type() -> &'static TypeMetadata {
    &EPHEMERON_ENTRY_TYPE_STORAGE.0
}

fn finalization_registry_type() -> &'static TypeMetadata {
    &FINALIZATION_REGISTRY_TYPE_STORAGE.0
}

fn finalization_cell_type() -> &'static TypeMetadata {
    &FINALIZATION_CELL_TYPE_STORAGE.0
}

fn dynamic_ephemeron_type() -> &'static TypeMetadata {
    &DYNAMIC_EPHEMERON_TYPE_STORAGE.0
}

#[test]
fn leaf_metadata_round_trip_and_empty_trace() -> Result<(), String> {
    let mut leaf = LeafObject::default();
    set_object_type_metadata(
        &mut leaf.header,
        leaf_type(),
        OBJECT_HEADER_FLAG_PINNED_HINT,
    )?;

    assert!(ptr::eq(object_type_metadata(&leaf.header)?, leaf_type()));
    assert_ne!(
        object_header_flags(&leaf.header) & OBJECT_HEADER_FLAG_PINNED_HINT,
        0
    );

    validate_trace_descriptor(leaf_type())?;

    let mut collector = EdgeCollector::default();
    trace_object(&leaf.header, &collector.visitor())?;
    assert!(collector.edges.is_empty());
    Ok(())
}

#[test]
fn bitmap_descriptor_traces_only_heap_edges() -> Result<(), String> {
    let mut tagged_target = LeafObject::default();
    let mut pointer_target = LeafObject::default();
    set_object_type_metadata(&mut tagged_target.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut pointer_target.header, leaf_type(), 0)?;

    let mut object = BitmapObject::default();
    set_object_type_metadata(&mut object.header, bitmap_type(), 0)?;
    object.tagged_child = encode_heap_object(ptr::from_mut(&mut tagged_target.header));
    object.pointer_child = ptr::from_mut(&mut pointer_target.header);
    object.scalar = 0xDEADBEEF;
    object.maybe_immediate = NULL_VALUE;

    let mut collector = EdgeCollector::default();
    trace_object(&object.header, &collector.visitor())?;

    assert_eq!(collector.edges.len(), 2);
    assert_eq!(
        collector.edges[0].owner,
        ptr::from_ref(&object.header).cast()
    );
    assert_eq!(
        collector.edges[0].byte_offset,
        offset_of!(BitmapObject, tagged_child) as u32
    );
    assert_eq!(collector.edges[0].kind, TraceSlotKind::TaggedValue);
    assert_eq!(
        collector.edges[0].target(),
        ptr::from_ref(&tagged_target.header)
    );
    assert_eq!(
        collector.edges[1].byte_offset,
        offset_of!(BitmapObject, pointer_child) as u32
    );
    assert_eq!(collector.edges[1].kind, TraceSlotKind::HeapObjectPointer);
    assert_eq!(
        collector.edges[1].target(),
        ptr::from_ref(&pointer_target.header)
    );
    Ok(())
}

#[test]
fn slot_table_descriptor_traces_sparse_layout() -> Result<(), String> {
    let mut left = LeafObject::default();
    let mut right = LeafObject::default();
    set_object_type_metadata(&mut left.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut right.header, leaf_type(), 0)?;

    let mut object = SlotTableObject::default();
    set_object_type_metadata(&mut object.header, slot_table_type(), 0)?;
    object.left_padding = 7;
    object.right_padding = 11;
    object.pointer_child = ptr::from_mut(&mut left.header);
    object.scalar = 0x1234;
    object.tagged_child = encode_heap_object(ptr::from_mut(&mut right.header));

    let mut collector = EdgeCollector::default();
    trace_object(&object.header, &collector.visitor())?;

    assert_eq!(collector.edges.len(), 2);
    assert_eq!(
        collector.edges[0].byte_offset,
        offset_of!(SlotTableObject, pointer_child) as u32
    );
    assert_eq!(collector.edges[0].target(), ptr::from_ref(&left.header));
    assert_eq!(
        collector.edges[1].byte_offset,
        offset_of!(SlotTableObject, tagged_child) as u32
    );
    assert_eq!(collector.edges[1].target(), ptr::from_ref(&right.header));
    Ok(())
}

#[test]
fn custom_walker_traces_variable_tail_and_sidecar_edges() -> Result<(), String> {
    let mut element0 = LeafObject::default();
    let mut element2 = LeafObject::default();
    let mut expando = LeafObject::default();
    let mut private_storage = LeafObject::default();
    set_object_type_metadata(&mut element0.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut element2.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut expando.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut private_storage.header, leaf_type(), 0)?;

    let mut sidecar = ObjectSidecar::default();
    sidecar
        .expando
        .store(ptr::from_mut(&mut expando.header), Ordering::Release);
    sidecar.private_storage.store(
        ptr::from_mut(&mut private_storage.header),
        Ordering::Release,
    );
    sidecar
        .monitor
        .store(0x1000usize as *mut c_void, Ordering::Release);
    sidecar
        .gc_aux
        .store(0x2000usize as *mut c_void, Ordering::Release);
    sidecar
        .external_resources
        .store(0x3000usize as *mut c_void, Ordering::Release);

    let mut object = VariableTailObject::default();
    set_object_type_metadata(&mut object.header, variable_tail_type(), 0)?;
    set_object_sidecar(&mut object.header, ptr::from_mut(&mut sidecar));
    object.length = 4;
    object.elements[0] = encode_heap_object(ptr::from_mut(&mut element0.header));
    object.elements[1] = NULL_VALUE;
    object.elements[2] = encode_heap_object(ptr::from_mut(&mut element2.header));
    object.elements[3] = 0;

    let mut collector = EdgeCollector::default();
    trace_object(&object.header, &collector.visitor())?;

    assert_eq!(collector.edges.len(), 4);
    assert_eq!(collector.edges[0].owner, ptr::from_ref(&sidecar).cast());
    assert_eq!(
        collector.edges[0].byte_offset,
        offset_of!(ObjectSidecar, expando) as u32
    );
    assert_eq!(collector.edges[0].target(), ptr::from_ref(&expando.header));
    assert_eq!(
        collector.edges[1].byte_offset,
        offset_of!(ObjectSidecar, private_storage) as u32
    );
    assert_eq!(
        collector.edges[1].target(),
        ptr::from_ref(&private_storage.header)
    );
    assert_eq!(collector.edges[2].owner, ptr::from_ref(&object).cast());
    assert_eq!(
        collector.edges[2].byte_offset,
        offset_of!(VariableTailObject, elements) as u32
    );
    assert_eq!(collector.edges[2].target(), ptr::from_ref(&element0.header));
    assert_eq!(
        collector.edges[3].byte_offset,
        (offset_of!(VariableTailObject, elements) + 2 * size_of::<Value>()) as u32
    );
    assert_eq!(collector.edges[3].target(), ptr::from_ref(&element2.header));
    Ok(())
}

#[test]
fn weak_descriptor_dispatch_reports_weak_slot() -> Result<(), String> {
    let mut target = LeafObject::default();
    set_object_type_metadata(&mut target.header, leaf_type(), 0)?;

    let mut object = WeakRefCellObject::default();
    set_object_type_metadata(&mut object.header, weak_ref_cell_type(), 0)?;
    object.target = ptr::from_mut(&mut target.header);
    object.realm_id = 42;

    validate_weak_processing_descriptor(weak_ref_cell_type())?;

    let mut collector = WeakEdgeCollector::default();
    process_weak_edges(&object.header, &collector.visitor())?;

    assert_eq!(collector.edges.len(), 1);
    assert_eq!(
        collector.edges[0].owner,
        ptr::from_ref(&object.header).cast()
    );
    assert_eq!(
        collector.edges[0].byte_offset,
        offset_of!(WeakRefCellObject, target) as u32
    );
    assert_eq!(collector.edges[0].kind, WeakEdgeKind::WeakSlot);
    assert_eq!(
        collector.edges[0].slot_kind,
        WeakSlotKind::HeapObjectPointer
    );
    assert_eq!(collector.edges[0].pair_index, 0);
    assert_eq!(collector.edges[0].target(), ptr::from_ref(&target.header));
    Ok(())
}

#[test]
fn weak_descriptor_dispatch_reports_ephemeron_pair() -> Result<(), String> {
    let mut key = LeafObject::default();
    let mut value = LeafObject::default();
    set_object_type_metadata(&mut key.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut value.header, leaf_type(), 0)?;

    let mut object = EphemeronEntryObject::default();
    set_object_type_metadata(&mut object.header, ephemeron_entry_type(), 0)?;
    object.key = ptr::from_mut(&mut key.header);
    object.value = encode_heap_object(ptr::from_mut(&mut value.header));

    validate_weak_processing_descriptor(ephemeron_entry_type())?;

    let mut collector = WeakEdgeCollector::default();
    process_weak_edges(&object.header, &collector.visitor())?;

    assert_eq!(collector.edges.len(), 2);
    assert_eq!(collector.edges[0].kind, WeakEdgeKind::EphemeronKey);
    assert_eq!(
        collector.edges[0].slot_kind,
        WeakSlotKind::HeapObjectPointer
    );
    assert_eq!(collector.edges[0].pair_index, 7);
    assert_eq!(collector.edges[0].target(), ptr::from_ref(&key.header));
    assert_eq!(collector.edges[1].kind, WeakEdgeKind::EphemeronValue);
    assert_eq!(collector.edges[1].slot_kind, WeakSlotKind::TaggedValue);
    assert_eq!(collector.edges[1].pair_index, 7);
    assert_eq!(
        collector.edges[1].raw_bits,
        encode_heap_object(ptr::from_mut(&mut value.header)) as usize
    );
    Ok(())
}

#[test]
fn finalization_descriptor_keeps_strong_and_weak_metadata_separate() -> Result<(), String> {
    let mut target = LeafObject::default();
    let mut holdings = LeafObject::default();
    let mut unregister_token = LeafObject::default();
    let mut registry = FinalizationRegistryObject::default();
    set_object_type_metadata(&mut target.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut unregister_token.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut registry.header, finalization_registry_type(), 0)?;

    let mut object = FinalizationCellObject::default();
    set_object_type_metadata(&mut object.header, finalization_cell_type(), 0)?;
    object.target = ptr::from_mut(&mut target.header);
    object.holdings = encode_heap_object(ptr::from_mut(&mut holdings.header));
    object.unregister_token = ptr::from_mut(&mut unregister_token.header);
    object.registry = ptr::from_mut(&mut registry.header);
    object.registration_id = 99;

    let mut strong_collector = EdgeCollector::default();
    trace_object(&object.header, &strong_collector.visitor())?;
    assert_eq!(strong_collector.edges.len(), 2);
    assert_eq!(
        strong_collector.edges[0].byte_offset,
        offset_of!(FinalizationCellObject, holdings) as u32
    );
    assert_eq!(
        strong_collector.edges[1].byte_offset,
        offset_of!(FinalizationCellObject, registry) as u32
    );

    validate_weak_processing_descriptor(finalization_cell_type())?;

    let mut weak_collector = WeakEdgeCollector::default();
    process_weak_edges(&object.header, &weak_collector.visitor())?;
    assert_eq!(weak_collector.edges.len(), 3);
    assert_eq!(
        weak_collector.edges[0].kind,
        WeakEdgeKind::FinalizationTarget
    );
    assert_eq!(
        weak_collector.edges[1].kind,
        WeakEdgeKind::FinalizationHoldings
    );
    assert_eq!(weak_collector.edges[1].slot_kind, WeakSlotKind::TaggedValue);
    assert_eq!(
        weak_collector.edges[2].kind,
        WeakEdgeKind::WeakUnregisterToken
    );
    assert_eq!(
        weak_collector.edges[0].pair_index,
        weak_collector.edges[1].pair_index
    );
    assert_eq!(
        weak_collector.edges[1].pair_index,
        weak_collector.edges[2].pair_index
    );
    Ok(())
}

#[test]
fn custom_weak_processor_dispatches_dynamic_ephemerons() -> Result<(), String> {
    let mut key0 = LeafObject::default();
    let mut key1 = LeafObject::default();
    let mut value1 = LeafObject::default();
    set_object_type_metadata(&mut key0.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut key1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut value1.header, leaf_type(), 0)?;

    let mut object = DynamicEphemeronTableObject::default();
    set_object_type_metadata(&mut object.header, dynamic_ephemeron_type(), 0)?;
    object.entry_count = 2;
    object.keys[0] = ptr::from_mut(&mut key0.header);
    object.values[0] = NULL_VALUE;
    object.keys[1] = ptr::from_mut(&mut key1.header);
    object.values[1] = encode_heap_object(ptr::from_mut(&mut value1.header));

    validate_weak_processing_descriptor(dynamic_ephemeron_type())?;

    let mut collector = WeakEdgeCollector::default();
    process_weak_edges(&object.header, &collector.visitor())?;

    assert_eq!(collector.edges.len(), 4);
    assert_eq!(collector.edges[0].kind, WeakEdgeKind::EphemeronKey);
    assert_eq!(collector.edges[1].kind, WeakEdgeKind::EphemeronValue);
    assert_eq!(collector.edges[0].pair_index, 1);
    assert_eq!(collector.edges[1].pair_index, 1);
    assert_eq!(collector.edges[2].pair_index, 2);
    assert_eq!(collector.edges[3].pair_index, 2);
    assert_eq!(
        collector.edges[3].raw_bits,
        encode_heap_object(ptr::from_mut(&mut value1.header)) as usize
    );
    Ok(())
}

#[test]
fn weak_processing_clears_dead_weak_slots_and_keeps_live_targets() -> Result<(), String> {
    let mut live_target = LeafObject::default();
    let mut dead_target = LeafObject::default();
    set_object_type_metadata(&mut live_target.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut dead_target.header, leaf_type(), 0)?;

    let mut live_ref = WeakRefCellObject::default();
    let mut dead_ref = WeakRefCellObject::default();
    set_object_type_metadata(&mut live_ref.header, weak_ref_cell_type(), 0)?;
    set_object_type_metadata(&mut dead_ref.header, weak_ref_cell_type(), 0)?;
    live_ref.target = ptr::from_mut(&mut live_target.header);
    dead_ref.target = ptr::from_mut(&mut dead_target.header);

    let mut worklists = WeakProcessingWorklists::default();
    collect_weak_processing_worklists(&live_ref.header, &mut worklists)?;
    collect_weak_processing_worklists(&dead_ref.header, &mut worklists)?;

    let mut mark_state = MarkState::default();
    mark_state.mark_object(ptr::from_ref(&live_target.header));
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_finalization_callback),
        },
    )?;

    assert_eq!(stats.weak_slots_discovered, 2);
    assert_eq!(stats.weak_slots_cleared, 1);
    assert_eq!(stats.weak_slots_retained, 1);
    assert_eq!(live_ref.target, ptr::from_ref(&live_target.header));
    assert!(dead_ref.target.is_null());
    Ok(())
}

#[test]
fn weak_processing_runs_ephemeron_fixed_point_to_closure() -> Result<(), String> {
    let mut key0 = LeafObject::default();
    let mut key1 = LeafObject::default();
    let mut result = LeafObject::default();
    let mut bridge = SlotTableObject::default();
    let mut table = DynamicEphemeronTableObject::default();
    set_object_type_metadata(&mut key0.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut key1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut result.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut bridge.header, slot_table_type(), 0)?;
    set_object_type_metadata(&mut table.header, dynamic_ephemeron_type(), 0)?;

    bridge.pointer_child = ptr::from_mut(&mut key1.header);
    bridge.scalar = 0;
    bridge.tagged_child = UNDEFINED_VALUE;

    table.entry_count = 2;
    table.keys[0] = ptr::from_mut(&mut key1.header);
    table.values[0] = encode_heap_object(ptr::from_mut(&mut result.header));
    table.keys[1] = ptr::from_mut(&mut key0.header);
    table.values[1] = encode_heap_object(ptr::from_mut(&mut bridge.header));

    let mut worklists = WeakProcessingWorklists::default();
    collect_weak_processing_worklists(&table.header, &mut worklists)?;

    let mut mark_state = MarkState::default();
    mark_state.mark_object(ptr::from_ref(&key0.header));
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_finalization_callback),
        },
    )?;

    assert_eq!(stats.ephemeron_pairs_discovered, 2);
    assert_eq!(stats.ephemeron_fixpoint_passes, 3);
    assert_eq!(stats.ephemeron_pairs_activated, 2);
    assert!(worklists.ephemerons[0].activated);
    assert!(worklists.ephemerons[1].activated);
    assert!(mark_state.is_marked(ptr::from_ref(&bridge.header)));
    assert!(mark_state.is_marked(ptr::from_ref(&key1.header)));
    assert!(mark_state.is_marked(ptr::from_ref(&result.header)));
    Ok(())
}

#[test]
fn weak_processing_enqueues_finalization_after_clearing_dead_target() -> Result<(), String> {
    let mut live_target = LeafObject::default();
    let mut dead_target = LeafObject::default();
    let mut live_token = LeafObject::default();
    let mut dead_token = LeafObject::default();
    let mut holdings0 = LeafObject::default();
    let mut holdings1 = LeafObject::default();
    let mut registry = FinalizationRegistryObject::default();
    let mut dead_cell = FinalizationCellObject::default();
    let mut live_cell = FinalizationCellObject::default();
    set_object_type_metadata(&mut live_target.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut dead_target.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut live_token.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut dead_token.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings0.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut registry.header, finalization_registry_type(), 0)?;
    set_object_type_metadata(&mut dead_cell.header, finalization_cell_type(), 0)?;
    set_object_type_metadata(&mut live_cell.header, finalization_cell_type(), 0)?;

    dead_cell.target = ptr::from_mut(&mut dead_target.header);
    dead_cell.holdings = encode_heap_object(ptr::from_mut(&mut holdings0.header));
    dead_cell.unregister_token = ptr::from_mut(&mut dead_token.header);
    dead_cell.registry = ptr::from_mut(&mut registry.header);
    dead_cell.registration_id = 7;

    live_cell.target = ptr::from_mut(&mut live_target.header);
    live_cell.holdings = encode_heap_object(ptr::from_mut(&mut holdings1.header));
    live_cell.unregister_token = ptr::from_mut(&mut live_token.header);
    live_cell.registry = ptr::from_mut(&mut registry.header);
    live_cell.registration_id = 8;

    let mut worklists = WeakProcessingWorklists::default();
    collect_weak_processing_worklists(&dead_cell.header, &mut worklists)?;
    collect_weak_processing_worklists(&live_cell.header, &mut worklists)?;

    let mut mark_state = MarkState::default();
    mark_state.mark_object(ptr::from_ref(&live_target.header));
    mark_state.mark_object(ptr::from_ref(&live_token.header));
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_finalization_callback),
        },
    )?;

    assert_eq!(stats.finalization_entries_discovered, 2);
    assert_eq!(stats.finalization_entries_enqueued, 1);
    assert_eq!(stats.finalization_entries_retained, 1);
    assert_eq!(stats.unregister_tokens_cleared, 1);
    assert!(dead_cell.target.is_null());
    assert!(dead_cell.unregister_token.is_null());
    assert_eq!(live_cell.target, ptr::from_ref(&live_target.header));
    assert_eq!(
        live_cell.unregister_token,
        ptr::from_ref(&live_token.header)
    );
    assert_eq!(mark_state.finalizations.len(), 1);
    assert_eq!(
        mark_state.finalizations[0].owner,
        ptr::from_ref(&dead_cell.header)
    );
    assert_eq!(
        mark_state.finalizations[0].registry,
        ptr::from_ref(&registry.header)
    );
    assert_eq!(mark_state.finalizations[0].registration_id, 7);
    assert_eq!(
        mark_state.finalizations[0].holdings,
        encode_heap_object(ptr::from_mut(&mut holdings0.header))
    );
    Ok(())
}

#[test]
fn weak_processing_orders_finalization_queue_per_registry_registration_id() -> Result<(), String> {
    let mut registry_a = FinalizationRegistryObject::default();
    let mut registry_b = FinalizationRegistryObject::default();
    let mut target_a1 = LeafObject::default();
    let mut target_a2 = LeafObject::default();
    let mut target_b1 = LeafObject::default();
    let mut target_b2 = LeafObject::default();
    let mut holdings_a1 = LeafObject::default();
    let mut holdings_a2 = LeafObject::default();
    let mut holdings_b1 = LeafObject::default();
    let mut holdings_b2 = LeafObject::default();
    let mut cell_a2 = FinalizationCellObject::default();
    let mut cell_b2 = FinalizationCellObject::default();
    let mut cell_a1 = FinalizationCellObject::default();
    let mut cell_b1 = FinalizationCellObject::default();
    set_object_type_metadata(&mut registry_a.header, finalization_registry_type(), 0)?;
    set_object_type_metadata(&mut registry_b.header, finalization_registry_type(), 0)?;
    set_object_type_metadata(&mut target_a1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut target_a2.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut target_b1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut target_b2.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings_a1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings_a2.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings_b1.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut holdings_b2.header, leaf_type(), 0)?;
    set_object_type_metadata(&mut cell_a2.header, finalization_cell_type(), 0)?;
    set_object_type_metadata(&mut cell_b2.header, finalization_cell_type(), 0)?;
    set_object_type_metadata(&mut cell_a1.header, finalization_cell_type(), 0)?;
    set_object_type_metadata(&mut cell_b1.header, finalization_cell_type(), 0)?;

    cell_a2.target = ptr::from_mut(&mut target_a2.header);
    cell_a2.holdings = encode_heap_object(ptr::from_mut(&mut holdings_a2.header));
    cell_a2.registry = ptr::from_mut(&mut registry_a.header);
    cell_a2.registration_id = 20;

    cell_b2.target = ptr::from_mut(&mut target_b2.header);
    cell_b2.holdings = encode_heap_object(ptr::from_mut(&mut holdings_b2.header));
    cell_b2.registry = ptr::from_mut(&mut registry_b.header);
    cell_b2.registration_id = 9;

    cell_a1.target = ptr::from_mut(&mut target_a1.header);
    cell_a1.holdings = encode_heap_object(ptr::from_mut(&mut holdings_a1.header));
    cell_a1.registry = ptr::from_mut(&mut registry_a.header);
    cell_a1.registration_id = 10;

    cell_b1.target = ptr::from_mut(&mut target_b1.header);
    cell_b1.holdings = encode_heap_object(ptr::from_mut(&mut holdings_b1.header));
    cell_b1.registry = ptr::from_mut(&mut registry_b.header);
    cell_b1.registration_id = 2;

    let mut worklists = WeakProcessingWorklists::default();
    collect_weak_processing_worklists(&cell_a2.header, &mut worklists)?;
    collect_weak_processing_worklists(&cell_b2.header, &mut worklists)?;
    collect_weak_processing_worklists(&cell_a1.header, &mut worklists)?;
    collect_weak_processing_worklists(&cell_b1.header, &mut worklists)?;

    let mut mark_state = MarkState::default();
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_finalization_callback),
        },
    )?;

    assert_eq!(stats.finalization_entries_discovered, 4);
    assert_eq!(stats.finalization_entries_enqueued, 4);
    assert_eq!(mark_state.finalizations.len(), 4);
    assert_eq!(
        mark_state
            .finalizations
            .iter()
            .map(|entry| (entry.registry, entry.registration_id, entry.holdings))
            .collect::<Vec<_>>(),
        vec![
            (
                ptr::from_ref(&registry_a.header),
                10,
                encode_heap_object(ptr::from_mut(&mut holdings_a1.header)),
            ),
            (
                ptr::from_ref(&registry_a.header),
                20,
                encode_heap_object(ptr::from_mut(&mut holdings_a2.header)),
            ),
            (
                ptr::from_ref(&registry_b.header),
                2,
                encode_heap_object(ptr::from_mut(&mut holdings_b1.header)),
            ),
            (
                ptr::from_ref(&registry_b.header),
                9,
                encode_heap_object(ptr::from_mut(&mut holdings_b2.header)),
            ),
        ]
    );
    assert!(cell_a2.target.is_null());
    assert!(cell_b2.target.is_null());
    assert!(cell_a1.target.is_null());
    assert!(cell_b1.target.is_null());
    Ok(())
}

#[test]
fn validation_rejects_overlapping_bitmap_bits() {
    let bad_words = [TraceBitmapWord {
        base_offset: offset_of!(BitmapObject, tagged_child) as u32,
        tagged_value_bits: 1 << 0,
        heap_pointer_bits: 1 << 0,
    }];
    let bad_descriptor = TraceDescriptor {
        strategy: TraceStrategy::Bitmap,
        flags: 0,
        fixed_size: size_of::<BitmapObject>() as u32,
        bitmap_words: bad_words.as_ptr(),
        bitmap_word_count: bad_words.len() as u32,
        slots: ptr::null(),
        slot_count: 0,
        custom_walker: None,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 5,
        kind: 0,
        flags: 0,
        instance_size: size_of::<BitmapObject>() as u32,
        instance_align: std::mem::align_of::<BitmapObject>() as u32,
        layout_version: 1,
        trace: &bad_descriptor,
        weak: ptr::null(),
        fields: ptr::null(),
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("BadBitmapObject"),
    });

    expect_error(
        validate_trace_descriptor(&bad_type.0),
        "same slot as both tagged and raw",
    );
}

#[test]
fn validation_rejects_out_of_bounds_slot() {
    let bad_slots = [TraceSlotDescriptor {
        byte_offset: size_of::<SlotTableObject>() as u32,
        kind: TraceSlotKind::TaggedValue,
        flags: 0,
    }];
    let bad_descriptor = TraceDescriptor {
        strategy: TraceStrategy::SlotTable,
        flags: 0,
        fixed_size: size_of::<SlotTableObject>() as u32,
        bitmap_words: ptr::null(),
        bitmap_word_count: 0,
        slots: bad_slots.as_ptr(),
        slot_count: bad_slots.len() as u32,
        custom_walker: None,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 6,
        kind: 0,
        flags: 0,
        instance_size: size_of::<SlotTableObject>() as u32,
        instance_align: std::mem::align_of::<SlotTableObject>() as u32,
        layout_version: 1,
        trace: &bad_descriptor,
        weak: ptr::null(),
        fields: ptr::null(),
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("BadSlotTableObject"),
    });

    expect_error(
        validate_trace_descriptor(&bad_type.0),
        "extends beyond the published fixed size",
    );
}

#[test]
fn validation_rejects_field_layout_trace_slot_mismatches() {
    let bad_fields = [FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(SlotTableObject, tagged_child) as u32,
        storage_kind: FieldStorageKind::TaggedValue,
        flags: 0,
        trace_slot: 0,
        name_symbol_id: 0,
    }];
    let bad_field_table = FieldLayoutTable {
        entries: bad_fields.as_ptr(),
        entry_count: bad_fields.len() as u32,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 60,
        kind: 0,
        flags: 0,
        instance_size: size_of::<SlotTableObject>() as u32,
        instance_align: std::mem::align_of::<SlotTableObject>() as u32,
        layout_version: 1,
        trace: &SLOT_TABLE_TRACE_DESCRIPTOR,
        weak: ptr::null(),
        fields: &bad_field_table,
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("BadFieldLayoutTraceSlotObject"),
    });

    expect_error(
        validate_trace_descriptor(&bad_type.0),
        "field-layout trace slots must match the published trace descriptor",
    );
}

#[test]
fn validation_rejects_incomplete_ephemeron_pair() {
    let bad_edges = [WeakEdgeDescriptor {
        byte_offset: offset_of!(EphemeronEntryObject, key) as u32,
        kind: WeakEdgeKind::EphemeronKey,
        pair_index: 4,
    }];
    let bad_descriptor = WeakProcessingDescriptor {
        edges: bad_edges.as_ptr(),
        edge_count: bad_edges.len() as u16,
        flags: 0,
        finalization_registry_offset: 0,
        finalization_registration_id_offset: 0,
        custom_processor: None,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 10,
        kind: 0,
        flags: 0,
        instance_size: size_of::<EphemeronEntryObject>() as u32,
        instance_align: std::mem::align_of::<EphemeronEntryObject>() as u32,
        layout_version: 1,
        trace: &EPHEMERON_ENTRY_TRACE_DESCRIPTOR,
        weak: &bad_descriptor,
        fields: ptr::null(),
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("BadEphemeronEntryObject"),
    });

    expect_error(
        validate_weak_processing_descriptor(&bad_type.0),
        "ephemeron pair must publish exactly one key and one value",
    );
}

#[test]
fn validation_rejects_incomplete_finalization_entry() {
    let bad_edges = [
        WeakEdgeDescriptor {
            byte_offset: offset_of!(FinalizationCellObject, target) as u32,
            kind: WeakEdgeKind::FinalizationTarget,
            pair_index: 3,
        },
        WeakEdgeDescriptor {
            byte_offset: offset_of!(FinalizationCellObject, unregister_token) as u32,
            kind: WeakEdgeKind::WeakUnregisterToken,
            pair_index: 3,
        },
    ];
    let bad_descriptor = WeakProcessingDescriptor {
        edges: bad_edges.as_ptr(),
        edge_count: bad_edges.len() as u16,
        flags: 0,
        finalization_registry_offset: 0,
        finalization_registration_id_offset: 0,
        custom_processor: None,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 11,
        kind: 0,
        flags: 0,
        instance_size: size_of::<FinalizationCellObject>() as u32,
        instance_align: std::mem::align_of::<FinalizationCellObject>() as u32,
        layout_version: 1,
        trace: &FINALIZATION_CELL_TRACE_DESCRIPTOR,
        weak: &bad_descriptor,
        fields: ptr::null(),
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("BadFinalizationCellObject"),
    });

    expect_error(
        validate_weak_processing_descriptor(&bad_type.0),
        "finalization entry must publish both target and holdings slots",
    );
}

#[test]
fn validation_rejects_finalization_descriptor_without_queue_metadata_offsets() {
    let bad_descriptor = WeakProcessingDescriptor {
        edges: FINALIZATION_EDGES.as_ptr(),
        edge_count: FINALIZATION_EDGES.len() as u16,
        flags: 0,
        finalization_registry_offset: 0,
        finalization_registration_id_offset: 0,
        custom_processor: None,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 12,
        kind: 0,
        flags: 0,
        instance_size: size_of::<FinalizationCellObject>() as u32,
        instance_align: std::mem::align_of::<FinalizationCellObject>() as u32,
        layout_version: 1,
        trace: &FINALIZATION_CELL_TRACE_DESCRIPTOR,
        weak: &bad_descriptor,
        fields: ptr::null(),
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("MissingFinalizationQueueMetadataObject"),
    });

    expect_error(
        validate_weak_processing_descriptor(&bad_type.0),
        "must publish queue metadata offsets",
    );
}

#[test]
fn validation_rejects_field_layout_weak_edge_mismatches() {
    let bad_fields = [FieldLayoutEntry {
        field_id: 1,
        byte_offset: offset_of!(FinalizationCellObject, registry) as u32,
        storage_kind: FieldStorageKind::HeapObjectPointer,
        flags: FIELD_LAYOUT_FLAG_WEAK_EDGE,
        trace_slot: 1,
        name_symbol_id: 0,
    }];
    let bad_field_table = FieldLayoutTable {
        entries: bad_fields.as_ptr(),
        entry_count: bad_fields.len() as u32,
    };
    let bad_type = AlignedMetadata(TypeMetadata {
        type_id: 61,
        kind: 0,
        flags: 0,
        instance_size: size_of::<FinalizationCellObject>() as u32,
        instance_align: std::mem::align_of::<FinalizationCellObject>() as u32,
        layout_version: 1,
        trace: &FINALIZATION_CELL_TRACE_DESCRIPTOR,
        weak: &FINALIZATION_DESCRIPTOR,
        fields: &bad_field_table,
        prototype: ptr::null(),
        interfaces: ptr::null(),
        reflection: ptr::null(),
        abi_shape: ptr::null(),
        debug_name: Some("BadFieldLayoutWeakEdgeObject"),
    });

    expect_error(
        validate_trace_descriptor(&bad_type.0),
        "field-layout weak edges must match the published weak-processing descriptor",
    );
}
