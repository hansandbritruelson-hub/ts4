use std::collections::BTreeMap;

use object::write::{Object, StandardSection, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationEncoding, RelocationKind, SymbolFlags,
    SymbolKind, SymbolScope,
};

use super::{
    CompiledCodeFunctionSymbol, DEFAULT_FUNCTION_ALIGNMENT, backend_error, relocation_symbol_name,
};
use crate::compiler::backend_plan::BackendPlanError;
use crate::compiler::code_install::{MachineCodeRelocation, MachineCodeRelocationKind};
use crate::compiler::target::{CompilerTarget, TargetArch, TargetOs};

pub(super) fn serialize_macho_object(
    target: CompilerTarget,
    text_bytes: &[u8],
    symbols: &[CompiledCodeFunctionSymbol],
    relocations: &[MachineCodeRelocation],
) -> Result<Vec<u8>, BackendPlanError> {
    if target != CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs) {
        return Err(backend_error(format!(
            "native backend stub: Mach-O emission is not implemented yet for target {}",
            target
        )));
    }

    let mut object = Object::new(BinaryFormat::MachO, Architecture::Aarch64, Endianness::Little);
    let text = object.section_id(StandardSection::Text);
    object.append_section_data(text, text_bytes, DEFAULT_FUNCTION_ALIGNMENT as u64);

    let mut symbol_ids = BTreeMap::new();
    for symbol in symbols {
        let symbol_id = object.add_symbol(Symbol {
            name: symbol.name.as_bytes().to_vec(),
            value: u64::from(symbol.offset),
            size: symbol.size,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
        symbol_ids.insert(symbol.name.clone(), symbol_id);
    }

    let mut undefined_symbols = BTreeMap::new();
    for relocation in relocations {
        let symbol_name = macho_external_symbol_name(&relocation_symbol_name(*relocation)?);
        let symbol_id = if let Some(symbol_id) = undefined_symbols.get(symbol_name.as_str()) {
            *symbol_id
        } else if let Some(symbol_id) = symbol_ids.get(symbol_name.as_str()) {
            *symbol_id
        } else {
            let symbol_id = object.add_symbol(Symbol {
                name: symbol_name.as_bytes().to_vec(),
                value: 0,
                size: 0,
                kind: SymbolKind::Unknown,
                scope: SymbolScope::Unknown,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            });
            undefined_symbols.insert(symbol_name.clone(), symbol_id);
            symbol_id
        };

        object
            .add_relocation(
                text,
                object::write::Relocation {
                    offset: u64::from(relocation.offset),
                    symbol: symbol_id,
                    addend: relocation.addend,
                    flags: object::write::RelocationFlags::Generic {
                        kind: relocation_kind(relocation.kind),
                        encoding: relocation_encoding(relocation.kind),
                        size: relocation_size(relocation.kind),
                    },
                },
            )
            .map_err(|error| backend_error(format!("failed to encode Mach-O relocation: {error}")))?;
    }

    object
        .write()
        .map_err(|error| backend_error(format!("failed to serialize Mach-O object: {error}")))
}

fn macho_external_symbol_name(symbol_name: &str) -> String {
    if symbol_name.starts_with('_') {
        symbol_name.to_string()
    } else {
        format!("_{symbol_name}")
    }
}

fn relocation_kind(kind: MachineCodeRelocationKind) -> RelocationKind {
    match kind {
        MachineCodeRelocationKind::Absolute64 => RelocationKind::Absolute,
        MachineCodeRelocationKind::PcRelative32 | MachineCodeRelocationKind::Arm64Branch26 => {
            RelocationKind::Relative
        }
    }
}

fn relocation_encoding(kind: MachineCodeRelocationKind) -> RelocationEncoding {
    match kind {
        MachineCodeRelocationKind::Absolute64 | MachineCodeRelocationKind::PcRelative32 => {
            RelocationEncoding::Generic
        }
        MachineCodeRelocationKind::Arm64Branch26 => RelocationEncoding::AArch64Call,
    }
}

fn relocation_size(kind: MachineCodeRelocationKind) -> u8 {
    match kind {
        MachineCodeRelocationKind::Absolute64 => 64,
        MachineCodeRelocationKind::PcRelative32 => 32,
        MachineCodeRelocationKind::Arm64Branch26 => 26,
    }
}