use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 1] = [NodeBuiltinExportDescriptor {
    export_name: "inspect",
    value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::UtilInspect),
}];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "util",
    exports: &EXPORTS,
};