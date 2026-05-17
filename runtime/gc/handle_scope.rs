use std::cell::RefCell;
use std::cmp::max;
use std::fmt;
use std::ops::{BitOr, BitOrAssign};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use super::write_barrier::WriteBarrierSet;

pub type Value = u64;
pub type ThreadHandle = Rc<RefCell<RuntimeThreadState>>;

pub const VALUE_TAG_MASK: Value = 0x7;
pub const SMI_TAG: Value = 0x1;
pub const IMMEDIATE_TAG: Value = 0x2;
pub const UNDEFINED_VALUE: Value = IMMEDIATE_TAG;
pub const NULL_VALUE: Value = (1 << 3) | IMMEDIATE_TAG;
pub const TRUE_VALUE: Value = (2 << 3) | IMMEDIATE_TAG;
pub const FALSE_VALUE: Value = (3 << 3) | IMMEDIATE_TAG;
pub const HOLE_VALUE: Value = (4 << 3) | IMMEDIATE_TAG;
pub const UNINITIALIZED_VALUE: Value = (5 << 3) | IMMEDIATE_TAG;
pub const DELETED_VALUE: Value = (6 << 3) | IMMEDIATE_TAG;

pub const THREAD_FLAG_ATTACHED: u32 = 1 << 0;
pub const THREAD_FLAG_EXTERNAL: u32 = 1 << 1;
pub const THREAD_FLAG_NATIVE_SAFE: u32 = 1 << 2;

pub type GcResult<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandleScopeFlags(pub u16);

impl HandleScopeFlags {
    pub const NONE: Self = Self(0);
    pub const FOREIGN_ENTRY: Self = Self(1 << 0);
    pub const ESCAPED_VALUE: Self = Self(1 << 1);
    pub const ALLOWS_PINNING: Self = Self(1 << 2);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for HandleScopeFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for HandleScopeFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PersistentHandleFlags(pub u32);

impl PersistentHandleFlags {
    pub const NONE: Self = Self(0);
    pub const WEAK: Self = Self(1 << 0);
    pub const PINNED: Self = Self(1 << 1);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for PersistentHandleFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for PersistentHandleFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeFrameKind {
    RuntimeHelper,
    ForeignCallback,
    NativeSafeRegion,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandleArenaCursor {
    pub segment_index: usize,
    pub index: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ArenaMetrics {
    pub segment_growths: usize,
    pub segment_reuses: usize,
    pub high_water_segments: usize,
    pub rewound_slots: usize,
}

#[derive(Clone, Debug)]
struct HandleSegment {
    capacity: u32,
    slots: Box<[Value]>,
}

impl HandleSegment {
    fn new(capacity: u32) -> Self {
        Self {
            capacity,
            slots: vec![UNDEFINED_VALUE; capacity as usize].into_boxed_slice(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ThreadLocalHandleArena {
    initial_segment_capacity: u32,
    max_segment_capacity: u32,
    segments: Vec<HandleSegment>,
    current: HandleArenaCursor,
}

impl ThreadLocalHandleArena {
    pub fn new(initial_segment_capacity: u32, max_segment_capacity: u32) -> Self {
        let initial = max(1, initial_segment_capacity);
        let max_segment_capacity = max(initial, max_segment_capacity);
        Self {
            initial_segment_capacity: initial,
            max_segment_capacity,
            segments: vec![HandleSegment::new(initial)],
            current: HandleArenaCursor {
                segment_index: 0,
                index: 0,
            },
        }
    }

    pub fn cursor(&self) -> HandleArenaCursor {
        self.current
    }

    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    pub fn allocate_slot(&mut self, metrics: &mut ArenaMetrics) -> GcResult<NonNull<Value>> {
        if self.current.segment_index >= self.segments.len() {
            return Err("handle arena has no segment".into());
        }
        if self.current.index == self.segments[self.current.segment_index].capacity {
            self.advance_segment(metrics);
        }

        let segment_index = self.current.segment_index;
        let slot_index = self.current.index as usize;
        self.current.index += 1;
        metrics.high_water_segments = metrics.high_water_segments.max(self.active_segment_count());
        let slot_ref = &mut self.segments[segment_index].slots[slot_index];
        *slot_ref = UNDEFINED_VALUE;
        Ok(NonNull::from(slot_ref))
    }

    pub fn rewind(&mut self, base: HandleArenaCursor, metrics: &mut ArenaMetrics) {
        self.clear_range(base, self.current, metrics);
        self.current = base;
    }

    pub fn for_each_value_in_range<F>(
        &self,
        begin: HandleArenaCursor,
        end: HandleArenaCursor,
        mut f: F,
    ) where
        F: FnMut(Value),
    {
        if begin.segment_index >= self.segments.len() || end.segment_index >= self.segments.len() {
            return;
        }

        for segment_index in begin.segment_index..=end.segment_index {
            let start = if segment_index == begin.segment_index {
                begin.index as usize
            } else {
                0
            };
            let limit = if segment_index == end.segment_index {
                end.index as usize
            } else {
                self.segments[segment_index].capacity as usize
            };
            for value in &self.segments[segment_index].slots[start..limit] {
                f(*value);
            }
        }
    }

    fn advance_segment(&mut self, metrics: &mut ArenaMetrics) {
        if self.current.segment_index + 1 < self.segments.len() {
            self.current.segment_index += 1;
            self.current.index = 0;
            metrics.segment_reuses += 1;
            return;
        }

        let next_capacity = (self.segments[self.current.segment_index].capacity * 2)
            .min(self.max_segment_capacity)
            .max(self.initial_segment_capacity);
        self.segments.push(HandleSegment::new(next_capacity));
        self.current.segment_index = self.segments.len() - 1;
        self.current.index = 0;
        metrics.segment_growths += 1;
    }

    fn active_segment_count(&self) -> usize {
        self.current.segment_index + 1
    }

    fn clear_range(
        &mut self,
        begin: HandleArenaCursor,
        end: HandleArenaCursor,
        metrics: &mut ArenaMetrics,
    ) {
        if begin.segment_index >= self.segments.len() || end.segment_index >= self.segments.len() {
            return;
        }

        for segment_index in begin.segment_index..=end.segment_index {
            let start = if segment_index == begin.segment_index {
                begin.index as usize
            } else {
                0
            };
            let limit = if segment_index == end.segment_index {
                end.index as usize
            } else {
                self.segments[segment_index].capacity as usize
            };
            for slot in &mut self.segments[segment_index].slots[start..limit] {
                *slot = UNDEFINED_VALUE;
                metrics.rewound_slots += 1;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistentHandle {
    index: usize,
    generation: u64,
}

#[derive(Clone, Debug)]
struct PersistentHandleNode {
    slot: Value,
    flags: PersistentHandleFlags,
    owner_realm_id: u32,
    pin_cookie: u64,
    active: bool,
    generation: u64,
}

#[derive(Clone, Debug, Default)]
pub struct PersistentHandleSet {
    storage: Vec<PersistentHandleNode>,
    active_indices: Vec<usize>,
    free_indices: Vec<usize>,
    next_pin_cookie: u64,
    next_generation: u64,
}

impl PersistentHandleSet {
    pub fn create(
        &mut self,
        value: Value,
        owner_realm_id: u32,
        flags: PersistentHandleFlags,
    ) -> GcResult<PersistentHandle> {
        if flags.contains(PersistentHandleFlags::WEAK)
            && flags.contains(PersistentHandleFlags::PINNED)
        {
            return Err("weak persistent handles cannot start pinned".into());
        }

        let index = if let Some(index) = self.free_indices.pop() {
            index
        } else {
            self.storage.push(PersistentHandleNode {
                slot: UNDEFINED_VALUE,
                flags: PersistentHandleFlags::NONE,
                owner_realm_id: 0,
                pin_cookie: 0,
                active: false,
                generation: 0,
            });
            self.storage.len() - 1
        };

        self.next_generation += 1;
        let node = &mut self.storage[index];
        node.slot = value;
        node.flags = flags;
        node.owner_realm_id = owner_realm_id;
        node.pin_cookie = 0;
        node.active = true;
        node.generation = self.next_generation;
        self.active_indices.push(index);
        Ok(PersistentHandle {
            index,
            generation: node.generation,
        })
    }

    pub fn destroy(&mut self, handle: PersistentHandle) -> GcResult<()> {
        if self.storage.get(handle.index).is_none() {
            return Err("persistent handle is not active".into());
        }
        if !self.storage[handle.index].active
            || self.storage[handle.index].generation != handle.generation
        {
            return Err("persistent handle is not active".into());
        }
        if self.storage[handle.index]
            .flags
            .contains(PersistentHandleFlags::PINNED)
        {
            return Err("cannot destroy a pinned persistent handle".into());
        }
        self.active_indices.retain(|index| *index != handle.index);
        let node = &mut self.storage[handle.index];
        node.slot = UNDEFINED_VALUE;
        node.flags = PersistentHandleFlags::NONE;
        node.owner_realm_id = 0;
        node.pin_cookie = 0;
        node.active = false;
        self.free_indices.push(handle.index);
        Ok(())
    }

    pub fn acquire_pin(&mut self, handle: PersistentHandle) -> GcResult<u64> {
        if self.storage.get(handle.index).is_none() {
            return Err("persistent handle is not active".into());
        }
        if !self.storage[handle.index].active
            || self.storage[handle.index].generation != handle.generation
        {
            return Err("persistent handle is not active".into());
        }
        if self.storage[handle.index]
            .flags
            .contains(PersistentHandleFlags::WEAK)
        {
            return Err("weak persistent handles cannot be pinned".into());
        }
        if self.storage[handle.index]
            .flags
            .contains(PersistentHandleFlags::PINNED)
        {
            return Err("persistent handle is already pinned".into());
        }

        let pin_cookie = self.next_pin_cookie + 1;
        self.next_pin_cookie = pin_cookie;
        let node = &mut self.storage[handle.index];
        node.flags |= PersistentHandleFlags::PINNED;
        node.pin_cookie = pin_cookie;
        Ok(pin_cookie)
    }

    pub fn release_pin(&mut self, handle: PersistentHandle, pin_cookie: u64) -> GcResult<()> {
        let node = self.require_active_node(handle)?;
        if !node.flags.contains(PersistentHandleFlags::PINNED) {
            return Err("persistent handle is not pinned".into());
        }
        if node.pin_cookie != pin_cookie {
            return Err("pin cookie does not match active pin".into());
        }
        node.flags = PersistentHandleFlags(node.flags.0 & !PersistentHandleFlags::PINNED.0);
        node.pin_cookie = 0;
        Ok(())
    }

    pub fn weaken(&mut self, handle: PersistentHandle) -> GcResult<()> {
        let node = self.require_active_node(handle)?;
        if node.flags.contains(PersistentHandleFlags::PINNED) {
            return Err("pinned persistent handles cannot become weak".into());
        }
        node.flags |= PersistentHandleFlags::WEAK;
        Ok(())
    }

    pub fn read(&self, handle: PersistentHandle) -> GcResult<Value> {
        Ok(self.require_active_node_ref(handle)?.slot)
    }

    pub fn flags(&self, handle: PersistentHandle) -> GcResult<PersistentHandleFlags> {
        Ok(self.require_active_node_ref(handle)?.flags)
    }

    pub fn active_count(&self) -> usize {
        self.active_indices.len()
    }

    fn for_each_active<F>(&self, mut f: F)
    where
        F: FnMut(&PersistentHandleNode),
    {
        for index in &self.active_indices {
            f(&self.storage[*index]);
        }
    }

    fn require_active_node(
        &mut self,
        handle: PersistentHandle,
    ) -> GcResult<&mut PersistentHandleNode> {
        let Some(node) = self.storage.get_mut(handle.index) else {
            return Err("persistent handle is not active".into());
        };
        if !node.active || node.generation != handle.generation {
            return Err("persistent handle is not active".into());
        }
        Ok(node)
    }

    fn require_active_node_ref(&self, handle: PersistentHandle) -> GcResult<&PersistentHandleNode> {
        let Some(node) = self.storage.get(handle.index) else {
            return Err("persistent handle is not active".into());
        };
        if !node.active || node.generation != handle.generation {
            return Err("persistent handle is not active".into());
        }
        Ok(node)
    }
}

#[derive(Clone, Debug, Default)]
pub struct RawReferenceMetrics {
    pub tracked: usize,
    pub released: usize,
    pub safepoint_checks: usize,
    pub safepoint_failures: usize,
}

#[derive(Clone, Debug)]
struct RawReferenceRecord {
    token: u64,
    value: Value,
    label: String,
}

#[derive(Clone, Debug)]
pub struct NativeFrameRecord {
    pub helper_id: u32,
    pub kind: NativeFrameKind,
    pub state_flags: u16,
    pub return_pc_cookie: usize,
}

#[derive(Clone, Debug)]
pub struct HandleScopeState {
    pub id: u64,
    pub flags: HandleScopeFlags,
    pub depth: u16,
    pub active: bool,
    pub base: HandleArenaCursor,
    promoted_values: Vec<Box<Value>>,
    raw_heap_refs: Vec<RawReferenceRecord>,
}

#[derive(Clone, Debug)]
pub struct RuntimeThreadState {
    pub name: String,
    pub native_frames: Vec<NativeFrameRecord>,
    pub scopes: Vec<HandleScopeState>,
    pub handle_cursor: HandleArenaCursor,
    pub arena: ThreadLocalHandleArena,
    pub arena_metrics: ArenaMetrics,
    pub state_flags: u32,
    pub attached_realm_id: u32,
    pub persistent_handles: PersistentHandleSet,
    pub raw_reference_metrics: RawReferenceMetrics,
    pub next_raw_reference_token: u64,
    pub next_scope_id: u64,
    pub generated_safepoint_context: Option<GeneratedSafepointContext>,
    pub external: bool,
}

#[derive(Clone)]
pub struct GeneratedSafepointContext {
    pub mutator_id: u32,
    pub barriers: Arc<WriteBarrierSet>,
}

impl fmt::Debug for GeneratedSafepointContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedSafepointContext")
            .field("mutator_id", &self.mutator_id)
            .finish_non_exhaustive()
    }
}

impl RuntimeThreadState {
    fn new(
        thread_name: String,
        realm_id: u32,
        external_thread: bool,
        initial_handle_capacity: u32,
    ) -> Self {
        let arena = ThreadLocalHandleArena::new(initial_handle_capacity, 32);
        Self {
            name: thread_name,
            native_frames: Vec::new(),
            scopes: Vec::new(),
            handle_cursor: arena.cursor(),
            arena,
            arena_metrics: ArenaMetrics::default(),
            state_flags: THREAD_FLAG_ATTACHED
                | if external_thread {
                    THREAD_FLAG_EXTERNAL
                } else {
                    0
                },
            attached_realm_id: realm_id,
            persistent_handles: PersistentHandleSet::default(),
            raw_reference_metrics: RawReferenceMetrics::default(),
            next_raw_reference_token: 1,
            next_scope_id: 1,
            generated_safepoint_context: None,
            external: external_thread,
        }
    }

    pub fn new_managed(
        thread_name: impl Into<String>,
        realm_id: u32,
        initial_handle_capacity: u32,
    ) -> Self {
        Self::new(thread_name.into(), realm_id, false, initial_handle_capacity)
    }

    pub fn new_external(
        thread_name: impl Into<String>,
        realm_id: u32,
        initial_handle_capacity: u32,
    ) -> Self {
        Self::new(thread_name.into(), realm_id, true, initial_handle_capacity)
    }

    pub fn install_generated_safepoint_context(
        &mut self,
        mutator_id: u32,
        barriers: Arc<WriteBarrierSet>,
    ) -> GcResult<()> {
        if self.generated_safepoint_context.is_some() {
            return Err("generated safepoint context is already installed".to_string());
        }
        barriers.register_mutator(mutator_id)?;
        self.generated_safepoint_context = Some(GeneratedSafepointContext {
            mutator_id,
            barriers,
        });
        Ok(())
    }

    pub fn generated_safepoint_context(&self) -> Option<(u32, &WriteBarrierSet)> {
        self.generated_safepoint_context
            .as_ref()
            .map(|context| (context.mutator_id, context.barriers.as_ref()))
    }

    pub fn in_native_safe_region(&self) -> bool {
        (self.state_flags & THREAD_FLAG_NATIVE_SAFE) != 0
    }

    fn allocate_local_slot(&mut self) -> GcResult<NonNull<Value>> {
        let Self {
            arena,
            arena_metrics,
            ..
        } = self;
        arena.allocate_slot(arena_metrics)
    }

    fn rewind_to(&mut self, base: HandleArenaCursor) {
        let Self {
            arena,
            arena_metrics,
            ..
        } = self;
        arena.rewind(base, arena_metrics);
    }
}

fn enter_native_scope(
    thread: &mut RuntimeThreadState,
    kind: NativeFrameKind,
    helper_id: u32,
    scope_flags: HandleScopeFlags,
) -> GcResult<u64> {
    verify_no_outstanding_raw_refs(thread, "entering a safepoint-capable native frame")?;
    thread.native_frames.push(NativeFrameRecord {
        helper_id,
        kind,
        state_flags: 0,
        return_pc_cookie: 0,
    });
    let scope_id = thread.next_scope_id;
    thread.next_scope_id += 1;
    let depth = thread.scopes.len() as u16 + 1;
    let base = thread.handle_cursor;
    thread.scopes.push(HandleScopeState {
        id: scope_id,
        flags: scope_flags,
        depth,
        active: true,
        base,
        promoted_values: Vec::new(),
        raw_heap_refs: Vec::new(),
    });
    refresh_native_safe_flag(thread);
    Ok(scope_id)
}

fn close_native_scope(thread: &mut RuntimeThreadState, scope_id: u64) -> GcResult<()> {
    let Some(scope) = thread.scopes.last() else {
        return Err("scope is already closed".into());
    };
    if scope.id != scope_id {
        return Err("scope is already closed".into());
    }
    let scope = thread.scopes.pop().expect("scope stack must stay paired");
    thread.rewind_to(scope.base);
    thread.handle_cursor = thread.arena.cursor();
    thread.native_frames.pop();
    refresh_native_safe_flag(thread);
    Ok(())
}

#[derive(Clone, Copy)]
pub struct LocalHandle {
    slot: NonNull<Value>,
}

impl fmt::Debug for LocalHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalHandle").finish_non_exhaustive()
    }
}

impl LocalHandle {
    fn new(slot: NonNull<Value>) -> Self {
        Self { slot }
    }

    pub fn is_valid(self) -> bool {
        true
    }

    pub fn read(self) -> Value {
        // SAFETY: pointers stored in LocalHandle either point into arena segments or boxed promoted
        // values, both of which remain valid for the handle's intended lifetime in tests/prototypes.
        unsafe { *self.slot.as_ptr() }
    }
}

pub struct RawHeapRef {
    thread: Option<ThreadHandle>,
    scope_id: u64,
    token: u64,
    value: Value,
}

impl fmt::Debug for RawHeapRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawHeapRef")
            .field("scope_id", &self.scope_id)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl RawHeapRef {
    fn invalid() -> Self {
        Self {
            thread: None,
            scope_id: 0,
            token: 0,
            value: UNDEFINED_VALUE,
        }
    }

    fn new(thread: ThreadHandle, scope_id: u64, token: u64, value: Value) -> Self {
        Self {
            thread: Some(thread),
            scope_id,
            token,
            value,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.thread.is_some()
    }

    pub fn read(&self) -> GcResult<Value> {
        if self.thread.is_none() {
            return Err("raw heap ref is not active".into());
        }
        Ok(self.value)
    }

    pub fn release(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        if let Ok(mut thread_ref) = thread.try_borrow_mut() {
            if let Some(scope) = thread_ref
                .scopes
                .iter_mut()
                .find(|scope| scope.id == self.scope_id)
            {
                if let Some(position) = scope
                    .raw_heap_refs
                    .iter()
                    .position(|record| record.token == self.token)
                {
                    scope.raw_heap_refs.remove(position);
                    thread_ref.raw_reference_metrics.released += 1;
                }
            }
        }
        self.scope_id = 0;
        self.token = 0;
        self.value = UNDEFINED_VALUE;
    }
}

impl Drop for RawHeapRef {
    fn drop(&mut self) {
        self.release();
    }
}

pub struct ScopedNativeCall {
    thread: Option<ThreadHandle>,
    scope_id: u64,
}

impl ScopedNativeCall {
    pub fn new(
        thread: ThreadHandle,
        kind: NativeFrameKind,
        helper_id: u32,
        scope_flags: HandleScopeFlags,
    ) -> GcResult<Self> {
        let scope_id = {
            let mut thread_ref = thread.borrow_mut();
            enter_native_scope(&mut thread_ref, kind, helper_id, scope_flags)?
        };
        Ok(Self {
            thread: Some(thread),
            scope_id,
        })
    }

    pub fn create_local(&mut self, value: Value) -> GcResult<LocalHandle> {
        let thread = self.thread_handle()?;
        let mut thread_ref = thread.borrow_mut();
        self.ensure_top_scope(&thread_ref)?;
        let slot = thread_ref.allocate_local_slot()?;
        // SAFETY: slot points to a valid arena element returned from allocate_slot.
        unsafe {
            *slot.as_ptr() = value;
        }
        thread_ref.handle_cursor = thread_ref.arena.cursor();
        Ok(LocalHandle::new(slot))
    }

    pub fn promote_to_parent(&mut self, handle: LocalHandle) -> GcResult<LocalHandle> {
        let value = handle.read();
        let thread = self.thread_handle()?;
        let mut thread_ref = thread.borrow_mut();
        self.ensure_top_scope(&thread_ref)?;
        if thread_ref.scopes.len() < 2 {
            return Err("cannot promote a local handle without a parent scope".into());
        }
        let last_index = thread_ref.scopes.len() - 1;
        thread_ref.scopes[last_index].flags |= HandleScopeFlags::ESCAPED_VALUE;
        thread_ref.scopes[last_index - 1].flags |= HandleScopeFlags::ESCAPED_VALUE;
        thread_ref.scopes[last_index - 1]
            .promoted_values
            .push(Box::new(value));
        let slot = NonNull::from(
            thread_ref.scopes[last_index - 1]
                .promoted_values
                .last_mut()
                .unwrap()
                .as_mut(),
        );
        Ok(LocalHandle::new(slot))
    }

    pub fn promote_to_persistent(
        &mut self,
        handle: LocalHandle,
        flags: PersistentHandleFlags,
    ) -> GcResult<PersistentHandle> {
        let value = handle.read();
        let thread = self.thread_handle()?;
        let mut thread_ref = thread.borrow_mut();
        self.ensure_top_scope(&thread_ref)?;
        let last_index = thread_ref.scopes.len() - 1;
        thread_ref.scopes[last_index].flags |= HandleScopeFlags::ESCAPED_VALUE;
        let realm_id = thread_ref.attached_realm_id;
        thread_ref.persistent_handles.create(value, realm_id, flags)
    }

    pub fn borrow_raw_heap_ref(&mut self, value: Value, label: &str) -> GcResult<RawHeapRef> {
        if !is_heap_reference(value) {
            return Ok(RawHeapRef::invalid());
        }
        let thread = self.thread_handle()?;
        let mut thread_ref = thread.borrow_mut();
        self.ensure_top_scope(&thread_ref)?;
        let token = thread_ref.next_raw_reference_token;
        thread_ref.next_raw_reference_token += 1;
        let last_index = thread_ref.scopes.len() - 1;
        thread_ref.scopes[last_index]
            .raw_heap_refs
            .push(RawReferenceRecord {
                token,
                value,
                label: label.to_string(),
            });
        thread_ref.raw_reference_metrics.tracked += 1;
        Ok(RawHeapRef::new(thread.clone(), self.scope_id, token, value))
    }

    pub fn transition_to_native_safe(&mut self) -> GcResult<()> {
        let thread = self.thread_handle()?;
        let mut thread_ref = thread.borrow_mut();
        self.ensure_top_scope(&thread_ref)?;
        verify_no_outstanding_raw_refs(&mut thread_ref, "transitioning into a native-safe region")?;
        let Some(frame) = thread_ref.native_frames.last_mut() else {
            return Err("scope is not linked to a native frame".into());
        };
        frame.kind = NativeFrameKind::NativeSafeRegion;
        refresh_native_safe_flag(&mut thread_ref);
        Ok(())
    }

    pub fn restore_managed_frame_kind(&mut self, kind: NativeFrameKind) -> GcResult<()> {
        let thread = self.thread_handle()?;
        let mut thread_ref = thread.borrow_mut();
        self.ensure_top_scope(&thread_ref)?;
        let Some(frame) = thread_ref.native_frames.last_mut() else {
            return Err("scope is not linked to a native frame".into());
        };
        frame.kind = kind;
        refresh_native_safe_flag(&mut thread_ref);
        Ok(())
    }

    pub fn close(&mut self) -> GcResult<()> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let mut thread_ref = thread.borrow_mut();
        close_native_scope(&mut thread_ref, self.scope_id)
    }

    pub fn scope_id(&self) -> u64 {
        self.scope_id
    }

    fn thread_handle(&self) -> GcResult<&ThreadHandle> {
        self.thread
            .as_ref()
            .ok_or_else(|| "scope is already closed".into())
    }

    fn ensure_top_scope(&self, thread: &RuntimeThreadState) -> GcResult<()> {
        let Some(scope) = thread.scopes.last() else {
            return Err("scope is already closed".into());
        };
        if scope.id != self.scope_id {
            return Err("scope is already closed".into());
        }
        Ok(())
    }
}

impl Drop for ScopedNativeCall {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootSource {
    LocalHandle,
    PromotedHandle,
    PersistentHandle,
    PinnedPersistentHandle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootRecord {
    pub thread_name: String,
    pub source: RootSource,
    pub value: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub roots: Vec<RootRecord>,
    pub local_slots_considered: usize,
    pub promoted_slots_considered: usize,
    pub persistent_slots_considered: usize,
    pub weak_persistent_skipped: usize,
    pub immediate_slots_skipped: usize,
}

#[derive(Default)]
pub struct RuntimeThreadRegistry {
    threads: Vec<ThreadHandle>,
}

impl RuntimeThreadRegistry {
    pub fn attach_managed(
        &mut self,
        name: impl Into<String>,
        realm_id: u32,
        initial_handle_capacity: u32,
    ) -> ThreadHandle {
        self.emplace_thread(name.into(), realm_id, false, initial_handle_capacity)
    }

    pub fn attach_external(
        &mut self,
        name: impl Into<String>,
        realm_id: u32,
        initial_handle_capacity: u32,
    ) -> ThreadHandle {
        self.emplace_thread(name.into(), realm_id, true, initial_handle_capacity)
    }

    pub fn detach_external(&mut self, thread: &ThreadHandle) -> GcResult<()> {
        let thread_ref = thread.borrow();
        if !thread_ref.external {
            return Err("only external threads may detach".into());
        }
        if !thread_ref.scopes.is_empty() || !thread_ref.native_frames.is_empty() {
            return Err("cannot detach thread with active frame or scope".into());
        }
        if thread_ref.persistent_handles.active_count() != 0 {
            return Err("cannot detach thread with persistent handles".into());
        }
        drop(thread_ref);

        let Some(index) = self
            .threads
            .iter()
            .position(|candidate| Rc::ptr_eq(candidate, thread))
        else {
            return Err("thread is not attached to the registry".into());
        };
        self.threads.remove(index);
        Ok(())
    }

    pub fn scan_all_threads(&self) -> ScanSummary {
        let mut combined = ScanSummary::default();
        for thread in &self.threads {
            let thread_summary = scan_thread_roots(&thread.borrow());
            combined.local_slots_considered += thread_summary.local_slots_considered;
            combined.promoted_slots_considered += thread_summary.promoted_slots_considered;
            combined.persistent_slots_considered += thread_summary.persistent_slots_considered;
            combined.weak_persistent_skipped += thread_summary.weak_persistent_skipped;
            combined.immediate_slots_skipped += thread_summary.immediate_slots_skipped;
            combined.roots.extend(thread_summary.roots);
        }
        combined
    }

    pub fn attached_count(&self) -> usize {
        self.threads.len()
    }

    fn emplace_thread(
        &mut self,
        name: String,
        realm_id: u32,
        external: bool,
        initial_handle_capacity: u32,
    ) -> ThreadHandle {
        let thread = Rc::new(RefCell::new(RuntimeThreadState::new(
            name,
            realm_id,
            external,
            initial_handle_capacity,
        )));
        self.threads.push(thread.clone());
        thread
    }
}

pub fn make_heap_ref(object_id: u64) -> Value {
    assert!(object_id != 0, "heap object id must be non-zero");
    object_id << 3
}

pub fn make_smi(value: i64) -> Value {
    ((value as u64) << 3) | SMI_TAG
}

pub fn decode_smi(value: Value) -> Option<i64> {
    is_smi(value).then(|| (value as i64) >> 3)
}

pub fn is_heap_reference(value: Value) -> bool {
    value != 0 && (value & VALUE_TAG_MASK) == 0
}

pub fn is_smi(value: Value) -> bool {
    (value & VALUE_TAG_MASK) == SMI_TAG
}

pub fn is_singleton_immediate(value: Value) -> bool {
    (value & VALUE_TAG_MASK) == IMMEDIATE_TAG
}

pub fn invoke_runtime_helper<T, F>(thread: &ThreadHandle, helper_id: u32, f: F) -> GcResult<T>
where
    F: FnOnce(&mut ScopedNativeCall) -> GcResult<T>,
{
    let mut call = ScopedNativeCall::new(
        thread.clone(),
        NativeFrameKind::RuntimeHelper,
        helper_id,
        HandleScopeFlags::NONE,
    )?;
    f(&mut call)
}

pub fn invoke_no_safepoint_runtime_helper<T, F>(
    thread: &ThreadHandle,
    _helper_id: u32,
    f: F,
) -> GcResult<T>
where
    F: FnOnce(&ThreadHandle) -> GcResult<T>,
{
    f(thread)
}

pub fn invoke_foreign_callback<T, F>(thread: &ThreadHandle, helper_id: u32, f: F) -> GcResult<T>
where
    F: FnOnce(&mut ScopedNativeCall) -> GcResult<T>,
{
    let mut call = ScopedNativeCall::new(
        thread.clone(),
        NativeFrameKind::ForeignCallback,
        helper_id,
        HandleScopeFlags::FOREIGN_ENTRY,
    )?;
    f(&mut call)
}

pub unsafe fn invoke_foreign_callback_raw<T, F>(
    thread_state: *mut RuntimeThreadState,
    helper_id: u32,
    f: F,
) -> GcResult<T>
where
    F: FnOnce(*mut RuntimeThreadState) -> T,
{
    let mut thread = NonNull::new(thread_state).ok_or_else(|| {
        "foreign callback re-entry requires a non-null RuntimeThreadState".to_string()
    })?;
    let scope_id = {
        let thread_ref = unsafe { thread.as_mut() };
        enter_native_scope(
            thread_ref,
            NativeFrameKind::ForeignCallback,
            helper_id,
            HandleScopeFlags::FOREIGN_ENTRY,
        )?
    };
    let result = f(thread.as_ptr());
    {
        let thread_ref = unsafe { thread.as_mut() };
        close_native_scope(thread_ref, scope_id)?;
    }
    Ok(result)
}

pub fn scan_thread_roots(thread: &RuntimeThreadState) -> ScanSummary {
    let mut summary = ScanSummary::default();
    if let (Some(first_scope), Some(_)) = (thread.scopes.first(), thread.scopes.last()) {
        thread
            .arena
            .for_each_value_in_range(first_scope.base, thread.handle_cursor, |value| {
                summary.local_slots_considered += 1;
                if is_heap_reference(value) {
                    summary.roots.push(RootRecord {
                        thread_name: thread.name.clone(),
                        source: RootSource::LocalHandle,
                        value,
                    });
                } else {
                    summary.immediate_slots_skipped += 1;
                }
            });
        for scope in &thread.scopes {
            for value in &scope.promoted_values {
                summary.promoted_slots_considered += 1;
                if is_heap_reference(**value) {
                    summary.roots.push(RootRecord {
                        thread_name: thread.name.clone(),
                        source: RootSource::PromotedHandle,
                        value: **value,
                    });
                } else {
                    summary.immediate_slots_skipped += 1;
                }
            }
        }
    }

    thread.persistent_handles.for_each_active(|node| {
        if node.flags.contains(PersistentHandleFlags::WEAK) {
            summary.weak_persistent_skipped += 1;
            return;
        }
        summary.persistent_slots_considered += 1;
        if is_heap_reference(node.slot) {
            let source = if node.flags.contains(PersistentHandleFlags::PINNED) {
                RootSource::PinnedPersistentHandle
            } else {
                RootSource::PersistentHandle
            };
            summary.roots.push(RootRecord {
                thread_name: thread.name.clone(),
                source,
                value: node.slot,
            });
        } else {
            summary.immediate_slots_skipped += 1;
        }
    });

    summary
}

fn refresh_native_safe_flag(thread: &mut RuntimeThreadState) {
    if matches!(
        thread.native_frames.last().map(|frame| frame.kind),
        Some(NativeFrameKind::NativeSafeRegion)
    ) {
        thread.state_flags |= THREAD_FLAG_NATIVE_SAFE;
    } else {
        thread.state_flags &= !THREAD_FLAG_NATIVE_SAFE;
    }
}

fn verify_no_outstanding_raw_refs(thread: &mut RuntimeThreadState, action: &str) -> GcResult<()> {
    thread.raw_reference_metrics.safepoint_checks += 1;
    let refs: Vec<String> = thread
        .scopes
        .iter()
        .flat_map(|scope| scope.raw_heap_refs.iter())
        .map(format_raw_ref)
        .collect();
    if refs.is_empty() {
        return Ok(());
    }
    thread.raw_reference_metrics.safepoint_failures += 1;
    Err(format!(
        "raw managed references must be rooted before {action}: {}",
        refs.join(", ")
    ))
}

fn format_raw_ref(record: &RawReferenceRecord) -> String {
    let mut description = if record.label.is_empty() {
        "heap-ref".to_string()
    } else {
        record.label.clone()
    };
    description.push('=');
    if is_heap_reference(record.value) {
        description.push_str("obj#");
        description.push_str(&(record.value >> 3).to_string());
    } else {
        description.push_str(&record.value.to_string());
    }
    description
}
