use std::ffi::c_void;
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use ts4::runtime::addon::{
    AddonOwnershipMode, TS4_ADDON_FEATURE_ASYNC_RESOURCES, TS4_ADDON_FEATURE_EXTERNAL_RESOURCES,
    TS4_ADDON_FEATURE_FOREIGN_CALLS, TS4_ADDON_FEATURE_HANDLE_SCOPES,
    TS4_ADDON_FEATURE_MANAGED_CALLS, TS4_ADDON_FEATURE_PERSISTENT_HANDLES,
    TS4_ADDON_FEATURE_PINNING, TS4_ADDON_FEATURE_PROPERTY_HELPERS, TS4_ADDON_FEATURE_VALUE_TAGS,
    Ts4AddonApiRequest, Ts4AddonAsyncResourceKind, Ts4AddonStatus, Ts4AddonVersion,
    Ts4AsyncResource, Ts4Env, Ts4ExternalResourceRecord, Ts4HandleScope, Ts4ImmediateValue,
    Ts4LocalHandle, Ts4NegotiatedAddonApi, Ts4PersistentHandle, Ts4PinnedHandle, Ts4ValueKind,
    last_error_message, ts4_addon_negotiate,
};
use ts4::runtime::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
    AsyncLocalStorageKey, AsyncResourceKind,
};
use ts4::runtime::call_dispatch::{
    register_bootstrap_foreign_function, register_bootstrap_managed_function,
    reset_bootstrap_call_targets,
};
use ts4::runtime::gc::handle_scope::{
    NULL_VALUE, PersistentHandleFlags, RootSource, RuntimeThreadRegistry, TRUE_VALUE,
    UNDEFINED_VALUE, decode_smi, make_heap_ref, make_smi,
};
use ts4::runtime::gc::tracing_descriptor::{HeapObject, object_sidecar};

fn negotiate(required_feature_bits: u64, optional_feature_bits: u64) -> Ts4NegotiatedAddonApi {
    negotiate_with_max_minor(1, required_feature_bits, optional_feature_bits)
}

fn negotiate_with_max_minor(
    max_minor: u16,
    required_feature_bits: u64,
    optional_feature_bits: u64,
) -> Ts4NegotiatedAddonApi {
    let request = Ts4AddonApiRequest {
        min_version: Ts4AddonVersion {
            major: 1,
            minor: 0,
            feature_bits: 0,
        },
        max_version: Ts4AddonVersion {
            major: 1,
            minor: max_minor,
            feature_bits: u64::MAX,
        },
        required_feature_bits,
        optional_feature_bits,
    };
    let mut negotiated = Ts4NegotiatedAddonApi::default();
    assert_eq!(
        unsafe { ts4_addon_negotiate(&request, &mut negotiated) },
        Ts4AddonStatus::Ok
    );
    negotiated
}

fn call_dispatch_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .expect("addon ABI call-dispatch lock should not be poisoned")
}

#[test]
fn addon_api_negotiation_rejects_unknown_feature_bits() {
    let request = Ts4AddonApiRequest {
        min_version: Ts4AddonVersion {
            major: 1,
            minor: 0,
            feature_bits: 0,
        },
        max_version: Ts4AddonVersion {
            major: 1,
            minor: 0,
            feature_bits: 0,
        },
        required_feature_bits: 1 << 40,
        optional_feature_bits: 0,
    };
    let mut negotiated = Ts4NegotiatedAddonApi::default();
    assert_eq!(
        unsafe { ts4_addon_negotiate(&request, &mut negotiated) },
        Ts4AddonStatus::Unsupported
    );
    assert!(last_error_message().contains("unsupported addon feature bits"));
}

#[test]
fn addon_api_negotiation_downgrades_feature_bits_for_older_minor_ranges() {
    let negotiated = negotiate_with_max_minor(
        0,
        TS4_ADDON_FEATURE_HANDLE_SCOPES,
        TS4_ADDON_FEATURE_VALUE_TAGS | TS4_ADDON_FEATURE_FOREIGN_CALLS,
    );
    assert_eq!(negotiated.version.major, 1);
    assert_eq!(negotiated.version.minor, 0);
    assert_eq!(
        negotiated.version.feature_bits,
        TS4_ADDON_FEATURE_HANDLE_SCOPES
    );
}

#[test]
fn addon_handle_scopes_pin_rules_and_persistent_roots_follow_runtime_contract() {
    let negotiated = negotiate(
        TS4_ADDON_FEATURE_HANDLE_SCOPES
            | TS4_ADDON_FEATURE_PERSISTENT_HANDLES
            | TS4_ADDON_FEATURE_PINNING,
        0,
    );
    let api = unsafe { &*negotiated.api };

    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_external("addon-worker", 1, 4);
    let version = Box::leak(Box::new(negotiated.version));
    let mut env = Ts4Env::for_test_thread(
        thread.clone(),
        version,
        AsyncContextDomain::MainThread,
        None,
    );

    let mut outer = Ts4HandleScope::default();
    assert_eq!(
        unsafe { (api.open_handle_scope)(&mut env, 701, &mut outer) },
        Ts4AddonStatus::Ok
    );

    let mut outer_local = Ts4LocalHandle::default();
    assert_eq!(
        unsafe { (api.create_local)(&mut outer, make_heap_ref(100), &mut outer_local) },
        Ts4AddonStatus::Ok
    );

    let mut inner = Ts4HandleScope::default();
    assert_eq!(
        unsafe { (api.open_handle_scope)(&mut env, 702, &mut inner) },
        Ts4AddonStatus::Ok
    );

    let mut inner_local = Ts4LocalHandle::default();
    assert_eq!(
        unsafe { (api.create_local)(&mut inner, make_heap_ref(101), &mut inner_local) },
        Ts4AddonStatus::Ok
    );

    let mut promoted = Ts4LocalHandle::default();
    assert_eq!(
        unsafe { (api.promote_local_to_parent)(&mut inner, &inner_local, &mut promoted) },
        Ts4AddonStatus::Ok
    );

    let mut promoted_value = 0;
    assert_eq!(
        unsafe { (api.read_local)(&promoted, &mut promoted_value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(promoted_value, make_heap_ref(101));

    assert_eq!(
        unsafe { (api.close_handle_scope)(&mut inner) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.read_local)(&inner_local, &mut promoted_value) },
        Ts4AddonStatus::StateError
    );
    assert!(last_error_message().contains("no longer valid"));

    let mut persistent = Ts4PersistentHandle::default();
    assert_eq!(
        unsafe {
            (api.promote_local_to_persistent)(
                &mut outer,
                &promoted,
                PersistentHandleFlags::NONE.0,
                &mut persistent,
            )
        },
        Ts4AddonStatus::Ok
    );

    let mut pinned = Ts4PinnedHandle::default();
    assert_eq!(
        unsafe { (api.acquire_pinned)(&mut persistent, &mut pinned) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.destroy_persistent)(&mut persistent) },
        Ts4AddonStatus::StateError
    );
    assert!(last_error_message().contains("cannot destroy a pinned persistent handle"));

    assert_eq!(
        unsafe { (api.close_handle_scope)(&mut outer) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.read_local)(&promoted, &mut promoted_value) },
        Ts4AddonStatus::StateError
    );
    assert!(last_error_message().contains("no longer valid"));

    let summary = registry.scan_all_threads();
    assert_eq!(
        summary
            .roots
            .iter()
            .filter(|root| {
                root.source == RootSource::PinnedPersistentHandle
                    && root.value == make_heap_ref(101)
            })
            .count(),
        1
    );

    let mut persistent_value = 0;
    assert_eq!(
        unsafe { (api.read_persistent)(&persistent, &mut persistent_value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(persistent_value, make_heap_ref(101));

    assert_eq!(
        unsafe { (api.release_pinned)(&mut pinned) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.weaken_persistent)(&mut persistent) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.destroy_persistent)(&mut persistent) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.destroy_local)(&mut inner_local) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.destroy_local)(&mut promoted) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.destroy_local)(&mut outer_local) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(unsafe { (api.destroy_env)(&mut env) }, Ts4AddonStatus::Ok);

    registry
        .detach_external(&thread)
        .expect("external addon thread should detach cleanly");
}

extern "C" fn echo_third_argument(
    thread_state: *mut c_void,
    first: u64,
    second: u64,
    third: u64,
) -> u64 {
    let thread =
        unsafe { &*(thread_state.cast::<ts4::runtime::gc::handle_scope::RuntimeThreadState>()) };
    assert_eq!(thread.name, "addon-call");
    assert_eq!(thread.attached_realm_id, 3);
    assert_eq!(first, make_smi(7));
    assert_eq!(second, NULL_VALUE);
    assert_eq!(third, make_heap_ref(77));
    TRUE_VALUE
}

extern "C" fn add_smi_arguments(thread_state: *mut c_void, lhs: u64, rhs: u64) -> u64 {
    let thread =
        unsafe { &*(thread_state.cast::<ts4::runtime::gc::handle_scope::RuntimeThreadState>()) };
    assert_eq!(thread.name, "addon-managed");
    assert_eq!(thread.attached_realm_id, 9);
    let lhs = decode_smi(lhs).expect("managed-call helper should pass tagged SMIs through");
    let rhs = decode_smi(rhs).expect("managed-call helper should pass tagged SMIs through");
    make_smi(lhs + rhs)
}

unsafe extern "C" fn count_external_cleanup(payload: *mut c_void) {
    let counter = unsafe { &*(payload.cast::<AtomicUsize>()) };
    counter.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn addon_value_helpers_and_registered_foreign_calls_follow_v1_1_surface() {
    let _guard = call_dispatch_lock();
    reset_bootstrap_call_targets();

    let negotiated = negotiate(
        TS4_ADDON_FEATURE_VALUE_TAGS | TS4_ADDON_FEATURE_FOREIGN_CALLS,
        0,
    );
    assert_eq!(negotiated.version.major, 1);
    assert_eq!(negotiated.version.minor, 1);
    let api = unsafe { &*negotiated.api };

    let mut value = 0;
    assert_eq!(
        unsafe { (api.make_immediate)(Ts4ImmediateValue::Null, &mut value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(value, NULL_VALUE);

    let mut kind = Ts4ValueKind::ReservedTag;
    assert_eq!(
        unsafe { (api.classify_value)(value, &mut kind) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(kind, Ts4ValueKind::Null);

    assert_eq!(
        unsafe { (api.make_immediate)(Ts4ImmediateValue::True, &mut value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(value, TRUE_VALUE);
    assert_eq!(
        unsafe { (api.classify_value)(value, &mut kind) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(kind, Ts4ValueKind::True);

    assert_eq!(
        unsafe { (api.make_immediate)(Ts4ImmediateValue::Undefined, &mut value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(value, UNDEFINED_VALUE);
    assert_eq!(
        unsafe { (api.classify_value)(make_heap_ref(123), &mut kind) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(kind, Ts4ValueKind::HeapReference);

    assert_eq!(
        unsafe { (api.make_smi)(-13, &mut value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.classify_value)(value, &mut kind) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(kind, Ts4ValueKind::Smi);

    let mut raw_value = 0_i64;
    assert_eq!(
        unsafe { (api.decode_smi)(value, &mut raw_value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(raw_value, -13);
    assert_eq!(
        unsafe { (api.decode_smi)(NULL_VALUE, &mut raw_value) },
        Ts4AddonStatus::InvalidArgument
    );
    assert!(last_error_message().contains("requires an SMI"));

    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_external("addon-call", 3, 4);
    let version = Box::leak(Box::new(negotiated.version));
    let mut env = Ts4Env::for_test_thread(
        thread.clone(),
        version,
        AsyncContextDomain::MainThread,
        None,
    );

    register_bootstrap_foreign_function(901, echo_third_argument as usize)
        .expect("addon test foreign function registration should succeed");
    let args = [make_smi(7), NULL_VALUE, make_heap_ref(77)];
    let mut result = 0;
    assert_eq!(
        unsafe {
            (api.call_foreign_function)(&mut env, 901, args.as_ptr(), args.len(), &mut result)
        },
        Ts4AddonStatus::Ok
    );
    assert_eq!(result, TRUE_VALUE);

    let overflow_args = [UNDEFINED_VALUE; 17];
    assert_eq!(
        unsafe {
            (api.call_foreign_function)(
                &mut env,
                901,
                overflow_args.as_ptr(),
                overflow_args.len(),
                &mut result,
            )
        },
        Ts4AddonStatus::Unsupported
    );
    assert!(last_error_message().contains("at most 16 arguments"));

    assert_eq!(unsafe { (api.destroy_env)(&mut env) }, Ts4AddonStatus::Ok);
    registry
        .detach_external(&thread)
        .expect("external addon call thread should detach cleanly");
    reset_bootstrap_call_targets();
}

#[test]
fn addon_property_external_resource_and_managed_call_helpers_follow_v1_2_surface() {
    let _guard = call_dispatch_lock();
    reset_bootstrap_call_targets();

    register_bootstrap_managed_function(1002, add_smi_arguments as usize)
        .expect("managed function registration should succeed");

    let negotiated = negotiate_with_max_minor(
        2,
        TS4_ADDON_FEATURE_PROPERTY_HELPERS
            | TS4_ADDON_FEATURE_MANAGED_CALLS
            | TS4_ADDON_FEATURE_EXTERNAL_RESOURCES,
        0,
    );
    assert_eq!(negotiated.version.major, 1);
    assert_eq!(negotiated.version.minor, 2);
    let api = unsafe { &*negotiated.api };

    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_external("addon-managed", 9, 4);
    let version = Box::leak(Box::new(negotiated.version));
    let mut env = Ts4Env::for_test_thread(
        thread.clone(),
        version,
        AsyncContextDomain::MainThread,
        None,
    );

    let mut scope = Ts4HandleScope::default();
    assert_eq!(
        unsafe { (api.open_handle_scope)(&mut env, 901, &mut scope) },
        Ts4AddonStatus::Ok
    );

    let mut object = Ts4LocalHandle::default();
    assert_eq!(
        unsafe { (api.create_object)(&mut scope, &mut object) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.set_property)(&mut scope, &object, make_smi(11), TRUE_VALUE) },
        Ts4AddonStatus::Ok
    );

    let mut property = Ts4LocalHandle::default();
    assert_eq!(
        unsafe { (api.get_property)(&mut scope, &object, make_smi(11), &mut property) },
        Ts4AddonStatus::Ok
    );
    let mut property_value = 0;
    assert_eq!(
        unsafe { (api.read_local)(&property, &mut property_value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(property_value, TRUE_VALUE);

    let mut removed = 0_u8;
    assert_eq!(
        unsafe { (api.delete_property)(&mut scope, &object, make_smi(11), &mut removed) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(removed, 1);
    assert_eq!(
        unsafe { (api.get_property)(&mut scope, &object, make_smi(11), &mut property) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.read_local)(&property, &mut property_value) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(property_value, UNDEFINED_VALUE);

    let mut object_value = 0;
    assert_eq!(
        unsafe { (api.read_local)(&object, &mut object_value) },
        Ts4AddonStatus::Ok
    );
    let object_ptr = object_value as *const HeapObject;
    let sidecar = object_sidecar(unsafe { &*object_ptr })
        .expect("addon-created object should publish sidecar metadata after property writes");
    assert!(!sidecar.is_null());
    let sidecar = unsafe { &*sidecar };
    assert!(!sidecar.expando.load(Ordering::Acquire).is_null());
    assert!(sidecar.external_resources.load(Ordering::Acquire).is_null());

    let source_bytes = [3_u8, 1, 4, 1, 5];
    let runtime_copy_record = Ts4ExternalResourceRecord {
        payload: source_bytes.as_ptr().cast_mut().cast(),
        ownership: AddonOwnershipMode::RuntimeOwnedCopy,
        flags: 0x55AA,
        finalizer: Some(count_external_cleanup),
    };
    let mut external_object = Ts4LocalHandle::default();
    assert_eq!(
        unsafe {
            (api.create_external_object)(
                &mut scope,
                &runtime_copy_record,
                source_bytes.len(),
                &mut external_object,
            )
        },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        unsafe { (api.set_property)(&mut scope, &external_object, make_smi(7), make_smi(99)) },
        Ts4AddonStatus::Ok
    );

    let mut stored_record = Ts4ExternalResourceRecord::default();
    let mut stored_size = 0_usize;
    assert_eq!(
        unsafe {
            (api.read_external_resource)(
                &mut scope,
                &external_object,
                &mut stored_record,
                &mut stored_size,
            )
        },
        Ts4AddonStatus::Ok
    );
    assert_eq!(
        stored_record.ownership,
        AddonOwnershipMode::RuntimeOwnedCopy
    );
    assert_eq!(stored_record.flags, 0x55AA);
    assert!(stored_record.finalizer.is_none());
    assert_eq!(stored_size, source_bytes.len());
    assert_ne!(stored_record.payload, runtime_copy_record.payload);
    assert_eq!(
        unsafe { slice::from_raw_parts(stored_record.payload.cast::<u8>(), stored_size) },
        source_bytes
    );

    let mut external_value = 0;
    assert_eq!(
        unsafe { (api.read_local)(&external_object, &mut external_value) },
        Ts4AddonStatus::Ok
    );
    let external_ptr = external_value as *const HeapObject;
    let external_sidecar = object_sidecar(unsafe { &*external_ptr })
        .expect("external wrapper should publish sidecar metadata");
    assert!(!external_sidecar.is_null());
    let external_sidecar = unsafe { &*external_sidecar };
    assert!(!external_sidecar.expando.load(Ordering::Acquire).is_null());
    assert!(
        !external_sidecar
            .external_resources
            .load(Ordering::Acquire)
            .is_null()
    );

    let cleanup_counter = Box::into_raw(Box::new(AtomicUsize::new(0)));
    let addon_owned_record = Ts4ExternalResourceRecord {
        payload: cleanup_counter.cast(),
        ownership: AddonOwnershipMode::AddonOwnedExternal,
        flags: 0xAB,
        finalizer: Some(count_external_cleanup),
    };
    let mut finalized_object = Ts4LocalHandle::default();
    assert_eq!(
        unsafe {
            (api.create_external_object)(&mut scope, &addon_owned_record, 0, &mut finalized_object)
        },
        Ts4AddonStatus::Ok
    );

    let args = [make_smi(4), make_smi(8)];
    let mut managed_result = 0;
    assert_eq!(
        unsafe {
            (api.call_managed_function)(
                &mut env,
                1002,
                args.as_ptr(),
                args.len(),
                &mut managed_result,
            )
        },
        Ts4AddonStatus::Ok
    );
    assert_eq!(decode_smi(managed_result), Some(12));

    let overflow_args = [UNDEFINED_VALUE; 17];
    assert_eq!(
        unsafe {
            (api.call_managed_function)(
                &mut env,
                1002,
                overflow_args.as_ptr(),
                overflow_args.len(),
                &mut managed_result,
            )
        },
        Ts4AddonStatus::Unsupported
    );
    assert!(last_error_message().contains("at most 16 arguments"));

    assert_eq!(
        unsafe { (api.close_handle_scope)(&mut scope) },
        Ts4AddonStatus::Ok
    );
    assert_eq!(unsafe { (api.destroy_env)(&mut env) }, Ts4AddonStatus::Ok);
    assert_eq!(
        unsafe { &*cleanup_counter }.load(Ordering::SeqCst),
        1,
        "addon-owned external resource finalizer should run exactly once during env teardown",
    );
    unsafe {
        drop(Box::from_raw(cleanup_counter));
    }

    registry
        .detach_external(&thread)
        .expect("external addon managed thread should detach cleanly");
    reset_bootstrap_call_targets();
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservedAsyncCallback {
    async_id: u64,
    trigger_async_id: u64,
    home_domain_id: u32,
    store: String,
}

struct AsyncCallbackState {
    runtime: AsyncContextRuntime,
    storage: AsyncLocalStorageKey,
    observed: Arc<Mutex<Option<ObservedAsyncCallback>>>,
}

unsafe extern "C" fn record_async_callback(data: *mut c_void) {
    let state = unsafe { &*(data.cast::<AsyncCallbackState>()) };
    let snapshot = state
        .runtime
        .current_snapshot()
        .expect("addon async callback should install its captured snapshot");
    let store = state
        .runtime
        .get_store(&state.storage)
        .expect("addon async callback should restore its captured binding");
    let observed = ObservedAsyncCallback {
        async_id: snapshot.async_id(),
        trigger_async_id: snapshot.trigger_async_id(),
        home_domain_id: match snapshot.home_domain() {
            AsyncContextDomain::MainThread => 0,
            AsyncContextDomain::VThread(id) => id as u32,
            AsyncContextDomain::NeutralHost => u32::MAX,
        },
        store: store
            .downcast_ref::<String>()
            .expect("addon async callback should restore the expected string binding")
            .clone(),
    };
    *state
        .observed
        .lock()
        .expect("observed callback mutex poisoned") = Some(observed);
}

#[test]
fn addon_async_resources_capture_context_and_emit_hook_lifecycle() {
    let negotiated = negotiate(TS4_ADDON_FEATURE_ASYNC_RESOURCES, 0);
    let api = unsafe { &*negotiated.api };

    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_external("addon-async", 1, 4);
    let version = Box::leak(Box::new(negotiated.version));
    let async_context = AsyncContextRuntime::new();
    let storage = AsyncLocalStorageKey::new();
    let observed = Arc::new(Mutex::new(None::<ObservedAsyncCallback>));
    let mut env = Ts4Env::for_test_thread(
        thread.clone(),
        version,
        AsyncContextDomain::VThread(7),
        Some(async_context.clone()),
    );

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("addon-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let mut resource = Ts4AsyncResource::default();
                assert_eq!(
                    unsafe {
                        (api.create_async_resource)(
                            &mut env,
                            Ts4AddonAsyncResourceKind::NativeAsyncResource,
                            &mut resource,
                        )
                    },
                    Ts4AddonStatus::Ok
                );
                assert_ne!(resource.async_id, 0);
                assert_eq!(resource.trigger_async_id, submit_async_id);
                assert_eq!(resource.home_domain_id, 7);

                let mut callback_state = Box::new(AsyncCallbackState {
                    runtime: async_context.clone(),
                    storage: storage.clone(),
                    observed: observed.clone(),
                });
                assert_eq!(
                    unsafe {
                        (api.run_async_resource)(
                            &mut resource,
                            Some(record_async_callback),
                            (&mut *callback_state as *mut AsyncCallbackState).cast(),
                        )
                    },
                    Ts4AddonStatus::Ok
                );
                drop(callback_state);
                assert_eq!(
                    unsafe { (api.destroy_async_resource)(&mut resource) },
                    Ts4AddonStatus::Ok
                );

                let observed = observed
                    .lock()
                    .expect("observed callback mutex poisoned")
                    .clone()
                    .expect("addon async callback should have recorded state");
                assert_eq!(observed.home_domain_id, 7);
                assert_eq!(observed.trigger_async_id, submit_async_id);
                assert_eq!(observed.store, "addon-store");

                let callback_events = async_context
                    .take_hook_events()
                    .into_iter()
                    .filter(|event| event.async_id == observed.async_id)
                    .collect::<Vec<_>>();
                assert_eq!(
                    callback_events
                        .iter()
                        .map(|event| event.kind)
                        .collect::<Vec<_>>(),
                    vec![
                        AsyncHookEventKind::Init,
                        AsyncHookEventKind::Before,
                        AsyncHookEventKind::After,
                        AsyncHookEventKind::Destroy,
                    ]
                );
                assert!(
                    callback_events
                        .iter()
                        .all(|event| event.resource_kind == AsyncResourceKind::NativeAsyncResource)
                );
                assert!(
                    callback_events
                        .iter()
                        .all(|event| event.trigger_async_id == submit_async_id)
                );
                assert!(
                    callback_events
                        .iter()
                        .all(|event| event.home_domain == AsyncContextDomain::VThread(7))
                );
            },
        );
    });

    assert_eq!(unsafe { (api.destroy_env)(&mut env) }, Ts4AddonStatus::Ok);
    registry
        .detach_external(&thread)
        .expect("external addon async thread should detach cleanly");
}
