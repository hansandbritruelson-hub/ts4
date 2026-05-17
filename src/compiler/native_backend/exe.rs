use super::{CompiledCodeFunctionSymbol, backend_error};
use crate::compiler::backend_plan::BackendPlanError;
use crate::compiler::code_install::MachineCodeRelocation;
use crate::compiler::target::CompilerTarget;

pub(super) fn serialize_executable_object(
    target: CompilerTarget,
    _text_bytes: &[u8],
    _symbols: &[CompiledCodeFunctionSymbol],
    _relocations: &[MachineCodeRelocation],
) -> Result<Vec<u8>, BackendPlanError> {
    Err(backend_error(format!(
        "native backend stub: PE/COFF emission is not implemented yet for target {}",
        target
    )))
}