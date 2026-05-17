use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use super::pause_telemetry::MutatorPauseTelemetry;
pub use super::pause_telemetry::{GcPausePhase, GcPauseTelemetry};
use super::sweep::{
    AllocationId, AllocationPlacement, AllocationSnapshot, MEDIUM_OBJECT_MAX_BYTES,
    SweepAllocationOptions, SweepCycleSummary, SweepHeap, SweepTelemetry, YoungGenerationRole,
};
use super::tracing_descriptor::GcResult;
use super::write_barrier::{
    DirtyCardSnapshot, GC_HEAP_PAGE_SIZE, GC_REGION_SIZE, HeapSpace, RegionId,
};

const YOUNG_EXTENT_PAGE_CAPACITY: usize = GC_REGION_SIZE / GC_HEAP_PAGE_SIZE;
const YOUNG_ALLOCATION_ALIGNMENT: usize = 8;
const YOUNG_PROMOTION_AGE_THRESHOLD: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GcCycleTrigger {
    Explicit,
    StressAllocationBudget,
    StressByteBudget,
    Emergency,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStressMode {
    pub allocation_interval: Option<usize>,
    pub byte_interval: Option<usize>,
}

impl GcStressMode {
    pub const fn disabled() -> Self {
        Self {
            allocation_interval: None,
            byte_interval: None,
        }
    }

    pub const fn every_allocation() -> Self {
        Self {
            allocation_interval: Some(1),
            byte_interval: None,
        }
    }

    pub fn new(allocation_interval: Option<usize>, byte_interval: Option<usize>) -> GcResult<Self> {
        if allocation_interval == Some(0) {
            return Err("GC stress allocation interval must be non-zero".into());
        }
        if byte_interval == Some(0) {
            return Err("GC stress byte interval must be non-zero".into());
        }
        Ok(Self {
            allocation_interval,
            byte_interval,
        })
    }

    pub fn enabled(self) -> bool {
        self.allocation_interval.is_some() || self.byte_interval.is_some()
    }

    fn next_trigger(
        self,
        allocations_since_cycle: usize,
        bytes_since_cycle: usize,
    ) -> Option<GcCycleTrigger> {
        if let Some(interval) = self.allocation_interval {
            if allocations_since_cycle >= interval {
                return Some(GcCycleTrigger::StressAllocationBudget);
            }
        }
        if let Some(interval) = self.byte_interval {
            if bytes_since_cycle >= interval {
                return Some(GcCycleTrigger::StressByteBudget);
            }
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcCycleReport {
    pub trigger: GcCycleTrigger,
    pub summary: SweepCycleSummary,
    pub heap: SweepTelemetry,
    pub duration: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct YoungHeapTelemetry {
    pub extent_count: usize,
    pub eden_extent_count: usize,
    pub survivor_extent_count: usize,
    pub committed_bytes: usize,
    pub live_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinorForwarding {
    pub allocation_id: AllocationId,
    pub from: AllocationSnapshot,
    pub to: AllocationSnapshot,
    pub promoted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MinorCollectionSummary {
    pub reclaimed_allocations: usize,
    pub reclaimed_bytes: usize,
    pub forwarded_allocations: usize,
    pub forwarded_bytes: usize,
    pub survivor_allocations: usize,
    pub promoted_allocations: usize,
    pub promoted_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinorCollectionReport {
    pub summary: MinorCollectionSummary,
    pub forwarding: Vec<MinorForwarding>,
    pub roots: MinorRootDiscovery,
    pub duration: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MinorRootKind {
    YoungPressure,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MinorRootStats {
    pub young_pressure_records: usize,
    pub total_slots: usize,
}

impl MinorRootStats {
    fn record(&mut self, kind: MinorRootKind, roots: &[AllocationId]) {
        match kind {
            MinorRootKind::YoungPressure => self.young_pressure_records += 1,
        }
        self.total_slots += roots.len();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedMinorRootRecordSnapshot {
    pub record_id: u64,
    pub kind: MinorRootKind,
    pub roots: Vec<AllocationId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinorRootSnapshot {
    pub published_epoch: u64,
    pub records: Vec<PublishedMinorRootRecordSnapshot>,
    pub stats: MinorRootStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinorRootSlot {
    pub record_id: u64,
    pub kind: MinorRootKind,
    pub slot_index: usize,
    pub allocation_id: AllocationId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MinorRootDiscovery {
    pub published_root_records: usize,
    pub published_root_slots: usize,
    pub remembered_set_snapshots: usize,
    pub remembered_set_cards: usize,
    pub remembered_young_edges: usize,
    pub discovered_young_roots: usize,
}

#[derive(Clone)]
struct MinorRootRegistry {
    inner: Arc<MinorRootRegistryInner>,
}

impl MinorRootRegistry {
    fn new() -> Self {
        Self {
            inner: Arc::new(MinorRootRegistryInner {
                next_record_id: AtomicU64::new(1),
                published_epoch: AtomicU64::new(0),
                state: Mutex::new(MinorRootRegistryState::default()),
            }),
        }
    }

    fn publish_record<I>(&self, kind: MinorRootKind, roots: I) -> PublishedMinorRootRecord
    where
        I: IntoIterator<Item = AllocationId>,
    {
        let record_id = self.inner.next_record_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("minor root registry mutex poisoned");
            state.records.insert(
                record_id,
                MinorRootRecordState {
                    kind,
                    roots: roots.into_iter().collect(),
                },
            );
        }
        self.inner.bump_epoch();
        PublishedMinorRootRecord {
            inner: Arc::new(PublishedMinorRootRecordInner {
                registry: Arc::downgrade(&self.inner),
                record_id,
                retired: AtomicBool::new(false),
            }),
        }
    }

    fn snapshot(&self) -> MinorRootSnapshot {
        let records = {
            let state = self
                .inner
                .state
                .lock()
                .expect("minor root registry mutex poisoned");
            state
                .records
                .iter()
                .filter(|(_, record)| !record.roots.is_empty())
                .map(|(record_id, record)| PublishedMinorRootRecordSnapshot {
                    record_id: *record_id,
                    kind: record.kind,
                    roots: record.roots.clone(),
                })
                .collect::<Vec<_>>()
        };
        let mut stats = MinorRootStats::default();
        for record in &records {
            stats.record(record.kind, &record.roots);
        }
        MinorRootSnapshot {
            published_epoch: self.inner.published_epoch.load(Ordering::Acquire),
            records,
            stats,
        }
    }

    fn scan_roots<F>(&self, mut visitor: F) -> GcResult<MinorRootStats>
    where
        F: FnMut(MinorRootSlot) -> GcResult<()>,
    {
        let snapshot = self.snapshot();
        for record in &snapshot.records {
            for (slot_index, allocation_id) in record.roots.iter().copied().enumerate() {
                visitor(MinorRootSlot {
                    record_id: record.record_id,
                    kind: record.kind,
                    slot_index,
                    allocation_id,
                })?;
            }
        }
        Ok(snapshot.stats)
    }
}

impl Default for MinorRootRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct PublishedMinorRootRecord {
    inner: Arc<PublishedMinorRootRecordInner>,
}

impl PublishedMinorRootRecord {
    pub fn id(&self) -> u64 {
        self.inner.record_id
    }

    pub fn replace_roots<I>(&self, roots: I) -> GcResult<()>
    where
        I: IntoIterator<Item = AllocationId>,
    {
        self.inner.replace_roots(roots.into_iter().collect())
    }

    pub fn retire(&self) -> GcResult<()> {
        self.inner.retire()
    }
}

struct MinorRootRegistryInner {
    next_record_id: AtomicU64,
    published_epoch: AtomicU64,
    state: Mutex<MinorRootRegistryState>,
}

impl MinorRootRegistryInner {
    fn update_record(&self, record_id: u64, roots: Vec<AllocationId>) -> GcResult<()> {
        let mut state = self
            .state
            .lock()
            .expect("minor root registry mutex poisoned");
        let record = state
            .records
            .get_mut(&record_id)
            .ok_or_else(|| format!("minor root record {record_id} is not published"))?;
        record.roots = roots;
        drop(state);
        self.bump_epoch();
        Ok(())
    }

    fn retire_record(&self, record_id: u64) {
        let removed = {
            let mut state = self
                .state
                .lock()
                .expect("minor root registry mutex poisoned");
            state.records.remove(&record_id).is_some()
        };
        if removed {
            self.bump_epoch();
        }
    }

    fn bump_epoch(&self) {
        self.published_epoch.fetch_add(1, Ordering::Release);
    }
}

#[derive(Default)]
struct MinorRootRegistryState {
    records: BTreeMap<u64, MinorRootRecordState>,
}

struct MinorRootRecordState {
    kind: MinorRootKind,
    roots: Vec<AllocationId>,
}

struct PublishedMinorRootRecordInner {
    registry: Weak<MinorRootRegistryInner>,
    record_id: u64,
    retired: AtomicBool,
}

impl PublishedMinorRootRecordInner {
    fn replace_roots(&self, roots: Vec<AllocationId>) -> GcResult<()> {
        if self.retired.load(Ordering::Acquire) {
            return Err(format!(
                "minor root record {} is already retired",
                self.record_id
            ));
        }
        let Some(registry) = self.registry.upgrade() else {
            self.retired.store(true, Ordering::Release);
            return Ok(());
        };
        registry.update_record(self.record_id, roots)
    }

    fn retire(&self) -> GcResult<()> {
        if self.retired.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        if let Some(registry) = self.registry.upgrade() {
            registry.retire_record(self.record_id);
        }
        Ok(())
    }
}

impl Drop for PublishedMinorRootRecordInner {
    fn drop(&mut self) {
        let _ = self.retire();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcTelemetry {
    pub allocation_count: usize,
    pub allocated_bytes: usize,
    pub total_cycles: usize,
    pub explicit_cycles: usize,
    pub stress_cycles: usize,
    pub emergency_cycles: usize,
    pub minor_cycles: usize,
    pub stress_requests: usize,
    pub young_allocations: usize,
    pub young_allocated_bytes: usize,
    pub reclaimed_allocations: usize,
    pub reclaimed_bytes: usize,
    pub minor_reclaimed_allocations: usize,
    pub minor_reclaimed_bytes: usize,
    pub forwarded_allocations: usize,
    pub promoted_allocations: usize,
    pub promoted_bytes: usize,
    pub fragmentation_pressure_cycles: usize,
    pub pinned_pressure_cycles: usize,
    pub last_trigger: Option<GcCycleTrigger>,
    pub last_cycle: Option<GcCycleReport>,
    pub last_minor: Option<MinorCollectionReport>,
    pub last_heap: SweepTelemetry,
    pub pauses: GcPauseTelemetry,
    pub mutator_pauses: MutatorPauseTelemetry,
}

#[derive(Default)]
pub struct GcController {
    heap: SweepHeap,
    young: YoungGeneration,
    minor_roots: MinorRootRegistry,
    remembered_card_roots: BTreeMap<(RegionId, u16), BTreeSet<AllocationId>>,
    telemetry: GcTelemetry,
    stress_mode: GcStressMode,
    allocations_since_cycle: usize,
    bytes_since_cycle: usize,
    pending_trigger: Option<GcCycleTrigger>,
}

impl GcController {
    pub fn with_stress_mode(stress_mode: GcStressMode) -> Self {
        Self {
            stress_mode,
            ..Self::default()
        }
    }

    pub fn stress_mode(&self) -> GcStressMode {
        self.stress_mode
    }

    pub fn set_stress_mode(&mut self, stress_mode: GcStressMode) {
        self.stress_mode = stress_mode;
        if !stress_mode.enabled() {
            self.pending_trigger = None;
            self.allocations_since_cycle = 0;
            self.bytes_since_cycle = 0;
        }
    }

    pub fn pending_trigger(&self) -> Option<GcCycleTrigger> {
        self.pending_trigger
    }

    pub fn telemetry(&self) -> &GcTelemetry {
        &self.telemetry
    }

    pub fn heap_telemetry(&self) -> SweepTelemetry {
        self.heap.telemetry()
    }

    pub fn young_telemetry(&self) -> YoungHeapTelemetry {
        self.young.telemetry()
    }

    pub fn publish_young_pressure_roots<I>(&self, roots: I) -> PublishedMinorRootRecord
    where
        I: IntoIterator<Item = AllocationId>,
    {
        self.minor_roots
            .publish_record(MinorRootKind::YoungPressure, roots)
    }

    pub fn minor_root_snapshot(&self) -> MinorRootSnapshot {
        self.minor_roots.snapshot()
    }

    pub fn replace_remembered_card_roots<I>(
        &mut self,
        region: RegionId,
        card_index: u16,
        roots: I,
    ) -> GcResult<()>
    where
        I: IntoIterator<Item = AllocationId>,
    {
        let mut young_roots = BTreeSet::new();
        for allocation_id in roots {
            if self.young.contains(allocation_id) {
                young_roots.insert(allocation_id);
            } else if self.heap.contains(allocation_id) {
                continue;
            } else {
                return Err(format!(
                    "remembered-set card {} in region {} references unknown allocation {}",
                    card_index,
                    region.get(),
                    allocation_id.get()
                ));
            }
        }

        if young_roots.is_empty() {
            self.remembered_card_roots.remove(&(region, card_index));
        } else {
            self.remembered_card_roots
                .insert((region, card_index), young_roots);
        }
        Ok(())
    }

    pub fn enable_verification(&mut self, enabled: bool) {
        self.heap.enable_verification(enabled);
    }

    pub fn take_verification_failures(&mut self) -> Vec<String> {
        self.heap.take_verification_failures()
    }

    pub fn assert_verified_clean(&mut self) -> GcResult<()> {
        self.heap.assert_verified_clean()?;
        self.verify_integrity()
    }

    pub fn verify_integrity(&self) -> GcResult<()> {
        self.heap.verify_integrity()?;
        self.young.verify_integrity()?;
        for allocation_id in self.young.allocation_ids() {
            if self.heap.contains(allocation_id) {
                return Err(format!(
                    "allocation {} is simultaneously published in young and sweep heaps",
                    allocation_id.get()
                ));
            }
        }
        Ok(())
    }

    pub fn allocate(
        &mut self,
        space: HeapSpace,
        size_bytes: usize,
    ) -> GcResult<AllocationSnapshot> {
        self.allocate_with_options(space, size_bytes, SweepAllocationOptions::default())
    }

    pub fn allocate_with_options(
        &mut self,
        space: HeapSpace,
        size_bytes: usize,
        options: SweepAllocationOptions,
    ) -> GcResult<AllocationSnapshot> {
        let snapshot = match space {
            HeapSpace::Young if size_bytes <= MEDIUM_OBJECT_MAX_BYTES => {
                if options.externally_pinned {
                    return Err(
                        "externally pinned allocations may not use the young generation".into(),
                    );
                }
                if size_bytes == 0 {
                    return Err("allocation size must be non-zero".into());
                }
                let allocation_id = self.heap.reserve_allocation_id();
                let snapshot = self.young.allocate(allocation_id, size_bytes)?;
                self.telemetry.young_allocations = self
                    .telemetry
                    .young_allocations
                    .checked_add(1)
                    .ok_or_else(|| {
                        "GC telemetry young-allocation counter overflowed".to_string()
                    })?;
                self.telemetry.young_allocated_bytes = self
                    .telemetry
                    .young_allocated_bytes
                    .checked_add(size_bytes)
                    .ok_or_else(|| {
                        "GC telemetry young-allocated-byte counter overflowed".to_string()
                    })?;
                snapshot
            }
            HeapSpace::Young => {
                let allocation_id = self.heap.reserve_allocation_id();
                self.heap.allocate_with_id(
                    allocation_id,
                    HeapSpace::LargeObject,
                    size_bytes,
                    options,
                )?
            }
            _ => self
                .heap
                .allocate_with_options(space, size_bytes, options)?,
        };
        self.record_allocation(snapshot.size_bytes)?;
        self.verify_integrity()?;
        Ok(snapshot)
    }

    pub fn mark_live(&mut self, allocation_id: AllocationId) -> GcResult<()> {
        if self.young.contains(allocation_id) {
            return Err(
                "young allocations are traced through minor root publication, not sweep marks"
                    .into(),
            );
        }
        self.heap.mark_live(allocation_id)
    }

    pub fn mark_all<I>(&mut self, allocations: I) -> GcResult<()>
    where
        I: IntoIterator<Item = AllocationId>,
    {
        let allocations = allocations.into_iter().collect::<Vec<_>>();
        if let Some(young) = allocations
            .iter()
            .copied()
            .find(|allocation_id| self.young.contains(*allocation_id))
        {
            return Err(format!(
                "young allocation {} must be traced through minor root publication",
                young.get()
            ));
        }
        self.heap.mark_all(allocations)
    }

    pub fn contains(&self, allocation_id: AllocationId) -> bool {
        self.young.contains(allocation_id) || self.heap.contains(allocation_id)
    }

    pub fn snapshot(&self, allocation_id: AllocationId) -> GcResult<AllocationSnapshot> {
        if self.young.contains(allocation_id) {
            self.young.snapshot(allocation_id)
        } else {
            self.heap.snapshot(allocation_id)
        }
    }

    pub fn record_pause(&mut self, phase: GcPausePhase, duration: Duration) -> GcResult<()> {
        self.telemetry.pauses.record(phase, duration)
    }

    pub fn merge_mutator_pause_telemetry(
        &mut self,
        telemetry: &MutatorPauseTelemetry,
    ) -> GcResult<()> {
        self.telemetry.mutator_pauses.merge(telemetry)
    }

    pub fn collect_minor<I>(
        &mut self,
        remembered_set_snapshots: I,
    ) -> GcResult<MinorCollectionReport>
    where
        I: IntoIterator<Item = DirtyCardSnapshot>,
    {
        let (young_roots, roots) = self.resolve_minor_roots(remembered_set_snapshots)?;
        let started = Instant::now();
        let (summary, forwarding) = self.young.collect(young_roots, &mut self.heap)?;
        let duration = started.elapsed();
        self.record_pause(GcPausePhase::MinorStopTheWorld, duration)?;
        let report = MinorCollectionReport {
            summary,
            forwarding,
            roots,
            duration,
        };
        self.finish_minor_cycle(&report)?;
        self.verify_integrity()?;
        Ok(report)
    }

    pub fn collect_now(&mut self, trigger: GcCycleTrigger) -> GcResult<GcCycleReport> {
        let started = Instant::now();
        let summary = self.heap.sweep()?;
        let duration = started.elapsed();
        self.record_pause(GcPausePhase::Sweep, duration)?;
        if trigger == GcCycleTrigger::Emergency {
            self.record_pause(GcPausePhase::EmergencyStopTheWorld, duration)?;
        }

        let report = GcCycleReport {
            trigger,
            summary,
            heap: self.heap.telemetry(),
            duration,
        };
        self.finish_cycle(&report)?;
        self.verify_integrity()?;
        Ok(report)
    }

    pub fn collect_if_requested(&mut self) -> GcResult<Option<GcCycleReport>> {
        let Some(trigger) = self.pending_trigger else {
            return Ok(None);
        };
        self.collect_now(trigger).map(Some)
    }

    fn resolve_minor_roots<I>(
        &self,
        remembered_set_snapshots: I,
    ) -> GcResult<(BTreeSet<AllocationId>, MinorRootDiscovery)>
    where
        I: IntoIterator<Item = DirtyCardSnapshot>,
    {
        let mut young_roots = BTreeSet::new();
        let mut discovery = MinorRootDiscovery::default();

        let published_stats = self.minor_roots.scan_roots(|slot| {
            if self.young.contains(slot.allocation_id) {
                young_roots.insert(slot.allocation_id);
                return Ok(());
            }
            if self.heap.contains(slot.allocation_id) {
                return Ok(());
            }
            Err(format!(
                "young-pressure root publication references unknown allocation {}",
                slot.allocation_id.get()
            ))
        })?;
        discovery.published_root_records = published_stats.young_pressure_records;
        discovery.published_root_slots = published_stats.total_slots;

        for snapshot in remembered_set_snapshots {
            discovery.remembered_set_snapshots += 1;
            discovery.remembered_set_cards += snapshot.cards.len();
            for card_index in snapshot.cards {
                let Some(card_roots) = self
                    .remembered_card_roots
                    .get(&(snapshot.region, card_index))
                else {
                    continue;
                };
                for allocation_id in card_roots {
                    if self.young.contains(*allocation_id) {
                        young_roots.insert(*allocation_id);
                        discovery.remembered_young_edges += 1;
                        continue;
                    }
                    if self.heap.contains(*allocation_id) {
                        continue;
                    }
                    return Err(format!(
                        "remembered-set card {} in region {} references unknown allocation {}",
                        card_index,
                        snapshot.region.get(),
                        allocation_id.get()
                    ));
                }
            }
        }

        discovery.discovered_young_roots = young_roots.len();
        Ok((young_roots, discovery))
    }

    fn record_allocation(&mut self, size_bytes: usize) -> GcResult<()> {
        self.telemetry.allocation_count = self
            .telemetry
            .allocation_count
            .checked_add(1)
            .ok_or_else(|| "GC telemetry allocation count overflowed".to_string())?;
        self.telemetry.allocated_bytes = self
            .telemetry
            .allocated_bytes
            .checked_add(size_bytes)
            .ok_or_else(|| "GC telemetry allocated-byte counter overflowed".to_string())?;
        self.allocations_since_cycle = self
            .allocations_since_cycle
            .checked_add(1)
            .ok_or_else(|| "GC stress allocation counter overflowed".to_string())?;
        self.bytes_since_cycle = self
            .bytes_since_cycle
            .checked_add(size_bytes)
            .ok_or_else(|| "GC stress byte counter overflowed".to_string())?;

        if self.pending_trigger.is_none() {
            if let Some(trigger) = self
                .stress_mode
                .next_trigger(self.allocations_since_cycle, self.bytes_since_cycle)
            {
                self.pending_trigger = Some(trigger);
                self.telemetry.stress_requests = self
                    .telemetry
                    .stress_requests
                    .checked_add(1)
                    .ok_or_else(|| "GC telemetry stress-request counter overflowed".to_string())?;
            }
        }
        Ok(())
    }

    fn finish_minor_cycle(&mut self, report: &MinorCollectionReport) -> GcResult<()> {
        self.telemetry.total_cycles = self
            .telemetry
            .total_cycles
            .checked_add(1)
            .ok_or_else(|| "GC telemetry cycle counter overflowed".to_string())?;
        self.telemetry.minor_cycles = self
            .telemetry
            .minor_cycles
            .checked_add(1)
            .ok_or_else(|| "GC telemetry minor-cycle counter overflowed".to_string())?;
        self.telemetry.reclaimed_allocations = self
            .telemetry
            .reclaimed_allocations
            .checked_add(report.summary.reclaimed_allocations)
            .ok_or_else(|| "GC telemetry reclaimed-allocation counter overflowed".to_string())?;
        self.telemetry.reclaimed_bytes = self
            .telemetry
            .reclaimed_bytes
            .checked_add(report.summary.reclaimed_bytes)
            .ok_or_else(|| "GC telemetry reclaimed-byte counter overflowed".to_string())?;
        self.telemetry.minor_reclaimed_allocations = self
            .telemetry
            .minor_reclaimed_allocations
            .checked_add(report.summary.reclaimed_allocations)
            .ok_or_else(|| {
                "GC telemetry minor reclaimed-allocation counter overflowed".to_string()
            })?;
        self.telemetry.minor_reclaimed_bytes = self
            .telemetry
            .minor_reclaimed_bytes
            .checked_add(report.summary.reclaimed_bytes)
            .ok_or_else(|| "GC telemetry minor reclaimed-byte counter overflowed".to_string())?;
        self.telemetry.forwarded_allocations = self
            .telemetry
            .forwarded_allocations
            .checked_add(report.summary.forwarded_allocations)
            .ok_or_else(|| "GC telemetry forwarded-allocation counter overflowed".to_string())?;
        self.telemetry.promoted_allocations = self
            .telemetry
            .promoted_allocations
            .checked_add(report.summary.promoted_allocations)
            .ok_or_else(|| "GC telemetry promoted-allocation counter overflowed".to_string())?;
        self.telemetry.promoted_bytes = self
            .telemetry
            .promoted_bytes
            .checked_add(report.summary.promoted_bytes)
            .ok_or_else(|| "GC telemetry promoted-byte counter overflowed".to_string())?;
        self.telemetry.last_heap = self.heap.telemetry();
        self.telemetry.last_minor = Some(report.clone());
        Ok(())
    }

    fn finish_cycle(&mut self, report: &GcCycleReport) -> GcResult<()> {
        self.telemetry.total_cycles = self
            .telemetry
            .total_cycles
            .checked_add(1)
            .ok_or_else(|| "GC telemetry cycle counter overflowed".to_string())?;
        match report.trigger {
            GcCycleTrigger::Explicit => {
                self.telemetry.explicit_cycles = self
                    .telemetry
                    .explicit_cycles
                    .checked_add(1)
                    .ok_or_else(|| "GC telemetry explicit-cycle counter overflowed".to_string())?;
            }
            GcCycleTrigger::StressAllocationBudget | GcCycleTrigger::StressByteBudget => {
                self.telemetry.stress_cycles =
                    self.telemetry.stress_cycles.checked_add(1).ok_or_else(|| {
                        "GC telemetry stress-cycle counter overflowed".to_string()
                    })?;
            }
            GcCycleTrigger::Emergency => {
                self.telemetry.emergency_cycles = self
                    .telemetry
                    .emergency_cycles
                    .checked_add(1)
                    .ok_or_else(|| "GC telemetry emergency-cycle counter overflowed".to_string())?;
            }
        }
        self.telemetry.reclaimed_allocations = self
            .telemetry
            .reclaimed_allocations
            .checked_add(report.summary.reclaimed_allocations)
            .ok_or_else(|| "GC telemetry reclaimed-allocation counter overflowed".to_string())?;
        self.telemetry.reclaimed_bytes = self
            .telemetry
            .reclaimed_bytes
            .checked_add(report.summary.reclaimed_bytes)
            .ok_or_else(|| "GC telemetry reclaimed-byte counter overflowed".to_string())?;
        if report.summary.fragmentation_pressure {
            self.telemetry.fragmentation_pressure_cycles = self
                .telemetry
                .fragmentation_pressure_cycles
                .checked_add(1)
                .ok_or_else(|| {
                    "GC telemetry fragmentation-pressure counter overflowed".to_string()
                })?;
        }
        if report.summary.pinned_pressure {
            self.telemetry.pinned_pressure_cycles = self
                .telemetry
                .pinned_pressure_cycles
                .checked_add(1)
                .ok_or_else(|| "GC telemetry pinned-pressure counter overflowed".to_string())?;
        }
        self.telemetry.last_trigger = Some(report.trigger);
        self.telemetry.last_heap = report.heap;
        self.telemetry.last_cycle = Some(report.clone());
        self.pending_trigger = None;
        self.allocations_since_cycle = 0;
        self.bytes_since_cycle = 0;
        Ok(())
    }
}

#[derive(Default)]
struct YoungGeneration {
    extents: BTreeMap<u32, YoungExtent>,
    allocations: BTreeMap<AllocationId, YoungAllocationRecord>,
    next_extent_id: u32,
}

impl YoungGeneration {
    fn allocation_ids(&self) -> impl Iterator<Item = AllocationId> + '_ {
        self.allocations.keys().copied()
    }

    fn contains(&self, allocation_id: AllocationId) -> bool {
        self.allocations.contains_key(&allocation_id)
    }

    fn allocate(
        &mut self,
        allocation_id: AllocationId,
        size_bytes: usize,
    ) -> GcResult<AllocationSnapshot> {
        self.allocate_in_role(allocation_id, size_bytes, YoungGenerationRole::Eden, 0)
    }

    fn collect(
        &mut self,
        live_roots: BTreeSet<AllocationId>,
        heap: &mut SweepHeap,
    ) -> GcResult<(MinorCollectionSummary, Vec<MinorForwarding>)> {
        let mut next = Self {
            next_extent_id: self.next_extent_id,
            ..Self::default()
        };
        let mut summary = MinorCollectionSummary::default();
        let mut forwarding = Vec::new();

        let mut records = self.allocations.values().copied().collect::<Vec<_>>();
        records.sort_by_key(|record| (record.extent_id, record.offset_bytes, record.id));

        for record in records {
            let from = self.snapshot_record(record);
            if !live_roots.contains(&record.id) {
                summary.reclaimed_allocations += 1;
                summary.reclaimed_bytes += record.size_bytes;
                continue;
            }

            if record.age.saturating_add(1) >= YOUNG_PROMOTION_AGE_THRESHOLD {
                let to = heap.allocate_with_id(
                    record.id,
                    HeapSpace::Old,
                    record.size_bytes,
                    SweepAllocationOptions::default(),
                )?;
                summary.forwarded_allocations += 1;
                summary.forwarded_bytes += record.size_bytes;
                summary.promoted_allocations += 1;
                summary.promoted_bytes += record.size_bytes;
                forwarding.push(MinorForwarding {
                    allocation_id: record.id,
                    from,
                    to,
                    promoted: true,
                });
            } else {
                let to = next.allocate_in_role(
                    record.id,
                    record.size_bytes,
                    YoungGenerationRole::Survivor,
                    record.age + 1,
                )?;
                summary.forwarded_allocations += 1;
                summary.forwarded_bytes += record.size_bytes;
                summary.survivor_allocations += 1;
                forwarding.push(MinorForwarding {
                    allocation_id: record.id,
                    from,
                    to,
                    promoted: false,
                });
            }
        }

        *self = next;
        Ok((summary, forwarding))
    }

    fn snapshot(&self, allocation_id: AllocationId) -> GcResult<AllocationSnapshot> {
        let record = self
            .allocations
            .get(&allocation_id)
            .copied()
            .ok_or_else(|| format!("unknown young allocation {}", allocation_id.get()))?;
        Ok(self.snapshot_record(record))
    }

    fn telemetry(&self) -> YoungHeapTelemetry {
        let mut telemetry = YoungHeapTelemetry::default();
        telemetry.extent_count = self.extents.len();
        for extent in self.extents.values() {
            telemetry.committed_bytes += extent.committed_pages * GC_HEAP_PAGE_SIZE;
            match extent.role {
                YoungGenerationRole::Eden => telemetry.eden_extent_count += 1,
                YoungGenerationRole::Survivor => telemetry.survivor_extent_count += 1,
            }
        }
        for record in self.allocations.values() {
            telemetry.live_bytes += record.size_bytes;
        }
        telemetry
    }

    fn verify_integrity(&self) -> GcResult<()> {
        let capacity_bytes = YOUNG_EXTENT_PAGE_CAPACITY * GC_HEAP_PAGE_SIZE;
        let max_extent_id = self.extents.keys().copied().max().unwrap_or(0);
        if !self.extents.is_empty() && max_extent_id >= self.next_extent_id {
            return Err(format!(
                "next young extent id {} regressed behind live extent {}",
                self.next_extent_id, max_extent_id
            ));
        }

        for (&extent_id, extent) in &self.extents {
            if extent.id != extent_id {
                return Err(format!(
                    "young extent {} is stored under mismatched key {}",
                    extent.id, extent_id
                ));
            }
            if extent.cursor > capacity_bytes {
                return Err(format!(
                    "young extent {} cursor {} exceeds capacity {}",
                    extent_id, extent.cursor, capacity_bytes
                ));
            }
            if extent.committed_pages > YOUNG_EXTENT_PAGE_CAPACITY {
                return Err(format!(
                    "young extent {} commits {} pages beyond capacity {}",
                    extent_id, extent.committed_pages, YOUNG_EXTENT_PAGE_CAPACITY
                ));
            }
            if extent.committed_pages * GC_HEAP_PAGE_SIZE < extent.cursor {
                return Err(format!(
                    "young extent {} committed bytes {} trail cursor {}",
                    extent_id,
                    extent.committed_pages * GC_HEAP_PAGE_SIZE,
                    extent.cursor
                ));
            }

            let mut previous_end = 0usize;
            for (&offset_bytes, &allocation_id) in &extent.allocations {
                let Some(record) = self.allocations.get(&allocation_id) else {
                    return Err(format!(
                        "young extent {} references unknown allocation {}",
                        extent_id,
                        allocation_id.get()
                    ));
                };
                if record.extent_id != extent_id {
                    return Err(format!(
                        "young allocation {} points at extent {} but is indexed under {}",
                        allocation_id.get(),
                        record.extent_id,
                        extent_id
                    ));
                }
                if record.offset_bytes != offset_bytes {
                    return Err(format!(
                        "young allocation {} stored at offset {} but indexed under {}",
                        allocation_id.get(),
                        record.offset_bytes,
                        offset_bytes
                    ));
                }
                if record.role != extent.role {
                    return Err(format!(
                        "young allocation {} role {:?} disagrees with extent {} role {:?}",
                        allocation_id.get(),
                        record.role,
                        extent_id,
                        extent.role
                    ));
                }
                if record.offset_bytes % YOUNG_ALLOCATION_ALIGNMENT != 0 {
                    return Err(format!(
                        "young allocation {} offset {} violates {}-byte alignment",
                        allocation_id.get(),
                        record.offset_bytes,
                        YOUNG_ALLOCATION_ALIGNMENT
                    ));
                }
                let aligned_size = align_up(record.size_bytes, YOUNG_ALLOCATION_ALIGNMENT)
                    .ok_or_else(|| {
                        format!(
                            "young allocation {} size alignment overflowed",
                            allocation_id.get()
                        )
                    })?;
                let end = record
                    .offset_bytes
                    .checked_add(aligned_size)
                    .ok_or_else(|| {
                        format!(
                            "young allocation {} end overflowed usize",
                            allocation_id.get()
                        )
                    })?;
                if end > capacity_bytes {
                    return Err(format!(
                        "young allocation {} end {} exceeds nursery extent capacity {}",
                        allocation_id.get(),
                        end,
                        capacity_bytes
                    ));
                }
                if record.offset_bytes < previous_end {
                    return Err(format!(
                        "young extent {} allocations overlap around allocation {}",
                        extent_id,
                        allocation_id.get()
                    ));
                }
                previous_end = end;
            }
        }

        for (&allocation_id, record) in &self.allocations {
            let Some(extent) = self.extents.get(&record.extent_id) else {
                return Err(format!(
                    "young allocation {} references unknown extent {}",
                    allocation_id.get(),
                    record.extent_id
                ));
            };
            if extent.allocations.get(&record.offset_bytes) != Some(&allocation_id) {
                return Err(format!(
                    "young allocation {} is missing from extent {} index at offset {}",
                    allocation_id.get(),
                    record.extent_id,
                    record.offset_bytes
                ));
            }
        }

        Ok(())
    }

    fn allocate_in_role(
        &mut self,
        allocation_id: AllocationId,
        size_bytes: usize,
        role: YoungGenerationRole,
        age: u8,
    ) -> GcResult<AllocationSnapshot> {
        if size_bytes == 0 {
            return Err("allocation size must be non-zero".into());
        }
        if size_bytes > MEDIUM_OBJECT_MAX_BYTES {
            return Err(format!(
                "young allocation {} bytes exceeds nursery medium-object limit {}",
                size_bytes, MEDIUM_OBJECT_MAX_BYTES
            ));
        }
        if self.allocations.contains_key(&allocation_id) {
            return Err(format!(
                "young allocation {} is already live",
                allocation_id.get()
            ));
        }

        let aligned_size = align_up(size_bytes, YOUNG_ALLOCATION_ALIGNMENT)
            .ok_or_else(|| "young allocation alignment overflowed".to_string())?;
        let (extent_id, offset_bytes) = self.reserve_space(role, aligned_size)?;
        let extent = self
            .extents
            .get_mut(&extent_id)
            .ok_or_else(|| format!("unknown young extent {}", extent_id))?;
        extent.allocations.insert(offset_bytes, allocation_id);
        let record = YoungAllocationRecord {
            id: allocation_id,
            extent_id,
            offset_bytes,
            size_bytes,
            age,
            role,
        };
        let snapshot = self.snapshot_record(record);
        self.allocations.insert(allocation_id, record);
        Ok(snapshot)
    }

    fn reserve_space(
        &mut self,
        role: YoungGenerationRole,
        aligned_size: usize,
    ) -> GcResult<(u32, usize)> {
        let capacity_bytes = YOUNG_EXTENT_PAGE_CAPACITY * GC_HEAP_PAGE_SIZE;
        if aligned_size > capacity_bytes {
            return Err(format!(
                "young allocation {} bytes exceeds nursery extent capacity {}",
                aligned_size, capacity_bytes
            ));
        }

        let mut target_extent_id = self.extents.iter().rev().find_map(|(&extent_id, extent)| {
            if extent.role != role {
                return None;
            }
            let offset = align_up(extent.cursor, YOUNG_ALLOCATION_ALIGNMENT)?;
            (offset + aligned_size <= capacity_bytes).then_some(extent_id)
        });
        if target_extent_id.is_none() {
            target_extent_id = Some(self.create_extent(role));
        }

        let extent_id = target_extent_id.expect("nursery allocation always chooses an extent");
        let extent = self
            .extents
            .get_mut(&extent_id)
            .ok_or_else(|| format!("unknown young extent {}", extent_id))?;
        let offset_bytes = align_up(extent.cursor, YOUNG_ALLOCATION_ALIGNMENT)
            .ok_or_else(|| "young allocation alignment overflowed".to_string())?;
        let end = offset_bytes
            .checked_add(aligned_size)
            .ok_or_else(|| "young allocation end overflowed usize".to_string())?;
        if end > capacity_bytes {
            return Err(format!(
                "young extent {} cannot reserve {} bytes at offset {}",
                extent_id, aligned_size, offset_bytes
            ));
        }
        let (page_start, page_count) = page_span(offset_bytes, aligned_size);
        let committed_pages = page_start + page_count;
        extent.cursor = end;
        extent.committed_pages = extent.committed_pages.max(committed_pages);
        Ok((extent_id, offset_bytes))
    }

    fn create_extent(&mut self, role: YoungGenerationRole) -> u32 {
        let extent_id = self.next_extent_id;
        self.next_extent_id += 1;
        self.extents
            .insert(extent_id, YoungExtent::new(extent_id, role));
        extent_id
    }

    fn snapshot_record(&self, record: YoungAllocationRecord) -> AllocationSnapshot {
        let (page_start, page_count) = page_span(record.offset_bytes, record.size_bytes);
        AllocationSnapshot {
            id: record.id,
            space: HeapSpace::Young,
            size_bytes: record.size_bytes,
            extent_id: record.extent_id,
            committed_bytes: page_count * GC_HEAP_PAGE_SIZE,
            placement: AllocationPlacement::YoungLab {
                page_start,
                page_count,
                offset_bytes: record.offset_bytes,
                role: record.role,
                age: record.age,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct YoungAllocationRecord {
    id: AllocationId,
    extent_id: u32,
    offset_bytes: usize,
    size_bytes: usize,
    age: u8,
    role: YoungGenerationRole,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct YoungExtent {
    id: u32,
    role: YoungGenerationRole,
    cursor: usize,
    committed_pages: usize,
    allocations: BTreeMap<usize, AllocationId>,
}

impl YoungExtent {
    fn new(id: u32, role: YoungGenerationRole) -> Self {
        Self {
            id,
            role,
            cursor: 0,
            committed_pages: 0,
            allocations: BTreeMap::new(),
        }
    }
}

fn align_up(value: usize, alignment: usize) -> Option<usize> {
    debug_assert!(alignment.is_power_of_two());
    let mask = alignment - 1;
    value.checked_add(mask).map(|aligned| aligned & !mask)
}

fn page_span(offset_bytes: usize, size_bytes: usize) -> (usize, usize) {
    let page_start = offset_bytes / GC_HEAP_PAGE_SIZE;
    let end = offset_bytes
        .checked_add(size_bytes)
        .expect("young allocation end should fit into usize");
    let page_end = end.div_ceil(GC_HEAP_PAGE_SIZE);
    (page_start, page_end.saturating_sub(page_start).max(1))
}
