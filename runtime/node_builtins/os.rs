use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 8] = [
    NodeBuiltinExportDescriptor { export_name: "platform", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsPlatform) },
    NodeBuiltinExportDescriptor { export_name: "arch", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsArch) },
    NodeBuiltinExportDescriptor { export_name: "tmpdir", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsTmpdir) },
    NodeBuiltinExportDescriptor { export_name: "homedir", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsHomedir) },
    NodeBuiltinExportDescriptor { export_name: "type", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsType) },
    NodeBuiltinExportDescriptor { export_name: "release", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsRelease) },
    NodeBuiltinExportDescriptor { export_name: "hostname", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsHostname) },
    NodeBuiltinExportDescriptor { export_name: "endianness", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::OsEndianness) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "os",
    exports: &EXPORTS,
};