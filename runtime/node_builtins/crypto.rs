use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const HASHES: [&str; 4] = ["md5", "sha1", "sha256", "sha512"];

const EXPORTS: [NodeBuiltinExportDescriptor; 6] = [
    NodeBuiltinExportDescriptor { export_name: "randomUUID", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::CryptoRandomUuid) },
    NodeBuiltinExportDescriptor { export_name: "md5", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::CryptoMd5) },
    NodeBuiltinExportDescriptor { export_name: "sha1", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::CryptoSha1) },
    NodeBuiltinExportDescriptor { export_name: "sha256", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::CryptoSha256) },
    NodeBuiltinExportDescriptor { export_name: "sha512", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::CryptoSha512) },
    NodeBuiltinExportDescriptor { export_name: "getHashes", value: NodeBuiltinValueDescriptor::StringArray(&HASHES) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "crypto",
    exports: &EXPORTS,
};