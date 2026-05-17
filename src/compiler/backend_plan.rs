use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use crate::runtime::gc::aot_stack_map_registry::{
    AotImageBuilder, AotImageEmitter, AotImageRegistry, CodeDebugRecord, EmittedAotImage,
    FunctionSpec, ImageSpec, OwnedPublishedAotImage, RootSpec, SafepointSpec, StackMapError,
    StackMapLocationKind, StackMapRootKind, UnwindRecord,
};
use crate::runtime::gc::handle_scope::{HandleScopeFlags, NativeFrameKind};
use crate::runtime::host_wait::{HostWaitKind, HostWaitSite};

use super::debug_info::{MirDebugRecordDerivation, derive_debug_record_from_mir};
use super::ir::{
    AllocationBehavior, AllocationFamily, BarrierPlacement, BlockId, CallAbi, CallTarget,
    CallableMetadataId, ExceptionBehavior, GuardFailureAction, HeapEdgeKind, LirCall,
    LirFunction, LirInstruction, LirValueGcKind, LoweringOrigin, MemoryLocation,
    RuntimeHelperId, SafepointId, ValueId, ValueRefinement, collect_lir_value_gc_kinds,
};
use super::verifier::{IrVerificationError, verify_lir_function};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendPlanError {
    Ir(IrVerificationError),
    StackMap(StackMapError),
    InvalidLayout(String),
    Backend(String),
    CodeInstall(String),
    CodeCache(String),
    CodeRegistry(String),
}

impl fmt::Display for BackendPlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ir(error) => write!(formatter, "{error}"),
            Self::StackMap(error) => write!(formatter, "{error}"),
            Self::InvalidLayout(message)
            | Self::Backend(message)
            | Self::CodeInstall(message)
            | Self::CodeCache(message)
            | Self::CodeRegistry(message) => formatter.write_str(message),
        }
    }
}

impl Error for BackendPlanError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Ir(error) => Some(error),
            Self::StackMap(error) => Some(error),
            Self::InvalidLayout(_)
            | Self::Backend(_)
            | Self::CodeInstall(_)
            | Self::CodeCache(_)
            | Self::CodeRegistry(_) => None,
        }
    }
}

impl From<IrVerificationError> for BackendPlanError {
    fn from(error: IrVerificationError) -> Self {
        Self::Ir(error)
    }
}

impl From<StackMapError> for BackendPlanError {
    fn from(error: StackMapError) -> Self {
        Self::StackMap(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeHelperEntrypoint {
    InvokeRuntimeHelper,
    InvokeNoSafepointRuntimeHelper,
}

impl RuntimeHelperEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        match self {
            Self::InvokeRuntimeHelper => "ts4::runtime::gc::handle_scope::invoke_runtime_helper",
            Self::InvokeNoSafepointRuntimeHelper => {
                "ts4::runtime::gc::handle_scope::invoke_no_safepoint_runtime_helper"
            }
        }
    }

    pub const fn requires_handle_scope(self) -> bool {
        matches!(self, Self::InvokeRuntimeHelper)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeHelperCallPlan {
    pub origin: LoweringOrigin,
    pub helper_id: RuntimeHelperId,
    pub entrypoint: RuntimeHelperEntrypoint,
    pub frame_kind: Option<NativeFrameKind>,
    pub scope_flags: HandleScopeFlags,
    pub safepoint: Option<SafepointId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeHelperEntrypointArgument {
    RuntimeThreadState,
    HelperId(RuntimeHelperId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeHelperBodyArgument {
    RuntimeThreadState,
    Value(ValueId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredRuntimeHelperCall {
    pub origin: LoweringOrigin,
    pub helper_id: RuntimeHelperId,
    pub entrypoint: RuntimeHelperEntrypoint,
    pub frame_kind: Option<NativeFrameKind>,
    pub scope_flags: HandleScopeFlags,
    pub body_arguments: Vec<RuntimeHelperBodyArgument>,
    pub result: Option<ValueId>,
    pub exception: ExceptionBehavior,
    pub allocation: AllocationBehavior,
    pub safepoint: Option<SafepointId>,
}

impl LoweredRuntimeHelperCall {
    pub const fn entry_helper_symbol(&self) -> &'static str {
        self.entrypoint.rust_symbol()
    }

    pub const fn entry_helper_arguments(&self) -> [RuntimeHelperEntrypointArgument; 2] {
        [
            RuntimeHelperEntrypointArgument::RuntimeThreadState,
            RuntimeHelperEntrypointArgument::HelperId(self.helper_id),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsCallEntrypoint {
    ManagedDirect,
    ManagedIndirect,
    JitEntryDirect,
    JitEntryIndirect,
    JitCallbackDirect,
    JitCallbackIndirect,
}

impl JsCallEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        match self {
            Self::ManagedDirect => "ts4::runtime::call_dispatch::invoke_managed_direct",
            Self::ManagedIndirect => "ts4::runtime::call_dispatch::invoke_managed_indirect",
            Self::JitEntryDirect => "ts4::runtime::call_dispatch::invoke_jit_entry_direct",
            Self::JitEntryIndirect => "ts4::runtime::call_dispatch::invoke_jit_entry_indirect",
            Self::JitCallbackDirect => "ts4::runtime::call_dispatch::invoke_jit_callback_direct",
            Self::JitCallbackIndirect => {
                "ts4::runtime::call_dispatch::invoke_jit_callback_indirect"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsCallTarget {
    ManagedFunction(u32),
    JitFragment(u32),
    Indirect(ValueId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsCallPlan {
    pub origin: LoweringOrigin,
    pub abi: CallAbi,
    pub entrypoint: JsCallEntrypoint,
    pub target: JsCallTarget,
    pub safepoint: SafepointId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredJsCall {
    pub origin: LoweringOrigin,
    pub abi: CallAbi,
    pub entrypoint: JsCallEntrypoint,
    pub target: JsCallTarget,
    pub arguments: Vec<ValueId>,
    pub result: Option<ValueId>,
    pub exception: ExceptionBehavior,
    pub allocation: AllocationBehavior,
    pub safepoint: SafepointId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForeignCallEntrypoint {
    Direct,
    Indirect,
}

impl ForeignCallEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        match self {
            Self::Direct => "ts4::runtime::call_dispatch::invoke_foreign_direct",
            Self::Indirect => "ts4::runtime::call_dispatch::invoke_foreign_indirect",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForeignCallTarget {
    ForeignFunction(u32),
    Indirect(ValueId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignCallPlan {
    pub origin: LoweringOrigin,
    pub entrypoint: ForeignCallEntrypoint,
    pub target: ForeignCallTarget,
    pub host_wait: Option<HostWaitSite>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredForeignCall {
    pub origin: LoweringOrigin,
    pub entrypoint: ForeignCallEntrypoint,
    pub target: ForeignCallTarget,
    pub arguments: Vec<ValueId>,
    pub result: Option<ValueId>,
    pub host_wait: Option<HostWaitSite>,
    pub exception: ExceptionBehavior,
    pub allocation: AllocationBehavior,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEntryEntrypoint {
    InvokeForeignCallbackManagedDirect,
    InvokeForeignCallbackManagedIndirect,
    InvokeForeignCallbackJitEntryDirect,
    InvokeForeignCallbackJitEntryIndirect,
}

impl HostEntryEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        "ts4::runtime::gc::handle_scope::invoke_foreign_callback"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEntryAdapterSpec {
    pub helper_id: RuntimeHelperId,
    pub abi: CallAbi,
    pub target: CallTarget,
    pub args: Vec<ValueId>,
    pub result: Option<ValueId>,
    pub host_wait: Option<HostWaitSite>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEntryAdapterPlan {
    pub helper_id: RuntimeHelperId,
    pub entrypoint: HostEntryEntrypoint,
    pub frame_kind: NativeFrameKind,
    pub scope_flags: HandleScopeFlags,
    pub target: JsCallTarget,
    pub host_wait: Option<HostWaitSite>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredHostEntryAdapter {
    pub helper_id: RuntimeHelperId,
    pub entrypoint: HostEntryEntrypoint,
    pub frame_kind: NativeFrameKind,
    pub scope_flags: HandleScopeFlags,
    pub target: JsCallTarget,
    pub arguments: Vec<ValueId>,
    pub result: Option<ValueId>,
    pub host_wait: Option<HostWaitSite>,
}

impl LoweredHostEntryAdapter {
    pub const fn entry_helper_symbol(&self) -> &'static str {
        self.entrypoint.rust_symbol()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosureInitEntrypoint {
    InitializeOrdinaryClosure,
}

impl ClosureInitEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        match self {
            Self::InitializeOrdinaryClosure => {
                "ts4::runtime::callable::initialize_ordinary_closure"
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosureInitPlan {
    pub origin: LoweringOrigin,
    pub entrypoint: ClosureInitEntrypoint,
    pub closure: ValueId,
    pub metadata: CallableMetadataId,
    pub environment: Option<ValueId>,
    pub realm: ValueId,
    pub home_object: Option<ValueId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredClosureInit {
    pub origin: LoweringOrigin,
    pub entrypoint: ClosureInitEntrypoint,
    pub closure: ValueId,
    pub metadata: CallableMetadataId,
    pub environment: Option<ValueId>,
    pub realm: ValueId,
    pub home_object: Option<ValueId>,
}

impl LoweredClosureInit {
    pub const fn entry_helper_symbol(&self) -> &'static str {
        self.entrypoint.rust_symbol()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteBarrierEntrypoint {
    InvokeSatbPreWriteSlowPath,
    InvokeRememberedSetSlowPath,
}

impl WriteBarrierEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        match self {
            Self::InvokeSatbPreWriteSlowPath => {
                "ts4::runtime::gc::write_barrier::invoke_satb_pre_write_slow_path"
            }
            Self::InvokeRememberedSetSlowPath => {
                "ts4::runtime::gc::write_barrier::invoke_remembered_set_slow_path"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SatbPreWriteFastPath {
    pub skip_unless_major_marking: bool,
    pub skip_unless_heap_reference: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RememberedSetFastPath {
    pub compute_card_index_from_slot: bool,
    pub skip_unless_heap_reference: bool,
    pub skip_unless_young_target: bool,
    pub skip_if_card_already_dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoweredWriteBarrierKind {
    SatbPreWrite {
        previous_value: ValueId,
        fast_path: SatbPreWriteFastPath,
        slow_path: WriteBarrierEntrypoint,
    },
    RememberedSetPostWrite {
        new_value: ValueId,
        fast_path: RememberedSetFastPath,
        slow_path: WriteBarrierEntrypoint,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoweredWriteBarrier {
    pub origin: LoweringOrigin,
    pub placement: BarrierPlacement,
    pub base: ValueId,
    pub location: MemoryLocation,
    pub edge_kind: HeapEdgeKind,
    pub kind: LoweredWriteBarrierKind,
}

impl LoweredWriteBarrier {
    pub const fn slow_path_symbol(&self) -> &'static str {
        match self.kind {
            LoweredWriteBarrierKind::SatbPreWrite { slow_path, .. }
            | LoweredWriteBarrierKind::RememberedSetPostWrite { slow_path, .. } => {
                slow_path.rust_symbol()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardSlowPathEntrypoint {
    InvokeNonNullGuardSlowPath,
    InvokeHeapObjectGuardSlowPath,
    InvokeObjectFamilyGuardSlowPath,
    InvokeBoundsCheckGuardSlowPath,
}

impl GuardSlowPathEntrypoint {
    pub const fn rust_symbol(self) -> &'static str {
        match self {
            Self::InvokeNonNullGuardSlowPath => {
                "ts4::runtime::guards::invoke_non_null_guard_slow_path"
            }
            Self::InvokeHeapObjectGuardSlowPath => {
                "ts4::runtime::guards::invoke_heap_object_guard_slow_path"
            }
            Self::InvokeObjectFamilyGuardSlowPath => {
                "ts4::runtime::guards::invoke_object_family_guard_slow_path"
            }
            Self::InvokeBoundsCheckGuardSlowPath => {
                "ts4::runtime::guards::invoke_bounds_check_guard_slow_path"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoweredRefinementGuard {
    pub origin: LoweringOrigin,
    pub result: ValueId,
    pub value: ValueId,
    pub refinement: ValueRefinement,
    pub failure: GuardSlowPathEntrypoint,
}

impl LoweredRefinementGuard {
    pub const fn slow_path_symbol(&self) -> &'static str {
        self.failure.rust_symbol()
    }

    pub const fn object_family(&self) -> Option<AllocationFamily> {
        match self.refinement {
            ValueRefinement::ObjectFamily(family) => Some(family),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoweredBoundsCheckGuard {
    pub origin: LoweringOrigin,
    pub result: ValueId,
    pub index: ValueId,
    pub length: ValueId,
    pub failure: GuardSlowPathEntrypoint,
}

impl LoweredBoundsCheckGuard {
    pub const fn slow_path_symbol(&self) -> &'static str {
        self.failure.rust_symbol()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackMapRootBinding {
    pub value: ValueId,
    pub location_kind: StackMapLocationKind,
    pub root_kind: StackMapRootKind,
    pub register_id: u16,
    pub offset_or_index: i32,
    pub flags: u32,
}

impl StackMapRootBinding {
    fn into_root_spec(self) -> RootSpec {
        RootSpec {
            location_kind: self.location_kind,
            root_kind: self.root_kind,
            register_id: self.register_id,
            offset_or_index: self.offset_or_index,
            flags: self.flags,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackMapValueLocation {
    pub value: ValueId,
    pub location_kind: StackMapLocationKind,
    pub root_kind_override: Option<StackMapRootKind>,
    pub register_id: u16,
    pub offset_or_index: i32,
    pub flags: u32,
}

impl StackMapValueLocation {
    fn into_root_binding(self, root_kind: StackMapRootKind) -> StackMapRootBinding {
        StackMapRootBinding {
            value: self.value,
            location_kind: self.location_kind,
            root_kind,
            register_id: self.register_id,
            offset_or_index: self.offset_or_index,
            flags: self.flags,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AotSafepointLayoutSeed {
    pub id: SafepointId,
    pub code_offset: u32,
    pub frame_size: u32,
    pub values: Vec<StackMapValueLocation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AotSafepointLayout {
    pub id: SafepointId,
    pub code_offset: u32,
    pub frame_size: u32,
    pub roots: Vec<StackMapRootBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AotFunctionLayoutSeed {
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub unwind_record_id: u32,
    pub unwind: UnwindRecord,
    pub debug_record: CodeDebugRecord,
    pub safepoints: Vec<AotSafepointLayoutSeed>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AotFunctionLayout {
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub unwind_record_id: u32,
    pub unwind: UnwindRecord,
    pub debug_record: CodeDebugRecord,
    pub safepoints: Vec<AotSafepointLayout>,
}

#[derive(Clone, Copy)]
pub struct AotImageFunction<'a> {
    pub function: &'a LirFunction,
    pub layout: &'a AotFunctionLayout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedAotImage {
    spec: ImageSpec,
    normalized: OwnedPublishedAotImage,
    emitted: EmittedAotImage,
}

impl PreparedAotImage {
    pub fn spec(&self) -> &ImageSpec {
        &self.spec
    }

    pub fn normalized(&self) -> &OwnedPublishedAotImage {
        &self.normalized
    }

    pub fn emitted(&self) -> &EmittedAotImage {
        &self.emitted
    }

    pub fn into_emitted(self) -> EmittedAotImage {
        self.emitted
    }

    pub fn publish(
        &self,
        registry: &AotImageRegistry,
    ) -> Result<Arc<OwnedPublishedAotImage>, BackendPlanError> {
        Ok(registry.publish_owned(self.normalized.clone())?)
    }
}

fn default_root_kind(value_kind: LirValueGcKind) -> Option<StackMapRootKind> {
    match value_kind {
        LirValueGcKind::NonRoot => None,
        LirValueGcKind::TaggedValue => Some(StackMapRootKind::TaggedValue),
        LirValueGcKind::HeapObject => Some(StackMapRootKind::HeapObject),
        LirValueGcKind::EnvironmentObject => Some(StackMapRootKind::EnvironmentObject),
    }
}

fn supports_root_kind(value_kind: LirValueGcKind, root_kind: StackMapRootKind) -> bool {
    match value_kind {
        LirValueGcKind::NonRoot => false,
        LirValueGcKind::TaggedValue => matches!(
            root_kind,
            StackMapRootKind::TaggedValue | StackMapRootKind::FrameHandleValue
        ),
        LirValueGcKind::HeapObject => matches!(root_kind, StackMapRootKind::HeapObject),
        LirValueGcKind::EnvironmentObject => {
            matches!(root_kind, StackMapRootKind::EnvironmentObject)
        }
    }
}

pub fn derive_aot_function_layout(
    function: &LirFunction,
    seed: &AotFunctionLayoutSeed,
) -> Result<AotFunctionLayout, BackendPlanError> {
    verify_lir_function(function)?;
    if seed.unwind.unwind_record_id != seed.unwind_record_id {
        return Err(BackendPlanError::InvalidLayout(format!(
            "function {} seed unwind record {} does not match declared unwind_record_id {}",
            function.name, seed.unwind.unwind_record_id, seed.unwind_record_id
        )));
    }

    let lir_safepoints = collect_lir_safepoints(function)?;
    let value_classes = collect_lir_value_gc_kinds(function);
    let live_roots = collect_live_roots_by_safepoint(function, &value_classes);
    let mut matched_safepoints = BTreeSet::new();
    let mut safepoints = Vec::with_capacity(seed.safepoints.len());

    for safepoint in &seed.safepoints {
        if !matched_safepoints.insert(safepoint.id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} seed defines safepoint {} more than once",
                function.name,
                safepoint.id.raw()
            )));
        }
        if !lir_safepoints.contains_key(&safepoint.id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} seed references unknown safepoint {}",
                function.name,
                safepoint.id.raw()
            )));
        }
        safepoints.push(AotSafepointLayout {
            id: safepoint.id,
            code_offset: safepoint.code_offset,
            frame_size: safepoint.frame_size,
            roots: derive_safepoint_root_bindings(
                &function.name,
                safepoint,
                live_roots.get(&safepoint.id),
                &value_classes,
            )?,
        });
    }

    let missing = lir_safepoints
        .keys()
        .filter(|id| !matched_safepoints.contains(id))
        .map(|id| id.raw().to_string())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(BackendPlanError::InvalidLayout(format!(
            "function {} seed is missing safepoints for ids {}",
            function.name,
            missing.join(", ")
        )));
    }

    Ok(AotFunctionLayout {
        function_id: seed.function_id,
        begin_offset: seed.begin_offset,
        end_offset: seed.end_offset,
        unwind_record_id: seed.unwind_record_id,
        unwind: seed.unwind.clone(),
        debug_record: seed.debug_record.clone(),
        safepoints,
    })
}

pub fn plan_runtime_helper_calls(
    function: &LirFunction,
) -> Result<Vec<RuntimeHelperCallPlan>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut plans = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::Call(call) = instruction else {
                continue;
            };
            let Some(plan) = describe_runtime_helper_call(call) else {
                continue;
            };
            plans.push(plan);
        }
    }

    Ok(plans)
}

pub fn lower_runtime_helper_calls(
    function: &LirFunction,
) -> Result<Vec<LoweredRuntimeHelperCall>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut lowered_calls = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::Call(call) = instruction else {
                continue;
            };
            let Some(plan) = describe_runtime_helper_call(call) else {
                continue;
            };

            let mut body_arguments = Vec::with_capacity(call.args.len() + 1);
            body_arguments.push(RuntimeHelperBodyArgument::RuntimeThreadState);
            body_arguments.extend(
                call.args
                    .iter()
                    .copied()
                    .map(RuntimeHelperBodyArgument::Value),
            );

            lowered_calls.push(LoweredRuntimeHelperCall {
                origin: plan.origin,
                helper_id: plan.helper_id,
                entrypoint: plan.entrypoint,
                frame_kind: plan.frame_kind,
                scope_flags: plan.scope_flags,
                body_arguments,
                result: call.result,
                exception: call.exception,
                allocation: call.allocation,
                safepoint: plan.safepoint,
            });
        }
    }

    Ok(lowered_calls)
}

pub fn plan_js_calls(function: &LirFunction) -> Result<Vec<JsCallPlan>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut plans = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::Call(call) = instruction else {
                continue;
            };
            let Some(plan) = describe_js_call(call) else {
                continue;
            };
            plans.push(plan);
        }
    }

    Ok(plans)
}

pub fn lower_js_calls(function: &LirFunction) -> Result<Vec<LoweredJsCall>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut lowered_calls = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::Call(call) = instruction else {
                continue;
            };
            let Some(plan) = describe_js_call(call) else {
                continue;
            };

            lowered_calls.push(LoweredJsCall {
                origin: plan.origin,
                abi: plan.abi,
                entrypoint: plan.entrypoint,
                target: plan.target,
                arguments: call.args.clone(),
                result: call.result,
                exception: call.exception,
                allocation: call.allocation,
                safepoint: plan.safepoint,
            });
        }
    }

    Ok(lowered_calls)
}

pub fn plan_foreign_calls(
    function: &LirFunction,
) -> Result<Vec<ForeignCallPlan>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut plans = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::Call(call) = instruction else {
                continue;
            };
            let Some(plan) = describe_foreign_call(call) else {
                continue;
            };
            plans.push(plan);
        }
    }

    Ok(plans)
}

pub fn lower_foreign_calls(
    function: &LirFunction,
) -> Result<Vec<LoweredForeignCall>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut lowered_calls = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::Call(call) = instruction else {
                continue;
            };
            let Some(plan) = describe_foreign_call(call) else {
                continue;
            };

            lowered_calls.push(LoweredForeignCall {
                origin: plan.origin,
                entrypoint: plan.entrypoint,
                target: plan.target,
                arguments: call.args.clone(),
                result: call.result,
                host_wait: plan.host_wait,
                exception: call.exception,
                allocation: call.allocation,
            });
        }
    }

    Ok(lowered_calls)
}

pub fn plan_host_entry_adapter(
    spec: &HostEntryAdapterSpec,
) -> Result<HostEntryAdapterPlan, BackendPlanError> {
    let (entrypoint, target) = match (spec.abi, &spec.target) {
        (CallAbi::Managed, CallTarget::ManagedFunction(function_id)) => (
            HostEntryEntrypoint::InvokeForeignCallbackManagedDirect,
            JsCallTarget::ManagedFunction(*function_id),
        ),
        (CallAbi::Managed, CallTarget::Indirect(callee)) => (
            HostEntryEntrypoint::InvokeForeignCallbackManagedIndirect,
            JsCallTarget::Indirect(*callee),
        ),
        (CallAbi::JitEntry, CallTarget::JitFragment(fragment_id)) => (
            HostEntryEntrypoint::InvokeForeignCallbackJitEntryDirect,
            JsCallTarget::JitFragment(*fragment_id),
        ),
        (CallAbi::JitEntry, CallTarget::Indirect(callee)) => (
            HostEntryEntrypoint::InvokeForeignCallbackJitEntryIndirect,
            JsCallTarget::Indirect(*callee),
        ),
        _ => {
            return Err(BackendPlanError::InvalidLayout(format!(
                "host-entry adapter helper {} requires a Managed or JitEntry target pair",
                spec.helper_id.raw()
            )));
        }
    };

    Ok(HostEntryAdapterPlan {
        helper_id: spec.helper_id,
        entrypoint,
        frame_kind: NativeFrameKind::ForeignCallback,
        scope_flags: HandleScopeFlags::FOREIGN_ENTRY,
        target,
        host_wait: normalize_host_entry_wait(spec)?,
    })
}

pub fn lower_host_entry_adapter(
    spec: &HostEntryAdapterSpec,
) -> Result<LoweredHostEntryAdapter, BackendPlanError> {
    let plan = plan_host_entry_adapter(spec)?;
    Ok(LoweredHostEntryAdapter {
        helper_id: plan.helper_id,
        entrypoint: plan.entrypoint,
        frame_kind: plan.frame_kind,
        scope_flags: plan.scope_flags,
        target: plan.target,
        arguments: spec.args.clone(),
        result: spec.result,
        host_wait: plan.host_wait,
    })
}

pub fn plan_closure_inits(
    function: &LirFunction,
) -> Result<Vec<ClosureInitPlan>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut plans = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::InitializeClosure {
                origin,
                closure,
                metadata,
                environment,
                realm,
                home_object,
            } = instruction
            else {
                continue;
            };
            plans.push(ClosureInitPlan {
                origin: *origin,
                entrypoint: ClosureInitEntrypoint::InitializeOrdinaryClosure,
                closure: *closure,
                metadata: *metadata,
                environment: *environment,
                realm: *realm,
                home_object: *home_object,
            });
        }
    }

    Ok(plans)
}

pub fn lower_closure_inits(
    function: &LirFunction,
) -> Result<Vec<LoweredClosureInit>, BackendPlanError> {
    Ok(plan_closure_inits(function)?
        .into_iter()
        .map(|plan| LoweredClosureInit {
            origin: plan.origin,
            entrypoint: plan.entrypoint,
            closure: plan.closure,
            metadata: plan.metadata,
            environment: plan.environment,
            realm: plan.realm,
            home_object: plan.home_object,
        })
        .collect())
}

pub fn lower_write_barriers(
    function: &LirFunction,
) -> Result<Vec<LoweredWriteBarrier>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut lowered = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::WriteBarrier {
                origin,
                placement,
                base,
                location,
                value,
                edge_kind,
            } = instruction
            else {
                continue;
            };

            let kind = match placement {
                BarrierPlacement::Pre => LoweredWriteBarrierKind::SatbPreWrite {
                    previous_value: *value,
                    fast_path: SatbPreWriteFastPath {
                        skip_unless_major_marking: true,
                        skip_unless_heap_reference: true,
                    },
                    slow_path: WriteBarrierEntrypoint::InvokeSatbPreWriteSlowPath,
                },
                BarrierPlacement::Post => LoweredWriteBarrierKind::RememberedSetPostWrite {
                    new_value: *value,
                    fast_path: RememberedSetFastPath {
                        compute_card_index_from_slot: true,
                        skip_unless_heap_reference: true,
                        skip_unless_young_target: true,
                        skip_if_card_already_dirty: true,
                    },
                    slow_path: WriteBarrierEntrypoint::InvokeRememberedSetSlowPath,
                },
            };

            lowered.push(LoweredWriteBarrier {
                origin: *origin,
                placement: *placement,
                base: *base,
                location: *location,
                edge_kind: *edge_kind,
                kind,
            });
        }
    }

    Ok(lowered)
}

pub fn lower_refinement_guards(
    function: &LirFunction,
) -> Result<Vec<LoweredRefinementGuard>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut lowered = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::GuardRefinement {
                origin,
                result,
                value,
                refinement,
                failure,
            } = instruction
            else {
                continue;
            };

            let slow_path = match (*failure, *refinement) {
                (GuardFailureAction::SideExitSlowPath, ValueRefinement::NonNull) => {
                    GuardSlowPathEntrypoint::InvokeNonNullGuardSlowPath
                }
                (GuardFailureAction::SideExitSlowPath, ValueRefinement::HeapObject) => {
                    GuardSlowPathEntrypoint::InvokeHeapObjectGuardSlowPath
                }
                (GuardFailureAction::SideExitSlowPath, ValueRefinement::ObjectFamily(_)) => {
                    GuardSlowPathEntrypoint::InvokeObjectFamilyGuardSlowPath
                }
            };

            lowered.push(LoweredRefinementGuard {
                origin: *origin,
                result: *result,
                value: *value,
                refinement: *refinement,
                failure: slow_path,
            });
        }
    }

    Ok(lowered)
}

pub fn lower_bounds_check_guards(
    function: &LirFunction,
) -> Result<Vec<LoweredBoundsCheckGuard>, BackendPlanError> {
    verify_lir_function(function)?;

    let mut lowered = Vec::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let LirInstruction::GuardBoundsCheck {
                origin,
                result,
                index,
                length,
                failure,
            } = instruction
            else {
                continue;
            };

            let slow_path = match *failure {
                GuardFailureAction::SideExitSlowPath => {
                    GuardSlowPathEntrypoint::InvokeBoundsCheckGuardSlowPath
                }
            };

            lowered.push(LoweredBoundsCheckGuard {
                origin: *origin,
                result: *result,
                index: *index,
                length: *length,
                failure: slow_path,
            });
        }
    }

    Ok(lowered)
}

pub fn build_aot_function_spec(
    function: &LirFunction,
    layout: &AotFunctionLayout,
) -> Result<FunctionSpec, BackendPlanError> {
    verify_lir_function(function)?;
    if layout.unwind.unwind_record_id != layout.unwind_record_id {
        return Err(BackendPlanError::InvalidLayout(format!(
            "function {} layout unwind record {} does not match declared unwind_record_id {}",
            function.name, layout.unwind.unwind_record_id, layout.unwind_record_id
        )));
    }

    let lir_safepoints = collect_lir_safepoints(function)?;
    let defined_values = collect_defined_values(function);
    let mut matched_safepoints = BTreeSet::new();
    let mut safepoints = Vec::with_capacity(layout.safepoints.len());

    for safepoint in &layout.safepoints {
        if !matched_safepoints.insert(safepoint.id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} layout defines safepoint {} more than once",
                function.name,
                safepoint.id.raw()
            )));
        }

        if !lir_safepoints.contains_key(&safepoint.id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} layout references unknown safepoint {}",
                function.name,
                safepoint.id.raw()
            )));
        }

        for root in &safepoint.roots {
            if !defined_values.contains(&root.value) {
                return Err(BackendPlanError::InvalidLayout(format!(
                    "function {} safepoint {} references undefined root value {}",
                    function.name,
                    safepoint.id.raw(),
                    root.value.raw()
                )));
            }
        }

        safepoints.push(SafepointSpec {
            safepoint_id: safepoint.id.raw(),
            frame_size: safepoint.frame_size,
            code_offset: safepoint.code_offset,
            roots: safepoint
                .roots
                .iter()
                .copied()
                .map(StackMapRootBinding::into_root_spec)
                .collect(),
        });
    }

    let missing = lir_safepoints
        .keys()
        .filter(|id| !matched_safepoints.contains(id))
        .map(|id| id.raw().to_string())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(BackendPlanError::InvalidLayout(format!(
            "function {} layout is missing safepoints for ids {}",
            function.name,
            missing.join(", ")
        )));
    }

    Ok(FunctionSpec {
        function_id: layout.function_id,
        begin_offset: layout.begin_offset,
        end_offset: layout.end_offset,
        unwind_record_id: layout.unwind_record_id,
        safepoints,
    })
}

pub fn build_aot_image_spec(
    image_id: u64,
    code_base: usize,
    functions: &[AotImageFunction<'_>],
) -> Result<ImageSpec, BackendPlanError> {
    if functions.is_empty() {
        return Err(BackendPlanError::InvalidLayout(
            "AOT image must contain at least one lowered function".to_string(),
        ));
    }

    let mut seen_function_ids = BTreeSet::new();
    let mut specs = Vec::with_capacity(functions.len());
    for function in functions {
        if !seen_function_ids.insert(function.layout.function_id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "image {} defines function id {} more than once",
                image_id, function.layout.function_id
            )));
        }
        specs.push(build_aot_function_spec(function.function, function.layout)?);
    }

    let image = ImageSpec {
        image_id,
        code_base,
        functions: specs,
    };
    AotImageBuilder::normalize(&image)?;
    Ok(image)
}

pub fn prepare_aot_image(
    image_id: u64,
    code_base: usize,
    functions: &[AotImageFunction<'_>],
) -> Result<PreparedAotImage, BackendPlanError> {
    prepare_aot_image_with_mir_debug(image_id, code_base, functions, &[], &[])
}

pub fn prepare_aot_image_with_mir_debug(
    image_id: u64,
    code_base: usize,
    functions: &[AotImageFunction<'_>],
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
) -> Result<PreparedAotImage, BackendPlanError> {
    let spec = build_aot_image_spec(image_id, code_base, functions)?;
    let mut normalized = AotImageBuilder::normalize(&spec)?;
    normalized.set_debug_records(collect_image_debug_records(
        functions,
        mir_debug_records,
        extra_known_records,
    )?)?;
    normalized.set_unwind_records(
        functions
            .iter()
            .map(|function| function.layout.unwind.clone())
            .collect(),
    )?;
    let emitted = AotImageEmitter::emit_image(&normalized)?;
    Ok(PreparedAotImage {
        spec,
        normalized,
        emitted,
    })
}

pub fn emit_aot_image(
    image_id: u64,
    code_base: usize,
    functions: &[AotImageFunction<'_>],
) -> Result<EmittedAotImage, BackendPlanError> {
    emit_aot_image_with_mir_debug(image_id, code_base, functions, &[], &[])
}

pub fn emit_aot_image_with_mir_debug(
    image_id: u64,
    code_base: usize,
    functions: &[AotImageFunction<'_>],
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
) -> Result<EmittedAotImage, BackendPlanError> {
    Ok(prepare_aot_image_with_mir_debug(
        image_id,
        code_base,
        functions,
        mir_debug_records,
        extra_known_records,
    )?
    .into_emitted())
}

fn collect_image_debug_records(
    functions: &[AotImageFunction<'_>],
    mir_debug_records: &[MirDebugRecordDerivation<'_>],
    extra_known_records: &[CodeDebugRecord],
) -> Result<Vec<CodeDebugRecord>, BackendPlanError> {
    let mut ordered_function_ids = Vec::with_capacity(functions.len());
    let mut seed_records = BTreeMap::new();
    let mut seen_debug_record_ids = BTreeSet::new();
    for function in functions {
        let function_id = function.layout.function_id;
        let seed = function.layout.debug_record.clone();
        if seed.function_id != function_id {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} debug record declares function id {} but layout uses {}",
                function.function.name, seed.function_id, function_id
            )));
        }
        if seed_records.insert(function_id, seed.clone()).is_some() {
            return Err(BackendPlanError::InvalidLayout(format!(
                "published image defines function {} more than once",
                function_id
            )));
        }
        if !seen_debug_record_ids.insert(seed.debug_record_id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "published image defines debug record {} more than once",
                seed.debug_record_id
            )));
        }
        ordered_function_ids.push(function_id);
    }

    let mut known_records = seed_records.values().cloned().collect::<Vec<_>>();
    for record in extra_known_records {
        if !seen_debug_record_ids.insert(record.debug_record_id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "known debug metadata defines debug record {} more than once",
                record.debug_record_id
            )));
        }
        if seed_records.contains_key(&record.function_id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "known debug metadata redefines published function {}",
                record.function_id
            )));
        }
        known_records.push(record.clone());
    }

    let mut derived_records = BTreeMap::new();
    let mut seen_derived_functions = BTreeSet::new();
    for derivation in mir_debug_records {
        if !seen_derived_functions.insert(derivation.function_id) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "MIR debug derivation defines function {} more than once",
                derivation.function_id
            )));
        }
        let seed = seed_records.get(&derivation.function_id).ok_or_else(|| {
            BackendPlanError::InvalidLayout(format!(
                "MIR debug derivation references unknown published function {}",
                derivation.function_id
            ))
        })?;
        let derived = derive_debug_record_from_mir(
            derivation.function,
            seed,
            &known_records,
            derivation.origin_offsets,
        )?;
        derived_records.insert(derivation.function_id, derived);
    }

    Ok(ordered_function_ids
        .into_iter()
        .map(|function_id| {
            derived_records
                .remove(&function_id)
                .or_else(|| seed_records.get(&function_id).cloned())
                .expect("published function ids should always carry debug metadata")
        })
        .collect())
}

fn collect_defined_values(function: &LirFunction) -> BTreeSet<ValueId> {
    function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(LirInstruction::result)
        .collect()
}

fn collect_live_roots_by_safepoint(
    function: &LirFunction,
    value_classes: &BTreeMap<ValueId, LirValueGcKind>,
) -> BTreeMap<SafepointId, BTreeSet<ValueId>> {
    let live_in = compute_live_in(function);
    let mut roots_by_safepoint = BTreeMap::new();

    for block in &function.blocks {
        let mut live_after = successor_live_in(block, &live_in);
        block.terminator.visit_operands(|value| {
            live_after.insert(value);
        });

        for instruction in block.instructions.iter().rev() {
            let mut live_roots = live_after.clone();
            if let Some(result) = instruction.result() {
                live_roots.remove(&result);
            }
            if matches!(
                instruction,
                LirInstruction::Await { .. } | LirInstruction::Yield { .. }
            ) {
                instruction.visit_operands(|value| {
                    live_roots.insert(value);
                });
            }

            if let Some(safepoint_id) = instruction_safepoint_id(instruction) {
                roots_by_safepoint.insert(
                    safepoint_id,
                    live_roots
                        .into_iter()
                        .filter(|value| {
                            value_classes
                                .get(value)
                                .and_then(|kind| default_root_kind(*kind))
                                .is_some()
                        })
                        .collect(),
                );
            }

            if let Some(result) = instruction.result() {
                live_after.remove(&result);
            }
            instruction.visit_operands(|value| {
                live_after.insert(value);
            });
        }
    }

    roots_by_safepoint
}

fn compute_live_in(function: &LirFunction) -> BTreeMap<BlockId, BTreeSet<ValueId>> {
    let mut live_in = function
        .blocks
        .iter()
        .map(|block| (block.id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();

    loop {
        let mut changed = false;
        for block in function.blocks.iter().rev() {
            let mut live = successor_live_in(block, &live_in);
            block.terminator.visit_operands(|value| {
                live.insert(value);
            });
            for instruction in block.instructions.iter().rev() {
                if let Some(result) = instruction.result() {
                    live.remove(&result);
                }
                instruction.visit_operands(|value| {
                    live.insert(value);
                });
            }

            let entry = live_in
                .get_mut(&block.id)
                .expect("every block should have an initialized live-in set");
            if *entry != live {
                *entry = live;
                changed = true;
            }
        }

        if !changed {
            break;
        }
    }

    live_in
}

fn successor_live_in(
    block: &super::ir::LirBlock,
    live_in: &BTreeMap<BlockId, BTreeSet<ValueId>>,
) -> BTreeSet<ValueId> {
    let mut live = BTreeSet::<ValueId>::new();
    for successor in terminator_successors(&block.terminator.kind) {
        if let Some(successor_live_in) = live_in.get(&successor) {
            live.extend(successor_live_in.iter().copied());
        }
    }
    live
}

fn terminator_successors(kind: &super::ir::LirTerminatorKind) -> Vec<BlockId> {
    match kind {
        super::ir::LirTerminatorKind::Jump { target, .. } => vec![*target],
        super::ir::LirTerminatorKind::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        super::ir::LirTerminatorKind::Return { .. }
        | super::ir::LirTerminatorKind::Throw { .. } => Vec::new(),
    }
}

fn instruction_safepoint_id(instruction: &LirInstruction) -> Option<SafepointId> {
    match instruction {
        LirInstruction::Call(call) => call.gc_point.as_ref().map(|safepoint| safepoint.id),
        LirInstruction::Await { gc_point, .. } => Some(gc_point.id),
        LirInstruction::Yield { gc_point, .. } => Some(gc_point.id),
        LirInstruction::Safepoint(safepoint) => Some(safepoint.id),
        _ => None,
    }
}

fn derive_safepoint_root_bindings(
    function_name: &str,
    safepoint: &AotSafepointLayoutSeed,
    live_roots: Option<&BTreeSet<ValueId>>,
    value_classes: &BTreeMap<ValueId, LirValueGcKind>,
) -> Result<Vec<StackMapRootBinding>, BackendPlanError> {
    let live_roots = live_roots.cloned().unwrap_or_default();
    let mut locations = BTreeMap::new();
    for location in &safepoint.values {
        if locations.insert(location.value, *location).is_some() {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} safepoint {} seed defines value {} more than once",
                function_name,
                safepoint.id.raw(),
                location.value.raw()
            )));
        }
        let Some(value_class) = value_classes.get(&location.value).copied() else {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} safepoint {} seed references undefined value {}",
                function_name,
                safepoint.id.raw(),
                location.value.raw()
            )));
        };
        if !live_roots.contains(&location.value) {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} safepoint {} seed binds non-live root value {}",
                function_name,
                safepoint.id.raw(),
                location.value.raw()
            )));
        }
        if default_root_kind(value_class).is_none() {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} safepoint {} seed binds non-root value {}",
                function_name,
                safepoint.id.raw(),
                location.value.raw()
            )));
        }
        if let Some(root_kind) = location.root_kind_override {
            if !supports_root_kind(value_class, root_kind) {
                return Err(BackendPlanError::InvalidLayout(format!(
                    "function {} safepoint {} seed assigns incompatible root kind {:?} to value {}",
                    function_name,
                    safepoint.id.raw(),
                    root_kind,
                    location.value.raw()
                )));
            }
        }
    }

    let mut roots = Vec::with_capacity(live_roots.len());
    for value in live_roots {
        let location = locations.remove(&value).ok_or_else(|| {
            BackendPlanError::InvalidLayout(format!(
                "function {} safepoint {} seed is missing a location for live root value {}",
                function_name,
                safepoint.id.raw(),
                value.raw()
            ))
        })?;
        let value_class = value_classes
            .get(&value)
            .copied()
            .expect("live roots should always have a classified value kind");
        let root_kind = location
            .root_kind_override
            .or_else(|| default_root_kind(value_class))
            .expect("live roots should always resolve to a stack-map root kind");
        roots.push(location.into_root_binding(root_kind));
    }

    Ok(roots)
}

fn describe_runtime_helper_call(call: &LirCall) -> Option<RuntimeHelperCallPlan> {
    let CallTarget::RuntimeHelper(helper_id) = &call.target else {
        return None;
    };

    match call.abi {
        CallAbi::RuntimeSafepoint => Some(RuntimeHelperCallPlan {
            origin: call.origin,
            helper_id: *helper_id,
            entrypoint: RuntimeHelperEntrypoint::InvokeRuntimeHelper,
            frame_kind: Some(NativeFrameKind::RuntimeHelper),
            scope_flags: HandleScopeFlags::NONE,
            safepoint: call.gc_point.as_ref().map(|safepoint| safepoint.id),
        }),
        CallAbi::RuntimeNoSafepoint => Some(RuntimeHelperCallPlan {
            origin: call.origin,
            helper_id: *helper_id,
            entrypoint: RuntimeHelperEntrypoint::InvokeNoSafepointRuntimeHelper,
            frame_kind: None,
            scope_flags: HandleScopeFlags::NONE,
            safepoint: None,
        }),
        _ => None,
    }
}

fn describe_js_call(call: &LirCall) -> Option<JsCallPlan> {
    let (entrypoint, target) = match (call.abi, &call.target) {
        (CallAbi::Managed, CallTarget::ManagedFunction(function_id)) => (
            JsCallEntrypoint::ManagedDirect,
            JsCallTarget::ManagedFunction(*function_id),
        ),
        (CallAbi::Managed, CallTarget::Indirect(callee)) => (
            JsCallEntrypoint::ManagedIndirect,
            JsCallTarget::Indirect(*callee),
        ),
        (CallAbi::JitEntry, CallTarget::JitFragment(fragment_id)) => (
            JsCallEntrypoint::JitEntryDirect,
            JsCallTarget::JitFragment(*fragment_id),
        ),
        (CallAbi::JitEntry, CallTarget::Indirect(callee)) => (
            JsCallEntrypoint::JitEntryIndirect,
            JsCallTarget::Indirect(*callee),
        ),
        (CallAbi::JitCallback, CallTarget::ManagedFunction(function_id)) => (
            JsCallEntrypoint::JitCallbackDirect,
            JsCallTarget::ManagedFunction(*function_id),
        ),
        (CallAbi::JitCallback, CallTarget::Indirect(callee)) => (
            JsCallEntrypoint::JitCallbackIndirect,
            JsCallTarget::Indirect(*callee),
        ),
        _ => return None,
    };

    Some(JsCallPlan {
        origin: call.origin,
        abi: call.abi,
        entrypoint,
        target,
        safepoint: call
            .gc_point
            .as_ref()
            .expect("verified managed/JIT-family call should carry a safepoint")
            .id,
    })
}

fn describe_foreign_call(call: &LirCall) -> Option<ForeignCallPlan> {
    let (entrypoint, target) = match (call.abi, &call.target) {
        (CallAbi::Foreign, CallTarget::ForeignFunction(function_id)) => (
            ForeignCallEntrypoint::Direct,
            ForeignCallTarget::ForeignFunction(*function_id),
        ),
        (CallAbi::Foreign, CallTarget::Indirect(callee)) => (
            ForeignCallEntrypoint::Indirect,
            ForeignCallTarget::Indirect(*callee),
        ),
        _ => return None,
    };

    Some(ForeignCallPlan {
        origin: call.origin,
        entrypoint,
        target,
        host_wait: call.host_wait,
    })
}

fn normalize_host_entry_wait(
    spec: &HostEntryAdapterSpec,
) -> Result<Option<HostWaitSite>, BackendPlanError> {
    let Some(host_wait) = spec.host_wait else {
        return Ok(None);
    };
    if !matches!(host_wait.kind, HostWaitKind::HostCallback) {
        return Err(BackendPlanError::InvalidLayout(format!(
            "host-entry adapter helper {} requires HostCallback wait metadata when explicit host-wait metadata is present",
            spec.helper_id.raw()
        )));
    }
    if host_wait.transitions_to_native_safe {
        return Err(BackendPlanError::InvalidLayout(format!(
            "host-entry adapter helper {} may not enter native-safe state while re-entering managed code",
            spec.helper_id.raw()
        )));
    }
    Ok(Some(host_wait))
}

fn collect_lir_safepoints(
    function: &LirFunction,
) -> Result<BTreeMap<SafepointId, LoweringOrigin>, BackendPlanError> {
    let mut safepoints = BTreeMap::new();
    for safepoint in function.safepoints() {
        if safepoints.insert(safepoint.id, safepoint.origin).is_some() {
            return Err(BackendPlanError::InvalidLayout(format!(
                "function {} defines duplicate safepoint {}",
                function.name,
                safepoint.id.raw()
            )));
        }
    }
    Ok(safepoints)
}
