use ts4::frontend::{
    DecoratorMode, ExportEntryKind, FileId, FutureSyntaxPolicy, ImportEntryKind, JsxMode,
    LanguageMode, ParseGoal, ParseOptions, ScopeId, ScopeKind, SourceText, bind_parsed_source,
    parse_source,
};

fn bind_typescript_module(file_id: u32, text: &str) -> (SourceText, ts4::frontend::BoundSource) {
    let source = SourceText::new(FileId::new(file_id), text);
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
    let bound = bind_parsed_source(&source, &parsed);
    (source, bound)
}

fn bind_typescript_script(file_id: u32, text: &str) -> (SourceText, ts4::frontend::BoundSource) {
    let source = SourceText::new(FileId::new(file_id), text);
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
    let bound = bind_parsed_source(&source, &parsed);
    (source, bound)
}

fn child_scopes_of_kind(
    bound: &ts4::frontend::BoundSource,
    parent: ScopeId,
    kind: ScopeKind,
) -> Vec<ScopeId> {
    bound
        .scope(parent)
        .children
        .iter()
        .copied()
        .filter(|scope| bound.scope(*scope).kind == kind)
        .collect()
}

#[test]
fn binder_tracks_module_symbols_imports_and_exports() {
    let (_, bound) = bind_typescript_module(
        30,
        "import foo, { type Bar as Baz, Quux } from \"pkg\";\n\
         export class Service<T> {\n\
           method(input: number) {\n\
             const local = () => input;\n\
             return local();\n\
           }\n\
         }\n\
         export const { answer: alias } = payload;\n\
         export { foo as defaultAlias, Quux };\n",
    );

    let root = bound.root_scope;
    assert_eq!(bound.scope(root).kind, ScopeKind::Module);
    for name in ["foo", "Baz", "Quux", "Service", "alias"] {
        assert!(
            bound.lookup_symbol(root, name).is_some(),
            "missing root symbol {name}"
        );
    }

    let baz = bound.lookup_symbol(root, "Baz").unwrap();
    let baz_decl = bound.declaration(bound.symbol(baz).declarations[0]);
    assert!(baz_decl.type_only);

    assert_eq!(bound.imports.len(), 3);
    assert!(bound.imports.iter().any(|entry| {
        matches!(entry.kind, ImportEntryKind::Default)
            && bound.symbol(entry.local_symbol).name == "foo"
            && entry.module_specifier.as_deref() == Some("pkg")
    }));
    assert!(bound.imports.iter().any(|entry| {
        matches!(entry.kind, ImportEntryKind::Named)
            && bound.symbol(entry.local_symbol).name == "Baz"
            && entry.imported_name.as_deref() == Some("Bar")
            && entry.type_only
    }));
    assert!(bound.imports.iter().any(|entry| {
        matches!(entry.kind, ImportEntryKind::Named)
            && bound.symbol(entry.local_symbol).name == "Quux"
            && entry.imported_name.as_deref() == Some("Quux")
            && !entry.type_only
    }));

    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Service"
            && entry.local_name.as_deref() == Some("Service")
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "alias"
            && entry.local_name.as_deref() == Some("alias")
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "defaultAlias"
            && entry.local_name.as_deref() == Some("foo")
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Quux"
            && entry.local_name.as_deref() == Some("Quux")
    }));
}

#[test]
fn binder_separates_function_block_and_catch_scopes() {
    let (_, bound) = bind_typescript_script(
        31,
        "const top = 1;\n\
         function outer(arg: number, { nested = class Inner {} }: Box) {\n\
           var hoisted = arg;\n\
           if (top) {\n\
             let blockLocal = () => arg;\n\
             class Scoped {}\n\
           }\n\
           try { work(); }\n\
           catch ({ message }: ErrorInfo) {\n\
             const caught = message;\n\
           }\n\
         }\n",
    );

    let root = bound.root_scope;
    assert!(bound.lookup_symbol(root, "top").is_some());
    assert!(bound.lookup_symbol(root, "outer").is_some());
    assert!(bound.lookup_symbol(root, "hoisted").is_none());

    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)
        .into_iter()
        .next()
        .expect("outer function scope should exist");
    for name in ["arg", "nested", "hoisted"] {
        assert!(
            bound.lookup_symbol(function_scope, name).is_some(),
            "missing function-scope symbol {name}"
        );
    }
    assert!(bound.lookup_symbol(function_scope, "blockLocal").is_none());

    let block_scope = child_scopes_of_kind(&bound, function_scope, ScopeKind::Block)
        .into_iter()
        .find(|scope| bound.lookup_symbol(*scope, "blockLocal").is_some())
        .expect("if-block scope should carry blockLocal");
    assert!(bound.lookup_symbol(block_scope, "Scoped").is_some());
    assert!(bound.resolve_symbol(block_scope, "arg").is_some());

    let catch_scope = child_scopes_of_kind(&bound, function_scope, ScopeKind::Catch)
        .into_iter()
        .next()
        .expect("catch scope should exist");
    assert!(bound.lookup_symbol(catch_scope, "message").is_some());

    let catch_block = child_scopes_of_kind(&bound, catch_scope, ScopeKind::Block)
        .into_iter()
        .next()
        .expect("catch block scope should exist");
    assert!(bound.lookup_symbol(catch_block, "caught").is_some());
}

#[test]
fn binder_reuses_namespace_symbols_for_dotted_and_reopened_namespaces() {
    let (_, bound) = bind_typescript_module(
        32,
        "namespace Outer.Inner {\n\
           export interface Shape { value: string; }\n\
         }\n\
         namespace Outer {\n\
           export enum Kind { Ready }\n\
         }\n",
    );

    let root = bound.root_scope;
    let outer = bound
        .lookup_symbol(root, "Outer")
        .expect("Outer symbol should exist");
    assert_eq!(bound.symbol(outer).declarations.len(), 2);

    let outer_scope = bound
        .symbol(outer)
        .namespace_scope
        .expect("Outer namespace scope");
    let inner = bound
        .lookup_symbol(outer_scope, "Inner")
        .expect("Inner namespace symbol should exist");
    let kind = bound
        .lookup_symbol(outer_scope, "Kind")
        .expect("Kind enum symbol should exist");
    assert!(!bound.symbol(kind).declarations.is_empty());

    let inner_scope = bound
        .symbol(inner)
        .namespace_scope
        .expect("Inner namespace scope");
    assert!(bound.lookup_symbol(inner_scope, "Shape").is_some());
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == outer_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Kind"
    }));
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == inner_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Shape"
    }));
}

#[test]
fn binder_tracks_anonymous_default_exports_without_local_symbol() {
    let (_, bound) = bind_typescript_module(
        33,
        "export default class {\n\
           method() { return 1; }\n\
         }\n",
    );

    let default_export = bound
        .exports
        .iter()
        .find(|entry| matches!(entry.kind, ExportEntryKind::Default))
        .expect("default export should exist");
    assert_eq!(default_export.exported_name, "default");
    assert!(default_export.local_symbol.is_none());
    assert!(bound.scope(bound.root_scope).symbols.is_empty());
}

#[test]
fn binder_ignores_decorators_while_preserving_export_and_scope_binding() {
    let source = SourceText::new(
        FileId::new(34),
        "@sealed\n\
         export class Service {\n\
           @logged method(@inject input: number) {\n\
             const local = input;\n\
             return local;\n\
           }\n\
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

    let bound = bind_parsed_source(&source, &parsed);
    let root = bound.root_scope;
    let service = bound
        .lookup_symbol(root, "Service")
        .expect("Service symbol should exist");
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Service"
            && entry.local_symbol == Some(service)
    }));

    let class_scope = child_scopes_of_kind(&bound, root, ScopeKind::Class)
        .into_iter()
        .next()
        .expect("class scope should exist");
    let method_scope = child_scopes_of_kind(&bound, class_scope, ScopeKind::Function)
        .into_iter()
        .next()
        .expect("method scope should exist");

    assert!(bound.lookup_symbol(method_scope, "input").is_some());
    assert!(bound.lookup_symbol(method_scope, "local").is_some());
}

#[test]
fn binder_tracks_ambient_namespaces_and_exported_declarations() {
    let (_, bound) = bind_typescript_module(
        35,
        "declare namespace Api {\n\
           export function create(input: string): Result;\n\
           export const enum Flags { Ready, Done }\n\
         }\n\
         export declare abstract class Service {\n\
           constructor(name: string);\n\
           abstract run(input: string): void;\n\
         }\n\
         declare global {\n\
           var sharedState: number;\n\
         }\n",
    );

    let root = bound.root_scope;
    let api = bound
        .lookup_symbol(root, "Api")
        .expect("Api symbol should exist");
    let service = bound
        .lookup_symbol(root, "Service")
        .expect("Service symbol should exist");
    let global = bound
        .lookup_symbol(root, "global")
        .expect("global augmentation symbol should exist");

    let api_scope = bound
        .symbol(api)
        .namespace_scope
        .expect("Api namespace scope should exist");
    assert!(bound.lookup_symbol(api_scope, "create").is_some());
    assert!(bound.lookup_symbol(api_scope, "Flags").is_some());
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == api_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "create"
    }));
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == api_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Flags"
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Service"
            && entry.local_symbol == Some(service)
    }));

    let global_scope = bound
        .symbol(global)
        .namespace_scope
        .expect("global augmentation scope should exist");
    assert!(bound.lookup_symbol(global_scope, "sharedState").is_some());
}

#[test]
fn binder_merges_namespace_and_module_reopenings_with_compatible_declarations() {
    let (_, bound) = bind_typescript_module(
        36,
        "export class Album {}\n\
         export namespace Album {\n\
           export interface Label { text: string; }\n\
         }\n\
         export function build(input: string) { return input; }\n\
         export namespace build {\n\
           export const version = 1;\n\
         }\n\
         export enum Kind { Ready }\n\
         export namespace Kind {\n\
           export const description = \"ready\";\n\
         }\n\
         export module Registry {\n\
           export const count = 1;\n\
         }\n\
         export namespace Registry {\n\
           export interface Snapshot { total: number; }\n\
         }\n\
         interface Shape { value: string; }\n\
         interface Shape { size: number; }\n",
    );

    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);

    let root = bound.root_scope;
    for name in ["Album", "build", "Kind", "Registry", "Shape"] {
        assert!(
            bound.lookup_symbol(root, name).is_some(),
            "missing merged symbol {name}"
        );
    }

    let album = bound.lookup_symbol(root, "Album").unwrap();
    assert_eq!(bound.symbol(album).declarations.len(), 2);
    let album_scope = bound
        .symbol(album)
        .namespace_scope
        .expect("Album namespace scope should exist");
    assert!(bound.lookup_symbol(album_scope, "Label").is_some());

    let build = bound.lookup_symbol(root, "build").unwrap();
    assert_eq!(bound.symbol(build).declarations.len(), 2);
    let build_scope = bound
        .symbol(build)
        .namespace_scope
        .expect("build namespace scope should exist");
    assert!(bound.lookup_symbol(build_scope, "version").is_some());

    let kind = bound.lookup_symbol(root, "Kind").unwrap();
    assert_eq!(bound.symbol(kind).declarations.len(), 2);
    let kind_scope = bound
        .symbol(kind)
        .namespace_scope
        .expect("Kind namespace scope should exist");
    assert!(bound.lookup_symbol(kind_scope, "description").is_some());

    let registry = bound.lookup_symbol(root, "Registry").unwrap();
    assert_eq!(bound.symbol(registry).declarations.len(), 2);
    let registry_scope = bound
        .symbol(registry)
        .namespace_scope
        .expect("Registry namespace scope should exist");
    assert!(bound.lookup_symbol(registry_scope, "count").is_some());
    assert!(bound.lookup_symbol(registry_scope, "Snapshot").is_some());

    let shape = bound.lookup_symbol(root, "Shape").unwrap();
    assert_eq!(bound.symbol(shape).declarations.len(), 2);
    assert!(bound.symbol(shape).namespace_scope.is_none());
}

#[test]
fn binder_tracks_ambient_external_modules_and_exported_import_equals_aliases() {
    let (_, bound) = bind_typescript_module(
        37,
        "declare module \"@pkg/core\" {\n\
           export import Legacy = require(\"legacy\");\n\
           export interface Shape { value: string; }\n\
         }\n\
         declare module \"@pkg/core\" {\n\
           export namespace Inner {\n\
             export const ready: number;\n\
           }\n\
         }\n\
         export import RootAlias = Ns.Value;\n",
    );

    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);

    let root = bound.root_scope;
    let external_module = bound
        .lookup_symbol(root, "@pkg/core")
        .expect("ambient external module symbol should exist");
    let root_alias = bound
        .lookup_symbol(root, "RootAlias")
        .expect("root export-import alias should exist");
    assert_eq!(bound.symbol(external_module).declarations.len(), 2);

    let module_scope = bound
        .symbol(external_module)
        .namespace_scope
        .expect("ambient external module scope should exist");
    let legacy = bound
        .lookup_symbol(module_scope, "Legacy")
        .expect("Legacy alias should exist in ambient module scope");
    let inner = bound
        .lookup_symbol(module_scope, "Inner")
        .expect("Inner namespace should exist in ambient module scope");
    assert!(bound.lookup_symbol(module_scope, "Shape").is_some());

    let inner_scope = bound
        .symbol(inner)
        .namespace_scope
        .expect("Inner namespace scope should exist");
    assert!(bound.lookup_symbol(inner_scope, "ready").is_some());

    assert!(bound.imports.iter().any(|entry| {
        entry.scope == module_scope
            && entry.local_symbol == legacy
            && matches!(entry.kind, ImportEntryKind::Equals)
            && entry.module_specifier.as_deref() == Some("legacy")
            && entry.target.as_deref() == Some("require")
    }));
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == module_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Legacy"
            && entry.local_symbol == Some(legacy)
    }));
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == module_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Shape"
    }));
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == module_scope
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "Inner"
    }));
    assert!(
        bound.imports.iter().any(|entry| {
            entry.scope == root
                && entry.local_symbol == root_alias
                && matches!(entry.kind, ImportEntryKind::Equals)
                && entry.target.as_deref() == Some("Ns.Value")
        }),
        "{:#?}",
        bound.imports
    );
    assert!(bound.exports.iter().any(|entry| {
        entry.scope == root
            && matches!(entry.kind, ExportEntryKind::Local)
            && entry.exported_name == "RootAlias"
            && entry.local_symbol == Some(root_alias)
    }));
}

#[test]
fn binder_tracks_namespace_reexports_export_as_namespace_and_type_only_default_exports() {
    let (_, bound) = bind_typescript_module(
        39,
        "export * as runtime from \"./runtime\";\n\
         export type * as types from \"./types\";\n\
         export as namespace Ts4;\n\
         export default interface Service {\n\
           run(): void;\n\
         }\n",
    );

    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);

    let root = bound.root_scope;
    let service = bound
        .lookup_symbol(root, "Service")
        .expect("Service symbol should exist");

    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::NamespaceReExport)
            && entry.exported_name == "runtime"
            && entry.module_specifier.as_deref() == Some("./runtime")
            && !entry.type_only
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::NamespaceReExport)
            && entry.exported_name == "types"
            && entry.module_specifier.as_deref() == Some("./types")
            && entry.type_only
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::AsNamespace) && entry.exported_name == "Ts4"
    }));
    assert!(bound.exports.iter().any(|entry| {
        matches!(entry.kind, ExportEntryKind::Default)
            && entry.exported_name == "default"
            && entry.local_symbol == Some(service)
            && entry.type_only
    }));
}

#[test]
fn binder_reports_incompatible_same_space_redeclarations() {
    let (_, bound) = bind_typescript_module(
        38,
        "let value = 1;\n\
         const value = 2;\n\
         class Service {}\n\
         const Service = factory();\n\
         type Alias = string;\n\
         interface Alias { size: number; }\n",
    );

    assert_eq!(bound.diagnostics.len(), 3, "{:#?}", bound.diagnostics);
    assert!(bound.diagnostics.iter().any(|diagnostic| {
        diagnostic.message.contains("`value`")
            && diagnostic.message.contains("`const` declaration")
            && diagnostic.message.contains("existing `let` declaration")
    }));
    assert!(bound.diagnostics.iter().any(|diagnostic| {
        diagnostic.message.contains("`Service`")
            && diagnostic.message.contains("`const` declaration")
            && diagnostic.message.contains("existing class declaration")
    }));
    assert!(bound.diagnostics.iter().any(|diagnostic| {
        diagnostic.message.contains("`Alias`")
            && diagnostic.message.contains("interface declaration")
            && diagnostic.message.contains("existing type alias")
    }));

    let root = bound.root_scope;
    let value = bound.lookup_symbol(root, "value").unwrap();
    let service = bound.lookup_symbol(root, "Service").unwrap();
    let alias = bound.lookup_symbol(root, "Alias").unwrap();

    assert_eq!(bound.symbol(value).declarations.len(), 2);
    assert_eq!(bound.symbol(service).declarations.len(), 2);
    assert_eq!(bound.symbol(alias).declarations.len(), 2);
}

#[test]
fn binder_allows_var_redeclarations_in_the_same_var_scope() {
    let (_, bound) = bind_typescript_script(
        40,
        "for (var i = 0; i < 1; ++i) {}\n\
         for (var i = 0; i < 1; ++i) {}\n",
    );

    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);

    let root = bound.root_scope;
    let index = bound.lookup_symbol(root, "i").unwrap();
    assert_eq!(bound.symbol(index).declarations.len(), 2);
}

#[test]
fn binder_treats_using_declarations_as_lexical_bindings() {
    let source = SourceText::new(
        FileId::new(39),
        "{\n\
           using resource = acquire();\n\
           await using asyncResource = acquireAsync();\n\
           var leaked = 1;\n\
         }\n",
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

    let bound = bind_parsed_source(&source, &parsed);
    let root = bound.root_scope;
    assert!(bound.lookup_symbol(root, "resource").is_none());
    assert!(bound.lookup_symbol(root, "asyncResource").is_none());
    assert!(bound.lookup_symbol(root, "leaked").is_some());

    let block_scope = child_scopes_of_kind(&bound, root, ScopeKind::Block)
        .into_iter()
        .next()
        .expect("block scope should exist");
    assert!(bound.lookup_symbol(block_scope, "resource").is_some());
    assert!(bound.lookup_symbol(block_scope, "asyncResource").is_some());
}
