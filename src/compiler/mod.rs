pub use crate::compatibility::{
    CURRENT_CODE_COMPATIBILITY_STAMP, CURRENT_IR_COMPATIBILITY_VERSION,
    CURRENT_METADATA_LAYOUT_VERSION, CodeCompatibilityStamp, current_code_compatibility_stamp,
};

pub mod async_split;
pub mod backend_plan;
pub mod code_install;
pub mod code_registry;
pub mod crash_report;
pub mod debug_info;
pub mod dynamic_frontend;
pub mod escape_analysis;
pub mod frontend_lowering;
pub mod gc_lowering;
pub mod generator_split;
pub mod hir_lowering;
pub mod ir;
pub mod jit_cache;
pub mod native_backend;
pub mod optimizer;
pub mod specialization;
pub mod target;
pub mod verifier;

pub use async_split::{
    AsyncActivationCapture, AsyncResumeKind, AsyncSplitConfig, AsyncSplitValueSource, SplitAsyncMir,
    split_async_resume_function,
};
pub use backend_plan::{
    AotFunctionLayout, AotFunctionLayoutSeed, AotImageFunction, AotSafepointLayout,
    AotSafepointLayoutSeed, BackendPlanError, ClosureInitEntrypoint, ClosureInitPlan,
    ForeignCallEntrypoint, ForeignCallPlan, ForeignCallTarget, GuardSlowPathEntrypoint,
    HostEntryAdapterPlan, HostEntryAdapterSpec, HostEntryEntrypoint, JsCallEntrypoint, JsCallPlan,
    JsCallTarget, LoweredBoundsCheckGuard, LoweredClosureInit, LoweredForeignCall,
    LoweredHostEntryAdapter, LoweredJsCall, LoweredRefinementGuard, LoweredRuntimeHelperCall,
    LoweredWriteBarrier, LoweredWriteBarrierKind, PreparedAotImage, RememberedSetFastPath,
    RuntimeHelperBodyArgument, RuntimeHelperCallPlan, RuntimeHelperEntrypoint,
    RuntimeHelperEntrypointArgument, SatbPreWriteFastPath, StackMapRootBinding,
    StackMapValueLocation, WriteBarrierEntrypoint, build_aot_function_spec, build_aot_image_spec,
    derive_aot_function_layout, emit_aot_image, emit_aot_image_with_mir_debug,
    lower_bounds_check_guards, lower_closure_inits, lower_foreign_calls, lower_host_entry_adapter,
    lower_js_calls, lower_refinement_guards, lower_runtime_helper_calls, lower_write_barriers,
    plan_closure_inits, plan_foreign_calls, plan_host_entry_adapter, plan_js_calls,
    plan_runtime_helper_calls, prepare_aot_image, prepare_aot_image_with_mir_debug,
};
pub use code_install::{
    CodeLinkResolver, CompilerIntrinsicEntrypoint, DEFAULT_MACHINE_CODE_SECTION_ALIGNMENT,
    InstalledAotFunction, InstalledAotImage, InstalledJitFragment, InstalledMachineCodeSection,
    MachineCodeRelocation, MachineCodeRelocationKind, MachineCodeRelocationTarget,
    MachineCodeSection, RuntimeSymbolTarget, install_aot_image, install_aot_image_with_mir_debug,
    install_jit_fragment, install_jit_fragment_with_mir_debug, install_linked_aot_image,
    install_linked_aot_image_with_mir_debug, install_linked_jit_fragment,
    install_linked_jit_fragment_with_mir_debug,
};
pub use code_registry::{AotFunctionSymbol, CodeSymbolRegistry, JitFragmentSymbol};
pub use crash_report::{
    CapturedStackMemory, CrashRegisterContext, CrashReport, CrashReportFrame,
    CrashReportTerminationReason,
};
pub use debug_info::{
    DebugOriginCodeOffset, MirDebugRecordDerivation, derive_debug_record_from_mir,
};
pub use dynamic_frontend::{
    DynamicCodeFrontendProgram, DynamicFunctionConstructorParameter, DynamicLexicalBinding,
    DynamicLexicalEnvironment, prepare_dynamic_code_frontend,
    prepare_dynamic_code_frontend_with_constructor_parameters,
    prepare_dynamic_code_frontend_with_prepared_ambient,
    prepare_dynamic_code_frontend_with_prepared_ambient_and_constructor_parameters,
};
pub use escape_analysis::{
    EscapeCandidateKind, EscapeReason, MirEscapeAnalysis, MirEscapeAnalysisSummary,
    MirEscapeCandidate, analyze_mir_escapes,
};
pub use frontend_lowering::{
    FRONTEND_RUNTIME_HELPER_ARRAY_LENGTH, FRONTEND_RUNTIME_HELPER_ARRAY_REST,
    FRONTEND_RUNTIME_HELPER_CONSOLE_LOG, FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTIES,
    FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTY, FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY,
    FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT, FRONTEND_RUNTIME_HELPER_IS_NULLISH,
    FRONTEND_RUNTIME_HELPER_IS_UNDEFINED, FRONTEND_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT,
    FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY, FRONTEND_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT,
    FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR,
    FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS,
    FRONTEND_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE, FRONTEND_RUNTIME_HELPER_OBJECT_REST,
    FRONTEND_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY, FRONTEND_RUNTIME_HELPER_REFLECT_GET,
    FRONTEND_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR,
    FRONTEND_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE, FRONTEND_RUNTIME_HELPER_REFLECT_HAS,
    FRONTEND_RUNTIME_HELPER_REFLECT_SET, FRONTEND_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE,
    FRONTEND_RUNTIME_HELPER_SET_PROTOTYPE, FRONTEND_RUNTIME_HELPER_STORE_ARRAY_ELEMENT,
    FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
    FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT,
    FRONTEND_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT, FRONTEND_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
    FrontendAllocatedObjectLayout, FrontendCallSiteLowering, FrontendEnvironmentBinding,
    FrontendEnvironmentLayout, FrontendLoweringError, FrontendMemberSlotBinding,
    FrontendObjectFieldLayout, FrontendObjectFieldStorageKind, FrontendStringLiteralPool,
    LoweredFrontendFunction, lower_frontend_function_node_to_hir,
    lower_frontend_function_node_to_hir_with_string_pool, lower_frontend_function_to_hir,
    lower_frontend_function_to_hir_with_string_pool, lower_frontend_script_to_hir,
    lower_frontend_script_to_hir_with_environment, lower_frontend_script_to_hir_with_string_pool,
};
pub(crate) use frontend_lowering::{
    FrontendSyntheticParameterBinding,
    lower_frontend_function_node_to_hir_with_string_pool_with_context_from_root,
    lower_frontend_script_to_hir_with_string_pool_with_source_globals,
    lower_frontend_script_to_hir_with_dynamic_bindings,
};
pub use gc_lowering::{lower_mir_to_lir, lower_mir_to_lir_with_escape_analysis};
pub use generator_split::{
    GeneratorAbruptResumeTargets, GeneratorObjectCapture, GeneratorResumeKind,
    GeneratorSplitConfig, SplitGeneratorMir, split_generator_resume_function,
};
pub use hir_lowering::lower_hir_to_mir;
pub use ir::*;
pub use jit_cache::{
    JitCacheInvalidation, JitCodeCache, JitCodeCacheConfig, JitCodeCacheStats, JitCodeHandle,
    JitFragmentKind, JitOptimizationTier, JitParseGoal, JitSemanticKey, JitToolingLookup,
    JitToolingPinKind, JitToolingPinRecord,
};
pub use native_backend::{
    CompiledCodeFunctionRange, CompiledCodeFunctionSymbol, CompiledCodeObject, NativeAotBackend,
    NativeModuleFunction, SeededAotImageFunction as NativeSeededAotImageFunction,
    compile_lir_function_to_native_object, compile_lir_functions_to_native_object,
    compile_seeded_aot_image as compile_seeded_native_aot_image,
    derive_compiled_aot_function_layout as derive_native_compiled_aot_function_layout,
};
pub use optimizer::{
    MirExternalCallTargetEvidence, MirInliningConfig, MirOptimizationResult,
    MirOptimizationSummary, optimize_mir, optimize_mir_with_call_target_evidence,
    optimize_mir_with_managed_inlining,
};
pub use specialization::{
    LoweredMirSpecialization, MirExternalSpecializationEvidence, MirSpecialization,
    MirSpecializationCacheKey, MirSpecializationConfig, MirSpecializationKey,
    MirSpecializationLowering, MirSpecializationLoweringSummary, MirSpecializationPlan,
    MirSpecializationSite, MirSpecializationSummary, SpecializationArgument,
    SpecializationEvidence, lower_mir_specializations, plan_mir_specializations,
    plan_mir_specializations_with_evidence,
};
pub use target::{
    CompilerTarget, InstalledCodeSupport, TargetArch, TargetOs, host_compiler_target,
    host_target_display_triple, supported_compiler_targets,
};
pub use verifier::{
    IrStage, IrVerificationError, verify_hir_function, verify_lir_function, verify_mir_function,
};
