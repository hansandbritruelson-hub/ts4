use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::mem;
use std::ptr;
use std::slice;
use std::sync::atomic::Ordering;

use super::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncResourceHandle, AsyncResourceKind,
};
use super::call_dispatch::{
    call_dynamic_value_function,
    resolve_bootstrap_foreign_function, resolve_bootstrap_managed_function,
};
use super::gc::handle_scope::{
    DELETED_VALUE, FALSE_VALUE, HOLE_VALUE, HandleScopeFlags, LocalHandle, NULL_VALUE,
    NativeFrameKind, PersistentHandle, PersistentHandleFlags, RuntimeThreadState, ScopedNativeCall,
    TRUE_VALUE, ThreadHandle, UNDEFINED_VALUE, UNINITIALIZED_VALUE, Value, decode_smi,
    is_heap_reference, is_singleton_immediate, is_smi, make_smi,
};
use super::gc::tracing_descriptor::{
    HeapObject, ObjectHeader, ObjectSidecar, decode_heap_reference, encode_heap_object,
    set_object_sidecar,
};

pub const TS4_ADDON_FEATURE_HANDLE_SCOPES: u64 = 1 << 0;
pub const TS4_ADDON_FEATURE_PERSISTENT_HANDLES: u64 = 1 << 1;
pub const TS4_ADDON_FEATURE_PINNING: u64 = 1 << 2;
pub const TS4_ADDON_FEATURE_ASYNC_RESOURCES: u64 = 1 << 3;
pub const TS4_ADDON_FEATURE_VALUE_TAGS: u64 = 1 << 4;
pub const TS4_ADDON_FEATURE_FOREIGN_CALLS: u64 = 1 << 5;
pub const TS4_ADDON_FEATURE_PROPERTY_HELPERS: u64 = 1 << 6;
pub const TS4_ADDON_FEATURE_MANAGED_CALLS: u64 = 1 << 7;
pub const TS4_ADDON_FEATURE_EXTERNAL_RESOURCES: u64 = 1 << 8;
pub const TS4_ADDON_V1_0_SUPPORTED_FEATURES: u64 = TS4_ADDON_FEATURE_HANDLE_SCOPES
    | TS4_ADDON_FEATURE_PERSISTENT_HANDLES
    | TS4_ADDON_FEATURE_PINNING
    | TS4_ADDON_FEATURE_ASYNC_RESOURCES;
pub const TS4_ADDON_V1_1_SUPPORTED_FEATURES: u64 = TS4_ADDON_V1_0_SUPPORTED_FEATURES
    | TS4_ADDON_FEATURE_VALUE_TAGS
    | TS4_ADDON_FEATURE_FOREIGN_CALLS;
pub const TS4_ADDON_SUPPORTED_FEATURES: u64 = TS4_ADDON_V1_1_SUPPORTED_FEATURES
    | TS4_ADDON_FEATURE_PROPERTY_HELPERS
    | TS4_ADDON_FEATURE_MANAGED_CALLS
    | TS4_ADDON_FEATURE_EXTERNAL_RESOURCES;

thread_local! {
    static LAST_ADDON_ERROR: RefCell<CString> =
        RefCell::new(CString::new("").expect("empty CString must be valid"));
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ts4AddonStatus {
    Ok = 0,
    InvalidArgument = 1,
    StateError = 2,
    Unsupported = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ts4AddonAsyncResourceKind {
    NativeAsyncResource = 1,
    NeutralHostCallback = 2,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddonOwnershipMode {
    RuntimeOwnedCopy = 0,
    AddonOwnedExternal = 1,
    SharedRefCounted = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ts4ValueKind {
    HeapReference = 0,
    Smi = 1,
    Undefined = 2,
    Null = 3,
    True = 4,
    False = 5,
    Hole = 6,
    Uninitialized = 7,
    Deleted = 8,
    ReservedImmediate = 9,
    ReservedTag = 10,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ts4ImmediateValue {
    Undefined = 0,
    Null = 1,
    True = 2,
    False = 3,
    Hole = 4,
    Uninitialized = 5,
    Deleted = 6,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ts4AddonVersion {
    pub major: u16,
    pub minor: u16,
    pub feature_bits: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ts4AddonApiRequest {
    pub min_version: Ts4AddonVersion,
    pub max_version: Ts4AddonVersion,
    pub required_feature_bits: u64,
    pub optional_feature_bits: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Ts4NegotiatedAddonApi {
    pub version: Ts4AddonVersion,
    pub api: *const Ts4AddonApiV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Ts4Env {
    pub thread: *mut RuntimeThreadState,
    pub realm_id: u32,
    pub home_domain_id: u32,
    pub negotiated_version: *const Ts4AddonVersion,
    pub opaque_state: *mut c_void,
}

impl Default for Ts4Env {
    fn default() -> Self {
        Self {
            thread: ptr::null_mut(),
            realm_id: 0,
            home_domain_id: 0,
            negotiated_version: ptr::null(),
            opaque_state: ptr::null_mut(),
        }
    }
}

impl Ts4Env {
    pub fn for_test_thread(
        thread: ThreadHandle,
        negotiated_version: &'static Ts4AddonVersion,
        home_domain: AsyncContextDomain,
        async_context: Option<AsyncContextRuntime>,
    ) -> Self {
        let realm_id = thread.borrow().attached_realm_id;
        let state = Box::new(AddonEnvState {
            thread: thread.clone(),
            home_domain,
            async_context,
            owned_objects: BTreeMap::new(),
        });
        Self {
            thread: thread.as_ref().as_ptr(),
            realm_id,
            home_domain_id: encode_home_domain(home_domain),
            negotiated_version,
            opaque_state: Box::into_raw(state).cast(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Ts4HandleScope {
    pub opaque_scope: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Ts4LocalHandle {
    pub opaque_slot: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Ts4PersistentHandle {
    pub opaque_node: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Ts4PinnedHandle {
    pub opaque_node: *mut c_void,
    pub pin_cookie: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Ts4AsyncResource {
    pub async_id: u64,
    pub trigger_async_id: u64,
    pub home_domain_id: u32,
    pub opaque_snapshot: *mut c_void,
}

pub type NativeFinalizerCallback = Option<unsafe extern "C" fn(*mut c_void)>;
pub type Ts4AddonCallback = Option<unsafe extern "C" fn(*mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Ts4ExternalResourceRecord {
    pub payload: *mut c_void,
    pub ownership: AddonOwnershipMode,
    pub flags: u32,
    pub finalizer: NativeFinalizerCallback,
}

impl Default for Ts4ExternalResourceRecord {
    fn default() -> Self {
        Self {
            payload: ptr::null_mut(),
            ownership: AddonOwnershipMode::RuntimeOwnedCopy,
            flags: 0,
            finalizer: None,
        }
    }
}

#[repr(C)]
pub struct Ts4AddonApiV1 {
    pub size: usize,
    pub abi_version: Ts4AddonVersion,
    pub open_handle_scope:
        unsafe extern "C" fn(*mut Ts4Env, u32, *mut Ts4HandleScope) -> Ts4AddonStatus,
    pub close_handle_scope: unsafe extern "C" fn(*mut Ts4HandleScope) -> Ts4AddonStatus,
    pub create_local:
        unsafe extern "C" fn(*mut Ts4HandleScope, Value, *mut Ts4LocalHandle) -> Ts4AddonStatus,
    pub read_local: unsafe extern "C" fn(*const Ts4LocalHandle, *mut Value) -> Ts4AddonStatus,
    pub destroy_local: unsafe extern "C" fn(*mut Ts4LocalHandle) -> Ts4AddonStatus,
    pub promote_local_to_parent: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4LocalHandle,
        *mut Ts4LocalHandle,
    ) -> Ts4AddonStatus,
    pub promote_local_to_persistent: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4LocalHandle,
        u32,
        *mut Ts4PersistentHandle,
    ) -> Ts4AddonStatus,
    pub weaken_persistent: unsafe extern "C" fn(*mut Ts4PersistentHandle) -> Ts4AddonStatus,
    pub read_persistent:
        unsafe extern "C" fn(*const Ts4PersistentHandle, *mut Value) -> Ts4AddonStatus,
    pub acquire_pinned:
        unsafe extern "C" fn(*mut Ts4PersistentHandle, *mut Ts4PinnedHandle) -> Ts4AddonStatus,
    pub release_pinned: unsafe extern "C" fn(*mut Ts4PinnedHandle) -> Ts4AddonStatus,
    pub destroy_persistent: unsafe extern "C" fn(*mut Ts4PersistentHandle) -> Ts4AddonStatus,
    pub create_async_resource: unsafe extern "C" fn(
        *mut Ts4Env,
        Ts4AddonAsyncResourceKind,
        *mut Ts4AsyncResource,
    ) -> Ts4AddonStatus,
    pub run_async_resource: unsafe extern "C" fn(
        *mut Ts4AsyncResource,
        Ts4AddonCallback,
        *mut c_void,
    ) -> Ts4AddonStatus,
    pub destroy_async_resource: unsafe extern "C" fn(*mut Ts4AsyncResource) -> Ts4AddonStatus,
    pub destroy_env: unsafe extern "C" fn(*mut Ts4Env) -> Ts4AddonStatus,
    pub classify_value: unsafe extern "C" fn(Value, *mut Ts4ValueKind) -> Ts4AddonStatus,
    pub make_immediate: unsafe extern "C" fn(Ts4ImmediateValue, *mut Value) -> Ts4AddonStatus,
    pub make_smi: unsafe extern "C" fn(i64, *mut Value) -> Ts4AddonStatus,
    pub decode_smi: unsafe extern "C" fn(Value, *mut i64) -> Ts4AddonStatus,
    pub call_foreign_function:
        unsafe extern "C" fn(*mut Ts4Env, u32, *const Value, usize, *mut Value) -> Ts4AddonStatus,
    pub create_object:
        unsafe extern "C" fn(*mut Ts4HandleScope, *mut Ts4LocalHandle) -> Ts4AddonStatus,
    pub get_property: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4LocalHandle,
        Value,
        *mut Ts4LocalHandle,
    ) -> Ts4AddonStatus,
    pub set_property: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4LocalHandle,
        Value,
        Value,
    ) -> Ts4AddonStatus,
    pub delete_property: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4LocalHandle,
        Value,
        *mut u8,
    ) -> Ts4AddonStatus,
    pub create_external_object: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4ExternalResourceRecord,
        usize,
        *mut Ts4LocalHandle,
    ) -> Ts4AddonStatus,
    pub read_external_resource: unsafe extern "C" fn(
        *mut Ts4HandleScope,
        *const Ts4LocalHandle,
        *mut Ts4ExternalResourceRecord,
        *mut usize,
    ) -> Ts4AddonStatus,
    pub call_managed_function:
        unsafe extern "C" fn(*mut Ts4Env, u32, *const Value, usize, *mut Value) -> Ts4AddonStatus,
}

pub static TS4_ADDON_ABI_V1_0_VERSION: Ts4AddonVersion = Ts4AddonVersion {
    major: 1,
    minor: 0,
    feature_bits: TS4_ADDON_V1_0_SUPPORTED_FEATURES,
};

pub static TS4_ADDON_ABI_V1_VERSION: Ts4AddonVersion = Ts4AddonVersion {
    major: 1,
    minor: 2,
    feature_bits: TS4_ADDON_SUPPORTED_FEATURES,
};

static TS4_ADDON_API_V1: Ts4AddonApiV1 = Ts4AddonApiV1 {
    size: mem::size_of::<Ts4AddonApiV1>(),
    abi_version: TS4_ADDON_ABI_V1_VERSION,
    open_handle_scope: ts4_open_handle_scope,
    close_handle_scope: ts4_close_handle_scope,
    create_local: ts4_create_local,
    read_local: ts4_read_local,
    destroy_local: ts4_destroy_local,
    promote_local_to_parent: ts4_promote_local_to_parent,
    promote_local_to_persistent: ts4_promote_local_to_persistent,
    weaken_persistent: ts4_weaken_persistent,
    read_persistent: ts4_read_persistent,
    acquire_pinned: ts4_acquire_pinned,
    release_pinned: ts4_release_pinned,
    destroy_persistent: ts4_destroy_persistent,
    create_async_resource: ts4_create_async_resource,
    run_async_resource: ts4_run_async_resource,
    destroy_async_resource: ts4_destroy_async_resource,
    destroy_env: ts4_destroy_env,
    classify_value: ts4_classify_value,
    make_immediate: ts4_make_immediate,
    make_smi: ts4_make_smi,
    decode_smi: ts4_decode_smi,
    call_foreign_function: ts4_call_foreign_function,
    create_object: ts4_create_object,
    get_property: ts4_get_property,
    set_property: ts4_set_property,
    delete_property: ts4_delete_property,
    create_external_object: ts4_create_external_object,
    read_external_resource: ts4_read_external_resource,
    call_managed_function: ts4_call_managed_function,
};

struct AddonEnvState {
    thread: ThreadHandle,
    home_domain: AsyncContextDomain,
    async_context: Option<AsyncContextRuntime>,
    owned_objects: BTreeMap<usize, AddonOwnedObject>,
}

struct HandleScopeState {
    call: ScopedNativeCall,
    thread: ThreadHandle,
    env_state: *mut AddonEnvState,
}

struct LocalHandleState {
    handle: LocalHandle,
    thread: ThreadHandle,
    scope_id: u64,
}

struct PersistentHandleState {
    thread: ThreadHandle,
    handle: PersistentHandle,
}

struct PinnedHandleState {
    thread: ThreadHandle,
    handle: PersistentHandle,
    pin_cookie: u64,
}

struct AsyncResourceState {
    handle: AsyncResourceHandle,
}

#[derive(Debug, Default)]
struct AddonHeapObject {
    header: ObjectHeader,
}

#[derive(Debug, Default)]
struct AddonPropertyDictionary {
    header: ObjectHeader,
    entries: BTreeMap<Value, Value>,
}

#[derive(Debug)]
struct AddonExternalResourceState {
    record: Ts4ExternalResourceRecord,
    payload_size: usize,
    runtime_owned_copy: Option<Box<[u8]>>,
}

#[derive(Debug)]
struct AddonOwnedObject {
    object: Box<AddonHeapObject>,
    sidecar: Option<Box<ObjectSidecar>>,
    property_dictionary: Option<Box<AddonPropertyDictionary>>,
    external_resources: Option<Box<AddonExternalResourceState>>,
}

impl AddonExternalResourceState {
    fn new(record: Ts4ExternalResourceRecord, payload_size: usize) -> Result<Self, String> {
        match record.ownership {
            AddonOwnershipMode::RuntimeOwnedCopy => {
                if payload_size > 0 && record.payload.is_null() {
                    return Err(
                        "runtime-owned-copy external resources require a non-null payload".into(),
                    );
                }
                let runtime_owned_copy = if payload_size == 0 {
                    None
                } else {
                    Some(
                        unsafe { slice::from_raw_parts(record.payload.cast::<u8>(), payload_size) }
                            .to_vec()
                            .into_boxed_slice(),
                    )
                };
                let copied_payload = runtime_owned_copy
                    .as_deref()
                    .map_or(ptr::null_mut(), |bytes| bytes.as_ptr().cast_mut().cast());
                Ok(Self {
                    record: Ts4ExternalResourceRecord {
                        payload: copied_payload,
                        ownership: record.ownership,
                        flags: record.flags,
                        finalizer: None,
                    },
                    payload_size,
                    runtime_owned_copy,
                })
            }
            AddonOwnershipMode::AddonOwnedExternal | AddonOwnershipMode::SharedRefCounted => {
                if record.payload.is_null() {
                    return Err(
                        "addon-managed external resources require a non-null payload pointer"
                            .into(),
                    );
                }
                Ok(Self {
                    record,
                    payload_size,
                    runtime_owned_copy: None,
                })
            }
        }
    }
}

impl Drop for AddonExternalResourceState {
    fn drop(&mut self) {
        if matches!(
            self.record.ownership,
            AddonOwnershipMode::AddonOwnedExternal | AddonOwnershipMode::SharedRefCounted
        ) {
            if let Some(finalizer) = self.record.finalizer {
                unsafe {
                    finalizer(self.record.payload);
                }
                self.record.finalizer = None;
            }
        }
        self.runtime_owned_copy = None;
    }
}

impl AddonOwnedObject {
    fn new() -> Self {
        Self {
            object: Box::new(AddonHeapObject::default()),
            sidecar: None,
            property_dictionary: None,
            external_resources: None,
        }
    }

    fn object_ptr(&self) -> *const HeapObject {
        ptr::from_ref(&self.object.header)
    }

    fn value(&self) -> Value {
        encode_heap_object(self.object_ptr())
    }

    fn ensure_sidecar(&mut self) -> &mut ObjectSidecar {
        if self.sidecar.is_none() {
            self.sidecar = Some(Box::new(ObjectSidecar::default()));
            let sidecar_ptr = {
                let sidecar = self
                    .sidecar
                    .as_mut()
                    .expect("sidecar must exist immediately after allocation");
                ptr::from_mut(sidecar.as_mut())
            };
            set_object_sidecar(&mut self.object.header, sidecar_ptr);
        }
        self.sidecar
            .as_mut()
            .expect("sidecar must be available after ensure_sidecar")
    }

    fn ensure_property_dictionary(&mut self) -> &mut AddonPropertyDictionary {
        if self.property_dictionary.is_none() {
            self.property_dictionary = Some(Box::new(AddonPropertyDictionary::default()));
        }
        let dictionary_ptr = {
            let dictionary = self
                .property_dictionary
                .as_mut()
                .expect("property dictionary must exist immediately after allocation");
            ptr::from_mut(&mut dictionary.header)
        };
        let sidecar = self.ensure_sidecar();
        if sidecar.expando.load(Ordering::Acquire).is_null() {
            sidecar.expando.store(dictionary_ptr, Ordering::Release);
        }
        self.property_dictionary
            .as_mut()
            .expect("property dictionary must remain available")
    }

    fn set_property(&mut self, key: Value, value: Value) {
        self.ensure_property_dictionary().entries.insert(key, value);
    }

    fn get_property(&self, key: Value) -> Value {
        self.property_dictionary
            .as_ref()
            .and_then(|dictionary| dictionary.entries.get(&key).copied())
            .unwrap_or(UNDEFINED_VALUE)
    }

    fn delete_property(&mut self, key: Value) -> bool {
        self.property_dictionary
            .as_mut()
            .is_some_and(|dictionary| dictionary.entries.remove(&key).is_some())
    }

    fn attach_external_resource(
        &mut self,
        record: Ts4ExternalResourceRecord,
        payload_size: usize,
    ) -> Result<(), String> {
        if self.external_resources.is_some() {
            return Err("addon object already has an external-resource payload".into());
        }
        let mut resource = Box::new(AddonExternalResourceState::new(record, payload_size)?);
        let resource_ptr = ptr::from_mut(resource.as_mut()).cast();
        self.ensure_sidecar()
            .external_resources
            .store(resource_ptr, Ordering::Release);
        self.external_resources = Some(resource);
        Ok(())
    }

    fn external_resource(&self) -> Option<&AddonExternalResourceState> {
        self.external_resources.as_deref()
    }
}

impl AddonEnvState {
    fn create_object(&mut self) -> Value {
        let object = AddonOwnedObject::new();
        let key = object.object_ptr() as usize;
        let value = object.value();
        self.owned_objects.insert(key, object);
        value
    }

    fn create_external_object(
        &mut self,
        record: Ts4ExternalResourceRecord,
        payload_size: usize,
    ) -> Result<Value, String> {
        let mut object = AddonOwnedObject::new();
        object.attach_external_resource(record, payload_size)?;
        let key = object.object_ptr() as usize;
        let value = object.value();
        self.owned_objects.insert(key, object);
        Ok(value)
    }

    fn object_lookup_key(value: Value) -> Result<usize, String> {
        if !is_heap_reference(value) {
            return Err("addon object helpers require a heap-object reference".into());
        }
        Ok(decode_heap_reference(value) as usize)
    }

    fn lookup_object(&self, value: Value) -> Result<&AddonOwnedObject, String> {
        let key = Self::object_lookup_key(value)?;
        self.owned_objects
            .get(&key)
            .ok_or_else(|| "addon object helpers require an addon-managed wrapper object".into())
    }

    fn lookup_object_mut(&mut self, value: Value) -> Result<&mut AddonOwnedObject, String> {
        let key = Self::object_lookup_key(value)?;
        self.owned_objects
            .get_mut(&key)
            .ok_or_else(|| "addon object helpers require an addon-managed wrapper object".into())
    }
}

fn encode_home_domain(domain: AsyncContextDomain) -> u32 {
    match domain {
        AsyncContextDomain::MainThread => 0,
        AsyncContextDomain::VThread(id) => {
            u32::try_from(id).expect("vThread ids published to the addon ABI must fit u32")
        }
        AsyncContextDomain::NeutralHost => u32::MAX,
    }
}

fn map_async_resource_kind(kind: Ts4AddonAsyncResourceKind) -> AsyncResourceKind {
    match kind {
        Ts4AddonAsyncResourceKind::NativeAsyncResource => AsyncResourceKind::NativeAsyncResource,
        Ts4AddonAsyncResourceKind::NeutralHostCallback => AsyncResourceKind::NeutralHostCallback,
    }
}

fn supported_feature_bits_for_minor(minor: u16) -> Option<u64> {
    match minor {
        0 => Some(TS4_ADDON_V1_0_SUPPORTED_FEATURES),
        1 => Some(TS4_ADDON_V1_1_SUPPORTED_FEATURES),
        2 => Some(TS4_ADDON_SUPPORTED_FEATURES),
        _ => None,
    }
}

fn classify_value_kind(value: Value) -> Ts4ValueKind {
    if is_heap_reference(value) {
        return Ts4ValueKind::HeapReference;
    }
    if is_smi(value) {
        return Ts4ValueKind::Smi;
    }
    if is_singleton_immediate(value) {
        return match value {
            UNDEFINED_VALUE => Ts4ValueKind::Undefined,
            NULL_VALUE => Ts4ValueKind::Null,
            TRUE_VALUE => Ts4ValueKind::True,
            FALSE_VALUE => Ts4ValueKind::False,
            HOLE_VALUE => Ts4ValueKind::Hole,
            UNINITIALIZED_VALUE => Ts4ValueKind::Uninitialized,
            DELETED_VALUE => Ts4ValueKind::Deleted,
            _ => Ts4ValueKind::ReservedImmediate,
        };
    }
    Ts4ValueKind::ReservedTag
}

fn encode_immediate_value(immediate: Ts4ImmediateValue) -> Value {
    match immediate {
        Ts4ImmediateValue::Undefined => UNDEFINED_VALUE,
        Ts4ImmediateValue::Null => NULL_VALUE,
        Ts4ImmediateValue::True => TRUE_VALUE,
        Ts4ImmediateValue::False => FALSE_VALUE,
        Ts4ImmediateValue::Hole => HOLE_VALUE,
        Ts4ImmediateValue::Uninitialized => UNINITIALIZED_VALUE,
        Ts4ImmediateValue::Deleted => DELETED_VALUE,
    }
}

fn dispatch_registered_foreign_call(
    thread_state: *mut c_void,
    function_id: u32,
    args: &[Value],
) -> Result<Value, String> {
    let Some(entry_address) = resolve_bootstrap_foreign_function(function_id) else {
        return Err(format!(
            "bootstrap foreign function {function_id} is not registered"
        ));
    };
    Ok(call_dynamic_value_function(entry_address, thread_state, args))
}

fn dispatch_registered_managed_call(
    thread_state: *mut c_void,
    function_id: u32,
    args: &[Value],
) -> Result<Value, String> {
    let Some(entry_address) = resolve_bootstrap_managed_function(function_id) else {
        return Err(format!(
            "bootstrap managed function {function_id} is not registered"
        ));
    };
    Ok(call_dynamic_value_function(entry_address, thread_state, args))
}

fn clear_last_error() {
    LAST_ADDON_ERROR.with(|slot| {
        *slot.borrow_mut() = CString::new("").expect("empty CString must be valid");
    });
}

fn set_last_error(message: impl AsRef<str>) {
    let sanitized = message.as_ref().replace('\0', " ");
    let c_string = CString::new(sanitized).expect("sanitized addon error must be valid CString");
    LAST_ADDON_ERROR.with(|slot| {
        *slot.borrow_mut() = c_string;
    });
}

unsafe fn env_state<'a>(env: *mut Ts4Env) -> Result<&'a mut AddonEnvState, Ts4AddonStatus> {
    if env.is_null() {
        set_last_error("addon env pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let env = unsafe { &mut *env };
    if env.opaque_state.is_null() {
        set_last_error("addon env state is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &mut *env.opaque_state.cast::<AddonEnvState>() })
}

unsafe fn scope_state<'a>(
    scope: *mut Ts4HandleScope,
) -> Result<&'a mut HandleScopeState, Ts4AddonStatus> {
    if scope.is_null() {
        set_last_error("addon handle scope pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let scope = unsafe { &mut *scope };
    if scope.opaque_scope.is_null() {
        set_last_error("addon handle scope is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &mut *scope.opaque_scope.cast::<HandleScopeState>() })
}

unsafe fn local_state<'a>(
    handle: *const Ts4LocalHandle,
) -> Result<&'a LocalHandleState, Ts4AddonStatus> {
    if handle.is_null() {
        set_last_error("addon local handle pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let handle = unsafe { &*handle };
    if handle.opaque_slot.is_null() {
        set_last_error("addon local handle is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &*handle.opaque_slot.cast::<LocalHandleState>() })
}

unsafe fn persistent_state<'a>(
    handle: *const Ts4PersistentHandle,
) -> Result<&'a PersistentHandleState, Ts4AddonStatus> {
    if handle.is_null() {
        set_last_error("addon persistent handle pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let handle = unsafe { &*handle };
    if handle.opaque_node.is_null() {
        set_last_error("addon persistent handle is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &*handle.opaque_node.cast::<PersistentHandleState>() })
}

unsafe fn persistent_state_mut<'a>(
    handle: *mut Ts4PersistentHandle,
) -> Result<&'a mut PersistentHandleState, Ts4AddonStatus> {
    if handle.is_null() {
        set_last_error("addon persistent handle pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let handle = unsafe { &mut *handle };
    if handle.opaque_node.is_null() {
        set_last_error("addon persistent handle is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &mut *handle.opaque_node.cast::<PersistentHandleState>() })
}

unsafe fn pinned_state_mut<'a>(
    handle: *mut Ts4PinnedHandle,
) -> Result<&'a mut PinnedHandleState, Ts4AddonStatus> {
    if handle.is_null() {
        set_last_error("addon pinned handle pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let handle = unsafe { &mut *handle };
    if handle.opaque_node.is_null() {
        set_last_error("addon pinned handle is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &mut *handle.opaque_node.cast::<PinnedHandleState>() })
}

unsafe fn async_resource_state_mut<'a>(
    resource: *mut Ts4AsyncResource,
) -> Result<&'a mut AsyncResourceState, Ts4AddonStatus> {
    if resource.is_null() {
        set_last_error("addon async resource pointer must be non-null");
        return Err(Ts4AddonStatus::InvalidArgument);
    }
    let resource = unsafe { &mut *resource };
    if resource.opaque_snapshot.is_null() {
        set_last_error("addon async resource is not initialized");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &mut *resource.opaque_snapshot.cast::<AsyncResourceState>() })
}

fn scope_env_state_mut<'a>(
    scope: &'a mut HandleScopeState,
) -> Result<&'a mut AddonEnvState, Ts4AddonStatus> {
    if scope.env_state.is_null() {
        set_last_error("addon handle scope is missing its environment state");
        return Err(Ts4AddonStatus::StateError);
    }
    Ok(unsafe { &mut *scope.env_state })
}

fn validate_local_handle(state: &LocalHandleState) -> Result<(), Ts4AddonStatus> {
    let thread = state.thread.borrow();
    if thread.scopes.iter().any(|scope| scope.id == state.scope_id) {
        return Ok(());
    }
    set_last_error("addon local handle is no longer valid because its scope has unwound");
    Err(Ts4AddonStatus::StateError)
}

fn validated_local_value(local: *const Ts4LocalHandle) -> Result<Value, Ts4AddonStatus> {
    let state = unsafe { local_state(local) }?;
    validate_local_handle(state)?;
    Ok(state.handle.read())
}

fn make_local_handle(
    out: &mut Ts4LocalHandle,
    thread: ThreadHandle,
    scope_id: u64,
    handle: LocalHandle,
) {
    let state = Box::new(LocalHandleState {
        handle,
        thread,
        scope_id,
    });
    out.opaque_slot = Box::into_raw(state).cast();
}

fn make_persistent_handle(
    out: &mut Ts4PersistentHandle,
    thread: ThreadHandle,
    handle: PersistentHandle,
) {
    let state = Box::new(PersistentHandleState { thread, handle });
    out.opaque_node = Box::into_raw(state).cast();
}

#[unsafe(no_mangle)]
pub extern "C" fn ts4_addon_last_error_message() -> *const c_char {
    LAST_ADDON_ERROR.with(|slot| slot.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts4_addon_negotiate(
    request: *const Ts4AddonApiRequest,
    out: *mut Ts4NegotiatedAddonApi,
) -> Ts4AddonStatus {
    if request.is_null() || out.is_null() {
        set_last_error("addon API negotiation requires non-null request and output pointers");
        return Ts4AddonStatus::InvalidArgument;
    }
    let request = unsafe { &*request };
    let out = unsafe { &mut *out };
    if request.min_version.major > TS4_ADDON_ABI_V1_VERSION.major
        || request.max_version.major < TS4_ADDON_ABI_V1_VERSION.major
    {
        set_last_error("requested addon ABI version range does not include ts4 addon ABI v1");
        return Ts4AddonStatus::Unsupported;
    }
    let negotiated_minor = request
        .max_version
        .minor
        .min(TS4_ADDON_ABI_V1_VERSION.minor);
    if request.min_version.major == TS4_ADDON_ABI_V1_VERSION.major
        && request.min_version.minor > negotiated_minor
    {
        set_last_error("requested addon ABI version range does not include ts4 addon ABI v1");
        return Ts4AddonStatus::Unsupported;
    }
    let available_features =
        supported_feature_bits_for_minor(negotiated_minor).expect("supported addon minor must map");
    let unsupported_bits = request.required_feature_bits & !available_features;
    if unsupported_bits != 0 {
        set_last_error(format!(
            "unsupported addon feature bits requested: 0x{unsupported_bits:x}"
        ));
        return Ts4AddonStatus::Unsupported;
    }

    let negotiated_bits =
        request.required_feature_bits | (request.optional_feature_bits & available_features);
    out.version = Ts4AddonVersion {
        major: TS4_ADDON_ABI_V1_VERSION.major,
        minor: negotiated_minor,
        feature_bits: negotiated_bits,
    };
    out.api = &TS4_ADDON_API_V1;
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_open_handle_scope(
    env: *mut Ts4Env,
    helper_id: u32,
    out_scope: *mut Ts4HandleScope,
) -> Ts4AddonStatus {
    if out_scope.is_null() {
        set_last_error("addon handle-scope output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let env_state = match unsafe { env_state(env) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let call = match ScopedNativeCall::new(
        env_state.thread.clone(),
        NativeFrameKind::ForeignCallback,
        helper_id,
        HandleScopeFlags::FOREIGN_ENTRY,
    ) {
        Ok(call) => call,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    let scope_state = Box::new(HandleScopeState {
        thread: env_state.thread.clone(),
        call,
        env_state: ptr::from_mut(env_state),
    });
    let out_scope = unsafe { &mut *out_scope };
    out_scope.opaque_scope = Box::into_raw(scope_state).cast();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_close_handle_scope(scope: *mut Ts4HandleScope) -> Ts4AddonStatus {
    if scope.is_null() {
        set_last_error("addon handle scope pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_ref = unsafe { &mut *scope };
    if scope_ref.opaque_scope.is_null() {
        set_last_error("addon handle scope is not initialized");
        return Ts4AddonStatus::StateError;
    }
    let mut state = unsafe { Box::from_raw(scope_ref.opaque_scope.cast::<HandleScopeState>()) };
    if let Err(message) = state.call.close() {
        scope_ref.opaque_scope = Box::into_raw(state).cast();
        set_last_error(message);
        return Ts4AddonStatus::StateError;
    }
    scope_ref.opaque_scope = ptr::null_mut();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_create_local(
    scope: *mut Ts4HandleScope,
    value: Value,
    out_handle: *mut Ts4LocalHandle,
) -> Ts4AddonStatus {
    if out_handle.is_null() {
        set_last_error("addon local-handle output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let handle = match scope_state.call.create_local(value) {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    make_local_handle(
        unsafe { &mut *out_handle },
        scope_state.thread.clone(),
        scope_state.call.scope_id(),
        handle,
    );
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_read_local(
    handle: *const Ts4LocalHandle,
    out_value: *mut Value,
) -> Ts4AddonStatus {
    if out_value.is_null() {
        set_last_error("addon local-handle read requires a non-null value output pointer");
        return Ts4AddonStatus::InvalidArgument;
    }
    let state = match unsafe { local_state(handle) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    if let Err(status) = validate_local_handle(state) {
        return status;
    }
    unsafe {
        *out_value = state.handle.read();
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_destroy_local(handle: *mut Ts4LocalHandle) -> Ts4AddonStatus {
    if handle.is_null() {
        set_last_error("addon local handle pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let handle = unsafe { &mut *handle };
    if handle.opaque_slot.is_null() {
        set_last_error("addon local handle is not initialized");
        return Ts4AddonStatus::StateError;
    }
    drop(unsafe { Box::from_raw(handle.opaque_slot.cast::<LocalHandleState>()) });
    handle.opaque_slot = ptr::null_mut();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_promote_local_to_parent(
    scope: *mut Ts4HandleScope,
    local: *const Ts4LocalHandle,
    out_parent: *mut Ts4LocalHandle,
) -> Ts4AddonStatus {
    if out_parent.is_null() {
        set_last_error("addon parent-local output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let local_state = match unsafe { local_state(local) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    if let Err(status) = validate_local_handle(local_state) {
        return status;
    }

    let parent_scope_id = {
        let thread = scope_state.thread.borrow();
        let Some(scope_index) = thread
            .scopes
            .iter()
            .position(|active| active.id == scope_state.call.scope_id())
        else {
            set_last_error("addon handle scope is not active on its owner thread");
            return Ts4AddonStatus::StateError;
        };
        if scope_index == 0 {
            set_last_error("cannot promote a local handle without a parent scope");
            return Ts4AddonStatus::StateError;
        }
        thread.scopes[scope_index - 1].id
    };

    let promoted = match scope_state.call.promote_to_parent(local_state.handle) {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    make_local_handle(
        unsafe { &mut *out_parent },
        scope_state.thread.clone(),
        parent_scope_id,
        promoted,
    );
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_promote_local_to_persistent(
    scope: *mut Ts4HandleScope,
    local: *const Ts4LocalHandle,
    flags: u32,
    out_persistent: *mut Ts4PersistentHandle,
) -> Ts4AddonStatus {
    if out_persistent.is_null() {
        set_last_error("addon persistent-handle output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let local_state = match unsafe { local_state(local) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    if let Err(status) = validate_local_handle(local_state) {
        return status;
    }
    let persistent = match scope_state
        .call
        .promote_to_persistent(local_state.handle, PersistentHandleFlags(flags))
    {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    make_persistent_handle(
        unsafe { &mut *out_persistent },
        scope_state.thread.clone(),
        persistent,
    );
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_weaken_persistent(handle: *mut Ts4PersistentHandle) -> Ts4AddonStatus {
    let state = match unsafe { persistent_state_mut(handle) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    if let Err(message) = state
        .thread
        .borrow_mut()
        .persistent_handles
        .weaken(state.handle)
    {
        set_last_error(message);
        return Ts4AddonStatus::StateError;
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_read_persistent(
    handle: *const Ts4PersistentHandle,
    out_value: *mut Value,
) -> Ts4AddonStatus {
    if out_value.is_null() {
        set_last_error("addon persistent-handle read requires a non-null output pointer");
        return Ts4AddonStatus::InvalidArgument;
    }
    let state = match unsafe { persistent_state(handle) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let value = match state.thread.borrow().persistent_handles.read(state.handle) {
        Ok(value) => value,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    unsafe {
        *out_value = value;
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_acquire_pinned(
    handle: *mut Ts4PersistentHandle,
    out_pinned: *mut Ts4PinnedHandle,
) -> Ts4AddonStatus {
    if out_pinned.is_null() {
        set_last_error("addon pinned-handle output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let state = match unsafe { persistent_state_mut(handle) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let pin_cookie = match state
        .thread
        .borrow_mut()
        .persistent_handles
        .acquire_pin(state.handle)
    {
        Ok(cookie) => cookie,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    let pinned = Box::new(PinnedHandleState {
        thread: state.thread.clone(),
        handle: state.handle,
        pin_cookie,
    });
    let out_pinned = unsafe { &mut *out_pinned };
    out_pinned.opaque_node = Box::into_raw(pinned).cast();
    out_pinned.pin_cookie = pin_cookie;
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_release_pinned(handle: *mut Ts4PinnedHandle) -> Ts4AddonStatus {
    if handle.is_null() {
        set_last_error("addon pinned handle pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let handle_ref = unsafe { &mut *handle };
    let state = match unsafe { pinned_state_mut(handle) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    if let Err(message) = state
        .thread
        .borrow_mut()
        .persistent_handles
        .release_pin(state.handle, state.pin_cookie)
    {
        set_last_error(message);
        return Ts4AddonStatus::StateError;
    }
    drop(unsafe { Box::from_raw(handle_ref.opaque_node.cast::<PinnedHandleState>()) });
    handle_ref.opaque_node = ptr::null_mut();
    handle_ref.pin_cookie = 0;
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_destroy_persistent(handle: *mut Ts4PersistentHandle) -> Ts4AddonStatus {
    if handle.is_null() {
        set_last_error("addon persistent handle pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let handle_ref = unsafe { &mut *handle };
    let state = match unsafe { persistent_state_mut(handle) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    if let Err(message) = state
        .thread
        .borrow_mut()
        .persistent_handles
        .destroy(state.handle)
    {
        set_last_error(message);
        return Ts4AddonStatus::StateError;
    }
    drop(unsafe { Box::from_raw(handle_ref.opaque_node.cast::<PersistentHandleState>()) });
    handle_ref.opaque_node = ptr::null_mut();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_create_async_resource(
    env: *mut Ts4Env,
    kind: Ts4AddonAsyncResourceKind,
    out_resource: *mut Ts4AsyncResource,
) -> Ts4AddonStatus {
    if out_resource.is_null() {
        set_last_error("addon async-resource output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let env_state = match unsafe { env_state(env) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let Some(async_context) = &env_state.async_context else {
        set_last_error("addon env does not have an async-context runtime");
        return Ts4AddonStatus::Unsupported;
    };
    let handle =
        async_context.create_resource(map_async_resource_kind(kind), env_state.home_domain);
    let snapshot = handle.snapshot();
    let state = Box::new(AsyncResourceState { handle });
    let out_resource = unsafe { &mut *out_resource };
    out_resource.async_id = snapshot.async_id();
    out_resource.trigger_async_id = snapshot.trigger_async_id();
    out_resource.home_domain_id = encode_home_domain(snapshot.home_domain());
    out_resource.opaque_snapshot = Box::into_raw(state).cast();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_run_async_resource(
    resource: *mut Ts4AsyncResource,
    callback: Ts4AddonCallback,
    callback_data: *mut c_void,
) -> Ts4AddonStatus {
    let state = match unsafe { async_resource_state_mut(resource) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let Some(callback) = callback else {
        set_last_error("addon async-resource callback pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    };
    state.handle.run_in_scope(|| unsafe {
        callback(callback_data);
    });
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_destroy_async_resource(resource: *mut Ts4AsyncResource) -> Ts4AddonStatus {
    if resource.is_null() {
        set_last_error("addon async resource pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let resource_ref = unsafe { &mut *resource };
    let state = match unsafe { async_resource_state_mut(resource) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    state.handle.destroy();
    drop(unsafe { Box::from_raw(resource_ref.opaque_snapshot.cast::<AsyncResourceState>()) });
    resource_ref.async_id = 0;
    resource_ref.trigger_async_id = 0;
    resource_ref.home_domain_id = 0;
    resource_ref.opaque_snapshot = ptr::null_mut();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_destroy_env(env: *mut Ts4Env) -> Ts4AddonStatus {
    if env.is_null() {
        set_last_error("addon env pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let env = unsafe { &mut *env };
    if env.opaque_state.is_null() {
        set_last_error("addon env state is not initialized");
        return Ts4AddonStatus::StateError;
    }
    drop(unsafe { Box::from_raw(env.opaque_state.cast::<AddonEnvState>()) });
    env.thread = ptr::null_mut();
    env.realm_id = 0;
    env.home_domain_id = 0;
    env.negotiated_version = ptr::null();
    env.opaque_state = ptr::null_mut();
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_classify_value(
    value: Value,
    out_kind: *mut Ts4ValueKind,
) -> Ts4AddonStatus {
    if out_kind.is_null() {
        set_last_error("addon value-kind output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    unsafe {
        *out_kind = classify_value_kind(value);
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_make_immediate(
    immediate: Ts4ImmediateValue,
    out_value: *mut Value,
) -> Ts4AddonStatus {
    if out_value.is_null() {
        set_last_error("addon immediate-value output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    unsafe {
        *out_value = encode_immediate_value(immediate);
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_make_smi(raw_value: i64, out_value: *mut Value) -> Ts4AddonStatus {
    if out_value.is_null() {
        set_last_error("addon SMI output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    unsafe {
        *out_value = make_smi(raw_value);
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_decode_smi(value: Value, out_raw_value: *mut i64) -> Ts4AddonStatus {
    if out_raw_value.is_null() {
        set_last_error("addon decoded-SMI output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let Some(decoded) = decode_smi(value) else {
        set_last_error("addon SMI decode requires an SMI value");
        return Ts4AddonStatus::InvalidArgument;
    };
    unsafe {
        *out_raw_value = decoded;
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_call_foreign_function(
    env: *mut Ts4Env,
    function_id: u32,
    args: *const Value,
    arg_count: usize,
    out_result: *mut Value,
) -> Ts4AddonStatus {
    if out_result.is_null() {
        set_last_error("addon foreign-call output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let env_state = match unsafe { env_state(env) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let args = if arg_count == 0 {
        &[]
    } else if args.is_null() {
        set_last_error("addon foreign-call arguments pointer must be non-null when arg_count > 0");
        return Ts4AddonStatus::InvalidArgument;
    } else {
        unsafe { slice::from_raw_parts(args, arg_count) }
    };
    let result = match dispatch_registered_foreign_call(
        env_state.thread.as_ptr().cast::<c_void>(),
        function_id,
        args,
    ) {
        Ok(result) => result,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    unsafe {
        *out_result = result;
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_create_object(
    scope: *mut Ts4HandleScope,
    out_handle: *mut Ts4LocalHandle,
) -> Ts4AddonStatus {
    if out_handle.is_null() {
        set_last_error("addon object output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let value = match scope_env_state_mut(scope_state) {
        Ok(env_state) => env_state.create_object(),
        Err(status) => return status,
    };
    let handle = match scope_state.call.create_local(value) {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    make_local_handle(
        unsafe { &mut *out_handle },
        scope_state.thread.clone(),
        scope_state.call.scope_id(),
        handle,
    );
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_get_property(
    scope: *mut Ts4HandleScope,
    receiver: *const Ts4LocalHandle,
    key: Value,
    out_value: *mut Ts4LocalHandle,
) -> Ts4AddonStatus {
    if out_value.is_null() {
        set_last_error("addon property-read output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let receiver_value = match validated_local_value(receiver) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let value = match scope_env_state_mut(scope_state).and_then(|env_state| {
        match env_state.lookup_object(receiver_value) {
            Ok(object) => Ok(object.get_property(key)),
            Err(message) => {
                set_last_error(message);
                Err(Ts4AddonStatus::StateError)
            }
        }
    }) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let handle = match scope_state.call.create_local(value) {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    make_local_handle(
        unsafe { &mut *out_value },
        scope_state.thread.clone(),
        scope_state.call.scope_id(),
        handle,
    );
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_set_property(
    scope: *mut Ts4HandleScope,
    receiver: *const Ts4LocalHandle,
    key: Value,
    value: Value,
) -> Ts4AddonStatus {
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let receiver_value = match validated_local_value(receiver) {
        Ok(value) => value,
        Err(status) => return status,
    };
    match scope_env_state_mut(scope_state).and_then(|env_state| {
        match env_state.lookup_object_mut(receiver_value) {
            Ok(object) => {
                object.set_property(key, value);
                Ok(())
            }
            Err(message) => {
                set_last_error(message);
                Err(Ts4AddonStatus::StateError)
            }
        }
    }) {
        Ok(()) => {
            clear_last_error();
            Ts4AddonStatus::Ok
        }
        Err(status) => status,
    }
}

unsafe extern "C" fn ts4_delete_property(
    scope: *mut Ts4HandleScope,
    receiver: *const Ts4LocalHandle,
    key: Value,
    out_deleted: *mut u8,
) -> Ts4AddonStatus {
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let receiver_value = match validated_local_value(receiver) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let deleted = match scope_env_state_mut(scope_state).and_then(|env_state| {
        match env_state.lookup_object_mut(receiver_value) {
            Ok(object) => Ok(object.delete_property(key)),
            Err(message) => {
                set_last_error(message);
                Err(Ts4AddonStatus::StateError)
            }
        }
    }) {
        Ok(deleted) => deleted,
        Err(status) => return status,
    };
    if !out_deleted.is_null() {
        unsafe {
            *out_deleted = u8::from(deleted);
        }
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_create_external_object(
    scope: *mut Ts4HandleScope,
    record: *const Ts4ExternalResourceRecord,
    payload_size: usize,
    out_handle: *mut Ts4LocalHandle,
) -> Ts4AddonStatus {
    if record.is_null() {
        set_last_error("addon external-resource record pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    if out_handle.is_null() {
        set_last_error("addon external-object output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let value = match scope_env_state_mut(scope_state).and_then(|env_state| {
        match env_state.create_external_object(unsafe { *record }, payload_size) {
            Ok(value) => Ok(value),
            Err(message) => {
                set_last_error(message);
                Err(Ts4AddonStatus::StateError)
            }
        }
    }) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let handle = match scope_state.call.create_local(value) {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    make_local_handle(
        unsafe { &mut *out_handle },
        scope_state.thread.clone(),
        scope_state.call.scope_id(),
        handle,
    );
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_read_external_resource(
    scope: *mut Ts4HandleScope,
    receiver: *const Ts4LocalHandle,
    out_record: *mut Ts4ExternalResourceRecord,
    out_payload_size: *mut usize,
) -> Ts4AddonStatus {
    if out_record.is_null() {
        set_last_error("addon external-resource output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let scope_state = match unsafe { scope_state(scope) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let receiver_value = match validated_local_value(receiver) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let (record, payload_size) = match scope_env_state_mut(scope_state).and_then(|env_state| {
        match env_state.lookup_object(receiver_value) {
            Ok(object) => match object.external_resource() {
                Some(resource) => Ok((resource.record, resource.payload_size)),
                None => {
                    set_last_error("addon object does not wrap an external resource");
                    Err(Ts4AddonStatus::StateError)
                }
            },
            Err(message) => {
                set_last_error(message);
                Err(Ts4AddonStatus::StateError)
            }
        }
    }) {
        Ok(result) => result,
        Err(status) => return status,
    };
    unsafe {
        *out_record = record;
        if !out_payload_size.is_null() {
            *out_payload_size = payload_size;
        }
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

unsafe extern "C" fn ts4_call_managed_function(
    env: *mut Ts4Env,
    function_id: u32,
    args: *const Value,
    arg_count: usize,
    out_result: *mut Value,
) -> Ts4AddonStatus {
    if out_result.is_null() {
        set_last_error("addon managed-call output pointer must be non-null");
        return Ts4AddonStatus::InvalidArgument;
    }
    let env_state = match unsafe { env_state(env) } {
        Ok(state) => state,
        Err(status) => return status,
    };
    let args = if arg_count == 0 {
        &[]
    } else if args.is_null() {
        set_last_error("addon managed-call arguments pointer must be non-null when arg_count > 0");
        return Ts4AddonStatus::InvalidArgument;
    } else {
        unsafe { slice::from_raw_parts(args, arg_count) }
    };
    let result = match dispatch_registered_managed_call(
        env_state.thread.as_ptr().cast::<c_void>(),
        function_id,
        args,
    ) {
        Ok(result) => result,
        Err(message) => {
            set_last_error(message);
            return Ts4AddonStatus::StateError;
        }
    };
    unsafe {
        *out_result = result;
    }
    clear_last_error();
    Ts4AddonStatus::Ok
}

pub fn last_error_message() -> String {
    let pointer = ts4_addon_last_error_message();
    if pointer.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}
