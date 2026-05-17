use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinValueDescriptor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativePackageModuleKind {
    Dotenv,
    DotenvConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativePackageModuleDescriptor {
    pub specifier: &'static str,
    pub kind: NativePackageModuleKind,
    pub exports: &'static [NodeBuiltinExportDescriptor],
    pub run_side_effects_on_load: bool,
}

const DOTENV_EXPORTS: [NodeBuiltinExportDescriptor; 2] = [
    NodeBuiltinExportDescriptor { export_name: "config", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::DotenvConfig) },
    NodeBuiltinExportDescriptor { export_name: "parse", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::DotenvParse) },
];

const DOTENV_CONFIG_EXPORTS: [NodeBuiltinExportDescriptor; 0] = [];

pub const DOTENV_MODULE: NativePackageModuleDescriptor = NativePackageModuleDescriptor {
    specifier: "dotenv",
    kind: NativePackageModuleKind::Dotenv,
    exports: &DOTENV_EXPORTS,
    run_side_effects_on_load: false,
};

pub const DOTENV_CONFIG_MODULE: NativePackageModuleDescriptor = NativePackageModuleDescriptor {
    specifier: "dotenv/config",
    kind: NativePackageModuleKind::DotenvConfig,
    exports: &DOTENV_CONFIG_EXPORTS,
    run_side_effects_on_load: true,
};

pub fn native_package_descriptor(specifier: &str) -> Option<NativePackageModuleDescriptor> {
    match specifier {
        "dotenv" => Some(DOTENV_MODULE),
        "dotenv/config" => Some(DOTENV_CONFIG_MODULE),
        _ => None,
    }
}