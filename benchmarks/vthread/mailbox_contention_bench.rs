use std::env;
use std::mem;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use ts4::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};
use ts4::runtime::vthread::{
    ShutdownRequest, VThread, VThreadError, VThreadImmutable, VThreadMailbox, VThreadOwned,
    VThreadOwnedTransfer, VThreadResult, VThreadShared,
};

#[derive(Clone, Copy, Debug)]
enum TransferMode {
    ImmutableCopy,
    OwnershipTransfer,
    SynchronizedHandle,
}

impl TransferMode {
    const ALL: [Self; 3] = [
        Self::ImmutableCopy,
        Self::OwnershipTransfer,
        Self::SynchronizedHandle,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::ImmutableCopy => "immutable-copy",
            Self::OwnershipTransfer => "ownership-transfer",
            Self::SynchronizedHandle => "synchronized-handle",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Config {
    senders: usize,
    messages_per_sender: usize,
    payload_words: usize,
    warmup_runs: usize,
    measured_runs: usize,
}

impl Config {
    fn total_messages(self) -> usize {
        self.senders * self.messages_per_sender
    }

    fn payload_bytes(self) -> usize {
        self.payload_words * mem::size_of::<usize>()
    }
}

impl Default for Config {
    fn default() -> Self {
        let available = thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(4);
        Self {
            senders: available.max(2).min(8),
            messages_per_sender: 2_000,
            payload_words: 32,
            warmup_runs: 1,
            measured_runs: 5,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    elapsed: Duration,
    checksum: usize,
}

#[derive(Clone, Copy, Debug)]
struct Summary {
    avg_ms: f64,
    best_ms: f64,
    p95_ms: f64,
    throughput_msgs_per_s: f64,
    throughput_mib_per_s: f64,
    checksum_xor: usize,
}

fn main() -> Result<(), String> {
    let config = parse_config(env::args().skip(1).collect())?;

    println!(
        "mailbox-contention-bench senders={} messages_per_sender={} total_messages={} payload_words={} payload_bytes={} warmup_runs={} measured_runs={}",
        config.senders,
        config.messages_per_sender,
        config.total_messages(),
        config.payload_words,
        config.payload_bytes(),
        config.warmup_runs,
        config.measured_runs
    );

    let mut metrics = Vec::new();
    for mode in TransferMode::ALL {
        let samples = run_mode(mode, config).map_err(|error| error.to_string())?;
        let summary = summarize_samples(config, &samples);
        print_summary(mode, summary);
        metrics.extend(summary_metrics(mode, summary));
    }

    BenchmarkReport::new(
        "vthread-mailbox",
        "mailbox contention across immutable-copy, ownership-transfer, and synchronized-handle paths",
        metrics,
    )
    .with_config("senders", config.senders.to_string())
    .with_config(
        "messages_per_sender",
        config.messages_per_sender.to_string(),
    )
    .with_config("payload_words", config.payload_words.to_string())
    .with_config("payload_bytes", config.payload_bytes().to_string())
    .with_config("warmup_runs", config.warmup_runs.to_string())
    .with_config("measured_runs", config.measured_runs.to_string())
    .maybe_write_json()?;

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
                    "usage: cargo run --quiet --bin mailbox-contention-bench -- [--senders N] [--messages-per-sender N] [--payload-words N] [--warmup-runs N] [--measured-runs N]".to_string(),
                )
            }
            "--senders" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.senders = parse_positive_usize(flag, value)?;
            }
            "--messages-per-sender" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.messages_per_sender = parse_positive_usize(flag, value)?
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
                config.measured_runs = parse_positive_usize(flag, value)?
            }
            _ => return Err(format!("unrecognized argument: {flag}")),
        }
        index += if flag == "--help" { 1 } else { 2 };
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

fn run_mode(mode: TransferMode, config: Config) -> VThreadResult<Vec<Sample>> {
    for _ in 0..config.warmup_runs {
        let _ = run_sample(mode, config)?;
    }

    let mut samples = Vec::with_capacity(config.measured_runs);
    for _ in 0..config.measured_runs {
        samples.push(run_sample(mode, config)?);
    }
    Ok(samples)
}

fn run_sample(mode: TransferMode, config: Config) -> VThreadResult<Sample> {
    match mode {
        TransferMode::ImmutableCopy => run_immutable_copy_sample(config),
        TransferMode::OwnershipTransfer => run_ownership_transfer_sample(config),
        TransferMode::SynchronizedHandle => run_synchronized_handle_sample(config),
    }
}

fn run_immutable_copy_sample(config: Config) -> VThreadResult<Sample> {
    let receiver = VThread::with_name(Some("mailbox-bench-immutable".to_string()));
    let mailbox = Arc::new(VThreadMailbox::<VThreadImmutable<Vec<usize>>>::new(
        receiver.clone(),
    ));
    let checksum = Arc::new(AtomicUsize::new(0));
    let mut receives = Vec::with_capacity(config.total_messages());
    for _ in 0..config.total_messages() {
        let checksum = checksum.clone();
        receives.push(mailbox.receive_map(move |payload| {
            let sum = payload.as_ref().iter().copied().sum::<usize>();
            checksum.fetch_add(sum, Ordering::Relaxed);
            Ok::<_, VThreadError>(())
        })?);
    }

    let mailbox_for_threads = mailbox.clone();
    let barrier = Arc::new(Barrier::new(config.senders + 1));
    let threads = spawn_senders(config, barrier.clone(), move |sender_id, message_index| {
        let payload = payload_for(sender_id, message_index, config.payload_words);
        mailbox_for_threads.send_immutable_copy(&payload)
    });

    let started_at = Instant::now();
    barrier.wait();
    join_sender_threads(threads)?;
    join_receive_tasks(receives)?;
    let elapsed = started_at.elapsed();
    shutdown(&receiver)?;

    Ok(Sample {
        elapsed,
        checksum: checksum.load(Ordering::Relaxed),
    })
}

fn run_ownership_transfer_sample(config: Config) -> VThreadResult<Sample> {
    let receiver = VThread::with_name(Some("mailbox-bench-owned".to_string()));
    let mailbox = Arc::new(VThreadMailbox::<VThreadOwnedTransfer<Vec<usize>>>::new(
        receiver.clone(),
    ));
    let checksum = Arc::new(AtomicUsize::new(0));
    let mut receives = Vec::with_capacity(config.total_messages());
    for _ in 0..config.total_messages() {
        let checksum = checksum.clone();
        receives.push(mailbox.receive_map(move |transfer| {
            let owned = transfer.into_owned();
            let sum = owned.with(|payload| payload.iter().copied().sum::<usize>())?;
            checksum.fetch_add(sum, Ordering::Relaxed);
            Ok::<_, VThreadError>(())
        })?);
    }

    let mailbox_for_threads = mailbox.clone();
    let barrier = Arc::new(Barrier::new(config.senders + 1));
    let threads = spawn_senders(config, barrier.clone(), move |sender_id, message_index| {
        let payload = payload_for(sender_id, message_index, config.payload_words);
        let transfer = VThreadOwned::new(payload).detach_for_transfer()?;
        mailbox_for_threads.send(transfer)
    });

    let started_at = Instant::now();
    barrier.wait();
    join_sender_threads(threads)?;
    join_receive_tasks(receives)?;
    let elapsed = started_at.elapsed();
    shutdown(&receiver)?;

    Ok(Sample {
        elapsed,
        checksum: checksum.load(Ordering::Relaxed),
    })
}

fn run_synchronized_handle_sample(config: Config) -> VThreadResult<Sample> {
    let receiver = VThread::with_name(Some("mailbox-bench-shared".to_string()));
    let mailbox = Arc::new(VThreadMailbox::<VThreadShared<Vec<usize>>>::new(
        receiver.clone(),
    ));
    let checksum = Arc::new(AtomicUsize::new(0));
    let mut receives = Vec::with_capacity(config.total_messages());
    for _ in 0..config.total_messages() {
        let checksum = checksum.clone();
        receives.push(mailbox.receive_map(move |shared| {
            let guard = shared.lock();
            let sum = guard.iter().copied().sum::<usize>();
            checksum.fetch_add(sum, Ordering::Relaxed);
            Ok::<_, VThreadError>(())
        })?);
    }

    let mailbox_for_threads = mailbox.clone();
    let barrier = Arc::new(Barrier::new(config.senders + 1));
    let threads = spawn_senders(config, barrier.clone(), move |sender_id, message_index| {
        let payload = payload_for(sender_id, message_index, config.payload_words);
        mailbox_for_threads.send(VThreadShared::new(payload))
    });

    let started_at = Instant::now();
    barrier.wait();
    join_sender_threads(threads)?;
    join_receive_tasks(receives)?;
    let elapsed = started_at.elapsed();
    shutdown(&receiver)?;

    Ok(Sample {
        elapsed,
        checksum: checksum.load(Ordering::Relaxed),
    })
}

fn spawn_senders<F>(
    config: Config,
    barrier: Arc<Barrier>,
    send: F,
) -> Vec<thread::JoinHandle<VThreadResult<()>>>
where
    F: Fn(usize, usize) -> VThreadResult<()> + Send + Sync + 'static,
{
    let send = Arc::new(send);
    (0..config.senders)
        .map(|sender_id| {
            let barrier = barrier.clone();
            let send = send.clone();
            thread::spawn(move || {
                barrier.wait();
                for message_index in 0..config.messages_per_sender {
                    send(sender_id, message_index)?;
                }
                Ok(())
            })
        })
        .collect()
}

fn join_sender_threads(threads: Vec<thread::JoinHandle<VThreadResult<()>>>) -> VThreadResult<()> {
    for thread in threads {
        thread
            .join()
            .map_err(|_| VThreadError::rejected("mailbox benchmark sender thread panicked"))??;
    }
    Ok(())
}

fn join_receive_tasks(tasks: Vec<ts4::runtime::vthread::VThreadTask<()>>) -> VThreadResult<()> {
    for task in tasks {
        task.join()?;
    }
    Ok(())
}

fn payload_for(sender_id: usize, message_index: usize, payload_words: usize) -> Vec<usize> {
    let base = sender_id
        .wrapping_mul(65_537)
        .wrapping_add(message_index.wrapping_mul(257));
    (0..payload_words)
        .map(|offset| base.wrapping_add(offset))
        .collect()
}

fn shutdown(vthread: &VThread) -> VThreadResult<()> {
    vthread.shutdown(ShutdownRequest::drain()).wait();
    Ok(())
}

fn summarize_samples(config: Config, samples: &[Sample]) -> Summary {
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
    let avg_throughput = config.total_messages() as f64 / avg_seconds;
    let avg_mib_per_second =
        (config.total_messages() * config.payload_bytes()) as f64 / avg_seconds / (1024.0 * 1024.0);
    let checksum = samples
        .iter()
        .fold(0usize, |accumulator, sample| accumulator ^ sample.checksum);
    let best = elapsed.first().copied().unwrap_or_default();
    let p95 = elapsed[((elapsed.len() - 1) * 95) / 100];

    Summary {
        avg_ms: avg_seconds * 1_000.0,
        best_ms: best.as_secs_f64() * 1_000.0,
        p95_ms: p95.as_secs_f64() * 1_000.0,
        throughput_msgs_per_s: avg_throughput,
        throughput_mib_per_s: avg_mib_per_second,
        checksum_xor: checksum,
    }
}

fn print_summary(mode: TransferMode, summary: Summary) {
    println!(
        "mode={} avg_ms={:.3} best_ms={:.3} p95_ms={:.3} throughput_msgs_per_s={:.0} throughput_mib_per_s={:.2} checksum_xor={}",
        mode.label(),
        summary.avg_ms,
        summary.best_ms,
        summary.p95_ms,
        summary.throughput_msgs_per_s,
        summary.throughput_mib_per_s,
        summary.checksum_xor
    );
}

fn summary_metrics(mode: TransferMode, summary: Summary) -> Vec<BenchmarkMetric> {
    vec![
        BenchmarkMetric::new(
            "throughput_msgs_per_s",
            summary.throughput_msgs_per_s,
            "messages/s",
            BenchmarkMetricGoal::HigherIsBetter,
        )
        .tracked()
        .with_label("mode", mode.label()),
        BenchmarkMetric::new(
            "p95_ms",
            summary.p95_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )
        .tracked()
        .with_label("mode", mode.label()),
        BenchmarkMetric::new(
            "avg_ms",
            summary.avg_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )
        .with_label("mode", mode.label()),
        BenchmarkMetric::new(
            "best_ms",
            summary.best_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )
        .with_label("mode", mode.label()),
        BenchmarkMetric::new(
            "throughput_mib_per_s",
            summary.throughput_mib_per_s,
            "MiB/s",
            BenchmarkMetricGoal::HigherIsBetter,
        )
        .with_label("mode", mode.label()),
        BenchmarkMetric::new(
            "checksum_xor",
            summary.checksum_xor as f64,
            "xor",
            BenchmarkMetricGoal::HigherIsBetter,
        )
        .with_label("mode", mode.label()),
    ]
}
