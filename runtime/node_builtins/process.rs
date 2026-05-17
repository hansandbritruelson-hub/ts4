use super::{NodeBuiltinDynamicValue, NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinValueDescriptor};

const EXPORTS: [NodeBuiltinExportDescriptor; 8] = [
    NodeBuiltinExportDescriptor { export_name: "env", value: NodeBuiltinValueDescriptor::Dynamic(NodeBuiltinDynamicValue::ProcessEnv) },
    NodeBuiltinExportDescriptor { export_name: "argv", value: NodeBuiltinValueDescriptor::Dynamic(NodeBuiltinDynamicValue::ProcessArgv) },
    NodeBuiltinExportDescriptor { export_name: "platform", value: NodeBuiltinValueDescriptor::Dynamic(NodeBuiltinDynamicValue::ProcessPlatform) },
    NodeBuiltinExportDescriptor { export_name: "arch", value: NodeBuiltinValueDescriptor::Dynamic(NodeBuiltinDynamicValue::ProcessArch) },
    NodeBuiltinExportDescriptor { export_name: "pid", value: NodeBuiltinValueDescriptor::Dynamic(NodeBuiltinDynamicValue::ProcessPid) },
    NodeBuiltinExportDescriptor { export_name: "version", value: NodeBuiltinValueDescriptor::Dynamic(NodeBuiltinDynamicValue::ProcessVersion) },
    NodeBuiltinExportDescriptor { export_name: "cwd", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::ProcessCwd) },
    NodeBuiltinExportDescriptor { export_name: "chdir", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::ProcessChdir) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "process",
    exports: &EXPORTS,
};