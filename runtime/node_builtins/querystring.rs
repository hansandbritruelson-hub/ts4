use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 4] = [
    NodeBuiltinExportDescriptor { export_name: "parse", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::QuerystringParse) },
    NodeBuiltinExportDescriptor { export_name: "stringify", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::QuerystringStringify) },
    NodeBuiltinExportDescriptor { export_name: "escape", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::QuerystringEscape) },
    NodeBuiltinExportDescriptor { export_name: "unescape", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::QuerystringUnescape) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "querystring",
    exports: &EXPORTS,
};