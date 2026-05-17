use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use super::checker::{
    AmbientDeclarationError, AmbientDeclarationSource, AmbientDeclarationStage,
    PreparedAmbientDeclarations, prepare_ambient_declarations,
};
use super::source::FileId;
use super::tsconfig::{
    TsCompilerOptions, TsProjectGraph, TsProjectGraphProject, load_ts_project_graph,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientDeclarationLoadStage {
    TsConfig,
    Discover,
    Read,
    Prepare,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmbientDeclarationLoadError {
    pub stage: AmbientDeclarationLoadStage,
    pub path: Option<PathBuf>,
    pub message: String,
}

impl fmt::Display for AmbientDeclarationLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{}: {}", path.display(), self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for AmbientDeclarationLoadError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AmbientDeclarationInput {
    path: PathBuf,
    text: String,
    content_hash: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AmbientDeclarationCacheInput {
    path: PathBuf,
    content_hash: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AmbientDeclarationCacheKey {
    inputs: Vec<AmbientDeclarationCacheInput>,
}

#[derive(Default)]
struct AmbientDeclarationCache {
    entries: Vec<(AmbientDeclarationCacheKey, PreparedAmbientDeclarations)>,
}

impl AmbientDeclarationCache {
    fn get(&mut self, key: &AmbientDeclarationCacheKey) -> Option<PreparedAmbientDeclarations> {
        let index = self
            .entries
            .iter()
            .position(|(candidate, _)| candidate == key)?;
        let entry = self.entries.remove(index);
        let prepared = entry.1.clone();
        self.entries.push(entry);
        Some(prepared)
    }

    fn insert(&mut self, key: AmbientDeclarationCacheKey, prepared: PreparedAmbientDeclarations) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(candidate, _)| candidate == &key)
        {
            self.entries.remove(index);
        }
        self.entries.push((key, prepared));
        if self.entries.len() > 16 {
            self.entries.remove(0);
        }
    }
}

const DEFAULT_DECLARATION_INCLUDE_PATTERN: &str = "**/*";
const DEFAULT_DECLARATION_EXCLUDE_DIRS: [&str; 3] =
    ["node_modules", "bower_components", "jspm_packages"];

fn ambient_declaration_cache() -> &'static Mutex<AmbientDeclarationCache> {
    static CACHE: OnceLock<Mutex<AmbientDeclarationCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(AmbientDeclarationCache::default()))
}

pub fn load_prepared_ambient_declarations_for_tsconfig(
    path: impl AsRef<Path>,
) -> Result<PreparedAmbientDeclarations, AmbientDeclarationLoadError> {
    let config_path = path.as_ref();
    let graph =
        load_ts_project_graph(config_path).map_err(|error| AmbientDeclarationLoadError {
            stage: AmbientDeclarationLoadStage::TsConfig,
            path: Some(config_path.to_path_buf()),
            message: error.to_string(),
        })?;
    load_prepared_ambient_declarations_for_project_graph(&graph)
}

pub fn load_prepared_ambient_declarations_for_project_graph(
    graph: &TsProjectGraph,
) -> Result<PreparedAmbientDeclarations, AmbientDeclarationLoadError> {
    let inputs = collect_ambient_declaration_inputs(graph)?;
    if inputs.is_empty() {
        return Ok(PreparedAmbientDeclarations::default());
    }
    let cache_key = ambient_cache_key(&inputs);
    if let Some(prepared) = ambient_declaration_cache()
        .lock()
        .expect("ambient declaration cache mutex should not be poisoned")
        .get(&cache_key)
    {
        return Ok(prepared);
    }

    let mut sources = Vec::with_capacity(inputs.len());
    let mut file_paths = BTreeMap::new();
    for (index, input) in inputs.into_iter().enumerate() {
        let file_id = ambient_loader_file_id(index);
        file_paths.insert(file_id, input.path);
        sources.push(AmbientDeclarationSource::module(file_id, input.text));
    }

    let prepared = prepare_ambient_declarations(&sources)
        .map_err(|error| map_prepare_error(error, &file_paths))?;
    ambient_declaration_cache()
        .lock()
        .expect("ambient declaration cache mutex should not be poisoned")
        .insert(cache_key, prepared.clone());
    Ok(prepared)
}

fn collect_ambient_declaration_inputs(
    graph: &TsProjectGraph,
) -> Result<Vec<AmbientDeclarationInput>, AmbientDeclarationLoadError> {
    let mut seen_paths = BTreeSet::new();
    let mut inputs = Vec::new();
    for config_path in &graph.evaluation_order {
        let Some(project) = graph.project(config_path) else {
            continue;
        };
        collect_project_declaration_files(project, &mut seen_paths, &mut inputs)?;
        collect_type_root_declarations(project, &mut seen_paths, &mut inputs)?;
    }
    Ok(inputs)
}

fn collect_project_declaration_files(
    project: &TsProjectGraphProject,
    seen_paths: &mut BTreeSet<PathBuf>,
    inputs: &mut Vec<AmbientDeclarationInput>,
) -> Result<(), AmbientDeclarationLoadError> {
    if let Some(files) = project.config.files.as_deref() {
        for path in files {
            if is_declaration_file(path) {
                push_ambient_source(path, seen_paths, inputs)?;
            }
        }
        return Ok(());
    }

    for path in discover_project_declaration_files(project)? {
        push_ambient_source(&path, seen_paths, inputs)?;
    }
    Ok(())
}

fn collect_type_root_declarations(
    project: &TsProjectGraphProject,
    seen_paths: &mut BTreeSet<PathBuf>,
    inputs: &mut Vec<AmbientDeclarationInput>,
) -> Result<(), AmbientDeclarationLoadError> {
    let roots = candidate_type_roots(&project.config.compiler_options, &project.config.config_dir);
    if roots.is_empty() {
        return Ok(());
    }
    let explicit_roots = project.config.compiler_options.type_roots.is_some();
    match project.config.compiler_options.types.as_deref() {
        Some(type_packages) => {
            for package_name in type_packages {
                let mut resolved = false;
                for root in &roots {
                    if explicit_roots && !root.is_dir() {
                        return Err(AmbientDeclarationLoadError {
                            stage: AmbientDeclarationLoadStage::Discover,
                            path: Some(root.clone()),
                            message:
                                "configured `typeRoots` path does not exist or is not a directory"
                                    .to_string(),
                        });
                    }
                    let Some(package_dir) = resolve_type_package_dir(root, package_name) else {
                        continue;
                    };
                    resolved = true;
                    push_type_package_entry(&package_dir, true, seen_paths, inputs)?;
                }
                if !resolved {
                    let unresolved = roots
                        .first()
                        .map(|root| root.join(type_package_relative_path(package_name)));
                    return Err(AmbientDeclarationLoadError {
                        stage: AmbientDeclarationLoadStage::Discover,
                        path: unresolved,
                        message: format!(
                            "could not resolve ambient type package `{package_name}` from configured type roots"
                        ),
                    });
                }
            }
        }
        None => {
            for root in &roots {
                if explicit_roots && !root.is_dir() {
                    return Err(AmbientDeclarationLoadError {
                        stage: AmbientDeclarationLoadStage::Discover,
                        path: Some(root.clone()),
                        message: "configured `typeRoots` path does not exist or is not a directory"
                            .to_string(),
                    });
                }
                for package_dir in discover_type_packages(root)? {
                    push_type_package_entry(&package_dir, false, seen_paths, inputs)?;
                }
            }
        }
    }
    Ok(())
}

fn candidate_type_roots(options: &TsCompilerOptions, config_dir: &Path) -> Vec<PathBuf> {
    match (&options.type_roots, &options.types) {
        (Some(roots), _) => roots.clone(),
        (None, Some(_)) => vec![config_dir.join("node_modules").join("@types")],
        (None, None) => Vec::new(),
    }
}

fn resolve_type_package_dir(root: &Path, package_name: &str) -> Option<PathBuf> {
    let path = root.join(type_package_relative_path(package_name));
    path.is_dir().then_some(path)
}

fn type_package_relative_path(package_name: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for segment in package_name
        .split('/')
        .filter(|segment| !segment.is_empty())
    {
        path.push(segment);
    }
    path
}

fn discover_type_packages(root: &Path) -> Result<Vec<PathBuf>, AmbientDeclarationLoadError> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut discovered = Vec::new();
    let mut entries = read_dir_paths(root)?;
    entries.sort();
    for entry in entries {
        let Some(name) = entry.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !entry.is_dir() {
            continue;
        }
        if name.starts_with('@') {
            let mut scoped = read_dir_paths(&entry)?;
            scoped.sort();
            for child in scoped {
                if child.is_dir() {
                    discovered.push(child);
                }
            }
        } else {
            discovered.push(entry);
        }
    }
    Ok(discovered)
}

fn read_dir_paths(root: &Path) -> Result<Vec<PathBuf>, AmbientDeclarationLoadError> {
    let entries = fs::read_dir(root).map_err(|error| AmbientDeclarationLoadError {
        stage: AmbientDeclarationLoadStage::Discover,
        path: Some(root.to_path_buf()),
        message: format!("failed to read directory: {error}"),
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| AmbientDeclarationLoadError {
            stage: AmbientDeclarationLoadStage::Discover,
            path: Some(root.to_path_buf()),
            message: format!("failed to read directory entry: {error}"),
        })?;
        paths.push(entry.path());
    }
    Ok(paths)
}

fn push_type_package_entry(
    package_dir: &Path,
    explicit_package: bool,
    seen_paths: &mut BTreeSet<PathBuf>,
    inputs: &mut Vec<AmbientDeclarationInput>,
) -> Result<(), AmbientDeclarationLoadError> {
    let entry = resolve_type_package_entry(package_dir)?;
    let mut declaration_files = discover_package_declaration_files(package_dir)?;
    if let Some(entry) = entry.as_ref() {
        declaration_files.retain(|path| path != entry);
        push_ambient_source(entry, seen_paths, inputs)?;
    }
    if declaration_files.is_empty() {
        if explicit_package && entry.is_none() {
            return Err(AmbientDeclarationLoadError {
                stage: AmbientDeclarationLoadStage::Discover,
                path: Some(package_dir.to_path_buf()),
                message: "ambient type package does not contain a readable declaration entrypoint or nested declaration files".to_string(),
            });
        }
        return Ok(());
    }
    for declaration in declaration_files {
        push_ambient_source(&declaration, seen_paths, inputs)?;
    }
    Ok(())
}

fn resolve_type_package_entry(
    package_dir: &Path,
) -> Result<Option<PathBuf>, AmbientDeclarationLoadError> {
    let package_json_path = package_dir.join("package.json");
    if package_json_path.is_file() {
        let package_json = fs::read_to_string(&package_json_path).map_err(|error| {
            AmbientDeclarationLoadError {
                stage: AmbientDeclarationLoadStage::Read,
                path: Some(package_json_path.clone()),
                message: format!("failed to read package.json: {error}"),
            }
        })?;
        let package_json = serde_json::from_str::<Value>(&package_json).map_err(|error| {
            AmbientDeclarationLoadError {
                stage: AmbientDeclarationLoadStage::Discover,
                path: Some(package_json_path.clone()),
                message: format!("failed to parse package.json: {error}"),
            }
        })?;
        if let Some(entry) = package_json
            .as_object()
            .and_then(|object| object.get("types").or_else(|| object.get("typings")))
            .and_then(Value::as_str)
        {
            let declaration_path = package_dir.join(entry);
            if declaration_path.is_file() {
                return Ok(Some(declaration_path));
            }
            return Err(AmbientDeclarationLoadError {
                stage: AmbientDeclarationLoadStage::Discover,
                path: Some(declaration_path),
                message:
                    "ambient type package `types`/`typings` entry does not point to a readable file"
                        .to_string(),
            });
        }
    }

    let index_path = package_dir.join("index.d.ts");
    Ok(index_path.is_file().then_some(index_path))
}

fn push_ambient_source(
    path: &Path,
    seen_paths: &mut BTreeSet<PathBuf>,
    inputs: &mut Vec<AmbientDeclarationInput>,
) -> Result<(), AmbientDeclarationLoadError> {
    let path = path.to_path_buf();
    if !seen_paths.insert(path.clone()) {
        return Ok(());
    }
    let text = fs::read_to_string(&path).map_err(|error| AmbientDeclarationLoadError {
        stage: AmbientDeclarationLoadStage::Read,
        path: Some(path.clone()),
        message: format!("failed to read ambient declaration file: {error}"),
    })?;
    inputs.push(AmbientDeclarationInput {
        path,
        content_hash: hash_text(&text),
        text,
    });
    Ok(())
}

fn ambient_cache_key(inputs: &[AmbientDeclarationInput]) -> AmbientDeclarationCacheKey {
    AmbientDeclarationCacheKey {
        inputs: inputs
            .iter()
            .map(|input| AmbientDeclarationCacheInput {
                path: input.path.clone(),
                content_hash: input.content_hash,
            })
            .collect(),
    }
}

fn discover_project_declaration_files(
    project: &TsProjectGraphProject,
) -> Result<Vec<PathBuf>, AmbientDeclarationLoadError> {
    let include_patterns = normalized_project_patterns(
        &project.config.config_dir,
        project.config.include.as_deref(),
        true,
    );
    let exclude_patterns = normalized_project_patterns(
        &project.config.config_dir,
        project.config.exclude.as_deref(),
        false,
    );
    let mut discovered = Vec::new();
    collect_declaration_files_recursively(
        &project.config.config_dir,
        &project.config.config_dir,
        &include_patterns,
        &exclude_patterns,
        project.config.exclude.is_none(),
        &mut discovered,
    )?;
    Ok(discovered)
}

fn discover_package_declaration_files(
    package_dir: &Path,
) -> Result<Vec<PathBuf>, AmbientDeclarationLoadError> {
    let mut discovered = Vec::new();
    collect_declaration_files_recursively(
        package_dir,
        package_dir,
        &[DEFAULT_DECLARATION_INCLUDE_PATTERN.to_string()],
        &[],
        true,
        &mut discovered,
    )?;
    Ok(discovered)
}

fn collect_declaration_files_recursively(
    root: &Path,
    current: &Path,
    include_patterns: &[String],
    exclude_patterns: &[String],
    apply_default_excludes: bool,
    discovered: &mut Vec<PathBuf>,
) -> Result<(), AmbientDeclarationLoadError> {
    let mut entries = read_dir_paths(current)?;
    entries.sort();
    for entry in entries {
        if entry.is_dir() {
            if apply_default_excludes
                && entry
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| DEFAULT_DECLARATION_EXCLUDE_DIRS.contains(&name))
            {
                continue;
            }
            collect_declaration_files_recursively(
                root,
                &entry,
                include_patterns,
                exclude_patterns,
                apply_default_excludes,
                discovered,
            )?;
            continue;
        }
        if !is_declaration_file(&entry) {
            continue;
        }
        let relative = relative_path_string(root, &entry);
        if matches_path_patterns(&relative, include_patterns)
            && !matches_path_patterns(&relative, exclude_patterns)
        {
            discovered.push(entry);
        }
    }
    Ok(())
}

fn normalized_project_patterns(
    config_dir: &Path,
    patterns: Option<&[String]>,
    default_to_all: bool,
) -> Vec<String> {
    match patterns {
        Some(patterns) => patterns
            .iter()
            .filter_map(|pattern| normalize_project_pattern(config_dir, pattern))
            .collect(),
        None if default_to_all => vec![DEFAULT_DECLARATION_INCLUDE_PATTERN.to_string()],
        None => Vec::new(),
    }
}

fn normalize_project_pattern(config_dir: &Path, pattern: &str) -> Option<String> {
    let mut normalized = pattern.trim().replace('\\', "/");
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_string();
    }
    normalized = normalized.trim_matches('/').to_string();
    if normalized.is_empty() {
        return None;
    }
    if pattern_has_glob(&normalized) {
        return Some(normalized);
    }

    let candidate = config_dir.join(pattern);
    if candidate.is_dir() || Path::new(&normalized).extension().is_none() {
        Some(format!("{normalized}/**/*"))
    } else {
        Some(normalized)
    }
}

fn pattern_has_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

fn matches_path_patterns(path: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| path_pattern_matches(pattern, path))
}

fn path_pattern_matches(pattern: &str, path: &str) -> bool {
    let pattern_segments = split_path_segments(pattern);
    let path_segments = split_path_segments(path);
    path_pattern_segments_match(&pattern_segments, &path_segments)
}

fn split_path_segments(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn path_pattern_segments_match(pattern: &[&str], path: &[&str]) -> bool {
    if pattern.is_empty() {
        return path.is_empty();
    }
    if pattern[0] == "**" {
        return path_pattern_segments_match(&pattern[1..], path)
            || (!path.is_empty() && path_pattern_segments_match(pattern, &path[1..]));
    }
    !path.is_empty()
        && segment_pattern_matches(pattern[0], path[0])
        && path_pattern_segments_match(&pattern[1..], &path[1..])
}

fn segment_pattern_matches(pattern: &str, segment: &str) -> bool {
    fn matches_recursive(pattern: &[u8], segment: &[u8]) -> bool {
        if pattern.is_empty() {
            return segment.is_empty();
        }
        match pattern[0] {
            b'*' => {
                matches_recursive(&pattern[1..], segment)
                    || (!segment.is_empty() && matches_recursive(pattern, &segment[1..]))
            }
            b'?' => !segment.is_empty() && matches_recursive(&pattern[1..], &segment[1..]),
            byte => {
                !segment.is_empty()
                    && byte == segment[0]
                    && matches_recursive(&pattern[1..], &segment[1..])
            }
        }
    }

    matches_recursive(pattern.as_bytes(), segment.as_bytes())
}

fn relative_path_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn is_declaration_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.ends_with(".d.ts") || name.ends_with(".d.mts") || name.ends_with(".d.cts")
        })
}

fn ambient_loader_file_id(index: usize) -> FileId {
    FileId::new(
        40_000u32
            .checked_add(index as u32)
            .expect("ambient declaration loader file id overflow"),
    )
}

fn map_prepare_error(
    error: AmbientDeclarationError,
    file_paths: &BTreeMap<FileId, PathBuf>,
) -> AmbientDeclarationLoadError {
    let stage = match error.stage {
        AmbientDeclarationStage::Parse
        | AmbientDeclarationStage::Bind
        | AmbientDeclarationStage::Check => AmbientDeclarationLoadStage::Prepare,
    };
    AmbientDeclarationLoadError {
        stage,
        path: file_paths.get(&error.file_id).cloned(),
        message: format!(
            "ambient declaration {} failed: {}",
            ambient_prepare_stage_label(error.stage),
            error.message
        ),
    }
}

fn ambient_prepare_stage_label(stage: AmbientDeclarationStage) -> &'static str {
    match stage {
        AmbientDeclarationStage::Parse => "parse",
        AmbientDeclarationStage::Bind => "bind",
        AmbientDeclarationStage::Check => "check",
    }
}

#[cfg(test)]
mod tests {
    use super::load_prepared_ambient_declarations_for_tsconfig;
    use crate::frontend::{
        CheckedCallTargetEvidenceKind, FileId, JsxMode, ParseGoal, ParseOptions,
        ReceiverMethodProofKind, ReceiverSlotGuardRequirement, SourceText, parse_source,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn check_script_with_project_ambient(
        config_path: &Path,
        file_id: u32,
        text: &str,
    ) -> (
        SourceText,
        crate::frontend::BoundSource,
        crate::frontend::CheckedSource,
    ) {
        let ambient = load_prepared_ambient_declarations_for_tsconfig(config_path)
            .expect("ambient declarations should load from tsconfig");
        let source = SourceText::new(FileId::new(file_id), text);
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("source should parse");
        assert!(
            parsed.lex_diagnostics.is_empty(),
            "{:#?}",
            parsed.lex_diagnostics
        );
        assert!(
            parsed.parse_diagnostics.is_empty(),
            "{:#?}",
            parsed.parse_diagnostics
        );
        let bound = ambient.bind_source(&source, &parsed);
        assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
        let checked = ambient.check_source(&source, &parsed, &bound);
        (source, bound, checked)
    }

    fn member_reference_types(checked: &crate::frontend::CheckedSource, name: &str) -> Vec<String> {
        checked
            .references
            .iter()
            .filter(|reference| reference.name == name)
            .map(|reference| reference.ty.to_string())
            .collect()
    }

    #[test]
    fn ambient_loader_merges_project_graph_declaration_files() {
        let root = temp_test_dir("ambient-project-graph");
        let shared = root.join("shared");
        let app = root.join("app");
        write_file(
            &shared.join("tsconfig.json"),
            "{\n\
               \"files\": [\"./service.d.ts\", \"./service.extra.d.ts\", \"./registry.d.ts\"]\n\
             }\n",
        );
        write_file(
            &shared.join("service.d.ts"),
            "declare interface Service {\n\
               run(input: string): number;\n\
             }\n",
        );
        write_file(
            &shared.join("service.extra.d.ts"),
            "declare interface Service {\n\
               label: string;\n\
             }\n",
        );
        write_file(
            &shared.join("registry.d.ts"),
            "declare namespace Registry {\n\
               export const version: number;\n\
             }\n",
        );
        write_file(
            &app.join("tsconfig.json"),
            "{\n\
               \"references\": [{ \"path\": \"../shared\" }]\n\
             }\n",
        );

        let (source, bound, checked) = check_script_with_project_ambient(
            &app.join("tsconfig.json"),
            4100,
            "function demo(service: Service) {\n\
               service.run(\"ok\");\n\
               service.label;\n\
               Registry.version;\n\
             }\n",
        );

        let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
        assert_eq!(
            member_reference_types(&checked, "service.label"),
            vec!["string"]
        );
        assert_eq!(
            checked
                .references
                .iter()
                .filter_map(|reference| {
                    source
                        .text_for_span(reference.span)
                        .filter(|text| text.trim() == "Registry.version")
                        .map(|_| reference.ty.to_string())
                })
                .collect::<Vec<_>>(),
            vec!["number"]
        );
        assert!(
            checked.call_target_evidence.iter().any(|fact| {
                source
                    .text_for_span(fact.span)
                    .is_some_and(|text| text.trim() == "service.run")
                    && matches!(
                        &fact.kind,
                        CheckedCallTargetEvidenceKind::ReceiverMethod {
                            receiver_type,
                            member_name,
                            proof_kind: ReceiverMethodProofKind::InterfaceMethod,
                            guard_requirement,
                        } if *receiver_type == service_symbol
                            && member_name == "run"
                            && *guard_requirement == ReceiverSlotGuardRequirement::NONE
                    )
            }),
            "{:#?}",
            checked.call_target_evidence
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ambient_loader_resolves_types_packages_from_type_roots() {
        let root = temp_test_dir("ambient-type-roots");
        let config_path = root.join("tsconfig.json");
        write_file(
            &config_path,
            "{\n\
               \"compilerOptions\": {\n\
                 \"typeRoots\": [\"./types\"],\n\
                 \"types\": [\"@runtime/env\"]\n\
               }\n\
             }\n",
        );
        write_file(
            &root.join("types/@runtime/env/package.json"),
            "{ \"types\": \"./dist/index.d.ts\" }\n",
        );
        write_file(
            &root.join("types/@runtime/env/dist/index.d.ts"),
            "declare namespace Env {\n\
               export interface Config {\n\
                 value: number;\n\
               }\n\
             }\n",
        );
        write_file(
            &root.join("types/ignored/index.d.ts"),
            "declare interface Ignored {\n\
               value: string;\n\
             }\n",
        );

        let (_, _, checked) = check_script_with_project_ambient(
            &config_path,
            4101,
            "function demo(config: Env.Config) {\n\
               config.value;\n\
             }\n",
        );

        assert_eq!(
            member_reference_types(&checked, "config.value"),
            vec!["number"]
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ambient_loader_discovers_include_exclude_declaration_files() {
        let root = temp_test_dir("ambient-include-exclude");
        let config_path = root.join("tsconfig.json");
        write_file(
            &config_path,
            "{\n\
               \"include\": [\"src/**/*.d.ts\", \"generated/**/*.d.ts\"],\n\
               \"exclude\": [\"generated/**/*\"]\n\
             }\n",
        );
        write_file(
            &root.join("src/service.d.ts"),
            "declare interface Service {\n\
               value: number;\n\
             }\n",
        );
        write_file(
            &root.join("src/nested/service.extra.d.ts"),
            "declare interface Service {\n\
               label: string;\n\
             }\n",
        );
        write_file(
            &root.join("generated/skipped.d.ts"),
            "declare namespace Skipped {\n\
               export const version: number;\n\
             }\n",
        );

        let (_, bound, checked) = check_script_with_project_ambient(
            &config_path,
            4102,
            "function demo(service: Service) {\n\
               service.value;\n\
               service.label;\n\
             }\n",
        );

        assert_eq!(
            member_reference_types(&checked, "service.value"),
            vec!["number"]
        );
        assert_eq!(
            member_reference_types(&checked, "service.label"),
            vec!["string"]
        );
        assert!(bound.resolve_symbol(bound.root_scope, "Skipped").is_none());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ambient_loader_merges_nested_type_package_declarations() {
        let root = temp_test_dir("ambient-type-package-nested");
        let config_path = root.join("tsconfig.json");
        write_file(
            &config_path,
            "{\n\
               \"compilerOptions\": {\n\
                 \"typeRoots\": [\"./types\"],\n\
                 \"types\": [\"@runtime/env\"]\n\
               }\n\
             }\n",
        );
        write_file(
            &root.join("types/@runtime/env/package.json"),
            "{ \"types\": \"./dist/index.d.ts\" }\n",
        );
        write_file(
            &root.join("types/@runtime/env/dist/index.d.ts"),
            "declare namespace Env {\n\
               export interface Config {\n\
                 value: number;\n\
               }\n\
             }\n",
        );
        write_file(
            &root.join("types/@runtime/env/dist/extra.d.ts"),
            "declare namespace Env {\n\
               export interface Config {\n\
                 enabled: boolean;\n\
               }\n\
             }\n",
        );

        let (_, _, checked) = check_script_with_project_ambient(
            &config_path,
            4103,
            "function demo(config: Env.Config) {\n\
               config.value;\n\
               config.enabled;\n\
             }\n",
        );

        assert_eq!(
            member_reference_types(&checked, "config.value"),
            vec!["number"]
        );
        assert_eq!(
            member_reference_types(&checked, "config.enabled"),
            vec!["boolean"]
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ambient_loader_invalidates_cached_declarations_after_file_changes() {
        let root = temp_test_dir("ambient-cache-invalidation");
        let config_path = root.join("tsconfig.json");
        let declaration_path = root.join("src/service.d.ts");
        write_file(
            &config_path,
            "{\n\
               \"include\": [\"src/**/*.d.ts\"]\n\
             }\n",
        );
        write_file(
            &declaration_path,
            "declare interface Service {\n\
               value: number;\n\
             }\n",
        );

        let (_, _, first_checked) = check_script_with_project_ambient(
            &config_path,
            4104,
            "function demo(service: Service) {\n\
               service.value;\n\
             }\n",
        );
        assert_eq!(
            member_reference_types(&first_checked, "service.value"),
            vec!["number"]
        );

        write_file(
            &declaration_path,
            "declare interface Service {\n\
               value: string;\n\
             }\n",
        );
        let (_, _, second_checked) = check_script_with_project_ambient(
            &config_path,
            4105,
            "function demo(service: Service) {\n\
               service.value;\n\
             }\n",
        );
        assert_eq!(
            member_reference_types(&second_checked, "service.value"),
            vec!["string"]
        );
        assert!(
            second_checked.diagnostics.is_empty(),
            "{:#?}",
            second_checked.diagnostics
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "ts4-ambient-{label}-{}-{unique}",
            std::process::id()
        ))
    }

    fn write_file(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent directory should exist");
        }
        fs::write(path, text).expect("test file should write");
    }
}
