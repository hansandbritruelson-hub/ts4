use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use super::gc::handle_scope::{Value, is_heap_reference};
use super::gc::tracing_descriptor::{FieldStorageKind, UNDEFINED_VALUE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompilerIntrinsicEntrypoint {
    MaterializeEnvironment,
    LoadLocation,
    StoreLocation,
    WriteBarrier,
    Allocate,
    InitializeAsyncActivation,
    InitializeGeneratorObject,
    Await,
    Yield,
    Throw,
}

impl CompilerIntrinsicEntrypoint {
    pub const fn symbol_name(self) -> &'static str {
        match self {
            Self::MaterializeEnvironment => "ts4.lir.materialize_environment",
            Self::LoadLocation => "ts4.lir.load_location",
            Self::StoreLocation => "ts4.lir.store_location",
            Self::WriteBarrier => "ts4.lir.write_barrier",
            Self::Allocate => "ts4.lir.allocate",
            Self::InitializeAsyncActivation => "ts4.lir.initialize_async_activation",
            Self::InitializeGeneratorObject => "ts4.lir.initialize_generator_object",
            Self::Await => "ts4.lir.await",
            Self::Yield => "ts4.lir.yield",
            Self::Throw => "ts4.lir.throw",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompilerIntrinsicObjectFamily {
    Object,
    Array,
    Environment,
    Callable,
    GeneratorObject,
    Promise,
    AsyncActivation,
}

impl CompilerIntrinsicObjectFamily {
    pub fn from_allocation_family_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Object),
            1 => Some(Self::Array),
            2 => Some(Self::Environment),
            3 => Some(Self::Callable),
            4 => Some(Self::GeneratorObject),
            5 => Some(Self::Promise),
            6 => Some(Self::AsyncActivation),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompilerIntrinsicLocation {
    Field(u32),
    EnvironmentSlot(u32),
    PrototypeVersionToken(u32),
    DescriptorVersionToken(u32),
}

impl CompilerIntrinsicLocation {
    fn from_encoded(kind: u32, index: u32) -> Result<Self, String> {
        match kind {
            0 => Ok(Self::Field(index)),
            1 => Ok(Self::EnvironmentSlot(index)),
            2 => Ok(Self::PrototypeVersionToken(index)),
            3 => Ok(Self::DescriptorVersionToken(index)),
            other => Err(format!("unknown compiler intrinsic location kind {other}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIntrinsicCallableState {
    pub metadata_id: u32,
    pub environment: Option<Value>,
    pub realm: Value,
    pub home_object: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIntrinsicAsyncActivationState {
    pub metadata_id: u32,
    pub environment: Option<Value>,
    pub result_promise: Value,
    pub realm: Value,
    pub receiver: Value,
    pub initial_resume_point: u32,
    pub awaited: Option<Value>,
    pub await_resume_point: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIntrinsicGeneratorState {
    pub metadata_id: u32,
    pub environment: Option<Value>,
    pub realm: Value,
    pub receiver: Value,
    pub initial_resume_point: u32,
    pub yielded: Option<Value>,
    pub yield_resume_point: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIntrinsicObjectFieldLayout {
    pub field_id: u32,
    pub name: String,
    pub storage_kind: FieldStorageKind,
}

impl CompilerIntrinsicObjectFieldLayout {
    pub fn tagged_value(field_id: u32, name: impl Into<String>) -> Self {
        Self {
            field_id,
            name: name.into(),
            storage_kind: FieldStorageKind::TaggedValue,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIntrinsicObjectLayout {
    pub family: CompilerIntrinsicObjectFamily,
    pub debug_name: String,
    pub fields: Vec<CompilerIntrinsicObjectFieldLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIntrinsicObjectSnapshot {
    pub family: CompilerIntrinsicObjectFamily,
    pub allocation_site: Option<u32>,
    pub environment_shape_id: Option<u32>,
    pub layout: Option<CompilerIntrinsicObjectLayout>,
    pub locations: BTreeMap<CompilerIntrinsicLocation, Value>,
    pub callable: Option<CompilerIntrinsicCallableState>,
    pub async_activation: Option<CompilerIntrinsicAsyncActivationState>,
    pub generator: Option<CompilerIntrinsicGeneratorState>,
}

struct CompilerIntrinsicObject {
    family: CompilerIntrinsicObjectFamily,
    allocation_site: Option<u32>,
    environment_shape_id: Option<u32>,
    layout: Option<CompilerIntrinsicObjectLayout>,
    locations: BTreeMap<CompilerIntrinsicLocation, Value>,
    callable: Option<CompilerIntrinsicCallableState>,
    async_activation: Option<CompilerIntrinsicAsyncActivationState>,
    generator: Option<CompilerIntrinsicGeneratorState>,
}

impl CompilerIntrinsicObject {
    fn new(
        family: CompilerIntrinsicObjectFamily,
        allocation_site: Option<u32>,
        environment_shape_id: Option<u32>,
        layout: Option<CompilerIntrinsicObjectLayout>,
    ) -> Self {
        Self {
            family,
            allocation_site,
            environment_shape_id,
            layout,
            locations: BTreeMap::new(),
            callable: None,
            async_activation: None,
            generator: None,
        }
    }

    fn snapshot(&self) -> CompilerIntrinsicObjectSnapshot {
        CompilerIntrinsicObjectSnapshot {
            family: self.family,
            allocation_site: self.allocation_site,
            environment_shape_id: self.environment_shape_id,
            layout: self.layout.clone(),
            locations: self.locations.clone(),
            callable: self.callable.clone(),
            async_activation: self.async_activation.clone(),
            generator: self.generator.clone(),
        }
    }
}

#[derive(Default)]
struct CompilerIntrinsicRegistry {
    objects: BTreeMap<usize, Box<CompilerIntrinsicObject>>,
    layouts: BTreeMap<(CompilerIntrinsicObjectFamily, u32), CompilerIntrinsicObjectLayout>,
}

impl CompilerIntrinsicRegistry {
    fn allocate(
        &mut self,
        family: CompilerIntrinsicObjectFamily,
        allocation_site: Option<u32>,
        environment_shape_id: Option<u32>,
    ) -> Value {
        let layout = allocation_site.and_then(|site| self.layouts.get(&(family, site)).cloned());
        let object = Box::new(CompilerIntrinsicObject::new(
            family,
            allocation_site,
            environment_shape_id,
            layout,
        ));
        let address = (&*object as *const CompilerIntrinsicObject) as usize;
        self.objects.insert(address, object);
        address as Value
    }

    fn get(&self, value: Value) -> Result<&CompilerIntrinsicObject, String> {
        let address = decode_object_address(value)?;
        self.objects
            .get(&address)
            .map(|object| &**object)
            .ok_or_else(|| format!("unknown compiler intrinsic object 0x{value:x}"))
    }

    fn get_mut(&mut self, value: Value) -> Result<&mut CompilerIntrinsicObject, String> {
        let address = decode_object_address(value)?;
        self.objects
            .get_mut(&address)
            .map(|object| &mut **object)
            .ok_or_else(|| format!("unknown compiler intrinsic object 0x{value:x}"))
    }
}

fn registry() -> &'static Mutex<CompilerIntrinsicRegistry> {
    static REGISTRY: OnceLock<Mutex<CompilerIntrinsicRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(CompilerIntrinsicRegistry::default()))
}

fn with_registry<T>(f: impl FnOnce(&mut CompilerIntrinsicRegistry) -> T) -> T {
    let mut guard = registry()
        .lock()
        .expect("compiler intrinsic registry lock should not be poisoned");
    f(&mut guard)
}

fn decode_object_address(value: Value) -> Result<usize, String> {
    if !is_heap_reference(value) {
        return Err(format!(
            "compiler intrinsic expected heap reference, got non-reference value 0x{value:x}"
        ));
    }
    usize::try_from(value)
        .map_err(|_| format!("compiler intrinsic object address 0x{value:x} does not fit usize"))
}

fn optional_heap_value(value: Value) -> Option<Value> {
    (value != 0).then_some(value)
}

fn expect_family(
    object: &CompilerIntrinsicObject,
    expected: CompilerIntrinsicObjectFamily,
    operation: &str,
) -> Result<(), String> {
    if object.family != expected {
        return Err(format!(
            "{operation} requires {:?} object, got {:?}",
            expected, object.family
        ));
    }
    Ok(())
}

fn validate_registered_object_layout(layout: &CompilerIntrinsicObjectLayout) -> Result<(), String> {
    if layout.debug_name.trim().is_empty() {
        return Err("compiler intrinsic object layouts must publish a non-empty debug name".into());
    }

    let mut previous_field_id = None;
    for field in &layout.fields {
        if let Some(previous_field_id) = previous_field_id {
            if field.field_id <= previous_field_id {
                return Err(format!(
                    "compiler intrinsic object layout {} must publish strictly increasing field IDs",
                    layout.debug_name
                ));
            }
        }
        previous_field_id = Some(field.field_id);
    }
    Ok(())
}

fn validate_location_access(
    object: &CompilerIntrinsicObject,
    location: CompilerIntrinsicLocation,
    operation: &str,
) -> Result<(), String> {
    let Some(layout) = &object.layout else {
        return Ok(());
    };
    let CompilerIntrinsicLocation::Field(field_id) = location else {
        return Ok(());
    };
    let field = layout
        .fields
        .iter()
        .find(|field| field.field_id == field_id)
        .ok_or_else(|| {
            format!(
                "{operation} accessed undeclared field#{field_id} on compiler intrinsic type {}",
                layout.debug_name
            )
        })?;
    if field.storage_kind != FieldStorageKind::TaggedValue {
        return Err(format!(
            "{operation} accessed non-tagged field `{}` on compiler intrinsic type {}; typed loads/stores are not implemented yet",
            field.name, layout.debug_name
        ));
    }
    Ok(())
}

pub fn reset_compiler_intrinsic_state() {
    with_registry(|registry| {
        registry.objects.clear();
        registry.layouts.clear();
    });
}

pub fn register_compiler_intrinsic_object_layout(
    allocation_site: u32,
    layout: CompilerIntrinsicObjectLayout,
) -> Result<(), String> {
    validate_registered_object_layout(&layout)?;
    with_registry(|registry| {
        let key = (layout.family, allocation_site);
        if let Some(existing) = registry.layouts.get(&key) {
            if existing == &layout {
                return Ok(());
            }
            return Err(format!(
                "compiler intrinsic object layout for {:?} allocation site {} was registered twice with different definitions",
                layout.family, allocation_site
            ));
        }
        registry.layouts.insert(key, layout);
        Ok(())
    })
}

pub fn compiler_intrinsic_object_layout(
    allocation_site: u32,
    family: CompilerIntrinsicObjectFamily,
) -> Option<CompilerIntrinsicObjectLayout> {
    with_registry(|registry| registry.layouts.get(&(family, allocation_site)).cloned())
}

pub fn snapshot_compiler_intrinsic_object(value: Value) -> Option<CompilerIntrinsicObjectSnapshot> {
    with_registry(|registry| {
        registry
            .get(value)
            .ok()
            .map(CompilerIntrinsicObject::snapshot)
    })
}

pub fn store_compiler_intrinsic_field(
    object: Value,
    field_id: u32,
    value: Value,
) -> Result<Value, String> {
    with_registry(|registry| {
        let object_ref = registry.get_mut(object)?;
        if let Some(layout) = object_ref.layout.as_ref() {
            if !layout.fields.iter().any(|field| field.field_id == field_id) {
                return Err(format!(
                    "compiler intrinsic store_field accessed undeclared field#{field_id} on {}",
                    layout.debug_name
                ));
            }
        }
        object_ref
            .locations
            .insert(CompilerIntrinsicLocation::Field(field_id), value);
        Ok(value)
    })
}

pub fn compiler_intrinsic_entry_address(entrypoint: CompilerIntrinsicEntrypoint) -> usize {
    match entrypoint {
        CompilerIntrinsicEntrypoint::MaterializeEnvironment => lir_materialize_environment as usize,
        CompilerIntrinsicEntrypoint::LoadLocation => lir_load_location as usize,
        CompilerIntrinsicEntrypoint::StoreLocation => lir_store_location as usize,
        CompilerIntrinsicEntrypoint::WriteBarrier => lir_write_barrier as usize,
        CompilerIntrinsicEntrypoint::Allocate => lir_allocate as usize,
        CompilerIntrinsicEntrypoint::InitializeAsyncActivation => {
            lir_initialize_async_activation as usize
        }
        CompilerIntrinsicEntrypoint::InitializeGeneratorObject => {
            lir_initialize_generator_object as usize
        }
        CompilerIntrinsicEntrypoint::Await => lir_await as usize,
        CompilerIntrinsicEntrypoint::Yield => lir_yield as usize,
        CompilerIntrinsicEntrypoint::Throw => lir_throw as usize,
    }
}

pub fn initialize_ordinary_closure_object(
    closure: Value,
    metadata_id: u32,
    environment: Value,
    realm: Value,
    home_object: Value,
) -> Value {
    with_registry(|registry| {
        let object = registry
            .get_mut(closure)
            .unwrap_or_else(|error| panic!("{error}"));
        expect_family(
            object,
            CompilerIntrinsicObjectFamily::Callable,
            "ordinary closure initialization",
        )
        .unwrap_or_else(|error| panic!("{error}"));
        object.callable = Some(CompilerIntrinsicCallableState {
            metadata_id,
            environment: optional_heap_value(environment),
            realm,
            home_object: optional_heap_value(home_object),
        });
        closure
    })
}

pub extern "C" fn lir_materialize_environment(shape_id: u32) -> Value {
    with_registry(|registry| {
        registry.allocate(
            CompilerIntrinsicObjectFamily::Environment,
            None,
            Some(shape_id),
        )
    })
}

pub extern "C" fn lir_load_location(base: Value, location_kind: u32, index: u32) -> Value {
    with_registry(|registry| {
        let object = registry.get(base).unwrap_or_else(|error| panic!("{error}"));
        let location = CompilerIntrinsicLocation::from_encoded(location_kind, index)
            .unwrap_or_else(|error| panic!("{error}"));
        validate_location_access(object, location, "compiler intrinsic load_location")
            .unwrap_or_else(|error| panic!("{error}"));
        object
            .locations
            .get(&location)
            .copied()
            .unwrap_or(UNDEFINED_VALUE)
    })
}

pub extern "C" fn lir_store_location(
    base: Value,
    location_kind: u32,
    index: u32,
    value: Value,
) -> Value {
    with_registry(|registry| {
        let location = CompilerIntrinsicLocation::from_encoded(location_kind, index)
            .unwrap_or_else(|error| panic!("{error}"));
        {
            let object = registry.get(base).unwrap_or_else(|error| panic!("{error}"));
            validate_location_access(object, location, "compiler intrinsic store_location")
                .unwrap_or_else(|error| panic!("{error}"));
        }
        let object = registry
            .get_mut(base)
            .unwrap_or_else(|error| panic!("{error}"));
        object.locations.insert(location, value);
        value
    })
}

pub extern "C" fn lir_write_barrier(
    base: Value,
    location_kind: u32,
    index: u32,
    value: Value,
    placement_code: u32,
    edge_kind_code: u32,
) -> Value {
    with_registry(|registry| {
        let location = CompilerIntrinsicLocation::from_encoded(location_kind, index)
            .unwrap_or_else(|error| panic!("{error}"));
        if placement_code > 1 {
            panic!("unknown compiler intrinsic barrier placement {placement_code}");
        }
        if edge_kind_code > 3 {
            panic!("unknown compiler intrinsic heap edge kind {edge_kind_code}");
        }
        let object = registry.get(base).unwrap_or_else(|error| panic!("{error}"));
        validate_location_access(object, location, "compiler intrinsic write_barrier")
            .unwrap_or_else(|error| panic!("{error}"));

        // Registry-backed compiler intrinsic objects do not expose raw heap slots, so the
        // source-runtime path has no concrete write-barrier action beyond validating the access.
        value
    })
}

pub extern "C" fn lir_allocate(site: u32, family_code: u32) -> Value {
    with_registry(|registry| {
        let family = CompilerIntrinsicObjectFamily::from_allocation_family_code(family_code)
            .unwrap_or_else(|| {
                panic!("unknown compiler intrinsic allocation family {family_code}")
            });
        registry.allocate(family, Some(site), None)
    })
}

pub extern "C" fn lir_initialize_async_activation(
    activation: Value,
    metadata_id: u32,
    environment: Value,
    result_promise: Value,
    realm: Value,
    receiver: Value,
    initial_resume_point: u32,
) -> Value {
    with_registry(|registry| {
        let object = registry
            .get_mut(activation)
            .unwrap_or_else(|error| panic!("{error}"));
        expect_family(
            object,
            CompilerIntrinsicObjectFamily::AsyncActivation,
            "async activation initialization",
        )
        .unwrap_or_else(|error| panic!("{error}"));
        object.async_activation = Some(CompilerIntrinsicAsyncActivationState {
            metadata_id,
            environment: optional_heap_value(environment),
            result_promise,
            realm,
            receiver,
            initial_resume_point,
            awaited: None,
            await_resume_point: None,
        });
        activation
    })
}

pub extern "C" fn lir_initialize_generator_object(
    generator: Value,
    metadata_id: u32,
    environment: Value,
    realm: Value,
    receiver: Value,
    initial_resume_point: u32,
) -> Value {
    with_registry(|registry| {
        let object = registry
            .get_mut(generator)
            .unwrap_or_else(|error| panic!("{error}"));
        expect_family(
            object,
            CompilerIntrinsicObjectFamily::GeneratorObject,
            "generator object initialization",
        )
        .unwrap_or_else(|error| panic!("{error}"));
        object.generator = Some(CompilerIntrinsicGeneratorState {
            metadata_id,
            environment: optional_heap_value(environment),
            realm,
            receiver,
            initial_resume_point,
            yielded: None,
            yield_resume_point: None,
        });
        generator
    })
}

pub extern "C" fn lir_await(activation: Value, awaited: Value, resume_point: u32) -> Value {
    with_registry(|registry| {
        let object = registry
            .get_mut(activation)
            .unwrap_or_else(|error| panic!("{error}"));
        let state = object.async_activation.as_mut().unwrap_or_else(|| {
            panic!("await requires initialized async activation object 0x{activation:x}")
        });
        state.awaited = Some(awaited);
        state.await_resume_point = Some(resume_point);
        awaited
    })
}

pub extern "C" fn lir_yield(generator: Value, value: Value, resume_point: u32) -> Value {
    with_registry(|registry| {
        let object = registry
            .get_mut(generator)
            .unwrap_or_else(|error| panic!("{error}"));
        let state = object.generator.as_mut().unwrap_or_else(|| {
            panic!("yield requires initialized generator object 0x{generator:x}")
        });
        state.yielded = Some(value);
        state.yield_resume_point = Some(resume_point);
        value
    })
}

pub extern "C" fn lir_throw(value: Value) -> Value {
    panic!("ts4.lir.throw raised value 0x{value:x}");
}

fn increment_version_token_locations(
    base: Value,
    matcher: impl Fn(&CompilerIntrinsicLocation) -> bool,
) {
    with_registry(|registry| {
        let Ok(object) = registry.get_mut(base) else {
            return;
        };
        for (location, value) in &mut object.locations {
            if matcher(location) {
                *value = value.wrapping_add(1);
            }
        }
    });
}

pub fn increment_compiler_intrinsic_prototype_versions(base: Value) {
    increment_version_token_locations(base, |location| {
        matches!(
            location,
            CompilerIntrinsicLocation::PrototypeVersionToken(_)
        )
    });
}

pub fn increment_compiler_intrinsic_descriptor_versions(base: Value) {
    increment_version_token_locations(base, |location| {
        matches!(
            location,
            CompilerIntrinsicLocation::DescriptorVersionToken(_)
        )
    });
}

#[cfg(test)]
mod tests {
    use super::{
        CompilerIntrinsicLocation, CompilerIntrinsicObjectFamily, CompilerIntrinsicObjectFieldLayout,
        CompilerIntrinsicObjectLayout, UNDEFINED_VALUE, compiler_intrinsic_object_layout,
        lir_allocate, lir_load_location, lir_store_location,
        register_compiler_intrinsic_object_layout, reset_compiler_intrinsic_state,
        snapshot_compiler_intrinsic_object,
    };
    use crate::runtime::gc::tracing_descriptor::FieldStorageKind;

    #[test]
    fn compiler_intrinsic_locations_round_trip_slot_version_tokens() {
        reset_compiler_intrinsic_state();
        let object = lir_allocate(1, 0);

        assert_eq!(lir_load_location(object, 2, 17), UNDEFINED_VALUE);
        assert_eq!(lir_load_location(object, 3, 23), UNDEFINED_VALUE);

        lir_store_location(object, 2, 17, 5);
        lir_store_location(object, 3, 23, 9);

        assert_eq!(lir_load_location(object, 2, 17), 5);
        assert_eq!(lir_load_location(object, 3, 23), 9);

        let snapshot = snapshot_compiler_intrinsic_object(object)
            .expect("allocated intrinsic object should remain queryable");
        assert_eq!(
            snapshot
                .locations
                .get(&CompilerIntrinsicLocation::PrototypeVersionToken(17)),
            Some(&5)
        );
        assert_eq!(
            snapshot
                .locations
                .get(&CompilerIntrinsicLocation::DescriptorVersionToken(23)),
            Some(&9)
        );
    }

        #[test]
        fn compiler_intrinsic_object_layouts_attach_to_allocations_and_gate_field_access() {
            reset_compiler_intrinsic_state();
            register_compiler_intrinsic_object_layout(
                7,
                CompilerIntrinsicObjectLayout {
                    family: CompilerIntrinsicObjectFamily::Object,
                    debug_name: "Box".to_string(),
                    fields: vec![CompilerIntrinsicObjectFieldLayout::tagged_value(0, "value")],
                },
            )
            .expect("compiler intrinsic object layout registration should succeed");

            let object = lir_allocate(7, 0);
            let snapshot = snapshot_compiler_intrinsic_object(object)
                .expect("allocated intrinsic object should remain queryable");
            assert_eq!(
                snapshot
                    .layout
                    .as_ref()
                    .expect("registered layout should attach to allocated object")
                    .debug_name,
                "Box"
            );
            assert_eq!(
                compiler_intrinsic_object_layout(7, CompilerIntrinsicObjectFamily::Object)
                    .expect("registered layout should remain queryable")
                    .fields,
                vec![CompilerIntrinsicObjectFieldLayout {
                    field_id: 0,
                    name: "value".to_string(),
                    storage_kind: FieldStorageKind::TaggedValue,
                }]
            );

            lir_store_location(object, 0, 0, 41);
            assert_eq!(lir_load_location(object, 0, 0), 41);

        let invalid = super::with_registry(|registry| {
            let object = registry
                .get(object)
                .expect("allocated intrinsic object should stay registered");
            super::validate_location_access(
                object,
                CompilerIntrinsicLocation::Field(1),
                "compiler intrinsic store_location",
            )
            });
        assert!(
            invalid
                .expect_err("undeclared field access should be rejected")
                .contains("undeclared field#1")
        );
        }
}
