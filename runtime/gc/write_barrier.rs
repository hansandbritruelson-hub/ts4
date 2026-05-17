use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use super::handle_scope::RuntimeThreadState;
use super::pause_telemetry::GcPausePhase;
pub use super::pause_telemetry::{GeneratedSafepointPollKind, MutatorPauseTelemetry};
use super::tracing_descriptor::{
    GcResult, HeapObject, Value, decode_heap_reference, is_heap_reference,
};

pub const GC_REGION_SIZE: usize = 2 * 1024 * 1024;
pub const GC_HEAP_PAGE_SIZE: usize = 64 * 1024;
pub const GC_CARD_SIZE: usize = 512;
pub const GC_CARDS_PER_REGION: usize = GC_REGION_SIZE / GC_CARD_SIZE;

pub const CARD_STATE_CLEAN: u8 = 0;
pub const CARD_STATE_DIRTY: u8 = 1;
pub const DEFAULT_MARK_QUEUE_SHARDS: usize = 4;

const PHASE_REQUEST_NONE: u8 = u8::MAX;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeapSpace {
    Young = 0,
    Old = 1,
    Pinned = 2,
    LargeObject = 3,
    #[default]
    Metadata = 4,
}

impl HeapSpace {
    fn participates_in_remembered_set(self) -> bool {
        matches!(
            self,
            HeapSpace::Old | HeapSpace::Pinned | HeapSpace::LargeObject
        )
    }

    fn participates_in_mark_domain(self) -> bool {
        matches!(
            self,
            HeapSpace::Old | HeapSpace::Pinned | HeapSpace::LargeObject
        )
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CollectorPhase {
    #[default]
    Idle = 0,
    MinorPreparing = 1,
    MajorMarking = 2,
    MajorRemark = 3,
    Sweeping = 4,
}

impl CollectorPhase {
    fn from_byte(value: u8) -> Self {
        match value {
            1 => Self::MinorPreparing,
            2 => Self::MajorMarking,
            3 => Self::MajorRemark,
            4 => Self::Sweeping,
            _ => Self::Idle,
        }
    }

    fn requires_stop_the_world_entry(self) -> bool {
        matches!(
            self,
            CollectorPhase::MinorPreparing
                | CollectorPhase::MajorMarking
                | CollectorPhase::MajorRemark
        )
    }

    fn allows_handshake_transition(from: Self, to: Self) -> bool {
        matches!(
            (from, to),
            (CollectorPhase::Idle, CollectorPhase::MinorPreparing)
                | (CollectorPhase::Idle, CollectorPhase::MajorMarking)
                | (CollectorPhase::MajorMarking, CollectorPhase::MajorRemark)
        )
    }

    fn allows_direct_transition(from: Self, to: Self) -> bool {
        matches!(
            (from, to),
            (CollectorPhase::MinorPreparing, CollectorPhase::Idle)
                | (CollectorPhase::MajorRemark, CollectorPhase::Sweeping)
                | (CollectorPhase::Sweeping, CollectorPhase::Idle)
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RegionId(u32);

impl RegionId {
    pub fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegisteredRegion {
    pub id: RegionId,
    pub base: usize,
    pub space: HeapSpace,
    pub contains_references: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyCardSnapshot {
    pub region: RegionId,
    pub cards: Vec<u16>,
    pub publication_epoch: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RememberedSetOutcome {
    pub owner_region: Option<RegionId>,
    pub card_index: Option<u16>,
    pub old_to_young_edge: bool,
    pub card_marked: bool,
    pub card_already_dirty: bool,
    pub buffer_flushed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteBarrierOutcome {
    pub satb_enqueued: bool,
    pub remembered_set: RememberedSetOutcome,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteBarrierStats {
    pub cards_marked: usize,
    pub cards_already_dirty: usize,
    pub remembered_set_flushes: usize,
    pub satb_enqueues: usize,
    pub verification_failures: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseTransitionRequest {
    pub epoch: usize,
    pub from: CollectorPhase,
    pub to: CollectorPhase,
    pub expected_mutators: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseTransitionAck {
    pub epoch: usize,
    pub phase: CollectorPhase,
    pub pending_mutators: usize,
    pub all_acknowledged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPhaseTransition {
    pub epoch: usize,
    pub from: CollectorPhase,
    pub to: CollectorPhase,
    pub duration: Duration,
    pub pending_mutators: Vec<u32>,
    pub acknowledged_mutators: Vec<u32>,
    pub native_safe_mutators: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedSafepointPollReport {
    pub kind: GeneratedSafepointPollKind,
    pub requested_phase: Option<CollectorPhase>,
    pub acknowledged_transition: Option<PhaseTransitionAck>,
    pub duration: Duration,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkQueueSource {
    SatbPreWrite = 0,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkQueueEntry {
    pub value: Value,
    pub source: MarkQueueSource,
}

impl MarkQueueEntry {
    pub fn object(self) -> *const HeapObject {
        decode_heap_reference(self.value).cast::<HeapObject>()
    }
}

#[derive(Default)]
struct ConcurrentMarkQueueShard {
    queue: Mutex<VecDeque<MarkQueueEntry>>,
    published_epoch: AtomicUsize,
}

pub struct ConcurrentMarkQueue {
    shards: Box<[ConcurrentMarkQueueShard]>,
    published_epoch: AtomicUsize,
}

impl ConcurrentMarkQueue {
    pub fn with_shards(shard_count: usize) -> Self {
        let shard_count = shard_count.max(1);
        let shards = std::iter::repeat_with(ConcurrentMarkQueueShard::default)
            .take(shard_count)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            shards,
            published_epoch: AtomicUsize::new(0),
        }
    }

    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    pub fn shard_for_mutator(&self, mutator_id: u32) -> usize {
        (mutator_id as usize) % self.shard_count()
    }

    pub fn push(&self, entry: MarkQueueEntry) -> GcResult<()> {
        self.push_from_mutator(0, entry)
    }

    pub fn push_from_mutator(&self, mutator_id: u32, entry: MarkQueueEntry) -> GcResult<()> {
        self.push_to_shard(self.shard_for_mutator(mutator_id), entry)
    }

    fn push_to_shard(&self, shard_index: usize, entry: MarkQueueEntry) -> GcResult<()> {
        let shard = self
            .shards
            .get(shard_index)
            .ok_or_else(|| format!("unknown concurrent mark queue shard {shard_index}"))?;
        let mut queue = lock_mutex(&shard.queue, "concurrent mark queue shard")?;
        queue.push_back(entry);
        shard.published_epoch.fetch_add(1, Ordering::Release);
        self.published_epoch.fetch_add(1, Ordering::Release);
        Ok(())
    }

    pub fn pop(&self) -> GcResult<Option<MarkQueueEntry>> {
        self.pop_for_collector(0)
    }

    pub fn pop_for_collector(&self, collector_id: u32) -> GcResult<Option<MarkQueueEntry>> {
        self.published_epoch.load(Ordering::Acquire);
        let start = (collector_id as usize) % self.shard_count();
        for offset in 0..self.shard_count() {
            let shard_index = (start + offset) % self.shard_count();
            if let Some(entry) = self.pop_from_shard(shard_index)? {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    fn pop_from_shard(&self, shard_index: usize) -> GcResult<Option<MarkQueueEntry>> {
        let shard = self
            .shards
            .get(shard_index)
            .ok_or_else(|| format!("unknown concurrent mark queue shard {shard_index}"))?;
        shard.published_epoch.load(Ordering::Acquire);
        let mut queue = lock_mutex(&shard.queue, "concurrent mark queue shard")?;
        Ok(queue.pop_front())
    }

    pub fn drain(&self) -> GcResult<Vec<MarkQueueEntry>> {
        let mut drained = Vec::new();
        for shard_index in 0..self.shard_count() {
            drained.extend(self.drain_shard(shard_index)?);
        }
        Ok(drained)
    }

    pub fn drain_shard(&self, shard_index: usize) -> GcResult<Vec<MarkQueueEntry>> {
        let shard = self
            .shards
            .get(shard_index)
            .ok_or_else(|| format!("unknown concurrent mark queue shard {shard_index}"))?;
        shard.published_epoch.load(Ordering::Acquire);
        let mut queue = lock_mutex(&shard.queue, "concurrent mark queue shard")?;
        Ok(queue.drain(..).collect())
    }

    pub fn len(&self) -> GcResult<usize> {
        Ok(self.len_by_shard()?.into_iter().sum())
    }

    pub fn len_by_shard(&self) -> GcResult<Vec<usize>> {
        let mut lengths = Vec::with_capacity(self.shard_count());
        for shard in &self.shards {
            let queue = lock_mutex(&shard.queue, "concurrent mark queue shard")?;
            lengths.push(queue.len());
        }
        Ok(lengths)
    }

    pub fn published_epoch(&self) -> usize {
        self.published_epoch.load(Ordering::Acquire)
    }
}

impl Default for ConcurrentMarkQueue {
    fn default() -> Self {
        Self::with_shards(1)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RegisteredMutatorState {
    last_acknowledged_epoch: usize,
    last_native_safe_region: bool,
}

struct PendingPhaseTransitionState {
    epoch: usize,
    from: CollectorPhase,
    to: CollectorPhase,
    started_at: Instant,
    pending_mutators: BTreeSet<u32>,
    acknowledgements: BTreeMap<u32, bool>,
}

impl PendingPhaseTransitionState {
    fn snapshot(&self) -> PendingPhaseTransition {
        let acknowledged_mutators = self.acknowledgements.keys().copied().collect::<Vec<_>>();
        let native_safe_mutators = self
            .acknowledgements
            .iter()
            .filter_map(|(&mutator_id, &in_native_safe_region)| {
                in_native_safe_region.then_some(mutator_id)
            })
            .collect::<Vec<_>>();
        PendingPhaseTransition {
            epoch: self.epoch,
            from: self.from,
            to: self.to,
            duration: self.started_at.elapsed(),
            pending_mutators: self.pending_mutators.iter().copied().collect(),
            acknowledged_mutators,
            native_safe_mutators,
        }
    }
}

#[derive(Default)]
struct CollectorHandshakeState {
    next_epoch: usize,
    mutators: BTreeMap<u32, RegisteredMutatorState>,
    pending: Option<PendingPhaseTransitionState>,
}

struct RememberedSetRegion {
    cards: Box<[AtomicU8]>,
    dirty_summary: Mutex<BTreeSet<u16>>,
    published_epoch: AtomicUsize,
}

impl RememberedSetRegion {
    fn new() -> Self {
        let cards = std::iter::repeat_with(|| AtomicU8::new(CARD_STATE_CLEAN))
            .take(GC_CARDS_PER_REGION)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            cards,
            dirty_summary: Mutex::new(BTreeSet::new()),
            published_epoch: AtomicUsize::new(0),
        }
    }
}

struct RegionState {
    registration: RegisteredRegion,
    remembered_set: Option<RememberedSetRegion>,
}

#[derive(Default)]
struct RegionRegistry {
    by_base: BTreeMap<usize, Arc<RegionState>>,
    by_id: BTreeMap<RegionId, Arc<RegionState>>,
}

#[derive(Debug)]
pub struct MutatorWriteBarrier {
    mutator_id: u32,
    dirty_card_capacity: usize,
    dirty_cards: HashMap<RegionId, Vec<u16>>,
    flush_count: usize,
}

impl MutatorWriteBarrier {
    pub fn new(mutator_id: u32, dirty_card_capacity: usize) -> Self {
        Self {
            mutator_id,
            dirty_card_capacity: dirty_card_capacity.max(1),
            dirty_cards: HashMap::new(),
            flush_count: 0,
        }
    }

    pub fn mutator_id(&self) -> u32 {
        self.mutator_id
    }

    pub fn flush_count(&self) -> usize {
        self.flush_count
    }

    pub fn flush_all(&mut self, barrier_set: &WriteBarrierSet) -> GcResult<usize> {
        let mut pending = Vec::new();
        for (region_id, cards) in &mut self.dirty_cards {
            if !cards.is_empty() {
                pending.push((*region_id, std::mem::take(cards)));
            }
        }
        self.dirty_cards.retain(|_, cards| !cards.is_empty());

        let flush_count = pending.len();
        for (region_id, cards) in pending {
            barrier_set.publish_dirty_cards(region_id, cards)?;
        }
        self.flush_count += flush_count;
        Ok(flush_count)
    }

    fn record_dirty_card(&mut self, region_id: RegionId, card_index: u16) -> Option<Vec<u16>> {
        let buffer = self.dirty_cards.entry(region_id).or_default();
        buffer.push(card_index);
        if buffer.len() >= self.dirty_card_capacity {
            Some(std::mem::take(buffer))
        } else {
            None
        }
    }
}

pub struct WriteBarrierSet {
    phase: AtomicU8,
    requested_phase: AtomicU8,
    request_epoch: AtomicUsize,
    next_region_id: AtomicUsize,
    regions: RwLock<RegionRegistry>,
    handshake: Mutex<CollectorHandshakeState>,
    verification_enabled: AtomicBool,
    verification_failures: Mutex<Vec<String>>,
    stats_cards_marked: AtomicUsize,
    stats_cards_already_dirty: AtomicUsize,
    stats_remembered_set_flushes: AtomicUsize,
    stats_satb_enqueues: AtomicUsize,
    stats_verification_failures: AtomicUsize,
    mutator_pause_telemetry: Mutex<MutatorPauseTelemetry>,
    mark_queue: ConcurrentMarkQueue,
}

impl Default for WriteBarrierSet {
    fn default() -> Self {
        Self::with_mark_queue_shards(DEFAULT_MARK_QUEUE_SHARDS)
    }
}

impl WriteBarrierSet {
    pub fn with_mark_queue_shards(mark_queue_shards: usize) -> Self {
        Self {
            phase: AtomicU8::new(CollectorPhase::Idle as u8),
            requested_phase: AtomicU8::new(PHASE_REQUEST_NONE),
            request_epoch: AtomicUsize::new(0),
            next_region_id: AtomicUsize::new(1),
            regions: RwLock::new(RegionRegistry::default()),
            handshake: Mutex::new(CollectorHandshakeState::default()),
            verification_enabled: AtomicBool::new(false),
            verification_failures: Mutex::new(Vec::new()),
            stats_cards_marked: AtomicUsize::new(0),
            stats_cards_already_dirty: AtomicUsize::new(0),
            stats_remembered_set_flushes: AtomicUsize::new(0),
            stats_satb_enqueues: AtomicUsize::new(0),
            stats_verification_failures: AtomicUsize::new(0),
            mutator_pause_telemetry: Mutex::new(MutatorPauseTelemetry::default()),
            mark_queue: ConcurrentMarkQueue::with_shards(mark_queue_shards),
        }
    }
}

impl WriteBarrierSet {
    pub fn phase(&self) -> CollectorPhase {
        CollectorPhase::from_byte(self.phase.load(Ordering::Acquire))
    }

    pub fn set_phase(&self, phase: CollectorPhase) {
        self.phase.store(phase as u8, Ordering::Release);
    }

    pub fn requested_phase(&self) -> Option<CollectorPhase> {
        let phase = self.requested_phase.load(Ordering::Acquire);
        (phase != PHASE_REQUEST_NONE).then(|| CollectorPhase::from_byte(phase))
    }

    pub fn request_epoch(&self) -> Option<usize> {
        let epoch = self.request_epoch.load(Ordering::Acquire);
        (epoch != 0).then_some(epoch)
    }

    pub fn enable_verification(&self, enabled: bool) {
        self.verification_enabled.store(enabled, Ordering::Release);
    }

    pub fn stats(&self) -> WriteBarrierStats {
        WriteBarrierStats {
            cards_marked: self.stats_cards_marked.load(Ordering::Relaxed),
            cards_already_dirty: self.stats_cards_already_dirty.load(Ordering::Relaxed),
            remembered_set_flushes: self.stats_remembered_set_flushes.load(Ordering::Relaxed),
            satb_enqueues: self.stats_satb_enqueues.load(Ordering::Relaxed),
            verification_failures: self.stats_verification_failures.load(Ordering::Relaxed),
        }
    }

    pub fn mutator_pause_telemetry(&self) -> GcResult<MutatorPauseTelemetry> {
        Ok(lock_mutex(&self.mutator_pause_telemetry, "mutator pause telemetry")?.clone())
    }

    pub fn take_verification_failures(&self) -> GcResult<Vec<String>> {
        let mut failures = lock_mutex(&self.verification_failures, "write barrier verification")?;
        Ok(failures.drain(..).collect())
    }

    pub fn assert_verified_clean(&self) -> GcResult<()> {
        let failures = self.take_verification_failures()?;
        if failures.is_empty() {
            return Ok(());
        }
        Err(format!(
            "write barrier verification recorded {} failure(s): {}",
            failures.len(),
            failures.join(" | ")
        ))
    }

    pub fn register_mutator(&self, mutator_id: u32) -> GcResult<()> {
        let mut handshake = lock_mutex(&self.handshake, "collector handshake")?;
        if handshake.pending.is_some() {
            return Err(format!(
                "cannot register mutator {mutator_id} while a collector phase transition is pending"
            ));
        }
        if handshake
            .mutators
            .insert(mutator_id, RegisteredMutatorState::default())
            .is_some()
        {
            return Err(format!("mutator {mutator_id} is already registered"));
        }
        Ok(())
    }

    pub fn unregister_mutator(&self, mutator_id: u32) -> GcResult<()> {
        let mut handshake = lock_mutex(&self.handshake, "collector handshake")?;
        if handshake.mutators.remove(&mutator_id).is_none() {
            return Err(format!("mutator {mutator_id} is not registered"));
        }
        if let Some(pending) = handshake.pending.as_mut() {
            pending.pending_mutators.remove(&mutator_id);
            pending.acknowledgements.remove(&mutator_id);
        }
        Ok(())
    }

    pub fn registered_mutators(&self) -> GcResult<Vec<u32>> {
        let handshake = lock_mutex(&self.handshake, "collector handshake")?;
        Ok(handshake.mutators.keys().copied().collect())
    }

    pub fn request_stop_the_world_phase(
        &self,
        next_phase: CollectorPhase,
    ) -> GcResult<PhaseTransitionRequest> {
        if !next_phase.requires_stop_the_world_entry() {
            return Err(format!(
                "{next_phase:?} does not enter through a stop-the-world handshake"
            ));
        }

        let current_phase = self.phase();
        if !CollectorPhase::allows_handshake_transition(current_phase, next_phase) {
            return Err(format!(
                "collector may not transition from {current_phase:?} to {next_phase:?} through a stop-the-world handshake"
            ));
        }

        let mut handshake = lock_mutex(&self.handshake, "collector handshake")?;
        if let Some(pending) = handshake.pending.as_ref() {
            return Err(format!(
                "collector already has a pending phase transition {} from {:?} to {:?}",
                pending.epoch, pending.from, pending.to
            ));
        }

        handshake.next_epoch += 1;
        let epoch = handshake.next_epoch;
        let pending_mutators = handshake.mutators.keys().copied().collect::<BTreeSet<_>>();
        let expected_mutators = pending_mutators.len();
        handshake.pending = Some(PendingPhaseTransitionState {
            epoch,
            from: current_phase,
            to: next_phase,
            started_at: Instant::now(),
            pending_mutators,
            acknowledgements: BTreeMap::new(),
        });
        drop(handshake);

        self.request_epoch.store(epoch, Ordering::Release);
        self.requested_phase
            .store(next_phase as u8, Ordering::Release);

        Ok(PhaseTransitionRequest {
            epoch,
            from: current_phase,
            to: next_phase,
            expected_mutators,
        })
    }

    pub fn pending_phase_transition(&self) -> GcResult<Option<PendingPhaseTransition>> {
        let handshake = lock_mutex(&self.handshake, "collector handshake")?;
        Ok(handshake
            .pending
            .as_ref()
            .map(PendingPhaseTransitionState::snapshot))
    }

    pub fn acknowledge_phase_transition(
        &self,
        mutator_id: u32,
        in_native_safe_region: bool,
    ) -> GcResult<PhaseTransitionAck> {
        let mut handshake = lock_mutex(&self.handshake, "collector handshake")?;
        if !handshake.mutators.contains_key(&mutator_id) {
            return Err(format!("mutator {mutator_id} is not registered"));
        }
        let (epoch, phase, pending_mutators, all_acknowledged) = {
            let pending = handshake.pending.as_mut().ok_or_else(|| {
                "collector has no pending phase transition to acknowledge".to_string()
            })?;
            pending.pending_mutators.remove(&mutator_id);
            pending
                .acknowledgements
                .insert(mutator_id, in_native_safe_region);
            (
                pending.epoch,
                pending.to,
                pending.pending_mutators.len(),
                pending.pending_mutators.is_empty(),
            )
        };
        let mutator = handshake
            .mutators
            .get_mut(&mutator_id)
            .expect("checked above");
        mutator.last_acknowledged_epoch = epoch;
        mutator.last_native_safe_region = in_native_safe_region;

        Ok(PhaseTransitionAck {
            epoch,
            phase,
            pending_mutators,
            all_acknowledged,
        })
    }

    pub fn finish_phase_transition(&self, epoch: usize) -> GcResult<CollectorPhase> {
        let mut handshake = lock_mutex(&self.handshake, "collector handshake")?;
        let pending = handshake
            .pending
            .as_ref()
            .ok_or_else(|| "collector has no pending phase transition to finish".to_string())?;
        if pending.epoch != epoch {
            return Err(format!(
                "collector phase transition epoch {} does not match pending epoch {}",
                epoch, pending.epoch
            ));
        }
        if !pending.pending_mutators.is_empty() {
            return Err(format!(
                "collector phase transition {} still waits for {} mutator acknowledgement(s)",
                epoch,
                pending.pending_mutators.len()
            ));
        }
        let next_phase = pending.to;
        let duration = pending.started_at.elapsed();
        handshake.pending = None;
        drop(handshake);

        if let Some(pause_phase) = stop_the_world_pause_phase(next_phase) {
            lock_mutex(&self.mutator_pause_telemetry, "mutator pause telemetry")?
                .record_handshake_wait(pause_phase, duration)?;
        }
        self.phase.store(next_phase as u8, Ordering::Release);
        self.requested_phase
            .store(PHASE_REQUEST_NONE, Ordering::Release);
        self.request_epoch.store(0, Ordering::Release);
        Ok(next_phase)
    }

    pub fn execute_generated_safepoint_poll(
        &self,
        mutator_id: u32,
        kind: GeneratedSafepointPollKind,
        in_native_safe_region: bool,
    ) -> GcResult<GeneratedSafepointPollReport> {
        let started_at = Instant::now();
        let requested_phase = self.requested_phase();
        let acknowledged_transition = if requested_phase.is_some() {
            Some(self.acknowledge_phase_transition(mutator_id, in_native_safe_region)?)
        } else {
            None
        };
        let duration = started_at.elapsed();
        let pause_phase = requested_phase.and_then(stop_the_world_pause_phase);
        lock_mutex(&self.mutator_pause_telemetry, "mutator pause telemetry")?
            .record_generated_poll(
                pause_phase,
                kind,
                duration,
                acknowledged_transition.is_some(),
            )?;
        Ok(GeneratedSafepointPollReport {
            kind,
            requested_phase,
            acknowledged_transition,
            duration,
        })
    }

    pub fn execute_generated_safepoint_poll_symbol(
        &self,
        mutator_id: u32,
        symbol: &str,
        in_native_safe_region: bool,
    ) -> GcResult<GeneratedSafepointPollReport> {
        let kind = GeneratedSafepointPollKind::from_symbol_name(symbol)
            .ok_or_else(|| format!("unknown generated safepoint poll symbol {symbol}"))?;
        self.execute_generated_safepoint_poll(mutator_id, kind, in_native_safe_region)
    }

    pub fn advance_phase(&self, next_phase: CollectorPhase) -> GcResult<()> {
        if next_phase.requires_stop_the_world_entry() {
            return Err(format!(
                "{next_phase:?} must be entered through a stop-the-world handshake"
            ));
        }

        if self.requested_phase().is_some() {
            return Err(
                "collector may not advance phases while a transition request is pending"
                    .to_string(),
            );
        }

        let current_phase = self.phase();
        if !CollectorPhase::allows_direct_transition(current_phase, next_phase) {
            return Err(format!(
                "collector may not advance directly from {current_phase:?} to {next_phase:?}"
            ));
        }

        self.phase.store(next_phase as u8, Ordering::Release);
        Ok(())
    }

    pub fn register_region(
        &self,
        base: usize,
        space: HeapSpace,
        contains_references: bool,
    ) -> GcResult<RegisteredRegion> {
        if base == 0 {
            return Err("GC region base address may not be null".to_string());
        }
        if base % GC_REGION_SIZE != 0 {
            return Err(format!(
                "GC region base 0x{base:x} must be {}-byte aligned",
                GC_REGION_SIZE
            ));
        }
        if matches!(space, HeapSpace::Metadata) && contains_references {
            return Err(
                "metadata regions may not opt into remembered-set reference tracking".to_string(),
            );
        }

        let end = base
            .checked_add(GC_REGION_SIZE)
            .ok_or_else(|| format!("GC region base 0x{base:x} overflows the address space"))?;
        let region_id = RegionId(self.next_region_id.fetch_add(1, Ordering::Relaxed) as u32);
        let registration = RegisteredRegion {
            id: region_id,
            base,
            space,
            contains_references,
        };

        let remembered_set = if space.participates_in_remembered_set() && contains_references {
            Some(RememberedSetRegion::new())
        } else {
            None
        };
        let region = Arc::new(RegionState {
            registration,
            remembered_set,
        });

        let mut registry = write_lock(&self.regions, "GC region registry")?;
        if let Some((_, existing)) = registry.by_base.range(..=base).next_back() {
            let existing_end = region_end(existing.registration.base)?;
            if base < existing_end {
                return Err(format!(
                    "GC region 0x{base:x} overlaps existing region {} at 0x{:x}",
                    existing.registration.id.get(),
                    existing.registration.base
                ));
            }
        }
        if let Some((next_base, _)) = registry.by_base.range(base..).next()
            && end > *next_base
        {
            return Err(format!(
                "GC region 0x{base:x} overlaps the next registered region at 0x{next_base:x}"
            ));
        }

        registry.by_base.insert(base, region.clone());
        registry.by_id.insert(region_id, region);
        Ok(registration)
    }

    pub fn region_for_address(&self, address: usize) -> GcResult<Option<RegisteredRegion>> {
        Ok(self
            .lookup_region_by_address(address)?
            .map(|region| region.registration))
    }

    pub fn region_for_value(&self, value: Value) -> GcResult<Option<RegisteredRegion>> {
        if !is_heap_reference(value) {
            return Ok(None);
        }
        self.region_for_address(decode_heap_reference(value) as usize)
    }

    pub fn card_index_for_slot(
        &self,
        owner_region: RegionId,
        slot_address: *const u8,
    ) -> GcResult<u16> {
        let region = self.lookup_region_by_id(owner_region)?;
        compute_card_index(&region.registration, slot_address as usize)
    }

    pub fn card_state(&self, owner_region: RegionId, card_index: u16) -> GcResult<u8> {
        let region = self.lookup_region_by_id(owner_region)?;
        let remembered_set = region.remembered_set.as_ref().ok_or_else(|| {
            format!(
                "region {} in {:?} does not have a remembered-set card table",
                owner_region.get(),
                region.registration.space
            )
        })?;
        let index = usize::from(card_index);
        if index >= remembered_set.cards.len() {
            return Err(format!(
                "card index {} is out of range for region {}",
                card_index,
                owner_region.get()
            ));
        }
        Ok(remembered_set.cards[index].load(Ordering::Acquire))
    }

    pub fn snapshot_dirty_cards(&self, owner_region: RegionId) -> GcResult<DirtyCardSnapshot> {
        let region = self.lookup_region_by_id(owner_region)?;
        let remembered_set = region.remembered_set.as_ref().ok_or_else(|| {
            format!(
                "region {} in {:?} does not have a remembered-set card table",
                owner_region.get(),
                region.registration.space
            )
        })?;

        let publication_epoch = remembered_set.published_epoch.load(Ordering::Acquire);
        let mut summary = lock_mutex(&remembered_set.dirty_summary, "dirty-card summary")?;
        let cards = summary.iter().copied().collect::<Vec<_>>();
        summary.clear();
        drop(summary);

        for &card_index in &cards {
            remembered_set.cards[usize::from(card_index)]
                .store(CARD_STATE_CLEAN, Ordering::Release);
        }

        Ok(DirtyCardSnapshot {
            region: owner_region,
            cards,
            publication_epoch,
        })
    }

    pub fn snapshot_all_dirty_cards(&self) -> GcResult<Vec<DirtyCardSnapshot>> {
        let regions = read_lock(&self.regions, "GC region registry")?;
        let remembered_set_regions = regions
            .by_id
            .values()
            .filter(|region| region.remembered_set.is_some())
            .map(|region| region.registration.id)
            .collect::<Vec<_>>();
        drop(regions);

        let mut snapshots = Vec::new();
        for region_id in remembered_set_regions {
            let snapshot = self.snapshot_dirty_cards(region_id)?;
            if !snapshot.cards.is_empty() {
                snapshots.push(snapshot);
            }
        }
        Ok(snapshots)
    }

    pub fn remembered_set_slow_path(
        &self,
        mutator: &mut MutatorWriteBarrier,
        owner_region: RegionId,
        slot_address: *const u8,
        precomputed_card_index: u16,
        new_value: Value,
    ) -> GcResult<RememberedSetOutcome> {
        let region = self.lookup_region_by_id(owner_region)?;
        let actual_card_index = compute_card_index(&region.registration, slot_address as usize)?;
        if actual_card_index != precomputed_card_index {
            let message = format!(
                "precomputed card index {} does not match computed index {} for region {}",
                precomputed_card_index,
                actual_card_index,
                owner_region.get()
            );
            self.record_verification_failure(message.clone())?;
            return Err(message);
        }

        self.remembered_set_slow_path_inner(mutator, region, actual_card_index, new_value)
    }

    pub fn satb_pre_write(&self, previous_value: Value) -> GcResult<bool> {
        self.satb_pre_write_from_mutator(0, previous_value)
    }

    pub fn satb_pre_write_from_mutator(
        &self,
        mutator_id: u32,
        previous_value: Value,
    ) -> GcResult<bool> {
        if self.phase() != CollectorPhase::MajorMarking || !is_heap_reference(previous_value) {
            return Ok(false);
        }

        let Some(region) = self.lookup_region_by_value(previous_value)? else {
            return Ok(false);
        };
        if !region.registration.space.participates_in_mark_domain() {
            return Ok(false);
        }

        self.mark_queue.push_from_mutator(
            mutator_id,
            MarkQueueEntry {
                value: previous_value,
                source: MarkQueueSource::SatbPreWrite,
            },
        )?;
        self.stats_satb_enqueues.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    pub fn record_write(
        &self,
        mutator: &mut MutatorWriteBarrier,
        slot_address: *const u8,
        previous_value: Value,
        new_value: Value,
    ) -> GcResult<WriteBarrierOutcome> {
        let region = self
            .lookup_region_by_address(slot_address as usize)?
            .ok_or_else(|| {
                format!(
                    "slot address 0x{:x} does not belong to a registered GC region",
                    slot_address as usize
                )
            })?;

        let card_index = compute_card_index(&region.registration, slot_address as usize)?;
        let satb_enqueued =
            self.satb_pre_write_from_mutator(mutator.mutator_id(), previous_value)?;
        let remembered_set =
            self.remembered_set_slow_path_inner(mutator, region, card_index, new_value)?;
        Ok(WriteBarrierOutcome {
            satb_enqueued,
            remembered_set,
        })
    }

    pub fn drain_mark_queue(&self) -> GcResult<Vec<MarkQueueEntry>> {
        self.mark_queue.drain()
    }

    pub fn mark_queue_len(&self) -> GcResult<usize> {
        self.mark_queue.len()
    }

    pub fn mark_queue_shard_count(&self) -> usize {
        self.mark_queue.shard_count()
    }

    pub fn mark_queue_shard_for_mutator(&self, mutator_id: u32) -> usize {
        self.mark_queue.shard_for_mutator(mutator_id)
    }

    pub fn mark_queue_len_by_shard(&self) -> GcResult<Vec<usize>> {
        self.mark_queue.len_by_shard()
    }

    pub fn drain_mark_queue_shard(&self, shard_index: usize) -> GcResult<Vec<MarkQueueEntry>> {
        self.mark_queue.drain_shard(shard_index)
    }

    pub fn pop_mark_queue_for_collector(
        &self,
        collector_id: u32,
    ) -> GcResult<Option<MarkQueueEntry>> {
        self.mark_queue.pop_for_collector(collector_id)
    }

    fn remembered_set_slow_path_inner(
        &self,
        mutator: &mut MutatorWriteBarrier,
        region: Arc<RegionState>,
        card_index: u16,
        new_value: Value,
    ) -> GcResult<RememberedSetOutcome> {
        let mut outcome = RememberedSetOutcome {
            owner_region: Some(region.registration.id),
            card_index: Some(card_index),
            ..RememberedSetOutcome::default()
        };

        if !region.registration.space.participates_in_remembered_set() {
            return Ok(outcome);
        }

        let Some(target_region) = self.lookup_region_by_value(new_value)? else {
            return Ok(outcome);
        };
        if target_region.registration.space != HeapSpace::Young {
            return Ok(outcome);
        }
        outcome.old_to_young_edge = true;

        let remembered_set = region.remembered_set.as_ref().ok_or_else(|| {
            let message = format!(
                "region {} in {:?} received an old-to-young edge without remembered-set metadata",
                region.registration.id.get(),
                region.registration.space
            );
            message
        })?;
        let index = usize::from(card_index);
        let previous = remembered_set.cards[index].swap(CARD_STATE_DIRTY, Ordering::Relaxed);
        if previous == CARD_STATE_CLEAN {
            outcome.card_marked = true;
            self.stats_cards_marked.fetch_add(1, Ordering::Relaxed);
            if let Some(cards) = mutator.record_dirty_card(region.registration.id, card_index) {
                self.publish_dirty_cards(region.registration.id, cards)?;
                outcome.buffer_flushed = true;
                mutator.flush_count += 1;
            }
        } else {
            outcome.card_already_dirty = true;
            self.stats_cards_already_dirty
                .fetch_add(1, Ordering::Relaxed);
        }

        Ok(outcome)
    }

    fn publish_dirty_cards(&self, owner_region: RegionId, cards: Vec<u16>) -> GcResult<()> {
        if cards.is_empty() {
            return Ok(());
        }

        let region = self.lookup_region_by_id(owner_region)?;
        let remembered_set = region.remembered_set.as_ref().ok_or_else(|| {
            format!(
                "region {} in {:?} does not have a remembered-set card table",
                owner_region.get(),
                region.registration.space
            )
        })?;

        let mut summary = lock_mutex(&remembered_set.dirty_summary, "dirty-card summary")?;
        for card_index in cards {
            summary.insert(card_index);
        }
        drop(summary);

        remembered_set
            .published_epoch
            .fetch_add(1, Ordering::Release);
        self.stats_remembered_set_flushes
            .fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn lookup_region_by_id(&self, region_id: RegionId) -> GcResult<Arc<RegionState>> {
        let registry = read_lock(&self.regions, "GC region registry")?;
        registry
            .by_id
            .get(&region_id)
            .cloned()
            .ok_or_else(|| format!("unknown GC region id {}", region_id.get()))
    }

    fn lookup_region_by_value(&self, value: Value) -> GcResult<Option<Arc<RegionState>>> {
        if !is_heap_reference(value) {
            return Ok(None);
        }
        self.lookup_region_by_address(decode_heap_reference(value) as usize)
    }

    fn lookup_region_by_address(&self, address: usize) -> GcResult<Option<Arc<RegionState>>> {
        let registry = read_lock(&self.regions, "GC region registry")?;
        let region = registry
            .by_base
            .range(..=address)
            .next_back()
            .and_then(|(_, region)| {
                let end = region_end(region.registration.base).ok()?;
                (address < end).then(|| region.clone())
            });
        Ok(region)
    }

    fn record_verification_failure(&self, message: String) -> GcResult<()> {
        if !self.verification_enabled.load(Ordering::Acquire) {
            return Ok(());
        }

        let mut failures = lock_mutex(&self.verification_failures, "write barrier verification")?;
        failures.push(message);
        self.stats_verification_failures
            .fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

pub fn invoke_satb_pre_write_slow_path(
    barriers: &WriteBarrierSet,
    mutator_id: u32,
    previous_value: Value,
) -> GcResult<bool> {
    barriers.satb_pre_write_from_mutator(mutator_id, previous_value)
}

pub fn invoke_remembered_set_slow_path(
    barriers: &WriteBarrierSet,
    mutator: &mut MutatorWriteBarrier,
    owner_region: RegionId,
    slot_address: *const u8,
    precomputed_card_index: u16,
    new_value: Value,
) -> GcResult<RememberedSetOutcome> {
    barriers.remembered_set_slow_path(
        mutator,
        owner_region,
        slot_address,
        precomputed_card_index,
        new_value,
    )
}

fn execute_generated_safepoint_poll_entry(
    thread_state: *mut c_void,
    kind: GeneratedSafepointPollKind,
) -> Value {
    let thread = NonNull::new(thread_state.cast::<RuntimeThreadState>())
        .unwrap_or_else(|| panic!("generated safepoint poll requires a non-null RuntimeThreadState"));
    let thread = unsafe { thread.as_ref() };
    let (mutator_id, barriers): (u32, &WriteBarrierSet) = thread
        .generated_safepoint_context()
        .unwrap_or_else(|| panic!("generated safepoint poll requires installed mutator context"));
    barriers
        .execute_generated_safepoint_poll(mutator_id, kind, thread.in_native_safe_region())
        .unwrap_or_else(|error| panic!("generated safepoint poll failed: {error}"));
    0
}

#[unsafe(export_name = "ts4.gc.poll.allocation_slow_path")]
pub extern "C" fn generated_safepoint_poll_allocation_slow_path(
    thread_state: *mut c_void,
) -> Value {
    execute_generated_safepoint_poll_entry(thread_state, GeneratedSafepointPollKind::AllocationSlowPath)
}

#[unsafe(export_name = "ts4.gc.poll.explicit")]
pub extern "C" fn generated_safepoint_poll_explicit(thread_state: *mut c_void) -> Value {
    execute_generated_safepoint_poll_entry(thread_state, GeneratedSafepointPollKind::Explicit)
}

#[unsafe(export_name = "ts4.gc.poll.loop_backedge")]
pub extern "C" fn generated_safepoint_poll_loop_backedge(thread_state: *mut c_void) -> Value {
    execute_generated_safepoint_poll_entry(thread_state, GeneratedSafepointPollKind::LoopBackedge)
}

pub fn generated_safepoint_poll_entry_address(kind: GeneratedSafepointPollKind) -> usize {
    match kind {
        GeneratedSafepointPollKind::AllocationSlowPath => {
            generated_safepoint_poll_allocation_slow_path as usize
        }
        GeneratedSafepointPollKind::Explicit => generated_safepoint_poll_explicit as usize,
        GeneratedSafepointPollKind::LoopBackedge => {
            generated_safepoint_poll_loop_backedge as usize
        }
    }
}

fn compute_card_index(region: &RegisteredRegion, slot_address: usize) -> GcResult<u16> {
    let end = region_end(region.base)?;
    if !(region.base..end).contains(&slot_address) {
        return Err(format!(
            "slot address 0x{slot_address:x} falls outside region {} at 0x{:x}",
            region.id.get(),
            region.base
        ));
    }

    let index = (slot_address - region.base) / GC_CARD_SIZE;
    u16::try_from(index).map_err(|_| {
        format!(
            "card index {} for region {} does not fit in u16",
            index,
            region.id.get()
        )
    })
}

fn region_end(base: usize) -> GcResult<usize> {
    base.checked_add(GC_REGION_SIZE)
        .ok_or_else(|| format!("GC region base 0x{base:x} overflows the address space"))
}

fn stop_the_world_pause_phase(phase: CollectorPhase) -> Option<GcPausePhase> {
    match phase {
        CollectorPhase::MinorPreparing => Some(GcPausePhase::MinorStopTheWorld),
        CollectorPhase::MajorMarking => Some(GcPausePhase::MajorInitialMark),
        CollectorPhase::MajorRemark => Some(GcPausePhase::MajorRemark),
        CollectorPhase::Idle | CollectorPhase::Sweeping => None,
    }
}

fn lock_mutex<'a, T>(mutex: &'a Mutex<T>, label: &str) -> GcResult<std::sync::MutexGuard<'a, T>> {
    mutex.lock().map_err(|_| format!("{label} mutex poisoned"))
}

fn read_lock<'a, T>(
    lock: &'a RwLock<T>,
    label: &str,
) -> GcResult<std::sync::RwLockReadGuard<'a, T>> {
    lock.read()
        .map_err(|_| format!("{label} read lock poisoned"))
}

fn write_lock<'a, T>(
    lock: &'a RwLock<T>,
    label: &str,
) -> GcResult<std::sync::RwLockWriteGuard<'a, T>> {
    lock.write()
        .map_err(|_| format!("{label} write lock poisoned"))
}
