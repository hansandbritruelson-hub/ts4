use serde::Deserialize;
use serde_json::Value as JsonValue;
use std::fs;
use std::path::{Path, PathBuf};

use super::{NativePackageModuleDescriptor, NodeBuiltinModuleDescriptor, native_package_descriptor, node_builtin_module_descriptor};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedNodeModuleKind {
    Builtin(NodeBuiltinModuleDescriptor),
    NativePackage(NativePackageModuleDescriptor),
    JsonFile,
    ScriptFile,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedNodeModule {
    pub requested_specifier: String,
    pub cache_key: String,
    pub resolved_path: Option<PathBuf>,
    pub kind: ResolvedNodeModuleKind,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct NodePackageJson {
    main: Option<String>,
    exports: Option<JsonValue>,
}

pub fn resolve_node_module_specifier(
    specifier: &str,
    referrer: &Path,
) -> Result<ResolvedNodeModule, String> {
    if let Some(descriptor) = node_builtin_module_descriptor(specifier) {
        return Ok(ResolvedNodeModule {
            requested_specifier: specifier.to_string(),
            cache_key: format!("builtin:{}", descriptor.canonical_specifier),
            resolved_path: None,
            kind: ResolvedNodeModuleKind::Builtin(descriptor),
        });
    }

    let referrer_dir = if referrer.is_dir() {
        referrer.to_path_buf()
    } else {
        referrer
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    };

    if is_path_like(specifier) {
        let candidate = if Path::new(specifier).is_absolute() {
            PathBuf::from(specifier)
        } else {
            referrer_dir.join(specifier)
        };
        let resolved = resolve_path_like(candidate).ok_or_else(|| {
            format!(
                "failed to resolve relative or absolute module specifier {:?} from {}",
                specifier,
                referrer.display()
            )
        })?;
        return resolved_module_from_path(specifier, resolved);
    }

    let (package_name, package_subpath) = split_package_specifier(specifier)?;
    let package_root = find_package_root(&referrer_dir, &package_name).ok_or_else(|| {
        format!(
            "failed to resolve package {:?} from {} via node_modules",
            package_name,
            referrer.display()
        )
    })?;

    if let Some(descriptor) = native_package_descriptor(specifier) {
        return Ok(ResolvedNodeModule {
            requested_specifier: specifier.to_string(),
            cache_key: format!("native-package:{}", descriptor.specifier),
            resolved_path: Some(package_root),
            kind: ResolvedNodeModuleKind::NativePackage(descriptor),
        });
    }

    let resolved = resolve_package_entry(&package_root, package_subpath.as_deref())
        .ok_or_else(|| {
            format!(
                "failed to resolve package entry for {:?} from {}",
                specifier,
                referrer.display()
            )
        })?;
    resolved_module_from_path(specifier, resolved)
}

fn resolved_module_from_path(
    specifier: &str,
    resolved: PathBuf,
) -> Result<ResolvedNodeModule, String> {
    let cache_key = format!("file:{}", resolved.display());
    let extension = resolved
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let kind = match extension {
        "json" => ResolvedNodeModuleKind::JsonFile,
        "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" | "tsx" | "jsx" => {
            ResolvedNodeModuleKind::ScriptFile
        }
        _ => {
            return Err(format!(
                "module specifier {:?} resolved to unsupported file {}",
                specifier,
                resolved.display()
            ))
        }
    };
    Ok(ResolvedNodeModule {
        requested_specifier: specifier.to_string(),
        cache_key,
        resolved_path: Some(resolved),
        kind,
    })
}

fn is_path_like(specifier: &str) -> bool {
    specifier.starts_with("./")
        || specifier.starts_with("../")
        || specifier.starts_with('/')
        || specifier == "."
        || specifier == ".."
}

fn split_package_specifier(specifier: &str) -> Result<(String, Option<String>), String> {
    if specifier.is_empty() {
        return Err("empty package specifier is invalid".to_string());
    }
    if let Some(rest) = specifier.strip_prefix('@') {
        let mut segments = rest.split('/');
        let Some(scope) = segments.next() else {
            return Err(format!("invalid scoped package specifier {:?}", specifier));
        };
        let Some(name) = segments.next() else {
            return Err(format!("invalid scoped package specifier {:?}", specifier));
        };
        let package_name = format!("@{scope}/{name}");
        let remainder = segments.collect::<Vec<_>>().join("/");
        return Ok((package_name, (!remainder.is_empty()).then_some(remainder)));
    }
    let mut segments = specifier.split('/');
    let package_name = segments
        .next()
        .ok_or_else(|| format!("invalid package specifier {:?}", specifier))?
        .to_string();
    let remainder = segments.collect::<Vec<_>>().join("/");
    Ok((package_name, (!remainder.is_empty()).then_some(remainder)))
}

fn find_package_root(start: &Path, package_name: &str) -> Option<PathBuf> {
    let mut current = Some(start);
    while let Some(directory) = current {
        let candidate = directory.join("node_modules").join(package_name);
        if candidate.is_dir() {
            return Some(candidate);
        }
        current = directory.parent();
    }
    None
}

fn resolve_package_entry(package_root: &Path, subpath: Option<&str>) -> Option<PathBuf> {
    if let Some(subpath) = subpath {
        let direct = package_root.join(subpath);
        return resolve_path_like(direct);
    }

    let package_json_path = package_root.join("package.json");
    if package_json_path.is_file()
        && let Ok(package_json_text) = fs::read_to_string(&package_json_path)
        && let Ok(package_json) = serde_json::from_str::<NodePackageJson>(&package_json_text)
    {
        if let Some(entry) = resolve_exports(package_json.exports.as_ref(), ".") {
            if let Some(resolved) = resolve_path_like(package_root.join(entry)) {
                return Some(resolved);
            }
        }
        if let Some(main) = package_json.main
            && let Some(resolved) = resolve_path_like(package_root.join(main))
        {
            return Some(resolved);
        }
    }

    resolve_index_file(package_root)
}

fn resolve_exports(exports: Option<&JsonValue>, key: &str) -> Option<String> {
    let exports = exports?;
    match exports {
        JsonValue::String(path) if key == "." => Some(path.clone()),
        JsonValue::Object(map) => resolve_exports_entry(map.get(key)?),
        _ => None,
    }
}

fn resolve_exports_entry(entry: &JsonValue) -> Option<String> {
    match entry {
        JsonValue::String(path) => Some(path.clone()),
        JsonValue::Object(map) => map
            .get("require")
            .or_else(|| map.get("default"))
            .and_then(resolve_exports_entry),
        _ => None,
    }
}

fn resolve_path_like(candidate: PathBuf) -> Option<PathBuf> {
    if candidate.is_file() {
        return Some(candidate);
    }

    for extension in ["ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "mts", "cts"] {
        let with_extension = candidate.with_extension(extension);
        if with_extension.is_file() {
            return Some(with_extension);
        }
    }

    if candidate.is_dir() {
        let package_json_path = candidate.join("package.json");
        if package_json_path.is_file()
            && let Ok(package_json_text) = fs::read_to_string(&package_json_path)
            && let Ok(package_json) = serde_json::from_str::<NodePackageJson>(&package_json_text)
        {
            if let Some(entry) = resolve_exports(package_json.exports.as_ref(), ".") {
                if let Some(resolved) = resolve_path_like(candidate.join(entry)) {
                    return Some(resolved);
                }
            }
            if let Some(main) = package_json.main
                && let Some(resolved) = resolve_path_like(candidate.join(main))
            {
                return Some(resolved);
            }
        }
        return resolve_index_file(&candidate);
    }

    None
}

fn resolve_index_file(directory: &Path) -> Option<PathBuf> {
    for extension in ["ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "mts", "cts"] {
        let candidate = directory.join(format!("index.{extension}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}