use std::collections::{BTreeMap, BTreeSet};

use super::escape_analysis::{MirEscapeAnalysis, analyze_mir_escapes};
use super::ir::{
    AllocationBehavior, BlockId, CallAbi, CallTarget, DebugSite, EffectBundle, EnvironmentContract,
    ExceptionBehavior, InlineCallFrame, KnownCallTarget, MirBlock, MirFunction, MirInstruction,
    MirInstructionKind, MirTerminator, MirTerminatorKind, SafepointBehavior, ValueId,
    ValueRefinement, WriteBarrierPlan,
};
use super::verifier::{IrVerificationError, verify_mir_function};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirOptimizationSummary {
    pub folded_binary_i32: usize,
    pub folded_constant_branches: usize,
    pub canonicalized_same_target_branches: usize,
    pub canonicalized_binary_operands: usize,
    pub elided_non_null_guards: usize,
    pub elided_type_guards: usize,
    pub elided_bounds_checks: usize,
    pub threaded_jumps: usize,
    pub removed_unreachable_blocks: usize,
    pub inline_candidates_considered: usize,
    pub inlined_direct_managed_calls: usize,
    pub skipped_inline_missing_body: usize,
    pub skipped_inline_environment: usize,
    pub skipped_inline_control_flow: usize,
    pub skipped_inline_effects: usize,
    pub skipped_inline_budget: usize,
    pub skipped_inline_arguments: usize,
    pub inserted_inline_polls: usize,
    pub devirtualized_managed_calls: usize,
    pub devirtualized_jit_entry_calls: usize,
    pub devirtualized_jit_callback_calls: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirOptimizationResult {
    pub function: MirFunction,
    pub summary: MirOptimizationSummary,
    pub escape_analysis: MirEscapeAnalysis,
}

type RefinementFacts = BTreeMap<ValueId, BTreeSet<ValueRefinement>>;
type BoundsFacts = BTreeSet<BoundsCheckFact>;
type ConstantFacts = BTreeMap<ValueId, i32>;
type CallTargetFacts = BTreeMap<ValueId, KnownCallTarget>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirExternalCallTargetEvidence {
    values: BTreeMap<ValueId, KnownCallTarget>,
}

impl MirExternalCallTargetEvidence {
    pub fn record(&mut self, value: ValueId, target: KnownCallTarget) {
        self.values.insert(value, target);
    }

    fn as_facts(&self) -> &CallTargetFacts {
        &self.values
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BoundsCheckFact {
    index: ValueId,
    length: ValueId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IncomingEdgeKind {
    Jump,
    BranchSuccess { condition: ValueId },
    BranchFailure { condition: ValueId },
    Exceptional,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IncomingEdge {
    predecessor: BlockId,
    kind: IncomingEdgeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CrossBlockRefinementResult {
    function: MirFunction,
    summary: MirOptimizationSummary,
}

pub fn optimize_mir(function: &MirFunction) -> Result<MirOptimizationResult, IrVerificationError> {
    optimize_mir_with_call_target_evidence(function, &MirExternalCallTargetEvidence::default())
}

pub fn optimize_mir_with_call_target_evidence(
    function: &MirFunction,
    external_call_targets: &MirExternalCallTargetEvidence,
) -> Result<MirOptimizationResult, IrVerificationError> {
    optimize_mir_locally(function, external_call_targets)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirInliningConfig {
    pub max_instructions: usize,
    pub max_arguments: usize,
}

impl Default for MirInliningConfig {
    fn default() -> Self {
        Self {
            max_instructions: 8,
            max_arguments: 6,
        }
    }
}

pub fn optimize_mir_with_managed_inlining(
    function: &MirFunction,
    managed_functions: &BTreeMap<u32, MirFunction>,
    config: MirInliningConfig,
) -> Result<MirOptimizationResult, IrVerificationError> {
    let optimized = optimize_mir_locally(function, &MirExternalCallTargetEvidence::default())?;
    if managed_functions.is_empty() {
        return Ok(optimized);
    }

    let mut optimized_managed_functions = BTreeMap::new();
    for (&function_id, callee) in managed_functions {
        optimized_managed_functions.insert(
            function_id,
            optimize_mir_locally(callee, &MirExternalCallTargetEvidence::default())?.function,
        );
    }

    let inlined =
        inline_direct_managed_calls(&optimized.function, &optimized_managed_functions, config)?;
    let mut summary = optimized.summary;
    accumulate_summary(&mut summary, inlined.summary);
    if inlined.summary.inlined_direct_managed_calls == 0 {
        return Ok(MirOptimizationResult {
            function: inlined.function,
            summary,
            escape_analysis: inlined.escape_analysis,
        });
    }

    let post_inline =
        optimize_mir_locally(&inlined.function, &MirExternalCallTargetEvidence::default())?;
    accumulate_summary(&mut summary, post_inline.summary);
    Ok(MirOptimizationResult {
        function: post_inline.function,
        summary,
        escape_analysis: post_inline.escape_analysis,
    })
}

fn optimize_mir_locally(
    function: &MirFunction,
    external_call_targets: &MirExternalCallTargetEvidence,
) -> Result<MirOptimizationResult, IrVerificationError> {
    verify_mir_function(function)?;

    let mut summary = MirOptimizationSummary::default();
    let mut blocks = function
        .blocks
        .iter()
        .map(|block| optimize_block(block, &mut summary))
        .collect::<Vec<_>>();

    let block_index = blocks
        .iter()
        .enumerate()
        .map(|(index, block)| (block.id, index))
        .collect::<BTreeMap<_, _>>();
    let snapshot = blocks.clone();
    for block in &mut blocks {
        canonicalize_jump_terminator(block, &snapshot, &block_index, &mut summary);
    }

    let reachable = collect_reachable_blocks(function.entry, &blocks);
    summary.removed_unreachable_blocks = blocks.len().saturating_sub(reachable.len());
    blocks.retain(|block| reachable.contains(&block.id));

    let optimized = MirFunction {
        name: function.name.clone(),
        entry: function.entry,
        environment: function.environment.clone(),
        blocks,
    };
    let cross_block =
        optimize_cross_block_refinements(&optimized, external_call_targets.as_facts())?;
    accumulate_summary(&mut summary, cross_block.summary);
    verify_mir_function(&cross_block.function)?;
    let escape_analysis = analyze_mir_escapes(&cross_block.function)?;
    Ok(MirOptimizationResult {
        function: cross_block.function,
        summary,
        escape_analysis,
    })
}

fn inline_direct_managed_calls(
    function: &MirFunction,
    managed_functions: &BTreeMap<u32, MirFunction>,
    config: MirInliningConfig,
) -> Result<MirOptimizationResult, IrVerificationError> {
    verify_mir_function(function)?;
    for callee in managed_functions.values() {
        verify_mir_function(callee)?;
    }

    let mut summary = MirOptimizationSummary::default();
    let mut next_value_id = next_value_id(function)?;
    let mut next_block_id = next_block_id(function)?;
    let mut value_aliases = BTreeMap::<ValueId, ValueId>::new();
    let mut blocks = Vec::with_capacity(function.blocks.len());

    for block in &function.blocks {
        let mut instructions = Vec::new();
        let mut spliced = false;
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            let instruction = remap_instruction_aliases(instruction, &value_aliases);
            if let MirInstructionKind::Call {
                target: super::ir::CallTarget::ManagedFunction(function_id),
                abi: super::ir::CallAbi::Managed,
                ..
            } = instruction.kind
            {
                summary.inline_candidates_considered += 1;
                match managed_functions.get(&function_id) {
                    Some(callee) => {
                        match build_inline_expansion(
                            function,
                            &instruction,
                            callee,
                            config,
                            &mut next_value_id,
                        )? {
                            InlineExpansionDecision::Inline(expansion) => {
                                summary.inlined_direct_managed_calls += 1;
                                summary.inserted_inline_polls +=
                                    usize::from(expansion.inserted_poll);
                                instructions.extend(expansion.instructions);
                                if let (Some(result), Some(return_value)) =
                                    (instruction.result, expansion.return_value)
                                {
                                    value_aliases.insert(result, return_value);
                                }
                                continue;
                            }
                            InlineExpansionDecision::Reject(reason)
                                if matches!(
                                    reason,
                                    InlineRejectionReason::ControlFlow
                                        | InlineRejectionReason::Effects
                                ) =>
                            {
                                match build_branching_inline_splice(
                                    function,
                                    block,
                                    instruction_index,
                                    &instruction,
                                    callee,
                                    config,
                                    &value_aliases,
                                    &mut next_value_id,
                                    &mut next_block_id,
                                )? {
                                    BranchingInlineDecision::Inline(splice) => {
                                        summary.inlined_direct_managed_calls += 1;
                                        summary.inserted_inline_polls +=
                                            usize::from(splice.inserted_poll);
                                        blocks.push(MirBlock::new(
                                            block.id,
                                            std::mem::take(&mut instructions),
                                            {
                                                let mut terminator = MirTerminator::new(
                                                    MirTerminatorKind::Jump {
                                                        target: splice.entry_block,
                                                        is_loop_backedge: false,
                                                    },
                                                    EffectBundle::default(),
                                                );
                                                if let Some(debug_site) =
                                                    instruction.debug_site.clone()
                                                {
                                                    terminator =
                                                        terminator.with_debug_site(debug_site);
                                                }
                                                terminator
                                            },
                                        ));
                                        blocks.extend(splice.blocks);
                                        spliced = true;
                                        break;
                                    }
                                    BranchingInlineDecision::Reject(reason) => {
                                        record_inline_rejection(&mut summary, reason);
                                    }
                                }
                            }
                            InlineExpansionDecision::Reject(reason) => {
                                record_inline_rejection(&mut summary, reason);
                            }
                        }
                    }
                    None => {
                        summary.skipped_inline_missing_body += 1;
                    }
                }
            }

            instructions.push(instruction);
        }

        if spliced {
            continue;
        }

        blocks.push(MirBlock::new(
            block.id,
            instructions,
            remap_terminator_aliases(&block.terminator, &value_aliases),
        ));
    }

    let inlined = MirFunction {
        name: function.name.clone(),
        entry: function.entry,
        environment: function.environment.clone(),
        blocks,
    };
    verify_mir_function(&inlined)?;
    let escape_analysis = analyze_mir_escapes(&inlined)?;
    Ok(MirOptimizationResult {
        function: inlined,
        summary,
        escape_analysis,
    })
}

fn optimize_block(block: &MirBlock, summary: &mut MirOptimizationSummary) -> MirBlock {
    let mut block_constants = BTreeMap::<ValueId, i32>::new();
    let mut block_aliases = BTreeMap::<ValueId, ValueId>::new();
    let mut known_refinements = BTreeMap::<ValueId, BTreeSet<ValueRefinement>>::new();
    let mut known_call_targets = CallTargetFacts::new();
    let mut known_bounds = BoundsFacts::new();
    let mut instructions = Vec::with_capacity(block.instructions.len());
    for instruction in &block.instructions {
        let mut instruction = remap_instruction_aliases(instruction, &block_aliases);
        match &mut instruction.kind {
            MirInstructionKind::ConstantI32(value) => {
                record_constant(instruction.result, *value, &mut block_constants);
            }
            MirInstructionKind::ConstantF64(_) => {
                clear_constant(instruction.result, &mut block_constants);
            }
            MirInstructionKind::BinaryI32 { op, lhs, rhs } => {
                let lhs_constant = block_constants.get(lhs).copied();
                let rhs_constant = block_constants.get(rhs).copied();
                if op.is_commutative() && lhs_constant.is_some() && rhs_constant.is_none() {
                    std::mem::swap(lhs, rhs);
                    summary.canonicalized_binary_operands += 1;
                }
                if let (Some(lhs_value), Some(rhs_value)) = (lhs_constant, rhs_constant) {
                    let folded = op.evaluate(lhs_value, rhs_value);
                    instruction.kind = MirInstructionKind::ConstantI32(folded);
                    record_constant(instruction.result, folded, &mut block_constants);
                    summary.folded_binary_i32 += 1;
                } else {
                    clear_constant(instruction.result, &mut block_constants);
                }
            }
            MirInstructionKind::BinaryF64 { .. }
            | MirInstructionKind::CompareF64 { .. }
            | MirInstructionKind::NegF64 { .. }
            | MirInstructionKind::TruthyF64 { .. }
            | MirInstructionKind::ToInt32F64 { .. }
            | MirInstructionKind::I32ToF64 { .. }
            | MirInstructionKind::U32ToF64 { .. } => {
                clear_constant(instruction.result, &mut block_constants);
            }
            MirInstructionKind::RefineValue { value, refinement } => {
                if refinement_is_known(*value, *refinement, &known_refinements) {
                    if let Some(result) = instruction.result {
                        block_aliases.insert(result, *value);
                    }
                    if refinement.is_non_null_guard() {
                        summary.elided_non_null_guards += 1;
                    } else {
                        summary.elided_type_guards += 1;
                    }
                    continue;
                }
                if let Some(result) = instruction.result {
                    block_aliases.insert(result, *value);
                }
                record_refinement(*value, *refinement, &mut known_refinements);
                clear_constant(instruction.result, &mut block_constants);
            }
            MirInstructionKind::RefineCallTarget { value, target } => {
                if let Some(result) = instruction.result {
                    block_aliases.insert(result, *value);
                    record_known_call_target(result, *target, &mut known_call_targets);
                }
                record_known_call_target(*value, *target, &mut known_call_targets);
                clear_constant(instruction.result, &mut block_constants);
            }
            MirInstructionKind::CheckBounds { index, length } => {
                let is_redundant = bounds_check_is_constant_safe(*index, *length, &block_constants)
                    || bounds_check_is_known(*index, *length, &known_bounds);
                if let Some(result) = instruction.result {
                    block_aliases.insert(result, *index);
                }
                record_proven_bounds(*index, *length, &mut known_bounds);
                clear_constant(instruction.result, &mut block_constants);
                if is_redundant {
                    summary.elided_bounds_checks += 1;
                    continue;
                }
            }
            MirInstructionKind::LoadArgument { .. }
            | MirInstructionKind::MergeValue { .. }
            | MirInstructionKind::LoadLocation { .. }
            | MirInstructionKind::Await { .. }
            | MirInstructionKind::Yield { .. }
            | MirInstructionKind::Call { .. } => {
                clear_constant(instruction.result, &mut block_constants);
            }
            MirInstructionKind::MaterializeEnvironment { .. }
            | MirInstructionKind::Allocate { .. }
            | MirInstructionKind::CreateClosure { .. }
            | MirInstructionKind::CreateAsyncActivation { .. }
            | MirInstructionKind::CreateGeneratorObject { .. } => {
                clear_constant(instruction.result, &mut block_constants);
                if let Some(result) = instruction.result {
                    record_intrinsic_refinements(result, &instruction.kind, &mut known_refinements);
                }
            }
            MirInstructionKind::StoreLocation { .. } => {}
        }
        instructions.push(instruction);
    }

    let mut terminator = remap_terminator_aliases(&block.terminator, &block_aliases);
    if let MirTerminatorKind::Branch {
        condition,
        then_target,
        else_target,
    } = terminator.kind
    {
        if then_target == else_target {
            terminator.kind = MirTerminatorKind::Jump {
                target: then_target,
                is_loop_backedge: false,
            };
            summary.canonicalized_same_target_branches += 1;
        } else if let Some(constant) = block_constants.get(&condition).copied() {
            terminator.kind = MirTerminatorKind::Jump {
                target: if constant == 0 {
                    else_target
                } else {
                    then_target
                },
                is_loop_backedge: false,
            };
            summary.folded_constant_branches += 1;
        } else if value_has_known_object_family(condition, &known_refinements) {
            terminator.kind = MirTerminatorKind::Jump {
                target: then_target,
                is_loop_backedge: false,
            };
            summary.folded_constant_branches += 1;
        }
    }

    MirBlock::new(block.id, instructions, terminator)
}

fn optimize_cross_block_refinements(
    function: &MirFunction,
    external_call_targets: &CallTargetFacts,
) -> Result<CrossBlockRefinementResult, IrVerificationError> {
    let incoming_edges = collect_refinement_incoming_edges(function);
    let mut entry_facts = function
        .blocks
        .iter()
        .map(|block| (block.id, RefinementFacts::new()))
        .collect::<BTreeMap<_, _>>();
    let mut exit_facts = entry_facts.clone();
    let mut entry_bounds = function
        .blocks
        .iter()
        .map(|block| (block.id, BoundsFacts::new()))
        .collect::<BTreeMap<_, _>>();
    let mut exit_bounds = entry_bounds.clone();
    let mut entry_constants = function
        .blocks
        .iter()
        .map(|block| (block.id, ConstantFacts::new()))
        .collect::<BTreeMap<_, _>>();
    let mut exit_constants = entry_constants.clone();
    let mut entry_call_targets = function
        .blocks
        .iter()
        .map(|block| (block.id, CallTargetFacts::new()))
        .collect::<BTreeMap<_, _>>();
    let mut exit_call_targets = entry_call_targets.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for block in &function.blocks {
            let entry = compute_block_entry_refinements(block.id, &incoming_edges, &exit_facts);
            if entry_facts.get(&block.id) != Some(&entry) {
                entry_facts.insert(block.id, entry.clone());
                changed = true;
            }
            let exit = compute_block_exit_refinements(block, &entry, &exit_facts);
            if exit_facts.get(&block.id) != Some(&exit) {
                exit_facts.insert(block.id, exit);
                changed = true;
            }
            let entry = compute_block_entry_bounds(block.id, &incoming_edges, &exit_bounds);
            if entry_bounds.get(&block.id) != Some(&entry) {
                entry_bounds.insert(block.id, entry.clone());
                changed = true;
            }
            let exit = compute_block_exit_bounds(block, &entry);
            if exit_bounds.get(&block.id) != Some(&exit) {
                exit_bounds.insert(block.id, exit);
                changed = true;
            }
            let entry = compute_block_entry_constants(block.id, &incoming_edges, &exit_constants);
            if entry_constants.get(&block.id) != Some(&entry) {
                entry_constants.insert(block.id, entry.clone());
                changed = true;
            }
            let exit = compute_block_exit_constants(block, &entry);
            if exit_constants.get(&block.id) != Some(&exit) {
                exit_constants.insert(block.id, exit);
                changed = true;
            }
            let entry = compute_block_entry_call_targets(
                block.id,
                &incoming_edges,
                &exit_call_targets,
                external_call_targets,
            );
            if entry_call_targets.get(&block.id) != Some(&entry) {
                entry_call_targets.insert(block.id, entry.clone());
                changed = true;
            }
            let exit = compute_block_exit_call_targets(block, &entry, &exit_call_targets);
            if exit_call_targets.get(&block.id) != Some(&exit) {
                exit_call_targets.insert(block.id, exit);
                changed = true;
            }
        }
    }

    let mut summary = MirOptimizationSummary::default();
    let mut aliases = BTreeMap::<ValueId, ValueId>::new();
    let mut redundant_refinements = BTreeSet::<(BlockId, usize)>::new();
    let mut redundant_call_target_refinements = BTreeSet::<(BlockId, usize)>::new();
    let mut redundant_bounds_checks = BTreeSet::<(BlockId, usize)>::new();
    let mut folded_branches = BTreeMap::<BlockId, BlockId>::new();
    let mut devirtualized_calls = BTreeMap::<(BlockId, usize), KnownCallTarget>::new();
    for block in &function.blocks {
        let mut facts = entry_facts.get(&block.id).cloned().unwrap_or_default();
        let mut bounds = entry_bounds.get(&block.id).cloned().unwrap_or_default();
        let mut constants = entry_constants.get(&block.id).cloned().unwrap_or_default();
        let mut call_targets = entry_call_targets
            .get(&block.id)
            .cloned()
            .unwrap_or_default();
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            match &instruction.kind {
                MirInstructionKind::ConstantI32(value) => {
                    record_constant(instruction.result, *value, &mut constants);
                }
                MirInstructionKind::BinaryI32 { op, lhs, rhs } => {
                    let lhs_constant = constants.get(lhs).copied();
                    let rhs_constant = constants.get(rhs).copied();
                    if let (Some(lhs_value), Some(rhs_value)) = (lhs_constant, rhs_constant) {
                        record_constant(
                            instruction.result,
                            op.evaluate(lhs_value, rhs_value),
                            &mut constants,
                        );
                    } else {
                        clear_constant(instruction.result, &mut constants);
                    }
                }
                MirInstructionKind::RefineValue { value, refinement } => {
                    if refinement_is_known(*value, *refinement, &facts) {
                        redundant_refinements.insert((block.id, instruction_index));
                        if let Some(result) = instruction.result {
                            aliases.insert(result, resolve_alias(*value, &aliases));
                            copy_known_refinements(*value, result, &mut facts);
                        }
                        if refinement.is_non_null_guard() {
                            summary.elided_non_null_guards += 1;
                        } else {
                            summary.elided_type_guards += 1;
                        }
                        continue;
                    }
                    record_refinement(*value, *refinement, &mut facts);
                    if let Some(result) = instruction.result {
                        copy_known_refinements(*value, result, &mut facts);
                    }
                }
                MirInstructionKind::RefineCallTarget { value, target } => {
                    redundant_call_target_refinements.insert((block.id, instruction_index));
                    if let Some(result) = instruction.result {
                        aliases.insert(result, resolve_alias(*value, &aliases));
                        record_known_call_target(result, *target, &mut call_targets);
                    }
                    record_known_call_target(*value, *target, &mut call_targets);
                    continue;
                }
                MirInstructionKind::CheckBounds { index, length } => {
                    if bounds_check_is_constant_safe(*index, *length, &constants)
                        || bounds_check_is_known(*index, *length, &bounds)
                    {
                        redundant_bounds_checks.insert((block.id, instruction_index));
                        if let Some(result) = instruction.result {
                            aliases.insert(result, resolve_alias(*index, &aliases));
                        }
                        summary.elided_bounds_checks += 1;
                        continue;
                    }
                    record_proven_bounds(*index, *length, &mut bounds);
                }
                MirInstructionKind::Call { target, abi, .. } => {
                    clear_constant(instruction.result, &mut constants);
                    if let CallTarget::Indirect(value) = target {
                        if let Some(known_target) = call_targets.get(value).copied() {
                            if known_target.is_compatible_with_abi(*abi) {
                                devirtualized_calls
                                    .insert((block.id, instruction_index), known_target);
                                record_devirtualized_call(&mut summary, *abi);
                            }
                        }
                    }
                }
                MirInstructionKind::MergeValue { inputs } => {
                    clear_constant(instruction.result, &mut constants);
                    if let Some(result) = instruction.result {
                        let merged = merge_input_refinements(inputs, &exit_facts);
                        insert_refinement_facts(result, merged, &mut facts);
                        if let Some(target) = merge_input_call_targets(inputs, &exit_call_targets) {
                            record_known_call_target(result, target, &mut call_targets);
                        }
                    }
                }
                _ => {
                    clear_constant(instruction.result, &mut constants);
                    if let Some(result) = instruction.result {
                        record_intrinsic_refinements(result, &instruction.kind, &mut facts);
                    }
                }
            }
        }
        if let MirTerminatorKind::Branch {
            condition,
            then_target,
            ..
        } = block.terminator.kind
        {
            if value_has_known_object_family(condition, &facts) {
                folded_branches.insert(block.id, then_target);
                summary.folded_constant_branches += 1;
            }
        }
    }

    if redundant_refinements.is_empty()
        && redundant_call_target_refinements.is_empty()
        && redundant_bounds_checks.is_empty()
        && folded_branches.is_empty()
        && devirtualized_calls.is_empty()
    {
        return Ok(CrossBlockRefinementResult {
            function: function.clone(),
            summary,
        });
    }

    let mut blocks = function
        .blocks
        .iter()
        .map(|block| {
            let instructions = block
                .instructions
                .iter()
                .enumerate()
                .filter_map(|(instruction_index, instruction)| {
                    if redundant_refinements.contains(&(block.id, instruction_index))
                        || redundant_call_target_refinements
                            .contains(&(block.id, instruction_index))
                        || redundant_bounds_checks.contains(&(block.id, instruction_index))
                    {
                        None
                    } else {
                        let mut instruction = remap_instruction_aliases(instruction, &aliases);
                        if let Some(known_target) = devirtualized_calls
                            .get(&(block.id, instruction_index))
                            .copied()
                        {
                            if let MirInstructionKind::Call { target, .. } = &mut instruction.kind {
                                *target = known_target.into_direct_call_target();
                            }
                        }
                        Some(instruction)
                    }
                })
                .collect::<Vec<_>>();
            let mut terminator = remap_terminator_aliases(&block.terminator, &aliases);
            if let Some(target) = folded_branches.get(&block.id).copied() {
                terminator.kind = MirTerminatorKind::Jump {
                    target,
                    is_loop_backedge: false,
                };
            }
            MirBlock::new(block.id, instructions, terminator)
        })
        .collect::<Vec<_>>();
    let reachable = collect_reachable_blocks(function.entry, &blocks);
    summary.removed_unreachable_blocks += blocks.len().saturating_sub(reachable.len());
    blocks.retain(|block| reachable.contains(&block.id));
    let optimized = MirFunction {
        name: function.name.clone(),
        entry: function.entry,
        environment: function.environment.clone(),
        blocks,
    };
    verify_mir_function(&optimized)?;
    Ok(CrossBlockRefinementResult {
        function: optimized,
        summary,
    })
}

fn compute_block_entry_bounds(
    block_id: BlockId,
    incoming_edges: &BTreeMap<BlockId, Vec<IncomingEdge>>,
    exit_bounds: &BTreeMap<BlockId, BoundsFacts>,
) -> BoundsFacts {
    let Some(edges) = incoming_edges.get(&block_id) else {
        return BoundsFacts::new();
    };
    let mut entry = None::<BoundsFacts>;
    for edge in edges {
        let Some(predecessor_bounds) = compute_edge_bounds(edge, exit_bounds) else {
            continue;
        };
        entry = Some(match entry {
            Some(current) => meet_bounds(&current, &predecessor_bounds),
            None => predecessor_bounds,
        });
    }
    entry.unwrap_or_default()
}

fn compute_block_entry_constants(
    block_id: BlockId,
    incoming_edges: &BTreeMap<BlockId, Vec<IncomingEdge>>,
    exit_constants: &BTreeMap<BlockId, ConstantFacts>,
) -> ConstantFacts {
    let Some(edges) = incoming_edges.get(&block_id) else {
        return ConstantFacts::new();
    };
    let mut entry = None::<ConstantFacts>;
    for edge in edges {
        let Some(predecessor_constants) = compute_edge_constants(edge, exit_constants) else {
            continue;
        };
        entry = Some(match entry {
            Some(current) => meet_constants(&current, &predecessor_constants),
            None => predecessor_constants,
        });
    }
    entry.unwrap_or_default()
}

fn compute_block_entry_call_targets(
    block_id: BlockId,
    incoming_edges: &BTreeMap<BlockId, Vec<IncomingEdge>>,
    exit_call_targets: &BTreeMap<BlockId, CallTargetFacts>,
    base_call_targets: &CallTargetFacts,
) -> CallTargetFacts {
    let Some(edges) = incoming_edges.get(&block_id) else {
        return base_call_targets.clone();
    };
    let mut entry = None::<CallTargetFacts>;
    for edge in edges {
        let Some(predecessor_targets) = compute_edge_call_targets(edge, exit_call_targets) else {
            continue;
        };
        entry = Some(match entry {
            Some(current) => meet_call_target_facts(&current, &predecessor_targets),
            None => predecessor_targets,
        });
    }
    let mut entry = entry.unwrap_or_default();
    entry.extend(
        base_call_targets
            .iter()
            .map(|(value, target)| (*value, *target)),
    );
    entry
}

fn compute_edge_bounds(
    edge: &IncomingEdge,
    exit_bounds: &BTreeMap<BlockId, BoundsFacts>,
) -> Option<BoundsFacts> {
    match edge.kind {
        IncomingEdgeKind::Exceptional => Some(BoundsFacts::new()),
        IncomingEdgeKind::Jump
        | IncomingEdgeKind::BranchSuccess { .. }
        | IncomingEdgeKind::BranchFailure { .. } => Some(
            exit_bounds
                .get(&edge.predecessor)
                .cloned()
                .unwrap_or_default(),
        ),
    }
}

fn compute_edge_constants(
    edge: &IncomingEdge,
    exit_constants: &BTreeMap<BlockId, ConstantFacts>,
) -> Option<ConstantFacts> {
    match edge.kind {
        IncomingEdgeKind::Exceptional => Some(ConstantFacts::new()),
        IncomingEdgeKind::Jump
        | IncomingEdgeKind::BranchSuccess { .. }
        | IncomingEdgeKind::BranchFailure { .. } => Some(
            exit_constants
                .get(&edge.predecessor)
                .cloned()
                .unwrap_or_default(),
        ),
    }
}

fn compute_edge_call_targets(
    edge: &IncomingEdge,
    exit_call_targets: &BTreeMap<BlockId, CallTargetFacts>,
) -> Option<CallTargetFacts> {
    match edge.kind {
        IncomingEdgeKind::Exceptional => Some(CallTargetFacts::new()),
        IncomingEdgeKind::Jump
        | IncomingEdgeKind::BranchSuccess { .. }
        | IncomingEdgeKind::BranchFailure { .. } => Some(
            exit_call_targets
                .get(&edge.predecessor)
                .cloned()
                .unwrap_or_default(),
        ),
    }
}

fn collect_refinement_incoming_edges(
    function: &MirFunction,
) -> BTreeMap<BlockId, Vec<IncomingEdge>> {
    let mut incoming = function
        .blocks
        .iter()
        .map(|block| (block.id, Vec::new()))
        .collect::<BTreeMap<_, _>>();
    for block in &function.blocks {
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => {
                incoming.entry(target).or_default().push(IncomingEdge {
                    predecessor: block.id,
                    kind: IncomingEdgeKind::Jump,
                })
            }
            MirTerminatorKind::Branch {
                condition,
                then_target,
                else_target,
                ..
            } => {
                incoming.entry(then_target).or_default().push(IncomingEdge {
                    predecessor: block.id,
                    kind: IncomingEdgeKind::BranchSuccess { condition },
                });
                incoming.entry(else_target).or_default().push(IncomingEdge {
                    predecessor: block.id,
                    kind: IncomingEdgeKind::BranchFailure { condition },
                });
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
        for instruction in &block.instructions {
            if let Some(unwind) = instruction.effects.exception.unwind_target() {
                incoming.entry(unwind).or_default().push(IncomingEdge {
                    predecessor: block.id,
                    kind: IncomingEdgeKind::Exceptional,
                });
            }
        }
    }
    incoming
}

fn compute_block_entry_refinements(
    block_id: BlockId,
    incoming_edges: &BTreeMap<BlockId, Vec<IncomingEdge>>,
    exit_facts: &BTreeMap<BlockId, RefinementFacts>,
) -> RefinementFacts {
    let Some(edges) = incoming_edges.get(&block_id) else {
        return RefinementFacts::new();
    };
    let mut entry = None::<RefinementFacts>;
    for edge in edges {
        let Some(predecessor_facts) = compute_edge_refinements(edge, exit_facts) else {
            continue;
        };
        entry = Some(match entry {
            Some(current) => meet_refinement_facts(&current, &predecessor_facts),
            None => predecessor_facts,
        });
    }
    entry.unwrap_or_default()
}

fn compute_edge_refinements(
    edge: &IncomingEdge,
    exit_facts: &BTreeMap<BlockId, RefinementFacts>,
) -> Option<RefinementFacts> {
    let mut facts = match edge.kind {
        IncomingEdgeKind::Exceptional => return Some(RefinementFacts::new()),
        IncomingEdgeKind::Jump
        | IncomingEdgeKind::BranchSuccess { .. }
        | IncomingEdgeKind::BranchFailure { .. } => exit_facts
            .get(&edge.predecessor)
            .cloned()
            .unwrap_or_default(),
    };
    match edge.kind {
        IncomingEdgeKind::Jump | IncomingEdgeKind::Exceptional => Some(facts),
        IncomingEdgeKind::BranchSuccess { condition } => {
            record_refinement(condition, ValueRefinement::NonNull, &mut facts);
            Some(facts)
        }
        IncomingEdgeKind::BranchFailure { condition } => {
            if value_has_known_object_family(condition, &facts) {
                None
            } else {
                Some(facts)
            }
        }
    }
}

fn compute_block_exit_refinements(
    block: &MirBlock,
    entry_facts: &RefinementFacts,
    predecessor_exit_facts: &BTreeMap<BlockId, RefinementFacts>,
) -> RefinementFacts {
    let mut facts = entry_facts.clone();
    for instruction in &block.instructions {
        match &instruction.kind {
            MirInstructionKind::RefineValue { value, refinement } => {
                record_refinement(*value, *refinement, &mut facts);
                if let Some(result) = instruction.result {
                    copy_known_refinements(*value, result, &mut facts);
                }
            }
            MirInstructionKind::MergeValue { inputs } => {
                if let Some(result) = instruction.result {
                    let merged = merge_input_refinements(inputs, predecessor_exit_facts);
                    insert_refinement_facts(result, merged, &mut facts);
                }
            }
            _ => {
                if let Some(result) = instruction.result {
                    record_intrinsic_refinements(result, &instruction.kind, &mut facts);
                }
            }
        }
    }
    facts
}

fn compute_block_exit_bounds(block: &MirBlock, entry_bounds: &BoundsFacts) -> BoundsFacts {
    let mut bounds = entry_bounds.clone();
    for instruction in &block.instructions {
        if let MirInstructionKind::CheckBounds { index, length } = instruction.kind {
            record_proven_bounds(index, length, &mut bounds);
        }
    }
    bounds
}

fn compute_block_exit_constants(
    block: &MirBlock,
    entry_constants: &ConstantFacts,
) -> ConstantFacts {
    let mut constants = entry_constants.clone();
    for instruction in &block.instructions {
        match &instruction.kind {
            MirInstructionKind::ConstantI32(value) => {
                record_constant(instruction.result, *value, &mut constants);
            }
            MirInstructionKind::BinaryI32 { op, lhs, rhs } => {
                let lhs_constant = constants.get(lhs).copied();
                let rhs_constant = constants.get(rhs).copied();
                if let (Some(lhs_value), Some(rhs_value)) = (lhs_constant, rhs_constant) {
                    record_constant(
                        instruction.result,
                        op.evaluate(lhs_value, rhs_value),
                        &mut constants,
                    );
                } else {
                    clear_constant(instruction.result, &mut constants);
                }
            }
            _ => clear_constant(instruction.result, &mut constants),
        }
    }
    constants
}

fn compute_block_exit_call_targets(
    block: &MirBlock,
    entry_call_targets: &CallTargetFacts,
    predecessor_exit_call_targets: &BTreeMap<BlockId, CallTargetFacts>,
) -> CallTargetFacts {
    let mut call_targets = entry_call_targets.clone();
    for instruction in &block.instructions {
        match &instruction.kind {
            MirInstructionKind::RefineCallTarget { value, target } => {
                record_known_call_target(*value, *target, &mut call_targets);
                if let Some(result) = instruction.result {
                    record_known_call_target(result, *target, &mut call_targets);
                }
            }
            MirInstructionKind::MergeValue { inputs } => {
                if let Some(result) = instruction.result {
                    if let Some(target) =
                        merge_input_call_targets(inputs, predecessor_exit_call_targets)
                    {
                        record_known_call_target(result, target, &mut call_targets);
                    }
                }
            }
            _ => {}
        }
    }
    call_targets
}

fn merge_input_refinements(
    inputs: &[(BlockId, ValueId)],
    predecessor_exit_facts: &BTreeMap<BlockId, RefinementFacts>,
) -> BTreeSet<ValueRefinement> {
    let mut merged = None::<BTreeSet<ValueRefinement>>;
    for (predecessor, value) in inputs {
        let input_facts = predecessor_exit_facts
            .get(predecessor)
            .and_then(|facts| facts.get(value).cloned())
            .unwrap_or_default();
        merged = Some(match merged {
            Some(current) => current
                .intersection(&input_facts)
                .copied()
                .collect::<BTreeSet<_>>(),
            None => input_facts,
        });
    }
    merged.unwrap_or_default()
}

fn merge_input_call_targets(
    inputs: &[(BlockId, ValueId)],
    predecessor_exit_call_targets: &BTreeMap<BlockId, CallTargetFacts>,
) -> Option<KnownCallTarget> {
    let mut merged = None::<KnownCallTarget>;
    for (predecessor, value) in inputs {
        let input_target = predecessor_exit_call_targets
            .get(predecessor)
            .and_then(|facts| facts.get(value).copied())?;
        merged = Some(match merged {
            Some(current) if current == input_target => current,
            Some(_) => return None,
            None => input_target,
        });
    }
    merged
}

fn meet_refinement_facts(lhs: &RefinementFacts, rhs: &RefinementFacts) -> RefinementFacts {
    lhs.iter()
        .filter_map(|(value, lhs_facts)| {
            let rhs_facts = rhs.get(value)?;
            let facts = lhs_facts
                .intersection(rhs_facts)
                .copied()
                .collect::<BTreeSet<_>>();
            if facts.is_empty() {
                None
            } else {
                Some((*value, facts))
            }
        })
        .collect()
}

fn meet_call_target_facts(lhs: &CallTargetFacts, rhs: &CallTargetFacts) -> CallTargetFacts {
    lhs.iter()
        .filter_map(|(value, lhs_target)| match rhs.get(value).copied() {
            Some(rhs_target) if rhs_target == *lhs_target => Some((*value, *lhs_target)),
            _ => None,
        })
        .collect()
}

fn record_intrinsic_refinements(
    value: ValueId,
    kind: &MirInstructionKind,
    known_refinements: &mut BTreeMap<ValueId, BTreeSet<ValueRefinement>>,
) {
    match kind {
        MirInstructionKind::MaterializeEnvironment { .. } => {
            record_refinement(
                value,
                ValueRefinement::ObjectFamily(super::ir::AllocationFamily::Environment),
                known_refinements,
            );
        }
        MirInstructionKind::Allocate { family, .. } => {
            record_refinement(
                value,
                ValueRefinement::ObjectFamily(*family),
                known_refinements,
            );
        }
        MirInstructionKind::CreateClosure { .. } => {
            record_refinement(
                value,
                ValueRefinement::ObjectFamily(super::ir::AllocationFamily::Callable),
                known_refinements,
            );
        }
        MirInstructionKind::CreateAsyncActivation { .. } => {
            record_refinement(
                value,
                ValueRefinement::ObjectFamily(super::ir::AllocationFamily::AsyncActivation),
                known_refinements,
            );
        }
        MirInstructionKind::CreateGeneratorObject { .. } => {
            record_refinement(
                value,
                ValueRefinement::ObjectFamily(super::ir::AllocationFamily::GeneratorObject),
                known_refinements,
            );
        }
        MirInstructionKind::LoadArgument { .. }
        | MirInstructionKind::ConstantF64(_)
        | MirInstructionKind::BinaryF64 { .. }
        | MirInstructionKind::CompareF64 { .. }
        | MirInstructionKind::NegF64 { .. }
        | MirInstructionKind::TruthyF64 { .. }
        | MirInstructionKind::ToInt32F64 { .. }
        | MirInstructionKind::I32ToF64 { .. }
        | MirInstructionKind::U32ToF64 { .. }
        | MirInstructionKind::ConstantI32(_)
        | MirInstructionKind::BinaryI32 { .. }
        | MirInstructionKind::RefineValue { .. }
        | MirInstructionKind::RefineCallTarget { .. }
        | MirInstructionKind::CheckBounds { .. }
        | MirInstructionKind::MergeValue { .. }
        | MirInstructionKind::LoadLocation { .. }
        | MirInstructionKind::StoreLocation { .. }
        | MirInstructionKind::Await { .. }
        | MirInstructionKind::Yield { .. }
        | MirInstructionKind::Call { .. } => {}
    }
}

fn record_refinement(
    value: ValueId,
    refinement: ValueRefinement,
    known_refinements: &mut BTreeMap<ValueId, BTreeSet<ValueRefinement>>,
) {
    insert_refinement_facts(
        value,
        expanded_refinement_facts(refinement),
        known_refinements,
    );
}

fn insert_refinement_facts(
    value: ValueId,
    refinements: BTreeSet<ValueRefinement>,
    known_refinements: &mut RefinementFacts,
) {
    if refinements.is_empty() {
        return;
    }
    known_refinements
        .entry(value)
        .or_default()
        .extend(refinements);
}

fn copy_known_refinements(
    source: ValueId,
    target: ValueId,
    known_refinements: &mut RefinementFacts,
) {
    let Some(refinements) = known_refinements.get(&source).cloned() else {
        return;
    };
    insert_refinement_facts(target, refinements, known_refinements);
}

fn record_known_call_target(
    value: ValueId,
    target: KnownCallTarget,
    known_call_targets: &mut CallTargetFacts,
) {
    known_call_targets.insert(value, target);
}

fn expanded_refinement_facts(refinement: ValueRefinement) -> BTreeSet<ValueRefinement> {
    match refinement {
        ValueRefinement::NonNull => BTreeSet::from([ValueRefinement::NonNull]),
        ValueRefinement::HeapObject => {
            BTreeSet::from([ValueRefinement::NonNull, ValueRefinement::HeapObject])
        }
        ValueRefinement::ObjectFamily(family) => BTreeSet::from([
            ValueRefinement::NonNull,
            ValueRefinement::HeapObject,
            ValueRefinement::ObjectFamily(family),
        ]),
    }
}

fn refinement_is_known(
    value: ValueId,
    refinement: ValueRefinement,
    known_refinements: &BTreeMap<ValueId, BTreeSet<ValueRefinement>>,
) -> bool {
    known_refinements
        .get(&value)
        .map(|facts| facts.iter().copied().any(|fact| fact.implies(refinement)))
        .unwrap_or(false)
}

fn value_has_known_object_family(value: ValueId, known_refinements: &RefinementFacts) -> bool {
    known_refinements
        .get(&value)
        .map(|facts| {
            facts
                .iter()
                .any(|fact| matches!(fact, ValueRefinement::ObjectFamily(_)))
        })
        .unwrap_or(false)
}

fn record_devirtualized_call(summary: &mut MirOptimizationSummary, abi: CallAbi) {
    match abi {
        CallAbi::Managed => summary.devirtualized_managed_calls += 1,
        CallAbi::JitEntry => summary.devirtualized_jit_entry_calls += 1,
        CallAbi::JitCallback => summary.devirtualized_jit_callback_calls += 1,
        CallAbi::RuntimeNoSafepoint | CallAbi::RuntimeSafepoint | CallAbi::Foreign => {}
    }
}

fn record_proven_bounds(index: ValueId, length: ValueId, known_bounds: &mut BoundsFacts) {
    known_bounds.insert(BoundsCheckFact { index, length });
}

fn bounds_check_is_known(index: ValueId, length: ValueId, known_bounds: &BoundsFacts) -> bool {
    known_bounds.contains(&BoundsCheckFact { index, length })
}

fn bounds_check_is_constant_safe(
    index: ValueId,
    length: ValueId,
    block_constants: &BTreeMap<ValueId, i32>,
) -> bool {
    let Some(index) = block_constants.get(&index).copied() else {
        return false;
    };
    let Some(length) = block_constants.get(&length).copied() else {
        return false;
    };
    index >= 0 && length > 0 && index < length
}

fn meet_bounds(lhs: &BoundsFacts, rhs: &BoundsFacts) -> BoundsFacts {
    lhs.intersection(rhs).copied().collect()
}

fn meet_constants(lhs: &ConstantFacts, rhs: &ConstantFacts) -> ConstantFacts {
    lhs.iter()
        .filter_map(|(value, lhs_constant)| match rhs.get(value) {
            Some(rhs_constant) if rhs_constant == lhs_constant => Some((*value, *lhs_constant)),
            _ => None,
        })
        .collect()
}

fn canonicalize_jump_terminator(
    block: &mut MirBlock,
    snapshot: &[MirBlock],
    block_index: &BTreeMap<BlockId, usize>,
    summary: &mut MirOptimizationSummary,
) {
    let (initial_target, initial_backedge) = match block.terminator.kind {
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge,
        } => (target, is_loop_backedge),
        _ => return,
    };

    let mut target = initial_target;
    let mut is_loop_backedge = initial_backedge;
    let mut safepoint = block.terminator.effects.safepoint;
    let mut threaded = 0;
    let mut visited = BTreeSet::new();
    while visited.insert(target) {
        let Some(next_block) = block_index
            .get(&target)
            .and_then(|index| snapshot.get(*index))
        else {
            break;
        };
        if !can_thread_through(next_block) {
            break;
        }

        let MirTerminatorKind::Jump {
            target: next_target,
            is_loop_backedge: next_backedge,
        } = next_block.terminator.kind
        else {
            break;
        };

        target = next_target;
        is_loop_backedge |= next_backedge;
        safepoint = merge_jump_safepoints(safepoint, next_block.terminator.effects.safepoint);
        threaded += 1;
    }

    if threaded > 0 {
        block.terminator.kind = MirTerminatorKind::Jump {
            target,
            is_loop_backedge,
        };
        block.terminator.effects.safepoint = safepoint;
        summary.threaded_jumps += threaded;
    }
}

fn can_thread_through(block: &MirBlock) -> bool {
    block.instructions.is_empty()
        && matches!(block.terminator.kind, MirTerminatorKind::Jump { .. })
        && matches!(
            block.terminator.effects.exception,
            ExceptionBehavior::Infallible
        )
        && matches!(
            block.terminator.effects.allocation,
            AllocationBehavior::None
        )
        && matches!(block.terminator.effects.barrier, WriteBarrierPlan::None)
}

fn merge_jump_safepoints(lhs: SafepointBehavior, rhs: SafepointBehavior) -> SafepointBehavior {
    if matches!(
        lhs,
        SafepointBehavior::LoopBackedge
            | SafepointBehavior::Call
            | SafepointBehavior::AllocationSlowPath
    ) {
        lhs
    } else if matches!(
        rhs,
        SafepointBehavior::LoopBackedge
            | SafepointBehavior::Call
            | SafepointBehavior::AllocationSlowPath
            | SafepointBehavior::ExplicitPoll
    ) {
        rhs
    } else {
        lhs
    }
}

fn collect_reachable_blocks(entry: BlockId, blocks: &[MirBlock]) -> BTreeSet<BlockId> {
    let block_index = blocks
        .iter()
        .enumerate()
        .map(|(index, block)| (block.id, index))
        .collect::<BTreeMap<_, _>>();
    let mut reachable = BTreeSet::new();
    let mut worklist = vec![entry];
    while let Some(block_id) = worklist.pop() {
        if !reachable.insert(block_id) {
            continue;
        }
        let Some(block) = block_index
            .get(&block_id)
            .and_then(|index| blocks.get(*index))
        else {
            continue;
        };
        for instruction in &block.instructions {
            if let Some(unwind_target) = instruction.effects.exception.unwind_target() {
                worklist.push(unwind_target);
            }
        }
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => worklist.push(target),
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                worklist.push(then_target);
                worklist.push(else_target);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
    }
    reachable
}

fn record_constant(result: Option<ValueId>, value: i32, constants: &mut BTreeMap<ValueId, i32>) {
    if let Some(result) = result {
        constants.insert(result, value);
    }
}

fn clear_constant(result: Option<ValueId>, constants: &mut BTreeMap<ValueId, i32>) {
    if let Some(result) = result {
        constants.remove(&result);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineRejectionReason {
    Environment,
    ControlFlow,
    Effects,
    Budget,
    Arguments,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineExpansion {
    instructions: Vec<MirInstruction>,
    return_value: Option<ValueId>,
    inserted_poll: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InlineExpansionDecision {
    Inline(InlineExpansion),
    Reject(InlineRejectionReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinearInlineTrace {
    block_ids: Vec<BlockId>,
    return_value: Option<ValueId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BranchingInlineTrace {
    block_ids: BTreeSet<BlockId>,
    expanded_instruction_cost: usize,
    return_blocks: usize,
    throw_blocks: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BranchingInlineSplice {
    entry_block: BlockId,
    blocks: Vec<MirBlock>,
    inserted_poll: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BranchingInlineDecision {
    Inline(BranchingInlineSplice),
    Reject(InlineRejectionReason),
}

#[derive(Clone, Copy)]
struct LandingPadCloneContext<'a> {
    block_index: &'a BTreeMap<BlockId, &'a MirBlock>,
    entry_block: BlockId,
    inherited_values: &'a BTreeMap<ValueId, ValueId>,
    predecessor: BlockId,
}

fn remap_inlined_debug_site(
    debug_site: &Option<DebugSite>,
    call_site: Option<&DebugSite>,
) -> Option<DebugSite> {
    let mut debug_site = debug_site.clone()?;
    if let Some(call_site) = call_site {
        debug_site.inline_stack.push(InlineCallFrame::new(
            call_site.frame.clone(),
            call_site.location,
        ));
        debug_site
            .inline_stack
            .extend(call_site.inline_stack.iter().cloned());
    }
    Some(debug_site)
}

fn build_inline_expansion(
    caller: &MirFunction,
    call: &MirInstruction,
    callee: &MirFunction,
    config: MirInliningConfig,
    next_value_id: &mut u32,
) -> Result<InlineExpansionDecision, IrVerificationError> {
    if callee.environment != EnvironmentContract::default() {
        return Ok(InlineExpansionDecision::Reject(
            InlineRejectionReason::Environment,
        ));
    }

    if callee.effect_summary().may_throw {
        return Ok(InlineExpansionDecision::Reject(
            InlineRejectionReason::Effects,
        ));
    }

    let inline_trace = match collect_linear_inline_trace(callee) {
        Ok(trace) => trace,
        Err(reason) => return Ok(InlineExpansionDecision::Reject(reason)),
    };
    let block_index = callee
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<BTreeMap<_, _>>();

    let inline_cost = count_non_argument_instructions(&inline_trace.block_ids, &block_index);
    if inline_cost > config.max_instructions || inline_cost == 0 && config.max_instructions == 0 {
        return Ok(InlineExpansionDecision::Reject(
            InlineRejectionReason::Budget,
        ));
    }

    let MirInstructionKind::Call { args, .. } = &call.kind else {
        return Ok(InlineExpansionDecision::Reject(
            InlineRejectionReason::ControlFlow,
        ));
    };
    if args.len() > config.max_arguments {
        return Ok(InlineExpansionDecision::Reject(
            InlineRejectionReason::Arguments,
        ));
    }

    let instruction_capacity = inline_trace
        .block_ids
        .iter()
        .filter_map(|block_id| block_index.get(block_id))
        .map(|block| block.instructions.len())
        .sum();
    let mut cloned_instructions = Vec::with_capacity(instruction_capacity);
    let mut remapped_values = BTreeMap::<ValueId, ValueId>::new();
    let mut contains_safepoint = false;

    for block_id in &inline_trace.block_ids {
        let Some(block) = block_index.get(block_id) else {
            return Ok(InlineExpansionDecision::Reject(
                InlineRejectionReason::ControlFlow,
            ));
        };
        for instruction in &block.instructions {
            match &instruction.kind {
                MirInstructionKind::LoadArgument { index } => {
                    let Some(argument) = args.get(*index).copied() else {
                        return Ok(InlineExpansionDecision::Reject(
                            InlineRejectionReason::Arguments,
                        ));
                    };
                    let Some(result) = instruction.result else {
                        return Ok(InlineExpansionDecision::Reject(
                            InlineRejectionReason::ControlFlow,
                        ));
                    };
                    remapped_values.insert(result, argument);
                }
                _ => {
                    let kind =
                        match clone_inlined_instruction_kind(&instruction.kind, &remapped_values) {
                            Some(kind) => kind,
                            None => {
                                return Ok(InlineExpansionDecision::Reject(
                                    InlineRejectionReason::ControlFlow,
                                ));
                            }
                        };
                    let result = if let Some(original) = instruction.result {
                        let fresh = allocate_value_id(next_value_id, &caller.name)?;
                        remapped_values.insert(original, fresh);
                        Some(fresh)
                    } else {
                        None
                    };
                    contains_safepoint |= !instruction.effects.safepoint.is_none();
                    let mut cloned_instruction =
                        MirInstruction::new(result, kind, instruction.effects);
                    if let Some(debug_site) =
                        remap_inlined_debug_site(&instruction.debug_site, call.debug_site.as_ref())
                    {
                        cloned_instruction = cloned_instruction.with_debug_site(debug_site);
                    }
                    cloned_instructions.push(cloned_instruction);
                }
            }
        }
    }

    let return_value = match inline_trace.return_value {
        Some(value) => match remapped_values.get(&value).copied() {
            Some(value) => Some(value),
            None => {
                return Ok(InlineExpansionDecision::Reject(
                    InlineRejectionReason::ControlFlow,
                ));
            }
        },
        None => None,
    };
    if call.result.is_some() && return_value.is_none() {
        return Ok(InlineExpansionDecision::Reject(
            InlineRejectionReason::ControlFlow,
        ));
    }

    let inserted_poll = !call.effects.safepoint.is_none() && !contains_safepoint;
    if inserted_poll {
        let poll_result = allocate_value_id(next_value_id, &caller.name)?;
        let mut poll = MirInstruction::new(
            Some(poll_result),
            MirInstructionKind::ConstantI32(0),
            EffectBundle::default().with_safepoint(SafepointBehavior::ExplicitPoll),
        );
        if let Some(debug_site) = call.debug_site.clone() {
            poll = poll.with_debug_site(debug_site);
        }
        cloned_instructions.insert(0, poll);
    }

    Ok(InlineExpansionDecision::Inline(InlineExpansion {
        instructions: cloned_instructions,
        return_value,
        inserted_poll,
    }))
}

fn collect_linear_inline_trace(
    callee: &MirFunction,
) -> Result<LinearInlineTrace, InlineRejectionReason> {
    let block_index = callee
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<BTreeMap<_, _>>();
    let mut block_ids = Vec::with_capacity(callee.blocks.len());
    let mut visited = BTreeSet::new();
    let mut current = callee.entry;

    loop {
        let Some(block) = block_index.get(&current) else {
            return Err(InlineRejectionReason::ControlFlow);
        };
        if !visited.insert(current) {
            return Err(InlineRejectionReason::ControlFlow);
        }
        verify_inline_terminator_effects(&block.terminator)?;

        block_ids.push(current);
        match block.terminator.kind {
            MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            } => {
                if is_loop_backedge {
                    return Err(InlineRejectionReason::ControlFlow);
                }
                if !matches!(block.terminator.effects.safepoint, SafepointBehavior::None) {
                    return Err(InlineRejectionReason::Effects);
                }
                current = target;
            }
            MirTerminatorKind::Return { value } => {
                if !matches!(block.terminator.effects.safepoint, SafepointBehavior::None) {
                    return Err(InlineRejectionReason::Effects);
                }
                return Ok(LinearInlineTrace {
                    block_ids,
                    return_value: value,
                });
            }
            MirTerminatorKind::Branch { .. } | MirTerminatorKind::Throw { .. } => {
                return Err(InlineRejectionReason::ControlFlow);
            }
        }
    }
}

fn build_branching_inline_splice(
    caller: &MirFunction,
    caller_block: &MirBlock,
    call_index: usize,
    call: &MirInstruction,
    callee: &MirFunction,
    config: MirInliningConfig,
    caller_aliases: &BTreeMap<ValueId, ValueId>,
    next_value_id: &mut u32,
    next_block_id: &mut u32,
) -> Result<BranchingInlineDecision, IrVerificationError> {
    if callee.environment != EnvironmentContract::default() {
        return Ok(BranchingInlineDecision::Reject(
            InlineRejectionReason::Environment,
        ));
    }

    let caller_unwind_target = call.effects.exception.unwind_target();
    let inline_trace = match collect_branching_inline_trace_from_entry(
        callee,
        callee.entry,
        caller_unwind_target.is_some(),
    ) {
        Ok(trace) => trace,
        Err(reason) => return Ok(BranchingInlineDecision::Reject(reason)),
    };
    let MirInstructionKind::Call { args, .. } = &call.kind else {
        return Ok(BranchingInlineDecision::Reject(
            InlineRejectionReason::ControlFlow,
        ));
    };
    if args.len() > config.max_arguments {
        return Ok(BranchingInlineDecision::Reject(
            InlineRejectionReason::Arguments,
        ));
    }

    let suffix_instructions = caller_block.instructions[(call_index + 1)..]
        .iter()
        .map(|instruction| remap_instruction_aliases(instruction, caller_aliases))
        .collect::<Vec<_>>();
    let suffix_terminator = remap_terminator_aliases(&caller_block.terminator, caller_aliases);

    let escaping_values = suffix_instructions
        .iter()
        .filter_map(|instruction| instruction.result)
        .chain(call.result)
        .collect::<BTreeSet<_>>();
    if values_used_outside_block(caller, caller_block.id, &escaping_values) {
        return Ok(BranchingInlineDecision::Reject(
            InlineRejectionReason::ControlFlow,
        ));
    }

    let caller_block_index = caller
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<BTreeMap<_, _>>();
    let landing_pad_trace = if let Some(unwind) = caller_unwind_target {
        let trace = match collect_branching_inline_trace_from_entry(caller, unwind, true) {
            Ok(trace) => trace,
            Err(reason) => return Ok(BranchingInlineDecision::Reject(reason)),
        };
        let landing_values = caller
            .blocks
            .iter()
            .filter(|block| trace.block_ids.contains(&block.id))
            .flat_map(|block| &block.instructions)
            .filter_map(|instruction| instruction.result)
            .collect::<BTreeSet<_>>();
        if values_used_outside_blocks(caller, &trace.block_ids, &landing_values) {
            return Ok(BranchingInlineDecision::Reject(
                InlineRejectionReason::ControlFlow,
            ));
        }
        Some(trace)
    } else {
        None
    };

    let suffix_cost = suffix_instructions
        .iter()
        .filter(|instruction| !matches!(instruction.kind, MirInstructionKind::LoadArgument { .. }))
        .count();
    let landing_cost = landing_pad_trace
        .as_ref()
        .map(|trace| trace.expanded_instruction_cost)
        .unwrap_or(0);
    let inline_cost = inline_trace
        .expanded_instruction_cost
        .saturating_add(suffix_cost.saturating_mul(inline_trace.return_blocks.saturating_sub(1)))
        .saturating_add(landing_cost.saturating_mul(inline_trace.throw_blocks));
    if inline_cost > config.max_instructions || inline_cost == 0 && config.max_instructions == 0 {
        return Ok(BranchingInlineDecision::Reject(
            InlineRejectionReason::Budget,
        ));
    }

    let block_index = callee
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<BTreeMap<_, _>>();
    let landing_pad = caller_unwind_target.map(|unwind| LandingPadCloneContext {
        block_index: &caller_block_index,
        entry_block: unwind,
        inherited_values: caller_aliases,
        predecessor: caller_block.id,
    });
    let mut cloned_blocks = Vec::new();
    let mut contains_safepoint = false;
    let Some(entry_block) = clone_branching_inline_path(
        caller,
        &block_index,
        callee.entry,
        call.debug_site.as_ref(),
        args,
        &suffix_instructions,
        &suffix_terminator,
        call.result,
        None,
        &BTreeMap::new(),
        next_value_id,
        next_block_id,
        &mut cloned_blocks,
        &mut contains_safepoint,
        landing_pad.as_ref(),
    )?
    else {
        return Ok(BranchingInlineDecision::Reject(
            InlineRejectionReason::ControlFlow,
        ));
    };

    let inserted_poll = !call.effects.safepoint.is_none() && !contains_safepoint;
    if inserted_poll {
        let poll_result = allocate_value_id(next_value_id, &caller.name)?;
        let Some(entry_block) = cloned_blocks
            .iter_mut()
            .find(|block| block.id == entry_block)
        else {
            return Ok(BranchingInlineDecision::Reject(
                InlineRejectionReason::ControlFlow,
            ));
        };
        let mut poll = MirInstruction::new(
            Some(poll_result),
            MirInstructionKind::ConstantI32(0),
            EffectBundle::default().with_safepoint(SafepointBehavior::ExplicitPoll),
        );
        if let Some(debug_site) = call.debug_site.clone() {
            poll = poll.with_debug_site(debug_site);
        }
        entry_block.instructions.insert(0, poll);
    }

    if let Some(entry_index) = cloned_blocks
        .iter()
        .position(|block| block.id == entry_block)
    {
        cloned_blocks.swap(0, entry_index);
    }

    Ok(BranchingInlineDecision::Inline(BranchingInlineSplice {
        entry_block,
        blocks: cloned_blocks,
        inserted_poll,
    }))
}

fn collect_branching_inline_trace_from_entry(
    function: &MirFunction,
    entry: BlockId,
    allow_throw: bool,
) -> Result<BranchingInlineTrace, InlineRejectionReason> {
    let block_index = function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<BTreeMap<_, _>>();
    let mut active = BTreeSet::new();
    let mut block_ids = BTreeSet::new();
    let mut expanded_instruction_cost = 0usize;
    let mut return_blocks = 0usize;
    let mut throw_blocks = 0usize;

    fn walk(
        current: BlockId,
        block_index: &BTreeMap<BlockId, &MirBlock>,
        active: &mut BTreeSet<BlockId>,
        block_ids: &mut BTreeSet<BlockId>,
        expanded_instruction_cost: &mut usize,
        return_blocks: &mut usize,
        throw_blocks: &mut usize,
        allow_throw: bool,
    ) -> Result<(), InlineRejectionReason> {
        let Some(block) = block_index.get(&current) else {
            return Err(InlineRejectionReason::ControlFlow);
        };
        if !active.insert(current) {
            return Err(InlineRejectionReason::ControlFlow);
        }
        block_ids.insert(current);
        verify_inline_terminator_effects(&block.terminator)?;
        *expanded_instruction_cost = expanded_instruction_cost.saturating_add(
            block
                .instructions
                .iter()
                .filter(|instruction| {
                    !matches!(instruction.kind, MirInstructionKind::LoadArgument { .. })
                })
                .count(),
        );
        for instruction in &block.instructions {
            if let Some(unwind) = instruction.effects.exception.unwind_target() {
                walk(
                    unwind,
                    block_index,
                    active,
                    block_ids,
                    expanded_instruction_cost,
                    return_blocks,
                    throw_blocks,
                    allow_throw,
                )?;
            }
        }

        let result = match block.terminator.kind {
            MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            } => {
                if is_loop_backedge {
                    Err(InlineRejectionReason::ControlFlow)
                } else {
                    walk(
                        target,
                        block_index,
                        active,
                        block_ids,
                        expanded_instruction_cost,
                        return_blocks,
                        throw_blocks,
                        allow_throw,
                    )
                }
            }
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                walk(
                    then_target,
                    block_index,
                    active,
                    block_ids,
                    expanded_instruction_cost,
                    return_blocks,
                    throw_blocks,
                    allow_throw,
                )?;
                walk(
                    else_target,
                    block_index,
                    active,
                    block_ids,
                    expanded_instruction_cost,
                    return_blocks,
                    throw_blocks,
                    allow_throw,
                )
            }
            MirTerminatorKind::Return { .. } => {
                *return_blocks += 1;
                Ok(())
            }
            MirTerminatorKind::Throw { .. } if allow_throw => {
                *throw_blocks += 1;
                Ok(())
            }
            MirTerminatorKind::Throw { .. } => Err(InlineRejectionReason::ControlFlow),
        };
        active.remove(&current);
        result
    }

    walk(
        entry,
        &block_index,
        &mut active,
        &mut block_ids,
        &mut expanded_instruction_cost,
        &mut return_blocks,
        &mut throw_blocks,
        allow_throw,
    )?;
    if return_blocks == 0 && throw_blocks == 0 {
        return Err(InlineRejectionReason::ControlFlow);
    }
    Ok(BranchingInlineTrace {
        block_ids,
        expanded_instruction_cost,
        return_blocks,
        throw_blocks,
    })
}

fn clone_branching_inline_path(
    caller: &MirFunction,
    block_index: &BTreeMap<BlockId, &MirBlock>,
    current: BlockId,
    inline_call_site: Option<&DebugSite>,
    args: &[ValueId],
    suffix_instructions: &[MirInstruction],
    suffix_terminator: &MirTerminator,
    call_result: Option<ValueId>,
    incoming_predecessor: Option<BlockId>,
    inherited_values: &BTreeMap<ValueId, ValueId>,
    next_value_id: &mut u32,
    next_block_id: &mut u32,
    cloned_blocks: &mut Vec<MirBlock>,
    contains_safepoint: &mut bool,
    landing_pad: Option<&LandingPadCloneContext<'_>>,
) -> Result<Option<BlockId>, IrVerificationError> {
    let Some(block) = block_index.get(&current) else {
        return Ok(None);
    };

    let cloned_id = allocate_block_id(next_block_id, &caller.name)?;
    let mut remapped_values = inherited_values.clone();
    let mut instructions = Vec::with_capacity(block.instructions.len() + suffix_instructions.len());
    for instruction in &block.instructions {
        match &instruction.kind {
            MirInstructionKind::LoadArgument { index } => {
                let Some(argument) = args.get(*index).copied() else {
                    return Ok(None);
                };
                let Some(result) = instruction.result else {
                    return Ok(None);
                };
                remapped_values.insert(result, argument);
            }
            MirInstructionKind::MergeValue { inputs } => {
                let Some(predecessor) = incoming_predecessor else {
                    return Ok(None);
                };
                let Some(merged_value) =
                    resolve_branch_merge_input(inputs, predecessor, &remapped_values)
                else {
                    return Ok(None);
                };
                let Some(result) = instruction.result else {
                    return Ok(None);
                };
                remapped_values.insert(result, merged_value);
            }
            _ => {
                let Some(exception) = clone_inline_exception_path(
                    caller,
                    block_index,
                    instruction.effects.exception,
                    current,
                    inline_call_site,
                    args,
                    suffix_instructions,
                    suffix_terminator,
                    call_result,
                    &remapped_values,
                    next_value_id,
                    next_block_id,
                    cloned_blocks,
                    contains_safepoint,
                    landing_pad,
                )?
                else {
                    return Ok(None);
                };
                let Some(kind) =
                    clone_inlined_instruction_kind(&instruction.kind, &remapped_values)
                else {
                    return Ok(None);
                };
                let result = if let Some(original) = instruction.result {
                    let fresh = allocate_value_id(next_value_id, &caller.name)?;
                    remapped_values.insert(original, fresh);
                    Some(fresh)
                } else {
                    None
                };
                *contains_safepoint |= !instruction.effects.safepoint.is_none();
                let mut effects = instruction.effects;
                effects.exception = exception;
                let mut cloned_instruction = MirInstruction::new(result, kind, effects);
                if let Some(debug_site) =
                    remap_inlined_debug_site(&instruction.debug_site, inline_call_site)
                {
                    cloned_instruction = cloned_instruction.with_debug_site(debug_site);
                }
                instructions.push(cloned_instruction);
            }
        }
    }

    let terminator = match block.terminator.kind {
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge,
        } => {
            if is_loop_backedge {
                return Ok(None);
            }
            let Some(target) = clone_branching_inline_path(
                caller,
                block_index,
                target,
                inline_call_site,
                args,
                suffix_instructions,
                suffix_terminator,
                call_result,
                Some(current),
                &remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
                landing_pad,
            )?
            else {
                return Ok(None);
            };
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target,
                        is_loop_backedge: false,
                    },
                    block.terminator.effects,
                );
                if let Some(debug_site) =
                    remap_inlined_debug_site(&block.terminator.debug_site, inline_call_site)
                {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
        MirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } => {
            let Some(condition) = remapped_values.get(&condition).copied() else {
                return Ok(None);
            };
            let Some(then_target) = clone_branching_inline_path(
                caller,
                block_index,
                then_target,
                inline_call_site,
                args,
                suffix_instructions,
                suffix_terminator,
                call_result,
                Some(current),
                &remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
                landing_pad,
            )?
            else {
                return Ok(None);
            };
            let Some(else_target) = clone_branching_inline_path(
                caller,
                block_index,
                else_target,
                inline_call_site,
                args,
                suffix_instructions,
                suffix_terminator,
                call_result,
                Some(current),
                &remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
                landing_pad,
            )?
            else {
                return Ok(None);
            };
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target,
                        else_target,
                    },
                    block.terminator.effects,
                );
                if let Some(debug_site) =
                    remap_inlined_debug_site(&block.terminator.debug_site, inline_call_site)
                {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
        MirTerminatorKind::Return { value } => {
            let return_value = match value {
                Some(value) => remapped_values.get(&value).copied(),
                None => None,
            };
            if value.is_some() && return_value.is_none() {
                return Ok(None);
            }
            if call_result.is_some() && return_value.is_none() {
                return Ok(None);
            }

            let mut continuation_aliases = BTreeMap::<ValueId, ValueId>::new();
            if let (Some(call_result), Some(return_value)) = (call_result, return_value) {
                continuation_aliases.insert(call_result, return_value);
            }
            for instruction in suffix_instructions {
                let kind = remap_instruction_kind_aliases(&instruction.kind, &continuation_aliases);
                let result = if let Some(original) = instruction.result {
                    let fresh = allocate_value_id(next_value_id, &caller.name)?;
                    continuation_aliases.insert(original, fresh);
                    Some(fresh)
                } else {
                    None
                };
                let mut cloned_instruction = MirInstruction::new(result, kind, instruction.effects);
                if let Some(debug_site) = instruction.debug_site.clone() {
                    cloned_instruction = cloned_instruction.with_debug_site(debug_site);
                }
                instructions.push(cloned_instruction);
            }
            remap_terminator_aliases(suffix_terminator, &continuation_aliases)
        }
        MirTerminatorKind::Throw { .. } => {
            let Some(landing_pad) = landing_pad else {
                return Ok(None);
            };
            let Some(target) = clone_preserved_continuation_path(
                caller,
                landing_pad.block_index,
                landing_pad.entry_block,
                Some(landing_pad.predecessor),
                landing_pad.inherited_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
            )?
            else {
                return Ok(None);
            };
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target,
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                );
                if let Some(debug_site) =
                    remap_inlined_debug_site(&block.terminator.debug_site, inline_call_site)
                {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
    };

    cloned_blocks.push(MirBlock::new(cloned_id, instructions, terminator));
    Ok(Some(cloned_id))
}

fn clone_inline_exception_path(
    caller: &MirFunction,
    block_index: &BTreeMap<BlockId, &MirBlock>,
    exception: ExceptionBehavior,
    current: BlockId,
    inline_call_site: Option<&DebugSite>,
    args: &[ValueId],
    suffix_instructions: &[MirInstruction],
    suffix_terminator: &MirTerminator,
    call_result: Option<ValueId>,
    remapped_values: &BTreeMap<ValueId, ValueId>,
    next_value_id: &mut u32,
    next_block_id: &mut u32,
    cloned_blocks: &mut Vec<MirBlock>,
    contains_safepoint: &mut bool,
    landing_pad: Option<&LandingPadCloneContext<'_>>,
) -> Result<Option<ExceptionBehavior>, IrVerificationError> {
    match exception {
        ExceptionBehavior::Infallible => Ok(Some(ExceptionBehavior::Infallible)),
        ExceptionBehavior::MayThrow { unwind } => {
            let Some(unwind) = clone_branching_inline_path(
                caller,
                block_index,
                unwind,
                inline_call_site,
                args,
                suffix_instructions,
                suffix_terminator,
                call_result,
                Some(current),
                remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
                landing_pad,
            )?
            else {
                return Ok(None);
            };
            Ok(Some(ExceptionBehavior::MayThrow { unwind }))
        }
    }
}

fn verify_inline_terminator_effects(
    terminator: &MirTerminator,
) -> Result<(), InlineRejectionReason> {
    if !matches!(terminator.effects.exception, ExceptionBehavior::Infallible)
        || !matches!(terminator.effects.allocation, AllocationBehavior::None)
        || !matches!(terminator.effects.barrier, WriteBarrierPlan::None)
    {
        return Err(InlineRejectionReason::Effects);
    }
    if !matches!(terminator.effects.safepoint, SafepointBehavior::None) {
        return Err(InlineRejectionReason::Effects);
    }
    Ok(())
}

fn clone_preserved_continuation_path(
    caller: &MirFunction,
    block_index: &BTreeMap<BlockId, &MirBlock>,
    current: BlockId,
    incoming_predecessor: Option<BlockId>,
    inherited_values: &BTreeMap<ValueId, ValueId>,
    next_value_id: &mut u32,
    next_block_id: &mut u32,
    cloned_blocks: &mut Vec<MirBlock>,
    contains_safepoint: &mut bool,
) -> Result<Option<BlockId>, IrVerificationError> {
    let Some(block) = block_index.get(&current) else {
        return Ok(None);
    };

    let cloned_id = allocate_block_id(next_block_id, &caller.name)?;
    let mut remapped_values = inherited_values.clone();
    let mut instructions = Vec::with_capacity(block.instructions.len());
    for instruction in &block.instructions {
        match &instruction.kind {
            MirInstructionKind::LoadArgument { .. } => return Ok(None),
            MirInstructionKind::MergeValue { inputs } => {
                let Some(predecessor) = incoming_predecessor else {
                    return Ok(None);
                };
                let Some(merged_value) =
                    resolve_branch_merge_input(inputs, predecessor, &remapped_values)
                else {
                    return Ok(None);
                };
                let Some(result) = instruction.result else {
                    return Ok(None);
                };
                remapped_values.insert(result, merged_value);
            }
            _ => {
                let Some(exception) = clone_preserved_exception_path(
                    caller,
                    block_index,
                    instruction.effects.exception,
                    current,
                    &remapped_values,
                    next_value_id,
                    next_block_id,
                    cloned_blocks,
                    contains_safepoint,
                )?
                else {
                    return Ok(None);
                };
                let Some(kind) =
                    clone_inlined_instruction_kind(&instruction.kind, &remapped_values)
                else {
                    return Ok(None);
                };
                let result = if let Some(original) = instruction.result {
                    let fresh = allocate_value_id(next_value_id, &caller.name)?;
                    remapped_values.insert(original, fresh);
                    Some(fresh)
                } else {
                    None
                };
                *contains_safepoint |= !instruction.effects.safepoint.is_none();
                let mut effects = instruction.effects;
                effects.exception = exception;
                let mut cloned_instruction = MirInstruction::new(result, kind, effects);
                if let Some(debug_site) = instruction.debug_site.clone() {
                    cloned_instruction = cloned_instruction.with_debug_site(debug_site);
                }
                instructions.push(cloned_instruction);
            }
        }
    }

    let terminator = match block.terminator.kind {
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge,
        } => {
            if is_loop_backedge {
                return Ok(None);
            }
            let Some(target) = clone_preserved_continuation_path(
                caller,
                block_index,
                target,
                Some(current),
                &remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
            )?
            else {
                return Ok(None);
            };
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target,
                        is_loop_backedge: false,
                    },
                    block.terminator.effects,
                );
                if let Some(debug_site) = block.terminator.debug_site.clone() {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
        MirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } => {
            let Some(condition) = remapped_values.get(&condition).copied() else {
                return Ok(None);
            };
            let Some(then_target) = clone_preserved_continuation_path(
                caller,
                block_index,
                then_target,
                Some(current),
                &remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
            )?
            else {
                return Ok(None);
            };
            let Some(else_target) = clone_preserved_continuation_path(
                caller,
                block_index,
                else_target,
                Some(current),
                &remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
            )?
            else {
                return Ok(None);
            };
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target,
                        else_target,
                    },
                    block.terminator.effects,
                );
                if let Some(debug_site) = block.terminator.debug_site.clone() {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
        MirTerminatorKind::Return { value } => {
            let return_value = match value {
                Some(value) => remapped_values.get(&value).copied(),
                None => None,
            };
            if value.is_some() && return_value.is_none() {
                return Ok(None);
            }
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: return_value,
                    },
                    block.terminator.effects,
                );
                if let Some(debug_site) = block.terminator.debug_site.clone() {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
        MirTerminatorKind::Throw { value } => {
            let Some(value) = remapped_values.get(&value).copied() else {
                return Ok(None);
            };
            {
                let mut terminator = MirTerminator::new(
                    MirTerminatorKind::Throw { value },
                    block.terminator.effects,
                );
                if let Some(debug_site) = block.terminator.debug_site.clone() {
                    terminator = terminator.with_debug_site(debug_site);
                }
                terminator
            }
        }
    };

    cloned_blocks.push(MirBlock::new(cloned_id, instructions, terminator));
    Ok(Some(cloned_id))
}

fn clone_preserved_exception_path(
    caller: &MirFunction,
    block_index: &BTreeMap<BlockId, &MirBlock>,
    exception: ExceptionBehavior,
    current: BlockId,
    remapped_values: &BTreeMap<ValueId, ValueId>,
    next_value_id: &mut u32,
    next_block_id: &mut u32,
    cloned_blocks: &mut Vec<MirBlock>,
    contains_safepoint: &mut bool,
) -> Result<Option<ExceptionBehavior>, IrVerificationError> {
    match exception {
        ExceptionBehavior::Infallible => Ok(Some(ExceptionBehavior::Infallible)),
        ExceptionBehavior::MayThrow { unwind } => {
            let Some(unwind) = clone_preserved_continuation_path(
                caller,
                block_index,
                unwind,
                Some(current),
                remapped_values,
                next_value_id,
                next_block_id,
                cloned_blocks,
                contains_safepoint,
            )?
            else {
                return Ok(None);
            };
            Ok(Some(ExceptionBehavior::MayThrow { unwind }))
        }
    }
}

fn count_non_argument_instructions(
    block_ids: &[BlockId],
    block_index: &BTreeMap<BlockId, &MirBlock>,
) -> usize {
    block_ids
        .iter()
        .filter_map(|block_id| block_index.get(block_id))
        .flat_map(|block| &block.instructions)
        .filter(|instruction| !matches!(instruction.kind, MirInstructionKind::LoadArgument { .. }))
        .count()
}

fn values_used_outside_block(
    function: &MirFunction,
    block_id: BlockId,
    values: &BTreeSet<ValueId>,
) -> bool {
    let excluded = BTreeSet::from([block_id]);
    values_used_outside_blocks(function, &excluded, values)
}

fn values_used_outside_blocks(
    function: &MirFunction,
    block_ids: &BTreeSet<BlockId>,
    values: &BTreeSet<ValueId>,
) -> bool {
    function
        .blocks
        .iter()
        .filter(|block| !block_ids.contains(&block.id))
        .any(|block| {
            let mut used = false;
            for instruction in &block.instructions {
                instruction.visit_operands(|value| used |= values.contains(&value));
                if used {
                    return true;
                }
            }
            block
                .terminator
                .visit_operands(|value| used |= values.contains(&value));
            used
        })
}

fn clone_inlined_instruction_kind(
    kind: &MirInstructionKind,
    remapped_values: &BTreeMap<ValueId, ValueId>,
) -> Option<MirInstructionKind> {
    Some(match kind {
        MirInstructionKind::LoadArgument { .. } => return None,
        MirInstructionKind::ConstantI32(value) => MirInstructionKind::ConstantI32(*value),
        MirInstructionKind::ConstantF64(value_bits) => MirInstructionKind::ConstantF64(*value_bits),
        MirInstructionKind::BinaryI32 { op, lhs, rhs } => MirInstructionKind::BinaryI32 {
            op: *op,
            lhs: remap_defined_value(*lhs, remapped_values)?,
            rhs: remap_defined_value(*rhs, remapped_values)?,
        },
        MirInstructionKind::BinaryF64 { op, lhs, rhs } => MirInstructionKind::BinaryF64 {
            op: *op,
            lhs: remap_defined_value(*lhs, remapped_values)?,
            rhs: remap_defined_value(*rhs, remapped_values)?,
        },
        MirInstructionKind::CompareF64 { op, lhs, rhs } => MirInstructionKind::CompareF64 {
            op: *op,
            lhs: remap_defined_value(*lhs, remapped_values)?,
            rhs: remap_defined_value(*rhs, remapped_values)?,
        },
        MirInstructionKind::NegF64 { value } => MirInstructionKind::NegF64 {
            value: remap_defined_value(*value, remapped_values)?,
        },
        MirInstructionKind::TruthyF64 { value } => MirInstructionKind::TruthyF64 {
            value: remap_defined_value(*value, remapped_values)?,
        },
        MirInstructionKind::ToInt32F64 { value } => MirInstructionKind::ToInt32F64 {
            value: remap_defined_value(*value, remapped_values)?,
        },
        MirInstructionKind::I32ToF64 { value } => MirInstructionKind::I32ToF64 {
            value: remap_defined_value(*value, remapped_values)?,
        },
        MirInstructionKind::U32ToF64 { value } => MirInstructionKind::U32ToF64 {
            value: remap_defined_value(*value, remapped_values)?,
        },
        MirInstructionKind::RefineValue { value, refinement } => MirInstructionKind::RefineValue {
            value: remap_defined_value(*value, remapped_values)?,
            refinement: *refinement,
        },
        MirInstructionKind::RefineCallTarget { value, target } => {
            MirInstructionKind::RefineCallTarget {
                value: remap_defined_value(*value, remapped_values)?,
                target: *target,
            }
        }
        MirInstructionKind::CheckBounds { index, length } => MirInstructionKind::CheckBounds {
            index: remap_defined_value(*index, remapped_values)?,
            length: remap_defined_value(*length, remapped_values)?,
        },
        MirInstructionKind::MergeValue { .. } => return None,
        MirInstructionKind::MaterializeEnvironment { shape_id } => {
            MirInstructionKind::MaterializeEnvironment {
                shape_id: *shape_id,
            }
        }
        MirInstructionKind::LoadLocation { base, location } => MirInstructionKind::LoadLocation {
            base: remap_defined_value(*base, remapped_values)?,
            location: *location,
        },
        MirInstructionKind::StoreLocation {
            base,
            location,
            value,
            edge_kind,
        } => MirInstructionKind::StoreLocation {
            base: remap_defined_value(*base, remapped_values)?,
            location: *location,
            value: remap_defined_value(*value, remapped_values)?,
            edge_kind: *edge_kind,
        },
        MirInstructionKind::Allocate { site, family } => MirInstructionKind::Allocate {
            site: *site,
            family: *family,
        },
        MirInstructionKind::CreateClosure {
            site,
            metadata,
            environment,
            realm,
            home_object,
        } => MirInstructionKind::CreateClosure {
            site: *site,
            metadata: *metadata,
            environment: match environment {
                Some(value) => Some(remap_defined_value(*value, remapped_values)?),
                None => None,
            },
            realm: remap_defined_value(*realm, remapped_values)?,
            home_object: match home_object {
                Some(value) => Some(remap_defined_value(*value, remapped_values)?),
                None => None,
            },
        },
        MirInstructionKind::CreateAsyncActivation { .. }
        | MirInstructionKind::CreateGeneratorObject { .. }
        | MirInstructionKind::Await { .. }
        | MirInstructionKind::Yield { .. } => {
            return None;
        }
        MirInstructionKind::Call {
            target,
            abi,
            args,
            host_wait,
        } => MirInstructionKind::Call {
            target: clone_call_target(target, remapped_values)?,
            abi: *abi,
            args: args
                .iter()
                .map(|value| remap_defined_value(*value, remapped_values))
                .collect::<Option<Vec<_>>>()?,
            host_wait: *host_wait,
        },
    })
}

fn clone_call_target(
    target: &super::ir::CallTarget,
    remapped_values: &BTreeMap<ValueId, ValueId>,
) -> Option<super::ir::CallTarget> {
    Some(match target {
        super::ir::CallTarget::ManagedFunction(function_id) => {
            super::ir::CallTarget::ManagedFunction(*function_id)
        }
        super::ir::CallTarget::RuntimeHelper(helper_id) => {
            super::ir::CallTarget::RuntimeHelper(*helper_id)
        }
        super::ir::CallTarget::JitFragment(fragment_id) => {
            super::ir::CallTarget::JitFragment(*fragment_id)
        }
        super::ir::CallTarget::ForeignFunction(function_id) => {
            super::ir::CallTarget::ForeignFunction(*function_id)
        }
        super::ir::CallTarget::Indirect(value) => {
            super::ir::CallTarget::Indirect(remap_defined_value(*value, remapped_values)?)
        }
    })
}

fn resolve_branch_merge_input(
    inputs: &[(BlockId, ValueId)],
    predecessor: BlockId,
    remapped_values: &BTreeMap<ValueId, ValueId>,
) -> Option<ValueId> {
    inputs
        .iter()
        .find(|(block_id, _)| *block_id == predecessor)
        .and_then(|(_, value)| remap_defined_value(*value, remapped_values))
}

fn remap_defined_value(
    value: ValueId,
    remapped_values: &BTreeMap<ValueId, ValueId>,
) -> Option<ValueId> {
    remapped_values.get(&value).copied()
}

fn remap_instruction_aliases(
    instruction: &MirInstruction,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> MirInstruction {
    let mut remapped = MirInstruction::new(
        instruction.result,
        remap_instruction_kind_aliases(&instruction.kind, aliases),
        instruction.effects,
    );
    if let Some(debug_site) = instruction.debug_site.clone() {
        remapped = remapped.with_debug_site(debug_site);
    }
    remapped
}

fn remap_instruction_kind_aliases(
    kind: &MirInstructionKind,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> MirInstructionKind {
    match kind {
        MirInstructionKind::LoadArgument { index } => {
            MirInstructionKind::LoadArgument { index: *index }
        }
        MirInstructionKind::ConstantI32(value) => MirInstructionKind::ConstantI32(*value),
        MirInstructionKind::ConstantF64(value_bits) => MirInstructionKind::ConstantF64(*value_bits),
        MirInstructionKind::BinaryI32 { op, lhs, rhs } => MirInstructionKind::BinaryI32 {
            op: *op,
            lhs: resolve_alias(*lhs, aliases),
            rhs: resolve_alias(*rhs, aliases),
        },
        MirInstructionKind::BinaryF64 { op, lhs, rhs } => MirInstructionKind::BinaryF64 {
            op: *op,
            lhs: resolve_alias(*lhs, aliases),
            rhs: resolve_alias(*rhs, aliases),
        },
        MirInstructionKind::CompareF64 { op, lhs, rhs } => MirInstructionKind::CompareF64 {
            op: *op,
            lhs: resolve_alias(*lhs, aliases),
            rhs: resolve_alias(*rhs, aliases),
        },
        MirInstructionKind::NegF64 { value } => MirInstructionKind::NegF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::TruthyF64 { value } => MirInstructionKind::TruthyF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::ToInt32F64 { value } => MirInstructionKind::ToInt32F64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::I32ToF64 { value } => MirInstructionKind::I32ToF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::U32ToF64 { value } => MirInstructionKind::U32ToF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::RefineValue { value, refinement } => MirInstructionKind::RefineValue {
            value: resolve_alias(*value, aliases),
            refinement: *refinement,
        },
        MirInstructionKind::RefineCallTarget { value, target } => {
            MirInstructionKind::RefineCallTarget {
                value: resolve_alias(*value, aliases),
                target: *target,
            }
        }
        MirInstructionKind::CheckBounds { index, length } => MirInstructionKind::CheckBounds {
            index: resolve_alias(*index, aliases),
            length: resolve_alias(*length, aliases),
        },
        MirInstructionKind::MergeValue { inputs } => MirInstructionKind::MergeValue {
            inputs: inputs
                .iter()
                .map(|(block, value)| (*block, resolve_alias(*value, aliases)))
                .collect(),
        },
        MirInstructionKind::MaterializeEnvironment { shape_id } => {
            MirInstructionKind::MaterializeEnvironment {
                shape_id: *shape_id,
            }
        }
        MirInstructionKind::LoadLocation { base, location } => MirInstructionKind::LoadLocation {
            base: resolve_alias(*base, aliases),
            location: *location,
        },
        MirInstructionKind::StoreLocation {
            base,
            location,
            value,
            edge_kind,
        } => MirInstructionKind::StoreLocation {
            base: resolve_alias(*base, aliases),
            location: *location,
            value: resolve_alias(*value, aliases),
            edge_kind: *edge_kind,
        },
        MirInstructionKind::Allocate { site, family } => MirInstructionKind::Allocate {
            site: *site,
            family: *family,
        },
        MirInstructionKind::CreateClosure {
            site,
            metadata,
            environment,
            realm,
            home_object,
        } => MirInstructionKind::CreateClosure {
            site: *site,
            metadata: *metadata,
            environment: environment.map(|value| resolve_alias(value, aliases)),
            realm: resolve_alias(*realm, aliases),
            home_object: home_object.map(|value| resolve_alias(value, aliases)),
        },
        MirInstructionKind::CreateAsyncActivation {
            site,
            metadata,
            environment,
            result_promise,
            realm,
            receiver,
            initial_resume_point,
        } => MirInstructionKind::CreateAsyncActivation {
            site: *site,
            metadata: *metadata,
            environment: environment.map(|value| resolve_alias(value, aliases)),
            result_promise: resolve_alias(*result_promise, aliases),
            realm: resolve_alias(*realm, aliases),
            receiver: resolve_alias(*receiver, aliases),
            initial_resume_point: *initial_resume_point,
        },
        MirInstructionKind::CreateGeneratorObject {
            site,
            metadata,
            environment,
            realm,
            receiver,
            initial_resume_point,
        } => MirInstructionKind::CreateGeneratorObject {
            site: *site,
            metadata: *metadata,
            environment: environment.map(|value| resolve_alias(value, aliases)),
            realm: resolve_alias(*realm, aliases),
            receiver: resolve_alias(*receiver, aliases),
            initial_resume_point: *initial_resume_point,
        },
        MirInstructionKind::Await {
            activation,
            awaited,
            resume_point,
        } => MirInstructionKind::Await {
            activation: resolve_alias(*activation, aliases),
            awaited: resolve_alias(*awaited, aliases),
            resume_point: *resume_point,
        },
        MirInstructionKind::Yield {
            generator,
            value,
            resume_point,
        } => MirInstructionKind::Yield {
            generator: resolve_alias(*generator, aliases),
            value: resolve_alias(*value, aliases),
            resume_point: *resume_point,
        },
        MirInstructionKind::Call {
            target,
            abi,
            args,
            host_wait,
        } => MirInstructionKind::Call {
            target: match target {
                super::ir::CallTarget::ManagedFunction(function_id) => {
                    super::ir::CallTarget::ManagedFunction(*function_id)
                }
                super::ir::CallTarget::RuntimeHelper(helper_id) => {
                    super::ir::CallTarget::RuntimeHelper(*helper_id)
                }
                super::ir::CallTarget::JitFragment(fragment_id) => {
                    super::ir::CallTarget::JitFragment(*fragment_id)
                }
                super::ir::CallTarget::ForeignFunction(function_id) => {
                    super::ir::CallTarget::ForeignFunction(*function_id)
                }
                super::ir::CallTarget::Indirect(value) => {
                    super::ir::CallTarget::Indirect(resolve_alias(*value, aliases))
                }
            },
            abi: *abi,
            args: args
                .iter()
                .map(|value| resolve_alias(*value, aliases))
                .collect(),
            host_wait: *host_wait,
        },
    }
}

fn remap_terminator_aliases(
    terminator: &MirTerminator,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> MirTerminator {
    let mut remapped = MirTerminator::new(
        match terminator.kind {
            MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            } => MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            },
            MirTerminatorKind::Branch {
                condition,
                then_target,
                else_target,
            } => MirTerminatorKind::Branch {
                condition: resolve_alias(condition, aliases),
                then_target,
                else_target,
            },
            MirTerminatorKind::Return { value } => MirTerminatorKind::Return {
                value: value.map(|value| resolve_alias(value, aliases)),
            },
            MirTerminatorKind::Throw { value } => MirTerminatorKind::Throw {
                value: resolve_alias(value, aliases),
            },
        },
        terminator.effects,
    );
    if let Some(debug_site) = terminator.debug_site.clone() {
        remapped = remapped.with_debug_site(debug_site);
    }
    remapped
}

fn resolve_alias(mut value: ValueId, aliases: &BTreeMap<ValueId, ValueId>) -> ValueId {
    let mut visited = BTreeSet::new();
    while let Some(next) = aliases.get(&value).copied() {
        if !visited.insert(value) {
            break;
        }
        value = next;
    }
    value
}

fn accumulate_summary(summary: &mut MirOptimizationSummary, delta: MirOptimizationSummary) {
    summary.folded_binary_i32 += delta.folded_binary_i32;
    summary.folded_constant_branches += delta.folded_constant_branches;
    summary.canonicalized_same_target_branches += delta.canonicalized_same_target_branches;
    summary.canonicalized_binary_operands += delta.canonicalized_binary_operands;
    summary.elided_non_null_guards += delta.elided_non_null_guards;
    summary.elided_type_guards += delta.elided_type_guards;
    summary.elided_bounds_checks += delta.elided_bounds_checks;
    summary.threaded_jumps += delta.threaded_jumps;
    summary.removed_unreachable_blocks += delta.removed_unreachable_blocks;
    summary.inline_candidates_considered += delta.inline_candidates_considered;
    summary.inlined_direct_managed_calls += delta.inlined_direct_managed_calls;
    summary.skipped_inline_missing_body += delta.skipped_inline_missing_body;
    summary.skipped_inline_environment += delta.skipped_inline_environment;
    summary.skipped_inline_control_flow += delta.skipped_inline_control_flow;
    summary.skipped_inline_effects += delta.skipped_inline_effects;
    summary.skipped_inline_budget += delta.skipped_inline_budget;
    summary.skipped_inline_arguments += delta.skipped_inline_arguments;
    summary.inserted_inline_polls += delta.inserted_inline_polls;
    summary.devirtualized_managed_calls += delta.devirtualized_managed_calls;
    summary.devirtualized_jit_entry_calls += delta.devirtualized_jit_entry_calls;
    summary.devirtualized_jit_callback_calls += delta.devirtualized_jit_callback_calls;
}

fn record_inline_rejection(summary: &mut MirOptimizationSummary, reason: InlineRejectionReason) {
    match reason {
        InlineRejectionReason::Environment => summary.skipped_inline_environment += 1,
        InlineRejectionReason::ControlFlow => summary.skipped_inline_control_flow += 1,
        InlineRejectionReason::Effects => summary.skipped_inline_effects += 1,
        InlineRejectionReason::Budget => summary.skipped_inline_budget += 1,
        InlineRejectionReason::Arguments => summary.skipped_inline_arguments += 1,
    }
}

fn next_value_id(function: &MirFunction) -> Result<u32, IrVerificationError> {
    let max_value = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| instruction.result)
        .map(ValueId::raw)
        .max()
        .unwrap_or(0);
    max_value.checked_add(1).ok_or_else(|| IrVerificationError {
        stage: super::verifier::IrStage::Mir,
        function: function.name.clone(),
        message: "cannot synthesize an inlined value id beyond u32::MAX".to_string(),
    })
}

fn next_block_id(function: &MirFunction) -> Result<u32, IrVerificationError> {
    let max_block = function
        .blocks
        .iter()
        .map(|block| block.id.raw())
        .max()
        .unwrap_or(0);
    max_block.checked_add(1).ok_or_else(|| IrVerificationError {
        stage: super::verifier::IrStage::Mir,
        function: function.name.clone(),
        message: "cannot synthesize an inlined block id beyond u32::MAX".to_string(),
    })
}

fn allocate_value_id(
    next_value_id: &mut u32,
    function_name: &str,
) -> Result<ValueId, IrVerificationError> {
    let value = *next_value_id;
    *next_value_id = next_value_id
        .checked_add(1)
        .ok_or_else(|| IrVerificationError {
            stage: super::verifier::IrStage::Mir,
            function: function_name.to_string(),
            message: "cannot synthesize an inlined value id beyond u32::MAX".to_string(),
        })?;
    Ok(ValueId::new(value))
}

fn allocate_block_id(
    next_block_id: &mut u32,
    function_name: &str,
) -> Result<BlockId, IrVerificationError> {
    let block = *next_block_id;
    *next_block_id = next_block_id
        .checked_add(1)
        .ok_or_else(|| IrVerificationError {
            stage: super::verifier::IrStage::Mir,
            function: function_name.to_string(),
            message: "cannot synthesize an inlined block id beyond u32::MAX".to_string(),
        })?;
    Ok(BlockId::new(block))
}
