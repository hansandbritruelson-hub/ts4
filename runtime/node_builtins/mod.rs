mod assert;
mod crypto;
mod fs;
mod fs_promises;
mod http;
mod https;
mod native_packages;
mod os;
mod path;
mod process;
mod querystring;
mod resolver;
mod url;
mod util;
mod zlib;

pub use native_packages::{
    NativePackageModuleDescriptor, NativePackageModuleKind, native_package_descriptor,
};
pub use resolver::{ResolvedNodeModule, ResolvedNodeModuleKind, resolve_node_module_specifier};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceModuleBinding {
    Default,
    Namespace,
    Named(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeBuiltinObjectPropertyDescriptor {
    pub name: &'static str,
    pub value: NodeBuiltinValueDescriptor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeBuiltinDynamicValue {
    ProcessEnv,
    ProcessArgv,
    ProcessPlatform,
    ProcessArch,
    ProcessPid,
    ProcessVersion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeBuiltinValueDescriptor {
    Function(NodeBuiltinFunction),
    Module(&'static str),
    String(&'static str),
    StringArray(&'static [&'static str]),
    Number(u64),
    Bool(bool),
    Object(&'static [NodeBuiltinObjectPropertyDescriptor]),
    Dynamic(NodeBuiltinDynamicValue),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeBuiltinExportDescriptor {
    pub export_name: &'static str,
    pub value: NodeBuiltinValueDescriptor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeBuiltinModuleDescriptor {
    pub canonical_specifier: &'static str,
    pub exports: &'static [NodeBuiltinExportDescriptor],
}

impl NodeBuiltinModuleDescriptor {
    pub fn named_export(self, export_name: &str) -> Option<NodeBuiltinExportDescriptor> {
        self.exports
            .iter()
            .copied()
            .find(|export| export.export_name == export_name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeBuiltinFunction {
    FsReadFile,
    FsReadFileSync,
    FsWriteFileSync,
    FsExistsSync,
    FsMkdirSync,
    FsReaddirSync,
    FsUnlinkSync,
    FsRmSync,
    FsPromisesReadFile,
    OsPlatform,
    OsArch,
    OsTmpdir,
    OsHomedir,
    OsType,
    OsRelease,
    OsHostname,
    OsEndianness,
    HttpGet,
    HttpRequest,
    HttpValidateHeaderName,
    HttpValidateHeaderValue,
    PathBasename,
    PathDirname,
    PathExtname,
    PathJoin,
    PathResolve,
    PathNormalize,
    PathIsAbsolute,
    PathRelative,
    QuerystringParse,
    QuerystringStringify,
    QuerystringEscape,
    QuerystringUnescape,
    UrlDomainToAscii,
    UrlDomainToUnicode,
    UrlFileUrlToPath,
    UrlPathToFileUrl,
    UtilInspect,
    AssertOk,
    AssertEqual,
    AssertNotEqual,
    AssertStrictEqual,
    AssertNotStrictEqual,
    AssertFail,
    ProcessCwd,
    ProcessChdir,
    CryptoRandomUuid,
    CryptoMd5,
    CryptoSha1,
    CryptoSha256,
    CryptoSha512,
    ZlibGzipSync,
    ZlibGunzipSync,
    ZlibDeflateSync,
    ZlibInflateSync,
    DotenvConfig,
    DotenvParse,
    RequireResolve,
}

const SUPPORTED_NODE_BUILTIN_MODULE_SPECIFIERS: [&str; 13] = [
    "assert",
    "crypto",
    "fs",
    "fs/promises",
    "http",
    "https",
    "os",
    "path",
    "process",
    "querystring",
    "url",
    "util",
    "zlib",
];

pub fn supported_node_builtin_module_specifiers() -> &'static [&'static str] {
    &SUPPORTED_NODE_BUILTIN_MODULE_SPECIFIERS
}

pub fn node_builtin_module_descriptor(specifier: &str) -> Option<NodeBuiltinModuleDescriptor> {
    match specifier.strip_prefix("node:").unwrap_or(specifier) {
        "assert" => Some(assert::MODULE),
        "crypto" => Some(crypto::MODULE),
        "fs" => Some(fs::MODULE),
        "fs/promises" => Some(fs_promises::MODULE),
        "http" => Some(http::MODULE),
        "https" => Some(https::MODULE),
        "os" => Some(os::MODULE),
        "path" => Some(path::MODULE),
        "process" => Some(process::MODULE),
        "querystring" => Some(querystring::MODULE),
        "url" => Some(url::MODULE),
        "util" => Some(util::MODULE),
        "zlib" => Some(zlib::MODULE),
        _ => None,
    }
}

pub fn node_builtin_module_named_export(
    specifier: &str,
    export_name: &str,
) -> Option<NodeBuiltinExportDescriptor> {
    node_builtin_module_descriptor(specifier)?.named_export(export_name)
}