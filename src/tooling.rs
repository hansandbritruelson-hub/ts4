use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::c_void;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::benchmark_report::{
    BENCHMARK_REPORT_PATH_ENV, BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport,
};
use super::compiler::code_install::{CodeLinkResolver, RuntimeSymbolTarget};
use super::compiler::{
    AllocationFamily, AllocationSiteId, AotFunctionLayout, AotFunctionLayoutSeed, AotImageFunction,
    AotSafepointLayoutSeed, CallAbi, BlockId, CallTarget, CompiledCodeObject, CompilerTarget,
    FrontendAllocatedObjectLayout,
    FrontendMemberSlotBinding, FrontendObjectFieldStorageKind, FrontendStringLiteralPool,
    KnownCallTarget, LirFunction, LirInstruction, LirTerminatorKind, LirValueGcKind,
    JsCallEntrypoint, NativeAotBackend, NativeModuleFunction, SafepointId,
    StackMapValueLocation, TargetOs,
    ValueId, AsyncActivationCapture, AsyncSplitConfig, AsyncSplitValueSource,
    CallableMetadataId, FieldId, HeapEdgeKind, JitCodeCache, JitCodeCacheConfig,
    JitOptimizationTier, MemoryLocation, RuntimeHelperId,
    WriteBarrierPlan, collect_lir_value_gc_kinds,
    compile_lir_function_to_native_object, compile_lir_functions_to_native_object,
    derive_aot_function_layout, derive_native_compiled_aot_function_layout,
    host_compiler_target, host_target_display_triple, install_aot_image,
    lower_frontend_function_node_to_hir_with_string_pool_with_context_from_root,
    lower_frontend_script_to_hir_with_string_pool_with_source_globals, lower_hir_to_mir,
    lower_mir_to_lir, optimize_mir, optimize_mir_with_call_target_evidence,
    split_async_resume_function, supported_compiler_targets,
};
use super::frontend::{
    AmbientDeclarationSource,
    BoundSource, CheckedCallTargetEvidenceKind, CheckedCallTargetLowering, CheckedSource,
    DeclarationKind, ImportEntryKind,
    DecoratorMode, FileId, FutureSyntaxPolicy, GreenElement, GreenNode, GreenToken, JsxMode,
    LanguageMode, LexError, LexErrorKind, ParseGoal, ParseOptions, ParsedSource,
    PreparedAmbientDeclarations, ReceiverMethodProofKind, ReceiverMethodSlotGuard,
    ReceiverMethodSlotGuardKind, ReceiverPropertyProofKind, SourceText, SymbolId,
    SyntaxNodeKind, TextSpan, TokenKind,
    TsCompilerOptions, TsConfig, TsConfigDiagnosticSeverity, TsProjectGraph, bind_parsed_source,
    check_parsed_source, load_prepared_ambient_declarations_for_tsconfig, load_ts_project_graph,
    load_tsconfig, lower_checked_call_target_evidence, parse_source,
    prepare_ambient_declarations,
};
use super::compiler::dynamic_frontend::{
    DynamicFunctionConstructorParameter, DynamicSourceBinding,
    prepare_dynamic_code_frontend_with_prepared_ambient_source_bindings_and_constructor_parameters,
};
use super::compiler::frontend_lowering::FrontendMemberSlotBindingKind;
use crate::runtime::call_dispatch::{
    call_dynamic_value_function,
    indirect_call_adapter_entry_address,
    indirect_host_entry_adapter_entry_address,
    jit_entry_direct_adapter_entry_address,
    jit_entry_direct_host_entry_adapter_entry_address,
    managed_direct_adapter_entry_address,
    register_bootstrap_managed_function, register_bootstrap_runtime_helper,
    reset_bootstrap_call_targets, resolve_bootstrap_managed_function,
};
use crate::runtime::compiler_intrinsics::{
    CompilerIntrinsicObjectFamily, CompilerIntrinsicObjectFieldLayout,
    CompilerIntrinsicObjectLayout, compiler_intrinsic_entry_address,
    register_compiler_intrinsic_object_layout,
    reset_compiler_intrinsic_state,
};
use crate::runtime::dynamic_code::{DirectEvalSite, DynamicCodeRequest};
use crate::runtime::gc::aot_stack_map_registry::{
    AotImageRegistry, CodeDebugLocation, CodeDebugRecord, StackMapLocationKind,
    StackMapRootKind, UnwindRecord, UnwindRegisterRestore, UnwindValueRule,
};
use crate::runtime::gc::handle_scope::RuntimeThreadState;
use crate::runtime::gc::tracing_descriptor::FieldStorageKind;
use crate::runtime::gc::write_barrier::WriteBarrierSet;
use crate::runtime::node_builtins::{
    SourceModuleBinding, node_builtin_module_descriptor, node_builtin_module_named_export,
};
use crate::runtime::source_helpers::{
    SOURCE_RUNTIME_HELPER_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_ARRAY_POP,
    SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
    SOURCE_RUNTIME_HELPER_ARRAY_JOIN,
    SOURCE_RUNTIME_HELPER_ARRAY_SLICE,
    SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES,
    SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF,
    SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY,
    SOURCE_RUNTIME_HELPER_AWAIT_VALUE,
    SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
    SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME,
    SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3,
    SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY,
    SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY,
    SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS, SOURCE_RUNTIME_HELPER_CREATE_CLASS,
    SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER,
    SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW,
    SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
    SOURCE_RUNTIME_HELPER_CREATE_VTHREAD,
    SOURCE_RUNTIME_HELPER_DATA_VIEW_GET,
    SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
    SOURCE_RUNTIME_HELPER_DIRECT_EVAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_ADD,
    SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL,
    SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL,
    SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT, SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY,
    SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL, SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
    SOURCE_RUNTIME_HELPER_NUMBER_ADD,
    SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_NUMBER_DIV,
    SOURCE_RUNTIME_HELPER_NUMBER_EQ,
    SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32,
    SOURCE_RUNTIME_HELPER_NUMBER_GE,
    SOURCE_RUNTIME_HELPER_NUMBER_GT,
    SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY,
    SOURCE_RUNTIME_HELPER_NUMBER_LE,
    SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE,
    SOURCE_RUNTIME_HELPER_NUMBER_LT,
    SOURCE_RUNTIME_HELPER_NUMBER_MUL,
    SOURCE_RUNTIME_HELPER_NUMBER_NE,
    SOURCE_RUNTIME_HELPER_NUMBER_NEGATE,
    SOURCE_RUNTIME_HELPER_NUMBER_REM,
    SOURCE_RUNTIME_HELPER_NUMBER_SUB,
    SOURCE_RUNTIME_HELPER_NUMERIC_GE,
    SOURCE_RUNTIME_HELPER_NUMERIC_GT,
    SOURCE_RUNTIME_HELPER_NUMERIC_LE,
    SOURCE_RUNTIME_HELPER_NUMERIC_LT,
    SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES, SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY,
    SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR,
    SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS,
    SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE, SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE,
    SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
    SOURCE_RUNTIME_HELPER_PROMISE_ALL,
    SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
    SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
    SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY, SOURCE_RUNTIME_HELPER_REFLECT_GET,
    SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR,
    SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE, SOURCE_RUNTIME_HELPER_REFLECT_HAS,
    SOURCE_RUNTIME_HELPER_REFLECT_SET, SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE,
    SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT,
    SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY, SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT,
    SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH,
    SOURCE_RUNTIME_HELPER_STRING_CONCAT,
    SOURCE_RUNTIME_HELPER_STRING_CHAR_AT,
    SOURCE_RUNTIME_HELPER_STRING_SLICE,
    SOURCE_RUNTIME_HELPER_STRING_SUBSTRING,
    SOURCE_RUNTIME_HELPER_STRING_INCLUDES,
    SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH,
    SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH,
    SOURCE_RUNTIME_HELPER_STRING_INDEX_OF,
    SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE,
    SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE,
    SOURCE_RUNTIME_HELPER_STRING_TRIM,
    SOURCE_RUNTIME_HELPER_STRING_EQUAL, SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL,
    SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE,
    SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
    SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
    SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR,
    register_source_string_literal, reset_source_helper_state, set_source_module_loader_entry_path,
    source_array_length, source_array_push, source_set_array_policy, source_await_value,
    source_is_source_array,
    source_module_binding_value,
    source_array_method,
    source_console_log, source_console_log_0, source_console_log_2, source_console_log_3,
    source_console_log_4, source_console_log_array,
    source_construct_class, source_create_array_buffer, source_create_class,
    source_create_data_view,
    source_create_typed_array,
    source_create_vthread,
    source_data_view_get,
    source_data_view_set,
    source_delete_named_property, source_delete_named_property_strict, source_load_named_property,
    source_load_array_element,
    source_load_typed_array_element,
    source_load_source_global,
    source_numeric_compare,
    source_number_binary,
    source_number_from_i32,
    source_number_is_truthy,
    source_number_literal_value,
    source_number_negate,
    source_object_define_properties, source_object_define_property,
    source_object_get_own_property_descriptor, source_object_get_own_property_descriptors,
    source_object_get_prototype, source_object_set_prototype, source_reflect_define_property,
    source_process_global_value,
    source_managed_function_value, source_reflect_get,
    source_reflect_get_own_property_descriptor, source_reflect_get_prototype, source_reflect_has,
    source_process_compiled_async, source_promise_all, source_reflect_set,
    source_require_global_value,
    source_reflect_set_prototype, source_register_compiled_async,
    source_array_values, source_registered_string_literals, source_string_text,
    source_store_array_element,
    source_store_typed_array_element,
    source_dynamic_add, source_dynamic_loose_equal, source_dynamic_loose_not_equal,
    source_dynamic_strict_equal, source_dynamic_strict_not_equal, source_string_concat, source_string_equal,
    source_string_method,
    source_string_not_equal,
    source_settle_compiled_async_fulfill, source_settle_compiled_async_reject,
    source_invalid_compiled_async_resume, source_store_source_global, source_string_literal_value,
    source_store_named_property, source_store_named_property_strict, source_typed_array_length,
    source_vthread_run_array,
};

mod command_help;

use self::command_help::{
    format_supported_targets_listing, print_bench_help, print_build_help, print_main_help,
    print_run_help, print_targets_help, print_test_help, print_tsconfig_help,
};

struct TestSuiteSpec {
    id: &'static str,
    relative_path: &'static str,
    tags: &'static [&'static str],
    default_in_fast_suite: bool,
    description: &'static str,
}

impl TestSuiteSpec {
    const fn new(
        id: &'static str,
        relative_path: &'static str,
        tags: &'static [&'static str],
        default_in_fast_suite: bool,
        description: &'static str,
    ) -> Self {
        Self {
            id,
            relative_path,
            tags,
            default_in_fast_suite,
            description,
        }
    }

    fn matches_subfolder(&self, subfolder: &str) -> bool {
        self.relative_path == subfolder || self.relative_path.starts_with(&format!("{subfolder}/"))
    }
}

const TEST_SUITES: &[TestSuiteSpec] = &[
    TestSuiteSpec::new(
        "addon_abi",
        "tests/addon_abi.rs",
        &["native", "addon", "handles", "async"],
        true,
        "addon ABI coverage",
    ),
    TestSuiteSpec::new(
        "gc_aot_stack_map_registry",
        "tests/gc/aot_stack_map_registry.rs",
        &["gc", "stack-maps"],
        false,
        "AOT stack-map registry coverage",
    ),
    TestSuiteSpec::new(
        "gc_controller",
        "tests/gc/controller.rs",
        &["gc", "controller"],
        true,
        "GC controller coverage",
    ),
    TestSuiteSpec::new(
        "gc_handle_scope",
        "tests/gc/handle_scope.rs",
        &["gc", "handles"],
        true,
        "handle-scope coverage",
    ),
    TestSuiteSpec::new(
        "gc_sweep",
        "tests/gc/sweep.rs",
        &["gc", "sweep"],
        true,
        "GC sweep coverage",
    ),
    TestSuiteSpec::new(
        "gc_tracing_descriptor",
        "tests/gc/tracing_descriptor.rs",
        &["gc", "descriptors"],
        true,
        "tracing descriptor coverage",
    ),
    TestSuiteSpec::new(
        "gc_vthread_roots",
        "tests/gc/vthread_roots.rs",
        &["gc", "vthread"],
        true,
        "vThread root coverage",
    ),
    TestSuiteSpec::new(
        "gc_weak_cleanup",
        "tests/gc/weak_cleanup.rs",
        &["gc", "weak"],
        true,
        "weak cleanup coverage",
    ),
    TestSuiteSpec::new(
        "gc_write_barrier",
        "tests/gc/write_barrier.rs",
        &["gc", "barrier"],
        true,
        "write barrier coverage",
    ),
    TestSuiteSpec::new(
        "compiler_codegen",
        "tests/compiler_codegen.rs",
        &["compiler", "codegen"],
        true,
        "compiler codegen coverage",
    ),
    TestSuiteSpec::new(
        "compiler_crash",
        "tests/compiler_crash.rs",
        &["compiler", "crash"],
        true,
        "compiler crash regression coverage",
    ),
    TestSuiteSpec::new(
        "compiler_ir",
        "tests/compiler_ir.rs",
        &["compiler", "ir"],
        true,
        "compiler IR coverage",
    ),
    TestSuiteSpec::new(
        "compiler_specialization",
        "tests/compiler_specialization.rs",
        &["compiler", "specialization"],
        true,
        "compiler specialization coverage",
    ),
    TestSuiteSpec::new(
        "frontend_binder",
        "tests/frontend_binder.rs",
        &["frontend", "binder"],
        true,
        "frontend binder coverage",
    ),
    TestSuiteSpec::new(
        "frontend_checker",
        "tests/frontend_checker.rs",
        &["frontend", "checker"],
        true,
        "frontend checker coverage",
    ),
    TestSuiteSpec::new(
        "frontend_checker_conformance",
        "tests/frontend_checker_conformance.rs",
        &["frontend", "checker", "conformance"],
        true,
        "frontend checker conformance coverage",
    ),
    TestSuiteSpec::new(
        "frontend_lexer",
        "tests/frontend_lexer.rs",
        &["frontend", "lexer"],
        true,
        "frontend lexer coverage",
    ),
    TestSuiteSpec::new(
        "frontend_parser",
        "tests/frontend_parser.rs",
        &["frontend", "parser"],
        true,
        "frontend parser coverage",
    ),
    TestSuiteSpec::new(
        "frontend_parser_golden",
        "tests/frontend_parser_golden.rs",
        &["frontend", "parser", "golden"],
        true,
        "frontend parser golden coverage",
    ),
    TestSuiteSpec::new(
        "frontend_tsc_differential",
        "tests/frontend_tsc_differential.rs",
        &["frontend", "parser", "checker", "differential"],
        true,
        "frontend TypeScript differential coverage",
    ),
    TestSuiteSpec::new(
        "host_async",
        "tests/host_async.rs",
        &["host", "async"],
        true,
        "host async coverage",
    ),
    TestSuiteSpec::new(
        "host_event",
        "tests/host_event.rs",
        &["host", "event"],
        true,
        "host event coverage",
    ),
    TestSuiteSpec::new(
        "host_fs",
        "tests/host_fs.rs",
        &["host", "fs"],
        true,
        "host fs coverage",
    ),
    TestSuiteSpec::new(
        "host_net",
        "tests/host_net.rs",
        &["host", "net"],
        true,
        "host net coverage",
    ),
    TestSuiteSpec::new(
        "host_timer",
        "tests/host_timer.rs",
        &["host", "timer"],
        true,
        "host timer coverage",
    ),
    TestSuiteSpec::new(
        "vthread_diagnostics",
        "tests/vthread_diagnostics.rs",
        &["vthread", "diagnostics"],
        true,
        "vThread diagnostics coverage",
    ),
    TestSuiteSpec::new(
        "vthread_interruption",
        "tests/vthread_interruption.rs",
        &["vthread", "interruption"],
        true,
        "vThread interruption coverage",
    ),
    TestSuiteSpec::new(
        "vthread_stress",
        "tests/vthread_stress.rs",
        &["vthread", "stress"],
        false,
        "vThread stress coverage",
    ),
    TestSuiteSpec::new(
        "vthread_sync",
        "tests/vthread_sync.rs",
        &["vthread", "sync"],
        true,
        "vThread sync coverage",
    ),
    TestSuiteSpec::new(
        "vthread_transfers",
        "tests/vthread_transfers.rs",
        &["vthread", "transfer"],
        true,
        "vThread transfer coverage",
    ),
    TestSuiteSpec::new(
        "weak_builtins",
        "tests/weak_builtins.rs",
        &["runtime", "weak"],
        true,
        "weak builtins coverage",
    ),
];

struct BenchSpec {
    id: &'static str,
    cargo_bin: &'static str,
    description: &'static str,
}

impl BenchSpec {
    const fn new(id: &'static str, cargo_bin: &'static str, description: &'static str) -> Self {
        Self {
            id,
            cargo_bin,
            description,
        }
    }
}

const BENCHMARKS: &[BenchSpec] = &[
    BenchSpec::new(
        "allocator",
        "arena-partition-bench",
        "allocator arena partition benchmark",
    ),
    BenchSpec::new(
        "compiler",
        "compiler-optimizer-bench",
        "compiler optimizer benchmark",
    ),
    BenchSpec::new(
        "vthread-mailbox",
        "mailbox-contention-bench",
        "vThread mailbox contention benchmark",
    ),
    BenchSpec::new(
        "vthread_scaling",
        "vthread-scaling-bench",
        "vThread scaling benchmark",
    ),
    BenchSpec::new("host_net", "host-net-bench", "host network benchmark"),
];

const DEFAULT_BENCHMARK_REGRESSION_THRESHOLD_PCT: f64 = 5.0;

#[derive(Debug, Default, PartialEq, Eq)]
struct TestCommand {
    all: bool,
    list: bool,
    show_help: bool,
    jobs: Option<usize>,
    tags: BTreeSet<String>,
    subfolders: Vec<String>,
    selectors: Vec<String>,
    libtest_args: Vec<OsString>,
}

#[derive(Debug, Default, PartialEq)]
struct BenchCommand {
    all: bool,
    list: bool,
    show_help: bool,
    release: bool,
    fail_on_regression: bool,
    selectors: Vec<String>,
    baseline: Option<String>,
    save_baseline: Option<String>,
    baseline_dir: Option<PathBuf>,
    regression_threshold_pct: Option<f64>,
    extra_args: Vec<OsString>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct BuildCommand {
    show_help: bool,
    release: bool,
    jobs: Option<usize>,
    extra_args: Vec<OsString>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct RunCommand {
    show_help: bool,
    release: bool,
    bin: Option<String>,
    program_args: Vec<OsString>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct TargetsCommand {
    show_help: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct TsConfigCommand {
    show_help: bool,
    json: bool,
    graph: bool,
    path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct TestJob {
    label: String,
    executable: PathBuf,
    case_name: Option<String>,
    extra_args: Vec<OsString>,
}

#[derive(Clone, Debug)]
struct TestJobResult {
    label: String,
    duration: Duration,
    success: bool,
    artifact_path: Option<PathBuf>,
    error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct BenchmarkRegression {
    metric: String,
    unit: String,
    baseline_value: f64,
    current_value: f64,
    delta_pct: Option<f64>,
    regression_pct: f64,
}

impl BenchmarkRegression {
    fn unit_suffix(&self) -> String {
        if self.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", self.unit)
        }
    }

    fn delta_suffix(&self) -> String {
        match self.delta_pct {
            Some(delta_pct) => format!(" ({:+.1}%)", delta_pct),
            None => String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct BenchmarkComparison {
    compared_metrics: usize,
    regressions: Vec<BenchmarkRegression>,
    missing_from_baseline: Vec<String>,
    missing_from_current: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BenchmarkMetricKey {
    metric_id: String,
    unit: String,
    goal: BenchmarkMetricGoal,
    labels: Vec<(String, String)>,
}

#[derive(Debug, Deserialize)]
struct CargoMessage {
    reason: String,
    executable: Option<PathBuf>,
    target: Option<CargoTarget>,
}

#[derive(Debug, Deserialize)]
struct CargoTarget {
    name: String,
    kind: Vec<String>,
}

const SOURCE_FUNCTION_ID_BASE: u32 = 50_000;
const SOURCE_DYNAMIC_FUNCTION_ID_BASE: u32 = 70_000;
const SOURCE_DYNAMIC_FILE_ID_BASE: u32 = 90_000;
const SOURCE_DYNAMIC_STRING_LITERAL_ID_BASE: u32 = 0x7000_0000;
const SOURCE_DYNAMIC_STRING_LITERAL_ID_STRIDE: u32 = 1024;
const SOURCE_DEFAULT_FRAME_SIZE: u32 = 32;
const SOURCE_RUNTIME_INITIAL_HANDLE_CAPACITY: u32 = 32;
const SOURCE_RUNTIME_MUTATOR_ID: u32 = 1;
const DIAGNOSTIC_TAB_WIDTH: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceFunctionSpec {
    name: String,
    declared_name: String,
    symbol: Option<SymbolId>,
    kind: SourceFunctionKind,
    is_async: bool,
    parameter_count: usize,
    span: TextSpan,
    top_level: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceFunctionKind {
    Function,
    ObjectMethod,
    InstanceMethod {
        receiver_type: SymbolId,
        member_name: String,
    },
    StaticMethod {
        owner_type: SymbolId,
        member_name: String,
    },
}

impl SourceFunctionKind {
    const fn receiver_type(&self) -> Option<SymbolId> {
        match self {
            Self::InstanceMethod { receiver_type, .. } => Some(*receiver_type),
            Self::Function | Self::ObjectMethod | Self::StaticMethod { .. } => None,
        }
    }

    const fn has_receiver_parameter(&self) -> bool {
        matches!(self, Self::InstanceMethod { .. } | Self::ObjectMethod)
    }
}

#[derive(Clone, Debug)]
struct SourceClassContext {
    symbol: SymbolId,
}

#[derive(Clone, Debug)]
struct SourceFrontendProgram {
    source: SourceText,
    parsed: ParsedSource,
    bound: BoundSource,
    checked: CheckedSource,
    functions: Vec<SourceFunctionSpec>,
    has_script_entry: bool,
    imports: Vec<SourceImportBinding>,
    source_global_slots: BTreeMap<SymbolId, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceImportBinding {
    local_name: String,
    local_symbol: SymbolId,
    slot: u32,
    module_specifier: String,
    binding: SourceModuleBinding,
}

fn render_source_module_binding(binding: &SourceModuleBinding) -> String {
    match binding {
        SourceModuleBinding::Default => {
            "ts4::runtime::node_builtins::SourceModuleBinding::Default".to_string()
        }
        SourceModuleBinding::Namespace => {
            "ts4::runtime::node_builtins::SourceModuleBinding::Namespace".to_string()
        }
        SourceModuleBinding::Named(export_name) => format!(
            "ts4::runtime::node_builtins::SourceModuleBinding::Named({export_name:?}.to_string())"
        ),
    }
}

fn preintern_source_builtin_import_export_names(
    imports: &[SourceImportBinding],
    string_literal_pool: &Rc<RefCell<FrontendStringLiteralPool>>,
) {
    let mut pool = string_literal_pool.borrow_mut();
    let mut seen_modules = BTreeSet::new();
    for import in imports {
        if !seen_modules.insert(import.module_specifier.clone()) {
            continue;
        }
        let Some(descriptor) = node_builtin_module_descriptor(&import.module_specifier) else {
            continue;
        };
        for export in descriptor.exports {
            pool.intern(export.export_name);
        }
    }
}

#[derive(Clone, Debug)]
struct SourcePreparedFunction {
    name: String,
    compiled_symbol_name: String,
    function_id: u32,
    lir: LirFunction,
    seed: AotFunctionLayoutSeed,
    initial_layout: AotFunctionLayout,
    object_layouts: Vec<SourceObjectLayout>,
}

#[derive(Clone, Debug)]
struct SourceCompiledFunction {
    name: String,
    compiled_symbol_name: String,
    function_id: u32,
    lir: LirFunction,
    layout: AotFunctionLayout,
}

#[derive(Clone, Debug)]
struct SourceCompiledProgram {
    source_path: PathBuf,
    target: CompilerTarget,
    compiled_object: CompiledCodeObject,
    functions: Vec<SourceCompiledFunction>,
    object_layouts: Vec<SourceObjectLayout>,
    entry_function_id: Option<u32>,
    entry_parameter_count: Option<usize>,
    entry_kind: Option<SourceEntryKind>,
    entry_is_async: bool,
    imports: Vec<SourceImportBinding>,
    string_literals: Vec<SourceStringLiteral>,
    dynamic_runtime_support: SourceDynamicRuntimeSupport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDynamicRuntimeBinding {
    pub name: String,
    pub kind: DeclarationKind,
    pub declared_type_text: Option<String>,
    pub source_global_slot: u32,
    pub managed_function_id: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceDynamicRuntimeMemberSlotKind {
    Method(ReceiverMethodProofKind),
    Property(ReceiverPropertyProofKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDynamicRuntimeMemberSlot {
    pub receiver_type_name: String,
    pub member_name: String,
    pub kind: SourceDynamicRuntimeMemberSlotKind,
    pub slot_guard: ReceiverMethodSlotGuard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDynamicRuntimeSupport {
    pub source_path: String,
    pub ambient_declaration_texts: Vec<String>,
    pub bindings: Vec<SourceDynamicRuntimeBinding>,
    pub member_slots: Vec<SourceDynamicRuntimeMemberSlot>,
}

#[derive(Clone, Debug)]
struct RegisteredSourceDynamicRuntimeSupport {
    source_path: PathBuf,
    prepared_ambient_declarations: PreparedAmbientDeclarations,
    bindings: Vec<SourceDynamicRuntimeBinding>,
    member_slots: Vec<SourceDynamicRuntimeMemberSlot>,
}

struct SourceDynamicRuntimeState {
    cache: JitCodeCache,
    next_file_id: u32,
    next_fragment_id: u32,
    next_image_id: u64,
    next_eval_ordinal: u32,
    next_function_constructor_ordinal: u32,
}

impl Default for SourceDynamicRuntimeState {
    fn default() -> Self {
        Self {
            cache: JitCodeCache::new(JitCodeCacheConfig::unbounded()),
            next_file_id: SOURCE_DYNAMIC_FILE_ID_BASE,
            next_fragment_id: 1,
            next_image_id: 1,
            next_eval_ordinal: 1,
            next_function_constructor_ordinal: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceEntryKind {
    MainFunction,
    Script,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceStringLiteral {
    id: u32,
    value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceObjectFieldLayout {
    field_id: u32,
    name: String,
    storage_kind: FieldStorageKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceObjectLayout {
    allocation_site: u32,
    family: CompilerIntrinsicObjectFamily,
    debug_name: String,
    fields: Vec<SourceObjectFieldLayout>,
}

#[derive(Clone, Debug)]
struct SourceRustLibraryArtifact {
    rlib_path: PathBuf,
    dependency_dir: PathBuf,
}

static SOURCE_DYNAMIC_RUNTIME_SUPPORT: OnceLock<Mutex<Option<RegisteredSourceDynamicRuntimeSupport>>> =
    OnceLock::new();

thread_local! {
    static SOURCE_DYNAMIC_RUNTIME_STATE: RefCell<SourceDynamicRuntimeState> =
        RefCell::new(SourceDynamicRuntimeState::default());
}

fn source_dynamic_runtime_support(
) -> &'static Mutex<Option<RegisteredSourceDynamicRuntimeSupport>> {
    SOURCE_DYNAMIC_RUNTIME_SUPPORT.get_or_init(|| Mutex::new(None))
}

fn with_source_dynamic_runtime_state<T>(
    f: impl FnOnce(&mut SourceDynamicRuntimeState) -> T,
) -> T {
    SOURCE_DYNAMIC_RUNTIME_STATE.with(|state| {
        let mut state = state.borrow_mut();
        f(&mut state)
    })
}

pub fn reset_source_dynamic_runtime_state() {
    with_source_dynamic_runtime_state(|state| *state = SourceDynamicRuntimeState::default());
    *source_dynamic_runtime_support()
        .lock()
        .expect("source dynamic runtime support lock should not be poisoned") = None;
}

pub fn register_source_dynamic_runtime_support(
    support: SourceDynamicRuntimeSupport,
) -> Result<(), String> {
    let ambient_sources = support
        .ambient_declaration_texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            AmbientDeclarationSource::script(
                FileId::new(
                    SOURCE_DYNAMIC_FILE_ID_BASE
                        .checked_sub(1_000)
                        .and_then(|base| base.checked_add(index as u32))
                        .expect("source dynamic ambient file ids should stay within range"),
                ),
                text.clone(),
            )
        })
        .collect::<Vec<_>>();
    let prepared_ambient_declarations = prepare_ambient_declarations(&ambient_sources).map_err(
        |error| {
            format!(
                "failed to prepare source dynamic ambient declarations for {}: {}",
                support.source_path, error.message
            )
        },
    )?;

    *source_dynamic_runtime_support()
        .lock()
        .expect("source dynamic runtime support lock should not be poisoned") =
        Some(RegisteredSourceDynamicRuntimeSupport {
            source_path: PathBuf::from(support.source_path),
            prepared_ambient_declarations,
            bindings: support.bindings,
            member_slots: support.member_slots,
        });
    Ok(())
}

pub fn initialize_source_dynamic_runtime_bindings() -> Result<(), String> {
    let support = source_dynamic_runtime_support()
        .lock()
        .expect("source dynamic runtime support lock should not be poisoned")
        .clone();
    let Some(support) = support else {
        return Ok(());
    };

    for binding in &support.bindings {
        let Some(function_id) = binding.managed_function_id else {
            if binding.name == "require" {
                let value = source_require_global_value()?;
                source_store_source_global(
                    std::ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
                    u64::from(binding.source_global_slot),
                    value,
                );
            } else if binding.name == "process" {
                let value = source_process_global_value()?;
                source_store_source_global(
                    std::ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
                    u64::from(binding.source_global_slot),
                    value,
                );
            }
            continue;
        };
        if resolve_bootstrap_managed_function(function_id).is_none() {
            return Err(format!(
                "source dynamic runtime binding `{}` is missing managed function {}",
                binding.name, function_id
            ));
        }
        let function_value = source_managed_function_value(
            std::ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
            u64::from(function_id),
        );
        source_store_source_global(
            std::ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
            u64::from(binding.source_global_slot),
            function_value,
        );
    }
    Ok(())
}

pub extern "C" fn source_direct_eval_runtime_helper(
    thread_state: *mut c_void,
    helper_id: u32,
    source: u64,
) -> u64 {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_DIRECT_EVAL,
        "source direct eval helper received unexpected helper id {}",
        helper_id
    );
    let source_text = match source_string_text(source) {
        Ok(source_text) => source_text,
        Err(_) => return source,
    };
    let entry_address = source_dynamic_eval_entry_address(&source_text)
        .unwrap_or_else(|error| panic!("source direct eval {error}"));
    call_dynamic_value_function(entry_address, thread_state, &[])
}

pub extern "C" fn source_function_constructor_runtime_helper(
    _thread_state: *mut c_void,
    helper_id: u32,
    args: u64,
) -> u64 {
    assert_eq!(
        helper_id, SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR,
        "source Function constructor helper received unexpected helper id {}",
        helper_id
    );
    let arg_values =
        source_array_values(args).unwrap_or_else(|error| panic!("source Function helper {error}"));
    let (constructor_parameters, body_text, signature_hash) =
        decode_function_constructor_parts(&arg_values)
            .unwrap_or_else(|error| panic!("source Function helper {error}"));
    let entry_address = source_dynamic_function_constructor_entry_address(
        &body_text,
        constructor_parameters,
        signature_hash,
    )
    .unwrap_or_else(|error| panic!("source Function helper {error}"));
    u64::try_from(entry_address).expect("source dynamic function entry address should fit u64")
}

fn source_dynamic_eval_entry_address(source_text: &str) -> Result<usize, String> {
    let support = source_dynamic_runtime_support()
        .lock()
        .expect("source dynamic runtime support lock should not be poisoned")
        .clone()
        .ok_or_else(|| "source dynamic runtime support was not registered".to_string())?;
    with_source_dynamic_runtime_state(|state| {
        let ordinal = state.next_eval_ordinal;
        state.next_eval_ordinal = state
            .next_eval_ordinal
            .checked_add(1)
            .expect("source dynamic eval ordinals should not overflow");
        let request = DynamicCodeRequest::direct_eval(
            1,
            1,
            1,
            Some(1),
            hash_source_dynamic(&source_text),
            DirectEvalSite::new(support.source_path.display().to_string(), 0, 0, ordinal),
        );
        compile_source_dynamic_fragment_locked(state, &support, source_text, &request, Vec::new())
    })
}

fn source_dynamic_function_constructor_entry_address(
    body_text: &str,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
    signature_hash: u64,
) -> Result<usize, String> {
    let support = source_dynamic_runtime_support()
        .lock()
        .expect("source dynamic runtime support lock should not be poisoned")
        .clone()
        .ok_or_else(|| "source dynamic runtime support was not registered".to_string())?;
    with_source_dynamic_runtime_state(|state| {
        let ordinal = state.next_function_constructor_ordinal;
        state.next_function_constructor_ordinal = state
            .next_function_constructor_ordinal
            .checked_add(1)
            .expect("source dynamic Function constructor ordinals should not overflow");
        let request = DynamicCodeRequest::function_constructor(
            1,
            1,
            Some(1),
            hash_source_dynamic(&body_text),
            signature_hash,
            ordinal,
        );
        compile_source_dynamic_fragment_locked(
            state,
            &support,
            body_text,
            &request,
            constructor_parameters,
        )
    })
}

fn compile_source_dynamic_fragment_locked(
    state: &mut SourceDynamicRuntimeState,
    support: &RegisteredSourceDynamicRuntimeSupport,
    source_text: &str,
    request: &DynamicCodeRequest,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
) -> Result<usize, String> {
    let key = request.semantic_key(JitOptimizationTier::Cold);
    if let Some(handle) = state.cache.lookup(&key) {
        return Ok(handle.entry_address());
    }

    let target = host_compiler_target().ok_or_else(|| {
        format!(
            "source dynamic compilation is unavailable on host target {}",
            host_target_display_triple()
        )
    })?;
    let backend = NativeAotBackend::new();
    let file_id = FileId::new(state.next_file_id);
    state.next_file_id = state
        .next_file_id
        .checked_add(1)
        .expect("source dynamic file ids should not overflow");
    let fragment_id = state.next_fragment_id;
    state.next_fragment_id = state
        .next_fragment_id
        .checked_add(1)
        .expect("source dynamic fragment ids should not overflow");

    let program =
        prepare_dynamic_code_frontend_with_prepared_ambient_source_bindings_and_constructor_parameters(
            file_id,
            source_text,
            request,
            None,
            source_dynamic_bindings(&support.bindings),
            constructor_parameters,
            &support.prepared_ambient_declarations,
        );
    ensure_dynamic_frontend_program_is_clean(&program, request)?;

    let member_slots = resolve_source_dynamic_member_slots(&program.bound, &support.member_slots)?;
    let mut literal_pool = FrontendStringLiteralPool::with_starting_id(
        SOURCE_DYNAMIC_STRING_LITERAL_ID_BASE
            .checked_add(
                fragment_id
                    .checked_mul(SOURCE_DYNAMIC_STRING_LITERAL_ID_STRIDE)
                    .ok_or_else(|| {
                        "source dynamic string literal id stride overflowed".to_string()
                    })?,
            )
            .ok_or_else(|| "source dynamic string literal ids overflowed".to_string())?,
    );
    for (literal, literal_id) in source_registered_string_literals() {
        literal_pool.register_existing(literal, literal_id);
    }
    let string_literal_pool = Rc::new(RefCell::new(literal_pool));
    let lowered = program
        .lower_to_hir_with_string_pool_and_source_globals(
            &member_slots,
            &source_dynamic_source_global_slots(&support.bindings),
            string_literal_pool.clone(),
        )
        .map_err(|error| {
            format!(
                "failed to lower source dynamic fragment {:?}: {error}",
                request.kind()
            )
        })?;
    for (literal_id, literal) in string_literal_pool.borrow().entries() {
        register_source_string_literal(literal_id, literal).map_err(|error| {
            format!(
                "failed to register source dynamic string literal {} for {:?}: {error}",
                literal_id,
                request.kind()
            )
        })?;
    }
    let mir = lower_hir_to_mir(&lowered.hir).map_err(|error| {
        format!(
            "failed to lower source dynamic fragment {:?} to MIR: {error}",
            request.kind()
        )
    })?;
    let optimized = optimize_mir(&mir).map_err(|error| {
        format!(
            "failed to optimize source dynamic fragment {:?}: {error}",
            request.kind()
        )
    })?;
    let mut lir = lower_mir_to_lir(&optimized.function).map_err(|error| {
        format!(
            "failed to lower source dynamic fragment {:?} to LIR: {error}",
            request.kind()
        )
    })?;

    let function_id = SOURCE_DYNAMIC_FUNCTION_ID_BASE
        .checked_add(fragment_id)
        .expect("source dynamic function ids should not overflow");
    lir.name = format!("source_dynamic_fragment_{fragment_id}");
    let seed = source_function_layout_seed(function_id, &support.source_path, request.display_name(), &lir);
    let initial_layout = derive_aot_function_layout(&lir, &seed).map_err(|error| {
        format!(
            "failed to derive initial source dynamic fragment layout {:?}: {error}",
            request.kind()
        )
    })?;

    let compiled = compile_lir_function_to_native_object(&backend, &lir, Some(&initial_layout), target)
        .map_err(|error| {
            format!(
                "failed to compile source dynamic fragment {:?}: {error}",
                request.kind()
            )
        })?;
    let layout = derive_native_compiled_aot_function_layout(&lir, &seed, &compiled).map_err(|error| {
        format!(
            "failed to derive source dynamic fragment layout {:?}: {error}",
            request.kind()
        )
    })?;
    let image_id = state.next_image_id;
    state.next_image_id = state
        .next_image_id
        .checked_add(1)
        .expect("source dynamic image ids should not overflow");

    let handle = state
        .cache
        .install_linked_fragment(
            key,
            image_id,
            fragment_id,
            compiled.text_section().clone(),
            AotImageFunction {
                function: &lir,
                layout: &layout,
            },
            &SourceDynamicLinkResolver,
        )
        .map_err(|error| {
            format!(
                "failed to install source dynamic fragment {:?}: {error}",
                request.kind()
            )
        })?;
    Ok(handle.entry_address())
}

fn ensure_dynamic_frontend_program_is_clean(
    program: &super::compiler::dynamic_frontend::DynamicCodeFrontendProgram,
    request: &DynamicCodeRequest,
) -> Result<(), String> {
    if !program.parsed.lex_diagnostics.is_empty() {
        return Err(format!(
            "source dynamic fragment {:?} lex diagnostics: {:#?}",
            request.kind(),
            program.parsed.lex_diagnostics
        ));
    }
    if !program.parsed.parse_diagnostics.is_empty() {
        return Err(format!(
            "source dynamic fragment {:?} parse diagnostics: {:#?}",
            request.kind(),
            program.parsed.parse_diagnostics
        ));
    }
    if !program.bound.diagnostics.is_empty() {
        return Err(format!(
            "source dynamic fragment {:?} bind diagnostics: {:#?}",
            request.kind(),
            program.bound.diagnostics
        ));
    }
    if !program.checked.diagnostics.is_empty() {
        return Err(format!(
            "source dynamic fragment {:?} checker diagnostics: {:#?}",
            request.kind(),
            program.checked.diagnostics
        ));
    }
    Ok(())
}

fn source_dynamic_bindings(bindings: &[SourceDynamicRuntimeBinding]) -> Vec<DynamicSourceBinding> {
    bindings
        .iter()
        .filter(|binding| {
            binding.kind != DeclarationKind::Class
                && !matches!(binding.name.as_str(), "require" | "process")
        })
        .map(|binding| {
            let mut dynamic = DynamicSourceBinding::new(
                binding.name.clone(),
                binding.kind,
                super::frontend::CheckedType::Any,
            );
            if let Some(declared_type_text) = binding.declared_type_text.as_ref() {
                dynamic = dynamic.with_declared_type_text(declared_type_text.clone());
            }
            dynamic
        })
        .collect()
}

fn source_dynamic_source_global_slots(
    bindings: &[SourceDynamicRuntimeBinding],
) -> BTreeMap<String, u32> {
    bindings
        .iter()
        .map(|binding| (binding.name.clone(), binding.source_global_slot))
        .collect()
}

fn resolve_source_dynamic_member_slots(
    bound: &BoundSource,
    member_slots: &[SourceDynamicRuntimeMemberSlot],
) -> Result<Vec<FrontendMemberSlotBinding>, String> {
    member_slots
        .iter()
        .map(|slot| {
            let receiver_type = bound
                .resolve_symbol(bound.root_scope, &slot.receiver_type_name)
                .ok_or_else(|| {
                    format!(
                        "source dynamic fragment cannot resolve receiver type `{}`",
                        slot.receiver_type_name
                    )
                })?;
            Ok(match slot.kind {
                SourceDynamicRuntimeMemberSlotKind::Method(proof_kind) =>
                    FrontendMemberSlotBinding::new(
                        receiver_type,
                        slot.member_name.clone(),
                        proof_kind,
                        slot.slot_guard,
                    ),
                SourceDynamicRuntimeMemberSlotKind::Property(proof_kind) =>
                    FrontendMemberSlotBinding::property(
                        receiver_type,
                        slot.member_name.clone(),
                        proof_kind,
                        slot.slot_guard,
                    ),
            })
        })
        .collect()
}

fn decode_function_constructor_parts(
    values: &[u64],
) -> Result<(Vec<DynamicFunctionConstructorParameter>, String, u64), String> {
    if values.is_empty() {
        return Ok((Vec::new(), String::new(), hash_source_dynamic(&Vec::<String>::new())));
    }

    let mut parameter_names = Vec::new();
    for value in &values[..values.len() - 1] {
        let parameter_text = source_string_text(*value)?;
        for segment in parameter_text.split(',') {
            let parameter_name = segment.trim();
            if parameter_name.is_empty() {
                continue;
            }
            parameter_names.push(parameter_name.to_string());
        }
    }
    let constructor_parameters = parameter_names
        .iter()
        .map(|name| DynamicFunctionConstructorParameter::new(
            name.clone(),
            super::frontend::CheckedType::Any,
        ))
        .collect::<Vec<_>>();
    let body_text = source_string_text(*values.last().expect("checked non-empty"))?;
    let signature_hash = hash_source_dynamic(&parameter_names);
    Ok((constructor_parameters, body_text, signature_hash))
}

fn hash_source_dynamic<T: Hash>(value: &T) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn source_runtime_helper_entry_address(helper_id: u32) -> Option<usize> {
    Some(match helper_id {
        SOURCE_RUNTIME_HELPER_ARRAY_LENGTH
        | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
        | SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
        | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH => source_array_length as usize,
        SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH => source_typed_array_length as usize,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG => source_console_log as usize,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0 => source_console_log_0 as usize,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2 => source_console_log_2 as usize,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3 => source_console_log_3 as usize,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4 => source_console_log_4 as usize,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY => source_console_log_array as usize,
        SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT => source_load_array_element as usize,
        SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT => source_load_typed_array_element as usize,
        SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL => source_load_source_global as usize,
        SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY => source_is_source_array as usize,
        SOURCE_RUNTIME_HELPER_ARRAY_POP
        | SOURCE_RUNTIME_HELPER_ARRAY_JOIN
        | SOURCE_RUNTIME_HELPER_ARRAY_SLICE
        | SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES
        | SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF => source_array_method as usize,
        SOURCE_RUNTIME_HELPER_STRING_CONCAT => source_string_concat as usize,
        SOURCE_RUNTIME_HELPER_DYNAMIC_ADD => source_dynamic_add as usize,
        SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32 => source_number_from_i32 as usize,
        SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE => source_number_literal_value as usize,
        SOURCE_RUNTIME_HELPER_NUMBER_ADD
        | SOURCE_RUNTIME_HELPER_NUMBER_SUB
        | SOURCE_RUNTIME_HELPER_NUMBER_MUL
        | SOURCE_RUNTIME_HELPER_NUMBER_DIV
        | SOURCE_RUNTIME_HELPER_NUMBER_REM
        | SOURCE_RUNTIME_HELPER_NUMBER_EQ
        | SOURCE_RUNTIME_HELPER_NUMBER_NE
        | SOURCE_RUNTIME_HELPER_NUMBER_LT
        | SOURCE_RUNTIME_HELPER_NUMBER_LE
        | SOURCE_RUNTIME_HELPER_NUMBER_GT
        | SOURCE_RUNTIME_HELPER_NUMBER_GE => source_number_binary as usize,
        SOURCE_RUNTIME_HELPER_NUMERIC_LT
        | SOURCE_RUNTIME_HELPER_NUMERIC_LE
        | SOURCE_RUNTIME_HELPER_NUMERIC_GT
        | SOURCE_RUNTIME_HELPER_NUMERIC_GE => source_numeric_compare as usize,
        SOURCE_RUNTIME_HELPER_NUMBER_NEGATE => source_number_negate as usize,
        SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY => source_number_is_truthy as usize,
        SOURCE_RUNTIME_HELPER_STRING_CHAR_AT
        | SOURCE_RUNTIME_HELPER_STRING_SLICE
        | SOURCE_RUNTIME_HELPER_STRING_SUBSTRING
        | SOURCE_RUNTIME_HELPER_STRING_INCLUDES
        | SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH
        | SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH
        | SOURCE_RUNTIME_HELPER_STRING_INDEX_OF
        | SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE
        | SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE
        | SOURCE_RUNTIME_HELPER_STRING_TRIM => source_string_method as usize,
        SOURCE_RUNTIME_HELPER_STRING_EQUAL => source_string_equal as usize,
        SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL => source_string_not_equal as usize,
        SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL => source_dynamic_loose_equal as usize,
        SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL => source_dynamic_loose_not_equal as usize,
        SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL => source_dynamic_strict_equal as usize,
        SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL => source_dynamic_strict_not_equal as usize,
        SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE => source_object_set_prototype as usize,
        SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE => source_reflect_set_prototype as usize,
        SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE => source_object_get_prototype as usize,
        SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE => source_reflect_get_prototype as usize,
        SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY => source_object_define_property as usize,
        SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY => source_reflect_define_property as usize,
        SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES => source_object_define_properties as usize,
        SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR => {
            source_object_get_own_property_descriptor as usize
        }
        SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR => {
            source_reflect_get_own_property_descriptor as usize
        }
        SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS => {
            source_object_get_own_property_descriptors as usize
        }
        SOURCE_RUNTIME_HELPER_REFLECT_GET => source_reflect_get as usize,
        SOURCE_RUNTIME_HELPER_REFLECT_SET => source_reflect_set as usize,
        SOURCE_RUNTIME_HELPER_REFLECT_HAS => source_reflect_has as usize,
        SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY => source_load_named_property as usize,
        SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY => source_store_named_property as usize,
        SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT => {
            source_store_named_property_strict as usize
        }
        SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY => source_delete_named_property as usize,
        SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT => {
            source_delete_named_property_strict as usize
        }
        SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE => source_string_literal_value as usize,
        SOURCE_RUNTIME_HELPER_CREATE_CLASS => source_create_class as usize,
        SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS => source_construct_class as usize,
        SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER => source_create_array_buffer as usize,
        SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW => source_create_data_view as usize,
        SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY => source_create_typed_array as usize,
        SOURCE_RUNTIME_HELPER_DATA_VIEW_GET => source_data_view_get as usize,
        SOURCE_RUNTIME_HELPER_DATA_VIEW_SET => source_data_view_set as usize,
        SOURCE_RUNTIME_HELPER_DIRECT_EVAL => source_direct_eval_runtime_helper as usize,
        SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR => {
            source_function_constructor_runtime_helper as usize
        }
        SOURCE_RUNTIME_HELPER_CREATE_VTHREAD => source_create_vthread as usize,
        SOURCE_RUNTIME_HELPER_ARRAY_PUSH
        | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH
        | SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH
        | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH => source_array_push as usize,
        SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY => source_set_array_policy as usize,
        SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY => source_vthread_run_array as usize,
        SOURCE_RUNTIME_HELPER_PROMISE_ALL => source_promise_all as usize,
        SOURCE_RUNTIME_HELPER_AWAIT_VALUE => source_await_value as usize,
        SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC => source_register_compiled_async as usize,
        SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC => source_process_compiled_async as usize,
        SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL => {
            source_settle_compiled_async_fulfill as usize
        }
        SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT => source_settle_compiled_async_reject as usize,
        SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME => {
            source_invalid_compiled_async_resume as usize
        }
        SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT
        | SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT => source_store_array_element as usize,
        SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT => {
            source_store_typed_array_element as usize
        }
        SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL => source_store_source_global as usize,
        SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE => source_managed_function_value as usize,
        _ => return None,
    })
}

fn source_dynamic_js_call_entry_address(
    entrypoint: JsCallEntrypoint,
    argument_count: usize,
) -> Option<usize> {
    match entrypoint {
        JsCallEntrypoint::ManagedDirect => managed_direct_adapter_entry_address(argument_count),
        JsCallEntrypoint::ManagedIndirect => indirect_call_adapter_entry_address(argument_count),
        JsCallEntrypoint::JitEntryDirect => jit_entry_direct_adapter_entry_address(argument_count),
        JsCallEntrypoint::JitEntryIndirect => indirect_call_adapter_entry_address(argument_count),
        JsCallEntrypoint::JitCallbackDirect => jit_entry_direct_host_entry_adapter_entry_address(argument_count),
        JsCallEntrypoint::JitCallbackIndirect => indirect_host_entry_adapter_entry_address(argument_count),
    }
}

struct SourceDynamicLinkResolver;

impl CodeLinkResolver for SourceDynamicLinkResolver {
    fn resolve_runtime_symbol(&self, symbol: RuntimeSymbolTarget) -> Option<usize> {
        match symbol {
            RuntimeSymbolTarget::CompilerIntrinsic(entrypoint) => {
                Some(compiler_intrinsic_entry_address(entrypoint))
            }
            RuntimeSymbolTarget::RuntimeHelper {
                helper_id: Some(helper_id),
                ..
            } => source_runtime_helper_entry_address(helper_id),
            RuntimeSymbolTarget::JsCall {
                entrypoint,
                argument_count,
                ..
            } => source_dynamic_js_call_entry_address(entrypoint, argument_count as usize),
            _ => None,
        }
    }
}

pub fn run_cli<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let args = args.into_iter().map(Into::into).collect::<Vec<_>>();
    if args.is_empty() {
        print_main_help();
        return ExitCode::SUCCESS;
    }

    let command = stringify(&args[0]);
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print_main_help();
            ExitCode::SUCCESS
        }
        "test" => run_test_command(&args[1..]),
        "bench" => run_bench_command(&args[1..]),
        "build" => run_build_command(&args[1..]),
        "run" => run_run_command(&args[1..]),
        "targets" => run_targets_command(&args[1..]),
        "tsconfig" => run_tsconfig_command(&args[1..]),
        command => {
            eprintln!("unknown ts4 subcommand `{command}`");
            print_main_help();
            ExitCode::from(2)
        }
    }
}

fn run_test_command(args: &[OsString]) -> ExitCode {
    let command = match parse_test_command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            print_test_help();
            return ExitCode::from(2);
        }
    };

    if command.show_help {
        print_test_help();
        return ExitCode::SUCCESS;
    }

    let compile_jobs = command.jobs.unwrap_or_else(available_parallelism);
    let selection = match select_test_suites(&command) {
        Ok(selection) => selection,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };

    if selection.is_empty() {
        eprintln!("no test suites matched the requested filters");
        return ExitCode::from(2);
    }

    if command.list && command.selectors.is_empty() {
        println!("matched suites:");
        for suite in &selection {
            let default_marker = if suite.default_in_fast_suite {
                "fast"
            } else {
                "extended"
            };
            println!(
                "  {} [{}] {} ({}) - {}",
                suite.id,
                suite.tags.join(","),
                suite.relative_path,
                default_marker,
                suite.description
            );
        }
        return ExitCode::SUCCESS;
    }

    let compile_started = Instant::now();
    let executables = match compile_test_binaries(&selection, compile_jobs) {
        Ok(executables) => executables,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let compile_duration = compile_started.elapsed();

    let jobs = match build_test_jobs(
        &selection,
        &executables,
        &command.selectors,
        &command.libtest_args,
    ) {
        Ok(jobs) => jobs,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };

    if jobs.is_empty() {
        eprintln!("no tests matched the requested exact names");
        return ExitCode::from(2);
    }

    if command.list {
        println!("matched test jobs:");
        for job in jobs {
            println!("  {}", job.label);
        }
        return ExitCode::SUCCESS;
    }

    let worker_count = available_parallelism().min(jobs.len().max(1));
    let artifact_root = match prepare_artifact_directory() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("failed to create test artifact directory: {error}");
            return ExitCode::from(1);
        }
    };

    println!(
        "compiled {} suite binaries in {:.2?} with {} compile job(s); running {} job(s) on {} worker(s)",
        selection.len(),
        compile_duration,
        compile_jobs,
        jobs.len(),
        worker_count
    );

    let run_started = Instant::now();
    let results = run_test_jobs(jobs, worker_count, artifact_root.clone());
    let run_duration = run_started.elapsed();

    let mut failures = results
        .iter()
        .filter(|result| !result.success)
        .cloned()
        .collect::<Vec<_>>();
    failures.sort_by(|left, right| left.label.cmp(&right.label));

    if failures.is_empty() {
        let _ = fs::remove_dir(&artifact_root);
        println!(
            "ok: {} test job(s) passed in {:.2?}",
            results.len(),
            run_duration
        );
        return ExitCode::SUCCESS;
    }

    eprintln!(
        "FAILED: {} of {} test job(s) failed in {:.2?}",
        failures.len(),
        results.len(),
        run_duration
    );
    for failure in failures {
        let artifact = failure
            .artifact_path
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<no artifact written>".to_string());
        match failure.error {
            Some(error) => {
                eprintln!(
                    "  {} ({:.2?}) -> {} [{}]",
                    failure.label, failure.duration, artifact, error
                )
            }
            None => eprintln!(
                "  {} ({:.2?}) -> {}",
                failure.label, failure.duration, artifact
            ),
        }
    }
    ExitCode::from(1)
}

fn run_bench_command(args: &[OsString]) -> ExitCode {
    let command = match parse_bench_command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            print_bench_help();
            return ExitCode::from(2);
        }
    };

    if command.show_help {
        print_bench_help();
        return ExitCode::SUCCESS;
    }

    if command.list {
        println!("available benchmark suites:");
        for bench in BENCHMARKS {
            println!("  {} -> {}", bench.id, bench.description);
        }
        return ExitCode::SUCCESS;
    }

    let selected = if command.all {
        BENCHMARKS.iter().collect::<Vec<_>>()
    } else if command.selectors.is_empty() {
        eprintln!("bench requires one or more benchmark names or --all");
        return ExitCode::from(2);
    } else {
        let mut selected = Vec::new();
        for selector in &command.selectors {
            let Some(bench) = BENCHMARKS.iter().find(|bench| bench.id == selector) else {
                eprintln!("unknown benchmark `{selector}`");
                return ExitCode::from(2);
            };
            selected.push(bench);
        }
        selected
    };

    let benchmark_artifact_root = if command.baseline.is_some() || command.save_baseline.is_some() {
        match prepare_timestamped_directory("ts4-bench-artifacts") {
            Ok(path) => Some(path),
            Err(error) => {
                eprintln!("failed to create benchmark artifact directory: {error}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };
    let baseline_root = benchmark_baseline_root(&command);
    let regression_threshold_pct = command
        .regression_threshold_pct
        .unwrap_or(DEFAULT_BENCHMARK_REGRESSION_THRESHOLD_PCT);
    let mut compared_metrics = 0usize;
    let mut regressions = Vec::new();
    let mut comparison_incompatibilities = Vec::new();
    let mut saved_baselines = Vec::new();

    for bench in selected {
        println!("running benchmark {}", bench.id);
        let mut cargo_args = vec![
            OsString::from("run"),
            OsString::from("--quiet"),
            OsString::from("--bin"),
            OsString::from(bench.cargo_bin),
        ];
        if command.release {
            cargo_args.push(OsString::from("--release"));
        }
        if !command.extra_args.is_empty() {
            cargo_args.push(OsString::from("--"));
            cargo_args.extend(command.extra_args.iter().cloned());
        }
        let report_path = benchmark_artifact_root
            .as_ref()
            .map(|root| root.join(format!("{}.json", bench.id)));
        let exit = run_cargo_command_with_env(&cargo_args, report_path.as_deref());
        if exit != ExitCode::SUCCESS {
            return exit;
        }

        let Some(report_path) = &report_path else {
            continue;
        };
        let current_report = match load_benchmark_report(report_path) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(1);
            }
        };

        if let Some(save_baseline) = &command.save_baseline {
            let destination = baseline_root
                .join(save_baseline)
                .join(format!("{}.json", bench.id));
            if let Err(error) = current_report.write_json(&destination) {
                eprintln!("{error}");
                return ExitCode::from(1);
            }
            println!("saved baseline {} -> {}", bench.id, destination.display());
            saved_baselines.push(destination);
        }

        if let Some(baseline_name) = &command.baseline {
            let baseline_path = baseline_root
                .join(baseline_name)
                .join(format!("{}.json", bench.id));
            let baseline_report = match load_benchmark_report(&baseline_path) {
                Ok(report) => report,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::from(1);
                }
            };
            let comparison = match compare_benchmark_reports(
                &current_report,
                &baseline_report,
                regression_threshold_pct,
            ) {
                Ok(comparison) => comparison,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::from(1);
                }
            };
            print_benchmark_comparison(
                bench.id,
                baseline_name,
                &comparison,
                regression_threshold_pct,
            );
            compared_metrics += comparison.compared_metrics;
            regressions.extend(
                comparison
                    .regressions
                    .iter()
                    .cloned()
                    .map(|regression| (bench.id.to_string(), regression)),
            );
            comparison_incompatibilities.extend(comparison.missing_from_baseline.iter().map(
                |metric| {
                    format!(
                        "{bench_id}: missing from baseline: {metric}",
                        bench_id = bench.id
                    )
                },
            ));
            comparison_incompatibilities.extend(comparison.missing_from_current.iter().map(
                |metric| {
                    format!(
                        "{bench_id}: missing from current run: {metric}",
                        bench_id = bench.id
                    )
                },
            ));
        }
    }

    if let Some(baseline_name) = &command.baseline {
        if compared_metrics == 0 {
            eprintln!(
                "baseline comparison against `{baseline_name}` did not find any tracked metrics"
            );
            return ExitCode::from(1);
        }
        if !comparison_incompatibilities.is_empty() {
            eprintln!("baseline comparison incompatibilities:");
            for incompatibility in &comparison_incompatibilities {
                eprintln!("  {incompatibility}");
            }
            return ExitCode::from(1);
        }
        if !regressions.is_empty() {
            eprintln!(
                "detected {} tracked regression(s) beyond {:.1}% against baseline `{baseline_name}`",
                regressions.len(),
                regression_threshold_pct
            );
            for (bench_id, regression) in &regressions {
                eprintln!(
                    "  {} -> {} current={}{} baseline={}{}{}",
                    bench_id,
                    regression.metric,
                    format_float(regression.current_value),
                    regression.unit_suffix(),
                    format_float(regression.baseline_value),
                    regression.unit_suffix(),
                    regression.delta_suffix()
                );
            }
            if command.fail_on_regression {
                return ExitCode::from(1);
            }
        } else {
            println!(
                "baseline `{baseline_name}` matched {} tracked metric(s) with no regressions beyond {:.1}%",
                compared_metrics, regression_threshold_pct
            );
        }
    }

    if let Some(root) = benchmark_artifact_root {
        println!("benchmark artifacts: {}", root.display());
    }
    if !saved_baselines.is_empty() {
        println!("saved {} benchmark baseline file(s)", saved_baselines.len());
    }

    ExitCode::SUCCESS
}

fn run_build_command(args: &[OsString]) -> ExitCode {
    let command = match parse_build_command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            print_build_help();
            return ExitCode::from(2);
        }
    };

    if command.show_help {
        print_build_help();
        return ExitCode::SUCCESS;
    }

    let source_path = match build_command_source_path(&command) {
        Ok(source_path) => source_path,
        Err(error) => {
            eprintln!("{error}");
            print_build_help();
            return ExitCode::from(2);
        }
    };
    if let Some(source_path) = source_path {
        return run_source_build_command(&command, &source_path);
    }

    let jobs = command.jobs.unwrap_or_else(available_parallelism);
    let mut cargo_args = vec![
        OsString::from("build"),
        OsString::from("-j"),
        OsString::from(jobs.to_string()),
    ];
    if command.release {
        cargo_args.push(OsString::from("--release"));
    }
    cargo_args.extend(command.extra_args);
    let exit = run_cargo_command(&cargo_args);
    if exit != ExitCode::SUCCESS {
        return exit;
    }

    let mut artifact_query_args = cargo_args.clone();
    artifact_query_args.push(OsString::from("--quiet"));
    artifact_query_args.push(OsString::from("--message-format=json-render-diagnostics"));
    let built_executable = match query_cargo_named_bin_executable(&artifact_query_args, "ts4") {
        Ok(executable) => executable,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };

    let Some(built_executable) = built_executable else {
        println!(
            "build succeeded, but cargo did not emit a ts4 executable artifact to copy into the workspace root"
        );
        return ExitCode::SUCCESS;
    };

    match copy_built_executable_to_workspace_root(&built_executable) {
        Ok(destination) => {
            println!(
                "copied {} -> {}",
                built_executable.display(),
                destination.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn run_run_command(args: &[OsString]) -> ExitCode {
    let command = match parse_run_command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            print_run_help();
            return ExitCode::from(2);
        }
    };

    if command.show_help {
        print_run_help();
        return ExitCode::SUCCESS;
    }

    let Some(ref bin) = command.bin else {
        eprintln!("run requires a cargo bin name");
        print_run_help();
        return ExitCode::from(2);
    };

    if looks_like_source_file_path(&bin) {
        return run_source_run_command(&command, Path::new(&bin));
    }

    let mut cargo_args = vec![
        OsString::from("run"),
        OsString::from("--quiet"),
        OsString::from("--bin"),
        OsString::from(bin),
    ];
    if command.release {
        cargo_args.push(OsString::from("--release"));
    }
    if !command.program_args.is_empty() {
        cargo_args.push(OsString::from("--"));
        cargo_args.extend(command.program_args);
    }
    run_cargo_command(&cargo_args)
}

fn run_targets_command(args: &[OsString]) -> ExitCode {
    let command = match parse_targets_command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            print_targets_help();
            return ExitCode::from(2);
        }
    };

    if command.show_help {
        print_targets_help();
        return ExitCode::SUCCESS;
    }

    print!("{}", format_supported_targets_listing());
    ExitCode::SUCCESS
}

fn run_tsconfig_command(args: &[OsString]) -> ExitCode {
    let command = match parse_tsconfig_command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            print_tsconfig_help();
            return ExitCode::from(2);
        }
    };

    if command.show_help {
        print_tsconfig_help();
        return ExitCode::SUCCESS;
    }

    let config_path = command.path.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("tsconfig.json")
    });
    if command.graph {
        let graph = match load_ts_project_graph(&config_path) {
            Ok(graph) => graph,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(1);
            }
        };

        if command.json {
            match serde_json::to_string_pretty(&graph) {
                Ok(serialized) => println!("{serialized}"),
                Err(error) => {
                    eprintln!(
                        "failed to serialize project graph rooted at {}: {error}",
                        graph.root_config_path.display()
                    );
                    return ExitCode::from(1);
                }
            }
        } else {
            print!("{}", format_ts_project_graph_summary(&graph));
        }

        if graph.has_errors() {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        }
    } else {
        let config = match load_tsconfig(&config_path) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(1);
            }
        };

        if command.json {
            match serde_json::to_string_pretty(&config) {
                Ok(serialized) => println!("{serialized}"),
                Err(error) => {
                    eprintln!(
                        "failed to serialize normalized tsconfig {}: {error}",
                        config.config_path.display()
                    );
                    return ExitCode::from(1);
                }
            }
        } else {
            print!("{}", format_tsconfig_summary(&config));
        }

        if config.has_errors() {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        }
    }
}

fn build_command_source_path(command: &BuildCommand) -> Result<Option<PathBuf>, String> {
    let source_arguments = command
        .extra_args
        .iter()
        .filter(|argument| looks_like_source_file_path(&stringify(argument)))
        .collect::<Vec<_>>();
    if source_arguments.is_empty() {
        return Ok(None);
    }
    if command.extra_args.len() != 1 {
        return Err(
            "source-file build accepts exactly one source path and no additional cargo build arguments"
                .to_string(),
        );
    }
    Ok(Some(PathBuf::from(&command.extra_args[0])))
}

fn run_source_build_command(command: &BuildCommand, source_path: &Path) -> ExitCode {
    if command.release {
        eprintln!("source-file build does not support --release yet");
        return ExitCode::from(2);
    }
    if command.jobs.is_some() {
        eprintln!("source-file build does not support --jobs because it bypasses cargo");
        return ExitCode::from(2);
    }
    let compiled = match compile_source_program(source_path) {
        Ok(compiled) => compiled,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let output_path = match link_source_program_executable(&compiled) {
        Ok(output_path) => output_path,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    println!(
        "built {} -> {}",
        source_path.display(),
        output_path.display()
    );
    ExitCode::SUCCESS
}

fn run_source_run_command(command: &RunCommand, source_path: &Path) -> ExitCode {
    if command.release {
        eprintln!("source-file run does not support --release yet");
        return ExitCode::from(2);
    }
    if !command.program_args.is_empty() {
        eprintln!("source-file run does not support program arguments yet");
        return ExitCode::from(2);
    }
    let compiled = match compile_source_program(source_path) {
        Ok(compiled) => compiled,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let result = match run_compiled_source_program(&compiled) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    if let Some(result) = result {
        println!("{result}");
    }
    ExitCode::SUCCESS
}

fn source_function_symbol_name(function_id: u32, logical_name: &str) -> String {
    format!(
        "ts4_source_fn_{function_id}_{}",
        sanitize_symbol_component(logical_name)
    )
}

fn source_wrapper_symbol_name(function_id: u32) -> String {
    format!("ts4_source_wrapper_fn_{function_id}")
}

fn source_entry_function<'a>(
    program: &'a SourceCompiledProgram,
    action: &str,
) -> Result<&'a SourceCompiledFunction, String> {
    let entry_function_id = program.entry_function_id.ok_or_else(|| {
        format!(
            "source-file {action} currently requires top-level executable statements or a zero-argument top-level `function main() {{ ... }}` in {}",
            program.source_path.display()
        )
    })?;
    if program.entry_parameter_count != Some(0) {
        return Err(format!(
            "source-file {action} currently requires top-level executable statements or a zero-argument top-level `main()` in {}",
            program.source_path.display()
        ));
    }
    program
        .functions
        .iter()
        .find(|function| function.function_id == entry_function_id)
        .ok_or_else(|| {
            format!(
                "compiled source program for {} is missing entrypoint metadata for function id {}",
                program.source_path.display(),
                entry_function_id
            )
        })
}

fn link_source_program_executable(program: &SourceCompiledProgram) -> Result<PathBuf, String> {
    let entry = source_entry_function(program, "build")?;
    ensure_supported_source_standalone_runtime_symbols(program)?;
    let rust_library = find_ts4_rust_library_artifact()?;
    let workspace = create_source_build_workspace(&program.source_path)?;
    let object_path = workspace.join(match program.target.os() {
        TargetOs::Windows => "source.obj",
        TargetOs::MacOs | TargetOs::Linux => "source.o",
    });
    let wrapper_path = workspace.join("main.rs");
    fs::write(&object_path, program.compiled_object.object_bytes()).map_err(|error| {
        format!(
            "failed to write temporary source object {}: {error}",
            object_path.display()
        )
    })?;
    fs::write(&wrapper_path, render_source_wrapper_program(program, entry)).map_err(|error| {
        format!(
            "failed to write temporary source wrapper {}: {error}",
            wrapper_path.display()
        )
    })?;

    let output_path = source_executable_output_path(&program.source_path, program.target);
    let rustc_args = vec![
        OsString::from("--edition=2024"),
        wrapper_path.as_os_str().to_os_string(),
        OsString::from("-o"),
        output_path.as_os_str().to_os_string(),
        OsString::from("-L"),
        OsString::from(format!(
            "dependency={}",
            rust_library.dependency_dir.display()
        )),
        OsString::from("--extern"),
        OsString::from(format!("ts4={}", rust_library.rlib_path.display())),
        OsString::from("-C"),
        OsString::from(format!("link-arg={}", object_path.display())),
    ];
    let output = Command::new("rustc")
        .current_dir(manifest_dir())
        .args(&rustc_args)
        .output()
        .map_err(|error| {
            format!(
                "failed to execute {}: {error}",
                format_shell_command("rustc", &rustc_args)
            )
        })?;
    if !output.status.success() {
        Err(format!(
            "failed to link standalone source executable {}\n{}",
            output_path.display(),
            format_process_output(
                &format_shell_command("rustc", &rustc_args),
                &output.stdout,
                &output.stderr
            )
        ))
    } else {
        Ok(output_path)
    }
}

fn create_source_build_workspace(source_path: &Path) -> Result<PathBuf, String> {
    let workspace = prepare_timestamped_directory("ts4-source-build").map_err(|error| {
        format!(
            "failed to create source build workspace for {}: {error}",
            source_path.display()
        )
    })?;
    Ok(workspace)
}

fn render_source_wrapper_program(
    program: &SourceCompiledProgram,
    entry: &SourceCompiledFunction,
) -> String {
    let mut wrapper = String::new();
    wrapper.push_str("extern crate ts4;\n\n");
    wrapper.push_str("use std::ffi::c_void;\n\n");
    wrapper.push_str("unsafe extern \"C\" {\n");
    for function in &program.functions {
        let _ = writeln!(
            &mut wrapper,
            "    #[link_name = \"{}\"]\n    fn {}(thread_state: *mut c_void) -> u64;",
            function.compiled_symbol_name,
            source_wrapper_symbol_name(function.function_id)
        );
    }
    wrapper.push_str("}\n\n");
    wrapper.push_str(
        "#[unsafe(export_name = \"ts4.lir.materialize_environment\")]\n",
    );
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_materialize_environment(shape_id: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_materialize_environment(shape_id)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.load_location\")]\n");
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_load_location(base: u64, location_kind: u32, index: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_load_location(base, location_kind, index)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.store_location\")]\n");
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_store_location(base: u64, location_kind: u32, index: u32, value: u64) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_store_location(base, location_kind, index, value)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.write_barrier\")]\n");
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_write_barrier(base: u64, location_kind: u32, index: u32, value: u64, placement_code: u32, edge_kind_code: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_write_barrier(base, location_kind, index, value, placement_code, edge_kind_code)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.allocate\")]\n");
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_allocate(site: u32, family_code: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_allocate(site, family_code)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str(
        "#[unsafe(export_name = \"ts4.lir.initialize_async_activation\")]\n",
    );
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_initialize_async_activation(activation: u64, metadata_id: u32, environment: u64, result_promise: u64, realm: u64, receiver: u64, initial_resume_point: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_initialize_async_activation(activation, metadata_id, environment, result_promise, realm, receiver, initial_resume_point)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str(
        "#[unsafe(export_name = \"ts4.lir.initialize_generator_object\")]\n",
    );
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_initialize_generator_object(generator: u64, metadata_id: u32, environment: u64, realm: u64, receiver: u64, initial_resume_point: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_initialize_generator_object(generator, metadata_id, environment, realm, receiver, initial_resume_point)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.await\")]\n");
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_await(activation: u64, awaited: u64, resume_point: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_await(activation, awaited, resume_point)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.yield\")]\n");
    wrapper.push_str(
        "pub extern \"C\" fn ts4_source_lir_yield(generator: u64, value: u64, resume_point: u32) -> u64 {\n",
    );
    wrapper.push_str(
        "    ts4::runtime::compiler_intrinsics::lir_yield(generator, value, resume_point)\n",
    );
    wrapper.push_str("}\n\n");
    wrapper.push_str("#[unsafe(export_name = \"ts4.lir.throw\")]\n");
    wrapper.push_str("pub extern \"C\" fn ts4_source_lir_throw(value: u64) -> u64 {\n");
    wrapper.push_str("    ts4::runtime::compiler_intrinsics::lir_throw(value)\n");
    wrapper.push_str("}\n\n");
    for helper_id in source_runtime_helper_ids(program) {
        match helper_id {
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    kind: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_console_log(thread_state, helper_id, kind, value)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0 => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_console_log_0(thread_state, helper_id)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2 => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    kind0: u64,\n");
                wrapper.push_str("    value0: u64,\n");
                wrapper.push_str("    kind1: u64,\n");
                wrapper.push_str("    value1: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_console_log_2(thread_state, helper_id, kind0, value0, kind1, value1)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3 => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    kind0: u64,\n");
                wrapper.push_str("    value0: u64,\n");
                wrapper.push_str("    kind1: u64,\n");
                wrapper.push_str("    value1: u64,\n");
                wrapper.push_str("    kind2: u64,\n");
                wrapper.push_str("    value2: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_console_log_3(thread_state, helper_id, kind0, value0, kind1, value1, kind2, value2)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4 => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    kind0: u64,\n");
                wrapper.push_str("    value0: u64,\n");
                wrapper.push_str("    kind1: u64,\n");
                wrapper.push_str("    value1: u64,\n");
                wrapper.push_str("    kind2: u64,\n");
                wrapper.push_str("    value2: u64,\n");
                wrapper.push_str("    kind3: u64,\n");
                wrapper.push_str("    value3: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_console_log_4(thread_state, helper_id, kind0, value0, kind1, value1, kind2, value2, kind3, value3)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    descriptors: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_console_log_array(thread_state, helper_id, descriptors)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_NUMBER_ADD
            | SOURCE_RUNTIME_HELPER_NUMBER_SUB
            | SOURCE_RUNTIME_HELPER_NUMBER_MUL
            | SOURCE_RUNTIME_HELPER_NUMBER_DIV
            | SOURCE_RUNTIME_HELPER_NUMBER_REM
            | SOURCE_RUNTIME_HELPER_NUMBER_EQ
            | SOURCE_RUNTIME_HELPER_NUMBER_NE
            | SOURCE_RUNTIME_HELPER_NUMBER_LT
            | SOURCE_RUNTIME_HELPER_NUMBER_LE
            | SOURCE_RUNTIME_HELPER_NUMBER_GT
            | SOURCE_RUNTIME_HELPER_NUMBER_GE => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    lhs: u64,\n");
                wrapper.push_str("    rhs: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_number_binary(thread_state, helper_id, lhs, rhs)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STRING_EQUAL
            | SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL
            | SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL
            | SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL
            | SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL
            | SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL => {
                let target = match helper_id {
                    SOURCE_RUNTIME_HELPER_STRING_EQUAL => "source_string_equal",
                    SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL => "source_string_not_equal",
                    SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL => "source_dynamic_loose_equal",
                    SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL => {
                        "source_dynamic_loose_not_equal"
                    }
                    SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL => "source_dynamic_strict_equal",
                    SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL => {
                        "source_dynamic_strict_not_equal"
                    }
                    _ => unreachable!("unexpected equality helper id"),
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    lhs: u64,\n");
                wrapper.push_str("    rhs: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, lhs, rhs)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STRING_CONCAT => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    left_kind: u64,\n");
                wrapper.push_str("    left: u64,\n");
                wrapper.push_str("    right_kind: u64,\n");
                wrapper.push_str("    right: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_string_concat(thread_state, helper_id, left_kind, left, right_kind, right)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_DYNAMIC_ADD => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    left_kind: u64,\n");
                wrapper.push_str("    left: u64,\n");
                wrapper.push_str("    right_kind: u64,\n");
                wrapper.push_str("    right: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_dynamic_add(thread_state, helper_id, left_kind, left, right_kind, right)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_NUMERIC_LT
            | SOURCE_RUNTIME_HELPER_NUMERIC_LE
            | SOURCE_RUNTIME_HELPER_NUMERIC_GT
            | SOURCE_RUNTIME_HELPER_NUMERIC_GE => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    left_kind: u64,\n");
                wrapper.push_str("    left: u64,\n");
                wrapper.push_str("    right_kind: u64,\n");
                wrapper.push_str("    right: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_numeric_compare(thread_state, helper_id, left_kind, left, right_kind, right)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STRING_CHAR_AT
            | SOURCE_RUNTIME_HELPER_STRING_SLICE
            | SOURCE_RUNTIME_HELPER_STRING_SUBSTRING
            | SOURCE_RUNTIME_HELPER_STRING_INCLUDES
            | SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH
            | SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH
            | SOURCE_RUNTIME_HELPER_STRING_INDEX_OF
            | SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE
            | SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE
            | SOURCE_RUNTIME_HELPER_STRING_TRIM => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    arg0: u64,\n");
                wrapper.push_str("    arg1: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_string_method(thread_state, helper_id, receiver, arg0, arg1)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_ARRAY_POP
            | SOURCE_RUNTIME_HELPER_ARRAY_JOIN
            | SOURCE_RUNTIME_HELPER_ARRAY_SLICE
            | SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES
            | SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    arg0: u64,\n");
                wrapper.push_str("    arg1: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_array_method(thread_state, helper_id, receiver, arg0, arg1)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE
            | SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE => {
                let target = if helper_id == SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE {
                    "source_object_set_prototype"
                } else {
                    "source_reflect_set_prototype"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    prototype: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, receiver, prototype)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE
            | SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE => {
                let target = if helper_id == SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE {
                    "source_object_get_prototype"
                } else {
                    "source_reflect_get_prototype"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, receiver)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY
            | SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY => {
                let target = if helper_id == SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY {
                    "source_object_define_property"
                } else {
                    "source_reflect_define_property"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str("    descriptor: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, receiver, key, descriptor)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    descriptors: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_object_define_properties(thread_state, helper_id, receiver, descriptors)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR
            | SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR => {
                let target =
                    if helper_id == SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR {
                        "source_object_get_own_property_descriptor"
                    } else {
                        "source_reflect_get_own_property_descriptor"
                    };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, receiver, key)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_object_get_own_property_descriptors(thread_state, helper_id, receiver)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_REFLECT_GET => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    target: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_reflect_get(thread_state, helper_id, target, key, receiver)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_REFLECT_SET => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    target: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_reflect_set(thread_state, helper_id, target, key, value, receiver)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_REFLECT_HAS => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    target: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_reflect_has(thread_state, helper_id, target, key)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
            | SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
            | SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT => {
                let target = if matches!(
                    helper_id,
                    SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
                        | SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT
                        | SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT
                        | SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT
                ) {
                    "source_load_array_element"
                } else if helper_id == SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT {
                    "source_load_typed_array_element"
                } else if helper_id == SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY {
                    "source_load_named_property"
                } else if helper_id == SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY {
                    "source_delete_named_property"
                } else {
                    "source_delete_named_property_strict"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, receiver, key)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_ARRAY_PUSH
            | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH
            | SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH
            | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    value_kind: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_array_push(thread_state, helper_id, receiver, value_kind, value)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    policy_kind: u64,\n");
                wrapper.push_str("    policy_aux: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_set_array_policy(thread_state, helper_id, receiver, policy_kind, policy_aux)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CREATE_VTHREAD => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_create_vthread(thread_state, helper_id)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32
            | SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE
            | SOURCE_RUNTIME_HELPER_NUMBER_NEGATE
            | SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY => {
                let target = if helper_id == SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32 {
                    "source_number_from_i32"
                } else if helper_id == SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE {
                    "source_number_literal_value"
                } else if helper_id == SOURCE_RUNTIME_HELPER_NUMBER_NEGATE {
                    "source_number_negate"
                } else {
                    "source_number_is_truthy"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, value)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_ARRAY_LENGTH
            | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
            | SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
            | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
            | SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY
            | SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH
            | SOURCE_RUNTIME_HELPER_AWAIT_VALUE
            | SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE
            | SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL
            | SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS
            | SOURCE_RUNTIME_HELPER_PROMISE_ALL
            | SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER => {
                let target = if matches!(
                    helper_id,
                    SOURCE_RUNTIME_HELPER_ARRAY_LENGTH
                        | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
                        | SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
                        | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
                ) {
                    "source_array_length"
                } else if helper_id == SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY {
                    "source_is_source_array"
                } else if helper_id == SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH {
                    "source_typed_array_length"
                } else if helper_id == SOURCE_RUNTIME_HELPER_AWAIT_VALUE {
                    "source_await_value"
                } else if helper_id == SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE {
                    "source_string_literal_value"
                } else if helper_id == SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL {
                    "source_load_source_global"
                } else if helper_id == SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER {
                    "source_create_array_buffer"
                } else if helper_id == SOURCE_RUNTIME_HELPER_PROMISE_ALL {
                    "source_promise_all"
                } else {
                    "source_construct_class"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.{}.{}\")]",
                    if matches!(
                        helper_id,
                        SOURCE_RUNTIME_HELPER_ARRAY_LENGTH
                            | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
                            | SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
                            | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
                            | SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY
                            | SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH
                            | SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL
                    ) {
                        "direct"
                    } else {
                        "safepoint"
                    },
                    helper_id
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, value)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    activation: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_process_compiled_async(thread_state, helper_id, activation)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    activation: u64,\n");
                wrapper.push_str("    inner_function_id: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_register_compiled_async(thread_state, helper_id, activation, inner_function_id)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL
            | SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT => {
                let target = if helper_id == SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL {
                    "source_settle_compiled_async_fulfill"
                } else {
                    "source_settle_compiled_async_reject"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    activation: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, activation, value)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    activation: u64,\n");
                wrapper.push_str("    resume_kind: u64,\n");
                wrapper.push_str("    resume_point: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_invalid_compiled_async_resume(thread_state, helper_id, activation, resume_kind, resume_point)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    function_id: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_managed_function_value(thread_state, helper_id, function_id)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CREATE_CLASS => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    prototype_key: u64,\n");
                wrapper.push_str("    constructor_key: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_create_class(thread_state, helper_id, prototype_key, constructor_key)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    kind: u64,\n");
                wrapper.push_str("    arg0: u64,\n");
                wrapper.push_str("    arg1: u64,\n");
                wrapper.push_str("    arg2: u64,\n");
                wrapper.push_str("    present_mask: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_create_typed_array(thread_state, helper_id, kind, arg0, arg1, arg2, present_mask)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    buffer: u64,\n");
                wrapper.push_str("    byte_offset: u64,\n");
                wrapper.push_str("    byte_length: u64,\n");
                wrapper.push_str("    present_mask: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_create_data_view(thread_state, helper_id, buffer, byte_offset, byte_length, present_mask)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_DATA_VIEW_GET => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    kind: u64,\n");
                wrapper.push_str("    byte_offset: u64,\n");
                wrapper.push_str("    little_endian: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_data_view_get(thread_state, helper_id, receiver, kind, byte_offset, little_endian)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_DATA_VIEW_SET => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    kind: u64,\n");
                wrapper.push_str("    byte_offset: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str("    little_endian: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_data_view_set(thread_state, helper_id, receiver, kind, byte_offset, value, little_endian)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_DIRECT_EVAL => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    source: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::tooling::source_direct_eval_runtime_helper(thread_state, helper_id, source)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    args: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::tooling::source_function_constructor_runtime_helper(thread_state, helper_id, args)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT
            | SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str("    value_kind: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_store_array_element(thread_state, helper_id, receiver, key, value_kind, value)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY
            | SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT => {
                let target = if helper_id == SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY {
                    "source_store_named_property"
                } else {
                    "source_store_named_property_strict"
                };
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                let _ = writeln!(
                    &mut wrapper,
                    "    ts4::runtime::source_helpers::{target}(thread_state, helper_id, receiver, key, value)"
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    key: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_store_typed_array_element(thread_state, helper_id, receiver, key, value)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.direct.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    slot: u64,\n");
                wrapper.push_str("    value: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_store_source_global(thread_state, helper_id, slot, value)\n",
                );
                wrapper.push_str("}\n\n");
            }
            SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY => {
                let _ = writeln!(
                    &mut wrapper,
                    "#[unsafe(export_name = \"ts4.runtime_helper.adapter.safepoint.{helper_id}\")]"
                );
                let _ = writeln!(
                    &mut wrapper,
                    "pub extern \"C\" fn ts4_source_runtime_helper_direct_{helper_id}("
                );
                wrapper.push_str("    thread_state: *mut c_void,\n");
                wrapper.push_str("    helper_id: u32,\n");
                wrapper.push_str("    receiver: u64,\n");
                wrapper.push_str("    callee: u64,\n");
                wrapper.push_str("    args: u64,\n");
                wrapper.push_str(") -> u64 {\n");
                wrapper.push_str(
                    "    ts4::runtime::source_helpers::source_vthread_run_array(thread_state, helper_id, receiver, callee, args)\n",
                );
                wrapper.push_str("}\n\n");
            }
            _ => {}
        }
    }
    for argument_count in source_managed_indirect_adapters(program) {
        let signature = render_wrapper_value_arguments(argument_count);
        let names = render_wrapper_value_argument_names(argument_count);
        let _ = writeln!(
            &mut wrapper,
            "#[unsafe(export_name = \"ts4.js_call.adapter.managed.indirect.argc.{argument_count}\")]"
        );
        let _ = writeln!(
            &mut wrapper,
            "pub extern \"C\" fn ts4_source_managed_indirect_argc_{argument_count}("
        );
        let _ = writeln!(&mut wrapper, "    thread_state: *mut c_void,");
        let _ = writeln!(&mut wrapper, "    callee: u64{signature}");
        wrapper.push_str(") -> u64 {\n");
        let _ = writeln!(
            &mut wrapper,
            "    ts4::runtime::call_dispatch::invoke_indirect_call_{argument_count}(thread_state, callee{names})"
        );
        wrapper.push_str("}\n\n");
    }
    for (function_id, argument_count) in source_managed_direct_adapters(program) {
        let signature = render_wrapper_value_arguments(argument_count);
        let names = render_wrapper_value_argument_names(argument_count);
        let _ = writeln!(
            &mut wrapper,
            "#[unsafe(export_name = \"ts4.js_call.adapter.managed.direct.{function_id}.argc.{argument_count}\")]"
        );
        let _ = writeln!(
            &mut wrapper,
            "pub extern \"C\" fn ts4_source_managed_direct_{function_id}_argc_{argument_count}("
        );
        let _ = writeln!(&mut wrapper, "    thread_state: *mut c_void,");
        let _ = writeln!(&mut wrapper, "    target_id: u32{signature}");
        wrapper.push_str(") -> u64 {\n");
        let _ = writeln!(
            &mut wrapper,
            "    ts4::runtime::call_dispatch::invoke_managed_direct_{argument_count}(thread_state, target_id{names})"
        );
        wrapper.push_str("}\n\n");
    }
    wrapper.push_str("struct ResetBootstrapCallTargets;\n\n");
    wrapper.push_str("impl Drop for ResetBootstrapCallTargets {\n");
    wrapper.push_str("    fn drop(&mut self) {\n");
    wrapper.push_str("        ts4::runtime::source_helpers::reset_source_helper_state();\n");
    wrapper.push_str("        ts4::tooling::reset_source_dynamic_runtime_state();\n");
    wrapper.push_str("        ts4::runtime::call_dispatch::reset_bootstrap_call_targets();\n");
    wrapper.push_str("        ts4::runtime::compiler_intrinsics::reset_compiler_intrinsic_state();\n");
    wrapper.push_str("    }\n");
    wrapper.push_str("}\n\n");
    wrapper.push_str("fn main() {\n");
    wrapper.push_str("    let _ = ts4::compiler::host_target_display_triple();\n");
    wrapper.push_str("    let _reset = ResetBootstrapCallTargets;\n");
    wrapper.push_str("    ts4::runtime::source_helpers::reset_source_helper_state();\n");
    wrapper.push_str("    ts4::tooling::reset_source_dynamic_runtime_state();\n");
    wrapper.push_str("    ts4::runtime::call_dispatch::reset_bootstrap_call_targets();\n");
    wrapper.push_str("    ts4::runtime::compiler_intrinsics::reset_compiler_intrinsic_state();\n");
    let _ = writeln!(
        &mut wrapper,
        "    ts4::runtime::source_helpers::set_source_module_loader_entry_path(std::path::PathBuf::from({:?}));",
        program.source_path
    );
    for layout in &program.object_layouts {
        wrapper.push_str(
            "    ts4::runtime::compiler_intrinsics::register_compiler_intrinsic_object_layout(\n",
        );
        let _ = writeln!(&mut wrapper, "        {},", layout.allocation_site);
        let _ = writeln!(
            &mut wrapper,
            "        ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectLayout {{"
        );
        let _ = writeln!(
            &mut wrapper,
            "            family: {},",
            render_source_wrapper_object_family(layout.family)
        );
        let _ = writeln!(&mut wrapper, "            debug_name: {:?}.to_string(),", layout.debug_name);
        wrapper.push_str("            fields: vec![\n");
        for field in &layout.fields {
            let _ = writeln!(
                &mut wrapper,
                "                ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFieldLayout {{ field_id: {}, name: {:?}.to_string(), storage_kind: {} }},",
                field.field_id,
                field.name,
                render_source_wrapper_field_storage_kind(field.storage_kind)
            );
        }
        wrapper.push_str("            ],\n");
        wrapper.push_str("        },\n");
        let _ = writeln!(
            &mut wrapper,
            "    ).expect(\"failed to register compiler intrinsic layout for allocation site {}\");",
            layout.allocation_site
        );
    }
    for literal in &program.string_literals {
        let _ = writeln!(
            &mut wrapper,
            "    ts4::runtime::source_helpers::register_source_string_literal({}, {:?})\n        .expect(\"failed to register source string literal {}\");",
            literal.id, literal.value, literal.id
        );
    }
    for function in &program.functions {
        let _ = writeln!(
            &mut wrapper,
            "    ts4::runtime::call_dispatch::register_bootstrap_managed_function({}, {} as usize)\n        .expect(\"failed to register compiled source function {}\");",
            function.function_id,
            source_wrapper_symbol_name(function.function_id),
            function.name
        );
    }
    render_source_dynamic_runtime_support_registration(
        &mut wrapper,
        &program.dynamic_runtime_support,
    );
    for import in &program.imports {
        let binding = render_source_module_binding(&import.binding);
        let _ = writeln!(
            &mut wrapper,
            "    ts4::runtime::source_helpers::source_store_source_global(std::ptr::null_mut(), ts4::runtime::source_helpers::SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL, {}, ts4::runtime::source_helpers::source_module_binding_value({:?}, &{}).expect(\"failed to materialize imported binding {}\"));",
            import.slot,
            import.module_specifier,
            binding,
            import.local_name,
        );
    }
    wrapper.push_str(
        "    ts4::tooling::initialize_source_dynamic_runtime_bindings()\n        .expect(\"failed to initialize source dynamic runtime bindings\");\n",
    );
    wrapper.push_str(
        "    let mut thread = Box::new(ts4::runtime::gc::handle_scope::RuntimeThreadState::new_managed(\n",
    );
    wrapper.push_str("        \"ts4-source-main\",\n");
    wrapper.push_str("        0,\n");
    wrapper.push_str("        32,\n");
    wrapper.push_str("    ));\n");
    wrapper.push_str(
        "    thread\n        .install_generated_safepoint_context(\n            1,\n            std::sync::Arc::new(ts4::runtime::gc::write_barrier::WriteBarrierSet::default()),\n        )\n        .expect(\"failed to install source GC poll context\");\n",
    );
    wrapper.push_str(
        "    let thread_state = (&mut *thread as *mut ts4::runtime::gc::handle_scope::RuntimeThreadState).cast::<c_void>();\n",
    );
    let _ = writeln!(
        &mut wrapper,
        "    let mut raw = unsafe {{ {}(thread_state) }};",
        source_wrapper_symbol_name(entry.function_id)
    );
    if program.entry_is_async {
        wrapper.push_str(
            "    raw = ts4::runtime::source_helpers::source_await_value(std::ptr::null_mut(), ts4::runtime::source_helpers::SOURCE_RUNTIME_HELPER_AWAIT_VALUE, raw);\n",
        );
    }
    if program.entry_kind == Some(SourceEntryKind::MainFunction) {
        wrapper.push_str("    println!(\"{}\", i64::from_ne_bytes(raw.to_ne_bytes()));\n");
    }
    wrapper.push_str("}\n");
    wrapper
}

fn find_ts4_rust_library_artifact() -> Result<SourceRustLibraryArtifact, String> {
    let target_dir = manifest_dir().join("target");
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for candidate_dir in [
        target_dir.join("debug/deps"),
        target_dir.join("release/deps"),
    ] {
        let Ok(entries) = fs::read_dir(&candidate_dir) else {
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !file_name.starts_with("libts4-")
                || path.extension().and_then(|ext| ext.to_str()) != Some("rlib")
            {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(UNIX_EPOCH);
            if newest
                .as_ref()
                .is_none_or(|(current_modified, _)| modified >= *current_modified)
            {
                newest = Some((modified, path));
            }
        }
    }
    let Some((_, rlib_path)) = newest else {
        return Err(
            "source-file build could not find a compiled ts4 library artifact under target/debug/deps or target/release/deps; run `cargo build --bin ts4` first"
                .to_string(),
        );
    };
    let dependency_dir = rlib_path.parent().map(Path::to_path_buf).ok_or_else(|| {
        format!(
            "compiled ts4 library artifact {} does not have a parent directory",
            rlib_path.display()
        )
    })?;
    Ok(SourceRustLibraryArtifact {
        rlib_path,
        dependency_dir,
    })
}

fn compile_source_program(source_path: &Path) -> Result<SourceCompiledProgram, String> {
    let frontend = load_source_frontend_program(source_path)?;
    let target = host_compiler_target().ok_or_else(|| {
        format!(
            "source-file compilation is unavailable on host target {}",
            host_target_display_triple()
        )
    })?;
    let string_literal_pool = Rc::new(RefCell::new(FrontendStringLiteralPool::default()));
    preintern_source_builtin_import_export_names(&frontend.imports, &string_literal_pool);
    let source_import_namespace_modules = source_import_namespace_modules(&frontend.imports);
    let member_slots = synthesize_source_member_slots(
        frontend.parsed.root.as_ref(),
        &frontend.checked,
        &frontend.source,
        source_path,
    )?;

    let local_function_ids = frontend
        .functions
        .iter()
        .enumerate()
        .filter_map(|(index, function)| {
            function
                .symbol
                .map(|symbol| (symbol, SOURCE_FUNCTION_ID_BASE + index as u32))
        })
        .collect::<BTreeMap<_, _>>();
    let managed_function_values = frontend
        .functions
        .iter()
        .enumerate()
        .filter_map(|(index, function)| {
            (!matches!(function.kind, SourceFunctionKind::Function))
                .then_some((source_span_key(function.span), SOURCE_FUNCTION_ID_BASE + index as u32))
        })
        .collect::<BTreeMap<_, _>>();
    let managed_top_level_function_symbols = frontend
        .functions
        .iter()
        .enumerate()
        .filter_map(|(index, function)| {
            (function.top_level && matches!(function.kind, SourceFunctionKind::Function))
                .then_some(function.symbol.map(|symbol| {
                    (symbol, SOURCE_FUNCTION_ID_BASE + index as u32)
                }))
                .flatten()
        })
        .collect::<BTreeMap<_, _>>();
    let receiver_method_ids =
        source_receiver_method_function_ids(&frontend.functions);
    let script_entry_is_async =
        frontend.has_script_entry && source_root_has_top_level_await(frontend.parsed.root.as_ref());
    let script_entry = frontend.has_script_entry.then_some((
        SOURCE_FUNCTION_ID_BASE + frontend.functions.len() as u32,
        0usize,
        script_entry_is_async,
    ));
    let entry = script_entry
        .map(|(function_id, parameter_count, is_async)| {
            (function_id, parameter_count, SourceEntryKind::Script, is_async)
        })
        .or_else(|| {
            frontend
                .functions
                .iter()
                .find(|function| function.top_level && function.declared_name == "main")
                .and_then(|function| {
                    function.symbol.and_then(|symbol| {
                        local_function_ids.get(&symbol).copied().map(|function_id| {
                            (
                                function_id,
                                function.parameter_count,
                                SourceEntryKind::MainFunction,
                                function.is_async,
                            )
                        })
                    })
                })
        });

    let root_is_strict = source_root_is_strict(frontend.parsed.root.as_ref(), &frontend.source);
    let mut prepared = Vec::new();
    let mut next_internal_function_id = SOURCE_FUNCTION_ID_BASE
        + frontend.functions.len() as u32
        + u32::from(frontend.has_script_entry);
    for (index, function) in frontend.functions.iter().enumerate() {
        let logical_name = function.name.clone();
        let function_id = SOURCE_FUNCTION_ID_BASE + index as u32;
        let function_node = find_callable_declaration_by_span(
            frontend.parsed.root.as_ref(),
            function.span,
        )
        .ok_or_else(|| {
            format!(
                "failed to locate callable declaration `{}` at {} in {}",
                logical_name,
                format_source_location(source_path, &frontend.source, function.span),
                source_path.display()
            )
        })?;
        let lowered = lower_frontend_function_node_to_hir_with_string_pool_with_context_from_root(
            &frontend.source,
            frontend.parsed.root.as_ref(),
            &frontend.checked,
            &logical_name,
            function_node,
            &member_slots,
            string_literal_pool.clone(),
            source_function_is_strict(function_node, &frontend.source, root_is_strict),
            &managed_function_values,
            function.kind.receiver_type(),
            function.kind.has_receiver_parameter(),
            &frontend.source_global_slots,
            &source_import_namespace_modules,
            &managed_top_level_function_symbols,
        )
        .map_err(|error| {
            format!(
                "failed to lower {} in {}: {error}",
                logical_name,
                source_path.display()
            )
        })?;
        let inner_function_id = function.is_async.then(|| {
            let inner_function_id = next_internal_function_id;
            next_internal_function_id += 1;
            inner_function_id
        });
        prepared.extend(prepare_source_lowered_callable(
            &frontend.source,
            source_path,
            &frontend.checked,
            lowered,
            &logical_name,
            function_id,
            inner_function_id,
            function.parameter_count,
            function.kind.receiver_type(),
            function.kind.has_receiver_parameter(),
            &local_function_ids,
            &receiver_method_ids,
        )?);
    }

    if let Some((script_entry_function_id, _, script_is_async)) = script_entry {
        let logical_name = "__script_entry".to_string();
        let lowered = lower_frontend_script_to_hir_with_string_pool_with_source_globals(
            &frontend.source,
            &frontend.parsed,
            &frontend.checked,
            &logical_name,
            &member_slots,
            string_literal_pool.clone(),
            &managed_function_values,
            &frontend.source_global_slots,
            &source_import_namespace_modules,
            &managed_top_level_function_symbols,
        )
        .map_err(|error| {
            format!(
                "failed to lower top-level script in {}: {error}",
                source_path.display()
            )
        })?;
        let inner_function_id = script_is_async.then(|| {
            let inner_function_id = next_internal_function_id;
            next_internal_function_id += 1;
            inner_function_id
        });
        prepared.extend(prepare_source_lowered_callable(
            &frontend.source,
            source_path,
            &frontend.checked,
            lowered,
            &logical_name,
            script_entry_function_id,
            inner_function_id,
            0,
            None,
            false,
            &local_function_ids,
            &receiver_method_ids,
        )?);
    }

    let object_layouts = rebase_source_allocation_sites(&mut prepared)?;

    let string_literals = string_literal_pool
        .borrow()
        .entries()
        .into_iter()
        .map(|(id, value)| SourceStringLiteral { id, value })
        .collect::<Vec<_>>();
    let dynamic_runtime_support = build_source_dynamic_runtime_support(
        &frontend,
        source_path,
        &member_slots,
        &managed_top_level_function_symbols,
    )?;

    let backend = NativeAotBackend::new();
    let module_functions = prepared
        .iter()
        .map(|function| NativeModuleFunction {
            function: &function.lir,
            layout: Some(&function.initial_layout),
        })
        .collect::<Vec<_>>();
    let compiled_object = compile_lir_functions_to_native_object(&backend, &module_functions, target)
        .map_err(|error| {
            format!(
                "failed to compile {} through the native object pipeline: {error}",
                source_path.display()
            )
        })?;

    let mut functions = Vec::new();
    for function in prepared {
        let layout =
            derive_native_compiled_aot_function_layout(&function.lir, &function.seed, &compiled_object)
                .map_err(|error| {
                    format!(
                        "failed to derive final code layout for {} in {}: {error}",
                        function.name,
                        source_path.display()
                    )
                })?;
        functions.push(SourceCompiledFunction {
            name: function.name,
            compiled_symbol_name: function.compiled_symbol_name,
            function_id: function.function_id,
            lir: function.lir,
            layout,
        });
    }

    Ok(SourceCompiledProgram {
        source_path: source_path.to_path_buf(),
        target,
        compiled_object,
        functions,
        object_layouts,
        entry_function_id: entry.map(|(function_id, _, _, _)| function_id),
        entry_parameter_count: entry.map(|(_, parameter_count, _, _)| parameter_count),
        entry_kind: entry.map(|(_, _, kind, _)| kind),
        entry_is_async: entry.is_some_and(|(_, _, _, is_async)| is_async),
        imports: frontend.imports.clone(),
        string_literals,
        dynamic_runtime_support,
    })
}

fn prepare_source_lowered_callable(
    source: &SourceText,
    source_path: &Path,
    checked: &CheckedSource,
    lowered: super::compiler::frontend_lowering::LoweredFrontendFunction,
    logical_name: &str,
    function_id: u32,
    inner_function_id: Option<u32>,
    parameter_count: usize,
    _receiver_type: Option<SymbolId>,
    has_receiver_parameter: bool,
    local_function_ids: &BTreeMap<SymbolId, u32>,
    receiver_method_ids: &BTreeMap<(SymbolId, String), u32>,
) -> Result<Vec<SourcePreparedFunction>, String> {
    let object_layouts = source_object_layouts_from_lowered(&lowered.allocated_objects);
    let call_targets = lower_source_call_targets(
        source,
        source_path,
        checked,
        &lowered.call_sites,
        local_function_ids,
        receiver_method_ids,
    )?;
    let mir = lower_hir_to_mir(&lowered.hir).map_err(|error| {
        format!(
            "failed to lower HIR to MIR for {} in {}: {error}",
            logical_name,
            source_path.display()
        )
    })?;
    let optimized = optimize_mir_with_call_target_evidence(
        &mir,
        &lower_checked_call_target_evidence(checked, &call_targets),
    )
    .map_err(|error| {
        format!(
            "failed to optimize MIR for {} in {}: {error}",
            logical_name,
            source_path.display()
        )
    })?;

    if let Some(inner_function_id) = inner_function_id {
        let split = split_async_resume_function(
            &optimized.function,
            &source_async_split_config(
                function_id,
                inner_function_id,
                parameter_count,
                has_receiver_parameter,
                logical_name,
            ),
        )
        .map_err(|error| {
            format!(
                "failed to split async MIR for {} in {}: {error}",
                logical_name,
                source_path.display()
            )
        })?;
        let outer = optimize_mir(&split.outer).map_err(|error| {
            format!(
                "failed to optimize async outer MIR for {} in {}: {error}",
                logical_name,
                source_path.display()
            )
        })?;
        let inner = optimize_mir(&split.inner).map_err(|error| {
            format!(
                "failed to optimize async inner MIR for {} in {}: {error}",
                logical_name,
                source_path.display()
            )
        })?;
        Ok(vec![
            prepare_source_mir_function(
                source_path,
                logical_name,
                function_id,
                outer.function,
                Vec::new(),
            )?,
            prepare_source_mir_function(
                source_path,
                &source_async_inner_function_name(logical_name),
                inner_function_id,
                inner.function,
                object_layouts,
            )?,
        ])
    } else {
        Ok(vec![prepare_source_mir_function(
            source_path,
            logical_name,
            function_id,
            optimized.function,
            object_layouts,
        )?])
    }
}

fn prepare_source_mir_function(
    source_path: &Path,
    logical_name: &str,
    function_id: u32,
    mir: super::compiler::ir::MirFunction,
    object_layouts: Vec<SourceObjectLayout>,
) -> Result<SourcePreparedFunction, String> {
    let mut lir = lower_mir_to_lir(&mir).map_err(|error| {
        format!(
            "failed to lower MIR to LIR for {} in {}: {error}",
            logical_name,
            source_path.display()
        )
    })?;
    let compiled_symbol_name = source_function_symbol_name(function_id, logical_name);
    lir.name = compiled_symbol_name.clone();
    let seed = source_function_layout_seed(function_id, source_path, logical_name, &lir);
    let initial_layout = derive_aot_function_layout(&lir, &seed).map_err(|error| {
        format!(
            "failed to derive initial AOT layout for {} in {}: {error}",
            logical_name,
            source_path.display()
        )
    })?;
    Ok(SourcePreparedFunction {
        name: logical_name.to_string(),
        compiled_symbol_name,
        function_id,
        lir,
        seed,
        initial_layout,
        object_layouts,
    })
}

fn source_async_inner_function_name(logical_name: &str) -> String {
    format!("{logical_name}::async_inner")
}

fn source_async_split_config(
    function_id: u32,
    inner_function_id: u32,
    parameter_count: usize,
    has_receiver_parameter: bool,
    logical_name: &str,
) -> AsyncSplitConfig {
    let mut captured_arguments = Vec::new();
    let mut argument_index = 0usize;
    let mut field_index = 0u32;
    if has_receiver_parameter {
        captured_arguments.push(AsyncActivationCapture {
            argument_index,
            location: MemoryLocation::Field(FieldId::new(field_index)),
            edge_kind: HeapEdgeKind::TaggedValue,
            barrier: WriteBarrierPlan::Post,
        });
        argument_index += 1;
        field_index += 1;
    }
    for _ in 0..parameter_count {
        captured_arguments.push(AsyncActivationCapture {
            argument_index,
            location: MemoryLocation::Field(FieldId::new(field_index)),
            edge_kind: HeapEdgeKind::TaggedValue,
            barrier: WriteBarrierPlan::Post,
        });
        argument_index += 1;
        field_index += 1;
    }

    AsyncSplitConfig {
        outer_name: format!("{logical_name}::async_outer"),
        inner_name: source_async_inner_function_name(logical_name),
        inner_function_id,
        promise_site: AllocationSiteId::new(1),
        activation_site: AllocationSiteId::new(2),
        metadata: CallableMetadataId::new(function_id),
        realm_source: AsyncSplitValueSource::Undefined,
        receiver_source: if has_receiver_parameter {
            AsyncSplitValueSource::Argument(0)
        } else {
            AsyncSplitValueSource::Undefined
        },
        initial_resume_point: 0,
        captured_arguments,
        register_activation_helper: Some(RuntimeHelperId::new(
            SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
        )),
        process_post_call_helper: Some(RuntimeHelperId::new(
            SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
        )),
        settle_fulfill_helper: RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL),
        settle_reject_helper: RuntimeHelperId::new(SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT),
        invalid_resume_helper: RuntimeHelperId::new(
            SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME,
        ),
    }
}

fn source_object_layouts_from_lowered(
    allocated_objects: &[FrontendAllocatedObjectLayout],
) -> Vec<SourceObjectLayout> {
    allocated_objects
        .iter()
        .map(|layout| SourceObjectLayout {
            allocation_site: layout.allocation_site.raw(),
            family: source_object_layout_family(layout.family),
            debug_name: layout.debug_name.clone(),
            fields: layout
                .fields
                .iter()
                .map(|field| SourceObjectFieldLayout {
                    field_id: field.field_id,
                    name: field.name.clone(),
                    storage_kind: source_object_field_storage_kind(field.storage_kind),
                })
                .collect(),
        })
        .collect()
}

fn source_object_layout_family(family: AllocationFamily) -> CompilerIntrinsicObjectFamily {
    match family {
        AllocationFamily::Object => CompilerIntrinsicObjectFamily::Object,
        AllocationFamily::Array => CompilerIntrinsicObjectFamily::Array,
        AllocationFamily::Environment => CompilerIntrinsicObjectFamily::Environment,
        AllocationFamily::Callable => CompilerIntrinsicObjectFamily::Callable,
        AllocationFamily::GeneratorObject => CompilerIntrinsicObjectFamily::GeneratorObject,
        AllocationFamily::Promise => CompilerIntrinsicObjectFamily::Promise,
        AllocationFamily::AsyncActivation => CompilerIntrinsicObjectFamily::AsyncActivation,
    }
}

fn source_object_field_storage_kind(kind: FrontendObjectFieldStorageKind) -> FieldStorageKind {
    match kind {
        FrontendObjectFieldStorageKind::TaggedValue => FieldStorageKind::TaggedValue,
    }
}

fn rebase_source_allocation_sites(
    prepared: &mut [SourcePreparedFunction],
) -> Result<Vec<SourceObjectLayout>, String> {
    let mut next_global_site = 1u32;
    let mut object_layouts = Vec::new();

    for function in prepared {
        let mut remapped_sites = BTreeMap::new();
        for block in &mut function.lir.blocks {
            for instruction in &mut block.instructions {
                let LirInstruction::Allocate { site, .. } = instruction else {
                    continue;
                };
                let rebound = *remapped_sites.entry(site.raw()).or_insert_with(|| {
                    let allocated = next_global_site;
                    next_global_site = next_global_site
                        .checked_add(1)
                        .expect("source allocation-site ids should not overflow u32");
                    allocated
                });
                *site = super::compiler::AllocationSiteId::new(rebound);
            }
        }

        object_layouts.extend(function.object_layouts.iter().filter_map(|layout| {
            remapped_sites
                .get(&layout.allocation_site)
                .copied()
                .map(|allocation_site| SourceObjectLayout {
                    allocation_site,
                    family: layout.family,
                    debug_name: layout.debug_name.clone(),
                    fields: layout.fields.clone(),
                })
        }));
    }

    Ok(object_layouts)
}

fn compiler_intrinsic_object_layout_from_source(
    layout: &SourceObjectLayout,
) -> CompilerIntrinsicObjectLayout {
    CompilerIntrinsicObjectLayout {
        family: layout.family,
        debug_name: layout.debug_name.clone(),
        fields: layout
            .fields
            .iter()
            .map(|field| CompilerIntrinsicObjectFieldLayout {
                field_id: field.field_id,
                name: field.name.clone(),
                storage_kind: field.storage_kind,
            })
            .collect(),
    }
}

fn render_source_wrapper_object_family(family: CompilerIntrinsicObjectFamily) -> &'static str {
    match family {
        CompilerIntrinsicObjectFamily::Object => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Object"
        }
        CompilerIntrinsicObjectFamily::Array => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Array"
        }
        CompilerIntrinsicObjectFamily::Environment => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Environment"
        }
        CompilerIntrinsicObjectFamily::Callable => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Callable"
        }
        CompilerIntrinsicObjectFamily::GeneratorObject => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::GeneratorObject"
        }
        CompilerIntrinsicObjectFamily::Promise => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::Promise"
        }
        CompilerIntrinsicObjectFamily::AsyncActivation => {
            "ts4::runtime::compiler_intrinsics::CompilerIntrinsicObjectFamily::AsyncActivation"
        }
    }
}

fn render_source_wrapper_field_storage_kind(kind: FieldStorageKind) -> &'static str {
    match kind {
        FieldStorageKind::TaggedValue => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::TaggedValue"
        }
        FieldStorageKind::HeapObjectPointer => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::HeapObjectPointer"
        }
        FieldStorageKind::RawPointer => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::RawPointer"
        }
        FieldStorageKind::InlineU32 => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::InlineU32"
        }
        FieldStorageKind::InlineI32 => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::InlineI32"
        }
        FieldStorageKind::InlineU64 => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::InlineU64"
        }
        FieldStorageKind::InlineI64 => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::InlineI64"
        }
        FieldStorageKind::InlineF64 => {
            "ts4::runtime::gc::tracing_descriptor::FieldStorageKind::InlineF64"
        }
    }
}

fn render_source_wrapper_declaration_kind(kind: DeclarationKind) -> &'static str {
    match kind {
        DeclarationKind::Var => "ts4::frontend::DeclarationKind::Var",
        DeclarationKind::Let => "ts4::frontend::DeclarationKind::Let",
        DeclarationKind::Const => "ts4::frontend::DeclarationKind::Const",
        DeclarationKind::Function => "ts4::frontend::DeclarationKind::Function",
        DeclarationKind::Class => "ts4::frontend::DeclarationKind::Class",
        DeclarationKind::Parameter => "ts4::frontend::DeclarationKind::Parameter",
        DeclarationKind::CatchParameter => "ts4::frontend::DeclarationKind::CatchParameter",
        DeclarationKind::Import => "ts4::frontend::DeclarationKind::Import",
        DeclarationKind::ImportEquals => "ts4::frontend::DeclarationKind::ImportEquals",
        DeclarationKind::Namespace => "ts4::frontend::DeclarationKind::Namespace",
        DeclarationKind::Enum => "ts4::frontend::DeclarationKind::Enum",
        DeclarationKind::Interface => "ts4::frontend::DeclarationKind::Interface",
        DeclarationKind::TypeAlias => "ts4::frontend::DeclarationKind::TypeAlias",
    }
}

fn render_source_wrapper_receiver_method_proof_kind(
    kind: ReceiverMethodProofKind,
) -> &'static str {
    match kind {
        ReceiverMethodProofKind::ClassMethod => {
            "ts4::frontend::ReceiverMethodProofKind::ClassMethod"
        }
        ReceiverMethodProofKind::InterfaceMethod => {
            "ts4::frontend::ReceiverMethodProofKind::InterfaceMethod"
        }
        ReceiverMethodProofKind::InterfaceFunctionProperty => {
            "ts4::frontend::ReceiverMethodProofKind::InterfaceFunctionProperty"
        }
    }
}

fn render_source_wrapper_receiver_property_proof_kind(
    kind: ReceiverPropertyProofKind,
) -> &'static str {
    match kind {
        ReceiverPropertyProofKind::ClassDataProperty => {
            "ts4::frontend::ReceiverPropertyProofKind::ClassDataProperty"
        }
        ReceiverPropertyProofKind::InterfaceDataProperty => {
            "ts4::frontend::ReceiverPropertyProofKind::InterfaceDataProperty"
        }
    }
}

fn render_source_wrapper_slot_guard_kind(kind: ReceiverMethodSlotGuardKind) -> &'static str {
    match kind {
        ReceiverMethodSlotGuardKind::ClassMethodSlot => {
            "ts4::frontend::ReceiverMethodSlotGuardKind::ClassMethodSlot"
        }
        ReceiverMethodSlotGuardKind::InterfaceMethodSlot => {
            "ts4::frontend::ReceiverMethodSlotGuardKind::InterfaceMethodSlot"
        }
        ReceiverMethodSlotGuardKind::InterfaceCallablePropertySlot => {
            "ts4::frontend::ReceiverMethodSlotGuardKind::InterfaceCallablePropertySlot"
        }
        ReceiverMethodSlotGuardKind::ClassDataPropertySlot => {
            "ts4::frontend::ReceiverMethodSlotGuardKind::ClassDataPropertySlot"
        }
        ReceiverMethodSlotGuardKind::InterfaceDataPropertySlot => {
            "ts4::frontend::ReceiverMethodSlotGuardKind::InterfaceDataPropertySlot"
        }
    }
}

fn render_source_dynamic_runtime_support_registration(
    wrapper: &mut String,
    support: &SourceDynamicRuntimeSupport,
) {
    wrapper.push_str(
        "    ts4::tooling::register_source_dynamic_runtime_support(ts4::tooling::SourceDynamicRuntimeSupport {\n",
    );
    let _ = writeln!(
        wrapper,
        "        source_path: {:?}.to_string(),",
        support.source_path
    );
    wrapper.push_str("        ambient_declaration_texts: vec![\n");
    for text in &support.ambient_declaration_texts {
        let _ = writeln!(wrapper, "            {:?}.to_string(),", text);
    }
    wrapper.push_str("        ],\n");
    wrapper.push_str("        bindings: vec![\n");
    for binding in &support.bindings {
        let declared_type_text = binding
            .declared_type_text
            .as_ref()
            .map(|text| format!("Some({text:?}.to_string())"))
            .unwrap_or_else(|| "None".to_string());
        let managed_function_id = binding
            .managed_function_id
            .map(|function_id| format!("Some({function_id})"))
            .unwrap_or_else(|| "None".to_string());
        let _ = writeln!(
            wrapper,
            "            ts4::tooling::SourceDynamicRuntimeBinding {{ name: {:?}.to_string(), kind: {}, declared_type_text: {}, source_global_slot: {}, managed_function_id: {} }},",
            binding.name,
            render_source_wrapper_declaration_kind(binding.kind),
            declared_type_text,
            binding.source_global_slot,
            managed_function_id,
        );
    }
    wrapper.push_str("        ],\n");
    wrapper.push_str("        member_slots: vec![\n");
    for slot in &support.member_slots {
        let kind = match slot.kind {
            SourceDynamicRuntimeMemberSlotKind::Method(proof_kind) => format!(
                "ts4::tooling::SourceDynamicRuntimeMemberSlotKind::Method({})",
                render_source_wrapper_receiver_method_proof_kind(proof_kind)
            ),
            SourceDynamicRuntimeMemberSlotKind::Property(proof_kind) => format!(
                "ts4::tooling::SourceDynamicRuntimeMemberSlotKind::Property({})",
                render_source_wrapper_receiver_property_proof_kind(proof_kind)
            ),
        };
        let _ = writeln!(
            wrapper,
            "            ts4::tooling::SourceDynamicRuntimeMemberSlot {{ receiver_type_name: {:?}.to_string(), member_name: {:?}.to_string(), kind: {}, slot_guard: ts4::frontend::ReceiverMethodSlotGuard::new({}, {}) }},",
            slot.receiver_type_name,
            slot.member_name,
            kind,
            slot.slot_guard.slot_id,
            render_source_wrapper_slot_guard_kind(slot.slot_guard.kind),
        );
    }
    wrapper.push_str("        ],\n");
    wrapper.push_str("    })\n");
    wrapper.push_str(
        "    .expect(\"failed to register source dynamic runtime support\");\n",
    );
}

fn render_wrapper_value_arguments(argument_count: usize) -> String {
    let mut rendered = String::new();
    for index in 0..argument_count {
        let _ = write!(&mut rendered, ", arg{index}: u64");
    }
    rendered
}

fn render_wrapper_value_argument_names(argument_count: usize) -> String {
    let mut rendered = String::new();
    for index in 0..argument_count {
        let _ = write!(&mut rendered, ", arg{index}");
    }
    rendered
}

fn source_managed_direct_adapters(program: &SourceCompiledProgram) -> BTreeSet<(u32, usize)> {
    let mut adapters = BTreeSet::new();
    for function in &program.functions {
        for block in &function.lir.blocks {
            for instruction in &block.instructions {
                let LirInstruction::Call(call) = instruction else {
                    continue;
                };
                if call.abi == CallAbi::Managed {
                    if let CallTarget::ManagedFunction(function_id) = call.target {
                        adapters.insert((function_id, call.args.len()));
                    }
                }
            }
        }
    }
    adapters
}

fn source_managed_indirect_adapters(program: &SourceCompiledProgram) -> BTreeSet<usize> {
    let mut adapters = BTreeSet::new();
    for function in &program.functions {
        for block in &function.lir.blocks {
            for instruction in &block.instructions {
                let LirInstruction::Call(call) = instruction else {
                    continue;
                };
                if call.abi == CallAbi::Managed && matches!(call.target, CallTarget::Indirect(_)) {
                    adapters.insert(call.args.len());
                }
            }
        }
    }
    adapters
}

fn source_runtime_helper_ids(program: &SourceCompiledProgram) -> BTreeSet<u32> {
    let mut helpers = BTreeSet::new();
    for function in &program.functions {
        for block in &function.lir.blocks {
            for instruction in &block.instructions {
                let LirInstruction::Call(call) = instruction else {
                    continue;
                };
                if matches!(
                    call.abi,
                    CallAbi::RuntimeSafepoint | CallAbi::RuntimeNoSafepoint
                ) {
                    if let CallTarget::RuntimeHelper(helper_id) = call.target {
                        helpers.insert(helper_id.raw());
                    }
                }
            }
        }
    }
    helpers
}

fn ensure_supported_source_standalone_runtime_symbols(
    program: &SourceCompiledProgram,
) -> Result<(), String> {
    let unsupported = source_runtime_helper_ids(program)
        .into_iter()
        .filter(|helper_id| {
            !matches!(
                *helper_id,
                SOURCE_RUNTIME_HELPER_ARRAY_LENGTH
                    | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH
                    | SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH
                    | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH
                    | SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY
                    | SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH
                    | SOURCE_RUNTIME_HELPER_CONSOLE_LOG
                    | SOURCE_RUNTIME_HELPER_CONSOLE_LOG_0
                    | SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2
                    | SOURCE_RUNTIME_HELPER_CONSOLE_LOG_3
                    | SOURCE_RUNTIME_HELPER_CONSOLE_LOG_4
                    | SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY
                    | SOURCE_RUNTIME_HELPER_ARRAY_POP
                    | SOURCE_RUNTIME_HELPER_ARRAY_JOIN
                    | SOURCE_RUNTIME_HELPER_ARRAY_SLICE
                    | SOURCE_RUNTIME_HELPER_ARRAY_INCLUDES
                    | SOURCE_RUNTIME_HELPER_ARRAY_INDEX_OF
                    | SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY
                    | SOURCE_RUNTIME_HELPER_STRING_CONCAT
                    | SOURCE_RUNTIME_HELPER_DYNAMIC_ADD
                    | SOURCE_RUNTIME_HELPER_NUMBER_FROM_I32
                    | SOURCE_RUNTIME_HELPER_NUMBER_LITERAL_VALUE
                    | SOURCE_RUNTIME_HELPER_NUMBER_ADD
                    | SOURCE_RUNTIME_HELPER_NUMBER_SUB
                    | SOURCE_RUNTIME_HELPER_NUMBER_MUL
                    | SOURCE_RUNTIME_HELPER_NUMBER_DIV
                    | SOURCE_RUNTIME_HELPER_NUMBER_REM
                    | SOURCE_RUNTIME_HELPER_NUMBER_EQ
                    | SOURCE_RUNTIME_HELPER_NUMBER_NE
                    | SOURCE_RUNTIME_HELPER_NUMBER_LT
                    | SOURCE_RUNTIME_HELPER_NUMBER_LE
                    | SOURCE_RUNTIME_HELPER_NUMBER_GT
                    | SOURCE_RUNTIME_HELPER_NUMBER_GE
                    | SOURCE_RUNTIME_HELPER_NUMBER_NEGATE
                    | SOURCE_RUNTIME_HELPER_NUMBER_IS_TRUTHY
                    | SOURCE_RUNTIME_HELPER_NUMERIC_LT
                    | SOURCE_RUNTIME_HELPER_NUMERIC_LE
                    | SOURCE_RUNTIME_HELPER_NUMERIC_GT
                    | SOURCE_RUNTIME_HELPER_NUMERIC_GE
                    | SOURCE_RUNTIME_HELPER_STRING_CHAR_AT
                    | SOURCE_RUNTIME_HELPER_STRING_SLICE
                    | SOURCE_RUNTIME_HELPER_STRING_SUBSTRING
                    | SOURCE_RUNTIME_HELPER_STRING_INCLUDES
                    | SOURCE_RUNTIME_HELPER_STRING_STARTS_WITH
                    | SOURCE_RUNTIME_HELPER_STRING_ENDS_WITH
                    | SOURCE_RUNTIME_HELPER_STRING_INDEX_OF
                    | SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE
                    | SOURCE_RUNTIME_HELPER_STRING_TO_UPPER_CASE
                    | SOURCE_RUNTIME_HELPER_STRING_TRIM
                    | SOURCE_RUNTIME_HELPER_STRING_EQUAL
                    | SOURCE_RUNTIME_HELPER_STRING_NOT_EQUAL
                    | SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL
                    | SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_NOT_EQUAL
                    | SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL
                    | SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_NOT_EQUAL
                    | SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL
                    | SOURCE_RUNTIME_HELPER_OBJECT_SET_PROTOTYPE
                    | SOURCE_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE
                    | SOURCE_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE
                    | SOURCE_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE
                    | SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTY
                    | SOURCE_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY
                    | SOURCE_RUNTIME_HELPER_OBJECT_DEFINE_PROPERTIES
                    | SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR
                    | SOURCE_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR
                    | SOURCE_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS
                    | SOURCE_RUNTIME_HELPER_REFLECT_GET
                    | SOURCE_RUNTIME_HELPER_REFLECT_SET
                    | SOURCE_RUNTIME_HELPER_REFLECT_HAS
                    | SOURCE_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    | SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY
                    | SOURCE_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT
                    | SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
                    | SOURCE_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT
                    | SOURCE_RUNTIME_HELPER_STRING_LITERAL_VALUE
                    | SOURCE_RUNTIME_HELPER_CREATE_CLASS
                    | SOURCE_RUNTIME_HELPER_CONSTRUCT_CLASS
                    | SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER
                    | SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW
                    | SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY
                    | SOURCE_RUNTIME_HELPER_DATA_VIEW_GET
                    | SOURCE_RUNTIME_HELPER_DATA_VIEW_SET
                    | SOURCE_RUNTIME_HELPER_DIRECT_EVAL
                    | SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR
                    | SOURCE_RUNTIME_HELPER_CREATE_VTHREAD
                    | SOURCE_RUNTIME_HELPER_ARRAY_PUSH
                    | SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH
                    | SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH
                    | SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH
                    | SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY
                    | SOURCE_RUNTIME_HELPER_PROMISE_ALL
                    | SOURCE_RUNTIME_HELPER_AWAIT_VALUE
                    | SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC
                    | SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC
                    | SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL
                    | SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_REJECT
                    | SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_INVALID_RESUME
                    | SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT
                        | SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT
                        | SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT
                        | SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT
                    | SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL
                    | SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE
            )
        })
        .collect::<Vec<_>>();
    if unsupported.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "standalone source-file build for {} does not yet export wrapper shims for runtime helper ids {:?}",
            program.source_path.display(),
            unsupported
        ))
    }
}

fn run_compiled_source_program(program: &SourceCompiledProgram) -> Result<Option<i64>, String> {
    let entry_function = source_entry_function(program, "run")?;
    let entry_function_id = entry_function.function_id;

    reset_bootstrap_call_targets();
    reset_source_helper_state();
    reset_source_dynamic_runtime_state();
    reset_compiler_intrinsic_state();
    let result = (|| {
        register_source_runtime_support(program)?;
        let registry = AotImageRegistry::new();
        let image_functions = program
            .functions
            .iter()
            .map(|function| AotImageFunction {
                function: &function.lir,
                layout: &function.layout,
            })
            .collect::<Vec<_>>();
        let installed = install_aot_image(
            unique_source_image_id(),
            program.compiled_object.text_section().clone(),
            &image_functions,
            &registry,
        )
        .map_err(|error| {
            format!(
                "failed to install compiled source image for {}: {error}",
                program.source_path.display()
            )
        })?;
        for function in &program.functions {
            let entry = installed
                .function_entry(function.function_id)
                .ok_or_else(|| {
                    format!(
                        "compiled source image for {} is missing entrypoint {} ({})",
                        program.source_path.display(),
                        function.function_id,
                        function.name
                    )
                })?;
            register_bootstrap_managed_function(function.function_id, entry).map_err(|error| {
                format!(
                    "failed to register managed function {} ({}) for {}: {error}",
                    function.function_id,
                    function.name,
                    program.source_path.display()
                )
            })?;
        }
        initialize_source_import_bindings(program);
        initialize_source_dynamic_runtime_bindings()?;
        let entry_address = installed.function_entry(entry_function_id).ok_or_else(|| {
            format!(
                "compiled source image for {} is missing entrypoint {}",
                program.source_path.display(),
                entry_function_id
            )
        })?;
        let mut raw = with_source_runtime_thread("ts4-source-run", |thread_state| {
            invoke_source_entry(entry_address, thread_state)
        })?;
        if program.entry_is_async {
            raw = source_await_value(
                std::ptr::null_mut(),
                SOURCE_RUNTIME_HELPER_AWAIT_VALUE,
                raw,
            );
        }
        Ok(match program.entry_kind {
            Some(SourceEntryKind::MainFunction) => Some(i64::from_ne_bytes(raw.to_ne_bytes())),
            Some(SourceEntryKind::Script) => None,
            None => None,
        })
    })();
    reset_compiler_intrinsic_state();
    reset_source_dynamic_runtime_state();
    reset_source_helper_state();
    reset_bootstrap_call_targets();
    result
}

fn initialize_source_import_bindings(program: &SourceCompiledProgram) {
    for import in &program.imports {
        let binding_value = source_module_binding_value(&import.module_specifier, &import.binding)
        .unwrap_or_else(|error| {
            panic!(
                "failed to materialize imported binding {} from {}: {error}",
                import.local_name,
                import.module_specifier
            )
        });
        source_store_source_global(
            std::ptr::null_mut(),
            SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
            u64::from(import.slot),
            binding_value,
        );
    }
}

fn register_source_runtime_support(program: &SourceCompiledProgram) -> Result<(), String> {
    set_source_module_loader_entry_path(program.source_path.clone());
    register_source_dynamic_runtime_support(program.dynamic_runtime_support.clone())?;
    for layout in &program.object_layouts {
        register_compiler_intrinsic_object_layout(
            layout.allocation_site,
            compiler_intrinsic_object_layout_from_source(layout),
        )
        .map_err(|error| {
            format!(
                "failed to register compiler intrinsic object layout for allocation site {} in {}: {error}",
                layout.allocation_site,
                program.source_path.display()
            )
        })?;
    }
    for literal in &program.string_literals {
        register_source_string_literal(literal.id, literal.value.clone()).map_err(|error| {
            format!(
                "failed to register source string literal {} for {}: {error}",
                literal.id,
                program.source_path.display()
            )
        })?;
    }
    for helper_id in source_runtime_helper_ids(program) {
        let Some(entry) = source_runtime_helper_entry_address(helper_id) else {
            continue;
        };
        register_bootstrap_runtime_helper(helper_id, entry).map_err(|error| {
            format!(
                "failed to register source runtime helper {} for {}: {error}",
                helper_id,
                program.source_path.display()
            )
        })?;
    }
    Ok(())
}

fn with_source_runtime_thread<T>(
    thread_name: &str,
    f: impl FnOnce(*mut c_void) -> T,
) -> Result<T, String> {
    let mut thread = Box::new(RuntimeThreadState::new_managed(
        thread_name,
        0,
        SOURCE_RUNTIME_INITIAL_HANDLE_CAPACITY,
    ));
    thread
        .install_generated_safepoint_context(
            SOURCE_RUNTIME_MUTATOR_ID,
            Arc::new(WriteBarrierSet::default()),
        )
        .map_err(|error| format!("failed to install source runtime GC context: {error}"))?;
    let thread_state = (&mut *thread as *mut RuntimeThreadState).cast::<c_void>();
    Ok(f(thread_state))
}

fn invoke_source_entry(entry_address: usize, thread_state: *mut c_void) -> u64 {
    let entry: unsafe extern "C" fn(*mut core::ffi::c_void) -> u64 =
        unsafe { std::mem::transmute(entry_address) };
    unsafe { entry(thread_state) }
}

fn collect_source_global_slots(bound: &BoundSource) -> BTreeMap<SymbolId, u32> {
    let mut slots = BTreeMap::new();
    let mut next_slot = 0u32;
    let root = bound.root_scope;
    for symbol in &bound.scope(root).symbols {
        let symbol = *symbol;
        let name = bound.symbol(symbol).name.as_str();
        let is_builtin_runtime_global = matches!(name, "require" | "process");
        let has_runtime_source_binding = bound.symbol(symbol).declarations.iter().any(|declaration| {
            let declaration = bound.declaration(*declaration);
            declaration.scope == root
                && !declaration.type_only
                && (declaration.name_span.start() != declaration.name_span.end()
                    || is_builtin_runtime_global)
                && matches!(
                    declaration.kind,
                    DeclarationKind::Var
                        | DeclarationKind::Let
                        | DeclarationKind::Const
                        | DeclarationKind::Class
                        | DeclarationKind::Import
                    | DeclarationKind::ImportEquals
                )
        });
        if !has_runtime_source_binding {
            continue;
        }
        slots.insert(symbol, next_slot);
        next_slot = next_slot
            .checked_add(1)
            .expect("source global slot ids should not overflow u32");
    }
    slots
}

fn collect_source_import_bindings(
    bound: &BoundSource,
    source_global_slots: &BTreeMap<SymbolId, u32>,
    source_path: &Path,
) -> Result<Vec<SourceImportBinding>, String> {
    let mut imports = Vec::new();
    for entry in &bound.imports {
        if entry.scope != bound.root_scope || entry.type_only {
            continue;
        }
        let module_specifier = entry.module_specifier.as_deref().ok_or_else(|| {
            format!(
                "source-file CLI import `{}` in {} is missing a module specifier",
                bound.symbol(entry.local_symbol).name,
                source_path.display()
            )
        })?;
        let binding = match entry.kind {
            ImportEntryKind::Default => SourceModuleBinding::Default,
            ImportEntryKind::Namespace => SourceModuleBinding::Namespace,
            ImportEntryKind::Equals if entry.target.as_deref() == Some("require") => {
                SourceModuleBinding::Namespace
            }
            ImportEntryKind::Named => {
                let imported_name = entry.imported_name.as_deref().ok_or_else(|| {
                    format!(
                        "source-file CLI import `{}` in {} is missing an imported binding name",
                        bound.symbol(entry.local_symbol).name,
                        source_path.display()
                    )
                })?;
                if let Some(descriptor) = node_builtin_module_descriptor(module_specifier)
                    && node_builtin_module_named_export(module_specifier, imported_name).is_none()
                {
                    let supported_exports = descriptor
                        .exports
                        .iter()
                        .map(|export| export.export_name.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(format!(
                        "source-file CLI builtin module {} does not export `{}`; supported exports are {} in {}",
                        descriptor.canonical_specifier,
                        imported_name,
                        supported_exports,
                        source_path.display()
                    ));
                }
                SourceModuleBinding::Named(imported_name.to_string())
            }
            _ => {
                return Err(format!(
                    "source-file CLI currently supports Node module imports via default, namespace, named, and `import = require(...)` forms; unsupported import `{}` from {:?} in {}",
                    bound.symbol(entry.local_symbol).name,
                    entry.module_specifier,
                    source_path.display()
                ))
            }
        };
        let slot = source_global_slots
            .get(&entry.local_symbol)
            .copied()
            .ok_or_else(|| {
                format!(
                    "source-file CLI import `{}` in {} does not have a runtime source-global slot",
                    bound.symbol(entry.local_symbol).name,
                    source_path.display()
                )
            })?;
        imports.push(SourceImportBinding {
            local_name: bound.symbol(entry.local_symbol).name.clone(),
            local_symbol: entry.local_symbol,
            slot,
            module_specifier: module_specifier.to_string(),
            binding,
        });
    }
    imports.sort_by_key(|binding| binding.slot);
    Ok(imports)
}

fn source_import_namespace_modules(
    imports: &[SourceImportBinding],
) -> BTreeMap<SymbolId, String> {
    imports
        .iter()
        .filter_map(|import| match import.binding {
            SourceModuleBinding::Default | SourceModuleBinding::Namespace => {
                Some((import.local_symbol, import.module_specifier.clone()))
            }
            SourceModuleBinding::Named(_) => None,
        })
        .collect()
}

fn build_source_dynamic_runtime_support(
    frontend: &SourceFrontendProgram,
    source_path: &Path,
    member_slots: &[FrontendMemberSlotBinding],
    managed_top_level_function_symbols: &BTreeMap<SymbolId, u32>,
) -> Result<SourceDynamicRuntimeSupport, String> {
    let mut bindings = Vec::new();
    let mut next_synthetic_slot = frontend
        .source_global_slots
        .values()
        .copied()
        .max()
        .map_or(0, |slot| slot + 1);
    let root = frontend.bound.root_scope;
    for symbol in &frontend.bound.scope(root).symbols {
        let symbol = *symbol;
        let name = frontend.bound.symbol(symbol).name.clone();
        if let Some(slot) = frontend.source_global_slots.get(&symbol).copied() {
            let kind = source_runtime_binding_kind(&frontend.bound, symbol).ok_or_else(|| {
                format!(
                    "failed to determine source runtime binding kind for `{}` in {}",
                    name,
                    source_path.display()
                )
            })?;
            bindings.push(SourceDynamicRuntimeBinding {
                name,
                kind,
                declared_type_text: source_runtime_binding_declared_type_text(
                    &frontend.checked,
                    symbol,
                ),
                source_global_slot: slot,
                managed_function_id: None,
            });
            continue;
        }
        if let Some(function_id) = managed_top_level_function_symbols.get(&symbol).copied() {
            bindings.push(SourceDynamicRuntimeBinding {
                name,
                kind: DeclarationKind::Function,
                declared_type_text: source_runtime_binding_declared_type_text(
                    &frontend.checked,
                    symbol,
                ),
                source_global_slot: next_synthetic_slot,
                managed_function_id: Some(function_id),
            });
            next_synthetic_slot = next_synthetic_slot
                .checked_add(1)
                .expect("source dynamic runtime slots should not overflow");
        }
    }

    let member_slots = member_slots
        .iter()
        .map(|slot| {
            let receiver_type_name = frontend
                .checked
                .symbol_name(slot.receiver_type)
                .ok_or_else(|| {
                    format!(
                        "failed to resolve receiver type name for source member slot `{}` in {}",
                        slot.member_name,
                        source_path.display()
                    )
                })?
                .to_string();
            Ok(SourceDynamicRuntimeMemberSlot {
                receiver_type_name,
                member_name: slot.member_name.clone(),
                kind: match slot.kind {
                    FrontendMemberSlotBindingKind::Method(proof_kind) => {
                        SourceDynamicRuntimeMemberSlotKind::Method(proof_kind)
                    }
                    FrontendMemberSlotBindingKind::Property(proof_kind) => {
                        SourceDynamicRuntimeMemberSlotKind::Property(proof_kind)
                    }
                },
                slot_guard: slot.slot_guard,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(SourceDynamicRuntimeSupport {
        source_path: source_path.display().to_string(),
        ambient_declaration_texts: collect_source_dynamic_ambient_declaration_texts(
            frontend.parsed.root.as_ref(),
            &frontend.source,
            source_path,
        )?,
        bindings,
        member_slots,
    })
}

fn source_runtime_binding_kind(bound: &BoundSource, symbol: SymbolId) -> Option<DeclarationKind> {
    let root = bound.root_scope;
    let symbol_name = bound.symbol(symbol).name.as_str();
    let kind = bound.symbol(symbol).declarations.iter().find_map(|declaration_id| {
        let declaration = bound.declaration(*declaration_id);
        (declaration.scope == root
            && !declaration.type_only
            && declaration.name_span.start() != declaration.name_span.end())
            .then_some(declaration.kind)
    });
    kind.or_else(|| match symbol_name {
        "require" | "process" => Some(DeclarationKind::Const),
        _ => None,
    })
}

fn source_runtime_binding_declared_type_text(
    checked: &CheckedSource,
    symbol: SymbolId,
) -> Option<String> {
    checked
        .receiver_type(symbol)
        .and_then(|receiver_type| checked.symbol_name(receiver_type))
        .map(str::to_string)
}

fn collect_source_dynamic_ambient_declaration_texts(
    root: &GreenNode,
    source: &SourceText,
    source_path: &Path,
) -> Result<Vec<String>, String> {
    let mut declarations = Vec::new();
    for child in direct_child_nodes(root) {
        if child.kind() != SyntaxNodeKind::ClassDeclaration {
            continue;
        }
        declarations.push(render_source_dynamic_class_ambient(
            child,
            source,
            source_path,
        )?);
    }
    Ok(declarations)
}

fn render_source_dynamic_class_ambient(
    node: &GreenNode,
    source: &SourceText,
    source_path: &Path,
) -> Result<String, String> {
    let binding = source_class_declaration_binding(node).ok_or_else(|| {
        format!(
            "{}: source dynamic ambient class declaration is missing a name",
            format_source_location(source_path, source, node.span())
        )
    })?;
    let class_name = first_direct_significant_token(binding)
        .and_then(|token| token.text(source))
        .ok_or_else(|| {
            format!(
                "{}: source dynamic ambient class declaration name is missing text",
                format_source_location(source_path, source, binding.span())
            )
        })?;
    let body = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ClassBody)
        .ok_or_else(|| {
            format!(
                "{}: source dynamic ambient class `{}` is missing a body",
                format_source_location(source_path, source, node.span()),
                class_name
            )
        })?;

    let mut ambient = format!("declare class {class_name} {{\n");
    for member in direct_child_nodes(body) {
        match member.kind() {
            SyntaxNodeKind::PropertyDeclaration => {
                if source_class_member_is_static(member)
                    || source_property_declaration_has_initializer(member)
                {
                    continue;
                }
                let Some(member_name) = source_class_member_name(source, member) else {
                    continue;
                };
                let _ = writeln!(&mut ambient, "  {member_name}: any;");
            }
            SyntaxNodeKind::MethodDeclaration => {
                if source_class_member_is_static(member) {
                    continue;
                }
                let Some(member_name) = source_class_member_name(source, member) else {
                    continue;
                };
                let _ = writeln!(&mut ambient, "  {member_name}(...args: any[]): any;");
            }
            _ => {}
        }
    }
    ambient.push('}');
    Ok(ambient)
}

fn load_source_frontend_program(source_path: &Path) -> Result<SourceFrontendProgram, String> {
    let source_text = fs::read_to_string(source_path).map_err(|error| {
        format!(
            "failed to read source file {}: {error}",
            source_path.display()
        )
    })?;
    let source = SourceText::new(FileId::new(1), source_text);
    let parsed = parse_source_for_source_path(source_path, &source)?;
    if parsed.has_errors() {
        return Err(format_parse_diagnostics(source_path, &source, &parsed));
    }

    let ambient = load_source_ambient_declarations(source_path)?;
    let bound = if let Some(ambient) = ambient.as_ref() {
        ambient.bind_source(&source, &parsed)
    } else {
        bind_parsed_source(&source, &parsed)
    };
    if !bound.diagnostics.is_empty() {
        return Err(format_bind_diagnostics(source_path, &source, &bound));
    }

    let checked = if let Some(ambient) = ambient.as_ref() {
        ambient.check_source(&source, &parsed, &bound)
    } else {
        check_parsed_source(&source, &parsed, &bound)
    };
    if !checked.diagnostics.is_empty() {
        return Err(format_check_diagnostics(source_path, &source, &checked));
    }

    let functions = collect_source_functions(parsed.root.as_ref(), &checked, &source, source_path)?;
    let has_script_entry = source_has_top_level_script_entry(parsed.root.as_ref());
    if functions.is_empty() && !has_script_entry {
        return Err(format!(
            "source-file compilation requires top-level executable statements or at least one top-level `function` declaration in {}",
            source_path.display()
        ));
    }
    let source_global_slots = collect_source_global_slots(&bound);
    let imports = collect_source_import_bindings(&bound, &source_global_slots, source_path)?;
    Ok(SourceFrontendProgram {
        source,
        parsed,
        bound,
        checked,
        functions,
        has_script_entry,
        imports,
        source_global_slots,
    })
}

fn parse_source_for_source_path(
    source_path: &Path,
    source: &SourceText,
) -> Result<ParsedSource, String> {
    let parse_options = parse_options_for_source_path(source_path);
    let parsed = parse_source(source, parse_options).map_err(|error| {
        format!(
            "failed to configure parser for {}: {error:?}",
            source_path.display()
        )
    })?;
    if !source_parse_should_retry_as_module(source_path, parse_options, &parsed) {
        return Ok(parsed);
    }

    let module_options = ParseOptions::new(
        ParseGoal::Module,
        parse_options.language,
        parse_options.jsx,
        parse_options.decorators,
        parse_options.future_syntax,
    );
    parse_source(source, module_options).map_err(|error| {
        format!(
            "failed to configure module parser for {}: {error:?}",
            source_path.display()
        )
    })
}

fn source_parse_should_retry_as_module(
    source_path: &Path,
    parse_options: ParseOptions,
    parsed: &ParsedSource,
) -> bool {
    if parse_options.goal != ParseGoal::Script {
        return false;
    }
    if !matches!(parse_options.language, LanguageMode::JavaScript | LanguageMode::TypeScript) {
        return false;
    }
    if matches!(
        source_path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default(),
        "cts" | "cjs"
    ) {
        return false;
    }
    parsed.parse_diagnostics.iter().any(|diagnostic| {
        diagnostic
            .message
            .contains("require the Module parse goal")
    })
}

fn load_source_ambient_declarations(
    source_path: &Path,
) -> Result<Option<PreparedAmbientDeclarations>, String> {
    let Some(config_path) = find_nearest_tsconfig_path(source_path) else {
        return Ok(None);
    };
    let prepared =
        load_prepared_ambient_declarations_for_tsconfig(&config_path).map_err(|error| {
            format!(
                "failed to load ambient declarations from nearest tsconfig {} for {}: {}",
                config_path.display(),
                source_path.display(),
                error
            )
        })?;
    if prepared.is_empty() {
        Ok(None)
    } else {
        Ok(Some(prepared))
    }
}

fn find_nearest_tsconfig_path(source_path: &Path) -> Option<PathBuf> {
    let mut current = source_path.parent()?;
    loop {
        let candidate = current.join("tsconfig.json");
        if candidate.is_file() {
            return Some(candidate);
        }
        current = current.parent()?;
    }
}

fn lower_source_call_targets(
    source: &SourceText,
    source_path: &Path,
    checked: &CheckedSource,
    call_sites: &[super::compiler::FrontendCallSiteLowering],
    function_ids: &BTreeMap<SymbolId, u32>,
    receiver_method_ids: &BTreeMap<(SymbolId, String), u32>,
) -> Result<Vec<CheckedCallTargetLowering>, String> {
    let mut lowerings = Vec::with_capacity(call_sites.len());
    for call_site in call_sites {
        let evidence = checked.call_target_evidence_for_span(call_site.span()).next();
        match evidence.map(|evidence| &evidence.kind) {
            Some(CheckedCallTargetEvidenceKind::ExactLocalSymbol { symbol }) => {
                let function_id = function_ids.get(symbol).copied().ok_or_else(|| {
                    format!(
                        "{}: source-file CLI can only lower exact local calls to same-file function declarations compiled in this source program",
                        format_source_location(source_path, source, call_site.span())
                    )
                })?;
                lowerings
                    .push(call_site.with_target(KnownCallTarget::ManagedFunction(function_id)));
            }
            Some(CheckedCallTargetEvidenceKind::ReceiverMethod {
                receiver_type,
                member_name,
                proof_kind,
                ..
            }) => {
                if *proof_kind != ReceiverMethodProofKind::ClassMethod {
                    return Err(format!(
                        "{}: source-file CLI can only lower class receiver methods in the current source pipeline",
                        format_source_location(source_path, source, call_site.span())
                    ));
                }
                let function_id = receiver_method_ids
                    .get(&(*receiver_type, member_name.clone()))
                    .copied()
                    .ok_or_else(|| {
                        format!(
                            "{}: source-file CLI could not resolve receiver method {} on class symbol {:?} to a compiled same-file method",
                            format_source_location(source_path, source, call_site.span()),
                            member_name,
                            receiver_type
                        )
                    })?;
                lowerings.push(call_site.with_target(KnownCallTarget::ManagedFunction(function_id)));
            }
            None => match call_site {
                super::compiler::FrontendCallSiteLowering::GuardedReceiverMethod {
                    receiver_type,
                    member_name,
                    ..
                } => {
                    let function_id = receiver_method_ids
                        .get(&(*receiver_type, member_name.clone()))
                        .copied()
                        .ok_or_else(|| {
                            format!(
                                "{}: source-file CLI could not resolve receiver method {} on class symbol {:?} to a compiled same-file method",
                                format_source_location(source_path, source, call_site.span()),
                                member_name,
                                receiver_type
                            )
                        })?;
                    lowerings
                        .push(call_site.with_target(KnownCallTarget::ManagedFunction(function_id)));
                }
                super::compiler::FrontendCallSiteLowering::ExactLocal { .. } => {
                    return Err(format!(
                        "{}: missing checked call-target evidence for lowered call",
                        format_source_location(source_path, source, call_site.span())
                    ));
                }
            },
        }
    }
    Ok(lowerings)
}

fn source_receiver_method_function_ids(
    functions: &[SourceFunctionSpec],
) -> BTreeMap<(SymbolId, String), u32> {
    let mut methods = BTreeMap::new();
    for (index, function) in functions.iter().enumerate() {
        let SourceFunctionKind::InstanceMethod {
            receiver_type,
            member_name,
        } = &function.kind
        else {
            continue;
        };
        let function_id = SOURCE_FUNCTION_ID_BASE + index as u32;
        methods.insert((*receiver_type, member_name.clone()), function_id);
    }
    methods
}

fn collect_source_functions(
    root: &GreenNode,
    checked: &CheckedSource,
    source: &SourceText,
    source_path: &Path,
) -> Result<Vec<SourceFunctionSpec>, String> {
    let mut functions = Vec::new();
    for child in direct_child_nodes(root) {
        collect_source_functions_from_node(
            child,
            checked,
            source,
            source_path,
            &mut Vec::new(),
            true,
            None,
            &mut functions,
        )?;
    }
    Ok(functions)
}

fn collect_source_functions_from_node(
    node: &GreenNode,
    checked: &CheckedSource,
    source: &SourceText,
    source_path: &Path,
    ancestry: &mut Vec<String>,
    direct_child_of_root: bool,
    class_context: Option<&SourceClassContext>,
    functions: &mut Vec<SourceFunctionSpec>,
) -> Result<(), String> {
    if node.kind() == SyntaxNodeKind::ClassDeclaration {
        let binding = source_class_declaration_binding(node).ok_or_else(|| {
            format!(
                "{}: class declaration is missing a name",
                format_source_location(source_path, source, node.span())
            )
        })?;
        let declared_name = first_direct_significant_token(binding)
            .and_then(|token| token.text(source))
            .map(str::to_string)
            .ok_or_else(|| {
                format!(
                    "{}: class declaration name could not be read",
                    format_source_location(source_path, source, binding.span())
                )
            })?;
        let binding_span = first_direct_significant_token(binding)
            .map(|token| token.span)
            .unwrap_or_else(|| binding.span());
        let symbol = checked.binding_symbol_for_span(binding_span).ok_or_else(|| {
            format!(
                "{}: checker did not expose a declaration symbol for class `{}`",
                format_source_location(source_path, source, binding_span),
                declared_name
            )
        })?;
        let class_context = SourceClassContext { symbol };
        ancestry.push(declared_name);
        for child in direct_child_nodes(node) {
            collect_source_functions_from_node(
                child,
                checked,
                source,
                source_path,
                ancestry,
                false,
                Some(&class_context),
                functions,
            )?;
        }
        ancestry.pop();
        return Ok(());
    }

    if node.kind() == SyntaxNodeKind::FunctionDeclaration {
        let binding = function_declaration_binding(node).ok_or_else(|| {
            format!(
                "{}: function declaration is missing a name",
                format_source_location(source_path, source, node.span())
            )
        })?;
        let declared_name = function_declaration_name(node, source).ok_or_else(|| {
            format!(
                "{}: function declaration name could not be read",
                format_source_location(source_path, source, binding.span())
            )
        })?;
        let parameter_count = function_declaration_parameter_count(node);
        let binding_span = first_direct_significant_token(binding)
            .map(|token| token.span)
            .unwrap_or_else(|| binding.span());
        let symbol = checked
            .binding_symbol_for_span(binding_span)
            .ok_or_else(|| {
                format!(
                    "{}: checker did not expose a declaration symbol for function `{}`",
                    format_source_location(source_path, source, binding_span),
                    declared_name
                )
            })?;
        functions.push(SourceFunctionSpec {
            name: source_function_logical_name(ancestry, &declared_name),
            declared_name: declared_name.clone(),
            symbol: Some(symbol),
            kind: SourceFunctionKind::Function,
            is_async: source_function_is_async(node),
            parameter_count,
            span: node.span(),
            top_level: direct_child_of_root,
        });

        ancestry.push(declared_name);
        for child in direct_child_nodes(node) {
            collect_source_functions_from_node(
                child,
                checked,
                source,
                source_path,
                ancestry,
                false,
                class_context,
                functions,
            )?;
        }
        ancestry.pop();
        return Ok(());
    }

    if node.kind() == SyntaxNodeKind::MethodDeclaration {
        let declared_name = source_class_member_name(source, node).ok_or_else(|| {
            format!(
                "{}: method declaration name could not be read",
                format_source_location(source_path, source, node.span())
            )
        })?;
        let parameter_count = function_declaration_parameter_count(node);
        let kind = if let Some(class_context) = class_context {
            if source_class_member_is_static(node) {
                SourceFunctionKind::StaticMethod {
                    owner_type: class_context.symbol,
                    member_name: declared_name.clone(),
                }
            } else {
                SourceFunctionKind::InstanceMethod {
                    receiver_type: class_context.symbol,
                    member_name: declared_name.clone(),
                }
            }
        } else {
            SourceFunctionKind::ObjectMethod
        };
        functions.push(SourceFunctionSpec {
            name: source_function_logical_name(ancestry, &declared_name),
            declared_name: declared_name.clone(),
            symbol: None,
            kind,
            is_async: source_function_is_async(node),
            parameter_count,
            span: node.span(),
            top_level: false,
        });

        ancestry.push(declared_name);
        for child in direct_child_nodes(node) {
            collect_source_functions_from_node(
                child,
                checked,
                source,
                source_path,
                ancestry,
                false,
                class_context,
                functions,
            )?;
        }
        ancestry.pop();
        return Ok(());
    }

    for child in direct_child_nodes(node) {
        collect_source_functions_from_node(
            child,
            checked,
            source,
            source_path,
            ancestry,
            false,
            class_context,
            functions,
        )?;
    }
    Ok(())
}

fn synthesize_source_member_slots(
    root: &GreenNode,
    checked: &CheckedSource,
    source: &SourceText,
    source_path: &Path,
) -> Result<Vec<FrontendMemberSlotBinding>, String> {
    let mut member_slots = Vec::new();
    collect_source_member_slots_from_node(
        root,
        checked,
        source,
        source_path,
        &mut member_slots,
    )?;
    Ok(member_slots)
}

fn collect_source_member_slots_from_node(
    node: &GreenNode,
    checked: &CheckedSource,
    source: &SourceText,
    source_path: &Path,
    member_slots: &mut Vec<FrontendMemberSlotBinding>,
) -> Result<(), String> {
    if node.kind() == SyntaxNodeKind::ClassDeclaration {
        let binding = source_class_declaration_binding(node).ok_or_else(|| {
            format!(
                "{}: class declaration is missing a name",
                format_source_location(source_path, source, node.span())
            )
        })?;
        let binding_span = first_direct_significant_token(binding)
            .map(|token| token.span)
            .unwrap_or_else(|| binding.span());
        let receiver_type = checked.binding_symbol_for_span(binding_span).ok_or_else(|| {
            format!(
                "{}: checker did not expose a declaration symbol for class",
                format_source_location(source_path, source, binding_span)
            )
        })?;
        let body = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::ClassBody)
            .ok_or_else(|| {
                format!(
                    "{}: class declaration is missing a body",
                    format_source_location(source_path, source, node.span())
                )
            })?;
        let mut next_slot_id = 0u32;
        for member in direct_child_nodes(body) {
            match member.kind() {
                SyntaxNodeKind::PropertyDeclaration => {
                    if source_class_member_is_static(member)
                        || source_property_declaration_has_initializer(member)
                    {
                        continue;
                    }
                    let Some(member_name) = source_class_member_name(source, member) else {
                        continue;
                    };
                    member_slots.push(FrontendMemberSlotBinding::property(
                        receiver_type,
                        member_name,
                        ReceiverPropertyProofKind::ClassDataProperty,
                        ReceiverMethodSlotGuard::new(
                            next_slot_id,
                            ReceiverMethodSlotGuardKind::ClassDataPropertySlot,
                        ),
                    ));
                    next_slot_id = next_slot_id.checked_add(1).ok_or_else(|| {
                        format!(
                            "{}: class declaration defines too many instance fields",
                            format_source_location(source_path, source, member.span())
                        )
                    })?;
                }
                SyntaxNodeKind::MethodDeclaration => {
                    if source_class_member_is_static(member) {
                        continue;
                    }
                    let Some(member_name) = source_class_member_name(source, member) else {
                        continue;
                    };
                    member_slots.push(FrontendMemberSlotBinding::new(
                        receiver_type,
                        member_name,
                        ReceiverMethodProofKind::ClassMethod,
                        ReceiverMethodSlotGuard::new(
                            next_slot_id,
                            ReceiverMethodSlotGuardKind::ClassMethodSlot,
                        ),
                    ));
                    next_slot_id = next_slot_id.checked_add(1).ok_or_else(|| {
                        format!(
                            "{}: class declaration defines too many instance members",
                            format_source_location(source_path, source, member.span())
                        )
                    })?;
                }
                _ => {}
            }
        }
    }

    for child in direct_child_nodes(node) {
        collect_source_member_slots_from_node(child, checked, source, source_path, member_slots)?;
    }
    Ok(())
}

fn source_has_top_level_script_entry(root: &GreenNode) -> bool {
    direct_child_nodes(root).any(|child| child.kind() != SyntaxNodeKind::FunctionDeclaration)
}

fn function_declaration_name(node: &GreenNode, source: &SourceText) -> Option<String> {
    function_declaration_binding(node)
        .and_then(first_direct_significant_token)
        .and_then(|token| token.text(source))
        .map(str::to_string)
}

fn function_declaration_binding(node: &GreenNode) -> Option<&GreenNode> {
    direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
}

fn function_declaration_parameter_count(node: &GreenNode) -> usize {
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ParameterList)
        .map(|parameters| {
            direct_child_nodes(parameters)
                .filter(|child| child.kind() == SyntaxNodeKind::Parameter)
                .count()
        })
        .unwrap_or(0)
}

fn source_class_declaration_binding(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::ClassDeclaration {
        return None;
    }
    direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
}

fn source_class_member_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    if let Some(binding) = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
    {
        return first_direct_significant_token(binding)
            .and_then(|token| token.text(source))
            .map(str::to_string);
    }
    let tokens = direct_significant_tokens(node).collect::<Vec<_>>();
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::AbstractKeyword
            | TokenKind::AccessorKeyword
            | TokenKind::AsyncKeyword
            | TokenKind::DeclareKeyword
            | TokenKind::OverrideKeyword
            | TokenKind::PrivateKeyword
            | TokenKind::ProtectedKeyword
            | TokenKind::PublicKeyword
            | TokenKind::ReadonlyKeyword
            | TokenKind::StaticKeyword
            | TokenKind::Star => continue,
            TokenKind::GetKeyword | TokenKind::SetKeyword => {
                if node.kind() == SyntaxNodeKind::MethodDeclaration
                    && tokens
                        .get(index + 1)
                        .is_some_and(|next| next.kind == TokenKind::LParen)
                {
                    return token.text(source).map(str::to_string);
                }
                continue;
            }
            TokenKind::Identifier => return token.text(source).map(str::to_string),
            _ => return None,
        }
    }
    None
}

fn source_class_member_is_static(node: &GreenNode) -> bool {
    direct_significant_tokens(node).any(|token| token.kind == TokenKind::StaticKeyword)
}

fn source_property_declaration_has_initializer(node: &GreenNode) -> bool {
    node.children().iter().any(|child| match child {
        GreenElement::Token(token) => token.kind == TokenKind::Equals,
        GreenElement::Node(_) => false,
    })
}

fn find_callable_declaration_by_span(node: &GreenNode, span: TextSpan) -> Option<&GreenNode> {
    if matches!(node.kind(), SyntaxNodeKind::FunctionDeclaration | SyntaxNodeKind::MethodDeclaration)
        && node.span() == span
    {
        return Some(node);
    }
    direct_child_nodes(node).find_map(|child| find_callable_declaration_by_span(child, span))
}

fn source_root_is_strict(root: &GreenNode, source: &SourceText) -> bool {
    matches!(root.kind(), SyntaxNodeKind::Module)
        || statement_list_has_use_strict_directive(root, source)
}

fn source_root_has_top_level_await(root: &GreenNode) -> bool {
    fn node_contains_top_level_await(node: &GreenNode) -> bool {
        match node.kind() {
            SyntaxNodeKind::AwaitExpression => true,
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::MethodDeclaration
            | SyntaxNodeKind::ClassDeclaration => false,
            _ => direct_child_nodes(node).any(node_contains_top_level_await),
        }
    }

    direct_child_nodes(root).any(node_contains_top_level_await)
}

fn source_function_is_strict(
    function: &GreenNode,
    source: &SourceText,
    enclosing_strict: bool,
) -> bool {
    if function.kind() == SyntaxNodeKind::MethodDeclaration {
        return true;
    }
    enclosing_strict
        || direct_child_nodes(function)
            .find(|child| child.kind() == SyntaxNodeKind::BlockStatement)
            .is_some_and(|body| statement_list_has_use_strict_directive(body, source))
}

fn source_function_is_async(function: &GreenNode) -> bool {
    direct_significant_tokens(function).any(|token| token.kind == TokenKind::AsyncKeyword)
}

fn statement_list_has_use_strict_directive(node: &GreenNode, source: &SourceText) -> bool {
    for statement in direct_child_nodes(node) {
        let Some(directive) = directive_prologue_literal(statement, source) else {
            break;
        };
        if directive == "use strict" {
            return true;
        }
    }
    false
}

fn directive_prologue_literal(statement: &GreenNode, source: &SourceText) -> Option<String> {
    if statement.kind() != SyntaxNodeKind::ExpressionStatement {
        return None;
    }
    let expression = direct_child_nodes(statement).next()?;
    if expression.kind() != SyntaxNodeKind::LiteralExpression {
        return None;
    }
    let token = first_direct_significant_token(expression)?;
    if token.kind != TokenKind::StringLiteral || token.missing {
        return None;
    }
    token_text(source, token).map(|text| unquote_string_literal(text.trim()).to_string())
}

fn token_text(source: &SourceText, token: &GreenToken) -> Option<String> {
    source.text_for_span(token.span).map(str::to_string)
}

fn unquote_string_literal(text: &str) -> &str {
    let text = unquote_enclosed_text(text, b'"', b'"');
    unquote_enclosed_text(text, b'\'', b'\'')
}

fn unquote_enclosed_text(text: &str, first: u8, last: u8) -> &str {
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        if bytes[0] == first && bytes[text.len() - 1] == last {
            return &text[1..text.len() - 1];
        }
    }
    text
}

fn source_function_logical_name(ancestry: &[String], declared_name: &str) -> String {
    if ancestry.is_empty() {
        return declared_name.to_string();
    }

    let mut logical_name = ancestry.join("::");
    let _ = write!(&mut logical_name, "::{declared_name}");
    logical_name
}

fn source_span_key(span: TextSpan) -> u64 {
    ((span.start().raw() as u64) << 32) | (span.end().raw() as u64)
}

fn direct_child_nodes(node: &GreenNode) -> impl Iterator<Item = &GreenNode> {
    node.children().iter().filter_map(|child| match child {
        GreenElement::Node(node) => Some(node.as_ref()),
        GreenElement::Token(_) => None,
    })
}

fn direct_significant_tokens(node: &GreenNode) -> impl Iterator<Item = &GreenToken> {
    node.children().iter().filter_map(|child| match child {
        GreenElement::Token(token) if !token.missing && !token.kind.is_trivia() => Some(token),
        _ => None,
    })
}

fn first_direct_significant_token(node: &GreenNode) -> Option<&GreenToken> {
    direct_significant_tokens(node).next()
}

fn source_function_layout_seed(
    function_id: u32,
    source_path: &Path,
    function_name: &str,
    lir: &LirFunction,
) -> AotFunctionLayoutSeed {
    let unwind_record_id = function_id + 10_000;
    let debug_record_id = function_id + 20_000;
    let safepoint_values = source_safepoint_value_locations(lir);
    let frame_size = safepoint_values.values().map(Vec::len).max().map_or(
        SOURCE_DEFAULT_FRAME_SIZE,
        |root_count| SOURCE_DEFAULT_FRAME_SIZE.max(8 * (root_count as u32 + 1)),
    );
    AotFunctionLayoutSeed {
        function_id,
        begin_offset: 0,
        end_offset: 1,
        unwind_record_id,
        unwind: UnwindRecord {
            unwind_record_id,
            cfa_base_register: 5,
            cfa_offset: 16,
            return_address: UnwindValueRule::cfa_offset(-8),
            restored_registers: vec![UnwindRegisterRestore {
                register_id: 5,
                rule: UnwindValueRule::cfa_offset(-16),
            }],
        },
        debug_record: CodeDebugRecord {
            debug_record_id,
            function_id,
            function_name: function_name.to_string(),
            source_name: source_path.display().to_string(),
            owner_script_id: None,
            locations: vec![CodeDebugLocation::new(0, 1, 1)],
        },
        safepoints: lir
            .safepoints()
            .into_iter()
            .map(|safepoint| AotSafepointLayoutSeed {
                id: safepoint.id,
                code_offset: 0,
                frame_size,
                values: safepoint_values
                    .get(&safepoint.id)
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect(),
    }
}

fn source_safepoint_value_locations(
    function: &LirFunction,
) -> BTreeMap<SafepointId, Vec<StackMapValueLocation>> {
    let value_kinds = collect_lir_value_gc_kinds(function);
    let live_roots = source_live_roots_by_safepoint(function, &value_kinds);
    let mut locations = BTreeMap::new();

    for (safepoint_id, values) in live_roots {
        let bindings = values
            .into_iter()
            .enumerate()
            .map(|(index, value)| StackMapValueLocation {
                value,
                location_kind: StackMapLocationKind::FrameBaseOffset,
                root_kind_override: source_root_kind_override(value_kinds[&value]),
                register_id: 0,
                offset_or_index: -8 * (index as i32 + 1),
                flags: 0,
            })
            .collect::<Vec<_>>();
        locations.insert(safepoint_id, bindings);
    }

    locations
}

fn source_root_kind_override(value_kind: LirValueGcKind) -> Option<StackMapRootKind> {
    match value_kind {
        LirValueGcKind::TaggedValue => None,
        LirValueGcKind::HeapObject => Some(StackMapRootKind::HeapObject),
        LirValueGcKind::EnvironmentObject => Some(StackMapRootKind::EnvironmentObject),
        LirValueGcKind::NonRoot => None,
    }
}

fn source_live_roots_by_safepoint(
    function: &LirFunction,
    value_kinds: &BTreeMap<ValueId, LirValueGcKind>,
) -> BTreeMap<SafepointId, Vec<ValueId>> {
    let live_in = source_compute_live_in(function);
    let mut roots_by_safepoint = BTreeMap::new();

    for block in &function.blocks {
        let mut live_after = source_successor_live_in(block, &live_in);
        block.terminator.visit_operands(|value| {
            live_after.insert(value);
        });

        for instruction in block.instructions.iter().rev() {
            let mut live_roots = live_after.clone();
            if let Some(result) = instruction.result() {
                live_roots.remove(&result);
            }
            if matches!(
                instruction,
                LirInstruction::Await { .. } | LirInstruction::Yield { .. }
            ) {
                instruction.visit_operands(|value| {
                    live_roots.insert(value);
                });
            }

            if let Some(safepoint_id) = source_instruction_safepoint_id(instruction) {
                roots_by_safepoint.insert(
                    safepoint_id,
                    live_roots
                        .into_iter()
                        .filter(|value| source_is_gc_root(value_kinds.get(value).copied()))
                        .collect(),
                );
            }

            if let Some(result) = instruction.result() {
                live_after.remove(&result);
            }
            instruction.visit_operands(|value| {
                live_after.insert(value);
            });
        }
    }

    roots_by_safepoint
}

fn source_compute_live_in(function: &LirFunction) -> BTreeMap<BlockId, BTreeSet<ValueId>> {
    let mut live_in = function
        .blocks
        .iter()
        .map(|block| (block.id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();

    loop {
        let mut changed = false;
        for block in function.blocks.iter().rev() {
            let mut live = source_successor_live_in(block, &live_in);
            block.terminator.visit_operands(|value| {
                live.insert(value);
            });
            for instruction in block.instructions.iter().rev() {
                if let Some(result) = instruction.result() {
                    live.remove(&result);
                }
                instruction.visit_operands(|value| {
                    live.insert(value);
                });
            }

            let entry = live_in
                .get_mut(&block.id)
                .expect("every source block should have a live-in set");
            if *entry != live {
                *entry = live;
                changed = true;
            }
        }

        if !changed {
            break;
        }
    }

    live_in
}

fn source_successor_live_in(
    block: &super::compiler::LirBlock,
    live_in: &BTreeMap<BlockId, BTreeSet<ValueId>>,
) -> BTreeSet<ValueId> {
    let mut live = BTreeSet::new();
    for successor in source_terminator_successors(&block.terminator.kind) {
        if let Some(successor_live_in) = live_in.get(&successor) {
            live.extend(successor_live_in.iter().copied());
        }
    }
    live
}

fn source_terminator_successors(kind: &LirTerminatorKind) -> Vec<BlockId> {
    match kind {
        LirTerminatorKind::Jump { target, .. } => vec![*target],
        LirTerminatorKind::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        LirTerminatorKind::Return { .. } | LirTerminatorKind::Throw { .. } => Vec::new(),
    }
}

fn source_instruction_safepoint_id(instruction: &LirInstruction) -> Option<SafepointId> {
    match instruction {
        LirInstruction::Call(call) => call.gc_point.as_ref().map(|safepoint| safepoint.id),
        LirInstruction::Await { gc_point, .. } => Some(gc_point.id),
        LirInstruction::Yield { gc_point, .. } => Some(gc_point.id),
        LirInstruction::Safepoint(safepoint) => Some(safepoint.id),
        _ => None,
    }
}

fn source_is_gc_root(value_kind: Option<LirValueGcKind>) -> bool {
    matches!(
        value_kind,
        Some(
            LirValueGcKind::TaggedValue
                | LirValueGcKind::HeapObject
                | LirValueGcKind::EnvironmentObject
        )
    )
}

fn parse_options_for_source_path(source_path: &Path) -> ParseOptions {
    match source_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
    {
        "ts" | "cts" => ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        "mts" => ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
        "tsx" => ParseOptions::typescript(ParseGoal::Script, JsxMode::Enabled),
        "js" | "cjs" => ParseOptions::javascript(ParseGoal::Script),
        "mjs" => ParseOptions::javascript(ParseGoal::Module),
        "jsx" => ParseOptions::new(
            ParseGoal::Script,
            LanguageMode::JavaScript,
            JsxMode::Enabled,
            DecoratorMode::Disabled,
            FutureSyntaxPolicy::StableOnly,
        ),
        _ => ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    }
}

fn source_executable_output_path(source_path: &Path, target: CompilerTarget) -> PathBuf {
    let mut output_path = source_path.to_path_buf();
    match target.os() {
        TargetOs::Windows => {
            output_path.set_extension("exe");
        }
        TargetOs::MacOs | TargetOs::Linux => {
            output_path.set_extension("");
        }
    }
    output_path
}

fn unique_source_image_id() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

fn format_parse_diagnostics(
    source_path: &Path,
    source: &SourceText,
    parsed: &ParsedSource,
) -> String {
    let mut diagnostics = Vec::new();
    diagnostics.extend(parsed.lex_diagnostics.iter().map(|diagnostic| {
        format_source_diagnostic(
            source_path,
            source,
            diagnostic.span,
            lex_error_message(diagnostic),
        )
    }));
    diagnostics.extend(parsed.parse_diagnostics.iter().map(|diagnostic| {
        format_source_diagnostic(
            source_path,
            source,
            diagnostic.span,
            diagnostic.message.clone(),
        )
    }));
    format!(
        "failed to parse source file {}:\n{}",
        source_path.display(),
        diagnostics.join("\n")
    )
}

fn format_bind_diagnostics(source_path: &Path, source: &SourceText, bound: &BoundSource) -> String {
    let diagnostics = bound
        .diagnostics
        .iter()
        .map(|diagnostic| {
            format_source_diagnostic(
                source_path,
                source,
                diagnostic.span,
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    format!(
        "failed to bind source file {}:\n{}",
        source_path.display(),
        diagnostics.join("\n")
    )
}

fn format_check_diagnostics(
    source_path: &Path,
    source: &SourceText,
    checked: &CheckedSource,
) -> String {
    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            format_source_diagnostic(
                source_path,
                source,
                diagnostic.span,
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    format!(
        "failed to type-check source file {}:\n{}",
        source_path.display(),
        diagnostics.join("\n")
    )
}

fn format_source_diagnostic(
    source_path: &Path,
    source: &SourceText,
    span: TextSpan,
    message: impl Into<String>,
) -> String {
    let message = message.into();
    if let Some(snippet) = format_source_diagnostic_snippet(source, span) {
        format!(
            "{}: {}\n{}",
            format_source_location(source_path, source, span),
            message,
            snippet
        )
    } else {
        format!(
            "{}: {}",
            format_source_location(source_path, source, span),
            message
        )
    }
}

fn format_source_location(source_path: &Path, source: &SourceText, span: TextSpan) -> String {
    match diagnostic_span_anchor(source, span) {
        Some((line_index, column)) => format!(
            "{}:{}:{}",
            source_path.display(),
            line_index + 1,
            column + 1
        ),
        None => source_path.display().to_string(),
    }
}

fn format_source_diagnostic_snippet(source: &SourceText, span: TextSpan) -> Option<String> {
    let (line_index, start_column) = diagnostic_span_anchor(source, span)?;
    let line_content = source.line_content(line_index).ok()?;
    let line_number = line_index + 1;
    let rendered = render_diagnostic_line(line_content);
    let line_prefix_width = line_number.to_string().len();
    let underline_width = diagnostic_underline_width(source, span, line_index, &rendered)?;
    Some(format!(
        "{:>width$} | {}\n{:>width$} | {}{}",
        line_number,
        rendered.text,
        "",
        " ".repeat(start_column),
        "^".repeat(underline_width),
        width = line_prefix_width
    ))
}

fn diagnostic_span_anchor(source: &SourceText, span: TextSpan) -> Option<(usize, usize)> {
    let line_index = source.line_index(span.start()).ok()?;
    let line_span = source.line_content_span(line_index).ok()?;
    let line_offset = span.start().raw().saturating_sub(line_span.start().raw());
    let rendered = render_diagnostic_line(source.line_content(line_index).ok()?);
    Some((
        line_index,
        rendered.rendered_column_for_raw_offset(line_offset),
    ))
}

fn diagnostic_underline_width(
    source: &SourceText,
    span: TextSpan,
    line_index: usize,
    rendered: &RenderedDiagnosticLine,
) -> Option<usize> {
    if span.is_empty() {
        return Some(1);
    }
    let line_span = source.line_content_span(line_index).ok()?;
    let start = span.start().raw().saturating_sub(line_span.start().raw());
    let line_end = line_span.end().raw();
    let end = if span.end().raw() <= line_end {
        span.end().raw().saturating_sub(line_span.start().raw())
    } else {
        line_span.len()
    };
    let start_column = rendered.rendered_column_for_raw_offset(start);
    let end_column = rendered.rendered_column_for_raw_offset(end);
    Some(end_column.saturating_sub(start_column).max(1))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RenderedDiagnosticLine {
    text: String,
    raw_to_rendered_columns: Vec<(usize, usize)>,
}

impl RenderedDiagnosticLine {
    fn rendered_column_for_raw_offset(&self, raw_offset: usize) -> usize {
        match self
            .raw_to_rendered_columns
            .binary_search_by_key(&raw_offset, |(offset, _)| *offset)
        {
            Ok(index) => self.raw_to_rendered_columns[index].1,
            Err(0) => 0,
            Err(index) => self.raw_to_rendered_columns[index - 1].1,
        }
    }
}

fn render_diagnostic_line(line_content: &str) -> RenderedDiagnosticLine {
    let mut text = String::new();
    let mut raw_to_rendered_columns = Vec::new();
    let mut rendered_column = 0usize;
    raw_to_rendered_columns.push((0, 0));
    for (byte_index, ch) in line_content.char_indices() {
        let width = diagnostic_char_width(ch, rendered_column);
        if ch == '\t' {
            text.push_str(&" ".repeat(width));
        } else {
            text.push(ch);
        }
        rendered_column += width;
        raw_to_rendered_columns.push((byte_index + ch.len_utf8(), rendered_column));
    }
    RenderedDiagnosticLine {
        text,
        raw_to_rendered_columns,
    }
}

fn diagnostic_char_width(ch: char, rendered_column: usize) -> usize {
    if ch == '\t' {
        let tab_stop = rendered_column % DIAGNOSTIC_TAB_WIDTH;
        if tab_stop == 0 {
            DIAGNOSTIC_TAB_WIDTH
        } else {
            DIAGNOSTIC_TAB_WIDTH - tab_stop
        }
    } else {
        1
    }
}

fn lex_error_message(error: &LexError) -> String {
    match error.kind {
        LexErrorKind::UnexpectedCharacter => "unexpected character".to_string(),
        LexErrorKind::InvalidUnicodeEscape => "invalid unicode escape".to_string(),
        LexErrorKind::InvalidNumericLiteral => "invalid numeric literal".to_string(),
        LexErrorKind::UnterminatedBlockComment => "unterminated block comment".to_string(),
        LexErrorKind::UnterminatedStringLiteral => "unterminated string literal".to_string(),
        LexErrorKind::UnterminatedTemplateLiteral => "unterminated template literal".to_string(),
        LexErrorKind::UnterminatedRegularExpression => {
            "unterminated regular expression".to_string()
        }
        LexErrorKind::DecoratorsDisabled => "decorators are disabled".to_string(),
        LexErrorKind::Stage3SyntaxRequired(feature) => {
            format!("{feature} requires stage-3 syntax support")
        }
        LexErrorKind::JsxDisabled => "JSX is disabled for this source file".to_string(),
    }
}

fn parse_test_command(args: &[OsString]) -> Result<TestCommand, String> {
    let mut command = TestCommand::default();
    let mut index = 0;
    while index < args.len() {
        let argument = stringify(&args[index]);
        if argument == "--" {
            command
                .libtest_args
                .extend(args[index + 1..].iter().cloned());
            break;
        }
        if let Some(value) = argument.strip_prefix("--tag=") {
            command.tags.insert(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = argument.strip_prefix("--subfolder=") {
            command.subfolders.push(normalize_subfolder(value));
            index += 1;
            continue;
        }
        if let Some(value) = argument.strip_prefix("--jobs=") {
            command.jobs = Some(parse_positive_usize(value, "--jobs")?);
            index += 1;
            continue;
        }
        match argument.as_str() {
            "--help" | "-h" => command.show_help = true,
            "--all" => command.all = true,
            "--list" => command.list = true,
            "--gc" => {
                command.tags.insert("gc".to_string());
            }
            "--vthread" => {
                command.tags.insert("vthread".to_string());
            }
            "--tag" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--tag requires a value".to_string())?;
                command.tags.insert(stringify(value));
            }
            "--subfolder" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--subfolder requires a value".to_string())?;
                command
                    .subfolders
                    .push(normalize_subfolder(&stringify(value)));
            }
            "--jobs" | "-j" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--jobs requires a value".to_string())?;
                command.jobs = Some(parse_positive_usize(&stringify(value), "--jobs")?);
            }
            _ if argument.starts_with('-') => {
                return Err(format!("unknown test option `{argument}`"));
            }
            _ => command.selectors.push(argument),
        }
        index += 1;
    }
    Ok(command)
}

fn parse_bench_command(args: &[OsString]) -> Result<BenchCommand, String> {
    let mut command = BenchCommand::default();
    let mut index = 0;
    while index < args.len() {
        let argument = stringify(&args[index]);
        if argument == "--" {
            command.extra_args.extend(args[index + 1..].iter().cloned());
            break;
        }
        if let Some(value) = argument.strip_prefix("--baseline=") {
            command.baseline = Some(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = argument.strip_prefix("--save-baseline=") {
            command.save_baseline = Some(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = argument.strip_prefix("--baseline-dir=") {
            command.baseline_dir = Some(PathBuf::from(value));
            index += 1;
            continue;
        }
        if let Some(value) = argument.strip_prefix("--max-regression-pct=") {
            command.regression_threshold_pct =
                Some(parse_nonnegative_f64(value, "--max-regression-pct")?);
            index += 1;
            continue;
        }
        match argument.as_str() {
            "--help" | "-h" => command.show_help = true,
            "--all" => command.all = true,
            "--list" => command.list = true,
            "--release" => command.release = true,
            "--fail-on-regression" => command.fail_on_regression = true,
            "--baseline" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--baseline requires a value".to_string())?;
                command.baseline = Some(stringify(value));
            }
            "--save-baseline" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--save-baseline requires a value".to_string())?;
                command.save_baseline = Some(stringify(value));
            }
            "--baseline-dir" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--baseline-dir requires a value".to_string())?;
                command.baseline_dir = Some(PathBuf::from(value));
            }
            "--max-regression-pct" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--max-regression-pct requires a value".to_string())?;
                command.regression_threshold_pct = Some(parse_nonnegative_f64(
                    &stringify(value),
                    "--max-regression-pct",
                )?);
            }
            _ if argument.starts_with('-') => {
                return Err(format!("unknown bench option `{argument}`"));
            }
            _ => command.selectors.push(argument),
        }
        index += 1;
    }
    if command.baseline.is_some() && command.save_baseline.is_some() {
        return Err(
            "bench accepts either --baseline or --save-baseline, but not both in one run"
                .to_string(),
        );
    }
    if command.fail_on_regression && command.baseline.is_none() {
        return Err("--fail-on-regression requires --baseline".to_string());
    }
    if command.regression_threshold_pct.is_some() && command.baseline.is_none() {
        return Err("--max-regression-pct requires --baseline".to_string());
    }
    Ok(command)
}

fn parse_build_command(args: &[OsString]) -> Result<BuildCommand, String> {
    let mut command = BuildCommand::default();
    let mut index = 0;
    while index < args.len() {
        let argument = stringify(&args[index]);
        if argument == "--" {
            command.extra_args.extend(args[index + 1..].iter().cloned());
            break;
        }
        if let Some(value) = argument.strip_prefix("--jobs=") {
            command.jobs = Some(parse_positive_usize(value, "--jobs")?);
            index += 1;
            continue;
        }
        match argument.as_str() {
            "--help" | "-h" => command.show_help = true,
            "--release" => command.release = true,
            "--jobs" | "-j" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--jobs requires a value".to_string())?;
                command.jobs = Some(parse_positive_usize(&stringify(value), "--jobs")?);
            }
            _ => command.extra_args.push(args[index].clone()),
        }
        index += 1;
    }
    Ok(command)
}

fn parse_run_command(args: &[OsString]) -> Result<RunCommand, String> {
    let mut command = RunCommand::default();
    let mut index = 0;
    while index < args.len() {
        let argument = stringify(&args[index]);
        if argument == "--" {
            command
                .program_args
                .extend(args[index + 1..].iter().cloned());
            break;
        }
        match argument.as_str() {
            "--help" | "-h" => command.show_help = true,
            "--release" => command.release = true,
            _ if argument.starts_with('-') => {
                return Err(format!("unknown run option `{argument}`"));
            }
            _ if command.bin.is_none() => command.bin = Some(argument),
            _ => command.program_args.push(args[index].clone()),
        }
        index += 1;
    }
    Ok(command)
}

fn parse_targets_command(args: &[OsString]) -> Result<TargetsCommand, String> {
    let mut command = TargetsCommand::default();
    for argument in args {
        match stringify(argument).as_str() {
            "--help" | "-h" => command.show_help = true,
            other => return Err(format!("unknown targets option `{other}`")),
        }
    }
    Ok(command)
}

fn parse_tsconfig_command(args: &[OsString]) -> Result<TsConfigCommand, String> {
    let mut command = TsConfigCommand::default();
    for argument in args {
        let argument = stringify(argument);
        match argument.as_str() {
            "--help" | "-h" => command.show_help = true,
            "--json" => command.json = true,
            "--graph" => command.graph = true,
            _ if argument.starts_with('-') => {
                return Err(format!("unknown tsconfig option `{argument}`"));
            }
            _ if command.path.is_none() => command.path = Some(PathBuf::from(argument)),
            _ => {
                return Err(
                    "tsconfig accepts at most one config path; use `ts4 tsconfig [path] [--graph] [--json]`"
                        .to_string(),
                );
            }
        }
    }
    Ok(command)
}

fn select_test_suites(command: &TestCommand) -> Result<Vec<&'static TestSuiteSpec>, String> {
    let mut explicit_suite_ids = BTreeSet::new();
    let explicit_suites = command
        .selectors
        .iter()
        .filter_map(|selector| TEST_SUITES.iter().find(|suite| suite.id == selector))
        .filter(|suite| explicit_suite_ids.insert(suite.id))
        .collect::<Vec<_>>();

    if !explicit_suites.is_empty() {
        return Ok(explicit_suites);
    }

    let has_case_selectors = command.selectors.iter().any(|selector| {
        !TEST_SUITES
            .iter()
            .any(|suite| suite.id == selector.as_str())
    });

    let mut suites = if command.all
        || !command.tags.is_empty()
        || !command.subfolders.is_empty()
        || has_case_selectors
    {
        TEST_SUITES.iter().collect::<Vec<_>>()
    } else {
        TEST_SUITES
            .iter()
            .filter(|suite| suite.default_in_fast_suite)
            .collect::<Vec<_>>()
    };

    if !command.tags.is_empty() {
        suites.retain(|suite| {
            command
                .tags
                .iter()
                .all(|tag| suite.tags.iter().any(|candidate| candidate == tag))
        });
    }

    if !command.subfolders.is_empty() {
        suites.retain(|suite| {
            command
                .subfolders
                .iter()
                .any(|subfolder| suite.matches_subfolder(subfolder))
        });
    }

    Ok(suites)
}

fn compile_test_binaries(
    suites: &[&TestSuiteSpec],
    compile_jobs: usize,
) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut command = Command::new("cargo");
    command
        .current_dir(manifest_dir())
        .arg("test")
        .arg("--no-run")
        .arg("--message-format=json-render-diagnostics")
        .arg("--quiet")
        .arg("-j")
        .arg(compile_jobs.to_string());
    for suite in suites {
        command.arg("--test").arg(suite.id);
    }

    let output = command
        .output()
        .map_err(|error| format!("failed to execute cargo test --no-run: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "test binary compilation failed\n{}",
            format_process_output("cargo test --no-run", &output.stdout, &output.stderr)
        ));
    }

    let selected = suites.iter().map(|suite| suite.id).collect::<BTreeSet<_>>();
    let mut executables = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(message) = serde_json::from_str::<CargoMessage>(line) else {
            continue;
        };
        if message.reason != "compiler-artifact" {
            continue;
        }
        let Some(target) = message.target else {
            continue;
        };
        if !selected.contains(target.name.as_str())
            || !target.kind.iter().any(|kind| kind == "test")
        {
            continue;
        }
        let Some(executable) = message.executable else {
            continue;
        };
        executables.insert(target.name, executable);
    }

    let missing = suites
        .iter()
        .filter(|suite| !executables.contains_key(suite.id))
        .map(|suite| suite.id)
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!(
            "cargo compiled without reporting executables for: {}",
            missing.join(", ")
        ));
    }

    Ok(executables)
}

fn build_test_jobs(
    suites: &[&'static TestSuiteSpec],
    executables: &BTreeMap<String, PathBuf>,
    selectors: &[String],
    extra_args: &[OsString],
) -> Result<Vec<TestJob>, String> {
    let explicit_suite_ids = selectors
        .iter()
        .filter(|selector| {
            TEST_SUITES
                .iter()
                .any(|suite| suite.id == selector.as_str())
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    let case_selectors = selectors
        .iter()
        .filter(|selector| {
            !TEST_SUITES
                .iter()
                .any(|suite| suite.id == selector.as_str())
        })
        .cloned()
        .collect::<Vec<_>>();

    if case_selectors.is_empty() {
        return Ok(suites
            .iter()
            .map(|suite| TestJob {
                label: suite.id.to_string(),
                executable: executables
                    .get(suite.id)
                    .expect("selected suite executable should be present")
                    .clone(),
                case_name: None,
                extra_args: extra_args.to_vec(),
            })
            .collect());
    }

    let mut case_inventory = BTreeMap::<String, Vec<(&'static TestSuiteSpec, String)>>::new();
    for &suite in suites {
        let executable = executables
            .get(suite.id)
            .expect("selected suite executable should be present");
        for case_name in list_test_cases(executable)? {
            case_inventory
                .entry(case_name.clone())
                .or_default()
                .push((suite, case_name));
        }
    }

    let mut jobs = suites
        .iter()
        .copied()
        .filter(|suite| explicit_suite_ids.contains(suite.id))
        .map(|suite| TestJob {
            label: suite.id.to_string(),
            executable: executables
                .get(suite.id)
                .expect("selected suite executable should be present")
                .clone(),
            case_name: None,
            extra_args: extra_args.to_vec(),
        })
        .collect::<Vec<_>>();
    let mut seen_labels = jobs
        .iter()
        .map(|job| job.label.clone())
        .collect::<BTreeSet<_>>();
    for selector in case_selectors {
        if let Some((suite_name, case_name)) = selector.split_once("::") {
            let suite = suites
                .iter()
                .copied()
                .find(|suite| suite.id == suite_name)
                .ok_or_else(|| format!("unknown suite `{suite_name}` in selector `{selector}`"))?;
            let matches = case_inventory
                .get(case_name)
                .into_iter()
                .flatten()
                .filter(|(candidate_suite, _)| candidate_suite.id == suite.id)
                .collect::<Vec<_>>();
            if matches.is_empty() {
                return Err(format!("no exact test named `{selector}`"));
            }
            let executable = executables
                .get(suite.id)
                .expect("selected suite executable should be present")
                .clone();
            let label = format!("{}::{}", suite.id, case_name);
            if seen_labels.insert(label.clone()) {
                jobs.push(TestJob {
                    label,
                    executable,
                    case_name: Some(case_name.to_string()),
                    extra_args: extra_args.to_vec(),
                });
            }
            continue;
        }

        let matches = case_inventory
            .get(&selector)
            .cloned()
            .ok_or_else(|| format!("no exact test named `{selector}`"))?;
        if matches.len() > 1 {
            return Err(format!(
                "exact test name `{selector}` is ambiguous across suites; use SUITE::{selector}"
            ));
        }
        let (suite, case_name) = &matches[0];
        let executable = executables
            .get(suite.id)
            .expect("selected suite executable should be present")
            .clone();
        let label = format!("{}::{}", suite.id, case_name);
        if seen_labels.insert(label.clone()) {
            jobs.push(TestJob {
                label,
                executable,
                case_name: Some(case_name.clone()),
                extra_args: extra_args.to_vec(),
            });
        }
    }

    Ok(jobs)
}

fn list_test_cases(executable: &Path) -> Result<Vec<String>, String> {
    let output = Command::new(executable)
        .arg("--list")
        .output()
        .map_err(|error| format!("failed to list tests in {}: {error}", executable.display()))?;
    if !output.status.success() {
        return Err(format!(
            "failed to enumerate tests in {}\n{}",
            executable.display(),
            format_process_output(
                &format!("{} --list", executable.display()),
                &output.stdout,
                &output.stderr
            )
        ));
    }

    let mut cases = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((candidate, suffix)) = line.split_once(':') else {
            continue;
        };
        if suffix.trim_start().starts_with("test") {
            cases.push(candidate.to_string());
        }
    }
    Ok(cases)
}

fn prepare_artifact_directory() -> Result<PathBuf, std::io::Error> {
    prepare_timestamped_directory("ts4-test-artifacts")
}

fn run_test_jobs(jobs: Vec<TestJob>, workers: usize, artifact_root: PathBuf) -> Vec<TestJobResult> {
    let queue = Arc::new(Mutex::new(VecDeque::from(jobs)));
    let (result_tx, result_rx) = mpsc::channel();

    for _ in 0..workers {
        let queue = Arc::clone(&queue);
        let result_tx = result_tx.clone();
        let artifact_root = artifact_root.clone();
        thread::spawn(move || {
            loop {
                let Some(job) = queue
                    .lock()
                    .expect("test-runner queue mutex poisoned")
                    .pop_front()
                else {
                    break;
                };
                let result = execute_test_job(job, &artifact_root);
                let _ = result_tx.send(result);
            }
        });
    }
    drop(result_tx);

    let mut results = result_rx.into_iter().collect::<Vec<_>>();
    results.sort_by(|left, right| left.label.cmp(&right.label));
    results
}

fn execute_test_job(job: TestJob, artifact_root: &Path) -> TestJobResult {
    let started = Instant::now();
    let mut command = Command::new(&job.executable);
    if let Some(case_name) = &job.case_name {
        command.arg(case_name).arg("--exact");
    }
    command.arg("--quiet").arg("--test-threads=1");
    command.args(&job.extra_args);

    match command.output() {
        Ok(output) if output.status.success() => TestJobResult {
            label: job.label,
            duration: started.elapsed(),
            success: true,
            artifact_path: None,
            error: None,
        },
        Ok(output) => {
            let artifact_path =
                artifact_root.join(format!("{}.log", sanitize_filename(&job.label)));
            let artifact_body =
                format_process_output(&format_command_line(&job), &output.stdout, &output.stderr);
            let error = fs::write(&artifact_path, artifact_body)
                .err()
                .map(|write_error| format!("failed to write failure artifact: {write_error}"));
            TestJobResult {
                label: job.label,
                duration: started.elapsed(),
                success: false,
                artifact_path: Some(artifact_path),
                error,
            }
        }
        Err(error) => {
            let artifact_path =
                artifact_root.join(format!("{}.log", sanitize_filename(&job.label)));
            let write_error = fs::write(
                &artifact_path,
                format!("failed to execute {}: {error}\n", format_command_line(&job)),
            )
            .err()
            .map(|write_error| format!("failed to write failure artifact: {write_error}"));
            TestJobResult {
                label: job.label,
                duration: started.elapsed(),
                success: false,
                artifact_path: Some(artifact_path),
                error: Some(
                    write_error
                        .unwrap_or_else(|| format!("failed to execute test binary: {error}")),
                ),
            }
        }
    }
}

fn normalize_subfolder(value: &str) -> String {
    let normalized = value
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    if normalized.is_empty() {
        "tests".to_string()
    } else if normalized.starts_with("tests/") || normalized == "tests" {
        normalized
    } else {
        format!("tests/{normalized}")
    }
}

fn parse_nonnegative_f64(value: &str, flag: &str) -> Result<f64, String> {
    let parsed = value
        .parse::<f64>()
        .map_err(|error| format!("{flag} expects a non-negative number: {error}"))?;
    if parsed.is_sign_negative() {
        return Err(format!("{flag} must be greater than or equal to zero"));
    }
    Ok(parsed)
}

fn parse_positive_usize(value: &str, flag: &str) -> Result<usize, String> {
    let parsed = value
        .parse::<usize>()
        .map_err(|error| format!("{flag} expects a positive integer: {error}"))?;
    if parsed == 0 {
        return Err(format!("{flag} must be greater than zero"));
    }
    Ok(parsed)
}

fn prepare_timestamped_directory(root_name: &str) -> Result<PathBuf, std::io::Error> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let artifact_root = manifest_dir()
        .join("target")
        .join(root_name)
        .join(format!("run-{stamp}-{}", std::process::id()));
    fs::create_dir_all(&artifact_root)?;
    Ok(artifact_root)
}

fn benchmark_baseline_root(command: &BenchCommand) -> PathBuf {
    command
        .baseline_dir
        .clone()
        .unwrap_or_else(|| manifest_dir().join("target").join("ts4-bench-baselines"))
}

fn load_benchmark_report(path: &Path) -> Result<BenchmarkReport, String> {
    let contents = fs::read(path).map_err(|error| {
        format!(
            "failed to read benchmark report {}: {error}",
            path.display()
        )
    })?;
    serde_json::from_slice(&contents).map_err(|error| {
        format!(
            "failed to parse benchmark report {}: {error}",
            path.display()
        )
    })
}

fn compare_benchmark_reports(
    current: &BenchmarkReport,
    baseline: &BenchmarkReport,
    regression_threshold_pct: f64,
) -> Result<BenchmarkComparison, String> {
    if current.format_version != baseline.format_version {
        return Err(format!(
            "benchmark report version mismatch for {}: current={}, baseline={}",
            current.suite_id, current.format_version, baseline.format_version
        ));
    }
    if current.suite_id != baseline.suite_id {
        return Err(format!(
            "benchmark report suite mismatch: current={}, baseline={}",
            current.suite_id, baseline.suite_id
        ));
    }

    let mut baseline_metrics = collect_tracked_metrics(baseline)?;
    let current_metrics = collect_tracked_metrics(current)?;
    let mut comparison = BenchmarkComparison::default();

    for (key, metric) in &current_metrics {
        let Some(baseline_metric) = baseline_metrics.remove(key) else {
            comparison
                .missing_from_baseline
                .push(format_benchmark_metric_key(key));
            continue;
        };
        comparison.compared_metrics += 1;
        let regression_pct =
            benchmark_regression_pct(metric.value, baseline_metric.value, metric.goal);
        if regression_pct > regression_threshold_pct {
            comparison.regressions.push(BenchmarkRegression {
                metric: format_benchmark_metric_key(key),
                unit: metric.unit.clone(),
                baseline_value: baseline_metric.value,
                current_value: metric.value,
                delta_pct: benchmark_delta_pct(metric.value, baseline_metric.value),
                regression_pct,
            });
        }
    }

    for key in baseline_metrics.into_keys() {
        comparison
            .missing_from_current
            .push(format_benchmark_metric_key(&key));
    }
    Ok(comparison)
}

fn collect_tracked_metrics(
    report: &BenchmarkReport,
) -> Result<BTreeMap<BenchmarkMetricKey, BenchmarkMetric>, String> {
    let mut metrics = BTreeMap::new();
    for metric in report
        .metrics
        .iter()
        .filter(|metric| metric.track_regression)
    {
        let key = benchmark_metric_key(metric);
        if metrics.insert(key.clone(), metric.clone()).is_some() {
            return Err(format!(
                "duplicate tracked benchmark metric in {}: {}",
                report.suite_id,
                format_benchmark_metric_key(&key)
            ));
        }
    }
    Ok(metrics)
}

fn benchmark_metric_key(metric: &BenchmarkMetric) -> BenchmarkMetricKey {
    BenchmarkMetricKey {
        metric_id: metric.metric_id.clone(),
        unit: metric.unit.clone(),
        goal: metric.goal,
        labels: metric
            .labels
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    }
}

fn format_benchmark_metric_key(key: &BenchmarkMetricKey) -> String {
    if key.labels.is_empty() {
        return key.metric_id.clone();
    }
    let labels = key
        .labels
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{} [{}]", key.metric_id, labels)
}

fn benchmark_delta_pct(current: f64, baseline: f64) -> Option<f64> {
    if baseline.abs() <= f64::EPSILON {
        None
    } else {
        Some(((current - baseline) / baseline) * 100.0)
    }
}

fn benchmark_regression_pct(current: f64, baseline: f64, goal: BenchmarkMetricGoal) -> f64 {
    if baseline.abs() <= f64::EPSILON {
        return match goal {
            BenchmarkMetricGoal::HigherIsBetter => {
                if current + f64::EPSILON < baseline {
                    f64::INFINITY
                } else {
                    0.0
                }
            }
            BenchmarkMetricGoal::LowerIsBetter => {
                if current > baseline + f64::EPSILON {
                    f64::INFINITY
                } else {
                    0.0
                }
            }
        };
    }

    match goal {
        BenchmarkMetricGoal::HigherIsBetter => ((baseline - current) / baseline).max(0.0) * 100.0,
        BenchmarkMetricGoal::LowerIsBetter => ((current - baseline) / baseline).max(0.0) * 100.0,
    }
}

fn print_benchmark_comparison(
    bench_id: &str,
    baseline_name: &str,
    comparison: &BenchmarkComparison,
    regression_threshold_pct: f64,
) {
    println!(
        "baseline {} for {}: {} matched metric(s), {} regression(s), {} missing metric(s)",
        baseline_name,
        bench_id,
        comparison.compared_metrics,
        comparison.regressions.len(),
        comparison.missing_from_baseline.len() + comparison.missing_from_current.len()
    );
    for regression in &comparison.regressions {
        println!(
            "  regressed {} current={}{} baseline={}{} threshold={:.1}%{}",
            regression.metric,
            format_float(regression.current_value),
            regression.unit_suffix(),
            format_float(regression.baseline_value),
            regression.unit_suffix(),
            regression_threshold_pct,
            regression.delta_suffix()
        );
    }
}

fn format_float(value: f64) -> String {
    if value.is_infinite() {
        if value.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        }
    } else if value.abs() >= 1_000.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.3}")
    }
}

fn stringify(value: &OsString) -> String {
    value.to_string_lossy().into_owned()
}

fn format_shell_command(command: &str, arguments: &[OsString]) -> String {
    let mut rendered = command.to_string();
    for argument in arguments {
        rendered.push(' ');
        rendered.push_str(&argument.to_string_lossy());
    }
    rendered
}

fn format_process_output(command: &str, stdout: &[u8], stderr: &[u8]) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "$ {command}");
    if !stdout.is_empty() {
        let _ = writeln!(output, "\n[stdout]");
        output.push_str(&String::from_utf8_lossy(stdout));
        if !output.ends_with('\n') {
            output.push('\n');
        }
    }
    if !stderr.is_empty() {
        let _ = writeln!(output, "\n[stderr]");
        output.push_str(&String::from_utf8_lossy(stderr));
        if !output.ends_with('\n') {
            output.push('\n');
        }
    }
    output
}

fn format_command_line(job: &TestJob) -> String {
    let mut rendered = job.executable.display().to_string();
    if let Some(case_name) = &job.case_name {
        rendered.push(' ');
        rendered.push_str(case_name);
        rendered.push_str(" --exact");
    }
    rendered.push_str(" --quiet --test-threads=1");
    for argument in &job.extra_args {
        rendered.push(' ');
        rendered.push_str(&argument.to_string_lossy());
    }
    rendered
}

fn looks_like_source_file_path(argument: &str) -> bool {
    matches!(
        Path::new(argument)
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs")
    )
}

fn sanitize_filename(label: &str) -> String {
    label
        .chars()
        .map(|character| match character {
            'a'..='z' | 'A'..='Z' | '0'..='9' => character,
            _ => '-',
        })
        .collect()
}

fn sanitize_symbol_component(label: &str) -> String {
    label
        .chars()
        .map(|character| match character {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => character,
            _ => '_',
        })
        .collect()
}

fn run_cargo_command(arguments: &[OsString]) -> ExitCode {
    run_cargo_command_with_env(arguments, None)
}

fn query_cargo_named_bin_executable(
    arguments: &[OsString],
    bin_name: &str,
) -> Result<Option<PathBuf>, String> {
    let mut command = Command::new("cargo");
    command.current_dir(manifest_dir()).args(arguments);
    let output = command.output().map_err(|error| {
        format!("failed to query cargo build artifacts for `{bin_name}`: {error}")
    })?;

    if !output.status.success() {
        return Err(format!(
            "cargo artifact query failed for `{bin_name}`\n{}",
            format_process_output(
                &format_shell_command("cargo", arguments),
                &output.stdout,
                &output.stderr
            )
        ));
    }

    Ok(find_named_bin_executable(&output.stdout, bin_name))
}

fn find_named_bin_executable(stdout: &[u8], bin_name: &str) -> Option<PathBuf> {
    let mut executable = None;
    for line in String::from_utf8_lossy(stdout).lines() {
        let Ok(message) = serde_json::from_str::<CargoMessage>(line) else {
            continue;
        };
        if message.reason != "compiler-artifact" {
            continue;
        }
        let Some(target) = message.target else {
            continue;
        };
        if target.name != bin_name || !target.kind.iter().any(|kind| kind == "bin") {
            continue;
        }
        let Some(candidate) = message.executable else {
            continue;
        };
        executable = Some(candidate);
    }
    executable
}

fn copy_built_executable_to_workspace_root(executable_path: &Path) -> Result<PathBuf, String> {
    let destination = workspace_root_copy_destination(executable_path)?;
    if destination == executable_path {
        return Ok(destination);
    }
    fs::copy(executable_path, &destination).map_err(|error| {
        format!(
            "failed to copy built executable {} to {}: {error}",
            executable_path.display(),
            destination.display()
        )
    })?;
    Ok(destination)
}

fn workspace_root_copy_destination(executable_path: &Path) -> Result<PathBuf, String> {
    let file_name = executable_path.file_name().ok_or_else(|| {
        format!(
            "built executable path {} does not have a file name",
            executable_path.display()
        )
    })?;
    Ok(manifest_dir().join(file_name))
}

fn run_cargo_command_with_env(arguments: &[OsString], report_path: Option<&Path>) -> ExitCode {
    let mut command = Command::new("cargo");
    command.current_dir(manifest_dir()).args(arguments);
    if let Some(report_path) = report_path {
        command.env(BENCHMARK_REPORT_PATH_ENV, report_path);
    }
    match command.status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(error) => {
            eprintln!("failed to run cargo: {error}");
            ExitCode::from(1)
        }
    }
}

fn available_parallelism() -> usize {
    thread::available_parallelism()
        .map(|parallelism| parallelism.get())
        .unwrap_or(1)
}

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn format_tsconfig_summary(config: &TsConfig) -> String {
    let mut output = String::new();
    writeln!(&mut output, "tsconfig: {}", config.config_path.display())
        .expect("writing to a String should succeed");
    if !config.extends_chain.is_empty() {
        writeln!(&mut output, "extends chain:").expect("writing to a String should succeed");
        for path in &config.extends_chain {
            writeln!(&mut output, "  - {}", path.display())
                .expect("writing to a String should succeed");
        }
    }
    if let Some(files) = &config.files {
        writeln!(&mut output, "files:").expect("writing to a String should succeed");
        for path in files {
            writeln!(&mut output, "  - {}", path.display())
                .expect("writing to a String should succeed");
        }
    }
    if let Some(include) = &config.include {
        writeln!(&mut output, "include:").expect("writing to a String should succeed");
        for pattern in include {
            writeln!(&mut output, "  - {pattern}").expect("writing to a String should succeed");
        }
    }
    if let Some(exclude) = &config.exclude {
        writeln!(&mut output, "exclude:").expect("writing to a String should succeed");
        for pattern in exclude {
            writeln!(&mut output, "  - {pattern}").expect("writing to a String should succeed");
        }
    }
    if !config.references.is_empty() {
        writeln!(&mut output, "references:").expect("writing to a String should succeed");
        for reference in &config.references {
            writeln!(&mut output, "  - {}", reference.path.display())
                .expect("writing to a String should succeed");
        }
    }

    if config.compiler_options.is_empty() {
        writeln!(&mut output, "compilerOptions: <none>")
            .expect("writing to a String should succeed");
    } else {
        writeln!(&mut output, "compilerOptions:").expect("writing to a String should succeed");
        format_tsconfig_compiler_options(&mut output, &config.compiler_options);
    }

    if config.diagnostics.is_empty() {
        writeln!(&mut output, "diagnostics: none").expect("writing to a String should succeed");
    } else {
        writeln!(&mut output, "diagnostics:").expect("writing to a String should succeed");
        for diagnostic in &config.diagnostics {
            let level = match diagnostic.severity {
                TsConfigDiagnosticSeverity::Warning => "warning",
                TsConfigDiagnosticSeverity::Error => "error",
            };
            let key_path = if diagnostic.key_path.is_empty() {
                "<root>"
            } else {
                diagnostic.key_path.as_str()
            };
            writeln!(
                &mut output,
                "  - {level} {key_path}: {}",
                diagnostic.message
            )
            .expect("writing to a String should succeed");
        }
    }
    output
}

fn format_ts_project_graph_summary(graph: &TsProjectGraph) -> String {
    let mut output = String::new();
    writeln!(
        &mut output,
        "project graph root: {}",
        graph.root_config_path.display()
    )
    .expect("writing to a String should succeed");
    writeln!(&mut output, "project count: {}", graph.projects.len())
        .expect("writing to a String should succeed");
    writeln!(&mut output, "evaluation order:").expect("writing to a String should succeed");
    for (index, config_path) in graph.evaluation_order.iter().enumerate() {
        writeln!(&mut output, "  {}. {}", index + 1, config_path.display())
            .expect("writing to a String should succeed");
    }
    writeln!(&mut output, "projects:").expect("writing to a String should succeed");
    for project in &graph.projects {
        writeln!(&mut output, "  - {}", project.config.config_path.display())
            .expect("writing to a String should succeed");
        writeln!(&mut output, "    depth: {}", project.depth)
            .expect("writing to a String should succeed");
        if project.resolved_references.is_empty() {
            writeln!(&mut output, "    references: none")
                .expect("writing to a String should succeed");
        } else {
            writeln!(&mut output, "    references:").expect("writing to a String should succeed");
            for reference in &project.resolved_references {
                writeln!(&mut output, "      - {}", reference.display())
                    .expect("writing to a String should succeed");
            }
        }
        if project.referenced_by.is_empty() {
            writeln!(&mut output, "    referenced by: none")
                .expect("writing to a String should succeed");
        } else {
            writeln!(&mut output, "    referenced by:")
                .expect("writing to a String should succeed");
            for dependent in &project.referenced_by {
                writeln!(&mut output, "      - {}", dependent.display())
                    .expect("writing to a String should succeed");
            }
        }
        if project.config.diagnostics.is_empty() {
            writeln!(&mut output, "    config diagnostics: none")
                .expect("writing to a String should succeed");
        } else {
            writeln!(
                &mut output,
                "    config diagnostics: {}",
                project.config.diagnostics.len()
            )
            .expect("writing to a String should succeed");
            for diagnostic in &project.config.diagnostics {
                let level = match diagnostic.severity {
                    TsConfigDiagnosticSeverity::Warning => "warning",
                    TsConfigDiagnosticSeverity::Error => "error",
                };
                let key_path = if diagnostic.key_path.is_empty() {
                    "<root>"
                } else {
                    diagnostic.key_path.as_str()
                };
                writeln!(
                    &mut output,
                    "      - {level} {key_path}: {}",
                    diagnostic.message
                )
                .expect("writing to a String should succeed");
            }
        }
    }
    if graph.diagnostics.is_empty() {
        writeln!(&mut output, "graph diagnostics: none")
            .expect("writing to a String should succeed");
    } else {
        writeln!(&mut output, "graph diagnostics:").expect("writing to a String should succeed");
        for diagnostic in &graph.diagnostics {
            let level = match diagnostic.severity {
                TsConfigDiagnosticSeverity::Warning => "warning",
                TsConfigDiagnosticSeverity::Error => "error",
            };
            let key_path = if diagnostic.key_path.is_empty() {
                "<root>"
            } else {
                diagnostic.key_path.as_str()
            };
            writeln!(
                &mut output,
                "  - {} {} {}: {}",
                level,
                diagnostic.config_path.display(),
                key_path,
                diagnostic.message
            )
            .expect("writing to a String should succeed");
        }
    }
    output
}

fn format_tsconfig_compiler_options(output: &mut String, options: &TsCompilerOptions) {
    if let Some(value) = options.allow_js {
        writeln!(output, "  allowJs: {value}").expect("writing to a String should succeed");
    }
    if let Some(value) = options.check_js {
        writeln!(output, "  checkJs: {value}").expect("writing to a String should succeed");
    }
    if let Some(value) = options.jsx {
        writeln!(output, "  jsx: {}", value.as_str()).expect("writing to a String should succeed");
    }
    if let Some(value) = &options.base_url {
        writeln!(output, "  baseUrl: {}", value.display())
            .expect("writing to a String should succeed");
    }
    if !options.paths.is_empty() {
        writeln!(output, "  paths:").expect("writing to a String should succeed");
        for (key, values) in &options.paths {
            writeln!(output, "    {key}: {}", values.join(", "))
                .expect("writing to a String should succeed");
        }
    }
    if let Some(value) = &options.types {
        writeln!(output, "  types: {}", value.join(", "))
            .expect("writing to a String should succeed");
    }
    if let Some(value) = &options.type_roots {
        writeln!(output, "  typeRoots:").expect("writing to a String should succeed");
        for path in value {
            writeln!(output, "    - {}", path.display())
                .expect("writing to a String should succeed");
        }
    }
    if let Some(value) = &options.lib {
        writeln!(output, "  lib: {}", value.join(", "))
            .expect("writing to a String should succeed");
    }
    if !options.strict_options.is_empty() {
        writeln!(output, "  strict family:").expect("writing to a String should succeed");
        for (name, value) in &options.strict_options {
            writeln!(output, "    {name}: {value}").expect("writing to a String should succeed");
        }
    }
    if let Some(value) = options.module_resolution {
        writeln!(output, "  moduleResolution: {}", value.as_str())
            .expect("writing to a String should succeed");
    }
    if let Some(value) = options.module_detection {
        writeln!(output, "  moduleDetection: {}", value.as_str())
            .expect("writing to a String should succeed");
    }
    if let Some(value) = options.resolve_package_json_exports {
        writeln!(output, "  resolvePackageJsonExports: {value}")
            .expect("writing to a String should succeed");
    }
    if let Some(value) = options.resolve_package_json_imports {
        writeln!(output, "  resolvePackageJsonImports: {value}")
            .expect("writing to a String should succeed");
    }
    if let Some(value) = &options.custom_conditions {
        writeln!(output, "  customConditions: {}", value.join(", "))
            .expect("writing to a String should succeed");
    }
    if let Some(value) = &options.module_hint {
        writeln!(output, "  module (hint): {value}").expect("writing to a String should succeed");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SourceCompiledProgram, SourceEntryKind, TEST_SUITES, compare_benchmark_reports,
        compile_source_program,
        ensure_supported_source_standalone_runtime_symbols, find_named_bin_executable,
        format_bind_diagnostics, format_check_diagnostics, format_parse_diagnostics,
        format_source_diagnostic, format_supported_targets_listing,
        format_ts_project_graph_summary, format_tsconfig_summary, load_source_frontend_program,
        looks_like_source_file_path, normalize_subfolder, parse_bench_command,
        parse_targets_command, parse_tsconfig_command, render_source_wrapper_program,
        run_compiled_source_program, select_test_suites, source_entry_function,
        source_executable_output_path, source_function_symbol_name,
        source_has_top_level_script_entry, workspace_root_copy_destination,
        SOURCE_RUNTIME_HELPER_ARRAY_JOIN, SOURCE_RUNTIME_HELPER_ARRAY_POP,
        SOURCE_RUNTIME_HELPER_ARRAY_SLICE, SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY,
        SOURCE_RUNTIME_HELPER_DIRECT_EVAL, SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR,
        SOURCE_RUNTIME_HELPER_DYNAMIC_ADD, SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE,
        SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE, SOURCE_RUNTIME_HELPER_STRING_TRIM,
        initialize_source_dynamic_runtime_bindings, initialize_source_import_bindings,
        invoke_source_entry, register_source_runtime_support,
        reset_source_dynamic_runtime_state, source_runtime_helper_ids,
        unique_source_image_id, with_source_runtime_thread,
    };
    use crate::benchmark_report::{BenchmarkMetric, BenchmarkMetricGoal, BenchmarkReport};
    use crate::compiler::{
        AotImageFunction, CallAbi, CallTarget, FieldId, LirInstruction, MemoryLocation,
        host_compiler_target, install_aot_image, supported_compiler_targets,
    };
    use crate::frontend::{
        FileId, JsxMode, ParseGoal, ParseOptions, SourceText, TsCompilerOptions, TsConfig,
        TsConfigDiagnostic, TsConfigDiagnosticSeverity, TsProjectGraph, TsProjectGraphProject,
        bind_parsed_source, check_parsed_source, parse_source,
    };
    use crate::runtime::call_dispatch::{register_bootstrap_managed_function, reset_bootstrap_call_targets};
    use crate::runtime::compiler_intrinsics::{CompilerIntrinsicObjectFamily, reset_compiler_intrinsic_state};
    use crate::runtime::gc::aot_stack_map_registry::AotImageRegistry;
    use crate::runtime::source_helpers::{
        SOURCE_RUNTIME_HELPER_ARRAY_LENGTH,
        SOURCE_RUNTIME_HELPER_ARRAY_PUSH,
        SOURCE_RUNTIME_HELPER_AWAIT_VALUE, SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL,
        SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH,
        SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
        SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2, SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY,
        SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER, SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW,
        SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY,
        SOURCE_RUNTIME_HELPER_DATA_VIEW_GET, SOURCE_RUNTIME_HELPER_DATA_VIEW_SET,
        SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL,
        SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL,
        SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL, SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC,
        SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH,
        SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH,
        SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
        SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC,
        reset_source_helper_state, source_await_value, take_source_console_output,
        SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT, SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL,
        SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH,
        SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH,
        SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH, SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
        SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT, SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY,
    };
    use std::env;
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::TestCommand;
    use crate::runtime::gc::tracing_descriptor::FieldStorageKind;

    static SOURCE_RUN_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn run_compiled_source_program_with_console(
        program: &SourceCompiledProgram,
    ) -> Result<(Option<i64>, Vec<String>), String> {
        let entry_function = source_entry_function(program, "run")?;
        let entry_function_id = entry_function.function_id;

        reset_bootstrap_call_targets();
        reset_source_helper_state();
        reset_source_dynamic_runtime_state();
        reset_compiler_intrinsic_state();
        let result = (|| {
            register_source_runtime_support(program)?;
            let registry = AotImageRegistry::new();
            let image_functions = program
                .functions
                .iter()
                .map(|function| AotImageFunction {
                    function: &function.lir,
                    layout: &function.layout,
                })
                .collect::<Vec<_>>();
            let installed = install_aot_image(
                unique_source_image_id(),
                program.compiled_object.text_section().clone(),
                &image_functions,
                &registry,
            )
            .map_err(|error| {
                format!(
                    "failed to install compiled source image for {}: {error}",
                    program.source_path.display()
                )
            })?;
            for function in &program.functions {
                let entry = installed
                    .function_entry(function.function_id)
                    .ok_or_else(|| {
                        format!(
                            "compiled source image for {} is missing entrypoint {} ({})",
                            program.source_path.display(),
                            function.function_id,
                            function.name
                        )
                    })?;
                register_bootstrap_managed_function(function.function_id, entry).map_err(
                    |error| {
                        format!(
                            "failed to register managed function {} ({}) for {}: {error}",
                            function.function_id,
                            function.name,
                            program.source_path.display()
                        )
                    },
                )?;
            }
            initialize_source_import_bindings(program);
            initialize_source_dynamic_runtime_bindings()?;
            let entry_address = installed.function_entry(entry_function_id).ok_or_else(|| {
                format!(
                    "compiled source image for {} is missing entrypoint {}",
                    program.source_path.display(),
                    entry_function_id
                )
            })?;
            let mut raw = with_source_runtime_thread("ts4-source-run", |thread_state| {
                invoke_source_entry(entry_address, thread_state)
            })?;
            if program.entry_is_async {
                raw = source_await_value(
                    std::ptr::null_mut(),
                    SOURCE_RUNTIME_HELPER_AWAIT_VALUE,
                    raw,
                );
            }
            Ok(match program.entry_kind {
                Some(SourceEntryKind::MainFunction) => Some(i64::from_ne_bytes(raw.to_ne_bytes())),
                Some(SourceEntryKind::Script) => None,
                None => None,
            })
        })();
        let console_output = take_source_console_output();
        reset_compiler_intrinsic_state();
        reset_source_dynamic_runtime_state();
        reset_source_helper_state();
        reset_bootstrap_call_targets();
        result.map(|value| (value, console_output))
    }

    #[test]
    fn default_fast_suite_excludes_extended_suites() {
        let selection =
            select_test_suites(&TestCommand::default()).expect("selection should succeed");
        let ids = selection
            .into_iter()
            .map(|suite| suite.id)
            .collect::<Vec<_>>();
        assert!(ids.contains(&"gc_handle_scope"));
        assert!(!ids.contains(&"gc_aot_stack_map_registry"));
        assert!(ids.contains(&"vthread_sync"));
    }

    #[test]
    fn tag_and_subfolder_filters_intersect() {
        let mut command = TestCommand::default();
        command.tags.insert("gc".to_string());
        command.subfolders.push(normalize_subfolder("gc"));
        let selection = select_test_suites(&command).expect("selection should succeed");
        let ids = selection
            .into_iter()
            .map(|suite| suite.id)
            .collect::<BTreeSet<_>>();
        assert!(ids.contains("gc_handle_scope"));
        assert!(!ids.contains("vthread_diagnostics"));
    }

    #[test]
    fn explicit_suite_selection_overrides_fast_defaults() {
        let mut command = TestCommand::default();
        command.selectors.push("vthread_sync".to_string());
        let selection = select_test_suites(&command).expect("selection should succeed");
        assert_eq!(selection.len(), 1);
        assert_eq!(selection[0].id, "vthread_sync");
    }

    #[test]
    fn suite_manifest_matches_test_filesystem_layout() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
        let discovered = discover_test_sources(&root)
            .into_iter()
            .map(|path| {
                let relative = path
                    .strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")))
                    .expect("test path should live under manifest dir")
                    .to_string_lossy()
                    .replace('\\', "/");
                (suite_id_from_relative_path(&relative), relative)
            })
            .collect::<BTreeSet<_>>();
        let declared = TEST_SUITES
            .iter()
            .map(|suite| (suite.id.to_string(), suite.relative_path.to_string()))
            .collect::<BTreeSet<_>>();
        assert_eq!(declared, discovered);
    }

    fn discover_test_sources(root: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(path) = stack.pop() {
            for entry in fs::read_dir(path).expect("test directory should be readable") {
                let entry = entry.expect("directory entry should be readable");
                let path = entry.path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name == "support") {
                        continue;
                    }
                    stack.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    files.push(path);
                }
            }
        }
        files.sort();
        files
    }

    fn suite_id_from_relative_path(relative_path: &str) -> String {
        relative_path
            .trim_start_matches("tests/")
            .trim_end_matches(".rs")
            .replace('/', "_")
    }

    #[test]
    fn bench_command_parses_baseline_flags() {
        let command = parse_bench_command(&[
            OsString::from("--baseline"),
            OsString::from("local"),
            OsString::from("--baseline-dir"),
            OsString::from("artifacts/bench"),
            OsString::from("--fail-on-regression"),
            OsString::from("--max-regression-pct"),
            OsString::from("7.5"),
            OsString::from("allocator"),
            OsString::from("--"),
            OsString::from("--scenario"),
            OsString::from("request-lifecycle"),
        ])
        .expect("bench command should parse");

        assert_eq!(command.baseline.as_deref(), Some("local"));
        assert_eq!(
            command.baseline_dir.as_deref(),
            Some(Path::new("artifacts/bench"))
        );
        assert!(command.fail_on_regression);
        assert_eq!(command.regression_threshold_pct, Some(7.5));
        assert_eq!(command.selectors, vec!["allocator"]);
        assert_eq!(
            command.extra_args,
            vec![
                OsString::from("--scenario"),
                OsString::from("request-lifecycle")
            ]
        );
    }

    #[test]
    fn cargo_artifact_query_finds_named_ts4_binary() {
        let stdout = br#"{"reason":"build-script-executed"}
{"reason":"compiler-artifact","executable":"target/debug/other-bin","target":{"name":"other-bin","kind":["bin"]}}
{"reason":"compiler-artifact","executable":"target/debug/ts4","target":{"name":"ts4","kind":["bin"]}}"#;

        assert_eq!(
            find_named_bin_executable(stdout, "ts4"),
            Some(PathBuf::from("target/debug/ts4"))
        );
    }

    #[test]
    fn source_file_detection_matches_script_extensions() {
        assert!(looks_like_source_file_path("app.ts"));
        assert!(looks_like_source_file_path("src/main.tsx"));
        assert!(looks_like_source_file_path("src/main.mts"));
        assert!(looks_like_source_file_path("tools/run.mjs"));
        assert!(!looks_like_source_file_path("arena-partition-bench"));
        assert!(!looks_like_source_file_path("README.md"));
    }

    #[test]
    fn source_program_uses_nearest_tsconfig_ambient_declarations() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ts4-tooling-ambient-{}-{unique}",
            std::process::id()
        ));
        let source_path = root.join("src/app.ts");
        write_text_file(
            &root.join("tsconfig.json"),
            "{\n\
               \"compilerOptions\": {\n\
                 \"typeRoots\": [\"./types\"],\n\
                 \"types\": [\"service-env\"]\n\
               }\n\
             }\n",
        );
        write_text_file(
            &root.join("types/service-env/index.d.ts"),
            "declare interface Service {\n\
               label: string;\n\
             }\n",
        );
        write_text_file(
            &source_path,
            "let service: Service;\n\
             service.label;\n",
        );

        let frontend = load_source_frontend_program(&source_path)
            .expect("source frontend should load nearby tsconfig ambient declarations");

        assert_eq!(
            frontend
                .checked
                .references
                .iter()
                .filter(|reference| reference.name == "service.label")
                .map(|reference| reference.ty.to_string())
                .collect::<Vec<_>>(),
            vec!["string"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_program_compiles_top_level_functions_for_standalone_build() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-build",
            "function add(lhs: number, rhs: number) {\n  return lhs + rhs;\n}\n\nfunction main() {\n  return add(20, 22);\n}\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile top-level functions");

        assert!(!compiled.compiled_object.object_bytes().is_empty());
        assert_eq!(compiled.entry_parameter_count, Some(0));
        assert!(
            compiled
                .functions
                .iter()
                .all(|function| function.compiled_symbol_name.starts_with("ts4_source_fn_"))
        );
        assert_eq!(
            source_executable_output_path(
                &source_path,
                host_compiler_target().expect("host target should be known")
            )
            .extension()
            .and_then(|extension| extension.to_str()),
            if cfg!(windows) { Some("exe") } else { None }
        );

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_frontend_collects_top_level_function_symbols() {
        let source_path = write_temp_source_file(
            "tooling-source-frontend-functions",
            "function add(lhs: number, rhs: number) {\n  return lhs + rhs;\n}\n\nasync function load() {\n  return add(1, 2);\n}\n\nfunction main() {\n  return add(20, 22);\n}\n",
        );
        let frontend = load_source_frontend_program(&source_path)
            .expect("source frontend should expose declaration symbols for top-level functions");

        assert_eq!(frontend.functions.len(), 3);
        assert!(frontend.functions.iter().any(|function| function.name == "add"));
        assert!(frontend
            .functions
            .iter()
            .any(|function| function.name == "load" && function.is_async));
        assert!(frontend.functions.iter().any(|function| function.name == "main"));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_function_symbols_are_prefixed_and_sanitized() {
        assert_eq!(
            source_function_symbol_name(50_123, "main"),
            "ts4_source_fn_50123_main"
        );
        assert_eq!(
            source_function_symbol_name(50_124, "render.value"),
            "ts4_source_fn_50124_render_value"
        );
        assert_eq!(
            source_function_symbol_name(50_125, "main::helper"),
            "ts4_source_fn_50125_main__helper"
        );
    }

    #[test]
    fn source_program_synthesizes_script_entry_for_top_level_statements() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-script-entry",
            "function add(lhs: number, rhs: number) {\n  return lhs + rhs;\n}\n\nlet answer = add(20, 22);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile top-level script statements");

        let entry = compiled
            .functions
            .iter()
            .find(|function| Some(function.function_id) == compiled.entry_function_id)
            .expect("compiled source program should expose an entry function");
        assert_eq!(entry.name, "__script_entry");
        assert_eq!(compiled.entry_parameter_count, Some(0));
        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_compiles_nested_local_function_declarations() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-nested-build",
            "function main() {\n  function add(lhs: number, rhs: number) {\n    return lhs + rhs;\n  }\n\n  return add(20, 22);\n}\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile nested local helper declarations");

        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::MainFunction));
        assert!(
            compiled
                .functions
                .iter()
                .any(|function| function.name == "main")
        );
        assert!(
            compiled
                .functions
                .iter()
                .any(|function| function.name == "main::add")
        );

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_lowers_top_level_var_accesses_through_source_globals() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-top-level-global",
            "var x = 5;\n\
             function add(lhs: number, rhs: number) {\n\
               return x + lhs + rhs;\n\
             }\n\
             let answer = add(20, 17);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower top-level bindings through shared source globals");

        let add = compiled
            .functions
            .iter()
            .find(|function| function.name == "add")
            .expect("compiled source program should lower add");
        assert!(add.lir.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
            matches!(
                instruction,
                LirInstruction::Call(call)
                    if call.abi == CallAbi::RuntimeNoSafepoint
                        && matches!(call.target, CallTarget::RuntimeHelper(helper_id)
                            if helper_id.raw() == SOURCE_RUNTIME_HELPER_LOAD_SOURCE_GLOBAL)
            )
        }));

        let script = compiled
            .functions
            .iter()
            .find(|function| function.name == "__script_entry")
            .expect("compiled source program should synthesize a script entry");
        assert!(script.lir.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
            matches!(
                instruction,
                LirInstruction::Call(call)
                    if call.abi == CallAbi::RuntimeNoSafepoint
                        && matches!(call.target, CallTarget::RuntimeHelper(helper_id)
                            if helper_id.raw() == SOURCE_RUNTIME_HELPER_STORE_SOURCE_GLOBAL)
            )
        }));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_compiles_update_expressions_on_identifiers_and_members() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-update-expression",
            "class Counter {\n\
               static total = 0;\n\
             }\n\
             for (var i = 0; i < 3; ++i) {\n\
               Counter.total++;\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower update expressions on identifiers and members");

        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_supports_array_runtime_helpers_in_standalone_build() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-array-runtime-helpers",
                        "let values = [1, 2];\n\
             let total = 0;\n\
             for (var i = 0; i < values.length; ++i) {\n\
               total = total + values[i];\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower array literals and runtime-length indexing");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT));
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should export array helper shims");
        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_supports_typed_source_array_policy_helper_in_standalone_build() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-typed-source-array-policy",
            "class Cat {\n\
               age: number = 0;\n\
             }\n\
             let numbers: number[] = [];\n\
             let strings: string[] = [];\n\
             let cats: Cat[] = [];\n\
             numbers.push(1);\n\
             strings.push(\"ok\");\n\
             cats.push(new Cat());\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower typed source-array policies");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY));
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should export typed source-array policy shims");
        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_uses_representation_specific_typed_array_helpers() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-typed-array-helper-lanes",
            "let numbers: number[] = [1];\n\
             numbers[0] = 2;\n\
             numbers.push(3);\n\
             console.log(numbers[0], numbers.length);\n\
             let strings: string[] = [\"a\"];\n\
             strings[0] = \"b\";\n\
             strings.push(\"c\");\n\
             console.log(strings[0], strings.length);\n\
             let flags: boolean[] = [true];\n\
             flags[0] = false;\n\
             flags.push(true);\n\
             console.log(flags[0], flags.length);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower typed array hot ops to specialized helpers");

        let helper_ids = source_runtime_helper_ids(&compiled);
        for expected in [
            SOURCE_RUNTIME_HELPER_SET_ARRAY_POLICY,
            SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_LENGTH,
            SOURCE_RUNTIME_HELPER_LOAD_NUMBER_ARRAY_ELEMENT,
            SOURCE_RUNTIME_HELPER_STORE_NUMBER_ARRAY_ELEMENT,
            SOURCE_RUNTIME_HELPER_NUMBER_ARRAY_PUSH,
            SOURCE_RUNTIME_HELPER_STRING_ARRAY_LENGTH,
            SOURCE_RUNTIME_HELPER_LOAD_STRING_ARRAY_ELEMENT,
            SOURCE_RUNTIME_HELPER_STORE_STRING_ARRAY_ELEMENT,
            SOURCE_RUNTIME_HELPER_STRING_ARRAY_PUSH,
            SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_LENGTH,
            SOURCE_RUNTIME_HELPER_LOAD_BOOLEAN_ARRAY_ELEMENT,
            SOURCE_RUNTIME_HELPER_STORE_BOOLEAN_ARRAY_ELEMENT,
            SOURCE_RUNTIME_HELPER_BOOLEAN_ARRAY_PUSH,
        ] {
            assert!(helper_ids.contains(&expected), "missing helper id {expected}");
        }
        assert!(!helper_ids.contains(&SOURCE_RUNTIME_HELPER_ARRAY_LENGTH));
        assert!(!helper_ids.contains(&SOURCE_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT));
        assert!(!helper_ids.contains(&SOURCE_RUNTIME_HELPER_STORE_ARRAY_ELEMENT));
        assert!(!helper_ids.contains(&SOURCE_RUNTIME_HELPER_ARRAY_PUSH));
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should export typed-array helper lane shims");

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_rejects_obviously_wrong_typed_source_array_elements() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-typed-source-array-type-error",
            "let numbers: number[] = [];\n\
             numbers.push(\"bad\");\n",
        );
        let error = compile_source_program(&source_path)
            .expect_err("source-file build helper should reject incompatible typed source-array pushes");
        assert!(!error.is_empty());

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_rejects_obviously_wrong_boolean_source_array_elements() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-typed-boolean-array-type-error",
            "let flags: boolean[] = [];\n\
             flags.push(1);\n",
        );
        let error = compile_source_program(&source_path)
            .expect_err("source-file build helper should reject incompatible boolean source-array pushes");
        assert!(!error.is_empty());

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_supports_typed_array_runtime_helpers_in_standalone_build() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-typed-array-runtime-helpers",
            "let buffer = new ArrayBuffer(8);\n\
               let bytes: Uint8Array = new Uint8Array(buffer);\n\
             bytes[0] = 255;\n\
             bytes[1] = 1;\n\
               let words: Uint16Array = new Uint16Array(buffer);\n\
               let length = words.length;\n\
             let first = words[0];\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower ArrayBuffer and typed-array helpers");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_CREATE_ARRAY_BUFFER));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_TYPED_ARRAY_LENGTH));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT));
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should export typed-array helper shims");
        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_supports_data_view_and_typed_array_copy_helpers_in_standalone_build() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-data-view-runtime-helpers",
            "let copied: Uint8Array = new Uint8Array([1, 2, 3, 4]);\n\
             let view: DataView = new DataView(copied.buffer);\n\
             view.setUint16(1, 0x1234, true);\n\
             let total = view.getUint8(1) + view.getUint8(2) + view.byteLength + copied.length;\n",
        );
        let compiled = compile_source_program(&source_path).expect(
            "source-file build helper should lower DataView helpers and typed-array copy constructors",
        );

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_CREATE_TYPED_ARRAY));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_CREATE_DATA_VIEW));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DATA_VIEW_GET));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DATA_VIEW_SET));
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should export DataView helper shims");
        assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));

        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert!(wrapper.contains("source_create_data_view"));
        assert!(wrapper.contains("source_data_view_get"));
        assert!(wrapper.contains("source_data_view_set"));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_data_view_and_typed_array_copy_support() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-data-view-runtime-run",
            "let copied: Uint8Array = new Uint8Array([1, 2, 3, 4]);\n\
             let view: DataView = new DataView(copied.buffer);\n\
             view.setUint16(0, 1027, true);\n\
             console.log(copied.length, view.getUint8(0), view.getUint8(1), view.byteLength);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile DataView runtime support");

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute DataView and typed-array copy support");
        assert_eq!(result, None);
        assert_eq!(console_output, vec!["4 3 4 4"]);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_typed_source_arrays_and_class_rendering() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-typed-source-array-runtime-run",
            "var dynNumber: any = 1;\n\
             var dynString: any = \"bob\";\n\
             var numbers: number[] = [];\n\
             numbers.push(1);\n\
             numbers.push(dynNumber);\n\
             var strings: string[] = [];\n\
             strings.push(\"1\");\n\
             strings.push(dynString);\n\
             class Cat {\n\
               age: number = 0;\n\
             }\n\
             var cats: Cat[] = [];\n\
             cats.push(new Cat());\n\
             const cat = new Cat();\n\
             cat.age = 5;\n\
             cat.name = \"pickles\";\n\
             console.log(numbers);\n\
             console.log(strings);\n\
             console.log(cats);\n\
             console.log(cat);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile typed source-array and class rendering support");
        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute typed source-array and class rendering support");
        assert_eq!(result, None);
        assert_eq!(
            console_output,
            vec![
                "[1, 1]",
                "[\"1\", \"bob\"]",
                "[Cat { age: 0 }]",
                "Cat { age: 5, name: \"pickles\" }",
            ]
        );

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_packed_boolean_source_arrays() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-typed-boolean-array-runtime-run",
            "var dynBool: any = true;\n\
             var flags: boolean[] = [true, false, true];\n\
               console.log(flags[0] == 1);\n\
             flags[1] = true;\n\
             flags.push(dynBool);\n\
             console.log(flags);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile packed boolean source-array support");

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute packed boolean source-array support");
        assert_eq!(result, None);
        assert_eq!(console_output, vec!["true", "[true, true, true, true]"]);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_exact_number_remainder() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-number-remainder-runtime-run",
            "console.log(5 % 2, -5 % 2, 5 % -2, 5.5 % 2);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile exact-number remainder expressions");

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute exact-number remainder expressions");
        assert_eq!(result, None);
        assert_eq!(console_output, vec!["1 -1 1 1.5"]);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_vthread_promise_and_await_helpers() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-vthread-await-helpers",
            "function add(a: number, b: number) {\n\
               return a + b;\n\
             }\n\
             let vthreads: VThread[] = [];\n\
             vthreads.push(new VThread());\n\
             let promises = [];\n\
             promises.push(vthreads[0].run(add, 1, 2));\n\
             await Promise.all(promises);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile VThread/Promise helper calls");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support VThread/Promise helper shims");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL));
        assert!(!helper_ids.contains(&SOURCE_RUNTIME_HELPER_AWAIT_VALUE));

        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute VThread/Promise helper calls");
        assert_eq!(result, None);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_vthread_promise_helpers_with_more_than_sixteen_arguments() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-vthread-many-args",
            "function sum17(a0: number, a1: number, a2: number, a3: number, a4: number, a5: number, a6: number, a7: number, a8: number, a9: number, a10: number, a11: number, a12: number, a13: number, a14: number, a15: number, a16: number) {\n\
               return a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9 + a10 + a11 + a12 + a13 + a14 + a15 + a16;\n\
             }\n\
                         let worker: VThread = new VThread();\n\
             let promises = [];\n\
                         promises.push(worker.run(sum17, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17));\n\
             await Promise.all(promises);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile VThread.run calls beyond sixteen arguments");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support large-arity VThread.run helper shims");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL));

        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute large-arity VThread.run helper calls");
        assert_eq!(result, None);

        let _ = fs::remove_file(&source_path);
    }

        #[test]
        fn source_program_runs_parallel_number_loops_with_js_number_semantics() {
                if !source_compilation_available() {
                        return;
                }

                let source_path = write_temp_source_file(
                        "tooling-source-vthread-parallel-number-loop",
                        "const WORKERS: number = 4;\n\
                         const STEP_COUNT: number = 15;\n\
                         function computeRange(start: number, end: number, seed: number): number {\n\
                             let acc: number = seed;\n\
                             for (let i = start; i < end; ++i) {\n\
                                 acc = acc + 3;\n\
                                 acc = acc + i;\n\
                                 acc = acc - i;\n\
                                 acc = acc + seed;\n\
                                 acc = acc - seed;\n\
                             }\n\
                             return acc;\n\
                         }\n\
                         let threads: VThread[] = [];\n\
                         for (var workerIndex = 0; workerIndex < WORKERS; ++workerIndex) {\n\
                             threads.push(new VThread());\n\
                         }\n\
                         let chunkSize: number = STEP_COUNT / WORKERS;\n\
                         let promises = [];\n\
                         for (var taskIndex = 0; taskIndex < WORKERS; ++taskIndex) {\n\
                             let start: number = taskIndex * chunkSize;\n\
                             let end: number = taskIndex == WORKERS - 1 ? STEP_COUNT : start + chunkSize;\n\
                             promises.push(threads[taskIndex].run(computeRange, start, end, 17 + (taskIndex * 13)));\n\
                         }\n\
                         let results = await Promise.all(promises);\n\
                         let checksum: number = 0;\n\
                         for (var resultIndex = 0; resultIndex < results.length; ++resultIndex) {\n\
                             checksum = checksum + results[resultIndex];\n\
                         }\n\
                         console.log(checksum);\n",
                );
                let compiled = compile_source_program(&source_path)
                        .expect("parallel-number-loop source program should compile");
                ensure_supported_source_standalone_runtime_symbols(&compiled)
                        .expect("parallel-number-loop source program should have helper coverage");

                let (result, console_output) = run_compiled_source_program_with_console(&compiled)
                        .expect("parallel-number-loop source program should run");
                assert_eq!(result, None);
                assert_eq!(console_output, vec!["194"]);

                let _ = fs::remove_file(&source_path);
        }

            #[test]
            fn source_program_runs_exact_number_bitwise_and_shift_with_js_word32_semantics() {
                if !source_compilation_available() {
                    return;
                }

                let source_path = write_temp_source_file(
                    "tooling-source-number-bitwise-word32",
                    "function positiveSeed() {\n\
                       const seed = 5.75;\n\
                       return seed;\n\
                     }\n\
                     const positive = positiveSeed();\n\
                     const negative = -positive;\n\
                     const huge = 4294967297;\n\
                     console.log(~positive);\n\
                     console.log(positive & 3.9);\n\
                     console.log(positive | 2.1);\n\
                     console.log(positive ^ 1.2);\n\
                     console.log(positive << 2.9);\n\
                     console.log(negative >> 1.1);\n\
                     console.log(negative >>> 1.1);\n\
                     console.log(huge >> 0);\n",
                );
                let compiled = compile_source_program(&source_path)
                    .expect("bitwise source program should compile");
                ensure_supported_source_standalone_runtime_symbols(&compiled)
                    .expect("bitwise source program should have helper coverage");

                let (result, console_output) = run_compiled_source_program_with_console(&compiled)
                    .expect("bitwise source program should run");
                assert_eq!(result, None);
                assert_eq!(
                    console_output,
                    vec!["-6", "1", "7", "4", "20", "-3", "2147483645", "1"]
                );

                let _ = fs::remove_file(&source_path);
            }

    #[test]
    fn source_program_compiles_fs_promises_imports_and_single_arg_vthread_runs() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-fs-promises-import",
            "import { readFile } from \"fs/promises\";\n\
             async function readFileTest(fileName: string): Promise<string> {\n\
               let content = await readFile(fileName, \"utf-8\");\n\
               return content;\n\
             }\n\
             let vthreads: VThread[] = [];\n\
             vthreads.push(new VThread());\n\
             let promises = [];\n\
             promises.push(vthreads[0].run(readFileTest, \"test.ts\"));\n\
             await Promise.all(promises);\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile fs/promises imports");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support fs/promises import helpers");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_VTHREAD_RUN_ARRAY));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_REGISTER_COMPILED_ASYNC));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_PROCESS_COMPILED_ASYNC));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_COMPILED_ASYNC_FULFILL));
        assert!(!helper_ids.contains(&SOURCE_RUNTIME_HELPER_AWAIT_VALUE));

        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert!(wrapper.contains("set_source_module_loader_entry_path"));
        assert!(wrapper.contains("source_module_binding_value"));
        assert!(wrapper.contains("fs/promises"));
        assert!(wrapper.contains("SourceModuleBinding::Named(\"readFile\".to_string())"));
        assert!(wrapper.contains("source_store_source_global"));
        assert!(wrapper.contains("source_vthread_run_array"));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_builtin_node_module_imports_across_import_forms() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-node-builtin-imports",
            "import fs from \"node:fs\";\n\
             import { platform } from \"os\";\n\
             import * as http from \"node:http\";\n\
             import { readFile } from \"node:fs/promises\";\n\
               const headerName = (\"X-Test\").toLowerCase();\n\
             console.log(platform());\n\
             console.log(http.METHODS[0]);\n\
               http.validateHeaderName(headerName);\n\
               http.validateHeaderValue(headerName, \"ok\");\n\
               console.log(fs.existsSync(\"Cargo.toml\"));\n\
             console.log(fs.readFileSync(\"Cargo.toml\", \"utf-8\"));\n\
             console.log(await readFile(\"Cargo.toml\", \"utf-8\"));\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile builtin Node module imports");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support builtin Node module imports");

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute builtin Node module imports");
        assert_eq!(result, None);
        assert_eq!(console_output.len(), 5);
        assert!(matches!(
            console_output[0].as_str(),
            "aix"
                | "android"
                | "darwin"
                | "freebsd"
                | "linux"
                | "netbsd"
                | "openbsd"
                | "sunos"
                | "win32"
        ));
        assert_eq!(console_output[1], "ACL");
            assert_eq!(console_output[2], "true");
            assert!(console_output[3].contains("[package]") || console_output[3].contains("[workspace]"));
            assert_eq!(console_output[3], console_output[4]);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_builtin_node_module_import_equals_and_nested_promises() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-node-builtin-import-equals",
            "import fs = require(\"node:fs\");\n\
             import os = require(\"os\");\n\
             console.log(os.tmpdir());\n\
             console.log(await fs.promises.readFile(\"Cargo.toml\", \"utf-8\"));\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile builtin import-equals bindings");

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute builtin import-equals bindings");
        assert_eq!(result, None);
        assert_eq!(console_output.len(), 2);
        assert!(!console_output[0].is_empty());
        assert!(console_output[1].contains("[package]") || console_output[1].contains("[workspace]"));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_typed_and_dynamic_console_log_paths_across_arities() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-console-log-arities",
            "function add(lhs: number, rhs: number) {\n\
               return lhs + rhs;\n\
             }\n\
             let num: number = 42;\n\
             let anyVar: any = 123;\n\
             console.log(\"Num is\", num);\n\
             console.log(\"Many\", 1, \"two\", anyVar, \"done\");\n\
             eval(\"console.log('eval code:', add(3, 4));\");\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile typed and dynamic console.log calls");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support multi-arity console.log helper shims");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DIRECT_EVAL));

        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert!(wrapper.contains(&format!(
            "ts4_source_runtime_helper_direct_{}",
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_2
        )));
        assert!(wrapper.contains(&format!(
            "ts4_source_runtime_helper_direct_{}",
            SOURCE_RUNTIME_HELPER_CONSOLE_LOG_ARRAY
        )));

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute typed and dynamic console.log calls");
        assert_eq!(result, None);
        assert_eq!(
            console_output,
            vec![
                "Num is 42".to_string(),
                "Many 1 two 123 done".to_string(),
                "eval code: 7".to_string(),
            ]
        );

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_object_methods_and_common_string_array_intrinsics() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-object-string-array",
            "const obj = {\n\
               answer: 42,\n\
               label: \"value\",\n\
               getText() {\n\
                 return this.label + this.answer;\n\
               },\n\
             };\n\
                         const disguised = {\n\
                             join() {\n\
                                 return 123;\n\
                             },\n\
                             push() {\n\
                                 return 456;\n\
                             },\n\
                         };\n\
             const text = \"  HeLLo UTF8  \";\n\
             const items = [1, 2, 3];\n\
             console.log(obj.answer, obj.getText());\n\
                         console.log(disguised.join(), disguised.push());\n\
             console.log(text.trim().toLowerCase());\n\
             console.log(text.includes(\"UTF8\"), text.startsWith(\"  He\"), text.endsWith(\"  \"));\n\
             console.log(text.slice(2, 7), text.substring(2, 7), text.indexOf(\"Lo\"));\n\
             console.log(items.join(\"-\"), items.includes(2), items.indexOf(3));\n\
             console.log(items.slice(1).join(\",\"));\n\
             console.log(items.pop(), items.join(\",\"));\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile object/string/array intrinsic coverage");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support object/string/array intrinsic helper shims");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_MANAGED_FUNCTION_VALUE));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DYNAMIC_ADD));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_STRING_TRIM));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_STRING_TO_LOWER_CASE));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_IS_SOURCE_ARRAY));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_ARRAY_JOIN));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_ARRAY_SLICE));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_ARRAY_POP));

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute object/string/array intrinsic coverage");
        assert_eq!(result, None);
        assert_eq!(
            console_output,
            vec![
                "42 value42".to_string(),
                "123 456".to_string(),
                "hello utf8".to_string(),
                "true true true".to_string(),
                "  HeLLo   HeLLo 5".to_string(),
                "1-2-3 true 2".to_string(),
                "2,3".to_string(),
                "3 1,2".to_string(),
            ]
        );

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_runs_dotenv_require_and_process_env_string_equality() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let workspace_root = env::current_dir().expect("current working directory should exist");
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let root = workspace_root.join(format!(
            "target/ts4-test-artifacts/tooling-source-dotenv-{unique}"
        ));
        let source_path = root.join("app.ts");
        write_text_file(&root.join(".env"), "TEST=test_message\n");
        write_text_file(
            &source_path,
            "require('dotenv').config();\n\
             console.log(process.env.TEST === 'test_message');\n\
             console.log(process.env.TEST == 'test_message');\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile dotenv + process.env equality");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support equality helper shims");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL));

        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert!(wrapper.contains(&format!(
            "ts4_source_runtime_helper_direct_{}",
            SOURCE_RUNTIME_HELPER_DYNAMIC_STRICT_EQUAL
        )));
        assert!(wrapper.contains(&format!(
            "ts4_source_runtime_helper_direct_{}",
            SOURCE_RUNTIME_HELPER_DYNAMIC_LOOSE_EQUAL
        )));

        let previous_cwd = env::current_dir().expect("current working directory should exist");
        env::set_current_dir(&root).expect("dotenv test working directory should be settable");
        let execution = run_compiled_source_program_with_console(&compiled);
        env::set_current_dir(previous_cwd).expect("working directory should restore after dotenv test");

        let (result, console_output) = execution
            .expect("compiled source program should execute dotenv + process.env equality");
        assert_eq!(result, None);
        assert_eq!(console_output, vec!["true".to_string(), "true".to_string()]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_program_lowers_typed_class_fields_to_direct_slots() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-class-slots",
            "class Box {\n\
               value: number;\n\
             }\n\
             function read(box: Box) {\n\
               return box.value;\n\
             }\n\
             function write(box: Box, value: number) {\n\
               box.value = value;\n\
               return box.value;\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should lower typed class fields");

        let read = compiled
            .functions
            .iter()
            .find(|function| function.name == "read")
            .expect("compiled source program should lower read");
        assert!(read.lir.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
            matches!(
                instruction,
                LirInstruction::LoadLocation {
                    location: MemoryLocation::Field(field_id),
                    ..
                } if *field_id == FieldId::new(0)
            )
        }));
        assert!(!read.lir.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
            matches!(
                instruction,
                LirInstruction::Call(call)
                    if matches!(call.target, CallTarget::RuntimeHelper(helper_id) if matches!(helper_id.raw(), 4004 | 4005))
            )
        }));

        let write = compiled
            .functions
            .iter()
            .find(|function| function.name == "write")
            .expect("compiled source program should lower write");
        assert!(write.lir.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
            matches!(
                instruction,
                LirInstruction::StoreLocation {
                    location: MemoryLocation::Field(field_id),
                    ..
                } if *field_id == FieldId::new(0)
            )
        }));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_compiles_class_methods_and_static_properties() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-class-methods-static-properties",
            "function main() {\n\
               class Box {\n\
                 value: number;\n\
                                 read() {\n\
                   return this.value;\n\
                 }\n\
                 static answer = 41;\n\
               }\n\
               const box = new Box();\n\
               box.value = Box.answer + 1;\n\
                             return box.read();\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile class methods and static properties");

        let method = compiled
            .functions
            .iter()
            .find(|function| function.name == "main::Box::read")
            .expect("compiled source program should include the lowered class method");
        assert!(!method.lir.blocks.is_empty());

        let main = compiled
            .functions
            .iter()
            .find(|function| function.name == "main")
            .expect("compiled source program should include main");
        assert!(main.lir.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
            matches!(
                instruction,
                LirInstruction::Call(call)
                    if matches!(call.target, CallTarget::ManagedFunction(_)) && call.args.len() == 1
            )
        }));

        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support managed function value shims");
        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert!(wrapper.contains("source_managed_function_value("));
        assert!(wrapper.contains("ts4_source_runtime_helper_direct_4033"));

        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute class methods and static properties");
        assert_eq!(result, Some(42));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_compiles_instance_methods_calling_other_methods() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-class-method-to-method",
            "function main() {\n\
               class Box {\n\
                 value: number;\n\
                 read() {\n\
                   return this.value;\n\
                 }\n\
                 plusOne() {\n\
                   return this.read() + 1;\n\
                 }\n\
               }\n\
               const box = new Box();\n\
               box.value = 41;\n\
               return box.plusOne();\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile instance methods calling other methods");

        let plus_one = compiled
            .functions
            .iter()
            .find(|function| function.name == "main::Box::plusOne")
            .expect("compiled source program should include the caller instance method");
        assert!(!plus_one.lir.blocks.is_empty());

        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute instance methods calling other methods");
        assert_eq!(result, Some(42));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_registers_rebased_class_object_layouts_before_running() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-class-object-layouts",
            "class Box {\n\
               value: number;\n\
             }\n\
             function makeLeft() {\n\
               const box = new Box();\n\
               box.value = 1;\n\
               return box;\n\
             }\n\
             function makeRight() {\n\
               const box = new Box();\n\
               box.value = 2;\n\
               return box;\n\
             }\n\
                         const left = makeLeft();\n\
                         const right = makeRight();\n\
                         const total = left.value + right.value;\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should emit class object layouts for new expressions");

        assert_eq!(compiled.object_layouts.len(), 2);
                assert_eq!(compiled.entry_kind, Some(SourceEntryKind::Script));
        let allocation_sites = compiled
            .object_layouts
            .iter()
            .map(|layout| layout.allocation_site)
            .collect::<BTreeSet<_>>();
        assert_eq!(allocation_sites, BTreeSet::from([1, 2]));
        for layout in &compiled.object_layouts {
            assert_eq!(layout.family, CompilerIntrinsicObjectFamily::Object);
            assert_eq!(layout.debug_name, "Box");
            assert_eq!(layout.fields.len(), 1);
            assert_eq!(layout.fields[0].field_id, 0);
            assert_eq!(layout.fields[0].name, "value");
            assert_eq!(layout.fields[0].storage_kind, FieldStorageKind::TaggedValue);
        }

        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert_eq!(
            wrapper
                .matches("register_compiler_intrinsic_object_layout(")
                .count(),
            2
        );
        for allocation_site in &allocation_sites {
            assert!(wrapper.contains(&format!(
                "failed to register compiler intrinsic layout for allocation site {}",
                allocation_site
            )));
        }

        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute with registered class layouts");
        assert_eq!(result, None);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_wrapper_program_supports_reflect_property_helpers() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-reflect-helpers",
            "function reflectGet(target: any, key: any, receiver: any) {\n\
               return Reflect.get(target, key, receiver);\n\
             }\n\
             function reflectSet(target: any, key: any, value: any, receiver: any) {\n\
               return Reflect.set(target, key, value, receiver);\n\
             }\n\
             function reflectHas(target: any, key: any) {\n\
               return Reflect.has(target, key);\n\
             }\n\
             function main() {\n\
               return 0;\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile Reflect helper calls");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support Reflect helper shims");
        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);

        assert!(wrapper.contains("source_reflect_get("));
        assert!(wrapper.contains("source_reflect_set("));
        assert!(wrapper.contains("source_reflect_has("));
        assert!(wrapper.contains("ts4_source_runtime_helper_direct_4026"));
        assert!(wrapper.contains("ts4_source_runtime_helper_direct_4027"));
        assert!(wrapper.contains("ts4_source_runtime_helper_direct_4028"));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_wrapper_program_supports_strict_delete_helper() {
        if !source_compilation_available() {
            return;
        }

        let source_path = write_temp_source_file(
            "tooling-source-strict-delete-helper",
            "function remove(target: any, key: any) {\n\
               \"use strict\";\n\
               delete target[key];\n\
               return 0;\n\
             }\n\
             function main() {\n\
               return 0;\n\
             }\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file build helper should compile strict delete");
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support strict delete helper shims");
        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);

        assert!(wrapper.contains("source_delete_named_property_strict("));
        assert!(wrapper.contains("ts4_source_runtime_helper_direct_4029"));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn checked_source_recognizes_builtin_vthread_array_element_receivers() {
        let source = SourceText::new(
            FileId::new(1),
            "let vthreads: VThread[] = [];\nfunction main(i: number) { return vthreads[i]; }"
                .to_string(),
        );
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("source should parse");
        let bound = bind_parsed_source(&source, &parsed);
        let checked = check_parsed_source(&source, &parsed, &bound);

        let symbol = checked
            .symbol_names
            .iter()
            .position(|name| name == "vthreads")
            .map(crate::frontend::SymbolId::new)
            .expect("checked source should contain the vthreads symbol");

        assert_eq!(
            checked
                .indexed_receiver_type(symbol)
                .and_then(|receiver_type| checked.symbol_name(receiver_type)),
            Some("VThread")
        );
    }

    #[test]
    fn checked_source_does_not_treat_shadowed_builtin_names_as_builtins() {
        let source = SourceText::new(
            FileId::new(1),
            "function main(\n\
               Promise: { all(values: number[]): number[] },\n\
               console: { log(value: number): void }\n\
             ) {\n\
               Promise.all([]);\n\
               console.log(1);\n\
             }"
            .to_string(),
        );
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("source should parse");
        let bound = bind_parsed_source(&source, &parsed);
        let checked = check_parsed_source(&source, &parsed, &bound);

        let promise_symbol = checked
            .references
            .iter()
            .find(|reference| reference.name == "Promise")
            .and_then(|reference| reference.symbol)
            .expect("checked source should resolve the shadowed Promise reference");
        assert_eq!(checked.symbol_name(promise_symbol), Some("Promise"));
        assert!(!checked.is_builtin_symbol(promise_symbol));

        let console_symbol = checked
            .references
            .iter()
            .find(|reference| reference.name == "console")
            .and_then(|reference| reference.symbol)
            .expect("checked source should resolve the shadowed console reference");
        assert_eq!(checked.symbol_name(console_symbol), Some("console"));
        assert!(!checked.is_builtin_symbol(console_symbol));
    }

    #[test]
    fn source_script_entry_detection_ignores_function_only_files() {
        let source = SourceText::new(FileId::new(1), "function main() { return 42; }".to_string());
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("parser should accept function-only source");
        assert!(!parsed.has_errors());
        assert!(!source_has_top_level_script_entry(parsed.root.as_ref()));
    }

    #[test]
    fn source_diagnostic_formats_unicode_and_tabs_with_rendered_carets() {
        let source = SourceText::new(FileId::new(11), "\tconst caf\u{00e9} = 1;\n");
        let start = source
            .text()
            .find("caf\u{00e9}")
            .expect("source should contain caf\u{00e9}");
        let span = source
            .span(start, start + "caf\u{00e9}".len())
            .expect("span should be valid");
        let formatted =
            format_source_diagnostic(Path::new("sample.ts"), &source, span, "unsupported name");
        assert_eq!(
            formatted,
            "sample.ts:1:11: unsupported name\n1 |     const caf\u{00e9} = 1;\n  |           ^^^^"
        );
    }

    #[test]
    fn parse_diagnostics_include_source_snippets() {
        let source = SourceText::new(FileId::new(12), "let = 1;\n");
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("parser should produce diagnostics");
        assert!(parsed.has_errors());

        let formatted = format_parse_diagnostics(Path::new("broken.ts"), &source, &parsed);
        assert!(formatted.starts_with("failed to parse source file broken.ts:\n"));
        assert!(formatted.contains("broken.ts:1:"));
        assert!(formatted.contains("1 | let = 1;"));
        assert!(formatted.contains("\n  | ") || formatted.contains("\n | "));
        assert!(formatted.contains('^'));
    }

    #[test]
    fn bind_diagnostics_include_source_snippets() {
        let source = SourceText::new(FileId::new(13), "let value = 1;\nlet value = 2;\n");
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("parser should accept duplicate declarations");
        assert!(!parsed.has_errors());
        let bound = bind_parsed_source(&source, &parsed);
        assert_eq!(bound.diagnostics.len(), 1);

        let formatted = format_bind_diagnostics(Path::new("dup.ts"), &source, &bound);
        assert!(formatted.starts_with("failed to bind source file dup.ts:\n"));
        assert!(formatted.contains("dup.ts:2:5: declaration `value` cannot merge"));
        assert!(formatted.contains("2 | let value = 2;"));
        assert!(formatted.contains("  |     ^^^^^"));
    }

    #[test]
    fn check_diagnostics_include_source_snippets() {
        let source = SourceText::new(FileId::new(14), "let count: string = 42;\n");
        let parsed = parse_source(
            &source,
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
        )
        .expect("parser should accept typed assignment");
        assert!(!parsed.has_errors());
        let bound = bind_parsed_source(&source, &parsed);
        assert!(bound.diagnostics.is_empty());
        let checked = check_parsed_source(&source, &parsed, &bound);
        assert_eq!(checked.diagnostics.len(), 1);

        let formatted = format_check_diagnostics(Path::new("types.ts"), &source, &checked);
        assert!(formatted.starts_with("failed to type-check source file types.ts:\n"));
        assert!(
            formatted
                .contains("initializer type `number` is not assignable to declared type `string`")
        );
        assert!(formatted.contains("1 | let count: string = 42;"));
        assert!(formatted.contains("\n  | ") || formatted.contains("\n | "));
        assert!(formatted.contains('^'));
    }

    #[test]
    fn source_program_run_executes_main_via_same_pipeline() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-run",
            "function add(lhs: number, rhs: number) {\n  return lhs + rhs;\n}\n\nfunction main() {\n  return add(20, 22);\n}\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file run helper should compile top-level functions");
        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute through the installed-code path");

        assert_eq!(result, Some(42));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_run_executes_nested_recursive_helpers() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-run-nested-recursive",
            "function main() {\n  function sumDown(value: number) {\n    if (value) {\n      return value + sumDown(value - 1);\n    }\n    return 0;\n  }\n\n  return sumDown(4);\n}\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file run helper should compile nested recursive helper declarations");
        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute nested recursive helpers");

        assert_eq!(result, Some(10));

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_run_executes_runtime_compiled_eval_and_function_constructor() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file(
            "tooling-source-run-dynamic-code",
            "function add(lhs: number, rhs: number) {\n  return lhs + rhs;\n}\n\nclass Animal {\n  age: number;\n}\n\nconst fido = new Animal();\neval(\"fido.age = add(3, 4); console.log(fido.age);\");\nconst fn = new Function(\"console.log('doing new function'); return add(fido.age, 5);\");\nconsole.log(fn());\n",
        );
        let compiled = compile_source_program(&source_path)
            .expect("source-file run helper should compile runtime eval and new Function");

        let helper_ids = source_runtime_helper_ids(&compiled);
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_DIRECT_EVAL));
        assert!(helper_ids.contains(&SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR));
        ensure_supported_source_standalone_runtime_symbols(&compiled)
            .expect("standalone source build should support eval and Function helper shims");

        let entry = source_entry_function(&compiled, "build")
            .expect("compiled source program should expose a build entry");
        let wrapper = render_source_wrapper_program(&compiled, entry);
        assert!(wrapper.contains(&format!(
            "ts4_source_runtime_helper_direct_{}",
            SOURCE_RUNTIME_HELPER_DIRECT_EVAL
        )));
        assert!(wrapper.contains(&format!(
            "ts4_source_runtime_helper_direct_{}",
            SOURCE_RUNTIME_HELPER_FUNCTION_CONSTRUCTOR
        )));

        let (result, console_output) = run_compiled_source_program_with_console(&compiled)
            .expect("compiled source program should execute runtime eval and new Function");
        assert_eq!(result, None);
        assert_eq!(console_output, vec!["7", "doing new function", "12"]);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn source_program_run_ignores_script_entry_return_value() {
        if !source_compilation_available() {
            return;
        }

        let _guard = SOURCE_RUN_TEST_LOCK
            .lock()
            .expect("source run test lock should not be poisoned");
        let source_path = write_temp_source_file("tooling-source-run-script", "let answer = 42;\n");
        let compiled = compile_source_program(&source_path)
            .expect("source-file run helper should compile top-level script statements");
        let result = run_compiled_source_program(&compiled)
            .expect("compiled source program should execute script entrypoints");

        assert_eq!(result, None);

        let _ = fs::remove_file(&source_path);
    }

    #[test]
    fn workspace_root_copy_destination_preserves_artifact_filename() {
        assert_eq!(
            workspace_root_copy_destination(Path::new("target/release/ts4"))
                .expect("destination should resolve"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("ts4")
        );
        assert_eq!(
            workspace_root_copy_destination(Path::new("target/release/ts4.exe"))
                .expect("destination should resolve"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("ts4.exe")
        );
    }

    #[test]
    fn targets_command_accepts_help_only() {
        let command = parse_targets_command(&[OsString::from("--help")])
            .expect("targets command should parse");
        assert!(command.show_help);
        assert_eq!(
            parse_targets_command(&[OsString::from("--json")]).unwrap_err(),
            "unknown targets option `--json`"
        );
    }

    #[test]
    fn tsconfig_command_parses_json_and_optional_path() {
        let command = parse_tsconfig_command(&[
            OsString::from("--json"),
            OsString::from("--graph"),
            OsString::from("configs/tsconfig.app.json"),
        ])
        .expect("tsconfig command should parse");
        assert!(command.json);
        assert!(command.graph);
        assert_eq!(
            command.path.as_deref(),
            Some(Path::new("configs/tsconfig.app.json"))
        );
        assert_eq!(
            parse_tsconfig_command(&[OsString::from("one.json"), OsString::from("two.json")])
                .unwrap_err(),
            "tsconfig accepts at most one config path; use `ts4 tsconfig [path] [--graph] [--json]`"
        );
    }

    #[test]
    fn tsconfig_summary_formats_paths_options_and_diagnostics() {
        let config = TsConfig {
            config_path: PathBuf::from("/repo/tsconfig.json"),
            config_dir: PathBuf::from("/repo"),
            extends_chain: vec![PathBuf::from("/repo/base.json")],
            files: Some(vec![PathBuf::from("/repo/src/main.ts")]),
            include: Some(vec!["src/**/*.ts".to_string()]),
            exclude: Some(vec!["dist".to_string()]),
            references: vec![crate::frontend::TsProjectReference {
                path: PathBuf::from("/repo/packages/core"),
            }],
            compiler_options: TsCompilerOptions {
                allow_js: Some(true),
                module_hint: Some("nodenext".to_string()),
                strict_options: [("strict".to_string(), true)].into_iter().collect(),
                ..TsCompilerOptions::default()
            },
            diagnostics: vec![TsConfigDiagnostic {
                severity: TsConfigDiagnosticSeverity::Warning,
                config_path: PathBuf::from("/repo/tsconfig.json"),
                key_path: "compilerOptions.customOption".to_string(),
                message: "ts4 does not yet recognize compiler option `customOption`; it is currently ignored"
                    .to_string(),
            }],
        };

        let rendered = format_tsconfig_summary(&config);
        assert!(rendered.contains("tsconfig: /repo/tsconfig.json"));
        assert!(rendered.contains("extends chain:"));
        assert!(rendered.contains("/repo/base.json"));
        assert!(rendered.contains("files:"));
        assert!(rendered.contains("/repo/src/main.ts"));
        assert!(rendered.contains("module (hint): nodenext"));
        assert!(rendered.contains("warning compilerOptions.customOption"));
    }

    #[test]
    fn tsproject_graph_summary_formats_order_references_and_graph_diagnostics() {
        let graph = TsProjectGraph {
            root_config_path: PathBuf::from("/repo/packages/app/tsconfig.json"),
            evaluation_order: vec![
                PathBuf::from("/repo/packages/shared/tsconfig.json"),
                PathBuf::from("/repo/packages/app/tsconfig.json"),
            ],
            projects: vec![
                TsProjectGraphProject {
                    config: TsConfig {
                        config_path: PathBuf::from("/repo/packages/shared/tsconfig.json"),
                        config_dir: PathBuf::from("/repo/packages/shared"),
                        extends_chain: Vec::new(),
                        files: None,
                        include: None,
                        exclude: None,
                        references: Vec::new(),
                        compiler_options: TsCompilerOptions::default(),
                        diagnostics: Vec::new(),
                    },
                    resolved_references: Vec::new(),
                    referenced_by: vec![PathBuf::from("/repo/packages/app/tsconfig.json")],
                    depth: 1,
                },
                TsProjectGraphProject {
                    config: TsConfig {
                        config_path: PathBuf::from("/repo/packages/app/tsconfig.json"),
                        config_dir: PathBuf::from("/repo/packages/app"),
                        extends_chain: Vec::new(),
                        files: None,
                        include: None,
                        exclude: None,
                        references: Vec::new(),
                        compiler_options: TsCompilerOptions::default(),
                        diagnostics: vec![TsConfigDiagnostic {
                            severity: TsConfigDiagnosticSeverity::Warning,
                            config_path: PathBuf::from("/repo/packages/app/tsconfig.json"),
                            key_path: "compilerOptions.customOption".to_string(),
                            message: "ignored".to_string(),
                        }],
                    },
                    resolved_references: vec![PathBuf::from("/repo/packages/shared/tsconfig.json")],
                    referenced_by: Vec::new(),
                    depth: 0,
                },
            ],
            diagnostics: vec![TsConfigDiagnostic {
                severity: TsConfigDiagnosticSeverity::Error,
                config_path: PathBuf::from("/repo/packages/app/tsconfig.json"),
                key_path: "references[0].path".to_string(),
                message: "cycle".to_string(),
            }],
        };

        let rendered = format_ts_project_graph_summary(&graph);
        assert!(rendered.contains("project graph root: /repo/packages/app/tsconfig.json"));
        assert!(rendered.contains("evaluation order:"));
        assert!(rendered.contains("1. /repo/packages/shared/tsconfig.json"));
        assert!(rendered.contains("references:"));
        assert!(rendered.contains("referenced by:"));
        assert!(rendered.contains("config diagnostics: 1"));
        assert!(rendered.contains("graph diagnostics:"));
        assert!(rendered.contains("references[0].path"));
    }

    #[test]
    fn formatted_target_listing_mentions_all_first_class_triples() {
        let listing = format_supported_targets_listing();
        assert!(listing.contains("host target:"));
        for &target in supported_compiler_targets() {
            assert!(listing.contains(target.rust_triple()));
        }
        assert!(listing.contains("ready; explicit icache flush"));
        assert!(!listing.contains("planned; Windows executable-memory bring-up required"));
    }

    fn source_compilation_available() -> bool {
        host_compiler_target().is_some()
    }

    fn write_temp_source_file(prefix: &str, source: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}-{unique}.ts", std::process::id()));
        fs::write(&path, source).expect("temporary source file should be writable");
        path
    }

    fn write_text_file(path: &Path, source: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("temporary parent directory should exist");
        }
        fs::write(path, source).expect("temporary file should be writable");
    }

    #[test]
    fn benchmark_report_comparison_flags_higher_is_better_regression() {
        let baseline = benchmark_report(
            "vthread-mailbox",
            vec![
                BenchmarkMetric::new(
                    "throughput_msgs_per_s",
                    100.0,
                    "messages/s",
                    BenchmarkMetricGoal::HigherIsBetter,
                )
                .tracked()
                .with_label("mode", "immutable-copy"),
            ],
        );
        let current = benchmark_report(
            "vthread-mailbox",
            vec![
                BenchmarkMetric::new(
                    "throughput_msgs_per_s",
                    88.0,
                    "messages/s",
                    BenchmarkMetricGoal::HigherIsBetter,
                )
                .tracked()
                .with_label("mode", "immutable-copy"),
            ],
        );

        let comparison =
            compare_benchmark_reports(&current, &baseline, 5.0).expect("comparison should work");
        assert_eq!(comparison.compared_metrics, 1);
        assert_eq!(comparison.regressions.len(), 1);
        assert!(comparison.regressions[0].regression_pct > 10.0);
    }

    #[test]
    fn benchmark_report_comparison_flags_lower_is_better_regression() {
        let baseline = benchmark_report(
            "allocator",
            vec![
                BenchmarkMetric::new(
                    "avg_committed_bytes",
                    512.0,
                    "bytes",
                    BenchmarkMetricGoal::LowerIsBetter,
                )
                .tracked()
                .with_label("scenario", "request-lifecycle")
                .with_label("policy", "size-class"),
            ],
        );
        let current = benchmark_report(
            "allocator",
            vec![
                BenchmarkMetric::new(
                    "avg_committed_bytes",
                    640.0,
                    "bytes",
                    BenchmarkMetricGoal::LowerIsBetter,
                )
                .tracked()
                .with_label("scenario", "request-lifecycle")
                .with_label("policy", "size-class"),
            ],
        );

        let comparison =
            compare_benchmark_reports(&current, &baseline, 5.0).expect("comparison should work");
        assert_eq!(comparison.compared_metrics, 1);
        assert_eq!(comparison.regressions.len(), 1);
        assert!(comparison.regressions[0].regression_pct > 20.0);
    }

    #[test]
    fn benchmark_report_comparison_detects_missing_metrics() {
        let baseline = benchmark_report(
            "allocator",
            vec![
                BenchmarkMetric::new(
                    "avg_committed_bytes",
                    512.0,
                    "bytes",
                    BenchmarkMetricGoal::LowerIsBetter,
                )
                .tracked()
                .with_label("scenario", "request-lifecycle")
                .with_label("policy", "size-class"),
            ],
        );
        let current = benchmark_report("allocator", Vec::new());

        let comparison =
            compare_benchmark_reports(&current, &baseline, 5.0).expect("comparison should work");
        assert_eq!(comparison.compared_metrics, 0);
        assert!(comparison.missing_from_current.iter().any(|metric| {
            metric.contains("avg_committed_bytes") && metric.contains("scenario=request-lifecycle")
        }));
    }

    fn benchmark_report(suite_id: &str, metrics: Vec<BenchmarkMetric>) -> BenchmarkReport {
        BenchmarkReport::new(suite_id, "unit test report", metrics)
    }
}
