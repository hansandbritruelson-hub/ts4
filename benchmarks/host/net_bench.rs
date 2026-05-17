use std::env;
use std::thread;
use std::time::{Duration, Instant};

use ts4::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};
use ts4::runtime::host_net::{
    HostNetRuntime, HostNetRuntimeTelemetrySnapshot, HostNetTask, HostTcpAcceptedConnection,
    HostTcpListenerHandle, HostTcpStreamHandle,
};
use ts4::runtime::vthread::{ShutdownRequest, VThread};

const TASK_TIMEOUT: Duration = Duration::from_secs(30);
const MEBIBYTE: f64 = 1024.0 * 1024.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    ConnectionFanout,
    StreamThroughput,
}

impl Workload {
    const ALL: [Self; 2] = [Self::ConnectionFanout, Self::StreamThroughput];

    fn label(self) -> &'static str {
        match self {
            Self::ConnectionFanout => "connection-fanout",
            Self::StreamThroughput => "stream-throughput",
        }
    }

    fn units_label(self) -> &'static str {
        match self {
            Self::ConnectionFanout => "connections/s",
            Self::StreamThroughput => "MiB/s",
        }
    }
}

#[derive(Clone, Debug)]
struct Config {
    workloads: Vec<Workload>,
    connections: Vec<usize>,
    workers: usize,
    messages_per_connection: usize,
    payload_bytes: usize,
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
            connections: default_connection_counts(available),
            workers: available.clamp(2, 8),
            messages_per_connection: 8,
            payload_bytes: 64 * 1024,
            warmup_runs: 1,
            measured_runs: 3,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    elapsed: Duration,
    logical_units: usize,
    combined_readiness_waits: u64,
    peak_queue_depth: usize,
    peak_in_flight_operations: usize,
    client_bytes_written: u64,
    server_bytes_read: u64,
}

#[derive(Clone, Copy, Debug)]
struct Summary {
    avg_ms: f64,
    best_ms: f64,
    p95_ms: f64,
    rate_per_s: f64,
    avg_readiness_waits: f64,
    max_readiness_waits: u64,
    peak_queue_depth: usize,
    peak_in_flight_operations: usize,
    avg_client_bytes_written_mib: f64,
    avg_server_bytes_read_mib: f64,
}

fn main() -> Result<(), String> {
    let config = parse_config(env::args().skip(1).collect())?;

    println!(
        "host-net-bench workloads={} connections={} workers={} messages_per_connection={} payload_bytes={} warmup_runs={} measured_runs={}",
        format_workloads(&config.workloads),
        format_connections(&config.connections),
        config.workers,
        config.messages_per_connection,
        config.payload_bytes,
        config.warmup_runs,
        config.measured_runs
    );

    let mut metrics = Vec::new();
    for workload in &config.workloads {
        for &connections in &config.connections {
            let samples = run_workload(*workload, connections, &config)?;
            let summary = summarize_samples(&samples);
            print_summary(*workload, connections, &config, &summary);
            metrics.extend(summary_metrics(*workload, connections, &summary));
        }
    }

    BenchmarkReport::new(
        "host-net",
        "high-connection-count connection churn and steady-state stream throughput over HostNetRuntime",
        metrics,
    )
    .with_config("workloads", format_workloads(&config.workloads))
    .with_config("connections", format_connections(&config.connections))
    .with_config("workers", config.workers.to_string())
    .with_config(
        "messages_per_connection",
        config.messages_per_connection.to_string(),
    )
    .with_config("payload_bytes", config.payload_bytes.to_string())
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
                    "usage: cargo run --quiet --bin host-net-bench -- [--workloads connection-fanout,stream-throughput] [--connections 32,128] [--workers N] [--messages-per-connection N] [--payload-bytes N] [--warmup-runs N] [--measured-runs N]".to_string(),
                );
            }
            "--workloads" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.workloads = parse_workloads(value)?;
            }
            "--connections" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.connections = parse_connection_list(value)?;
            }
            "--workers" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.workers = parse_positive_usize(flag, value)?;
            }
            "--messages-per-connection" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.messages_per_connection = parse_positive_usize(flag, value)?;
            }
            "--payload-bytes" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.payload_bytes = parse_positive_usize(flag, value)?;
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
    if config.connections.is_empty() {
        return Err("at least one connection count must be selected".to_string());
    }

    Ok(config)
}

fn parse_workloads(value: &str) -> Result<Vec<Workload>, String> {
    let mut workloads = Vec::new();
    for raw in value.split(',') {
        let workload = match raw.trim() {
            "" => continue,
            "connection-fanout" => Workload::ConnectionFanout,
            "stream-throughput" => Workload::StreamThroughput,
            other => return Err(format!("unsupported workload {other:?}")),
        };
        if !workloads.contains(&workload) {
            workloads.push(workload);
        }
    }
    Ok(workloads)
}

fn parse_connection_list(value: &str) -> Result<Vec<usize>, String> {
    let mut connections = Vec::new();
    for raw in value.split(',') {
        let count = parse_positive_usize("--connections", raw.trim())?;
        if !connections.contains(&count) {
            connections.push(count);
        }
    }
    Ok(connections)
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

fn default_connection_counts(available: usize) -> Vec<usize> {
    let base = available.clamp(4, 16);
    let mut counts = vec![base * 4, base * 16];
    counts.sort_unstable();
    counts.dedup();
    counts
}

fn format_workloads(workloads: &[Workload]) -> String {
    workloads
        .iter()
        .map(|workload| workload.label())
        .collect::<Vec<_>>()
        .join(",")
}

fn format_connections(connections: &[usize]) -> String {
    connections
        .iter()
        .map(|count| count.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn run_workload(
    workload: Workload,
    connections: usize,
    config: &Config,
) -> Result<Vec<Sample>, String> {
    for _ in 0..config.warmup_runs {
        let _ = run_sample(workload, connections, config)?;
    }

    let mut samples = Vec::with_capacity(config.measured_runs);
    for _ in 0..config.measured_runs {
        samples.push(run_sample(workload, connections, config)?);
    }
    Ok(samples)
}

fn run_sample(workload: Workload, connections: usize, config: &Config) -> Result<Sample, String> {
    match workload {
        Workload::ConnectionFanout => run_connection_fanout_sample(connections, config),
        Workload::StreamThroughput => run_stream_throughput_sample(connections, config),
    }
}

fn run_connection_fanout_sample(connections: usize, config: &Config) -> Result<Sample, String> {
    let client_runtime = HostNetRuntime::with_worker_count(config.workers)
        .map_err(|error| format!("failed to create client host-net runtime: {error}"))?;
    let server_runtime = HostNetRuntime::with_worker_count(config.workers)
        .map_err(|error| format!("failed to create server host-net runtime: {error}"))?;
    let client_owner = VThread::with_name(Some("host-net-bench-client".to_string()));
    let server_owner = VThread::with_name(Some("host-net-bench-server".to_string()));

    let listener = join_task(
        server_runtime
            .bind_tcp_listener(&server_owner, "127.0.0.1:0")
            .map_err(|error| format!("failed to submit listener bind: {error}"))?,
        "listener bind",
    )?;

    let start = Instant::now();
    let (client_streams, server_streams) = establish_connections(
        &server_runtime,
        &server_owner,
        &client_runtime,
        &client_owner,
        &listener,
        connections,
    )?;
    close_streams(&client_runtime, &client_owner, &client_streams, "client")?;
    close_streams(&server_runtime, &server_owner, &server_streams, "server")?;
    close_listener(&server_runtime, &server_owner, &listener)?;
    let elapsed = start.elapsed();

    let sample = sample_from_telemetry(
        elapsed,
        connections,
        client_runtime.telemetry_snapshot(),
        server_runtime.telemetry_snapshot(),
    );
    shutdown_vthread(&client_owner);
    shutdown_vthread(&server_owner);
    Ok(sample)
}

fn run_stream_throughput_sample(connections: usize, config: &Config) -> Result<Sample, String> {
    let client_runtime = HostNetRuntime::with_worker_count(config.workers)
        .map_err(|error| format!("failed to create client host-net runtime: {error}"))?;
    let server_runtime = HostNetRuntime::with_worker_count(config.workers)
        .map_err(|error| format!("failed to create server host-net runtime: {error}"))?;
    let client_owner = VThread::with_name(Some("host-net-bench-client".to_string()));
    let server_owner = VThread::with_name(Some("host-net-bench-server".to_string()));

    let listener = join_task(
        server_runtime
            .bind_tcp_listener(&server_owner, "127.0.0.1:0")
            .map_err(|error| format!("failed to submit listener bind: {error}"))?,
        "listener bind",
    )?;
    let (client_streams, server_streams) = establish_connections(
        &server_runtime,
        &server_owner,
        &client_runtime,
        &client_owner,
        &listener,
        connections,
    )?;

    let payload = build_payload(config.payload_bytes);
    let start = Instant::now();
    for round in 0..config.messages_per_connection {
        let mut write_tasks = Vec::with_capacity(client_streams.len());
        for (index, stream) in client_streams.iter().enumerate() {
            let context = format!("submit client write round {round} connection {index}");
            let task = client_runtime
                .write_tcp(&client_owner, stream.clone(), payload.clone())
                .map_err(|error| format!("{context}: {error}"))?;
            write_tasks.push((index, task));
        }

        read_exact_round(
            &server_runtime,
            &server_owner,
            &server_streams,
            &payload,
            round,
        )?;

        for (index, task) in write_tasks {
            let written = join_task(
                task,
                &format!("client write round {round} connection {index}"),
            )?;
            if written != payload.len() {
                return Err(format!(
                    "client write round {round} connection {index} wrote {written} bytes, expected {}",
                    payload.len()
                ));
            }
        }
    }
    let elapsed = start.elapsed();

    let sample = sample_from_telemetry(
        elapsed,
        connections
            .checked_mul(config.messages_per_connection)
            .and_then(|messages| messages.checked_mul(config.payload_bytes))
            .ok_or_else(|| "logical throughput byte count overflowed".to_string())?,
        client_runtime.telemetry_snapshot(),
        server_runtime.telemetry_snapshot(),
    );

    close_streams(&client_runtime, &client_owner, &client_streams, "client")?;
    close_streams(&server_runtime, &server_owner, &server_streams, "server")?;
    close_listener(&server_runtime, &server_owner, &listener)?;
    shutdown_vthread(&client_owner);
    shutdown_vthread(&server_owner);
    Ok(sample)
}

fn establish_connections(
    server_runtime: &HostNetRuntime,
    server_owner: &VThread,
    client_runtime: &HostNetRuntime,
    client_owner: &VThread,
    listener: &HostTcpListenerHandle,
    connections: usize,
) -> Result<(Vec<HostTcpStreamHandle>, Vec<HostTcpStreamHandle>), String> {
    let mut accept_tasks = Vec::with_capacity(connections);
    for index in 0..connections {
        let task = server_runtime
            .accept_tcp(server_owner, listener.clone())
            .map_err(|error| format!("failed to submit accept task {index}: {error}"))?;
        accept_tasks.push(task);
    }

    let mut connect_tasks = Vec::with_capacity(connections);
    for index in 0..connections {
        let task = client_runtime
            .connect_tcp(client_owner, listener.local_addr().to_string())
            .map_err(|error| format!("failed to submit connect task {index}: {error}"))?;
        connect_tasks.push(task);
    }

    let mut client_streams = Vec::with_capacity(connections);
    for (index, task) in connect_tasks.into_iter().enumerate() {
        client_streams.push(join_task(task, &format!("connect task {index}"))?);
    }

    let mut server_streams = Vec::with_capacity(connections);
    for (index, task) in accept_tasks.into_iter().enumerate() {
        let accepted: HostTcpAcceptedConnection = join_task(task, &format!("accept task {index}"))?;
        server_streams.push(accepted.stream);
    }

    Ok((client_streams, server_streams))
}

fn read_exact_round(
    server_runtime: &HostNetRuntime,
    server_owner: &VThread,
    server_streams: &[HostTcpStreamHandle],
    payload: &[u8],
    round: usize,
) -> Result<(), String> {
    let mut offsets = vec![0usize; server_streams.len()];
    while offsets.iter().any(|offset| *offset < payload.len()) {
        let mut read_tasks = Vec::new();
        for (index, stream) in server_streams.iter().enumerate() {
            let remaining = payload.len() - offsets[index];
            if remaining == 0 {
                continue;
            }
            let task = server_runtime
                .read_tcp(server_owner, stream.clone(), remaining)
                .map_err(|error| {
                    format!(
                        "failed to submit server read round {round} connection {index}: {error}"
                    )
                })?;
            read_tasks.push((index, task));
        }

        for (index, task) in read_tasks {
            let bytes = join_task(
                task,
                &format!("server read round {round} connection {index}"),
            )?;
            if bytes.is_empty() {
                return Err(format!(
                    "server read round {round} connection {index} reached EOF before receiving {} bytes",
                    payload.len()
                ));
            }
            let start = offsets[index];
            let end = start.checked_add(bytes.len()).ok_or_else(|| {
                format!("server read round {round} connection {index} overflowed")
            })?;
            if end > payload.len() {
                return Err(format!(
                    "server read round {round} connection {index} received {} bytes, exceeding payload length {}",
                    end,
                    payload.len()
                ));
            }
            if bytes.as_slice() != &payload[start..end] {
                return Err(format!(
                    "server read round {round} connection {index} payload mismatch for byte range {start}..{end}"
                ));
            }
            offsets[index] = end;
        }
    }
    Ok(())
}

fn build_payload(payload_bytes: usize) -> Vec<u8> {
    (0..payload_bytes)
        .map(|index| ((index.wrapping_mul(37) + 11) & 0xff) as u8)
        .collect()
}

fn close_streams(
    runtime: &HostNetRuntime,
    owner: &VThread,
    streams: &[HostTcpStreamHandle],
    label: &str,
) -> Result<(), String> {
    let mut close_tasks = Vec::with_capacity(streams.len());
    for (index, stream) in streams.iter().enumerate() {
        let task = runtime
            .close_tcp_stream(owner, stream.clone())
            .map_err(|error| format!("failed to submit {label} close task {index}: {error}"))?;
        close_tasks.push((index, task));
    }
    for (index, task) in close_tasks {
        join_task(task, &format!("{label} close task {index}"))?;
    }
    Ok(())
}

fn close_listener(
    runtime: &HostNetRuntime,
    owner: &VThread,
    listener: &HostTcpListenerHandle,
) -> Result<(), String> {
    let task = runtime
        .close_tcp_listener(owner, listener.clone())
        .map_err(|error| format!("failed to submit listener close task: {error}"))?;
    join_task(task, "listener close")?;
    Ok(())
}

fn join_task<T>(task: HostNetTask<T>, context: &str) -> Result<T, String> {
    task.join_timeout(TASK_TIMEOUT)
        .map_err(|error| format!("{context} failed: {error}"))
}

fn sample_from_telemetry(
    elapsed: Duration,
    logical_units: usize,
    client: HostNetRuntimeTelemetrySnapshot,
    server: HostNetRuntimeTelemetrySnapshot,
) -> Sample {
    Sample {
        elapsed,
        logical_units,
        combined_readiness_waits: client.readiness_waits + server.readiness_waits,
        peak_queue_depth: client.max_queue_depth.max(server.max_queue_depth),
        peak_in_flight_operations: client
            .max_in_flight_operations
            .max(server.max_in_flight_operations),
        client_bytes_written: client.total_bytes_written,
        server_bytes_read: server.total_bytes_read,
    }
}

fn shutdown_vthread(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

fn summarize_samples(samples: &[Sample]) -> Summary {
    let mut elapsed_ms = samples
        .iter()
        .map(|sample| sample.elapsed.as_secs_f64() * 1_000.0)
        .collect::<Vec<_>>();
    elapsed_ms.sort_by(f64::total_cmp);

    let avg_ms = elapsed_ms.iter().sum::<f64>() / elapsed_ms.len() as f64;
    let best_ms = elapsed_ms[0];
    let p95_ms = percentile(&elapsed_ms, 0.95);
    let rate_per_s = samples
        .iter()
        .map(|sample| sample.logical_units as f64 / sample.elapsed.as_secs_f64())
        .sum::<f64>()
        / samples.len() as f64;
    let avg_readiness_waits = samples
        .iter()
        .map(|sample| sample.combined_readiness_waits as f64)
        .sum::<f64>()
        / samples.len() as f64;
    let max_readiness_waits = samples
        .iter()
        .map(|sample| sample.combined_readiness_waits)
        .max()
        .unwrap_or(0);
    let peak_queue_depth = samples
        .iter()
        .map(|sample| sample.peak_queue_depth)
        .max()
        .unwrap_or(0);
    let peak_in_flight_operations = samples
        .iter()
        .map(|sample| sample.peak_in_flight_operations)
        .max()
        .unwrap_or(0);
    let avg_client_bytes_written_mib = samples
        .iter()
        .map(|sample| sample.client_bytes_written as f64 / MEBIBYTE)
        .sum::<f64>()
        / samples.len() as f64;
    let avg_server_bytes_read_mib = samples
        .iter()
        .map(|sample| sample.server_bytes_read as f64 / MEBIBYTE)
        .sum::<f64>()
        / samples.len() as f64;

    Summary {
        avg_ms,
        best_ms,
        p95_ms,
        rate_per_s,
        avg_readiness_waits,
        max_readiness_waits,
        peak_queue_depth,
        peak_in_flight_operations,
        avg_client_bytes_written_mib,
        avg_server_bytes_read_mib,
    }
}

fn percentile(sorted_values: &[f64], percentile: f64) -> f64 {
    if sorted_values.is_empty() {
        return 0.0;
    }
    let index = ((sorted_values.len() - 1) as f64 * percentile).ceil() as usize;
    sorted_values[index.min(sorted_values.len() - 1)]
}

fn print_summary(workload: Workload, connections: usize, config: &Config, summary: &Summary) {
    match workload {
        Workload::ConnectionFanout => println!(
            "{} connections={} avg={:.2}ms best={:.2}ms p95={:.2}ms rate={:.2} {} avg_readiness_waits={:.1} peak_queue_depth={} peak_in_flight={}",
            workload.label(),
            connections,
            summary.avg_ms,
            summary.best_ms,
            summary.p95_ms,
            summary.rate_per_s,
            workload.units_label(),
            summary.avg_readiness_waits,
            summary.peak_queue_depth,
            summary.peak_in_flight_operations
        ),
        Workload::StreamThroughput => println!(
            "{} connections={} payload_bytes={} messages_per_connection={} avg={:.2}ms best={:.2}ms p95={:.2}ms throughput={:.2} {} avg_readiness_waits={:.1} peak_queue_depth={} peak_in_flight={} avg_client_written={:.2}MiB avg_server_read={:.2}MiB",
            workload.label(),
            connections,
            config.payload_bytes,
            config.messages_per_connection,
            summary.avg_ms,
            summary.best_ms,
            summary.p95_ms,
            summary.rate_per_s / MEBIBYTE,
            workload.units_label(),
            summary.avg_readiness_waits,
            summary.peak_queue_depth,
            summary.peak_in_flight_operations,
            summary.avg_client_bytes_written_mib,
            summary.avg_server_bytes_read_mib
        ),
    }
}

fn summary_metrics(
    workload: Workload,
    connections: usize,
    summary: &Summary,
) -> Vec<BenchmarkMetric> {
    let label = |metric: BenchmarkMetric| {
        metric
            .with_label("workload", workload.label())
            .with_label("connections", connections.to_string())
    };

    let mut metrics = vec![
        label(
            BenchmarkMetric::new(
                "avg-latency-ms",
                summary.avg_ms,
                "ms",
                BenchmarkMetricGoal::LowerIsBetter,
            )
            .tracked(),
        ),
        label(
            BenchmarkMetric::new(
                "p95-latency-ms",
                summary.p95_ms,
                "ms",
                BenchmarkMetricGoal::LowerIsBetter,
            )
            .tracked(),
        ),
        label(BenchmarkMetric::new(
            "avg-readiness-waits",
            summary.avg_readiness_waits,
            "waits",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        label(BenchmarkMetric::new(
            "max-readiness-waits",
            summary.max_readiness_waits as f64,
            "waits",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        label(BenchmarkMetric::new(
            "peak-queue-depth",
            summary.peak_queue_depth as f64,
            "ops",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        label(BenchmarkMetric::new(
            "peak-in-flight-operations",
            summary.peak_in_flight_operations as f64,
            "ops",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
    ];

    match workload {
        Workload::ConnectionFanout => metrics.push(label(
            BenchmarkMetric::new(
                "connections-per-s",
                summary.rate_per_s,
                "connections/s",
                BenchmarkMetricGoal::HigherIsBetter,
            )
            .tracked(),
        )),
        Workload::StreamThroughput => {
            metrics.push(label(
                BenchmarkMetric::new(
                    "logical-throughput-mib-per-s",
                    summary.rate_per_s / MEBIBYTE,
                    "MiB/s",
                    BenchmarkMetricGoal::HigherIsBetter,
                )
                .tracked(),
            ));
            metrics.push(label(BenchmarkMetric::new(
                "avg-client-written-mib",
                summary.avg_client_bytes_written_mib,
                "MiB",
                BenchmarkMetricGoal::HigherIsBetter,
            )));
            metrics.push(label(BenchmarkMetric::new(
                "avg-server-read-mib",
                summary.avg_server_bytes_read_mib,
                "MiB",
                BenchmarkMetricGoal::HigherIsBetter,
            )));
        }
    }

    metrics
}
