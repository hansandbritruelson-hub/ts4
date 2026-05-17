use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};
use super::http::{METHODS, STATUS_CODES};

const EXPORTS: [NodeBuiltinExportDescriptor; 7] = [
    NodeBuiltinExportDescriptor { export_name: "METHODS", value: NodeBuiltinValueDescriptor::StringArray(&METHODS) },
    NodeBuiltinExportDescriptor { export_name: "STATUS_CODES", value: NodeBuiltinValueDescriptor::Object(&STATUS_CODES) },
    NodeBuiltinExportDescriptor { export_name: "defaultPort", value: NodeBuiltinValueDescriptor::Number(443) },
    NodeBuiltinExportDescriptor { export_name: "get", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpGet) },
    NodeBuiltinExportDescriptor { export_name: "request", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpRequest) },
    NodeBuiltinExportDescriptor { export_name: "validateHeaderName", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpValidateHeaderName) },
    NodeBuiltinExportDescriptor { export_name: "validateHeaderValue", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpValidateHeaderValue) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "https",
    exports: &EXPORTS,
};