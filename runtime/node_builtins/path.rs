use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

#[cfg(windows)]
const PATH_DELIMITER: &str = ";";
#[cfg(not(windows))]
const PATH_DELIMITER: &str = ":";

#[cfg(windows)]
const PATH_SEPARATOR: &str = "\\";
#[cfg(not(windows))]
const PATH_SEPARATOR: &str = "/";

const EXPORTS: [NodeBuiltinExportDescriptor; 10] = [
    NodeBuiltinExportDescriptor { export_name: "basename", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathBasename) },
    NodeBuiltinExportDescriptor { export_name: "dirname", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathDirname) },
    NodeBuiltinExportDescriptor { export_name: "extname", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathExtname) },
    NodeBuiltinExportDescriptor { export_name: "join", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathJoin) },
    NodeBuiltinExportDescriptor { export_name: "resolve", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathResolve) },
    NodeBuiltinExportDescriptor { export_name: "normalize", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathNormalize) },
    NodeBuiltinExportDescriptor { export_name: "isAbsolute", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathIsAbsolute) },
    NodeBuiltinExportDescriptor { export_name: "relative", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::PathRelative) },
    NodeBuiltinExportDescriptor { export_name: "delimiter", value: NodeBuiltinValueDescriptor::String(PATH_DELIMITER) },
    NodeBuiltinExportDescriptor { export_name: "sep", value: NodeBuiltinValueDescriptor::String(PATH_SEPARATOR) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "path",
    exports: &EXPORTS,
};