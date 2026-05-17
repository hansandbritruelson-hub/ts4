mod aarch64;
mod elf;
mod exe;
mod macho;

use self::aarch64::{AARCH64_NOP, compile_aarch64_function};

use crate::runtime::gc::aot_stack_map_registry::AotImageRegistry;

use super::backend_plan::{
    AotFunctionLayout, AotFunctionLayoutSeed, AotImageFunction, BackendPlanError,
    RuntimeHelperEntrypoint, derive_aot_function_layout,
};
use super::code_install::{
    CompilerIntrinsicEntrypoint, InstalledAotImage, MachineCodeRelocation,
    MachineCodeRelocationTarget, MachineCodeSection, RuntimeSymbolTarget, install_aot_image,
};
use super::ir::LirFunction;
use super::target::{CompilerTarget, TargetArch, TargetOs};

const DEFAULT_FUNCTION_ALIGNMENT: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledCodeFunctionSymbol {
    name: String,
    offset: u32,
    size: u64,
}

impl CompiledCodeFunctionSymbol {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn offset(&self) -> u32 {
        self.offset
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompiledCodeFunctionRange {
    begin_offset: u32,
    end_offset: u32,
}

impl CompiledCodeFunctionRange {
    pub fn begin_offset(&self) -> u32 {
        self.begin_offset
    }

    pub fn end_offset(&self) -> u32 {
        self.end_offset
    }

    pub fn code_len(&self) -> usize {
        usize::try_from(self.end_offset - self.begin_offset)
            .expect("u32 code range should fit into usize")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledCodeObject {
    target: CompilerTarget,
    object_bytes: Vec<u8>,
    text_section: MachineCodeSection,
    function_symbols: Vec<CompiledCodeFunctionSymbol>,
}

impl CompiledCodeObject {
    pub fn target(&self) -> CompilerTarget {
        self.target
    }

    pub fn object_bytes(&self) -> &[u8] {
        &self.object_bytes
    }

    pub fn text_section(&self) -> &MachineCodeSection {
        &self.text_section
    }

    pub fn function_symbols(&self) -> &[CompiledCodeFunctionSymbol] {
        &self.function_symbols
    }

    pub fn function_symbol(&self, name: &str) -> Option<&CompiledCodeFunctionSymbol> {
        self.function_symbols
            .iter()
            .find(|symbol| symbol.name == name)
    }

    pub fn function_range(&self, name: &str) -> Option<CompiledCodeFunctionRange> {
        let text_len = u32::try_from(self.text_section.len()).ok()?;
        let index = self
            .function_symbols
            .iter()
            .position(|symbol| symbol.name == name)?;
        let symbol = &self.function_symbols[index];
        let end_offset = if symbol.size > 0 {
            let size = u32::try_from(symbol.size).ok()?;
            symbol.offset.checked_add(size)?
        } else {
            self.function_symbols
                .iter()
                .skip(index + 1)
                .find(|candidate| candidate.offset > symbol.offset)
                .map(|candidate| candidate.offset)
                .unwrap_or(text_len)
        };
        if end_offset <= symbol.offset || end_offset > text_len {
            return None;
        }
        Some(CompiledCodeFunctionRange {
            begin_offset: symbol.offset,
            end_offset,
        })
    }
}

#[derive(Clone, Copy)]
pub struct NativeModuleFunction<'a> {
    pub function: &'a LirFunction,
    pub layout: Option<&'a AotFunctionLayout>,
}

#[derive(Clone, Copy)]
pub struct SeededAotImageFunction<'a> {
    pub function: &'a LirFunction,
    pub seed: &'a AotFunctionLayoutSeed,
}

#[derive(Clone, Debug, Default)]
pub struct NativeAotBackend;

impl NativeAotBackend {
    pub const fn new() -> Self {
        Self
    }

    pub fn compile_function(
        &self,
        function: &LirFunction,
        layout: Option<&AotFunctionLayout>,
        target: CompilerTarget,
    ) -> Result<CompiledCodeObject, BackendPlanError> {
        compile_lir_function_to_native_object(self, function, layout, target)
    }

    pub fn compile_functions(
        &self,
        functions: &[NativeModuleFunction<'_>],
        target: CompilerTarget,
    ) -> Result<CompiledCodeObject, BackendPlanError> {
        compile_lir_functions_to_native_object(self, functions, target)
    }
}

pub fn compile_lir_function_to_native_object(
    _backend: &NativeAotBackend,
    function: &LirFunction,
    _layout: Option<&AotFunctionLayout>,
    target: CompilerTarget,
) -> Result<CompiledCodeObject, BackendPlanError> {
    compile_lir_functions_to_native_object(
        &NativeAotBackend::new(),
        &[NativeModuleFunction {
            function,
            layout: None,
        }],
        target,
    )
}

pub fn compile_lir_functions_to_native_object(
    _backend: &NativeAotBackend,
    functions: &[NativeModuleFunction<'_>],
    target: CompilerTarget,
) -> Result<CompiledCodeObject, BackendPlanError> {
    validate_supported_target(target)?;
    if functions.is_empty() {
        return Err(backend_error(
            "native compilation requires at least one LIR function",
        ));
    }

    let compiled = functions
        .iter()
        .map(|function| compile_function_for_target(function.function, target))
        .collect::<Result<Vec<_>, BackendPlanError>>()?;

    let mut text_bytes = Vec::new();
    let mut relocations = Vec::new();
    let mut symbols = Vec::with_capacity(compiled.len());

    for function in compiled {
        let aligned_len = round_up(text_bytes.len(), DEFAULT_FUNCTION_ALIGNMENT)?;
        while text_bytes.len() < aligned_len {
            text_bytes.extend_from_slice(&AARCH64_NOP.to_le_bytes());
        }

        let base_offset = u32::try_from(text_bytes.len())
            .map_err(|_| backend_error("text section offset overflowed u32"))?;
        let size = u64::try_from(function.bytes.len())
            .map_err(|_| backend_error("function code length overflowed u64"))?;
        text_bytes.extend_from_slice(&function.bytes);
        for mut relocation in function.relocations {
            relocation.offset = relocation
                .offset
                .checked_add(base_offset)
                .ok_or_else(|| backend_error("relocation offset overflowed u32"))?;
            relocations.push(relocation);
        }
        symbols.push(CompiledCodeFunctionSymbol {
            name: function.name,
            offset: base_offset,
            size,
        });
    }

    let text_section = MachineCodeSection::with_relocations(
        text_bytes.clone(),
        DEFAULT_FUNCTION_ALIGNMENT,
        relocations.clone(),
    )?;
    let object_bytes = serialize_object(target, &text_bytes, &symbols, &relocations)?;

    Ok(CompiledCodeObject {
        target,
        object_bytes,
        text_section,
        function_symbols: symbols,
    })
}

pub fn derive_compiled_aot_function_layout(
    function: &LirFunction,
    seed: &AotFunctionLayoutSeed,
    compiled: &CompiledCodeObject,
) -> Result<AotFunctionLayout, BackendPlanError> {
    let mut layout = derive_aot_function_layout(function, seed)?;
    let range = compiled_function_range(compiled, &function.name)?;
    let delta = i64::from(range.begin_offset()) - i64::from(layout.begin_offset);
    layout.begin_offset = range.begin_offset();
    layout.end_offset = range.end_offset();
    let begin_offset = layout.begin_offset;
    let end_offset = layout.end_offset;
    let compiled_safepoint_offsets = compiled_safepoint_code_offsets(function, compiled, range)?;
    for (safepoint, code_offset) in layout
        .safepoints
        .iter_mut()
        .zip(compiled_safepoint_offsets.into_iter())
    {
        safepoint.code_offset = code_offset;
        validate_code_offset(
            &function.name,
            "safepoint",
            safepoint.code_offset,
            begin_offset,
            end_offset,
        )?;
    }
    for location in &mut layout.debug_record.locations {
        location.code_offset = shift_code_offset(
            &function.name,
            "debug location",
            location.code_offset,
            delta,
        )?;
        validate_code_offset(
            &function.name,
            "debug location",
            location.code_offset,
            begin_offset,
            end_offset,
        )?;
    }
    Ok(layout)
}

pub fn compile_seeded_aot_image(
    backend: &NativeAotBackend,
    functions: &[SeededAotImageFunction<'_>],
    target: CompilerTarget,
    image_id: u64,
    registry: &AotImageRegistry,
) -> Result<InstalledAotImage, BackendPlanError> {
    if functions.is_empty() {
        return Err(backend_error(
            "seeded native AOT compilation requires at least one function",
        ));
    }

    let compile_layouts = functions
        .iter()
        .map(|function| derive_aot_function_layout(function.function, function.seed))
        .collect::<Result<Vec<_>, BackendPlanError>>()?;
    let module_functions = functions
        .iter()
        .zip(compile_layouts.iter())
        .map(|(function, layout)| NativeModuleFunction {
            function: function.function,
            layout: Some(layout),
        })
        .collect::<Vec<_>>();
    let compiled = compile_lir_functions_to_native_object(backend, &module_functions, target)?;
    let final_layouts = functions
        .iter()
        .map(|function| derive_compiled_aot_function_layout(function.function, function.seed, &compiled))
        .collect::<Result<Vec<_>, BackendPlanError>>()?;
    let image_functions = functions
        .iter()
        .zip(final_layouts.iter())
        .map(|(function, layout)| AotImageFunction {
            function: function.function,
            layout,
        })
        .collect::<Vec<_>>();
    install_aot_image(image_id, compiled.text_section().clone(), &image_functions, registry)
}

struct FunctionEmission {
    name: String,
    bytes: Vec<u8>,
    relocations: Vec<MachineCodeRelocation>,
}

fn validate_supported_target(target: CompilerTarget) -> Result<(), BackendPlanError> {
    match target.arch() {
        TargetArch::Aarch64 => Ok(()),
        TargetArch::X86_64 => Err(backend_error(format!(
            "native backend stub: x86_64 code generation is not implemented yet for target {}",
            target
        ))),
        TargetArch::RiscV64 => Err(backend_error(format!(
            "native backend stub: riscv64 code generation is not implemented yet for target {}",
            target
        ))),
    }
}

fn compile_function_for_target(
    function: &LirFunction,
    target: CompilerTarget,
) -> Result<FunctionEmission, BackendPlanError> {
    match target.arch() {
        TargetArch::Aarch64 => compile_aarch64_function(function),
        TargetArch::X86_64 | TargetArch::RiscV64 => unreachable!(
            "unsupported targets should have been rejected before code generation"
        ),
    }
}

fn serialize_object(
    target: CompilerTarget,
    text_bytes: &[u8],
    symbols: &[CompiledCodeFunctionSymbol],
    relocations: &[MachineCodeRelocation],
) -> Result<Vec<u8>, BackendPlanError> {
    match target.os() {
        TargetOs::MacOs => macho::serialize_macho_object(target, text_bytes, symbols, relocations),
        TargetOs::Linux => elf::serialize_elf_object(target, text_bytes, symbols, relocations),
        TargetOs::Windows => {
            exe::serialize_executable_object(target, text_bytes, symbols, relocations)
        }
    }
}

fn relocation_symbol_name(relocation: MachineCodeRelocation) -> Result<String, BackendPlanError> {
    match relocation.target {
        MachineCodeRelocationTarget::RuntimeSymbol(symbol) => Ok(symbol.symbol_name()),
        MachineCodeRelocationTarget::LocalFunction(function_id) => {
            Ok(format!("ts4.local.function.{function_id}"))
        }
        MachineCodeRelocationTarget::AotFunction(function_id) => {
            Ok(format!("ts4.aot.function.{function_id}"))
        }
        MachineCodeRelocationTarget::JitFragment(fragment_id) => {
            Ok(format!("ts4.jit.fragment.{fragment_id}"))
        }
        MachineCodeRelocationTarget::ForeignFunction(function_id) => {
            Ok(format!("ts4.foreign.function.{function_id}"))
        }
        MachineCodeRelocationTarget::UnwindRecord(record_id) => {
            Ok(format!("ts4.unwind.record.{record_id}"))
        }
        MachineCodeRelocationTarget::DebugRecord(record_id) => {
            Ok(format!("ts4.debug.record.{record_id}"))
        }
    }
}

fn compiled_function_range(
    compiled: &CompiledCodeObject,
    function_name: &str,
) -> Result<CompiledCodeFunctionRange, BackendPlanError> {
    compiled.function_range(function_name).ok_or_else(|| {
        backend_error(format!(
            "compiled native object did not expose a usable text range for function {}",
            function_name
        ))
    })
}

fn compiled_safepoint_code_offsets(
    function: &LirFunction,
    compiled: &CompiledCodeObject,
    range: CompiledCodeFunctionRange,
) -> Result<Vec<u32>, BackendPlanError> {
    let expected = function.safepoints().len();
    if expected == 0 {
        return Ok(Vec::new());
    }

    let mut offsets = compiled
        .text_section()
        .relocations()
        .iter()
        .filter(|relocation| {
            relocation.offset >= range.begin_offset() && relocation.offset < range.end_offset()
        })
        .filter_map(compiled_safepoint_code_offset_for_relocation)
        .collect::<Vec<_>>();
    offsets.sort_unstable();
    if offsets.len() != expected {
        return Err(backend_error(format!(
            "compiled native object produced {} safepoint-capable call sites for function {} but the LIR carries {} safepoints",
            offsets.len(),
            function.name,
            expected
        )));
    }
    Ok(offsets)
}

fn compiled_safepoint_code_offset_for_relocation(
    relocation: &MachineCodeRelocation,
) -> Option<u32> {
    if !matches_safepoint_relocation_target(relocation.target) {
        return None;
    }
    relocation.offset.checked_add(
        u32::try_from(relocation.kind.width()).expect("relocation width should fit in u32"),
    )
}

fn matches_safepoint_relocation_target(target: MachineCodeRelocationTarget) -> bool {
    match target {
        MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::RuntimeHelper {
            entrypoint: RuntimeHelperEntrypoint::InvokeRuntimeHelper,
            ..
        })
        | MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::JsCall { .. })
        | MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::ForeignCall { .. })
        | MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::HostEntry { .. })
        | MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::SafepointPoll(_)) => {
            true
        }
        MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::CompilerIntrinsic(
            CompilerIntrinsicEntrypoint::Await | CompilerIntrinsicEntrypoint::Yield,
        )) => true,
        _ => false,
    }
}

fn shift_code_offset(
    function_name: &str,
    label: &str,
    code_offset: u32,
    delta: i64,
) -> Result<u32, BackendPlanError> {
    let shifted = i64::from(code_offset) + delta;
    u32::try_from(shifted).map_err(|_| {
        backend_error(format!(
            "{} {} for function {} shifted out of range",
            label, code_offset, function_name
        ))
    })
}

fn validate_code_offset(
    function_name: &str,
    label: &str,
    code_offset: u32,
    begin_offset: u32,
    end_offset: u32,
) -> Result<(), BackendPlanError> {
    if code_offset < begin_offset || code_offset > end_offset {
        return Err(backend_error(format!(
            "{} offset {} for function {} does not lie in [{}, {}]",
            label, code_offset, function_name, begin_offset, end_offset
        )));
    }
    Ok(())
}

fn backend_error(message: impl Into<String>) -> BackendPlanError {
    BackendPlanError::Backend(message.into())
}

fn round_up(value: usize, alignment: usize) -> Result<usize, BackendPlanError> {
    if alignment == 0 || !alignment.is_power_of_two() {
        return Err(backend_error("alignment must be a non-zero power of two"));
    }
    let mask = alignment - 1;
    value
        .checked_add(mask)
        .map(|value| value & !mask)
        .ok_or_else(|| backend_error("alignment round-up overflowed usize"))
}

#[cfg(test)]
mod tests {
    use object::{Architecture, BinaryFormat};
    use object::read::{File as ObjectFile, Object, ObjectSection};

    use super::{
        NativeAotBackend, compile_lir_function_to_native_object,
        derive_compiled_aot_function_layout,
    };
    use crate::compiler::{
        AllocationBehavior, AotFunctionLayoutSeed, AotImageFunction, AotSafepointLayoutSeed,
        BlockId, CallAbi, CallTarget, CompilerIntrinsicEntrypoint, CompilerTarget,
        EnvironmentContract, HeapEdgeKind, LirBlock, LirCall, LirFunction, LirInstruction,
        LirSafepoint, LirTerminator, LirTerminatorKind, MachineCodeRelocationTarget,
        MemoryLocation, RuntimeHelperEntrypoint, RuntimeHelperId, RuntimeSymbolTarget,
        SafepointBehavior, SafepointId, StackMapValueLocation, TargetArch, TargetOs, ValueId,
        install_aot_image,
    };
    use crate::runtime::call_dispatch::{
        indirect_call_adapter_entry_address,
        managed_direct_adapter_entry_address,
        register_bootstrap_managed_function, register_bootstrap_runtime_helper,
        reset_bootstrap_call_targets,
    };
    use crate::runtime::compiler_intrinsics::snapshot_compiler_intrinsic_object;
    use crate::runtime::gc::aot_stack_map_registry::{
        AotImageRegistry, CodeDebugLocation, CodeDebugRecord, StackMapLocationKind,
        StackMapRootKind, UnwindRecord, UnwindValueRule,
    };
    use crate::runtime::gc::pause_telemetry::GeneratedSafepointPollKind;

    fn constant_lir_function(name: &str, value: i32) -> LirFunction {
        LirFunction {
            name: name.to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![LirInstruction::ConstantI32 {
                    result: ValueId::new(1),
                    value,
                }],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(1)),
                }),
            }],
        }
    }

    fn managed_direct_lir_function(name: &str, function_id: u32) -> LirFunction {
        LirFunction {
            name: name.to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![LirInstruction::Call(LirCall {
                    origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 0),
                    result: Some(ValueId::new(1)),
                    target: CallTarget::ManagedFunction(function_id),
                    abi: CallAbi::Managed,
                    args: vec![ValueId::new(2), ValueId::new(3)],
                    host_wait: None,
                    exception: crate::compiler::ExceptionBehavior::Infallible,
                    allocation: AllocationBehavior::None,
                    gc_point: Some(LirSafepoint {
                        id: SafepointId::new(1),
                        kind: SafepointBehavior::Call,
                        origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 0),
                    }),
                })],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(1)),
                }),
            }],
        }
    }

    fn helper_lir_function(name: &str, helper_id: u32) -> LirFunction {
        LirFunction {
            name: name.to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![LirInstruction::Call(LirCall {
                    origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 0),
                    result: Some(ValueId::new(1)),
                    target: CallTarget::RuntimeHelper(RuntimeHelperId::new(helper_id)),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: Vec::new(),
                    host_wait: None,
                    exception: crate::compiler::ExceptionBehavior::Infallible,
                    allocation: AllocationBehavior::None,
                    gc_point: None,
                })],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(1)),
                }),
            }],
        }
    }

    fn standalone_safepoint_lir_function(name: &str, kind: SafepointBehavior) -> LirFunction {
        let mut function = constant_lir_function(name, 73);
        function.blocks[0].instructions.insert(
            0,
            LirInstruction::Safepoint(LirSafepoint {
                id: SafepointId::new(1),
                kind,
                origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 0),
            }),
        );
        function
    }

    fn layout_seed(function_id: u32, function_name: &str) -> AotFunctionLayoutSeed {
        AotFunctionLayoutSeed {
            function_id,
            begin_offset: 0,
            end_offset: 32,
            unwind_record_id: function_id + 10,
            unwind: UnwindRecord {
                unwind_record_id: function_id + 10,
                cfa_base_register: 29,
                cfa_offset: 16,
                return_address: UnwindValueRule::cfa_offset(-8),
                restored_registers: Vec::new(),
            },
            debug_record: CodeDebugRecord {
                debug_record_id: function_id + 20,
                function_id,
                function_name: function_name.to_string(),
                source_name: "tests/native_backend.rs".to_string(),
                owner_script_id: None,
                locations: vec![CodeDebugLocation::new(0, 1, 1)],
            },
            safepoints: vec![AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 0,
                frame_size: 32,
                values: Vec::new(),
            }],
        }
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn invoke_entry(entry_address: usize) -> u64 {
        let entry: unsafe extern "C" fn(*mut core::ffi::c_void) -> u64 =
            unsafe { std::mem::transmute(entry_address) };
        unsafe { entry(std::ptr::null_mut()) }
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn invoke_entry1(entry_address: usize, arg0: u64) -> u64 {
        let entry: unsafe extern "C" fn(*mut core::ffi::c_void, u64) -> u64 =
            unsafe { std::mem::transmute(entry_address) };
        unsafe { entry(std::ptr::null_mut(), arg0) }
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn invoke_entry2(entry_address: usize, arg0: u64, arg1: u64) -> u64 {
        let entry: unsafe extern "C" fn(*mut core::ffi::c_void, u64, u64) -> u64 =
            unsafe { std::mem::transmute(entry_address) };
        unsafe { entry(std::ptr::null_mut(), arg0, arg1) }
    }

    #[cfg(target_arch = "aarch64")]
    extern "C" fn managed_sum(
        thread_state: *mut core::ffi::c_void,
        lhs: u64,
        rhs: u64,
    ) -> u64 {
        assert!(thread_state.is_null());
        lhs + rhs
    }

    #[cfg(target_arch = "aarch64")]
    extern "C" fn runtime_helper_no_args(
        thread_state: *mut core::ffi::c_void,
        helper_id: u32,
    ) -> u64 {
        assert!(thread_state.is_null());
        assert_eq!(helper_id, 41);
        99
    }

    #[test]
    fn native_backend_serializes_arm64_macho_objects() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = constant_lir_function("native_compiled_constant", 73);
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile constant function");

        let object = ObjectFile::parse(compiled.object_bytes()).expect("Mach-O object should parse");
        assert_eq!(object.architecture(), Architecture::Aarch64);
        assert_eq!(object.format(), BinaryFormat::MachO);
        let text = object
            .section_by_name("__text")
            .or_else(|| object.section_by_name("__TEXT,__text"))
            .expect("Mach-O object should expose a text section");
        assert!(!text.data().expect("text section should decode").is_empty());
        assert!(compiled.function_symbol("native_compiled_constant").is_some());
    }

    #[test]
    fn native_backend_emits_runtime_helper_relocations() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = helper_lir_function("native_runtime_helper", 41);
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile runtime-helper call");

        assert!(compiled
            .text_section()
            .relocations()
            .iter()
            .any(|relocation| {
                relocation.target
                    == MachineCodeRelocationTarget::RuntimeSymbol(
                        RuntimeSymbolTarget::RuntimeHelper {
                            entrypoint: RuntimeHelperEntrypoint::InvokeNoSafepointRuntimeHelper,
                            helper_id: Some(41),
                        },
                    )
            }));
    }

    #[test]
    fn native_backend_emits_standalone_safepoint_poll_relocations() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = standalone_safepoint_lir_function(
            "native_standalone_safepoint",
            SafepointBehavior::ExplicitPoll,
        );
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile standalone safepoints");
        let layout = derive_compiled_aot_function_layout(
            &function,
            &layout_seed(5, function.name.as_str()),
            &compiled,
        )
        .expect("compiled layout should derive standalone safepoint offsets");

        assert!(compiled
            .text_section()
            .relocations()
            .iter()
            .any(|relocation| {
                relocation.target
                    == MachineCodeRelocationTarget::RuntimeSymbol(RuntimeSymbolTarget::SafepointPoll(
                        GeneratedSafepointPollKind::Explicit,
                    ))
            }));
        assert_eq!(layout.safepoints.len(), 1);
    }

    #[test]
    fn native_backend_lowers_write_barriers_to_compiler_intrinsics() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = LirFunction {
            name: "native_write_barrier".to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![
                    LirInstruction::LoadArgument {
                        result: ValueId::new(1),
                        index: 0,
                    },
                    LirInstruction::LoadArgument {
                        result: ValueId::new(2),
                        index: 1,
                    },
                    LirInstruction::WriteBarrier {
                        origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 2),
                        placement: crate::compiler::BarrierPlacement::Post,
                        base: ValueId::new(1),
                        location: MemoryLocation::Field(crate::compiler::FieldId::new(0)),
                        value: ValueId::new(2),
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                ],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(2)),
                }),
            }],
        };
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should lower write barriers through compiler intrinsics");

        assert!(compiled
            .text_section()
            .relocations()
            .iter()
            .any(|relocation| {
                relocation.target
                    == MachineCodeRelocationTarget::RuntimeSymbol(
                        RuntimeSymbolTarget::CompilerIntrinsic(
                            CompilerIntrinsicEntrypoint::WriteBarrier,
                        ),
                    )
            }));
    }

    #[test]
    fn native_backend_rejects_guard_lowering_for_now() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = LirFunction {
            name: "unsupported_guard".to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![LirInstruction::GuardRefinement {
                    origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 0),
                    result: ValueId::new(1),
                    value: ValueId::new(1),
                    refinement: crate::compiler::ValueRefinement::NonNull,
                    failure: crate::compiler::GuardFailureAction::SideExitSlowPath,
                }],
                terminator: LirTerminator::new(LirTerminatorKind::Return { value: None }),
            }],
        };
        let error = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect_err("guard lowering should fail closed for now");
        assert!(error.to_string().contains("GuardRefinement"));
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_backend_installs_and_executes_constant_functions() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = constant_lir_function("native_constant_exec", 73);
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile constant function");
        let symbol = compiled
            .function_symbol(function.name.as_str())
            .expect("compiled object should expose the function symbol");
        let registry = AotImageRegistry::new();
        let installed = install_aot_image(
            7,
            compiled.text_section().clone(),
            &[AotImageFunction {
                function: &function,
                layout: &crate::compiler::AotFunctionLayout {
                    function_id: 1,
                    begin_offset: symbol.offset(),
                    end_offset: symbol
                        .offset()
                        .checked_add(u32::try_from(symbol.size()).expect("symbol size fits u32"))
                        .expect("symbol range should fit u32"),
                    unwind_record_id: 11,
                    unwind: UnwindRecord {
                        unwind_record_id: 11,
                        cfa_base_register: 29,
                        cfa_offset: 16,
                        return_address: UnwindValueRule::cfa_offset(-8),
                        restored_registers: Vec::new(),
                    },
                    debug_record: CodeDebugRecord {
                        debug_record_id: 21,
                        function_id: 1,
                        function_name: function.name.clone(),
                        source_name: "tests/native_backend.rs".to_string(),
                        owner_script_id: None,
                        locations: vec![CodeDebugLocation::new(symbol.offset(), 1, 1)],
                    },
                    safepoints: Vec::new(),
                },
            }],
            &registry,
        )
        .expect("compiled constant function should install");
        let entry = installed.function_entry(1).expect("installed image should expose entry");
        assert_eq!(unsafe { invoke_entry(entry) }, 73);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_backend_installs_and_executes_managed_direct_calls() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = LirFunction {
            name: "native_managed_call_exec".to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![
                    LirInstruction::LoadArgument {
                        result: ValueId::new(2),
                        index: 0,
                    },
                    LirInstruction::LoadArgument {
                        result: ValueId::new(3),
                        index: 1,
                    },
                    managed_direct_lir_function("ignored", 77).blocks[0].instructions[0].clone(),
                ],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(1)),
                }),
            }],
        };
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile managed-call function");
        let symbol = compiled
            .function_symbol(function.name.as_str())
            .expect("compiled object should expose the function symbol");
        let seed = layout_seed(2, function.name.as_str());
        let layout = derive_compiled_aot_function_layout(&function, &seed, &compiled)
            .expect("compiled layout should derive from managed-call relocation");
        let registry = AotImageRegistry::new();
        let installed = install_aot_image(
            8,
            compiled.text_section().clone(),
            &[AotImageFunction {
                function: &function,
                layout: &layout,
            }],
            &registry,
        )
        .expect("compiled managed-call function should install");
        let entry = installed.function_entry(2).expect("installed image should expose entry");

        let _ = symbol;
        reset_bootstrap_call_targets();
        register_bootstrap_managed_function(77, managed_sum as usize)
            .expect("managed function should register");
        assert_eq!(unsafe { invoke_entry2(entry, 20, 22) }, 42);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_backend_installs_and_executes_runtime_helper_calls() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = helper_lir_function("native_runtime_helper_exec", 41);
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile runtime-helper function");
        let symbol = compiled
            .function_symbol(function.name.as_str())
            .expect("compiled object should expose the function symbol");
        let registry = AotImageRegistry::new();

        reset_bootstrap_call_targets();
        register_bootstrap_runtime_helper(41, runtime_helper_no_args as usize)
            .expect("runtime helper should register");

        let installed = install_aot_image(
            9,
            compiled.text_section().clone(),
            &[AotImageFunction {
                function: &function,
                layout: &crate::compiler::AotFunctionLayout {
                    function_id: 3,
                    begin_offset: symbol.offset(),
                    end_offset: symbol
                        .offset()
                        .checked_add(u32::try_from(symbol.size()).expect("symbol size fits u32"))
                        .expect("symbol range should fit u32"),
                    unwind_record_id: 31,
                    unwind: UnwindRecord {
                        unwind_record_id: 31,
                        cfa_base_register: 29,
                        cfa_offset: 16,
                        return_address: UnwindValueRule::cfa_offset(-8),
                        restored_registers: Vec::new(),
                    },
                    debug_record: CodeDebugRecord {
                        debug_record_id: 41,
                        function_id: 3,
                        function_name: function.name.clone(),
                        source_name: "tests/native_backend.rs".to_string(),
                        owner_script_id: None,
                        locations: vec![CodeDebugLocation::new(symbol.offset(), 1, 1)],
                    },
                    safepoints: Vec::new(),
                },
            }],
            &registry,
        )
        .expect("compiled runtime-helper function should install");
        let entry = installed.function_entry(3).expect("installed image should expose entry");
        assert_eq!(unsafe { invoke_entry(entry) }, 99);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_backend_preserves_load_argument_across_external_calls() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = LirFunction {
            name: "native_load_argument_after_call".to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![
                    LirInstruction::Allocate {
                        result: ValueId::new(1),
                        site: crate::compiler::AllocationSiteId::new(51),
                        family: crate::compiler::AllocationFamily::Promise,
                    },
                    LirInstruction::LoadArgument {
                        result: ValueId::new(2),
                        index: 0,
                    },
                ],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(2)),
                }),
            }],
        };
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile late LoadArgument after external calls");
        let seed = AotFunctionLayoutSeed {
            function_id: 12,
            begin_offset: 0,
            end_offset: 64,
            unwind_record_id: 81,
            unwind: UnwindRecord {
                unwind_record_id: 81,
                cfa_base_register: 29,
                cfa_offset: 16,
                return_address: UnwindValueRule::cfa_offset(-8),
                restored_registers: Vec::new(),
            },
            debug_record: CodeDebugRecord {
                debug_record_id: 91,
                function_id: 12,
                function_name: function.name.clone(),
                source_name: "tests/native_backend.rs".to_string(),
                owner_script_id: None,
                locations: vec![CodeDebugLocation::new(0, 1, 1)],
            },
            safepoints: Vec::new(),
        };
        let layout = derive_compiled_aot_function_layout(&function, &seed, &compiled)
            .expect("compiled layout should derive for late LoadArgument test");
        let registry = AotImageRegistry::new();
        let installed = install_aot_image(
            12,
            compiled.text_section().clone(),
            &[AotImageFunction {
                function: &function,
                layout: &layout,
            }],
            &registry,
        )
        .expect("compiled late LoadArgument test should install");
        let entry = installed
            .function_entry(12)
            .expect("installed image should expose entry");

        assert_eq!(unsafe { invoke_entry1(entry, 0x1234_5678_9abc_def0) }, 0x1234_5678_9abc_def0);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_backend_executes_async_activation_await_sequence() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = LirFunction {
            name: "native_async_await_exec".to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![
                    LirInstruction::Allocate {
                        result: ValueId::new(1),
                        site: crate::compiler::AllocationSiteId::new(31),
                        family: crate::compiler::AllocationFamily::Promise,
                    },
                    LirInstruction::Allocate {
                        result: ValueId::new(2),
                        site: crate::compiler::AllocationSiteId::new(32),
                        family: crate::compiler::AllocationFamily::AsyncActivation,
                    },
                    LirInstruction::ConstantI32 {
                        result: ValueId::new(3),
                        value: 0,
                    },
                    LirInstruction::InitializeAsyncActivation {
                        origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 3),
                        activation: ValueId::new(2),
                        metadata: crate::compiler::CallableMetadataId::new(88),
                        environment: None,
                        result_promise: ValueId::new(1),
                        realm: ValueId::new(3),
                        receiver: ValueId::new(3),
                        initial_resume_point: 1,
                    },
                    LirInstruction::Await {
                        origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 4),
                        activation: ValueId::new(2),
                        awaited: ValueId::new(1),
                        resume_point: 9,
                        allocation: AllocationBehavior::Nursery,
                        gc_point: LirSafepoint {
                            id: SafepointId::new(1),
                            kind: SafepointBehavior::Call,
                            origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 4),
                        },
                    },
                ],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(2)),
                }),
            }],
        };
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile async await sequence");
        let seed = AotFunctionLayoutSeed {
            function_id: 4,
            begin_offset: 0,
            end_offset: 64,
            unwind_record_id: 41,
            unwind: UnwindRecord {
                unwind_record_id: 41,
                cfa_base_register: 29,
                cfa_offset: 16,
                return_address: UnwindValueRule::cfa_offset(-8),
                restored_registers: Vec::new(),
            },
            debug_record: CodeDebugRecord {
                debug_record_id: 51,
                function_id: 4,
                function_name: function.name.clone(),
                source_name: "tests/native_backend.rs".to_string(),
                owner_script_id: None,
                locations: vec![CodeDebugLocation::new(0, 1, 1)],
            },
            safepoints: vec![AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 0,
                frame_size: 32,
                values: vec![
                    StackMapValueLocation {
                        value: ValueId::new(1),
                        location_kind: StackMapLocationKind::CfaOffset,
                        root_kind_override: None,
                        register_id: 0,
                        offset_or_index: -8,
                        flags: 0,
                    },
                    StackMapValueLocation {
                        value: ValueId::new(2),
                        location_kind: StackMapLocationKind::FrameBaseOffset,
                        root_kind_override: None,
                        register_id: 0,
                        offset_or_index: -16,
                        flags: 0,
                    },
                ],
            }],
        };
        let layout = derive_compiled_aot_function_layout(&function, &seed, &compiled)
            .expect("compiled layout should derive async await safepoint offsets");
        let registry = AotImageRegistry::new();
        let installed = install_aot_image(
            10,
            compiled.text_section().clone(),
            &[AotImageFunction {
                function: &function,
                layout: &layout,
            }],
            &registry,
        )
        .expect("compiled async await sequence should install");
        let entry = installed.function_entry(4).expect("installed image should expose entry");
        let activation = unsafe { invoke_entry(entry) };
        let snapshot = snapshot_compiler_intrinsic_object(activation)
            .expect("compiled async await should return an activation object");
        let async_state = snapshot
            .async_activation
            .expect("returned activation should be initialized for async await");

        assert_eq!(async_state.awaited, Some(async_state.result_promise));
        assert_eq!(async_state.await_resume_point, Some(9));
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_backend_indirect_adapter_preserves_async_activation_argument() {
        let backend = NativeAotBackend::new();
        let target = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        let function = LirFunction {
            name: "native_async_adapter_exec".to_string(),
            entry: BlockId::new(0),
            environment: EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: BlockId::new(0),
                instructions: vec![
                    LirInstruction::LoadArgument {
                        result: ValueId::new(1),
                        index: 0,
                    },
                    LirInstruction::LoadArgument {
                        result: ValueId::new(2),
                        index: 3,
                    },
                    LirInstruction::Await {
                        origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 2),
                        activation: ValueId::new(1),
                        awaited: ValueId::new(2),
                        resume_point: 11,
                        allocation: AllocationBehavior::Nursery,
                        gc_point: LirSafepoint {
                            id: SafepointId::new(1),
                            kind: SafepointBehavior::Call,
                            origin: crate::compiler::LoweringOrigin::instruction(BlockId::new(0), 2),
                        },
                    },
                ],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(1)),
                }),
            }],
        };
        let compiled = compile_lir_function_to_native_object(&backend, &function, None, target)
            .expect("native backend should compile async adapter sequence");
        let seed = AotFunctionLayoutSeed {
            function_id: 5,
            begin_offset: 0,
            end_offset: 64,
            unwind_record_id: 61,
            unwind: UnwindRecord {
                unwind_record_id: 61,
                cfa_base_register: 29,
                cfa_offset: 16,
                return_address: UnwindValueRule::cfa_offset(-8),
                restored_registers: Vec::new(),
            },
            debug_record: CodeDebugRecord {
                debug_record_id: 71,
                function_id: 5,
                function_name: function.name.clone(),
                source_name: "tests/native_backend.rs".to_string(),
                owner_script_id: None,
                locations: vec![CodeDebugLocation::new(0, 1, 1)],
            },
            safepoints: vec![AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 0,
                frame_size: 32,
                values: vec![
                    StackMapValueLocation {
                        value: ValueId::new(1),
                        location_kind: StackMapLocationKind::FrameBaseOffset,
                        root_kind_override: Some(StackMapRootKind::TaggedValue),
                        register_id: 0,
                        offset_or_index: -8,
                        flags: 0,
                    },
                    StackMapValueLocation {
                        value: ValueId::new(2),
                        location_kind: StackMapLocationKind::FrameBaseOffset,
                        root_kind_override: Some(StackMapRootKind::TaggedValue),
                        register_id: 0,
                        offset_or_index: -16,
                        flags: 0,
                    },
                ],
            }],
        };
        let layout = derive_compiled_aot_function_layout(&function, &seed, &compiled)
            .expect("compiled layout should derive async adapter safepoint offsets");
        let registry = AotImageRegistry::new();
        let installed = install_aot_image(
            11,
            compiled.text_section().clone(),
            &[AotImageFunction {
                function: &function,
                layout: &layout,
            }],
            &registry,
        )
        .expect("compiled async adapter sequence should install");
        let entry = installed.function_entry(5).expect("installed image should expose entry");

        let promise = crate::runtime::compiler_intrinsics::lir_allocate(
            41,
            crate::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Promise as u32,
        );
        let activation = crate::runtime::compiler_intrinsics::lir_allocate(
            42,
            crate::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::AsyncActivation as u32,
        );
        crate::runtime::compiler_intrinsics::lir_initialize_async_activation(
            activation,
            99,
            0,
            promise,
            0,
            0,
            1,
        );

        let adapter_address = indirect_call_adapter_entry_address(4)
            .expect("four-argument indirect adapter should exist");
        let adapter: unsafe extern "C" fn(*mut core::ffi::c_void, u64, u64, u64, u64, u64) -> u64 =
            unsafe { std::mem::transmute(adapter_address) };
        let activation_after_call = unsafe {
            adapter(
                std::ptr::null_mut(),
                u64::try_from(entry).expect("entry address should fit u64"),
                activation,
                1,
                2,
                promise,
            )
        };
        let snapshot = snapshot_compiler_intrinsic_object(activation_after_call)
            .expect("async adapter call should return the activation object");
        let async_state = snapshot
            .async_activation
            .expect("async adapter call should preserve initialized activation state");

        assert_eq!(activation_after_call, activation);
        assert_eq!(async_state.awaited, Some(promise));
        assert_eq!(async_state.await_resume_point, Some(11));

        reset_bootstrap_call_targets();
        register_bootstrap_managed_function(5, entry)
            .expect("managed direct adapter should register the test entry");
        let promise_direct = crate::runtime::compiler_intrinsics::lir_allocate(
            43,
            crate::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Promise as u32,
        );
        let activation_direct = crate::runtime::compiler_intrinsics::lir_allocate(
            44,
            crate::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::AsyncActivation as u32,
        );
        crate::runtime::compiler_intrinsics::lir_initialize_async_activation(
            activation_direct,
            100,
            0,
            promise_direct,
            0,
            0,
            1,
        );
        let direct_adapter_address = managed_direct_adapter_entry_address(4)
            .expect("four-argument managed direct adapter should exist");
        let direct_adapter: unsafe extern "C" fn(
            *mut core::ffi::c_void,
            u32,
            u64,
            u64,
            u64,
            u64,
        ) -> u64 = unsafe { std::mem::transmute(direct_adapter_address) };
        let activation_after_direct_call = unsafe {
            direct_adapter(
                std::ptr::null_mut(),
                5,
                activation_direct,
                1,
                2,
                promise_direct,
            )
        };
        let direct_snapshot = snapshot_compiler_intrinsic_object(activation_after_direct_call)
            .expect("managed direct adapter should return the activation object");
        let direct_async_state = direct_snapshot
            .async_activation
            .expect("managed direct adapter should preserve initialized activation state");

        assert_eq!(activation_after_direct_call, activation_direct);
        assert_eq!(direct_async_state.awaited, Some(promise_direct));
        assert_eq!(direct_async_state.await_resume_point, Some(11));
    }

    #[test]
    fn native_backend_stubs_unsupported_targets() {
        let backend = NativeAotBackend::new();
        let function = constant_lir_function("unsupported_target", 1);
        let error = compile_lir_function_to_native_object(
            &backend,
            &function,
            None,
            CompilerTarget::new(TargetArch::X86_64, TargetOs::MacOs),
        )
        .expect_err("x86_64 target should fail closed");
        assert!(error.to_string().contains("x86_64 code generation"));

        let error = compile_lir_function_to_native_object(
            &backend,
            &function,
            None,
            CompilerTarget::new(TargetArch::Aarch64, TargetOs::Linux),
        )
        .expect_err("ELF target should fail closed");
        assert!(error.to_string().contains("ELF emission"));

        let error = compile_lir_function_to_native_object(
            &backend,
            &function,
            None,
            CompilerTarget::new(TargetArch::RiscV64, TargetOs::Linux),
        )
        .expect_err("riscv64 target should fail closed");
        assert!(error.to_string().contains("riscv64 code generation"));
    }
}