use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

use crate::frontend::checker::{
    CheckedBoundsCheckEvidenceKind, CheckedCallTargetEvidenceKind, CheckedMemberSlotEvidenceKind,
    CheckedSourceArrayRepresentationKind, CheckedType, IndexedLengthMetadataKind,
    ReceiverMethodProofKind,
    ReceiverPropertyProofKind, ReceiverSlotGuardRequirement, TrackedTypeSet,
};
use crate::frontend::{
    CheckedCallTargetLowering, CheckedSource, ParsedSource, ReceiverMethodSlotGuard, SourceText,
    SymbolId, TextSpan,
};
use crate::frontend::{GreenElement, GreenNode, GreenToken, SyntaxNodeKind, TokenKind};
use crate::runtime::call_dispatch::MAX_CALL_ADAPTER_ARGUMENTS;
use crate::runtime::gc::handle_scope::UNDEFINED_VALUE;
use crate::runtime::node_builtins::{
    NodeBuiltinValueDescriptor, native_package_descriptor, node_builtin_module_descriptor,
};
use crate::runtime::source_helpers::{
    SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN, SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC,
    SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64, SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32,
    SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL, SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE,
    SOURCE_RUNTIME_HELPER_AWAIT_VALUE, SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_ARRAY_POP, SOURCE_RUNTIME_HELPER_ARRAY_JOIN,
    SOURCE_RUNTIME_HELPER_ARRAY_SLICE, SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES,
    SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF, SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY,
    SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG, SOURCE_RUNTIME_HELPER_CREATE_VTHREAD,
    SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER, SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW,
    SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY,
    SOURCE_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
    SOURCE_RUNTIME_HELPER_DIRECT_EVAL, SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR,
    SOURCE_RUNTIME_HELPER_DYNAMIC_ADD,
    SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL,
    SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL, SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
    SOURCE_RUNTIME_HELPER_NUMBER_ADD, SOURCE_RUNTIME_HELPER_NUMBER_DIV,
    SOURCE_RUNTIME_HELPER_NUMBER_EQ, SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32,
    SOURCE_RUNTIME_HELPER_NUMBER_GE, SOURCE_RUNTIME_HELPER_NUMBER_GT,
    SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY, SOURCE_RUNTIME_HELPER_NUMBER_LE,
    SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE, SOURCE_RUNTIME_HELPER_NUMBER_LT,
    SOURCE_RUNTIME_HELPER_NUMBER_MUL, SOURCE_RUNTIME_HELPER_NUMBER_NE,
    SOURCE_RUNTIME_HELPER_NUMERIC_GE, SOURCE_RUNTIME_HELPER_NUMERIC_GT,
    SOURCE_RUNTIME_HELPER_NUMERIC_LE, SOURCE_RUNTIME_HELPER_NUMERIC_LT,
    SOURCE_RUNTIME_HELPER_NUMBER_NEGATE, SOURCE_RUNTIME_HELPER_NUMBER_REM,
    SOURCE_RUNTIME_HELPER_NUMBER_SUB,
    SOURCE_RUNTIME_HELPER_PROMISE_ALL, SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
    SOURCE_RUNTIME_HELPER_STRING_CONCAT,
    SOURCE_RUNTIME_HELPER_STRING_CHAR_AT, SOURCE_RUNTIME_HELPER_STRING_SLICE,
    SOURCE_RUNTIME_HELPER_STRING_SUBSTRING, SOURCE_RUNTIME_HELPER_STRING_INCLUDES,
    SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH, SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH,
    SOURCE_RUNTIME_HELPER_STRING_INDEX_OF, SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE,
    SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE, SOURCE_RUNTIME_HELPER_STRING_TRIM,
    SOURCE_RUNTIME_HELPER_STRING_EQUAL, SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL,
    SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH, SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
    SOURCE_TYPED_ARRAY_KIND_BIGINT64, SOURCE_TYPED_ARRAY_KIND_BIGUINT64,
    SOURCE_TYPED_ARRAY_KIND_FLOAT32, SOURCE_TYPED_ARRAY_KIND_FLOAT64,
    SOURCE_TYPED_ARRAY_KIND_INT8, SOURCE_TYPED_ARRAY_KIND_INT16,
    SOURCE_TYPED_ARRAY_KIND_INT32, SOURCE_TYPED_ARRAY_KIND_UINT8,
    SOURCE_TYPED_ARRAY_KIND_UINT8_CLAMPED, SOURCE_TYPED_ARRAY_KIND_UINT16,
    SOURCE_TYPED_ARRAY_KIND_UINT32,
    SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
};

use super::ir::{
    AllocationBehavior, AllocationFamily, AllocationSiteId, BlockId, CallAbi, CallTarget,
    DebugFrame, DebugLocation, DebugSite, EffectBundle, EnvironmentContract, EnvironmentSlotId,
    F64BinaryOp, F64CompareOp, FieldId, HeapEdgeKind, HirBlock, HirFunction, HirOperation,
    HirOperationKind, HirTerminator, HirTerminatorKind, I32BinaryOp, MemoryLocation,
    RuntimeHelperId, SafepointBehavior, ValueId, VersionTokenId, WriteBarrierPlan,
};

pub const FRONTEND_RUNTIME_HELPER_SET_PROTOTYPE: RuntimeHelperId = RuntimeHelperId::new(4001);
pub const FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTY: RuntimeHelperId = RuntimeHelperId::new(4002);
pub const FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTIES: RuntimeHelperId = RuntimeHelperId::new(4003);
pub const FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY: RuntimeHelperId = RuntimeHelperId::new(4004);
pub const FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY: RuntimeHelperId =
    RuntimeHelperId::new(4005);
pub const FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY: RuntimeHelperId =
    RuntimeHelperId::new(4006);
pub const FRONTEND_RUNTIME_HELPER_IS_NULLISH: RuntimeHelperId = RuntimeHelperId::new(4007);
pub const FRONTEND_RUNTIME_HELPER_IS_UNDEFINED: RuntimeHelperId = RuntimeHelperId::new(4009);
pub const FRONTEND_RUNTIME_HELPER_ARRAY_REST: RuntimeHelperId = RuntimeHelperId::new(4010);
pub const FRONTEND_RUNTIME_HELPER_OBJECT_REST: RuntimeHelperId = RuntimeHelperId::new(4011);
pub const FRONTEND_RUNTIME_HELPER_ARRAY_LENGTH: RuntimeHelperId = RuntimeHelperId::new(4012);
pub const FRONTEND_RUNTIME_HELPER_IS_SOURCE_ARRAY: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY);
pub const FRONTEND_RUNTIME_HELPER_TYPED_ARRAY_LENGTH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH);
pub const FRONTEND_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT: RuntimeHelperId = RuntimeHelperId::new(4014);
pub const FRONTEND_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_STORE_ARRAY_ELEMENT: RuntimeHelperId = RuntimeHelperId::new(4016);
pub const FRONTEND_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE: RuntimeHelperId =
    RuntimeHelperId::new(4018);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY: RuntimeHelperId =
    RuntimeHelperId::new(4019);
pub const FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT: RuntimeHelperId =
    RuntimeHelperId::new(4020);
pub const FRONTEND_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE: RuntimeHelperId =
    RuntimeHelperId::new(4021);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE: RuntimeHelperId =
    RuntimeHelperId::new(4022);
pub const FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR: RuntimeHelperId =
    RuntimeHelperId::new(4023);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR: RuntimeHelperId =
    RuntimeHelperId::new(4024);
pub const FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS: RuntimeHelperId =
    RuntimeHelperId::new(4025);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_GET: RuntimeHelperId = RuntimeHelperId::new(4026);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_SET: RuntimeHelperId = RuntimeHelperId::new(4027);
pub const FRONTEND_RUNTIME_HELPER_REFLECT_HAS: RuntimeHelperId = RuntimeHelperId::new(4028);
pub const FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT: RuntimeHelperId =
    RuntimeHelperId::new(4029);
pub const FRONTEND_RUNTIME_HELPER_STRING_LITERAL_VALUE: RuntimeHelperId = RuntimeHelperId::new(4030);
pub const FRONTEND_RUNTIME_HELPER_CREATE_CLASS: RuntimeHelperId = RuntimeHelperId::new(4031);
pub const FRONTEND_RUNTIME_HELPER_CONSTRUCT_CLASS: RuntimeHelperId = RuntimeHelperId::new(4032);
pub const FRONTEND_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE);
pub const FRONTEND_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL);
pub const FRONTEND_RUNTIME_HELPER_STORE_SOURCE_GLOBAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL);
pub const FRONTEND_RUNTIME_HELPER_CONSOLE_LOG: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CONSOLE_LOG);
pub const FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_0: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0);
pub const FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_2: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2);
pub const FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_3: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3);
pub const FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_4: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4);
pub const FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_ARRAY: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY);
pub const FRONTEND_RUNTIME_HELPER_CREATE_VTHREAD: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CREATE_VTHREAD);
pub const FRONTEND_RUNTIME_HELPER_CREATE_ARRAY_BUFFER: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER);
pub const FRONTEND_RUNTIME_HELPER_CREATE_DATA_VIEW: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW);
pub const FRONTEND_RUNTIME_HELPER_CREATE_TYPED_ARRAY: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY);
pub const FRONTEND_RUNTIME_HELPER_DIRECT_EVAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DIRECT_EVAL);
pub const FRONTEND_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR);
pub const FRONTEND_RUNTIME_HELPER_ARRAY_PUSH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_ARRAY_PUSH);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH);
pub const FRONTEND_RUNTIME_HELPER_STRING_ARRAY_LENGTH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH);
pub const FRONTEND_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH);
pub const FRONTEND_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_ARRAY_PUSH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH);
pub const FRONTEND_RUNTIME_HELPER_STRING_ARRAY_PUSH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH);
pub const FRONTEND_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH);
pub const FRONTEND_RUNTIME_HELPER_SET_ARRAY_POLICY: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY);
pub const FRONTEND_RUNTIME_HELPER_VTHREAD_RUN_ARRAY: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY);
pub const FRONTEND_RUNTIME_HELPER_PROMISE_ALL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_PROMISE_ALL);
pub const FRONTEND_RUNTIME_HELPER_AWAIT_VALUE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_AWAIT_VALUE);
pub const FRONTEND_RUNTIME_HELPER_STRING_EQUAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_EQUAL);
pub const FRONTEND_RUNTIME_HELPER_STRING_NOT_EQUAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL);
pub const FRONTEND_RUNTIME_HELPER_STRING_CONCAT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_CONCAT);
pub const FRONTEND_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL);
pub const FRONTEND_RUNTIME_HELPER_DYNAMIC_ADD: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DYNAMIC_ADD);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_FROM_I32: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_LITERAL_VALUE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_ADD: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_ADD);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_SUB: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_SUB);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_MUL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_MUL);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_DIV: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_DIV);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_REM: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_REM);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_EQ: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_EQ);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_NE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_NE);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_LT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_LT);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_LE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_LE);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_GT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_GT);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_GE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_GE);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_NEGATE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_NEGATE);
pub const FRONTEND_RUNTIME_HELPER_NUMBER_IS_TRUTHY: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY);
pub const FRONTEND_RUNTIME_HELPER_NUMERIC_LT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMERIC_LT);
pub const FRONTEND_RUNTIME_HELPER_NUMERIC_LE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMERIC_LE);
pub const FRONTEND_RUNTIME_HELPER_NUMERIC_GT: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMERIC_GT);
pub const FRONTEND_RUNTIME_HELPER_NUMERIC_GE: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_NUMERIC_GE);
pub const FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DATA_VIEW_GET);
pub const FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DATA_VIEW_SET);
pub const FRONTEND_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL);
pub const FRONTEND_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL);
pub const FRONTEND_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL: RuntimeHelperId =
    RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceConsoleLogArgumentKind {
    NumberI32,
    NumberF64,
    StringValue,
    Boolean,
    Dynamic,
}

impl SourceConsoleLogArgumentKind {
    const fn code(self) -> u32 {
        match self {
            Self::NumberI32 => SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32,
            Self::NumberF64 => SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64,
            Self::StringValue => SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE,
            Self::Boolean => SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN,
            Self::Dynamic => SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceTypedArrayPolicy {
    Number,
    String,
    Boolean,
    ExactObject(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceEqualityLoweringKind {
    BinaryI32(I32BinaryOp),
    CompareF64(F64CompareOp),
    RuntimeHelper(RuntimeHelperId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceNumberBinaryLoweringKind {
    Arithmetic(F64BinaryOp),
    Compare(F64CompareOp),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceNumberWord32ResultKind {
    Signed,
    Unsigned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceNumberWord32Lowering {
    op: I32BinaryOp,
    result: SourceNumberWord32ResultKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontendMemberSlotBindingKind {
    Method(ReceiverMethodProofKind),
    Property(ReceiverPropertyProofKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontendMemberSlotBinding {
    pub receiver_type: SymbolId,
    pub member_name: String,
    pub kind: FrontendMemberSlotBindingKind,
    pub slot_guard: ReceiverMethodSlotGuard,
}

impl FrontendMemberSlotBinding {
    pub fn new(
        receiver_type: SymbolId,
        member_name: impl Into<String>,
        proof_kind: ReceiverMethodProofKind,
        slot_guard: ReceiverMethodSlotGuard,
    ) -> Self {
        Self {
            receiver_type,
            member_name: member_name.into(),
            kind: FrontendMemberSlotBindingKind::Method(proof_kind),
            slot_guard,
        }
    }

    pub fn property(
        receiver_type: SymbolId,
        member_name: impl Into<String>,
        proof_kind: ReceiverPropertyProofKind,
        slot_guard: ReceiverMethodSlotGuard,
    ) -> Self {
        Self {
            receiver_type,
            member_name: member_name.into(),
            kind: FrontendMemberSlotBindingKind::Property(proof_kind),
            slot_guard,
        }
    }
}

impl FrontendMemberSlotBindingKind {
    const fn required_slot_guard_kind(self) -> crate::frontend::ReceiverMethodSlotGuardKind {
        match self {
            Self::Method(proof_kind) => proof_kind.required_slot_guard(),
            Self::Property(proof_kind) => proof_kind.required_slot_guard(),
        }
    }

    const fn passes_call_receiver(self) -> bool {
        matches!(
            self,
            Self::Method(
                ReceiverMethodProofKind::ClassMethod | ReceiverMethodProofKind::InterfaceMethod
            )
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontendCallSiteLowering {
    ExactLocal {
        span: TextSpan,
        callee: ValueId,
    },
    GuardedReceiverMethod {
        span: TextSpan,
        callee: ValueId,
        receiver_type: SymbolId,
        member_name: String,
        slot_guard: ReceiverMethodSlotGuard,
    },
}

impl FrontendCallSiteLowering {
    pub const fn span(&self) -> TextSpan {
        match self {
            Self::ExactLocal { span, .. } | Self::GuardedReceiverMethod { span, .. } => *span,
        }
    }

    pub const fn callee(&self) -> ValueId {
        match self {
            Self::ExactLocal { callee, .. } | Self::GuardedReceiverMethod { callee, .. } => *callee,
        }
    }

    pub const fn slot_guard(&self) -> Option<ReceiverMethodSlotGuard> {
        match self {
            Self::ExactLocal { .. } => None,
            Self::GuardedReceiverMethod { slot_guard, .. } => Some(*slot_guard),
        }
    }

    pub fn with_target(&self, target: super::ir::KnownCallTarget) -> CheckedCallTargetLowering {
        match self {
            Self::ExactLocal { span, callee } => {
                CheckedCallTargetLowering::exact_local(*span, *callee, target)
            }
            Self::GuardedReceiverMethod {
                span,
                callee,
                slot_guard,
                ..
            } => CheckedCallTargetLowering::guarded_receiver_method(
                *span,
                *callee,
                target,
                *slot_guard,
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredFrontendFunction {
    pub hir: HirFunction,
    pub call_sites: Vec<FrontendCallSiteLowering>,
    pub allocated_objects: Vec<FrontendAllocatedObjectLayout>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontendObjectFieldStorageKind {
    TaggedValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontendObjectFieldLayout {
    pub field_id: u32,
    pub name: String,
    pub storage_kind: FrontendObjectFieldStorageKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontendAllocatedObjectLayout {
    pub allocation_site: AllocationSiteId,
    pub family: AllocationFamily,
    pub debug_name: String,
    pub fields: Vec<FrontendObjectFieldLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontendStringLiteralPool {
    literals: BTreeMap<String, u32>,
    next_id: u32,
}

impl FrontendStringLiteralPool {
    pub fn new() -> Self {
        Self {
            literals: BTreeMap::new(),
            next_id: 1 << 30,
        }
    }

    pub fn with_starting_id(next_id: u32) -> Self {
        Self {
            literals: BTreeMap::new(),
            next_id,
        }
    }

    pub fn register_existing(&mut self, literal: impl Into<String>, id: u32) {
        let literal = literal.into();
        self.literals.insert(literal, id);
    }

    pub fn intern(&mut self, literal: &str) -> u32 {
        if let Some(id) = self.literals.get(literal).copied() {
            return id;
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("source string literal ids should not overflow u32");
        self.literals.insert(literal.to_string(), id);
        id
    }

    pub fn entries(&self) -> Vec<(u32, String)> {
        let mut entries = self
            .literals
            .iter()
            .map(|(literal, id)| (*id, literal.clone()))
            .collect::<Vec<_>>();
        entries.sort_by_key(|(id, _)| *id);
        entries
    }
}

impl Default for FrontendStringLiteralPool {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FrontendEnvironmentBinding {
    pub symbol: SymbolId,
    pub slot: EnvironmentSlotId,
}

impl FrontendEnvironmentBinding {
    pub const fn new(symbol: SymbolId, slot: EnvironmentSlotId) -> Self {
        Self { symbol, slot }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrontendSyntheticParameterBinding {
    pub symbol: SymbolId,
    pub index: usize,
    pub span: TextSpan,
}

impl FrontendSyntheticParameterBinding {
    pub const fn new(symbol: SymbolId, index: usize, span: TextSpan) -> Self {
        Self {
            symbol,
            index,
            span,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrontendEnvironmentLayout {
    pub lexical_shape_id: Option<u32>,
    pub direct_eval_visible: bool,
    pub cross_vthread_shared: bool,
    pub bindings: Vec<FrontendEnvironmentBinding>,
}

impl FrontendEnvironmentLayout {
    pub fn new(
        lexical_shape_id: Option<u32>,
        direct_eval_visible: bool,
        cross_vthread_shared: bool,
        bindings: Vec<FrontendEnvironmentBinding>,
    ) -> Self {
        Self {
            lexical_shape_id,
            direct_eval_visible,
            cross_vthread_shared,
            bindings,
        }
    }

    fn contract(&self) -> EnvironmentContract {
        let mut lifted_slots = self
            .bindings
            .iter()
            .map(|binding| binding.slot)
            .collect::<Vec<_>>();
        lifted_slots.sort();
        lifted_slots.dedup();
        EnvironmentContract {
            lexical_shape_id: self.lexical_shape_id,
            direct_eval_visible: self.direct_eval_visible,
            cross_vthread_shared: self.cross_vthread_shared,
            lifted_slots,
        }
    }

    fn ambient_slots(&self) -> BTreeMap<SymbolId, EnvironmentSlotId> {
        self.bindings
            .iter()
            .map(|binding| (binding.symbol, binding.slot))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontendLoweringError {
    FunctionNotFound {
        function_name: String,
    },
    UnsupportedStatement {
        function_name: String,
        kind: SyntaxNodeKind,
        span: TextSpan,
    },
    UnsupportedExpression {
        function_name: String,
        kind: SyntaxNodeKind,
        span: TextSpan,
    },
    UnsupportedBinding {
        function_name: String,
        kind: SyntaxNodeKind,
        span: TextSpan,
    },
    MissingFunctionBody {
        function_name: String,
        span: TextSpan,
    },
    MissingMemberSlotBinding {
        function_name: String,
        span: TextSpan,
        receiver_type: SymbolId,
        member_name: String,
        kind: FrontendMemberSlotBindingKind,
        guard_requirement: ReceiverSlotGuardRequirement,
    },
    UnknownIdentifier {
        function_name: String,
        span: TextSpan,
        name: String,
    },
    InvalidSourceLocation {
        function_name: String,
        span: TextSpan,
    },
}

impl fmt::Display for FrontendLoweringError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FunctionNotFound { function_name } => {
                write!(
                    formatter,
                    "frontend function `{function_name}` was not found"
                )
            }
            Self::UnsupportedStatement {
                function_name,
                kind,
                ..
            } => write!(
                formatter,
                "frontend lowering for `{function_name}` does not yet support statement kind {kind:?}"
            ),
            Self::UnsupportedExpression {
                function_name,
                kind,
                ..
            } => write!(
                formatter,
                "frontend lowering for `{function_name}` does not yet support expression kind {kind:?}"
            ),
            Self::UnsupportedBinding {
                function_name,
                kind,
                ..
            } => write!(
                formatter,
                "frontend lowering for `{function_name}` does not yet support binding kind {kind:?}"
            ),
            Self::MissingFunctionBody { function_name, .. } => write!(
                formatter,
                "frontend function `{function_name}` does not have a lowerable block body"
            ),
            Self::MissingMemberSlotBinding {
                function_name,
                receiver_type,
                member_name,
                kind,
                guard_requirement,
                ..
            } => write!(
                formatter,
                "frontend lowering for `{function_name}` is missing a member slot binding for receiver symbol {} member `{member_name}` kind {:?} with required prototype_guard={} descriptor_guard={}",
                receiver_type.raw(),
                kind,
                guard_requirement.prototype_version,
                guard_requirement.descriptor_version
            ),
            Self::UnknownIdentifier {
                function_name,
                name,
                ..
            } => write!(
                formatter,
                "frontend lowering for `{function_name}` cannot resolve identifier `{name}` to a lowered local or parameter"
            ),
            Self::InvalidSourceLocation { function_name, .. } => write!(
                formatter,
                "frontend lowering for `{function_name}` could not convert a source span into a debug location"
            ),
        }
    }
}

impl std::error::Error for FrontendLoweringError {}

pub fn lower_frontend_function_to_hir(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    let function =
        find_named_function(parsed.root.as_ref(), source, function_name).ok_or_else(|| {
            FrontendLoweringError::FunctionNotFound {
                function_name: function_name.to_string(),
            }
        })?;
    lower_frontend_function_node_to_hir_with_context_from_root(
        source,
        parsed.root.as_ref(),
        checked,
        function_name,
        function,
        member_slots,
        function_is_strict(
            function,
            source,
            root_is_strict(parsed.root.as_ref(), source),
        ),
    )
}

pub fn lower_frontend_function_node_to_hir(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    function: &GreenNode,
    member_slots: &[FrontendMemberSlotBinding],
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    lower_frontend_function_node_to_hir_with_context(
        source,
        checked,
        function_name,
        function,
        member_slots,
        function_is_strict(function, source, false),
    )
}

pub(crate) fn lower_frontend_function_node_to_hir_with_context(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    function: &GreenNode,
    member_slots: &[FrontendMemberSlotBinding],
    strict_mode: bool,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    lower_frontend_function_with_visible_class_plans(
        FrontendFunctionLowerer::new(source, checked, function_name, member_slots, strict_mode)
            .with_async_lowering(function_is_async(function, source)),
        None,
        function,
    )
}

pub(crate) fn lower_frontend_function_node_to_hir_with_context_from_root(
    source: &SourceText,
    root: &GreenNode,
    checked: &CheckedSource,
    function_name: &str,
    function: &GreenNode,
    member_slots: &[FrontendMemberSlotBinding],
    strict_mode: bool,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    lower_frontend_function_with_visible_class_plans(
        FrontendFunctionLowerer::new(source, checked, function_name, member_slots, strict_mode)
            .with_async_lowering(function_is_async(function, source)),
        Some(root),
        function,
    )
}

pub fn lower_frontend_function_to_hir_with_string_pool(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    let function =
        find_named_function(parsed.root.as_ref(), source, function_name).ok_or_else(|| {
            FrontendLoweringError::FunctionNotFound {
                function_name: function_name.to_string(),
            }
        })?;
    let managed_function_values = BTreeMap::new();
    let source_global_slots = BTreeMap::new();
    let source_import_namespace_modules = BTreeMap::new();
    let managed_top_level_function_symbols = BTreeMap::new();
    lower_frontend_function_node_to_hir_with_string_pool_with_context_from_root(
        source,
        parsed.root.as_ref(),
        checked,
        function_name,
        function,
        member_slots,
        string_literal_pool,
        function_is_strict(
            function,
            source,
            root_is_strict(parsed.root.as_ref(), source),
        ),
        &managed_function_values,
        None,
        false,
        &source_global_slots,
        &source_import_namespace_modules,
        &managed_top_level_function_symbols,
    )
}

pub fn lower_frontend_function_node_to_hir_with_string_pool(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    function: &GreenNode,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    lower_frontend_function_node_to_hir_with_string_pool_with_context(
        source,
        checked,
        function_name,
        function,
        member_slots,
        string_literal_pool,
        function_is_strict(function, source, false),
    )
}

pub(crate) fn lower_frontend_function_node_to_hir_with_string_pool_with_context(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    function: &GreenNode,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    strict_mode: bool,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    lower_frontend_function_with_visible_class_plans(
        FrontendFunctionLowerer::new_with_string_pool(
            source,
            checked,
            function_name,
            member_slots,
            string_literal_pool,
            strict_mode,
        )
        .with_async_lowering(function_is_async(function, source)),
        None,
        function,
    )
}

pub(crate) fn lower_frontend_function_node_to_hir_with_string_pool_with_context_from_root(
    source: &SourceText,
    root: &GreenNode,
    checked: &CheckedSource,
    function_name: &str,
    function: &GreenNode,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    strict_mode: bool,
    managed_function_values: &BTreeMap<u64, u32>,
    receiver_type: Option<SymbolId>,
    has_receiver_parameter: bool,
    source_global_slots: &BTreeMap<SymbolId, u32>,
    source_import_namespace_modules: &BTreeMap<SymbolId, String>,
    managed_top_level_function_symbols: &BTreeMap<SymbolId, u32>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    lower_frontend_function_with_visible_class_plans(
        FrontendFunctionLowerer::new_with_string_pool(
            source,
            checked,
            function_name,
            member_slots,
            string_literal_pool,
            strict_mode,
        )
        .with_managed_function_values(managed_function_values)
        .with_source_global_slots(source_global_slots)
        .with_source_import_namespace_modules(source_import_namespace_modules)
        .with_managed_top_level_function_symbols(managed_top_level_function_symbols)
        .with_receiver_parameter(receiver_type, has_receiver_parameter)
        .with_async_lowering(function_is_async(function, source)),
        Some(root),
        function,
    )
}

pub fn lower_frontend_script_to_hir(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    FrontendFunctionLowerer::new(
        source,
        checked,
        function_name,
        member_slots,
        root_is_strict(parsed.root.as_ref(), source),
    )
    .with_async_lowering(root_has_top_level_await(parsed.root.as_ref()))
    .lower_script(parsed.root.as_ref())
}

pub fn lower_frontend_script_to_hir_with_environment(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
    environment: Option<&FrontendEnvironmentLayout>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    FrontendFunctionLowerer::new_with_environment(
        source,
        checked,
        function_name,
        member_slots,
        root_is_strict(parsed.root.as_ref(), source),
        environment,
        &[],
    )
    .with_async_lowering(root_has_top_level_await(parsed.root.as_ref()))
    .lower_script(parsed.root.as_ref())
}

pub(crate) fn lower_frontend_script_to_hir_with_dynamic_bindings(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
    environment: Option<&FrontendEnvironmentLayout>,
    synthetic_parameters: &[FrontendSyntheticParameterBinding],
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    FrontendFunctionLowerer::new_with_environment(
        source,
        checked,
        function_name,
        member_slots,
        root_is_strict(parsed.root.as_ref(), source),
        environment,
        synthetic_parameters,
    )
    .with_async_lowering(root_has_top_level_await(parsed.root.as_ref()))
    .lower_script(parsed.root.as_ref())
}

pub(crate) fn lower_frontend_script_to_hir_with_string_pool_with_dynamic_bindings_and_source_globals(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    environment: Option<&FrontendEnvironmentLayout>,
    synthetic_parameters: &[FrontendSyntheticParameterBinding],
    source_global_slots: &BTreeMap<SymbolId, u32>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    FrontendFunctionLowerer::new_with_environment(
        source,
        checked,
        function_name,
        member_slots,
        root_is_strict(parsed.root.as_ref(), source),
        environment,
        synthetic_parameters,
    )
    .with_string_literal_pool(string_literal_pool)
    .with_source_global_slots(source_global_slots)
    .with_async_lowering(root_has_top_level_await(parsed.root.as_ref()))
    .lower_script(parsed.root.as_ref())
}

pub fn lower_frontend_script_to_hir_with_string_pool(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    managed_function_values: &BTreeMap<u64, u32>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    let source_global_slots = BTreeMap::new();
    let source_import_namespace_modules = BTreeMap::new();
    let managed_top_level_function_symbols = BTreeMap::new();
    lower_frontend_script_to_hir_with_string_pool_with_source_globals(
        source,
        parsed,
        checked,
        function_name,
        member_slots,
        string_literal_pool,
        managed_function_values,
        &source_global_slots,
        &source_import_namespace_modules,
        &managed_top_level_function_symbols,
    )
}

pub(crate) fn lower_frontend_script_to_hir_with_string_pool_with_source_globals(
    source: &SourceText,
    parsed: &ParsedSource,
    checked: &CheckedSource,
    function_name: &str,
    member_slots: &[FrontendMemberSlotBinding],
    string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    managed_function_values: &BTreeMap<u64, u32>,
    source_global_slots: &BTreeMap<SymbolId, u32>,
    source_import_namespace_modules: &BTreeMap<SymbolId, String>,
    managed_top_level_function_symbols: &BTreeMap<SymbolId, u32>,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    FrontendFunctionLowerer::new_with_string_pool(
        source,
        checked,
        function_name,
        member_slots,
        string_literal_pool,
        root_is_strict(parsed.root.as_ref(), source),
    )
    .with_managed_function_values(managed_function_values)
    .with_source_global_slots(source_global_slots)
    .with_source_import_namespace_modules(source_import_namespace_modules)
    .with_managed_top_level_function_symbols(managed_top_level_function_symbols)
    .with_async_lowering(root_has_top_level_await(parsed.root.as_ref()))
    .lower_script(parsed.root.as_ref())
}

struct FrontendFunctionLowerer<'a> {
    source: &'a SourceText,
    checked: &'a CheckedSource,
    function_name: &'a str,
    member_slots: &'a [FrontendMemberSlotBinding],
    strict_mode: bool,
    string_literal_pool: Option<Rc<RefCell<FrontendStringLiteralPool>>>,
    locals: LocalBindings,
    ambient_slots: BTreeMap<SymbolId, EnvironmentSlotId>,
    source_global_slots: BTreeMap<SymbolId, u32>,
    source_import_namespace_modules: BTreeMap<SymbolId, String>,
    synthetic_parameters: Vec<FrontendSyntheticParameterBinding>,
    managed_function_values: BTreeMap<u64, u32>,
    managed_top_level_function_symbols: BTreeMap<SymbolId, u32>,
    has_receiver_parameter: bool,
    receiver_value: Option<ValueId>,
    receiver_type: Option<SymbolId>,
    environment_contract: EnvironmentContract,
    next_value: u32,
    next_block: u32,
    next_allocation_site: u32,
    blocks: Vec<HirBlock>,
    current_block: Option<BlockId>,
    current_operations: Vec<HirOperation>,
    call_sites: Vec<FrontendCallSiteLowering>,
    break_stack: Vec<BreakControlFrame>,
    loop_stack: Vec<LoopControlFrame>,
    pending_loop_labels: Vec<String>,
    class_plans: BTreeMap<SymbolId, FrontendClassPlan>,
    source_array_representations: BTreeMap<SymbolId, CheckedSourceArrayRepresentationKind>,
    allocated_objects: Vec<FrontendAllocatedObjectLayout>,
    named_property_ids: BTreeMap<String, i32>,
    next_named_property_id: i32,
    async_lowering: Option<FrontendAsyncLoweringState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrontendAsyncLoweringState {
    next_resume_point: u32,
}

struct LoweredCallCallee {
    value: ValueId,
    call_site: Option<FrontendCallSiteLowering>,
    receiver: Option<ValueId>,
}

#[derive(Clone, Copy)]
enum IndexedPropertyAccessKind {
    ArrayElement,
    NumberArrayElement,
    StringArrayElement,
    BooleanArrayElement,
    TypedArrayElement,
}

impl IndexedPropertyAccessKind {
    const fn from_metadata(metadata: IndexedLengthMetadataKind) -> Self {
        match metadata {
            IndexedLengthMetadataKind::ArrayObjectLength => Self::ArrayElement,
            IndexedLengthMetadataKind::TypedArrayElementLength => Self::TypedArrayElement,
        }
    }

    const fn from_source_array_representation(
        kind: CheckedSourceArrayRepresentationKind,
    ) -> Self {
        match kind {
            CheckedSourceArrayRepresentationKind::Number => Self::NumberArrayElement,
            CheckedSourceArrayRepresentationKind::String => Self::StringArrayElement,
            CheckedSourceArrayRepresentationKind::Boolean => Self::BooleanArrayElement,
        }
    }

    const fn is_source_array(self) -> bool {
        !matches!(self, Self::TypedArrayElement)
    }

    const fn load_helper(self) -> RuntimeHelperId {
        match self {
            Self::ArrayElement => FRONTEND_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
            Self::NumberArrayElement => FRONTEND_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT,
            Self::StringArrayElement => FRONTEND_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT,
            Self::BooleanArrayElement => FRONTEND_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
            Self::TypedArrayElement => FRONTEND_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
        }
    }

    const fn store_helper(self) -> RuntimeHelperId {
        match self {
            Self::ArrayElement => FRONTEND_RUNTIME_HELPER_STORE_ARRAY_ELEMENT,
            Self::NumberArrayElement => FRONTEND_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT,
            Self::StringArrayElement => FRONTEND_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT,
            Self::BooleanArrayElement => FRONTEND_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
            Self::TypedArrayElement => FRONTEND_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
        }
    }
}

const fn source_array_length_helper_for_representation(
    kind: CheckedSourceArrayRepresentationKind,
) -> RuntimeHelperId {
    match kind {
        CheckedSourceArrayRepresentationKind::Number => FRONTEND_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH,
        CheckedSourceArrayRepresentationKind::String => FRONTEND_RUNTIME_HELPER_STRING_ARRAY_LENGTH,
        CheckedSourceArrayRepresentationKind::Boolean => {
            FRONTEND_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
        }
    }
}

const fn source_array_push_helper_for_representation(
    kind: CheckedSourceArrayRepresentationKind,
) -> RuntimeHelperId {
    match kind {
        CheckedSourceArrayRepresentationKind::Number => FRONTEND_RUNTIME_HELPER_NUMBER_ARRAY_PUSH,
        CheckedSourceArrayRepresentationKind::String => FRONTEND_RUNTIME_HELPER_STRING_ARRAY_PUSH,
        CheckedSourceArrayRepresentationKind::Boolean => {
            FRONTEND_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH
        }
    }
}

const fn source_array_representation_for_policy(
    policy: &SourceTypedArrayPolicy,
) -> Option<CheckedSourceArrayRepresentationKind> {
    match policy {
        SourceTypedArrayPolicy::Number => Some(CheckedSourceArrayRepresentationKind::Number),
        SourceTypedArrayPolicy::String => Some(CheckedSourceArrayRepresentationKind::String),
        SourceTypedArrayPolicy::Boolean => Some(CheckedSourceArrayRepresentationKind::Boolean),
        SourceTypedArrayPolicy::ExactObject(_) => None,
    }
}

const fn source_array_push_helper_for_policy(
    policy: &SourceTypedArrayPolicy,
) -> RuntimeHelperId {
    match policy {
        SourceTypedArrayPolicy::Number => FRONTEND_RUNTIME_HELPER_NUMBER_ARRAY_PUSH,
        SourceTypedArrayPolicy::String => FRONTEND_RUNTIME_HELPER_STRING_ARRAY_PUSH,
        SourceTypedArrayPolicy::Boolean => FRONTEND_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
        SourceTypedArrayPolicy::ExactObject(_) => FRONTEND_RUNTIME_HELPER_ARRAY_PUSH,
    }
}

#[derive(Clone, Copy)]
enum LoweredPropertyAccess {
    Named(ValueId),
    Indexed {
        index: ValueId,
        kind: IndexedPropertyAccessKind,
    },
}

enum LoweredAssignmentMemberReference {
    DirectSlot {
        base: ValueId,
        slot_id: u32,
    },
    GuardedNamed {
        base: ValueId,
        member_name: String,
        slot_guard: ReceiverMethodSlotGuard,
    },
    Generic {
        base: ValueId,
        property: LoweredPropertyAccess,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FrontendClassPlan {
    debug_name: String,
    instance_slots: Vec<FrontendClassInstanceSlotPlan>,
}

impl FrontendClassPlan {
    fn requires_runtime_prototype(&self) -> bool {
        self.instance_slots.iter().any(|slot| {
            matches!(slot.initializer, FrontendClassSlotInitializer::ManagedFunction(_))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FrontendClassInstanceSlotPlan {
    name: String,
    slot_id: u32,
    storage_kind: FrontendObjectFieldStorageKind,
    initializer: FrontendClassSlotInitializer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FrontendClassSlotInitializer {
    Undefined,
    ManagedFunction(TextSpan),
    Expression(GreenNode),
}

type LocalBindings = BTreeMap<SymbolId, ValueId>;

struct BreakControlFrame {
    target: BlockId,
    exits: Vec<(BlockId, LocalBindings)>,
    supports_unlabeled: bool,
    labels: Vec<String>,
}

struct LoopControlFrame {
    continue_target: BlockId,
    continue_is_loop_backedge: bool,
    continue_exits: Vec<(BlockId, LocalBindings)>,
    labels: Vec<String>,
}

#[derive(Clone, Copy)]
struct PendingLoopMerge {
    operation_index: usize,
    symbol: SymbolId,
    result: ValueId,
}

impl<'a> FrontendFunctionLowerer<'a> {
    fn new(
        source: &'a SourceText,
        checked: &'a CheckedSource,
        function_name: &'a str,
        member_slots: &'a [FrontendMemberSlotBinding],
        strict_mode: bool,
    ) -> Self {
        Self {
            source,
            checked,
            function_name,
            member_slots,
            strict_mode,
            string_literal_pool: None,
            locals: LocalBindings::new(),
            ambient_slots: BTreeMap::new(),
            source_global_slots: BTreeMap::new(),
            source_import_namespace_modules: BTreeMap::new(),
            synthetic_parameters: Vec::new(),
            managed_function_values: BTreeMap::new(),
            managed_top_level_function_symbols: BTreeMap::new(),
            has_receiver_parameter: false,
            receiver_value: None,
            receiver_type: None,
            environment_contract: EnvironmentContract::default(),
            next_value: 1,
            next_block: 1,
            next_allocation_site: 1,
            blocks: Vec::new(),
            current_block: None,
            current_operations: Vec::new(),
            call_sites: Vec::new(),
            break_stack: Vec::new(),
            loop_stack: Vec::new(),
            pending_loop_labels: Vec::new(),
            class_plans: BTreeMap::new(),
            source_array_representations: BTreeMap::new(),
            allocated_objects: Vec::new(),
            named_property_ids: BTreeMap::new(),
            next_named_property_id: 1,
            async_lowering: None,
        }
    }

    fn new_with_environment(
        source: &'a SourceText,
        checked: &'a CheckedSource,
        function_name: &'a str,
        member_slots: &'a [FrontendMemberSlotBinding],
        strict_mode: bool,
        environment: Option<&FrontendEnvironmentLayout>,
        synthetic_parameters: &[FrontendSyntheticParameterBinding],
    ) -> Self {
        let mut lowerer = Self::new(source, checked, function_name, member_slots, strict_mode);
        if let Some(environment) = environment {
            lowerer.ambient_slots = environment.ambient_slots();
            lowerer.environment_contract = environment.contract();
        }
        lowerer.synthetic_parameters = synthetic_parameters.to_vec();
        lowerer
    }

    fn new_with_string_pool(
        source: &'a SourceText,
        checked: &'a CheckedSource,
        function_name: &'a str,
        member_slots: &'a [FrontendMemberSlotBinding],
        string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
        strict_mode: bool,
    ) -> Self {
        let mut lowerer = Self::new(source, checked, function_name, member_slots, strict_mode);
        lowerer.string_literal_pool = Some(string_literal_pool);
        lowerer
    }

    fn with_managed_function_values(mut self, managed_function_values: &BTreeMap<u64, u32>) -> Self {
        self.managed_function_values = managed_function_values.clone();
        self
    }

    fn with_source_global_slots(mut self, source_global_slots: &BTreeMap<SymbolId, u32>) -> Self {
        self.source_global_slots = source_global_slots.clone();
        self
    }

    fn with_source_import_namespace_modules(
        mut self,
        source_import_namespace_modules: &BTreeMap<SymbolId, String>,
    ) -> Self {
        self.source_import_namespace_modules = source_import_namespace_modules.clone();
        self
    }

    fn with_managed_top_level_function_symbols(
        mut self,
        managed_top_level_function_symbols: &BTreeMap<SymbolId, u32>,
    ) -> Self {
        self.managed_top_level_function_symbols = managed_top_level_function_symbols.clone();
        self
    }

    fn with_string_literal_pool(
        mut self,
        string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    ) -> Self {
        self.string_literal_pool = Some(string_literal_pool);
        self
    }

    fn with_receiver_parameter(
        mut self,
        receiver_type: Option<SymbolId>,
        has_receiver_parameter: bool,
    ) -> Self {
        self.has_receiver_parameter = has_receiver_parameter;
        self.receiver_type = receiver_type;
        self
    }

    fn with_async_lowering(mut self, enabled: bool) -> Self {
        self.async_lowering = enabled.then_some(FrontendAsyncLoweringState {
            next_resume_point: 1,
        });
        self
    }

    fn lower(
        mut self,
        function: &GreenNode,
    ) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
        self.begin_block(BlockId::new(0));
        self.lower_parameters(function)?;
        let body =
            function_body(function).ok_or_else(|| FrontendLoweringError::MissingFunctionBody {
                function_name: self.function_name.to_string(),
                span: function.span(),
            })?;
        self.lower_statement_list(body)?;
        if self.current_block.is_some() {
            self.seal_current_block(HirTerminator::new(
                HirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ));
        }
        Ok(LoweredFrontendFunction {
            hir: HirFunction {
                name: self.function_name.to_string(),
                entry: BlockId::new(0),
                environment: self.environment_contract.clone(),
                blocks: self.blocks,
            },
            call_sites: self.call_sites,
            allocated_objects: self.allocated_objects,
        })
    }

    fn lower_script(
        mut self,
        root: &GreenNode,
    ) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
        self.begin_block(BlockId::new(0));
        self.lower_synthetic_parameters()?;
        self.lower_top_level_statement_list(root)?;
        if self.current_block.is_some() {
            self.seal_current_block(HirTerminator::new(
                HirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ));
        }
        Ok(LoweredFrontendFunction {
            hir: HirFunction {
                name: self.function_name.to_string(),
                entry: BlockId::new(0),
                environment: self.environment_contract.clone(),
                blocks: self.blocks,
            },
            call_sites: self.call_sites,
            allocated_objects: self.allocated_objects,
        })
    }

    fn lower_parameters(&mut self, function: &GreenNode) -> Result<(), FrontendLoweringError> {
        if self.async_lowering.is_some() {
            return self.lower_async_parameters(function);
        }
        let Some(parameters) = direct_child_nodes(function)
            .find(|child| child.kind() == SyntaxNodeKind::ParameterList)
        else {
            if self.has_receiver_parameter {
                let receiver = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(receiver),
                        HirOperationKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(function.span())?),
                );
                self.receiver_value = Some(receiver);
            }
            return Ok(());
        };
        let parameter_index_offset = if self.has_receiver_parameter {
            let receiver = self.alloc_value();
            self.push_operation(
                HirOperation::new(
                    Some(receiver),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(function.span())?),
            );
            self.receiver_value = Some(receiver);
            1usize
        } else {
            0usize
        };
        for (index, parameter) in direct_child_nodes(parameters).enumerate() {
            if parameter.kind() != SyntaxNodeKind::Parameter {
                continue;
            }
            let target = direct_child_nodes(parameter)
                .find(|child| is_binding_target_kind(child))
                .ok_or_else(|| FrontendLoweringError::UnsupportedBinding {
                    function_name: self.function_name.to_string(),
                    kind: parameter.kind(),
                    span: parameter.span(),
                })?;
            let value = self.alloc_value();
            self.push_operation(
                HirOperation::new(
                    Some(value),
                    HirOperationKind::LoadArgument {
                        index: index + parameter_index_offset,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(target.span())?),
            );
            self.lower_binding_target(target, value)?;
        }
        Ok(())
    }

    fn lower_async_parameters(&mut self, function: &GreenNode) -> Result<(), FrontendLoweringError> {
        let Some(parameters) = direct_child_nodes(function)
            .find(|child| child.kind() == SyntaxNodeKind::ParameterList)
        else {
            if self.has_receiver_parameter {
                let activation = self.load_async_activation_argument(function.span())?;
                let receiver = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(receiver),
                        HirOperationKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(function.span())?),
                );
                self.receiver_value = Some(receiver);
            }
            return Ok(());
        };

        let needs_activation = self.has_receiver_parameter || direct_child_nodes(parameters).next().is_some();
        let activation = if needs_activation {
            Some(self.load_async_activation_argument(function.span())?)
        } else {
            None
        };
        let Some(activation) = activation else {
            return Ok(());
        };

        let mut field_index = 0u32;
        if self.has_receiver_parameter {
            let receiver = self.alloc_value();
            self.push_operation(
                HirOperation::new(
                    Some(receiver),
                    HirOperationKind::LoadLocation {
                        base: activation,
                        location: MemoryLocation::Field(FieldId::new(field_index)),
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(function.span())?),
            );
            self.receiver_value = Some(receiver);
            field_index += 1;
        }

        for parameter in direct_child_nodes(parameters) {
            if parameter.kind() != SyntaxNodeKind::Parameter {
                continue;
            }
            let target = direct_child_nodes(parameter)
                .find(|child| is_binding_target_kind(child))
                .ok_or_else(|| FrontendLoweringError::UnsupportedBinding {
                    function_name: self.function_name.to_string(),
                    kind: parameter.kind(),
                    span: parameter.span(),
                })?;
            let value = self.alloc_value();
            self.push_operation(
                HirOperation::new(
                    Some(value),
                    HirOperationKind::LoadLocation {
                        base: activation,
                        location: MemoryLocation::Field(FieldId::new(field_index)),
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(target.span())?),
            );
            self.lower_binding_target(target, value)?;
            field_index += 1;
        }
        Ok(())
    }

    fn lower_synthetic_parameters(&mut self) -> Result<(), FrontendLoweringError> {
        if self.synthetic_parameters.is_empty() {
            return Ok(());
        }
        let mut bindings = self.synthetic_parameters.clone();
        bindings.sort_by_key(|binding| (binding.index, binding.symbol));
        for binding in bindings {
            let value = self.alloc_value();
            self.push_operation(
                HirOperation::new(
                    Some(value),
                    HirOperationKind::LoadArgument {
                        index: binding.index,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(binding.span)?),
            );
            self.locals.insert(binding.symbol, value);
        }
        Ok(())
    }

    fn lower_statement_list(&mut self, body: &GreenNode) -> Result<(), FrontendLoweringError> {
        for statement in direct_child_nodes(body) {
            if self.current_block.is_none() {
                break;
            }
            match statement.kind() {
                // Function declarations are hoisted and compiled as separate managed bodies.
                SyntaxNodeKind::FunctionDeclaration => {}
                SyntaxNodeKind::ClassDeclaration => self.lower_class_declaration(statement)?,
                SyntaxNodeKind::VariableStatement => {
                    self.lower_variable_statement(statement)?;
                }
                SyntaxNodeKind::EmptyStatement => {}
                SyntaxNodeKind::BlockStatement => {
                    self.lower_statement_list(statement)?;
                }
                SyntaxNodeKind::LabeledStatement => self.lower_labeled_statement(statement)?,
                SyntaxNodeKind::IfStatement => self.lower_if_statement(statement)?,
                SyntaxNodeKind::SwitchStatement => self.lower_switch_statement(statement)?,
                SyntaxNodeKind::WhileStatement => self.lower_while_statement(statement)?,
                SyntaxNodeKind::DoWhileStatement => self.lower_do_while_statement(statement)?,
                SyntaxNodeKind::ForStatement => self.lower_for_statement(statement)?,
                SyntaxNodeKind::ExpressionStatement => {
                    if directive_prologue_literal(statement, self.source).is_some() {
                        continue;
                    }
                    let expression = direct_child_nodes(statement).next().ok_or_else(|| {
                        FrontendLoweringError::UnsupportedStatement {
                            function_name: self.function_name.to_string(),
                            kind: statement.kind(),
                            span: statement.span(),
                        }
                    })?;
                    let _ = self.lower_expression(expression)?;
                }
                SyntaxNodeKind::ReturnStatement => {
                    let value = direct_child_nodes(statement)
                        .next()
                        .map(|expression| self.lower_expression(expression))
                        .transpose()?;
                    self.seal_current_block(
                        HirTerminator::new(
                            HirTerminatorKind::Return { value },
                            EffectBundle::default(),
                        )
                        .with_debug_site(self.debug_site(statement.span())?),
                    );
                }
                SyntaxNodeKind::ThrowStatement => {
                    let value = direct_child_nodes(statement)
                        .next()
                        .map(|expression| self.lower_expression(expression))
                        .transpose()?
                        .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                            function_name: self.function_name.to_string(),
                            kind: statement.kind(),
                            span: statement.span(),
                        })?;
                    self.seal_current_block(
                        HirTerminator::new(
                            HirTerminatorKind::Throw { value },
                            EffectBundle::default(),
                        )
                        .with_debug_site(self.debug_site(statement.span())?),
                    );
                }
                SyntaxNodeKind::BreakStatement => self.lower_break_statement(statement)?,
                SyntaxNodeKind::ContinueStatement => self.lower_continue_statement(statement)?,
                kind => {
                    return Err(FrontendLoweringError::UnsupportedStatement {
                        function_name: self.function_name.to_string(),
                        kind,
                        span: statement.span(),
                    });
                }
            }
        }
        Ok(())
    }

    fn lower_top_level_statement_list(
        &mut self,
        body: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        for statement in direct_child_nodes(body) {
            if self.current_block.is_none() {
                break;
            }
            match statement.kind() {
                SyntaxNodeKind::FunctionDeclaration
                | SyntaxNodeKind::InterfaceDeclaration
                | SyntaxNodeKind::TypeAliasDeclaration => continue,
                SyntaxNodeKind::ExportDeclaration | SyntaxNodeKind::ExportAssignment => {
                    self.lower_export_declaration(statement)?;
                }
                _ => self.lower_single_statement(statement)?,
            }
        }
        Ok(())
    }

    fn lower_if_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let mut children = direct_child_nodes(node);
        let condition =
            children
                .next()
                .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                })?;
        let then_statement =
            children
                .next()
                .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                })?;
        let else_clause = children.find(|child| child.kind() == SyntaxNodeKind::ElseClause);

        let condition_value = self.lower_expression_branch_condition(condition)?;
        let condition_block = self
            .current_block
            .expect("frontend lowering should have an active block while lowering `if`");
        let branch_entry_locals = self.locals.clone();
        let then_block = self.alloc_block();
        let branch_debug = self.debug_site(node.span())?;
        match else_clause {
            Some(else_clause) => {
                let else_statement = direct_child_nodes(else_clause).next().ok_or_else(|| {
                    FrontendLoweringError::UnsupportedStatement {
                        function_name: self.function_name.to_string(),
                        kind: else_clause.kind(),
                        span: else_clause.span(),
                    }
                })?;
                let else_block = self.alloc_block();
                self.seal_current_block(
                    HirTerminator::new(
                        HirTerminatorKind::Branch {
                            condition: condition_value,
                            then_target: then_block,
                            else_target: else_block,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(branch_debug),
                );

                let join_block = self.alloc_block();
                let mut predecessors = Vec::new();

                self.begin_block(then_block);
                self.locals = branch_entry_locals.clone();
                self.lower_branch_statement(then_statement)?;
                if let Some(exit) = self.finish_branch_to_join(then_statement.span(), join_block)? {
                    predecessors.push(exit);
                }

                self.begin_block(else_block);
                self.locals = branch_entry_locals;
                self.lower_branch_statement(else_statement)?;
                if let Some(exit) = self.finish_branch_to_join(else_statement.span(), join_block)? {
                    predecessors.push(exit);
                }

                if !predecessors.is_empty() {
                    self.begin_block(join_block);
                    self.locals = self.merge_branch_locals(node.span(), predecessors)?;
                }
            }
            None => {
                let continuation = self.alloc_block();
                self.seal_current_block(
                    HirTerminator::new(
                        HirTerminatorKind::Branch {
                            condition: condition_value,
                            then_target: then_block,
                            else_target: continuation,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(branch_debug),
                );

                self.begin_block(then_block);
                self.locals = branch_entry_locals.clone();
                self.lower_branch_statement(then_statement)?;
                let then_exit = self.finish_branch_to_join(then_statement.span(), continuation)?;

                self.begin_block(continuation);
                let mut predecessors = vec![(condition_block, branch_entry_locals)];
                if let Some(exit) = then_exit {
                    predecessors.push(exit);
                }
                self.locals = self.merge_branch_locals(node.span(), predecessors)?;
            }
        }
        Ok(())
    }

    fn lower_branch_statement(
        &mut self,
        statement: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        match statement.kind() {
            SyntaxNodeKind::BlockStatement => self.lower_statement_list(statement),
            _ => self.lower_single_statement(statement),
        }
    }

    fn lower_single_statement(
        &mut self,
        statement: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        match statement.kind() {
            SyntaxNodeKind::FunctionDeclaration => Ok(()),
            SyntaxNodeKind::ClassDeclaration => self.lower_class_declaration(statement),
            SyntaxNodeKind::InterfaceDeclaration | SyntaxNodeKind::TypeAliasDeclaration => Ok(()),
            SyntaxNodeKind::ImportDeclaration | SyntaxNodeKind::ImportEqualsDeclaration => Ok(()),
            SyntaxNodeKind::ExportDeclaration | SyntaxNodeKind::ExportAssignment => {
                self.lower_export_declaration(statement)
            }
            SyntaxNodeKind::EmptyStatement => Ok(()),
            SyntaxNodeKind::VariableStatement => self.lower_variable_statement(statement),
            SyntaxNodeKind::BlockStatement => self.lower_statement_list(statement),
            SyntaxNodeKind::LabeledStatement => self.lower_labeled_statement(statement),
            SyntaxNodeKind::IfStatement => self.lower_if_statement(statement),
            SyntaxNodeKind::SwitchStatement => self.lower_switch_statement(statement),
            SyntaxNodeKind::WhileStatement => self.lower_while_statement(statement),
            SyntaxNodeKind::DoWhileStatement => self.lower_do_while_statement(statement),
            SyntaxNodeKind::ForStatement => self.lower_for_statement(statement),
            SyntaxNodeKind::ExpressionStatement => {
                if directive_prologue_literal(statement, self.source).is_some() {
                    return Ok(());
                }
                let expression = direct_child_nodes(statement).next().ok_or_else(|| {
                    FrontendLoweringError::UnsupportedStatement {
                        function_name: self.function_name.to_string(),
                        kind: statement.kind(),
                        span: statement.span(),
                    }
                })?;
                let _ = self.lower_expression(expression)?;
                Ok(())
            }
            SyntaxNodeKind::ReturnStatement => {
                let value = direct_child_nodes(statement)
                    .next()
                    .map(|expression| self.lower_expression(expression))
                    .transpose()?;
                self.seal_current_block(
                    HirTerminator::new(
                        HirTerminatorKind::Return { value },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(statement.span())?),
                );
                Ok(())
            }
            SyntaxNodeKind::ThrowStatement => {
                let value = direct_child_nodes(statement)
                    .next()
                    .map(|expression| self.lower_expression(expression))
                    .transpose()?
                    .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                        function_name: self.function_name.to_string(),
                        kind: statement.kind(),
                        span: statement.span(),
                    })?;
                self.seal_current_block(
                    HirTerminator::new(HirTerminatorKind::Throw { value }, EffectBundle::default())
                        .with_debug_site(self.debug_site(statement.span())?),
                );
                Ok(())
            }
            SyntaxNodeKind::BreakStatement => self.lower_break_statement(statement),
            SyntaxNodeKind::ContinueStatement => self.lower_continue_statement(statement),
            kind => Err(FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind,
                span: statement.span(),
            }),
        }
    }

    fn lower_export_declaration(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        if let Some(child) = direct_child_nodes(node).find(|child| {
            matches!(
                child.kind(),
                SyntaxNodeKind::VariableStatement
                    | SyntaxNodeKind::FunctionDeclaration
                    | SyntaxNodeKind::ClassDeclaration
            )
        }) {
            return self.lower_single_statement(child);
        }

        if let Some(expression) = direct_child_nodes(node).last().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxNodeKind::ExportSpecifierList
                    | SyntaxNodeKind::ExportNamespaceClause
                    | SyntaxNodeKind::ExportAsNamespaceClause
                    | SyntaxNodeKind::InterfaceDeclaration
                    | SyntaxNodeKind::TypeAliasDeclaration
                    | SyntaxNodeKind::FunctionDeclaration
            )
        }) {
            let _ = self.lower_expression(expression)?;
        }
        Ok(())
    }

    fn lower_labeled_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let (labels, statement) = labeled_statement_chain(self.source, node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let saved_loop_labels = std::mem::take(&mut self.pending_loop_labels);
        if is_iteration_statement(statement) {
            self.pending_loop_labels = labels.clone();
        }

        let exit_block = self.alloc_block();
        self.push_break_frame(exit_block, false, labels);
        self.lower_branch_statement(statement)?;
        let mut predecessors = self
            .finish_branch_to_join(node.span(), exit_block)?
            .into_iter()
            .collect::<Vec<_>>();
        let break_frame = self.pop_break_frame();
        predecessors.extend(break_frame.exits);
        self.pending_loop_labels = saved_loop_labels;
        if predecessors.is_empty() {
            return Ok(());
        }
        self.begin_block(exit_block);
        self.locals = self.merge_branch_locals(node.span(), predecessors)?;
        Ok(())
    }

    fn lower_variable_statement(
        &mut self,
        statement: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        let declarations = direct_child_nodes(statement)
            .find(|child| child.kind() == SyntaxNodeKind::VariableDeclarationList)
            .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: statement.kind(),
                span: statement.span(),
            })?;
        self.lower_variable_declaration_list(declarations)
    }

    fn lower_variable_declaration_list(
        &mut self,
        declarations: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        for declaration in direct_child_nodes(declarations) {
            if declaration.kind() != SyntaxNodeKind::VariableDeclaration {
                continue;
            }
            let target = direct_child_nodes(declaration)
                .find(|child| is_binding_target_kind(child))
                .ok_or_else(|| FrontendLoweringError::UnsupportedBinding {
                    function_name: self.function_name.to_string(),
                    kind: declaration.kind(),
                    span: declaration.span(),
                })?;
            let initializer = direct_child_nodes(declaration)
                .find(|child| {
                    !is_binding_target_kind(child) && child.kind() != SyntaxNodeKind::TypeAnnotation
                })
                .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                    function_name: self.function_name.to_string(),
                    kind: declaration.kind(),
                    span: declaration.span(),
                })?;
            let value = if initializer.kind() == SyntaxNodeKind::ArrayExpression {
                if let Some(policy) = self.typed_source_array_policy_for_declaration(declaration) {
                    if let Some(symbol) = self.binding_symbol_for_node(target)
                        && let Some(representation) =
                            source_array_representation_for_policy(&policy)
                    {
                        self.source_array_representations.insert(symbol, representation);
                    }
                    self.lower_typed_source_array_expression(initializer, &policy)?
                } else {
                    self.lower_expression(initializer)?
                }
            } else {
                self.lower_expression(initializer)?
            };
            self.lower_binding_target(target, value)?;
        }
        Ok(())
    }

    fn lower_while_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let children = direct_child_nodes(node).collect::<Vec<_>>();
        let condition = children.first().copied().ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let body = children.get(1).copied().ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let entry_block = self
            .current_block
            .expect("frontend lowering should have an active block before a while loop");
        let entry_locals = self.locals.clone();
        let carried = self.collect_loop_assigned_symbols([condition, body], &entry_locals);
        let header_block = self.alloc_block();
        let body_block = self.alloc_block();
        let exit_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: header_block,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        let (header_locals, pending_merges) =
            self.begin_loop_merge_block(header_block, &entry_locals, &carried, node.span())?;
        self.locals = header_locals.clone();
        let condition_value = self.lower_expression_branch_condition(condition)?;
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: condition_value,
                    then_target: body_block,
                    else_target: exit_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );

        let loop_labels = self.take_pending_loop_labels();
        self.push_break_frame(exit_block, true, Vec::new());
        self.push_loop_frame(header_block, true, loop_labels);
        self.begin_block(body_block);
        self.locals = header_locals.clone();
        self.lower_branch_statement(body)?;

        let mut backedges = Vec::new();
        if let Some(backedge) = self.finish_loop_backedge(body.span(), header_block)? {
            backedges.push(backedge);
        }
        let loop_frame = self.pop_loop_frame();
        backedges.extend(loop_frame.continue_exits);
        let break_frame = self.pop_break_frame();
        let exit_locals = if backedges.is_empty() {
            self.remove_loop_header_merges(header_block, &pending_merges, &entry_locals);
            entry_locals.clone()
        } else {
            self.finalize_loop_header_merges(
                header_block,
                &pending_merges,
                entry_block,
                &entry_locals,
                &backedges,
            );
            header_locals
        };

        let mut predecessors = vec![(header_block, exit_locals)];
        predecessors.extend(break_frame.exits);
        self.begin_block(exit_block);
        self.locals = self.merge_branch_locals(node.span(), predecessors)?;
        Ok(())
    }

    fn lower_do_while_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let children = direct_child_nodes(node).collect::<Vec<_>>();
        let body = children.first().copied().ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let condition = children.get(1).copied().ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let entry_block = self
            .current_block
            .expect("frontend lowering should have an active block before a do-while loop");
        let entry_locals = self.locals.clone();
        let carried = self.collect_loop_assigned_symbols([body, condition], &entry_locals);
        let body_block = self.alloc_block();
        let condition_block = self.alloc_block();
        let exit_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: body_block,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );

        let (body_locals, pending_merges) =
            self.begin_loop_merge_block(body_block, &entry_locals, &carried, node.span())?;
        self.locals = body_locals;
        let loop_labels = self.take_pending_loop_labels();
        self.push_break_frame(exit_block, true, Vec::new());
        self.push_loop_frame(condition_block, false, loop_labels);
        self.lower_branch_statement(body)?;

        let mut condition_predecessors = Vec::new();
        if let Some(predecessor) = self.finish_branch_to_join(body.span(), condition_block)? {
            condition_predecessors.push(predecessor);
        }
        let loop_frame = self.pop_loop_frame();
        condition_predecessors.extend(loop_frame.continue_exits);
        let break_frame = self.pop_break_frame();

        let mut exit_predecessors = break_frame.exits;
        if condition_predecessors.is_empty() {
            self.remove_loop_header_merges(body_block, &pending_merges, &entry_locals);
        } else {
            self.begin_block(condition_block);
            self.locals = self.merge_branch_locals(node.span(), condition_predecessors)?;
            let condition_value = self.lower_expression(condition)?;
            let condition_locals = self.locals.clone();
            self.seal_current_block(
                HirTerminator::new(
                    HirTerminatorKind::Branch {
                        condition: condition_value,
                        then_target: body_block,
                        else_target: exit_block,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(node.span())?),
            );
            self.finalize_loop_header_merges(
                body_block,
                &pending_merges,
                entry_block,
                &entry_locals,
                &[(condition_block, condition_locals.clone())],
            );
            exit_predecessors.push((condition_block, condition_locals));
        }

        if exit_predecessors.is_empty() {
            return Ok(());
        }
        self.begin_block(exit_block);
        self.locals = self.merge_branch_locals(node.span(), exit_predecessors)?;
        Ok(())
    }

    fn lower_switch_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let children = direct_child_nodes(node).collect::<Vec<_>>();
        let discriminant = children.first().copied().ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let clauses = &children[1..];
        if clauses.is_empty() {
            let _ = self.lower_expression(discriminant)?;
            return Ok(());
        }

        let discriminant_value = self.lower_expression(discriminant)?;
        let entry_locals = self.locals.clone();
        let exit_block = self.alloc_block();
        let clause_body_blocks = (0..clauses.len())
            .map(|_| self.alloc_block())
            .collect::<Vec<_>>();
        let clause_entry_blocks = clauses
            .iter()
            .map(|clause| (clause.kind() == SyntaxNodeKind::CaseClause).then(|| self.alloc_block()))
            .collect::<Vec<_>>();
        let first_target = clause_entry_blocks[0].unwrap_or(clause_body_blocks[0]);
        let entry_block = self
            .current_block
            .expect("frontend lowering should have an active block before a switch statement");
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: first_target,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );

        let mut body_entries = vec![Vec::<(BlockId, LocalBindings)>::new(); clauses.len()];
        let mut dispatch_locals = vec![None::<LocalBindings>; clauses.len()];
        let mut exit_entries = Vec::<(BlockId, LocalBindings)>::new();
        if clause_entry_blocks[0].is_some() {
            dispatch_locals[0] = Some(entry_locals);
        } else {
            body_entries[0].push((entry_block, entry_locals));
        }

        self.push_break_frame(exit_block, true, Vec::new());
        for (index, clause) in clauses.iter().enumerate() {
            if clause.kind() == SyntaxNodeKind::CaseClause {
                if let Some(dispatch_entry_locals) = dispatch_locals[index].take() {
                    let case_entry_block = clause_entry_blocks[index]
                        .expect("case clauses should have a dedicated dispatch block");
                    self.begin_block(case_entry_block);
                    self.locals = dispatch_entry_locals;
                    let clause_children = direct_child_nodes(clause).collect::<Vec<_>>();
                    let test = clause_children.first().copied().ok_or_else(|| {
                        FrontendLoweringError::UnsupportedStatement {
                            function_name: self.function_name.to_string(),
                            kind: clause.kind(),
                            span: clause.span(),
                        }
                    })?;
                    let case_value = self.lower_expression(test)?;
                    let comparison = self.alloc_value();
                    self.push_operation(
                        HirOperation::new(
                            Some(comparison),
                            HirOperationKind::BinaryI32 {
                                op: I32BinaryOp::Eq,
                                lhs: discriminant_value,
                                rhs: case_value,
                            },
                            EffectBundle::default(),
                        )
                        .with_debug_site(self.debug_site(test.span())?),
                    );
                    let branch_locals = self.locals.clone();
                    let next_target = next_switch_dispatch_target(
                        index + 1,
                        clauses,
                        &clause_entry_blocks,
                        &clause_body_blocks,
                        exit_block,
                    );
                    self.seal_current_block(
                        HirTerminator::new(
                            HirTerminatorKind::Branch {
                                condition: comparison,
                                then_target: clause_body_blocks[index],
                                else_target: next_target,
                            },
                            EffectBundle::default(),
                        )
                        .with_debug_site(self.debug_site(clause.span())?),
                    );
                    body_entries[index].push((case_entry_block, branch_locals.clone()));
                    match next_switch_dispatch_destination(index + 1, clauses, &clause_entry_blocks)
                    {
                        SwitchDispatchDestination::Case(next_index) => {
                            dispatch_locals[next_index] = Some(branch_locals);
                        }
                        SwitchDispatchDestination::Body(next_index) => {
                            body_entries[next_index].push((case_entry_block, branch_locals));
                        }
                        SwitchDispatchDestination::Exit => {
                            exit_entries.push((case_entry_block, branch_locals));
                        }
                    }
                }
            }

            if body_entries[index].is_empty() {
                continue;
            }
            self.begin_block(clause_body_blocks[index]);
            self.locals =
                self.merge_branch_locals(clause.span(), std::mem::take(&mut body_entries[index]))?;
            self.lower_switch_clause_body(clause)?;
            let next_target = clause_body_blocks
                .get(index + 1)
                .copied()
                .unwrap_or(exit_block);
            if let Some(predecessor) = self.finish_branch_to_join(clause.span(), next_target)? {
                if index + 1 < clauses.len() {
                    body_entries[index + 1].push(predecessor);
                } else {
                    exit_entries.push(predecessor);
                }
            }
        }

        let break_frame = self.pop_break_frame();
        exit_entries.extend(break_frame.exits);
        if exit_entries.is_empty() {
            return Ok(());
        }
        self.begin_block(exit_block);
        self.locals = self.merge_branch_locals(node.span(), exit_entries)?;
        Ok(())
    }

    fn lower_switch_clause_body(
        &mut self,
        clause: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        let statement_offset = usize::from(clause.kind() == SyntaxNodeKind::CaseClause);
        for statement in direct_child_nodes(clause).skip(statement_offset) {
            if self.current_block.is_none() {
                break;
            }
            self.lower_single_statement(statement)?;
        }
        Ok(())
    }

    fn lower_for_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let parts = for_statement_parts(node);
        let body = parts
            .body
            .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })?;
        if let Some(initializer) = parts.initializer {
            self.lower_for_header_node(initializer)?;
        }
        let entry_block = self
            .current_block
            .expect("frontend lowering should have an active block before a for loop");
        let entry_locals = self.locals.clone();
        let mut carried_nodes = vec![body];
        if let Some(condition) = parts.condition {
            carried_nodes.push(condition);
        }
        if let Some(update) = parts.update {
            carried_nodes.push(update);
        }
        let carried = self.collect_loop_assigned_symbols(carried_nodes, &entry_locals);
        let header_block = self.alloc_block();
        let body_block = self.alloc_block();
        let exit_block = self.alloc_block();
        let update_block = parts.update.map(|_| self.alloc_block());
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: header_block,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        let (header_locals, pending_merges) =
            self.begin_loop_merge_block(header_block, &entry_locals, &carried, node.span())?;
        self.locals = header_locals.clone();
        match parts.condition {
            Some(condition) => {
                let condition_value = self.lower_expression_branch_condition(condition)?;
                self.seal_current_block(
                    HirTerminator::new(
                        HirTerminatorKind::Branch {
                            condition: condition_value,
                            then_target: body_block,
                            else_target: exit_block,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
            None => {
                self.seal_current_block(
                    HirTerminator::new(
                        HirTerminatorKind::Jump {
                            target: body_block,
                            is_loop_backedge: false,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
        }

        let continue_target = update_block.unwrap_or(header_block);
        let loop_labels = self.take_pending_loop_labels();
        self.push_break_frame(exit_block, true, Vec::new());
        self.push_loop_frame(continue_target, update_block.is_none(), loop_labels);
        self.begin_block(body_block);
        self.locals = header_locals.clone();
        self.lower_branch_statement(body)?;

        let mut backedges = Vec::new();
        let body_to_continue = if update_block.is_some() {
            self.finish_branch_to_join(body.span(), continue_target)?
        } else {
            self.finish_loop_backedge(body.span(), continue_target)?
        };
        let loop_frame = self.pop_loop_frame();
        if let Some(update_block) = update_block {
            let mut update_predecessors = Vec::new();
            if let Some(predecessor) = body_to_continue {
                update_predecessors.push(predecessor);
            }
            update_predecessors.extend(loop_frame.continue_exits);
            if !update_predecessors.is_empty() {
                self.begin_block(update_block);
                self.locals = self.merge_branch_locals(node.span(), update_predecessors)?;
                if let Some(update) = parts.update {
                    let _ = self.lower_expression(update)?;
                }
                if let Some(backedge) = self.finish_loop_backedge(node.span(), header_block)? {
                    backedges.push(backedge);
                }
            }
        } else {
            if let Some(predecessor) = body_to_continue {
                backedges.push(predecessor);
            }
            backedges.extend(loop_frame.continue_exits);
        }
        let break_frame = self.pop_break_frame();

        if backedges.is_empty() {
            self.remove_loop_header_merges(header_block, &pending_merges, &entry_locals);
        } else {
            self.finalize_loop_header_merges(
                header_block,
                &pending_merges,
                entry_block,
                &entry_locals,
                &backedges,
            );
        }

        let mut predecessors = Vec::new();
        if parts.condition.is_some() {
            predecessors.push((
                header_block,
                if backedges.is_empty() {
                    entry_locals.clone()
                } else {
                    header_locals
                },
            ));
        }
        predecessors.extend(break_frame.exits);
        if predecessors.is_empty() {
            return Ok(());
        }
        self.begin_block(exit_block);
        self.locals = self.merge_branch_locals(node.span(), predecessors)?;
        Ok(())
    }

    fn lower_for_header_node(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        match node.kind() {
            SyntaxNodeKind::VariableDeclarationList => self.lower_variable_declaration_list(node),
            _ => self.lower_expression(node).map(|_| ()),
        }
    }

    fn lower_break_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let frame_index = match statement_label(self.source, node) {
            Some(label) => self
                .break_stack
                .iter()
                .rposition(|frame| frame.labels.iter().any(|candidate| candidate == &label)),
            None => self
                .break_stack
                .iter()
                .rposition(|frame| frame.supports_unlabeled),
        };
        let Some(frame_index) = frame_index else {
            return Err(FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        };
        let break_target = self.break_stack[frame_index].target;
        let block = self
            .current_block
            .expect("frontend lowering should have an active block for `break`");
        let locals = self.locals.clone();
        let debug_site = self.debug_site(node.span())?;
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: break_target,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site),
        );
        self.break_stack[frame_index].exits.push((block, locals));
        Ok(())
    }

    fn lower_continue_statement(&mut self, node: &GreenNode) -> Result<(), FrontendLoweringError> {
        let frame_index = match statement_label(self.source, node) {
            Some(label) => self
                .loop_stack
                .iter()
                .rposition(|frame| frame.labels.iter().any(|candidate| candidate == &label)),
            None => self.loop_stack.len().checked_sub(1),
        };
        let Some(frame_index) = frame_index else {
            return Err(FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        };
        let continue_target = self.loop_stack[frame_index].continue_target;
        let continue_is_loop_backedge = self.loop_stack[frame_index].continue_is_loop_backedge;
        let block = self
            .current_block
            .expect("frontend lowering should have an active block for `continue`");
        let locals = self.locals.clone();
        let debug_site = self.debug_site(node.span())?;
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: continue_target,
                    is_loop_backedge: continue_is_loop_backedge,
                },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site),
        );
        self.loop_stack[frame_index]
            .continue_exits
            .push((block, locals));
        Ok(())
    }

    fn push_break_frame(&mut self, target: BlockId, supports_unlabeled: bool, labels: Vec<String>) {
        self.break_stack.push(BreakControlFrame {
            target,
            exits: Vec::new(),
            supports_unlabeled,
            labels,
        });
    }

    fn pop_break_frame(&mut self) -> BreakControlFrame {
        self.break_stack
            .pop()
            .expect("frontend lowering attempted to pop a missing break frame")
    }

    fn push_loop_frame(
        &mut self,
        continue_target: BlockId,
        continue_is_loop_backedge: bool,
        labels: Vec<String>,
    ) {
        self.loop_stack.push(LoopControlFrame {
            continue_target,
            continue_is_loop_backedge,
            continue_exits: Vec::new(),
            labels,
        });
    }

    fn pop_loop_frame(&mut self) -> LoopControlFrame {
        self.loop_stack
            .pop()
            .expect("frontend lowering attempted to pop a missing loop frame")
    }

    fn finish_loop_backedge(
        &mut self,
        statement_span: TextSpan,
        loop_header: BlockId,
    ) -> Result<Option<(BlockId, LocalBindings)>, FrontendLoweringError> {
        let Some(exit_block) = self.current_block else {
            return Ok(None);
        };
        let locals = self.locals.clone();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: loop_header,
                    is_loop_backedge: true,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(statement_span)?),
        );
        Ok(Some((exit_block, locals)))
    }

    fn begin_loop_merge_block(
        &mut self,
        block: BlockId,
        entry_locals: &LocalBindings,
        carried_symbols: &BTreeSet<SymbolId>,
        span: TextSpan,
    ) -> Result<(LocalBindings, Vec<PendingLoopMerge>), FrontendLoweringError> {
        self.begin_block(block);
        let mut locals = entry_locals.clone();
        let mut pending = Vec::new();
        for symbol in carried_symbols {
            let Some(entry_value) = entry_locals.get(symbol).copied() else {
                continue;
            };
            let result = self.alloc_value();
            let operation_index = self.current_operations.len();
            self.push_operation(
                HirOperation::new(
                    Some(result),
                    HirOperationKind::MergeValue {
                        inputs: vec![(BlockId::new(u32::MAX), entry_value)],
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(span)?),
            );
            locals.insert(*symbol, result);
            pending.push(PendingLoopMerge {
                operation_index,
                symbol: *symbol,
                result,
            });
        }
        Ok((locals, pending))
    }

    fn finalize_loop_header_merges(
        &mut self,
        block: BlockId,
        pending: &[PendingLoopMerge],
        entry_block: BlockId,
        entry_locals: &LocalBindings,
        backedges: &[(BlockId, LocalBindings)],
    ) {
        if pending.is_empty() {
            return;
        }
        let block = self.block_mut(block);
        for merge in pending {
            let mut inputs = vec![(entry_block, entry_locals[&merge.symbol])];
            for (predecessor, locals) in backedges {
                let value = locals
                    .get(&merge.symbol)
                    .copied()
                    .unwrap_or(entry_locals[&merge.symbol]);
                inputs.push((*predecessor, value));
            }
            block.operations[merge.operation_index].kind = HirOperationKind::MergeValue { inputs };
        }
    }

    fn remove_loop_header_merges(
        &mut self,
        block: BlockId,
        pending: &[PendingLoopMerge],
        entry_locals: &LocalBindings,
    ) {
        if pending.is_empty() {
            return;
        }
        let replacements = pending
            .iter()
            .map(|merge| (merge.result, entry_locals[&merge.symbol]))
            .collect::<BTreeMap<_, _>>();
        rewrite_hir_value_uses(&mut self.blocks, &replacements);
        let block = self.block_mut(block);
        let removed = pending
            .iter()
            .map(|merge| merge.operation_index)
            .collect::<BTreeSet<_>>();
        block.operations = block
            .operations
            .drain(..)
            .enumerate()
            .filter_map(|(index, operation)| (!removed.contains(&index)).then_some(operation))
            .collect();
    }

    fn collect_loop_assigned_symbols<'b>(
        &self,
        nodes: impl IntoIterator<Item = &'b GreenNode>,
        entry_locals: &LocalBindings,
    ) -> BTreeSet<SymbolId> {
        let mut assigned = BTreeSet::new();
        for node in nodes {
            self.collect_assigned_symbols_in_subtree(node, &mut assigned);
        }
        assigned.retain(|symbol| entry_locals.contains_key(symbol));
        assigned
    }

    fn collect_assigned_symbols_in_subtree(
        &self,
        node: &GreenNode,
        assigned: &mut BTreeSet<SymbolId>,
    ) {
        if let Some((lhs, _, _)) = assignment_parts(node) {
            self.collect_assigned_symbols_in_assignment_target(lhs, assigned);
        }
        if let Some((operand, _)) = update_expression_parts(node) {
            self.collect_assigned_symbols_in_assignment_target(operand, assigned);
        }
        for child in direct_child_nodes(node) {
            self.collect_assigned_symbols_in_subtree(child, assigned);
        }
    }

    fn collect_assigned_symbols_in_assignment_target(
        &self,
        node: &GreenNode,
        assigned: &mut BTreeSet<SymbolId>,
    ) {
        let target = transparent_expression_root(node);
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                if let Some(symbol) = self.checked.reference_symbol_for_span(target.span()) {
                    assigned.insert(symbol);
                }
            }
            SyntaxNodeKind::ArrayExpression => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::SpreadElement => {
                            if let Some(rest_target) = direct_child_nodes(child).next() {
                                self.collect_assigned_symbols_in_assignment_target(
                                    rest_target,
                                    assigned,
                                );
                            }
                        }
                        _ => self.collect_assigned_symbols_in_assignment_target(child, assigned),
                    }
                }
            }
            SyntaxNodeKind::ObjectExpression => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::ObjectProperty => {
                            if let Some(property_target) = object_assignment_target(child) {
                                self.collect_assigned_symbols_in_assignment_target(
                                    property_target,
                                    assigned,
                                );
                            }
                        }
                        SyntaxNodeKind::SpreadElement => {
                            if let Some(rest_target) = direct_child_nodes(child).next() {
                                self.collect_assigned_symbols_in_assignment_target(
                                    rest_target,
                                    assigned,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::AssignmentExpression => {
                if let Some((lhs, operator, _)) = assignment_parts(target) {
                    if operator.kind == TokenKind::Equals {
                        self.collect_assigned_symbols_in_assignment_target(lhs, assigned);
                    }
                }
            }
            _ => {}
        }
    }

    fn binding_symbol_for_node(&self, node: &GreenNode) -> Option<SymbolId> {
        let token = first_direct_significant_token(node)?;
        self.checked.binding_symbol_for_span(token.span)
    }

    fn lower_binding_target(
        &mut self,
        target: &GreenNode,
        value: ValueId,
    ) -> Result<(), FrontendLoweringError> {
        match target.kind() {
            SyntaxNodeKind::BindingIdentifier => {
                let symbol = self.binding_symbol_for_node(target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedBinding {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                if self.source_global_slots.contains_key(&symbol) {
                    let name = identifier_text(self.source, target).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedBinding {
                            function_name: self.function_name.to_string(),
                            kind: target.kind(),
                            span: target.span(),
                        }
                    })?;
                    self.store_symbol_value(symbol, value, target.span(), name)
                } else {
                    self.locals.insert(symbol, value);
                    Ok(())
                }
            }
            SyntaxNodeKind::BindingPattern => {
                let nested = binding_target_child(target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedBinding {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                self.lower_binding_target(nested, value)
            }
            SyntaxNodeKind::BindingElement => {
                let nested = binding_target_child(target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedBinding {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let value = if let Some(default_value) = binding_element_default(target) {
                    self.lower_default_if_undefined(value, default_value, target.span())?
                } else {
                    value
                };
                self.lower_binding_target(nested, value)
            }
            SyntaxNodeKind::ArrayBindingPattern => {
                let mut index = 0usize;
                let mut between_elements = true;
                for element in target.children() {
                    match element {
                        GreenElement::Token(token) if token.kind == TokenKind::Comma => {
                            if between_elements {
                                index += 1;
                            }
                            between_elements = true;
                        }
                        GreenElement::Token(_) => {}
                        GreenElement::Node(child) => match child.kind() {
                            SyntaxNodeKind::BindingElement => {
                                let element_value = self.lower_indexed_property_load_from_value(
                                    value,
                                    index,
                                    child.span(),
                                )?;
                                self.lower_binding_target(child.as_ref(), element_value)?;
                                index += 1;
                                between_elements = false;
                            }
                            SyntaxNodeKind::RestBindingElement => {
                                let rest_target =
                                    binding_target_child(child.as_ref()).ok_or_else(|| {
                                        FrontendLoweringError::UnsupportedBinding {
                                            function_name: self.function_name.to_string(),
                                            kind: child.kind(),
                                            span: child.span(),
                                        }
                                    })?;
                                let rest_value =
                                    self.lower_array_rest_from_value(value, index, child.span())?;
                                self.lower_binding_target(rest_target, rest_value)?;
                                between_elements = false;
                            }
                            _ => {}
                        },
                    }
                }
                Ok(())
            }
            SyntaxNodeKind::ObjectBindingPattern => {
                let mut excluded_properties = Vec::new();
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::BindingProperty => {
                            self.lower_object_binding_property(child, value)?;
                            if let Some(property_name) = binding_property_name(self.source, child) {
                                excluded_properties.push(property_name);
                            }
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            let rest_target = binding_target_child(child).ok_or_else(|| {
                                FrontendLoweringError::UnsupportedBinding {
                                    function_name: self.function_name.to_string(),
                                    kind: child.kind(),
                                    span: child.span(),
                                }
                            })?;
                            let rest_value = self.lower_object_rest_from_value(
                                value,
                                &excluded_properties,
                                child.span(),
                            )?;
                            self.lower_binding_target(rest_target, rest_value)?;
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            SyntaxNodeKind::BindingProperty => self.lower_object_binding_property(target, value),
            SyntaxNodeKind::RestBindingElement => {
                let nested = binding_target_child(target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedBinding {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                self.lower_binding_target(nested, value)
            }
            _ => Err(FrontendLoweringError::UnsupportedBinding {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_object_binding_property(
        &mut self,
        node: &GreenNode,
        source_value: ValueId,
    ) -> Result<(), FrontendLoweringError> {
        let property_name = binding_property_name(self.source, node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedBinding {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let property_value = if let Some(slot_guard) = self
            .member_slot_binding_for_span_optional(significant_span(node))?
            .map(|binding| binding.slot_guard)
        {
            self.lower_named_property_load_from_slot_guard(
                source_value,
                &property_name,
                slot_guard,
                node.span(),
            )?
        } else {
            self.lower_named_property_load_from_value(source_value, &property_name, node.span())?
        };
        if let Some(binding_element) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingElement)
        {
            return self.lower_binding_target(binding_element, property_value);
        }
        let property_value = if let Some(default_value) = binding_property_default(node) {
            self.lower_default_if_undefined(property_value, default_value, node.span())?
        } else {
            property_value
        };
        let symbol = self.binding_symbol_for_node(node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedBinding {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        self.locals.insert(symbol, property_value);
        Ok(())
    }

    fn lower_expression(&mut self, node: &GreenNode) -> Result<ValueId, FrontendLoweringError> {
        if let Some(child) = transparent_expression_child(node) {
            return self.lower_expression(child);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => self.lower_identifier_expression(node),
            SyntaxNodeKind::LiteralExpression => self.lower_literal_expression(node),
            SyntaxNodeKind::ArrayExpression => self.lower_array_expression(node),
            SyntaxNodeKind::ObjectExpression => self.lower_object_expression(node),
            SyntaxNodeKind::AwaitExpression => self.lower_await_expression(node),
            SyntaxNodeKind::BinaryExpression => self.lower_binary_expression(node),
            SyntaxNodeKind::AssignmentExpression => self.lower_assignment_expression(node),
            SyntaxNodeKind::UpdateExpression => self.lower_update_expression(node),
            SyntaxNodeKind::ConditionalExpression => self.lower_conditional_expression(node),
            SyntaxNodeKind::MemberExpression => {
                self.lower_member_expression(node, significant_span(node))
            }
            SyntaxNodeKind::CallExpression => self.lower_call_expression(node),
            SyntaxNodeKind::NewExpression => self.lower_new_expression(node),
            SyntaxNodeKind::UnaryExpression => self.lower_unary_expression(node),
            kind => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind,
                span: node.span(),
            }),
        }
    }

    fn lower_identifier_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let name = identifier_text(self.source, node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        if name == "this" {
            return self.receiver_value.ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                function_name: self.function_name.to_string(),
                span: node.span(),
                name,
            });
        }
        let symbol = self
            .checked
            .reference_symbol_for_span(node.span())
            .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                function_name: self.function_name.to_string(),
                span: node.span(),
                name: name.clone(),
            })?;
        self.load_symbol_value(symbol, node.span(), name)
    }

    fn lower_literal_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let token = first_direct_significant_token(node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        if let Some(literal) = string_literal_text(self.source, node) {
            return self.lower_source_string_literal_value(&literal, node.span());
        }
        if token.kind == TokenKind::NumericLiteral && self.source_runtime_numbers_enabled() {
            if let Some(value) = parse_i32_literal(self.source, token) {
                return self.lower_source_number_from_i32_literal(value, node.span());
            }
            let literal = token_text(self.source, token).ok_or_else(|| {
                FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                }
            })?;
            return self.lower_source_number_literal_value(&literal, node.span());
        }
        let value = match token.kind {
            TokenKind::NumericLiteral => {
                parse_i32_literal(self.source, token).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    }
                })?
            }
            TokenKind::TrueKeyword => 1,
            TokenKind::FalseKeyword => 0,
            _ => {
                return Err(FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                });
            }
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::ConstantI32(value),
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_array_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let elements = self.collect_array_expression_elements(node)?;
        self.lower_array_from_values("array_literal", &elements, node.span())
    }

    fn lower_typed_source_array_expression(
        &mut self,
        node: &GreenNode,
        policy: &SourceTypedArrayPolicy,
    ) -> Result<ValueId, FrontendLoweringError> {
        let elements = self.collect_array_expression_elements(node)?;
        self.lower_array_from_values_with_policy("array_literal", &elements, Some(policy), node.span())
    }

    fn collect_array_expression_elements(
        &mut self,
        node: &GreenNode,
    ) -> Result<Vec<(usize, ValueId, SourceConsoleLogArgumentKind, TextSpan)>, FrontendLoweringError> {
        let mut elements = Vec::new();
        let mut index = 0usize;
        let mut between_elements = true;
        for element in node.children() {
            match element {
                GreenElement::Token(token) if token.kind == TokenKind::Comma => {
                    if between_elements {
                        return Err(FrontendLoweringError::UnsupportedExpression {
                            function_name: self.function_name.to_string(),
                            kind: node.kind(),
                            span: token.span,
                        });
                    }
                    between_elements = true;
                }
                GreenElement::Token(_) => {}
                GreenElement::Node(child) => match child.kind() {
                    SyntaxNodeKind::SpreadElement => {
                        return Err(FrontendLoweringError::UnsupportedExpression {
                            function_name: self.function_name.to_string(),
                            kind: child.kind(),
                            span: child.span(),
                        });
                    }
                    _ => {
                        elements.push((
                            index,
                            self.lower_expression(child.as_ref())?,
                            self.source_console_log_argument_kind(child.as_ref()),
                            child.span(),
                        ));
                        index += 1;
                        between_elements = false;
                    }
                },
            }
        }

        Ok(elements)
    }

    fn lower_object_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        let site = self.alloc_allocation_site(node.span())?;
        self.allocated_objects.push(FrontendAllocatedObjectLayout {
            allocation_site: site,
            family: AllocationFamily::Object,
            debug_name: "object_literal".to_string(),
            fields: Vec::new(),
        });
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Allocate {
                    site,
                    family: AllocationFamily::Object,
                },
                EffectBundle::default()
                    .with_allocation(AllocationBehavior::Nursery)
                    .with_safepoint(SafepointBehavior::AllocationSlowPath),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );

        for member in direct_child_nodes(node) {
            match member.kind() {
                SyntaxNodeKind::ObjectProperty => {
                    let property_name = self.lower_object_member_property_name(member)?;
                    let value_expression = object_assignment_target(member).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedExpression {
                            function_name: self.function_name.to_string(),
                            kind: member.kind(),
                            span: member.span(),
                        }
                    })?;
                    let value = self.lower_expression(value_expression)?;
                    self.lower_property_store_from_values(
                        result,
                        property_name,
                        value,
                        member.span(),
                    )?;
                }
                SyntaxNodeKind::MethodDeclaration => {
                    let property_name = self.lower_object_member_property_name(member)?;
                    let value = self.lower_managed_function_value(member.span(), member.span())?;
                    self.lower_property_store_from_values(
                        result,
                        property_name,
                        value,
                        member.span(),
                    )?;
                }
                SyntaxNodeKind::AccessorDeclaration | SyntaxNodeKind::SpreadElement => {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: member.kind(),
                        span: member.span(),
                    });
                }
                _ => {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: member.kind(),
                        span: member.span(),
                    });
                }
            }
        }

        Ok(result)
    }

    fn lower_array_from_values(
        &mut self,
        debug_name: &str,
        elements: &[(usize, ValueId, SourceConsoleLogArgumentKind, TextSpan)],
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        self.lower_array_from_values_with_policy(debug_name, elements, None, span)
    }

    fn lower_array_from_values_with_policy(
        &mut self,
        debug_name: &str,
        elements: &[(usize, ValueId, SourceConsoleLogArgumentKind, TextSpan)],
        policy: Option<&SourceTypedArrayPolicy>,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        let site = self.alloc_allocation_site(span)?;
        self.allocated_objects.push(FrontendAllocatedObjectLayout {
            allocation_site: site,
            family: AllocationFamily::Array,
            debug_name: debug_name.to_string(),
            fields: Vec::new(),
        });
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Allocate {
                    site,
                    family: AllocationFamily::Array,
                },
                EffectBundle::default()
                    .with_allocation(AllocationBehavior::Nursery)
                    .with_safepoint(SafepointBehavior::AllocationSlowPath),
            )
            .with_debug_site(self.debug_site(span)?),
        );

        if let Some(policy) = policy {
            self.lower_set_source_array_policy(result, policy, span)?;
        }

        for (index, element_value, element_kind, element_span) in elements {
            if let Some(policy) = policy {
                let value_kind = self.lower_u32_constant_bits(element_kind.code(), *element_span)?;
                let _ = self.lower_runtime_helper_call_values(
                    source_array_push_helper_for_policy(policy),
                    vec![result, value_kind, *element_value],
                    *element_span,
                )?;
            } else {
                let index_value = self.lower_u32_constant_bits(
                    u32::try_from(*index).map_err(|_| FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: SyntaxNodeKind::ArrayExpression,
                        span: *element_span,
                    })?,
                    *element_span,
                )?;
                self.lower_indexed_property_store_from_values(
                    result,
                    index_value,
                    IndexedPropertyAccessKind::ArrayElement,
                    *element_value,
                    *element_kind,
                    *element_span,
                )?;
            }
        }

        Ok(result)
    }

    fn lower_set_source_array_policy(
        &mut self,
        receiver: ValueId,
        policy: &SourceTypedArrayPolicy,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        let (policy_kind, policy_aux) = match policy {
            SourceTypedArrayPolicy::Number => (1u32, self.lower_u32_constant_bits(0, span)?),
            SourceTypedArrayPolicy::String => (2u32, self.lower_u32_constant_bits(0, span)?),
            SourceTypedArrayPolicy::Boolean => (4u32, self.lower_u32_constant_bits(0, span)?),
            SourceTypedArrayPolicy::ExactObject(debug_name) => {
                let name = self.lower_source_string_literal_value(debug_name, span)?;
                (3u32, name)
            }
        };
        let policy_kind = self.lower_u32_constant_bits(policy_kind, span)?;
        let _ = self.lower_runtime_helper_call_values(
            FRONTEND_RUNTIME_HELPER_SET_ARRAY_POLICY,
            vec![receiver, policy_kind, policy_aux],
            span,
        )?;
        Ok(())
    }

    fn lower_argument_array_expression(
        &mut self,
        arguments: &[&GreenNode],
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let mut elements = Vec::with_capacity(arguments.len());
        for (index, argument) in arguments.iter().enumerate() {
            elements.push((
                index,
                self.lower_expression(argument)?,
                self.source_console_log_argument_kind(argument),
                argument.span(),
            ));
        }
        self.lower_array_from_values("vthread_run_args", &elements, span)
    }

    fn typed_source_array_policy_for_declaration(
        &self,
        declaration: &GreenNode,
    ) -> Option<SourceTypedArrayPolicy> {
        let type_annotation = direct_child_nodes(declaration)
            .find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)?;
        let type_node = direct_child_nodes(type_annotation).next()?;
        if type_node.kind() != SyntaxNodeKind::ArrayType {
            return None;
        }
        let normalized = self
            .source
            .text_for_span(type_node.span())?
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect::<String>();
        let element = normalized.strip_suffix("[]")?;
        match element {
            "number" => Some(SourceTypedArrayPolicy::Number),
            "string" => Some(SourceTypedArrayPolicy::String),
            "boolean" => Some(SourceTypedArrayPolicy::Boolean),
            "any" => None,
            name if !name.is_empty() => Some(SourceTypedArrayPolicy::ExactObject(name.to_string())),
            _ => None,
        }
    }

    fn lower_class_declaration(
        &mut self,
        node: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        let binding = class_declaration_binding(node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let name = identifier_text(self.source, binding).ok_or_else(|| {
            FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let binding_span = first_direct_significant_token(binding)
            .map(|token| token.span)
            .unwrap_or_else(|| binding.span());
        let symbol = self.checked.binding_symbol_for_span(binding_span).ok_or_else(|| {
            FrontendLoweringError::UnknownIdentifier {
                function_name: self.function_name.to_string(),
                span: binding_span,
                name: name.clone(),
            }
        })?;
        let mut plan = self.collect_class_plan(node)?;
        plan.debug_name = name.clone();
        let prototype_key = self.lower_named_property_name("prototype", node.span())?;
        let constructor_key = self.lower_named_property_name("constructor", node.span())?;
        let constructor = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(constructor),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_CREATE_CLASS),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![prototype_key, constructor_key],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        self.class_plans.insert(symbol, plan);
        if self.source_global_slots.contains_key(&symbol) || self.ambient_slots.contains_key(&symbol) {
            self.store_symbol_value(symbol, constructor, binding_span, name)?;
        } else {
            self.locals.insert(symbol, constructor);
        }
        let body = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::ClassBody)
            .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })?;
        let prototype = self.lower_property_load_from_value(constructor, prototype_key, node.span())?;
        let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, node.span())?;
        for member in direct_child_nodes(body) {
            match member.kind() {
                SyntaxNodeKind::MethodDeclaration => {
                    let member_name = class_member_name(self.source, member).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedStatement {
                            function_name: self.function_name.to_string(),
                            kind: member.kind(),
                            span: member.span(),
                        }
                    })?;
                    let method_value = self.lower_managed_function_value(member.span(), member.span())?;
                    let target = if class_member_is_static(member) {
                        constructor
                    } else {
                        prototype
                    };
                    self.lower_named_property_store_from_value(
                        target,
                        &member_name,
                        method_value,
                        member.span(),
                    )?;
                }
                SyntaxNodeKind::PropertyDeclaration => {
                    if !class_member_is_static(member) {
                        continue;
                    }
                    let member_name = class_member_name(self.source, member).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedStatement {
                            function_name: self.function_name.to_string(),
                            kind: member.kind(),
                            span: member.span(),
                        }
                    })?;
                    let value = if let Some(initializer) = property_declaration_initializer(member) {
                        self.lower_expression(initializer)?
                    } else {
                        undefined
                    };
                    self.lower_named_property_store_from_value(
                        constructor,
                        &member_name,
                        value,
                        member.span(),
                    )?;
                }
                SyntaxNodeKind::ClassMember => {}
                _ => {
                    return Err(FrontendLoweringError::UnsupportedStatement {
                        function_name: self.function_name.to_string(),
                        kind: member.kind(),
                        span: member.span(),
                    });
                }
            }
        }
        Ok(())
    }

    fn collect_class_plan(
        &self,
        node: &GreenNode,
    ) -> Result<FrontendClassPlan, FrontendLoweringError> {
        collect_class_plan_from_declaration(
            self.source,
            self.function_name,
            node,
            &self.managed_function_values,
        )
    }

    fn lower_new_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let (constructor, arguments) = new_parts(node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let constructor = transparent_expression_root(constructor);
        let constructor_symbol = self
            .checked
            .reference_symbol_for_span(constructor.span());
        if let Some(symbol) = constructor_symbol
            && let Some(constructor_name) = self.checked.builtin_symbol_name(symbol)
        {
            if constructor_name == "ArrayBuffer" {
                if arguments.len() != 1 {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    });
                }
                let byte_length = self.lower_expression(arguments[0])?;
                return self.lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_CREATE_ARRAY_BUFFER,
                    vec![byte_length],
                    node.span(),
                );
            }
            if constructor_name == "DataView" {
                if arguments.is_empty() || arguments.len() > 3 {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    });
                }
                let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, node.span())?;
                let buffer = self.lower_expression(arguments[0])?;
                let byte_offset = if let Some(argument) = arguments.get(1) {
                    self.lower_expression(argument)?
                } else {
                    undefined
                };
                let byte_length = if let Some(argument) = arguments.get(2) {
                    self.lower_expression(argument)?
                } else {
                    undefined
                };
                let present_mask = self.lower_u32_constant_bits(
                    1 | u32::from(arguments.get(1).is_some()) << 1 | u32::from(arguments.get(2).is_some()) << 2,
                    node.span(),
                )?;
                return self.lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_CREATE_DATA_VIEW,
                    vec![buffer, byte_offset, byte_length, present_mask],
                    node.span(),
                );
            }
            if let Some(kind) = source_typed_array_constructor_kind(constructor_name) {
                if arguments.len() > 3 {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    });
                }
                let kind = self.lower_u32_constant_bits(kind, node.span())?;
                let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, node.span())?;
                let arg0 = if let Some(argument) = arguments.first() {
                    self.lower_expression(argument)?
                } else {
                    undefined
                };
                let arg1 = if let Some(argument) = arguments.get(1) {
                    self.lower_expression(argument)?
                } else {
                    undefined
                };
                let arg2 = if let Some(argument) = arguments.get(2) {
                    self.lower_expression(argument)?
                } else {
                    undefined
                };
                let present_mask = self.lower_u32_constant_bits(
                    u32::from(arguments.first().is_some())
                        | (u32::from(arguments.get(1).is_some()) << 1)
                        | (u32::from(arguments.get(2).is_some()) << 2),
                    node.span(),
                )?;
                return self.lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
                    vec![kind, arg0, arg1, arg2, present_mask],
                    node.span(),
                );
            }
            if constructor_name == "VThread" {
                if !arguments.is_empty() {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    });
                }
                return self.lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_CREATE_VTHREAD,
                    Vec::new(),
                    node.span(),
                );
            }
            if constructor_name == "Function" {
                let args = self.lower_argument_array_expression(&arguments, node.span())?;
                return self.lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR,
                    vec![args],
                    node.span(),
                );
            }
        }
        if !arguments.is_empty() {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        }
        if let Some(symbol) = constructor_symbol
            && let Some(plan) = self.class_plans.get(&symbol).cloned()
        {
            let result = self.alloc_value();
            let site = self.alloc_allocation_site(node.span())?;
            self.allocated_objects.push(FrontendAllocatedObjectLayout {
                allocation_site: site,
                family: AllocationFamily::Object,
                debug_name: plan.debug_name.clone(),
                fields: plan
                    .instance_slots
                    .iter()
                    .map(|field| FrontendObjectFieldLayout {
                        field_id: field.slot_id,
                        name: field.name.clone(),
                        storage_kind: field.storage_kind,
                    })
                    .collect(),
            });
            self.push_operation(
                HirOperation::new(
                    Some(result),
                    HirOperationKind::Allocate {
                        site,
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                )
                .with_debug_site(self.debug_site(node.span())?),
            );
            let requires_runtime_prototype = plan.requires_runtime_prototype();
            let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, node.span())?;
            for field in plan.instance_slots {
                let value = match field.initializer {
                    FrontendClassSlotInitializer::Undefined => undefined,
                    FrontendClassSlotInitializer::ManagedFunction(function_span) => {
                        self.lower_managed_function_value(function_span, node.span())?
                    }
                    FrontendClassSlotInitializer::Expression(initializer) => {
                        self.lower_expression(&initializer)?
                    }
                };
                self.push_operation(
                    HirOperation::new(
                        None,
                        HirOperationKind::StoreLocation {
                            base: result,
                            location: MemoryLocation::Field(FieldId::new(field.slot_id)),
                            value,
                            edge_kind: HeapEdgeKind::TaggedValue,
                        },
                        EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
            if requires_runtime_prototype {
                let constructor_value = self.lower_expression(constructor)?;
                let prototype_key = self.lower_named_property_name("prototype", node.span())?;
                let prototype = self.lower_property_load_from_value(
                    constructor_value,
                    prototype_key,
                    node.span(),
                )?;
                self.push_operation(
                    HirOperation::new(
                        None,
                        HirOperationKind::Call {
                            target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_SET_PROTOTYPE),
                            abi: CallAbi::RuntimeSafepoint,
                            args: vec![result, prototype],
                            host_wait: None,
                        },
                        EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
            Ok(result)
        } else {
            Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })
        }
    }

    fn lower_managed_function_value(
        &mut self,
        function_span: TextSpan,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let function_id = self
            .managed_function_values
            .get(&text_span_key(function_span))
            .copied()
            .ok_or_else(|| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::MethodDeclaration,
                span,
            })?;
        self.lower_managed_function_value_by_id(function_id, span)
    }

    fn lower_managed_function_value_by_id(
        &mut self,
        function_id: u32,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let function_id = self.lower_u32_constant_bits(function_id, span)?;
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: vec![function_id],
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn alloc_allocation_site(
        &mut self,
        span: TextSpan,
    ) -> Result<AllocationSiteId, FrontendLoweringError> {
        let raw = self.next_allocation_site;
        self.next_allocation_site = self
            .next_allocation_site
            .checked_add(1)
            .ok_or_else(|| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::NewExpression,
                span,
            })?;
        Ok(AllocationSiteId::new(raw))
    }

    fn lower_binary_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let mut children = direct_child_nodes(node);
        let lhs = children
            .next()
            .ok_or_else(|| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })?;
        let rhs = children
            .next()
            .ok_or_else(|| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })?;
        let operator = direct_significant_tokens(node).next().ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        match operator.kind {
            TokenKind::AmpersandAmpersand => {
                self.lower_short_circuit_binary_expression(node, lhs, rhs, false)
            }
            TokenKind::BarBar => self.lower_short_circuit_binary_expression(node, lhs, rhs, true),
            TokenKind::QuestionQuestion => self.lower_nullish_coalescing_expression(node, lhs, rhs),
            TokenKind::Plus if self.should_lower_source_string_concat(node, lhs, rhs) => {
                self.lower_source_string_concat_expression(lhs, rhs, node.span())
            }
            TokenKind::Plus if self.should_lower_source_dynamic_add(node) => {
                self.lower_source_dynamic_add_expression(lhs, rhs, node.span())
            }
            _ if self
                .source_number_binary_lowering_kind(operator.kind, lhs, rhs)
                .is_some() =>
            {
                self.lower_source_number_binary_expression(
                    self.source_number_binary_lowering_kind(operator.kind, lhs, rhs)
                        .expect("checked source number lowering should exist"),
                    lhs,
                    rhs,
                    node.span(),
                )
            }
            _ if self
                .source_number_word32_lowering_kind(
                    self.checked_expression_type(node),
                    operator.kind,
                    lhs,
                    rhs,
                )
                .is_some() =>
            {
                self.lower_source_number_word32_expression(
                    self.source_number_word32_lowering_kind(
                        self.checked_expression_type(node),
                        operator.kind,
                        lhs,
                        rhs,
                    )
                    .expect("checked source number word32 lowering should exist"),
                    lhs,
                    rhs,
                    node.span(),
                )
            }
            _ if self
                .source_mixed_numeric_comparison_helper_id(operator.kind, lhs, rhs)
                .is_some() =>
            {
                self.lower_source_numeric_comparison_expression(
                    self.source_mixed_numeric_comparison_helper_id(operator.kind, lhs, rhs)
                        .expect("checked mixed numeric comparison helper should exist"),
                    lhs,
                    rhs,
                    node.span(),
                )
            }
            TokenKind::EqualsEquals
            | TokenKind::BangEquals
            | TokenKind::EqualsEqualsEquals
            | TokenKind::BangEqualsEquals => {
                self.lower_equality_expression(node, lhs, rhs, operator.kind)
            }
            _ => {
                let operator = binary_i32_operator(operator).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    }
                })?;
                let lhs = self.lower_expression(lhs)?;
                let rhs = self.lower_expression(rhs)?;
                let result = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(result),
                        HirOperationKind::BinaryI32 {
                            op: operator,
                            lhs,
                            rhs,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
                Ok(result)
            }
        }
    }

    fn lower_assignment_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let Some((lhs, operator, rhs)) = assignment_parts(node) else {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        };
        if operator.kind != TokenKind::Equals {
            match operator.kind {
                TokenKind::PlusEquals
                    if self.should_lower_source_string_concat(node, transparent_expression_root(lhs), rhs) =>
                {
                    return self.lower_string_compound_assignment_expression(
                        transparent_expression_root(lhs),
                        rhs,
                        node.span(),
                    );
                }
                TokenKind::PlusEquals
                    if self.should_lower_source_dynamic_add(node) =>
                {
                    return self.lower_dynamic_compound_assignment_expression(
                        transparent_expression_root(lhs),
                        rhs,
                        node.span(),
                    );
                }
                _ if self
                    .source_number_compound_assignment_f64_op(
                        operator.kind,
                        transparent_expression_root(lhs),
                        rhs,
                    )
                    .is_some() =>
                {
                    return self.lower_source_number_compound_assignment_expression(
                        transparent_expression_root(lhs),
                        self.source_number_compound_assignment_f64_op(
                            operator.kind,
                            transparent_expression_root(lhs),
                            rhs,
                        )
                        .expect("checked source number lowering should exist"),
                        rhs,
                        node.span(),
                    );
                }
                _ if self
                    .source_number_word32_compound_lowering_kind(
                        transparent_expression_root(lhs),
                        operator.kind,
                        rhs,
                    )
                    .is_some() =>
                {
                    return self.lower_source_number_word32_compound_assignment_expression(
                        transparent_expression_root(lhs),
                        self.source_number_word32_compound_lowering_kind(
                            transparent_expression_root(lhs),
                            operator.kind,
                            rhs,
                        )
                        .expect("checked source number word32 lowering should exist"),
                        rhs,
                        node.span(),
                    );
                }
                TokenKind::AmpersandAmpersandEquals
                | TokenKind::BarBarEquals
                | TokenKind::QuestionQuestionEquals => {
                    return self.lower_logical_assignment_expression(
                        transparent_expression_root(lhs),
                        operator.kind,
                        rhs,
                        node.span(),
                    );
                }
                _ if compound_assignment_i32_operator(operator.kind).is_some() => {
                    return self.lower_i32_compound_assignment_expression(
                        transparent_expression_root(lhs),
                        compound_assignment_i32_operator(operator.kind)
                            .expect("checked compound assignment operator should map to i32 lowering"),
                        rhs,
                        node.span(),
                    );
                }
                _ => {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    });
                }
            }
        }
        let target = transparent_expression_root(lhs);
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: lhs.kind(),
                        span: lhs.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: lhs.span(),
                        name: name.clone(),
                    })?;
                let value = self.lower_expression(rhs)?;
                self.store_symbol_value(symbol, value, lhs.span(), name)?;
                Ok(value)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let value = self.lower_expression(rhs)?;
                self.store_assignment_member_reference(
                    &reference,
                    value,
                    self.source_console_log_argument_kind(rhs),
                    node.span(),
                )?;
                Ok(value)
            }
            SyntaxNodeKind::ArrayExpression | SyntaxNodeKind::ObjectExpression => {
                self.validate_supported_assignment_target(target)?;
                let value = self.lower_expression(rhs)?;
                self.lower_assignment_target(target, value)?;
                Ok(value)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: lhs.kind(),
                span: lhs.span(),
            }),
        }
    }

    fn lower_i32_compound_assignment_expression(
        &mut self,
        target: &GreenNode,
        operator: I32BinaryOp,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let rhs = self.lower_expression(rhs)?;
                let updated = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(updated),
                        HirOperationKind::BinaryI32 {
                            op: operator,
                            lhs: current,
                            rhs,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(span)?),
                );
                self.store_symbol_value(symbol, updated, target.span(), name)?;
                Ok(updated)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current = self.load_assignment_member_reference(&reference, target.span())?;
                let rhs = self.lower_expression(rhs)?;
                let updated = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(updated),
                        HirOperationKind::BinaryI32 {
                            op: operator,
                            lhs: current,
                            rhs,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(span)?),
                );
                self.store_assignment_member_reference(
                    &reference,
                    updated,
                    SourceConsoleLogArgumentKind::NumberI32,
                    target.span(),
                )?;
                Ok(updated)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_string_compound_assignment_expression(
        &mut self,
        target: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let target_kind = self.source_console_log_argument_kind(target);
        let rhs_kind = self.source_console_log_argument_kind(rhs);
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let rhs = self.lower_expression(rhs)?;
                let updated = self.lower_source_string_concat_values(
                    target_kind,
                    current,
                    rhs_kind,
                    rhs,
                    span,
                )?;
                self.store_symbol_value(symbol, updated, target.span(), name)?;
                Ok(updated)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current = self.load_assignment_member_reference(&reference, target.span())?;
                let rhs = self.lower_expression(rhs)?;
                let updated = self.lower_source_string_concat_values(
                    target_kind,
                    current,
                    rhs_kind,
                    rhs,
                    span,
                )?;
                self.store_assignment_member_reference(
                    &reference,
                    updated,
                    SourceConsoleLogArgumentKind::StringValue,
                    target.span(),
                )?;
                Ok(updated)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_dynamic_compound_assignment_expression(
        &mut self,
        target: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let target_kind = self.source_console_log_argument_kind(target);
        let rhs_kind = self.source_console_log_argument_kind(rhs);
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let rhs = self.lower_expression(rhs)?;
                let updated = self.lower_source_dynamic_add_values(
                    target_kind,
                    current,
                    rhs_kind,
                    rhs,
                    span,
                )?;
                self.store_symbol_value(symbol, updated, target.span(), name)?;
                Ok(updated)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current = self.load_assignment_member_reference(&reference, target.span())?;
                let rhs = self.lower_expression(rhs)?;
                let updated = self.lower_source_dynamic_add_values(
                    target_kind,
                    current,
                    rhs_kind,
                    rhs,
                    span,
                )?;
                self.store_assignment_member_reference(
                    &reference,
                    updated,
                    SourceConsoleLogArgumentKind::Dynamic,
                    target.span(),
                )?;
                Ok(updated)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_update_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let Some((operand, operator)) = update_expression_parts(node) else {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        };
        let target = transparent_expression_root(operand);
        let arithmetic = match operator.kind {
            TokenKind::PlusPlus => I32BinaryOp::Add,
            TokenKind::MinusMinus => I32BinaryOp::Sub,
            _ => {
                return Err(FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                });
            }
        };
        let is_prefix = operator.span.start() < target.span().start();

        if self.source_runtime_numbers_enabled()
            && Self::checked_type_is_exact(self.checked_expression_type(target), TrackedTypeSet::NUMBER)
        {
            let op = match operator.kind {
                TokenKind::PlusPlus => F64BinaryOp::Add,
                TokenKind::MinusMinus => F64BinaryOp::Sub,
                _ => unreachable!("validated update operator should be ++ or --"),
            };
            let step = self.lower_source_number_from_i32_literal(1, node.span())?;
            return match target.kind() {
                SyntaxNodeKind::IdentifierExpression => {
                    let name = identifier_text(self.source, target).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedExpression {
                            function_name: self.function_name.to_string(),
                            kind: target.kind(),
                            span: target.span(),
                        }
                    })?;
                    let symbol = self
                        .checked
                        .reference_symbol_for_span(target.span())
                        .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                            function_name: self.function_name.to_string(),
                            span: target.span(),
                            name: name.clone(),
                        })?;
                    let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                    let updated = self.lower_source_number_binary_values(
                        SourceNumberBinaryLoweringKind::Arithmetic(op),
                        current,
                        step,
                        node.span(),
                    )?;
                    self.store_symbol_value(symbol, updated, target.span(), name)?;
                    Ok(if is_prefix { updated } else { current })
                }
                SyntaxNodeKind::MemberExpression => {
                    let reference =
                        self.lower_assignment_member_reference(target, significant_span(target))?;
                    let current = self.load_assignment_member_reference(&reference, target.span())?;
                    let updated = self.lower_source_number_binary_values(
                        SourceNumberBinaryLoweringKind::Arithmetic(op),
                        current,
                        step,
                        node.span(),
                    )?;
                    self.store_assignment_member_reference(
                        &reference,
                        updated,
                        SourceConsoleLogArgumentKind::NumberF64,
                        target.span(),
                    )?;
                    Ok(if is_prefix { updated } else { current })
                }
                _ => Err(FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: target.kind(),
                    span: target.span(),
                }),
            };
        }

        let step = self.lower_u32_constant_bits(1, node.span())?;

        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let updated = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(updated),
                        HirOperationKind::BinaryI32 {
                            op: arithmetic,
                            lhs: current,
                            rhs: step,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
                self.store_symbol_value(symbol, updated, target.span(), name)?;
                Ok(if is_prefix { updated } else { current })
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current = self.load_assignment_member_reference(&reference, target.span())?;
                let updated = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(updated),
                        HirOperationKind::BinaryI32 {
                            op: arithmetic,
                            lhs: current,
                            rhs: step,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
                self.store_assignment_member_reference(
                    &reference,
                    updated,
                    SourceConsoleLogArgumentKind::NumberI32,
                    target.span(),
                )?;
                Ok(if is_prefix { updated } else { current })
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_assignment_target(
        &mut self,
        target: &GreenNode,
        value: ValueId,
    ) -> Result<(), FrontendLoweringError> {
        let target = transparent_expression_root(target);
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                self.store_symbol_value(symbol, value, target.span(), name)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                self.store_assignment_member_reference(
                    &reference,
                    value,
                    SourceConsoleLogArgumentKind::Dynamic,
                    target.span(),
                )
            }
            SyntaxNodeKind::ArrayExpression => self.lower_assignment_array_target(target, value),
            SyntaxNodeKind::ObjectExpression => self.lower_assignment_object_target(target, value),
            SyntaxNodeKind::AssignmentExpression => {
                self.lower_defaulted_assignment_target(target, value)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn validate_supported_assignment_target(
        &self,
        target: &GreenNode,
    ) -> Result<(), FrontendLoweringError> {
        let target = transparent_expression_root(target);
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression | SyntaxNodeKind::MemberExpression => Ok(()),
            SyntaxNodeKind::ArrayExpression => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::SpreadElement => {
                            let rest_target =
                                direct_child_nodes(child).next().ok_or_else(|| {
                                    FrontendLoweringError::UnsupportedExpression {
                                        function_name: self.function_name.to_string(),
                                        kind: child.kind(),
                                        span: child.span(),
                                    }
                                })?;
                            self.validate_supported_assignment_target(rest_target)?;
                        }
                        SyntaxNodeKind::AssignmentExpression => {
                            let Some((lhs, operator, _)) = assignment_parts(child) else {
                                return Err(FrontendLoweringError::UnsupportedExpression {
                                    function_name: self.function_name.to_string(),
                                    kind: child.kind(),
                                    span: child.span(),
                                });
                            };
                            if operator.kind != TokenKind::Equals {
                                return Err(FrontendLoweringError::UnsupportedExpression {
                                    function_name: self.function_name.to_string(),
                                    kind: child.kind(),
                                    span: child.span(),
                                });
                            }
                            self.validate_supported_assignment_target(lhs)?;
                        }
                        _ => self.validate_supported_assignment_target(child)?,
                    }
                }
                Ok(())
            }
            SyntaxNodeKind::ObjectExpression => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::ObjectProperty => {
                            let property_target =
                                object_assignment_target(child).ok_or_else(|| {
                                    FrontendLoweringError::UnsupportedExpression {
                                        function_name: self.function_name.to_string(),
                                        kind: child.kind(),
                                        span: child.span(),
                                    }
                                })?;
                            self.validate_supported_assignment_target(property_target)?;
                        }
                        SyntaxNodeKind::SpreadElement => {
                            let rest_target =
                                direct_child_nodes(child).next().ok_or_else(|| {
                                    FrontendLoweringError::UnsupportedExpression {
                                        function_name: self.function_name.to_string(),
                                        kind: child.kind(),
                                        span: child.span(),
                                    }
                                })?;
                            self.validate_supported_assignment_target(rest_target)?;
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            SyntaxNodeKind::AssignmentExpression => {
                let Some((lhs, operator, _)) = assignment_parts(target) else {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    });
                };
                if operator.kind != TokenKind::Equals {
                    return Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    });
                }
                self.validate_supported_assignment_target(lhs)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_assignment_array_target(
        &mut self,
        target: &GreenNode,
        value: ValueId,
    ) -> Result<(), FrontendLoweringError> {
        let mut index = 0usize;
        let mut between_elements = true;
        for element in target.children() {
            match element {
                GreenElement::Token(token) if token.kind == TokenKind::Comma => {
                    if between_elements {
                        index += 1;
                    }
                    between_elements = true;
                }
                GreenElement::Token(_) => {}
                GreenElement::Node(child) => match child.kind() {
                    SyntaxNodeKind::SpreadElement => {
                        let rest_target =
                            direct_child_nodes(child.as_ref()).next().ok_or_else(|| {
                                FrontendLoweringError::UnsupportedExpression {
                                    function_name: self.function_name.to_string(),
                                    kind: child.kind(),
                                    span: child.span(),
                                }
                            })?;
                        let rest_value =
                            self.lower_array_rest_from_value(value, index, child.span())?;
                        self.lower_assignment_target(rest_target, rest_value)?;
                        between_elements = false;
                    }
                    _ => {
                        let element_value = self.lower_indexed_property_load_from_value(
                            value,
                            index,
                            child.span(),
                        )?;
                        self.lower_assignment_target(child.as_ref(), element_value)?;
                        index += 1;
                        between_elements = false;
                    }
                },
            }
        }
        Ok(())
    }

    fn lower_assignment_object_target(
        &mut self,
        target: &GreenNode,
        value: ValueId,
    ) -> Result<(), FrontendLoweringError> {
        let mut excluded_properties = Vec::new();
        for child in direct_child_nodes(target) {
            match child.kind() {
                SyntaxNodeKind::ObjectProperty => {
                    let property_name =
                        binding_property_name(self.source, child).ok_or_else(|| {
                            FrontendLoweringError::UnsupportedExpression {
                                function_name: self.function_name.to_string(),
                                kind: child.kind(),
                                span: child.span(),
                            }
                        })?;
                    let property_target = object_assignment_target(child).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedExpression {
                            function_name: self.function_name.to_string(),
                            kind: child.kind(),
                            span: child.span(),
                        }
                    })?;
                    let property_value = if let Some(slot_guard) = self
                        .member_slot_binding_for_span_optional(significant_span(child))?
                        .map(|binding| binding.slot_guard)
                    {
                        self.lower_named_property_load_from_slot_guard(
                            value,
                            &property_name,
                            slot_guard,
                            child.span(),
                        )?
                    } else {
                        self.lower_named_property_load_from_value(
                            value,
                            &property_name,
                            child.span(),
                        )?
                    };
                    self.lower_assignment_target(property_target, property_value)?;
                    excluded_properties.push(property_name);
                }
                SyntaxNodeKind::SpreadElement => {
                    let rest_target = direct_child_nodes(child).next().ok_or_else(|| {
                        FrontendLoweringError::UnsupportedExpression {
                            function_name: self.function_name.to_string(),
                            kind: child.kind(),
                            span: child.span(),
                        }
                    })?;
                    let rest_value = self.lower_object_rest_from_value(
                        value,
                        &excluded_properties,
                        child.span(),
                    )?;
                    self.lower_assignment_target(rest_target, rest_value)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn lower_defaulted_assignment_target(
        &mut self,
        target: &GreenNode,
        value: ValueId,
    ) -> Result<(), FrontendLoweringError> {
        let Some((lhs, operator, rhs)) = assignment_parts(target) else {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            });
        };
        if operator.kind != TokenKind::Equals {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            });
        }
        let value = self.lower_default_if_undefined(value, rhs, target.span())?;
        self.lower_assignment_target(lhs, value)
    }

    fn lower_member_expression(
        &mut self,
        node: &GreenNode,
        evidence_span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let (receiver, property) =
            member_expression_access(self.source, node).ok_or_else(|| {
                FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                }
            })?;
        if let MemberExpressionProperty::Named(member_name) = &property {
            if let Some(slot_guard) = self
                .member_slot_binding_for_span_optional(evidence_span)?
                .or_else(|| self.member_slot_binding_for_receiver_fallback(receiver, member_name))
                .map(|binding| binding.slot_guard)
            {
                let receiver_value = self.lower_expression(receiver)?;
                return self.lower_named_property_load_from_slot_guard(
                    receiver_value,
                    member_name,
                    slot_guard,
                    evidence_span,
                );
            }
        }
        let receiver_value = self.lower_expression(receiver)?;
        self.lower_member_expression_from_parts(
            receiver_value,
            significant_span(transparent_expression_root(receiver)),
            property,
            evidence_span,
        )
    }

    fn member_slot_binding_for_receiver_fallback(
        &self,
        receiver: &GreenNode,
        member_name: &str,
    ) -> Option<&FrontendMemberSlotBinding> {
        let receiver = transparent_expression_root(receiver);
        if identifier_text(self.source, receiver).as_deref() != Some("this") {
            return None;
        }
        let receiver_type = self.receiver_type?;
        self.member_slots.iter().find(|binding| {
            binding.receiver_type == receiver_type && binding.member_name == member_name
        })
    }

    fn member_slot_binding_for_member_expression_optional(
        &self,
        node: &GreenNode,
        evidence_span: TextSpan,
    ) -> Result<
        Option<(
            SymbolId,
            FrontendMemberSlotBindingKind,
            ReceiverMethodSlotGuard,
            String,
        )>,
        FrontendLoweringError,
    > {
        let Some((receiver, property)) = member_expression_access(self.source, node) else {
            return Ok(None);
        };
        let MemberExpressionProperty::Named(member_name) = property else {
            return Ok(None);
        };
        let binding = self
            .member_slot_binding_for_span_optional(evidence_span)?
            .or_else(|| self.member_slot_binding_for_receiver_fallback(receiver, &member_name));
        let Some(binding) = binding else {
            return Ok(None);
        };
        let receiver_type = binding.receiver_type;
        let binding_kind = binding.kind;
        let slot_guard = binding.slot_guard;
        Ok(Some((receiver_type, binding_kind, slot_guard, member_name)))
    }

    fn lower_member_expression_from_parts(
        &mut self,
        receiver_value: ValueId,
        receiver_span: TextSpan,
        property: MemberExpressionProperty<'_>,
        evidence_span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        if matches!(&property, MemberExpressionProperty::Named(_)) {
            if let Some(slot_guard) = self
                .member_slot_binding_for_span_optional(evidence_span)?
                .map(|binding| binding.slot_guard)
            {
                let MemberExpressionProperty::Named(member_name) = property else {
                    unreachable!("named-member check should preserve named property");
                };
                return self.lower_named_property_load_from_slot_guard(
                    receiver_value,
                    &member_name,
                    slot_guard,
                    evidence_span,
                );
            }
        }
        if let MemberExpressionProperty::Named(member_name) = &property {
            if member_name == "length"
                && let Some(helper) = self.source_array_length_helper_for_span(receiver_span)
            {
                return self.lower_runtime_helper_call_no_safepoint_values(
                    helper,
                    vec![receiver_value],
                    evidence_span,
                );
            }
        }
        let property = self.lower_property_access(receiver_value, receiver_span, property, evidence_span)?;
        self.lower_property_load_from_access(receiver_value, property, evidence_span)
    }

    fn lower_unary_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let operator = first_direct_significant_token(node).map(|token| token.kind);
        let operand = direct_child_nodes(node).next().ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;

        match operator {
            Some(TokenKind::DeleteKeyword) => self.lower_delete_expression(node),
            Some(TokenKind::VoidKeyword) => {
                let _ = self.lower_expression(operand)?;
                self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, node.span())
            }
            Some(TokenKind::TypeofKeyword) => {
                let _ = self.lower_expression(operand)?;
                let kind = self.checked_typeof_literal(operand).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    }
                })?;
                self.lower_source_string_literal(kind, node.span())
            }
            Some(TokenKind::Plus) => {
                let ty = self.checked_expression_type(operand);
                if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
                    || Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN)
                {
                    self.lower_expression(operand)
                } else {
                    Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    })
                }
            }
            Some(TokenKind::Minus) => {
                let ty = self.checked_expression_type(operand);
                if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
                    || Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN)
                {
                    if self.source_runtime_numbers_enabled()
                        && Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
                    {
                        let value = self.lower_expression(operand)?;
                        return self.lower_neg_f64_operation(value, node.span());
                    }
                    let zero = self.lower_u32_constant_bits(0, node.span())?;
                    let value = self.lower_expression(operand)?;
                    self.lower_binary_i32_operation(I32BinaryOp::Sub, zero, value, node.span())
                } else {
                    Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    })
                }
            }
            Some(TokenKind::Tilde) => {
                let ty = self.checked_expression_type(operand);
                if self.source_runtime_numbers_enabled()
                    && Self::checked_type_is_exact(
                        self.checked_expression_type(node),
                        TrackedTypeSet::NUMBER,
                    )
                    && Self::checked_type_supports_word32_coercion(ty)
                {
                    let value = self.lower_source_word32_operand_value(operand, node.span())?;
                    let all_bits = self.lower_u32_constant_bits(u32::MAX, node.span())?;
                    let bits = self.lower_binary_i32_operation(
                        I32BinaryOp::BitXor,
                        value,
                        all_bits,
                        node.span(),
                    )?;
                    self.lower_i32_to_f64_operation(bits, node.span())
                } else if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
                    || Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN)
                {
                    let value = self.lower_expression(operand)?;
                    let all_bits = self.lower_u32_constant_bits(u32::MAX, node.span())?;
                    self.lower_binary_i32_operation(
                        I32BinaryOp::BitXor,
                        value,
                        all_bits,
                        node.span(),
                    )
                } else {
                    Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    })
                }
            }
            Some(TokenKind::Bang) => {
                let ty = self.checked_expression_type(operand);
                if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
                    || Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN)
                {
                    if self.source_runtime_numbers_enabled()
                        && Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
                    {
                        let value = self.lower_expression(operand)?;
                        let truthy = self.lower_truthy_f64_operation(value, node.span())?;
                        let zero = self.lower_u32_constant_bits(0, node.span())?;
                        return self.lower_binary_i32_operation(
                            I32BinaryOp::Eq,
                            truthy,
                            zero,
                            node.span(),
                        );
                    }
                    let value = self.lower_expression(operand)?;
                    let zero = self.lower_u32_constant_bits(0, node.span())?;
                    self.lower_binary_i32_operation(I32BinaryOp::Eq, value, zero, node.span())
                } else if Self::checked_type_is_exact(ty, TrackedTypeSet::NULL)
                    || Self::checked_type_is_exact(ty, TrackedTypeSet::UNDEFINED)
                {
                    let _ = self.lower_expression(operand)?;
                    self.lower_u32_constant_bits(1, node.span())
                } else if Self::checked_type_is_exact(ty, TrackedTypeSet::OBJECT)
                    || Self::checked_type_is_exact(ty, TrackedTypeSet::FUNCTION)
                {
                    let _ = self.lower_expression(operand)?;
                    self.lower_u32_constant_bits(0, node.span())
                } else {
                    Err(FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: node.kind(),
                        span: node.span(),
                    })
                }
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }),
        }
    }

    fn lower_await_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let operand = await_expression_operand(node).ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let value = self.lower_expression(operand)?;
        if self.async_lowering.is_some() {
            let activation = self.load_async_activation_argument(node.span())?;
            let resume_point = self.alloc_async_resume_point();
            self.push_operation(
                HirOperation::new(
                    None,
                    HirOperationKind::Await {
                        activation,
                        awaited: value,
                        resume_point,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::Call),
                )
                .with_debug_site(self.debug_site(node.span())?),
            );
            let continuation = self.alloc_block();
            self.seal_current_block(HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: continuation,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            ));
            self.begin_block(continuation);
            return self.load_async_resume_value_argument(node.span());
        }
        self.lower_runtime_helper_call_values(
            FRONTEND_RUNTIME_HELPER_AWAIT_VALUE,
            vec![value],
            node.span(),
        )
    }

    fn lower_property_load_from_value(
        &mut self,
        base: ValueId,
        property_name: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![base, property_name],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_equality_expression(
        &mut self,
        node: &GreenNode,
        lhs: &GreenNode,
        rhs: &GreenNode,
        operator: TokenKind,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_type = self.checked_expression_type(lhs);
        let rhs_type = self.checked_expression_type(rhs);
        let lowering = self.source_equality_lowering_kind(operator, lhs_type, rhs_type);
        let lhs = self.lower_expression(lhs)?;
        let rhs = self.lower_expression(rhs)?;
        let result = self.alloc_value();
        match lowering {
            SourceEqualityLoweringKind::BinaryI32(op) => {
                self.push_operation(
                    HirOperation::new(
                        Some(result),
                        HirOperationKind::BinaryI32 { op, lhs, rhs },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
            SourceEqualityLoweringKind::CompareF64(op) => {
                self.push_operation(
                    HirOperation::new(
                        Some(result),
                        HirOperationKind::CompareF64 { op, lhs, rhs },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
            SourceEqualityLoweringKind::RuntimeHelper(helper_id) => {
                self.push_operation(
                    HirOperation::new(
                        Some(result),
                        HirOperationKind::Call {
                            target: CallTarget::RuntimeHelper(helper_id),
                            abi: CallAbi::RuntimeNoSafepoint,
                            args: vec![lhs, rhs],
                            host_wait: None,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(node.span())?),
                );
            }
        }
        Ok(result)
    }

    fn lower_property_load_from_access(
        &mut self,
        base: ValueId,
        property: LoweredPropertyAccess,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match property {
            LoweredPropertyAccess::Named(property_name) => {
                self.lower_property_load_from_value(base, property_name, span)
            }
            LoweredPropertyAccess::Indexed { index, kind } => {
                self.lower_indexed_property_load_from_values(base, index, kind, span)
            }
        }
    }

    fn lower_named_property_load_from_value(
        &mut self,
        base: ValueId,
        member_name: &str,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_name = self.lower_named_property_name(member_name, span)?;
        self.lower_property_load_from_value(base, property_name, span)
    }

    fn lower_named_property_store_from_value(
        &mut self,
        base: ValueId,
        member_name: &str,
        value: ValueId,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        let property_name = self.lower_named_property_name(member_name, span)?;
        self.lower_property_store_from_values(base, property_name, value, span)
    }

    fn lower_indexed_property_load_from_value(
        &mut self,
        base: ValueId,
        index: usize,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let index =
            i32::try_from(index).map_err(|_| FrontendLoweringError::UnsupportedBinding {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::ArrayBindingPattern,
                span,
            })?;
        let property_name = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(property_name),
                HirOperationKind::ConstantI32(index),
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        self.lower_property_load_from_value(base, property_name, span)
    }

    fn lower_indexed_property_load_from_values(
        &mut self,
        base: ValueId,
        index: ValueId,
        kind: IndexedPropertyAccessKind,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(kind.load_helper()),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![base, index],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_conditional_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let children = direct_child_nodes(node).collect::<Vec<_>>();
        if children.len() < 3 {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        }
        let condition = children[0];
        let when_true = children[1];
        let when_false = children[2];
        let condition_value = self.lower_expression_branch_condition(condition)?;
        let branch_entry_locals = self.locals.clone();
        let true_block = self.alloc_block();
        let false_block = self.alloc_block();
        let join_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: condition_value,
                    then_target: true_block,
                    else_target: false_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );

        let mut predecessors = Vec::new();
        let mut result_inputs = Vec::new();

        self.begin_block(true_block);
        self.locals = branch_entry_locals.clone();
        let true_value = self.lower_expression(when_true)?;
        if let Some((predecessor, locals)) =
            self.finish_branch_to_join(when_true.span(), join_block)?
        {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, true_value));
        }

        self.begin_block(false_block);
        self.locals = branch_entry_locals;
        let false_value = self.lower_expression(when_false)?;
        if let Some((predecessor, locals)) =
            self.finish_branch_to_join(when_false.span(), join_block)?
        {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, false_value));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(node.span(), predecessors)?;
        self.merge_expression_values(node.span(), result_inputs)
    }

    fn lower_short_circuit_binary_expression(
        &mut self,
        node: &GreenNode,
        lhs: &GreenNode,
        rhs: &GreenNode,
        short_circuit_on_truthy: bool,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_value = self.lower_expression(lhs)?;
        let condition_value =
            self.lower_branch_condition_value(lhs_value, self.checked_expression_type(lhs), lhs.span())?;
        let condition_block = self
            .current_block
            .expect("frontend lowering should have an active block while lowering short-circuit expressions");
        let branch_entry_locals = self.locals.clone();
        let rhs_block = self.alloc_block();
        let join_block = self.alloc_block();
        let (then_target, else_target) = if short_circuit_on_truthy {
            (join_block, rhs_block)
        } else {
            (rhs_block, join_block)
        };
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: condition_value,
                    then_target,
                    else_target,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );

        self.begin_block(rhs_block);
        self.locals = branch_entry_locals.clone();
        let rhs_value = self.lower_expression(rhs)?;
        let rhs_exit = self.finish_branch_to_join(rhs.span(), join_block)?;

        let mut predecessors = vec![(condition_block, branch_entry_locals)];
        let mut result_inputs = vec![(condition_block, lhs_value)];
        if let Some((predecessor, locals)) = rhs_exit {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, rhs_value));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(node.span(), predecessors)?;
        self.merge_expression_values(node.span(), result_inputs)
    }

    fn lower_nullish_coalescing_expression(
        &mut self,
        node: &GreenNode,
        lhs: &GreenNode,
        rhs: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_value = self.lower_expression(lhs)?;
        let condition = self.lower_is_nullish_check(lhs_value, lhs.span())?;
        self.lower_branching_merge_expression(condition, true, lhs_value, node.span(), |this| {
            this.lower_expression(rhs)
        })
    }

    fn lower_logical_assignment_expression(
        &mut self,
        target: &GreenNode,
        operator: TokenKind,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current_value = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let (condition, assign_on_true) = self.lower_logical_assignment_condition(
                    current_value,
                    self.checked_expression_type(target),
                    operator,
                    target.span(),
                )?;
                self.lower_branching_merge_expression(
                    condition,
                    assign_on_true,
                    current_value,
                    span,
                    move |this| {
                        let value = this.lower_expression(rhs)?;
                        this.store_symbol_value(symbol, value, target.span(), name.clone())?;
                        Ok(value)
                    },
                )
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current_value =
                    self.load_assignment_member_reference(&reference, significant_span(target))?;
                let (condition, assign_on_true) = self.lower_logical_assignment_condition(
                    current_value,
                    self.checked_expression_type(target),
                    operator,
                    target.span(),
                )?;
                self.lower_branching_merge_expression(
                    condition,
                    assign_on_true,
                    current_value,
                    span,
                    move |this| {
                        let value = this.lower_expression(rhs)?;
                        this.store_assignment_member_reference(
                            &reference,
                            value,
                            this.source_console_log_argument_kind(rhs),
                            span,
                        )?;
                        Ok(value)
                    },
                )
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span,
            }),
        }
    }

    fn lower_property_store_from_values(
        &mut self,
        base: ValueId,
        property_name: ValueId,
        value: ValueId,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        let helper = if self.strict_mode {
            FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT
        } else {
            FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
        };
        self.push_operation(
            HirOperation::new(
                None,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![base, property_name, value],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(())
    }

    fn lower_property_store_from_access(
        &mut self,
        base: ValueId,
        property: LoweredPropertyAccess,
        value: ValueId,
        value_kind: SourceConsoleLogArgumentKind,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        match property {
            LoweredPropertyAccess::Named(property_name) => {
                self.lower_property_store_from_values(base, property_name, value, span)
            }
            LoweredPropertyAccess::Indexed { index, kind } => {
                self.lower_indexed_property_store_from_values(
                    base,
                    index,
                    kind,
                    value,
                    value_kind,
                    span,
                )
            }
        }
    }

    fn lower_indexed_property_store_from_values(
        &mut self,
        base: ValueId,
        index: ValueId,
        kind: IndexedPropertyAccessKind,
        value: ValueId,
        value_kind: SourceConsoleLogArgumentKind,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        let args = if kind.is_source_array() {
            let kind_value = self.lower_u32_constant_bits(value_kind.code(), span)?;
            vec![base, index, kind_value, value]
        } else {
            vec![base, index, value]
        };
        self.push_operation(
            HirOperation::new(
                None,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(kind.store_helper()),
                    abi: CallAbi::RuntimeSafepoint,
                    args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(())
    }

    fn lower_delete_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let target = direct_child_nodes(node).next().ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        let target = transparent_expression_root(target);
        let (receiver, property) =
            member_expression_access(self.source, target).ok_or_else(|| {
                FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                }
            })?;
        let base = self.lower_expression(receiver)?;
        let property_name = self.lower_property_key(property, node.span())?;
        let helper = if self.strict_mode {
            FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT
        } else {
            FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![base, property_name],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_logical_assignment_condition(
        &mut self,
        current_value: ValueId,
        current_type: CheckedType,
        operator: TokenKind,
        span: TextSpan,
    ) -> Result<(ValueId, bool), FrontendLoweringError> {
        match operator {
            TokenKind::AmpersandAmpersandEquals => Ok((
                self.lower_branch_condition_value(current_value, current_type, span)?,
                true,
            )),
            TokenKind::BarBarEquals => Ok((
                self.lower_branch_condition_value(current_value, current_type, span)?,
                false,
            )),
            TokenKind::QuestionQuestionEquals => {
                Ok((self.lower_is_nullish_check(current_value, span)?, true))
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::AssignmentExpression,
                span,
            }),
        }
    }

    fn lower_property_key(
        &mut self,
        property: MemberExpressionProperty<'_>,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match property {
            MemberExpressionProperty::Named(member_name) => {
                self.lower_named_property_name(&member_name, span)
            }
            MemberExpressionProperty::Computed(key_expression) => {
                if let Some(member_name) = static_computed_property_name(
                    self.source,
                    transparent_expression_root(key_expression),
                ) {
                    self.lower_named_property_name(&member_name, span)
                } else {
                    self.lower_expression(key_expression)
                }
            }
        }
    }

    fn lower_property_access(
        &mut self,
        base: ValueId,
        receiver_span: TextSpan,
        property: MemberExpressionProperty<'_>,
        span: TextSpan,
    ) -> Result<LoweredPropertyAccess, FrontendLoweringError> {
        if let Some(bounds) = self.bounds_check_for_span(span) {
            if let MemberExpressionProperty::Computed(key_expression) = property {
                return self.lower_checked_index_property_access(
                    base,
                    receiver_span,
                    key_expression,
                    bounds,
                    span,
                );
            }
        }
        self.lower_property_key(property, span)
            .map(LoweredPropertyAccess::Named)
    }

    fn bounds_check_for_span(&self, span: TextSpan) -> Option<CheckedBoundsCheckEvidenceKind> {
        self.checked
            .bounds_check_evidence_for_span(span)
            .next()
            .map(|fact| fact.kind)
    }

    fn source_array_representation_for_span(
        &self,
        span: TextSpan,
    ) -> Option<CheckedSourceArrayRepresentationKind> {
        self.checked.source_array_representation_for_span(span).or_else(|| {
            self.checked
                .reference_symbol_for_span(span)
                .or_else(|| self.checked.binding_symbol_for_span(span))
                .and_then(|symbol| self.source_array_representations.get(&symbol).copied())
        }).or_else(|| {
            let name = self.source.text_for_span(span)?;
            let mut matches = self
                .source_array_representations
                .iter()
                .filter(|(symbol, _)| {
                    self.checked.symbol_names[symbol.raw()] == name
                        && (self.locals.contains_key(symbol)
                            || self.source_global_slots.contains_key(symbol)
                            || self.ambient_slots.contains_key(symbol))
                })
                .map(|(_, kind)| *kind);
            let first = matches.next()?;
            if matches.next().is_some() {
                None
            } else {
                Some(first)
            }
        })
    }

    fn source_array_indexed_access_kind_for_span(
        &self,
        span: TextSpan,
    ) -> Option<IndexedPropertyAccessKind> {
        self.source_array_representation_for_span(span)
            .map(IndexedPropertyAccessKind::from_source_array_representation)
    }

    fn source_array_length_helper_for_span(&self, span: TextSpan) -> Option<RuntimeHelperId> {
        self.source_array_representation_for_span(span)
            .map(source_array_length_helper_for_representation)
    }

    fn lower_checked_index_property_access(
        &mut self,
        base: ValueId,
        receiver_span: TextSpan,
        key_expression: &GreenNode,
        evidence: CheckedBoundsCheckEvidenceKind,
        span: TextSpan,
    ) -> Result<LoweredPropertyAccess, FrontendLoweringError> {
        let source_array_kind = self.source_array_indexed_access_kind_for_span(receiver_span);
        if let CheckedBoundsCheckEvidenceKind::FixedLength { index, .. } = evidence {
            let index = self.lower_u32_constant_bits(index, span)?;
            return Ok(LoweredPropertyAccess::Indexed {
                index,
                kind: source_array_kind.unwrap_or(IndexedPropertyAccessKind::ArrayElement),
            });
        }
        let index = self.lower_expression(key_expression)?;
        let (length, indexed_kind) = match evidence {
            CheckedBoundsCheckEvidenceKind::RuntimeLength { metadata } => (
                self.lower_index_length_metadata(base, receiver_span, metadata, span)?,
                Some(match metadata {
                    IndexedLengthMetadataKind::ArrayObjectLength => {
                        source_array_kind
                            .unwrap_or(IndexedPropertyAccessKind::from_metadata(metadata))
                    }
                    IndexedLengthMetadataKind::TypedArrayElementLength => {
                        IndexedPropertyAccessKind::from_metadata(metadata)
                    }
                }),
            ),
            CheckedBoundsCheckEvidenceKind::FixedLength { .. } => unreachable!(
                "fixed-length bounds checks should return before runtime metadata lowering"
            ),
        };
        if self.source_runtime_numbers_enabled()
            && Self::checked_type_is_exact(
                self.checked_expression_type(key_expression),
                TrackedTypeSet::NUMBER,
            )
            && indexed_kind.is_some_and(IndexedPropertyAccessKind::is_source_array)
        {
            return Ok(LoweredPropertyAccess::Indexed {
                index,
                kind: indexed_kind.expect("checked above"),
            });
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::CheckBounds { index, length },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(match indexed_kind {
            Some(kind) => LoweredPropertyAccess::Indexed {
                index: result,
                kind,
            },
            None => LoweredPropertyAccess::Named(result),
        })
    }

    fn lower_index_length_metadata(
        &mut self,
        base: ValueId,
        receiver_span: TextSpan,
        metadata: IndexedLengthMetadataKind,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let helper = match metadata {
            IndexedLengthMetadataKind::ArrayObjectLength => self
                .source_array_length_helper_for_span(receiver_span)
                .unwrap_or(FRONTEND_RUNTIME_HELPER_ARRAY_LENGTH),
            IndexedLengthMetadataKind::TypedArrayElementLength => {
                FRONTEND_RUNTIME_HELPER_TYPED_ARRAY_LENGTH
            }
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: vec![base],
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_named_property_name(
        &mut self,
        member_name: &str,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_id = if let Some(pool) = &self.string_literal_pool {
            let id = pool.borrow_mut().intern(member_name);
            i32::try_from(id).map_err(|_| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::MemberExpression,
                span,
            })?
        } else if let Some(id) = self.named_property_ids.get(member_name).copied() {
            id
        } else {
            let id = self.next_named_property_id;
            self.next_named_property_id += 1;
            self.named_property_ids.insert(member_name.to_string(), id);
            id
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::ConstantI32(property_id),
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_object_member_property_name(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_name = direct_child_nodes(node).next().ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            }
        })?;
        if let Some(member_name) = binding_property_name(self.source, node) {
            self.lower_named_property_name(&member_name, property_name.span())
        } else {
            self.lower_expression(property_name)
        }
    }

    fn lower_default_if_undefined(
        &mut self,
        value: ValueId,
        default_expression: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let condition = self.lower_is_undefined_check(value, span)?;
        self.lower_branching_merge_expression(condition, true, value, span, |this| {
            this.lower_expression(default_expression)
        })
    }

    fn lower_is_nullish_check(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_IS_NULLISH),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: vec![value],
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_is_undefined_check(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_IS_UNDEFINED),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: vec![value],
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_array_rest_from_value(
        &mut self,
        base: ValueId,
        start_index: usize,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let start_index =
            u32::try_from(start_index).map_err(|_| FrontendLoweringError::UnsupportedBinding {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::ArrayBindingPattern,
                span,
            })?;
        let start_value = self.lower_u32_constant_bits(start_index, span)?;
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_ARRAY_REST),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![base, start_value],
                    host_wait: None,
                },
                EffectBundle::default()
                    .with_safepoint(SafepointBehavior::Call)
                    .with_allocation(AllocationBehavior::Nursery),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_object_rest_from_value(
        &mut self,
        base: ValueId,
        excluded_properties: &[String],
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let mut args = Vec::with_capacity(excluded_properties.len() + 1);
        args.push(base);
        for property in excluded_properties {
            args.push(self.lower_named_property_name(property, span)?);
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_OBJECT_REST),
                    abi: CallAbi::RuntimeSafepoint,
                    args,
                    host_wait: None,
                },
                EffectBundle::default()
                    .with_safepoint(SafepointBehavior::Call)
                    .with_allocation(AllocationBehavior::Nursery),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_u32_constant_bits(
        &mut self,
        value: u32,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::ConstantI32(i32::from_ne_bytes(value.to_ne_bytes())),
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_slot_version_guard_check(
        &mut self,
        receiver: ValueId,
        location: MemoryLocation,
        expected_version: u32,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let loaded_version = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(loaded_version),
                HirOperationKind::LoadLocation {
                    base: receiver,
                    location,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        let expected = self.lower_u32_constant_bits(expected_version, span)?;
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    lhs: loaded_version,
                    rhs: expected,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_slot_guard_check(
        &mut self,
        receiver: ValueId,
        slot_guard: ReceiverMethodSlotGuard,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let mut combined = None;
        if let Some(guard) = slot_guard.prototype_version {
            let condition = self.lower_slot_version_guard_check(
                receiver,
                MemoryLocation::PrototypeVersionToken(VersionTokenId::new(guard.token_id)),
                guard.expected_version,
                span,
            )?;
            combined = Some(condition);
        }
        if let Some(guard) = slot_guard.descriptor_version {
            let condition = self.lower_slot_version_guard_check(
                receiver,
                MemoryLocation::DescriptorVersionToken(VersionTokenId::new(guard.token_id)),
                guard.expected_version,
                span,
            )?;
            combined = Some(if let Some(previous) = combined {
                let result = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(result),
                        HirOperationKind::BinaryI32 {
                            op: I32BinaryOp::BitAnd,
                            lhs: previous,
                            rhs: condition,
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(span)?),
                );
                result
            } else {
                condition
            });
        }
        combined.map_or_else(|| self.lower_u32_constant_bits(1, span), Ok)
    }

    fn lower_guarded_named_property_load_from_value(
        &mut self,
        base: ValueId,
        member_name: &str,
        slot_guard: ReceiverMethodSlotGuard,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_name = self.lower_named_property_name(member_name, span)?;
        let guard = self.lower_slot_guard_check(base, slot_guard, span)?;
        let branch_entry_locals = self.locals.clone();
        let fast_block = self.alloc_block();
        let slow_block = self.alloc_block();
        let join_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: guard,
                    then_target: fast_block,
                    else_target: slow_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );

        let mut predecessors = Vec::new();
        let mut result_inputs = Vec::new();

        self.begin_block(fast_block);
        self.locals = branch_entry_locals.clone();
        let fast_result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(fast_result),
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(FieldId::new(slot_guard.slot_id)),
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        if let Some((predecessor, locals)) = self.finish_branch_to_join(span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, fast_result));
        }

        self.begin_block(slow_block);
        self.locals = branch_entry_locals;
        let slow_result = self.lower_property_load_from_value(base, property_name, span)?;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, slow_result));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(span, predecessors)?;
        self.merge_expression_values(span, result_inputs)
    }

    fn lower_named_property_load_from_slot_guard(
        &mut self,
        base: ValueId,
        member_name: &str,
        slot_guard: ReceiverMethodSlotGuard,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        if slot_guard.has_runtime_version_guards() {
            return self.lower_guarded_named_property_load_from_value(
                base,
                member_name,
                slot_guard,
                span,
            );
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(FieldId::new(slot_guard.slot_id)),
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_guarded_named_property_store_from_value(
        &mut self,
        base: ValueId,
        member_name: &str,
        slot_guard: ReceiverMethodSlotGuard,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_name = self.lower_named_property_name(member_name, span)?;
        let guard = self.lower_slot_guard_check(base, slot_guard, span)?;
        let branch_entry_locals = self.locals.clone();
        let fast_block = self.alloc_block();
        let slow_block = self.alloc_block();
        let join_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: guard,
                    then_target: fast_block,
                    else_target: slow_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );

        let mut predecessors = Vec::new();

        self.begin_block(fast_block);
        self.locals = branch_entry_locals.clone();
        self.push_operation(
            HirOperation::new(
                None,
                HirOperationKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(FieldId::new(slot_guard.slot_id)),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                },
                EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        if let Some(exit) = self.finish_branch_to_join(span, join_block)? {
            predecessors.push(exit);
        }

        self.begin_block(slow_block);
        self.locals = branch_entry_locals;
        self.lower_property_store_from_values(base, property_name, value, span)?;
        if let Some(exit) = self.finish_branch_to_join(span, join_block)? {
            predecessors.push(exit);
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(span, predecessors)?;
        Ok(value)
    }

    fn lower_assignment_member_reference(
        &mut self,
        node: &GreenNode,
        evidence_span: TextSpan,
    ) -> Result<LoweredAssignmentMemberReference, FrontendLoweringError> {
        let (receiver, property) =
            member_expression_access(self.source, node).ok_or_else(|| {
                FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                }
            })?;
        if matches!(&property, MemberExpressionProperty::Named(_)) {
            if let Some((binding_kind, slot_guard)) = self
                .member_slot_binding_for_span_optional(evidence_span)?
                .map(|binding| (binding.kind, binding.slot_guard))
            {
                if let FrontendMemberSlotBindingKind::Property(_) = binding_kind {
                    let base = self.lower_expression(receiver)?;
                    let MemberExpressionProperty::Named(member_name) = property else {
                        unreachable!("named-member check should preserve named property");
                    };
                    if slot_guard.has_runtime_version_guards() {
                        return Ok(LoweredAssignmentMemberReference::GuardedNamed {
                            base,
                            member_name,
                            slot_guard,
                        });
                    }
                    return Ok(LoweredAssignmentMemberReference::DirectSlot {
                        base,
                        slot_id: slot_guard.slot_id,
                    });
                }
            }
        }
        let base = self.lower_expression(receiver)?;
        let property = self.lower_property_access(
            base,
            significant_span(transparent_expression_root(receiver)),
            property,
            evidence_span,
        )?;
        Ok(LoweredAssignmentMemberReference::Generic { base, property })
    }

    fn load_assignment_member_reference(
        &mut self,
        reference: &LoweredAssignmentMemberReference,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match reference {
            LoweredAssignmentMemberReference::DirectSlot { base, slot_id } => {
                let result = self.alloc_value();
                self.push_operation(
                    HirOperation::new(
                        Some(result),
                        HirOperationKind::LoadLocation {
                            base: *base,
                            location: MemoryLocation::Field(FieldId::new(*slot_id)),
                        },
                        EffectBundle::default(),
                    )
                    .with_debug_site(self.debug_site(span)?),
                );
                Ok(result)
            }
            LoweredAssignmentMemberReference::GuardedNamed {
                base,
                member_name,
                slot_guard,
            } => self.lower_guarded_named_property_load_from_value(
                *base,
                member_name,
                *slot_guard,
                span,
            ),
            LoweredAssignmentMemberReference::Generic { base, property } => {
                self.lower_property_load_from_access(*base, *property, span)
            }
        }
    }

    fn store_assignment_member_reference(
        &mut self,
        reference: &LoweredAssignmentMemberReference,
        value: ValueId,
        value_kind: SourceConsoleLogArgumentKind,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        match reference {
            LoweredAssignmentMemberReference::DirectSlot { base, slot_id } => {
                self.push_operation(
                    HirOperation::new(
                        None,
                        HirOperationKind::StoreLocation {
                            base: *base,
                            location: MemoryLocation::Field(FieldId::new(*slot_id)),
                            value,
                            edge_kind: HeapEdgeKind::TaggedValue,
                        },
                        EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                    )
                    .with_debug_site(self.debug_site(span)?),
                );
                Ok(())
            }
            LoweredAssignmentMemberReference::GuardedNamed {
                base,
                member_name,
                slot_guard,
            } => self
                .lower_guarded_named_property_store_from_value(
                    *base,
                    member_name,
                    *slot_guard,
                    value,
                    span,
                )
                .map(|_| ()),
            LoweredAssignmentMemberReference::Generic { base, property } => {
                self.lower_property_store_from_access(*base, *property, value, value_kind, span)
            }
        }
    }

    fn lower_branching_merge_expression<F>(
        &mut self,
        condition: ValueId,
        take_alternate_on_true: bool,
        current_value: ValueId,
        span: TextSpan,
        lower_alternate: F,
    ) -> Result<ValueId, FrontendLoweringError>
    where
        F: FnOnce(&mut Self) -> Result<ValueId, FrontendLoweringError>,
    {
        let branch_entry_locals = self.locals.clone();
        let alternate_block = self.alloc_block();
        let current_block = self.alloc_block();
        let join_block = self.alloc_block();
        let (then_target, else_target) = if take_alternate_on_true {
            (alternate_block, current_block)
        } else {
            (current_block, alternate_block)
        };
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition,
                    then_target,
                    else_target,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );

        let mut predecessors = Vec::new();
        let mut result_inputs = Vec::new();

        self.begin_block(alternate_block);
        self.locals = branch_entry_locals.clone();
        let alternate_value = lower_alternate(self)?;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, alternate_value));
        }

        self.begin_block(current_block);
        self.locals = branch_entry_locals;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, current_value));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(span, predecessors)?;
        self.merge_expression_values(span, result_inputs)
    }

    fn lower_guarded_member_call(
        &mut self,
        receiver: ValueId,
        receiver_type: SymbolId,
        binding_kind: FrontendMemberSlotBindingKind,
        member_name: &str,
        slot_guard: ReceiverMethodSlotGuard,
        callee_span: TextSpan,
        call_span: TextSpan,
        arguments: &[&GreenNode],
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_name = self.lower_named_property_name(member_name, callee_span)?;
        let guard = self.lower_slot_guard_check(receiver, slot_guard, callee_span)?;
        let branch_entry_locals = self.locals.clone();
        let fast_block = self.alloc_block();
        let slow_block = self.alloc_block();
        let join_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: guard,
                    then_target: fast_block,
                    else_target: slow_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(call_span)?),
        );

        let mut predecessors = Vec::new();
        let mut result_inputs = Vec::new();

        self.begin_block(fast_block);
        self.locals = branch_entry_locals.clone();
        let fast_callee = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(fast_callee),
                HirOperationKind::LoadLocation {
                    base: receiver,
                    location: MemoryLocation::Field(FieldId::new(slot_guard.slot_id)),
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(callee_span)?),
        );
        self.call_sites
            .push(FrontendCallSiteLowering::GuardedReceiverMethod {
                span: callee_span,
                callee: fast_callee,
                receiver_type,
                member_name: member_name.to_string(),
                slot_guard,
            });
        let passes_receiver = binding_kind.passes_call_receiver();
        let mut fast_args = Vec::with_capacity(arguments.len() + usize::from(passes_receiver));
        if passes_receiver {
            fast_args.push(receiver);
        }
        for argument in arguments {
            fast_args.push(self.lower_expression(argument)?);
        }
        let fast_result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(fast_result),
                HirOperationKind::Call {
                    target: CallTarget::Indirect(fast_callee),
                    abi: CallAbi::Managed,
                    args: fast_args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(call_span)?),
        );
        if let Some((predecessor, locals)) = self.finish_branch_to_join(call_span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, fast_result));
        }

        self.begin_block(slow_block);
        self.locals = branch_entry_locals;
        let slow_callee =
            self.lower_property_load_from_value(receiver, property_name, callee_span)?;
        let mut slow_args = Vec::with_capacity(arguments.len() + usize::from(passes_receiver));
        if passes_receiver {
            slow_args.push(receiver);
        }
        for argument in arguments {
            slow_args.push(self.lower_expression(argument)?);
        }
        let slow_result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(slow_result),
                HirOperationKind::Call {
                    target: CallTarget::Indirect(slow_callee),
                    abi: CallAbi::Managed,
                    args: slow_args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(call_span)?),
        );
        if let Some((predecessor, locals)) = self.finish_branch_to_join(call_span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, slow_result));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(call_span, predecessors)?;
        self.merge_expression_values(call_span, result_inputs)
    }

    fn lower_runtime_helper_call_values(
        &mut self,
        helper_id: RuntimeHelperId,
        args: Vec<ValueId>,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper_id),
                    abi: CallAbi::RuntimeSafepoint,
                    args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_runtime_helper_call_no_safepoint_values(
        &mut self,
        helper_id: RuntimeHelperId,
        args: Vec<ValueId>,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper_id),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args,
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_generic_member_call_from_value(
        &mut self,
        receiver: ValueId,
        member_name: &str,
        arguments: &[&GreenNode],
        callee_span: TextSpan,
        call_span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let property_name = self.lower_named_property_name(member_name, callee_span)?;
        let callee = self.lower_property_load_from_value(receiver, property_name, callee_span)?;
        let mut lowered_args = Vec::with_capacity(arguments.len() + 1);
        lowered_args.push(receiver);
        for argument in arguments {
            lowered_args.push(self.lower_expression(argument)?);
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::Indirect(callee),
                    abi: CallAbi::Managed,
                    args: lowered_args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(call_span)?),
        );
        Ok(result)
    }

    fn lower_source_intrinsic_method_call_from_value(
        &mut self,
        receiver: ValueId,
        arguments: &[&GreenNode],
        helper_id: RuntimeHelperId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, span)?;
        let arg0 = if let Some(argument) = arguments.first() {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        let arg1 = if let Some(argument) = arguments.get(1) {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        self.lower_runtime_helper_call_values(helper_id, vec![receiver, arg0, arg1], span)
    }

    fn lower_source_data_view_get_call_from_value(
        &mut self,
        receiver: ValueId,
        kind: ValueId,
        arguments: &[&GreenNode],
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, span)?;
        let byte_offset = if let Some(argument) = arguments.first() {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        let little_endian = if let Some(argument) = arguments.get(1) {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        self.lower_runtime_helper_call_values(
            FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET,
            vec![receiver, kind, byte_offset, little_endian],
            span,
        )
    }

    fn lower_source_data_view_set_call_from_value(
        &mut self,
        receiver: ValueId,
        kind: ValueId,
        arguments: &[&GreenNode],
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let undefined = self.lower_u32_constant_bits(UNDEFINED_VALUE as u32, span)?;
        let byte_offset = if let Some(argument) = arguments.first() {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        let value = if let Some(argument) = arguments.get(1) {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        let little_endian = if let Some(argument) = arguments.get(2) {
            self.lower_expression(argument)?
        } else {
            undefined
        };
        self.lower_runtime_helper_call_values(
            FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET,
            vec![receiver, kind, byte_offset, value, little_endian],
            span,
        )
    }

    fn lower_guarded_source_array_intrinsic_call(
        &mut self,
        receiver_node: &GreenNode,
        member_name: &str,
        arguments: &[&GreenNode],
        helper_id: RuntimeHelperId,
        callee_span: TextSpan,
        call_span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let receiver = self.lower_expression(receiver_node)?;
        let guard = self.lower_runtime_helper_call_no_safepoint_values(
            FRONTEND_RUNTIME_HELPER_IS_SOURCE_ARRAY,
            vec![receiver],
            callee_span,
        )?;
        let branch_entry_locals = self.locals.clone();
        let fast_block = self.alloc_block();
        let slow_block = self.alloc_block();
        let join_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: guard,
                    then_target: fast_block,
                    else_target: slow_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(call_span)?),
        );

        let mut predecessors = Vec::new();
        let mut result_inputs = Vec::new();

        self.begin_block(fast_block);
        self.locals = branch_entry_locals.clone();
        let fast_result = self.lower_source_intrinsic_method_call_from_value(
            receiver,
            arguments,
            helper_id,
            call_span,
        )?;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(call_span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, fast_result));
        }

        self.begin_block(slow_block);
        self.locals = branch_entry_locals;
        let slow_result = self.lower_generic_member_call_from_value(
            receiver,
            member_name,
            arguments,
            callee_span,
            call_span,
        )?;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(call_span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, slow_result));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(call_span, predecessors)?;
        self.merge_expression_values(call_span, result_inputs)
    }

    fn lower_guarded_source_array_push_call(
        &mut self,
        receiver_node: &GreenNode,
        member_name: &str,
        arguments: &[&GreenNode],
        callee_span: TextSpan,
        call_span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let receiver_span = significant_span(transparent_expression_root(receiver_node));
        let fast_helper = self
            .source_array_representation_for_span(receiver_span)
            .map(source_array_push_helper_for_representation)
            .unwrap_or(FRONTEND_RUNTIME_HELPER_ARRAY_PUSH);
        let receiver = self.lower_expression(receiver_node)?;
        let guard = self.lower_runtime_helper_call_no_safepoint_values(
            FRONTEND_RUNTIME_HELPER_IS_SOURCE_ARRAY,
            vec![receiver],
            callee_span,
        )?;
        let branch_entry_locals = self.locals.clone();
        let fast_block = self.alloc_block();
        let slow_block = self.alloc_block();
        let join_block = self.alloc_block();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Branch {
                    condition: guard,
                    then_target: fast_block,
                    else_target: slow_block,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(call_span)?),
        );

        let mut predecessors = Vec::new();
        let mut result_inputs = Vec::new();

        self.begin_block(fast_block);
        self.locals = branch_entry_locals.clone();
        let value_kind = self.lower_u32_constant_bits(
            self.source_console_log_argument_kind(arguments[0]).code(),
            call_span,
        )?;
        let value = self.lower_expression(arguments[0])?;
        let fast_result = self.lower_runtime_helper_call_values(
            fast_helper,
            vec![receiver, value_kind, value],
            call_span,
        )?;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(call_span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, fast_result));
        }

        self.begin_block(slow_block);
        self.locals = branch_entry_locals;
        let slow_result = self.lower_generic_member_call_from_value(
            receiver,
            member_name,
            arguments,
            callee_span,
            call_span,
        )?;
        if let Some((predecessor, locals)) = self.finish_branch_to_join(call_span, join_block)? {
            predecessors.push((predecessor, locals));
            result_inputs.push((predecessor, slow_result));
        }

        self.begin_block(join_block);
        self.locals = self.merge_branch_locals(call_span, predecessors)?;
        self.merge_expression_values(call_span, result_inputs)
    }

    fn try_lower_source_intrinsic_call(
        &mut self,
        node: &GreenNode,
        callee_node: &GreenNode,
        arguments: &[&GreenNode],
    ) -> Result<Option<ValueId>, FrontendLoweringError> {
        let callee_root = transparent_expression_root(callee_node);
        let Some((receiver, property)) = member_expression_access(self.source, callee_root) else {
            return Ok(None);
        };
        let MemberExpressionProperty::Named(member_name) = property else {
            return Ok(None);
        };
        let receiver = transparent_expression_root(receiver);
        let callee_span = significant_span(callee_node);

        if self.builtin_symbol_name_for_expression(receiver) == Some("Promise")
            && member_name == "all"
            && arguments.len() == 1
        {
            let values = self.lower_expression(arguments[0])?;
            return self
                .lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_PROMISE_ALL,
                    vec![values],
                    node.span(),
                )
                .map(Some);
        }

        if let Some((helper_id, kind_code)) =
            self.source_data_view_intrinsic_helper(receiver, &member_name)
        {
            let receiver = self.lower_expression(receiver)?;
            let kind = self.lower_u32_constant_bits(kind_code, node.span())?;
            return match helper_id {
                FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET => self
                    .lower_source_data_view_get_call_from_value(receiver, kind, &arguments, node.span())
                    .map(Some),
                FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET => self
                    .lower_source_data_view_set_call_from_value(receiver, kind, &arguments, node.span())
                    .map(Some),
                _ => unreachable!("unexpected DataView helper id"),
            };
        }

        if let Some(helper_id) = self.source_string_intrinsic_helper(receiver, &member_name) {
            return self
                .lower_source_intrinsic_method_call(receiver, &arguments, helper_id, node.span())
                .map(Some);
        }

        if member_name == "push" && arguments.len() == 1 {
            return self
                .lower_guarded_source_array_push_call(
                    receiver,
                    &member_name,
                    &arguments,
                    callee_span,
                    node.span(),
                )
                .map(Some);
        }

        if let Some(helper_id) = Self::source_array_intrinsic_helper(&member_name) {
            return self
                .lower_guarded_source_array_intrinsic_call(
                    receiver,
                    &member_name,
                    &arguments,
                    helper_id,
                    callee_span,
                    node.span(),
                )
                .map(Some);
        }

        if member_name == "run"
            && (self.callee_uses_source_vthread_run(callee_root, arguments)
                || arguments.len() > MAX_CALL_ADAPTER_ARGUMENTS + 1)
        {
            let receiver = self.lower_expression(receiver)?;
            let callee = self.lower_expression(arguments[0])?;
            let args = self.lower_argument_array_expression(&arguments[1..], node.span())?;
            return self
                .lower_runtime_helper_call_values(
                    FRONTEND_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
                    vec![receiver, callee, args],
                    node.span(),
                )
                .map(Some);
        }

        Ok(None)
    }

    fn source_data_view_intrinsic_helper(
        &self,
        receiver: &GreenNode,
        member_name: &str,
    ) -> Option<(RuntimeHelperId, u32)> {
        if !self.expression_uses_builtin_receiver(receiver, "DataView") {
            return None;
        }
        Some(match member_name {
            "getInt8" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_INT8),
            "getUint8" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_UINT8),
            "getInt16" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_INT16),
            "getUint16" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_UINT16),
            "getInt32" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_INT32),
            "getUint32" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_UINT32),
            "getFloat32" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_FLOAT32),
            "getFloat64" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_FLOAT64),
            "getBigInt64" => {
                (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_BIGINT64)
            }
            "getBigUint64" => {
                (FRONTEND_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_TYPED_ARRAY_KIND_BIGUINT64)
            }
            "setInt8" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_INT8),
            "setUint8" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_UINT8),
            "setInt16" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_INT16),
            "setUint16" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_UINT16),
            "setInt32" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_INT32),
            "setUint32" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_UINT32),
            "setFloat32" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_FLOAT32),
            "setFloat64" => (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_FLOAT64),
            "setBigInt64" => {
                (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_BIGINT64)
            }
            "setBigUint64" => {
                (FRONTEND_RUNTIME_HELPER_DATA_VIEW_SET, SOURCE_TYPED_ARRAY_KIND_BIGUINT64)
            }
            _ => return None,
        })
    }

    fn source_string_intrinsic_helper(
        &self,
        receiver: &GreenNode,
        member_name: &str,
    ) -> Option<RuntimeHelperId> {
        if !Self::checked_type_is_exact(
            self.checked_expression_type(receiver),
            TrackedTypeSet::STRING,
        ) {
            return None;
        }
        Some(match member_name {
            "charAt" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_CHAR_AT),
            "slice" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_SLICE),
            "substring" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_SUBSTRING),
            "includes" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_INCLUDES),
            "startsWith" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH),
            "endsWith" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH),
            "indexOf" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_INDEX_OF),
            "toLowerCase" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE),
            "toUpperCase" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE),
            "trim" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_STRING_TRIM),
            _ => return None,
        })
    }

    fn source_array_intrinsic_helper(member_name: &str) -> Option<RuntimeHelperId> {
        Some(match member_name {
            "pop" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_ARRAY_POP),
            "join" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_ARRAY_JOIN),
            "slice" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_ARRAY_SLICE),
            "includes" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES),
            "indexOf" => RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF),
            _ => return None,
        })
    }

    fn lower_source_intrinsic_method_call(
        &mut self,
        receiver_node: &GreenNode,
        arguments: &[&GreenNode],
        helper_id: RuntimeHelperId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let receiver = self.lower_expression(receiver_node)?;
        self.lower_source_intrinsic_method_call_from_value(receiver, arguments, helper_id, span)
    }

    fn expression_uses_builtin_receiver(&self, expression: &GreenNode, builtin_name: &str) -> bool {
        let expression = transparent_expression_root(expression);
        if self.builtin_symbol_name_for_expression(expression) == Some(builtin_name) {
            return true;
        }
        if let Some(receiver_type) = self
            .checked
            .exact_receiver_type_for_span(significant_span(expression))
            && self.checked.builtin_symbol_name(receiver_type) == Some(builtin_name)
        {
            return true;
        }
        if let Some(symbol) = self
            .checked
            .reference_symbol_for_span(significant_span(expression))
        {
            if let Some(receiver_type) = self.checked.receiver_type(symbol)
                && self.checked.builtin_symbol_name(receiver_type) == Some(builtin_name)
            {
                return true;
            }
            if let Some(receiver_type) = self.checked.indexed_receiver_type(symbol)
                && self.checked.builtin_symbol_name(receiver_type) == Some(builtin_name)
            {
                return true;
            }
        }
        if expression.kind() == SyntaxNodeKind::NewExpression
            && let Some((constructor, _)) = new_parts(expression)
            && let Some(symbol) = self
                .checked
                .reference_symbol_for_span(significant_span(transparent_expression_root(
                    constructor,
                )))
        {
            return self.checked.builtin_symbol_name(symbol) == Some(builtin_name);
        }
        false
    }

    fn callee_uses_source_vthread_run(
        &self,
        callee: &GreenNode,
        arguments: &[&GreenNode],
    ) -> bool {
        if arguments.is_empty() {
            return false;
        }
        if self
            .checked
            .member_slot_evidence_for_span(significant_span(callee))
            .any(|fact| {
                matches!(
                    &fact.kind,
                    CheckedMemberSlotEvidenceKind::ReceiverMethod {
                        receiver_type,
                        member_name,
                        ..
                    } if member_name == "run"
                        && self.checked.builtin_symbol_name(*receiver_type) == Some("VThread")
                )
            })
        {
            return true;
        }
        let Some((receiver, MemberExpressionProperty::Named(member_name))) =
            member_expression_access(self.source, callee)
        else {
            return false;
        };
        if member_name != "run" {
            return false;
        }
        let receiver = transparent_expression_root(receiver);
        if self.expression_uses_builtin_receiver(receiver, "VThread") {
            return true;
        }
        if let Some((indexed_base, MemberExpressionProperty::Computed(_))) =
            member_expression_access(self.source, receiver)
        {
            return self.expression_uses_builtin_receiver(indexed_base, "VThread");
        }
        false
    }

    fn lower_call_expression(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let (callee_node, arguments) =
            call_parts(node).ok_or_else(|| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })?;
        let callee_root = transparent_expression_root(callee_node);
        if self.builtin_symbol_name_for_expression(callee_root) == Some("eval") {
            if arguments.len() != 1 {
                return Err(FrontendLoweringError::UnsupportedExpression {
                    function_name: self.function_name.to_string(),
                    kind: node.kind(),
                    span: node.span(),
                });
            }
            let source = self.lower_expression(arguments[0])?;
            return self.lower_runtime_helper_call_values(
                FRONTEND_RUNTIME_HELPER_DIRECT_EVAL,
                vec![source],
                node.span(),
            );
        }
        if let Some(result) = self.try_lower_source_intrinsic_call(node, callee_node, &arguments)?
        {
            return Ok(result);
        }
        if let Some(result) =
            self.try_lower_module_namespace_function_call(callee_root, &arguments, node.span())?
        {
            return Ok(result);
        }
        if let Some(helper_id) = self.boundary_runtime_helper_for_callee(callee_node) {
            return self.lower_boundary_runtime_helper_call(node, helper_id, &arguments);
        }
        let evidence_span = significant_span(callee_node);
        if let Some((receiver_type, binding_kind, slot_guard, member_name)) =
            self.member_slot_binding_for_member_expression_optional(callee_root, evidence_span)?
        {
            if matches!(binding_kind, FrontendMemberSlotBindingKind::Method(_))
                && slot_guard.has_runtime_version_guards()
            {
                let Some((receiver, _)) = member_expression_parts(self.source, callee_root) else {
                    unreachable!("member-slot helper should preserve member-expression shape");
                };
                let receiver = self.lower_expression(transparent_expression_root(receiver))?;
                return self.lower_guarded_member_call(
                    receiver,
                    receiver_type,
                    binding_kind,
                    &member_name,
                    slot_guard,
                    evidence_span,
                    node.span(),
                    &arguments,
                );
            }
        }
        let lowered_callee = self.lower_call_callee(callee_node)?;
        let mut lowered_args = Vec::with_capacity(arguments.len() + usize::from(lowered_callee.receiver.is_some()));
        if let Some(receiver) = lowered_callee.receiver {
            lowered_args.push(receiver);
        }
        for argument in arguments {
            lowered_args.push(self.lower_expression(argument)?);
        }
        if let Some(call_site) = lowered_callee.call_site {
            self.call_sites.push(call_site);
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::Indirect(lowered_callee.value),
                    abi: CallAbi::Managed,
                    args: lowered_args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_call_callee(
        &mut self,
        callee_node: &GreenNode,
    ) -> Result<LoweredCallCallee, FrontendLoweringError> {
        let evidence_span = significant_span(callee_node);
        let callee_root = transparent_expression_root(callee_node);
        if let Some((receiver_type, binding_kind, slot_guard, member_name)) =
            self.member_slot_binding_for_member_expression_optional(callee_root, evidence_span)?
        {
            let Some((receiver, _)) = member_expression_access(self.source, callee_root) else {
                unreachable!("member-slot helper should preserve member-expression shape");
            };
            let receiver = self.lower_expression(receiver)?;
            let value = self.lower_named_property_load_from_slot_guard(
                receiver,
                &member_name,
                slot_guard,
                evidence_span,
            )?;
            return Ok(LoweredCallCallee {
                value,
                call_site: match binding_kind {
                    FrontendMemberSlotBindingKind::Method(_) => {
                        Some(FrontendCallSiteLowering::GuardedReceiverMethod {
                            span: evidence_span,
                            callee: value,
                            receiver_type,
                            member_name: member_name.clone(),
                            slot_guard,
                        })
                    }
                    FrontendMemberSlotBindingKind::Property(_) => None,
                },
                receiver: binding_kind.passes_call_receiver().then_some(receiver),
            });
        }
        if let Some(binding) = self.member_slot_binding_for_span_optional(evidence_span)? {
            let binding_kind = binding.kind;
            let slot_guard = binding.slot_guard;
            let receiver_type = binding.receiver_type;
            let binding_member_name = binding.member_name.clone();
            let (value, receiver) = if let Some((receiver, property)) =
                member_expression_access(self.source, callee_root)
            {
                let receiver_span = significant_span(transparent_expression_root(receiver));
                let receiver = self.lower_expression(receiver)?;
                (
                    self.lower_member_expression_from_parts(
                        receiver,
                        receiver_span,
                        property,
                        evidence_span,
                    )?,
                    binding_kind.passes_call_receiver().then_some(receiver),
                )
            } else {
                (self.lower_member_expression(callee_root, evidence_span)?, None)
            };
            return Ok(LoweredCallCallee {
                value,
                call_site: match binding_kind {
                    FrontendMemberSlotBindingKind::Method(_) => {
                        Some(FrontendCallSiteLowering::GuardedReceiverMethod {
                            span: evidence_span,
                            callee: value,
                            receiver_type,
                            member_name: binding_member_name,
                            slot_guard,
                        })
                    }
                    FrontendMemberSlotBindingKind::Property(_) => None,
                },
                receiver,
            });
        }

        if let Some((receiver, property)) = member_expression_access(self.source, callee_root) {
            let passes_receiver = self.generic_member_call_passes_receiver(callee_root);
            let receiver_span = significant_span(transparent_expression_root(receiver));
            let receiver = self.lower_expression(receiver)?;
            let value = self.lower_member_expression_from_parts(
                receiver,
                receiver_span,
                property,
                evidence_span,
            )?;
            return Ok(LoweredCallCallee {
                value,
                call_site: None,
                receiver: passes_receiver.then_some(receiver),
            });
        }

        let exact_local_call = self
            .checked
            .call_target_evidence_for_span(evidence_span)
            .any(|fact| {
                matches!(
                    fact.kind,
                    CheckedCallTargetEvidenceKind::ExactLocalSymbol { .. }
                )
            });
        let value = match self.lower_expression(callee_root) {
            Ok(value) => value,
            Err(FrontendLoweringError::UnknownIdentifier { .. }) if exact_local_call => {
                self.lower_exact_local_call_placeholder(evidence_span)?
            }
            Err(error) => return Err(error),
        };
        let call_site = exact_local_call.then_some(FrontendCallSiteLowering::ExactLocal {
            span: evidence_span,
            callee: value,
        });
        Ok(LoweredCallCallee {
            value,
            call_site,
            receiver: None,
        })
    }

    fn try_lower_module_namespace_function_call(
        &mut self,
        callee_root: &GreenNode,
        arguments: &[&GreenNode],
        span: TextSpan,
    ) -> Result<Option<ValueId>, FrontendLoweringError> {
        let Some((receiver, MemberExpressionProperty::Named(member_name))) =
            member_expression_access(self.source, callee_root)
        else {
            return Ok(None);
        };
        let Some(module_specifier) = self.source_module_namespace_specifier_for_expression(receiver)
        else {
            return Ok(None);
        };
        if !matches!(
            self.source_module_named_export_value(&module_specifier, &member_name),
            Some(NodeBuiltinValueDescriptor::Function(_))
        ) {
            return Ok(None);
        }

        let receiver = self.lower_expression(receiver)?;
        let callee = self.lower_named_property_load_from_value(receiver, &member_name, span)?;
        let mut lowered_args = Vec::with_capacity(arguments.len());
        for argument in arguments {
            lowered_args.push(self.lower_expression(argument)?);
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::Indirect(callee),
                    abi: CallAbi::Managed,
                    args: lowered_args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(Some(result))
    }

    fn lower_exact_local_call_placeholder(
        &mut self,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let value = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(value),
                HirOperationKind::ConstantI32(0),
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(value)
    }

    fn lower_boundary_runtime_helper_call(
        &mut self,
        node: &GreenNode,
        helper_id: RuntimeHelperId,
        arguments: &[&GreenNode],
    ) -> Result<ValueId, FrontendLoweringError> {
        if helper_id == FRONTEND_RUNTIME_HELPER_CONSOLE_LOG {
            return self.lower_console_log_call(node, arguments);
        }
        if helper_id == FRONTEND_RUNTIME_HELPER_REFLECT_GET {
            return self.lower_reflect_get_call(node, arguments);
        }
        if helper_id == FRONTEND_RUNTIME_HELPER_REFLECT_SET {
            return self.lower_reflect_set_call(node, arguments);
        }

        let mut lowered_args = Vec::with_capacity(arguments.len());
        for argument in arguments {
            lowered_args.push(self.lower_expression(argument)?);
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper_id),
                    abi: CallAbi::RuntimeSafepoint,
                    args: lowered_args,
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_reflect_get_call(
        &mut self,
        node: &GreenNode,
        arguments: &[&GreenNode],
    ) -> Result<ValueId, FrontendLoweringError> {
        if !matches!(arguments.len(), 2 | 3) {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        }

        let target = self.lower_expression(arguments[0])?;
        let key = self.lower_expression(arguments[1])?;
        let receiver = if let Some(receiver) = arguments.get(2) {
            self.lower_expression(receiver)?
        } else {
            target
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_REFLECT_GET),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![target, key, receiver],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_reflect_set_call(
        &mut self,
        node: &GreenNode,
        arguments: &[&GreenNode],
    ) -> Result<ValueId, FrontendLoweringError> {
        if !matches!(arguments.len(), 3 | 4) {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            });
        }

        let target = self.lower_expression(arguments[0])?;
        let key = self.lower_expression(arguments[1])?;
        let value = self.lower_expression(arguments[2])?;
        let receiver = if let Some(receiver) = arguments.get(3) {
            self.lower_expression(receiver)?
        } else {
            target
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_REFLECT_SET),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![target, key, value, receiver],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_console_log_call(
        &mut self,
        node: &GreenNode,
        arguments: &[&GreenNode],
    ) -> Result<ValueId, FrontendLoweringError> {
        let mut lowered_arguments = Vec::with_capacity(arguments.len() * 2);
        for argument in arguments {
            let (kind, payload) = self.lower_console_log_argument(argument)?;
            lowered_arguments.push((kind, argument.span()));
            lowered_arguments.push((payload, argument.span()));
        }

        let result = self.alloc_value();
        let (helper_id, args) = match arguments.len() {
            0 => (FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_0, Vec::new()),
            1 => (
                FRONTEND_RUNTIME_HELPER_CONSOLE_LOG,
                lowered_arguments.into_iter().map(|(value, _)| value).collect(),
            ),
            2 => (
                FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_2,
                lowered_arguments.into_iter().map(|(value, _)| value).collect(),
            ),
            3 => (
                FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_3,
                lowered_arguments.into_iter().map(|(value, _)| value).collect(),
            ),
            4 => (
                FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_4,
                lowered_arguments.into_iter().map(|(value, _)| value).collect(),
            ),
            _ => {
                let descriptors = self.lower_array_from_values(
                    "console_log_arguments",
                    &lowered_arguments
                        .iter()
                        .enumerate()
                        .map(|(index, (value, span))| {
                            (index, *value, SourceConsoleLogArgumentKind::Dynamic, *span)
                        })
                        .collect::<Vec<_>>(),
                    node.span(),
                )?;
                (FRONTEND_RUNTIME_HELPER_CONSOLE_LOG_ARRAY, vec![descriptors])
            }
        };
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper_id),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args,
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(node.span())?),
        );
        Ok(result)
    }

    fn lower_console_log_argument(
        &mut self,
        argument: &GreenNode,
    ) -> Result<(ValueId, ValueId), FrontendLoweringError> {
        let argument = transparent_expression_root(argument);
        if let Some(literal) = string_literal_text(self.source, argument) {
            let kind = self.lower_u32_constant_bits(
                SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL,
                argument.span(),
            )?;
            let payload = self.lower_source_string_literal(&literal, argument.span())?;
            return Ok((kind, payload));
        }

        let kind = self.lower_u32_constant_bits(
            self.source_console_log_argument_kind(argument).code(),
            argument.span(),
        )?;
        let payload = self.lower_expression(argument)?;
        Ok((kind, payload))
    }

    fn checked_expression_type(&self, node: &GreenNode) -> CheckedType {
        let node = transparent_expression_root(node);
        self.checked
            .expression_type_for_span(significant_span(node))
            .or_else(|| self.checked.expression_type_for_span(node.span()))
            .unwrap_or(CheckedType::Unknown)
    }

    fn checked_type_is_exact(ty: CheckedType, expected: TrackedTypeSet) -> bool {
        matches!(ty, CheckedType::Known(types) if types == expected)
    }

    fn checked_type_supports_word32_coercion(ty: CheckedType) -> bool {
        Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
            || Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN)
    }

    fn checked_typeof_literal(&self, node: &GreenNode) -> Option<&'static str> {
        let ty = self.checked_expression_type(node);
        if Self::checked_type_is_exact(ty, TrackedTypeSet::STRING) {
            Some("string")
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER) {
            Some("number")
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN) {
            Some("boolean")
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::UNDEFINED) {
            Some("undefined")
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::FUNCTION) {
            Some("function")
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::OBJECT)
            || Self::checked_type_is_exact(ty, TrackedTypeSet::NULL)
        {
            Some("object")
        } else {
            None
        }
    }

    fn lower_binary_i32_operation(
        &mut self,
        op: I32BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::BinaryI32 { op, lhs, rhs },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_binary_f64_operation(
        &mut self,
        op: F64BinaryOp,
        lhs: ValueId,
        rhs: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::BinaryF64 { op, lhs, rhs },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_to_int32_f64_operation(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::ToInt32F64 { value },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_i32_to_f64_operation(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::I32ToF64 { value },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_u32_to_f64_operation(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::U32ToF64 { value },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_compare_f64_operation(
        &mut self,
        op: F64CompareOp,
        lhs: ValueId,
        rhs: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::CompareF64 { op, lhs, rhs },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_neg_f64_operation(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::NegF64 { value },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_truthy_f64_operation(
        &mut self,
        value: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::TruthyF64 { value },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_f64_constant_bits(
        &mut self,
        value_bits: u64,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::ConstantF64(value_bits),
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn lower_f64_constant(
        &mut self,
        value: f64,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        self.lower_f64_constant_bits(value.to_bits(), span)
    }

    fn source_runtime_numbers_enabled(&self) -> bool {
        self.string_literal_pool.is_some()
    }

    fn lower_expression_branch_condition(
        &mut self,
        node: &GreenNode,
    ) -> Result<ValueId, FrontendLoweringError> {
        let value = self.lower_expression(node)?;
        self.lower_branch_condition_value(value, self.checked_expression_type(node), node.span())
    }

    fn lower_branch_condition_value(
        &mut self,
        value: ValueId,
        ty: CheckedType,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        if self.source_runtime_numbers_enabled()
            && Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER)
        {
            self.lower_truthy_f64_operation(value, span)
        } else {
            Ok(value)
        }
    }

    fn source_console_log_argument_kind(&self, node: &GreenNode) -> SourceConsoleLogArgumentKind {
        let ty = self.checked_expression_type(node);
        if Self::checked_type_is_exact(ty, TrackedTypeSet::STRING) {
            SourceConsoleLogArgumentKind::StringValue
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER) {
            if self.source_runtime_numbers_enabled() {
                SourceConsoleLogArgumentKind::NumberF64
            } else {
                SourceConsoleLogArgumentKind::NumberI32
            }
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN) {
            SourceConsoleLogArgumentKind::Boolean
        } else {
            SourceConsoleLogArgumentKind::Dynamic
        }
    }

    fn should_lower_source_string_concat(
        &self,
        node: &GreenNode,
        lhs: &GreenNode,
        rhs: &GreenNode,
    ) -> bool {
        Self::checked_type_is_exact(self.checked_expression_type(node), TrackedTypeSet::STRING)
            || Self::checked_type_is_exact(
                self.checked_expression_type(lhs),
                TrackedTypeSet::STRING,
            )
            || Self::checked_type_is_exact(
                self.checked_expression_type(rhs),
                TrackedTypeSet::STRING,
            )
    }

    fn lower_source_string_concat_expression(
        &mut self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_kind = self.source_console_log_argument_kind(lhs);
        let lhs = self.lower_expression(lhs)?;
        let rhs_kind = self.source_console_log_argument_kind(rhs);
        let rhs = self.lower_expression(rhs)?;
        self.lower_source_string_concat_values(lhs_kind, lhs, rhs_kind, rhs, span)
    }

    fn lower_source_string_concat_values(
        &mut self,
        lhs_kind: SourceConsoleLogArgumentKind,
        lhs: ValueId,
        rhs_kind: SourceConsoleLogArgumentKind,
        rhs: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_kind = self.lower_u32_constant_bits(lhs_kind.code(), span)?;
        let rhs_kind = self.lower_u32_constant_bits(rhs_kind.code(), span)?;
        self.lower_runtime_helper_call_values(
            FRONTEND_RUNTIME_HELPER_STRING_CONCAT,
            vec![lhs_kind, lhs, rhs_kind, rhs],
            span,
        )
    }

    fn should_lower_source_dynamic_add(&self, node: &GreenNode) -> bool {
        !Self::checked_type_is_exact(self.checked_expression_type(node), TrackedTypeSet::NUMBER)
    }

    fn source_number_binary_lowering_kind(
        &self,
        operator: TokenKind,
        lhs: &GreenNode,
        rhs: &GreenNode,
    ) -> Option<SourceNumberBinaryLoweringKind> {
        if !self.source_runtime_numbers_enabled()
            || !Self::checked_type_is_exact(self.checked_expression_type(lhs), TrackedTypeSet::NUMBER)
            || !Self::checked_type_is_exact(self.checked_expression_type(rhs), TrackedTypeSet::NUMBER)
        {
            return None;
        }
        match operator {
            TokenKind::Plus => Some(SourceNumberBinaryLoweringKind::Arithmetic(F64BinaryOp::Add)),
            TokenKind::Minus => Some(SourceNumberBinaryLoweringKind::Arithmetic(F64BinaryOp::Sub)),
            TokenKind::Star => Some(SourceNumberBinaryLoweringKind::Arithmetic(F64BinaryOp::Mul)),
            TokenKind::Slash => Some(SourceNumberBinaryLoweringKind::Arithmetic(F64BinaryOp::Div)),
            TokenKind::Percent => Some(SourceNumberBinaryLoweringKind::Arithmetic(F64BinaryOp::Rem)),
            TokenKind::LessThan => Some(SourceNumberBinaryLoweringKind::Compare(F64CompareOp::Lt)),
            TokenKind::LessThanEquals => Some(SourceNumberBinaryLoweringKind::Compare(F64CompareOp::Le)),
            TokenKind::GreaterThan => Some(SourceNumberBinaryLoweringKind::Compare(F64CompareOp::Gt)),
            TokenKind::GreaterThanEquals => Some(SourceNumberBinaryLoweringKind::Compare(F64CompareOp::Ge)),
            _ => None,
        }
    }

    fn source_number_word32_lowering_kind(
        &self,
        result_ty: CheckedType,
        operator: TokenKind,
        lhs: &GreenNode,
        rhs: &GreenNode,
    ) -> Option<SourceNumberWord32Lowering> {
        if !self.source_runtime_numbers_enabled()
            || !Self::checked_type_is_exact(result_ty, TrackedTypeSet::NUMBER)
            || !Self::checked_type_supports_word32_coercion(self.checked_expression_type(lhs))
            || !Self::checked_type_supports_word32_coercion(self.checked_expression_type(rhs))
        {
            return None;
        }
        match operator {
            TokenKind::Ampersand => Some(SourceNumberWord32Lowering {
                op: I32BinaryOp::BitAnd,
                result: SourceNumberWord32ResultKind::Signed,
            }),
            TokenKind::Bar => Some(SourceNumberWord32Lowering {
                op: I32BinaryOp::BitOr,
                result: SourceNumberWord32ResultKind::Signed,
            }),
            TokenKind::Caret => Some(SourceNumberWord32Lowering {
                op: I32BinaryOp::BitXor,
                result: SourceNumberWord32ResultKind::Signed,
            }),
            TokenKind::ShiftLeft => Some(SourceNumberWord32Lowering {
                op: I32BinaryOp::Shl,
                result: SourceNumberWord32ResultKind::Signed,
            }),
            TokenKind::ShiftRight => Some(SourceNumberWord32Lowering {
                op: I32BinaryOp::Shr,
                result: SourceNumberWord32ResultKind::Signed,
            }),
            TokenKind::UnsignedShiftRight => Some(SourceNumberWord32Lowering {
                op: I32BinaryOp::Ushr,
                result: SourceNumberWord32ResultKind::Unsigned,
            }),
            _ => None,
        }
    }

    fn source_number_compound_assignment_f64_op(
        &self,
        operator: TokenKind,
        target: &GreenNode,
        rhs: &GreenNode,
    ) -> Option<F64BinaryOp> {
        if !self.source_runtime_numbers_enabled()
            || !Self::checked_type_is_exact(self.checked_expression_type(target), TrackedTypeSet::NUMBER)
            || !Self::checked_type_is_exact(self.checked_expression_type(rhs), TrackedTypeSet::NUMBER)
        {
            return None;
        }
        match operator {
            TokenKind::PlusEquals => Some(F64BinaryOp::Add),
            TokenKind::MinusEquals => Some(F64BinaryOp::Sub),
            TokenKind::StarEquals => Some(F64BinaryOp::Mul),
            TokenKind::SlashEquals => Some(F64BinaryOp::Div),
            TokenKind::PercentEquals => Some(F64BinaryOp::Rem),
            _ => None,
        }
    }

    fn source_number_word32_compound_lowering_kind(
        &self,
        target: &GreenNode,
        operator: TokenKind,
        rhs: &GreenNode,
    ) -> Option<SourceNumberWord32Lowering> {
        let result_ty = self.checked_expression_type(target);
        match operator {
            TokenKind::AmpersandEquals => {
                self.source_number_word32_lowering_kind(result_ty, TokenKind::Ampersand, target, rhs)
            }
            TokenKind::BarEquals => {
                self.source_number_word32_lowering_kind(result_ty, TokenKind::Bar, target, rhs)
            }
            TokenKind::CaretEquals => {
                self.source_number_word32_lowering_kind(result_ty, TokenKind::Caret, target, rhs)
            }
            TokenKind::ShiftLeftEquals => self
                .source_number_word32_lowering_kind(result_ty, TokenKind::ShiftLeft, target, rhs),
            TokenKind::ShiftRightEquals => self
                .source_number_word32_lowering_kind(result_ty, TokenKind::ShiftRight, target, rhs),
            TokenKind::UnsignedShiftRightEquals => self.source_number_word32_lowering_kind(
                result_ty,
                TokenKind::UnsignedShiftRight,
                target,
                rhs,
            ),
            _ => None,
        }
    }

    fn source_mixed_numeric_comparison_helper_id(
        &self,
        operator: TokenKind,
        lhs: &GreenNode,
        rhs: &GreenNode,
    ) -> Option<RuntimeHelperId> {
        if !self.source_runtime_numbers_enabled() {
            return None;
        }
        let lhs_number =
            Self::checked_type_is_exact(self.checked_expression_type(lhs), TrackedTypeSet::NUMBER);
        let rhs_number =
            Self::checked_type_is_exact(self.checked_expression_type(rhs), TrackedTypeSet::NUMBER);
        if !lhs_number && !rhs_number {
            return None;
        }
        if lhs_number && rhs_number {
            return None;
        }
        match operator {
            TokenKind::LessThan => Some(FRONTEND_RUNTIME_HELPER_NUMERIC_LT),
            TokenKind::LessThanEquals => Some(FRONTEND_RUNTIME_HELPER_NUMERIC_LE),
            TokenKind::GreaterThan => Some(FRONTEND_RUNTIME_HELPER_NUMERIC_GT),
            TokenKind::GreaterThanEquals => Some(FRONTEND_RUNTIME_HELPER_NUMERIC_GE),
            _ => None,
        }
    }

    fn lower_source_dynamic_add_expression(
        &mut self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_kind = self.source_console_log_argument_kind(lhs);
        let lhs = self.lower_expression(lhs)?;
        let rhs_kind = self.source_console_log_argument_kind(rhs);
        let rhs = self.lower_expression(rhs)?;
        self.lower_source_dynamic_add_values(lhs_kind, lhs, rhs_kind, rhs, span)
    }

    fn lower_source_dynamic_add_values(
        &mut self,
        lhs_kind: SourceConsoleLogArgumentKind,
        lhs: ValueId,
        rhs_kind: SourceConsoleLogArgumentKind,
        rhs: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_kind = self.lower_u32_constant_bits(lhs_kind.code(), span)?;
        let rhs_kind = self.lower_u32_constant_bits(rhs_kind.code(), span)?;
        self.lower_runtime_helper_call_values(
            FRONTEND_RUNTIME_HELPER_DYNAMIC_ADD,
            vec![lhs_kind, lhs, rhs_kind, rhs],
            span,
        )
    }

    fn lower_source_number_from_i32_literal(
        &mut self,
        value: i32,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        self.lower_f64_constant(f64::from(value), span)
    }

    fn lower_source_number_literal_value(
        &mut self,
        literal: &str,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let value = parse_f64_literal(literal).ok_or_else(|| {
            FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::LiteralExpression,
                span,
            }
        })?;
        self.lower_f64_constant(value, span)
    }

    fn lower_source_number_binary_expression(
        &mut self,
        lowering: SourceNumberBinaryLoweringKind,
        lhs: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs = self.lower_expression(lhs)?;
        let rhs = self.lower_expression(rhs)?;
        self.lower_source_number_binary_values(lowering, lhs, rhs, span)
    }

    fn lower_source_number_binary_values(
        &mut self,
        lowering: SourceNumberBinaryLoweringKind,
        lhs: ValueId,
        rhs: ValueId,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match lowering {
            SourceNumberBinaryLoweringKind::Arithmetic(op) => {
                self.lower_binary_f64_operation(op, lhs, rhs, span)
            }
            SourceNumberBinaryLoweringKind::Compare(op) => {
                self.lower_compare_f64_operation(op, lhs, rhs, span)
            }
        }
    }

    fn lower_source_word32_operand_value(
        &mut self,
        node: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let ty = self.checked_expression_type(node);
        let value = self.lower_expression(node)?;
        if Self::checked_type_is_exact(ty, TrackedTypeSet::NUMBER) {
            self.lower_to_int32_f64_operation(value, span)
        } else if Self::checked_type_is_exact(ty, TrackedTypeSet::BOOLEAN) {
            Ok(value)
        } else {
            Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: node.kind(),
                span: node.span(),
            })
        }
    }

    fn lower_source_number_word32_expression(
        &mut self,
        lowering: SourceNumberWord32Lowering,
        lhs: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs = self.lower_source_word32_operand_value(lhs, span)?;
        let rhs = self.lower_source_word32_operand_value(rhs, span)?;
        let bits = self.lower_binary_i32_operation(lowering.op, lhs, rhs, span)?;
        match lowering.result {
            SourceNumberWord32ResultKind::Signed => self.lower_i32_to_f64_operation(bits, span),
            SourceNumberWord32ResultKind::Unsigned => self.lower_u32_to_f64_operation(bits, span),
        }
    }

    fn lower_source_number_word32_compound_assignment_expression(
        &mut self,
        target: &GreenNode,
        lowering: SourceNumberWord32Lowering,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let current = self.lower_to_int32_f64_operation(current, span)?;
                let rhs = self.lower_source_word32_operand_value(rhs, span)?;
                let bits = self.lower_binary_i32_operation(lowering.op, current, rhs, span)?;
                let updated = match lowering.result {
                    SourceNumberWord32ResultKind::Signed => {
                        self.lower_i32_to_f64_operation(bits, span)?
                    }
                    SourceNumberWord32ResultKind::Unsigned => {
                        self.lower_u32_to_f64_operation(bits, span)?
                    }
                };
                self.store_symbol_value(symbol, updated, target.span(), name)?;
                Ok(updated)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current = self.load_assignment_member_reference(&reference, target.span())?;
                let current = self.lower_to_int32_f64_operation(current, span)?;
                let rhs = self.lower_source_word32_operand_value(rhs, span)?;
                let bits = self.lower_binary_i32_operation(lowering.op, current, rhs, span)?;
                let updated = match lowering.result {
                    SourceNumberWord32ResultKind::Signed => {
                        self.lower_i32_to_f64_operation(bits, span)?
                    }
                    SourceNumberWord32ResultKind::Unsigned => {
                        self.lower_u32_to_f64_operation(bits, span)?
                    }
                };
                self.store_assignment_member_reference(
                    &reference,
                    updated,
                    SourceConsoleLogArgumentKind::NumberF64,
                    target.span(),
                )?;
                Ok(updated)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_source_number_compound_assignment_expression(
        &mut self,
        target: &GreenNode,
        op: F64BinaryOp,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        match target.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, target).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedExpression {
                        function_name: self.function_name.to_string(),
                        kind: target.kind(),
                        span: target.span(),
                    }
                })?;
                let symbol = self
                    .checked
                    .reference_symbol_for_span(target.span())
                    .ok_or_else(|| FrontendLoweringError::UnknownIdentifier {
                        function_name: self.function_name.to_string(),
                        span: target.span(),
                        name: name.clone(),
                    })?;
                let current = self.load_symbol_value(symbol, target.span(), name.clone())?;
                let rhs = self.lower_expression(rhs)?;
                    let updated = self.lower_source_number_binary_values(
                        SourceNumberBinaryLoweringKind::Arithmetic(op),
                        current,
                        rhs,
                        span,
                    )?;
                self.store_symbol_value(symbol, updated, target.span(), name)?;
                Ok(updated)
            }
            SyntaxNodeKind::MemberExpression => {
                let reference =
                    self.lower_assignment_member_reference(target, significant_span(target))?;
                let current = self.load_assignment_member_reference(&reference, target.span())?;
                let rhs = self.lower_expression(rhs)?;
                    let updated = self.lower_source_number_binary_values(
                        SourceNumberBinaryLoweringKind::Arithmetic(op),
                        current,
                        rhs,
                        span,
                    )?;
                self.store_assignment_member_reference(
                    &reference,
                    updated,
                    SourceConsoleLogArgumentKind::NumberF64,
                    target.span(),
                )?;
                Ok(updated)
            }
            _ => Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: target.kind(),
                span: target.span(),
            }),
        }
    }

    fn lower_source_numeric_comparison_expression(
        &mut self,
        helper_id: RuntimeHelperId,
        lhs: &GreenNode,
        rhs: &GreenNode,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let lhs_kind = self.lower_u32_constant_bits(self.source_console_log_argument_kind(lhs).code(), span)?;
        let lhs = self.lower_expression(lhs)?;
        let rhs_kind = self.lower_u32_constant_bits(self.source_console_log_argument_kind(rhs).code(), span)?;
        let rhs = self.lower_expression(rhs)?;
        self.lower_runtime_helper_call_no_safepoint_values(
            helper_id,
            vec![lhs_kind, lhs, rhs_kind, rhs],
            span,
        )
    }

    fn source_equality_lowering_kind(
        &self,
        operator: TokenKind,
        lhs: CheckedType,
        rhs: CheckedType,
    ) -> SourceEqualityLoweringKind {
        if Self::checked_type_is_exact(lhs, TrackedTypeSet::STRING)
            && Self::checked_type_is_exact(rhs, TrackedTypeSet::STRING)
        {
            return SourceEqualityLoweringKind::RuntimeHelper(match operator {
                TokenKind::EqualsEquals | TokenKind::EqualsEqualsEquals => {
                    FRONTEND_RUNTIME_HELPER_STRING_EQUAL
                }
                TokenKind::BangEquals | TokenKind::BangEqualsEquals => {
                    FRONTEND_RUNTIME_HELPER_STRING_NOT_EQUAL
                }
                _ => unreachable!("non-equality token passed to source_equality_lowering_kind"),
            });
        }
        if Self::checked_type_is_exact(lhs, TrackedTypeSet::NUMBER)
            && Self::checked_type_is_exact(rhs, TrackedTypeSet::NUMBER)
            && self.source_runtime_numbers_enabled()
        {
            return SourceEqualityLoweringKind::CompareF64(match operator {
                TokenKind::EqualsEquals | TokenKind::EqualsEqualsEquals => {
                    F64CompareOp::Eq
                }
                TokenKind::BangEquals | TokenKind::BangEqualsEquals => {
                    F64CompareOp::Ne
                }
                _ => unreachable!("non-equality token passed to source_equality_lowering_kind"),
            });
        }
        if (Self::checked_type_is_exact(lhs, TrackedTypeSet::NUMBER)
            && Self::checked_type_is_exact(rhs, TrackedTypeSet::NUMBER))
            || (Self::checked_type_is_exact(lhs, TrackedTypeSet::BOOLEAN)
                && Self::checked_type_is_exact(rhs, TrackedTypeSet::BOOLEAN))
        {
            return SourceEqualityLoweringKind::BinaryI32(match operator {
                TokenKind::EqualsEquals | TokenKind::EqualsEqualsEquals => I32BinaryOp::Eq,
                TokenKind::BangEquals | TokenKind::BangEqualsEquals => I32BinaryOp::Ne,
                _ => unreachable!("non-equality token passed to source_equality_lowering_kind"),
            });
        }
        SourceEqualityLoweringKind::RuntimeHelper(match operator {
            TokenKind::EqualsEquals => FRONTEND_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL,
            TokenKind::BangEquals => FRONTEND_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL,
            TokenKind::EqualsEqualsEquals => FRONTEND_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL,
            TokenKind::BangEqualsEquals => FRONTEND_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL,
            _ => unreachable!("non-equality token passed to source_equality_lowering_kind"),
        })
    }

    fn lower_source_string_literal(
        &mut self,
        literal: &str,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let literal_id = self
            .string_literal_pool
            .as_ref()
            .ok_or_else(|| FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::LiteralExpression,
                span,
            })?
            .borrow_mut()
            .intern(literal);
        self.lower_u32_constant_bits(literal_id, span)
    }

    fn lower_source_string_literal_value(
        &mut self,
        literal: &str,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let literal_id = self.lower_source_string_literal(literal, span)?;
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_STRING_LITERAL_VALUE),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![literal_id],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn builtin_symbol_name_for_expression(&self, node: &GreenNode) -> Option<&str> {
        let node = transparent_expression_root(node);
        let symbol = self.checked.reference_symbol_for_span(node.span())?;
        self.checked.builtin_symbol_name(symbol)
    }

    fn source_module_named_export_value(
        &self,
        module_specifier: &str,
        export_name: &str,
    ) -> Option<NodeBuiltinValueDescriptor> {
        node_builtin_module_descriptor(module_specifier)
            .and_then(|descriptor| descriptor.named_export(export_name))
            .map(|export| export.value)
            .or_else(|| {
                native_package_descriptor(module_specifier).and_then(|descriptor| {
                    descriptor
                        .exports
                        .iter()
                        .copied()
                        .find(|export| export.export_name == export_name)
                        .map(|export| export.value)
                })
            })
    }

    fn source_module_namespace_specifier_for_expression(
        &self,
        node: &GreenNode,
    ) -> Option<String> {
        let node = transparent_expression_root(node);
        if let Some(symbol) = self
            .checked
            .reference_symbol_for_span(node.span())
            .or_else(|| self.checked.binding_symbol_for_span(node.span()))
            .or_else(|| self.checked.reference_symbol_for_span(significant_span(node)))
            && let Some(specifier) = self.source_import_namespace_modules.get(&symbol)
        {
            return Some(specifier.clone());
        }

        if let Some((callee, arguments)) = call_parts(node) {
            let callee = transparent_expression_root(callee);
            if self.builtin_symbol_name_for_expression(callee) == Some("require")
                && arguments.len() == 1
                && let Some(specifier) = string_literal_text(self.source, arguments[0])
                && (node_builtin_module_descriptor(&specifier).is_some()
                    || native_package_descriptor(&specifier).is_some())
            {
                return Some(specifier);
            }
        }

        let Some((receiver, MemberExpressionProperty::Named(member_name))) =
            member_expression_access(self.source, node)
        else {
            return None;
        };
        let module_specifier = self.source_module_namespace_specifier_for_expression(receiver)?;
        match self.source_module_named_export_value(&module_specifier, &member_name)? {
            NodeBuiltinValueDescriptor::Module(specifier) => Some(specifier.to_string()),
            _ => None,
        }
    }

    fn generic_member_call_passes_receiver(&self, callee_root: &GreenNode) -> bool {
        let Some((receiver, MemberExpressionProperty::Named(member_name))) =
            member_expression_access(self.source, callee_root)
        else {
            return true;
        };
        let Some(module_specifier) = self.source_module_namespace_specifier_for_expression(receiver)
        else {
            return true;
        };
        !matches!(
            self.source_module_named_export_value(&module_specifier, &member_name),
            Some(NodeBuiltinValueDescriptor::Function(_))
        )
    }

    fn boundary_runtime_helper_for_callee(
        &self,
        callee_node: &GreenNode,
    ) -> Option<RuntimeHelperId> {
        let callee_root = transparent_expression_root(callee_node);
        let (receiver, member_name) = member_expression_parts(self.source, callee_root)?;
        let receiver = transparent_expression_root(receiver);
        match (
            self.builtin_symbol_name_for_expression(receiver),
            member_name.as_str(),
        ) {
            (Some("console"), "log") => Some(FRONTEND_RUNTIME_HELPER_CONSOLE_LOG),
            (Some("Object"), "setPrototypeOf") => Some(FRONTEND_RUNTIME_HELPER_SET_PROTOTYPE),
            (Some("Reflect"), "setPrototypeOf") => {
                Some(FRONTEND_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE)
            }
            (Some("Object"), "defineProperty") => Some(FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTY),
            (Some("Reflect"), "defineProperty") => {
                Some(FRONTEND_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY)
            }
            (Some("Object"), "defineProperties") => Some(FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTIES),
            (Some("Reflect"), "deleteProperty") => {
                Some(FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY)
            }
            (Some("Object"), "getPrototypeOf") => {
                Some(FRONTEND_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE)
            }
            (Some("Reflect"), "getPrototypeOf") => {
                Some(FRONTEND_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE)
            }
            (Some("Object"), "getOwnPropertyDescriptor") => {
                Some(FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR)
            }
            (Some("Reflect"), "getOwnPropertyDescriptor") => {
                Some(FRONTEND_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR)
            }
            (Some("Object"), "getOwnPropertyDescriptors") => {
                Some(FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS)
            }
            (Some("Reflect"), "get") => Some(FRONTEND_RUNTIME_HELPER_REFLECT_GET),
            (Some("Reflect"), "set") => Some(FRONTEND_RUNTIME_HELPER_REFLECT_SET),
            (Some("Reflect"), "has") => Some(FRONTEND_RUNTIME_HELPER_REFLECT_HAS),
            _ => None,
        }
    }

    fn member_slot_binding_for_span_optional(
        &self,
        span: TextSpan,
    ) -> Result<Option<&FrontendMemberSlotBinding>, FrontendLoweringError> {
        let Some((receiver_type, member_name, kind, guard_requirement)) = self
            .checked
            .member_slot_evidence_for_span(span)
            .find_map(|fact| match &fact.kind {
                CheckedMemberSlotEvidenceKind::ReceiverMethod {
                    receiver_type,
                    member_name,
                    proof_kind,
                    guard_requirement,
                } => Some((
                    *receiver_type,
                    member_name.clone(),
                    FrontendMemberSlotBindingKind::Method(*proof_kind),
                    *guard_requirement,
                )),
                CheckedMemberSlotEvidenceKind::ReceiverProperty {
                    receiver_type,
                    member_name,
                    proof_kind,
                    guard_requirement,
                } => Some((
                    *receiver_type,
                    member_name.clone(),
                    FrontendMemberSlotBindingKind::Property(*proof_kind),
                    *guard_requirement,
                )),
            })
        else {
            return Ok(None);
        };
        let Some(binding) = self.member_slots.iter().find(|binding| {
            binding.receiver_type == receiver_type
                && binding.member_name == member_name
                && binding.kind == kind
                && binding.slot_guard.kind == kind.required_slot_guard_kind()
                && binding.slot_guard.satisfies_requirement(guard_requirement)
        }) else {
            if self.member_slots.is_empty() {
                return Ok(None);
            }
            return Err(FrontendLoweringError::MissingMemberSlotBinding {
                function_name: self.function_name.to_string(),
                span,
                receiver_type,
                member_name,
                kind,
                guard_requirement,
            });
        };
        Ok(Some(binding))
    }

    fn finish_branch_to_join(
        &mut self,
        statement_span: TextSpan,
        join_block: BlockId,
    ) -> Result<Option<(BlockId, LocalBindings)>, FrontendLoweringError> {
        let Some(exit_block) = self.current_block else {
            return Ok(None);
        };
        let locals = self.locals.clone();
        self.seal_current_block(
            HirTerminator::new(
                HirTerminatorKind::Jump {
                    target: join_block,
                    is_loop_backedge: false,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(statement_span)?),
        );
        Ok(Some((exit_block, locals)))
    }

    fn merge_branch_locals(
        &mut self,
        span: TextSpan,
        mut predecessors: Vec<(BlockId, LocalBindings)>,
    ) -> Result<LocalBindings, FrontendLoweringError> {
        if predecessors.is_empty() {
            return Ok(LocalBindings::new());
        }
        if predecessors.len() == 1 {
            return Ok(predecessors.pop().expect("single predecessor").1);
        }
        predecessors.sort_by_key(|(block, _)| block.raw());
        let mut names = BTreeSet::new();
        for (_, locals) in &predecessors {
            names.extend(locals.keys().cloned());
        }
        let mut merged = LocalBindings::new();
        for name in names {
            let inputs = predecessors
                .iter()
                .filter_map(|(block, locals)| {
                    locals.get(&name).copied().map(|value| (*block, value))
                })
                .collect::<Vec<_>>();
            if inputs.len() != predecessors.len() {
                continue;
            }
            let first = inputs[0].1;
            if inputs.iter().all(|(_, value)| *value == first) {
                merged.insert(name, first);
                continue;
            }
            let result = self.alloc_value();
            self.push_operation(
                HirOperation::new(
                    Some(result),
                    HirOperationKind::MergeValue { inputs },
                    EffectBundle::default(),
                )
                .with_debug_site(self.debug_site(span)?),
            );
            merged.insert(name, result);
        }
        Ok(merged)
    }

    fn load_symbol_value(
        &mut self,
        symbol: SymbolId,
        span: TextSpan,
        name: String,
    ) -> Result<ValueId, FrontendLoweringError> {
        if let Some(value) = self.locals.get(&symbol).copied() {
            return Ok(value);
        }
        if let Some(slot) = self.source_global_slots.get(&symbol).copied() {
            return self.load_source_global_value(slot, span);
        }
        if let Some(function_id) = self.managed_top_level_function_symbols.get(&symbol).copied() {
            return self.lower_managed_function_value_by_id(function_id, span);
        }
        let Some(slot) = self.ambient_slots.get(&symbol).copied() else {
            return Err(FrontendLoweringError::UnknownIdentifier {
                function_name: self.function_name.to_string(),
                span,
                name,
            });
        };
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::LoadEnvironmentSlot { slot },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn store_symbol_value(
        &mut self,
        symbol: SymbolId,
        value: ValueId,
        span: TextSpan,
        name: String,
    ) -> Result<(), FrontendLoweringError> {
        if self.locals.contains_key(&symbol) {
            self.locals.insert(symbol, value);
            return Ok(());
        }
        if let Some(slot) = self.source_global_slots.get(&symbol).copied() {
            return self.store_source_global_value(slot, value, span);
        }
        let Some(slot) = self.ambient_slots.get(&symbol).copied() else {
            return Err(FrontendLoweringError::UnknownIdentifier {
                function_name: self.function_name.to_string(),
                span,
                name,
            });
        };
        self.push_operation(
            HirOperation::new(
                None,
                HirOperationKind::StoreEnvironmentSlot {
                    slot,
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                },
                EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(())
    }

    fn load_source_global_value(
        &mut self,
        slot: u32,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let slot = self.lower_u32_constant_bits(slot, span)?;
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: vec![slot],
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn store_source_global_value(
        &mut self,
        slot: u32,
        value: ValueId,
        span: TextSpan,
    ) -> Result<(), FrontendLoweringError> {
        let slot = self.lower_u32_constant_bits(slot, span)?;
        self.push_operation(
            HirOperation::new(
                None,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(FRONTEND_RUNTIME_HELPER_STORE_SOURCE_GLOBAL),
                    abi: CallAbi::RuntimeNoSafepoint,
                    args: vec![slot, value],
                    host_wait: None,
                },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(())
    }

    fn merge_expression_values(
        &mut self,
        span: TextSpan,
        mut inputs: Vec<(BlockId, ValueId)>,
    ) -> Result<ValueId, FrontendLoweringError> {
        if inputs.is_empty() {
            return Err(FrontendLoweringError::UnsupportedExpression {
                function_name: self.function_name.to_string(),
                kind: SyntaxNodeKind::ConditionalExpression,
                span,
            });
        }
        if inputs.len() == 1 {
            return Ok(inputs.pop().expect("single merged expression input").1);
        }
        inputs.sort_by_key(|(block, _)| block.raw());
        let first = inputs[0].1;
        if inputs.iter().all(|(_, value)| *value == first) {
            return Ok(first);
        }
        let result = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(result),
                HirOperationKind::MergeValue { inputs },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(result)
    }

    fn take_pending_loop_labels(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_loop_labels)
    }

    fn alloc_value(&mut self) -> ValueId {
        let value = ValueId::new(self.next_value);
        self.next_value += 1;
        value
    }

    fn alloc_block(&mut self) -> BlockId {
        let block = BlockId::new(self.next_block);
        self.next_block += 1;
        block
    }

    fn load_async_activation_argument(
        &mut self,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let activation = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(activation),
                HirOperationKind::LoadArgument { index: 0 },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(activation)
    }

    fn load_async_resume_value_argument(
        &mut self,
        span: TextSpan,
    ) -> Result<ValueId, FrontendLoweringError> {
        let resumed = self.alloc_value();
        self.push_operation(
            HirOperation::new(
                Some(resumed),
                HirOperationKind::LoadArgument { index: 3 },
                EffectBundle::default(),
            )
            .with_debug_site(self.debug_site(span)?),
        );
        Ok(resumed)
    }

    fn alloc_async_resume_point(&mut self) -> u32 {
        let async_lowering = self
            .async_lowering
            .as_mut()
            .expect("async resume points require async lowering state");
        let resume_point = async_lowering.next_resume_point;
        async_lowering.next_resume_point += 1;
        resume_point
    }

    fn begin_block(&mut self, block: BlockId) {
        debug_assert!(self.current_block.is_none());
        self.current_block = Some(block);
        self.current_operations.clear();
    }

    fn seal_current_block(&mut self, terminator: HirTerminator) {
        let block = self
            .current_block
            .take()
            .expect("frontend lowering attempted to seal an inactive block");
        self.blocks.push(HirBlock::new(
            block,
            std::mem::take(&mut self.current_operations),
            terminator,
        ));
    }

    fn push_operation(&mut self, operation: HirOperation) {
        debug_assert!(self.current_block.is_some());
        self.current_operations.push(operation);
    }

    fn block_mut(&mut self, block: BlockId) -> &mut HirBlock {
        self.blocks
            .iter_mut()
            .find(|candidate| candidate.id == block)
            .expect("frontend lowering attempted to mutate a missing block")
    }

    fn debug_site(&self, span: TextSpan) -> Result<DebugSite, FrontendLoweringError> {
        let location = self.source.line_column(span.start()).map_err(|_| {
            FrontendLoweringError::InvalidSourceLocation {
                function_name: self.function_name.to_string(),
                span,
            }
        })?;
        Ok(DebugSite::new(
            DebugFrame::new(self.function_name),
            DebugLocation::new(
                (location.line_index + 1) as u32,
                (location.column_utf8 + 1) as u32,
            ),
        ))
    }
}

fn find_named_function<'a>(
    root: &'a GreenNode,
    source: &SourceText,
    function_name: &str,
) -> Option<&'a GreenNode> {
    direct_child_nodes(root).find(|node| {
        node.kind() == SyntaxNodeKind::FunctionDeclaration
            && direct_child_nodes(node)
                .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                .and_then(|identifier| identifier_text(source, identifier))
                .as_deref()
                == Some(function_name)
    })
}

fn function_body(node: &GreenNode) -> Option<&GreenNode> {
    direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BlockStatement)
}

fn root_is_strict(root: &GreenNode, source: &SourceText) -> bool {
    matches!(root.kind(), SyntaxNodeKind::Module)
        || statement_list_has_use_strict_directive(root, source)
}

fn function_is_strict(function: &GreenNode, source: &SourceText, enclosing_strict: bool) -> bool {
    enclosing_strict
        || function_body(function)
            .is_some_and(|body| statement_list_has_use_strict_directive(body, source))
}

fn function_is_async(function: &GreenNode, source: &SourceText) -> bool {
    direct_significant_tokens(function)
        .any(|token| token.kind == TokenKind::AsyncKeyword && token.text(source) == Some("async"))
}

fn root_has_top_level_await(root: &GreenNode) -> bool {
    fn node_contains_top_level_await(node: &GreenNode) -> bool {
        match node.kind() {
            SyntaxNodeKind::AwaitExpression => true,
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::MethodDeclaration
            | SyntaxNodeKind::ClassDeclaration => false,
            _ => direct_child_nodes(node).any(node_contains_top_level_await),
        }
    }

    direct_child_nodes(root).any(node_contains_top_level_await)
}

fn statement_list_has_use_strict_directive(node: &GreenNode, source: &SourceText) -> bool {
    for statement in direct_child_nodes(node) {
        let Some(directive) = directive_prologue_literal(statement, source) else {
            break;
        };
        if directive == "use strict" {
            return true;
        }
    }
    false
}

fn directive_prologue_literal(source_statement: &GreenNode, source: &SourceText) -> Option<String> {
    if source_statement.kind() != SyntaxNodeKind::ExpressionStatement {
        return None;
    }
    let expression = direct_child_nodes(source_statement).next()?;
    if expression.kind() != SyntaxNodeKind::LiteralExpression {
        return None;
    }
    let token = first_direct_significant_token(expression)?;
    if token.missing || token.kind != TokenKind::StringLiteral {
        return None;
    }
    token_text(source, token).map(|text| unquote_string_literal(text.trim()).to_string())
}

fn labeled_statement_chain<'a>(
    source: &SourceText,
    node: &'a GreenNode,
) -> Option<(Vec<String>, &'a GreenNode)> {
    if node.kind() != SyntaxNodeKind::LabeledStatement {
        return None;
    }
    let mut labels = Vec::new();
    let mut current = node;
    loop {
        let mut children = direct_child_nodes(current);
        let label = children
            .next()
            .and_then(|child| identifier_text(source, child))?;
        let statement = children.next()?;
        labels.push(label);
        if statement.kind() != SyntaxNodeKind::LabeledStatement {
            return Some((labels, statement));
        }
        current = statement;
    }
}

#[derive(Default)]
struct ForStatementParts<'a> {
    initializer: Option<&'a GreenNode>,
    condition: Option<&'a GreenNode>,
    update: Option<&'a GreenNode>,
    body: Option<&'a GreenNode>,
}

#[derive(Clone, Copy)]
enum SwitchDispatchDestination {
    Case(usize),
    Body(usize),
    Exit,
}

fn call_parts(node: &GreenNode) -> Option<(&GreenNode, Vec<&GreenNode>)> {
    if node.kind() != SyntaxNodeKind::CallExpression {
        return None;
    }
    let callee = direct_child_nodes(node).next()?;
    let arguments = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ArgumentList)
        .map(|list| direct_child_nodes(list).collect())
        .unwrap_or_default();
    Some((callee, arguments))
}

fn assignment_parts(node: &GreenNode) -> Option<(&GreenNode, GreenToken, &GreenNode)> {
    if node.kind() != SyntaxNodeKind::AssignmentExpression {
        return None;
    }
    let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
    if children.len() < 2 {
        return None;
    }
    let operator = direct_significant_tokens(node).next()?.clone();
    Some((children[0], operator, children[1]))
}

fn update_expression_parts(node: &GreenNode) -> Option<(&GreenNode, GreenToken)> {
    if node.kind() != SyntaxNodeKind::UpdateExpression {
        return None;
    }
    let operand = direct_child_nodes(node).next()?;
    let operator = direct_significant_tokens(node)
        .find(|token| matches!(token.kind, TokenKind::PlusPlus | TokenKind::MinusMinus))?
        .clone();
    Some((operand, operator))
}

fn for_statement_parts(node: &GreenNode) -> ForStatementParts<'_> {
    let mut parts = ForStatementParts::default();
    let mut header_index = 0usize;
    let mut after_header = false;
    for element in node.children() {
        match element {
            GreenElement::Token(token) if token.kind.is_trivia() => {}
            GreenElement::Token(token) => match token.kind {
                TokenKind::Semicolon => header_index += 1,
                TokenKind::RParen => after_header = true,
                _ => {}
            },
            GreenElement::Node(child) => {
                if after_header {
                    parts.body = Some(child.as_ref());
                    break;
                }
                match header_index {
                    0 => parts.initializer = Some(child.as_ref()),
                    1 => parts.condition = Some(child.as_ref()),
                    2 => parts.update = Some(child.as_ref()),
                    _ => {}
                }
            }
        }
    }
    parts
}

fn next_switch_dispatch_destination(
    next_index: usize,
    clauses: &[&GreenNode],
    clause_entry_blocks: &[Option<BlockId>],
) -> SwitchDispatchDestination {
    let Some(clause) = clauses.get(next_index) else {
        return SwitchDispatchDestination::Exit;
    };
    if clause_entry_blocks[next_index].is_some() && clause.kind() == SyntaxNodeKind::CaseClause {
        SwitchDispatchDestination::Case(next_index)
    } else {
        SwitchDispatchDestination::Body(next_index)
    }
}

fn next_switch_dispatch_target(
    next_index: usize,
    clauses: &[&GreenNode],
    clause_entry_blocks: &[Option<BlockId>],
    clause_body_blocks: &[BlockId],
    exit_block: BlockId,
) -> BlockId {
    match next_switch_dispatch_destination(next_index, clauses, clause_entry_blocks) {
        SwitchDispatchDestination::Case(index) => {
            clause_entry_blocks[index].expect("case dispatch should have an entry block")
        }
        SwitchDispatchDestination::Body(index) => clause_body_blocks[index],
        SwitchDispatchDestination::Exit => exit_block,
    }
}

struct ResolvedClassDeclarationPlan {
    symbol: SymbolId,
    plan: FrontendClassPlan,
}

fn lower_frontend_function_with_visible_class_plans(
    mut lowerer: FrontendFunctionLowerer<'_>,
    root: Option<&GreenNode>,
    function: &GreenNode,
) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
    if let Some(root) = root {
        lowerer.class_plans = collect_visible_class_plans_for_function(
            lowerer.source,
            lowerer.checked,
            lowerer.function_name,
            root,
            function,
            &lowerer.managed_function_values,
        )?;
    }
    lowerer.lower(function)
}

fn collect_visible_class_plans_for_function(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    root: &GreenNode,
    function: &GreenNode,
    managed_function_values: &BTreeMap<u64, u32>,
) -> Result<BTreeMap<SymbolId, FrontendClassPlan>, FrontendLoweringError> {
    let mut plans = BTreeMap::new();
    let found = collect_visible_class_plans_for_function_inner(
        source,
        checked,
        function_name,
        root,
        function.span(),
        managed_function_values,
        &mut plans,
    )?;
    if !found {
        return Err(FrontendLoweringError::FunctionNotFound {
            function_name: function_name.to_string(),
        });
    }
    Ok(plans)
}

fn collect_visible_class_plans_for_function_inner(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    node: &GreenNode,
    target_span: TextSpan,
    managed_function_values: &BTreeMap<u64, u32>,
    plans: &mut BTreeMap<SymbolId, FrontendClassPlan>,
) -> Result<bool, FrontendLoweringError> {
    let node_span = node.span();
    if node_span.start().raw() > target_span.start().raw()
        || target_span.end().raw() > node_span.end().raw()
    {
        return Ok(false);
    }
    if matches!(node.kind(), SyntaxNodeKind::FunctionDeclaration | SyntaxNodeKind::MethodDeclaration)
        && node_span == target_span
    {
        return Ok(true);
    }

    for child in direct_child_nodes(node) {
        if child.kind() != SyntaxNodeKind::ClassDeclaration {
            continue;
        }
        let resolved = resolve_class_declaration_plan(
            source,
            checked,
            function_name,
            child,
            managed_function_values,
        )?;
        plans.insert(resolved.symbol, resolved.plan);
    }

    for child in direct_child_nodes(node) {
        let child_span = child.span();
        if child_span.start().raw() > target_span.start().raw()
            || target_span.end().raw() > child_span.end().raw()
        {
            continue;
        }
        if collect_visible_class_plans_for_function_inner(
            source,
            checked,
            function_name,
            child,
            target_span,
            managed_function_values,
            plans,
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn resolve_class_declaration_plan(
    source: &SourceText,
    checked: &CheckedSource,
    function_name: &str,
    node: &GreenNode,
    managed_function_values: &BTreeMap<u64, u32>,
) -> Result<ResolvedClassDeclarationPlan, FrontendLoweringError> {
    let binding = class_declaration_binding(node).ok_or_else(|| {
        FrontendLoweringError::UnsupportedStatement {
            function_name: function_name.to_string(),
            kind: node.kind(),
            span: node.span(),
        }
    })?;
    let name = identifier_text(source, binding).ok_or_else(|| {
        FrontendLoweringError::UnsupportedStatement {
            function_name: function_name.to_string(),
            kind: node.kind(),
            span: node.span(),
        }
    })?;
    let binding_span = first_direct_significant_token(binding)
        .map(|token| token.span)
        .unwrap_or_else(|| binding.span());
    let symbol = checked.binding_symbol_for_span(binding_span).ok_or_else(|| {
        FrontendLoweringError::UnknownIdentifier {
            function_name: function_name.to_string(),
            span: binding_span,
            name: name.clone(),
        }
    })?;
    let mut plan = collect_class_plan_from_declaration(
        source,
        function_name,
        node,
        managed_function_values,
    )?;
    plan.debug_name = name;
    Ok(ResolvedClassDeclarationPlan { symbol, plan })
}

fn collect_class_plan_from_declaration(
    source: &SourceText,
    function_name: &str,
    node: &GreenNode,
    managed_function_values: &BTreeMap<u64, u32>,
) -> Result<FrontendClassPlan, FrontendLoweringError> {
    if direct_child_nodes(node).any(|child| child.kind() == SyntaxNodeKind::HeritageClause) {
        return Err(FrontendLoweringError::UnsupportedStatement {
            function_name: function_name.to_string(),
            kind: node.kind(),
            span: node.span(),
        });
    }
    let body = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ClassBody)
        .ok_or_else(|| FrontendLoweringError::UnsupportedStatement {
            function_name: function_name.to_string(),
            kind: node.kind(),
            span: node.span(),
        })?;
    let mut instance_slots = Vec::new();
    let mut next_slot_id = 0u32;
    for member in direct_child_nodes(body) {
        match member.kind() {
            SyntaxNodeKind::PropertyDeclaration => {
                if class_member_is_static(member) {
                    continue;
                }
                let initializer = property_declaration_initializer(member)
                    .cloned()
                    .map_or(FrontendClassSlotInitializer::Undefined, FrontendClassSlotInitializer::Expression);
                instance_slots.push(FrontendClassInstanceSlotPlan {
                    name: class_member_name(source, member).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedStatement {
                            function_name: function_name.to_string(),
                            kind: member.kind(),
                            span: member.span(),
                        }
                    })?,
                    slot_id: next_slot_id,
                    storage_kind: FrontendObjectFieldStorageKind::TaggedValue,
                    initializer,
                });
                next_slot_id = next_slot_id.checked_add(1).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedStatement {
                        function_name: function_name.to_string(),
                        kind: member.kind(),
                        span: member.span(),
                    }
                })?;
            }
            SyntaxNodeKind::MethodDeclaration => {
                if class_member_is_static(member) {
                    continue;
                }
                if !managed_function_values.contains_key(&text_span_key(member.span())) {
                    return Err(FrontendLoweringError::UnsupportedStatement {
                        function_name: function_name.to_string(),
                        kind: member.kind(),
                        span: member.span(),
                    });
                }
                instance_slots.push(FrontendClassInstanceSlotPlan {
                    name: class_member_name(source, member).ok_or_else(|| {
                        FrontendLoweringError::UnsupportedStatement {
                            function_name: function_name.to_string(),
                            kind: member.kind(),
                            span: member.span(),
                        }
                    })?,
                    slot_id: next_slot_id,
                    storage_kind: FrontendObjectFieldStorageKind::TaggedValue,
                    initializer: FrontendClassSlotInitializer::ManagedFunction(member.span()),
                });
                next_slot_id = next_slot_id.checked_add(1).ok_or_else(|| {
                    FrontendLoweringError::UnsupportedStatement {
                        function_name: function_name.to_string(),
                        kind: member.kind(),
                        span: member.span(),
                    }
                })?;
            }
            SyntaxNodeKind::ClassMember => {}
            _ => {
                return Err(FrontendLoweringError::UnsupportedStatement {
                    function_name: function_name.to_string(),
                    kind: member.kind(),
                    span: member.span(),
                });
            }
        }
    }
    Ok(FrontendClassPlan {
        debug_name: String::new(),
        instance_slots,
    })
}

fn statement_label(source: &SourceText, node: &GreenNode) -> Option<String> {
    direct_child_nodes(node)
        .next()
        .and_then(|child| identifier_text(source, child))
}

fn is_iteration_statement(node: &GreenNode) -> bool {
    matches!(
        node.kind(),
        SyntaxNodeKind::WhileStatement
            | SyntaxNodeKind::DoWhileStatement
            | SyntaxNodeKind::ForStatement
    )
}

fn member_expression_parts<'a>(
    source: &'a SourceText,
    node: &'a GreenNode,
) -> Option<(&'a GreenNode, String)> {
    if node.kind() != SyntaxNodeKind::MemberExpression {
        return None;
    }
    if member_expression_uses_computed_property(node) {
        return None;
    }
    let mut children = direct_child_nodes(node);
    let receiver = children.next()?;
    let property = children.next()?;
    Some((receiver, identifier_text(source, property)?))
}

enum MemberExpressionProperty<'a> {
    Named(String),
    Computed(&'a GreenNode),
}

fn member_expression_access<'a>(
    source: &'a SourceText,
    node: &'a GreenNode,
) -> Option<(&'a GreenNode, MemberExpressionProperty<'a>)> {
    if node.kind() != SyntaxNodeKind::MemberExpression {
        return None;
    }
    let mut children = direct_child_nodes(node);
    let receiver = children.next()?;
    let property = children.next()?;
    if member_expression_uses_computed_property(node) {
        return Some((receiver, MemberExpressionProperty::Computed(property)));
    }
    Some((
        receiver,
        MemberExpressionProperty::Named(identifier_text(source, property)?),
    ))
}

fn member_expression_uses_computed_property(node: &GreenNode) -> bool {
    let mut saw_receiver = false;
    for child in node.children() {
        match child {
            GreenElement::Node(_) if !saw_receiver => saw_receiver = true,
            GreenElement::Token(token) if saw_receiver => {
                return token.kind == TokenKind::LBracket;
            }
            GreenElement::Node(_) | GreenElement::Token(_) => {}
        }
    }
    false
}

fn static_computed_property_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    if node.kind() != SyntaxNodeKind::LiteralExpression {
        return None;
    }
    string_literal_text(source, node)
}

fn string_literal_text(source: &SourceText, node: &GreenNode) -> Option<String> {
    if node.kind() != SyntaxNodeKind::LiteralExpression {
        return None;
    }
    let token = first_direct_significant_token(node)?;
    if token.missing {
        return None;
    }
    match token.kind {
        TokenKind::StringLiteral => {
            token_text(source, token).map(|text| unquote_string_literal(text.trim()).to_string())
        }
        TokenKind::NoSubstitutionTemplate => token_text(source, token)
            .map(|text| unquote_enclosed_text(text.trim(), b'`', b'`').to_string()),
        _ => None,
    }
}

fn class_declaration_binding(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::ClassDeclaration {
        return None;
    }
    direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
}

fn class_member_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    if let Some(binding) = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
    {
        return identifier_text(source, binding);
    }
    let tokens = direct_significant_tokens(node).collect::<Vec<_>>();
    for (index, token) in tokens.iter().enumerate() {
        if token.missing {
            return None;
        }
        match token.kind {
            TokenKind::AbstractKeyword
            | TokenKind::AccessorKeyword
            | TokenKind::AsyncKeyword
            | TokenKind::DeclareKeyword
            | TokenKind::OverrideKeyword
            | TokenKind::PrivateKeyword
            | TokenKind::ProtectedKeyword
            | TokenKind::PublicKeyword
            | TokenKind::ReadonlyKeyword
            | TokenKind::StaticKeyword
            | TokenKind::Star => continue,
            TokenKind::GetKeyword | TokenKind::SetKeyword => {
                if node.kind() == SyntaxNodeKind::MethodDeclaration
                    && tokens
                        .get(index + 1)
                        .is_some_and(|next| next.kind == TokenKind::LParen)
                {
                    return token_text(source, token);
                }
                continue;
            }
            TokenKind::Identifier => return token_text(source, token),
            _ => return None,
        }
    }
    None
}

fn class_member_is_static(node: &GreenNode) -> bool {
    direct_significant_tokens(node).any(|token| token.kind == TokenKind::StaticKeyword)
}

fn property_declaration_initializer(node: &GreenNode) -> Option<&GreenNode> {
    let mut saw_equals = false;
    for child in node.children() {
        match child {
            GreenElement::Token(token) => saw_equals |= token.kind == TokenKind::Equals,
            GreenElement::Node(node) if saw_equals => return Some(node.as_ref()),
            GreenElement::Node(_) => {}
        }
    }
    None
}

fn text_span_key(span: TextSpan) -> u64 {
    ((span.start().raw() as u64) << 32) | (span.end().raw() as u64)
}

fn source_typed_array_constructor_kind(name: &str) -> Option<u32> {
    match name {
        "Int8Array" => Some(SOURCE_TYPED_ARRAY_KIND_INT8),
        "Uint8Array" => Some(SOURCE_TYPED_ARRAY_KIND_UINT8),
        "Uint8ClampedArray" => Some(SOURCE_TYPED_ARRAY_KIND_UINT8_CLAMPED),
        "Int16Array" => Some(SOURCE_TYPED_ARRAY_KIND_INT16),
        "Uint16Array" => Some(SOURCE_TYPED_ARRAY_KIND_UINT16),
        "Int32Array" => Some(SOURCE_TYPED_ARRAY_KIND_INT32),
        "Uint32Array" => Some(SOURCE_TYPED_ARRAY_KIND_UINT32),
        "Float32Array" => Some(SOURCE_TYPED_ARRAY_KIND_FLOAT32),
        "Float64Array" => Some(SOURCE_TYPED_ARRAY_KIND_FLOAT64),
        "BigInt64Array" => Some(SOURCE_TYPED_ARRAY_KIND_BIGINT64),
        "BigUint64Array" => Some(SOURCE_TYPED_ARRAY_KIND_BIGUINT64),
        _ => None,
    }
}

fn new_parts(node: &GreenNode) -> Option<(&GreenNode, Vec<&GreenNode>)> {
    if node.kind() != SyntaxNodeKind::NewExpression {
        return None;
    }
    let constructor = direct_child_nodes(node).next()?;
    if let Some((callee, arguments)) = call_parts(constructor) {
        return Some((callee, arguments));
    }
    let arguments = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ArgumentList)
        .map(|list| direct_child_nodes(list).collect())
        .unwrap_or_default();
    Some((constructor, arguments))
}

fn await_expression_operand(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::AwaitExpression {
        return None;
    }
    direct_child_nodes(node).next()
}

fn unquote_string_literal(text: &str) -> &str {
    let text = unquote_enclosed_text(text, b'"', b'"');
    unquote_enclosed_text(text, b'\'', b'\'')
}

fn unquote_enclosed_text(text: &str, first: u8, last: u8) -> &str {
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        if bytes[0] == first && bytes[text.len() - 1] == last {
            return &text[1..text.len() - 1];
        }
    }
    text
}

fn binding_target_child(node: &GreenNode) -> Option<&GreenNode> {
    direct_child_nodes(node).find(|child| is_binding_target_kind(child))
}

fn binding_element_default(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::BindingElement {
        return None;
    }
    let mut default_value = None;
    for child in direct_child_nodes(node) {
        if is_binding_target_kind(&child) {
            continue;
        }
        default_value = Some(child);
    }
    default_value
}

fn binding_property_default(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::BindingProperty {
        return None;
    }
    if let Some(binding_element) =
        direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingElement)
    {
        return binding_element_default(binding_element);
    }
    let mut default_value = None;
    for child in direct_child_nodes(node) {
        if is_binding_target_kind(&child) {
            continue;
        }
        default_value = Some(child);
    }
    default_value
}

fn is_property_name_node(kind: SyntaxNodeKind) -> bool {
    matches!(
        kind,
        SyntaxNodeKind::BindingIdentifier
            | SyntaxNodeKind::IdentifierExpression
            | SyntaxNodeKind::LiteralExpression
    )
}

fn object_assignment_target(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::ObjectProperty {
        return None;
    }
    direct_child_nodes(node)
        .filter(|child| !is_property_name_node(child.kind()))
        .last()
        .or_else(|| direct_child_nodes(node).next())
}

fn binding_property_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    let token = first_direct_significant_token(node)?;
    if token.missing {
        return None;
    }
    match token.kind {
        TokenKind::Identifier | TokenKind::AwaitKeyword | TokenKind::YieldKeyword => {
            token_text(source, token)
        }
        kind if kind.is_keyword() => token_text(source, token),
        TokenKind::StringLiteral => {
            token_text(source, token).map(|text| unquote_string_literal(text.trim()).to_string())
        }
        TokenKind::NumericLiteral => token_text(source, token),
        _ => None,
    }
}

fn transparent_expression_child(node: &GreenNode) -> Option<&GreenNode> {
    match node.kind() {
        SyntaxNodeKind::ParenthesizedExpression
        | SyntaxNodeKind::AsExpression
        | SyntaxNodeKind::SatisfiesExpression
        | SyntaxNodeKind::NonNullExpression => direct_child_nodes(node).next(),
        _ => None,
    }
}

fn transparent_expression_root(mut node: &GreenNode) -> &GreenNode {
    while let Some(child) = transparent_expression_child(node) {
        node = child;
    }
    node
}

fn significant_span(node: &GreenNode) -> TextSpan {
    let start = first_significant_span(node)
        .map(TextSpan::start)
        .unwrap_or_else(|| node.span().start());
    let end = last_significant_span(node)
        .map(TextSpan::end)
        .unwrap_or_else(|| node.span().end());
    TextSpan::new(start, end).unwrap_or_else(|| node.span())
}

fn rewrite_hir_value_uses(blocks: &mut [HirBlock], replacements: &BTreeMap<ValueId, ValueId>) {
    for block in blocks {
        for operation in &mut block.operations {
            rewrite_hir_operation(operation, replacements);
        }
        rewrite_hir_terminator(&mut block.terminator, replacements);
    }
}

fn rewrite_hir_operation(operation: &mut HirOperation, replacements: &BTreeMap<ValueId, ValueId>) {
    match &mut operation.kind {
        HirOperationKind::BinaryI32 { lhs, rhs, .. } => {
            rewrite_value_id(lhs, replacements);
            rewrite_value_id(rhs, replacements);
        }
        HirOperationKind::BinaryF64 { lhs, rhs, .. }
        | HirOperationKind::CompareF64 { lhs, rhs, .. } => {
            rewrite_value_id(lhs, replacements);
            rewrite_value_id(rhs, replacements);
        }
        HirOperationKind::NegF64 { value }
        | HirOperationKind::TruthyF64 { value }
        | HirOperationKind::ToInt32F64 { value }
        | HirOperationKind::I32ToF64 { value }
        | HirOperationKind::U32ToF64 { value } => {
            rewrite_value_id(value, replacements)
        }
        HirOperationKind::RefineValue { value, .. } => rewrite_value_id(value, replacements),
        HirOperationKind::CheckBounds { index, length } => {
            rewrite_value_id(index, replacements);
            rewrite_value_id(length, replacements);
        }
        HirOperationKind::MergeValue { inputs } => {
            for (_, value) in inputs {
                rewrite_value_id(value, replacements);
            }
        }
        HirOperationKind::StoreEnvironmentSlot { value, .. } => {
            rewrite_value_id(value, replacements)
        }
        HirOperationKind::LoadLocation { base, .. } => rewrite_value_id(base, replacements),
        HirOperationKind::StoreLocation { base, value, .. } => {
            rewrite_value_id(base, replacements);
            rewrite_value_id(value, replacements);
        }
        HirOperationKind::CreateClosure {
            environment,
            realm,
            home_object,
            ..
        } => {
            rewrite_closure_environment_source(environment, replacements);
            rewrite_value_id(realm, replacements);
            if let Some(home_object) = home_object {
                rewrite_value_id(home_object, replacements);
            }
        }
        HirOperationKind::CreateAsyncActivation {
            environment,
            result_promise,
            realm,
            receiver,
            ..
        } => {
            rewrite_closure_environment_source(environment, replacements);
            rewrite_value_id(result_promise, replacements);
            rewrite_value_id(realm, replacements);
            rewrite_value_id(receiver, replacements);
        }
        HirOperationKind::CreateGeneratorObject {
            environment,
            realm,
            receiver,
            ..
        } => {
            rewrite_closure_environment_source(environment, replacements);
            rewrite_value_id(realm, replacements);
            rewrite_value_id(receiver, replacements);
        }
        HirOperationKind::Await {
            activation,
            awaited,
            ..
        } => {
            rewrite_value_id(activation, replacements);
            rewrite_value_id(awaited, replacements);
        }
        HirOperationKind::Yield {
            generator, value, ..
        } => {
            rewrite_value_id(generator, replacements);
            rewrite_value_id(value, replacements);
        }
        HirOperationKind::Call { target, args, .. } => {
            if let CallTarget::Indirect(callee) = target {
                rewrite_value_id(callee, replacements);
            }
            for argument in args {
                rewrite_value_id(argument, replacements);
            }
        }
        HirOperationKind::LoadArgument { .. }
        | HirOperationKind::ConstantI32(_)
        | HirOperationKind::ConstantF64(_)
        | HirOperationKind::MaterializeEnvironment { .. }
        | HirOperationKind::LoadEnvironmentSlot { .. }
        | HirOperationKind::Allocate { .. } => {}
    }
}

fn rewrite_hir_terminator(
    terminator: &mut HirTerminator,
    replacements: &BTreeMap<ValueId, ValueId>,
) {
    match &mut terminator.kind {
        HirTerminatorKind::Branch { condition, .. } => rewrite_value_id(condition, replacements),
        HirTerminatorKind::Return { value } => {
            if let Some(value) = value {
                rewrite_value_id(value, replacements);
            }
        }
        HirTerminatorKind::Throw { value } => rewrite_value_id(value, replacements),
        HirTerminatorKind::Jump { .. } => {}
    }
}

fn rewrite_closure_environment_source(
    source: &mut super::ir::ClosureEnvironmentSource,
    replacements: &BTreeMap<ValueId, ValueId>,
) {
    if let super::ir::ClosureEnvironmentSource::Explicit(value) = source {
        rewrite_value_id(value, replacements);
    }
}

fn rewrite_value_id(value: &mut ValueId, replacements: &BTreeMap<ValueId, ValueId>) {
    if let Some(replacement) = replacements.get(value).copied() {
        *value = replacement;
    }
}

fn first_significant_span(node: &GreenNode) -> Option<TextSpan> {
    node.children().iter().find_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.span),
        GreenElement::Token(_) => None,
        GreenElement::Node(child) => first_significant_span(child.as_ref()),
    })
}

fn last_significant_span(node: &GreenNode) -> Option<TextSpan> {
    node.children()
        .iter()
        .rev()
        .find_map(|element| match element {
            GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.span),
            GreenElement::Token(_) => None,
            GreenElement::Node(child) => last_significant_span(child.as_ref()),
        })
}

fn direct_child_nodes(node: &GreenNode) -> impl Iterator<Item = &GreenNode> {
    node.children().iter().filter_map(|element| match element {
        GreenElement::Node(node) => Some(node.as_ref()),
        GreenElement::Token(_) => None,
    })
}

fn first_direct_significant_token(node: &GreenNode) -> Option<&GreenToken> {
    node.children().iter().find_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token),
        _ => None,
    })
}

fn direct_significant_tokens(node: &GreenNode) -> impl Iterator<Item = &GreenToken> {
    node.children().iter().filter_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token),
        _ => None,
    })
}

fn identifier_text(source: &SourceText, node: &GreenNode) -> Option<String> {
    if node.kind() != SyntaxNodeKind::IdentifierExpression
        && node.kind() != SyntaxNodeKind::BindingIdentifier
    {
        return None;
    }
    first_direct_significant_token(node).and_then(|token| {
        if token.missing {
            None
        } else {
            token_text(source, token)
        }
    })
}

fn token_text(source: &SourceText, token: &GreenToken) -> Option<String> {
    source.text_for_span(token.span).map(str::to_string)
}

fn binary_i32_operator(token: &GreenToken) -> Option<I32BinaryOp> {
    match token.kind {
        TokenKind::Plus => Some(I32BinaryOp::Add),
        TokenKind::Minus => Some(I32BinaryOp::Sub),
        TokenKind::Star => Some(I32BinaryOp::Mul),
        TokenKind::Slash => Some(I32BinaryOp::Div),
        TokenKind::Percent => Some(I32BinaryOp::Rem),
        TokenKind::ShiftLeft => Some(I32BinaryOp::Shl),
        TokenKind::ShiftRight => Some(I32BinaryOp::Shr),
        TokenKind::UnsignedShiftRight => Some(I32BinaryOp::Ushr),
        TokenKind::Ampersand => Some(I32BinaryOp::BitAnd),
        TokenKind::Bar => Some(I32BinaryOp::BitOr),
        TokenKind::Caret => Some(I32BinaryOp::BitXor),
        TokenKind::EqualsEquals | TokenKind::EqualsEqualsEquals => Some(I32BinaryOp::Eq),
        TokenKind::BangEquals | TokenKind::BangEqualsEquals => Some(I32BinaryOp::Ne),
        TokenKind::LessThan => Some(I32BinaryOp::Lt),
        TokenKind::LessThanEquals => Some(I32BinaryOp::Le),
        TokenKind::GreaterThan => Some(I32BinaryOp::Gt),
        TokenKind::GreaterThanEquals => Some(I32BinaryOp::Ge),
        _ => None,
    }
}

fn compound_assignment_i32_operator(kind: TokenKind) -> Option<I32BinaryOp> {
    match kind {
        TokenKind::PlusEquals => Some(I32BinaryOp::Add),
        TokenKind::MinusEquals => Some(I32BinaryOp::Sub),
        TokenKind::StarEquals => Some(I32BinaryOp::Mul),
        TokenKind::SlashEquals => Some(I32BinaryOp::Div),
        TokenKind::PercentEquals => Some(I32BinaryOp::Rem),
        TokenKind::ShiftLeftEquals => Some(I32BinaryOp::Shl),
        TokenKind::ShiftRightEquals => Some(I32BinaryOp::Shr),
        TokenKind::UnsignedShiftRightEquals => Some(I32BinaryOp::Ushr),
        TokenKind::AmpersandEquals => Some(I32BinaryOp::BitAnd),
        TokenKind::BarEquals => Some(I32BinaryOp::BitOr),
        TokenKind::CaretEquals => Some(I32BinaryOp::BitXor),
        _ => None,
    }
}

fn parse_i32_literal(source: &SourceText, token: &GreenToken) -> Option<i32> {
    let text = token_text(source, token)?;
    let normalized = text.replace('_', "");
    if normalized.contains('.')
        || normalized.contains('e')
        || normalized.contains('E')
        || normalized.ends_with('n')
    {
        return None;
    }
    if let Some(hex) = normalized
        .strip_prefix("0x")
        .or_else(|| normalized.strip_prefix("0X"))
    {
        return i32::from_str_radix(hex, 16).ok();
    }
    if let Some(binary) = normalized
        .strip_prefix("0b")
        .or_else(|| normalized.strip_prefix("0B"))
    {
        return i32::from_str_radix(binary, 2).ok();
    }
    if let Some(octal) = normalized
        .strip_prefix("0o")
        .or_else(|| normalized.strip_prefix("0O"))
    {
        return i32::from_str_radix(octal, 8).ok();
    }
    normalized.parse::<i32>().ok()
}

fn parse_f64_literal(text: &str) -> Option<f64> {
    let normalized = text.replace('_', "");
    if normalized.ends_with('n') {
        return None;
    }
    if let Some(hex) = normalized
        .strip_prefix("0x")
        .or_else(|| normalized.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16).ok().map(|value| value as f64);
    }
    if let Some(binary) = normalized
        .strip_prefix("0b")
        .or_else(|| normalized.strip_prefix("0B"))
    {
        return u64::from_str_radix(binary, 2).ok().map(|value| value as f64);
    }
    if let Some(octal) = normalized
        .strip_prefix("0o")
        .or_else(|| normalized.strip_prefix("0O"))
    {
        return u64::from_str_radix(octal, 8).ok().map(|value| value as f64);
    }
    normalized.parse::<f64>().ok()
}

fn is_binding_target_kind(node: &GreenNode) -> bool {
    matches!(
        node.kind(),
        SyntaxNodeKind::BindingIdentifier
            | SyntaxNodeKind::BindingPattern
            | SyntaxNodeKind::ArrayBindingPattern
            | SyntaxNodeKind::ObjectBindingPattern
            | SyntaxNodeKind::BindingElement
            | SyntaxNodeKind::BindingProperty
            | SyntaxNodeKind::RestBindingElement
    )
}
