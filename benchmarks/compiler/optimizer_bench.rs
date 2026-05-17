use std::collections::BTreeMap;
use std::env;
use std::time::{Duration, Instant};

use ts4::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};
use ts4::compiler::{
    AllocationBehavior, AllocationFamily, AllocationSiteId, BlockId, CallAbi, CallTarget,
    CallableMetadataId, EffectBundle, EnvironmentContract, FieldId, HeapEdgeKind, I32BinaryOp,
    KnownCallTarget, MemoryLocation, MirBlock, MirEscapeAnalysisSummary,
    MirExternalCallTargetEvidence, MirFunction, MirInliningConfig, MirInstruction,
    MirInstructionKind, MirOptimizationResult, MirOptimizationSummary, MirTerminator,
    MirTerminatorKind, SafepointBehavior, ValueId, ValueRefinement, WriteBarrierPlan,
    lower_frontend_function_to_hir, lower_hir_to_mir, optimize_mir,
    optimize_mir_with_call_target_evidence, optimize_mir_with_managed_inlining,
};
use ts4::frontend::{
    BoundSource, CheckedCallTargetEvidenceKind, CheckedSource, FileId, JsxMode, ParseGoal,
    ParseOptions, ParsedSource, SourceText, SymbolId, bind_parsed_source, check_parsed_source,
    lower_checked_call_target_evidence, parse_source,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    LocalFolding,
    InlineLinear,
    InlineBranchJoin,
    GuardRefinement,
    BoundsCheck,
    EscapePropagation,
    FrontendProjectInline,
    FrontendProjectBounds,
}

impl Workload {
    const ALL: [Self; 8] = [
        Self::LocalFolding,
        Self::InlineLinear,
        Self::InlineBranchJoin,
        Self::GuardRefinement,
        Self::BoundsCheck,
        Self::EscapePropagation,
        Self::FrontendProjectInline,
        Self::FrontendProjectBounds,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::LocalFolding => "local-folding",
            Self::InlineLinear => "inline-linear",
            Self::InlineBranchJoin => "inline-branch-join",
            Self::GuardRefinement => "guard-refinement",
            Self::BoundsCheck => "bounds-check",
            Self::EscapePropagation => "escape-propagation",
            Self::FrontendProjectInline => "frontend-project-inline",
            Self::FrontendProjectBounds => "frontend-project-bounds",
        }
    }
}

#[derive(Clone, Debug)]
struct Config {
    workloads: Vec<Workload>,
    scales: Vec<usize>,
    warmup_runs: usize,
    measured_runs: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            workloads: Workload::ALL.to_vec(),
            scales: vec![128, 512, 2048],
            warmup_runs: 1,
            measured_runs: 3,
        }
    }
}

enum WorkloadInput {
    Local(MirFunction),
    Inline {
        caller: MirFunction,
        managed_functions: BTreeMap<u32, MirFunction>,
    },
    InlineWithEvidence {
        caller: MirFunction,
        managed_functions: BTreeMap<u32, MirFunction>,
        external_call_targets: MirExternalCallTargetEvidence,
    },
}

struct PreparedSample {
    inputs: Vec<WorkloadInput>,
    blocks_before: usize,
    instructions_before: usize,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    elapsed: Duration,
    units: usize,
    blocks_before: usize,
    instructions_before: usize,
    blocks_after: usize,
    instructions_after: usize,
    summary: MirOptimizationSummary,
    escape_summary: MirEscapeAnalysisSummary,
    checksum: u64,
}

#[derive(Clone, Copy, Debug)]
struct Summary {
    avg_ms: f64,
    best_ms: f64,
    p95_ms: f64,
    throughput_per_s: f64,
    avg_blocks_before: f64,
    avg_instructions_before: f64,
    avg_blocks_after: f64,
    avg_instructions_after: f64,
    summary_per_unit: SummaryPerUnit,
    checksum_xor: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct SummaryPerUnit {
    folded_binary_i32: f64,
    folded_constant_branches: f64,
    canonicalized_same_target_branches: f64,
    canonicalized_binary_operands: f64,
    elided_non_null_guards: f64,
    elided_type_guards: f64,
    elided_bounds_checks: f64,
    threaded_jumps: f64,
    removed_unreachable_blocks: f64,
    inline_candidates_considered: f64,
    inlined_direct_managed_calls: f64,
    skipped_inline_missing_body: f64,
    skipped_inline_environment: f64,
    skipped_inline_control_flow: f64,
    skipped_inline_effects: f64,
    skipped_inline_budget: f64,
    skipped_inline_arguments: f64,
    inserted_inline_polls: f64,
    devirtualized_managed_calls: f64,
    devirtualized_jit_entry_calls: f64,
    devirtualized_jit_callback_calls: f64,
    escape_candidates: f64,
    escaping_candidates: f64,
    non_escaping_candidates: f64,
}

fn main() -> Result<(), String> {
    let config = parse_config(env::args().skip(1).collect())?;
    let inlining_config = MirInliningConfig::default();

    println!(
        "compiler-optimizer-bench workloads={} scales={} warmup_runs={} measured_runs={} inline_max_instructions={} inline_max_arguments={}",
        format_workloads(&config.workloads),
        format_scales(&config.scales),
        config.warmup_runs,
        config.measured_runs,
        inlining_config.max_instructions,
        inlining_config.max_arguments,
    );

    let mut metrics = Vec::new();
    for workload in &config.workloads {
        for &scale in &config.scales {
            let samples = run_workload(*workload, scale, &config, inlining_config)?;
            let summary = summarize_samples(&samples);
            print_summary(*workload, scale, &summary);
            metrics.extend(summary_metrics(*workload, scale, &summary));
        }
    }

    BenchmarkReport::new(
        "compiler-optimizer",
        "Representative optimizer workloads spanning synthetic MIR kernels and frontend-emitted TS project graphs with baselineable throughput metrics",
        metrics,
    )
    .with_config("workloads", format_workloads(&config.workloads))
    .with_config("scales", format_scales(&config.scales))
    .with_config("warmup_runs", config.warmup_runs.to_string())
    .with_config("measured_runs", config.measured_runs.to_string())
    .with_config(
        "inline_max_instructions",
        inlining_config.max_instructions.to_string(),
    )
    .with_config(
        "inline_max_arguments",
        inlining_config.max_arguments.to_string(),
    )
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
                    "usage: cargo run --quiet --bin compiler-optimizer-bench -- [--workloads local-folding,inline-linear,inline-branch-join,guard-refinement,bounds-check,escape-propagation,frontend-project-inline,frontend-project-bounds] [--scales 128,512,2048] [--warmup-runs N] [--measured-runs N]".to_string(),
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
            "--warmup-runs" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                config.warmup_runs = parse_nonnegative_usize(flag, value)?;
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
    if config.scales.is_empty() {
        return Err("at least one scale must be selected".to_string());
    }

    Ok(config)
}

fn parse_workloads(value: &str) -> Result<Vec<Workload>, String> {
    let mut workloads = Vec::new();
    for raw in value.split(',') {
        let workload = match raw.trim() {
            "local-folding" => Workload::LocalFolding,
            "inline-linear" => Workload::InlineLinear,
            "inline-branch-join" => Workload::InlineBranchJoin,
            "guard-refinement" => Workload::GuardRefinement,
            "bounds-check" => Workload::BoundsCheck,
            "escape-propagation" => Workload::EscapePropagation,
            "frontend-project-inline" => Workload::FrontendProjectInline,
            "frontend-project-bounds" => Workload::FrontendProjectBounds,
            other => return Err(format!("unknown workload {other:?}")),
        };
        if !workloads.contains(&workload) {
            workloads.push(workload);
        }
    }
    Ok(workloads)
}

fn parse_scale_list(value: &str) -> Result<Vec<usize>, String> {
    let mut scales = Vec::new();
    for raw in value.split(',') {
        let parsed = parse_positive_usize("--scales", raw.trim())?;
        if !scales.contains(&parsed) {
            scales.push(parsed);
        }
    }
    Ok(scales)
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

fn parse_nonnegative_usize(flag: &str, value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|error| format!("failed to parse {flag} value {value:?} as usize: {error}"))
}

fn format_workloads(workloads: &[Workload]) -> String {
    workloads
        .iter()
        .map(|workload| workload.label())
        .collect::<Vec<_>>()
        .join(",")
}

fn format_scales(scales: &[usize]) -> String {
    scales
        .iter()
        .map(|scale| scale.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn run_workload(
    workload: Workload,
    scale: usize,
    config: &Config,
    inlining_config: MirInliningConfig,
) -> Result<Vec<Sample>, String> {
    for _ in 0..config.warmup_runs {
        let _ = run_sample(workload, scale, inlining_config)?;
    }

    let mut samples = Vec::with_capacity(config.measured_runs);
    for _ in 0..config.measured_runs {
        samples.push(run_sample(workload, scale, inlining_config)?);
    }
    Ok(samples)
}

fn run_sample(
    workload: Workload,
    scale: usize,
    inlining_config: MirInliningConfig,
) -> Result<Sample, String> {
    let prepared = prepare_sample(workload, scale)?;
    let mut summary = MirOptimizationSummary::default();
    let mut escape_summary = MirEscapeAnalysisSummary::default();
    let mut blocks_after = 0usize;
    let mut instructions_after = 0usize;
    let mut checksum = 0u64;

    let started = Instant::now();
    for input in &prepared.inputs {
        let optimized = match input {
            WorkloadInput::Local(function) => optimize_mir(function).map_err(|error| {
                format!(
                    "local optimization failed for {}: {error}",
                    workload.label()
                )
            })?,
            WorkloadInput::Inline {
                caller,
                managed_functions,
            } => optimize_mir_with_managed_inlining(caller, managed_functions, inlining_config)
                .map_err(|error| {
                    format!("managed inlining failed for {}: {error}", workload.label())
                })?,
            WorkloadInput::InlineWithEvidence {
                caller,
                managed_functions,
                external_call_targets,
            } => optimize_inline_with_external_evidence(
                caller,
                managed_functions,
                external_call_targets,
                workload,
                inlining_config,
            )?,
        };
        validate_optimized_workload(
            workload,
            &optimized.function,
            optimized.summary,
            optimized.escape_analysis.summary,
        )?;
        accumulate_summary(&mut summary, optimized.summary);
        accumulate_escape_summary(&mut escape_summary, optimized.escape_analysis.summary);
        blocks_after += optimized.function.blocks.len();
        instructions_after += count_instructions(&optimized.function);
        checksum = checksum.rotate_left(7)
            ^ workload_checksum(
                &optimized.function,
                optimized.summary,
                optimized.escape_analysis.summary,
            )
            ^ ((optimized.function.blocks.len() as u64) << 32)
            ^ count_instructions(&optimized.function) as u64;
    }
    let elapsed = started.elapsed();

    Ok(Sample {
        elapsed,
        units: prepared.inputs.len(),
        blocks_before: prepared.blocks_before,
        instructions_before: prepared.instructions_before,
        blocks_after,
        instructions_after,
        summary,
        escape_summary,
        checksum,
    })
}

fn optimize_inline_with_external_evidence(
    caller: &MirFunction,
    managed_functions: &BTreeMap<u32, MirFunction>,
    external_call_targets: &MirExternalCallTargetEvidence,
    workload: Workload,
    inlining_config: MirInliningConfig,
) -> Result<MirOptimizationResult, String> {
    let devirtualized = optimize_mir_with_call_target_evidence(caller, external_call_targets)
        .map_err(|error| {
            format!(
                "frontend call-target optimization failed for {}: {error}",
                workload.label()
            )
        })?;
    if managed_functions.is_empty() {
        return Ok(devirtualized);
    }

    let inlined = optimize_mir_with_managed_inlining(
        &devirtualized.function,
        managed_functions,
        inlining_config,
    )
    .map_err(|error| {
        format!(
            "frontend managed inlining failed for {}: {error}",
            workload.label()
        )
    })?;
    let mut summary = devirtualized.summary;
    accumulate_summary(&mut summary, inlined.summary);
    Ok(MirOptimizationResult {
        function: inlined.function,
        summary,
        escape_analysis: inlined.escape_analysis,
    })
}

fn prepare_sample(workload: Workload, scale: usize) -> Result<PreparedSample, String> {
    let mut inputs = Vec::with_capacity(scale);
    let mut blocks_before = 0usize;
    let mut instructions_before = 0usize;

    for seed in 0..scale {
        let seed_inputs = match workload {
            Workload::LocalFolding => {
                vec![WorkloadInput::Local(build_local_folding_function(seed))]
            }
            Workload::InlineLinear => {
                let (caller, managed_functions) = build_inline_linear_input(seed);
                vec![WorkloadInput::Inline {
                    caller,
                    managed_functions,
                }]
            }
            Workload::InlineBranchJoin => {
                let (caller, managed_functions) = build_inline_branch_join_input(seed);
                vec![WorkloadInput::Inline {
                    caller,
                    managed_functions,
                }]
            }
            Workload::GuardRefinement => {
                vec![WorkloadInput::Local(build_guard_refinement_function(seed))]
            }
            Workload::BoundsCheck => vec![WorkloadInput::Local(build_bounds_check_function(seed))],
            Workload::EscapePropagation => {
                vec![WorkloadInput::Local(build_escape_propagation_function(
                    seed,
                ))]
            }
            Workload::FrontendProjectInline => vec![build_frontend_project_inline_input(seed)?],
            Workload::FrontendProjectBounds => build_frontend_project_bounds_inputs(seed)?,
        };

        for input in seed_inputs {
            match &input {
                WorkloadInput::Local(function) => {
                    blocks_before += function.blocks.len();
                    instructions_before += count_instructions(function);
                }
                WorkloadInput::Inline {
                    caller,
                    managed_functions,
                }
                | WorkloadInput::InlineWithEvidence {
                    caller,
                    managed_functions,
                    ..
                } => {
                    blocks_before += caller.blocks.len();
                    instructions_before += count_instructions(caller);
                    blocks_before += managed_functions
                        .values()
                        .map(|function| function.blocks.len())
                        .sum::<usize>();
                    instructions_before += managed_functions
                        .values()
                        .map(count_instructions)
                        .sum::<usize>();
                }
            }
            inputs.push(input);
        }
    }

    Ok(PreparedSample {
        inputs,
        blocks_before,
        instructions_before,
    })
}

fn parse_checked_frontend_project(
    file_id: u32,
    text: String,
) -> Result<(SourceText, ParsedSource, BoundSource, CheckedSource), String> {
    let source = SourceText::new(FileId::new(file_id), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .map_err(|error| format!("frontend benchmark parse failed: {error:?}"))?;
    if !parsed.lex_diagnostics.is_empty() {
        return Err(format!(
            "frontend benchmark lex diagnostics: {:#?}",
            parsed.lex_diagnostics
        ));
    }
    if !parsed.parse_diagnostics.is_empty() {
        return Err(format!(
            "frontend benchmark parse diagnostics: {:#?}",
            parsed.parse_diagnostics
        ));
    }

    let bound = bind_parsed_source(&source, &parsed);
    if !bound.diagnostics.is_empty() {
        return Err(format!(
            "frontend benchmark bind diagnostics: {:#?}",
            bound.diagnostics
        ));
    }

    let checked = check_parsed_source(&source, &parsed, &bound);
    if !checked.diagnostics.is_empty() {
        return Err(format!(
            "frontend benchmark checker diagnostics: {:#?}",
            checked.diagnostics
        ));
    }
    Ok((source, parsed, bound, checked))
}

fn resolve_frontend_function_ids(
    bound: &BoundSource,
    names_and_ids: &[(&str, u32)],
) -> Result<BTreeMap<SymbolId, u32>, String> {
    let mut ids = BTreeMap::new();
    for (name, function_id) in names_and_ids {
        let symbol = bound
            .resolve_symbol(bound.root_scope, name)
            .ok_or_else(|| format!("frontend benchmark could not resolve function `{name}`"))?;
        ids.insert(symbol, *function_id);
    }
    Ok(ids)
}

fn lower_frontend_exact_local_targets(
    checked: &CheckedSource,
    call_sites: &[ts4::compiler::FrontendCallSiteLowering],
    function_ids: &BTreeMap<SymbolId, u32>,
) -> Result<MirExternalCallTargetEvidence, String> {
    let mut lowerings = Vec::with_capacity(call_sites.len());
    for call_site in call_sites {
        let evidence = checked
            .call_target_evidence_for_span(call_site.span())
            .next()
            .ok_or_else(|| "frontend benchmark missing checked call-target evidence".to_string())?;
        match &evidence.kind {
            CheckedCallTargetEvidenceKind::ExactLocalSymbol { symbol } => {
                let function_id = function_ids.get(symbol).copied().ok_or_else(|| {
                    "frontend benchmark lowered an exact-local call outside the benchmark source graph"
                        .to_string()
                })?;
                lowerings
                    .push(call_site.with_target(KnownCallTarget::ManagedFunction(function_id)));
            }
            CheckedCallTargetEvidenceKind::ReceiverMethod { .. } => {
                return Err(
                    "frontend benchmark expected exact-local call evidence, not receiver-method evidence"
                        .to_string(),
                );
            }
        }
    }
    Ok(lower_checked_call_target_evidence(checked, &lowerings))
}

fn lower_frontend_project_function_mir(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
) -> Result<MirFunction, String> {
    let lowered = lower_frontend_function_to_hir(source, parsed, checked, function_name, &[])
        .map_err(|error| {
            format!("frontend benchmark could not lower `{function_name}` to HIR: {error}")
        })?;
    lower_hir_to_mir(&lowered.hir).map_err(|error| {
        format!("frontend benchmark could not lower `{function_name}` HIR to MIR: {error}")
    })
}

fn build_frontend_project_inline_input(seed: usize) -> Result<WorkloadInput, String> {
    let add_rhs = 2 + i32::try_from(seed % 3).expect("seed remainder should fit in i32");
    let file_id = 10_000 + u32::try_from(seed).expect("seed should fit in u32");
    let source_text = format!(
        "function add(lhs: number, rhs: number) {{\n  return lhs + rhs;\n}}\n\
         function bump(value: number) {{\n  return value + 1;\n}}\n\
         function compute(flag: number, base: number) {{\n  let total = add(base, {add_rhs});\n  if (flag) {{\n    return bump(total);\n  }}\n  return add(total, base);\n}}\n"
    );
    let (source, parsed, bound, checked) = parse_checked_frontend_project(file_id, source_text)?;
    let compute = lower_frontend_function_to_hir(&source, &parsed, &checked, "compute", &[])
        .map_err(|error| format!("frontend inline benchmark could not lower `compute`: {error}"))?;
    let function_ids = resolve_frontend_function_ids(
        &bound,
        &[
            ("add", 20_000 + (seed as u32 * 2)),
            ("bump", 20_001 + (seed as u32 * 2)),
        ],
    )?;
    let add_symbol = bound
        .resolve_symbol(bound.root_scope, "add")
        .ok_or_else(|| "frontend benchmark could not resolve function `add`".to_string())?;
    let bump_symbol = bound
        .resolve_symbol(bound.root_scope, "bump")
        .ok_or_else(|| "frontend benchmark could not resolve function `bump`".to_string())?;
    let external_call_targets =
        lower_frontend_exact_local_targets(&checked, &compute.call_sites, &function_ids)?;
    let managed_functions = BTreeMap::from([
        (
            function_ids[&add_symbol],
            lower_frontend_project_function_mir(&source, &parsed, &checked, "add")?,
        ),
        (
            function_ids[&bump_symbol],
            lower_frontend_project_function_mir(&source, &parsed, &checked, "bump")?,
        ),
    ]);
    let caller = lower_hir_to_mir(&compute.hir).map_err(|error| {
        format!("frontend inline benchmark could not lower `compute` HIR to MIR: {error}")
    })?;
    Ok(WorkloadInput::InlineWithEvidence {
        caller,
        managed_functions,
        external_call_targets,
    })
}

fn build_frontend_project_bounds_inputs(seed: usize) -> Result<Vec<WorkloadInput>, String> {
    let file_id = 20_000 + u32::try_from(seed).expect("seed should fit in u32");
    let source_text = "function read(values: [number, number]) {\n  return values[0] + values[1];\n}\n\
                       function choose(values: [number, number], flag: number) {\n  if (flag) {\n    return values[0];\n  }\n  return values[1];\n}\n"
        .to_string();
    let (source, parsed, _, checked) = parse_checked_frontend_project(file_id, source_text)?;
    Ok(vec![
        WorkloadInput::Local(lower_frontend_project_function_mir(
            &source, &parsed, &checked, "read",
        )?),
        WorkloadInput::Local(lower_frontend_project_function_mir(
            &source, &parsed, &checked, "choose",
        )?),
    ])
}

fn build_local_folding_function(seed: usize) -> MirFunction {
    let argument = ValueId::new(1);
    let folded_rhs = ValueId::new(2);
    let commuted = ValueId::new(3);
    let predicate = ValueId::new(4);
    let payload = ValueId::new(5);
    let seed_offset = i32::try_from(seed % 5).expect("seed remainder should fit in i32");

    MirFunction {
        name: "fold_and_thread".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(folded_rhs),
                        MirInstructionKind::ConstantI32(7 + seed_offset),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(commuted),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: folded_rhs,
                            rhs: argument,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(payload),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Mul,
                            lhs: folded_rhs,
                            rhs: folded_rhs,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(predicate),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Eq,
                            lhs: payload,
                            rhs: payload,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: predicate,
                        then_target: BlockId::new(2),
                        else_target: BlockId::new(1),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(4),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(4),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(payload),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn build_guard_refinement_function(seed: usize) -> MirFunction {
    let argument = ValueId::new(1);
    let allocation = ValueId::new(2);
    let allocation_non_null = ValueId::new(3);
    let allocation_heap = ValueId::new(4);
    let guarded_argument = ValueId::new(5);
    let guarded_argument_non_null = ValueId::new(6);
    let guarded_argument_heap = ValueId::new(7);
    let seed_offset = i32::try_from(seed % 11).expect("seed remainder should fit in i32");

    MirFunction {
        name: "guard_refinement".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(allocation),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(900 + seed as u32),
                        family: if seed_offset % 2 == 0 {
                            AllocationFamily::Array
                        } else {
                            AllocationFamily::Object
                        },
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(allocation_non_null),
                    MirInstructionKind::RefineValue {
                        value: allocation,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(allocation_heap),
                    MirInstructionKind::RefineValue {
                        value: allocation_non_null,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(guarded_argument),
                    MirInstructionKind::RefineValue {
                        value: argument,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(guarded_argument_non_null),
                    MirInstructionKind::RefineValue {
                        value: guarded_argument,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(guarded_argument_heap),
                    MirInstructionKind::RefineValue {
                        value: guarded_argument_non_null,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(guarded_argument_heap),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn build_bounds_check_function(seed: usize) -> MirFunction {
    let dynamic_index = ValueId::new(1);
    let safe_index = ValueId::new(2);
    let length = ValueId::new(3);
    let first_check = ValueId::new(4);
    let second_check = ValueId::new(5);
    let third_check = ValueId::new(6);
    let retained_check = ValueId::new(7);
    let safe_index_value = i32::try_from(seed % 4).expect("seed remainder should fit in i32");
    let length_value = 8 + i32::try_from(seed % 3).expect("seed remainder should fit in i32");

    MirFunction {
        name: "bounds_check".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(dynamic_index),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(safe_index),
                        MirInstructionKind::ConstantI32(safe_index_value),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(length),
                        MirInstructionKind::ConstantI32(length_value),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(first_check),
                        MirInstructionKind::CheckBounds {
                            index: safe_index,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(second_check),
                        MirInstructionKind::CheckBounds {
                            index: first_check,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(third_check),
                        MirInstructionKind::CheckBounds {
                            index: safe_index,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(retained_check),
                        MirInstructionKind::CheckBounds {
                            index: dynamic_index,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(retained_check),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn build_inline_linear_input(seed: usize) -> (MirFunction, BTreeMap<u32, MirFunction>) {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let final_value = ValueId::new(3);
    let callee_argument = ValueId::new(10);
    let first_increment = ValueId::new(11);
    let second_increment = ValueId::new(12);
    let mid_sum = ValueId::new(13);
    let final_sum = ValueId::new(14);
    let seed_offset = i32::try_from(seed % 3).expect("seed remainder should fit in i32");

    let caller = MirFunction {
        name: "linear_cfg_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(4 + seed_offset),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(9),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Mul,
                        lhs: call_result,
                        rhs: argument,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "linear_cfg_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(callee_argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(first_increment),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(mid_sum),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: callee_argument,
                            rhs: first_increment,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(second_increment),
                        MirInstructionKind::ConstantI32(2),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(final_sum),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: mid_sum,
                            rhs: second_increment,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(final_sum),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    (caller, BTreeMap::from([(9, callee)]))
}

fn build_inline_branch_join_input(seed: usize) -> (MirFunction, BTreeMap<u32, MirFunction>) {
    let argument = ValueId::new(0);
    let call_result = ValueId::new(1);
    let condition = ValueId::new(10);
    let then_value = ValueId::new(11);
    let else_value = ValueId::new(12);
    let merged_value = ValueId::new(13);
    let seed_offset = i32::try_from(seed % 3).expect("seed remainder should fit in i32");

    let caller = MirFunction {
        name: "join_merge_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(13),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "join_merge_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(3 + seed_offset),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(4 + seed_offset),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    Some(merged_value),
                    MirInstructionKind::MergeValue {
                        inputs: vec![(BlockId::new(1), then_value), (BlockId::new(2), else_value)],
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(merged_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    (caller, BTreeMap::from([(13, callee)]))
}

fn build_escape_propagation_function(seed: usize) -> MirFunction {
    let realm = ValueId::new(1);
    let escaping_root = ValueId::new(2);
    let escaping_child = ValueId::new(3);
    let escaping_grandchild = ValueId::new(4);
    let local_environment = ValueId::new(5);
    let local_closure = ValueId::new(6);
    let local_owner = ValueId::new(7);
    let seed_offset = i32::try_from(seed % 17).expect("seed remainder should fit in i32");

    MirFunction {
        name: "escape_propagation".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(10 + (seed % 5) as u32),
            ..EnvironmentContract::default()
        },
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(realm),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(escaping_root),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(200 + seed as u32),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(escaping_child),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(400 + seed as u32),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(escaping_grandchild),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(600 + seed as u32),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: escaping_root,
                        location: MemoryLocation::Field(FieldId::new(0)),
                        value: escaping_child,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: escaping_child,
                        location: MemoryLocation::Field(FieldId::new(1)),
                        value: escaping_grandchild,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    Some(local_environment),
                    MirInstructionKind::MaterializeEnvironment {
                        shape_id: 10 + (seed % 5) as u32,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(local_closure),
                    MirInstructionKind::CreateClosure {
                        site: AllocationSiteId::new(800 + seed as u32),
                        metadata: CallableMetadataId::new(900 + seed as u32),
                        environment: Some(local_environment),
                        realm,
                        home_object: None,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(local_owner),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(1_000 + seed as u32),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: local_owner,
                        location: MemoryLocation::Field(FieldId::new(2)),
                        value: local_closure,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(700 + seed as u32),
                        abi: CallAbi::Managed,
                        args: vec![escaping_root],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(ValueId::new(8)),
                    MirInstructionKind::ConstantI32(seed_offset),
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ),
        )],
    }
}

fn validate_optimized_workload(
    workload: Workload,
    function: &MirFunction,
    summary: MirOptimizationSummary,
    escape_summary: MirEscapeAnalysisSummary,
) -> Result<(), String> {
    match workload {
        Workload::LocalFolding => {
            if summary.canonicalized_binary_operands != 1
                || summary.folded_binary_i32 != 2
                || summary.folded_constant_branches != 1
                || summary.threaded_jumps != 3
                || summary.removed_unreachable_blocks != 3
            {
                return Err(format!("local-folding summary drifted: {summary:?}"));
            }
            if function.blocks.len() != 2 {
                return Err(format!(
                    "local-folding should reduce to 2 blocks, got {}",
                    function.blocks.len()
                ));
            }
        }
        Workload::InlineLinear => {
            if summary.inline_candidates_considered != 1
                || summary.inlined_direct_managed_calls != 1
                || summary.inserted_inline_polls != 1
            {
                return Err(format!("inline-linear summary drifted: {summary:?}"));
            }
            if contains_call(function) {
                return Err(
                    "inline-linear should not leave managed calls in the optimized caller"
                        .to_string(),
                );
            }
        }
        Workload::InlineBranchJoin => {
            if summary.inline_candidates_considered != 1
                || summary.inlined_direct_managed_calls != 1
                || summary.inserted_inline_polls != 1
            {
                return Err(format!("inline-branch-join summary drifted: {summary:?}"));
            }
            if contains_call(function) {
                return Err(
                    "inline-branch-join should not leave managed calls in the optimized caller"
                        .to_string(),
                );
            }
            if contains_merge_value(function) {
                return Err(
                    "inline-branch-join should consume MergeValue instructions during cloning"
                        .to_string(),
                );
            }
        }
        Workload::GuardRefinement => {
            if summary.elided_non_null_guards != 2 || summary.elided_type_guards != 2 {
                return Err(format!("guard-refinement summary drifted: {summary:?}"));
            }
            let refinements = function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter(|instruction| {
                    matches!(instruction.kind, MirInstructionKind::RefineValue { .. })
                })
                .count();
            if refinements != 1 {
                return Err(format!(
                    "guard-refinement should leave exactly one retained refinement, got {refinements}"
                ));
            }
        }
        Workload::BoundsCheck => {
            if summary.elided_bounds_checks != 3 {
                return Err(format!("bounds-check summary drifted: {summary:?}"));
            }
            let retained = function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter(|instruction| {
                    matches!(instruction.kind, MirInstructionKind::CheckBounds { .. })
                })
                .count();
            if retained != 1 {
                return Err(format!(
                    "bounds-check should leave exactly one retained check, got {retained}"
                ));
            }
        }
        Workload::FrontendProjectInline => {
            if summary.devirtualized_managed_calls != 3
                || summary.inline_candidates_considered != 3
                || summary.inlined_direct_managed_calls != 3
                || summary.inserted_inline_polls != 3
            {
                return Err(format!(
                    "frontend-project-inline summary drifted: {summary:?}"
                ));
            }
            if contains_call(function) {
                return Err(
                    "frontend-project-inline should inline away every exact-local managed call"
                        .to_string(),
                );
            }
        }
        Workload::FrontendProjectBounds => {
            if summary.elided_bounds_checks != 2 {
                return Err(format!(
                    "frontend-project-bounds summary drifted: {summary:?}"
                ));
            }
            let retained = function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter(|instruction| {
                    matches!(instruction.kind, MirInstructionKind::CheckBounds { .. })
                })
                .count();
            if retained != 0 {
                return Err(format!(
                    "frontend-project-bounds should eliminate every fixed-shape bounds check, got {retained}"
                ));
            }
        }
        Workload::EscapePropagation => {
            if escape_summary.candidates != 6
                || escape_summary.escaping != 3
                || escape_summary.non_escaping != 3
            {
                return Err(format!(
                    "escape-propagation escape summary drifted: {escape_summary:?}"
                ));
            }
            if !function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .any(|instruction| {
                    matches!(instruction.kind, MirInstructionKind::CreateClosure { .. })
                })
            {
                return Err(
                    "escape-propagation should keep the local closure candidate in the optimized MIR"
                        .to_string(),
                );
            }
        }
    }
    Ok(())
}

fn contains_call(function: &MirFunction) -> bool {
    function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .any(|instruction| matches!(instruction.kind, MirInstructionKind::Call { .. }))
}

fn contains_merge_value(function: &MirFunction) -> bool {
    function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .any(|instruction| matches!(instruction.kind, MirInstructionKind::MergeValue { .. }))
}

fn count_instructions(function: &MirFunction) -> usize {
    function
        .blocks
        .iter()
        .map(|block| block.instructions.len())
        .sum()
}

fn workload_checksum(
    function: &MirFunction,
    summary: MirOptimizationSummary,
    escape_summary: MirEscapeAnalysisSummary,
) -> u64 {
    let mut checksum = 0u64;
    checksum ^= (function.blocks.len() as u64).wrapping_mul(31);
    checksum ^= (count_instructions(function) as u64).wrapping_mul(131);
    checksum ^= (summary.folded_binary_i32 as u64).wrapping_mul(257);
    checksum ^= (summary.elided_non_null_guards as u64).wrapping_mul(389);
    checksum ^= (summary.elided_type_guards as u64).wrapping_mul(443);
    checksum ^= (summary.elided_bounds_checks as u64).wrapping_mul(479);
    checksum ^= (summary.threaded_jumps as u64).wrapping_mul(521);
    checksum ^= (summary.inlined_direct_managed_calls as u64).wrapping_mul(1031);
    checksum ^= (summary.inserted_inline_polls as u64).wrapping_mul(2053);
    checksum ^= (summary.devirtualized_managed_calls as u64).wrapping_mul(4093);
    checksum ^= (escape_summary.candidates as u64).wrapping_mul(4099);
    checksum ^= (escape_summary.escaping as u64).wrapping_mul(6151);
    checksum
}

fn accumulate_summary(total: &mut MirOptimizationSummary, delta: MirOptimizationSummary) {
    total.folded_binary_i32 += delta.folded_binary_i32;
    total.folded_constant_branches += delta.folded_constant_branches;
    total.canonicalized_same_target_branches += delta.canonicalized_same_target_branches;
    total.canonicalized_binary_operands += delta.canonicalized_binary_operands;
    total.elided_non_null_guards += delta.elided_non_null_guards;
    total.elided_type_guards += delta.elided_type_guards;
    total.elided_bounds_checks += delta.elided_bounds_checks;
    total.threaded_jumps += delta.threaded_jumps;
    total.removed_unreachable_blocks += delta.removed_unreachable_blocks;
    total.inline_candidates_considered += delta.inline_candidates_considered;
    total.inlined_direct_managed_calls += delta.inlined_direct_managed_calls;
    total.skipped_inline_missing_body += delta.skipped_inline_missing_body;
    total.skipped_inline_environment += delta.skipped_inline_environment;
    total.skipped_inline_control_flow += delta.skipped_inline_control_flow;
    total.skipped_inline_effects += delta.skipped_inline_effects;
    total.skipped_inline_budget += delta.skipped_inline_budget;
    total.skipped_inline_arguments += delta.skipped_inline_arguments;
    total.inserted_inline_polls += delta.inserted_inline_polls;
    total.devirtualized_managed_calls += delta.devirtualized_managed_calls;
    total.devirtualized_jit_entry_calls += delta.devirtualized_jit_entry_calls;
    total.devirtualized_jit_callback_calls += delta.devirtualized_jit_callback_calls;
}

fn accumulate_escape_summary(
    total: &mut MirEscapeAnalysisSummary,
    delta: MirEscapeAnalysisSummary,
) {
    total.candidates += delta.candidates;
    total.escaping += delta.escaping;
    total.non_escaping += delta.non_escaping;
}

fn summarize_samples(samples: &[Sample]) -> Summary {
    let mut elapsed_ms = samples
        .iter()
        .map(|sample| duration_ms(sample.elapsed))
        .collect::<Vec<_>>();
    elapsed_ms.sort_by(|left, right| left.total_cmp(right));

    let count = samples.len() as f64;
    let total_units = samples.iter().map(|sample| sample.units).sum::<usize>() as f64;
    let total_elapsed_ms = elapsed_ms.iter().sum::<f64>();
    let avg_ms = total_elapsed_ms / count;
    let best_ms = *elapsed_ms.first().unwrap_or(&0.0);
    let p95_index = ((elapsed_ms.len().saturating_sub(1) as f64) * 0.95).ceil() as usize;
    let p95_ms = *elapsed_ms.get(p95_index).unwrap_or(&best_ms);
    let throughput_per_s = if total_elapsed_ms == 0.0 {
        0.0
    } else {
        total_units * 1000.0 / total_elapsed_ms
    };

    let avg_blocks_before = samples
        .iter()
        .map(|sample| sample.blocks_before as f64)
        .sum::<f64>()
        / total_units;
    let avg_instructions_before = samples
        .iter()
        .map(|sample| sample.instructions_before as f64)
        .sum::<f64>()
        / total_units;
    let avg_blocks_after = samples
        .iter()
        .map(|sample| sample.blocks_after as f64)
        .sum::<f64>()
        / total_units;
    let avg_instructions_after = samples
        .iter()
        .map(|sample| sample.instructions_after as f64)
        .sum::<f64>()
        / total_units;

    let total_summary =
        samples
            .iter()
            .fold(MirOptimizationSummary::default(), |mut acc, sample| {
                accumulate_summary(&mut acc, sample.summary);
                acc
            });
    let total_escape_summary =
        samples
            .iter()
            .fold(MirEscapeAnalysisSummary::default(), |mut acc, sample| {
                accumulate_escape_summary(&mut acc, sample.escape_summary);
                acc
            });
    let summary_per_unit = summary_per_unit(total_summary, total_escape_summary, total_units);
    let checksum_xor = samples
        .iter()
        .fold(0u64, |acc, sample| acc ^ sample.checksum);

    Summary {
        avg_ms,
        best_ms,
        p95_ms,
        throughput_per_s,
        avg_blocks_before,
        avg_instructions_before,
        avg_blocks_after,
        avg_instructions_after,
        summary_per_unit,
        checksum_xor,
    }
}

fn summary_per_unit(
    summary: MirOptimizationSummary,
    escape_summary: MirEscapeAnalysisSummary,
    total_units: f64,
) -> SummaryPerUnit {
    SummaryPerUnit {
        folded_binary_i32: summary.folded_binary_i32 as f64 / total_units,
        folded_constant_branches: summary.folded_constant_branches as f64 / total_units,
        canonicalized_same_target_branches: summary.canonicalized_same_target_branches as f64
            / total_units,
        canonicalized_binary_operands: summary.canonicalized_binary_operands as f64 / total_units,
        elided_non_null_guards: summary.elided_non_null_guards as f64 / total_units,
        elided_type_guards: summary.elided_type_guards as f64 / total_units,
        elided_bounds_checks: summary.elided_bounds_checks as f64 / total_units,
        threaded_jumps: summary.threaded_jumps as f64 / total_units,
        removed_unreachable_blocks: summary.removed_unreachable_blocks as f64 / total_units,
        inline_candidates_considered: summary.inline_candidates_considered as f64 / total_units,
        inlined_direct_managed_calls: summary.inlined_direct_managed_calls as f64 / total_units,
        skipped_inline_missing_body: summary.skipped_inline_missing_body as f64 / total_units,
        skipped_inline_environment: summary.skipped_inline_environment as f64 / total_units,
        skipped_inline_control_flow: summary.skipped_inline_control_flow as f64 / total_units,
        skipped_inline_effects: summary.skipped_inline_effects as f64 / total_units,
        skipped_inline_budget: summary.skipped_inline_budget as f64 / total_units,
        skipped_inline_arguments: summary.skipped_inline_arguments as f64 / total_units,
        inserted_inline_polls: summary.inserted_inline_polls as f64 / total_units,
        devirtualized_managed_calls: summary.devirtualized_managed_calls as f64 / total_units,
        devirtualized_jit_entry_calls: summary.devirtualized_jit_entry_calls as f64 / total_units,
        devirtualized_jit_callback_calls: summary.devirtualized_jit_callback_calls as f64
            / total_units,
        escape_candidates: escape_summary.candidates as f64 / total_units,
        escaping_candidates: escape_summary.escaping as f64 / total_units,
        non_escaping_candidates: escape_summary.non_escaping as f64 / total_units,
    }
}

fn duration_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn print_summary(workload: Workload, scale: usize, summary: &Summary) {
    println!(
        "{} scale={} avg={:.3} ms best={:.3} ms p95={:.3} ms throughput={:.1} units/s input-inst/unit={:.1} output-inst/unit={:.1} checksum={:#x}",
        workload.label(),
        scale,
        summary.avg_ms,
        summary.best_ms,
        summary.p95_ms,
        summary.throughput_per_s,
        summary.avg_instructions_before,
        summary.avg_instructions_after,
        summary.checksum_xor,
    );
}

fn summary_metrics(workload: Workload, scale: usize, summary: &Summary) -> Vec<BenchmarkMetric> {
    let workload_label = workload.label().to_string();
    let scale_label = scale.to_string();
    let labels = |metric: BenchmarkMetric| {
        metric
            .with_label("workload", workload_label.clone())
            .with_label("scale", scale_label.clone())
    };

    vec![
        labels(
            BenchmarkMetric::new(
                "throughput-units-per-second",
                summary.throughput_per_s,
                "units/s",
                BenchmarkMetricGoal::HigherIsBetter,
            )
            .tracked(),
        ),
        labels(BenchmarkMetric::new(
            "avg-latency-ms",
            summary.avg_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "p95-latency-ms",
            summary.p95_ms,
            "ms",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "input-blocks-per-unit",
            summary.avg_blocks_before,
            "blocks",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "input-instructions-per-unit",
            summary.avg_instructions_before,
            "instructions",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "output-blocks-per-unit",
            summary.avg_blocks_after,
            "blocks",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "output-instructions-per-unit",
            summary.avg_instructions_after,
            "instructions",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-folded-binary-i32-per-unit",
            summary.summary_per_unit.folded_binary_i32,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-folded-constant-branches-per-unit",
            summary.summary_per_unit.folded_constant_branches,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-canonicalized-binary-operands-per-unit",
            summary.summary_per_unit.canonicalized_binary_operands,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-elided-non-null-guards-per-unit",
            summary.summary_per_unit.elided_non_null_guards,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-elided-type-guards-per-unit",
            summary.summary_per_unit.elided_type_guards,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-elided-bounds-checks-per-unit",
            summary.summary_per_unit.elided_bounds_checks,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-canonicalized-same-target-branches-per-unit",
            summary.summary_per_unit.canonicalized_same_target_branches,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-threaded-jumps-per-unit",
            summary.summary_per_unit.threaded_jumps,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-removed-unreachable-blocks-per-unit",
            summary.summary_per_unit.removed_unreachable_blocks,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-inline-candidates-per-unit",
            summary.summary_per_unit.inline_candidates_considered,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-inlined-managed-calls-per-unit",
            summary.summary_per_unit.inlined_direct_managed_calls,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-skipped-inline-missing-body-per-unit",
            summary.summary_per_unit.skipped_inline_missing_body,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-skipped-inline-environment-per-unit",
            summary.summary_per_unit.skipped_inline_environment,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-skipped-inline-control-flow-per-unit",
            summary.summary_per_unit.skipped_inline_control_flow,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-skipped-inline-effects-per-unit",
            summary.summary_per_unit.skipped_inline_effects,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-skipped-inline-budget-per-unit",
            summary.summary_per_unit.skipped_inline_budget,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-skipped-inline-arguments-per-unit",
            summary.summary_per_unit.skipped_inline_arguments,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-inserted-inline-polls-per-unit",
            summary.summary_per_unit.inserted_inline_polls,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-devirtualized-managed-calls-per-unit",
            summary.summary_per_unit.devirtualized_managed_calls,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-devirtualized-jit-entry-calls-per-unit",
            summary.summary_per_unit.devirtualized_jit_entry_calls,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-devirtualized-jit-callback-calls-per-unit",
            summary.summary_per_unit.devirtualized_jit_callback_calls,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-escape-candidates-per-unit",
            summary.summary_per_unit.escape_candidates,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-escaping-candidates-per-unit",
            summary.summary_per_unit.escaping_candidates,
            "count",
            BenchmarkMetricGoal::LowerIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "summary-non-escaping-candidates-per-unit",
            summary.summary_per_unit.non_escaping_candidates,
            "count",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
        labels(BenchmarkMetric::new(
            "checksum-xor",
            summary.checksum_xor as f64,
            "checksum",
            BenchmarkMetricGoal::HigherIsBetter,
        )),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_workloads_accepts_frontend_project_entries() {
        assert_eq!(
            parse_workloads("frontend-project-inline,frontend-project-bounds")
                .expect("frontend workloads should parse"),
            vec![
                Workload::FrontendProjectInline,
                Workload::FrontendProjectBounds,
            ]
        );
    }

    #[test]
    fn frontend_project_inline_workload_runs_end_to_end() {
        let sample = run_sample(
            Workload::FrontendProjectInline,
            1,
            MirInliningConfig::default(),
        )
        .expect("frontend inline workload should optimize successfully");
        assert_eq!(sample.units, 1);
        assert_eq!(sample.summary.devirtualized_managed_calls, 3);
        assert_eq!(sample.summary.inlined_direct_managed_calls, 3);
    }

    #[test]
    fn frontend_project_bounds_workload_runs_end_to_end() {
        let sample = run_sample(
            Workload::FrontendProjectBounds,
            1,
            MirInliningConfig::default(),
        )
        .expect("frontend bounds workload should optimize successfully");
        assert_eq!(sample.units, 2);
        assert_eq!(sample.summary.elided_bounds_checks, 4);
    }
}
