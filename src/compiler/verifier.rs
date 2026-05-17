use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use crate::runtime::host_wait::HostWaitKind;

use super::ir::{
    AllocationBehavior, AllocationFamily, BlockId, CallAbi, CallTarget, ClosureEnvironmentSource,
    EffectBundle, EnvironmentContract, ExceptionBehavior, HirFunction, HirOperationKind,
    HirTerminatorKind, LirFunction, LirInstruction, LirTerminatorKind, MemoryLocation, MirFunction,
    MirInstructionKind, MirTerminatorKind, SafepointBehavior, ValueId, WriteBarrierPlan,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrStage {
    Hir,
    Mir,
    Lir,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrVerificationError {
    pub stage: IrStage,
    pub function: String,
    pub message: String,
}

impl IrVerificationError {
    fn new(stage: IrStage, function: &str, message: impl Into<String>) -> Self {
        Self {
            stage,
            function: function.to_string(),
            message: message.into(),
        }
    }
}

impl fmt::Display for IrVerificationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} verifier rejected {}: {}",
            self.stage, self.function, self.message
        )
    }
}

impl Error for IrVerificationError {}

pub fn verify_hir_function(function: &HirFunction) -> Result<(), IrVerificationError> {
    verify_environment_contract(IrStage::Hir, &function.name, &function.environment)?;
    verify_block_graph(
        IrStage::Hir,
        &function.name,
        function.entry,
        &function.blocks,
    )?;
    verify_value_definitions(
        IrStage::Hir,
        &function.name,
        function
            .blocks
            .iter()
            .flat_map(|block| &block.operations)
            .map(|op| op.result),
    )?;
    let defined_values = collect_defined_values(
        function
            .blocks
            .iter()
            .flat_map(|block| &block.operations)
            .map(|op| op.result),
    );
    let predecessors = collect_hir_predecessors(function);
    for block in &function.blocks {
        for (operation_index, operation) in block.operations.iter().enumerate() {
            let mut operands = Vec::new();
            operation.visit_operands(|value| operands.push(value));
            for value in operands {
                expect_defined_value(
                    IrStage::Hir,
                    &function.name,
                    &defined_values,
                    value,
                    "HIR operand uses an undefined value",
                )?;
            }
            verify_value_producing_hir_operation(function, block.id, operation_index, operation)?;
            match operation.kind {
                HirOperationKind::MaterializeEnvironment { shape_id } => {
                    let expected_shape =
                        function.environment.lexical_shape_id.ok_or_else(|| {
                            IrVerificationError::new(
                                IrStage::Hir,
                                &function.name,
                                "materialized environments require a lexical shape id",
                            )
                        })?;
                    if shape_id != expected_shape {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} materializes lexical shape {} but the function contract requires {}",
                                block.id.raw(),
                                operation_index,
                                shape_id,
                                expected_shape
                            ),
                        ));
                    }
                }
                HirOperationKind::LoadEnvironmentSlot { slot } => {
                    verify_lifted_slot_membership(
                        IrStage::Hir,
                        &function.name,
                        &function.environment,
                        block.id,
                        operation_index,
                        slot,
                    )?;
                }
                HirOperationKind::StoreEnvironmentSlot {
                    slot, edge_kind, ..
                } => {
                    verify_lifted_slot_membership(
                        IrStage::Hir,
                        &function.name,
                        &function.environment,
                        block.id,
                        operation_index,
                        slot,
                    )?;
                    verify_store_barrier(
                        IrStage::Hir,
                        &function.name,
                        block.id,
                        operation_index,
                        edge_kind.requires_write_barrier(),
                        operation.effects.barrier,
                    )?;
                }
                HirOperationKind::LoadLocation {
                    location: MemoryLocation::EnvironmentSlot(slot),
                    ..
                }
                | HirOperationKind::StoreLocation {
                    location: MemoryLocation::EnvironmentSlot(slot),
                    ..
                } => {
                    verify_lifted_slot_membership(
                        IrStage::Hir,
                        &function.name,
                        &function.environment,
                        block.id,
                        operation_index,
                        slot,
                    )?;
                }
                HirOperationKind::StoreLocation {
                    location:
                        MemoryLocation::PrototypeVersionToken(_)
                        | MemoryLocation::DescriptorVersionToken(_),
                    ..
                } => {
                    return Err(IrVerificationError::new(
                        IrStage::Hir,
                        &function.name,
                        format!(
                            "block {} instruction {} stores to compiler-owned slot version tokens",
                            block.id.raw(),
                            operation_index
                        ),
                    ));
                }
                HirOperationKind::CreateClosure { environment, .. }
                    if matches!(environment, ClosureEnvironmentSource::Current) =>
                {
                    if function.environment.lexical_shape_id.is_none() {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} captures the current lexical environment without a lexical shape id",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                }
                HirOperationKind::CreateAsyncActivation { environment, .. }
                    if matches!(environment, ClosureEnvironmentSource::Current) =>
                {
                    if function.environment.lexical_shape_id.is_none() {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} captures the current lexical environment for an async activation without a lexical shape id",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                }
                HirOperationKind::CreateGeneratorObject { environment, .. }
                    if matches!(environment, ClosureEnvironmentSource::Current) =>
                {
                    if function.environment.lexical_shape_id.is_none() {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} captures the current lexical environment for a generator object without a lexical shape id",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                }
                HirOperationKind::Await { .. } => {
                    if matches!(operation.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} await must carry continuation-allocation metadata",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                    if !matches!(operation.effects.safepoint, SafepointBehavior::Call) {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} await must carry Call safepoint metadata",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                }
                HirOperationKind::Yield { .. } => {
                    if matches!(operation.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} yield must carry continuation-allocation metadata",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                    if !matches!(operation.effects.safepoint, SafepointBehavior::Call) {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} yield must carry Call safepoint metadata",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                }
                HirOperationKind::CheckBounds { .. } => {
                    if operation.effects != EffectBundle::NONE {
                        return Err(IrVerificationError::new(
                            IrStage::Hir,
                            &function.name,
                            format!(
                                "block {} instruction {} bounds checks must not carry effects",
                                block.id.raw(),
                                operation_index
                            ),
                        ));
                    }
                }
                HirOperationKind::MergeValue { ref inputs } => {
                    verify_merge_value_inputs(
                        IrStage::Hir,
                        &function.name,
                        &predecessors,
                        block.id,
                        operation_index,
                        operation.effects,
                        inputs,
                    )?;
                }
                _ => {}
            }
            if let HirOperationKind::StoreLocation {
                edge_kind,
                location,
                ..
            } = operation.kind
            {
                verify_store_barrier(
                    IrStage::Hir,
                    &function.name,
                    block.id,
                    operation_index,
                    edge_kind.requires_write_barrier(),
                    operation.effects.barrier,
                )?;
                if let MemoryLocation::EnvironmentSlot(slot) = location {
                    verify_lifted_slot_membership(
                        IrStage::Hir,
                        &function.name,
                        &function.environment,
                        block.id,
                        operation_index,
                        slot,
                    )?;
                }
            }
        }
        let mut operands = Vec::new();
        block
            .terminator
            .visit_operands(|value| operands.push(value));
        for value in operands {
            expect_defined_value(
                IrStage::Hir,
                &function.name,
                &defined_values,
                value,
                "HIR terminator uses an undefined value",
            )?;
        }
        verify_terminator_targets(
            IrStage::Hir,
            &function.name,
            &defined_block_ids(&function.blocks),
            &block.terminator.kind,
            ExceptionBehavior::Infallible,
        )?;
    }
    Ok(())
}

pub fn verify_mir_function(function: &MirFunction) -> Result<(), IrVerificationError> {
    verify_environment_contract(IrStage::Mir, &function.name, &function.environment)?;
    verify_block_graph(
        IrStage::Mir,
        &function.name,
        function.entry,
        &function.blocks,
    )?;
    verify_value_definitions(
        IrStage::Mir,
        &function.name,
        function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .map(|inst| inst.result),
    )?;
    let block_ids = defined_block_ids(&function.blocks);
    let predecessors = collect_mir_predecessors(function);
    let defined_values = collect_defined_values(
        function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .map(|inst| inst.result),
    );
    for block in &function.blocks {
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            let mut operands = Vec::new();
            instruction.visit_operands(|value| operands.push(value));
            for value in operands {
                expect_defined_value(
                    IrStage::Mir,
                    &function.name,
                    &defined_values,
                    value,
                    "MIR instruction uses an undefined SSA value",
                )?;
            }
            verify_value_producing_mir_instruction(
                function,
                block.id,
                instruction_index,
                instruction,
            )?;

            if !matches!(instruction.kind, MirInstructionKind::StoreLocation { .. })
                && !instruction.effects.barrier.is_none()
            {
                return Err(IrVerificationError::new(
                    IrStage::Mir,
                    &function.name,
                    format!(
                        "block {} instruction {} carries a barrier effect without a store",
                        block.id.raw(),
                        instruction_index
                    ),
                ));
            }

            if let MirInstructionKind::StoreLocation { edge_kind, .. } = instruction.kind {
                verify_store_barrier(
                    IrStage::Mir,
                    &function.name,
                    block.id,
                    instruction_index,
                    edge_kind.requires_write_barrier(),
                    instruction.effects.barrier,
                )?;
            }

            match instruction.kind {
                MirInstructionKind::MaterializeEnvironment { shape_id } => {
                    let expected_shape =
                        function.environment.lexical_shape_id.ok_or_else(|| {
                            IrVerificationError::new(
                                IrStage::Mir,
                                &function.name,
                                "materialized environments require a lexical shape id",
                            )
                        })?;
                    if shape_id != expected_shape {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} materializes lexical shape {} but the function contract requires {}",
                                block.id.raw(),
                                instruction_index,
                                shape_id,
                                expected_shape
                            ),
                        ));
                    }
                }
                MirInstructionKind::LoadLocation {
                    location: MemoryLocation::EnvironmentSlot(slot),
                    ..
                }
                | MirInstructionKind::StoreLocation {
                    location: MemoryLocation::EnvironmentSlot(slot),
                    ..
                } => {
                    verify_lifted_slot_membership(
                        IrStage::Mir,
                        &function.name,
                        &function.environment,
                        block.id,
                        instruction_index,
                        slot,
                    )?;
                }
                MirInstructionKind::StoreLocation {
                    location:
                        MemoryLocation::PrototypeVersionToken(_)
                        | MemoryLocation::DescriptorVersionToken(_),
                    ..
                } => {
                    return Err(IrVerificationError::new(
                        IrStage::Mir,
                        &function.name,
                        format!(
                            "block {} instruction {} stores to compiler-owned slot version tokens",
                            block.id.raw(),
                            instruction_index
                        ),
                    ));
                }
                MirInstructionKind::CreateClosure { .. } => {
                    if matches!(instruction.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} closure creation must carry allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} closure creation must carry AllocationSlowPath or ExplicitPoll safepoint metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::CreateAsyncActivation { .. } => {
                    if matches!(instruction.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} async activation creation must carry allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} async activation creation must carry AllocationSlowPath or ExplicitPoll safepoint metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::CreateGeneratorObject { .. } => {
                    if matches!(instruction.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} generator object creation must carry allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(
                        instruction.effects.safepoint,
                        SafepointBehavior::AllocationSlowPath | SafepointBehavior::ExplicitPoll
                    ) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} generator object creation must carry AllocationSlowPath or ExplicitPoll safepoint metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::CheckBounds { .. } => {
                    if instruction.effects != EffectBundle::NONE {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} bounds checks must not carry effects",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::RefineCallTarget { .. } => {
                    if instruction.effects != EffectBundle::NONE {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} call-target refinements must not carry effects",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::Await { .. } => {
                    if matches!(instruction.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} await must carry continuation-allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(instruction.effects.safepoint, SafepointBehavior::Call) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} await must carry Call safepoint metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::Yield { .. } => {
                    if matches!(instruction.effects.allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} yield must carry continuation-allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(instruction.effects.safepoint, SafepointBehavior::Call) {
                        return Err(IrVerificationError::new(
                            IrStage::Mir,
                            &function.name,
                            format!(
                                "block {} instruction {} yield must carry Call safepoint metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                }
                MirInstructionKind::MergeValue { ref inputs } => {
                    verify_merge_value_inputs(
                        IrStage::Mir,
                        &function.name,
                        &predecessors,
                        block.id,
                        instruction_index,
                        instruction.effects,
                        inputs,
                    )?;
                }
                _ => {}
            }

            if !matches!(instruction.effects.allocation, AllocationBehavior::None)
                && matches!(instruction.effects.safepoint, SafepointBehavior::None)
            {
                return Err(IrVerificationError::new(
                    IrStage::Mir,
                    &function.name,
                    format!(
                        "block {} instruction {} allocates without a safepoint policy",
                        block.id.raw(),
                        instruction_index
                    ),
                ));
            }

            if let MirInstructionKind::Call { abi, .. } = instruction.kind {
                verify_call_abi(
                    IrStage::Mir,
                    &function.name,
                    block.id,
                    instruction_index,
                    abi,
                    instruction.effects.safepoint,
                )?;
            }
            if let MirInstructionKind::Call {
                abi, ref target, ..
            } = instruction.kind
            {
                verify_call_target(
                    IrStage::Mir,
                    &function.name,
                    block.id,
                    instruction_index,
                    abi,
                    target,
                )?;
            }
            if let MirInstructionKind::Call { abi, host_wait, .. } = instruction.kind {
                verify_host_wait_metadata(
                    IrStage::Mir,
                    &function.name,
                    block.id,
                    instruction_index,
                    abi,
                    host_wait,
                )?;
            }

            if let Some(unwind_target) = instruction.effects.exception.unwind_target() {
                expect_defined_block(
                    IrStage::Mir,
                    &function.name,
                    &block_ids,
                    unwind_target,
                    "instruction unwinds to an unknown block",
                )?;
            }
        }

        let mut operands = Vec::new();
        block
            .terminator
            .visit_operands(|value| operands.push(value));
        for value in operands {
            expect_defined_value(
                IrStage::Mir,
                &function.name,
                &defined_values,
                value,
                "MIR terminator uses an undefined SSA value",
            )?;
        }
        verify_terminator_targets(
            IrStage::Mir,
            &function.name,
            &block_ids,
            &block.terminator.kind,
            block.terminator.effects.exception,
        )?;

        match (&block.terminator.kind, block.terminator.effects.safepoint) {
            (
                MirTerminatorKind::Jump {
                    is_loop_backedge: true,
                    ..
                },
                SafepointBehavior::LoopBackedge,
            )
            | (_, SafepointBehavior::None) => {}
            (
                MirTerminatorKind::Jump {
                    is_loop_backedge: true,
                    ..
                },
                _,
            ) => {
                return Err(IrVerificationError::new(
                    IrStage::Mir,
                    &function.name,
                    format!(
                        "block {} loop backedge terminator must carry LoopBackedge safepoint metadata",
                        block.id.raw()
                    ),
                ));
            }
            (_, SafepointBehavior::LoopBackedge) => {
                return Err(IrVerificationError::new(
                    IrStage::Mir,
                    &function.name,
                    format!(
                        "block {} non-loop terminator may not request a LoopBackedge safepoint",
                        block.id.raw()
                    ),
                ));
            }
            (_, _) => {}
        }
    }
    Ok(())
}

fn verify_environment_contract(
    stage: IrStage,
    function_name: &str,
    environment: &EnvironmentContract,
) -> Result<(), IrVerificationError> {
    if environment.requires_materialized_environment() && environment.lexical_shape_id.is_none() {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            "direct-eval-visible, cross-vThread-shared, or lifted bindings require a lexical shape id",
        ));
    }
    Ok(())
}

fn verify_lifted_slot_membership(
    stage: IrStage,
    function_name: &str,
    environment: &EnvironmentContract,
    block: BlockId,
    instruction_index: usize,
    slot: super::ir::EnvironmentSlotId,
) -> Result<(), IrVerificationError> {
    if !environment.has_lifted_slot(slot) {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} references lifted environment slot {} outside the function environment contract",
                block.raw(),
                instruction_index,
                slot.raw()
            ),
        ));
    }
    Ok(())
}

fn verify_store_barrier(
    stage: IrStage,
    function_name: &str,
    block: BlockId,
    instruction_index: usize,
    requires_write_barrier: bool,
    plan: WriteBarrierPlan,
) -> Result<(), IrVerificationError> {
    match (requires_write_barrier, plan) {
        (true, WriteBarrierPlan::None) => Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} gc-reference store requires an explicit write barrier",
                block.raw(),
                instruction_index
            ),
        )),
        (false, plan) if !plan.is_none() => Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} scalar store may not request a write barrier",
                block.raw(),
                instruction_index
            ),
        )),
        _ => Ok(()),
    }
}

fn verify_merge_value_inputs(
    stage: IrStage,
    function_name: &str,
    predecessors: &BTreeMap<BlockId, BTreeSet<BlockId>>,
    block: BlockId,
    instruction_index: usize,
    effects: EffectBundle,
    inputs: &[(BlockId, ValueId)],
) -> Result<(), IrVerificationError> {
    if effects != EffectBundle::NONE {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} merge values may not carry effect metadata",
                block.raw(),
                instruction_index
            ),
        ));
    }

    let expected_predecessors = predecessors.get(&block).cloned().unwrap_or_default();
    if expected_predecessors.len() < 2 {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} merge values require a join block with at least two predecessors",
                block.raw(),
                instruction_index
            ),
        ));
    }

    let mut seen = BTreeSet::new();
    for (predecessor, _) in inputs {
        if !expected_predecessors.contains(predecessor) {
            return Err(IrVerificationError::new(
                stage,
                function_name,
                format!(
                    "block {} instruction {} merge value references non-predecessor block {}",
                    block.raw(),
                    instruction_index,
                    predecessor.raw()
                ),
            ));
        }
        if !seen.insert(*predecessor) {
            return Err(IrVerificationError::new(
                stage,
                function_name,
                format!(
                    "block {} instruction {} merge value lists predecessor {} more than once",
                    block.raw(),
                    instruction_index,
                    predecessor.raw()
                ),
            ));
        }
    }

    if seen != expected_predecessors {
        let missing = expected_predecessors
            .difference(&seen)
            .map(|block| block.raw().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} merge value is missing predecessor mappings for blocks {}",
                block.raw(),
                instruction_index,
                missing
            ),
        ));
    }

    Ok(())
}

fn verify_value_producing_hir_operation(
    function: &HirFunction,
    block: BlockId,
    operation_index: usize,
    operation: &super::ir::HirOperation,
) -> Result<(), IrVerificationError> {
    let requires_result = matches!(
        operation.kind,
        HirOperationKind::LoadArgument { .. }
            | HirOperationKind::ConstantI32(_)
            | HirOperationKind::BinaryI32 { .. }
            | HirOperationKind::RefineValue { .. }
            | HirOperationKind::CheckBounds { .. }
            | HirOperationKind::MergeValue { .. }
            | HirOperationKind::MaterializeEnvironment { .. }
            | HirOperationKind::LoadEnvironmentSlot { .. }
            | HirOperationKind::LoadLocation { .. }
            | HirOperationKind::Allocate { .. }
            | HirOperationKind::CreateClosure { .. }
            | HirOperationKind::CreateAsyncActivation { .. }
            | HirOperationKind::CreateGeneratorObject { .. }
    );
    if requires_result && operation.result.is_none() {
        return Err(IrVerificationError::new(
            IrStage::Hir,
            &function.name,
            format!(
                "block {} instruction {} must define a result value",
                block.raw(),
                operation_index
            ),
        ));
    }
    Ok(())
}

fn verify_value_producing_mir_instruction(
    function: &MirFunction,
    block: BlockId,
    instruction_index: usize,
    instruction: &super::ir::MirInstruction,
) -> Result<(), IrVerificationError> {
    let requires_result = matches!(
        instruction.kind,
        MirInstructionKind::LoadArgument { .. }
            | MirInstructionKind::ConstantI32(_)
            | MirInstructionKind::BinaryI32 { .. }
            | MirInstructionKind::RefineValue { .. }
            | MirInstructionKind::RefineCallTarget { .. }
            | MirInstructionKind::CheckBounds { .. }
            | MirInstructionKind::MergeValue { .. }
            | MirInstructionKind::MaterializeEnvironment { .. }
            | MirInstructionKind::LoadLocation { .. }
            | MirInstructionKind::Allocate { .. }
            | MirInstructionKind::CreateClosure { .. }
            | MirInstructionKind::CreateAsyncActivation { .. }
            | MirInstructionKind::CreateGeneratorObject { .. }
    );
    if requires_result && instruction.result.is_none() {
        return Err(IrVerificationError::new(
            IrStage::Mir,
            &function.name,
            format!(
                "block {} instruction {} must define a result value",
                block.raw(),
                instruction_index
            ),
        ));
    }
    Ok(())
}

pub fn verify_lir_function(function: &LirFunction) -> Result<(), IrVerificationError> {
    verify_block_graph(
        IrStage::Lir,
        &function.name,
        function.entry,
        &function.blocks,
    )?;
    let predecessors = collect_lir_predecessors(function);
    verify_value_definitions(
        IrStage::Lir,
        &function.name,
        function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .map(LirInstruction::result),
    )?;
    let block_ids = defined_block_ids(&function.blocks);
    let defined_values = collect_defined_values(
        function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .map(LirInstruction::result),
    );
    let allocations = collect_allocations(function);
    let mut safepoint_ids = BTreeSet::new();
    for block in &function.blocks {
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            let mut operands = Vec::new();
            instruction.visit_operands(|value| operands.push(value));
            for value in operands {
                expect_defined_value(
                    IrStage::Lir,
                    &function.name,
                    &defined_values,
                    value,
                    "LIR instruction uses an undefined value",
                )?;
            }
            match instruction {
                LirInstruction::WriteBarrier { edge_kind, .. }
                    if !edge_kind.requires_write_barrier() =>
                {
                    return Err(IrVerificationError::new(
                        IrStage::Lir,
                        &function.name,
                        format!(
                            "block {} instruction {} emits a write barrier for a scalar edge",
                            block.id.raw(),
                            instruction_index
                        ),
                    ));
                }
                LirInstruction::Call(call) => {
                    verify_call_abi(
                        IrStage::Lir,
                        &function.name,
                        block.id,
                        instruction_index,
                        call.abi,
                        call.gc_point
                            .as_ref()
                            .map(|safepoint| safepoint.kind)
                            .unwrap_or(SafepointBehavior::None),
                    )?;
                    verify_call_target(
                        IrStage::Lir,
                        &function.name,
                        block.id,
                        instruction_index,
                        call.abi,
                        &call.target,
                    )?;
                    verify_host_wait_metadata(
                        IrStage::Lir,
                        &function.name,
                        block.id,
                        instruction_index,
                        call.abi,
                        call.host_wait,
                    )?;
                    if let Some(safepoint) = call.gc_point.as_ref() {
                        if !matches!(safepoint.kind, SafepointBehavior::Call) {
                            return Err(IrVerificationError::new(
                                IrStage::Lir,
                                &function.name,
                                format!(
                                    "block {} instruction {} encodes a non-call safepoint on a call",
                                    block.id.raw(),
                                    instruction_index
                                ),
                            ));
                        }
                        if !safepoint_ids.insert(safepoint.id) {
                            return Err(IrVerificationError::new(
                                IrStage::Lir,
                                &function.name,
                                format!("duplicate safepoint id {}", safepoint.id.raw()),
                            ));
                        }
                    }
                    if let Some(unwind_target) = call.exception.unwind_target() {
                        expect_defined_block(
                            IrStage::Lir,
                            &function.name,
                            &block_ids,
                            unwind_target,
                            "call unwinds to an unknown block",
                        )?;
                    }
                }
                LirInstruction::MergeValue { inputs, .. } => {
                    verify_merge_value_inputs(
                        IrStage::Lir,
                        &function.name,
                        &predecessors,
                        block.id,
                        instruction_index,
                        instruction.effects(),
                        inputs,
                    )?;
                }
                LirInstruction::InitializeClosure { closure, .. }
                    if allocations.get(closure) != Some(&AllocationFamily::Callable) =>
                {
                    return Err(IrVerificationError::new(
                        IrStage::Lir,
                        &function.name,
                        format!(
                            "block {} instruction {} must initialize a closure value produced by a callable allocation",
                            block.id.raw(),
                            instruction_index
                        ),
                    ));
                }
                LirInstruction::InitializeAsyncActivation { activation, .. }
                    if allocations.get(activation) != Some(&AllocationFamily::AsyncActivation) =>
                {
                    return Err(IrVerificationError::new(
                        IrStage::Lir,
                        &function.name,
                        format!(
                            "block {} instruction {} must initialize an async activation value produced by an async-activation allocation",
                            block.id.raw(),
                            instruction_index
                        ),
                    ));
                }
                LirInstruction::InitializeGeneratorObject { generator, .. }
                    if allocations.get(generator) != Some(&AllocationFamily::GeneratorObject) =>
                {
                    return Err(IrVerificationError::new(
                        IrStage::Lir,
                        &function.name,
                        format!(
                            "block {} instruction {} must initialize a generator object value produced by a generator-object allocation",
                            block.id.raw(),
                            instruction_index
                        ),
                    ));
                }
                LirInstruction::Await {
                    allocation,
                    gc_point,
                    ..
                } => {
                    if matches!(allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!(
                                "block {} instruction {} await must carry continuation-allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(gc_point.kind, SafepointBehavior::Call) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!(
                                "block {} instruction {} await must encode a Call safepoint",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !safepoint_ids.insert(gc_point.id) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!("duplicate safepoint id {}", gc_point.id.raw()),
                        ));
                    }
                }
                LirInstruction::Yield {
                    allocation,
                    gc_point,
                    ..
                } => {
                    if matches!(allocation, AllocationBehavior::None) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!(
                                "block {} instruction {} yield must carry continuation-allocation metadata",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !matches!(gc_point.kind, SafepointBehavior::Call) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!(
                                "block {} instruction {} yield must encode a Call safepoint",
                                block.id.raw(),
                                instruction_index
                            ),
                        ));
                    }
                    if !safepoint_ids.insert(gc_point.id) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!("duplicate safepoint id {}", gc_point.id.raw()),
                        ));
                    }
                }
                LirInstruction::Safepoint(safepoint)
                    if matches!(safepoint.kind, SafepointBehavior::Call) =>
                {
                    return Err(IrVerificationError::new(
                        IrStage::Lir,
                        &function.name,
                        format!(
                            "block {} instruction {} must encode call safepoints on the call itself",
                            block.id.raw(),
                            instruction_index
                        ),
                    ));
                }
                LirInstruction::Safepoint(safepoint) => {
                    if !safepoint_ids.insert(safepoint.id) {
                        return Err(IrVerificationError::new(
                            IrStage::Lir,
                            &function.name,
                            format!("duplicate safepoint id {}", safepoint.id.raw()),
                        ));
                    }
                }
                _ => {}
            }
        }
        let mut operands = Vec::new();
        block
            .terminator
            .visit_operands(|value| operands.push(value));
        for value in operands {
            expect_defined_value(
                IrStage::Lir,
                &function.name,
                &defined_values,
                value,
                "LIR terminator uses an undefined value",
            )?;
        }
        verify_terminator_targets(
            IrStage::Lir,
            &function.name,
            &block_ids,
            &block.terminator.kind,
            ExceptionBehavior::Infallible,
        )?;
    }
    Ok(())
}

fn verify_call_abi(
    stage: IrStage,
    function_name: &str,
    block: BlockId,
    instruction_index: usize,
    abi: CallAbi,
    safepoint: SafepointBehavior,
) -> Result<(), IrVerificationError> {
    match abi {
        CallAbi::Managed | CallAbi::RuntimeSafepoint | CallAbi::JitEntry | CallAbi::JitCallback
            if !matches!(safepoint, SafepointBehavior::Call) =>
        {
            Err(IrVerificationError::new(
                stage,
                function_name,
                format!(
                    "block {} instruction {} {:?} call must carry Call safepoint metadata",
                    block.raw(),
                    instruction_index,
                    abi
                ),
            ))
        }
        CallAbi::RuntimeNoSafepoint | CallAbi::Foreign
            if !matches!(safepoint, SafepointBehavior::None) =>
        {
            Err(IrVerificationError::new(
                stage,
                function_name,
                format!(
                    "block {} instruction {} {:?} call may not request a safepoint",
                    block.raw(),
                    instruction_index,
                    abi
                ),
            ))
        }
        _ => Ok(()),
    }
}

fn verify_call_target(
    stage: IrStage,
    function_name: &str,
    block: BlockId,
    instruction_index: usize,
    abi: CallAbi,
    target: &CallTarget,
) -> Result<(), IrVerificationError> {
    match (abi, target) {
        (CallAbi::RuntimeSafepoint | CallAbi::RuntimeNoSafepoint, CallTarget::RuntimeHelper(_)) => {
            Ok(())
        }
        (CallAbi::RuntimeSafepoint | CallAbi::RuntimeNoSafepoint, _) => {
            Err(IrVerificationError::new(
                stage,
                function_name,
                format!(
                    "block {} instruction {} {:?} call must target a runtime helper",
                    block.raw(),
                    instruction_index,
                    abi
                ),
            ))
        }
        (CallAbi::Managed, CallTarget::ManagedFunction(_) | CallTarget::Indirect(_)) => Ok(()),
        (CallAbi::Managed, _) => Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} Managed call must target a managed function or indirect callee",
                block.raw(),
                instruction_index
            ),
        )),
        (CallAbi::JitEntry, CallTarget::JitFragment(_) | CallTarget::Indirect(_)) => Ok(()),
        (CallAbi::JitEntry, _) => Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} JitEntry call must target a JIT fragment or indirect callee",
                block.raw(),
                instruction_index
            ),
        )),
        (CallAbi::JitCallback, CallTarget::ManagedFunction(_) | CallTarget::Indirect(_)) => Ok(()),
        (CallAbi::JitCallback, _) => Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} JitCallback call must target a managed function or indirect callee",
                block.raw(),
                instruction_index
            ),
        )),
        (CallAbi::Foreign, CallTarget::ForeignFunction(_) | CallTarget::Indirect(_)) => Ok(()),
        (CallAbi::Foreign, _) => Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} Foreign call must target a foreign function or indirect callee",
                block.raw(),
                instruction_index
            ),
        )),
    }
}

fn verify_host_wait_metadata(
    stage: IrStage,
    function_name: &str,
    block: BlockId,
    instruction_index: usize,
    abi: CallAbi,
    host_wait: Option<crate::runtime::host_wait::HostWaitSite>,
) -> Result<(), IrVerificationError> {
    let Some(host_wait) = host_wait else {
        return Ok(());
    };

    if !matches!(abi, CallAbi::Foreign) {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} only Foreign calls may carry explicit host-wait metadata",
                block.raw(),
                instruction_index
            ),
        ));
    }

    if matches!(host_wait.kind, HostWaitKind::HostCallback) {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} Foreign calls may not use HostCallback wait metadata",
                block.raw(),
                instruction_index
            ),
        ));
    }

    if !host_wait.transitions_to_native_safe {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!(
                "block {} instruction {} blocking Foreign calls must declare a native-safe transition",
                block.raw(),
                instruction_index
            ),
        ));
    }

    Ok(())
}

fn verify_block_graph<T>(
    stage: IrStage,
    function_name: &str,
    entry: BlockId,
    blocks: &[T],
) -> Result<(), IrVerificationError>
where
    T: HasBlockId,
{
    if blocks.is_empty() {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            "function has no blocks",
        ));
    }

    let mut block_ids = BTreeSet::new();
    for block in blocks {
        if !block_ids.insert(block.id()) {
            return Err(IrVerificationError::new(
                stage,
                function_name,
                format!("duplicate block id {}", block.id().raw()),
            ));
        }
    }
    if !block_ids.contains(&entry) {
        return Err(IrVerificationError::new(
            stage,
            function_name,
            format!("entry block {} is not defined", entry.raw()),
        ));
    }
    Ok(())
}

fn verify_value_definitions(
    stage: IrStage,
    function_name: &str,
    defs: impl Iterator<Item = Option<ValueId>>,
) -> Result<(), IrVerificationError> {
    let mut values = BTreeSet::new();
    for value in defs.flatten() {
        if !values.insert(value) {
            return Err(IrVerificationError::new(
                stage,
                function_name,
                format!("duplicate value definition {}", value.raw()),
            ));
        }
    }
    Ok(())
}

fn collect_defined_values(defs: impl Iterator<Item = Option<ValueId>>) -> BTreeSet<ValueId> {
    defs.flatten().collect()
}

fn collect_allocations(function: &LirFunction) -> BTreeMap<ValueId, AllocationFamily> {
    function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction {
            LirInstruction::Allocate { result, family, .. } => Some((*result, *family)),
            _ => None,
        })
        .collect()
}

fn expect_defined_value(
    stage: IrStage,
    function_name: &str,
    values: &BTreeSet<ValueId>,
    value: ValueId,
    message: &str,
) -> Result<(), IrVerificationError> {
    if values.contains(&value) {
        Ok(())
    } else {
        Err(IrVerificationError::new(
            stage,
            function_name,
            format!("{message}: {}", value.raw()),
        ))
    }
}

fn expect_defined_block(
    stage: IrStage,
    function_name: &str,
    blocks: &BTreeSet<BlockId>,
    block: BlockId,
    message: &str,
) -> Result<(), IrVerificationError> {
    if blocks.contains(&block) {
        Ok(())
    } else {
        Err(IrVerificationError::new(
            stage,
            function_name,
            format!("{message}: {}", block.raw()),
        ))
    }
}

fn verify_terminator_targets(
    stage: IrStage,
    function_name: &str,
    blocks: &BTreeSet<BlockId>,
    terminator: &impl TerminatorTargetView,
    exception: ExceptionBehavior,
) -> Result<(), IrVerificationError> {
    for target in terminator.targets() {
        expect_defined_block(
            stage,
            function_name,
            blocks,
            target,
            "terminator targets an unknown block",
        )?;
    }
    if let Some(unwind) = exception.unwind_target() {
        expect_defined_block(
            stage,
            function_name,
            blocks,
            unwind,
            "terminator unwinds to an unknown block",
        )?;
    }
    Ok(())
}

fn defined_block_ids<T>(blocks: &[T]) -> BTreeSet<BlockId>
where
    T: HasBlockId,
{
    blocks.iter().map(HasBlockId::id).collect()
}

fn collect_hir_predecessors(function: &HirFunction) -> BTreeMap<BlockId, BTreeSet<BlockId>> {
    collect_predecessors(
        function
            .blocks
            .iter()
            .map(|block| (block.id, &block.terminator.kind)),
    )
}

fn collect_mir_predecessors(function: &MirFunction) -> BTreeMap<BlockId, BTreeSet<BlockId>> {
    collect_predecessors(
        function
            .blocks
            .iter()
            .map(|block| (block.id, &block.terminator.kind)),
    )
}

fn collect_lir_predecessors(function: &LirFunction) -> BTreeMap<BlockId, BTreeSet<BlockId>> {
    collect_predecessors(
        function
            .blocks
            .iter()
            .map(|block| (block.id, &block.terminator.kind)),
    )
}

fn collect_predecessors<'a, T>(
    blocks: impl Iterator<Item = (BlockId, &'a T)>,
) -> BTreeMap<BlockId, BTreeSet<BlockId>>
where
    T: TerminatorTargets + 'a,
{
    let blocks = blocks.collect::<Vec<_>>();
    let mut predecessors = blocks
        .iter()
        .map(|(block_id, _)| (*block_id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    for (block_id, terminator) in blocks {
        for target in terminator.targets() {
            predecessors.entry(target).or_default().insert(block_id);
        }
    }
    predecessors
}

trait TerminatorTargets {
    fn targets(&self) -> Vec<BlockId>;
}

impl TerminatorTargets for HirTerminatorKind {
    fn targets(&self) -> Vec<BlockId> {
        match self {
            HirTerminatorKind::Jump { target, .. } => vec![*target],
            HirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            HirTerminatorKind::Return { .. } | HirTerminatorKind::Throw { .. } => Vec::new(),
        }
    }
}

impl TerminatorTargets for MirTerminatorKind {
    fn targets(&self) -> Vec<BlockId> {
        match self {
            MirTerminatorKind::Jump { target, .. } => vec![*target],
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => Vec::new(),
        }
    }
}

impl TerminatorTargets for LirTerminatorKind {
    fn targets(&self) -> Vec<BlockId> {
        match self {
            LirTerminatorKind::Jump { target, .. } => vec![*target],
            LirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            LirTerminatorKind::Return { .. } | LirTerminatorKind::Throw { .. } => Vec::new(),
        }
    }
}

trait HasBlockId {
    fn id(&self) -> BlockId;
}

impl HasBlockId for super::ir::HirBlock {
    fn id(&self) -> BlockId {
        self.id
    }
}

impl HasBlockId for super::ir::MirBlock {
    fn id(&self) -> BlockId {
        self.id
    }
}

impl HasBlockId for super::ir::LirBlock {
    fn id(&self) -> BlockId {
        self.id
    }
}

trait TerminatorTargetView {
    fn targets(&self) -> Vec<BlockId>;
}

impl TerminatorTargetView for HirTerminatorKind {
    fn targets(&self) -> Vec<BlockId> {
        match self {
            HirTerminatorKind::Jump { target, .. } => vec![*target],
            HirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            HirTerminatorKind::Return { .. } | HirTerminatorKind::Throw { .. } => Vec::new(),
        }
    }
}

impl TerminatorTargetView for MirTerminatorKind {
    fn targets(&self) -> Vec<BlockId> {
        match self {
            MirTerminatorKind::Jump { target, .. } => vec![*target],
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => Vec::new(),
        }
    }
}

impl TerminatorTargetView for LirTerminatorKind {
    fn targets(&self) -> Vec<BlockId> {
        match self {
            LirTerminatorKind::Jump { target, .. } => vec![*target],
            LirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            LirTerminatorKind::Return { .. } | LirTerminatorKind::Throw { .. } => Vec::new(),
        }
    }
}
