use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 1] = [NodeBuiltinExportDescriptor {
    export_name: "readFile",
    value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsPromisesReadFile),
}];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "fs/promises",
    exports: &EXPORTS,
};