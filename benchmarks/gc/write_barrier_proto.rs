use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::mem::size_of;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use ts4::runtime::gc::tracing_descriptor::{HeapObject, Value, encode_heap_object};
use ts4::runtime::gc::write_barrier::{
    CollectorPhase, GC_CARD_SIZE, GC_CARDS_PER_REGION, GC_REGION_SIZE, HeapSpace,
    MutatorWriteBarrier, WriteBarrierSet,
};

const VALUE_SLOTS_PER_CARD: usize = GC_CARD_SIZE / size_of::<Value>();
const OBJECT_STRIDE: usize = 32;
const OBJECT_BASE_OFFSET: usize = 128;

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
}

struct Options {
    mutators: usize,
    collectors: usize,
    writes_per_mutator: usize,
    hot_cards: usize,
    dirty_card_capacity: usize,
    queue_shards: usize,
}

impl Options {
    fn default_queue_shards(&self) -> usize {
        self.mutators.max(self.collectors).max(1)
    }

    fn total_writes(&self) -> usize {
        self.mutators * self.writes_per_mutator
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mutators: 6,
            collectors: 2,
            writes_per_mutator: 512,
            hot_cards: 64,
            dirty_card_capacity: 16,
            queue_shards: 0,
        }
    }
}

#[derive(Default)]
struct Metrics {
    total_writes: usize,
    total_drains: usize,
    dirty_cards: usize,
    remembered_set_flushes: usize,
    cards_marked: usize,
    duration_ns: u128,
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options::default();
    for arg in std::env::args().skip(1) {
        if let Some(value) = arg.strip_prefix("--mutators=") {
            options.mutators = value
                .parse::<usize>()
                .map_err(|_| "invalid --mutators value".to_string())?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--collectors=") {
            options.collectors = value
                .parse::<usize>()
                .map_err(|_| "invalid --collectors value".to_string())?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--writes-per-mutator=") {
            options.writes_per_mutator = value
                .parse::<usize>()
                .map_err(|_| "invalid --writes-per-mutator value".to_string())?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--hot-cards=") {
            options.hot_cards = value
                .parse::<usize>()
                .map_err(|_| "invalid --hot-cards value".to_string())?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--dirty-card-capacity=") {
            options.dirty_card_capacity = value
                .parse::<usize>()
                .map_err(|_| "invalid --dirty-card-capacity value".to_string())?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--queue-shards=") {
            options.queue_shards = value
                .parse::<usize>()
                .map_err(|_| "invalid --queue-shards value".to_string())?;
            continue;
        }
        return Err(format!("unknown argument: {arg}"));
    }

    if options.mutators == 0 {
        return Err("invalid --mutators value".into());
    }
    if options.collectors == 0 {
        return Err("invalid --collectors value".into());
    }
    if options.writes_per_mutator == 0 {
        return Err("invalid --writes-per-mutator value".into());
    }
    if options.hot_cards == 0 || options.hot_cards > GC_CARDS_PER_REGION {
        return Err("invalid --hot-cards value".into());
    }
    if options.dirty_card_capacity == 0 {
        return Err("invalid --dirty-card-capacity value".into());
    }

    if options.queue_shards == 0 {
        options.queue_shards = options.default_queue_shards();
    }

    Ok(options)
}

fn build_workload(
    options: &Options,
    old_owner: &AlignedRegion,
    old_source: &AlignedRegion,
    young: &AlignedRegion,
) -> Result<(Vec<Vec<WorkItem>>, usize), String> {
    let total_writes = options.total_writes();
    let slot_capacity = options.hot_cards * VALUE_SLOTS_PER_CARD;
    if total_writes > slot_capacity {
        return Err(format!(
            "requested {} total writes but only {} unique hot-card slots are available; increase --hot-cards or reduce --writes-per-mutator",
            total_writes, slot_capacity
        ));
    }

    let object_capacity = (GC_REGION_SIZE - OBJECT_BASE_OFFSET) / OBJECT_STRIDE;
    if total_writes > object_capacity {
        return Err(format!(
            "requested {} total writes but only {} backing objects fit in one region",
            total_writes, object_capacity
        ));
    }

    let mut work = vec![Vec::with_capacity(options.writes_per_mutator); options.mutators];
    for global_index in 0..total_writes {
        let mutator_index = global_index % options.mutators;
        let card_index = global_index % options.hot_cards;
        let slot_in_card = (global_index / options.hot_cards) % VALUE_SLOTS_PER_CARD;
        let slot_offset = card_index * GC_CARD_SIZE + slot_in_card * size_of::<Value>();
        let object_offset = OBJECT_BASE_OFFSET + global_index * OBJECT_STRIDE;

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
        });
    }

    Ok((work, options.hot_cards.min(total_writes)))
}

fn spawn_collectors(
    barriers: Arc<WriteBarrierSet>,
    collector_count: usize,
    stop: Arc<AtomicBool>,
    drained: Arc<AtomicUsize>,
) -> Vec<thread::JoinHandle<Result<(), String>>> {
    (0..collector_count)
        .map(|collector_index| {
            let barriers = barriers.clone();
            let stop = stop.clone();
            let drained = drained.clone();
            thread::spawn(move || {
                loop {
                    match barriers.pop_mark_queue_for_collector(collector_index as u32)? {
                        Some(_) => {
                            drained.fetch_add(1, Ordering::Relaxed);
                        }
                        None if stop.load(Ordering::Acquire) && barriers.mark_queue_len()? == 0 => {
                            break;
                        }
                        None => thread::yield_now(),
                    }
                }
                Ok(())
            })
        })
        .collect()
}

fn run_proto(options: &Options) -> Result<Metrics, String> {
    let barriers = Arc::new(WriteBarrierSet::with_mark_queue_shards(
        options.queue_shards,
    ));
    barriers.enable_verification(true);
    barriers.set_phase(CollectorPhase::MajorMarking);

    let young = AlignedRegion::new();
    let old_owner = AlignedRegion::new();
    let old_source = AlignedRegion::new();
    barriers.register_region(young.base(), HeapSpace::Young, true)?;
    let old_owner_region = barriers.register_region(old_owner.base(), HeapSpace::Old, true)?;
    barriers.register_region(old_source.base(), HeapSpace::Old, true)?;

    let (work, expected_dirty_cards) = build_workload(options, &old_owner, &old_source, &young)?;
    let start = Instant::now();
    let stop = Arc::new(AtomicBool::new(false));
    let drained = Arc::new(AtomicUsize::new(0));
    let collectors = spawn_collectors(
        barriers.clone(),
        options.collectors,
        stop.clone(),
        drained.clone(),
    );

    let mut mutator_threads = Vec::with_capacity(work.len());
    let dirty_card_capacity = options.dirty_card_capacity;
    for (mutator_index, items) in work.into_iter().enumerate() {
        let barriers = barriers.clone();
        mutator_threads.push(thread::spawn(move || {
            let mut mutator =
                MutatorWriteBarrier::new((mutator_index + 1) as u32, dirty_card_capacity);
            for item in items {
                let slot = item.slot_address as *mut Value;
                barriers.record_write(
                    &mut mutator,
                    slot.cast::<u8>(),
                    item.previous_value,
                    item.new_value,
                )?;
                unsafe {
                    *slot = item.new_value;
                }
            }
            mutator.flush_all(&barriers)
        }));
    }

    for handle in mutator_threads {
        let _ = handle.join().map_err(|_| "mutator thread panicked")??;
    }

    stop.store(true, Ordering::Release);
    for handle in collectors {
        handle.join().map_err(|_| "collector thread panicked")??;
    }

    let total_drains = drained.load(Ordering::Relaxed) + barriers.drain_mark_queue()?.len();
    let snapshot = barriers.snapshot_dirty_cards(old_owner_region.id)?;
    let stats = barriers.stats();
    barriers.assert_verified_clean()?;

    let total_writes = options.total_writes();
    if total_drains != total_writes {
        return Err(format!(
            "collector drained {total_drains} SATB entries but expected {total_writes}"
        ));
    }
    if snapshot.cards.len() != expected_dirty_cards {
        return Err(format!(
            "remembered-set snapshot covered {} cards but expected {}",
            snapshot.cards.len(),
            expected_dirty_cards
        ));
    }
    if stats.satb_enqueues != total_writes {
        return Err(format!(
            "runtime recorded {} SATB enqueues but expected {total_writes}",
            stats.satb_enqueues
        ));
    }

    Ok(Metrics {
        total_writes,
        total_drains,
        dirty_cards: snapshot.cards.len(),
        remembered_set_flushes: stats.remembered_set_flushes,
        cards_marked: stats.cards_marked,
        duration_ns: start.elapsed().as_nanos(),
    })
}

fn main() {
    match parse_options().and_then(|options| run_proto(&options).map(|metrics| (options, metrics)))
    {
        Ok((options, metrics)) => {
            let seconds = metrics.duration_ns as f64 / 1_000_000_000.0;
            let throughput = if seconds == 0.0 {
                0.0
            } else {
                metrics.total_writes as f64 / seconds / 1_000_000.0
            };
            println!(
                "PROTO mutators={} collectors={} queue_shards={} writes={} hot_cards={} dirty_card_capacity={} satb_drained={} dirty_cards={} cards_marked={} flushes={} duration_ms={} throughput_mops={:.3}",
                options.mutators,
                options.collectors,
                options.queue_shards,
                metrics.total_writes,
                options.hot_cards,
                options.dirty_card_capacity,
                metrics.total_drains,
                metrics.dirty_cards,
                metrics.cards_marked,
                metrics.remembered_set_flushes,
                metrics.duration_ns / 1_000_000,
                throughput
            );
            println!("write-barrier contention prototype passed");
        }
        Err(error) => {
            eprintln!("ERROR: {error}");
            std::process::exit(1);
        }
    }
}
