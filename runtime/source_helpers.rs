use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::CStr;
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::mem;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use base64::Engine as _;
use flate2::Compression;
use flate2::read::{DeflateDecoder, GzDecoder};
use flate2::write::{DeflateEncoder, GzEncoder};
use percent_encoding::percent_decode_str;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use url::Url;
use uuid::Uuid;

use super::async_context::{AsyncContextDomain, AsyncResourceKind};
use super::call_dispatch::{
    call_dynamic_value_function, invoke_indirect_call_4, resolve_bootstrap_managed_function,
};
use super::compiler_intrinsics::{
    CompilerIntrinsicLocation,
    CompilerIntrinsicObjectFamily,
    increment_compiler_intrinsic_descriptor_versions,
    increment_compiler_intrinsic_prototype_versions, lir_allocate,
    store_compiler_intrinsic_field,
    snapshot_compiler_intrinsic_object,
};
use super::gc::handle_scope::{FALSE_VALUE, RuntimeThreadState, TRUE_VALUE, Value, is_heap_reference};
use super::gc::tracing_descriptor::{FieldStorageKind, NULL_VALUE, UNDEFINED_VALUE};
use super::gc::write_barrier::WriteBarrierSet;
use super::host_fs::{HostFsRuntime, HostFsTask};
use super::host_net::{HostHttpRequest, HostHttpResponse, HostNetRuntime, HostNetTask};
use super::node_builtins::{
    NodeBuiltinDynamicValue, NodeBuiltinFunction, NodeBuiltinModuleDescriptor,
    NodeBuiltinValueDescriptor, ResolvedNodeModule, ResolvedNodeModuleKind, SourceModuleBinding,
    resolve_node_module_specifier,
};
use super::vthread::{ShutdownRequest, VThread, VThreadError, VThreadGcTaskRoots, VThreadTask};

pub const SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE: u32 = 4001;
pub const SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY: u32 = 4002;
pub const SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES: u32 = 4003;
pub const SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY: u32 = 4004;
pub const SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY: u32 = 4005;
pub const SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY: u32 = 4006;
pub const SOURCE_RUNTIME_HELPER_CONSOLE_LOG: u32 = 4008;
pub const SOURCE_RUNTIME_HELPER_ARRAY_LENGTH: u32 = 4012;
pub const SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH: u32 = 4013;
pub const SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT: u32 = 4014;
pub const SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT: u32 = 4015;
pub const SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT: u32 = 4016;
pub const SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT: u32 = 4017;
pub const SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE: u32 = 4018;
pub const SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY: u32 = 4019;
pub const SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT: u32 = 4020;
pub const SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE: u32 = 4021;
pub const SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE: u32 = 4022;
pub const SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR: u32 = 4023;
pub const SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR: u32 = 4024;
pub const SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS: u32 = 4025;
pub const SOURCE_RUNTIME_HELPER_REFLECT_GET: u32 = 4026;
pub const SOURCE_RUNTIME_HELPER_REFLECT_SET: u32 = 4027;
pub const SOURCE_RUNTIME_HELPER_REFLECT_HAS: u32 = 4028;
pub const SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT: u32 = 4029;
pub const SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE: u32 = 4030;
pub const SOURCE_RUNTIME_HELPER_CREATE_CLASS: u32 = 4031;
pub const SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS: u32 = 4032;
pub const SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE: u32 = 4033;
pub const SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL: u32 = 4034;
pub const SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL: u32 = 4035;
pub const SOURCE_RUNTIME_HELPER_CREATE_VTHREAD: u32 = 4036;
pub const SOURCE_RUNTIME_HELPER_ARRAY_PUSH: u32 = 4037;
pub const SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT_KIND: u32 = 4038;
pub const SOURCE_RUNTIME_HELPER_PROMISE_ALL: u32 = 4039;
pub const SOURCE_RUNTIME_HELPER_AWAIT_VALUE: u32 = 4040;
pub const SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC: u32 = 4042;
pub const SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC: u32 = 4043;
pub const SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL: u32 = 4044;
pub const SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT: u32 = 4045;
pub const SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME: u32 = 4046;
pub const SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY: u32 = 4047;
pub const SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER: u32 = 4048;
pub const SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY: u32 = 4049;
pub const SOURCE_RUNTIME_HELPER_DIRECT_EVAL: u32 = 4050;
pub const SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR: u32 = 4051;
pub const SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0: u32 = 4052;
pub const SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2: u32 = 4053;
pub const SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3: u32 = 4054;
pub const SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4: u32 = 4055;
pub const SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY: u32 = 4056;
pub const SOURCE_RUNTIME_HELPER_STRING_EQUAL: u32 = 4057;
pub const SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL: u32 = 4058;
pub const SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL: u32 = 4059;
pub const SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL: u32 = 4060;
pub const SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL: u32 = 4061;
pub const SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL: u32 = 4062;
pub const SOURCE_RUNTIME_HELPER_STRING_CONCAT: u32 = 4063;
pub const SOURCE_RUNTIME_HELPER_STRING_CHAR_AT: u32 = 4064;
pub const SOURCE_RUNTIME_HELPER_STRING_SLICE: u32 = 4065;
pub const SOURCE_RUNTIME_HELPER_STRING_SUBSTRING: u32 = 4066;
pub const SOURCE_RUNTIME_HELPER_STRING_INCLUDES: u32 = 4067;
pub const SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH: u32 = 4068;
pub const SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH: u32 = 4069;
pub const SOURCE_RUNTIME_HELPER_STRING_INDEX_OF: u32 = 4070;
pub const SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE: u32 = 4071;
pub const SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE: u32 = 4072;
pub const SOURCE_RUNTIME_HELPER_STRING_TRIM: u32 = 4073;
pub const SOURCE_RUNTIME_HELPER_ARRAY_POP: u32 = 4074;
pub const SOURCE_RUNTIME_HELPER_ARRAY_JOIN: u32 = 4075;
pub const SOURCE_RUNTIME_HELPER_ARRAY_SLICE: u32 = 4076;
pub const SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES: u32 = 4077;
pub const SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF: u32 = 4078;
pub const SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY: u32 = 4079;
pub const SOURCE_RUNTIME_HELPER_DYNAMIC_ADD: u32 = 4080;
pub const SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW: u32 = 4081;
pub const SOURCE_RUNTIME_HELPER_DATA_VIEW_GET: u32 = 4082;
pub const SOURCE_RUNTIME_HELPER_DATA_VIEW_SET: u32 = 4083;
pub const SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32: u32 = 4084;
pub const SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE: u32 = 4085;
pub const SOURCE_RUNTIME_HELPER_NUMBER_ADD: u32 = 4086;
pub const SOURCE_RUNTIME_HELPER_NUMBER_SUB: u32 = 4087;
pub const SOURCE_RUNTIME_HELPER_NUMBER_MUL: u32 = 4088;
pub const SOURCE_RUNTIME_HELPER_NUMBER_DIV: u32 = 4089;
pub const SOURCE_RUNTIME_HELPER_NUMBER_REM: u32 = 4090;
pub const SOURCE_RUNTIME_HELPER_NUMBER_EQ: u32 = 4091;
pub const SOURCE_RUNTIME_HELPER_NUMBER_NE: u32 = 4092;
pub const SOURCE_RUNTIME_HELPER_NUMBER_LT: u32 = 4093;
pub const SOURCE_RUNTIME_HELPER_NUMBER_LE: u32 = 4094;
pub const SOURCE_RUNTIME_HELPER_NUMBER_GT: u32 = 4095;
pub const SOURCE_RUNTIME_HELPER_NUMBER_GE: u32 = 4096;
pub const SOURCE_RUNTIME_HELPER_NUMBER_NEGATE: u32 = 4097;
pub const SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY: u32 = 4098;
pub const SOURCE_RUNTIME_HELPER_NUMERIC_LT: u32 = 4099;
pub const SOURCE_RUNTIME_HELPER_NUMERIC_LE: u32 = 4100;
pub const SOURCE_RUNTIME_HELPER_NUMERIC_GT: u32 = 4101;
pub const SOURCE_RUNTIME_HELPER_NUMERIC_GE: u32 = 4102;
pub const SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY: u32 = 4103;
pub const SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH: u32 = 4104;
pub const SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH: u32 = 4105;
pub const SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH: u32 = 4106;
pub const SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT: u32 = 4107;
pub const SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT: u32 = 4108;
pub const SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT: u32 = 4109;
pub const SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT: u32 = 4110;
pub const SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT: u32 = 4111;
pub const SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT: u32 = 4112;
pub const SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH: u32 = 4113;
pub const SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH: u32 = 4114;
pub const SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH: u32 = 4115;
const SOURCE_NAMED_PROPERTY_ID_BASE: u32 = 1 << 30;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32: u32 = 0;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL: u32 = 1;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE: u32 = 2;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN: u32 = 3;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC: u32 = 4;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64: u32 = 5;
pub const SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64: u32 = SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32;
pub const SOURCE_TYPED_ARRAY_KIND_INT8: u32 = 0;
pub const SOURCE_TYPED_ARRAY_KIND_UINT8: u32 = 1;
pub const SOURCE_TYPED_ARRAY_KIND_UINT8_CLAMPED: u32 = 2;
pub const SOURCE_TYPED_ARRAY_KIND_INT16: u32 = 3;
pub const SOURCE_TYPED_ARRAY_KIND_UINT16: u32 = 4;
pub const SOURCE_TYPED_ARRAY_KIND_INT32: u32 = 5;
pub const SOURCE_TYPED_ARRAY_KIND_UINT32: u32 = 6;
pub const SOURCE_TYPED_ARRAY_KIND_FLOAT32: u32 = 7;
pub const SOURCE_TYPED_ARRAY_KIND_FLOAT64: u32 = 8;
pub const SOURCE_TYPED_ARRAY_KIND_BIGINT64: u32 = 9;
pub const SOURCE_TYPED_ARRAY_KIND_BIGUINT64: u32 = 10;
const SOURCE_ARRAY_POLICY_NUMBER: u32 = 1;
const SOURCE_ARRAY_POLICY_STRING: u32 = 2;
const SOURCE_ARRAY_POLICY_EXACT_OBJECT: u32 = 3;
const SOURCE_ARRAY_POLICY_BOOLEAN: u32 = 4;
pub type SourceGetterCallback = extern "C" fn(*mut c_void, Value) -> Value;
pub type SourceSetterCallback = extern "C" fn(*mut c_void, Value, Value) -> Value;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourcePropertyKind {
    Data,
    Accessor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourcePropertyDescriptorUpdateKind {
    Generic,
    Data,
    Accessor,
}

#[derive(Clone, Copy, Debug)]
struct SourcePropertyDescriptor {
    kind: SourcePropertyKind,
    value: Value,
    getter: Option<SourceGetterCallback>,
    setter: Option<SourceSetterCallback>,
    writable: bool,
    enumerable: bool,
    configurable: bool,
}

impl SourcePropertyDescriptor {
    fn data(value: Value, writable: bool, enumerable: bool, configurable: bool) -> Self {
        Self {
            kind: SourcePropertyKind::Data,
            value,
            getter: None,
            setter: None,
            writable,
            enumerable,
            configurable,
        }
    }

    fn accessor(
        getter: Option<SourceGetterCallback>,
        setter: Option<SourceSetterCallback>,
        enumerable: bool,
        configurable: bool,
    ) -> Self {
        Self {
            kind: SourcePropertyKind::Accessor,
            value: UNDEFINED_VALUE,
            getter,
            setter,
            writable: false,
            enumerable,
            configurable,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SourcePropertyDescriptorUpdate {
    kind: SourcePropertyDescriptorUpdateKind,
    value: Option<Value>,
    getter: Option<Option<SourceGetterCallback>>,
    setter: Option<Option<SourceSetterCallback>>,
    writable: Option<bool>,
    enumerable: Option<bool>,
    configurable: Option<bool>,
}

impl SourcePropertyDescriptorUpdate {
    fn generic(enumerable: Option<bool>, configurable: Option<bool>) -> Self {
        Self {
            kind: SourcePropertyDescriptorUpdateKind::Generic,
            value: None,
            getter: None,
            setter: None,
            writable: None,
            enumerable,
            configurable,
        }
    }

    fn data(
        value: Option<Value>,
        writable: Option<bool>,
        enumerable: Option<bool>,
        configurable: Option<bool>,
    ) -> Self {
        Self {
            kind: SourcePropertyDescriptorUpdateKind::Data,
            value,
            getter: None,
            setter: None,
            writable,
            enumerable,
            configurable,
        }
    }

    fn accessor(
        getter: Option<Option<SourceGetterCallback>>,
        setter: Option<Option<SourceSetterCallback>>,
        enumerable: Option<bool>,
        configurable: Option<bool>,
    ) -> Self {
        Self {
            kind: SourcePropertyDescriptorUpdateKind::Accessor,
            value: None,
            getter,
            setter,
            writable: None,
            enumerable,
            configurable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceTypedArrayElementKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl SourceTypedArrayElementKind {
    fn from_helper_kind(kind: Value) -> Result<Self, String> {
        match u32::try_from(kind)
            .map_err(|_| format!("source typed-array helper received non-u32 kind 0x{kind:x}"))?
        {
            SOURCE_TYPED_ARRAY_KIND_INT8 => Ok(Self::Int8),
            SOURCE_TYPED_ARRAY_KIND_UINT8 => Ok(Self::Uint8),
            SOURCE_TYPED_ARRAY_KIND_UINT8_CLAMPED => Ok(Self::Uint8Clamped),
            SOURCE_TYPED_ARRAY_KIND_INT16 => Ok(Self::Int16),
            SOURCE_TYPED_ARRAY_KIND_UINT16 => Ok(Self::Uint16),
            SOURCE_TYPED_ARRAY_KIND_INT32 => Ok(Self::Int32),
            SOURCE_TYPED_ARRAY_KIND_UINT32 => Ok(Self::Uint32),
            SOURCE_TYPED_ARRAY_KIND_FLOAT32 => Ok(Self::Float32),
            SOURCE_TYPED_ARRAY_KIND_FLOAT64 => Ok(Self::Float64),
            SOURCE_TYPED_ARRAY_KIND_BIGINT64 => Ok(Self::BigInt64),
            SOURCE_TYPED_ARRAY_KIND_BIGUINT64 => Ok(Self::BigUint64),
            other => Err(format!(
                "source typed-array helper received unsupported kind {}",
                other
            )),
        }
    }

    const fn element_size(self) -> u64 {
        match self {
            Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    fn from_data_view_kind(kind: Value) -> Result<Self, String> {
        let kind = Self::from_helper_kind(kind)?;
        if kind == Self::Uint8Clamped {
            return Err(
                "source DataView helper does not support Uint8Clamped accessors".to_string(),
            );
        }
        Ok(kind)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceArrayBufferState {
    bytes: Vec<u8>,
    flags: u32,
    store_epoch: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceTypedArrayViewState {
    buffer: Value,
    byte_offset: u64,
    byte_length: u64,
    element_length: u32,
    element_kind: SourceTypedArrayElementKind,
    observed_epoch: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceDataViewState {
    buffer: Value,
    byte_offset: u64,
    byte_length: u64,
}

#[derive(Default)]
struct SourceHelperObjectState {
    array_length: Option<u32>,
    array_elements: BTreeMap<u32, Value>,
    array_element_kinds: BTreeMap<u32, u32>,
    array_policy: Option<SourceSpecializedArrayPolicy>,
    specialized_array: Option<SourceSpecializedArrayStorage>,
    prototype: Option<Value>,
    properties: BTreeMap<Value, SourcePropertyDescriptor>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SourcePackedBooleanArray {
    bytes: Vec<u8>,
    len: usize,
}

#[derive(Clone, Debug, PartialEq)]
enum SourceSpecializedArrayStorage {
    Number(Vec<f64>),
    String(Vec<Value>),
    Boolean(SourcePackedBooleanArray),
    ExactObject { debug_name: String, values: Vec<Value> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceSpecializedArrayPolicy {
    Number,
    String,
    Boolean,
    ExactObject(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceTypedArrayHelperLane {
    Number,
    String,
    Boolean,
}

#[derive(Clone, Copy, Debug)]
enum SourceNormalizedArrayElement {
    Number(f64),
    Boolean(bool),
    Handle(Value),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceValueDescriptor {
    kind: u32,
    value: Value,
}

impl SourceValueDescriptor {
    const fn dynamic(value: Value) -> Self {
        Self {
            kind: SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC,
            value,
        }
    }
}

enum SourceAsyncHandleState {
    PendingTask(SourceTaskAsyncState),
    PendingReadFile(SourceReadFileAsyncState),
    PendingHttpRequest(SourceHttpRequestAsyncState),
    PendingAll(SourceAllAsyncState),
    PendingCompiledPromise(SourceCompiledPromiseState),
    Settled(Value),
    Rejected(Value),
}

#[derive(Clone)]
struct SourceAsyncDependent {
    activation: Value,
    owner: VThread,
    inner_function_id: u32,
    resume_point: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceAsyncCallbackKind {
    NodeErrorFirst,
}

#[derive(Clone)]
struct SourceAsyncCallbackDependent {
    callback: Value,
    owner: VThread,
    kind: SourceAsyncCallbackKind,
}

struct SourceTaskAsyncState {
    task: Option<VThreadTask<Value>>,
    in_progress: bool,
    driver_started: bool,
    dependents: Vec<SourceAsyncDependent>,
    callbacks: Vec<SourceAsyncCallbackDependent>,
}

struct SourceReadFileAsyncState {
    task: Option<HostFsTask<Vec<u8>>>,
    in_progress: bool,
    driver_started: bool,
    dependents: Vec<SourceAsyncDependent>,
    callbacks: Vec<SourceAsyncCallbackDependent>,
}

struct SourceHttpRequestAsyncState {
    task: Option<HostNetTask<HostHttpResponse>>,
    in_progress: bool,
    driver_started: bool,
    dependents: Vec<SourceAsyncDependent>,
    callbacks: Vec<SourceAsyncCallbackDependent>,
}

struct SourceAllAsyncState {
    handles: Vec<Value>,
    in_progress: bool,
    driver_started: bool,
    dependents: Vec<SourceAsyncDependent>,
    callbacks: Vec<SourceAsyncCallbackDependent>,
}

struct SourceCompiledPromiseState {
    activation: Value,
    owner: VThread,
    inner_function_id: u32,
    dependents: Vec<SourceAsyncDependent>,
    callbacks: Vec<SourceAsyncCallbackDependent>,
}

struct SourceAsyncHandleEntry {
    state: Mutex<SourceAsyncHandleState>,
    ready: Condvar,
}

impl SourceAsyncHandleEntry {
    fn new(state: SourceAsyncHandleState) -> Self {
        Self {
            state: Mutex::new(state),
            ready: Condvar::new(),
        }
    }
}

#[derive(Default)]
struct SourceHelperRegistry {
    string_literals: BTreeMap<u32, String>,
    string_literal_ids: BTreeMap<String, u32>,
    string_values: BTreeMap<Value, String>,
    class_prototypes: BTreeMap<Value, Value>,
    globals: BTreeMap<u32, Value>,
    next_handle: u64,
    console_output: Vec<String>,
    objects: BTreeMap<Value, SourceHelperObjectState>,
    array_buffers: BTreeMap<Value, SourceArrayBufferState>,
    typed_arrays: BTreeMap<Value, SourceTypedArrayViewState>,
    data_views: BTreeMap<Value, SourceDataViewState>,
    getter_callbacks: BTreeSet<Value>,
    setter_callbacks: BTreeSet<Value>,
    module_namespaces: BTreeMap<String, Value>,
    module_named_exports: BTreeMap<(String, String), Value>,
    require_global: Option<Value>,
    process_env_object: Option<Value>,
    source_entry_path: Option<PathBuf>,
    host_fs_owner: Option<VThread>,
    vthreads: BTreeMap<Value, VThread>,
    async_values: BTreeMap<Value, Arc<SourceAsyncHandleEntry>>,
}

thread_local! {
    static CURRENT_SOURCE_VTHREAD: RefCell<Option<VThread>> = RefCell::new(None);
}

fn registry() -> &'static Mutex<SourceHelperRegistry> {
    static REGISTRY: OnceLock<Mutex<SourceHelperRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(SourceHelperRegistry::default()))
}

fn with_registry<T>(f: impl FnOnce(&mut SourceHelperRegistry) -> T) -> T {
    let mut guard = registry()
        .lock()
        .expect("source helper registry lock should not be poisoned");
    f(&mut guard)
}

pub fn reset_source_helper_state() {
    let vthreads = with_registry(|registry| {
        let mut vthreads = registry.vthreads.values().cloned().collect::<Vec<_>>();
        if let Some(owner) = registry.host_fs_owner.clone() {
            vthreads.push(owner);
        }
        vthreads
    });
    for vthread in vthreads {
        vthread
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source helper state reset"))
            .wait();
    }
    with_registry(|registry| {
        registry.string_literals.clear();
        registry.string_literal_ids.clear();
        registry.string_values.clear();
        registry.class_prototypes.clear();
        registry.globals.clear();
        registry.next_handle = 1;
        registry.console_output.clear();
        registry.objects.clear();
        registry.array_buffers.clear();
        registry.typed_arrays.clear();
        registry.data_views.clear();
        registry.getter_callbacks.clear();
        registry.setter_callbacks.clear();
        registry.module_namespaces.clear();
        registry.module_named_exports.clear();
        registry.require_global = None;
        registry.process_env_object = None;
        registry.source_entry_path = None;
        registry.host_fs_owner = None;
        registry.vthreads.clear();
        registry.async_values.clear();
    });
}

fn source_host_fs_runtime() -> &'static HostFsRuntime {
    static RUNTIME: OnceLock<HostFsRuntime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        HostFsRuntime::new().expect("source helper host filesystem runtime should initialize")
    })
}

fn source_host_net_runtime() -> &'static HostNetRuntime {
    static RUNTIME: OnceLock<HostNetRuntime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        HostNetRuntime::new().expect("source helper host network runtime should initialize")
    })
}

fn with_current_source_vthread<T>(vthread: Option<VThread>, f: impl FnOnce() -> T) -> T {
    CURRENT_SOURCE_VTHREAD.with(|slot| {
        let previous = slot.replace(vthread);
        let result = f();
        slot.replace(previous);
        result
    })
}

fn current_source_async_owner() -> VThread {
    CURRENT_SOURCE_VTHREAD
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(source_host_fs_owner)
}

fn source_host_fs_owner() -> VThread {
    with_registry(|registry| registry.host_fs_owner.get_or_insert_with(VThread::new).clone())
}

pub fn set_source_module_loader_entry_path(path: impl Into<PathBuf>) {
    with_registry(|registry| {
        registry.source_entry_path = Some(path.into());
    });
}

pub fn source_module_binding_value(
    specifier: &str,
    binding: &SourceModuleBinding,
) -> Result<Value, String> {
    with_registry(|registry| source_module_binding_value_with_registry(registry, specifier, binding))
}

pub fn source_require_global_value() -> Result<Value, String> {
    with_registry(source_require_global_value_with_registry)
}

pub fn source_process_global_value() -> Result<Value, String> {
    with_registry(source_process_global_value_with_registry)
}

fn source_module_binding_value_with_registry(
    registry: &mut SourceHelperRegistry,
    specifier: &str,
    binding: &SourceModuleBinding,
) -> Result<Value, String> {
    let source_entry_path = registry.source_entry_path.clone().ok_or_else(|| {
        "source module loader cannot resolve modules before the source entry path is registered"
            .to_string()
    })?;
    let resolved = resolve_node_module_specifier(specifier, &source_entry_path)?;
    match binding {
        SourceModuleBinding::Default => {
            source_resolved_module_default_value_with_registry(registry, &resolved)
        }
        SourceModuleBinding::Namespace => {
            source_resolved_module_namespace_value_with_registry(registry, &resolved)
        }
        SourceModuleBinding::Named(export_name) => source_resolved_module_named_export_value_with_registry(
            registry,
            &resolved,
            export_name,
        ),
    }
}

fn source_resolved_module_default_value_with_registry(
    registry: &mut SourceHelperRegistry,
    resolved: &ResolvedNodeModule,
) -> Result<Value, String> {
    match resolved.kind {
        ResolvedNodeModuleKind::JsonFile => source_json_module_value_with_registry(registry, resolved),
        _ => source_resolved_module_namespace_value_with_registry(registry, resolved),
    }
}

fn source_resolved_module_namespace_value_with_registry(
    registry: &mut SourceHelperRegistry,
    resolved: &ResolvedNodeModule,
) -> Result<Value, String> {
    if let Some(namespace) = registry.module_namespaces.get(&resolved.cache_key).copied() {
        return Ok(namespace);
    }

    let namespace = match resolved.kind {
        ResolvedNodeModuleKind::Builtin(descriptor) => {
            source_descriptor_module_namespace_value_with_registry(
                registry,
                &resolved.cache_key,
                descriptor,
                descriptor.exports,
            )?
        }
        ResolvedNodeModuleKind::NativePackage(descriptor) => {
            let namespace = source_descriptor_module_namespace_value_with_registry(
                registry,
                &resolved.cache_key,
                NodeBuiltinModuleDescriptor {
                    canonical_specifier: descriptor.specifier,
                    exports: descriptor.exports,
                },
                descriptor.exports,
            )?;
            if descriptor.run_side_effects_on_load {
                let _ = source_builtin_dotenv_config(std::ptr::null_mut());
            }
            namespace
        }
        ResolvedNodeModuleKind::JsonFile => source_json_module_value_with_registry(registry, resolved)?,
        ResolvedNodeModuleKind::ScriptFile => {
            return Err(format!(
                "module specifier {:?} resolved to {} but external JS/TS module execution is not implemented yet",
                resolved.requested_specifier,
                resolved
                    .resolved_path
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "<unknown path>".to_string())
            ));
        }
    };
    registry
        .module_namespaces
        .insert(resolved.cache_key.clone(), namespace);
    Ok(namespace)
}

fn source_resolved_module_named_export_value_with_registry(
    registry: &mut SourceHelperRegistry,
    resolved: &ResolvedNodeModule,
    export_name: &str,
) -> Result<Value, String> {
    match resolved.kind {
        ResolvedNodeModuleKind::Builtin(descriptor) => {
            source_descriptor_module_named_export_value_with_registry(
                registry,
                &resolved.cache_key,
                descriptor.canonical_specifier,
                descriptor.exports,
                export_name,
            )
        }
        ResolvedNodeModuleKind::NativePackage(descriptor) => {
            source_descriptor_module_named_export_value_with_registry(
                registry,
                &resolved.cache_key,
                descriptor.specifier,
                descriptor.exports,
                export_name,
            )
        }
        ResolvedNodeModuleKind::JsonFile => {
            source_json_named_export_value_with_registry(registry, resolved, export_name)
        }
        ResolvedNodeModuleKind::ScriptFile => Err(format!(
            "module specifier {:?} resolved to {} but external JS/TS module execution is not implemented yet",
            resolved.requested_specifier,
            resolved
                .resolved_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "<unknown path>".to_string())
        )),
    }
}

fn source_descriptor_module_namespace_value_with_registry(
    registry: &mut SourceHelperRegistry,
    cache_key: &str,
    descriptor: NodeBuiltinModuleDescriptor,
    exports: &[super::node_builtins::NodeBuiltinExportDescriptor],
) -> Result<Value, String> {
    if let Some(namespace) = registry.module_namespaces.get(cache_key).copied() {
        return Ok(namespace);
    }

    let namespace = allocate_source_handle(registry);
    ensure_object_state(registry, namespace);
    for export in exports {
        if let Some(key) = source_property_key_for_name(registry, export.export_name) {
            let value = source_descriptor_export_value_with_registry(
                registry,
                cache_key,
                descriptor.canonical_specifier,
                *export,
            )?;
            install_source_builtin_module_export(registry, namespace, key, value);
        }
    }
    Ok(namespace)
}

fn source_descriptor_module_named_export_value_with_registry(
    registry: &mut SourceHelperRegistry,
    cache_key: &str,
    module_label: &str,
    exports: &[super::node_builtins::NodeBuiltinExportDescriptor],
    export_name: &str,
) -> Result<Value, String> {
    let Some(export) = exports.iter().copied().find(|export| export.export_name == export_name) else {
        return Err(format!(
            "module {} does not export `{}`",
            module_label,
            export_name
        ));
    };
    source_descriptor_export_value_with_registry(registry, cache_key, module_label, export)
}

fn source_descriptor_export_value_with_registry(
    registry: &mut SourceHelperRegistry,
    cache_key: &str,
    module_label: &str,
    export: super::node_builtins::NodeBuiltinExportDescriptor,
) -> Result<Value, String> {
    let export_cache_key = (cache_key.to_string(), export.export_name.to_string());
    if let Some(value) = registry.module_named_exports.get(&export_cache_key).copied() {
        return Ok(value);
    }

    let value = source_descriptor_value_with_registry(registry, module_label, export.value)?;
    registry.module_named_exports.insert(export_cache_key, value);
    Ok(value)
}

fn encode_source_builtin_callable(address: usize, label: &str) -> Value {
    u64::try_from(address)
        .unwrap_or_else(|_| panic!("source builtin callable {label} address does not fit u64"))
}

fn node_builtin_function_entry_address(function: NodeBuiltinFunction) -> usize {
    match function {
        NodeBuiltinFunction::FsReadFile => source_builtin_fs_read_file as usize,
        NodeBuiltinFunction::FsReadFileSync => source_builtin_fs_read_file_sync as usize,
        NodeBuiltinFunction::FsWriteFileSync => source_builtin_fs_write_file_sync as usize,
        NodeBuiltinFunction::FsExistsSync => source_builtin_fs_exists_sync as usize,
        NodeBuiltinFunction::FsMkdirSync => source_builtin_fs_mkdir_sync as usize,
        NodeBuiltinFunction::FsReaddirSync => source_builtin_fs_readdir_sync as usize,
        NodeBuiltinFunction::FsUnlinkSync => source_builtin_fs_unlink_sync as usize,
        NodeBuiltinFunction::FsRmSync => source_builtin_fs_rm_sync as usize,
        NodeBuiltinFunction::FsPromisesReadFile => source_builtin_fs_promises_read_file as usize,
        NodeBuiltinFunction::OsPlatform => source_builtin_os_platform as usize,
        NodeBuiltinFunction::OsArch => source_builtin_os_arch as usize,
        NodeBuiltinFunction::OsTmpdir => source_builtin_os_tmpdir as usize,
        NodeBuiltinFunction::OsHomedir => source_builtin_os_homedir as usize,
        NodeBuiltinFunction::OsType => source_builtin_os_type as usize,
        NodeBuiltinFunction::OsRelease => source_builtin_os_release as usize,
        NodeBuiltinFunction::OsHostname => source_builtin_os_hostname as usize,
        NodeBuiltinFunction::OsEndianness => source_builtin_os_endianness as usize,
        NodeBuiltinFunction::HttpGet => source_builtin_http_get as usize,
        NodeBuiltinFunction::HttpRequest => source_builtin_http_request as usize,
        NodeBuiltinFunction::HttpValidateHeaderName => source_builtin_http_validate_header_name as usize,
        NodeBuiltinFunction::HttpValidateHeaderValue => source_builtin_http_validate_header_value as usize,
        NodeBuiltinFunction::PathBasename => source_builtin_path_basename as usize,
        NodeBuiltinFunction::PathDirname => source_builtin_path_dirname as usize,
        NodeBuiltinFunction::PathExtname => source_builtin_path_extname as usize,
        NodeBuiltinFunction::PathJoin => source_builtin_path_join as usize,
        NodeBuiltinFunction::PathResolve => source_builtin_path_resolve as usize,
        NodeBuiltinFunction::PathNormalize => source_builtin_path_normalize as usize,
        NodeBuiltinFunction::PathIsAbsolute => source_builtin_path_is_absolute as usize,
        NodeBuiltinFunction::PathRelative => source_builtin_path_relative as usize,
        NodeBuiltinFunction::QuerystringParse => source_builtin_querystring_parse as usize,
        NodeBuiltinFunction::QuerystringStringify => source_builtin_querystring_stringify as usize,
        NodeBuiltinFunction::QuerystringEscape => source_builtin_querystring_escape as usize,
        NodeBuiltinFunction::QuerystringUnescape => source_builtin_querystring_unescape as usize,
        NodeBuiltinFunction::UrlDomainToAscii => source_builtin_url_domain_to_ascii as usize,
        NodeBuiltinFunction::UrlDomainToUnicode => source_builtin_url_domain_to_unicode as usize,
        NodeBuiltinFunction::UrlFileUrlToPath => source_builtin_url_file_url_to_path as usize,
        NodeBuiltinFunction::UrlPathToFileUrl => source_builtin_url_path_to_file_url as usize,
        NodeBuiltinFunction::UtilInspect => source_builtin_util_inspect as usize,
        NodeBuiltinFunction::AssertOk => source_builtin_assert_ok as usize,
        NodeBuiltinFunction::AssertEqual => source_builtin_assert_equal as usize,
        NodeBuiltinFunction::AssertNotEqual => source_builtin_assert_not_equal as usize,
        NodeBuiltinFunction::AssertStrictEqual => source_builtin_assert_strict_equal as usize,
        NodeBuiltinFunction::AssertNotStrictEqual => source_builtin_assert_not_strict_equal as usize,
        NodeBuiltinFunction::AssertFail => source_builtin_assert_fail as usize,
        NodeBuiltinFunction::ProcessCwd => source_builtin_process_cwd as usize,
        NodeBuiltinFunction::ProcessChdir => source_builtin_process_chdir as usize,
        NodeBuiltinFunction::CryptoRandomUuid => source_builtin_crypto_random_uuid as usize,
        NodeBuiltinFunction::CryptoMd5 => source_builtin_crypto_md5 as usize,
        NodeBuiltinFunction::CryptoSha1 => source_builtin_crypto_sha1 as usize,
        NodeBuiltinFunction::CryptoSha256 => source_builtin_crypto_sha256 as usize,
        NodeBuiltinFunction::CryptoSha512 => source_builtin_crypto_sha512 as usize,
        NodeBuiltinFunction::ZlibGzipSync => source_builtin_zlib_gzip_sync as usize,
        NodeBuiltinFunction::ZlibGunzipSync => source_builtin_zlib_gunzip_sync as usize,
        NodeBuiltinFunction::ZlibDeflateSync => source_builtin_zlib_deflate_sync as usize,
        NodeBuiltinFunction::ZlibInflateSync => source_builtin_zlib_inflate_sync as usize,
        NodeBuiltinFunction::DotenvConfig => source_builtin_dotenv_config as usize,
        NodeBuiltinFunction::DotenvParse => source_builtin_dotenv_parse as usize,
        NodeBuiltinFunction::RequireResolve => source_builtin_require_resolve as usize,
    }
}

fn source_property_key_for_name(registry: &SourceHelperRegistry, name: &str) -> Option<Value> {
    name.parse::<u32>()
        .ok()
        .filter(|value| *value < SOURCE_NAMED_PROPERTY_ID_BASE)
        .map(u64::from)
        .or_else(|| string_literal_id(registry, name))
}

fn ensure_source_property_key_for_name(registry: &mut SourceHelperRegistry, name: &str) -> Value {
    if let Some(key) = source_property_key_for_name(registry, name) {
        return key;
    }

    let next_id = registry
        .string_literals
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .expect("source string literal ids should not overflow u32");
    assert!(
        next_id < SOURCE_NAMED_PROPERTY_ID_BASE,
        "source string literal ids should not overlap named-property helper ids"
    );
    registry.string_literals.insert(next_id, name.to_string());
    registry.string_literal_ids.insert(name.to_string(), next_id);
    u64::from(next_id)
}

fn source_descriptor_value_with_registry(
    registry: &mut SourceHelperRegistry,
    module_label: &str,
    value: NodeBuiltinValueDescriptor,
) -> Result<Value, String> {
    match value {
        NodeBuiltinValueDescriptor::Function(function) => Ok(encode_source_builtin_callable(
            node_builtin_function_entry_address(function),
            module_label,
        )),
        NodeBuiltinValueDescriptor::Module(specifier) => source_module_binding_value_with_registry(
            registry,
            specifier,
            &SourceModuleBinding::Namespace,
        ),
        NodeBuiltinValueDescriptor::String(value) => Ok(create_source_string_value(registry, value)),
        NodeBuiltinValueDescriptor::StringArray(values) => {
            let values = values
                .iter()
                .map(|value| create_source_string_value(registry, *value))
                .collect::<Vec<_>>();
            Ok(create_source_array_from_values(registry, &values))
        }
        NodeBuiltinValueDescriptor::Number(value) => Ok(value),
        NodeBuiltinValueDescriptor::Bool(value) => Ok(u64::from(value)),
        NodeBuiltinValueDescriptor::Object(properties) => {
            let object = allocate_source_handle(registry);
            ensure_object_state(registry, object);
            for property in properties {
                if let Some(key) = source_property_key_for_name(registry, property.name) {
                    let value = source_descriptor_value_with_registry(registry, property.name, property.value)?;
                    install_plain_data_property(registry, object, key, value);
                }
            }
            Ok(object)
        }
        NodeBuiltinValueDescriptor::Dynamic(value) => {
            source_process_dynamic_value_with_registry(registry, value)
        }
    }
}

fn source_process_env_object_value_with_registry(
    registry: &mut SourceHelperRegistry,
) -> Result<Value, String> {
    if let Some(value) = registry.process_env_object {
        return Ok(value);
    }

    let env_object = allocate_source_handle(registry);
    ensure_object_state(registry, env_object);
    for (name, value) in env::vars() {
        let Some(key) = source_property_key_for_name(registry, &name) else {
            continue;
        };
        let value = create_source_string_value(registry, value);
        install_plain_data_property(registry, env_object, key, value);
    }
    registry.process_env_object = Some(env_object);
    Ok(env_object)
}

fn source_process_dynamic_value_with_registry(
    registry: &mut SourceHelperRegistry,
    value: NodeBuiltinDynamicValue,
) -> Result<Value, String> {
    match value {
        NodeBuiltinDynamicValue::ProcessEnv => source_process_env_object_value_with_registry(registry),
        NodeBuiltinDynamicValue::ProcessArgv => {
            let args = std::env::args()
                .map(|arg| create_source_string_value(registry, arg))
                .collect::<Vec<_>>();
            Ok(create_source_array_from_values(registry, &args))
        }
        NodeBuiltinDynamicValue::ProcessPlatform => {
            Ok(create_source_string_value(registry, source_node_platform_name()))
        }
        NodeBuiltinDynamicValue::ProcessArch => {
            Ok(create_source_string_value(registry, source_node_arch_name()))
        }
        NodeBuiltinDynamicValue::ProcessPid => Ok(u64::from(std::process::id())),
        NodeBuiltinDynamicValue::ProcessVersion => Ok(create_source_string_value(registry, "ts4")),
    }
}

fn source_json_module_value_with_registry(
    registry: &mut SourceHelperRegistry,
    resolved: &ResolvedNodeModule,
) -> Result<Value, String> {
    let path = resolved
        .resolved_path
        .as_ref()
        .ok_or_else(|| format!("JSON module {:?} is missing a resolved path", resolved.requested_specifier))?;
    let text = fs::read_to_string(path)
        .map_err(|error| format!("failed to read JSON module {}: {error}", path.display()))?;
    let json = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|error| format!("failed to parse JSON module {}: {error}", path.display()))?;
    source_serde_json_to_value_with_registry(registry, &json)
}

fn source_json_named_export_value_with_registry(
    registry: &mut SourceHelperRegistry,
    resolved: &ResolvedNodeModule,
    export_name: &str,
) -> Result<Value, String> {
    let path = resolved
        .resolved_path
        .as_ref()
        .ok_or_else(|| format!("JSON module {:?} is missing a resolved path", resolved.requested_specifier))?;
    let text = fs::read_to_string(path)
        .map_err(|error| format!("failed to read JSON module {}: {error}", path.display()))?;
    let json = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|error| format!("failed to parse JSON module {}: {error}", path.display()))?;
    let object = json.as_object().ok_or_else(|| {
        format!(
            "JSON module {} does not expose named export `{}` because its root value is not an object",
            path.display(),
            export_name
        )
    })?;
    let value = object.get(export_name).ok_or_else(|| {
        format!(
            "JSON module {} does not export `{}`",
            path.display(),
            export_name
        )
    })?;
    source_serde_json_to_value_with_registry(registry, value)
}

fn source_serde_json_to_value_with_registry(
    registry: &mut SourceHelperRegistry,
    value: &serde_json::Value,
) -> Result<Value, String> {
    match value {
        serde_json::Value::Null => Ok(UNDEFINED_VALUE),
        serde_json::Value::Bool(value) => Ok(u64::from(*value)),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_u64() {
                Ok(value)
            } else if let Some(value) = value.as_i64() {
                Ok(u64::from_ne_bytes(value.to_ne_bytes()))
            } else {
                Err(format!("JSON number {:?} cannot be represented in the source runtime", value))
            }
        }
        serde_json::Value::String(value) => Ok(create_source_string_value(registry, value.clone())),
        serde_json::Value::Array(values) => {
            let mut converted = Vec::with_capacity(values.len());
            for value in values {
                converted.push(source_serde_json_to_value_with_registry(registry, value)?);
            }
            Ok(create_source_array_from_values(registry, &converted))
        }
        serde_json::Value::Object(entries) => {
            let object = allocate_source_handle(registry);
            ensure_object_state(registry, object);
            for (name, value) in entries {
                let Some(key) = source_property_key_for_name(registry, name) else {
                    continue;
                };
                let value = source_serde_json_to_value_with_registry(registry, value)?;
                install_plain_data_property(registry, object, key, value);
            }
            Ok(object)
        }
    }
}

fn source_require_global_value_with_registry(
    registry: &mut SourceHelperRegistry,
) -> Result<Value, String> {
    if let Some(value) = registry.require_global {
        return Ok(value);
    }
    let value = encode_source_builtin_callable(source_builtin_require as usize, "require");
    if let Some(key) = source_property_key_for_name(registry, "resolve") {
        let resolve = encode_source_builtin_callable(
            source_builtin_require_resolve as usize,
            "require.resolve",
        );
        install_plain_data_property(registry, value, key, resolve);
    }
    registry.require_global = Some(value);
    Ok(value)
}

fn source_process_global_value_with_registry(
    registry: &mut SourceHelperRegistry,
) -> Result<Value, String> {
    source_module_binding_value_with_registry(
        registry,
        "process",
        &SourceModuleBinding::Namespace,
    )
}

fn install_source_builtin_module_export(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    key: Value,
    value: Value,
) {
    ensure_object_state(registry, receiver)
        .properties
        .insert(key, SourcePropertyDescriptor::data(value, false, true, false));
}

fn source_builtin_path_argument(
    registry: &SourceHelperRegistry,
    value: Value,
    context: &str,
) -> Result<PathBuf, String> {
    source_value_text_argument(registry, value, context).map(PathBuf::from)
}

fn source_builtin_utf8_encoding(
    registry: &SourceHelperRegistry,
    encoding: Value,
    context: &str,
) -> Result<(), String> {
    let encoding = source_value_text_argument(registry, encoding, context)?;
    let normalized_encoding = encoding.trim().to_ascii_lowercase();
    if normalized_encoding != "utf-8" && normalized_encoding != "utf8" {
        return Err(format!(
            "{context} currently supports only UTF-8 text, got {:?}",
            encoding
        ));
    }
    Ok(())
}

fn source_builtin_callback_argument(callback: Value, context: &str) -> Result<Value, String> {
    if callback == UNDEFINED_VALUE || callback == NULL_VALUE {
        return Err(format!("{context} requires a callback function"));
    }
    usize::try_from(callback)
        .map(|_| callback)
        .map_err(|_| format!("{context} callback 0x{callback:x} does not fit usize on this host"))
}

fn submit_source_fs_read_file_async(path: Value, encoding: Value, label: &str) -> Value {
    let path = with_registry(|registry| source_builtin_path_argument(registry, path, label))
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        source_builtin_utf8_encoding(registry, encoding, &format!("{label} encoding"))
    })
    .unwrap_or_else(|message| panic!("{message}"));

    let owner = current_source_async_owner();
    let task = source_host_fs_runtime()
        .read_file(&owner, path.clone())
        .unwrap_or_else(|error| panic!("{label} failed to submit {:?}: {error}", path));
    with_registry(|registry| {
        register_async_handle(
            registry,
            SourceAsyncHandleState::PendingReadFile(SourceReadFileAsyncState {
                task: Some(task),
                in_progress: false,
                driver_started: false,
                dependents: Vec::new(),
                callbacks: Vec::new(),
            }),
        )
    })
}

fn source_builtin_http_body_argument(
    registry: &SourceHelperRegistry,
    body: Value,
    context: &str,
) -> Result<Vec<u8>, String> {
    if body == UNDEFINED_VALUE || body == NULL_VALUE {
        return Ok(Vec::new());
    }
    source_string_value_text(registry, body, context).map(|text| text.into_bytes())
}

fn create_source_http_response_value(
    registry: &mut SourceHelperRegistry,
    response: HostHttpResponse,
) -> Result<Value, String> {
    let body = String::from_utf8(response.body)
        .map_err(|error| format!("source HTTP response body is not valid UTF-8: {error}"))?;
    let response_value = allocate_source_handle(registry);
    ensure_object_state(registry, response_value);

    let header_pairs = response
        .headers
        .into_iter()
        .map(|(name, value)| {
            let pair = [
                create_source_string_value(registry, name),
                create_source_string_value(registry, value),
            ];
            create_source_array_from_values(registry, &pair)
        })
        .collect::<Vec<_>>();
    let headers = create_source_array_from_values(registry, &header_pairs);
    let url = create_source_string_value(registry, response.url);
    let status_message = create_source_string_value(registry, response.status_text);
    let body = create_source_string_value(registry, body);
    let status_code_key = ensure_source_property_key_for_name(registry, "statusCode");
    let status_message_key = ensure_source_property_key_for_name(registry, "statusMessage");
    let url_key = ensure_source_property_key_for_name(registry, "url");
    let ok_key = ensure_source_property_key_for_name(registry, "ok");
    let body_key = ensure_source_property_key_for_name(registry, "body");
    let headers_key = ensure_source_property_key_for_name(registry, "headers");

    install_plain_data_property(
        registry,
        response_value,
        status_code_key,
        u64::from(response.status_code),
    );
    install_plain_data_property(
        registry,
        response_value,
        status_message_key,
        status_message,
    );
    install_plain_data_property(
        registry,
        response_value,
        url_key,
        url,
    );
    install_plain_data_property(
        registry,
        response_value,
        ok_key,
        u64::from((200..=299).contains(&response.status_code)),
    );
    install_plain_data_property(
        registry,
        response_value,
        body_key,
        body,
    );
    install_plain_data_property(
        registry,
        response_value,
        headers_key,
        headers,
    );
    Ok(response_value)
}

fn submit_source_http_request_async(
    method: impl Into<String>,
    url: Value,
    body: Value,
    label: &str,
) -> Value {
    let method = method.into();
    let url_text = with_registry(|registry| source_string_value_text(registry, url, &format!("{label} url")))
        .unwrap_or_else(|message| panic!("{message}"));
    let body = with_registry(|registry| {
        source_builtin_http_body_argument(registry, body, &format!("{label} body"))
    })
    .unwrap_or_else(|message| panic!("{message}"));

    let request = HostHttpRequest::new(method, url_text.clone())
        .unwrap_or_else(|error| panic!("{label} failed to construct request for {:?}: {error}", url_text));
    let request = if body.is_empty() {
        request
    } else {
        request.with_body(body)
    };
    let owner = current_source_async_owner();
    let task = source_host_net_runtime()
        .http_request(&owner, request)
        .unwrap_or_else(|error| panic!("{label} failed to submit {:?}: {error}", url_text));
    with_registry(|registry| {
        register_async_handle(
            registry,
            SourceAsyncHandleState::PendingHttpRequest(SourceHttpRequestAsyncState {
                task: Some(task),
                in_progress: false,
                driver_started: false,
                dependents: Vec::new(),
                callbacks: Vec::new(),
            }),
        )
    })
}

fn source_node_platform_name() -> &'static str {
    match env::consts::OS {
        "macos" | "ios" => "darwin",
        "windows" => "win32",
        "linux" => "linux",
        "android" => "android",
        "freebsd" => "freebsd",
        "openbsd" => "openbsd",
        "netbsd" => "netbsd",
        "solaris" | "illumos" => "sunos",
        "aix" => "aix",
        other => other,
    }
}

fn source_node_arch_name() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" | "i386" | "i586" | "i686" => "ia32",
        arch if arch.starts_with("arm") => "arm",
        "powerpc64" => "ppc64",
        "powerpc" => "ppc",
        "s390x" => "s390x",
        "riscv64" => "riscv64",
        other => other,
    }
}

fn is_http_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                | b'_' | b'`' | b'|' | b'~'
        )
}

fn header_value_contains_invalid_bytes(value: &str) -> bool {
    value.bytes().any(|byte| byte == b'\r' || byte == b'\n' || byte == 0x7f || (byte < 0x20 && byte != b'\t'))
}

fn allocate_source_handle(registry: &mut SourceHelperRegistry) -> Value {
    let id = registry.next_handle;
    registry.next_handle = registry
        .next_handle
        .checked_add(1)
        .expect("source helper handles should not overflow u64");
    (id << 3) | 0x4
}

const SOURCE_RUNTIME_INITIAL_HANDLE_CAPACITY: u32 = 32;

fn source_runtime_barriers() -> &'static Arc<WriteBarrierSet> {
    static BARRIERS: OnceLock<Arc<WriteBarrierSet>> = OnceLock::new();
    BARRIERS.get_or_init(|| Arc::new(WriteBarrierSet::default()))
}

fn next_source_runtime_mutator_id() -> u32 {
    static NEXT_MUTATOR_ID: AtomicU32 = AtomicU32::new(1);
    NEXT_MUTATOR_ID.fetch_add(1, Ordering::Relaxed)
}

struct SourceRuntimeMutatorRegistration {
    barriers: Arc<WriteBarrierSet>,
    mutator_id: u32,
}

impl Drop for SourceRuntimeMutatorRegistration {
    fn drop(&mut self) {
        let _ = self.barriers.unregister_mutator(self.mutator_id);
    }
}

fn with_source_runtime_thread<T>(
    thread_name: &str,
    f: impl FnOnce(*mut c_void) -> T,
) -> Result<T, String> {
    let barriers = source_runtime_barriers().clone();
    let mut thread = Box::new(RuntimeThreadState::new_managed(
        thread_name,
        0,
        SOURCE_RUNTIME_INITIAL_HANDLE_CAPACITY,
    ));
    let mutator_id = next_source_runtime_mutator_id();
    thread
        .install_generated_safepoint_context(mutator_id, barriers.clone())
        .map_err(|error| format!("failed to install source runtime GC context: {error}"))?;
    let _registration = SourceRuntimeMutatorRegistration {
        barriers,
        mutator_id,
    };
    let thread_state = (&mut *thread as *mut RuntimeThreadState).cast::<c_void>();
    Ok(f(thread_state))
}

pub fn register_source_getter_callback(callback: SourceGetterCallback) -> Result<Value, String> {
    let handle =
        u64::try_from(callback as usize).expect("getter callback address should fit within u64");
    if handle == 0 || handle == UNDEFINED_VALUE {
        return Err(format!(
            "source getter callback handle 0x{handle:x} is not a valid callable handle"
        ));
    }
    with_registry(|registry| {
        registry.getter_callbacks.insert(handle);
    });
    Ok(handle)
}

pub fn register_source_setter_callback(callback: SourceSetterCallback) -> Result<Value, String> {
    let handle =
        u64::try_from(callback as usize).expect("setter callback address should fit within u64");
    if handle == 0 || handle == UNDEFINED_VALUE {
        return Err(format!(
            "source setter callback handle 0x{handle:x} is not a valid callable handle"
        ));
    }
    with_registry(|registry| {
        registry.setter_callbacks.insert(handle);
    });
    Ok(handle)
}

pub fn register_source_string_literal(id: u32, literal: impl Into<String>) -> Result<(), String> {
    let literal = literal.into();
    with_registry(|registry| match registry.string_literals.get(&id) {
        Some(existing) if existing == &literal => Ok(()),
        Some(existing) => Err(format!(
            "source string literal id {} is already registered to {:?}, cannot replace it with {:?}",
            id, existing, literal
        )),
        None if registry.string_literal_ids.contains_key(&literal) => Err(format!(
            "source string literal {:?} is already registered under a different id",
            literal
        )),
        None => {
            registry.string_literals.insert(id, literal);
            registry
                .string_literal_ids
                .insert(registry.string_literals[&id].clone(), id);
            Ok(())
        }
    })
}

pub fn take_source_console_output() -> Vec<String> {
    with_registry(|registry| std::mem::take(&mut registry.console_output))
}

pub extern "C" fn source_console_log(
    _thread_state: *mut c_void,
    helper_id: u32,
    kind: u64,
    value: u64,
) -> u64 {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSOLE_LOG,
        "source console.log helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| source_console_log_emit_with_registry(registry, &[(kind, value)]))
}

fn source_console_log_emit_with_registry(
    registry: &mut SourceHelperRegistry,
    arguments: &[(u64, Value)],
) -> Value {
    let rendered = arguments
        .iter()
        .map(|(kind, value)| source_console_log_render_argument_with_registry(registry, *kind, *value))
        .collect::<Vec<_>>()
        .join(" ");
    registry.console_output.push(rendered.clone());
    println!("{rendered}");
    0
}

fn source_console_log_render_argument_with_registry(
    registry: &SourceHelperRegistry,
    kind: u64,
    value: Value,
) -> String {
    match kind as u32 {
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32 => i64::from_ne_bytes(value.to_ne_bytes()).to_string(),
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64 => {
            format_source_number(source_number_value_to_f64(value))
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL => registry
            .string_literals
            .get(&(value as u32))
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "source console.log helper referenced unknown string literal id {}",
                    value as u32
                )
            }),
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE => source_string_value_text(
            registry,
            value,
            "source console.log string argument",
        )
        .unwrap_or_else(|message| panic!("{message}")),
        SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN => {
            if value == 0 {
                "false".to_string()
            } else {
                "true".to_string()
            }
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => {
            source_console_log_dynamic_value_text_with_registry(registry, value)
        }
        other => panic!(
            "source console.log helper received unsupported argument kind {}",
            other
        ),
    }
}

fn source_console_log_dynamic_value_text_with_registry(
    registry: &SourceHelperRegistry,
    value: Value,
) -> String {
    if value == UNDEFINED_VALUE {
        return "undefined".to_string();
    }
    if value == NULL_VALUE {
        return "null".to_string();
    }
    if value == TRUE_VALUE {
        return "true".to_string();
    }
    if value == FALSE_VALUE {
        return "false".to_string();
    }
    if let Some(text) = registry.string_values.get(&value) {
        return text.clone();
    }
    if source_value_looks_like_f64_payload(value) {
        return format_source_number(source_dynamic_value_to_f64(value));
    }
    if is_heap_reference(value) {
        return source_render_value_text(registry, value, 0);
    }
    i64::from_ne_bytes(value.to_ne_bytes()).to_string()
}

fn source_debug_quote_string(text: &str) -> String {
    format!("{text:?}")
}

fn source_render_property_descriptor_text(
    registry: &SourceHelperRegistry,
    descriptor: &SourcePropertyDescriptor,
    depth: usize,
) -> String {
    match descriptor.kind {
        SourcePropertyKind::Data => source_render_value_text(registry, descriptor.value, depth),
        SourcePropertyKind::Accessor => match (descriptor.getter.is_some(), descriptor.setter.is_some()) {
            (true, true) => "[Getter/Setter]".to_string(),
            (true, false) => "[Getter]".to_string(),
            (false, true) => "[Setter]".to_string(),
            (false, false) => "[Accessor]".to_string(),
        },
    }
}

fn source_render_compiler_intrinsic_field_text(
    registry: &SourceHelperRegistry,
    storage_kind: FieldStorageKind,
    value: Value,
    depth: usize,
) -> String {
    match storage_kind {
        FieldStorageKind::TaggedValue => source_render_value_text(registry, value, depth),
        FieldStorageKind::HeapObjectPointer => {
            if value == 0 {
                "null".to_string()
            } else {
                source_render_value_text(registry, value, depth)
            }
        }
        FieldStorageKind::RawPointer => format!("0x{value:x}"),
        FieldStorageKind::InlineU32 => u32::try_from(value).unwrap_or(value as u32).to_string(),
        FieldStorageKind::InlineI32 => i32::from_ne_bytes((value as u32).to_ne_bytes()).to_string(),
        FieldStorageKind::InlineU64 => value.to_string(),
        FieldStorageKind::InlineI64 => i64::from_ne_bytes(value.to_ne_bytes()).to_string(),
        FieldStorageKind::InlineF64 => format_source_number(source_number_value_to_f64(value)),
    }
}

fn source_render_compiler_intrinsic_object_text(
    registry: &SourceHelperRegistry,
    receiver: Value,
    depth: usize,
) -> Option<String> {
    let snapshot = snapshot_compiler_intrinsic_object(receiver)?;
    let debug_name = snapshot
        .layout
        .as_ref()
        .map(|layout| layout.debug_name.clone())
        .unwrap_or_else(|| match snapshot.family {
            CompilerIntrinsicObjectFamily::Object => "Object".to_string(),
            CompilerIntrinsicObjectFamily::Array => "Array".to_string(),
            CompilerIntrinsicObjectFamily::Environment => "Environment".to_string(),
            CompilerIntrinsicObjectFamily::Callable => "Function".to_string(),
            CompilerIntrinsicObjectFamily::GeneratorObject => "Generator".to_string(),
            CompilerIntrinsicObjectFamily::Promise => "Promise".to_string(),
            CompilerIntrinsicObjectFamily::AsyncActivation => "AsyncActivation".to_string(),
        });
    let mut rendered = Vec::new();
    let mut rendered_names = BTreeSet::new();

    if let Some(layout) = snapshot.layout.as_ref() {
        for field in &layout.fields {
            let Some(field_value) = snapshot
                .locations
                .get(&CompilerIntrinsicLocation::Field(field.field_id))
                .copied()
            else {
                continue;
            };
            rendered_names.insert(field.name.clone());
            rendered.push(format!(
                "{}: {}",
                field.name,
                source_render_compiler_intrinsic_field_text(
                    registry,
                    field.storage_kind,
                    field_value,
                    depth + 1,
                )
            ));
        }
    }

    if let Some(object) = registry.objects.get(&receiver) {
        for (key, descriptor) in &object.properties {
            let key_text = registry
                .string_literals
                .get(&(*key as u32))
                .cloned()
                .unwrap_or_else(|| key.to_string());
            if !rendered_names.insert(key_text.clone()) {
                continue;
            }
            rendered.push(format!(
                "{}: {}",
                key_text,
                source_render_property_descriptor_text(registry, descriptor, depth + 1)
            ));
        }
    }

    if rendered.is_empty() {
        Some(format!("{} {{}}", debug_name))
    } else {
        Some(format!("{} {{ {} }}", debug_name, rendered.join(", ")))
    }
}

fn source_string_concat_operand_text(
    registry: &SourceHelperRegistry,
    kind: u64,
    value: Value,
) -> Result<String, String> {
    match kind as u32 {
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32 => {
            Ok(i64::from_ne_bytes(value.to_ne_bytes()).to_string())
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64 => {
            Ok(format_source_number(source_number_value_to_f64(value)))
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL => registry
            .string_literals
            .get(&(value as u32))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "source string concat helper referenced unknown string literal id {}",
                    value as u32
                )
            }),
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE => {
            source_string_value_text(registry, value, "source string concat string operand")
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN => Ok(if value == 0 {
            "false".to_string()
        } else {
            "true".to_string()
        }),
        SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => {
            Ok(source_console_log_dynamic_value_text_with_registry(registry, value))
        }
        other => Err(format!(
            "source string concat helper received unsupported operand kind {}",
            other
        )),
    }
}

fn source_descriptor_is_runtime_string(
    registry: &SourceHelperRegistry,
    descriptor: SourceValueDescriptor,
) -> bool {
    matches!(
        descriptor.kind,
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL | SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE
    ) || (descriptor.kind == SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC
        && registry.string_values.contains_key(&descriptor.value))
}

fn source_descriptor_numeric_i64(
    registry: &SourceHelperRegistry,
    descriptor: SourceValueDescriptor,
) -> Result<i64, String> {
    match descriptor.kind {
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32 => Ok(i64::from_ne_bytes(descriptor.value.to_ne_bytes())),
        SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN => Ok(if descriptor.value == 0 { 0 } else { 1 }),
        SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => {
            if descriptor.value == NULL_VALUE || descriptor.value == UNDEFINED_VALUE {
                return Ok(0);
            }
            if registry.string_values.contains_key(&descriptor.value)
                || registry_contains_runtime_value(registry, descriptor.value)
            {
                return Err(format!(
                    "source dynamic add helper cannot coerce 0x{:x} into an i64 operand",
                    descriptor.value
                ));
            }
            Ok(source_value_to_i64(descriptor.value))
        }
        other => Err(format!(
            "source dynamic add helper received non-numeric operand kind {}",
            other
        )),
    }
}

fn source_descriptor_numeric_f64(
    registry: &SourceHelperRegistry,
    descriptor: SourceValueDescriptor,
) -> Result<f64, String> {
    match descriptor.kind {
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32 => {
            Ok(i64::from_ne_bytes(descriptor.value.to_ne_bytes()) as f64)
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64 => Ok(source_number_value_to_f64(descriptor.value)),
        SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN => Ok(if descriptor.value == 0 { 0.0 } else { 1.0 }),
        SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => {
            if descriptor.value == NULL_VALUE || descriptor.value == UNDEFINED_VALUE {
                return Ok(0.0);
            }
            if source_value_looks_like_f64_payload(descriptor.value) {
                return Ok(source_dynamic_value_to_f64(descriptor.value));
            }
            if registry.string_values.contains_key(&descriptor.value)
                || registry_contains_runtime_value(registry, descriptor.value)
            {
                return Err(format!(
                    "source dynamic add helper cannot coerce 0x{:x} into a number operand",
                    descriptor.value
                ));
            }
            Ok(source_dynamic_value_to_f64(descriptor.value))
        }
        other => Err(format!(
            "source dynamic add helper received non-numeric operand kind {}",
            other
        )),
    }
}

pub extern "C" fn source_string_concat(
    _thread_state: *mut c_void,
    helper_id: u32,
    left_kind: u64,
    left: Value,
    right_kind: u64,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STRING_CONCAT,
        "source string concat helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let mut text =
            source_string_concat_operand_text(registry, left_kind, left).unwrap_or_else(|message| {
                panic!("{message}")
            });
        text.push_str(
            &source_string_concat_operand_text(registry, right_kind, right)
                .unwrap_or_else(|message| panic!("{message}")),
        );
        create_source_string_value(registry, text)
    })
}

pub extern "C" fn source_dynamic_add(
    _thread_state: *mut c_void,
    helper_id: u32,
    left_kind: u64,
    left: Value,
    right_kind: u64,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DYNAMIC_ADD,
        "source dynamic add helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let left = SourceValueDescriptor {
            kind: left_kind as u32,
            value: left,
        };
        let right = SourceValueDescriptor {
            kind: right_kind as u32,
            value: right,
        };
        if source_descriptor_is_runtime_string(registry, left)
            || source_descriptor_is_runtime_string(registry, right)
        {
            return create_source_string_value(
                registry,
                format!(
                    "{}{}",
                    source_descriptor_string_coercion(registry, left, "source dynamic add left"),
                    source_descriptor_string_coercion(registry, right, "source dynamic add right")
                ),
            );
        }
        if left.kind == SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64
            || right.kind == SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64
        {
            let sum = source_descriptor_numeric_f64(registry, left)
                .and_then(|lhs| source_descriptor_numeric_f64(registry, right).map(|rhs| lhs + rhs))
                .unwrap_or_else(|message| panic!("{message}"));
            return f64_to_source_number_value(sum);
        }
        let sum = source_descriptor_numeric_i64(registry, left)
            .and_then(|lhs| source_descriptor_numeric_i64(registry, right).map(|rhs| lhs + rhs))
            .unwrap_or_else(|message| panic!("{message}"));
        i64_to_source_value(sum)
    })
}

fn parse_source_number_literal_text(text: &str) -> Result<f64, String> {
    let normalized = text.replace('_', "");
    if normalized.ends_with('n') {
        return Err(format!(
            "source number helper does not accept bigint literal {:?}",
            text
        ));
    }
    if let Some(hex) = normalized
        .strip_prefix("0x")
        .or_else(|| normalized.strip_prefix("0X"))
    {
        return u128::from_str_radix(hex, 16)
            .map(|value| value as f64)
            .map_err(|error| {
                format!(
                    "source number helper could not parse hexadecimal literal {:?}: {}",
                    text, error
                )
            });
    }
    if let Some(binary) = normalized
        .strip_prefix("0b")
        .or_else(|| normalized.strip_prefix("0B"))
    {
        return u128::from_str_radix(binary, 2)
            .map(|value| value as f64)
            .map_err(|error| {
                format!(
                    "source number helper could not parse binary literal {:?}: {}",
                    text, error
                )
            });
    }
    if let Some(octal) = normalized
        .strip_prefix("0o")
        .or_else(|| normalized.strip_prefix("0O"))
    {
        return u128::from_str_radix(octal, 8)
            .map(|value| value as f64)
            .map_err(|error| {
                format!(
                    "source number helper could not parse octal literal {:?}: {}",
                    text, error
                )
            });
    }
    normalized.parse::<f64>().map_err(|error| {
        format!(
            "source number helper could not parse numeric literal {:?}: {}",
            text, error
        )
    })
}

pub extern "C" fn source_number_from_i32(
    _thread_state: *mut c_void,
    helper_id: u32,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32,
        "source number-from-i32 helper received unexpected helper id {}",
        helper_id
    );
    f64_to_source_number_value(f64::from(source_value_to_i64(value) as i32))
}

pub extern "C" fn source_number_literal_value(
    _thread_state: *mut c_void,
    helper_id: u32,
    literal_id: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE,
        "source number-literal helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let text = registry
            .string_literals
            .get(&(literal_id as u32))
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "source number-literal helper referenced unknown string literal id {}",
                    literal_id as u32
                )
            });
        let parsed = parse_source_number_literal_text(&text).unwrap_or_else(|message| {
            panic!("{message}")
        });
        f64_to_source_number_value(parsed)
    })
}

pub extern "C" fn source_number_binary(
    _thread_state: *mut c_void,
    helper_id: u32,
    lhs: Value,
    rhs: Value,
) -> Value {
    let lhs = source_number_value_to_f64(lhs);
    let rhs = source_number_value_to_f64(rhs);
    match helper_id {
        SOURCE_RUNTIME_HELPER_NUMBER_ADD => f64_to_source_number_value(lhs + rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_SUB => f64_to_source_number_value(lhs - rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_MUL => f64_to_source_number_value(lhs * rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_DIV => f64_to_source_number_value(lhs / rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_REM => f64_to_source_number_value(lhs % rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_EQ => u64::from(lhs == rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_NE => u64::from(lhs != rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_LT => u64::from(lhs < rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_LE => u64::from(lhs <= rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_GT => u64::from(lhs > rhs),
        SOURCE_RUNTIME_HELPER_NUMBER_GE => u64::from(lhs >= rhs),
        _ => panic!(
            "source number-binary helper received unexpected helper id {}",
            helper_id
        ),
    }
}

pub extern "C" fn source_number_negate(
    _thread_state: *mut c_void,
    helper_id: u32,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_NUMBER_NEGATE,
        "source number-negate helper received unexpected helper id {}",
        helper_id
    );
    f64_to_source_number_value(-source_number_value_to_f64(value))
}

pub extern "C" fn source_number_is_truthy(
    _thread_state: *mut c_void,
    helper_id: u32,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY,
        "source number-truthy helper received unexpected helper id {}",
        helper_id
    );
    u64::from(source_number_value_is_truthy(value))
}

pub extern "C" fn source_numeric_compare(
    _thread_state: *mut c_void,
    helper_id: u32,
    left_kind: u64,
    left: Value,
    right_kind: u64,
    right: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_NUMERIC_LT
                | SOURCE_RUNTIME_HELPER_NUMERIC_LE
                | SOURCE_RUNTIME_HELPER_NUMERIC_GT
                | SOURCE_RUNTIME_HELPER_NUMERIC_GE
        ),
        "source numeric-compare helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let left = source_descriptor_numeric_f64(
            registry,
            SourceValueDescriptor {
                kind: left_kind as u32,
                value: left,
            },
        )
        .unwrap_or_else(|message| panic!("{message}"));
        let right = source_descriptor_numeric_f64(
            registry,
            SourceValueDescriptor {
                kind: right_kind as u32,
                value: right,
            },
        )
        .unwrap_or_else(|message| panic!("{message}"));
        u64::from(match helper_id {
            SOURCE_RUNTIME_HELPER_NUMERIC_LT => left < right,
            SOURCE_RUNTIME_HELPER_NUMERIC_LE => left <= right,
            SOURCE_RUNTIME_HELPER_NUMERIC_GT => left > right,
            SOURCE_RUNTIME_HELPER_NUMERIC_GE => left >= right,
            _ => unreachable!("validated numeric compare helper id"),
        })
    })
}

pub extern "C" fn source_console_log_0(_thread_state: *mut c_void, helper_id: u32) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0,
        "source console.log(0) helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| source_console_log_emit_with_registry(registry, &[]))
}

pub extern "C" fn source_console_log_2(
    _thread_state: *mut c_void,
    helper_id: u32,
    kind0: u64,
    value0: Value,
    kind1: u64,
    value1: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2,
        "source console.log(2) helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        source_console_log_emit_with_registry(registry, &[(kind0, value0), (kind1, value1)])
    })
}

pub extern "C" fn source_console_log_3(
    _thread_state: *mut c_void,
    helper_id: u32,
    kind0: u64,
    value0: Value,
    kind1: u64,
    value1: Value,
    kind2: u64,
    value2: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3,
        "source console.log(3) helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        source_console_log_emit_with_registry(
            registry,
            &[(kind0, value0), (kind1, value1), (kind2, value2)],
        )
    })
}

pub extern "C" fn source_console_log_4(
    _thread_state: *mut c_void,
    helper_id: u32,
    kind0: u64,
    value0: Value,
    kind1: u64,
    value1: Value,
    kind2: u64,
    value2: Value,
    kind3: u64,
    value3: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4,
        "source console.log(4) helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        source_console_log_emit_with_registry(
            registry,
            &[
                (kind0, value0),
                (kind1, value1),
                (kind2, value2),
                (kind3, value3),
            ],
        )
    })
}

pub extern "C" fn source_console_log_array(
    _thread_state: *mut c_void,
    helper_id: u32,
    descriptors: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY,
        "source console.log(array) helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let Some(length) = array_length_for_receiver(registry, descriptors) else {
            panic!(
                "source console.log(array) expected an array descriptor receiver, got 0x{descriptors:x}"
            );
        };
        assert_eq!(
            length % 2,
            0,
            "source console.log(array) expected alternating kind/value entries, got length {}",
            length
        );
        let elements = registry
            .objects
            .get(&descriptors)
            .map(|state| &state.array_elements)
            .unwrap_or_else(|| {
                panic!(
                    "source console.log(array) missing array state for descriptor receiver 0x{descriptors:x}"
                )
            });
        let mut arguments = Vec::with_capacity((length / 2) as usize);
        for pair_index in 0..(length / 2) {
            let kind_index = pair_index * 2;
            let value_index = kind_index + 1;
            let kind = elements.get(&kind_index).copied().unwrap_or_else(|| {
                panic!(
                    "source console.log(array) missing kind entry {} for descriptor receiver 0x{descriptors:x}",
                    kind_index
                )
            });
            let value = elements.get(&value_index).copied().unwrap_or_else(|| {
                panic!(
                    "source console.log(array) missing value entry {} for descriptor receiver 0x{descriptors:x}",
                    value_index
                )
            });
            arguments.push((kind, value));
        }
        source_console_log_emit_with_registry(registry, &arguments)
    })
}

pub extern "C" fn source_string_literal_value(
    _thread_state: *mut c_void,
    helper_id: u32,
    literal_id: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE,
        "source string-literal value helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let literal = registry
            .string_literals
            .get(&(literal_id as u32))
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "source string-literal value helper referenced unknown string literal id {}",
                    literal_id as u32
                )
            });
        create_source_string_value(registry, literal)
    })
}

pub extern "C" fn source_builtin_require(_thread_state: *mut c_void, specifier: Value) -> Value {
    let specifier = with_registry(|registry| {
        source_string_value_text(registry, specifier, "source require specifier")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    source_module_binding_value(&specifier, &SourceModuleBinding::Default)
        .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_builtin_require_resolve(
    _thread_state: *mut c_void,
    specifier: Value,
) -> Value {
    let specifier = with_registry(|registry| {
        source_string_value_text(registry, specifier, "source require.resolve specifier")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        let source_entry_path = registry.source_entry_path.clone().unwrap_or_else(|| PathBuf::from("."));
        let resolved = resolve_node_module_specifier(&specifier, &source_entry_path)
            .unwrap_or_else(|error| panic!("{error}"));
        let text = match resolved.kind {
            ResolvedNodeModuleKind::Builtin(descriptor) => descriptor.canonical_specifier.to_string(),
            ResolvedNodeModuleKind::NativePackage(descriptor) => descriptor.specifier.to_string(),
            ResolvedNodeModuleKind::JsonFile | ResolvedNodeModuleKind::ScriptFile => resolved
                .resolved_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| specifier.clone()),
        };
        create_source_string_value(registry, text)
    })
}

pub extern "C" fn source_builtin_process_cwd(_thread_state: *mut c_void) -> Value {
    let cwd = std::env::current_dir()
        .unwrap_or_else(|error| panic!("source process.cwd failed to read current directory: {error}"));
    with_registry(|registry| create_source_string_value(registry, cwd.display().to_string()))
}

pub extern "C" fn source_builtin_fs_promises_read_file(
    _thread_state: *mut c_void,
    path: Value,
    encoding: Value,
) -> Value {
    submit_source_fs_read_file_async(path, encoding, "source fs/promises.readFile path")
}

pub extern "C" fn source_builtin_fs_read_file(
    _thread_state: *mut c_void,
    path: Value,
    encoding: Value,
    callback: Value,
) -> Value {
    let callback = with_registry(|_| source_builtin_callback_argument(callback, "source fs.readFile"))
        .unwrap_or_else(|message| panic!("{message}"));
    let handle = submit_source_fs_read_file_async(path, encoding, "source fs.readFile path");
    let owner = current_source_async_owner();
    let dependent = SourceAsyncCallbackDependent {
        callback,
        owner,
        kind: SourceAsyncCallbackKind::NodeErrorFirst,
    };
    let entry = with_registry(|registry| registry.async_values.get(&handle).cloned())
        .unwrap_or_else(|| {
            panic!(
                "source fs.readFile failed to register async handle 0x{handle:x}"
            )
        });
    if let Some(resolution) = register_async_callback_dependent(&entry, dependent.clone()) {
        schedule_source_callback_dependent(dependent, resolution);
    } else if let Err(message) = ensure_async_background_resolution(&entry) {
        panic!("source fs.readFile failed to start async callback resolution: {message}");
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_fs_read_file_sync(
    _thread_state: *mut c_void,
    path: Value,
    encoding: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.readFileSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        source_builtin_utf8_encoding(registry, encoding, "source fs.readFileSync encoding")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let contents = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("source fs.readFileSync failed to read {:?}: {error}", path));
    with_registry(|registry| create_source_string_value(registry, contents))
}

pub extern "C" fn source_builtin_fs_write_file_sync(
    _thread_state: *mut c_void,
    path: Value,
    contents: Value,
    encoding: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.writeFileSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let contents = with_registry(|registry| {
        source_value_text_argument(registry, contents, "source fs.writeFileSync contents")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        source_builtin_utf8_encoding(registry, encoding, "source fs.writeFileSync encoding")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    fs::write(&path, contents.as_bytes())
        .unwrap_or_else(|error| panic!("source fs.writeFileSync failed to write {:?}: {error}", path));
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_fs_exists_sync(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.existsSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    u64::from(path.exists())
}

pub extern "C" fn source_builtin_fs_mkdir_sync(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.mkdirSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    fs::create_dir_all(&path)
        .unwrap_or_else(|error| panic!("source fs.mkdirSync failed to create {:?}: {error}", path));
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_os_platform(_thread_state: *mut c_void) -> Value {
    with_registry(|registry| create_source_string_value(registry, source_node_platform_name()))
}

pub extern "C" fn source_builtin_os_arch(_thread_state: *mut c_void) -> Value {
    with_registry(|registry| create_source_string_value(registry, source_node_arch_name()))
}

pub extern "C" fn source_builtin_os_tmpdir(_thread_state: *mut c_void) -> Value {
    let tmpdir = env::temp_dir();
    with_registry(|registry| create_source_string_value(registry, tmpdir.display().to_string()))
}

pub extern "C" fn source_builtin_http_get(
    _thread_state: *mut c_void,
    url: Value,
    callback: Value,
) -> Value {
    let handle = submit_source_http_request_async("GET", url, UNDEFINED_VALUE, "source http.get");
    if callback == UNDEFINED_VALUE || callback == NULL_VALUE {
        return handle;
    }

    let callback = with_registry(|_| source_builtin_callback_argument(callback, "source http.get"))
        .unwrap_or_else(|message| panic!("{message}"));
    let owner = current_source_async_owner();
    let dependent = SourceAsyncCallbackDependent {
        callback,
        owner,
        kind: SourceAsyncCallbackKind::NodeErrorFirst,
    };
    let entry = with_registry(|registry| registry.async_values.get(&handle).cloned())
        .unwrap_or_else(|| panic!("source http.get failed to register async handle 0x{handle:x}"));
    if let Some(resolution) = register_async_callback_dependent(&entry, dependent.clone()) {
        schedule_source_callback_dependent(dependent, resolution);
    } else if let Err(message) = ensure_async_background_resolution(&entry) {
        panic!("source http.get failed to start async callback resolution: {message}");
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_http_request(
    _thread_state: *mut c_void,
    method: Value,
    url: Value,
    body: Value,
    callback: Value,
) -> Value {
    let method = with_registry(|registry| {
        source_value_text_argument(registry, method, "source http.request method")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let handle = submit_source_http_request_async(method, url, body, "source http.request");
    if callback == UNDEFINED_VALUE || callback == NULL_VALUE {
        return handle;
    }

    let callback = with_registry(|_| source_builtin_callback_argument(callback, "source http.request"))
        .unwrap_or_else(|message| panic!("{message}"));
    let owner = current_source_async_owner();
    let dependent = SourceAsyncCallbackDependent {
        callback,
        owner,
        kind: SourceAsyncCallbackKind::NodeErrorFirst,
    };
    let entry = with_registry(|registry| registry.async_values.get(&handle).cloned())
        .unwrap_or_else(|| {
            panic!("source http.request failed to register async handle 0x{handle:x}")
        });
    if let Some(resolution) = register_async_callback_dependent(&entry, dependent.clone()) {
        schedule_source_callback_dependent(dependent, resolution);
    } else if let Err(message) = ensure_async_background_resolution(&entry) {
        panic!("source http.request failed to start async callback resolution: {message}");
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_http_validate_header_name(
    _thread_state: *mut c_void,
    name: Value,
) -> Value {
    let name = with_registry(|registry| {
        source_value_text_argument(registry, name, "source http.validateHeaderName name")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    if name.is_empty() || !name.bytes().all(is_http_token_byte) {
        panic!(
            "source http.validateHeaderName received invalid header name {:?}",
            name
        );
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_http_validate_header_value(
    _thread_state: *mut c_void,
    name: Value,
    value: Value,
) -> Value {
    let name = with_registry(|registry| {
        source_value_text_argument(registry, name, "source http.validateHeaderValue name")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let value = with_registry(|registry| {
        source_value_text_argument(registry, value, "source http.validateHeaderValue value")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    if header_value_contains_invalid_bytes(&value) {
        panic!(
            "source http.validateHeaderValue received invalid value {:?} for {:?}",
            value,
            name
        );
    }
    UNDEFINED_VALUE
}

fn source_node_os_type_name() -> &'static str {
    match source_node_platform_name() {
        "darwin" => "Darwin",
        "win32" => "Windows_NT",
        "linux" => "Linux",
        other => other,
    }
}

#[cfg(unix)]
fn source_uname_field(field: unsafe fn(*const libc::utsname) -> *const libc::c_char) -> Option<String> {
    let mut uts: libc::utsname = unsafe { std::mem::zeroed() };
    let status = unsafe { libc::uname(&mut uts) };
    if status != 0 {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(field(&uts)) }
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(unix)]
unsafe fn source_uts_release(uts: *const libc::utsname) -> *const libc::c_char {
    unsafe { (*uts).release.as_ptr() }
}

#[cfg(unix)]
unsafe fn source_uts_nodename(uts: *const libc::utsname) -> *const libc::c_char {
    unsafe { (*uts).nodename.as_ptr() }
}

fn source_os_release_string() -> String {
    #[cfg(unix)]
    {
        if let Some(release) = source_uname_field(source_uts_release) {
            return release;
        }
    }
    env::var("OS").unwrap_or_else(|_| source_node_platform_name().to_string())
}

fn source_os_hostname_string() -> String {
    #[cfg(unix)]
    {
        if let Some(hostname) = source_uname_field(source_uts_nodename) {
            return hostname;
        }
    }
    env::var("HOSTNAME")
        .or_else(|_| env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".to_string())
}

fn source_value_text_argument(
    registry: &SourceHelperRegistry,
    value: Value,
    context: &str,
) -> Result<String, String> {
    if let Some(text) = registry.string_values.get(&value) {
        return Ok(text.clone());
    }
    if let Some(text) = registry.string_literals.get(&(value as u32)) {
        return Ok(text.clone());
    }
    Err(format!(
        "{context} expected a source string value or registered string literal, got 0x{value:x}"
    ))
}

fn source_value_string_coercion(
    registry: &SourceHelperRegistry,
    value: Value,
    context: &str,
) -> String {
    source_descriptor_string_coercion(registry, SourceValueDescriptor::dynamic(value), context)
}

fn source_descriptor_text(
    registry: &SourceHelperRegistry,
    descriptor: SourceValueDescriptor,
    depth: usize,
) -> String {
    match descriptor.kind {
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32 => {
            i64::from_ne_bytes(descriptor.value.to_ne_bytes()).to_string()
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64 => {
            format_source_number(source_number_value_to_f64(descriptor.value))
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL => registry
            .string_literals
            .get(&(descriptor.value as u32))
            .cloned()
            .map(|text| {
                if depth == 0 {
                    text
                } else {
                    source_debug_quote_string(&text)
                }
            })
            .unwrap_or_else(|| descriptor.value.to_string()),
        SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE => source_string_value_text(
            registry,
            descriptor.value,
            "source descriptor string value",
        )
        .map(|text| {
            if depth == 0 {
                text
            } else {
                source_debug_quote_string(&text)
            }
        })
        .unwrap_or_else(|message| panic!("{message}")),
        SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN => {
            if descriptor.value == 0 {
                "false".to_string()
            } else {
                "true".to_string()
            }
        }
        SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => source_render_value_text(registry, descriptor.value, depth),
        other => panic!("source descriptor text received unsupported kind {}", other),
    }
}

fn source_descriptor_string_coercion(
    registry: &SourceHelperRegistry,
    descriptor: SourceValueDescriptor,
    context: &str,
) -> String {
    match descriptor.kind {
        SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32
        | SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64
        | SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL
        | SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE
        | SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN
        | SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => source_descriptor_text(registry, descriptor, 0),
        other => panic!(
            "source descriptor string coercion received unsupported kind {} for {}",
            other, context
        ),
    }
}

fn source_optional_index(value: Value, default: i64) -> i64 {
    if value == UNDEFINED_VALUE {
        default
    } else {
        source_index_i64(value)
    }
}

fn source_normalize_slice_index(raw: i64, len: usize) -> usize {
    let len = i64::try_from(len).expect("source string/array length should fit i64");
    let raw = if raw < 0 { len.saturating_add(raw) } else { raw };
    usize::try_from(raw.clamp(0, len)).expect("clamped source slice index should fit usize")
}

fn source_normalize_non_negative_index(raw: i64, len: usize) -> usize {
    let len = i64::try_from(len).expect("source string/array length should fit i64");
    usize::try_from(raw.clamp(0, len)).expect("clamped source index should fit usize")
}

fn source_chars_to_string(chars: &[char], start: usize, end: usize) -> String {
    chars[start..end].iter().collect()
}

fn source_number_like_i64(value: Value) -> Option<i64> {
    let number = source_number_value_to_f64(value);
    if number.is_finite()
        && number.fract() == 0.0
        && number >= i64::MIN as f64
        && number <= i64::MAX as f64
    {
        Some(number as i64)
    } else {
        None
    }
}

fn source_index_i64(value: Value) -> i64 {
    source_number_like_i64(value).unwrap_or_else(|| source_value_to_i64(value))
}

fn source_render_value_text(
    registry: &SourceHelperRegistry,
    value: Value,
    depth: usize,
) -> String {
    if depth > 3 {
        return "[Object]".to_string();
    }
    if value == UNDEFINED_VALUE {
        return "undefined".to_string();
    }
    if value == NULL_VALUE {
        return "null".to_string();
    }
    if value == TRUE_VALUE {
        return "true".to_string();
    }
    if value == FALSE_VALUE {
        return "false".to_string();
    }
    if let Some(text) = registry.string_values.get(&value) {
        return source_debug_quote_string(text);
    }
    if let Some(length) = array_length_for_receiver(registry, value) {
        let mut rendered = Vec::with_capacity(length as usize);
        for index in 0..length {
            rendered.push(source_descriptor_text(
                registry,
                array_value_descriptor(registry, value, index),
                depth + 1,
            ));
        }
        return format!("[{}]", rendered.join(", "));
    }
    if let Some(rendered) = source_render_compiler_intrinsic_object_text(registry, value, depth) {
        return rendered;
    }
    if let Some(object) = registry.objects.get(&value) {
        let mut rendered = Vec::new();
        for (key, descriptor) in &object.properties {
            let key_text = registry
                .string_literals
                .get(&(*key as u32))
                .cloned()
                .unwrap_or_else(|| key.to_string());
            rendered.push(format!(
                "{}: {}",
                key_text,
                source_render_property_descriptor_text(registry, descriptor, depth + 1)
            ));
        }
        if rendered.is_empty() {
            return "{}".to_string();
        }
        return format!("{{ {} }}", rendered.join(", "));
    }
    if source_value_looks_like_f64_payload(value) {
        return format_source_number(source_dynamic_value_to_f64(value));
    }
    i64::from_ne_bytes(value.to_ne_bytes()).to_string()
}

fn source_values_equal(registry: &SourceHelperRegistry, left: Value, right: Value) -> bool {
    source_values_strict_equal(registry, left, right)
}

fn source_string_to_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    trimmed.parse::<f64>().ok()
}

fn source_values_strict_equal(registry: &SourceHelperRegistry, left: Value, right: Value) -> bool {
    if left == right {
        return true;
    }
    match (
        registry.string_values.get(&left),
        registry.string_values.get(&right),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn source_values_loose_equal(registry: &SourceHelperRegistry, left: Value, right: Value) -> bool {
    if source_values_strict_equal(registry, left, right) {
        return true;
    }
    if matches!((left, right), (NULL_VALUE, UNDEFINED_VALUE) | (UNDEFINED_VALUE, NULL_VALUE)) {
        return true;
    }
    if let (Some(left), Some(right)) = (
        source_loose_numeric_value(registry, left),
        source_loose_numeric_value(registry, right),
    ) {
        return left == right;
    }
    match (
        registry.string_values.get(&left),
        registry.string_values.get(&right),
        source_loose_numeric_value(registry, left),
        source_loose_numeric_value(registry, right),
    ) {
        (Some(left), _, _, Some(right)) => source_string_to_number(left) == Some(right),
        (_, Some(right), Some(left), _) => source_string_to_number(right) == Some(left),
        _ => false,
    }
}

fn source_loose_numeric_value(registry: &SourceHelperRegistry, value: Value) -> Option<f64> {
    match value {
        TRUE_VALUE => Some(1.0),
        FALSE_VALUE => Some(0.0),
        UNDEFINED_VALUE | NULL_VALUE => None,
        _ if registry.string_values.contains_key(&value)
            || registry_contains_runtime_value(registry, value) =>
        {
            None
        }
        _ if source_value_looks_like_f64_payload(value) => Some(source_number_value_to_f64(value)),
        _ if is_heap_reference(value) => None,
        _ => Some(source_value_to_i64(value) as f64),
    }
}

pub extern "C" fn source_string_equal(
    _thread_state: *mut c_void,
    helper_id: u32,
    left: Value,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STRING_EQUAL,
        "source string equality helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| source_values_strict_equal(registry, left, right)))
}

pub extern "C" fn source_string_not_equal(
    _thread_state: *mut c_void,
    helper_id: u32,
    left: Value,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL,
        "source string inequality helper received unexpected helper id {}",
        helper_id
    );
    u64::from(!with_registry(|registry| source_values_strict_equal(registry, left, right)))
}

pub extern "C" fn source_dynamic_loose_equal(
    _thread_state: *mut c_void,
    helper_id: u32,
    left: Value,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL,
        "source dynamic loose equality helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| source_values_loose_equal(registry, left, right)))
}

pub extern "C" fn source_dynamic_loose_not_equal(
    _thread_state: *mut c_void,
    helper_id: u32,
    left: Value,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL,
        "source dynamic loose inequality helper received unexpected helper id {}",
        helper_id
    );
    u64::from(!with_registry(|registry| source_values_loose_equal(registry, left, right)))
}

pub extern "C" fn source_dynamic_strict_equal(
    _thread_state: *mut c_void,
    helper_id: u32,
    left: Value,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL,
        "source dynamic strict equality helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| source_values_strict_equal(registry, left, right)))
}

pub extern "C" fn source_dynamic_strict_not_equal(
    _thread_state: *mut c_void,
    helper_id: u32,
    left: Value,
    right: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL,
        "source dynamic strict inequality helper received unexpected helper id {}",
        helper_id
    );
    u64::from(!with_registry(|registry| source_values_strict_equal(registry, left, right)))
}

fn source_value_is_truthy(registry: &SourceHelperRegistry, value: Value) -> bool {
    if value == UNDEFINED_VALUE || value == NULL_VALUE {
        return false;
    }
    if let Some(text) = registry.string_values.get(&value) {
        return !text.is_empty();
    }
    value != 0
}

fn source_build_object_from_pairs(
    registry: &mut SourceHelperRegistry,
    pairs: &[(String, String)],
) -> Value {
    let object = allocate_source_handle(registry);
    ensure_object_state(registry, object);
    for (name, value) in pairs {
        let Some(key) = source_property_key_for_name(registry, name) else {
            continue;
        };
        let value = create_source_string_value(registry, value.clone());
        install_plain_data_property(registry, object, key, value);
    }
    object
}

fn source_dotenv_parse_entries(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut value = value.trim().to_string();
        if let Some(comment_index) = value.find('#') {
            value.truncate(comment_index);
            value = value.trim().to_string();
        }
        if value.len() >= 2 {
            let first = value.as_bytes()[0];
            let last = value.as_bytes()[value.len() - 1];
            if (first == b'"' && last == b'"')
                || (first == b'\'' && last == b'\'')
                || (first == b'`' && last == b'`')
            {
                value = value[1..value.len() - 1].to_string();
            }
        }
        value = value.replace("\\n", "\n").replace("\\r", "\r");
        entries.push((key.to_string(), value));
    }
    entries
}

fn source_set_process_env_value(
    registry: &mut SourceHelperRegistry,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let env_object = source_process_env_object_value_with_registry(registry)?;
    let Some(key) = source_property_key_for_name(registry, name) else {
        return Ok(());
    };
    let value = create_source_string_value(registry, value.to_string());
    install_plain_data_property(registry, env_object, key, value);
    Ok(())
}

pub extern "C" fn source_builtin_fs_readdir_sync(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.readdirSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let entries = fs::read_dir(&path)
        .unwrap_or_else(|error| panic!("source fs.readdirSync failed to read {:?}: {error}", path))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    with_registry(|registry| {
        let values = entries
            .iter()
            .map(|entry| create_source_string_value(registry, entry.clone()))
            .collect::<Vec<_>>();
        create_source_array_from_values(registry, &values)
    })
}

pub extern "C" fn source_builtin_fs_unlink_sync(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.unlinkSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    fs::remove_file(&path)
        .unwrap_or_else(|error| panic!("source fs.unlinkSync failed to remove {:?}: {error}", path));
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_fs_rm_sync(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source fs.rmSync path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let result = if path.is_dir() {
        fs::remove_dir_all(&path)
    } else {
        fs::remove_file(&path)
    };
    result.unwrap_or_else(|error| panic!("source fs.rmSync failed to remove {:?}: {error}", path));
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_os_homedir(_thread_state: *mut c_void) -> Value {
    let homedir = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .unwrap_or_else(|_| env::temp_dir().display().to_string());
    with_registry(|registry| create_source_string_value(registry, homedir))
}

pub extern "C" fn source_builtin_os_type(_thread_state: *mut c_void) -> Value {
    with_registry(|registry| create_source_string_value(registry, source_node_os_type_name()))
}

pub extern "C" fn source_builtin_os_release(_thread_state: *mut c_void) -> Value {
    with_registry(|registry| create_source_string_value(registry, source_os_release_string()))
}

pub extern "C" fn source_builtin_os_hostname(_thread_state: *mut c_void) -> Value {
    with_registry(|registry| create_source_string_value(registry, source_os_hostname_string()))
}

pub extern "C" fn source_builtin_os_endianness(_thread_state: *mut c_void) -> Value {
    let endianness = if cfg!(target_endian = "big") { "BE" } else { "LE" };
    with_registry(|registry| create_source_string_value(registry, endianness))
}

pub extern "C" fn source_builtin_path_basename(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| source_builtin_path_argument(registry, path, "source path.basename path"))
        .unwrap_or_else(|message| panic!("{message}"));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    with_registry(|registry| create_source_string_value(registry, name))
}

pub extern "C" fn source_builtin_path_dirname(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| source_builtin_path_argument(registry, path, "source path.dirname path"))
        .unwrap_or_else(|message| panic!("{message}"));
    let dirname = path
        .parent()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    with_registry(|registry| create_source_string_value(registry, dirname))
}

pub extern "C" fn source_builtin_path_extname(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| source_builtin_path_argument(registry, path, "source path.extname path"))
        .unwrap_or_else(|message| panic!("{message}"));
    let extname = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    with_registry(|registry| create_source_string_value(registry, extname))
}

pub extern "C" fn source_builtin_path_join(
    _thread_state: *mut c_void,
    left: Value,
    right: Value,
) -> Value {
    let joined = with_registry(|registry| {
        let left = source_builtin_path_argument(registry, left, "source path.join left")?;
        let right = source_builtin_path_argument(registry, right, "source path.join right")?;
        Ok::<_, String>(left.join(right).display().to_string())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, joined))
}

pub extern "C" fn source_builtin_path_resolve(
    _thread_state: *mut c_void,
    left: Value,
    right: Value,
) -> Value {
    let resolved = with_registry(|registry| {
        let left = source_builtin_path_argument(registry, left, "source path.resolve left")?;
        let right = source_builtin_path_argument(registry, right, "source path.resolve right")?;
        let mut path = if left.is_absolute() {
            left
        } else {
            env::current_dir()
                .map_err(|error| format!("source path.resolve failed to read current directory: {error}"))?
                .join(left)
        };
        path.push(right);
        Ok::<_, String>(path.display().to_string())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, resolved))
}

pub extern "C" fn source_builtin_path_normalize(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let normalized = with_registry(|registry| {
        let path = source_builtin_path_argument(registry, path, "source path.normalize path")?;
        Ok::<_, String>(path.components().collect::<PathBuf>().display().to_string())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, normalized))
}

pub extern "C" fn source_builtin_path_is_absolute(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let absolute = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source path.isAbsolute path")
            .map(|path| path.is_absolute())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    u64::from(absolute)
}

pub extern "C" fn source_builtin_path_relative(
    _thread_state: *mut c_void,
    from: Value,
    to: Value,
) -> Value {
    let relative = with_registry(|registry| {
        let from = source_builtin_path_argument(registry, from, "source path.relative from")?;
        let to = source_builtin_path_argument(registry, to, "source path.relative to")?;
        let relative = pathdiff::diff_paths(to, from)
            .unwrap_or_else(|| PathBuf::from(""))
            .display()
            .to_string();
        Ok::<_, String>(relative)
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, relative))
}

pub extern "C" fn source_builtin_querystring_parse(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let text = with_registry(|registry| {
        source_value_text_argument(registry, text, "source querystring.parse text")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    let pairs = url::form_urlencoded::parse(text.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    with_registry(|registry| source_build_object_from_pairs(registry, &pairs))
}

pub extern "C" fn source_builtin_querystring_stringify(
    _thread_state: *mut c_void,
    object: Value,
) -> Value {
    let text = with_registry(|registry| {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        let Some(state) = registry.objects.get(&object) else {
            return Err(format!(
                "source querystring.stringify expected an object receiver, got 0x{object:x}"
            ));
        };
        for (key, descriptor) in &state.properties {
            let key_text = registry
                .string_literals
                .get(&(*key as u32))
                .cloned()
                .unwrap_or_else(|| key.to_string());
            let value_text = source_render_value_text(registry, descriptor.value, 0);
            serializer.append_pair(&key_text, &value_text);
        }
        Ok::<_, String>(serializer.finish())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, text))
}

pub extern "C" fn source_builtin_querystring_escape(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let escaped = with_registry(|registry| {
        source_value_text_argument(registry, text, "source querystring.escape text")
            .map(|text| url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, escaped))
}

pub extern "C" fn source_builtin_querystring_unescape(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let unescaped = with_registry(|registry| {
        source_value_text_argument(registry, text, "source querystring.unescape text")
            .map(|text| percent_decode_str(&text).decode_utf8_lossy().into_owned())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, unescaped))
}

pub extern "C" fn source_builtin_url_domain_to_ascii(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let ascii = with_registry(|registry| {
        source_value_text_argument(registry, text, "source url.domainToASCII text")
            .and_then(|text| idna::domain_to_ascii(&text).map_err(|error| error.to_string()))
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, ascii))
}

pub extern "C" fn source_builtin_url_domain_to_unicode(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let unicode = with_registry(|registry| {
        source_value_text_argument(registry, text, "source url.domainToUnicode text")
            .map(|text| idna::domain_to_unicode(&text).0)
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, unicode))
}

pub extern "C" fn source_builtin_url_file_url_to_path(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let path = with_registry(|registry| {
        let text = source_value_text_argument(registry, text, "source url.fileURLToPath text")?;
        let url = Url::parse(&text).map_err(|error| error.to_string())?;
        url.to_file_path()
            .map_err(|_| format!("source url.fileURLToPath expected a file: URL, got {text:?}"))
            .map(|path| path.display().to_string())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, path))
}

pub extern "C" fn source_builtin_url_path_to_file_url(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let url = with_registry(|registry| {
        let path = source_builtin_path_argument(registry, text, "source url.pathToFileURL path")?;
        Url::from_file_path(path)
            .map_err(|_| "source url.pathToFileURL could not convert path to file URL".to_string())
            .map(|url| url.to_string())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, url))
}

pub extern "C" fn source_builtin_util_inspect(
    _thread_state: *mut c_void,
    value: Value,
) -> Value {
    with_registry(|registry| create_source_string_value(registry, source_render_value_text(registry, value, 0)))
}

pub extern "C" fn source_builtin_assert_ok(
    _thread_state: *mut c_void,
    value: Value,
) -> Value {
    let ok = with_registry(|registry| source_value_is_truthy(registry, value));
    if !ok {
        panic!("source assert.ok received a falsy value");
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_assert_equal(
    _thread_state: *mut c_void,
    left: Value,
    right: Value,
) -> Value {
    let equal = with_registry(|registry| source_values_equal(registry, left, right));
    if !equal {
        panic!("source assert.equal received non-equal values");
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_assert_not_equal(
    _thread_state: *mut c_void,
    left: Value,
    right: Value,
) -> Value {
    let equal = with_registry(|registry| source_values_equal(registry, left, right));
    if equal {
        panic!("source assert.notEqual received equal values");
    }
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_assert_strict_equal(
    _thread_state: *mut c_void,
    left: Value,
    right: Value,
) -> Value {
    source_builtin_assert_equal(std::ptr::null_mut(), left, right)
}

pub extern "C" fn source_builtin_assert_not_strict_equal(
    _thread_state: *mut c_void,
    left: Value,
    right: Value,
) -> Value {
    source_builtin_assert_not_equal(std::ptr::null_mut(), left, right)
}

pub extern "C" fn source_builtin_assert_fail(_thread_state: *mut c_void) -> Value {
    panic!("source assert.fail invoked")
}

pub extern "C" fn source_builtin_process_chdir(
    _thread_state: *mut c_void,
    path: Value,
) -> Value {
    let path = with_registry(|registry| {
        source_builtin_path_argument(registry, path, "source process.chdir path")
    })
    .unwrap_or_else(|message| panic!("{message}"));
    std::env::set_current_dir(&path)
        .unwrap_or_else(|error| panic!("source process.chdir failed to change to {:?}: {error}", path));
    UNDEFINED_VALUE
}

pub extern "C" fn source_builtin_crypto_random_uuid(_thread_state: *mut c_void) -> Value {
    with_registry(|registry| create_source_string_value(registry, Uuid::new_v4().to_string()))
}

pub extern "C" fn source_builtin_crypto_md5(_thread_state: *mut c_void, text: Value) -> Value {
    let digest = with_registry(|registry| {
        source_value_text_argument(registry, text, "source crypto.md5 text")
            .map(|text| format!("{:x}", md5::compute(text.as_bytes())))
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, digest))
}

pub extern "C" fn source_builtin_crypto_sha1(_thread_state: *mut c_void, text: Value) -> Value {
    let digest = with_registry(|registry| {
        source_value_text_argument(registry, text, "source crypto.sha1 text").map(|text| {
            let mut hasher = Sha1::new();
            hasher.update(text.as_bytes());
            format!("{:x}", hasher.finalize())
        })
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, digest))
}

pub extern "C" fn source_builtin_crypto_sha256(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let digest = with_registry(|registry| {
        source_value_text_argument(registry, text, "source crypto.sha256 text").map(|text| {
            let mut hasher = Sha256::new();
            hasher.update(text.as_bytes());
            format!("{:x}", hasher.finalize())
        })
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, digest))
}

pub extern "C" fn source_builtin_crypto_sha512(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let digest = with_registry(|registry| {
        source_value_text_argument(registry, text, "source crypto.sha512 text").map(|text| {
            let mut hasher = Sha512::new();
            hasher.update(text.as_bytes());
            format!("{:x}", hasher.finalize())
        })
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, digest))
}

pub extern "C" fn source_builtin_zlib_gzip_sync(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let compressed = with_registry(|registry| {
        let text = source_value_text_argument(registry, text, "source zlib.gzipSync text")?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
        encoder.finish().map_err(|error| error.to_string()).map(|bytes| {
            base64::engine::general_purpose::STANDARD.encode(bytes)
        })
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, compressed))
}

pub extern "C" fn source_builtin_zlib_gunzip_sync(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let decompressed = with_registry(|registry| {
        let text = source_value_text_argument(registry, text, "source zlib.gunzipSync text")?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(|error| error.to_string())?;
        let mut decoder = GzDecoder::new(bytes.as_slice());
        let mut decoded = String::new();
        decoder.read_to_string(&mut decoded).map_err(|error| error.to_string())?;
        Ok::<_, String>(decoded)
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, decompressed))
}

pub extern "C" fn source_builtin_zlib_deflate_sync(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let compressed = with_registry(|registry| {
        let text = source_value_text_argument(registry, text, "source zlib.deflateSync text")?;
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
        encoder.finish().map_err(|error| error.to_string()).map(|bytes| {
            base64::engine::general_purpose::STANDARD.encode(bytes)
        })
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, compressed))
}

pub extern "C" fn source_builtin_zlib_inflate_sync(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let decompressed = with_registry(|registry| {
        let text = source_value_text_argument(registry, text, "source zlib.inflateSync text")?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(|error| error.to_string())?;
        let mut decoder = DeflateDecoder::new(bytes.as_slice());
        let mut decoded = String::new();
        decoder.read_to_string(&mut decoded).map_err(|error| error.to_string())?;
        Ok::<_, String>(decoded)
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| create_source_string_value(registry, decompressed))
}

pub extern "C" fn source_builtin_dotenv_config(_thread_state: *mut c_void) -> Value {
    let cwd = std::env::current_dir()
        .unwrap_or_else(|error| panic!("source dotenv.config failed to read current directory: {error}"));
    let path = cwd.join(".env");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("source dotenv.config failed to read {:?}: {error}", path));
    let entries = source_dotenv_parse_entries(&text);
    with_registry(|registry| {
        for (name, value) in &entries {
            source_set_process_env_value(registry, name, value)
                .unwrap_or_else(|message| panic!("{message}"));
        }
        let parsed = source_build_object_from_pairs(registry, &entries);
        let result = allocate_source_handle(registry);
        ensure_object_state(registry, result);
        if let Some(key) = source_property_key_for_name(registry, "parsed") {
            install_plain_data_property(registry, result, key, parsed);
        }
        result
    })
}

pub extern "C" fn source_builtin_dotenv_parse(
    _thread_state: *mut c_void,
    text: Value,
) -> Value {
    let entries = with_registry(|registry| {
        source_value_text_argument(registry, text, "source dotenv.parse text")
            .map(|text| source_dotenv_parse_entries(&text))
    })
    .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| source_build_object_from_pairs(registry, &entries))
}

pub extern "C" fn source_create_class(
    _thread_state: *mut c_void,
    helper_id: u32,
    prototype_key: Value,
    constructor_key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CREATE_CLASS,
        "source class-creation helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let constructor = allocate_source_handle(registry);
        let prototype = allocate_source_handle(registry);
        ensure_object_state(registry, constructor).properties.insert(
            prototype_key,
            SourcePropertyDescriptor::data(prototype, true, false, false),
        );
        ensure_object_state(registry, prototype).properties.insert(
            constructor_key,
            SourcePropertyDescriptor::data(constructor, true, false, true),
        );
        registry.class_prototypes.insert(constructor, prototype);
        constructor
    })
}

pub extern "C" fn source_construct_class(
    _thread_state: *mut c_void,
    helper_id: u32,
    constructor: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS,
        "source class-construction helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let prototype = registry
            .class_prototypes
            .get(&constructor)
            .copied()
            .unwrap_or_else(|| {
                panic!(
                    "source class-construction helper received unknown constructor value 0x{constructor:x}"
                )
            });
        let instance = allocate_source_handle(registry);
        ensure_object_state(registry, instance).prototype = Some(prototype);
        instance
    })
}

pub extern "C" fn source_managed_function_value(
    _thread_state: *mut c_void,
    helper_id: u32,
    function_id: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
        "source managed-function-value helper received unexpected helper id {}",
        helper_id
    );
    let function_id = u32::try_from(function_id).unwrap_or_else(|_| {
        panic!(
            "source managed-function-value helper received non-u32 function id 0x{function_id:x}"
        )
    });
    let entry_address = resolve_bootstrap_managed_function(function_id).unwrap_or_else(|| {
        panic!(
            "source managed-function-value helper referenced unknown managed function {}",
            function_id
        )
    });
    u64::try_from(entry_address)
        .unwrap_or_else(|_| panic!("managed function {} entry address does not fit u64", function_id))
}

pub extern "C" fn source_load_source_global(
    _thread_state: *mut c_void,
    helper_id: u32,
    slot: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL,
        "source global-load helper received unexpected helper id {}",
        helper_id
    );
    let slot = u32::try_from(slot).unwrap_or_else(|_| {
        panic!("source global-load helper received non-u32 slot id 0x{slot:x}")
    });
    with_registry(|registry| registry.globals.get(&slot).copied().unwrap_or(UNDEFINED_VALUE))
}

pub extern "C" fn source_store_source_global(
    _thread_state: *mut c_void,
    helper_id: u32,
    slot: Value,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
        "source global-store helper received unexpected helper id {}",
        helper_id
    );
    let slot = u32::try_from(slot).unwrap_or_else(|_| {
        panic!("source global-store helper received non-u32 slot id 0x{slot:x}")
    });
    with_registry(|registry| {
        registry.globals.insert(slot, value);
    });
    value
}

pub extern "C" fn source_create_vthread(_thread_state: *mut c_void, helper_id: u32) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CREATE_VTHREAD,
        "source VThread constructor helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let handle = allocate_source_handle(registry);
        registry.vthreads.insert(handle, VThread::new());
        ensure_object_state(registry, handle);
        handle
    })
}

pub extern "C" fn source_create_array_buffer(
    _thread_state: *mut c_void,
    helper_id: u32,
    byte_length: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER,
        "source ArrayBuffer constructor helper received unexpected helper id {}",
        helper_id
    );
    let byte_length = decode_non_negative_u64(byte_length, "source ArrayBuffer constructor helper")
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        create_source_array_buffer(registry, byte_length)
            .unwrap_or_else(|message| panic!("source ArrayBuffer constructor helper {message}"))
    })
}

pub extern "C" fn source_create_typed_array(
    thread_state: *mut c_void,
    helper_id: u32,
    kind: Value,
    arg0: Value,
    arg1: Value,
    arg2: Value,
    present_mask: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
        "source typed-array constructor helper received unexpected helper id {}",
        helper_id
    );
    let element_kind = SourceTypedArrayElementKind::from_helper_kind(kind)
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| -> Result<Value, String> {
        if registry.array_buffers.contains_key(&arg0) {
            let byte_offset = if source_helper_argument_present(present_mask, 1) {
                decode_non_negative_u64(arg1, "source typed-array constructor helper byteOffset")?
            } else {
                0
            };
            let element_length = if source_helper_argument_present(present_mask, 2) {
                Some(decode_non_negative_u64(
                    arg2,
                    "source typed-array constructor helper length",
                )?)
            } else {
                None
            };
            create_source_typed_array_view(registry, element_kind, arg0, byte_offset, element_length)
        } else {
            if source_helper_argument_present(present_mask, 1)
                || source_helper_argument_present(present_mask, 2)
            {
                return Err(
                    "source typed-array constructor helper requires an ArrayBuffer first argument when byteOffset or length is supplied"
                        .into(),
                );
            }
            if !source_helper_argument_present(present_mask, 0) {
                return create_source_typed_array_from_length(registry, element_kind, 0);
            }
            if let Some(view) = create_source_typed_array_from_array_like(
                thread_state,
                registry,
                element_kind,
                arg0,
            )? {
                return Ok(view);
            }
            if registry.objects.contains_key(&arg0)
                || registry.array_buffers.contains_key(&arg0)
                || registry.typed_arrays.contains_key(&arg0)
                || registry.data_views.contains_key(&arg0)
                || registry.string_values.contains_key(&arg0)
                || is_heap_reference(arg0)
            {
                return Err(
                    "source typed-array constructor helper expected an ArrayBuffer, a non-negative length, or an array-like source"
                        .into(),
                );
            }
            let element_length =
                decode_non_negative_u64(arg0, "source typed-array constructor helper length")?;
            create_source_typed_array_from_length(registry, element_kind, element_length)
        }
    })
    .unwrap_or_else(|message| panic!("source typed-array constructor helper {message}"))
}

pub extern "C" fn source_create_data_view(
    _thread_state: *mut c_void,
    helper_id: u32,
    buffer: Value,
    byte_offset: Value,
    byte_length: Value,
    present_mask: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW,
        "source DataView constructor helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let byte_offset = if source_helper_argument_present(present_mask, 1) {
            decode_non_negative_u64(byte_offset, "source DataView constructor helper byteOffset")?
        } else {
            0
        };
        let byte_length = if source_helper_argument_present(present_mask, 2) {
            Some(decode_non_negative_u64(
                byte_length,
                "source DataView constructor helper byteLength",
            )?)
        } else {
            None
        };
        create_source_data_view(registry, buffer, byte_offset, byte_length)
    })
    .unwrap_or_else(|message| panic!("source DataView constructor helper {message}"))
}

pub fn source_string_text(value: Value) -> Result<String, String> {
    with_registry(|registry| source_string_value_text(registry, value, "source dynamic-code string"))
}

pub fn source_array_values(value: Value) -> Result<Vec<Value>, String> {
    with_registry(|registry| array_values_snapshot(registry, value))
}

pub fn source_registered_string_literals() -> Vec<(String, u32)> {
    with_registry(|registry| {
        let mut entries = registry
            .string_literal_ids
            .iter()
            .map(|(literal, id)| (literal.clone(), *id))
            .collect::<Vec<_>>();
        entries.sort_by_key(|(_, id)| *id);
        entries
    })
}

pub extern "C" fn source_array_push(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    value_kind: Value,
    value: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH
                | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH
                | SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH
                | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH
        ),
        "source array.push helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let array_policy = registry
            .objects
            .get(&receiver)
            .and_then(source_array_policy_from_state);
        ensure_source_array_helper_matches_policy(
            helper_id,
            array_policy.as_ref(),
            "source array.push helper",
        )
        .unwrap_or_else(|message| panic!("{message}"));
        if let Some(policy) = array_policy.as_ref() {
            let normalized = normalize_specialized_array_value(
                registry,
                policy,
                value_kind as u32,
                value,
            )
            .unwrap_or_else(|message| panic!("source array.push helper {message}"));
            let state = ensure_object_state(registry, receiver);
            let next_length = if let Some(storage) = state.specialized_array.as_mut() {
                push_normalized_array_element(storage, normalized)
                    .unwrap_or_else(|message| panic!("source array.push helper {message}"));
                u32::try_from(specialized_array_len(storage))
                    .expect("source array.push helper length should fit u32")
            } else {
                let next_index = state.array_length.unwrap_or(0);
                let descriptor = normalized_array_descriptor(policy, normalized);
                state.array_elements.insert(next_index, descriptor.value);
                state.array_element_kinds.insert(next_index, descriptor.kind);
                next_index
                    .checked_add(1)
                    .expect("source array.push helper length should not overflow u32")
            };
            state.array_length = Some(next_length);
            return u64::from(next_length);
        }
        let next_index = {
            let length = ensure_array_length_state(registry, receiver).unwrap_or_else(|message| {
                panic!("source array.push helper {message}")
            });
            let next_index = *length;
            *length = length
                .checked_add(1)
                .expect("source array.push helper length should not overflow u32");
            next_index
        };
        let state = ensure_object_state(registry, receiver);
        state.array_elements.insert(next_index, value);
        state.array_element_kinds.insert(next_index, value_kind as u32);
        u64::from(next_index + 1)
    })
}

pub extern "C" fn source_set_array_policy(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    policy_kind: Value,
    policy_aux: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
        "source array policy helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let policy = source_specialized_array_policy_from_runtime(
            registry,
            decode_non_negative_u32(policy_kind, "source array policy kind")
                .unwrap_or_else(|message| panic!("source array policy helper {message}")),
            policy_aux,
        )
        .unwrap_or_else(|message| panic!("source array policy helper {message}"));
        let existing = array_value_descriptors_snapshot(registry, receiver)
            .unwrap_or_else(|message| panic!("source array policy helper {message}"));
        let mut storage = source_specialized_array_storage_from_policy(policy.clone());
        for descriptor in existing {
            let normalized = normalize_specialized_array_value(
                registry,
                &policy,
                descriptor.kind,
                descriptor.value,
            )
            .unwrap_or_else(|message| panic!("source array policy helper {message}"));
            push_normalized_array_element(&mut storage, normalized)
                .unwrap_or_else(|message| panic!("source array policy helper {message}"));
        }
        let state = ensure_object_state(registry, receiver);
        state.array_elements.clear();
        state.array_element_kinds.clear();
        state.array_length = Some(
            u32::try_from(specialized_array_len(&storage))
                .expect("source array policy helper length should fit u32"),
        );
        state.array_policy = Some(policy);
        state.specialized_array = Some(storage);
    });
    receiver
}

pub extern "C" fn source_string_method(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    arg0: Value,
    arg1: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_STRING_CHAR_AT
                | SOURCE_RUNTIME_HELPER_STRING_SLICE
                | SOURCE_RUNTIME_HELPER_STRING_SUBSTRING
                | SOURCE_RUNTIME_HELPER_STRING_INCLUDES
                | SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH
                | SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH
                | SOURCE_RUNTIME_HELPER_STRING_INDEX_OF
                | SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE
                | SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE
                | SOURCE_RUNTIME_HELPER_STRING_TRIM
        ),
        "source string method helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let text = source_string_value_text(registry, receiver, "source string builtin receiver")
            .unwrap_or_else(|message| panic!("{message}"));
        let chars = text.chars().collect::<Vec<_>>();
        let len = chars.len();
        match helper_id {
            SOURCE_RUNTIME_HELPER_STRING_CHAR_AT => {
                let index = source_normalize_non_negative_index(source_optional_index(arg0, 0), len);
                let result = chars
                    .get(index)
                    .map(|ch| ch.to_string())
                    .unwrap_or_default();
                create_source_string_value(registry, result)
            }
            SOURCE_RUNTIME_HELPER_STRING_SLICE => {
                let start = source_normalize_slice_index(source_optional_index(arg0, 0), len);
                let end = if arg1 == UNDEFINED_VALUE {
                    len
                } else {
                    source_normalize_slice_index(source_optional_index(arg1, len as i64), len)
                };
                let result = if end < start {
                    String::new()
                } else {
                    source_chars_to_string(&chars, start, end)
                };
                create_source_string_value(registry, result)
            }
            SOURCE_RUNTIME_HELPER_STRING_SUBSTRING => {
                let start = source_normalize_non_negative_index(source_optional_index(arg0, 0), len);
                let end = if arg1 == UNDEFINED_VALUE {
                    len
                } else {
                    source_normalize_non_negative_index(
                        source_optional_index(arg1, len as i64),
                        len,
                    )
                };
                let (start, end) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                create_source_string_value(registry, source_chars_to_string(&chars, start, end))
            }
            SOURCE_RUNTIME_HELPER_STRING_INCLUDES => {
                let needle = source_value_string_coercion(
                    registry,
                    arg0,
                    "source string.includes searchString",
                );
                let start = source_normalize_non_negative_index(source_optional_index(arg1, 0), len);
                let haystack = source_chars_to_string(&chars, start, len);
                u64::from(haystack.contains(&needle))
            }
            SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH => {
                let needle = source_value_string_coercion(
                    registry,
                    arg0,
                    "source string.startsWith searchString",
                );
                let start = source_normalize_non_negative_index(source_optional_index(arg1, 0), len);
                let haystack = source_chars_to_string(&chars, start, len);
                u64::from(haystack.starts_with(&needle))
            }
            SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH => {
                let needle = source_value_string_coercion(
                    registry,
                    arg0,
                    "source string.endsWith searchString",
                );
                let end = if arg1 == UNDEFINED_VALUE {
                    len
                } else {
                    source_normalize_non_negative_index(
                        source_optional_index(arg1, len as i64),
                        len,
                    )
                };
                let haystack = source_chars_to_string(&chars, 0, end);
                u64::from(haystack.ends_with(&needle))
            }
            SOURCE_RUNTIME_HELPER_STRING_INDEX_OF => {
                let needle = source_value_string_coercion(
                    registry,
                    arg0,
                    "source string.indexOf searchString",
                );
                let start = source_normalize_non_negative_index(source_optional_index(arg1, 0), len);
                let haystack = source_chars_to_string(&chars, start, len);
                let index = haystack
                    .find(&needle)
                    .map(|byte_index| start + haystack[..byte_index].chars().count())
                    .map(|index| i64_to_source_value(index as i64))
                    .unwrap_or_else(|| i64_to_source_value(-1));
                index
            }
            SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE => {
                create_source_string_value(registry, text.to_lowercase())
            }
            SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE => {
                create_source_string_value(registry, text.to_uppercase())
            }
            SOURCE_RUNTIME_HELPER_STRING_TRIM => {
                create_source_string_value(registry, text.trim().to_string())
            }
            _ => unreachable!("validated source string method helper id"),
        }
    })
}

pub extern "C" fn source_array_method(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    arg0: Value,
    arg1: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_ARRAY_POP
                | SOURCE_RUNTIME_HELPER_ARRAY_JOIN
                | SOURCE_RUNTIME_HELPER_ARRAY_SLICE
                | SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES
                | SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF
        ),
        "source array method helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| match helper_id {
        SOURCE_RUNTIME_HELPER_ARRAY_POP => {
            let index = {
                let length = ensure_array_length_state(registry, receiver)
                    .unwrap_or_else(|message| panic!("source array.pop helper {message}"));
                if *length == 0 {
                    return UNDEFINED_VALUE;
                }
                *length -= 1;
                *length
            };
            let state = ensure_object_state(registry, receiver);
            if let Some(storage) = state.specialized_array.as_mut() {
                return match storage {
                    SourceSpecializedArrayStorage::Number(values) => values
                        .pop()
                        .map(f64_to_source_number_value)
                        .unwrap_or(UNDEFINED_VALUE),
                    SourceSpecializedArrayStorage::String(values) => {
                        values.pop().unwrap_or(UNDEFINED_VALUE)
                    }
                    SourceSpecializedArrayStorage::Boolean(values) => {
                        packed_boolean_pop(values).map(source_boolean_to_value).unwrap_or(UNDEFINED_VALUE)
                    }
                    SourceSpecializedArrayStorage::ExactObject { values, .. } => {
                        values.pop().unwrap_or(UNDEFINED_VALUE)
                    }
                };
            }
            state.array_element_kinds.remove(&index);
            state.array_elements.remove(&index).unwrap_or(UNDEFINED_VALUE)
        }
        SOURCE_RUNTIME_HELPER_ARRAY_JOIN => {
            let values = array_value_descriptors_snapshot(registry, receiver)
                .unwrap_or_else(|message| panic!("source array.join helper {message}"));
            let separator = if arg0 == UNDEFINED_VALUE {
                ",".to_string()
            } else {
                source_value_string_coercion(registry, arg0, "source array.join separator")
            };
            let joined = values
                .into_iter()
                .map(|descriptor| {
                    if matches!(descriptor.kind, SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC)
                        && matches!(descriptor.value, UNDEFINED_VALUE | NULL_VALUE)
                    {
                        String::new()
                    } else {
                        source_descriptor_string_coercion(
                            registry,
                            descriptor,
                            "source array.join element",
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(&separator);
            create_source_string_value(registry, joined)
        }
        SOURCE_RUNTIME_HELPER_ARRAY_SLICE => {
            let values = array_value_descriptors_snapshot(registry, receiver)
                .unwrap_or_else(|message| panic!("source array.slice helper {message}"));
            let len = values.len();
            let start = source_normalize_slice_index(source_optional_index(arg0, 0), len);
            let end = if arg1 == UNDEFINED_VALUE {
                len
            } else {
                source_normalize_slice_index(source_optional_index(arg1, len as i64), len)
            };
            let slice = if end < start {
                Vec::new()
            } else {
                values[start..end].to_vec()
            };
            create_source_array_from_descriptors(registry, &slice)
        }
        SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES => {
            let values = array_values_snapshot(registry, receiver)
                .unwrap_or_else(|message| panic!("source array.includes helper {message}"));
            let start =
                source_normalize_non_negative_index(source_optional_index(arg1, 0), values.len());
            u64::from(
                values[start..]
                    .iter()
                    .any(|value| source_values_strict_equal(registry, *value, arg0)),
            )
        }
        SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF => {
            let values = array_values_snapshot(registry, receiver)
                .unwrap_or_else(|message| panic!("source array.indexOf helper {message}"));
            let start =
                source_normalize_non_negative_index(source_optional_index(arg1, 0), values.len());
            values[start..]
                .iter()
                .position(|value| source_values_strict_equal(registry, *value, arg0))
                .map(|index| i64_to_source_value((start + index) as i64))
                .unwrap_or_else(|| i64_to_source_value(-1))
        }
        _ => unreachable!("validated source array method helper id"),
    })
}

fn dispatch_source_indirect_call(
    thread_state: *mut c_void,
    callee: Value,
    args: &[Value],
) -> Result<Value, String> {
    let entry_address = usize::try_from(callee).map_err(|_| {
        format!(
            "source vthread.run callee 0x{callee:x} does not fit usize on this host"
        )
    })?;
    Ok(call_dynamic_value_function(entry_address, thread_state, args))
}

fn submit_source_vthread_run(receiver: Value, callee: Value, args: Vec<Value>) -> Value {
    let vthread = with_registry(|registry| registry.vthreads.get(&receiver).cloned())
        .unwrap_or_else(|| {
            panic!(
                "source vthread.run helper received unknown vthread handle 0x{receiver:x}"
            )
        });
    let task_owner = vthread.clone();
    let task = vthread
        .run(move || {
            with_current_source_vthread(Some(task_owner.clone()), || {
                with_source_runtime_thread("ts4-source-vthread-task", |thread_state| {
                    dispatch_source_indirect_call(thread_state, callee, &args)
                })
            })
            .and_then(|result| result)
            .map_err(VThreadError::rejected)
        })
        .unwrap_or_else(|error| {
            panic!(
                "source vthread.run helper failed to submit task on 0x{receiver:x}: {error}"
            )
        });
    with_registry(|registry| {
        register_async_handle(
            registry,
            SourceAsyncHandleState::PendingTask(SourceTaskAsyncState {
                task: Some(task),
                in_progress: false,
                driver_started: false,
                dependents: Vec::new(),
                callbacks: Vec::new(),
            }),
        )
    })
}

pub extern "C" fn source_vthread_run_array(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    callee: Value,
    args: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
        "source vthread.run array helper received unexpected helper id {}",
        helper_id
    );
    let args = with_registry(|registry| {
        array_values_snapshot(registry, args)
            .unwrap_or_else(|message| panic!("source vthread.run array helper {message}"))
    });
    submit_source_vthread_run(receiver, callee, args)
}

pub extern "C" fn source_promise_all(
    _thread_state: *mut c_void,
    helper_id: u32,
    values: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_PROMISE_ALL,
        "source Promise.all helper received unexpected helper id {}",
        helper_id
    );
    let handles = with_registry(|registry| {
        array_values_snapshot(registry, values)
            .unwrap_or_else(|message| panic!("source Promise.all helper {message}"))
    });
    with_registry(|registry| {
        register_async_handle(
            registry,
            SourceAsyncHandleState::PendingAll(SourceAllAsyncState {
                handles,
                in_progress: false,
                driver_started: false,
                dependents: Vec::new(),
                callbacks: Vec::new(),
            }),
        )
    })
}

pub extern "C" fn source_await_value(
    _thread_state: *mut c_void,
    helper_id: u32,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_AWAIT_VALUE,
        "source await helper received unexpected helper id {}",
        helper_id
    );
    resolve_source_awaitable(value)
        .unwrap_or_else(|message| panic!("source await helper {message}"))
}

pub extern "C" fn source_register_compiled_async(
    _thread_state: *mut c_void,
    helper_id: u32,
    activation: Value,
    inner_function_id: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
        "source compiled async registration helper received unexpected helper id {}",
        helper_id
    );
    let inner_function_id = decode_non_negative_u32(
        inner_function_id,
        "source compiled async inner function id",
    )
    .unwrap_or_else(|message| panic!("source compiled async registration helper {message}"));
    register_compiled_async_activation_internal(activation, inner_function_id)
        .unwrap_or_else(|message| panic!("source compiled async registration helper {message}"))
}

pub extern "C" fn source_process_compiled_async(
    _thread_state: *mut c_void,
    helper_id: u32,
    activation: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
        "source compiled async post-call helper received unexpected helper id {}",
        helper_id
    );
    process_compiled_async_post_call_internal(activation)
        .unwrap_or_else(|message| panic!("source compiled async post-call helper {message}"))
}

pub extern "C" fn source_settle_compiled_async_fulfill(
    _thread_state: *mut c_void,
    helper_id: u32,
    activation: Value,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
        "source compiled async fulfill helper received unexpected helper id {}",
        helper_id
    );
    settle_compiled_async_result_for_activation(activation, Ok(value))
        .unwrap_or_else(|message| panic!("source compiled async fulfill helper {message}"));
    value
}

pub extern "C" fn source_settle_compiled_async_reject(
    _thread_state: *mut c_void,
    helper_id: u32,
    activation: Value,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT,
        "source compiled async reject helper received unexpected helper id {}",
        helper_id
    );
    settle_compiled_async_result_for_activation(activation, Err(value))
        .unwrap_or_else(|message| panic!("source compiled async reject helper {message}"));
    value
}

pub extern "C" fn source_invalid_compiled_async_resume(
    _thread_state: *mut c_void,
    helper_id: u32,
    activation: Value,
    resume_kind: Value,
    resume_point: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME,
        "source compiled async invalid-resume helper received unexpected helper id {}",
        helper_id
    );
    reject_compiled_async_activation_message(
        activation,
        format!(
            "source compiled async activation 0x{activation:x} resumed with invalid state kind {} at point {}",
            i64::from_ne_bytes(resume_kind.to_ne_bytes()),
            i64::from_ne_bytes(resume_point.to_ne_bytes())
        ),
    );
    UNDEFINED_VALUE
}

fn ensure_object_state(
    registry: &mut SourceHelperRegistry,
    object: Value,
) -> &mut SourceHelperObjectState {
    registry.objects.entry(object).or_default()
}

fn string_literal_id(registry: &SourceHelperRegistry, literal: &str) -> Option<Value> {
    registry
        .string_literal_ids
        .get(literal)
        .copied()
        .map(u64::from)
}

fn key_matches_string_literal(
    registry: &SourceHelperRegistry,
    key: Value,
    literal: &str,
) -> bool {
    string_literal_id(registry, literal) == Some(key)
}

fn source_property_key_text(registry: &SourceHelperRegistry, key: Value) -> Option<String> {
    registry
        .string_literals
        .get(&(key as u32))
        .cloned()
        .or_else(|| registry.string_values.get(&key).cloned())
}

fn compiler_intrinsic_field_for_key(
    registry: &SourceHelperRegistry,
    object: Value,
    key: Value,
) -> Option<(u32, Value)> {
    let key_text = source_property_key_text(registry, key)?;
    let snapshot = snapshot_compiler_intrinsic_object(object)?;
    let layout = snapshot.layout.as_ref()?;
    let field = layout.fields.iter().find(|field| field.name == key_text)?;
    Some((
        field.field_id,
        snapshot
            .locations
            .get(&CompilerIntrinsicLocation::Field(field.field_id))
            .copied()
            .unwrap_or(UNDEFINED_VALUE),
    ))
}

fn numeric_array_index_key(key: Value) -> Option<u32> {
    let index = decode_non_negative_u32(key, "source array-index key").ok()?;
    (index < SOURCE_NAMED_PROPERTY_ID_BASE).then_some(index)
}

fn array_length_for_receiver(registry: &SourceHelperRegistry, receiver: Value) -> Option<u32> {
    registry
        .objects
        .get(&receiver)
        .and_then(|state| state.array_length)
        .or_else(|| {
            snapshot_compiler_intrinsic_object(receiver).and_then(|snapshot| {
                (snapshot.family == CompilerIntrinsicObjectFamily::Array).then_some(0)
            })
        })
}

fn typed_array_length_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<u32> {
    registry
        .typed_arrays
        .get(&receiver)
        .map(|state| state.element_length)
}

fn typed_array_byte_length_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<u64> {
    registry.typed_arrays.get(&receiver).map(|state| state.byte_length)
}

fn typed_array_byte_offset_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<u64> {
    registry.typed_arrays.get(&receiver).map(|state| state.byte_offset)
}

fn data_view_byte_length_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<u64> {
    registry.data_views.get(&receiver).map(|state| state.byte_length)
}

fn data_view_byte_offset_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<u64> {
    registry.data_views.get(&receiver).map(|state| state.byte_offset)
}

fn data_view_buffer_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<Value> {
    registry.data_views.get(&receiver).map(|state| state.buffer)
}

fn typed_array_buffer_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<Value> {
    registry.typed_arrays.get(&receiver).map(|state| state.buffer)
}

fn array_buffer_byte_length_for_receiver(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Option<u64> {
    registry
        .array_buffers
        .get(&receiver)
        .map(|state| u64::try_from(state.bytes.len()).expect("source array buffer length should fit u64"))
}

fn ensure_array_length_state(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
) -> Result<&mut u32, String> {
    if array_length_for_receiver(registry, receiver).is_none() {
        return Err(format!(
            "source array helper expected an array receiver, got 0x{receiver:x}"
        ));
    }
    let state = ensure_object_state(registry, receiver);
    Ok(state.array_length.get_or_insert(0))
}

fn register_async_handle(
    registry: &mut SourceHelperRegistry,
    state: SourceAsyncHandleState,
) -> Value {
    let handle = allocate_source_handle(registry);
    registry
        .async_values
        .insert(handle, Arc::new(SourceAsyncHandleEntry::new(state)));
    handle
}

fn register_async_entry_at_value(
    registry: &mut SourceHelperRegistry,
    value: Value,
    state: SourceAsyncHandleState,
) -> Arc<SourceAsyncHandleEntry> {
    let entry = Arc::new(SourceAsyncHandleEntry::new(state));
    registry.async_values.insert(value, entry.clone());
    entry
}

fn create_source_string_value(
    registry: &mut SourceHelperRegistry,
    value: impl Into<String>,
) -> Value {
    let value = value.into();
    let handle = allocate_source_handle(registry);
    registry.string_values.insert(handle, value);
    handle
}

fn source_string_value_text(
    registry: &SourceHelperRegistry,
    value: Value,
    context: &str,
) -> Result<String, String> {
    registry
        .string_values
        .get(&value)
        .cloned()
        .ok_or_else(|| format!("{context} expected a source string value, got 0x{value:x}"))
}

fn specialized_array_len(storage: &SourceSpecializedArrayStorage) -> usize {
    match storage {
        SourceSpecializedArrayStorage::Number(values) => values.len(),
        SourceSpecializedArrayStorage::String(values) => values.len(),
        SourceSpecializedArrayStorage::Boolean(values) => values.len,
        SourceSpecializedArrayStorage::ExactObject { values, .. } => values.len(),
    }
}

fn specialized_array_policy(storage: &SourceSpecializedArrayStorage) -> SourceSpecializedArrayPolicy {
    match storage {
        SourceSpecializedArrayStorage::Number(_) => SourceSpecializedArrayPolicy::Number,
        SourceSpecializedArrayStorage::String(_) => SourceSpecializedArrayPolicy::String,
        SourceSpecializedArrayStorage::Boolean(_) => SourceSpecializedArrayPolicy::Boolean,
        SourceSpecializedArrayStorage::ExactObject { debug_name, .. } => {
            SourceSpecializedArrayPolicy::ExactObject(debug_name.clone())
        }
    }
}

fn specialized_array_descriptor(
    storage: &SourceSpecializedArrayStorage,
    index: u32,
) -> Option<SourceValueDescriptor> {
    let index = usize::try_from(index).ok()?;
    match storage {
        SourceSpecializedArrayStorage::Number(values) => values.get(index).copied().map(|value| {
            SourceValueDescriptor {
                kind: SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64,
                value: f64_to_source_number_value(value),
            }
        }),
        SourceSpecializedArrayStorage::String(values) => values.get(index).copied().map(|value| {
            SourceValueDescriptor {
                kind: SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE,
                value,
            }
        }),
        SourceSpecializedArrayStorage::Boolean(values) => {
            packed_boolean_get(values, index).map(|value| SourceValueDescriptor {
                kind: SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN,
                value: source_boolean_to_value(value),
            })
        }
        SourceSpecializedArrayStorage::ExactObject { values, .. } => {
            values.get(index).copied().map(SourceValueDescriptor::dynamic)
        }
    }
}

fn push_normalized_array_element(
    storage: &mut SourceSpecializedArrayStorage,
    value: SourceNormalizedArrayElement,
) -> Result<(), String> {
    match (storage, value) {
        (SourceSpecializedArrayStorage::Number(values), SourceNormalizedArrayElement::Number(value)) => {
            values.push(value);
            Ok(())
        }
        (SourceSpecializedArrayStorage::String(values), SourceNormalizedArrayElement::Handle(value)) => {
            values.push(value);
            Ok(())
        }
        (SourceSpecializedArrayStorage::Boolean(values), SourceNormalizedArrayElement::Boolean(value)) => {
            packed_boolean_push(values, value);
            Ok(())
        }
        (
            SourceSpecializedArrayStorage::ExactObject { values, .. },
            SourceNormalizedArrayElement::Handle(value),
        ) => {
            values.push(value);
            Ok(())
        }
        (SourceSpecializedArrayStorage::Number(_), SourceNormalizedArrayElement::Handle(_)) => {
            Err("typed number[] array received a non-number element".to_string())
        }
        (SourceSpecializedArrayStorage::String(_), SourceNormalizedArrayElement::Number(_)) => {
            Err("typed string[] array received a non-string element".to_string())
        }
        (SourceSpecializedArrayStorage::Boolean(_), SourceNormalizedArrayElement::Number(_)) => {
            Err("typed boolean[] array received a non-boolean element".to_string())
        }
        (SourceSpecializedArrayStorage::Boolean(_), SourceNormalizedArrayElement::Handle(_)) => {
            Err("typed boolean[] array received a non-boolean element".to_string())
        }
        (SourceSpecializedArrayStorage::Number(_), SourceNormalizedArrayElement::Boolean(_)) => {
            Err("typed number[] array received a non-number element".to_string())
        }
        (SourceSpecializedArrayStorage::String(_), SourceNormalizedArrayElement::Boolean(_)) => {
            Err("typed string[] array received a non-string element".to_string())
        }
        (SourceSpecializedArrayStorage::ExactObject { .. }, SourceNormalizedArrayElement::Boolean(_)) => {
            Err("typed object[] array received a non-object element".to_string())
        }
        (SourceSpecializedArrayStorage::ExactObject { .. }, SourceNormalizedArrayElement::Number(_)) => {
            Err("typed object[] array received a non-object element".to_string())
        }
    }
}

fn store_normalized_array_element(
    storage: &mut SourceSpecializedArrayStorage,
    index: u32,
    value: SourceNormalizedArrayElement,
) -> Result<(), String> {
    let index = usize::try_from(index)
        .map_err(|_| format!("specialized source array index {} does not fit usize", index))?;
    match (storage, value) {
        (SourceSpecializedArrayStorage::Number(values), SourceNormalizedArrayElement::Number(value)) => {
            store_dense_specialized_element(values, index, value)
        }
        (SourceSpecializedArrayStorage::String(values), SourceNormalizedArrayElement::Handle(value)) => {
            store_dense_specialized_element(values, index, value)
        }
        (SourceSpecializedArrayStorage::Boolean(values), SourceNormalizedArrayElement::Boolean(value)) => {
            store_packed_boolean_element(values, index, value)
        }
        (
            SourceSpecializedArrayStorage::ExactObject { values, .. },
            SourceNormalizedArrayElement::Handle(value),
        ) => store_dense_specialized_element(values, index, value),
        (SourceSpecializedArrayStorage::Number(_), _) => {
            Err("typed number[] array received a non-number element".to_string())
        }
        (SourceSpecializedArrayStorage::String(_), _) => {
            Err("typed string[] array received a non-string element".to_string())
        }
        (SourceSpecializedArrayStorage::Boolean(_), _) => {
            Err("typed boolean[] array received a non-boolean element".to_string())
        }
        (SourceSpecializedArrayStorage::ExactObject { .. }, _) => {
            Err("typed object[] array received a non-object element".to_string())
        }
    }
}

fn store_dense_specialized_element<T>(
    values: &mut Vec<T>,
    index: usize,
    value: T,
) -> Result<(), String> {
    if index > values.len() {
        return Err(format!(
            "specialized source array cannot create a hole at index {}",
            index
        ));
    }
    if index == values.len() {
        values.push(value);
    } else {
        values[index] = value;
    }
    Ok(())
}

fn packed_boolean_bit(index: usize) -> (usize, u8) {
    let byte_index = index / 8;
    let bit_index = 7 - (index % 8);
    (byte_index, 1u8 << bit_index)
}

fn packed_boolean_get(values: &SourcePackedBooleanArray, index: usize) -> Option<bool> {
    if index >= values.len {
        return None;
    }
    let (byte_index, mask) = packed_boolean_bit(index);
    values.bytes.get(byte_index).map(|byte| (*byte & mask) != 0)
}

fn packed_boolean_push(values: &mut SourcePackedBooleanArray, value: bool) {
    let (byte_index, mask) = packed_boolean_bit(values.len);
    if byte_index == values.bytes.len() {
        values.bytes.push(0);
    }
    if value {
        values.bytes[byte_index] |= mask;
    } else {
        values.bytes[byte_index] &= !mask;
    }
    values.len += 1;
}

fn store_packed_boolean_element(
    values: &mut SourcePackedBooleanArray,
    index: usize,
    value: bool,
) -> Result<(), String> {
    if index > values.len {
        return Err(format!(
            "specialized source array cannot create a hole at index {}",
            index
        ));
    }
    if index == values.len {
        packed_boolean_push(values, value);
        return Ok(());
    }
    let (byte_index, mask) = packed_boolean_bit(index);
    if value {
        values.bytes[byte_index] |= mask;
    } else {
        values.bytes[byte_index] &= !mask;
    }
    Ok(())
}

fn packed_boolean_pop(values: &mut SourcePackedBooleanArray) -> Option<bool> {
    if values.len == 0 {
        return None;
    }
    let index = values.len - 1;
    let (byte_index, mask) = packed_boolean_bit(index);
    let value = (values.bytes[byte_index] & mask) != 0;
    values.bytes[byte_index] &= !mask;
    values.len -= 1;
    if values.len == 0 {
        values.bytes.clear();
    } else if values.len % 8 == 0 {
        values.bytes.pop();
    }
    Some(value)
}

fn source_boolean_to_value(value: bool) -> Value {
    u64::from(value)
}

fn source_specialized_array_storage_from_policy(
    policy: SourceSpecializedArrayPolicy,
) -> SourceSpecializedArrayStorage {
    match policy {
        SourceSpecializedArrayPolicy::Number => SourceSpecializedArrayStorage::Number(Vec::new()),
        SourceSpecializedArrayPolicy::String => SourceSpecializedArrayStorage::String(Vec::new()),
        SourceSpecializedArrayPolicy::Boolean => {
            SourceSpecializedArrayStorage::Boolean(SourcePackedBooleanArray::default())
        }
        SourceSpecializedArrayPolicy::ExactObject(debug_name) => {
            SourceSpecializedArrayStorage::ExactObject {
                debug_name,
                values: Vec::new(),
            }
        }
    }
}

fn source_specialized_array_policy_from_runtime(
    registry: &SourceHelperRegistry,
    policy_kind: u32,
    policy_aux: Value,
) -> Result<SourceSpecializedArrayPolicy, String> {
    match policy_kind {
        SOURCE_ARRAY_POLICY_NUMBER => Ok(SourceSpecializedArrayPolicy::Number),
        SOURCE_ARRAY_POLICY_STRING => Ok(SourceSpecializedArrayPolicy::String),
        SOURCE_ARRAY_POLICY_BOOLEAN => Ok(SourceSpecializedArrayPolicy::Boolean),
        SOURCE_ARRAY_POLICY_EXACT_OBJECT => Ok(SourceSpecializedArrayPolicy::ExactObject(
            source_string_value_text(
                registry,
                policy_aux,
                "source typed object[] array policy class name",
            )?,
        )),
        other => Err(format!("unsupported source array policy kind {other}")),
    }
}

fn source_array_helper_lane(helper_id: u32) -> Option<SourceTypedArrayHelperLane> {
    match helper_id {
        SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
        | SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH => Some(SourceTypedArrayHelperLane::Number),
        SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
        | SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH => Some(SourceTypedArrayHelperLane::String),
        SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
        | SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH => Some(SourceTypedArrayHelperLane::Boolean),
        _ => None,
    }
}

fn source_array_policy_from_state(
    state: &SourceHelperObjectState,
) -> Option<SourceSpecializedArrayPolicy> {
    state.array_policy.clone().or_else(|| {
        state
            .specialized_array
            .as_ref()
            .map(specialized_array_policy)
    })
}

fn ensure_source_array_helper_matches_policy(
    helper_id: u32,
    policy: Option<&SourceSpecializedArrayPolicy>,
    helper_name: &str,
) -> Result<(), String> {
    let Some(expected_lane) = source_array_helper_lane(helper_id) else {
        return Ok(());
    };
    let matches = match (expected_lane, policy) {
        (SourceTypedArrayHelperLane::Number, Some(SourceSpecializedArrayPolicy::Number)) => true,
        (SourceTypedArrayHelperLane::String, Some(SourceSpecializedArrayPolicy::String)) => true,
        (SourceTypedArrayHelperLane::Boolean, Some(SourceSpecializedArrayPolicy::Boolean)) => true,
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(format!(
            "{helper_name} received a receiver without the expected typed source-array policy"
        ))
    }
}

fn normalized_array_descriptor(
    policy: &SourceSpecializedArrayPolicy,
    value: SourceNormalizedArrayElement,
) -> SourceValueDescriptor {
    match (policy, value) {
        (SourceSpecializedArrayPolicy::Number, SourceNormalizedArrayElement::Number(value)) => {
            SourceValueDescriptor {
                kind: SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64,
                value: f64_to_source_number_value(value),
            }
        }
        (SourceSpecializedArrayPolicy::String, SourceNormalizedArrayElement::Handle(value)) => {
            SourceValueDescriptor {
                kind: SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE,
                value,
            }
        }
        (SourceSpecializedArrayPolicy::Boolean, SourceNormalizedArrayElement::Boolean(value)) => {
            SourceValueDescriptor {
                kind: SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN,
                value: source_boolean_to_value(value),
            }
        }
        (
            SourceSpecializedArrayPolicy::ExactObject(_),
            SourceNormalizedArrayElement::Handle(value),
        ) => SourceValueDescriptor::dynamic(value),
        (SourceSpecializedArrayPolicy::Number, _) => {
            panic!("typed number[] array normalized to a non-number descriptor")
        }
        (SourceSpecializedArrayPolicy::String, _) => {
            panic!("typed string[] array normalized to a non-string descriptor")
        }
        (SourceSpecializedArrayPolicy::Boolean, _) => {
            panic!("typed boolean[] array normalized to a non-boolean descriptor")
        }
        (SourceSpecializedArrayPolicy::ExactObject(_), _) => {
            panic!("typed object[] array normalized to a non-object descriptor")
        }
    }
}

fn source_dynamic_number_value_to_f64(
    registry: &SourceHelperRegistry,
    value: Value,
) -> Option<f64> {
    if matches!(value, UNDEFINED_VALUE | NULL_VALUE | TRUE_VALUE | FALSE_VALUE)
        || registry.string_values.contains_key(&value)
        || registry_contains_runtime_value(registry, value)
    {
        return None;
    }
    Some(source_dynamic_value_to_f64(value))
}

fn source_dynamic_boolean_value(value: Value) -> Option<bool> {
    match value {
        0 | FALSE_VALUE => Some(false),
        1 | TRUE_VALUE => Some(true),
        _ => None,
    }
}

fn source_exact_object_debug_name(value: Value) -> Option<String> {
    snapshot_compiler_intrinsic_object(value)
        .and_then(|snapshot| snapshot.layout.map(|layout| layout.debug_name))
}

fn normalize_specialized_array_value(
    registry: &SourceHelperRegistry,
    policy: &SourceSpecializedArrayPolicy,
    value_kind: u32,
    value: Value,
) -> Result<SourceNormalizedArrayElement, String> {
    match policy {
        SourceSpecializedArrayPolicy::Number => match value_kind {
            SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_F64 => {
                Ok(SourceNormalizedArrayElement::Number(source_number_value_to_f64(value)))
            }
            SOURCE_CONSOLE_LOG_ARG_KIND_NUMBER_I32 => {
                Ok(SourceNormalizedArrayElement::Number(source_value_to_i64(value) as f64))
            }
            SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => source_dynamic_number_value_to_f64(registry, value)
                .map(SourceNormalizedArrayElement::Number)
                .ok_or_else(|| "typed number[] array received a non-number any value".to_string()),
            _ => Err("typed number[] array received a non-number element".to_string()),
        },
        SourceSpecializedArrayPolicy::String => match value_kind {
            SOURCE_CONSOLE_LOG_ARG_KIND_STRING_VALUE => Ok(SourceNormalizedArrayElement::Handle(value)),
            SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC if registry.string_values.contains_key(&value) => {
                Ok(SourceNormalizedArrayElement::Handle(value))
            }
            _ => Err("typed string[] array received a non-string element".to_string()),
        },
        SourceSpecializedArrayPolicy::Boolean => match value_kind {
            SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN => {
                Ok(SourceNormalizedArrayElement::Boolean(source_truthy(value)))
            }
            SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC => source_dynamic_boolean_value(value)
                .map(SourceNormalizedArrayElement::Boolean)
                .ok_or_else(|| "typed boolean[] array received a non-boolean any value".to_string()),
            _ => Err("typed boolean[] array received a non-boolean element".to_string()),
        },
        SourceSpecializedArrayPolicy::ExactObject(expected_debug_name) => {
            let Some(actual_debug_name) = source_exact_object_debug_name(value) else {
                return Err(format!(
                    "typed {}[] array received a non-matching value",
                    expected_debug_name
                ));
            };
            if actual_debug_name != *expected_debug_name {
                return Err(format!(
                    "typed {}[] array received {}",
                    expected_debug_name, actual_debug_name
                ));
            }
            Ok(SourceNormalizedArrayElement::Handle(value))
        }
    }
}

fn materialize_specialized_array_to_generic(state: &mut SourceHelperObjectState) {
    let Some(storage) = state.specialized_array.take() else {
        return;
    };
    state.array_elements.clear();
    state.array_element_kinds.clear();
    let length = specialized_array_len(&storage);
    for index in 0..u32::try_from(length).expect("specialized source array length should fit u32") {
        let descriptor = specialized_array_descriptor(&storage, index)
            .expect("specialized source array descriptor should exist for materialized index");
        state.array_elements.insert(index, descriptor.value);
        state.array_element_kinds.insert(index, descriptor.kind);
    }
    state.array_length = Some(
        u32::try_from(length).expect("specialized source array length should fit u32"),
    );
}

fn create_source_array_from_values(
    registry: &mut SourceHelperRegistry,
    values: &[Value],
) -> Value {
    let descriptors = values
        .iter()
        .copied()
        .map(SourceValueDescriptor::dynamic)
        .collect::<Vec<_>>();
    create_source_array_from_descriptors(registry, &descriptors)
}

fn create_source_array_from_descriptors(
    registry: &mut SourceHelperRegistry,
    values: &[SourceValueDescriptor],
) -> Value {
    let array = allocate_source_handle(registry);
    let state = ensure_object_state(registry, array);
    state.array_length = Some(
        u32::try_from(values.len()).expect("source array helper result length should fit u32"),
    );
    state.array_element_kinds.clear();
    state.array_policy = None;
    state.specialized_array = None;
    for (index, descriptor) in values.iter().enumerate() {
        let index = u32::try_from(index).expect("source array helper index should fit u32");
        state.array_elements.insert(
            index,
            descriptor.value,
        );
        state.array_element_kinds.insert(index, descriptor.kind);
    }
    array
}

fn array_value_descriptor(
    registry: &SourceHelperRegistry,
    receiver: Value,
    index: u32,
) -> SourceValueDescriptor {
    if let Some(descriptor) = registry
        .objects
        .get(&receiver)
        .and_then(|state| state.specialized_array.as_ref())
        .and_then(|storage| specialized_array_descriptor(storage, index))
    {
        return descriptor;
    }
    let value = registry
        .objects
        .get(&receiver)
        .and_then(|state| state.array_elements.get(&index).copied())
        .unwrap_or(UNDEFINED_VALUE);
    let kind = registry
        .objects
        .get(&receiver)
        .and_then(|state| state.array_element_kinds.get(&index).copied())
        .unwrap_or(SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC);
    SourceValueDescriptor { kind, value }
}

fn array_value_descriptors_snapshot(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Result<Vec<SourceValueDescriptor>, String> {
    let length = array_length_for_receiver(registry, receiver)
        .ok_or_else(|| format!("source array helper expected an array receiver, got 0x{receiver:x}"))?;
    let mut values = Vec::with_capacity(length as usize);
    for index in 0..length {
        values.push(array_value_descriptor(registry, receiver, index));
    }
    Ok(values)
}

fn create_source_array_buffer(
    registry: &mut SourceHelperRegistry,
    byte_length: u64,
) -> Result<Value, String> {
    let byte_length = usize::try_from(byte_length).map_err(|_| {
        format!(
            "source ArrayBuffer helper byte length {} does not fit usize on this host",
            byte_length
        )
    })?;
    let buffer = allocate_source_handle(registry);
    registry.array_buffers.insert(
        buffer,
        SourceArrayBufferState {
            bytes: vec![0; byte_length],
            flags: 0,
            store_epoch: 1,
        },
    );
    ensure_object_state(registry, buffer);
    Ok(buffer)
}

fn create_source_typed_array_view(
    registry: &mut SourceHelperRegistry,
    element_kind: SourceTypedArrayElementKind,
    buffer: Value,
    byte_offset: u64,
    explicit_element_length: Option<u64>,
) -> Result<Value, String> {
    let (buffer_byte_length, observed_epoch) = registry
        .array_buffers
        .get(&buffer)
        .map(|state| {
            (
                u64::try_from(state.bytes.len())
                    .expect("source array buffer length should fit u64"),
                state.store_epoch,
            )
        })
        .ok_or_else(|| {
        format!(
            "source typed-array helper expected an ArrayBuffer receiver, got 0x{buffer:x}"
        )
    })?;
    let element_size = element_kind.element_size();
    if byte_offset > buffer_byte_length {
        return Err(format!(
            "source typed-array helper byteOffset {} exceeds ArrayBuffer length {}",
            byte_offset, buffer_byte_length
        ));
    }
    if byte_offset % element_size != 0 {
        return Err(format!(
            "source typed-array helper byteOffset {} is not aligned to element size {}",
            byte_offset, element_size
        ));
    }
    let remaining = buffer_byte_length - byte_offset;
    let (byte_length, element_length) = match explicit_element_length {
        Some(element_length) => {
            let byte_length = element_length.checked_mul(element_size).ok_or_else(|| {
                format!(
                    "source typed-array helper length {} overflows element size {}",
                    element_length, element_size
                )
            })?;
            if byte_length > remaining {
                return Err(format!(
                    "source typed-array helper view range {} exceeds available bytes {}",
                    byte_length, remaining
                ));
            }
            (byte_length, element_length)
        }
        None => {
            if remaining % element_size != 0 {
                return Err(format!(
                    "source typed-array helper remaining byte length {} is not divisible by element size {}",
                    remaining, element_size
                ));
            }
            (remaining, remaining / element_size)
        }
    };
    let element_length = u32::try_from(element_length).map_err(|_| {
        format!(
            "source typed-array helper element length {} does not fit u32",
            element_length
        )
    })?;
    let view = allocate_source_handle(registry);
    registry.typed_arrays.insert(
        view,
        SourceTypedArrayViewState {
            buffer,
            byte_offset,
            byte_length,
            element_length,
            element_kind,
            observed_epoch,
        },
    );
    ensure_object_state(registry, view);
    Ok(view)
}

fn create_source_typed_array_from_length(
    registry: &mut SourceHelperRegistry,
    element_kind: SourceTypedArrayElementKind,
    element_length: u64,
) -> Result<Value, String> {
    let byte_length = element_length
        .checked_mul(element_kind.element_size())
        .ok_or_else(|| {
            format!(
                "source typed-array helper length {} overflows element size {}",
                element_length,
                element_kind.element_size()
            )
        })?;
    let buffer = create_source_array_buffer(registry, byte_length)?;
    create_source_typed_array_view(registry, element_kind, buffer, 0, Some(element_length))
}

fn create_source_data_view(
    registry: &mut SourceHelperRegistry,
    buffer: Value,
    byte_offset: u64,
    explicit_byte_length: Option<u64>,
) -> Result<Value, String> {
    let buffer_byte_length = registry
        .array_buffers
        .get(&buffer)
        .map(|state| {
            u64::try_from(state.bytes.len())
                .expect("source array buffer length should fit u64")
        })
        .ok_or_else(|| {
            format!(
                "source DataView helper expected an ArrayBuffer receiver, got 0x{buffer:x}"
            )
        })?;
    if byte_offset > buffer_byte_length {
        return Err(format!(
            "source DataView helper byteOffset {} exceeds ArrayBuffer length {}",
            byte_offset, buffer_byte_length
        ));
    }
    let remaining = buffer_byte_length - byte_offset;
    let byte_length = explicit_byte_length.unwrap_or(remaining);
    if byte_length > remaining {
        return Err(format!(
            "source DataView helper byteLength {} exceeds available bytes {}",
            byte_length, remaining
        ));
    }
    let view = allocate_source_handle(registry);
    registry.data_views.insert(
        view,
        SourceDataViewState {
            buffer,
            byte_offset,
            byte_length,
        },
    );
    ensure_object_state(registry, view);
    Ok(view)
}

fn create_source_typed_array_from_array_like(
    thread_state: *mut c_void,
    registry: &mut SourceHelperRegistry,
    element_kind: SourceTypedArrayElementKind,
    source: Value,
) -> Result<Option<Value>, String> {
    let Some(length) = source_array_like_length(thread_state, registry, source)? else {
        return Ok(None);
    };
    let view = create_source_typed_array_from_length(registry, element_kind, length)?;
    let element_length = typed_array_length_for_receiver(registry, view)
        .expect("newly created typed array should publish a length");
    for index in 0..element_length {
        let value = source_array_like_element_value(thread_state, registry, source, index)?;
        store_typed_array_element_value(registry, view, index, value)?;
    }
    Ok(Some(view))
}

fn source_array_like_length(
    thread_state: *mut c_void,
    registry: &mut SourceHelperRegistry,
    source: Value,
) -> Result<Option<u64>, String> {
    if let Some(length) = array_length_for_receiver(registry, source) {
        return Ok(Some(u64::from(length)));
    }
    if let Some(length) = typed_array_length_for_receiver(registry, source) {
        return Ok(Some(u64::from(length)));
    }
    let _ = thread_state;
    Ok(None)
}

fn source_array_like_element_value(
    thread_state: *mut c_void,
    registry: &SourceHelperRegistry,
    source: Value,
    index: u32,
) -> Result<Value, String> {
    if array_length_for_receiver(registry, source).is_some() {
        return Ok(array_value_descriptor(registry, source, index).value);
    }
    if typed_array_length_for_receiver(registry, source).is_some() {
        return load_typed_array_element_value(registry, source, index);
    }
    let _ = thread_state;
    Err(format!(
        "source typed-array constructor helper expected an array-like source, got 0x{source:x}"
    ))
}

fn data_view_state(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Result<SourceDataViewState, String> {
    registry.data_views.get(&receiver).copied().ok_or_else(|| {
        format!(
            "source DataView helper expected a DataView receiver, got 0x{receiver:x}"
        )
    })
}

fn typed_array_view_state(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Result<&SourceTypedArrayViewState, String> {
    registry.typed_arrays.get(&receiver).ok_or_else(|| {
        format!(
            "source typed-array helper expected a typed-array receiver, got 0x{receiver:x}"
        )
    })
}

fn i64_to_source_value(value: i64) -> Value {
    u64::from_ne_bytes(value.to_ne_bytes())
}

fn source_value_to_i64(value: Value) -> i64 {
    i64::from_ne_bytes(value.to_ne_bytes())
}

fn f64_to_source_number_value(value: f64) -> Value {
    value.to_bits()
}

fn source_number_value_to_f64(value: Value) -> f64 {
    f64::from_bits(value)
}

fn source_number_value_is_truthy(value: Value) -> bool {
    let number = source_number_value_to_f64(value);
    number != 0.0 && !number.is_nan()
}

fn format_source_number(value: f64) -> String {
    if value == 0.0 && value.is_sign_negative() {
        "-0".to_string()
    } else {
        value.to_string()
    }
}

fn source_dynamic_value_to_f64(value: Value) -> f64 {
    let decoded = source_number_value_to_f64(value);
    if source_value_looks_like_f64_payload(value) {
        decoded
    } else {
        source_value_to_i64(value) as f64
    }
}

fn source_value_looks_like_f64_payload(value: Value) -> bool {
    value == 0 || value == (-0.0f64).to_bits() || (value & 0x7ff0_0000_0000_0000) != 0
}

fn registry_contains_runtime_value(registry: &SourceHelperRegistry, value: Value) -> bool {
    registry.objects.contains_key(&value)
        || registry.array_buffers.contains_key(&value)
        || registry.typed_arrays.contains_key(&value)
        || registry.data_views.contains_key(&value)
        || registry.vthreads.contains_key(&value)
        || registry.async_values.contains_key(&value)
        || registry.getter_callbacks.contains(&value)
        || registry.setter_callbacks.contains(&value)
        || registry.class_prototypes.contains_key(&value)
        || registry.class_prototypes.values().any(|prototype| *prototype == value)
        || registry
            .module_namespaces
            .values()
            .any(|namespace| *namespace == value)
        || registry.require_global == Some(value)
        || registry.process_env_object == Some(value)
}

fn source_truthy(value: Value) -> bool {
    value != 0 && value != UNDEFINED_VALUE
}

fn source_helper_argument_present(mask: Value, index: u32) -> bool {
    (mask & (1_u64 << index)) != 0
}

fn typed_array_element_offset(
    view: &SourceTypedArrayViewState,
    index: u32,
) -> Result<usize, String> {
    if index >= view.element_length {
        return Err(format!(
            "source typed-array helper index {} is out of bounds for length {}",
            index, view.element_length
        ));
    }
    let offset = view
        .byte_offset
        .checked_add(u64::from(index) * view.element_kind.element_size())
        .ok_or_else(|| {
            format!(
                "source typed-array helper index {} overflows byte offset {}",
                index, view.byte_offset
            )
        })?;
    usize::try_from(offset).map_err(|_| {
        format!(
            "source typed-array helper byte offset {} does not fit usize on this host",
            offset
        )
    })
}

fn load_typed_array_element_from_state(
    view: &SourceTypedArrayViewState,
    buffer_bytes: &[u8],
    index: u32,
) -> Result<Value, String> {
    let offset = typed_array_element_offset(view, index)?;
    let value = match view.element_kind {
        SourceTypedArrayElementKind::Int8 => {
            i64_to_source_value(i64::from(i8::from_ne_bytes([buffer_bytes[offset]])))
        }
        SourceTypedArrayElementKind::Uint8 | SourceTypedArrayElementKind::Uint8Clamped => {
            i64_to_source_value(i64::from(buffer_bytes[offset]))
        }
        SourceTypedArrayElementKind::Int16 => i64_to_source_value(i64::from(i16::from_ne_bytes([
            buffer_bytes[offset],
            buffer_bytes[offset + 1],
        ]))),
        SourceTypedArrayElementKind::Uint16 => i64_to_source_value(i64::from(u16::from_ne_bytes([
            buffer_bytes[offset],
            buffer_bytes[offset + 1],
        ]))),
        SourceTypedArrayElementKind::Int32 => i64_to_source_value(i64::from(i32::from_ne_bytes([
            buffer_bytes[offset],
            buffer_bytes[offset + 1],
            buffer_bytes[offset + 2],
            buffer_bytes[offset + 3],
        ]))),
        SourceTypedArrayElementKind::Uint32 => i64_to_source_value(i64::from(u32::from_ne_bytes([
            buffer_bytes[offset],
            buffer_bytes[offset + 1],
            buffer_bytes[offset + 2],
            buffer_bytes[offset + 3],
        ]))),
        SourceTypedArrayElementKind::Float32 => {
            f64_to_source_number_value(f64::from(f32::from_ne_bytes([
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
            ])))
        }
        SourceTypedArrayElementKind::Float64 => f64_to_source_number_value(f64::from_ne_bytes([
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
                buffer_bytes[offset + 4],
                buffer_bytes[offset + 5],
                buffer_bytes[offset + 6],
                buffer_bytes[offset + 7],
            ])),
        SourceTypedArrayElementKind::BigInt64 => i64_to_source_value(i64::from_ne_bytes([
            buffer_bytes[offset],
            buffer_bytes[offset + 1],
            buffer_bytes[offset + 2],
            buffer_bytes[offset + 3],
            buffer_bytes[offset + 4],
            buffer_bytes[offset + 5],
            buffer_bytes[offset + 6],
            buffer_bytes[offset + 7],
        ])),
        SourceTypedArrayElementKind::BigUint64 => u64::from_ne_bytes([
            buffer_bytes[offset],
            buffer_bytes[offset + 1],
            buffer_bytes[offset + 2],
            buffer_bytes[offset + 3],
            buffer_bytes[offset + 4],
            buffer_bytes[offset + 5],
            buffer_bytes[offset + 6],
            buffer_bytes[offset + 7],
        ]),
    };
    Ok(value)
}

fn store_typed_array_element_into_state(
    view: &SourceTypedArrayViewState,
    buffer_bytes: &mut [u8],
    index: u32,
    value: Value,
) -> Result<(), String> {
    let offset = typed_array_element_offset(view, index)?;
    let signed = source_value_to_i64(value);
    match view.element_kind {
        SourceTypedArrayElementKind::Int8 => {
            buffer_bytes[offset] = (signed as i8).to_ne_bytes()[0];
        }
        SourceTypedArrayElementKind::Uint8 => {
            buffer_bytes[offset] = signed as u8;
        }
        SourceTypedArrayElementKind::Uint8Clamped => {
            buffer_bytes[offset] = signed.clamp(0, i64::from(u8::MAX)) as u8;
        }
        SourceTypedArrayElementKind::Int16 => {
            buffer_bytes[offset..offset + 2].copy_from_slice(&(signed as i16).to_ne_bytes());
        }
        SourceTypedArrayElementKind::Uint16 => {
            buffer_bytes[offset..offset + 2].copy_from_slice(&(signed as u16).to_ne_bytes());
        }
        SourceTypedArrayElementKind::Int32 => {
            buffer_bytes[offset..offset + 4].copy_from_slice(&(signed as i32).to_ne_bytes());
        }
        SourceTypedArrayElementKind::Uint32 => {
            buffer_bytes[offset..offset + 4].copy_from_slice(&(signed as u32).to_ne_bytes());
        }
        SourceTypedArrayElementKind::Float32 => {
            let number = source_number_value_to_f64(value) as f32;
            buffer_bytes[offset..offset + 4].copy_from_slice(&number.to_ne_bytes());
        }
        SourceTypedArrayElementKind::Float64 => {
            let number = source_number_value_to_f64(value);
            buffer_bytes[offset..offset + 8].copy_from_slice(&number.to_ne_bytes());
        }
        SourceTypedArrayElementKind::BigInt64 => {
            buffer_bytes[offset..offset + 8].copy_from_slice(&signed.to_ne_bytes());
        }
        SourceTypedArrayElementKind::BigUint64 => {
            buffer_bytes[offset..offset + 8].copy_from_slice(&value.to_ne_bytes());
        }
    }
    Ok(())
}

fn load_typed_array_element_value(
    registry: &SourceHelperRegistry,
    receiver: Value,
    index: u32,
) -> Result<Value, String> {
    let view = typed_array_view_state(registry, receiver)?;
    let buffer = registry.array_buffers.get(&view.buffer).ok_or_else(|| {
        format!(
            "source typed-array helper referenced unknown ArrayBuffer 0x{:x}",
            view.buffer
        )
    })?;
    load_typed_array_element_from_state(view, &buffer.bytes, index)
}

fn store_typed_array_element_value(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    index: u32,
    value: Value,
) -> Result<Value, String> {
    let view = typed_array_view_state(registry, receiver)?.clone();
    let buffer = registry.array_buffers.get_mut(&view.buffer).ok_or_else(|| {
        format!(
            "source typed-array helper referenced unknown ArrayBuffer 0x{:x}",
            view.buffer
        )
    })?;
    store_typed_array_element_into_state(&view, &mut buffer.bytes, index, value)?;
    Ok(value)
}

fn data_view_element_offset(
    view: SourceDataViewState,
    element_size: u64,
    byte_offset: u64,
) -> Result<usize, String> {
    let end = byte_offset.checked_add(element_size).ok_or_else(|| {
        format!(
            "source DataView helper byte range {}..{} overflows",
            byte_offset, element_size
        )
    })?;
    if end > view.byte_length {
        return Err(format!(
            "source DataView helper byte range {}..{} exceeds view byteLength {}",
            byte_offset, end, view.byte_length
        ));
    }
    let absolute = view.byte_offset.checked_add(byte_offset).ok_or_else(|| {
        format!(
            "source DataView helper byteOffset {} plus view offset {} overflowed",
            byte_offset, view.byte_offset
        )
    })?;
    usize::try_from(absolute).map_err(|_| {
        format!(
            "source DataView helper byte offset {} does not fit usize on this host",
            absolute
        )
    })
}

fn load_data_view_element_from_state(
    view: SourceDataViewState,
    buffer_bytes: &[u8],
    element_kind: SourceTypedArrayElementKind,
    byte_offset: u64,
    little_endian: bool,
) -> Result<Value, String> {
    let offset = data_view_element_offset(view, element_kind.element_size(), byte_offset)?;
    let value = match element_kind {
        SourceTypedArrayElementKind::Int8 => {
            i64_to_source_value(i64::from(i8::from_ne_bytes([buffer_bytes[offset]])))
        }
        SourceTypedArrayElementKind::Uint8 => i64_to_source_value(i64::from(buffer_bytes[offset])),
        SourceTypedArrayElementKind::Uint8Clamped => {
            return Err("source DataView helper does not support Uint8Clamped accessors".into())
        }
        SourceTypedArrayElementKind::Int16 => {
            let bytes = [buffer_bytes[offset], buffer_bytes[offset + 1]];
            let value = if little_endian {
                i16::from_le_bytes(bytes)
            } else {
                i16::from_be_bytes(bytes)
            };
            i64_to_source_value(i64::from(value))
        }
        SourceTypedArrayElementKind::Uint16 => {
            let bytes = [buffer_bytes[offset], buffer_bytes[offset + 1]];
            let value = if little_endian {
                u16::from_le_bytes(bytes)
            } else {
                u16::from_be_bytes(bytes)
            };
            i64_to_source_value(i64::from(value))
        }
        SourceTypedArrayElementKind::Int32 => {
            let bytes = [
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
            ];
            let value = if little_endian {
                i32::from_le_bytes(bytes)
            } else {
                i32::from_be_bytes(bytes)
            };
            i64_to_source_value(i64::from(value))
        }
        SourceTypedArrayElementKind::Uint32 => {
            let bytes = [
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
            ];
            let value = if little_endian {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            };
            i64_to_source_value(i64::from(value))
        }
        SourceTypedArrayElementKind::Float32 => {
            let bytes = [
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
            ];
            let value = if little_endian {
                f32::from_le_bytes(bytes)
            } else {
                f32::from_be_bytes(bytes)
            };
            f64_to_source_number_value(f64::from(value))
        }
        SourceTypedArrayElementKind::Float64 => {
            let bytes = [
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
                buffer_bytes[offset + 4],
                buffer_bytes[offset + 5],
                buffer_bytes[offset + 6],
                buffer_bytes[offset + 7],
            ];
            let value = if little_endian {
                f64::from_le_bytes(bytes)
            } else {
                f64::from_be_bytes(bytes)
            };
            f64_to_source_number_value(value)
        }
        SourceTypedArrayElementKind::BigInt64 => {
            let bytes = [
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
                buffer_bytes[offset + 4],
                buffer_bytes[offset + 5],
                buffer_bytes[offset + 6],
                buffer_bytes[offset + 7],
            ];
            let value = if little_endian {
                i64::from_le_bytes(bytes)
            } else {
                i64::from_be_bytes(bytes)
            };
            i64_to_source_value(value)
        }
        SourceTypedArrayElementKind::BigUint64 => {
            let bytes = [
                buffer_bytes[offset],
                buffer_bytes[offset + 1],
                buffer_bytes[offset + 2],
                buffer_bytes[offset + 3],
                buffer_bytes[offset + 4],
                buffer_bytes[offset + 5],
                buffer_bytes[offset + 6],
                buffer_bytes[offset + 7],
            ];
            if little_endian {
                u64::from_le_bytes(bytes)
            } else {
                u64::from_be_bytes(bytes)
            }
        }
    };
    Ok(value)
}

fn store_data_view_element_into_state(
    view: SourceDataViewState,
    buffer_bytes: &mut [u8],
    element_kind: SourceTypedArrayElementKind,
    byte_offset: u64,
    value: Value,
    little_endian: bool,
) -> Result<(), String> {
    let offset = data_view_element_offset(view, element_kind.element_size(), byte_offset)?;
    let signed = source_value_to_i64(value);
    match element_kind {
        SourceTypedArrayElementKind::Int8 => {
            buffer_bytes[offset] = (signed as i8).to_ne_bytes()[0];
        }
        SourceTypedArrayElementKind::Uint8 => {
            buffer_bytes[offset] = signed as u8;
        }
        SourceTypedArrayElementKind::Uint8Clamped => {
            return Err("source DataView helper does not support Uint8Clamped accessors".into())
        }
        SourceTypedArrayElementKind::Int16 => {
            let bytes = if little_endian {
                (signed as i16).to_le_bytes()
            } else {
                (signed as i16).to_be_bytes()
            };
            buffer_bytes[offset..offset + 2].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::Uint16 => {
            let bytes = if little_endian {
                (signed as u16).to_le_bytes()
            } else {
                (signed as u16).to_be_bytes()
            };
            buffer_bytes[offset..offset + 2].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::Int32 => {
            let bytes = if little_endian {
                (signed as i32).to_le_bytes()
            } else {
                (signed as i32).to_be_bytes()
            };
            buffer_bytes[offset..offset + 4].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::Uint32 => {
            let bytes = if little_endian {
                (signed as u32).to_le_bytes()
            } else {
                (signed as u32).to_be_bytes()
            };
            buffer_bytes[offset..offset + 4].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::Float32 => {
            let number = source_number_value_to_f64(value) as f32;
            let bytes = if little_endian {
                number.to_le_bytes()
            } else {
                number.to_be_bytes()
            };
            buffer_bytes[offset..offset + 4].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::Float64 => {
            let number = source_number_value_to_f64(value);
            let bytes = if little_endian {
                number.to_le_bytes()
            } else {
                number.to_be_bytes()
            };
            buffer_bytes[offset..offset + 8].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::BigInt64 => {
            let bytes = if little_endian {
                signed.to_le_bytes()
            } else {
                signed.to_be_bytes()
            };
            buffer_bytes[offset..offset + 8].copy_from_slice(&bytes);
        }
        SourceTypedArrayElementKind::BigUint64 => {
            let bytes = if little_endian {
                value.to_le_bytes()
            } else {
                value.to_be_bytes()
            };
            buffer_bytes[offset..offset + 8].copy_from_slice(&bytes);
        }
    }
    Ok(())
}

fn load_data_view_element_value(
    registry: &SourceHelperRegistry,
    receiver: Value,
    element_kind: SourceTypedArrayElementKind,
    byte_offset: u64,
    little_endian: bool,
) -> Result<Value, String> {
    let view = data_view_state(registry, receiver)?;
    let buffer = registry.array_buffers.get(&view.buffer).ok_or_else(|| {
        format!(
            "source DataView helper referenced unknown ArrayBuffer 0x{:x}",
            view.buffer
        )
    })?;
    load_data_view_element_from_state(view, &buffer.bytes, element_kind, byte_offset, little_endian)
}

fn store_data_view_element_value(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    element_kind: SourceTypedArrayElementKind,
    byte_offset: u64,
    value: Value,
    little_endian: bool,
) -> Result<Value, String> {
    let view = data_view_state(registry, receiver)?;
    let buffer = registry.array_buffers.get_mut(&view.buffer).ok_or_else(|| {
        format!(
            "source DataView helper referenced unknown ArrayBuffer 0x{:x}",
            view.buffer
        )
    })?;
    store_data_view_element_into_state(
        view,
        &mut buffer.bytes,
        element_kind,
        byte_offset,
        value,
        little_endian,
    )?;
    Ok(value)
}

fn source_builtin_own_property_descriptor(
    registry: &SourceHelperRegistry,
    object: Value,
    key: Value,
) -> Option<SourcePropertyDescriptor> {
    if key_matches_string_literal(registry, key, "length") {
        if let Some(text) = registry.string_values.get(&object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(
                    text.chars().count() as f64,
                ),
                false,
                false,
                false,
            ));
        }
        if let Some(length) = array_length_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(f64::from(length)),
                true,
                false,
                false,
            ));
        }
        if let Some(length) = typed_array_length_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(f64::from(length)),
                false,
                false,
                false,
            ));
        }
    }
    if key_matches_string_literal(registry, key, "byteLength") {
        if let Some(byte_length) = data_view_byte_length_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(byte_length as f64),
                false,
                false,
                false,
            ));
        }
        if let Some(byte_length) = typed_array_byte_length_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(byte_length as f64),
                false,
                false,
                false,
            ));
        }
        if let Some(byte_length) = array_buffer_byte_length_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(byte_length as f64),
                false,
                false,
                false,
            ));
        }
    }
    if key_matches_string_literal(registry, key, "byteOffset") {
        if let Some(byte_offset) = data_view_byte_offset_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(byte_offset as f64),
                false,
                false,
                false,
            ));
        }
        if let Some(byte_offset) = typed_array_byte_offset_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(
                f64_to_source_number_value(byte_offset as f64),
                false,
                false,
                false,
            ));
        }
    }
    if key_matches_string_literal(registry, key, "buffer") {
        if let Some(buffer) = data_view_buffer_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(buffer, false, false, false));
        }
        if let Some(buffer) = typed_array_buffer_for_receiver(registry, object) {
            return Some(SourcePropertyDescriptor::data(buffer, false, false, false));
        }
    }
    if let Some((_, field_value)) = compiler_intrinsic_field_for_key(registry, object, key) {
        return Some(SourcePropertyDescriptor::data(field_value, true, true, true));
    }
    if let Some(index) = numeric_array_index_key(key) {
        if array_length_for_receiver(registry, object).is_some() {
            return Some(SourcePropertyDescriptor::data(
                array_value_descriptor(registry, object, index).value,
                true,
                true,
                true,
            ));
        }
        if typed_array_length_for_receiver(registry, object).is_some() {
            return load_typed_array_element_value(registry, object, index)
                .ok()
                .map(|value| SourcePropertyDescriptor::data(value, true, true, false));
        }
    }
    None
}

fn array_values_snapshot(
    registry: &SourceHelperRegistry,
    receiver: Value,
) -> Result<Vec<Value>, String> {
    let length = array_length_for_receiver(registry, receiver).ok_or_else(|| {
        format!(
            "source async helper expected an array receiver, got 0x{receiver:x}"
        )
    })?;
    let mut values = Vec::with_capacity(length as usize);
    for index in 0..length {
        values.push(array_value_descriptor(registry, receiver, index).value);
    }
    Ok(values)
}

enum SourceAsyncPending {
    Task(VThreadTask<Value>),
    ReadFile(HostFsTask<Vec<u8>>),
    HttpRequest(HostNetTask<HostHttpResponse>),
    All(Vec<Value>),
}

fn resolve_source_awaitable(value: Value) -> Result<Value, String> {
    resolve_source_awaitable_resolution(value).map_err(render_source_rejection_value)
}

fn resolve_source_awaitable_resolution(value: Value) -> Result<Value, Value> {
    let entry = with_registry(|registry| registry.async_values.get(&value).cloned());
    match entry {
        Some(entry) => resolve_source_async_state(entry),
        None => Ok(value),
    }
}

fn resolve_source_async_state(entry: Arc<SourceAsyncHandleEntry>) -> Result<Value, Value> {
    loop {
        let pending = loop {
            let mut guard = entry
                .state
                .lock()
                .expect("source async handle state lock should not be poisoned");
            match &mut *guard {
                SourceAsyncHandleState::Settled(value) => return Ok(*value),
                SourceAsyncHandleState::Rejected(value) => return Err(*value),
                SourceAsyncHandleState::PendingCompiledPromise(_) => {
                    let _guard = entry
                        .ready
                        .wait(guard)
                        .expect("source async promise wait lock should not be poisoned");
                    continue;
                }
                SourceAsyncHandleState::PendingTask(state) if state.in_progress => {
                    let _guard = entry
                        .ready
                        .wait(guard)
                        .expect("source async task wait lock should not be poisoned");
                    continue;
                }
                SourceAsyncHandleState::PendingTask(state) => {
                    let task = state.task.take().ok_or_else(|| {
                        create_source_rejection_value(
                            "source async task entry lost its pending task before settlement",
                        )
                    })?;
                    state.in_progress = true;
                    break SourceAsyncPending::Task(task);
                }
                SourceAsyncHandleState::PendingReadFile(state) if state.in_progress => {
                    let _guard = entry
                        .ready
                        .wait(guard)
                        .expect("source async readFile wait lock should not be poisoned");
                    continue;
                }
                SourceAsyncHandleState::PendingReadFile(state) => {
                    let task = state.task.take().ok_or_else(|| {
                        create_source_rejection_value(
                            "source async readFile entry lost its pending task before settlement",
                        )
                    })?;
                    state.in_progress = true;
                    break SourceAsyncPending::ReadFile(task);
                }
                SourceAsyncHandleState::PendingHttpRequest(state) if state.in_progress => {
                    let _guard = entry
                        .ready
                        .wait(guard)
                        .expect("source async HTTP request wait lock should not be poisoned");
                    continue;
                }
                SourceAsyncHandleState::PendingHttpRequest(state) => {
                    let task = state.task.take().ok_or_else(|| {
                        create_source_rejection_value(
                            "source async HTTP request entry lost its pending task before settlement",
                        )
                    })?;
                    state.in_progress = true;
                    break SourceAsyncPending::HttpRequest(task);
                }
                SourceAsyncHandleState::PendingAll(state) if state.in_progress => {
                    let _guard = entry
                        .ready
                        .wait(guard)
                        .expect("source async Promise.all wait lock should not be poisoned");
                    continue;
                }
                SourceAsyncHandleState::PendingAll(state) => {
                    state.in_progress = true;
                    break SourceAsyncPending::All(state.handles.clone());
                }
            }
        };

        let resolution = match pending {
            SourceAsyncPending::Task(task) => match task.join() {
                Ok(value) => resolve_source_awaitable_resolution(value),
                Err(error) => Err(create_source_rejection_value(format!(
                    "source await helper failed to join vthread task: {error}"
                ))),
            },
            SourceAsyncPending::ReadFile(task) => match task.join() {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => Ok(with_registry(|registry| create_source_string_value(registry, text))),
                    Err(error) => Err(create_source_rejection_value(format!(
                        "source await helper failed to decode UTF-8 readFile result: {error}"
                    ))),
                },
                Err(error) => Err(create_source_rejection_value(format!(
                    "source await helper failed to join readFile task: {error}"
                ))),
            },
            SourceAsyncPending::HttpRequest(task) => match task.join() {
                Ok(response) => with_registry(|registry| create_source_http_response_value(registry, response))
                    .map_err(create_source_rejection_value),
                Err(error) => Err(create_source_rejection_value(format!(
                    "source await helper failed to join HTTP request task: {error}"
                ))),
            },
            SourceAsyncPending::All(handles) => {
                let mut values = Vec::with_capacity(handles.len());
                let mut rejection = None;
                for handle in handles {
                    match resolve_source_awaitable_resolution(handle) {
                        Ok(value) => values.push(value),
                        Err(value) => {
                            rejection = Some(value);
                            break;
                        }
                    }
                }
                match rejection {
                    Some(value) => Err(value),
                    None => Ok(with_registry(|registry| {
                        create_source_array_from_values(registry, &values)
                    })),
                }
            }
        };

        settle_async_entry(&entry, resolution);
    }
}

fn claim_async_background_resolution(entry: &Arc<SourceAsyncHandleEntry>) -> bool {
    let mut guard = entry
        .state
        .lock()
        .expect("source async handle state lock should not be poisoned");
    match &mut *guard {
        SourceAsyncHandleState::PendingTask(state) => {
            if state.in_progress || state.driver_started {
                false
            } else {
                state.driver_started = true;
                true
            }
        }
        SourceAsyncHandleState::PendingReadFile(state) => {
            if state.in_progress || state.driver_started {
                false
            } else {
                state.driver_started = true;
                true
            }
        }
        SourceAsyncHandleState::PendingHttpRequest(state) => {
            if state.in_progress || state.driver_started {
                false
            } else {
                state.driver_started = true;
                true
            }
        }
        SourceAsyncHandleState::PendingAll(state) => {
            if state.in_progress || state.driver_started {
                false
            } else {
                state.driver_started = true;
                true
            }
        }
        SourceAsyncHandleState::PendingCompiledPromise(_)
        | SourceAsyncHandleState::Settled(_)
        | SourceAsyncHandleState::Rejected(_) => false,
    }
}

fn release_async_background_resolution_claim(entry: &Arc<SourceAsyncHandleEntry>) {
    let mut guard = entry
        .state
        .lock()
        .expect("source async handle state lock should not be poisoned");
    match &mut *guard {
        SourceAsyncHandleState::PendingTask(state) => state.driver_started = false,
        SourceAsyncHandleState::PendingReadFile(state) => state.driver_started = false,
        SourceAsyncHandleState::PendingHttpRequest(state) => state.driver_started = false,
        SourceAsyncHandleState::PendingAll(state) => state.driver_started = false,
        SourceAsyncHandleState::PendingCompiledPromise(_)
        | SourceAsyncHandleState::Settled(_)
        | SourceAsyncHandleState::Rejected(_) => {}
    }
}

fn ensure_async_background_resolution(entry: &Arc<SourceAsyncHandleEntry>) -> Result<(), String> {
    if !claim_async_background_resolution(entry) {
        return Ok(());
    }
    let entry_for_thread = entry.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("ts4-source-async-resolution".to_owned())
        .spawn(move || {
            let _ = resolve_source_async_state(entry_for_thread);
        })
    {
        release_async_background_resolution_claim(entry);
        return Err(format!(
            "failed to start source async resolution worker: {error}"
        ));
    }
    Ok(())
}

fn create_source_rejection_value(message: impl Into<String>) -> Value {
    with_registry(|registry| create_source_string_value(registry, message.into()))
}

fn render_source_rejection_value(value: Value) -> String {
    with_registry(|registry| {
        registry
            .string_values
            .get(&value)
            .cloned()
            .unwrap_or_else(|| format!("source async helper rejected with value 0x{value:x}"))
    })
}

fn register_async_dependent(
    entry: &Arc<SourceAsyncHandleEntry>,
    dependent: SourceAsyncDependent,
) -> Option<Result<Value, Value>> {
    let mut guard = entry
        .state
        .lock()
        .expect("source async handle state lock should not be poisoned");
    match &mut *guard {
        SourceAsyncHandleState::Settled(value) => Some(Ok(*value)),
        SourceAsyncHandleState::Rejected(value) => Some(Err(*value)),
        SourceAsyncHandleState::PendingTask(state) => {
            state.dependents.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingReadFile(state) => {
            state.dependents.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingHttpRequest(state) => {
            state.dependents.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingAll(state) => {
            state.dependents.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingCompiledPromise(state) => {
            state.dependents.push(dependent);
            None
        }
    }
}

fn register_async_callback_dependent(
    entry: &Arc<SourceAsyncHandleEntry>,
    dependent: SourceAsyncCallbackDependent,
) -> Option<Result<Value, Value>> {
    let mut guard = entry
        .state
        .lock()
        .expect("source async handle state lock should not be poisoned");
    match &mut *guard {
        SourceAsyncHandleState::Settled(value) => Some(Ok(*value)),
        SourceAsyncHandleState::Rejected(value) => Some(Err(*value)),
        SourceAsyncHandleState::PendingTask(state) => {
            state.callbacks.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingReadFile(state) => {
            state.callbacks.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingHttpRequest(state) => {
            state.callbacks.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingAll(state) => {
            state.callbacks.push(dependent);
            None
        }
        SourceAsyncHandleState::PendingCompiledPromise(state) => {
            state.callbacks.push(dependent);
            None
        }
    }
}

fn settle_async_entry(entry: &Arc<SourceAsyncHandleEntry>, resolution: Result<Value, Value>) {
    let (dependents, callbacks) = {
        let mut guard = entry
            .state
            .lock()
            .expect("source async handle state lock should not be poisoned");
        let (dependents, callbacks) = match &mut *guard {
            SourceAsyncHandleState::PendingTask(state) => {
                (mem::take(&mut state.dependents), mem::take(&mut state.callbacks))
            }
            SourceAsyncHandleState::PendingReadFile(state) => {
                (mem::take(&mut state.dependents), mem::take(&mut state.callbacks))
            }
            SourceAsyncHandleState::PendingHttpRequest(state) => {
                (mem::take(&mut state.dependents), mem::take(&mut state.callbacks))
            }
            SourceAsyncHandleState::PendingAll(state) => {
                (mem::take(&mut state.dependents), mem::take(&mut state.callbacks))
            }
            SourceAsyncHandleState::PendingCompiledPromise(state) => {
                (mem::take(&mut state.dependents), mem::take(&mut state.callbacks))
            }
            SourceAsyncHandleState::Settled(_) | SourceAsyncHandleState::Rejected(_) => return,
        };
        *guard = match resolution {
            Ok(value) => SourceAsyncHandleState::Settled(value),
            Err(value) => SourceAsyncHandleState::Rejected(value),
        };
        entry.ready.notify_all();
        (dependents, callbacks)
    };

    for dependent in dependents {
        schedule_compiled_async_dependent(dependent, resolution);
    }
    for callback in callbacks {
        schedule_source_callback_dependent(callback, resolution);
    }
}

fn schedule_source_callback_dependent(
    dependent: SourceAsyncCallbackDependent,
    resolution: Result<Value, Value>,
) {
    let (arg0, arg1) = match dependent.kind {
        SourceAsyncCallbackKind::NodeErrorFirst => match resolution {
            Ok(value) => (NULL_VALUE, value),
            Err(value) => (value, UNDEFINED_VALUE),
        },
    };
    let callback = dependent.callback;
    let owner = dependent.owner.clone();
    let context_owner = owner.clone();
    let async_resource = owner.async_context().create_resource(
        AsyncResourceKind::IoHandle,
        AsyncContextDomain::VThread(owner.id()),
    );
    let gc_roots = VThreadGcTaskRoots::new([callback, arg0, arg1]);
    let _ = owner.queue_async_callback_with_gc_roots(async_resource, gc_roots, move || {
        with_current_source_vthread(Some(context_owner), || {
            with_source_runtime_thread("ts4-source-async-callback", |thread_state| {
                dispatch_source_indirect_call(thread_state, callback, &[arg0, arg1])
            })
        })
        .and_then(|result| result.map(|_| ()))
        .map_err(VThreadError::rejected)
    });
}

fn schedule_compiled_async_dependent(
    dependent: SourceAsyncDependent,
    resolution: Result<Value, Value>,
) {
    let activation = dependent.activation;
    let resume_point = dependent.resume_point;
    let inner_function_id = dependent.inner_function_id;
    let resume_value = resolution.unwrap_or_else(|value| value);
    let resume_kind = if resolution.is_ok() { 1u64 } else { 2u64 };
    let owner = dependent.owner.clone();
    let context_owner = owner.clone();
    let queue_result = owner.queue_await_continuation_with_gc_roots(
        [activation, resume_value],
        move || {
            if let Err(message) = run_compiled_async_resume(
                activation,
                inner_function_id,
                resume_kind,
                resume_point,
                resume_value,
                context_owner.clone(),
            ) {
                reject_compiled_async_activation_message(activation, message);
            }
            Ok(())
        },
    );
    if let Err(error) = queue_result {
        reject_compiled_async_activation_message(
            activation,
            format!("failed to queue compiled async continuation on vthread: {error}"),
        );
    }
}

fn run_compiled_async_resume(
    activation: Value,
    inner_function_id: u32,
    resume_kind: u64,
    resume_point: u32,
    resume_value: Value,
    owner: VThread,
) -> Result<(), String> {
    let entry_address = resolve_bootstrap_managed_function(inner_function_id).ok_or_else(|| {
        format!(
            "source compiled async continuation referenced unknown managed function {}",
            inner_function_id
        )
    })?;
    let callee = u64::try_from(entry_address).map_err(|_| {
        format!(
            "source compiled async continuation entry address for managed function {} does not fit u64",
            inner_function_id
        )
    })?;
    with_current_source_vthread(Some(owner), || {
        with_source_runtime_thread("ts4-source-async-resume", |thread_state| {
            invoke_indirect_call_4(
                thread_state,
                callee,
                activation,
                resume_kind,
                u64::from(resume_point),
                resume_value,
            )
        })
    })?;
    process_compiled_async_post_call_internal(activation).map(|_| ())
}

fn register_compiled_async_activation_internal(
    activation: Value,
    inner_function_id: u32,
) -> Result<Value, String> {
    let owner = current_source_async_owner();
    let snapshot = snapshot_compiler_intrinsic_object(activation).ok_or_else(|| {
        format!(
            "source compiled async registration expected activation object 0x{activation:x}"
        )
    })?;
    let promise = snapshot
        .async_activation
        .as_ref()
        .map(|state| state.result_promise)
        .ok_or_else(|| {
            format!(
                "source compiled async registration expected initialized async activation 0x{activation:x}"
            )
        })?;
    with_registry(|registry| {
        match registry.async_values.get(&promise).cloned() {
            Some(existing) => {
                let guard = existing
                    .state
                    .lock()
                    .expect("source compiled async state lock should not be poisoned");
                match &*guard {
                    SourceAsyncHandleState::PendingCompiledPromise(state)
                        if state.activation == activation
                            && state.inner_function_id == inner_function_id => Ok(promise),
                    _ => Err(format!(
                        "source compiled async promise value 0x{promise:x} is already registered to another async state"
                    )),
                }
            }
            None => {
                register_async_entry_at_value(
                    registry,
                    promise,
                    SourceAsyncHandleState::PendingCompiledPromise(SourceCompiledPromiseState {
                        activation,
                        owner,
                        inner_function_id,
                        dependents: Vec::new(),
                        callbacks: Vec::new(),
                    }),
                );
                Ok(promise)
            }
        }
    })
}

fn process_compiled_async_post_call_internal(activation: Value) -> Result<Value, String> {
    let snapshot = snapshot_compiler_intrinsic_object(activation).ok_or_else(|| {
        format!(
            "source compiled async post-call expected activation object 0x{activation:x}"
        )
    })?;
    let async_state = snapshot.async_activation.ok_or_else(|| {
        format!(
            "source compiled async post-call expected initialized async activation 0x{activation:x}"
        )
    })?;
    let promise = async_state.result_promise;
    let (owner, inner_function_id) = {
        let entry = with_registry(|registry| registry.async_values.get(&promise).cloned())
            .ok_or_else(|| {
                format!(
                    "source compiled async promise 0x{promise:x} was not registered before post-call processing"
                )
            })?;
        let guard = entry
            .state
            .lock()
            .expect("source compiled async state lock should not be poisoned");
        match &*guard {
            SourceAsyncHandleState::Settled(_) | SourceAsyncHandleState::Rejected(_) => {
                return Ok(promise);
            }
            SourceAsyncHandleState::PendingCompiledPromise(state) => {
                (state.owner.clone(), state.inner_function_id)
            }
            _ => {
                return Err(format!(
                    "source compiled async promise 0x{promise:x} is registered to a non-compiled async state"
                ));
            }
        }
    };

    let (awaited, resume_point) = match (async_state.awaited, async_state.await_resume_point) {
        (Some(awaited), Some(resume_point)) => (awaited, resume_point),
        _ => {
            reject_compiled_async_activation_message(
                activation,
                format!(
                    "source compiled async activation 0x{activation:x} returned without settling or awaiting"
                ),
            );
            return Ok(promise);
        }
    };

    let dependent = SourceAsyncDependent {
        activation,
        owner,
        inner_function_id,
        resume_point,
    };
    match with_registry(|registry| registry.async_values.get(&awaited).cloned()) {
        Some(entry) => {
            if let Some(resolution) = register_async_dependent(&entry, dependent.clone()) {
                schedule_compiled_async_dependent(dependent, resolution);
            } else if let Err(message) = ensure_async_background_resolution(&entry) {
                reject_compiled_async_activation_message(activation, message);
            }
        }
        None => schedule_compiled_async_dependent(dependent, Ok(awaited)),
    }
    Ok(promise)
}

fn settle_compiled_async_result_for_activation(
    activation: Value,
    resolution: Result<Value, Value>,
) -> Result<Value, String> {
    let snapshot = snapshot_compiler_intrinsic_object(activation).ok_or_else(|| {
        format!(
            "source compiled async settlement expected activation object 0x{activation:x}"
        )
    })?;
    let promise = snapshot
        .async_activation
        .as_ref()
        .map(|state| state.result_promise)
        .ok_or_else(|| {
            format!(
                "source compiled async settlement expected initialized async activation 0x{activation:x}"
            )
        })?;
    let entry = with_registry(|registry| registry.async_values.get(&promise).cloned()).ok_or_else(
        || {
            format!(
                "source compiled async promise 0x{promise:x} was not registered before settlement"
            )
        },
    )?;
    settle_async_entry(&entry, resolution);
    Ok(promise)
}

fn reject_compiled_async_activation_message(activation: Value, message: impl Into<String>) {
    let _ = settle_compiled_async_result_for_activation(
        activation,
        Err(create_source_rejection_value(message.into())),
    );
}

fn decode_non_negative_u32(value: Value, context: &str) -> Result<u32, String> {
    let signed = source_index_i64(value);
    if signed < 0 {
        return Err(format!(
            "{context} received a negative value {signed} (0x{value:x})"
        ));
    }
    u32::try_from(signed).map_err(|_| {
        format!(
            "{context} received a value that does not fit u32: {signed} (0x{value:x})"
        )
    })
}

fn decode_non_negative_u64(value: Value, context: &str) -> Result<u64, String> {
    let signed = source_index_i64(value);
    if signed < 0 {
        return Err(format!(
            "{context} received a negative value {signed} (0x{value:x})"
        ));
    }
    Ok(signed as u64)
}

fn own_property_value(
    registry: &SourceHelperRegistry,
    object: Value,
    key: Value,
) -> Option<SourcePropertyDescriptor> {
    source_builtin_own_property_descriptor(registry, object, key).or_else(|| {
        registry
            .objects
            .get(&object)
            .and_then(|state| state.properties.get(&key).copied())
    })
}

fn lookup_named_property_descriptor(
    registry: &SourceHelperRegistry,
    receiver: Value,
    key: Value,
) -> Option<(Value, SourcePropertyDescriptor)> {
    let mut cursor = Some(receiver);
    let mut seen = BTreeSet::new();
    while let Some(object) = cursor {
        if !seen.insert(object) {
            break;
        }
        if let Some(descriptor) = own_property_value(registry, object, key) {
            return Some((object, descriptor));
        }
        cursor = registry
            .objects
            .get(&object)
            .and_then(|state| state.prototype);
    }
    None
}

fn descriptor_property_present(
    registry: &SourceHelperRegistry,
    descriptor: Value,
    key: Option<Value>,
) -> bool {
    key.is_some_and(|key| lookup_named_property_descriptor(registry, descriptor, key).is_some())
}

fn require_string_literal_id(
    registry: &SourceHelperRegistry,
    literal: &str,
) -> Result<Value, String> {
    string_literal_id(registry, literal).ok_or_else(|| {
        format!(
            "source helper requires the string literal {:?} to be registered before materializing descriptor objects",
            literal
        )
    })
}

fn install_plain_data_property(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    key: Value,
    value: Value,
) {
    ensure_object_state(registry, receiver)
        .properties
        .insert(key, SourcePropertyDescriptor::data(value, true, true, true));
}

fn materialize_own_property_descriptor_object(
    registry: &mut SourceHelperRegistry,
    descriptor: SourcePropertyDescriptor,
) -> Result<Value, String> {
    let descriptor_object = lir_allocate(0, 0);
    let enumerable_key = require_string_literal_id(registry, "enumerable")?;
    let configurable_key = require_string_literal_id(registry, "configurable")?;
    install_plain_data_property(
        registry,
        descriptor_object,
        enumerable_key,
        u64::from(descriptor.enumerable),
    );
    install_plain_data_property(
        registry,
        descriptor_object,
        configurable_key,
        u64::from(descriptor.configurable),
    );
    match descriptor.kind {
        SourcePropertyKind::Data => {
            let value_key = require_string_literal_id(registry, "value")?;
            let writable_key = require_string_literal_id(registry, "writable")?;
            install_plain_data_property(registry, descriptor_object, value_key, descriptor.value);
            install_plain_data_property(
                registry,
                descriptor_object,
                writable_key,
                u64::from(descriptor.writable),
            );
        }
        SourcePropertyKind::Accessor => {
            let get_key = require_string_literal_id(registry, "get")?;
            let set_key = require_string_literal_id(registry, "set")?;
            install_plain_data_property(
                registry,
                descriptor_object,
                get_key,
                descriptor
                    .getter
                    .map(|getter| getter as usize as Value)
                    .unwrap_or(UNDEFINED_VALUE),
            );
            install_plain_data_property(
                registry,
                descriptor_object,
                set_key,
                descriptor
                    .setter
                    .map(|setter| setter as usize as Value)
                    .unwrap_or(UNDEFINED_VALUE),
            );
        }
    }
    Ok(descriptor_object)
}

fn get_prototype(registry: &SourceHelperRegistry, receiver: Value) -> Value {
    registry
        .objects
        .get(&receiver)
        .and_then(|state| state.prototype)
        .unwrap_or(NULL_VALUE)
}

fn get_own_property_descriptor(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    key: Value,
) -> Result<Value, String> {
    let Some(descriptor) = own_property_value(registry, receiver, key) else {
        return Ok(UNDEFINED_VALUE);
    };
    materialize_own_property_descriptor_object(registry, descriptor)
}

fn get_own_property_descriptors(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
) -> Result<Value, String> {
    let descriptors = lir_allocate(0, 0);
    let own_properties = registry
        .objects
        .get(&receiver)
        .map(|state| {
            state
                .properties
                .iter()
                .map(|(key, descriptor)| (*key, *descriptor))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for (key, descriptor) in own_properties {
        let descriptor_object = materialize_own_property_descriptor_object(registry, descriptor)?;
        install_plain_data_property(registry, descriptors, key, descriptor_object);
    }
    Ok(descriptors)
}

fn decode_source_getter_callback(
    registry: &SourceHelperRegistry,
    handle: Value,
) -> Result<SourceGetterCallback, String> {
    if !registry.getter_callbacks.contains(&handle) {
        return Err(format!(
            "source defineProperty getter handle 0x{handle:x} is not a registered source getter callback"
        ));
    }
    let address =
        usize::try_from(handle).expect("registered getter callback handle should fit usize");
    Ok(unsafe { mem::transmute::<usize, SourceGetterCallback>(address) })
}

fn decode_source_setter_callback(
    registry: &SourceHelperRegistry,
    handle: Value,
) -> Result<SourceSetterCallback, String> {
    if !registry.setter_callbacks.contains(&handle) {
        return Err(format!(
            "source defineProperty setter handle 0x{handle:x} is not a registered source setter callback"
        ));
    }
    let address =
        usize::try_from(handle).expect("registered setter callback handle should fit usize");
    Ok(unsafe { mem::transmute::<usize, SourceSetterCallback>(address) })
}

fn get_named_property(
    thread_state: *mut c_void,
    registry: &SourceHelperRegistry,
    target: Value,
    key: Value,
    receiver: Value,
) -> Value {
    let Some((_owner, descriptor)) = lookup_named_property_descriptor(registry, target, key) else {
        return UNDEFINED_VALUE;
    };
    match descriptor.kind {
        SourcePropertyKind::Data => descriptor.value,
        SourcePropertyKind::Accessor => descriptor
            .getter
            .map(|getter| getter(thread_state, receiver))
            .unwrap_or(UNDEFINED_VALUE),
    }
}

fn load_named_property(
    thread_state: *mut c_void,
    registry: &SourceHelperRegistry,
    receiver: Value,
    key: Value,
) -> Value {
    if let Some(descriptor) = source_builtin_own_property_descriptor(registry, receiver, key) {
        return match descriptor.kind {
            SourcePropertyKind::Data => descriptor.value,
            SourcePropertyKind::Accessor => descriptor
                .getter
                .map(|getter| getter(thread_state, receiver))
                .unwrap_or(UNDEFINED_VALUE),
        };
    }
    get_named_property(thread_state, registry, receiver, key, receiver)
}

fn has_named_property(registry: &SourceHelperRegistry, target: Value, key: Value) -> bool {
    lookup_named_property_descriptor(registry, target, key).is_some()
}

fn resolve_property_descriptor(
    thread_state: *mut c_void,
    registry: &SourceHelperRegistry,
    descriptor: Value,
) -> Result<SourcePropertyDescriptorUpdate, String> {
    if !is_heap_reference(descriptor) {
        return Err(format!(
            "source defineProperty descriptors must be heap objects, got 0x{descriptor:x}"
        ));
    }

    let value_key = string_literal_id(registry, "value");
    let writable_key = string_literal_id(registry, "writable");
    let enumerable_key = string_literal_id(registry, "enumerable");
    let configurable_key = string_literal_id(registry, "configurable");
    let get_key = string_literal_id(registry, "get");
    let set_key = string_literal_id(registry, "set");

    let value_present = descriptor_property_present(registry, descriptor, value_key);
    let writable_present = descriptor_property_present(registry, descriptor, writable_key);
    let enumerable_present = descriptor_property_present(registry, descriptor, enumerable_key);
    let configurable_present = descriptor_property_present(registry, descriptor, configurable_key);
    let get_present = descriptor_property_present(registry, descriptor, get_key);
    let set_present = descriptor_property_present(registry, descriptor, set_key);

    let value = value_present.then(|| {
        load_named_property(
            thread_state,
            registry,
            descriptor,
            value_key.expect("present value key should stay available"),
        )
    });
    let writable = writable_present.then(|| {
        let writable = load_named_property(
            thread_state,
            registry,
            descriptor,
            writable_key.expect("present writable key should stay available"),
        );
        writable != 0 && writable != UNDEFINED_VALUE
    });
    let enumerable = enumerable_present.then(|| {
        let enumerable = load_named_property(
            thread_state,
            registry,
            descriptor,
            enumerable_key.expect("present enumerable key should stay available"),
        );
        enumerable != 0 && enumerable != UNDEFINED_VALUE
    });
    let configurable = configurable_present.then(|| {
        let configurable = load_named_property(
            thread_state,
            registry,
            descriptor,
            configurable_key.expect("present configurable key should stay available"),
        );
        configurable != 0 && configurable != UNDEFINED_VALUE
    });
    let getter = if get_present {
        let getter = load_named_property(
            thread_state,
            registry,
            descriptor,
            get_key.expect("present getter key should stay available"),
        );
        Some(if getter == UNDEFINED_VALUE {
            None
        } else {
            Some(decode_source_getter_callback(registry, getter)?)
        })
    } else {
        None
    };
    let setter = if set_present {
        let setter = load_named_property(
            thread_state,
            registry,
            descriptor,
            set_key.expect("present setter key should stay available"),
        );
        Some(if setter == UNDEFINED_VALUE {
            None
        } else {
            Some(decode_source_setter_callback(registry, setter)?)
        })
    } else {
        None
    };

    if get_present || set_present {
        if value_present || writable_present {
            return Err(
                "source defineProperty descriptors cannot mix accessor fields with `value` or `writable`"
                    .into(),
            );
        }
        return Ok(SourcePropertyDescriptorUpdate::accessor(
            getter,
            setter,
            enumerable,
            configurable,
        ));
    }

    if value_present || writable_present {
        return Ok(SourcePropertyDescriptorUpdate::data(
            value,
            writable,
            enumerable,
            configurable,
        ));
    }

    Ok(SourcePropertyDescriptorUpdate::generic(
        enumerable,
        configurable,
    ))
}

fn set_prototype(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    prototype: Value,
) -> Result<(), String> {
    let normalized_prototype = is_heap_reference(prototype).then_some(prototype);
    if let Some(mut cursor) = normalized_prototype {
        let mut seen = BTreeSet::new();
        while seen.insert(cursor) {
            if cursor == receiver {
                return Err("source helper prototype update would create a cycle".into());
            }
            cursor = registry
                .objects
                .get(&cursor)
                .and_then(|state| state.prototype)
                .filter(|next| is_heap_reference(*next))
                .unwrap_or(0);
            if cursor == 0 {
                break;
            }
        }
    }
    ensure_object_state(registry, receiver).prototype = normalized_prototype;
    increment_compiler_intrinsic_prototype_versions(receiver);
    Ok(())
}

fn getter_callback_identity(callback: Option<SourceGetterCallback>) -> Option<usize> {
    callback.map(|callback| callback as usize)
}

fn setter_callback_identity(callback: Option<SourceSetterCallback>) -> Option<usize> {
    callback.map(|callback| callback as usize)
}

fn apply_property_descriptor_update(
    existing: Option<SourcePropertyDescriptor>,
    update: SourcePropertyDescriptorUpdate,
) -> Result<SourcePropertyDescriptor, String> {
    let Some(existing) = existing else {
        return Ok(match update.kind {
            SourcePropertyDescriptorUpdateKind::Accessor => SourcePropertyDescriptor::accessor(
                update.getter.unwrap_or(None),
                update.setter.unwrap_or(None),
                update.enumerable.unwrap_or(false),
                update.configurable.unwrap_or(false),
            ),
            SourcePropertyDescriptorUpdateKind::Generic
            | SourcePropertyDescriptorUpdateKind::Data => SourcePropertyDescriptor::data(
                update.value.unwrap_or(UNDEFINED_VALUE),
                update.writable.unwrap_or(false),
                update.enumerable.unwrap_or(false),
                update.configurable.unwrap_or(false),
            ),
        });
    };

    let target_kind = match update.kind {
        SourcePropertyDescriptorUpdateKind::Generic => existing.kind,
        SourcePropertyDescriptorUpdateKind::Data => SourcePropertyKind::Data,
        SourcePropertyDescriptorUpdateKind::Accessor => SourcePropertyKind::Accessor,
    };

    if !existing.configurable {
        if update.configurable == Some(true) {
            return Err("cannot make a non-configurable property configurable".into());
        }
        if let Some(enumerable) = update.enumerable
            && enumerable != existing.enumerable
        {
            return Err("cannot change enumerable on a non-configurable property".into());
        }
        if target_kind != existing.kind {
            return Err(
                "cannot change a non-configurable property between data and accessor forms".into(),
            );
        }
        match existing.kind {
            SourcePropertyKind::Data => {
                if !existing.writable {
                    if update.writable == Some(true) {
                        return Err(
                            "cannot make a non-configurable, non-writable data property writable"
                                .into(),
                        );
                    }
                    if let Some(value) = update.value
                        && value != existing.value
                    {
                        return Err(
                            "cannot change the value of a non-configurable, non-writable data property"
                                .into(),
                        );
                    }
                }
            }
            SourcePropertyKind::Accessor => {
                if let Some(getter) = update.getter
                    && getter_callback_identity(getter) != getter_callback_identity(existing.getter)
                {
                    return Err(
                        "cannot change getter of a non-configurable accessor property".into(),
                    );
                }
                if let Some(setter) = update.setter
                    && setter_callback_identity(setter) != setter_callback_identity(existing.setter)
                {
                    return Err(
                        "cannot change setter of a non-configurable accessor property".into(),
                    );
                }
            }
        }
    }

    let enumerable = update.enumerable.unwrap_or(existing.enumerable);
    let configurable = update.configurable.unwrap_or(existing.configurable);
    Ok(match target_kind {
        SourcePropertyKind::Data => {
            let (value, writable) = if existing.kind == SourcePropertyKind::Data {
                (
                    update.value.unwrap_or(existing.value),
                    update.writable.unwrap_or(existing.writable),
                )
            } else {
                (
                    update.value.unwrap_or(UNDEFINED_VALUE),
                    update.writable.unwrap_or(false),
                )
            };
            SourcePropertyDescriptor::data(value, writable, enumerable, configurable)
        }
        SourcePropertyKind::Accessor => {
            let (getter, setter) = if existing.kind == SourcePropertyKind::Accessor {
                (
                    update.getter.unwrap_or(existing.getter),
                    update.setter.unwrap_or(existing.setter),
                )
            } else {
                (update.getter.unwrap_or(None), update.setter.unwrap_or(None))
            };
            SourcePropertyDescriptor::accessor(getter, setter, enumerable, configurable)
        }
    })
}

fn apply_define_property(
    thread_state: *mut c_void,
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    key: Value,
    descriptor: Value,
) -> Result<(), String> {
    let descriptor_update = resolve_property_descriptor(thread_state, registry, descriptor)?;
    let current = own_property_value(registry, receiver, key);
    let descriptor = apply_property_descriptor_update(current, descriptor_update)?;
    ensure_object_state(registry, receiver)
        .properties
        .insert(key, descriptor);
    increment_compiler_intrinsic_descriptor_versions(receiver);
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum SourceNamedPropertyStoreAction {
    SetOwnData,
    CreateOwnData,
    CallSetter(SourceSetterCallback),
    Reject(&'static str),
}

fn resolve_named_property_store_action(
    registry: &SourceHelperRegistry,
    lookup_target: Value,
    receiver: Value,
    key: Value,
) -> SourceNamedPropertyStoreAction {
    if let Some((owner, descriptor)) =
        lookup_named_property_descriptor(registry, lookup_target, key)
    {
        match descriptor.kind {
            SourcePropertyKind::Data if !descriptor.writable => {
                return SourceNamedPropertyStoreAction::Reject(if owner == receiver {
                    "cannot assign to a non-writable own property"
                } else {
                    "cannot assign through a non-writable inherited property"
                });
            }
            SourcePropertyKind::Accessor => {
                return descriptor
                    .setter
                    .map(SourceNamedPropertyStoreAction::CallSetter)
                    .unwrap_or(SourceNamedPropertyStoreAction::Reject(
                        "cannot assign through an accessor descriptor without a setter",
                    ));
            }
            SourcePropertyKind::Data => {}
        }
    }

    match own_property_value(registry, receiver, key) {
        Some(descriptor) if descriptor.kind == SourcePropertyKind::Data && descriptor.writable => {
            SourceNamedPropertyStoreAction::SetOwnData
        }
        Some(descriptor) if descriptor.kind == SourcePropertyKind::Data => {
            SourceNamedPropertyStoreAction::Reject("cannot assign to a non-writable own property")
        }
        Some(descriptor) => descriptor
            .setter
            .map(SourceNamedPropertyStoreAction::CallSetter)
            .unwrap_or(SourceNamedPropertyStoreAction::Reject(
                "cannot assign through an accessor descriptor without a setter",
            )),
        None if is_heap_reference(receiver) || registry.objects.contains_key(&receiver) => {
            SourceNamedPropertyStoreAction::CreateOwnData
        }
        None => SourceNamedPropertyStoreAction::Reject(
            "cannot create a property on a non-object receiver",
        ),
    }
}

fn store_named_property_with_target(
    thread_state: *mut c_void,
    registry: &mut SourceHelperRegistry,
    lookup_target: Value,
    receiver: Value,
    key: Value,
    value: Value,
    strict: bool,
) -> Result<Value, String> {
    if lookup_target == receiver {
        if let Some((field_id, _)) = compiler_intrinsic_field_for_key(registry, receiver, key) {
            if let Some(state) = registry.objects.get_mut(&receiver) {
                state.properties.remove(&key);
            }
            return store_compiler_intrinsic_field(receiver, field_id, value);
        }
    }
    match resolve_named_property_store_action(registry, lookup_target, receiver, key) {
        SourceNamedPropertyStoreAction::SetOwnData => {
            let entry = ensure_object_state(registry, receiver)
                .properties
                .get_mut(&key)
                .expect("set-own-data action should preserve an existing receiver property");
            entry.value = value;
        }
        SourceNamedPropertyStoreAction::CreateOwnData => {
            increment_compiler_intrinsic_descriptor_versions(receiver);
            let entry = ensure_object_state(registry, receiver)
                .properties
                .entry(key)
                .or_insert_with(|| {
                    SourcePropertyDescriptor::data(UNDEFINED_VALUE, true, true, true)
                });
            entry.value = value;
        }
        SourceNamedPropertyStoreAction::CallSetter(setter) => {
            let _ = setter(thread_state, receiver, value);
        }
        SourceNamedPropertyStoreAction::Reject(message) if strict => return Err(message.into()),
        SourceNamedPropertyStoreAction::Reject(_) => {}
    }
    Ok(value)
}

fn reflect_set_named_property(
    thread_state: *mut c_void,
    registry: &mut SourceHelperRegistry,
    lookup_target: Value,
    receiver: Value,
    key: Value,
    value: Value,
) -> bool {
    if lookup_target == receiver {
        if let Some((field_id, _)) = compiler_intrinsic_field_for_key(registry, receiver, key) {
            if let Some(state) = registry.objects.get_mut(&receiver) {
                state.properties.remove(&key);
            }
            return store_compiler_intrinsic_field(receiver, field_id, value).is_ok();
        }
    }
    match resolve_named_property_store_action(registry, lookup_target, receiver, key) {
        SourceNamedPropertyStoreAction::SetOwnData => {
            let entry = ensure_object_state(registry, receiver)
                .properties
                .get_mut(&key)
                .expect("set-own-data action should preserve an existing receiver property");
            entry.value = value;
            true
        }
        SourceNamedPropertyStoreAction::CreateOwnData => {
            increment_compiler_intrinsic_descriptor_versions(receiver);
            let entry = ensure_object_state(registry, receiver)
                .properties
                .entry(key)
                .or_insert_with(|| {
                    SourcePropertyDescriptor::data(UNDEFINED_VALUE, true, true, true)
                });
            entry.value = value;
            true
        }
        SourceNamedPropertyStoreAction::CallSetter(setter) => {
            let _ = setter(thread_state, receiver, value);
            true
        }
        SourceNamedPropertyStoreAction::Reject(_) => false,
    }
}

fn store_named_property(
    thread_state: *mut c_void,
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    key: Value,
    value: Value,
    strict: bool,
) -> Result<Value, String> {
    store_named_property_with_target(
        thread_state,
        registry,
        receiver,
        receiver,
        key,
        value,
        strict,
    )
}

fn delete_named_property(
    registry: &mut SourceHelperRegistry,
    receiver: Value,
    key: Value,
    strict: bool,
) -> Result<Value, String> {
    let Some(state) = registry.objects.get_mut(&receiver) else {
        return Ok(1);
    };
    let Some(descriptor) = state.properties.get(&key).copied() else {
        return Ok(1);
    };
    if !descriptor.configurable {
        if strict {
            return Err("cannot delete a non-configurable own property".into());
        }
        return Ok(0);
    }
    state.properties.remove(&key);
    increment_compiler_intrinsic_descriptor_versions(receiver);
    Ok(1)
}

pub extern "C" fn source_object_set_prototype(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    prototype: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
        "source Object.setPrototypeOf helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| set_prototype(registry, receiver, prototype))
        .unwrap_or_else(|message| panic!("{message}"));
    receiver
}

pub extern "C" fn source_reflect_set_prototype(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    prototype: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE,
        "source Reflect.setPrototypeOf helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| {
        set_prototype(registry, receiver, prototype).is_ok()
    }))
}

pub extern "C" fn source_object_define_property(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
    descriptor: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
        "source Object.defineProperty helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        apply_define_property(thread_state, registry, receiver, key, descriptor)
    })
    .unwrap_or_else(|message| panic!("{message}"));
    receiver
}

pub extern "C" fn source_reflect_define_property(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
    descriptor: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY,
        "source Reflect.defineProperty helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| {
        apply_define_property(thread_state, registry, receiver, key, descriptor).is_ok()
    }))
}

pub extern "C" fn source_object_define_properties(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    descriptors: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES,
        "source Object.defineProperties helper received unexpected helper id {}",
        helper_id
    );
    let descriptor_keys = with_registry(|registry| {
        registry
            .objects
            .get(&descriptors)
            .map(|state| {
                state
                    .properties
                    .iter()
                    .filter_map(|(key, descriptor)| descriptor.enumerable.then_some(*key))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let resolved_descriptors = with_registry(|registry| {
        descriptor_keys
            .iter()
            .copied()
            .map(|key| {
                (
                    key,
                    load_named_property(thread_state, registry, descriptors, key),
                )
            })
            .collect::<Vec<_>>()
    });
    with_registry(|registry| {
        for (key, descriptor) in resolved_descriptors {
            apply_define_property(thread_state, registry, receiver, key, descriptor)?;
        }
        Ok::<(), String>(())
    })
    .unwrap_or_else(|message| panic!("{message}"));
    receiver
}

pub extern "C" fn source_array_length(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_ARRAY_LENGTH
                | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
                | SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
                | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
        ),
        "source array-length helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        let policy = registry
            .objects
            .get(&receiver)
            .and_then(source_array_policy_from_state);
        ensure_source_array_helper_matches_policy(
            helper_id,
            policy.as_ref(),
            "source array-length helper",
        )
        .unwrap_or_else(|message| panic!("{message}"));
        array_length_for_receiver(registry, receiver).unwrap_or_else(|| {
            panic!(
                "source array-length helper received a non-array receiver 0x{receiver:x}"
            )
        }) as Value
    })
}

pub extern "C" fn source_is_source_array(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY,
        "source array guard helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| u64::from(array_length_for_receiver(registry, receiver).is_some()))
}

pub extern "C" fn source_load_array_element(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    index: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
                | SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT
                | SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT
                | SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT
        ),
        "source array-element load helper received unexpected helper id {}",
        helper_id
    );
    let index = decode_non_negative_u32(index, "source array-element load helper")
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        let _ = thread_state;
        let policy = registry
            .objects
            .get(&receiver)
            .and_then(source_array_policy_from_state);
        ensure_source_array_helper_matches_policy(
            helper_id,
            policy.as_ref(),
            "source array-element load helper",
        )
        .unwrap_or_else(|message| panic!("{message}"));
        if array_length_for_receiver(registry, receiver).is_none() {
            panic!(
                "source array-element load helper received a non-array receiver 0x{receiver:x}"
            );
        }
        array_value_descriptor(registry, receiver, index).value
    })
}

pub extern "C" fn source_store_array_element(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    index: Value,
    value_kind: Value,
    value: Value,
) -> Value {
    assert!(
        matches!(
            helper_id,
            SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT
                | SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT
                | SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT
                | SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT
        ),
        "source array-element store helper received unexpected helper id {}",
        helper_id
    );
    let index = decode_non_negative_u32(index, "source array-element store helper")
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        let current_length = array_length_for_receiver(registry, receiver).ok_or_else(|| {
            format!(
                "source array-element store helper received a non-array receiver 0x{receiver:x}"
            )
        })?;
        let _ = thread_state;
        let array_policy = registry
            .objects
            .get(&receiver)
            .and_then(source_array_policy_from_state);
        ensure_source_array_helper_matches_policy(
            helper_id,
            array_policy.as_ref(),
            "source array-element store helper",
        )?;
        let normalized = if let Some(policy) = array_policy.as_ref() {
            Some(normalize_specialized_array_value(
                registry,
                policy,
                value_kind as u32,
                value,
            )?)
        } else {
            None
        };
        if let Some(normalized) = normalized {
            if index <= current_length
                && registry
                    .objects
                    .get(&receiver)
                    .and_then(|state| state.specialized_array.as_ref())
                    .is_some()
            {
                let state = ensure_object_state(registry, receiver);
                let storage = state
                    .specialized_array
                    .as_mut()
                    .expect("specialized source array policy should preserve storage");
                store_normalized_array_element(storage, index, normalized)?;
                state.array_length = Some(
                    u32::try_from(specialized_array_len(storage))
                        .expect("source array-element store helper length should fit u32"),
                );
                return Ok::<Value, String>(value);
            }
        }
        let state = ensure_object_state(registry, receiver);
        if state.specialized_array.is_some() {
            materialize_specialized_array_to_generic(state);
        }
        let descriptor = if let (Some(policy), Some(normalized)) = (array_policy.as_ref(), normalized)
        {
            normalized_array_descriptor(policy, normalized)
        } else {
            SourceValueDescriptor {
                kind: value_kind as u32,
                value,
            }
        };
        state.array_elements.insert(index, descriptor.value);
        state.array_element_kinds.insert(index, descriptor.kind);
        if index >= current_length {
            *ensure_array_length_state(registry, receiver)? = index
                .checked_add(1)
                .expect("source array-element store helper index should not overflow u32");
        }
        Ok::<Value, String>(value)
    })
    .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_typed_array_length(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
        "source typed-array length helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        typed_array_length_for_receiver(registry, receiver).unwrap_or_else(|| {
            panic!(
                "source typed-array length helper received a non-typed-array receiver 0x{receiver:x}"
            )
        }) as Value
    })
}

pub extern "C" fn source_load_typed_array_element(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    index: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
        "source typed-array element load helper received unexpected helper id {}",
        helper_id
    );
    let index = decode_non_negative_u32(index, "source typed-array element load helper")
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        let _ = thread_state;
        load_typed_array_element_value(registry, receiver, index)
            .unwrap_or_else(|message| panic!("source typed-array element load helper {message}"))
    })
}

pub extern "C" fn source_store_typed_array_element(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    index: Value,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
        "source typed-array element store helper received unexpected helper id {}",
        helper_id
    );
    let index = decode_non_negative_u32(index, "source typed-array element store helper")
        .unwrap_or_else(|message| panic!("{message}"));
    with_registry(|registry| {
        let _ = thread_state;
        store_typed_array_element_value(registry, receiver, index, value).unwrap_or_else(
            |message| panic!("source typed-array element store helper {message}"),
        )
    })
}

pub extern "C" fn source_data_view_get(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    kind: Value,
    byte_offset: Value,
    little_endian: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DATA_VIEW_GET,
        "source DataView getter helper received unexpected helper id {}",
        helper_id
    );
    let element_kind = SourceTypedArrayElementKind::from_data_view_kind(kind)
        .unwrap_or_else(|message| panic!("{message}"));
    let byte_offset = decode_non_negative_u64(byte_offset, "source DataView getter helper byteOffset")
        .unwrap_or_else(|message| panic!("{message}"));
    let little_endian = source_truthy(little_endian);
    with_registry(|registry| {
        load_data_view_element_value(registry, receiver, element_kind, byte_offset, little_endian)
            .unwrap_or_else(|message| panic!("source DataView getter helper {message}"))
    })
}

pub extern "C" fn source_data_view_set(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    kind: Value,
    byte_offset: Value,
    value: Value,
    little_endian: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
        "source DataView setter helper received unexpected helper id {}",
        helper_id
    );
    let element_kind = SourceTypedArrayElementKind::from_data_view_kind(kind)
        .unwrap_or_else(|message| panic!("{message}"));
    let byte_offset = decode_non_negative_u64(byte_offset, "source DataView setter helper byteOffset")
        .unwrap_or_else(|message| panic!("{message}"));
    let little_endian = source_truthy(little_endian);
    with_registry(|registry| {
        store_data_view_element_value(
            registry,
            receiver,
            element_kind,
            byte_offset,
            value,
            little_endian,
        )
        .unwrap_or_else(|message| panic!("source DataView setter helper {message}"))
    })
}

pub extern "C" fn source_load_named_property(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
        "source named-property load helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| load_named_property(thread_state, registry, receiver, key))
}

pub extern "C" fn source_store_named_property(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
        "source named-property store helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        store_named_property(thread_state, registry, receiver, key, value, false)
    })
    .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_store_named_property_strict(
    thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
    value: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT,
        "source strict named-property store helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| {
        store_named_property(thread_state, registry, receiver, key, value, true)
    })
    .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_object_get_prototype(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE,
        "source Object.getPrototypeOf helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| get_prototype(registry, receiver))
}

pub extern "C" fn source_reflect_get_prototype(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE,
        "source Reflect.getPrototypeOf helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| get_prototype(registry, receiver))
}

pub extern "C" fn source_object_get_own_property_descriptor(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR,
        "source Object.getOwnPropertyDescriptor helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| get_own_property_descriptor(registry, receiver, key))
        .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_reflect_get_own_property_descriptor(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR,
        "source Reflect.getOwnPropertyDescriptor helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| get_own_property_descriptor(registry, receiver, key))
        .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_object_get_own_property_descriptors(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS,
        "source Object.getOwnPropertyDescriptors helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| get_own_property_descriptors(registry, receiver))
        .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_reflect_get(
    thread_state: *mut c_void,
    helper_id: u32,
    target: Value,
    key: Value,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_GET,
        "source Reflect.get helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| get_named_property(thread_state, registry, target, key, receiver))
}

pub extern "C" fn source_reflect_set(
    thread_state: *mut c_void,
    helper_id: u32,
    target: Value,
    key: Value,
    value: Value,
    receiver: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_SET,
        "source Reflect.set helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| {
        reflect_set_named_property(thread_state, registry, target, receiver, key, value)
    }))
}

pub extern "C" fn source_reflect_has(
    _thread_state: *mut c_void,
    helper_id: u32,
    target: Value,
    key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_REFLECT_HAS,
        "source Reflect.has helper received unexpected helper id {}",
        helper_id
    );
    u64::from(with_registry(|registry| {
        has_named_property(registry, target, key)
    }))
}

pub extern "C" fn source_delete_named_property(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY,
        "source named-property delete helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| delete_named_property(registry, receiver, key, false))
        .unwrap_or_else(|message| panic!("{message}"))
}

pub extern "C" fn source_delete_named_property_strict(
    _thread_state: *mut c_void,
    helper_id: u32,
    receiver: Value,
    key: Value,
) -> Value {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT,
        "source strict named-property delete helper received unexpected helper id {}",
        helper_id
    );
    with_registry(|registry| delete_named_property(registry, receiver, key, true))
        .unwrap_or_else(|message| panic!("{message}"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::ptr;
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;

    use super::{
        SOURCE_RUNTIME_HELPER_ARRAY_LENGTH, SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
        SOURCE_RUNTIME_HELPER_AWAIT_VALUE, SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH,
        SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
        SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
        SOURCE_ARRAY_POLICY_BOOLEAN,
        SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN,
        SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC,
        SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64, SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG, SOURCE_RUNTIME_HELPER_CREATE_CLASS,
        SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER,
        SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW,
        SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
        SOURCE_RUNTIME_HELPER_CREATE_VTHREAD,
        SOURCE_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
        SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY,
        SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT,
        SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY, SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL,
        SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
        SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES,
        SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
        SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR,
        SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS,
        SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE, SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
        SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
        SOURCE_RUNTIME_HELPER_PROMISE_ALL,
        SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
        SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY, SOURCE_RUNTIME_HELPER_REFLECT_GET,
        SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR,
        SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE, SOURCE_RUNTIME_HELPER_REFLECT_HAS,
        SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
        SOURCE_RUNTIME_HELPER_REFLECT_SET, SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE,
        SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
        SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
        SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
        SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
        SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS, SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE,
        SOURCE_TYPED_ARRAY_KIND_UINT16, SOURCE_TYPED_ARRAY_KIND_UINT32,
        SOURCE_TYPED_ARRAY_KIND_UINT8,
        SourceGetterCallback, SourcePropertyDescriptor, SourceSetterCallback,
        register_source_getter_callback, register_source_setter_callback,
        register_source_string_literal, reset_source_helper_state, source_console_log,
        source_array_length, source_array_push, source_await_value, source_construct_class,
        source_builtin_http_get,
        source_builtin_fs_promises_read_file, source_builtin_fs_read_file,
        source_create_array_buffer, source_create_class, source_create_data_view,
        source_create_typed_array,
        source_create_vthread,
        source_data_view_get, source_data_view_set,
        source_delete_named_property,
        source_delete_named_property_strict, source_load_named_property,
        source_load_array_element, source_load_source_global,
        source_load_typed_array_element, source_managed_function_value,
        source_object_define_properties, source_object_define_property,
        source_object_get_own_property_descriptor, source_object_get_own_property_descriptors,
        source_object_get_prototype, source_object_set_prototype, source_reflect_define_property,
        source_reflect_get, source_reflect_get_own_property_descriptor,
        source_reflect_get_prototype, source_reflect_has, source_reflect_set,
        source_reflect_set_prototype, source_store_array_element,
        source_process_compiled_async,
        source_promise_all, source_vthread_run_array,
        source_register_compiled_async, source_settle_compiled_async_fulfill,
        normalize_specialized_array_value,
        source_set_array_policy,
        source_store_named_property, source_store_typed_array_element,
        source_typed_array_length,
        source_store_source_global, source_string_literal_value, take_source_console_output,
        store_named_property, with_current_source_vthread, with_registry,
        create_source_array_from_values, create_source_string_value,
        array_values_snapshot,
        current_source_async_owner, source_string_value_text,
        SourceAsyncHandleState, SourceSpecializedArrayPolicy, SourceSpecializedArrayStorage,
        ensure_source_property_key_for_name,
    };
    use crate::runtime::compiler_intrinsics::{
        CompilerIntrinsicObjectFamily, lir_allocate, lir_await,
        lir_initialize_async_activation, lir_store_location,
        reset_compiler_intrinsic_state,
        snapshot_compiler_intrinsic_object,
    };
    use crate::runtime::gc::handle_scope::Value;
    use crate::runtime::gc::tracing_descriptor::{NULL_VALUE, UNDEFINED_VALUE};
    use crate::runtime::async_context::AsyncContextDomain;
    use crate::runtime::call_dispatch::{
        register_bootstrap_managed_function, reset_bootstrap_call_targets,
    };
    use crate::runtime::vthread::{ShutdownRequest, VThread};

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct AccessorTestState {
        getter_receivers: Vec<u64>,
        setter_calls: Vec<(u64, u64)>,
        values: BTreeMap<u64, u64>,
    }

    fn accessor_test_state() -> &'static Mutex<AccessorTestState> {
        static STATE: OnceLock<Mutex<AccessorTestState>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(AccessorTestState::default()))
    }

    fn source_helper_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .expect("source helper test lock should not be poisoned")
    }

    fn reset_accessor_test_state() {
        let mut state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned");
        *state = AccessorTestState::default();
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct FsReadFileCallbackCall {
        error: Value,
        value: Value,
        owner_id: usize,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct FsReadFileCallbackTestState {
        calls: Vec<FsReadFileCallbackCall>,
    }

    fn fs_read_file_callback_test_state(
    ) -> &'static (Mutex<FsReadFileCallbackTestState>, std::sync::Condvar) {
        static STATE: OnceLock<(Mutex<FsReadFileCallbackTestState>, std::sync::Condvar)> =
            OnceLock::new();
        STATE.get_or_init(|| {
            (
                Mutex::new(FsReadFileCallbackTestState::default()),
                std::sync::Condvar::new(),
            )
        })
    }

    fn reset_fs_read_file_callback_test_state() {
        let (state, _) = fs_read_file_callback_test_state();
        let mut guard = state
            .lock()
            .expect("fs readFile callback test state lock should not be poisoned");
        *guard = FsReadFileCallbackTestState::default();
    }

    extern "C" fn source_test_fs_read_file_callback(
        _thread_state: *mut c_void,
        error: Value,
        value: Value,
    ) -> Value {
        let owner_id = current_source_async_owner().id();
        let (state, ready) = fs_read_file_callback_test_state();
        let mut guard = state
            .lock()
            .expect("fs readFile callback test state lock should not be poisoned");
        guard.calls.push(FsReadFileCallbackCall {
            error,
            value,
            owner_id,
        });
        ready.notify_all();
        UNDEFINED_VALUE
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct AsyncResumeTestState {
        resumes: Vec<(u64, u64, u64, u64)>,
    }

    fn async_resume_test_state() -> &'static Mutex<AsyncResumeTestState> {
        static STATE: OnceLock<Mutex<AsyncResumeTestState>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(AsyncResumeTestState::default()))
    }

    fn reset_async_resume_test_state() {
        let mut state = async_resume_test_state()
            .lock()
            .expect("async resume test state lock should not be poisoned");
        *state = AsyncResumeTestState::default();
    }

    extern "C" fn source_test_getter(_thread_state: *mut c_void, receiver: Value) -> Value {
        let mut state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned");
        state.getter_receivers.push(receiver);
        state
            .values
            .get(&receiver)
            .copied()
            .map(|value| value.wrapping_add(1))
            .unwrap_or(700)
    }

    extern "C" fn source_test_setter(
        _thread_state: *mut c_void,
        receiver: Value,
        value: Value,
    ) -> Value {
        let mut state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned");
        state.setter_calls.push((receiver, value));
        state.values.insert(receiver, value);
        UNDEFINED_VALUE
    }

    extern "C" fn source_test_add(_thread_state: *mut c_void, lhs: Value, rhs: Value) -> Value {
        lhs + rhs
    }

    extern "C" fn source_test_sum_3(
        _thread_state: *mut c_void,
        arg0: Value,
        arg1: Value,
        arg2: Value,
    ) -> Value {
        arg0 + arg1 + arg2
    }

    #[allow(clippy::too_many_arguments)]
    extern "C" fn source_test_sum_17(
        _thread_state: *mut c_void,
        arg0: Value,
        arg1: Value,
        arg2: Value,
        arg3: Value,
        arg4: Value,
        arg5: Value,
        arg6: Value,
        arg7: Value,
        arg8: Value,
        arg9: Value,
        arg10: Value,
        arg11: Value,
        arg12: Value,
        arg13: Value,
        arg14: Value,
        arg15: Value,
        arg16: Value,
    ) -> Value {
        arg0
            + arg1
            + arg2
            + arg3
            + arg4
            + arg5
            + arg6
            + arg7
            + arg8
            + arg9
            + arg10
            + arg11
            + arg12
            + arg13
            + arg14
            + arg15
            + arg16
    }

    extern "C" fn source_test_async_resume(
        _thread_state: *mut c_void,
        activation: Value,
        resume_kind: Value,
        resume_point: Value,
        value: Value,
    ) -> Value {
        let mut state = async_resume_test_state()
            .lock()
            .expect("async resume test state lock should not be poisoned");
        state
            .resumes
            .push((activation, resume_kind, resume_point, value));
        source_settle_compiled_async_fulfill(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
            activation,
            value + 1,
        )
    }

    extern "C" fn source_test_async_resume_identity(
        _thread_state: *mut c_void,
        activation: Value,
        resume_kind: Value,
        resume_point: Value,
        value: Value,
    ) -> Value {
        let mut state = async_resume_test_state()
            .lock()
            .expect("async resume test state lock should not be poisoned");
        state
            .resumes
            .push((activation, resume_kind, resume_point, value));
        source_settle_compiled_async_fulfill(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
            activation,
            value,
        )
    }

    fn register_common_descriptor_literals() {
        register_source_string_literal(1, "value").expect("value literal should register");
        register_source_string_literal(2, "writable").expect("writable literal should register");
        register_source_string_literal(3, "configurable")
            .expect("configurable literal should register");
        register_source_string_literal(4, "enumerable")
            .expect("enumerable literal should register");
        register_source_string_literal(5, "get").expect("get literal should register");
        register_source_string_literal(6, "set").expect("set literal should register");
    }

    #[test]
    fn source_console_log_records_numeric_and_string_output() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_source_string_literal(7, "hello")
            .expect("string literal registration should work");

        source_console_log(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            41,
        );
        source_console_log(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG,
            SOURCE_CONSOLE_LOG_ARG_KIND_STRING_LITERAL as u64,
            7,
        );

        assert_eq!(take_source_console_output(), vec!["41", "hello"]);
        assert!(take_source_console_output().is_empty());
        reset_source_helper_state();
    }

    #[test]
    fn source_string_literal_value_round_trips_through_properties_and_console() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_source_string_literal(7, "Fido")
            .expect("string literal registration should work");

        let receiver = lir_allocate(1, 0);
        let value = source_string_literal_value(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE,
            7,
        );

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            receiver,
            17,
            value,
        );
        let loaded = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            receiver,
            17,
        );
        source_console_log(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            loaded,
        );

        assert_eq!(take_source_console_output(), vec!["Fido"]);
        reset_source_helper_state();
    }

    #[test]
    fn source_class_creation_and_construction_preserve_prototype_links() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();

        let constructor = source_create_class(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_CLASS,
            11,
            12,
        );
        let prototype = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            constructor,
            11,
        );
        let instance = source_construct_class(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS,
            constructor,
        );

        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                prototype,
                12,
            ),
            constructor
        );
        assert_eq!(
            source_object_get_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE,
                instance,
            ),
            prototype
        );
        reset_source_helper_state();
    }

    #[test]
    fn source_constructed_class_instances_support_named_property_storage() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_source_string_literal(7, "Fido")
            .expect("string literal registration should work");

        let constructor = source_create_class(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_CLASS,
            11,
            12,
        );
        let instance = source_construct_class(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS,
            constructor,
        );
        let value = source_string_literal_value(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE,
            7,
        );

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            instance,
            17,
            value,
        );
        let loaded = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            instance,
            17,
        );
        source_console_log(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            loaded,
        );

        assert_eq!(take_source_console_output(), vec!["Fido"]);
        reset_source_helper_state();
    }

    #[test]
    fn source_managed_function_value_resolves_registered_entries() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_bootstrap_call_targets();

        register_bootstrap_managed_function(77, 0x1234)
            .expect("managed function registration should work");

        assert_eq!(
            source_managed_function_value(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
                77,
            ),
            0x1234
        );

        reset_bootstrap_call_targets();
        reset_source_helper_state();
    }

    #[test]
    fn source_global_helpers_round_trip_values() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();

        assert_eq!(
            source_load_source_global(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL,
                7,
            ),
            UNDEFINED_VALUE
        );

        assert_eq!(
            source_store_source_global(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
                7,
                41,
            ),
            41
        );
        assert_eq!(
            source_load_source_global(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL,
                7,
            ),
            41
        );

        reset_source_helper_state();
    }

    #[test]
    fn source_array_helpers_track_length_and_elements() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_source_string_literal(1, "length").expect("length literal should register");

        let array = lir_allocate(11, CompilerIntrinsicObjectFamily::Array as u32);
        let snapshot = snapshot_compiler_intrinsic_object(array)
            .expect("compiler intrinsic array allocation should be visible to source helpers");
        assert_eq!(snapshot.family, CompilerIntrinsicObjectFamily::Array);

        assert_eq!(
            source_array_length(ptr::null_mut(), SOURCE_RUNTIME_HELPER_ARRAY_LENGTH, array),
            0
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                array,
                1,
            ),
            0
        );

        assert_eq!(
            source_store_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT,
                array,
                0,
                SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
                55,
            ),
            55
        );
        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                array,
                0,
            ),
            55
        );
        assert_eq!(
            source_array_length(ptr::null_mut(), SOURCE_RUNTIME_HELPER_ARRAY_LENGTH, array),
            1
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                array,
                1,
            ),
            1
        );

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_array_helpers_pack_boolean_arrays_into_bits() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        let array = lir_allocate(111, CompilerIntrinsicObjectFamily::Array as u32);
        source_set_array_policy(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
            array,
            SOURCE_ARRAY_POLICY_BOOLEAN as u64,
            0,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            array,
            SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
            1,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            array,
            SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
            0,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            array,
            SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
            1,
        );

        with_registry(|registry| {
            let state = registry
                .objects
                .get(&array)
                .expect("packed boolean array should publish object state");
            match state
                .specialized_array
                .as_ref()
                .expect("packed boolean array should preserve specialized storage")
            {
                SourceSpecializedArrayStorage::Boolean(values) => {
                    assert_eq!(values.len, 3);
                    assert_eq!(values.bytes, vec![0b1010_0000]);
                }
                other => panic!("expected packed boolean storage, got {other:?}"),
            }
        });

        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                array,
                0,
            ),
            1
        );
        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                array,
                1,
            ),
            0
        );
        assert_eq!(
            source_store_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT,
                array,
                1,
                SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
                1,
            ),
            1
        );

        with_registry(|registry| {
            let state = registry
                .objects
                .get(&array)
                .expect("packed boolean array should preserve object state");
            match state
                .specialized_array
                .as_ref()
                .expect("packed boolean array should remain specialized after in-bounds store")
            {
                SourceSpecializedArrayStorage::Boolean(values) => {
                    assert_eq!(values.len, 3);
                    assert_eq!(values.bytes, vec![0b1110_0000]);
                }
                other => panic!("expected packed boolean storage after store, got {other:?}"),
            }
        });

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_array_helpers_preserve_boolean_policy_after_materialization() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        let array = lir_allocate(112, CompilerIntrinsicObjectFamily::Array as u32);
        source_set_array_policy(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
            array,
            SOURCE_ARRAY_POLICY_BOOLEAN as u64,
            0,
        );
        assert_eq!(
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
                array,
                SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
                1,
            ),
            1
        );
        assert_eq!(
            source_store_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
                array,
                3,
                SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
                0,
            ),
            0
        );

        with_registry(|registry| {
            let state = registry
                .objects
                .get(&array)
                .expect("materialized boolean array should preserve object state");
            assert_eq!(state.array_policy, Some(SourceSpecializedArrayPolicy::Boolean));
            assert!(state.specialized_array.is_none());
            assert_eq!(state.array_element_kinds.get(&0), Some(&SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN));
            assert_eq!(state.array_element_kinds.get(&3), Some(&SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN));
        });

        assert_eq!(
            source_array_length(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH,
                array,
            ),
            4
        );
        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
                array,
                3,
            ),
            0
        );
        assert_eq!(
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
                array,
                SOURCE_CONSOLE_LOG_ARG_KIND_BOOLEAN as u64,
                1,
            ),
            5
        );
        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
                array,
                4,
            ),
            1
        );

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_array_helpers_reject_non_boolean_any_for_boolean_policy() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        with_registry(|registry| {
            let result = normalize_specialized_array_value(
                registry,
                &SourceSpecializedArrayPolicy::Boolean,
                SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC,
                1.5f64.to_bits(),
            );
            let error = match result {
                Ok(_) => {
                    panic!("boolean[] runtime validation should reject non-boolean any values")
                }
                Err(error) => error,
            };
            assert_eq!(error, "typed boolean[] array received a non-boolean any value");
        });

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_typed_array_helpers_materialize_buffer_backed_views() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_source_string_literal(11, "length").expect("length literal should register");
        register_source_string_literal(12, "byteLength")
            .expect("byteLength literal should register");
        register_source_string_literal(13, "byteOffset")
            .expect("byteOffset literal should register");
        register_source_string_literal(14, "buffer").expect("buffer literal should register");

        let buffer = source_create_array_buffer(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER,
            8,
        );
        let bytes = source_create_typed_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
            u64::from(SOURCE_TYPED_ARRAY_KIND_UINT8),
            buffer,
            UNDEFINED_VALUE,
            UNDEFINED_VALUE,
            1,
        );
        let words = source_create_typed_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
            u64::from(SOURCE_TYPED_ARRAY_KIND_UINT16),
            buffer,
            0,
            UNDEFINED_VALUE,
            3,
        );
        let short = source_create_typed_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
            u64::from(SOURCE_TYPED_ARRAY_KIND_UINT16),
            3,
            UNDEFINED_VALUE,
            UNDEFINED_VALUE,
            1,
        );

        assert_eq!(
            source_typed_array_length(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
                bytes,
            ),
            8
        );
        assert_eq!(
            source_typed_array_length(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
                words,
            ),
            4
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                words,
                11,
            ),
            4.0f64.to_bits()
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                words,
                12,
            ),
            8.0f64.to_bits()
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                words,
                13,
            ),
            0.0f64.to_bits()
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                words,
                14,
            ),
            buffer
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                buffer,
                12,
            ),
            8.0f64.to_bits()
        );

        assert_eq!(
            source_store_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
                bytes,
                0,
                255,
            ),
            255
        );
        assert_eq!(
            source_store_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
                bytes,
                1,
                1,
            ),
            1
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                words,
                0,
            ),
            u64::from(u16::from_ne_bytes([255, 1]))
        );
        assert_eq!(
            source_typed_array_length(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
                short,
            ),
            3
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                short,
                12,
            ),
            6.0f64.to_bits()
        );

        reset_source_helper_state();
    }

    #[test]
    fn source_typed_array_helpers_copy_array_like_inputs() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();

        let source_array =
            with_registry(|registry| create_source_array_from_values(registry, &[1, 2, 255]));
        let copied = source_create_typed_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
            u64::from(SOURCE_TYPED_ARRAY_KIND_UINT8),
            source_array,
            UNDEFINED_VALUE,
            UNDEFINED_VALUE,
            1,
        );
        assert_eq!(
            source_typed_array_length(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
                copied,
            ),
            3
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                copied,
                0,
            ),
            1
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                copied,
                2,
            ),
            255
        );

        let copied_again = source_create_typed_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
            u64::from(SOURCE_TYPED_ARRAY_KIND_UINT16),
            copied,
            UNDEFINED_VALUE,
            UNDEFINED_VALUE,
            1,
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                copied_again,
                1,
            ),
            2
        );

        reset_source_helper_state();
    }

    #[test]
    fn source_data_view_helpers_share_array_buffer_storage() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        register_source_string_literal(11, "byteLength")
            .expect("byteLength literal should register");
        register_source_string_literal(12, "byteOffset")
            .expect("byteOffset literal should register");
        register_source_string_literal(13, "buffer").expect("buffer literal should register");

        let buffer = source_create_array_buffer(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER,
            8,
        );
        let view = source_create_data_view(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW,
            buffer,
            2,
            4,
            7,
        );
        let bytes = source_create_typed_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
            u64::from(SOURCE_TYPED_ARRAY_KIND_UINT8),
            buffer,
            2,
            4,
            7,
        );

        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                view,
                11,
            ),
            4.0f64.to_bits()
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                view,
                12,
            ),
            2.0f64.to_bits()
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                view,
                13,
            ),
            buffer
        );

        assert_eq!(
            source_data_view_set(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
                view,
                u64::from(SOURCE_TYPED_ARRAY_KIND_UINT16),
                0,
                0x1234,
                0,
            ),
            0x1234
        );
        assert_eq!(
            source_data_view_get(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_DATA_VIEW_GET,
                view,
                u64::from(SOURCE_TYPED_ARRAY_KIND_UINT16),
                0,
                0,
            ),
            0x1234
        );
        assert_eq!(
            source_data_view_set(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
                view,
                u64::from(SOURCE_TYPED_ARRAY_KIND_UINT32),
                0,
                0x01020304,
                1,
            ),
            0x01020304
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                bytes,
                0,
            ),
            4
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                bytes,
                1,
            ),
            3
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                bytes,
                2,
            ),
            2
        );
        assert_eq!(
            source_load_typed_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
                bytes,
                3,
            ),
            1
        );

        reset_source_helper_state();
    }

    #[test]
    fn source_async_helpers_run_vthread_tasks_and_resolve_promise_all() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        let vthread = source_create_vthread(ptr::null_mut(), SOURCE_RUNTIME_HELPER_CREATE_VTHREAD);
        let tasks = lir_allocate(12, CompilerIntrinsicObjectFamily::Array as u32);
        let args = lir_allocate(13, CompilerIntrinsicObjectFamily::Array as u32);
        let callee =
            u64::try_from(source_test_add as usize).expect("callee address should fit u64");
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            1,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            2,
        );
        let task = source_vthread_run_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
            vthread,
            callee,
            args,
        );

        assert_eq!(
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
                tasks,
                SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC as u64,
                task,
            ),
            1
        );

        let all = source_promise_all(ptr::null_mut(), SOURCE_RUNTIME_HELPER_PROMISE_ALL, tasks);
        let results = source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, all);

        assert_eq!(
            source_array_length(ptr::null_mut(), SOURCE_RUNTIME_HELPER_ARRAY_LENGTH, results),
            1
        );
        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                results,
                0,
            ),
            3
        );

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_async_helpers_resume_compiled_async_promises_from_promise_all() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_async_resume_test_state();
        reset_compiler_intrinsic_state();
        reset_bootstrap_call_targets();

        register_bootstrap_managed_function(91_002, source_test_async_resume_identity as usize)
            .expect("compiled async resume target should register");

        let owner = VThread::new();
        let vthread = source_create_vthread(ptr::null_mut(), SOURCE_RUNTIME_HELPER_CREATE_VTHREAD);
        let tasks = lir_allocate(12, CompilerIntrinsicObjectFamily::Array as u32);
        let args = lir_allocate(13, CompilerIntrinsicObjectFamily::Array as u32);
        let callee =
            u64::try_from(source_test_add as usize).expect("callee address should fit u64");
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            4,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            5,
        );
        let task = source_vthread_run_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
            vthread,
            callee,
            args,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            tasks,
            SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC as u64,
            task,
        );
        let awaited = source_promise_all(ptr::null_mut(), SOURCE_RUNTIME_HELPER_PROMISE_ALL, tasks);

        let promise = lir_allocate(31, CompilerIntrinsicObjectFamily::Promise as u32);
        let activation = lir_allocate(32, CompilerIntrinsicObjectFamily::AsyncActivation as u32);
        lir_initialize_async_activation(activation, 88, NULL_VALUE, promise, NULL_VALUE, UNDEFINED_VALUE, 1);

        with_current_source_vthread(Some(owner.clone()), || {
            source_register_compiled_async(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
                activation,
                91_002,
            );
            lir_await(activation, awaited, 9);
            source_process_compiled_async(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
                activation,
            );
        });

        let results = source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, promise);
        assert_eq!(
            source_array_length(ptr::null_mut(), SOURCE_RUNTIME_HELPER_ARRAY_LENGTH, results),
            1
        );
        assert_eq!(
            source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                results,
                0,
            ),
            9
        );
        assert_eq!(
            async_resume_test_state()
                .lock()
                .expect("async resume test state lock should not be poisoned")
                .resumes,
            vec![(activation, 1, 9, results)]
        );

        owner
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source async test cleanup"))
            .wait();
        reset_bootstrap_call_targets();
        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_async_helpers_resume_compiled_async_promises_from_promise_all_across_multiple_vthreads(
    ) {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_async_resume_test_state();
        reset_compiler_intrinsic_state();
        reset_bootstrap_call_targets();

        register_bootstrap_managed_function(91_003, source_test_async_resume_identity as usize)
            .expect("compiled async resume target should register");

        let owner = VThread::new();
        let tasks = lir_allocate(42, CompilerIntrinsicObjectFamily::Array as u32);
        let callee =
            u64::try_from(source_test_add as usize).expect("callee address should fit u64");
        let expected = [4u64, 8u64, 12u64, 16u64];

        for (index, base) in [1u64, 3, 5, 7].into_iter().enumerate() {
            let vthread =
                source_create_vthread(ptr::null_mut(), SOURCE_RUNTIME_HELPER_CREATE_VTHREAD);
            let args = lir_allocate(
                50 + u32::try_from(index).expect("index should fit u32"),
                CompilerIntrinsicObjectFamily::Array as u32,
            );
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
                args,
                SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
                base,
            );
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
                args,
                SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
                base + 2,
            );
            let task = source_vthread_run_array(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
                vthread,
                callee,
                args,
            );
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
                tasks,
                SOURCE_CONSOLE_LOG_ARG_KIND_DYNAMIC as u64,
                task,
            );
        }

        let awaited = source_promise_all(ptr::null_mut(), SOURCE_RUNTIME_HELPER_PROMISE_ALL, tasks);

        let promise = lir_allocate(71, CompilerIntrinsicObjectFamily::Promise as u32);
        let activation = lir_allocate(72, CompilerIntrinsicObjectFamily::AsyncActivation as u32);
        lir_initialize_async_activation(activation, 88, NULL_VALUE, promise, NULL_VALUE, UNDEFINED_VALUE, 1);

        with_current_source_vthread(Some(owner.clone()), || {
            source_register_compiled_async(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
                activation,
                91_003,
            );
            lir_await(activation, awaited, 9);
            source_process_compiled_async(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
                activation,
            );
        });

        let state_summary = |value: Value| {
            with_registry(|registry| registry.async_values.get(&value).cloned()).map(|entry| {
                let guard = entry
                    .state
                    .lock()
                    .expect("source async handle state lock should not be poisoned");
                match &*guard {
                    SourceAsyncHandleState::PendingTask(state) => format!(
                        "PendingTask(in_progress={}, driver_started={}, has_task={})",
                        state.in_progress,
                        state.driver_started,
                        state.task.is_some()
                    ),
                    SourceAsyncHandleState::PendingReadFile(state) => format!(
                        "PendingReadFile(in_progress={}, driver_started={})",
                        state.in_progress,
                        state.driver_started
                    ),
                    SourceAsyncHandleState::PendingHttpRequest(state) => format!(
                        "PendingHttpRequest(in_progress={}, driver_started={})",
                        state.in_progress,
                        state.driver_started
                    ),
                    SourceAsyncHandleState::PendingAll(state) => format!(
                        "PendingAll(in_progress={}, driver_started={}, handles={})",
                        state.in_progress,
                        state.driver_started,
                        state.handles.len()
                    ),
                    SourceAsyncHandleState::PendingCompiledPromise(_) => {
                        "PendingCompiledPromise".to_string()
                    }
                    SourceAsyncHandleState::Settled(value) => format!("Settled(0x{value:x})"),
                    SourceAsyncHandleState::Rejected(value) => format!("Rejected(0x{value:x})"),
                }
            })
        };

        let task_handles = with_registry(|registry| {
            array_values_snapshot(registry, tasks)
                .expect("task array should remain readable while compiled async is pending")
        });

        let mut settled = false;
        for _ in 0..1_000 {
            let is_terminal = with_registry(|registry| registry.async_values.get(&promise).cloned())
                .map(|entry| {
                    let guard = entry
                        .state
                        .lock()
                        .expect("source async handle state lock should not be poisoned");
                    matches!(
                        &*guard,
                        SourceAsyncHandleState::Settled(_) | SourceAsyncHandleState::Rejected(_)
                    )
                })
                .unwrap_or(false);
            if is_terminal {
                settled = true;
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }

        assert!(
            settled,
            "compiled async promise did not settle; promise={}, awaited={}, tasks={:?}",
            state_summary(promise).unwrap_or_else(|| "missing".to_string()),
            state_summary(awaited).unwrap_or_else(|| "missing".to_string()),
            task_handles
                .iter()
                .map(|handle| state_summary(*handle).unwrap_or_else(|| "missing".to_string()))
                .collect::<Vec<_>>()
        );

        let results = source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, promise);
        assert_eq!(
            source_array_length(ptr::null_mut(), SOURCE_RUNTIME_HELPER_ARRAY_LENGTH, results),
            u64::try_from(expected.len()).expect("expected result length should fit u64")
        );
        for (index, expected_value) in expected.into_iter().enumerate() {
            assert_eq!(
                source_load_array_element(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                    results,
                    u64::try_from(index).expect("result index should fit u64"),
                ),
                expected_value
            );
        }
        assert_eq!(
            async_resume_test_state()
                .lock()
                .expect("async resume test state lock should not be poisoned")
                .resumes,
            vec![(activation, 1, 9, results)]
        );

        owner
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source async test cleanup"))
            .wait();
        reset_bootstrap_call_targets();
        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_fs_promises_read_file_uses_current_vthread_for_host_completion() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();

        let expected = fs::read_to_string("Cargo.toml")
            .expect("Cargo.toml should be readable during source helper tests");
        let owner = VThread::new();
        let path = with_registry(|registry| create_source_string_value(registry, "Cargo.toml"));
        let encoding = with_registry(|registry| create_source_string_value(registry, "utf-8"));
        let handle = with_current_source_vthread(Some(owner.clone()), || {
            source_builtin_fs_promises_read_file(ptr::null_mut(), path, encoding)
        });

        let entry = with_registry(|registry| registry.async_values.get(&handle).cloned())
            .expect("fs/promises.readFile should register a pending async handle");
        let (bytes, callback_home_domain) = {
            let guard = entry
                .state
                .lock()
                .expect("source async readFile state lock should not be poisoned");
            match &*guard {
                SourceAsyncHandleState::PendingReadFile(state) => {
                    let task = state
                        .task
                        .as_ref()
                        .expect("source async readFile task should remain pending before resolution");
                    let bytes = task.join().expect("source async readFile task should succeed");
                    let telemetry = task.telemetry_snapshot();
                    (bytes, telemetry.callback_home_domain)
                }
                other => panic!(
                    "expected pending readFile source async state, got {:?}",
                    std::mem::discriminant(other)
                ),
            }
        };

        assert_eq!(String::from_utf8(bytes).expect("UTF-8 bytes should decode"), expected);
        assert_eq!(
            callback_home_domain,
            Some(AsyncContextDomain::VThread(owner.id()))
        );

        owner
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source async test cleanup"))
            .wait();
        reset_source_helper_state();
    }

    #[test]
    fn source_fs_read_file_callback_runs_on_the_owning_vthread() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_fs_read_file_callback_test_state();

        let expected = fs::read_to_string("Cargo.toml")
            .expect("Cargo.toml should be readable during source helper tests");
        let owner = VThread::new();
        let path = with_registry(|registry| create_source_string_value(registry, "Cargo.toml"));
        let encoding = with_registry(|registry| create_source_string_value(registry, "utf-8"));
        let callback = u64::try_from(source_test_fs_read_file_callback as usize)
            .expect("source test callback address should fit u64");

        assert_eq!(
            with_current_source_vthread(Some(owner.clone()), || {
                source_builtin_fs_read_file(ptr::null_mut(), path, encoding, callback)
            }),
            UNDEFINED_VALUE
        );

        let (state, ready) = fs_read_file_callback_test_state();
        let guard = state
            .lock()
            .expect("fs readFile callback test state lock should not be poisoned");
        let (guard, wait_result) = ready
            .wait_timeout_while(guard, Duration::from_secs(3), |state| state.calls.is_empty())
            .expect("fs readFile callback wait should not be poisoned");
        assert!(
            !wait_result.timed_out(),
            "source fs.readFile callback should run before the wait timeout"
        );
        assert_eq!(guard.calls.len(), 1);
        let call = guard.calls[0].clone();
        drop(guard);

        assert_eq!(call.error, NULL_VALUE);
        assert_eq!(call.owner_id, owner.id());
        let observed = with_registry(|registry| {
            source_string_value_text(registry, call.value, "source fs.readFile callback value")
        })
        .expect("source fs.readFile callback should receive a string value");
        assert_eq!(observed, expected);

        owner
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source async test cleanup"))
            .wait();
        reset_source_helper_state();
    }

    #[test]
    fn source_http_get_awaits_to_a_text_response_object() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();

        let listener = TcpListener::bind("127.0.0.1:0")
            .expect("loopback HTTP listener should bind for source helper test");
        let addr = listener
            .local_addr()
            .expect("loopback HTTP listener should report its address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener
                .accept()
                .expect("loopback HTTP listener should accept one client");
            let mut request = [0u8; 2048];
            let read_len = stream
                .read(&mut request)
                .expect("loopback HTTP server should read the request");
            let request_text = String::from_utf8_lossy(&request[..read_len]);
            assert!(
                request_text.starts_with("GET /source HTTP/1.1\r\n"),
                "expected an HTTP GET request line, got {:?}",
                request_text.lines().next()
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 12\r\nX-Mode: test\r\n\r\nsource works"
            )
            .expect("loopback HTTP server should write its response");
        });

        let owner = VThread::new();
        let url = with_registry(|registry| {
            create_source_string_value(registry, format!("http://{addr}/source"))
        });
        let handle = with_current_source_vthread(Some(owner.clone()), || {
            source_builtin_http_get(ptr::null_mut(), url, UNDEFINED_VALUE)
        });
        let response = source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, handle);
        server
            .join()
            .expect("loopback HTTP server should finish cleanly");

        let status_code_key =
            with_registry(|registry| ensure_source_property_key_for_name(registry, "statusCode"));
        let status_message_key = with_registry(|registry| {
            ensure_source_property_key_for_name(registry, "statusMessage")
        });
        let body_key = with_registry(|registry| ensure_source_property_key_for_name(registry, "body"));
        let ok_key = with_registry(|registry| ensure_source_property_key_for_name(registry, "ok"));
        let headers_key = with_registry(|registry| ensure_source_property_key_for_name(registry, "headers"));

        let status_code = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            response,
            status_code_key,
        );
        let status_message = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            response,
            status_message_key,
        );
        let body = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            response,
            body_key,
        );
        let ok = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            response,
            ok_key,
        );
        let headers = source_load_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
            response,
            headers_key,
        );

        assert_eq!(status_code, 200);
        assert_eq!(ok, 1);
        assert_eq!(
            with_registry(|registry| {
                source_string_value_text(registry, status_message, "source HTTP status message")
            })
            .expect("HTTP response status message should be a string"),
            "OK"
        );
        assert_eq!(
            with_registry(|registry| source_string_value_text(registry, body, "source HTTP body"))
                .expect("HTTP response body should be a string"),
            "source works"
        );
        let header_count = source_array_length(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_LENGTH,
            headers,
        );
        assert!(header_count >= 1);
        let mut found_mode_header = false;
        for index in 0..header_count {
            let header = source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                headers,
                index,
            );
            let header_name = source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                header,
                0,
            );
            let header_value = source_load_array_element(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
                header,
                1,
            );
            let header_name = with_registry(|registry| {
                source_string_value_text(registry, header_name, "source HTTP header name")
            })
            .expect("HTTP header name should be a string");
            let header_value = with_registry(|registry| {
                source_string_value_text(registry, header_value, "source HTTP header value")
            })
            .expect("HTTP header value should be a string");
            if header_name.eq_ignore_ascii_case("x-mode") && header_value == "test" {
                found_mode_header = true;
                break;
            }
        }
        assert!(found_mode_header, "expected the HTTP response headers to include x-mode: test");

        owner
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source async test cleanup"))
            .wait();
        reset_source_helper_state();
    }

    #[test]
    fn source_async_helpers_run_vthread_tasks_from_argument_arrays() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        let vthread = source_create_vthread(ptr::null_mut(), SOURCE_RUNTIME_HELPER_CREATE_VTHREAD);
        let args = lir_allocate(18, CompilerIntrinsicObjectFamily::Array as u32);
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            1,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            2,
        );
        source_array_push(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
            args,
            SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
            3,
        );
        let callee =
            u64::try_from(source_test_sum_3 as usize).expect("callee address should fit u64");

        let task = source_vthread_run_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
            vthread,
            callee,
            args,
        );

        assert_eq!(
            source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, task),
            6
        );

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_async_helpers_run_vthread_tasks_with_more_than_sixteen_arguments() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        let vthread = source_create_vthread(ptr::null_mut(), SOURCE_RUNTIME_HELPER_CREATE_VTHREAD);
        let args = lir_allocate(19, CompilerIntrinsicObjectFamily::Array as u32);
        for value in 1..=17 {
            source_array_push(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
                args,
                SOURCE_CONSOLE_LOG_ARG_KIND_RAW_I64 as u64,
                value,
            );
        }
        let callee =
            u64::try_from(source_test_sum_17 as usize).expect("callee address should fit u64");

        let task = source_vthread_run_array(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
            vthread,
            callee,
            args,
        );

        assert_eq!(
            source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, task),
            153
        );

        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_compiled_async_promises_register_settle_and_resume() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_async_resume_test_state();
        reset_compiler_intrinsic_state();
        reset_bootstrap_call_targets();

        let promise = lir_allocate(21, CompilerIntrinsicObjectFamily::Promise as u32);
        let activation = lir_allocate(22, CompilerIntrinsicObjectFamily::AsyncActivation as u32);
        lir_initialize_async_activation(activation, 77, NULL_VALUE, promise, NULL_VALUE, UNDEFINED_VALUE, 1);
        source_register_compiled_async(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
            activation,
            91_000,
        );
        source_settle_compiled_async_fulfill(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
            activation,
            33,
        );

        assert_eq!(
            source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, promise),
            33
        );

        reset_bootstrap_call_targets();
        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_compiled_async_promises_schedule_continuations_on_owner_vthread() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_async_resume_test_state();
        reset_compiler_intrinsic_state();
        reset_bootstrap_call_targets();

        register_bootstrap_managed_function(91_001, source_test_async_resume as usize)
            .expect("compiled async resume target should register");

        let owner = VThread::new();
        let promise = lir_allocate(31, CompilerIntrinsicObjectFamily::Promise as u32);
        let activation = lir_allocate(32, CompilerIntrinsicObjectFamily::AsyncActivation as u32);
        lir_initialize_async_activation(activation, 88, NULL_VALUE, promise, NULL_VALUE, UNDEFINED_VALUE, 1);

        with_current_source_vthread(Some(owner.clone()), || {
            source_register_compiled_async(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
                activation,
                91_001,
            );
            lir_await(activation, 41, 7);
            source_process_compiled_async(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
                activation,
            );
        });

        assert_eq!(
            source_await_value(ptr::null_mut(), SOURCE_RUNTIME_HELPER_AWAIT_VALUE, promise),
            42
        );
        assert_eq!(
            async_resume_test_state()
                .lock()
                .expect("async resume test state lock should not be poisoned")
                .resumes,
            vec![(activation, 1, 7, 41)]
        );

        owner
            .shutdown(ShutdownRequest::cancel_pending().with_reason("source async test cleanup"))
            .wait();
        reset_bootstrap_call_targets();
        reset_compiler_intrinsic_state();
        reset_source_helper_state();
    }

    #[test]
    fn source_property_helpers_define_delete_and_follow_prototypes() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_source_string_literal(1, "value").expect("value literal should register");
        register_source_string_literal(2, "configurable")
            .expect("configurable literal should register");

        let receiver = lir_allocate(1, 0);
        let prototype = lir_allocate(2, 0);
        let descriptor = lir_allocate(3, 0);
        lir_store_location(receiver, 2, 17, 5);
        lir_store_location(receiver, 3, 23, 9);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            1,
            41,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            2,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            prototype,
            11,
            91,
        );

        assert_eq!(
            source_object_set_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
                receiver,
                prototype,
            ),
            receiver
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                receiver,
                11,
                descriptor,
            ),
            receiver
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                11,
            ),
            41
        );
        assert_eq!(
            source_delete_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY,
                receiver,
                11,
            ),
            1
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                11,
            ),
            91
        );

        let snapshot = snapshot_compiler_intrinsic_object(receiver)
            .expect("receiver snapshot should remain queryable");
        assert_eq!(
            snapshot
                .locations
                .get(&crate::runtime::compiler_intrinsics::CompilerIntrinsicLocation::PrototypeVersionToken(17)),
            Some(&6)
        );
        assert_eq!(
            snapshot
                .locations
                .get(&crate::runtime::compiler_intrinsics::CompilerIntrinsicLocation::DescriptorVersionToken(23)),
            Some(&11)
        );
    }

    #[test]
    fn strict_delete_reports_non_configurable_own_properties() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_source_string_literal(1, "value").expect("value literal should register");
        register_source_string_literal(2, "configurable")
            .expect("configurable literal should register");

        let receiver = lir_allocate(1, 0);
        let descriptor = lir_allocate(2, 0);
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            1,
            41,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            2,
            0,
        );
        source_object_define_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
            receiver,
            1,
            descriptor,
        );

        assert_eq!(
            source_delete_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY,
                receiver,
                1,
            ),
            0
        );
        let strict_error =
            with_registry(|registry| super::delete_named_property(registry, receiver, 1, true))
                .expect_err("strict delete should reject non-configurable own properties");
        assert!(strict_error.contains("non-configurable"));
        assert_eq!(
            source_delete_named_property_strict(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT,
                receiver,
                99,
            ),
            1
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                1,
            ),
            41
        );
    }

    #[test]
    fn source_define_property_preserves_unspecified_fields_on_existing_data_properties() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_common_descriptor_literals();

        let receiver = lir_allocate(1, 0);
        let initial_descriptor = lir_allocate(2, 0);
        let update_descriptor = lir_allocate(3, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            1,
            7,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            2,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            3,
            1,
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                receiver,
                11,
                initial_descriptor,
            ),
            receiver
        );

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            update_descriptor,
            2,
            0,
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                receiver,
                11,
                update_descriptor,
            ),
            receiver
        );

        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                11,
            ),
            7
        );
        with_registry(|registry| {
            let property = super::own_property_value(registry, receiver, 11)
                .expect("data property should stay installed");
            assert_eq!(property.kind, super::SourcePropertyKind::Data);
            assert_eq!(property.value, 7);
            assert!(!property.writable);
            assert!(property.configurable);
            assert!(!property.enumerable);
        });

        let strict_error = with_registry(|registry| {
            store_named_property(ptr::null_mut(), registry, receiver, 11, 41, true)
        })
        .expect_err("data property update should preserve the new non-writable attribute");
        assert!(strict_error.contains("non-writable"));
    }

    #[test]
    fn source_define_property_preserves_unspecified_fields_on_existing_accessor_properties() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_common_descriptor_literals();

        let getter_handle = register_source_getter_callback(source_test_getter)
            .expect("getter callback should register");
        let setter_handle = register_source_setter_callback(source_test_setter)
            .expect("setter callback should register");
        let receiver = lir_allocate(1, 0);
        let initial_descriptor = lir_allocate(2, 0);
        let update_descriptor = lir_allocate(3, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            5,
            getter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            6,
            setter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            3,
            1,
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                receiver,
                17,
                initial_descriptor,
            ),
            receiver
        );

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            update_descriptor,
            4,
            1,
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                receiver,
                17,
                update_descriptor,
            ),
            receiver
        );

        assert_eq!(
            source_store_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
                receiver,
                17,
                9,
            ),
            9
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                17,
            ),
            10
        );
        with_registry(|registry| {
            let property = super::own_property_value(registry, receiver, 17)
                .expect("accessor property should stay installed");
            assert_eq!(property.kind, super::SourcePropertyKind::Accessor);
            assert!(property.getter.is_some());
            assert!(property.setter.is_some());
            assert!(property.enumerable);
            assert!(property.configurable);
        });
    }

    #[test]
    fn source_reflect_define_property_rejects_invalid_non_configurable_updates() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        register_common_descriptor_literals();

        let receiver = lir_allocate(1, 0);
        let initial_descriptor = lir_allocate(2, 0);
        let update_descriptor = lir_allocate(3, 0);
        let reconfigure_descriptor = lir_allocate(4, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            1,
            7,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            initial_descriptor,
            2,
            0,
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                receiver,
                23,
                initial_descriptor,
            ),
            receiver
        );

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            update_descriptor,
            1,
            9,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            reconfigure_descriptor,
            3,
            1,
        );

        assert_eq!(
            source_reflect_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY,
                receiver,
                23,
                update_descriptor,
            ),
            0
        );
        assert_eq!(
            source_reflect_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY,
                receiver,
                23,
                reconfigure_descriptor,
            ),
            0
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                23,
            ),
            7
        );
        with_registry(|registry| {
            let property = super::own_property_value(registry, receiver, 23)
                .expect("non-configurable property should stay installed");
            assert_eq!(property.kind, super::SourcePropertyKind::Data);
            assert_eq!(property.value, 7);
            assert!(!property.writable);
            assert!(!property.configurable);
        });
    }

    #[test]
    fn source_reflect_helpers_report_failures_without_panicking() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_source_string_literal(1, "get").expect("get literal should register");

        let receiver = lir_allocate(1, 0);
        let descriptor = lir_allocate(2, 0);
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            1,
            77,
        );

        assert_eq!(
            source_reflect_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY,
                receiver,
                9,
                descriptor,
            ),
            0
        );
        assert_eq!(
            source_reflect_set_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE,
                receiver,
                receiver,
            ),
            0
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                9,
            ),
            UNDEFINED_VALUE
        );
    }

    #[test]
    fn source_property_helpers_execute_accessor_descriptors_across_prototypes() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_source_string_literal(1, "get").expect("get literal should register");
        register_source_string_literal(2, "set").expect("set literal should register");
        register_source_string_literal(3, "configurable")
            .expect("configurable literal should register");

        let getter: SourceGetterCallback = source_test_getter;
        let setter: SourceSetterCallback = source_test_setter;
        let getter_handle =
            register_source_getter_callback(getter).expect("getter callback should register");
        let setter_handle =
            register_source_setter_callback(setter).expect("setter callback should register");

        let receiver = lir_allocate(1, 0);
        let prototype = lir_allocate(2, 0);
        let descriptor = lir_allocate(3, 0);
        lir_store_location(receiver, 3, 23, 9);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            1,
            getter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            2,
            setter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            3,
            1,
        );

        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                prototype,
                11,
                descriptor,
            ),
            prototype
        );
        assert_eq!(
            source_object_set_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
                receiver,
                prototype,
            ),
            receiver
        );
        assert_eq!(
            source_store_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
                receiver,
                11,
                41,
            ),
            41
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                11,
            ),
            42
        );

        let state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned")
            .clone();
        assert_eq!(state.setter_calls, vec![(receiver, 41)]);
        assert_eq!(state.getter_receivers, vec![receiver]);

        let snapshot = snapshot_compiler_intrinsic_object(receiver)
            .expect("receiver snapshot should remain queryable");
        assert_eq!(
            snapshot
                .locations
                .get(&crate::runtime::compiler_intrinsics::CompilerIntrinsicLocation::DescriptorVersionToken(23)),
            Some(&9)
        );
    }

    #[test]
    fn source_object_define_properties_supports_accessor_descriptors() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_source_string_literal(1, "get").expect("get literal should register");
        register_source_string_literal(2, "set").expect("set literal should register");

        let getter_handle = register_source_getter_callback(source_test_getter)
            .expect("getter callback should register");
        let setter_handle = register_source_setter_callback(source_test_setter)
            .expect("setter callback should register");

        let receiver = lir_allocate(1, 0);
        let descriptor = lir_allocate(2, 0);
        let descriptors = lir_allocate(3, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            1,
            getter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            2,
            setter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptors,
            17,
            descriptor,
        );

        assert_eq!(
            source_object_define_properties(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES,
                receiver,
                descriptors,
            ),
            receiver
        );
        with_registry(|registry| {
            let property = super::own_property_value(registry, receiver, 17)
                .expect("defineProperties should install the receiver property");
            assert!(
                property.getter.is_some() && property.setter.is_some(),
                "defineProperties should install an accessor descriptor, found {property:?}"
            );
        });

        assert_eq!(
            source_store_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
                receiver,
                17,
                9,
            ),
            9
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                17,
            ),
            10
        );

        let state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned")
            .clone();
        assert_eq!(state.setter_calls, vec![(receiver, 9)]);
        assert_eq!(state.getter_receivers, vec![receiver]);
    }

    #[test]
    fn source_get_prototype_helpers_return_null_or_the_current_prototype() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();

        let receiver = lir_allocate(1, 0);
        let prototype = lir_allocate(2, 0);

        assert_eq!(
            source_object_get_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE,
                receiver,
            ),
            NULL_VALUE
        );
        assert_eq!(
            source_reflect_get_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE,
                receiver,
            ),
            NULL_VALUE
        );
        assert_eq!(
            source_object_set_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
                receiver,
                prototype,
            ),
            receiver
        );
        assert_eq!(
            source_object_get_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE,
                receiver,
            ),
            prototype
        );
        assert_eq!(
            source_reflect_get_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE,
                receiver,
            ),
            prototype
        );
    }

    #[test]
    fn source_get_own_property_descriptor_helpers_ignore_prototypes_and_materialize_flags() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_common_descriptor_literals();

        let receiver = lir_allocate(1, 0);
        let prototype = lir_allocate(2, 0);
        let descriptor = lir_allocate(3, 0);
        let prototype_descriptor = lir_allocate(4, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            1,
            7,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            2,
            0,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            3,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            4,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            prototype_descriptor,
            1,
            99,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            prototype_descriptor,
            3,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            prototype_descriptor,
            4,
            1,
        );

        source_object_define_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
            receiver,
            17,
            descriptor,
        );
        source_object_define_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
            prototype,
            19,
            prototype_descriptor,
        );
        source_object_set_prototype(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
            receiver,
            prototype,
        );

        assert_eq!(
            source_object_get_own_property_descriptor(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR,
                receiver,
                19,
            ),
            UNDEFINED_VALUE
        );
        let descriptor_object = source_object_get_own_property_descriptor(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR,
            receiver,
            17,
        );
        let reflect_descriptor_object = source_reflect_get_own_property_descriptor(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR,
            receiver,
            17,
        );

        for materialized in [descriptor_object, reflect_descriptor_object] {
            assert_eq!(
                source_load_named_property(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                    materialized,
                    1,
                ),
                7
            );
            assert_eq!(
                source_load_named_property(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                    materialized,
                    2,
                ),
                0
            );
            assert_eq!(
                source_load_named_property(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                    materialized,
                    3,
                ),
                1
            );
            assert_eq!(
                source_load_named_property(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                    materialized,
                    4,
                ),
                1
            );
            assert_eq!(
                source_load_named_property(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                    materialized,
                    5,
                ),
                UNDEFINED_VALUE
            );
            assert_eq!(
                source_load_named_property(
                    ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                    materialized,
                    6,
                ),
                UNDEFINED_VALUE
            );
        }
    }

    #[test]
    fn source_get_own_property_descriptors_roundtrips_data_and_accessor_properties() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_common_descriptor_literals();

        let getter_handle = register_source_getter_callback(source_test_getter)
            .expect("getter callback should register");
        let setter_handle = register_source_setter_callback(source_test_setter)
            .expect("setter callback should register");

        let source = lir_allocate(1, 0);
        let clone = lir_allocate(2, 0);
        let data_descriptor = lir_allocate(3, 0);
        let accessor_descriptor = lir_allocate(4, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            data_descriptor,
            1,
            31,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            data_descriptor,
            2,
            0,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            data_descriptor,
            3,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            accessor_descriptor,
            5,
            getter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            accessor_descriptor,
            6,
            setter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            accessor_descriptor,
            3,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            accessor_descriptor,
            4,
            1,
        );

        source_object_define_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
            source,
            17,
            data_descriptor,
        );
        source_object_define_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
            source,
            19,
            accessor_descriptor,
        );

        let descriptors = source_object_get_own_property_descriptors(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS,
            source,
        );
        assert_ne!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                descriptors,
                17,
            ),
            UNDEFINED_VALUE
        );
        assert_ne!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                descriptors,
                19,
            ),
            UNDEFINED_VALUE
        );

        source_object_define_properties(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES,
            clone,
            descriptors,
        );

        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                clone,
                17,
            ),
            31
        );
        let readonly_error = with_registry(|registry| {
            store_named_property(ptr::null_mut(), registry, clone, 17, 41, true)
        })
        .expect_err("cloned data descriptor should preserve non-writable semantics");
        assert!(readonly_error.contains("non-writable"));

        assert_eq!(
            source_store_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
                clone,
                19,
                9,
            ),
            9
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                clone,
                19,
            ),
            10
        );

        let state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned")
            .clone();
        assert_eq!(state.setter_calls, vec![(clone, 9)]);
        assert_eq!(state.getter_receivers, vec![clone]);
    }

    #[test]
    fn source_reflect_get_and_has_follow_target_prototypes_and_explicit_receivers() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_common_descriptor_literals();

        let getter_handle = register_source_getter_callback(source_test_getter)
            .expect("getter callback should register");
        let target = lir_allocate(1, 0);
        let receiver = lir_allocate(2, 0);
        let prototype = lir_allocate(3, 0);
        let descriptor = lir_allocate(4, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            5,
            getter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            descriptor,
            3,
            1,
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                prototype,
                17,
                descriptor,
            ),
            prototype
        );
        assert_eq!(
            source_object_set_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
                target,
                prototype,
            ),
            target
        );
        accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned")
            .values
            .insert(receiver, 40);

        assert_eq!(
            source_reflect_has(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_HAS,
                target,
                17,
            ),
            1
        );
        assert_eq!(
            source_reflect_has(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_HAS,
                target,
                99,
            ),
            0
        );
        assert_eq!(
            source_reflect_get(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_GET,
                target,
                17,
                receiver,
            ),
            41
        );

        let state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned")
            .clone();
        assert_eq!(state.getter_receivers, vec![receiver]);
    }

    #[test]
    fn source_reflect_set_applies_receiver_semantics_and_reports_failures() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();
        reset_compiler_intrinsic_state();
        register_common_descriptor_literals();

        let setter_handle = register_source_setter_callback(source_test_setter)
            .expect("setter callback should register");
        let target = lir_allocate(1, 0);
        let receiver = lir_allocate(2, 0);
        let prototype = lir_allocate(3, 0);
        let writable_descriptor = lir_allocate(4, 0);
        let readonly_descriptor = lir_allocate(5, 0);
        let accessor_descriptor = lir_allocate(6, 0);

        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            writable_descriptor,
            1,
            7,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            writable_descriptor,
            2,
            1,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            readonly_descriptor,
            1,
            9,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            readonly_descriptor,
            2,
            0,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            accessor_descriptor,
            6,
            setter_handle,
        );
        source_store_named_property(
            ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
            accessor_descriptor,
            3,
            1,
        );

        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                prototype,
                17,
                writable_descriptor,
            ),
            prototype
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                prototype,
                19,
                readonly_descriptor,
            ),
            prototype
        );
        assert_eq!(
            source_object_define_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
                prototype,
                23,
                accessor_descriptor,
            ),
            prototype
        );
        assert_eq!(
            source_object_set_prototype(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
                target,
                prototype,
            ),
            target
        );

        assert_eq!(
            source_reflect_set(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_SET,
                target,
                17,
                41,
                receiver,
            ),
            1
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                receiver,
                17,
            ),
            41
        );
        assert_eq!(
            source_load_named_property(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
                prototype,
                17,
            ),
            7
        );

        assert_eq!(
            source_reflect_set(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_SET,
                target,
                23,
                55,
                receiver,
            ),
            1
        );
        assert_eq!(
            source_reflect_set(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_SET,
                target,
                19,
                77,
                receiver,
            ),
            0
        );
        assert_eq!(
            source_reflect_get(
                ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_REFLECT_GET,
                receiver,
                19,
                receiver,
            ),
            UNDEFINED_VALUE
        );

        let state = accessor_test_state()
            .lock()
            .expect("accessor test state lock should not be poisoned")
            .clone();
        assert_eq!(state.setter_calls, vec![(receiver, 55)]);
    }

    #[test]
    fn strict_store_reports_write_failures_for_read_only_and_getter_only_properties() {
        let _guard = source_helper_test_lock();
        reset_source_helper_state();
        reset_accessor_test_state();

        let getter_handle = register_source_getter_callback(source_test_getter)
            .expect("getter callback should register");
        let getter = with_registry(|registry| {
            super::decode_source_getter_callback(registry, getter_handle)
                .expect("registered getter handle should decode")
        });

        let receiver = 1;
        with_registry(|registry| {
            super::ensure_object_state(registry, receiver)
                .properties
                .insert(11, SourcePropertyDescriptor::data(7, false, true, true));
            super::ensure_object_state(registry, receiver)
                .properties
                .insert(
                    12,
                    SourcePropertyDescriptor::accessor(Some(getter), None, true, true),
                );
        });

        let readonly_error = with_registry(|registry| {
            store_named_property(ptr::null_mut(), registry, receiver, 11, 41, true)
        })
        .expect_err("strict write should reject non-writable own properties");
        assert!(readonly_error.contains("non-writable"));

        let accessor_error = with_registry(|registry| {
            store_named_property(ptr::null_mut(), registry, receiver, 12, 41, true)
        })
        .expect_err("strict write should reject getter-only accessor properties");
        assert!(accessor_error.contains("without a setter"));
    }
}
