mod support;

use support::differential_harness::{
    CheckerDifferentialCase, CheckerProjectDifferentialCase, DifferentialFixtureFile,
    ParserDifferentialCase, render_checker_diagnostic_starts,
    render_checker_project_diagnostic_starts, render_parser_diagnostic_starts,
};
use support::snapshot_harness::assert_snapshot;
use ts4::frontend::{
    DecoratorMode, FutureSyntaxPolicy, JsxMode, LanguageMode, ParseGoal, ParseOptions,
};

fn parser_cases() -> Vec<ParserDifferentialCase> {
    vec![
        ParserDifferentialCase {
            name: "module_surface",
            file_id: 900,
            text: "import type Foo, { type Bar as Baz, Quux } from \"pkg\";\n\
declare module \"pkg\" {\n\
  export interface Service { run(): void; }\n\
}\n\
export import Alias = Namespace.Inner;\n\
export = Alias;\n",
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
        },
        ParserDifferentialCase {
            name: "control_flow_binding_surface",
            file_id: 901,
            text: "for (const { name, coords: [x, y = 1] } of items) {\n\
  switch (name) {\n\
    case \"ready\":\n\
      break;\n\
    default:\n\
      continue;\n\
  }\n\
}\n\
try { throw err; } catch ({ message }) { use(message); } finally { cleanup(); }\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        ParserDifferentialCase {
            name: "jsx_decorator_surface",
            file_id: 902,
            text: "@sealed export class Service {\n\
  @memo method(@inject value: number) { return <Box value={value} />; }\n\
}\n\
const identity = <T,>(value: T) => <Item value={value} />;\n",
            options: ParseOptions::new(
                ParseGoal::Module,
                LanguageMode::TypeScript,
                JsxMode::Enabled,
                DecoratorMode::TypeScriptLegacy,
                FutureSyntaxPolicy::StableOnly,
            ),
        },
        ParserDifferentialCase {
            name: "expression_level_type_arguments",
            file_id: 903,
            text: "function makeDefault<T>(): T { throw 1; }\n\
class Box<T> { value!: T; wrap<U>(): U { throw 1; } }\n\
const value = makeDefault<string>();\n\
const box = new Box<string>();\n\
const wrapped = box.wrap<number>();\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        ParserDifferentialCase {
            name: "import_attributes_and_using",
            file_id: 904,
            text: "import data from \"./config.json\" with { type: \"json\" };\n\
await using file = open();\n\
export { data };\n",
            options: ParseOptions::new(
                ParseGoal::Module,
                LanguageMode::TypeScript,
                JsxMode::Disabled,
                DecoratorMode::Disabled,
                FutureSyntaxPolicy::Stage3,
            ),
        },
    ]
}

fn checker_cases() -> Vec<CheckerDifferentialCase> {
    vec![
        CheckerDifferentialCase {
            name: "call_argument_mismatch",
            file_id: 910,
            text: "class Service {\n\
  ping(value: string): number {\n\
    return 1;\n\
  }\n\
}\n\
class Wrapper {\n\
  constructor(value: string) {}\n\
}\n\
function read(value: string): string {\n\
  return value;\n\
}\n\
const readAlias = read;\n\
const service = new Service();\n\
const WrapperAlias = Wrapper;\n\
readAlias(1);\n\
service.ping(1);\n\
new WrapperAlias(1);\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "generic_constraint",
            file_id: 912,
            text: "function pick<T extends string | number>(value: T): T {\n\
  return value;\n\
}\n\
pick(true);\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "generic_shape_ok",
            file_id: 913,
            text: "class Box<T> {\n\
  value!: T;\n\
  constructor(value: T) { this.value = value; }\n\
}\n\
const box = new Box(\"ready\");\n\
box.value;\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "mapped_conditional_ok",
            file_id: 914,
            text: "type Tagged<T> = { [K in keyof T as K]: T[K] extends string ? { text: T[K] } : { raw: T[K] } };\n\
function demo(value: Tagged<{ label: string; count: number }>) {\n\
  value.label.text;\n\
  value.count.raw;\n\
}\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "mapped_index_signature_and_required_modifiers_ok",
            file_id: 915,
            text: "type CloneMap<T> = { [K in keyof T]: T[K] };\n\
type OptionalMap<T> = { [K in keyof T]?: T[K] };\n\
type RequiredMap<T> = { [K in keyof T]-?: T[K] };\n\
function demo(\n\
  optionalNames: OptionalMap<{ [name: string]: string }>,\n\
  requiredValue: RequiredMap<{ label?: string }>,\n\
  numeric: CloneMap<{ [index: number]: { count: number } }>\n\
) {\n\
  optionalNames[\"x\"];\n\
  optionalNames[0];\n\
  requiredValue.label;\n\
  numeric[0].count;\n\
}\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "distributive_conditional_ok",
            file_id: 916,
            text: "type OnlyStringBox<T> = T extends string ? { label: T } : never;\n\
function demo(value: OnlyStringBox<string | number>) {\n\
  value.label;\n\
}\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "distributive_object_union_branch_property_diagnostics",
            file_id: 923,
            text: "type Select<T> = T extends string ? { text: T } : { raw: T };\n\
 function demo(value: Select<string | number>) {\n\
   const wrongText: string = value.text;\n\
   const wrongRaw: number = value.raw;\n\
 }\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "generic_default_indexed_access_diagnostics",
            file_id: 917,
            text: "type Pair<T, U = T> = { left: T; right: U };\n\
type Right<T> = Pair<T>[\"right\"];\n\
function demo(value: Pair<string>, other: Right<number>) {\n\
  value.right;\n\
  other.toFixed();\n\
  const wrong: number = value.right;\n\
}\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "declaration_merged_callable_overloads",
            file_id: 918,
            text: "interface Parse {\n\
  (value: string): { text: string };\n\
}\n\
interface Parse {\n\
  <T extends number>(value: T): { raw: T };\n\
}\n\
declare const parse: Parse;\n\
parse(\"ready\").text;\n\
parse(1).raw;\n\
parse(true);\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        CheckerDifferentialCase {
            name: "namespace_class_merge_diagnostics",
            file_id: 919,
            text: "class Service {\n\
  label: string;\n\
  constructor(label: string) {\n\
    this.label = label;\n\
  }\n\
}\n\
namespace Service {\n\
  export function make(label: string): Service {\n\
    return new Service(label);\n\
  }\n\
  export const version = \"1\";\n\
}\n\
const created = Service.make(\"ready\");\n\
Service.version;\n\
const wrong: number = created.label;\n",
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
        },
    ]
}

fn parser_recovery_cases() -> Vec<ParserDifferentialCase> {
    vec![
        ParserDifferentialCase {
            name: "ambient_module_recovery",
            file_id: 920,
            text: "declare module \"pkg\" {\n\
  export interface Service {\n\
    run(value: string)\n\
  export const version:;\n\
}\n\
export import Alias = ;\n",
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
        },
        ParserDifferentialCase {
            name: "binding_control_flow_recovery",
            file_id: 921,
            text: "for (const { name, coords: [x, y = ] of items) {\n\
  switch (name {\n\
    case \"ready\"\n\
      break\n\
  }\n\
}\n\
try { throw err; } catch ({ message ) { use(message); }\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
        ParserDifferentialCase {
            name: "mapped_conditional_type_recovery",
            file_id: 922,
            text: "type Mapper<T> = { [K in keyof T as ]: T[K] extends ? string : number };\n\
type Broken<T> = T extends string ? { label: T } : ;\n",
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        },
    ]
}

const PROJECT_GRAPH_AMBIENT_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] = &[
    DifferentialFixtureFile {
        path: "packages/shared/tsconfig.json",
        text: "{\n\
  \"compilerOptions\": {\n\
    \"composite\": true\n\
  },\n\
  \"files\": [\"./service.d.ts\", \"./registry.d.ts\"]\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/shared/service.d.ts",
        text: "declare interface Service {\n\
  run(input: string): number;\n\
}\n\
declare interface Service {\n\
  label: string;\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/shared/registry.d.ts",
        text: "declare namespace Registry {\n\
  export namespace Nested {\n\
    export function parse(input: string): number;\n\
  }\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/app/tsconfig.json",
        text: "{\n\
  \"references\": [{ \"path\": \"../shared\" }]\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/app/src/main.ts",
        text: "function demo(service: Service) {\n\
  service.run(1);\n\
  const label: number = service.label;\n\
  Registry.Nested.parse(true);\n\
}\n",
    },
];

const TYPES_ROOT_IMPORT_EQUALS_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] = &[
    DifferentialFixtureFile {
        path: "tsconfig.json",
        text: "{\n\
  \"compilerOptions\": {\n\
    \"types\": [\"legacy\"],\n\
    \"typeRoots\": [\"./types\"]\n\
  }\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "types/legacy/package.json",
        text: "{ \"types\": \"./index.d.ts\" }\n",
    },
    DifferentialFixtureFile {
        path: "types/legacy/index.d.ts",
        text: "declare module \"legacy\" {\n\
  export interface Result {\n\
    value: number;\n\
  }\n\
  export function make(value: string): Result;\n\
  export class Box {\n\
    value: string;\n\
    constructor(value: string);\n\
  }\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "src/main.ts",
        text: "import Legacy = require(\"legacy\");\n\
const result = Legacy.make(true);\n\
const box = new Legacy.Box(1);\n\
const label: string = result.value;\n\
box.value;\n",
    },
];

const MULTI_FILE_AMBIENT_MAPPED_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] = &[
    DifferentialFixtureFile {
        path: "tsconfig.json",
        text: "{\n\
  \"files\": [\"./globals.d.ts\", \"./src/main.ts\"]\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "globals.d.ts",
        text: "declare type Wrapped<T> = {\n\
  [K in keyof T]-?: T[K] extends string ? { text: T[K] } : { raw: T[K] };\n\
};\n\
declare function wrap<T>(value: T): Wrapped<T>;\n",
    },
    DifferentialFixtureFile {
        path: "src/main.ts",
        text: "const value = wrap({ label: \"ready\", count: 1 });\n\
value.label.text;\n\
value.count.raw;\n\
const wrong: number = value.label.text;\n",
    },
];

const TYPES_ROOT_EXTERNAL_MODULE_GENERIC_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] = &[
    DifferentialFixtureFile {
        path: "tsconfig.json",
        text: "{\n\
  \"compilerOptions\": {\n\
    \"types\": [\"catalog\"],\n\
    \"typeRoots\": [\"./types\"]\n\
  }\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "types/catalog/package.json",
        text: "{ \"types\": \"./index.d.ts\" }\n",
    },
    DifferentialFixtureFile {
        path: "types/catalog/index.d.ts",
        text: "declare module \"catalog\" {\n\
  export interface Result<T> {\n\
    value: T;\n\
    nested: { label: T };\n\
  }\n\
  export function wrap<T>(value: T): Result<T>;\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "src/main.ts",
        text: "import Catalog = require(\"catalog\");\n\
const value = Catalog.wrap(\"ready\");\n\
value.value;\n\
value.nested.label;\n\
const wrong: number = value.value;\n",
    },
];

const PROJECT_GRAPH_NAMESPACE_GENERIC_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] = &[
    DifferentialFixtureFile {
        path: "packages/shared/tsconfig.json",
        text: "{\n\
  \"compilerOptions\": {\n\
    \"composite\": true\n\
  },\n\
  \"files\": [\"./registry.d.ts\"]\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/shared/registry.d.ts",
        text: "declare namespace Registry {\n\
  export interface Box<T> {\n\
    value: T;\n\
    nested: { current: T };\n\
  }\n\
  export function wrap<T>(value: T): Box<T>;\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/app/tsconfig.json",
        text: "{\n\
  \"references\": [{ \"path\": \"../shared\" }]\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "packages/app/src/main.ts",
        text: "const value = Registry.wrap(\"ready\");\n\
const wrongValue: number = value.value;\n\
const wrongNested: number = value.nested.current;\n",
    },
];

const TYPES_ROOT_MERGED_OVERLOAD_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] = &[
    DifferentialFixtureFile {
        path: "tsconfig.json",
        text: "{\n\
  \"compilerOptions\": {\n\
    \"types\": [\"legacy\"],\n\
    \"typeRoots\": [\"./types\"]\n\
  }\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "types/legacy/package.json",
        text: "{ \"types\": \"./index.d.ts\" }\n",
    },
    DifferentialFixtureFile {
        path: "types/legacy/index.d.ts",
        text: "declare module \"legacy\" {\n\
  export interface Parse {\n\
    (value: string): { text: string };\n\
  }\n\
  export interface Parse {\n\
    <T extends number>(value: T): { raw: T };\n\
  }\n\
  export const parse: Parse;\n\
}\n",
    },
    DifferentialFixtureFile {
        path: "src/main.ts",
        text: "import Legacy = require(\"legacy\");\n\
Legacy.parse(\"ready\").text;\n\
Legacy.parse(1).raw;\n\
Legacy.parse(true);\n\
const wrong: number = Legacy.parse(\"ready\").text;\n",
    },
];

const TYPES_ROOT_EXTERNAL_MODULE_DISTRIBUTIVE_UNION_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] =
    &[
        DifferentialFixtureFile {
            path: "tsconfig.json",
            text: "{\n\
  \"compilerOptions\": {\n\
    \"types\": [\"catalog\"],\n\
    \"typeRoots\": [\"./types\"]\n\
  }\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "types/catalog/package.json",
            text: "{ \"types\": \"./index.d.ts\" }\n",
        },
        DifferentialFixtureFile {
            path: "types/catalog/index.d.ts",
            text: "declare module \"catalog\" {\n\
  export type Select<T> = T extends string ? { text: T } : { raw: T };\n\
  export function choose<T>(value: T): Select<T>;\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "src/main.ts",
            text: "import Catalog = require(\"catalog\");\n\
const value = Catalog.choose<string | number>(\"ready\" as string | number);\n\
const wrongText: string = value.text;\n\
const wrongRaw: number = value.raw;\n",
        },
    ];

const TYPES_ROOT_REOPENED_EXTERNAL_MODULE_GENERIC_DEFAULT_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] =
    &[
        DifferentialFixtureFile {
            path: "tsconfig.json",
            text: "{\n\
  \"compilerOptions\": {\n\
    \"types\": [\"catalog\"],\n\
    \"typeRoots\": [\"./types\"]\n\
  }\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "types/catalog/package.json",
            text: "{ \"types\": \"./dist/index.d.ts\" }\n",
        },
        DifferentialFixtureFile {
            path: "types/catalog/dist/index.d.ts",
            text: "declare module \"catalog\" {\n\
  export interface Result<T, U = T> {\n\
    left: T;\n\
    right: U;\n\
  }\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "types/catalog/dist/extra.d.ts",
            text: "declare module \"catalog\" {\n\
  export type Right<T> = Result<T>[\"right\"];\n\
  export function wrap<T>(value: T): Result<T>;\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "src/main.ts",
            text: "import Catalog = require(\"catalog\");\n\
const value = Catalog.wrap(\"ready\");\n\
const ok: Catalog.Right<string> = value.right;\n\
const wrong: number = value.right;\n",
        },
    ];

const TYPES_ROOT_REOPENED_EXTERNAL_MODULE_OVERLOAD_DIAGNOSTIC_FILES: &[DifferentialFixtureFile] =
    &[
        DifferentialFixtureFile {
            path: "tsconfig.json",
            text: "{\n\
  \"compilerOptions\": {\n\
    \"types\": [\"legacy\"],\n\
    \"typeRoots\": [\"./types\"]\n\
  }\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "types/legacy/package.json",
            text: "{ \"types\": \"./dist/index.d.ts\" }\n",
        },
        DifferentialFixtureFile {
            path: "types/legacy/dist/index.d.ts",
            text: "declare module \"legacy\" {\n\
  export interface Parse {\n\
    (value: string): { text: string };\n\
  }\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "types/legacy/dist/extra.d.ts",
            text: "declare module \"legacy\" {\n\
  export interface Parse {\n\
    <T extends number>(value: T): { raw: T };\n\
  }\n\
  export const parse: Parse;\n\
}\n",
        },
        DifferentialFixtureFile {
            path: "src/main.ts",
            text: "import Legacy = require(\"legacy\");\n\
Legacy.parse(\"ready\").text;\n\
Legacy.parse(1).raw;\n\
Legacy.parse(true);\n\
const wrong: number = Legacy.parse(\"ready\").text;\n",
        },
    ];

fn checker_project_cases() -> Vec<CheckerProjectDifferentialCase> {
    vec![
        CheckerProjectDifferentialCase {
            name: "project_graph_ambient_diagnostics",
            workspace_label: "project-graph-ambient-differential",
            config_path: "packages/app/tsconfig.json",
            source_path: "packages/app/src/main.ts",
            file_id: 930,
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
            files: PROJECT_GRAPH_AMBIENT_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "types_root_import_equals_diagnostics",
            workspace_label: "types-root-import-equals-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 931,
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
            files: TYPES_ROOT_IMPORT_EQUALS_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "multi_file_ambient_mapped_diagnostics",
            workspace_label: "multi-file-ambient-mapped-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 932,
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
            files: MULTI_FILE_AMBIENT_MAPPED_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "types_root_external_module_generic_diagnostics",
            workspace_label: "types-root-external-module-generic-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 933,
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
            files: TYPES_ROOT_EXTERNAL_MODULE_GENERIC_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "project_graph_namespace_generic_diagnostics",
            workspace_label: "project-graph-namespace-generic-differential",
            config_path: "packages/app/tsconfig.json",
            source_path: "packages/app/src/main.ts",
            file_id: 934,
            options: ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
            files: PROJECT_GRAPH_NAMESPACE_GENERIC_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "types_root_merged_overload_diagnostics",
            workspace_label: "types-root-merged-overload-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 935,
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
            files: TYPES_ROOT_MERGED_OVERLOAD_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "types_root_external_module_distributive_union_diagnostics",
            workspace_label: "types-root-external-module-distributive-union-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 936,
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
            files: TYPES_ROOT_EXTERNAL_MODULE_DISTRIBUTIVE_UNION_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "types_root_reopened_external_module_generic_default_diagnostics",
            workspace_label: "types-root-reopened-external-module-generic-default-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 937,
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
            files: TYPES_ROOT_REOPENED_EXTERNAL_MODULE_GENERIC_DEFAULT_DIAGNOSTIC_FILES,
        },
        CheckerProjectDifferentialCase {
            name: "types_root_reopened_external_module_overload_diagnostics",
            workspace_label: "types-root-reopened-external-module-overload-differential",
            config_path: "tsconfig.json",
            source_path: "src/main.ts",
            file_id: 938,
            options: ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
            files: TYPES_ROOT_REOPENED_EXTERNAL_MODULE_OVERLOAD_DIAGNOSTIC_FILES,
        },
    ]
}

#[test]
fn parser_diagnostic_starts_match_typescript_5_6_baseline() {
    let report = render_parser_diagnostic_starts(&parser_cases());
    assert_snapshot(
        "parser_diagnostic_starts_match_typescript_5_6_baseline",
        &report,
        include_str!("snapshots/frontend_tsc_parser_differential.txt"),
    );
}

#[test]
fn checker_diagnostic_starts_match_typescript_5_6_baseline() {
    let report = render_checker_diagnostic_starts(&checker_cases());
    assert_snapshot(
        "checker_diagnostic_starts_match_typescript_5_6_baseline",
        &report,
        include_str!("snapshots/frontend_tsc_checker_differential.txt"),
    );
}

#[test]
fn parser_recovery_diagnostic_starts_match_typescript_5_6_baseline() {
    let report = render_parser_diagnostic_starts(&parser_recovery_cases());
    assert_snapshot(
        "parser_recovery_diagnostic_starts_match_typescript_5_6_baseline",
        &report,
        include_str!("snapshots/frontend_tsc_parser_recovery_differential.txt"),
    );
}

#[test]
fn checker_project_diagnostic_starts_match_typescript_5_6_baseline() {
    let report = render_checker_project_diagnostic_starts(&checker_project_cases());
    assert_snapshot(
        "checker_project_diagnostic_starts_match_typescript_5_6_baseline",
        &report,
        include_str!("snapshots/frontend_tsc_checker_project_differential.txt"),
    );
}
