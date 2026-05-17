use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 9] = [
    NodeBuiltinExportDescriptor { export_name: "readFile", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsReadFile) },
    NodeBuiltinExportDescriptor { export_name: "readFileSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsReadFileSync) },
    NodeBuiltinExportDescriptor { export_name: "writeFileSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsWriteFileSync) },
    NodeBuiltinExportDescriptor { export_name: "existsSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsExistsSync) },
    NodeBuiltinExportDescriptor { export_name: "mkdirSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsMkdirSync) },
    NodeBuiltinExportDescriptor { export_name: "readdirSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsReaddirSync) },
    NodeBuiltinExportDescriptor { export_name: "unlinkSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsUnlinkSync) },
    NodeBuiltinExportDescriptor { export_name: "rmSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::FsRmSync) },
    NodeBuiltinExportDescriptor { export_name: "promises", value: NodeBuiltinValueDescriptor::Module("fs/promises") },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "fs",
    exports: &EXPORTS,
};