mod support;

use support::snapshot_harness::assert_snapshot;
use ts4::frontend::{
    DecoratorMode, FileId, FutureSyntaxPolicy, JsxMode, LanguageMode, ParseGoal, ParseOptions,
    SourceText, parse_source,
};

fn assert_parser_snapshot(
    name: &str,
    file_id: u32,
    text: &str,
    options: ParseOptions,
    expected: &str,
) {
    let source = SourceText::new(FileId::new(file_id), text);
    let parsed = parse_source(&source, options).unwrap();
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
    assert_snapshot(name, &parsed.debug_dump(&source), expected);
}

#[test]
fn parser_golden_typescript_module_surface() {
    assert_parser_snapshot(
        "parser_golden_typescript_module_surface",
        700,
        "import type Foo, { type Bar as Baz, Quux } from \"pkg\";\n\
declare module \"pkg\" {\n\
  export interface Service { run(): void; }\n\
}\n\
export import Alias = Namespace.Inner;\n\
export = Alias;\n",
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
        include_str!("snapshots/frontend_parser_module.txt"),
    );
}

#[test]
fn parser_golden_control_flow_and_binding_surface() {
    assert_parser_snapshot(
        "parser_golden_control_flow_and_binding_surface",
        701,
        "for (const { name, coords: [x, y = 1] } of items) {\n\
  switch (name) {\n\
    case \"ready\":\n\
      break;\n\
    default:\n\
      continue;\n\
  }\n\
}\n\
try { throw err; } catch ({ message }) { use(message); } finally { cleanup(); }\n",
        ParseOptions::javascript(ParseGoal::Script),
        include_str!("snapshots/frontend_parser_control_flow.txt"),
    );
}

#[test]
fn parser_golden_jsx_and_decorator_surface() {
    assert_parser_snapshot(
        "parser_golden_jsx_and_decorator_surface",
        702,
        "@sealed export class Service {\n\
  @memo method(@inject value: number) { return <Box value={value} />; }\n\
}\n\
const identity = <T,>(value: T) => <Item value={value} />;\n",
        ParseOptions::new(
            ParseGoal::Module,
            LanguageMode::TypeScript,
            JsxMode::Enabled,
            DecoratorMode::TypeScriptLegacy,
            FutureSyntaxPolicy::StableOnly,
        ),
        include_str!("snapshots/frontend_parser_jsx_decorators.txt"),
    );
}
