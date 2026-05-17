use std::collections::BTreeMap;

use crate::runtime::host_wait::HostWaitSite;
use crate::runtime::source_helpers::{
    SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS, SOURCE_RUNTIME_HELPER_CREATE_CLASS,
    SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(u32);

impl BlockId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueId(u32);

impl ValueId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldId(u32);

impl FieldId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EnvironmentSlotId(u32);

impl EnvironmentSlotId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VersionTokenId(u32);

impl VersionTokenId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AllocationSiteId(u32);

impl AllocationSiteId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RuntimeHelperId(u32);

impl RuntimeHelperId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CallableMetadataId(u32);

impl CallableMetadataId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SafepointId(u32);

impl SafepointId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapEdgeKind {
    Scalar,
    TaggedValue,
    HeapObject,
    EnvironmentObject,
}

impl HeapEdgeKind {
    pub const fn requires_write_barrier(self) -> bool {
        !matches!(self, Self::Scalar)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteBarrierPlan {
    None,
    Pre,
    Post,
    PreAndPost,
}

impl WriteBarrierPlan {
    pub const fn emits_pre(self) -> bool {
        matches!(self, Self::Pre | Self::PreAndPost)
    }

    pub const fn emits_post(self) -> bool {
        matches!(self, Self::Post | Self::PreAndPost)
    }

    pub const fn is_none(self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExceptionBehavior {
    Infallible,
    MayThrow { unwind: BlockId },
}

impl ExceptionBehavior {
    pub const fn unwind_target(self) -> Option<BlockId> {
        match self {
            Self::Infallible => None,
            Self::MayThrow { unwind } => Some(unwind),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationBehavior {
    None,
    Nursery,
    Old,
    Pinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafepointBehavior {
    None,
    ExplicitPoll,
    LoopBackedge,
    Call,
    AllocationSlowPath,
}

impl SafepointBehavior {
    pub const fn is_none(self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectBundle {
    pub exception: ExceptionBehavior,
    pub allocation: AllocationBehavior,
    pub safepoint: SafepointBehavior,
    pub barrier: WriteBarrierPlan,
}

impl EffectBundle {
    pub const NONE: Self = Self {
        exception: ExceptionBehavior::Infallible,
        allocation: AllocationBehavior::None,
        safepoint: SafepointBehavior::None,
        barrier: WriteBarrierPlan::None,
    };

    pub const fn with_exception(mut self, exception: ExceptionBehavior) -> Self {
        self.exception = exception;
        self
    }

    pub const fn with_allocation(mut self, allocation: AllocationBehavior) -> Self {
        self.allocation = allocation;
        self
    }

    pub const fn with_safepoint(mut self, safepoint: SafepointBehavior) -> Self {
        self.safepoint = safepoint;
        self
    }

    pub const fn with_barrier(mut self, barrier: WriteBarrierPlan) -> Self {
        self.barrier = barrier;
        self
    }
}

impl Default for EffectBundle {
    fn default() -> Self {
        Self::NONE
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FunctionEffectSummary {
    pub may_throw: bool,
    pub allocates: bool,
    pub requires_write_barrier: bool,
    pub contains_safepoint: bool,
}

impl FunctionEffectSummary {
    pub fn record(&mut self, effects: EffectBundle) {
        self.may_throw |= effects.exception.unwind_target().is_some();
        self.allocates |= !matches!(effects.allocation, AllocationBehavior::None);
        self.requires_write_barrier |= !effects.barrier.is_none();
        self.contains_safepoint |= !effects.safepoint.is_none();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugFrame {
    pub function_name: String,
    pub debug_record_id: Option<u32>,
}

impl DebugFrame {
    pub fn new(function_name: impl Into<String>) -> Self {
        Self {
            function_name: function_name.into(),
            debug_record_id: None,
        }
    }

    pub fn with_debug_record_id(mut self, debug_record_id: u32) -> Self {
        self.debug_record_id = Some(debug_record_id);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugLocation {
    pub line: u32,
    pub column: u32,
}

impl DebugLocation {
    pub const fn new(line: u32, column: u32) -> Self {
        Self { line, column }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineCallFrame {
    pub frame: DebugFrame,
    pub call_site: DebugLocation,
}

impl InlineCallFrame {
    pub fn new(frame: DebugFrame, call_site: DebugLocation) -> Self {
        Self { frame, call_site }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugSite {
    pub frame: DebugFrame,
    pub location: DebugLocation,
    pub inline_stack: Vec<InlineCallFrame>,
}

impl DebugSite {
    pub fn new(frame: DebugFrame, location: DebugLocation) -> Self {
        Self {
            frame,
            location,
            inline_stack: Vec::new(),
        }
    }

    pub fn with_inline_frame(mut self, frame: InlineCallFrame) -> Self {
        self.inline_stack.push(frame);
        self
    }

    pub fn extend_inline_stack(
        mut self,
        frames: impl IntoIterator<Item = InlineCallFrame>,
    ) -> Self {
        self.inline_stack.extend(frames);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentContract {
    pub lexical_shape_id: Option<u32>,
    pub direct_eval_visible: bool,
    pub cross_vthread_shared: bool,
    pub lifted_slots: Vec<EnvironmentSlotId>,
}

impl Default for EnvironmentContract {
    fn default() -> Self {
        Self {
            lexical_shape_id: None,
            direct_eval_visible: false,
            cross_vthread_shared: false,
            lifted_slots: Vec::new(),
        }
    }
}

impl EnvironmentContract {
    pub fn requires_materialized_environment(&self) -> bool {
        self.direct_eval_visible || self.cross_vthread_shared || !self.lifted_slots.is_empty()
    }

    pub fn has_lifted_slot(&self, slot: EnvironmentSlotId) -> bool {
        self.lifted_slots.contains(&slot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AllocationFamily {
    Object,
    Array,
    Environment,
    Callable,
    GeneratorObject,
    Promise,
    AsyncActivation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValueRefinement {
    NonNull,
    HeapObject,
    ObjectFamily(AllocationFamily),
}

impl ValueRefinement {
    pub fn implies(self, required: Self) -> bool {
        match (self, required) {
            (Self::NonNull, Self::NonNull) => true,
            (Self::HeapObject, Self::HeapObject | Self::NonNull) => true,
            (Self::ObjectFamily(lhs), Self::ObjectFamily(rhs)) => lhs == rhs,
            (Self::ObjectFamily(_), Self::HeapObject | Self::NonNull) => true,
            _ => false,
        }
    }

    pub const fn is_non_null_guard(self) -> bool {
        matches!(self, Self::NonNull)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LirValueGcKind {
    NonRoot,
    TaggedValue,
    HeapObject,
    EnvironmentObject,
}

impl LirValueGcKind {
    pub const fn summary_label(self) -> &'static str {
        match self {
            Self::NonRoot => "non-root",
            Self::TaggedValue => "tagged-value",
            Self::HeapObject => "heap-object",
            Self::EnvironmentObject => "environment-object",
        }
    }

    pub const fn prefers_managed_pointer_lane(self) -> bool {
        matches!(self, Self::HeapObject | Self::EnvironmentObject)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardFailureAction {
    SideExitSlowPath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosureEnvironmentSource {
    None,
    Current,
    Explicit(ValueId),
}

impl ClosureEnvironmentSource {
    pub const fn into_explicit(self) -> Option<ValueId> {
        match self {
            Self::None | Self::Current => None,
            Self::Explicit(value) => Some(value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I32BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    Ushr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl I32BinaryOp {
    pub const fn is_commutative(self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Mul
                | Self::BitAnd
                | Self::BitOr
                | Self::BitXor
                | Self::Eq
                | Self::Ne
        )
    }

    pub const fn evaluate(self, lhs: i32, rhs: i32) -> i32 {
        match self {
            Self::Add => lhs.wrapping_add(rhs),
            Self::Sub => lhs.wrapping_sub(rhs),
            Self::Mul => lhs.wrapping_mul(rhs),
            Self::Div => {
                if rhs == 0 {
                    0
                } else {
                    lhs.overflowing_div(rhs).0
                }
            }
            Self::Rem => {
                if rhs == 0 {
                    0
                } else {
                    lhs.overflowing_rem(rhs).0
                }
            }
            Self::Shl => lhs.wrapping_shl((rhs as u32) & 31),
            Self::Shr => lhs >> ((rhs as u32) & 31),
            Self::Ushr => ((lhs as u32) >> ((rhs as u32) & 31)) as i32,
            Self::BitAnd => lhs & rhs,
            Self::BitOr => lhs | rhs,
            Self::BitXor => lhs ^ rhs,
            Self::Eq => (lhs == rhs) as i32,
            Self::Ne => (lhs != rhs) as i32,
            Self::Lt => (lhs < rhs) as i32,
            Self::Le => (lhs <= rhs) as i32,
            Self::Gt => (lhs > rhs) as i32,
            Self::Ge => (lhs >= rhs) as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F64BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl F64BinaryOp {
    pub const fn is_commutative(self) -> bool {
        matches!(self, Self::Add | Self::Mul)
    }

    pub fn evaluate(self, lhs: f64, rhs: f64) -> f64 {
        match self {
            Self::Add => lhs + rhs,
            Self::Sub => lhs - rhs,
            Self::Mul => lhs * rhs,
            Self::Div => lhs / rhs,
            Self::Rem => lhs % rhs,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F64CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl F64CompareOp {
    pub const fn is_commutative(self) -> bool {
        matches!(self, Self::Eq | Self::Ne)
    }

    pub fn evaluate(self, lhs: f64, rhs: f64) -> i32 {
        match self {
            Self::Eq => i32::from(lhs == rhs),
            Self::Ne => i32::from(lhs != rhs),
            Self::Lt => i32::from(lhs < rhs),
            Self::Le => i32::from(lhs <= rhs),
            Self::Gt => i32::from(lhs > rhs),
            Self::Ge => i32::from(lhs >= rhs),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLocation {
    Field(FieldId),
    EnvironmentSlot(EnvironmentSlotId),
    PrototypeVersionToken(VersionTokenId),
    DescriptorVersionToken(VersionTokenId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KnownCallTarget {
    ManagedFunction(u32),
    JitFragment(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallTarget {
    ManagedFunction(u32),
    RuntimeHelper(RuntimeHelperId),
    JitFragment(u32),
    ForeignFunction(u32),
    Indirect(ValueId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallAbi {
    Managed,
    RuntimeNoSafepoint,
    RuntimeSafepoint,
    JitEntry,
    JitCallback,
    Foreign,
}

impl KnownCallTarget {
    pub const fn is_compatible_with_abi(self, abi: CallAbi) -> bool {
        matches!(
            (self, abi),
            (
                Self::ManagedFunction(_),
                CallAbi::Managed | CallAbi::JitCallback
            ) | (Self::JitFragment(_), CallAbi::JitEntry)
        )
    }

    pub const fn into_direct_call_target(self) -> CallTarget {
        match self {
            Self::ManagedFunction(function_id) => CallTarget::ManagedFunction(function_id),
            Self::JitFragment(fragment_id) => CallTarget::JitFragment(fragment_id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirFunction {
    pub name: String,
    pub entry: BlockId,
    pub environment: EnvironmentContract,
    pub blocks: Vec<HirBlock>,
}

impl HirFunction {
    pub fn effect_summary(&self) -> FunctionEffectSummary {
        let mut summary = FunctionEffectSummary::default();
        for block in &self.blocks {
            for operation in &block.operations {
                summary.record(operation.effects);
            }
            summary.record(block.terminator.effects);
        }
        summary
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirBlock {
    pub id: BlockId,
    pub operations: Vec<HirOperation>,
    pub terminator: HirTerminator,
}

impl HirBlock {
    pub fn new(id: BlockId, operations: Vec<HirOperation>, terminator: HirTerminator) -> Self {
        Self {
            id,
            operations,
            terminator,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirOperation {
    pub result: Option<ValueId>,
    pub kind: HirOperationKind,
    pub effects: EffectBundle,
    pub debug_site: Option<DebugSite>,
}

impl HirOperation {
    pub fn new(result: Option<ValueId>, kind: HirOperationKind, effects: EffectBundle) -> Self {
        Self {
            result,
            kind,
            effects,
            debug_site: None,
        }
    }

    pub fn visit_operands(&self, mut visit: impl FnMut(ValueId)) {
        self.kind.visit_operands(&mut visit);
    }

    pub fn with_debug_site(mut self, debug_site: DebugSite) -> Self {
        self.debug_site = Some(debug_site);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirOperationKind {
    LoadArgument {
        index: usize,
    },
    ConstantI32(i32),
    ConstantF64(u64),
    BinaryI32 {
        op: I32BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    BinaryF64 {
        op: F64BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    CompareF64 {
        op: F64CompareOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    NegF64 {
        value: ValueId,
    },
    TruthyF64 {
        value: ValueId,
    },
    ToInt32F64 {
        value: ValueId,
    },
    I32ToF64 {
        value: ValueId,
    },
    U32ToF64 {
        value: ValueId,
    },
    RefineValue {
        value: ValueId,
        refinement: ValueRefinement,
    },
    CheckBounds {
        index: ValueId,
        length: ValueId,
    },
    MergeValue {
        inputs: Vec<(BlockId, ValueId)>,
    },
    MaterializeEnvironment {
        shape_id: u32,
    },
    LoadEnvironmentSlot {
        slot: EnvironmentSlotId,
    },
    StoreEnvironmentSlot {
        slot: EnvironmentSlotId,
        value: ValueId,
        edge_kind: HeapEdgeKind,
    },
    LoadLocation {
        base: ValueId,
        location: MemoryLocation,
    },
    StoreLocation {
        base: ValueId,
        location: MemoryLocation,
        value: ValueId,
        edge_kind: HeapEdgeKind,
    },
    Allocate {
        site: AllocationSiteId,
        family: AllocationFamily,
    },
    CreateClosure {
        site: AllocationSiteId,
        metadata: CallableMetadataId,
        environment: ClosureEnvironmentSource,
        realm: ValueId,
        home_object: Option<ValueId>,
    },
    CreateAsyncActivation {
        site: AllocationSiteId,
        metadata: CallableMetadataId,
        environment: ClosureEnvironmentSource,
        result_promise: ValueId,
        realm: ValueId,
        receiver: ValueId,
        initial_resume_point: u32,
    },
    CreateGeneratorObject {
        site: AllocationSiteId,
        metadata: CallableMetadataId,
        environment: ClosureEnvironmentSource,
        realm: ValueId,
        receiver: ValueId,
        initial_resume_point: u32,
    },
    Await {
        activation: ValueId,
        awaited: ValueId,
        resume_point: u32,
    },
    Yield {
        generator: ValueId,
        value: ValueId,
        resume_point: u32,
    },
    Call {
        target: CallTarget,
        abi: CallAbi,
        args: Vec<ValueId>,
        host_wait: Option<HostWaitSite>,
    },
}

impl HirOperationKind {
    pub fn visit_operands(&self, visit: &mut impl FnMut(ValueId)) {
        match self {
            Self::LoadArgument { .. }
            | Self::ConstantI32(_)
            | Self::ConstantF64(_)
            | Self::MaterializeEnvironment { .. }
            | Self::LoadEnvironmentSlot { .. }
            | Self::Allocate { .. } => {}
            Self::BinaryI32 { lhs, rhs, .. } => {
                visit(*lhs);
                visit(*rhs);
            }
            Self::BinaryF64 { lhs, rhs, .. } | Self::CompareF64 { lhs, rhs, .. } => {
                visit(*lhs);
                visit(*rhs);
            }
            Self::NegF64 { value }
            | Self::TruthyF64 { value }
            | Self::ToInt32F64 { value }
            | Self::I32ToF64 { value }
            | Self::U32ToF64 { value } => visit(*value),
            Self::RefineValue { value, .. } => visit(*value),
            Self::CheckBounds { index, length } => {
                visit(*index);
                visit(*length);
            }
            Self::MergeValue { inputs } => {
                for (_, value) in inputs {
                    visit(*value);
                }
            }
            Self::StoreEnvironmentSlot { value, .. } => visit(*value),
            Self::LoadLocation { base, .. } => visit(*base),
            Self::StoreLocation { base, value, .. } => {
                visit(*base);
                visit(*value);
            }
            Self::CreateClosure {
                environment,
                realm,
                home_object,
                ..
            } => {
                if let Some(environment) = environment.into_explicit() {
                    visit(environment);
                }
                visit(*realm);
                if let Some(home_object) = home_object {
                    visit(*home_object);
                }
            }
            Self::CreateAsyncActivation {
                environment,
                result_promise,
                realm,
                receiver,
                ..
            } => {
                if let Some(environment) = environment.into_explicit() {
                    visit(environment);
                }
                visit(*result_promise);
                visit(*realm);
                visit(*receiver);
            }
            Self::CreateGeneratorObject {
                environment,
                realm,
                receiver,
                ..
            } => {
                if let Some(environment) = environment.into_explicit() {
                    visit(environment);
                }
                visit(*realm);
                visit(*receiver);
            }
            Self::Await {
                activation,
                awaited,
                ..
            } => {
                visit(*activation);
                visit(*awaited);
            }
            Self::Yield {
                generator, value, ..
            } => {
                visit(*generator);
                visit(*value);
            }
            Self::Call { target, args, .. } => {
                if let CallTarget::Indirect(value) = target {
                    visit(*value);
                }
                for value in args {
                    visit(*value);
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirTerminator {
    pub kind: HirTerminatorKind,
    pub effects: EffectBundle,
    pub debug_site: Option<DebugSite>,
}

impl HirTerminator {
    pub fn new(kind: HirTerminatorKind, effects: EffectBundle) -> Self {
        Self {
            kind,
            effects,
            debug_site: None,
        }
    }

    pub fn visit_operands(&self, mut visit: impl FnMut(ValueId)) {
        self.kind.visit_operands(&mut visit);
    }

    pub fn with_debug_site(mut self, debug_site: DebugSite) -> Self {
        self.debug_site = Some(debug_site);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirTerminatorKind {
    Jump {
        target: BlockId,
        is_loop_backedge: bool,
    },
    Branch {
        condition: ValueId,
        then_target: BlockId,
        else_target: BlockId,
    },
    Return {
        value: Option<ValueId>,
    },
    Throw {
        value: ValueId,
    },
}

impl HirTerminatorKind {
    pub fn visit_operands(&self, visit: &mut impl FnMut(ValueId)) {
        match self {
            Self::Jump { .. } => {}
            Self::Branch { condition, .. } => visit(*condition),
            Self::Return { value } => {
                if let Some(value) = value {
                    visit(*value);
                }
            }
            Self::Throw { value } => visit(*value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirFunction {
    pub name: String,
    pub entry: BlockId,
    pub environment: EnvironmentContract,
    pub blocks: Vec<MirBlock>,
}

impl MirFunction {
    pub fn effect_summary(&self) -> FunctionEffectSummary {
        let mut summary = FunctionEffectSummary::default();
        for block in &self.blocks {
            for instruction in &block.instructions {
                summary.record(instruction.effects);
            }
            summary.record(block.terminator.effects);
        }
        summary
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirBlock {
    pub id: BlockId,
    pub instructions: Vec<MirInstruction>,
    pub terminator: MirTerminator,
}

impl MirBlock {
    pub fn new(id: BlockId, instructions: Vec<MirInstruction>, terminator: MirTerminator) -> Self {
        Self {
            id,
            instructions,
            terminator,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirInstruction {
    pub result: Option<ValueId>,
    pub kind: MirInstructionKind,
    pub effects: EffectBundle,
    pub debug_site: Option<DebugSite>,
}

impl MirInstruction {
    pub fn new(result: Option<ValueId>, kind: MirInstructionKind, effects: EffectBundle) -> Self {
        Self {
            result,
            kind,
            effects,
            debug_site: None,
        }
    }

    pub fn visit_operands(&self, mut visit: impl FnMut(ValueId)) {
        self.kind.visit_operands(&mut visit);
    }

    pub fn with_debug_site(mut self, debug_site: DebugSite) -> Self {
        self.debug_site = Some(debug_site);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirInstructionKind {
    LoadArgument {
        index: usize,
    },
    ConstantI32(i32),
    ConstantF64(u64),
    BinaryI32 {
        op: I32BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    BinaryF64 {
        op: F64BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    CompareF64 {
        op: F64CompareOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    NegF64 {
        value: ValueId,
    },
    TruthyF64 {
        value: ValueId,
    },
    ToInt32F64 {
        value: ValueId,
    },
    I32ToF64 {
        value: ValueId,
    },
    U32ToF64 {
        value: ValueId,
    },
    RefineValue {
        value: ValueId,
        refinement: ValueRefinement,
    },
    RefineCallTarget {
        value: ValueId,
        target: KnownCallTarget,
    },
    CheckBounds {
        index: ValueId,
        length: ValueId,
    },
    MergeValue {
        inputs: Vec<(BlockId, ValueId)>,
    },
    MaterializeEnvironment {
        shape_id: u32,
    },
    LoadLocation {
        base: ValueId,
        location: MemoryLocation,
    },
    StoreLocation {
        base: ValueId,
        location: MemoryLocation,
        value: ValueId,
        edge_kind: HeapEdgeKind,
    },
    Allocate {
        site: AllocationSiteId,
        family: AllocationFamily,
    },
    CreateClosure {
        site: AllocationSiteId,
        metadata: CallableMetadataId,
        environment: Option<ValueId>,
        realm: ValueId,
        home_object: Option<ValueId>,
    },
    CreateAsyncActivation {
        site: AllocationSiteId,
        metadata: CallableMetadataId,
        environment: Option<ValueId>,
        result_promise: ValueId,
        realm: ValueId,
        receiver: ValueId,
        initial_resume_point: u32,
    },
    CreateGeneratorObject {
        site: AllocationSiteId,
        metadata: CallableMetadataId,
        environment: Option<ValueId>,
        realm: ValueId,
        receiver: ValueId,
        initial_resume_point: u32,
    },
    Await {
        activation: ValueId,
        awaited: ValueId,
        resume_point: u32,
    },
    Yield {
        generator: ValueId,
        value: ValueId,
        resume_point: u32,
    },
    Call {
        target: CallTarget,
        abi: CallAbi,
        args: Vec<ValueId>,
        host_wait: Option<HostWaitSite>,
    },
}

impl MirInstructionKind {
    pub fn visit_operands(&self, visit: &mut impl FnMut(ValueId)) {
        match self {
            Self::LoadArgument { .. }
            | Self::ConstantI32(_)
            | Self::ConstantF64(_)
            | Self::MaterializeEnvironment { .. }
            | Self::Allocate { .. } => {}
            Self::BinaryI32 { lhs, rhs, .. } => {
                visit(*lhs);
                visit(*rhs);
            }
            Self::BinaryF64 { lhs, rhs, .. } | Self::CompareF64 { lhs, rhs, .. } => {
                visit(*lhs);
                visit(*rhs);
            }
            Self::NegF64 { value }
            | Self::TruthyF64 { value }
            | Self::ToInt32F64 { value }
            | Self::I32ToF64 { value }
            | Self::U32ToF64 { value } => visit(*value),
            Self::RefineValue { value, .. } => visit(*value),
            Self::RefineCallTarget { value, .. } => visit(*value),
            Self::CheckBounds { index, length } => {
                visit(*index);
                visit(*length);
            }
            Self::MergeValue { inputs } => {
                for (_, value) in inputs {
                    visit(*value);
                }
            }
            Self::LoadLocation { base, .. } => visit(*base),
            Self::StoreLocation { base, value, .. } => {
                visit(*base);
                visit(*value);
            }
            Self::CreateClosure {
                environment,
                realm,
                home_object,
                ..
            } => {
                if let Some(environment) = environment {
                    visit(*environment);
                }
                visit(*realm);
                if let Some(home_object) = home_object {
                    visit(*home_object);
                }
            }
            Self::CreateAsyncActivation {
                environment,
                result_promise,
                realm,
                receiver,
                ..
            } => {
                if let Some(environment) = environment {
                    visit(*environment);
                }
                visit(*result_promise);
                visit(*realm);
                visit(*receiver);
            }
            Self::CreateGeneratorObject {
                environment,
                realm,
                receiver,
                ..
            } => {
                if let Some(environment) = environment {
                    visit(*environment);
                }
                visit(*realm);
                visit(*receiver);
            }
            Self::Await {
                activation,
                awaited,
                ..
            } => {
                visit(*activation);
                visit(*awaited);
            }
            Self::Yield {
                generator, value, ..
            } => {
                visit(*generator);
                visit(*value);
            }
            Self::Call { target, args, .. } => {
                if let CallTarget::Indirect(value) = target {
                    visit(*value);
                }
                for value in args {
                    visit(*value);
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirTerminator {
    pub kind: MirTerminatorKind,
    pub effects: EffectBundle,
    pub debug_site: Option<DebugSite>,
}

impl MirTerminator {
    pub fn new(kind: MirTerminatorKind, effects: EffectBundle) -> Self {
        Self {
            kind,
            effects,
            debug_site: None,
        }
    }

    pub fn visit_operands(&self, mut visit: impl FnMut(ValueId)) {
        self.kind.visit_operands(&mut visit);
    }

    pub fn with_debug_site(mut self, debug_site: DebugSite) -> Self {
        self.debug_site = Some(debug_site);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirTerminatorKind {
    Jump {
        target: BlockId,
        is_loop_backedge: bool,
    },
    Branch {
        condition: ValueId,
        then_target: BlockId,
        else_target: BlockId,
    },
    Return {
        value: Option<ValueId>,
    },
    Throw {
        value: ValueId,
    },
}

impl MirTerminatorKind {
    pub fn visit_operands(&self, visit: &mut impl FnMut(ValueId)) {
        match self {
            Self::Jump { .. } => {}
            Self::Branch { condition, .. } => visit(*condition),
            Self::Return { value } => {
                if let Some(value) = value {
                    visit(*value);
                }
            }
            Self::Throw { value } => visit(*value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LirFunction {
    pub name: String,
    pub entry: BlockId,
    pub environment: EnvironmentContract,
    pub blocks: Vec<LirBlock>,
}

impl LirFunction {
    pub fn effect_summary(&self) -> FunctionEffectSummary {
        let mut summary = FunctionEffectSummary::default();
        for block in &self.blocks {
            for instruction in &block.instructions {
                summary.record(instruction.effects());
            }
        }
        summary
    }

    pub fn safepoints(&self) -> Vec<&LirSafepoint> {
        let mut safepoints = Vec::new();
        for block in &self.blocks {
            for instruction in &block.instructions {
                match instruction {
                    LirInstruction::Call(call) => {
                        if let Some(safepoint) = call.gc_point.as_ref() {
                            safepoints.push(safepoint);
                        }
                    }
                    LirInstruction::Await { gc_point, .. }
                    | LirInstruction::Yield { gc_point, .. } => safepoints.push(gc_point),
                    LirInstruction::Safepoint(safepoint) => safepoints.push(safepoint),
                    _ => {}
                }
            }
        }
        safepoints
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LirBlock {
    pub id: BlockId,
    pub instructions: Vec<LirInstruction>,
    pub terminator: LirTerminator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarrierPlacement {
    Pre,
    Post,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoweringOrigin {
    pub block: BlockId,
    pub operation_index: Option<usize>,
}

impl LoweringOrigin {
    pub const fn instruction(block: BlockId, operation_index: usize) -> Self {
        Self {
            block,
            operation_index: Some(operation_index),
        }
    }

    pub const fn terminator(block: BlockId) -> Self {
        Self {
            block,
            operation_index: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LirInstruction {
    LoadArgument {
        result: ValueId,
        index: usize,
    },
    ConstantI32 {
        result: ValueId,
        value: i32,
    },
    ConstantF64 {
        result: ValueId,
        value_bits: u64,
    },
    BinaryI32 {
        result: ValueId,
        op: I32BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    BinaryF64 {
        result: ValueId,
        op: F64BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    CompareF64 {
        result: ValueId,
        op: F64CompareOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    NegF64 {
        result: ValueId,
        value: ValueId,
    },
    TruthyF64 {
        result: ValueId,
        value: ValueId,
    },
    ToInt32F64 {
        result: ValueId,
        value: ValueId,
    },
    I32ToF64 {
        result: ValueId,
        value: ValueId,
    },
    U32ToF64 {
        result: ValueId,
        value: ValueId,
    },
    MaterializeEnvironment {
        result: ValueId,
        shape_id: u32,
    },
    LoadLocation {
        result: ValueId,
        base: ValueId,
        location: MemoryLocation,
    },
    StoreLocation {
        base: ValueId,
        location: MemoryLocation,
        value: ValueId,
        edge_kind: HeapEdgeKind,
    },
    Allocate {
        result: ValueId,
        site: AllocationSiteId,
        family: AllocationFamily,
    },
    InitializeClosure {
        origin: LoweringOrigin,
        closure: ValueId,
        metadata: CallableMetadataId,
        environment: Option<ValueId>,
        realm: ValueId,
        home_object: Option<ValueId>,
    },
    InitializeAsyncActivation {
        origin: LoweringOrigin,
        activation: ValueId,
        metadata: CallableMetadataId,
        environment: Option<ValueId>,
        result_promise: ValueId,
        realm: ValueId,
        receiver: ValueId,
        initial_resume_point: u32,
    },
    InitializeGeneratorObject {
        origin: LoweringOrigin,
        generator: ValueId,
        metadata: CallableMetadataId,
        environment: Option<ValueId>,
        realm: ValueId,
        receiver: ValueId,
        initial_resume_point: u32,
    },
    WriteBarrier {
        origin: LoweringOrigin,
        placement: BarrierPlacement,
        base: ValueId,
        location: MemoryLocation,
        value: ValueId,
        edge_kind: HeapEdgeKind,
    },
    GuardRefinement {
        origin: LoweringOrigin,
        result: ValueId,
        value: ValueId,
        refinement: ValueRefinement,
        failure: GuardFailureAction,
    },
    GuardBoundsCheck {
        origin: LoweringOrigin,
        result: ValueId,
        index: ValueId,
        length: ValueId,
        failure: GuardFailureAction,
    },
    MergeValue {
        result: ValueId,
        inputs: Vec<(BlockId, ValueId)>,
    },
    Await {
        origin: LoweringOrigin,
        activation: ValueId,
        awaited: ValueId,
        resume_point: u32,
        allocation: AllocationBehavior,
        gc_point: LirSafepoint,
    },
    Yield {
        origin: LoweringOrigin,
        generator: ValueId,
        value: ValueId,
        resume_point: u32,
        allocation: AllocationBehavior,
        gc_point: LirSafepoint,
    },
    Call(LirCall),
    Safepoint(LirSafepoint),
}

impl LirInstruction {
    pub fn result(&self) -> Option<ValueId> {
        match self {
            Self::LoadArgument { result, .. }
            | Self::ConstantI32 { result, .. }
            | Self::ConstantF64 { result, .. }
            | Self::BinaryI32 { result, .. }
            | Self::BinaryF64 { result, .. }
            | Self::CompareF64 { result, .. }
            | Self::NegF64 { result, .. }
            | Self::TruthyF64 { result, .. }
            | Self::ToInt32F64 { result, .. }
            | Self::I32ToF64 { result, .. }
            | Self::U32ToF64 { result, .. }
            | Self::MaterializeEnvironment { result, .. }
            | Self::LoadLocation { result, .. }
            | Self::Allocate { result, .. }
            | Self::GuardRefinement { result, .. }
            | Self::GuardBoundsCheck { result, .. }
            | Self::MergeValue { result, .. } => Some(*result),
            Self::StoreLocation { .. }
            | Self::InitializeClosure { .. }
            | Self::InitializeAsyncActivation { .. }
            | Self::InitializeGeneratorObject { .. }
            | Self::WriteBarrier { .. }
            | Self::Await { .. }
            | Self::Yield { .. }
            | Self::Safepoint(_) => None,
            Self::Call(call) => call.result,
        }
    }

    pub fn visit_operands(&self, mut visit: impl FnMut(ValueId)) {
        match self {
            Self::LoadArgument { .. }
            | Self::ConstantI32 { .. }
            | Self::ConstantF64 { .. }
            | Self::MaterializeEnvironment { .. }
            | Self::Allocate { .. }
            | Self::MergeValue { .. }
            | Self::Safepoint(_) => {}
            Self::BinaryI32 { lhs, rhs, .. } => {
                visit(*lhs);
                visit(*rhs);
            }
            Self::BinaryF64 { lhs, rhs, .. } | Self::CompareF64 { lhs, rhs, .. } => {
                visit(*lhs);
                visit(*rhs);
            }
            Self::NegF64 { value, .. }
            | Self::TruthyF64 { value, .. }
            | Self::ToInt32F64 { value, .. }
            | Self::I32ToF64 { value, .. }
            | Self::U32ToF64 { value, .. } => visit(*value),
            Self::LoadLocation { base, .. } => visit(*base),
            Self::InitializeClosure {
                closure,
                environment,
                realm,
                home_object,
                ..
            } => {
                visit(*closure);
                if let Some(environment) = environment {
                    visit(*environment);
                }
                visit(*realm);
                if let Some(home_object) = home_object {
                    visit(*home_object);
                }
            }
            Self::InitializeAsyncActivation {
                activation,
                environment,
                result_promise,
                realm,
                receiver,
                ..
            } => {
                visit(*activation);
                if let Some(environment) = environment {
                    visit(*environment);
                }
                visit(*result_promise);
                visit(*realm);
                visit(*receiver);
            }
            Self::InitializeGeneratorObject {
                generator,
                environment,
                realm,
                receiver,
                ..
            } => {
                visit(*generator);
                if let Some(environment) = environment {
                    visit(*environment);
                }
                visit(*realm);
                visit(*receiver);
            }
            Self::StoreLocation { base, value, .. } | Self::WriteBarrier { base, value, .. } => {
                visit(*base);
                visit(*value);
            }
            Self::GuardRefinement { value, .. } => visit(*value),
            Self::GuardBoundsCheck { index, length, .. } => {
                visit(*index);
                visit(*length);
            }
            Self::Await {
                activation,
                awaited,
                ..
            } => {
                visit(*activation);
                visit(*awaited);
            }
            Self::Yield {
                generator, value, ..
            } => {
                visit(*generator);
                visit(*value);
            }
            Self::Call(call) => call.visit_operands(&mut visit),
        }
    }

    pub fn effects(&self) -> EffectBundle {
        match self {
            Self::LoadArgument { .. }
            | Self::ConstantI32 { .. }
            | Self::ConstantF64 { .. }
            | Self::BinaryI32 { .. }
            | Self::BinaryF64 { .. }
            | Self::CompareF64 { .. }
            | Self::NegF64 { .. }
            | Self::TruthyF64 { .. }
            | Self::ToInt32F64 { .. }
            | Self::I32ToF64 { .. }
            | Self::U32ToF64 { .. }
            | Self::MaterializeEnvironment { .. }
            | Self::MergeValue { .. }
            | Self::LoadLocation { .. }
            | Self::StoreLocation { .. }
            | Self::InitializeClosure { .. }
            | Self::InitializeAsyncActivation { .. }
            | Self::InitializeGeneratorObject { .. }
            | Self::GuardRefinement { .. }
            | Self::GuardBoundsCheck { .. } => EffectBundle::NONE,
            Self::Allocate { .. } => {
                EffectBundle::NONE.with_allocation(AllocationBehavior::Nursery)
            }
            Self::WriteBarrier { placement, .. } => {
                EffectBundle::NONE.with_barrier(match placement {
                    BarrierPlacement::Pre => WriteBarrierPlan::Pre,
                    BarrierPlacement::Post => WriteBarrierPlan::Post,
                })
            }
            Self::Call(call) => EffectBundle {
                exception: call.exception,
                allocation: call.allocation,
                safepoint: call
                    .gc_point
                    .as_ref()
                    .map(|safepoint| safepoint.kind)
                    .unwrap_or(SafepointBehavior::None),
                barrier: WriteBarrierPlan::None,
            },
            Self::Await {
                allocation,
                gc_point,
                ..
            } => EffectBundle::NONE
                .with_allocation(*allocation)
                .with_safepoint(gc_point.kind),
            Self::Yield {
                allocation,
                gc_point,
                ..
            } => EffectBundle::NONE
                .with_allocation(*allocation)
                .with_safepoint(gc_point.kind),
            Self::Safepoint(safepoint) => EffectBundle::NONE.with_safepoint(safepoint.kind),
        }
    }
}

pub fn classify_lir_instruction_result_gc_kind(
    instruction: &LirInstruction,
) -> Option<LirValueGcKind> {
    instruction.result().map(|_| match instruction {
        LirInstruction::LoadArgument { .. }
        | LirInstruction::LoadLocation { .. } => LirValueGcKind::TaggedValue,
        LirInstruction::Call(call) => match call.target {
            CallTarget::RuntimeHelper(helper_id)
                if matches!(
                    helper_id.raw(),
                    SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE
                        | SOURCE_RUNTIME_HELPER_CREATE_CLASS
                        | SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS
                ) =>
            {
                LirValueGcKind::NonRoot
            }
            _ => LirValueGcKind::TaggedValue,
        },
        LirInstruction::GuardRefinement { refinement, .. } => match refinement {
            ValueRefinement::NonNull => LirValueGcKind::TaggedValue,
            ValueRefinement::HeapObject => LirValueGcKind::HeapObject,
            ValueRefinement::ObjectFamily(AllocationFamily::Environment) => {
                LirValueGcKind::EnvironmentObject
            }
            ValueRefinement::ObjectFamily(_) => LirValueGcKind::HeapObject,
        },
        LirInstruction::GuardBoundsCheck { .. } => LirValueGcKind::NonRoot,
        LirInstruction::MaterializeEnvironment { .. } => LirValueGcKind::EnvironmentObject,
        LirInstruction::MergeValue { .. } => {
            unreachable!("merge values are classified from their inputs")
        }
        LirInstruction::Allocate { family, .. } => match family {
            AllocationFamily::Environment => LirValueGcKind::EnvironmentObject,
            _ => LirValueGcKind::HeapObject,
        },
        LirInstruction::ConstantI32 { .. }
        | LirInstruction::ConstantF64 { .. }
        | LirInstruction::BinaryI32 { .. }
        | LirInstruction::BinaryF64 { .. }
        | LirInstruction::CompareF64 { .. }
        | LirInstruction::NegF64 { .. }
        | LirInstruction::TruthyF64 { .. }
        | LirInstruction::ToInt32F64 { .. }
        | LirInstruction::I32ToF64 { .. }
        | LirInstruction::U32ToF64 { .. } => {
            LirValueGcKind::NonRoot
        }
        LirInstruction::StoreLocation { .. }
        | LirInstruction::InitializeClosure { .. }
        | LirInstruction::InitializeAsyncActivation { .. }
        | LirInstruction::InitializeGeneratorObject { .. }
        | LirInstruction::WriteBarrier { .. }
        | LirInstruction::Await { .. }
        | LirInstruction::Yield { .. }
        | LirInstruction::Safepoint(_) => {
            unreachable!("only result-producing instructions should be classified")
        }
    })
}

pub fn collect_lir_value_gc_kinds(function: &LirFunction) -> BTreeMap<ValueId, LirValueGcKind> {
    let mut kinds = BTreeMap::new();
    let mut merges = Vec::<(ValueId, Vec<(BlockId, ValueId)>)>::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let Some(result) = instruction.result() else {
                continue;
            };
            match instruction {
                LirInstruction::MergeValue { inputs, .. } => {
                    merges.push((result, inputs.clone()));
                }
                _ => {
                    let kind = classify_lir_instruction_result_gc_kind(instruction)
                        .expect("result-producing LIR instructions should classify");
                    kinds.insert(result, kind);
                }
            }
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (result, inputs) in &merges {
            let mut merged_kind = None::<LirValueGcKind>;
            let mut unresolved = false;
            for (_, input) in inputs {
                let Some(input_kind) = kinds.get(input).copied() else {
                    unresolved = true;
                    break;
                };
                merged_kind = Some(match merged_kind {
                    Some(current) => combine_lir_value_gc_kinds(current, input_kind),
                    None => input_kind,
                });
            }
            if unresolved {
                continue;
            }
            let merged_kind = merged_kind.unwrap_or(LirValueGcKind::NonRoot);
            if kinds.get(result).copied() != Some(merged_kind) {
                kinds.insert(*result, merged_kind);
                changed = true;
            }
        }
    }

    for (result, _) in merges {
        assert!(
            kinds.contains_key(&result),
            "every LIR merge value should resolve to a GC kind"
        );
    }

    kinds
}

fn combine_lir_value_gc_kinds(lhs: LirValueGcKind, rhs: LirValueGcKind) -> LirValueGcKind {
    use LirValueGcKind::{EnvironmentObject, HeapObject, NonRoot, TaggedValue};

    match (lhs, rhs) {
        (NonRoot, NonRoot) => NonRoot,
        (HeapObject, HeapObject) => HeapObject,
        (EnvironmentObject, EnvironmentObject) => EnvironmentObject,
        (TaggedValue, _) | (_, TaggedValue) => TaggedValue,
        (NonRoot, _) | (_, NonRoot) => TaggedValue,
        (HeapObject, EnvironmentObject) | (EnvironmentObject, HeapObject) => TaggedValue,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LirCall {
    pub origin: LoweringOrigin,
    pub result: Option<ValueId>,
    pub target: CallTarget,
    pub abi: CallAbi,
    pub args: Vec<ValueId>,
    pub host_wait: Option<HostWaitSite>,
    pub exception: ExceptionBehavior,
    pub allocation: AllocationBehavior,
    pub gc_point: Option<LirSafepoint>,
}

impl LirCall {
    pub fn visit_operands(&self, visit: &mut impl FnMut(ValueId)) {
        if let CallTarget::Indirect(value) = &self.target {
            visit(*value);
        }
        for value in &self.args {
            visit(*value);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LirSafepoint {
    pub id: SafepointId,
    pub kind: SafepointBehavior,
    pub origin: LoweringOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LirTerminator {
    pub kind: LirTerminatorKind,
}

impl LirTerminator {
    pub fn new(kind: LirTerminatorKind) -> Self {
        Self { kind }
    }

    pub fn visit_operands(&self, mut visit: impl FnMut(ValueId)) {
        self.kind.visit_operands(&mut visit);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LirTerminatorKind {
    Jump {
        target: BlockId,
        is_loop_backedge: bool,
    },
    Branch {
        condition: ValueId,
        then_target: BlockId,
        else_target: BlockId,
    },
    Return {
        value: Option<ValueId>,
    },
    Throw {
        value: ValueId,
    },
}

impl LirTerminatorKind {
    pub fn visit_operands(&self, visit: &mut impl FnMut(ValueId)) {
        match self {
            Self::Jump { .. } => {}
            Self::Branch { condition, .. } => visit(*condition),
            Self::Return { value } => {
                if let Some(value) = value {
                    visit(*value);
                }
            }
            Self::Throw { value } => visit(*value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AllocationBehavior, AllocationFamily, AllocationSiteId, BlockId, CallAbi, CallTarget,
        ExceptionBehavior, GuardFailureAction, LirBlock, LirCall, LirFunction, LirInstruction,
        LirTerminator, LirTerminatorKind, LirValueGcKind, LoweringOrigin, RuntimeHelperId,
        SafepointBehavior, SafepointId, ValueId, ValueRefinement, collect_lir_value_gc_kinds,
    };

    #[test]
    fn lir_value_gc_kinds_track_tagged_and_raw_managed_results() {
        let block = BlockId::new(0);
        let function = LirFunction {
            name: "gc_kinds".to_string(),
            entry: block,
            environment: super::EnvironmentContract::default(),
            blocks: vec![LirBlock {
                id: block,
                instructions: vec![
                    LirInstruction::LoadArgument {
                        result: ValueId::new(1),
                        index: 0,
                    },
                    LirInstruction::Allocate {
                        result: ValueId::new(2),
                        site: AllocationSiteId::new(7),
                        family: AllocationFamily::Object,
                    },
                    LirInstruction::MaterializeEnvironment {
                        result: ValueId::new(3),
                        shape_id: 9,
                    },
                    LirInstruction::GuardRefinement {
                        origin: LoweringOrigin::instruction(block, 3),
                        result: ValueId::new(4),
                        value: ValueId::new(1),
                        refinement: ValueRefinement::HeapObject,
                        failure: GuardFailureAction::SideExitSlowPath,
                    },
                    LirInstruction::ConstantI32 {
                        result: ValueId::new(5),
                        value: 42,
                    },
                    LirInstruction::Call(LirCall {
                        origin: LoweringOrigin::instruction(block, 5),
                        result: Some(ValueId::new(6)),
                        target: CallTarget::RuntimeHelper(RuntimeHelperId::new(11)),
                        abi: CallAbi::RuntimeSafepoint,
                        args: vec![ValueId::new(1)],
                        host_wait: None,
                        exception: ExceptionBehavior::Infallible,
                        allocation: AllocationBehavior::None,
                        gc_point: Some(super::LirSafepoint {
                            id: SafepointId::new(1),
                            kind: SafepointBehavior::Call,
                            origin: LoweringOrigin::instruction(block, 5),
                        }),
                    }),
                ],
                terminator: LirTerminator::new(LirTerminatorKind::Return {
                    value: Some(ValueId::new(6)),
                }),
            }],
        };

        let kinds = collect_lir_value_gc_kinds(&function);

        assert_eq!(kinds.get(&ValueId::new(1)), Some(&LirValueGcKind::TaggedValue));
        assert_eq!(kinds.get(&ValueId::new(2)), Some(&LirValueGcKind::HeapObject));
        assert_eq!(
            kinds.get(&ValueId::new(3)),
            Some(&LirValueGcKind::EnvironmentObject)
        );
        assert_eq!(kinds.get(&ValueId::new(4)), Some(&LirValueGcKind::HeapObject));
        assert_eq!(kinds.get(&ValueId::new(5)), Some(&LirValueGcKind::NonRoot));
        assert_eq!(kinds.get(&ValueId::new(6)), Some(&LirValueGcKind::TaggedValue));
    }

    #[test]
    fn lir_value_gc_kinds_resolve_merge_values_from_inputs() {
        let function = LirFunction {
            name: "merge_gc_kinds".to_string(),
            entry: BlockId::new(0),
            environment: super::EnvironmentContract::default(),
            blocks: vec![
                LirBlock {
                    id: BlockId::new(0),
                    instructions: vec![
                        LirInstruction::ConstantI32 {
                            result: ValueId::new(1),
                            value: 0,
                        },
                        LirInstruction::ConstantI32 {
                            result: ValueId::new(2),
                            value: 1,
                        },
                    ],
                    terminator: LirTerminator::new(LirTerminatorKind::Branch {
                        condition: ValueId::new(1),
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    }),
                },
                LirBlock {
                    id: BlockId::new(1),
                    instructions: vec![LirInstruction::Allocate {
                        result: ValueId::new(3),
                        site: AllocationSiteId::new(11),
                        family: AllocationFamily::Object,
                    }],
                    terminator: LirTerminator::new(LirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    }),
                },
                LirBlock {
                    id: BlockId::new(2),
                    instructions: vec![LirInstruction::MaterializeEnvironment {
                        result: ValueId::new(4),
                        shape_id: 17,
                    }],
                    terminator: LirTerminator::new(LirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    }),
                },
                LirBlock {
                    id: BlockId::new(3),
                    instructions: vec![
                        LirInstruction::MergeValue {
                            result: ValueId::new(5),
                            inputs: vec![
                                (BlockId::new(1), ValueId::new(3)),
                                (BlockId::new(2), ValueId::new(4)),
                            ],
                        },
                        LirInstruction::MergeValue {
                            result: ValueId::new(6),
                            inputs: vec![
                                (BlockId::new(1), ValueId::new(1)),
                                (BlockId::new(2), ValueId::new(2)),
                            ],
                        },
                    ],
                    terminator: LirTerminator::new(LirTerminatorKind::Return {
                        value: Some(ValueId::new(5)),
                    }),
                },
            ],
        };

        let kinds = collect_lir_value_gc_kinds(&function);

        assert_eq!(kinds.get(&ValueId::new(5)), Some(&LirValueGcKind::TaggedValue));
        assert_eq!(kinds.get(&ValueId::new(6)), Some(&LirValueGcKind::NonRoot));
    }
}
