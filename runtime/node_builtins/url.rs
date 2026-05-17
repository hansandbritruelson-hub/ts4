use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 4] = [
    NodeBuiltinExportDescriptor { export_name: "domainToASCII", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::UrlDomainToAscii) },
    NodeBuiltinExportDescriptor { export_name: "domainToUnicode", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::UrlDomainToUnicode) },
    NodeBuiltinExportDescriptor { export_name: "fileURLToPath", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::UrlFileUrlToPath) },
    NodeBuiltinExportDescriptor { export_name: "pathToFileURL", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::UrlPathToFileUrl) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "url",
    exports: &EXPORTS,
};