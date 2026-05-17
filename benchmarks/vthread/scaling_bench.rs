use std::env;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use ts4::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};
use ts4::runtime::vthread::{
    ShutdownRequest, VThread, VThreadError, VThreadImmutable, VThreadMailbox,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    FanoutCpu,
    EventLoopMix,
    MailboxPipeline,
}

impl Workload {
    const ALL: [Self; 3] = [Self::FanoutCpu, Self::EventLoopMix, Self::MailboxPipeline];

    fn label(self) -> &'static str {
        match self {
            Self::FanoutCpu => "fanout-cpu",
            Self::EventLoopMix => "event-loop-mix",
            Self::MailboxPipeline => "mailbox-pipeline",
        }
    }

    fn units_label(self) -> &'static str {
        match self {
            Self::FanoutCpu => "tasks",
            Self::EventLoopMix => "callbacks",
            Self::MailboxPipeline => "messages",
        }
    }
}

#[derive(Clone, Debug)]
struct Config {
    workloads: Vec<Workload>,
    scales: Vec<usize>,
    producer_threads: usize,
    tasks_per_worker: usize,
    cpu_iterations: usize,
    event_loop_rounds_per_worker: usize,
    pipeline_messages_per_producer: usize,
    payload_words: usize,
    warmup_runs: usize,
    measured_runs: usize,
}

impl Default for Config {
    fn default() -> Self {
        let available = thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(4);
        Self {
            workloads: Workload::ALL.to_vec(),
            scales: default_scales(available),
            producer_threads: available.clamp(2, 8),
            tasks_per_worker: 256,
            cpu_iterations: 16_384,
            event_loop_rounds_per_worker: 96,
            pipeline_messages_per_producer: 96,
            payload_words: 32,
            warmup_runs: 1,
            measured_runs: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SampleStats {
    accepted_tasks: usize,
    accepted_mailbox_receives: usize,
    accepted_microtasks: usize,
    accepted_timers: usize,
    fulfilled_tasks: usize,
    fulfilled_mailbox_receives: usize,
    fulfilled_microtasks: usize,
    fulfilled_timers: usize,
    rejected_total: usize,
    cancelled_total: usize,
    sent_messages: usize,
    delivered_messages: usize,
    rejected_sends: usize,
    rejected_receives: usize,
    cancelled_receives: usize,
    max_queue_depth: usize,
    max_microtask_depth: usize,
    max_timer_depth: usize,
    max_buffered_messages: usize,
    max_pending_receives: usize,
    worker_park_count: usize,
    worker_wake_count: usize,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    elapsed: Duration,
    units_completed: usize,
    checksum: u64,
    stats: SampleStats,
}

#[derive(Clone, Copy, Debug)]
struct Summary {
    avg_ms: f64,
    best_ms: f64,
    p95_ms: f64,
    throughput_per_s: f64,
    speedup: f64,
    efficiency: f64,
    peak_queue_depth: usize,
    peak_microtask_depth: usize,
    peak_timer_depth: usize,
    peak_buffered_messages: usize,
    peak_pending_receives: usize,
    worker_parks: usize,
    worker_wakes: usize,
    checksum_xor: u64,
    stats: SampleStats,
}

#[derive(Clone, Copy, Debug)]
struct Expectations {
    units_completed: usize,
    accepted_tasks: usize,
    accepted_mailbox_receives: usize,
    accepted_microtasks: usize,
    accepted_timers: usize,
    sent_messages: usize,
    delivered_messages: usize,
}

fn main() -> Result<(), String> {
    let config = parse_config(env::args().skip(1).collect())?;

    println!(
        "vthread-scaling-bench workloads={} scales={} producer_threads={} tasks_per_worker={} cpu_iterations={} event_loop_rounds_per_worker={} pipeline_messages_per_producer={} payload_words={} warmup_runs={} measured_runs={}",
        format_workloads(&config.workloads),
        format_scales(&config.scales),
        config.producer_threads,
        config.tasks_per_worker,
        config.cpu_iterations,
        config.event_loop_rounds_per_worker,
        config.pipeline_messages_per_producer,
        config.payload_words,
        config.warmup_runs,
        config.measured_runs
    );

    let mut metrics = Vec::new();
    for workload in &config.workloads {
        let mut baseline_throughput = None;
        for &scale in &config.scales {
            let samples = run_workload(*workload, scale, &config)?;
            let summary = summarize_samples(scale, &samples, baseline_throughput);
            print_summary(*workload, scale, &summary);
            metrics.extend(summary_metrics(*workload, scale, &summary));
            baseline_throughput.get_or_insert(summary.throughput_per_s);
        }
    }

    let config = BenchmarkReport::new(
        "vthread-scaling",
        "CPU fanout, mixed event-loop traffic, and mailbox-pipeline scaling over the vThread runtime",
        metrics,
    )
    .with_config("workloads", format_workloads(&config.workloads))
    .with_config("scales", format_scales(&config.scales))
    .with_config("producer_threads", config.producer_threads.to_string())
    .with_config("tasks_per_worker", config.tasks_per_worker.to_string())
    .with_config("cpu_iterations", config.cpu_iterations.to_string())
    .with_config(
        "event_loop_rounds_per_worker",
        config.event_loop_rounds_per_worker.to_string(),
    )
    .with_config(
        "pipeline_messages_per_producer",
        config.pipeline_messages_per_producer.to_string(),
    )
    .with_config("payload_words", config.payload_words.to_string())
    .with_config("warmup_runs", config.warmup_runs.to_string())
    .with_config("measured_runs", config.measured_runs.to_string());
    config.maybe_write_json()?;

    Ok(())
}

fn parse_config(args: Vec<String>) -> Result<Config, String> {
    let mut config = Config::default();
    let mut index = 0usize;
    while index < args.len() {
        let flag = &args[index];
        match flag.as_str() {
            "--help" => {
                return Err(
                    "usage: cargo run --quiet --bin vthread-scaling-bench -- [--workloads fanout-cpu,event-loop-mix,mailbox-pipeline] [--scales 1,2,4] [--producer-threads N] [--tasks-per-worker N] [--cpu-iterations N] [--event-loop-rounds-per-worker N] [--pipeline-messages-per-producer N] [--payload-words N] [--warmup-runs N] [--measured-runs N]".to_string(),
                );
            }
            "--workloads" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.workloads = parse_workloads(value)?;
            }
            "--scales" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.scales = parse_scale_list(value)?;
            }
            "--producer-threads" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.producer_threads = parse_positive_usize(flag, value)?;
            }
            "--tasks-per-worker" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.tasks_per_worker = parse_positive_usize(flag, value)?;
            }
            "--cpu-iterations" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.cpu_iterations = parse_positive_usize(flag, value)?;
            }
            "--event-loop-rounds-per-worker" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.event_loop_rounds_per_worker = parse_positive_usize(flag, value)?;
            }
            "--pipeline-messages-per-producer" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.pipeline_messages_per_producer = parse_positive_usize(flag, value)?;
            }
            "--payload-words" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.payload_words = parse_positive_usize(flag, value)?;
            }
            "--warmup-runs" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.warmup_runs = value.parse().map_err(|error| {
                    format!("failed to parse {flag} value {value:?} as usize: {error}")
                })?;
            }
            "--measured-runs" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.measured_runs = parse_positive_usize(flag, value)?;
            }
            _ => return Err(format!("unrecognized argument: {flag}")),
        }
        index += if flag == "--help" { 1 } else { 2 };
    }

    if config.workloads.is_empty() {
        return Err("at least one workload must be selected".to_string());
    }

    Ok(config)
}

fn parse_positive_usize(flag: &str, value: &str) -> Result<usize, String> {
    let parsed = value
        .parse::<usize>()
        .map_err(|error| format!("failed to parse {flag} value {value:?} as usize: {error}"))?;
    if parsed == 0 {
        return Err(format!("{flag} must be greater than zero"));
    }
    Ok(parsed)
}

fn parse_scale_list(value: &str) -> Result<Vec<usize>, String> {
    let mut scales = Vec::new();
    for raw_scale in value.split(',') {
        let scale = parse_positive_usize("--scales", raw_scale.trim())?;
        if !scales.contains(&scale) {
            scales.push(scale);
        }
    }
    if scales.is_empty() {
        return Err("--scales must not be empty".to_string());
    }
    scales.sort_unstable();
    Ok(scales)
}

fn parse_workloads(value: &str) -> Result<Vec<Workload>, String> {
    let mut workloads = Vec::new();
    for raw_workload in value.split(',') {
        let workload = match raw_workload.trim() {
            "fanout-cpu" => Workload::FanoutCpu,
            "event-loop-mix" => Workload::EventLoopMix,
            "mailbox-pipeline" => Workload::MailboxPipeline,
            other => {
                return Err(format!(
                    "unsupported workload {other:?}; expected fanout-cpu, event-loop-mix, or mailbox-pipeline"
                ));
            }
        };
        if !workloads.contains(&workload) {
            workloads.push(workload);
        }
    }
    Ok(workloads)
}

fn default_scales(available: usize) -> Vec<usize> {
    let mut scales = vec![1];
    let mut scale = 2usize;
    while scale < available {
        scales.push(scale);
        scale = scale.saturating_mul(2);
    }
    if available > 1 && !scales.contains(&available) {
        scales.push(available);
    }
    scales
}

fn format_scales(scales: &[usize]) -> String {
    scales
        .iter()
        .map(|scale| scale.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn format_workloads(workloads: &[Workload]) -> String {
    workloads
        .iter()
        .map(|workload| workload.label())
        .collect::<Vec<_>>()
        .join(",")
}

fn run_workload(workload: Workload, scale: usize, config: &Config) -> Result<Vec<Sample>, String> {
    for _ in 0..config.warmup_runs {
        let _ = run_sample(workload, scale, config)?;
    }

    let mut samples = Vec::with_capacity(config.measured_runs);
    for _ in 0..config.measured_runs {
        samples.push(run_sample(workload, scale, config)?);
    }
    Ok(samples)
}

fn run_sample(workload: Workload, scale: usize, config: &Config) -> Result<Sample, String> {
    match workload {
        Workload::FanoutCpu => run_fanout_cpu_sample(scale, config),
        Workload::EventLoopMix => run_event_loop_mix_sample(scale, config),
        Workload::MailboxPipeline => run_mailbox_pipeline_sample(scale, config),
    }
}

fn run_fanout_cpu_sample(scale: usize, config: &Config) -> Result<Sample, String> {
    let workers = create_workers("bench-fanout", scale);
    let run_result = (|| -> Result<Sample, String> {
        let total_tasks = scale * config.tasks_per_worker;
        let producer_threads = config.producer_threads;
        let barrier = Arc::new(Barrier::new(config.producer_threads + 1));
        let producers = (0..config.producer_threads)
            .map(|producer_id| {
                let barrier = barrier.clone();
                let workers = workers.clone();
                let iterations = config.cpu_iterations;
                thread::spawn(move || -> Result<u64, String> {
                    let task_count = partition_work(total_tasks, producer_threads, producer_id);
                    let mut handles = Vec::with_capacity(task_count);
                    barrier.wait();
                    for task_index in 0..task_count {
                        let worker = workers[(producer_id + task_index) % workers.len()].clone();
                        let seed = task_seed(scale, producer_id, task_index);
                        handles.push(
                            worker
                                .run(move || Ok::<_, VThreadError>(cpu_mix(seed, iterations)))
                                .map_err(|error| error.to_string())?,
                        );
                    }

                    let mut checksum = 0u64;
                    for handle in handles {
                        checksum ^= handle.join().map_err(|error| error.to_string())?;
                    }
                    Ok(checksum)
                })
            })
            .collect::<Vec<_>>();

        let started_at = Instant::now();
        barrier.wait();
        let mut checksum = 0u64;
        for producer in producers {
            checksum ^= producer
                .join()
                .map_err(|_| "fanout benchmark producer panicked".to_string())??;
        }
        let elapsed = started_at.elapsed();

        let stats = observe_workers(&workers);
        let expectations = Expectations {
            units_completed: total_tasks,
            accepted_tasks: total_tasks,
            accepted_mailbox_receives: 0,
            accepted_microtasks: 0,
            accepted_timers: 0,
            sent_messages: 0,
            delivered_messages: 0,
        };
        validate_stats(workload_name(Workload::FanoutCpu), stats, expectations)?;

        Ok(Sample {
            elapsed,
            units_completed: total_tasks,
            checksum,
            stats,
        })
    })();

    finish_worker_sample(workers, run_result)
}

fn run_event_loop_mix_sample(scale: usize, config: &Config) -> Result<Sample, String> {
    let workers = create_workers("bench-event-loop", scale);
    let run_result = (|| -> Result<Sample, String> {
        let mix_iterations = config.cpu_iterations / 4 + 1;
        let total_rounds = scale * config.event_loop_rounds_per_worker;
        let total_callbacks = total_rounds * 5;
        let checksum = Arc::new(AtomicU64::new(0));
        let mut handles = Vec::with_capacity(total_callbacks);

        let started_at = Instant::now();
        for (worker_index, worker) in workers.iter().enumerate() {
            for round in 0..config.event_loop_rounds_per_worker {
                let seed_base = task_seed(scale, worker_index, round);
                let checksum_for_task = checksum.clone();
                handles.push(
                    worker
                        .run(move || {
                            let value = cpu_mix(seed_base ^ 0x1000_0000_0000_0000, mix_iterations);
                            checksum_for_task.fetch_add(value, Ordering::Relaxed);
                            Ok::<_, VThreadError>(value)
                        })
                        .map_err(|error| error.to_string())?,
                );

                let checksum_for_microtask = checksum.clone();
                handles.push(
                    worker
                        .queue_microtask(move || {
                            let value =
                                cpu_mix(seed_base ^ 0x2000_0000_0000_0000, mix_iterations / 2 + 1);
                            checksum_for_microtask.fetch_add(value, Ordering::Relaxed);
                            Ok::<_, VThreadError>(value)
                        })
                        .map_err(|error| error.to_string())?,
                );

                let checksum_for_reaction = checksum.clone();
                handles.push(
                    worker
                        .queue_promise_reaction(move || {
                            let value =
                                cpu_mix(seed_base ^ 0x3000_0000_0000_0000, mix_iterations / 2 + 1);
                            checksum_for_reaction.fetch_add(value, Ordering::Relaxed);
                            Ok::<_, VThreadError>(value)
                        })
                        .map_err(|error| error.to_string())?,
                );

                let checksum_for_continuation = checksum.clone();
                handles.push(
                    worker
                        .queue_await_continuation(move || {
                            let value =
                                cpu_mix(seed_base ^ 0x4000_0000_0000_0000, mix_iterations / 2 + 1);
                            checksum_for_continuation.fetch_add(value, Ordering::Relaxed);
                            Ok::<_, VThreadError>(value)
                        })
                        .map_err(|error| error.to_string())?,
                );

                let checksum_for_timer = checksum.clone();
                handles.push(
                    worker
                        .set_timeout(Duration::ZERO, move || {
                            let value =
                                cpu_mix(seed_base ^ 0x5000_0000_0000_0000, mix_iterations / 2 + 1);
                            checksum_for_timer.fetch_add(value, Ordering::Relaxed);
                            Ok::<_, VThreadError>(value)
                        })
                        .map_err(|error| error.to_string())?,
                );
            }
        }

        let mut joined_checksum = 0u64;
        for handle in handles {
            joined_checksum ^= handle.join().map_err(|error| error.to_string())?;
        }
        let elapsed = started_at.elapsed();
        let checksum = checksum
            .load(Ordering::Relaxed)
            .wrapping_add(joined_checksum);

        let stats = observe_workers(&workers);
        let expectations = Expectations {
            units_completed: total_callbacks,
            accepted_tasks: total_rounds,
            accepted_mailbox_receives: 0,
            accepted_microtasks: total_rounds * 3,
            accepted_timers: total_rounds,
            sent_messages: 0,
            delivered_messages: 0,
        };
        validate_stats(workload_name(Workload::EventLoopMix), stats, expectations)?;

        Ok(Sample {
            elapsed,
            units_completed: total_callbacks,
            checksum,
            stats,
        })
    })();

    finish_worker_sample(workers, run_result)
}

fn run_mailbox_pipeline_sample(scale: usize, config: &Config) -> Result<Sample, String> {
    let workers = create_workers("bench-pipeline", scale);
    let mailboxes = workers
        .iter()
        .map(|worker| {
            Arc::new(VThreadMailbox::<VThreadImmutable<Vec<usize>>>::new(
                worker.clone(),
            ))
        })
        .collect::<Vec<_>>();

    let run_result = (|| -> Result<Sample, String> {
        let total_messages = config.producer_threads * config.pipeline_messages_per_producer;
        let checksum = Arc::new(AtomicU64::new(0));
        let mut stage_tasks = Vec::with_capacity(total_messages * scale);
        for stage in 0..scale {
            for _ in 0..total_messages {
                if stage + 1 == scale {
                    let checksum = checksum.clone();
                    stage_tasks.push(
                        mailboxes[stage]
                            .receive_map(move |payload| {
                                let sum = payload
                                    .as_ref()
                                    .iter()
                                    .fold(0u64, |accumulator, value| accumulator ^ *value as u64);
                                checksum.fetch_add(sum, Ordering::Relaxed);
                                Ok::<_, VThreadError>(sum)
                            })
                            .map_err(|error| error.to_string())?,
                    );
                } else {
                    let next = mailboxes[stage + 1].clone();
                    stage_tasks.push(
                        mailboxes[stage]
                            .receive_map(move |payload| {
                                next.send(payload)?;
                                Ok::<_, VThreadError>(0u64)
                            })
                            .map_err(|error| error.to_string())?,
                    );
                }
            }
        }

        let entry = mailboxes
            .first()
            .cloned()
            .ok_or_else(|| "mailbox pipeline requires at least one worker".to_string())?;
        let barrier = Arc::new(Barrier::new(config.producer_threads + 1));
        let senders = (0..config.producer_threads)
            .map(|producer_id| {
                let entry = entry.clone();
                let barrier = barrier.clone();
                let payload_words = config.payload_words;
                let messages_per_producer = config.pipeline_messages_per_producer;
                thread::spawn(move || -> Result<(), String> {
                    barrier.wait();
                    for message_index in 0..messages_per_producer {
                        let payload = payload_for(producer_id, message_index, payload_words);
                        entry
                            .send_immutable_copy(&payload)
                            .map_err(|error| error.to_string())?;
                    }
                    Ok(())
                })
            })
            .collect::<Vec<_>>();

        let started_at = Instant::now();
        barrier.wait();
        for sender in senders {
            sender
                .join()
                .map_err(|_| "pipeline benchmark sender panicked".to_string())??;
        }

        let mut joined_checksum = 0u64;
        for task in stage_tasks {
            joined_checksum ^= task.join().map_err(|error| error.to_string())?;
        }
        let elapsed = started_at.elapsed();
        let checksum = checksum
            .load(Ordering::Relaxed)
            .wrapping_add(joined_checksum);

        let mut stats = observe_workers(&workers);
        observe_mailboxes(&mailboxes, &mut stats);
        let expectations = Expectations {
            units_completed: total_messages,
            accepted_tasks: 0,
            accepted_mailbox_receives: total_messages * scale,
            accepted_microtasks: 0,
            accepted_timers: 0,
            sent_messages: total_messages * scale,
            delivered_messages: total_messages * scale,
        };
        validate_stats(
            workload_name(Workload::MailboxPipeline),
            stats,
            expectations,
        )?;

        Ok(Sample {
            elapsed,
            units_completed: total_messages,
            checksum,
            stats,
        })
    })();

    finish_pipeline_sample(workers, mailboxes, run_result)
}

fn finish_worker_sample(
    workers: Vec<VThread>,
    result: Result<Sample, String>,
) -> Result<Sample, String> {
    match (result, shutdown_workers(&workers)) {
        (Ok(sample), Ok(())) => Ok(sample),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(cleanup)) => Err(cleanup),
        (Err(error), Err(cleanup)) => Err(format!("{error}; cleanup failed: {cleanup}")),
    }
}

fn finish_pipeline_sample(
    workers: Vec<VThread>,
    mailboxes: Vec<Arc<VThreadMailbox<VThreadImmutable<Vec<usize>>>>>,
    result: Result<Sample, String>,
) -> Result<Sample, String> {
    drop(mailboxes);
    finish_worker_sample(workers, result)
}

fn shutdown_workers(workers: &[VThread]) -> Result<(), String> {
    for worker in workers {
        worker.shutdown(ShutdownRequest::drain()).wait();
    }
    Ok(())
}

fn create_workers(prefix: &str, scale: usize) -> Vec<VThread> {
    (0..scale)
        .map(|index| VThread::with_name(Some(format!("{prefix}-{index}"))))
        .collect()
}

fn observe_workers(workers: &[VThread]) -> SampleStats {
    let mut stats = SampleStats::default();
    for worker in workers {
        let telemetry = worker.telemetry();
        stats.accepted_tasks += telemetry.accepted_tasks;
        stats.accepted_mailbox_receives += telemetry.accepted_mailbox_receives;
        stats.accepted_microtasks += telemetry.accepted_microtasks;
        stats.accepted_timers += telemetry.accepted_timers;
        stats.fulfilled_tasks += telemetry.fulfilled_tasks;
        stats.fulfilled_mailbox_receives += telemetry.fulfilled_mailbox_receives;
        stats.fulfilled_microtasks += telemetry.fulfilled_microtasks;
        stats.fulfilled_timers += telemetry.fulfilled_timers;
        stats.rejected_total += telemetry.rejected_tasks
            + telemetry.rejected_async_callbacks
            + telemetry.rejected_mailbox_receives
            + telemetry.rejected_microtasks
            + telemetry.rejected_timers
            + telemetry.rejected_intervals
            + telemetry.rejected_submissions
            + telemetry.rejected_async_callback_submissions
            + telemetry.rejected_microtask_submissions
            + telemetry.rejected_timer_submissions
            + telemetry.rejected_interval_submissions;
        stats.cancelled_total += telemetry.cancelled_tasks
            + telemetry.cancelled_async_callbacks
            + telemetry.cancelled_mailbox_receives
            + telemetry.cancelled_microtasks
            + telemetry.cancelled_timers
            + telemetry.cancelled_intervals;
        stats.max_queue_depth = stats.max_queue_depth.max(telemetry.max_queue_depth);
        stats.max_microtask_depth = stats.max_microtask_depth.max(telemetry.max_microtask_depth);
        stats.max_timer_depth = stats.max_timer_depth.max(telemetry.max_timer_depth);
        stats.worker_park_count += telemetry.worker_park_count;
        stats.worker_wake_count += telemetry.worker_wake_count;
    }
    stats
}

fn observe_mailboxes<T>(mailboxes: &[Arc<VThreadMailbox<T>>], stats: &mut SampleStats)
where
    T: Send + 'static,
{
    for mailbox in mailboxes {
        let telemetry = mailbox.telemetry();
        stats.sent_messages += telemetry.sent_messages;
        stats.delivered_messages += telemetry.delivered_messages;
        stats.rejected_sends += telemetry.rejected_sends;
        stats.rejected_receives += telemetry.rejected_receives;
        stats.cancelled_receives += telemetry.cancelled_receives;
        stats.max_buffered_messages = stats
            .max_buffered_messages
            .max(telemetry.max_buffered_messages);
        stats.max_pending_receives = stats
            .max_pending_receives
            .max(telemetry.max_pending_receives);
    }
}

fn validate_stats(
    name: &str,
    stats: SampleStats,
    expectations: Expectations,
) -> Result<(), String> {
    ensure_equal(
        stats.accepted_tasks,
        expectations.accepted_tasks,
        name,
        "accepted_tasks",
    )?;
    ensure_equal(
        stats.fulfilled_tasks,
        expectations.accepted_tasks,
        name,
        "fulfilled_tasks",
    )?;
    ensure_equal(
        stats.accepted_mailbox_receives,
        expectations.accepted_mailbox_receives,
        name,
        "accepted_mailbox_receives",
    )?;
    ensure_equal(
        stats.fulfilled_mailbox_receives,
        expectations.accepted_mailbox_receives,
        name,
        "fulfilled_mailbox_receives",
    )?;
    ensure_equal(
        stats.accepted_microtasks,
        expectations.accepted_microtasks,
        name,
        "accepted_microtasks",
    )?;
    ensure_equal(
        stats.fulfilled_microtasks,
        expectations.accepted_microtasks,
        name,
        "fulfilled_microtasks",
    )?;
    ensure_equal(
        stats.accepted_timers,
        expectations.accepted_timers,
        name,
        "accepted_timers",
    )?;
    ensure_equal(
        stats.fulfilled_timers,
        expectations.accepted_timers,
        name,
        "fulfilled_timers",
    )?;
    ensure_equal(
        stats.sent_messages,
        expectations.sent_messages,
        name,
        "sent_messages",
    )?;
    ensure_equal(
        stats.delivered_messages,
        expectations.delivered_messages,
        name,
        "delivered_messages",
    )?;
    ensure_equal(stats.rejected_total, 0, name, "rejected_total")?;
    ensure_equal(stats.cancelled_total, 0, name, "cancelled_total")?;
    ensure_equal(stats.rejected_sends, 0, name, "rejected_sends")?;
    ensure_equal(stats.rejected_receives, 0, name, "rejected_receives")?;
    ensure_equal(stats.cancelled_receives, 0, name, "cancelled_receives")?;
    if expectations.accepted_timers > 0 && stats.max_timer_depth == 0 {
        return Err(format!("{name}: expected max_timer_depth to be non-zero"));
    }
    if expectations.accepted_microtasks > 0 && stats.max_microtask_depth == 0 {
        return Err(format!(
            "{name}: expected max_microtask_depth to be non-zero"
        ));
    }
    if expectations.accepted_tasks + expectations.accepted_mailbox_receives > 0
        && stats.max_queue_depth == 0
    {
        return Err(format!("{name}: expected max_queue_depth to be non-zero"));
    }
    if expectations.sent_messages > 0 && stats.max_pending_receives == 0 {
        return Err(format!(
            "{name}: expected max_pending_receives to be non-zero"
        ));
    }
    let _ = expectations.units_completed;
    Ok(())
}

fn ensure_equal(actual: usize, expected: usize, workload: &str, field: &str) -> Result<(), String> {
    if actual != expected {
        return Err(format!(
            "{workload}: expected {field}={expected}, observed {actual}"
        ));
    }
    Ok(())
}

fn summarize_samples(
    scale: usize,
    samples: &[Sample],
    baseline_throughput: Option<f64>,
) -> Summary {
    let mut elapsed = samples
        .iter()
        .map(|sample| sample.elapsed)
        .collect::<Vec<_>>();
    elapsed.sort_unstable();
    let total_seconds = samples
        .iter()
        .map(|sample| sample.elapsed.as_secs_f64())
        .sum::<f64>();
    let avg_seconds = total_seconds / samples.len() as f64;
    let avg_throughput = samples[0].units_completed as f64 / avg_seconds;
    let best = elapsed.first().copied().unwrap_or_default();
    let p95 = elapsed[((elapsed.len() - 1) * 95) / 100];
    let checksum = samples
        .iter()
        .fold(0u64, |accumulator, sample| accumulator ^ sample.checksum);
    let speedup = baseline_throughput
        .map(|baseline| avg_throughput / baseline)
        .unwrap_or(1.0);
    let efficiency = speedup / scale as f64;
    let stats = samples[0].stats;
    let peak_queue_depth = samples
        .iter()
        .map(|sample| sample.stats.max_queue_depth)
        .max()
        .unwrap_or(0);
    let peak_microtask_depth = samples
        .iter()
        .map(|sample| sample.stats.max_microtask_depth)
        .max()
        .unwrap_or(0);
    let peak_timer_depth = samples
        .iter()
        .map(|sample| sample.stats.max_timer_depth)
        .max()
        .unwrap_or(0);
    let peak_buffered_messages = samples
        .iter()
        .map(|sample| sample.stats.max_buffered_messages)
        .max()
        .unwrap_or(0);
    let peak_pending_receives = samples
        .iter()
        .map(|sample| sample.stats.max_pending_receives)
        .max()
        .unwrap_or(0);

    Summary {
        avg_ms: avg_seconds * 1_000.0,
        best_ms: best.as_secs_f64() * 1_000.0,
        p95_ms: p95.as_secs_f64() * 1_000.0,
        throughput_per_s: avg_throughput,
        speedup,
        efficiency,
        peak_queue_depth,
        peak_microtask_depth,
        peak_timer_depth,
        peak_buffered_messages,
        peak_pending_receives,
        worker_parks: stats.worker_park_count,
        worker_wakes: stats.worker_wake_count,
        checksum_xor: checksum,
        stats,
    }
}

fn print_summary(workload: Workload, scale: usize, summary: &Summary) {
    println!(
        "workload={} scale={} avg_ms={:.3} best_ms={:.3} p95_ms={:.3} throughput_{}_per_s={:.0} speedup={:.2} efficiency={:.2} accepted_tasks={} accepted_mailbox_receives={} accepted_microtasks={} accepted_timers={} sent_messages={} delivered_messages={} peak_queue_depth={} peak_microtask_depth={} peak_timer_depth={} peak_buffered_messages={} peak_pending_receives={} worker_parks={} worker_wakes={} checksum_xor={}",
        workload.label(),
        scale,
        summary.avg_ms,
        summary.best_ms,
        summary.p95_ms,
        workload.units_label(),
        summary.throughput_per_s,
        summary.speedup,
        summary.efficiency,
        summary.stats.accepted_tasks,
        summary.stats.accepted_mailbox_receives,
        summary.stats.accepted_microtasks,
        summary.stats.accepted_timers,
        summary.stats.sent_messages,
        summary.stats.delivered_messages,
        summary.peak_queue_depth,
        summary.peak_microtask_depth,
        summary.peak_timer_depth,
        summary.peak_buffered_messages,
        summary.peak_pending_receives,
        summary.worker_parks,
        summary.worker_wakes,
        summary.checksum_xor
    );
}

fn summary_metrics(workload: Workload, scale: usize, summary: &Summary) -> Vec<BenchmarkMetric> {
    let scale = scale.to_string();
    let base_labels = [("workload", workload.label().to_string()), ("scale", scale)];

    let labeled = |metric: BenchmarkMetric| {
        base_labels.iter().fold(metric, |metric, (key, value)| {
            metric.with_label(*key, value.clone())
        })
    };

    vec![
        labeled(
            BenchmarkMetric::new(
                format!("throughput_{}_per_s", workload.units_label()),
                summary.throughput_per_s,
                format!("{}/s", workload.units_label()),
                BenchmarkMetricGoal::HigherIsBetter,
            )
            .tracked(),
        ),
        labeled(
            BenchmarkMetric::new(
                "efficiency",
                summary.efficiency,
                "ratio",
                BenchmarkMetricGoal::HigherIsBetter,
            )
            .tracked(),
        ),
        labeled(BenchmarkMetric::new(
            "speedup",
            summary.speedup,
            "ratio",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "p95_ms",
            summary.p95_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "avg_ms",
            summary.avg_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "peak_queue_depth",
            summary.peak_queue_depth as f64,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "peak_microtask_depth",
            summary.peak_microtask_depth as f64,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "peak_timer_depth",
            summary.peak_timer_depth as f64,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "peak_buffered_messages",
            summary.peak_buffered_messages as f64,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "peak_pending_receives",
            summary.peak_pending_receives as f64,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "worker_parks",
            summary.worker_parks as f64,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "worker_wakes",
            summary.worker_wakes as f64,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labeled(BenchmarkMetric::new(
            "checksum_xor",
            summary.checksum_xor as f64,
            "xor",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
    ]
}

fn payload_for(producer_id: usize, message_index: usize, payload_words: usize) -> Vec<usize> {
    let base = producer_id
        .wrapping_mul(65_537)
        .wrapping_add(message_index.wrapping_mul(257));
    (0..payload_words)
        .map(|offset| base.wrapping_add(offset))
        .collect()
}

fn partition_work(total: usize, partitions: usize, index: usize) -> usize {
    let base = total / partitions;
    let remainder = total % partitions;
    if index < remainder { base + 1 } else { base }
}

fn task_seed(scale: usize, lane: usize, index: usize) -> u64 {
    ((scale as u64) << 48) ^ ((lane as u64) << 24) ^ index as u64
}

fn cpu_mix(mut value: u64, iterations: usize) -> u64 {
    for round in 0..iterations {
        value ^= (round as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        value = value.rotate_left(13);
        value = value.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    }
    value
}

fn workload_name(workload: Workload) -> &'static str {
    workload.label()
}

#[cfg(test)]
mod tests {
    use super::{Workload, default_scales, parse_scale_list, parse_workloads};

    #[test]
    fn default_scales_include_one_and_available_parallelism() {
        assert_eq!(default_scales(1), vec![1]);
        assert_eq!(default_scales(6), vec![1, 2, 4, 6]);
    }

    #[test]
    fn parse_scale_list_sorts_and_deduplicates() {
        assert_eq!(parse_scale_list("4,2,4,1").unwrap(), vec![1, 2, 4]);
    }

    #[test]
    fn parse_workloads_recognizes_all_labels() {
        assert_eq!(
            parse_workloads("mailbox-pipeline,fanout-cpu,event-loop-mix").unwrap(),
            vec![
                Workload::MailboxPipeline,
                Workload::FanoutCpu,
                Workload::EventLoopMix
            ]
        );
    }
}
