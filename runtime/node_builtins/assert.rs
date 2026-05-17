use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 6] = [
    NodeBuiltinExportDescriptor { export_name: "ok", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::AssertOk) },
    NodeBuiltinExportDescriptor { export_name: "equal", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::AssertEqual) },
    NodeBuiltinExportDescriptor { export_name: "notEqual", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::AssertNotEqual) },
    NodeBuiltinExportDescriptor { export_name: "strictEqual", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::AssertStrictEqual) },
    NodeBuiltinExportDescriptor { export_name: "notStrictEqual", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::AssertNotStrictEqual) },
    NodeBuiltinExportDescriptor { export_name: "fail", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::AssertFail) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "assert",
    exports: &EXPORTS,
};