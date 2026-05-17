use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 4] = [
    NodeBuiltinExportDescriptor { export_name: "gzipSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::ZlibGzipSync) },
    NodeBuiltinExportDescriptor { export_name: "gunzipSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::ZlibGunzipSync) },
    NodeBuiltinExportDescriptor { export_name: "deflateSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::ZlibDeflateSync) },
    NodeBuiltinExportDescriptor { export_name: "inflateSync", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::ZlibInflateSync) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "zlib",
    exports: &EXPORTS,
};