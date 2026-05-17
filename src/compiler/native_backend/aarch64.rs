use std::collections::BTreeMap;

use super::{FunctionEmission, backend_error, round_up};
use crate::compiler::backend_plan::{
    BackendPlanError, ClosureInitEntrypoint, ForeignCallEntrypoint, JsCallEntrypoint,
    RuntimeHelperEntrypoint,
};
use crate::compiler::code_install::{
    CompilerIntrinsicEntrypoint, MachineCodeRelocation, MachineCodeRelocationKind,
    MachineCodeRelocationTarget, RuntimeSymbolTarget,
};
use crate::compiler::ir::{
    AllocationFamily, BarrierPlacement, BlockId, CallAbi, CallTarget, HeapEdgeKind,
    F64BinaryOp, F64CompareOp, I32BinaryOp, LirBlock, LirCall, LirFunction, LirInstruction,
    LirTerminatorKind, MemoryLocation, RuntimeHelperId, SafepointBehavior, ValueId,
};
use crate::compiler::verifier::verify_lir_function;
use crate::runtime::gc::pause_telemetry::GeneratedSafepointPollKind;

pub(super) const AARCH64_NOP: u32 = 0xd503_201f;
const AARCH64_RET: u32 = 0xd65f_03c0;
const AARCH64_STP_FP_LR_PREINDEX_16: u32 = 0xa9bf_7bfd;
const AARCH64_LDP_FP_LR_POSTINDEX_16: u32 = 0xa8c1_7bfd;

#[derive(Clone, Copy)]
enum CallArgument {
    ThreadState,
    Value(ValueId),
    Immediate(u64),
}

#[derive(Clone, Copy)]
enum FixupKind {
    Branch26,
    Branch19Cond { condition: u8 },
    CompareAndBranch19NonZero { register: u8 },
}

#[derive(Clone, Copy)]
struct Fixup {
    offset: u32,
    target: LabelId,
    kind: FixupKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LabelId(usize);

struct Assembler {
    bytes: Vec<u8>,
    labels: Vec<Option<u32>>,
    fixups: Vec<Fixup>,
    relocations: Vec<MachineCodeRelocation>,
}

impl Assembler {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            labels: Vec::new(),
            fixups: Vec::new(),
            relocations: Vec::new(),
        }
    }

    fn current_offset(&self) -> Result<u32, BackendPlanError> {
        u32::try_from(self.bytes.len())
            .map_err(|_| backend_error("assembled function overflowed u32"))
    }

    fn new_label(&mut self) -> LabelId {
        let label = LabelId(self.labels.len());
        self.labels.push(None);
        label
    }

    fn bind(&mut self, label: LabelId) -> Result<(), BackendPlanError> {
        let offset = self.current_offset()?;
        let slot = self
            .labels
            .get_mut(label.0)
            .ok_or_else(|| backend_error("invalid assembler label"))?;
        *slot = Some(offset);
        Ok(())
    }

    fn emit_u32(&mut self, instruction: u32) {
        self.bytes.extend_from_slice(&instruction.to_le_bytes());
    }

    fn emit_branch(&mut self, target: LabelId) -> Result<(), BackendPlanError> {
        let offset = self.current_offset()?;
        self.fixups.push(Fixup {
            offset,
            target,
            kind: FixupKind::Branch26,
        });
        self.emit_u32(0x1400_0000);
        Ok(())
    }

    fn emit_branch_if_non_zero(
        &mut self,
        register: u8,
        target: LabelId,
    ) -> Result<(), BackendPlanError> {
        let offset = self.current_offset()?;
        self.fixups.push(Fixup {
            offset,
            target,
            kind: FixupKind::CompareAndBranch19NonZero { register },
        });
        self.emit_u32(0xb500_0000 | u32::from(register));
        Ok(())
    }

    fn emit_conditional_branch(
        &mut self,
        condition: u8,
        target: LabelId,
    ) -> Result<(), BackendPlanError> {
        let offset = self.current_offset()?;
        self.fixups.push(Fixup {
            offset,
            target,
            kind: FixupKind::Branch19Cond { condition },
        });
        self.emit_u32(0x5400_0000 | u32::from(condition));
        Ok(())
    }

    fn emit_runtime_call(&mut self, target: RuntimeSymbolTarget) -> Result<(), BackendPlanError> {
        let offset = self.current_offset()?;
        self.relocations.push(MachineCodeRelocation {
            offset,
            kind: MachineCodeRelocationKind::Arm64Branch26,
            target: MachineCodeRelocationTarget::RuntimeSymbol(target),
            addend: 0,
        });
        self.emit_u32(0x9400_0000);
        Ok(())
    }

    fn finalize(mut self) -> Result<(Vec<u8>, Vec<MachineCodeRelocation>), BackendPlanError> {
        for fixup in self.fixups {
            let Some(target_offset) = self.labels.get(fixup.target.0).and_then(|label| *label)
            else {
                return Err(backend_error(
                    "assembler fixup references an unbound label",
                ));
            };
            match fixup.kind {
                FixupKind::Branch26 => patch_branch26(&mut self.bytes, fixup.offset, target_offset)?,
                FixupKind::Branch19Cond { condition } => {
                    patch_branch19_cond(&mut self.bytes, fixup.offset, target_offset, condition)?
                }
                FixupKind::CompareAndBranch19NonZero { register } => {
                    patch_cbnz19(&mut self.bytes, fixup.offset, target_offset, register)?
                }
            }
        }
        Ok((self.bytes, self.relocations))
    }
}

struct FrameLayout {
    outgoing_stack_bytes: usize,
    incoming_arg_slots: usize,
    frame_size: usize,
}

impl FrameLayout {
    fn new(function: &LirFunction) -> Result<Self, BackendPlanError> {
        let slot_count = collect_slots(function).len();
        let incoming_arg_slots = max_loaded_argument_count(function)?;
        let max_call_args = max_emitted_call_arg_count(function)?;
        let outgoing_stack_bytes = max_call_args.saturating_sub(8) * 8;
        let raw_size = outgoing_stack_bytes
            .checked_add(incoming_arg_slots * 8)
            .and_then(|value| value.checked_add(slot_count * 8))
            .and_then(|value| value.checked_add(8))
            .ok_or_else(|| backend_error("frame size overflowed usize"))?;
        Ok(Self {
            outgoing_stack_bytes,
            incoming_arg_slots,
            frame_size: round_up(raw_size, 16)?,
        })
    }

    fn slot_offset(&self, slot_index: usize) -> Result<u32, BackendPlanError> {
        let offset = self
            .outgoing_stack_bytes
            .checked_add(self.incoming_arg_slots * 8)
            .and_then(|value| value.checked_add(slot_index * 8))
            .ok_or_else(|| backend_error("slot offset overflowed usize"))?;
        u32::try_from(offset).map_err(|_| backend_error("slot offset overflowed u32"))
    }

    fn incoming_arg_offset(&self, arg_index: usize) -> Result<u32, BackendPlanError> {
        let offset = self
            .outgoing_stack_bytes
            .checked_add(arg_index * 8)
            .ok_or_else(|| backend_error("incoming argument offset overflowed usize"))?;
        u32::try_from(offset)
            .map_err(|_| backend_error("incoming argument offset overflowed u32"))
    }

    fn outgoing_stack_offset(&self, stack_arg_index: usize) -> Result<u32, BackendPlanError> {
        let offset = stack_arg_index
            .checked_mul(8)
            .ok_or_else(|| backend_error("outgoing stack-arg offset overflowed usize"))?;
        u32::try_from(offset).map_err(|_| backend_error("outgoing stack-arg offset overflowed u32"))
    }

    fn saved_x19_offset(&self) -> Result<u32, BackendPlanError> {
        let offset = self
            .frame_size
            .checked_sub(8)
            .ok_or_else(|| backend_error("saved register offset underflowed"))?;
        u32::try_from(offset).map_err(|_| backend_error("saved register offset overflowed u32"))
    }
}

struct FunctionCompiler<'a> {
    function: &'a LirFunction,
    assembler: Assembler,
    frame: FrameLayout,
    slots: BTreeMap<ValueId, usize>,
    block_labels: BTreeMap<BlockId, LabelId>,
    blocks: BTreeMap<BlockId, &'a LirBlock>,
    epilogue_label: LabelId,
}

impl<'a> FunctionCompiler<'a> {
    fn new(function: &'a LirFunction) -> Result<Self, BackendPlanError> {
        verify_lir_function(function)?;
        let slots = collect_slots(function);
        let frame = FrameLayout::new(function)?;
        let mut assembler = Assembler::new();
        let mut block_labels = BTreeMap::new();
        let mut blocks = BTreeMap::new();
        for block in &function.blocks {
            block_labels.insert(block.id, assembler.new_label());
            blocks.insert(block.id, block);
        }
        let epilogue_label = assembler.new_label();
        Ok(Self {
            function,
            assembler,
            frame,
            slots,
            block_labels,
            blocks,
            epilogue_label,
        })
    }

    fn compile(mut self) -> Result<FunctionEmission, BackendPlanError> {
        self.emit_prologue()?;
        let entry = *self
            .block_labels
            .get(&self.function.entry)
            .ok_or_else(|| backend_error("function entry block is missing a label"))?;
        self.assembler.emit_branch(entry)?;

        for block in &self.function.blocks {
            let label = *self
                .block_labels
                .get(&block.id)
                .ok_or_else(|| backend_error("function block is missing a label"))?;
            self.assembler.bind(label)?;
            for instruction in &block.instructions {
                self.emit_instruction(instruction)?;
            }
            self.emit_terminator(block.id, &block.terminator.kind)?;
        }

        self.assembler.bind(self.epilogue_label)?;
        self.emit_epilogue()?;
        let (bytes, relocations) = self.assembler.finalize()?;

        Ok(FunctionEmission {
            name: self.function.name.clone(),
            bytes,
            relocations,
        })
    }

    fn emit_prologue(&mut self) -> Result<(), BackendPlanError> {
        self.assembler.emit_u32(AARCH64_STP_FP_LR_PREINDEX_16);
        self.assembler.emit_u32(encode_add_imm(29, 31, 0));
        if self.frame.frame_size > 0 {
            self.assembler
                .emit_u32(encode_sub_imm(31, 31, self.frame.frame_size as u32)?);
            self.assembler.emit_u32(encode_str_x(19, 31, self.frame.saved_x19_offset()?)?);
        }
        self.spill_incoming_arguments()?;
        self.assembler.emit_u32(encode_add_imm(19, 0, 0));
        Ok(())
    }

    fn emit_epilogue(&mut self) -> Result<(), BackendPlanError> {
        if self.frame.frame_size > 0 {
            self.assembler.emit_u32(encode_ldr_x(19, 31, self.frame.saved_x19_offset()?)?);
            self.assembler
                .emit_u32(encode_add_imm(31, 31, self.frame.frame_size as u32));
        }
        self.assembler.emit_u32(AARCH64_LDP_FP_LR_POSTINDEX_16);
        self.assembler.emit_u32(AARCH64_RET);
        Ok(())
    }

    fn emit_instruction(&mut self, instruction: &LirInstruction) -> Result<(), BackendPlanError> {
        match instruction {
            LirInstruction::LoadArgument { result, index } => {
                self.emit_load_argument(*index)?;
                self.store_result(*result, 9)?;
            }
            LirInstruction::ConstantI32 { result, value } => {
                self.emit_load_immediate(9, *value as i64 as u64);
                self.store_result(*result, 9)?;
            }
            LirInstruction::ConstantF64 { result, value_bits } => {
                self.emit_load_immediate(9, *value_bits);
                self.store_result(*result, 9)?;
            }
            LirInstruction::BinaryI32 {
                result,
                op,
                lhs,
                rhs,
            } => {
                self.load_value_w(*lhs, 9)?;
                self.load_value_w(*rhs, 10)?;
                self.emit_binary_i32(*op)?;
                self.assembler.emit_u32(encode_sxtw(9, 9));
                self.store_result(*result, 9)?;
            }
            LirInstruction::BinaryF64 {
                result,
                op,
                lhs,
                rhs,
            } => {
                self.load_value_d(*lhs, 9)?;
                self.load_value_d(*rhs, 10)?;
                self.emit_binary_f64(*op);
                self.store_result_d(*result, 9)?;
            }
            LirInstruction::CompareF64 {
                result,
                op,
                lhs,
                rhs,
            } => {
                self.load_value_d(*lhs, 9)?;
                self.load_value_d(*rhs, 10)?;
                self.emit_compare_f64_boolean(*op)?;
                self.store_result(*result, 9)?;
            }
            LirInstruction::ToInt32F64 { result, value } => {
                self.load_value_d(*value, 9)?;
                self.emit_to_int32_f64()?;
                self.assembler.emit_u32(encode_sxtw(9, 9));
                self.store_result(*result, 9)?;
            }
            LirInstruction::I32ToF64 { result, value } => {
                self.load_value_w(*value, 9)?;
                self.emit_i32_to_f64();
                self.store_result_d(*result, 9)?;
            }
            LirInstruction::U32ToF64 { result, value } => {
                self.load_value_w(*value, 9)?;
                self.emit_u32_to_f64();
                self.store_result_d(*result, 9)?;
            }
            LirInstruction::NegF64 { result, value } => {
                self.load_value_d(*value, 9)?;
                self.assembler.emit_u32(encode_fneg_d(9, 9));
                self.store_result_d(*result, 9)?;
            }
            LirInstruction::TruthyF64 { result, value } => {
                self.load_value_d(*value, 9)?;
                self.emit_truthy_f64()?;
                self.store_result(*result, 9)?;
            }
            LirInstruction::MaterializeEnvironment { result, shape_id } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(
                        CompilerIntrinsicEntrypoint::MaterializeEnvironment,
                    ),
                    &[CallArgument::Immediate(u64::from(*shape_id))],
                )?;
                self.store_result(*result, 0)?;
            }
            LirInstruction::LoadLocation {
                result,
                base,
                location,
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::LoadLocation),
                    &[
                        CallArgument::Value(*base),
                        CallArgument::Immediate(u64::from(location_kind_code(*location))),
                        CallArgument::Immediate(u64::from(location_index(*location))),
                    ],
                )?;
                self.store_result(*result, 0)?;
            }
            LirInstruction::StoreLocation {
                base,
                location,
                value,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::StoreLocation),
                    &[
                        CallArgument::Value(*base),
                        CallArgument::Immediate(u64::from(location_kind_code(*location))),
                        CallArgument::Immediate(u64::from(location_index(*location))),
                        CallArgument::Value(*value),
                    ],
                )?;
            }
            LirInstruction::WriteBarrier {
                placement,
                base,
                location,
                value,
                edge_kind,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::WriteBarrier),
                    &[
                        CallArgument::Value(*base),
                        CallArgument::Immediate(u64::from(location_kind_code(*location))),
                        CallArgument::Immediate(u64::from(location_index(*location))),
                        CallArgument::Value(*value),
                        CallArgument::Immediate(u64::from(barrier_placement_code(*placement))),
                        CallArgument::Immediate(u64::from(heap_edge_kind_code(*edge_kind))),
                    ],
                )?;
            }
            LirInstruction::Allocate {
                result,
                site,
                family,
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::Allocate),
                    &[
                        CallArgument::Immediate(u64::from(site.raw())),
                        CallArgument::Immediate(u64::from(allocation_family_code(*family))),
                    ],
                )?;
                self.store_result(*result, 0)?;
            }
            LirInstruction::InitializeClosure {
                closure,
                metadata,
                environment,
                realm,
                home_object,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::ClosureInit(ClosureInitEntrypoint::InitializeOrdinaryClosure),
                    &[
                        CallArgument::Value(*closure),
                        CallArgument::Immediate(u64::from(metadata.raw())),
                        match environment {
                            Some(environment) => CallArgument::Value(*environment),
                            None => CallArgument::Immediate(0),
                        },
                        CallArgument::Value(*realm),
                        match home_object {
                            Some(home_object) => CallArgument::Value(*home_object),
                            None => CallArgument::Immediate(0),
                        },
                    ],
                )?;
            }
            LirInstruction::InitializeAsyncActivation {
                activation,
                metadata,
                environment,
                result_promise,
                realm,
                receiver,
                initial_resume_point,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(
                        CompilerIntrinsicEntrypoint::InitializeAsyncActivation,
                    ),
                    &[
                        CallArgument::Value(*activation),
                        CallArgument::Immediate(u64::from(metadata.raw())),
                        match environment {
                            Some(environment) => CallArgument::Value(*environment),
                            None => CallArgument::Immediate(0),
                        },
                        CallArgument::Value(*result_promise),
                        CallArgument::Value(*realm),
                        CallArgument::Value(*receiver),
                        CallArgument::Immediate(u64::from(*initial_resume_point)),
                    ],
                )?;
            }
            LirInstruction::InitializeGeneratorObject {
                generator,
                metadata,
                environment,
                realm,
                receiver,
                initial_resume_point,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(
                        CompilerIntrinsicEntrypoint::InitializeGeneratorObject,
                    ),
                    &[
                        CallArgument::Value(*generator),
                        CallArgument::Immediate(u64::from(metadata.raw())),
                        match environment {
                            Some(environment) => CallArgument::Value(*environment),
                            None => CallArgument::Immediate(0),
                        },
                        CallArgument::Value(*realm),
                        CallArgument::Value(*receiver),
                        CallArgument::Immediate(u64::from(*initial_resume_point)),
                    ],
                )?;
            }
            LirInstruction::Await {
                activation,
                awaited,
                resume_point,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::Await),
                    &[
                        CallArgument::Value(*activation),
                        CallArgument::Value(*awaited),
                        CallArgument::Immediate(u64::from(*resume_point)),
                    ],
                )?;
            }
            LirInstruction::Yield {
                generator,
                value,
                resume_point,
                ..
            } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::Yield),
                    &[
                        CallArgument::Value(*generator),
                        CallArgument::Value(*value),
                        CallArgument::Immediate(u64::from(*resume_point)),
                    ],
                )?;
            }
            LirInstruction::Safepoint(safepoint) => {
                self.emit_standalone_safepoint(safepoint.kind)?;
            }
            LirInstruction::Call(call) => self.emit_call(call)?,
            LirInstruction::MergeValue { .. } => {}
            LirInstruction::GuardRefinement { .. }
            | LirInstruction::GuardBoundsCheck { .. } => {
                return Err(backend_error(format!(
                    "native arm64 backend does not support `{}` in function {} yet",
                    instruction_name(instruction),
                    self.function.name
                )));
            }
        }
        Ok(())
    }

    fn emit_terminator(
        &mut self,
        block: BlockId,
        terminator: &LirTerminatorKind,
    ) -> Result<(), BackendPlanError> {
        match terminator {
            LirTerminatorKind::Jump { target, .. } => {
                self.emit_edge_merge_copies(block, *target)?;
                let label = *self
                    .block_labels
                    .get(target)
                    .ok_or_else(|| backend_error("jump target block is missing a label"))?;
                self.assembler.emit_branch(label)?;
            }
            LirTerminatorKind::Branch {
                condition,
                then_target,
                else_target,
            } => {
                self.load_value_x(*condition, 9)?;
                let then_label = *self
                    .block_labels
                    .get(then_target)
                    .ok_or_else(|| backend_error("then target block is missing a label"))?;
                let else_label = *self
                    .block_labels
                    .get(else_target)
                    .ok_or_else(|| backend_error("else target block is missing a label"))?;
                let then_edge_label = if self.block_has_merge_inputs(*then_target) {
                    Some(self.new_temporary_label())
                } else {
                    None
                };
                let else_edge_label = if self.block_has_merge_inputs(*else_target) {
                    Some(self.new_temporary_label())
                } else {
                    None
                };

                self.assembler
                    .emit_branch_if_non_zero(9, then_edge_label.unwrap_or(then_label))?;
                self.assembler.emit_branch(else_edge_label.unwrap_or(else_label))?;

                if let Some(edge_label) = then_edge_label {
                    self.assembler.bind(edge_label)?;
                    self.emit_edge_merge_copies(block, *then_target)?;
                    self.assembler.emit_branch(then_label)?;
                }
                if let Some(edge_label) = else_edge_label {
                    self.assembler.bind(edge_label)?;
                    self.emit_edge_merge_copies(block, *else_target)?;
                    self.assembler.emit_branch(else_label)?;
                }
            }
            LirTerminatorKind::Return { value } => {
                if let Some(value) = value {
                    self.load_value_x(*value, 0)?;
                } else {
                    self.emit_load_immediate(0, 0);
                }
                self.assembler.emit_branch(self.epilogue_label)?;
            }
            LirTerminatorKind::Throw { value } => {
                self.emit_external_call(
                    RuntimeSymbolTarget::CompilerIntrinsic(CompilerIntrinsicEntrypoint::Throw),
                    &[CallArgument::Value(*value)],
                )?;
                self.assembler.emit_branch(self.epilogue_label)?;
            }
        }
        Ok(())
    }

    fn block_has_merge_inputs(&self, block: BlockId) -> bool {
        self.blocks
            .get(&block)
            .map(|block| {
                block.instructions.iter().any(|instruction| {
                    matches!(instruction, LirInstruction::MergeValue { .. })
                })
            })
            .unwrap_or(false)
    }

    fn emit_edge_merge_copies(
        &mut self,
        predecessor: BlockId,
        target: BlockId,
    ) -> Result<(), BackendPlanError> {
        let Some(block) = self.blocks.get(&target).copied() else {
            return Err(backend_error("merge-copy target block is missing from function"));
        };
        for instruction in &block.instructions {
            let LirInstruction::MergeValue { result, inputs } = instruction else {
                continue;
            };
            let source = inputs
                .iter()
                .find(|(block, _)| *block == predecessor)
                .map(|(_, value)| *value)
                .ok_or_else(|| {
                    backend_error(format!(
                        "merge value {} in block {} is missing predecessor {}",
                        result.raw(),
                        target.raw(),
                        predecessor.raw()
                    ))
                })?;
            self.load_value_x(source, 9)?;
            self.store_result(*result, 9)?;
        }
        Ok(())
    }

    fn emit_call(&mut self, call: &LirCall) -> Result<(), BackendPlanError> {
        if call.exception.unwind_target().is_some() {
            return Err(backend_error(format!(
                "native arm64 backend does not support unwind edges in function {} yet",
                self.function.name
            )));
        }

        let (symbol, arguments) = call_symbol_and_arguments(call)?;
        self.emit_external_call(symbol, &arguments)?;
        if let Some(result) = call.result {
            self.store_result(result, 0)?;
        }
        Ok(())
    }

    fn emit_standalone_safepoint(
        &mut self,
        kind: SafepointBehavior,
    ) -> Result<(), BackendPlanError> {
        let kind = standalone_safepoint_poll_kind(kind)?;
        self.emit_external_call(
            RuntimeSymbolTarget::SafepointPoll(kind),
            &[CallArgument::ThreadState],
        )
    }

    fn emit_external_call(
        &mut self,
        symbol: RuntimeSymbolTarget,
        arguments: &[CallArgument],
    ) -> Result<(), BackendPlanError> {
        for (index, argument) in arguments.iter().enumerate() {
            match argument {
                CallArgument::ThreadState => {
                    self.assembler
                        .emit_u32(encode_add_imm(register_for_argument(index), 19, 0));
                }
                CallArgument::Value(value) => {
                    self.load_value_x(*value, register_for_argument(index))?;
                }
                CallArgument::Immediate(value) => {
                    self.emit_load_immediate(register_for_argument(index), *value);
                }
            }
        }

        if arguments.len() > 8 {
            for (stack_index, argument) in arguments.iter().enumerate().skip(8) {
                match argument {
                    CallArgument::ThreadState => {
                        self.assembler.emit_u32(encode_add_imm(9, 19, 0));
                        self.assembler.emit_u32(encode_str_x(
                            9,
                            31,
                            self.frame.outgoing_stack_offset(stack_index - 8)?,
                        )?);
                    }
                    CallArgument::Value(value) => {
                        self.load_value_x(*value, 9)?;
                        self.assembler.emit_u32(encode_str_x(
                            9,
                            31,
                            self.frame.outgoing_stack_offset(stack_index - 8)?,
                        )?);
                    }
                    CallArgument::Immediate(value) => {
                        self.emit_load_immediate(9, *value);
                        self.assembler.emit_u32(encode_str_x(
                            9,
                            31,
                            self.frame.outgoing_stack_offset(stack_index - 8)?,
                        )?);
                    }
                }
            }
        }

        self.assembler.emit_runtime_call(symbol)?;
        Ok(())
    }

    fn emit_load_argument(&mut self, index: usize) -> Result<(), BackendPlanError> {
        if index >= self.frame.incoming_arg_slots {
            return Err(backend_error(format!(
                "incoming argument {} is not available in function {}",
                index, self.function.name
            )));
        }
        self.assembler
            .emit_u32(encode_ldr_x(9, 31, self.frame.incoming_arg_offset(index)?)?);
        Ok(())
    }

    fn spill_incoming_arguments(&mut self) -> Result<(), BackendPlanError> {
        for index in 0..self.frame.incoming_arg_slots {
            if index <= 6 {
                self.assembler
                    .emit_u32(encode_add_imm(9, register_for_argument(index + 1), 0));
            } else {
                let stack_index = index - 7;
                let offset = u32::try_from(16usize + stack_index * 8).map_err(|_| {
                    backend_error("incoming stack-argument offset overflowed u32")
                })?;
                self.assembler.emit_u32(encode_ldr_x(9, 29, offset)?);
            }
            self.assembler
                .emit_u32(encode_str_x(9, 31, self.frame.incoming_arg_offset(index)?)?);
        }
        Ok(())
    }

    fn emit_binary_i32(&mut self, op: I32BinaryOp) -> Result<(), BackendPlanError> {
        match op {
            I32BinaryOp::Add => self.assembler.emit_u32(encode_add_reg_w(9, 9, 10)),
            I32BinaryOp::Sub => self.assembler.emit_u32(encode_sub_reg_w(9, 9, 10)),
            I32BinaryOp::Mul => self.assembler.emit_u32(encode_mul_w(9, 9, 10)),
            I32BinaryOp::Div => self.assembler.emit_u32(encode_sdiv_w(9, 9, 10)),
            I32BinaryOp::Rem => {
                self.assembler.emit_u32(encode_sdiv_w(11, 9, 10));
                self.assembler.emit_u32(encode_msub_w(9, 11, 10, 9));
            }
            I32BinaryOp::Shl => self.assembler.emit_u32(encode_lslv_w(9, 9, 10)),
            I32BinaryOp::Shr => self.assembler.emit_u32(encode_asrv_w(9, 9, 10)),
            I32BinaryOp::Ushr => self.assembler.emit_u32(encode_lsrv_w(9, 9, 10)),
            I32BinaryOp::BitAnd => self.assembler.emit_u32(encode_and_reg_w(9, 9, 10)),
            I32BinaryOp::BitOr => self.assembler.emit_u32(encode_orr_reg_w(9, 9, 10)),
            I32BinaryOp::BitXor => self.assembler.emit_u32(encode_eor_reg_w(9, 9, 10)),
            I32BinaryOp::Eq => self.emit_compare_boolean(0)?,
            I32BinaryOp::Ne => self.emit_compare_boolean(1)?,
            I32BinaryOp::Lt => self.emit_compare_boolean(11)?,
            I32BinaryOp::Le => self.emit_compare_boolean(13)?,
            I32BinaryOp::Gt => self.emit_compare_boolean(12)?,
            I32BinaryOp::Ge => self.emit_compare_boolean(10)?,
        }
        Ok(())
    }

    fn emit_compare_boolean(&mut self, condition: u8) -> Result<(), BackendPlanError> {
        self.assembler.emit_u32(encode_cmp_w(9, 10));
        self.emit_boolean_for_current_flags(condition)
    }

    fn emit_boolean_for_current_flags(&mut self, condition: u8) -> Result<(), BackendPlanError> {
        let true_label = self.new_temporary_label();
        let end_label = self.new_temporary_label();
        self.assembler.emit_conditional_branch(condition, true_label)?;
        self.emit_load_immediate(9, 0);
        self.assembler.emit_branch(end_label)?;
        self.assembler.bind(true_label)?;
        self.emit_load_immediate(9, 1);
        self.assembler.bind(end_label)?;
        Ok(())
    }

    fn emit_binary_f64(&mut self, op: F64BinaryOp) {
        match op {
            F64BinaryOp::Add => self.assembler.emit_u32(encode_fadd_d(9, 9, 10)),
            F64BinaryOp::Sub => self.assembler.emit_u32(encode_fsub_d(9, 9, 10)),
            F64BinaryOp::Mul => self.assembler.emit_u32(encode_fmul_d(9, 9, 10)),
            F64BinaryOp::Div => self.assembler.emit_u32(encode_fdiv_d(9, 9, 10)),
            F64BinaryOp::Rem => {
                self.assembler.emit_u32(encode_fdiv_d(11, 9, 10));
                self.assembler.emit_u32(encode_frintz_d(11, 11));
                self.assembler.emit_u32(encode_fmul_d(11, 11, 10));
                self.assembler.emit_u32(encode_fsub_d(9, 9, 11));
            }
        }
    }

    fn emit_to_int32_f64(&mut self) -> Result<(), BackendPlanError> {
        let nonfinite_label = self.new_temporary_label();
        let adjust_label = self.new_temporary_label();
        let end_label = self.new_temporary_label();

        self.assembler.emit_u32(encode_fcmp_d(9, 9));
        self.assembler.emit_conditional_branch(6, nonfinite_label)?;

        self.assembler.emit_u32(encode_fabs_d(11, 9));
        self.emit_load_immediate(10, f64::MAX.to_bits());
        self.assembler.emit_u32(encode_fmov_d_x(10, 10));
        self.assembler.emit_u32(encode_fcmp_d(11, 10));
        self.assembler.emit_conditional_branch(12, nonfinite_label)?;

        self.assembler.emit_u32(encode_frintz_d(11, 9));
        self.emit_load_immediate(10, 4_294_967_296.0f64.to_bits());
        self.assembler.emit_u32(encode_fmov_d_x(10, 10));
        self.assembler.emit_u32(encode_fdiv_d(12, 11, 10));
        self.assembler.emit_u32(encode_frintz_d(12, 12));
        self.assembler.emit_u32(encode_fmul_d(12, 12, 10));
        self.assembler.emit_u32(encode_fsub_d(11, 11, 12));
        self.assembler.emit_u32(encode_fcmp_zero_d(11));
        self.assembler.emit_conditional_branch(4, adjust_label)?;
        self.assembler.emit_u32(encode_fcvtzu_w_d(9, 11));
        self.assembler.emit_branch(end_label)?;

        self.assembler.bind(adjust_label)?;
        self.assembler.emit_u32(encode_fadd_d(11, 11, 10));
        self.assembler.emit_u32(encode_fcvtzu_w_d(9, 11));
        self.assembler.emit_branch(end_label)?;

        self.assembler.bind(nonfinite_label)?;
        self.emit_load_immediate(9, 0);

        self.assembler.bind(end_label)?;
        Ok(())
    }

    fn emit_i32_to_f64(&mut self) {
        self.assembler.emit_u32(encode_scvtf_d_w(9, 9));
    }

    fn emit_u32_to_f64(&mut self) {
        self.assembler.emit_u32(encode_ucvtf_d_w(9, 9));
    }

    fn emit_compare_f64_boolean(&mut self, op: F64CompareOp) -> Result<(), BackendPlanError> {
        self.assembler.emit_u32(encode_fcmp_d(9, 10));
        let condition = match op {
            F64CompareOp::Eq => 0,
            F64CompareOp::Ne => 1,
            F64CompareOp::Lt => 4,
            F64CompareOp::Le => 9,
            F64CompareOp::Gt => 12,
            F64CompareOp::Ge => 10,
        };
        self.emit_boolean_for_current_flags(condition)
    }

    fn emit_truthy_f64(&mut self) -> Result<(), BackendPlanError> {
        self.assembler.emit_u32(encode_fcmp_zero_d(9));
        let false_label = self.new_temporary_label();
        let end_label = self.new_temporary_label();
        self.assembler.emit_conditional_branch(0, false_label)?;
        self.assembler.emit_conditional_branch(6, false_label)?;
        self.emit_load_immediate(9, 1);
        self.assembler.emit_branch(end_label)?;
        self.assembler.bind(false_label)?;
        self.emit_load_immediate(9, 0);
        self.assembler.bind(end_label)?;
        Ok(())
    }

    fn new_temporary_label(&mut self) -> LabelId {
        self.assembler.new_label()
    }

    fn emit_load_immediate(&mut self, register: u8, value: u64) {
        let chunks = [
            (value & 0xffff) as u16,
            ((value >> 16) & 0xffff) as u16,
            ((value >> 32) & 0xffff) as u16,
            ((value >> 48) & 0xffff) as u16,
        ];
        let mut first = true;
        for (index, chunk) in chunks.into_iter().enumerate() {
            if !first && chunk == 0 {
                continue;
            }
            let shift = u8::try_from(index).expect("chunk index fits u8") * 16;
            if first {
                self.assembler.emit_u32(encode_movz(register, chunk, shift));
                first = false;
            } else {
                self.assembler.emit_u32(encode_movk(register, chunk, shift));
            }
        }
        if first {
            self.assembler.emit_u32(encode_movz(register, 0, 0));
        }
    }

    fn load_value_x(&mut self, value: ValueId, register: u8) -> Result<(), BackendPlanError> {
        let slot = *self.slots.get(&value).ok_or_else(|| {
            backend_error(format!("value {} is not backed by a stack slot", value.raw()))
        })?;
        self.assembler.emit_u32(encode_ldr_x(register, 31, self.frame.slot_offset(slot)?)?);
        Ok(())
    }

    fn load_value_w(&mut self, value: ValueId, register: u8) -> Result<(), BackendPlanError> {
        let slot = *self.slots.get(&value).ok_or_else(|| {
            backend_error(format!("value {} is not backed by a stack slot", value.raw()))
        })?;
        self.assembler.emit_u32(encode_ldr_w(register, 31, self.frame.slot_offset(slot)?)?);
        Ok(())
    }

    fn load_value_d(&mut self, value: ValueId, register: u8) -> Result<(), BackendPlanError> {
        let slot = *self.slots.get(&value).ok_or_else(|| {
            backend_error(format!("value {} is not backed by a stack slot", value.raw()))
        })?;
        self.assembler.emit_u32(encode_ldr_d(register, 31, self.frame.slot_offset(slot)?)?);
        Ok(())
    }

    fn store_result(&mut self, value: ValueId, register: u8) -> Result<(), BackendPlanError> {
        let slot = *self.slots.get(&value).ok_or_else(|| {
            backend_error(format!("result {} is not backed by a stack slot", value.raw()))
        })?;
        self.assembler.emit_u32(encode_str_x(register, 31, self.frame.slot_offset(slot)?)?);
        Ok(())
    }

    fn store_result_d(&mut self, value: ValueId, register: u8) -> Result<(), BackendPlanError> {
        let slot = *self.slots.get(&value).ok_or_else(|| {
            backend_error(format!("result {} is not backed by a stack slot", value.raw()))
        })?;
        self.assembler.emit_u32(encode_str_d(register, 31, self.frame.slot_offset(slot)?)?);
        Ok(())
    }
}

pub(super) fn compile_aarch64_function(
    function: &LirFunction,
) -> Result<FunctionEmission, BackendPlanError> {
    FunctionCompiler::new(function)?.compile()
}

fn collect_slots(function: &LirFunction) -> BTreeMap<ValueId, usize> {
    let mut slots = BTreeMap::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            if let Some(result) = instruction.result() {
                let next_slot = slots.len();
                slots.entry(result).or_insert(next_slot);
            }
        }
    }
    slots
}

fn max_loaded_argument_count(function: &LirFunction) -> Result<usize, BackendPlanError> {
    let mut max_index = None;
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::LoadArgument { index, .. } = instruction else {
                continue;
            };
            max_index = Some(max_index.map_or(*index, |current: usize| current.max(*index)));
        }
    }
    max_index
        .map(|index| {
            index
                .checked_add(1)
                .ok_or_else(|| backend_error("incoming argument count overflowed usize"))
        })
        .transpose()
        .map(|count| count.unwrap_or(0))
}

fn max_emitted_call_arg_count(function: &LirFunction) -> Result<usize, BackendPlanError> {
    let mut max_args = 0usize;
    for block in &function.blocks {
        for instruction in &block.instructions {
            let args = emitted_call_arg_count(instruction)?;
            max_args = max_args.max(args);
        }
        if matches!(block.terminator.kind, LirTerminatorKind::Throw { .. }) {
            max_args = max_args.max(1);
        }
    }
    Ok(max_args)
}

fn emitted_call_arg_count(instruction: &LirInstruction) -> Result<usize, BackendPlanError> {
    match instruction {
        LirInstruction::MaterializeEnvironment { .. } => Ok(1),
        LirInstruction::LoadLocation { .. } => Ok(3),
        LirInstruction::StoreLocation { .. } => Ok(4),
        LirInstruction::WriteBarrier { .. } => Ok(6),
        LirInstruction::Allocate { .. } => Ok(2),
        LirInstruction::InitializeClosure { .. } => Ok(5),
        LirInstruction::InitializeAsyncActivation { .. } => Ok(7),
        LirInstruction::InitializeGeneratorObject { .. } => Ok(6),
        LirInstruction::Await { .. } => Ok(3),
        LirInstruction::Yield { .. } => Ok(3),
        LirInstruction::Safepoint(_) => Ok(1),
        LirInstruction::Call(call) => call_argument_count(call),
        LirInstruction::GuardRefinement { .. }
        | LirInstruction::GuardBoundsCheck { .. } => Err(backend_error(format!(
            "native arm64 backend does not support `{}` yet",
            instruction_name(instruction)
        ))),
        LirInstruction::LoadArgument { .. }
        | LirInstruction::ConstantI32 { .. }
        | LirInstruction::ConstantF64 { .. }
        | LirInstruction::BinaryI32 { .. }
        | LirInstruction::BinaryF64 { .. }
        | LirInstruction::CompareF64 { .. }
        | LirInstruction::NegF64 { .. }
        | LirInstruction::TruthyF64 { .. }
        | LirInstruction::ToInt32F64 { .. }
        | LirInstruction::I32ToF64 { .. }
        | LirInstruction::U32ToF64 { .. }
        | LirInstruction::MergeValue { .. } => Ok(0),
    }
}

fn call_argument_count(call: &LirCall) -> Result<usize, BackendPlanError> {
    match (&call.target, call.abi) {
        (CallTarget::RuntimeHelper(_), CallAbi::RuntimeNoSafepoint | CallAbi::RuntimeSafepoint) => {
            Ok(2 + call.args.len())
        }
        (CallTarget::ManagedFunction(_), CallAbi::Managed | CallAbi::JitCallback)
        | (CallTarget::JitFragment(_), CallAbi::JitEntry)
        | (CallTarget::ForeignFunction(_), CallAbi::Foreign)
        | (CallTarget::Indirect(_), CallAbi::Managed | CallAbi::JitEntry | CallAbi::JitCallback | CallAbi::Foreign) => Ok(2 + call.args.len()),
        _ => Err(backend_error(format!(
            "native arm64 backend does not support call target {:?} with ABI {:?} yet",
            call.target, call.abi
        ))),
    }
}

fn call_symbol_and_arguments(
    call: &LirCall,
) -> Result<(RuntimeSymbolTarget, Vec<CallArgument>), BackendPlanError> {
    match (&call.target, call.abi) {
        (CallTarget::RuntimeHelper(helper_id), CallAbi::RuntimeNoSafepoint) => Ok((
            RuntimeSymbolTarget::RuntimeHelper {
                entrypoint: RuntimeHelperEntrypoint::InvokeNoSafepointRuntimeHelper,
                helper_id: Some(helper_id.raw()),
            },
            runtime_helper_call_arguments(*helper_id, &call.args),
        )),
        (CallTarget::RuntimeHelper(helper_id), CallAbi::RuntimeSafepoint) => Ok((
            RuntimeSymbolTarget::RuntimeHelper {
                entrypoint: RuntimeHelperEntrypoint::InvokeRuntimeHelper,
                helper_id: Some(helper_id.raw()),
            },
            runtime_helper_call_arguments(*helper_id, &call.args),
        )),
        (CallTarget::ManagedFunction(function_id), CallAbi::Managed) => Ok((
            RuntimeSymbolTarget::JsCall {
                entrypoint: JsCallEntrypoint::ManagedDirect,
                direct_target: Some(*function_id),
                argument_count: u32::try_from(call.args.len())
                    .map_err(|_| backend_error("managed-call argument count overflowed u32"))?,
            },
            direct_call_arguments(u64::from(*function_id), &call.args),
        )),
        (CallTarget::ManagedFunction(function_id), CallAbi::JitCallback) => Ok((
            RuntimeSymbolTarget::JsCall {
                entrypoint: JsCallEntrypoint::JitCallbackDirect,
                direct_target: Some(*function_id),
                argument_count: u32::try_from(call.args.len())
                    .map_err(|_| backend_error("jit-callback argument count overflowed u32"))?,
            },
            direct_call_arguments(u64::from(*function_id), &call.args),
        )),
        (CallTarget::JitFragment(fragment_id), CallAbi::JitEntry) => Ok((
            RuntimeSymbolTarget::JsCall {
                entrypoint: JsCallEntrypoint::JitEntryDirect,
                direct_target: Some(*fragment_id),
                argument_count: u32::try_from(call.args.len())
                    .map_err(|_| backend_error("jit-entry argument count overflowed u32"))?,
            },
            direct_call_arguments(u64::from(*fragment_id), &call.args),
        )),
        (CallTarget::ForeignFunction(function_id), CallAbi::Foreign) => Ok((
            RuntimeSymbolTarget::ForeignCall {
                entrypoint: ForeignCallEntrypoint::Direct,
                direct_target: Some(*function_id),
                argument_count: u32::try_from(call.args.len())
                    .map_err(|_| backend_error("foreign-call argument count overflowed u32"))?,
            },
            direct_call_arguments(u64::from(*function_id), &call.args),
        )),
        (CallTarget::Indirect(callee), CallAbi::Managed) => Ok((
            RuntimeSymbolTarget::JsCall {
                entrypoint: JsCallEntrypoint::ManagedIndirect,
                direct_target: None,
                argument_count: u32::try_from(call.args.len()).map_err(|_| {
                    backend_error("managed indirect-call argument count overflowed u32")
                })?,
            },
            indirect_call_arguments(*callee, &call.args),
        )),
        (CallTarget::Indirect(callee), CallAbi::JitEntry) => Ok((
            RuntimeSymbolTarget::JsCall {
                entrypoint: JsCallEntrypoint::JitEntryIndirect,
                direct_target: None,
                argument_count: u32::try_from(call.args.len()).map_err(|_| {
                    backend_error("jit-entry indirect-call argument count overflowed u32")
                })?,
            },
            indirect_call_arguments(*callee, &call.args),
        )),
        (CallTarget::Indirect(callee), CallAbi::JitCallback) => Ok((
            RuntimeSymbolTarget::JsCall {
                entrypoint: JsCallEntrypoint::JitCallbackIndirect,
                direct_target: None,
                argument_count: u32::try_from(call.args.len()).map_err(|_| {
                    backend_error("jit-callback indirect-call argument count overflowed u32")
                })?,
            },
            indirect_call_arguments(*callee, &call.args),
        )),
        (CallTarget::Indirect(callee), CallAbi::Foreign) => Ok((
            RuntimeSymbolTarget::ForeignCall {
                entrypoint: ForeignCallEntrypoint::Indirect,
                direct_target: None,
                argument_count: u32::try_from(call.args.len()).map_err(|_| {
                    backend_error("foreign indirect-call argument count overflowed u32")
                })?,
            },
            indirect_call_arguments(*callee, &call.args),
        )),
        _ => Err(backend_error(format!(
            "native arm64 backend does not support call target {:?} with ABI {:?} yet",
            call.target, call.abi
        ))),
    }
}

fn runtime_helper_call_arguments(helper_id: RuntimeHelperId, args: &[ValueId]) -> Vec<CallArgument> {
    let mut values = Vec::with_capacity(2 + args.len());
    values.push(CallArgument::ThreadState);
    values.push(CallArgument::Immediate(u64::from(helper_id.raw())));
    values.extend(args.iter().copied().map(CallArgument::Value));
    values
}

fn direct_call_arguments(target_id: u64, args: &[ValueId]) -> Vec<CallArgument> {
    let mut values = Vec::with_capacity(2 + args.len());
    values.push(CallArgument::ThreadState);
    values.push(CallArgument::Immediate(target_id));
    values.extend(args.iter().copied().map(CallArgument::Value));
    values
}

fn indirect_call_arguments(callee: ValueId, args: &[ValueId]) -> Vec<CallArgument> {
    let mut values = Vec::with_capacity(2 + args.len());
    values.push(CallArgument::ThreadState);
    values.push(CallArgument::Value(callee));
    values.extend(args.iter().copied().map(CallArgument::Value));
    values
}

fn standalone_safepoint_poll_kind(
    kind: SafepointBehavior,
) -> Result<GeneratedSafepointPollKind, BackendPlanError> {
    match kind {
        SafepointBehavior::AllocationSlowPath => Ok(GeneratedSafepointPollKind::AllocationSlowPath),
        SafepointBehavior::ExplicitPoll => Ok(GeneratedSafepointPollKind::Explicit),
        SafepointBehavior::LoopBackedge => Ok(GeneratedSafepointPollKind::LoopBackedge),
        SafepointBehavior::None | SafepointBehavior::Call => Err(backend_error(format!(
            "native arm64 backend does not support standalone safepoint kind {:?}",
            kind
        ))),
    }
}

fn instruction_name(instruction: &LirInstruction) -> &'static str {
    match instruction {
        LirInstruction::LoadArgument { .. } => "LoadArgument",
        LirInstruction::ConstantI32 { .. } => "ConstantI32",
        LirInstruction::ConstantF64 { .. } => "ConstantF64",
        LirInstruction::BinaryI32 { .. } => "BinaryI32",
        LirInstruction::BinaryF64 { .. } => "BinaryF64",
        LirInstruction::CompareF64 { .. } => "CompareF64",
        LirInstruction::NegF64 { .. } => "NegF64",
        LirInstruction::TruthyF64 { .. } => "TruthyF64",
        LirInstruction::ToInt32F64 { .. } => "ToInt32F64",
        LirInstruction::I32ToF64 { .. } => "I32ToF64",
        LirInstruction::U32ToF64 { .. } => "U32ToF64",
        LirInstruction::MaterializeEnvironment { .. } => "MaterializeEnvironment",
        LirInstruction::LoadLocation { .. } => "LoadLocation",
        LirInstruction::StoreLocation { .. } => "StoreLocation",
        LirInstruction::Allocate { .. } => "Allocate",
        LirInstruction::InitializeClosure { .. } => "InitializeClosure",
        LirInstruction::InitializeAsyncActivation { .. } => "InitializeAsyncActivation",
        LirInstruction::InitializeGeneratorObject { .. } => "InitializeGeneratorObject",
        LirInstruction::WriteBarrier { .. } => "WriteBarrier",
        LirInstruction::GuardRefinement { .. } => "GuardRefinement",
        LirInstruction::GuardBoundsCheck { .. } => "GuardBoundsCheck",
        LirInstruction::MergeValue { .. } => "MergeValue",
        LirInstruction::Await { .. } => "Await",
        LirInstruction::Yield { .. } => "Yield",
        LirInstruction::Call(_) => "Call",
        LirInstruction::Safepoint(_) => "Safepoint",
    }
}

fn patch_branch26(
    bytes: &mut [u8],
    offset: u32,
    target_offset: u32,
) -> Result<(), BackendPlanError> {
    let index = usize::try_from(offset).expect("u32 fits usize");
    let delta = i64::from(target_offset) - i64::from(offset);
    if delta % 4 != 0 {
        return Err(backend_error("local branch26 target is not 4-byte aligned"));
    }
    let scaled = delta / 4;
    if !(-(1i64 << 25)..=((1i64 << 25) - 1)).contains(&scaled) {
        return Err(backend_error(
            "local branch26 target does not fit in 26 bits",
        ));
    }
    let mut word = [0u8; 4];
    word.copy_from_slice(&bytes[index..index + 4]);
    let patched =
        (u32::from_le_bytes(word) & !0x03ff_ffff) | ((scaled as i32 as u32) & 0x03ff_ffff);
    bytes[index..index + 4].copy_from_slice(&patched.to_le_bytes());
    Ok(())
}

fn patch_branch19_cond(
    bytes: &mut [u8],
    offset: u32,
    target_offset: u32,
    condition: u8,
) -> Result<(), BackendPlanError> {
    let index = usize::try_from(offset).expect("u32 fits usize");
    let delta = i64::from(target_offset) - i64::from(offset);
    if delta % 4 != 0 {
        return Err(backend_error(
            "local conditional-branch target is not 4-byte aligned",
        ));
    }
    let scaled = delta / 4;
    if !(-(1i64 << 18)..=((1i64 << 18) - 1)).contains(&scaled) {
        return Err(backend_error(
            "local conditional-branch target does not fit in 19 bits",
        ));
    }
    let patched =
        0x5400_0000 | (((scaled as i32 as u32) & 0x7ffff) << 5) | u32::from(condition & 0xf);
    bytes[index..index + 4].copy_from_slice(&patched.to_le_bytes());
    Ok(())
}

fn patch_cbnz19(
    bytes: &mut [u8],
    offset: u32,
    target_offset: u32,
    register: u8,
) -> Result<(), BackendPlanError> {
    let index = usize::try_from(offset).expect("u32 fits usize");
    let delta = i64::from(target_offset) - i64::from(offset);
    if delta % 4 != 0 {
        return Err(backend_error(
            "local compare-and-branch target is not 4-byte aligned",
        ));
    }
    let scaled = delta / 4;
    if !(-(1i64 << 18)..=((1i64 << 18) - 1)).contains(&scaled) {
        return Err(backend_error(
            "local compare-and-branch target does not fit in 19 bits",
        ));
    }
    let patched = 0xb500_0000 | (((scaled as i32 as u32) & 0x7ffff) << 5) | u32::from(register);
    bytes[index..index + 4].copy_from_slice(&patched.to_le_bytes());
    Ok(())
}

fn register_for_argument(index: usize) -> u8 {
    u8::try_from(index).expect("argument register index fits u8")
}

fn encode_add_imm(rd: u8, rn: u8, imm: u32) -> u32 {
    0x9100_0000 | ((imm & 0x0fff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_sub_imm(rd: u8, rn: u8, imm: u32) -> Result<u32, BackendPlanError> {
    if imm > 0x0fff {
        return Err(backend_error("frame adjustment immediate exceeds 12 bits"));
    }
    Ok(0xd100_0000 | (imm << 10) | (u32::from(rn) << 5) | u32::from(rd))
}

fn encode_ldr_x(rt: u8, rn: u8, offset: u32) -> Result<u32, BackendPlanError> {
    encode_load_store_unsigned_imm(0xf940_0000, rt, rn, offset, 8)
}

fn encode_ldr_w(rt: u8, rn: u8, offset: u32) -> Result<u32, BackendPlanError> {
    encode_load_store_unsigned_imm(0xb940_0000, rt, rn, offset, 4)
}

fn encode_ldr_d(rt: u8, rn: u8, offset: u32) -> Result<u32, BackendPlanError> {
    encode_load_store_unsigned_imm(0xfd40_0000, rt, rn, offset, 8)
}

fn encode_str_x(rt: u8, rn: u8, offset: u32) -> Result<u32, BackendPlanError> {
    encode_load_store_unsigned_imm(0xf900_0000, rt, rn, offset, 8)
}

fn encode_str_d(rt: u8, rn: u8, offset: u32) -> Result<u32, BackendPlanError> {
    encode_load_store_unsigned_imm(0xfd00_0000, rt, rn, offset, 8)
}

fn encode_load_store_unsigned_imm(
    base: u32,
    rt: u8,
    rn: u8,
    offset: u32,
    scale_bytes: u32,
) -> Result<u32, BackendPlanError> {
    if offset % scale_bytes != 0 {
        return Err(backend_error(format!(
            "load/store offset must stay {}-byte aligned",
            scale_bytes
        )));
    }
    let scaled = offset / scale_bytes;
    if scaled > 0x0fff {
        return Err(backend_error(
            "load/store offset exceeds 12-bit scaled encoding",
        ));
    }
    Ok(base | (scaled << 10) | (u32::from(rn) << 5) | u32::from(rt))
}

fn encode_add_reg_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x0b00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_sub_reg_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x4b00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_mul_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1b00_7c00 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_sdiv_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1ac0_0c00 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_msub_w(rd: u8, rn: u8, rm: u8, ra: u8) -> u32 {
    0x1b00_8000
        | (u32::from(rm) << 16)
        | (u32::from(ra) << 10)
        | (u32::from(rn) << 5)
        | u32::from(rd)
}

fn encode_lslv_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1ac0_2000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_lsrv_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1ac0_2400 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_asrv_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1ac0_2800 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_and_reg_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x0a00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_orr_reg_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x2a00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_eor_reg_w(rd: u8, rn: u8, rm: u8) -> u32 {
    0x4a00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_cmp_w(rn: u8, rm: u8) -> u32 {
    0x6b00_001f | (u32::from(rm) << 16) | (u32::from(rn) << 5)
}

fn encode_fadd_d(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1e60_2800 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fsub_d(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1e60_3800 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fmul_d(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1e60_0800 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fdiv_d(rd: u8, rn: u8, rm: u8) -> u32 {
    0x1e60_1800 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fneg_d(rd: u8, rn: u8) -> u32 {
    0x1e61_4000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fabs_d(rd: u8, rn: u8) -> u32 {
    0x1e60_c000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fmov_d_x(rd: u8, rn: u8) -> u32 {
    0x9e67_0000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fcmp_d(rn: u8, rm: u8) -> u32 {
    0x1e60_2000 | (u32::from(rm) << 16) | (u32::from(rn) << 5)
}

fn encode_fcmp_zero_d(rn: u8) -> u32 {
    0x1e60_2008 | (u32::from(rn) << 5)
}

fn encode_frintz_d(rd: u8, rn: u8) -> u32 {
    0x1e65_c000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_fcvtzu_w_d(rd: u8, rn: u8) -> u32 {
    0x1e79_0000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_scvtf_d_w(rd: u8, rn: u8) -> u32 {
    0x1e62_0000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_ucvtf_d_w(rd: u8, rn: u8) -> u32 {
    0x1e63_0000 | (u32::from(rn) << 5) | u32::from(rd)
}

fn encode_movz(rd: u8, imm16: u16, shift: u8) -> u32 {
    let hw = u32::from(shift / 16);
    0xd280_0000 | (hw << 21) | (u32::from(imm16) << 5) | u32::from(rd)
}

fn encode_movk(rd: u8, imm16: u16, shift: u8) -> u32 {
    let hw = u32::from(shift / 16);
    0xf280_0000 | (hw << 21) | (u32::from(imm16) << 5) | u32::from(rd)
}

fn encode_sxtw(rd: u8, rn: u8) -> u32 {
    0x9340_7c00 | (u32::from(rn) << 5) | u32::from(rd)
}

fn allocation_family_code(family: AllocationFamily) -> u32 {
    match family {
        AllocationFamily::Object => 0,
        AllocationFamily::Array => 1,
        AllocationFamily::Environment => 2,
        AllocationFamily::Callable => 3,
        AllocationFamily::GeneratorObject => 4,
        AllocationFamily::Promise => 5,
        AllocationFamily::AsyncActivation => 6,
    }
}

fn location_kind_code(location: MemoryLocation) -> u32 {
    match location {
        MemoryLocation::Field(_) => 0,
        MemoryLocation::EnvironmentSlot(_) => 1,
        MemoryLocation::PrototypeVersionToken(_) => 2,
        MemoryLocation::DescriptorVersionToken(_) => 3,
    }
}

fn location_index(location: MemoryLocation) -> u32 {
    match location {
        MemoryLocation::Field(field) => field.raw(),
        MemoryLocation::EnvironmentSlot(slot) => slot.raw(),
        MemoryLocation::PrototypeVersionToken(token) => token.raw(),
        MemoryLocation::DescriptorVersionToken(token) => token.raw(),
    }
}

fn barrier_placement_code(placement: BarrierPlacement) -> u32 {
    match placement {
        BarrierPlacement::Pre => 0,
        BarrierPlacement::Post => 1,
    }
}

fn heap_edge_kind_code(edge_kind: HeapEdgeKind) -> u32 {
    match edge_kind {
        HeapEdgeKind::Scalar => 0,
        HeapEdgeKind::TaggedValue => 1,
        HeapEdgeKind::HeapObject => 2,
        HeapEdgeKind::EnvironmentObject => 3,
    }
}