use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::process;

use ts4::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};
use ts4::runtime::gc::allocator_trace::{AllocatorTrace, AllocatorTraceEvent, AllocatorTraceType};
use ts4::runtime::gc::controller::{GcController, GcCycleTrigger};
use ts4::runtime::gc::sweep::AllocationId;
use ts4::runtime::gc::write_barrier::HeapSpace;

const KIB: u64 = 1024;
const HEAP_PAGE_BYTES: u64 = 64 * KIB;
const SINGLE_PAGE_RUN_CUTOFF: u64 = 2048;
const WARMUP_DIVISOR: usize = 4;
const SIZE_CLASSES: [u64; 35] = [
    16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768,
    896, 1024, 1280, 1536, 1792, 2048, 2560, 3072, 3584, 4096, 5120, 6144, 7168, 8192,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PolicyKind {
    SizeClass,
    PerClass,
}

#[derive(Clone, Debug)]
struct TypeSpec {
    name: String,
    requested_bytes: u64,
}

#[derive(Clone, Debug)]
struct PhaseSpec {
    #[allow(dead_code)]
    name: String,
    ticks: usize,
    allocations_per_tick: usize,
    weights: Vec<f64>,
    min_lifetime_ticks: i32,
    max_lifetime_ticks: i32,
}

#[derive(Clone, Debug)]
struct ScenarioSpec {
    name: String,
    description: String,
    types: Vec<TypeSpec>,
    phases: Vec<PhaseSpec>,
    empty_run_quiescent_ticks: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperationKind {
    Allocate,
    Free,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Operation {
    kind: OperationKind,
    object_id: u64,
    type_index: usize,
}

#[derive(Clone, Debug)]
struct RunState {
    slot_size: u64,
    run_bytes: u64,
    capacity: usize,
    live_count: usize,
    empty_since_tick: usize,
    committed: bool,
}

#[derive(Clone, Debug)]
struct LiveAllocation {
    run_index: usize,
    requested_bytes: u64,
    slot_bytes: u64,
}

#[derive(Clone, Debug, Default)]
struct Snapshot {
    committed_bytes: u64,
    live_requested_bytes: u64,
    live_slot_bytes: u64,
    nonempty_slack_bytes: u64,
    empty_retained_bytes: u64,
    committed_run_count: usize,
    nonempty_run_count: usize,
    partition_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Metrics {
    avg_committed_bytes: u64,
    avg_live_requested_bytes: u64,
    avg_live_slot_bytes: u64,
    avg_nonempty_slack_bytes: u64,
    avg_empty_retained_bytes: u64,
    peak_committed_bytes: u64,
    peak_partition_count: usize,
    peak_run_count: usize,
    final_committed_bytes: u64,
    final_run_count: usize,
    run_creations: u64,
    run_decommits: u64,
}

#[derive(Clone, Debug)]
struct ScenarioResult {
    scenario_name: String,
    scenario_description: String,
    policy: PolicyKind,
    metrics: Metrics,
}

#[derive(Clone, Debug)]
struct TickStream {
    by_tick: Vec<Vec<Operation>>,
    active_ticks: usize,
}

#[derive(Clone, Debug)]
struct WorkloadInstance {
    scenario: ScenarioSpec,
    tick_stream: TickStream,
}

fn run_bytes_for_slot(slot_size: u64) -> u64 {
    if slot_size <= SINGLE_PAGE_RUN_CUTOFF {
        HEAP_PAGE_BYTES
    } else {
        2 * HEAP_PAGE_BYTES
    }
}

fn size_class_for(requested_bytes: u64) -> Result<(usize, u64), String> {
    for (index, &size_class) in SIZE_CLASSES.iter().enumerate() {
        if size_class >= requested_bytes {
            return Ok((index, size_class));
        }
    }
    Err("requested size exceeds benchmarked small-object classes".to_string())
}

fn average_or_zero(sum: u128, samples: u64) -> u64 {
    if samples == 0 {
        return 0;
    }
    ((sum + u128::from(samples / 2)) / u128::from(samples)) as u64
}

fn human_kib(bytes: u64) -> String {
    format!("{:.1} KiB", bytes as f64 / KIB as f64)
}

fn human_percent(value: f64) -> String {
    format!("{value:.1}%")
}

fn percent_delta(newer: u64, baseline: u64) -> f64 {
    if baseline == 0 {
        0.0
    } else {
        (newer as f64 - baseline as f64) * 100.0 / baseline as f64
    }
}

fn percent_ratio(numerator: u64, denominator: u64) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 * 100.0 / denominator as f64
    }
}

fn type_spec(name: &str, requested_bytes: u64) -> TypeSpec {
    TypeSpec {
        name: name.to_string(),
        requested_bytes,
    }
}

fn phase_spec(
    name: &str,
    ticks: usize,
    allocations_per_tick: usize,
    weights: &[f64],
    min_lifetime_ticks: i32,
    max_lifetime_ticks: i32,
) -> PhaseSpec {
    PhaseSpec {
        name: name.to_string(),
        ticks,
        allocations_per_tick,
        weights: weights.to_vec(),
        min_lifetime_ticks,
        max_lifetime_ticks,
    }
}

fn build_scenarios() -> Vec<ScenarioSpec> {
    vec![
        ScenarioSpec {
            name: "request-lifecycle".to_string(),
            description: "Closure, promise, timer, and request-state objects that churn together on hot server paths.".to_string(),
            types: vec![
                type_spec("ClosureEnv48", 48),
                type_spec("ClosureEnv72", 72),
                type_spec("PromiseRecord88", 88),
                type_spec("PromiseReaction104", 104),
                type_spec("AsyncTask152", 152),
                type_spec("RequestContext184", 184),
                type_spec("HeaderBag232", 232),
                type_spec("BufferView248", 248),
                type_spec("AddonHandle120", 120),
            ],
            phases: vec![
                phase_spec("warmup", 220, 24, &[18.0, 14.0, 18.0, 20.0, 10.0, 8.0, 5.0, 3.0, 7.0], 4, 18),
                phase_spec("burst", 320, 52, &[16.0, 10.0, 20.0, 24.0, 12.0, 10.0, 6.0, 4.0, 10.0], 4, 28),
                phase_spec("steady", 520, 34, &[14.0, 12.0, 16.0, 20.0, 10.0, 9.0, 7.0, 4.0, 8.0], 6, 36),
            ],
            empty_run_quiescent_ticks: 8,
        },
        ScenarioSpec {
            name: "phase-shifted-hot-classes".to_string(),
            description: "Different metadata kinds take turns dominating the same 80/96/128/160-byte classes.".to_string(),
            types: vec![
                type_spec("Reaction80A", 73),
                type_spec("Reaction80B", 78),
                type_spec("Reaction80C", 79),
                type_spec("Promise96A", 81),
                type_spec("Promise96B", 88),
                type_spec("Promise96C", 92),
                type_spec("Context128A", 113),
                type_spec("Context128B", 121),
                type_spec("Context128C", 127),
                type_spec("Task160A", 145),
                type_spec("Task160B", 152),
                type_spec("Task160C", 159),
            ],
            phases: vec![
                phase_spec("phase-a", 260, 34, &[20.0, 18.0, 16.0, 14.0, 8.0, 4.0, 10.0, 8.0, 6.0, 7.0, 4.0, 2.0], 10, 64),
                phase_spec("phase-b", 260, 34, &[4.0, 8.0, 10.0, 20.0, 18.0, 16.0, 6.0, 10.0, 8.0, 2.0, 7.0, 4.0], 10, 64),
                phase_spec("phase-c", 260, 34, &[6.0, 4.0, 8.0, 5.0, 7.0, 9.0, 18.0, 16.0, 14.0, 12.0, 10.0, 8.0], 10, 64),
            ],
            empty_run_quiescent_ticks: 12,
        },
        ScenarioSpec {
            name: "pinned-wrapper-churn".to_string(),
            description: "Pinned and medium-size wrappers that force two-page runs and longer quiescent reuse windows.".to_string(),
            types: vec![
                type_spec("AddonSpan2176", 2176),
                type_spec("AddonSpan2304", 2304),
                type_spec("AddonSpan2480", 2480),
                type_spec("NodeWrap2816", 2816),
                type_spec("NodeWrap3008", 3008),
                type_spec("Inspector3488", 3488),
                type_spec("Inspector3584", 3584),
                type_spec("TlsState5632", 5632),
            ],
            phases: vec![
                phase_spec("warmup", 180, 8, &[14.0, 12.0, 10.0, 18.0, 16.0, 10.0, 8.0, 4.0], 24, 96),
                phase_spec("burst", 260, 12, &[10.0, 8.0, 8.0, 18.0, 18.0, 14.0, 12.0, 6.0], 24, 120),
                phase_spec("steady", 420, 9, &[8.0, 8.0, 8.0, 18.0, 18.0, 14.0, 14.0, 8.0], 32, 144),
            ],
            empty_run_quiescent_ticks: 20,
        },
    ]
}

struct Mt19937_64 {
    mt: [u64; 312],
    index: usize,
}

impl Mt19937_64 {
    fn new(seed: u64) -> Self {
        let mut mt = [0_u64; 312];
        mt[0] = seed;
        for i in 1..312 {
            mt[i] = 6364136223846793005_u64
                .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 62))
                .wrapping_add(i as u64);
        }
        Self { mt, index: 312 }
    }

    fn next_u64(&mut self) -> u64 {
        const NN: usize = 312;
        const MM: usize = 156;
        const MATRIX_A: u64 = 0xB502_6F5A_A966_19E9;
        const UM: u64 = 0xFFFF_FFFF_8000_0000;
        const LM: u64 = 0x7FFF_FFFF;

        if self.index >= NN {
            for i in 0..(NN - MM) {
                let x = (self.mt[i] & UM) | (self.mt[i + 1] & LM);
                self.mt[i] = self.mt[i + MM] ^ (x >> 1) ^ if x & 1 != 0 { MATRIX_A } else { 0 };
            }
            for i in (NN - MM)..(NN - 1) {
                let x = (self.mt[i] & UM) | (self.mt[i + 1] & LM);
                self.mt[i] =
                    self.mt[i + MM - NN] ^ (x >> 1) ^ if x & 1 != 0 { MATRIX_A } else { 0 };
            }
            let x = (self.mt[NN - 1] & UM) | (self.mt[0] & LM);
            self.mt[NN - 1] = self.mt[MM - 1] ^ (x >> 1) ^ if x & 1 != 0 { MATRIX_A } else { 0 };
            self.index = 0;
        }

        let mut x = self.mt[self.index];
        self.index += 1;

        x ^= (x >> 29) & 0x5555_5555_5555_5555;
        x ^= (x << 17) & 0x71D6_7FFF_EDA6_0000;
        x ^= (x << 37) & 0xFFF7_EEE0_0000_0000;
        x ^= x >> 43;
        x
    }

    fn next_unit_f64(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1_u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * SCALE
    }

    fn uniform_below(&mut self, bound: u64) -> u64 {
        if bound <= 1 {
            return 0;
        }
        let zone = u64::MAX - (u64::MAX % bound);
        loop {
            let value = self.next_u64();
            if value < zone {
                return value % bound;
            }
        }
    }

    fn uniform_inclusive_i32(&mut self, min_value: i32, max_value: i32) -> i32 {
        let range = (max_value as i64 - min_value as i64 + 1) as u64;
        min_value + self.uniform_below(range) as i32
    }
}

struct WeightedSampler {
    cumulative: Vec<f64>,
    total: f64,
}

impl WeightedSampler {
    fn new(weights: &[f64]) -> Result<Self, String> {
        let mut cumulative = Vec::with_capacity(weights.len());
        let mut running_total = 0.0;
        for &weight in weights {
            if !weight.is_finite() || weight < 0.0 {
                return Err("phase weights must be finite and non-negative".to_string());
            }
            running_total += weight;
            cumulative.push(running_total);
        }
        if running_total <= 0.0 {
            return Err("phase weights must sum to a positive value".to_string());
        }
        Ok(Self {
            cumulative,
            total: running_total,
        })
    }

    fn sample(&self, rng: &mut Mt19937_64) -> usize {
        let target = rng.next_unit_f64() * self.total;
        match self
            .cumulative
            .binary_search_by(|value| value.partial_cmp(&target).unwrap())
        {
            Ok(index) => index + 1,
            Err(index) => index,
        }
        .min(self.cumulative.len() - 1)
    }
}

fn build_tick_stream(scenario: &ScenarioSpec, seed: u64) -> Result<TickStream, String> {
    let mut active_ticks = 0_usize;
    let mut max_lifetime = 0_i32;
    for phase in &scenario.phases {
        if phase.weights.len() != scenario.types.len() {
            return Err("phase weight count does not match type count".to_string());
        }
        if phase.min_lifetime_ticks <= 0 || phase.max_lifetime_ticks < phase.min_lifetime_ticks {
            return Err("invalid lifetime range".to_string());
        }
        active_ticks += phase.ticks;
        max_lifetime = max_lifetime.max(phase.max_lifetime_ticks);
    }

    let tail_ticks = max_lifetime as usize + scenario.empty_run_quiescent_ticks + 1;
    let total_ticks = active_ticks + tail_ticks;

    let mut stream = TickStream {
        by_tick: vec![Vec::new(); total_ticks],
        active_ticks,
    };
    let mut scheduled_frees = vec![Vec::<u64>::new(); total_ticks + 1];
    let mut rng = Mt19937_64::new(seed);
    let mut next_object_id = 1_u64;
    let mut tick = 0_usize;

    for phase in &scenario.phases {
        let type_sampler = WeightedSampler::new(&phase.weights)?;
        for _phase_tick in 0..phase.ticks {
            for &object_id in &scheduled_frees[tick] {
                stream.by_tick[tick].push(Operation {
                    kind: OperationKind::Free,
                    object_id,
                    type_index: 0,
                });
            }

            for _allocation in 0..phase.allocations_per_tick {
                let type_index = type_sampler.sample(&mut rng);
                let lifetime = rng
                    .uniform_inclusive_i32(phase.min_lifetime_ticks, phase.max_lifetime_ticks)
                    as usize;
                let object_id = next_object_id;
                next_object_id += 1;

                stream.by_tick[tick].push(Operation {
                    kind: OperationKind::Allocate,
                    object_id,
                    type_index,
                });

                let free_tick = (tick + lifetime).min(total_ticks - 1);
                scheduled_frees[free_tick].push(object_id);
            }

            tick += 1;
        }
    }

    while tick < total_ticks {
        for &object_id in &scheduled_frees[tick] {
            stream.by_tick[tick].push(Operation {
                kind: OperationKind::Free,
                object_id,
                type_index: 0,
            });
        }
        tick += 1;
    }

    Ok(stream)
}

fn allocator_trace_from_workload(workload: &WorkloadInstance) -> Result<AllocatorTrace, String> {
    let types = workload
        .scenario
        .types
        .iter()
        .enumerate()
        .map(|(type_index, type_spec)| {
            Ok(AllocatorTraceType {
                id: u64::try_from(type_index)
                    .map_err(|_| "type count exceeds allocator trace id range".to_string())?,
                debug_name: type_spec.name.clone(),
                requested_bytes: type_spec.requested_bytes,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut events = Vec::new();
    for (tick, operations) in workload.tick_stream.by_tick.iter().enumerate() {
        for operation in operations {
            match operation.kind {
                OperationKind::Allocate => events.push(AllocatorTraceEvent::Allocate {
                    tick,
                    object_id: operation.object_id,
                    type_id: u64::try_from(operation.type_index)
                        .map_err(|_| "type count exceeds allocator trace id range".to_string())?,
                }),
                OperationKind::Free => events.push(AllocatorTraceEvent::Free {
                    tick,
                    object_id: operation.object_id,
                }),
            }
        }
    }

    Ok(AllocatorTrace {
        name: workload.scenario.name.clone(),
        description: workload.scenario.description.clone(),
        active_ticks: workload.tick_stream.active_ticks,
        total_ticks: workload.tick_stream.by_tick.len(),
        empty_run_quiescent_ticks: workload.scenario.empty_run_quiescent_ticks,
        types,
        events,
    })
}

fn workload_from_allocator_trace(trace: AllocatorTrace) -> Result<WorkloadInstance, String> {
    let mut type_lookup = HashMap::new();
    let mut types = Vec::with_capacity(trace.types.len());
    for entry in trace.types {
        if type_lookup.insert(entry.id, types.len()).is_some() {
            return Err(format!(
                "trace {} declares duplicate type_id {}",
                trace.name, entry.id
            ));
        }
        types.push(TypeSpec {
            name: entry.debug_name,
            requested_bytes: entry.requested_bytes,
        });
    }

    let mut tick_stream = TickStream {
        by_tick: vec![Vec::new(); trace.total_ticks],
        active_ticks: trace.active_ticks,
    };
    for event in trace.events {
        match event {
            AllocatorTraceEvent::Allocate {
                tick,
                object_id,
                type_id,
            } => {
                let type_index = *type_lookup.get(&type_id).ok_or_else(|| {
                    format!(
                        "trace {} allocates object {} with unknown type_id {}",
                        trace.name, object_id, type_id
                    )
                })?;
                tick_stream.by_tick[tick].push(Operation {
                    kind: OperationKind::Allocate,
                    object_id,
                    type_index,
                });
            }
            AllocatorTraceEvent::Free { tick, object_id } => {
                tick_stream.by_tick[tick].push(Operation {
                    kind: OperationKind::Free,
                    object_id,
                    type_index: 0,
                });
            }
        }
    }

    Ok(WorkloadInstance {
        scenario: ScenarioSpec {
            name: trace.name,
            description: trace.description,
            types,
            phases: Vec::new(),
            empty_run_quiescent_ticks: trace.empty_run_quiescent_ticks,
        },
        tick_stream,
    })
}

fn serialize_trace(scenario: &ScenarioSpec, tick_stream: &TickStream) -> Result<String, String> {
    allocator_trace_from_workload(&WorkloadInstance {
        scenario: scenario.clone(),
        tick_stream: tick_stream.clone(),
    })?
    .serialize()
}

fn parse_trace_text(trace_text: &str, origin_label: &str) -> Result<WorkloadInstance, String> {
    workload_from_allocator_trace(AllocatorTrace::parse(trace_text, origin_label)?)
}

fn load_trace_file(path: &str) -> Result<WorkloadInstance, String> {
    let trace_text =
        fs::read_to_string(path).map_err(|_| format!("unable to open trace file: {path}"))?;
    parse_trace_text(&trace_text, path)
}

#[derive(Clone, Copy)]
struct RuntimeCapturedAllocation {
    runtime_id: AllocationId,
    live: bool,
}

fn live_old_space_collection_interval(scenario: &ScenarioSpec) -> usize {
    (scenario.empty_run_quiescent_ticks / 2).max(WARMUP_DIVISOR)
}

fn live_old_space_for_scenario(scenario: &ScenarioSpec) -> HeapSpace {
    if scenario.name == "pinned-wrapper-churn" {
        HeapSpace::Pinned
    } else {
        HeapSpace::Old
    }
}

fn capture_live_old_space_workload(
    workload: &WorkloadInstance,
) -> Result<WorkloadInstance, String> {
    let collection_interval = live_old_space_collection_interval(&workload.scenario);
    let heap_space = live_old_space_for_scenario(&workload.scenario);
    let mut controller = GcController::default();
    controller.enable_verification(true);

    let mut trace = AllocatorTrace {
        name: format!("{}-live-old-space", workload.scenario.name),
        description: format!(
            "Live old-space telemetry captured from {:?} allocations with an explicit GC sweep every {} tick(s).",
            heap_space, collection_interval
        ),
        active_ticks: workload.tick_stream.active_ticks,
        total_ticks: 0,
        empty_run_quiescent_ticks: workload.scenario.empty_run_quiescent_ticks,
        types: workload
            .scenario
            .types
            .iter()
            .enumerate()
            .map(|(type_index, type_spec)| {
                Ok(AllocatorTraceType {
                    id: u64::try_from(type_index)
                        .map_err(|_| "type count exceeds allocator trace id range".to_string())?,
                    debug_name: type_spec.name.clone(),
                    requested_bytes: type_spec.requested_bytes,
                })
            })
            .collect::<Result<Vec<_>, String>>()?,
        events: Vec::new(),
    };

    let mut tracked = HashMap::<u64, RuntimeCapturedAllocation>::new();
    let mut last_event_tick = 0usize;
    let source_total_ticks = workload.tick_stream.by_tick.len();
    let mut tick = 0usize;
    while tick < source_total_ticks || !tracked.is_empty() {
        if tick < source_total_ticks {
            for operation in &workload.tick_stream.by_tick[tick] {
                match operation.kind {
                    OperationKind::Allocate => {
                        let type_spec = &workload.scenario.types[operation.type_index];
                        let snapshot = controller.allocate(
                            heap_space,
                            usize::try_from(type_spec.requested_bytes).map_err(|_| {
                                format!(
                                    "requested size for type {} exceeds runtime allocation range",
                                    type_spec.name
                                )
                            })?,
                        )?;
                        if tracked
                            .insert(
                                operation.object_id,
                                RuntimeCapturedAllocation {
                                    runtime_id: snapshot.id,
                                    live: true,
                                },
                            )
                            .is_some()
                        {
                            return Err(format!(
                                "duplicate object id {} in live old-space capture",
                                operation.object_id
                            ));
                        }
                        trace.events.push(AllocatorTraceEvent::Allocate {
                            tick,
                            object_id: operation.object_id,
                            type_id: u64::try_from(operation.type_index).map_err(|_| {
                                "type count exceeds allocator trace id range".to_string()
                            })?,
                        });
                        last_event_tick = tick;
                    }
                    OperationKind::Free => {
                        let tracked_object =
                            tracked.get_mut(&operation.object_id).ok_or_else(|| {
                                format!(
                                    "free references unknown object {} in live old-space capture",
                                    operation.object_id
                                )
                            })?;
                        tracked_object.live = false;
                    }
                }
            }
        } else if tracked.values().any(|state| state.live) {
            return Err(format!(
                "live old-space capture for {} ended with allocations that never became unreachable",
                workload.scenario.name
            ));
        }

        let should_collect = if tick >= source_total_ticks {
            !tracked.is_empty()
        } else {
            (tick + 1) % collection_interval == 0 || tick + 1 == source_total_ticks
        };
        if should_collect {
            controller.mark_all(
                tracked
                    .values()
                    .filter(|state| state.live)
                    .map(|state| state.runtime_id),
            )?;
            controller.collect_now(GcCycleTrigger::Explicit)?;

            let mut reclaimed = tracked
                .iter()
                .filter_map(|(&object_id, state)| {
                    (!state.live && !controller.contains(state.runtime_id)).then_some(object_id)
                })
                .collect::<Vec<_>>();
            reclaimed.sort_unstable();
            for object_id in reclaimed {
                trace
                    .events
                    .push(AllocatorTraceEvent::Free { tick, object_id });
                tracked.remove(&object_id);
                last_event_tick = tick;
            }
        }

        tick += 1;
    }

    controller.assert_verified_clean()?;
    trace.total_ticks =
        (last_event_tick + trace.empty_run_quiescent_ticks + 1).max(trace.active_ticks);
    let serialized = trace.serialize()?;
    workload_from_allocator_trace(AllocatorTrace::parse(&serialized, &trace.name)?)
}

struct PolicySimulator<'a> {
    scenario: &'a ScenarioSpec,
    policy: PolicyKind,
    partition_runs: Vec<Vec<usize>>,
    runs: Vec<RunState>,
    live_allocations: HashMap<u64, LiveAllocation>,
    committed_bytes: u64,
    live_requested_bytes: u64,
    live_slot_bytes: u64,
    run_creations: u64,
    run_decommits: u64,
}

impl<'a> PolicySimulator<'a> {
    fn new(scenario: &'a ScenarioSpec, policy: PolicyKind) -> Self {
        let partition_count = if policy == PolicyKind::SizeClass {
            SIZE_CLASSES.len()
        } else {
            scenario.types.len()
        };
        Self {
            scenario,
            policy,
            partition_runs: vec![Vec::new(); partition_count],
            runs: Vec::new(),
            live_allocations: HashMap::new(),
            committed_bytes: 0,
            live_requested_bytes: 0,
            live_slot_bytes: 0,
            run_creations: 0,
            run_decommits: 0,
        }
    }

    fn allocate(&mut self, object_id: u64, type_index: usize, _tick: usize) -> Result<(), String> {
        let requested_bytes = self.scenario.types[type_index].requested_bytes;
        let (size_class_index, slot_bytes) = size_class_for(requested_bytes)?;
        let partition_index = if self.policy == PolicyKind::SizeClass {
            size_class_index
        } else {
            type_index
        };
        let run_list = &self.partition_runs[partition_index];

        let mut run_index = None;
        for &candidate_index in run_list {
            let candidate = &self.runs[candidate_index];
            if !candidate.committed || candidate.slot_size != slot_bytes {
                continue;
            }
            if candidate.live_count < candidate.capacity {
                run_index = Some(candidate_index);
                break;
            }
        }

        let run_index = match run_index {
            Some(value) => value,
            None => {
                let run_bytes = run_bytes_for_slot(slot_bytes);
                let new_run = RunState {
                    slot_size: slot_bytes,
                    run_bytes,
                    capacity: (run_bytes / slot_bytes) as usize,
                    live_count: 0,
                    empty_since_tick: usize::MAX,
                    committed: true,
                };
                self.runs.push(new_run);
                let index = self.runs.len() - 1;
                self.partition_runs[partition_index].push(index);
                self.committed_bytes += run_bytes;
                self.run_creations += 1;
                index
            }
        };

        let run = &mut self.runs[run_index];
        if run.live_count == 0 {
            run.empty_since_tick = usize::MAX;
        }
        run.live_count += 1;

        self.live_requested_bytes += requested_bytes;
        self.live_slot_bytes += slot_bytes;
        self.live_allocations.insert(
            object_id,
            LiveAllocation {
                run_index,
                requested_bytes,
                slot_bytes,
            },
        );
        Ok(())
    }

    fn free(&mut self, object_id: u64, tick: usize) -> Result<(), String> {
        let allocation = self
            .live_allocations
            .remove(&object_id)
            .ok_or_else(|| "free of unknown object".to_string())?;

        let run = &mut self.runs[allocation.run_index];
        if run.live_count == 0 {
            return Err("run underflow".to_string());
        }

        run.live_count -= 1;
        if run.live_count == 0 {
            run.empty_since_tick = tick;
        }

        self.live_requested_bytes -= allocation.requested_bytes;
        self.live_slot_bytes -= allocation.slot_bytes;
        Ok(())
    }

    fn retire_empty_runs(&mut self, tick: usize) {
        for run_list in &mut self.partition_runs {
            let mut retained = Vec::with_capacity(run_list.len());
            for &run_index in run_list.iter() {
                let run = &mut self.runs[run_index];
                if !run.committed {
                    continue;
                }

                let eligible_for_decommit = run.live_count == 0
                    && run.empty_since_tick != usize::MAX
                    && tick >= run.empty_since_tick + self.scenario.empty_run_quiescent_ticks;

                if eligible_for_decommit {
                    run.committed = false;
                    self.committed_bytes -= run.run_bytes;
                    self.run_decommits += 1;
                    continue;
                }

                retained.push(run_index);
            }
            *run_list = retained;
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mut snapshot = Snapshot {
            committed_bytes: self.committed_bytes,
            live_requested_bytes: self.live_requested_bytes,
            live_slot_bytes: self.live_slot_bytes,
            ..Snapshot::default()
        };

        for run_list in &self.partition_runs {
            if !run_list.is_empty() {
                snapshot.partition_count += 1;
            }
            for &run_index in run_list {
                let run = &self.runs[run_index];
                if !run.committed {
                    continue;
                }

                snapshot.committed_run_count += 1;
                if run.live_count == 0 {
                    snapshot.empty_retained_bytes += run.run_bytes;
                    continue;
                }

                snapshot.nonempty_run_count += 1;
                snapshot.nonempty_slack_bytes +=
                    (run.capacity - run.live_count) as u64 * run.slot_size;
            }
        }

        snapshot
    }
}

fn run_scenario(
    scenario: &ScenarioSpec,
    policy: PolicyKind,
    tick_stream: &TickStream,
) -> Result<ScenarioResult, String> {
    let mut simulator = PolicySimulator::new(scenario, policy);
    let sample_begin = std::cmp::max(1, tick_stream.active_ticks / WARMUP_DIVISOR);

    let mut sum_committed = 0_u128;
    let mut sum_live_requested = 0_u128;
    let mut sum_live_slot = 0_u128;
    let mut sum_nonempty_slack = 0_u128;
    let mut sum_empty_retained = 0_u128;
    let mut sample_count = 0_u64;

    let mut peak_committed = 0_u64;
    let mut peak_partitions = 0_usize;
    let mut peak_runs = 0_usize;

    for (tick, operations) in tick_stream.by_tick.iter().enumerate() {
        simulator.retire_empty_runs(tick);
        for operation in operations {
            match operation.kind {
                OperationKind::Allocate => {
                    simulator.allocate(operation.object_id, operation.type_index, tick)?
                }
                OperationKind::Free => simulator.free(operation.object_id, tick)?,
            }
        }
        simulator.retire_empty_runs(tick);

        let snapshot = simulator.snapshot();
        peak_committed = peak_committed.max(snapshot.committed_bytes);
        peak_partitions = peak_partitions.max(snapshot.partition_count);
        peak_runs = peak_runs.max(snapshot.committed_run_count);

        if tick >= sample_begin && tick < tick_stream.active_ticks {
            sum_committed += u128::from(snapshot.committed_bytes);
            sum_live_requested += u128::from(snapshot.live_requested_bytes);
            sum_live_slot += u128::from(snapshot.live_slot_bytes);
            sum_nonempty_slack += u128::from(snapshot.nonempty_slack_bytes);
            sum_empty_retained += u128::from(snapshot.empty_retained_bytes);
            sample_count += 1;
        }
    }

    let final_snapshot = simulator.snapshot();
    Ok(ScenarioResult {
        scenario_name: scenario.name.clone(),
        scenario_description: scenario.description.clone(),
        policy,
        metrics: Metrics {
            avg_committed_bytes: average_or_zero(sum_committed, sample_count),
            avg_live_requested_bytes: average_or_zero(sum_live_requested, sample_count),
            avg_live_slot_bytes: average_or_zero(sum_live_slot, sample_count),
            avg_nonempty_slack_bytes: average_or_zero(sum_nonempty_slack, sample_count),
            avg_empty_retained_bytes: average_or_zero(sum_empty_retained, sample_count),
            peak_committed_bytes: peak_committed,
            peak_partition_count: peak_partitions,
            peak_run_count: peak_runs,
            final_committed_bytes: final_snapshot.committed_bytes,
            final_run_count: final_snapshot.committed_run_count,
            run_creations: simulator.run_creations,
            run_decommits: simulator.run_decommits,
        },
    })
}

fn committed_over_live_percent(metrics: &Metrics) -> f64 {
    if metrics.avg_live_requested_bytes == 0 {
        0.0
    } else {
        percent_delta(
            metrics.avg_committed_bytes,
            metrics.avg_live_requested_bytes,
        )
    }
}

fn internal_fragmentation_percent(metrics: &Metrics) -> f64 {
    if metrics.avg_live_requested_bytes == 0 {
        0.0
    } else {
        percent_delta(
            metrics.avg_live_slot_bytes,
            metrics.avg_live_requested_bytes,
        )
    }
}

fn empty_retained_share_percent(metrics: &Metrics) -> f64 {
    percent_ratio(
        metrics.avg_empty_retained_bytes,
        metrics.avg_committed_bytes,
    )
}

fn nonempty_slack_share_percent(metrics: &Metrics) -> f64 {
    percent_ratio(
        metrics.avg_nonempty_slack_bytes,
        metrics.avg_committed_bytes,
    )
}

fn print_result_table(size_class: &ScenarioResult, per_class: &ScenarioResult) {
    println!("Scenario: {}", size_class.scenario_name);
    println!("  {}\n", size_class.scenario_description);
    println!(
        "{:<13}{:<16}{:<16}{:<16}{:<16}{:<16}{:<16}",
        "policy",
        "avg committed",
        "peak committed",
        "avg empty",
        "avg slack",
        "peak runs",
        "peak partitions"
    );

    let print_row = |result: &ScenarioResult| {
        println!(
            "{:<13}{:<16}{:<16}{:<16}{:<16}{:<16}{:<16}",
            if result.policy == PolicyKind::SizeClass {
                "size-class"
            } else {
                "per-class"
            },
            human_kib(result.metrics.avg_committed_bytes),
            human_kib(result.metrics.peak_committed_bytes),
            human_kib(result.metrics.avg_empty_retained_bytes),
            human_kib(result.metrics.avg_nonempty_slack_bytes),
            result.metrics.peak_run_count,
            result.metrics.peak_partition_count,
        );
    };

    print_row(size_class);
    print_row(per_class);

    println!();
    println!(
        "  avg committed delta: {}",
        human_percent(percent_delta(
            size_class.metrics.avg_committed_bytes,
            per_class.metrics.avg_committed_bytes,
        ))
    );
    println!(
        "  peak committed delta: {}",
        human_percent(percent_delta(
            size_class.metrics.peak_committed_bytes,
            per_class.metrics.peak_committed_bytes,
        ))
    );
    println!(
        "  empty-retained share: {} vs {}",
        human_percent(empty_retained_share_percent(&size_class.metrics)),
        human_percent(empty_retained_share_percent(&per_class.metrics)),
    );
    println!(
        "  nonempty slack share: {} vs {}",
        human_percent(nonempty_slack_share_percent(&size_class.metrics)),
        human_percent(nonempty_slack_share_percent(&per_class.metrics)),
    );
    println!(
        "  committed-over-live: {} vs {}",
        human_percent(committed_over_live_percent(&size_class.metrics)),
        human_percent(committed_over_live_percent(&per_class.metrics)),
    );
    println!(
        "  internal fragmentation: {} vs {}\n",
        human_percent(internal_fragmentation_percent(&size_class.metrics)),
        human_percent(internal_fragmentation_percent(&per_class.metrics)),
    );
}

fn size_class_improvement_percent(size_class_metric: u64, per_class_metric: u64) -> f64 {
    -percent_delta(size_class_metric, per_class_metric)
}

fn build_benchmark_report(
    results: &[(ScenarioResult, ScenarioResult)],
    workloads: &[WorkloadInstance],
    options: &CommandLineOptions,
) -> BenchmarkReport {
    let mut metrics = Vec::new();
    let mut total_size_class_avg = 0_u64;
    let mut total_per_class_avg = 0_u64;
    let mut total_size_class_peak = 0_u64;
    let mut total_per_class_peak = 0_u64;

    for (size_class, per_class) in results {
        total_size_class_avg += size_class.metrics.avg_committed_bytes;
        total_per_class_avg += per_class.metrics.avg_committed_bytes;
        total_size_class_peak += size_class.metrics.peak_committed_bytes;
        total_per_class_peak += per_class.metrics.peak_committed_bytes;

        let scenario = size_class.scenario_name.as_str();
        metrics.push(
            BenchmarkMetric::new(
                "avg_committed_bytes",
                size_class.metrics.avg_committed_bytes as f64,
                "bytes",
                BenchmarkMetricGoal::LowerIsBetter,
            )
            .tracked()
            .with_label("scenario", scenario)
            .with_label("policy", "size-class"),
        );
        metrics.push(
            BenchmarkMetric::new(
                "peak_committed_bytes",
                size_class.metrics.peak_committed_bytes as f64,
                "bytes",
                BenchmarkMetricGoal::LowerIsBetter,
            )
            .tracked()
            .with_label("scenario", scenario)
            .with_label("policy", "size-class"),
        );
        metrics.push(
            BenchmarkMetric::new(
                "avg_committed_bytes",
                per_class.metrics.avg_committed_bytes as f64,
                "bytes",
                BenchmarkMetricGoal::LowerIsBetter,
            )
            .with_label("scenario", scenario)
            .with_label("policy", "per-class"),
        );
        metrics.push(
            BenchmarkMetric::new(
                "peak_committed_bytes",
                per_class.metrics.peak_committed_bytes as f64,
                "bytes",
                BenchmarkMetricGoal::LowerIsBetter,
            )
            .with_label("scenario", scenario)
            .with_label("policy", "per-class"),
        );
        metrics.push(
            BenchmarkMetric::new(
                "avg_committed_improvement_pct",
                size_class_improvement_percent(
                    size_class.metrics.avg_committed_bytes,
                    per_class.metrics.avg_committed_bytes,
                ),
                "percent",
                BenchmarkMetricGoal::HigherIsBetter,
            )
            .tracked()
            .with_label("scenario", scenario),
        );
        metrics.push(
            BenchmarkMetric::new(
                "peak_committed_improvement_pct",
                size_class_improvement_percent(
                    size_class.metrics.peak_committed_bytes,
                    per_class.metrics.peak_committed_bytes,
                ),
                "percent",
                BenchmarkMetricGoal::HigherIsBetter,
            )
            .tracked()
            .with_label("scenario", scenario),
        );
    }

    let selected_workloads = workloads
        .iter()
        .map(|workload| workload.scenario.name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    metrics.push(
        BenchmarkMetric::new(
            "avg_committed_improvement_pct",
            size_class_improvement_percent(total_size_class_avg, total_per_class_avg),
            "percent",
            BenchmarkMetricGoal::HigherIsBetter,
        )
        .tracked()
        .with_label("scenario", "overall"),
    );
    metrics.push(
        BenchmarkMetric::new(
            "peak_committed_improvement_pct",
            size_class_improvement_percent(total_size_class_peak, total_per_class_peak),
            "percent",
            BenchmarkMetricGoal::HigherIsBetter,
        )
        .tracked()
        .with_label("scenario", "overall"),
    );

    BenchmarkReport::new(
        "allocator",
        "allocator trace replay and live old-space capture over size-class versus per-class partitioning",
        metrics,
    )
    .with_config("validate", options.validate.to_string())
    .with_config(
        "include_all_scenarios",
        options.include_all_scenarios.to_string(),
    )
    .with_config("live_old_space", options.live_old_space.to_string())
    .with_config("selected_workloads", selected_workloads)
    .with_config("trace_count", options.trace_paths.len().to_string())
}

fn validate_results(
    results: &[(ScenarioResult, ScenarioResult)],
    mut errors: impl Write,
) -> io::Result<bool> {
    let mut ok = true;
    for (size_class, per_class) in results {
        if size_class.metrics.avg_committed_bytes > per_class.metrics.avg_committed_bytes {
            writeln!(
                errors,
                "size-class policy regressed avg committed bytes for {}",
                size_class.scenario_name
            )?;
            ok = false;
        }
        if size_class.metrics.peak_committed_bytes > per_class.metrics.peak_committed_bytes {
            writeln!(
                errors,
                "size-class policy regressed peak committed bytes for {}",
                size_class.scenario_name
            )?;
            ok = false;
        }
        let size_class_empty_share = empty_retained_share_percent(&size_class.metrics);
        let per_class_empty_share = empty_retained_share_percent(&per_class.metrics);
        if size_class.metrics.avg_empty_retained_bytes
            > per_class.metrics.avg_empty_retained_bytes + 8 * KIB
            && size_class_empty_share > per_class_empty_share + 1.0
            && size_class_empty_share > 2.0
        {
            writeln!(
                errors,
                "size-class policy regressed empty retained share for {}",
                size_class.scenario_name
            )?;
            ok = false;
        }
    }

    let find = |name: &str| -> Option<&(ScenarioResult, ScenarioResult)> {
        results
            .iter()
            .find(|result_pair| result_pair.0.scenario_name == name)
    };

    if let Some(phase_shifted) = find("phase-shifted-hot-classes") {
        let improvement = -percent_delta(
            phase_shifted.0.metrics.avg_committed_bytes,
            phase_shifted.1.metrics.avg_committed_bytes,
        );
        if improvement < 12.0 {
            writeln!(
                errors,
                "phase-shifted-hot-classes should show at least 12% average committed-byte improvement for size-class partitioning; saw {}",
                human_percent(improvement)
            )?;
            ok = false;
        }
    }

    if let Some(pinned) = find("pinned-wrapper-churn") {
        let improvement = -percent_delta(
            pinned.0.metrics.peak_committed_bytes,
            pinned.1.metrics.peak_committed_bytes,
        );
        if improvement < 8.0 {
            writeln!(
                errors,
                "pinned-wrapper-churn should show at least 8% peak committed-byte improvement for size-class partitioning; saw {}",
                human_percent(improvement)
            )?;
            ok = false;
        }
    }

    Ok(ok)
}

fn metrics_equal(lhs: &Metrics, rhs: &Metrics) -> bool {
    lhs == rhs
}

fn validate_trace_roundtrip(
    workloads: &[WorkloadInstance],
    mut errors: impl Write,
) -> Result<bool, String> {
    let mut ok = true;

    for workload in workloads {
        if workload.scenario.phases.is_empty() {
            continue;
        }

        let trace_text = serialize_trace(&workload.scenario, &workload.tick_stream)?;
        let replay = parse_trace_text(
            &trace_text,
            &format!("{}.roundtrip", workload.scenario.name),
        )?;

        for policy in [PolicyKind::SizeClass, PolicyKind::PerClass] {
            let original = run_scenario(&workload.scenario, policy, &workload.tick_stream)?;
            let replayed = run_scenario(&replay.scenario, policy, &replay.tick_stream)?;
            if !metrics_equal(&original.metrics, &replayed.metrics) {
                writeln!(
                    errors,
                    "trace roundtrip changed metrics for {} under {} replay",
                    workload.scenario.name,
                    if policy == PolicyKind::SizeClass {
                        "size-class"
                    } else {
                        "per-class"
                    }
                )
                .map_err(|err| err.to_string())?;
                ok = false;
            }
        }
    }

    Ok(ok)
}

#[derive(Default)]
struct CommandLineOptions {
    validate: bool,
    include_all_scenarios: bool,
    live_old_space: bool,
    requested_scenarios: Vec<String>,
    trace_paths: Vec<String>,
}

fn collect_command_line_options() -> Result<CommandLineOptions, String> {
    let mut options = CommandLineOptions::default();
    let args: Vec<String> = std::env::args().collect();
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--validate" => {
                options.validate = true;
            }
            "--scenario" => {
                if index + 1 >= args.len() {
                    return Err("--scenario requires a value".to_string());
                }
                index += 1;
                options.requested_scenarios.push(args[index].clone());
            }
            "--trace" => {
                if index + 1 >= args.len() {
                    return Err("--trace requires a file path".to_string());
                }
                index += 1;
                options.trace_paths.push(args[index].clone());
            }
            "--all" => {
                options.include_all_scenarios = true;
                options.requested_scenarios.clear();
            }
            "--live-old-space" => {
                options.live_old_space = true;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: arena_partition_bench [--validate] [--all] [--live-old-space] [--scenario NAME ...] [--trace FILE ...]"
                );
                process::exit(0);
            }
            _ => return Err("unknown argument".to_string()),
        }
        index += 1;
    }
    Ok(options)
}

fn run() -> Result<i32, String> {
    let options = collect_command_line_options()?;
    let scenarios = build_scenarios();

    let mut workloads = Vec::new();
    let include_default_scenarios = !options.include_all_scenarios
        && options.requested_scenarios.is_empty()
        && options.trace_paths.is_empty();
    let include_selected_scenarios = options.include_all_scenarios
        || !options.requested_scenarios.is_empty()
        || include_default_scenarios;

    if include_selected_scenarios {
        let mut selected = Vec::new();
        if options.include_all_scenarios || options.requested_scenarios.is_empty() {
            selected.extend(scenarios.iter().cloned());
        } else {
            for requested_name in &options.requested_scenarios {
                let scenario = scenarios
                    .iter()
                    .find(|scenario| scenario.name == *requested_name)
                    .ok_or_else(|| "unknown scenario name".to_string())?;
                selected.push(scenario.clone());
            }
        }

        for (index, scenario) in selected.into_iter().enumerate() {
            let tick_stream =
                build_tick_stream(&scenario, 0x5A17_2026_u64 + index as u64 * 97_u64)?;
            let workload = WorkloadInstance {
                scenario,
                tick_stream,
            };
            workloads.push(if options.live_old_space {
                capture_live_old_space_workload(&workload)?
            } else {
                workload
            });
        }
    }

    for trace_path in &options.trace_paths {
        workloads.push(load_trace_file(trace_path)?);
    }

    if workloads.is_empty() {
        return Err("no scenarios or trace files selected".to_string());
    }

    let mut results = Vec::new();
    for workload in &workloads {
        let size_class = run_scenario(
            &workload.scenario,
            PolicyKind::SizeClass,
            &workload.tick_stream,
        )?;
        let per_class = run_scenario(
            &workload.scenario,
            PolicyKind::PerClass,
            &workload.tick_stream,
        )?;
        print_result_table(&size_class, &per_class);
        results.push((size_class, per_class));
    }

    let mut total_size_class_avg = 0_u64;
    let mut total_per_class_avg = 0_u64;
    let mut total_size_class_peak = 0_u64;
    let mut total_per_class_peak = 0_u64;
    for (size_class, per_class) in &results {
        total_size_class_avg += size_class.metrics.avg_committed_bytes;
        total_per_class_avg += per_class.metrics.avg_committed_bytes;
        total_size_class_peak += size_class.metrics.peak_committed_bytes;
        total_per_class_peak += per_class.metrics.peak_committed_bytes;
    }

    println!("Overall:");
    println!(
        "  avg committed delta: {}",
        human_percent(percent_delta(total_size_class_avg, total_per_class_avg))
    );
    println!(
        "  peak committed delta: {}\n",
        human_percent(percent_delta(total_size_class_peak, total_per_class_peak))
    );

    if options.validate {
        let mut ok = true;
        ok = validate_results(&results, io::stderr()).map_err(|err| err.to_string())? && ok;
        ok = validate_trace_roundtrip(&workloads, io::stderr())? && ok;
        if !ok {
            return Ok(1);
        }
    }

    build_benchmark_report(&results, &workloads, &options).maybe_write_json()?;

    Ok(0)
}

fn main() {
    let exit_code = match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            2
        }
    };
    process::exit(exit_code);
}

#[cfg(test)]
mod tests {
    use super::{
        Operation, OperationKind, ScenarioSpec, TickStream, TypeSpec, WorkloadInstance,
        capture_live_old_space_workload, parse_trace_text, serialize_trace,
    };

    #[test]
    fn shared_allocator_trace_roundtrip_preserves_workload_shape() -> Result<(), String> {
        let workload = WorkloadInstance {
            scenario: ScenarioSpec {
                name: "roundtrip-workload".to_string(),
                description: "Roundtrip".to_string(),
                types: vec![
                    TypeSpec {
                        name: "Closure48".to_string(),
                        requested_bytes: 48,
                    },
                    TypeSpec {
                        name: "Task152".to_string(),
                        requested_bytes: 152,
                    },
                ],
                phases: Vec::new(),
                empty_run_quiescent_ticks: 3,
            },
            tick_stream: TickStream {
                active_ticks: 2,
                by_tick: vec![
                    vec![Operation {
                        kind: OperationKind::Allocate,
                        object_id: 1,
                        type_index: 0,
                    }],
                    vec![Operation {
                        kind: OperationKind::Allocate,
                        object_id: 2,
                        type_index: 1,
                    }],
                    vec![Operation {
                        kind: OperationKind::Free,
                        object_id: 1,
                        type_index: 0,
                    }],
                    vec![Operation {
                        kind: OperationKind::Free,
                        object_id: 2,
                        type_index: 0,
                    }],
                ],
            },
        };

        let replay = parse_trace_text(
            &serialize_trace(&workload.scenario, &workload.tick_stream)?,
            "roundtrip-workload.trace",
        )?;
        assert_eq!(replay.scenario.name, workload.scenario.name);
        assert_eq!(replay.scenario.types.len(), workload.scenario.types.len());
        assert_eq!(
            replay.tick_stream.active_ticks,
            workload.tick_stream.active_ticks
        );
        assert_eq!(replay.tick_stream.by_tick, workload.tick_stream.by_tick);
        Ok(())
    }

    #[test]
    fn live_old_space_capture_delays_frees_until_runtime_collection() -> Result<(), String> {
        let captured = capture_live_old_space_workload(&WorkloadInstance {
            scenario: ScenarioSpec {
                name: "unit-live-capture".to_string(),
                description: "Live capture".to_string(),
                types: vec![TypeSpec {
                    name: "Closure48".to_string(),
                    requested_bytes: 48,
                }],
                phases: Vec::new(),
                empty_run_quiescent_ticks: 4,
            },
            tick_stream: TickStream {
                active_ticks: 1,
                by_tick: vec![
                    vec![Operation {
                        kind: OperationKind::Allocate,
                        object_id: 1,
                        type_index: 0,
                    }],
                    vec![Operation {
                        kind: OperationKind::Free,
                        object_id: 1,
                        type_index: 0,
                    }],
                    vec![],
                ],
            },
        })?;

        let free_tick = captured
            .tick_stream
            .by_tick
            .iter()
            .enumerate()
            .find_map(|(tick, operations)| {
                operations
                    .iter()
                    .any(|operation| operation.kind == OperationKind::Free)
                    .then_some(tick)
            })
            .expect("captured trace should contain a free event");
        assert!(
            free_tick > 1,
            "runtime capture should delay free until a collection tick"
        );
        assert!(captured.scenario.name.ends_with("-live-old-space"));
        Ok(())
    }
}
