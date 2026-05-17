use std::collections::{BTreeMap, BTreeSet};

use super::tracing_descriptor::GcResult;
use super::write_barrier::{GC_HEAP_PAGE_SIZE, GC_REGION_SIZE, HeapSpace};

pub const SMALL_OBJECT_MAX_BYTES: usize = 8 * 1024;
pub const MEDIUM_OBJECT_MAX_BYTES: usize = 128 * 1024;
pub const EXTERNAL_FRAGMENTATION_GATE_BPS: usize = 2_000;
pub const PINNED_PRESSURE_GATE_BPS: usize = 1_000;
pub const PAGES_PER_REGION: usize = GC_REGION_SIZE / GC_HEAP_PAGE_SIZE;

pub const SMALL_OBJECT_SIZE_CLASSES: [usize; 35] = [
    16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768,
    896, 1024, 1280, 1536, 1792, 2048, 2560, 3072, 3584, 4096, 5120, 6144, 7168, 8192,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepAllocationOptions {
    pub externally_pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AllocationId(u64);

impl AllocationId {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ExtentId(u32);

impl ExtentId {
    fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct RunId(u32);

impl RunId {
    fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationPlacement {
    YoungLab {
        page_start: usize,
        page_count: usize,
        offset_bytes: usize,
        role: YoungGenerationRole,
        age: u8,
    },
    SmallRun {
        run_id: u32,
        slot_index: u16,
        slot_size: usize,
        total_slots: usize,
        live_slots: usize,
        page_start: usize,
        page_count: usize,
    },
    MediumSpan {
        page_start: usize,
        page_count: usize,
    },
    LargeObjectSpan {
        page_start: usize,
        page_count: usize,
        externally_pinned: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YoungGenerationRole {
    Eden,
    Survivor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocationSnapshot {
    pub id: AllocationId,
    pub space: HeapSpace,
    pub size_bytes: usize,
    pub extent_id: u32,
    pub committed_bytes: usize,
    pub placement: AllocationPlacement,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpaceSweepTelemetry {
    pub extent_count: usize,
    pub committed_bytes: usize,
    pub live_bytes: usize,
    pub free_bytes: usize,
    pub decommittable_bytes: usize,
    pub free_span_count: usize,
    pub largest_free_span_bytes: usize,
    pub external_fragmentation_bps: usize,
    pub partial_run_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepTelemetry {
    pub old: SpaceSweepTelemetry,
    pub pinned: SpaceSweepTelemetry,
    pub large_object: SpaceSweepTelemetry,
    pub total_committed_bytes: usize,
    pub externally_pinned_los_bytes: usize,
    pub pinned_committed_share_bps: usize,
    pub pinned_pressure: bool,
    pub los_coalescing_events: usize,
}

impl SweepTelemetry {
    pub fn space(&self, space: HeapSpace) -> Option<&SpaceSweepTelemetry> {
        match space {
            HeapSpace::Old => Some(&self.old),
            HeapSpace::Pinned => Some(&self.pinned),
            HeapSpace::LargeObject => Some(&self.large_object),
            HeapSpace::Young | HeapSpace::Metadata => None,
        }
    }

    fn space_mut(&mut self, space: HeapSpace) -> Option<&mut SpaceSweepTelemetry> {
        match space {
            HeapSpace::Old => Some(&mut self.old),
            HeapSpace::Pinned => Some(&mut self.pinned),
            HeapSpace::LargeObject => Some(&mut self.large_object),
            HeapSpace::Young | HeapSpace::Metadata => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepCycleSummary {
    pub epoch: u64,
    pub reclaimed_allocations: usize,
    pub reclaimed_bytes: usize,
    pub reclaimed_small_runs: usize,
    pub reclaimed_medium_spans: usize,
    pub reclaimed_large_objects: usize,
    pub pages_decommitted: usize,
    pub extents_released: usize,
    pub los_coalescing_events: usize,
    pub fragmentation_pressure: bool,
    pub pinned_pressure: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepVerifierState {
    pub enabled: bool,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug)]
struct AllocationRecord {
    id: AllocationId,
    space: HeapSpace,
    size_bytes: usize,
    extent_id: ExtentId,
    placement: AllocationPlacementRecord,
    externally_pinned: bool,
}

#[derive(Clone, Debug)]
enum AllocationPlacementRecord {
    Small {
        run_id: RunId,
        slot_index: u16,
        slot_size: usize,
        page_start: usize,
        page_count: usize,
    },
    Medium {
        page_start: usize,
        page_count: usize,
    },
    Large {
        page_start: usize,
        page_count: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageState {
    Free {
        committed: bool,
        free_since_epoch: Option<u64>,
    },
    SmallRun {
        run_id: RunId,
    },
    Medium {
        allocation: AllocationId,
    },
    LargeObject {
        allocation: AllocationId,
    },
}

#[derive(Clone, Debug)]
struct SmallRun {
    id: RunId,
    slot_size: usize,
    page_start: usize,
    page_count: usize,
    total_slots: usize,
    live_slots: BTreeMap<u16, AllocationId>,
    free_slots: Vec<u16>,
}

impl SmallRun {
    fn new(id: RunId, slot_size: usize, page_start: usize, page_count: usize) -> Self {
        let total_slots = page_count * GC_HEAP_PAGE_SIZE / slot_size;
        let free_slots = (1..u16::try_from(total_slots).expect("slot count should fit in u16"))
            .rev()
            .collect();
        Self {
            id,
            slot_size,
            page_start,
            page_count,
            total_slots,
            live_slots: BTreeMap::new(),
            free_slots,
        }
    }

    fn allocate_slot(&mut self, allocation_id: AllocationId) -> GcResult<u16> {
        let slot_index = if self.live_slots.is_empty() {
            0
        } else {
            self.free_slots
                .pop()
                .ok_or_else(|| format!("small run {} has no free slots", self.id.get()))?
        };
        self.live_slots.insert(slot_index, allocation_id);
        Ok(slot_index)
    }

    fn release_slot(&mut self, slot_index: u16) {
        self.live_slots.remove(&slot_index);
        if usize::from(slot_index) < self.total_slots {
            self.free_slots.push(slot_index);
        }
    }
}

#[derive(Clone, Debug)]
struct Extent {
    space: HeapSpace,
    pages: Vec<PageState>,
    small_runs: BTreeMap<RunId, SmallRun>,
}

impl Extent {
    fn new(space: HeapSpace, page_capacity: usize) -> Self {
        Self {
            space,
            pages: vec![
                PageState::Free {
                    committed: false,
                    free_since_epoch: None,
                };
                page_capacity
            ],
            small_runs: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FreeSpanCandidate {
    extent_id: ExtentId,
    start_page: usize,
    page_count: usize,
    committed_pages: usize,
}

#[derive(Default)]
pub struct SweepHeap {
    current_epoch: u64,
    next_allocation_id: u64,
    next_extent_id: u32,
    next_run_id: u32,
    marks: BTreeSet<AllocationId>,
    allocations: BTreeMap<AllocationId, AllocationRecord>,
    extents: BTreeMap<ExtentId, Extent>,
    los_coalescing_events: usize,
    verifier: SweepVerifierState,
}

impl SweepHeap {
    pub(crate) fn reserve_allocation_id(&mut self) -> AllocationId {
        self.next_allocation()
    }

    pub fn enable_verification(&mut self, enabled: bool) {
        self.verifier.enabled = enabled;
    }

    pub fn take_verification_failures(&mut self) -> Vec<String> {
        std::mem::take(&mut self.verifier.failures)
    }

    pub fn assert_verified_clean(&mut self) -> GcResult<()> {
        let failures = self.take_verification_failures();
        if failures.is_empty() {
            return Ok(());
        }
        Err(format!(
            "sweep heap verifier recorded {} failure(s): {}",
            failures.len(),
            failures.join(" | ")
        ))
    }

    pub fn verify_integrity(&self) -> GcResult<()> {
        for marked in &self.marks {
            if !self.allocations.contains_key(marked) {
                return Err(format!(
                    "mark set references unknown allocation {}",
                    marked.get()
                ));
            }
        }

        let max_allocation_id = self
            .allocations
            .keys()
            .copied()
            .max()
            .map(AllocationId::get)
            .unwrap_or(0);
        if max_allocation_id > self.next_allocation_id {
            return Err(format!(
                "next allocation id {} regressed behind live allocation {}",
                self.next_allocation_id, max_allocation_id
            ));
        }

        let max_extent_id = self
            .extents
            .keys()
            .copied()
            .max()
            .map(ExtentId::get)
            .unwrap_or(0);
        if !self.extents.is_empty() && max_extent_id >= self.next_extent_id {
            return Err(format!(
                "next extent id {} regressed behind live extent {}",
                self.next_extent_id, max_extent_id
            ));
        }

        let mut max_run_id = 0u32;
        for (&extent_id, extent) in &self.extents {
            match extent.space {
                HeapSpace::Old | HeapSpace::Pinned | HeapSpace::LargeObject => {}
                HeapSpace::Young | HeapSpace::Metadata => {
                    return Err(format!(
                        "extent {} uses unmanaged sweep space {:?}",
                        extent_id.get(),
                        extent.space
                    ));
                }
            }

            if extent.pages.is_empty() {
                return Err(format!("extent {} has zero pages", extent_id.get()));
            }

            match extent.space {
                HeapSpace::Old | HeapSpace::Pinned if extent.pages.len() < PAGES_PER_REGION => {
                    return Err(format!(
                        "extent {} in {:?} has {} pages, below region minimum {}",
                        extent_id.get(),
                        extent.space,
                        extent.pages.len(),
                        PAGES_PER_REGION
                    ));
                }
                HeapSpace::LargeObject if extent.pages.len() % PAGES_PER_REGION != 0 => {
                    return Err(format!(
                        "large-object extent {} has {} pages, which is not region aligned",
                        extent_id.get(),
                        extent.pages.len()
                    ));
                }
                HeapSpace::Old
                | HeapSpace::Pinned
                | HeapSpace::LargeObject
                | HeapSpace::Young
                | HeapSpace::Metadata => {}
            }

            if extent.space == HeapSpace::LargeObject && !extent.small_runs.is_empty() {
                return Err(format!(
                    "large-object extent {} still tracks small runs",
                    extent_id.get()
                ));
            }

            for (page_index, page) in extent.pages.iter().enumerate() {
                match page {
                    PageState::Free {
                        committed: _,
                        free_since_epoch,
                    } => {
                        if free_since_epoch.is_some_and(|epoch| epoch > self.current_epoch) {
                            return Err(format!(
                                "extent {} page {} was freed in future epoch {} > {}",
                                extent_id.get(),
                                page_index,
                                free_since_epoch.unwrap_or_default(),
                                self.current_epoch
                            ));
                        }
                    }
                    PageState::SmallRun { run_id } => {
                        let Some(run) = extent.small_runs.get(run_id) else {
                            return Err(format!(
                                "extent {} page {} references unknown run {}",
                                extent_id.get(),
                                page_index,
                                run_id.get()
                            ));
                        };
                        if page_index < run.page_start
                            || page_index >= run.page_start + run.page_count
                        {
                            return Err(format!(
                                "extent {} page {} points at run {} outside that run's span {}..{}",
                                extent_id.get(),
                                page_index,
                                run_id.get(),
                                run.page_start,
                                run.page_start + run.page_count
                            ));
                        }
                    }
                    PageState::Medium { allocation } => {
                        let Some(record) = self.allocations.get(allocation) else {
                            return Err(format!(
                                "extent {} page {} references unknown medium allocation {}",
                                extent_id.get(),
                                page_index,
                                allocation.get()
                            ));
                        };
                        let AllocationPlacementRecord::Medium {
                            page_start,
                            page_count,
                        } = record.placement
                        else {
                            return Err(format!(
                                "extent {} page {} claims medium allocation {} but placement differs",
                                extent_id.get(),
                                page_index,
                                allocation.get()
                            ));
                        };
                        if record.extent_id != extent_id
                            || page_index < page_start
                            || page_index >= page_start + page_count
                        {
                            return Err(format!(
                                "extent {} page {} falls outside medium allocation {} span {}..{}",
                                extent_id.get(),
                                page_index,
                                allocation.get(),
                                page_start,
                                page_start + page_count
                            ));
                        }
                    }
                    PageState::LargeObject { allocation } => {
                        let Some(record) = self.allocations.get(allocation) else {
                            return Err(format!(
                                "extent {} page {} references unknown large allocation {}",
                                extent_id.get(),
                                page_index,
                                allocation.get()
                            ));
                        };
                        let AllocationPlacementRecord::Large {
                            page_start,
                            page_count,
                        } = record.placement
                        else {
                            return Err(format!(
                                "extent {} page {} claims large allocation {} but placement differs",
                                extent_id.get(),
                                page_index,
                                allocation.get()
                            ));
                        };
                        if record.extent_id != extent_id
                            || page_index < page_start
                            || page_index >= page_start + page_count
                        {
                            return Err(format!(
                                "extent {} page {} falls outside large allocation {} span {}..{}",
                                extent_id.get(),
                                page_index,
                                allocation.get(),
                                page_start,
                                page_start + page_count
                            ));
                        }
                    }
                }
            }

            for (&run_id, run) in &extent.small_runs {
                max_run_id = max_run_id.max(run_id.get());
                if run.id != run_id {
                    return Err(format!(
                        "extent {} stores run {} under mismatched key {}",
                        extent_id.get(),
                        run.id.get(),
                        run_id.get()
                    ));
                }
                if run.live_slots.is_empty() {
                    return Err(format!(
                        "extent {} run {} is empty but still published",
                        extent_id.get(),
                        run_id.get()
                    ));
                }
                if size_class_for(run.slot_size) != Some(run.slot_size) {
                    return Err(format!(
                        "extent {} run {} uses non-canonical slot size {}",
                        extent_id.get(),
                        run_id.get(),
                        run.slot_size
                    ));
                }
                if run.page_count != small_run_page_count(run.slot_size) {
                    return Err(format!(
                        "extent {} run {} spans {} pages but class {} requires {}",
                        extent_id.get(),
                        run_id.get(),
                        run.page_count,
                        run.slot_size,
                        small_run_page_count(run.slot_size)
                    ));
                }
                if run.page_start + run.page_count > extent.pages.len() {
                    return Err(format!(
                        "extent {} run {} span {}..{} exceeds extent capacity {}",
                        extent_id.get(),
                        run_id.get(),
                        run.page_start,
                        run.page_start + run.page_count,
                        extent.pages.len()
                    ));
                }
                let expected_total_slots = run.page_count * GC_HEAP_PAGE_SIZE / run.slot_size;
                if run.total_slots != expected_total_slots {
                    return Err(format!(
                        "extent {} run {} reports {} slots but geometry yields {}",
                        extent_id.get(),
                        run_id.get(),
                        run.total_slots,
                        expected_total_slots
                    ));
                }
                for page in &extent.pages[run.page_start..run.page_start + run.page_count] {
                    if !matches!(
                        *page,
                        PageState::SmallRun { run_id: page_run } if page_run == run_id
                    ) {
                        return Err(format!(
                            "extent {} run {} span does not own all pages in {}..{}",
                            extent_id.get(),
                            run_id.get(),
                            run.page_start,
                            run.page_start + run.page_count
                        ));
                    }
                }

                let mut free_slots = BTreeSet::new();
                for &slot_index in &run.free_slots {
                    if usize::from(slot_index) >= run.total_slots {
                        return Err(format!(
                            "extent {} run {} publishes out-of-range free slot {}",
                            extent_id.get(),
                            run_id.get(),
                            slot_index
                        ));
                    }
                    if !free_slots.insert(slot_index) {
                        return Err(format!(
                            "extent {} run {} duplicates free slot {}",
                            extent_id.get(),
                            run_id.get(),
                            slot_index
                        ));
                    }
                    if run.live_slots.contains_key(&slot_index) {
                        return Err(format!(
                            "extent {} run {} publishes slot {} as both free and live",
                            extent_id.get(),
                            run_id.get(),
                            slot_index
                        ));
                    }
                }
                if run.live_slots.len() + free_slots.len() != run.total_slots {
                    return Err(format!(
                        "extent {} run {} accounts for {} live + {} free slots but expects {}",
                        extent_id.get(),
                        run_id.get(),
                        run.live_slots.len(),
                        free_slots.len(),
                        run.total_slots
                    ));
                }
            }
        }

        if max_run_id > self.next_run_id {
            return Err(format!(
                "next run id {} regressed behind live run {}",
                self.next_run_id, max_run_id
            ));
        }

        for (&allocation_id, record) in &self.allocations {
            if record.id != allocation_id {
                return Err(format!(
                    "allocation map stores id {} under mismatched key {}",
                    record.id.get(),
                    allocation_id.get()
                ));
            }

            let extent = self.extents.get(&record.extent_id).ok_or_else(|| {
                format!(
                    "allocation {} references unknown extent {}",
                    allocation_id.get(),
                    record.extent_id.get()
                )
            })?;
            if record.space != extent.space {
                return Err(format!(
                    "allocation {} claims {:?} but lives in {:?} extent {}",
                    allocation_id.get(),
                    record.space,
                    extent.space,
                    record.extent_id.get()
                ));
            }
            if record.externally_pinned
                && !matches!(record.space, HeapSpace::Pinned | HeapSpace::LargeObject)
            {
                return Err(format!(
                    "allocation {} is externally pinned in invalid space {:?}",
                    allocation_id.get(),
                    record.space
                ));
            }

            match &record.placement {
                AllocationPlacementRecord::Small {
                    run_id,
                    slot_index,
                    slot_size,
                    page_start,
                    page_count,
                } => {
                    if record.size_bytes > SMALL_OBJECT_MAX_BYTES {
                        return Err(format!(
                            "small allocation {} stores oversized payload {}",
                            allocation_id.get(),
                            record.size_bytes
                        ));
                    }
                    if size_class_for(record.size_bytes) != Some(*slot_size) {
                        return Err(format!(
                            "small allocation {} stores slot size {} that does not match canonical class for {} bytes",
                            allocation_id.get(),
                            slot_size,
                            record.size_bytes
                        ));
                    }
                    let run = extent.small_runs.get(run_id).ok_or_else(|| {
                        format!(
                            "small allocation {} references unknown run {}",
                            allocation_id.get(),
                            run_id.get()
                        )
                    })?;
                    if run.slot_size != *slot_size
                        || run.page_start != *page_start
                        || run.page_count != *page_count
                    {
                        return Err(format!(
                            "small allocation {} placement disagrees with run {} geometry",
                            allocation_id.get(),
                            run_id.get()
                        ));
                    }
                    if run.live_slots.get(slot_index) != Some(&allocation_id) {
                        return Err(format!(
                            "small allocation {} is missing from run {} live slot {}",
                            allocation_id.get(),
                            run_id.get(),
                            slot_index
                        ));
                    }
                }
                AllocationPlacementRecord::Medium {
                    page_start,
                    page_count,
                } => {
                    if record.size_bytes <= SMALL_OBJECT_MAX_BYTES
                        || record.size_bytes > MEDIUM_OBJECT_MAX_BYTES
                    {
                        return Err(format!(
                            "medium allocation {} stores invalid payload size {}",
                            allocation_id.get(),
                            record.size_bytes
                        ));
                    }
                    if *page_count != medium_page_count(record.size_bytes) {
                        return Err(format!(
                            "medium allocation {} spans {} pages but size {} requires {}",
                            allocation_id.get(),
                            page_count,
                            record.size_bytes,
                            medium_page_count(record.size_bytes)
                        ));
                    }
                    if *page_start + *page_count > extent.pages.len() {
                        return Err(format!(
                            "medium allocation {} span {}..{} exceeds extent {} capacity {}",
                            allocation_id.get(),
                            page_start,
                            page_start + page_count,
                            record.extent_id.get(),
                            extent.pages.len()
                        ));
                    }
                    for page in &extent.pages[*page_start..*page_start + *page_count] {
                        if !matches!(
                            *page,
                            PageState::Medium { allocation: page_allocation }
                                if page_allocation == allocation_id
                        ) {
                            return Err(format!(
                                "medium allocation {} does not own every page in {}..{}",
                                allocation_id.get(),
                                page_start,
                                page_start + page_count
                            ));
                        }
                    }
                }
                AllocationPlacementRecord::Large {
                    page_start,
                    page_count,
                } => {
                    if record.space != HeapSpace::LargeObject
                        || record.size_bytes <= MEDIUM_OBJECT_MAX_BYTES
                    {
                        return Err(format!(
                            "large allocation {} stores invalid space/size {:?}/{}",
                            allocation_id.get(),
                            record.space,
                            record.size_bytes
                        ));
                    }
                    if *page_count != large_page_count(record.size_bytes) {
                        return Err(format!(
                            "large allocation {} spans {} pages but size {} requires {}",
                            allocation_id.get(),
                            page_count,
                            record.size_bytes,
                            large_page_count(record.size_bytes)
                        ));
                    }
                    if *page_start + *page_count > extent.pages.len() {
                        return Err(format!(
                            "large allocation {} span {}..{} exceeds extent {} capacity {}",
                            allocation_id.get(),
                            page_start,
                            page_start + page_count,
                            record.extent_id.get(),
                            extent.pages.len()
                        ));
                    }
                    for page in &extent.pages[*page_start..*page_start + *page_count] {
                        if !matches!(
                            *page,
                            PageState::LargeObject { allocation: page_allocation }
                                if page_allocation == allocation_id
                        ) {
                            return Err(format!(
                                "large allocation {} does not own every page in {}..{}",
                                allocation_id.get(),
                                page_start,
                                page_start + page_count
                            ));
                        }
                    }
                }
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
        requested_space: HeapSpace,
        size_bytes: usize,
        options: SweepAllocationOptions,
    ) -> GcResult<AllocationSnapshot> {
        let allocation_id = self.next_allocation();
        self.allocate_with_id(allocation_id, requested_space, size_bytes, options)
    }

    pub(crate) fn allocate_with_id(
        &mut self,
        allocation_id: AllocationId,
        requested_space: HeapSpace,
        size_bytes: usize,
        options: SweepAllocationOptions,
    ) -> GcResult<AllocationSnapshot> {
        validate_allocation_request(requested_space, size_bytes, options)?;
        if self.allocations.contains_key(&allocation_id) {
            return Err(format!(
                "allocation id {} is already live in the sweep heap",
                allocation_id.get()
            ));
        }
        self.next_allocation_id = self.next_allocation_id.max(allocation_id.get());

        let actual_space = normalized_space_for_request(requested_space, size_bytes);
        let record = if size_bytes <= SMALL_OBJECT_MAX_BYTES {
            let slot_size = size_class_for(size_bytes)
                .ok_or_else(|| format!("no size class can satisfy {size_bytes} bytes"))?;
            self.allocate_small(
                allocation_id,
                actual_space,
                size_bytes,
                slot_size,
                options.externally_pinned,
            )?
        } else if size_bytes <= MEDIUM_OBJECT_MAX_BYTES {
            self.allocate_medium(
                allocation_id,
                actual_space,
                size_bytes,
                options.externally_pinned,
            )?
        } else {
            self.allocate_large(
                allocation_id,
                actual_space,
                size_bytes,
                options.externally_pinned,
            )?
        };

        self.allocations.insert(allocation_id, record);
        self.verify_after_mutation("allocation")?;
        self.snapshot(allocation_id)
    }

    pub fn mark_live(&mut self, allocation_id: AllocationId) -> GcResult<()> {
        if !self.allocations.contains_key(&allocation_id) {
            return Err(format!(
                "cannot mark unknown allocation {}",
                allocation_id.get()
            ));
        }
        self.marks.insert(allocation_id);
        self.verify_after_mutation("mark_live")?;
        Ok(())
    }

    pub fn mark_all<I>(&mut self, allocations: I) -> GcResult<()>
    where
        I: IntoIterator<Item = AllocationId>,
    {
        for allocation_id in allocations {
            if !self.allocations.contains_key(&allocation_id) {
                return Err(format!(
                    "cannot mark unknown allocation {}",
                    allocation_id.get()
                ));
            }
            self.marks.insert(allocation_id);
        }
        self.verify_after_mutation("mark_all")?;
        Ok(())
    }

    pub fn contains(&self, allocation_id: AllocationId) -> bool {
        self.allocations.contains_key(&allocation_id)
    }

    pub fn snapshot(&self, allocation_id: AllocationId) -> GcResult<AllocationSnapshot> {
        let record = self
            .allocations
            .get(&allocation_id)
            .ok_or_else(|| format!("unknown allocation {}", allocation_id.get()))?;
        let placement = match &record.placement {
            AllocationPlacementRecord::Small {
                run_id,
                slot_index,
                slot_size,
                page_start,
                page_count,
            } => {
                let extent = self
                    .extents
                    .get(&record.extent_id)
                    .ok_or_else(|| format!("unknown extent {}", record.extent_id.get()))?;
                let run = extent
                    .small_runs
                    .get(run_id)
                    .ok_or_else(|| format!("unknown small run {}", run_id.get()))?;
                AllocationPlacement::SmallRun {
                    run_id: run_id.get(),
                    slot_index: *slot_index,
                    slot_size: *slot_size,
                    total_slots: run.total_slots,
                    live_slots: run.live_slots.len(),
                    page_start: *page_start,
                    page_count: *page_count,
                }
            }
            AllocationPlacementRecord::Medium {
                page_start,
                page_count,
            } => AllocationPlacement::MediumSpan {
                page_start: *page_start,
                page_count: *page_count,
            },
            AllocationPlacementRecord::Large {
                page_start,
                page_count,
            } => AllocationPlacement::LargeObjectSpan {
                page_start: *page_start,
                page_count: *page_count,
                externally_pinned: record.externally_pinned,
            },
        };

        Ok(AllocationSnapshot {
            id: record.id,
            space: record.space,
            size_bytes: record.size_bytes,
            extent_id: record.extent_id.get(),
            committed_bytes: placement_page_count(&placement) * GC_HEAP_PAGE_SIZE,
            placement,
        })
    }

    pub fn telemetry(&self) -> SweepTelemetry {
        let mut telemetry = SweepTelemetry::default();
        for extent in self.extents.values() {
            let Some(space) = telemetry.space_mut(extent.space) else {
                continue;
            };
            space.extent_count += 1;
            let mut free_pages = 0usize;
            let mut largest_free_span_pages = 0usize;
            let mut free_span_count = 0usize;
            let mut cursor = 0usize;
            while cursor < extent.pages.len() {
                match extent.pages[cursor] {
                    PageState::Free { .. } => {
                        let span_start = cursor;
                        let mut span_pages = 0usize;
                        let mut span_committed_pages = 0usize;
                        let mut span_decommittable_pages = 0usize;
                        while cursor < extent.pages.len() {
                            match extent.pages[cursor] {
                                PageState::Free {
                                    committed,
                                    free_since_epoch,
                                } => {
                                    span_pages += 1;
                                    if committed {
                                        span_committed_pages += 1;
                                        if free_since_epoch
                                            .is_some_and(|epoch| epoch < self.current_epoch)
                                        {
                                            span_decommittable_pages += 1;
                                        }
                                    }
                                    cursor += 1;
                                }
                                PageState::SmallRun { .. }
                                | PageState::Medium { .. }
                                | PageState::LargeObject { .. } => break,
                            }
                        }
                        let _ = span_start;
                        free_pages += span_pages;
                        largest_free_span_pages = largest_free_span_pages.max(span_pages);
                        free_span_count += 1;
                        space.free_bytes += span_pages * GC_HEAP_PAGE_SIZE;
                        space.committed_bytes += span_committed_pages * GC_HEAP_PAGE_SIZE;
                        space.decommittable_bytes += span_decommittable_pages * GC_HEAP_PAGE_SIZE;
                    }
                    PageState::SmallRun { .. }
                    | PageState::Medium { .. }
                    | PageState::LargeObject { .. } => {
                        space.committed_bytes += GC_HEAP_PAGE_SIZE;
                        cursor += 1;
                    }
                }
            }
            space.free_span_count += free_span_count;
            space.largest_free_span_bytes = largest_free_span_pages * GC_HEAP_PAGE_SIZE;
            if free_pages > 0 {
                space.external_fragmentation_bps =
                    ((free_pages - largest_free_span_pages) * 10_000) / free_pages;
            }
            space.partial_run_count += extent
                .small_runs
                .values()
                .filter(|run| !run.live_slots.is_empty() && run.live_slots.len() < run.total_slots)
                .count();
        }

        for allocation in self.allocations.values() {
            if let Some(space) = telemetry.space_mut(allocation.space) {
                space.live_bytes += allocation.size_bytes;
            }
            if allocation.space == HeapSpace::LargeObject && allocation.externally_pinned {
                telemetry.externally_pinned_los_bytes += allocation.committed_bytes();
            }
        }

        telemetry.total_committed_bytes = telemetry.old.committed_bytes
            + telemetry.pinned.committed_bytes
            + telemetry.large_object.committed_bytes;
        let pinned_numerator =
            telemetry.pinned.committed_bytes + telemetry.externally_pinned_los_bytes;
        if telemetry.total_committed_bytes > 0 {
            telemetry.pinned_committed_share_bps =
                (pinned_numerator * 10_000) / telemetry.total_committed_bytes;
        }
        telemetry.pinned_pressure = telemetry.pinned_committed_share_bps > PINNED_PRESSURE_GATE_BPS;
        telemetry.los_coalescing_events = self.los_coalescing_events;
        telemetry
    }

    pub fn sweep(&mut self) -> GcResult<SweepCycleSummary> {
        self.current_epoch = self
            .current_epoch
            .checked_add(1)
            .ok_or_else(|| "sweep epoch overflowed".to_string())?;
        let mut summary = SweepCycleSummary {
            epoch: self.current_epoch,
            ..SweepCycleSummary::default()
        };
        let extent_ids = self.extents.keys().copied().collect::<Vec<_>>();
        for extent_id in extent_ids {
            self.sweep_extent(extent_id, &mut summary)?;
        }

        let mut releasable_extents = Vec::new();
        for (&extent_id, extent) in &self.extents {
            if extent.pages.iter().all(|page| {
                matches!(
                    page,
                    PageState::Free {
                        committed: false,
                        ..
                    }
                )
            }) {
                releasable_extents.push(extent_id);
            }
        }
        for extent_id in releasable_extents {
            self.extents.remove(&extent_id);
            summary.extents_released += 1;
        }

        self.marks.clear();
        let telemetry = self.telemetry();
        summary.los_coalescing_events = self.los_coalescing_events;
        summary.fragmentation_pressure = telemetry.old.external_fragmentation_bps
            > EXTERNAL_FRAGMENTATION_GATE_BPS
            || telemetry.large_object.external_fragmentation_bps > EXTERNAL_FRAGMENTATION_GATE_BPS;
        summary.pinned_pressure = telemetry.pinned_pressure;
        self.verify_after_mutation("sweep")?;
        Ok(summary)
    }

    fn allocate_small(
        &mut self,
        allocation_id: AllocationId,
        space: HeapSpace,
        size_bytes: usize,
        slot_size: usize,
        externally_pinned: bool,
    ) -> GcResult<AllocationRecord> {
        if let Some((extent_id, run_id)) = self.find_reusable_small_run(space, slot_size) {
            let extent = self
                .extents
                .get_mut(&extent_id)
                .ok_or_else(|| format!("unknown extent {}", extent_id.get()))?;
            let run = extent
                .small_runs
                .get_mut(&run_id)
                .ok_or_else(|| format!("unknown small run {}", run_id.get()))?;
            let slot_index = run.allocate_slot(allocation_id)?;
            return Ok(AllocationRecord {
                id: allocation_id,
                space,
                size_bytes,
                extent_id,
                placement: AllocationPlacementRecord::Small {
                    run_id,
                    slot_index,
                    slot_size,
                    page_start: run.page_start,
                    page_count: run.page_count,
                },
                externally_pinned,
            });
        }

        let run_page_count = small_run_page_count(slot_size);
        let candidate = self
            .find_best_free_span(space, run_page_count)
            .unwrap_or_else(|| self.create_extent_for(space, run_page_count));
        let run_id = self.next_run();
        let extent = self
            .extents
            .get_mut(&candidate.extent_id)
            .ok_or_else(|| format!("unknown extent {}", candidate.extent_id.get()))?;
        let mut run = SmallRun::new(run_id, slot_size, candidate.start_page, run_page_count);
        let slot_index = run.allocate_slot(allocation_id)?;
        occupy_pages(
            &mut extent.pages,
            candidate.start_page,
            run_page_count,
            PageState::SmallRun { run_id },
        )?;
        extent.small_runs.insert(run_id, run);
        Ok(AllocationRecord {
            id: allocation_id,
            space,
            size_bytes,
            extent_id: candidate.extent_id,
            placement: AllocationPlacementRecord::Small {
                run_id,
                slot_index,
                slot_size,
                page_start: candidate.start_page,
                page_count: run_page_count,
            },
            externally_pinned,
        })
    }

    fn allocate_medium(
        &mut self,
        allocation_id: AllocationId,
        space: HeapSpace,
        size_bytes: usize,
        externally_pinned: bool,
    ) -> GcResult<AllocationRecord> {
        let page_count = medium_page_count(size_bytes);
        let candidate = self
            .find_best_free_span(space, page_count)
            .unwrap_or_else(|| self.create_extent_for(space, page_count));
        let extent = self
            .extents
            .get_mut(&candidate.extent_id)
            .ok_or_else(|| format!("unknown extent {}", candidate.extent_id.get()))?;
        occupy_pages(
            &mut extent.pages,
            candidate.start_page,
            page_count,
            PageState::Medium {
                allocation: allocation_id,
            },
        )?;
        Ok(AllocationRecord {
            id: allocation_id,
            space,
            size_bytes,
            extent_id: candidate.extent_id,
            placement: AllocationPlacementRecord::Medium {
                page_start: candidate.start_page,
                page_count,
            },
            externally_pinned,
        })
    }

    fn allocate_large(
        &mut self,
        allocation_id: AllocationId,
        space: HeapSpace,
        size_bytes: usize,
        externally_pinned: bool,
    ) -> GcResult<AllocationRecord> {
        let page_count = large_page_count(size_bytes);
        let candidate = self
            .find_best_free_span(space, page_count)
            .unwrap_or_else(|| self.create_extent_for(space, page_count));
        let extent = self
            .extents
            .get_mut(&candidate.extent_id)
            .ok_or_else(|| format!("unknown extent {}", candidate.extent_id.get()))?;
        occupy_pages(
            &mut extent.pages,
            candidate.start_page,
            page_count,
            PageState::LargeObject {
                allocation: allocation_id,
            },
        )?;
        Ok(AllocationRecord {
            id: allocation_id,
            space,
            size_bytes,
            extent_id: candidate.extent_id,
            placement: AllocationPlacementRecord::Large {
                page_start: candidate.start_page,
                page_count,
            },
            externally_pinned,
        })
    }

    fn sweep_extent(
        &mut self,
        extent_id: ExtentId,
        summary: &mut SweepCycleSummary,
    ) -> GcResult<()> {
        let mut run_deaths = Vec::new();
        let mut medium_deaths = Vec::new();
        let mut large_deaths = Vec::new();

        {
            let extent = self
                .extents
                .get(&extent_id)
                .ok_or_else(|| format!("unknown extent {}", extent_id.get()))?;
            for run in extent.small_runs.values() {
                for (&slot_index, &allocation_id) in &run.live_slots {
                    if !self.marks.contains(&allocation_id) {
                        run_deaths.push((run.id, slot_index, allocation_id));
                    }
                }
            }
            for page in &extent.pages {
                match page {
                    PageState::Medium { allocation } if !self.marks.contains(allocation) => {
                        medium_deaths.push(*allocation);
                    }
                    PageState::LargeObject { allocation } if !self.marks.contains(allocation) => {
                        if !large_deaths.contains(allocation) {
                            large_deaths.push(*allocation);
                        }
                    }
                    PageState::Free { .. }
                    | PageState::SmallRun { .. }
                    | PageState::Medium { .. }
                    | PageState::LargeObject { .. } => {}
                }
            }
        }

        {
            let extent = self
                .extents
                .get_mut(&extent_id)
                .ok_or_else(|| format!("unknown extent {}", extent_id.get()))?;
            let mut emptied_runs = Vec::new();
            for (run_id, slot_index, allocation_id) in run_deaths {
                let record = self
                    .allocations
                    .remove(&allocation_id)
                    .ok_or_else(|| format!("missing allocation record {}", allocation_id.get()))?;
                if let Some(run) = extent.small_runs.get_mut(&run_id) {
                    run.release_slot(slot_index);
                    summary.reclaimed_allocations += 1;
                    summary.reclaimed_bytes += record.size_bytes;
                    if run.live_slots.is_empty() {
                        emptied_runs.push(run_id);
                    }
                }
            }
            for run_id in emptied_runs {
                if let Some(run) = extent.small_runs.remove(&run_id) {
                    free_pages(
                        &mut extent.pages,
                        run.page_start,
                        run.page_count,
                        self.current_epoch,
                    )?;
                    summary.reclaimed_small_runs += 1;
                }
            }
        }

        for allocation_id in dedup_sorted(medium_deaths) {
            let Some(record) = self.allocations.remove(&allocation_id) else {
                continue;
            };
            let AllocationPlacementRecord::Medium {
                page_start,
                page_count,
            } = record.placement
            else {
                return Err(format!(
                    "allocation {} was expected to be a medium span",
                    allocation_id.get()
                ));
            };
            let extent = self
                .extents
                .get_mut(&extent_id)
                .ok_or_else(|| format!("unknown extent {}", extent_id.get()))?;
            free_pages(
                &mut extent.pages,
                page_start,
                page_count,
                self.current_epoch,
            )?;
            summary.reclaimed_allocations += 1;
            summary.reclaimed_bytes += record.size_bytes;
            summary.reclaimed_medium_spans += 1;
        }

        for allocation_id in dedup_sorted(large_deaths) {
            let Some(record) = self.allocations.remove(&allocation_id) else {
                continue;
            };
            let AllocationPlacementRecord::Large {
                page_start,
                page_count,
            } = record.placement
            else {
                return Err(format!(
                    "allocation {} was expected to be a large-object span",
                    allocation_id.get()
                ));
            };
            let extent = self
                .extents
                .get_mut(&extent_id)
                .ok_or_else(|| format!("unknown extent {}", extent_id.get()))?;
            let merges = adjacent_free_neighbor_count(&extent.pages, page_start, page_count);
            self.los_coalescing_events += merges;
            free_pages(
                &mut extent.pages,
                page_start,
                page_count,
                self.current_epoch,
            )?;
            summary.reclaimed_allocations += 1;
            summary.reclaimed_bytes += record.size_bytes;
            summary.reclaimed_large_objects += 1;
        }

        let extent = self
            .extents
            .get_mut(&extent_id)
            .ok_or_else(|| format!("unknown extent {}", extent_id.get()))?;
        for page in &mut extent.pages {
            if let PageState::Free {
                committed,
                free_since_epoch,
            } = page
            {
                if *committed && free_since_epoch.is_some_and(|epoch| epoch < self.current_epoch) {
                    *committed = false;
                    summary.pages_decommitted += 1;
                }
            }
        }
        Ok(())
    }

    fn find_reusable_small_run(
        &self,
        space: HeapSpace,
        slot_size: usize,
    ) -> Option<(ExtentId, RunId)> {
        let mut best = None;
        let mut best_live_slots = 0usize;
        for (&extent_id, extent) in &self.extents {
            if extent.space != space {
                continue;
            }
            for run in extent.small_runs.values() {
                if run.slot_size != slot_size || run.free_slots.is_empty() {
                    continue;
                }
                let live_slots = run.live_slots.len();
                if best.is_none() || live_slots > best_live_slots {
                    best = Some((extent_id, run.id));
                    best_live_slots = live_slots;
                }
            }
        }
        best
    }

    fn find_best_free_span(
        &self,
        space: HeapSpace,
        needed_pages: usize,
    ) -> Option<FreeSpanCandidate> {
        let mut best = None;
        for (&extent_id, extent) in &self.extents {
            if extent.space != space {
                continue;
            }
            let mut cursor = 0usize;
            while cursor < extent.pages.len() {
                match extent.pages[cursor] {
                    PageState::Free { .. } => {
                        let start = cursor;
                        let mut page_count = 0usize;
                        let mut committed_pages = 0usize;
                        while cursor < extent.pages.len() {
                            match extent.pages[cursor] {
                                PageState::Free { committed, .. } => {
                                    page_count += 1;
                                    if committed {
                                        committed_pages += 1;
                                    }
                                    cursor += 1;
                                }
                                PageState::SmallRun { .. }
                                | PageState::Medium { .. }
                                | PageState::LargeObject { .. } => break,
                            }
                        }
                        if page_count >= needed_pages {
                            let candidate = FreeSpanCandidate {
                                extent_id,
                                start_page: start,
                                page_count,
                                committed_pages,
                            };
                            if is_better_free_span(candidate, best, needed_pages) {
                                best = Some(candidate);
                            }
                        }
                    }
                    PageState::SmallRun { .. }
                    | PageState::Medium { .. }
                    | PageState::LargeObject { .. } => cursor += 1,
                }
            }
        }
        best
    }

    fn create_extent_for(&mut self, space: HeapSpace, needed_pages: usize) -> FreeSpanCandidate {
        let extent_id = ExtentId(self.next_extent_id);
        self.next_extent_id += 1;
        let page_capacity = match space {
            HeapSpace::LargeObject => needed_pages.div_ceil(PAGES_PER_REGION) * PAGES_PER_REGION,
            HeapSpace::Old | HeapSpace::Pinned => needed_pages.max(PAGES_PER_REGION),
            HeapSpace::Young | HeapSpace::Metadata => needed_pages.max(PAGES_PER_REGION),
        };
        self.extents
            .insert(extent_id, Extent::new(space, page_capacity));
        FreeSpanCandidate {
            extent_id,
            start_page: 0,
            page_count: page_capacity,
            committed_pages: 0,
        }
    }

    fn next_allocation(&mut self) -> AllocationId {
        self.next_allocation_id += 1;
        AllocationId(self.next_allocation_id)
    }

    fn next_run(&mut self) -> RunId {
        self.next_run_id += 1;
        RunId(self.next_run_id)
    }

    fn verify_after_mutation(&mut self, operation: &str) -> GcResult<()> {
        if !self.verifier.enabled && !cfg!(debug_assertions) {
            return Ok(());
        }

        if let Err(error) = self.verify_integrity() {
            let message = format!("sweep heap verifier after {operation}: {error}");
            if self.verifier.enabled {
                self.verifier.failures.push(message.clone());
            }
            return Err(message);
        }
        Ok(())
    }
}

impl AllocationRecord {
    fn committed_bytes(&self) -> usize {
        match &self.placement {
            AllocationPlacementRecord::Small { page_count, .. }
            | AllocationPlacementRecord::Medium { page_count, .. }
            | AllocationPlacementRecord::Large { page_count, .. } => page_count * GC_HEAP_PAGE_SIZE,
        }
    }
}

fn validate_allocation_request(
    requested_space: HeapSpace,
    size_bytes: usize,
    options: SweepAllocationOptions,
) -> GcResult<()> {
    if size_bytes == 0 {
        return Err("allocation size must be non-zero".into());
    }
    match requested_space {
        HeapSpace::Old | HeapSpace::Pinned | HeapSpace::LargeObject => {}
        HeapSpace::Young => {
            return Err("sweep manager only handles old, pinned, and large-object spaces".into());
        }
        HeapSpace::Metadata => {
            return Err("metadata space is not sweep-managed GC heap storage".into());
        }
    }
    if size_bytes > MEDIUM_OBJECT_MAX_BYTES && requested_space != HeapSpace::LargeObject {
        return Err(format!(
            "allocations above {} bytes must use the large-object space",
            MEDIUM_OBJECT_MAX_BYTES
        ));
    }
    if size_bytes <= MEDIUM_OBJECT_MAX_BYTES && requested_space == HeapSpace::LargeObject {
        return Err(format!(
            "large-object space is reserved for allocations above {} bytes",
            MEDIUM_OBJECT_MAX_BYTES
        ));
    }
    if options.externally_pinned && matches!(requested_space, HeapSpace::Old) {
        return Err("externally pinned allocations must use pinned or large-object space".into());
    }
    Ok(())
}

fn normalized_space_for_request(requested_space: HeapSpace, size_bytes: usize) -> HeapSpace {
    if size_bytes > MEDIUM_OBJECT_MAX_BYTES {
        HeapSpace::LargeObject
    } else {
        requested_space
    }
}

fn size_class_for(size_bytes: usize) -> Option<usize> {
    SMALL_OBJECT_SIZE_CLASSES
        .iter()
        .copied()
        .find(|slot_size| *slot_size >= size_bytes)
}

fn small_run_page_count(slot_size: usize) -> usize {
    if slot_size <= 2048 { 1 } else { 2 }
}

fn medium_page_count(size_bytes: usize) -> usize {
    if size_bytes <= GC_HEAP_PAGE_SIZE {
        1
    } else {
        2
    }
}

fn large_page_count(size_bytes: usize) -> usize {
    size_bytes.div_ceil(GC_HEAP_PAGE_SIZE)
}

fn occupy_pages(
    pages: &mut [PageState],
    page_start: usize,
    page_count: usize,
    occupied: PageState,
) -> GcResult<()> {
    let end = page_start
        .checked_add(page_count)
        .ok_or_else(|| "page range overflowed".to_string())?;
    if end > pages.len() {
        return Err(format!(
            "page range {}..{} exceeds extent capacity {}",
            page_start,
            end,
            pages.len()
        ));
    }
    for page in &pages[page_start..end] {
        if !matches!(page, PageState::Free { .. }) {
            return Err(format!(
                "page range {}..{} overlaps an occupied extent span",
                page_start, end
            ));
        }
    }
    for page in &mut pages[page_start..end] {
        *page = occupied;
    }
    Ok(())
}

fn free_pages(
    pages: &mut [PageState],
    page_start: usize,
    page_count: usize,
    current_epoch: u64,
) -> GcResult<()> {
    let end = page_start
        .checked_add(page_count)
        .ok_or_else(|| "page range overflowed".to_string())?;
    if end > pages.len() {
        return Err(format!(
            "page range {}..{} exceeds extent capacity {}",
            page_start,
            end,
            pages.len()
        ));
    }
    for page in &mut pages[page_start..end] {
        *page = PageState::Free {
            committed: true,
            free_since_epoch: Some(current_epoch),
        };
    }
    Ok(())
}

fn adjacent_free_neighbor_count(
    pages: &[PageState],
    page_start: usize,
    page_count: usize,
) -> usize {
    let left = page_start > 0 && matches!(pages[page_start - 1], PageState::Free { .. });
    let right = page_start + page_count < pages.len()
        && matches!(pages[page_start + page_count], PageState::Free { .. });
    usize::from(left) + usize::from(right)
}

fn placement_page_count(placement: &AllocationPlacement) -> usize {
    match placement {
        AllocationPlacement::YoungLab { page_count, .. }
        | AllocationPlacement::SmallRun { page_count, .. }
        | AllocationPlacement::MediumSpan { page_count, .. }
        | AllocationPlacement::LargeObjectSpan { page_count, .. } => *page_count,
    }
}

fn is_better_free_span(
    candidate: FreeSpanCandidate,
    current_best: Option<FreeSpanCandidate>,
    needed_pages: usize,
) -> bool {
    let Some(best) = current_best else {
        return true;
    };
    let candidate_waste = candidate.page_count - needed_pages;
    let best_waste = best.page_count - needed_pages;
    candidate_waste < best_waste
        || (candidate_waste == best_waste && candidate.committed_pages > best.committed_pages)
        || (candidate_waste == best_waste
            && candidate.committed_pages == best.committed_pages
            && candidate.extent_id < best.extent_id)
}

fn dedup_sorted(mut allocations: Vec<AllocationId>) -> Vec<AllocationId> {
    allocations.sort_unstable();
    allocations.dedup();
    allocations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_rejects_orphan_mark_entries() -> GcResult<()> {
        let mut heap = SweepHeap::default();
        let live = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES)?;
        heap.mark_live(live.id)?;
        heap.marks.insert(AllocationId(live.id.get() + 99));

        let error = heap
            .verify_integrity()
            .expect_err("verifier should reject unknown marked allocations");
        assert!(error.contains("mark set references unknown allocation"));
        Ok(())
    }

    #[test]
    fn debug_build_mutations_fail_when_small_run_geometry_is_corrupt() -> GcResult<()> {
        let mut heap = SweepHeap::default();
        let live = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES)?;
        let extent_id = match heap.allocations.get(&live.id) {
            Some(record) => record.extent_id,
            None => panic!("live allocation should exist"),
        };
        let run_id = match heap
            .allocations
            .get(&live.id)
            .map(|record| &record.placement)
        {
            Some(AllocationPlacementRecord::Small { run_id, .. }) => *run_id,
            _ => panic!("allocation should live in a small run"),
        };
        let run = heap
            .extents
            .get_mut(&extent_id)
            .and_then(|extent| extent.small_runs.get_mut(&run_id))
            .expect("small run should exist");
        run.free_slots.push(0);

        let error = heap
            .mark_live(live.id)
            .expect_err("debug verifier should reject corrupt run geometry");
        assert!(error.contains("slot 0 as both free and live"));
        Ok(())
    }

    #[test]
    fn verification_mode_records_failures_for_corrupt_state() -> GcResult<()> {
        let mut heap = SweepHeap::default();
        heap.enable_verification(true);
        let live = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES)?;
        let extent_id = match heap.allocations.get(&live.id) {
            Some(record) => record.extent_id,
            None => panic!("live allocation should exist"),
        };
        let run_id = match heap
            .allocations
            .get(&live.id)
            .map(|record| &record.placement)
        {
            Some(AllocationPlacementRecord::Small { run_id, .. }) => *run_id,
            _ => panic!("allocation should live in a small run"),
        };
        let run = heap
            .extents
            .get_mut(&extent_id)
            .and_then(|extent| extent.small_runs.get_mut(&run_id))
            .expect("small run should exist");
        run.free_slots.push(0);

        let error = heap
            .mark_live(live.id)
            .expect_err("verifier mode should reject corrupt run geometry");
        assert!(error.contains("sweep heap verifier after mark_live"));
        let failures = heap.take_verification_failures();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("slot 0 as both free and live"));
        Ok(())
    }
}
