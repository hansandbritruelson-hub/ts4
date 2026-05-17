use std::collections::{BTreeMap, BTreeSet};

use super::escape_analysis::{
    CandidateAliasSet, MirEscapeAnalysis, analyze_mir_escapes, collect_candidate_aliases,
};
use super::ir::{
    BarrierPlacement, GuardFailureAction, LirBlock, LirCall, LirFunction, LirInstruction,
    LirSafepoint, LirTerminator, LirTerminatorKind, LoweringOrigin, MirFunction,
    MirInstructionKind, MirTerminatorKind, SafepointBehavior, SafepointId, ValueId,
};
use super::verifier::{IrVerificationError, verify_lir_function, verify_mir_function};

pub fn lower_mir_to_lir(function: &MirFunction) -> Result<LirFunction, IrVerificationError> {
    let escape_analysis = analyze_mir_escapes(function)?;
    lower_mir_to_lir_with_escape_analysis(function, &escape_analysis)
}

pub fn lower_mir_to_lir_with_escape_analysis(
    function: &MirFunction,
    escape_analysis: &MirEscapeAnalysis,
) -> Result<LirFunction, IrVerificationError> {
    verify_mir_function(function)?;

    let passthrough_aliases = collect_passthrough_aliases(function);
    let unpublished = analyze_definitely_unpublished_stores(function, escape_analysis);
    let mut next_safepoint_id = 1u32;
    let mut next_value_id = next_synthetic_value_id(function)?;
    let mut blocks = Vec::with_capacity(function.blocks.len());
    for block in &function.blocks {
        let mut instructions = Vec::new();
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            let origin = LoweringOrigin::instruction(block.id, instruction_index);
            let remap = |value| resolve_passthrough_alias(value, &passthrough_aliases);
            match &instruction.kind {
                MirInstructionKind::LoadArgument { index } => {
                    instructions.push(LirInstruction::LoadArgument {
                        result: instruction
                            .result
                            .expect("verified MIR load-argument instruction defines a result"),
                        index: *index,
                    });
                }
                MirInstructionKind::ConstantI32(value) => {
                    instructions.push(LirInstruction::ConstantI32 {
                        result: instruction
                            .result
                            .expect("verified MIR constant instruction defines a result"),
                        value: *value,
                    });
                }
                MirInstructionKind::ConstantF64(value_bits) => {
                    instructions.push(LirInstruction::ConstantF64 {
                        result: instruction
                            .result
                            .expect("verified MIR constant instruction defines a result"),
                        value_bits: *value_bits,
                    });
                }
                MirInstructionKind::BinaryI32 { op, lhs, rhs } => {
                    instructions.push(LirInstruction::BinaryI32 {
                        result: instruction
                            .result
                            .expect("verified MIR binary instruction defines a result"),
                        op: *op,
                        lhs: remap(*lhs),
                        rhs: remap(*rhs),
                    });
                }
                MirInstructionKind::BinaryF64 { op, lhs, rhs } => {
                    instructions.push(LirInstruction::BinaryF64 {
                        result: instruction
                            .result
                            .expect("verified MIR binary instruction defines a result"),
                        op: *op,
                        lhs: remap(*lhs),
                        rhs: remap(*rhs),
                    });
                }
                MirInstructionKind::CompareF64 { op, lhs, rhs } => {
                    instructions.push(LirInstruction::CompareF64 {
                        result: instruction
                            .result
                            .expect("verified MIR compare instruction defines a result"),
                        op: *op,
                        lhs: remap(*lhs),
                        rhs: remap(*rhs),
                    });
                }
                MirInstructionKind::NegF64 { value } => {
                    instructions.push(LirInstruction::NegF64 {
                        result: instruction
                            .result
                            .expect("verified MIR negate instruction defines a result"),
                        value: remap(*value),
                    });
                }
                MirInstructionKind::TruthyF64 { value } => {
                    instructions.push(LirInstruction::TruthyF64 {
                        result: instruction
                            .result
                            .expect("verified MIR truthiness instruction defines a result"),
                        value: remap(*value),
                    });
                }
                MirInstructionKind::ToInt32F64 { value } => {
                    instructions.push(LirInstruction::ToInt32F64 {
                        result: instruction
                            .result
                            .expect("verified MIR ToInt32F64 instruction defines a result"),
                        value: remap(*value),
                    });
                }
                MirInstructionKind::I32ToF64 { value } => {
                    instructions.push(LirInstruction::I32ToF64 {
                        result: instruction
                            .result
                            .expect("verified MIR I32ToF64 instruction defines a result"),
                        value: remap(*value),
                    });
                }
                MirInstructionKind::U32ToF64 { value } => {
                    instructions.push(LirInstruction::U32ToF64 {
                        result: instruction
                            .result
                            .expect("verified MIR U32ToF64 instruction defines a result"),
                        value: remap(*value),
                    });
                }
                MirInstructionKind::RefineValue { value, refinement } => {
                    instructions.push(LirInstruction::GuardRefinement {
                        origin,
                        result: instruction
                            .result
                            .expect("verified MIR refinement instruction defines a result"),
                        value: remap(*value),
                        refinement: *refinement,
                        failure: GuardFailureAction::SideExitSlowPath,
                    });
                }
                MirInstructionKind::RefineCallTarget { .. } => {}
                MirInstructionKind::CheckBounds { index, length } => {
                    instructions.push(LirInstruction::GuardBoundsCheck {
                        origin,
                        result: instruction
                            .result
                            .expect("verified MIR bounds check defines a result"),
                        index: remap(*index),
                        length: remap(*length),
                        failure: GuardFailureAction::SideExitSlowPath,
                    });
                }
                MirInstructionKind::MergeValue { inputs } => {
                    instructions.push(LirInstruction::MergeValue {
                        result: instruction
                            .result
                            .expect("verified MIR merge instruction defines a result"),
                        inputs: inputs.clone(),
                    });
                }
                MirInstructionKind::MaterializeEnvironment { shape_id } => {
                    instructions.push(LirInstruction::MaterializeEnvironment {
                        result: instruction
                            .result
                            .expect("verified MIR environment materialization defines a result"),
                        shape_id: *shape_id,
                    });
                }
                MirInstructionKind::LoadLocation { base, location } => {
                    instructions.push(LirInstruction::LoadLocation {
                        result: instruction
                            .result
                            .expect("verified MIR load instruction defines a result"),
                        base: remap(*base),
                        location: *location,
                    });
                }
                MirInstructionKind::StoreLocation {
                    base,
                    location,
                    value,
                    edge_kind,
                } => {
                    let elide_barriers = unpublished.can_elide_store(block.id, instruction_index);
                    if instruction.effects.barrier.emits_pre() && !elide_barriers {
                        let previous_value = ValueId::new(next_value_id);
                        next_value_id = next_value_id.checked_add(1).ok_or_else(|| {
                            IrVerificationError {
                                stage: super::verifier::IrStage::Lir,
                                function: function.name.clone(),
                                message:
                                    "too many synthetic barrier temporaries to assign a stable value id"
                                        .to_string(),
                            }
                        })?;
                        instructions.push(LirInstruction::LoadLocation {
                            result: previous_value,
                            base: remap(*base),
                            location: *location,
                        });
                        instructions.push(LirInstruction::WriteBarrier {
                            origin,
                            placement: BarrierPlacement::Pre,
                            base: remap(*base),
                            location: *location,
                            value: previous_value,
                            edge_kind: *edge_kind,
                        });
                    }
                    instructions.push(LirInstruction::StoreLocation {
                        base: remap(*base),
                        location: *location,
                        value: remap(*value),
                        edge_kind: *edge_kind,
                    });
                    if instruction.effects.barrier.emits_post() && !elide_barriers {
                        instructions.push(LirInstruction::WriteBarrier {
                            origin,
                            placement: BarrierPlacement::Post,
                            base: remap(*base),
                            location: *location,
                            value: remap(*value),
                            edge_kind: *edge_kind,
                        });
                    }
                }
                MirInstructionKind::Allocate { site, family } => {
                    instructions.push(LirInstruction::Allocate {
                        result: instruction
                            .result
                            .expect("verified MIR allocation defines a result"),
                        site: *site,
                        family: *family,
                    });
                    if matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        instructions.push(LirInstruction::Safepoint(allocate_safepoint(
                            function,
                            &mut next_safepoint_id,
                            instruction.effects.safepoint,
                            origin,
                        )?));
                    }
                }
                MirInstructionKind::CreateClosure {
                    site,
                    metadata,
                    environment,
                    realm,
                    home_object,
                } => {
                    let closure = instruction
                        .result
                        .expect("verified MIR closure creation defines a result");
                    instructions.push(LirInstruction::Allocate {
                        result: closure,
                        site: *site,
                        family: super::ir::AllocationFamily::Callable,
                    });
                    if matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        instructions.push(LirInstruction::Safepoint(allocate_safepoint(
                            function,
                            &mut next_safepoint_id,
                            instruction.effects.safepoint,
                            origin,
                        )?));
                    }
                    instructions.push(LirInstruction::InitializeClosure {
                        origin,
                        closure,
                        metadata: *metadata,
                        environment: environment.map(remap),
                        realm: remap(*realm),
                        home_object: home_object.map(remap),
                    });
                }
                MirInstructionKind::CreateAsyncActivation {
                    site,
                    metadata,
                    environment,
                    result_promise,
                    realm,
                    receiver,
                    initial_resume_point,
                } => {
                    let activation = instruction
                        .result
                        .expect("verified MIR async activation creation defines a result");
                    instructions.push(LirInstruction::Allocate {
                        result: activation,
                        site: *site,
                        family: super::ir::AllocationFamily::AsyncActivation,
                    });
                    if matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        instructions.push(LirInstruction::Safepoint(allocate_safepoint(
                            function,
                            &mut next_safepoint_id,
                            instruction.effects.safepoint,
                            origin,
                        )?));
                    }
                    instructions.push(LirInstruction::InitializeAsyncActivation {
                        origin,
                        activation,
                        metadata: *metadata,
                        environment: environment.map(remap),
                        result_promise: remap(*result_promise),
                        realm: remap(*realm),
                        receiver: remap(*receiver),
                        initial_resume_point: *initial_resume_point,
                    });
                }
                MirInstructionKind::CreateGeneratorObject {
                    site,
                    metadata,
                    environment,
                    realm,
                    receiver,
                    initial_resume_point,
                } => {
                    let generator = instruction
                        .result
                        .expect("verified MIR generator creation defines a result");
                    instructions.push(LirInstruction::Allocate {
                        result: generator,
                        site: *site,
                        family: super::ir::AllocationFamily::GeneratorObject,
                    });
                    if matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        instructions.push(LirInstruction::Safepoint(allocate_safepoint(
                            function,
                            &mut next_safepoint_id,
                            instruction.effects.safepoint,
                            origin,
                        )?));
                    }
                    instructions.push(LirInstruction::InitializeGeneratorObject {
                        origin,
                        generator,
                        metadata: *metadata,
                        environment: environment.map(remap),
                        realm: remap(*realm),
                        receiver: remap(*receiver),
                        initial_resume_point: *initial_resume_point,
                    });
                }
                MirInstructionKind::Await {
                    activation,
                    awaited,
                    resume_point,
                } => {
                    instructions.push(LirInstruction::Await {
                        origin,
                        activation: remap(*activation),
                        awaited: remap(*awaited),
                        resume_point: *resume_point,
                        allocation: instruction.effects.allocation,
                        gc_point: allocate_safepoint(
                            function,
                            &mut next_safepoint_id,
                            instruction.effects.safepoint,
                            origin,
                        )?,
                    });
                }
                MirInstructionKind::Yield {
                    generator,
                    value,
                    resume_point,
                } => {
                    instructions.push(LirInstruction::Yield {
                        origin,
                        generator: remap(*generator),
                        value: remap(*value),
                        resume_point: *resume_point,
                        allocation: instruction.effects.allocation,
                        gc_point: allocate_safepoint(
                            function,
                            &mut next_safepoint_id,
                            instruction.effects.safepoint,
                            origin,
                        )?,
                    });
                }
                MirInstructionKind::Call {
                    target,
                    abi,
                    args,
                    host_wait,
                } => {
                    instructions.push(LirInstruction::Call(LirCall {
                        origin,
                        result: instruction.result,
                        target: remap_call_target(target, &passthrough_aliases),
                        abi: *abi,
                        args: args.iter().copied().map(remap).collect(),
                        host_wait: *host_wait,
                        exception: instruction.effects.exception,
                        allocation: instruction.effects.allocation,
                        gc_point: match instruction.effects.safepoint {
                            SafepointBehavior::None => None,
                            kind => Some(allocate_safepoint(
                                function,
                                &mut next_safepoint_id,
                                kind,
                                origin,
                            )?),
                        },
                    }));
                }
            }

            if matches!(
                instruction.effects.safepoint,
                SafepointBehavior::ExplicitPoll
            ) && !matches!(
                instruction.kind,
                MirInstructionKind::Allocate { .. }
                    | MirInstructionKind::CreateClosure { .. }
                    | MirInstructionKind::CreateAsyncActivation { .. }
                    | MirInstructionKind::CreateGeneratorObject { .. }
                    | MirInstructionKind::Await { .. }
                    | MirInstructionKind::Yield { .. }
                    | MirInstructionKind::Call { .. }
            ) {
                instructions.push(LirInstruction::Safepoint(allocate_safepoint(
                    function,
                    &mut next_safepoint_id,
                    SafepointBehavior::ExplicitPoll,
                    origin,
                )?));
            }
        }

        if matches!(
            block.terminator.effects.safepoint,
            SafepointBehavior::LoopBackedge | SafepointBehavior::ExplicitPoll
        ) {
            instructions.push(LirInstruction::Safepoint(allocate_safepoint(
                function,
                &mut next_safepoint_id,
                block.terminator.effects.safepoint,
                LoweringOrigin::terminator(block.id),
            )?));
        }

        let terminator = match &block.terminator.kind {
            MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            } => LirTerminator::new(LirTerminatorKind::Jump {
                target: *target,
                is_loop_backedge: *is_loop_backedge,
            }),
            MirTerminatorKind::Branch {
                condition,
                then_target,
                else_target,
            } => LirTerminator::new(LirTerminatorKind::Branch {
                condition: resolve_passthrough_alias(*condition, &passthrough_aliases),
                then_target: *then_target,
                else_target: *else_target,
            }),
            MirTerminatorKind::Return { value } => LirTerminator::new(LirTerminatorKind::Return {
                value: value.map(|value| resolve_passthrough_alias(value, &passthrough_aliases)),
            }),
            MirTerminatorKind::Throw { value } => LirTerminator::new(LirTerminatorKind::Throw {
                value: resolve_passthrough_alias(*value, &passthrough_aliases),
            }),
        };

        blocks.push(LirBlock {
            id: block.id,
            instructions,
            terminator,
        });
    }

    let lowered = LirFunction {
        name: function.name.clone(),
        entry: function.entry,
        environment: function.environment.clone(),
        blocks,
    };
    verify_lir_function(&lowered)?;
    Ok(lowered)
}

fn collect_passthrough_aliases(function: &MirFunction) -> BTreeMap<ValueId, ValueId> {
    let mut aliases = BTreeMap::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let MirInstructionKind::RefineCallTarget { value, .. } = instruction.kind else {
                continue;
            };
            let Some(result) = instruction.result else {
                continue;
            };
            aliases.insert(result, resolve_passthrough_alias(value, &aliases));
        }
    }
    aliases
}

fn resolve_passthrough_alias(value: ValueId, aliases: &BTreeMap<ValueId, ValueId>) -> ValueId {
    let mut current = value;
    let mut visited = BTreeSet::new();
    while let Some(next) = aliases.get(&current).copied() {
        if !visited.insert(current) {
            break;
        }
        current = next;
    }
    current
}

fn remap_call_target(
    target: &super::ir::CallTarget,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> super::ir::CallTarget {
    match target {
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
            super::ir::CallTarget::Indirect(resolve_passthrough_alias(*value, aliases))
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DefiniteUnpublishedStoreAnalysis {
    elided_store_origins: BTreeSet<(super::ir::BlockId, usize)>,
}

impl DefiniteUnpublishedStoreAnalysis {
    fn can_elide_store(&self, block: super::ir::BlockId, instruction_index: usize) -> bool {
        self.elided_store_origins
            .contains(&(block, instruction_index))
    }
}

fn analyze_definitely_unpublished_stores(
    function: &MirFunction,
    escape_analysis: &MirEscapeAnalysis,
) -> DefiniteUnpublishedStoreAnalysis {
    let aliases = collect_candidate_aliases(function);
    let predecessors = collect_predecessors(function);
    let mut block_entry_states = function
        .blocks
        .iter()
        .map(|block| (block.id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    let mut block_exit_states = block_entry_states.clone();

    let mut changed = true;
    while changed {
        changed = false;
        for block in &function.blocks {
            let entry_state = block_entry_unpublished_candidates(
                function,
                block.id,
                &predecessors,
                &block_exit_states,
            );
            if block_entry_states.get(&block.id) != Some(&entry_state) {
                block_entry_states.insert(block.id, entry_state.clone());
                changed = true;
            }
            let exit_state =
                transfer_block_unpublished_state(block, entry_state, &aliases, escape_analysis);
            if block_exit_states.get(&block.id) != Some(&exit_state) {
                block_exit_states.insert(block.id, exit_state);
                changed = true;
            }
        }
    }

    let mut elided_store_origins = BTreeSet::new();
    for block in &function.blocks {
        let mut unpublished = block_entry_states
            .get(&block.id)
            .cloned()
            .unwrap_or_default();
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            if let MirInstructionKind::StoreLocation {
                base, edge_kind, ..
            } = instruction.kind
            {
                if edge_kind.requires_write_barrier()
                    && !instruction.effects.barrier.is_none()
                    && value_is_definitely_unpublished(base, &unpublished, &aliases)
                {
                    elided_store_origins.insert((block.id, instruction_index));
                }
            }
            transfer_instruction_unpublished_state(
                instruction,
                &mut unpublished,
                &aliases,
                escape_analysis,
            );
        }
    }

    DefiniteUnpublishedStoreAnalysis {
        elided_store_origins,
    }
}

fn block_entry_unpublished_candidates(
    function: &MirFunction,
    block: super::ir::BlockId,
    predecessors: &BTreeMap<super::ir::BlockId, BTreeSet<super::ir::BlockId>>,
    block_exit_states: &BTreeMap<super::ir::BlockId, BTreeSet<ValueId>>,
) -> BTreeSet<ValueId> {
    if block == function.entry {
        return BTreeSet::new();
    }

    let Some(block_predecessors) = predecessors.get(&block) else {
        return BTreeSet::new();
    };
    let mut predecessors = block_predecessors.iter();
    let Some(first) = predecessors.next() else {
        return BTreeSet::new();
    };
    let mut entry = block_exit_states.get(first).cloned().unwrap_or_default();
    for predecessor in predecessors {
        let predecessor_exit = block_exit_states
            .get(predecessor)
            .cloned()
            .unwrap_or_default();
        entry.retain(|candidate| predecessor_exit.contains(candidate));
    }
    entry
}

fn transfer_block_unpublished_state(
    block: &super::ir::MirBlock,
    mut unpublished: BTreeSet<ValueId>,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
    escape_analysis: &MirEscapeAnalysis,
) -> BTreeSet<ValueId> {
    for instruction in &block.instructions {
        transfer_instruction_unpublished_state(
            instruction,
            &mut unpublished,
            aliases,
            escape_analysis,
        );
    }
    transfer_terminator_unpublished_state(
        &block.terminator.kind,
        &mut unpublished,
        aliases,
        escape_analysis,
    );
    unpublished
}

fn transfer_instruction_unpublished_state(
    instruction: &super::ir::MirInstruction,
    unpublished: &mut BTreeSet<ValueId>,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
    escape_analysis: &MirEscapeAnalysis,
) {
    if let MirInstructionKind::StoreLocation { base, value, .. } = instruction.kind {
        if !value_is_definitely_unpublished(base, unpublished, aliases) {
            publish_value_aliases(value, unpublished, aliases, escape_analysis);
        }
    }

    if let Some(result) = instruction.result {
        if escape_analysis.candidates.contains_key(&result) {
            unpublished.insert(result);
        }
    }

    match &instruction.kind {
        MirInstructionKind::Await {
            activation,
            awaited,
            ..
        } => {
            publish_value_aliases(*activation, unpublished, aliases, escape_analysis);
            publish_value_aliases(*awaited, unpublished, aliases, escape_analysis);
        }
        MirInstructionKind::Yield {
            generator, value, ..
        } => {
            publish_value_aliases(*generator, unpublished, aliases, escape_analysis);
            publish_value_aliases(*value, unpublished, aliases, escape_analysis);
        }
        MirInstructionKind::Call { target, args, .. } => {
            if let super::ir::CallTarget::Indirect(value) = target {
                publish_value_aliases(*value, unpublished, aliases, escape_analysis);
            }
            for value in args {
                publish_value_aliases(*value, unpublished, aliases, escape_analysis);
            }
        }
        MirInstructionKind::LoadArgument { .. }
        | MirInstructionKind::ConstantI32(_)
        | MirInstructionKind::ConstantF64(_)
        | MirInstructionKind::BinaryI32 { .. }
        | MirInstructionKind::BinaryF64 { .. }
        | MirInstructionKind::CompareF64 { .. }
        | MirInstructionKind::NegF64 { .. }
        | MirInstructionKind::TruthyF64 { .. }
        | MirInstructionKind::ToInt32F64 { .. }
        | MirInstructionKind::I32ToF64 { .. }
        | MirInstructionKind::U32ToF64 { .. }
        | MirInstructionKind::RefineValue { .. }
        | MirInstructionKind::RefineCallTarget { .. }
        | MirInstructionKind::CheckBounds { .. }
        | MirInstructionKind::MergeValue { .. }
        | MirInstructionKind::MaterializeEnvironment { .. }
        | MirInstructionKind::LoadLocation { .. }
        | MirInstructionKind::StoreLocation { .. }
        | MirInstructionKind::Allocate { .. }
        | MirInstructionKind::CreateClosure { .. }
        | MirInstructionKind::CreateAsyncActivation { .. }
        | MirInstructionKind::CreateGeneratorObject { .. } => {}
    }
}

fn transfer_terminator_unpublished_state(
    terminator: &MirTerminatorKind,
    unpublished: &mut BTreeSet<ValueId>,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
    escape_analysis: &MirEscapeAnalysis,
) {
    match terminator {
        MirTerminatorKind::Return { value: Some(value) } | MirTerminatorKind::Throw { value } => {
            publish_value_aliases(*value, unpublished, aliases, escape_analysis);
        }
        MirTerminatorKind::Jump { .. }
        | MirTerminatorKind::Branch { .. }
        | MirTerminatorKind::Return { value: None } => {}
    }
}

fn value_is_definitely_unpublished(
    value: ValueId,
    unpublished: &BTreeSet<ValueId>,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
) -> bool {
    let Some(alias) = aliases.get(&value) else {
        return false;
    };
    !alias.may_alias_external_heap
        && !alias.candidates.is_empty()
        && alias
            .candidates
            .iter()
            .all(|candidate| unpublished.contains(candidate))
}

fn publish_value_aliases(
    value: ValueId,
    unpublished: &mut BTreeSet<ValueId>,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
    escape_analysis: &MirEscapeAnalysis,
) {
    let Some(alias) = aliases.get(&value) else {
        return;
    };
    for candidate in &alias.candidates {
        publish_candidate(*candidate, unpublished, escape_analysis);
    }
}

fn publish_candidate(
    candidate: ValueId,
    unpublished: &mut BTreeSet<ValueId>,
    escape_analysis: &MirEscapeAnalysis,
) {
    let mut worklist = vec![candidate];
    while let Some(candidate) = worklist.pop() {
        if !unpublished.remove(&candidate) {
            continue;
        }
        if let Some(info) = escape_analysis.candidate(candidate) {
            worklist.extend(info.retains.iter().copied());
        }
    }
}

fn collect_predecessors(
    function: &MirFunction,
) -> BTreeMap<super::ir::BlockId, BTreeSet<super::ir::BlockId>> {
    let mut predecessors = function
        .blocks
        .iter()
        .map(|block| (block.id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    for block in &function.blocks {
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => {
                predecessors.entry(target).or_default().insert(block.id);
            }
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                predecessors
                    .entry(then_target)
                    .or_default()
                    .insert(block.id);
                predecessors
                    .entry(else_target)
                    .or_default()
                    .insert(block.id);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
    }
    predecessors
}

fn next_synthetic_value_id(function: &MirFunction) -> Result<u32, IrVerificationError> {
    let max_value = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| instruction.result)
        .map(ValueId::raw)
        .max()
        .unwrap_or(0);
    max_value.checked_add(1).ok_or_else(|| IrVerificationError {
        stage: super::verifier::IrStage::Lir,
        function: function.name.clone(),
        message: "cannot synthesize a LIR value id beyond u32::MAX".to_string(),
    })
}

fn allocate_safepoint(
    function: &MirFunction,
    next_safepoint_id: &mut u32,
    kind: SafepointBehavior,
    origin: LoweringOrigin,
) -> Result<LirSafepoint, IrVerificationError> {
    let id = *next_safepoint_id;
    *next_safepoint_id = next_safepoint_id
        .checked_add(1)
        .ok_or_else(|| IrVerificationError {
            stage: super::verifier::IrStage::Lir,
            function: function.name.clone(),
            message: "too many safepoints to assign a stable id".to_string(),
        })?;
    Ok(LirSafepoint {
        id: SafepointId::new(id),
        kind,
        origin,
    })
}
