#[cfg(all(not(unix), not(windows)))]
use std::alloc::{self, Layout};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(windows)]
use std::ffi::c_void;
use std::fmt;
#[cfg(windows)]
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::slice;
use std::sync::Arc;

use crate::runtime::call_dispatch::{
    foreign_direct_adapter_entry_address, indirect_call_adapter_entry_address,
    indirect_host_entry_adapter_entry_address, jit_entry_direct_adapter_entry_address,
    jit_entry_direct_host_entry_adapter_entry_address, managed_direct_adapter_entry_address,
    managed_direct_host_entry_adapter_entry_address, resolve_bootstrap_runtime_helper,
};
pub use crate::runtime::compiler_intrinsics::CompilerIntrinsicEntrypoint;
use crate::runtime::compiler_intrinsics::compiler_intrinsic_entry_address;
use crate::runtime::gc::aot_stack_map_registry::{
    AotCodeRangeRecord, AotImageRegistry, CodeDebugRecord, OwnedPublishedAotImage,
    PublishedAotImage,
};
use crate::runtime::gc::pause_telemetry::GeneratedSafepointPollKind;
use crate::runtime::gc::write_barrier::generated_safepoint_poll_entry_address;

use super::backend_plan::{
    AotImageFunction, BackendPlanError, ClosureInitEntrypoint, ForeignCallEntrypoint,
    GuardSlowPathEntrypoint, HostEntryEntrypoint, JsCallEntrypoint, PreparedAotImage,
    RuntimeHelperEntrypoint, WriteBarrierEntrypoint, prepare_aot_image_with_mir_debug,
};
use super::debug_info::MirDebugRecordDerivation;

pub const DEFAULT_MACHINE_CODE_SECTION_ALIGNMENT: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineCodeRelocationKind {
    Absolute64,
    PcRelative32,
    Arm64Branch26,
}

impl MachineCodeRelocationKind {
    pub const fn width(self) -> usize {
        match self {
            Self::Absolute64 => 8,
            Self::PcRelative32 | Self::Arm64Branch26 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeSymbolTarget {
    CompilerIntrinsic(CompilerIntrinsicEntrypoint),
    RuntimeHelper {
        entrypoint: RuntimeHelperEntrypoint,
        helper_id: Option<u32>,
    },
    JsCall {
        entrypoint: JsCallEntrypoint,
        direct_target: Option<u32>,
        argument_count: u32,
    },
    ForeignCall {
        entrypoint: ForeignCallEntrypoint,
        direct_target: Option<u32>,
        argument_count: u32,
    },
    HostEntry {
        entrypoint: HostEntryEntrypoint,
        direct_target: Option<u32>,
        argument_count: u32,
    },
    ClosureInit(ClosureInitEntrypoint),
    WriteBarrier(WriteBarrierEntrypoint),
    GuardSlowPath(GuardSlowPathEntrypoint),
    SafepointPoll(GeneratedSafepointPollKind),
}

impl RuntimeSymbolTarget {
    pub fn symbol_name(self) -> String {
        match self {
            Self::CompilerIntrinsic(entrypoint) => entrypoint.symbol_name().to_string(),
            Self::RuntimeHelper {
                entrypoint,
                helper_id,
            } => match helper_id {
                Some(helper_id) => match entrypoint {
                    RuntimeHelperEntrypoint::InvokeRuntimeHelper => {
                        format!("ts4.runtime_helper.adapter.safepoint.{helper_id}")
                    }
                    RuntimeHelperEntrypoint::InvokeNoSafepointRuntimeHelper => {
                        format!("ts4.runtime_helper.adapter.direct.{helper_id}")
                    }
                },
                None => entrypoint.rust_symbol().to_string(),
            },
            Self::JsCall {
                entrypoint,
                direct_target,
                argument_count,
            } => match (entrypoint, direct_target) {
                (JsCallEntrypoint::ManagedDirect, Some(function_id)) => {
                    format!(
                        "ts4.js_call.adapter.managed.direct.{function_id}.argc.{argument_count}"
                    )
                }
                (JsCallEntrypoint::ManagedIndirect, None) => {
                    format!("ts4.js_call.adapter.managed.indirect.argc.{argument_count}")
                }
                (JsCallEntrypoint::JitEntryDirect, Some(fragment_id)) => {
                    format!(
                        "ts4.js_call.adapter.jit_entry.direct.{fragment_id}.argc.{argument_count}"
                    )
                }
                (JsCallEntrypoint::JitEntryIndirect, None) => {
                    format!("ts4.js_call.adapter.jit_entry.indirect.argc.{argument_count}")
                }
                (JsCallEntrypoint::JitCallbackDirect, Some(function_id)) => {
                    format!(
                        "ts4.js_call.adapter.jit_callback.direct.{function_id}.argc.{argument_count}"
                    )
                }
                (JsCallEntrypoint::JitCallbackIndirect, None) => {
                    format!("ts4.js_call.adapter.jit_callback.indirect.argc.{argument_count}")
                }
                _ => entrypoint.rust_symbol().to_string(),
            },
            Self::ForeignCall {
                entrypoint,
                direct_target,
                argument_count,
            } => match (entrypoint, direct_target) {
                (ForeignCallEntrypoint::Direct, Some(function_id)) => {
                    format!(
                        "ts4.foreign_call.adapter.direct.{function_id}.argc.{argument_count}"
                    )
                }
                (ForeignCallEntrypoint::Indirect, None) => {
                    format!("ts4.foreign_call.adapter.indirect.argc.{argument_count}")
                }
                _ => entrypoint.rust_symbol().to_string(),
            },
            Self::HostEntry {
                entrypoint,
                direct_target,
                argument_count,
            } => match (entrypoint, direct_target) {
                (HostEntryEntrypoint::InvokeForeignCallbackManagedDirect, Some(function_id)) => {
                    format!(
                        "ts4.host_entry.adapter.managed.direct.{function_id}.argc.{argument_count}"
                    )
                }
                (HostEntryEntrypoint::InvokeForeignCallbackManagedIndirect, None) => {
                    format!("ts4.host_entry.adapter.managed.indirect.argc.{argument_count}")
                }
                (HostEntryEntrypoint::InvokeForeignCallbackJitEntryDirect, Some(fragment_id)) => {
                    format!(
                        "ts4.host_entry.adapter.jit_entry.direct.{fragment_id}.argc.{argument_count}"
                    )
                }
                (HostEntryEntrypoint::InvokeForeignCallbackJitEntryIndirect, None) => {
                    format!("ts4.host_entry.adapter.jit_entry.indirect.argc.{argument_count}")
                }
                _ => entrypoint.rust_symbol().to_string(),
            },
            Self::ClosureInit(entrypoint) => entrypoint.rust_symbol().to_string(),
            Self::WriteBarrier(entrypoint) => entrypoint.rust_symbol().to_string(),
            Self::GuardSlowPath(entrypoint) => entrypoint.rust_symbol().to_string(),
            Self::SafepointPoll(kind) => kind.symbol_name().to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineCodeRelocationTarget {
    LocalFunction(u32),
    AotFunction(u32),
    JitFragment(u32),
    RuntimeSymbol(RuntimeSymbolTarget),
    ForeignFunction(u32),
    UnwindRecord(u32),
    DebugRecord(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachineCodeRelocation {
    pub offset: u32,
    pub kind: MachineCodeRelocationKind,
    pub target: MachineCodeRelocationTarget,
    pub addend: i64,
}

pub trait CodeLinkResolver {
    fn resolve_aot_function_entry(&self, _function_id: u32) -> Option<usize> {
        None
    }

    fn resolve_jit_fragment_entry(&self, _fragment_id: u32) -> Option<usize> {
        None
    }

    fn resolve_runtime_symbol(&self, _symbol: RuntimeSymbolTarget) -> Option<usize> {
        None
    }

    fn resolve_foreign_function_entry(&self, _function_id: u32) -> Option<usize> {
        None
    }

    fn resolve_unwind_record(&self, _record_id: u32) -> Option<usize> {
        None
    }

    fn resolve_debug_record(&self, _record_id: u32) -> Option<usize> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineCodeSection {
    bytes: Vec<u8>,
    alignment: usize,
    relocations: Vec<MachineCodeRelocation>,
}

impl MachineCodeSection {
    pub fn new(bytes: Vec<u8>) -> Result<Self, BackendPlanError> {
        Self::with_alignment(bytes, DEFAULT_MACHINE_CODE_SECTION_ALIGNMENT)
    }

    pub fn with_alignment(bytes: Vec<u8>, alignment: usize) -> Result<Self, BackendPlanError> {
        Self::with_relocations(bytes, alignment, Vec::new())
    }

    pub fn with_relocations(
        bytes: Vec<u8>,
        alignment: usize,
        relocations: Vec<MachineCodeRelocation>,
    ) -> Result<Self, BackendPlanError> {
        if bytes.is_empty() {
            return Err(code_install_error(
                "machine-code section must contain at least one byte",
            ));
        }
        validate_alignment(alignment)?;
        validate_relocations(bytes.len(), &relocations)?;
        Ok(Self {
            bytes,
            alignment,
            relocations,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn alignment(&self) -> usize {
        self.alignment
    }

    pub fn relocations(&self) -> &[MachineCodeRelocation] {
        &self.relocations
    }

    pub fn install(self) -> Result<InstalledMachineCodeSection, BackendPlanError> {
        InstalledMachineCodeSection::new(self.bytes, self.alignment, self.relocations)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledAotFunction {
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub entry_address: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstalledMachineCodeProtection {
    ReadWrite,
    ReadExecute,
}

pub struct InstalledMachineCodeSection {
    allocation: ExecutableSectionAllocation,
    relocations: Vec<MachineCodeRelocation>,
    protection: InstalledMachineCodeProtection,
}

impl InstalledMachineCodeSection {
    fn new(
        bytes: Vec<u8>,
        alignment: usize,
        relocations: Vec<MachineCodeRelocation>,
    ) -> Result<Self, BackendPlanError> {
        Ok(Self {
            allocation: ExecutableSectionAllocation::new(&bytes, alignment)?,
            relocations,
            protection: InstalledMachineCodeProtection::ReadWrite,
        })
    }

    pub fn base_address(&self) -> usize {
        self.allocation.base_address()
    }

    pub fn limit_address(&self) -> usize {
        self.allocation.limit_address()
    }

    pub fn len(&self) -> usize {
        self.allocation.len()
    }

    pub fn alignment(&self) -> usize {
        self.allocation.alignment()
    }

    pub fn bytes(&self) -> &[u8] {
        self.allocation.bytes()
    }

    pub fn relocations(&self) -> &[MachineCodeRelocation] {
        &self.relocations
    }

    pub fn is_writable(&self) -> bool {
        matches!(self.protection, InstalledMachineCodeProtection::ReadWrite)
    }

    pub fn is_executable(&self) -> bool {
        matches!(self.protection, InstalledMachineCodeProtection::ReadExecute)
    }

    fn seal_executable(&mut self) -> Result<(), BackendPlanError> {
        if self.is_executable() {
            return Ok(());
        }
        self.allocation.flush_instruction_cache()?;
        self.allocation.protect_read_execute()?;
        self.protection = InstalledMachineCodeProtection::ReadExecute;
        Ok(())
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        debug_assert!(
            self.is_writable(),
            "sealed machine-code sections are not writable"
        );
        self.allocation.bytes_mut()
    }
}

impl fmt::Debug for InstalledMachineCodeSection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InstalledMachineCodeSection")
            .field("base_address", &format_args!("{:#x}", self.base_address()))
            .field(
                "limit_address",
                &format_args!("{:#x}", self.limit_address()),
            )
            .field("len", &self.len())
            .field("alignment", &self.alignment())
            .field("protection", &self.protection)
            .finish()
    }
}

pub struct InstalledAotImage {
    prepared: PreparedAotImage,
    published: Arc<OwnedPublishedAotImage>,
    text_section: InstalledMachineCodeSection,
    functions: Vec<InstalledAotFunction>,
}

impl InstalledAotImage {
    pub fn prepared(&self) -> &PreparedAotImage {
        &self.prepared
    }

    pub fn published(&self) -> &Arc<OwnedPublishedAotImage> {
        &self.published
    }

    pub fn text_section(&self) -> &InstalledMachineCodeSection {
        &self.text_section
    }

    pub fn functions(&self) -> &[InstalledAotFunction] {
        &self.functions
    }

    pub fn function_entry(&self, function_id: u32) -> Option<usize> {
        self.functions
            .iter()
            .find(|function| function.function_id == function_id)
            .map(|function| function.entry_address)
    }
}

impl fmt::Debug for InstalledAotImage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InstalledAotImage")
            .field("image_id", &self.published.image_id())
            .field("text_section", &self.text_section)
            .field("function_count", &self.functions.len())
            .finish()
    }
}

pub struct InstalledJitFragment {
    fragment_id: u32,
    prepared: PreparedAotImage,
    published: Arc<OwnedPublishedAotImage>,
    text_section: InstalledMachineCodeSection,
    function: InstalledAotFunction,
}

impl InstalledJitFragment {
    pub fn fragment_id(&self) -> u32 {
        self.fragment_id
    }

    pub fn prepared(&self) -> &PreparedAotImage {
        &self.prepared
    }

    pub fn published(&self) -> &Arc<OwnedPublishedAotImage> {
        &self.published
    }

    pub fn text_section(&self) -> &InstalledMachineCodeSection {
        &self.text_section
    }

    pub fn function(&self) -> &InstalledAotFunction {
        &self.function
    }

    pub fn entry_address(&self) -> usize {
        self.function.entry_address
    }
}

impl fmt::Debug for InstalledJitFragment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InstalledJitFragment")
            .field("fragment_id", &self.fragment_id)
            .field("image_id", &self.published.image_id())
            .field("text_section", &self.text_section)
            .field("function_id", &self.function.function_id)
            .finish()
    }
}

pub fn install_aot_image(
    image_id: u64,
    text_section: MachineCodeSection,
    functions: &[AotImageFunction<'_>],
    registry: &AotImageRegistry,
) -> Result<InstalledAotImage, BackendPlanError> {
    install_aot_image_inner(image_id, text_section, functions, registry, None, &[], &[])
}

pub fn install_aot_image_with_mir_debug(
    image_id: u64,
    text_section: MachineCodeSection,
    functions: &[AotImageFunction<'_>],
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
    registry: &AotImageRegistry,
) -> Result<InstalledAotImage, BackendPlanError> {
    install_aot_image_inner(
        image_id,
        text_section,
        functions,
        registry,
        None,
        mir_debug_records,
        extra_known_records,
    )
}

pub fn install_linked_aot_image(
    image_id: u64,
    text_section: MachineCodeSection,
    functions: &[AotImageFunction<'_>],
    registry: &AotImageRegistry,
    resolver: &dyn CodeLinkResolver,
) -> Result<InstalledAotImage, BackendPlanError> {
    install_aot_image_inner(
        image_id,
        text_section,
        functions,
        registry,
        Some(resolver),
        &[],
        &[],
    )
}

pub fn install_linked_aot_image_with_mir_debug(
    image_id: u64,
    text_section: MachineCodeSection,
    functions: &[AotImageFunction<'_>],
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
    registry: &AotImageRegistry,
    resolver: &dyn CodeLinkResolver,
) -> Result<InstalledAotImage, BackendPlanError> {
    install_aot_image_inner(
        image_id,
        text_section,
        functions,
        registry,
        Some(resolver),
        mir_debug_records,
        extra_known_records,
    )
}

fn install_aot_image_inner(
    image_id: u64,
    text_section: MachineCodeSection,
    functions: &[AotImageFunction<'_>],
    registry: &AotImageRegistry,
    resolver: Option<&dyn CodeLinkResolver>,
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
) -> Result<InstalledAotImage, BackendPlanError> {
    let mut text_section = text_section.install()?;
    let prepared = prepare_aot_image_with_mir_debug(
        image_id,
        text_section.base_address(),
        functions,
        mir_debug_records,
        extra_known_records,
    )?;
    validate_installed_text_section(&text_section, &prepared)?;
    apply_relocations(&mut text_section, prepared.normalized().image(), resolver)?;
    text_section.seal_executable()?;
    let published = prepared.publish(registry)?;
    let functions =
        collect_installed_functions(published.image().code_base, &published.image().code_ranges);

    Ok(InstalledAotImage {
        prepared,
        published,
        text_section,
        functions,
    })
}

pub fn install_jit_fragment(
    image_id: u64,
    fragment_id: u32,
    text_section: MachineCodeSection,
    function: AotImageFunction<'_>,
    registry: &AotImageRegistry,
) -> Result<InstalledJitFragment, BackendPlanError> {
    install_jit_fragment_inner(
        image_id,
        fragment_id,
        text_section,
        function,
        registry,
        None,
        &[],
        &[],
    )
}

pub fn install_jit_fragment_with_mir_debug(
    image_id: u64,
    fragment_id: u32,
    text_section: MachineCodeSection,
    function: AotImageFunction<'_>,
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
    registry: &AotImageRegistry,
) -> Result<InstalledJitFragment, BackendPlanError> {
    install_jit_fragment_inner(
        image_id,
        fragment_id,
        text_section,
        function,
        registry,
        None,
        mir_debug_records,
        extra_known_records,
    )
}

pub fn install_linked_jit_fragment(
    image_id: u64,
    fragment_id: u32,
    text_section: MachineCodeSection,
    function: AotImageFunction<'_>,
    registry: &AotImageRegistry,
    resolver: &dyn CodeLinkResolver,
) -> Result<InstalledJitFragment, BackendPlanError> {
    install_jit_fragment_inner(
        image_id,
        fragment_id,
        text_section,
        function,
        registry,
        Some(resolver),
        &[],
        &[],
    )
}

pub fn install_linked_jit_fragment_with_mir_debug(
    image_id: u64,
    fragment_id: u32,
    text_section: MachineCodeSection,
    function: AotImageFunction<'_>,
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
    registry: &AotImageRegistry,
    resolver: &dyn CodeLinkResolver,
) -> Result<InstalledJitFragment, BackendPlanError> {
    install_jit_fragment_inner(
        image_id,
        fragment_id,
        text_section,
        function,
        registry,
        Some(resolver),
        mir_debug_records,
        extra_known_records,
    )
}

fn install_jit_fragment_inner(
    image_id: u64,
    fragment_id: u32,
    text_section: MachineCodeSection,
    function: AotImageFunction<'_>,
    registry: &AotImageRegistry,
    resolver: Option<&dyn CodeLinkResolver>,
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
) -> Result<InstalledJitFragment, BackendPlanError> {
    let installed = install_aot_image_inner(
        image_id,
        text_section,
        &[function],
        registry,
        resolver,
        mir_debug_records,
        extra_known_records,
    )?;
    let mut functions = installed.functions;
    debug_assert_eq!(functions.len(), 1);
    let function = functions
        .pop()
        .expect("install_jit_fragment always installs exactly one function");
    Ok(InstalledJitFragment {
        fragment_id,
        prepared: installed.prepared,
        published: installed.published,
        text_section: installed.text_section,
        function,
    })
}

fn collect_installed_functions(
    code_base: usize,
    ranges: &[AotCodeRangeRecord],
) -> Vec<InstalledAotFunction> {
    ranges
        .iter()
        .map(|range| InstalledAotFunction {
            function_id: range.function_id,
            begin_offset: range.begin_offset,
            end_offset: range.end_offset,
            entry_address: code_base
                .checked_add(usize::try_from(range.begin_offset).expect("u32 fits into usize"))
                .expect("validated code range should fit into the installed section"),
        })
        .collect()
}

fn validate_installed_text_section(
    text_section: &InstalledMachineCodeSection,
    prepared: &PreparedAotImage,
) -> Result<(), BackendPlanError> {
    let image = prepared.normalized().image();
    if image.code_base != text_section.base_address() {
        return Err(code_install_error(
            "prepared AOT image does not match the installed text-section base address",
        ));
    }

    for range in &image.code_ranges {
        let end_offset = usize::try_from(range.end_offset).expect("u32 fits into usize");
        if end_offset > text_section.len() {
            return Err(code_install_error(format!(
                "function {} end offset {} exceeds installed text section length {}",
                range.function_id,
                range.end_offset,
                text_section.len()
            )));
        }
    }

    let code_span = image
        .code_limit
        .checked_sub(image.code_base)
        .ok_or_else(|| code_install_error("published code span underflowed the installed base"))?;
    if code_span > text_section.len() {
        return Err(code_install_error(format!(
            "installed text section of {} bytes does not cover published code span of {} bytes",
            text_section.len(),
            code_span
        )));
    }

    Ok(())
}

fn validate_relocations(
    section_len: usize,
    relocations: &[MachineCodeRelocation],
) -> Result<(), BackendPlanError> {
    let mut seen_offsets = BTreeSet::new();
    for relocation in relocations {
        let offset = usize::try_from(relocation.offset).expect("u32 fits into usize");
        let end = offset.checked_add(relocation.kind.width()).ok_or_else(|| {
            code_install_error(format!(
                "relocation at offset {} overflows the section bounds",
                relocation.offset
            ))
        })?;
        if end > section_len {
            return Err(code_install_error(format!(
                "relocation at offset {} with width {} exceeds machine-code section length {}",
                relocation.offset,
                relocation.kind.width(),
                section_len
            )));
        }
        if !seen_offsets.insert(relocation.offset) {
            return Err(code_install_error(format!(
                "multiple relocations target byte offset {}",
                relocation.offset
            )));
        }
    }
    Ok(())
}

fn apply_relocations(
    text_section: &mut InstalledMachineCodeSection,
    image: &PublishedAotImage,
    resolver: Option<&dyn CodeLinkResolver>,
) -> Result<(), BackendPlanError> {
    if text_section.relocations.is_empty() {
        return Ok(());
    }

    let local_entries = collect_function_entry_map(image.code_base, &image.code_ranges);
    let base_address = text_section.base_address();
    let relocations = text_section.relocations.clone();
    let bytes = text_section.bytes_mut();
    for relocation in relocations {
        let target_address = resolve_relocation_target(relocation, &local_entries, resolver)?;
        patch_relocation(bytes, base_address, relocation, target_address)?;
    }
    Ok(())
}

fn collect_function_entry_map(
    code_base: usize,
    ranges: &[AotCodeRangeRecord],
) -> BTreeMap<u32, usize> {
    collect_installed_functions(code_base, ranges)
        .into_iter()
        .map(|function| (function.function_id, function.entry_address))
        .collect()
}

fn resolve_relocation_target(
    relocation: MachineCodeRelocation,
    local_entries: &BTreeMap<u32, usize>,
    resolver: Option<&dyn CodeLinkResolver>,
) -> Result<usize, BackendPlanError> {
    match relocation.target {
        MachineCodeRelocationTarget::LocalFunction(function_id) => {
            local_entries.get(&function_id).copied().ok_or_else(|| {
                code_install_error(format!(
                    "relocation at offset {} references unknown local function {}",
                    relocation.offset, function_id
                ))
            })
        }
        MachineCodeRelocationTarget::AotFunction(function_id) => {
            let Some(resolver) = resolver else {
                return Err(code_install_error(format!(
                    "relocation at offset {} requires an external code resolver for AOT function {}",
                    relocation.offset, function_id
                )));
            };
            resolver
                .resolve_aot_function_entry(function_id)
                .ok_or_else(|| {
                    code_install_error(format!(
                        "relocation at offset {} references unknown AOT function {}",
                        relocation.offset, function_id
                    ))
                })
        }
        MachineCodeRelocationTarget::JitFragment(fragment_id) => {
            let Some(resolver) = resolver else {
                return Err(code_install_error(format!(
                    "relocation at offset {} requires an external code resolver for JIT fragment {}",
                    relocation.offset, fragment_id
                )));
            };
            resolver
                .resolve_jit_fragment_entry(fragment_id)
                .ok_or_else(|| {
                    code_install_error(format!(
                        "relocation at offset {} references unknown JIT fragment {}",
                        relocation.offset, fragment_id
                    ))
                })
        }
        MachineCodeRelocationTarget::RuntimeSymbol(symbol) => {
            let target = resolve_runtime_symbol(symbol, resolver);
            if target.is_none()
                && resolver.is_none()
                && builtin_runtime_symbol_address(symbol).is_none()
            {
                return Err(code_install_error(format!(
                    "relocation at offset {} requires an external code resolver for runtime symbol {}",
                    relocation.offset,
                    symbol.symbol_name()
                )));
            }
            target.ok_or_else(|| {
                code_install_error(format!(
                    "relocation at offset {} references unknown runtime symbol {}",
                    relocation.offset,
                    symbol.symbol_name()
                ))
            })
        }
        MachineCodeRelocationTarget::ForeignFunction(function_id) => {
            let Some(resolver) = resolver else {
                return Err(code_install_error(format!(
                    "relocation at offset {} requires an external code resolver for foreign function {}",
                    relocation.offset, function_id
                )));
            };
            resolver
                .resolve_foreign_function_entry(function_id)
                .ok_or_else(|| {
                    code_install_error(format!(
                        "relocation at offset {} references unknown foreign function {}",
                        relocation.offset, function_id
                    ))
                })
        }
        MachineCodeRelocationTarget::UnwindRecord(record_id) => {
            let Some(resolver) = resolver else {
                return Err(code_install_error(format!(
                    "relocation at offset {} requires an external code resolver for unwind record {}",
                    relocation.offset, record_id
                )));
            };
            resolver.resolve_unwind_record(record_id).ok_or_else(|| {
                code_install_error(format!(
                    "relocation at offset {} references unknown unwind record {}",
                    relocation.offset, record_id
                ))
            })
        }
        MachineCodeRelocationTarget::DebugRecord(record_id) => {
            let Some(resolver) = resolver else {
                return Err(code_install_error(format!(
                    "relocation at offset {} requires an external code resolver for debug record {}",
                    relocation.offset, record_id
                )));
            };
            resolver.resolve_debug_record(record_id).ok_or_else(|| {
                code_install_error(format!(
                    "relocation at offset {} references unknown debug record {}",
                    relocation.offset, record_id
                ))
            })
        }
    }
}

fn resolve_runtime_symbol(
    symbol: RuntimeSymbolTarget,
    resolver: Option<&dyn CodeLinkResolver>,
) -> Option<usize> {
    resolver
        .and_then(|resolver| resolver.resolve_runtime_symbol(symbol))
        .or_else(|| builtin_runtime_symbol_address(symbol))
}

fn builtin_runtime_symbol_address(symbol: RuntimeSymbolTarget) -> Option<usize> {
    match symbol {
        RuntimeSymbolTarget::CompilerIntrinsic(entrypoint) => {
            Some(compiler_intrinsic_entry_address(entrypoint))
        }
        RuntimeSymbolTarget::RuntimeHelper {
            helper_id: Some(helper_id),
            ..
        } => resolve_bootstrap_runtime_helper(helper_id),
        RuntimeSymbolTarget::JsCall {
            entrypoint: JsCallEntrypoint::ManagedDirect | JsCallEntrypoint::JitCallbackDirect,
            argument_count,
            ..
        } => managed_direct_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::JsCall {
            entrypoint: JsCallEntrypoint::JitEntryDirect,
            argument_count,
            ..
        } => jit_entry_direct_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::JsCall {
            entrypoint:
                JsCallEntrypoint::ManagedIndirect
                | JsCallEntrypoint::JitEntryIndirect
                | JsCallEntrypoint::JitCallbackIndirect,
            argument_count,
            ..
        } => indirect_call_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::ForeignCall {
            entrypoint: ForeignCallEntrypoint::Direct,
            argument_count,
            ..
        } => foreign_direct_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::ForeignCall {
            entrypoint: ForeignCallEntrypoint::Indirect,
            argument_count,
            ..
        } => indirect_call_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::HostEntry {
            entrypoint: HostEntryEntrypoint::InvokeForeignCallbackManagedDirect,
            argument_count,
            ..
        } => managed_direct_host_entry_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::HostEntry {
            entrypoint: HostEntryEntrypoint::InvokeForeignCallbackJitEntryDirect,
            argument_count,
            ..
        } => {
            jit_entry_direct_host_entry_adapter_entry_address(usize::try_from(argument_count).ok()?)
        }
        RuntimeSymbolTarget::HostEntry {
            entrypoint:
                HostEntryEntrypoint::InvokeForeignCallbackManagedIndirect
                | HostEntryEntrypoint::InvokeForeignCallbackJitEntryIndirect,
            argument_count,
            ..
        } => indirect_host_entry_adapter_entry_address(usize::try_from(argument_count).ok()?),
        RuntimeSymbolTarget::ClosureInit(ClosureInitEntrypoint::InitializeOrdinaryClosure) => {
            Some(crate::runtime::callable::initialize_ordinary_closure as usize)
        }
        RuntimeSymbolTarget::SafepointPoll(kind) => Some(generated_safepoint_poll_entry_address(kind)),
        _ => None,
    }
}

fn patch_relocation(
    bytes: &mut [u8],
    code_base: usize,
    relocation: MachineCodeRelocation,
    target_address: usize,
) -> Result<(), BackendPlanError> {
    let offset = usize::try_from(relocation.offset).expect("u32 fits into usize");
    match relocation.kind {
        MachineCodeRelocationKind::Absolute64 => {
            let patched = i128::try_from(target_address).expect("usize fits into i128")
                + i128::from(relocation.addend);
            let encoded = u64::try_from(patched).map_err(|_| {
                code_install_error(format!(
                    "absolute64 relocation at offset {} overflows after applying addend {}",
                    relocation.offset, relocation.addend
                ))
            })?;
            bytes[offset..offset + 8].copy_from_slice(&encoded.to_le_bytes());
        }
        MachineCodeRelocationKind::PcRelative32 => {
            let patch_base = code_base
                .checked_add(offset)
                .and_then(|address| address.checked_add(4))
                .ok_or_else(|| {
                    code_install_error(format!(
                        "pc-relative relocation at offset {} overflows the installed section base",
                        relocation.offset
                    ))
                })?;
            let delta = i128::try_from(target_address).expect("usize fits into i128")
                + i128::from(relocation.addend)
                - i128::try_from(patch_base).expect("usize fits into i128");
            let encoded = i32::try_from(delta).map_err(|_| {
                code_install_error(format!(
                    "pc-relative relocation at offset {} does not fit in 32 bits",
                    relocation.offset
                ))
            })?;
            bytes[offset..offset + 4].copy_from_slice(&encoded.to_le_bytes());
        }
        MachineCodeRelocationKind::Arm64Branch26 => {
            let patch_base = code_base.checked_add(offset).ok_or_else(|| {
                code_install_error(format!(
                    "arm64 branch relocation at offset {} overflows the installed section base",
                    relocation.offset
                ))
            })?;
            let delta = i128::try_from(target_address).expect("usize fits into i128")
                + i128::from(relocation.addend)
                - i128::try_from(patch_base).expect("usize fits into i128");
            if delta % 4 != 0 {
                return Err(code_install_error(format!(
                    "arm64 branch relocation at offset {} is not 4-byte aligned",
                    relocation.offset
                )));
            }
            let scaled = delta / 4;
            if !(-(1i128 << 25)..=((1i128 << 25) - 1)).contains(&scaled) {
                return Err(code_install_error(format!(
                    "arm64 branch relocation at offset {} does not fit in 26 bits",
                    relocation.offset
                )));
            }
            let mut instruction = [0u8; 4];
            instruction.copy_from_slice(&bytes[offset..offset + 4]);
            let encoded_instruction = (u32::from_le_bytes(instruction) & !0x03ff_ffff)
                | ((scaled as i32 as u32) & 0x03ff_ffff);
            bytes[offset..offset + 4].copy_from_slice(&encoded_instruction.to_le_bytes());
        }
    }
    Ok(())
}

fn validate_alignment(alignment: usize) -> Result<(), BackendPlanError> {
    if alignment == 0 || !alignment.is_power_of_two() {
        return Err(code_install_error(
            "machine-code section alignment must be a non-zero power of two",
        ));
    }
    Ok(())
}

fn code_install_error(message: impl Into<String>) -> BackendPlanError {
    BackendPlanError::CodeInstall(message.into())
}

struct ExecutableSectionAllocation {
    ptr: NonNull<u8>,
    len: usize,
    alignment: usize,
    #[cfg(any(unix, windows))]
    reservation: NonNull<u8>,
    #[cfg(unix)]
    reservation_len: usize,
    #[cfg(any(unix, windows))]
    mapped_len: usize,
}

impl ExecutableSectionAllocation {
    fn new(bytes: &[u8], alignment: usize) -> Result<Self, BackendPlanError> {
        validate_alignment(alignment)?;

        #[cfg(unix)]
        {
            let page_size = executable_page_size()?;
            let reservation_layout =
                executable_reservation_layout(bytes.len(), alignment, page_size, page_size)?;
            let raw = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    reservation_layout.reservation_len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            if raw == libc::MAP_FAILED {
                return Err(code_install_error(format!(
                    "failed to mmap {} bytes for installed machine-code section: {}",
                    reservation_layout.reservation_len,
                    std::io::Error::last_os_error()
                )));
            }

            let reservation =
                NonNull::new(raw.cast::<u8>()).expect("successful mmap should not return null");
            let active_address = round_up(reservation.as_ptr() as usize, alignment)?;
            let active_ptr = NonNull::new(active_address as *mut u8)
                .expect("rounded executable-memory base should not be null");
            let active_limit = active_address
                .checked_add(reservation_layout.mapped_len)
                .ok_or_else(|| {
                    code_install_error("active executable-memory span overflowed the address space")
                })?;
            let reservation_limit = (reservation.as_ptr() as usize)
                .checked_add(reservation_layout.reservation_len)
                .ok_or_else(|| {
                    code_install_error("executable-memory reservation overflowed the address space")
                })?;
            if active_limit > reservation_limit {
                unsafe {
                    libc::munmap(raw, reservation_layout.reservation_len);
                }
                return Err(code_install_error(format!(
                    "machine-code reservation of {} bytes cannot satisfy alignment {} for mapped span {}",
                    reservation_layout.reservation_len, alignment, reservation_layout.mapped_len
                )));
            }

            unsafe {
                // SAFETY: `active_ptr` points at a writable span of at least `bytes.len()` bytes
                // inside the reserved mapping, and the source slice has the same initialized length.
                ptr::copy_nonoverlapping(bytes.as_ptr(), active_ptr.as_ptr(), bytes.len());
            }

            return Ok(Self {
                ptr: active_ptr,
                len: bytes.len(),
                alignment,
                reservation,
                #[cfg(unix)]
                reservation_len: reservation_layout.reservation_len,
                mapped_len: reservation_layout.mapped_len,
            });
        }

        #[cfg(windows)]
        {
            let (page_size, reservation_granularity) = windows_executable_memory_granularity()?;
            let reservation_layout = executable_reservation_layout(
                bytes.len(),
                alignment,
                page_size,
                reservation_granularity,
            )?;
            let raw = unsafe {
                // SAFETY: null address lets the OS choose the reservation base; flags request an
                // inaccessible reserved span that is later committed only for the active code pages.
                VirtualAlloc(
                    ptr::null_mut(),
                    reservation_layout.reservation_len,
                    MEM_RESERVE,
                    PAGE_NOACCESS,
                )
            };
            let reservation = NonNull::new(raw.cast::<u8>()).ok_or_else(|| {
                code_install_error(format!(
                    "failed to reserve {} bytes for installed machine-code section: {}",
                    reservation_layout.reservation_len,
                    std::io::Error::last_os_error()
                ))
            })?;
            let active_address = round_up(reservation.as_ptr() as usize, alignment)?;
            let active_ptr = NonNull::new(active_address as *mut u8)
                .expect("rounded executable-memory base should not be null");
            let active_limit = active_address
                .checked_add(reservation_layout.mapped_len)
                .ok_or_else(|| {
                    code_install_error("active executable-memory span overflowed the address space")
                })?;
            let reservation_limit = (reservation.as_ptr() as usize)
                .checked_add(reservation_layout.reservation_len)
                .ok_or_else(|| {
                    code_install_error("executable-memory reservation overflowed the address space")
                })?;
            if active_limit > reservation_limit {
                unsafe {
                    // SAFETY: `reservation` came from `VirtualAlloc(MEM_RESERVE)` above.
                    VirtualFree(reservation.as_ptr().cast(), 0, MEM_RELEASE);
                }
                return Err(code_install_error(format!(
                    "machine-code reservation of {} bytes cannot satisfy alignment {} for mapped span {}",
                    reservation_layout.reservation_len, alignment, reservation_layout.mapped_len
                )));
            }

            let committed = unsafe {
                // SAFETY: `active_ptr..active_ptr+mapped_len` lies fully inside the reserved span.
                VirtualAlloc(
                    active_ptr.as_ptr().cast(),
                    reservation_layout.mapped_len,
                    MEM_COMMIT,
                    PAGE_READWRITE,
                )
            };
            if committed.is_null() {
                unsafe {
                    // SAFETY: `reservation` came from `VirtualAlloc(MEM_RESERVE)` above.
                    VirtualFree(reservation.as_ptr().cast(), 0, MEM_RELEASE);
                }
                return Err(code_install_error(format!(
                    "failed to commit {} bytes for installed machine-code section: {}",
                    reservation_layout.mapped_len,
                    std::io::Error::last_os_error()
                )));
            }
            if committed.cast::<u8>() != active_ptr.as_ptr() {
                unsafe {
                    // SAFETY: `reservation` came from `VirtualAlloc(MEM_RESERVE)` above.
                    VirtualFree(reservation.as_ptr().cast(), 0, MEM_RELEASE);
                }
                return Err(code_install_error(format!(
                    "VirtualAlloc committed machine-code pages at {:p} instead of the reserved aligned base {:p}",
                    committed,
                    active_ptr.as_ptr()
                )));
            }

            unsafe {
                // SAFETY: `active_ptr` points at a writable committed span of at least `bytes.len()`
                // bytes and the source slice has the same initialized length.
                ptr::copy_nonoverlapping(bytes.as_ptr(), active_ptr.as_ptr(), bytes.len());
            }

            return Ok(Self {
                ptr: active_ptr,
                len: bytes.len(),
                alignment,
                reservation,
                mapped_len: reservation_layout.mapped_len,
            });
        }

        #[cfg(all(not(unix), not(windows)))]
        {
            let layout = Layout::from_size_align(bytes.len(), alignment).map_err(|_| {
                code_install_error(format!(
                    "machine-code section size {} with alignment {} is not representable",
                    bytes.len(),
                    alignment
                ))
            })?;
            let raw = unsafe {
                // SAFETY: `layout` is validated above and comes from a non-empty byte slice.
                alloc::alloc(layout)
            };
            let ptr = NonNull::new(raw).ok_or_else(|| {
                code_install_error(format!(
                    "failed to allocate {} bytes for installed machine-code section",
                    bytes.len()
                ))
            })?;
            unsafe {
                // SAFETY: `ptr` points to `layout.size()` writable bytes and the source slice
                // has exactly `bytes.len()` initialized bytes to copy.
                ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.as_ptr(), bytes.len());
            }

            Ok(Self {
                ptr,
                len: bytes.len(),
                alignment,
            })
        }
    }

    #[cfg(unix)]
    fn protect_read_execute(&mut self) -> Result<(), BackendPlanError> {
        let result = unsafe {
            libc::mprotect(
                self.ptr.as_ptr().cast(),
                self.mapped_len,
                libc::PROT_READ | libc::PROT_EXEC,
            )
        };
        if result != 0 {
            return Err(code_install_error(format!(
                "failed to seal installed machine-code section at {:#x} as read+execute: {}",
                self.base_address(),
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    #[cfg(windows)]
    fn protect_read_execute(&mut self) -> Result<(), BackendPlanError> {
        let mut previous = 0u32;
        let result = unsafe {
            // SAFETY: `self.ptr..self.ptr+self.mapped_len` names the committed active code pages.
            VirtualProtect(
                self.ptr.as_ptr().cast(),
                self.mapped_len,
                PAGE_EXECUTE_READ,
                &mut previous,
            )
        };
        if result == 0 {
            return Err(code_install_error(format!(
                "failed to seal installed machine-code section at {:#x} as read+execute: {}",
                self.base_address(),
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    #[cfg(all(not(unix), not(windows)))]
    fn protect_read_execute(&mut self) -> Result<(), BackendPlanError> {
        Err(code_install_error(format!(
            "installed machine-code sections require a host-specific W^X executable-memory path; current host target {} has no implementation yet",
            super::target::host_target_display_triple()
        )))
    }

    #[cfg(all(unix, any(target_arch = "aarch64", target_arch = "arm")))]
    fn flush_instruction_cache(&self) -> Result<(), BackendPlanError> {
        debug_assert!(
            super::target::host_compiler_target()
                .is_some_and(|target| target.requires_explicit_instruction_cache_flush()),
            "explicit instruction-cache flush should only run on targets that require it"
        );
        #[cfg(target_vendor = "apple")]
        unsafe {
            sys_icache_invalidate(self.ptr.as_ptr().cast(), self.len);
        }

        #[cfg(not(target_vendor = "apple"))]
        unsafe {
            let start = self.ptr.as_ptr().cast::<libc::c_char>();
            let end = start.add(self.len);
            __clear_cache(start, end);
        }

        Ok(())
    }

    #[cfg(windows)]
    fn flush_instruction_cache(&self) -> Result<(), BackendPlanError> {
        let result = unsafe {
            // SAFETY: the current process owns the committed code pages referenced by `self`.
            FlushInstructionCache(
                GetCurrentProcess(),
                self.ptr.as_ptr().cast::<c_void>(),
                self.len,
            )
        };
        if result == 0 {
            return Err(code_install_error(format!(
                "failed to flush the instruction cache for installed machine-code section at {:#x}: {}",
                self.base_address(),
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    #[cfg(all(
        not(windows),
        any(
            not(unix),
            all(unix, not(any(target_arch = "aarch64", target_arch = "arm")))
        )
    ))]
    fn flush_instruction_cache(&self) -> Result<(), BackendPlanError> {
        debug_assert!(
            !super::target::host_compiler_target()
                .is_some_and(|target| target.requires_explicit_instruction_cache_flush()),
            "no-op instruction-cache flush path should only compile for targets that do not require an explicit flush"
        );
        Ok(())
    }

    fn base_address(&self) -> usize {
        self.ptr.as_ptr() as usize
    }

    fn limit_address(&self) -> usize {
        self.base_address() + self.len
    }

    fn len(&self) -> usize {
        self.len
    }

    fn alignment(&self) -> usize {
        self.alignment
    }

    fn bytes(&self) -> &[u8] {
        unsafe {
            // SAFETY: the allocation owns `len` initialized bytes for the life of `self`.
            slice::from_raw_parts(self.ptr.as_ptr(), self.len)
        }
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe {
            // SAFETY: the allocation owns `len` writable bytes for the life of `self`.
            slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len)
        }
    }
}

impl Drop for ExecutableSectionAllocation {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            // SAFETY: the reservation was created by `mmap` in `new` and remains owned by `self`.
            libc::munmap(self.reservation.as_ptr().cast(), self.reservation_len);
        }

        #[cfg(windows)]
        unsafe {
            // SAFETY: the reservation was created by `VirtualAlloc(MEM_RESERVE)` in `new` and
            // remains owned by `self`.
            VirtualFree(self.reservation.as_ptr().cast(), 0, MEM_RELEASE);
        }

        #[cfg(all(not(unix), not(windows)))]
        {
            let layout = Layout::from_size_align(self.len, self.alignment)
                .expect("stored section allocation layout should remain valid");
            unsafe {
                // SAFETY: `ptr` was allocated with the same layout in `new` and has not been freed.
                alloc::dealloc(self.ptr.as_ptr(), layout);
            }
        }
    }
}

#[cfg(unix)]
fn executable_page_size() -> Result<usize, BackendPlanError> {
    let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if raw <= 0 {
        return Err(code_install_error(format!(
            "failed to query executable-memory page size: {}",
            std::io::Error::last_os_error()
        )));
    }
    usize::try_from(raw).map_err(|_| {
        code_install_error(format!(
            "reported executable-memory page size {raw} does not fit in usize"
        ))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExecutableReservationLayout {
    mapped_len: usize,
    reservation_len: usize,
}

fn executable_reservation_layout(
    section_len: usize,
    alignment: usize,
    page_size: usize,
    reservation_alignment: usize,
) -> Result<ExecutableReservationLayout, BackendPlanError> {
    validate_alignment(alignment)?;
    if page_size == 0 || !page_size.is_power_of_two() {
        return Err(code_install_error(format!(
            "executable-memory page size {} must be a non-zero power of two",
            page_size
        )));
    }
    if reservation_alignment == 0 || !reservation_alignment.is_power_of_two() {
        return Err(code_install_error(format!(
            "executable-memory reservation alignment {} must be a non-zero power of two",
            reservation_alignment
        )));
    }
    if reservation_alignment < page_size || reservation_alignment % page_size != 0 {
        return Err(code_install_error(format!(
            "executable-memory reservation alignment {} must be a page-aligned multiple of page size {}",
            reservation_alignment, page_size
        )));
    }
    if alignment > page_size && alignment % page_size != 0 {
        return Err(code_install_error(format!(
            "machine-code section alignment {} is not page-aligned for executable-memory pages of size {}",
            alignment, page_size
        )));
    }

    let mapped_len = round_up(section_len, page_size)?;
    let reservation_len = if alignment > reservation_alignment {
        mapped_len
            .checked_add(alignment - reservation_alignment)
            .ok_or_else(|| {
                code_install_error(format!(
                    "machine-code reservation length overflowed for section size {} and alignment {}",
                    section_len, alignment
                ))
            })?
    } else {
        mapped_len
    };
    Ok(ExecutableReservationLayout {
        mapped_len,
        reservation_len,
    })
}

#[cfg(windows)]
fn windows_executable_memory_granularity() -> Result<(usize, usize), BackendPlanError> {
    let mut system = MaybeUninit::<WindowsSystemInfo>::uninit();
    unsafe {
        // SAFETY: Windows initializes the whole `SYSTEM_INFO` output struct.
        GetSystemInfo(system.as_mut_ptr());
    }
    let system = unsafe { system.assume_init() };
    let page_size = usize::try_from(system.dw_page_size).map_err(|_| {
        code_install_error(format!(
            "reported executable-memory page size {} does not fit in usize",
            system.dw_page_size
        ))
    })?;
    let reservation_granularity =
        usize::try_from(system.dw_allocation_granularity).map_err(|_| {
            code_install_error(format!(
                "reported executable-memory reservation granularity {} does not fit in usize",
                system.dw_allocation_granularity
            ))
        })?;
    if page_size == 0 {
        return Err(code_install_error(
            "reported executable-memory page size must be non-zero",
        ));
    }
    if reservation_granularity == 0 {
        return Err(code_install_error(
            "reported executable-memory reservation granularity must be non-zero",
        ));
    }
    Ok((page_size, reservation_granularity))
}

fn round_up(value: usize, alignment: usize) -> Result<usize, BackendPlanError> {
    let remainder = value % alignment;
    if remainder == 0 {
        return Ok(value);
    }
    value
        .checked_add(alignment - remainder)
        .ok_or_else(|| code_install_error("alignment rounding overflowed the address space"))
}

#[cfg(all(
    unix,
    target_vendor = "apple",
    any(target_arch = "aarch64", target_arch = "arm")
))]
unsafe extern "C" {
    fn sys_icache_invalidate(start: *const core::ffi::c_void, len: usize);
}

#[cfg(all(
    unix,
    not(target_vendor = "apple"),
    any(target_arch = "aarch64", target_arch = "arm")
))]
unsafe extern "C" {
    fn __clear_cache(start: *mut libc::c_char, end: *mut libc::c_char);
}

#[cfg(windows)]
const MEM_COMMIT: u32 = 0x1000;
#[cfg(windows)]
const MEM_RESERVE: u32 = 0x2000;
#[cfg(windows)]
const MEM_RELEASE: u32 = 0x8000;
#[cfg(windows)]
const PAGE_NOACCESS: u32 = 0x01;
#[cfg(windows)]
const PAGE_READWRITE: u32 = 0x04;
#[cfg(windows)]
const PAGE_EXECUTE_READ: u32 = 0x20;

#[cfg(windows)]
#[repr(C)]
struct WindowsSystemInfo {
    dw_oem_id: u32,
    dw_page_size: u32,
    lp_minimum_application_address: *mut c_void,
    lp_maximum_application_address: *mut c_void,
    dw_active_processor_mask: usize,
    dw_number_of_processors: u32,
    dw_processor_type: u32,
    dw_allocation_granularity: u32,
    w_processor_level: u16,
    w_processor_revision: u16,
}

#[cfg(windows)]
unsafe extern "system" {
    fn FlushInstructionCache(process: *mut c_void, base_address: *const c_void, size: usize)
    -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetSystemInfo(system_info: *mut WindowsSystemInfo);
    fn VirtualAlloc(
        address: *mut c_void,
        size: usize,
        allocation_type: u32,
        protect: u32,
    ) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32;
    fn VirtualProtect(
        address: *mut c_void,
        size: usize,
        new_protect: u32,
        old_protect: *mut u32,
    ) -> i32;
}

#[cfg(test)]
mod tests {
    use super::{
        RuntimeSymbolTarget, builtin_runtime_symbol_address, executable_reservation_layout,
    };
    use crate::compiler::backend_plan::HostEntryEntrypoint;
    use crate::runtime::gc::pause_telemetry::GeneratedSafepointPollKind;
    use crate::runtime::call_dispatch::{
        indirect_host_entry_adapter_entry_address,
        jit_entry_direct_host_entry_adapter_entry_address,
        managed_direct_host_entry_adapter_entry_address,
    };
    use crate::runtime::gc::write_barrier::generated_safepoint_poll_entry_address;

    #[test]
    fn executable_reservation_layout_uses_page_rounded_mapping_without_extra_slack() {
        let layout =
            executable_reservation_layout(6_000, 64, 4_096, 4_096).expect("layout should validate");
        assert_eq!(layout.mapped_len, 8_192);
        assert_eq!(layout.reservation_len, 8_192);
    }

    #[test]
    fn executable_reservation_layout_adds_windows_alignment_slack_above_reservation_granularity() {
        let layout = executable_reservation_layout(7_000, 131_072, 4_096, 65_536)
            .expect("layout should validate");
        assert_eq!(layout.mapped_len, 8_192);
        assert_eq!(layout.reservation_len, 73_728);
    }

    #[test]
    fn executable_reservation_layout_rejects_non_page_multiple_reservation_alignment() {
        let error = executable_reservation_layout(1, 16, 4_096, 2_048)
            .expect_err("reservation alignment must remain page aligned");
        assert!(error.to_string().contains(
            "executable-memory reservation alignment 2048 must be a page-aligned multiple of page size 4096"
        ));
    }

    #[test]
    fn builtin_runtime_symbol_address_routes_host_entry_symbols_to_runtime_adapters() {
        assert_eq!(
            builtin_runtime_symbol_address(RuntimeSymbolTarget::HostEntry {
                entrypoint: HostEntryEntrypoint::InvokeForeignCallbackManagedDirect,
                direct_target: Some(77),
                argument_count: 2,
            }),
            managed_direct_host_entry_adapter_entry_address(2)
        );
        assert_eq!(
            builtin_runtime_symbol_address(RuntimeSymbolTarget::HostEntry {
                entrypoint: HostEntryEntrypoint::InvokeForeignCallbackJitEntryDirect,
                direct_target: Some(88),
                argument_count: 1,
            }),
            jit_entry_direct_host_entry_adapter_entry_address(1)
        );
        assert_eq!(
            builtin_runtime_symbol_address(RuntimeSymbolTarget::HostEntry {
                entrypoint: HostEntryEntrypoint::InvokeForeignCallbackManagedIndirect,
                direct_target: None,
                argument_count: 3,
            }),
            indirect_host_entry_adapter_entry_address(3)
        );
    }

    #[test]
    fn builtin_runtime_symbol_address_routes_safepoint_polls_to_runtime_trampolines() {
        assert_eq!(
            builtin_runtime_symbol_address(RuntimeSymbolTarget::SafepointPoll(
                GeneratedSafepointPollKind::AllocationSlowPath,
            )),
            Some(generated_safepoint_poll_entry_address(
                GeneratedSafepointPollKind::AllocationSlowPath,
            ))
        );
        assert_eq!(
            builtin_runtime_symbol_address(RuntimeSymbolTarget::SafepointPoll(
                GeneratedSafepointPollKind::Explicit,
            )),
            Some(generated_safepoint_poll_entry_address(
                GeneratedSafepointPollKind::Explicit,
            ))
        );
    }
}
