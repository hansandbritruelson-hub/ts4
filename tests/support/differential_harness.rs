use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ts4::frontend::{
    BindDiagnostic, FileId, ParseDiagnostic, ParseOptions, SourceText, bind_parsed_source,
    check_parsed_source, load_prepared_ambient_declarations_for_tsconfig, parse_source,
};

#[derive(Clone, Copy)]
pub struct ParserDifferentialCase {
    pub name: &'static str,
    pub file_id: u32,
    pub text: &'static str,
    pub options: ParseOptions,
}

#[derive(Clone, Copy)]
pub struct CheckerDifferentialCase {
    pub name: &'static str,
    pub file_id: u32,
    pub text: &'static str,
    pub options: ParseOptions,
}

#[derive(Clone, Copy)]
pub struct DifferentialFixtureFile {
    pub path: &'static str,
    pub text: &'static str,
}

#[derive(Clone, Copy)]
pub struct CheckerProjectDifferentialCase {
    pub name: &'static str,
    pub workspace_label: &'static str,
    pub config_path: &'static str,
    pub source_path: &'static str,
    pub file_id: u32,
    pub options: ParseOptions,
    pub files: &'static [DifferentialFixtureFile],
}

static NEXT_TEMP_WORKSPACE_ID: AtomicU64 = AtomicU64::new(1);

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let unique_suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let unique_id = NEXT_TEMP_WORKSPACE_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "ts4-differential-{label}-{}-{unique_suffix}-{unique_id}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("temporary differential workspace should be created");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn render_parser_diagnostic_starts(cases: &[ParserDifferentialCase]) -> String {
    let mut rendered = String::new();
    for case in cases {
        let source = SourceText::new(FileId::new(case.file_id), case.text);
        let parsed = parse_source(&source, case.options).unwrap_or_else(|error| {
            panic!("failed to configure parser for `{}`: {error:?}", case.name)
        });
        write_case_header(&mut rendered, case.name);
        let mut starts = parsed
            .lex_diagnostics
            .iter()
            .map(|diagnostic| diagnostic.span.start())
            .collect::<Vec<_>>();
        starts.extend(
            parsed
                .parse_diagnostics
                .iter()
                .map(|diagnostic| diagnostic.span.start()),
        );
        write_diagnostic_starts(&mut rendered, &source, starts);
    }
    rendered
}

pub fn render_checker_diagnostic_starts(cases: &[CheckerDifferentialCase]) -> String {
    let mut rendered = String::new();
    for case in cases {
        let source = SourceText::new(FileId::new(case.file_id), case.text);
        let parsed = parse_source(&source, case.options).unwrap_or_else(|error| {
            panic!("failed to configure parser for `{}`: {error:?}", case.name)
        });
        assert_case_has_no_parse_diagnostics(
            case.name,
            &parsed.lex_diagnostics,
            &parsed.parse_diagnostics,
        );
        let bound = bind_parsed_source(&source, &parsed);
        assert_case_has_no_bind_diagnostics(case.name, &bound.diagnostics);
        let checked = check_parsed_source(&source, &parsed, &bound);
        write_case_header(&mut rendered, case.name);
        let starts = checked
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.span.start())
            .collect::<Vec<_>>();
        write_diagnostic_starts(&mut rendered, &source, starts);
    }
    rendered
}

pub fn render_checker_project_diagnostic_starts(
    cases: &[CheckerProjectDifferentialCase],
) -> String {
    let mut rendered = String::new();
    for case in cases {
        let workspace = TempWorkspace::new(case.workspace_label);
        write_workspace_files(workspace.path(), case.files);

        let config_path = workspace.path().join(case.config_path);
        let source_path = workspace.path().join(case.source_path);
        let ambient =
            load_prepared_ambient_declarations_for_tsconfig(&config_path).unwrap_or_else(|error| {
                panic!(
                    "failed to load ambient declarations for `{}` from {}: {error}",
                    case.name,
                    config_path.display()
                )
            });
        let source_text = fs::read_to_string(&source_path).unwrap_or_else(|error| {
            panic!(
                "failed to read differential source for `{}` from {}: {error}",
                case.name,
                source_path.display()
            )
        });
        let source = SourceText::new(FileId::new(case.file_id), source_text);
        let parsed = parse_source(&source, case.options).unwrap_or_else(|error| {
            panic!("failed to configure parser for `{}`: {error:?}", case.name)
        });
        assert_case_has_no_parse_diagnostics(
            case.name,
            &parsed.lex_diagnostics,
            &parsed.parse_diagnostics,
        );
        let bound = ambient.bind_source(&source, &parsed);
        assert_case_has_no_bind_diagnostics(case.name, &bound.diagnostics);
        let checked = ambient.check_source(&source, &parsed, &bound);
        write_case_header(&mut rendered, case.name);
        let starts = checked
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.span.start())
            .collect::<Vec<_>>();
        write_diagnostic_starts(&mut rendered, &source, starts);
    }
    rendered
}

fn write_case_header(output: &mut String, name: &str) {
    let _ = writeln!(output, "{name}:");
}

fn write_workspace_files(root: &Path, files: &[DifferentialFixtureFile]) {
    for file in files {
        let path = root.join(file.path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|error| {
                panic!(
                    "failed to create parent directory {}: {error}",
                    parent.display()
                )
            });
        }
        fs::write(&path, file.text).unwrap_or_else(|error| {
            panic!(
                "failed to write differential fixture {}: {error}",
                path.display()
            )
        });
    }
}

fn write_diagnostic_starts<I>(output: &mut String, source: &SourceText, starts: I)
where
    I: IntoIterator<Item = ts4::frontend::TextOffset>,
{
    let mut markers = starts
        .into_iter()
        .map(|start| {
            let line_column = source
                .line_column(start)
                .expect("diagnostic start should map into the source");
            (line_column.line_index + 1, line_column.column_utf8 + 1)
        })
        .collect::<Vec<_>>();
    markers.sort_unstable();
    markers.dedup();
    if markers.is_empty() {
        output.push_str("  ok\n");
        return;
    }
    for (line, column) in markers {
        let _ = writeln!(output, "  {line}:{column}");
    }
}

fn assert_case_has_no_parse_diagnostics(
    case_name: &str,
    lex_diagnostics: &[ts4::frontend::LexError],
    parse_diagnostics: &[ParseDiagnostic],
) {
    assert!(
        lex_diagnostics.is_empty(),
        "case `{case_name}` unexpectedly produced lex diagnostics: {lex_diagnostics:#?}"
    );
    assert!(
        parse_diagnostics.is_empty(),
        "case `{case_name}` unexpectedly produced parse diagnostics: {parse_diagnostics:#?}"
    );
}

fn assert_case_has_no_bind_diagnostics(case_name: &str, bind_diagnostics: &[BindDiagnostic]) {
    assert!(
        bind_diagnostics.is_empty(),
        "case `{case_name}` unexpectedly produced bind diagnostics: {bind_diagnostics:#?}"
    );
}
