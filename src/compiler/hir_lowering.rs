use super::ir::{
    BlockId, ClosureEnvironmentSource, EffectBundle, EnvironmentContract, HirFunction,
    HirOperation, HirOperationKind, HirTerminator, HirTerminatorKind, MemoryLocation, MirBlock,
    MirFunction, MirInstruction, MirInstructionKind, MirTerminator, MirTerminatorKind, ValueId,
};
use super::verifier::{IrStage, IrVerificationError, verify_hir_function, verify_mir_function};

pub fn lower_hir_to_mir(function: &HirFunction) -> Result<MirFunction, IrVerificationError> {
    verify_hir_function(function)?;
    let environment = EnvironmentLoweringPlan::build(function)?;

    let mut blocks = Vec::with_capacity(function.blocks.len());
    for block in &function.blocks {
        let mut instructions = Vec::with_capacity(
            block.operations.len()
                + usize::from(environment.inject_entry_materialization(block.id)),
        );
        if let Some(materialize) = environment.synthetic_entry_materialization(block.id) {
            instructions.push(materialize);
        }
        for operation in &block.operations {
            instructions.push(lower_operation(function, &environment, operation)?);
        }
        blocks.push(MirBlock::new(
            block.id,
            instructions,
            lower_terminator(&block.terminator),
        ));
    }

    let lowered = MirFunction {
        name: function.name.clone(),
        entry: function.entry,
        environment: function.environment.clone(),
        blocks,
    };
    verify_mir_function(&lowered)?;
    Ok(lowered)
}

struct EnvironmentLoweringPlan {
    entry_block: BlockId,
    entry_value: Option<ValueId>,
    shape_id: Option<u32>,
    inject_entry_materialization: bool,
}

impl EnvironmentLoweringPlan {
    fn build(function: &HirFunction) -> Result<Self, IrVerificationError> {
        let mut explicit_materialization = None;
        let mut uses_environment_slots = false;
        let mut captures_current_environment = false;
        let mut max_value = 0u32;

        for block in &function.blocks {
            for (operation_index, operation) in block.operations.iter().enumerate() {
                if let Some(result) = operation.result {
                    max_value = max_value.max(result.raw());
                }

                match operation.kind {
                    HirOperationKind::MaterializeEnvironment { shape_id } => {
                        let result = operation.result.ok_or_else(|| {
                            IrVerificationError {
                                stage: IrStage::Hir,
                                function: function.name.clone(),
                                message: format!(
                                    "block {} instruction {} materialized environment must define a result",
                                    block.id.raw(),
                                    operation_index
                                ),
                            }
                        })?;
                        if block.id != function.entry || operation_index != 0 {
                            return Err(IrVerificationError {
                                stage: IrStage::Hir,
                                function: function.name.clone(),
                                message: format!(
                                    "block {} instruction {} materialized environment must appear first in the entry block",
                                    block.id.raw(),
                                    operation_index
                                ),
                            });
                        }
                        if explicit_materialization
                            .replace((result, shape_id))
                            .is_some()
                        {
                            return Err(IrVerificationError {
                                stage: IrStage::Hir,
                                function: function.name.clone(),
                                message: "multiple explicit environment materializations are not supported yet"
                                    .to_string(),
                            });
                        }
                    }
                    HirOperationKind::LoadEnvironmentSlot { .. }
                    | HirOperationKind::StoreEnvironmentSlot { .. } => {
                        uses_environment_slots = true;
                    }
                    HirOperationKind::CreateClosure { environment, .. } => {
                        captures_current_environment |=
                            matches!(environment, ClosureEnvironmentSource::Current);
                    }
                    HirOperationKind::CreateAsyncActivation { environment, .. } => {
                        captures_current_environment |=
                            matches!(environment, ClosureEnvironmentSource::Current);
                    }
                    HirOperationKind::CreateGeneratorObject { environment, .. } => {
                        captures_current_environment |=
                            matches!(environment, ClosureEnvironmentSource::Current);
                    }
                    _ => {}
                }
            }
        }

        if let Some((entry_value, shape_id)) = explicit_materialization {
            return Ok(Self {
                entry_block: function.entry,
                entry_value: Some(entry_value),
                shape_id: Some(shape_id),
                inject_entry_materialization: false,
            });
        }

        if uses_environment_slots
            || captures_current_environment
            || function.environment.requires_materialized_environment()
        {
            let shape_id = require_environment_shape_id(&function.name, &function.environment)?;
            let next_value = max_value
                .checked_add(1)
                .ok_or_else(|| IrVerificationError {
                    stage: IrStage::Hir,
                    function: function.name.clone(),
                    message: "cannot synthesize an environment value id beyond u32::MAX"
                        .to_string(),
                })?;
            return Ok(Self {
                entry_block: function.entry,
                entry_value: Some(ValueId::new(next_value)),
                shape_id: Some(shape_id),
                inject_entry_materialization: true,
            });
        }

        Ok(Self {
            entry_block: function.entry,
            entry_value: None,
            shape_id: None,
            inject_entry_materialization: false,
        })
    }

    fn inject_entry_materialization(&self, block: BlockId) -> bool {
        self.inject_entry_materialization
            && block == self.entry_block
            && self.entry_value.is_some()
            && self.shape_id.is_some()
    }

    fn synthetic_entry_materialization(&self, block: BlockId) -> Option<MirInstruction> {
        if !self.inject_entry_materialization(block) {
            return None;
        }

        Some(MirInstruction::new(
            self.entry_value,
            MirInstructionKind::MaterializeEnvironment {
                shape_id: self
                    .shape_id
                    .expect("shape present with synthesized environment"),
            },
            EffectBundle::default(),
        ))
    }

    fn environment_value(&self, function_name: &str) -> Result<ValueId, IrVerificationError> {
        self.entry_value.ok_or_else(|| IrVerificationError {
            stage: IrStage::Hir,
            function: function_name.to_string(),
            message: "lifted environment slot access requires a materialized environment"
                .to_string(),
        })
    }
}

fn lower_operation(
    function: &HirFunction,
    environment: &EnvironmentLoweringPlan,
    operation: &HirOperation,
) -> Result<MirInstruction, IrVerificationError> {
    let kind = match &operation.kind {
        HirOperationKind::LoadArgument { index } => {
            MirInstructionKind::LoadArgument { index: *index }
        }
        HirOperationKind::ConstantI32(value) => MirInstructionKind::ConstantI32(*value),
        HirOperationKind::ConstantF64(value_bits) => MirInstructionKind::ConstantF64(*value_bits),
        HirOperationKind::BinaryI32 { op, lhs, rhs } => MirInstructionKind::BinaryI32 {
            op: *op,
            lhs: *lhs,
            rhs: *rhs,
        },
        HirOperationKind::BinaryF64 { op, lhs, rhs } => MirInstructionKind::BinaryF64 {
            op: *op,
            lhs: *lhs,
            rhs: *rhs,
        },
        HirOperationKind::CompareF64 { op, lhs, rhs } => MirInstructionKind::CompareF64 {
            op: *op,
            lhs: *lhs,
            rhs: *rhs,
        },
        HirOperationKind::NegF64 { value } => MirInstructionKind::NegF64 { value: *value },
        HirOperationKind::TruthyF64 { value } => {
            MirInstructionKind::TruthyF64 { value: *value }
        }
        HirOperationKind::ToInt32F64 { value } => {
            MirInstructionKind::ToInt32F64 { value: *value }
        }
        HirOperationKind::I32ToF64 { value } => {
            MirInstructionKind::I32ToF64 { value: *value }
        }
        HirOperationKind::U32ToF64 { value } => {
            MirInstructionKind::U32ToF64 { value: *value }
        }
        HirOperationKind::RefineValue { value, refinement } => MirInstructionKind::RefineValue {
            value: *value,
            refinement: *refinement,
        },
        HirOperationKind::CheckBounds { index, length } => MirInstructionKind::CheckBounds {
            index: *index,
            length: *length,
        },
        HirOperationKind::MergeValue { inputs } => MirInstructionKind::MergeValue {
            inputs: inputs.clone(),
        },
        HirOperationKind::MaterializeEnvironment { shape_id } => {
            MirInstructionKind::MaterializeEnvironment {
                shape_id: *shape_id,
            }
        }
        HirOperationKind::LoadEnvironmentSlot { slot } => MirInstructionKind::LoadLocation {
            base: environment.environment_value(&function.name)?,
            location: MemoryLocation::EnvironmentSlot(*slot),
        },
        HirOperationKind::StoreEnvironmentSlot {
            slot,
            value,
            edge_kind,
        } => MirInstructionKind::StoreLocation {
            base: environment.environment_value(&function.name)?,
            location: MemoryLocation::EnvironmentSlot(*slot),
            value: *value,
            edge_kind: *edge_kind,
        },
        HirOperationKind::LoadLocation { base, location } => MirInstructionKind::LoadLocation {
            base: *base,
            location: *location,
        },
        HirOperationKind::StoreLocation {
            base,
            location,
            value,
            edge_kind,
        } => MirInstructionKind::StoreLocation {
            base: *base,
            location: *location,
            value: *value,
            edge_kind: *edge_kind,
        },
        HirOperationKind::Allocate { site, family } => MirInstructionKind::Allocate {
            site: *site,
            family: *family,
        },
        HirOperationKind::CreateClosure {
            site,
            metadata,
            environment: closure_environment,
            realm,
            home_object,
        } => MirInstructionKind::CreateClosure {
            site: *site,
            metadata: *metadata,
            environment: lower_closure_environment(
                &function.name,
                environment,
                *closure_environment,
            )?,
            realm: *realm,
            home_object: *home_object,
        },
        HirOperationKind::CreateAsyncActivation {
            site,
            metadata,
            environment: activation_environment,
            result_promise,
            realm,
            receiver,
            initial_resume_point,
        } => MirInstructionKind::CreateAsyncActivation {
            site: *site,
            metadata: *metadata,
            environment: lower_closure_environment(
                &function.name,
                environment,
                *activation_environment,
            )?,
            result_promise: *result_promise,
            realm: *realm,
            receiver: *receiver,
            initial_resume_point: *initial_resume_point,
        },
        HirOperationKind::CreateGeneratorObject {
            site,
            metadata,
            environment: generator_environment,
            realm,
            receiver,
            initial_resume_point,
        } => MirInstructionKind::CreateGeneratorObject {
            site: *site,
            metadata: *metadata,
            environment: lower_closure_environment(
                &function.name,
                environment,
                *generator_environment,
            )?,
            realm: *realm,
            receiver: *receiver,
            initial_resume_point: *initial_resume_point,
        },
        HirOperationKind::Await {
            activation,
            awaited,
            resume_point,
        } => MirInstructionKind::Await {
            activation: *activation,
            awaited: *awaited,
            resume_point: *resume_point,
        },
        HirOperationKind::Yield {
            generator,
            value,
            resume_point,
        } => MirInstructionKind::Yield {
            generator: *generator,
            value: *value,
            resume_point: *resume_point,
        },
        HirOperationKind::Call {
            target,
            abi,
            args,
            host_wait,
        } => MirInstructionKind::Call {
            target: target.clone(),
            abi: *abi,
            args: args.clone(),
            host_wait: *host_wait,
        },
    };

    let mut instruction = MirInstruction::new(operation.result, kind, operation.effects);
    if let Some(debug_site) = operation.debug_site.clone() {
        instruction = instruction.with_debug_site(debug_site);
    }
    Ok(instruction)
}

fn lower_terminator(terminator: &HirTerminator) -> MirTerminator {
    let kind = match &terminator.kind {
        HirTerminatorKind::Jump {
            target,
            is_loop_backedge,
        } => MirTerminatorKind::Jump {
            target: *target,
            is_loop_backedge: *is_loop_backedge,
        },
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } => MirTerminatorKind::Branch {
            condition: *condition,
            then_target: *then_target,
            else_target: *else_target,
        },
        HirTerminatorKind::Return { value } => MirTerminatorKind::Return { value: *value },
        HirTerminatorKind::Throw { value } => MirTerminatorKind::Throw { value: *value },
    };
    let mut lowered = MirTerminator::new(kind, terminator.effects);
    if let Some(debug_site) = terminator.debug_site.clone() {
        lowered = lowered.with_debug_site(debug_site);
    }
    lowered
}

fn require_environment_shape_id(
    function_name: &str,
    environment: &EnvironmentContract,
) -> Result<u32, IrVerificationError> {
    environment
        .lexical_shape_id
        .ok_or_else(|| IrVerificationError {
            stage: IrStage::Hir,
            function: function_name.to_string(),
            message:
                "materialized environments require a lexical shape id for stable metadata identity"
                    .to_string(),
        })
}

fn lower_closure_environment(
    function_name: &str,
    environment: &EnvironmentLoweringPlan,
    source: ClosureEnvironmentSource,
) -> Result<Option<ValueId>, IrVerificationError> {
    match source {
        ClosureEnvironmentSource::None => Ok(None),
        ClosureEnvironmentSource::Current => {
            Ok(Some(environment.environment_value(function_name)?))
        }
        ClosureEnvironmentSource::Explicit(value) => Ok(Some(value)),
    }
}
