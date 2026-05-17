use std::collections::{BTreeMap, BTreeSet};
use std::mem::size_of;

use crate::runtime::gc::aot_stack_map_registry::{
    SymbolizedFrame, UnwindRecord, UnwindValueRule, UnwindValueRuleKind,
};

use super::CodeSymbolRegistry;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedStackMemory {
    base_address: usize,
    bytes: Vec<u8>,
}

impl CapturedStackMemory {
    pub fn new(base_address: usize, bytes: Vec<u8>) -> Self {
        Self {
            base_address,
            bytes,
        }
    }

    pub fn base_address(&self) -> usize {
        self.base_address
    }

    pub fn limit_address(&self) -> usize {
        self.base_address.saturating_add(self.bytes.len())
    }

    pub fn read_word(&self, address: usize) -> Option<usize> {
        let offset = address.checked_sub(self.base_address)?;
        let end = offset.checked_add(size_of::<usize>())?;
        let slice = self.bytes.get(offset..end)?;
        let mut encoded = [0u8; size_of::<usize>()];
        encoded.copy_from_slice(slice);
        Some(usize::from_le_bytes(encoded))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashRegisterContext {
    pub pc: usize,
    pub stack_pointer_register: u16,
    pub registers: BTreeMap<u16, usize>,
}

impl CrashRegisterContext {
    pub fn new(pc: usize, stack_pointer_register: u16, registers: BTreeMap<u16, usize>) -> Self {
        Self {
            pc,
            stack_pointer_register,
            registers,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashReportFrame {
    pub pc: usize,
    pub symbolized_frame: Option<SymbolizedFrame>,
    pub unwind_record_id: Option<u32>,
    pub cfa: Option<usize>,
    pub return_address: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrashReportTerminationReason {
    MissingCodeSymbol { pc: usize },
    MissingUnwindRecord { pc: usize, unwind_record_id: u32 },
    MissingRegister { pc: usize, register_id: u16 },
    InvalidAddressComputation { pc: usize, base: usize, offset: i32 },
    StackReadFailed { pc: usize, address: usize },
    ZeroReturnAddress { pc: usize },
    PcCycle { pc: usize },
    MaxDepthReached { max_depth: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashReport {
    pub frames: Vec<CrashReportFrame>,
    pub termination_reason: CrashReportTerminationReason,
}

impl CodeSymbolRegistry {
    pub fn build_crash_report(
        &self,
        context: &CrashRegisterContext,
        stack: &CapturedStackMemory,
        max_depth: usize,
    ) -> CrashReport {
        let mut frames = Vec::new();
        if max_depth == 0 {
            return CrashReport {
                frames,
                termination_reason: CrashReportTerminationReason::MaxDepthReached { max_depth },
            };
        }

        let mut seen_pcs = BTreeSet::new();
        let mut registers = context.registers.clone();
        let mut pc = context.pc;
        for _ in 0..max_depth {
            if !seen_pcs.insert(pc) {
                return CrashReport {
                    frames,
                    termination_reason: CrashReportTerminationReason::PcCycle { pc },
                };
            }

            let Some(symbolized_frame) = self.symbolize_pc(pc) else {
                frames.push(CrashReportFrame {
                    pc,
                    symbolized_frame: None,
                    unwind_record_id: None,
                    cfa: None,
                    return_address: None,
                });
                return CrashReport {
                    frames,
                    termination_reason: CrashReportTerminationReason::MissingCodeSymbol { pc },
                };
            };

            let unwind_record_id = symbolized_frame.unwind_record_id;
            let Some(unwind_record) = self.lookup_unwind_record(unwind_record_id).cloned() else {
                frames.push(CrashReportFrame {
                    pc,
                    symbolized_frame: Some(symbolized_frame),
                    unwind_record_id: Some(unwind_record_id),
                    cfa: None,
                    return_address: None,
                });
                return CrashReport {
                    frames,
                    termination_reason: CrashReportTerminationReason::MissingUnwindRecord {
                        pc,
                        unwind_record_id,
                    },
                };
            };

            let cfa = match unwind_cfa(pc, &registers, &unwind_record) {
                Ok(cfa) => cfa,
                Err(termination_reason) => {
                    frames.push(CrashReportFrame {
                        pc,
                        symbolized_frame: Some(symbolized_frame),
                        unwind_record_id: Some(unwind_record_id),
                        cfa: None,
                        return_address: None,
                    });
                    return CrashReport {
                        frames,
                        termination_reason,
                    };
                }
            };
            let return_address =
                match unwind_value(pc, &registers, stack, cfa, unwind_record.return_address) {
                    Ok(return_address) => return_address,
                    Err(termination_reason) => {
                        frames.push(CrashReportFrame {
                            pc,
                            symbolized_frame: Some(symbolized_frame),
                            unwind_record_id: Some(unwind_record_id),
                            cfa: Some(cfa),
                            return_address: None,
                        });
                        return CrashReport {
                            frames,
                            termination_reason,
                        };
                    }
                };

            frames.push(CrashReportFrame {
                pc,
                symbolized_frame: Some(symbolized_frame),
                unwind_record_id: Some(unwind_record_id),
                cfa: Some(cfa),
                return_address: Some(return_address),
            });

            if return_address == 0 {
                return CrashReport {
                    frames,
                    termination_reason: CrashReportTerminationReason::ZeroReturnAddress { pc },
                };
            }

            let mut next_registers = registers.clone();
            next_registers.insert(context.stack_pointer_register, cfa);
            for restore in &unwind_record.restored_registers {
                let restored = match unwind_value(pc, &registers, stack, cfa, restore.rule) {
                    Ok(restored) => restored,
                    Err(termination_reason) => {
                        return CrashReport {
                            frames,
                            termination_reason,
                        };
                    }
                };
                next_registers.insert(restore.register_id, restored);
            }
            registers = next_registers;
            pc = return_address.saturating_sub(1);
        }

        CrashReport {
            frames,
            termination_reason: CrashReportTerminationReason::MaxDepthReached { max_depth },
        }
    }
}

fn unwind_cfa(
    pc: usize,
    registers: &BTreeMap<u16, usize>,
    unwind_record: &UnwindRecord,
) -> Result<usize, CrashReportTerminationReason> {
    let base = registers
        .get(&unwind_record.cfa_base_register)
        .copied()
        .ok_or(CrashReportTerminationReason::MissingRegister {
            pc,
            register_id: unwind_record.cfa_base_register,
        })?;
    checked_add_signed(pc, base, unwind_record.cfa_offset)
}

fn unwind_value(
    pc: usize,
    registers: &BTreeMap<u16, usize>,
    stack: &CapturedStackMemory,
    cfa: usize,
    rule: UnwindValueRule,
) -> Result<usize, CrashReportTerminationReason> {
    match rule.kind {
        UnwindValueRuleKind::Register => registers.get(&rule.register_id).copied().ok_or(
            CrashReportTerminationReason::MissingRegister {
                pc,
                register_id: rule.register_id,
            },
        ),
        UnwindValueRuleKind::CfaOffset => {
            let address = checked_add_signed(pc, cfa, rule.offset)?;
            stack
                .read_word(address)
                .ok_or(CrashReportTerminationReason::StackReadFailed { pc, address })
        }
    }
}

fn checked_add_signed(
    pc: usize,
    base: usize,
    offset: i32,
) -> Result<usize, CrashReportTerminationReason> {
    if offset >= 0 {
        base.checked_add(offset as usize)
            .ok_or(CrashReportTerminationReason::InvalidAddressComputation { pc, base, offset })
    } else {
        base.checked_sub(offset.unsigned_abs() as usize)
            .ok_or(CrashReportTerminationReason::InvalidAddressComputation { pc, base, offset })
    }
}
