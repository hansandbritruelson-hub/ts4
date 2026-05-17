use ts4::frontend::{
    DecoratorMode, FileId, FutureSyntaxPolicy, JsxMode, LanguageMode, ParseGoal, ParseOptions,
    SourceText, SyntaxNodeKind, parse_source,
};

#[test]
fn parser_builds_lossless_tree_for_core_script_statements() {
    let source = SourceText::new(
        FileId::new(7),
        "const value: number = foo(1, 2);\nif (value > 1) { return value; }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("Script"));
    assert!(dump.contains("VariableStatement"));
    assert!(dump.contains("TypeAnnotation"));
    assert!(dump.contains("CallExpression"));
    assert!(dump.contains("ArgumentList"));
    assert!(dump.contains("IfStatement"));
    assert!(dump.contains("ReturnStatement"));
    assert!(dump.contains("LineTerminator"));
    assert!(dump.contains("WhiteSpace"));
}

#[test]
fn parser_handles_module_imports_and_exports() {
    let source = SourceText::new(
        FileId::new(8),
        "import foo, { bar as baz } from \"pkg\";\nexport const answer = foo(baz);\n",
    );
    let parsed = parse_source(&source, ParseOptions::javascript(ParseGoal::Module)).unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("Module"));
    assert!(dump.contains("ImportDeclaration"));
    assert!(dump.contains("ImportClause"));
    assert!(dump.contains("ImportSpecifierList"));
    assert!(dump.contains("ExportDeclaration"));
    assert!(dump.contains("VariableStatement"));
}

#[test]
fn parser_reports_module_only_declarations_in_script_goal() {
    let source = SourceText::new(FileId::new(9), "import { foo } from \"pkg\";");
    let parsed = parse_source(&source, ParseOptions::default()).unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed
            .parse_diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.message.contains("require the Module parse goal") })
    );
}

#[test]
fn parser_exposes_function_constructor_root_and_event_stream() {
    let source = SourceText::new(FileId::new(10), "return (value) => value + 1;");
    let parsed = parse_source(&source, ParseOptions::function_constructor()).unwrap();

    assert_eq!(parsed.root.kind(), SyntaxNodeKind::FunctionConstructorBody);
    assert!(!parsed.events.is_empty());

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ReturnStatement"));
    assert!(dump.contains("ArrowFunctionExpression"));
    assert!(dump.contains("ParameterList"));
    assert!(dump.contains("BinaryExpression"));
}

#[test]
fn parser_handles_expression_level_type_arguments_for_calls_and_new() {
    let source = SourceText::new(
        FileId::new(20),
        "function makeDefault<T>(): T { throw 1; }\n\
         class Box<T> { value!: T; wrap<U>(): U { throw 1; } }\n\
         const value = makeDefault<string>();\n\
         const box = new Box<string>();\n\
         const wrapped = box.wrap<number>();\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("CallExpression"));
    assert!(dump.contains("NewExpression"));
    assert!(dump.contains("TypeArgumentList"));
    assert!(dump.contains("MemberExpression"));
}

#[test]
fn parser_handles_control_flow_and_loop_statements() {
    let source = SourceText::new(
        FileId::new(11),
        "outer: while (ready) {\n\
         do work(); while (next());\n\
         for (let index = 0; index < limit; index++) continue;\n\
         for (key in object) { break outer; }\n\
         for (const value of values) consume(value);\n\
        }\n",
    );
    let parsed = parse_source(&source, ParseOptions::javascript(ParseGoal::Script)).unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("LabeledStatement"));
    assert!(dump.contains("WhileStatement"));
    assert!(dump.contains("DoWhileStatement"));
    assert!(dump.contains("ForStatement"));
    assert!(dump.contains("ForInStatement"));
    assert!(dump.contains("ForOfStatement"));
    assert!(dump.contains("ContinueStatement"));
    assert!(dump.contains("BreakStatement"));
}

#[test]
fn parser_handles_switch_try_throw_debugger_and_with_statements() {
    let source = SourceText::new(
        FileId::new(12),
        "switch (tag) {\n\
         case 1:\n\
           debugger;\n\
           break;\n\
         default:\n\
           try { throw err; }\n\
           catch (caught: unknown) { with (ctx) value = caught; }\n\
           finally { cleanup(); }\n\
        }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("SwitchStatement"));
    assert!(dump.contains("CaseClause"));
    assert!(dump.contains("DefaultClause"));
    assert!(dump.contains("DebuggerStatement"));
    assert!(dump.contains("TryStatement"));
    assert!(dump.contains("CatchClause"));
    assert!(dump.contains("FinallyClause"));
    assert!(dump.contains("ThrowStatement"));
    assert!(dump.contains("WithStatement"));
}

#[test]
fn parser_handles_class_declarations_expressions_and_members() {
    let source = SourceText::new(
        FileId::new(13),
        "export default class Service<T> extends Base<T> implements Runnable, Disposable {\n\
         static { boot(); }\n\
         #value!: T;\n\
         constructor(source: T) { this.#value = source; }\n\
         async run(item: T): Promise<void> { return; }\n\
         get value(): T { return this.#value; }\n\
         set value(next: T) { this.#value = next; }\n\
        }\n\
        const expr = class Derived extends Service<number> {\n\
          method(): number { return 1; }\n\
        };\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ClassDeclaration"));
    assert!(dump.contains("ClassExpression"));
    assert!(dump.contains("HeritageClause"));
    assert!(dump.contains("ClassBody"));
    assert!(dump.contains("ClassStaticBlock"));
    assert!(dump.contains("PropertyDeclaration"));
    assert!(dump.contains("ConstructorDeclaration"));
    assert!(dump.contains("MethodDeclaration"));
    assert!(dump.contains("AccessorDeclaration"));
}

#[test]
fn parser_handles_exported_typescript_enum_namespace_and_types() {
    let source = SourceText::new(
        FileId::new(14),
        "export namespace Outer.Inner {\n\
         enum Kind { Alpha = 1, Beta }\n\
        }\n\
        export interface Shape<T> extends BaseShape<T> { value: T; }\n\
        export type Maybe<T> = Shape<T> | null;\n\
        export enum Flags { Ready, Done = 2 }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ExportDeclaration"));
    assert!(dump.contains("NamespaceDeclaration"));
    assert!(dump.contains("NamespaceBody"));
    assert!(dump.contains("EnumDeclaration"));
    assert!(dump.contains("EnumBody"));
    assert!(dump.contains("EnumMember"));
    assert!(dump.contains("InterfaceDeclaration"));
    assert!(dump.contains("InterfaceBody"));
    assert!(dump.contains("TypeAliasDeclaration"));
    assert!(dump.contains("HeritageClause"));
}

#[test]
fn parser_builds_structured_binding_patterns_in_declarations_and_for_headers() {
    let source = SourceText::new(
        FileId::new(15),
        "const { id: alias = fallback, nested: { value }, ...rest } = record;\n\
         let [head, , { deep: [item = init] }, ...tail] = list;\n\
         for (const { name, coords: [x, y = 1] } of items) consume(name, x, y);\n",
    );
    let parsed = parse_source(&source, ParseOptions::javascript(ParseGoal::Script)).unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ObjectBindingPattern"));
    assert!(dump.contains("ArrayBindingPattern"));
    assert!(dump.contains("BindingProperty"));
    assert!(dump.contains("BindingElement"));
    assert!(dump.contains("RestBindingElement"));
    assert!(dump.contains("ForOfStatement"));
}

#[test]
fn parser_builds_structured_binding_patterns_in_parameters_and_catch_bindings() {
    let source = SourceText::new(
        FileId::new(16),
        "function configure(\n\
           { port, host: name = defaultHost }: Config,\n\
           [first, ...others]: number[],\n\
         ) { return first; }\n\
         try { work(); }\n\
         catch ({ message, cause: [primary, ...restCauses] }: ErrorInfo) {\n\
           log(message, primary, restCauses);\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("FunctionDeclaration"));
    assert!(dump.contains("ParameterList"));
    assert!(dump.contains("ObjectBindingPattern"));
    assert!(dump.contains("ArrayBindingPattern"));
    assert!(dump.contains("BindingProperty"));
    assert!(dump.contains("RestBindingElement"));
    assert!(dump.contains("CatchClause"));
    assert!(dump.contains("TypeAnnotation"));
}

#[test]
fn parser_handles_conditional_yield_and_tagged_template_expressions() {
    let source = SourceText::new(
        FileId::new(17),
        "const result = ready ? primary : fallback ? nested : other;\n\
         condition ? yield value : yield* source;\n\
         const tagged = tag`value ${expr}`;\n\
         const plain = tag`done`;\n",
    );
    let parsed = parse_source(&source, ParseOptions::javascript(ParseGoal::Script)).unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ConditionalExpression"));
    assert!(dump.contains("YieldExpression"));
    assert!(dump.contains("TaggedTemplateExpression"));
    assert!(dump.contains("TemplateExpression"));
}

#[test]
fn parser_handles_typescript_module_extensions() {
    let source = SourceText::new(
        FileId::new(18),
        "import type Foo, { type Bar as Baz, Quux } from \"pkg\";\n\
         import Legacy = require(\"legacy\");\n\
         export type { Foo, type Baz as Renamed } from \"pkg\";\n\
         export = Legacy;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ImportDeclaration"));
    assert!(dump.contains("ImportEqualsDeclaration"));
    assert!(dump.contains("ExternalModuleReference"));
    assert!(dump.contains("ExportDeclaration"));
    assert!(dump.contains("ExportAssignment"));
    assert!(dump.contains("ImportSpecifierList"));
    assert!(dump.contains("ExportSpecifierList"));
}

#[test]
fn parser_handles_typescript_expression_extensions_and_module_meta_properties() {
    let source = SourceText::new(
        FileId::new(19),
        "const loaded = import(\"./worker\");\n\
         const href = import.meta.url;\n\
         function Box(value: unknown) {\n\
           const cast = value as Foo<string | Bar>;\n\
           const checked = value satisfies Foo & Bar;\n\
           const chained = maybe!.prop!.call();\n\
           return new.target ?? cast!;\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("MetaPropertyExpression"));
    assert!(dump.contains("AsExpression"));
    assert!(dump.contains("SatisfiesExpression"));
    assert!(dump.contains("NonNullExpression"));
    assert!(dump.contains("CallExpression"));
}

#[test]
fn parser_handles_jsx_elements_fragments_and_spread_attributes() {
    let source = SourceText::new(
        FileId::new(20),
        "const view = <Panel title=\"hi\" {...props}>\n\
           before <Item kind=\"primary\" />\n\
           <>{value}<Inner>{more}</Inner></>\n\
         </Panel>;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Enabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("JsxElement"));
    assert!(dump.contains("JsxOpeningElement"));
    assert!(dump.contains("JsxSelfClosingElement"));
    assert!(dump.contains("JsxFragment"));
    assert!(dump.contains("JsxAttribute"));
    assert!(dump.contains("JsxSpreadAttribute"));
    assert!(dump.contains("JsxExpression"));
    assert!(dump.contains("JsxText"));
}

#[test]
fn parser_uses_tsx_lookahead_for_generic_arrow_functions() {
    let source = SourceText::new(
        FileId::new(21),
        "const identity = <T,>(value: T): T => <Box value={value} />;\n\
         const later = async <T>(value: T) => value;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Enabled),
    )
    .unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("ArrowFunctionExpression").count() >= 2);
    assert!(dump.contains("TypeAnnotation"));
    assert!(dump.contains("JsxSelfClosingElement"));
}

#[test]
fn parser_handles_typescript_legacy_decorators_on_exports_members_and_parameters() {
    let source = SourceText::new(
        FileId::new(22),
        "@sealed\n\
         export class Service {\n\
           @tracked state = 1;\n\
           @memo get value(): number { return this.state; }\n\
           @logged method(@inject input: number): number { return input; }\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::new(
            ParseGoal::Module,
            LanguageMode::TypeScript,
            JsxMode::Disabled,
            DecoratorMode::TypeScriptLegacy,
            FutureSyntaxPolicy::StableOnly,
        ),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("Decorator").count() >= 5, "{dump}");
    assert!(dump.contains("ExportDeclaration"));
    assert!(dump.contains("ClassDeclaration"));
    assert!(dump.contains("PropertyDeclaration"));
    assert!(dump.contains("AccessorDeclaration"));
    assert!(dump.contains("MethodDeclaration"));
    assert!(dump.contains("Parameter"));
}

#[test]
fn parser_handles_stage3_decorators_in_javascript_modules() {
    let source = SourceText::new(
        FileId::new(23),
        "@sealed export class Service {\n\
           @bound method() { return 1; }\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::new(
            ParseGoal::Module,
            LanguageMode::JavaScript,
            JsxMode::Disabled,
            DecoratorMode::EcmaStage3,
            FutureSyntaxPolicy::Stage3,
        ),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("Decorator").count() >= 2, "{dump}");
    assert!(dump.contains("ExportDeclaration"));
    assert!(dump.contains("ClassDeclaration"));
    assert!(dump.contains("MethodDeclaration"));
}

#[test]
fn parser_handles_ambient_typescript_declarations_and_signature_only_forms() {
    let source = SourceText::new(
        FileId::new(24),
        "declare function overload(value: string): string;\n\
         declare abstract class Service {\n\
           constructor(name: string);\n\
           abstract run(input: string): void;\n\
           get value(): string;\n\
           set value(next: string);\n\
         }\n\
         declare global {\n\
           var sharedState: number;\n\
         }\n\
         declare namespace Api {\n\
           export function create(): Service;\n\
         }\n\
         const enum LocalFlags { Ready, Done }\n\
         export const enum SharedFlags { Start }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("FunctionDeclaration").count() >= 2, "{dump}");
    assert!(dump.contains("ClassDeclaration"));
    assert!(dump.contains("ConstructorDeclaration"));
    assert!(dump.contains("MethodDeclaration"));
    assert!(dump.contains("AccessorDeclaration"));
    assert!(dump.matches("NamespaceDeclaration").count() >= 2, "{dump}");
    assert!(dump.contains("NamespaceBody"));
    assert!(dump.matches("EnumDeclaration").count() >= 2, "{dump}");
    assert!(dump.contains("ExportDeclaration"));
}

#[test]
fn parser_handles_ambient_external_modules_and_export_import_aliases() {
    let source = SourceText::new(
        FileId::new(25),
        "declare module \"@pkg/core\" {\n\
           export import Legacy = require(\"legacy\");\n\
           export import Shapes = Outer.Inner;\n\
           export interface Shape { value: string; }\n\
         }\n\
         export import RootAlias = Ns.Value;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("NamespaceDeclaration"));
    assert!(
        dump.matches("ImportEqualsDeclaration").count() >= 3,
        "{dump}"
    );
    assert!(dump.contains("ExternalModuleReference"));
    assert!(dump.contains("QualifiedName"));
    assert!(dump.matches("ExportDeclaration").count() >= 3, "{dump}");
    assert!(dump.contains("InterfaceDeclaration"));
}

#[test]
fn parser_handles_namespace_reexports_export_as_namespace_and_default_interfaces() {
    let source = SourceText::new(
        FileId::new(34),
        "export * as runtime from \"./runtime\";\n\
         export type * as types from \"./types\";\n\
         export as namespace Ts4;\n\
         export default interface Service {\n\
           run(): void;\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("ExportDeclaration").count() >= 4, "{dump}");
    assert!(dump.matches("ExportNamespaceClause").count() >= 2, "{dump}");
    assert!(dump.contains("ExportAsNamespaceClause"));
    assert!(dump.contains("InterfaceDeclaration"));
}

#[test]
fn parser_allows_anonymous_function_expressions() {
    let source = SourceText::new(
        FileId::new(26),
        "const factory = function (): number { return 1; };\n\
         const asyncFactory = async function () { return 2; };\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("FunctionExpression").count() >= 2, "{dump}");
}

#[test]
fn parser_handles_optional_chains_using_declarations_and_import_attributes() {
    let source = SourceText::new(
        FileId::new(27),
        "import config from \"./config.json\" with { type: \"json\", mode: importMode };\n\
         export { config } from \"./config.json\" with { type: \"json\" };\n\
         await using asyncResource = openAsync();\n\
         using resource = openSync(), { nested } = bundle;\n\
         class Service {\n\
           accessor state = 1;\n\
           method() { return this?.state?.toString?.(); }\n\
         }\n\
         const result = maybe?.prop?.[index]?.(arg)?.value;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::new(
            ParseGoal::Module,
            LanguageMode::TypeScript,
            JsxMode::Disabled,
            DecoratorMode::Disabled,
            FutureSyntaxPolicy::Stage3,
        ),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.matches("ImportAttributes").count() >= 2, "{dump}");
    assert!(dump.matches("ImportAttribute").count() >= 3, "{dump}");
    assert!(dump.matches("UsingDeclaration").count() >= 2, "{dump}");
    assert!(dump.matches("MemberExpression").count() >= 5, "{dump}");
    assert!(dump.matches("CallExpression").count() >= 3, "{dump}");
    assert!(dump.contains("PropertyDeclaration"));
}

#[test]
fn parser_reports_import_attributes_when_stage3_is_disabled() {
    let source = SourceText::new(
        FileId::new(28),
        "import config from \"./config.json\" with { type: \"json\" };\n",
    );
    let parsed = parse_source(&source, ParseOptions::javascript(ParseGoal::Module)).unwrap();

    assert!(parsed.lex_diagnostics.is_empty());
    assert!(parsed.parse_diagnostics.iter().any(|diagnostic| {
        diagnostic
            .message
            .contains("import attributes require Stage 3 syntax mode")
    }));
}

#[test]
fn parser_handles_object_literal_shorthand_computed_methods_and_accessors() {
    let source = SourceText::new(
        FileId::new(29),
        "const obj = {\n\
           value,\n\
           named: value,\n\
           get count(): number { return this.current; },\n\
           set count(next: number) { this.current = next; },\n\
           async load(input: number): Promise<number> { return input; },\n\
           *[iteratorKey]() { yield value; },\n\
           async *stream() { yield await this.load(value); },\n\
           [dynamicKey](item: number): number { return item; },\n\
           async() { return value; },\n\
           get() { return value; },\n\
         };\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ObjectExpression"));
    assert!(dump.matches("ObjectProperty").count() >= 2, "{dump}");
    assert!(dump.matches("AccessorDeclaration").count() >= 2, "{dump}");
    assert!(dump.matches("MethodDeclaration").count() >= 5, "{dump}");
    assert!(dump.contains("YieldExpression"));
    assert!(dump.contains("AwaitExpression"));
    assert!(dump.contains("ParameterList"));
}

#[test]
fn parser_handles_computed_class_accessors_and_async_methods() {
    let source = SourceText::new(
        FileId::new(30),
        "class Service {\n\
           get [Symbol.toStringTag](): string { return \"Service\"; }\n\
           set [setterKey](next: string) { this.value = next; }\n\
           async [loader](input: string): Promise<string> { return input; }\n\
           async *[streamKey]() { yield await this[loader](\"item\"); }\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("ClassDeclaration"));
    assert!(dump.matches("AccessorDeclaration").count() >= 2, "{dump}");
    assert!(dump.matches("MethodDeclaration").count() >= 2, "{dump}");
    assert!(dump.contains("YieldExpression"));
    assert!(dump.contains("AwaitExpression"));
}

#[test]
fn parser_builds_structured_nodes_for_advanced_typescript_types() {
    let source = SourceText::new(
        FileId::new(31),
        "type Flags<T> = { readonly [K in keyof T as K]?: T[K][] };\n\
         type Factory<T> = new (value: T) => Box<T>;\n\
         type Mapper = <T>(value: T) => value is T;\n\
         type Result<T> = (T & { ready: true })[keyof T] extends string ? readonly [T?, ...T[]] : never;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    for needle in [
        "TypeAliasDeclaration",
        "TypeParameterList",
        "MappedType",
        "MappedTypeParameter",
        "TypeOperator",
        "IndexedAccessType",
        "ArrayType",
        "ConstructorType",
        "FunctionType",
        "TypePredicate",
        "ConditionalType",
        "IntersectionType",
        "TupleType",
        "TupleTypeElement",
    ] {
        assert!(dump.contains(needle), "missing {needle} in dump:\n{dump}");
    }
}

#[test]
fn parser_accepts_ambient_mapped_types_with_trailing_separators() {
    let source = SourceText::new(
        FileId::new(32),
        "declare type Wrapped<T> = {\n\
           [K in keyof T]-?: T[K] extends string ? { text: T[K] } : { raw: T[K] };\n\
         };\n\
         declare function wrap<T>(value: T): Wrapped<T>;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    for needle in [
        "TypeAliasDeclaration",
        "MappedType",
        "ConditionalType",
        "FunctionDeclaration",
    ] {
        assert!(dump.contains(needle), "missing {needle} in dump:\n{dump}");
    }
}

#[test]
fn parser_recovers_from_stray_top_level_braces_without_stalling() {
    let source = SourceText::new(
        FileId::new(34),
        "type Value = number;\n}\nconst next = 1;\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

    assert!(
        parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        parsed.lex_diagnostics
    );
    assert!(
        parsed
            .parse_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("unsupported statement")),
        "{:#?}",
        parsed.parse_diagnostics
    );

    let dump = parsed.debug_dump(&source);
    assert!(dump.contains("TypeAliasDeclaration"), "{dump}");
    assert!(dump.contains("VariableStatement"), "{dump}");
}

#[test]
fn parser_builds_structured_interface_members() {
    let source = SourceText::new(
        FileId::new(33),
        "interface ServiceShape<T> extends BaseShape<T> {\n\
           readonly [key: string]: T;\n\
           method?<U>(value: U): T | U;\n\
           callable?: (input: T) => boolean;\n\
           value?: T[];\n\
         }\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    for needle in [
        "InterfaceDeclaration",
        "InterfaceBody",
        "HeritageClause",
        "IndexSignature",
        "MethodSignature",
        "PropertySignature",
        "FunctionType",
        "UnionType",
        "ArrayType",
    ] {
        assert!(dump.contains(needle), "missing {needle} in dump:\n{dump}");
    }
}

#[test]
fn parser_builds_structured_type_literal_members_and_queries() {
    let source = SourceText::new(
        FileId::new(32),
        "type ServiceShape<T> = {\n\
           readonly [key: string]: T;\n\
           (input: T): typeof Registry.Service;\n\
           new (value: T): Box<T>;\n\
           method?<U>(value: U): T | U;\n\
           value?: T[];\n\
         };\n",
    );
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();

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

    let dump = parsed.debug_dump(&source);
    for needle in [
        "TypeLiteral",
        "IndexSignature",
        "CallSignature",
        "ConstructSignature",
        "MethodSignature",
        "PropertySignature",
        "TypeQuery",
        "UnionType",
        "ArrayType",
        "TypeReference",
        "QualifiedName",
    ] {
        assert!(dump.contains(needle), "missing {needle} in dump:\n{dump}");
    }
}
