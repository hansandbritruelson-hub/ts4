use std::collections::BTreeSet;
use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicPtr, Ordering};

pub type GcResult<T> = Result<T, String>;
pub type Value = u64;

pub const VALUE_TAG_MASK: Value = 0x7;
#[allow(dead_code)]
pub const SMI_TAG: Value = 0x1;
pub const IMMEDIATE_TAG: Value = 0x2;
pub const UNDEFINED_VALUE: Value = IMMEDIATE_TAG;
pub const NULL_VALUE: Value = 0xA;

pub fn is_heap_reference(value: Value) -> bool {
    value != 0 && (value & VALUE_TAG_MASK) == 0
}

pub fn encode_heap_object<T>(object: *const T) -> Value {
    object.cast::<c_void>() as usize as Value
}

pub fn decode_heap_reference(value: Value) -> *const c_void {
    value as usize as *const c_void
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectHeader {
    pub meta_word: usize,
    pub aux_word: usize,
}

pub type HeapObject = ObjectHeader;

pub const OBJECT_HEADER_FLAG_FORWARDED: usize = 1 << 0;
pub const OBJECT_HEADER_FLAG_HAS_SIDECAR: usize = 1 << 1;
pub const OBJECT_HEADER_FLAG_PINNED_HINT: usize = 1 << 2;
pub const OBJECT_HEADER_FLAG_RESERVED: usize = 1 << 3;
pub const OBJECT_HEADER_FLAG_MASK: usize = OBJECT_HEADER_FLAG_FORWARDED
    | OBJECT_HEADER_FLAG_HAS_SIDECAR
    | OBJECT_HEADER_FLAG_PINNED_HINT
    | OBJECT_HEADER_FLAG_RESERVED;

#[repr(C)]
#[derive(Debug, Default)]
pub struct ObjectSidecar {
    pub identity_hash: u32,
    pub flags: u16,
    pub reserved: u16,
    pub expando: AtomicPtr<HeapObject>,
    pub private_storage: AtomicPtr<HeapObject>,
    pub monitor: AtomicPtr<c_void>,
    pub gc_aux: AtomicPtr<c_void>,
    pub external_resources: AtomicPtr<c_void>,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TraceStrategy {
    Bitmap = 0,
    #[default]
    SlotTable = 1,
    CustomWalker = 2,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TraceSlotKind {
    #[default]
    TaggedValue = 0,
    HeapObjectPointer = 1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceBitmapWord {
    pub base_offset: u32,
    pub tagged_value_bits: u32,
    pub heap_pointer_bits: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceSlotDescriptor {
    pub byte_offset: u32,
    pub kind: TraceSlotKind,
    pub flags: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TracedEdge {
    pub owner: *const c_void,
    pub slot_address: *const c_void,
    pub byte_offset: u32,
    pub kind: TraceSlotKind,
    pub raw_bits: usize,
}

pub type TraceEdgeCallback = fn(*mut c_void, &TracedEdge) -> GcResult<()>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceVisitor {
    pub context: *mut c_void,
    pub visit_edge: Option<TraceEdgeCallback>,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeakEdgeKind {
    #[default]
    WeakSlot = 0,
    EphemeronKey = 1,
    EphemeronValue = 2,
    FinalizationTarget = 3,
    FinalizationHoldings = 4,
    WeakUnregisterToken = 5,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeakSlotKind {
    TaggedValue = 0,
    #[default]
    HeapObjectPointer = 1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeakEdgeDescriptor {
    pub byte_offset: u32,
    pub kind: WeakEdgeKind,
    pub pair_index: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TracedWeakEdge {
    pub owner: *const c_void,
    pub slot_address: *const c_void,
    pub byte_offset: u32,
    pub kind: WeakEdgeKind,
    pub slot_kind: WeakSlotKind,
    pub pair_index: u16,
    pub raw_bits: usize,
}

pub type WeakEdgeCallback = fn(*mut c_void, &TracedWeakEdge) -> GcResult<()>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WeakProcessVisitor {
    pub context: *mut c_void,
    pub visit_edge: Option<WeakEdgeCallback>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeakSlotWorkItem {
    pub owner: *const HeapObject,
    pub slot_address: *mut c_void,
    pub byte_offset: u32,
    pub slot_kind: WeakSlotKind,
    pub raw_bits: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EphemeronWorkItem {
    pub owner: *const HeapObject,
    pub pair_index: u16,
    pub key_slot_address: *mut c_void,
    pub key_byte_offset: u32,
    pub key: *const HeapObject,
    pub value_slot_address: *mut c_void,
    pub value_byte_offset: u32,
    pub value_raw_bits: usize,
    pub activated: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalizationWorkItem {
    pub owner: *const HeapObject,
    pub pair_index: u16,
    pub registry: *const HeapObject,
    pub registration_id: u64,
    pub target_slot_address: *mut c_void,
    pub target_byte_offset: u32,
    pub target: *const HeapObject,
    pub holdings_slot_address: *mut c_void,
    pub holdings_byte_offset: u32,
    pub holdings_raw_bits: usize,
    pub unregister_token_slot_address: *mut c_void,
    pub unregister_token_byte_offset: u32,
    pub unregister_token: *const HeapObject,
    pub enqueued: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalizationQueueEntry {
    pub owner: *const HeapObject,
    pub pair_index: u16,
    pub registry: *const HeapObject,
    pub registration_id: u64,
    pub holdings: Value,
}

unsafe impl Send for FinalizationQueueEntry {}
unsafe impl Sync for FinalizationQueueEntry {}

impl Default for FinalizationQueueEntry {
    fn default() -> Self {
        Self {
            owner: ptr::null(),
            pair_index: 0,
            registry: ptr::null(),
            registration_id: 0,
            holdings: UNDEFINED_VALUE,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeakProcessingWorklists {
    pub weak_slots: Vec<WeakSlotWorkItem>,
    pub ephemerons: Vec<EphemeronWorkItem>,
    pub finalizations: Vec<FinalizationWorkItem>,
}

pub type WeakIsMarkedCallback = fn(*mut c_void, *const HeapObject) -> bool;
pub type WeakMarkValueCallback = fn(*mut c_void, Value);
pub type WeakEnqueueFinalizationCallback = fn(*mut c_void, &FinalizationQueueEntry);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WeakProcessingHooks {
    pub context: *mut c_void,
    pub is_marked: Option<WeakIsMarkedCallback>,
    pub mark_value: Option<WeakMarkValueCallback>,
    pub enqueue_finalization: Option<WeakEnqueueFinalizationCallback>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeakProcessingStats {
    pub weak_slots_discovered: usize,
    pub weak_slots_cleared: usize,
    pub weak_slots_retained: usize,
    pub ephemeron_pairs_discovered: usize,
    pub ephemeron_fixpoint_passes: usize,
    pub ephemeron_pairs_activated: usize,
    pub finalization_entries_discovered: usize,
    pub finalization_entries_enqueued: usize,
    pub finalization_entries_retained: usize,
    pub unregister_tokens_cleared: usize,
}

pub const FIELD_TRACE_SLOT_NONE: u32 = u32::MAX;
pub const FIELD_TRACE_SLOT_CUSTOM_WALKER: u32 = u32::MAX - 1;

pub const FIELD_LAYOUT_FLAG_MUTABLE: u16 = 1 << 0;
pub const FIELD_LAYOUT_FLAG_PRIVATE: u16 = 1 << 1;
pub const FIELD_LAYOUT_FLAG_WEAK_EDGE: u16 = 1 << 2;

const SUPPORTED_FIELD_LAYOUT_FLAGS: u16 =
    FIELD_LAYOUT_FLAG_MUTABLE | FIELD_LAYOUT_FLAG_PRIVATE | FIELD_LAYOUT_FLAG_WEAK_EDGE;

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldStorageKind {
    TaggedValue = 0,
    HeapObjectPointer = 1,
    RawPointer = 2,
    InlineU32 = 3,
    InlineI32 = 4,
    #[default]
    InlineU64 = 5,
    InlineI64 = 6,
    InlineF64 = 7,
}

impl FieldStorageKind {
    pub const fn strong_trace_kind(self) -> Option<TraceSlotKind> {
        match self {
            Self::TaggedValue => Some(TraceSlotKind::TaggedValue),
            Self::HeapObjectPointer => Some(TraceSlotKind::HeapObjectPointer),
            Self::RawPointer
            | Self::InlineU32
            | Self::InlineI32
            | Self::InlineU64
            | Self::InlineI64
            | Self::InlineF64 => None,
        }
    }

    const fn weak_slot_kind(self) -> Option<WeakSlotKind> {
        match self {
            Self::TaggedValue => Some(WeakSlotKind::TaggedValue),
            Self::HeapObjectPointer => Some(WeakSlotKind::HeapObjectPointer),
            Self::RawPointer
            | Self::InlineU32
            | Self::InlineI32
            | Self::InlineU64
            | Self::InlineI64
            | Self::InlineF64 => None,
        }
    }

    const fn size_bytes(self) -> usize {
        match self {
            Self::TaggedValue => size_of::<Value>(),
            Self::HeapObjectPointer | Self::RawPointer => size_of::<usize>(),
            Self::InlineU32 | Self::InlineI32 => size_of::<u32>(),
            Self::InlineU64 | Self::InlineI64 | Self::InlineF64 => size_of::<u64>(),
        }
    }

    const fn align_bytes(self) -> usize {
        match self {
            Self::TaggedValue => align_of::<Value>(),
            Self::HeapObjectPointer | Self::RawPointer => align_of::<usize>(),
            Self::InlineU32 | Self::InlineI32 => align_of::<u32>(),
            Self::InlineU64 | Self::InlineI64 | Self::InlineF64 => align_of::<u64>(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldLayoutEntry {
    pub field_id: u32,
    pub byte_offset: u32,
    pub storage_kind: FieldStorageKind,
    pub flags: u16,
    pub trace_slot: u32,
    pub name_symbol_id: u32,
}

impl Default for FieldLayoutEntry {
    fn default() -> Self {
        Self {
            field_id: 0,
            byte_offset: 0,
            storage_kind: FieldStorageKind::InlineU64,
            flags: 0,
            trace_slot: FIELD_TRACE_SLOT_NONE,
            name_symbol_id: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldLayoutTable {
    pub entries: *const FieldLayoutEntry,
    pub entry_count: u32,
}

unsafe impl Sync for FieldLayoutTable {}

pub struct PrototypeDescriptor;
pub struct InterfaceTable;
pub struct ReflectionView;
pub struct AbiShapeDescriptor;

pub type TraceCustomWalker = fn(&HeapObject, &TypeMetadata, &TraceVisitor) -> GcResult<()>;
pub type WeakProcessCallback = fn(&HeapObject, &TypeMetadata, &WeakProcessVisitor) -> GcResult<()>;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TraceDescriptor {
    pub strategy: TraceStrategy,
    pub flags: u16,
    pub fixed_size: u32,
    pub bitmap_words: *const TraceBitmapWord,
    pub bitmap_word_count: u32,
    pub slots: *const TraceSlotDescriptor,
    pub slot_count: u32,
    pub custom_walker: Option<TraceCustomWalker>,
}

impl Default for TraceDescriptor {
    fn default() -> Self {
        Self {
            strategy: TraceStrategy::SlotTable,
            flags: 0,
            fixed_size: 0,
            bitmap_words: ptr::null(),
            bitmap_word_count: 0,
            slots: ptr::null(),
            slot_count: 0,
            custom_walker: None,
        }
    }
}

unsafe impl Sync for TraceDescriptor {}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WeakProcessingDescriptor {
    pub edges: *const WeakEdgeDescriptor,
    pub edge_count: u16,
    pub flags: u16,
    pub finalization_registry_offset: u32,
    pub finalization_registration_id_offset: u32,
    pub custom_processor: Option<WeakProcessCallback>,
}

impl Default for WeakProcessingDescriptor {
    fn default() -> Self {
        Self {
            edges: ptr::null(),
            edge_count: 0,
            flags: 0,
            finalization_registry_offset: 0,
            finalization_registration_id_offset: 0,
            custom_processor: None,
        }
    }
}

unsafe impl Sync for WeakProcessingDescriptor {}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TypeMetadata {
    pub type_id: u32,
    pub kind: u16,
    pub flags: u16,
    pub instance_size: u32,
    pub instance_align: u32,
    pub layout_version: u32,
    pub trace: *const TraceDescriptor,
    pub weak: *const WeakProcessingDescriptor,
    pub fields: *const FieldLayoutTable,
    pub prototype: *const PrototypeDescriptor,
    pub interfaces: *const InterfaceTable,
    pub reflection: *const ReflectionView,
    pub abi_shape: *const AbiShapeDescriptor,
    pub debug_name: Option<&'static str>,
}

unsafe impl Sync for TypeMetadata {}

fn debug_name_for(metadata: &TypeMetadata) -> &'static str {
    metadata.debug_name.unwrap_or("unknown-type")
}

fn trace_error(metadata: &TypeMetadata, message: &str) -> String {
    format!("{}: {message}", debug_name_for(metadata))
}

fn throw_trace_error<T>(metadata: &TypeMetadata, message: &str) -> GcResult<T> {
    Err(trace_error(metadata, message))
}

fn trace_descriptor(metadata: &TypeMetadata) -> GcResult<&TraceDescriptor> {
    if metadata.trace.is_null() {
        return throw_trace_error(metadata, "metadata does not publish a trace descriptor");
    }
    Ok(unsafe { &*metadata.trace })
}

fn weak_descriptor(metadata: &TypeMetadata) -> Option<&WeakProcessingDescriptor> {
    if metadata.weak.is_null() {
        None
    } else {
        Some(unsafe { &*metadata.weak })
    }
}

fn trace_bitmap_words(descriptor: &TraceDescriptor) -> &[TraceBitmapWord] {
    if descriptor.bitmap_word_count == 0 || descriptor.bitmap_words.is_null() {
        &[]
    } else {
        unsafe {
            slice::from_raw_parts(
                descriptor.bitmap_words,
                descriptor.bitmap_word_count as usize,
            )
        }
    }
}

fn trace_slots(descriptor: &TraceDescriptor) -> &[TraceSlotDescriptor] {
    if descriptor.slot_count == 0 || descriptor.slots.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(descriptor.slots, descriptor.slot_count as usize) }
    }
}

fn weak_edges(descriptor: &WeakProcessingDescriptor) -> &[WeakEdgeDescriptor] {
    if descriptor.edge_count == 0 || descriptor.edges.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(descriptor.edges, descriptor.edge_count as usize) }
    }
}

fn field_layout_table(metadata: &TypeMetadata) -> Option<&FieldLayoutTable> {
    if metadata.fields.is_null() {
        None
    } else {
        Some(unsafe { &*metadata.fields })
    }
}

fn field_layout_table_entries(table: &FieldLayoutTable) -> &[FieldLayoutEntry] {
    if table.entry_count == 0 || table.entries.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(table.entries, table.entry_count as usize) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TraceLayoutEntry {
    byte_offset: u32,
    kind: TraceSlotKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WeakLayoutEntry {
    byte_offset: u32,
    slot_kind: WeakSlotKind,
}

fn collect_trace_layout_entries(metadata: &TypeMetadata) -> GcResult<Vec<TraceLayoutEntry>> {
    let descriptor = trace_descriptor(metadata)?;
    let mut entries = Vec::new();
    match descriptor.strategy {
        TraceStrategy::Bitmap => {
            for word in trace_bitmap_words(descriptor) {
                let mut bits = word.tagged_value_bits | word.heap_pointer_bits;
                while bits != 0 {
                    let bit_index = bits.trailing_zeros();
                    let bit_mask = 1u32 << bit_index;
                    let kind = if (word.tagged_value_bits & bit_mask) != 0 {
                        TraceSlotKind::TaggedValue
                    } else {
                        TraceSlotKind::HeapObjectPointer
                    };
                    entries.push(TraceLayoutEntry {
                        byte_offset: word.base_offset + bit_index * size_of::<usize>() as u32,
                        kind,
                    });
                    bits &= bits - 1;
                }
            }
        }
        TraceStrategy::SlotTable => {
            entries.extend(trace_slots(descriptor).iter().map(|slot| TraceLayoutEntry {
                byte_offset: slot.byte_offset,
                kind: slot.kind,
            }));
        }
        TraceStrategy::CustomWalker => {}
    }
    Ok(entries)
}

fn collect_weak_layout_entries(metadata: &TypeMetadata) -> Vec<WeakLayoutEntry> {
    let Some(descriptor) = weak_descriptor(metadata) else {
        return Vec::new();
    };
    weak_edges(descriptor)
        .iter()
        .map(|edge| WeakLayoutEntry {
            byte_offset: edge.byte_offset,
            slot_kind: weak_slot_kind(edge.kind),
        })
        .collect()
}

fn descriptor_fixed_size(metadata: &TypeMetadata) -> GcResult<u32> {
    let descriptor = trace_descriptor(metadata)?;
    Ok(if descriptor.fixed_size != 0 {
        descriptor.fixed_size
    } else {
        metadata.instance_size
    })
}

fn weak_descriptor_fixed_size(metadata: &TypeMetadata) -> GcResult<u32> {
    descriptor_fixed_size(metadata)
}

unsafe fn load_field<T: Copy>(owner: *const c_void, byte_offset: u32) -> T {
    unsafe {
        owner
            .cast::<u8>()
            .add(byte_offset as usize)
            .cast::<T>()
            .read_unaligned()
    }
}

unsafe fn load_heap_object_field(owner: *const c_void, byte_offset: u32) -> *const HeapObject {
    unsafe { load_field::<usize>(owner, byte_offset) as *const HeapObject }
}

fn validate_common_metadata(metadata: &TypeMetadata) -> GcResult<()> {
    trace_descriptor(metadata)?;
    if metadata.instance_size < size_of::<ObjectHeader>() as u32 {
        return throw_trace_error(
            metadata,
            "instance size is smaller than the universal header",
        );
    }
    if metadata.instance_align == 0 || !metadata.instance_align.is_power_of_two() {
        return throw_trace_error(
            metadata,
            "instance alignment must be a non-zero power of two",
        );
    }

    let metadata_bits = ptr::from_ref(metadata) as usize;
    if (metadata_bits & OBJECT_HEADER_FLAG_MASK) != 0 {
        return throw_trace_error(
            metadata,
            "type metadata pointer does not leave low flag bits available",
        );
    }

    let fixed_size = descriptor_fixed_size(metadata)?;
    if fixed_size < size_of::<ObjectHeader>() as u32 {
        return throw_trace_error(
            metadata,
            "trace descriptor fixed size is smaller than the header",
        );
    }
    if fixed_size > metadata.instance_size {
        return throw_trace_error(
            metadata,
            "trace descriptor fixed size exceeds instance size",
        );
    }

    Ok(())
}

fn validate_bitmap_descriptor(metadata: &TypeMetadata) -> GcResult<()> {
    let descriptor = trace_descriptor(metadata)?;
    if descriptor.custom_walker.is_some() {
        return throw_trace_error(
            metadata,
            "bitmap descriptors may not also publish a custom walker",
        );
    }
    if descriptor.bitmap_word_count == 0 {
        if !descriptor.bitmap_words.is_null() {
            return throw_trace_error(
                metadata,
                "bitmap descriptors with zero words must not publish bitmap data",
            );
        }
        return Ok(());
    }
    if descriptor.bitmap_words.is_null() {
        return throw_trace_error(metadata, "bitmap descriptors must publish bitmap words");
    }

    let fixed_size = descriptor_fixed_size(metadata)? as u64;
    let mut previous_base_offset = 0;
    let mut have_previous = false;
    for word in trace_bitmap_words(descriptor) {
        if have_previous && word.base_offset <= previous_base_offset {
            return throw_trace_error(
                metadata,
                "bitmap word base offsets must be strictly increasing",
            );
        }
        if (word.base_offset as usize % align_of::<usize>()) != 0 {
            return throw_trace_error(
                metadata,
                "bitmap word bases must stay pointer-width aligned",
            );
        }
        if (word.tagged_value_bits & word.heap_pointer_bits) != 0 {
            return throw_trace_error(
                metadata,
                "bitmap words may not classify the same slot as both tagged and raw",
            );
        }

        let combined_bits = word.tagged_value_bits | word.heap_pointer_bits;
        if combined_bits == 0 {
            return throw_trace_error(
                metadata,
                "bitmap words must describe at least one traceable slot",
            );
        }

        let mut bits = combined_bits;
        while bits != 0 {
            let bit_index = bits.trailing_zeros() as u64;
            let slot_end = u64::from(word.base_offset)
                + bit_index * size_of::<usize>() as u64
                + size_of::<usize>() as u64;
            if slot_end > fixed_size {
                return throw_trace_error(
                    metadata,
                    "bitmap slot extends beyond the published fixed size",
                );
            }
            bits &= bits - 1;
        }

        previous_base_offset = word.base_offset;
        have_previous = true;
    }

    Ok(())
}

fn validate_slot_table_descriptor(metadata: &TypeMetadata) -> GcResult<()> {
    let descriptor = trace_descriptor(metadata)?;
    if descriptor.custom_walker.is_some() {
        return throw_trace_error(
            metadata,
            "slot-table descriptors may not also publish a custom walker",
        );
    }
    if descriptor.slot_count == 0 {
        if !descriptor.slots.is_null() {
            return throw_trace_error(
                metadata,
                "slot-table descriptors with zero slots must not publish slot data",
            );
        }
        return Ok(());
    }
    if descriptor.slots.is_null() {
        return throw_trace_error(metadata, "slot-table descriptors must publish slot data");
    }

    let fixed_size = descriptor_fixed_size(metadata)? as u64;
    let mut previous_offset = 0;
    let mut have_previous = false;
    for slot in trace_slots(descriptor) {
        if have_previous && slot.byte_offset <= previous_offset {
            return throw_trace_error(metadata, "slot-table offsets must be strictly increasing");
        }
        if (slot.byte_offset as usize % align_of::<usize>()) != 0 {
            return throw_trace_error(metadata, "trace slots must stay pointer-width aligned");
        }
        if u64::from(slot.byte_offset) + size_of::<usize>() as u64 > fixed_size {
            return throw_trace_error(
                metadata,
                "trace slot extends beyond the published fixed size",
            );
        }
        previous_offset = slot.byte_offset;
        have_previous = true;
    }

    Ok(())
}

fn validate_custom_walker_descriptor(metadata: &TypeMetadata) -> GcResult<()> {
    if trace_descriptor(metadata)?.custom_walker.is_none() {
        return throw_trace_error(
            metadata,
            "custom-walker descriptors must publish a walker callback",
        );
    }
    Ok(())
}

fn validate_field_layout_table(metadata: &TypeMetadata) -> GcResult<()> {
    let Some(table) = field_layout_table(metadata) else {
        return Ok(());
    };
    if table.entry_count == 0 {
        if !table.entries.is_null() {
            return throw_trace_error(
                metadata,
                "field-layout tables with zero entries must not publish entry storage",
            );
        }
        return Ok(());
    }
    if table.entries.is_null() {
        return throw_trace_error(metadata, "field-layout tables must publish entry storage");
    }

    let entries = field_layout_table_entries(table);
    if entries
        .iter()
        .any(|entry| (entry.flags & FIELD_LAYOUT_FLAG_WEAK_EDGE) != 0)
    {
        validate_weak_descriptor(metadata)?;
    }

    let fixed_size = descriptor_fixed_size(metadata)? as u64;
    let trace_strategy = trace_descriptor(metadata)?.strategy;
    let trace_layout = collect_trace_layout_entries(metadata)?;
    let weak_layout = collect_weak_layout_entries(metadata);
    let mut previous_offset = None;
    let mut seen_field_ids = BTreeSet::new();
    let mut seen_trace_slots = BTreeSet::new();

    for entry in entries {
        if (entry.flags & !SUPPORTED_FIELD_LAYOUT_FLAGS) != 0 {
            return throw_trace_error(metadata, "field-layout entries use unsupported flags");
        }
        if !seen_field_ids.insert(entry.field_id) {
            return throw_trace_error(metadata, "field-layout field IDs must be unique");
        }
        if let Some(previous_offset) = previous_offset {
            if entry.byte_offset <= previous_offset {
                return throw_trace_error(
                    metadata,
                    "field-layout offsets must be strictly increasing",
                );
            }
        }

        let alignment = entry.storage_kind.align_bytes();
        if alignment != 0 && (entry.byte_offset as usize % alignment) != 0 {
            return throw_trace_error(
                metadata,
                "field-layout entries must stay naturally aligned for their storage kind",
            );
        }
        if u64::from(entry.byte_offset) + entry.storage_kind.size_bytes() as u64 > fixed_size {
            return throw_trace_error(
                metadata,
                "field-layout entry extends beyond the published fixed object size",
            );
        }

        let expected_trace_kind = entry.storage_kind.strong_trace_kind();
        match entry.trace_slot {
            FIELD_TRACE_SLOT_NONE => {
                if expected_trace_kind.is_some() && (entry.flags & FIELD_LAYOUT_FLAG_WEAK_EDGE) == 0
                {
                    return throw_trace_error(
                        metadata,
                        "field-layout strong references must publish a trace-slot binding",
                    );
                }
            }
            FIELD_TRACE_SLOT_CUSTOM_WALKER => {
                if expected_trace_kind.is_none() {
                    return throw_trace_error(
                        metadata,
                        "field-layout scalars may not publish trace-slot bindings",
                    );
                }
                if trace_strategy != TraceStrategy::CustomWalker {
                    return throw_trace_error(
                        metadata,
                        "field-layout custom-walker bindings require a custom-walker descriptor",
                    );
                }
            }
            trace_slot => {
                let Some(expected_trace_kind) = expected_trace_kind else {
                    return throw_trace_error(
                        metadata,
                        "field-layout scalars may not publish trace-slot bindings",
                    );
                };
                let Some(layout_entry) = trace_layout.get(trace_slot as usize) else {
                    return throw_trace_error(
                        metadata,
                        "field-layout trace-slot bindings must stay within the published trace view",
                    );
                };
                if !seen_trace_slots.insert(trace_slot) {
                    return throw_trace_error(
                        metadata,
                        "field-layout trace-slot bindings must be unique",
                    );
                }
                if layout_entry.byte_offset != entry.byte_offset
                    || layout_entry.kind != expected_trace_kind
                {
                    return throw_trace_error(
                        metadata,
                        "field-layout trace slots must match the published trace descriptor",
                    );
                }
            }
        }

        if (entry.flags & FIELD_LAYOUT_FLAG_WEAK_EDGE) != 0 {
            let Some(expected_weak_kind) = entry.storage_kind.weak_slot_kind() else {
                return throw_trace_error(
                    metadata,
                    "field-layout weak edges must use heap-object or tagged-value storage",
                );
            };
            if !weak_layout.iter().any(|weak_entry| {
                weak_entry.byte_offset == entry.byte_offset
                    && weak_entry.slot_kind == expected_weak_kind
            }) {
                return throw_trace_error(
                    metadata,
                    "field-layout weak edges must match the published weak-processing descriptor",
                );
            }
        }

        previous_offset = Some(entry.byte_offset);
    }

    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
struct WeakPairState {
    saw_ephemeron_key: bool,
    saw_ephemeron_value: bool,
    saw_finalization_target: bool,
    saw_finalization_holdings: bool,
    saw_unregister_token: bool,
}

fn ensure_pair_state(pair_states: &mut Vec<WeakPairState>, pair_index: u16) {
    let needed = pair_index as usize + 1;
    if pair_states.len() < needed {
        pair_states.resize(needed, WeakPairState::default());
    }
}

fn weak_slot_kind(kind: WeakEdgeKind) -> WeakSlotKind {
    match kind {
        WeakEdgeKind::WeakSlot
        | WeakEdgeKind::EphemeronKey
        | WeakEdgeKind::FinalizationTarget
        | WeakEdgeKind::WeakUnregisterToken => WeakSlotKind::HeapObjectPointer,
        WeakEdgeKind::EphemeronValue | WeakEdgeKind::FinalizationHoldings => {
            WeakSlotKind::TaggedValue
        }
    }
}

fn tagged_value_from_bits(raw_bits: usize) -> Value {
    raw_bits as Value
}

fn weak_referent(slot_kind: WeakSlotKind, raw_bits: usize) -> *const HeapObject {
    match slot_kind {
        WeakSlotKind::HeapObjectPointer => raw_bits as *const HeapObject,
        WeakSlotKind::TaggedValue => {
            let value = tagged_value_from_bits(raw_bits);
            if !is_heap_reference(value) {
                ptr::null()
            } else {
                decode_heap_reference(value).cast::<HeapObject>()
            }
        }
    }
}

unsafe fn clear_weak_slot(slot_kind: WeakSlotKind, slot_address: *mut c_void) {
    match slot_kind {
        WeakSlotKind::HeapObjectPointer => {
            unsafe { slot_address.cast::<usize>().write_unaligned(0) };
        }
        WeakSlotKind::TaggedValue => {
            unsafe {
                slot_address
                    .cast::<Value>()
                    .write_unaligned(UNDEFINED_VALUE)
            };
        }
    }
}

fn throw_weak_collection_error<T>(metadata: &TypeMetadata, message: &str) -> GcResult<T> {
    Err(trace_error(metadata, message))
}

#[derive(Clone, Copy, Debug, Default)]
struct PendingEphemeronWorkItem {
    item: EphemeronWorkItem,
    saw_key: bool,
    saw_value: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct PendingFinalizationWorkItem {
    item: FinalizationWorkItem,
    saw_target: bool,
    saw_holdings: bool,
}

struct WeakWorklistCollectionState {
    metadata: *const TypeMetadata,
    worklists: *mut WeakProcessingWorklists,
    ephemerons: Vec<PendingEphemeronWorkItem>,
    finalizations: Vec<PendingFinalizationWorkItem>,
}

fn ensure_pending_ephemeron(
    state: &mut WeakWorklistCollectionState,
    pair_index: u16,
) -> &mut PendingEphemeronWorkItem {
    let needed = pair_index as usize + 1;
    if state.ephemerons.len() < needed {
        state
            .ephemerons
            .resize(needed, PendingEphemeronWorkItem::default());
    }
    let item = &mut state.ephemerons[pair_index as usize];
    item.item.pair_index = pair_index;
    item
}

fn ensure_pending_finalization(
    state: &mut WeakWorklistCollectionState,
    pair_index: u16,
) -> &mut PendingFinalizationWorkItem {
    let needed = pair_index as usize + 1;
    if state.finalizations.len() < needed {
        state
            .finalizations
            .resize(needed, PendingFinalizationWorkItem::default());
    }
    let item = &mut state.finalizations[pair_index as usize];
    item.item.pair_index = pair_index;
    item
}

fn populate_finalization_queue_metadata(
    metadata: &TypeMetadata,
    item: &mut FinalizationWorkItem,
) -> GcResult<()> {
    let descriptor = weak_descriptor(metadata).ok_or_else(|| {
        trace_error(
            metadata,
            "finalization queue metadata requires a weak-processing descriptor",
        )
    })?;
    if descriptor.finalization_registry_offset == 0
        || descriptor.finalization_registration_id_offset == 0
    {
        return throw_weak_collection_error(
            metadata,
            "finalization entries must publish queue metadata offsets",
        );
    }

    item.registry = unsafe {
        load_heap_object_field(
            item.owner.cast::<c_void>(),
            descriptor.finalization_registry_offset,
        )
    };
    item.registration_id = unsafe {
        load_field::<u64>(
            item.owner.cast::<c_void>(),
            descriptor.finalization_registration_id_offset,
        )
    };
    Ok(())
}

fn collect_weak_work_item(context: *mut c_void, edge: &TracedWeakEdge) -> GcResult<()> {
    let state = unsafe { &mut *context.cast::<WeakWorklistCollectionState>() };
    match edge.kind {
        WeakEdgeKind::WeakSlot => {
            unsafe { &mut *state.worklists }
                .weak_slots
                .push(WeakSlotWorkItem {
                    owner: edge.owner.cast::<HeapObject>(),
                    slot_address: edge.slot_address as *mut c_void,
                    byte_offset: edge.byte_offset,
                    slot_kind: edge.slot_kind,
                    raw_bits: edge.raw_bits,
                });
        }
        WeakEdgeKind::EphemeronKey => {
            let item = ensure_pending_ephemeron(state, edge.pair_index);
            item.item.owner = edge.owner.cast::<HeapObject>();
            item.item.key_slot_address = edge.slot_address as *mut c_void;
            item.item.key_byte_offset = edge.byte_offset;
            item.item.key = weak_referent(edge.slot_kind, edge.raw_bits);
            item.saw_key = true;
        }
        WeakEdgeKind::EphemeronValue => {
            let item = ensure_pending_ephemeron(state, edge.pair_index);
            item.item.owner = edge.owner.cast::<HeapObject>();
            item.item.value_slot_address = edge.slot_address as *mut c_void;
            item.item.value_byte_offset = edge.byte_offset;
            item.item.value_raw_bits = edge.raw_bits;
            item.saw_value = true;
        }
        WeakEdgeKind::FinalizationTarget => {
            let metadata = unsafe { &*state.metadata };
            let item = ensure_pending_finalization(state, edge.pair_index);
            item.item.owner = edge.owner.cast::<HeapObject>();
            populate_finalization_queue_metadata(metadata, &mut item.item)?;
            item.item.target_slot_address = edge.slot_address as *mut c_void;
            item.item.target_byte_offset = edge.byte_offset;
            item.item.target = weak_referent(edge.slot_kind, edge.raw_bits);
            item.saw_target = true;
        }
        WeakEdgeKind::FinalizationHoldings => {
            let metadata = unsafe { &*state.metadata };
            let item = ensure_pending_finalization(state, edge.pair_index);
            item.item.owner = edge.owner.cast::<HeapObject>();
            populate_finalization_queue_metadata(metadata, &mut item.item)?;
            item.item.holdings_slot_address = edge.slot_address as *mut c_void;
            item.item.holdings_byte_offset = edge.byte_offset;
            item.item.holdings_raw_bits = edge.raw_bits;
            item.saw_holdings = true;
        }
        WeakEdgeKind::WeakUnregisterToken => {
            let metadata = unsafe { &*state.metadata };
            let item = ensure_pending_finalization(state, edge.pair_index);
            item.item.owner = edge.owner.cast::<HeapObject>();
            populate_finalization_queue_metadata(metadata, &mut item.item)?;
            item.item.unregister_token_slot_address = edge.slot_address as *mut c_void;
            item.item.unregister_token_byte_offset = edge.byte_offset;
            item.item.unregister_token = weak_referent(edge.slot_kind, edge.raw_bits);
        }
    }
    Ok(())
}

fn finalize_pending_worklists(state: &mut WeakWorklistCollectionState) -> GcResult<()> {
    let metadata = unsafe { &*state.metadata };
    let worklists = unsafe { &mut *state.worklists };
    for ephemeron in &state.ephemerons {
        if !ephemeron.saw_key && !ephemeron.saw_value {
            continue;
        }
        if !ephemeron.saw_key || !ephemeron.saw_value {
            return throw_weak_collection_error(
                metadata,
                "custom weak processor produced an incomplete ephemeron pair",
            );
        }
        worklists.ephemerons.push(ephemeron.item);
    }

    for finalization in &state.finalizations {
        if !finalization.saw_target
            && !finalization.saw_holdings
            && finalization.item.unregister_token_slot_address.is_null()
        {
            continue;
        }
        if !finalization.saw_target || !finalization.saw_holdings {
            return throw_weak_collection_error(
                metadata,
                "custom weak processor produced an incomplete finalization entry",
            );
        }
        worklists.finalizations.push(finalization.item);
    }

    Ok(())
}

fn validate_weak_descriptor(metadata: &TypeMetadata) -> GcResult<()> {
    let Some(descriptor) = weak_descriptor(metadata) else {
        return Ok(());
    };

    validate_common_metadata(metadata)?;

    if descriptor.edge_count == 0 {
        if !descriptor.edges.is_null() {
            return throw_trace_error(
                metadata,
                "weak-processing descriptors with zero edges must not publish edge data",
            );
        }
        if descriptor.custom_processor.is_none() {
            return throw_trace_error(
                metadata,
                "weak-processing descriptors must publish edges or a custom processor",
            );
        }
        return Ok(());
    }
    if descriptor.edges.is_null() {
        return throw_trace_error(
            metadata,
            "weak-processing descriptors must publish edge data",
        );
    }

    let fixed_size = weak_descriptor_fixed_size(metadata)? as u64;
    let mut pair_states = Vec::new();
    let mut saw_finalization_pair = false;
    let mut previous_offset = 0;
    let mut have_previous = false;
    for edge in weak_edges(descriptor) {
        if have_previous && edge.byte_offset <= previous_offset {
            return throw_trace_error(
                metadata,
                "weak-processing offsets must be strictly increasing",
            );
        }
        if (edge.byte_offset as usize % align_of::<usize>()) != 0 {
            return throw_trace_error(
                metadata,
                "weak-processing slots must stay pointer-width aligned",
            );
        }
        if u64::from(edge.byte_offset) + size_of::<usize>() as u64 > fixed_size {
            return throw_trace_error(
                metadata,
                "weak-processing slot extends beyond the published fixed size",
            );
        }

        match edge.kind {
            WeakEdgeKind::WeakSlot => {
                if edge.pair_index != 0 {
                    return throw_trace_error(
                        metadata,
                        "ordinary weak slots must not use a non-zero pair index",
                    );
                }
            }
            WeakEdgeKind::EphemeronKey => {
                ensure_pair_state(&mut pair_states, edge.pair_index);
                let pair = &mut pair_states[edge.pair_index as usize];
                if pair.saw_ephemeron_key {
                    return throw_trace_error(
                        metadata,
                        "ephemeron pair publishes more than one key slot",
                    );
                }
                if pair.saw_finalization_target
                    || pair.saw_finalization_holdings
                    || pair.saw_unregister_token
                {
                    return throw_trace_error(
                        metadata,
                        "ephemeron and finalization edges must not share a pair index",
                    );
                }
                pair.saw_ephemeron_key = true;
            }
            WeakEdgeKind::EphemeronValue => {
                ensure_pair_state(&mut pair_states, edge.pair_index);
                let pair = &mut pair_states[edge.pair_index as usize];
                if pair.saw_ephemeron_value {
                    return throw_trace_error(
                        metadata,
                        "ephemeron pair publishes more than one value slot",
                    );
                }
                if pair.saw_finalization_target
                    || pair.saw_finalization_holdings
                    || pair.saw_unregister_token
                {
                    return throw_trace_error(
                        metadata,
                        "ephemeron and finalization edges must not share a pair index",
                    );
                }
                pair.saw_ephemeron_value = true;
            }
            WeakEdgeKind::FinalizationTarget => {
                saw_finalization_pair = true;
                ensure_pair_state(&mut pair_states, edge.pair_index);
                let pair = &mut pair_states[edge.pair_index as usize];
                if pair.saw_finalization_target {
                    return throw_trace_error(
                        metadata,
                        "finalization entry publishes more than one weak target slot",
                    );
                }
                if pair.saw_ephemeron_key || pair.saw_ephemeron_value {
                    return throw_trace_error(
                        metadata,
                        "ephemeron and finalization edges must not share a pair index",
                    );
                }
                pair.saw_finalization_target = true;
            }
            WeakEdgeKind::FinalizationHoldings => {
                saw_finalization_pair = true;
                ensure_pair_state(&mut pair_states, edge.pair_index);
                let pair = &mut pair_states[edge.pair_index as usize];
                if pair.saw_finalization_holdings {
                    return throw_trace_error(
                        metadata,
                        "finalization entry publishes more than one holdings slot",
                    );
                }
                if pair.saw_ephemeron_key || pair.saw_ephemeron_value {
                    return throw_trace_error(
                        metadata,
                        "ephemeron and finalization edges must not share a pair index",
                    );
                }
                pair.saw_finalization_holdings = true;
            }
            WeakEdgeKind::WeakUnregisterToken => {
                saw_finalization_pair = true;
                ensure_pair_state(&mut pair_states, edge.pair_index);
                let pair = &mut pair_states[edge.pair_index as usize];
                if pair.saw_unregister_token {
                    return throw_trace_error(
                        metadata,
                        "finalization entry publishes more than one unregister token",
                    );
                }
                if pair.saw_ephemeron_key || pair.saw_ephemeron_value {
                    return throw_trace_error(
                        metadata,
                        "ephemeron and finalization edges must not share a pair index",
                    );
                }
                pair.saw_unregister_token = true;
            }
        }

        previous_offset = edge.byte_offset;
        have_previous = true;
    }

    for pair in pair_states {
        if pair.saw_ephemeron_key != pair.saw_ephemeron_value {
            return throw_trace_error(
                metadata,
                "ephemeron pair must publish exactly one key and one value",
            );
        }
        if pair.saw_finalization_target != pair.saw_finalization_holdings {
            return throw_trace_error(
                metadata,
                "finalization entry must publish both target and holdings slots",
            );
        }
    }

    if saw_finalization_pair {
        if descriptor.finalization_registry_offset == 0
            || descriptor.finalization_registration_id_offset == 0
        {
            return throw_trace_error(
                metadata,
                "finalization entries must publish queue metadata offsets",
            );
        }
        if (descriptor.finalization_registry_offset as usize % align_of::<usize>()) != 0 {
            return throw_trace_error(
                metadata,
                "finalization registry slots must stay pointer-width aligned",
            );
        }
        if (descriptor.finalization_registration_id_offset as usize % align_of::<u64>()) != 0 {
            return throw_trace_error(
                metadata,
                "finalization registration IDs must stay u64-aligned",
            );
        }
        if u64::from(descriptor.finalization_registry_offset) + size_of::<usize>() as u64
            > fixed_size
        {
            return throw_trace_error(
                metadata,
                "finalization registry slot extends beyond the published fixed size",
            );
        }
        if u64::from(descriptor.finalization_registration_id_offset) + size_of::<u64>() as u64
            > fixed_size
        {
            return throw_trace_error(
                metadata,
                "finalization registration ID extends beyond the published fixed size",
            );
        }
    } else if descriptor.finalization_registry_offset != 0
        || descriptor.finalization_registration_id_offset != 0
    {
        return throw_trace_error(
            metadata,
            "finalization queue metadata offsets require finalization edges",
        );
    }

    Ok(())
}

fn process_table_weak_edges(
    object: &HeapObject,
    metadata: &TypeMetadata,
    visitor: &WeakProcessVisitor,
) -> GcResult<()> {
    let Some(descriptor) = weak_descriptor(metadata) else {
        return Ok(());
    };
    let base = ptr::from_ref(object).cast::<u8>();
    for edge in weak_edges(descriptor) {
        match weak_slot_kind(edge.kind) {
            WeakSlotKind::TaggedValue => {
                let value =
                    unsafe { load_field::<Value>(ptr::from_ref(object).cast(), edge.byte_offset) };
                process_weak_tagged_value_edge(
                    visitor,
                    ptr::from_ref(object).cast(),
                    unsafe { base.add(edge.byte_offset as usize) }.cast(),
                    edge.byte_offset,
                    edge.kind,
                    edge.pair_index,
                    value,
                )?;
            }
            WeakSlotKind::HeapObjectPointer => {
                let referent = unsafe {
                    load_heap_object_field(ptr::from_ref(object).cast(), edge.byte_offset)
                };
                process_weak_heap_object_edge(
                    visitor,
                    ptr::from_ref(object).cast(),
                    unsafe { base.add(edge.byte_offset as usize) }.cast(),
                    edge.byte_offset,
                    edge.kind,
                    edge.pair_index,
                    referent,
                )?;
            }
        }
    }
    Ok(())
}

fn trace_bitmap_slots(
    object: &HeapObject,
    metadata: &TypeMetadata,
    visitor: &TraceVisitor,
) -> GcResult<()> {
    let descriptor = trace_descriptor(metadata)?;
    let base = ptr::from_ref(object).cast::<u8>();
    for word in trace_bitmap_words(descriptor) {
        let mut tagged_bits = word.tagged_value_bits;
        while tagged_bits != 0 {
            let bit_index = tagged_bits.trailing_zeros();
            let byte_offset = word.base_offset + bit_index * size_of::<usize>() as u32;
            let value = unsafe { load_field::<Value>(ptr::from_ref(object).cast(), byte_offset) };
            trace_tagged_value_edge(
                visitor,
                ptr::from_ref(object).cast(),
                unsafe { base.add(byte_offset as usize) }.cast(),
                byte_offset,
                value,
            )?;
            tagged_bits &= tagged_bits - 1;
        }

        let mut heap_bits = word.heap_pointer_bits;
        while heap_bits != 0 {
            let bit_index = heap_bits.trailing_zeros();
            let byte_offset = word.base_offset + bit_index * size_of::<usize>() as u32;
            let referent =
                unsafe { load_heap_object_field(ptr::from_ref(object).cast(), byte_offset) };
            trace_heap_object_edge(
                visitor,
                ptr::from_ref(object).cast(),
                unsafe { base.add(byte_offset as usize) }.cast(),
                byte_offset,
                referent,
            )?;
            heap_bits &= heap_bits - 1;
        }
    }
    Ok(())
}

fn trace_slot_table_slots(
    object: &HeapObject,
    metadata: &TypeMetadata,
    visitor: &TraceVisitor,
) -> GcResult<()> {
    let descriptor = trace_descriptor(metadata)?;
    let base = ptr::from_ref(object).cast::<u8>();
    for slot in trace_slots(descriptor) {
        if slot.kind == TraceSlotKind::TaggedValue {
            let value =
                unsafe { load_field::<Value>(ptr::from_ref(object).cast(), slot.byte_offset) };
            trace_tagged_value_edge(
                visitor,
                ptr::from_ref(object).cast(),
                unsafe { base.add(slot.byte_offset as usize) }.cast(),
                slot.byte_offset,
                value,
            )?;
            continue;
        }

        let referent =
            unsafe { load_heap_object_field(ptr::from_ref(object).cast(), slot.byte_offset) };
        trace_heap_object_edge(
            visitor,
            ptr::from_ref(object).cast(),
            unsafe { base.add(slot.byte_offset as usize) }.cast(),
            slot.byte_offset,
            referent,
        )?;
    }
    Ok(())
}

pub fn object_type_metadata(object: &HeapObject) -> GcResult<&'static TypeMetadata> {
    let metadata = (object.meta_word & !OBJECT_HEADER_FLAG_MASK) as *const TypeMetadata;
    if metadata.is_null() {
        return Err("heap object header does not publish type metadata".into());
    }
    Ok(unsafe { &*metadata })
}

pub fn object_header_flags(object: &HeapObject) -> usize {
    object.meta_word & OBJECT_HEADER_FLAG_MASK
}

pub fn set_object_type_metadata(
    header: &mut ObjectHeader,
    metadata: &'static TypeMetadata,
    header_flags: usize,
) -> GcResult<()> {
    if (header_flags & !OBJECT_HEADER_FLAG_MASK) != 0 {
        return Err("object header flags use unsupported bits".into());
    }

    let metadata_bits = ptr::from_ref(metadata) as usize;
    if (metadata_bits & OBJECT_HEADER_FLAG_MASK) != 0 {
        return Err("type metadata pointer does not leave low header flag bits free".into());
    }

    header.meta_word = metadata_bits | header_flags;
    Ok(())
}

pub fn set_object_sidecar(header: &mut ObjectHeader, sidecar: *mut ObjectSidecar) {
    header.aux_word = sidecar as usize;
    if sidecar.is_null() {
        header.meta_word &= !OBJECT_HEADER_FLAG_HAS_SIDECAR;
    } else {
        header.meta_word |= OBJECT_HEADER_FLAG_HAS_SIDECAR;
    }
}

pub fn object_sidecar(object: &HeapObject) -> GcResult<*const ObjectSidecar> {
    if (object_header_flags(object) & OBJECT_HEADER_FLAG_HAS_SIDECAR) == 0 {
        return Ok(ptr::null());
    }
    if object.aux_word == 0 {
        return Err("heap object publishes HAS_SIDECAR without a sidecar pointer".into());
    }
    Ok(object.aux_word as *const ObjectSidecar)
}

pub fn validate_trace_descriptor(metadata: &TypeMetadata) -> GcResult<()> {
    validate_common_metadata(metadata)?;
    match trace_descriptor(metadata)?.strategy {
        TraceStrategy::Bitmap => validate_bitmap_descriptor(metadata),
        TraceStrategy::SlotTable => validate_slot_table_descriptor(metadata),
        TraceStrategy::CustomWalker => validate_custom_walker_descriptor(metadata),
    }?;
    validate_field_layout_table(metadata)
}

pub fn trace_object(object: &HeapObject, visitor: &TraceVisitor) -> GcResult<()> {
    if visitor.visit_edge.is_none() {
        return Err("trace visitor does not publish a visit_edge callback".into());
    }

    let metadata = object_type_metadata(object)?;
    validate_trace_descriptor(metadata)?;

    match trace_descriptor(metadata)?.strategy {
        TraceStrategy::Bitmap => trace_bitmap_slots(object, metadata, visitor),
        TraceStrategy::SlotTable => trace_slot_table_slots(object, metadata, visitor),
        TraceStrategy::CustomWalker => {
            trace_descriptor(metadata)?
                .custom_walker
                .expect("validated custom walker")(object, metadata, visitor)
        }
    }
}

pub fn validate_weak_processing_descriptor(metadata: &TypeMetadata) -> GcResult<()> {
    validate_weak_descriptor(metadata)?;
    validate_field_layout_table(metadata)
}

pub fn process_weak_edges(object: &HeapObject, visitor: &WeakProcessVisitor) -> GcResult<()> {
    if visitor.visit_edge.is_none() {
        return Err("weak-processing visitor does not publish a visit_edge callback".into());
    }

    let metadata = object_type_metadata(object)?;
    let Some(descriptor) = weak_descriptor(metadata) else {
        return Ok(());
    };

    validate_weak_processing_descriptor(metadata)?;
    process_table_weak_edges(object, metadata, visitor)?;
    if let Some(custom_processor) = descriptor.custom_processor {
        custom_processor(object, metadata, visitor)?;
    }
    Ok(())
}

pub fn collect_weak_processing_worklists(
    object: &HeapObject,
    worklists: &mut WeakProcessingWorklists,
) -> GcResult<()> {
    let metadata = object_type_metadata(object)?;
    if weak_descriptor(metadata).is_none() {
        return Ok(());
    }

    validate_weak_processing_descriptor(metadata)?;

    let mut state = WeakWorklistCollectionState {
        metadata: ptr::from_ref(metadata),
        worklists: ptr::from_mut(worklists),
        ephemerons: Vec::new(),
        finalizations: Vec::new(),
    };
    process_weak_edges(
        object,
        &WeakProcessVisitor {
            context: ptr::from_mut(&mut state).cast(),
            visit_edge: Some(collect_weak_work_item),
        },
    )?;
    finalize_pending_worklists(&mut state)
}

pub fn resolve_weak_processing(
    worklists: &mut WeakProcessingWorklists,
    hooks: &WeakProcessingHooks,
) -> GcResult<WeakProcessingStats> {
    let mut stats = WeakProcessingStats {
        weak_slots_discovered: worklists.weak_slots.len(),
        ephemeron_pairs_discovered: worklists.ephemerons.len(),
        finalization_entries_discovered: worklists.finalizations.len(),
        ..WeakProcessingStats::default()
    };

    if stats.weak_slots_discovered == 0
        && stats.ephemeron_pairs_discovered == 0
        && stats.finalization_entries_discovered == 0
    {
        return Ok(stats);
    }

    let is_marked = hooks
        .is_marked
        .ok_or_else(|| "weak-processing hooks do not publish an is_marked callback".to_string())?;
    let mark_value = if stats.ephemeron_pairs_discovered != 0 {
        Some(hooks.mark_value.ok_or_else(|| {
            "weak-processing hooks do not publish a mark_value callback".to_string()
        })?)
    } else {
        hooks.mark_value
    };

    if stats.ephemeron_pairs_discovered != 0 {
        let mark_value = mark_value.expect("validated mark_value hook");
        let mut activated_in_pass;
        loop {
            activated_in_pass = false;
            stats.ephemeron_fixpoint_passes += 1;
            for ephemeron in &mut worklists.ephemerons {
                if ephemeron.activated
                    || ephemeron.key.is_null()
                    || !is_marked(hooks.context, ephemeron.key)
                {
                    continue;
                }
                mark_value(
                    hooks.context,
                    tagged_value_from_bits(ephemeron.value_raw_bits),
                );
                ephemeron.activated = true;
                activated_in_pass = true;
                stats.ephemeron_pairs_activated += 1;
            }
            if !activated_in_pass {
                break;
            }
        }
    }

    for slot in &mut worklists.weak_slots {
        let referent = weak_referent(slot.slot_kind, slot.raw_bits);
        if referent.is_null() || is_marked(hooks.context, referent) {
            stats.weak_slots_retained += 1;
            continue;
        }
        unsafe { clear_weak_slot(slot.slot_kind, slot.slot_address) };
        slot.raw_bits = if slot.slot_kind == WeakSlotKind::TaggedValue {
            UNDEFINED_VALUE as usize
        } else {
            0
        };
        stats.weak_slots_cleared += 1;
    }

    let mut registry_ranks: Vec<(*const HeapObject, usize)> = Vec::new();
    let mut dead_finalizations = Vec::new();
    for (index, finalization) in worklists.finalizations.iter_mut().enumerate() {
        if !finalization.unregister_token.is_null()
            && !is_marked(hooks.context, finalization.unregister_token)
        {
            unsafe {
                clear_weak_slot(
                    WeakSlotKind::HeapObjectPointer,
                    finalization.unregister_token_slot_address,
                )
            };
            finalization.unregister_token = ptr::null();
            stats.unregister_tokens_cleared += 1;
        }

        if finalization.target.is_null() || is_marked(hooks.context, finalization.target) {
            stats.finalization_entries_retained += 1;
            continue;
        }
        if registry_ranks
            .iter()
            .all(|(registry, _)| *registry != finalization.registry)
        {
            let next_rank = registry_ranks.len();
            registry_ranks.push((finalization.registry, next_rank));
        }
        dead_finalizations.push(index);
    }

    if !dead_finalizations.is_empty() {
        let enqueue_finalization = hooks.enqueue_finalization.ok_or_else(|| {
            "weak-processing hooks do not publish an enqueue_finalization callback".to_string()
        })?;
        dead_finalizations.sort_by_key(|index| {
            let finalization = &worklists.finalizations[*index];
            let registry_rank = registry_ranks
                .iter()
                .find_map(|(registry, rank)| (*registry == finalization.registry).then_some(*rank))
                .expect("dead finalization registry must have a rank");
            (
                registry_rank,
                finalization.registration_id,
                finalization.pair_index,
            )
        });
        for index in dead_finalizations {
            let finalization = &mut worklists.finalizations[index];
            unsafe {
                clear_weak_slot(
                    WeakSlotKind::HeapObjectPointer,
                    finalization.target_slot_address,
                )
            };
            finalization.target = ptr::null();
            enqueue_finalization(
                hooks.context,
                &FinalizationQueueEntry {
                    owner: finalization.owner,
                    pair_index: finalization.pair_index,
                    registry: finalization.registry,
                    registration_id: finalization.registration_id,
                    holdings: tagged_value_from_bits(finalization.holdings_raw_bits),
                },
            );
            finalization.enqueued = true;
            stats.finalization_entries_enqueued += 1;
        }
    }

    Ok(stats)
}

pub fn trace_tagged_value_edge(
    visitor: &TraceVisitor,
    owner: *const c_void,
    slot_address: *const c_void,
    byte_offset: u32,
    value: Value,
) -> GcResult<()> {
    let Some(visit_edge) = visitor.visit_edge else {
        return Ok(());
    };
    if !is_heap_reference(value) {
        return Ok(());
    }

    visit_edge(
        visitor.context,
        &TracedEdge {
            owner,
            slot_address,
            byte_offset,
            kind: TraceSlotKind::TaggedValue,
            raw_bits: value as usize,
        },
    )
}

pub fn trace_heap_object_edge(
    visitor: &TraceVisitor,
    owner: *const c_void,
    slot_address: *const c_void,
    byte_offset: u32,
    referent: *const HeapObject,
) -> GcResult<()> {
    let Some(visit_edge) = visitor.visit_edge else {
        return Ok(());
    };
    if referent.is_null() {
        return Ok(());
    }

    visit_edge(
        visitor.context,
        &TracedEdge {
            owner,
            slot_address,
            byte_offset,
            kind: TraceSlotKind::HeapObjectPointer,
            raw_bits: referent as usize,
        },
    )
}

pub fn process_weak_tagged_value_edge(
    visitor: &WeakProcessVisitor,
    owner: *const c_void,
    slot_address: *const c_void,
    byte_offset: u32,
    kind: WeakEdgeKind,
    pair_index: u16,
    value: Value,
) -> GcResult<()> {
    let Some(visit_edge) = visitor.visit_edge else {
        return Ok(());
    };

    visit_edge(
        visitor.context,
        &TracedWeakEdge {
            owner,
            slot_address,
            byte_offset,
            kind,
            slot_kind: WeakSlotKind::TaggedValue,
            pair_index,
            raw_bits: value as usize,
        },
    )
}

pub fn process_weak_heap_object_edge(
    visitor: &WeakProcessVisitor,
    owner: *const c_void,
    slot_address: *const c_void,
    byte_offset: u32,
    kind: WeakEdgeKind,
    pair_index: u16,
    referent: *const HeapObject,
) -> GcResult<()> {
    let Some(visit_edge) = visitor.visit_edge else {
        return Ok(());
    };

    visit_edge(
        visitor.context,
        &TracedWeakEdge {
            owner,
            slot_address,
            byte_offset,
            kind,
            slot_kind: WeakSlotKind::HeapObjectPointer,
            pair_index,
            raw_bits: referent as usize,
        },
    )
}

pub fn trace_object_sidecar_edges(sidecar: &ObjectSidecar, visitor: &TraceVisitor) -> GcResult<()> {
    let expando = sidecar.expando.load(Ordering::Acquire) as *const HeapObject;
    let private_storage = sidecar.private_storage.load(Ordering::Acquire) as *const HeapObject;
    trace_heap_object_edge(
        visitor,
        ptr::from_ref(sidecar).cast(),
        ptr::from_ref(&sidecar.expando).cast(),
        std::mem::offset_of!(ObjectSidecar, expando) as u32,
        expando,
    )?;
    trace_heap_object_edge(
        visitor,
        ptr::from_ref(sidecar).cast(),
        ptr::from_ref(&sidecar.private_storage).cast(),
        std::mem::offset_of!(ObjectSidecar, private_storage) as u32,
        private_storage,
    )
}
