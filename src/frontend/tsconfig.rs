use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TsConfigDiagnosticSeverity {
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TsConfigDiagnostic {
    pub severity: TsConfigDiagnosticSeverity,
    pub config_path: PathBuf,
    pub key_path: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TsConfigJsxMode {
    #[serde(rename = "preserve")]
    Preserve,
    #[serde(rename = "react")]
    React,
    #[serde(rename = "react-jsx")]
    ReactJsx,
    #[serde(rename = "react-jsxdev")]
    ReactJsxDev,
    #[serde(rename = "react-native")]
    ReactNative,
}

impl TsConfigJsxMode {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "preserve" => Some(Self::Preserve),
            "react" => Some(Self::React),
            "react-jsx" => Some(Self::ReactJsx),
            "react-jsxdev" => Some(Self::ReactJsxDev),
            "react-native" => Some(Self::ReactNative),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preserve => "preserve",
            Self::React => "react",
            Self::ReactJsx => "react-jsx",
            Self::ReactJsxDev => "react-jsxdev",
            Self::ReactNative => "react-native",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TsConfigModuleResolution {
    #[serde(rename = "classic")]
    Classic,
    #[serde(rename = "node10")]
    Node10,
    #[serde(rename = "node16")]
    Node16,
    #[serde(rename = "nodenext")]
    NodeNext,
    #[serde(rename = "bundler")]
    Bundler,
}

impl TsConfigModuleResolution {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "classic" => Some(Self::Classic),
            "node" | "node10" => Some(Self::Node10),
            "node16" => Some(Self::Node16),
            "nodenext" => Some(Self::NodeNext),
            "bundler" => Some(Self::Bundler),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Node10 => "node10",
            Self::Node16 => "node16",
            Self::NodeNext => "nodenext",
            Self::Bundler => "bundler",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TsConfigModuleDetection {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(rename = "force")]
    Force,
}

impl TsConfigModuleDetection {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "legacy" => Some(Self::Legacy),
            "force" => Some(Self::Force),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Legacy => "legacy",
            Self::Force => "force",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TsCompilerOptions {
    pub allow_js: Option<bool>,
    pub check_js: Option<bool>,
    pub jsx: Option<TsConfigJsxMode>,
    pub base_url: Option<PathBuf>,
    pub paths: BTreeMap<String, Vec<String>>,
    pub types: Option<Vec<String>>,
    pub type_roots: Option<Vec<PathBuf>>,
    pub lib: Option<Vec<String>>,
    pub strict_options: BTreeMap<String, bool>,
    pub module_resolution: Option<TsConfigModuleResolution>,
    pub module_detection: Option<TsConfigModuleDetection>,
    pub resolve_package_json_exports: Option<bool>,
    pub resolve_package_json_imports: Option<bool>,
    pub custom_conditions: Option<Vec<String>>,
    pub module_hint: Option<String>,
}

impl TsCompilerOptions {
    pub fn is_empty(&self) -> bool {
        self.allow_js.is_none()
            && self.check_js.is_none()
            && self.jsx.is_none()
            && self.base_url.is_none()
            && self.paths.is_empty()
            && self.types.is_none()
            && self.type_roots.is_none()
            && self.lib.is_none()
            && self.strict_options.is_empty()
            && self.module_resolution.is_none()
            && self.module_detection.is_none()
            && self.resolve_package_json_exports.is_none()
            && self.resolve_package_json_imports.is_none()
            && self.custom_conditions.is_none()
            && self.module_hint.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TsProjectReference {
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TsConfig {
    pub config_path: PathBuf,
    pub config_dir: PathBuf,
    pub extends_chain: Vec<PathBuf>,
    pub files: Option<Vec<PathBuf>>,
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub references: Vec<TsProjectReference>,
    pub compiler_options: TsCompilerOptions,
    pub diagnostics: Vec<TsConfigDiagnostic>,
}

impl TsConfig {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == TsConfigDiagnosticSeverity::Error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TsProjectGraphProject {
    pub config: TsConfig,
    pub resolved_references: Vec<PathBuf>,
    pub referenced_by: Vec<PathBuf>,
    pub depth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TsProjectGraph {
    pub root_config_path: PathBuf,
    pub evaluation_order: Vec<PathBuf>,
    pub projects: Vec<TsProjectGraphProject>,
    pub diagnostics: Vec<TsConfigDiagnostic>,
}

impl TsProjectGraph {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == TsConfigDiagnosticSeverity::Error)
            || self
                .projects
                .iter()
                .any(|project| project.config.has_errors())
    }

    pub fn project(&self, config_path: impl AsRef<Path>) -> Option<&TsProjectGraphProject> {
        self.projects
            .iter()
            .find(|project| project.config.config_path == config_path.as_ref())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TsConfigLoadError {
    message: String,
}

impl TsConfigLoadError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for TsConfigLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TsConfigLoadError {}

#[derive(Clone, Debug, Default)]
struct ParsedTsConfigFile {
    extends: Option<String>,
    files: Option<Vec<PathBuf>>,
    include: Option<Vec<String>>,
    exclude: Option<Vec<String>>,
    references: Option<Vec<TsProjectReference>>,
    compiler_options: ParsedCompilerOptions,
    diagnostics: Vec<TsConfigDiagnostic>,
}

#[derive(Clone, Debug, Default)]
struct ParsedCompilerOptions {
    allow_js: Option<bool>,
    check_js: Option<bool>,
    jsx: Option<TsConfigJsxMode>,
    base_url: Option<PathBuf>,
    paths: Option<BTreeMap<String, Vec<String>>>,
    types: Option<Vec<String>>,
    type_roots: Option<Vec<PathBuf>>,
    lib: Option<Vec<String>>,
    strict_options: BTreeMap<String, bool>,
    module_resolution: Option<TsConfigModuleResolution>,
    module_detection: Option<TsConfigModuleDetection>,
    resolve_package_json_exports: Option<bool>,
    resolve_package_json_imports: Option<bool>,
    custom_conditions: Option<Vec<String>>,
    module_hint: Option<String>,
}

#[derive(Clone, Debug)]
struct TsProjectGraphNodeBuilder {
    config: TsConfig,
    resolved_references: Vec<PathBuf>,
    referenced_by: BTreeSet<PathBuf>,
    depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TsProjectGraphVisitState {
    Visiting,
    Visited,
}

struct TsProjectGraphBuilder {
    root_config_path: PathBuf,
    evaluation_order: Vec<PathBuf>,
    diagnostics: Vec<TsConfigDiagnostic>,
    nodes: BTreeMap<PathBuf, TsProjectGraphNodeBuilder>,
    visit_state: BTreeMap<PathBuf, TsProjectGraphVisitState>,
}

impl TsProjectGraphBuilder {
    fn new(root_config_path: PathBuf) -> Self {
        Self {
            root_config_path,
            evaluation_order: Vec::new(),
            diagnostics: Vec::new(),
            nodes: BTreeMap::new(),
            visit_state: BTreeMap::new(),
        }
    }

    fn visit_config(&mut self, config: TsConfig, depth: usize, stack: &mut Vec<PathBuf>) {
        let config_path = config.config_path.clone();
        self.insert_or_update_node(config.clone(), depth);

        if self.visit_state.get(&config_path) == Some(&TsProjectGraphVisitState::Visited) {
            return;
        }

        self.visit_state
            .insert(config_path.clone(), TsProjectGraphVisitState::Visiting);
        stack.push(config_path.clone());

        for (index, reference) in config.references.iter().enumerate() {
            let target_config_path = resolve_project_reference_config_path(&reference.path);
            self.record_reference_path(&config_path, &target_config_path);

            if target_config_path == config_path
                || stack.iter().any(|path| path == &target_config_path)
            {
                self.push_reference_cycle(&config_path, index, &target_config_path, stack);
                continue;
            }

            match self.visit_state.get(&target_config_path).copied() {
                Some(TsProjectGraphVisitState::Visiting) => {
                    self.push_reference_cycle(&config_path, index, &target_config_path, stack);
                    continue;
                }
                Some(TsProjectGraphVisitState::Visited) => {
                    self.record_reverse_reference(&target_config_path, &config_path, depth + 1);
                    continue;
                }
                None => {}
            }

            let child = match load_tsconfig(&target_config_path) {
                Ok(child) => child,
                Err(error) => {
                    self.push_reference_load_error(
                        &config_path,
                        index,
                        &target_config_path,
                        &error,
                    );
                    continue;
                }
            };
            let child_path = child.config_path.clone();
            self.insert_or_update_node(child.clone(), depth + 1);
            self.record_reverse_reference(&child_path, &config_path, depth + 1);
            self.visit_config(child, depth + 1, stack);
        }

        stack.pop();
        self.visit_state
            .insert(config_path.clone(), TsProjectGraphVisitState::Visited);
        if !self
            .evaluation_order
            .iter()
            .any(|path| path == &config_path)
        {
            self.evaluation_order.push(config_path);
        }
    }

    fn finish(self) -> TsProjectGraph {
        let projects = self
            .evaluation_order
            .iter()
            .filter_map(|config_path| {
                self.nodes
                    .get(config_path)
                    .map(|node| TsProjectGraphProject {
                        config: node.config.clone(),
                        resolved_references: node.resolved_references.clone(),
                        referenced_by: node.referenced_by.iter().cloned().collect(),
                        depth: node.depth,
                    })
            })
            .collect();
        TsProjectGraph {
            root_config_path: self.root_config_path,
            evaluation_order: self.evaluation_order,
            projects,
            diagnostics: self.diagnostics,
        }
    }

    fn insert_or_update_node(&mut self, config: TsConfig, depth: usize) {
        let config_path = config.config_path.clone();
        if let Some(existing) = self.nodes.get_mut(&config_path) {
            existing.depth = existing.depth.min(depth);
            existing.config = config;
            return;
        }
        self.nodes.insert(
            config_path,
            TsProjectGraphNodeBuilder {
                config,
                resolved_references: Vec::new(),
                referenced_by: BTreeSet::new(),
                depth,
            },
        );
    }

    fn record_reference_path(&mut self, source_config_path: &Path, target_config_path: &Path) {
        let Some(source) = self.nodes.get_mut(source_config_path) else {
            return;
        };
        if !source
            .resolved_references
            .iter()
            .any(|path| path == target_config_path)
        {
            source
                .resolved_references
                .push(target_config_path.to_path_buf());
        }
    }

    fn record_reverse_reference(
        &mut self,
        target_config_path: &Path,
        source_config_path: &Path,
        depth: usize,
    ) {
        let Some(target) = self.nodes.get_mut(target_config_path) else {
            return;
        };
        target.depth = target.depth.min(depth);
        target
            .referenced_by
            .insert(source_config_path.to_path_buf());
    }

    fn push_reference_cycle(
        &mut self,
        config_path: &Path,
        reference_index: usize,
        target_config_path: &Path,
        stack: &[PathBuf],
    ) {
        let cycle_start = stack
            .iter()
            .position(|path| path == target_config_path)
            .unwrap_or(0);
        let mut cycle = stack[cycle_start..].to_vec();
        cycle.push(target_config_path.to_path_buf());
        let rendered = cycle
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(" -> ");
        push_error(
            &mut self.diagnostics,
            config_path,
            format!("references[{reference_index}].path"),
            format!("detected a project-reference cycle: {rendered}"),
        );
    }

    fn push_reference_load_error(
        &mut self,
        config_path: &Path,
        reference_index: usize,
        target_config_path: &Path,
        error: &TsConfigLoadError,
    ) {
        push_error(
            &mut self.diagnostics,
            config_path,
            format!("references[{reference_index}].path"),
            format!(
                "failed to load referenced project {}: {error}",
                target_config_path.display()
            ),
        );
    }
}

pub fn load_tsconfig(path: impl AsRef<Path>) -> Result<TsConfig, TsConfigLoadError> {
    let path = absolute_path(path.as_ref())?;
    let mut stack = Vec::new();
    load_tsconfig_with_stack(&path, &mut stack)
}

pub fn load_ts_project_graph(path: impl AsRef<Path>) -> Result<TsProjectGraph, TsConfigLoadError> {
    let root = load_tsconfig(path)?;
    let root_config_path = root.config_path.clone();
    let mut builder = TsProjectGraphBuilder::new(root_config_path);
    let mut stack = Vec::new();
    builder.visit_config(root, 0, &mut stack);
    Ok(builder.finish())
}

pub fn parse_tsconfig_text(
    config_path: impl AsRef<Path>,
    text: &str,
) -> Result<TsConfig, TsConfigLoadError> {
    let config_path = absolute_path(config_path.as_ref())?;
    let mut stack = Vec::new();
    parse_tsconfig_text_with_stack(&config_path, text, &mut stack)
}

fn load_tsconfig_with_stack(
    config_path: &Path,
    stack: &mut Vec<PathBuf>,
) -> Result<TsConfig, TsConfigLoadError> {
    let text = fs::read_to_string(config_path).map_err(|error| {
        TsConfigLoadError::new(format!(
            "failed to read tsconfig {}: {error}",
            config_path.display()
        ))
    })?;
    parse_tsconfig_text_with_stack(config_path, &text, stack)
}

fn parse_tsconfig_text_with_stack(
    config_path: &Path,
    text: &str,
    stack: &mut Vec<PathBuf>,
) -> Result<TsConfig, TsConfigLoadError> {
    let value = parse_jsonc_value(config_path, text)?;
    let config_dir = config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let parsed = parse_tsconfig_value(config_path, &config_dir, value);
    let mut config = TsConfig {
        config_path: config_path.to_path_buf(),
        config_dir: config_dir.clone(),
        extends_chain: Vec::new(),
        files: parsed.files.clone(),
        include: parsed.include.clone(),
        exclude: parsed.exclude.clone(),
        references: parsed.references.clone().unwrap_or_default(),
        compiler_options: merge_compiler_options(
            TsCompilerOptions::default(),
            parsed.compiler_options,
        ),
        diagnostics: parsed.diagnostics.clone(),
    };

    let Some(extends_spec) = parsed.extends.as_deref() else {
        return Ok(config);
    };

    let Some(parent_path) = resolve_extends_path(&config_dir, extends_spec) else {
        push_error(
            &mut config.diagnostics,
            config_path,
            "extends",
            format!(
                "ts4 currently supports only relative or absolute `extends` paths; `{extends_spec}` is not resolved yet"
            ),
        );
        return Ok(config);
    };

    if parent_path == config_path || stack.iter().any(|path| path == &parent_path) {
        push_error(
            &mut config.diagnostics,
            config_path,
            "extends",
            format!(
                "detected a tsconfig `extends` cycle involving {}",
                parent_path.display()
            ),
        );
        return Ok(config);
    }

    stack.push(config_path.to_path_buf());
    let parent = load_tsconfig_with_stack(&parent_path, stack);
    stack.pop();

    let Ok(parent) = parent else {
        push_error(
            &mut config.diagnostics,
            config_path,
            "extends",
            format!(
                "failed to load extended tsconfig {}: {}",
                parent_path.display(),
                parent.unwrap_err()
            ),
        );
        return Ok(config);
    };

    Ok(merge_tsconfig(parent, config))
}

fn merge_tsconfig(parent: TsConfig, mut child: TsConfig) -> TsConfig {
    let mut diagnostics = parent.diagnostics;
    diagnostics.extend(child.diagnostics);

    let mut extends_chain = parent.extends_chain;
    extends_chain.push(parent.config_path.clone());

    child.extends_chain = extends_chain;
    child.files = child.files.or(parent.files);
    child.include = child.include.or(parent.include);
    child.exclude = child.exclude.or(parent.exclude);
    if child.references.is_empty() {
        child.references = parent.references;
    }
    child.compiler_options = merge_compiler_options(
        parent.compiler_options,
        compiler_options_delta(&child.compiler_options),
    );
    child.diagnostics = diagnostics;
    child
}

fn compiler_options_delta(child: &TsCompilerOptions) -> ParsedCompilerOptions {
    ParsedCompilerOptions {
        allow_js: child.allow_js,
        check_js: child.check_js,
        jsx: child.jsx,
        base_url: child.base_url.clone(),
        paths: (!child.paths.is_empty()).then(|| child.paths.clone()),
        types: child.types.clone(),
        type_roots: child.type_roots.clone(),
        lib: child.lib.clone(),
        strict_options: child.strict_options.clone(),
        module_resolution: child.module_resolution,
        module_detection: child.module_detection,
        resolve_package_json_exports: child.resolve_package_json_exports,
        resolve_package_json_imports: child.resolve_package_json_imports,
        custom_conditions: child.custom_conditions.clone(),
        module_hint: child.module_hint.clone(),
    }
}

fn merge_compiler_options(
    mut parent: TsCompilerOptions,
    child: ParsedCompilerOptions,
) -> TsCompilerOptions {
    parent.allow_js = child.allow_js.or(parent.allow_js);
    parent.check_js = child.check_js.or(parent.check_js);
    parent.jsx = child.jsx.or(parent.jsx);
    parent.base_url = child.base_url.or(parent.base_url);
    if let Some(paths) = child.paths {
        parent.paths = paths;
    }
    parent.types = child.types.or(parent.types);
    parent.type_roots = child.type_roots.or(parent.type_roots);
    parent.lib = child.lib.or(parent.lib);
    for (name, value) in child.strict_options {
        parent.strict_options.insert(name, value);
    }
    parent.module_resolution = child.module_resolution.or(parent.module_resolution);
    parent.module_detection = child.module_detection.or(parent.module_detection);
    parent.resolve_package_json_exports = child
        .resolve_package_json_exports
        .or(parent.resolve_package_json_exports);
    parent.resolve_package_json_imports = child
        .resolve_package_json_imports
        .or(parent.resolve_package_json_imports);
    parent.custom_conditions = child.custom_conditions.or(parent.custom_conditions);
    parent.module_hint = child.module_hint.or(parent.module_hint);
    parent
}

fn parse_jsonc_value(config_path: &Path, text: &str) -> Result<Value, TsConfigLoadError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let stripped = strip_trailing_commas(&strip_jsonc_comments(text));
    serde_json::from_str::<Value>(&stripped).map_err(|error| {
        TsConfigLoadError::new(format!(
            "failed to parse tsconfig {}: {error}",
            config_path.display()
        ))
    })
}

fn parse_tsconfig_value(config_path: &Path, config_dir: &Path, value: Value) -> ParsedTsConfigFile {
    let mut parsed = ParsedTsConfigFile::default();
    let Some(object) = value.as_object() else {
        push_error(
            &mut parsed.diagnostics,
            config_path,
            "",
            "tsconfig root must be a JSON object",
        );
        return parsed;
    };

    for (key, value) in object {
        match key.as_str() {
            "extends" => {
                parsed.extends =
                    parse_string_value(value, config_path, "extends", &mut parsed.diagnostics);
            }
            "compilerOptions" => {
                parsed.compiler_options =
                    parse_compiler_options(config_path, config_dir, value, &mut parsed.diagnostics);
            }
            "files" => {
                parsed.files = parse_path_array(
                    value,
                    config_path,
                    "files",
                    config_dir,
                    &mut parsed.diagnostics,
                );
            }
            "include" => {
                parsed.include =
                    parse_string_array(value, config_path, "include", &mut parsed.diagnostics);
            }
            "exclude" => {
                parsed.exclude =
                    parse_string_array(value, config_path, "exclude", &mut parsed.diagnostics);
            }
            "references" => {
                parsed.references = parse_project_references(
                    value,
                    config_path,
                    config_dir,
                    &mut parsed.diagnostics,
                );
            }
            _ => push_warning(
                &mut parsed.diagnostics,
                config_path,
                key,
                format!("ts4 does not yet recognize root tsconfig field `{key}`; it is ignored"),
            ),
        }
    }

    parsed
}

fn parse_compiler_options(
    config_path: &Path,
    config_dir: &Path,
    value: &Value,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> ParsedCompilerOptions {
    let Some(object) = value.as_object() else {
        push_error(
            diagnostics,
            config_path,
            "compilerOptions",
            "`compilerOptions` must be a JSON object",
        );
        return ParsedCompilerOptions::default();
    };

    let mut options = ParsedCompilerOptions::default();
    for (key, value) in object {
        let key_path = format!("compilerOptions.{key}");
        match key.as_str() {
            "allowJs" => {
                options.allow_js = parse_bool_value(value, config_path, &key_path, diagnostics);
            }
            "checkJs" => {
                options.check_js = parse_bool_value(value, config_path, &key_path, diagnostics);
            }
            "jsx" => {
                if let Some(text) = parse_string_value(value, config_path, &key_path, diagnostics) {
                    match TsConfigJsxMode::parse(&text) {
                        Some(mode) => options.jsx = Some(mode),
                        None => push_error(
                            diagnostics,
                            config_path,
                            &key_path,
                            format!("unsupported JSX mode `{text}`"),
                        ),
                    }
                }
            }
            "baseUrl" => {
                options.base_url = parse_string_value(value, config_path, &key_path, diagnostics)
                    .map(|path| resolve_path(config_dir, &path));
            }
            "paths" => {
                options.paths = parse_paths_option(value, config_path, &key_path, diagnostics);
            }
            "types" => {
                options.types = parse_string_array(value, config_path, &key_path, diagnostics);
            }
            "typeRoots" => {
                options.type_roots =
                    parse_path_array(value, config_path, &key_path, config_dir, diagnostics);
            }
            "lib" => {
                options.lib = parse_string_array(value, config_path, &key_path, diagnostics);
            }
            "moduleResolution" => {
                if let Some(text) = parse_string_value(value, config_path, &key_path, diagnostics) {
                    match TsConfigModuleResolution::parse(&text) {
                        Some(kind) => options.module_resolution = Some(kind),
                        None => push_error(
                            diagnostics,
                            config_path,
                            &key_path,
                            format!("unsupported moduleResolution `{text}`"),
                        ),
                    }
                }
            }
            "moduleDetection" => {
                if let Some(text) = parse_string_value(value, config_path, &key_path, diagnostics) {
                    match TsConfigModuleDetection::parse(&text) {
                        Some(kind) => options.module_detection = Some(kind),
                        None => push_error(
                            diagnostics,
                            config_path,
                            &key_path,
                            format!("unsupported moduleDetection `{text}`"),
                        ),
                    }
                }
            }
            "resolvePackageJsonExports" => {
                options.resolve_package_json_exports =
                    parse_bool_value(value, config_path, &key_path, diagnostics);
            }
            "resolvePackageJsonImports" => {
                options.resolve_package_json_imports =
                    parse_bool_value(value, config_path, &key_path, diagnostics);
            }
            "customConditions" => {
                options.custom_conditions =
                    parse_string_array(value, config_path, &key_path, diagnostics);
            }
            "module" => {
                options.module_hint =
                    parse_string_value(value, config_path, &key_path, diagnostics)
                        .map(|hint| hint.trim().to_ascii_lowercase());
            }
            key if is_strict_family_option(key) => {
                if let Some(flag) = parse_bool_value(value, config_path, &key_path, diagnostics) {
                    options.strict_options.insert(key.to_string(), flag);
                }
            }
            key if rejected_emit_option_reason(key).is_some() => push_error(
                diagnostics,
                config_path,
                &key_path,
                format!(
                    "ts4 rejects emit-shaping compiler option `{key}`; {}",
                    rejected_emit_option_reason(key).unwrap_or_default()
                ),
            ),
            _ => push_warning(
                diagnostics,
                config_path,
                &key_path,
                format!(
                    "ts4 does not yet recognize compiler option `{key}`; it is currently ignored"
                ),
            ),
        }
    }

    options
}

fn parse_project_references(
    value: &Value,
    config_path: &Path,
    config_dir: &Path,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> Option<Vec<TsProjectReference>> {
    let Some(entries) = value.as_array() else {
        push_error(
            diagnostics,
            config_path,
            "references",
            "`references` must be an array of objects",
        );
        return None;
    };

    let mut references = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let key_path = format!("references[{index}]");
        let Some(object) = entry.as_object() else {
            push_error(
                diagnostics,
                config_path,
                &key_path,
                "project references must be objects",
            );
            continue;
        };
        let Some(path_value) = object.get("path") else {
            push_error(
                diagnostics,
                config_path,
                &key_path,
                "project references require a `path` field",
            );
            continue;
        };
        let Some(path_text) = parse_string_value(
            path_value,
            config_path,
            &format!("{key_path}.path"),
            diagnostics,
        ) else {
            continue;
        };
        for extra_key in object.keys().filter(|candidate| *candidate != "path") {
            push_warning(
                diagnostics,
                config_path,
                &format!("{key_path}.{extra_key}"),
                format!(
                    "ts4 does not yet recognize project-reference field `{extra_key}`; it is ignored"
                ),
            );
        }
        references.push(TsProjectReference {
            path: resolve_path(config_dir, &path_text),
        });
    }
    Some(references)
}

fn parse_paths_option(
    value: &Value,
    config_path: &Path,
    key_path: &str,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> Option<BTreeMap<String, Vec<String>>> {
    let Some(object) = value.as_object() else {
        push_error(
            diagnostics,
            config_path,
            key_path,
            "`paths` must be an object whose values are arrays of strings",
        );
        return None;
    };
    let mut parsed = BTreeMap::new();
    for (pattern, value) in object {
        let path_key = format!("{key_path}.{pattern}");
        let Some(entries) = value.as_array() else {
            push_error(
                diagnostics,
                config_path,
                &path_key,
                "path substitution entries must be arrays of strings",
            );
            continue;
        };
        let mut substitutions = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            let Some(text) = entry.as_str() else {
                push_error(
                    diagnostics,
                    config_path,
                    &format!("{path_key}[{index}]"),
                    "path substitution entries must be strings",
                );
                continue;
            };
            substitutions.push(text.to_string());
        }
        parsed.insert(pattern.clone(), substitutions);
    }
    Some(parsed)
}

fn parse_bool_value(
    value: &Value,
    config_path: &Path,
    key_path: &str,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> Option<bool> {
    let Some(parsed) = value.as_bool() else {
        push_error(
            diagnostics,
            config_path,
            key_path,
            "expected a boolean value",
        );
        return None;
    };
    Some(parsed)
}

fn parse_string_value(
    value: &Value,
    config_path: &Path,
    key_path: &str,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> Option<String> {
    let Some(parsed) = value.as_str() else {
        push_error(
            diagnostics,
            config_path,
            key_path,
            "expected a string value",
        );
        return None;
    };
    Some(parsed.to_string())
}

fn parse_string_array(
    value: &Value,
    config_path: &Path,
    key_path: &str,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> Option<Vec<String>> {
    let Some(entries) = value.as_array() else {
        push_error(
            diagnostics,
            config_path,
            key_path,
            "expected an array of strings",
        );
        return None;
    };
    let mut parsed = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(text) = entry.as_str() else {
            push_error(
                diagnostics,
                config_path,
                &format!("{key_path}[{index}]"),
                "expected a string value",
            );
            continue;
        };
        parsed.push(text.to_string());
    }
    Some(parsed)
}

fn parse_path_array(
    value: &Value,
    config_path: &Path,
    key_path: &str,
    config_dir: &Path,
    diagnostics: &mut Vec<TsConfigDiagnostic>,
) -> Option<Vec<PathBuf>> {
    parse_string_array(value, config_path, key_path, diagnostics).map(|paths| {
        paths
            .into_iter()
            .map(|path| resolve_path(config_dir, &path))
            .collect()
    })
}

fn push_warning(
    diagnostics: &mut Vec<TsConfigDiagnostic>,
    config_path: &Path,
    key_path: impl Into<String>,
    message: impl Into<String>,
) {
    diagnostics.push(TsConfigDiagnostic {
        severity: TsConfigDiagnosticSeverity::Warning,
        config_path: config_path.to_path_buf(),
        key_path: key_path.into(),
        message: message.into(),
    });
}

fn push_error(
    diagnostics: &mut Vec<TsConfigDiagnostic>,
    config_path: &Path,
    key_path: impl Into<String>,
    message: impl Into<String>,
) {
    diagnostics.push(TsConfigDiagnostic {
        severity: TsConfigDiagnosticSeverity::Error,
        config_path: config_path.to_path_buf(),
        key_path: key_path.into(),
        message: message.into(),
    });
}

fn is_strict_family_option(name: &str) -> bool {
    matches!(
        name,
        "strict"
            | "noImplicitAny"
            | "noImplicitThis"
            | "strictNullChecks"
            | "strictFunctionTypes"
            | "strictBindCallApply"
            | "strictPropertyInitialization"
            | "strictBuiltinIteratorReturn"
            | "alwaysStrict"
            | "useUnknownInCatchVariables"
            | "exactOptionalPropertyTypes"
            | "noUncheckedIndexedAccess"
    )
}

fn rejected_emit_option_reason(name: &str) -> Option<&'static str> {
    match name {
        "target" => Some("native code generation does not downlevel into emitted JavaScript"),
        "outDir" | "outFile" => Some("ts4 does not shape or bundle JavaScript output files"),
        "declaration" | "declarationMap" | "emitDeclarationOnly" => {
            Some("declaration emit is not part of the current milestone-0 promise")
        }
        "sourceMap" | "inlineSourceMap" | "inlineSources" => {
            Some("ts4 tracks source identity separately from JavaScript text emit")
        }
        "noEmit" => Some("ts4 is a native compiler/runtime rather than a no-emit JS transpiler"),
        "removeComments" | "importHelpers" | "downlevelIteration" => {
            Some("JavaScript text emit shaping is outside the current ts4 config contract")
        }
        "jsxFactory" | "jsxFragmentFactory" | "jsxImportSource" => {
            Some("JSX emit shapers are not part of the current ts4 config contract")
        }
        _ => None,
    }
}

fn resolve_extends_path(config_dir: &Path, extends_spec: &str) -> Option<PathBuf> {
    let path = Path::new(extends_spec);
    if !(path.is_absolute()
        || extends_spec.starts_with("./")
        || extends_spec.starts_with("../")
        || extends_spec.starts_with(".\\")
        || extends_spec.starts_with("..\\"))
    {
        return None;
    }
    let mut resolved = resolve_path(config_dir, extends_spec);
    if resolved.is_dir() {
        resolved = resolved.join("tsconfig.json");
    } else if resolved.extension().is_none() {
        resolved.set_extension("json");
    }
    Some(normalize_path(resolved))
}

fn resolve_project_reference_config_path(reference_path: &Path) -> PathBuf {
    let normalized = normalize_path(reference_path.to_path_buf());
    if normalized.is_file() || normalized.extension().is_some() {
        return normalized;
    }
    if normalized.is_dir() {
        return normalize_path(normalized.join("tsconfig.json"));
    }
    let json_candidate = normalize_path(normalized.with_extension("json"));
    if json_candidate.exists() {
        return json_candidate;
    }
    normalize_path(normalized.join("tsconfig.json"))
}

fn resolve_path(base_dir: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    };
    normalize_path(joined)
}

fn absolute_path(path: &Path) -> Result<PathBuf, TsConfigLoadError> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| TsConfigLoadError::new(format!("failed to determine cwd: {error}")))?
            .join(path)
    };
    Ok(normalize_path(candidate))
}

fn normalize_path(path: PathBuf) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::Normal(segment) => normalized.push(segment),
        }
    }
    normalized
}

fn strip_jsonc_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            output.push(byte as char);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }

        if byte == b'"' {
            in_string = true;
            output.push('"');
            index += 1;
            continue;
        }

        if byte == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            index += 2;
            while index < bytes.len() && !matches!(bytes[index], b'\n' | b'\r') {
                index += 1;
            }
            continue;
        }

        if byte == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                if bytes[index] == b'\n' || bytes[index] == b'\r' {
                    output.push(bytes[index] as char);
                }
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            continue;
        }

        output.push(byte as char);
        index += 1;
    }
    output
}

fn strip_trailing_commas(text: &str) -> String {
    let chars = text.chars().collect::<Vec<_>>();
    let mut output = String::with_capacity(text.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let ch = chars[index];
        if in_string {
            output.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }

        if ch == '"' {
            in_string = true;
            output.push(ch);
            index += 1;
            continue;
        }

        if ch == ',' {
            let mut lookahead = index + 1;
            while lookahead < chars.len() && chars[lookahead].is_whitespace() {
                lookahead += 1;
            }
            if lookahead < chars.len() && matches!(chars[lookahead], '}' | ']') {
                index += 1;
                continue;
            }
        }

        output.push(ch);
        index += 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{
        TsConfigDiagnosticSeverity, TsConfigJsxMode, TsConfigModuleDetection,
        TsConfigModuleResolution, load_ts_project_graph, load_tsconfig, parse_tsconfig_text,
    };
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn parser_accepts_jsonc_comments_trailing_commas_and_supported_options() {
        let config_path = temp_test_dir("jsonc").join("tsconfig.json");
        fs::create_dir_all(config_path.parent().unwrap()).expect("test dir should exist");
        let config = parse_tsconfig_text(
            &config_path,
            "{\n\
               // comment\n\
               \"files\": [\"./src/main.ts\",],\n\
               \"references\": [{ \"path\": \"../core\", },],\n\
               \"compilerOptions\": {\n\
                 \"allowJs\": true,\n\
                 \"checkJs\": false,\n\
                 \"jsx\": \"react-jsx\",\n\
                 \"baseUrl\": \"./src\",\n\
                 \"paths\": {\n\
                   \"@app/*\": [\"./app/*\",],\n\
                 },\n\
                 \"types\": [\"node\",],\n\
                 \"typeRoots\": [\"./types\",],\n\
                 \"lib\": [\"es2024\",],\n\
                 \"strict\": true,\n\
                 \"strictNullChecks\": true,\n\
                 \"moduleResolution\": \"nodenext\",\n\
                 \"moduleDetection\": \"force\",\n\
                 \"resolvePackageJsonExports\": true,\n\
                 \"resolvePackageJsonImports\": false,\n\
                 \"customConditions\": [\"dev\",],\n\
                 \"module\": \"nodenext\",\n\
               },\n\
             }\n",
        )
        .expect("config should parse");

        assert!(!config.has_errors(), "{:#?}", config.diagnostics);
        assert_eq!(
            config.files,
            Some(vec![config_path.parent().unwrap().join("src/main.ts")])
        );
        assert_eq!(
            config.references[0].path,
            config_path.parent().unwrap().parent().unwrap().join("core")
        );
        assert_eq!(config.compiler_options.allow_js, Some(true));
        assert_eq!(config.compiler_options.check_js, Some(false));
        assert_eq!(config.compiler_options.jsx, Some(TsConfigJsxMode::ReactJsx));
        assert_eq!(
            config.compiler_options.base_url,
            Some(config_path.parent().unwrap().join("src"))
        );
        assert_eq!(
            config.compiler_options.paths.get("@app/*"),
            Some(&vec!["./app/*".to_string()])
        );
        assert_eq!(
            config.compiler_options.types.as_deref(),
            Some(&["node".to_string()][..])
        );
        assert_eq!(
            config.compiler_options.type_roots,
            Some(vec![config_path.parent().unwrap().join("types")])
        );
        assert_eq!(
            config.compiler_options.lib.as_deref(),
            Some(&["es2024".to_string()][..])
        );
        assert_eq!(
            config.compiler_options.strict_options.get("strict"),
            Some(&true)
        );
        assert_eq!(
            config
                .compiler_options
                .strict_options
                .get("strictNullChecks"),
            Some(&true)
        );
        assert_eq!(
            config.compiler_options.module_resolution,
            Some(TsConfigModuleResolution::NodeNext)
        );
        assert_eq!(
            config.compiler_options.module_detection,
            Some(TsConfigModuleDetection::Force)
        );
        assert_eq!(
            config.compiler_options.resolve_package_json_exports,
            Some(true)
        );
        assert_eq!(
            config.compiler_options.resolve_package_json_imports,
            Some(false)
        );
        assert_eq!(
            config.compiler_options.custom_conditions.as_deref(),
            Some(&["dev".to_string()][..])
        );
        assert_eq!(
            config.compiler_options.module_hint.as_deref(),
            Some("nodenext")
        );
    }

    #[test]
    fn loader_merges_relative_extends_and_child_overrides() {
        let root = temp_test_dir("extends");
        fs::create_dir_all(&root).expect("test dir should exist");
        let base_path = root.join("base.json");
        let child_path = root.join("tsconfig.json");
        fs::write(
            &base_path,
            "{\n\
               \"include\": [\"src/**/*.ts\"],\n\
               \"references\": [{ \"path\": \"../shared\" }],\n\
               \"compilerOptions\": {\n\
                 \"allowJs\": true,\n\
                 \"types\": [\"node\"],\n\
                 \"strict\": true,\n\
                 \"baseUrl\": \"./base\"\n\
               }\n\
             }\n",
        )
        .expect("base config should write");
        fs::write(
            &child_path,
            "{\n\
               \"extends\": \"./base\",\n\
               \"exclude\": [\"dist\"],\n\
               \"compilerOptions\": {\n\
                 \"checkJs\": true,\n\
                 \"types\": [\"bun\"],\n\
                 \"strictNullChecks\": false\n\
               }\n\
             }\n",
        )
        .expect("child config should write");

        let config = load_tsconfig(&child_path).expect("config should load");
        assert!(!config.has_errors(), "{:#?}", config.diagnostics);
        assert_eq!(config.extends_chain, vec![base_path]);
        assert_eq!(
            config.include.as_deref(),
            Some(&["src/**/*.ts".to_string()][..])
        );
        assert_eq!(config.exclude.as_deref(), Some(&["dist".to_string()][..]));
        assert_eq!(config.references.len(), 1);
        assert_eq!(config.compiler_options.allow_js, Some(true));
        assert_eq!(config.compiler_options.check_js, Some(true));
        assert_eq!(
            config.compiler_options.types.as_deref(),
            Some(&["bun".to_string()][..])
        );
        assert_eq!(
            config.compiler_options.strict_options.get("strict"),
            Some(&true)
        );
        assert_eq!(
            config
                .compiler_options
                .strict_options
                .get("strictNullChecks"),
            Some(&false)
        );
        assert_eq!(config.compiler_options.base_url, Some(root.join("base")));
    }

    #[test]
    fn parser_reports_rejected_emit_options_and_unknown_entries() {
        let config_path = temp_test_dir("diagnostics").join("tsconfig.json");
        fs::create_dir_all(config_path.parent().unwrap()).expect("test dir should exist");
        let config = parse_tsconfig_text(
            &config_path,
            "{\n\
               \"compilerOptions\": {\n\
                 \"target\": \"es2022\",\n\
                 \"outDir\": \"dist\",\n\
                 \"experimentalFoo\": true\n\
               }\n\
             }\n",
        )
        .expect("config should parse");

        assert!(config.has_errors());
        assert!(config.diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == TsConfigDiagnosticSeverity::Error
                && diagnostic.key_path == "compilerOptions.target"
        }));
        assert!(config.diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == TsConfigDiagnosticSeverity::Error
                && diagnostic.key_path == "compilerOptions.outDir"
        }));
        assert!(config.diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == TsConfigDiagnosticSeverity::Warning
                && diagnostic.key_path == "compilerOptions.experimentalFoo"
        }));
    }

    #[test]
    fn loader_reports_extends_cycles_as_diagnostics() {
        let root = temp_test_dir("cycle");
        fs::create_dir_all(&root).expect("test dir should exist");
        let first = root.join("first.json");
        let second = root.join("second.json");
        fs::write(&first, "{ \"extends\": \"./second.json\" }\n").expect("first should write");
        fs::write(&second, "{ \"extends\": \"./first.json\" }\n").expect("second should write");

        let config = load_tsconfig(&first).expect("config should load with diagnostics");
        assert!(config.has_errors());
        assert!(
            config
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("extends` cycle"))
        );
    }

    #[test]
    fn project_graph_resolves_reference_directories_and_orders_dependencies() {
        let root = temp_test_dir("project-graph");
        let shared = root.join("packages/shared");
        let core = root.join("packages/core");
        let app = root.join("packages/app");
        fs::create_dir_all(&shared).expect("shared dir should exist");
        fs::create_dir_all(&core).expect("core dir should exist");
        fs::create_dir_all(&app).expect("app dir should exist");
        fs::write(
            shared.join("tsconfig.json"),
            "{ \"compilerOptions\": { \"strict\": true } }\n",
        )
        .expect("shared config should write");
        fs::write(
            core.join("tsconfig.json"),
            "{ \"references\": [{ \"path\": \"../shared\" }] }\n",
        )
        .expect("core config should write");
        let app_config = app.join("tsconfig.json");
        fs::write(
            &app_config,
            "{ \"references\": [{ \"path\": \"../core\" }, { \"path\": \"../shared/tsconfig\" }] }\n",
        )
        .expect("app config should write");

        let graph = load_ts_project_graph(&app_config).expect("graph should load");
        assert!(!graph.has_errors(), "{:#?}", graph);
        assert_eq!(
            graph.evaluation_order,
            vec![
                shared.join("tsconfig.json"),
                core.join("tsconfig.json"),
                app_config.clone(),
            ]
        );
        let app_project = graph
            .project(&app_config)
            .expect("app project should exist");
        assert_eq!(
            app_project.resolved_references,
            vec![core.join("tsconfig.json"), shared.join("tsconfig.json")]
        );
        let shared_project = graph
            .project(shared.join("tsconfig.json"))
            .expect("shared project should exist");
        assert_eq!(
            shared_project.referenced_by,
            vec![app_config.clone(), core.join("tsconfig.json")]
        );
        assert_eq!(shared_project.depth, 1);
    }

    #[test]
    fn project_graph_reports_reference_cycles_and_missing_targets() {
        let root = temp_test_dir("project-graph-errors");
        let first = root.join("packages/first");
        let second = root.join("packages/second");
        fs::create_dir_all(&first).expect("first dir should exist");
        fs::create_dir_all(&second).expect("second dir should exist");
        let first_config = first.join("tsconfig.json");
        fs::write(
            &first_config,
            "{ \"references\": [{ \"path\": \"../second\" }, { \"path\": \"../missing\" }] }\n",
        )
        .expect("first config should write");
        fs::write(
            second.join("tsconfig.json"),
            "{ \"references\": [{ \"path\": \"../first\" }] }\n",
        )
        .expect("second config should write");

        let graph = load_ts_project_graph(&first_config).expect("graph should load");
        assert!(graph.has_errors());
        assert!(
            graph
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("project-reference cycle"))
        );
        assert!(graph.diagnostics.iter().any(|diagnostic| {
            diagnostic
                .message
                .contains("failed to load referenced project")
                && diagnostic.key_path == "references[1].path"
        }));
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("ts4-tsconfig-{label}-{unique}"))
    }
}
