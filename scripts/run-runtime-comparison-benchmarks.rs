use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use ts4::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};

const REPEAT_COUNT: usize = 3;

struct Scenario {
    id: &'static str,
    description: &'static str,
    ts4_fixture: &'static str,
    js_fixture: &'static str,
}

struct RuntimeSpec {
    name: &'static str,
    program: PathBuf,
    kind: RuntimeKind,
}

#[derive(Clone, Copy)]
enum RuntimeKind {
    Ts4,
    External,
}

struct RunOutcome {
    median_ms: f64,
    samples_ms: Vec<f64>,
    checksum: String,
}

fn main() -> ExitCode {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ts4_path = match build_ts4(&manifest_dir) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("failed to build ts4 before benchmarking: {error}");
            return ExitCode::from(1);
        }
    };

    let mut runtimes = vec![RuntimeSpec {
        name: "ts4",
        program: ts4_path,
        kind: RuntimeKind::Ts4,
    }];
    for runtime in ["node", "bun"] {
        if runtime_available(runtime, &manifest_dir) {
            runtimes.push(RuntimeSpec {
                name: runtime,
                program: PathBuf::from(runtime),
                kind: RuntimeKind::External,
            });
        } else {
            eprintln!("skipping {runtime}: executable not found on PATH");
        }
    }

    let scenarios = [
        Scenario {
            id: "parallel-math",
            description: "Parallel numeric workload",
            ts4_fixture: "benchmarks/runtime_compare/ts4_parallel_math.ts",
            js_fixture: "benchmarks/runtime_compare/node_parallel_math.mjs",
        },
        Scenario {
            id: "path-ops",
            description: "Typed path operations",
            ts4_fixture: "benchmarks/runtime_compare/ts4_path_ops.ts",
            js_fixture: "benchmarks/runtime_compare/node_path_ops.mjs",
        },
    ];

    let mut metrics = Vec::new();
    let mut failed = false;

    for scenario in scenarios {
        println!("\n{}", scenario.description);
        let mut results = Vec::new();
        for runtime in &runtimes {
            match run_scenario(runtime, &scenario, &manifest_dir) {
                Ok(outcome) => {
                    println!(
                        "  {:>4}: {:>8.2} ms  samples={:?}  checksum={}",
                        runtime.name, outcome.median_ms, outcome.samples_ms, outcome.checksum
                    );
                    metrics.push(
                        BenchmarkMetric::new(
                            format!("{}.{}.duration", scenario.id, runtime.name),
                            outcome.median_ms,
                            "ms",
                            BenchmarkMetricGoal::LowerIsBetter,
                        )
                        .tracked()
                        .with_label("scenario", scenario.id)
                        .with_label("runtime", runtime.name),
                    );
                    results.push((runtime.name, outcome));
                }
                Err(error) => {
                    failed = true;
                    eprintln!("  {:>4}: failed - {error}", runtime.name);
                }
            }
        }

        if let Some((first_runtime, first)) = results.first() {
            let mismatch = results
                .iter()
                .find(|(runtime, outcome)| *runtime != *first_runtime && outcome.checksum != first.checksum);
            if let Some((runtime, outcome)) = mismatch {
                failed = true;
                eprintln!(
                    "  checksum mismatch for {}: {} produced {}, expected {}",
                    runtime, scenario.id, outcome.checksum, first.checksum
                );
                continue;
            }
        }

        let Some((_, ts4)) = results.iter().find(|(runtime, _)| *runtime == "ts4") else {
            continue;
        };
        for (runtime, outcome) in results.iter().filter(|(runtime, _)| *runtime != "ts4") {
            let speedup = outcome.median_ms / ts4.median_ms;
            println!("  ts4 speedup vs {:>4}: {:.2}x", runtime, speedup);
            metrics.push(
                BenchmarkMetric::new(
                    format!("{}.ts4_speedup_vs_{}", scenario.id, runtime),
                    speedup,
                    "x",
                    BenchmarkMetricGoal::HigherIsBetter,
                )
                .tracked()
                .with_label("scenario", scenario.id)
                .with_label("baseline", runtime.to_string()),
            );
        }
    }

    let report = BenchmarkReport::new(
        "runtime-comparison",
        "Compare ts4 against Node and Bun on parallel math and path workloads.",
        metrics,
    )
    .with_config("repeat_count", REPEAT_COUNT.to_string());
    match report.maybe_write_json() {
        Ok(Some(path)) => println!("\nWrote benchmark report to {}", path.display()),
        Ok(None) => {}
        Err(error) => {
            failed = true;
            eprintln!("failed to write benchmark report: {error}");
        }
    }

    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn build_ts4(manifest_dir: &Path) -> Result<PathBuf, String> {
    let status = Command::new("cargo")
        .current_dir(manifest_dir)
        .args(["build", "--quiet", "--bin", "ts4"])
        .status()
        .map_err(|error| format!("failed to start cargo build: {error}"))?;
    if !status.success() {
        return Err(format!("cargo build exited with status {status}"));
    }
    Ok(manifest_dir.join("target/debug/ts4"))
}

fn runtime_available(program: &str, manifest_dir: &Path) -> bool {
    Command::new(program)
        .current_dir(manifest_dir)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn run_scenario(
    runtime: &RuntimeSpec,
    scenario: &Scenario,
    manifest_dir: &Path,
) -> Result<RunOutcome, String> {
    let fixture = match runtime.kind {
        RuntimeKind::Ts4 => scenario.ts4_fixture,
        RuntimeKind::External => scenario.js_fixture,
    };
    let mut samples = Vec::with_capacity(REPEAT_COUNT);
    let mut checksum = None;
    for _ in 0..REPEAT_COUNT {
        let (sample_ms, sample_checksum) = run_once(runtime, fixture, manifest_dir)?;
        if let Some(existing) = &checksum {
            if existing != &sample_checksum {
                return Err(format!(
                    "{} produced inconsistent checksums across repeats: {} vs {}",
                    runtime.name, existing, sample_checksum
                ));
            }
        } else {
            checksum = Some(sample_checksum);
        }
        samples.push(sample_ms);
    }
    samples.sort_by(|lhs, rhs| lhs.partial_cmp(rhs).unwrap_or(Ordering::Equal));
    Ok(RunOutcome {
        median_ms: samples[samples.len() / 2],
        samples_ms: samples,
        checksum: checksum.expect("benchmark repeats should produce at least one checksum"),
    })
}

fn run_once(
    runtime: &RuntimeSpec,
    fixture: &str,
    manifest_dir: &Path,
) -> Result<(f64, String), String> {
    let mut command = Command::new(&runtime.program);
    command.current_dir(manifest_dir);
    match runtime.kind {
        RuntimeKind::Ts4 => {
            command.arg("run").arg(fixture);
        }
        RuntimeKind::External => {
            command.arg(fixture);
        }
    }

    let started = Instant::now();
    let output = command
        .output()
        .map_err(|error| format!("failed to launch {}: {error}", runtime.name))?;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{} exited with status {}\nstdout:\n{}\nstderr:\n{}",
            runtime.name, output.status, stdout, stderr
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|error| format!("{} emitted non-UTF-8 stdout: {error}", runtime.name))?;
    let checksum = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .ok_or_else(|| format!("{} did not print a checksum", runtime.name))?;
    Ok((elapsed_ms, checksum))
}