use super::compiler_intrinsics::initialize_ordinary_closure_object;
use super::gc::handle_scope::Value;

pub extern "C" fn initialize_ordinary_closure(
    closure: Value,
    metadata_id: u32,
    environment: Value,
    realm: Value,
    home_object: Value,
) -> Value {
    initialize_ordinary_closure_object(closure, metadata_id, environment, realm, home_object)
}
