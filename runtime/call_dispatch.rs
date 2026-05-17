use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem;
use std::sync::{Mutex, OnceLock};

use libffi::middle::{Cif, CodePtr, Type, arg};

use super::gc::handle_scope::{Value, invoke_foreign_callback_raw};

pub const MAX_CALL_ADAPTER_ARGUMENTS: usize = 16;
pub const MAX_INDIRECT_CALL_ADAPTER_ARGUMENTS: usize = 32;

#[derive(Default)]
struct BootstrapCallTargetRegistry {
    runtime_helpers: BTreeMap<u32, usize>,
    managed_functions: BTreeMap<u32, usize>,
    jit_fragments: BTreeMap<u32, usize>,
    foreign_functions: BTreeMap<u32, usize>,
}

impl BootstrapCallTargetRegistry {
    fn clear(&mut self) {
        self.runtime_helpers.clear();
        self.managed_functions.clear();
        self.jit_fragments.clear();
        self.foreign_functions.clear();
    }

    fn register(
        map: &mut BTreeMap<u32, usize>,
        family: &str,
        id: u32,
        entry_address: usize,
    ) -> Result<(), String> {
        if entry_address == 0 {
            return Err(format!(
                "bootstrap {family} target {} must have a non-zero entry address",
                id
            ));
        }
        if map.insert(id, entry_address).is_some() {
            return Err(format!(
                "bootstrap {family} target {} is already registered",
                id
            ));
        }
        Ok(())
    }
}

fn registry() -> &'static Mutex<BootstrapCallTargetRegistry> {
    static REGISTRY: OnceLock<Mutex<BootstrapCallTargetRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BootstrapCallTargetRegistry::default()))
}

fn with_registry<T>(f: impl FnOnce(&mut BootstrapCallTargetRegistry) -> T) -> T {
    let mut guard = registry()
        .lock()
        .expect("bootstrap call-target registry lock should not be poisoned");
    f(&mut guard)
}

fn resolve_registered_target(
    id: u32,
    family: &str,
    resolver: impl FnOnce(&BootstrapCallTargetRegistry) -> Option<usize>,
) -> usize {
    with_registry(|registry| {
        resolver(registry)
            .unwrap_or_else(|| panic!("bootstrap {family} target {id} is not registered"))
    })
}

fn resolve_registered_managed_function(function_id: u32) -> usize {
    resolve_registered_target(function_id, "managed function", |registry| {
        registry.managed_functions.get(&function_id).copied()
    })
}

fn resolve_registered_jit_fragment(fragment_id: u32) -> usize {
    resolve_registered_target(fragment_id, "JIT fragment", |registry| {
        registry.jit_fragments.get(&fragment_id).copied()
    })
}

fn resolve_registered_foreign_function(function_id: u32) -> usize {
    resolve_registered_target(function_id, "foreign function", |registry| {
        registry.foreign_functions.get(&function_id).copied()
    })
}

fn decode_indirect_target(callee: Value, family: &str) -> usize {
    assert_ne!(callee, 0, "{family} indirect callee must be non-zero");
    usize::try_from(callee)
        .unwrap_or_else(|_| panic!("{family} indirect callee 0x{callee:x} does not fit usize"))
}

pub fn call_dynamic_value_function(
    entry_address: usize,
    thread_state: *mut c_void,
    args: &[Value],
) -> Value {
    assert_ne!(entry_address, 0, "dynamic call target must be non-zero");
    let arg_types = std::iter::once(Type::pointer())
        .chain((0..args.len()).map(|_| Type::u64()))
        .collect::<Vec<_>>();
    let cif = Cif::new(arg_types, Type::u64());
    let thread_state = thread_state;
    let mut call_args = Vec::with_capacity(args.len() + 1);
    call_args.push(arg(&thread_state));
    for value in args {
        call_args.push(arg(value));
    }
    unsafe { cif.call(CodePtr::from_ptr(entry_address as *const c_void), &call_args) }
}

macro_rules! define_direct_call_adapter {
    ($name:ident, $resolver:ident, [$($arg:ident : $arg_ty:ty),*]) => {
        pub extern "C" fn $name(
            thread_state: *mut c_void,
            target_id: u32,
            $($arg: $arg_ty),*
        ) -> Value {
            let entry_address = $resolver(target_id);
            let entry: unsafe extern "C" fn(*mut c_void $(, $arg_ty)*) -> Value =
                unsafe { mem::transmute(entry_address) };
            unsafe { entry(thread_state, $($arg),*) }
        }
    };
}

macro_rules! define_indirect_call_adapter {
    ($name:ident, [$($arg:ident : $arg_ty:ty),*]) => {
        pub extern "C" fn $name(
            thread_state: *mut c_void,
            callee: Value,
            $($arg: $arg_ty),*
        ) -> Value {
            let entry_address = decode_indirect_target(callee, stringify!($name));
            let entry: unsafe extern "C" fn(*mut c_void $(, $arg_ty)*) -> Value =
                unsafe { mem::transmute(entry_address) };
            unsafe { entry(thread_state, $($arg),*) }
        }
    };
}

macro_rules! define_direct_host_entry_adapter {
    ($name:ident, $resolver:ident, $family:literal, [$($arg:ident : $arg_ty:ty),*]) => {
        pub extern "C" fn $name(
            thread_state: *mut c_void,
            helper_id: u32,
            target_id: u32,
            $($arg: $arg_ty),*
        ) -> Value {
            let entry_address = $resolver(target_id);
            let entry: unsafe extern "C" fn(*mut c_void $(, $arg_ty)*) -> Value =
                unsafe { mem::transmute(entry_address) };
            unsafe {
                invoke_foreign_callback_raw(thread_state.cast(), helper_id, |thread_state| {
                    entry(thread_state.cast(), $($arg),*)
                })
                .unwrap_or_else(|message| panic!("{}, helper {}: {}", $family, helper_id, message))
            }
        }
    };
}

macro_rules! define_indirect_host_entry_adapter {
    ($name:ident, $family:literal, [$($arg:ident : $arg_ty:ty),*]) => {
        pub extern "C" fn $name(
            thread_state: *mut c_void,
            helper_id: u32,
            callee: Value,
            $($arg: $arg_ty),*
        ) -> Value {
            let entry_address = decode_indirect_target(callee, stringify!($name));
            let entry: unsafe extern "C" fn(*mut c_void $(, $arg_ty)*) -> Value =
                unsafe { mem::transmute(entry_address) };
            unsafe {
                invoke_foreign_callback_raw(thread_state.cast(), helper_id, |thread_state| {
                    entry(thread_state.cast(), $($arg),*)
                })
                .unwrap_or_else(|message| panic!("{}, helper {}: {}", $family, helper_id, message))
            }
        }
    };
}

macro_rules! adapter_address_match {
    ($arity:expr, $( $count:literal => $function:ident ),+ $(,)?) => {
        match $arity {
            $( $count => Some($function as usize), )+
            _ => None,
        }
    };
}

define_direct_call_adapter!(
    invoke_managed_direct_0,
    resolve_registered_managed_function,
    []
);
define_direct_call_adapter!(invoke_managed_direct_1, resolve_registered_managed_function, [arg0: Value]);
define_direct_call_adapter!(invoke_managed_direct_2, resolve_registered_managed_function, [arg0: Value, arg1: Value]);
define_direct_call_adapter!(invoke_managed_direct_3, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value]);
define_direct_call_adapter!(invoke_managed_direct_4, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_direct_call_adapter!(invoke_managed_direct_5, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_direct_call_adapter!(invoke_managed_direct_6, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_direct_call_adapter!(invoke_managed_direct_7, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_direct_call_adapter!(invoke_managed_direct_8, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_direct_call_adapter!(invoke_managed_direct_9, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_direct_call_adapter!(invoke_managed_direct_10, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_direct_call_adapter!(invoke_managed_direct_11, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_direct_call_adapter!(invoke_managed_direct_12, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_direct_call_adapter!(invoke_managed_direct_13, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_direct_call_adapter!(invoke_managed_direct_14, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_direct_call_adapter!(invoke_managed_direct_15, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_direct_call_adapter!(invoke_managed_direct_16, resolve_registered_managed_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);

define_direct_call_adapter!(
    invoke_jit_entry_direct_0,
    resolve_registered_jit_fragment,
    []
);
define_direct_call_adapter!(invoke_jit_entry_direct_1, resolve_registered_jit_fragment, [arg0: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_2, resolve_registered_jit_fragment, [arg0: Value, arg1: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_3, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_4, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_5, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_6, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_7, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_8, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_9, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_10, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_11, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_12, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_13, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_14, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_15, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_direct_call_adapter!(invoke_jit_entry_direct_16, resolve_registered_jit_fragment, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);

define_direct_call_adapter!(
    invoke_foreign_direct_0,
    resolve_registered_foreign_function,
    []
);
define_direct_call_adapter!(invoke_foreign_direct_1, resolve_registered_foreign_function, [arg0: Value]);
define_direct_call_adapter!(invoke_foreign_direct_2, resolve_registered_foreign_function, [arg0: Value, arg1: Value]);
define_direct_call_adapter!(invoke_foreign_direct_3, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value]);
define_direct_call_adapter!(invoke_foreign_direct_4, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_direct_call_adapter!(invoke_foreign_direct_5, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_direct_call_adapter!(invoke_foreign_direct_6, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_direct_call_adapter!(invoke_foreign_direct_7, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_direct_call_adapter!(invoke_foreign_direct_8, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_direct_call_adapter!(invoke_foreign_direct_9, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_direct_call_adapter!(invoke_foreign_direct_10, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_direct_call_adapter!(invoke_foreign_direct_11, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_direct_call_adapter!(invoke_foreign_direct_12, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_direct_call_adapter!(invoke_foreign_direct_13, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_direct_call_adapter!(invoke_foreign_direct_14, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_direct_call_adapter!(invoke_foreign_direct_15, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_direct_call_adapter!(invoke_foreign_direct_16, resolve_registered_foreign_function, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);

define_indirect_call_adapter!(invoke_indirect_call_0, []);
define_indirect_call_adapter!(invoke_indirect_call_1, [arg0: Value]);
define_indirect_call_adapter!(invoke_indirect_call_2, [arg0: Value, arg1: Value]);
define_indirect_call_adapter!(invoke_indirect_call_3, [arg0: Value, arg1: Value, arg2: Value]);
define_indirect_call_adapter!(invoke_indirect_call_4, [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_indirect_call_adapter!(invoke_indirect_call_5, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_indirect_call_adapter!(invoke_indirect_call_6, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_indirect_call_adapter!(invoke_indirect_call_7, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_indirect_call_adapter!(invoke_indirect_call_8, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_indirect_call_adapter!(invoke_indirect_call_9, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_indirect_call_adapter!(invoke_indirect_call_10, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_indirect_call_adapter!(invoke_indirect_call_11, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_indirect_call_adapter!(invoke_indirect_call_12, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_indirect_call_adapter!(invoke_indirect_call_13, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_indirect_call_adapter!(invoke_indirect_call_14, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_indirect_call_adapter!(invoke_indirect_call_15, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_indirect_call_adapter!(invoke_indirect_call_16, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);
define_indirect_call_adapter!(invoke_indirect_call_17, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value]);
define_indirect_call_adapter!(invoke_indirect_call_18, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value]);
define_indirect_call_adapter!(invoke_indirect_call_19, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value]);
define_indirect_call_adapter!(invoke_indirect_call_20, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value]);
define_indirect_call_adapter!(invoke_indirect_call_21, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value]);
define_indirect_call_adapter!(invoke_indirect_call_22, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value]);
define_indirect_call_adapter!(invoke_indirect_call_23, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value]);
define_indirect_call_adapter!(invoke_indirect_call_24, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value]);
define_indirect_call_adapter!(invoke_indirect_call_25, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value]);
define_indirect_call_adapter!(invoke_indirect_call_26, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value]);
define_indirect_call_adapter!(invoke_indirect_call_27, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value, arg26: Value]);
define_indirect_call_adapter!(invoke_indirect_call_28, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value, arg26: Value, arg27: Value]);
define_indirect_call_adapter!(invoke_indirect_call_29, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value, arg26: Value, arg27: Value, arg28: Value]);
define_indirect_call_adapter!(invoke_indirect_call_30, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value, arg26: Value, arg27: Value, arg28: Value, arg29: Value]);
define_indirect_call_adapter!(invoke_indirect_call_31, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value, arg26: Value, arg27: Value, arg28: Value, arg29: Value, arg30: Value]);
define_indirect_call_adapter!(invoke_indirect_call_32, [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value, arg16: Value, arg17: Value, arg18: Value, arg19: Value, arg20: Value, arg21: Value, arg22: Value, arg23: Value, arg24: Value, arg25: Value, arg26: Value, arg27: Value, arg28: Value, arg29: Value, arg30: Value, arg31: Value]);

define_direct_host_entry_adapter!(
    invoke_foreign_callback_managed_direct_0,
    resolve_registered_managed_function,
    "managed host-entry adapter failed",
    []
);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_1, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_2, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_3, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_4, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_5, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_6, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_7, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_8, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_9, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_10, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_11, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_12, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_13, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_14, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_15, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_managed_direct_16, resolve_registered_managed_function, "managed host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);

define_direct_host_entry_adapter!(
    invoke_foreign_callback_jit_entry_direct_0,
    resolve_registered_jit_fragment,
    "JIT-entry host-entry adapter failed",
    []
);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_1, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_2, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_3, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_4, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_5, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_6, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_7, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_8, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_9, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_10, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_11, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_12, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_13, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_14, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_15, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_direct_host_entry_adapter!(invoke_foreign_callback_jit_entry_direct_16, resolve_registered_jit_fragment, "JIT-entry host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);

define_indirect_host_entry_adapter!(
    invoke_foreign_callback_indirect_0,
    "indirect host-entry adapter failed",
    []
);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_1, "indirect host-entry adapter failed", [arg0: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_2, "indirect host-entry adapter failed", [arg0: Value, arg1: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_3, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_4, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_5, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_6, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_7, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_8, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_9, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_10, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_11, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_12, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_13, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_14, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_15, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value]);
define_indirect_host_entry_adapter!(invoke_foreign_callback_indirect_16, "indirect host-entry adapter failed", [arg0: Value, arg1: Value, arg2: Value, arg3: Value, arg4: Value, arg5: Value, arg6: Value, arg7: Value, arg8: Value, arg9: Value, arg10: Value, arg11: Value, arg12: Value, arg13: Value, arg14: Value, arg15: Value]);

pub fn managed_direct_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_managed_direct_0,
        1 => invoke_managed_direct_1,
        2 => invoke_managed_direct_2,
        3 => invoke_managed_direct_3,
        4 => invoke_managed_direct_4,
        5 => invoke_managed_direct_5,
        6 => invoke_managed_direct_6,
        7 => invoke_managed_direct_7,
        8 => invoke_managed_direct_8,
        9 => invoke_managed_direct_9,
        10 => invoke_managed_direct_10,
        11 => invoke_managed_direct_11,
        12 => invoke_managed_direct_12,
        13 => invoke_managed_direct_13,
        14 => invoke_managed_direct_14,
        15 => invoke_managed_direct_15,
        16 => invoke_managed_direct_16,
    )
}

pub fn jit_entry_direct_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_jit_entry_direct_0,
        1 => invoke_jit_entry_direct_1,
        2 => invoke_jit_entry_direct_2,
        3 => invoke_jit_entry_direct_3,
        4 => invoke_jit_entry_direct_4,
        5 => invoke_jit_entry_direct_5,
        6 => invoke_jit_entry_direct_6,
        7 => invoke_jit_entry_direct_7,
        8 => invoke_jit_entry_direct_8,
        9 => invoke_jit_entry_direct_9,
        10 => invoke_jit_entry_direct_10,
        11 => invoke_jit_entry_direct_11,
        12 => invoke_jit_entry_direct_12,
        13 => invoke_jit_entry_direct_13,
        14 => invoke_jit_entry_direct_14,
        15 => invoke_jit_entry_direct_15,
        16 => invoke_jit_entry_direct_16,
    )
}

pub fn foreign_direct_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_foreign_direct_0,
        1 => invoke_foreign_direct_1,
        2 => invoke_foreign_direct_2,
        3 => invoke_foreign_direct_3,
        4 => invoke_foreign_direct_4,
        5 => invoke_foreign_direct_5,
        6 => invoke_foreign_direct_6,
        7 => invoke_foreign_direct_7,
        8 => invoke_foreign_direct_8,
        9 => invoke_foreign_direct_9,
        10 => invoke_foreign_direct_10,
        11 => invoke_foreign_direct_11,
        12 => invoke_foreign_direct_12,
        13 => invoke_foreign_direct_13,
        14 => invoke_foreign_direct_14,
        15 => invoke_foreign_direct_15,
        16 => invoke_foreign_direct_16,
    )
}

pub fn indirect_call_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_indirect_call_0,
        1 => invoke_indirect_call_1,
        2 => invoke_indirect_call_2,
        3 => invoke_indirect_call_3,
        4 => invoke_indirect_call_4,
        5 => invoke_indirect_call_5,
        6 => invoke_indirect_call_6,
        7 => invoke_indirect_call_7,
        8 => invoke_indirect_call_8,
        9 => invoke_indirect_call_9,
        10 => invoke_indirect_call_10,
        11 => invoke_indirect_call_11,
        12 => invoke_indirect_call_12,
        13 => invoke_indirect_call_13,
        14 => invoke_indirect_call_14,
        15 => invoke_indirect_call_15,
        16 => invoke_indirect_call_16,
        17 => invoke_indirect_call_17,
        18 => invoke_indirect_call_18,
        19 => invoke_indirect_call_19,
        20 => invoke_indirect_call_20,
        21 => invoke_indirect_call_21,
        22 => invoke_indirect_call_22,
        23 => invoke_indirect_call_23,
        24 => invoke_indirect_call_24,
        25 => invoke_indirect_call_25,
        26 => invoke_indirect_call_26,
        27 => invoke_indirect_call_27,
        28 => invoke_indirect_call_28,
        29 => invoke_indirect_call_29,
        30 => invoke_indirect_call_30,
        31 => invoke_indirect_call_31,
        32 => invoke_indirect_call_32,
    )
}

pub fn managed_direct_host_entry_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_foreign_callback_managed_direct_0,
        1 => invoke_foreign_callback_managed_direct_1,
        2 => invoke_foreign_callback_managed_direct_2,
        3 => invoke_foreign_callback_managed_direct_3,
        4 => invoke_foreign_callback_managed_direct_4,
        5 => invoke_foreign_callback_managed_direct_5,
        6 => invoke_foreign_callback_managed_direct_6,
        7 => invoke_foreign_callback_managed_direct_7,
        8 => invoke_foreign_callback_managed_direct_8,
        9 => invoke_foreign_callback_managed_direct_9,
        10 => invoke_foreign_callback_managed_direct_10,
        11 => invoke_foreign_callback_managed_direct_11,
        12 => invoke_foreign_callback_managed_direct_12,
        13 => invoke_foreign_callback_managed_direct_13,
        14 => invoke_foreign_callback_managed_direct_14,
        15 => invoke_foreign_callback_managed_direct_15,
        16 => invoke_foreign_callback_managed_direct_16,
    )
}

pub fn jit_entry_direct_host_entry_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_foreign_callback_jit_entry_direct_0,
        1 => invoke_foreign_callback_jit_entry_direct_1,
        2 => invoke_foreign_callback_jit_entry_direct_2,
        3 => invoke_foreign_callback_jit_entry_direct_3,
        4 => invoke_foreign_callback_jit_entry_direct_4,
        5 => invoke_foreign_callback_jit_entry_direct_5,
        6 => invoke_foreign_callback_jit_entry_direct_6,
        7 => invoke_foreign_callback_jit_entry_direct_7,
        8 => invoke_foreign_callback_jit_entry_direct_8,
        9 => invoke_foreign_callback_jit_entry_direct_9,
        10 => invoke_foreign_callback_jit_entry_direct_10,
        11 => invoke_foreign_callback_jit_entry_direct_11,
        12 => invoke_foreign_callback_jit_entry_direct_12,
        13 => invoke_foreign_callback_jit_entry_direct_13,
        14 => invoke_foreign_callback_jit_entry_direct_14,
        15 => invoke_foreign_callback_jit_entry_direct_15,
        16 => invoke_foreign_callback_jit_entry_direct_16,
    )
}

pub fn indirect_host_entry_adapter_entry_address(argument_count: usize) -> Option<usize> {
    adapter_address_match!(
        argument_count,
        0 => invoke_foreign_callback_indirect_0,
        1 => invoke_foreign_callback_indirect_1,
        2 => invoke_foreign_callback_indirect_2,
        3 => invoke_foreign_callback_indirect_3,
        4 => invoke_foreign_callback_indirect_4,
        5 => invoke_foreign_callback_indirect_5,
        6 => invoke_foreign_callback_indirect_6,
        7 => invoke_foreign_callback_indirect_7,
        8 => invoke_foreign_callback_indirect_8,
        9 => invoke_foreign_callback_indirect_9,
        10 => invoke_foreign_callback_indirect_10,
        11 => invoke_foreign_callback_indirect_11,
        12 => invoke_foreign_callback_indirect_12,
        13 => invoke_foreign_callback_indirect_13,
        14 => invoke_foreign_callback_indirect_14,
        15 => invoke_foreign_callback_indirect_15,
        16 => invoke_foreign_callback_indirect_16,
    )
}

pub fn reset_bootstrap_call_targets() {
    with_registry(|registry| registry.clear());
}

pub fn register_bootstrap_runtime_helper(
    helper_id: u32,
    entry_address: usize,
) -> Result<(), String> {
    with_registry(|registry| {
        BootstrapCallTargetRegistry::register(
            &mut registry.runtime_helpers,
            "runtime helper",
            helper_id,
            entry_address,
        )
    })
}

pub fn register_bootstrap_managed_function(
    function_id: u32,
    entry_address: usize,
) -> Result<(), String> {
    with_registry(|registry| {
        BootstrapCallTargetRegistry::register(
            &mut registry.managed_functions,
            "managed function",
            function_id,
            entry_address,
        )
    })
}

pub fn register_bootstrap_jit_fragment(
    fragment_id: u32,
    entry_address: usize,
) -> Result<(), String> {
    with_registry(|registry| {
        BootstrapCallTargetRegistry::register(
            &mut registry.jit_fragments,
            "JIT fragment",
            fragment_id,
            entry_address,
        )
    })
}

pub fn register_bootstrap_foreign_function(
    function_id: u32,
    entry_address: usize,
) -> Result<(), String> {
    with_registry(|registry| {
        BootstrapCallTargetRegistry::register(
            &mut registry.foreign_functions,
            "foreign function",
            function_id,
            entry_address,
        )
    })
}

pub fn resolve_bootstrap_runtime_helper(helper_id: u32) -> Option<usize> {
    with_registry(|registry| registry.runtime_helpers.get(&helper_id).copied())
}

pub fn resolve_bootstrap_managed_function(function_id: u32) -> Option<usize> {
    with_registry(|registry| registry.managed_functions.get(&function_id).copied())
}

pub fn resolve_bootstrap_jit_fragment(fragment_id: u32) -> Option<usize> {
    with_registry(|registry| registry.jit_fragments.get(&fragment_id).copied())
}

pub fn resolve_bootstrap_foreign_function(function_id: u32) -> Option<usize> {
    with_registry(|registry| registry.foreign_functions.get(&function_id).copied())
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    use super::{
        MAX_CALL_ADAPTER_ARGUMENTS, MAX_INDIRECT_CALL_ADAPTER_ARGUMENTS,
        foreign_direct_adapter_entry_address,
        indirect_call_adapter_entry_address, indirect_host_entry_adapter_entry_address,
        invoke_foreign_callback_indirect_1, invoke_foreign_callback_jit_entry_direct_1,
        invoke_foreign_callback_managed_direct_2, invoke_foreign_direct_1,
        invoke_indirect_call_1, invoke_indirect_call_18, invoke_jit_entry_direct_1,
        invoke_managed_direct_2, jit_entry_direct_adapter_entry_address,
        jit_entry_direct_host_entry_adapter_entry_address,
        managed_direct_adapter_entry_address, managed_direct_host_entry_adapter_entry_address,
        register_bootstrap_foreign_function, register_bootstrap_jit_fragment,
        register_bootstrap_managed_function, register_bootstrap_runtime_helper,
        reset_bootstrap_call_targets,
        resolve_bootstrap_foreign_function, resolve_bootstrap_jit_fragment,
        resolve_bootstrap_managed_function, resolve_bootstrap_runtime_helper,
    };
    use crate::runtime::gc::handle_scope::{
        HandleScopeFlags, NativeFrameKind, RuntimeThreadRegistry, RuntimeThreadState, Value,
    };

    extern "C" fn add_values(thread_state: *mut c_void, lhs: Value, rhs: Value) -> Value {
        assert!(thread_state.is_null(), "test thread state should stay null");
        lhs + rhs
    }

    extern "C" fn double_value(thread_state: *mut c_void, value: Value) -> Value {
        assert!(thread_state.is_null(), "test thread state should stay null");
        value * 2
    }

    extern "C" fn decrement_value(thread_state: *mut c_void, value: Value) -> Value {
        assert!(thread_state.is_null(), "test thread state should stay null");
        value - 1
    }

    #[allow(clippy::too_many_arguments)]
    extern "C" fn sum_eighteen(
        thread_state: *mut c_void,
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
        arg17: Value,
    ) -> Value {
        assert!(thread_state.is_null(), "test thread state should stay null");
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
            + arg17
    }

    extern "C" fn callback_add_values(thread_state: *mut c_void, lhs: Value, rhs: Value) -> Value {
        let thread = unsafe { &*(thread_state.cast::<RuntimeThreadState>()) };
        let frame = thread
            .native_frames
            .last()
            .expect("host-entry callback should install a native frame");
        let scope = thread
            .scopes
            .last()
            .expect("host-entry callback should install a handle scope");
        assert_eq!(frame.kind, NativeFrameKind::ForeignCallback);
        assert_eq!(frame.helper_id, 501);
        assert_eq!(scope.flags, HandleScopeFlags::FOREIGN_ENTRY);
        lhs + rhs
    }

    extern "C" fn callback_double_value(thread_state: *mut c_void, value: Value) -> Value {
        let thread = unsafe { &*(thread_state.cast::<RuntimeThreadState>()) };
        let frame = thread
            .native_frames
            .last()
            .expect("host-entry callback should install a native frame");
        assert_eq!(frame.kind, NativeFrameKind::ForeignCallback);
        assert_eq!(frame.helper_id, 777);
        value * 2
    }

    fn test_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .expect("call-dispatch test lock should not be poisoned")
    }

    #[test]
    fn bootstrap_registration_and_resolution_are_family_specific() {
        let _guard = test_lock();
        reset_bootstrap_call_targets();
        register_bootstrap_runtime_helper(7, 0x1000).expect("runtime helper registration succeeds");
        register_bootstrap_managed_function(8, 0x2000)
            .expect("managed function registration succeeds");
        register_bootstrap_jit_fragment(9, 0x3000).expect("JIT fragment registration succeeds");
        register_bootstrap_foreign_function(10, 0x4000)
            .expect("foreign function registration succeeds");

        assert_eq!(resolve_bootstrap_runtime_helper(7), Some(0x1000));
        assert_eq!(resolve_bootstrap_managed_function(8), Some(0x2000));
        assert_eq!(resolve_bootstrap_jit_fragment(9), Some(0x3000));
        assert_eq!(resolve_bootstrap_foreign_function(10), Some(0x4000));
        assert_eq!(resolve_bootstrap_managed_function(7), None);
        assert_eq!(resolve_bootstrap_foreign_function(8), None);
    }

    #[test]
    fn bootstrap_registration_rejects_duplicates_and_zero_addresses() {
        let _guard = test_lock();
        reset_bootstrap_call_targets();
        assert!(
            register_bootstrap_runtime_helper(11, 0).is_err(),
            "zero entry addresses should be rejected"
        );
        register_bootstrap_runtime_helper(11, 0x1100)
            .expect("initial runtime helper registration succeeds");
        assert!(
            register_bootstrap_runtime_helper(11, 0x2200).is_err(),
            "duplicate runtime helper registrations should fail"
        );

        reset_bootstrap_call_targets();
        register_bootstrap_runtime_helper(11, 0x2200)
            .expect("reset should clear prior registrations");
        assert_eq!(resolve_bootstrap_runtime_helper(11), Some(0x2200));
    }

    #[test]
    fn managed_and_direct_adapters_forward_registered_targets() {
        let _guard = test_lock();
        reset_bootstrap_call_targets();
        register_bootstrap_managed_function(41, add_values as usize)
            .expect("managed function registration should succeed");
        register_bootstrap_jit_fragment(42, double_value as usize)
            .expect("JIT fragment registration should succeed");
        register_bootstrap_foreign_function(43, decrement_value as usize)
            .expect("foreign function registration should succeed");

        assert_eq!(
            invoke_managed_direct_2(std::ptr::null_mut(), 41, 20, 22),
            42
        );
        assert_eq!(invoke_jit_entry_direct_1(std::ptr::null_mut(), 42, 21), 42);
        assert_eq!(invoke_foreign_direct_1(std::ptr::null_mut(), 43, 9), 8);
    }

    #[test]
    fn indirect_adapter_uses_supplied_callee_address() {
        let _guard = test_lock();
        let callee = double_value as usize as Value;
        assert_eq!(invoke_indirect_call_1(std::ptr::null_mut(), callee, 21), 42);
    }

    #[test]
    fn indirect_adapter_supports_higher_arity_calls() {
        let _guard = test_lock();
        let callee = sum_eighteen as usize as Value;
        assert_eq!(
            invoke_indirect_call_18(
                std::ptr::null_mut(),
                callee,
                1,
                2,
                3,
                4,
                5,
                6,
                7,
                8,
                9,
                10,
                11,
                12,
                13,
                14,
                15,
                16,
                17,
                18,
            ),
            171
        );
    }

    #[test]
    fn adapter_entry_address_tables_cover_supported_arity_range() {
        let _guard = test_lock();
        assert!(managed_direct_adapter_entry_address(0).is_some());
        assert!(jit_entry_direct_adapter_entry_address(MAX_CALL_ADAPTER_ARGUMENTS).is_some());
        assert!(foreign_direct_adapter_entry_address(MAX_CALL_ADAPTER_ARGUMENTS).is_some());
        assert!(indirect_call_adapter_entry_address(MAX_INDIRECT_CALL_ADAPTER_ARGUMENTS).is_some());
        assert!(managed_direct_host_entry_adapter_entry_address(0).is_some());
        assert!(
            jit_entry_direct_host_entry_adapter_entry_address(MAX_CALL_ADAPTER_ARGUMENTS).is_some()
        );
        assert!(indirect_host_entry_adapter_entry_address(MAX_CALL_ADAPTER_ARGUMENTS).is_some());

        let unsupported_direct = MAX_CALL_ADAPTER_ARGUMENTS + 1;
        assert_eq!(managed_direct_adapter_entry_address(unsupported_direct), None);
        assert_eq!(jit_entry_direct_adapter_entry_address(unsupported_direct), None);
        assert_eq!(foreign_direct_adapter_entry_address(unsupported_direct), None);
        assert_eq!(
            managed_direct_host_entry_adapter_entry_address(unsupported_direct),
            None
        );
        assert_eq!(
            jit_entry_direct_host_entry_adapter_entry_address(unsupported_direct),
            None
        );
        assert_eq!(indirect_host_entry_adapter_entry_address(unsupported_direct), None);

        let unsupported_indirect = MAX_INDIRECT_CALL_ADAPTER_ARGUMENTS + 1;
        assert_eq!(indirect_call_adapter_entry_address(unsupported_indirect), None);
    }

    #[test]
    fn host_entry_adapters_reenter_with_foreign_callback_scope() {
        let _guard = test_lock();
        reset_bootstrap_call_targets();
        register_bootstrap_managed_function(51, callback_add_values as usize)
            .expect("managed callback registration should succeed");
        register_bootstrap_jit_fragment(52, callback_double_value as usize)
            .expect("JIT callback registration should succeed");

        let mut registry = RuntimeThreadRegistry::default();
        let thread = registry.attach_external("callback-thread", 7, 4);
        let raw_thread = thread.as_ptr().cast::<c_void>();
        assert_eq!(
            invoke_foreign_callback_managed_direct_2(raw_thread, 501, 51, 20, 22),
            42
        );
        assert_eq!(
            invoke_foreign_callback_jit_entry_direct_1(raw_thread, 777, 52, 21),
            42
        );
        assert!(thread.borrow().native_frames.is_empty());
        assert!(thread.borrow().scopes.is_empty());
    }

    #[test]
    fn indirect_host_entry_adapter_reenters_with_foreign_callback_scope() {
        let _guard = test_lock();
        let mut registry = RuntimeThreadRegistry::default();
        let thread = registry.attach_external("callback-thread", 8, 4);
        let raw_thread = thread.as_ptr().cast::<c_void>();
        assert_eq!(
            invoke_foreign_callback_indirect_1(
                raw_thread,
                777,
                callback_double_value as usize as Value,
                21,
            ),
            42
        );
        assert!(thread.borrow().native_frames.is_empty());
        assert!(thread.borrow().scopes.is_empty());
    }
}
