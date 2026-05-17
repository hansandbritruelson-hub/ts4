use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::BTreeSet;
use std::mem::size_of;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use ts4::runtime::gc::handle_scope::RuntimeThreadState;
use ts4::runtime::gc::tracing_descriptor::{
    HeapObject, UNDEFINED_VALUE, Value, encode_heap_object,
};
use ts4::runtime::gc::write_barrier::{
    CARD_STATE_CLEAN, CARD_STATE_DIRTY, CollectorPhase, GC_CARD_SIZE, GC_REGION_SIZE,
    GeneratedSafepointPollKind, HeapSpace, MarkQueueEntry, MarkQueueSource, MutatorWriteBarrier,
    WriteBarrierSet, WriteBarrierStats, generated_safepoint_poll_allocation_slow_path,
    generated_safepoint_poll_explicit,
};

const VALUE_SLOTS_PER_CARD: usize = GC_CARD_SIZE / size_of::<Value>();
const WORKLOAD_OBJECT_STRIDE: usize = 32;
const WORKLOAD_OBJECT_BASE_OFFSET: usize = 128;

struct AlignedRegion {
    ptr: NonNull<u8>,
    layout: Layout,
}

impl AlignedRegion {
    fn new() -> Self {
        let layout = Layout::from_size_align(GC_REGION_SIZE, GC_REGION_SIZE)
            .expect("region layout should be valid");
        let ptr = unsafe { alloc_zeroed(layout) };
        let ptr = NonNull::new(ptr).expect("aligned region allocation should succeed");
        Self { ptr, layout }
    }

    fn base(&self) -> usize {
        self.ptr.as_ptr() as usize
    }

    fn value_slot(&self, offset: usize) -> *mut Value {
        assert!(offset + size_of::<Value>() <= GC_REGION_SIZE);
        unsafe { self.ptr.as_ptr().add(offset).cast::<Value>() }
    }

    fn heap_object(&self, offset: usize) -> *mut HeapObject {
        assert!(offset + size_of::<HeapObject>() <= GC_REGION_SIZE);
        unsafe { self.ptr.as_ptr().add(offset).cast::<HeapObject>() }
    }
}

impl Drop for AlignedRegion {
    fn drop(&mut self) {
        unsafe {
            dealloc(self.ptr.as_ptr(), self.layout);
        }
    }
}

#[derive(Clone, Copy)]
struct WorkItem {
    slot_address: usize,
    previous_value: Value,
    new_value: Value,
    card_index: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExhaustiveWorkItem {
    slot_address: usize,
    previous_value: Value,
    new_value: Value,
    card_index: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExhaustiveAction {
    Write(usize),
    Flush(usize),
    Snapshot,
    DrainMarkQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExhaustiveWriteExpectation {
    card_index: u16,
    satb_enqueued: bool,
    card_marked: bool,
    card_already_dirty: bool,
    buffer_flushed: bool,
}

#[derive(Clone, Debug)]
struct ExhaustiveScenario {
    work: Vec<Vec<ExhaustiveWorkItem>>,
    cards: Vec<u16>,
    dirty_card_capacity: usize,
    queue_shards: usize,
}

impl ExhaustiveScenario {
    fn total_writes(&self) -> usize {
        self.work.iter().map(Vec::len).sum()
    }

    fn reset_slots(&self) {
        for items in &self.work {
            for item in items {
                unsafe {
                    *(item.slot_address as *mut Value) = item.previous_value;
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct ExhaustiveModel {
    next_write: Vec<usize>,
    dirty_cards: BTreeSet<u16>,
    published_cards: BTreeSet<u16>,
    buffered_cards: Vec<Vec<u16>>,
    pending_satb: Vec<Value>,
    flush_counts: Vec<usize>,
    stats: WriteBarrierStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ExhaustiveStatsKey {
    cards_marked: usize,
    cards_already_dirty: usize,
    remembered_set_flushes: usize,
    satb_enqueues: usize,
    verification_failures: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ExhaustiveStateKey {
    next_write: Vec<usize>,
    dirty_cards: Vec<u16>,
    published_cards: Vec<u16>,
    buffered_cards: Vec<Vec<u16>>,
    pending_satb: Vec<Value>,
    flush_counts: Vec<usize>,
    stats: ExhaustiveStatsKey,
}

impl ExhaustiveModel {
    fn new(mutators: usize) -> Self {
        Self {
            next_write: vec![0; mutators],
            dirty_cards: BTreeSet::new(),
            published_cards: BTreeSet::new(),
            buffered_cards: vec![Vec::new(); mutators],
            pending_satb: Vec::new(),
            flush_counts: vec![0; mutators],
            stats: WriteBarrierStats::default(),
        }
    }

    fn state_key(&self) -> ExhaustiveStateKey {
        ExhaustiveStateKey {
            next_write: self.next_write.clone(),
            dirty_cards: self.dirty_cards.iter().copied().collect(),
            published_cards: self.published_cards.iter().copied().collect(),
            buffered_cards: self.buffered_cards.clone(),
            pending_satb: self.pending_satb.clone(),
            flush_counts: self.flush_counts.clone(),
            stats: ExhaustiveStatsKey {
                cards_marked: self.stats.cards_marked,
                cards_already_dirty: self.stats.cards_already_dirty,
                remembered_set_flushes: self.stats.remembered_set_flushes,
                satb_enqueues: self.stats.satb_enqueues,
                verification_failures: self.stats.verification_failures,
            },
        }
    }

    fn available_actions(&self, scenario: &ExhaustiveScenario) -> Vec<ExhaustiveAction> {
        let mut actions = Vec::new();
        for mutator_index in 0..scenario.work.len() {
            if self.next_write[mutator_index] < scenario.work[mutator_index].len() {
                actions.push(ExhaustiveAction::Write(mutator_index));
            }
        }
        for mutator_index in 0..scenario.work.len() {
            if !self.buffered_cards[mutator_index].is_empty() {
                actions.push(ExhaustiveAction::Flush(mutator_index));
            }
        }
        if !self.published_cards.is_empty() {
            actions.push(ExhaustiveAction::Snapshot);
        }
        if !self.pending_satb.is_empty() {
            actions.push(ExhaustiveAction::DrainMarkQueue);
        }
        actions
    }

    fn apply_write(
        &mut self,
        scenario: &ExhaustiveScenario,
        mutator_index: usize,
    ) -> ExhaustiveWriteExpectation {
        let item = scenario.work[mutator_index][self.next_write[mutator_index]];
        self.next_write[mutator_index] += 1;

        self.pending_satb.push(item.previous_value);
        self.stats.satb_enqueues += 1;

        let was_clean = self.dirty_cards.insert(item.card_index);
        let mut buffer_flushed = false;
        if was_clean {
            self.stats.cards_marked += 1;
            let buffer = &mut self.buffered_cards[mutator_index];
            buffer.push(item.card_index);
            if buffer.len() >= scenario.dirty_card_capacity {
                self.flush_mutator(mutator_index);
                buffer_flushed = true;
            }
        } else {
            self.stats.cards_already_dirty += 1;
        }

        ExhaustiveWriteExpectation {
            card_index: item.card_index,
            satb_enqueued: true,
            card_marked: was_clean,
            card_already_dirty: !was_clean,
            buffer_flushed,
        }
    }

    fn flush_mutator(&mut self, mutator_index: usize) -> usize {
        if self.buffered_cards[mutator_index].is_empty() {
            return 0;
        }
        let cards = std::mem::take(&mut self.buffered_cards[mutator_index]);
        self.published_cards.extend(cards);
        self.flush_counts[mutator_index] += 1;
        self.stats.remembered_set_flushes += 1;
        1
    }

    fn snapshot(&mut self) -> Vec<u16> {
        let cards = self.published_cards.iter().copied().collect::<Vec<_>>();
        for &card_index in &cards {
            self.dirty_cards.remove(&card_index);
        }
        self.published_cards.clear();
        cards
    }

    fn drain_mark_queue(&mut self) -> Vec<Value> {
        let drained = sorted_values(std::mem::take(&mut self.pending_satb));
        drained
    }
}

fn sorted_values(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_unstable();
    values
}

fn collect_exhaustive_schedules(
    scenario: &ExhaustiveScenario,
    model: &ExhaustiveModel,
    prefix: &mut Vec<ExhaustiveAction>,
    schedules: &mut Vec<Vec<ExhaustiveAction>>,
    visited: &mut BTreeSet<ExhaustiveStateKey>,
) {
    if !visited.insert(model.state_key()) {
        return;
    }

    let actions = model.available_actions(scenario);
    if actions.is_empty() {
        debug_assert!(model.dirty_cards.is_empty());
        schedules.push(prefix.clone());
        return;
    }

    for action in actions {
        let mut next = model.clone();
        match action {
            ExhaustiveAction::Write(mutator_index) => {
                next.apply_write(scenario, mutator_index);
            }
            ExhaustiveAction::Flush(mutator_index) => {
                let flushed = next.flush_mutator(mutator_index);
                debug_assert_eq!(flushed, 1);
            }
            ExhaustiveAction::Snapshot => {
                debug_assert!(!next.snapshot().is_empty());
            }
            ExhaustiveAction::DrainMarkQueue => {
                debug_assert!(!next.drain_mark_queue().is_empty());
            }
        }
        prefix.push(action);
        collect_exhaustive_schedules(scenario, &next, prefix, schedules, visited);
        prefix.pop();
    }
}

fn build_exhaustive_scenario(
    old_owner: &AlignedRegion,
    old_source: &AlignedRegion,
    young: &AlignedRegion,
) -> ExhaustiveScenario {
    let item = |card_index: u16, slot_in_card: usize, object_index: usize| {
        let slot_offset =
            usize::from(card_index) * GC_CARD_SIZE + slot_in_card * size_of::<Value>();
        let object_offset = WORKLOAD_OBJECT_BASE_OFFSET + object_index * WORKLOAD_OBJECT_STRIDE;
        ExhaustiveWorkItem {
            slot_address: old_owner.value_slot(slot_offset) as usize,
            previous_value: encode_heap_object(old_source.heap_object(object_offset)),
            new_value: encode_heap_object(young.heap_object(object_offset)),
            card_index,
        }
    };

    ExhaustiveScenario {
        work: vec![
            vec![item(0, 0, 0), item(1, 0, 1)],
            vec![item(0, 1, 2), item(2, 0, 3)],
        ],
        cards: vec![0, 1, 2],
        dirty_card_capacity: 2,
        queue_shards: 2,
    }
}

fn replay_exhaustive_schedule(
    scenario: &ExhaustiveScenario,
    schedule: &[ExhaustiveAction],
    young: &AlignedRegion,
    old_owner: &AlignedRegion,
    old_source: &AlignedRegion,
) -> Result<(), String> {
    scenario.reset_slots();

    let barriers = WriteBarrierSet::with_mark_queue_shards(scenario.queue_shards);
    barriers.enable_verification(true);
    barriers.set_phase(CollectorPhase::MajorMarking);
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    let old_owner_region = barriers.register_region(old_owner.base(), HeapSpace::Old, true)?;
    barriers.register_region(old_source.base(), HeapSpace::Old, true)?;

    let mut mutators = (0..scenario.work.len())
        .map(|index| MutatorWriteBarrier::new((index + 1) as u32, scenario.dirty_card_capacity))
        .collect::<Vec<_>>();
    let mut model = ExhaustiveModel::new(scenario.work.len());

    for &action in schedule {
        match action {
            ExhaustiveAction::Write(mutator_index) => {
                let item = scenario.work[mutator_index][model.next_write[mutator_index]];
                let expected = model.apply_write(scenario, mutator_index);
                let outcome = barriers.record_write(
                    &mut mutators[mutator_index],
                    item.slot_address as *const u8,
                    item.previous_value,
                    item.new_value,
                )?;
                assert_eq!(outcome.satb_enqueued, expected.satb_enqueued);
                assert_eq!(
                    outcome.remembered_set.owner_region,
                    Some(old_owner_region.id)
                );
                assert_eq!(outcome.remembered_set.card_index, Some(expected.card_index));
                assert!(outcome.remembered_set.old_to_young_edge);
                assert_eq!(outcome.remembered_set.card_marked, expected.card_marked);
                assert_eq!(
                    outcome.remembered_set.card_already_dirty,
                    expected.card_already_dirty
                );
                assert_eq!(
                    outcome.remembered_set.buffer_flushed,
                    expected.buffer_flushed
                );
                unsafe {
                    *(item.slot_address as *mut Value) = item.new_value;
                }
            }
            ExhaustiveAction::Flush(mutator_index) => {
                let expected = model.flush_mutator(mutator_index);
                let actual = mutators[mutator_index].flush_all(&barriers)?;
                assert_eq!(actual, expected);
            }
            ExhaustiveAction::Snapshot => {
                let expected = model.snapshot();
                let actual = barriers.snapshot_dirty_cards(old_owner_region.id)?;
                assert_eq!(actual.region, old_owner_region.id);
                assert_eq!(actual.cards, expected);
                assert!(actual.publication_epoch > 0);
            }
            ExhaustiveAction::DrainMarkQueue => {
                let expected = model.drain_mark_queue();
                let actual = barriers
                    .drain_mark_queue()?
                    .into_iter()
                    .map(|entry| {
                        assert_eq!(entry.source, MarkQueueSource::SatbPreWrite);
                        entry.value
                    })
                    .collect::<Vec<_>>();
                assert_eq!(sorted_values(actual), expected);
            }
        }

        assert_eq!(barriers.mark_queue_len()?, model.pending_satb.len());
        assert_eq!(barriers.stats(), model.stats);
    }

    assert_eq!(barriers.mark_queue_len()?, 0);
    assert!(barriers.drain_mark_queue()?.is_empty());
    let empty_snapshot = barriers.snapshot_dirty_cards(old_owner_region.id)?;
    assert!(empty_snapshot.cards.is_empty());
    for &card_index in &scenario.cards {
        assert_eq!(
            barriers.card_state(old_owner_region.id, card_index)?,
            CARD_STATE_CLEAN
        );
    }
    assert_eq!(barriers.stats(), model.stats);
    for (mutator_index, mutator) in mutators.iter().enumerate() {
        assert_eq!(mutator.flush_count(), model.flush_counts[mutator_index]);
    }
    barriers.assert_verified_clean()?;
    Ok(())
}

fn expect_error<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.expect_err("expected an error");
    assert!(
        error.contains(needle),
        "expected error containing {needle:?}, got {error:?}"
    );
}

fn build_hostile_workload(
    mutators: usize,
    writes_per_mutator: usize,
    hot_cards: usize,
    old_owner: &AlignedRegion,
    old_source: &AlignedRegion,
    young: &AlignedRegion,
) -> Result<(Vec<Vec<WorkItem>>, Vec<u16>), String> {
    if mutators == 0 || writes_per_mutator == 0 || hot_cards == 0 {
        return Err("hostile workload dimensions must be non-zero".into());
    }

    let total_writes = mutators
        .checked_mul(writes_per_mutator)
        .ok_or_else(|| "hostile workload size overflowed".to_string())?;
    let slot_capacity = hot_cards
        .checked_mul(VALUE_SLOTS_PER_CARD)
        .ok_or_else(|| "hostile workload hot-card capacity overflowed".to_string())?;
    if total_writes > slot_capacity {
        return Err(format!(
            "hostile workload requested {total_writes} writes but only {slot_capacity} unique hot-card slots exist"
        ));
    }

    let object_capacity = (GC_REGION_SIZE - WORKLOAD_OBJECT_BASE_OFFSET) / WORKLOAD_OBJECT_STRIDE;
    if total_writes > object_capacity {
        return Err(format!(
            "hostile workload requested {total_writes} backing objects but only {object_capacity} fit in one region"
        ));
    }

    let mut work = vec![Vec::with_capacity(writes_per_mutator); mutators];
    let mut expected_cards = BTreeSet::new();
    for global_index in 0..total_writes {
        let mutator_index = global_index % mutators;
        let card_index = (global_index % hot_cards) as u16;
        let slot_in_card = (global_index / hot_cards) % VALUE_SLOTS_PER_CARD;
        let slot_offset =
            usize::from(card_index) * GC_CARD_SIZE + slot_in_card * size_of::<Value>();
        let object_offset = WORKLOAD_OBJECT_BASE_OFFSET + global_index * WORKLOAD_OBJECT_STRIDE;

        let previous_value = encode_heap_object(old_source.heap_object(object_offset));
        let new_value = encode_heap_object(young.heap_object(object_offset));
        let slot = old_owner.value_slot(slot_offset);
        unsafe {
            *slot = previous_value;
        }

        work[mutator_index].push(WorkItem {
            slot_address: slot as usize,
            previous_value,
            new_value,
            card_index,
        });
        expected_cards.insert(card_index);
    }

    Ok((work, expected_cards.into_iter().collect()))
}

#[test]
fn old_to_young_store_marks_card_once_until_snapshot() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.enable_verification(true);
    let mut mutator = MutatorWriteBarrier::new(1, 8);

    let young = AlignedRegion::new();
    let old = AlignedRegion::new();
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    let old_region = barriers.register_region(old.base(), HeapSpace::Old, true)?;

    let card_index = 3u16;
    let slot = old.value_slot(usize::from(card_index) * GC_CARD_SIZE + 8);
    let young_value = encode_heap_object(young.heap_object(128));
    unsafe {
        *slot = young_value;
    }

    let first = barriers.record_write(
        &mut mutator,
        slot.cast::<u8>(),
        UNDEFINED_VALUE,
        young_value,
    )?;
    assert_eq!(first.remembered_set.owner_region, Some(old_region.id));
    assert_eq!(first.remembered_set.card_index, Some(card_index));
    assert!(first.remembered_set.old_to_young_edge);
    assert!(first.remembered_set.card_marked);
    assert!(!first.remembered_set.card_already_dirty);
    assert_eq!(
        barriers.card_state(old_region.id, card_index)?,
        CARD_STATE_DIRTY
    );

    let second =
        barriers.record_write(&mut mutator, slot.cast::<u8>(), young_value, young_value)?;
    assert!(second.remembered_set.old_to_young_edge);
    assert!(!second.remembered_set.card_marked);
    assert!(second.remembered_set.card_already_dirty);

    assert_eq!(mutator.flush_all(&barriers)?, 1);
    let snapshot = barriers.snapshot_dirty_cards(old_region.id)?;
    assert_eq!(snapshot.region, old_region.id);
    assert_eq!(snapshot.cards, vec![card_index]);
    assert!(snapshot.publication_epoch > 0);
    assert_eq!(
        barriers.card_state(old_region.id, card_index)?,
        CARD_STATE_CLEAN
    );

    let third = barriers.record_write(&mut mutator, slot.cast::<u8>(), young_value, young_value)?;
    assert!(third.remembered_set.card_marked);
    barriers.assert_verified_clean()?;
    Ok(())
}

#[test]
fn dirty_card_buffers_flush_at_capacity_and_publish_sorted_snapshots() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.enable_verification(true);
    let mut mutator = MutatorWriteBarrier::new(7, 1);

    let young = AlignedRegion::new();
    let old = AlignedRegion::new();
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    let old_region = barriers.register_region(old.base(), HeapSpace::Old, true)?;

    let card_a = 0u16;
    let card_b = 5u16;
    let slot_a = old.value_slot(usize::from(card_a) * GC_CARD_SIZE + 8);
    let slot_b = old.value_slot(usize::from(card_b) * GC_CARD_SIZE + 8);
    let young_a = encode_heap_object(young.heap_object(64));
    let young_b = encode_heap_object(young.heap_object(512));

    let first =
        barriers.record_write(&mut mutator, slot_a.cast::<u8>(), UNDEFINED_VALUE, young_a)?;
    let second =
        barriers.record_write(&mut mutator, slot_b.cast::<u8>(), UNDEFINED_VALUE, young_b)?;
    assert!(first.remembered_set.buffer_flushed);
    assert!(second.remembered_set.buffer_flushed);

    let snapshot = barriers.snapshot_dirty_cards(old_region.id)?;
    assert_eq!(snapshot.cards, vec![card_a, card_b]);

    let stats = barriers.stats();
    assert_eq!(stats.cards_marked, 2);
    assert_eq!(stats.remembered_set_flushes, 2);
    assert_eq!(mutator.flush_count(), 2);
    barriers.assert_verified_clean()?;
    Ok(())
}

#[test]
fn satb_pre_write_enqueues_previous_mark_domain_reference() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.enable_verification(true);
    barriers.set_phase(CollectorPhase::MajorMarking);
    let mut mutator = MutatorWriteBarrier::new(2, 8);

    let young = AlignedRegion::new();
    let old = AlignedRegion::new();
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    barriers.register_region(old.base(), HeapSpace::Old, true)?;

    let slot = old.value_slot(GC_CARD_SIZE + 8);
    let previous = encode_heap_object(old.heap_object(128));
    let young_value = encode_heap_object(young.heap_object(256));
    let outcome = barriers.record_write(&mut mutator, slot.cast::<u8>(), previous, young_value)?;
    assert!(outcome.satb_enqueued);
    assert!(outcome.remembered_set.old_to_young_edge);

    let queued = barriers.drain_mark_queue()?;
    assert_eq!(
        queued,
        vec![MarkQueueEntry {
            value: previous,
            source: MarkQueueSource::SatbPreWrite,
        }]
    );
    assert_eq!(barriers.stats().satb_enqueues, 1);
    barriers.assert_verified_clean()?;
    Ok(())
}

#[test]
fn non_mark_domain_pre_state_and_young_owner_skip_barrier_side_effects() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.enable_verification(true);
    barriers.set_phase(CollectorPhase::MajorMarking);
    let mut mutator = MutatorWriteBarrier::new(3, 8);

    let young = AlignedRegion::new();
    let old = AlignedRegion::new();
    let young_region = barriers.register_region(young.base(), HeapSpace::Young, true)?;
    barriers.register_region(old.base(), HeapSpace::Old, true)?;

    let slot = young.value_slot(GC_CARD_SIZE + 16);
    let previous = encode_heap_object(young.heap_object(128));
    let new_value = encode_heap_object(old.heap_object(256));
    let outcome = barriers.record_write(&mut mutator, slot.cast::<u8>(), previous, new_value)?;
    assert!(!outcome.satb_enqueued);
    assert_eq!(outcome.remembered_set.owner_region, Some(young_region.id));
    assert!(!outcome.remembered_set.old_to_young_edge);
    assert!(barriers.drain_mark_queue()?.is_empty());
    barriers.assert_verified_clean()?;
    Ok(())
}

#[test]
fn verification_mode_rejects_mismatched_precomputed_card_index() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.enable_verification(true);
    let mut mutator = MutatorWriteBarrier::new(4, 8);

    let young = AlignedRegion::new();
    let old = AlignedRegion::new();
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    let old_region = barriers.register_region(old.base(), HeapSpace::Old, true)?;

    let slot = old.value_slot(GC_CARD_SIZE * 2 + 8);
    let young_value = encode_heap_object(young.heap_object(96));
    let actual_card_index = barriers.card_index_for_slot(old_region.id, slot.cast::<u8>())?;

    expect_error(
        barriers.remembered_set_slow_path(
            &mut mutator,
            old_region.id,
            slot.cast::<u8>(),
            actual_card_index + 1,
            young_value,
        ),
        "precomputed card index",
    );

    let failures = barriers.take_verification_failures()?;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("precomputed card index"));
    Ok(())
}

#[test]
fn satb_mark_queue_shards_by_mutator_and_collectors_probe_round_robin() -> Result<(), String> {
    let barriers = WriteBarrierSet::with_mark_queue_shards(4);
    barriers.enable_verification(true);
    barriers.set_phase(CollectorPhase::MajorMarking);

    let old_a = AlignedRegion::new();
    let old_b = AlignedRegion::new();
    barriers.register_region(old_a.base(), HeapSpace::Old, true)?;
    barriers.register_region(old_b.base(), HeapSpace::Old, true)?;

    let value_a = encode_heap_object(old_a.heap_object(64));
    let value_b = encode_heap_object(old_a.heap_object(128));
    let value_c = encode_heap_object(old_b.heap_object(64));

    assert!(barriers.satb_pre_write_from_mutator(1, value_a)?);
    assert!(barriers.satb_pre_write_from_mutator(2, value_b)?);
    assert!(barriers.satb_pre_write_from_mutator(5, value_c)?);

    assert_eq!(barriers.mark_queue_shard_count(), 4);
    assert_eq!(barriers.mark_queue_shard_for_mutator(1), 1);
    assert_eq!(barriers.mark_queue_shard_for_mutator(5), 1);
    assert_eq!(barriers.mark_queue_len_by_shard()?, vec![0, 2, 1, 0]);

    let first = barriers
        .pop_mark_queue_for_collector(2)?
        .expect("collector 2 should start on shard 2");
    assert_eq!(
        first,
        MarkQueueEntry {
            value: value_b,
            source: MarkQueueSource::SatbPreWrite,
        }
    );

    let second = barriers
        .pop_mark_queue_for_collector(0)?
        .expect("collector 0 should steal from shard 1");
    assert_eq!(
        second,
        MarkQueueEntry {
            value: value_a,
            source: MarkQueueSource::SatbPreWrite,
        }
    );

    let third = barriers
        .pop_mark_queue_for_collector(0)?
        .expect("collector 0 should keep draining shard 1");
    assert_eq!(
        third,
        MarkQueueEntry {
            value: value_c,
            source: MarkQueueSource::SatbPreWrite,
        }
    );

    assert!(barriers.pop_mark_queue_for_collector(1)?.is_none());
    assert_eq!(barriers.mark_queue_len()?, 0);
    barriers.assert_verified_clean()?;
    Ok(())
}

#[test]
fn stop_the_world_phase_transitions_wait_for_registered_mutator_acks() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.register_mutator(11)?;
    barriers.register_mutator(27)?;

    let mark_start = barriers.request_stop_the_world_phase(CollectorPhase::MajorMarking)?;
    assert_eq!(mark_start.from, CollectorPhase::Idle);
    assert_eq!(mark_start.to, CollectorPhase::MajorMarking);
    assert_eq!(mark_start.expected_mutators, 2);
    assert_eq!(barriers.phase(), CollectorPhase::Idle);
    assert_eq!(
        barriers.requested_phase(),
        Some(CollectorPhase::MajorMarking)
    );
    assert_eq!(barriers.request_epoch(), Some(mark_start.epoch));

    let pending = barriers
        .pending_phase_transition()?
        .expect("mark transition should be pending");
    assert_eq!(pending.pending_mutators, vec![11, 27]);
    assert!(pending.acknowledged_mutators.is_empty());

    let first_ack = barriers.acknowledge_phase_transition(11, false)?;
    assert_eq!(first_ack.epoch, mark_start.epoch);
    assert_eq!(first_ack.phase, CollectorPhase::MajorMarking);
    assert_eq!(first_ack.pending_mutators, 1);
    assert!(!first_ack.all_acknowledged);
    expect_error(
        barriers.finish_phase_transition(mark_start.epoch),
        "still waits for 1 mutator acknowledgement",
    );

    let second_ack = barriers.acknowledge_phase_transition(27, true)?;
    assert!(second_ack.all_acknowledged);
    let pending = barriers
        .pending_phase_transition()?
        .expect("mark transition should still be inspectable before finish");
    assert!(pending.pending_mutators.is_empty());
    assert_eq!(pending.acknowledged_mutators, vec![11, 27]);
    assert_eq!(pending.native_safe_mutators, vec![27]);

    assert_eq!(
        barriers.finish_phase_transition(mark_start.epoch)?,
        CollectorPhase::MajorMarking
    );
    assert_eq!(barriers.phase(), CollectorPhase::MajorMarking);
    assert_eq!(barriers.requested_phase(), None);
    assert_eq!(barriers.request_epoch(), None);

    let remark = barriers.request_stop_the_world_phase(CollectorPhase::MajorRemark)?;
    barriers.acknowledge_phase_transition(11, true)?;
    barriers.acknowledge_phase_transition(27, true)?;
    assert_eq!(
        barriers.finish_phase_transition(remark.epoch)?,
        CollectorPhase::MajorRemark
    );
    barriers.advance_phase(CollectorPhase::Sweeping)?;
    barriers.advance_phase(CollectorPhase::Idle)?;
    Ok(())
}

#[test]
fn unregistering_a_mutator_shrinks_pending_phase_handshakes() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.register_mutator(1)?;
    barriers.register_mutator(2)?;

    let request = barriers.request_stop_the_world_phase(CollectorPhase::MinorPreparing)?;
    barriers.acknowledge_phase_transition(1, false)?;
    barriers.unregister_mutator(2)?;

    let pending = barriers
        .pending_phase_transition()?
        .expect("minor-preparing transition should remain pending until finish");
    assert!(pending.pending_mutators.is_empty());
    assert_eq!(pending.acknowledged_mutators, vec![1]);

    assert_eq!(
        barriers.finish_phase_transition(request.epoch)?,
        CollectorPhase::MinorPreparing
    );
    barriers.advance_phase(CollectorPhase::Idle)?;
    Ok(())
}

#[test]
fn generated_safepoint_polls_and_handshakes_record_mutator_pause_telemetry() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.register_mutator(7)?;
    barriers.register_mutator(11)?;

    let request = barriers.request_stop_the_world_phase(CollectorPhase::MajorMarking)?;
    let first = barriers.execute_generated_safepoint_poll_symbol(
        7,
        GeneratedSafepointPollKind::AllocationSlowPath.symbol_name(),
        false,
    )?;
    assert_eq!(first.kind, GeneratedSafepointPollKind::AllocationSlowPath);
    assert_eq!(first.requested_phase, Some(CollectorPhase::MajorMarking));
    assert_eq!(
        first
            .acknowledged_transition
            .as_ref()
            .map(|ack| ack.pending_mutators),
        Some(1)
    );

    let second = barriers.execute_generated_safepoint_poll(
        11,
        GeneratedSafepointPollKind::LoopBackedge,
        true,
    )?;
    assert_eq!(second.kind, GeneratedSafepointPollKind::LoopBackedge);
    assert_eq!(second.requested_phase, Some(CollectorPhase::MajorMarking));
    assert!(
        second
            .acknowledged_transition
            .as_ref()
            .is_some_and(|ack| ack.all_acknowledged)
    );

    assert_eq!(
        barriers.finish_phase_transition(request.epoch)?,
        CollectorPhase::MajorMarking
    );
    let idle = barriers.execute_generated_safepoint_poll(
        7,
        GeneratedSafepointPollKind::Explicit,
        false,
    )?;
    assert_eq!(idle.requested_phase, None);
    assert!(idle.acknowledged_transition.is_none());

    let telemetry = barriers.mutator_pause_telemetry()?;
    assert_eq!(telemetry.handshake_waits.major_initial_mark.samples(), 1);
    assert_eq!(telemetry.generated_polls.major_initial_mark.samples(), 2);
    assert_eq!(telemetry.generated_poll_stats.total_polls, 3);
    assert_eq!(telemetry.generated_poll_stats.allocation_slow_path_polls, 1);
    assert_eq!(telemetry.generated_poll_stats.loop_backedge_polls, 1);
    assert_eq!(telemetry.generated_poll_stats.explicit_polls, 1);
    assert_eq!(
        telemetry.generated_poll_stats.acknowledged_transition_polls,
        2
    );
    assert_eq!(telemetry.generated_poll_stats.idle_polls, 1);
    Ok(())
}

#[test]
fn exported_generated_safepoint_poll_trampolines_use_thread_gc_context() -> Result<(), String> {
    let barriers = Arc::new(WriteBarrierSet::default());
    let mut thread = Box::new(RuntimeThreadState::new_managed("gc-poll-thread", 0, 8));
    thread.install_generated_safepoint_context(17, barriers.clone())?;

    let request = barriers.request_stop_the_world_phase(CollectorPhase::MajorMarking)?;
    let thread_state = (&mut *thread as *mut RuntimeThreadState).cast::<std::ffi::c_void>();
    assert_eq!(generated_safepoint_poll_allocation_slow_path(thread_state), 0);
    assert_eq!(generated_safepoint_poll_explicit(thread_state), 0);
    assert_eq!(barriers.finish_phase_transition(request.epoch)?, CollectorPhase::MajorMarking);

    let telemetry = barriers.mutator_pause_telemetry()?;
    assert_eq!(telemetry.generated_poll_stats.total_polls, 2);
    assert_eq!(telemetry.generated_poll_stats.allocation_slow_path_polls, 1);
    assert_eq!(telemetry.generated_poll_stats.explicit_polls, 1);
    assert_eq!(telemetry.generated_poll_stats.acknowledged_transition_polls, 2);
    Ok(())
}

#[test]
fn hostile_concurrent_mutation_patterns_preserve_satb_and_remembered_set_invariants()
-> Result<(), String> {
    const MUTATORS: usize = 4;
    const COLLECTORS: usize = 2;
    const WRITES_PER_MUTATOR: usize = 32;
    const HOT_CARDS: usize = 16;
    const DIRTY_CARD_CAPACITY: usize = 4;

    let barriers = Arc::new(WriteBarrierSet::with_mark_queue_shards(4));
    barriers.enable_verification(true);
    barriers.set_phase(CollectorPhase::MajorMarking);

    let young = AlignedRegion::new();
    let old_owner = AlignedRegion::new();
    let old_source = AlignedRegion::new();
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    let old_owner_region = barriers.register_region(old_owner.base(), HeapSpace::Old, true)?;
    barriers.register_region(old_source.base(), HeapSpace::Old, true)?;

    let (work, expected_cards) = build_hostile_workload(
        MUTATORS,
        WRITES_PER_MUTATOR,
        HOT_CARDS,
        &old_owner,
        &old_source,
        &young,
    )?;
    let start_gate = Arc::new(Barrier::new(MUTATORS + 1));
    let stop_collectors = Arc::new(AtomicBool::new(false));
    let drained = Arc::new(AtomicUsize::new(0));

    let mut collector_threads = Vec::with_capacity(COLLECTORS);
    for collector_index in 0..COLLECTORS {
        let barriers = barriers.clone();
        let stop_collectors = stop_collectors.clone();
        let drained = drained.clone();
        collector_threads.push(thread::spawn(move || -> Result<(), String> {
            loop {
                match barriers.pop_mark_queue_for_collector(collector_index as u32)? {
                    Some(_) => {
                        drained.fetch_add(1, Ordering::Relaxed);
                    }
                    None if stop_collectors.load(Ordering::Acquire)
                        && barriers.mark_queue_len()? == 0 =>
                    {
                        break;
                    }
                    None => thread::yield_now(),
                }
            }
            Ok(())
        }));
    }

    let mut mutator_threads = Vec::with_capacity(MUTATORS);
    for (mutator_index, items) in work.into_iter().enumerate() {
        let barriers = barriers.clone();
        let start_gate = start_gate.clone();
        mutator_threads.push(thread::spawn(move || -> Result<usize, String> {
            let mut mutator =
                MutatorWriteBarrier::new((mutator_index + 1) as u32, DIRTY_CARD_CAPACITY);
            start_gate.wait();
            for item in items {
                let slot = item.slot_address as *mut Value;
                let outcome = barriers.record_write(
                    &mut mutator,
                    slot.cast::<u8>(),
                    item.previous_value,
                    item.new_value,
                )?;
                assert_eq!(outcome.remembered_set.card_index, Some(item.card_index));
                unsafe {
                    *slot = item.new_value;
                }
            }
            mutator.flush_all(&barriers)
        }));
    }

    start_gate.wait();
    let mut total_flushes = 0usize;
    for handle in mutator_threads {
        total_flushes += handle.join().map_err(|_| "mutator thread panicked")??;
    }

    stop_collectors.store(true, Ordering::Release);
    for handle in collector_threads {
        handle.join().map_err(|_| "collector thread panicked")??;
    }

    let expected_writes = MUTATORS * WRITES_PER_MUTATOR;
    let total_drained = drained.load(Ordering::Relaxed) + barriers.drain_mark_queue()?.len();
    assert_eq!(total_drained, expected_writes);

    let snapshot = barriers.snapshot_dirty_cards(old_owner_region.id)?;
    assert_eq!(snapshot.cards, expected_cards);

    let stats = barriers.stats();
    assert_eq!(stats.satb_enqueues, expected_writes);
    assert_eq!(stats.cards_marked, expected_cards.len());
    assert!(stats.remembered_set_flushes >= total_flushes);
    barriers.assert_verified_clean()?;
    Ok(())
}

#[test]
fn bounded_exhaustive_schedule_exploration_matches_barrier_model() -> Result<(), String> {
    let young = AlignedRegion::new();
    let old_owner = AlignedRegion::new();
    let old_source = AlignedRegion::new();
    let scenario = build_exhaustive_scenario(&old_owner, &old_source, &young);

    let mut schedules = Vec::new();
    let mut prefix = Vec::new();
    let mut visited = BTreeSet::new();
    collect_exhaustive_schedules(
        &scenario,
        &ExhaustiveModel::new(scenario.work.len()),
        &mut prefix,
        &mut schedules,
        &mut visited,
    );

    assert!(
        schedules.len() > scenario.total_writes(),
        "expected the bounded explorer to cover more than a single linear execution"
    );
    for schedule in &schedules {
        replay_exhaustive_schedule(&scenario, schedule, &young, &old_owner, &old_source)?;
    }

    Ok(())
}
